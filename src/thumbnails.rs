//! Freedesktop thumbnails: finds cached thumbnails, runs the installed thumbnailers to make
//! missing ones, and serves both through a one-slot background worker.
//!
//! Follows the Thumbnail Managing Standard: the cache key is the MD5 of the file's
//! `file://` URI, a cached PNG is valid only while its `Thumb::MTime` equals the file's
//! mtime, and a failed attempt is recorded under `fail/<app>/` until the mtime changes.
//! Everything environmental (cache dir, data dirs, PATH, timeout) lives in [`Config`].

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Name of the fail directory this program owns.
const APP_NAME: &str = "cosmic-ext-sextant";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbSize {
    /// 256 px bounding box.
    Large,
    /// 512 px bounding box.
    XLarge,
    /// 1024 px bounding box.
    XxLarge,
}

impl ThumbSize {
    pub fn pixels(self) -> u32 {
        match self {
            ThumbSize::Large => 256,
            ThumbSize::XLarge => 512,
            ThumbSize::XxLarge => 1024,
        }
    }

    fn dir(self) -> &'static str {
        match self {
            ThumbSize::Large => "large",
            ThumbSize::XLarge => "x-large",
            ThumbSize::XxLarge => "xx-large",
        }
    }

    /// The smallest size whose pictures can be `pixels` wide.
    pub fn at_least(pixels: u32) -> ThumbSize {
        [ThumbSize::Large, ThumbSize::XLarge]
            .into_iter()
            .find(|size| size.pixels() >= pixels)
            .unwrap_or(ThumbSize::XxLarge)
    }
}

/// Everything the engine reads from its surroundings.
#[derive(Clone, Debug)]
pub struct Config {
    /// The `thumbnails` directory itself (normally `$XDG_CACHE_HOME/thumbnails`).
    pub thumbs_dir: PathBuf,
    /// Directories searched for `*.thumbnailer` files, highest priority first.
    pub thumbnailer_dirs: Vec<PathBuf>,
    /// XDG data dirs searched for `mime/globs2`, highest priority first.
    pub data_dirs: Vec<PathBuf>,
    /// Directories searched for `TryExec` programs.
    pub path_dirs: Vec<PathBuf>,
    pub timeout: Duration,
    /// Subdirectory of `fail/` owned by this program.
    pub app: String,
}

impl Config {
    /// The user's real environment.
    pub fn from_system() -> Self {
        Self::from_env(|k| std::env::var_os(k))
    }

    /// Builds the config from environment lookups. Relative or empty entries are ignored,
    /// as the XDG base-directory spec requires; with no usable `HOME` the cache sits at an
    /// unwritable absolute path, so nothing is read from or written to the working directory.
    fn from_env(get: impl Fn(&str) -> Option<OsString>) -> Self {
        let absolute = |k: &str| get(k).map(PathBuf::from).filter(|p| p.is_absolute());
        let home = absolute("HOME");
        let env_dir =
            |key: &str, sub: &str| absolute(key).or_else(|| home.as_ref().map(|h| h.join(sub)));
        let cache = env_dir("XDG_CACHE_HOME", ".cache")
            .unwrap_or_else(|| PathBuf::from("/nonexistent/cache"));
        let mut data_dirs: Vec<PathBuf> = env_dir("XDG_DATA_HOME", ".local/share")
            .into_iter()
            .collect();
        match get("XDG_DATA_DIRS") {
            Some(v) if !v.is_empty() => {
                data_dirs.extend(std::env::split_paths(&v).filter(|p| p.is_absolute()))
            }
            _ => data_dirs.extend([
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]),
        }
        Config {
            thumbs_dir: cache.join("thumbnails"),
            thumbnailer_dirs: data_dirs.iter().map(|d| d.join("thumbnailers")).collect(),
            data_dirs,
            path_dirs: system_path_dirs(),
            timeout: DEFAULT_TIMEOUT,
            // With the version, so that a new one tries again what an older one could not do.
            app: format!("{APP_NAME}-{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

fn system_path_dirs() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------
// URI and cache key

/// Characters GLib leaves unescaped in a file URI path (RFC 3986 unreserved, sub-delims,
/// `:`, `@`, `/`; `;` is escaped). Matching GLib keeps the cache keys other applications write.
fn path_byte_is_literal(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-._~!$&'()*+,=:@/".contains(&b)
}

/// `file://` URI of an absolute path, percent-encoded.
pub fn file_uri(path: &Path) -> String {
    debug_assert!(path.is_absolute(), "file_uri needs an absolute path");
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if path_byte_is_literal(b) {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// Lowercase hex MD5 of the URI: the thumbnail's file stem.
pub fn thumb_name(uri: &str) -> String {
    md5_hex(uri.as_bytes())
}

fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| (((i + 1) as f64).sin().abs() * 4_294_967_296.0) as u32)
        .collect();
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&(data.len() as u64).wrapping_mul(8).to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    [a0, b0, c0, d0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn mtime_secs(path: &Path) -> Option<u64> {
    let m = fs::metadata(path).ok()?.modified().ok()?;
    Some(m.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

// ---------------------------------------------------------------------------------------
// Lookup

#[derive(Debug, PartialEq, Eq)]
pub enum Lookup {
    /// A current thumbnail at this path.
    Hit(PathBuf),
    /// A previous attempt failed and the file has not changed since.
    Failed,
    Miss,
}

/// Looks for a current cached thumbnail of `path` at `size` or larger, the smallest first.
pub fn lookup(cfg: &Config, path: &Path, size: ThumbSize) -> Lookup {
    let Some(mtime) = mtime_secs(path) else {
        return Lookup::Miss;
    };
    let uri = file_uri(path);
    let name = format!("{}.png", thumb_name(&uri));
    let sizes: &[ThumbSize] = match size {
        ThumbSize::Large => &[ThumbSize::Large, ThumbSize::XLarge, ThumbSize::XxLarge],
        ThumbSize::XLarge => &[ThumbSize::XLarge, ThumbSize::XxLarge],
        ThumbSize::XxLarge => &[ThumbSize::XxLarge],
    };
    for s in sizes {
        let candidate = cfg.thumbs_dir.join(s.dir()).join(&name);
        if text_chunks_match(&candidate, &uri, mtime) {
            return Lookup::Hit(candidate);
        }
    }
    // Checked last: a good thumbnail another application wrote outranks our failure.
    let fail = cfg.thumbs_dir.join("fail").join(&cfg.app).join(&name);
    if text_chunks_match(&fail, &uri, mtime) {
        return Lookup::Failed;
    }
    Lookup::Miss
}

/// True when the PNG at `png` carries this URI and mtime.
fn text_chunks_match(png: &Path, uri: &str, mtime: u64) -> bool {
    let Ok(file) = File::open(png) else {
        return false;
    };
    let Ok(reader) = png::Decoder::new(BufReader::new(file)).read_info() else {
        return false;
    };
    let mut got_uri = None;
    let mut got_mtime = None;
    for t in &reader.info().uncompressed_latin1_text {
        match t.keyword.as_str() {
            "Thumb::URI" => got_uri = Some(t.text.as_str()),
            "Thumb::MTime" => got_mtime = Some(t.text.as_str()),
            _ => {}
        }
    }
    got_uri == Some(uri) && got_mtime == Some(mtime.to_string().as_str())
}

// ---------------------------------------------------------------------------------------
// MIME types

/// Extension globs from the shared-mime-info database (`mime/globs2`).
#[derive(Debug, Default)]
pub struct MimeDb {
    /// lowercase suffix without the dot -> (weight, mime), highest weight kept.
    suffixes: HashMap<String, (u32, String)>,
}

impl MimeDb {
    pub fn load(data_dirs: &[PathBuf]) -> Self {
        let mut db = MimeDb::default();
        // Lowest priority first so higher-priority dirs overwrite on equal weight.
        for dir in data_dirs.iter().rev() {
            if let Ok(text) = fs::read_to_string(dir.join("mime/globs2")) {
                db.add_globs(&text);
            }
        }
        db
    }

    fn add_globs(&mut self, text: &str) {
        for line in text.lines() {
            if line.starts_with('#') {
                continue;
            }
            let mut f = line.split(':');
            let (Some(w), Some(mime), Some(glob)) = (f.next(), f.next(), f.next()) else {
                continue;
            };
            let Some(suffix) = glob.strip_prefix("*.") else {
                continue;
            };
            if suffix.contains(['*', '?', '[']) {
                continue;
            }
            let weight = w.parse().unwrap_or(50);
            let key = suffix.to_lowercase();
            if self
                .suffixes
                .get(&key)
                .is_none_or(|(old, _)| weight >= *old)
            {
                self.suffixes.insert(key, (weight, mime.to_string()));
            }
        }
    }

    /// MIME type from the longest matching suffix of the file name (`a.tar.gz` before `.gz`).
    pub fn mime_for(&self, path: &Path) -> Option<String> {
        let name = path.file_name()?.to_str()?.to_lowercase();
        name.match_indices('.')
            .find_map(|(i, _)| self.suffixes.get(&name[i + 1..]))
            .map(|(_, mime)| mime.clone())
    }
}

// ---------------------------------------------------------------------------------------
// Thumbnailer descriptions

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbnailerSpec {
    pub exec: String,
    pub mime_types: Vec<String>,
}

fn on_path(program: &str, path_dirs: &[PathBuf]) -> bool {
    let is_exec = |p: &Path| {
        fs::metadata(p)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    };
    if program.contains('/') {
        return is_exec(Path::new(program));
    }
    path_dirs.iter().any(|d| is_exec(&d.join(program)))
}

fn parse_thumbnailer(text: &str, path_dirs: &[PathBuf]) -> Option<ThumbnailerSpec> {
    let mut in_entry = false;
    let (mut exec, mut try_exec, mut mimes) = (None, None, Vec::new());
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Thumbnailer Entry]";
        } else if in_entry && let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "Exec" => exec = Some(v.trim().to_string()),
                "TryExec" => try_exec = Some(v.trim().to_string()),
                "MimeType" => {
                    mimes = v
                        .split(';')
                        .map(str::trim)
                        .filter(|m| !m.is_empty())
                        .map(String::from)
                        .collect();
                }
                _ => {}
            }
        }
    }
    if let Some(t) = try_exec
        && !t.is_empty()
        && !on_path(&t, path_dirs)
    {
        return None;
    }
    Some(ThumbnailerSpec {
        exec: exec?,
        mime_types: mimes,
    })
}

/// All usable thumbnailers, one per file name; the first directory to hold a name wins,
/// even when that entry is unusable (a user override can disable a system one).
pub fn thumbnailers(cfg: &Config) -> Vec<ThumbnailerSpec> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for dir in &cfg.thumbnailer_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut names: Vec<_> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "thumbnailer"))
            .collect();
        names.sort_by_key(|e| e.file_name());
        for e in names {
            if !seen.insert(e.file_name()) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(e.path())
                && let Some(spec) = parse_thumbnailer(&text, &cfg.path_dirs)
            {
                out.push(spec);
            }
        }
    }
    out
}

/// The thumbnailers that take files of type `mime`, in the order they are tried.
pub fn thumbnailers_for<'a>(
    specs: &'a [ThumbnailerSpec],
    mime: &str,
) -> impl Iterator<Item = &'a ThumbnailerSpec> {
    specs
        .iter()
        .filter(move |s| s.mime_types.iter().any(|m| m == mime))
}

/// Splits an `Exec` line into argv (no shell) and substitutes `%i %o %s %u %%`. Paths are
/// substituted as raw bytes, so non-UTF-8 file names reach the thumbnailer intact.
fn exec_argv(exec: &str, input: &Path, output: &Path, size: u32, uri: &str) -> Vec<OsString> {
    let mut tokens = Vec::new();
    let (mut cur, mut quoted, mut any) = (String::new(), false, false);
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    tokens.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        tokens.push(cur);
    }
    tokens
        .into_iter()
        .map(|t| {
            let mut out: Vec<u8> = Vec::new();
            let mut it = t.chars();
            while let Some(c) = it.next() {
                if c != '%' {
                    let mut b = [0; 4];
                    out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                    continue;
                }
                match it.next() {
                    Some('i') => out.extend_from_slice(input.as_os_str().as_bytes()),
                    Some('o') => out.extend_from_slice(output.as_os_str().as_bytes()),
                    Some('s') => out.extend_from_slice(size.to_string().as_bytes()),
                    Some('u') => out.extend_from_slice(uri.as_bytes()),
                    Some('%') => out.push(b'%'),
                    Some(other) => {
                        out.push(b'%');
                        let mut b = [0; 4];
                        out.extend_from_slice(other.encode_utf8(&mut b).as_bytes());
                    }
                    None => out.push(b'%'),
                }
            }
            OsString::from_vec(out)
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// Generation

#[derive(Debug)]
pub enum GenError {
    NoSource,
    /// The thumbnailer ran past the timeout and was killed. Not recorded as a failure: a
    /// cold start under load must not poison the cache.
    TimedOut,
    /// The program could not be started.
    Spawn(String),
    /// Reading or writing the cache failed on our side.
    Io(String),
    /// The thumbnailer ran and exited non-zero or produced an unusable image.
    Failed(String),
}

impl std::fmt::Display for GenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GenError::NoSource => f.write_str("the file is gone"),
            GenError::TimedOut => f.write_str("the thumbnailer timed out"),
            GenError::Spawn(m) => write!(f, "could not start the thumbnailer: {m}"),
            GenError::Io(m) => write!(f, "cache error: {m}"),
            GenError::Failed(m) => write!(f, "the thumbnailer failed: {m}"),
        }
    }
}

impl GenError {
    /// Only "this thumbnailer ran and could not thumbnail this file" is remembered.
    fn is_file_failure(&self) -> bool {
        matches!(self, GenError::Failed(_))
    }
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn make_dir(dir: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

fn temp_in(dir: &Path) -> PathBuf {
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    dir.join(format!(".tmp-{}-{nanos:x}-{n}.png", std::process::id()))
}

/// An empty private file for a thumbnailer to write to. AppArmor profiles, such as the one of
/// the PDF thumbnailers, let thumbnailers write to files of this name and not to the cache.
fn thumbnailer_output() -> std::io::Result<PathBuf> {
    let name = temp_in(Path::new("/tmp/.gnome_desktop_thumbnail"));
    let path = PathBuf::from(name.to_string_lossy().replacen("/.tmp-", ".", 1));
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    Ok(path)
}

/// Runs `argv` with stdin closed and no output, killing its whole process group at the
/// timeout.
fn run_with_timeout(argv: &[OsString], timeout: Duration) -> Result<(), GenError> {
    let Some((program, args)) = argv.split_first() else {
        return Err(GenError::Failed("empty Exec".into()));
    };
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| GenError::Spawn(format!("{}: {e}", program.to_string_lossy())))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(GenError::Failed(format!(
                    "{}: {status}",
                    program.to_string_lossy()
                )));
            }
            Ok(None) if start.elapsed() >= timeout => {
                match i32::try_from(child.id()) {
                    // SAFETY: signalling the process group this function created.
                    Ok(pgid) => unsafe { libc::kill(-pgid, libc::SIGKILL) },
                    Err(_) => {
                        let _ = child.kill();
                        0
                    }
                };
                let _ = child.wait();
                return Err(GenError::TimedOut);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(GenError::Io(e.to_string())),
        }
    }
}

#[derive(Clone)]
pub struct Rgba {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

/// Longest side of a PNG that is decoded.
const MAX_SIDE: u32 = 16384;
/// The most pixels a PNG may have and still be decoded: a normal 8K screenshot (33 million)
/// passes.
const MAX_PIXELS: u64 = 36_000_000;

/// Whether a PNG of `w`×`h` is small enough to decode. Every PNG decoder checks its header
/// with this before allocating a pixel buffer.
pub fn within_cap(w: u32, h: u32) -> bool {
    w <= MAX_SIDE && h <= MAX_SIDE && u64::from(w) * u64::from(h) <= MAX_PIXELS
}

fn decode_png(path: &Path) -> Result<Rgba, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut dec = png::Decoder::new(BufReader::new(file));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().map_err(|e| e.to_string())?;
    let (w, h) = (reader.info().width, reader.info().height);
    if !within_cap(w, h) {
        return Err(format!("image too large: {w}x{h}"));
    }
    let size = reader.output_buffer_size().ok_or("image too large")?;
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let src = &buf[..info.buffer_size()];
    let px: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => src.to_vec(),
        png::ColorType::Rgb => src
            .chunks(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => src
            .chunks(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => src.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err("unexpanded palette".into()),
    };
    Ok(Rgba {
        w: info.width,
        h: info.height,
        px,
    })
}

/// The size `w`×`h` takes when scaled down, keeping its shape, to fit `box_w`×`box_h`.
/// Never larger than 1:1, never zero.
pub fn size_within(w: u32, h: u32, box_w: u32, box_h: u32) -> (u32, u32) {
    if w <= box_w && h <= box_h {
        return (w, h);
    }
    let scale = (f64::from(box_w) / f64::from(w)).min(f64::from(box_h) / f64::from(h));
    let fit = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
    (fit(w), fit(h))
}

/// Box-filter downscale so the longer side is at most `limit`; smaller images are kept.
pub fn fit_within(img: Rgba, limit: u32) -> Rgba {
    fit_box(img, limit, limit)
}

/// Box-filter downscale to fit `box_w`×`box_h`; smaller images are kept.
pub fn fit_box(img: Rgba, box_w: u32, box_h: u32) -> Rgba {
    let (nw, nh) = size_within(img.w, img.h, box_w, box_h);
    if (nw, nh) == (img.w, img.h) {
        return img;
    }
    let mut px = Vec::with_capacity((nw * nh * 4) as usize);
    for y in 0..nh {
        let y0 = (u64::from(y) * u64::from(img.h) / u64::from(nh)) as u32;
        let y1 = ((u64::from(y + 1) * u64::from(img.h)).div_ceil(u64::from(nh)) as u32)
            .clamp(y0 + 1, img.h);
        for x in 0..nw {
            let x0 = (u64::from(x) * u64::from(img.w) / u64::from(nw)) as u32;
            let x1 = ((u64::from(x + 1) * u64::from(img.w)).div_ceil(u64::from(nw)) as u32)
                .clamp(x0 + 1, img.w);
            let mut sum = [0u64; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = ((sy * img.w + sx) * 4) as usize;
                    for (acc, v) in sum.iter_mut().zip(&img.px[i..i + 4]) {
                        *acc += u64::from(*v);
                    }
                }
            }
            let n = u64::from((y1 - y0) * (x1 - x0));
            px.extend(sum.map(|s| ((s + n / 2) / n) as u8));
        }
    }
    Rgba { w: nw, h: nh, px }
}

/// Writes an 8-bit RGBA PNG with the two thumbnail tEXt chunks, mode 0600.
fn write_png(path: &Path, img: &Rgba, uri: &str, mtime: u64) -> Result<(), String> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(BufWriter::new(file), img.w, img.h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.add_text_chunk("Thumb::URI".into(), uri.into())
        .map_err(|e| e.to_string())?;
    enc.add_text_chunk("Thumb::MTime".into(), mtime.to_string())
        .map_err(|e| e.to_string())?;
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(&img.px).map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())?;
    Ok(())
}

fn write_fail(cfg: &Config, name: &str, uri: &str, mtime: u64) {
    let dir = cfg.thumbs_dir.join("fail").join(&cfg.app);
    if make_dir(&dir).is_err() {
        return;
    }
    let tmp = temp_in(&dir);
    let blank = Rgba {
        w: 1,
        h: 1,
        px: vec![0; 4],
    };
    if write_png(&tmp, &blank, uri, mtime).is_ok() {
        let _ = fs::rename(&tmp, dir.join(name));
    }
    let _ = fs::remove_file(&tmp);
}

/// Has `spec` make a picture of `path`, at most `size` large.
fn run_thumbnailer(
    cfg: &Config,
    spec: &ThumbnailerSpec,
    path: &Path,
    size: ThumbSize,
    uri: &str,
) -> Result<Rgba, GenError> {
    let raw = thumbnailer_output().map_err(|e| GenError::Io(e.to_string()))?;
    let argv = exec_argv(&spec.exec, path, &raw, size.pixels(), uri);
    let img = run_with_timeout(&argv, cfg.timeout)
        .and_then(|()| decode_png(&raw).map_err(GenError::Failed));
    let _ = fs::remove_file(&raw);
    Ok(fit_within(img?, size.pixels()))
}

/// Makes the thumbnail of `path` with the first of `specs` that can and stores it in the
/// cache. A fail entry is written only when every thumbnailer ran and none could thumbnail
/// the file; a missing program, our own I/O errors and timeouts leave no entry.
pub fn generate<'a>(
    cfg: &Config,
    specs: impl IntoIterator<Item = &'a ThumbnailerSpec>,
    path: &Path,
    size: ThumbSize,
) -> Result<PathBuf, GenError> {
    let mtime = mtime_secs(path).ok_or(GenError::NoSource)?;
    let uri = file_uri(path);
    let name = format!("{}.png", thumb_name(&uri));
    let dir = cfg.thumbs_dir.join(size.dir());
    make_dir(&cfg.thumbs_dir)
        .and_then(|()| make_dir(&dir))
        .map_err(|e| GenError::Io(e.to_string()))?;
    let mut error: Option<GenError> = None;
    for spec in specs {
        match run_thumbnailer(cfg, spec, path, size, &uri) {
            Ok(img) => {
                let staged = temp_in(&dir);
                let target = dir.join(&name);
                let stored = write_png(&staged, &img, &uri, mtime)
                    .and_then(|()| fs::rename(&staged, &target).map_err(|e| e.to_string()));
                let _ = fs::remove_file(&staged);
                return stored.map(|()| target).map_err(GenError::Io);
            }
            // An error that may pass is kept over one that is the file's.
            Err(e) if error.as_ref().is_none_or(GenError::is_file_failure) => error = Some(e),
            Err(_) => {}
        }
    }
    let error = error.ok_or(GenError::NoSource)?;
    if error.is_file_failure() {
        write_fail(cfg, &name, &uri, mtime);
    }
    Err(error)
}

/// Cached thumbnail if current, else a freshly generated one. `None` when the file has no
/// thumbnailer, a past attempt failed, or generation failed.
pub fn resolve(
    cfg: &Config,
    mime: &MimeDb,
    specs: &[ThumbnailerSpec],
    path: &Path,
    size: ThumbSize,
) -> Option<PathBuf> {
    if path.starts_with(&cfg.thumbs_dir) {
        return None;
    }
    match lookup(cfg, path, size) {
        Lookup::Hit(p) => return Some(p),
        Lookup::Failed => return None,
        Lookup::Miss => {}
    }
    let mime = mime.mime_for(path)?;
    let mut usable = thumbnailers_for(specs, &mime).peekable();
    usable.peek()?;
    generate(cfg, usable, path, size)
        .inspect_err(|e| crate::ipc::log(&format!("thumbnail: {e}")))
        .ok()
}

// ---------------------------------------------------------------------------------------
// Service

/// Whether `cosmic-ext-previewer` is on PATH; computed once.
pub fn previewer_installed() -> bool {
    static CACHE: OnceLock<bool> = OnceLock::new();
    *CACHE.get_or_init(|| on_path("cosmic-ext-previewer", &system_path_dirs()))
}

/// What a thumbnail is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Want {
    /// A row's small picture: any thumbnail will do.
    Row,
    /// The preview pane's large picture, of this size or larger, for a screen of this scale.
    /// A smaller thumbnail that is there already is delivered first, to show meanwhile.
    Pane(ThumbSize, f32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThumbResult {
    /// The file the request was for.
    pub path: PathBuf,
    pub want: Want,
    /// The thumbnail PNG, or `None` when there is none.
    pub thumbnail: Option<PathBuf>,
    /// Whether this answers the request; otherwise a larger thumbnail follows.
    pub last: bool,
}

type Request = (PathBuf, Want);

/// The installed thumbnailers and the types they take, read once by the worker.
struct Installed {
    mime: MimeDb,
    specs: Vec<ThumbnailerSpec>,
}

/// Does one request, handing each result to `deliver`.
fn serve(
    cfg: &Config,
    installed: &Installed,
    (path, want): Request,
    deliver: &dyn Fn(ThumbResult),
) {
    let answer = |thumbnail: Option<PathBuf>, last: bool| {
        deliver(ThumbResult {
            path: path.clone(),
            want,
            thumbnail,
            last,
        })
    };
    let find = |size| resolve(cfg, &installed.mime, &installed.specs, &path, size);
    let size = match want {
        Want::Row => return answer(find(ThumbSize::Large), true),
        Want::Pane(size, _) => size,
    };
    if let Lookup::Hit(png) = lookup(cfg, &path, size) {
        return answer(Some(png), true);
    }
    let small = match lookup(cfg, &path, ThumbSize::Large) {
        Lookup::Hit(png) => Some(png),
        _ => None,
    };
    if let Some(png) = &small {
        // Smaller than its size allows: the whole picture, which no larger size improves.
        let whole = longer_side(png).is_some_and(|side| side < ThumbSize::Large.pixels());
        answer(Some(png.clone()), whole);
        if whole {
            return;
        }
    }
    answer(find(size).or(small), true);
}

fn longer_side(png: &Path) -> Option<u32> {
    let reader = png::Decoder::new(BufReader::new(File::open(png).ok()?));
    let (w, h) = reader.read_info().ok()?.info().size();
    Some(w.max(h))
}

struct Shared {
    /// The waiting requests, first one next, and whether to stop.
    slot: Mutex<(VecDeque<Request>, bool)>,
    wake: Condvar,
}

/// One background worker. New requests replace the ones still waiting, so it never works
/// through files that are no longer on screen.
pub struct Thumbnails {
    shared: Arc<Shared>,
    installed: Arc<OnceLock<Installed>>,
}

impl Thumbnails {
    /// `deliver` runs on the worker thread for every result; the one with `last` set ends a
    /// request.
    pub fn new(cfg: Config, deliver: impl Fn(ThumbResult) + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            slot: Mutex::new((VecDeque::new(), false)),
            wake: Condvar::new(),
        });
        let worker = Arc::clone(&shared);
        let installed = Arc::new(OnceLock::new());
        let known = Arc::clone(&installed);
        std::thread::spawn(move || {
            let installed = known.get_or_init(|| Installed {
                mime: MimeDb::load(&cfg.data_dirs),
                specs: thumbnailers(&cfg),
            });
            loop {
                let request = {
                    let mut g = worker.slot.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if g.1 {
                            return;
                        }
                        if let Some(r) = g.0.pop_front() {
                            break r;
                        }
                        g = worker.wake.wait(g).unwrap_or_else(|e| e.into_inner());
                    }
                };
                serve(&cfg, installed, request, &deliver);
            }
        });
        Thumbnails { shared, installed }
    }

    /// Whether a thumbnailer takes files of this name, so a picture can be expected. Touches
    /// no disk. False until the worker has read which thumbnailers are installed.
    pub fn expects(&self, path: &Path) -> bool {
        self.installed.get().is_some_and(|i| {
            i.mime
                .mime_for(path)
                .is_some_and(|mime| thumbnailers_for(&i.specs, &mime).next().is_some())
        })
    }

    /// Queues the requests in order, dropping any request still waiting. Never blocks on
    /// thumbnailing.
    pub fn request(&self, wanted: impl IntoIterator<Item = Request>) {
        let mut g = self.shared.slot.lock().unwrap_or_else(|e| e.into_inner());
        g.0 = wanted.into_iter().collect();
        self.shared.wake.notify_one();
    }
}

impl Drop for Thumbnails {
    fn drop(&mut self) {
        let mut g = self.shared.slot.lock().unwrap_or_else(|e| e.into_inner());
        g.1 = true;
        self.shared.wake.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::sync::mpsc;
    use tempfile::TempDir;

    #[test]
    fn the_decode_cap_lets_8k_through_and_refuses_more() {
        assert!(within_cap(7680, 4320));
        assert!(within_cap(6000, 6000));
        assert!(!within_cap(6001, 6000));
        assert!(!within_cap(30_000, 30_000));
        // One long side is refused even with few pixels; huge pairs do not overflow.
        assert!(!within_cap(16_385, 1));
        assert!(!within_cap(u32::MAX, u32::MAX));
    }

    #[test]
    fn an_image_shrinks_into_its_box_keeping_its_shape_and_is_never_enlarged() {
        assert_eq!(size_within(1600, 900, 340, 170), (302, 170));
        assert_eq!(size_within(706, 196, 340, 170), (340, 94));
        assert_eq!(size_within(100, 50, 340, 170), (100, 50));
        assert_eq!(size_within(3840, 2160, 96, 96), (96, 54));
        // A sliver keeps at least one pixel.
        assert_eq!(size_within(5000, 2, 100, 100), (100, 1));
    }

    fn cfg_in(root: &Path) -> Config {
        Config {
            thumbs_dir: root.join("cache/thumbnails"),
            thumbnailer_dirs: vec![root.join("tn")],
            data_dirs: vec![],
            path_dirs: vec![root.join("bin")],
            timeout: Duration::from_secs(5),
            app: "sextant-test".into(),
        }
    }

    fn set_mtime(path: &Path, secs: u64) {
        let f = File::options().write(true).open(path).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    fn tiny_png(path: &Path, w: u32, h: u32, text: &[(&str, &str)]) {
        let mut enc = png::Encoder::new(BufWriter::new(File::create(path).unwrap()), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        for (k, v) in text {
            enc.add_text_chunk((*k).into(), (*v).into()).unwrap();
        }
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(&vec![200u8; (w * h * 4) as usize])
            .unwrap();
    }

    fn read_png(path: &Path) -> (u32, u32, HashMap<String, String>) {
        let r = png::Decoder::new(BufReader::new(File::open(path).unwrap()))
            .read_info()
            .unwrap();
        let i = r.info();
        let text = i
            .uncompressed_latin1_text
            .iter()
            .map(|t| (t.keyword.clone(), t.text.clone()))
            .collect();
        (i.width, i.height, text)
    }

    fn script(root: &Path, name: &str, body: &str) -> PathBuf {
        fs::create_dir_all(root.join("bin")).unwrap();
        let p = root.join("bin").join(name);
        crate::test_util::write_script(&p, body);
        p
    }

    fn spec_for(script: &Path) -> ThumbnailerSpec {
        ThumbnailerSpec {
            exec: format!("{} %i %o %s", script.display()),
            mime_types: vec!["image/x-test".into()],
        }
    }

    /// A source file with a fixed mtime.
    fn source(root: &Path, name: &str, mtime: u64) -> PathBuf {
        let p = root.join(name);
        fs::write(&p, b"data").unwrap();
        set_mtime(&p, mtime);
        p
    }

    // Values computed by hand: printf %s '<uri>' | md5sum
    #[test]
    fn uri_and_hash_of_a_path_with_space_and_non_ascii() {
        assert_eq!(file_uri(Path::new("/tmp/a b.png")), "file:///tmp/a%20b.png");
        assert_eq!(
            thumb_name("file:///tmp/a%20b.png"),
            "f2584ab78dd95a88bd0d3f0ecaee7a8c"
        );
        assert_eq!(
            file_uri(Path::new("/tmp/café ü.png")),
            "file:///tmp/caf%C3%A9%20%C3%BC.png"
        );
        assert_eq!(
            thumb_name("file:///tmp/caf%C3%A9%20%C3%BC.png"),
            "ea8bce8c5868b5df03389199d88ecf75"
        );
    }

    #[test]
    fn uri_keeps_the_characters_glib_leaves_literal() {
        assert_eq!(
            file_uri(Path::new("/tmp/a+b,c!d.png")),
            "file:///tmp/a+b,c!d.png"
        );
        assert_eq!(
            file_uri(Path::new("/tmp/a#b%c.png")),
            "file:///tmp/a%23b%25c.png"
        );
    }

    // Written out from GLib: filename_to_uri('/tmp/a;b c!\'()*&=+,$@~.png').
    #[test]
    fn uri_escapes_semicolon_like_glib() {
        assert_eq!(
            file_uri(Path::new("/tmp/a;b c!'()*&=+,$@~.png")),
            "file:///tmp/a%3Bb%20c!'()*&=+,$@~.png"
        );
    }

    #[test]
    fn md5_matches_known_vectors_across_block_boundaries() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        // 56 bytes forces a second padding block.
        assert_eq!(md5_hex(&[b'a'; 56]), "3b0c8ac703f828b04c6c197006d17218");
        // Three blocks: printf 'a%.0s' {1..100} | md5sum
        assert_eq!(md5_hex(&[b'a'; 100]), "36a92cc94a9e0fa21f625f8bfb007adf");
    }

    /// The URI of a test file; the temp dir path has no characters that need escaping.
    fn literal_uri(file: &Path) -> String {
        format!("file://{}", file.display())
    }

    fn cached(cfg: &Config, dir: &str, file: &Path, mtime: &str) -> PathBuf {
        let uri = literal_uri(file);
        let d = cfg.thumbs_dir.join(dir);
        fs::create_dir_all(&d).unwrap();
        let p = d.join(format!("{}.png", thumb_name(&uri)));
        tiny_png(&p, 4, 4, &[("Thumb::URI", &uri), ("Thumb::MTime", mtime)]);
        p
    }

    #[test]
    fn lookup_hit_and_stale_mtime_miss() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let f = source(t.path(), "f.stl", 1000);
        let p = cached(&cfg, "large", &f, "1000");
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Hit(p));
        set_mtime(&f, 2000);
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Miss);
    }

    #[test]
    fn lookup_rejects_a_thumbnail_for_another_uri() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let f = source(t.path(), "f.stl", 1000);
        let p = cached(&cfg, "large", &f, "1000");
        tiny_png(
            &p,
            4,
            4,
            &[("Thumb::URI", "file:///other"), ("Thumb::MTime", "1000")],
        );
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Miss);
    }

    #[test]
    fn lookup_takes_a_larger_thumbnail_but_never_a_smaller_one() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let f = source(t.path(), "f.stl", 1000);
        let big = cached(&cfg, "x-large", &f, "1000");
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Hit(big.clone()));
        assert_eq!(lookup(&cfg, &f, ThumbSize::XLarge), Lookup::Hit(big));
        let g = source(t.path(), "g.stl", 1000);
        cached(&cfg, "large", &g, "1000");
        assert_eq!(lookup(&cfg, &g, ThumbSize::XLarge), Lookup::Miss);
        let h = source(t.path(), "h.stl", 1000);
        let huge = cached(&cfg, "xx-large", &h, "1000");
        assert_eq!(lookup(&cfg, &h, ThumbSize::Large), Lookup::Hit(huge));
        assert_eq!(lookup(&cfg, &f, ThumbSize::XxLarge), Lookup::Miss);
    }

    #[test]
    fn a_size_is_chosen_by_the_pixels_needed() {
        assert_eq!(ThumbSize::at_least(256), ThumbSize::Large);
        assert_eq!(ThumbSize::at_least(355), ThumbSize::XLarge);
        assert_eq!(ThumbSize::at_least(513), ThumbSize::XxLarge);
        assert_eq!(ThumbSize::at_least(1420), ThumbSize::XxLarge);
    }

    /// Everything `serve` delivers for the pane's picture of `file`: the folder of the
    /// thumbnail and whether it was the last.
    fn pane_results(cfg: &Config, spec: ThumbnailerSpec, file: &Path) -> Vec<(String, bool)> {
        let installed = Installed {
            mime: MimeDb {
                suffixes: HashMap::from([("tst".into(), (50, "image/x-test".into()))]),
            },
            specs: vec![spec],
        };
        let got = Mutex::new(Vec::new());
        let request = (file.to_path_buf(), Want::Pane(ThumbSize::XLarge, 1.0));
        serve(cfg, &installed, request, &|r| {
            let dir = r.thumbnail.map_or("none".into(), |p| {
                let dir = p.parent().unwrap().file_name().unwrap();
                dir.to_string_lossy().into_owned()
            });
            got.lock().unwrap().push((dir, r.last));
        });
        got.into_inner().unwrap()
    }

    #[test]
    fn the_panes_picture_comes_after_the_small_one_that_is_there_already() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let fx = fixture(t.path(), 800, 400);
        let works = spec_for(&script(
            t.path(),
            "works",
            &format!("cp {} \"$2\"", fx.display()),
        ));
        let fails = spec_for(&script(t.path(), "fails", "exit 1"));
        // A source file with a 256x128 thumbnail in the cache.
        let with_small = |name: &str| {
            let file = source(t.path(), name, 1000);
            let png = cached(&cfg, "large", &file, "1000");
            let uri = literal_uri(&file);
            tiny_png(
                &png,
                256,
                128,
                &[("Thumb::URI", &uri), ("Thumb::MTime", "1000")],
            );
            file
        };
        let got = |v: &[(&str, bool)]| -> Vec<(String, bool)> {
            v.iter().map(|(d, last)| (d.to_string(), *last)).collect()
        };
        // Nothing there yet: only the large one is made.
        let a = source(t.path(), "a.tst", 1000);
        assert_eq!(
            pane_results(&cfg, works.clone(), &a),
            got(&[("x-large", true)])
        );
        // A full 256 px one is there: first that, then the large one.
        let b = with_small("b.tst");
        assert_eq!(
            pane_results(&cfg, works.clone(), &b),
            got(&[("large", false), ("x-large", true)])
        );
        // The same when the large one cannot be made: the small one stays.
        let c = with_small("c.tst");
        assert_eq!(
            pane_results(&cfg, fails.clone(), &c),
            got(&[("large", false), ("large", true)])
        );
        // One of a tiny picture is the picture itself, 4x4: nothing is made.
        let d = source(t.path(), "d.tst", 1000);
        cached(&cfg, "large", &d, "1000");
        assert_eq!(pane_results(&cfg, works, &d), got(&[("large", true)]));
        // Nothing there and nothing to be made.
        let e = source(t.path(), "e.tst", 1000);
        assert_eq!(pane_results(&cfg, fails, &e), got(&[("none", true)]));
    }

    #[test]
    fn fail_entry_blocks_until_the_mtime_changes() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let f = source(t.path(), "f.stl", 1000);
        write_fail(
            &cfg,
            &format!("{}.png", thumb_name(&file_uri(&f))),
            &file_uri(&f),
            1000,
        );
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Failed);
        set_mtime(&f, 1001);
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Miss);
    }

    #[test]
    fn thumbnailer_with_missing_try_exec_is_skipped() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        script(t.path(), "present", "");
        fs::create_dir_all(&cfg.thumbnailer_dirs[0]).unwrap();
        let d = &cfg.thumbnailer_dirs[0];
        fs::write(
            d.join("a.thumbnailer"),
            "[Thumbnailer Entry]\nTryExec=absent\nExec=absent %i %o\nMimeType=image/a;\n",
        )
        .unwrap();
        fs::write(
            d.join("b.thumbnailer"),
            "[Thumbnailer Entry]\nTryExec=present\nExec=present %i %o\nMimeType=image/b;image/c;\n",
        )
        .unwrap();
        let specs = thumbnailers(&cfg);
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].mime_types, ["image/b", "image/c"]);
        assert!(thumbnailers_for(&specs, "image/c").next().is_some());
        assert!(thumbnailers_for(&specs, "image/a").next().is_none());
    }

    #[test]
    fn earlier_data_dir_wins_by_file_name() {
        let t = TempDir::new().unwrap();
        let mut cfg = cfg_in(t.path());
        cfg.thumbnailer_dirs = vec![t.path().join("user"), t.path().join("sys")];
        for d in &cfg.thumbnailer_dirs {
            fs::create_dir_all(d).unwrap();
        }
        let body =
            |who: &str| format!("[Thumbnailer Entry]\nExec={who} %i %o\nMimeType=image/x;\n");
        fs::write(cfg.thumbnailer_dirs[0].join("x.thumbnailer"), body("user")).unwrap();
        fs::write(cfg.thumbnailer_dirs[1].join("x.thumbnailer"), body("sys")).unwrap();
        fs::write(cfg.thumbnailer_dirs[1].join("y.thumbnailer"), body("other")).unwrap();
        let execs: Vec<_> = thumbnailers(&cfg).into_iter().map(|s| s.exec).collect();
        assert_eq!(execs, ["user %i %o", "other %i %o"]);
    }

    #[test]
    fn exec_codes_become_argv_without_a_shell() {
        let argv = exec_argv(
            "tool --in %i --out=%o -s %s \"%u x\" 100%% $HOME",
            Path::new("/a b/c.png"),
            Path::new("/o.png"),
            512,
            "file:///u",
        );
        assert_eq!(
            argv,
            [
                "tool",
                "--in",
                "/a b/c.png",
                "--out=/o.png",
                "-s",
                "512",
                "file:///u x",
                "100%",
                "$HOME"
            ]
        );
    }

    #[test]
    fn non_utf8_paths_reach_the_thumbnailer_byte_for_byte() {
        use std::os::unix::ffi::OsStrExt;
        let input = Path::new(OsStr::from_bytes(b"/tmp/caf\xe9.stl"));
        let argv = exec_argv("tool %i %o", input, Path::new("/o.png"), 256, "u");
        assert_eq!(argv[1].as_bytes(), b"/tmp/caf\xe9.stl");
        assert_eq!(argv[2].as_bytes(), b"/o.png");
    }

    #[test]
    fn exec_in_another_group_is_ignored() {
        let none: [PathBuf; 0] = [];
        let before = "[Desktop Entry]\nExec=wrong %i\n[Thumbnailer Entry]\nMimeType=image/a;\n";
        assert_eq!(parse_thumbnailer(before, &none), None);
        let after = "[Thumbnailer Entry]\nExec=right %i\nMimeType=image/a;\n[Other]\nExec=wrong\nMimeType=image/b;\n";
        let spec = parse_thumbnailer(after, &none).unwrap();
        assert_eq!(spec.exec, "right %i");
        assert_eq!(spec.mime_types, ["image/a"]);
    }

    #[test]
    fn the_heavier_glob_wins_and_ties_go_to_the_earlier_data_dir() {
        let mut db = MimeDb::default();
        db.add_globs("80:a/high:*.xx\n50:a/low:*.xx\n");
        assert_eq!(db.mime_for(Path::new("/f.xx")).as_deref(), Some("a/high"));
        let mut db = MimeDb::default();
        db.add_globs("50:a/low:*.yy\n80:a/high:*.yy\n");
        assert_eq!(db.mime_for(Path::new("/f.yy")).as_deref(), Some("a/high"));

        let t = TempDir::new().unwrap();
        let dirs = [t.path().join("first"), t.path().join("second")];
        for (d, mime) in dirs.iter().zip(["a/first", "a/second"]) {
            fs::create_dir_all(d.join("mime")).unwrap();
            fs::write(d.join("mime/globs2"), format!("50:{mime}:*.zz\n")).unwrap();
        }
        let db = MimeDb::load(&dirs);
        assert_eq!(db.mime_for(Path::new("/f.zz")).as_deref(), Some("a/first"));
    }

    #[test]
    fn relative_and_empty_xdg_entries_are_ignored() {
        let env = |pairs: &'static [(&str, &str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| OsString::from(*v))
            }
        };
        let cfg = Config::from_env(env(&[
            ("HOME", "/home/u"),
            ("XDG_DATA_DIRS", "/usr/share::rel/share:/opt/share:"),
            ("XDG_CACHE_HOME", "relative/cache"),
        ]));
        assert_eq!(cfg.thumbs_dir, Path::new("/home/u/.cache/thumbnails"));
        assert_eq!(
            cfg.data_dirs,
            [
                PathBuf::from("/home/u/.local/share"),
                PathBuf::from("/usr/share"),
                PathBuf::from("/opt/share")
            ]
        );
        assert_eq!(
            cfg.thumbnailer_dirs[1],
            Path::new("/usr/share/thumbnailers")
        );
        let cfg = Config::from_env(env(&[]));
        assert!(cfg.thumbs_dir.is_absolute());
        assert!(cfg.data_dirs.iter().all(|d| d.is_absolute()));
        assert_eq!(
            cfg.data_dirs,
            [
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share")
            ]
        );
    }

    #[test]
    fn dropping_the_service_ends_the_worker() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let (tx, rx) = mpsc::channel::<ThumbResult>();
        let svc = Thumbnails::new(cfg, move |r| {
            let _ = tx.send(r);
        });
        drop(svc);
        // The worker owns the only sender; it disconnects when the thread returns.
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn mime_comes_from_the_longest_matching_suffix() {
        let mut db = MimeDb::default();
        db.add_globs("# comment\n50:model/stl:*.stl\n50:application/gzip:*.gz\n50:application/x-compressed-tar:*.tar.gz\n50:text/x-readme:README\n");
        assert_eq!(
            db.mime_for(Path::new("/x/Part.STL")).as_deref(),
            Some("model/stl")
        );
        assert_eq!(
            db.mime_for(Path::new("/x/a.tar.gz")).as_deref(),
            Some("application/x-compressed-tar")
        );
        assert_eq!(
            db.mime_for(Path::new("/x/a.gz")).as_deref(),
            Some("application/gzip")
        );
        assert_eq!(db.mime_for(Path::new("/x/noext")), None);
    }

    fn fixture(root: &Path, w: u32, h: u32) -> PathBuf {
        let p = root.join("fixture.png");
        tiny_png(&p, w, h, &[]);
        p
    }

    #[test]
    fn generate_adds_chunks_scales_down_and_locks_down_permissions() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let fx = fixture(t.path(), 1024, 512);
        let sc = script(t.path(), "thumb", &format!("cp {} \"$2\"", fx.display()));
        let f = source(t.path(), "f.x", 1234);
        let out = generate(&cfg, [&spec_for(&sc)], &f, ThumbSize::Large).unwrap();
        let (w, h, text) = read_png(&out);
        assert_eq!((w, h), (256, 128));
        assert_eq!(text["Thumb::URI"], literal_uri(&f));
        assert_eq!(text["Thumb::MTime"], "1234");
        assert_eq!(
            fs::metadata(&out).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(out.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Hit(out.clone()));
        let leftovers: Vec<_> = fs::read_dir(out.parent().unwrap()).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "temp files removed");
    }

    #[test]
    fn generate_keeps_a_small_image_and_x_large_allows_512() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let fx = fixture(t.path(), 100, 50);
        let sc = script(t.path(), "thumb", &format!("cp {} \"$2\"", fx.display()));
        let f = source(t.path(), "f.x", 1);
        let out = generate(&cfg, [&spec_for(&sc)], &f, ThumbSize::XLarge).unwrap();
        assert_eq!((read_png(&out).0, read_png(&out).1), (100, 50));
        let fx2 = fixture(t.path(), 1000, 1000);
        let sc2 = script(t.path(), "thumb2", &format!("cp {} \"$2\"", fx2.display()));
        let out = generate(&cfg, [&spec_for(&sc2)], &f, ThumbSize::XLarge).unwrap();
        assert_eq!((read_png(&out).0, read_png(&out).1), (512, 512));
    }

    #[test]
    fn a_hanging_thumbnailer_is_killed_and_not_recorded_as_failed() {
        let t = TempDir::new().unwrap();
        let mut cfg = cfg_in(t.path());
        cfg.timeout = Duration::from_millis(300);
        let pidfile = t.path().join("child.pid");
        // The sleep is a grandchild: the group kill must reach it.
        let sc = script(
            t.path(),
            "hang",
            &format!("sleep 30 &\necho $! > {}\nwait", pidfile.display()),
        );
        let f = source(t.path(), "f.x", 7);
        let start = Instant::now();
        assert!(matches!(
            generate(&cfg, [&spec_for(&sc)], &f, ThumbSize::Large),
            Err(GenError::TimedOut)
        ));
        assert!(start.elapsed() < Duration::from_secs(3));
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Miss);
        let pid: i32 = fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        // SAFETY: signal 0 only probes for existence.
        let alive = unsafe { libc::kill(pid, 0) } == 0
            && !fs::read_to_string(format!("/proc/{pid}/stat"))
                .unwrap_or_default()
                .contains(") Z");
        assert!(!alive, "grandchild survived the timeout");
    }

    #[test]
    fn a_failing_thumbnailer_leaves_a_fail_entry() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let sc = script(t.path(), "bad", "exit 3");
        let f = source(t.path(), "f.x", 9);
        assert!(generate(&cfg, [&spec_for(&sc)], &f, ThumbSize::Large).is_err());
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Failed);
        let fail = cfg
            .thumbs_dir
            .join("fail/sextant-test")
            .join(format!("{}.png", thumb_name(&file_uri(&f))));
        assert_eq!(
            fs::metadata(fail).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn a_failing_thumbnailer_gives_way_to_the_next_one() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let fx = fixture(t.path(), 10, 10);
        let bad = script(t.path(), "bad", "exit 3");
        let good = script(t.path(), "good", &format!("cp {} \"$2\"", fx.display()));
        let f = source(t.path(), "f.x", 9);
        let made = generate(
            &cfg,
            [&spec_for(&bad), &spec_for(&good)],
            &f,
            ThumbSize::Large,
        );
        assert_eq!(
            lookup(&cfg, &f, ThumbSize::Large),
            Lookup::Hit(made.unwrap())
        );
        assert!(!cfg.thumbs_dir.join("fail").exists());
    }

    #[test]
    fn a_file_is_tried_again_when_one_of_its_thumbnailers_did_not_run() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let missing = ThumbnailerSpec {
            exec: "/nonexistent/prog %i %o".into(),
            mime_types: vec![],
        };
        let bad = spec_for(&script(t.path(), "bad", "exit 3"));
        let f = source(t.path(), "f.x", 9);
        assert!(generate(&cfg, [&missing, &bad], &f, ThumbSize::Large).is_err());
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Miss);
    }

    #[test]
    fn a_thumbnailer_writes_where_its_apparmor_profile_lets_it() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let fx = fixture(t.path(), 10, 10);
        let seen = t.path().join("seen");
        let body = format!(
            "echo \"$2\" > {}\ncp {} \"$2\"",
            seen.display(),
            fx.display()
        );
        let sc = script(t.path(), "thumb", &body);
        let f = source(t.path(), "f.x", 9);
        generate(&cfg, [&spec_for(&sc)], &f, ThumbSize::Large).unwrap();
        let output = fs::read_to_string(&seen).unwrap();
        assert!(
            output.starts_with("/tmp/.gnome_desktop_thumbnail."),
            "{output}"
        );
        assert!(!Path::new(output.trim()).exists(), "removed afterward");
    }

    #[test]
    fn a_missing_program_leaves_no_fail_entry() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let spec = ThumbnailerSpec {
            exec: "/nonexistent/prog %i %o".into(),
            mime_types: vec![],
        };
        let f = source(t.path(), "f.x", 9);
        assert!(matches!(
            generate(&cfg, [&spec], &f, ThumbSize::Large),
            Err(GenError::Spawn(_))
        ));
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Miss);
        assert!(!cfg.thumbs_dir.join("fail").exists());
    }

    #[test]
    fn unwritable_cache_leaves_no_fail_entry() {
        let t = TempDir::new().unwrap();
        let mut cfg = cfg_in(t.path());
        let fx = fixture(t.path(), 10, 10);
        let sc = script(t.path(), "thumb", &format!("cp {} \"$2\"", fx.display()));
        // A file where the cache directory should be.
        fs::write(t.path().join("blocker"), b"").unwrap();
        cfg.thumbs_dir = t.path().join("blocker/thumbnails");
        let f = source(t.path(), "f.x", 9);
        assert!(matches!(
            generate(&cfg, [&spec_for(&sc)], &f, ThumbSize::Large),
            Err(GenError::Io(_))
        ));
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Miss);
    }

    #[test]
    fn a_good_thumbnail_outranks_our_fail_entry() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let f = source(t.path(), "f.stl", 1000);
        let uri = literal_uri(&f);
        write_fail(&cfg, &format!("{}.png", thumb_name(&uri)), &uri, 1000);
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Failed);
        let good = cached(&cfg, "large", &f, "1000");
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Hit(good));
    }

    #[test]
    fn oversized_thumbnailer_output_is_rejected_before_allocation() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let fx = fixture(t.path(), 16385, 1);
        let sc = script(t.path(), "huge", &format!("cp {} \"$2\"", fx.display()));
        let f = source(t.path(), "f.x", 9);
        match generate(&cfg, [&spec_for(&sc)], &f, ThumbSize::Large) {
            Err(GenError::Failed(m)) => assert!(m.contains("too large"), "{m}"),
            other => panic!("{other:?}"),
        }
        let ok = fixture(t.path(), 16384, 1);
        let sc = script(t.path(), "wide", &format!("cp {} \"$2\"", ok.display()));
        let out = generate(&cfg, [&spec_for(&sc)], &f, ThumbSize::Large).unwrap();
        assert_eq!((read_png(&out).0, read_png(&out).1), (256, 1));
    }

    #[test]
    fn files_inside_the_cache_are_not_thumbnailed() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let mut mime = MimeDb::default();
        mime.add_globs("50:image/png:*.png\n");
        fs::create_dir_all(cfg.thumbs_dir.join("large")).unwrap();
        let inside = cfg.thumbs_dir.join("large/x.png");
        fs::write(&inside, b"x").unwrap();
        let fx = fixture(t.path(), 10, 10);
        let sc = script(t.path(), "ok", &format!("cp {} \"$2\"", fx.display()));
        let specs = [ThumbnailerSpec {
            exec: format!("{} %i %o", sc.display()),
            mime_types: vec!["image/png".into()],
        }];
        assert_eq!(
            resolve(&cfg, &mime, &specs, &inside, ThumbSize::Large),
            None
        );
    }

    #[test]
    fn a_stale_temp_file_does_not_block_generation() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let fx = fixture(t.path(), 10, 10);
        let sc = script(t.path(), "thumb", &format!("cp {} \"$2\"", fx.display()));
        let f = source(t.path(), "f.x", 9);
        let dir = cfg.thumbs_dir.join("large");
        fs::create_dir_all(&dir).unwrap();
        let pid = std::process::id();
        // Names the pre-randomized scheme would pick next: .tmp-<pid>-<counter>.png.
        let next = TMP_COUNTER.load(Ordering::Relaxed);
        for n in next..next + 200 {
            fs::write(dir.join(format!(".tmp-{pid}-{n}.png")), b"stale").unwrap();
        }
        assert!(generate(&cfg, [&spec_for(&sc)], &f, ThumbSize::Large).is_ok());
    }

    #[test]
    fn output_that_is_not_a_png_counts_as_failure() {
        let t = TempDir::new().unwrap();
        let cfg = cfg_in(t.path());
        let sc = script(t.path(), "junk", "echo junk > \"$2\"");
        let f = source(t.path(), "f.x", 9);
        assert!(generate(&cfg, [&spec_for(&sc)], &f, ThumbSize::Large).is_err());
        assert_eq!(lookup(&cfg, &f, ThumbSize::Large), Lookup::Failed);
    }

    #[test]
    fn new_requests_replace_the_queued_ones_and_run_in_order() {
        let t = TempDir::new().unwrap();
        let mut cfg = cfg_in(t.path());
        let fx = fixture(t.path(), 10, 10);
        let log = t.path().join("log");
        let go = t.path().join("go");
        let sc = script(
            t.path(),
            "slow",
            &format!(
                "echo \"$1\" >> {log}\nwhile [ ! -e {go} ]; do sleep 0.02; done\ncp {fx} \"$2\"",
                log = log.display(),
                go = go.display(),
                fx = fx.display()
            ),
        );
        fs::create_dir_all(&cfg.thumbnailer_dirs[0]).unwrap();
        fs::write(
            cfg.thumbnailer_dirs[0].join("t.thumbnailer"),
            format!(
                "[Thumbnailer Entry]\nExec={} %i %o\nMimeType=image/x-test;\n",
                sc.display()
            ),
        )
        .unwrap();
        fs::create_dir_all(t.path().join("share/mime")).unwrap();
        fs::write(
            t.path().join("share/mime/globs2"),
            "50:image/x-test:*.tst\n",
        )
        .unwrap();
        cfg.data_dirs = vec![t.path().join("share")];
        let [a, b, c, d] = ["a.tst", "b.tst", "c.tst", "d.tst"].map(|n| source(t.path(), n, 5));
        let (tx, rx) = mpsc::channel();
        let svc = Thumbnails::new(cfg, move |r| {
            let _ = tx.send(r);
        });
        svc.request([(a.clone(), Want::Row)]);
        while !fs::read_to_string(&log).is_ok_and(|s| s.contains("a.tst")) {
            std::thread::sleep(Duration::from_millis(10));
        }
        svc.request([(b, Want::Row)]);
        svc.request([(c.clone(), Want::Row), (d.clone(), Want::Row)]);
        fs::write(&go, "").unwrap();
        let first = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let second = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let third = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!((first.path, second.path.clone(), third.path), (a, c, d));
        assert!(second.thumbnail.is_some());
        assert!(
            rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "b was dropped"
        );
        let started = fs::read_to_string(&log).unwrap();
        assert!(!started.contains("b.tst"));
    }

    /// Manual check: `THUMB_REAL_FILE=<file> THUMB_REAL_OUT=<dir> cargo test --release real_file -- --ignored`
    #[test]
    #[ignore]
    fn real_file_through_the_installed_thumbnailers() {
        let file = PathBuf::from(std::env::var("THUMB_REAL_FILE").unwrap());
        let mut cfg = Config::from_system();
        cfg.thumbs_dir = PathBuf::from(std::env::var("THUMB_REAL_OUT").unwrap());
        cfg.timeout = Duration::from_secs(30);
        let mime = MimeDb::load(&cfg.data_dirs);
        let specs = thumbnailers(&cfg);
        let out = resolve(&cfg, &mime, &specs, &file, ThumbSize::XLarge).expect("thumbnail");
        println!("THUMB {}", out.display());
    }

    #[test]
    fn each_error_reads_as_a_sentence_with_its_detail() {
        assert_eq!(GenError::NoSource.to_string(), "the file is gone");
        assert_eq!(GenError::TimedOut.to_string(), "the thumbnailer timed out");
        assert_eq!(
            GenError::Spawn("nope: not found".into()).to_string(),
            "could not start the thumbnailer: nope: not found"
        );
        assert_eq!(
            GenError::Io("disk full".into()).to_string(),
            "cache error: disk full"
        );
        assert_eq!(
            GenError::Failed("exit 1".into()).to_string(),
            "the thumbnailer failed: exit 1"
        );
    }
}

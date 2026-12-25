//! Thumbnail PNGs decoded once into image handles for the preview pane and the result rows.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use cosmic::widget::image::Handle;

use crate::layout;
use crate::thumbnails::{Rgba, fit_box, fit_within, size_within, within_cap};

/// Files' small pictures kept; one is at most about 270 KiB.
const CAPACITY: usize = 40;
/// Files' large pictures kept; one is at most about 1 MiB, at scale 2.
const LARGE_CAPACITY: usize = 6;
/// The longer side of a row's picture: the row's 32 px icon at scale 2.
const ROW_PIXELS: u32 = 64;
/// The longer side of a small picture for the pane, shown until the large one is there.
const SMALL_PIXELS: u32 = 256;

/// A picture for the preview pane and the size it is drawn at, in logical pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct PanePicture {
    pub handle: Handle,
    pub size: (u32, u32),
}

/// `img` scaled down to the pixels that `size` covers at `scale`.
fn for_screen(img: Rgba, size: (u32, u32), scale: f32) -> Rgba {
    let device = |side: u32| (side as f32 * scale).round() as u32;
    fit_box(img, device(size.0), device(size.1))
}

fn handle(img: Rgba) -> Handle {
    Handle::from_rgba(img.w, img.h, img.px)
}

/// One picture at both sizes it is drawn. The small one keeps a row cheap to redraw.
#[derive(Debug, Clone)]
pub struct Thumb {
    pub pane: PanePicture,
    pub row: Handle,
}

/// A thumbnail file as it was when it was read.
type Stamp = (PathBuf, SystemTime, u64);

/// The pictures of thumbnail PNGs: decoded on first use and kept while the file is unchanged,
/// so showing the same file again neither reads nor decodes it.
#[derive(Default)]
pub struct ThumbCache {
    handles: HashMap<Stamp, Thumb>,
    /// Large pictures with the scale they were made for, oldest first.
    large: VecDeque<(Stamp, f32, PanePicture)>,
}

impl ThumbCache {
    /// The small pictures. `None` when the file is missing or is not a PNG this can read.
    pub fn thumb(&mut self, png: &Path) -> Option<Thumb> {
        let stamp = stamp(png)?;
        if let Some(known) = self.handles.get(&stamp) {
            return Some(known.clone());
        }
        let (w, h, px) = decode_rgba(png)?;
        let size = layout::file_picture_size(w, h);
        Some(self.keep_small(stamp, Rgba { w, h, px }, size))
    }

    /// The small pictures and the pane's large one, sharp at `scale`.
    pub fn with_large(&mut self, png: &Path, scale: f32) -> Option<(Thumb, PanePicture)> {
        let stamp = stamp(png)?;
        let known = self
            .large
            .iter()
            .find(|(s, at, _)| *s == stamp && *at == scale)
            .map(|(_, _, picture)| picture.clone());
        if let Some(large) = known {
            return Some((self.thumb(png)?, large));
        }
        let (w, h, px) = decode_rgba(png)?;
        let size = layout::file_picture_size(w, h);
        let img = for_screen(Rgba { w, h, px }, size, scale);
        let small = match self.handles.get(&stamp) {
            Some(known) => known.clone(),
            None => self.keep_small(stamp.clone(), img.clone(), size),
        };
        let large = PanePicture {
            handle: handle(img),
            size,
        };
        if self.large.len() >= LARGE_CAPACITY {
            self.large.pop_front();
        }
        self.large.push_back((stamp, scale, large.clone()));
        Some((small, large))
    }

    fn keep_small(&mut self, stamp: Stamp, img: Rgba, size: (u32, u32)) -> Thumb {
        let img = fit_within(img, SMALL_PIXELS);
        let row = fit_within(img.clone(), ROW_PIXELS);
        let thumb = Thumb {
            pane: PanePicture {
                handle: handle(img),
                size,
            },
            row: handle(row),
        };
        if self.handles.len() >= CAPACITY {
            self.handles.clear();
        }
        self.handles.insert(stamp, thumb.clone());
        thumb
    }
}

fn stamp(png: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(png).ok()?;
    Some((png.to_path_buf(), meta.modified().ok()?, meta.len()))
}

/// Pictures kept: a screenful of rows, the pane's, and a few to go back to. One is at most
/// about 1 MiB, at scale 2.
pub const PICTURE_CAPACITY: usize = 12;

/// Copied images' pictures by row key, oldest dropped first.
#[derive(Default)]
pub struct PictureCache {
    entries: VecDeque<(String, Option<Thumb>)>,
    /// Bumped by [`PictureCache::clear`]; a decode started before it is dropped.
    epoch: u64,
    /// Rows deleted since the last clear: their late decodes are dropped.
    gone: HashSet<String>,
}

impl PictureCache {
    /// `Some(None)` for an image already found unreadable.
    pub fn get(&self, key: &str) -> Option<Option<Thumb>> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, h)| h.clone())
    }

    /// The epoch a decode started now belongs to.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Keeps a decode's result unless its row was deleted or the cache cleared since it
    /// started (`epoch`). False when it was dropped.
    pub fn accept(&mut self, key: String, epoch: u64, picture: Option<Thumb>) -> bool {
        if epoch != self.epoch || self.gone.contains(&key) {
            return false;
        }
        self.insert(key, picture);
        true
    }

    /// Keeps only the rows `keep` says still exist (the store pruned the others).
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.entries.retain(|(k, _)| keep(k));
    }

    /// Forgets every picture, for a screen with another scale.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.epoch += 1;
    }

    fn insert(&mut self, key: String, picture: Option<Thumb>) {
        self.entries.retain(|(k, _)| *k != key);
        if self.entries.len() >= PICTURE_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back((key, picture));
    }

    /// Forgets a row's picture (its entry was deleted), and drops a decode still running for it.
    pub fn remove(&mut self, key: &str) {
        self.entries.retain(|(k, _)| k != key);
        self.gone.insert(key.to_string());
    }
}

/// The newest [`PICTURE_CAPACITY`] keys noted; noting one more names the key to drop.
#[derive(Default)]
pub struct RecentKeys(VecDeque<String>);

impl RecentKeys {
    /// Notes `key` as newest; returns the keys that fell out.
    pub fn note(&mut self, key: &str) -> Vec<String> {
        self.0.retain(|k| k != key);
        self.0.push_back(key.to_string());
        let mut out = Vec::new();
        while self.0.len() > PICTURE_CAPACITY {
            out.extend(self.0.pop_front());
        }
        out
    }

    pub fn forget(&mut self, key: &str) {
        self.0.retain(|k| k != key);
    }
}

/// The PNG at `path` decoded once: scaled down to fit the pane's picture box, sharp at `scale`,
/// and the row's picture made from that.
/// `None` when the file is missing or not a PNG this can read.
pub fn picture(path: &Path, scale: f32) -> Option<Thumb> {
    let (w, h, px) = decode_rgba(path)?;
    let (box_w, box_h) = layout::pane_picture_size();
    let size = size_within(w, h, box_w, box_h);
    let img = for_screen(Rgba { w, h, px }, size, scale);
    let row = fit_within(img.clone(), ROW_PIXELS);
    Some(Thumb {
        pane: PanePicture {
            handle: handle(img),
            size,
        },
        row: handle(row),
    })
}

/// Width, height and RGBA bytes of a PNG of any color type or depth.
/// `None` for a file that is missing, broken or over the size cap ([`within_cap`]).
fn decode_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let (w, h) = reader.info().size();
    let bytes = reader.output_buffer_size()?;
    if !within_cap(w, h) || bytes as u64 > u64::from(w) * u64::from(h) * 8 {
        return None;
    }
    let mut buf = vec![0; bytes];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Indexed => return None,
    };
    Some((info.width, info.height, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_png(path: &Path, w: u32, h: u32, color: png::ColorType, data: &[u8]) {
        let mut enc = png::Encoder::new(std::fs::File::create(path).unwrap(), w, h);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(data).unwrap();
    }

    #[test]
    fn rgb_and_gray_pixels_come_out_as_opaque_rgba() {
        let dir = TempDir::new().unwrap();
        let rgb = dir.path().join("rgb.png");
        write_png(&rgb, 2, 1, png::ColorType::Rgb, &[10, 20, 30, 40, 50, 60]);
        assert_eq!(
            decode_rgba(&rgb),
            Some((2, 1, vec![10, 20, 30, 255, 40, 50, 60, 255]))
        );
        let gray = dir.path().join("gray.png");
        write_png(&gray, 1, 2, png::ColorType::GrayscaleAlpha, &[7, 100, 9, 0]);
        assert_eq!(
            decode_rgba(&gray),
            Some((1, 2, vec![7, 7, 7, 100, 9, 9, 9, 0]))
        );
    }

    fn dims(h: &Handle) -> (u32, u32) {
        match h {
            Handle::Rgba { width, height, .. } => (*width, *height),
            _ => panic!("not raw pixels"),
        }
    }

    /// The pixels and the drawn size of a pane picture.
    fn pane_dims(p: &PanePicture) -> ((u32, u32), (u32, u32)) {
        (dims(&p.handle), p.size)
    }

    fn opaque_png(dir: &TempDir, name: &str, w: u32, h: u32) -> PathBuf {
        let path = dir.path().join(name);
        let data = vec![9; (w * h * 4) as usize];
        write_png(&path, w, h, png::ColorType::Rgba, &data);
        path
    }

    #[test]
    fn a_copied_picture_fits_the_pane_box_with_the_pixels_of_the_screen() {
        let dir = TempDir::new().unwrap();
        let at = |name: &str, w: u32, h: u32, scale: f32| {
            let p = picture(&opaque_png(&dir, name, w, h), scale).unwrap();
            (pane_dims(&p.pane), dims(&p.row))
        };
        // The box is 355x170. 1600x900: the height limits; 706x196: the width limits.
        assert_eq!(
            at("a.png", 1600, 900, 1.0),
            (((302, 170), (302, 170)), (64, 36))
        );
        assert_eq!(
            at("b.png", 706, 196, 1.0),
            (((355, 99), (355, 99)), (64, 18))
        );
        // At scale 2 the same size has twice the pixels, or all there are.
        assert_eq!(
            at("a.png", 1600, 900, 2.0),
            (((604, 340), (302, 170)), (64, 36))
        );
        assert_eq!(
            at("b.png", 706, 196, 2.0),
            (((706, 196), (355, 99)), (64, 18))
        );
        // Never enlarged.
        assert_eq!(
            at("c.png", 100, 50, 2.0),
            (((100, 50), (100, 50)), (64, 32))
        );
        assert_eq!(at("d.png", 40, 20, 1.0), (((40, 20), (40, 20)), (40, 20)));
    }

    #[test]
    fn a_broken_or_missing_picture_has_no_handle() {
        let dir = TempDir::new().unwrap();
        let junk = dir.path().join("1.blob");
        std::fs::write(&junk, "not a png").unwrap();
        assert!(picture(&junk, 1.0).is_none());
        assert!(picture(&dir.path().join("2.blob"), 1.0).is_none());
    }

    #[test]
    fn the_picture_cache_forgets_the_oldest_past_its_capacity() {
        let mut cache = PictureCache::default();
        let one = Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
        let pic = Thumb {
            pane: PanePicture {
                handle: one.clone(),
                size: (1, 1),
            },
            row: one,
        };
        for i in 0..=PICTURE_CAPACITY {
            cache.insert(format!("clip:{i}"), Some(pic.clone()));
        }
        assert!(cache.get("clip:0").is_none());
        assert!(cache.get("clip:1").is_some());
        assert!(cache.get(&format!("clip:{PICTURE_CAPACITY}")).is_some());
        // Inserting a key again keeps one copy and makes it the newest.
        cache.insert("clip:1".into(), Some(pic.clone()));
        cache.insert("clip:new".into(), Some(pic));
        assert!(cache.get("clip:1").is_some());
        assert!(cache.get("clip:2").is_none());
    }

    fn pic() -> Thumb {
        let one = Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
        Thumb {
            pane: PanePicture {
                handle: one.clone(),
                size: (1, 1),
            },
            row: one,
        }
    }

    #[test]
    fn a_decode_finishing_after_a_delete_is_dropped() {
        let mut cache = PictureCache::default();
        let started = cache.epoch();
        assert!(cache.accept("clip:1".into(), started, Some(pic())));
        // Deleted while a decode runs.
        cache.remove("clip:2");
        assert!(!cache.accept("clip:2".into(), started, Some(pic())));
        assert!(cache.get("clip:2").is_none());
    }

    #[test]
    fn a_new_screen_scale_drops_every_picture_and_the_decodes_under_way() {
        let mut cache = PictureCache::default();
        let started = cache.epoch();
        cache.accept("clip:1".into(), started, Some(pic()));
        cache.clear();
        assert!(cache.get("clip:1").is_none());
        assert!(!cache.accept("clip:2".into(), started, Some(pic())));
        assert!(cache.accept("clip:2".into(), cache.epoch(), Some(pic())));
    }

    #[test]
    fn pruned_rows_are_dropped_from_the_cache() {
        let mut cache = PictureCache::default();
        for k in ["clip:1", "clip:2", "clip:3"] {
            cache.accept(k.into(), cache.epoch(), Some(pic()));
        }
        cache.retain(|k| k != "clip:2");
        assert!(cache.get("clip:1").is_some() && cache.get("clip:3").is_some());
        assert!(cache.get("clip:2").is_none());
    }

    #[test]
    fn recent_keys_name_the_oldest_past_the_capacity_and_ignore_repeats() {
        let mut recent = RecentKeys::default();
        for i in 0..PICTURE_CAPACITY {
            assert!(recent.note(&format!("clip:{i}")).is_empty());
        }
        // Noting a key again makes it newest, so it is not the one that falls out.
        assert!(recent.note("clip:0").is_empty());
        assert_eq!(recent.note("clip:new"), ["clip:1"]);
        assert_eq!(recent.note("clip:newer"), ["clip:2"]);
        recent.forget("clip:3");
        assert!(recent.note("clip:newest").is_empty());
    }

    #[test]
    fn a_failed_picture_is_remembered_and_a_deleted_one_forgotten() {
        let mut cache = PictureCache::default();
        assert!(cache.get("clip:1").is_none());
        cache.insert("clip:1".into(), None);
        assert_eq!(cache.get("clip:1").map(|p| p.is_none()), Some(true));
        cache.remove("clip:1");
        assert!(cache.get("clip:1").is_none());
    }

    /// A PNG header that claims `w`x`h` RGBA pixels with no pixel data behind it.
    fn header_only_png(path: &Path, w: u32, h: u32) {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&ihdr);
        out.extend_from_slice(&[0; 4]);
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn a_header_claiming_a_huge_size_has_no_picture() {
        let dir = TempDir::new().unwrap();
        let huge = dir.path().join("huge.png");
        header_only_png(&huge, 30_000, 30_000);
        assert!(decode_rgba(&huge).is_none());
        assert!(picture(&huge, 1.0).is_none());
    }

    #[test]
    fn a_real_png_just_over_the_cap_has_no_picture() {
        // Valid and decodable without the cap: 6001x6000 gray is 36 million pixels plus 6000.
        let dir = TempDir::new().unwrap();
        let over = dir.path().join("over.png");
        write_png(
            &over,
            6001,
            6000,
            png::ColorType::Grayscale,
            &vec![0; 6001 * 6000],
        );
        assert!(decode_rgba(&over).is_none());
        assert!(picture(&over, 1.0).is_none());
        let at = dir.path().join("at.png");
        write_png(
            &at,
            6000,
            6000,
            png::ColorType::Grayscale,
            &vec![0; 6000 * 6000],
        );
        assert!(decode_rgba(&at).is_some());
    }

    #[test]
    fn a_normal_8k_screenshot_still_decodes() {
        let dir = TempDir::new().unwrap();
        let p = dir.path().join("8k.png");
        write_png(
            &p,
            7680,
            4320,
            png::ColorType::Rgba,
            &vec![0; 7680 * 4320 * 4],
        );
        let (w, h, px) = decode_rgba(&p).unwrap();
        assert_eq!((w, h, px.len()), (7680, 4320, 7680 * 4320 * 4));
    }

    #[test]
    fn a_missing_or_broken_file_has_no_handle() {
        let dir = TempDir::new().unwrap();
        let mut cache = ThumbCache::default();
        assert!(cache.thumb(&dir.path().join("none.png")).is_none());
        let junk = dir.path().join("junk.png");
        std::fs::write(&junk, "not a png").unwrap();
        assert!(cache.thumb(&junk).is_none());
    }

    #[test]
    fn a_files_small_and_large_pictures_are_drawn_at_the_same_size() {
        let dir = TempDir::new().unwrap();
        let small = opaque_png(&dir, "256.png", 256, 144);
        let large = opaque_png(&dir, "1024.png", 1024, 576);
        let mut cache = ThumbCache::default();
        let thumb = cache.thumb(&small).unwrap();
        assert_eq!(dims(&thumb.row), (64, 36));
        assert_eq!(pane_dims(&thumb.pane), ((256, 144), (302, 170)));
        let (_, sharp) = cache.with_large(&large, 2.0).unwrap();
        assert_eq!(pane_dims(&sharp), ((604, 340), (302, 170)));
        let (thumb, plain) = cache.with_large(&large, 1.0).unwrap();
        assert_eq!(pane_dims(&plain), ((302, 170), (302, 170)));
        // What the rows and the next show keep is small whatever it was made from.
        assert_eq!(pane_dims(&thumb.pane), ((256, 144), (302, 170)));
        assert_eq!(dims(&thumb.row), (64, 36));
    }

    #[test]
    fn a_few_large_pictures_are_kept_and_the_oldest_dropped() {
        let dir = TempDir::new().unwrap();
        let mut cache = ThumbCache::default();
        let files: Vec<_> = (0..=LARGE_CAPACITY)
            .map(|i| opaque_png(&dir, &format!("{i}.png"), 300, 100 + i as u32))
            .collect();
        let mut id = |file: &Path| cache.with_large(file, 1.0).unwrap().1.handle.id();
        let first = id(&files[0]);
        assert_eq!(id(&files[0]), first);
        let last = files.iter().map(|f| id(f)).last().unwrap();
        assert_eq!(id(&files[LARGE_CAPACITY]), last);
        assert_ne!(id(&files[0]), first);
    }

    #[test]
    fn an_unchanged_file_is_decoded_once_and_a_rewritten_one_again() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("t.png");
        write_png(&path, 1, 1, png::ColorType::Rgba, &[1, 2, 3, 4]);
        let mut cache = ThumbCache::default();
        let first = cache.thumb(&path).unwrap().row;
        assert_eq!(cache.thumb(&path).unwrap().row.id(), first.id());
        write_png(&path, 2, 1, png::ColorType::Rgba, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_ne!(cache.thumb(&path).unwrap().row.id(), first.id());
    }
}

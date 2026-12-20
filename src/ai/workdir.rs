//! The folder a question runs in: new, empty, readable by the user alone, and
//! removed afterwards. The tool sees nothing of the user's session there.

use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub struct Workdir {
    path: PathBuf,
}

impl Workdir {
    /// A new folder under the user's runtime directory.
    pub fn create() -> io::Result<Workdir> {
        Workdir::create_in(&default_root())
    }

    /// A new folder inside `root`, which is made when missing and refused when
    /// it belongs to someone else or is a link.
    pub fn create_in(root: &Path) -> io::Result<Workdir> {
        private_dir(root)?;
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("{}-{n}", std::process::id()));
        // A leftover from an earlier run of this process id.
        let _ = std::fs::remove_dir_all(&path);
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Workdir { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes a file the tool is pointed at; returns its path.
    pub fn write(&self, name: &str, content: &str) -> io::Result<PathBuf> {
        let path = self.path.join(name);
        std::fs::write(&path, content)?;
        Ok(path)
    }
}

impl Drop for Workdir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn default_root() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) => PathBuf::from(dir).join("cosmic-ext-sextant-ask"),
        // SAFETY: geteuid has no preconditions.
        None => std::env::temp_dir().join(format!("cosmic-ext-sextant-ask-{}", unsafe {
            libc::geteuid()
        })),
    }
}

/// Makes `dir` if needed and checks that it is a real folder owned by this user,
/// closed to everyone else.
fn private_dir(dir: &Path) -> io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = std::fs::symlink_metadata(dir)?;
    // SAFETY: geteuid has no preconditions.
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other(format!(
            "{} is not a folder of this user",
            dir.display()
        )));
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("sextant-wd-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn the_folder_is_new_empty_and_closed_to_others() {
        let root = temp_root("mode");
        let a = Workdir::create_in(&root).unwrap();
        let b = Workdir::create_in(&root).unwrap();
        assert_ne!(a.path(), b.path());
        for d in [&root, &a.path().to_path_buf()] {
            let mode = std::fs::metadata(d).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", d.display());
        }
        assert_eq!(std::fs::read_dir(a.path()).unwrap().count(), 0);
        drop((a, b));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_folder_is_removed_with_its_files() {
        let root = temp_root("drop");
        let w = Workdir::create_in(&root).unwrap();
        let file = w.write("policy.toml", "x").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "x");
        let path = w.path().to_path_buf();
        drop(w);
        assert!(!path.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_looser_existing_root_is_closed_and_a_link_is_refused() {
        let root = temp_root("loose");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        drop(Workdir::create_in(&root).unwrap());
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::remove_dir_all(&root).unwrap();

        let target = temp_root("target");
        std::fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, &root).unwrap();
        assert!(Workdir::create_in(&root).is_err());
        std::fs::remove_file(&root).unwrap();
        std::fs::remove_dir_all(&target).unwrap();
    }
}

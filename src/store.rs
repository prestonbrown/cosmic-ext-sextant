//! Writes small state files off the UI thread, in the order they were asked for,
//! each by write-then-rename so a crash never leaves half a file.

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::sync::{LazyLock, Mutex};

enum Job {
    Write(PathBuf, String),
    /// Answered once every earlier write has landed.
    #[cfg(test)]
    Flush(Sender<()>),
}

static WRITER: LazyLock<Mutex<Sender<Job>>> = LazyLock::new(|| {
    let (tx, rx) = channel::<Job>();
    std::thread::Builder::new()
        .name("sextant-store".into())
        .spawn(move || {
            for job in rx {
                match job {
                    Job::Write(path, text) => write_now(&path, &text),
                    #[cfg(test)]
                    Job::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        })
        .expect("spawn the state writer");
    Mutex::new(tx)
});

/// Queues `text` to replace the file at `path`.
pub fn save(path: PathBuf, text: String) {
    let _ = WRITER.lock().unwrap().send(Job::Write(path, text));
}

/// Waits until every queued write has landed.
#[cfg(test)]
pub fn flush() {
    let (tx, rx) = channel();
    if WRITER.lock().unwrap().send(Job::Flush(tx)).is_ok() {
        let _ = rx.recv();
    }
}

/// Writes the file whole, readable by the user only: these files hold what
/// the user searched for and opened.
pub fn write_now(path: &std::path::Path, text: &str) {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if let Some(dir) = path.parent() {
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir);
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()));
    if written.is_ok() {
        let _ = std::fs::rename(tmp, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sextant-store-mode-{}", std::process::id()));
        let path = dir.join("state").join("history.txt");
        write_now(&path, "firefox\n");
        write_now(&path, "firefox\nterm\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "firefox\nterm\n");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_last_save_wins_and_lands() {
        let dir = std::env::temp_dir().join(format!("sextant-store-{}", std::process::id()));
        let path = dir.join("sub/state.txt");
        for i in 0..100 {
            save(path.clone(), format!("v{i}"));
        }
        flush();
        let got = std::fs::read_to_string(&path).ok();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got.as_deref(), Some("v99"));
    }
}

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

pub fn write_now(path: &std::path::Path, text: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(tmp, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

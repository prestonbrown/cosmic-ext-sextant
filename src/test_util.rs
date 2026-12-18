//! Helpers shared by unit tests.

use std::path::Path;

/// Writes an executable `/bin/sh` script at `path`.
///
/// A separate `install` process writes the final file. Writing it from the test
/// process would leave the write handle in any child another test thread forks at
/// that moment, and running the script before that child execs fails with
/// "Text file busy".
pub fn write_script(path: &Path, body: &str) {
    let source = path.with_extension("script-source");
    std::fs::write(&source, format!("#!/bin/sh\n{body}\n")).unwrap();
    let status = std::process::Command::new("install")
        .arg("-m755")
        .arg(&source)
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "install {} failed", path.display());
    std::fs::remove_file(&source).unwrap();
}

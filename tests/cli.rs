//! The command-line surface that needs no service and no display.

use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_cosmic-ext-sextant"))
        .args(args)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .output()
        .expect("run the binary")
}

#[test]
fn version_prints_the_name_and_a_dotted_version() {
    for flag in ["--version", "-V"] {
        let out = run(&[flag]);
        assert!(out.status.success(), "{flag}");
        let text = String::from_utf8(out.stdout).unwrap();
        let version = text
            .trim_end()
            .strip_prefix("cosmic-ext-sextant ")
            .unwrap_or_else(|| panic!("unexpected output {text:?}"));
        let parts: Vec<&str> = version.split('.').collect();
        assert_eq!(parts.len(), 3, "{version}");
        assert!(parts.iter().all(|p| p.parse::<u32>().is_ok()), "{version}");
    }
}

#[test]
fn help_succeeds_and_an_unknown_command_fails_with_usage() {
    let help = run(&["--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("usage:"));

    let bad = run(&["frobnicate"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("usage:"));
}

#[test]
fn without_a_compositor_serve_and_toggle_say_so_in_one_line_and_fail() {
    let dir = std::env::temp_dir().join(format!("sextant-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("s.sock");
    for cmd in ["serve", "toggle"] {
        let out = Command::new(env!("CARGO_BIN_EXE_cosmic-ext-sextant"))
            .arg(cmd)
            .env("SEXTANT_SOCKET", &sock)
            .env("XDG_RUNTIME_DIR", &dir)
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .output()
            .expect("run the binary");
        assert_eq!(out.status.code(), Some(1), "{cmd}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(err.trim_end().lines().count(), 1, "{cmd}: {err}");
        assert!(err.contains("Wayland"), "{cmd}: {err}");
        assert!(!err.contains("panicked"), "{cmd}: {err}");
        assert!(!sock.exists(), "{cmd} left a socket behind");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn quit_with_no_service_running_is_not_an_error() {
    let dir = std::env::temp_dir().join(format!("sextant-quit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_cosmic-ext-sextant"))
        .arg("quit")
        .env("SEXTANT_SOCKET", dir.join("none.sock"))
        .output()
        .expect("run the binary");
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("not running"));
}

//! cosmic-ext-sextant: a fast keyboard launcher for COSMIC.
//!
//!   cosmic-ext-sextant serve    the resident service (started with the session)
//!   cosmic-ext-sextant toggle   show the launcher, or hide it if shown (bind to Super)
//!   cosmic-ext-sextant show | hide
//!   cosmic-ext-sextant settings   the settings window

mod accounts;
mod ai;
mod app;
mod clipboard;
mod config;
mod engine;
mod frecency;
mod fuzzy;
mod history;
mod ipc;
mod providers;
mod settings;
mod store;
mod superkey;

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::time::{Duration, Instant};

use ipc::{Command, log, now_us};

fn main() {
    let arg = std::env::args().nth(1);
    let result: Result<(), Box<dyn std::error::Error>> = match arg.as_deref() {
        Some("serve") => serve(),
        Some("toggle") => send(Command::Toggle { sent_us: now_us() }, true).map_err(Into::into),
        Some("show") => send(Command::Show { sent_us: now_us() }, true).map_err(Into::into),
        Some("settings") => settings::run(),
        Some("hide") => send(Command::Hide, false).map_err(Into::into),
        _ => {
            eprintln!("usage: cosmic-ext-sextant serve | toggle | show | hide | settings");
            std::process::exit(2);
        }
    };
    if let Err(e) = result {
        log(&format!("error: {e}"));
        std::process::exit(1);
    }
}

fn serve() -> Result<(), Box<dyn std::error::Error>> {
    // Claim the socket before the UI starts: a second `serve` (autostart and a
    // Super press racing at login) exits here instead of orphaning the first.
    let Some((_claim, listener)) = ipc::claim(&ipc::socket_path())? else {
        log("a service is already running");
        return Ok(());
    };
    ipc::set_listener(listener);
    let settings = cosmic::app::Settings::default()
        .no_main_window(true)
        .exit_on_close(false);
    cosmic::app::run::<app::Sextant>(settings, ())?;
    Ok(())
}

/// Sends one command. With `start`, a missing service is started and the
/// command retried for up to three seconds, unless SEXTANT_NO_START is set
/// (test runs, where a fresh service would use the real home folders).
fn send(cmd: Command, start: bool) -> std::io::Result<()> {
    let path = ipc::socket_path();
    let start = start && std::env::var_os("SEXTANT_NO_START").is_none();
    let mut stream = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(_) if start => {
            start_service()?;
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match UnixStream::connect(&path) {
                    Ok(s) => break s,
                    Err(e) if Instant::now() > deadline => return Err(e),
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        }
        Err(e) => return Err(e),
    };
    stream.write_all(cmd.to_line().as_bytes())
}

fn start_service() -> std::io::Result<()> {
    log("no service running; starting one");
    let exe = std::env::current_exe()?;
    let log_path = ipc::socket_path().with_extension("log");
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    std::process::Command::new(exe)
        .arg("serve")
        .stdin(std::process::Stdio::null())
        .stdout(log_file.try_clone()?)
        .stderr(log_file)
        .process_group(0)
        .spawn()?;
    Ok(())
}

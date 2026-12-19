//! cosmic-ext-sextant: a fast keyboard launcher for COSMIC.
//!
//!   cosmic-ext-sextant serve    the resident service (started with the session)
//!   cosmic-ext-sextant toggle   show the launcher, or hide it if shown (bind to Super)
//!   cosmic-ext-sextant show | hide
//!   cosmic-ext-sextant preview   preview the selected file; exit 0 if Sextant is open
//!   cosmic-ext-sextant settings   the settings window
//!   cosmic-ext-sextant --version | --help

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
mod layout;
mod pane;
mod previewer;
mod providers;
mod settings;
mod store;
mod superkey;
#[cfg(test)]
mod test_util;
mod thumb_image;
mod thumbnails;
mod view;

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::time::{Duration, Instant};

use ipc::{Command, log, now_us};

const USAGE: &str =
    "usage: cosmic-ext-sextant serve | toggle | show | hide | preview | settings | --version";

fn main() {
    let arg = std::env::args().nth(1);
    let result: Result<(), Box<dyn std::error::Error>> = match arg.as_deref() {
        Some("serve") => serve(),
        Some("toggle") => send(Command::Toggle { sent_us: now_us() }, true).map_err(Into::into),
        Some("show") => send(Command::Show { sent_us: now_us() }, true).map_err(Into::into),
        Some("settings") => settings::run(),
        Some("hide") => send(Command::Hide, false).map_err(Into::into),
        Some("preview") => std::process::exit(if preview() { 0 } else { 1 }),
        Some("--version" | "-V") => {
            println!("cosmic-ext-sextant {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Some("--help" | "-h") => {
            println!("{USAGE}");
            return;
        }
        _ => {
            eprintln!("{USAGE}");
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
    log_to_file_unless_terminal();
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

/// How long `preview` waits for the service. The previewer's own key waits on this
/// command, so a stuck service must not hold it up.
const PREVIEW_TIMEOUT: Duration = Duration::from_millis(300);

/// Hands the running service the preview key. True when Sextant is showing, even with
/// nothing to preview selected: the key was meant for Sextant, and a caller that carried on
/// would act on the window behind it. False when it is hidden or no service answers.
fn preview() -> bool {
    use std::io::{BufRead, BufReader};
    let Ok(mut stream) = UnixStream::connect(ipc::socket_path()) else {
        return false;
    };
    if stream.set_read_timeout(Some(PREVIEW_TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(PREVIEW_TIMEOUT)).is_err()
        || stream
            .write_all(Command::Preview.to_line().as_bytes())
            .is_err()
    {
        return false;
    }
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).is_ok() && ipc::handled(&reply)
}

fn start_service() -> std::io::Result<()> {
    log("no service running; starting one");
    let exe = std::env::current_exe()?;
    std::process::Command::new(exe)
        .arg("serve")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()?;
    Ok(())
}

/// Sends the service's stdout and stderr to the log beside the socket, however it
/// was started (session autostart, a client, by hand), unless a terminal is watching.
fn log_to_file_unless_terminal() {
    use std::io::IsTerminal;
    use std::os::fd::AsRawFd;
    if std::io::stderr().is_terminal() {
        return;
    }
    let path = ipc::socket_path().with_extension("log");
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(file) => unsafe {
            libc::dup2(file.as_raw_fd(), libc::STDOUT_FILENO);
            libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO);
        },
        Err(e) => log(&format!("can't open {}: {e}", path.display())),
    }
}

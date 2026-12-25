//! cosmic-ext-sextant: a fast keyboard launcher for COSMIC.
//!
//!   cosmic-ext-sextant serve    the resident service (started with the session)
//!   cosmic-ext-sextant toggle   show the launcher, or hide it if shown (bind to Super)
//!   cosmic-ext-sextant show | hide
//!   cosmic-ext-sextant quit   stop the service
//!   cosmic-ext-sextant preview   preview the selected file; exit 0 if Sextant is open
//!   cosmic-ext-sextant settings   the settings window
//!   cosmic-ext-sextant about      the settings window, showing About
//!   cosmic-ext-sextant --version | --help

mod accounts;
mod ai;
mod app;
mod clipboard;
mod command_run;
mod config;
mod engine;
mod frecency;
mod fuzzy;
mod history;
mod ipc;
mod layout;
mod notify;
mod open_with;
mod pane;
mod previewer;
mod providers;
mod removal;
mod settings;
mod store;
mod superkey;
mod surface_size;
#[cfg(test)]
mod test_util;
mod text_input_enter;
mod thumb_image;
mod thumbnails;
mod view;

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::time::{Duration, Instant};

use ipc::{Command, log, now_us};

const USAGE: &str = "usage: cosmic-ext-sextant serve | toggle | show | hide | quit | preview | settings | about | --version";

fn main() {
    let arg = std::env::args().nth(1);
    let result: Result<(), Box<dyn std::error::Error>> = match arg.as_deref() {
        Some("serve") => serve(),
        Some("toggle") => send(Command::Toggle { sent_us: now_us() }, true).map_err(Into::into),
        Some("show") => send(Command::Show { sent_us: now_us() }, true).map_err(Into::into),
        Some("settings") => settings::run(false),
        Some("about") => settings::run(true),
        Some("hide") => send(Command::Hide, false).map_err(Into::into),
        Some("quit") => quit(),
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

/// Exits with one plain sentence when there is no Wayland compositor to draw on, instead of
/// letting the toolkit panic.
fn require_compositor() {
    if let Err(e) = wayland_client::Connection::connect_to_env() {
        eprintln!(
            "cosmic-ext-sextant: no Wayland desktop to show the launcher on ({e}). Run it \
             inside a COSMIC session."
        );
        std::process::exit(1);
    }
}

fn serve() -> Result<(), Box<dyn std::error::Error>> {
    require_compositor();
    // Claim the socket before the UI starts: a second `serve` (autostart and a
    // Super press racing at login) exits here instead of orphaning the first.
    let Some((_claim, listener)) = ipc::claim(&ipc::socket_path())? else {
        log("a service is already running");
        return Ok(());
    };
    log_to_file_unless_terminal();
    command_run::sweep(&command_run::runtime_dir());
    ipc::set_listener(listener);
    let settings = cosmic::app::Settings::default()
        .no_main_window(true)
        .exit_on_close(false);
    let result = cosmic::app::run::<app::Sextant>(settings, ());
    ai::stop_all();
    let _ = std::fs::remove_file(ipc::socket_path());
    result?;
    Ok(())
}

/// How long `quit` waits for the service to go away.
const QUIT_TIMEOUT: Duration = Duration::from_secs(3);

/// Stops the running service and waits until its socket stops answering.
/// Not running is not an error.
fn quit() -> Result<(), Box<dyn std::error::Error>> {
    let path = ipc::socket_path();
    if UnixStream::connect(&path).is_err() {
        println!("Sextant is not running.");
        return Ok(());
    }
    send(Command::Quit, false)?;
    let deadline = Instant::now() + QUIT_TIMEOUT;
    while UnixStream::connect(&path).is_ok() {
        if Instant::now() > deadline {
            return Err("the service did not stop".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("Sextant stopped.");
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
            require_compositor();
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

//! A private session bus with its own Secret Service, for tests. The bus
//! listens on a socket in a folder of its own and the keyring daemon keeps its
//! files there, so nothing touches the user's bus, keyring or document portal.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::keyring::SecretService;

pub struct PrivateBus {
    dir: tempfile::TempDir,
    bus: Child,
    keyring: Option<Child>,
    pub address: String,
}

fn which(program: &str) -> String {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{program} is needed for the keyring tests and is not installed"))
        .display()
        .to_string()
}

impl PrivateBus {
    /// A bus with no Secret Service on it.
    pub fn empty() -> PrivateBus {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("bus.sock");
        let config = dir.path().join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:path={}</listen>\
                 <auth>EXTERNAL</auth><policy context=\"default\">\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/>\
                 <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                socket.display()
            ),
        )
        .unwrap();
        let mut bus = Command::new(which("dbus-daemon"))
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .env_clear()
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(bus.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_string();
        assert!(address.starts_with("unix:path="), "bus address: {address}");
        PrivateBus {
            dir,
            bus,
            keyring: None,
            address,
        }
    }

    /// A bus with a keyring daemon. `unlock` is the password to open its
    /// "login" keyring with, or None to leave it locked.
    pub fn with_keyring(unlock: Option<&str>) -> PrivateBus {
        let mut bus = PrivateBus::empty();
        bus.start_keyring(unlock);
        bus
    }

    /// Starts the keyring daemon again, for example locked after a first run
    /// that made the keyring.
    pub fn start_keyring(&mut self, unlock: Option<&str>) {
        self.stop_keyring();
        let home = self.dir.path().join("home");
        std::fs::create_dir_all(home.join("data")).unwrap();
        // The daemon starts only when its control folder already exists.
        let control = self.dir.path().join("keyring");
        if !control.exists() {
            std::fs::create_dir(&control).unwrap();
            std::fs::set_permissions(
                &control,
                std::os::unix::fs::PermissionsExt::from_mode(0o700),
            )
            .unwrap();
        }
        let mut cmd = Command::new(which("gnome-keyring-daemon"));
        cmd.args(["--foreground", "--components=secrets"]);
        if unlock.is_some() {
            cmd.arg("--unlock");
        }
        let mut child = cmd
            .env_clear()
            .env("HOME", &home)
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_RUNTIME_DIR", self.dir.path())
            .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(self.dir.path().join("keyring.log")).unwrap())
            .spawn()
            .unwrap();
        // With --unlock the daemon reads its standard input to the end first.
        let mut stdin = child.stdin.take().unwrap();
        if let Some(pw) = unlock {
            writeln!(stdin, "{pw}").unwrap();
        }
        drop(stdin);
        self.keyring = Some(child);
        self.wait_for_service();
    }

    fn wait_for_service(&self) {
        let start = Instant::now();
        loop {
            let names = Command::new(which("busctl"))
                .args(["--user", "--no-pager", "list"])
                .env_clear()
                .env("DBUS_SESSION_BUS_ADDRESS", &self.address)
                .stderr(Stdio::null())
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default();
            let up = names.contains("org.freedesktop.secrets");
            if up {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the private keyring did not start: {}",
                std::fs::read_to_string(self.dir.path().join("keyring.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn stop_keyring(&mut self) {
        if let Some(mut k) = self.keyring.take() {
            let _ = k.kill();
            let _ = k.wait();
        }
    }

    pub fn service(&self) -> SecretService {
        SecretService::at(&self.address)
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        self.stop_keyring();
        let _ = self.bus.kill();
        let _ = self.bus.wait();
    }
}

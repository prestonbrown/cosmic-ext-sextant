//! Drives the clipboard watcher, store and restore against a real compositor
//! (the vdesk test desktop; see tools/clipboard-check.sh). It compiles the same
//! `src/clipboard/kit.rs` the launcher uses.
//!
//!   clipboard-check STORE_DIR
//!
//! then reads commands on stdin and answers on stdout:
//!   list             one line per entry, newest first:
//!                    `<id> <content> <mime> <size> pinned=<0|1> <first line>`
//!   restore PREVIEW  puts the entry whose preview equals PREVIEW on the clipboard
//!   quit

use std::io::BufRead;
use std::time::Duration;

mod ipc {
    pub fn log(what: &str) {
        let us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_micros())
            .unwrap_or(0);
        eprintln!("[{us}] {what}");
    }
}

#[allow(dead_code)]
#[path = "../src/clipboard/kit.rs"]
mod kit;

use kit::watch::{self, Cmd};

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: clipboard-check STORE_DIR");
    let handle = watch::spawn(dir.into()).expect("start the watcher");
    println!("ready");
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let line = line.trim_end().to_string();
        let entries = || handle.shared.lock().unwrap().entries.clone();
        match line.split_once(' ').unwrap_or((line.as_str(), "")) {
            ("list", _) => {
                for e in entries() {
                    let first = e.preview.lines().next().unwrap_or_default();
                    println!(
                        "{} {} {} {} pinned={} {}",
                        e.id,
                        e.content.as_str(),
                        e.mime,
                        e.size,
                        u8::from(e.pinned),
                        first
                    );
                }
                println!("end");
            }
            ("restore", preview) => {
                match entries().iter().find(|e| e.preview == preview) {
                    Some(e) => handle.send(Cmd::Restore(e.id)),
                    None => println!("no entry {preview:?}"),
                }
                println!("end");
            }
            ("quit", _) => {
                handle.send(Cmd::Quit);
                std::thread::sleep(Duration::from_millis(200));
                return;
            }
            _ => println!("unknown command"),
        }
    }
}

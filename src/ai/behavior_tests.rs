//! Behavior of the process runner and the Ollama client against stand-in programs
//! and servers: output handling, limits, and stopping what was started.
use super::process::run_process;
use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}
fn run_of(script: &str) -> Run {
    Run {
        argv: vec!["sh".into(), "-c".into(), script.into()],
        stdin: None,
        output: Output::Plain,
        name: "sh".into(),
    }
}
/// Events, how long the run took, and whether it ended within `limit`.
fn play(run: Run, limit: Duration) -> (Vec<Event>, Duration, bool) {
    let rt = rt();
    let (tx, mut rx) = mpsc::channel(10_000);
    let t = Instant::now();
    let ended = rt.block_on(async {
        tokio::time::timeout(limit, run_process(run, dir(), tx))
            .await
            .is_ok()
    });
    let took = t.elapsed();
    let mut got = vec![];
    while let Ok(e) = rx.try_recv() {
        got.push(e)
    }
    (got, took, ended)
}
fn dir() -> Workdir {
    Workdir::create_in(&std::env::temp_dir().join(format!("sextant-ai-beh-{}", std::process::id())))
        .unwrap()
}
fn alive(pid: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())).is_ok_and(|s| !s.contains(") Z "))
}

#[test]
fn dismissing_stops_the_tools_own_child_too() {
    let f = std::env::temp_dir().join(format!("sextant-ai-{}.pid", std::process::id()));
    let rt = rt();
    let (tx, rx) = mpsc::channel(10_000);
    let script = format!("sleep 20 & echo $! > {}; wait", f.display());
    rt.block_on(async {
        let t = tokio::spawn(run_process(run_of(&script), dir(), tx));
        tokio::time::sleep(Duration::from_millis(500)).await;
        drop(rx);
        tokio::time::timeout(Duration::from_secs(3), t)
            .await
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
    });
    let pid = std::fs::read_to_string(&f).unwrap();
    std::fs::remove_file(&f).unwrap();
    let running = alive(&pid);
    if running {
        let _ = std::process::Command::new("kill").arg(pid.trim()).status();
    }
    assert!(
        !running,
        "grandchild {} still runs after the answer was dismissed",
        pid.trim()
    );
}

#[test]
fn an_answer_ends_when_the_tool_exits_even_if_a_helper_lingers() {
    let (got, took, ended) = play(run_of("sleep 6 & echo Paris"), Duration::from_secs(4));
    assert!(
        ended && got.last() == Some(&Event::Finished),
        "{took:?} {got:?}"
    );
}

#[test]
fn dismissing_works_while_a_helper_holds_the_pipes() {
    let rt = rt();
    let (tx, rx) = mpsc::channel(10_000);
    let ok = rt.block_on(async {
        let t = tokio::spawn(run_process(
            run_of("sleep 6 >/dev/null & echo Paris"),
            dir(),
            tx,
        ));
        tokio::time::sleep(Duration::from_millis(500)).await;
        drop(rx);
        tokio::time::timeout(Duration::from_secs(2), t)
            .await
            .is_ok()
    });
    assert!(ok, "the task still waits on stderr 2 s after dismissal");
}

#[test]
fn output_that_is_not_utf8_is_kept_not_cut() {
    let (got, _, _) = play(
        run_of("printf 'one\\ncaf\\351\\nthree\\n'"),
        Duration::from_secs(4),
    );
    let text: String = got
        .iter()
        .filter_map(|e| {
            if let Event::Text(t) = e {
                Some(t.as_str())
            } else {
                None
            }
        })
        .collect();
    assert!(text.contains("three"), "{got:?}");
}

#[test]
fn a_bad_byte_before_long_output_does_not_stall_the_tool() {
    let (got, took, ended) = play(
        run_of("printf 'caf\\351\\n'; head -c 300000 /dev/zero | tr '\\0' x; echo"),
        Duration::from_secs(5),
    );
    assert!(ended, "hung for {took:?}: {} events", got.len());
}

#[test]
fn a_bad_byte_on_stderr_does_not_cost_the_answer() {
    let (got, _, _) = play(
        run_of("printf 'caf\\351\\n' >&2; sleep 0.5; echo log >&2; echo Paris"),
        Duration::from_secs(5),
    );
    assert_eq!(got, [Event::Text("Paris".into()), Event::Finished]);
}

#[test]
fn terminal_escapes_are_removed() {
    let (got, _, _) = play(
        run_of("printf '\\033[1;32mParis\\033[0m\\n'"),
        Duration::from_secs(4),
    );
    assert_eq!(got[0], Event::Text("Paris".into()));
}

#[test]
fn a_question_too_long_for_a_command_line_is_reported() {
    let mut run = run_of("true");
    run.argv.push("x".repeat(200_000));
    let (got, _, _) = play(run, Duration::from_secs(4));
    assert!(
        matches!(&got[..], [Event::Failed(m)] if m.contains("too long") && !m.contains("os error")),
        "{got:?}"
    );
}

#[test]
fn a_question_with_a_nul_byte_is_reported() {
    let mut run = run_of("true");
    run.argv.push("a\0b".into());
    let (got, _, _) = play(run, Duration::from_secs(4));
    assert!(
        matches!(&got[..], [Event::Failed(m)] if !m.contains("nul byte found")),
        "{got:?}"
    );
}

#[test]
fn output_without_a_newline_is_cut_at_a_limit() {
    let (got, took, ended) = play(
        run_of("head -c 600000000 /dev/zero | tr '\\0' x"),
        Duration::from_secs(5),
    );
    let text: usize = got
        .iter()
        .map(|e| if let Event::Text(t) = e { t.len() } else { 0 })
        .sum();
    assert!(ended, "still running after {took:?}");
    assert!(text <= 300_000, "{text} bytes shown");
    assert!(
        matches!(got.last(), Some(Event::Failed(m)) if m.contains("too long")),
        "{:?}",
        got.last()
    );
}

fn serve_once(l: TcpListener, resp: String) -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            s.set_read_timeout(Some(Duration::from_millis(400)))
                .unwrap();
            let mut buf = vec![];
            let mut c = [0u8; 4096];
            while let Ok(n) = s.read(&mut c) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&c[..n]);
            }
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
            let _ = s.write_all(resp.as_bytes());
        }
    });
    rx
}
fn chat_events(base: &str) -> Vec<Event> {
    let (tx, mut rx) = mpsc::channel(10_000);
    ollama::chat(base, "m", "SECRETQ", &tx);
    let mut v = vec![];
    while let Ok(e) = rx.try_recv() {
        v.push(e)
    }
    v
}

#[test]
fn a_redirect_is_never_followed() {
    let mut followed = false;
    for code in [
        "302 Found",
        "307 Temporary Redirect",
        "308 Permanent Redirect",
    ] {
        // 127.0.0.2 stands for another machine.
        let away = TcpListener::bind("127.0.0.2:0").unwrap();
        let to = away.local_addr().unwrap();
        let seen = serve_once(
            away,
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
        );
        let here = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", here.local_addr().unwrap());
        let _r = serve_once(
            here,
            format!(
                "HTTP/1.1 {code}\r\nLocation: http://{to}/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        );
        println!("{code}: chat {:?}", chat_events(&base));
        let hit = seen.recv_timeout(Duration::from_secs(1)).ok();
        println!("{code}: POST reached the other address: {hit:?}");
        ollama::models(&base);
        println!(
            "{code}: GET reached the other address: {:?}",
            seen.recv_timeout(Duration::from_secs(1)).ok().map(|s| s
                .lines()
                .next()
                .unwrap_or("")
                .to_string())
        );
        followed |= hit.is_some();
    }
    assert!(!followed);
}

#[test]
fn a_cloud_model_is_not_called_local() {
    // Field names from ollama/ollama api/types.go, ListModelResponse.
    let body = r#"{"models":[{"name":"gemma4:cloud","model":"gemma4:cloud","remote_model":"gemma4","remote_host":"https://ollama.com:443","size":384}]}"#;
    for model in ollama::parse_models(body) {
        let b = Backend::Ollama { model };
        assert!(
            !b.row_subtitle().contains("nothing leaves it"),
            "{} / {}",
            b.row_title("q"),
            b.row_subtitle()
        );
    }
}

#[test]
fn a_silent_server_is_let_go_when_the_answer_is_dismissed() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (tx, rx) = mpsc::channel(10_000);
    let t = std::thread::spawn(move || ollama::chat(&base, "m", "q", &tx));
    std::thread::sleep(Duration::from_millis(300));
    drop(rx);
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        t.is_finished(),
        "the request is still open 3 s after dismissal"
    );
}

#[test]
#[ignore = "takes over three minutes"]
fn a_slow_answer_that_keeps_coming_is_not_cut() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut c = [0u8; 4096];
        let _ = s.read(&mut c);
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
        for i in 0..200 {
            if writeln!(s, r#"{{"message":{{"content":"{i} "}},"done":false}}"#).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        let _ = writeln!(s, r#"{{"done":true}}"#);
    });
    let t = Instant::now();
    let got = chat_events(&base);
    assert_eq!(
        got.last(),
        Some(&Event::Finished),
        "after {:?}, {} parts",
        t.elapsed(),
        got.len()
    );
}

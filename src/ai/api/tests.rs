use super::super::fake_api::{Reply, serve};
use super::super::keyring::MemoryKeyring;
use super::*;

fn api(kind: Kind, address: &str) -> Api {
    Api {
        kind,
        address: address.into(),
        model: "test-model".into(),
    }
}

/// Everything one question sends, in order, and the host it went to.
fn run(api: &Api, keyring: &dyn Keyring, prompt: &str) -> Vec<Event> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(10_000);
    ask(api, keyring, prompt, &tx);
    let mut got = Vec::new();
    while let Ok(e) = rx.try_recv() {
        got.push(e);
    }
    got
}

fn host_of(base: &str) -> String {
    base.trim_start_matches("http://").to_string()
}

fn keyed(base: &str) -> MemoryKeyring {
    let k = MemoryKeyring::default();
    k.set(&host_of(base), &Key::new("sk-test-123").unwrap())
        .unwrap();
    k
}

fn failed(events: &[Event]) -> String {
    match events.last() {
        Some(Event::Failed(m)) => m.clone(),
        other => panic!("expected a failure, got {other:?} in {events:?}"),
    }
}

#[test]
fn addresses_become_the_endpoint_of_their_api() {
    let cases = [
        (
            Kind::OpenAi,
            "https://api.openai.com/v1",
            "https://api.openai.com/v1/chat/completions",
        ),
        (
            Kind::OpenAi,
            "https://api.openai.com",
            "https://api.openai.com/v1/chat/completions",
        ),
        (
            Kind::OpenAi,
            " https://Example.test/api/v2/ ",
            "https://example.test/api/v2/chat/completions",
        ),
        (
            Kind::OpenAi,
            "http://localhost:11434/v1/",
            "http://localhost:11434/v1/chat/completions",
        ),
        (
            Kind::OpenAi,
            "http://127.0.0.1:8080",
            "http://127.0.0.1:8080/v1/chat/completions",
        ),
        (
            Kind::OpenAi,
            "http://[::1]:8080/v1",
            "http://[::1]:8080/v1/chat/completions",
        ),
        (
            Kind::Anthropic,
            "https://api.anthropic.com",
            "https://api.anthropic.com/v1/messages",
        ),
        (
            Kind::Anthropic,
            "https://api.anthropic.com/v1",
            "https://api.anthropic.com/v1/messages",
        ),
        (
            Kind::Anthropic,
            "https://gw.example.test/claude",
            "https://gw.example.test/claude/v1/messages",
        ),
    ];
    for (kind, address, want) in cases {
        assert_eq!(
            api(kind, address).endpoint().as_deref(),
            Ok(want),
            "{address}"
        );
    }
}

#[test]
fn addresses_that_could_leak_a_key_or_are_not_addresses_are_refused() {
    for address in [
        "",
        "https://",
        "api.openai.com/v1",
        "ftp://api.example.test",
        "http://api.example.test/v1",
        "http://127.evil.test/v1",
        "http://localhost.evil.test/v1",
        "https://user:pw@api.example.test/v1",
        "https://api.example test/v1",
        "https://api.example.test/v1?key=abc",
    ] {
        assert!(api(Kind::OpenAi, address).endpoint().is_err(), "{address}");
        assert_eq!(api(Kind::OpenAi, address).host(), None, "{address}");
    }
    assert_eq!(
        api(Kind::OpenAi, "https://Api.Example.test:8443/v1")
            .host()
            .as_deref(),
        Some("api.example.test:8443")
    );
}

#[test]
fn openai_lines_give_text_then_done() {
    let l = |s: &str| parse_line(Kind::OpenAi, s);
    assert_eq!(
        l(r#"data: {"choices":[{"delta":{"content":"Hi"},"finish_reason":null}]}"#),
        Line::Text("Hi".into())
    );
    assert_eq!(
        l(r#"data:{"choices":[{"delta":{"content":"No space"}}]}"#),
        Line::Text("No space".into())
    );
    assert_eq!(
        l(
            r#"data: {"choices":[{"delta":{"role":"assistant","content":""},"finish_reason":null}]}"#
        ),
        Line::Nothing
    );
    assert_eq!(
        l(r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#),
        Line::Done
    );
    assert_eq!(l("data: [DONE]"), Line::Done);
    assert_eq!(l(": keep-alive"), Line::Nothing);
    assert_eq!(l("event: ping"), Line::Nothing);
    assert_eq!(l("data: not json"), Line::Nothing);
    assert_eq!(
        l(r#"data: {"error":{"message":"sk-test-123 is wrong"}}"#),
        Line::Error("The API reported an error while answering.".into())
    );
}

#[test]
fn anthropic_lines_give_text_then_done() {
    let l = |s: &str| parse_line(Kind::Anthropic, s);
    assert_eq!(
        l(
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi"}}"#
        ),
        Line::Text("Hi".into())
    );
    assert_eq!(
        l(
            r#"data: {"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{"}}"#
        ),
        Line::Nothing
    );
    assert_eq!(
        l(r#"data: {"type":"message_start","message":{}}"#),
        Line::Nothing
    );
    assert_eq!(l(r#"data: {"type":"message_stop"}"#), Line::Done);
    assert_eq!(l("event: message_stop"), Line::Nothing);
    assert_eq!(
        l(r#"data: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#),
        Line::Error("The API is overloaded. Try again later.".into())
    );
    assert_eq!(
        l(r#"data: {"type":"error","error":{"type":"rate_limit_error","message":"x"}}"#),
        Line::Error("The API says there are too many requests. Try again later.".into())
    );
}

#[test]
fn each_status_has_its_own_plain_line() {
    assert_eq!(
        status_message(401),
        "The API did not accept the key. Check it in Settings."
    );
    assert_eq!(status_message(403), status_message(401));
    assert_eq!(
        status_message(404),
        "The API did not find that address or model. Check both in Settings."
    );
    assert_eq!(
        status_message(429),
        "The API says there are too many requests or the quota is used up. Try again later."
    );
    assert_eq!(
        status_message(400),
        "The API did not accept the question. Check the model name in Settings."
    );
    assert_eq!(
        status_message(503),
        "The API had a problem (status 503). Try again later."
    );
    assert_eq!(
        status_message(302),
        "The API address redirects elsewhere. Use the address it redirects to."
    );
    assert_eq!(status_message(418), "The API answered with status 418.");
}

#[test]
fn an_openai_answer_streams_and_the_request_carries_the_key_only_in_its_header() {
    let server = serve(Reply::ok(&[
        "data: {\"choices\":[{\"delta\":{\"content\":\"Pa\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"ris\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
    ]));
    let got = run(
        &api(Kind::OpenAi, &server.base),
        &keyed(&server.base),
        "capital of France?",
    );
    assert_eq!(
        got,
        [
            Event::Text("Pa".into()),
            Event::Text("ris".into()),
            Event::Finished
        ]
    );
    let seen = server.seen.recv().unwrap();
    assert_eq!(seen.request_line(), "POST /v1/chat/completions HTTP/1.1");
    assert_eq!(
        seen.header("authorization").as_deref(),
        Some("Bearer sk-test-123")
    );
    assert_eq!(seen.header("x-api-key"), None);
    let body: serde_json::Value = serde_json::from_str(&seen.body).unwrap();
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["stream"], true);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][1]["role"], "user");
    assert_eq!(body["messages"][1]["content"], "capital of France?");
    assert!(!seen.body.contains("sk-test"), "the key is in the body");
    assert!(
        !seen.request_line().contains("sk-test"),
        "the key is in the URL"
    );
}

#[test]
fn an_anthropic_answer_streams_with_its_own_headers_and_body() {
    let server = serve(Reply::ok(&[
        "event: message_start\ndata: {\"type\":\"message_start\"}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Paris\"}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    ]));
    let got = run(
        &api(Kind::Anthropic, &server.base),
        &keyed(&server.base),
        "q?",
    );
    assert_eq!(got, [Event::Text("Paris".into()), Event::Finished]);
    let seen = server.seen.recv().unwrap();
    assert_eq!(seen.request_line(), "POST /v1/messages HTTP/1.1");
    assert_eq!(seen.header("x-api-key").as_deref(), Some("sk-test-123"));
    assert_eq!(
        seen.header("anthropic-version").as_deref(),
        Some("2023-06-01")
    );
    assert_eq!(seen.header("authorization"), None);
    let body: serde_json::Value = serde_json::from_str(&seen.body).unwrap();
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_tokens"], 1024);
    assert_eq!(body["system"], SYSTEM_PROMPT);
    assert_eq!(body["messages"][0]["content"], "q?");
    assert!(!seen.body.contains("sk-test"));
}

#[test]
fn a_stream_without_its_end_is_not_a_finished_answer() {
    let server = serve(Reply::ok(&[
        "data: {\"choices\":[{\"delta\":{\"content\":\"Par\"}}]}\n\n",
    ]));
    let got = run(&api(Kind::OpenAi, &server.base), &keyed(&server.base), "q");
    assert_eq!(got[0], Event::Text("Par".into()));
    assert_eq!(
        failed(&got),
        "The API stopped before the answer was complete."
    );
}

#[test]
fn an_error_in_the_stream_is_one_plain_line_that_never_repeats_the_server() {
    let server = serve(Reply::ok(&[
        "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"sk-test-123\"}}\n\n",
    ]));
    let got = run(
        &api(Kind::Anthropic, &server.base),
        &keyed(&server.base),
        "q",
    );
    assert_eq!(
        got,
        [Event::Failed(
            "The API is overloaded. Try again later.".into()
        )]
    );
}

#[test]
fn every_failure_status_shows_its_line_and_never_what_the_server_wrote() {
    for (status, line) in [
        ("401 Unauthorized", status_message(401)),
        ("404 Not Found", status_message(404)),
        ("429 Too Many Requests", status_message(429)),
        ("500 Internal Server Error", status_message(500)),
        ("302 Found", status_message(302)),
    ] {
        let mut reply = Reply::status(status);
        reply.parts = vec![(
            Duration::ZERO,
            "{\"error\":{\"message\":\"Incorrect key sk-test-123\"}}".into(),
        )];
        let server = serve(reply);
        let got = run(&api(Kind::OpenAi, &server.base), &keyed(&server.base), "q");
        assert_eq!(got, [Event::Failed(line)], "{status}");
    }
}

#[test]
fn nothing_listening_says_could_not_connect() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    let got = run(&api(Kind::OpenAi, &base), &keyed(&base), "q");
    assert_eq!(
        failed(&got),
        format!(
            "Could not connect to {}. Check the address and the network.",
            host_of(&base)
        )
    );
}

#[test]
fn a_missing_key_is_reported_before_anything_is_sent() {
    let server = serve(Reply::ok(&["data: [DONE]\n"]));
    let other = MemoryKeyring::default();
    other
        .set("some-other.test", &Key::new("sk-test-123").unwrap())
        .unwrap();
    let got = run(&api(Kind::OpenAi, &server.base), &other, "q");
    assert_eq!(
        got,
        [Event::Failed(format!(
            "No API key is saved for {}. Add it in Settings.",
            host_of(&server.base)
        ))]
    );
    assert!(
        server.seen.try_recv().is_err(),
        "a request was sent without the key"
    );
}

#[test]
fn a_locked_or_absent_keyring_is_reported_before_anything_is_sent() {
    let server = serve(Reply::ok(&["data: [DONE]\n"]));
    let locked = MemoryKeyring::failing(KeyringError::Locked);
    assert_eq!(
        run(&api(Kind::OpenAi, &server.base), &locked, "q"),
        [Event::Failed(
            "The keyring is locked. Unlock it, then try again.".into()
        )]
    );
    let absent = MemoryKeyring::failing(KeyringError::Absent);
    assert_eq!(
        run(&api(Kind::OpenAi, &server.base), &absent, "q"),
        [Event::Failed(
            "No keyring is running, so the API key cannot be read or saved.".into()
        )]
    );
    assert!(server.seen.try_recv().is_err());
}

#[test]
fn a_bad_address_or_no_model_is_reported_without_a_request() {
    let keyring = MemoryKeyring::default();
    assert_eq!(
        run(&api(Kind::OpenAi, "http://api.example.test"), &keyring, "q"),
        [Event::Failed(
            "The API address must start with https:// (http:// works only for this computer)."
                .into()
        )]
    );
    let mut no_model = api(Kind::OpenAi, "https://api.example.test/v1");
    no_model.model = "  ".into();
    assert_eq!(
        run(&no_model, &keyring, "q"),
        [Event::Failed(
            "No model name is set. Add one in Settings.".into()
        )]
    );
}

#[test]
fn a_silent_server_is_given_up_on_after_the_idle_limit() {
    let server = serve(Reply {
        status: "200 OK",
        parts: vec![(Duration::from_secs(5), "data: [DONE]\n".into())],
    });
    let (tx, mut rx) = tokio::sync::mpsc::channel(10);
    let start = Instant::now();
    ask_within(
        &api(Kind::OpenAi, &server.base),
        &keyed(&server.base),
        "q",
        &tx,
        Duration::from_millis(400),
    );
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(
        rx.try_recv().unwrap(),
        Event::Failed(format!("{} stopped answering.", host_of(&server.base)))
    );
}

#[test]
fn dismissing_the_answer_lets_go_within_a_fraction_of_a_second() {
    let server = serve(Reply {
        status: "200 OK",
        parts: vec![
            (
                Duration::ZERO,
                "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n".into(),
            ),
            (Duration::from_secs(8), "data: [DONE]\n".into()),
        ],
    });
    let (tx, rx) = tokio::sync::mpsc::channel(10);
    drop(rx);
    let start = Instant::now();
    ask(
        &api(Kind::OpenAi, &server.base),
        &keyed(&server.base),
        "q",
        &tx,
    );
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn an_answer_past_the_limit_is_cut_off() {
    let chunk = "x".repeat(16 * 1024);
    let line = format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{chunk}\"}}}}]}}\n\n");
    let parts: Vec<&str> = (0..20).map(|_| line.as_str()).collect();
    let server = serve(Reply::ok(&parts));
    let got = run(&api(Kind::OpenAi, &server.base), &keyed(&server.base), "q");
    assert_eq!(failed(&got), "The answer was too long.");
    assert_eq!(
        got.len(),
        17,
        "sixteen parts of 16 KB fill 256 KB, the seventeenth is over"
    );
}

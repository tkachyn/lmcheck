//! A server that is missing, slow, hostile or broken must give a clear report and never a crash or a hang.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/fake.rs"]
mod fake;
#[path = "support/schema.rs"]
mod schema;
#[path = "support/tool.rs"]
mod tool;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use fake::{Asked, llama, recording, reply, serve};
use serde_json::Value;
use tool::{lmcheck, lmcheck_with_key};

/// Expects exit code 2, the error code and a report in which no check passed. Returns the report.
fn expect_error(url: &str, extra: &[&str], code: &str) -> Value {
    let mut arguments = vec!["--url", url, "--format", "json"];
    arguments.extend(extra);
    let outcome = lmcheck(&arguments);
    let report = outcome.report();
    assert_eq!(report["error"]["code"], code, "{report:#}");
    assert_eq!(outcome.code, 2);
    assert_eq!(outcome.stderr, "");
    report
}

/// A server that looks like llama-server until the given request, which `fail` answers.
fn fails_at(path: &'static str, fail: impl Fn(&mut TcpStream) + Send + Sync + Clone + 'static) -> String {
    let answer = recording("healthy");
    serve(move |asked: &Asked, stream| {
        if asked.path == path {
            return fail(stream);
        }
        let (status, body) = answer(asked).unwrap_or((404, "{}".to_owned()));
        llama(stream, status, &body);
    })
}

#[test]
fn nothing_listens() {
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let report = expect_error(&format!("http://127.0.0.1:{port}"), &[], "unreachable");
    assert_eq!(report["engine"], Value::Null);
    assert_eq!(report["passed"], serde_json::json!([]));
}

#[test]
fn host_does_not_exist() {
    expect_error("http://host.invalid", &[], "unreachable");
}

#[test]
fn another_service_listens() {
    let url = serve(|_, stream| reply(stream, 404, &["Server: nginx"], "<html>Not found</html>"));
    expect_error(&url, &[], "unknown-engine");
    let url = serve(|_, stream| reply(stream, 200, &[], "<html>Welcome</html>"));
    expect_error(&url, &[], "unknown-engine");
    expect_error(&url, &["--engine", "llama-server"], "bad-reply");
}

#[test]
fn service_that_does_not_speak_http() {
    let url = serve(|_, stream| {
        let _ = stream.write_all(b"220 mail.example.com ESMTP\r\n");
    });
    expect_error(&url, &[], "bad-reply");
}

#[test]
fn koboldcpp_is_not_supported() {
    let url = serve(|_, stream| reply(stream, 200, &[], r#"{"result": "KoboldCpp", "version": "1.99"}"#));
    expect_error(&url, &[], "unsupported-engine");
}

#[test]
fn hanging_server() {
    let url = serve(|_, _| sleep(Duration::from_secs(20)));
    let started = Instant::now();
    expect_error(&url, &["--timeout-ms", "300"], "timeout");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn endlessly_slow_reply() {
    let url = serve(|_, stream| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nServer: llama.cpp\r\n\r\n");
        while stream.write_all(b" ").is_ok() {
            sleep(Duration::from_millis(50));
        }
    });
    let started = Instant::now();
    expect_error(&url, &["--timeout-ms", "500"], "timeout");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn reply_that_is_not_json() {
    let report = expect_error(&fails_at("/props", |s| llama(s, 200, "hello")), &[], "bad-reply");
    assert_eq!(report["engine"], Value::Null);
    expect_error(&fails_at("/apply-template", |s| llama(s, 200, "hello")), &[], "bad-reply");
    expect_error(&fails_at("/apply-template", |s| llama(s, 500, "hello")), &[], "bad-reply");
}

#[test]
fn json_of_the_wrong_shape() {
    for body in ["[]", "null", "1", "{}", r#"{"default_generation_settings": 5}"#] {
        expect_error(&fails_at("/props", move |s| llama(s, 200, body)), &[], "unknown-engine");
        expect_error(&fails_at("/apply-template", move |s| llama(s, 200, body)), &[], "bad-reply");
    }
    let deep = "[".repeat(100_000);
    expect_error(&fails_at("/props", move |s| llama(s, 200, &deep)), &[], "bad-reply");
}

#[test]
fn version_that_does_not_show_prompts() {
    let missing = r#"{"error": {"code": 404, "message": "File Not Found", "type": "not_found_error"}}"#;
    let report =
        expect_error(&fails_at("/apply-template", |s| llama(s, 404, missing)), &[], "unsupported-engine");
    assert_eq!(report["findings"], serde_json::json!([]));
}

#[test]
fn server_that_refuses_even_a_plain_message() {
    let broken = r#"{"error": {"code": 500, "message": "broken template", "type": "server_error"}}"#;
    let outcome = lmcheck(&["--url", &fails_at("/apply-template", |s| llama(s, 500, broken))]);
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.report()["findings"][0]["title"], "The server rejects every request");
}

#[test]
fn encrypted_address_of_a_server_without_encryption() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("https://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]);
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
    });
    let report = expect_error(&url, &[], "unreachable");
    assert!(report["error"]["message"].as_str().unwrap().contains("secure connection"), "{report:#}");
}

#[test]
fn huge_reply() {
    let report = expect_error(
        &fails_at("/props", |stream| {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nServer: llama.cpp\r\nConnection: close\r\n\r\n");
            let block = vec![b' '; 1 << 20];
            while stream.write_all(&block).is_ok() {}
        }),
        &["--timeout-ms", "20000"],
        "bad-reply",
    );
    assert!(report["error"]["message"].as_str().unwrap().contains("2 MB"), "{report:#}");
}

#[test]
fn missing_or_wrong_key() {
    let url = serve(|asked, stream| {
        assert!(!asked.headers.iter().any(|line| line.to_ascii_lowercase().starts_with("authorization")));
        llama(stream, 401, r#"{"error": {"code": 401, "message": "Invalid API Key"}}"#);
    });
    expect_error(&url, &[], "unauthorized");
    let url = serve(|_, stream| reply(stream, 401, &[], ""));
    expect_error(&url, &[], "unauthorized");
}

#[test]
fn key_is_sent_but_never_shown() {
    let answer = recording("ignores-tools");
    let url = serve(move |asked, stream| {
        if !asked.headers.iter().any(|line| line.eq_ignore_ascii_case("authorization: Bearer s3cret-key")) {
            return llama(stream, 401, "{}");
        }
        let (status, body) = answer(asked).unwrap_or((404, "{}".to_owned()));
        llama(stream, status, &body);
    });
    for format in ["json", "text"] {
        let outcome = lmcheck_with_key(&["--url", &url, "--format", format], Some("s3cret-key"));
        assert_eq!(outcome.code, 1, "{}", outcome.stdout);
        assert!(!outcome.stdout.contains("s3cret") && !outcome.stderr.contains("s3cret"));
    }
    let outcome = lmcheck_with_key(&["--url", &url], Some("s3cret\nkey"));
    assert_eq!(outcome.code, 3);
    assert!(!outcome.stderr.contains("s3cret"));
}

#[test]
fn redirects_are_not_followed() {
    let visits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&visits);
    let elsewhere = serve(move |_, stream| {
        counter.fetch_add(1, Ordering::SeqCst);
        llama(stream, 200, "{}");
    });
    let url = serve(move |asked, stream| {
        reply(stream, 302, &[&format!("Location: {elsewhere}{}", asked.path)], "");
    });
    expect_error(&url, &[], "unknown-engine");
    assert_eq!(visits.load(Ordering::SeqCst), 0);
}

#[test]
fn model_still_loading() {
    let url = serve(|_, stream| {
        llama(
            stream,
            503,
            r#"{"error": {"code": 503, "message": "Loading model", "type": "unavailable_error"}}"#,
        );
    });
    expect_error(&url, &[], "not-ready");
}

#[test]
fn reply_that_stops_halfway() {
    let url = fails_at("/props", |stream| {
        let _ =
            stream.write_all(b"HTTP/1.1 200 OK\r\nServer: llama.cpp\r\nContent-Length: 1000\r\n\r\n{\"a\":");
    });
    expect_error(&url, &[], "connection-lost");
}

#[test]
fn server_that_stops_during_the_run_keeps_earlier_findings() {
    let answer = recording("ignores-tools");
    let served = Arc::new(AtomicUsize::new(0));
    let url = serve(move |asked, stream| {
        // The tool prompt is the last request that is answered.
        if served.fetch_add(1, Ordering::SeqCst) > 3 {
            return;
        }
        let (status, body) = answer(asked).unwrap_or((404, "{}".to_owned()));
        llama(stream, status, &body);
    });
    let report = expect_error(&url, &[], "connection-lost");
    assert_eq!(report["findings"][0]["id"], "tools-not-rendered");
    assert_eq!(report["engine"]["name"], "llama-server");
    let skipped = report["skipped"].as_array().unwrap();
    assert!(skipped.iter().any(|check| check["reason"] == "the run ended early"));
}

#[test]
fn hostile_text_is_cleaned() {
    let url = fails_at("/props", |stream| {
        let body = r#"{"default_generation_settings": {"n_ctx": 1}, "build_info": "\u001b[2Jb1",
                       "model_alias": "evil\u001b]0;title\u0007\u202egnp"}"#;
        llama(stream, 200, body);
    });
    for format in ["json", "text"] {
        let outcome = lmcheck(&["--url", &url, "--format", format]);
        assert_eq!(outcome.code, 0, "{}", outcome.stdout);
        assert!(outcome.stdout.contains("evil"), "{}", outcome.stdout);
        assert!(
            !outcome.stdout.contains(['\u{1b}', '\u{7}', '\u{202e}']) && !outcome.stdout.contains("\\u00")
        );
    }
}

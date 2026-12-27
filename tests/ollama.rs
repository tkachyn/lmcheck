//! Models with known faults, or none, checked in a live Ollama. Needs `tests/kit/setup-ollama.sh` to have run.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "kit/ollama.rs"]
mod ollama;
#[path = "support/schema.rs"]
mod schema;
#[path = "kit/server.rs"]
mod server;
#[path = "support/tool.rs"]
mod tool;

use ollama::{HEALTHY, Model, Ollama, Template};
use serde_json::{Value, json};
use server::get;
use tool::lmcheck;

/// Runs the program and expects exactly these faults, in this order.
fn expect(server: &Ollama, model: &str, extra: &[&str], expected: &[&str]) -> Value {
    let url = server.url();
    let mut arguments = vec!["--url", &url, "--model", model, "--format", "json"];
    arguments.extend(extra);
    let outcome = lmcheck(&arguments);
    let report = outcome.report();
    let found: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        // The test machine may have no graphics card.
        .filter(|finding| finding["level"] != "different")
        .map(|finding| &finding["id"])
        .collect();
    assert_eq!(found, expected, "{model}: {report:#}");
    assert_eq!(report["error"], Value::Null, "{model}");
    assert_eq!(outcome.code, i32::from(!expected.is_empty()), "{model}");
    report
}

fn written(name: &'static str, template: &Template) -> Model {
    Model { name, file: "bare", template: Some(template.text()), context: None }
}

#[test]
#[ignore = "needs the Ollama test kit"]
fn known_faults_and_healthy_models() {
    let models = [
        Model { name: "healthy", file: "healthy", template: None, context: None },
        Model { name: "clock", file: "clock", template: None, context: None },
        written("healthy-written", &HEALTHY),
        written("no-tools", &Template { tools: "", message: "{{ .Role }}: {{ .Content }}\n", ..HEALTHY }),
        written("names-no-tools", &Template { tools: "{{ if .Tools }}Tools exist.\n{{ end }}", ..HEALTHY }),
        written(
            "no-results",
            &Template {
                message: "{{ if ne .Role \"tool\" }}<|im_start|>{{ .Role }}\n{{ .Content }}<|im_end|>\n{{ end }}",
                ..HEALTHY
            },
        ),
        written("no-turn", &Template { turn: "", ..HEALTHY }),
    ];
    let server = Ollama::start("cases", &[("OLLAMA_CONTEXT_LENGTH", "4096")], &models);
    let deep: &[&str] = &["--deep"];

    // A quick run must leave a model alone that is not loaded.
    let report = expect(&server, "healthy", &[], &[]);
    let skipped = report["skipped"].as_array().unwrap();
    assert!(skipped.iter().any(|check| check["id"] == "tools-not-rendered"), "{report:#}");
    assert!(get(server.port(), "/api/ps").unwrap().contains(r#"{"models":[]}"#));

    let report = expect(&server, "healthy", &["--deep", "--min-context", "4096"], &[]);
    // Models with random weights cannot repeat a list.
    let skipped: Vec<_> = report["skipped"].as_array().unwrap().iter().map(|check| &check["id"]).collect();
    assert_eq!(skipped, ["forgets-long-text"]);
    expect(&server, "healthy:latest", &[], &[]);
    expect(&server, "healthy-written", deep, &[]);

    let report = expect(&server, "healthy", &["--deep", "--min-context", "32768"], &["context-too-small"]);
    assert!(report["findings"][0]["detail"].as_str().unwrap().contains("lose their oldest messages"));
    let long = |marker: &str| format!("{marker}{}", " time".repeat(2500));
    let prompt = server.ask(&json!({
        "model": "healthy",
        "messages": [
            {"role": "user", "content": long("oldest")},
            {"role": "assistant", "content": "Understood."},
            {"role": "user", "content": long("newest")},
        ],
        "stream": false,
        "_debug_render_only": true,
    }));
    let prompt = prompt.to_string();
    assert!(!prompt.contains("oldest") && prompt.contains("newest"), "the report says so");
    let report = expect(&server, "clock", deep, &["prompt-unstable"]);
    let findings = report["findings"].as_array().unwrap();
    let unstable = findings.iter().find(|finding| finding["id"] == "prompt-unstable").unwrap();
    assert_eq!(unstable["related"], json!(["prompt-reread"]));
    expect(&server, "no-tools", &[], &["tools-rejected"]);
    expect(&server, "no-tools", deep, &["tools-rejected"]);
    expect(&server, "names-no-tools", deep, &["tools-not-rendered"]);
    // Its template also leaves out the tool calls themselves.
    expect(&server, "no-results", deep, &["tool-results-not-rendered", "messages-not-rendered"]);
    expect(&server, "no-turn", deep, &["no-generation-prompt"]);
}

#[test]
#[ignore = "needs the Ollama test kit"]
fn checking_does_not_load_the_model_again() {
    let models = [Model { name: "own-context", file: "healthy", template: None, context: None }];
    let server = Ollama::start("own-context", &[("OLLAMA_CONTEXT_LENGTH", "4096")], &models);
    // An app has loaded the model with a context of its own choice.
    let loaded = server.ask(&json!({"model": "own-context", "messages": [], "options": {"num_ctx": 8192}}));
    assert_eq!(loaded["done_reason"], "load");
    let report = expect(&server, "own-context", &["--deep", "--min-context", "8192"], &[]);
    assert_eq!(report["error"], Value::Null);
    assert!(get(server.port(), "/api/ps").unwrap().contains(r#""context_length":8192"#));
}

/// Two models made from one file run as one, but each can set its own context.
#[test]
#[ignore = "needs the Ollama test kit"]
fn model_that_shares_its_file() {
    let models = [
        Model { name: "plain", file: "healthy", template: None, context: None },
        Model { name: "short", file: "healthy", template: None, context: Some(2048) },
    ];
    let server = Ollama::start("shared", &[("OLLAMA_CONTEXT_LENGTH", "4096")], &models);
    server.ask(&json!({"model": "plain", "messages": []}));
    let needed = &["--min-context", "4096"];
    let report = expect(&server, "short", needed, &["context-too-small"]);
    assert_eq!(report["context"]["per_conversation"], 2048);
    assert_eq!(report["findings"][0]["fix"]["command"], "PARAMETER num_ctx 4096");
    let report = expect(&server, "short", &["--deep", "--min-context", "4096"], &["context-too-small"]);
    assert_eq!(report["context"]["per_conversation"], 2048);
    let report = expect(&server, "plain", needed, &[]);
    assert_eq!(report["context"], Value::Null);

    // The Modelfile allows enough, but an app asked for less.
    server.ask(&json!({"model": "short", "messages": [], "options": {"num_ctx": 1024}}));
    let report = expect(&server, "short", &["--min-context", "2048"], &["context-too-small"]);
    assert_eq!(report["findings"][0]["fix"]["kind"], "request");
}

#[test]
#[ignore = "needs the Ollama test kit"]
fn model_unloaded_after_every_request() {
    let models = [Model { name: "unloaded", file: "healthy", template: None, context: None }];
    let server = Ollama::start("unloaded", &[("OLLAMA_KEEP_ALIVE", "0")], &models);
    expect(&server, "unloaded", &["--deep"], &["model-reload"]);
}

#[test]
#[ignore = "needs the Ollama test kit"]
fn unknown_and_missing_models() {
    let server = Ollama::start("unknown", &[], &[]);
    for (extra, code) in [
        (&["--model", "does-not-exist"][..], "model-not-available"),
        (&["--model", "some:cloud"], "model-not-available"),
        (&["--model", "some:120b-cloud"], "model-not-available"),
        (&[], "model-required"),
    ] {
        let url = server.url();
        let outcome = lmcheck(&[&["--url", &url][..], extra].concat());
        assert_eq!(outcome.code, 2);
        assert_eq!(outcome.report()["error"]["code"], code);
    }
}

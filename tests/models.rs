//! The checks that need a model which can really answer, on small real models. Needs every script
//! `tests/kit/setup*.sh` to have run.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "kit/ollama.rs"]
mod ollama;
#[path = "support/schema.rs"]
mod schema;
#[path = "kit/server.rs"]
mod server;
#[path = "support/tool.rs"]
mod tool;

use std::sync::{Mutex, PoisonError};

use ollama::{Model, Ollama};
use serde_json::Value;
use server::{Server, kit_dir, upstream_template};
use tool::lmcheck;

/// Two models at a time would be too slow for the time limit of a run.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const MODELS: [&str; 3] = ["granite4-350m", "qwen2.5-0.5b", "qwen3-0.6b"];

/// Runs every check on a model and expects exactly these faults, in this order.
fn check(model: &str, server: &[&str], expected: &[&str]) -> Value {
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let file = kit_dir().join(format!("models/{model}.gguf"));
    assert!(file.is_file(), "no {}; run tests/kit/setup-models.sh", file.display());
    let arguments = [&["--jinja", "-m", file.to_str().unwrap()][..], server].concat();
    let server = Server::start(model, &arguments);
    let outcome = lmcheck(&["--url", &server.url(), "--deep", "--min-context", "8192"]);
    let report = outcome.report();
    assert_eq!(report["error"], Value::Null, "{model}: {report:#}");
    let found: Vec<_> = report["findings"].as_array().unwrap().iter().map(|finding| &finding["id"]).collect();
    assert_eq!(found, expected, "{model}: {report:#}");
    report
}

#[test]
#[ignore = "needs real models"]
fn healthy_models() {
    for model in MODELS {
        let report = check(model, &[], &[]);
        let passed = report["passed"].as_array().unwrap();
        for id in ["tool-call-as-text", "template-marks-in-reply", "prompt-reread"] {
            assert!(passed.iter().any(|check| check == id), "{model}: {id} did not pass: {report:#}");
        }
    }
}

#[test]
#[ignore = "needs real models"]
fn healthy_models_in_ollama() {
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let files = ["../models/granite4-350m", "../models/qwen2.5-0.5b", "../models/qwen3-0.6b"];
    let models = MODELS.into_iter().zip(files);
    let models: Vec<_> =
        models.map(|(name, file)| Model { name, file, template: None, context: None }).collect();
    let server = Ollama::start("real", &[("OLLAMA_CONTEXT_LENGTH", "8192")], &models);
    for model in MODELS {
        let options = ["--model", model, "--deep", "--min-context", "8192"];
        let report = lmcheck(&[&["--url", &server.url()][..], &options].concat()).report();
        // Where the model is depends on the computer that runs the test.
        let mut findings = report["findings"].as_array().unwrap().iter();
        assert!(findings.all(|finding| finding["id"] == "cpu-offload"), "{model}: {report:#}");
        assert_eq!(report["error"], Value::Null, "{model}");
        let passed = report["passed"].as_array().unwrap();
        for id in ["tool-call-as-text", "template-marks-in-reply", "prompt-reread"] {
            assert!(passed.iter().any(|check| check == id), "{model}: {id} did not pass: {report:#}");
        }
    }
}

#[test]
#[ignore = "needs real models"]
fn tool_calls_are_not_recognised() {
    for model in MODELS {
        check(model, &["--skip-chat-parsing"], &["tool-call-as-text"]);
    }
}

#[test]
#[ignore = "needs real models"]
fn template_of_another_model() {
    let template = upstream_template("meta-llama-Llama-3.1-8B-Instruct");
    let report = check(
        "granite4-350m",
        &["--chat-template-file", template.to_str().unwrap()],
        &["template-marks-in-reply"],
    );
    assert_eq!(report["findings"][0]["evidence"]["mark"], "<|eot_id|>");
}

#[test]
#[ignore = "needs real models"]
fn cache_with_too_few_bits() {
    let options = ["-ctk", "q4_0", "-ctv", "q4_0", "-fa", "on"];
    check("qwen2.5-0.5b", &options, &["forgets-long-text"]);
    let report = check("qwen2.5-0.5b", &[], &[]);
    assert!(report["passed"].as_array().unwrap().iter().any(|check| check == "forgets-long-text"));
}

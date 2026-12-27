//! Server setups with known faults, or none, checked against a live server.
//! Needs `tests/kit/setup.sh` to have run.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/schema.rs"]
mod schema;
#[path = "kit/server.rs"]
mod server;
#[path = "support/tool.rs"]
mod tool;

use std::path::PathBuf;

use serde_json::{Value, json};
use server::{Server, kit_dir, upstream_template};
use tool::lmcheck;

struct Case {
    name: &'static str,
    server: &'static [&'static str],
    template: Option<PathBuf>,
    min_context: Option<u64>,
}

const JINJA: &[&str] = &["--jinja"];

fn expect(case: &Case, expected: &[&str]) -> Value {
    let mut arguments = case.server.to_vec();
    if let Some(path) = &case.template {
        arguments.extend(["--chat-template-file", path.to_str().unwrap()]);
    }
    check(case.name, &arguments, case.min_context, expected)
}

/// Runs the program with every check and expects exactly these faults, in this order.
fn check(name: &str, arguments: &[&str], min_context: Option<u64>, expected: &[&str]) -> Value {
    let server = Server::start(name, arguments);
    let url = server.url();
    let min_context = min_context.map(|tokens| tokens.to_string());
    let mut arguments = vec!["--url", &url, "--deep", "--format", "json"];
    if let Some(tokens) = &min_context {
        arguments.extend(["--min-context", tokens]);
    }
    let outcome = lmcheck(&arguments);
    server.stop();
    let report = outcome.report();
    let findings = report["findings"].as_array().unwrap();
    let faults = findings.iter().filter(|finding| finding["level"] != "different");
    let found: Vec<_> = faults.map(|finding| &finding["id"]).collect();
    assert_eq!(found, expected, "{name}: {report:#}");
    assert_eq!(report["error"], Value::Null, "{name}");
    assert_eq!(outcome.code, i32::from(!expected.is_empty()), "{name}");
    report
}

fn with_template(name: &'static str, template: &str, min_context: Option<u64>) -> Case {
    Case { name, server: JINJA, template: Some(upstream_template(template)), min_context }
}

/// The tiny model's own template with one change.
fn altered_template(name: &str, alter: impl FnOnce(&str) -> String) -> PathBuf {
    let original = std::fs::read_to_string(upstream_template("Qwen-Qwen2.5-7B-Instruct")).unwrap();
    let altered = alter(&original);
    assert_ne!(original, altered);
    let folder = kit_dir().join("altered");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join(format!("{name}.jinja"));
    std::fs::write(&path, altered).unwrap();
    path
}

#[test]
#[ignore = "needs the test kit"]
fn f01_tools_not_rendered_smollm3() {
    expect(&with_template("f01", "HuggingFaceTB-SmolLM3-3B", None), &["tools-not-rendered"]);
}

#[test]
#[ignore = "needs the test kit"]
fn f02_tools_not_rendered_deepseek() {
    expect(&with_template("f02", "deepseek-ai-DeepSeek-V3.1", None), &["tools-not-rendered"]);
}

#[test]
#[ignore = "needs the test kit"]
fn f03_tools_and_results_not_rendered() {
    let case = with_template("f03", "microsoft-Phi-3.5-mini-instruct", None);
    expect(&case, &["tools-not-rendered", "tool-results-not-rendered"]);
}

#[test]
#[ignore = "needs the test kit"]
fn f04_templates_off() {
    let case = Case { name: "f04", server: &["--no-jinja"], template: None, min_context: None };
    expect(&case, &["tools-disabled"]);
}

#[test]
#[ignore = "needs the test kit"]
fn f05_context_split() {
    let case =
        Case { name: "f05", server: &["--jinja", "-np", "4"], template: None, min_context: Some(8192) };
    expect(&case, &["context-split"]);
}

#[test]
#[ignore = "needs the test kit"]
fn f06_context_too_small() {
    let case = Case { name: "f06", server: JINJA, template: None, min_context: Some(65536) };
    expect(&case, &["context-too-small"]);
}

#[test]
#[ignore = "needs the test kit"]
fn f07_prompt_cache_off() {
    let case =
        Case { name: "f07", server: &["--jinja", "--no-cache-prompt"], template: None, min_context: None };
    expect(&case, &["prompt-reread"]);
}

#[test]
#[ignore = "needs the test kit"]
fn f08_no_generation_prompt() {
    let template = altered_template("nogen", |text| {
        let start = text.find("{%- if add_generation_prompt %}").unwrap();
        let end = "{%- endif %}";
        let stop = start + text[start..].find(end).unwrap() + end.len();
        format!("{}{}", &text[..start], &text[stop..])
    });
    let case = Case { name: "f08", server: JINJA, template: Some(template), min_context: None };
    expect(&case, &["no-generation-prompt"]);
}

#[test]
#[ignore = "needs the test kit"]
fn f09_prompt_changes_every_second() {
    let template =
        altered_template("volatile", |text| format!("{{{{- strftime_now('%H:%M:%S') }}}}\n{text}"));
    let case = Case { name: "f09", server: JINJA, template: Some(template), min_context: None };
    let report = expect(&case, &["prompt-unstable"]);
    assert_eq!(report["findings"][0]["related"], json!(["prompt-reread"]));
}

#[test]
#[ignore = "needs the test kit"]
fn f10_tools_ignored_and_history_refused() {
    let case = with_template("f10", "google-gemma-2-2b-it", None);
    expect(&case, &["tools-not-rendered", "tool-history-rejected"]);
}

#[test]
#[ignore = "needs the test kit"]
fn h01_built_in_template() {
    expect(&Case { name: "h01", server: JINJA, template: None, min_context: Some(8192) }, &[]);
}

#[test]
#[ignore = "needs the test kit"]
fn h02_llama() {
    expect(&with_template("h02", "meta-llama-Llama-3.1-8B-Instruct", Some(8192)), &[]);
}

#[test]
#[ignore = "needs the test kit"]
fn h03_hermes() {
    expect(&with_template("h03", "NousResearch-Hermes-3-Llama-3.1-8B-tool_use", Some(8192)), &[]);
}

#[test]
#[ignore = "needs the test kit"]
fn h04_qwen_coder() {
    expect(&with_template("h04", "Qwen3-Coder", Some(8192)), &[]);
}

/// A list of objects becomes `any[]` in the prompt, so the model never learns the fields of the objects.
#[test]
#[ignore = "needs the test kit"]
fn f15_nested_tool_fields_gpt_oss() {
    let report =
        expect(&with_template("f15", "openai-gpt-oss-120b", Some(8192)), &["tool-details-not-rendered"]);
    let findings = report["findings"].as_array().unwrap();
    let finding = findings.iter().find(|finding| finding["id"] == "tool-details-not-rendered").unwrap();
    assert_eq!(finding["fix"]["tried"], true);
}

// The templates below ignore `add_generation_prompt`, but the model still knows that it is its turn.

/// The system prompt is there only while the last message comes from the user.
#[test]
#[ignore = "needs the test kit"]
fn f16_system_prompt_lost_after_a_tool_call() {
    let template = with_template("f16", "mistralai-Mistral-Nemo-Instruct-2407", Some(8192));
    let report = expect(&template, &["system-prompt-not-rendered"]);
    assert_eq!(report["findings"][0]["fix"]["tried"], true);
}

#[test]
#[ignore = "needs the test kit"]
fn h07_mistral_small() {
    expect(&with_template("h07", "Mistral-Small-3.2-24B-Instruct-2506", Some(8192)), &[]);
}

#[test]
#[ignore = "needs the test kit"]
fn h08_ministral() {
    expect(&with_template("h08", "mistralai-Ministral-3-14B-Reasoning-2512", Some(8192)), &[]);
}

#[test]
#[ignore = "needs the test kit"]
fn h09_nemochonk() {
    expect(&with_template("h09", "mistralai-NemoChonk", Some(8192)), &[]);
}

#[test]
#[ignore = "needs the test kit"]
fn h10_devstral() {
    expect(&with_template("h10", "unsloth-mistral-Devstral-Small-2507", Some(8192)), &[]);
}

#[test]
#[ignore = "needs the test kit"]
fn h11_command_r7b() {
    expect(&with_template("h11", "CohereForAI-c4ai-command-r7b-12-2024-tool_use", Some(8192)), &[]);
}

#[test]
#[ignore = "needs the test kit"]
fn h12_solar_open() {
    expect(&with_template("h12", "upstage-Solar-Open-100B", Some(8192)), &[]);
}

#[test]
#[ignore = "needs the test kit"]
fn f11_firefunction() {
    expect(&with_template("f11", "fireworks-ai-llama-3-firefunction-v2", None), &["tools-not-rendered"]);
}

#[test]
#[ignore = "needs the test kit"]
fn f12_rwkv() {
    expect(
        &with_template("f12", "llama-cpp-rwkv-world", None),
        &["tools-not-rendered", "tool-results-not-rendered"],
    );
}

#[test]
#[ignore = "needs the test kit"]
fn f13_speech_model() {
    expect(
        &with_template("f13", "gradium-Phonon-tts", None),
        &["tools-not-rendered", "tool-results-not-rendered", "messages-not-rendered"],
    );
}

/// The tiny model supports 131072 tokens, so dividing the context is not the reason that more are missing.
#[test]
#[ignore = "needs the test kit"]
fn f14_model_supports_too_little_context() {
    let case = Case {
        name: "f14",
        server: &["--jinja", "-c", "131072"],
        template: None,
        min_context: Some(262_144),
    };
    let report = expect(&case, &["context-too-small"]);
    assert_eq!(report["findings"][0]["fix"]["kind"], "model");
}

/// A model that can go back only to certain points of a conversation, which must not look like a missing cache.
#[test]
#[ignore = "needs the test kit"]
fn h13_recurrent_model() {
    let model = kit_dir().join("recurrent.gguf");
    let template = upstream_template("Qwen3.5-4B");
    let server = [
        "--jinja",
        "-m",
        model.to_str().unwrap(),
        "--chat-template-file",
        template.to_str().unwrap(),
        "--chat-template-kwargs",
        r#"{"enable_thinking": false}"#,
    ];
    check("h13", &server, Some(8192), &[]);
}

//! Arguments, exit codes and output of the program.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/fake.rs"]
mod fake;
#[path = "support/schema.rs"]
mod schema;
#[path = "support/tool.rs"]
mod tool;

use std::path::PathBuf;

use fake::serve_recording;
use insta::assert_snapshot;
use serde_json::{Value, json};
use tool::{lmcheck, lmcheck_with_input};

fn temporary_file(name: &str, content: &[u8]) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, content).unwrap();
    path
}

#[test]
fn faults_give_exit_code_1() {
    let url = serve_recording("ignores-tools");
    let outcome = lmcheck(&["--url", &url]);
    assert_eq!(outcome.code, 1);
    let report = outcome.report();
    assert_eq!(report["findings"][0]["id"], "tools-not-rendered");
    assert_eq!(report["error"], Value::Null);
    assert_eq!(outcome.stderr, "");
}

#[test]
fn healthy_server_gives_exit_code_0() {
    let url = serve_recording("no-cache");
    let outcome = lmcheck(&["--url", &format!("{url}/v1")]);
    assert_eq!(outcome.code, 0);
    assert_eq!(outcome.report()["findings"], json!([]));
}

#[test]
fn deep_run_finds_what_a_quick_run_skips() {
    let url = serve_recording("no-cache");
    let outcome = lmcheck(&["--url", &url, "--deep"]);
    assert_eq!(outcome.code, 1);
    assert_eq!(outcome.report()["findings"][0]["id"], "prompt-reread");
}

#[test]
fn app_tools_are_read_from_a_file_or_standard_input() {
    let path = json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]});
    let tool = |name: &str| json!({"type": "function", "function": {"name": name, "description": "For tests.", "parameters": path}});
    let tools = json!([tool("read_file"), tool("list_folder")]).to_string();
    let url = serve_recording("first-tool-only");
    for (name, content) in [("plain.json", tools.clone()), ("bom.json", format!("\u{feff}{tools}"))] {
        let file = temporary_file(name, content.as_bytes());
        let outcome = lmcheck(&["--url", &url, "--tools", file.to_str().unwrap()]);
        assert_eq!(
            outcome.report()["findings"][0]["evidence"],
            json!({"tools_sent": 2, "tools_in_prompt": 1})
        );
    }
    let outcome = lmcheck_with_input(&["--url", &url, "--tools", "-"], &tools);
    assert_eq!(outcome.report()["findings"][0]["evidence"], json!({"tools_sent": 2, "tools_in_prompt": 1}));
}

#[test]
fn bad_arguments_give_exit_code_3() {
    let not_json = temporary_file("not-json.json", b"[");
    let not_tools = temporary_file("not-tools.json", b"[{}]");
    let url = "http://127.0.0.1:9";
    for arguments in [
        &[][..],
        &["--url", ""],
        &["--url", "ftp://127.0.0.1"],
        &["--url", url, "--unknown"],
        &["--url", url, "--engine", "other"],
        &["--url", url, "--timeout-ms", "0"],
        &["--url", url, "--min-context", "many"],
        &["--url", url, "--format", "xml"],
        &["--url", url, "--tools", "does-not-exist.json"],
        &["--url", url, "--tools", not_json.to_str().unwrap()],
        &["--url", url, "--tools", not_tools.to_str().unwrap()],
    ] {
        let outcome = lmcheck(arguments);
        assert_eq!(outcome.code, 3, "{arguments:?}");
        assert_eq!(outcome.stdout, "", "{arguments:?}");
        assert!(outcome.stderr.starts_with("error: "), "{arguments:?}: {}", outcome.stderr);
    }
}

#[test]
fn help_and_version_succeed() {
    let help = lmcheck(&["--help"]);
    assert_eq!(help.code, 0);
    assert!(help.stdout.contains("LMCHECK_API_KEY") && help.stdout.contains("Exit codes"));
    let version = lmcheck(&["--version"]);
    assert_eq!((version.code, version.stdout), (0, format!("lmcheck {}\n", env!("CARGO_PKG_VERSION"))));
}

#[test]
fn text_output_with_faults() {
    let url = serve_recording("refuses-history");
    let outcome = lmcheck(&["--url", &url, "--format", "text"]);
    assert_eq!(outcome.code, 1);
    assert_snapshot!(outcome.stdout, @r"
    llama-server b13729-a7309679f, model tiny.gguf
    Each conversation gets 8192 tokens; the model supports 131072.

    Fault: The model never sees your tools [tools-not-rendered]
      The server accepted the tools, but the prompt it builds does not contain them.
      Fix: If the original model supports tools, use its own chat template: start the server without
           --chat-template-file, or with the template from the model's page. Otherwise choose a model
           built for tools.
           --jinja --chat-template-file <file>

    Fault: A finished tool call breaks the conversation [tool-history-rejected]
      The server returns an error as soon as the conversation contains a tool call and its result.
      Server error: Jinja Exception: Only system, user and assistant messages are supported.
      Fix: If the original model supports tools, use its own chat template: start the server without
           --chat-template-file, or with the template from the model's page. Otherwise choose a model
           built for tools.
           --jinja --chat-template-file <file>

    6 checks passed.
    Skipped:
      tool history rejected: tool-results-not-rendered
      the prompt contains no tools: tool-details-not-rendered
      needs --min-context: context-split, context-too-small
      llama-server does not report where the model is: cpu-offload
      needs --deep: model-reload, prompt-unstable, prompt-reread
    ");
}

#[test]
fn text_output_without_faults() {
    let url = serve_recording("no-cache");
    let outcome = lmcheck(&["--url", &url, "--format", "text"]);
    assert_eq!(outcome.code, 0);
    assert_snapshot!(outcome.stdout, @r"
    llama-server b13729-a7309679f, model tiny.gguf
    Each conversation gets 8192 tokens; the model supports 131072.

    No fault found. 10 checks passed.
    Skipped:
      needs --min-context: context-split, context-too-small
      llama-server does not report where the model is: cpu-offload
      needs --deep: model-reload, prompt-unstable, prompt-reread
    ");
}

#[test]
fn a_note_is_not_a_fault() {
    let url = serve_recording("ollama-healthy");
    let options = ["--engine", "ollama", "--model", "test", "--deep", "--format", "text"];
    let outcome = lmcheck(&[&["--url", &url][..], &options].concat());
    assert_eq!(outcome.code, 0, "{}", outcome.stdout);
    assert!(outcome.stdout.contains("Note: "), "{}", outcome.stdout);
    assert!(outcome.stdout.contains("No fault found."), "{}", outcome.stdout);
}

/// The table in the readme lists the same checks as the program.
#[test]
fn readme_lists_every_check() {
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md")).unwrap();
    let rows = readme.lines().filter(|line| line.contains("| quick |") || line.contains("| deep |"));
    let rows: Vec<_> = rows.map(|row| row.replace('`', "")).collect();
    let list: Value = serde_json::from_str(&lmcheck(&["--list-checks"]).stdout).unwrap();
    let text = |check: &Value, key: &str| check[key].as_str().unwrap().to_owned();
    let checks = list.as_array().unwrap().iter();
    let expected: Vec<_> = checks
        .map(|check| {
            format!("| {} | {} | {} |", text(check, "id"), text(check, "kind"), text(check, "summary"))
        })
        .collect();
    assert_eq!(rows, expected);
}

#[test]
fn text_output_without_a_server() {
    let outcome = lmcheck(&["--url", "http://127.0.0.1:9", "--format", "text"]);
    assert_eq!(outcome.code, 2);
    assert_snapshot!(outcome.stdout, @r"
    Could not check the server: could not connect to http://127.0.0.1:9; check the address and that the server is running
    ");
}

#[test]
fn check_list() {
    let outcome = lmcheck(&["--list-checks", "--format", "text"]);
    assert_eq!(outcome.code, 0);
    assert_snapshot!(outcome.stdout, @r"
    tools-disabled              quick  The server rejects tools because chat templates are switched off
    tools-rejected              quick  The server returns an error when tools are sent
    tools-not-rendered          quick  The server accepts tools but leaves them out of the prompt
    tool-history-rejected       quick  A finished tool call in the conversation causes an error
    tool-results-not-rendered   quick  The result of a tool call is missing from the prompt
    system-prompt-not-rendered  quick  The system prompt is missing from the prompt, always or at one point of a conversation
    messages-not-rendered       quick  Messages of the conversation are missing from the prompt
    tool-details-not-rendered   quick  The prompt contains the tools, but not all of their descriptions, fields and allowed values
    second-system-message       quick  The server refuses or loses a second system message
    no-generation-prompt        quick  The prompt never tells the model that it is its turn
    context-split               quick  The context would be large enough if it were not divided between slots
    context-too-small           quick  The context is smaller than the app needs
    cpu-offload                 quick  Part of the model runs on the CPU because it does not fit in graphics memory
    model-reload                deep   The server loads the model again for every request
    prompt-unstable             deep   The same conversation gives a different prompt a second later
    prompt-reread               deep   A follow-up message makes the server read the whole conversation again
    ");
    let list: Value = serde_json::from_str(&lmcheck(&["--list-checks"]).stdout).unwrap();
    assert_eq!(list.as_array().unwrap().len(), outcome.stdout.lines().count());
    assert_eq!(list[0]["id"], "tools-disabled");
    assert_eq!(list[0]["kind"], "quick");
}

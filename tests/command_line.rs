//! Arguments, exit codes and output of the program.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/fake.rs"]
mod fake;
#[path = "support/schema.rs"]
mod schema;
#[path = "support/tool.rs"]
mod tool;

use std::path::PathBuf;

use fake::{reply, serve, serve_recording};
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
        &["--url", ""][..],
        &["--url", "ftp://127.0.0.1"],
        &["--url", url, "--unknown"],
        &["--url", url, "--engine", "other"],
        &["--url", url, "--timeout-ms", "0"],
        &["--url", url, "--min-context", "many"],
        &["--url", url, "--format", "xml"],
        &["--url", url, "--min-context", "0"],
        &["--url", url, url],
        &["--url", "http://127.0.0.1:99999"],
        &["99999"],
        &[url, "--model", ""],
        &["qwen3:4b"],
        &["check"],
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
fn address_needs_no_option_and_a_port_is_enough() {
    let url = serve_recording("no-cache");
    let port = url.rsplit_once(':').unwrap().1;
    for address in [&url, port, url.trim_start_matches("http://")] {
        let outcome = lmcheck(&[address]);
        assert_eq!(outcome.code, 0, "{address}: {}{}", outcome.stdout, outcome.stderr);
        assert_eq!(outcome.report()["model"], "tiny.gguf");
    }
}

#[test]
fn missing_address_shows_what_to_type() {
    let outcome = lmcheck(&["--deep"]);
    assert_eq!((outcome.code, outcome.stdout.as_str()), (3, ""));
    assert_snapshot!(outcome.stderr, @r"
    error: no address given

      lmcheck 9931                    llama-server
      lmcheck 11434 --model qwen3:4b  Ollama

    These are the usual ports. Older versions of
    llama-server use 8080. Each server prints its address
    when it starts. `ollama list` shows the models.

    More: lmcheck --help
    ");
}

#[test]
fn the_name_alone_shows_what_it_can_do() {
    let outcome = lmcheck(&[]);
    assert_eq!((outcome.code, outcome.stdout.as_str()), (3, ""));
    assert_snapshot!(outcome.stderr, @r"
    Finds out why a local AI model gives wrong answers.

      lmcheck record 11434 -- opencode  start your app and write down its answers
      lmcheck why                       find out why one of them was wrong
      lmcheck 11434 --model qwen3:4b    check only the server, without an app

    11434 is the usual port of Ollama. llama-server uses 9931, older versions 8080.

    More: lmcheck --help
    ");
}

#[test]
fn mistakes_are_explained() {
    for (arguments, expected) in [
        (&["check"][..], "'check' is neither a command nor an address"),
        (&["qwen3:4b"], "a model is named with --model"),
        (&["8080", "--min-context", "32k"], "a whole number of tokens, such as 32768"),
        (&["8080", "--deeep"], "a similar argument exists: '--deep'"),
    ] {
        let outcome = lmcheck(arguments);
        assert!(outcome.stderr.contains(expected), "{}", outcome.stderr);
    }
    let unknown = lmcheck(&["8080", "--ulr", "x"]).stderr;
    assert!(!unknown.contains("-- --ulr"), "{unknown}");
}

#[test]
fn a_model_that_the_server_cannot_describe_is_not_called_missing() {
    let url = serve(|asked, stream| match asked.path.as_str() {
        "/" => reply(stream, 200, &[], "Ollama is running"),
        "/api/version" => reply(stream, 200, &[], "{}"),
        "/api/show" => reply(stream, 500, &[], r#"{"error": "broken"}"#),
        _ => reply(stream, 404, &[], "{}"),
    });
    let outcome = lmcheck(&[&url, "--model", "test"]);
    assert_eq!(outcome.report()["error"]["message"], "Ollama could not describe the model (status 500)");
}

/// Replies like an Ollama that has these models.
fn serve_ollama(models: &'static [&'static str]) -> String {
    serve(move |asked, stream| {
        let models: Vec<_> = models.iter().map(|name| json!({"name": name})).collect();
        match asked.path.as_str() {
            "/" => reply(stream, 200, &[], "Ollama is running"),
            "/api/version" => reply(stream, 200, &[], r#"{"version": "0.40.26"}"#),
            "/api/tags" => reply(stream, 200, &[], &json!({"models": models}).to_string()),
            _ => reply(stream, 404, &[], r#"{"error": "not found"}"#),
        }
    })
}

#[test]
fn a_missing_or_unknown_model_gets_the_names_of_the_others() {
    let message = |arguments: &[&str]| {
        let outcome = lmcheck(arguments);
        assert_eq!(outcome.code, 2);
        outcome.report()["error"]["message"].as_str().unwrap().to_owned()
    };
    let few = serve_ollama(&["qwen3:4b", "big:cloud", "llama3.2:3b"]);
    assert_eq!(
        message(&[&few]),
        "Ollama needs the name of a model, given with --model; it has qwen3:4b, llama3.2:3b"
    );
    assert_eq!(
        message(&[&few, "--model", "nope"]),
        "Ollama has no model named nope; it has qwen3:4b, llama3.2:3b"
    );
    const LONG: &str = "hf.co/someone/a-model-with-a-rather-long-name-GGUF:Q4_K_M";
    let many = serve_ollama(&[LONG, LONG, "a", "b", LONG, "c"]);
    assert!(message(&[&many]).ends_with(&format!("it has {LONG}, {LONG}, a, b and 2 more")));
    assert!(message(&[&serve_ollama(&["big:cloud"])]).ends_with("`ollama list` shows the names"));
    assert!(message(&[&serve_ollama(&[])]).ends_with("it has none yet, and `ollama pull` downloads one"));
}

#[test]
fn text_for_a_file_is_plain() {
    let url = serve_recording("ignores-tools");
    let outcome = lmcheck(&[&url, "--format", "text"]);
    assert!(outcome.stdout.is_ascii(), "{}", outcome.stdout);
    assert!(!outcome.stdout.contains('\u{1b}'));
    assert!(outcome.stdout.lines().all(|line| line.len() < 80), "{}", outcome.stdout);
}

#[test]
fn a_run_that_checked_nothing_says_so() {
    let url = serve_recording("ollama-not-loaded");
    let outcome = lmcheck(&[&url, "--engine", "ollama", "--model", "test", "--format", "text"]);
    assert_eq!(outcome.code, 0);
    assert!(
        outcome.stdout.starts_with("Nothing was checked: the model is not loaded.\n"),
        "{}",
        outcome.stdout
    );
    let words: Vec<_> = outcome.stdout.split_whitespace().collect();
    assert!(words.join(" ").contains("add --deep (loads and uses the model)"), "{}", outcome.stdout);
}

/// The text recognises the reasons of the checks by their words, so this uses real reports.
#[test]
fn checks_that_a_fault_blocked_are_for_the_next_run() {
    let ollama = ["--engine", "ollama", "--model", "test", "--deep"];
    for (recording, options, topics) in [
        ("templates-off", &[][..], "tools, tool results"),
        ("refuses-tools", &[], "tools, tool results"),
        ("refuses-history", &[], "tools, tool results"),
        ("ollama-no-tools", &ollama[..4], "tools, tool results"),
        (
            "ollama-unloads",
            &ollama,
            "tools, tool calls, tool results, system prompt, messages, start of reply, end of reply, reply speed",
        ),
    ] {
        let outcome = lmcheck(&[&[&serve_recording(recording), "--format", "text"], options].concat());
        let words = outcome.stdout.split_whitespace().collect::<Vec<_>>().join(" ");
        let expected = format!("Skipped {topics}: run again after the fix");
        assert!(words.contains(&expected), "{recording}: {}", outcome.stdout);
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

/// The test server gets another port in every run.
fn with_usual_port(text: &str, url: &str) -> String {
    text.replace(url, "http://127.0.0.1:8080")
}

#[test]
fn text_output_with_faults() {
    let url = serve_recording("refuses-history");
    let outcome = lmcheck(&["--url", &url, "--format", "text"]);
    assert_eq!(outcome.code, 1);
    assert_snapshot!(with_usual_port(&outcome.stdout, &url), @"
    2 faults found.

    your app -x- llama-server -x- tiny.gguf
    http://127.0.0.1:8080, version b13729-a7309679f
    Each conversation gets 8192 tokens; the model supports 131072.

    Fault     The model never sees your tools [tools-not-rendered]
              The server accepted the tools, but the prompt it builds does not
              contain them.

    Fault     A finished tool call breaks the conversation [tool-history-rejected]
              The server returns an error as soon as the conversation contains a
              tool call and its result.
              Server error: Jinja Exception: Only system, user and assistant
              messages are supported.

    Fix both  If the original model supports tools, use its own chat template:
              start the server without --chat-template-file, or give it the
              template from the model's page with these options. Otherwise choose a
              model built for tools.
    Options   --jinja --chat-template-file <file>

    Passed    system prompt, messages, start of reply
    Skipped   tools, tool results: run again after the fix
              tool calls, end of reply, long texts, reply speed: add --deep (uses
              the model)
              context size: add --min-context N (tokens your app needs)
              graphics memory: llama-server does not report where the model is
    ");
}

#[test]
fn text_output_without_faults() {
    let url = serve_recording("no-cache");
    let outcome = lmcheck(&["--url", &url, "--format", "text"]);
    assert_eq!(outcome.code, 0);
    assert_snapshot!(with_usual_port(&outcome.stdout, &url), @"
    No fault found in what was checked.

    llama-server, model tiny.gguf
    http://127.0.0.1:8080, version b13729-a7309679f
    Each conversation gets 8192 tokens; the model supports 131072.
    If the model forgets things, add --min-context 32768 (or what your app needs).

    Passed    tools, tool results, system prompt, messages, start of reply
    Skipped   tool calls, end of reply, long texts, reply speed: add --deep (uses
              the model)
              your app's own tools: add --tools FILE with their definitions
              graphics memory: llama-server does not report where the model is
    ");
}

#[test]
fn a_note_is_not_a_fault() {
    let url = serve_recording("ollama-healthy");
    let options = ["--engine", "ollama", "--model", "test", "--deep", "--format", "text"];
    let outcome = lmcheck(&[&["--url", &url][..], &options].concat());
    assert_eq!(outcome.code, 0, "{}", outcome.stdout);
    assert!(
        outcome.stdout.starts_with("No fault found in what was checked. 1 note.\n"),
        "{}",
        outcome.stdout
    );
    assert!(outcome.stdout.contains("\nNote      "), "{}", outcome.stdout);
}

/// The table in the documentation lists the same checks as the program.
#[test]
fn documentation_lists_every_check() {
    let page = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/checks.md")).unwrap();
    let rows = page.lines().filter(|line| line.contains("| quick |") || line.contains("| deep |"));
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
    let outcome = lmcheck(&["9", "--format", "text"]);
    assert_eq!(outcome.code, 2);
    assert_snapshot!(outcome.stdout, @r"
    Could not check the server.

    Reason    could not connect to http://127.0.0.1:9; check the address and that
              the server is running
    Advice    The usual ports are 9931 for llama-server, 8080 for older versions of
              it, and 11434 for Ollama.
    ");
}

#[test]
fn check_list() {
    let outcome = lmcheck(&["--list-checks", "--format", "text"]);
    assert_eq!(outcome.code, 0);
    assert_snapshot!(outcome.stdout, @"
    Every run
      tools-disabled              The server rejects tools because chat templates are switched off
      tools-rejected              The server returns an error when tools are sent
      tools-not-rendered          The server accepts tools but leaves them out of the prompt
      tool-history-rejected       A finished tool call in the conversation causes an error
      tool-results-not-rendered   The result of a tool call is missing from the prompt
      system-prompt-not-rendered  The system prompt is missing from the prompt, always or at one point of a conversation
      messages-not-rendered       Messages or tool calls of the conversation are missing from the prompt
      tool-details-not-rendered   The prompt contains the tools, but not all of their descriptions, fields and allowed values
      second-system-message       The server refuses or loses a second system message
      no-generation-prompt        The prompt never tells the model that it is its turn
      cpu-offload                 Part of the model runs on the CPU because it does not fit in graphics memory

    With --min-context N
      context-split               The context would be large enough if it were not divided between slots
      context-too-small           The context is smaller than the app needs

    With --deep
      tool-call-as-text           The model calls a tool, but the app receives the call as ordinary text
      template-marks-in-reply     The model writes marks of the chat template into its answers, and may not stop
      forgets-long-text           The model cannot repeat a list that it has just read, because a setting damages it
      model-reload                The server loads the model again for every request
      prompt-unstable             The same conversation gives a different prompt a second later
      prompt-reread               A follow-up message makes the server read the whole conversation again
    ");
    let list: Value = serde_json::from_str(&lmcheck(&["--list-checks"]).stdout).unwrap();
    let lines = outcome.stdout.lines().filter(|line| line.starts_with("  "));
    assert_eq!(list.as_array().unwrap().len(), lines.count());
    assert_eq!(list[0]["id"], "tools-disabled");
    assert_eq!(list[0]["kind"], "quick");
}

#[test]
fn an_app_without_dashes_is_answered_with_the_right_command() {
    let outcome = lmcheck(&["record", "11434", "python3", "my agent.py", "--fast"]);
    assert_eq!((outcome.code, outcome.stdout.as_str()), (3, ""));
    let quote = if cfg!(windows) { '"' } else { '\'' };
    assert_snapshot!(outcome.stderr.replace(quote, "QUOTE"), @r"
    error: to start an app, put -- in front of it

      lmcheck record 11434 -- python3 QUOTEmy agent.pyQUOTE --fast
    ");
    assert!(lmcheck(&["record", "11434", "--fast"]).stderr.contains("unexpected argument '--fast'"));
}

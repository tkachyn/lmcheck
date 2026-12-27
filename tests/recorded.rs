//! Runs every check on replies recorded from a real server.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "recorded/cases.rs"]
mod cases;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

use cases::CASES;
use lmcheck_core::{
    ErrorCode, Evidence, Failure, Finding, FixKind, Level, Method, Reply, Report, Request, Transport,
    list_checks, run_with,
};
use serde_json::{Value, json};

/// Answers with the recorded replies, and insists on the recorded requests in the recorded order.
struct Replay {
    name: &'static str,
    exchanges: RefCell<VecDeque<Value>>,
}

impl Transport for Replay {
    fn send(&self, request: &Request) -> Result<Reply, Failure> {
        let method = match request.method {
            Method::Get => "GET",
            Method::Post => "POST",
        };
        let sent = json!({"method": method, "path": request.path, "body": request.body});
        let exchange = self.exchanges.borrow_mut().pop_front();
        let exchange = exchange.unwrap_or_else(|| panic!("{}: unexpected request {sent}", self.name));
        assert_eq!(exchange["request"], sent, "{}: record the replies again", self.name);
        let reply = &exchange["reply"];
        if reply.is_null() {
            return Err(Failure { code: ErrorCode::Timeout, message: "too slow".to_owned() });
        }
        let body = reply["body"].as_str().map_or_else(|| reply["body"].to_string(), str::to_owned);
        Ok(Reply {
            status: reply["status"].as_u64().unwrap().try_into().unwrap(),
            server: reply["server"].as_str().map(str::to_owned),
            body: body.into_bytes(),
        })
    }

    fn pause(&self, _: Duration) -> Result<(), Failure> {
        Ok(())
    }
}

fn replay(name: &'static str) -> Report {
    replay_changed(name, |_| {})
}

/// Replays a recording after changing the replies in it.
fn replay_changed(name: &'static str, change: impl FnOnce(&mut VecDeque<Value>)) -> Report {
    let case = CASES.iter().find(|case| case.name == name).unwrap();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../tests/recorded/{name}.json"));
    let mut exchanges = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    change(&mut exchanges);
    let transport = Replay { name, exchanges: RefCell::new(exchanges) };
    let report = run_with(&transport, &case.options("http://127.0.0.1"));
    assert!(transport.exchanges.borrow().is_empty(), "{name}: fewer requests than recorded");
    assert_eq!(report.error, None, "{name}");
    assert_accounts_for_every_check(&report);
    report
}

fn assert_accounts_for_every_check(report: &Report) {
    let mut seen: Vec<&str> = report.findings.iter().map(|finding| finding.id.as_str()).collect();
    seen.extend(report.passed.iter().map(String::as_str));
    seen.extend(report.skipped.iter().map(|skipped| skipped.id.as_str()));
    seen.sort_unstable();
    let mut known: Vec<&str> = list_checks().map(|check| check.id).collect();
    known.sort_unstable();
    assert_eq!(seen, known);
}

fn ids(report: &Report) -> Vec<&str> {
    report.findings.iter().map(|finding| finding.id.as_str()).collect()
}

fn only_finding(name: &'static str, id: &str) -> Finding {
    let report = replay(name);
    assert_eq!(ids(&report), [id], "{name}");
    report.findings.into_iter().next().unwrap()
}

fn skip_reason<'a>(report: &'a Report, id: &str) -> &'a str {
    &report.skipped.iter().find(|skipped| skipped.id == id).unwrap().reason
}

fn count(finding: &Finding, name: &str) -> u64 {
    match finding.evidence[name] {
        Evidence::Count(value) => value,
        ref other => panic!("{name} is {other:?}"),
    }
}

#[test]
fn healthy_server_passes_every_check() {
    let report = replay("healthy");
    assert_eq!(report.findings, []);
    let skipped: Vec<_> = report.skipped.iter().map(|skipped| skipped.id.as_str()).collect();
    assert_eq!(skipped, ["forgets-long-text", "cpu-offload", "model-reload"]);
    let engine = report.engine.unwrap();
    assert_eq!(engine.name, "llama-server");
    assert!(engine.version.is_some_and(|version| version.contains("a7309679")));
    assert_eq!(report.model.as_deref(), Some("tiny.gguf"));
    let context = report.context.unwrap();
    assert_eq!((context.per_conversation, context.supported_by_model), (8192, Some(131_072)));
}

#[test]
fn templates_switched_off() {
    let report = replay("templates-off");
    assert_eq!(ids(&report), ["tools-disabled"]);
    assert_eq!(report.findings[0].fix.command.as_deref(), Some("--jinja"));
    for id in ["tools-rejected", "tools-not-rendered", "tool-history-rejected", "tool-results-not-rendered"] {
        assert_eq!(skip_reason(&report, id), "tools disabled");
    }
}

#[test]
fn simple_tool_refused() {
    let report = replay("refuses-tools");
    assert_eq!(ids(&report), ["tools-rejected"]);
    let Evidence::Text(message) = &report.findings[0].evidence["server_error"] else { panic!("no message") };
    assert_eq!(message, "Jinja Exception: Tools are not supported.");
    assert_eq!(skip_reason(&report, "tools-not-rendered"), "tools rejected");
}

#[test]
fn app_tools_refused() {
    let finding = only_finding("refuses-app-tools", "tools-rejected");
    assert_eq!(finding.fix.kind, FixKind::Request);
    let text = serde_json::to_string(&finding).unwrap();
    assert!(!text.contains("no-such-type") && !text.contains("find_text"), "quotes the app's tools: {text}");
}

#[test]
fn tools_and_results_left_out() {
    let report = replay("ignores-tools");
    assert_eq!(ids(&report), ["tools-not-rendered", "tool-results-not-rendered"]);
    assert!(report.findings.iter().all(|finding| finding.level == Level::Proven));
}

#[test]
fn some_app_tools_left_out() {
    let finding = only_finding("first-tool-only", "tools-not-rendered");
    assert_eq!((count(&finding, "tools_sent"), count(&finding, "tools_in_prompt")), (2, 1));
}

#[test]
fn tool_history_refused() {
    let report = replay("refuses-history");
    assert_eq!(ids(&report), ["tools-not-rendered", "tool-history-rejected"]);
    assert_eq!(skip_reason(&report, "tool-results-not-rendered"), "tool history rejected");
}

#[test]
fn parts_of_requests_are_lost() {
    let report = replay("loses-details");
    let faults = ["system-prompt-not-rendered", "messages-not-rendered", "tool-details-not-rendered"];
    assert_eq!(ids(&report), faults);
    let levels: Vec<_> = report.findings.iter().map(|finding| finding.level).collect();
    assert_eq!(levels, [Level::Proven, Level::Proven, Level::Likely]);
    assert_eq!(skip_reason(&report, "second-system-message"), "a consequence of system-prompt-not-rendered");

    let [system, messages, details] = &report.findings[..] else { panic!("three findings") };
    assert!(system.title.ends_with("after a tool call"), "{}", system.title);
    assert_eq!((count(system, "requests_sent"), count(system, "requests_without_system_prompt")), (3, 1));
    let missing = |finding: &Finding| match &finding.evidence["missing"] {
        Evidence::Text(text) => text.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(missing(messages), "the arguments of earlier tool calls");
    assert_eq!((count(details, "details_sent"), count(details, "details_missing")), (17, 8));
    assert_eq!(
        missing(details),
        "names of fields inside other fields, names of fields inside lists, descriptions of fields inside other \
         fields, descriptions of fields inside lists, allowed values"
    );
    // Whether the advice helps was tried on the server; a template cannot be exchanged for a test.
    assert!(system.fix.tried && details.fix.tried);
    assert!(!messages.fix.tried);
}

/// A question alone shows the tools, so only a longer request reveals the loss.
#[test]
fn tools_lost_next_to_a_system_prompt() {
    let report = replay("system-or-tools");
    assert_eq!(ids(&report), ["tools-not-rendered", "system-prompt-not-rendered"]);
    let [tools, system] = &report.findings[..] else { panic!("two findings") };
    assert!(tools.title.ends_with("if there is a system prompt"), "{}", tools.title);
    assert_eq!((count(tools, "requests_sent"), count(tools, "requests_without_tools")), (3, 3));
    assert!(tools.fix.tried);
    assert_eq!(tools.fix, system.fix);
    assert_eq!(skip_reason(&report, "tool-details-not-rendered"), "tools not rendered");
}

#[test]
fn names_the_lost_details_of_app_tools() {
    let report = replay("loses-app-details");
    let details = report.findings.iter().find(|finding| finding.id == "tool-details-not-rendered").unwrap();
    assert_eq!(details.level, Level::Proven);
    assert_eq!((count(details, "details_sent"), count(details, "details_missing")), (15, 3));
    let expected = "Affected: customer.id of create_order, items[].sku of create_order.";
    assert!(details.detail.ends_with(expected), "{}", details.detail);
    assert!(details.fix.tried);
}

#[test]
fn second_system_message_refused() {
    let finding = only_finding("one-system-message", "second-system-message");
    assert_eq!(finding.level, Level::Different);
    assert!(finding.title.contains("refuses"), "{}", finding.title);
    assert!(finding.fix.tried);
}

#[test]
fn turn_marker_missing() {
    let finding = only_finding("no-turn", "no-generation-prompt");
    assert_eq!(finding.level, Level::Likely);
    let Evidence::Text(marker) = &finding.evidence["missing_marker"] else { panic!("no marker") };
    assert_eq!(marker, "<|im_start|>assistant");
}

#[test]
fn context_too_small() {
    let finding = only_finding("context-too-small", "context-too-small");
    assert_eq!((count(&finding, "context"), count(&finding, "context_needed")), (8192, 65536));
    assert!(finding.fix.command.is_some_and(|command| command.starts_with("-c 65536")));
}

#[test]
fn context_divided() {
    let finding = only_finding("four-slots", "context-split");
    assert_eq!((count(&finding, "context_per_slot"), count(&finding, "slots")), (2048, 4));
    let finding = only_finding("two-slots", "context-split");
    assert_eq!(finding.level, Level::Likely, "the server may share its context, and does not say so");
    assert_eq!(finding.fix.command.as_deref(), Some("-np 1 -c 8192"));
}

#[test]
fn prompt_changes_with_the_clock() {
    let finding = only_finding("clock", "prompt-unstable");
    assert_eq!(finding.related, ["prompt-reread"]);
}

#[test]
fn cache_switched_off() {
    let finding = only_finding("no-cache", "prompt-reread");
    assert_eq!(count(&finding, "reused_tokens"), 0);
}

#[test]
fn tool_calls_arrive_as_text() {
    let finding = only_finding("call-as-text", "tool-call-as-text");
    assert_eq!(finding.level, Level::Proven);
}

#[test]
fn one_recognised_tool_call_is_enough() {
    let report = replay_changed("call-as-text", |exchanges| {
        let is_question = |exchange: &&mut Value| !exchange["request"]["body"]["tools"].is_null();
        let chat =
            exchanges.iter_mut().filter(|exchange| exchange["request"]["path"] == "/v1/chat/completions");
        let second = chat.filter(is_question).nth(1).unwrap();
        second["reply"]["body"]["choices"][0]["message"]["tool_calls"] = json!([{"type": "function"}]);
    });
    assert_eq!(report.findings, []);
}

#[test]
fn template_of_another_model() {
    let finding = only_finding("other-model", "template-marks-in-reply");
    let Evidence::Text(mark) = &finding.evidence["mark"] else { panic!("no mark") };
    assert_eq!(mark, "<|eot_id|>");
}

#[test]
fn slow_model_does_not_spoil_the_report() {
    let report = replay_changed("other-model", |exchanges| {
        let last =
            exchanges.iter().rposition(|exchange| exchange["request"]["path"] == "/v1/chat/completions");
        exchanges[last.unwrap()]["reply"] = Value::Null;
    });
    assert_eq!(report.findings, []);
    assert!(skip_reason(&report, "template-marks-in-reply").contains("in time"));
}

#[test]
fn slow_server_leaves_a_missing_cache_unconfirmed() {
    let report = replay_changed("no-cache", |exchanges| {
        let is_chat = |exchange: &&mut Value| exchange["request"]["path"] == "/v1/chat/completions";
        exchanges.iter_mut().filter(is_chat).nth(2).unwrap()["reply"] = Value::Null;
    });
    assert_eq!(report.findings, []);
    assert!(skip_reason(&report, "prompt-reread").contains("too slow"));
}

#[test]
fn healthy_ollama_passes_every_check() {
    let report = replay("ollama-healthy");
    // The recording was made on a computer without a graphics card.
    assert_eq!(ids(&report), ["cpu-offload"]);
    assert_eq!(report.findings[0].level, Level::Different);
    let skipped: Vec<_> = report.skipped.iter().map(|skipped| skipped.id.as_str()).collect();
    assert_eq!(skipped, ["forgets-long-text"]);
    assert_eq!(report.engine.unwrap().name, "ollama");
    assert_eq!(report.model.as_deref(), Some("test"));
}

/// Changes how much of the model the recorded Ollama has in graphics memory.
fn ollama_with_graphics_memory(percent: u64) -> Report {
    replay_changed("ollama-healthy", |exchanges| {
        let list = exchanges.iter_mut().find(|exchange| exchange["request"]["path"] == "/api/ps").unwrap();
        let model = &mut list["reply"]["body"]["models"][0];
        model["size_vram"] = json!(model["size"].as_u64().unwrap() * percent / 100);
    })
}

#[test]
fn model_partly_on_the_cpu() {
    let report = ollama_with_graphics_memory(75);
    assert_eq!(ids(&report), ["cpu-offload"]);
    assert_eq!(report.findings[0].level, Level::Likely);
    assert_eq!(count(&report.findings[0], "percent_on_cpu"), 25);
    assert_eq!(ollama_with_graphics_memory(100).findings, []);
}

#[test]
fn ollama_context_too_small() {
    let report = replay("ollama-context");
    assert_eq!(ids(&report), ["context-too-small", "cpu-offload"]);
    assert!(report.findings[0].detail.contains("lose their oldest messages"));
    assert_eq!(report.findings[0].fix.command.as_deref(), Some("OLLAMA_CONTEXT_LENGTH=32768"));
}

#[test]
fn ollama_model_without_tools() {
    let report = replay("ollama-no-tools");
    assert_eq!(ids(&report)[0], "tools-rejected");
    assert_eq!(report.findings[0].fix.kind, FixKind::Model);
}

#[test]
fn quick_run_does_not_load_a_model() {
    let report = replay("ollama-not-loaded");
    assert_eq!(report.findings, []);
    assert_eq!(report.context, None);
    assert_eq!(report.passed, Vec::<String>::new());
    assert!(skip_reason(&report, "tools-not-rendered").contains("--deep"));
}

#[test]
fn ollama_unloads_the_model_at_once() {
    let finding = only_finding("ollama-unloads", "model-reload");
    assert_eq!(finding.level, Level::Likely);
}

//! Compares the program with an independent count on templates that were never used to correct a check. Needs
//! `tests/kit/setup.sh` and `tests/kit/setup-unseen.sh` to have run.
//!
//! The count uses none of the program's code and another method: every part of a request is one unusual word, and the
//! words are looked up in the prompt. That works only for a request made for it, not for the request of a real app.
//!
//! If a check is corrected because of one of these templates, the template is no longer unseen: replace it with a new
//! one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/schema.rs"]
mod schema;
#[path = "kit/server.rs"]
mod server;
#[path = "support/tool.rs"]
mod tool;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use server::{Server, kit_dir, post};
use tool::lmcheck;

/// Fewer would say little about false alarms.
const HEALTHY: usize = 30;

/// Checks that the count can judge.
const JUDGED: [&str; 9] = [
    "tools-rejected",
    "tools-not-rendered",
    "tool-history-rejected",
    "tool-results-not-rendered",
    "system-prompt-not-rendered",
    "messages-not-rendered",
    "tool-details-not-rendered",
    "second-system-message",
    "tools-disabled",
];

fn prompt(server: &Server, messages: &[Value], tools: &[Value]) -> Option<String> {
    let mut body = json!({"messages": messages});
    if !tools.is_empty() {
        body["tools"] = tools.into();
    }
    let reply = post(server.port(), "/apply-template", &body.to_string()).unwrap();
    let (_, body) = reply.split_once("\r\n\r\n").unwrap();
    let body: Value = serde_json::from_str(body).unwrap();
    body["prompt"].as_str().map(str::to_owned)
}

fn tool() -> Value {
    json!({"type": "function", "function": {
        "name": "wwatool", "description": "wwadesc", "parameters": {"type": "object", "properties": {
            "wwbname": {"type": "string", "description": "wwbdesc"},
            "wwclist": {"type": "array", "description": "wwcdesc", "items": {"type": "object", "properties": {
                "wwdinner": {"type": "string", "description": "wwddesc"}}, "required": ["wwdinner"]}},
            "wwegroup": {"type": "object", "description": "wwedesc", "properties": {
                "wwfinner": {"type": "string", "description": "wwfdesc"}}},
            "wwgmode": {"type": "string", "description": "wwgdesc", "enum": ["wwgone", "wwgtwo"]}
        }, "required": ["wwbname"]}
    }})
}

const DETAILS: [&str; 15] = [
    "wwadesc", "wwbname", "wwbdesc", "wwclist", "wwcdesc", "wwdinner", "wwddesc", "wwegroup", "wwedesc",
    "wwfinner", "wwfdesc", "wwgmode", "wwgdesc", "wwgone", "wwgtwo",
];

fn text(role: &str, content: &str) -> Value {
    json!({"role": role, "content": content})
}

/// The checks that have to find something with this template.
fn count(server: &Server) -> BTreeSet<&'static str> {
    let call = json!({"role": "assistant", "content": "", "tool_calls": [{"id": "call12345", "type": "function",
        "function": {"name": "wwatool", "arguments": "{\"wwbname\":\"wwhargument\"}"}}]});
    let result =
        json!({"role": "tool", "tool_call_id": "call12345", "name": "wwatool", "content": "wwiresult"});
    let talk = [
        text("system", "wwjsystem"),
        text("user", "wwkquestion"),
        call,
        result,
        text("assistant", "wwlanswer"),
        text("user", "wwmnext"),
    ];
    let mut found = BTreeSet::new();
    let has = |prompt: &str, words: &[&str]| words.iter().all(|word| prompt.contains(word));

    let with_tools = prompt(server, &talk[1..2], &[tool()]);
    let history = prompt(server, &talk[1..4], &[tool()]);
    let shows_tools = with_tools.as_ref().is_some_and(|prompt| prompt.contains("wwatool"));
    match (&with_tools, &history) {
        (None, _) => _ = found.insert("tools-rejected"),
        (Some(_), None) => _ = found.insert("tool-history-rejected"),
        (Some(_), Some(prompt)) if !prompt.contains("wwiresult") => {
            found.insert("tool-results-not-rendered");
        }
        _ => {}
    }
    if with_tools.is_some() && !shows_tools {
        found.insert("tools-not-rendered");
    }

    // Without tools in the prompt, the conversation has no tool calls either.
    let (requests, tools): (Vec<Vec<Value>>, &[Value]) = if shows_tools {
        ([2, 4, 6].map(|count| talk[..count].to_vec()).into(), &[tool()])
    } else {
        let plain = [&talk[..2], &talk[4..]].concat();
        ([2, 4].map(|count| plain[..count].to_vec()).into(), &[])
    };
    for messages in requests {
        let Some(prompt) = prompt(server, &messages, tools) else { continue };
        // The name of the tool and of its first field also stand in the tool call.
        if shows_tools && !DETAILS.iter().any(|word| *word != "wwbname" && prompt.contains(word)) {
            found.insert("tools-not-rendered");
        } else if shows_tools && !has(&prompt, &DETAILS) {
            found.insert("tool-details-not-rendered");
        }
        if !prompt.contains("wwjsystem") {
            found.insert("system-prompt-not-rendered");
        }
        let sent = json!(messages).to_string();
        let words = ["wwkquestion", "wwhargument", "wwlanswer", "wwmnext"];
        if words.iter().any(|word| sent.contains(word) && !prompt.contains(word)) {
            found.insert("messages-not-rendered");
        }
    }

    if prompt(server, &talk[..2], &[]).is_some() {
        let two = [text("system", "wwnfirst"), text("system", "wwosecond"), talk[1].clone()];
        if !prompt(server, &two, &[]).is_some_and(|prompt| has(&prompt, &["wwnfirst", "wwosecond"])) {
            found.insert("second-system-message");
        }
    }
    found
}

/// What the program finds, including faults that it reports as a consequence of another one.
fn checked(server: &Server) -> BTreeSet<&'static str> {
    let report = lmcheck(&["--url", &server.url()]).report();
    assert_eq!(report["error"], Value::Null);
    let findings = report["findings"].as_array().unwrap();
    let ids = findings
        .iter()
        .flat_map(|finding| std::iter::once(&finding["id"]).chain(finding["related"].as_array().unwrap()));
    ids.filter_map(|id| JUDGED.into_iter().find(|judged| id == judged)).collect()
}

/// The findings of the program and of the count, or nothing if the server does not load the template.
fn compare(template: &Path) -> Option<[BTreeSet<&'static str>; 2]> {
    let name = template.file_stem().unwrap().to_str().unwrap();
    let arguments = ["--jinja", "--chat-template-file", template.to_str().unwrap()];
    let server = Server::try_start(&format!("unseen-{name}"), &arguments).ok()?;
    Some([checked(&server), count(&server)])
}

#[test]
#[ignore = "needs the unseen templates"]
fn agrees_with_an_independent_count() {
    let folder = kit_dir().join("unseen");
    let names = include_str!("kit/unseen-templates.txt").lines().map(|line| line.split_once(' ').unwrap().0);
    let templates: Vec<PathBuf> =
        names.map(|name| folder.join(format!("{}.jinja", name.replace('/', "__")))).collect();
    assert!(templates.iter().all(|path| path.is_file()), "run tests/kit/setup-unseen.sh");

    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                while let Some(template) = templates.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let result = compare(template);
                    results.lock().unwrap().push((template.file_stem().unwrap(), result));
                }
            });
        }
    });
    let results = results.into_inner().unwrap();
    let judged: Vec<_> = results.iter().filter_map(|(name, result)| Some((name, result.as_ref()?))).collect();
    let wrong: Vec<_> = judged.iter().filter(|(_, [checked, count])| checked != count).collect();
    assert!(wrong.is_empty(), "the program first, the count second: {wrong:#?}");
    let is_healthy =
        |(_, [_, count]): &&(_, &[BTreeSet<&str>; 2])| count.iter().all(|id| *id == "second-system-message");
    let healthy = judged.iter().filter(is_healthy).count();
    println!("{} templates judged, {healthy} of them healthy", judged.len());
    assert!(healthy >= HEALTHY, "only {healthy} healthy templates");
}

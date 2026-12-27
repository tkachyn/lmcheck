use serde_json::json;

use super::probes::{Probes, question, system};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::account::{Role, helps, lost};
use crate::engine::Chat;
use crate::http::Failure;
use crate::report::{Fix, Level};

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "second-system-message",
        kind: CheckKind::Quick,
        summary: "The server refuses or loses a second system message",
    },
    causes: &["system-prompt-not-rendered"],
    is_slow: false,
    run,
};

const SECOND: &str = "Keep to the rules of the project folder.";

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let second = json!({"role": "system", "content": SECOND});
    let chat = Chat { messages: vec![system(), second, question()], ..Chat::default() };
    if let Some(reason) = probes.engine.cannot_render(&chat) {
        return Ok(Outcome::Skipped(reason));
    }
    let (title, detail) = match probes.account(&chat)? {
        Ok(account) => {
            if lost(&account, |role| role == Role::System).is_empty() {
                return Ok(Outcome::Passed);
            }
            (
                "The model sees only one of several system messages",
                "The server accepted two system messages, but the prompt it builds contains only one of them.",
            )
        }
        Err(_) => {
            let single = Chat { messages: vec![system(), question()], ..Chat::default() };
            if probes.engine.render(&single)?.is_err() {
                return Ok(Outcome::Skipped("the server refuses every system message"));
            }
            (
                "The server refuses a second system message",
                "A request with one system message is accepted, and the same request with two is refused.",
            )
        }
    };
    // Both system messages come first.
    let tried = helps(&chat, &[0, 1], join_system_messages, &|chat| probes.engine.render(chat))?;
    Ok(Outcome::Found(Fault {
        // It matters only to apps that send more than one.
        level: Level::Different,
        title,
        detail: format!("{detail} This matters only if your app sends more than one."),
        evidence: vec![],
        fix: Fix::in_request("In the app, join all system messages into one.", tried),
    }))
}

fn join_system_messages(chat: &Chat) -> Chat {
    let (system, others): (Vec<_>, Vec<_>) = chat
        .messages
        .iter()
        .cloned()
        .partition(|message| message.get("role").is_some_and(|role| role == "system"));
    let texts: Vec<_> = system.iter().filter_map(|message| message.get("content")?.as_str()).collect();
    let mut messages = vec![json!({"role": "system", "content": texts.join("\n\n")})];
    messages.extend(others);
    Chat { messages, ..chat.clone() }
}

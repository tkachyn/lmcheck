use serde_json::json;

use super::probes::{Probes, question, system};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::account::{Role, helps, lost, repairs};
use crate::engine::{Chat, Remedy};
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
    let render = |chat: &Chat| probes.engine.render(chat);
    let (title, detail, helped) = match probes.account(&chat)? {
        Ok(account) => {
            let lost = lost(&account, |part| part.role == Role::System);
            let (title, detail) = match lost.len() {
                0 => return Ok(Outcome::Passed),
                1 => (
                    "The model sees only one of several system messages",
                    "The server accepted two system messages, but the prompt it builds contains only one of them.",
                ),
                _ => (
                    "The model sees no system message if there are several",
                    "The server accepted two system messages, but the prompt it builds contains neither of them.",
                ),
            };
            (title, detail, helps(&chat, &account, &lost, join_system_messages, &render)?)
        }
        Err(_) => {
            let single = Chat { messages: vec![system(), question()], ..Chat::default() };
            if probes.engine.render(&single)?.is_err() {
                return Ok(Outcome::Skipped("the server refuses every system message"));
            }
            (
                "The server refuses a second system message",
                "A request with one system message is accepted, and the same request with two is refused.",
                repairs(&chat, join_system_messages, &render)?,
            )
        }
    };
    Ok(Outcome::Found(Fault {
        // It matters only to apps that send more than one.
        level: Level::Different,
        title,
        detail: format!("{detail} Most apps send only one."),
        evidence: vec![],
        fix: if helped {
            Fix::tried_in_request("If your app sends several, join them into one in the app.", "")
        } else {
            probes.engine.fix(&Remedy::CorrectTemplate)
        },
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

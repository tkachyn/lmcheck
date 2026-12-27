use serde_json::Value;

use super::probes::{Probes, Sample};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::account::{Role, helps, lost};
use crate::engine::Chat;
use crate::http::Failure;
use crate::report::{Fix, Level};

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "system-prompt-not-rendered",
        kind: CheckKind::Quick,
        summary: "The system prompt is missing from the prompt, always or at one point of a conversation",
    },
    causes: &[],
    is_slow: false,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let samples = match probes.samples()? {
        Ok(samples) => samples,
        Err(reason) => return Ok(Outcome::Skipped(reason)),
    };
    let affected: Vec<&Sample> = samples.iter().filter(|sample| loses_system_prompt(sample)).collect();
    let Some(first) = affected.first() else { return Ok(Outcome::Passed) };
    let always = affected.len() == samples.len();
    let after_tool = first.chat.messages.last().is_some_and(|message| has_role(message, "tool"));
    let (title, detail) = if always {
        (
            "The model never sees your system prompt",
            "The server accepted a system message, but the prompt it builds does not contain it.",
        )
    } else if after_tool {
        (
            "The model loses your system prompt after a tool call",
            "Right after a tool has answered, the prompt that the server builds no longer contains the system message.",
        )
    } else {
        (
            "The model sometimes loses your system prompt",
            "At one point of a normal conversation, the prompt that the server builds does not contain the system message.",
        )
    };
    let parts = lost(&first.account, |role| role == Role::System);
    let tried = helps(&first.chat, &parts, into_first_user_message, &|chat| probes.engine.render(chat))?;
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title,
        detail: detail.to_owned(),
        evidence: vec![
            ("requests_sent", samples.len().into()),
            ("requests_without_system_prompt", affected.len().into()),
        ],
        fix: Fix::in_request(
            "In the app, put the text of the system message at the start of the first user message.",
            tried,
        ),
    }))
}

fn loses_system_prompt(sample: &Sample) -> bool {
    !lost(&sample.account, |role| role == Role::System).is_empty()
}

fn has_role(message: &Value, role: &str) -> bool {
    message.get("role").is_some_and(|value| value == role)
}

fn into_first_user_message(chat: &Chat) -> Chat {
    let mut chat = chat.clone();
    let is_system = |message: &Value| has_role(message, "system");
    let Some(system) = chat.messages.iter().position(is_system).map(|index| chat.messages.remove(index))
    else {
        return chat;
    };
    if let Some(user) = chat.messages.iter_mut().find(|message| has_role(message, "user"))
        && let Some(Value::String(text)) = user.get_mut("content")
        && let Some(rules) = system.get("content").and_then(Value::as_str)
    {
        *text = format!("{rules}\n\n{text}");
    }
    chat
}

use serde_json::Value;

use super::probes::{Probes, Sample};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::account::{Part, Role, helps, lost};
use crate::engine::{Chat, Remedy};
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
    let samples = probes.samples()?;
    let affected: Vec<&Sample> =
        samples.accepted.iter().filter(|sample| !lost_parts(sample).is_empty()).collect();
    if affected.is_empty() {
        return Ok(samples.without_loss(|role| role == Role::System));
    }
    let (title, detail) = if affected.len() == samples.accepted.len() {
        (
            "The model never sees your system prompt",
            "The server accepted a system message, but the prompt it builds does not contain it.",
        )
    } else if affected.iter().all(|sample| sample.ends_with_tool_result()) {
        (
            "The model loses your system prompt after a tool call",
            "Right after a tool has answered, the prompt that the server builds no longer contains the system message. \
             While the model works through a task with tools, it does not see the instructions of your app. They are \
             back with your next message.",
        )
    } else {
        (
            "The model sometimes loses your system prompt",
            "At some points of a normal conversation, the prompt that the server builds does not contain the system \
             message.",
        )
    };
    let moved = move_system_message(probes, &affected, |part| part.role == Role::System)?;
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title,
        detail: detail.to_owned(),
        evidence: vec![
            ("requests_sent", samples.accepted.len().into()),
            ("requests_without_system_prompt", affected.len().into()),
        ],
        fix: moved.unwrap_or_else(|| probes.engine.fix(&Remedy::CorrectTemplate)),
    }))
}

fn lost_parts(sample: &Sample) -> Vec<usize> {
    lost(&sample.account, |part| part.role == Role::System)
}

/// The advice to send the system message as a part of the first user message, if that brings back the wanted parts in
/// every one of these requests.
pub(super) fn move_system_message(
    probes: &Probes,
    samples: &[&Sample],
    wanted: impl Fn(&Part) -> bool,
) -> Result<Option<Fix>, Failure> {
    for Sample { chat, account } in samples {
        let parts = lost(account, &wanted);
        if !helps(chat, account, &parts, into_first_user_message, &|chat| probes.engine.render(chat))? {
            return Ok(None);
        }
    }
    Ok(Some(Fix::tried_in_request(
        "In the app, move the text of the system message to the start of the first user message.",
        "If you cannot change the app, use another model.",
    )))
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

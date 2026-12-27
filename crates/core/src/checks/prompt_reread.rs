use serde_json::json;

use super::probes::{Probes, user};
use super::prompt_unstable::CLOCK_TICK;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{Chat, Remedy};
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "prompt-reread",
        kind: CheckKind::Deep,
        summary: "A follow-up message makes the server read the whole conversation again",
    },
    cause: Some("prompt-unstable"),
    run,
};

const REPLY_TOKENS: u32 = 2;
const SENTENCE: &str = "The quick brown fox jumps over the lazy dog near the quiet river.";
const SENTENCES: usize = 18;

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let engine = probes.engine;
    if let Some(reason) = engine.cannot_render() {
        return Ok(Outcome::Skipped(reason));
    }
    // The checks must not slow down, or push out of the cache, a conversation that is in progress.
    if engine.is_busy()? {
        return Ok(Outcome::Skipped("server busy"));
    }
    let mut chat = Chat { messages: vec![user(&long_message())], ..Chat::default() };
    let first = engine.generate(&chat, REPLY_TOKENS)?;
    let Ok(first) = first else { return Ok(Outcome::Skipped("the server refused a plain message")) };
    probes.transport.pause(CLOCK_TICK)?;
    chat.messages.push(json!({"role": "assistant", "content": "Understood."}));
    chat.messages.push(user("Please go on."));
    let Ok(second) = engine.generate(&chat, REPLY_TOKENS)? else {
        return Ok(Outcome::Skipped("the server refused a follow-up message"));
    };
    let first_turn = first.reused.saturating_add(first.read);
    if second.reused.saturating_mul(2) >= first_turn {
        return Ok(Outcome::Passed);
    }
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "The server reads the conversation again on every turn",
        detail: format!(
            "The first message took {first_turn} tokens. The follow-up reused only {} of them, so replies start later \
             as the conversation grows.",
            second.reused
        ),
        evidence: vec![
            ("first_turn_tokens", first_turn.into()),
            ("reused_tokens", second.reused.into()),
            ("read_tokens", second.read.into()),
        ],
        fix: engine.fix(&Remedy::EnablePromptCache),
    }))
}

fn long_message() -> String {
    [SENTENCE; SENTENCES].join(" ")
}

#[cfg(test)]
mod tests {
    use super::long_message;

    #[test]
    fn message_is_long_enough_to_measure() {
        assert!((230..=250).contains(&long_message().split(' ').count()));
    }
}

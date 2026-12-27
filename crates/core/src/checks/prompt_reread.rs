use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::Remedy;
use crate::http::Failure;
use crate::report::{ErrorCode, Level};

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "prompt-reread",
        kind: CheckKind::Deep,
        summary: "A follow-up message makes the server read the whole conversation again",
    },
    causes: &["prompt-unstable", "model-reload"],
    is_slow: false,
    run,
};

/// About half of a follow-up. A clock in the prompt changes the reused part by a few tokens at most.
const GROWTH: u64 = 50;

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let (first, second) = match probes.two_turns()? {
        Ok(turns) => turns,
        Err(reason) => return Ok(Outcome::Skipped(reason)),
    };
    let (Some(first), Some(second)) = (first.prompt, second.prompt) else {
        return Ok(Outcome::Skipped("the server does not report how it reads the prompt"));
    };
    let first_turn = first.reused.saturating_add(first.read);
    if second.reused.saturating_mul(2) >= first_turn {
        return Ok(Outcome::Passed);
    }
    // Some model types can go back only to certain points, and need another turn until there is a useful one. Some
    // templates add long instructions after the last message, which cannot be reused. In both cases the reused part
    // grows with the conversation.
    let third = match probes.third_turn() {
        Ok(Ok(turn)) => turn,
        Ok(Err(reason)) => return Ok(Outcome::Skipped(reason)),
        Err(failure) if failure.code == ErrorCode::Timeout => {
            return Ok(Outcome::Skipped("the server was too slow to confirm a fault in time"));
        }
        Err(failure) => return Err(failure),
    };
    if third.prompt.is_none_or(|prompt| prompt.reused >= second.reused.saturating_add(GROWTH)) {
        return Ok(Outcome::Passed);
    }
    Ok(Outcome::Found(Fault {
        level: Level::Likely,
        title: "The server reads the conversation again on every turn",
        detail: format!(
            "The first message took {first_turn} tokens. The first follow-up reused only {} of them, and the next one was \
             no better. Replies start later as the conversation grows.",
            second.reused
        ),
        evidence: vec![
            ("first_turn_tokens", first_turn.into()),
            ("reused_tokens", second.reused.into()),
            ("read_tokens", second.read.into()),
        ],
        fix: probes.engine.fix(&Remedy::EnablePromptCache),
    }))
}

use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::Remedy;
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "prompt-reread",
        kind: CheckKind::Deep,
        summary: "A follow-up message makes the server read the whole conversation again",
    },
    causes: &["prompt-unstable", "model-reload"],
    run,
};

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
        fix: probes.engine.fix(&Remedy::EnablePromptCache),
    }))
}

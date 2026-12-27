use super::probes::{CLOCK_TICK, Probes, question};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{Chat, Remedy};
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "prompt-unstable",
        kind: CheckKind::Deep,
        summary: "The same conversation gives a different prompt a second later",
    },
    causes: &[],
    is_slow: false,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let chat = Chat { messages: vec![question()], ..Chat::default() };
    if let Some(reason) = probes.engine.cannot_render(&chat) {
        return Ok(Outcome::Skipped(reason));
    }
    let first = probes.engine.render(&chat)?;
    probes.transport.pause(CLOCK_TICK)?;
    let (Ok(first), Ok(second)) = (first, probes.engine.render(&chat)?) else {
        return Ok(Outcome::Skipped("the server refused a plain message"));
    };
    if first == second {
        return Ok(Outcome::Passed);
    }
    let same = first.chars().zip(second.chars()).take_while(|(a, b)| a == b).count();
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "The same conversation gives a different prompt each time",
        detail: "The chat template adds something that changes, such as the time of day. The server can only reuse the \
                 part of the conversation before the first change."
            .to_owned(),
        evidence: vec![
            ("characters", first.chars().count().into()),
            ("characters_before_first_change", same.into()),
        ],
        fix: probes.engine.fix(&Remedy::CorrectTemplate),
    }))
}

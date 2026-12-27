use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::Remedy;
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "tool-history-rejected",
        kind: CheckKind::Quick,
        summary: "A finished tool call in the conversation causes an error",
    },
    causes: &[],
    is_slow: false,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    if let Some(reason) = probes.tools_unusable()? {
        return Ok(Outcome::Skipped(reason));
    }
    let Err(refusal) = probes.tool_history()? else { return Ok(Outcome::Passed) };
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "A finished tool call breaks the conversation",
        detail:
            "The server returns an error as soon as the conversation contains a tool call and its result."
                .to_owned(),
        evidence: vec![
            ("status", u64::from(refusal.status).into()),
            ("server_error", refusal.message.as_str().into()),
        ],
        fix: probes.engine.fix(&Remedy::UseToolTemplate),
    }))
}

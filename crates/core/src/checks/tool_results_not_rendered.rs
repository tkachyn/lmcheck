use super::probes::{Probes, RESULT_MARKER};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::Remedy;
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "tool-results-not-rendered",
        kind: CheckKind::Quick,
        summary: "The result of a tool call is missing from the prompt",
    },
    causes: &[],
    is_slow: false,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    if let Some(reason) = probes.tools_unusable()? {
        return Ok(Outcome::Skipped(reason));
    }
    let Ok(prompt) = probes.tool_history()? else {
        return Ok(Outcome::Skipped("tool history rejected"));
    };
    if prompt.contains(RESULT_MARKER) {
        return Ok(Outcome::Passed);
    }
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "The model never sees the results of its tools",
        detail: "The server accepted a tool result, but the prompt it builds does not contain it.".to_owned(),
        evidence: vec![("results_sent", 1_u64.into()), ("results_in_prompt", 0_u64.into())],
        fix: probes.engine.fix(&Remedy::UseToolTemplate),
    }))
}

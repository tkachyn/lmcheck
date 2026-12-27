use super::probes::{Probes, RESULT_MARKER};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::account::{Role, lost};
use crate::engine::Remedy;
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "messages-not-rendered",
        kind: CheckKind::Quick,
        summary: "Messages or tool calls of the conversation are missing from the prompt",
    },
    causes: &[],
    is_slow: false,
    run,
};

/// What the assistant wrote next to a tool call is not here: many models are trained without it.
const KINDS: [(Role, &str); 4] = [
    (Role::User, "what the user wrote"),
    (Role::Assistant, "earlier answers of the assistant"),
    (Role::ToolArguments, "the arguments of earlier tool calls"),
    (Role::ToolResult, "the results of tools"),
];

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let samples = probes.samples()?;
    // Results that never arrive are found by another check.
    let has_results = probes.tools_unusable()?.is_none()
        && probes.tool_history()?.as_ref().is_ok_and(|prompt| prompt.contains(RESULT_MARKER));
    let is_wanted =
        |role: Role| KINDS.iter().any(|(kind, _)| *kind == role) && (role != Role::ToolResult || has_results);
    let is_lost = |kind: Role| {
        is_wanted(kind)
            && samples
                .accepted
                .iter()
                .any(|sample| !lost(&sample.account, |part| part.role == kind).is_empty())
    };
    let missing: Vec<_> = KINDS.iter().filter(|(role, _)| is_lost(*role)).map(|(_, name)| *name).collect();
    if missing.is_empty() {
        return Ok(samples.without_loss(is_wanted));
    }
    let names = missing.join(", ");
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "The model does not see parts of the conversation",
        detail: format!("The server accepted the conversation, but the prompt it builds leaves out {names}."),
        evidence: vec![("missing", names.as_str().into())],
        fix: probes.engine.fix(&Remedy::CorrectTemplate),
    }))
}

use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{RefusalReason, Remedy};
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "tools-disabled",
        kind: CheckKind::Quick,
        summary: "The server rejects tools because chat templates are switched off",
    },
    causes: &[],
    is_slow: false,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    if let Some(reason) = probes.cannot_send_tools() {
        return Ok(Outcome::Skipped(reason));
    }
    Ok(match probes.marker_tool()? {
        Err(refusal) if refusal.reason == RefusalReason::TemplatesDisabled => Outcome::Found(Fault {
            level: Level::Proven,
            title: "The server cannot accept tools",
            detail:
                "Chat templates are switched off, so the server refuses every request that contains tools."
                    .to_owned(),
            evidence: vec![("status", u64::from(refusal.status).into())],
            fix: probes.engine.fix(&Remedy::EnableTemplates),
        }),
        _ => Outcome::Passed,
    })
}

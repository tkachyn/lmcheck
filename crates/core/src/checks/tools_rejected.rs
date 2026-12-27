use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{RefusalReason, Remedy};
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "tools-rejected",
        kind: CheckKind::Quick,
        summary: "The server returns an error when tools are sent",
    },
    causes: &[],
    is_slow: false,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    if let Some(reason) = probes.cannot_send_tools() {
        return Ok(Outcome::Skipped(reason));
    }
    if let Err(refusal) = probes.marker_tool()? {
        if refusal.reason == RefusalReason::TemplatesDisabled {
            return Ok(Outcome::Skipped("tools disabled"));
        }
        if refusal.reason == RefusalReason::ToolsUnsupported {
            return Ok(Outcome::Found(Fault {
                level: Level::Proven,
                title: "The model does not support tools",
                detail: "The server refuses every request that contains tools, because the template of this model has \
                         no place for them."
                    .to_owned(),
                evidence: vec![("status", u64::from(refusal.status).into())],
                fix: probes.engine.fix(&Remedy::UseToolTemplate),
            }));
        }
        let (title, detail) = if probes.accepts_plain_question()? {
            ("The server rejects tools", "The server returns an error for a request with one simple tool.")
        } else {
            (
                "The server rejects every request",
                "The server returns an error for a simple question, even without tools.",
            )
        };
        return Ok(Outcome::Found(Fault {
            level: Level::Proven,
            title,
            detail: detail.to_owned(),
            evidence: vec![
                ("status", u64::from(refusal.status).into()),
                ("server_error", refusal.message.as_str().into()),
            ],
            fix: probes.engine.fix(&Remedy::ReadServerError),
        }));
    }
    let Some(Err(refusal)) = probes.app_tools()? else { return Ok(Outcome::Passed) };
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "The server rejects your tools",
        detail: "The server accepts a simple tool, but returns an error for the tools of this app."
            .to_owned(),
        // The message is left out because it can quote the app's tool definitions.
        evidence: vec![
            ("status", u64::from(refusal.status).into()),
            ("tools_sent", probes.options.tools.len().into()),
        ],
        fix: probes.engine.fix(&Remedy::CorrectToolDefinitions),
    }))
}

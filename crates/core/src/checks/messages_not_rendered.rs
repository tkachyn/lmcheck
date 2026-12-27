use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::account::{Role, lost};
use crate::engine::Remedy;
use crate::http::Failure;
use crate::report::{Fix, FixKind, Level};

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "messages-not-rendered",
        kind: CheckKind::Quick,
        summary: "Messages of the conversation are missing from the prompt",
    },
    causes: &["tool-results-not-rendered"],
    is_slow: false,
    run,
};

const KINDS: [(Role, &str); 4] = [
    (Role::User, "what the user wrote"),
    (Role::ToolResult, "the result of a tool"),
    (Role::ToolArguments, "the arguments of an earlier tool call"),
    (Role::Assistant, "what the assistant wrote next to a tool call"),
];

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let samples = match probes.samples()? {
        Ok(samples) => samples,
        Err(reason) => return Ok(Outcome::Skipped(reason)),
    };
    let is_lost =
        |kind: Role| samples.iter().any(|sample| !lost(&sample.account, |role| role == kind).is_empty());
    let missing: Vec<_> = KINDS.iter().filter(|(role, _)| is_lost(*role)).collect();
    if missing.is_empty() {
        return Ok(Outcome::Passed);
    }
    let names = missing.iter().map(|(_, name)| *name).collect::<Vec<_>>().join(", ");
    // Some models are trained without the text next to a tool call, so its loss can be deliberate.
    let is_minor = missing.iter().all(|(role, _)| *role == Role::Assistant);
    Ok(Outcome::Found(Fault {
        level: if is_minor { Level::Different } else { Level::Proven },
        title: if is_minor {
            "The model does not see what it said before a tool call"
        } else {
            "The model does not see parts of the conversation"
        },
        detail: format!(
            "The server accepted the conversation, but the prompt it builds leaves out {names}.{}",
            if is_minor { " Some models are trained this way." } else { "" }
        ),
        evidence: vec![("missing", names.as_str().into())],
        fix: if is_minor {
            Fix {
                kind: FixKind::Template,
                summary: "Nothing has to be done if this is the model's own template. Otherwise use the one published \
                          with the original model."
                    .to_owned(),
                command: None,
                needs_restart: false,
                tried: false,
            }
        } else {
            probes.engine.fix(&Remedy::CorrectTemplate)
        },
    }))
}

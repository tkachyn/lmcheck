//! The checks and the order they run in.

mod context_split;
mod context_too_small;
mod cpu_offload;
mod forgets_long_text;
mod messages_not_rendered;
mod model_reload;
mod no_generation_prompt;
mod probes;
mod prompt_reread;
mod prompt_unstable;
mod second_system_message;
mod system_prompt_not_rendered;
mod template_marks_in_reply;
mod tool_call_as_text;
mod tool_details_not_rendered;
mod tool_history_rejected;
mod tool_results_not_rendered;
mod tools_disabled;
mod tools_not_rendered;
mod tools_rejected;

use serde::Serialize;

use probes::Probes;
pub(crate) use system_prompt_not_rendered::into_first_user_message;
pub(crate) use tool_call_as_text::{calls_in, contains_call, names_in_calls};

use crate::engine::Engine;
use crate::http::{Failure, Transport};
use crate::options::Options;
use crate::report::{ContextInfo, ErrorCode, Evidence, Finding, Fix, Level, Report, Skipped};

/// What a check looks for. The id is permanent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CheckInfo {
    pub id: &'static str,
    pub kind: CheckKind,
    /// The fault in one line.
    pub summary: &'static str,
}

/// How much a check asks of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckKind {
    /// Never generates text.
    Quick,
    /// Uses the model, or takes noticeable time. Runs only on request.
    Deep,
}

struct Check {
    info: CheckInfo,
    /// Checks whose fault also causes this one. When both are found, only the cause is reported.
    causes: &'static [&'static str],
    /// Lets the model write a whole answer. Such checks run last, so that a slow model costs only their results.
    is_slow: bool,
    run: fn(&Probes) -> Result<Outcome, Failure>,
}

enum Outcome {
    Passed,
    Skipped(&'static str),
    Found(Fault),
}

/// A finding before it is given the id of its check.
struct Fault {
    level: Level,
    title: &'static str,
    detail: String,
    evidence: Vec<(&'static str, Evidence)>,
    fix: Fix,
}

/// Every check, most important fault first. A cause comes before its consequences.
const CHECKS: [&Check; 19] = [
    &tools_disabled::CHECK,
    &tools_rejected::CHECK,
    &tools_not_rendered::CHECK,
    &tool_history_rejected::CHECK,
    &tool_results_not_rendered::CHECK,
    &system_prompt_not_rendered::CHECK,
    &messages_not_rendered::CHECK,
    &tool_details_not_rendered::CHECK,
    &second_system_message::CHECK,
    &tool_call_as_text::CHECK,
    &no_generation_prompt::CHECK,
    &template_marks_in_reply::CHECK,
    &forgets_long_text::CHECK,
    &context_split::CHECK,
    &context_too_small::CHECK,
    &cpu_offload::CHECK,
    &model_reload::CHECK,
    &prompt_unstable::CHECK,
    &prompt_reread::CHECK,
];

/// Every known check, in the order they run.
pub fn list_checks() -> impl Iterator<Item = CheckInfo> {
    CHECKS.iter().map(|check| check.info)
}

/// Runs the checks one after the other. A failure ends the run, and what was found until then is kept.
pub(crate) fn run_all(engine: &dyn Engine, transport: &dyn Transport, options: &Options) -> Report {
    let mut report = Report::new(Some(engine.info()), engine.model());
    report.context = engine.context().ok().map(|context| ContextInfo {
        per_conversation: context.per_slot,
        supported_by_model: context.trained,
    });
    let probes = Probes::new(engine, transport, options);
    let (slow, fast): (Vec<&Check>, Vec<&Check>) = CHECKS.into_iter().partition(|check| check.is_slow);
    for check in fast.into_iter().chain(slow) {
        let outcome = if report.error.is_some() {
            Outcome::Skipped("the run ended early")
        } else if check.info.kind == CheckKind::Deep && !options.deep {
            Outcome::Skipped("needs --deep")
        } else {
            match (check.run)(&probes) {
                Ok(outcome) => outcome,
                // The checks before this one are complete, so the report still is.
                Err(failure) if check.is_slow && failure.code == ErrorCode::Timeout => {
                    Outcome::Skipped("the model did not answer in time")
                }
                Err(failure) => {
                    report.error = Some((&failure).into());
                    Outcome::Skipped("the run ended early")
                }
            }
        };
        record(&mut report, check, outcome);
    }
    let position = |id: &str| CHECKS.iter().position(|check| check.info.id == id);
    report.findings.sort_by_key(|finding| position(&finding.id));
    report.passed.sort_by_key(|id| position(id));
    report.skipped.sort_by_key(|skipped| position(&skipped.id));
    report
}

fn record(report: &mut Report, check: &Check, outcome: Outcome) {
    let id = check.info.id.to_owned();
    match outcome {
        Outcome::Passed => report.passed.push(id),
        Outcome::Skipped(reason) => report.skipped.push(Skipped { id, reason: reason.to_owned() }),
        Outcome::Found(fault) => {
            let cause =
                report.findings.iter_mut().find(|finding| check.causes.contains(&finding.id.as_str()));
            if let Some(cause) = cause {
                cause.related.push(id.clone());
                let reason = format!("a consequence of {}", cause.id);
                report.skipped.push(Skipped { id, reason });
            } else {
                report.findings.push(fault.into_finding(id));
            }
        }
    }
}

impl Fault {
    fn into_finding(self, id: String) -> Finding {
        Finding {
            id,
            level: self.level,
            title: self.title.to_owned(),
            detail: self.detail,
            evidence: self.evidence.into_iter().map(|(name, value)| (name.to_owned(), value)).collect(),
            fix: self.fix,
            related: Vec::new(),
        }
    }
}

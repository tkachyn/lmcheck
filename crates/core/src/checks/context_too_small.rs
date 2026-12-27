use super::context_split::is_split_too_small;
use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{Overflow, Remedy};
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "context-too-small",
        kind: CheckKind::Quick,
        summary: "The context is smaller than the app needs",
    },
    causes: &[],
    is_slow: false,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let Some(needed) = probes.options.min_context else {
        return Ok(Outcome::Skipped("needs --min-context"));
    };
    let context = match probes.engine.context() {
        Ok(context) => context,
        Err(reason) => return Ok(Outcome::Skipped(reason)),
    };
    if is_split_too_small(&context, needed) {
        return Ok(Outcome::Skipped("reported as context-split"));
    }
    if context.per_slot >= needed {
        return Ok(Outcome::Passed);
    }
    let mut evidence = vec![("context", context.per_slot.into()), ("context_needed", needed.into())];
    if let Some(trained) = context.trained {
        evidence.push(("context_supported_by_model", trained.into()));
    }
    let consequence = match context.overflow {
        Overflow::Refuses => "Longer requests are refused.",
        Overflow::DropsOldest => "Longer conversations lose their oldest messages without an error.",
    };
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "The context is too small for this app",
        detail: format!(
            "Each conversation gets {} tokens, and the app needs {needed}. {consequence}",
            context.per_slot
        ),
        evidence,
        fix: probes.engine.fix(&Remedy::RaiseContext { needed, context }),
    }))
}

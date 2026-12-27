use super::context_split::is_split_too_small;
use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::Remedy;
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "context-too-small",
        kind: CheckKind::Quick,
        summary: "The context is smaller than the app needs",
    },
    cause: None,
    run,
};

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let Some(needed) = probes.options.min_context else {
        return Ok(Outcome::Skipped("needs --min-context"));
    };
    let Some(context) = probes.engine.context() else {
        return Ok(Outcome::Skipped("the server does not report its context"));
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
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "The context is too small for this app",
        detail: format!(
            "Each conversation gets {} tokens, and the app needs {needed}. Longer requests are refused.",
            context.per_slot
        ),
        evidence,
        fix: probes.engine.fix(&Remedy::RaiseContext { needed, context }),
    }))
}

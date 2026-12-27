use super::probes::Probes;
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{Context, Remedy};
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "context-split",
        kind: CheckKind::Quick,
        summary: "The context would be large enough if it were not divided between slots",
    },
    causes: &[],
    run,
};

/// Whether the context is too small only because it is divided.
pub(super) fn is_split_too_small(context: &Context, needed: u64) -> bool {
    context.per_slot < needed && context.per_slot.saturating_mul(context.slots) >= needed
}

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let Some(needed) = probes.options.min_context else {
        return Ok(Outcome::Skipped("needs --min-context"));
    };
    let context = match probes.engine.context() {
        Ok(context) => context,
        Err(reason) => return Ok(Outcome::Skipped(reason)),
    };
    if !is_split_too_small(&context, needed) {
        return Ok(Outcome::Passed);
    }
    let Context { per_slot, slots, split_is_certain, .. } = context;
    let (level, title, detail) = if split_is_certain {
        (
            Level::Proven,
            "Each conversation gets only part of the context",
            format!(
                "The server divides its context between {slots} slots. Each conversation gets {per_slot} tokens, and \
                 the app needs {needed}."
            ),
        )
    } else {
        (
            Level::Likely,
            "Each conversation gets too little context",
            format!(
                "Each conversation gets {per_slot} tokens, and the app needs {needed}. The server has {slots} slots. \
                 Either it divides its context between them, or its whole context is too small."
            ),
        )
    };
    Ok(Outcome::Found(Fault {
        level,
        title,
        detail,
        evidence: vec![
            ("context_per_slot", per_slot.into()),
            ("slots", slots.into()),
            ("context_needed", needed.into()),
        ],
        fix: probes.engine.fix(&Remedy::RemoveSplit { needed }),
    }))
}

#[cfg(test)]
mod tests {
    use super::{Context, is_split_too_small};
    use crate::engine::Overflow;

    #[test]
    fn needs_a_total_that_would_be_enough() {
        let context = Context {
            per_slot: 2048,
            slots: 4,
            split_is_certain: false,
            trained: None,
            overflow: Overflow::Refuses,
        };
        assert!(!is_split_too_small(&context, 2048));
        assert!(is_split_too_small(&context, 2049));
        assert!(is_split_too_small(&context, 8192));
        assert!(!is_split_too_small(&context, 8193));
        assert!(!is_split_too_small(&Context { slots: 1, ..context }, 4096));
    }
}

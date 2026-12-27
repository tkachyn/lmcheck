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
    is_slow: false,
    run,
};

/// Whether the context would be enough if one conversation could have all of it.
pub(super) fn is_split_too_small(context: &Context, needed: u64) -> bool {
    let is_supported = context.trained.is_none_or(|trained| trained >= needed);
    is_supported && context.per_slot < needed && context.per_slot.saturating_mul(context.slots) >= needed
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
    let Context { per_slot, slots, .. } = context;
    Ok(Outcome::Found(Fault {
        // Slots that share one context look exactly like slots that divide it.
        level: Level::Likely,
        title: "Each conversation gets too little context",
        detail: format!(
            "Each conversation gets {per_slot} tokens, and the app needs {needed}. The server has {slots} slots. Either \
             it divides its context between them, or its whole context is too small."
        ),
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
        let context = Context { per_slot: 2048, slots: 4, trained: None, overflow: Overflow::Refuses };
        assert!(!is_split_too_small(&context, 2048));
        assert!(is_split_too_small(&context, 2049));
        assert!(is_split_too_small(&context, 8192));
        assert!(!is_split_too_small(&context, 8193));
        assert!(!is_split_too_small(&Context { slots: 1, ..context }, 4096));
        assert!(!is_split_too_small(&Context { trained: Some(4096), ..context }, 8192));
    }
}

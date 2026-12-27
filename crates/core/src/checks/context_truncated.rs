use serde_json::json;

use super::probes::{Probes, user};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{Chat, Overflow, Remedy};
use crate::http::Failure;
use crate::report::Level;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "context-truncated",
        kind: CheckKind::Deep,
        summary: "The server leaves out the oldest messages of a long conversation without an error",
    },
    causes: &["context-split", "context-too-small"],
    run,
};

const OLDEST: &str = "zq7_oldest";
const NEWEST: &str = "zq7_newest";

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    let Some(needed) = probes.options.min_context else {
        return Ok(Outcome::Skipped("needs --min-context"));
    };
    let context = match probes.engine.context() {
        Ok(context) => context,
        Err(reason) => return Ok(Outcome::Skipped(reason)),
    };
    if context.per_slot >= needed || context.overflow == Overflow::Refuses {
        return Ok(Outcome::Passed);
    }
    let messages = vec![
        user(&filler(OLDEST, context.per_slot)),
        json!({"role": "assistant", "content": "Understood."}),
        user(&filler(NEWEST, context.per_slot)),
    ];
    let chat = Chat { messages, ..Chat::default() };
    if let Some(reason) = probes.engine.cannot_render(&chat) {
        return Ok(Outcome::Skipped(reason));
    }
    let Ok(prompt) = probes.engine.render(&chat)? else { return Ok(Outcome::Passed) };
    if prompt.contains(OLDEST) || !prompt.contains(NEWEST) {
        return Ok(Outcome::Passed);
    }
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "Long conversations lose their oldest messages",
        detail: format!(
            "When a conversation is longer than {} tokens, the server leaves out the oldest messages and answers as if \
             nothing had happened.",
            context.per_slot
        ),
        evidence: vec![("context", context.per_slot.into()), ("context_needed", needed.into())],
        fix: probes.engine.fix(&Remedy::RaiseContext { needed, context }),
    }))
}

/// A message that takes more than half of the context, but fits in it alone.
fn filler(marker: &str, context: u64) -> String {
    // Common English words are one token each in every usual vocabulary.
    let words = usize::try_from(context / 100 * 60).unwrap_or(usize::MAX).min(1_000_000);
    format!("{marker}{}", " time".repeat(words))
}

#[cfg(test)]
mod tests {
    use super::filler;

    #[test]
    fn filler_grows_with_the_context() {
        assert_eq!(filler("a", 4096).split(' ').count(), 2401);
        assert_eq!(filler("a", 0), "a");
    }
}

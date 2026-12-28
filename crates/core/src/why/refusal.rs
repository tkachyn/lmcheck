//! Requests that the server does not accept.

use super::parts::{self, Unit};
use super::search::minimise;
use super::{Cause, CauseKind, Explanation};
use crate::engine::{Chat, Engine, Remedy};
use crate::http::Failure;
use crate::session::ModelAnswer;
use crate::text::clean;

/// Building a prompt is quick, so this can look at every single tool.
const MAX_TESTS: usize = 200;

/// Explains a refusal that is about the length of the conversation. Returns whether it is.
pub(crate) fn explain_length(engine: &dyn Engine, refused: &ModelAnswer, result: &mut Explanation) -> bool {
    let words = refused.refusal.as_deref().unwrap_or_default();
    let mut numbers = words
        .trim_end()
        .lines()
        .next_back()
        .unwrap_or(words)
        .split(|letter: char| !letter.is_ascii_digit())
        .filter_map(|word| word.parse::<u64>().ok());
    let (true, Some(needed), Ok(context)) = (words.contains("context"), numbers.next(), engine.context())
    else {
        return false;
    };
    if needed <= context.per_slot {
        return false;
    }
    result.quote = None;
    result.cause = Some(Cause {
        kind: CauseKind::ContextFull,
        summary: format!(
            "The conversation has {needed} tokens, but each conversation gets only {}.",
            context.per_slot
        ),
    });
    // Room for the answer and the next few turns.
    let needed = (needed + needed / 4).next_multiple_of(1024);
    result.fix = Some(engine.fix(&Remedy::RaiseContext { needed, context }));
    true
}

/// Finds the part of a request that the server does not accept. This needs no answers of the model.
pub(crate) fn explain_refusal(
    engine: &dyn Engine,
    chat: &Chat,
    recorded: &ModelAnswer,
    result: &mut Explanation,
) -> Result<(), Failure> {
    let words = recorded.refusal.as_deref().unwrap_or_default();
    let last = words.trim_end().lines().next_back().unwrap_or(words);
    // The server can repeat a part of the conversation in its words, so they are only for the person who asked.
    result.quote = (!last.trim().is_empty()).then(|| clean(last, 200));
    let said = "The server does not accept the request.".to_owned();
    let refused = |summary: String| Some(Cause { kind: CauseKind::Refused, summary });
    if engine.cannot_render(chat).is_some() || engine.render(chat)?.is_ok() {
        // The prompt can be built, so it is about its length or about something that happens later.
        if explain_length(engine, recorded, result) {
            return Ok(());
        }
        result.cause = refused(said);
        result.fix = Some(engine.fix(&Remedy::ReadServerError));
        return Ok(());
    }
    let accepts = |units: &[Unit]| Ok(engine.render(&parts::without(chat, units))?.is_ok());
    let all: Vec<_> = (0..chat.tools.len()).map(Unit::Tool).collect();
    if !all.is_empty() && accepts(&all)? {
        let found = minimise(all, MAX_TESTS, accepts)?;
        let names = parts::names(chat, &found);
        result.cause = refused(format!("The server accepts the request without {names}."));
        result.fix = Some(engine.fix(&Remedy::CorrectToolDefinitions));
        return Ok(());
    }
    result.cause = refused(said);
    result.fix = Some(engine.fix(&Remedy::CorrectTemplate));
    Ok(())
}

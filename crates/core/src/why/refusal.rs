//! Requests that the server does not accept.

use serde_json::{Value, json};

use super::investigation::advice;
use super::normal;
use super::parts::{self, Unit};
use super::search::minimise;
use super::standard::explain_form;
use super::{Cause, CauseKind, Explanation};
use crate::engine::{Chat, Context, Engine, Overflow, Remedy};
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::{ModelAnswer, is_rules, role};
use crate::text::clean;

/// Building a prompt is quick, so this can look at every single tool.
const MAX_TESTS: usize = 200;
/// Sending a request takes longer, because the model has to read it.
const MAX_SENT: usize = 40;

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
    let summary = format!(
        "The conversation has {needed} tokens, but each conversation gets only {}.",
        context.per_slot
    );
    result.cause = Some(Cause::new(CauseKind::ContextFull, summary));
    // Room for the answer and the next few turns.
    let needed = (needed + needed / 4).next_multiple_of(1024);
    result.fix = Some(engine.fix(&Remedy::RaiseContext { needed, context }));
    true
}

/// What is wrong with the place of a message, where servers and templates differ in what they take.
fn oddity(chat: &Chat, index: usize) -> Option<(&'static str, &'static str)> {
    const PAIRS: &str = "Send every result of a tool directly after the message with its call, and leave out both or \
                         neither when the app shortens a conversation.";
    let message = chat.messages.get(index)?;
    let before = index.checked_sub(1).and_then(|index| chat.messages.get(index));
    let calls_of =
        |message: &Value| message.get("tool_calls").and_then(Value::as_array).cloned().unwrap_or_default();
    match role(message) {
        "tool" => {
            let id = message.get("tool_call_id").and_then(Value::as_str);
            let mut earlier = chat.messages.iter().take(index).flat_map(calls_of);
            let has_call = earlier.any(|call| id.is_none() || call.get("id").and_then(Value::as_str) == id);
            if !has_call {
                return Some(("It is the result of a call that is nowhere in the request.", PAIRS));
            }
            let is_late = before.is_some_and(|before| role(before) != "tool" && calls_of(before).is_empty());
            is_late.then_some(("It is the result of a call, but does not come directly after it.", PAIRS))
        }
        "assistant" => {
            let calls = calls_of(message);
            let is_broken = |call: &Value| {
                let arguments = call.pointer("/function/arguments").and_then(Value::as_str);
                arguments.is_some_and(|text| serde_json::from_str::<Value>(text).is_err())
            };
            if calls.iter().any(is_broken) {
                return Some((
                    "The arguments of its call are no valid JSON.",
                    "Send the arguments of earlier calls as the model wrote them. If the model wrote broken ones, let the \
                     app put valid JSON in their place, such as {}.",
                ));
            }
            let has_result = chat.messages.get(index + 1).is_some_and(|next| role(next) == "tool");
            if !calls.is_empty() && !has_result {
                return Some(("It has a call of a tool, and no result comes after it.", PAIRS));
            }
            before.is_none_or(is_rules).then_some((
                "It is an answer of the model before anybody has asked something.",
                "Let the conversation begin with a message of the user.",
            ))
        }
        "system" | "developer" if index > 0 => Some((
            "It is a system prompt that does not stand at the beginning.",
            "Put everything from the system prompts into one, at the beginning of the request.",
        )),
        same if before.is_some_and(|before| role(before) == same) => Some((
            "The message before it is from the same side.",
            "Join two messages from the same side into one.",
        )),
        _ => None,
    }
}

/// Finds the part of a request that the server does not accept. This needs no answers of the model. `accepts` sends a
/// request and tells whether the server takes it.
pub(crate) fn explain_refusal(
    engine: &dyn Engine,
    chat: &Chat,
    recorded: &ModelAnswer,
    accepts: &dyn Fn(&Chat) -> Result<bool, Failure>,
    result: &mut Explanation,
) -> Result<(), Failure> {
    let words = recorded.refusal.as_deref().unwrap_or_default();
    let last = words.trim_end().lines().next_back().unwrap_or(words);
    // The server can repeat a part of the conversation in its words, so they are only for the person who asked.
    result.quote = (!last.trim().is_empty()).then(|| clean(last, 200));
    let said = "The server does not accept the request.".to_owned();
    if engine.cannot_render(chat).is_none() && engine.render(chat)?.is_err() {
        let builds = |chat: &Chat| Ok(engine.render(chat)?.is_ok());
        if !blame_part(engine, chat, MAX_TESTS, &builds, result)? {
            result.cause = Some(Cause::new(CauseKind::Refused, said));
            result.fix = Some(engine.fix(&Remedy::CorrectTemplate));
        }
        return Ok(());
    }
    // The prompt can be built, so it is about its length or about something that happens later.
    if explain_length(engine, recorded, result) {
        return Ok(());
    }
    // The cause stays if the search takes too long.
    result.cause = Some(Cause::new(CauseKind::Refused, said));
    result.fix = Some(engine.fix(&Remedy::ReadServerError));
    // A server that refuses everything, or nothing any more, tells nothing about the parts.
    if accepts(chat)? {
        return Ok(());
    }
    let takes = |units: &[Unit]| accepts(&parts::without(chat, units));
    let settings = parts::settings(chat);
    if !settings.is_empty() && takes(&settings)? {
        let found = minimise(settings, MAX_SENT, takes)?;
        let names = parts::names(chat, &found);
        let text = format!(
            "Leave {names} out of the request, or look in the words of the server which values it takes."
        );
        result.cause = refused(format!("The server accepts the request without {names}."));
        result.fix = Some(advice(FixKind::Request, &text, true));
        return Ok(());
    }
    if explain_named_length(engine, words, result) {
        return Ok(());
    }
    blame_part(engine, chat, MAX_SENT, accepts, result).map(|_| ())
}

/// The same for a server that does not tell how large its context is, except in its refusal.
fn explain_named_length(engine: &dyn Engine, words: &str, result: &mut Explanation) -> bool {
    let Some((needed, limit)) = length_in_words(words) else { return false };
    let summary = format!(
        "The conversation is too long for the server: it has {needed} tokens, and {limit} is the limit."
    );
    result.quote = None;
    result.cause = Some(Cause::new(CauseKind::ContextFull, summary));
    let needed = (needed + needed / 4).next_multiple_of(1024);
    let context = Context { per_slot: limit, slots: 1, trained: None, overflow: Overflow::Refuses };
    result.fix = Some(engine.fix(&Remedy::RaiseContext { needed, context }));
    true
}

/// The length of the conversation and the limit of the server, if its refusal has both.
fn length_in_words(words: &str) -> Option<(u64, u64)> {
    const SIGNS: [&str; 6] = [
        "context length",
        "context size",
        "context window",
        "maximum sequence length",
        "max_model_len",
        "maximum input length",
    ];
    /// Smaller numbers are counts of something else.
    const LEAST: u64 = 256;
    let words = words.to_lowercase();
    if !SIGNS.iter().any(|sign| words.contains(sign)) {
        return None;
    }
    // "8,192" is one number.
    let words: String = words.chars().filter(|letter| *letter != ',').collect();
    let words: Vec<_> =
        words.split(|letter: char| !letter.is_ascii_alphanumeric() && letter != '_').collect();
    let words: Vec<_> = words.into_iter().filter(|word| !word.is_empty()).collect();
    let after = |index: usize, count: usize| words.get(index + 1..).unwrap_or_default().iter().take(count);
    let numbers =
        words.iter().enumerate().filter_map(|(index, word)| Some((index, word.parse::<u64>().ok()?)));
    let numbers = numbers.filter(|(index, number)| {
        // Others are codes, or parts of a name.
        let is_counted = after(*index, 2).any(|word| word.starts_with("token") || *word == "messages");
        *number >= LEAST && (is_counted || after(*index, 3).any(|word| *word == "messages"))
    });
    let numbers: Vec<_> = numbers.collect();
    let (one, other) = (numbers.first()?.1, numbers.get(1)?.1);
    let (needed, limit) = (one.max(other), one.min(other));
    // Some servers add the length that the answer may have, and then say how much of it are the messages.
    let said = numbers.iter().find(|(index, _)| after(*index, 3).any(|word| *word == "messages"));
    let needed = said.map_or(needed, |(_, number)| *number);
    (needed > limit).then_some((needed, limit))
}

fn refused(summary: String) -> Option<Cause> {
    Some(Cause::new(CauseKind::Refused, summary))
}

/// Looks for the tools or the messages without which the server accepts the request.
fn blame_part(
    engine: &dyn Engine,
    chat: &Chat,
    most: usize,
    accepts: &dyn Fn(&Chat) -> Result<bool, Failure>,
    result: &mut Explanation,
) -> Result<bool, Failure> {
    // Another form that says the same is the best answer, because nothing has to go.
    if let Some((what, text)) = explain_form(chat, most, accepts)? {
        result.cause = refused(format!("The server does not accept the form of the request: {what}."));
        result.fix = Some(advice(FixKind::Request, &text, true));
        return Ok(true);
    }
    let tools: Vec<_> = (0..chat.tools.len()).map(Unit::Tool).collect();
    let takes = |units: &[Unit]| accepts(&parts::without(chat, units));
    if !tools.is_empty() && takes(&tools)? {
        let found = minimise(tools, most, takes)?;
        let names = parts::names(chat, &found);
        result.cause = refused(format!("The server accepts the request without {names}."));
        result.fix = Some(engine.fix(&Remedy::CorrectToolDefinitions));
        return Ok(true);
    }
    // The place of a message can be the reason, so it has to go as a whole.
    let takes = |gone: &[usize]| {
        let messages = chat.messages.iter().enumerate().filter(|(index, _)| !gone.contains(index));
        accepts(&Chat { messages: messages.map(|(_, message)| message.clone()).collect(), ..chat.clone() })
    };
    let odd = (0..chat.messages.len()).filter(|index| oddity(chat, *index).is_some());
    for index in odd.take(most) {
        if takes(&[index])? {
            blame_messages(chat, &[index], result);
            return Ok(true);
        }
    }
    for repair in normal::needed(chat) {
        if accepts(&normal::repaired(chat, &[repair]))? {
            let summary = format!("The server does not accept the form of the request. {}", repair.summary);
            result.cause = refused(summary);
            result.fix = Some(advice(FixKind::Request, repair.advice, true));
            return Ok(true);
        }
    }
    // The last message stays, because a conversation without a question is another reason for a refusal.
    let messages: Vec<_> = (0..chat.messages.len().saturating_sub(1)).collect();
    if messages.is_empty() || !takes(&messages)? {
        // With a plain question in its place, only that message can be the reason.
        let mut other = chat.clone();
        let Some(last) = other.messages.last_mut() else { return Ok(false) };
        *last = json!({"role": "user", "content": "Hello"});
        if messages.is_empty() || !accepts(&other)? {
            return Ok(false);
        }
        let name = parts::name_of_message(chat, messages.len());
        let summary =
            format!("The server accepts the request with another last message, so the reason is in {name}.");
        let text = "The words of the server say what is wrong there. Let the app send it in the form that they ask for.";
        result.cause = refused(summary);
        result.fix = Some(advice(FixKind::Request, text, false));
        return Ok(true);
    }
    let found = minimise(messages, most, takes)?;
    blame_messages(chat, &found, result);
    Ok(true)
}

/// Says which messages the server does not accept, and what is wrong with their place if that is known.
fn blame_messages(chat: &Chat, found: &[usize], result: &mut Explanation) {
    let names = parts::names(chat, &found.iter().copied().map(Unit::Message).collect::<Vec<_>>());
    let odd = if let [index] = found { oddity(chat, *index) } else { None };
    let what = format!("The server accepts the request without {names}.");
    let (summary, fix) = match odd {
        Some((reason, text)) => (format!("{what} {reason}"), advice(FixKind::Request, text, false)),
        None => {
            let text = "The words of the server say what is wrong there. Let the app send it in the form that they ask for, or \
                        load a chat template that takes this one.";
            (what, advice(FixKind::Request, text, false))
        }
    };
    result.cause = refused(summary);
    result.fix = Some(fix);
}

#[cfg(test)]
mod tests {
    use super::length_in_words;

    #[test]
    fn reads_the_length_from_the_words_of_a_server() {
        let limit_first = "This model's maximum context length is 8,192 tokens. However, your request has 9100 input tokens.";
        assert_eq!(length_in_words(limit_first), Some((9100, 8192)));
        let need_first = "request (9100 tokens) exceeds the available context size (8192 tokens)";
        assert_eq!(length_in_words(need_first), Some((9100, 8192)));
        assert_eq!(length_in_words("Error 400: the tool in line 9100 of 9200 is unknown"), None);
        assert_eq!(length_in_words("The context length is 8192 tokens."), None);
        let with_code = format!("Error code: 400 - model qwen3-2507: {limit_first}");
        assert_eq!(length_in_words(&with_code), Some((9100, 8192)));
        let with_answer = |messages: u64| {
            format!(
                "This model's maximum context length is 8192 tokens. However, you requested {} tokens ({messages} in the \
                 messages, 4096 in the completion).",
                messages + 4096
            )
        };
        assert_eq!(length_in_words(&with_answer(9000)), Some((9000, 8192)));
        assert_eq!(length_in_words(&with_answer(5000)), None);
    }
}

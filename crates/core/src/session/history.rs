//! What an app did to a conversation while it went on. Apps shorten long conversations, and what they put in place of
//! the old messages is not always right.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::options::tool_name;

use super::{ModelAnswer, Turn, is_rules, role, text_of};

/// Requests that are looked at, from the newest. An older one says less about what the app has just changed.
const LOOKED_AT: usize = 8;
/// Letters at the start of two system prompts that show that they come from the same conversation.
const SAME_START: usize = 40;

/// Letters that a summary has at least.
const SUMMARY: usize = 100;

/// A conversation as it would be if the app had only added to it.
#[derive(Debug, PartialEq)]
pub(crate) struct Original {
    /// The request that still had the old messages, counted from 1.
    pub turn: usize,
    pub messages: Vec<Value>,
}

/// Puts back what the app changed or left out of the messages of an earlier request. Nothing if it only added to them.
pub(crate) fn original(earlier: &[Turn], turn: &Turn) -> Option<Original> {
    let new = turn.chat().messages;
    for (index, before) in earlier.iter().enumerate().rev().take(LOOKED_AT) {
        let old = before.chat().messages;
        if old.is_empty() || !is_same_conversation(before, &old, turn, &new) || starts_with(&new, &old) {
            continue;
        }
        let messages = join(with_answer(old, before), &new)?;
        return Some(Original { turn: index + 1, messages });
    }
    None
}

/// The tools that the last request of the same conversation had and that are gone now, with the number of that request.
pub(crate) fn lost_tools(earlier: &[Turn], turn: &Turn) -> Option<(usize, Vec<Value>)> {
    let new = turn.chat();
    let is_there = |tool: &Value| new.tools.iter().any(|other| tool_name(other) == tool_name(tool));
    earlier.iter().enumerate().rev().take(LOOKED_AT).find_map(|(index, before)| {
        let old = before.chat();
        let lost: Vec<_> = old.tools.iter().filter(|tool| !is_there(tool)).cloned().collect();
        // Agents give their helpers other tools, and a request for a summary needs none.
        let said = |messages: Vec<Value>| -> Vec<Value> {
            messages.into_iter().filter(|message| !is_rules(message)).collect()
        };
        let (old_words, new_words) = (said(old.messages), said(new.messages.clone()));
        let has_new_task = new_words.iter().skip(old_words.len()).any(|message| role(message) == "user");
        let is_same = before.model() == turn.model()
            && !old_words.is_empty()
            && starts_with(&new_words, &old_words)
            && !has_new_task;
        (is_same && !lost.is_empty()).then_some((index + 1, lost))
    })
}

/// The tool of this name that the last request of the same conversation had and this one does not. The person expects it, so
/// a new question is no reason to leave it out.
pub(crate) fn dropped_tool(earlier: &[Turn], turn: &Turn, name: &str) -> Option<(usize, Value)> {
    let new = turn.chat().messages;
    earlier.iter().enumerate().rev().take(LOOKED_AT).find_map(|(index, before)| {
        let old = before.chat();
        let tool = old.tools.iter().find(|tool| tool_name(tool) == Some(name))?.clone();
        // Requests of the app itself, such as for a title, have other instructions.
        let is_same = before.model() == turn.model()
            && have_same_task(&old.messages, &new)
            && goes_on(&old.messages, &new)
            && begin_alike(&old.messages, &new);
        is_same.then_some((index + 1, tool))
    })
}

pub(crate) fn starts_with(new: &[Value], old: &[Value]) -> bool {
    new.len() >= old.len() && old.iter().zip(new).all(|(old, new)| is_same(old, new))
}

/// Whether two messages say the same. Apps add and remove fields that say nothing.
pub(crate) fn is_same(one: &Value, other: &Value) -> bool {
    let calls = |message: &Value| -> Vec<Value> {
        let calls = message.get("tool_calls").and_then(Value::as_array).into_iter().flatten();
        calls.filter_map(|call| call.get("function").cloned()).collect()
    };
    let text = |message: &Value| text_of(message).unwrap_or_default().trim().to_owned();
    role(one) == role(other) && text(one) == text(other) && calls(one) == calls(other)
}

fn is_same_conversation(before: &Turn, old: &[Value], turn: &Turn, new: &[Value]) -> bool {
    before.model() == turn.model()
        && goes_on(old, new)
        && (before.request.get("tools") == turn.request.get("tools")
            || (have_some_same_tools(before, turn) && begin_alike(old, new)))
}

/// Whether one of two requests has all tools of the other. Agents add some while they work.
fn have_some_same_tools(before: &Turn, turn: &Turn) -> bool {
    let names = |turn: &Turn| -> BTreeSet<String> {
        turn.chat().tools.iter().filter_map(tool_name).map(str::to_owned).collect()
    };
    let (old, new) = (names(before), names(turn));
    !old.is_empty() && !new.is_empty() && (old.is_subset(&new) || new.is_subset(&old))
}

/// Whether the instructions begin with the same line. The rest can have a date in it, or what the app has learned.
fn have_same_task(old: &[Value], new: &[Value]) -> bool {
    let first = |messages: &[Value]| {
        let rules = messages.iter().find(|message| is_rules(message)).and_then(text_of).unwrap_or_default();
        rules.trim().lines().next().unwrap_or_default().trim().to_owned()
    };
    first(old) == first(new)
}

/// Whether both have the same first question. An agent and its helpers can have the same system prompt.
fn begin_alike(old: &[Value], new: &[Value]) -> bool {
    let first = |messages: &[Value]| messages.iter().find(|message| role(message) == "user").cloned();
    matches!((first(old), first(new)), (Some(old), Some(new)) if is_same(&old, &new))
}

/// Whether the messages come from the same conversation.
fn goes_on(old: &[Value], new: &[Value]) -> bool {
    if is_branch(old, new) {
        return false;
    }
    let start = |messages: &[Value]| {
        let text = messages.iter().find(|message| is_rules(message)).and_then(text_of)?;
        (text.chars().count() >= SAME_START).then(|| text.chars().take(SAME_START).collect::<String>())
    };
    let shares_message = old
        .iter()
        .filter(|message| !is_rules(message))
        .any(|message| new.iter().any(|other| is_same(message, other)));
    shares_message || start(old).is_some() && start(old) == start(new)
}

/// Whether the person has begun another conversation, or changed what they had said, so that nobody shortened anything.
fn is_branch(old: &[Value], new: &[Value]) -> bool {
    let rules = |messages: &[Value]| messages.iter().find(|message| is_rules(message)).and_then(text_of);
    let (old_rules, new_rules) = (rules(old).unwrap_or_default(), rules(new).unwrap_or_default());
    // Some apps write what they left out into the system prompt.
    let is_added = new_rules.len() > old_rules.len() && new_rules.starts_with(old_rules.trim_end());
    if is_added || new_rules.len() >= old_rules.len() + SUMMARY {
        return false;
    }
    let said = |messages: &[Value]| -> Vec<Value> {
        messages.iter().filter(|message| !is_rules(message)).cloned().collect()
    };
    let (old, new) = (said(old), said(new));
    let shared = old.iter().zip(&new).take_while(|(old, new)| is_same(old, new)).count();
    let question = new.iter().rposition(|message| role(message) == "user");
    // The last thing that the person said is the first difference, and it stands in the place of something they said.
    question == Some(shared) && old.get(shared).is_none_or(|message| role(message) == "user")
}

/// Adds what the model answered. A call without its result would not be a complete conversation.
fn with_answer(mut messages: Vec<Value>, turn: &Turn) -> Vec<Value> {
    if let Some(answer) = &turn.answer
        && answer.calls.is_empty()
        && !answer.text.trim().is_empty()
    {
        messages.push(json!({"role": "assistant", "content": answer.text}));
    }
    messages
}

/// The old messages, and then those that are new.
fn join(mut old: Vec<Value>, new: &[Value]) -> Option<Vec<Value>> {
    let question = new.iter().rposition(|message| role(message) == "user")?;
    let place = |message: &Value| old.iter().rposition(|other| is_same(other, message));
    // Everything after the last message that both have is new. If the question itself is new, it comes after all others.
    let last =
        new.iter().enumerate().skip(question).rev().find_map(|(at, message)| Some((at, place(message)?)));
    let rest = match last {
        Some((at, place)) => {
            old.truncate(place + 1);
            new.get(at + 1..)?
        }
        None => new.get(question..)?,
    };
    old.extend_from_slice(rest);
    Some(old)
}

/// The conversation with what the model thought before its earlier answers. Nothing if the app sends it, or if there was
/// none.
pub(crate) fn with_thoughts(earlier: &[Turn], messages: &[Value]) -> Option<Vec<Value>> {
    let has_thoughts = |message: &Value| {
        ["reasoning_content", "reasoning", "thinking"].iter().any(|key| message.get(key).is_some())
    };
    let mut messages = messages.to_vec();
    if messages.iter().any(has_thoughts) {
        return None;
    }
    let mut is_changed = false;
    for message in messages.iter_mut().filter(|message| role(message) == "assistant") {
        let said = |answer: &&ModelAnswer| {
            let calls = message.get("tool_calls").and_then(Value::as_array).into_iter().flatten();
            let calls = calls.filter_map(|call| {
                let function = call.get("function")?;
                Some((function.get("name")?.as_str()?, function.get("arguments")?))
            });
            // Ollama's own API has objects in place of texts.
            let arguments = |value: &Value| {
                value
                    .as_str()
                    .and_then(|text| serde_json::from_str(text).ok())
                    .unwrap_or_else(|| value.clone())
            };
            text_of(message).unwrap_or_default().trim() == answer.text.trim()
                && calls.map(|(name, value)| (name.to_owned(), arguments(value))).eq(answer
                    .calls
                    .iter()
                    .map(|call| (call.name.clone(), arguments(&Value::from(call.arguments.as_str())))))
        };
        let mut answers = earlier.iter().rev().filter_map(|turn| turn.answer.as_ref());
        let thoughts = answers.find(said).map(|answer| answer.reasoning.clone());
        let Some(thoughts) = thoughts.filter(|text| !text.trim().is_empty()) else { continue };
        if let Some(fields) = message.as_object_mut() {
            fields.insert("reasoning_content".to_owned(), thoughts.into());
            is_changed = true;
        }
    }
    is_changed.then_some(messages)
}

/// The conversation without thoughts that stand in the text of an answer, and whether they are known to be thoughts. Without
/// earlier answers to compare with, long texts beside the call of a tool may be some. Nothing if there are none.
pub(crate) fn without_spoken_thoughts(earlier: &[Turn], messages: &[Value]) -> Option<(Vec<Value>, bool)> {
    /// A shorter text can say what the call is for.
    const LONG: usize = 200;
    /// A thought such as "Ok." can also be a part of any answer.
    const LEAST: usize = 40;
    let thoughts: Vec<&str> = earlier
        .iter()
        .filter_map(|turn| turn.answer.as_ref())
        .map(|answer| answer.reasoning.trim())
        .filter(|text| text.len() >= LEAST)
        .collect();
    let mut is_known = false;
    let mut spoken = messages.to_vec();
    for message in spoken.iter_mut().filter(|message| role(message) == "assistant") {
        let Some(text) = text_of(message) else { continue };
        if let Some(thought) = thoughts.iter().find(|thought| text.contains(**thought)) {
            let rest = text.replacen(*thought, "", 1);
            // Some servers take a whole answer for thoughts.
            if !rest.trim().is_empty() || message.pointer("/tool_calls/0").is_some() {
                is_known = true;
                set_content(message, rest.trim());
            }
        }
    }
    if is_known {
        return Some((spoken, true));
    }
    let mut is_changed = false;
    for message in &mut spoken {
        let is_long = text_of(message).is_some_and(|text| text.len() > LONG);
        if is_long && role(message) == "assistant" && message.pointer("/tool_calls/0").is_some() {
            is_changed = true;
            set_content(message, "");
        }
    }
    is_changed.then_some((spoken, false))
}

fn set_content(message: &mut Value, text: &str) {
    if let Some(fields) = message.as_object_mut() {
        fields.insert("content".to_owned(), text.into());
    }
}

/// The last text of an earlier request that has these words, if the request itself has lost them. With the number of the
/// earlier request, counted from 1.
pub(crate) fn only_earlier(earlier: &[Turn], turn: &Turn, words: &str) -> Option<(usize, String)> {
    let words = words.to_lowercase();
    let has = |text: &str| text.to_lowercase().contains(&words);
    let new = turn.chat().messages;
    if new.iter().any(|message| has(&message.to_string())) {
        return None;
    }
    earlier.iter().enumerate().rev().take(LOOKED_AT).find_map(|(index, before)| {
        let old = before.chat().messages;
        if !is_same_conversation(before, &old, turn, &new) {
            return None;
        }
        let text = old.iter().rev().filter_map(text_of).find(|text| has(text))?;
        Some((index + 1, text))
    })
}

/// Shorter words are similar to many others.
const SIMILAR_LENGTH: usize = 5;

/// A word of a conversation that differs from these words in no more than two letters.
pub(crate) fn similar_word(messages: &[Value], words: &str) -> Option<String> {
    if words.chars().count() < SIMILAR_LENGTH || words.contains(char::is_whitespace) {
        return None;
    }
    let is_similar = |other: &&str| {
        let pairs = other.chars().zip(words.chars());
        other.chars().count() == words.chars().count()
            && (1..=2).contains(&pairs.filter(|(one, two)| one != two).count())
    };
    let texts = messages.iter().filter_map(text_of);
    texts.into_iter().find_map(|text| {
        let split = |letter: char| letter.is_whitespace() || "\"'(){}[]<>,;".contains(letter);
        let mut found = text.split(split).map(|word| word.trim_end_matches(['.', ':', '!', '?']));
        found.find(|word| is_similar(word)).map(str::to_owned)
    })
}

/// The first text in `new` that is not in `old`.
pub(crate) fn first_new_text(old: &[Value], new: &[Value]) -> Option<String> {
    let known: Vec<String> = old.iter().filter_map(text_of).collect();
    let is_new =
        |line: &&str| !line.trim().is_empty() && !known.iter().any(|text| text.contains(line.trim()));
    new.iter().filter_map(text_of).find_map(|text| text.lines().find(is_new).map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{first_new_text, only_earlier, original, similar_word};
    use crate::session::{ModelAnswer, Turn};

    const RULES: &str = "You help in a small shop and always answer in one sentence.";

    fn turn(messages: Value, answer: &str) -> Turn {
        let answer = ModelAnswer { text: answer.to_owned(), ..ModelAnswer::default() };
        Turn {
            path: "/api/chat".to_owned(),
            request: json!({"messages": messages}),
            answer: Some(answer),
            duration_ms: 1,
        }
    }

    fn says(role: &str, text: &str) -> Value {
        json!({"role": role, "content": text})
    }

    #[test]
    fn puts_back_what_a_summary_replaced() {
        let first = turn(json!([says("system", RULES), says("user", "Price?")]), "7 euros");
        let summary = format!("{RULES}\nSummary: it costs 9 euros.");
        let next = turn(json!([says("system", &summary), says("user", "Buy it")]), "");
        let found = original(std::slice::from_ref(&first), &next).unwrap();
        assert_eq!(found.turn, 1);
        let texts = [
            says("system", RULES),
            says("user", "Price?"),
            says("assistant", "7 euros"),
            says("user", "Buy it"),
        ];
        assert_eq!(found.messages, texts);
        let new = next.chat().messages;
        assert_eq!(first_new_text(&found.messages, &new).unwrap(), "Summary: it costs 9 euros.");
    }

    #[test]
    fn puts_back_a_shortened_result_in_the_middle_of_a_task() {
        let call = json!({"role": "assistant", "content": "", "tool_calls": [
            {"id": "1", "function": {"name": "read", "arguments": "{}"}}]});
        let start = [says("system", RULES), says("user", "Read it"), call.clone()];
        let long = [&start[..], &[says("tool", "all of it")], std::slice::from_ref(&call)].concat();
        let first = turn(long.clone().into(), "");
        let short = [&start[..], &[says("tool", "(removed)")], &[call], &[says("tool", "second")]].concat();
        let found = original(&[first], &turn(short.into(), "")).unwrap();
        assert_eq!(found.messages, [&long[..], &[says("tool", "second")]].concat());
    }

    #[test]
    fn finds_words_that_an_app_changed() {
        let first = turn(json!([says("system", RULES), says("tool", "{\"item\": \"P-4417\"}")]), "");
        let next = turn(
            json!([says("system", &format!("{RULES}\nIt is item P-4471.")), says("user", "Buy it")]),
            "",
        );
        let earlier = std::slice::from_ref(&first);
        assert_eq!(only_earlier(earlier, &next, "p-4417"), Some((1, "{\"item\": \"P-4417\"}".to_owned())));
        assert_eq!(only_earlier(earlier, &next, "P-4471"), None);
        let messages = next.chat().messages;
        assert_eq!(similar_word(&messages, "P-4417").as_deref(), Some("P-4471"));
        assert_eq!(similar_word(&messages, "P-9917"), None);
    }

    #[test]
    fn says_nothing_about_a_conversation_that_only_went_on() {
        let first = turn(json!([says("system", RULES), says("user", "Price?")]), "7 euros");
        let more = json!([
            says("system", RULES),
            says("user", "Price?"),
            says("assistant", "7 euros"),
            says("user", "Ok")
        ]);
        assert_eq!(original(std::slice::from_ref(&first), &turn(more, "")), None);
        let title =
            turn(json!([says("system", "Write a title."), says("user", "Title for: Price?")]), "Prices");
        let next = turn(json!([says("system", RULES), says("user", "Hello")]), "");
        assert_eq!(original(&[title], &next), None);
    }
}

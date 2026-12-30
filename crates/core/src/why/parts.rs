//! The parts of a conversation that can be left out to see whether they make the difference.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::mistake::{Mistake, known_call};
use super::names::is_code;
use super::spellings::spellings;
use crate::engine::{Chat, OwnSetting};
use crate::options::tool_name;
use crate::session::{is_rules, role, text_of};
use crate::text::{clean, mentions};
use crate::tools::{schema, schema_field};

/// Stands in for a text that is left out. The message itself stays, because templates check the order of messages.
pub(super) const LEFT_OUT: &str = "(left out)";
/// More pieces than this would take too many answers.
const MAX_PIECES: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Unit {
    /// The path of a setting in the request, such as `temperature` or `options/top_k`.
    Setting(String),
    /// One value of a setting that has several, by its key or its position.
    Entry(String, String),
    /// A setting that the server uses by itself.
    OwnSetting(OwnSetting),
    /// The text of a message, and what the model thought before it.
    Message(usize),
    /// The arguments of the tool calls in a message.
    Calls(usize),
    /// A question and the answer to it, at this position and the next.
    Exchange(usize),
    /// Some lines of a message, from the first to before the last.
    Lines(usize, usize, usize),
    Tool(usize),
    /// What a tool and its fields are said to be for.
    Descriptions(usize),
    /// One of these descriptions, at this place in the definition of the tool.
    Description(usize, String),
    /// What is allowed as the value of a field, at this place in a definition.
    Rules(Definition, String),
}

/// What defines the fields that a model can fill in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Definition {
    Tool(usize),
    /// The setting with the form of the whole answer.
    Answer(String),
}

impl Definition {
    fn of<'a>(&self, chat: &'a Chat) -> Option<&'a Value> {
        match self {
            Self::Tool(index) => chat.tools.get(*index),
            Self::Answer(path) => value_at(&chat.extra, path),
        }
    }
}

/// Where engines and apps keep what the model thought.
pub(super) const REASONING: [&str; 3] = ["reasoning_content", "reasoning", "thinking"];

/// The position of the last thing the user said.
pub(crate) fn question(chat: &Chat) -> Option<usize> {
    chat.messages.iter().rposition(|message| role(message) == "user")
}

/// Whether there is a text or an image.
fn has_content(content: &Value) -> bool {
    match content {
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(pieces) => !pieces.is_empty(),
        _ => false,
    }
}

/// Everything that was said, except for the question itself.
pub(crate) fn texts(chat: &Chat) -> Vec<Unit> {
    let question = question(chat);
    let has_text = |message: &Value| {
        REASONING.iter().chain(&["content"]).filter_map(|key| message.get(*key)).any(has_content)
    };
    let has_calls = |message: &Value| message.pointer("/tool_calls/0").is_some();
    let mut units = Vec::new();
    for (index, message) in chat.messages.iter().enumerate().filter(|(index, _)| Some(*index) != question) {
        if has_text(message) {
            units.push(Unit::Message(index));
        }
        if has_calls(message) {
            units.push(Unit::Calls(index));
        }
    }
    units
}

/// Whether the app allows an argument to have these words in its value.
pub(crate) fn allow(chat: &Chat, units: &[Unit], words: &str) -> bool {
    let allows = |unit: &Unit| {
        let Unit::Rules(definition, place) = unit else { return true };
        let schema = definition.of(chat).and_then(|value| value.pointer(place));
        let list = schema.and_then(|schema| schema.get("enum")?.as_array());
        list.is_some_and(|list| list.iter().any(|value| mentions(&value.to_string(), words)))
    };
    units.iter().all(allows)
}

/// The same as [`texts`], except for the lines that have these words in them, unless they are `outdated`, and for the
/// lines `needed`.
pub(crate) fn texts_without(
    chat: &Chat,
    words: &str,
    needed: &[(usize, usize)],
    outdated: &[(usize, usize)],
) -> Vec<Unit> {
    let is_needed = |unit: &Unit| match unit {
        Unit::Message(index) | Unit::Calls(index) => {
            needed.iter().any(|(message, _)| message == index)
                || chat.messages.get(*index).is_some_and(|message| has_text(message, words))
        }
        Unit::Lines(index, start, end) => {
            let text = chat.messages.get(*index).and_then(text_of).unwrap_or_default();
            needed.iter().any(|(message, line)| message == index && (*start..*end).contains(line))
                || text
                    .lines()
                    .enumerate()
                    .skip(*start)
                    .take(end - start)
                    .any(|(line, text)| mentions(text, words) && !outdated.contains(&(*index, line)))
        }
        _ => false,
    };
    let pieces = |unit: Unit| match unit {
        Unit::Message(index) if is_needed(&unit) => single_lines(chat, index),
        _ => vec![unit],
    };
    texts(chat).into_iter().flat_map(pieces).filter(|unit| !is_needed(unit)).collect()
}

/// The request with another text before the question.
pub(crate) fn with_text_before(chat: &Chat, more: &str) -> Chat {
    let mut chat = chat.clone();
    if let Some(message) = question(&chat).and_then(|index| chat.messages.get_mut(index)) {
        let text = format!("{more}\n\n{}", text_of(message).unwrap_or_default());
        set_text(message, &text);
    }
    chat
}

/// The request with more text at the end of the question.
pub(crate) fn with_more_to_say(chat: &Chat, more: &str) -> Chat {
    let mut chat = chat.clone();
    if let Some(message) = question(&chat).and_then(|index| chat.messages.get_mut(index)) {
        add_text(message, more);
    }
    chat
}

/// What a person can say after anything. In a conversation in another language, it would ask for an answer in English.
const THANKS: [&str; 8] = [
    "Thanks.",
    "Thank you.",
    "Thanks in advance.",
    "Many thanks.",
    "Thank you very much.",
    "Thanks a lot.",
    "Thanks for your help.",
    "Thank you for your time.",
];
/// What can stand at the end of any text.
const ENDS: [&str; 8] = ["---", "***", "~", "--", "\u{2014}", "===", "...", "\u{b7}"];

/// Words that change nothing about a request, for the end of its last message. The next 24 numbers get others.
pub(crate) fn variation(chat: &Chat, number: u32) -> String {
    let is_english = |text: &str| {
        let text = format!(" {} ", text.to_lowercase());
        [" the ", " is ", " what ", " to ", " how ", " please "].iter().any(|word| text.contains(word))
    };
    let is_from_person = |(index, text): (usize, String)| is_english(&text) && question(chat) == Some(index);
    let words = if last_text(chat).is_some_and(is_from_person) { THANKS } else { ENDS };
    let number = usize::try_from(number).unwrap_or(0);
    let space = [" ", "\n", "\n\n"].get(number / words.len() % 3).copied().unwrap_or_default();
    format!("{space}{}", words.get(number % words.len()).copied().unwrap_or_default())
}

/// The last message with a text, and its text.
fn last_text(chat: &Chat) -> Option<(usize, String)> {
    let mut texts = chat.messages.iter().enumerate().rev();
    texts.find_map(|(index, message)| Some((index, text_of(message).filter(|text| !text.trim().is_empty())?)))
}

/// The request with a [`variation`] of its last message.
pub(crate) fn with_variation(chat: &Chat, number: u32) -> Chat {
    let words = variation(chat, number);
    let mut chat = chat.clone();
    if let Some(message) = last_text(&chat).and_then(|(index, _)| chat.messages.get_mut(index)) {
        add_text(message, &words);
    }
    chat
}

/// The same for the text that a server makes of the request. Nothing if the last message is not in it as it is.
pub(crate) fn varied_prompt(chat: &Chat, prompt: &str, number: u32) -> Option<String> {
    let (_, text) = last_text(chat)?;
    let end = text.trim_end().lines().last()?.trim();
    let at = prompt.rfind(end).filter(|_| !end.is_empty())? + end.len();
    let (before, after) = prompt.split_at_checked(at)?;
    Some(format!("{before}{}{after}", variation(chat, number)))
}

/// The last question with the part of the conversation that has these words, or with the tool of this name, and nothing
/// else. Nothing if the words are nowhere, or if there is nothing else to leave out.
pub(crate) fn alone(chat: &Chat, words: &str, is_tool: bool) -> Option<Chat> {
    /// Lines before and after the words.
    const AROUND: usize = 12;
    let index = question(chat)?;
    let asked = text_of(chat.messages.get(index)?)?;
    let mut text = asked.clone();
    if !is_tool && !mentions(&asked, words) {
        let mut others = chat.messages.iter().filter_map(text_of);
        let source = others.find(|text| mentions(text, words))?;
        let lines: Vec<&str> = source.lines().collect();
        let at = lines.iter().position(|line| mentions(line, words))?;
        let near = lines.get(at.saturating_sub(AROUND)..(at + AROUND + 1).min(lines.len()))?;
        text = format!("{}\n\n{asked}", near.join("\n"));
    }
    let messages = vec![json!({"role": "user", "content": text})];
    let tools = chat.tools.iter().filter(|tool| is_tool && tool_name(tool) == Some(words));
    let alone = Chat { messages, tools: tools.cloned().collect(), ..chat.clone() };
    (alone.messages.len() < chat.messages.len() || alone.tools.len() < chat.tools.len()).then_some(alone)
}

/// A tool that is not in the request, but in a list of tools in the system prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListedTool {
    /// The point of the list that names it.
    pub point: String,
    /// The first line of the list with its heading, and the line after its last one.
    pub lines: (usize, usize),
}

/// Looks for the tool with this name in the lists of the system prompt.
pub(crate) fn listed_tool(chat: &Chat, name: &str) -> Option<ListedTool> {
    /// Lines between a point and what the list is about.
    const ABOVE: usize = 40;
    /// What is not called like the tools of a request, but by another tool or in a command.
    const OTHERS: [&str; 9] =
        ["command", "commands", "cli", "installed", "skill", "skills", "agent", "agents", "subagents"];
    if chat.tools.is_empty() || !name.contains(['_', '-', '.']) {
        return None;
    }
    let is_word = |letter: char| letter.is_alphanumeric() || "_-.".contains(letter);
    let rules = system_prompt(chat)?;
    let lines: Vec<&str> = rules.lines().map(str::trim).collect();
    let is_named = |line: &&str| {
        let start = line.trim_start_matches(|letter: char| !letter.is_alphanumeric());
        start.strip_prefix(name).is_some_and(|rest| !rest.starts_with(is_word))
    };
    let at = lines.iter().position(is_named)?;
    let is_point = |line: &str| {
        let is_marked = line.starts_with(|letter: char| "-*+|`".contains(letter));
        let first = line.split(|letter: char| letter == ':' || letter.is_whitespace()).next();
        is_marked || first.is_some_and(is_code)
    };
    // The nearest heading and the sentence under it say what is in the list.
    let from = at.saturating_sub(ABOVE);
    let above = lines.get(from..at)?.iter().enumerate().rev();
    let titles = above.filter(|(_, line)| !line.is_empty() && (line.starts_with('<') || !is_point(line)));
    let titles: Vec<(usize, &str)> = titles.take(2).map(|(index, line)| (from + index, *line)).collect();
    let title = titles.iter().map(|(_, line)| line.to_lowercase()).collect::<Vec<_>>().join(" ");
    let mut words = title.split(|letter: char| !letter.is_alphanumeric());
    let is_about_tools = words.clone().any(|word| word == "tool" || word == "tools")
        && !words.any(|word| OTHERS.contains(&word));
    if !is_about_tools {
        return None;
    }
    let is_heading = |line: &str| line.starts_with('#');
    let start = lines.get(from..at)?.iter().rposition(|line| is_heading(line)).map(|index| from + index);
    let start = start.or_else(|| titles.last().map(|(index, _)| *index))?;
    let rest = lines.get(at + 1..)?.iter();
    let points = rest.take_while(|line| is_point(line) && !is_heading(line)).count();
    let end = at + 1 + points;
    let closes = lines.get(end).is_some_and(|line| line.starts_with("</"));
    Some(ListedTool { point: (*lines.get(at)?).to_owned(), lines: (start, end + usize::from(closes)) })
}

/// The same request without the text of these lines of the system prompt. All others keep their numbers.
pub(crate) fn without_rules_in(chat: &Chat, (start, end): (usize, usize)) -> Chat {
    let mut chat = chat.clone();
    if let Some(rules) = system_prompt(&chat)
        && let Some(message) = chat.messages.first_mut()
    {
        let lines = rules.split('\n').enumerate();
        let kept = lines.map(|(index, line)| if (start..end).contains(&index) { "" } else { line });
        set_text(message, &kept.collect::<Vec<_>>().join("\n"));
    }
    chat
}

/// The request with a tool of this name, if the system prompt says that there is one and no other tool mentions it.
pub(crate) fn with_missing_tool(chat: &Chat, name: &str, listed: Option<&str>) -> Option<Chat> {
    const ABOUT_TOOLS: [&str; 6] = ["tool", "connected", "access", "available", "server", "integration"];
    let is_name = name.starts_with(char::is_alphabetic)
        && name.len() < 60
        && name.chars().all(|letter| letter.is_ascii_alphanumeric() || "-_".contains(letter));
    if !is_name || chat.tools.is_empty() || chat.tools.iter().any(|tool| has_text(tool, name)) {
        return None;
    }
    let rules = system_prompt(chat)?;
    let line = listed.or_else(|| {
        rules.lines().filter(|line| mentions(line, name)).find(|line| {
            let line = line.to_lowercase();
            ABOUT_TOOLS.iter().any(|word| line.contains(word))
        })
    })?;
    let mut chat = chat.clone();
    chat.tools.push(json!({"type": "function", "function": {
        "name": name, "description": line.trim(),
        "parameters": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}
    }}));
    Some(chat)
}

/// A text that says nothing.
pub(crate) const FILLER: &str =
    "The weather was mild that day, and nothing special happened in the small town. ";

/// How many letters of plain English are about as long for a model as this text, for each of its letters.
pub(crate) fn density_of(text: &str) -> f64 {
    let weight = |letter: char| match letter {
        ' ' | 'a'..='z' | 'A'..='Z' => 1.0,
        // Models read numbers in pieces of one to three digits, and most other scripts letter by letter.
        '0'..='9' => 2.0,
        _ if letter.is_ascii() => 1.5,
        '\u{80}'..='\u{2e7f}' => 2.0,
        _ => 4.0,
    };
    let (sum, count) =
        text.chars().fold((0.0, 0.0), |(sum, count), letter| (sum + weight(letter), count + 1.0));
    // A little more, because the control means nothing if the text is shorter.
    if count > 0.0 { sum / count * 1.2 } else { 1.0 }
}

/// How long a text that says nothing is, compared with the one that it replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Length {
    /// At least as long for a model.
    Same,
    Quarter,
}

/// The request with sentences that say nothing in place of these texts.
///
/// `density` says how many of its letters are as long for the model as one letter of these texts.
pub(crate) fn with_filler(chat: &Chat, units: &[Unit], length: Length, density: f64) -> Chat {
    let resized = |letters: usize| match length {
        Length::Same => (letters as f64 * density).ceil() as usize,
        Length::Quarter => (letters as f64 * density / 4.0) as usize,
    };
    let mut chat = chat.clone();
    for unit in units {
        let (Unit::Message(index) | Unit::Lines(index, ..)) = unit else { continue };
        let Some(text) = chat.messages.get(*index).and_then(text_of) else { continue };
        let (start, end) =
            if let Unit::Lines(_, start, end) = unit { (*start, *end) } else { (0, usize::MAX) };
        let lines = text.lines().enumerate().map(|(line, text)| {
            if (start..end).contains(&line) {
                FILLER.chars().cycle().take(resized(text.chars().count())).collect()
            } else {
                text.to_owned()
            }
        });
        let text = lines.collect::<Vec<String>>().join("\n");
        replace(&mut chat, *index, &text);
    }
    chat
}

/// The request with other words in the place of a word, only in these parts. Upper case does not matter.
pub(crate) fn with_words(chat: &Chat, units: &[Unit], word: &str, others: &str) -> Chat {
    let swap = |text: &str| {
        // Some letters have another length in lower case. Then only the same spelling is found.
        let lower = text.to_lowercase();
        let searched = if lower.len() == text.len() { lower.as_str() } else { text };
        let mut swapped = String::new();
        let mut end = 0;
        for (at, found) in searched.match_indices(word) {
            swapped += text.get(end..at).unwrap_or_default();
            swapped += others;
            end = at + found.len();
        }
        swapped + text.get(end..).unwrap_or_default()
    };
    let mut chat = chat.clone();
    for unit in units {
        match unit {
            Unit::Message(index) | Unit::Lines(index, ..) => {
                let Some(text) = chat.messages.get(*index).and_then(text_of) else { continue };
                let range = if let Unit::Lines(_, start, end) = unit { *start..*end } else { 0..usize::MAX };
                let lines = text.lines().enumerate();
                let lines = lines
                    .map(|(line, text)| if range.contains(&line) { swap(text) } else { text.to_owned() });
                let text = lines.collect::<Vec<_>>().join("\n");
                replace(&mut chat, *index, &text);
            }
            Unit::Calls(index) => {
                let message = chat.messages.get_mut(*index);
                let calls = message.and_then(|message| message.get_mut("tool_calls")?.as_array_mut());
                for call in calls.into_iter().flatten() {
                    if let Some(Value::String(arguments)) = call.pointer_mut("/function/arguments") {
                        *arguments = swap(arguments);
                    }
                }
            }
            _ => {}
        }
    }
    chat
}

/// The request with other words wherever these words are said or stand in a call.
pub(crate) fn with_other_words(chat: &Chat, words: &str, others: &str) -> Chat {
    let mut chat = chat.clone();
    let mut replace = |text: &mut Value| {
        if let Some(changed) = text.as_str().map(|text| text.replace(words, others)) {
            *text = Value::String(changed);
        }
    };
    for message in &mut chat.messages {
        match message.get_mut("content") {
            Some(Value::Array(pieces)) => {
                pieces.iter_mut().filter_map(|piece| piece.get_mut("text")).for_each(&mut replace);
            }
            Some(content) => replace(content),
            None => {}
        }
        let calls = message.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten();
        calls.filter_map(|call| call.pointer_mut("/function/arguments")).for_each(&mut replace);
    }
    chat
}

/// Whether the app sent these words anywhere.
pub(crate) fn has_words(chat: &Chat, words: &str) -> bool {
    let has = |words: &str| chat.messages.iter().chain(&chat.tools).any(|value| has_text(value, words));
    // A date or a number can also stand there in another spelling.
    has(words) || spellings(words).iter().any(|written| has(written))
}

/// The same, also inside other words and in any spelling with small and capital letters.
pub(crate) fn has_part(chat: &Chat, part: &str) -> bool {
    let part = part.to_lowercase();
    chat.messages.iter().chain(&chat.tools).any(|value| value.to_string().to_lowercase().contains(&part))
}

fn has_text(value: &Value, words: &str) -> bool {
    match value {
        Value::String(text) => mentions(text, words),
        Value::Array(items) => items.iter().any(|item| has_text(item, words)),
        Value::Object(fields) => fields.values().any(|field| has_text(field, words)),
        _ => false,
    }
}

pub(crate) fn system_prompt(chat: &Chat) -> Option<String> {
    let first = chat.messages.first()?;
    if is_rules(first) { text_of(first) } else { None }
}

/// The lines of the system prompt.
pub(crate) fn system_lines(chat: &Chat) -> Vec<Unit> {
    if system_prompt(chat).is_some() { lines(chat, 0) } else { Vec::new() }
}

/// Tools that nothing depends on: they were not called before, and the mistake is not about them.
pub(crate) fn spare_tools(chat: &Chat, mistake: &Mistake) -> Vec<Unit> {
    let calls = chat.messages.iter().filter_map(|message| message.get("tool_calls")?.as_array()).flatten();
    let mut used: Vec<String> = calls.filter_map(known_call).map(|call| call.name).collect();
    match mistake {
        Mistake::Repeated(call) => used.push(call.name.clone()),
        Mistake::CallAsText(tool) | Mistake::BadArguments { tool, .. } => used.push(tool.clone()),
        // The words that the person named can be the name of a tool. Nothing can call a tool that does not exist, so
        // leaving it out proves nothing.
        Mistake::Lacks(words) | Mistake::Contains(words) => used.push(words.clone()),
        _ => {}
    }
    let tools = chat.tools.iter().enumerate();
    tools
        .filter(|(_, tool)| tool_name(tool).is_some_and(|name| !used.iter().any(|used| used == name)))
        .map(|(index, _)| Unit::Tool(index))
        .collect()
}

/// The descriptions of all tools that have one.
pub(crate) fn descriptions(chat: &Chat) -> Vec<Unit> {
    let mut plain = chat.tools.clone();
    plain.iter_mut().for_each(drop_descriptions);
    let tools = chat.tools.iter().zip(&plain).enumerate();
    tools.filter(|(_, (tool, plain))| tool != plain).map(|(index, _)| Unit::Descriptions(index)).collect()
}

/// Whether this part of a schema limits what a value can be. Without it, every value is allowed.
fn is_rule(key: &str) -> bool {
    !["description", "title", "default", "examples", "properties", "items", "required"].contains(&key)
}

/// Every field of a tool for which only some values are allowed.
pub(crate) fn rules(chat: &Chat) -> Vec<Unit> {
    let mut units = Vec::new();
    for (index, tool) in chat.tools.iter().enumerate() {
        if let Some((field, schema)) = schema_field(tool).zip(schema(tool)) {
            find_rules(schema, &format!("/function/{field}"), &mut |place| {
                units.push(Unit::Rules(Definition::Tool(index), place))
            });
        }
    }
    units
}

fn find_rules(schema: &Value, place: &str, found: &mut dyn FnMut(String)) {
    let escape = |key: &str| key.replace('~', "~0").replace('/', "~1");
    for (key, field) in schema.get("properties").and_then(Value::as_object).into_iter().flatten() {
        let place = format!("{place}/properties/{}", escape(key));
        if field.as_object().is_some_and(|field| field.keys().any(|key| is_rule(key))) {
            found(place.clone());
        }
        find_rules(field, &place, found);
    }
    if let Some(items) = schema.get("items").filter(|items| items.is_object()) {
        let place = format!("{place}/items");
        if items.as_object().is_some_and(|items| items.keys().any(|key| is_rule(key))) {
            found(place.clone());
        }
        find_rules(items, &place, found);
    }
}

/// The request with the name and the arguments of the call in front of every result, in the order of the calls.
/// Nothing if the model cannot mix them up.
pub(crate) fn with_named_results(chat: &Chat) -> Option<Chat> {
    let mut named = chat.clone();
    let mut has_several = false;
    for (index, message) in chat.messages.iter().enumerate() {
        let calls = message.get("tool_calls").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        let results = named.messages.get_mut(index + 1..)?;
        let count = results.iter().take_while(|message| role(message) == "tool").count();
        let Some(results) = results.get_mut(..count).filter(|results| calls.len() > 1 && results.len() > 1)
        else {
            continue;
        };
        let place = |result: &Value| {
            let id = result.get("tool_call_id").filter(|id| id.is_string())?;
            calls.iter().position(|call| call.get("id") == Some(id))
        };
        if results.iter().any(|result| place(result).is_none()) {
            continue;
        }
        has_several = true;
        results.sort_by_key(|result| place(result));
        for result in results {
            let call = place(result).and_then(|place| known_call(calls.get(place)?));
            if let Some((call, text)) = call.zip(text_of(result)) {
                set_text(result, &format!("Result of {} {}:\n{text}", call.name, call.arguments));
            }
        }
    }
    has_several.then_some(named)
}

/// Whether the results of several calls stand in another order than the calls.
pub(crate) fn has_mixed_results(chat: &Chat) -> bool {
    let ids = |key: &str, values: &[Value]| -> Vec<Value> {
        values.iter().filter_map(|value| value.get(key).cloned()).collect()
    };
    chat.messages.iter().enumerate().any(|(index, message)| {
        let calls = message.get("tool_calls").and_then(Value::as_array).map(|calls| ids("id", calls));
        let results: Vec<_> = chat.messages.iter().skip(index + 1).cloned().collect();
        let results = results.split(|message| role(message) != "tool").next().unwrap_or_default();
        let results = ids("tool_call_id", results);
        calls.is_some_and(|calls| results.len() == calls.len() && results != calls)
    })
}

fn drop_descriptions(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(drop_descriptions),
        Value::Object(fields) => {
            // A field can have this name, and then it holds a schema.
            fields.retain(|key, value| key != "description" || !value.is_string());
            fields.values_mut().for_each(drop_descriptions);
        }
        _ => {}
    }
}

/// The request with sentences that say nothing in place of what these tools are said to be for, just as long.
pub(crate) fn with_filled_descriptions(chat: &Chat, tools: &[usize]) -> Chat {
    fn fill(value: &mut Value) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(fill),
            Value::Object(fields) => fields.iter_mut().for_each(|(key, value)| match value {
                Value::String(text) if key == "description" => {
                    *text = FILLER.chars().cycle().take(text.chars().count()).collect();
                }
                _ => fill(value),
            }),
            _ => {}
        }
    }
    let mut chat = chat.clone();
    let tools = chat.tools.iter_mut().enumerate().filter(|(index, _)| tools.contains(index));
    tools.for_each(|(_, tool)| fill(tool));
    chat
}

/// Names of settings that hold other settings.
const GROUPS: [&str; 3] = ["options", "chat_template_kwargs", "extra_body"];
/// Settings that say where the answer comes from, that every attempt sets by itself, or that only matter for a
/// conversation that is too long.
const NEEDED: [&str; 6] = ["model", "seed", "keep_alive", "n", "truncate", "num_ctx"];

/// Everything else that the app sends, whatever it means.
pub(crate) fn settings(chat: &Chat) -> Vec<Unit> {
    let mut found = Vec::new();
    for (name, value) in &chat.extra {
        match value.as_object().filter(|_| GROUPS.contains(&name.as_str())) {
            Some(group) => found.extend(group.keys().map(|key| (key, format!("{name}/{key}")))),
            None => found.push((name, name.clone())),
        }
    }
    found
        .into_iter()
        .filter(|(name, _)| !NEEDED.contains(&name.as_str()))
        .map(|(_, path)| Unit::Setting(path))
        .collect()
}

/// Where the descriptions of a tool and of its fields are.
pub(crate) fn single_descriptions(chat: &Chat, tool: usize) -> Vec<Unit> {
    fn find(value: &Value, place: &str, found: &mut Vec<String>) {
        let Some(fields) = value.as_object() else { return };
        if fields.get("description").is_some_and(Value::is_string) {
            found.push(place.to_owned());
        }
        for (key, field) in fields {
            find(field, &format!("{place}/{}", key.replace('~', "~0").replace('/', "~1")), found);
        }
    }
    let mut found = Vec::new();
    if let Some(definition) = chat.tools.get(tool) {
        find(definition, "", &mut found);
    }
    found.into_iter().map(|place| Unit::Description(tool, place)).collect()
}

/// The single values of a setting, if it has several that mean something without the others, or the limits for each field
/// of the answer.
pub(crate) fn entries(chat: &Chat, units: &[Unit]) -> Vec<Unit> {
    /// Where the definition of the answer is inside of the setting, in the ways that servers know.
    const SCHEMAS: [&str; 3] = ["/json_schema/schema", "/schema", ""];
    let [Unit::Setting(path)] = units else { return Vec::new() };
    let setting = value_at(&chat.extra, path);
    let schema = SCHEMAS.iter().find_map(|place| {
        let schema = setting?.pointer(place)?;
        schema.get("properties").is_some_and(Value::is_object).then_some((*place, schema))
    });
    if let Some((place, schema)) = schema {
        let mut units = Vec::new();
        find_rules(schema, place, &mut |place| {
            units.push(Unit::Rules(Definition::Answer(path.clone()), place));
        });
        return units;
    }
    let is_plain = |value: &Value| value.is_number() || value.is_string() || value.is_boolean();
    let keys: Vec<String> = match value_at(&chat.extra, path) {
        Some(Value::Object(fields)) if fields.values().all(is_plain) => fields.keys().cloned().collect(),
        Some(Value::Array(items)) if items.iter().all(|item| is_plain(item) || item.is_array()) => {
            (0..items.len()).map(|index| index.to_string()).collect()
        }
        _ => Vec::new(),
    };
    keys.into_iter().map(|key| Unit::Entry(path.clone(), key)).collect()
}

fn value_at<'a>(settings: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    match path.split_once('/') {
        Some((group, name)) => settings.get(group)?.get(name),
        None => settings.get(path),
    }
}

fn value_at_mut<'a>(settings: &'a mut Map<String, Value>, path: &str) -> Option<&'a mut Value> {
    match path.split_once('/') {
        Some((group, name)) => settings.get_mut(group)?.get_mut(name),
        None => settings.get_mut(path),
    }
}

/// The value of an entry, such as a word that ends the answer.
fn entry<'a>(chat: &'a Chat, path: &str, key: &str) -> Option<&'a Value> {
    match value_at(&chat.extra, path)? {
        Value::Object(fields) => fields.get(key),
        Value::Array(items) => items.get(key.parse::<usize>().ok()?),
        _ => None,
    }
}

/// The token that an entry of `logit_bias` is about. Some servers take a list of pairs.
pub(crate) fn token(chat: &Chat, unit: &Unit) -> Option<u64> {
    let Unit::Entry(path, key) = unit else { return None };
    if !path.ends_with("logit_bias") {
        return None;
    }
    entry(chat, path, key)?.get(0).map_or_else(|| key.parse().ok(), Value::as_u64)
}

fn name_of_entry(chat: &Chat, path: &str, key: &str) -> String {
    let name = clean(path.rsplit('/').next().unwrap_or(path), 60);
    let unit = Unit::Entry(path.to_owned(), key.to_owned());
    if let Some(token) = token(chat, &unit) {
        return format!("token {token} in {name}");
    }
    let number =
        key.parse::<usize>().ok().filter(|_| value_at(&chat.extra, path).is_some_and(Value::is_array));
    match number {
        Some(number) => format!("value {} of the setting {name}", number + 1),
        None => format!("{} in the setting {name}", clean(key, 60)),
    }
}

/// The number of tokens that an answer can have, if that is the only one of these parts.
pub(crate) fn limit(chat: &Chat, units: &[Unit]) -> Option<u64> {
    let [Unit::Setting(path)] = units else { return None };
    let is_limit = ["max_tokens", "max_completion_tokens", "options/num_predict"].contains(&path.as_str());
    value_at(&chat.extra, path).filter(|_| is_limit)?.as_u64()
}

/// The lines of a message, in pieces. Nothing for a short text.
pub(crate) fn lines(chat: &Chat, message: usize) -> Vec<Unit> {
    // Apps add their own line to a question of one line.
    let least = if question(chat) == Some(message) { 2 } else { 3 };
    let count = chat.messages.get(message).and_then(text_of).map_or(0, |text| text.lines().count());
    if count < least {
        return Vec::new();
    }
    let size = count.div_ceil(MAX_PIECES);
    (0..count).step_by(size).map(|start| Unit::Lines(message, start, (start + size).min(count))).collect()
}

/// The lines themselves, as the app sent them.
pub(crate) fn text_of_lines(chat: &Chat, units: &[Unit]) -> String {
    let texts = units.iter().filter_map(|unit| {
        let Unit::Lines(index, start, end) = unit else { return None };
        let text = chat.messages.get(*index).and_then(text_of)?;
        Some(text.lines().skip(*start).take(end - start).collect::<Vec<_>>().join("\n"))
    });
    texts.collect::<Vec<_>>().join("\n")
}

/// The lines of a message, or all of it if there are only a few.
pub(crate) fn lines_or_all(chat: &Chat, message: usize) -> Vec<Unit> {
    let lines = lines(chat, message);
    if lines.is_empty() { vec![Unit::Message(message)] } else { lines }
}

/// Every text before the last question in its smallest parts: single lines, short messages and tool calls.
pub(crate) fn pieces(chat: &Chat) -> Vec<Unit> {
    let split = |unit| match unit {
        Unit::Message(index) if !lines(chat, index).is_empty() => single_lines(chat, index),
        _ => vec![unit],
    };
    texts(chat).into_iter().flat_map(split).collect()
}

/// Whether a text belongs to a part.
pub(crate) fn contains(part: &Unit, piece: &Unit) -> bool {
    match (part, piece) {
        (Unit::Lines(index, start, end), Unit::Lines(other, line, _)) => {
            index == other && (start..end).contains(&line)
        }
        (Unit::Message(index), Unit::Lines(other, ..)) => index == other,
        (Unit::Exchange(first), Unit::Message(index) | Unit::Lines(index, ..) | Unit::Calls(index)) => {
            index == first || *index == first + 1
        }
        _ => part == piece,
    }
}

/// How many letters a part of the conversation has.
pub(crate) fn letters(chat: &Chat, units: &[Unit]) -> usize {
    let count =
        |index: usize| chat.messages.get(index).and_then(text_of).map_or(0, |text| text.chars().count());
    let of_unit = |unit: &Unit| match unit {
        Unit::Message(index) => count(*index),
        Unit::Exchange(index) => count(*index) + count(index + 1),
        _ => text_of_unit(chat, unit).map_or(0, |text| text.chars().count()),
    };
    units.iter().map(of_unit).sum()
}

/// The same lines, each of them alone.
pub(crate) fn single_lines(chat: &Chat, message: usize) -> Vec<Unit> {
    lines(chat, message).iter().flat_map(one_by_one).collect()
}

/// Several lines as single ones. Everything else stays as it is.
pub(crate) fn one_by_one(unit: &Unit) -> Vec<Unit> {
    match unit {
        Unit::Lines(index, start, end) => {
            (*start..*end).map(|line| Unit::Lines(*index, line, line + 1)).collect()
        }
        _ => vec![unit.clone()],
    }
}

/// The request without these parts.
pub(crate) fn without(chat: &Chat, units: &[Unit]) -> Chat {
    let mut chat = chat.clone();
    let mut lines: Vec<(usize, usize, usize)> = Vec::new();
    for unit in units {
        match unit {
            Unit::Message(index) => {
                if let Some(fields) = chat.messages.get_mut(*index).and_then(Value::as_object_mut) {
                    fields.retain(|key, _| !REASONING.contains(&key.as_str()));
                    if fields.get("content").is_some_and(has_content) {
                        fields.insert("content".into(), json!(LEFT_OUT));
                    }
                }
            }
            Unit::Calls(index) => {
                let calls = chat
                    .messages
                    .get_mut(*index)
                    .and_then(|message| message.get_mut("tool_calls")?.as_array_mut());
                for arguments in
                    calls.into_iter().flatten().filter_map(|call| call.pointer_mut("/function/arguments"))
                {
                    let parsed = arguments.as_str().and_then(|text| serde_json::from_str(text).ok());
                    if let Some(mut parsed) = parsed {
                        hide_texts(&mut parsed);
                        *arguments = Value::String(parsed.to_string());
                    }
                }
            }
            Unit::Lines(index, start, end) => lines.push((*index, *start, *end)),
            Unit::Setting(path) => match path.split_once('/') {
                Some((group, name)) => {
                    chat.extra
                        .get_mut(group)
                        .and_then(Value::as_object_mut)
                        .map(|group| group.shift_remove(name));
                }
                None => _ = chat.extra.shift_remove(path),
            },
            Unit::OwnSetting(setting) => {
                let place = if setting.is_native { &mut chat.own } else { &mut chat.extra };
                place.insert(setting.name.clone(), setting.neutral.clone());
            }
            Unit::Rules(definition, place) => {
                let definition = match definition {
                    Definition::Tool(index) => chat.tools.get_mut(*index),
                    Definition::Answer(path) => value_at_mut(&mut chat.extra, path),
                };
                let field = definition.and_then(|definition| definition.pointer_mut(place));
                if let Some(rules) = field.and_then(Value::as_object_mut) {
                    rules.retain(|key, _| !is_rule(key));
                }
            }
            Unit::Descriptions(index) => _ = chat.tools.get_mut(*index).map(drop_descriptions),
            Unit::Description(index, place) => {
                let place = chat.tools.get_mut(*index).and_then(|tool| tool.pointer_mut(place));
                place.and_then(Value::as_object_mut).map(|fields| fields.shift_remove("description"));
            }
            Unit::Entry(path, key) => {
                match value_at_mut(&mut chat.extra, path) {
                    Some(Value::Object(fields)) => _ = fields.shift_remove(key),
                    // Marked, because without it the others would have another position.
                    Some(Value::Array(items)) => {
                        if let Some(item) = key.parse::<usize>().ok().and_then(|index| items.get_mut(index)) {
                            *item = Value::Null;
                        }
                    }
                    _ => {}
                }
            }
            Unit::Tool(_) | Unit::Exchange(_) => {}
        }
    }
    for unit in units {
        let Unit::Entry(path, _) = unit else { continue };
        if let Some(items) = value_at_mut(&mut chat.extra, path).and_then(Value::as_array_mut) {
            items.retain(|item| !item.is_null());
        }
    }
    let mut shortened: Vec<usize> = lines.iter().map(|(index, ..)| *index).collect();
    shortened.sort_unstable();
    shortened.dedup();
    for index in shortened {
        let Some(text) = chat.messages.get(index).and_then(text_of) else { continue };
        let is_left_out = |line: usize| {
            lines.iter().any(|(message, start, end)| *message == index && (*start..*end).contains(&line))
        };
        let kept: Vec<_> =
            text.lines().enumerate().filter(|(line, _)| !is_left_out(*line)).map(|(_, text)| text).collect();
        let rest = kept.join("\n");
        replace(&mut chat, index, if rest.trim().is_empty() { LEFT_OUT } else { &rest });
    }
    let mut position = 0;
    chat.messages.retain(|_| {
        position += 1;
        let has = |first: usize| units.contains(&Unit::Exchange(first));
        !has(position - 1) && !position.checked_sub(2).is_some_and(has)
    });
    let mut position = 0;
    chat.tools.retain(|_| {
        position += 1;
        !units.contains(&Unit::Tool(position - 1))
    });
    chat
}

fn hide_texts(value: &mut Value) {
    match value {
        Value::String(text) => LEFT_OUT.clone_into(text),
        Value::Number(number) => *number = 0.into(),
        Value::Array(items) => items.iter_mut().for_each(hide_texts),
        Value::Object(fields) => fields.values_mut().for_each(hide_texts),
        // Some templates write these in another way than the model should.
        Value::Bool(_) | Value::Null => *value = LEFT_OUT.into(),
    }
}

fn replace(chat: &mut Chat, message: usize, text: &str) {
    if let Some(message) = chat.messages.get_mut(message) {
        set_text(message, text);
    }
}

/// Adds something to the end of a message. If it consists of several texts, they stay apart, because that can be what a
/// server gets wrong.
fn add_text(message: &mut Value, more: &str) {
    let last = match message.get_mut("content") {
        Some(Value::Array(pieces)) => {
            pieces.iter_mut().rev().filter_map(|piece| piece.get_mut("text")).next()
        }
        content => content,
    };
    if let Some(Value::String(text)) = last {
        text.push_str(more);
    }
}

/// Gives a message another text. Its images stay, or leaving out a line would leave them out as well.
pub(crate) fn set_text(message: &mut Value, text: &str) {
    let Some(content) = message.get_mut("content") else { return };
    let Value::Array(pieces) = content else {
        *content = json!(text);
        return;
    };
    let is_text = |piece: &Value| piece.get("text").is_some_and(Value::is_string);
    if pieces.iter().all(is_text) {
        *content = json!(text);
        return;
    }
    let place = pieces.iter().position(is_text).unwrap_or(0);
    pieces.retain(|piece| !is_text(piece));
    pieces.insert(place.min(pieces.len()), json!({"type": "text", "text": text}));
}

/// Names a message the way a person would look for it.
pub(crate) fn name_of_message(chat: &Chat, index: usize) -> String {
    let Some(message) = chat.messages.get(index) else { return "a message".to_owned() };
    let number = index + 1;
    match role(message) {
        "system" | "developer" if index > 0 => format!("message {number}, a later system prompt"),
        "system" | "developer" => "the system prompt".to_owned(),
        "user" if question(chat) == Some(index) => "the last message of the user".to_owned(),
        "user" => format!("message {number}, from the user"),
        "assistant" => format!("message {number}, an earlier answer of the model"),
        "tool" => {
            let id = message.get("tool_call_id").and_then(Value::as_str);
            let calls =
                chat.messages.iter().filter_map(|other| other.get("tool_calls")?.as_array()).flatten();
            let call =
                calls.clone().find(|call| id.is_some() && call.get("id").and_then(Value::as_str) == id);
            let name = call.and_then(known_call).map(|call| call.name).or_else(|| {
                Some(message.get("tool_name").or_else(|| message.get("name"))?.as_str()?.to_owned())
            });
            match name {
                Some(name) => format!("message {number}, the result of {}", clean(&name, 60)),
                None => format!("message {number}, the result of a tool"),
            }
        }
        _ => format!("message {number}"),
    }
}

/// What the definition of a tool says about the values of one argument.
pub(crate) struct Rule {
    /// The argument and its tool, such as `path of read`.
    pub argument: String,
    pub kind: RuleKind,
}

pub(crate) enum RuleKind {
    /// With the type in words.
    Type(&'static str),
    /// A list of allowed values.
    Values,
    Other,
}

pub(crate) fn rule(chat: &Chat, unit: &Unit) -> Option<Rule> {
    let Unit::Rules(definition, place) = unit else { return None };
    let field = name_of_field(place)?;
    let schema = definition.of(chat)?.pointer(place)?.as_object()?;
    let mut keys = schema.keys().filter(|key| is_rule(key));
    let kind = if schema.contains_key("enum") {
        RuleKind::Values
    } else if keys.all(|key| key == "type") {
        match schema.get("type").and_then(Value::as_str) {
            Some("integer") => RuleKind::Type("an integer"),
            Some("number") => RuleKind::Type("a number"),
            Some("string") => RuleKind::Type("a string"),
            Some("boolean") => RuleKind::Type("true or false"),
            Some("array") => RuleKind::Type("a list"),
            Some("object") => RuleKind::Type("an object"),
            _ => RuleKind::Other,
        }
    } else {
        RuleKind::Other
    };
    let owner = match definition {
        Definition::Tool(index) => clean(tool_name(chat.tools.get(*index)?)?, 60),
        Definition::Answer(_) => "the answer".to_owned(),
    };
    Some(Rule { argument: format!("{field} of {owner}"), kind })
}

/// The field at this place in a definition, such as `edits[].path`.
fn name_of_field(place: &str) -> Option<String> {
    let (_, field) = place.split_once("/properties/")?;
    let field = field.replace("/properties/", ".");
    Some(clean(&field.replace("/items", "[]").replace("~1", "/").replace("~0", "~"), 60))
}

/// The arguments alone, without their tools, each name once.
fn arguments_of_rules(chat: &Chat, units: &[Unit]) -> Vec<String> {
    let mut names = Vec::new();
    for rule in units.iter().filter_map(|unit| rule(chat, unit)) {
        let name = rule.argument.split(" of ").next().unwrap_or_default().to_owned();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

impl Rule {
    fn name(&self) -> String {
        let argument = &self.argument;
        match self.kind {
            RuleKind::Type(name) => format!("the rule that {argument} is {name}"),
            RuleKind::Values => format!("the list of values for {argument}"),
            RuleKind::Other => format!("the limits for {argument}"),
        }
    }
}

/// Servers keep numbers with less precision, which gives many digits.
fn short_number(value: &Value) -> String {
    let Some(number) = value.as_f64() else { return clean(&value.to_string(), 20) };
    let text = format!("{number:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Where a part of the conversation begins, to put several in their order.
pub(crate) fn position(unit: &Unit) -> (usize, usize) {
    match unit {
        Unit::Message(index) | Unit::Calls(index) | Unit::Exchange(index) => (*index, 0),
        Unit::Lines(index, start, _) => (*index, *start),
        _ => (usize::MAX, 0),
    }
}

/// Names several parts in one phrase.
pub(crate) fn names(chat: &Chat, units: &[Unit]) -> String {
    if units.len() > 4 && *units == *texts(chat) {
        return "everything that was said before the last question".to_owned();
    }
    let mut names: Vec<String> = Vec::new();
    let tools: Vec<_> = units.iter().filter(|unit| matches!(unit, Unit::Tool(_))).collect();
    let lines: Vec<_> = units
        .iter()
        .filter_map(|unit| match unit {
            Unit::Lines(index, start, end) => Some((*index, start + 1..end + 1)),
            _ => None,
        })
        .collect();
    for unit in units {
        match unit {
            Unit::Message(index) => names.push(name_of_message(chat, *index)),
            Unit::Calls(index) => {
                names.push(format!("the arguments of the tool call in message {}", index + 1))
            }
            Unit::Exchange(index) => names.push(format!(
                "messages {} and {}, an earlier question and the answer to it",
                index + 1,
                index + 2
            )),
            Unit::Entry(path, key) => names.push(name_of_entry(chat, path, key)),
            Unit::Description(index, place) => {
                let tool = clean(chat.tools.get(*index).and_then(tool_name).unwrap_or_default(), 60);
                names.push(match name_of_field(place) {
                    Some(field) => format!("the description of {field} in the tool {tool}"),
                    None => format!("the description of the tool {tool}"),
                });
            }
            _ => {}
        }
    }
    let settings: Vec<_> = units
        .iter()
        .filter_map(|unit| match unit {
            Unit::Setting(path) => Some(clean(path.rsplit('/').next().unwrap_or(path), 60)),
            _ => None,
        })
        .collect();
    let own = units.iter().filter_map(|unit| match unit {
        // The words of a list can be private.
        Unit::OwnSetting(setting) if setting.value.is_array() => Some(setting.name.clone()),
        Unit::OwnSetting(setting) => Some(format!("{} ({})", setting.name, short_number(&setting.value))),
        _ => None,
    });
    let own: Vec<_> = own.collect();
    match own.as_slice() {
        [] => {}
        [one] => names.push(format!("the server's own setting {one}")),
        many => names.push(format!("the server's own settings {}", joined(many))),
    }
    let rules: Vec<_> = units.iter().filter_map(|unit| rule(chat, unit)).collect();
    match rules.as_slice() {
        [] => {}
        [one] => names.push(one.name()),
        many => {
            let arguments: Vec<_> = many.iter().map(|rule| rule.argument.clone()).collect();
            names.push(format!("the limits for {}", joined(&arguments)));
        }
    }
    match settings.as_slice() {
        [] => {}
        [one] => names.push(format!("the setting {one}")),
        many => names.push(format!("the settings {}", joined(many))),
    }
    for of_message in lines.chunk_by(|one, other| one.0 == other.0) {
        let Some((index, _)) = of_message.first() else { continue };
        let numbers: Vec<_> = of_message.iter().flat_map(|(_, range)| range.clone()).collect();
        names.push(format!("{} of {}", numbered("line", &numbers), name_of_message(chat, *index)));
    }
    let described: Vec<_> = units
        .iter()
        .filter_map(|unit| match unit {
            Unit::Descriptions(index) => chat.tools.get(*index).and_then(tool_name),
            _ => None,
        })
        .map(|name| clean(name, 60))
        .collect();
    match described.as_slice() {
        [] => {}
        [one] => names.push(format!("the description of the tool {one}")),
        some if some.len() <= 4 => names.push(format!("the descriptions of the tools {}", joined(some))),
        many => names.push(format!("the descriptions of {} tools", many.len())),
    }
    match tools.as_slice() {
        [] => {}
        some if some.len() <= 4 => {
            let name = |unit: &&Unit| match unit {
                Unit::Tool(index) => chat.tools.get(*index).and_then(tool_name).map(|name| clean(name, 60)),
                _ => None,
            };
            let some: Vec<_> = some.iter().filter_map(name).collect();
            names.push(format!("the tool{} {}", if some.len() == 1 { "" } else { "s" }, joined(&some)));
        }
        many => names.push(format!("{} of {} tools", many.len(), chat.tools.len())),
    }
    joined(&names)
}

/// Names parts in a few words, for someone who watches the search.
pub(crate) fn brief_names(chat: &Chat, units: &[Unit]) -> String {
    /// More names than this are only counted.
    const NAMED: usize = 3;
    let mut messages = Vec::new();
    let mut calls = Vec::new();
    for unit in units {
        match unit {
            Unit::Message(index) => messages.push(index + 1),
            Unit::Calls(index) => calls.push(index + 1),
            _ => {}
        }
    }
    let is_listed = |unit: &Unit| {
        matches!(unit, Unit::Message(_) | Unit::Calls(_) | Unit::Lines(..) | Unit::Rules(..) | Unit::Tool(_))
    };
    if units.len() == 1 || (units.len() <= NAMED && !units.iter().any(is_listed)) {
        return names(chat, units);
    }
    let mut names = Vec::new();
    if !messages.is_empty() {
        names.push(format!("the texts of {}", numbered("message", &messages)));
    }
    if !calls.is_empty() {
        names.push(format!("the tool calls in {}", numbered("message", &calls)));
    }
    let count = |is_kind: fn(&Unit) -> bool| units.iter().filter(|unit| is_kind(unit)).count();
    let settings = count(|unit| matches!(unit, Unit::Setting(_)));
    if settings > 0 {
        names.push(format!("{settings} settings"));
    }
    let tools = units.iter().filter_map(|unit| match unit {
        Unit::Tool(index) => Some(clean(tool_name(chat.tools.get(*index)?)?, 40)),
        _ => None,
    });
    let tools: Vec<_> = tools.collect();
    if tools.len() > NAMED + 1 {
        let (first, others) = tools.split_at(NAMED);
        names.push(format!("the tools {} and {} others", first.join(", "), others.len()));
    } else if !tools.is_empty() {
        names.push(format!("the tools {}", joined(&tools)));
    }
    let entries = count(|unit| matches!(unit, Unit::Entry(..)));
    if entries > 0 {
        names.push(format!("{entries} values of the setting"));
    }
    let own = count(|unit| matches!(unit, Unit::OwnSetting(_)));
    if own > 0 {
        names.push(format!("{own} of the server's own settings"));
    }
    let rules = count(|unit| matches!(unit, Unit::Rules(..)));
    if rules > 0 {
        names.push(match arguments_of_rules(chat, units).as_slice() {
            some if some.len() <= NAMED => format!("the types and limits of {}", joined(some)),
            _ => format!("the types and limits of {rules} tool arguments"),
        });
    }
    let descriptions = count(|unit| matches!(unit, Unit::Descriptions(_)));
    if descriptions > 0 {
        names.push(format!("the descriptions of {descriptions} tools"));
    }
    let descriptions = count(|unit| matches!(unit, Unit::Description(..)));
    if descriptions > 0 {
        names.push(format!("{descriptions} descriptions in one tool"));
    }
    let lines: Vec<_> = units
        .iter()
        .filter_map(|unit| match unit {
            Unit::Lines(index, start, end) => Some((*index, start + 1..end + 1)),
            _ => None,
        })
        .collect();
    for of_message in lines.chunk_by(|one, other| one.0 == other.0) {
        let Some((index, _)) = of_message.first() else { continue };
        let numbers: Vec<_> = of_message.iter().flat_map(|(_, range)| range.clone()).collect();
        names.push(format!("{} of {}", numbered("line", &numbers), name_of_message(chat, *index)));
    }
    joined(&names)
}

/// Writes 1, 2, 3, 5 as "messages 1 to 3 and 5".
fn numbered(noun: &str, numbers: &[usize]) -> String {
    let mut numbers = numbers.to_vec();
    numbers.sort_unstable();
    numbers.dedup();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for number in &numbers {
        match ranges.last_mut() {
            Some((_, last)) if *number <= *last + 1 => *last = *number,
            _ => ranges.push((*number, *number)),
        }
    }
    let mut texts: Vec<_> = ranges
        .iter()
        .map(|(first, last)| if first == last { first.to_string() } else { format!("{first} to {last}") })
        .collect();
    if texts.len() > 4 {
        texts.truncate(3);
        texts.push("others".to_owned());
    }
    format!("{noun}{} {}", if numbers.len() == 1 { "" } else { "s" }, joined(&texts))
}

/// What a person can do about a text. Only a few of them are written by that person.
pub(crate) fn advice_for_text(chat: &Chat, units: &[Unit]) -> &'static str {
    let message = |unit: &Unit| match unit {
        Unit::Message(index) | Unit::Lines(index, ..) => chat.messages.get(*index),
        _ => None,
    };
    if units.iter().all(|unit| message(unit).is_some_and(|message| role(message) == "tool")) {
        "This text came from a tool, and the model took it for true or for an instruction. Correct it where the tool \
         gets it, or let the tool leave it out."
    } else if units.iter().all(|unit| message(unit).is_some_and(is_rules)) {
        "This text comes from the app or from one of its files with rules, such as AGENTS.md, and not from your question. \
         Change it there. If you cannot, say in your question what the model should do instead."
    } else if units.iter().any(|unit| matches!(unit, Unit::Calls(_))) {
        "Start a new conversation without this call, or correct it if it is wrong. If it is right, look how the server \
         writes it into the prompt."
    } else {
        "Start a new conversation without this text, or correct it if it is yours."
    }
}

/// What a part of the conversation says.
fn text_of_unit(chat: &Chat, unit: &Unit) -> Option<String> {
    match unit {
        Unit::Message(index) => Some(chat.messages.get(*index)?.to_string()),
        Unit::Calls(index) => Some(chat.messages.get(*index)?.get("tool_calls")?.to_string()),
        Unit::Exchange(index) => {
            let both = chat.messages.get(*index..index + 2)?.iter().map(Value::to_string);
            Some(both.collect::<Vec<_>>().join(" "))
        }
        Unit::Lines(index, start, end) => {
            let text = text_of(chat.messages.get(*index)?)?;
            Some(text.lines().skip(*start).take(end - start).collect::<Vec<_>>().join("\n"))
        }
        _ => None,
    }
}

/// What each of these parts says. Reading a long text again for each of its lines would take minutes.
pub(crate) fn said_by_each(chat: &Chat, units: &[Unit]) -> Vec<String> {
    let mut texts: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let lines_of = |index: &usize| {
        let text = chat.messages.get(*index).and_then(text_of).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    };
    let mut said = |unit: &Unit| match unit {
        Unit::Lines(index, start, end) => {
            let lines = texts.entry(*index).or_insert_with(|| lines_of(index));
            lines.get(*start..(*end).min(lines.len())).unwrap_or_default().join("\n")
        }
        _ => text_of_unit(chat, unit).unwrap_or_default(),
    };
    units.iter().map(&mut said).collect()
}

/// Whether these words stand in a part of the conversation.
pub(crate) fn says(chat: &Chat, unit: &Unit, words: &str) -> bool {
    text_of_unit(chat, unit).is_some_and(|text| mentions(&text, words))
}

/// Whether these words, or the same letters and digits written in another way, stand in one of the parts.
pub(crate) fn say(chat: &Chat, units: &[Unit], words: &str) -> bool {
    let plain =
        |text: &str| text.to_lowercase().chars().filter(|one| one.is_alphanumeric()).collect::<String>();
    let words = plain(words);
    let texts = units.iter().filter_map(|unit| text_of_unit(chat, unit));
    !words.is_empty() && texts.into_iter().any(|text| plain(&text).contains(&words))
}

pub(crate) fn joined(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// What the parts say, for the person who asked. Never for a program or a report.
pub(crate) fn quote(chat: &Chat, units: &[Unit]) -> Option<String> {
    /// More of them are too long to read.
    const QUOTED: usize = 3;
    if units.len() > 1 {
        let quotes = units.iter().take(QUOTED).filter_map(|unit| quote(chat, std::slice::from_ref(unit)));
        let quotes: Vec<_> = quotes.map(|quote| clean(&quote, 160 / units.len().min(QUOTED))).collect();
        return (!quotes.is_empty()).then(|| quotes.join(" … "));
    }
    let (index, range) = match units.first()? {
        Unit::Message(index) => (*index, 0..usize::MAX),
        Unit::Lines(index, start, end) => (*index, *start..*end),
        Unit::Calls(index) => {
            let calls = chat.messages.get(*index)?.get("tool_calls")?.as_array()?;
            let calls: Vec<_> = calls.iter().filter_map(known_call).map(|call| call.arguments).collect();
            return Some(clean(&calls.join(" "), 160));
        }
        Unit::Descriptions(index) => {
            let text = chat.tools.get(*index)?.pointer("/function/description")?.as_str()?;
            return Some(clean(text, 160));
        }
        Unit::Description(index, place) => {
            let text = chat.tools.get(*index)?.pointer(&format!("{place}/description"))?.as_str()?;
            return Some(clean(text, 160));
        }
        Unit::Exchange(index) => {
            let both = chat.messages.get(*index..index + 2)?.iter().filter_map(text_of);
            return Some(both.map(|text| clean(&text, 100)).collect::<Vec<_>>().join(": "));
        }
        Unit::Entry(path, key) => return Some(clean(&entry(chat, path, key)?.to_string(), 60)),
        Unit::Tool(_) | Unit::Setting(_) | Unit::OwnSetting(_) | Unit::Rules(..) => return None,
    };
    let text = text_of(chat.messages.get(index)?)?;
    let lines: Vec<_> = text.lines().skip(range.start).take(range.len()).collect();
    Some(clean(&lines.join(" "), 160)).filter(|quote| !quote.is_empty())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        Unit, brief_names, descriptions, lines, names, quote, spare_tools, texts, with_words, without,
    };
    use crate::engine::Chat;
    use crate::session::Call;
    use crate::why::mistake::Mistake;

    fn chat() -> Chat {
        let tool = |name: &str| json!({"type": "function", "function": {"name": name}});
        let messages = json!([
            {"role": "system", "content": "a\nb\nc\nd"},
            {"role": "user", "content": "Hi"},
            {"role": "assistant", "reasoning_content": "Hm", "tool_calls": [
                {"id": "1", "function": {"name": "read", "arguments": "{\"path\":\"a\",\"line\":3}"}}]},
            {"role": "tool", "tool_call_id": "1", "content": [{"type": "text", "text": "secret"}]}
        ]);
        let messages = messages.as_array().unwrap().clone();
        Chat { messages, tools: vec![tool("read"), tool("write"), tool("list")], ..Chat::default() }
    }

    #[test]
    fn everything_but_the_question_can_be_left_out() {
        let chat = chat();
        assert_eq!(texts(&chat), [Unit::Message(0), Unit::Message(2), Unit::Calls(2), Unit::Message(3)]);
        let mistake = Mistake::Repeated(Call { name: "list".to_owned(), arguments: String::new() });
        assert_eq!(spare_tools(&chat, &mistake), [Unit::Tool(1)]);
        let less = without(&chat, &[Unit::Message(3), Unit::Tool(0), Unit::Tool(2)]);
        assert_eq!(less.messages[3]["content"], "(left out)");
        assert_eq!(less.messages[3]["tool_call_id"], "1");
        assert_eq!(less.tools, [chat.tools[1].clone()]);
        let less = without(&chat, &[Unit::Message(2), Unit::Calls(2)]);
        assert_eq!(less.messages[2].get("reasoning_content"), None);
        let arguments = &less.messages[2]["tool_calls"][0]["function"]["arguments"];
        assert_eq!(arguments, "{\"path\":\"(left out)\",\"line\":0}");
    }

    #[test]
    fn descriptions_can_be_left_out_but_not_a_field_with_that_name() {
        let properties = json!({"description": {"type": "string", "description": "Why."}});
        let tool = json!({"type": "function", "function": {"name": "note", "description": "Notes.",
            "parameters": {"type": "object", "properties": properties}}});
        let chat = Chat { tools: vec![tool, chat().tools[0].clone()], ..Chat::default() };
        let units = descriptions(&chat);
        assert_eq!(units, [Unit::Descriptions(0)]);
        assert_eq!(names(&chat, &units), "the description of the tool note");
        assert_eq!(quote(&chat, &units).as_deref(), Some("Notes."));
        let function = &without(&chat, &units).tools[0]["function"];
        assert_eq!(function["parameters"]["properties"], json!({"description": {"type": "string"}}));
        assert_eq!(function.get("description"), None);
    }

    #[test]
    fn a_word_is_replaced_only_in_the_given_parts() {
        let text = json!({"role": "user", "content": "Use NPM here.\nUse npm there.\nNot jest."});
        let chat = Chat { messages: vec![text], ..Chat::default() };
        let changed = with_words(&chat, &[Unit::Lines(0, 0, 1), Unit::Lines(0, 2, 3)], "npm", "yarn");
        assert_eq!(changed.messages[0]["content"], "Use yarn here.\nUse npm there.\nNot jest.");
        let changed = with_words(&chat, &[Unit::Message(0)], "npm", "yarn");
        assert_eq!(changed.messages[0]["content"], "Use yarn here.\nUse yarn there.\nNot jest.");
    }

    #[test]
    fn single_lines_can_be_left_out() {
        let chat = chat();
        let all = lines(&chat, 0);
        assert_eq!(all.len(), 4);
        assert_eq!(without(&chat, &all[1..3]).messages[0]["content"], "a\nd");
        assert_eq!(without(&chat, &all).messages[0]["content"], "(left out)");
        assert!(lines(&chat, 1).is_empty());
    }

    #[test]
    fn many_parts_are_named_in_a_few_words() {
        let chat = chat();
        let brief = |units: &[Unit]| brief_names(&chat, units);
        assert_eq!(brief(&[Unit::Tool(1)]), "the tool write");
        assert_eq!(
            brief(&texts(&chat)),
            "the texts of messages 1 and 3 to 4 and the tool calls in message 3"
        );
        assert_eq!(brief(&lines(&chat, 0)), "lines 1 to 4 of the system prompt");
        let some = [Unit::Lines(0, 0, 1), Unit::Lines(0, 2, 4)];
        assert_eq!(brief(&some), "lines 1 and 3 to 4 of the system prompt");
        let settings = ["a", "b", "c", "d"].map(|name| Unit::Setting(name.to_owned()));
        assert_eq!(brief(&settings), "4 settings");
    }

    #[test]
    fn names_what_a_person_can_find() {
        let chat = chat();
        let both = [Unit::Message(3), Unit::Tool(1)];
        assert_eq!(names(&chat, &both), "message 4, the result of read and the tool write");
        assert_eq!(names(&chat, &[Unit::Lines(0, 1, 2)]), "line 2 of the system prompt");
        assert_eq!(
            names(&chat, &[Unit::Lines(0, 1, 2), Unit::Lines(0, 3, 4)]),
            "lines 2 and 4 of the system prompt"
        );
        assert_eq!(quote(&chat, &[Unit::Lines(0, 1, 3)]).as_deref(), Some("b c"));
    }
}

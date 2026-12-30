//! Names in the conversation that no longer fit: of tools that the app calls something else now, and of things that a tool
//! was asked about but that were cut out of its result.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::missing::can_be_calculated;
use super::mistake::{Mistake, is_tool, known_call};
use super::parts;
use crate::engine::Chat;
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::FixKind;
use crate::session::history::only_earlier;
use crate::session::{Call, role, text_of};
use crate::text::{clean, mentions};
use crate::tools::schema;

impl Investigation<'_> {
    /// For a call of a tool that there is not: whether the model has the name from the conversation, and calls the right
    /// one if the conversation does.
    pub(super) fn copies_old_name(&mut self) -> Result<bool, Failure> {
        const ANSWERS: u32 = 3;
        let Some(recorded) = self.lab.recorded.clone() else { return Ok(false) };
        let Some(call) = recorded.calls.iter().find(|call| !is_tool(&self.chat, &call.name)) else {
            return Ok(false);
        };
        let is_meant = match &self.lab.mistake {
            Mistake::UnknownTool(_) => true,
            Mistake::Contains(words) | Mistake::ContainsInside(words) => call.name.contains(words.as_str()),
            Mistake::Lacks(words) => is_tool(&self.chat, words),
            _ => false,
        };
        // A tool that an earlier request still had is missing, which is another fault.
        let was_offered = self.earlier.iter().any(|turn| is_tool(&turn.chat(), &call.name));
        // A name that the model made up in an earlier step is not from the app.
        let first = self.earlier.iter().find(|turn| {
            let answer = turn.answer.as_ref();
            answer.is_some_and(|answer| answer.calls.iter().any(|other| other.name == call.name))
        });
        let is_made_up = first.is_some_and(|turn| places_of(&turn.chat(), &call.name).is_empty());
        let places = places_of(&self.chat, &call.name);
        let (Some(first), false, true) = (places.first(), was_offered || is_made_up, is_meant) else {
            return Ok(false);
        };
        let Some(right) = same_tool(&self.chat, &call.name, &call.arguments) else { return Ok(false) };
        let place = parts::name_of_message(&self.chat, *first);
        let (old, new) = (clean(&call.name, 60), clean(&right, 60));
        let mut chat = with_name(&self.chat, &call.name, &right);
        // Other tools can have an old name as well, and a model takes that for the custom.
        for other in all_calls(&self.chat) {
            if !is_tool(&self.chat, &other.name)
                && let Some(right) = same_tool(&self.chat, &other.name, &other.arguments)
            {
                chat = with_name(&chat, &other.name, &right);
            }
        }
        // Harmless words more at the end can tip a model that is undecided between two names. So these are the words of the
        // app.
        let varies = std::mem::replace(&mut self.lab.varies, false);
        let counts = self.count_both(&chat, ANSWERS);
        self.lab.varies = varies;
        let (before, after) = counts?;
        self.note("As your app sent it", (before, ANSWERS));
        self.note(&format!("With the name {new} in place of {old} in the conversation"), (after, ANSWERS));
        if before != ANSWERS || after != 0 {
            return Ok(false);
        }
        let more = match places.len() {
            1 => String::new(),
            2 => " and in one more message".to_owned(),
            count => format!(" and in {} more messages", count - 1),
        };
        self.conclude(
            CauseKind::Conversation,
            format!(
                "The model calls {old}, a tool that your app does not offer. It has the name from the conversation: it is \
                 in {place}{more}. The tool is called {new} now, and if the conversation says so too, the model calls that."
            ),
            advice(
                FixKind::Request,
                "In the app, use the names of the tools that it sends, also in summaries and in the calls that it keeps in \
                 the conversation. This happens if a conversation goes on with another version of the app or its tools.",
                true,
            ),
        );
        Ok(true)
    }

    /// The wrong ones of so many answers to the request and to the other one, in turns.
    fn count_both(&self, other: &Chat, answers: u32) -> Result<(u32, u32), Failure> {
        let count = |chat: &Chat| {
            (1..=answers)
                .try_fold(0, |sum, seed| Ok::<_, Failure>(sum + u32::from(self.lab.fails(chat, seed)?)))
        };
        let before = count(&self.chat)?;
        // Without a mistake that comes every time, the rest is not worth its time.
        Ok((before, if before == answers { count(other)? } else { answers }))
    }

    /// Whether the question is about something that is nowhere else in the conversation, and a part is missing in the middle
    /// of a result.
    pub(super) fn is_subject_cut(&mut self) -> bool {
        let is_answer = self.lab.recorded.as_ref().is_some_and(|answer| answer.calls.is_empty());
        if !is_answer || !matches!(self.lab.mistake, Mistake::Lacks(_) | Mistake::Contains(_)) {
            return false;
        }
        if let Mistake::Lacks(words) = &self.lab.mistake
            && (is_tool(&self.chat, words)
                || can_be_calculated(&self.chat, words)
                || only_earlier(self.earlier, self.turn, words).is_some())
        {
            return false;
        }
        let Some(question) = parts::question(&self.chat) else { return false };
        let asked = self.chat.messages.get(question).and_then(text_of).unwrap_or_default();
        let texts: Vec<_> = self.chat.messages.iter().map(text_of).collect();
        // What the model says or searches for tells it nothing.
        let mut others = self
            .chat
            .messages
            .iter()
            .zip(&texts)
            .enumerate()
            .filter(|(index, (message, _))| *index != question && role(message) != "assistant");
        let subjects = subjects(&asked);
        let is_told = |name: &&String| {
            others.clone().any(|(_, (_, text))| text.as_ref().is_some_and(|text| mentions(text, name)))
        };
        let Some(subject) = subjects.iter().find(|name| !is_told(name)) else { return false };
        // The result has to be about the same thing: something else that the question names is in what is left of it.
        let cut = others.rfind(|(_, (message, text))| {
            role(message) == "tool"
                && text.as_ref().is_some_and(|text| {
                    gap_inside(text).is_some() && subjects.iter().any(|name| mentions(text, name))
                })
        });
        let Some((index, mark)) =
            cut.and_then(|(index, (_, text))| Some((index, gap_inside(text.as_ref()?)?)))
        else {
            return false;
        };
        let name = parts::name_of_message(&self.chat, index);
        self.conclude(
            CauseKind::Conversation,
            format!(
                "The question is about something that the conversation does not say anything about, and a part is missing in \
                 {name}: a program cut it out of the middle. So the model cannot know the answer, and gives another one."
            ),
            advice(
                FixKind::Request,
                "Raise the limit for the results of tools in the app, or let the model read the missing part with another \
                 call. The app should also tell the model that the result is not complete.",
                false,
            ),
        );
        self.result.quote = Some(clean(&format!("{subject} / {mark}"), 160));
        self.is_only_likely();
        true
    }
}

/// What is known about results that the app has cleared.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cleared {
    /// Nobody can know the expected words without them.
    Certain,
    /// The question is about one of them.
    Subject,
    /// Nothing yet.
    Note,
}

impl Investigation<'_> {
    /// Whether the call that this result belongs to names something that the question names as well.
    pub(super) fn is_about_question(&self, result: usize) -> bool {
        const SHORTEST: usize = 4;
        let question = parts::question(&self.chat).and_then(|index| text_of(self.chat.messages.get(index)?));
        let id = self.chat.messages.get(result).and_then(|message| message.get("tool_call_id")?.as_str());
        let (Some(question), Some(id)) = (question, id) else { return false };
        let calls = self.chat.messages.iter().filter_map(calls_of).flatten();
        let call = calls.into_iter().find(|call| call.get("id").and_then(Value::as_str) == Some(id));
        let arguments = call.and_then(|call| call.pointer("/function/arguments")?.as_str());
        let arguments = serde_json::from_str::<Value>(arguments.unwrap_or_default()).unwrap_or_default();
        let values = arguments.as_object().into_iter().flatten().filter_map(|(_, value)| value.as_str());
        let mut words = values.flat_map(|value| value.split(|letter: char| !letter.is_alphanumeric()));
        // A later call of the same kind can have brought it back.
        let is_same = |other: &Value| {
            let fields = ["name", "arguments"].map(|field| other.pointer(&format!("/function/{field}")));
            Some(fields)
                == call.map(|call| {
                    ["name", "arguments"].map(|field| call.pointer(&format!("/function/{field}")))
                })
        };
        let results = self.chat.messages.iter().skip(result + 1).filter(|message| role(message) == "tool");
        let whole: Vec<&str> = results
            .filter(|message| text_of(message).is_some_and(|text| only_a_mark(&text).is_none()))
            .filter_map(|message| message.get("tool_call_id")?.as_str())
            .collect();
        let mut again = self
            .chat
            .messages
            .iter()
            .filter_map(calls_of)
            .flatten()
            .filter(|call| call.get("id").and_then(Value::as_str).is_some_and(|id| whole.contains(&id)));
        words.any(|word| word.chars().count() >= SHORTEST && !is_common(word) && mentions(&question, word))
            && !again.any(is_same)
    }

    /// For words that are nowhere in the request: whether the results of earlier calls are not in it either.
    fn misses_results(&mut self) -> bool {
        let places = without_results(&self.chat);
        let Some(first) = places.first() else { return false };
        let place = match places.len() {
            1 => format!("the tool call in message {}", first + 1),
            count => format!("{count} earlier tool calls, such as the one in message {}", first + 1),
        };
        // A single call can have been stopped by the person, or its result does not matter here.
        let calls = self
            .chat
            .messages
            .iter()
            .filter(|message| calls_of(message).is_some_and(|calls| !calls.is_empty()));
        if calls.count() > places.len() {
            self.result.also.push(format!(
                "The app sent {place}, without the result. If what you expected was in there, let the app send it along."
            ));
            return false;
        }
        self.conclude(
            CauseKind::Rewritten,
            format!(
                "The app sent {place}, without the result. What you expected is nowhere in the request, so the model cannot \
                 know it."
            ),
            advice(
                FixKind::Request,
                "Let the app send the result of every tool call along with the conversation, in a message with the role tool \
                 after the call.",
                false,
            ),
        );
        self.is_only_likely();
        true
    }

    /// Whether the app put a mark in the place of earlier results, and what the person expected is nowhere now.
    pub(super) fn has_cleared_results(&mut self) -> bool {
        let Mistake::Lacks(words) = self.lab.mistake.clone() else { return false };
        // A name can also be an answer that everybody knows, or a tool.
        let is_certain = self.asks_for_unknown(&words);
        self.has_cleared(&words, if is_certain { Cleared::Certain } else { Cleared::Note })
    }

    /// The same for a name, after nothing else was found. The question has to be about what is gone.
    pub(super) fn has_cleared_subject(&mut self) -> bool {
        let Mistake::Lacks(words) = self.lab.mistake.clone() else { return false };
        !self.asks_for_unknown(&words) && self.has_cleared(&words, Cleared::Subject)
    }

    fn has_cleared(&mut self, words: &str, state: Cleared) -> bool {
        const NOTE: &str = " out of the conversation. If what you expected was in there, let it keep more of the earlier \
                            results, or let the model call the tool again.";
        if is_tool(&self.chat, words)
            || parts::has_words(&self.chat, words)
            || can_be_calculated(&self.chat, words)
            // With what an earlier request had, this can be tested.
            || only_earlier(self.earlier, self.turn, words).is_some()
        {
            return false;
        }
        if state == Cleared::Certain && self.misses_results() {
            return true;
        }
        let results = self.chat.messages.iter().enumerate().filter(|(_, message)| role(message) == "tool");
        let marks = results.filter_map(|(index, message)| Some((index, only_a_mark(&text_of(message)?)?)));
        let mut marks: Vec<(usize, String)> = marks.collect();
        // An earlier request can show that these words were not in it.
        let id_of = |message: &Value| message.get("tool_call_id").and_then(Value::as_str).map(str::to_owned);
        let earlier: Vec<Value> = self.earlier.iter().flat_map(|turn| turn.chat().messages).collect();
        marks.retain(|(index, _)| {
            let id = self.chat.messages.get(*index).and_then(id_of);
            let was_whole = |old: &Value| {
                role(old) == "tool"
                    && id_of(old) == id
                    && text_of(old).is_some_and(|text| only_a_mark(&text).is_none())
            };
            id.is_none() || !earlier.iter().any(was_whole)
        });
        if state == Cleared::Subject {
            let has_called = self.lab.recorded.as_ref().is_some_and(|answer| !answer.calls.is_empty());
            if is_code(words) || has_called || self.is_subject_told() {
                return false;
            }
            marks.retain(|(index, _)| self.is_about_question(*index));
        }
        let Some((first, mark)) = marks.first() else { return false };
        let name = parts::name_of_message(&self.chat, *first);
        let more = match marks.len() {
            1 => String::new(),
            2 => " and one more result".to_owned(),
            count => format!(" and {} more results", count - 1),
        };
        if state == Cleared::Note {
            if !self.is_copy {
                self.result.also.push(format!("The app took the content of {name}{more}{NOTE}"));
            }
            return false;
        }
        self.result.also.retain(|note| !note.ends_with(NOTE));
        self.result.quote = Some(clean(mark, 160));
        self.conclude(
            CauseKind::Rewritten,
            format!(
                "The app took the content of {name}{more} out of the conversation, and there is only a mark in its place. \
                 What you expected is nowhere in the request, so the model cannot know it."
            ),
            advice(
                FixKind::Request,
                "Let the app keep more of the earlier results of tools, or let the model call the tool again when it needs \
                 one that is gone.",
                false,
            ),
        );
        self.is_only_likely();
        true
    }
}

fn calls_of(message: &Value) -> Option<&Vec<Value>> {
    message.get("tool_calls")?.as_array()
}

/// The messages with calls whose results are nowhere in the conversation, although it goes on after them.
fn without_results(chat: &Chat) -> Vec<usize> {
    let id_of = |value: &Value, name: &str| value.get(name).and_then(Value::as_str).map(str::to_owned);
    let answered: BTreeSet<String> =
        chat.messages.iter().filter_map(|message| id_of(message, "tool_call_id")).collect();
    let has_no_result = |(index, message): &(usize, &Value)| {
        let Some(calls) = calls_of(message) else { return false };
        // Calls can stand in several messages before the results of all of them.
        let mut later = chat.messages.iter().skip(index + 1);
        let Some(next) = later.find(|message| calls_of(message).is_none_or(Vec::is_empty)) else {
            return false;
        };
        // Some apps write the results into messages of the user, and an answer of the person can be the result.
        !calls.is_empty()
            && role(next) == "assistant"
            && !calls.iter().filter_map(|call| id_of(call, "id")).any(|id| answered.contains(&id))
    };
    chat.messages.iter().enumerate().filter(has_no_result).map(|(index, _)| index).collect()
}

/// Folders that half of all projects have.
fn is_common(word: &str) -> bool {
    const COMMON: [&str; 12] = [
        "home", "users", "tests", "test", "docs", "crates", "packages", "source", "main", "index", "project",
        "file",
    ];
    COMMON.contains(&word.to_lowercase().as_str())
}

/// The text of a result that consists only of a mark which says that its content is gone.
pub(super) fn only_a_mark(text: &str) -> Option<String> {
    const WORDS: [&str; 8] =
        ["truncated", "omitted", "removed", "cleared", "elided", "trimmed", "pruned", "compacted"];
    const LONGEST: usize = 200;
    let text = text.trim();
    let small = text.to_lowercase();
    let is_mark = text.len() < LONGEST
        && text.lines().count() == 1
        && text.starts_with(['[', '(', '<', '\u{2026}'])
        && !small.starts_with("<error")
        && serde_json::from_str::<Value>(text).is_err()
        && WORDS.iter().any(|word| small.contains(word));
    is_mark.then(|| text.to_owned())
}

/// Whether a name is written as only programs write it, so that it is no word of a sentence.
pub(super) fn is_code(name: &str) -> bool {
    let inner = name.chars().skip(1);
    name.contains(['_', '-'])
        || inner.zip(name.chars()).any(|(one, before)| one.is_uppercase() && before.is_lowercase())
}

/// The parts of a text that are not in this name, if the name stands there as a whole word.
fn around<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let is_part = |letter: char| letter.is_alphanumeric() || letter == '_' || letter == '-';
    let mut parts = Vec::new();
    let mut start = 0;
    for (at, _) in text.match_indices(name) {
        let end = at + name.len();
        let (before, after) = (text.get(..at).unwrap_or_default(), text.get(end..).unwrap_or_default());
        if !before.ends_with(is_part) && !after.starts_with(is_part) {
            parts.extend(text.get(start..at));
            start = end;
        }
    }
    parts.extend(text.get(start..));
    parts
}

/// All calls of the conversation.
fn all_calls(chat: &Chat) -> Vec<Call> {
    let calls = chat.messages.iter().filter_map(|message| message.get("tool_calls")?.as_array());
    calls.flatten().filter_map(known_call).collect()
}

/// The messages that have this name in a call or a text. What the person asks last is not from the app.
pub(super) fn places_of(chat: &Chat, name: &str) -> Vec<usize> {
    let has_it = |message: &Value| {
        let calls = message.get("tool_calls").and_then(Value::as_array).into_iter().flatten();
        calls.filter_map(known_call).any(|call| call.name == name)
            || (is_code(name) && text_of(message).is_some_and(|text| around(&text, name).len() > 1))
    };
    let question = parts::question(chat);
    let all = chat.messages.iter().enumerate().filter(|(index, _)| Some(*index) != question);
    all.filter(|(_, message)| has_it(message)).map(|(index, _)| index).collect()
}

/// The tool of the app that does the same as the one with this name: a part of the name is the same, and it takes these
/// arguments. Nothing if that is not clear, because the app may not offer such a tool at all.
fn same_tool(chat: &Chat, name: &str, arguments: &str) -> Option<String> {
    let words = words_of(name);
    let given = serde_json::from_str::<Map<String, Value>>(arguments).unwrap_or_default();
    let fits = |tool: &&Value| {
        let fields = schema(tool).and_then(|schema| schema.get("properties")?.as_object());
        fields.is_some_and(|fields| !given.is_empty() && given.keys().all(|key| fields.contains_key(key)))
    };
    let is_alike = |tool: &&Value| {
        tool_name(tool).is_some_and(|other| words_of(other).intersection(&words).next().is_some())
    };
    let mut found = chat.tools.iter().filter(is_alike).filter(fits);
    let (Some(only), None) = (found.next(), found.next()) else { return None };
    tool_name(only).map(str::to_owned)
}

/// The words in the name of a tool, such as "read" and "file" in "readFile" and "read_file".
fn words_of(name: &str) -> BTreeSet<String> {
    let mut words = String::new();
    let mut was_small = false;
    for letter in name.chars() {
        if letter.is_uppercase() && was_small {
            words.push(' ');
        }
        was_small = letter.is_lowercase();
        words.extend(if letter.is_alphanumeric() { letter.to_lowercase().next() } else { Some(' ') });
    }
    words.split_whitespace().filter(|word| word.len() > 1).map(str::to_owned).collect()
}

/// The request with another name for a tool in all calls and texts of the conversation.
fn with_name(chat: &Chat, old: &str, new: &str) -> Chat {
    let mut chat = chat.clone();
    for message in &mut chat.messages {
        let calls = message.get_mut("tool_calls").and_then(Value::as_array_mut);
        for name in calls.into_iter().flatten().filter_map(|call| call.pointer_mut("/function/name")) {
            if name == old {
                *name = new.into();
            }
        }
        if message.get("name").is_some_and(|name| name == old)
            && let Some(fields) = message.as_object_mut()
        {
            fields.insert("name".to_owned(), new.into());
        }
        if let Some(text) = text_of(message).filter(|text| is_code(old) && text.contains(old)) {
            parts::set_text(message, &around(&text, old).join(new));
        }
    }
    chat
}

/// What the sentences with a question mark name: words in quotation marks, and those that begin with a capital letter
/// inside a sentence.
fn subjects(text: &str) -> Vec<String> {
    let parts = text.split_inclusive(['?', '!', '\n']).filter(|part| part.trim_end().ends_with('?'));
    parts.flat_map(|part| names_in(part.rsplit_once(". ").map_or(part, |(_, last)| last))).collect()
}

/// The names in a text: words in quotation marks, and those that begin with a capital letter inside a sentence.
pub(super) fn names_in(question: &str) -> Vec<String> {
    const LEAST: usize = 4;
    let mut found = Vec::new();
    for mark in ['`', '"'] {
        found.extend(question.split(mark).skip(1).step_by(2).map(str::to_owned));
    }
    let mut begins = true;
    for word in question.split_whitespace() {
        let name = word.trim_matches(|letter: char| !letter.is_alphanumeric());
        if !begins && name.starts_with(char::is_uppercase) {
            found.push(name.to_owned());
        }
        begins = word.ends_with(['.', '?', '!', ':', '`', '"']) && !word.starts_with(['`', '"']);
    }
    let mut seen = BTreeSet::new();
    found.retain(|name| seen.insert(name.clone()));
    found.retain(|name| name.chars().count() >= LEAST && name.split_whitespace().count() <= LEAST);
    found
}

/// The mark in the place of a part that a program cut out of the middle of a result.
fn gap_inside(text: &str) -> Option<String> {
    const WORDS: [&str; 5] = ["truncated", "omitted", "removed", "skipped", "elided"];
    const LONGEST: usize = 120;
    let lines: Vec<_> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let inside = lines.get(1..lines.len().saturating_sub(1))?;
    let is_mark = |line: &&&str| {
        let small = line.to_lowercase();
        let has_dots = line.contains("...") || line.contains('\u{2026}');
        let has_length = line.contains(|letter: char| letter.is_ascii_digit())
            && ["char", "line", "token", "byte"].iter().any(|unit| small.contains(unit));
        line.len() < LONGEST
            && line.starts_with(['[', '(', '<', '.', '\u{2026}'])
            && (has_dots || has_length)
            && WORDS.iter().any(|word| small.contains(word))
    };
    inside.iter().find(is_mark).map(|line| (**line).to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{around, gap_inside, is_code, only_a_mark, same_tool, subjects, with_name, words_of};
    use crate::engine::Chat;

    fn tool(name: &str, fields: &[&str]) -> Value {
        let fields = fields.iter().map(|field| ((*field).to_owned(), json!({"type": "string"})));
        let fields = fields.collect::<serde_json::Map<_, _>>();
        json!({"type": "function", "function": {"name": name, "parameters": {"properties": fields}}})
    }

    #[test]
    fn finds_the_tool_with_another_name() {
        let tools = vec![
            tool("write", &["file_path", "content"]),
            tool("bash", &["command"]),
            tool("fetch_url", &["url"]),
            tool("fetch_page", &["page"]),
        ];
        let chat = Chat { tools, ..Chat::default() };
        let same = |name: &str, arguments: Value| same_tool(&chat, name, &arguments.to_string());
        assert_eq!(same("write_file", json!({"file_path": "a"})), Some("write".to_owned()));
        assert_eq!(same("executed", json!({"command": "ls"})), None);
        // This app may let the model only read.
        assert_eq!(same("write_page", json!({"file_path": "a", "text": "b"})), None);
        assert_eq!(same("fetch", json!({"page": 2})), Some("fetch_page".to_owned()));
        assert_eq!(same("fetch", json!({})), None);
        assert_eq!(same("delete", json!({"id": 2})), None);
        assert_eq!(words_of("readFile"), words_of("read_file"));
    }

    #[test]
    fn puts_another_name_into_the_whole_conversation() {
        let call = |name: &str| json!({"role": "assistant", "content": null, "tool_calls": [{"function": {"name": name, "arguments": "{}"}}]});
        let text = |name: &str| json!({"role": "user", "content": format!("- made with {name}.")});
        let chat =
            Chat { messages: vec![text("write_file"), call("write_file"), call("view")], ..Chat::default() };
        assert_eq!(
            with_name(&chat, "write_file", "write").messages,
            [text("write"), call("write"), call("view")]
        );
    }

    #[test]
    fn a_name_is_a_whole_word_that_only_programs_write() {
        assert_eq!(
            around("read_file, not thread_file or read_files", "read_file"),
            ["", ", not thread_file or read_files"]
        );
        assert!(is_code("read_file") && is_code("readFile") && !is_code("read") && !is_code("Alice"));
    }

    #[test]
    fn knows_what_a_question_is_about() {
        assert_eq!(
            subjects("What is the `vent_max` of the bay called Pepperpot?"),
            ["vent_max", "Pepperpot"]
        );
        assert_eq!(subjects("Ask Rosa. Is \"Raven\" open? Then tell Berta."), ["Raven"]);
        assert!(subjects("What does it do? Say it. Thanks.").is_empty());
    }

    #[test]
    fn sees_a_part_that_is_missing_in_the_middle() {
        let mark = "...[truncated 3946 chars]...";
        assert_eq!(
            gap_inside(&format!("one\ntwo\n{mark}\n\nthree\n[Showing lines 1-9 of 9]")),
            Some(mark.to_owned())
        );
        assert_eq!(gap_inside(&format!("one\ntwo\n{mark}")), None);
        assert_eq!(gap_inside("a\n-    removed = []\n- removed the old parser\n(2 skipped)\nb"), None);
        assert_eq!(gap_inside("one\nThe list was truncated.\nthree"), None);
        for gone in [
            "[... 2118 more characters truncated; rerun with narrower args if needed]",
            "[Old tool result content cleared]",
        ] {
            assert!(only_a_mark(gone).is_some(), "{gone}");
        }
        for kept in [
            "[1, 2]",
            "2 files removed",
            "[\"removed\"]",
            "<error>It was removed</error>",
            "[note] removed\na.rs",
        ] {
            assert!(only_a_mark(kept).is_none(), "{kept}");
        }
    }
}

//! Faults that no search by leaving something out can find, because it is already missing.

use serde_json::{Value, json};

use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_tool};
use super::parts;
use super::{CauseKind, Progress};
use crate::checks::{calls_in, contains_call};
use crate::engine::{Chat, Remedy};
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::FixKind;
use crate::session::{is_rules, role, text_of};
use crate::text::{clean, mentions};

const FILL_IN: &str = "Look why the app does not replace this placeholder before it sends the request.";

/// How the names of most tools begin.
const VERBS: [&str; 32] = [
    "add", "ask", "book", "call", "cancel", "change", "check", "close", "create", "delete", "edit",
    "execute", "fetch", "find", "get", "list", "load", "look", "make", "open", "query", "read", "remove",
    "run", "save", "search", "send", "set", "show", "start", "update", "write",
];

fn begins_with_verb(name: &str) -> bool {
    !name.contains('.')
        && name.split(['_', '-']).next().is_some_and(|word| VERBS.contains(&word.to_lowercase().as_str()))
}

impl Investigation<'_> {
    /// Fills in a placeholder that the app has left in the text, such as one for the date.
    pub(super) fn fill_placeholder(&mut self) -> Result<bool, Failure> {
        let question = parts::question(&self.chat);
        let messages = self.chat.messages.iter().enumerate();
        let mut written = messages.filter(|(index, message)| is_rules(message) || Some(*index) == question);
        let found = written.find_map(|(index, message)| Some((index, placeholder(&text_of(message)?)?)));
        let Some((index, name)) = found else { return Ok(false) };
        let place = parts::name_of_message(&self.chat, index);
        let summary = format!("Your app did not fill in {} in {place}.", clean(&name, 60));
        let values = match &self.lab.mistake {
            // Any other words, such as the result of a calculation, would only be given away here.
            Mistake::Lacks(words)
                if !is_tool(&self.chat, words)
                    && !parts::has_words(&self.chat, words)
                    && (day_before(words).is_some() || is_unknown_name(&self.chat, words)) =>
            {
                // For a question about tomorrow, it is the day before.
                [day_before(words), Some(words.clone())].into_iter().flatten().collect()
            }
            _ => Vec::new(),
        };
        for value in values {
            let mut chat = self.chat.clone();
            if let Some(message) = chat.messages.get_mut(index) {
                let mut text = text_of(message).unwrap_or_default();
                // The day of the week often stands next to the date, in a mark of its own.
                let mut next = Some(name.clone());
                while let Some(name) = next.take() {
                    text = text.replace(&name, filling(&name, &value));
                    next = placeholder(&text).filter(|name| is_about_time(name) && weekday(&value).is_some());
                }
                parts::set_text(message, &text);
            }
            let is_filled =
                self.try_change(&chat, format!("With a value in place of {}", clean(&name, 60)))?;
            if is_filled {
                self.conclude(
                    CauseKind::Conversation,
                    format!("{summary} So the model never got what stands there, and makes it up."),
                    advice(FixKind::Request, FILL_IN, true),
                );
                return Ok(true);
            }
        }
        // A small model does not always work out the right day. But without the date nobody can.
        let needs_date = matches!(&self.lab.mistake, Mistake::Lacks(words)
            if day_before(words).is_some() && !parts::has_words(&self.chat, words));
        if is_about_time(&name) && needs_date {
            self.conclude(
                CauseKind::Conversation,
                format!(
                    "{summary} So the model does not know the day, and no date in its answer can be right."
                ),
                advice(FixKind::Request, FILL_IN, false),
            );
            self.is_only_likely();
            return Ok(true);
        }
        self.result.also.push(summary);
        Ok(false)
    }

    /// Whether a part of the prompt has only a heading, such as a context without a document in it.
    pub(super) fn has_empty_part(&mut self) -> Result<bool, Failure> {
        let Mistake::Lacks(words) = self.lab.mistake.clone() else { return Ok(false) };
        if is_tool(&self.chat, &words) || parts::has_words(&self.chat, &words) {
            return Ok(false);
        }
        let question = parts::question(&self.chat);
        let messages = self.chat.messages.iter().enumerate();
        let mut written = messages.filter(|(index, message)| is_rules(message) || Some(*index) == question);
        let found = written.find_map(|(index, message)| Some((index, empty_part(&text_of(message)?)?)));
        let Some((index, line)) = found else { return Ok(false) };
        let summary = format!(
            "Line {} of {} announces something, and nothing follows. What you expected is nowhere in the request.",
            line + 1,
            parts::name_of_message(&self.chat, index)
        );
        let mut chat = self.chat.clone();
        if let Some(message) = chat.messages.get_mut(index) {
            let text = text_of(message).unwrap_or_default();
            let lines = text.lines().enumerate().flat_map(|(at, text)| {
                [Some(text), (at == line).then_some(words.as_str())].into_iter().flatten()
            });
            parts::set_text(message, &lines.collect::<Vec<_>>().join("\n"));
        }
        // The result of a calculation would only be given away like this.
        if can_be_calculated(&self.chat, &words)
            || !self.try_change(&chat, "With what you expected in the empty part".to_owned())?
        {
            self.result.also.push(summary);
            return Ok(false);
        }
        let text = "Look why the app left this part empty. A search in documents may have found nothing, for example.";
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, false));
        self.is_only_likely();
        Ok(true)
    }

    /// Whether the conversation ends with an answer of the model, so that nobody has asked for what the person expected.
    pub(super) fn has_no_question(&mut self) -> bool {
        let Mistake::Lacks(words) = &self.lab.mistake else { return false };
        let Some(last) = self.chat.messages.last().filter(|message| role(message) == "assistant") else {
            return false;
        };
        // Some apps write the beginning of the answer themselves. That is no whole sentence.
        let is_whole = text_of(last).is_some_and(|text| text.trim_end().ends_with(['.', '!', '?', '。']));
        if !is_whole || last.get("tool_calls").is_some() || parts::has_words(&self.chat, words) {
            return false;
        }
        self.conclude(
            CauseKind::Conversation,
            "The last message of the request is an answer of the model, and no question comes after it. What you expected \
             is nowhere in the request."
                .to_owned(),
            advice(
                FixKind::Request,
                "Look why the app did not send the last message of the user, or sent it in another request.",
                false,
            ),
        );
        self.is_only_likely();
        true
    }

    /// Whether the model had to make up a value, because nothing says which ones there are. It knows the right one as soon as
    /// it can choose.
    pub(super) fn offer_values(&mut self) -> Result<bool, Failure> {
        /// A call can have several texts that the model wrote by itself.
        const MOST: usize = 2;
        let (Mistake::Lacks(words), Some(recorded)) = (self.lab.mistake.clone(), self.lab.recorded.clone())
        else {
            return Ok(false);
        };
        if is_tool(&self.chat, &words) || !is_unknown_name(&self.chat, &words) {
            return Ok(false);
        }
        let mut invented = Vec::new();
        for call in &recorded.calls {
            let arguments = serde_json::from_str::<Value>(&call.arguments).unwrap_or_default();
            let Some(tool) = self.chat.tools.iter().position(|tool| tool_name(tool) == Some(&call.name))
            else {
                continue;
            };
            for (field, value) in arguments.as_object().into_iter().flatten() {
                let Some(value) = value.as_str() else { continue };
                let schema = self.chat.tools.get(tool).and_then(|tool| tool.pointer(&place_of(field)));
                let is_free = schema.is_some_and(|schema| schema.get("enum").is_none() && schema.is_object());
                // What is missing is a name, so a sentence has another purpose.
                let is_name = !value.is_empty() && !value.contains(char::is_whitespace);
                if is_free && is_name && !parts::has_words(&self.chat, value) {
                    invented.push((tool, call.name.clone(), field.clone(), value.to_owned()));
                }
            }
        }
        for (tool, name, field, value) in invented.into_iter().take(MOST) {
            let allow = |values: Value| {
                let mut chat = self.chat.clone();
                let place = chat.tools.get_mut(tool).and_then(|tool| tool.pointer_mut(&place_of(&field)));
                if let Some(fields) = place.and_then(Value::as_object_mut) {
                    fields.insert("enum".to_owned(), values);
                }
                chat
            };
            let (both, only) = (allow(json!([value, words])), allow(json!([words])));
            let (name, field) = (clean(&name, 60), clean(&field, 60));
            let change = format!(
                "With its own value and the right one to choose from, for {field} in the tool {name}"
            );
            let is_chosen = self.try_change(&both, change)?;
            // The model may like its own name better. Without it, the choice proves nothing, but it shows that the
            // rest of the call is right.
            let change = format!("With only the right value allowed, for {field} in the tool {name}");
            if is_chosen || self.try_change(&only, change)? {
                self.conclude(
                    CauseKind::Tools,
                    format!(
                        "The model has to make up the value of {field} in the tool {name}. What you expected is nowhere \
                         in the request, and nothing says which values are allowed."
                    ),
                    advice(
                        FixKind::Request,
                        "List the allowed values in the definition of the tool, as enum or in the description.",
                        true,
                    ),
                );
                if !is_chosen {
                    self.is_only_likely();
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Allows the value that the person expected, if the definition of the tool leaves it out of its list. A server lets the
    /// model write nothing else then.
    pub(super) fn allow_expected(&mut self) -> Result<bool, Failure> {
        let (Mistake::Lacks(words), Some(recorded)) = (self.lab.mistake.clone(), self.lab.recorded.clone())
        else {
            return Ok(false);
        };
        if is_tool(&self.chat, &words) {
            return Ok(false);
        }
        for call in &recorded.calls {
            let arguments = serde_json::from_str::<Value>(&call.arguments).unwrap_or_default();
            for (field, value) in arguments.as_object().into_iter().flatten() {
                let mut chat = self.chat.clone();
                let tool = chat.tools.iter_mut().find(|tool| tool_name(tool) == Some(&call.name));
                let schema = tool.and_then(|tool| tool.pointer_mut(&place_of(field)));
                let list = schema.and_then(|schema| schema.get_mut("enum")?.as_array_mut());
                let Some(list) = list.filter(|list| list.contains(value) && is_similar(list, &words)) else {
                    continue;
                };
                list.push(words.clone().into());
                let (name, field) = (clean(&call.name, 60), clean(field, 60));
                let change =
                    format!("With what you expected as an allowed value of {field} in the tool {name}");
                if self.try_change(&chat, change)? {
                    self.conclude(
                        CauseKind::Tools,
                        format!(
                            "Your app allows only some values for {field} in the tool {name}, and what you expected is \
                             not one of them."
                        ),
                        advice(
                            FixKind::Request,
                            "Add the missing value to the list in the definition of the tool that the app sends.",
                            true,
                        ),
                    );
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Gives a tool a description that says what it is for, if it has none that says more than its name. The first time,
    /// it leaves the case open if a wrong rule is possible as well. The second time, no such rule was found.
    pub(super) fn describe_tool(&mut self, is_first: bool) -> Result<bool, Failure> {
        if !is_first && !self.may_be_undescribed {
            return Ok(false);
        }
        let Mistake::Lacks(words) = self.lab.mistake.clone() else { return Ok(false) };
        let Some(tool) = self.chat.tools.iter().position(|tool| tool_name(tool) == Some(&words)) else {
            return Ok(false);
        };
        let question = parts::question(&self.chat).and_then(|index| text_of(self.chat.messages.get(index)?));
        let (Some(definition), Some(question)) = (self.chat.tools.get(tool), question) else {
            return Ok(false);
        };
        let description = definition.pointer("/function/description").and_then(Value::as_str);
        let description = description.unwrap_or_default().to_owned();
        if !says_nothing(&description, &words) {
            return Ok(false);
        }
        // A description can also outweigh a rule or an example that leads to another tool. Such a text has to name it.
        if is_first && self.speaks_of_called_tool(&words) {
            self.may_be_undescribed = true;
            return Ok(false);
        }
        let mut chat = self.chat.clone();
        if let Some(function) =
            chat.tools.get_mut(tool).and_then(|tool| tool.get_mut("function")?.as_object_mut())
        {
            let text = format!("For questions like this one: {}", clean(&question, 300));
            function.insert("description".to_owned(), text.into());
        }
        let name = clean(&words, 60);
        if !self.try_change(&chat, format!("With a description that says what {name} is for"))? {
            return Ok(false);
        }
        let what = if description.trim().is_empty() {
            "it has no description"
        } else {
            "its description says no more than its name or its address"
        };
        self.conclude(
            CauseKind::Tools,
            format!("The model cannot know what the tool {name} is for: {what}."),
            advice(FixKind::Request, "Write into the descriptions of the tools what each one is for.", true),
        );
        // The description that was tried speaks of this very question, which is more than an app can say.
        self.is_only_likely();
        Ok(true)
    }

    /// Whether the conversation has a word from the name of the tool that was called instead of this one.
    fn speaks_of_called_tool(&self, wanted: &str) -> bool {
        let words = |name: &str| -> Vec<String> {
            let words = name.split(|letter: char| !letter.is_alphanumeric()).filter(|word| word.len() > 2);
            words.map(str::to_lowercase).collect()
        };
        let calls = self.lab.recorded.iter().flat_map(|answer| &answer.calls);
        let mut called = calls.flat_map(|call| words(&call.name));
        let wanted = words(wanted);
        called.any(|word| {
            !wanted.contains(&word)
                && self.chat.messages.iter().any(|message| message.to_string().to_lowercase().contains(&word))
        })
    }

    /// Whether the person expected a tool that the app did not send. If the model calls one of this name as soon as there is
    /// one, nothing else is wrong. If the app sent others, this needs `has_searched`, because one of them can be the right
    /// one.
    pub(super) fn offer_expected_tool(&mut self, has_searched: bool) -> Result<bool, Failure> {
        let Mistake::Lacks(name) = self.lab.mistake.clone() else { return Ok(false) };
        // Older apps send them in another field.
        let has_others = self.chat.extra.get("functions").is_some_and(Value::is_array);
        // Two words in one, because a single one can be any answer, and so can the name of a file or a program.
        let is_name = name.len() < 60
            && (begins_with_verb(&name) || self.speaks_of_tools())
            && name.starts_with(char::is_alphabetic)
            && name.contains(['_', '-', '.'])
            && name.chars().all(|letter| letter.is_ascii_alphanumeric() || "-_.".contains(letter));
        let speaks = self.lab.recorded.as_ref().is_some_and(|answer| answer.calls.is_empty());
        if !is_name
            || (!speaks && !has_searched)
            || has_others
            || self.chat.tools.is_empty() == has_searched
            || parts::has_words(&self.chat, &name)
        {
            return Ok(false);
        }
        let mut chat = self.chat.clone();
        chat.tools.push(json!({"type": "function", "function": {
            "name": name, "description": name.replace(['_', '-', '.'], " "),
            "parameters": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}
        }}));
        let lacks = match self.chat.tools.len() {
            0 => "Your app sent no tools with this request".to_owned(),
            1 => "Your app sent only one tool with this request, which has another name".to_owned(),
            count => format!(
                "Your app sent {count} tools with this request, and none has the name that you expected"
            ),
        };
        let is_called = |seed: u32| {
            let answer = self.lab.answer(&chat, seed)?;
            Ok(!answer.calls.iter().any(|call| call.name == name))
        };
        let change = "With a tool of the name that you expected";
        let helps = self.lab.may_help_with(change, &is_called)?;
        let counts = if helps { self.lab.count_with(change, is_called)? } else { self.lab.before };
        if !helps || !self.judge(change.to_owned(), counts)? {
            // Where a program says that it left something out, that is the better guess.
            if self.cut_mark.is_none() {
                self.result.also.push(format!("{lacks}. If you expected one, the model cannot call it."));
            }
            return Ok(false);
        }
        self.conclude(
            CauseKind::Tools,
            format!("{lacks}, so the model cannot call the one that you expected. If there is a tool of this name, it calls it."),
            advice(
                FixKind::Request,
                "Look why the app does not send its tools. They may be switched off, their server, such as an MCP server, may \
                 not be connected yet, or the app takes the model for one that cannot use them.",
                false,
            ),
        );
        Ok(true)
    }

    /// Whether the conversation shows that the app has tools.
    fn speaks_of_tools(&self) -> bool {
        self.chat.messages.iter().any(|message| {
            let text = if is_rules(message) {
                text_of(message).unwrap_or_default().to_lowercase()
            } else {
                String::new()
            };
            role(message) == "tool"
                || message.pointer("/tool_calls/0").is_some()
                || [" tool", " function"].iter().any(|word| text.contains(word))
        })
    }

    /// Whether every answer is a complete call that arrived as text. For servers that do not show what the model wrote.
    pub(super) fn is_call_not_read(&mut self) -> Result<bool, Failure> {
        let (Mistake::CallAsText(tool), Some(recorded)) =
            (self.lab.mistake.clone(), self.lab.recorded.clone())
        else {
            return Ok(false);
        };
        let has_read_calls = self.chat.messages.iter().any(|message| message.get("tool_calls").is_some());
        let text = recorded.text.trim().trim_start_matches("```json").trim_matches('`').trim();
        let is_call = text.starts_with('{')
            && text.ends_with('}')
            && calls_in(text).iter().any(|call| call.name == tool);
        // It has read calls of the same model before.
        let has_read_one = self
            .earlier
            .iter()
            .filter(|turn| turn.model() == self.turn.model())
            .any(|turn| turn.answer.as_ref().is_some_and(|answer| !answer.calls.is_empty()));
        if has_read_one {
            return Ok(false);
        }
        if self.lab.before.0 < self.lab.before.1
            || ((has_read_calls || !is_call) && !self.is_easy_call_text(&tool)?)
        {
            return Ok(false);
        }
        let summary = format!(
            "The model called {}, but the call arrived as ordinary text, every time. The server, or a program between it \
             and your app, does not pass it on as a call.",
            clean(&tool, 60)
        );
        let fix = self.engine.fix(&Remedy::RecogniseToolCalls);
        self.conclude(CauseKind::AnswerChanged, summary, fix);
        self.is_only_likely();
        Ok(true)
    }

    /// Whether the call of a tool also arrives as text if there is nothing but the order to call it.
    fn is_easy_call_text(&mut self, tool: &str) -> Result<bool, Failure> {
        const ATTEMPTS: u32 = 3;
        let mut chat = self.chat.clone();
        chat.tools.retain(|other| tool_name(other) == Some(tool));
        chat.messages = vec![json!({"role": "user",
            "content": format!("Call the tool {tool} now. Choose the values for it yourself.")})];
        let change = "With nothing but the order to call this tool";
        self.say(Progress::Trying(change));
        for seed in 1..=ATTEMPTS {
            let answer = self.lab.answer(&chat, seed)?;
            let is_text = answer.calls.is_empty() && contains_call(&answer.text, tool);
            self.say(Progress::Answer { is_wrong: is_text });
            if !is_text {
                return Ok(false);
            }
        }
        self.note(change, (ATTEMPTS, ATTEMPTS));
        Ok(true)
    }
}

/// Whether these words could be one more value of a list: they have about as many words as the others, and digits only if
/// one of the others does.
fn is_similar(list: &[Value], words: &str) -> bool {
    let texts: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
    let has_digit = |text: &str| text.chars().any(|letter| letter.is_ascii_digit());
    let count = |text: &str| text.split_whitespace().count();
    !texts.iter().any(|text| mentions(text, words))
        && texts.iter().any(|text| count(text) >= count(words) && (has_digit(text) || !has_digit(words)))
}

fn place_of(field: &str) -> String {
    format!("/function/parameters/properties/{}", field.replace('~', "~0").replace('/', "~1"))
}

/// The first mark for something that a program was meant to fill in. Text about such marks has them between backticks.
fn placeholder(text: &str) -> Option<String> {
    let is_plain = |name: &str| {
        !name.is_empty()
            && name.chars().all(|letter| letter.is_ascii_alphanumeric() || "_. -".contains(letter))
    };
    let is_constant = |name: &str| {
        name.len() > 2 && name.chars().all(|letter| letter.is_ascii_uppercase() || letter == '_')
    };
    // Between two braces every plain name counts. After one brace only a constant does: the rest can be code.
    let forms = [("{{", "}}", false), ("${", "}", true), ("{", "}", true)];
    let mut is_code = false;
    for line in text.lines() {
        is_code ^= line.trim_start().starts_with("```");
        if is_code || line.contains('`') {
            continue;
        }
        for (start, end, needs_constant) in forms {
            let found = line.split(start).skip(1).find_map(|rest| {
                let (name, _) = rest.split_once(end)?;
                let is_name = if needs_constant { is_constant(name.trim()) } else { is_plain(name.trim()) };
                is_name.then(|| format!("{start}{name}{end}"))
            });
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

/// Whether the words can be the result of a calculation: a number that is nowhere in the request, and a question with
/// several others.
pub(super) fn can_be_calculated(chat: &Chat, words: &str) -> bool {
    let question = parts::question(chat).and_then(|index| text_of(chat.messages.get(index)?));
    let numbers = question.unwrap_or_default();
    let numbers = numbers.split(|letter: char| !letter.is_ascii_digit() && letter != '.' && letter != ',');
    words.chars().any(|letter| letter.is_ascii_digit())
        && !parts::has_words(chat, words)
        && numbers.filter(|number| number.chars().any(|letter| letter.is_ascii_digit())).count() > 1
}

/// The first line that is a heading or a tag for something that is not there.
fn empty_part(text: &str) -> Option<usize> {
    /// A longer line is a sentence.
    const LONGEST: usize = 60;
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let level = |line: &str| line.chars().take_while(|letter| *letter == '#').count();
    let mut is_code = false;
    for (at, line) in lines.iter().enumerate() {
        is_code ^= line.starts_with("```");
        if is_code || line.is_empty() || line.chars().count() > LONGEST {
            continue;
        }
        let next = lines.iter().skip(at + 1).find(|line| !line.is_empty());
        let is_empty = if let Some(tag) = line.strip_prefix('<') {
            let name = tag.split(|letter: char| !(letter.is_alphanumeric() || "_-".contains(letter))).next();
            name.filter(|name| !name.is_empty()).is_some_and(|name| {
                let end = format!("</{name}>");
                next.is_some_and(|next| *next == end) && line.ends_with('>') || is_pair(line, &end)
            })
        } else if level(line) > 0 {
            next.is_none_or(|next| (1..=level(line)).contains(&level(next)))
        } else {
            line.ends_with(':') && next.is_none_or(|next| level(next) > 0)
        };
        if is_empty {
            return Some(at);
        }
    }
    None
}

/// Whether a line is a tag and its end with nothing between them.
fn is_pair(line: &str, end: &str) -> bool {
    line.strip_suffix(end)
        .is_some_and(|start| start.ends_with('>') && !start.trim_end_matches('>').contains('>'))
}

/// Whether these words are a name of which at least a part is nowhere in the request. Then nobody could work it out.
fn is_unknown_name(chat: &Chat, words: &str) -> bool {
    let parts = words.split(|letter: char| !letter.is_alphanumeric()).filter(|part| part.chars().count() > 1);
    let has_letters = |part: &str| part.chars().any(char::is_alphabetic);
    let mut names = parts.filter(|part| has_letters(part));
    !words.contains(char::is_whitespace)
        && !parts::has_words(chat, words)
        && names.any(|part| !parts::has_words(chat, part))
}

/// Whether a description of a tool has no word that is not in its name or part of an address.
fn says_nothing(description: &str, name: &str) -> bool {
    const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];
    let name = name.to_lowercase();
    let description = description.to_lowercase();
    let mut words = description.split(|letter: char| !letter.is_alphanumeric()).filter(|word| word.len() > 1);
    words.all(|word| METHODS.contains(&word) || name.contains(word))
}

/// The day before a date such as 2026-11-18.
fn day_before(date: &str) -> Option<String> {
    let mut numbers = date.split('-').map(str::parse::<u32>);
    let (year, month, day) = (numbers.next()?.ok()?, numbers.next()?.ok()?, numbers.next()?.ok()?);
    if numbers.next().is_some() || date.len() != 10 || !(1..=12).contains(&month) || !(1..=31).contains(&day)
    {
        return None;
    }
    let is_leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let (year, month, day) = match (month, day) {
        (_, 2..) => (year, month, day - 1),
        (1, _) => (year.checked_sub(1)?, 12, 31),
        (3, _) => (year, 2, if is_leap { 29 } else { 28 }),
        (5 | 7 | 10 | 12, _) => (year, month - 1, 30),
        _ => (year, month - 1, 31),
    };
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// Whether the name of a placeholder speaks of the date or the time.
fn is_about_time(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["date", "day", "now", "time"].iter().any(|word| name.contains(word))
}

/// What to write in place of a placeholder with this name: the value, or the day of the week if it asks for that.
fn filling<'a>(name: &str, value: &'a str) -> &'a str {
    let name = name.to_ascii_lowercase();
    let is_day = name.contains("day") && !name.contains("today") && !name.contains("date");
    weekday(value).filter(|_| is_day).unwrap_or(value)
}

/// The day of the week of a date such as 2026-11-18.
fn weekday(date: &str) -> Option<&'static str> {
    const NAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    day_before(date)?;
    let mut numbers = date.split('-').filter_map(|number| number.parse::<u32>().ok());
    let (year, month, day) = (numbers.next()?, numbers.next()?, numbers.next()?);
    // Zeller's congruence. January and February belong to the year before.
    let (year, month) = if month < 3 { (year.checked_sub(1)?, month + 12) } else { (year, month) };
    let days = day + 13 * (month + 1) / 5 + year + year / 4 + year / 400 - year / 100;
    NAMES.get(usize::try_from((days + 6) % 7).ok()?).copied()
}

/// Whether two lines say the same with another value: apart from the words that were expected, one has a whole sentence of
/// the other.
pub(super) fn contradicts(right: &str, other: &str, words: &str) -> bool {
    /// Letters of a sentence that can hardly be the same by chance.
    const LEAST: usize = 12;
    let (right, other, words) = (right.to_lowercase(), other.to_lowercase(), words.to_lowercase());
    let sentences = |text: &str| -> Vec<String> {
        text.split(['.', '!', '?', ';']).map(|sentence| sentence.trim().to_owned()).collect()
    };
    let others = sentences(&other);
    sentences(&right).iter().filter(|sentence| mentions(sentence, &words)).any(|sentence| {
        let Some((start, end)) = sentence.split_once(&words) else { return false };
        let is_same = |other: &String| {
            other.len() > start.len() + end.len()
                && other.starts_with(start)
                && other.ends_with(end)
                && other.split_whitespace().count() <= sentence.split_whitespace().count() + 1
        };
        !start.is_empty()
            && !end.is_empty()
            && start.chars().count() + end.chars().count() >= LEAST
            && others.iter().any(|other| other != sentence && is_same(other))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{contradicts, day_before, empty_part, filling, is_similar, placeholder, says_nothing};

    #[test]
    fn finds_what_a_program_did_not_fill_in() {
        assert_eq!(placeholder("Hi.\nIt is {{CURRENT_DATE}}, {{DAY}}.").as_deref(), Some("{{CURRENT_DATE}}"));
        assert_eq!(placeholder("You help ${USER_NAME}.").as_deref(), Some("${USER_NAME}"));
        assert_eq!(placeholder("You help {USER_NAME}.").as_deref(), Some("{USER_NAME}"));
        for text in
            ["Write `{{ name }}` there.", "```\n{{ name }}\n```", "{\"a\": {}}", "fn main() {}", "{{}}"]
        {
            assert_eq!(placeholder(text), None, "{text}");
        }
    }

    #[test]
    fn knows_the_day_before() {
        for (day, before) in
            [("2026-11-18", "2026-11-17"), ("2024-03-01", "2024-02-29"), ("2026-01-01", "2025-12-31")]
        {
            assert_eq!(day_before(day).as_deref(), Some(before));
        }
        assert_eq!(day_before("10-11-12"), None);
        assert_eq!(day_before("2026-13-01"), None);
        assert_eq!(filling("{{CURRENT_WEEKDAY}}", "2026-11-17"), "Tuesday");
        assert_eq!(filling("{{day}}", "2024-02-29"), "Thursday");
        assert_eq!(filling("{{TODAY}}", "2026-11-17"), "2026-11-17");
    }

    #[test]
    fn sees_a_part_with_nothing_in_it() {
        for (text, line) in [
            ("Answer from the context.\n<context>\n</context>\nBe short.", Some(1)),
            ("Hi\n<context id=\"1\"></context>", Some(1)),
            ("### Task\nAnswer.\n### Context\n\n### Style\nShort.", Some(2)),
            ("Use only this:\nDocuments:\n", Some(1)),
            ("# Rules\n## Style\nShort.", None),
            ("Reply in this form:\n- name\n- age", None),
            ("<context>\nThe shop opens at 9.\n</context>", None),
            ("```\n# a\n# b\n```", None),
            ("Use <br></br> between lines.", None),
        ] {
            assert_eq!(empty_part(text), line, "{text}");
        }
    }

    #[test]
    fn a_missing_value_looks_like_the_others() {
        let rooms = [json!("room_1"), json!("room_2")];
        assert!(is_similar(&rooms, "room_3"));
        assert!(!is_similar(&rooms, "room_2"));
        assert!(!is_similar(&rooms, "20 degrees"));
        assert!(!is_similar(&[json!("open"), json!("closed")], "35"));
    }

    #[test]
    fn a_description_can_say_nothing() {
        assert!(says_nothing("GET /api/v1/records", "api_v1_records_get"));
        assert!(says_nothing("", "read"));
        assert!(!says_nothing("Accounting records of a customer", "api_v1_records_get"));
    }

    #[test]
    fn a_second_version_of_a_text_contradicts_it_and_another_row_does_not() {
        let new = "Hotels are booked at the desk. Meals are refunded up to 60 pounds per day. Keep it.";
        let old = "Hotels are booked by you. Meals are refunded up to 35 pounds per day.";
        assert!(contradicts(new, old, "60"));
        assert!(!contradicts("Cabin 3 costs 60 pounds per day.", "Cabin 4 costs 35 pounds per day.", "60"));
        assert!(!contradicts("port: 60", "port: 35", "60"));
    }
}

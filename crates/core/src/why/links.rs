//! Whether every step of an agent handed on what the next one needs.
//!
//! An agent is a chain: a question, a call, its arguments on the way to the tool, a result, and the request that brings the
//! result to the model. If one of these links breaks, the model passes on what it got, and no shorter request makes its
//! answer right. But the break can be seen in the recording, because each link says what the next one should have. This
//! reads the links after the question, without asking the model. A cause is only named if the expected words are nowhere in
//! the request, so that the model had no other way to know them.

use serde_json::{Map, Value};

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_tool, known_call, mark_in};
use super::names::places_of;
use super::parts;
use super::records::{Record, is_same_field, records, words_of_field};
use super::results::SUCCESSES;
use crate::engine::Chat;
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::FixKind;
use crate::session::history::only_earlier;
use crate::session::{Call, has_images, is_rules, role, text_of};
use crate::text::{clean, mentions};
use crate::tools::schema;

/// A call after the question, and what came back.
struct Link {
    /// The message with the result.
    index: usize,
    call: Call,
    text: String,
}

/// What is wrong with a link.
#[derive(Debug, Clone, PartialEq)]
enum Break {
    /// A page for people came in place of the data.
    Page,
    /// The tool refuses this field.
    NotTaken(String),
    /// The tool misses this field, although the model sent it.
    NotPassedOn(String),
    /// The value of this field came to the tool in another form.
    Altered(String),
    Failed,
    /// There is no such tool, but the message with this index speaks of it.
    OldTool(usize),
    /// Another call of the same answer, with other arguments, has the very same result, in the message with this index.
    Twice(usize),
    /// Nothing was found, or nothing came back.
    Nothing,
    /// Only words that say that the call worked.
    OnlyDone,
    /// This field has another value in the result than in the call.
    Other(String),
    /// Some of the entries have another value in this field than the call asked for.
    Mixed(String),
    /// The question asks for this field, and there is no value in it.
    Empty(String),
    /// Other results of this tool have this field, which the question asks for.
    Gone(String),
    /// The result says itself that it is only a part.
    Part,
}

impl Break {
    /// Whether this explains the answer even if another result came after it.
    fn is_hard(&self) -> bool {
        !matches!(self, Self::Nothing | Self::Mixed(_) | Self::Part)
    }
}

impl Investigation<'_> {
    /// Names the link that broke after the question, if the model had no other way to know what the person expected.
    pub(super) fn has_broken_link(&mut self) -> bool {
        let is_absent = match &self.lab.mistake {
            Mistake::Lacks(words) => {
                !parts::has_words(&self.chat, words)
                    && !is_tool(&self.chat, words)
                    && only_earlier(self.earlier, self.turn, words).is_none()
            }
            // The person only knows that this is wrong.
            Mistake::Contains(words) => !is_tool(&self.chat, words) && mark_in(words).is_none(),
            _ => false,
        };
        if !is_absent || has_images(&self.chat.messages) {
            return false;
        }
        let is_expected = matches!(self.lab.mistake, Mistake::Lacks(_));
        let Some((link, broken, quote)) = self.broken_link() else { return false };
        if !is_expected && !broken.is_hard() && broken != Break::Nothing {
            return false;
        }
        let place = parts::name_of_message(&self.chat, link.index);
        let tool = clean(&link.call.name, 60);
        let (mut what, fix) = explain(&broken, &tool, &place);
        if let Break::OldTool(origin) = broken {
            what.push_str(&format!(" It has the name from {}.", parts::name_of_message(&self.chat, origin)));
        }
        self.result.quote = Some(clean(&quote, 160));
        self.conclude(
            CauseKind::Conversation,
            format!(
                "{what} {}",
                if is_expected {
                    "What you expected is nowhere in the request, so the model could not know it."
                } else {
                    "So the model had to take its answer from another place, or to make it up."
                }
            ),
            advice(FixKind::Request, &fix, false),
        );
        self.is_only_likely();
        true
    }

    /// Whether the last call was refused because a value has the wrong type, and the error does not say so. The model then
    /// changes something else. With an error that says it, it corrects the call.
    pub(super) fn is_error_misleading(&mut self) -> Result<bool, Failure> {
        if !matches!(self.lab.mistake, Mistake::Lacks(_) | Mistake::Contains(_)) {
            return Ok(false);
        }
        let links = links_after_question(&self.chat);
        let Some(link) = links.last().filter(|link| link.index + 1 == self.chat.messages.len()) else {
            return Ok(false);
        };
        let Some(said) = failure(link.text.trim()) else { return Ok(false) };
        let Some((field, sent, needed)) = self.wrong_type(&link.call) else { return Ok(false) };
        let small = said.to_lowercase();
        if ["type", "string", "array", "json", needed].iter().any(|word| mentions(&small, word)) {
            return Ok(false);
        }
        let (tool, field) = (clean(&link.call.name, 60), clean(&field, 40));
        let place = parts::name_of_message(&self.chat, link.index);
        let mut chat = self.chat.clone();
        if let Some(message) = chat.messages.get_mut(link.index) {
            let text = format!(
                "Error: {field} was sent as {sent}. Send the same call again, with {field} as {needed}."
            );
            parts::set_text(message, &text);
        }
        // The refused call is still there to be copied, so not every answer has to get better. That the call and the
        // definition do not fit together can be seen without the model.
        let has_failed_always = self.lab.before.0 == self.lab.before.1;
        let is_enough =
            self.try_change(&chat, format!("With the real reason in {place}: {field} is {sent}"))?;
        let helps = self.result.trials.last().is_some_and(|trial| trial.mistakes * 3 <= trial.answers * 2);
        if !is_enough && !(has_failed_always && helps && self.is_back()?) {
            return Ok(false);
        }
        let effect = if is_enough { "it gives a good answer" } else { "many of its answers are good" };
        self.result.quote = Some(clean(&said, 160));
        self.conclude(
            CauseKind::Conversation,
            format!(
                "The error in {place}, is misleading. In the refused call, {field} is {sent}, but {tool} takes {needed}, and \
                 the error does not say so. So the model changes something else. With an error that names the real reason, \
                 {effect}."
            ),
            advice(
                FixKind::Request,
                &format!(
                    "Let {tool} say which field has the wrong type and what it takes, or let the app turn such a text into \
                     {needed} before it calls the tool."
                ),
                is_enough,
            ),
        );
        self.is_only_likely();
        Ok(true)
    }

    /// A field of a call whose value has another type than the definition of the tool says: its name, what was sent, and
    /// what is needed.
    fn wrong_type(&self, call: &Call) -> Option<(String, &'static str, &'static str)> {
        let arguments = serde_json::from_str::<Map<String, Value>>(&call.arguments).ok()?;
        let tool = self.chat.tools.iter().find(|tool| tool_name(tool) == Some(&call.name))?;
        let fields = schema(tool)?.get("properties")?.as_object()?;
        arguments.into_iter().find_map(|(name, value)| {
            let needed = match fields.get(&name)?.get("type")?.as_str()? {
                "array" if !value.is_array() => "a list",
                "object" if !value.is_object() => "an object",
                "number" | "integer" if !value.is_number() => "a number",
                "boolean" if !value.is_boolean() => "true or false",
                "string" if !value.is_string() => "a text",
                _ => return None,
            };
            let sent = match value {
                Value::String(_) => "a text",
                Value::Array(_) => "a list",
                Value::Object(_) => "an object",
                Value::Number(_) => "a number",
                Value::Bool(_) => "true or false",
                Value::Null => return None,
            };
            Some((name, sent, needed))
        })
    }

    /// The last broken link after the question, with the words that show it.
    fn broken_link(&self) -> Option<(Link, Break, String)> {
        let mut links = links_after_question(&self.chat);
        links.retain(|link| self.is_complete(link) && self.has_known_id(link));
        let last = links.last().map(|link| self.step_of(link.index));
        let mut mended: Vec<(usize, &str)> = Vec::new();
        for link in links.iter().rev() {
            let step = self.step_of(link.index);
            let twin = links.iter().find(|other| {
                other.index != link.index
                    && self.step_of(other.index) == step
                    && other.call.name == link.call.name
                    && other.call.arguments != link.call.arguments
                    && other.text == link.text
                    && link.text.len() > SAME_LENGTH
            });
            let found = self
                .look_at(link)
                .or_else(|| twin.map(|other| (Break::Twice(other.index), link.text.clone())));
            match found {
                // The same tool worked later, so the app or the model tried again.
                Some(_) if mended.iter().any(|(later, name)| *later > step && *name == link.call.name) => {}
                Some((broken, quote)) if last == Some(step) || broken.is_hard() => {
                    let link = Link { index: link.index, call: link.call.clone(), text: link.text.clone() };
                    return Some((link, broken, quote));
                }
                Some(_) => {}
                None => mended.push((step, &link.call.name)),
            }
        }
        None
    }

    /// The message with the call that this result belongs to.
    fn step_of(&self, result: usize) -> usize {
        let before = self.chat.messages.get(..result).unwrap_or_default();
        before.iter().rposition(|message| role(message) == "assistant").unwrap_or_default()
    }

    fn look_at(&self, link: &Link) -> Option<(Break, String)> {
        let text = link.text.trim();
        let small = text.to_lowercase();
        let arguments = serde_json::from_str::<Map<String, Value>>(&link.call.arguments).unwrap_or_default();
        // If the model made up what it asked for, the tool is not to blame.
        if !self.are_known(link, &arguments) {
            return None;
        }
        if !is_tool(&self.chat, &link.call.name) {
            // If the app received the name like this in an answer, it is not from the app.
            let mut answers = self.earlier.iter().filter_map(|turn| turn.answer.as_ref());
            if answers.any(|answer| answer.calls.iter().any(|call| call.name == link.call.name)) {
                return None;
            }
            let place = places_of(&self.chat, &link.call.name)
                .into_iter()
                .find(|place| *place < self.step_of(link.index));
            return place.map(|place| (Break::OldTool(place), link.call.name.clone()));
        }
        let first_line = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
        if small.starts_with("<!doctype html") || small.starts_with("<html") {
            return Some((Break::Page, first_line.to_owned()));
        }
        let failure = failure(text);
        if let Some(said) = &failure
            && let Some(broken) = self.field_in_error(said, link, &arguments)
        {
            return Some((broken, said.clone()));
        }
        let is_nothing = failure.is_none() && has_nothing(text);
        if (failure.is_some() || is_nothing)
            && let Some((name, quote)) = altered(&arguments, text)
        {
            return Some((Break::Altered(name), quote));
        }
        if let Some(said) = failure {
            if self.is_led_astray(&said, &arguments) {
                return None;
            }
            return Some((Break::Failed, said));
        }
        let tells_data = self.is_for_reading(&link.call.name);
        if is_nothing {
            return tells_data.then(|| (Break::Nothing, first_line.to_owned()));
        }
        if tells_data && is_only_done(text) {
            return Some((Break::OnlyDone, first_line.to_owned()));
        }
        let found = records(text);
        if let Some((name, quote, is_mixed)) = about_other(&arguments, &found, text) {
            let broken = if is_mixed { Break::Mixed(name) } else { Break::Other(name) };
            return Some((broken, quote));
        }
        if let Some(broken) = self.field_without_value(link, &found) {
            let quote = match &broken {
                Break::Empty(name) | Break::Gone(name) => name.clone(),
                _ => String::new(),
            };
            return Some((broken, quote));
        }
        part(text).filter(|_| tells_data).map(|quote| (Break::Part, quote))
    }

    /// Whether a call has every field that its tool needs. An incomplete one was already wrong when the app received it.
    fn is_complete(&self, link: &Link) -> bool {
        let Ok(arguments) = serde_json::from_str::<Map<String, Value>>(&link.call.arguments) else {
            return false;
        };
        let tool = self.chat.tools.iter().find(|tool| tool_name(tool) == Some(&link.call.name));
        let needed = tool.and_then(|tool| schema(tool)?.get("required")?.as_array());
        let mut needed = needed.into_iter().flatten().filter_map(Value::as_str);
        needed.all(|name| {
            arguments.get(name).is_some_and(|value| !value.is_null() && value.as_str() != Some(""))
        })
    }

    /// Whether the ids in a call are ids. If the model could not find one, it often gives a name in its place, and the error
    /// that follows only shows that something went wrong before.
    fn has_known_id(&self, link: &Link) -> bool {
        let arguments = serde_json::from_str::<Map<String, Value>>(&link.call.arguments).unwrap_or_default();
        arguments.iter().all(|(name, value)| {
            let is_id = words_of_field(name).last().is_some_and(|word| word == "id");
            !is_id || value.as_str().is_none_or(|text| !text.contains(' ') && !text.is_empty())
        })
    }

    /// Whether every code that the call names was in the conversation before.
    fn are_known(&self, link: &Link, arguments: &Map<String, Value>) -> bool {
        let before = self.chat.messages.get(..self.step_of(link.index)).unwrap_or_default();
        let is_code = |text: &str| {
            text.chars().any(|letter| letter.is_ascii_digit()) && !text.contains(char::is_whitespace)
        };
        let codes = arguments.values().filter_map(Value::as_str).filter(|text| is_code(text));
        let mut codes = codes.filter(|text| text.chars().count() > 2);
        codes.all(|code| {
            before.iter().any(|message| {
                text_of(message).is_some_and(|text| mentions(&text, code))
                    || message.get("tool_calls").is_some_and(|calls| mentions(&calls.to_string(), code))
            })
        })
    }

    /// Whether an error is about a word that the model took from the instructions, and not from the person or a tool. Then
    /// these are to blame, and not the tool.
    fn is_led_astray(&self, said: &str, arguments: &Map<String, Value>) -> bool {
        let has_it = |message: &Value, word: &str| {
            text_of(message).is_some_and(|text| mentions(&text, word))
                || role(message) == "assistant"
                    && message.get("tool_calls").is_some_and(|calls| mentions(&calls.to_string(), word))
        };
        let values = arguments.values().filter_map(Value::as_str);
        let mut words = values.flat_map(|value| {
            value.split(|letter: char| !(letter.is_alphanumeric() || "-_".contains(letter)))
        });
        words.any(|word| {
            word.chars().count() > 3
                && mentions(said, word)
                && self.chat.messages.iter().any(|message| is_rules(message) && has_it(message, word))
                && !self.chat.messages.iter().any(|message| {
                    ["user", "tool"].contains(&role(message))
                        && has_it(message, word)
                        && text_of(message).is_some_and(|text| !text.contains(said))
                })
        })
    }

    /// Whether an error is about a field that the model sent as it should.
    fn field_in_error(&self, said: &str, link: &Link, arguments: &Map<String, Value>) -> Option<Break> {
        const MISSING: [&str; 5] = ["missing", "required", "must be given", "is empty", "not provided"];
        const TOO_MANY: [&str; 9] = [
            "unexpected",
            "additional",
            "unknown field",
            "unknown argument",
            "unknown parameter",
            "unknown property",
            "unrecognized",
            "extra",
            "not permitted",
        ];
        let small = said.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| small.contains(word));
        let is_name = |letter: char| letter.is_alphanumeric() || letter == '_';
        let named = |name: &str| said.split(|letter: char| !is_name(letter)).any(|word| word == name);
        let is_filled =
            |value: &Value| !value.is_null() && value.as_str().is_none_or(|text| !text.trim().is_empty());
        let sent = arguments.iter().find(|(name, value)| named(name) && is_filled(value));
        if has(&MISSING) {
            return sent.map(|(name, _)| Break::NotPassedOn(name.clone()));
        }
        if !has(&TOO_MANY) {
            return None;
        }
        let tool = self.chat.tools.iter().find(|tool| tool_name(tool) == Some(&link.call.name));
        let known = tool.and_then(|tool| schema(tool)?.get("properties")?.as_object());
        match sent {
            // The model may only send what the definition has.
            Some((name, _)) => known?.contains_key(name).then(|| Break::NotTaken(name.clone())),
            None => {
                let mut words = said.split(|letter: char| !is_name(letter));
                let name = words.rfind(|word| word.contains('_')).or_else(|| last_quoted(said))?;
                Some(Break::NotTaken(name.to_owned()))
            }
        }
    }

    /// Whether the question asks for a field that is empty in the result, or that only other results of this tool have.
    fn field_without_value(&self, link: &Link, found: &[Record]) -> Option<Break> {
        let asked = parts::question(&self.chat).and_then(|index| text_of(self.chat.messages.get(index)?))?;
        let asked = words_of_field(&asked);
        let is_asked = |name: &str| {
            let words = words_of_field(name);
            let is_long =
                words.iter().any(|word| word.chars().count() > 2 && !COMMON_FIELDS.contains(&word.as_str()));
            is_long && words.iter().all(|word| asked.contains(word))
        };
        let [record] = found else { return None };
        let own = record.iter().filter(|(name, _)| is_asked(name));
        let own: Vec<_> = own.collect();
        if let Some((name, value)) = own.first() {
            return (own.len() == 1 && is_no_value(value)).then(|| Break::Empty(name.clone()));
        }
        let others = self.earlier.iter().map(crate::session::Turn::chat).chain([self.chat.clone()]);
        let mut names: Vec<String> = Vec::new();
        for chat in others {
            for (index, call) in results_of(&chat) {
                let text = chat.messages.get(index).and_then(text_of).unwrap_or_default();
                if call.name != link.call.name || text == link.text {
                    continue;
                }
                let [other] = records(&text).try_into().unwrap_or([Record::new()]);
                let is_alike = record.iter().filter(|(name, _)| other.iter().any(|(field, _)| field == name));
                if is_alike.count() * 2 < record.len() {
                    continue;
                }
                names.extend(
                    other
                        .into_iter()
                        .filter(|(name, value)| is_asked(name) && !is_no_value(value))
                        .map(|(name, _)| name),
                );
            }
        }
        names.into_iter().next().map(Break::Gone)
    }
}

/// Letters of a result that is hardly the same as another one by chance.
const SAME_LENGTH: usize = 40;

/// Fields that nearly every record has, and words that nearly every question has.
const COMMON_FIELDS: [&str; 5] = ["name", "id", "type", "count", "the"];

fn explain(broken: &Break, tool: &str, place: &str) -> (String, String) {
    let name_of = |name: &String| clean(name, 40);
    match broken {
        Break::Page => (
            format!(
                "In {place}, there is a web page for people, and not the data that {tool} should return."
            ),
            format!(
                "Look at what {tool} calls. Often the app is not signed in, or its key is not valid any more, and the \
                 service sends its page for signing in. Let the app treat that as an error."
            ),
        ),
        Break::NotTaken(name) => (
            format!(
                "The call of {tool} failed, as {place} says: the tool refuses the field {}. The model did nothing wrong \
                 there, so what the app sends to the tool does not fit what the tool takes.",
                name_of(name)
            ),
            format!(
                "Look at the part of the app that carries out the calls of {tool}. It should send only the fields that the \
                 tool takes, and the definition that the model gets should have the same ones."
            ),
        ),
        Break::NotPassedOn(name) => (
            format!(
                "The call of {tool} failed, as {place} says: the tool misses the field {}. The model did send it, so it got \
                 lost on the way from the app to the tool.",
                name_of(name)
            ),
            format!("Look at the part of the app that hands the arguments of the model to {tool}."),
        ),
        Break::Altered(name) => (
            format!(
                "The tool {tool} was asked for something else than the model wrote: as {place} shows, the value of {} was \
                 changed on its way to the tool.",
                name_of(name)
            ),
            format!(
                "Look at the part of the app that hands the arguments of the model to {tool}. It must not change them: no \
                 other letters, no lost zeros, no other encoding."
            ),
        ),
        Break::Failed => (
            format!("The call of {tool} failed: there is only an error in {place}, and no data."),
            format!(
                "Make the same call of {tool} by hand and correct what its error says. If it only fails now and then, let \
                 the app try again before it gives the error to the model."
            ),
        ),
        Break::OldTool(_) => (
            format!("The model called {tool}, a tool that your app does not offer, and got an error in {place}."),
            "In the app, use the names of the tools that it sends, also in summaries and in the calls that it keeps in the \
             conversation. This happens if a conversation goes on with another version of the app or its tools."
                .to_owned(),
        ),
        Break::Twice(other) => (
            format!(
                "Two calls of {tool} in one answer ask for different things, but {place}, and message {} are the same.",
                other + 1
            ),
            format!(
                "Look at the part of the app that carries out several calls at once. It gave {tool} the arguments of one call \
                 twice, or put one result in both places."
            ),
        ),
        Break::Nothing => (
            format!("The tool {tool} found nothing: {place} is empty."),
            format!(
                "Make the same call of {tool} by hand. If there is something to find, look what the tool searched for and \
                 where. If not, the answer is right."
            ),
        ),
        Break::OnlyDone => (
            format!(
                "In {place}, there are only words that say that the call worked, and none of the data that {tool} should \
                 return."
            ),
            format!("Let the app put the whole content of what {tool} returns into the message."),
        ),
        Break::Other(name) => (
            format!(
                "The tool {tool} returned something else than what the model asked for: {} in {place} is not the one of the \
                 call.",
                name_of(name)
            ),
            format!(
                "Look why {tool} answers with another entry: whether the app gave it the arguments of another call, or \
                 mixed up the results."
            ),
        ),
        Break::Mixed(name) => (
            format!(
                "The tool {tool} did not keep to what the model asked for: in {place}, there are also entries with another \
                 {}.",
                name_of(name)
            ),
            format!("Look why {tool} ignores this argument."),
        ),
        Break::Empty(name) => (
            format!("The question is about {}, and this field is empty in {place}.", name_of(name)),
            format!("Look why {tool} returns no value there, and let it say so in words if there is none."),
        ),
        Break::Gone(name) => (
            format!(
                "The question is about {}, and this field is missing in {place}. Other results of {tool} have it.",
                name_of(name)
            ),
            format!("Look why {tool} leaves out this field, or why the app removes it."),
        ),
        Break::Part => (
            format!("Only a part of the result is in {place}: the rest was cut off or left out."),
            format!(
                "Raise the limit for the results of {tool}, let the tool return only what the question needs, or let the \
                 model ask for the next part."
            ),
        ),
    }
}

/// The calls after the question of the person that have a result, in their order. If there are none, the model answered from
/// what it had.
fn links_after_question(chat: &Chat) -> Vec<Link> {
    let start = parts::question(chat).unwrap_or_default();
    let found = results_of(chat).into_iter().filter(|(index, _)| *index > start);
    found
        .filter_map(|(index, call)| Some(Link { index, call, text: text_of(chat.messages.get(index)?)? }))
        .collect()
}

/// Every message with a result, and the call that it belongs to.
fn results_of(chat: &Chat) -> Vec<(usize, Call)> {
    let mut found = Vec::new();
    let mut calls: &[Value] = &[];
    let mut place = 0;
    for (index, message) in chat.messages.iter().enumerate() {
        if let Some(new) = message.get("tool_calls").and_then(Value::as_array) {
            calls = new;
            place = 0;
        }
        if role(message) != "tool" {
            continue;
        }
        let id = message.get("tool_call_id").filter(|id| id.is_string());
        let own = calls.iter().find(|call| id.is_some() && call.get("id") == id);
        if let Some(call) = own.or_else(|| calls.get(place)).and_then(known_call) {
            found.push((index, call));
        }
        place += 1;
    }
    found
}

/// What a result says went wrong, if it is an error and not data.
fn failure(text: &str) -> Option<String> {
    const LONGEST: usize = 600;
    const MOST_LINES: usize = 8;
    if let Ok(Value::Object(fields)) = serde_json::from_str(text) {
        return failure_in(&fields);
    }
    if text.starts_with("Traceback") {
        return text.lines().last().map(str::to_owned);
    }
    if text.len() > LONGEST || text.lines().count() > MOST_LINES {
        return None;
    }
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    says_error(line).then(|| line.to_owned())
}

fn failure_in(fields: &Map<String, Value>) -> Option<String> {
    let said = |value: &Value| match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let is_said = |value: &&Value| match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        Value::Number(number) => number.as_i64() != Some(0),
        Value::Bool(true) => true,
    };
    let details = || {
        let names = ["message", "detail", "details", "reason", "description", "title"];
        names.iter().filter_map(|name| fields.get(*name)).find(is_said).map(said)
    };
    let error =
        ["error", "errors", "err", "exception"].iter().filter_map(|name| fields.get(*name)).find(is_said);
    if let Some(error) = error {
        return Some(
            if error.as_str().is_some_and(|text| text.contains(' ')) || error.is_object() || error.is_array()
            {
                said(error)
            } else {
                details().unwrap_or_else(|| said(error))
            },
        );
    }
    let is_bad_status = ["status", "statusCode", "status_code", "code"].iter().any(|name| {
        fields.get(*name).is_some_and(|value| {
            value.as_u64().is_some_and(|code| (400..600).contains(&code))
                || value.as_str().is_some_and(|text| {
                    ["error", "failed", "failure"].contains(&text.to_lowercase().as_str())
                })
        })
    });
    let is_refused = ["success", "ok"].iter().any(|name| fields.get(*name) == Some(&Value::Bool(false)))
        || ["isError", "is_error"].iter().any(|name| fields.get(*name) == Some(&Value::Bool(true)));
    // A record can have a status that says that something failed, but it has more to say.
    const FEW: usize = 5;
    ((is_bad_status || is_refused) && fields.len() <= FEW)
        .then(|| details().unwrap_or_else(|| Value::Object(fields.clone()).to_string()))
}

/// Whether a line is a message about an error.
fn says_error(line: &str) -> bool {
    const LONGEST: usize = 400;
    const STARTS: [&str; 9] =
        ["no ", "error", "err:", "failed", "failure", "exception", "fatal", "[error", "<error"];
    const PARTS: [&str; 34] = [
        " error:",
        "error:",
        "not found",
        "no such",
        "does not exist",
        "doesn't exist",
        "no record",
        "no entry",
        "denied",
        "refused",
        "rejected",
        "not allowed",
        "not permitted",
        "not approved",
        "not authorized",
        "unauthorized",
        "forbidden",
        "timed out",
        "timeout",
        "unavailable",
        "unable to",
        "could not",
        "couldn't",
        "cannot",
        "can't",
        "invalid",
        "failed",
        "bad request",
        "too many requests",
        "rate limit",
        "internal server error",
        "service temporarily",
        "enoent",
        "bad gateway",
    ];
    const FINE: [&str; 5] = ["0 failed", "no error", "0 error", "without error", "no failure"];
    let small = line.to_lowercase();
    line.len() <= LONGEST
        && !FINE.iter().any(|words| small.contains(words))
        && (STARTS.iter().any(|start| small.starts_with(start))
            || PARTS.iter().any(|part| small.contains(part)))
}

/// Whether a result is a list without entries, or says that nothing was found.
fn has_nothing(text: &str) -> bool {
    fn is_empty(value: &Value) -> bool {
        match value {
            Value::Null => true,
            Value::String(text) => text.trim().is_empty(),
            Value::Array(items) => items.iter().all(is_empty),
            Value::Object(fields) => fields.iter().all(|(name, value)| {
                let is_count = ["count", "total", "found", "matches", "size", "length", "number"]
                    .iter()
                    .any(|word| name.to_lowercase().contains(word));
                is_empty(value) || (is_count && value.as_u64() == Some(0))
            }),
            _ => false,
        }
    }
    const LONGEST: usize = 120;
    const WORDS: [&str; 13] = [
        "no result",
        "no match",
        "nothing found",
        "nothing was found",
        "0 result",
        "0 match",
        "0 row",
        "0 entries",
        "0 record",
        "no output",
        "without output",
        "no rows",
        "no data",
    ];
    let small = text.to_lowercase();
    match serde_json::from_str::<Value>(text) {
        Ok(value) => is_empty(&value),
        Err(_) => {
            let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
            let is_rule = |line: &str| line.chars().all(|letter| "|-: ".contains(letter));
            let is_header =
                matches!(lines.as_slice(), [first, second] if first.starts_with('|') && is_rule(second));
            text.is_empty()
                || is_header
                || (text.len() <= LONGEST && WORDS.iter().any(|words| small.contains(words)))
        }
    }
}

/// Whether a result is only a few words that say that the call worked.
fn is_only_done(text: &str) -> bool {
    const LONGEST: usize = 8;
    let small = match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(fields)) => {
            let is_word = |value: &Value| value.is_boolean() || value.as_str().is_some_and(is_only_done);
            return !fields.is_empty() && fields.values().all(is_word) && fields.len() <= 2;
        }
        Ok(Value::String(text)) => text.to_lowercase(),
        Ok(_) => return false,
        Err(_) => text.to_lowercase(),
    };
    /// Every other word can be all that the tool has to say.
    const EMPTY: [&str; 24] = [
        "tool",
        "call",
        "function",
        "command",
        "request",
        "operation",
        "task",
        "action",
        "ran",
        "run",
        "was",
        "were",
        "is",
        "has",
        "been",
        "the",
        "a",
        "with",
        "without",
        "no",
        "output",
        "errors",
        "error",
        "or",
    ];
    let is_success = |word: &str| {
        let rest = SUCCESSES.iter().find_map(|success| word.strip_prefix(success));
        ["ok", "okay", "true"].contains(&word)
            || rest.is_some_and(|rest| ["", "d", "ful", "fully"].contains(&rest))
    };
    let words = small.split(|letter: char| !letter.is_alphanumeric()).filter(|word| !word.is_empty());
    let words: Vec<&str> = words.collect();
    (1..=LONGEST).contains(&words.len())
        && words.iter().all(|word| is_success(word) || EMPTY.contains(word))
        && words.iter().any(|word| is_success(word) || ["ran", "run", "output"].contains(word))
}

/// The argument that a text has only in another form, with both forms.
fn altered(arguments: &Map<String, Value>, text: &str) -> Option<(String, String)> {
    const SHORTEST: usize = 4;
    let values = arguments.iter().filter_map(|(name, value)| Some((name, value.as_str()?)));
    values.filter(|(_, value)| value.chars().count() >= SHORTEST).find_map(|(name, value)| {
        if text.contains(value) {
            // Two folders in a row that are the same, as if somebody had added the first one once more.
            let folder = value.rsplit_once('/').map(|(folder, _)| folder.trim_matches('/'));
            let folder = folder.filter(|folder| folder.chars().count() >= SHORTEST)?;
            let twice = format!("{folder}/{folder}/");
            return text.contains(&twice).then(|| (name.clone(), format!("{value} / {twice}")));
        }
        let wanted = skeleton(value);
        if wanted.len() < SHORTEST {
            return None;
        }
        let found = pieces(text).into_iter().find(|piece| skeleton(piece) == wanted)?;
        Some((name.clone(), format!("{value} / {found}")))
    })
}

/// Runs of words in a text that can be a value: what stands in quotes, each word, and a few words in a row.
fn pieces(text: &str) -> Vec<&str> {
    const MOST_WORDS: usize = 5;
    let mut found: Vec<&str> = Vec::new();
    for mark in ['"', '\'', '`'] {
        found.extend(text.split(mark));
    }
    let mut starts: Vec<usize> = Vec::new();
    let mut ends: Vec<usize> = Vec::new();
    for word in text.split_whitespace() {
        let start = word.as_ptr() as usize - text.as_ptr() as usize;
        starts.push(start);
        ends.push(start + word.len());
    }
    for (first, start) in starts.iter().enumerate() {
        for end in ends.iter().skip(first).take(MOST_WORDS) {
            found.extend(text.get(*start..*end));
        }
    }
    let is_around = |letter: char| "\"'`,;:.!?()[]{}<>".contains(letter);
    found.into_iter().map(|piece| piece.trim_matches(is_around)).filter(|piece| !piece.is_empty()).collect()
}

/// What stays of a value however it is written: its plain letters and numbers, without zeros in front of a number.
fn skeleton(value: &str) -> String {
    let mut bones = String::new();
    let mut in_number = false;
    let mut rest = value;
    while let Some(letter) = rest.chars().next() {
        rest = rest.get(letter.len_utf8()..).unwrap_or_default();
        // A letter that was written as a code, such as &uuml;, %C3%BC or \u00fc, is one that is not plain.
        if letter == '&'
            && let Some((name, after)) = rest.split_once(';')
            && name.len() < 8
            && name.chars().all(|letter| letter.is_ascii_alphanumeric() || letter == '#')
        {
            rest = after;
            continue;
        }
        if letter == '%'
            && rest.get(..2).is_some_and(|code| code.chars().all(|letter| letter.is_ascii_hexdigit()))
        {
            rest = rest.get(2..).unwrap_or_default();
            continue;
        }
        if letter == '\\'
            && let Some(code) = rest.strip_prefix('u')
            && code.get(..4).is_some_and(|code| code.chars().all(|letter| letter.is_ascii_hexdigit()))
        {
            rest = code.get(4..).unwrap_or_default();
            continue;
        }
        if !letter.is_ascii_alphanumeric() {
            in_number = false;
            continue;
        }
        if letter == '0' && !in_number && rest.starts_with(|next: char| next.is_ascii_digit()) {
            continue;
        }
        in_number = letter.is_ascii_digit();
        bones.push(letter.to_ascii_lowercase());
    }
    bones
}

/// The field of the call that the records have with another value: its name, both values, and whether some records have the
/// right one.
fn about_other(
    arguments: &Map<String, Value>,
    found: &[Record],
    text: &str,
) -> Option<(String, String, bool)> {
    for (name, value) in arguments {
        let wanted = match value {
            Value::String(text) if !text.trim().is_empty() => text.trim().to_owned(),
            Value::Number(number) => number.to_string(),
            _ => continue,
        };
        let own: Vec<&str> = found
            .iter()
            .flatten()
            .filter(|(field, value)| is_same_field(field, name) && !value.is_empty())
            .map(|(_, value)| value.as_str())
            .collect();
        // A search takes a part of a name, and a day can stand for a time on this day.
        let is_same = |value: &&str| {
            let (one, other) = (skeleton(value), skeleton(&wanted));
            one.contains(&other) || other.contains(&one)
        };
        let Some(other) = own.iter().find(|value| !is_same(value)) else { continue };
        let is_mixed = own.iter().any(is_same);
        // The value can stand in another field, such as the number of the order that a parcel belongs to.
        if !is_mixed && mentions(text, &wanted) {
            continue;
        }
        return Some((name.clone(), format!("{wanted} / {other}"), is_mixed));
    }
    None
}

/// Whether a field has nothing in it that a person could read.
fn is_no_value(value: &str) -> bool {
    const NONE: [&str; 11] =
        ["", "-", "--", "n/a", "null", "none", "undefined", "nan", "unknown", "[hidden]", "[redacted]"];
    let value = value.trim().to_lowercase();
    NONE.contains(&value.as_str())
        || value.chars().all(|letter| "*\u{2022}x#".contains(letter))
        || (value.starts_with(['<', '['])
            && ["hidden", "redacted", "masked", "removed"].iter().any(|word| value.contains(word)))
}

/// The words that say that a result is not all there is.
fn part(text: &str) -> Option<String> {
    const LONGEST: usize = 160;
    const WORDS: [&str; 14] = [
        "truncated",
        "shortened",
        "omitted",
        "cut off",
        "cut here",
        "skipped",
        "elided",
        "not shown",
        "left out",
        "more lines",
        "more rows",
        "more entries",
        "more characters",
        "more results",
    ];
    let marks = ['[', '(', '<', '.', '\u{2026}', '*', '-', '#'];
    let is_mark = |line: &&str| {
        let small = line.to_lowercase();
        line.len() <= LONGEST && line.starts_with(marks) && WORDS.iter().any(|word| small.contains(word))
    };
    if let Some(line) = text.lines().map(str::trim).find(is_mark) {
        return Some(line.to_owned());
    }
    let inside = text.split('[').skip(1).filter_map(|rest| rest.split_once(']')).map(|(inside, _)| inside);
    let is_note = |inside: &&str| {
        let small = inside.to_lowercase();
        inside.len() <= LONGEST && WORDS.iter().any(|word| small.contains(word))
    };
    if let Some(inside) = inside.into_iter().find(is_note) {
        return Some(format!("[{inside}]"));
    }
    if let Some(quote) = limited(text) {
        return Some(quote);
    }
    None
}

/// Whether a list says that it has more entries than it shows.
fn limited(text: &str) -> Option<String> {
    let fields = match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(fields)) => fields,
        Ok(_) => return None,
        Err(_) => {
            return text.lines().map(str::trim).find(|line| shows_less(line)).map(str::to_owned);
        }
    };
    let shown = fields.values().filter_map(Value::as_array).map(Vec::len).max()?;
    let is_more = |name: &str| {
        ["has_more", "hasMore", "truncated", "is_truncated", "next_page", "nextPageToken", "next_cursor"]
            .contains(&name)
    };
    let said = fields.iter().find(|(name, value)| {
        let has_more =
            is_more(name) && !value.is_null() && **value != Value::Bool(false) && value.as_str() != Some("");
        let is_total = name.to_lowercase().contains("total")
            && value.as_u64().is_some_and(|total| usize::try_from(total).is_ok_and(|total| total > shown));
        has_more || is_total
    });
    said.map(|(name, value)| format!("{name}: {value}"))
}

/// Whether a line says "5 of 23", in words about a list.
fn shows_less(line: &str) -> bool {
    const LONGEST: usize = 120;
    let small = line.to_lowercase();
    let is_about_list = ["showing", "shown", "page", "entries", "rows", "results", "first", "items"]
        .iter()
        .any(|word| small.contains(word));
    let words: Vec<&str> =
        small.split(|letter: char| !letter.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    line.len() <= LONGEST
        && is_about_list
        && words.windows(3).any(|three| match three {
            [one, "of", other] => {
                matches!((one.parse::<u32>(), other.parse::<u32>()), (Ok(one), Ok(other)) if one < other)
            }
            _ => false,
        })
}

fn last_quoted(text: &str) -> Option<&str> {
    ['"', '\'', '`'].into_iter().find_map(|mark| text.split(mark).skip(1).step_by(2).last())
}

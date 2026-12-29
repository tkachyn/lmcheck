//! Changes to a request that somebody proposes, such as a coding agent that has read the session.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::parts::{FILLER, REASONING, Unit};
use crate::engine::Chat;
use crate::options::InvalidOption;
use crate::session::{role, text_of};

/// A possible cause: what would have to be different in the request for a good answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Idea {
    /// Why this could be the cause, in one sentence. It is only repeated in the result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// All of them are made at once.
    pub edits: Vec<Edit>,
    /// How many other ideas about the same answer were tested before. The controls get other random numbers each time.
    #[serde(skip)]
    pub number: u32,
}

/// One change. Parts of the request are called `m1`, `m2` and so on for messages, `t1`, `t2` and so on for tools, in
/// the order of the request as it was sent. An edit has one of these forms:
///
/// - `{"in": "m3", "replace": "exact old text", "with": "new text"}`
/// - `{"in": "m1", "add": "text", "after": "exact old text"}`, or `before`, or neither for the end
/// - `{"in": "t2", "set": "/function/parameters/required", "to": ["path"]}`
/// - `{"set": "temperature", "to": 0.2}`, or without `to` to take the setting away
/// - `{"add": {"role": "user", "content": "text"}, "after": "m3"}`, or a tool after `t3`
/// - `{"remove": "t4"}`
/// - `{"move": "m7", "after": "m9"}`
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct Edit {
    #[serde(rename = "in", skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
    /// Whether to replace the text wherever it stands. Otherwise it has to be there exactly once.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remove: Option<String>,
    #[serde(rename = "move", skip_serializing_if = "Option::is_none")]
    pub moved: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<Value>,
}

/// What an edit made different.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Change {
    /// Words in a part that stays. One of the two can be empty.
    Text {
        place: Unit,
        removed: String,
        added: String,
    },
    /// A whole message or tool more.
    New(String),
    Gone(Unit),
    /// A part at another place. Only the results of tools have a place that is right.
    Moved {
        is_result: bool,
    },
    /// Something in the definition of a tool or in a message that is not only text.
    Value,
    Setting(String),
}

/// A part of the request, counted from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Message(usize),
    Tool(usize),
}

/// The parts with their first positions, which stay valid while others come and go.
struct Draft {
    messages: Vec<(Option<usize>, Value)>,
    tools: Vec<(Option<usize>, Value)>,
    extra: Map<String, Value>,
    context: Option<u64>,
    changes: Vec<Change>,
}

type Outcome<T> = Result<T, String>;

impl Idea {
    /// Reads an idea from JSON. A single edit can stand alone, without a list around it.
    ///
    /// # Errors
    /// The text is not JSON of this form. The message names the line and what was expected.
    pub fn parse(text: &str) -> Result<Self, InvalidOption> {
        let is_alone = serde_json::from_str::<Map<String, Value>>(text)
            .is_ok_and(|fields| !["edits", "reason"].iter().any(|name| fields.contains_key(*name)));
        let idea = if is_alone {
            serde_json::from_str(text).map(|edit| Self { edits: vec![edit], ..Self::default() })
        } else {
            serde_json::from_str(text)
        };
        let idea = idea.map_err(|error| InvalidOption::new(format!("the edit is not valid: {error}")))?;
        if idea.edits.is_empty() {
            return Err(InvalidOption::new("the edit has nothing in \"edits\""));
        }
        Ok(idea)
    }

    /// The changed request, and what is different in it.
    pub(crate) fn apply(&self, chat: &Chat) -> Result<(Chat, Vec<Change>), InvalidOption> {
        let numbered =
            |list: &[Value]| list.iter().cloned().enumerate().map(|(at, value)| (Some(at), value)).collect();
        let mut draft = Draft {
            messages: numbered(&chat.messages),
            tools: numbered(&chat.tools),
            extra: chat.extra.clone(),
            context: chat.context,
            changes: Vec::new(),
        };
        for (at, edit) in self.edits.iter().enumerate() {
            let count = self.edits.len();
            let name = if count == 1 { "the edit".to_owned() } else { format!("edit {} of {count}", at + 1) };
            draft.make(edit).map_err(|problem| InvalidOption::new(format!("{name} {problem}")))?;
        }
        let values = |list: Vec<(Option<usize>, Value)>| list.into_iter().map(|(_, value)| value).collect();
        let changed = Chat {
            messages: values(draft.messages),
            tools: values(draft.tools),
            extra: draft.extra,
            context: draft.context,
            ..chat.clone()
        };
        Ok((changed, draft.changes))
    }

    /// The same edits with words that say nothing in place of every new text. Nothing if there is no new text.
    pub(crate) fn with_filler(&self) -> Option<Self> {
        let mut is_any = false;
        let edits = self.edits.iter().cloned().map(|mut edit| {
            for text in edit.new_texts() {
                if !text.trim().is_empty() {
                    is_any = true;
                    *text = filler_like(text);
                }
            }
            edit
        });
        let edits = edits.collect();
        is_any.then_some(Self { reason: None, edits, number: 0 })
    }

    /// The same edits without taking away the text that they replace. Nothing if they replace none.
    pub(crate) fn beside_old_text(&self) -> Option<Self> {
        let mut is_any = false;
        let edits = self.edits.iter().cloned().map(|mut edit| {
            if let (Some(old), Some(new)) = (&edit.replace, &mut edit.with)
                && !new.trim().is_empty()
            {
                is_any = true;
                let is_line = old.contains('\n') || new.contains('\n') || old.contains(". ");
                *new = format!("{}{}{new}", old.trim_end(), if is_line { "\n" } else { " " });
            }
            edit
        });
        let edits = edits.collect();
        is_any.then_some(Self { reason: None, edits, number: 0 })
    }
}

impl Edit {
    /// The texts that this edit brings into the request.
    fn new_texts(&mut self) -> Vec<&mut String> {
        let mut texts: Vec<&mut String> = self.with.iter_mut().collect();
        match &mut self.add {
            Some(Value::String(text)) => texts.push(text),
            Some(message) if message.get("role").is_some() => {
                if let Some(Value::String(text)) = message.get_mut("content") {
                    texts.push(text);
                }
            }
            _ => {}
        }
        // A single word is a value and not something that is said.
        if let (Some(_), Some(Value::String(text))) = (&self.set, &mut self.to)
            && text.trim().contains(' ')
        {
            texts.push(text);
        }
        texts
    }
}

/// Words that say nothing, with as many letters and the same end.
fn filler_like(text: &str) -> String {
    let said = text.trim_end();
    let end = text.get(said.len()..).unwrap_or_default();
    FILLER.chars().cycle().take(said.chars().count()).collect::<String>().trim_end().to_owned() + end
}

fn part(name: &str) -> Outcome<Part> {
    let number = |digits: &str| digits.parse::<usize>().ok()?.checked_sub(1);
    let found = match (name.strip_prefix('m'), name.strip_prefix('t')) {
        (Some(digits), _) => number(digits).map(Part::Message),
        (_, Some(digits)) => number(digits).map(Part::Tool),
        _ => None,
    };
    found.ok_or_else(|| {
        format!("names the part \"{name}\", but parts are called m1, m2 for messages and t1, t2 for tools")
    })
}

fn is_part(name: &str) -> bool {
    part(name).is_ok()
}

impl Draft {
    fn make(&mut self, edit: &Edit) -> Outcome<()> {
        let Edit { part: place, replace, with, add, after, before, remove, moved, set, to, all } = edit;
        match (replace, add, remove, moved, set) {
            (Some(old), None, None, None, None) => {
                self.replace(place.as_deref(), old, with.as_deref().unwrap_or_default(), *all)
            }
            (None, Some(Value::String(text)), None, None, None) => {
                let place =
                    place.as_deref().ok_or("adds a text, but \"in\" does not name the part for it")?;
                self.add_text(place, text, after.as_deref(), before.as_deref())
            }
            (None, Some(new @ Value::Object(_)), None, None, None) => {
                self.insert(None, new.clone(), after.as_deref(), before.as_deref())?;
                self.changes.push(Change::New(new.to_string()));
                Ok(())
            }
            (None, None, Some(name), None, None) => self.remove(name),
            (None, None, None, Some(name), None) => {
                let which = part(name)?;
                let (first, value) = self.take(which)?;
                let is_result = role(&value) == "tool";
                self.insert(first, value, after.as_deref(), before.as_deref())?;
                self.changes.push(Change::Moved { is_result });
                Ok(())
            }
            (None, None, None, None, Some(path)) => self.set(place.as_deref(), path, to.as_ref()),
            _ => {
                Err("needs exactly one of \"replace\", \"add\", \"remove\", \"move\" and \"set\"".to_owned())
            }
        }
    }

    fn list(&mut self, which: Part) -> (&mut Vec<(Option<usize>, Value)>, usize) {
        match which {
            Part::Message(at) => (&mut self.messages, at),
            Part::Tool(at) => (&mut self.tools, at),
        }
    }

    fn position(&mut self, which: Part) -> Outcome<usize> {
        let (list, first) = self.list(which);
        list.iter().position(|(own, _)| *own == Some(first)).ok_or_else(|| {
            let (kind, count) = match which {
                Part::Message(_) => ("m", self.messages.len()),
                Part::Tool(_) => ("t", self.tools.len()),
            };
            format!("names {kind}{}, but the request has only {count} of these", first + 1)
        })
    }

    fn value(&mut self, which: Part) -> Outcome<&mut Value> {
        let at = self.position(which)?;
        self.list(which).0.get_mut(at).map(|(_, value)| value).ok_or_else(String::new)
    }

    fn take(&mut self, which: Part) -> Outcome<(Option<usize>, Value)> {
        let at = self.position(which)?;
        Ok(self.list(which).0.remove(at))
    }

    /// Puts a message or a tool next to another one.
    fn insert(
        &mut self,
        first: Option<usize>,
        value: Value,
        after: Option<&str>,
        before: Option<&str>,
    ) -> Outcome<()> {
        let is_message = value.get("role").is_some();
        let (next_to, more) = match (after, before) {
            (Some(name), None) => (part(name)?, 1),
            (None, Some(name)) => (part(name)?, 0),
            // The only place for the first tool.
            (None, None) if !is_message => {
                self.tools.push((first, value));
                return Ok(());
            }
            _ => return Err("needs either \"after\" or \"before\" with the name of a part".to_owned()),
        };
        if is_message != matches!(next_to, Part::Message(_)) {
            return Err("puts a message among the tools, or a tool among the messages".to_owned());
        }
        let at = self.position(next_to)? + more;
        self.list(next_to).0.insert(at, (first, value));
        Ok(())
    }

    fn remove(&mut self, name: &str) -> Outcome<()> {
        if !is_part(name) {
            return self.set(None, name, None);
        }
        let which = part(name)?;
        self.take(which)?;
        self.changes.push(Change::Gone(match which {
            Part::Message(at) => Unit::Message(at),
            Part::Tool(at) => Unit::Tool(at),
        }));
        Ok(())
    }

    /// The part that an edit names, or all of them.
    fn parts(&self, place: Option<&str>) -> Outcome<Vec<Part>> {
        if let Some(name) = place {
            return Ok(vec![part(name)?]);
        }
        let messages = self.messages.iter().filter_map(|(first, _)| first.map(Part::Message));
        Ok(messages.chain(self.tools.iter().filter_map(|(first, _)| first.map(Part::Tool))).collect())
    }

    fn replace(&mut self, place: Option<&str>, old: &str, new: &str, all: bool) -> Outcome<()> {
        if old.is_empty() {
            return Err("has an empty \"replace\"; to put a text in, use \"add\"".to_owned());
        }
        let parts = self.parts(place)?;
        let mut count = 0;
        for which in &parts {
            each_text(self.value(*which)?, &mut |_, text| count += text.matches(old).count());
        }
        let place = place.unwrap_or("the request");
        match count {
            0 => return Err(format!("wants to replace a text that {place} does not have")),
            1 => {}
            _ if all => {}
            _ => {
                return Err(format!(
                    "wants to replace a text that {place} has {count} times. Quote more of it, or add \"all\": true"
                ));
            }
        }
        for which in parts {
            let found = self.places_of(which, old)?;
            each_text(self.value(which)?, &mut |_, text| {
                if text.contains(old) {
                    *text = text.replace(old, new);
                }
            });
            let change =
                |place| Change::Text { place, removed: old.trim().to_owned(), added: new.trim().to_owned() };
            self.changes.extend(found.into_iter().map(change));
        }
        Ok(())
    }

    /// The smallest parts that have this text.
    fn places_of(&mut self, which: Part, words: &str) -> Outcome<Vec<Unit>> {
        let index = match which {
            Part::Tool(index) => {
                let mut has = false;
                each_text(self.value(which)?, &mut |_, text| has |= text.contains(words));
                return Ok(if has { vec![Unit::Tool(index)] } else { Vec::new() });
            }
            Part::Message(index) => index,
        };
        let message = self.value(which)?;
        let mut places = Vec::new();
        if let Some(text) = text_of(message) {
            for (at, found) in text.match_indices(words) {
                let line = |end: usize| text.get(..end).unwrap_or_default().matches('\n').count();
                // An end of a line at the end of the words does not touch the next line.
                let end = at + found.trim_end_matches('\n').len().max(1);
                places.push(Unit::Lines(index, line(at), line(end) + 1));
            }
        }
        let mut is_elsewhere = [false; 2];
        each_text(message, &mut |key, text| {
            if text.contains(words) && key != "content" && key != "text" {
                let is_thought = REASONING.contains(&key);
                if let Some(place) = is_elsewhere.get_mut(usize::from(is_thought)) {
                    *place = true;
                }
            }
        });
        let [is_in_call, is_in_thought] = is_elsewhere;
        places.extend(is_in_call.then_some(Unit::Calls(index)));
        places.extend(is_in_thought.then_some(Unit::Message(index)));
        Ok(places)
    }

    fn add_text(&mut self, place: &str, new: &str, after: Option<&str>, before: Option<&str>) -> Outcome<()> {
        let which = part(place)?;
        let added = new.trim().to_owned();
        if let Some(next_to) = after.or(before) {
            let both = if after.is_some() { format!("{next_to}{new}") } else { format!("{new}{next_to}") };
            let places = self.places_of(which, next_to)?;
            self.replace(Some(place), next_to, &both, false)?;
            self.changes.pop();
            let place = places.into_iter().next().ok_or_else(String::new)?;
            self.changes.push(Change::Text { place, removed: String::new(), added });
            return Ok(());
        }
        let value = self.value(which)?;
        let (path, unit) = match which {
            Part::Message(at) => ("/content", Unit::Message(at)),
            Part::Tool(at) => ("/function/description", Unit::Tool(at)),
        };
        match value.pointer_mut(path) {
            Some(Value::String(text)) => text.push_str(new),
            Some(Value::Array(pieces)) => pieces.push(json!({"type": "text", "text": new})),
            _ => return Err(format!("adds a text to {place}, which has none. Use \"set\" for it")),
        }
        self.changes.push(Change::Text { place: unit, removed: String::new(), added });
        Ok(())
    }

    fn set(&mut self, place: Option<&str>, path: &str, to: Option<&Value>) -> Outcome<()> {
        let to = to.filter(|value| !value.is_null());
        let Some(name) = place else {
            if path == "num_ctx" {
                self.context = to.and_then(Value::as_u64);
                self.changes.push(Change::Setting(path.to_owned()));
                return Ok(());
            }
            let name = path.trim_start_matches('/');
            if ["messages", "tools", "stream"].iter().any(|own| name.split('/').next() == Some(own)) {
                return Err(format!("sets \"{path}\", but parts have names such as m1 and t1"));
            }
            let mut extra = Value::Object(std::mem::take(&mut self.extra));
            let result = put(&mut extra, name, to);
            if let Value::Object(extra) = extra {
                self.extra = extra;
            }
            self.changes.push(Change::Setting(name.to_owned()));
            return result;
        };
        let which = part(name)?;
        let value = self.value(which)?;
        let old = value.pointer(&format!("/{}", path.trim_start_matches('/'))).cloned();
        put(value, path.trim_start_matches('/'), to)?;
        // Longer texts are something that is said, like the description of a tool.
        let text = |value: Option<&Value>| match value {
            None => Some(String::new()),
            Some(value) => value.as_str().map(|text| text.trim().to_owned()),
        };
        let unit = match which {
            Part::Message(at) => Unit::Message(at),
            Part::Tool(at) => Unit::Tool(at),
        };
        self.changes.push(match (text(old.as_ref()), text(to)) {
            (Some(removed), Some(added))
                if matches!(which, Part::Message(_)) || removed.contains(' ') || added.contains(' ') =>
            {
                Change::Text { place: unit, removed, added }
            }
            _ => Change::Value,
        });
        Ok(())
    }
}

/// Sets a value, or takes it away. Objects on the way to it are made if they are missing.
fn put(value: &mut Value, path: &str, to: Option<&Value>) -> Outcome<()> {
    let missing = || format!("sets \"{path}\", but there is no such place");
    let (group, name) = path.rsplit_once('/').map_or(("", path), |(group, name)| (group, name));
    let mut place = value;
    for key in group.split('/').filter(|key| !key.is_empty()) {
        place = match place {
            Value::Object(fields) => {
                if to.is_none() && !fields.contains_key(key) {
                    return Err(missing());
                }
                fields.entry(key).or_insert_with(|| json!({}))
            }
            Value::Array(items) => {
                key.parse::<usize>().ok().and_then(|at| items.get_mut(at)).ok_or_else(missing)?
            }
            _ => return Err(missing()),
        };
    }
    match (place, to) {
        (Value::Object(fields), Some(to)) => _ = fields.insert(name.to_owned(), to.clone()),
        (Value::Object(fields), None) => _ = fields.shift_remove(name).ok_or_else(missing)?,
        (Value::Array(items), to) => {
            let at = name.parse::<usize>().ok().filter(|at| *at < items.len()).ok_or_else(missing)?;
            match (items.get_mut(at), to) {
                (Some(item), Some(to)) => *item = to.clone(),
                _ => _ = items.remove(at),
            }
        }
        _ => return Err(missing()),
    }
    Ok(())
}

/// Every text in a message or a tool with its key, except for those that only connect the parts.
fn each_text(value: &mut Value, tell: &mut impl FnMut(&str, &mut String)) {
    fn walk(key: &str, value: &mut Value, tell: &mut impl FnMut(&str, &mut String)) {
        match value {
            Value::String(text) => tell(key, text),
            Value::Array(items) => items.iter_mut().for_each(|item| walk(key, item, tell)),
            Value::Object(fields) => fields
                .iter_mut()
                .filter(|(key, _)| !["role", "type", "id", "tool_call_id"].contains(&key.as_str()))
                .for_each(|(key, value)| walk(key, value, tell)),
            _ => {}
        }
    }
    walk("", value, tell);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Change, Idea, Unit, filler_like};
    use crate::engine::Chat;

    fn chat() -> Chat {
        let tool = |name: &str| {
            json!({"type": "function", "function": {"name": name, "description": "Reads.", "parameters":
                {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}}})
        };
        Chat {
            messages: vec![
                json!({"role": "system", "content": "Be short.\nUse tabs.\nUse tabs in tests."}),
                json!({"role": "user", "content": "Go on."}),
                json!({"role": "assistant", "content": "", "tool_calls": [
                    {"id": "1", "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}}]}),
            ],
            tools: vec![tool("read"), tool("view")],
            extra: json!({"temperature": 0.7, "options": {"top_k": 1}}).as_object().unwrap().clone(),
            ..Chat::default()
        }
    }

    fn made(edits: serde_json::Value) -> Result<(Chat, Vec<Change>), String> {
        let idea = Idea::parse(&json!({"edits": edits}).to_string()).map_err(|error| error.to_string())?;
        idea.apply(&chat()).map_err(|error| error.to_string())
    }

    #[test]
    fn makes_every_kind_of_edit() {
        let (new, changes) = made(json!([
            {"remove": "t1"},
            {"in": "t2", "replace": "Reads.", "with": "Shows a file."},
            {"in": "t2", "set": "/function/parameters/required", "to": []},
            {"in": "m1", "replace": "Use tabs.\n"},
            {"in": "m1", "add": " Now.", "after": "Be short."},
            {"add": {"role": "assistant", "content": "Yes."}, "after": "m2"},
            {"move": "m2", "after": "m3"},
            {"set": "temperature", "to": 0.1},
            {"set": "options/top_k"},
            {"set": "options/seed", "to": 4}
        ]))
        .unwrap();
        assert_eq!(new.tools.len(), 1);
        assert_eq!(new.tools[0]["function"]["description"], "Shows a file.");
        assert_eq!(new.tools[0]["function"]["parameters"]["required"], json!([]));
        assert_eq!(new.messages[0]["content"], "Be short. Now.\nUse tabs in tests.");
        assert_eq!(new.messages[1]["content"], "Yes.");
        assert_eq!(new.messages[3]["content"], "Go on.");
        assert_eq!(json!(new.extra), json!({"temperature": 0.1, "options": {"seed": 4}}));
        assert_eq!(changes[0], Change::Gone(Unit::Tool(0)));
        let text = |place, removed: &str, added: &str| Change::Text {
            place,
            removed: removed.to_owned(),
            added: added.to_owned(),
        };
        assert_eq!(changes[1], text(Unit::Tool(1), "Reads.", "Shows a file."));
        assert_eq!(changes[3], text(Unit::Lines(0, 1, 2), "Use tabs.", ""));
        assert_eq!(changes[4], text(Unit::Lines(0, 0, 1), "", "Now."));
        assert_eq!(changes.len(), 10);
    }

    #[test]
    fn says_what_is_wrong_with_an_edit() {
        let problem = |edit: serde_json::Value| made(json!([edit])).unwrap_err();
        assert!(problem(json!({"in": "m1", "replace": "Use spaces."})).contains("m1 does not have"));
        assert!(problem(json!({"in": "m1", "replace": "Use tabs"})).contains("has 2 times"));
        assert!(problem(json!({"in": "m9", "replace": "a"})).contains("only 3 of these"));
        assert!(problem(json!({"in": "x", "replace": "a"})).contains("parts are called m1"));
        assert!(problem(json!({"remove": "top_p"})).contains("no such place"));
        assert!(problem(json!({"replace": "a", "set": "b"})).contains("exactly one of"));
        assert!(problem(json!({"in": "m1"})).contains("exactly one of"));
        assert!(problem(json!({"swap": "m1"})).contains("unknown field"));
        assert!(problem(json!({"set": "tools/0", "to": 1})).contains("m1 and t1"));
        assert!(Idea::parse("{\"edits\": []}").is_err());
        assert!(Idea::parse("{}").unwrap().apply(&chat()).is_err());
        assert!(Idea::parse("{\"reason\": \"none\"}").is_err() && Idea::parse("[1]").is_err());
        assert!(made(json!([{"in": "m1", "replace": "Use tabs", "with": "Tabs", "all": true}])).is_ok());
        assert!(made(json!([{"replace": "Go on.", "with": "Stop."}])).is_ok());
    }

    #[test]
    fn reads_a_single_edit_without_a_list() {
        let alone = Idea::parse(r#"{"in": "m1", "replace": "Be short.", "with": "Be long."}"#).unwrap();
        let listed =
            Idea::parse(r#"{"edits": [{"in": "m1", "replace": "Be short.", "with": "Be long."}]}"#).unwrap();
        assert_eq!(alone, listed);
    }

    #[test]
    fn makes_controls_out_of_edits() {
        let idea =
            Idea::parse(r#"{"edits": [{"in": "m1", "replace": "Use tabs.\n", "with": "Use spaces.\n"}]}"#)
                .unwrap();
        let (filled, _) = idea.with_filler().unwrap().apply(&chat()).unwrap();
        assert_eq!(filled.messages[0]["content"], "Be short.\nThe weather\nUse tabs in tests.");
        let (beside, _) = idea.beside_old_text().unwrap().apply(&chat()).unwrap();
        assert_eq!(beside.messages[0]["content"], "Be short.\nUse tabs.\nUse spaces.\nUse tabs in tests.");
        let idea = Idea::parse(r#"{"edits": [{"remove": "m2"}, {"set": "temperature", "to": 0}]}"#).unwrap();
        assert_eq!((idea.with_filler(), idea.beside_old_text()), (None, None));
        assert_eq!(filler_like("four words in here\n"), "The weather was mi\n");
    }
}

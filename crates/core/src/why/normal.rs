//! Faults in the form of a request, whatever it is about: messages in an unusual order, text that was encoded once too
//! often, fields that the server does not read.
//!
//! Every one of these has a usual form that says the same. So all of them are corrected at once, which takes a few answers
//! for the whole class of faults, and only if that helps, a search finds out which correction it was. Most requests have
//! nothing to correct, and then this costs nothing.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::parts;
use super::search::minimise;
use crate::engine::Chat;
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::{is_rules, role, text_of};

/// One way to bring a request into its usual form. The meaning stays the same.
pub(super) struct Repair {
    kind: CauseKind,
    /// Completes "With ...", for the list of the experiments.
    change: &'static str,
    pub summary: &'static str,
    pub advice: &'static str,
    apply: fn(&mut Chat),
}

const REPAIRS: [Repair; 18] = [
    Repair {
        kind: CauseKind::Tools,
        change: "the tools in the usual form and field",
        summary: "Your app does not send its tools in the form that this API reads, so the model does not get them.",
        advice: "Send them in the field \"tools\", each as {\"type\": \"function\", \"function\": {\"name\", \"description\", \
                 \"parameters\"}}.",
        apply: usual_tools,
    },
    Repair {
        kind: CauseKind::Tools,
        change: "the parameters of the tools as objects",
        summary: "The parameters of a tool come as a text with JSON in it, and not as an object, so they do not reach the \
                  model as parameters.",
        advice: "Send the schema of every tool as an object. Look where the app turns it into a text.",
        apply: whole_schemas,
    },
    Repair {
        kind: CauseKind::Tools,
        change: "every part of a schema where it is used",
        summary: "In the parameters of a tool, there are only references ($ref) to definitions that stand somewhere else, and \
                  neither this server nor the model follows them.",
        advice: "Write these definitions into the places that refer to them before the tools are sent.",
        apply: without_references,
    },
    Repair {
        kind: CauseKind::Tools,
        change: "the tools of the system prompt in the field for tools",
        summary: "Your app describes its tools only as a text in the system prompt and sends none in the field \"tools\", so \
                  the model does not get them in the form that it was trained with.",
        advice: "Send them in the field \"tools\", and let the server write them for the model. If your app has several forms \
                 for tools, choose the one for this model.",
        apply: tools_from_text,
    },
    Repair {
        kind: CauseKind::NeverArrived,
        change: "the instructions as a system message",
        summary: "The instructions of your app stand in a field of their own, which this API does not read, so the model \
                  never sees them.",
        advice: "Send the instructions as the first message, with the role \"system\".",
        apply: usual_rules,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "the usual names for the roles",
        summary: "Some messages have a role that the chat template of this model does not know.",
        advice: "Use only the roles \"system\", \"user\", \"assistant\" and \"tool\".",
        apply: usual_roles,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "messages of a single piece of text",
        summary: "Some messages come as a list of pieces, and this server does not read them like plain text.",
        advice: "Send the content of a message as a text if it has nothing but text in it.",
        apply: single_pieces,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "every message only once",
        summary: "The same messages stand in the request twice.",
        advice: "Look where the app adds messages to the conversation. It does so twice for some of them.",
        apply: single_messages,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "every result directly after its call",
        summary: "The results of tools do not stand directly after the calls that they belong to.",
        advice: "Send every result of a tool directly after the message with its call.",
        apply: results_in_order,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "an id of its own for every call",
        summary: "Several calls of tools have the same id, so it is not clear which result belongs to which.",
        advice: "Give every call an id that no other call in the conversation has.",
        apply: own_ids,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "no empty messages",
        summary: "There are messages without any text in the conversation.",
        advice: "Leave out messages without a text.",
        apply: no_empty_messages,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "a single system prompt at the beginning",
        summary: "The request has a system prompt that does not stand at the beginning, or more than one, and the model does \
                  not follow all of them.",
        advice: "Put everything from the system prompts into one, at the beginning of the request.",
        apply: single_rules,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "one message in place of several from the same side",
        summary: "Several messages of the same side follow each other, and the model does not take them all into account.",
        advice: "Join messages of the same side that follow each other into one.",
        apply: joined_messages,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "text that was turned into JSON only once",
        summary: "The result of a tool or the arguments of a call were turned into JSON twice, so they are full of \
                  backslashes.",
        advice: "Look where the app calls JSON.stringify or json.dumps on something that is a text already.",
        apply: single_json,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "real ends of lines and letters in place of their codes",
        summary: "Ends of lines or letters arrive as codes, such as \\n or \\u00e4, and not as what they stand for.",
        advice: "Look where the app takes a piece out of JSON or of program code without reading the codes in it.",
        apply: without_codes,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "letters in place of the codes of HTML",
        summary: "The text has codes of HTML in it, such as &quot; and &lt;, in place of the signs themselves.",
        advice: "Decode the text where the app takes it from a page, or do not encode it before it goes to the model.",
        apply: without_html_codes,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "text without the codes of a terminal",
        summary: "The text has codes in it with which programs color their output in a terminal.",
        advice: "Remove these codes from the output of commands, or run them with NO_COLOR=1.",
        apply: without_terminal_codes,
    },
    Repair {
        kind: CauseKind::Conversation,
        change: "text without invisible signs",
        summary: "The text has invisible signs in it, such as spaces without a width, which divide words for the model.",
        advice: "Remove them where the app gets the text, such as from a page or a document.",
        apply: without_invisible_signs,
    },
];

/// The request in its usual form as far as these repairs go.
pub(super) fn repaired(chat: &Chat, repairs: &[&'static Repair]) -> Chat {
    let mut chat = chat.clone();
    repairs.iter().for_each(|repair| (repair.apply)(&mut chat));
    chat
}

/// The repairs that change something. Some have work only after another one.
pub(super) fn needed(chat: &Chat) -> Vec<&'static Repair> {
    let mut chat = chat.clone();
    let mut found = Vec::new();
    for repair in &REPAIRS {
        let before = chat.clone();
        (repair.apply)(&mut chat);
        let is_same =
            (&before.messages, &before.tools, &before.extra) == (&chat.messages, &chat.tools, &chat.extra);
        if !is_same {
            found.push(repair);
        }
    }
    found
}

impl PartialEq for Repair {
    fn eq(&self, other: &Self) -> bool {
        self.change == other.change
    }
}

impl Investigation<'_> {
    pub(super) fn repair_form(&mut self) -> Result<bool, Failure> {
        const ALL: &str = "With the same request in its usual form";
        /// Letters less that could already make a difference by themselves.
        const MUCH: usize = 400;
        let all = needed(&self.chat);
        if self.has_tried_form || all.is_empty() || !self.lab.may_help(&repaired(&self.chat, &all), ALL)? {
            return Ok(false);
        }
        let count = all.len();
        let found = minimise(all, 2 * count, |some| self.lab.seems_gone(&repaired(&self.chat, some), ALL))?;
        let changes: Vec<_> = found.iter().map(|repair| repair.change.to_owned()).collect();
        let change = format!("With {}", parts::joined(&changes));
        let chat = repaired(&self.chat, &found);
        if !self.try_change(&chat, change)? {
            return Ok(false);
        }
        let letters = |chat: &Chat| chat.messages.iter().map(|one| one.to_string().len()).sum::<usize>();
        if letters(&self.chat) > letters(&chat) + MUCH && !self.is_good_at_full_length(&chat)? {
            return Ok(false);
        }
        let Some(first) = found.first() else { return Ok(false) };
        let each = |text: fn(&Repair) -> &'static str| {
            found.iter().map(|repair| text(repair)).collect::<Vec<_>>().join(" ")
        };
        let fix = advice(FixKind::Request, &each(|repair| repair.advice), true);
        self.conclude(first.kind, each(|repair| repair.summary), fix);
        Ok(true)
    }
}

fn is_text_only(message: &Value) -> bool {
    match message.get("content") {
        Some(Value::String(_)) => true,
        Some(Value::Array(pieces)) => {
            !pieces.is_empty()
                && pieces.iter().all(|piece| piece.get("type").and_then(Value::as_str) == Some("text"))
        }
        _ => false,
    }
}

fn has_calls(message: &Value) -> bool {
    message.get("tool_calls").and_then(Value::as_array).is_some_and(|calls| !calls.is_empty())
}

fn usual_tools(chat: &mut Chat) {
    if chat.tools.is_empty()
        && let Some(Value::Array(functions)) = chat.extra.get("functions").cloned()
    {
        chat.tools =
            functions.into_iter().map(|function| json!({"type": "function", "function": function})).collect();
        chat.extra.shift_remove("functions");
        chat.extra.shift_remove("function_call");
    }
    for tool in &mut chat.tools {
        let Some(fields) = tool.as_object_mut().filter(|fields| !fields.contains_key("function")) else {
            continue;
        };
        if !fields.get("name").is_some_and(Value::is_string) {
            continue;
        }
        let mut function = std::mem::take(fields);
        function.shift_remove("type");
        if let Some(schema) = function.shift_remove("input_schema") {
            function.entry("parameters").or_insert(schema);
        }
        *tool = json!({"type": "function", "function": function});
    }
}

const SCHEMAS: [&str; 2] = ["/function/parameters", "/function/input_schema"];

fn whole_schemas(chat: &mut Chat) {
    let schemas = chat.tools.iter_mut().filter_map(|tool| {
        let place = SCHEMAS.iter().find(|place| tool.pointer(place).is_some())?;
        tool.pointer_mut(place)
    });
    for schema in schemas {
        let whole = schema.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok());
        if let Some(whole) = whole.filter(Value::is_object) {
            *schema = whole;
        }
    }
}

fn without_references(chat: &mut Chat) {
    /// A definition can contain itself, and then this never comes to an end.
    const MOST: usize = 100;
    /// `left` is how many references may still be replaced.
    fn resolve(value: &mut Value, all: &Value, left: &mut usize) {
        let place = value.get("$ref").and_then(Value::as_str).and_then(|place| place.strip_prefix('#'));
        if let Some(definition) = place.and_then(|place| all.pointer(place)).cloned()
            && let Some(fields) = value.as_object_mut()
            && *left > 0
        {
            *left -= 1;
            fields.shift_remove("$ref");
            for (name, part) in definition.as_object().into_iter().flatten() {
                fields.entry(name.clone()).or_insert_with(|| part.clone());
            }
            return resolve(value, all, left);
        }
        match value {
            _ if *left == 0 => {}
            Value::Object(fields) => fields.values_mut().for_each(|part| resolve(part, all, left)),
            Value::Array(items) => items.iter_mut().for_each(|part| resolve(part, all, left)),
            _ => {}
        }
    }
    for schema in chat.tools.iter_mut().filter_map(|tool| tool.pointer_mut("/function/parameters")) {
        let mut whole = schema.clone();
        let Some(fields) = whole.as_object_mut() else { continue };
        let definitions = [fields.shift_remove("$defs"), fields.shift_remove("definitions")];
        if definitions.iter().all(Option::is_none) {
            continue;
        }
        resolve(&mut whole, schema, &mut { MOST });
        // With a reference to something that is gone, a server can refuse all of it.
        if !whole.to_string().contains("\"$ref\"") {
            *schema = whole;
        }
    }
}

fn tools_from_text(chat: &mut Chat) {
    if !chat.tools.is_empty() {
        return;
    }
    let rules = chat.messages.iter().filter(|message| is_rules(message)).filter_map(text_of);
    let text = rules.collect::<Vec<_>>().join("\n");
    chat.tools = [typed_tools(&text), json_tools(&text)].concat();
    let mut names = BTreeSet::new();
    chat.tools
        .retain(|tool| tool.pointer("/function/name").is_some_and(|name| names.insert(name.to_string())));
}

/// A definition that is not complete yet.
#[derive(Default)]
struct Open {
    name: String,
    said: String,
    fields: Map<String, Value>,
    needed: Vec<Value>,
}

/// Definitions such as "type look_up = (_: { number: string }) => any;" with comments in front.
fn typed_tools(text: &str) -> Vec<Value> {
    let comment = |line: &str| line.trim().strip_prefix("//").map(|text| text.trim().to_owned());
    let mut tools = Vec::new();
    let mut said: Vec<String> = Vec::new();
    let mut open: Option<Open> = None;
    for line in text.lines().map(str::trim) {
        if let Some(text) = comment(line) {
            said.push(text);
            continue;
        }
        let words = std::mem::take(&mut said).join(" ");
        let head = line.strip_prefix("type ").and_then(|rest| rest.split_once('='));
        if let Some((name, rest)) = head.filter(|(_, rest)| rest.trim_start().starts_with('(')) {
            open = Some(Open { name: name.trim().to_owned(), said: words.clone(), ..Open::default() });
            if !rest.contains("=>") {
                continue;
            }
        }
        if line.contains("=>")
            && let Some(Open { name, said, fields, needed }) = open.take()
        {
            let parameters = json!({"type": "object", "properties": fields, "required": needed});
            let function = json!({"name": name, "description": said, "parameters": parameters});
            tools.push(json!({"type": "function", "function": function}));
        } else if let Some(Open { fields, needed, .. }) = &mut open
            && let Some((name, kind)) = line.trim_end_matches([',', ';']).split_once(':')
        {
            let kind = match kind.trim() {
                kind @ ("string" | "number" | "boolean") => kind,
                "integer" => "integer",
                kind if kind.ends_with("[]") => "array",
                kind if kind.starts_with('"') => "string",
                _ => "object",
            };
            let field = name.trim().trim_end_matches('?').to_owned();
            if !name.trim().ends_with('?') {
                needed.push(field.clone().into());
            }
            fields.insert(field, json!({"type": kind, "description": words}));
        }
    }
    tools
}

/// Definitions in JSON, alone or in a list.
fn json_tools(text: &str) -> Vec<Value> {
    fn is_tool(value: &Value) -> bool {
        let function = value.get("function").unwrap_or(value);
        let schema = function.get("parameters").or_else(|| function.get("input_schema"));
        function.get("name").is_some_and(Value::is_string) && schema.is_some_and(Value::is_object)
    }
    let mut chat = Chat::default();
    let mut rest = text;
    while let Some(start) = rest.find(['{', '[']) {
        rest = rest.get(start..).unwrap_or_default();
        let mut values = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        let value = values.next().and_then(Result::ok);
        let end = if value.is_some() { values.byte_offset() } else { 1 };
        rest = rest.get(end.max(1)..).unwrap_or_default();
        match value {
            Some(Value::Array(items)) => chat.tools.extend(items.into_iter().filter(is_tool)),
            Some(value) if is_tool(&value) => chat.tools.push(value),
            _ => {}
        }
    }
    usual_tools(&mut chat);
    chat.tools
}

fn usual_rules(chat: &mut Chat) {
    const FIELDS: [&str; 4] = ["system", "instructions", "system_prompt", "systemPrompt"];
    if chat.messages.iter().any(is_rules) {
        return;
    }
    let text = |value: &Value| text_of(&json!({"content": value})).filter(|text| !text.trim().is_empty());
    let Some((field, text)) = FIELDS.iter().find_map(|field| Some((*field, text(chat.extra.get(*field)?)?)))
    else {
        return;
    };
    chat.extra.shift_remove(field);
    chat.messages.insert(0, json!({"role": "system", "content": text}));
}

fn usual_roles(chat: &mut Chat) {
    for message in &mut chat.messages {
        let usual = match role(message) {
            "developer" => "system",
            "function" => "tool",
            "model" | "bot" | "ai" => "assistant",
            "human" => "user",
            _ => continue,
        };
        if let Some(fields) = message.as_object_mut() {
            fields.insert("role".to_owned(), usual.into());
        }
    }
}

fn single_pieces(chat: &mut Chat) {
    for message in chat.messages.iter_mut().filter(|message| is_text_only(message)) {
        if message.get("content").is_some_and(Value::is_array)
            && let Some(text) = text_of(message)
            && let Some(fields) = message.as_object_mut()
        {
            fields.insert("content".to_owned(), text.into());
        }
    }
}

/// Leaves out a run of messages if the same run follows directly after it.
fn single_messages(chat: &mut Chat) {
    let mut length = chat.messages.len() / 2;
    while length > 0 {
        let is_twice = |start: &usize| {
            let run = chat.messages.get(*start..start + length);
            let is_by_app = run.is_some_and(|run| match run {
                // A person can say "yes" twice, or "go on".
                [one] => one.to_string().len() > 80 && !has_calls(one),
                // An agent can call the same tool again and get the same result.
                _ => run.iter().any(|one| role(one) == "user" || is_rules(one)),
            });
            is_by_app && run == chat.messages.get(start + length..start + 2 * length)
        };
        match (0..chat.messages.len()).find(is_twice) {
            Some(start) => _ = chat.messages.drain(start..start + length),
            None => length -= 1,
        }
        length = length.min(chat.messages.len() / 2);
    }
}

fn id_of(value: &Value, field: &str) -> Option<String> {
    value.get(field)?.as_str().filter(|id| !id.is_empty()).map(str::to_owned)
}

fn results_in_order(chat: &mut Chat) {
    let mut index = 0;
    while let Some(message) = chat.messages.get(index) {
        let calls = message.get("tool_calls").and_then(Value::as_array).into_iter().flatten();
        let ids: Vec<_> = calls.filter_map(|call| id_of(call, "id")).collect();
        let mut place = index + 1;
        for id in ids {
            let is_result =
                |one: &&Value| role(one) == "tool" && id_of(one, "tool_call_id").as_ref() == Some(&id);
            let among = |message: Option<&Value>| message.is_some_and(|message| role(message) == "tool");
            let found = chat.messages.iter().skip(index + 1).position(|one| is_result(&one));
            let Some(at) = found.map(|at| at + index + 1) else { continue };
            // Results of the same step can come in any order.
            if (place..at).any(|between| !among(chat.messages.get(between))) {
                let result = chat.messages.remove(at);
                chat.messages.insert(place, result);
            }
            place += 1;
        }
        index += 1;
    }
}

fn own_ids(chat: &mut Chat) {
    let calls = chat.messages.iter().filter_map(|message| message.get("tool_calls")?.as_array()).flatten();
    let ids: Vec<_> = calls.filter_map(|call| id_of(call, "id")).collect();
    if ids.iter().collect::<BTreeSet<_>>().len() == ids.len() {
        return;
    }
    let mut count = 0;
    // The calls of the last step whose results are still to come, with their old ids and the new ones.
    let mut open: Vec<(String, String)> = Vec::new();
    for message in &mut chat.messages {
        if let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) {
            open.clear();
            for call in calls {
                let (Some(id), Some(fields)) = (id_of(call, "id"), call.as_object_mut()) else { continue };
                count += 1;
                let own = format!("call{count:05}");
                fields.insert("id".to_owned(), own.clone().into());
                open.push((id, own));
            }
        } else if let Some(id) = id_of(message, "tool_call_id")
            && let Some(at) = open.iter().position(|(old, _)| *old == id)
            && let Some(fields) = message.as_object_mut()
        {
            fields.insert("tool_call_id".to_owned(), open.remove(at).1.into());
        }
    }
}

fn no_empty_messages(chat: &mut Chat) {
    let last = chat.messages.len().saturating_sub(1);
    let mut index = 0;
    chat.messages.retain(|message| {
        index += 1;
        let is_empty = match message.get("content") {
            None | Some(Value::Null) => true,
            Some(_) => is_text_only(message) && text_of(message).is_none_or(|text| text.trim().is_empty()),
        };
        // A result without a text says at least that the call is done.
        let can_go = role(message) != "tool" && !says_more(message) && index - 1 < last;
        !(is_empty && can_go)
    });
}

/// Whether a message has more than a text, such as calls in the form of older apps.
fn says_more(message: &Value) -> bool {
    let is_nothing =
        |value: &Value| value.is_null() || value == "" || value.as_array().is_some_and(Vec::is_empty);
    let fields = message.as_object().into_iter().flatten();
    fields
        .into_iter()
        .any(|(name, value)| !["role", "content", "name"].contains(&name.as_str()) && !is_nothing(value))
}

fn single_rules(chat: &mut Chat) {
    let is_first = chat.messages.first().is_some_and(is_rules);
    let count = chat.messages.iter().filter(|message| is_rules(message) && is_text_only(message)).count();
    if count == 0 || (count == 1 && is_first) {
        return;
    }
    let mut texts = Vec::new();
    chat.messages.retain(|message| {
        let goes = is_rules(message) && is_text_only(message);
        if goes {
            texts.extend(text_of(message));
        }
        !goes
    });
    chat.messages.insert(0, json!({"role": "system", "content": texts.join("\n\n")}));
}

fn joined_messages(chat: &mut Chat) {
    let mut joined: Vec<Value> = Vec::new();
    for message in std::mem::take(&mut chat.messages) {
        let plain = |message: &Value| is_text_only(message) && !has_calls(message) && role(message) != "tool";
        if let Some(before) = joined.last_mut()
            && role(before) == role(&message)
            && plain(before)
            && plain(&message)
            && let (Some(one), Some(other)) = (text_of(before), text_of(&message))
        {
            parts::set_text(before, &format!("{one}\n\n{other}"));
            continue;
        }
        joined.push(message);
    }
    chat.messages = joined;
}

fn single_json(chat: &mut Chat) {
    let decoded = |text: &str| {
        let inner: String = serde_json::from_str(text.trim()).ok()?;
        serde_json::from_str::<Value>(&inner)
            .is_ok_and(|value| value.is_object() || value.is_array())
            .then_some(inner)
    };
    for message in &mut chat.messages {
        if role(message) == "tool"
            && let Some(text) = text_of(message).and_then(|text| decoded(&text))
        {
            parts::set_text(message, &text);
        }
        let calls = message.get_mut("tool_calls").and_then(Value::as_array_mut);
        for call in calls.into_iter().flatten() {
            if let Some(arguments) = call.pointer_mut("/function/arguments")
                && let Some(text) = arguments.as_str().and_then(decoded)
            {
                *arguments = text.into();
            }
        }
    }
}

/// Changes the text of every message for which this returns another one.
fn change_texts(chat: &mut Chat, change: impl Fn(&str) -> Option<String>) {
    for message in chat.messages.iter_mut().filter(|message| is_text_only(message)) {
        if let Some(text) = text_of(message).and_then(|text| change(&text)) {
            parts::set_text(message, &text);
        }
    }
}

/// The codes of letters in a text, such as the four digits after \u.
fn codes_of_letters(text: &str) -> Vec<&str> {
    let codes = text.split("\\u").skip(1).filter_map(|piece| piece.get(..4));
    codes.filter(|code| code.chars().all(|letter| letter.is_ascii_hexdigit())).collect()
}

fn without_codes(chat: &mut Chat) {
    /// Fewer can be an example in a text about code.
    const LEAST: usize = 3;
    for call in
        chat.messages.iter_mut().filter_map(|message| message.get_mut("tool_calls")?.as_array_mut()).flatten()
    {
        if let Some(arguments) = call.pointer_mut("/function/arguments")
            && let Some(text) = arguments.as_str().filter(|text| !codes_of_letters(text).is_empty())
            && let Ok(value) = serde_json::from_str::<Value>(text)
        {
            *arguments = value.to_string().into();
        }
    }
    change_texts(chat, |text| {
        let has_no_lines = !text.trim().contains('\n') && text.matches("\\n").count() >= LEAST;
        let has_letters = codes_of_letters(text).len() >= LEAST;
        // JSON has them for a reason, and models know it.
        if !(has_no_lines || has_letters) || serde_json::from_str::<Value>(text).is_ok() {
            return None;
        }
        let quoted = format!(
            "\"{}\"",
            text.replace("\\\"", "\"").replace('"', "\\\"").replace('\n', "\\n").replace('\t', "\\t")
        );
        serde_json::from_str(&quoted).ok()
    });
}

fn without_html_codes(chat: &mut Chat) {
    const CODES: [(&str, &str); 8] = [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&#x27;", "'"),
        ("&apos;", "'"),
        ("&nbsp;", " "),
        // The last one, or "&amp;lt;" would become "<".
        ("&amp;", "&"),
    ];
    const LEAST: usize = 3;
    change_texts(chat, |text| {
        let count: usize = CODES.iter().map(|(code, _)| text.matches(code).count()).sum();
        (count >= LEAST)
            .then(|| CODES.iter().fold(text.to_owned(), |text, (code, sign)| text.replace(code, sign)))
    });
}

fn without_terminal_codes(chat: &mut Chat) {
    change_texts(chat, |text| {
        let mut result = String::with_capacity(text.len());
        let mut pieces = text.split('\u{1b}');
        result.push_str(pieces.next()?);
        let mut is_changed = false;
        for piece in pieces {
            is_changed = true;
            let rest = piece.strip_prefix('[').and_then(|codes| {
                let end = codes.find(|letter: char| letter.is_ascii_alphabetic())?;
                codes.get(end + 1..)
            });
            result.push_str(rest.unwrap_or(piece));
        }
        is_changed.then_some(result)
    });
}

fn without_invisible_signs(chat: &mut Chat) {
    let is_invisible = |letter: char| {
        matches!(
            letter,
            '\u{ad}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'
                ..='\u{202e}' | '\u{2060}' | '\u{feff}'
        )
    };
    change_texts(chat, |text| {
        text.contains(is_invisible).then(|| text.chars().filter(|letter| !is_invisible(*letter)).collect())
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn chat(messages: Value) -> Chat {
        Chat { messages: messages.as_array().unwrap().clone(), ..Chat::default() }
    }

    fn say(role: &str, text: &str) -> Value {
        json!({"role": role, "content": text})
    }

    /// The names of the repairs that are needed, and the messages after all of them.
    fn after(messages: Value) -> (Vec<&'static str>, Vec<Value>) {
        let chat = chat(messages);
        let all = needed(&chat);
        (all.iter().map(|repair| repair.change).collect(), repaired(&chat, &all).messages)
    }

    #[test]
    fn a_usual_request_needs_no_repair() {
        let call = json!({"id": "a", "function": {"name": "read", "arguments": "{\"path\": \"a\\nb\"}"}});
        let usual = json!([say("system", "Be brief."), say("user", "Use \\n for a new line, and &amp; for &."),
            {"role": "assistant", "content": null, "tool_calls": [call]},
            {"role": "tool", "tool_call_id": "a", "content": "{\"text\": \"one\\ntwo\\nthree\\nfour\"}"},
            say("assistant", ""), say("user", "Yes.")]);
        let mut full = usual.clone();
        full[4] = say("assistant", "Done.");
        assert_eq!(after(full).0, [""; 0]);
        assert_eq!(after(usual).0, ["no empty messages"]);
    }

    #[test]
    fn messages_come_into_their_order() {
        let call = |id: &str| json!({"id": id, "function": {"name": "read", "arguments": "{}"}});
        let result = |id: &str, text: &str| json!({"role": "tool", "tool_call_id": id, "content": text});
        let (_, messages) = after(json!([say("user", "Read both."), say("developer", "Be brief."),
            {"role": "assistant", "content": "", "tool_calls": [call("a"), call("b")]}, result("b", "two"),
            say("user", "Quick!"), result("a", "one")]));
        let roles: Vec<_> = messages.iter().map(role).collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool", "tool", "user"]);
        assert_eq!(
            (messages[3]["content"].as_str(), messages[4]["content"].as_str()),
            (Some("one"), Some("two"))
        );
    }

    #[test]
    fn what_an_agent_really_did_stays() {
        let call = json!([{"id": "a", "function": {"name": "check_status", "arguments": "{}"}}]);
        let step = [
            json!({"role": "assistant", "content": null, "tool_calls": call}),
            json!({"role": "tool", "tool_call_id": "a", "content": "pending"}),
        ];
        let start = say("user", "Tell me when it is done.");
        let twice = after(json!([start, step[0], step[1], step[0], step[1]]));
        assert_eq!((twice.0.contains(&"every message only once"), twice.1.len()), (false, 5));
        // Calls in the form of older apps.
        let old = json!({"role": "assistant", "content": null, "function_call": {"name": "read", "arguments": "{}"}});
        assert_eq!(after(json!([start, old, say("user", "Go on.")])).1.len(), 3);
    }

    #[test]
    fn a_history_that_was_added_twice_is_left_out_once() {
        let turns = [say("user", "What is in a?"), say("assistant", "One line.")];
        let (repairs, messages) = after(json!([
            say("system", "Be brief."),
            turns[0],
            turns[1],
            turns[0],
            turns[1],
            say("user", "And b?")
        ]));
        assert_eq!(repairs, ["every message only once"]);
        assert_eq!(messages.len(), 4);
        assert!(
            after(json!([say("user", "go on"), say("assistant", "a"), say("user", "go on")])).0.is_empty()
        );
    }

    #[test]
    fn calls_with_the_same_id_get_their_own() {
        let step = |text: &str| {
            [
                json!({"role": "assistant", "content": "", "tool_calls": [{"id": "x", "function": {"name": "f", "arguments": "{}"}}]}),
                json!({"role": "tool", "tool_call_id": "x", "content": text}),
            ]
        };
        let ([a, b], [c, d]) = (step("one"), step("two"));
        let (repairs, messages) = after(json!([say("user", "Go"), a, b, c, d]));
        assert_eq!(repairs, ["an id of its own for every call"]);
        assert_eq!(messages[2]["tool_call_id"], messages[1]["tool_calls"][0]["id"]);
        assert_ne!(messages[2]["tool_call_id"], messages[4]["tool_call_id"]);
    }

    #[test]
    fn text_that_was_encoded_once_too_often_is_decoded() {
        let text = |text: &str, role: &str| after(json!([say(role, text)])).1[0]["content"].clone();
        assert_eq!(text("\"{\\\"a\\\": 1}\"", "tool"), "{\"a\": 1}");
        assert_eq!(text("one\\ntwo \\\"x\\\"\\nthree\\nfour", "user"), "one\ntwo \"x\"\nthree\nfour");
        assert_eq!(text("Gr\\u00fc\\u00dfe\\u002e", "user"), "Gr\u{fc}\u{df}e.");
        assert_eq!(text("&lt;b&gt; &amp;lt;", "tool"), "<b> &lt;");
        let call = json!([{"id": "a", "function": {"name": "find", "arguments": "{\"word\": \"\\u811a\"}"}}]);
        let (_, messages) = after(json!([{"role": "assistant", "content": null, "tool_calls": call}]));
        assert_eq!(messages[0]["tool_calls"][0]["function"]["arguments"], "{\"word\":\"\u{811a}\"}");
        assert_eq!(text("\u{1b}[31mred\u{1b}[0m", "tool"), "red");
        assert_eq!(text("pass\u{200b}word\u{feff}", "user"), "password");
    }

    #[test]
    fn reads_tools_that_stand_in_the_system_prompt() {
        let typed = "Be short.\nnamespace functions {\n\n// Bookings of a bay.\ntype schedule = (_: {\n// Number, 1 to 9\n\
                     bay: number,\nday?: string,\n}) => any;\n\n// The time.\ntype now = () => any;\n\n}";
        let as_json = "Tools: [{\"name\": \"now\", \"input_schema\": {\"type\": \"object\"}}]\nExample: {\"name\": \"x\"}";
        let tools = |text: &str| {
            let mut chat =
                Chat { messages: vec![json!({"role": "system", "content": text})], ..Chat::default() };
            tools_from_text(&mut chat);
            chat.tools
        };
        let found = tools(typed);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0]["function"],
            json!({"name": "schedule", "description": "Bookings of a bay.", "parameters": {
                "type": "object", "required": ["bay"], "properties": {
                    "bay": {"type": "number", "description": "Number, 1 to 9"},
                    "day": {"type": "string", "description": ""}}}})
        );
        assert_eq!(found[1]["function"]["name"], "now");
        let found = tools(as_json);
        assert_eq!(
            found,
            [json!({"type": "function", "function": {"name": "now", "parameters": {"type": "object"}}})]
        );
        assert!(tools("Use the tool look, and give it a path.").is_empty());
    }

    #[test]
    fn fields_of_other_apis_are_moved() {
        let mut chat = chat(json!([say("user", "Read a")]));
        let extra =
            json!({"functions": [{"name": "read", "parameters": {}}], "system": "Be brief.", "top_p": 1});
        chat.extra = extra.as_object().unwrap().clone();
        let all = needed(&chat);
        let chat = repaired(&chat, &all);
        assert_eq!(chat.tools, [json!({"type": "function", "function": {"name": "read", "parameters": {}}})]);
        assert_eq!(chat.messages[0], say("system", "Be brief."));
        assert_eq!(chat.extra.len(), 1);
        let mut other = Chat {
            tools: vec![json!({"name": "read", "input_schema": {"type": "object"}})],
            ..Chat::default()
        };
        usual_tools(&mut other);
        assert_eq!(other.tools[0]["function"]["parameters"]["type"], "object");
    }
}

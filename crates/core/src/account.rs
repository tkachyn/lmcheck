//! Accounts for every part of a request: does the prompt that the server builds contain it?
//!
//! Searching the prompt for the text that was sent is wrong in both directions. Templates escape, trim and split text,
//! which looks like a loss, and a lost text can stand elsewhere in the prompt. So the request is changed instead: a part
//! has arrived if a word that was put into it appears, and it is lost only if the prompt stays exactly the same
//! whatever the part contains.

use serde_json::Value;

use crate::engine::{Answer, Chat};
use crate::http::Failure;

/// What a part of a request is. Tool fields are nested if they are inside another field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    System,
    User,
    /// What the assistant said, alone or next to a tool call.
    Assistant,
    ToolArguments,
    ToolResult,
    ToolDescription,
    FieldName {
        nested: bool,
    },
    FieldDescription {
        nested: bool,
    },
    AllowedValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub role: Role,
    /// Where a tool field is, such as `edits[].path`. Empty for everything else.
    pub field: String,
    place: Place,
}

impl Part {
    /// The pointer to the function that a tool field belongs to.
    fn tool(&self) -> String {
        let (Place::Text(pointer) | Place::Json(pointer) | Place::Name(pointer, _)) = &self.place;
        pointer.split('/').take(4).collect::<Vec<_>>().join("/")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// A JSON pointer to a text.
    Text(String),
    /// A JSON pointer to a text that holds JSON.
    Json(String),
    /// A JSON pointer to a schema, and the name of one of its properties.
    Name(String, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fate {
    Arrived,
    /// The prompt does not depend on this part.
    Lost,
    /// The prompt depends on the part but does not show it, or the part has no word that could be changed.
    Unclear,
}

pub(crate) type Account = Vec<(Part, Fate)>;

/// Finds out what happened to every part of `chat`. The error is the server's refusal of the request itself.
pub(crate) fn account(
    chat: &Chat,
    render: &dyn Fn(&Chat) -> Result<Answer<String>, Failure>,
) -> Result<Answer<Account>, Failure> {
    let original = match render(chat)? {
        Ok(prompt) => prompt,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let request = Request::new(chat);
    let parts = request.parts();
    let mut words = Words::unused_in(&request.0);
    let all: Vec<usize> = (0..parts.len()).collect();
    let (changed, marks) = request.with_words(&parts, &all, &mut words);
    let prompt = render(&changed.into_chat(chat))?.unwrap_or_default().to_lowercase();
    let arrived =
        |index: &usize| marks.iter().any(|(marked, word)| marked == index && prompt.contains(word.as_str()));
    let mut fates = vec![Fate::Unclear; parts.len()];
    let mut suspects = Vec::new();
    for index in all {
        if !marks.iter().any(|(marked, _)| *marked == index) {
            continue;
        }
        if arrived(&index) {
            set(&mut fates, index, Fate::Arrived);
        } else {
            suspects.push(index);
        }
    }
    let ignores = |group: &[usize], words: &mut Words| {
        // The second time with other words, in case the first ones happened to have no effect.
        for _ in 0..2 {
            let (changed, _) = request.with_words(&parts, group, words);
            if render(&changed.into_chat(chat))?.as_ref() != Ok(&original) {
                return Ok(false);
            }
        }
        Ok::<_, Failure>(true)
    };
    // Lost parts usually come together, so whole groups are tried before single parts.
    let mut groups = vec![suspects];
    while let Some(group) = groups.pop() {
        if group.is_empty() {
            continue;
        }
        if ignores(&group, &mut words)? {
            for index in group {
                set(&mut fates, index, Fate::Lost);
            }
        } else if group.len() > 1 {
            let (left, right) = group.split_at(group.len() / 2);
            groups.extend([left.to_vec(), right.to_vec()]);
        }
    }
    Ok(Ok(parts.into_iter().zip(fates).collect()))
}

/// Whether `remedy` brings back the chosen parts, which are given by their position in the account: a new word is put
/// into each of them, the remedy is applied, and the prompt has to contain all of these words.
pub(crate) fn helps(
    chat: &Chat,
    chosen: &[usize],
    remedy: impl Fn(&Chat) -> Chat,
    render: &dyn Fn(&Chat) -> Result<Answer<String>, Failure>,
) -> Result<bool, Failure> {
    let request = Request::new(chat);
    let (changed, marks) = request.with_words(&request.parts(), chosen, &mut Words::unused_in(&request.0));
    let Ok(prompt) = render(&remedy(&changed.into_chat(chat)))? else { return Ok(false) };
    let prompt = prompt.to_lowercase();
    Ok(marks.len() == chosen.len() && marks.iter().all(|(_, word)| prompt.contains(word.as_str())))
}

/// The positions of the parts that are lost and for which `wanted` holds.
pub(crate) fn lost(account: &Account, wanted: impl Fn(Role) -> bool) -> Vec<usize> {
    let parts = account.iter().enumerate();
    parts
        .filter(|(_, (part, fate))| *fate == Fate::Lost && wanted(part.role))
        .map(|(index, _)| index)
        .collect()
}

/// Repeats lost tool fields, which are given by their position in the account, in the description of their tool.
pub(crate) fn repeat_in_tool_descriptions(chat: &Chat, lost: &[usize]) -> Chat {
    let mut request = Request::new(chat);
    let parts = request.parts();
    let mut repeated: Vec<(String, &str)> = Vec::new();
    for part in lost.iter().filter_map(|index| parts.get(*index)) {
        let tool = part.tool();
        if part.field.is_empty() || repeated.contains(&(tool.clone(), &part.field)) {
            continue;
        }
        let text_of = |other: &Part| match &other.place {
            Place::Text(pointer) => request.0.pointer(pointer)?.as_str().map(str::to_owned),
            Place::Json(_) | Place::Name(..) => None,
        };
        let same_field = || parts.iter().filter(|other| other.tool() == tool && other.field == part.field);
        let descriptions = same_field().filter(|other| matches!(other.role, Role::FieldDescription { .. }));
        let values: Vec<_> =
            same_field().filter(|other| other.role == Role::AllowedValue).filter_map(text_of).collect();
        let mut line = format!("\n{}:", part.field);
        for text in descriptions.filter_map(text_of) {
            line = format!("{line} {text}");
        }
        if !values.is_empty() {
            line = format!("{line} Allowed values: {}.", values.join(", "));
        }
        repeated.push((tool.clone(), &part.field));
        if let Some(Value::String(description)) = request.0.pointer_mut(&format!("{tool}/description")) {
            description.push_str(&line);
        }
    }
    request.into_chat(chat)
}

fn set(fates: &mut [Fate], index: usize, fate: Fate) {
    if let Some(slot) = fates.get_mut(index) {
        *slot = fate;
    }
}

/// The messages and tools of a chat as one JSON value, so that every part has a pointer.
#[derive(Clone)]
struct Request(Value);

impl Request {
    fn new(chat: &Chat) -> Self {
        Self(serde_json::json!({"messages": chat.messages, "tools": chat.tools}))
    }

    fn into_chat(mut self, like: &Chat) -> Chat {
        let mut take = |key: &str| match self.0.get_mut(key).map(Value::take) {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        };
        Chat { messages: take("messages"), tools: take("tools"), ..like.clone() }
    }

    fn parts(&self) -> Vec<Part> {
        let mut parts = Vec::new();
        let list = |key: &str| self.0.get(key).and_then(Value::as_array).into_iter().flatten().enumerate();
        for (index, message) in list("messages") {
            add_message(&mut parts, &format!("/messages/{index}"), message);
        }
        for (index, tool) in list("tools") {
            let at = format!("/tools/{index}/function");
            if tool.pointer("/function/description").is_some_and(Value::is_string) {
                parts.push(Part {
                    role: Role::ToolDescription,
                    field: String::new(),
                    place: Place::Text(format!("{at}/description")),
                });
            }
            if let Some(schema) = tool.pointer("/function/parameters") {
                add_schema(&mut parts, &format!("{at}/parameters"), schema, "", 0);
            }
        }
        parts
    }

    /// Puts a new word into each of the chosen parts. Parts without a word to replace stay as they are.
    fn with_words(
        &self,
        parts: &[Part],
        chosen: &[usize],
        words: &mut Words,
    ) -> (Self, Vec<(usize, String)>) {
        let mut request = self.clone();
        let mut marks = Vec::new();
        // Fields inside a field come after it, and renaming that one first would move them.
        for index in chosen.iter().rev() {
            let Some(part) = parts.get(*index) else { continue };
            let word = words.next();
            if request.mark(&part.place, &word).is_some() {
                marks.push((*index, word));
            }
        }
        (request, marks)
    }

    fn mark(&mut self, place: &Place, word: &str) -> Option<()> {
        match place {
            Place::Text(pointer) => {
                let text = self.0.pointer_mut(pointer)?;
                *text = Value::String(replace_longest_word(text.as_str()?, word)?);
            }
            Place::Json(pointer) => {
                let text = self.0.pointer_mut(pointer)?;
                let mut arguments: Value = serde_json::from_str(text.as_str()?).ok()?;
                let inner = first_text(&mut arguments)?;
                *inner = replace_longest_word(inner, word)?;
                *text = Value::String(arguments.to_string());
            }
            Place::Name(pointer, name) => {
                let schema = self.0.pointer_mut(pointer)?;
                let properties = schema.get_mut("properties")?.as_object_mut()?;
                // The order of the fields has to stay, because it is part of the prompt.
                *properties = std::mem::take(properties)
                    .into_iter()
                    .map(|(key, property)| (if key == *name { word.to_owned() } else { key }, property))
                    .collect();
                for required in schema.get_mut("required").and_then(Value::as_array_mut).into_iter().flatten()
                {
                    if required == name {
                        *required = Value::String(word.to_owned());
                    }
                }
            }
        }
        Some(())
    }
}

fn add_message(parts: &mut Vec<Part>, at: &str, message: &Value) {
    let role = match message.get("role").and_then(Value::as_str) {
        Some("system" | "developer") => Role::System,
        Some("user") => Role::User,
        Some("assistant") => Role::Assistant,
        Some("tool") => Role::ToolResult,
        _ => return,
    };
    let mut add = |role, place| parts.push(Part { role, field: String::new(), place });
    match message.get("content") {
        Some(Value::String(text)) if !text.is_empty() => add(role, Place::Text(format!("{at}/content"))),
        Some(Value::Array(pieces)) => {
            for (index, piece) in pieces.iter().enumerate() {
                if piece.get("text").is_some_and(Value::is_string) {
                    add(role, Place::Text(format!("{at}/content/{index}/text")));
                }
            }
        }
        _ => {}
    }
    let calls = message.get("tool_calls").and_then(Value::as_array).into_iter().flatten();
    for (index, call) in calls.enumerate() {
        if call.pointer("/function/arguments").is_some_and(Value::is_string) {
            let pointer = format!("{at}/tool_calls/{index}/function/arguments");
            add(Role::ToolArguments, Place::Json(pointer));
        }
    }
}

/// Deeper schemas than this are not looked into.
const MAX_DEPTH: usize = 16;

fn add_schema(parts: &mut Vec<Part>, at: &str, schema: &Value, field: &str, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let mut add = |role, field: &str, place| parts.push(Part { role, field: field.to_owned(), place });
    // The description of the whole parameter object says nothing about a field.
    if !field.is_empty() && schema.get("description").is_some_and(Value::is_string) {
        let role = Role::FieldDescription { nested: is_nested(field) };
        add(role, field, Place::Text(format!("{at}/description")));
    }
    for (index, value) in schema.get("enum").and_then(Value::as_array).into_iter().flatten().enumerate() {
        if value.is_string() {
            add(Role::AllowedValue, field, Place::Text(format!("{at}/enum/{index}")));
        }
    }
    let properties = schema.get("properties").and_then(Value::as_object);
    for (name, property) in properties.into_iter().flatten() {
        let inner = if field.is_empty() { name.clone() } else { format!("{field}.{name}") };
        let place = Place::Name(at.to_owned(), name.clone());
        let role = Role::FieldName { nested: is_nested(&inner) };
        parts.push(Part { role, field: inner.clone(), place });
        let pointer = format!("{at}/properties/{}", name.replace('~', "~0").replace('/', "~1"));
        add_schema(parts, &pointer, property, &inner, depth + 1);
    }
    if let Some(items) = schema.get("items").filter(|items| items.is_object()) {
        add_schema(parts, &format!("{at}/items"), items, &format!("{field}[]"), depth + 1);
    }
    for choice in ["anyOf", "oneOf", "allOf"] {
        let choices = schema.get(choice).and_then(Value::as_array).into_iter().flatten();
        for (index, schema) in choices.enumerate() {
            add_schema(parts, &format!("{at}/{choice}/{index}"), schema, field, depth + 1);
        }
    }
}

fn is_nested(field: &str) -> bool {
    field.contains(['.', '['])
}

/// Replaces the longest run of plain letters. The rest stays, because a template may look at how a text starts or ends.
fn replace_longest_word(text: &str, word: &str) -> Option<String> {
    let longest = text
        .split(|letter: char| !letter.is_ascii_alphabetic())
        .max_by_key(|run| run.len())
        .filter(|run| run.len() > 1)?;
    Some(text.replacen(longest, word, 1))
}

fn first_text(value: &mut Value) -> Option<&mut String> {
    match value {
        Value::String(text) => Some(text),
        Value::Array(items) => items.iter_mut().find_map(first_text),
        Value::Object(fields) => fields.values_mut().find_map(first_text),
        _ => None,
    }
}

/// Words of plain letters, which no template escapes, and which do not appear in the request.
struct Words {
    prefix: String,
    count: u32,
}

impl Words {
    fn unused_in(request: &Value) -> Self {
        let text = request.to_string().to_lowercase();
        let mut prefix = "zqv".to_owned();
        while text.contains(&prefix) {
            prefix.push('q');
        }
        Self { prefix, count: 0 }
    }

    fn next(&mut self) -> String {
        let mut word = self.prefix.clone();
        let mut rest = self.count;
        self.count += 1;
        // All words have the same length, so that none is the beginning of another.
        for _ in 0..5 {
            word.push(char::from(b'a' + u8::try_from(rest % 26).unwrap_or_default()));
            rest /= 26;
        }
        word
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use std::cell::Cell;

    use serde_json::{Value, json};

    use super::{Fate, Role, account, helps, lost, repeat_in_tool_descriptions};
    use crate::engine::{Answer, Chat};
    use crate::http::Failure;

    fn chat() -> Chat {
        Chat {
            messages: vec![
                json!({"role": "system", "content": "Answer briefly."}),
                json!({"role": "user", "content": "Say \"hello\" & stop."}),
                json!({"role": "assistant", "content": "", "tool_calls":
                    [{"function": {"name": "edit", "arguments": "{\"path\":\"notes\"}"}}]}),
            ],
            tools: vec![
                json!({"function": {"name": "edit", "description": "Changes a file.", "parameters": {
                "properties": {
                    "path": {"type": "string", "description": "The path to the file."},
                    "edits": {"type": "array", "items": {"properties": {
                        "from": {"type": "string", "description": "The path to the file."}}}},
                    "mode": {"type": "string", "enum": ["dry", "real"]}},
                "required": ["path"]}}}),
            ],
            ..Chat::default()
        }
    }

    fn fates(render: impl Fn(&Chat) -> String) -> Vec<(Role, String, Fate)> {
        let render = |chat: &Chat| Ok::<_, Failure>(Ok(render(chat)));
        let account = account(&chat(), &render).unwrap().unwrap();
        account.into_iter().map(|(part, fate)| (part.role, part.field, fate)).collect()
    }

    fn escaped(chat: &Chat) -> String {
        json!([chat.messages, chat.tools]).to_string().replace('&', "\\u0026")
    }

    fn lost_fields(fates: &[(Role, String, Fate)]) -> Vec<&str> {
        fates.iter().filter(|(.., fate)| *fate == Fate::Lost).map(|(_, field, _)| field.as_str()).collect()
    }

    #[test]
    fn escaped_text_has_arrived() {
        let fates = fates(escaped);
        assert_eq!(fates.len(), 12);
        assert!(fates.iter().all(|(.., fate)| *fate == Fate::Arrived), "{fates:?}");
    }

    /// The lost description has the same text as one that arrives, so searching for the text would miss the loss.
    #[test]
    fn finds_a_lost_text_that_also_stands_elsewhere() {
        let fates = fates(|chat| {
            let mut chat = chat.clone();
            let fields = chat.tools[0].pointer_mut("/function/parameters/properties").unwrap();
            for field in fields.as_object_mut().unwrap().values_mut() {
                let inner = field.pointer_mut("/items/properties").and_then(Value::as_object_mut);
                for field in inner.into_iter().flat_map(|fields| fields.values_mut()) {
                    field.as_object_mut().unwrap().remove("description");
                }
            }
            escaped(&chat)
        });
        assert_eq!(lost_fields(&fates), ["edits[].from"]);
    }

    /// Only a part that has no effect at all is lost.
    #[test]
    fn a_text_that_is_shown_in_another_form_is_not_lost() {
        let fates = fates(|chat| {
            let text = chat.messages[0]["content"].as_str().unwrap();
            format!("{}{}", text.chars().rev().collect::<String>(), escaped(&chat.clone()).len())
        });
        assert_eq!(fates[0], (Role::System, String::new(), Fate::Unclear));
    }

    #[test]
    fn a_prompt_with_a_clock_proves_nothing() {
        let time = Cell::new(0);
        let fates = fates(|_| {
            time.set(time.get() + 1);
            time.get().to_string()
        });
        assert!(fates.iter().all(|(.., fate)| *fate == Fate::Unclear));
    }

    #[test]
    fn a_text_without_words_is_not_judged() {
        let chat = Chat { messages: vec![json!({"role": "user", "content": "1 + 1?"})], ..Chat::default() };
        let render = |_: &Chat| Ok::<Answer<String>, Failure>(Ok(String::new()));
        assert_eq!(account(&chat, &render).unwrap().unwrap()[0].1, Fate::Unclear);
    }

    #[test]
    fn repeats_lost_fields_in_the_description_of_the_tool() {
        let render = |chat: &Chat| Ok::<Answer<String>, Failure>(Ok(json!(chat.messages).to_string()));
        let account = account(&chat(), &render).unwrap().unwrap();
        let inner = lost(&account, |role| role != Role::ToolDescription);
        let changed = repeat_in_tool_descriptions(&chat(), &inner);
        let description: &Value = &changed.tools[0]["function"]["description"];
        assert_eq!(
            description,
            "Changes a file.\npath: The path to the file.\nedits:\nedits[].from: The path to the file.\n\
             mode: Allowed values: dry, real."
        );
    }

    #[test]
    fn a_remedy_helps_only_if_everything_comes_back() {
        let only_descriptions = |chat: &Chat| {
            Ok::<Answer<String>, Failure>(Ok(chat.tools[0]["function"]["description"].to_string()))
        };
        let account = account(&chat(), &only_descriptions).unwrap().unwrap();
        let fields = lost(&account, |role| matches!(role, Role::FieldName { .. } | Role::AllowedValue));
        assert_eq!(fields.len(), 6);
        let repeat = |chat: &Chat| repeat_in_tool_descriptions(chat, &fields);
        assert!(helps(&chat(), &fields, repeat, &only_descriptions).unwrap());
        assert!(!helps(&chat(), &fields, Clone::clone, &only_descriptions).unwrap());
        let repeat_first = |chat: &Chat| repeat_in_tool_descriptions(chat, &fields[..1]);
        assert!(!helps(&chat(), &fields, repeat_first, &only_descriptions).unwrap());
    }
}

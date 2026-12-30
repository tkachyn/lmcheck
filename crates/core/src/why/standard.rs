//! A refused request, written again in the form that every server takes, with the same meaning. If the server accepts that
//! one, the reason for the refusal is among the differences between the two, whatever it is, and a search narrows it down
//! to single fields. So no list of known reasons is needed.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::parts::{self, Unit};
use super::search::minimise;
use crate::engine::Chat;
use crate::http::Failure;
use crate::session::{role, text_of};
use crate::text::clean;

/// The way to a field, from its message or tool on.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Field(String),
    Item(usize),
}

/// One place where the request of the app is not in the usual form.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Difference {
    place: Unit,
    path: Vec<Step>,
    was: Option<Value>,
    usual: Option<Value>,
}

/// The same request in the usual form. Texts, pictures and the order of the messages stay as they are.
///
/// Some templates take only ids of nine letters and digits. The others stay unless there `are_ids_short`.
fn standard(chat: &Chat, are_ids_short: bool) -> Chat {
    let mut open: Vec<(Option<String>, String)> = Vec::new();
    let mut count = 0;
    let is_short = |id: &str| id.len() == 9 && id.bytes().all(|letter| letter.is_ascii_alphanumeric());
    let mut own_id = |old: Option<&str>| match old {
        Some(id) if is_short(id) || (!are_ids_short && !id.is_empty()) => id.to_owned(),
        _ => {
            count += 1;
            format!("call{count:05}")
        }
    };
    let messages = chat.messages.iter().map(|message| {
        let mut usual = Map::new();
        let role = match role(message) {
            "system" | "developer" => "system",
            "assistant" | "model" | "bot" | "ai" => "assistant",
            "tool" | "function" => "tool",
            _ => "user",
        };
        usual.insert("role".to_owned(), role.into());
        usual.insert("content".to_owned(), content(message));
        let calls = message.get("tool_calls").and_then(Value::as_array).filter(|calls| !calls.is_empty());
        if let Some(calls) = calls {
            open.clear();
            let calls = calls.iter().map(|call| {
                let old = call.get("id").and_then(Value::as_str).map(str::to_owned);
                let id = own_id(old.as_deref());
                open.push((old, id.clone()));
                let function = call.get("function").unwrap_or(call);
                let function =
                    json!({"name": name(function), "arguments": arguments(function.get("arguments"))});
                json!({"id": id, "type": "function", "function": function})
            });
            usual.insert("tool_calls".to_owned(), calls.collect());
        } else if role == "tool" {
            let old = message.get("tool_call_id").and_then(Value::as_str).map(str::to_owned);
            let at = open.iter().position(|(call, _)| *call == old).or((!open.is_empty()).then_some(0));
            let id = at.map_or_else(|| own_id(old.as_deref()), |at| open.remove(at).1);
            usual.insert("tool_call_id".to_owned(), id.into());
        }
        Value::Object(usual)
    });
    let messages = messages.collect();
    let tools = chat.tools.iter().map(|tool| {
        let function = tool.get("function").unwrap_or(tool);
        if function.get("name").is_none() {
            // One that only some servers have themselves, such as a search in the web.
            return tool.clone();
        }
        let description = function.get("description").and_then(Value::as_str).unwrap_or_default();
        let mut parameters = function
            .get("parameters")
            .or_else(|| function.get("input_schema"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if parameters.get("type").and_then(Value::as_str) != Some("object") {
            parameters.insert("type".to_owned(), "object".into());
        }
        if !parameters.get("properties").is_some_and(Value::is_object) {
            parameters.insert("properties".to_owned(), json!({}));
        }
        let function = json!({"name": name(function), "description": description, "parameters": parameters});
        json!({"type": "function", "function": function})
    });
    let tools = tools.collect();
    Chat { messages, tools, ..chat.clone() }
}

fn content(message: &Value) -> Value {
    let is_text =
        |piece: &Value| piece.get("type").and_then(Value::as_str) == Some("text") || piece.is_string();
    match message.get("content") {
        Some(Value::Array(pieces)) if !pieces.iter().all(is_text) => Value::Array(pieces.clone()),
        Some(Value::Object(fields)) => Value::Object(fields.clone()).to_string().into(),
        Some(Value::Number(_) | Value::Bool(_)) => {
            message.get("content").map(Value::to_string).unwrap_or_default().into()
        }
        _ => text_of(message).unwrap_or_default().into(),
    }
}

fn name(function: &Value) -> String {
    const LONGEST: usize = 64;
    let is_usual = |letter: char| letter.is_ascii_alphanumeric() || matches!(letter, '_' | '-');
    let name = function.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()).unwrap_or("tool");
    name.chars().take(LONGEST).map(|letter| if is_usual(letter) { letter } else { '_' }).collect()
}

fn arguments(arguments: Option<&Value>) -> String {
    match arguments {
        Some(Value::String(text)) if serde_json::from_str::<Map<_, _>>(text).is_ok() => text.clone(),
        Some(Value::Object(fields)) => Value::Object(fields.clone()).to_string(),
        Some(Value::String(text)) if !text.trim().is_empty() => json!({"input": text}).to_string(),
        _ => "{}".to_owned(),
    }
}

/// Where the request is not in the usual form.
fn differences(chat: &Chat, usual: &Chat) -> Vec<Difference> {
    fn compare(place: &Unit, path: &mut Vec<Step>, was: &Value, usual: &Value, found: &mut Vec<Difference>) {
        match (was, usual) {
            (Value::Object(before), Value::Object(after)) => {
                let names: BTreeSet<_> = before.keys().chain(after.keys()).collect();
                for name in names {
                    path.push(Step::Field(name.clone()));
                    match (before.get(name), after.get(name)) {
                        (Some(was), Some(usual)) => compare(place, path, was, usual, found),
                        (was, usual) => found.push(Difference {
                            place: place.clone(),
                            path: path.clone(),
                            was: was.cloned(),
                            usual: usual.cloned(),
                        }),
                    }
                    path.pop();
                }
            }
            (Value::Array(before), Value::Array(after)) if before.len() == after.len() => {
                for (index, (was, usual)) in before.iter().zip(after).enumerate() {
                    path.push(Step::Item(index));
                    compare(place, path, was, usual, found);
                    path.pop();
                }
            }
            _ if was == usual => {}
            _ => found.push(Difference {
                place: place.clone(),
                path: path.clone(),
                was: Some(was.clone()),
                usual: Some(usual.clone()),
            }),
        }
    }
    let mut found = Vec::new();
    for (index, (was, usual)) in chat.tools.iter().zip(&usual.tools).enumerate() {
        compare(&Unit::Tool(index), &mut Vec::new(), was, usual, &mut found);
    }
    for (index, (was, usual)) in chat.messages.iter().zip(&usual.messages).enumerate() {
        compare(&Unit::Message(index), &mut Vec::new(), was, usual, &mut found);
    }
    found
}

/// The request with only these differences corrected.
fn corrected(chat: &Chat, some: &[Difference]) -> Chat {
    let mut chat = chat.clone();
    for difference in some {
        let place = match difference.place {
            Unit::Message(index) => chat.messages.get_mut(index),
            Unit::Tool(index) => chat.tools.get_mut(index),
            _ => None,
        };
        let Some((last, way)) = difference.path.split_last() else {
            if let (Some(place), Some(usual)) = (place, &difference.usual) {
                *place = usual.clone();
            }
            continue;
        };
        let target = way.iter().try_fold(place, |value, step| {
            let value = value?;
            Some(match step {
                Step::Field(name) => value.get_mut(name),
                Step::Item(index) => value.get_mut(*index),
            })
        });
        match (target.flatten(), last, &difference.usual) {
            (Some(Value::Object(fields)), Step::Field(name), Some(usual)) => {
                fields.insert(name.clone(), usual.clone());
            }
            (Some(Value::Object(fields)), Step::Field(name), None) => _ = fields.shift_remove(name),
            (Some(Value::Array(items)), Step::Item(index), Some(usual)) => {
                if let Some(item) = items.get_mut(*index) {
                    *item = usual.clone();
                }
            }
            _ => {}
        }
    }
    chat
}

impl Difference {
    /// The way to the field in words, without the numbers of the items.
    fn field(&self) -> String {
        let names = self.path.iter().filter_map(|step| match step {
            Step::Field(name) => Some(clean(name, 60)),
            Step::Item(_) => None,
        });
        names.collect::<Vec<_>>().join(".")
    }

    fn describe(&self) -> (String, String) {
        let field = self.field();
        let kind = |value: &Value| match value {
            Value::Null => "null",
            Value::Bool(_) => "true or false",
            Value::Number(_) => "a number",
            Value::String(_) => "a text",
            Value::Array(_) => "a list",
            Value::Object(_) => "an object",
        };
        match (&self.was, &self.usual) {
            (None, _) => (
                format!("has no field {field}"),
                match field.as_str() {
                    "tool_call_id" => {
                        "Let the app send the id of the call that a result belongs to, in the field \
                                       tool_call_id."
                            .to_owned()
                    }
                    _ => format!("Let the app send the field {field}."),
                },
            ),
            (Some(_), None) => {
                (format!("has the field {field}"), format!("Let the app leave out the field {field}."))
            }
            (Some(was), Some(usual)) if kind(was) != kind(usual) => (
                format!("has {} in the field {field}", kind(was)),
                format!("Let the app send {} in the field {field}.", kind(usual)),
            ),
            (Some(was), Some(usual)) if field == "role" => {
                let name = |role: &Value| clean(role.as_str().unwrap_or_default(), 60);
                (
                    format!("has the role {}, which the server does not take", name(was)),
                    format!("Let the app send it with the role {}.", name(usual)),
                )
            }
            (Some(_), Some(usual)) => {
                let form = match self.path.last() {
                    Some(Step::Field(name)) if name == "arguments" => {
                        "an object in JSON, written as a text".to_owned()
                    }
                    Some(Step::Field(name)) if name == "name" => {
                        "a name of at most 64 letters, digits, _ and - only".to_owned()
                    }
                    Some(Step::Field(name)) if name == "id" || name == "tool_call_id" => {
                        "an id of nine letters and digits, the same for a call and its result".to_owned()
                    }
                    Some(Step::Field(name)) if name == "type" => {
                        usual.as_str().unwrap_or_default().to_owned()
                    }
                    _ => "the usual form".to_owned(),
                };
                (
                    format!("has something else than {form} in the field {field}"),
                    format!("Let the app send {form} in the field {field}."),
                )
            }
        }
    }
}

/// What the server does not take in the form of this request, and what the app should send instead. Nothing if it refuses
/// the usual form as well.
pub(super) fn explain_form(
    chat: &Chat,
    most: usize,
    accepts: &dyn Fn(&Chat) -> Result<bool, Failure>,
) -> Result<Option<(String, String)>, Failure> {
    const NAMED: usize = 3;
    let mut all = differences(chat, &standard(chat, false));
    if all.is_empty() || !accepts(&corrected(chat, &all))? {
        let known = all.len();
        all = differences(chat, &standard(chat, true));
        if all.len() == known || !accepts(&corrected(chat, &all))? {
            return Ok(None);
        }
    }
    let found = minimise(all, most, |some| accepts(&corrected(chat, some)))?;
    let mut groups: Vec<((String, String), Vec<Unit>)> = Vec::new();
    for difference in &found {
        let said = difference.describe();
        match groups.iter_mut().find(|(other, _)| *other == said) {
            Some((_, places)) if places.contains(&difference.place) => {}
            Some((_, places)) => places.push(difference.place.clone()),
            None => groups.push((said, vec![difference.place.clone()])),
        }
    }
    groups.truncate(NAMED);
    let what: Vec<_> = groups
        .iter()
        .map(|((what, _), places)| match places.as_slice() {
            [one] => format!("{} {what}", parts::names(chat, std::slice::from_ref(one))),
            several => format!("each of {} {what}", parts::brief_names(chat, several)),
        })
        .collect();
    let mut advice: Vec<_> = groups.into_iter().map(|((_, advice), _)| advice).collect();
    advice.dedup();
    Ok(Some((parts::joined(&what), advice.join(" "))))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn chat(messages: Value, tools: Value) -> Chat {
        let list = |value: Value| value.as_array().cloned().unwrap();
        Chat { messages: list(messages), tools: list(tools), ..Chat::default() }
    }

    /// One with something odd in every place.
    fn odd() -> Chat {
        chat(
            json!([
                {"role": "developer", "content": [{"type": "text", "text": "Be short."}], "cache": true},
                {"role": "user", "content": "How many?"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"function": {"name": "count.all", "arguments": {"of": "vials"}}},
                    {"id": "abc", "type": "function", "function": {"name": "look", "arguments": ""}}
                ]},
                {"role": "tool", "content": {"count": 17}},
                {"role": "function", "tool_call_id": "abc", "name": "look", "content": "Nothing."}
            ]),
            json!([{"name": "look", "input_schema": {"properties": {}}}]),
        )
    }

    #[test]
    fn all_differences_together_make_the_usual_form() {
        let chat = odd();
        let usual = standard(&chat, true);
        let all = differences(&chat, &usual);
        let done = corrected(&chat, &all);
        assert_eq!((&done.messages, &done.tools), (&usual.messages, &usual.tools));
        assert_eq!(differences(&usual, &standard(&usual, true)), []);
        let calls = &usual.messages[2]["tool_calls"];
        assert_eq!(calls[0]["id"], usual.messages[3]["tool_call_id"]);
        assert_eq!(calls[1]["id"], usual.messages[4]["tool_call_id"]);
        assert_eq!(calls[0]["function"], json!({"name": "count_all", "arguments": "{\"of\":\"vials\"}"}));
        assert_eq!(usual.messages[3]["content"], "{\"count\":17}");
    }

    #[test]
    fn whatever_a_server_does_not_take_is_found() {
        type Accepts = fn(&Chat) -> bool;
        let servers: [(Accepts, &str); 7] = [
            (
                |chat| chat.messages[3].get("tool_call_id").is_some(),
                "message 4, the result of a tool has no field tool_call_id",
            ),
            (|chat| !chat.messages[2]["content"].is_null(), "has null in the field content"),
            (|chat| chat.messages[0].get("cache").is_none(), "the system prompt has the field cache"),
            (|chat| chat.messages[0]["role"] == "system", "the system prompt has the role developer"),
            (
                |chat| chat.messages[2]["tool_calls"][0]["function"]["arguments"].is_string(),
                "has an object in the field tool_calls.function.arguments",
            ),
            (|chat| chat.messages[3]["content"].is_string(), "has an object in the field content"),
            (|chat| chat.tools[0]["type"] == "function", "has no field type"),
        ];
        for (accepts, expected) in servers {
            let found = explain_form(&odd(), 200, &|chat| Ok(accepts(chat))).unwrap().unwrap();
            assert!(found.0.contains(expected), "{expected}: {}", found.0);
        }
        assert_eq!(explain_form(&odd(), 200, &|_| Ok(false)).unwrap(), None);
    }

    #[test]
    fn a_missing_id_is_no_reason_for_shorter_ones() {
        let call =
            json!({"id": "call_abc123", "type": "function", "function": {"name": "look", "arguments": "{}"}});
        let messages = json!([{"role": "user", "content": "How many?"},
            {"role": "assistant", "content": "", "tool_calls": [call]}, {"role": "tool", "content": "17"}]);
        let chat = chat(messages, json!([]));
        let matches = |chat: &Chat| {
            Ok(chat.messages[2].get("tool_call_id") == Some(&chat.messages[1]["tool_calls"][0]["id"]))
        };
        let (what, _) = explain_form(&chat, 200, &matches).unwrap().unwrap();
        assert!(what.contains("has no field tool_call_id") && !what.contains("nine letters"), "{what}");
        let is_short = |chat: &Chat| {
            let id = chat.messages[1]["tool_calls"][0]["id"].clone();
            Ok(id.as_str().unwrap().len() == 9 && matches(chat)?)
        };
        let (what, _) = explain_form(&chat, 200, &is_short).unwrap().unwrap();
        assert!(what.contains("nine letters"), "{what}");
    }

    #[test]
    fn a_tool_of_the_server_itself_gets_no_function() {
        let chat = chat(json!([{"role": "user", "content": "Any news?"}]), json!([{"type": "web_search"}]));
        let accepts = |chat: &Chat| Ok(chat.tools.iter().all(|tool| tool["type"] == "function"));
        assert_eq!(explain_form(&chat, 200, &accepts).unwrap(), None);
    }
}

//! Servers that refuse a request because of one odd field in it, whichever that is. Other fields are just as odd, and the
//! server takes them. Its words say nothing about the reason.

use std::cell::RefCell;

use culp_core::CauseKind;
use serde_json::{Value, json};

use crate::Random;
use crate::made_up::{FakeServer, default_question, explain, healthy, text, turn};

/// A field that this server does not take, or misses.
#[derive(Debug, Clone, PartialEq)]
struct Oddity {
    role: &'static str,
    /// Its place in a message or in a tool.
    pointer: String,
    is: Option<Value>,
}

thread_local! {
    static REFUSED: RefCell<Option<Oddity>> = const { RefCell::new(None) };
}

fn places(body: &Value, role: &str) -> Vec<Value> {
    if role == "definition" {
        return body["tools"].as_array().cloned().unwrap_or_default();
    }
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    messages.into_iter().filter(|message| message["role"] == role || role == "any").collect()
}

fn refuses(body: &Value) -> bool {
    REFUSED.with_borrow(|odd| {
        odd.as_ref().is_some_and(|odd| {
            // A message can have no calls, and then there is nothing wrong with them.
            let has_parent = |place: &&Value| {
                let parent = odd.pointer.rsplit_once('/').map(|(parent, _)| parent).unwrap_or_default();
                place.pointer(parent).is_some()
            };
            places(body, odd.role)
                .iter()
                .filter(has_parent)
                .any(|place| place.pointer(&odd.pointer) == odd.is.as_ref())
        })
    })
}

fn template(body: &Value) -> Result<String, &'static str> {
    if refuses(body) { Err("Something in this request is not right") } else { healthy(body) }
}

fn odd(random: &mut Random) -> Oddity {
    let missing = [
        ("tool", "/tool_call_id"),
        ("assistant", "/tool_calls/0/id"),
        ("assistant", "/tool_calls/0/type"),
        ("assistant", "/content"),
        ("definition", "/type"),
        ("definition", "/function/description"),
        ("definition", "/function/parameters"),
        ("definition", "/function/parameters/properties"),
    ];
    let other = [
        ("tool", "/content", json!({"degrees": 21})),
        ("tool", "/content", json!(null)),
        ("tool", "/content", json!(21)),
        ("assistant", "/content", json!(null)),
        ("user", "/content", json!([{"type": "text", "text": "How warm is it in Lyon?"}])),
        ("assistant", "/tool_calls/0/function/arguments", json!("{\"city\": ")),
        ("assistant", "/tool_calls/0/function/arguments", json!("")),
        ("assistant", "/tool_calls/0/type", json!("tool")),
        ("definition", "/function/name", json!("weather.now")),
        ("definition", "/function/parameters", json!(null)),
    ];
    let names = ["cache", "timestamp", "id", "parts", "annotations", "status", "reasoning", "_meta"];
    let values = [json!(null), json!(true), json!(7), json!("x"), json!([]), json!({"a": 1})];
    match random.next(3) {
        0 => {
            let (role, pointer) = missing[random.next(missing.len())];
            Oddity { role, pointer: pointer.to_owned(), is: None }
        }
        1 => {
            let (role, pointer, value) = other[random.next(other.len())].clone();
            Oddity { role, pointer: pointer.to_owned(), is: Some(value) }
        }
        _ => {
            let role = ["user", "tool", "assistant", "definition"][random.next(4)];
            let name = names[random.next(names.len())];
            Oddity { role, pointer: format!("/{name}"), is: Some(values[random.next(values.len())].clone()) }
        }
    }
}

fn put(odd: &Oddity, body: &mut Value) {
    let list = if odd.role == "definition" { "tools" } else { "messages" };
    let (parent, field) = odd.pointer.rsplit_once('/').unwrap();
    for place in body[list].as_array_mut().unwrap() {
        if list == "messages" && place["role"] != odd.role {
            continue;
        }
        let Some(Value::Object(fields)) = place.pointer_mut(parent) else { continue };
        match &odd.is {
            Some(value) => _ = fields.insert(field.to_owned(), value.clone()),
            None => _ = fields.remove(field),
        }
    }
}

fn request(random: &mut Random) -> Value {
    let mut messages = vec![json!({"role": "system", "content": random.sentence()})];
    for number in 0..=random.next(3) {
        let id = format!("abcd0000{number}");
        messages.push(json!({"role": "user", "content": "How warm is it in Lyon?"}));
        let call = json!({"id": id, "type": "function",
            "function": {"name": "weather", "arguments": "{\"city\": \"Lyon\"}"}});
        messages.push(json!({"role": "assistant", "content": "", "tool_calls": [call]}));
        messages.push(json!({"role": "tool", "tool_call_id": id, "content": "It is 21 degrees."}));
        if random.next(2) == 0 {
            messages.push(json!({"role": "assistant", "content": "It is 21 degrees."}));
        }
    }
    let tools: Vec<_> = (0..=random.next(3))
        .map(|number| {
            json!({"type": "function", "function": {"name": format!("weather{number}"), "description": "Looks.",
                "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}}})
        })
        .collect();
    json!({"messages": messages, "tools": tools})
}

#[test]
fn whatever_a_server_does_not_take_is_named() {
    const CASES: u64 = 300;
    let refusal = culp_core::ModelAnswer {
        status: 400,
        refusal: Some("Something in this request is not right".to_owned()),
        ..culp_core::ModelAnswer::default()
    };
    let (mut right, mut wrong) = (0, Vec::new());
    for number in 0..CASES {
        let mut random = Random(number * 1000);
        let mut body = request(&mut random);
        let reason = odd(&mut random);
        let mut others: Vec<_> = (0..random.next(3)).map(|_| odd(&mut random)).collect();
        others.retain(|other| other.pointer != reason.pointer);
        others.iter().for_each(|other| put(other, &mut body));
        put(&reason, &mut body);
        REFUSED.with_borrow_mut(|refused| *refused = Some(reason.clone()));
        let server = if number % 2 == 0 {
            FakeServer::llama_server(template, |_, _| text("It is warm."))
        } else {
            FakeServer::other(template, |_, _| text("It is warm."))
        };
        let explanation = explain(&server, vec![turn(body, refusal.clone())], &default_question());
        let summary = explanation.cause.as_ref().map(|cause| cause.summary.clone()).unwrap_or_default();
        let field = reason.pointer.trim_start_matches('/').replace("/0/", ".").replace('/', ".");
        let kind = explanation.cause.as_ref().map(|cause| cause.kind);
        assert!(kind.is_none_or(|kind| kind == CauseKind::Refused), "{number} {reason:?}: {summary}");
        if summary.contains(&format!("field {field}")) || is_usual_name(&reason, &summary) {
            right += 1;
        } else {
            wrong.push(format!("{number} {reason:?}: {summary}"));
        }
    }
    println!("SUM refusals: {right} of {CASES} named");
    assert!(right * 100 >= CASES * 90, "{right} of {CASES}\n{}", wrong.join("\n"));
}

/// Some odd forms have a name of their own, which says more than the field.
fn is_usual_name(reason: &Oddity, summary: &str) -> bool {
    let is = |words: &str| summary.contains(words);
    match (&reason.is, reason.pointer.as_str()) {
        (Some(Value::Array(pieces)), "/content") if !pieces.is_empty() => is("come as a list of pieces"),
        _ => false,
    }
}

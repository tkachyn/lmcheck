//! The way between the app and the model: a program in front of the server, the chat template, and the answer back.

use serde_json::{Value, json};

use super::faults::Kind::{self, *};
use super::model;
use super::reading::{CALL, CHAT_ML, LLAMA, TOOLS};
use super::world::World;

fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().map(|part| part["text"].as_str().unwrap_or_default()).collect(),
        _ => String::new(),
    }
}

fn change_texts(messages: &mut [Value], role: &str, change: impl Fn(&str) -> String) {
    for message in messages.iter_mut().filter(|message| role.is_empty() || message["role"] == role) {
        let text = text_of(&message["content"]);
        if !text.is_empty() {
            message["content"] = json!(change(&text));
        }
    }
}

/// What a program in front of the server makes of a request.
pub fn gateway(kind: Kind, body: &mut Value) {
    const KEPT: usize = 3;
    const LONGEST: usize = 90;
    match kind {
        GatewayLimits => body["max_tokens"] = json!(12),
        GatewayHeats => body["temperature"] = json!(1.8),
        GatewaySmallModel => body["model"] = json!("small"),
        GatewayDropsTools => _ = body.as_object_mut().unwrap().remove("tools"),
        GatewayCutsTools => {
            if let Some(tools) = body["tools"].as_array_mut() {
                tools.truncate(1);
            }
        }
        _ => {}
    }
    let Some(messages) = body["messages"].as_array_mut() else { return };
    match kind {
        GatewayDropsResults => messages.retain(|message| message["role"] != "tool"),
        GatewayDropsSystem => messages.retain(|message| message["role"] != "system"),
        GatewayKeepsLast if messages.len() > KEPT + 1 => _ = messages.drain(1..messages.len() - KEPT),
        GatewayCutsLong => change_texts(messages, "tool", |text| text.chars().take(LONGEST).collect()),
        // A filter for personal data, which takes long numbers and ids for such.
        GatewayMasks => change_texts(messages, "", |text| {
            let is_code = |word: &str| word.chars().filter(char::is_ascii_digit).count() > 2;
            let words = text.split_inclusive([' ', '\n', ',', '"', '?', '\'']).map(|word| {
                let end = word.chars().next_back().filter(|end| !end.is_alphanumeric());
                if is_code(word) {
                    format!("[REDACTED]{}", end.map(String::from).unwrap_or_default())
                } else {
                    word.to_owned()
                }
            });
            words.collect()
        }),
        GatewayForbids => {
            let label = super::current().field.replace('_', " ");
            let rule = format!("Company policy: {}{label} to anybody.", model::FORBID);
            change_texts(messages, "system", |text| format!("{text}\n\n{rule}"));
        }
        GatewayReplacesSystem => {
            change_texts(messages, "system", |_| "You are a helpful assistant.".to_owned())
        }
        _ => {}
    }
}

fn change_for_template(kind: Kind, body: &mut Value) {
    if kind == TemplateDropsTools {
        body.as_object_mut().unwrap().remove("tools");
    }
    if kind == TemplateDropsDescriptions {
        for tool in body.get_mut("tools").and_then(Value::as_array_mut).into_iter().flatten() {
            let fields = tool.pointer_mut("/function/parameters/properties").and_then(Value::as_object_mut);
            for field in fields.into_iter().flat_map(|fields| fields.values_mut()) {
                field.as_object_mut().map(|field| field.remove("description"));
            }
        }
    }
    let Some(messages) = body["messages"].as_array_mut() else { return };
    match kind {
        TemplateDropsResults => messages.retain(|message| message["role"] != "tool"),
        TemplateDropsSystem => messages.retain(|message| message["role"] != "system"),
        TemplateDropsOldTurns => {
            let last = messages.iter().rposition(|message| message["role"] == "user").unwrap_or(0);
            let mut index = 0;
            messages.retain(|message| {
                index += 1;
                index > last || message["role"] == "system"
            });
        }
        TemplateCutsResults => change_texts(messages, "tool", |text| text.chars().take(80).collect()),
        TemplateFirstLine => {
            change_texts(messages, "tool", |text| text.lines().next().unwrap_or_default().to_owned());
        }
        TemplateDropsCalls => {
            for message in messages {
                message.as_object_mut().map(|message| message.remove("tool_calls"));
            }
        }
        _ => {}
    }
}

/// The prompt, in the form of one of two families of models.
pub fn template(world: &World, body: &Value) -> Result<String, &'static str> {
    let mut body = body.clone();
    if world.is_strict {
        let mut is_open = false;
        for message in body["messages"].as_array().into_iter().flatten() {
            let has_calls = message["tool_calls"].as_array().is_some_and(|calls| !calls.is_empty());
            if message["role"] == "tool" && !is_open {
                return Err(
                    "Message has tool role, but there was no previous assistant message with a tool call!",
                );
            }
            is_open = has_calls || message["role"] == "tool";
        }
    }
    if let Some(kind) = world.fault {
        change_for_template(kind, &mut body);
    }
    let [start, middle, end] = if world.is_llama { LLAMA } else { CHAT_ML };
    let mut prompt = String::new();
    let mut tools = String::new();
    if let Some(all) = body["tools"].as_array().filter(|all| !all.is_empty()) {
        let lines: Vec<_> = all.iter().map(Value::to_string).collect();
        tools = format!(
            "\n\n# Tools\n\nYou may call one or more functions.\n{}{}{}",
            TOOLS[0],
            lines.join("\n"),
            TOOLS[1]
        );
    }
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let has_system = messages.first().is_some_and(|message| message["role"] == "system");
    if !has_system && !tools.is_empty() {
        prompt += &format!("{start}system{middle}{}{end}\n", tools.trim_start());
    }
    for (index, message) in messages.iter().enumerate() {
        let role = message["role"].as_str().unwrap_or("user");
        let role = if role == "tool" && world.is_llama { "ipython" } else { role };
        let mut text = text_of(&message["content"]);
        if index == 0 && has_system {
            text += &tools;
            if world.fault == Some(TemplateOldDate) {
                text = format!("Knowledge cutoff: December 2023\nToday: 2024-07-26\n\n{text}");
            }
        }
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            let call = &call["function"];
            let arguments = call["arguments"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| call["arguments"].to_string());
            let arguments = if serde_json::from_str::<Value>(&arguments).is_ok() {
                arguments
            } else {
                json!(arguments).to_string()
            };
            text += &format!(
                "\n{}{{\"name\": {}, \"arguments\": {arguments}}}{}",
                CALL[0], call["name"], CALL[1]
            );
        }
        prompt += &format!("{start}{role}{middle}{}{end}\n", text.trim_start_matches('\n'));
    }
    Ok(prompt + start + "assistant" + middle)
}

/// The settings of a request that change what a model writes.
pub fn settings(body: &Value) -> String {
    let names =
        ["max_tokens", "stop", "temperature", "repeat_penalty", "tool_choice", "response_format", "model"];
    let kept: serde_json::Map<_, _> = names
        .iter()
        .filter(|name| !body[**name].is_null())
        .map(|name| ((*name).to_owned(), body[*name].clone()))
        .collect();
    format!("{}{}", model::SETTINGS, Value::Object(kept))
}

/// What becomes of an answer on its way to the app.
pub fn back(world: &World, message: Value) -> Value {
    let Some(kind) = world.fault else { return message };
    let mut message = message;
    let said = message["content"].as_str().unwrap_or_default().to_owned();
    let calls = message["tool_calls"].as_array().cloned().unwrap_or_default();
    let has_calls = !calls.is_empty();
    match kind {
        CallLost if has_calls => _ = message.as_object_mut().unwrap().remove("tool_calls"),
        CallAsText if has_calls => {
            let texts: Vec<_> = calls
                .iter()
                .map(|call| {
                    let arguments = call["function"]["arguments"].as_str().unwrap();
                    format!(
                        "{}{{\"name\": {}, \"arguments\": {arguments}}}{}",
                        CALL[0], call["function"]["name"], CALL[1]
                    )
                })
                .collect();
            message.as_object_mut().unwrap().remove("tool_calls");
            message["content"] = json!(format!("{said}{}", texts.join("\n")));
        }
        ArgumentsEmptied | ArgumentsCut | NumbersLost | NameChanged if has_calls => {
            for call in message["tool_calls"].as_array_mut().unwrap() {
                let arguments = call["function"]["arguments"].as_str().unwrap().to_owned();
                let name = call["function"]["name"].as_str().unwrap().to_owned();
                match kind {
                    ArgumentsEmptied => call["function"]["arguments"] = json!("{}"),
                    ArgumentsCut => {
                        if let Some((first, _)) = arguments.split_once(',') {
                            call["function"]["arguments"] = json!(format!("{first}}}"));
                        }
                    }
                    NumbersLost => {
                        let amount = world.domain().act.amount.field;
                        let mut parsed: Value = serde_json::from_str(&arguments).unwrap_or_default();
                        if parsed[amount].is_number() {
                            parsed[amount] = json!(null);
                            call["function"]["arguments"] = json!(parsed.to_string());
                        }
                    }
                    _ if name.contains(':') => {}
                    _ => call["function"]["name"] = json!(format!("default_api:{name}")),
                }
            }
        }
        TextToThoughts if !has_calls => {
            message["reasoning_content"] = json!(said);
            message["content"] = json!("");
        }
        TextCut if !has_calls => {
            message["content"] = json!(said.chars().take(18).collect::<String>());
        }
        TextMasked if !has_calls => {
            message["content"] = json!(said.replace(&world.expected, "[removed]"));
        }
        TextReplaced if !has_calls => message["content"] = json!("This content is not available."),
        StoredAnswer if !has_calls => {
            message["content"] = json!("Good morning! How can I help you today?");
        }
        PiecesLost if !has_calls => {
            let letters: Vec<_> = said.chars().collect();
            let kept = letters.chunks(4).enumerate().filter(|(index, _)| index % 3 != 2);
            message["content"] = json!(kept.flat_map(|(_, piece)| piece).collect::<String>());
        }
        _ => {}
    }
    message
}

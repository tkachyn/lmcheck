//! Reads `/v1/responses` as if the app had used `/v1/chat/completions`.
//!
//! The servers turn these requests into chat requests themselves, and this does the same. So everything that explains an
//! answer has to know only the chat form, and can send the request again in that form. The form is the one that
//! llama-server makes. What is known of Ollama is in [`native`](super::native).

use serde_json::{Map, Value, json};

use super::native::{no_chat_form, qualified_name};
use super::reply::reason_of;
use super::{Call, ModelAnswer, Pace, role};

/// What a request refers to without containing it.
const ELSEWHERE: [&str; 3] = ["previous_response_id", "conversation", "prompt"];

/// Settings that change nothing for the model or have no counterpart. All others mean the same in a chat request.
const WITHOUT_MEANING: [&str; 15] = [
    "background",
    "client_metadata",
    "include",
    "max_tool_calls",
    "metadata",
    "prompt_cache_key",
    "prompt_cache_options",
    "prompt_cache_retention",
    "safety_identifier",
    "service_tier",
    "store",
    "stream_options",
    "top_logprobs",
    "truncation",
    "user",
];

/// Tools that the app itself runs, but that only some servers give to the model.
const TOOLS_OF_SOME: [&str; 3] = ["namespace", "custom", "tool_search"];

/// Where the same server takes chat requests. Nothing if the path is another one.
pub(super) fn chat_path(path: &str) -> Option<String> {
    let (path, query) = path.find('?').map_or((path, ""), |start| path.split_at(start));
    let prefix = path.trim_end_matches('/').strip_suffix("/responses")?;
    let prefix = if prefix.is_empty() { "/v1" } else { prefix };
    Some(format!("{prefix}/chat/completions{query}"))
}

/// The path of the same server without that of the API, for Ollama's own.
pub(super) fn native_path(path: &str) -> Option<String> {
    let path = path.split('?').next()?.trim_end_matches('/').strip_suffix("/responses")?;
    Some(format!("{}/api/chat", path.strip_suffix("/v1").unwrap_or(path)))
}

/// The request in the chat form, for llama-server or for one that is not known.
///
/// # Errors
/// What the model gets would not be the same. The text says why, to follow the word "because".
pub(super) fn chat_request(request: &Value, is_llama: bool) -> Result<Value, String> {
    let mut chat = request.as_object().ok_or("it contains no conversation")?.clone();
    if ELSEWHERE.iter().any(|key| chat.get(*key).is_some_and(|value| !value.is_null() && value != "")) {
        return Err("a part of the conversation is only on the server".to_owned());
    }
    let mut messages = Vec::new();
    if let Some(rules) = chat.shift_remove("instructions") {
        messages.push(json!({"role": "system", "content": rules.as_str().unwrap_or_default()}));
    }
    match chat.shift_remove("input") {
        Some(Value::String(text)) => messages.push(json!({"role": "user", "content": text})),
        Some(Value::Array(items)) => {
            for item in &items {
                add_item(&mut messages, item, is_llama)?;
            }
        }
        _ => return Err("it contains no conversation".to_owned()),
    }
    if !is_llama {
        let tools = chat.get("tools").and_then(Value::as_array).into_iter().flatten();
        let mut kinds = tools.filter_map(|tool| tool.get("type")?.as_str());
        if let Some(kind) = kinds.find(|kind| TOOLS_OF_SOME.contains(kind)) {
            return Err(unknown_tools(kind));
        }
        chat.shift_remove("extra_params");
        join_texts(&mut messages);
    }
    translate_settings(&mut chat);
    chat.insert("messages".into(), Value::Array(messages));
    Ok(Value::Object(chat))
}

fn unknown_tools(kind: &str) -> String {
    format!("it has tools of the type \"{kind}\", and culp does not know what this server does with them")
}

fn add_item(messages: &mut Vec<Value>, item: &Value, is_llama: bool) -> Result<(), String> {
    let text = |key: &str| item.get(key).and_then(Value::as_str);
    let kind = text("type").or_else(|| text("role").and(Some("message"))).unwrap_or_default();
    let pieces = item.get("content").or_else(|| item.get("output")).and_then(Value::as_array);
    let has_refusal =
        || pieces.into_iter().flatten().any(|piece| piece.get("type").is_some_and(|kind| kind == "refusal"));
    if is_llama && has_refusal() {
        return Err(no_chat_form("refusal"));
    }
    if is_llama && kind == "reasoning" && item.pointer("/content/0/text").is_none() {
        return Err("it contains reasoning without its text, which llama-server does not accept".to_owned());
    }
    if !is_llama && text("namespace").is_some_and(|group| !group.is_empty()) {
        return Err(unknown_tools("namespace"));
    }
    try_add_item(messages, item, kind, is_llama).ok_or_else(|| no_chat_form(kind))
}

/// Nothing if there is no chat form for the item.
fn try_add_item(messages: &mut Vec<Value>, item: &Value, kind: &str, is_llama: bool) -> Option<()> {
    let text = |key: &str| item.get(key).and_then(Value::as_str);
    match kind {
        "message" if role(item) == "assistant" => {
            let pieces = pieces_of(item.get("content")?)?;
            assistant(messages)?.get_mut("content")?.as_array_mut()?.extend(pieces);
        }
        "message" => {
            messages.push(json!({"role": text("role")?, "content": pieces_of(item.get("content")?)?}));
        }
        "reasoning" => {
            // llama-server takes the first piece of the last item.
            if is_llama {
                let reasoning = item.pointer("/content/0/text")?.clone();
                assistant(messages)?.insert("reasoning_content".into(), reasoning);
                return Some(());
            }
            // What only another service can decrypt does not reach the model.
            let reasoning = reasoning_of(item);
            if !reasoning.is_empty() {
                let message = assistant(messages)?;
                add_line(field(message, "reasoning_content")?, &reasoning);
                add_line(field(message, "reasoning")?, &reasoning);
            }
        }
        // llama-server gives only the name of the tool to the model, and never that of its group.
        "function_call" => {
            // Other servers do not accept a chat request with an empty text here.
            let arguments =
                text("arguments").map(|text| if text.is_empty() && !is_llama { "{}" } else { text })?;
            let function = json!({"name": text("name")?, "arguments": arguments});
            let call = json!({"id": text("call_id")?, "type": "function", "function": function});
            let calls = assistant(messages)?.entry("tool_calls").or_insert_with(|| json!([]));
            calls.as_array_mut()?.push(call);
        }
        "function_call_output" => {
            let content = match item.get("output")? {
                Value::String(text) => json!(text),
                pieces => Value::Array(pieces_of(pieces)?),
            };
            messages.push(json!({"role": "tool", "tool_call_id": text("call_id")?, "content": content}));
        }
        _ => return None,
    }
    Some(())
}

/// The message of the model that is being put together.
fn assistant(messages: &mut Vec<Value>) -> Option<&mut Map<String, Value>> {
    if messages.last().is_none_or(|message| role(message) != "assistant") {
        messages.push(json!({"role": "assistant", "content": []}));
    }
    messages.last_mut()?.as_object_mut()
}

fn field<'a>(message: &'a mut Map<String, Value>, key: &str) -> Option<&'a mut String> {
    match message.entry(key).or_insert_with(|| json!("")) {
        Value::String(text) => Some(text),
        _ => None,
    }
}

fn add_line(text: &mut String, line: &str) {
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(line);
}

/// The pieces of a message in the chat form. Nothing if there is something else in it, such as a file.
fn pieces_of(content: &Value) -> Option<Vec<Value>> {
    let piece = |piece: &Value| {
        let text = |key: &str| piece.get(key).and_then(Value::as_str);
        match text("type")? {
            "input_text" | "output_text" => Some(json!({"type": "text", "text": text("text")?})),
            "refusal" => Some(json!({"type": "text", "text": text("refusal")?})),
            "input_image" => Some(json!({"type": "image_url", "image_url": {"url": text("image_url")?}})),
            _ => None,
        }
    };
    match content {
        Value::String(text) => Some(vec![json!({"type": "text", "text": text})]),
        Value::Array(pieces) => pieces.iter().map(piece).collect(),
        _ => None,
    }
}

/// Makes one text of the pieces. llama-server gives them to the chat template as they are, and some templates treat them
/// differently, but others may not expect them. Empty instructions say nothing.
fn join_texts(messages: &mut Vec<Value>) {
    for message in messages.iter_mut() {
        // Several texts of the model were several messages.
        let between = if role(message) == "assistant" { "\n" } else { "" };
        let Some(Value::Array(pieces)) = message.get("content") else { continue };
        let texts = pieces.iter().map(|piece| piece.get("text")?.as_str());
        if let Some(texts) = texts.collect::<Option<Vec<_>>>() {
            let text = texts.join(between);
            if let Some(content) = message.get_mut("content") {
                *content = Value::String(text);
            }
        }
    }
    messages
        .retain(|message| role(message) != "system" || message.get("content").is_none_or(|text| text != ""));
}

/// llama-server writes reasoning into the content and Ollama into the summary.
fn reasoning_of(item: &Value) -> String {
    let text = |key: &str| {
        let mut all = String::new();
        for piece in item.get(key).and_then(Value::as_array).into_iter().flatten() {
            add_line(&mut all, piece.get("text").and_then(Value::as_str).unwrap_or_default());
        }
        all
    };
    let content = text("content");
    if content.is_empty() { text("summary") } else { content }
}

fn translate_settings(chat: &mut Map<String, Value>) {
    chat.retain(|key, value| !value.is_null() && !WITHOUT_MEANING.contains(&key.as_str()));
    if let Some(Value::Array(tools)) = chat.shift_remove("tools") {
        let tools: Vec<_> = tools.iter().filter_map(chat_tool).collect();
        if !tools.is_empty() {
            chat.insert("tools".into(), Value::Array(tools));
        }
    }
    if let Some(choice) = chat.shift_remove("tool_choice").as_ref().and_then(chat_tool_choice) {
        chat.insert("tool_choice".into(), choice);
    }
    if let Some(limit) = chat.shift_remove("max_output_tokens") {
        chat.insert("max_tokens".into(), limit);
    }
    let reasoning = chat.shift_remove("reasoning");
    if let Some(effort) = reasoning.and_then(|reasoning| reasoning.get("effort").cloned())
        && !effort.is_null()
    {
        chat.insert("reasoning_effort".into(), effort);
    }
    let text = chat.shift_remove("text");
    if let Some(format) = text.as_ref().and_then(|text| text.get("format")).and_then(chat_format) {
        chat.insert("response_format".into(), format);
    }
    // llama-server takes its own settings from here.
    if let Some(Value::Object(own)) = chat.shift_remove("extra_params") {
        chat.extend(own);
    }
}

/// Tools of other types, such as a web search, are done by the server and have no chat form.
fn chat_tool(tool: &Value) -> Option<Value> {
    let mut function = tool.as_object()?.clone();
    if function.shift_remove("type")? != "function" {
        return None;
    }
    // The default here, but not in a chat request.
    function.entry("strict").or_insert(Value::Bool(true));
    Some(json!({"type": "function", "function": function}))
}

fn chat_tool_choice(choice: &Value) -> Option<Value> {
    let function = |tool: &Value| {
        let name = tool.get("name").filter(|_| tool.get("type").is_some_and(|kind| kind == "function"))?;
        Some(json!({"type": "function", "function": {"name": name}}))
    };
    if choice.is_string() {
        return Some(choice.clone());
    }
    if choice.get("type")? == "allowed_tools" {
        let tools: Vec<_> = choice.get("tools")?.as_array()?.iter().filter_map(function).collect();
        let allowed = json!({"mode": choice.get("mode")?, "tools": tools});
        return Some(json!({"type": "allowed_tools", "allowed_tools": allowed}));
    }
    function(choice)
}

fn chat_format(format: &Value) -> Option<Value> {
    match format.get("type")?.as_str()? {
        "json_schema" => {
            let mut schema = format.as_object()?.clone();
            schema.shift_remove("type");
            Some(json!({"type": "json_schema", "json_schema": schema}))
        }
        "json_object" => Some(format.clone()),
        // Ordinary text is what a chat request asks for anyway.
        _ => None,
    }
}

/// Puts an answer together, whether it arrived as a whole or in events. Nothing if it is neither.
pub(super) fn answer_of(status: u16, body: &[u8]) -> Option<ModelAnswer> {
    let text = String::from_utf8_lossy(body);
    let mut answer = ModelAnswer { status, ..ModelAnswer::default() };
    if let Ok(whole) = serde_json::from_str::<Value>(&text) {
        let is_known = whole.get("output").is_some_and(Value::is_array)
            || whole.get("error").is_some_and(|error| !error.is_null());
        answer.add_response(&whole);
        return is_known.then_some(answer);
    }
    let events =
        text.lines().filter_map(|line| serde_json::from_str::<Value>(line.strip_prefix("data:")?).ok());
    let mut parts = Vec::new();
    let mut is_known = false;
    answer.is_unfinished = true;
    for event in events {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or_default();
        let error = event.get("error").filter(|error| !error.is_null());
        is_known |= kind.starts_with("response.") || kind == "error" || error.is_some();
        answer.pace = Pace::of(&event).or(answer.pace);
        match kind {
            "response.completed" | "response.incomplete" | "response.failed" => {
                answer.is_unfinished = false;
                answer.add_response(event.get("response").unwrap_or(&Value::Null));
            }
            _ if kind == "error" || error.is_some() => {
                answer.is_unfinished = false;
                answer.refusal = Some(reason_of(error.unwrap_or(&event)));
            }
            _ => _ = add_event(&mut parts, kind, &event),
        }
    }
    // The last event usually repeats everything.
    if answer.text.is_empty() && answer.reasoning.is_empty() && answer.calls.is_empty() {
        parts.into_iter().for_each(|part| answer.add_part(part));
    }
    is_known.then_some(answer)
}

/// How many tokens the prompt and the answer have together, if the server says so at the end.
pub(super) fn used_tokens(body: &[u8]) -> Option<u64> {
    let text = String::from_utf8_lossy(body);
    let read = |line: &str| serde_json::from_str::<Value>(line.strip_prefix("data:").unwrap_or(line)).ok();
    let last = text.lines().rev().find_map(read)?;
    last.get("response").unwrap_or(&last).pointer("/usage/total_tokens")?.as_u64()
}

/// Whether the server itself has searched the web for the answer.
pub(super) fn has_searched(body: &[u8]) -> bool {
    // A text cannot contain this, because its quotes would be escaped.
    String::from_utf8_lossy(body).contains(r#""type":"web_search_call""#)
}

/// A message, some reasoning or a call, which may still be growing.
#[derive(Default)]
struct Part {
    id: String,
    kind: String,
    name: String,
    /// The arguments, if it is a call.
    text: String,
}

const MESSAGE: &str = "message";
const REASONING: &str = "reasoning";
const CALL: &str = "function_call";

impl Part {
    fn of(item: &Value) -> Self {
        let field = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let mut kind = field("type");
        let mut name = field("name");
        let group = item.get("namespace").and_then(Value::as_str);
        if group.is_some() {
            name = qualified_name(group, &name);
        }
        let text = match kind.as_str() {
            CALL => field("arguments"),
            // The app gets this instead of an ordinary call.
            "tool_search_call" => {
                CALL.clone_into(&mut kind);
                "tool_search".clone_into(&mut name);
                item.get("arguments").map(Value::to_string).unwrap_or_default()
            }
            REASONING => reasoning_of(item),
            _ => {
                let pieces = item.get("content").and_then(Value::as_array).into_iter().flatten();
                let text = |piece: &Value| {
                    Some(piece.get("text").or_else(|| piece.get("refusal"))?.as_str()?.to_owned())
                };
                pieces.filter_map(text).collect()
            }
        };
        Self { id: field("id"), kind, name, text }
    }
}

/// The part with this identifier, which begins now if it is not known yet.
fn part<'a>(parts: &'a mut Vec<Part>, id: &str, kind: &str) -> Option<&'a mut Part> {
    let known = parts.iter().position(|part| part.id == id && part.kind == kind);
    let place = known.unwrap_or(parts.len());
    if known.is_none() {
        parts.push(Part { id: id.to_owned(), kind: kind.to_owned(), ..Part::default() });
    }
    parts.get_mut(place)
}

/// Events of other kinds say nothing new.
fn add_event(parts: &mut Vec<Part>, event_kind: &str, event: &Value) -> Option<()> {
    let text = |key: &str| event.get(key).and_then(Value::as_str);
    match event_kind {
        "response.output_item.added" | "response.output_item.done" => {
            let new = Part::of(event.get("item")?);
            let known = part(parts, &new.id, &new.kind)?;
            known.name = new.name;
            if !new.text.is_empty() {
                known.text = new.text;
            }
        }
        "response.function_call_arguments.done" => {
            text("arguments")?.clone_into(&mut part(parts, text("item_id")?, CALL)?.text);
        }
        _ => {
            let kind = match event_kind.strip_suffix(".delta")? {
                "response.output_text" | "response.refusal" => MESSAGE,
                "response.reasoning_text" | "response.reasoning_summary_text" => REASONING,
                "response.function_call_arguments" => CALL,
                _ => return None,
            };
            part(parts, text("item_id")?, kind)?.text.push_str(text("delta")?);
        }
    }
    Some(())
}

impl ModelAnswer {
    fn add_response(&mut self, response: &Value) {
        if let Some(error) = response.get("error").filter(|error| !error.is_null()) {
            self.refusal = Some(reason_of(error));
        }
        self.prompt_tokens = response.pointer("/usage/input_tokens").and_then(Value::as_u64);
        self.written_tokens = response.pointer("/usage/output_tokens").and_then(Value::as_u64);
        // The second reason is one of llama-server. In a chat request, it says "length" for both.
        let reason = response.pointer("/incomplete_details/reason").and_then(Value::as_str);
        self.is_cut_off = matches!(reason, Some("max_output_tokens" | "context_limit"));
        // Ollama does not say it, but repeats the limit.
        let number = |key: &str| response.pointer(key).and_then(Value::as_u64);
        if let (Some(limit), Some(written)) = (number("/max_output_tokens"), number("/usage/output_tokens")) {
            self.is_cut_off |= written >= limit;
        }
        let items = response.get("output").and_then(Value::as_array).into_iter().flatten();
        items.for_each(|item| self.add_part(Part::of(item)));
    }

    fn add_part(&mut self, part: Part) {
        match part.kind.as_str() {
            MESSAGE => self.text.push_str(&part.text),
            REASONING => self.reasoning.push_str(&part.text),
            CALL => self.calls.push(Call { name: part.name, arguments: part.text }),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{answer_of, chat_path, chat_request, has_searched, native_path, used_tokens};
    use crate::session::{Call, ModelAnswer};

    /// The messages for llama-server and for a server that is not known.
    fn messages(input: &Value) -> [Value; 2] {
        let request = json!({"instructions": "", "input": input});
        let of_llama = chat_request(&request, true).unwrap()["messages"].as_array().unwrap()[1..].to_vec();
        [Value::Array(of_llama), chat_request(&request, false).unwrap()["messages"].clone()]
    }

    fn text(text: &str) -> Value {
        json!({"type": "text", "text": text})
    }

    #[test]
    fn keeps_what_is_in_front_of_the_path() {
        for (path, expected) in [
            ("/v1/responses", Some("/v1/chat/completions")),
            ("/openai/v1/responses/", Some("/openai/v1/chat/completions")),
            ("/v1/responses?version=1", Some("/v1/chat/completions?version=1")),
            ("/responses", Some("/v1/chat/completions")),
            ("/v1/responses/compact", None),
            ("/v1/chat/completions", None),
        ] {
            assert_eq!(chat_path(path).as_deref(), expected, "{path}");
        }
        assert_eq!(native_path("/v1/responses?version=1").as_deref(), Some("/api/chat"));
        assert_eq!(native_path("/llm/v1/responses/").as_deref(), Some("/llm/api/chat"));
    }

    #[test]
    fn translates_a_request_of_an_agent() {
        let schema = json!({"type": "object", "properties": {"path": {"type": "string"}}});
        let request = json!({
            "model": "small",
            "instructions": "You are careful.",
            "input": [
                {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "Be short."}]},
                {"type": "message", "role": "user", "content": [
                    {"type": "input_text", "text": "The folder is /tmp."},
                    {"type": "input_text", "text": "What is in a.txt?"}]},
                {"type": "reasoning", "id": "rs_1", "summary": [],
                    "content": [{"type": "reasoning_text", "text": "I have to look."}]},
                {"type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": "Let me look.", "annotations": []}]},
                {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read", "arguments": "{\"path\":\"a.txt\"}"},
                {"type": "function_call", "id": "fc_2", "call_id": "call_2", "name": "list", "arguments": ""},
                {"type": "function_call_output", "call_id": "call_1", "output": "hello"},
                {"type": "function_call_output", "call_id": "call_2", "output": [
                    {"type": "input_text", "text": "a.txt"}, {"type": "input_text", "text": "b.txt"}]},
                {"role": "user", "content": "And b.txt?"},
            ],
            "tools": [
                {"type": "function", "name": "read", "description": "Reads a file.", "parameters": schema, "strict": false},
                {"type": "function", "name": "list"},
                {"type": "web_search"},
            ],
            "tool_choice": "auto",
            "parallel_tool_calls": false,
            "reasoning": {"effort": "low", "summary": "auto"},
            "max_output_tokens": 300,
            "temperature": 0.5,
            "top_p": null,
            "text": {"verbosity": "low", "format": {"type": "json_schema", "name": "answer", "schema": {}, "strict": true}},
            "stream": true, "store": false, "include": ["reasoning.encrypted_content"], "prompt_cache_key": "abc",
            "metadata": {}, "previous_response_id": null,
        });
        let expected = json!({
            "model": "small",
            "messages": [
                {"role": "system", "content": "You are careful."},
                {"role": "developer", "content": [text("Be short.")]},
                {"role": "user", "content": [text("The folder is /tmp."), text("What is in a.txt?")]},
                {"role": "assistant", "content": [text("Let me look.")], "reasoning_content": "I have to look.",
                    "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "read", "arguments": "{\"path\":\"a.txt\"}"}},
                    {"id": "call_2", "type": "function", "function": {"name": "list", "arguments": ""}}]},
                {"role": "tool", "tool_call_id": "call_1", "content": "hello"},
                {"role": "tool", "tool_call_id": "call_2", "content": [text("a.txt"), text("b.txt")]},
                {"role": "user", "content": [text("And b.txt?")]},
            ],
            "tools": [
                {"type": "function", "function":
                    {"name": "read", "description": "Reads a file.", "parameters": schema, "strict": false}},
                {"type": "function", "function": {"name": "list", "strict": true}},
            ],
            "tool_choice": "auto",
            "parallel_tool_calls": false,
            "reasoning_effort": "low",
            "max_tokens": 300,
            "temperature": 0.5,
            "response_format": {"type": "json_schema", "json_schema": {"name": "answer", "schema": {}, "strict": true}},
            "stream": true,
        });
        assert_eq!(chat_request(&request, true), Ok(expected));
    }

    #[test]
    fn translates_a_text_and_images() {
        let expected = json!([{"role": "user", "content": "Hi"}]);
        assert_eq!(messages(&json!("Hi")), [expected.clone(), expected]);
        let image = "data:image/png;base64,AA==";
        let input = json!([{"role": "user", "content": [
            {"type": "input_text", "text": "What is this?"},
            {"type": "input_image", "detail": "auto", "image_url": image}]}]);
        let image = json!({"type": "image_url", "image_url": {"url": image}});
        let expected = json!([{"role": "user", "content": [text("What is this?"), image]}]);
        assert_eq!(messages(&input), [expected.clone(), expected]);
    }

    #[test]
    fn everything_that_the_model_did_at_once_is_one_message() {
        let input = json!([
            {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "Read "}, {"type": "input_text", "text": "a.txt"}]},
            {"type": "function_call", "call_id": "1", "name": "read", "arguments": "{}"},
            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Now."}]},
            {"type": "function_call_output", "call_id": "1", "output": "hello"},
            {"type": "reasoning", "summary": [{"type": "summary_text", "text": "short"}], "content":
                [{"type": "reasoning_text", "text": "Hm"}]},
            {"type": "message", "role": "assistant", "content": "It says hello."},
            {"type": "message", "role": "assistant", "content": "Done."},
        ]);
        let call = json!({"id": "1", "type": "function", "function": {"name": "read", "arguments": "{}"}});
        let expected = |question: Value, comment: Value, mut answer: Value| {
            answer["role"] = json!("assistant");
            answer["reasoning_content"] = json!("Hm");
            json!([
                {"role": "user", "content": question},
                {"role": "assistant", "content": comment, "tool_calls": [call]},
                {"role": "tool", "tool_call_id": "1", "content": "hello"},
                answer,
            ])
        };
        let of_llama = expected(
            json!([text("Read "), text("a.txt")]),
            json!([text("Now.")]),
            json!({"content": [text("It says hello."), text("Done.")]}),
        );
        let of_other = expected(
            json!("Read a.txt"),
            json!("Now."),
            json!({"content": "It says hello.\nDone.", "reasoning": "Hm"}),
        );
        assert_eq!(messages(&input), [of_llama, of_other]);
    }

    #[test]
    fn llama_server_takes_the_first_piece_of_the_last_reasoning() {
        let thought = |texts: &[&str]| {
            let pieces: Vec<_> =
                texts.iter().map(|text| json!({"type": "reasoning_text", "text": text})).collect();
            json!({"type": "reasoning", "summary": [], "content": pieces})
        };
        let [of_llama, of_other] = messages(&json!([thought(&["a", "b"]), thought(&["c", "d"])]));
        assert_eq!(of_llama[0]["reasoning_content"], "c");
        assert_eq!(of_other[0]["reasoning_content"], "a\nb\nc\nd");
        // It does not accept these at all.
        for item in [
            json!({"type": "reasoning", "summary": [{"type": "summary_text", "text": "Hm"}]}),
            json!({"type": "message", "role": "assistant", "content": [{"type": "refusal", "refusal": "No."}]}),
        ] {
            let request = json!({"input": [item]});
            assert!(chat_request(&request, true).is_err() && chat_request(&request, false).is_ok(), "{item}");
        }
    }

    #[test]
    fn says_which_tools_an_unknown_server_may_not_give_to_the_model() {
        let shell = json!({"type": "function", "name": "shell"});
        let mail =
            json!({"type": "namespace", "name": "mail", "tools": [{"type": "function", "name": "read"}]});
        let request = json!({"input": [
            {"type": "function_call", "call_id": "1", "namespace": "mail", "name": "read", "arguments": "{}"}],
            "tools": [shell, mail]});
        // llama-server leaves out both the group and its name.
        let chat = chat_request(&request, true).unwrap();
        assert_eq!(chat["tools"].as_array().unwrap().len(), 1);
        assert_eq!(chat["messages"][0]["tool_calls"][0]["function"]["name"], "read");
        assert_eq!(
            chat_request(&request, false).unwrap_err(),
            "it has tools of the type \"namespace\", and culp does not know what this server does with them"
        );
        let request = json!({"input": "Hi", "tools": [shell, mail]});
        assert!(chat_request(&request, false).is_err());
    }

    #[test]
    fn translates_the_choice_of_a_tool() {
        let choice = |choice: Value| {
            chat_request(&json!({"input": "Hi", "tool_choice": choice}), false)
                .unwrap()
                .get("tool_choice")
                .cloned()
        };
        let read = json!({"type": "function", "name": "read"});
        let in_chat = json!({"type": "function", "function": {"name": "read"}});
        assert_eq!(choice(json!("required")), Some(json!("required")));
        assert_eq!(choice(read.clone()), Some(in_chat.clone()));
        assert_eq!(
            choice(json!({"type": "allowed_tools", "mode": "auto", "tools": [read]})),
            Some(json!({"type": "allowed_tools", "allowed_tools": {"mode": "auto", "tools": [in_chat]}}))
        );
        assert_eq!(choice(json!({"type": "web_search"})), None);
    }

    #[test]
    fn does_not_translate_what_would_lose_something() {
        for request in [
            json!({"input": "Hi", "previous_response_id": "resp_1"}),
            json!({"input": "Hi", "conversation": {"id": "conv_1"}}),
            json!({"model": "small"}),
            json!({"input": [{"type": "item_reference", "id": "msg_1"}]}),
            json!({"input": [{"type": "custom_tool_call", "call_id": "1", "name": "patch", "input": "x"}]}),
            json!({"input": [{"role": "user", "content": [{"type": "input_file", "file_id": "f"}]}]}),
            json!({"input": [{"role": "user", "content": [{"type": "input_image", "file_id": "f"}]}]}),
            json!({"input": [{"type": "function_call", "call_id": "1", "namespace": "mail", "name": "read",
                "arguments": "{}"}]}),
            json!([]),
        ] {
            assert!(chat_request(&request, false).is_err(), "{request}");
        }
    }

    fn call(name: &str, arguments: &str) -> Call {
        Call { name: name.to_owned(), arguments: arguments.to_owned() }
    }

    fn output() -> Value {
        json!([
            {"type": "reasoning", "id": "rs_1", "summary": [], "content": [{"type": "reasoning_text", "text": "Hm"}]},
            {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": "Let me look"}]},
            {"type": "function_call", "id": "fc_1", "call_id": "1", "name": "read", "arguments": "{\"a\":1}"},
        ])
    }

    fn answer() -> ModelAnswer {
        ModelAnswer {
            status: 200,
            text: "Let me look".to_owned(),
            reasoning: "Hm".to_owned(),
            calls: vec![call("read", "{\"a\":1}")],
            prompt_tokens: Some(31),
            written_tokens: Some(5),
            ..ModelAnswer::default()
        }
    }

    fn stream(events: &[Value]) -> ModelAnswer {
        let line = |event: &Value| format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap());
        answer_of(200, events.iter().map(line).collect::<String>().as_bytes()).unwrap()
    }

    fn deltas() -> Vec<Value> {
        let added = |item: Value| json!({"type": "response.output_item.added", "item": item});
        let delta = |kind: &str, id: &str, text: &str| json!({"type": format!("response.{kind}.delta"), "item_id": id, "delta": text});
        vec![
            json!({"type": "response.created", "response": {"status": "in_progress"}}),
            added(json!({"type": "reasoning", "id": "rs_1", "summary": [], "content": []})),
            delta("reasoning_text", "rs_1", "Hm"),
            added(json!({"type": "message", "id": "msg_1", "content": []})),
            delta("output_text", "msg_1", "Let me "),
            delta("output_text", "msg_1", "look"),
            added(json!({"type": "function_call", "id": "fc_1", "name": "read", "arguments": ""})),
            delta("function_call_arguments", "fc_1", "{\"a\""),
            delta("function_call_arguments", "fc_1", ":1}"),
        ]
    }

    #[test]
    fn reads_a_whole_answer() {
        let body = json!({"object": "response", "status": "completed", "error": null, "incomplete_details": null,
            "output": output(), "usage": {"input_tokens": 31, "output_tokens": 5}});
        assert_eq!(answer_of(200, body.to_string().as_bytes()), Some(answer()));
        let refused = answer_of(400, br#"{"error":{"message":"too long"}}"#).unwrap();
        assert_eq!((refused.status, refused.refusal.as_deref()), (400, Some("too long")));
        assert_eq!(answer_of(502, b"<html>"), None);
        assert_eq!(answer_of(200, b"{}"), None);
    }

    #[test]
    fn reads_events_with_and_without_the_whole_answer_at_the_end() {
        let end = |output: Value| json!({"type": "response.completed", "response": {"output": output, "usage": {"input_tokens": 31, "output_tokens": 5}}});
        for output in [output(), json!([])] {
            assert_eq!(stream(&[deltas(), vec![end(output)]].concat()), answer());
        }
        // The finished items count more than their pieces.
        let done =
            json!({"type": "response.function_call_arguments.done", "item_id": "fc_1", "arguments": "{}"});
        assert_eq!(stream(&[deltas(), vec![done]].concat()).calls, [call("read", "{}")]);
        let item = json!({"type": "function_call", "id": "fc_1", "name": "write", "arguments": "[]"});
        let done = json!({"type": "response.output_item.done", "item": item});
        assert_eq!(stream(&[deltas(), vec![done]].concat()).calls, [call("write", "[]")]);
    }

    #[test]
    fn a_call_has_the_name_that_the_model_knows() {
        let read = json!({"type": "function_call", "id": "fc_1", "namespace": "mail", "name": "read", "arguments": "{}"});
        let find = json!({"type": "tool_search_call", "id": "tsc_1", "arguments": {"query": "mail"}});
        let expected = [call("mail.read", "{}"), call("tool_search", "{\"query\":\"mail\"}")];
        let body = json!({"output": [read, find]}).to_string();
        assert_eq!(answer_of(200, body.as_bytes()).unwrap().calls, expected);
        let done = |item: Value| json!({"type": "response.output_item.done", "item": item});
        assert_eq!(stream(&[done(read), done(find)]).calls, expected);
    }

    #[test]
    fn notices_what_ollama_does_not_say() {
        let answer = |limit: Value| {
            json!({"status": "completed", "incomplete_details": null, "max_output_tokens": limit, "output": [],
                "usage": {"input_tokens": 51, "output_tokens": 20, "total_tokens": 71}})
        };
        let is_cut_off = |limit| answer_of(200, answer(limit).to_string().as_bytes()).unwrap().is_cut_off;
        assert!(is_cut_off(json!(20)) && !is_cut_off(json!(21)) && !is_cut_off(json!(null)));
        let event = json!({"type": "response.completed", "response": answer(json!(null))});
        let events = format!("event: response.completed\ndata: {event}\n\n");
        assert_eq!(used_tokens(answer(json!(null)).to_string().as_bytes()), Some(71));
        assert_eq!(used_tokens(events.as_bytes()), Some(71));

        let search = json!({"output": [{"type": "web_search_call", "status": "completed"}]}).to_string();
        let words = json!({"output": [{"type": "message", "content": [{"text": search}]}]}).to_string();
        assert!(has_searched(search.as_bytes()) && !has_searched(words.as_bytes()));
    }

    #[test]
    fn says_how_an_answer_ended() {
        let end = |kind: &str, response: Value| {
            stream(
                &[deltas(), vec![json!({"type": format!("response.{kind}"), "response": response})]].concat(),
            )
        };
        let cut = end("incomplete", json!({"incomplete_details": {"reason": "max_output_tokens"}}));
        assert_eq!((cut.is_cut_off, cut.is_unfinished), (true, false));
        let filtered = end("incomplete", json!({"incomplete_details": {"reason": "content_filter"}}));
        assert_eq!((filtered.is_cut_off, filtered.is_unfinished), (false, false));
        let failed = end("failed", json!({"error": {"code": "server_error", "message": "out of memory"}}));
        assert_eq!((failed.refusal.as_deref(), failed.is_unfinished), (Some("out of memory"), false));
        assert_eq!(failed.text, "Let me look");

        let stopped = stream(&deltas());
        assert_eq!(
            stopped,
            ModelAnswer { is_unfinished: true, prompt_tokens: None, written_tokens: None, ..answer() }
        );
        let error = json!({"type": "error", "message": "out of memory"});
        assert_eq!(stream(&[error]).refusal.as_deref(), Some("out of memory"));
        // llama-server gives no type if something goes wrong in the middle.
        let error = answer_of(200, b"data: {\"error\":{\"message\":\"out of memory\"}}\n\n").unwrap();
        assert_eq!((error.refusal.as_deref(), error.is_unfinished), (Some("out of memory"), false));
    }
}

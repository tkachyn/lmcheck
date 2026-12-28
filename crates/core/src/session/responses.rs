//! Reads `/v1/responses` as if the app had used `/v1/chat/completions`.
//!
//! llama-server and Ollama turn these requests into chat requests themselves, and this does the same. So everything
//! that explains an answer has to know only the chat form, and can send the request again in that form.
//!
//! Where the two servers differ, the chat form that both of them understand is used. A refusal becomes ordinary text as
//! in Ollama, because llama-server does not accept it in a chat request. Reasoning is there twice, because llama-server
//! reads only `reasoning_content` and Ollama only `reasoning`. Everything that the model did between two other messages
//! is one message, as in llama-server. Where no form suits both, [`fit_ollama`] makes the difference.

use serde_json::{Map, Value, json};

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

/// Where the same server takes chat requests. Nothing if the path is another one.
pub(super) fn chat_path(path: &str) -> Option<String> {
    let (path, query) = path.find('?').map_or((path, ""), |start| path.split_at(start));
    let prefix = path.trim_end_matches('/').strip_suffix("/responses")?;
    let prefix = if prefix.is_empty() { "/v1" } else { prefix };
    Some(format!("{prefix}/chat/completions{query}"))
}

/// The request in the chat form. Nothing if something that the model gets would be lost.
pub(super) fn chat_request(request: &Value) -> Option<Value> {
    let mut chat = request.as_object()?.clone();
    if ELSEWHERE.iter().any(|key| chat.get(*key).is_some_and(|value| !value.is_null() && value != "")) {
        return None;
    }
    let mut messages = Vec::new();
    if let Some(rules) = chat.shift_remove("instructions") {
        messages.push(json!({"role": "system", "content": rules.as_str().unwrap_or_default()}));
    }
    match chat.shift_remove("input")? {
        Value::String(text) => messages.push(json!({"role": "user", "content": text})),
        Value::Array(items) => items.iter().try_for_each(|item| add_item(&mut messages, item))?,
        _ => return None,
    }
    translate_settings(&mut chat);
    chat.insert("messages".into(), Value::Array(messages));
    Some(Value::Object(chat))
}

fn add_item(messages: &mut Vec<Value>, item: &Value) -> Option<()> {
    let text = |key: &str| item.get(key).and_then(Value::as_str);
    match text("type").or_else(|| text("role").and(Some("message")))? {
        "message" if role(item) == "assistant" => {
            let pieces = pieces_of(item.get("content")?)?;
            assistant(messages)?.get_mut("content")?.as_array_mut()?.extend(pieces);
        }
        "message" => {
            messages.push(json!({"role": text("role")?, "content": pieces_of(item.get("content")?)?}));
        }
        "reasoning" => {
            // What only another service can decrypt does not reach the model.
            let reasoning = reasoning_of(item);
            if !reasoning.is_empty() {
                let message = assistant(messages)?;
                add_line(field(message, "reasoning_content")?, &reasoning);
                add_line(field(message, "reasoning")?, &reasoning);
            }
        }
        // The name alone would lead to another tool.
        "function_call" if text("namespace").is_none_or(str::is_empty) => {
            // Ollama does not accept a chat request with an empty text here.
            let arguments = text("arguments").map(|text| if text.is_empty() { "{}" } else { text })?;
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

/// Changes a request for a server other than llama-server.
///
/// llama-server gives the pieces of a text to the chat template as they are, and some templates treat them differently
/// from one text. Ollama puts them together in `/v1/responses`, but would make one message of each in a chat request.
/// It also leaves out empty instructions there, and ignores the effort if the model cannot reason. A chat request with
/// an effort would be refused.
pub(super) fn fit_ollama(chat: &mut Value, answer: Option<&ModelAnswer>) {
    let effort = chat.get("reasoning_effort");
    if effort.is_some_and(|effort| effort != "none")
        && answer.is_none_or(|answer| answer.reasoning.is_empty())
        && let Some(settings) = chat.as_object_mut()
    {
        settings.shift_remove("reasoning_effort");
    }
    let Some(messages) = chat.get_mut("messages").and_then(Value::as_array_mut) else { return };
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
        let kind = field("type");
        let text = match kind.as_str() {
            CALL => field("arguments"),
            REASONING => reasoning_of(item),
            _ => {
                let pieces = item.get("content").and_then(Value::as_array).into_iter().flatten();
                let text = |piece: &Value| {
                    Some(piece.get("text").or_else(|| piece.get("refusal"))?.as_str()?.to_owned())
                };
                pieces.filter_map(text).collect()
            }
        };
        Self { id: field("id"), kind, name: field("name"), text }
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
        // The second reason is one of llama-server. In a chat request, it says "length" for both.
        let reason = response.pointer("/incomplete_details/reason").and_then(Value::as_str);
        self.is_cut_off = matches!(reason, Some("max_output_tokens" | "context_limit"));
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

    use super::{answer_of, chat_path, chat_request, fit_ollama};
    use crate::session::{Call, ModelAnswer};

    /// The messages as llama-server and as Ollama would make them.
    fn messages(input: &Value) -> [Value; 2] {
        let mut chat = chat_request(&json!({"instructions": "", "input": input})).unwrap();
        let of_llama = chat["messages"].as_array().unwrap()[1..].to_vec();
        fit_ollama(&mut chat, None);
        [Value::Array(of_llama), chat["messages"].clone()]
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
                    "reasoning": "I have to look.", "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "read", "arguments": "{\"path\":\"a.txt\"}"}},
                    {"id": "call_2", "type": "function", "function": {"name": "list", "arguments": "{}"}}]},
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
        assert_eq!(chat_request(&request), Some(expected));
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
            {"type": "message", "role": "assistant", "content": [{"type": "refusal", "refusal": "No."}]},
            {"type": "function_call_output", "call_id": "1", "output": "hello"},
            // As Ollama writes it. What is encrypted is not for this server.
            {"type": "reasoning", "summary": [{"type": "summary_text", "text": "Hm"}], "encrypted_content": "Hm"},
            {"type": "reasoning", "summary": [], "encrypted_content": "gAAAA"},
            {"type": "message", "role": "assistant", "content": "It says hello."},
            {"type": "message", "role": "assistant", "content": "Done."},
        ]);
        let call = json!({"id": "1", "type": "function", "function": {"name": "read", "arguments": "{}"}});
        let expected = |question: Value, refusal: Value, answer: Value| {
            json!([
                {"role": "user", "content": question},
                {"role": "assistant", "content": refusal, "tool_calls": [call]},
                {"role": "tool", "tool_call_id": "1", "content": "hello"},
                {"role": "assistant", "content": answer, "reasoning_content": "Hm", "reasoning": "Hm"},
            ])
        };
        let of_llama = expected(
            json!([text("Read "), text("a.txt")]),
            json!([text("No.")]),
            json!([text("It says hello."), text("Done.")]),
        );
        let of_ollama = expected(json!("Read a.txt"), json!("No."), json!("It says hello.\nDone."));
        assert_eq!(messages(&input), [of_llama, of_ollama]);
    }

    #[test]
    fn ollama_gets_an_effort_only_for_a_model_that_reasons() {
        let effort = |effort: &str, reasoning: &str| {
            let mut chat = chat_request(&json!({"input": "Hi", "reasoning": {"effort": effort}})).unwrap();
            fit_ollama(
                &mut chat,
                Some(&ModelAnswer { reasoning: reasoning.to_owned(), ..ModelAnswer::default() }),
            );
            chat.get("reasoning_effort").cloned()
        };
        assert_eq!(effort("low", "Hm"), Some(json!("low")));
        assert_eq!(effort("low", ""), None);
        assert_eq!(effort("none", ""), Some(json!("none")));
    }

    #[test]
    fn translates_the_choice_of_a_tool() {
        let choice = |choice: Value| {
            chat_request(&json!({"input": "Hi", "tool_choice": choice})).unwrap().get("tool_choice").cloned()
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
            assert_eq!(chat_request(&request), None, "{request}");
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
        let end = |output: Value| json!({"type": "response.completed", "response": {"output": output, "usage": {"input_tokens": 31}}});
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
        assert_eq!(stopped, ModelAnswer { is_unfinished: true, prompt_tokens: None, ..answer() });
        let error = json!({"type": "error", "message": "out of memory"});
        assert_eq!(stream(&[error]).refusal.as_deref(), Some("out of memory"));
        // llama-server gives no type if something goes wrong in the middle.
        let error = answer_of(200, b"data: {\"error\":{\"message\":\"out of memory\"}}\n\n").unwrap();
        assert_eq!((error.refusal.as_deref(), error.is_unfinished), (Some("out of memory"), false));
    }
}

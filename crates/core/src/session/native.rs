//! Turns a request to `/v1/responses` into the one to `/api/chat` that Ollama makes of it.
//!
//! Follows `FromResponsesRequest` in `openai/responses.go` of Ollama. Only this form gives the model the same prompt: a
//! chat completions request cannot have a text and an image in one message, and it drops the oldest messages of a
//! conversation that is too long. What Ollama ignores is left out.

use serde_json::{Map, Value, json};

/// The numbers of a version.
pub(super) type Version = [u64; 3];

/// From here on, Ollama gives the members of a group of tools to the model.
const KNOWS_GROUPS: Version = [0, 34, 0];
/// From here on, it refuses a conversation that is too long, unless the request says otherwise.
const REFUSES_LONG: Version = [0, 40, 16];
const UNAVAILABLE_IMAGE: &str =
    "\n\n[This image is unavailable. Attach the image again, or continue without the image.]\n\n";

/// A program that people have built themselves says 0.0.0 and counts as the newest.
pub(super) fn version(text: &str) -> Version {
    let mut numbers = text.split(|character: char| !character.is_ascii_digit()).map(str::parse);
    let version = [(); 3].map(|()| numbers.next().and_then(Result::ok).unwrap_or(0));
    if version == [0; 3] { [u64::MAX; 3] } else { version }
}

/// The request in the form of `/api/chat`. `model` is what `/api/show` says about the model.
///
/// # Errors
/// Why there is none, to follow the word "because".
pub(super) fn native_request(request: &Value, version: Version, model: &Value) -> Result<Value, String> {
    let tools = list(request, "tools");
    let is_group = |tool: &&Value| matches!(kind(tool), "namespace" | "tool_search");
    if version < KNOWS_GROUPS
        && let Some(tool) = tools.iter().find(is_group)
    {
        return Err(format!(
            "Ollama supports tools of the type \"{}\" only from version 0.34 on",
            kind(tool)
        ));
    }
    let mut talk = Talk { tools: tools.iter().collect(), ..Talk::default() };
    if let Some(rules) = text(request, "instructions").filter(|rules| !rules.is_empty()) {
        talk.messages.push(json!({"role": "system", "content": rules}));
    }
    match request.get("input") {
        Some(Value::String(text)) => talk.messages.push(json!({"role": "user", "content": text})),
        Some(Value::Array(items)) => {
            let found = items.iter().filter(|item| kind(item) == "tool_search_output");
            talk.tools.extend(found.flat_map(|item| list(item, "tools")));
            for (index, item) in items.iter().enumerate() {
                talk.add(item, items.get(index + 1))?;
            }
        }
        _ => return Err("it contains no conversation".to_owned()),
    }
    talk.end_reasoning();

    let set = |key: &str| request.get(key).filter(|value| !value.is_null()).cloned();
    let mut chat = Map::new();
    chat.insert("model".into(), set("model").unwrap_or_default());
    chat.insert("messages".into(), Value::Array(talk.messages));
    let tools = chat_tools(tools);
    if !tools.is_empty() {
        chat.insert("tools".into(), Value::Array(tools));
    }
    let effort = request.get("reasoning").and_then(|reasoning| text(reasoning, "effort"));
    if let Some(think) = set("think").or_else(|| thinking(effort?, model)) {
        chat.insert("think".into(), think);
    }
    if let Some(format) = request.pointer("/text/format").and_then(chat_format) {
        chat.insert("format".into(), format);
    }
    let options = [("temperature", "temperature"), ("top_p", "top_p"), ("max_output_tokens", "num_predict")];
    let options: Map<_, _> =
        options.into_iter().filter_map(|(key, name)| Some((name.to_owned(), set(key)?))).collect();
    if !options.is_empty() {
        chat.insert("options".into(), Value::Object(options));
    }
    let cuts = set("truncation").map(|truncation| truncation == "auto");
    if let Some(cuts) = cuts.or((version >= REFUSES_LONG).then_some(false)) {
        chat.insert("truncate".into(), json!(cuts));
    }
    chat.insert("stream".into(), json!(set("stream") == Some(Value::Bool(true))));
    Ok(Value::Object(chat))
}

fn thinking(effort: &str, model: &Value) -> Option<Value> {
    // Some models know only on and off, and some have names of their own.
    let values = model.get("thinking").map(|thinking| list(thinking, "values")).unwrap_or_default();
    let abilities = list(model, "capabilities");
    match effort {
        "" => None,
        "none" => Some(json!(false)),
        // Older versions do not list what a model can do.
        _ if !abilities.is_empty() && !abilities.iter().any(|ability| ability == "thinking") => None,
        "minimal" | "low" | "medium" | "high" | "xhigh" | "ultra" | "max"
            if !values.is_empty() && !values.iter().any(Value::is_string) =>
        {
            Some(json!(true))
        }
        "minimal" if values.is_empty() => Some(json!("low")),
        "xhigh" | "ultra" if values.is_empty() => Some(json!("max")),
        _ => Some(json!(effort)),
    }
}

fn chat_format(format: &Value) -> Option<Value> {
    match kind(format) {
        "json_object" => Some(json!("json")),
        "json_schema" => format.get("schema").filter(|schema| !schema.is_null()).cloned(),
        _ => None,
    }
}

/// The conversation so far.
#[derive(Default)]
struct Talk<'a> {
    messages: Vec<Value>,
    /// Waits for the message or the call that it led to.
    reasoning: String,
    /// All tools that the model could know, for calls that do not say from which group they are.
    tools: Vec<&'a Value>,
}

impl Talk<'_> {
    fn add(&mut self, item: &Value, next: Option<&Value>) -> Result<(), String> {
        let id = text(item, "call_id").unwrap_or_default();
        let named = || self.qualified(text(item, "namespace"), text(item, "name").unwrap_or_default());
        match kind(item) {
            "message" if text(item, "role") == Some("assistant") => {
                let mut message = message("assistant", item.get("content"))?;
                self.reason(&mut message);
                let answered = next.filter(|next| is_result(next)).and_then(|next| text(next, "call_id"));
                match self.messages.last_mut() {
                    // The result has to follow its call.
                    Some(last) if answered.is_some_and(|id| calls(last, id)) => merge(last, &message),
                    _ => self.messages.push(message),
                }
            }
            "message" => {
                self.end_reasoning();
                let role = text(item, "role").unwrap_or_default();
                self.messages.push(message(role, item.get("content"))?);
            }
            "agent_message" => {
                self.end_reasoning();
                let mut message = message("user", item.get("content"))?;
                let name = |key: &str| text(item, key).unwrap_or_default();
                let (from, to) = (name("author"), name("recipient"));
                if !(from.is_empty() && to.is_empty()) {
                    let content = text(&message, "content").unwrap_or_default();
                    let content = format!("Agent message from {from:?} to {to:?}:\n{content}");
                    set_field(&mut message, "content", content.into());
                }
                self.messages.push(message);
            }
            "reasoning" => {
                let pieces = ["summary", "content"].into_iter().flat_map(|key| list(item, key));
                let pieces: Vec<_> = pieces.filter_map(|piece| text(piece, "text")).collect();
                join(&mut self.reasoning, &pieces.join("\n"));
            }
            "function_call" => {
                let name = named();
                let arguments = match text(item, "arguments").filter(|text| !text.is_empty()) {
                    Some(text) => serde_json::from_str(text)
                        .map_err(|_| format!("the arguments of a call of {name} are not valid JSON"))?,
                    None => json!({}),
                };
                self.call(id, &name, &arguments);
            }
            "custom_tool_call" => {
                let input = text(item, "input").unwrap_or_default();
                self.call(id, &named(), &json!({"input": input}));
            }
            "tool_search_call" => {
                self.call(id, "tool_search", item.get("arguments").unwrap_or(&json!({})));
            }
            _ if is_result(item) => {
                self.end_reasoning();
                let mut message = message("tool", item.get("output"))?;
                if id.is_empty() {
                    let name =
                        qualified_name(text(item, "namespace"), text(item, "name").unwrap_or_default());
                    set_field(&mut message, "tool_name", name.into());
                } else {
                    set_field(&mut message, "tool_call_id", id.into());
                }
                self.messages.push(message);
            }
            "tool_search_output" => {
                self.end_reasoning();
                let content = found_tools(list(item, "tools"));
                self.messages.push(json!({"role": "tool", "content": content, "tool_name": "tool_search",
                                          "tool_call_id": id}));
            }
            // The model gets only what it said afterwards.
            "web_search_call" => {}
            kind => return Err(no_chat_form(kind)),
        }
        Ok(())
    }

    fn call(&mut self, id: &str, name: &str, arguments: &Value) {
        let call = json!({"id": id, "function": {"name": name, "arguments": arguments}});
        if self.messages.last().is_none_or(|last| text(last, "role") != Some("assistant")) {
            self.messages.push(json!({"role": "assistant", "content": ""}));
        }
        let Some(mut last) = self.messages.pop() else { return };
        self.reason(&mut last);
        push(&mut last, "tool_calls", vec![call]);
        self.messages.push(last);
    }

    /// Adds the reasoning that led to this message.
    fn reason(&mut self, message: &mut Value) {
        let reasoning = std::mem::take(&mut self.reasoning);
        add_text(message, "thinking", &reasoning);
    }

    /// Nothing follows that the reasoning belongs to.
    fn end_reasoning(&mut self) {
        if self.reasoning.is_empty() {
            return;
        }
        if let Some(mut last) = self.messages.pop_if(|last| !list(last, "tool_calls").is_empty()) {
            self.reason(&mut last);
            self.messages.push(last);
        } else {
            let mut message = json!({"role": "assistant", "content": ""});
            self.reason(&mut message);
            self.messages.push(message);
        }
    }

    /// The name that the model knows. A call without a group can have the whole name in one of several forms.
    fn qualified(&self, group: Option<&str>, name: &str) -> String {
        if group.is_some_and(|group| !group.is_empty()) {
            return qualified_name(group, name);
        }
        for tool in self.tools.iter().filter(|tool| kind(tool) == "namespace") {
            let group = text(tool, "name").unwrap_or_default();
            for member in list(tool, "tools").iter().filter_map(|member| text(member, "name")) {
                let qualified = qualified_name(Some(group), member);
                if qualified == name
                    || format!("{group}.{member}") == name
                    || format!("{group}:{member}") == name
                {
                    return qualified;
                }
            }
        }
        name.to_owned()
    }
}

/// What the model calls the member of a group.
pub(super) fn qualified_name(group: Option<&str>, name: &str) -> String {
    let group = group.unwrap_or_default();
    let rest = name.strip_prefix(group).unwrap_or_default();
    if group.is_empty() || name.is_empty() || rest.starts_with(['.', '_']) {
        name.to_owned()
    } else if name.starts_with('_') {
        format!("{group}{name}")
    } else {
        format!("{group}.{name}")
    }
}

pub(super) fn no_chat_form(kind: &str) -> String {
    format!("it contains \"{kind}\", which has no form in a chat request")
}

/// A message with these pieces. All texts become one, and the images have a place of their own.
fn message(role: &str, content: Option<&Value>) -> Result<Value, String> {
    let mut words = String::new();
    let mut images = Vec::new();
    match content {
        Some(Value::String(text)) => words.push_str(text),
        Some(Value::Array(pieces)) => {
            for piece in pieces {
                let field = |key: &str| text(piece, key).unwrap_or_default();
                match kind(piece) {
                    "input_text" | "output_text" => words.push_str(field("text")),
                    "refusal" => words.push_str(field("refusal")),
                    "encrypted_content" => words.push_str(field("encrypted_content")),
                    "input_image" if field("image_url").is_empty() && !field("file_id").is_empty() => {
                        words.push_str(UNAVAILABLE_IMAGE);
                    }
                    "input_image" => {
                        let data = field("image_url").split_once(";base64,");
                        let data = data.filter(|(start, _)| start.starts_with("data:"));
                        let (_, data) = data.ok_or("it contains an image that is only an address")?;
                        images.push(json!(data));
                    }
                    kind => return Err(no_chat_form(kind)),
                }
            }
        }
        _ => {}
    }
    let mut message = json!({"role": role, "content": words});
    if !images.is_empty() {
        push(&mut message, "images", images);
    }
    Ok(message)
}

fn is_result(item: &Value) -> bool {
    matches!(kind(item), "function_call_output" | "custom_tool_call_output")
}

/// Whether the message has the call with this identifier.
fn calls(message: &Value, id: &str) -> bool {
    !id.is_empty() && list(message, "tool_calls").iter().any(|call| text(call, "id") == Some(id))
}

fn merge(message: &mut Value, other: &Value) {
    for key in ["content", "thinking"] {
        add_text(message, key, text(other, key).unwrap_or_default());
    }
    push(message, "images", list(other, "images").to_vec());
}

fn add_text(message: &mut Value, key: &str, more: &str) {
    if !more.is_empty() {
        let mut all = text(message, key).unwrap_or_default().to_owned();
        join(&mut all, more);
        set_field(message, key, all.into());
    }
}

fn join(text: &mut String, more: &str) {
    if !text.is_empty() && !more.is_empty() {
        text.push('\n');
    }
    text.push_str(more);
}

fn push(message: &mut Value, key: &str, more: Vec<Value>) {
    if !more.is_empty() {
        let all = [list(message, key), &more].concat();
        set_field(message, key, all.into());
    }
}

fn set_field(value: &mut Value, key: &str, new: Value) {
    if let Some(fields) = value.as_object_mut() {
        fields.insert(key.to_owned(), new);
    }
}

fn chat_tools(tools: &[Value]) -> Vec<Value> {
    let is_built_in = |name: &str| {
        ["web_search", "tool_search"].contains(&name) && tools.iter().any(|tool| kind(tool) == name)
    };
    let mut all = Vec::new();
    for tool in tools {
        match kind(tool) {
            "web_search" => all.push(json!({"type": "function", "function": {
                "name": "web_search",
                "description": "Search the web for current information.",
                "parameters": {"type": "object", "required": ["query"], "properties":
                    {"query": {"type": "string", "description": "The search query."}}},
            }})),
            "tool_search" => all.push(chat_tool(tool, "function", "tool_search")),
            // One of the app with the same name would be ambiguous.
            _ => all.extend(members(tool).into_iter().filter(|tool| !is_built_in(function_name(tool)))),
        }
    }
    all
}

/// The tools in a group, or the tool itself if it is not a group.
fn members(tool: &Value) -> Vec<Value> {
    let name = text(tool, "name").unwrap_or_default();
    if kind(tool) != "namespace" {
        return vec![chat_tool(tool, kind(tool), name)];
    }
    let mut members: Vec<_> = list(tool, "tools").iter().flat_map(members).collect();
    for member in &mut members {
        let qualified = qualified_name(Some(name), function_name(member));
        if let Some(function) = member.get_mut("function") {
            set_field(function, "name", qualified.into());
        }
    }
    members
}

fn function_name(tool: &Value) -> &str {
    tool.get("function").and_then(|function| text(function, "name")).unwrap_or_default()
}

fn chat_tool(tool: &Value, kind: &str, name: &str) -> Value {
    let mut function = json!({"name": name});
    if let Some(description) = tool.get("description").filter(|text| !text.is_null()) {
        set_field(&mut function, "description", description.clone());
    }
    if let Some(parameters) = tool.get("parameters").filter(|parameters| !parameters.is_null()) {
        let mut parameters = parameters.clone();
        // The order of the parameters gets lost here, but not in a chat request.
        parameters.sort_all_objects();
        set_field(&mut function, "parameters", parameters);
    }
    json!({"type": kind, "function": function})
}

/// What a search for tools has found, as the model reads it.
fn found_tools(tools: &[Value]) -> String {
    let mut found = Vec::new();
    for tool in tools {
        if kind(tool) != "namespace" {
            found.push(tool.clone());
            continue;
        }
        let group = text(tool, "name").unwrap_or_default();
        for member in list(tool, "tools") {
            let mut member = member.clone();
            let name = format!("{group}.{}", text(&member, "name").unwrap_or_default());
            set_field(&mut member, "name", name.into());
            if let Some(fields) = member.as_object_mut() {
                fields.sort_keys();
            }
            found.push(member);
        }
    }
    // Go writes these so that a web page could contain them.
    let text = Value::Array(found).to_string();
    text.replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026")
}

/// The type of an item, a tool or a piece. A message needs none.
fn kind(value: &Value) -> &str {
    let usual = if value.get("role").is_some() { "message" } else { "" };
    text(value, "type").unwrap_or(usual)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Version, native_request, qualified_name, version};

    const NEWEST: Version = [u64::MAX; 3];

    fn native(request: &Value) -> Value {
        native_request(request, NEWEST, &Value::Null).unwrap()
    }

    fn messages(input: &Value) -> Value {
        native(&json!({"input": input}))["messages"].clone()
    }

    fn mail() -> Value {
        json!({"type": "namespace", "name": "mail", "description": "Mail", "tools": [
            {"type": "function", "name": "read", "description": "Reads <a> mail.", "strict": false, "parameters":
                {"type": "object", "properties": {"id": {"type": "string"}, "box": {"type": "string"}}}}]})
    }

    fn call(id: &str, name: &str, arguments: Value) -> Value {
        json!({"id": id, "function": {"name": name, "arguments": arguments}})
    }

    #[test]
    fn gives_the_model_the_same_tools() {
        let tools = json!([
            mail(),
            {"type": "custom", "name": "apply_patch", "description": "Changes files.", "format": {"type": "grammar"}},
            {"type": "tool_search", "execution": "client", "description": "Finds tools.", "parameters": {}},
            {"type": "web_search", "external_web_access": false},
            {"type": "function", "name": "web_search"},
        ]);
        let request = json!({"model": "small", "input": "Hi", "tools": tools});
        let given = native(&request);
        let parameters =
            json!({"type": "object", "properties": {"id": {"type": "string"}, "box": {"type": "string"}}});
        let web = given["tools"][3].clone();
        let expected = json!([
            {"type": "function", "function":
                {"name": "mail.read", "description": "Reads <a> mail.", "parameters": parameters}},
            {"type": "custom", "function": {"name": "apply_patch", "description": "Changes files."}},
            {"type": "function", "function": {"name": "tool_search", "description": "Finds tools.", "parameters": {}}},
            web,
        ]);
        assert_eq!(given["tools"], expected);
        assert_eq!(web["function"]["name"], "web_search");
        assert!(web["function"]["parameters"]["properties"]["query"].is_object());
        // Ollama puts them in this order.
        assert!(given["tools"][0].to_string().contains(r#""properties":{"box":{"type":"string"},"id":"#));

        let refusal = native_request(&request, version("0.33.1"), &Value::Null).unwrap_err();
        assert_eq!(refusal, "Ollama supports tools of the type \"namespace\" only from version 0.34 on");
        assert!(native_request(&json!({"input": "Hi"}), version("0.33.1"), &Value::Null).is_ok());
    }

    #[test]
    fn names_the_member_of_a_group() {
        for (group, name, expected) in [
            (Some("mail"), "read", "mail.read"),
            (Some("mail"), "_read", "mail_read"),
            (Some("mail"), "mail.read", "mail.read"),
            (Some("mail"), "mail_read", "mail_read"),
            (Some("mail"), "mailbox", "mail.mailbox"),
            (Some(""), "read", "read"),
            (None, "read", "read"),
        ] {
            assert_eq!(qualified_name(group, name), expected);
        }
    }

    #[test]
    fn keeps_the_calls_of_a_conversation() {
        let request = json!({"tools": [mail()], "input": [
            {"type": "reasoning", "summary": [{"type": "summary_text", "text": "a"}], "content":
                [{"type": "reasoning_text", "text": "b"}], "encrypted_content": "gAAAA"},
            {"type": "function_call", "call_id": "1", "namespace": "mail", "name": "read", "arguments": "{\"id\":\"7\"}"},
            {"type": "function_call", "call_id": "2", "name": "mail:read", "arguments": ""},
            {"type": "function_call_output", "call_id": "1", "output": "Hello"},
            {"type": "function_call_output", "call_id": "2", "output": [
                {"type": "input_text", "text": "Good"}, {"type": "input_text", "text": "bye"}]},
            {"type": "custom_tool_call", "call_id": "3", "name": "apply_patch", "input": "x"},
            {"type": "custom_tool_call_output", "call_id": "3", "output": "ok"},
            {"type": "web_search_call", "status": "completed"},
            {"type": "tool_search_call", "call_id": "4", "arguments": {"query": "mail"}},
            {"type": "tool_search_output", "call_id": "4", "tools": [mail()]},
            {"type": "agent_message", "author": "/a", "recipient": "/b", "content": [{"type": "input_text", "text": "Hi"}]},
        ]});
        let found = "[{\"description\":\"Reads \\u003ca\\u003e mail.\",\"name\":\"mail.read\",\"parameters\":\
                     {\"type\":\"object\",\"properties\":{\"id\":{\"type\":\"string\"},\"box\":{\"type\":\"string\"}}},\
                     \"strict\":false,\"type\":\"function\"}]";
        let expected = json!([
            {"role": "assistant", "content": "", "thinking": "a\nb", "tool_calls": [
                call("1", "mail.read", json!({"id": "7"})), call("2", "mail.read", json!({}))]},
            {"role": "tool", "content": "Hello", "tool_call_id": "1"},
            {"role": "tool", "content": "Goodbye", "tool_call_id": "2"},
            {"role": "assistant", "content": "", "tool_calls": [call("3", "apply_patch", json!({"input": "x"}))]},
            {"role": "tool", "content": "ok", "tool_call_id": "3"},
            {"role": "assistant", "content": "", "tool_calls": [call("4", "tool_search", json!({"query": "mail"}))]},
            {"role": "tool", "content": found, "tool_name": "tool_search", "tool_call_id": "4"},
            {"role": "user", "content": "Agent message from \"/a\" to \"/b\":\nHi"},
        ]);
        assert_eq!(native(&request)["messages"], expected);
        let request = json!({"input": [{"type": "item_reference", "id": "msg_1"}]});
        assert_eq!(
            native_request(&request, NEWEST, &Value::Null).unwrap_err(),
            "it contains \"item_reference\", which has no form in a chat request"
        );
    }

    #[test]
    fn keeps_the_messages_of_the_model_apart() {
        let says = |text: &str| {
            json!({"type": "message", "role": "assistant", "content": [
            {"type": "output_text", "text": text}, {"type": "refusal", "refusal": "!"}]})
        };
        let read = json!({"type": "function_call", "call_id": "1", "name": "read", "arguments": "{}"});
        let result = json!({"type": "function_call_output", "call_id": "1", "output": "Hello"});
        let thought = json!({"type": "reasoning", "summary": [{"type": "summary_text", "text": "Hm"}]});
        let said = |text: &str| json!({"role": "assistant", "content": text});
        let input = json!([says("One"), says("Two"), read, says("Three"), result, thought]);
        let expected = json!([
            said("One!"),
            // The comment moves in front of the result.
            {"role": "assistant", "content": "Two!\nThree!", "tool_calls": [call("1", "read", json!({}))]},
            {"role": "tool", "content": "Hello", "tool_call_id": "1"},
            {"role": "assistant", "content": "", "thinking": "Hm"},
        ]);
        assert_eq!(messages(&input), expected);
    }

    #[test]
    fn a_text_and_an_image_stay_one_message() {
        let content = json!([
            {"type": "input_text", "text": "What is "},
            {"type": "input_image", "detail": "auto", "image_url": "data:image/png;base64,AA=="},
            {"type": "input_text", "text": "this?"},
        ]);
        let expected = json!([{"role": "user", "content": "What is this?", "images": ["AA=="]}]);
        assert_eq!(messages(&json!([{"role": "user", "content": content}])), expected);
        let elsewhere = json!([{"type": "input_image", "image_url": "https://example.com/a.png"}]);
        let request = json!({"input": [{"role": "user", "content": elsewhere}]});
        assert!(native_request(&request, NEWEST, &Value::Null).is_err());
    }

    #[test]
    fn keeps_only_the_settings_that_ollama_reads() {
        let schema = json!({"type": "object"});
        let request = json!({
            "model": "small", "instructions": "", "input": "Hi", "stream": true, "temperature": 0.5, "top_p": null,
            "max_output_tokens": 9, "tool_choice": "required", "extra_params": {"min_p": 1}, "previous_response_id": "a",
            "text": {"format": {"type": "json_schema", "name": "a", "schema": schema}},
        });
        let mut expected = json!({
            "model": "small", "messages": [{"role": "user", "content": "Hi"}], "stream": true, "format": schema,
            "options": {"temperature": 0.5, "num_predict": 9}, "truncate": false,
        });
        assert_eq!(native(&request), expected);
        let earlier = native_request(&request, version("0.40.15"), &Value::Null).unwrap();
        expected.as_object_mut().unwrap().remove("truncate");
        assert_eq!(earlier, expected);
        assert_eq!(native(&json!({"input": "Hi", "truncation": "auto"}))["truncate"], true);
        assert!(version("0.41.0-rc1") > version("0.40.26") && version("0.0.0") == NEWEST);
    }

    #[test]
    fn asks_for_reasoning_only_if_the_model_can_do_it() {
        let think = |effort: &str, model: &Value| {
            let request = json!({"input": "Hi", "reasoning": {"effort": effort}});
            native_request(&request, NEWEST, model).unwrap().get("think").cloned()
        };
        let model = |abilities: &[&str], values: Value| json!({"capabilities": abilities, "thinking": {"values": values}});
        let able = |values: Value| model(&["completion", "thinking"], values);
        assert_eq!(think("low", &model(&["completion"], json!([]))), None);
        assert_eq!(think("none", &model(&["completion"], json!([]))), Some(json!(false)));
        assert_eq!(think("low", &able(json!([false, true]))), Some(json!(true)));
        assert_eq!(think("minimal", &able(json!(["minimal", "high"]))), Some(json!("minimal")));
        assert_eq!(think("minimal", &able(json!([]))), Some(json!("low")));
        // An older version, which says nothing about the model.
        assert_eq!(think("xhigh", &Value::Null), Some(json!("max")));
    }
}

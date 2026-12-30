//! Sessions after public reports, each with one fault that the report describes. The fault is gone in the healthy variant.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use std::slice::from_ref;

use culp_core::{Call, CauseKind, Explanation, ModelAnswer, Pace, Question, Request, Transport, Turn};
use made_up::{FakeServer, call, default_question, expected, explain, say, text, tokens, wrong};
use serde_json::{Value, json};

const MARKS: &[&str] = &["<|im_start|>", "<|im_end|>"];

/// How a template writes the parts of a conversation.
#[derive(Clone, Copy)]
struct Form {
    tool: fn(&Value) -> String,
    call: fn(&Value) -> String,
    result: fn(&Value) -> String,
    has_tools: fn(&Value) -> bool,
}

const FORM: Form = Form {
    tool: Value::to_string,
    call: |call| {
        let call = &call["function"];
        let arguments =
            call["arguments"].as_str().map_or_else(|| call["arguments"].to_string(), str::to_owned);
        format!("<tool_call>\n{{\"name\": {}, \"arguments\": {arguments}}}\n</tool_call>", call["name"])
    },
    result: |message| format!("<tool_response>\n{}\n</tool_response>", plain(message)),
    has_tools: |_| true,
};

fn plain(message: &Value) -> String {
    match &message["content"] {
        Value::Array(pieces) => {
            pieces.iter().filter_map(|piece| piece["text"].as_str()).collect::<Vec<_>>().join("\n")
        }
        content => content.as_str().unwrap_or_default().to_owned(),
    }
}

/// Like the template of Qwen.
fn chatml(body: &Value, form: Form) -> String {
    let mut prompt = String::new();
    let messages = body["messages"].as_array().unwrap();
    let mut rules: Vec<String> =
        messages.iter().filter(|message| message["role"] == "system").map(plain).collect();
    let tools: Vec<_> = body["tools"].as_array().into_iter().flatten().map(form.tool).collect();
    if !tools.is_empty() && (form.has_tools)(body) {
        rules.push(format!(
            "# Tools\n\nYou may call one or more functions to assist with the user query.\n<tools>\n{}\n</tools>\n\nFor \
             each function call, return a json object with function name and arguments within <tool_call></tool_call> \
             XML tags.",
            tools.join("\n")
        ));
    }
    if !rules.is_empty() {
        prompt += &format!("<|im_start|>system\n{}<|im_end|>\n", rules.join("\n\n"));
    }
    for message in messages.iter().filter(|message| message["role"] != "system") {
        let text = plain(message);
        prompt += &match message["role"].as_str().unwrap() {
            "assistant" => {
                let thoughts = message["reasoning_content"].as_str().or(message["thinking"].as_str());
                let thoughts =
                    thoughts.map(|text| format!("<think>\n{text}\n</think>\n")).unwrap_or_default();
                let calls: Vec<_> =
                    message["tool_calls"].as_array().into_iter().flatten().map(form.call).collect();
                format!("<|im_start|>assistant\n{thoughts}{text}{}<|im_end|>\n", calls.join("\n"))
            }
            "tool" => format!("<|im_start|>user\n{}<|im_end|>\n", (form.result)(message)),
            role => format!("<|im_start|>{role}\n{text}<|im_end|>\n"),
        };
    }
    prompt + "<|im_start|>assistant\n"
}

fn qwen(body: &Value) -> Result<String, &'static str> {
    Ok(chatml(body, FORM))
}

/// What the person said last.
fn asked(prompt: &str) -> &str {
    let is_said = |turn: &&str| turn.starts_with("user\n") && !turn.contains("<tool_response>");
    prompt.split("<|im_start|>").filter(is_said).last().unwrap_or_default()
}

fn with(name: &str, arguments: &Value) -> Value {
    call(name, &arguments.to_string())
}

/// A message, and the text that the model really wrote for it.
fn raw(mut message: Value, raw: &str) -> Value {
    message["raw"] = raw.into();
    message
}

fn define(name: &str, description: &str, fields: &Value) -> Value {
    let required: Vec<_> = fields.as_object().unwrap().keys().cloned().collect();
    json!({"type": "function", "function": {"name": name, "description": description,
        "parameters": {"type": "object", "properties": fields, "required": required}}})
}

fn string(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

fn read_tool() -> Value {
    define("read", "Reads a file from the project.", &json!({"path": string("Path of the file.")}))
}

fn write_tool() -> Value {
    define(
        "write",
        "Writes a file.",
        &json!({"path": string("Path of the file."), "content": string("The new text of the file.")}),
    )
}

fn edit_tool() -> Value {
    define(
        "edit",
        "Replaces a text in a file.",
        &json!({"filePath": string("Path of the file."), "oldString": string("The text to replace."),
                "newString": string("The text to put in its place.")}),
    )
}

fn bash_tool() -> Value {
    define("bash", "Runs a command in the shell.", &json!({"command": string("The command.")}))
}

fn asks(id: &str, name: &str, arguments: &Value) -> Value {
    json!({"role": "assistant", "content": "", "tool_calls": [{"id": id, "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()}}]})
}

fn gets(id: &str, content: &str) -> Value {
    json!({"role": "tool", "tool_call_id": id, "content": content})
}

const RULES: &str = "You are a coding agent that works in the terminal of the user.\nUse the tools to look at files \
                     before you answer.\nKeep your answers short.\nNever commit without being asked.";
const OPENAI: &str = "/v1/chat/completions";
const OLLAMA: &str = "/api/chat";
const LOST: &str = "How can I help you today?";

/// The answer that the app would have got.
fn record(server: &FakeServer, path: &str, request: &Value) -> ModelAnswer {
    let mut body = request.clone();
    body["seed"] = json!(1);
    if path == OLLAMA {
        body["options"]["seed"] = json!(1);
    }
    let request = Request { uses_model: true, ..Request::post(path, body) };
    let reply = server.send(&request).unwrap();
    let body: Value = serde_json::from_slice(&reply.body).unwrap();
    let choice = body.pointer("/choices/0").unwrap_or(&body);
    let message = &choice["message"];
    let calls = message["tool_calls"].as_array().into_iter().flatten().map(|call| {
        let arguments = &call["function"]["arguments"];
        Call {
            name: call["function"]["name"].as_str().unwrap().to_owned(),
            arguments: arguments.as_str().map_or_else(|| arguments.to_string(), str::to_owned),
        }
    });
    let number = |place: &str| body.pointer(place).and_then(Value::as_u64);
    let count = number("/timings/predicted_n").or(number("/eval_count"));
    ModelAnswer {
        status: reply.status,
        refusal: body["error"]["message"].as_str().or(body["error"].as_str()).map(str::to_owned),
        text: message["content"].as_str().unwrap_or_default().to_owned(),
        reasoning: message["reasoning_content"].as_str().unwrap_or_default().to_owned(),
        calls: calls.collect(),
        is_cut_off: choice["finish_reason"] == "length" || choice["done_reason"] == "length",
        prompt_tokens: number("/usage/prompt_tokens").or(number("/prompt_eval_count")),
        pace: count.map(|count| Pace { written_tokens: count, written_ms: 9, ..Pace::default() }),
        ..ModelAnswer::default()
    }
}

fn turn_at(server: &FakeServer, path: &str, request: Value) -> Turn {
    let answer = Some(record(server, path, &request));
    Turn { path: path.to_owned(), request, answer, duration_ms: 1 }
}

/// What `why` has to say about each of them: the kind of the cause and words from its summary, or that it cannot tell.
const WANTED: [(&str, Option<CauseKind>, &str); 80] = [
    (
        "collate drops calls, none",
        Some(CauseKind::Conversation),
        "The results of tools do not stand directly after the calls that they belong to",
    ),
    (
        "tools vanish after results, expected",
        Some(CauseKind::NeverArrived),
        "Both tools never reached the model",
    ),
    ("tools vanish after results, none", Some(CauseKind::NeverArrived), "Both tools never reached the model"),
    (
        "enum not shown, none",
        Some(CauseKind::NeverArrived),
        "2 parts of the tool definitions never reached the model",
    ),
    ("unknown call dropped, none", Some(CauseKind::Conversation), "line 3 of the system prompt"),
    ("unknown call dropped, expected", Some(CauseKind::Conversation), "line 3 of the system prompt"),
    (
        "escaped twice, wrong",
        Some(CauseKind::Conversation),
        "the arguments of the tool call in message 3 and line 2 of message 4",
    ),
    ("escaped twice, expected", Some(CauseKind::WrongFormat), "a changed version of line 2 of message 4"),
    ("healthy, and the call has these words", None, ""),
    (
        "long prompt, none",
        // The person has to say that this step needed a tool.
        None,
        "",
    ),
    (
        "long prompt, expected",
        Some(CauseKind::Tools),
        "The app sends more text about its tools than this model can handle",
    ),
    (
        "reasoning not sent back, none",
        Some(CauseKind::Rewritten),
        "Your app does not send back what the model thought before its earlier answers",
    ),
    (
        "reasoning not sent back, expected",
        Some(CauseKind::Rewritten),
        "Your app does not send back what the model thought before its earlier answers",
    ),
    (
        "answer in reasoning, llama-server",
        Some(CauseKind::AnswerChanged),
        "Everything that the model writes arrives in the field for its thoughts",
    ),
    ("answer in reasoning, other server", Some(CauseKind::AnswerChanged), "also for a simple question"),
    ("ids refused, none", Some(CauseKind::Refused), "something else than an id of nine letters and digits"),
    (
        "numbers in stream, expected",
        Some(CauseKind::AnswerChanged),
        "The answer is good if the server sends it in one piece",
    ),
    (
        "numbers in stream, wrong",
        Some(CauseKind::AnswerChanged),
        "The answer is good if the server sends it in one piece",
    ),
    (
        "rules dropped after a call, expected",
        Some(CauseKind::Rewritten),
        "Your app changed the earlier conversation after request 1",
    ),
    ("rules dropped after a call, none", None, ""),
    (
        "memory replaces own rules, expected",
        Some(CauseKind::NeverArrived),
        "The Modelfile of this model has a system prompt of its own",
    ),
    (
        "memory replaces own rules, wrong",
        Some(CauseKind::NeverArrived),
        "The Modelfile of this model has a system prompt of its own",
    ),
    (
        "merged calls, none",
        Some(CauseKind::AnswerChanged),
        "The answer is good if the server sends it in one piece",
    ),
    ("JSON only, none", None, ""),
    ("JSON only, expected", None, ""),
    (
        "task does not fit, wrong",
        Some(CauseKind::ContextFull),
        "Part 1 of 2 of the last message of the user never reached the model",
    ),
    (
        "task does not fit, none",
        Some(CauseKind::ContextFull),
        "Part 1 of 2 of the last message of the user and your system prompt never reached the model",
    ),
    (
        "parser in thoughts, none",
        Some(CauseKind::AnswerChanged),
        "Everything that the model writes arrives in the field for its thoughts",
    ),
    ("request of the user missing, expected", Some(CauseKind::Conversation), "no question comes after it"),
    ("request of the user missing, wrong", None, ""),
    ("files do not fit, wrong", Some(CauseKind::ContextFull), "Message 2 of 4 never reached the model"),
    ("files do not fit, none", Some(CauseKind::ContextFull), "Message 2 of 4 never reached the model"),
    ("files do not fit, expected", Some(CauseKind::ContextFull), "Message 2 of 4 never reached the model"),
    ("string becomes object, llama-server", None, ""),
    ("string becomes object, other server", None, ""),
    ("repeat penalty, expected", Some(CauseKind::Settings), "the setting repeat_penalty"),
    ("repeat penalty, wrong", Some(CauseKind::Settings), "the setting repeat_penalty"),
    ("search results missing, expected", None, ""),
    ("search results missing, wrong", None, ""),
    (
        "later system message refused, none",
        Some(CauseKind::Refused),
        "without message 4, a later system prompt. It is a system prompt that does not stand at the beginning",
    ),
    ("same call twice, none", None, ""),
    (
        "empty content, none",
        Some(CauseKind::Added),
        "Your app sends an empty text with the earlier calls of tools",
    ),
    (
        "empty content, expected",
        Some(CauseKind::Added),
        "Your app sends an empty text with the earlier calls of tools",
    ),
    ("name from argument, vLLM, none, 1 lines", Some(CauseKind::AnswerChanged), "In this call"),
    (
        "name from argument, llama-server, none, 1 lines",
        Some(CauseKind::AnswerChanged),
        "The model wrote this call right",
    ),
    ("name from argument, vLLM, expected, 1 lines", Some(CauseKind::AnswerChanged), "In this call"),
    ("name from argument, vLLM, none, 4 lines", Some(CauseKind::AnswerChanged), "In this call"),
    (
        "name from argument, llama-server, none, 4 lines",
        Some(CauseKind::AnswerChanged),
        "The model wrote this call right",
    ),
    ("name from argument, vLLM, expected, 4 lines", Some(CauseKind::AnswerChanged), "In this call"),
    ("parallel calls, none", Some(CauseKind::Settings), "the setting parallel_tool_calls"),
    (
        "broken lines, vLLM, wrong",
        Some(CauseKind::Conversation),
        "the arguments of the tool call in message 3",
    ),
    (
        "broken lines, llama-server, wrong",
        Some(CauseKind::NeverArrived),
        "The server changes earlier calls when it writes them into the prompt",
    ),
    (
        "python in history, llama-server, none",
        Some(CauseKind::NeverArrived),
        "The server changes earlier calls when it writes them into the prompt",
    ),
    (
        "python in history, vLLM, none",
        Some(CauseKind::Conversation),
        "the arguments of the tool call in message 3",
    ),
    ("old date, wrong", Some(CauseKind::Added), "The server puts a text of its own into the conversation"),
    (
        "old date, expected, the app gives the right one",
        Some(CauseKind::Added),
        "The server puts a text of its own into the conversation",
    ),
    ("old date, expected, the app gives none", None, ""),
    ("open thoughts, none", Some(CauseKind::Conversation), "its own thoughts in message 3"),
    ("picture missing, wrong", Some(CauseKind::Conversation), "message 4"),
    ("picture missing, none", None, ""),
    ("cut off call is an error, none", Some(CauseKind::Settings), "The answer was cut off at 256 tokens"),
    ("call as JSON text, none", Some(CauseKind::AnswerChanged), "The model wrote a tool call"),
    ("empty search, expected", Some(CauseKind::Conversation), "The tool query_knowledge_files found nothing"),
    ("empty search, wrong", Some(CauseKind::Conversation), "The tool query_knowledge_files found nothing"),
    ("wrong parser, empty, llama-server", Some(CauseKind::AnswerChanged), "but no call arrives"),
    ("wrong parser, text, llama-server", Some(CauseKind::AnswerChanged), "The model wrote a tool call"),
    ("wrong parser, empty, other server", Some(CauseKind::AnswerChanged), "but no call arrives"),
    ("no room, none", Some(CauseKind::ContextFull), "The context was full before the answer was complete"),
    ("context divided, none", Some(CauseKind::ContextFull), "The conversation has 6012 tokens"),
    ("own penalty, expected", Some(CauseKind::Settings), "the server's own setting repeat_penalty (1.3)"),
    ("garbled path, expected", None, ""),
    ("garbled path, wrong", Some(CauseKind::Conversation), "line 6 of the system prompt"),
    ("healthy, expected \"cd \\\"C:\"", None, ""),
    ("the call has it, wrong \"cd \\\"C:\"", None, ""),
    ("healthy, expected \"C:\\\\Users\"", None, ""),
    ("the call has it, wrong \"C:\\\\Users\"", None, ""),
    ("healthy, expected \"C:\"", None, ""),
    ("the call has it, wrong \"C:\"", None, ""),
    ("healthy, expected \"dir\"", None, ""),
    ("the call has it, wrong \"dir\"", None, ""),
];

/// Explains the answers to these requests.
fn check(
    name: &str,
    server: &FakeServer,
    path: &str,
    requests: &[Value],
    question: &Question,
) -> Explanation {
    let turns = requests.iter().map(|request| turn_at(server, path, request.clone())).collect();
    let explanation = explain(server, turns, question);
    let (_, kind, words) = WANTED.iter().find(|(wanted, ..)| *wanted == name).unwrap();
    assert_eq!(explanation.cause.as_ref().map(|cause| cause.kind), *kind, "{name}: {explanation:#?}");
    let summary = explanation.cause.as_ref().map_or("", |cause| &cause.summary);
    assert!(summary.contains(words), "{name}: {summary}");
    explanation
}

/// The same without the fault.
fn fine(server: &FakeServer, path: &str, requests: &[Value]) {
    let turns = requests.iter().map(|request| turn_at(server, path, request.clone())).collect();
    let explanation = explain(server, turns, &default_question());
    assert_eq!((&explanation.cause, &explanation.error), (&None, &None));
    // Whether a question needs a tool is for the person to say.
    assert!(explanation.mistake.is_none_or(|mistake| mistake.id == "no-tool-used"));
}

type Template = fn(&Value) -> Result<String, &'static str>;
type Model = fn(&str, u64) -> Value;

fn ollama(template: Template, model: Model) -> FakeServer {
    FakeServer { is_ollama: true, drops_oldest: true, ..FakeServer::llama_server(template, model) }
}

fn llama(template: Template, model: Model) -> FakeServer {
    FakeServer { marks: MARKS, ..FakeServer::llama_server(template, model) }
}

/// vLLM, LM Studio or a gateway.
fn other(template: Template, model: Model) -> FakeServer {
    FakeServer { marks: MARKS, ..FakeServer::other(template, model) }
}

// ---------------------------------------------------------------- templates

/// https://github.com/ollama/ollama/issues/20462
#[test]
fn calls_of_a_second_message_get_lost() {
    fn collate(body: &Value) -> Result<String, &'static str> {
        let mut body = body.clone();
        let mut messages: Vec<Value> = Vec::new();
        for message in body["messages"].as_array().unwrap() {
            match messages.last_mut() {
                Some(last) if last["role"] == message["role"] && message["role"] != "tool" => {
                    last["content"] = format!("{}\n\n{}", plain(last), plain(message)).into();
                }
                _ => messages.push(message.clone()),
            }
        }
        body["messages"] = messages.into();
        qwen(&body)
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("port") {
            return text(LOST);
        }
        if prompt.contains("{\"path\":\"b.toml\"}") {
            text("a.toml uses port 8080 and b.toml uses port 9090.")
        } else {
            with("read", &json!({"path": "b.toml"}))
        }
    }
    let mut first = asks("c1", "read", &json!({"path": "a.toml"}));
    first["content"] = "Let me check.".into();
    let messages = json!([
        say("system", RULES),
        say("user", "Which port do a.toml and b.toml use?"),
        first,
        asks("c2", "read", &json!({"path": "b.toml"})),
        gets("c1", "port = 8080"),
        gets("c2", "port = 9090")
    ]);
    let request = json!({"model": "fake", "messages": messages, "tools": [read_tool(), write_tool()]});
    check(
        "collate drops calls, none",
        &ollama(collate, model),
        OLLAMA,
        from_ref(&request),
        &default_question(),
    );
    fine(&ollama(qwen, model), OLLAMA, &[request]);
}

/// https://github.com/ollama/ollama/issues/13334
#[test]
fn tools_only_near_the_end() {
    fn ministral(body: &Value) -> Result<String, &'static str> {
        let has_tools = |body: &Value| {
            let messages = body["messages"].as_array().unwrap();
            let start = messages.len().saturating_sub(2);
            messages[start..].iter().any(|message| message["role"] == "user")
        };
        Ok(chatml(body, Form { has_tools, ..FORM }))
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("add them") {
            text(LOST)
        } else if prompt.contains("\"name\":\"add\"") {
            with("add", &json!({"a": 106.16, "b": 52.59}))
        } else {
            text("Together, the two results are about 162.")
        }
    }
    let numbers = json!({"a": {"type": "number", "description": "The first."},
        "b": {"type": "number", "description": "The second."}});
    let tools = json!([
        define("power", "Raises a to the power of b.", &numbers),
        define("add", "Adds a and b.", &numbers)
    ]);
    let calls = json!({"role": "assistant", "content": "", "tool_calls": [
        {"id": "c1", "type": "function", "function": {"name": "power", "arguments": "{\"a\":2.3,\"b\":5.6}"}},
        {"id": "c2", "type": "function", "function": {"name": "power", "arguments": "{\"a\":5.6,\"b\":2.3}"}}]});
    let messages = json!([
        say("system", "You are a calculator. Use the tools for every step."),
        say("user", "Hello"),
        say("assistant", "Hello! What do you want to know?"),
        say("user", "What is 2.3 ^ 5.6 and 5.6 ^ 2.3? Now add them together."),
        calls,
        gets("c1", "106.16"),
        gets("c2", "52.59")
    ]);
    let request = json!({"model": "fake", "messages": messages, "tools": tools});
    let server = ollama(ministral, model);
    check("tools vanish after results, expected", &server, OPENAI, from_ref(&request), &expected("add"));
    check("tools vanish after results, none", &server, OPENAI, from_ref(&request), &default_question());
    fine(&ollama(qwen, model), OPENAI, &[request]);
}

/// https://github.com/ollama/ollama/issues/12763
#[test]
fn allowed_values_are_not_shown() {
    fn harmony(body: &Value) -> Result<String, &'static str> {
        let tool = |tool: &Value| {
            let function = &tool["function"];
            let fields = function["parameters"]["properties"].as_object().unwrap().iter();
            let fields: String = fields
                .map(|(name, field)| {
                    let what = field["description"].as_str().map(|text| format!("  // {text}\n"));
                    format!(
                        "{}  {name}: {},\n",
                        what.unwrap_or_default(),
                        field["type"].as_str().unwrap_or("any")
                    )
                })
                .collect();
            format!(
                "// {}\ntype {} = (_: {{\n{fields}}}) => any;",
                function["description"].as_str().unwrap_or_default(),
                function["name"].as_str().unwrap()
            )
        };
        Ok(chatml(body, Form { tool, ..FORM }))
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("reading") {
            return text(LOST);
        }
        let unit = if prompt.contains("fahrenheit") { "celsius" } else { "C" };
        with("record_reading", &json!({"sensor": "s1", "unit": unit, "value": 21}))
    }
    let mut tool = define(
        "record_reading",
        "Stores a reading of a sensor.",
        &json!({"sensor": string("Name of the sensor."), "unit": string("Unit of the value."),
                "value": {"type": "number", "description": "What it shows."}}),
    );
    tool["function"]["parameters"]["properties"]["unit"]["enum"] = json!(["celsius", "fahrenheit"]);
    let messages = json!([
        say("system", "You store readings of sensors."),
        say("user", "Store a reading of 21 degrees Celsius for s1.")
    ]);
    let request = json!({"model": "fake", "messages": messages, "tools": [tool]});
    check("enum not shown, none", &ollama(harmony, model), OPENAI, from_ref(&request), &default_question());
    fine(&ollama(qwen, model), OPENAI, &[request]);
}

/// https://github.com/ollama/ollama/issues/19377
#[test]
fn a_call_of_an_unknown_tool_is_dropped() {
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("steel") {
            return text(LOST);
        }
        let name = if prompt.contains("CreateMaterial") { "CreateMaterial" } else { "create_material" };
        with(name, &json!({"name": "steel"}))
    }
    fn drops_unknown(mut message: Value) -> Value {
        if message["tool_calls"][0]["function"]["name"] == "CreateMaterial" {
            message.as_object_mut().unwrap().remove("tool_calls");
        }
        message
    }
    let rules = "You control a program for 3D models.\nWork step by step.\nMaterials are made with CreateMaterial \
                 before they are used.\nNames are in English.\nReport what you did.";
    let messages = json!([say("system", rules), say("user", "Make a material named steel.")]);
    let tools = json!([
        define("create_material", "Makes a new material.", &json!({"name": string("Its name.")})),
        define("create_object", "Makes a new object.", &json!({"name": string("Its name.")}))
    ]);
    let request = json!({"model": "fake", "messages": messages, "tools": tools});
    let server = FakeServer { reader: drops_unknown, ..ollama(qwen, model) };
    check("unknown call dropped, none", &server, OLLAMA, from_ref(&request), &default_question());
    check(
        "unknown call dropped, expected",
        &server,
        OLLAMA,
        from_ref(&request),
        &expected("create_material"),
    );
    let mut healthy = request;
    healthy["messages"][0]["content"] = rules.replace("CreateMaterial", "create_material").into();
    fine(&server, OLLAMA, &[healthy]);
}

/// https://github.com/ggml-org/llama.cpp/issues/19520
#[test]
fn arguments_and_results_are_escaped_twice() {
    fn twice(body: &Value) -> Result<String, &'static str> {
        let call = |call: &Value| {
            let call = &call["function"];
            format!(
                "<tool_call>\n{{\"name\": {}, \"arguments\": {}}}\n</tool_call>",
                call["name"], call["arguments"]
            )
        };
        let result = |message: &Value| format!("<tool_response>\n{}\n</tool_response>", message["content"]);
        Ok(chatml(body, Form { call, result, ..FORM }))
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("hello.py") {
            return text(LOST);
        }
        let old = if prompt.contains("print(\\\"hi\\\")") {
            "    print(\\\"hi\\\")\\n"
        } else if prompt.contains("print(\"hi\")") {
            "    print(\"hi\")\n"
        } else {
            return with("read", &json!({"path": "hello.py"}));
        };
        with(
            "edit",
            &json!({"filePath": "hello.py", "newString": old.replace("hi", "hello"), "oldString": old}),
        )
    }
    let messages = json!([
        say("system", RULES),
        say("user", "Let hello.py say hello instead of hi."),
        asks("c1", "read", &json!({"path": "hello.py"})),
        gets("c1", "def main():\n    print(\"hi\")\n\nmain()\n")
    ]);
    let request =
        json!({"model": "fake", "messages": messages, "tools": [read_tool(), edit_tool(), bash_tool()]});
    let server = llama(twice, model);
    check("escaped twice, wrong", &server, OPENAI, from_ref(&request), &wrong("\\\"hi"));
    check("escaped twice, expected", &server, OPENAI, from_ref(&request), &expected("print(\"hello\")"));
    check(
        "healthy, and the call has these words",
        &llama(qwen, model),
        OPENAI,
        from_ref(&request),
        &expected("print(\"hello\")"),
    );
    fine(&llama(qwen, model), OPENAI, &[request]);
}

fn many_tools(count: usize) -> Vec<Value> {
    let what = "It takes the name of the thing and gives back everything that is known about it, in the form of a list \
                with one entry for each part. Use it only if the user asks for it, and never twice in a row, because it \
                is slow. The list can be long, so read it from the start and stop when you have found what you need. ";
    (0..count)
        .map(|number| {
            define(
                &format!("lookup_{number}"),
                &format!("Looks up number {number}. {}", what.repeat(3)),
                &json!({"name": string("Name of the thing."), "depth": string("How deep to look.")}),
            )
        })
        .collect()
}

/// https://github.com/ggml-org/llama.cpp/issues/26530
#[test]
fn no_call_with_many_tools_and_a_long_prompt() {
    fn template(body: &Value) -> Result<String, &'static str> {
        Ok(qwen(body)? + if body["tool_choice"] == "required" { "<tool_call>" } else { "" })
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("page") {
            return text(LOST);
        }
        if tokens(prompt) > 5000 && !prompt.ends_with("<tool_call>") {
            text("I'll help you create a page for the shop. Let me start with the structure.")
        } else {
            with("write", &json!({"path": "shop.html", "content": "<h1>Shop</h1>"}))
        }
    }
    let mut tools = many_tools(20);
    tools.extend([read_tool(), write_tool()]);
    let rules =
        format!("{RULES}\n{}", "Follow the style of the project in every file that you write.\n".repeat(60));
    let messages = json!([say("system", &rules), say("user", "Create a page for the shop.")]);
    let request = json!({"model": "fake", "messages": messages, "tools": tools});
    let server = llama(template, model);
    check("long prompt, none", &server, OPENAI, from_ref(&request), &default_question());
    check("long prompt, expected", &server, OPENAI, &[request], &expected("write"));
}

/// https://github.com/ggml-org/llama.cpp/issues/22684
#[test]
fn the_app_does_not_send_the_reasoning_back() {
    const CALL: &str =
        "<tool_call>\n<function=read>\n<parameter=path>\nsrc/b.rs\n</parameter>\n</function>\n</tool_call>";
    fn interleaved(body: &Value) -> Result<String, &'static str> {
        let mut body = body.clone();
        for message in body["messages"].as_array_mut().unwrap() {
            if message["role"] == "assistant" && message["reasoning_content"].is_null() {
                message["reasoning_content"] = "".into();
            }
        }
        qwen(&body)
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("a.rs") {
            return text(LOST);
        }
        if prompt.contains("<think>\n\n</think>") {
            let thoughts = format!("Now b.rs.\n{CALL}");
            return raw(json!({"content": "", "reasoning_content": thoughts}), &format!("<think>{thoughts}"));
        }
        let mut answer = with("read", &json!({"path": "src/a.rs"}));
        if !prompt.contains("fn a()") {
            answer["reasoning_content"] = "I read a.rs first.".into();
            return answer;
        }
        answer = with("read", &json!({"path": "src/b.rs"}));
        answer["reasoning_content"] = "Now b.rs.".into();
        raw(answer, &format!("<think>Now b.rs.</think>{CALL}"))
    }
    let first = vec![say("system", RULES), say("user", "Compare src/a.rs with src/b.rs.")];
    let steps = |has_thoughts: bool| {
        let mut asked = asks("c1", "read", &json!({"path": "src/a.rs"}));
        if has_thoughts {
            asked["reasoning_content"] = "I read a.rs first.".into();
        }
        [first.clone(), vec![asked, gets("c1", "fn a() -> u8 {\n    1\n}")]].concat()
    };
    let request = |messages: Vec<Value>| json!({"model": "fake", "messages": messages, "tools": [read_tool(), write_tool()]});
    let requests = [request(first.clone()), request(steps(false))];
    let server = llama(interleaved, model);
    check("reasoning not sent back, none", &server, OPENAI, &requests, &default_question());
    check("reasoning not sent back, expected", &server, OPENAI, &requests, &expected("read"));
    fine(&server, OPENAI, &[request(first.clone()), request(steps(true))]);
}

/// https://github.com/ggml-org/llama.cpp/issues/27134
#[test]
fn the_answer_is_put_into_the_reasoning() {
    fn model(prompt: &str, _: u64) -> Value {
        text(if asked(prompt).contains("2+2") { "2+2=4. Two and two make four." } else { LOST })
    }
    fn misfiled(message: Value) -> Value {
        json!({"content": "", "reasoning_content": message["content"]})
    }
    let messages = json!([say("system", "You are a helpful assistant."), say("user", "What is 2+2?")]);
    let request =
        json!({"model": "fake", "messages": messages, "chat_template_kwargs": {"enable_thinking": false}});
    let ask = &default_question();
    check(
        "answer in reasoning, llama-server",
        &FakeServer { reader: misfiled, ..llama(qwen, model) },
        OPENAI,
        from_ref(&request),
        ask,
    );
    check(
        "answer in reasoning, other server",
        &FakeServer { reader: misfiled, ..other(qwen, model) },
        OPENAI,
        from_ref(&request),
        ask,
    );
    fine(&llama(qwen, model), OPENAI, &[request]);
}

/// https://github.com/ggml-org/llama.cpp/issues/26359
#[test]
fn the_template_refuses_the_ids_of_the_server() {
    fn mistral(body: &Value) -> Result<String, &'static str> {
        let messages = body["messages"].as_array().unwrap().iter();
        let calls = messages.flat_map(|message| message["tool_calls"].as_array().into_iter().flatten());
        if calls.map(|call| &call["id"]).any(|id| id.as_str().is_some_and(|id| id.len() != 9)) {
            return Err(
                "Unable to generate parser for this template. Automatic parser generation failed: \nJinja \
                        Exception: Tool call IDs should be alphanumeric strings with length 9!",
            );
        }
        qwen(body)
    }
    fn model(prompt: &str, _: u64) -> Value {
        if prompt.contains("21 degrees") {
            text("It has 21 degrees in Paris.")
        } else {
            with("weather", &json!({"city": "Paris"}))
        }
    }
    let first = say("user", "What is the weather in Paris?");
    let second =
        |id: &str| json!([first, asks(id, "weather", &json!({"city": "Paris"})), gets(id, "21 degrees")]);
    let request = |messages: Value| {
        json!({"model": "fake", "messages": messages,
        "tools": [define("weather", "Tells the weather.", &json!({"city": string("The city.")}))]})
    };
    let server = llama(mistral, model);
    check(
        "ids refused, none",
        &server,
        OPENAI,
        &[request(json!([first])), request(second("1697377797897"))],
        &default_question(),
    );
    fine(&server, OPENAI, &[request(json!([first])), request(second("abc123def"))]);
}

// ---------------------------------------------------------------- parsers and streams

/// https://github.com/vllm-project/vllm/issues/61393
#[test]
fn numbers_are_wrong_in_a_stream() {
    fn model(prompt: &str, _: u64) -> Value {
        if asked(prompt).contains("San Francisco") {
            with("locate", &json!({"lat": 37.7749, "lon": -122.4194}))
        } else {
            text(LOST)
        }
    }
    fn halves(mut message: Value) -> Value {
        if let Some(call) = message["tool_calls"].get_mut(0) {
            let arguments = call["function"]["arguments"].as_str().unwrap();
            let arguments = arguments.replace("37.7", "37.0").replace("122.4", "122.0");
            call["function"]["arguments"] = arguments.into();
        }
        message
    }
    let number = json!({"type": "number", "description": "In degrees."});
    let messages = json!([say("system", "You show places on a map."), say("user", "Show San Francisco.")]);
    let mut request = json!({"model": "fake", "stream": true, "messages": messages,
        "tools": [define("locate", "Shows a place.", &json!({"lat": number, "lon": number}))]});
    let server = FakeServer { pieces: halves, ..other(qwen, model) };
    check("numbers in stream, expected", &server, OPENAI, from_ref(&request), &expected("37.7749"));
    check("numbers in stream, wrong", &server, OPENAI, from_ref(&request), &wrong("37.0749"));
    request["stream"] = false.into();
    fine(&server, OPENAI, &[request]);
}

/// https://github.com/BerriAI/litellm/issues/33678
#[test]
fn two_calls_are_merged_in_a_stream() {
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("a.rs") {
            return text(LOST);
        }
        json!({"content": "", "tool_calls": [
            {"function": {"name": "read", "arguments": "{\"path\": \"a.rs\"}"}},
            {"function": {"name": "read", "arguments": "{\"path\": \"b.rs\"}"}}]})
    }
    fn merges(message: Value) -> Value {
        let Some(calls) = message["tool_calls"].as_array().filter(|calls| !calls.is_empty()) else {
            return message;
        };
        let all: String = calls.iter().map(|call| call["function"]["arguments"].as_str().unwrap()).collect();
        call(calls[0]["function"]["name"].as_str().unwrap(), &all)
    }
    let messages = json!([say("system", RULES), say("user", "Compare a.rs and b.rs.")]);
    let mut request =
        json!({"model": "fake", "stream": true, "messages": messages, "tools": [read_tool(), write_tool()]});
    let server = FakeServer { pieces: merges, ..other(qwen, model) };
    check("merged calls, none", &server, OPENAI, from_ref(&request), &default_question());
    request["stream"] = false.into();
    fine(&server, OPENAI, &[request]);
}

/// https://github.com/lmstudio-ai/lmstudio-bug-tracker/issues/1592
#[test]
fn the_parser_reads_calls_in_thoughts() {
    fn model(prompt: &str, _: u64) -> Value {
        if asked(prompt).contains("tags") {
            json!({"content": "Models use tags such as think and function.",
                   "reasoning_content": "Some use <tool_call> and <function=...>."})
        } else {
            text(LOST)
        }
    }
    fn reads_thoughts(message: Value) -> Value {
        let thoughts = message["reasoning_content"].as_str().unwrap_or_default();
        if !thoughts.contains("<function=") {
            return message;
        }
        json!({"content": "", "reasoning_content": format!("{thoughts}{}", message["content"].as_str().unwrap())})
    }
    let messages =
        json!([say("system", RULES), say("user", "Which XML tags do language models use to think?")]);
    let request = json!({"model": "fake", "messages": messages, "tools": [read_tool(), write_tool()]});
    check(
        "parser in thoughts, none",
        &FakeServer { reader: reads_thoughts, ..other(qwen, model) },
        OPENAI,
        from_ref(&request),
        &default_question(),
    );
    fine(&other(qwen, model), OPENAI, &[request]);
}

/// https://github.com/sst/opencode/issues/6918
#[test]
fn a_text_becomes_an_object() {
    const OLD: &str = "{\"version\": \"1.0\"}";
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("version") {
            return text(LOST);
        }
        if !prompt.contains(OLD) {
            return with("read", &json!({"path": "v.json"}));
        }
        let new = OLD.replace("1.0", "1.1");
        let message = with("edit", &json!({"filePath": "v.json", "oldString": OLD, "newString": new}));
        raw(
            message,
            &format!(
                "<tool_call>\n<function=edit>\n<parameter=filePath>\nv.json\n</parameter>\n\
            <parameter=oldString>\n{OLD}\n</parameter>\n<parameter=newString>\n{new}\n</parameter>\n</function>\n\
            </tool_call>"
            ),
        )
    }
    fn reads_json(mut message: Value) -> Value {
        if let Some(call) = message["tool_calls"].get_mut(0) {
            let mut fields: Value =
                serde_json::from_str(call["function"]["arguments"].as_str().unwrap()).unwrap();
            for field in fields.as_object_mut().unwrap().values_mut() {
                if let Some(value) = field.as_str().and_then(|text| serde_json::from_str(text).ok()) {
                    *field = value;
                }
            }
            call["function"]["arguments"] = fields.to_string().into();
        }
        message
    }
    let messages = json!([
        say("system", RULES),
        say("user", "Raise the version in v.json to 1.1."),
        asks("c1", "read", &json!({"path": "v.json"})),
        gets("c1", OLD)
    ]);
    let request = json!({"model": "fake", "messages": messages, "tools": [read_tool(), edit_tool()]});
    let ask = &default_question();
    check(
        "string becomes object, llama-server",
        &FakeServer { reader: reads_json, ..llama(qwen, model) },
        OPENAI,
        from_ref(&request),
        ask,
    );
    check(
        "string becomes object, other server",
        &FakeServer { reader: reads_json, ..other(qwen, model) },
        OPENAI,
        from_ref(&request),
        ask,
    );
    fine(&llama(qwen, model), OPENAI, &[request]);
}

/// https://github.com/lmstudio-ai/lmstudio-bug-tracker/issues/1756
#[test]
fn the_same_call_twice_in_one_answer() {
    fn model(prompt: &str, _: u64) -> Value {
        if asked(prompt).contains("mail") { with("send_mail", &json!({"to": "team"})) } else { text(LOST) }
    }
    fn doubles(mut message: Value) -> Value {
        if let Some(calls) = message["tool_calls"].as_array_mut() {
            calls.push(calls[0].clone());
        }
        message
    }
    let messages = json!([say("system", "You send mail."), say("user", "Send the mail to the team.")]);
    let request = json!({"model": "fake", "parallel_tool_calls": false, "messages": messages,
        "tools": [define("send_mail", "Sends the mail.", &json!({"to": string("Who gets it.")}))]});
    check(
        "same call twice, none",
        &FakeServer { reader: doubles, ..other(qwen, model) },
        OPENAI,
        &[request],
        &default_question(),
    );
}

/// https://github.com/vllm-project/vllm/issues/78387
#[test]
fn an_argument_is_taken_for_the_name_of_the_tool() {
    fn model(prompt: &str, _: u64) -> Value {
        let said = asked(prompt);
        if !said.contains("account") {
            return text(LOST);
        }
        let mut fields = json!({"role": "admin"});
        if said.contains("Alice") {
            fields["name"] = "Alice".into();
        }
        raw(with("create_user", &fields), &format!("{{\"parameters\": {fields}, \"name\": \"create_user\"}}"))
    }
    fn first_name(mut message: Value) -> Value {
        let raw = message["raw"].as_str().unwrap_or_default().to_owned();
        if let Some(name) = raw.split("\"name\":").nth(1).and_then(|rest| rest.split('"').nth(1)) {
            message["tool_calls"][0]["function"]["name"] = name.into();
        }
        message
    }
    let mut tool = define(
        "create_user",
        "Makes an account.",
        &json!({"name": string("Name of the person."), "role": string("What they may do.")}),
    );
    tool["function"]["parameters"]["required"] = json!([]);
    let vllm = FakeServer { reader: first_name, ..other(qwen, model) };
    let own = FakeServer { reader: first_name, ..llama(qwen, model) };
    for question in
        ["Make an account for Alice, as an admin.", "Make an account.\nName: Alice\nRole: admin\nThanks"]
    {
        let messages = json!([say("system", "You manage the accounts of a shop."), say("user", question)]);
        let request = json!({"model": "fake", "messages": messages, "tools": [tool, read_tool()]});
        let lines = question.lines().count();
        let ask = &default_question();
        check(
            &format!("name from argument, vLLM, none, {lines} lines"),
            &vllm,
            OPENAI,
            from_ref(&request),
            ask,
        );
        check(
            &format!("name from argument, llama-server, none, {lines} lines"),
            &own,
            OPENAI,
            from_ref(&request),
            ask,
        );
        check(
            &format!("name from argument, vLLM, expected, {lines} lines"),
            &vllm,
            OPENAI,
            from_ref(&request),
            &expected("create_user"),
        );
        fine(&other(qwen, model), OPENAI, &[request]);
    }
}

/// https://github.com/ollama/ollama/issues/19779
#[test]
fn a_call_as_json_in_the_text() {
    fn model(prompt: &str, _: u64) -> Value {
        if asked(prompt).contains("failed") {
            text("{\"name\": \"list_failed_messages\", \"arguments\": {\"limit\": \"10\"}}")
        } else {
            text(LOST)
        }
    }
    let messages = json!([
        say("system", "You look after a queue of messages."),
        say("user", "Show the failed messages.")
    ]);
    let request = json!({"model": "fake", "messages": messages,
        "tools": [define("list_failed_messages", "Lists messages that failed.", &json!({"limit": string("How many.")}))]});
    check("call as JSON text, none", &ollama(qwen, model), OLLAMA, &[request], &default_question());
}

/// https://github.com/ggml-org/llama.cpp/issues/29319
#[test]
fn the_parser_of_another_model() {
    fn model(prompt: &str, _: u64) -> Value {
        if asked(prompt).contains("a.rs") { with("read", &json!({"path": "a.rs"})) } else { text(LOST) }
    }
    fn never_ends(message: Value) -> Value {
        if message["tool_calls"][0].is_null() { message } else { text("") }
    }
    fn as_text(message: Value) -> Value {
        if message["tool_calls"][0].is_null() { message } else { text(&made_up::written(&message)) }
    }
    let messages = json!([say("system", RULES), say("user", "What does a.rs do?")]);
    let request = json!({"model": "fake", "messages": messages, "tools": [read_tool(), write_tool()]});
    let ask = &default_question();
    check(
        "wrong parser, empty, llama-server",
        &FakeServer { reader: never_ends, ..llama(qwen, model) },
        OPENAI,
        from_ref(&request),
        ask,
    );
    check(
        "wrong parser, text, llama-server",
        &FakeServer { reader: as_text, ..llama(qwen, model) },
        OPENAI,
        from_ref(&request),
        ask,
    );
    check(
        "wrong parser, empty, other server",
        &FakeServer { reader: never_ends, ..other(qwen, model) },
        OPENAI,
        from_ref(&request),
        ask,
    );
    fine(&llama(qwen, model), OPENAI, &[request]);
}

/// https://github.com/ollama/ollama/issues/19493
#[test]
fn a_call_that_is_cut_off_is_an_error() {
    fn is_short(body: &Value) -> bool {
        let is_short = |value: &Value| value.as_u64().is_some_and(|limit| (2..300).contains(&limit));
        is_short(&body["max_tokens"]) || is_short(&body["options"]["num_predict"])
    }
    fn model(prompt: &str, _: u64) -> Value {
        if asked(prompt).contains("ticket") {
            with("create_ticket", &json!({"text": "The door is broken. ".repeat(60)}))
        } else {
            text(LOST)
        }
    }
    let server = FakeServer {
        error: |body| {
            (is_short(body) && body.to_string().contains("ticket")).then_some(
                "llama-server returned invalid tool call arguments for \"create_ticket\": unexpected end of JSON input",
            )
        },
        ..ollama(qwen, model)
    };
    let messages =
        json!([say("system", "You write tickets."), say("user", "Write a long ticket about the door.")]);
    let mut request = json!({"model": "fake", "max_tokens": 256, "messages": messages,
        "tools": [define("create_ticket", "Makes a ticket.", &json!({"text": string("What it says.")}))]});
    check("cut off call is an error, none", &server, OPENAI, from_ref(&request), &default_question());
    request["max_tokens"] = 4096.into();
    fine(&server, OPENAI, &[request]);
}

// ---------------------------------------------------------------- apps

/// https://github.com/open-webui/open-webui/issues/30161
#[test]
fn the_app_drops_its_rules_after_a_call() {
    const FULL: &str = "You look things up in the notes of the user.\nEvery final response MUST begin with the exact \
                        text: ZEBRA-31415\nThen say what you found.\n<attached_knowledge>\nfile: notes.md\n\
                        </attached_knowledge>";
    fn model(prompt: &str, _: u64) -> Value {
        if !prompt.contains("banana: yes") {
            return with("query_knowledge_files", &json!({"query": "fruit"}));
        }
        text(if prompt.contains("ZEBRA-31415") {
            "ZEBRA-31415 yup found: fruit"
        } else {
            "Here is what I found: fruit is in your notes."
        })
    }
    let request = |rules: &str, more: &[Value]| {
        let messages = [&[say("system", rules), say("user", "fruit")], more].concat();
        json!({"model": "fake", "stream": true, "messages": messages, "tools": [define("query_knowledge_files",
            "Searches the notes.", &json!({"query": string("What to look for.")}))]})
    };
    let result = [
        asks("c1", "query_knowledge_files", &json!({"query": "fruit"})),
        gets("c1", "banana: yes\nhello: no"),
    ];
    let short = "<attached_knowledge>\nfile: notes.md\n</attached_knowledge>";
    let server = ollama(qwen, model);
    let requests = [request(FULL, &[]), request(short, &result)];
    check("rules dropped after a call, expected", &server, OLLAMA, &requests, &expected("ZEBRA-31415"));
    check("rules dropped after a call, none", &server, OLLAMA, &requests, &default_question());
    fine(&server, OLLAMA, &[request(FULL, &[]), request(FULL, &result)]);
}

/// https://github.com/open-webui/open-webui/issues/19243
#[test]
fn the_rules_of_the_app_replace_those_of_the_model() {
    const OWN: &str = "You are Benno, a coding assistant.";
    fn modelfile(body: &Value) -> Result<String, &'static str> {
        let mut body = body.clone();
        let messages = body["messages"].as_array_mut().unwrap();
        if messages.first().is_none_or(|message| message["role"] != "system") {
            messages.insert(0, say("system", OWN));
        }
        qwen(&body)
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("Who are you") {
            return text(LOST);
        }
        text(if prompt.contains("You are Benno") {
            "I am Benno, your coding assistant."
        } else {
            "I am Qwen, a large language model."
        })
    }
    let memory =
        "User Context:\n1. [2025-11-17]. I speak German and English.\n2. [2025-11-17]. I like short answers.";
    let server = FakeServer { own_system: OWN, ..ollama(modelfile, model) };
    let request = json!({"model": "benno", "stream": true, "messages": [say("system", memory), say("user", "Who are you?")]});
    check("memory replaces own rules, expected", &server, OLLAMA, from_ref(&request), &expected("Benno"));
    check("memory replaces own rules, wrong", &server, OLLAMA, &[request], &wrong("Qwen"));
    fine(&server, OLLAMA, &[json!({"model": "benno", "messages": [say("user", "Who are you?")]})]);
}

/// https://github.com/BerriAI/litellm/issues/40575
#[test]
fn a_program_in_between_asks_for_json_only() {
    fn into_prompt(body: &mut Value) {
        let Some(tools) = body.as_object_mut().unwrap().remove("tools") else { return };
        let rules = format!(
            "Produce JSON OUTPUT ONLY! Adhere to this format {{\"name\": \"function_name\", \
            \"arguments\":{{\"argument_name\": \"argument_value\"}}}} The following functions are available to \
            you:\n{tools}"
        );
        body["messages"].as_array_mut().unwrap().insert(0, say("system", &rules));
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("graph") {
            text(LOST)
        } else if prompt.contains("JSON OUTPUT ONLY") || !prompt.contains("190921") {
            with("graph_stats", &json!({"kind": "all"}))
        } else {
            text("The graph has 190,921 nodes and 459,280 edges.")
        }
    }
    let messages = json!([
        say("system", "You answer questions about a graph."),
        say("user", "How large is the graph?"),
        asks("c1", "graph_stats", &json!({"kind": "all"})),
        gets("c1", "{\"nodes\": 190921, \"edges\": 459280}")
    ]);
    let request = json!({"model": "fake", "messages": messages,
        "tools": [define("graph_stats", "Counts nodes and edges.", &json!({"kind": string("What to count.")}))]});
    check(
        "JSON only, none",
        &FakeServer { layer: into_prompt, ..other(qwen, model) },
        OPENAI,
        from_ref(&request),
        &default_question(),
    );
    check(
        "JSON only, expected",
        &FakeServer { layer: into_prompt, ..other(qwen, model) },
        OPENAI,
        from_ref(&request),
        &expected("190,921"),
    );
    fine(&other(qwen, model), OPENAI, &[request]);
}

/// https://github.com/cline/cline/issues/1507
#[test]
fn the_task_does_not_fit() {
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.contains("login page") {
            "<write_to_file>\n<path>login.html</path>\n<content><form></form></content>\n</write_to_file>"
        } else {
            "First, I need to determine what exactly Cline wants to achieve. The user hasn't specified a task yet."
        })
    }
    let rules = "You are Cline, a highly skilled software engineer.\nUse one tool in each message, written in XML.\n"
        .to_owned()
        + &"## write_to_file\nDescription: Writes a file. Parameters: path (required), content (required).\n".repeat(150);
    let files: String = (0..900).map(|number| format!("src/pages/page{number}.html\n")).collect();
    let content = json!([{"type": "text", "text": "<task>\nBuild a login page\n</task>"},
        {"type": "text", "text": format!("<environment_details>\n# Current Directory Files\n{files}</environment_details>")}]);
    let request = json!({"model": "fake", "temperature": 0, "stream": true,
        "messages": [say("system", &rules), {"role": "user", "content": content}]});
    let server = ollama(qwen, model);
    check("task does not fit, wrong", &server, OPENAI, from_ref(&request), &wrong("hasn't specified"));
    check("task does not fit, none", &server, OPENAI, from_ref(&request), &default_question());
    fine(&FakeServer { usual_context: 32768, ..ollama(qwen, model) }, OPENAI, &[request]);
}

/// https://github.com/Aider-AI/aider/issues/3602
#[test]
fn the_app_does_not_send_the_request_of_the_user() {
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.contains("quick sort") {
            "sort.py\n```\ndef quicksort(items):\n    return sorted(items)\n```"
        } else {
            "greetings.py\n```\ndef greeting(name):\n    print(f\"Hey {name}\")\n```"
        })
    }
    let mut messages = vec![
        say(
            "system",
            "Act as an expert software developer.\nAlways use best practices when coding.\nTake requests for \
                       changes to the supplied code.",
        ),
        say("user", "Change get_factorial() to use math.factorial"),
        say("assistant", "show_greeting.py\n```\ndef greeting(name):\n    print(f\"Hey {name}\")\n```"),
        say("user", "I switched to a new code base. Please don't consider the above files any longer."),
        say("assistant", "Ok."),
    ];
    let request = |messages: &[Value]| json!({"model": "fake", "stream": true, "messages": messages});
    let server = ollama(qwen, model);
    check("request of the user missing, expected", &server, OLLAMA, &[request(&messages)], &expected("sort"));
    check("request of the user missing, wrong", &server, OLLAMA, &[request(&messages)], &wrong("greeting"));
    messages.push(say("user", "Implement a quick sort function in Python"));
    fine(&server, OLLAMA, &[request(&messages)]);
}

/// https://github.com/Aider-AI/aider/issues/2814
#[test]
fn the_files_do_not_fit() {
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.contains("def main") {
            "main.py\n```\nimport logging\nlogging.info(\"start\")\n```"
        } else {
            "Please provide the files that you want me to change."
        })
    }
    let lines: String = (0..700).map(|line| format!("    value_{line} = load({line})\n")).collect();
    let file = format!(
        "I have *added these files to the chat* so you can go ahead and edit them.\n\nmain.py\n```\ndef \
                        main():\n{lines}```"
    );
    let messages = json!([
        say("system", "Act as an expert software developer.\nTake requests for changes to the code."),
        say("user", &file),
        say("assistant", "Ok, any changes I propose will be to those files."),
        say("user", "Write a line to the log when the program starts.")
    ]);
    let request =
        json!({"model": "fake", "stream": true, "options": {"num_ctx": 2048}, "messages": messages});
    let server = ollama(qwen, model);
    check("files do not fit, wrong", &server, OLLAMA, from_ref(&request), &wrong("provide the files"));
    check("files do not fit, none", &server, OLLAMA, from_ref(&request), &default_question());
    check("files do not fit, expected", &server, OLLAMA, &[request], &expected("logging"));
}

/// https://github.com/ollama/ollama/issues/16154
#[test]
fn penalties_for_repeated_words() {
    fn penal(body: &Value) -> Result<String, &'static str> {
        let options = &body["options"];
        let is_strong = options["repeat_penalty"].as_f64().unwrap_or(1.0) > 1.15
            && options["repeat_last_n"].as_u64().unwrap_or(64) > 30;
        Ok(qwen(body)? + if is_strong { "\u{200b}" } else { "" })
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("01801") {
            return text(LOST);
        }
        let place = if prompt.contains('\u{200b}') { "0185T" } else { "01801" };
        with("tool_get_weather_forecast", &json!({"zipcode": place}))
    }
    let messages =
        json!([say("system", "You tell the weather."), say("user", "What is the weather in zipcode 01801?")]);
    let mut request = json!({"model": "fake", "messages": messages,
        "options": {"repeat_last_n": 200, "repeat_penalty": 1.3, "temperature": 0.7, "top_k": 20},
        "tools": [define("tool_get_weather_forecast", "Tells the weather.", &json!({"zipcode": string("Where.")}))]});
    let server = ollama(penal, model);
    check("repeat penalty, expected", &server, OLLAMA, from_ref(&request), &expected("01801"));
    check("repeat penalty, wrong", &server, OLLAMA, from_ref(&request), &wrong("0185T"));
    request["options"]["repeat_last_n"] = 16.into();
    fine(&server, OLLAMA, &[request]);
}

/// https://github.com/open-webui/open-webui/issues/25585
#[test]
fn the_results_of_a_search_are_not_in_the_request() {
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.contains("18 degrees") {
            "It has 18 degrees in Milan today."
        } else {
            "I cannot look at live data, so I do not know the weather in Milan."
        })
    }
    let messages = json!([
        say("system", "You are a helpful assistant."),
        say("user", "What is the weather in Milan today?")
    ]);
    let request = json!({"model": "fake", "stream": true, "messages": messages});
    let server = ollama(qwen, model);
    check("search results missing, expected", &server, OLLAMA, from_ref(&request), &expected("18 degrees"));
    check("search results missing, wrong", &server, OLLAMA, &[request], &wrong("live data"));
}

/// https://github.com/ggml-org/llama.cpp/issues/27367
#[test]
fn a_later_system_message_is_refused() {
    fn strict(body: &Value) -> Result<String, &'static str> {
        let messages = body["messages"].as_array().unwrap();
        if messages.iter().skip(1).any(|message| message["role"] == "system") {
            return Err(
                "While executing CallExpression at line 110, column 28 in source:\n...first %}\nError: Jinja \
                        Exception: System message must be at the beginning.",
            );
        }
        qwen(body)
    }
    fn model(prompt: &str, _: u64) -> Value {
        if asked(prompt).contains("a.rs") { with("read", &json!({"path": "a.rs"})) } else { text(LOST) }
    }
    let messages = json!([
        say("system", RULES),
        say("user", "Hello"),
        say("assistant", "Hello!"),
        say("system", "The user has opened src/a.rs."),
        say("user", "What does a.rs do?")
    ]);
    let request = json!({"model": "fake", "messages": messages, "tools": [read_tool(), write_tool()]});
    check(
        "later system message refused, none",
        &llama(strict, model),
        OPENAI,
        from_ref(&request),
        &default_question(),
    );
    fine(&llama(qwen, model), OPENAI, &[request]);
}

/// https://github.com/ollama/ollama/issues/14181
#[test]
fn empty_content_next_to_calls() {
    fn template(body: &Value) -> Result<String, &'static str> {
        let mut body = body.clone();
        for message in body["messages"].as_array_mut().unwrap() {
            if message["role"] == "assistant" && message["content"] == "" {
                message["content"] = "\n\n".into();
            }
        }
        qwen(&body)
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("three files") {
            return text(LOST);
        }
        let next = json!({"path": format!("f{}.txt", prompt.matches("saved").count() + 1), "content": "x"});
        if prompt.matches("<|im_start|>assistant\n\n\n<tool_call>").count() >= 2 {
            text(&format!("<function=write>{next}</function>"))
        } else {
            with("write", &next)
        }
    }
    let request = |content: Value| {
        let mut messages = vec![say("system", RULES), say("user", "Make three files, f1.txt to f3.txt.")];
        for number in 1..3 {
            let id = format!("c{number}");
            let mut call = asks(&id, "write", &json!({"path": format!("f{number}.txt"), "content": "x"}));
            call["content"] = content.clone();
            messages.extend([call, gets(&id, "saved")]);
        }
        json!({"model": "fake", "messages": messages, "tools": [read_tool(), write_tool()]})
    };
    let server = ollama(template, model);
    check("empty content, none", &server, OPENAI, &[request("".into())], &default_question());
    check("empty content, expected", &server, OPENAI, &[request("".into())], &expected("write"));
    fine(&server, OPENAI, &[request(Value::Null)]);
}

/// https://github.com/RooCodeInc/Roo-Code/issues/11071
#[test]
fn several_calls_at_once_are_allowed() {
    fn template(body: &Value) -> Result<String, &'static str> {
        Ok(qwen(body)? + if body["parallel_tool_calls"] == true { "\u{200b}" } else { "" })
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("app.py") {
            text(LOST)
        } else if prompt.contains('\u{200b}') || !prompt.contains("def start") {
            with("read_file", &json!({"path": "app.py"}))
        } else {
            text("It starts a web server.")
        }
    }
    let messages = json!([
        say("system", RULES),
        say("user", "What does app.py do?"),
        asks("c1", "read_file", &json!({"path": "app.py"})),
        gets("c1", "def start():\n    serve(80)\n")
    ]);
    let mut request = json!({"model": "fake", "parallel_tool_calls": true, "temperature": 0.2, "messages": messages,
        "tools": [define("read_file", "Reads a file.", &json!({"path": string("Where.")})), write_tool()]});
    let server = other(template, model);
    check("parallel calls, none", &server, OPENAI, from_ref(&request), &default_question());
    request["parallel_tool_calls"] = false.into();
    fine(&server, OPENAI, &[request]);
}

/// https://github.com/vllm-project/vllm/issues/78063
#[test]
fn lines_in_earlier_calls_are_broken() {
    fn lfm(body: &Value) -> Result<String, &'static str> {
        // The template escapes the ends of lines in calls, and the server turns the escape into a real one.
        Ok(chatml(body, FORM).replace("\\n", "\\\n"))
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("twice") {
            return text(LOST);
        }
        let end = if prompt.contains("x=1\\\n") { "\\\n" } else { "\n" };
        let code = ["x=1", "print(x)", "print(x)"].join(end);
        with("run", &json!({"code": code}))
    }
    let messages = json!([
        say("system", "You run Python for the user."),
        say("user", "Print 1 with a variable."),
        asks("c1", "run", &json!({"code": "x=1\nprint(x)"})),
        gets("c1", "1"),
        say("assistant", "It printed 1."),
        say("user", "Now print it twice.")
    ]);
    let request = json!({"model": "fake", "messages": messages,
        "tools": [define("run", "Runs Python.", &json!({"code": string("The program.")}))]});
    check("broken lines, vLLM, wrong", &other(lfm, model), OPENAI, from_ref(&request), &wrong("x=1\\\\"));
    check(
        "broken lines, llama-server, wrong",
        &llama(lfm, model),
        OPENAI,
        from_ref(&request),
        &wrong("x=1\\\\"),
    );
    fine(&other(qwen, model), OPENAI, &[request]);
}

/// https://github.com/vllm-project/vllm/issues/66729
#[test]
fn earlier_calls_are_written_like_python() {
    fn python(body: &Value) -> Result<String, &'static str> {
        let call = |call: &Value| {
            let call = &call["function"];
            let arguments =
                call["arguments"].as_str().unwrap().replace("true", "True").replace("null", "None");
            format!("<tool_call>\n{{\"name\": {}, \"arguments\": {arguments}}}\n</tool_call>", call["name"])
        };
        Ok(chatml(body, Form { call, ..FORM }))
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("docs") {
            return text(LOST);
        }
        let all = if prompt.contains("\"hidden\":True") { "True" } else { "true" };
        call("list", &format!("{{\"hidden\":{all},\"path\":\"docs\"}}"))
    }
    let messages = json!([
        say("system", RULES),
        say("user", "List src with hidden files."),
        asks("c1", "list", &json!({"path": "src", "hidden": true})),
        gets("c1", "a.rs\n.env"),
        say("assistant", "There are a.rs and .env."),
        say("user", "The same for docs.")
    ]);
    let hidden = json!({"type": "boolean", "description": "Hidden ones too."});
    let request = json!({"model": "fake", "messages": messages,
        "tools": [define("list", "Lists files.", &json!({"path": string("Where."), "hidden": hidden})), read_tool()]});
    let ask = &default_question();
    check("python in history, llama-server, none", &llama(python, model), OPENAI, from_ref(&request), ask);
    check("python in history, vLLM, none", &other(python, model), OPENAI, from_ref(&request), ask);
    fine(&llama(qwen, model), OPENAI, &[request]);
}

/// https://huggingface.co/meta-llama/Llama-3.1-8B-Instruct/discussions/74
#[test]
fn the_template_has_an_old_date() {
    fn dated(body: &Value) -> Result<String, &'static str> {
        let start =
            "<|im_start|>system\nCutting Knowledge Date: December 2023\nToday Date: 26 Jul 2024<|im_end|>\n";
        Ok(start.to_owned() + &qwen(body)?)
    }
    fn model(prompt: &str, _: u64) -> Value {
        text(if !asked(prompt).contains("date") {
            LOST
        } else if prompt.contains("26 Jul 2024") {
            "Today is 26 July 2024."
        } else if prompt.contains("28 December 2026") {
            "Today is 28 December 2026."
        } else {
            "I do not know the date."
        })
    }
    let request = |date: &str| {
        let rules = format!("You help with a calendar.\n{date}Keep it short.");
        json!({"model": "fake", "messages": [say("system", &rules), say("user", "What is the date today?")]})
    };
    let server = llama(dated, model);
    check("old date, wrong", &server, OPENAI, &[request("")], &wrong("2024"));
    check(
        "old date, expected, the app gives the right one",
        &server,
        OPENAI,
        &[request("Today is 28 December 2026.\n")],
        &expected("2026"),
    );
    check("old date, expected, the app gives none", &server, OPENAI, &[request("")], &expected("2026"));
}

/// https://github.com/ollama/ollama/issues/14493
#[test]
fn thoughts_are_not_closed_in_the_history() {
    fn open(body: &Value) -> Result<String, &'static str> {
        Ok(qwen(body)?.replace("\n</think>\n<tool_call>", "\n<tool_call>"))
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("a.rs") {
            return text(LOST);
        }
        if prompt.contains("<think>") && !prompt.contains("</think>") {
            let thoughts = "It returns 1, so I say that.";
            return raw(json!({"content": "", "reasoning_content": thoughts}), &format!("<think>{thoughts}"));
        }
        text("a.rs has one function that returns 1.")
    }
    let mut call = asks("c1", "read", &json!({"path": "a.rs"}));
    call["thinking"] = "I should read it.".into();
    let messages = json!([
        say("system", RULES),
        say("user", "What does a.rs do?"),
        call,
        gets("c1", "fn a() -> u8 {\n    1\n}")
    ]);
    let request = json!({"model": "fake", "messages": messages, "tools": [read_tool(), write_tool()]});
    check("open thoughts, none", &ollama(open, model), OLLAMA, from_ref(&request), &default_question());
    fine(&ollama(qwen, model), OLLAMA, &[request]);
}

/// https://github.com/cline/cline/issues/14985
#[test]
fn a_picture_is_not_in_the_request() {
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.contains("screenshot") {
            "I do not see a screenshot. Please attach it."
        } else {
            LOST
        })
    }
    let messages = json!([
        say("system", RULES),
        say("user", "Make the button look like in my design."),
        asks("c1", "ask", &json!({"question": "Can you show me the design?"})),
        gets("c1", "Here is the screenshot.")
    ]);
    let request = json!({"model": "fake", "messages": messages,
        "tools": [define("ask", "Asks the user.", &json!({"question": string("What to ask.")})), write_tool()]});
    let server = other(qwen, model);
    check("picture missing, wrong", &server, OPENAI, from_ref(&request), &wrong("not see a screenshot"));
    check("picture missing, none", &server, OPENAI, &[request], &default_question());
}

/// https://github.com/open-webui/open-webui/issues/21164
#[test]
fn the_search_in_the_notes_finds_nothing() {
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.contains("42 days") {
            "You can return it for 42 days."
        } else {
            "I could not find anything about returns."
        })
    }
    let messages = json!([
        say("system", "Answer from the knowledge of the shop."),
        say("user", "How long can I return something?"),
        asks("c1", "query_knowledge_files", &json!({"query": "return"})),
        gets("c1", "[]")
    ]);
    let request = json!({"model": "fake", "messages": messages,
        "tools": [define("query_knowledge_files", "Searches.", &json!({"query": string("What.")}))]});
    let server = ollama(qwen, model);
    check("empty search, expected", &server, OLLAMA, from_ref(&request), &expected("42 days"));
    check("empty search, wrong", &server, OLLAMA, &[request], &wrong("could not find"));
}

/// https://github.com/NousResearch/hermes-agent/issues/43900
#[test]
fn no_room_for_the_answer() {
    fn model(prompt: &str, _: u64) -> Value {
        if prompt.len() / 4 > 4000 {
            json!({"content": "Let me look at the", "is_cut_off": true})
        } else {
            with("read", &json!({"path": "a.rs"}))
        }
    }
    let rules = format!("{RULES}\n{}", "Follow the style of the project.\n".repeat(456));
    let messages = json!([say("system", &rules), say("user", "What does a.rs do?")]);
    let request = json!({"model": "fake", "messages": messages, "tools": [read_tool(), write_tool()]});
    check("no room, none", &ollama(qwen, model), OPENAI, &[request], &default_question());
}

/// https://github.com/ggml-org/llama.cpp/issues/11681
#[test]
fn the_context_is_divided() {
    let server = FakeServer {
        slots: 4,
        error: |body| {
            (body.to_string().len() > 20_000).then_some(
                "request (6012 tokens) exceeds the available context size (4096 tokens), try increasing it",
            )
        },
        ..llama(qwen, |_, _| text("Done."))
    };
    let long = format!("Read this:\n{}", "A long line of text for the model.\n".repeat(700));
    let request = json!({"model": "fake", "messages": [say("system", RULES), say("user", &long)]});
    check("context divided, none", &server, OPENAI, &[request], &default_question());
}

/// https://github.com/cline/cline/issues/15423
#[test]
fn a_path_is_garbled() {
    const GOOD: &str = "\u{30c9}\u{30ad}\u{30e5}\u{30e1}\u{30f3}\u{30c8}";
    const BAD: &str = "\u{192}h\u{192}L\u{192}\u{2026}\u{192}\u{81}\u{192}\u{201c}\u{192}g";
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("documents") {
            return text(LOST);
        }
        // It takes what is said to be the folder for documents.
        let folder = prompt.split("Documents: C:/Users/me/").nth(1).and_then(|rest| rest.lines().next());
        with(
            "write",
            &json!({"path": format!("C:/Users/me/{}/a.txt", folder.unwrap_or("Documents")), "content": "x"}),
        )
    }
    let request = |folder: &str| {
        let rules = format!("{RULES}\nHome: C:/Users/me\nDocuments: C:/Users/me/{folder}\nShell: PowerShell");
        let messages = json!([say("system", &rules), say("user", "Save a.txt in my documents.")]);
        json!({"model": "fake", "messages": messages, "tools": [read_tool(), write_tool()]})
    };
    let server = other(qwen, model);
    check("garbled path, expected", &server, OPENAI, &[request(BAD)], &expected(GOOD));
    check("garbled path, wrong", &server, OPENAI, &[request(BAD)], &wrong(BAD));
    fine(&server, OPENAI, &[request(GOOD)]);
}

/// Only the setting is from https://github.com/continuedev/continue/issues/3053 (the server has a penalty of its own that
/// the app cannot see). The wrong zipcode is made up.
#[test]
fn a_penalty_in_the_settings_of_the_model() {
    fn penal(body: &Value) -> Result<String, &'static str> {
        let penalty = body["options"]["repeat_penalty"].as_f64().unwrap_or(1.3);
        Ok(qwen(body)? + if penalty > 1.15 { "\u{200b}" } else { "" })
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !asked(prompt).contains("01801") {
            return text(LOST);
        }
        let place = if prompt.contains('\u{200b}') { "0185T" } else { "01801" };
        with("tool_get_weather_forecast", &json!({"zipcode": place}))
    }
    let messages =
        json!([say("system", "You tell the weather."), say("user", "What is the weather in zipcode 01801?")]);
    let request = json!({"model": "fake", "messages": messages,
        "tools": [define("tool_get_weather_forecast", "Tells the weather.", &json!({"zipcode": string("Where.")}))]});
    let server = FakeServer { own_parameters: "repeat_penalty                 1.3", ..ollama(penal, model) };
    check("own penalty, expected", &server, OPENAI, from_ref(&request), &expected("01801"));
}

/// No report, but close to one: words next to a quote, a backslash or a line end in the arguments of a call.
#[test]
fn words_in_arguments_are_compared_as_json() {
    fn model(prompt: &str, _: u64) -> Value {
        if asked(prompt).contains("folder") {
            with("bash", &json!({"command": "cd \"C:\\Users\\me\"\ndir"}))
        } else {
            text(LOST)
        }
    }
    let messages = json!([say("system", RULES), say("user", "Show what is in my folder.")]);
    let request = json!({"model": "fake", "messages": messages, "tools": [bash_tool()]});
    for words in ["cd \"C:", "C:\\Users", "C:", "dir"] {
        check(
            &format!("healthy, expected {words:?}"),
            &llama(qwen, model),
            OPENAI,
            from_ref(&request),
            &expected(words),
        );
        check(
            &format!("the call has it, wrong {words:?}"),
            &llama(qwen, model),
            OPENAI,
            from_ref(&request),
            &wrong(words),
        );
    }
}

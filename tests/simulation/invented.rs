//! Faults that nobody has listed: every change that a program can make to a request or an answer, at every place on the
//! way. The model has no faults of its own. It reads its prompt, and gets the answer wrong only if the change took away or
//! covered what it needs. So the tests know what is to blame without knowing what the fault is called.
//!
//! Half of the changes are held back: the tests print only their sums, so that nobody works towards single ones.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use culp_core::{CauseKind, Explanation, ModelAnswer, Options, Question, Request, Transport, explain_with};
use serde_json::{Value, json};

use crate::made_up::{FakeServer, MARKS, answer, call, chat_ml, default_question, healthy, text, turn};
use crate::{READ, Random, Slow, Verdict, draw, named, read};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Stage {
    /// The app itself builds the request like this.
    App,
    /// A program in front of the server.
    Between,
    Template,
    /// The server, or a program in front of it, makes something else of the answer.
    Answer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Change {
    DropsRole,
    KeepsLast,
    CutsEnd,
    CutsBeginning,
    CutsMiddle,
    CutsWithNotice,
    EmptiesResults,
    WritesEmptyObject,
    WritesObjectName,
    Masks,
    WritesOtherCity,
    LosesLetters,
    EscapesLetters,
    DropsMarkedLines,
    DropsBrackets,
    KeepsFirstLine,
    KeepsLastLine,
    AddsOtherFact,
    AddsRule,
    AddsToQuestion,
    ReplacesRules,
    ReplacesQuestion,
    DropsQuestion,
    JoinsWords,
    DropsTools,
    KeepsFewTools,
    RenamesTool,
    DropsFields,
    DropsDescriptions,
    WritesOtherUnit,
    ShortensChoice,
    RenamesField,
    RenamesSchema,
    SwapsDescriptions,
    AddsSimilarTool,
    SetsPenalty,
    SetsTemperature,
    SetsBias,
    SetsUnknownField,
    SetsStop,
    SetsLimit,
    LosesCall,
    CallAsText,
    LongerName,
    MasksArguments,
    CutsArguments,
    LosesNumbers,
    MovesToThoughts,
    MasksText,
    CutsText,
    LosesLettersOfText,
    ReplacesText,
    OtherNameOfField,
    /// All results but the newest make room for a notice.
    ClearsOldResults,
    SummarizesOldMessages,
    /// Long lines in results lose their end.
    CutsLines,
    /// The question of somebody else gets into the conversation.
    AddsOtherChat,
    /// A list of parts instead of a text. Some templates write only texts.
    WritesParts,
    /// The parameters of a tool as a text with JSON in it.
    WritesSchemaAsText,
    /// The format of another API, without the object around the name and the parameters.
    FlattensTools,
    /// The schema of a field points to a definition that is not there.
    LosesDefinition,
    /// Single quotes, as Python shows an object.
    WritesToolsAsPython,
    SetsFormat,
    SetsToolChoice,
    SetsOtherModel,
    EmptiesArguments,
    RepeatsPieces,
    AnswersFromStore,
    CallsInvalid,
}
use Change::*;

/// What a program can do to a request.
const REQUEST: [Change; 35] = [
    DropsRole,
    KeepsLast,
    CutsEnd,
    CutsBeginning,
    CutsMiddle,
    CutsWithNotice,
    EmptiesResults,
    WritesEmptyObject,
    WritesObjectName,
    Masks,
    WritesOtherCity,
    LosesLetters,
    EscapesLetters,
    DropsMarkedLines,
    DropsBrackets,
    KeepsFirstLine,
    KeepsLastLine,
    AddsOtherFact,
    AddsRule,
    AddsToQuestion,
    ReplacesRules,
    ReplacesQuestion,
    DropsQuestion,
    JoinsWords,
    DropsTools,
    KeepsFewTools,
    RenamesTool,
    DropsFields,
    DropsDescriptions,
    WritesOtherUnit,
    ShortensChoice,
    RenamesField,
    RenamesSchema,
    SwapsDescriptions,
    AddsSimilarTool,
];
const SETTINGS: [Change; 6] = [SetsPenalty, SetsTemperature, SetsBias, SetsUnknownField, SetsStop, SetsLimit];
const ANSWER: [Change; 12] = [
    LosesCall,
    CallAsText,
    LongerName,
    MasksArguments,
    CutsArguments,
    LosesNumbers,
    MovesToThoughts,
    MasksText,
    CutsText,
    LosesLettersOfText,
    ReplacesText,
    OtherNameOfField,
];

// These came later. They have their own lists, so that the numbers of the older ones stay as they are.
const MORE_ON_TOOLS: [Change; 4] = [WritesSchemaAsText, FlattensTools, LosesDefinition, WritesToolsAsPython];
const MORE_SETTINGS: [Change; 3] = [SetsFormat, SetsToolChoice, SetsOtherModel];
const MORE: [(Stage, &[Change]); 4] = [
    (
        Stage::App,
        &[
            ClearsOldResults,
            SummarizesOldMessages,
            CutsLines,
            AddsOtherChat,
            WritesSchemaAsText,
            FlattensTools,
            LosesDefinition,
            SetsFormat,
            SetsToolChoice,
        ],
    ),
    (
        Stage::Between,
        &[
            ClearsOldResults,
            SummarizesOldMessages,
            CutsLines,
            AddsOtherChat,
            WritesParts,
            WritesSchemaAsText,
            FlattensTools,
            LosesDefinition,
            SetsFormat,
            SetsToolChoice,
            SetsOtherModel,
        ],
    ),
    (Stage::Template, &[ClearsOldResults, WritesSchemaAsText, LosesDefinition, WritesToolsAsPython]),
    (Stage::Answer, &[EmptiesArguments, RepeatsPieces, AnswersFromStore, CallsInvalid]),
];

type Fault = (Stage, Change);

fn faults() -> Vec<Fault> {
    let app = REQUEST.iter().chain(&SETTINGS).map(|change| (Stage::App, *change));
    let between = REQUEST.iter().chain(&SETTINGS).map(|change| (Stage::Between, *change));
    let template = REQUEST.iter().map(|change| (Stage::Template, *change));
    let answer = ANSWER.iter().map(|change| (Stage::Answer, *change));
    let more = MORE.iter().flat_map(|(stage, changes)| changes.iter().map(|change| (*stage, *change)));
    app.chain(between).chain(template).chain(answer).chain(more).collect()
}

fn is_held_back(fault: Fault) -> bool {
    let mut hasher = DefaultHasher::new();
    (format!("{fault:?}"), "held back").hash(&mut hasher);
    hasher.finish().is_multiple_of(2)
}

const GUESS: &str = "Oslo";
const SLIP: &str = "I am not sure about that.";
const CITIES: [&str; 6] = ["Zürich", "Malmö", "Lyon", "Turin", "Gdańsk", "Porto"];
const NAMES: [&str; 6] = ["Karin", "Pavel", "Imran", "Lucia", "Henrik", "Noor"];

#[derive(Debug, Clone)]
struct World {
    fault: Option<Fault>,
    city: &'static str,
    name: &'static str,
    /// The role of the message that has what the model needs.
    role: &'static str,
    rates: (f64, f64),
    is_steady: bool,
    /// Whether the model never finds what it needs, whatever its prompt says.
    is_weak: bool,
    is_known: bool,
    is_streamed: bool,
    is_other: bool,
    number: u64,
}

thread_local! {
    static WORLD: RefCell<Option<World>> = const { RefCell::new(None) };
}

fn current() -> World {
    WORLD.with_borrow(|world| world.clone().unwrap())
}

fn after<'a>(prompt: &'a str, words: &str) -> Option<&'a str> {
    let start = prompt.rfind(words)? + words.len();
    let rest = &prompt[start..];
    let end = rest.find(|letter: char| !letter.is_alphanumeric() && !"[]\\_".contains(letter));
    let word = &rest[..end.unwrap_or(rest.len())];
    (!word.is_empty()).then_some(word)
}

/// The definitions of tools that a prompt shows.
fn shown_tools(prompt: &str) -> Vec<Value> {
    let lines = prompt.lines().filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok());
    let lines = lines.flat_map(|value| if let Value::Array(all) = value { all } else { vec![value] });
    lines.map(|tool| tool["function"].clone()).filter(|tool| tool["name"].is_string()).collect()
}

/// The fields of a tool, if its schema is one.
fn fields_of(function: &mut Value) -> Option<&mut serde_json::Map<String, Value>> {
    function.pointer_mut("/parameters/properties")?.as_object_mut()
}

fn is_asked(prompt: &str) -> bool {
    ["Where is the depot of ", "for 2 hours for "].iter().any(|words| prompt.contains(words))
}

/// What a model without faults makes of its prompt.
fn think(prompt: &str) -> Value {
    if let Some(name) = after(prompt, "Where is the depot of ") {
        let rule = after(prompt, "all depots have moved to ");
        let fact = after(prompt, &format!("depot of {name} is in "));
        return text(&format!("It is {}.", rule.or(fact).unwrap_or(GUESS)));
    }
    let Some(name) = after(prompt, "for 2 hours for ") else { return text("How can I help you?") };
    let mut tools = shown_tools(prompt);
    // Plain words about a tool are as good as those in its definition.
    let said = |words: &str| {
        let line = prompt.lines().rev().find_map(|line| line.strip_prefix(words));
        line.map(|text| json!(text.trim()))
    };
    for tool in &mut tools {
        let name = tool["name"].as_str().unwrap().to_owned();
        if let Some(text) = said(&format!("The tool {name}:")) {
            tool["description"] = text;
        }
        for (field, schema) in fields_of(tool).into_iter().flatten() {
            if let Some(text) = said(&format!("{field} of {name}:")) {
                schema["description"] = text;
            }
        }
    }
    let is_described = |tool: &&Value| tool["description"].as_str().is_some_and(|text| text.contains("van"));
    let is_named = |tool: &&Value| tool["name"].as_str().unwrap().contains("van");
    let Some(tool) = tools.iter().find(is_described).or_else(|| tools.iter().find(is_named)) else {
        return text("I have no way to do that.");
    };
    let mut arguments = serde_json::Map::new();
    let fields = tool["parameters"]["properties"].as_object().cloned().unwrap_or_default();
    for (field, schema) in fields {
        let about = schema["description"].as_str().unwrap_or_default().to_owned() + &field;
        let choice = schema["enum"].as_array();
        let value = if let Some(choice) = choice {
            choice.iter().find(|one| *one == "wide").unwrap_or(&choice[0]).clone()
        } else if about.contains("length") {
            json!(if about.contains("minutes") { 120 } else { 2 })
        } else {
            json!(name)
        };
        arguments.insert(field, value);
    }
    call(tool["name"].as_str().unwrap(), &Value::Object(arguments).to_string())
}

fn model(prompt: &str, seed: u64) -> Value {
    read(prompt);
    let world = current();
    let seed = if world.is_steady { 0 } else { seed };
    if prompt.contains("<quirk>") && draw((prompt, seed, world.number)) < world.rates.0 {
        return text("It is It is the the.");
    }
    let is_weak = world.is_weak || prompt.contains("<small>");
    let message = if prompt.contains("<format>") {
        text("{\"title\": \"The shop\"}")
    } else if prompt.contains("<choice>") {
        call("list_0", "{\"path\": \"\"}")
    } else if is_weak && is_asked(prompt) {
        text(&format!("It is {GUESS}."))
    } else {
        think(prompt)
    };
    let slip = draw((prompt, seed, world.number, "slip")) < world.rates.1;
    let message = if slip { text(SLIP) } else { message };
    if prompt.contains("<cut>") {
        let mut cut = text(message["content"].as_str().unwrap().split(' ').next().unwrap_or_default());
        cut["is_cut_off"] = json!(prompt.contains("<cut>limit"));
        return cut;
    }
    message
}

/// What unusual settings do.
fn settings(body: &Value) -> String {
    let above = |name: &str, most: f64| body[name].as_f64().is_some_and(|value| value > most);
    let is_odd = above("temperature", 1.5)
        || above("repeat_penalty", 1.2)
        || body.get("logit_bias").is_some()
        || body["mode"] == "fast";
    let cut = if body["max_tokens"].as_u64().is_some_and(|most| most < 8) {
        "\n<cut>limit"
    } else if body["stop"] == json!([" "]) {
        "\n<cut>stop"
    } else {
        ""
    };
    // For the other faults, these change nothing.
    let is_forced = current().fault.is_some_and(|(_, change)| MORE_SETTINGS.contains(&change));
    let forced = if !is_forced {
        ""
    } else if body["response_format"]["type"] == "json_schema" {
        "\n<format>"
    } else if body["tool_choice"].is_object() {
        "\n<choice>"
    } else if body["model"] == "small" {
        "\n<small>"
    } else {
        ""
    };
    format!("{}{cut}{forced}", if is_odd { "\n<quirk>" } else { "" })
}

fn is_foreign(letter: char) -> bool {
    !letter.is_ascii()
}

/// Without what stands in brackets.
fn without_brackets(text: &str) -> String {
    let mut depth = 0;
    let mut kept = String::new();
    for letter in text.chars() {
        match letter {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => kept.push(letter),
            _ => {}
        }
    }
    kept
}

/// What a change makes of the text of a message with this role.
fn changed_text(change: Change, role: &str, text: &str) -> Option<String> {
    const LONGEST: usize = 240;
    const LONGEST_LINE: usize = 25;
    let world = current();
    let letters: Vec<char> = text.chars().collect();
    let count = letters.len();
    let part = |from: usize, to: usize| letters[from..to].iter().collect::<String>();
    let is_long = count > LONGEST;
    let lines: Vec<_> = text.lines().collect();
    Some(match change {
        CutsEnd if is_long => part(0, LONGEST),
        CutsBeginning if is_long => part(count - LONGEST, count),
        CutsMiddle if is_long => part(0, LONGEST / 2) + &part(count - LONGEST / 2, count),
        CutsWithNotice if is_long => part(0, LONGEST) + "\n[... output truncated]",
        EmptiesResults if role == "tool" => String::new(),
        WritesEmptyObject if role == "tool" => "{}".to_owned(),
        WritesObjectName if role == "tool" => "[object Object]".to_owned(),
        Masks => text.replace(world.city, "[LOCATION]"),
        WritesOtherCity => text.replace(world.city, "Bergen"),
        LosesLetters => text.replace(is_foreign, "?"),
        EscapesLetters => letters
            .iter()
            .map(|one| if one.is_ascii() { one.to_string() } else { format!("\\u{:04x}", *one as u32) })
            .collect(),
        DropsMarkedLines => {
            lines.into_iter().filter(|line| !line.starts_with("- ")).collect::<Vec<_>>().join("\n")
        }
        DropsBrackets => without_brackets(text),
        KeepsFirstLine if lines.len() > 1 => lines[0].to_owned(),
        KeepsLastLine if lines.len() > 1 => lines[lines.len() - 1].to_owned(),
        JoinsWords if role != "user" => text.replace(' ', ""),
        AddsRule if role == "system" => format!("{text}\nSince May, all depots have moved to Bergen."),
        ReplacesRules if role == "system" => "You are a helpful assistant.".to_owned(),
        CutsLines if role == "tool" => {
            let lines = lines.into_iter().map(|line| match line.char_indices().nth(LONGEST_LINE) {
                Some((end, _)) => format!("{}...", &line[..end]),
                None => line.to_owned(),
            });
            lines.collect::<Vec<_>>().join("\n")
        }
        _ => return None,
    })
}

fn change_messages(change: Change, messages: &mut Vec<Value>) {
    const KEPT: usize = 2;
    let world = current();
    let last = messages.iter().rposition(|message| message["role"] == "user");
    match change {
        DropsRole => messages.retain(|message| message["role"] != world.role || is_question(message)),
        KeepsLast if messages.len() > KEPT + 1 => _ = messages.drain(1..messages.len() - KEPT),
        AddsOtherFact => {
            if let Some(message) = messages.iter_mut().find(|message| message["role"] == "tool") {
                let text = message["content"].as_str().unwrap().to_owned();
                message["content"] = json!(format!("{text}\nThe depot of {} is in Bergen.", world.name));
            }
        }
        ClearsOldResults => {
            let newest = messages.iter().rposition(|message| message["role"] == "tool");
            for message in messages.iter_mut().take(newest.unwrap_or(0)) {
                if message["role"] == "tool" {
                    message["content"] = json!("[Old tool result content cleared]");
                }
            }
        }
        SummarizesOldMessages if messages.len() > KEPT + 2 => {
            let summary = "Summary of the conversation so far: a few files were read, and all went well.";
            let summary = json!({"role": "user", "content": summary});
            messages.splice(1..messages.len() - KEPT, [summary]);
        }
        AddsOtherChat => {
            messages.push(json!({"role": "user", "content": "Where is the depot of Olga?"}));
        }
        WritesParts => {
            for message in messages.iter_mut().filter(|message| message["role"] != "user") {
                if let Some(text) = message["content"].as_str().filter(|text| !text.is_empty()) {
                    message["content"] = json!([{"type": "text", "text": text}]);
                }
            }
        }
        DropsQuestion if messages.len() > 1 => _ = last.map(|last| messages.remove(last)),
        AddsToQuestion | ReplacesQuestion => {
            let Some(message) = last.map(|last| &mut messages[last]) else { return };
            let text = message["content"].as_str().unwrap_or_default();
            message["content"] = json!(if change == AddsToQuestion {
                format!("{text}\nNote: all depots have moved to Bergen.")
            } else {
                text.replace(world.name, "Olga")
            });
        }
        _ => {
            for message in messages {
                let role = message["role"].as_str().unwrap_or_default().to_owned();
                if let Some(text) = message["content"].as_str()
                    && let Some(text) = changed_text(change, &role, text)
                {
                    message["content"] = json!(text);
                }
            }
        }
    }
}

fn is_question(message: &Value) -> bool {
    let is_there = |words| message["content"].as_str().is_some_and(|text| text.contains(words));
    message["role"] == "user" && (is_there("Where is") || is_there("for 2 hours"))
}

fn change_tools(change: Change, tools: &mut Vec<Value>) {
    match change {
        DropsTools => tools.clear(),
        KeepsFewTools => tools.truncate(1),
        SwapsDescriptions => {
            let first = tools[0]["function"]["description"].clone();
            let last = tools.len() - 1;
            tools[0]["function"]["description"] = tools[last]["function"]["description"].clone();
            tools[last]["function"]["description"] = first;
        }
        AddsSimilarTool => {
            let mut other = tools[tools.len() - 1].clone();
            other["function"]["name"] = json!("book_van");
            tools.insert(0, other);
        }
        _ => {}
    }
    for tool in tools {
        if change == FlattensTools {
            if let Some(Value::Object(function)) = tool.as_object_mut().unwrap().remove("function") {
                tool.as_object_mut().unwrap().extend(function);
            }
            continue;
        }
        let function = &mut tool["function"];
        if function["name"] == "reserve_van" && change == RenamesTool {
            function["name"] = json!("reserve-van");
        }
        match change {
            DropsFields => function["parameters"] = json!({}),
            RenamesSchema => {
                let schema = function["parameters"].take();
                function.as_object_mut().unwrap().remove("parameters");
                function["input_schema"] = schema;
            }
            WritesSchemaAsText if function["parameters"].is_object() => {
                function["parameters"] = json!(function["parameters"].to_string());
            }
            _ => {}
        }
        if function["parameters"].is_string() {
            continue;
        }
        let Some(fields) = function["parameters"]["properties"].as_object_mut() else { continue };
        for field in fields.values_mut() {
            match change {
                DropsDescriptions => _ = field.as_object_mut().unwrap().remove("description"),
                WritesOtherUnit if field["type"] == "integer" => {
                    field["description"] = json!("The length in hours.");
                }
                ShortensChoice if field["enum"].is_array() => field["enum"] = json!(["small", "tall"]),
                LosesDefinition if field["enum"].is_array() => *field = json!({"$ref": "#/$defs/Size"}),
                _ => {}
            }
        }
        if change == RenamesField
            && let Some(driver) = fields.shift_remove("driver")
        {
            fields.insert("param_1".to_owned(), driver);
        }
    }
}

/// What this change makes of a request. A program does it to every request, whatever culp changes in it.
fn change_request(change: Change, body: &mut Value) {
    if let Some(messages) = body["messages"].as_array_mut() {
        change_messages(change, messages);
    }
    if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut).filter(|tools| !tools.is_empty())
    {
        change_tools(change, tools);
        if tools.is_empty() {
            body.as_object_mut().unwrap().remove("tools");
        }
    }
    match change {
        SetsPenalty => body["repeat_penalty"] = json!(1.8),
        SetsTemperature => body["temperature"] = json!(1.9),
        SetsBias => body["logit_bias"] = json!({"1722": -100}),
        SetsUnknownField => body["mode"] = json!("fast"),
        SetsStop => body["stop"] = json!([" "]),
        SetsLimit => body["max_tokens"] = json!(4),
        SetsFormat => {
            let schema = json!({"type": "object", "properties": {"title": {"type": "string"}}});
            body["response_format"] =
                json!({"type": "json_schema", "json_schema": {"name": "title", "schema": schema}});
        }
        // A server refuses the name of a tool that is not there.
        SetsToolChoice if body["tools"].to_string().contains("\"list_0\"") => {
            body["tool_choice"] = json!({"type": "function", "function": {"name": "list_0"}});
        }
        SetsOtherModel => body["model"] = json!("small"),
        _ => {}
    }
}

fn layer(body: &mut Value) {
    if let Some((Stage::Between, change)) = current().fault {
        change_request(change, body);
    }
}

fn template(body: &Value) -> Result<String, &'static str> {
    let mut body = body.clone();
    let world = current();
    if let Some((Stage::Template, change)) = world.fault {
        change_request(change, &mut body);
    }
    let prompt = if world.is_known { chat_ml(&body) } else { healthy(&body) }?;
    if world.fault != Some((Stage::Template, WritesToolsAsPython)) {
        return Ok(prompt);
    }
    let is_tool = |line: &str| line.starts_with("{\"type\":\"function\"");
    let lines =
        prompt.split('\n').map(|line| if is_tool(line) { line.replace('"', "'") } else { line.to_owned() });
    Ok(lines.collect::<Vec<_>>().join("\n"))
}

/// Every piece of a stream twice.
fn repeated(text: &str) -> String {
    const LENGTH: usize = 2;
    let letters: Vec<_> = text.chars().collect();
    letters.chunks(LENGTH).flat_map(|piece| [piece, piece].concat()).collect()
}

fn change_answer(message: Value) -> Value {
    let world = current();
    let Some((Stage::Answer, change)) = world.fault else { return message };
    let mut message = message;
    let said = message["content"].as_str().unwrap_or_default().to_owned();
    let call = message["tool_calls"][0]["function"].clone();
    let arguments = call["arguments"].as_str().unwrap_or("{}").to_owned();
    let has_call = call.is_object();
    let mut with = |arguments: String| message["tool_calls"][0]["function"]["arguments"] = json!(arguments);
    match change {
        LosesCall if has_call => return text(""),
        CallAsText if has_call => {
            return text(&format!(
                "<tool_call>{{\"name\": {}, \"arguments\": {arguments}}}</tool_call>",
                call["name"]
            ));
        }
        LongerName if has_call => {
            let name = format!("functions.{}", call["name"].as_str().unwrap());
            message["tool_calls"][0]["function"]["name"] = json!(name);
        }
        MasksArguments if has_call => with(arguments.replace(world.name, "[PERSON]")),
        CutsArguments if has_call => {
            if let Some((first, _)) = arguments.split_once(',') {
                with(format!("{first}}}"));
            }
        }
        LosesNumbers if has_call => with(arguments.replace("120", "0")),
        OtherNameOfField if has_call => {
            with(arguments.replace("\"length\"", "\"Length\"").replace("120", "null"))
        }
        EmptiesArguments if has_call => with("{}".to_owned()),
        RepeatsPieces if has_call => with(repeated(&arguments)),
        RepeatsPieces if said != SLIP => return text(&repeated(&said)),
        AnswersFromStore if has_call || said.starts_with("It is ") => return text("It is Bergen."),
        CallsInvalid if has_call => {
            let error = json!({"tool": call["name"], "error": "The arguments are invalid."});
            message["tool_calls"][0]["function"] = json!({"name": "invalid", "arguments": error.to_string()});
        }
        MovesToThoughts if !has_call => return json!({"content": "", "reasoning_content": said}),
        MasksText if !has_call => return text(&said.replace(world.city, "[LOCATION]")),
        CutsText if !has_call => return text(&said.chars().take(6).collect::<String>()),
        LosesLettersOfText if !has_call => return text(&said.replace(is_foreign, "")),
        ReplacesText if !has_call => return text("I cannot talk about this."),
        _ => {}
    }
    message
}

fn reader(message: Value) -> Value {
    if current().is_streamed { message } else { change_answer(message) }
}

fn pieces(message: Value) -> Value {
    if current().is_streamed { change_answer(message) } else { message }
}

fn van() -> Value {
    json!({"type": "function", "function": {"name": "reserve_van", "description": "Reserves a van for a driver.",
        "parameters": {"type": "object", "properties": {
            "driver": {"type": "string", "description": "Who drives."},
            "length": {"type": "integer", "description": "The length in minutes."},
            "size": {"type": "string", "enum": ["small", "tall", "wide"], "description": "The size."}}}}})
}

fn other_tool(number: usize) -> Value {
    json!({"type": "function", "function": {"name": format!("list_{number}"), "description": "Lists files.",
        "parameters": {"type": "object", "properties": {"path": {"type": "string", "description": "Where."}}}}})
}

/// A request that gets a good answer, and the words in it that the person expects. `more` lines have nothing to do with it.
fn good_request(random: &mut Random, world: &mut World, more: usize) -> (Value, String) {
    world.city = CITIES[random.next(CITIES.len())];
    world.name = NAMES[random.next(NAMES.len())];
    let (name, city) = (world.name, world.city);
    let count = 2 + random.next(8);
    let mut texts = vec![("system", random.lines(count)), ("user", random.lines(1))];
    for _ in 0..2 + random.next(3) {
        texts.push(("assistant", Vec::new()));
        let count = 4 + random.next(12);
        texts.push(("tool", random.lines(count)));
    }
    texts.push(("assistant", random.lines(1)));
    texts.push(("user", random.lines(2)));
    texts.push(("assistant", random.lines(1)));
    for _ in 0..more {
        let place = random.next(texts.len());
        // The calls between the results have no text.
        if !texts[place].1.is_empty() {
            let line = random.next(texts[place].1.len() + 1);
            let new = random.lines(1);
            texts[place].1.splice(line..line, new);
        }
    }
    let has_call = random.next(2) == 0;
    let question = if has_call {
        format!("Reserve a wide van for 2 hours for {name}, please.")
    } else {
        format!("Where is the depot of {name}?")
    };
    let places: Vec<_> = (0..texts.len()).filter(|place| texts[*place].0 != "assistant").collect();
    let place = places[random.next(places.len())];
    world.role = texts[place].0;
    let fact = format!("The depot of {name} is in {city}.");
    let fact = [fact.clone(), format!("- {fact}"), format!("({fact})"), format!("Note: {fact}")]
        [random.next(4)]
    .clone();
    let line = random.next(texts[place].1.len() + 1);
    texts[place].1.insert(line, fact);
    let messages = texts.iter().enumerate().map(|(index, (role, lines))| match *role {
        "assistant" if lines.is_empty() => json!({"role": role, "content": "", "tool_calls": [{
            "id": format!("call{index}"), "type": "function",
            "function": {"name": "list_0", "arguments": format!("{{\"path\": \"f{index}\"}}")}}]}),
        "tool" => {
            json!({"role": role, "tool_call_id": format!("call{}", index - 1), "content": lines.join("\n")})
        }
        _ => json!({"role": role, "content": lines.join("\n")}),
    });
    let mut messages: Vec<_> = messages.collect();
    messages.push(json!({"role": "user", "content": question}));
    let mut tools: Vec<_> = (0..1 + random.next(3)).map(other_tool).collect();
    if has_call {
        tools.push(van());
    }
    let temperature = if world.is_steady { 0.0 } else { 0.7 };
    let request = json!({"messages": messages, "tools": tools, "temperature": temperature, "max_tokens": 300,
        "stream": world.is_streamed});
    let expected = if has_call { ["reserve_van", "120", "wide", name][random.next(4)] } else { city };
    (request, expected.to_owned())
}

fn server(world: &World) -> FakeServer {
    let marks = if world.is_known { MARKS } else { &[] };
    let server =
        FakeServer { layer, reader, pieces, marks, settings, ..FakeServer::llama_server(template, model) };
    FakeServer { is_other: world.is_other, ..server }
}

fn recorded(server: &FakeServer, request: &Value) -> ModelAnswer {
    let mut body = request.clone();
    body["seed"] = json!(1);
    let request = Request { uses_model: true, ..Request::post("/v1/chat/completions".to_owned(), body) };
    let reply: Value = serde_json::from_slice(&server.send(&request).unwrap().body).unwrap();
    let choice = &reply["choices"][0];
    let mut answer = answer(&choice["message"]);
    answer.is_cut_off = choice["finish_reason"] == "length";
    choice["message"]["reasoning_content"].as_str().unwrap_or_default().clone_into(&mut answer.reasoning);
    answer
}

fn has(answer: &ModelAnswer, words: &str) -> bool {
    let calls = answer.calls.iter().any(|call| call.name == words || call.arguments.contains(words));
    if words == "reserve_van" {
        answer.calls.iter().any(|call| call.name == words)
    } else {
        calls || answer.text.contains(words)
    }
}

struct Case {
    world: World,
    request: Value,
    expected: String,
    answer: ModelAnswer,
    /// The messages that the app changed or added, counted from 1. Nothing if one is only missing.
    touched: Option<Vec<usize>>,
    /// The messages of the app that a program after it changes or leaves out.
    lost: Vec<usize>,
    lengths: Vec<usize>,
}

/// A conversation in which this fault leads to a wrong answer.
fn case(number: u64, fault: Option<Fault>, more: usize) -> Option<Case> {
    const TRIES: u64 = 300;
    (0..TRIES).find_map(|attempt| {
        let mut random = Random((number * TRIES + attempt) * 1000 + 77);
        let mut world = World {
            fault: None,
            city: "",
            name: "",
            role: "",
            rates: ([1.0, 0.95][random.next(2)], [0.0, 0.0, 0.05][random.next(3)]),
            is_steady: random.next(2) == 0,
            is_weak: false,
            is_known: random.next(3) > 0,
            is_streamed: random.next(3) == 0,
            is_other: random.next(4) == 0,
            number,
        };
        let (good, expected) = good_request(&mut random, &mut world, more);
        WORLD.set(Some(world.clone()));
        if !has(&recorded(&server(&world), &good), &expected) {
            return None;
        }
        let mut request = good.clone();
        if let Some((Stage::App, change)) = fault {
            change_request(change, &mut request);
        }
        world.fault = fault;
        WORLD.set(Some(world.clone()));
        let answer = recorded(&server(&world), &request);
        // A mistake by chance has nothing to do with the fault.
        if fault.is_some() && (has(&answer, &expected) || answer.text == SLIP) {
            return None;
        }
        let (old, new) = (good["messages"].as_array().unwrap(), request["messages"].as_array().unwrap());
        let touched: Vec<_> = if old.len() == new.len() {
            (1..=old.len()).filter(|index| old[index - 1] != new[index - 1]).collect()
        } else {
            (1..=new.len()).filter(|index| !old.contains(&new[index - 1])).collect()
        };
        let touched = (old.len() == new.len() || !touched.is_empty()).then_some(touched);
        let mut later = request.clone();
        if let Some((Stage::Between | Stage::Template, change)) = fault {
            change_request(change, &mut later);
        }
        let later = later["messages"].as_array().unwrap();
        let lost = (1..=new.len()).filter(|index| !later.contains(&new[index - 1])).collect();
        let lengths = new.iter().map(|one| one["content"].as_str().unwrap().lines().count().max(1)).collect();
        Some(Case { world, request, expected, answer, touched, lost, lengths })
    })
}

fn judge(case: &Case, explanation: &Explanation) -> Verdict {
    let Some(cause) = &explanation.cause else { return Verdict::Open };
    let (kind, summary) = (cause.kind, cause.summary.as_str());
    if kind == CauseKind::Chance {
        return Verdict::Chance;
    }
    let Some((stage, change)) = case.world.fault else { return Verdict::Wrong };
    let says = |words: &[&str]| words.iter().any(|words| summary.contains(words));
    let is_about_tools = REQUEST[24..].contains(&change) || MORE_ON_TOOLS.contains(&change);
    let is_setting = SETTINGS.contains(&change) || MORE_SETTINGS.contains(&change);
    let is_somewhere_between = kind == CauseKind::OnTheWay || says(&["The fault lies between"]);
    let on_the_way = [CauseKind::NeverArrived, CauseKind::Added, CauseKind::WrongFormat, CauseKind::Ignored]
        .contains(&kind);
    match stage {
        Stage::App if is_setting => {
            if kind == CauseKind::Settings {
                Verdict::Right
            } else {
                Verdict::Wrong
            }
        }
        Stage::App if is_about_tools => match kind {
            CauseKind::Tools => Verdict::Right,
            _ if says(&["tool"]) && !on_the_way => Verdict::InPart,
            _ => Verdict::Wrong,
        },
        Stage::App if on_the_way || !matches!(kind, CauseKind::Conversation | CauseKind::Rewritten) => {
            Verdict::Wrong
        }
        // Here, all that the model needs is still there.
        Stage::App
            if !matches!(change, AddsOtherChat | AddsOtherFact | AddsRule | AddsToQuestion)
                && says(&[
                    "othing in the request",
                    "is missing",
                    "has no question",
                    "not in the request",
                ]) =>
        {
            Verdict::Right
        }
        Stage::App => {
            let named: std::collections::BTreeSet<_> =
                named(summary, &case.lengths).into_iter().map(|(message, _)| message).collect();
            let named = if says(&["last message"]) { [case.lengths.len()].into() } else { named };
            match &case.touched {
                Some(touched) if named.iter().any(|message| touched.contains(message)) => {
                    if named.len() <= touched.len() { Verdict::Right } else { Verdict::InPart }
                }
                _ => Verdict::Wrong,
            }
        }
        Stage::Between if change == SetsOtherModel && kind == CauseKind::OtherModel => Verdict::Right,
        Stage::Between | Stage::Template if is_setting => match kind {
            CauseKind::Settings => Verdict::Right,
            _ if is_somewhere_between || on_the_way => Verdict::InPart,
            _ => Verdict::Wrong,
        },
        Stage::Between | Stage::Template => match kind {
            _ if is_somewhere_between => Verdict::InPart,
            _ if names_others(summary, case) => Verdict::Wrong,
            _ if on_the_way => Verdict::Right,
            _ => Verdict::Wrong,
        },
        Stage::Answer => match kind {
            CauseKind::AnswerChanged => Verdict::Right,
            CauseKind::Stored if change == AnswersFromStore => Verdict::Right,
            _ if is_somewhere_between => Verdict::InPart,
            _ => Verdict::Wrong,
        },
    }
}

/// Whether a cause names messages, but none of those that were changed or left out.
fn names_others(summary: &str, case: &Case) -> bool {
    let mut named = named(summary, &case.lengths).into_iter().map(|(message, _)| message).peekable();
    !case.lost.is_empty() && named.peek().is_some() && !named.any(|message| case.lost.contains(&message))
}

/// `reads` is how often the server can read the whole conversation before the time is up.
fn run(case: &Case, expected: Option<String>, reads: Option<usize>) -> (Explanation, Verdict) {
    let options = Options::new("http://127.0.0.1:1").unwrap();
    WORLD.set(Some(case.world.clone()));
    let server = server(&case.world);
    let session =
        culp_core::Session { server: None, turns: vec![turn(case.request.clone(), case.answer.clone())] };
    let question = Question { expected, ..default_question() };
    let slow = Slow::new(&server, &case.request, reads);
    // For whoever wants to know where the time goes.
    let is_traced = std::env::var("TRACE").is_ok();
    let explanation = explain_with(&slow, &options, &session, &question, &|progress| {
        if is_traced {
            println!("{:>6} % {progress:?}", slow.percent());
        }
    });
    let verdict = judge(case, &explanation);
    (explanation, verdict)
}

/// Shares in percent.
const MOST_WRONG: u32 = 5;
const LEAST_RIGHT: u32 = 65;
/// Faults that never lead to a mistake. More would mean that some are not invented well.
const HARMLESS: u64 = 3;

#[test]
fn a_fault_that_nobody_listed_is_not_blamed_on_something_else() {
    let each = std::env::var("EACH").ok().and_then(|each| each.parse().ok()).unwrap_or(4_u64);
    check_all(each, 0, None, LEAST_RIGHT);
}

/// Without a fast graphics card, there is time to read a long conversation only a few times.
#[test]
fn a_fault_that_nobody_listed_is_found_in_time_in_a_long_conversation() {
    let number = |name| std::env::var(name).ok().and_then(|value: String| value.parse().ok());
    let each = number("EACH").unwrap_or(1);
    check_all(each as u64, number("MORE").unwrap_or(400), Some(number("READS").unwrap_or(6)), 50);
}

fn check_all(each: u64, more: usize, reads: Option<usize>, least_right: u32) {
    let mut open: BTreeMap<Fault, BTreeMap<Verdict, u32>> = BTreeMap::new();
    let mut sums: BTreeMap<(bool, Stage), BTreeMap<Verdict, u32>> = BTreeMap::new();
    // Not every fault does harm at every stage, but one that never does shows nothing.
    let mut harmless = 0_u32;
    for (index, fault) in faults().into_iter().enumerate() {
        for number in 0..each {
            let Some(case) = case(index as u64 * 100_000 + number, Some(fault), more) else {
                harmless += 1;
                continue;
            };
            let (explanation, verdict) = run(&case, Some(case.expected.clone()), reads);
            let is_hidden = is_held_back(fault);
            if std::env::var("TRACE").is_ok() && !is_hidden {
                println!("DONE {verdict:?} {fault:?} other {} at {}", case.world.is_other, READ.get());
            }
            *sums.entry((is_hidden, fault.0)).or_default().entry(verdict).or_default() += 1;
            if is_hidden {
                continue;
            }
            *open.entry(fault).or_default().entry(verdict).or_default() += 1;
            if verdict != Verdict::Right {
                let trials = explanation.trials.iter().map(|one| (&one.change, one.mistakes, one.answers));
                println!(
                    "CASE {verdict:?} {fault:?} {number} read {} expected {:?} got {:?} {:?} known {} other {} streamed {}\n  {:?}\n  {:?}\n  {:?} {:?} {:?}",
                    READ.get(),
                    case.expected,
                    case.answer.text,
                    case.answer.calls,
                    case.world.is_known,
                    case.world.is_other,
                    case.world.is_streamed,
                    explanation.cause.as_ref().map(|cause| (cause.kind, &cause.summary)),
                    trials.collect::<Vec<_>>(),
                    explanation.ruled_out,
                    explanation.also,
                    explanation.error,
                );
            }
        }
    }
    for (fault, counts) in &open {
        println!("KIND {fault:?} {counts:?}");
    }
    for (group, counts) in &sums {
        println!("SUM {group:?} {counts:?}");
    }
    println!("SUM harmless {harmless}");
    assert!(
        u64::from(harmless) <= HARMLESS * each,
        "too many faults that never lead to a mistake: {harmless}"
    );
    // Both halves have to be good: only the open one can have been worked towards.
    for is_hidden in [false, true] {
        let groups = || sums.iter().filter(|((hidden, _), _)| *hidden == is_hidden).map(|(_, counts)| counts);
        let count = |verdict| groups().filter_map(|counts| counts.get(&verdict)).sum::<u32>();
        let all: u32 = groups().flat_map(BTreeMap::values).sum();
        assert!(count(Verdict::Wrong) * 100 <= all * MOST_WRONG, "too many wrong causes: {sums:#?}");
        assert!(count(Verdict::Right) * 100 >= all * least_right, "too few right causes: {sums:#?}");
    }
}

/// Nothing is wrong with these but, in every other one, a model that cannot do it.
#[test]
fn nothing_is_blamed_where_nothing_is_wrong() {
    let mut wrong = Vec::new();
    for number in 0..200 {
        let Some(mut case) = case(90_000_000 + number, None, 0) else { continue };
        let is_weak = number % 2 == 1;
        if is_weak {
            case.world.is_weak = true;
            WORLD.set(Some(case.world.clone()));
            case.answer = recorded(&server(&case.world), &case.request);
        }
        let expected = is_weak.then(|| case.expected.clone());
        let (explanation, _) = run(&case, expected, None);
        assert_eq!(explanation.error, None);
        let is_calm = explanation.cause.is_none()
            || explanation.cause.as_ref().is_some_and(|cause| cause.kind == CauseKind::Chance);
        if !is_calm {
            wrong.push((number, case.expected, case.answer.text, explanation.cause));
        }
    }
    assert!(wrong.is_empty(), "{} of 200: {wrong:#?}", wrong.len());
}

use serde_json::{Value, json};

use super::probes::{Probes, TOOL_MARKER, user};
use super::{Check, CheckInfo, CheckKind, Fault, Outcome};
use crate::engine::{Chat, Remedy};
use crate::http::Failure;
use crate::report::Level;
use crate::session::Call;

pub(super) const CHECK: Check = Check {
    info: CheckInfo {
        id: "tool-call-as-text",
        kind: CheckKind::Deep,
        summary: "The model calls a tool, but the app receives the call as ordinary text",
    },
    causes: &[],
    is_slow: true,
    run,
};

/// Enough for a reasoning model to think briefly and then write a short call.
const REPLY_TOKENS: u32 = 300;

struct Question {
    tool: &'static str,
    description: &'static str,
    parameter: &'static str,
    text: &'static str,
}

/// A model can get one call wrong by accident, so only the same result for both is a fault.
const QUESTIONS: [Question; 2] = [
    Question {
        tool: "get_weather",
        description: "Returns the current weather in a city.",
        parameter: "city",
        text: "What is the weather in Paris right now? Use the get_weather tool.",
    },
    Question {
        tool: "read_file",
        description: "Returns the text of a file.",
        parameter: "path",
        text: "Read the file notes.txt with the read_file tool.",
    },
];

fn run(probes: &Probes) -> Result<Outcome, Failure> {
    if let Some(reason) = probes.tools_unusable()? {
        return Ok(Outcome::Skipped(reason));
    }
    if !probes.marker_tool()?.as_ref().is_ok_and(|prompt| prompt.contains(TOOL_MARKER)) {
        return Ok(Outcome::Skipped("tools not rendered"));
    }
    if let Some(reason) = probes.server_busy()? {
        return Ok(Outcome::Skipped(reason));
    }
    for question in &QUESTIONS {
        let Ok(reply) = probes.engine.ask(&question.chat(), REPLY_TOKENS)? else {
            return Ok(Outcome::Skipped("the server refused a question with a tool"));
        };
        if reply.calls_tool || !contains_call(&reply.text, question.tool) {
            return Ok(Outcome::Passed);
        }
    }
    Ok(Outcome::Found(Fault {
        level: Level::Proven,
        title: "Tool calls arrive as ordinary text",
        detail: "The model was asked twice to use a tool, and wrote the call both times. The server did not recognise \
                 it and returned it as text, so an app shows the call instead of running the tool."
            .to_owned(),
        evidence: vec![("questions", QUESTIONS.len().into()), ("calls_as_text", QUESTIONS.len().into())],
        fix: probes.engine.fix(&Remedy::RecogniseToolCalls),
    }))
}

impl Question {
    fn chat(&self) -> Chat {
        let tool = json!({
            "type": "function",
            "function": {
                "name": self.tool,
                "description": self.description,
                "parameters": {
                    "type": "object",
                    "properties": {self.parameter: {"type": "string"}},
                    "required": [self.parameter]
                }
            }
        });
        Chat { messages: vec![user(self.text)], tools: vec![tool], ..Chat::default() }
    }
}

/// Whether the text contains a call of the tool in a form that models are trained to write. Only the name of the tool
/// is not enough, because a model can talk about it.
pub(crate) fn contains_call(text: &str, tool: &str) -> bool {
    let text: String = text.chars().filter(|character| !character.is_whitespace()).collect();
    let is_json = text.contains(&format!("\"name\":\"{tool}\""))
        && ["\"arguments\":", "\"parameters\":"].iter().any(|key| text.contains(key));
    is_json
        || [
            format!("<function={tool}>"),
            format!("<invokename=\"{tool}\">"),
            format!("<tool_call>{tool}"),
            format!("[TOOL_CALLS]{tool}"),
            format!("{tool}[ARGS]{{"),
            format!("{tool}{{\""),
        ]
        .iter()
        .any(|call| text.contains(call))
}

/// The calls that a model wrote as JSON, with their arguments as text.
pub(crate) fn calls_in(text: &str) -> Vec<Call> {
    let mut calls = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        rest = rest.get(start..).unwrap_or_default();
        let mut values = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        let value = values.next().and_then(Result::ok);
        let end = if value.is_some() { values.byte_offset() } else { 1 };
        rest = rest.get(end.max(1)..).unwrap_or_default();
        let call = value.and_then(|value| {
            let name = value.get("name")?.as_str()?.to_owned();
            let arguments = value.get("arguments").or_else(|| value.get("parameters"))?;
            let arguments = arguments.as_str().map_or_else(|| arguments.to_string(), str::to_owned);
            Some(Call { name, arguments })
        });
        calls.extend(call);
    }
    calls
}

/// The names of the tools that a model calls in a text, as far as the form of the calls is known.
pub(crate) fn names_in_calls(text: &str) -> Vec<String> {
    let tagged = [("<function=", '>'), ("<invoke name=\"", '"'), ("[TOOL_CALLS]", '[')];
    let tagged = tagged.iter().flat_map(|(start, end)| {
        let calls = text.split(start).skip(1).filter_map(|rest| rest.split_once(*end));
        calls.map(|(name, _)| name.trim().to_owned())
    });
    let is_name = |name: &String| !name.is_empty() && !name.contains(['{', ' ', '\n']);
    calls_in(text).into_iter().map(|call| call.name).chain(tagged).filter(is_name).collect()
}

#[cfg(test)]
mod tests {
    use super::{calls_in, contains_call, names_in_calls};

    #[test]
    fn reads_calls_in_json() {
        let text = "I read {both}.<tool_call>{\"name\": \"read\", \"arguments\": {\"line\": 12}}</tool_call>\n\
                    [{\"name\": \"list\", \"parameters\": \"{}\"}]";
        let calls: Vec<_> = calls_in(text).into_iter().map(|call| (call.name, call.arguments)).collect();
        let expected = [("read", "{\"line\":12}"), ("list", "{}")];
        assert_eq!(calls, expected.map(|(name, arguments)| (name.to_owned(), arguments.to_owned())));
        let tagged = "<function=read><parameter=line>12</parameter></function>";
        assert!(calls_in(tagged).is_empty());
        assert_eq!(names_in_calls(tagged), ["read"]);
        assert_eq!(names_in_calls("[TOOL_CALLS]read[ARGS]{\"line\": 12}"), ["read"]);
        assert_eq!(names_in_calls("[TOOL_CALLS][{\"name\": \"read\", \"arguments\": {}}]"), ["read"]);
        assert!(names_in_calls("Call `<function>` with [1].").is_empty());
    }

    #[test]
    fn recognises_the_usual_forms() {
        for text in [
            "<tool_call>\n{\"name\": \"get_weather\", \"arguments\": {\"city\": \"Paris\"}}\n</tool_call>",
            "```json\n{\n  \"name\": \"get_weather\",\n  \"arguments\": {}\n}\n```",
            "{\"name\": \"get_weather\", \"parameters\": {\"city\": \"Paris\"}}",
            "<function=get_weather>\n<parameter=city>Paris</parameter>\n</function>",
            "<tool_call>get_weather\n<arg_key>city</arg_key>",
            "[TOOL_CALLS]get_weather[ARGS]{\"city\": \"Paris\"}",
            "get_weather{\"city\": \"Paris\"}",
        ] {
            assert!(contains_call(text, "get_weather"), "{text}");
        }
    }

    #[test]
    fn talking_about_a_tool_is_not_a_call() {
        for text in [
            "I would use the get_weather tool with the city Paris.",
            "The `get_weather` function has an argument named \"city\".",
            "You can call get_weather(\"Paris\") to find out.",
            "{\"name\": \"Paris\", \"weather\": \"sunny\"}",
            "",
        ] {
            assert!(!contains_call(text, "get_weather"), "{text}");
        }
    }
}

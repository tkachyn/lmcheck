//! Faults that no search knows, on the way between the app and the model.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use culp_core::{CauseKind, Explanation};
use made_up::{FakeServer, MARKS, ask, call, cause, chat_ml, expected, say, text, tool};
use serde_json::{Value, json};

const SECOND: &str = "On a second way to the model: without the template and the settings of the server";

fn server(template: fn(&Value) -> Result<String, &'static str>, model: fn(&str, u64) -> Value) -> FakeServer {
    FakeServer { marks: MARKS, ..FakeServer::llama_server(template, model) }
}

fn request() -> Value {
    let rules = "You help in a shop.\nThe shop closes at 18:30.\nBe short.";
    json!({"messages": [say("system", rules), say("user", "When do you close?")]})
}

fn second_way(explanation: &Explanation) -> (u32, u32) {
    let trial = explanation.trials.iter().find(|trial| trial.change == SECOND).unwrap();
    (trial.mistakes, trial.answers)
}

/// Knows the time if it is told, unless something unusual is in the way.
fn clerk(prompt: &str, _: u64) -> Value {
    let is_fine = prompt.contains("closes at 18:30") && !prompt.contains("~~") && !prompt.contains("<quirk>");
    text(if is_fine { "We close at 18:30." } else { "We close at noon." })
}

#[test]
fn a_template_that_nobody_has_seen_before_is_found() {
    /// Everything arrives, but with a line of its own that is as long as nothing.
    fn odd(body: &Value) -> Result<String, &'static str> {
        Ok(chat_ml(body)?.replace("<|im_start|>user", "<|im_start|>~~user"))
    }
    let explanation = ask(&server(odd, clerk), request(), &expected("18:30"));
    assert_eq!(second_way(&explanation), (0, 5));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::WrongFormat, "{explanation:#?}");
    assert!(summary.contains("template"), "{summary}");
}

#[test]
fn a_setting_that_the_server_does_not_show_is_found() {
    let server = FakeServer { quirk: "<quirk>", ..server(chat_ml, clerk) };
    let explanation = ask(&server, request(), &expected("18:30"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Settings, "{explanation:#?}");
    assert!(summary.contains("same prompt"), "{summary}");
}

/// A template that writes some letters of earlier calls as codes, and a conversation with such a call.
fn coded(body: &Value) -> Result<String, &'static str> {
    let mut body = body.clone();
    for message in body["messages"].as_array_mut().unwrap() {
        if let Some(arguments) = message.pointer_mut("/tool_calls/0/function/arguments") {
            *arguments = json!(arguments.as_str().unwrap().replace('\u{f6}', "\\u00f6"));
        }
    }
    chat_ml(&body)
}

fn letters() -> Value {
    let calls = json!([{"id": "call_1", "type": "function",
        "function": {"name": "read", "arguments": "{\"path\": \"K\u{f6}hler\"}"}}]);
    let messages = json!([
        say("user", "Read the letter to K\u{f6}hler."),
        {"role": "assistant", "content": "", "tool_calls": calls},
        {"role": "tool", "tool_call_id": "call_1", "content": "Busy."},
        say("user", "Read it now."),
    ]);
    json!({"messages": messages, "tools": [tool("read"), tool("write")]})
}

#[test]
fn a_template_that_writes_earlier_calls_in_codes_is_found_behind_a_forced_form() {
    let read = |path: &str| call("read", &json!({"path": path}).to_string());
    let turns = || vec![made_up::turn(letters(), made_up::answer(&call("read", "{\"path\": \"K\"}")))];
    // The server lets the model write only its own form, in which it cannot write what it copies.
    let forced = |prompt: &str, _| {
        let is_wrong = prompt.contains("<quirk>") && prompt.contains("\\u00f6");
        call("read", if is_wrong { "{\"path\": \"K\"}" } else { "{\"path\": \"K\u{f6}hler\"}" })
    };
    let server_of = |model| FakeServer { quirk: "<quirk>", ..server(coded, model) };
    let explanation = made_up::explain(&server_of(forced), turns(), &expected("K\u{f6}hler"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::NeverArrived, "{explanation:#?}");
    assert!(summary.starts_with("The server changes"), "{summary}");

    // The same template has nothing to do with it if the model is just as wrong by itself.
    let weak = |_: &str, _| call("read", "{\"path\": \"K\"}");
    let explanation = made_up::explain(&server_of(weak), turns(), &expected("K\u{f6}hler"));
    assert!(explanation.cause.is_none(), "{explanation:#?}");

    // Another value is not wrong because of the codes in this one.
    let turns = vec![made_up::turn(letters(), made_up::answer(&read("noon")))];
    let explanation = made_up::explain(&server_of(weak), turns, &expected("18:30"));
    assert!(explanation.cause.is_none(), "{explanation:#?}");
}

#[test]
fn a_fault_in_what_the_app_says_is_wrong_on_both_ways() {
    let mut request = request();
    request["messages"][0]["content"] = json!("You help in a shop.\nThe shop closes at 17:00.\nBe short.");
    let server = server(chat_ml, |prompt, _| {
        let time = ["18:30", "17:00"].into_iter().find(|time| prompt.contains(&format!("closes at {time}")));
        text(&time.map_or("Ask the owner.".to_owned(), |time| format!("We close at {time}.")))
    });
    let explanation = ask(&server, request, &expected("18:30"));
    assert_eq!(second_way(&explanation), (3, 3));
    assert_eq!(cause(&explanation).0, CauseKind::Conversation, "{explanation:#?}");
}

#[test]
fn a_call_is_read_on_the_second_way_as_well() {
    fn odd(body: &Value) -> Result<String, &'static str> {
        Ok(chat_ml(body)?.replace("<|im_start|>user", "<|im_start|>~~user"))
    }
    let model = |prompt: &str, _| {
        if prompt.contains("~~") { text("I cannot read files.") } else { call("read", "{\"path\": \"a\"}") }
    };
    let request = json!({"messages": [say("user", "Read a.")], "tools": [tool("read"), tool("write")]});
    let explanation = ask(&server(odd, model), request, &expected("read"));
    assert_eq!(second_way(&explanation), (0, 5));
    assert_eq!(cause(&explanation).0, CauseKind::WrongFormat, "{explanation:#?}");
}

#[test]
fn a_model_that_is_too_weak_is_not_blamed_on_the_way() {
    let model = |_: &str, _| text("We close at noon.");
    let explanation = ask(&server(chat_ml, model), request(), &expected("18:30"));
    assert_eq!(second_way(&explanation), (3, 3));
    assert!(explanation.cause.is_none(), "{explanation:#?}");
}

#[test]
fn a_model_with_its_own_form_for_tools_does_not_hide_a_fault_of_the_server() {
    // The form that the family usually has says nothing to this model, and the server has a stop word that ends its call.
    let mut server = server(chat_ml, |prompt, _| {
        let is_known = prompt.contains("\"parameters\":") && !prompt.contains("<tools>");
        if is_known { call("read", "{\"path\": \"a\"}") } else { text("I cannot read files.") }
    });
    server.pieces = |_| text("I cannot");
    let request =
        json!({"stream": true, "messages": [say("user", "Read a.")], "tools": [tool("read"), tool("write")]});
    let turns = vec![made_up::turn(request, made_up::answer(&text("I cannot")))];
    let explanation = made_up::explain(&server, turns, &expected("read"));
    assert_eq!(second_way(&explanation).0, second_way(&explanation).1);
    assert_eq!(cause(&explanation).0, CauseKind::AnswerChanged, "{explanation:#?}");
}

/// The form that a model was trained with can have the same line, so a mistake on both ways does not clear the template.
#[test]
fn a_line_about_tools_is_corrected_although_both_ways_have_one() {
    const ORDER: &str = "Given the following functions, please respond with a call of one of them.";
    let template = |body: &Value| {
        let has_tools = body["tools"].as_array().is_some_and(|tools| !tools.is_empty());
        Ok(if has_tools { format!("{ORDER}\n{}", chat_ml(body)?) } else { chat_ml(body)? })
    };
    let mut server = server(template, |prompt, _| {
        let may_answer = !prompt.contains("search") || prompt.contains("answer it in plain words");
        let is_asked = prompt.contains("Call the tool search");
        if may_answer && !is_asked { text("Paris.") } else { call("search", "{\"path\": \"France\"}") }
    });
    server.own_template =
        "Given the following functions, please respond with a call of one of them.\n{{ rest }}";
    let request =
        json!({"messages": [say("user", "What is the capital of France?")], "tools": [tool("search")]});
    let explanation = ask(&server, request, &expected("Paris"));
    assert_eq!(second_way(&explanation), (3, 3));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Added, "{explanation:#?}");
    assert!(summary.contains(ORDER), "{summary}");
    assert!(explanation.fix.unwrap().summary.contains("still called a tool"));
    assert!(explanation.corrected_template.unwrap().contains("answer it in plain words"));
}

#[test]
fn a_call_without_its_first_mark_shows_what_is_gone() {
    let mut server = server(chat_ml, |_, _| call("read", "{\"path\": \"a\"}"));
    server.reader = |message| {
        let written = made_up::written(&message);
        text(&written.replace("<tool_call>", ""))
    };
    let request = json!({"messages": [say("user", "Read a.")], "tools": [tool("read"), tool("write")]});
    let received = text("{\"name\": \"read\", \"arguments\": {\"path\": \"a\"}}</tool_call>");
    for question in [made_up::default_question(), made_up::wrong("tool_call")] {
        let turns = vec![made_up::turn(request.clone(), made_up::answer(&received))];
        let explanation = made_up::explain(&server, turns, &question);
        let (kind, summary) = cause(&explanation);
        assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
        assert!(summary.contains("begins with <tool_call>, but this mark is gone"), "{summary}");
    }
}

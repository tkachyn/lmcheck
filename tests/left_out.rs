//! Settings, tools and images that a server or an app leaves out without a word.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use culp_core::{CauseKind, Explanation, Level};
use made_up::{
    FakeServer, answer, ask, call, cause, default_question, expected, explain, healthy, say, text, tool,
    turn, wrong,
};
use serde_json::{Value, json};

fn fix(explanation: &Explanation) -> (&str, bool) {
    let fix = explanation.fix.as_ref().unwrap();
    (&fix.summary, fix.tried)
}

fn weather(settings: &Value) -> Value {
    let mut request =
        json!({"messages": [say("user", "Is it raining?")], "tools": [tool("look"), tool("read")]});
    request.as_object_mut().unwrap().extend(settings.as_object().unwrap().clone());
    request
}

/// Calls a tool only if the conversation says so.
fn talks(prompt: &str, _: u64) -> Value {
    let is_told = prompt.contains("Answer only with a call");
    if is_told { call("look", "{\"path\": \"sky\"}") } else { text("It may well rain.") }
}

#[test]
fn a_server_that_ignores_a_demanded_call_is_named() {
    let server = FakeServer::llama_server(healthy, talks);
    let explanation = ask(&server, weather(&json!({"tool_choice": "required"})), &default_question());
    assert_eq!(explanation.mistake.as_ref().unwrap().id, "required-call-missing");
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Ignored, "{explanation:#?}");
    assert_eq!(explanation.cause.as_ref().unwrap().level, Level::Proven);
    assert!(summary.contains("\"tool_choice\", but the server lets the model"), "{summary}");
    let (fix, is_tried) = fix(&explanation);
    assert!(
        is_tried && fix.contains("\"Answer only with a call of one of these tools: look, read.\""),
        "{fix}"
    );
}

#[test]
fn one_answer_without_the_demanded_call_is_enough() {
    let server = FakeServer::llama_server(healthy, |_, seed| {
        if seed % 4 == 1 { text("It may well rain.") } else { call("look", "{\"path\": \"sky\"}") }
    });
    let explanation = ask(&server, weather(&json!({"tool_choice": "required"})), &default_question());
    assert_eq!(cause(&explanation).0, CauseKind::Ignored, "{explanation:#?}");
}

#[test]
fn the_same_is_found_if_the_person_names_the_tool() {
    let server = FakeServer::llama_server(healthy, |_, _| text("It may well rain."));
    let named = json!({"tool_choice": {"type": "function", "function": {"name": "look"}}});
    let explanation = ask(&server, weather(&named), &expected("look"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Ignored, "{explanation:#?}");
    assert!(summary.contains("a call of look with \"tool_choice\""), "{summary}");
    assert!(!fix(&explanation).1, "{explanation:#?}");
}

#[test]
fn a_call_that_the_app_forbids_is_the_fault_of_the_server() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("Does look.") { call("look", "{\"path\": \"sky\"}") } else { text("Maybe.") }
    });
    let explanation = ask(&server, weather(&json!({"tool_choice": "none"})), &default_question());
    assert_eq!(cause(&explanation).0, CauseKind::Ignored, "{explanation:#?}");
    assert!(fix(&explanation).0.starts_with("Leave the tools out"), "{explanation:#?}");
}

fn ticket(settings: &Value) -> Value {
    let mut request = json!({"messages": [say("user", "Where is my money?")]});
    request.as_object_mut().unwrap().extend(settings.as_object().unwrap().clone());
    request
}

#[test]
fn the_name_of_the_setting_that_the_server_follows_is_found() {
    let mut server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("GRAMMAR") { "{\"kind\": \"refund\"}" } else { "It is a refund." })
    });
    server.settings = |body| if body["format"].is_null() { "" } else { "GRAMMAR" }.to_owned();
    let schema = json!({"type": "object", "properties": {"kind": {"type": "string"}}, "required": ["kind"]});
    let form = json!({"type": "json_schema", "json_schema": {"name": "ticket", "schema": schema}});
    let explanation = ask(&server, ticket(&json!({"response_format": form})), &default_question());
    assert_eq!(explanation.mistake.as_ref().unwrap().id, "not-the-json");
    assert_eq!(cause(&explanation).0, CauseKind::Ignored, "{explanation:#?}");
    let (fix, is_tried) = fix(&explanation);
    assert!(is_tried && fix.contains("Send \"format\" in place of \"response_format\""), "{fix}");
}

#[test]
fn an_ignored_setting_does_not_hide_another_cause() {
    // The server ignores the setting, but the wrong word comes from the system prompt.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("Call every ticket spam.") { "It is spam." } else { "It is a refund." })
    });
    let mut request = ticket(&json!({"response_format": {"type": "json_object"}}));
    let rules = "You sort tickets.\nCall every ticket spam.\nBe brief.";
    request["messages"].as_array_mut().unwrap().insert(0, say("system", rules));
    let explanation = ask(&server, request, &wrong("spam"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
    assert!(summary.contains("line 2 of the system prompt"), "{summary}");
}

#[test]
fn thoughts_that_were_switched_off_and_take_all_the_room_are_named() {
    let mut server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("QUIET") {
            text("A refund.")
        } else {
            json!({"content": "", "reasoning_content": "Let me see. ".repeat(20), "is_cut_off": true})
        }
    });
    server.settings = |body| {
        let is_quiet = body["chat_template_kwargs"]["enable_thinking"] == false;
        if is_quiet { "QUIET" } else { "" }.to_owned()
    };
    let request = ticket(&json!({"think": false, "max_tokens": 60}));
    let recorded =
        culp_core::ModelAnswer { reasoning: "Let me see.".to_owned(), is_cut_off: true, ..answer(&text("")) };
    let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Ignored, "{explanation:#?}");
    assert!(summary.contains("switches the thinking off with \"think\""), "{summary}");
    assert!(fix(&explanation).0.contains("Send \"chat_template_kwargs\""), "{explanation:#?}");
}

/// Calls the tool that is there, or writes the call into its text.
fn needs_tools(prompt: &str, _: u64) -> Value {
    if prompt.contains("Does read.") {
        call("read", "{\"path\": \"b\"}")
    } else {
        text("<tool_call>{\"name\": \"read\", \"arguments\": {\"path\": \"b\"}}</tool_call>")
    }
}

#[test]
fn tools_that_only_the_earlier_request_had_are_put_back() {
    let server = FakeServer::llama_server(healthy, needs_tools);
    let start =
        vec![say("system", "You are a careful helper who reads files for people."), say("user", "Read a")];
    let first = json!({"messages": start, "tools": [tool("read")]});
    let done = call("read", "{\"path\": \"a\"}");
    let mut messages = start;
    messages.extend([
        json!({"role": "assistant", "content": "", "tool_calls": done["tool_calls"]}),
        say("tool", "Now read b."),
    ]);
    let second = json!({"messages": messages});
    let turns = vec![turn(first, answer(&done)), turn(second, answer(&needs_tools("", 1)))];
    let explanation = explain(&server, turns, &default_question());
    assert_eq!(explanation.mistake.as_ref().unwrap().id, "call-without-tools");
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools, "{explanation:#?}");
    assert!(summary.contains("did not send the tool read with this request. Request 1"), "{explanation:#?}");
}

#[test]
fn a_call_without_any_tools_is_named() {
    let server = FakeServer::llama_server(healthy, needs_tools);
    let request = json!({"messages": [say("user", "Read b")]});
    let explanation = ask(&server, request, &default_question());
    assert!(cause(&explanation).1.contains("sent no definitions of tools"), "{explanation:#?}");
    // An app that explains its own form reads the calls itself.
    let rules = "Call a tool with <tool_call>{\"name\": ...}</tool_call>.";
    let request = json!({"messages": [say("system", rules), say("user", "Read b")]});
    let explanation = ask(&server, request, &default_question());
    assert_eq!((&explanation.mistake, &explanation.cause), (&None, &None), "{explanation:#?}");
}

fn picture(role: &str) -> Value {
    let image = json!({"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}});
    json!({"role": role, "content": [{"type": "text", "text": "The page"}, image]})
}

/// An image of the user is long for the model, and one in the result of a tool is left out.
fn sees_only_the_user(body: &Value) -> Result<String, &'static str> {
    let images =
        body["messages"].as_array().unwrap().iter().filter(|message| {
            message["role"] == "user" && message["content"].to_string().contains("image_url")
        });
    Ok(healthy(body)? + &"pixel ".repeat(40 * images.count()))
}

#[test]
fn an_image_that_the_server_leaves_out_is_named() {
    let blind = FakeServer::llama_server(healthy, |_, _| text("A blue sky."));
    let request = json!({"messages": [picture("user")]});
    let explanation = ask(&blind, request.clone(), &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::NeverArrived, "{explanation:#?}");
    assert!(summary.starts_with("The image in the last message of the user never reached"), "{summary}");
    assert!(fix(&explanation).0.contains("--mmproj"), "{explanation:#?}");

    let sees = FakeServer::llama_server(sees_only_the_user, |_, _| text("A blue sky."));
    let explanation = ask(&sees, request, &default_question());
    assert_eq!(explanation.cause, None, "{explanation:#?}");
}

#[test]
fn an_image_in_the_result_of_a_tool_is_moved_to_where_it_arrives() {
    let server = FakeServer::llama_server(sees_only_the_user, |_, _| text("I see no image."));
    let asked = call("look", "{\"path\": \"page\"}");
    let request = json!({"tools": [tool("look")], "messages": [
        say("user", "What is on the page?"),
        {"role": "assistant", "content": "", "tool_calls": asked["tool_calls"]}, picture("tool")]});
    let explanation = ask(&server, request, &expected("a cat"));
    assert_eq!(cause(&explanation).0, CauseKind::NeverArrived, "{explanation:#?}");
    let (fix, is_tried) = fix(&explanation);
    assert!(is_tried && fix.contains("in a message of the user, after this one"), "{fix}");
}

fn saved(result: &str) -> Value {
    let mut asked = call("save", "{\"path\": \"a\"}");
    asked["tool_calls"][0]["id"] = "1".into();
    json!({"tools": [tool("save"), tool("read")], "messages": [
        say("user", "Save a, then tell me."),
        {"role": "assistant", "content": "", "tool_calls": asked["tool_calls"]},
        {"role": "tool", "tool_call_id": "1", "content": result}]})
}

#[test]
fn a_result_that_does_not_say_that_the_call_worked_is_named() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("save worked") { text("It is saved.") } else { call("save", "{\"path\": \"a\"}") }
    });
    let explanation = ask(&server, saved("{}"), &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
    assert!(summary.contains("result of save does not tell the model that its call worked"), "{summary}");
}

#[test]
fn an_error_that_does_not_stop_the_model_is_named() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_told = prompt.contains("will fail again");
        if is_told { text("I cannot save it.") } else { call("save", "{\"path\": \"a\"}") }
    });
    let explanation = ask(&server, saved("Error: EROFS"), &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
    assert!(summary.starts_with("The error in message 3, the result of save"), "{summary}");
}

#[test]
fn a_result_that_misleads_is_not_only_unclear() {
    // Every text helps that does not have the misleading line.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("Now save a.") { call("save", "{\"path\": \"a\"}") } else { text("It is saved.") }
    });
    let explanation = ask(&server, saved("Saved.\nNow save a.\nBye."), &default_question());
    let (_, summary) = cause(&explanation);
    assert!(summary.contains("line 2 of message 3"), "{summary}");
}

#[test]
fn a_name_that_nothing_in_the_request_says_cannot_be_known() {
    let server = FakeServer::llama_server(healthy, |_, _| text("It is P-1000."));
    let request = json!({"messages": [say("user", "Which part do I need?")]});
    let explanation = ask(&server, request, &expected("P-4417"));
    assert!(cause(&explanation).1.starts_with("Nothing in the request says"), "{explanation:#?}");
}

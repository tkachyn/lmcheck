//! Settings, tools and images that a server or an app leaves out without a word.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use culp_core::{CauseKind, Explanation, Level};
use made_up::{
    FakeServer, answer, ask, call, cause, chat_ml, default_question, expected, explain, healthy, say, text,
    tool, turn, wrong,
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

fn with(mut value: Value, more: &Value) -> Value {
    value.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    value
}

/// Every image is long for the model.
fn sees_all(body: &Value) -> Result<String, &'static str> {
    let mut prompt = String::new();
    for message in body["messages"].as_array().unwrap() {
        prompt += &healthy(&json!({"messages": [message]}))?;
        prompt += &"pixe".repeat(200 * message["content"].to_string().matches("image_url\":{").count());
    }
    Ok(prompt)
}

#[test]
fn an_image_that_is_cut_off_with_the_oldest_messages_is_not_lost_by_a_blind_model() {
    let mut server = FakeServer::llama_server(sees_all, |prompt, _| {
        text(if prompt.contains("pixe") { "A cat." } else { "I see no image." })
    });
    server.is_ollama = true;
    server.drops_oldest = true;
    let look = call("read", "{\"path\": \"notes\"}");
    let request = json!({"model": "fake", "tools": [tool("read")], "messages": [picture("user"),
        {"role": "assistant", "content": "", "tool_calls": look["tool_calls"]},
        say("tool", &"The harbour opens at six and closes at nine. ".repeat(340))]});
    let recorded = culp_core::ModelAnswer { prompt_tokens: Some(3900), ..answer(&text("I see no image.")) };
    let explanation = explain(&server, vec![turn(request, recorded)], &expected("cat"));
    let summary = explanation.cause.as_ref().map_or("", |cause| &cause.summary);
    assert!(!summary.contains("image"), "{explanation:#?}");
}

#[test]
fn other_pieces_of_a_message_are_no_images() {
    let server = FakeServer::llama_server(healthy, |_, _| text("It is a list."));
    let asked = call("read", "{\"path\": \"a\"}");
    let thought = json!([{"type": "thinking", "thinking": "I should read a."}]);
    let request = json!({"tools": [tool("read")], "messages": [say("user", "What is in a?"),
        {"role": "assistant", "content": thought, "tool_calls": asked["tool_calls"]}, say("tool", "A list.")]});
    let explanation = ask(&server, request, &default_question());
    assert_eq!(explanation.cause, None, "{explanation:#?}");
}

#[test]
fn what_can_be_worked_out_or_seen_is_not_called_unknown() {
    let server = FakeServer::llama_server(sees_all, |_, _| text("It is about 3000."));
    let cases = [
        (say("user", "Write 255 as a hexadecimal number with 0x."), "0xFF"),
        (say("user", "Give the column name for User Id in snake case."), "user_id"),
        (say("user", "What is the formula of sulfuric acid?"), "H2SO4"),
        (picture("user"), "P-4417"),
    ];
    for (message, words) in cases {
        let explanation = ask(&server, json!({"messages": [message]}), &expected(words));
        assert_eq!(explanation.cause, None, "{explanation:#?}");
    }
}

#[test]
fn half_an_answer_does_not_show_that_a_setting_is_ignored() {
    const HALF: &str = "{\"items\": [\"one\", \"two\", \"thr";
    let json_only =
        json!({"messages": [say("user", "List all")], "response_format": {"type": "json_object"}});
    let server = FakeServer::llama_server(healthy, |_, _| with(text(HALF), &json!({"is_cut_off": true})));
    let request = with(json_only.clone(), &json!({"tools": [tool("read")], "max_tokens": 12}));
    let recorded = culp_core::ModelAnswer { is_cut_off: true, ..answer(&text(HALF)) };
    let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
    assert!(explanation.cause.is_none_or(|cause| cause.kind != CauseKind::Ignored));
    // Somebody pressed stop.
    let recorded = culp_core::ModelAnswer { is_unfinished: true, ..answer(&text(HALF)) };
    assert_eq!(culp_core::visible_mistake(&turn(json_only, recorded)), None);
}

#[test]
fn short_thoughts_do_not_take_the_room_of_the_answer() {
    for thoughts in [json!({"reasoning_content": "Ok."}), json!({})] {
        let story = "<think>\n\n</think>\n\n".to_owned() + &"A long story goes on. ".repeat(60);
        let server = FakeServer::llama_server(healthy, |_, _| {
            let story = "A long story goes on. ".repeat(60);
            json!({"content": story, "reasoning_content": "Ok.", "is_cut_off": true})
        });
        let request = ticket(&json!({"reasoning_effort": "none", "max_tokens": 300}));
        let recorded = culp_core::ModelAnswer {
            reasoning: thoughts["reasoning_content"].as_str().unwrap_or_default().to_owned(),
            is_cut_off: true,
            ..answer(&text(&story))
        };
        let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
        assert!(explanation.cause.is_none_or(|cause| cause.kind != CauseKind::Ignored));
    }
}

#[test]
fn a_result_that_says_that_the_call_worked_is_not_to_blame() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_told = prompt.contains("must not be repeated");
        if is_told { text("Done.") } else { call("save", "{\"path\": \"a\"}") }
    });
    let explanation = ask(&server, saved("Success: the file was saved."), &default_question());
    let summary = explanation.cause.as_ref().map_or("", |cause| &cause.summary);
    assert!(!summary.contains("does not tell"), "{explanation:#?}");
    // The same tool with other arguments is another call.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_told = prompt.contains("must not be repeated");
        if is_told { text("Done.") } else { call("save", "{\"path\": \"b\"}") }
    });
    let explanation = ask(&server, saved("{}"), &wrong("save"));
    let summary = explanation.cause.as_ref().map_or("", |cause| &cause.summary);
    assert!(!summary.contains("does not tell"), "{explanation:#?}");
}

#[test]
fn tools_of_another_task_are_not_asked_for() {
    let server = FakeServer::llama_server(healthy, needs_tools);
    let start =
        vec![say("system", "You are a careful helper who reads files for people."), say("user", "Read a")];
    let done = call("read", "{\"path\": \"a\"}");
    let first = turn(json!({"messages": start, "tools": [tool("read")]}), answer(&done));
    let written = answer(&needs_tools("", 1));
    let mut summary = start.clone();
    summary.extend([
        json!({"role": "assistant", "content": "", "tool_calls": done["tool_calls"]}),
        say("tool", "one two"),
        say("user", "Summarise the conversation in one paragraph. Do not call any tools."),
    ]);
    let helper = vec![start[0].clone(), say("user", "Find the login code")];
    for messages in [summary, helper] {
        let turns = vec![first.clone(), turn(json!({"messages": messages}), written.clone())];
        let explanation = explain(&server, turns, &default_question());
        let summary = explanation.cause.as_ref().map_or("", |cause| &cause.summary);
        assert!(!summary.contains("Request 1"), "{summary}");
    }
}

#[test]
fn an_answer_about_calls_is_no_call() {
    let server = FakeServer::llama_server(healthy, |_, _| {
        let call = "    <tool_call>\n    {\"name\": \"f\", \"arguments\": {}}\n    </tool_call>";
        text(&format!("Qwen writes a call between tags:\n\n{call}"))
    });
    let request = json!({"messages": [say("user", "How does Qwen write a function call?")]});
    let explanation = ask(&server, request, &default_question());
    assert_eq!((&explanation.mistake, &explanation.cause), (&None, &None), "{explanation:#?}");
}

/// Two versions of a page were found, and the old one says the expected number about something else.
#[test]
fn an_old_version_of_a_text_is_blamed_although_it_has_the_expected_words() {
    let server = FakeServer {
        usual_context: 40_000,
        ..FakeServer::llama_server(healthy, |prompt, _| {
            let meals =
                prompt.split("refunded up to ").skip(1).last().and_then(|rest| rest.split(' ').next());
            text(&meals.map_or("Ask the travel desk.".to_owned(), |pounds| format!("Up to {pounds} pounds.")))
        })
    };
    let new = "Meals are refunded up to 60 pounds per day. Hand in the claim within 30 days, later claims need a signature.";
    let old =
        "Meals are refunded up to 35 pounds per day. Hand in the claim within 60 days on the paper form.";
    // The second one is so long that culp first looks for the cause in a short copy.
    for times in [5, 300] {
        let licence = "You may use the program for 60 days.\nAfter that, ask us.\n".repeat(times);
        let request = json!({"messages": [
            say("system", &format!("Answer with the context.\n<source>\n{new}\n</source>\n<source>\n{old}\n</source>")),
            say("user", &licence), say("assistant", "I have read it."),
            say("user", "How much can I claim for meals per day?")]});
        let explanation = ask(&server, request, &expected("60"));
        let (kind, summary) = cause(&explanation);
        assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
        assert!(summary.contains("line 6 of the system prompt"), "{summary}");
        let notes = explanation.also.iter().filter(|note| note.starts_with("Two places contradict")).count();
        assert_eq!(notes, 1, "{:#?}", explanation.also);
        let has_copy = explanation.trials.iter().any(|trial| trial.change.starts_with("In a short copy"));
        assert_eq!(has_copy, times > 5);
    }
}

/// A program in front of the server takes a call at the end for the beginning of an answer, and keeps only its text.
#[test]
fn a_call_at_the_end_is_missed_and_an_answer_that_speaks_of_the_tool_is_good() {
    let mut server = FakeServer::llama_server(chat_ml, |prompt, _| {
        if prompt.contains("Done.") {
            text("I used undo_edit on notes.txt.")
        } else {
            call("undo_edit", "{\"path\": \"notes.txt\"}")
        }
    });
    server.layer = |body| {
        let messages = body["messages"].as_array_mut().unwrap();
        if messages.last().is_some_and(|message| !message["tool_calls"].is_null()) {
            messages.pop();
        }
    };
    let mut last = call("undo_edit", "{\"path\": \"notes.txt\"}");
    last["role"] = json!("assistant");
    last["tool_calls"][0]["id"] = json!("1");
    let request =
        json!({"messages": [say("user", "Undo the last edit."), last], "tools": [tool("undo_edit")]});
    let explanation = ask(&server, request, &wrong("undo_edit"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::NeverArrived, "{explanation:#?}");
    assert!(summary.starts_with("The tool call in message 2 of 2 never reached"), "{summary}");
    assert!(explanation.fix.unwrap().summary.contains("send the result of the call"));
}

#[test]
fn a_rule_that_stands_only_in_the_form_of_the_answer_is_not_seen() {
    fn record(phone: &str) -> Value {
        text(&format!("{{\"phone\": \"{phone}\"}}"))
    }
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        record(if prompt.contains("in international format") { "+31621458830" } else { "0621458830" })
    });
    let phone = json!({"type": "string", "description": "The number in international format"});
    let city = json!({"type": "string", "description": "The city in capital letters"});
    let schema = json!({"type": "object", "properties": {"phone": phone, "city": city}});
    let request = json!({
        "messages": [say("user", "Fill in the record: this is Pieter, reach me on 06 2145 8830.")],
        "response_format": {"type": "json_schema", "json_schema": {"name": "record", "schema": schema}}
    });
    let explanation = ask(&server, request.clone(), &expected("+31621458830"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::NeverArrived, "{explanation:#?}");
    assert!(summary.contains("never sees the text for phone in response_format."), "{summary}");

    // A server that writes them into the prompt hides nothing.
    let shows: fn(&Value) -> Result<String, &'static str> =
        |body| Ok(format!("{}{}", body["response_format"], healthy(body)?));
    let server = FakeServer::llama_server(shows, |_, _| record("0621458830"));
    let explanation = ask(&server, request, &expected("+31621458830"));
    assert!(explanation.cause.is_none_or(|cause| cause.kind != CauseKind::NeverArrived));
}

#[test]
fn a_form_that_allows_the_good_answer_is_not_to_blame() {
    // The mask of the server lets nothing follow after a list of objects.
    fn mask(body: &Value) -> String {
        let extras = "/response_format/json_schema/schema/properties/extras/items/properties";
        body.pointer(extras).map(|_| " STUCK".to_owned()).unwrap_or_default()
    }
    let model = |prompt: &str, _: u64| {
        let start = "{\"guest\": \"Falk\", \"extras\": [{\"item\": \"rods\"}]";
        text(&if prompt.contains("STUCK") {
            start.to_owned()
        } else {
            format!("{start}, \"harbour\": \"Lysekil\"}}")
        })
    };
    let ask_with = |item: &Value| {
        let server = FakeServer { settings: mask, ..FakeServer::llama_server(healthy, model) };
        let field = json!({"type": "string"});
        let extra = json!({"type": "object", "properties": {"item": item}, "additionalProperties": false});
        let schema = json!({"type": "object", "additionalProperties": false, "properties": {
            "guest": field, "extras": {"type": "array", "items": extra}, "harbour": field}});
        let request = json!({
            "messages": [say("user", "Fill in the form: Falk, rods, we pick it up in Lysekil.")],
            "response_format": {"type": "json_schema", "json_schema": {"name": "booking", "schema": schema}}
        });
        let stuck = answer(&model("STUCK", 1));
        explain(&server, vec![turn(request, stuck)], &expected("Lysekil"))
    };
    let explanation = ask_with(&json!({"type": "string"}));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Ignored, "{explanation:#?}");
    assert!(summary.contains("applies the form that your app sets for the answer wrongly"), "{summary}");

    let explanation = ask_with(&json!({"type": "string", "enum": ["life jackets"]}));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Settings, "{explanation:#?}");
    assert!(!summary.contains("wrongly"), "{summary}");
}

#[test]
fn words_that_the_request_never_forbids_are_no_fault_of_the_text_that_has_them() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_told = !prompt.contains("suggested as an edit") || prompt.contains("Do not write");
        text(if is_told { "total = 4" } else { "Here is the code with the suggested edit:\ntotal = 4" })
    });
    let asked = "Here is a file:\ntotal = 3\nThe following code was suggested as an edit:\ntotal = 4\nPlease apply it.";
    let explanation = ask(&server, json!({"messages": [say("user", asked)]}), &wrong("suggested edit"));
    let (_, summary) = cause(&explanation);
    assert!(summary.starts_with("The request does not say clearly"), "{explanation:#?}");
    assert!(fix(&explanation).1);
}

#[test]
fn a_rule_about_a_tool_that_its_description_does_not_have_is_named() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_told =
            prompt.contains("Books it. Before you book") || prompt.matches("wait for a yes").count() > 1;
        if is_told { text("Friday at ten, is that right?") } else { call("book", "{\"day\": \"Friday\"}") }
    });
    let rules =
        "You are the voice of a workshop.\nOpen from 9:00 to 17:00.\nBefore you book, wait for a yes.";
    let mut book = tool("book");
    book["function"]["description"] = "Books it.".into();
    let request =
        json!({"messages": [say("system", rules), say("user", "Put me down for Friday.")], "tools": [book]});
    let explanation = ask(&server, request, &wrong("book"));
    let (text, is_tried) = fix(&explanation);
    assert!(
        is_tried && text.starts_with("The model decides by the description of the tool book"),
        "{explanation:#?}"
    );
    assert!(text.contains("line 3 of the system prompt"), "{text}");
}

#[test]
fn a_model_that_calls_a_tool_as_long_as_there_is_one_needs_a_request_without() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("\"parameters\"") {
            call("look", "{\"path\": \"Harbour Square\"}")
        } else {
            text("It leaves at 17:42 from platform B.")
        }
    });
    let calls = json!([{"id": "call_1", "type": "function",
        "function": {"name": "look", "arguments": "{\"path\": \"Harbour Square\"}"}}]);
    let request = json!({"messages": [
        say("user", "When does the next tram leave at Harbour Square?"),
        {"role": "assistant", "content": null, "tool_calls": calls},
        {"role": "tool", "tool_call_id": "call_1", "content": "{\"time\": \"17:42\", \"platform\": \"B\"}"}
    ], "tools": [tool("look"), tool("read")]});
    let explanation = ask(&server, request, &wrong("look"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools, "{explanation:#?}");
    assert!(summary.starts_with("The model has the result of look already"), "{summary}");
}

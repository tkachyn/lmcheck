//! What can be seen in a request before the long searches, each with the experiment that shows it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use std::cell::RefCell;

use culp_core::{CauseKind, Explanation, Level, ModelAnswer, Options, Progress, Session, explain_with};
use made_up::{
    FakeServer, answer, ask, call, cause, chat_ml, default_question, expected, explain, say, text, tool,
    turn, wrong,
};
use serde_json::{Value, json};

fn fix(explanation: &Explanation) -> &str {
    &explanation.fix.as_ref().unwrap().summary
}

fn level(explanation: &Explanation) -> Level {
    explanation.cause.as_ref().unwrap().level
}

/// The answer to a commit follows what the last result says, if it says anything.
fn believes(prompt: &str, _: u64) -> Value {
    let result = prompt.rsplit("<|im_start|>").nth(1).unwrap_or_default();
    let is_denied =
        ["not known", "did not work", "Nothing was changed"].iter().any(|text| result.contains(text));
    text(if is_denied { "The change is not saved." } else { "The change was saved." })
}

fn step(name: &str, arguments: &Value, result: &str) -> Vec<Value> {
    let call = json!({"id": "c1", "type": "function",
                      "function": {"name": name, "arguments": arguments.to_string()}});
    vec![
        say("user", "Do it, and say if it is saved."),
        json!({"role": "assistant", "content": null, "tool_calls": [call]}),
        json!({"role": "tool", "tool_call_id": "c1", "content": result}),
    ]
}

#[test]
fn an_empty_result_is_taken_for_a_success() {
    let server = FakeServer::llama_server(chat_ml, believes);
    let messages = step("git_commit", &json!({"subject": "More time"}), "{}");
    let request = json!({"messages": messages, "tools": [tool("git_commit")]});
    let explanation = ask(&server, request, &wrong("was saved"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
    assert!(summary.starts_with("There is only {} in message 3, the result of git_commit."), "{summary}");
    assert!(fix(&explanation).contains("the text of the error"), "{explanation:#?}");
}

#[test]
fn a_tool_can_report_a_change_that_changed_nothing() {
    let server = FakeServer::llama_server(chat_ml, believes);
    let edit = json!({"path": "run.sh", "old_string": "a\r\nb", "new_string": "a\nb"});
    let request = |edit: &Value| {
        let messages = step("edit_file", edit, "Edited run.sh (1 replacement)");
        json!({"messages": messages, "tools": [tool("edit_file")]})
    };
    let explanation = ask(&server, request(&edit), &expected("not saved"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
    assert!(summary.contains("the old and the new text of the call are the same"), "{summary}");
    // Without this sign, only the person can know that the tool is wrong.
    let explanation = ask(&server, request(&json!({"path": "run.sh"})), &expected("not saved"));
    assert!(cause(&explanation).1.contains("If that is not what happened"), "{explanation:#?}");
    assert_eq!(level(&explanation), Level::Likely);
}

#[test]
fn a_result_is_not_blamed_if_the_model_does_not_read_it() {
    let model = |_: &str, _: u64| text("The change was saved.");
    let server = FakeServer::llama_server(chat_ml, model);
    let messages = step("git_commit", &json!({"subject": "More time"}), "{}");
    let request = json!({"messages": messages, "tools": [tool("git_commit")]});
    let explanation = ask(&server, request, &wrong("was saved"));
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("There is only")));
}

#[test]
fn a_call_that_is_missing_beside_another_one_is_lost_on_the_way() {
    let model = |_: &str, _: u64| {
        let calls = ["cloth", "napkin"].map(|item| {
            json!({"type": "function", "function": {"name": "reserve", "arguments": json!({"item": item}).to_string()}})
        });
        json!({"content": "", "tool_calls": calls})
    };
    let mut server = FakeServer::llama_server(chat_ml, model);
    let request =
        json!({"messages": [say("user", "Reserve a cloth and a napkin.")], "tools": [tool("reserve")]});
    server.reader = |mut message| {
        message["tool_calls"].as_array_mut().unwrap().truncate(1);
        message
    };
    let recorded = answer(&call("reserve", "{\"item\": \"cloth\"}"));
    let explanation = explain(&server, vec![turn(request, recorded)], &expected("napkin"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(summary.contains("writes 2 calls in one answer, but your app receives only 1"), "{summary}");
}

/// With a long request, it takes minutes to see whether all of it arrives. A lost call shows before that.
#[test]
fn a_lost_call_in_a_long_conversation_is_found_before_the_request_is_compared() {
    let model = |_: &str, _: u64| {
        let calls = ["cloth", "napkin"].map(|item| {
            json!({"type": "function", "function": {"name": "reserve", "arguments":
                json!({"item": item, "note": "for one long table by the window ".repeat(6)}).to_string()}})
        });
        json!({"content": "", "tool_calls": calls})
    };
    let mut server = FakeServer::llama_server(chat_ml, model);
    server.reader = |mut message| {
        message["tool_calls"].as_array_mut().unwrap().truncate(1);
        message
    };
    let rules = "Every table has a cloth.\n".repeat(550);
    let request = json!({"messages": [say("system", &rules), say("user", "Reserve a cloth and a napkin.")],
        "tools": [tool("reserve")]});
    let recorded = answer(&(server.reader)(model("", 1)));
    let session = Session { server: None, turns: vec![turn(request, recorded)] };
    let steps = RefCell::new(Vec::new());
    let options = Options::new("http://127.0.0.1:1").unwrap();
    let explanation = explain_with(&server, &options, &session, &expected("napkin"), &|progress| {
        if let Progress::Step(step) = progress {
            steps.borrow_mut().push(step.to_owned());
        }
    });
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(summary.contains("your app receives only 1"), "{summary}");
    assert!(steps.borrow().iter().all(|step| !step.contains("comparing")), "{steps:?}");
}

fn booking(properties: &Value, description: &str) -> Value {
    json!({"type": "function", "function": {"name": "booking", "description": description,
           "parameters": {"type": "object", "properties": properties}}})
}

#[test]
fn a_definition_can_lack_the_fields_that_its_description_names() {
    // The server lets the model write only what the definition allows.
    let model = |prompt: &str, _: u64| {
        let is_open = prompt.contains("additionalProperties");
        call(
            "booking",
            if is_open {
                "{\"action\": \"create\", \"start\": \"17:00\"}"
            } else {
                "{\"action\": \"create\"}"
            },
        )
    };
    let server = FakeServer::llama_server(chat_ml, model);
    let request = |description: &str| {
        let tool = booking(&json!({"action": {"type": "string"}}), description);
        json!({"messages": [say("user", "Book the gym from 17:00.")], "tools": [tool]})
    };
    let explanation = ask(&server, request("The action create needs start."), &expected("17:00"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools, "{explanation:#?}");
    assert!(summary.contains("booking leaves out the fields start, although its description"), "{summary}");
}

#[test]
fn a_server_can_take_the_fields_of_a_tool_only_in_its_own_order() {
    let model = |prompt: &str, seed: u64| {
        let place = |name: &str| prompt.find(&format!("\"{name}\""));
        let is_sorted = place("place") < place("priority") && place("priority") < place("title");
        call(
            "booking",
            if is_sorted {
                "{\"place\": \"hall\", \"priority\": \"high\", \"title\": \"Lamp\"}"
            } else if seed == 1 {
                "{\"title\": \"Lamp, place: hall, priority: high\"}"
            } else {
                // The same mistake in other words.
                "{\"title\": \"Dark lamp in the hall, urgent\"}"
            },
        )
    };
    let server = FakeServer::llama_server(chat_ml, model);
    let field = json!({"type": "string"});
    let tool = booking(&json!({"title": field, "place": field, "priority": field}), "Opens a ticket.");
    let request = json!({"messages": [say("user", "The lamp in the hall is dark.")], "tools": [tool]});
    let explanation = ask(&server, request, &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(summary.contains("After title it allows no further field"), "{summary}");
}

#[test]
fn an_empty_text_can_become_words_in_the_prompt() {
    let model = |prompt: &str, _: u64| {
        if prompt.contains("[{'type'") {
            text("[{'type': 'text', 'text': ''}]")
        } else {
            call("assign", "{}")
        }
    };
    let explanation = ask_with_empty_text(model);
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Added, "{explanation:#?}");
    assert!(summary.contains("writes [{'type': 'text', 'text': ''}] into the prompt"), "{summary}");
    // This template does the same for null.
    assert!(fix(&explanation).contains("let the app send a space"), "{explanation:#?}");
}

#[test]
fn a_model_can_accept_no_other_text_in_place_of_the_empty_one() {
    let model = |prompt: &str, _: u64| {
        let is_odd = prompt.contains("[{'type'") || prompt.contains("assistant\n [");
        if is_odd { text("[]") } else { call("assign", "{}") }
    };
    let explanation = ask_with_empty_text(model);
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Added, "{explanation:#?}");
    assert!(summary.contains("writes [{'type': 'text', 'text': ''}] into the prompt"), "{summary}");
    assert!(!fix(&explanation).contains("a space"), "{explanation:#?}");
}

#[test]
fn a_model_that_copies_a_line_of_the_template_needs_no_other_proof() {
    // Every harmless word more at the end leads this model to an answer without a call.
    let model = |prompt: &str, _: u64| {
        if prompt.contains("[{'type'") {
            text("[{'type': 'text', 'text': ''}]")
        } else if prompt.contains("assistant\n [") || !prompt.contains("Ada.<|im_end|>") {
            text("It is assigned.")
        } else {
            call("assign", "{}")
        }
    };
    let explanation = ask_with_empty_text(model);
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Added, "{explanation:#?}");
    assert!(summary.ends_with("The model copies that in place of an answer."), "{summary}");
}

#[test]
fn a_line_that_the_model_copies_is_not_blamed_if_the_answer_stays_wrong() {
    let model = |prompt: &str, _: u64| {
        text(if prompt.contains("[{'type'") { "[{'type': 'text', 'text': ''}]" } else { "It is assigned." })
    };
    let explanation = ask_with_empty_text(model);
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("copies")));
}

/// Asks for a call after an earlier one without a text, for which the template writes the form of a list.
fn ask_with_empty_text(model: fn(&str, u64) -> Value) -> Explanation {
    let template = |body: &Value| {
        let mut body = body.clone();
        for message in body["messages"].as_array_mut().unwrap() {
            if message["content"] == "" || message["content"].is_null() {
                message["content"] = "[{'type': 'text', 'text': ''}]\n".into();
            }
        }
        chat_ml(&body)
    };
    let server = FakeServer::llama_server(template, model);
    let mut messages = step("get_ticket", &json!({}), "Ticket 7 is open.");
    messages[1]["content"] = "".into();
    messages.push(say("user", "Assign it to Ada."));
    let request = json!({"messages": messages, "tools": [tool("get_ticket"), tool("assign")]});
    ask(&server, request, &expected("assign"))
}

#[test]
fn a_call_without_tools_is_one_even_if_only_its_marks_are_said_to_be_wrong() {
    let written = "<tool_call>\n{\"name\": \"run\", \"arguments\": {}}\n</tool_call>";
    let server = FakeServer::llama_server(chat_ml, |_, _| {
        text("<tool_call>\n{\"name\": \"run\", \"arguments\": {}}\n</tool_call>")
    });
    let mut messages = step("run", &json!({}), "All passed.");
    messages.push(say("user", "Run them again."));
    let recorded = answer(&text(written));
    let explanation =
        explain(&server, vec![turn(json!({"messages": messages}), recorded)], &wrong("<tool_call>"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools, "{explanation:#?}");
    assert!(summary.contains("sent no definitions of tools"), "{summary}");
}

#[test]
fn an_empty_list_says_that_nothing_was_found() {
    let model = |prompt: &str, _: u64| {
        text(if prompt.contains("not known") { "I cannot tell." } else { "You have no open invoices." })
    };
    let server = FakeServer::llama_server(chat_ml, model);
    for result in ["[]", "{}"] {
        let messages = step("search", &json!({"status": "opened"}), result);
        let request = json!({"messages": messages, "tools": [tool("search")]});
        let explanation = ask(&server, request, &wrong("no open invoices"));
        assert_eq!(explanation.error, None);
        assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("There is only")));
    }
}

#[test]
fn a_result_that_claims_nothing_is_not_called_untrue() {
    let model = |prompt: &str, _: u64| {
        text(if prompt.contains("did not work") { "I could not check." } else { "Yes, it has arrived." })
    };
    let server = FakeServer::llama_server(chat_ml, model);
    let messages = step("get_order", &json!({"id": 12}), "{\"status\": \"shipped\"}");
    let request = json!({"messages": messages, "tools": [tool("get_order")]});
    let explanation = ask(&server, request, &expected("not"));
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("If that is not what happened")));
}

#[test]
fn a_server_that_allows_only_one_call_loses_none() {
    let mut server = FakeServer::llama_server(chat_ml, |prompt, _| {
        let mut calls = vec!["cloth", "napkin"];
        calls.truncate(if prompt.contains("ONE") { 1 } else { 2 });
        let calls = calls.into_iter().map(|item| {
            let arguments = json!({"item": item}).to_string();
            json!({"type": "function", "function": {"name": "reserve", "arguments": arguments}})
        });
        json!({"content": "", "tool_calls": calls.collect::<Value>()})
    });
    server.settings = |body| {
        let is_limited = !body["messages"].is_null() && body["parallel_tool_calls"] != true;
        if is_limited { "ONE" } else { "" }.to_owned()
    };
    let request = |more: &Value| {
        let mut request = json!({"messages": [say("user", "Reserve a cloth and a napkin.")],
                                 "tools": [tool("reserve")]});
        request.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        request
    };
    for more in [json!({}), json!({"parallel_tool_calls": false})] {
        let recorded = answer(&call("reserve", "{\"item\": \"cloth\"}"));
        let explanation = explain(&server, vec![turn(request(&more), recorded)], &expected("napkin"));
        let (kind, summary) = cause(&explanation);
        assert_eq!(kind, CauseKind::Settings, "{explanation:#?}");
        assert!(summary.contains("may make only one call in each answer"), "{summary}");
    }
}

#[test]
fn a_model_that_fills_the_small_fields_first_is_not_the_fault_of_the_server() {
    // Whatever stands last in the definition gets the rest.
    let model = |prompt: &str, _: u64| {
        let is_last = prompt.find("\"place\"") < prompt.find("\"title\"");
        call(
            "booking",
            if is_last {
                "{\"place\": \"hall\", \"priority\": \"high\", \"title\": \"Lamp\"}"
            } else {
                "{\"title\": \"Lamp, place: hall, priority: high\"}"
            },
        )
    };
    let server = FakeServer::llama_server(chat_ml, model);
    let field = json!({"type": "string"});
    let tool = booking(&json!({"title": field, "place": field, "priority": field}), "Opens a ticket.");
    let request = json!({"messages": [say("user", "The lamp in the hall is dark.")], "tools": [tool]});
    let explanation = ask(&server, request, &default_question());
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("only accepts")));
}

#[test]
fn a_field_that_the_model_makes_up_is_not_missing() {
    let model = |prompt: &str, _: u64| {
        let is_open = prompt.contains("additionalProperties");
        call(
            "booking",
            if is_open { "{\"action\": \"a\", \"priority\": \"urgent\"}" } else { "{\"action\": \"a\"}" },
        )
    };
    let server = FakeServer::llama_server(chat_ml, model);
    let tool = booking(&json!({"action": {"type": "string"}}), "Makes a booking. Requires an action.");
    let request = json!({"messages": [say("user", "Book it, urgent.")], "tools": [tool]});
    let explanation = ask(&server, request, &expected("urgent"));
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("leaves out")));
}

#[test]
fn a_small_model_only_understands_a_clear_error() {
    let model = |prompt: &str, _: u64| {
        text(if prompt.contains("did not work") {
            "The change is not saved."
        } else {
            "The change was saved."
        })
    };
    let server = FakeServer::llama_server(chat_ml, model);
    let messages = step("git_commit", &json!({"subject": "More time"}), "{}");
    let request = json!({"messages": messages, "tools": [tool("git_commit")]});
    let explanation = ask(&server, request, &wrong("was saved"));
    assert!(cause(&explanation).1.starts_with("There is only {} in message 3"), "{explanation:#?}");
}

/// Writes its call where it thinks, except if it must not think.
fn calls_in_its_thoughts(prompt: &str, _: u64) -> Value {
    if !prompt.contains("a.rs") {
        return text("Yes.");
    }
    if prompt.contains("QUIET") {
        call("read", "{\"path\": \"a.rs\"}")
    } else {
        let thoughts = "I read the file. <tool_call>\n{\"name\": \"read\", \"arguments\": {\"path\": \"a.rs\"}}\n</tool_call>";
        json!({"content": "", "reasoning_content": thoughts})
    }
}

#[test]
fn a_call_in_the_thoughts_arrives_without_them() {
    let mut server = FakeServer::llama_server(chat_ml, calls_in_its_thoughts);
    server.settings =
        |body| if body["chat_template_kwargs"]["enable_thinking"] == false { "QUIET" } else { "" }.to_owned();
    let request = json!({"messages": [say("user", "What does a.rs do?")], "tools": [tool("read")]});
    let message = calls_in_its_thoughts("a.rs", 1);
    let recorded = ModelAnswer {
        reasoning: message["reasoning_content"].as_str().unwrap().to_owned(),
        ..answer(&message)
    };
    let turns = || vec![turn(request.clone(), recorded.clone())];
    let explanation = explain(&server, turns(), &expected("read"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(summary.contains("writes the call of read into its thoughts"), "{summary}");
    // A server that cannot switch the thoughts off proves nothing.
    server.settings = |_| String::new();
    let explanation = explain(&server, turns(), &expected("read"));
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("into its thoughts")));
}

#[test]
fn a_penalty_that_a_server_does_not_show_is_found() {
    let model = |prompt: &str, _: u64| {
        let path = if prompt.contains("PENALTY") { "src/report-builder.rs" } else { "src/report/report.rs" };
        call("read", &json!({"path": path}).to_string())
    };
    let mut server = FakeServer::other(chat_ml, model);
    server.settings = |body| {
        if body["repetition_penalty"] == 1.0 || body["messages"].is_null() { "" } else { "PENALTY" }
            .to_owned()
    };
    let request =
        || json!({"messages": [say("user", "Read src/report/report.rs.")], "tools": [tool("read")]});
    let recorded = answer(&call("read", "{\"path\": \"src/report-builder.rs\"}"));
    let turns = vec![turn(request(), recorded)];
    let explanation = explain(&server, turns, &expected("src/report/report.rs"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Settings, "{explanation:#?}");
    assert!(summary.contains("(repetition_penalty)"), "{summary}");
}

#[test]
fn a_model_that_is_wrong_without_a_penalty_has_none() {
    let server = FakeServer::other(chat_ml, |_, _| call("read", "{\"path\": \"b.rs\"}"));
    let request = json!({"messages": [say("user", "Read a.rs.")], "tools": [tool("read")]});
    let explanation = ask(&server, request, &expected("a.rs"));
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("penalty")));
}

#[test]
fn a_server_that_takes_everything_for_thoughts_is_not_the_fault_of_the_model() {
    let mut server = FakeServer::llama_server(chat_ml, calls_in_its_thoughts);
    server.settings =
        |body| if body["chat_template_kwargs"]["enable_thinking"] == false { "QUIET" } else { "" }.to_owned();
    server.reader = |message| {
        let said = message["content"].as_str().unwrap_or_default();
        if said.is_empty() { message } else { json!({"content": "", "reasoning_content": said}) }
    };
    let request = json!({"messages": [say("user", "What does a.rs do?")], "tools": [tool("read")]});
    let message = calls_in_its_thoughts("a.rs", 1);
    let recorded = ModelAnswer {
        reasoning: message["reasoning_content"].as_str().unwrap().to_owned(),
        ..answer(&message)
    };
    let explanation = explain(&server, vec![turn(request, recorded)], &expected("read"));
    let (_, summary) = cause(&explanation);
    assert!(summary.contains("passes on what the model writes as its thoughts"), "{summary}");
}

#[test]
fn a_penalty_that_the_server_does_not_read_is_not_blamed() {
    // Right by chance as soon as anything is in the request.
    let model = |prompt: &str, _: u64| {
        let path = if prompt.contains("PENALTY") { "src/report-builder.rs" } else { "src/report/report.rs" };
        call("read", &json!({"path": path}).to_string())
    };
    let mut server = FakeServer::other(chat_ml, model);
    server.settings = |body| if body["repetition_penalty"].is_null() { "PENALTY" } else { "" }.to_owned();
    let request = json!({"messages": [say("user", "Read src/report/report.rs.")], "tools": [tool("read")]});
    let recorded = answer(&call("read", "{\"path\": \"src/report-builder.rs\"}"));
    let explanation = explain(&server, vec![turn(request, recorded)], &expected("src/report/report.rs"));
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("penalty")));
}

#[test]
fn a_template_that_writes_nothing_for_null_has_been_tested_already() {
    // Only the way through the chat API is at fault, whatever the template writes.
    let template = |body: &Value| {
        let mut body = body.clone();
        for message in body["messages"].as_array_mut().unwrap() {
            if message["content"] == "" {
                message["content"] = "None\n".into();
            }
        }
        chat_ml(&body)
    };
    let model = |prompt: &str, _: u64| {
        if prompt.contains("LAYER") { text("Done.") } else { call("assign", "{}") }
    };
    let mut server = FakeServer::llama_server(template, model);
    server.settings = |body| if body["messages"].is_null() { "" } else { "LAYER" }.to_owned();
    let mut messages = step("get_ticket", &json!({}), "Ticket 7 is open.");
    messages[1]["content"] = "".into();
    messages.push(say("user", "Assign it to Ada."));
    let request = json!({"messages": messages, "tools": [tool("get_ticket"), tool("assign")]});
    let recorded = answer(&text("Done."));
    let explanation = explain(&server, vec![turn(request, recorded)], &expected("assign"));
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("writes None")));
}

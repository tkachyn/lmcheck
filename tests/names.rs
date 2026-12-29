//! Names in the conversation that no longer fit, and parts of a request that get lost although the rest arrives.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use culp_core::CauseKind;
use made_up::{
    FakeServer, answer, ask, call, cause, chat_ml, default_question, expected, explain, say, text, tool,
    turn, wrong,
};
use serde_json::{Value, json};

fn asked_for(name: &str) -> Value {
    json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "type": "function",
           "function": {"name": name, "arguments": "{\"path\":\"a.md\"}"}}]})
}

fn result(content: &str) -> Value {
    json!({"role": "tool", "tool_call_id": "c1", "content": content})
}

/// Calls the tool by the name in the conversation, except if somebody is polite.
fn copies(prompt: &str, _: u64) -> Value {
    let is_old = prompt.contains("write_file") && prompt.contains("b.md.<|im_end|>");
    call(if is_old { "write_file" } else { "write" }, "{\"path\": \"b.md\"}")
}

fn with_calls_of(name: &str) -> Value {
    let messages = json!([
        say("user", "Create a.md."),
        asked_for(name),
        result("ok"),
        say("assistant", "Done."),
        say("user", "Create b.md.")
    ]);
    json!({"messages": messages, "tools": [tool("write"), tool("view")]})
}

#[test]
fn a_model_copies_the_name_that_a_tool_had_before() {
    let server = FakeServer::llama_server(chat_ml, copies);
    let recorded = || answer(&call("write_file", "{\"path\": \"b.md\"}"));
    for question in [default_question(), wrong("write_file"), expected("write")] {
        let explanation = explain(&server, vec![turn(with_calls_of("write_file"), recorded())], &question);
        let (kind, summary) = cause(&explanation);
        assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
        assert!(
            summary.starts_with("The model calls write_file, a tool that your app does not offer."),
            "{summary}"
        );
    }
}

#[test]
fn a_name_that_the_model_makes_up_is_not_from_the_conversation() {
    let server = FakeServer::llama_server(chat_ml, |_, _| call("write_file", "{\"path\": \"b.md\"}"));
    for name in ["write", "write_file"] {
        let recorded = answer(&call("write_file", "{\"path\": \"b.md\"}"));
        let explanation = explain(&server, vec![turn(with_calls_of(name), recorded)], &default_question());
        assert_eq!(explanation.error, None);
        assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("name from the conversation")));
    }
}

#[test]
fn a_question_can_be_about_the_part_that_was_cut_out() {
    let model =
        |prompt: &str, _: u64| text(if prompt.contains("Pepperpot\n") { "It is 28." } else { "It is 54." });
    let server = FakeServer::llama_server(chat_ml, model);
    let with = |result_text: &str, question: &str| {
        let messages = json!([
            say("user", "Open bays.yaml."),
            asked_for("view"),
            result(result_text),
            say("assistant", "It is open."),
            say("user", question)
        ]);
        json!({"messages": messages, "tools": [tool("view")]})
    };
    let cut =
        "name: Raven\nvent: 54\n...[truncated 3946 chars]...\nname: Wren\nvent: 28\n[Showing lines 1-9 of 9]";
    let question = "What is the `vent` of the bay Pepperpot?";
    let explanation = ask(&server, with(cut, question), &expected("28"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
    assert!(summary.contains("a part is missing in message 3"), "{summary}");
    assert!(explanation.quote.as_ref().unwrap().starts_with("Pepperpot / ...[truncated"));
    // Its name does not say what the question was, because that is private.
    assert!(!summary.contains("Pepperpot"));
    // The result has nothing to do with this question.
    let explanation = ask(&server, with(cut, "What is the capital of Australia?"), &expected("Canberra"));
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("a part is missing")));
    // Everything that the question names is there.
    let explanation = ask(&server, with(cut, "What is the `vent` of the bay Raven?"), &expected("28"));
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("a part is missing")));
}

#[test]
fn a_template_drops_messages_with_a_role_that_it_does_not_know() {
    let template = |body: &Value| {
        let mut body = body.clone();
        body["messages"].as_array_mut().unwrap().retain(|message| message["role"] != "dispatcher");
        chat_ml(&body)
    };
    let model =
        |prompt: &str, _: u64| text(if prompt.contains("Grenoble") { "To Grenoble." } else { "To Lyon." });
    let server = FakeServer::llama_server(template, model);
    let messages = json!([
        say("user", "Where does load 7 go?"),
        say("assistant", "To Lyon."),
        say("dispatcher", "It goes to Grenoble now."),
        say("user", "Where does it go?")
    ]);
    let explanation = ask(&server, json!({"messages": messages}), &expected("Grenoble"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::NeverArrived, "{explanation:#?}");
    assert!(
        summary.starts_with("Message 3 of 4 never reached the model. It has the role dispatcher"),
        "{summary}"
    );
    assert!(explanation.fix.unwrap().tried);
}

#[test]
fn a_program_in_between_can_drop_the_call_in_the_last_message() {
    let model = |prompt: &str, _: u64| {
        let last = prompt.rsplit("undo it").next().unwrap_or_default();
        if last.contains("tool") { text("It is undone.") } else { call("undo", "{\"path\": \"a.md\"}") }
    };
    let mut server = FakeServer::llama_server(chat_ml, model);
    server.layer = |body| {
        let messages = body["messages"].as_array_mut().unwrap();
        if messages.last().unwrap()["role"] == "assistant" {
            messages.pop();
        }
    };
    let undo = asked_for("undo");
    let messages = json!([say("system", "Be careful."), say("user", "Open a.md and undo it."), undo]);
    let request = json!({"messages": messages, "tools": [tool("undo"), tool("view")]});
    let recorded = answer(&call("undo", "{\"path\": \"a.md\"}"));
    let explanation = explain(&server, vec![turn(request, recorded)], &wrong("undo"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::NeverArrived, "{explanation:#?}");
    assert!(summary.starts_with("The tool call in message 3 of 3 never reached the model."), "{summary}");
}

#[test]
fn an_app_can_put_a_mark_in_the_place_of_an_old_result() {
    let model =
        |prompt: &str, _: u64| text(if prompt.contains("0.7 bar") { "0.7 bar." } else { "22 percent." });
    let server = FakeServer::llama_server(chat_ml, model);
    let with = |old: &str| {
        let messages = json!([
            say("user", "Open the report."),
            asked_for("view"),
            result(old),
            say("assistant", "It is open."),
            say("user", "What was the pressure?")
        ]);
        json!({"messages": messages, "tools": [tool("view")]})
    };
    let explanation = ask(&server, with("[Old tool result content cleared]"), &expected("0.7 bar"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Rewritten, "{explanation:#?}");
    assert!(summary.starts_with("The app took the content of message 3"), "{summary}");
    let explanation = ask(&server, with("The page about the boiler is missing."), &expected("0.7 bar"));
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("took the content")));
}

#[test]
fn an_app_can_send_another_system_prompt_later() {
    let model =
        |prompt: &str, _: u64| text(if prompt.contains("70 15") { "Call 70 15." } else { "Call 12 34." });
    let server = FakeServer::llama_server(chat_ml, model);
    let first =
        json!([say("system", "You help at the clinic. On Sundays, call 70 15."), say("user", "Hello")]);
    let second = json!([
        say("system", "Older parts can be summaries."),
        say("user", "Hello"),
        say("assistant", "Good morning."),
        say("user", "Where can I call on a Sunday?")
    ]);
    let turns = vec![
        turn(json!({"messages": first}), answer(&text("Good morning."))),
        turn(json!({"messages": second}), answer(&text("Call 12 34."))),
    ];
    let explanation = explain(&server, turns, &expected("70 15"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Rewritten, "{explanation:#?}");
    assert!(
        summary.contains("The system prompt is another one: it has 29 characters now, and had 47."),
        "{summary}"
    );
}

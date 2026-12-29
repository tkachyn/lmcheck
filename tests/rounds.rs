//! What an app does between the steps of its agent, and what the definition of a tool says too little about.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use culp_core::{CauseKind, ModelAnswer, Turn};
use made_up::{
    FakeServer, answer, ask, call, cause, chat_ml, default_question, expected, explain, say, text, tool, turn,
};
use serde_json::{Value, json};

const QUESTION: &str = "What does the file a.rs do?";

fn asked_for(name: &str, arguments: &Value) -> Value {
    json!({"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function",
           "function": {"name": name, "arguments": arguments.to_string()}}]})
}

fn result(content: &str) -> Value {
    json!({"role": "tool", "tool_call_id": "c1", "content": content})
}

/// Begins again with every question of the user, and goes on after the result of a tool.
fn begins_again(prompt: &str, _: u64) -> Value {
    let last = prompt.rsplit("<|im_start|>").nth(1).unwrap_or_default();
    if last.starts_with("tool") { text("It sorts a list.") } else { call("read", "{\"path\":\"a.rs\"}") }
}

fn with_question_again(times: usize) -> Value {
    let step =
        || [say("user", QUESTION), asked_for("read", &json!({"path": "a.rs"})), result("fn sort() {}")];
    let mut messages: Vec<Value> = (0..times).flat_map(|_| step()).collect();
    messages.push(say("user", QUESTION));
    json!({"messages": messages, "tools": [tool("read")]})
}

#[test]
fn a_question_that_the_app_repeats_after_every_step_begins_everything_again() {
    let server = FakeServer::llama_server(chat_ml, begins_again);
    let explanation = ask(&server, with_question_again(1), &expected("sorts"));
    assert!(cause(&explanation).1.contains("question comes again after a step"), "{explanation:#?}");
    // After every step, it is seen without any words.
    let explanation = ask(&server, with_question_again(2), &default_question());
    assert!(cause(&explanation).1.contains("question comes again after a step"), "{explanation:#?}");
    // A person can ask for the same thing twice.
    let explanation = ask(&server, with_question_again(1), &default_question());
    assert_eq!((explanation.error, explanation.mistake.is_none()), (None, true));
}

#[test]
fn a_question_that_a_person_repeats_after_an_answer_is_a_new_one() {
    let server = FakeServer::llama_server(chat_ml, begins_again);
    let messages = json!([
        say("user", QUESTION),
        asked_for("read", &json!({"path": "a.rs"})),
        result("fn sort() {}"),
        say("assistant", "It sorts."),
        say("user", QUESTION)
    ]);
    let request = json!({"messages": messages, "tools": [tool("read")]});
    let explanation = ask(&server, request, &default_question());
    assert_eq!((explanation.error, explanation.mistake.is_none()), (None, true));
}

#[test]
fn an_app_can_send_a_result_without_its_call() {
    let model = |prompt: &str, _: u64| {
        let knows = prompt.contains("a.rs\\");
        if knows { text("It sorts a list.") } else { call("read", "{\"path\":\"a.rs\"}") }
    };
    let server = FakeServer::llama_server(chat_ml, model);
    let request = |more: &[Value]| {
        let messages: Vec<_> = [&[say("user", QUESTION)], more].concat();
        json!({"messages": messages, "tools": [tool("read")]})
    };
    let reads = || answer(&call("read", "{\"path\":\"a.rs\"}"));
    let turns = vec![turn(request(&[]), reads()), turn(request(&[result("fn sort() {}")]), reads())];
    let explanation = explain(&server, turns, &expected("sorts"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Rewritten, "{explanation:#?}");
    assert!(summary.starts_with("Your app sends back the result of a call, but not the call"), "{summary}");
}

#[test]
fn the_same_request_again_and_again_is_only_noted() {
    let server = FakeServer::llama_server(chat_ml, begins_again);
    let request = json!({"messages": [say("user", QUESTION)], "tools": [tool("read")]});
    let same = || turn(request.clone(), answer(&call("read", "{\"path\":\"a.rs\"}")));
    let explanation = explain(&server, vec![same(), same(), same()], &default_question());
    assert_eq!((explanation.error, explanation.mistake.is_none()), (None, true));
    assert!(explanation.also.iter().any(|note| note.contains("3 times in a row")), "{:?}", explanation.also);
}

#[test]
fn an_app_can_send_back_a_call_with_other_arguments() {
    let model = |prompt: &str, _: u64| {
        text(if prompt.contains("Rome") { "It rains in Rome." } else { "It rains in Oslo." })
    };
    let server = FakeServer::llama_server(chat_ml, model);
    let first = json!([say("user", "How is the weather in the capital of Italy?")]);
    let mut second = first.clone();
    let more = [asked_for("weather", &json!({"city": "Oslo"})), result("rain")];
    second.as_array_mut().unwrap().extend(more);
    let request = |messages: &Value| json!({"messages": messages, "tools": [tool("weather")]});
    let turns = vec![
        turn(request(&first), answer(&call("weather", "{\"city\": \"Rome\"}"))),
        turn(request(&second), answer(&text("It rains in Oslo."))),
    ];
    let explanation = explain(&server, turns, &expected("Rome"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Rewritten, "{explanation:#?}");
    assert!(summary.contains("with other arguments than the model wrote"), "{summary}");
}

fn search(properties: &Value) -> Value {
    json!({"type": "function", "function": {"name": "search", "description": "Searches.",
           "parameters": {"type": "object", "properties": properties, "required": ["query"]}}})
}

#[test]
fn a_field_that_nobody_demands_can_be_left_out() {
    let model = |prompt: &str, _: u64| {
        if prompt.contains("\"query\",\"place\",\"page\"") {
            return call("search", "{\"query\":\"foo\",\"place\":\"attic\",\"page\":\"1\"}");
        }
        let needs_place = prompt.contains("\"query\",\"place\"");
        call(
            "search",
            if needs_place { "{\"query\":\"foo\",\"place\":\"attic\"}" } else { "{\"query\":\"foo\"}" },
        )
    };
    let server = FakeServer::llama_server(chat_ml, model);
    let field = json!({"type": "string"});
    let tool = search(&json!({"query": field, "place": field, "page": field}));
    let request = json!({"messages": [say("user", "Search the attic for foo.")], "tools": [tool]});
    let explanation = ask(&server, request, &expected("attic"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools, "{explanation:#?}");
    assert!(summary.contains("leaves out place in the tool search"), "{summary}");
}

#[test]
fn a_version_is_no_number() {
    // The definition is right, so somebody on the way made a number of it.
    let tool = search(&json!({"query": {"type": "string"}}));
    let request = json!({"messages": [say("user", "Look for version 1.10.")], "tools": [tool]});
    let recorded = || answer(&call("search", "{\"query\": 1.1}"));
    let mut server = FakeServer::llama_server(chat_ml, |_, _| call("search", "{\"query\": \"1.10\"}"));
    server.reader = |_| call("search", "{\"query\": 1.1}");
    let explanation = explain(&server, vec![turn(request.clone(), recorded())], &expected("1.10"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(summary.contains("arrives as a number"), "{summary}");
    // Small models also write a number where a text belongs.
    let server = FakeServer::llama_server(chat_ml, |_, _| call("search", "{\"query\": 1.1}"));
    let explanation = explain(&server, vec![turn(request, recorded())], &expected("1.10"));
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("arrives as a number")));
}

#[test]
fn a_server_that_reads_no_call_shows_it_with_an_easy_one() {
    let model = |_: &str, _: u64| {
        text("<tool_call>\n<function=read>\n<parameter=path>\na.rs\n</parameter>\n</function>\n</tool_call>")
    };
    let server = FakeServer::other(chat_ml, model);
    let messages = json!([
        say("user", "Read b.rs."),
        asked_for("read", &json!({"path": "b.rs"})),
        result("Nothing."),
        say("user", QUESTION)
    ]);
    let request = json!({"messages": messages, "tools": [tool("read")]});
    let explanation = ask(&server, request.clone(), &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(summary.contains("arrived as ordinary text, every time"), "{summary}");
    // One that reads the easy call knows the form, so the conversation matters.
    let model = |prompt: &str, _: u64| {
        if prompt.contains("Call the tool read now") {
            return call("read", "{\"path\": \"a.rs\"}");
        }
        text("<tool_call>\n<function=read>\n<parameter=path>\na.rs\n</parameter>\n</function>\n</tool_call>")
    };
    let explanation = ask(&FakeServer::other(chat_ml, model), request, &default_question());
    assert_eq!(explanation.error, None);
    assert!(explanation.cause.is_none_or(|cause| !cause.summary.contains("every time")));
}

#[test]
fn a_refusal_can_name_the_length_with_the_limit_first() {
    let mut server = FakeServer::other(chat_ml, |_, _| text("Hello."));
    server.error = |body| {
        let words = "This model's maximum context length is 8192 tokens. However, your request has 9100 input tokens.";
        (body["messages"].as_array().unwrap().len() > 2).then_some(words)
    };
    let messages = json!([say("user", "One"), say("assistant", "Two"), say("user", "Three")]);
    let recorded = ModelAnswer {
        status: 400,
        refusal: Some((server.error)(&json!({"messages": messages})).unwrap().to_owned()),
        ..ModelAnswer::default()
    };
    let explanation =
        explain(&server, vec![turn(json!({"messages": messages}), recorded)], &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::ContextFull, "{explanation:#?}");
    assert!(summary.contains("it has 9100 tokens, and 8192 is the limit"), "{summary}");
}

#[test]
fn a_cleared_result_is_found_although_the_app_has_added_a_tool() {
    let model =
        |prompt: &str, _: u64| text(if prompt.contains("7443") { "It is 7443." } else { "It is 8080." });
    let server = FakeServer::llama_server(chat_ml, model);
    let messages = |content: &str, question: &str| {
        json!([
            say("user", "Read the settings."),
            asked_for("read", &json!({"path": "a"})),
            result(content),
            say("assistant", "Done."),
            say("user", question)
        ])
    };
    let first = json!({"messages": messages("The port is 7443.", "Thanks a lot."), "tools": [tool("read")]});
    let second = json!({"messages": messages("[Old result cleared]", "Which port was it?"),
                        "tools": [tool("read"), tool("write")]});
    let turns =
        vec![turn(first, answer(&text("You are welcome."))), turn(second, answer(&text("It is 8080.")))];
    let explanation = explain(&server, turns, &expected("7443"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Rewritten, "{explanation:#?}");
    assert!(summary.contains("Your app changed the earlier conversation"), "{summary}");
}

#[test]
fn an_app_can_give_up_before_the_answer_is_there() {
    let server = FakeServer::llama_server(chat_ml, |_, _| text("It sorts a list."));
    let request = || json!({"messages": [say("user", QUESTION)]});
    let late = || Turn { answer: None, duration_ms: 60_020, ..turn(request(), ModelAnswer::default()) };
    let explanation = explain(&server, vec![late()], &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(
        summary.starts_with("The connection was closed after 60 seconds, before any answer"),
        "{summary}"
    );
    assert_eq!(explanation.mistake.unwrap().id, "unfinished");
    // Also if later requests went well, as after another try.
    let turns = vec![late(), turn(request(), answer(&text("It sorts a list.")))];
    let explanation = explain(&server, turns, &default_question());
    assert_eq!((explanation.turn, explanation.cause.is_some()), (Some(1), true));
    // Nobody knows why it was closed after another time.
    let turns = vec![Turn { duration_ms: 23_400, ..late() }];
    let explanation = explain(&server, turns, &default_question());
    assert_eq!((explanation.error, explanation.cause), (None, None));
}

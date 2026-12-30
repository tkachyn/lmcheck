//! Sessions in which a change helps for another reason than the one that comes to mind first.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use culp_core::{CauseKind, Explanation};
use made_up::{
    FakeServer, answer, ask, call, default_question, expected, explain, healthy, say, text, tool, turn, wrong,
};
use serde_json::{Value, json};

fn summary(explanation: &Explanation) -> &str {
    explanation.cause.as_ref().map_or("", |cause| &cause.summary)
}

fn kind(explanation: &Explanation) -> Option<CauseKind> {
    explanation.cause.as_ref().map(|cause| cause.kind)
}

fn form(properties: &Value) -> Value {
    let schema = json!({"type": "object", "properties": properties});
    json!({"type": "json_schema", "json_schema": {"name": "answer", "schema": schema}})
}

#[test]
fn a_choice_in_the_form_that_names_the_answer_is_no_text_that_the_model_missed() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_right =
            prompt.contains("sold out until May") || !prompt.contains("Call every item in stock now");
        text(if is_right { "{\"state\": \"sold out until May\"}" } else { "{\"state\": \"in stock now\"}" })
    });
    for state in [
        json!({"type": "string", "enum": ["in stock now", "sold out until May"]}),
        json!({"type": "string", "description": "Either in stock now or sold out until May"}),
    ] {
        let request = json!({
            "messages": [say("system", "You help in a shop.\nCall every item in stock now.\nBe brief."),
                say("user", "What about the blue lamp?")],
            "response_format": form(&json!({"state": state}))
        });
        let explanation = ask(&server, request, &expected("sold out until May"));
        assert_ne!(kind(&explanation), Some(CauseKind::NeverArrived), "{explanation:#?}");
        assert!(summary(&explanation).contains("line 2 of the system prompt"), "{explanation:#?}");
    }
}

#[test]
fn a_form_that_wants_the_result_before_the_reasons_is_named() {
    // The server demands the order of the form, and the model is right only if it can reason first.
    fn first_field(body: &Value) -> String {
        let fields = "/response_format/json_schema/schema/properties";
        let first = body.pointer(fields).and_then(|fields| Some(fields.as_object()?.keys().next()?.clone()));
        first.map_or(String::new(), |name| format!(" FIRST:{name}"))
    }
    let model = |prompt: &str, _: u64| {
        text(if prompt.contains("FIRST:result") {
            "{\"result\": \"41\", \"reasons\": \"Six times seven.\"}"
        } else {
            "{\"reasons\": \"Six times seven.\", \"result\": \"42\"}"
        })
    };
    let server = FakeServer { settings: first_field, ..FakeServer::llama_server(healthy, model) };
    let field = json!({"type": "string"});
    let request = json!({
        "messages": [say("user", "How many seats are in six rows of seven? Give reasons and result as JSON.")],
        "response_format": form(&json!({"result": field, "reasons": field}))
    });
    let guess = answer(&model("FIRST:result", 1));
    let explanation = explain(&server, vec![turn(request, guess)], &expected("42"));
    assert_eq!(kind(&explanation), Some(CauseKind::Settings), "{explanation:#?}");
    assert!(summary(&explanation).contains("With reasons as the first field"), "{explanation:#?}");
}

#[test]
fn a_call_that_the_model_writes_differently_was_not_changed_on_the_way() {
    // The chat API uses other sampling than the prompt that culp sends itself.
    let mut server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_hot = prompt.contains("HOT");
        call("book", if is_hot { "{\"price\": \"2.15\"}" } else { "{\"price\": \"2.10\"}" })
    });
    server.settings = |_| " HOT".to_owned();
    let request = json!({"messages": [say("user", "Book it for 2.10 euros.")], "tools": [tool("book")]});
    let explanation = ask(&server, request, &expected("2.10"));
    let is_sure = explanation.cause.as_ref().is_some_and(|cause| {
        cause.level == culp_core::Level::Proven && cause.kind == CauseKind::AnswerChanged
    });
    assert!(!is_sure, "{explanation:#?}");
}

#[test]
fn a_refusal_that_is_over_is_not_about_the_form_of_earlier_calls() {
    let server = FakeServer::llama_server(healthy, |_, _| text("It is saved."));
    let mut request = json!({"tools": [tool("save")], "messages": [say("user", "Save a."),
        {"role": "assistant", "content": "", "tool_calls": call("save", "{}")["tool_calls"]},
        say("tool", "Saved.")]});
    request["messages"][1]["tool_calls"][0]["function"]["arguments"] = json!({"path": "a"});
    let refused = culp_core::ModelAnswer {
        status: 429,
        refusal: Some("Too many requests.".to_owned()),
        ..answer(&text(""))
    };
    let explanation = explain(&server, vec![turn(request, refused)], &default_question());
    assert!(!summary(&explanation).contains("arguments"), "{explanation:#?}");
}

#[test]
fn a_question_about_two_places_needs_more_than_one_call() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("\"parameters\"") {
            call("look", "{\"path\": \"Paris\"}")
        } else {
            text("Paris has 17 degrees. I do not know about Rome.")
        }
    });
    let calls = json!([{"id": "call_1", "type": "function",
        "function": {"name": "look", "arguments": "{\"path\": \"Paris\"}"}}]);
    let request = json!({"messages": [
        say("user", "How warm is it in Paris and in Rome?"),
        {"role": "assistant", "content": null, "tool_calls": calls},
        {"role": "tool", "tool_call_id": "call_1", "content": "{\"degrees\": 17}"}
    ], "tools": [tool("look")]});
    let explanation = ask(&server, request, &wrong("look"));
    assert!(!summary(&explanation).contains("has the result of look already"), "{explanation:#?}");
}

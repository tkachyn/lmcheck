//! Faults of the app itself: what it hands to its tools, what comes back from them, and what it sends as the question.
//! Each has a session next to it that looks similar and has nothing wrong with it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use culp_core::{CauseKind, Explanation, Level};
use made_up::{FakeServer, answer, call, expected, explain, healthy, say, text, turn};
use serde_json::{Value, json};

const LOST: &str = "I could not find it.";

fn define(name: &str, fields: Value) -> Value {
    let needed: Vec<_> = fields.as_object().unwrap().keys().cloned().collect();
    json!({"type": "function", "function": {"name": name, "description": "Returns a record.",
        "parameters": {"type": "object", "properties": fields, "required": needed}}})
}

fn asks(id: &str, tool: &str, arguments: &Value) -> Value {
    json!({"role": "assistant", "content": "", "tool_calls": [{"id": id, "type": "function",
        "function": {"name": tool, "arguments": arguments.to_string()}}]})
}

fn gets(id: &str, result: &str) -> Value {
    json!({"role": "tool", "tool_call_id": id, "content": result})
}

fn tools() -> Value {
    json!([define("get_order", json!({"order_id": {"type": "string", "description": "The id."}}))])
}

/// Explains why the weight is not in the answer after the tool gave this result.
fn after(result: &str) -> Explanation {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("412 kg") { "It is 412 kg." } else { LOST })
    });
    let request = json!({"tools": tools(), "messages": [
        say("system", "You help in a warehouse."), say("user", "What is the weight of order RO-2516?"),
        asks("c1", "get_order", &json!({"order_id": "RO-2516"})), gets("c1", result)]});
    explain(&server, vec![turn(request, answer(&text(LOST)))], &expected("412 kg"))
}

fn assert_blames(explanation: &Explanation, words: &[&str]) {
    let cause = explanation.cause.as_ref().unwrap_or_else(|| panic!("{explanation:#?}"));
    assert_eq!((cause.kind, cause.level), (CauseKind::Conversation, Level::Likely), "{explanation:#?}");
    for words in words {
        assert!(cause.summary.contains(words), "{words}: {}", cause.summary);
    }
}

#[test]
fn a_broken_result_is_named_with_what_is_wrong_with_it() {
    let cases: [(&str, &[&str]); 9] = [
        ("Error: connection refused", &["get_order failed", "message 4"]),
        ("<!DOCTYPE html>\n<html><body>Sign in</body></html>", &["web page"]),
        ("[]", &["found nothing"]),
        ("Tool ran without output or errors.", &["found nothing"]),
        ("{\"status\": \"success\"}", &["only words that say that the call worked"]),
        ("Error: order_id is required", &["misses the field order_id"]),
        ("No order with the id RO2516.", &["order_id", "changed"]),
        ("{\"order_id\": \"RO-9999\", \"customer\": \"Rufus\", \"weight\": \"7 kg\"}", &["order_id"]),
        ("{\"order_id\": \"RO-2516\", \"customer\": \"Bella\", \"weight\": \"\"}", &["weight"]),
    ];
    for (result, words) in cases {
        let explanation = after(result);
        assert!(explanation.cause.is_some(), "{result}: {explanation:#?}");
        assert_blames(&explanation, words);
    }
}

#[test]
fn a_result_with_nothing_wrong_is_not_blamed() {
    for result in [
        "{\"order_id\": \"RO-2516\", \"customer\": \"Bella\", \"color\": \"red\"}",
        "Order RO-2516 was sent.",
    ] {
        let explanation = after(result);
        assert_eq!(explanation.cause, None, "{result}");
    }
}

#[test]
fn a_call_with_an_id_that_the_model_made_up_is_not_the_fault_of_the_tool() {
    let server = FakeServer::llama_server(healthy, |_, _| text(LOST));
    let request = json!({"tools": tools(), "messages": [say("user", "What is the weight of the last order?"),
        asks("c1", "get_order", &json!({"order_id": "RO-1234"})), gets("c1", "Error: no such order")]});
    let explanation = explain(&server, vec![turn(request, answer(&text(LOST)))], &expected("412 kg"));
    assert_eq!(explanation.cause, None, "{explanation:#?}");
}

/// A model that calls the tool for the last question, and answers with what comes back.
fn worker(prompt: &str, _: u64) -> Value {
    let last = prompt.rfind("What is").map_or("", |at| &prompt[at..]);
    if last.is_empty() {
        text("How can I help you?")
    } else if last.contains("<tool>") || last.contains("tool\n") {
        text("It is 412 kg.")
    } else if last.contains("RO-2516") {
        call("get_order", "{\"order_id\": \"RO-2516\"}")
    } else {
        text("It is 7 kg.")
    }
}

#[test]
fn an_old_question_that_comes_after_the_new_one_is_found() {
    let server = FakeServer::llama_server(healthy, worker);
    let ask = |messages: Value| {
        let request = json!({"tools": tools(), "messages": messages});
        explain(&server, vec![turn(request, answer(&text("It is 7 kg.")))], &expected("412 kg"))
    };
    let old = say("user", "What is the weight of order RO-1000?");
    let new = say("user", "What is the weight of order RO-2516?");
    let explanation = ask(json!([old, say("assistant", "It is 7 kg."), new, old]));
    let cause = explanation.cause.as_ref().unwrap_or_else(|| panic!("{explanation:#?}"));
    assert_eq!(cause.kind, CauseKind::Conversation);
    assert!(cause.summary.contains("the same as message 1"), "{}", cause.summary);

    // Here the person asks the old question again after the new one was answered.
    let explanation =
        ask(json!([old, say("assistant", "It is 7 kg."), new, say("assistant", "It is 412 g."), old]));
    let summary = explanation.cause.map(|cause| cause.summary).unwrap_or_default();
    assert!(!summary.contains("old question"), "{summary}");
}

#[test]
fn a_question_about_an_attached_file_needs_the_file() {
    let server = FakeServer::llama_server(healthy, |_, _| text(LOST));
    let ask = |question: &str| {
        let request = json!({"messages": [say("user", question)]});
        explain(&server, vec![turn(request, answer(&text(LOST)))], &expected("412 kg"))
    };
    let question = "What is the weight in the attached letter?";
    assert_blames(&ask(question), &["only the question itself"]);
    assert_blames(&ask(&format!("{question}\n\n[Attachment: letter.txt]")), &["only the question itself"]);
    let cut = format!("{question}\n\nDear team,\nthe goods have left the house and you will");
    assert_blames(&ask(&cut), &["cut off"]);
    let whole = format!("{question}\n\nDear team,\nthe goods have left the house.\nKind regards.");
    assert_eq!(ask(&whole).cause, None);
}

#[test]
fn an_amount_that_the_model_worked_out_is_followed_to_its_line() {
    // It turns hours into seconds, and goes by the rule if there is one.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let hours = prompt.split("Always use ").nth(1).or_else(|| prompt.split("fan for ").nth(1));
        let hours: u64 = hours.and_then(|rest| rest.split(' ').next()?.parse().ok()).unwrap_or(1);
        call("run_fan", &json!({"seconds": hours * 3600}).to_string())
    });
    let tools =
        json!([define("run_fan", json!({"seconds": {"type": "integer", "description": "How long."}}))]);
    let rules =
        "You look after a house.\nBe polite.\nAlways use 5 hours for the fan.\nThe house has 3 floors.";
    let request =
        json!({"tools": tools, "messages": [say("system", rules), say("user", "Run the fan for 2 hours.")]});
    let recorded = answer(&call("run_fan", "{\"seconds\":18000}"));
    let explanation = explain(&server, vec![turn(request, recorded)], &expected("7200"));
    let cause = explanation.cause.as_ref().unwrap_or_else(|| panic!("{explanation:#?}"));
    assert!(cause.summary.contains("line 3 of the system prompt"), "{}", cause.summary);
    assert!(cause.summary.contains("contradicts the question"), "{}", cause.summary);
    assert!(explanation.trials.iter().any(|trial| trial.change.starts_with("With a third value")));
}

#[test]
fn instructions_that_only_an_earlier_request_had_are_missed() {
    let board = "Bicycles cost 65 kroner.";
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("65 kroner") { "It costs 65 kroner." } else { "I do not know." })
    });
    let first = json!({"messages": [say("system", board), say("user", "Good morning!")]});
    let second = json!({"messages": [say("user", "What does my bicycle cost?")]});
    let turns =
        vec![turn(first, answer(&text("Good morning."))), turn(second, answer(&text("I do not know.")))];
    let explanation = explain(&server, turns, &expected("65"));
    let cause = explanation.cause.as_ref().unwrap_or_else(|| panic!("{explanation:#?}"));
    assert_eq!(cause.kind, CauseKind::Conversation);
    assert!(
        cause.summary.contains("without a system prompt, although request 1 had one"),
        "{}",
        cause.summary
    );
}

#[test]
fn a_tokenizer_that_loses_blanks_is_found() {
    let ask = |tokenizer: fn(&str) -> String| {
        let server = FakeServer { tokenizer, ..FakeServer::llama_server(healthy, |_, _| text("317515")) };
        let request = json!({"messages": [say("user", "4x60  31 boxes. How many boxes?")]});
        explain(&server, vec![turn(request, answer(&text("317515")))], &expected("31 boxes"))
    };
    let explanation = ask(|text| text.split_whitespace().collect());
    let cause = explanation.cause.as_ref().unwrap_or_else(|| panic!("{explanation:#?}"));
    assert_eq!(cause.kind, CauseKind::Broken);
    assert!(cause.summary.contains("blanks and line breaks are gone"), "{}", cause.summary);
    // Some tokenizers put a blank in front of a text.
    assert!(ask(|text| format!(" {text}")).cause.is_none_or(|cause| cause.kind != CauseKind::Broken));
}

#[test]
fn a_server_that_chooses_a_model_that_is_too_small_is_found() {
    let ask = |offers: &'static [&'static str], model: &str| {
        let server = FakeServer {
            offers,
            settings: |body| body["model"].as_str().unwrap_or_default().to_owned(),
            ..FakeServer::other(healthy, |prompt, _| {
                text(if prompt.contains("-3b-") { "Convallaria." } else { "Hyacinthus." })
            })
        };
        let request = json!({"model": model, "messages": [say("user", "Lily of the valley in Latin?")]});
        explain(&server, vec![turn(request, answer(&text("Hyacinthus.")))], &expected("Convallaria"))
    };
    let explanation = ask(&["auto", "flower-3b-instruct", "flower-0.5b-instruct"], "auto");
    let cause = explanation.cause.as_ref().unwrap_or_else(|| panic!("{explanation:#?}"));
    assert_eq!(cause.kind, CauseKind::OtherModel);
    assert!(cause.summary.contains("\"auto\"") && cause.summary.contains("flower-3b-instruct"));

    // The person has chosen the small one.
    let explanation = ask(&["flower-3b-instruct", "flower-0.5b-instruct"], "flower-0.5b-instruct");
    assert_eq!(explanation.cause.map(|cause| cause.kind), Some(CauseKind::Model));
    // A name that is not in the list says nothing.
    assert_eq!(ask(&["flower-3b-instruct"], "house").cause, None);
}

#[test]
fn an_error_that_does_not_name_the_wrong_type_is_found() {
    // It repeats the call in the right form only if the error says what is wrong.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let rooms = if prompt.contains("as a list") { json!(["204", "311"]) } else { json!("[\"204\"]") };
        call("reserve", &json!({"rooms": rooms}).to_string())
    });
    let tools = json!([define("reserve", json!({"rooms": {"type": "array", "items": {"type": "string"}}}))]);
    let ask = |sent: Value| {
        let request = json!({"tools": tools, "messages": [say("user", "Please reserve 204 and 311."),
            asks("c1", "reserve", &json!({"rooms": sent})), gets("c1", "Error: reserve needs 1 to 5 rooms.")]});
        let recorded = answer(&call("reserve", "{\"rooms\":\"[\\\"204\\\"]\"}"));
        explain(&server, vec![turn(request, recorded)], &expected("311"))
    };
    let explanation = ask(json!("[\"204\", \"311\"]"));
    let cause = explanation.cause.as_ref().unwrap_or_else(|| panic!("{explanation:#?}"));
    assert_eq!(cause.kind, CauseKind::Conversation);
    assert!(cause.summary.contains("rooms is a text, but reserve takes a list"), "{}", cause.summary);
    // Here the call was right, and nobody knows what the tool did not like.
    let summary = ask(json!(["204", "311"])).cause.map(|cause| cause.summary).unwrap_or_default();
    assert!(!summary.contains("misleading"), "{summary}");
}

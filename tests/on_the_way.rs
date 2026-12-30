//! What an app leaves out of its request or puts in the wrong place, and what a server makes of a good answer.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use culp_core::{CauseKind, Explanation, Level, ModelAnswer, Turn};
use made_up::{
    FakeServer, answer, ask, call, cause, default_question, expected, explain, healthy, say, text, tool,
    turn, wrong,
};
use serde_json::{Value, json};

fn fix(explanation: &Explanation) -> &str {
    &explanation.fix.as_ref().unwrap().summary
}

fn level(explanation: &Explanation) -> Level {
    explanation.cause.as_ref().unwrap().level
}

fn with(mut value: Value, more: &Value) -> Value {
    value.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    value
}

/// Thinks for a long time, as far as the limit of the request or of the server allows.
fn thinks(prompt: &str, _: u64) -> Value {
    if prompt.contains("ROOM") {
        with(text("Refund it."), &json!({"reasoning_content": "Let me see. ".repeat(40)}))
    } else {
        json!({"content": "", "reasoning_content": "Let me see. ".repeat(10), "is_cut_off": true})
    }
}

#[test]
fn a_limit_of_the_server_shows_although_the_attempts_have_their_own() {
    let mut server = FakeServer::llama_server(healthy, thinks);
    server.settings = |body| if body["max_tokens"].is_null() { "" } else { "ROOM" }.to_owned();
    let request = json!({"messages": [say("user", "What about ticket 7?")]});
    let recorded = answer(&thinks("", 1));
    let thoughts = "Let me see. ".repeat(10);
    let recorded = ModelAnswer { is_cut_off: true, reasoning: thoughts, prompt_tokens: Some(5), ..recorded };
    let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Settings, "{explanation:#?}");
    assert!(summary.contains("The server ends every answer after 49 tokens"), "{summary}");
    assert!(summary.contains("its thoughts count as well"), "{summary}");
    assert!(fix(&explanation).contains("-n for llama-server"), "{explanation:#?}");
}

#[test]
fn an_answer_that_ends_by_itself_now_shows_no_limit_of_the_server() {
    let server = FakeServer::llama_server(healthy, |_, _| text("Refund it."));
    let request = json!({"messages": [say("user", "What about ticket 7?")]});
    let recorded = ModelAnswer { is_cut_off: true, prompt_tokens: Some(5), ..answer(&text("Ref")) };
    let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
    assert!(!cause(&explanation).1.contains("The server ends every answer"), "{explanation:#?}");
}

#[test]
fn a_field_of_an_ignored_schema_that_is_missing_is_the_fault_of_the_server() {
    let schema = json!({"type": "object", "properties": {"collect_day": {"type": "string"}},
                        "required": ["collect_day"]});
    let form = json!({"type": "json_schema", "json_schema": {"name": "order", "schema": schema}});
    let request = |message: &str| json!({"messages": [say("user", message)], "response_format": form});
    let server = FakeServer::llama_server(healthy, |_, _| text("```json\n{\"day\": \"Saturday\"}\n```"));
    let explanation = ask(&server, request("I pick it up on Saturday."), &expected("collect_day"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Ignored, "{explanation:#?}");
    assert!(summary.contains("\"response_format\", but the server does not hold"), "{summary}");
    // A wrong value has another reason, whatever the server does with the form.
    let explanation = ask(&server, request("I pick it up on Saturday."), &expected("Sunday"));
    assert!(explanation.cause.is_none_or(|cause| cause.kind != CauseKind::Ignored));
}

fn looks_up(prompt: &str, _: u64) -> Value {
    if prompt.contains("get_stock") { call("get_stock", "{}") } else { text("I have no access to that.") }
}

#[test]
fn an_app_that_sends_no_tools_at_all_is_named() {
    let server = FakeServer::llama_server(healthy, looks_up);
    let request = || json!({"messages": [say("user", "How many BR-2210 are on the shelf?")]});
    let explanation = ask(&server, request(), &expected("get_stock"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools, "{explanation:#?}");
    assert!(
        summary
            .contains("sent no tools with this request, so the model cannot call the one that you expected"),
        "{summary}"
    );
    // A model that does not call it has more than this against it.
    let server = FakeServer::llama_server(healthy, |_, _| text("I have no access to that."));
    let explanation = ask(&server, request(), &expected("get_stock"));
    assert_eq!(explanation.cause, None, "{explanation:#?}");
    assert!(
        explanation.also.iter().any(|note| note.contains("If you expected one, the model cannot call it"))
    );
}

/// The list was cut off by the app, and the conversation went on after that.
#[test]
fn a_result_that_was_cut_off_earlier_is_named_if_it_had_the_answer() {
    let rows: String = (1..=9).map(|row| format!("0{row}:20 Truck number {row}, gate {row}\n")).collect();
    let server = FakeServer::llama_server(healthy, |_, _| text("It is due at 06:20."));
    let request = |list: &str| {
        let asked = call("list_arrivals", "{}")["tool_calls"].clone();
        json!({"tools": [tool("list_arrivals")], "messages": [say("user", "Who comes today?"),
            {"role": "assistant", "content": "", "tool_calls": asked}, say("tool", list),
            say("assistant", "Nine trucks."), say("user", "When does Kowalski come?")]})
    };
    let cut = rows.clone() + "10:20 Tru...";
    let explanation = ask(&server, request(&cut), &expected("dock 15"));
    let (kind, summary) = cause(&explanation);
    assert_eq!((kind, level(&explanation)), (CauseKind::Conversation, Level::Likely), "{explanation:#?}");
    assert!(summary.contains("only the start of") && summary.contains("stops in the middle"), "{summary}");
    let explanation = ask(&server, request(&rows), &expected("dock 15"));
    assert_eq!(explanation.cause, None, "{explanation:#?}");
}

const THOUGHTS: &str = "Okay, the user wants to know the courses. I need find_courses with the day. Let me check \
                        the parameters once more. Yes, that is all. No other function is needed here, so I call this one now and look at what it says.";

/// Goes on thinking aloud if it did so before.
fn thinks_aloud(prompt: &str, _: u64) -> Value {
    if prompt.contains("Let me check") {
        text("Okay, the user wants to book. I should call book_place, but let me see.")
    } else if prompt.contains("S-31") {
        call("book_place", "{\"path\": \"S-31\"}")
    } else {
        text("Which course?")
    }
}

/// An earlier answer whose thoughts the app sends back as if they had been said, and the turn that goes wrong after it.
fn with_thoughts_as_text() -> (Turn, Turn) {
    let asked = call("find_courses", "{}");
    let start = vec![say("user", "Which courses are there?")];
    let tools = json!([tool("find_courses"), tool("book_place")]);
    let first = turn(
        json!({"messages": start, "tools": tools}),
        ModelAnswer { reasoning: THOUGHTS.to_owned(), ..answer(&asked) },
    );
    let mut messages = start;
    messages.extend([
        json!({"role": "assistant", "content": THOUGHTS, "tool_calls": asked["tool_calls"]}),
        say("tool", "Course S-31"),
        say("assistant", "There is S-31."),
        say("user", "Book the last place."),
    ]);
    let request = json!({"messages": messages, "tools": tools});
    let last = turn(request, answer(&thinks_aloud(THOUGHTS, 1)));
    (first, last)
}

#[test]
fn thoughts_that_an_app_sends_back_as_text_are_found() {
    let server = FakeServer::llama_server(healthy, thinks_aloud);
    let (first, last) = with_thoughts_as_text();
    let explanation = explain(&server, vec![first, last.clone()], &expected("book_place"));
    let (kind, summary) = cause(&explanation);
    assert_eq!((kind, level(&explanation)), (CauseKind::Conversation, Level::Likely), "{explanation:#?}");
    assert!(summary.contains("thought before its earlier answers as if it had said it"), "{summary}");
    assert!(fix(&explanation).contains("reasoning_content"), "{explanation:#?}");
    // Without the earlier answer, nobody can be sure that these are thoughts.
    let explanation = explain(&server, vec![last], &expected("book_place"));
    let (kind, summary) = cause(&explanation);
    assert_eq!((kind, level(&explanation)), (CauseKind::Conversation, Level::Likely), "{explanation:#?}");
    assert!(summary.contains("long texts that stand beside its earlier calls"), "{summary}");
}

/// Takes any thanks at the end for the end of the conversation.
fn is_led_astray_by_thanks(prompt: &str, seed: u64) -> Value {
    if prompt.contains(THOUGHTS) {
        text(&format!("It is done. {seed}"))
    } else if prompt.contains("Thank you") {
        text(&format!("You are welcome! {seed}"))
    } else {
        thinks_aloud(prompt, seed)
    }
}

#[test]
fn harmless_words_that_mislead_the_model_do_not_hide_the_cause() {
    let server = FakeServer::llama_server(healthy, is_led_astray_by_thanks);
    let (first, last) = with_thoughts_as_text();
    let explanation = explain(&server, vec![first, last], &expected("book_place"));
    let (_, summary) = cause(&explanation);
    assert!(summary.contains("thought before its earlier answers as if it had said it"), "{explanation:#?}");
    let tried =
        explanation.trials.iter().find(|trial| trial.change.contains("in the exact words of your app"));
    assert_eq!(tried.map(|trial| trial.mistakes), Some(0), "{explanation:#?}");
}

/// Takes the result of a tool only after a call, as many templates do.
fn strict(body: &Value) -> Result<String, &'static str> {
    let messages = body["messages"].as_array().unwrap();
    let is_lost = |pair: &[Value]| {
        pair[1]["role"] == "tool" && pair[0]["tool_calls"].is_null() && pair[0]["role"] != "tool"
    };
    if messages.windows(2).any(is_lost) {
        return Err("A tool message must follow an assistant message.");
    }
    healthy(body)
}

#[test]
fn the_message_that_a_server_refuses_is_found() {
    let server = FakeServer::llama_server(strict, |_, _| text("He weighs 13 kg."));
    let messages = json!([say("system", "Be brief."), say("user", "Open his card."),
        {"role": "tool", "tool_call_id": "a", "content": "13 kg"}, say("assistant", "Here it is."),
        say("user", "How much does he weigh?")]);
    let explanation = ask(&server, json!({"messages": messages}), &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Refused, "{explanation:#?}");
    assert!(summary.contains("without message 3, the result of a tool"), "{summary}");
    assert!(summary.contains("the result of a call that is nowhere in the request"), "{summary}");
    // A session of another program has only the status.
    let request = json!({"messages": messages});
    let recorded = ModelAnswer { status: 400, ..ModelAnswer::default() };
    let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
    assert!(cause(&explanation).1.contains("without message 3, the result of a tool"), "{explanation:#?}");
}

#[test]
fn the_setting_that_a_server_refuses_is_found() {
    let mut server = FakeServer::llama_server(healthy, |_, _| text("Yes."));
    server.error = |body| (!body["guided_json"].is_null()).then_some("unknown field");
    let request =
        json!({"messages": [say("user", "Is it?")], "temperature": 0.2, "top_p": 0.9, "guided_json": {}});
    let recorded =
        ModelAnswer { status: 400, refusal: Some("unknown field".to_owned()), ..ModelAnswer::default() };
    let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Refused, "{explanation:#?}");
    assert!(summary.contains("guided_json") && !summary.contains("top_p"), "{summary}");
}

/// One setting leads to the marks in the answer, and without the other one the model makes the same mistake now and then.
#[test]
fn a_setting_is_found_although_the_answer_needs_another_one() {
    let mut server = FakeServer::llama_server(healthy, |prompt, seed| {
        let is_wrong = prompt.contains("STOP") || (prompt.contains("WARM") && seed % 2 == 0);
        text(if is_wrong { "It is closed.<|eoa|>It is closed." } else { "It is closed." })
    });
    server.settings = |body| {
        let stop = if body["stop"].is_null() { "" } else { "STOP" };
        let warm = if body["temperature"].is_null() { "WARM" } else { "" };
        format!("{stop}{warm}")
    };
    let request = json!({"messages": [say("user", "A notice for the hut")], "temperature": 0.6, "max_tokens": 150,
        "stop": ["</s>"]});
    // It went on like this until the limit.
    let recorded = ModelAnswer {
        is_cut_off: true,
        prompt_tokens: Some(5),
        ..answer(&text(&"It is closed.<|eoa|>".repeat(20)))
    };
    let explanation = explain(&server, vec![turn(request, recorded)], &wrong("eoa"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Settings, "{explanation:#?}");
    assert!(summary.contains("the setting stop") && !summary.contains("temperature"), "{summary}");
}

#[test]
fn an_answer_that_thinks_away_its_limit_says_so() {
    let mut server = FakeServer::llama_server(healthy, thinks);
    server.settings = |body| if body["max_tokens"] == 40 { "" } else { "ROOM" }.to_owned();
    let request = json!({"messages": [say("user", "What about ticket 7?")], "max_tokens": 40});
    let recorded = ModelAnswer {
        is_cut_off: true,
        reasoning: "Let me see. ".repeat(10),
        prompt_tokens: Some(5),
        ..answer(&text(""))
    };
    let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Settings, "{explanation:#?}");
    assert!(summary.contains("cut off at 40 tokens") && summary.contains("thoughts took 100 %"), "{summary}");
    assert!(fix(&explanation).contains("switch the thinking off"), "{explanation:#?}");
}

#[test]
fn a_value_that_a_server_cuts_at_a_comma_is_named() {
    let mut server = FakeServer::llama_server(healthy, |_, _| {
        let raw = "<tool_call>[send_sms(path='Biscuit is awake, come at half past four')]</tool_call>";
        with(call("send_sms", "{\"path\": \"Biscuit is awake\"}"), &json!({"raw": raw}))
    });
    server.marks = &[];
    let request = json!({"tools": [tool("send_sms")], "messages": [
        say("user", "Write to the owner: Biscuit is awake, come at half past four")]});
    let explanation = ask(&server, request, &expected("half past four"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(summary.contains("only the start of path in send_sms arrives"), "{summary}");
    assert!(summary.contains("a comma"), "{summary}");
}

#[test]
fn a_server_that_goes_on_after_the_end_of_an_answer_is_named() {
    let server = FakeServer::llama_server(healthy, |_, seed| {
        let trade = if seed == 1 { "electrician" } else { "plumber" };
        with(text(&format!("{trade}assistant\n\n<form>")), &json!({"raw": trade}))
    });
    let request = json!({"messages": [say("user", "The tap drips. Which trade?")]});
    let explanation = ask(&server, request, &wrong("assistant"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(summary.contains("ends its answer in the right place"), "{summary}");
}

#[test]
fn a_server_that_fails_at_every_call_is_named() {
    let mut server = FakeServer::llama_server(healthy, |_, _| call("read", "{\"path\": \"a\"}"));
    server.reader = |_| json!({"content": ""});
    server.error = |_| Some("The model produced output that does not match the expected format");
    let request = json!({"tools": [tool("read")], "messages": [say("user", "Read a")]});
    let explanation = explain(&server, vec![turn(request, answer(&text("")))], &expected("read"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(summary.contains("sends an error in its place, every time"), "{summary}");
    // The session has the error itself, or only its status.
    for refusal in [Some("The model produced output that does not match".to_owned()), None] {
        let recorded = ModelAnswer { status: 500, refusal, ..ModelAnswer::default() };
        let request = json!({"tools": [tool("read")], "messages": [say("user", "Read a")]});
        let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
        let (kind, summary) = cause(&explanation);
        assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
        assert!(summary.contains("sends an error in its place, every time"), "{summary}");
    }
}

#[test]
fn thoughts_that_arrive_as_text_only_in_a_stream_are_named() {
    let mut server = FakeServer::llama_server(healthy, |_, _| {
        with(
            text("At 14:25."),
            &json!({"reasoning_content": "Let me see which ferry comes next. ".repeat(20)}),
        )
    });
    server.pieces = |message| {
        let thoughts = message["reasoning_content"].as_str().unwrap();
        text(&format!("thought\n{thoughts}{}", message["content"].as_str().unwrap()))
    };
    let request = json!({"messages": [say("user", "When is the next ferry?")], "stream": true,
                         "stream_options": {"include_usage": true}});
    let recorded = answer(&(server.pieces)((server.model)("", 1)));
    let explanation = explain(&server, vec![turn(request, recorded)], &wrong("thought"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(
        summary.contains("the thoughts of the model arrive as if they were part of the answer"),
        "{summary}"
    );
}

/// Reads only the messages, only the first system prompt, and only the last message of each side.
fn narrow(body: &Value) -> Result<String, &'static str> {
    let messages = body["messages"].as_array().unwrap();
    let is_read = |(index, message): &(usize, &Value)| {
        let next = messages.get(index + 1).map(|next| &next["role"]);
        let is_first = *index == 0 || message["role"] != "system";
        is_first && next != Some(&message["role"]) && message["content"].is_string()
    };
    let read = messages.iter().enumerate().filter(is_read);
    healthy(
        &json!({"messages": read.map(|(_, message)| message.clone()).collect::<Vec<_>>(), "tools": body["tools"]}),
    )
}

#[test]
fn a_form_that_the_server_does_not_read_is_found_among_several() {
    let mut server = FakeServer::llama_server(narrow, |prompt, _| {
        text(if prompt.contains("Answer in French.") { "Oui." } else { "Yes." })
    });
    // The server shows everything, so only an experiment can tell.
    server.shown = |prompt| format!("Answer in French.\n{prompt}");
    let request = json!({"messages": [say("system", "Be brief."), say("system", "Answer in French."),
        say("user", "Is &quot;a&quot; &lt; &quot;b&quot;?"), say("assistant", ""), say("user", "Tell me.")]});
    let explanation = ask(&server, request, &expected("Oui"));
    let (_, summary) = cause(&explanation);
    assert!(summary.contains("system prompt"), "{explanation:#?}");
}

#[test]
fn a_request_in_another_form_is_accepted_or_not() {
    let mut server = FakeServer::llama_server(healthy, |_, _| text("Yes."));
    server.template = |body| {
        let mut roles = body["messages"].as_array().unwrap().iter().map(|message| &message["role"]);
        if roles.any(|role| role == "developer") { Err("Unexpected message role.") } else { healthy(body) }
    };
    let request = json!({"messages": [say("developer", "Be brief."), say("user", "Is it?")]});
    let explanation = ask(&server, request, &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Refused, "{explanation:#?}");
    assert!(
        summary.contains("the system prompt has the role developer, which the server does not take"),
        "{summary}"
    );
    assert!(explanation.fix.as_ref().unwrap().tried);
}

#[test]
fn an_unusual_form_that_does_no_harm_is_not_blamed() {
    let server = FakeServer::llama_server(healthy, |_, _| text("It is closed."));
    let request = json!({"messages": [say("system", "Be brief."), say("system", "Be kind."),
        say("user", "&lt;p&gt;Is it open?&lt;/p&gt;"), say("user", "Tell me.")]});
    let explanation = ask(&server, request, &expected("open until six"));
    assert_eq!(explanation.cause, None, "{explanation:#?}");
}

#[test]
fn an_expected_word_that_is_no_tool_needs_none() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("scikit") { call("scikit-learn", "{}") } else { text("Use numpy.") }
    });
    let messages = json!([say("user", "Which library is good for classification?")]);
    let explanation = ask(&server, json!({"messages": messages}), &expected("scikit-learn"));
    assert!(!format!("{explanation:?}").contains("sent no tools"), "{explanation:#?}");
    // Older apps send their tools in another field.
    let server = FakeServer::llama_server(healthy, looks_up);
    let request = json!({"messages": messages, "functions": [{"name": "get_stock", "parameters": {}}]});
    let explanation = ask(&server, request, &expected("get_stock"));
    assert!(!format!("{explanation:?}").contains("sent no tools"), "{explanation:#?}");
}

#[test]
fn words_that_the_model_itself_writes_sometimes_are_no_fault_of_the_server() {
    const LONGER: &str = "Yes. Let me know if you need more.";
    // One of the texts that culp asks for is without the words, and by chance no answer is.
    let mut server =
        FakeServer::llama_server(healthy, |_, seed| text(if seed == 1 { "Yes." } else { LONGER }));
    server.reader = |_| text(LONGER);
    let request = json!({"messages": [say("user", "Is it open?")]});
    let explanation = explain(&server, vec![turn(request, answer(&text(LONGER)))], &wrong("Let me know"));
    assert_eq!(explanation.error, None);
    assert!(!format!("{explanation:?}").contains("the server goes on after that"), "{explanation:#?}");
}

#[test]
fn a_model_that_never_stops_needs_no_higher_limit() {
    let mut server = FakeServer::llama_server(healthy, |prompt, _| {
        let times = if prompt.contains("ROOM") { 40 } else { 10 };
        with(text(&"and so on ".repeat(times)), &json!({"is_cut_off": true}))
    });
    server.settings = |body| if body["max_tokens"].is_null() { "" } else { "ROOM" }.to_owned();
    let request = json!({"messages": [say("user", "What about ticket 7?")]});
    let recorded = answer(&text(&"and so on ".repeat(10)));
    let recorded = ModelAnswer { is_cut_off: true, prompt_tokens: Some(5), ..recorded };
    let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
    assert!(cause(&explanation).1.contains("The model does not stop"), "{explanation:#?}");
}

#[test]
fn a_longer_answer_that_is_wrong_as_well_does_not_blame_the_limit() {
    let mut server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("ROOM") {
            text(&"It could be on any day. ".repeat(20))
        } else {
            with(text(&"It could be on any day. ".repeat(5)), &json!({"is_cut_off": true}))
        }
    });
    server.settings = |body| if body["max_tokens"].is_null() { "" } else { "ROOM" }.to_owned();
    let request = json!({"messages": [say("user", "When does he come?")]});
    let recorded = answer(&text(&"It could be on any day. ".repeat(5)));
    let recorded = ModelAnswer { is_cut_off: true, prompt_tokens: Some(5), ..recorded };
    let explanation = explain(&server, vec![turn(request, recorded)], &expected("Tuesday"));
    let is_blamed = explanation.cause.as_ref().is_some_and(|cause| cause.kind == CauseKind::Settings);
    assert!(
        !is_blamed && explanation.also.iter().any(|note| note.contains("not the only reason")),
        "{explanation:#?}"
    );
}

#[test]
fn a_server_that_fails_before_the_model_writes_can_read_its_answer() {
    let mut server = FakeServer::llama_server(healthy, |_, _| text("It is open."));
    server.error = |body| (!body["response_format"].is_null()).then_some("invalid grammar");
    let request =
        json!({"messages": [say("user", "Is it open?")], "response_format": {"type": "json_object"}});
    let recorded = ModelAnswer { status: 500, ..ModelAnswer::default() };
    let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Refused, "{explanation:#?}");
    assert!(summary.contains("response_format"), "{summary}");
}

#[test]
fn an_old_result_that_was_cut_off_does_not_explain_what_everybody_knows() {
    let server = FakeServer::llama_server(healthy, |_, _| text("In Java."));
    let list = "One of the results of the search\n".repeat(12) + "and the next one is\u{2026}";
    let asked = call("search", "{}")["tool_calls"].clone();
    let request = json!({"tools": [tool("search")], "messages": [say("user", "Search for it."),
        {"role": "assistant", "content": "", "tool_calls": asked}, say("tool", &list),
        say("assistant", "Here they are."), say("user", "Which language is print(1) written in?")]});
    let explanation = ask(&server, request, &expected("Python"));
    assert_eq!(explanation.cause, None, "{explanation:#?}");
    assert!(
        explanation.also.iter().any(|note| note.contains("the end seems to be missing")),
        "{explanation:#?}"
    );
}

#[test]
fn another_value_that_the_schema_allows_is_no_fault_of_the_form() {
    let schema = json!({"type": "object", "properties": {"label": {"enum": ["spam", "ham"]}}});
    let form = json!({"type": "json_schema", "json_schema": {"name": "label", "schema": schema}});
    let request = json!({"messages": [say("user", "You won a car!")], "response_format": form});
    let server = FakeServer::llama_server(healthy, |_, _| text("```json\n{\"label\": \"ham\"}\n```"));
    let explanation = ask(&server, request.clone(), &expected("spam"));
    let is_blamed = |explanation: &Explanation| {
        explanation.cause.as_ref().is_some_and(|cause| cause.kind == CauseKind::Ignored)
    };
    assert!(!is_blamed(&explanation), "{explanation:#?}");
    // An answer with none of the values is one that the form would not let through.
    let server = FakeServer::llama_server(healthy, |_, _| text("This is unwanted advertising."));
    assert!(is_blamed(&ask(&server, request, &expected("spam"))));
}

#[test]
fn a_wrong_value_in_thoughts_is_not_about_their_form() {
    const PORT: &str = "Okay, the user asks for the port. I remember that the port is 8080, so I say that.";
    let server = FakeServer::llama_server(healthy, |prompt, seed| {
        if prompt.contains("I remember") { text(&format!("Port 8080. {seed}")) } else { text("Port 9000.") }
    });
    let start = vec![say("user", "Which port?")];
    let first = turn(
        json!({"messages": start}),
        ModelAnswer { reasoning: PORT.to_owned(), ..answer(&text("I look it up.")) },
    );
    let messages =
        json!([start[0], say("assistant", &format!("{PORT}\n\nI look it up.")), say("user", "And?")]);
    let last = turn(json!({"messages": messages}), answer(&text("Port 8080.")));
    let explanation = explain(&server, vec![first, last], &wrong("8080"));
    let summary = cause(&explanation).1;
    assert!(
        summary.contains("leads the model to the mistake") && !summary.contains("among"),
        "{explanation:#?}"
    );
}

#[test]
fn a_value_in_another_unit_is_named() {
    // Copies a value from the state, the wrong lamp included, as long as they are not in per cent.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let level = if prompt.contains("'204'") || prompt.contains("'102'") { 204 } else { 80 };
        call("set_level", &format!("{{\"lamp\": \"desk\", \"level\": {level}}}"))
    });
    let state = "Lamps:\n- name: desk\n  level: '102'\n- name: window\n  level: '204'";
    let request = json!({"tools": [tool("set_level")], "messages": [say("system", state),
        say("user", "Make the desk lamp as bright as the one at the window.")]});
    let explanation = ask(&server, request, &expected("80"));
    let (kind, summary) = cause(&explanation);
    assert_eq!((kind, level(&explanation)), (CauseKind::Conversation, Level::Likely), "{explanation:#?}");
    assert!(summary.contains("it is given on a scale up to 255 and not in per cent"), "{summary}");
    assert!(fix(&explanation).contains("write its unit behind it"), "{explanation:#?}");
}

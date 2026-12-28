//! Situations in which something that is not the cause looks like it. No cause is better than a wrong one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use std::cell::RefCell;
use std::collections::BTreeMap;

use lmcheck_core::{
    CauseKind, Explanation, FixKind, ModelAnswer, Options, Question, Session, Turn, explain_with,
    visible_mistake,
};
use made_up::{FakeServer, answer, call, cause, default_question, healthy, text, tool};
use serde_json::{Value, json};

const RULES: &str = "You are a coding agent. Use the tools to work on the files of the user.";

fn turn(request: Value, answer: ModelAnswer) -> Turn {
    Turn { path: "/v1/chat/completions".to_owned(), request, answer: Some(answer), duration_ms: 1 }
}

fn explain(server: &FakeServer, turns: Vec<Turn>, question: &Question) -> Explanation {
    let options = Options::new("http://127.0.0.1:1").unwrap();
    explain_with(server, &options, &Session { server: None, turns }, question, &|_| {})
}

fn expected(words: &str) -> Question {
    Question { expected: Some(words.to_owned()), ..default_question() }
}

fn wrong(words: &str) -> Question {
    Question { wrong: Some(words.to_owned()), ..default_question() }
}

/// The messages of an agent that has read a file.
fn with_result(question: &str, result: &str) -> Value {
    json!({"messages": [
        {"role": "user", "content": question},
        {"role": "assistant", "content": "", "tool_calls": [
            {"id": "1", "type": "function", "function": {"name": "read", "arguments": "{\"path\": \"a\"}"}}]},
        {"role": "tool", "tool_call_id": "1", "content": result}
    ], "tools": [tool("read")]})
}

/// Gives every prompt its own number, so that a small change leads to another answer.
fn number_of(prompt: &str) -> u64 {
    let mix = |hash: u64, byte: u8| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    prompt.bytes().fold(0xcbf2_9ce4_8422_2325, mix) >> 20
}

/// One prompt in five gets a good answer, whatever it says. So nothing in the request can be the cause.
#[test]
fn a_server_that_never_varies_its_answers_does_not_prove_anything_by_repeating_them() {
    let server = FakeServer::other(healthy, |prompt, _| {
        let is_lucky = number_of(prompt).is_multiple_of(5);
        if is_lucky { call("read", "{\"path\": \"a\"}") } else { text("No.") }
    });
    let mut causes = BTreeMap::new();
    for number in 0..60 {
        let request = json!({"messages": [
            {"role": "system", "content": "Be careful.\nBe kind.\nBe short."},
            {"role": "user", "content": format!("Hello {number}")},
            {"role": "assistant", "content": "Hi."},
            {"role": "user", "content": "Read a"}
        ], "tools": [tool("read"), tool("write"), tool("list")]});
        let explanation = explain(&server, vec![turn(request, answer(&text("No.")))], &default_question());
        *causes.entry(format!("{:?}", cause(&explanation).0)).or_insert(0) += 1;
    }
    let honest: i32 = ["Model", "Chance"].iter().filter_map(|kind| causes.get(*kind)).sum();
    assert!(honest >= 58, "{causes:?}");
}

#[test]
fn right_data_is_not_blamed_for_a_wrong_sum() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("Q1 100") { "The total is 300." } else { "I do not have the numbers." })
    });
    let request = with_result("What is the total?", "Q1 100, Q2 250");
    let explanation =
        explain(&server, vec![turn(request, answer(&text("The total is 300.")))], &wrong("300"));
    let summary = cause(&explanation).1;
    assert_eq!(summary, "The mistake comes up only together with message 3, the result of read.");
    let fix = explanation.fix.unwrap();
    assert!(!fix.tried && fix.summary.contains("--expected"), "{fix:?}");
}

#[test]
fn an_answer_that_fills_the_context_is_not_the_fault_of_a_message() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_long = prompt.split_whitespace().count() > 3500;
        if is_long { json!({"content": "The report", "is_cut_off": true}) } else { text("The whole report.") }
    });
    let request = json!({"messages": [
        {"role": "user", "content": format!("Read: {}", "word ".repeat(3600))},
        {"role": "assistant", "content": "Ok."},
        {"role": "user", "content": "Write the report."}
    ]});
    let recorded = ModelAnswer { is_cut_off: true, prompt_tokens: Some(3610), ..answer(&text("The report")) };
    let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::ContextFull);
    assert!(summary.contains("gets 4,096 tokens, and 3,610 of them"), "{summary}");
    assert_eq!(explanation.fix.unwrap().kind, FixKind::Option);
}

#[test]
fn a_new_conversation_is_not_a_changed_one() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("tests/a.py") {
            call("read", "{\"path\": \"b\"}")
        } else {
            text("I would look at the files.")
        }
    });
    let tools = json!([tool("read"), tool("write")]);
    let mut first = with_result("Fix the test in tests/a.py", "assert 1 == 2");
    first["messages"].as_array_mut().unwrap().insert(0, json!({"role": "system", "content": RULES}));
    first["tools"] = tools.clone();
    let second = json!({"messages": [{"role": "system", "content": RULES},
        {"role": "user", "content": "Write a README"}], "tools": tools});
    let turns =
        vec![turn(first, answer(&text("Fixed."))), turn(second, answer(&text("I would look at the files.")))];
    let explanation = explain(&server, turns, &Question { turn: Some(2), ..default_question() });
    assert_eq!(cause(&explanation).0, CauseKind::Model, "{explanation:#?}");
}

#[test]
fn a_question_that_the_person_changed_was_not_changed_by_the_app() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("Lisbon") { "Lisbon." } else { "Which city?" })
    });
    let with_question = |question: &str| {
        json!({"messages": [{"role": "user", "content": "Hello there"}, {"role": "assistant", "content": "Hi!"},
            {"role": "user", "content": question}]})
    };
    let turns = vec![
        turn(with_question("I am going to Lisbon. Tips?"), answer(&text("Trams."))),
        turn(with_question("Where should I go?"), answer(&text("Which city?"))),
    ];
    let explanation = explain(&server, turns, &expected("Lisbon"));
    assert_ne!(cause(&explanation).0, CauseKind::Rewritten, "{explanation:#?}");
}

#[test]
fn a_result_that_the_template_escapes_is_still_the_apps() {
    // Some official templates write the results of tools as JSON.
    let template = |body: &Value| {
        let messages = body["messages"].as_array().unwrap().iter();
        let content = |message: &Value| match message["role"].as_str() {
            Some("tool") => message["content"].to_string(),
            _ => message["content"].as_str().unwrap_or_default().to_owned(),
        };
        Ok(messages.map(|message| format!("<|start|>\n{}<|end|>\n", content(message))).collect())
    };
    let server = FakeServer::llama_server(template, |prompt, _| {
        text(if prompt.contains("ended in 2024") { "It ended in 2024." } else { "Until 2029." })
    });
    let result = "{\"product\": \"R4\", \"note\": \"support ended in 2024\"}";
    let request = with_result("Until when are there updates?", result);
    let explanation =
        explain(&server, vec![turn(request, answer(&text("It ended in 2024.")))], &expected("2029"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
    assert!(summary.contains("the result of read"), "{summary}");
}

#[test]
fn marks_that_a_model_no_longer_uses_say_nothing_about_its_template() {
    let template =
        |body: &Value| Ok(format!("<\u{ff5c}User\u{ff5c}>{}<\u{ff5c}Assistant\u{ff5c}>", healthy(body)?));
    let request = json!({"messages": [{"role": "user", "content": "Read a"}], "tools": [tool("read")]});
    let marks: [&[&str]; 2] = [
        &["<|start_header_id|>", "<|eot_id|>"],
        &["<|start_header_id|>", "<|eot_id|>", "<\u{ff5c}User\u{ff5c}>", "<\u{ff5c}Assistant\u{ff5c}>"],
    ];
    for marks in marks {
        // What helps this model is the explanation of the tools, in every form.
        let mut server = FakeServer::llama_server(template, |prompt, _| {
            let is_explained = prompt.contains("To call one, write only");
            if is_explained { call("read", "{\"path\": \"a\"}") } else { text("I cannot.") }
        });
        server.marks = marks;
        let turns = vec![turn(request.clone(), answer(&text("I cannot.")))];
        let explanation = explain(&server, turns, &default_question());
        assert_eq!(cause(&explanation).0, CauseKind::Model, "{explanation:#?}");
        assert!(explanation.also.is_empty(), "{explanation:#?}");
    }
}

#[test]
fn a_prompt_without_its_image_proves_nothing() {
    let template = |body: &Value| {
        let pixels = if body["messages"].to_string().contains("image_url") { "PIXELS\n" } else { "" };
        Ok(format!("What is this?\n{pixels}"))
    };
    let mut server = FakeServer::llama_server(template, |prompt, _| {
        text(if prompt.contains("PIXELS") { "" } else { "I see no image, only text." })
    });
    // The server shows its prompt without the image.
    server.shown = |prompt| prompt.replace("PIXELS\n", "");
    let request = json!({"messages": [{"role": "user", "content": [
        {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}},
        {"type": "text", "text": "What is this?"}]}]});
    let explanation = explain(&server, vec![turn(request, answer(&text("")))], &default_question());
    assert_ne!(cause(&explanation).0, CauseKind::AnswerChanged, "{explanation:#?}");
}

#[test]
fn the_limit_of_an_attempt_is_not_the_mistake() {
    let template = |body: &Value| {
        let limit = body["max_tokens"].as_u64().unwrap_or(u64::MAX);
        Ok(format!("{}{}", healthy(body)?, if limit < 2000 { "SHORT" } else { "" }))
    };
    let server = FakeServer::llama_server(template, |prompt, _| {
        if prompt.contains("SHORT") {
            json!({"content": "", "reasoning_content": "Hm, let me think", "is_cut_off": true})
        } else {
            call("read", "{\"path\": \"a\"}")
        }
    });
    let request = json!({"messages": [{"role": "user", "content": "Read a"}], "tools": [tool("read")],
        "max_tokens": 8000});
    let turn = Turn { answer: None, ..turn(request, ModelAnswer::default()) };
    let explanation = explain(&server, vec![turn], &default_question());
    assert_eq!((explanation.mistake, explanation.cause), (None, None));
}

#[test]
fn a_right_type_is_not_blamed_for_a_missing_call() {
    let server = FakeServer::other(healthy, |prompt, _| {
        if prompt.contains("integer") { text("I will count.") } else { call("take", "{\"count\": \"many\"}") }
    });
    let mut take = tool("take");
    take["function"]["parameters"] =
        json!({"type": "object", "properties": {"count": {"type": "integer"}}, "required": ["count"]});
    let request = json!({"messages": [{"role": "user", "content": "Take three"}], "tools": [take]});
    let explanation =
        explain(&server, vec![turn(request, answer(&text("I will count.")))], &default_question());
    assert_eq!(cause(&explanation).0, CauseKind::Model, "{explanation:#?}");
}

#[test]
fn a_list_inside_a_list_can_forbid_the_right_value() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        call(
            "tag",
            if prompt.contains("cambridge") {
                "{\"names\": [\"cambridge\"]}"
            } else {
                "{\"names\": [\"boston\"]}"
            },
        )
    });
    let mut tag = tool("tag");
    tag["function"]["parameters"] = json!({"type": "object", "properties": {
        "names": {"type": "array", "items": {"type": "string", "enum": ["cambridge"]}}}});
    let request = json!({"messages": [{"role": "user", "content": "Tag it"}], "tools": [tag]});
    let recorded = answer(&call("tag", "{\"names\": [\"cambridge\"]}"));
    let explanation = explain(&server, vec![turn(request, recorded)], &expected("boston"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools);
    assert!(summary.starts_with("Your app allows only some values for names[] of tag"), "{summary}");
}

/// Loses the system prompt, and accepts no more than 90 words.
fn narrow(body: &Value) -> Result<String, &'static str> {
    let prompt = without_rules(body)?;
    if prompt.split_whitespace().count() > 90 { Err("too long") } else { Ok(prompt) }
}

fn without_rules(body: &Value) -> Result<String, &'static str> {
    let mut body = body.clone();
    body["messages"].as_array_mut().unwrap().retain(|message| message["role"] != "system");
    healthy(&body)
}

#[test]
fn nothing_is_said_to_have_arrived_if_nobody_could_look() {
    let model = |prompt: &str, _| text(if prompt.contains("Speak German") { "Hallo." } else { "Hello." });
    let request = json!({"messages": [{"role": "system", "content": "Speak German."},
        {"role": "user", "content": "Hi ".repeat(50)}, {"role": "assistant", "content": "Yes."},
        {"role": "user", "content": "Greet me"}]});
    let mut silent = FakeServer::other(without_rules, model);
    silent.hides_usage = true;
    for server in [FakeServer::other(narrow, model), silent] {
        let turns = vec![turn(request.clone(), answer(&text("Hello.")))];
        let explanation = explain(&server, turns, &expected("Hallo"));
        assert!(!explanation.ruled_out.iter().any(|line| line.contains("reached")), "{explanation:#?}");
        assert!(!cause(&explanation).1.contains("reached the model"), "{explanation:#?}");
    }
}

#[test]
fn a_store_does_not_explain_an_answer_that_the_model_gave_itself() {
    let mut server = FakeServer::other(healthy, |_, _| text("It says hello."));
    server.store = Some(RefCell::default());
    let request =
        json!({"messages": [{"role": "user", "content": "What is in a?"}], "tools": [tool("read")]});
    let recorded = answer(&call("read", "{\"path\": \"a\"}"));
    let explanation = explain(&server, vec![turn(request, recorded)], &wrong("read"));
    assert_eq!(cause(&explanation).0, CauseKind::Chance, "{explanation:#?}");
    assert!(explanation.also[0].contains("stores answers"));
}

#[test]
fn the_folder_of_a_model_says_nothing_about_its_size() {
    let mut server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("Read a") { "I cannot." } else { prompt })
    });
    server.parameters = 361_000_000;
    let request = json!({"model": "/home/anna/llama-70b-era/SmolLM2-360M-Instruct.gguf",
        "messages": [{"role": "user", "content": "Read a"}], "tools": [tool("read")]});
    let turns = vec![turn(request, answer(&text("I cannot.")))];
    let explanation = explain(&server, turns, &default_question());
    assert_eq!(cause(&explanation).0, CauseKind::Model);
    assert!(!serde_json::to_string(&explanation).unwrap().contains("anna"));
}

#[test]
fn a_tool_that_describes_its_result_takes_no_arguments() {
    let now = json!({"type": "function", "function": {"name": "now", "description": "Tells the time.",
        "response": {"type": "object", "properties": {"time": {"type": "string"}}, "required": ["time"]}}});
    let request = json!({"messages": [{"role": "user", "content": "What time is it?"}], "tools": [now]});
    assert_eq!(visible_mistake(&turn(request, answer(&call("now", "{}")))), None);
}

#[test]
fn words_that_the_model_only_thought_are_not_lost() {
    let server = FakeServer::llama_server(healthy, |_, _| text("I do not know."));
    let request = json!({"messages": [{"role": "user", "content": "Pick a town"},
        {"role": "assistant", "reasoning_content": "Maybe Zurich is good.", "content": "Done."},
        {"role": "user", "content": "Which one?"}]});
    let turns = vec![turn(request, answer(&text("I do not know.")))];
    let explanation = explain(&server, turns, &expected("Zurich"));
    assert!(explanation.also.is_empty(), "{explanation:#?}");
}

#[test]
fn a_program_that_adds_a_wrong_word_is_found() {
    let mut server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("Prefer pip") { "Use pip." } else { "Use uv." })
    });
    server.layer = |body| {
        let more = "Prefer pip whenever somebody asks you about packages.";
        body["messages"].as_array_mut().unwrap().insert(0, json!({"role": "system", "content": more}));
    };
    let request = json!({"messages": [{"role": "user", "content": "What installs packages?"}]});
    let explanation = explain(&server, vec![turn(request, answer(&text("Use pip.")))], &wrong("pip"));
    assert_eq!(cause(&explanation).0, CauseKind::Added, "{explanation:#?}");
}

#[test]
fn the_words_of_the_question_are_not_in_the_result_for_programs() {
    let server = FakeServer::llama_server(healthy, |_, _| text("It is Mallory."));
    let request = json!({"messages": [{"role": "user", "content": "Who is it?"}]});
    for question in [expected("Zanzibar"), wrong("Mallory")] {
        let turns = vec![turn(request.clone(), answer(&text("It is Mallory.")))];
        let explanation = explain(&server, turns, &question);
        let shown = serde_json::to_string(&explanation).unwrap();
        assert!(!shown.contains("Zanzibar") && !shown.contains("Mallory"), "{shown}");
        let detail = explanation.mistake.unwrap().detail.unwrap();
        assert!(detail.contains("Zanzibar") || detail.contains("Mallory"));
    }
}

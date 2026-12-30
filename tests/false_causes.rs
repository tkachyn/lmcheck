//! Situations in which something that is not the cause looks like it. No cause is better than a wrong one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use std::cell::RefCell;
use std::collections::BTreeMap;

use culp_core::{
    CauseKind, FixKind, Level, ModelAnswer, Options, Pace, Question, Session, Turn, explain_with,
    visible_mistake,
};
use made_up::{
    FakeServer, MARKS, answer, call, cause, chat_ml, default_question, expected, explain, healthy, say, text,
    tool, turn, wrong,
};
use serde_json::{Value, json};

const RULES: &str = "You are a coding agent. Use the tools to work on the files of the user.";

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
        let kind = explanation.cause.map(|cause| cause.kind);
        *causes.entry(format!("{kind:?}")).or_insert(0) += 1;
    }
    let honest: i32 = ["None", "Some(Chance)"].iter().filter_map(|kind| causes.get(*kind)).sum();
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
    assert_eq!(explanation.cause, None);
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
    assert_eq!(explanation.cause, None);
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
        assert_eq!(explanation.cause, None);
        assert_eq!(explanation.also.len(), 1);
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
    assert_eq!(explanation.cause, None);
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
    assert_eq!(explanation.cause, None);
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
        let fix = &explanation.fix.as_ref().unwrap().summary;
        assert!(
            explanation.cause.is_none() && fix.contains("may not even reach the model"),
            "{explanation:#?}"
        );
    }
}

#[test]
fn a_stored_answer_can_be_one_that_the_model_gave_itself() {
    let mut server = FakeServer::other(healthy, |_, _| text("It says hello."));
    server.store = Some(RefCell::default());
    let request =
        json!({"messages": [{"role": "user", "content": "What is in a?"}], "tools": [tool("read")]});
    let recorded = answer(&call("read", "{\"path\": \"a\"}"));
    let explanation = explain(&server, vec![turn(request, recorded)], &wrong("read"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Stored, "{explanation:#?}");
    assert!(!summary.contains("was not asked"), "{summary}");
}

#[test]
fn a_store_does_not_explain_what_the_model_writes_without_it() {
    let model = |prompt: &str, _| {
        if prompt.contains("Always read") { call("read", "{\"path\": \"a\"}") } else { text("Hello.") }
    };
    for mut server in [FakeServer::other(healthy, model), FakeServer::llama_server(healthy, model)] {
        server.store = Some(RefCell::default());
        let request = json!({"tools": [tool("read")], "messages": [
            {"role": "user", "content": "Always read"}, {"role": "assistant", "content": "Yes."},
            {"role": "user", "content": "Greet me"}]});
        let recorded = answer(&call("read", "{\"path\": \"a\"}"));
        let explanation = explain(&server, vec![turn(request, recorded)], &wrong("read"));
        assert_eq!(cause(&explanation).0, CauseKind::Conversation, "{explanation:#?}");
        assert!(explanation.also[0].contains("stores answers"));
    }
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
    assert_eq!(explanation.cause, None);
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

#[test]
fn a_model_that_any_change_tips_shows_no_cause() {
    // Wrong only for exactly this request.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_same = prompt == "Be kind.\nnull\nHi.\nnull\nHello.\nnull\nWho wrote it?\nnull\n";
        text(if is_same { "It was Mallory." } else { "It was Alice." })
    });
    let messages = [
        say("system", "Be kind."),
        say("user", "Hi."),
        say("assistant", "Hello."),
        say("user", "Who wrote it?"),
    ];
    let request = json!({"messages": messages, "top_k": 3});
    let turns = vec![turn(request, answer(&text("It was Mallory.")))];
    let explanation = explain(&server, turns, &expected("Alice"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Chance, "{explanation:#?}");
    assert_eq!(explanation.cause.as_ref().unwrap().level, Level::Likely);
    assert!(summary.starts_with("The model is undecided here: a word of thanks"), "{summary}");
    assert!(!explanation.fix.unwrap().tried);
}

#[test]
fn a_part_is_not_the_cause_if_any_other_one_does_as_well() {
    let model = |prompt: &str, _| {
        let is_whole = !prompt.contains("(left out)") && prompt.matches("Note").count() == 5;
        text(if is_whole { "It was Mallory." } else { "It was Alice." })
    };
    let server = FakeServer::llama_server(healthy, model);
    let notes = |text: &dyn Fn(u32) -> String| {
        let notes = (1..=5).flat_map(|number| [say("user", &text(number)), say("assistant", "All right.")]);
        json!({"messages": notes.chain([say("user", "Who wrote it?")]).collect::<Vec<_>>()})
    };
    let short = notes(&|number| format!("Note {number}."));
    let turns = vec![turn(short, answer(&text("It was Mallory.")))];
    let explanation = explain(&server, turns, &expected("Alice"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Chance, "{explanation:#?}");
    assert!(summary.contains("leaving out any small part of the conversation"), "{summary}");

    // Here only the length counts, whatever stands in the notes.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.len() > 9000 { "It was Mallory." } else { "It was Alice." })
    });
    let long = notes(&|number| format!("Note {number}: {}", "Nothing new here. ".repeat(110)));
    let turns = vec![turn(long, answer(&text("It was Mallory.")))];
    let explanation = explain(&server, turns, &expected("Alice"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
    assert!(summary.starts_with("The conversation is too long for this model."), "{summary}");
}

/// Something changes on the server while it is asked, so every later answer is better.
#[test]
fn a_mistake_that_ends_by_itself_was_not_ended_by_a_change() {
    let server = FakeServer::llama_server(healthy, |_, seed| {
        text(if seed <= 5 { "It was Mallory." } else { "It was Alice." })
    });
    let request = json!({"messages": [say("system", "Be kind."), say("user", "Who wrote it?")], "top_k": 3});
    let turns = vec![turn(request, answer(&text("It was Mallory.")))];
    let options = Options::new("http://127.0.0.1:1").unwrap();
    let session = Session { server: None, turns };
    let explanation = explain_with(&server, &options, &session, &expected("Alice"), &|_| {});
    assert_eq!(explanation.cause, None, "{explanation:#?}");
}

const STAFF: &str =
    "Name, team, phone\nSara Lund, Support, 214\nSara Berg, Sales, 217\nTom Reuter, Support, 219";

/// A model that cannot tell two rows apart, and takes the first of them that is there.
fn takes_the_wrong_row(prompt: &str, _: u64) -> Value {
    text(match (prompt.contains("217"), prompt.contains("214")) {
        (true, _) => "Sara Berg has 217.",
        (_, true) => "Sara Lund has 214.",
        _ => prompt,
    })
}

#[test]
fn a_right_row_is_not_blamed_because_the_model_took_it() {
    let mut server = FakeServer::llama_server(healthy, takes_the_wrong_row);
    let mut request = with_result("Which number has Sara from support?", STAFF);
    let turns = |request: &Value| vec![turn(request.clone(), answer(&text("Sara Berg has 217.")))];
    let explanation = explain(&server, turns(&request), &expected("214"));
    assert_eq!(explanation.cause, None, "{explanation:#?}");

    // What is known about the model explains it better.
    server.parameters = 494_000_000;
    request["model"] = "qwen2.5-3b-instruct".into();
    let explanation = explain(&server, turns(&request), &expected("214"));
    assert_eq!(cause(&explanation).0, CauseKind::OtherModel, "{explanation:#?}");
}

#[test]
fn a_second_value_for_the_same_thing_is_the_cause() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("8080") { "Port 8080." } else { "Port 9090." })
    });
    let config = "host: alpha\nport: 8080\nuser: web\nport: 9090";
    let request = with_result("Which port does it use?", config);
    let explanation = explain(&server, vec![turn(request, answer(&text("Port 8080.")))], &expected("9090"));
    let summary = cause(&explanation).1;
    assert!(summary.contains("line 2 of message 3, the result of read"), "{summary}");
}

#[test]
fn a_wrong_example_is_found_and_not_the_task() {
    // Knows the task only from the rules, and the label only from the example.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let has_example = prompt.contains("cannot log in.\nnull\nbilling");
        let label = if has_example { "billing" } else { "account" };
        let long = "You can reset your password on the page for your account. Ask support if that does not help you.";
        text(if prompt.contains("one word") { label } else { long })
    });
    let request = json!({"messages": [
        say("system", "Sort the tickets. Answer with one word: billing or account."),
        say("user", "Send me the invoice."), say("assistant", "billing"),
        say("user", "I cannot log in."), say("assistant", "billing"),
        say("user", "Close it."), say("assistant", "account"),
        say("user", "My password is wrong.")
    ]});
    let explanation = explain(&server, vec![turn(request, answer(&text("billing")))], &wrong("billing"));
    let summary = cause(&explanation).1;
    assert!(summary.contains("messages 4 and 5"), "{explanation:#?}");
    assert_eq!(explanation.quote.as_deref(), Some("I cannot log in.: billing"));
}

#[test]
fn asking_again_is_right_while_something_is_running() {
    let again = answer(&call("read", "{\"path\": \"a\"}"));
    let mistake =
        |result: &str| visible_mistake(&turn(with_result("Wait for the build", result), again.clone()));
    assert_eq!(mistake("{\"state\": \"running\"}"), None);
    assert!(mistake("{\"state\": \"done\"}").unwrap().contains("again"));
    // In a long text, such words are about something else.
    assert!(mistake(&"The server is running.\n".repeat(40)).unwrap().contains("again"));
}

#[test]
fn a_tool_that_was_not_offered_cannot_be_expected() {
    let server = FakeServer::llama_server(healthy, |_, _| text("Title"));
    let title = json!({"messages": [say("user", "Write a title.")]});
    let work = json!({"messages": [say("user", "Read a")], "tools": [tool("read")]});
    let turns =
        || vec![turn(title.clone(), answer(&text("Title"))), turn(work.clone(), answer(&text("Title")))];
    let explain_turn =
        |number| explain(&server, turns(), &Question { turn: Some(number), ..expected("read") });
    let error = explain_turn(1).error.unwrap();
    assert!(error.message.contains("did not offer the tool"), "{error:?}");
    assert_eq!(explain_turn(2).error, None);
}

#[test]
fn a_tool_that_the_same_conversation_had_before_is_missed() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("gauge") {
            call("gauge", "{\"place\": \"Weir\"}")
        } else {
            text("It is 1.55 meters.")
        }
    });
    let rules =
        say("system", "Answer the question that the user asks now, with regard to what was said before.");
    let first = say("user", "@agent what is the level at the bridge?");
    let old = json!({"messages": [rules, first], "tools": [tool("gauge")]});
    let said = say("assistant", "It is 1.32 meters.");
    let new = json!({"messages": [rules, first, said, say("user", "And at the weir?")]});
    let turns =
        vec![turn(old, answer(&text("It is 1.32 meters."))), turn(new, answer(&text("It is 1.55 meters.")))];
    let explanation = explain(&server, turns, &Question { turn: Some(2), ..expected("gauge") });
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools, "{explanation:#?}");
    assert!(summary.contains("did not send the tool gauge") && summary.contains("Request 1"), "{summary}");

    // A title for the same conversation is another task.
    let read = json!({"messages": [rules, first], "tools": [tool("gauge")]});
    let title = json!({"messages": [say("system", "Write a title for this conversation."), first],
        "tools": [tool("save_title")]});
    let turns =
        vec![turn(read, answer(&call("gauge", "{}"))), turn(title, answer(&text("Water at the bridge")))];
    for number in [None, Some(2)] {
        let question = Question { turn: number, ..expected("gauge") };
        let error = explain(&server, turns.clone(), &question).error.unwrap();
        assert!(error.message.contains("did not offer the tool"), "{error:?}");
    }
}

#[test]
fn a_result_without_data_cannot_lead_to_the_answer() {
    let server = FakeServer::llama_server(healthy, |_, _| text("At 12:10."));
    let explain_result = |result: &str| {
        let request = with_result("When does it leave?", result);
        explain(&server, vec![turn(request, answer(&text("At 12:10.")))], &expected("14:35"))
    };
    let mut request = with_result("When does it leave?", "14:35");
    let messages = request["messages"].as_array_mut().unwrap();
    messages.pop();
    messages.extend([say("assistant", "It leaves soon."), say("user", "And when exactly?")]);
    let explanation = explain(&server, vec![turn(request, answer(&text("At 12:10.")))], &expected("14:35"));
    assert!(cause(&explanation).1.contains("the tool call in message 2, without the result"));
    let explanation = explain_result("Tool execution succeeded.");
    assert!(cause(&explanation).1.contains("only a sentence that says that the call worked"));
    let explanation = explain_result("[object Object]");
    let summary = cause(&explanation).1;
    assert!(
        summary.contains("message 3, the result of read, there is only \"[object Object]\""),
        "{summary}"
    );
    let fix = explanation.fix.unwrap();
    assert!(!fix.tried && fix.summary.contains("JSON"), "{fix:?}");
    assert_eq!(explain_result("It leaves in the afternoon.").cause, None);
}

#[test]
fn a_list_that_the_app_cut_is_blamed_only_if_the_answer_comes_from_it() {
    const MARK: &str = "(File list truncated. Look for the rest.)";
    let explain_with = |model: fn(&str, u64) -> Value, asked: &str, said: &str| {
        let question = format!("{asked}\n\nbackend/a.py\nbackend/b.py\nadmin/b.ts\n\n{MARK}");
        let request = json!({"messages": [say("user", &question)]});
        let server = FakeServer::llama_server(healthy, model);
        explain(&server, vec![turn(request, answer(&text(said)))], &expected("courier-app"))
    };
    let reads = |prompt: &str, _| {
        text(if prompt.contains("courier-app") { "backend, admin, courier-app" } else { "backend, admin" })
    };
    let explanation = explain_with(reads, "Which folders are there?", "backend, admin");
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
    assert!(summary.contains("was left out, as a line there says"), "{summary}");
    assert_eq!(explanation.cause.as_ref().unwrap().level, Level::Likely);
    assert_eq!(explanation.quote.as_deref(), Some(MARK));

    // The answer is not from the list, and then the model cannot do it.
    let guesses =
        |prompt: &str, _| text(if prompt.contains("courier-app") { "courier-app" } else { "Vienna" });
    let explanation = explain_with(guesses, "What do we call it?", "Vienna");
    assert_eq!(explanation.cause, None, "{explanation:#?}");
    let explanation = explain_with(|_, _| text("backend"), "Which folders are there?", "backend");
    assert_eq!(explanation.cause, None, "{explanation:#?}");
    let note = explanation.also.iter().find(|also| also.contains("a part of it was left out"));
    assert!(note.is_some_and(|note| !note.contains("File list")), "{explanation:#?}");
    assert_eq!(explanation.quote.as_deref(), Some(MARK));
}

#[test]
fn a_model_that_repeats_its_own_empty_calls_is_told_from_one_that_cannot_do_it() {
    let step = |id: &str| {
        let calls = json!([{"id": id, "type": "function",
            "function": {"name": "query", "arguments": "{\"path\": \"\"}"}}]);
        [
            json!({"role": "assistant", "content": "", "tool_calls": calls}),
            json!({"role": "tool", "tool_call_id": id, "content": ""}),
        ]
    };
    let mut messages = vec![say("user", "What is the sum of all invoices?")];
    for id in ["call_1", "call_2"] {
        messages.extend(step(id));
        messages.push(say("user", "Continue."));
    }
    let request = json!({"messages": messages, "tools": [tool("query")]});
    let wrong = answer(&call("query", "{\"path\": \"\"}"));
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_repeated = prompt.contains("call_1")
            || prompt.contains("\\\"path\\\": \\\"\\\"")
            || prompt.contains("{\"path\": \"\"}");
        call("query", if is_repeated { "{\"path\": \"\"}" } else { "{\"path\": \"from invoices\"}" })
    });
    let explanation =
        explain(&server, vec![turn(request.clone(), wrong.clone())], &expected("from invoices"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Conversation, "{explanation:#?}");
    assert!(summary.contains("the same call of query twice already"), "{summary}");
    assert!(summary.contains("Nothing is in any of their results"), "{summary}");

    let server = FakeServer::llama_server(healthy, |_, _| call("query", "{\"path\": \"\"}"));
    let explanation = explain(&server, vec![turn(request, wrong)], &expected("from invoices"));
    assert_eq!(explanation.cause, None, "{explanation:#?}");
}

#[test]
fn a_model_that_does_what_a_result_says_is_not_blamed_for_repeating() {
    let calls = json!([{"id": "call_1", "type": "function",
        "function": {"name": "query", "arguments": "{\"path\": \"invoices\"}"}}]);
    let messages = json!([
        say("user", "What is the sum of all invoices? The archive has them as well."),
        {"role": "assistant", "content": "", "tool_calls": calls},
        {"role": "tool", "tool_call_id": "call_1", "content": "Busy. Send the same call again."},
    ]);
    let request = json!({"messages": messages, "tools": [tool("query")]});
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_told = prompt.contains("the same call again");
        call("query", if is_told { "{\"path\": \"invoices\"}" } else { "{\"path\": \"archive\"}" })
    });
    let wrong = answer(&call("query", "{\"path\": \"invoices\"}"));
    let explanation = explain(&server, vec![turn(request, wrong)], &expected("archive"));
    let summary = cause(&explanation).1;
    assert!(!summary.contains("same call of query"), "{summary}");
}

#[test]
fn a_value_from_the_example_of_a_tool_is_found_there() {
    fn wrong() -> Value {
        call("task", "{\"path\": \"code-reviewer\"}")
    }
    fn right() -> Value {
        call("task", "{\"path\": \"general\"}")
    }
    let request = |description: &str| {
        let mut task = tool("task");
        task["function"]["description"] = description.into();
        json!({"messages": [say("user", "Look at the module.")], "tools": [task]})
    };
    let text =
        "Starts an agent.\nTypes: general, explore.\nIt works alone.\nExample: use code-reviewer.\nBe exact.";
    let server =
        FakeServer::llama_server(
            healthy,
            |prompt, _| {
                if prompt.contains("code-reviewer") { wrong() } else { right() }
            },
        );
    let explanation = explain(&server, vec![turn(request(text), answer(&wrong()))], &expected("general"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools, "{explanation:#?}");
    assert!(summary.contains("the description of the tool task, which has it in line 4"), "{summary}");
    assert_eq!(explanation.quote.as_deref(), Some("Example: use code-reviewer."));

    // One of the values that the tool offers is no example, even if the model takes the wrong one of them.
    let offers = "Starts an agent.\n- code-reviewer: for code.\n- general: for all else.\nIt works alone.";
    let explanation = explain(&server, vec![turn(request(offers), answer(&wrong()))], &expected("general"));
    let summary = explanation.cause.map(|cause| cause.summary).unwrap_or_default();
    assert!(!summary.contains("the wrong value from"), "{summary}");

    // A model that is lost in a long text does better without any line of it.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_whole =
            ["It works alone", "code-reviewer", "Be exact"].iter().all(|part| prompt.contains(part));
        if is_whole { wrong() } else { right() }
    });
    let explanation = explain(&server, vec![turn(request(text), answer(&wrong()))], &expected("general"));
    let summary = explanation.cause.map(|cause| cause.summary).unwrap_or_default();
    assert!(!summary.contains("the wrong value from"), "{summary}");

    // Without an example, this one makes up another value, so only the right one there shows that it copies.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let after = prompt.split("Example: use ").nth(1).and_then(|rest| rest.split('.').next());
        call("task", &json!({"path": after.unwrap_or("helper")}).to_string())
    });
    let explanation = explain(&server, vec![turn(request(text), answer(&wrong()))], &expected("general"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools, "{explanation:#?}");
    assert!(summary.contains("copies the wrong value from the description of the tool task"), "{summary}");

    // This one says no value that it does not know, so the right one there only makes the rule clearer.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("Example: use general") { right() } else { wrong() }
    });
    let explanation = explain(&server, vec![turn(request(text), answer(&wrong()))], &expected("general"));
    let summary = explanation.cause.map(|cause| cause.summary).unwrap_or_default();
    assert!(!summary.contains("the wrong value from"), "{summary}");
}

#[test]
fn a_question_about_an_earlier_answer_shows_where_it_can_be_gone() {
    let server = FakeServer::llama_server(healthy, |_, _| text("I do not know."));
    let explain_question = |question: &str| {
        let mut request = with_result("What do you recommend?", "Nothing special.");
        let messages = request["messages"].as_array_mut().unwrap();
        messages.extend([say("assistant", "Done."), say("user", question)]);
        explain(&server, vec![turn(request, answer(&text("I do not know.")))], &expected("45 seconds"))
    };
    let has_note = |explanation: &culp_core::Explanation| {
        explanation.also.iter().any(|also| also.contains("did not keep it"))
    };
    let explanation = explain_question("How many seconds was it that you recommended?");
    assert!(has_note(&explanation) && explanation.cause.is_none(), "{explanation:#?}");
    assert!(!has_note(&explain_question("How many seconds are there?")));
}

#[test]
fn an_app_that_sent_every_result_is_not_blamed_for_a_missing_one() {
    let server = FakeServer::llama_server(healthy, |_, _| text("At 12:10."));
    let explain_chat = |messages: Vec<Value>, tools: Vec<Value>| {
        let request = json!({"messages": messages, "tools": tools});
        explain(&server, vec![turn(request, answer(&text("At 12:10.")))], &expected("14:35"))
    };
    let calls = |name: &str, id: &str| {
        json!({"role": "assistant", "content": "", "tool_calls": [{"id": id, "type": "function",
            "function": {"name": name, "arguments": "{\"path\": \"plan.txt\"}"}}]})
    };
    let result = |id: &str, text: &str| json!({"role": "tool", "tool_call_id": id, "content": text});
    let ask = || say("user", "When does it leave?");

    // The sentence is all that such a tool has to say.
    let state = explain_chat(
        vec![ask(), calls("get_order_status", "1"), result("1", "Order created")],
        vec![tool("get_order_status")],
    );
    // The tool only does something, and the answer is in the instructions.
    let known = explain_chat(
        vec![say("system", "Trains leave at 14:35."), ask(), calls("read", "1"), result("1", "Saved.")],
        vec![tool("read")],
    );
    // What the person says is the result.
    let asked = explain_chat(
        vec![
            say("user", "Book it."),
            calls("ask_user", "1"),
            say("user", "The one to Paris. When does it leave?"),
        ],
        vec![tool("ask_user")],
    );
    for explanation in [&state, &known, &asked] {
        assert!(
            explanation.cause.as_ref().is_none_or(
                |cause| cause.kind != CauseKind::Conversation && cause.kind != CauseKind::Rewritten
            ),
            "{explanation:#?}"
        );
    }
    // The person stopped one of two calls.
    let stopped = explain_chat(
        vec![
            say("user", "Look."),
            calls("read", "1"),
            say("assistant", "I stopped."),
            ask(),
            calls("read", "2"),
            result("2", "It leaves in the afternoon."),
        ],
        vec![tool("read")],
    );
    assert_eq!(stopped.cause, None, "{stopped:#?}");
    assert!(stopped.also.iter().any(|note| note.contains("message 2, without the result")), "{stopped:#?}");
}

#[test]
fn a_number_that_is_rounded_on_the_way_is_not_the_models_mistake() {
    let mut server = FakeServer::llama_server(healthy, |_, _| call("pay", "{\"path\": 9318264750183927}"));
    server.reader = |mut message| {
        let arguments = &mut message["tool_calls"][0]["function"]["arguments"];
        *arguments = arguments.as_str().unwrap().replace(": 9318264750183927", ": 9318264750183928").into();
        message
    };
    // As a string it would arrive, but the type is not what is wrong.
    server.model = |prompt, _| {
        let is_number = prompt.contains("integer");
        call(
            "pay",
            if is_number { "{\"path\": 9318264750183927}" } else { "{\"path\": \"9318264750183927\"}" },
        )
    };
    let mut pay = tool("pay");
    pay["function"]["parameters"]["properties"]["path"]["type"] = "integer".into();
    let request = json!({"messages": [say("user", "Pay to 9318264750183927")], "tools": [pay]});
    let received = answer(&call("pay", "{\"path\": 9318264750183928}"));
    let explanation = explain(&server, vec![turn(request, received)], &expected("9318264750183927"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::AnswerChanged, "{explanation:#?}");
    assert!(summary.contains("received a rounded one"), "{summary}");
}

#[test]
fn only_the_token_that_matters_is_named() {
    let template = |body: &Value| Ok(format!("{}{}", healthy(body)?, body["logit_bias"]));
    let server = FakeServer::llama_server(template, |prompt, _| {
        text(if prompt.contains("\"66\"") { "values.yml" } else { "values.yaml" })
    });
    let request = json!({"messages": [say("user", "Which file?")],
        "logit_bias": {"65": -100, "66": -100, "67": -100}});
    let explanation = explain(&server, vec![turn(request, answer(&text("values.yml")))], &expected("yaml"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Settings, "{explanation:#?}");
    assert!(summary.contains("token 66 in logit_bias, which is \"B\" for this model"), "{summary}");
}

#[test]
fn a_model_that_is_only_distracted_is_not_too_weak() {
    // Three things are too much for it, whichever they are.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let count =
            ["Rules", "Does read.", "Does write.", "Old talk"].iter().filter(|part| prompt.contains(**part));
        text(if count.count() > 0 { "Port 8080." } else { "Port 9090." })
    });
    let request = json!({"messages": [
        say("system", "Rules."), say("user", "Old talk."), say("assistant", "The port is 9090."),
        say("user", "Which port?")
    ], "tools": [tool("read"), tool("write")]});
    let explanation =
        explain(&server, vec![turn(request.clone(), answer(&text("Port 8080.")))], &expected("9090"));
    // That it can do it alone says what to do, but not what is wrong.
    assert_eq!(explanation.cause, None, "{explanation:#?}");
    let fix = explanation.fix.as_ref().unwrap();
    assert!(fix.tried && fix.summary.contains("nothing but the question"), "{explanation:#?}");

    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("Which port") { "Port 8080." } else { prompt })
    });
    let explanation = explain(&server, vec![turn(request, answer(&text("Port 8080.")))], &expected("9090"));
    assert_eq!(explanation.cause, None);
    let has_said =
        explanation.ruled_out.iter().any(|text| text.contains("nothing but the question and the text"));
    assert!(has_said, "{explanation:#?}");
}

/// A message whose second text says which port is right.
fn two_texts() -> Value {
    json!([{"type": "text", "text": "Which port does the file name?"},
           {"type": "text", "text": "[Attached: notes] The port is 9090 today."}])
}

/// Passes on only the first text of every message.
fn first_text_only(body: &mut Value) {
    for message in body["messages"].as_array_mut().unwrap() {
        if let Some(first) = message["content"].get(0).and_then(|piece| piece.get("text")).cloned() {
            message["content"] = first;
        }
    }
}

#[test]
fn a_lost_attachment_is_found_behind_a_lost_system_prompt() {
    let model = |prompt: &str, _| {
        // Undecided without the attachment, so that harmless words seem to help.
        text(if prompt.contains("9090") || prompt.contains("hank") { "Port 9090." } else { "Port 8080." })
    };
    let request = json!({"messages": [say("system", "Be short."), {"role": "user", "content": two_texts()}]});
    let mut server = FakeServer::llama_server(without_rules, model);
    server.layer = first_text_only;
    let recorded = answer(&text("Port 8080."));
    let explanation = explain(&server, vec![turn(request.clone(), recorded.clone())], &expected("9090"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::NeverArrived, "{explanation:#?}");
    assert!(summary.starts_with("Part 2 of 2 of the last message of the user never"), "{summary}");
    assert!(explanation.quote.as_ref().unwrap().starts_with("[Attached: notes]"));
    assert!(explanation.fix.as_ref().unwrap().summary.contains("program between it and the model server"));
    assert!(explanation.also[0].starts_with("Your system prompt never reached"), "{explanation:#?}");

    let template: fn(&Value) -> Result<String, &'static str> = |body| {
        let mut body = body.clone();
        first_text_only(&mut body);
        healthy(&body)
    };
    let server = FakeServer::llama_server(template, model);
    let explanation = explain(&server, vec![turn(request, recorded)], &expected("9090"));
    assert!(
        explanation.fix.as_ref().unwrap().summary.contains("correct the chat template"),
        "{explanation:#?}"
    );
}

#[test]
fn what_the_model_never_read_is_the_cause_even_if_it_is_too_weak() {
    // It never finds the port in a longer text, but it does if it is asked for nothing else.
    let model = |prompt: &str, _| {
        text(if prompt.contains("9090") && !prompt.contains("Be short") {
            "Port 9090."
        } else {
            "Which one?"
        })
    };
    let last_only: fn(&Value) -> Result<String, &'static str> = |body| {
        let mut body = body.clone();
        let messages = body["messages"].as_array_mut().unwrap();
        let last = messages.len() - 1;
        let mut index = 0..;
        messages.retain(|message| index.next() == Some(last) || message["role"] == "system");
        healthy(&body)
    };
    let request = json!({"messages": [say("system", "Be short."), say("user", "My port is 9090."),
        say("assistant", "Good."), say("user", "Which port do I use?")]});
    let recorded = answer(&text("Which one?"));
    let explanation = explain(
        &FakeServer::llama_server(last_only, model),
        vec![turn(request, recorded)],
        &expected("9090"),
    );
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::NeverArrived, "{explanation:#?}");
    assert!(summary.starts_with("Messages 2 to 3 of 4 never reached the model."), "{summary}");
    assert!(summary.ends_with("What you expected is in there."), "{summary}");
}

#[test]
fn a_tool_that_the_app_forgot_is_missed_by_name() {
    let calls = |prompt: &str, _| {
        call(if prompt.contains("\"name\":\"tracker\"") { "tracker" } else { "read" }, "{\"path\": \"a\"}")
    };
    let request = |rules: &str| json!({"messages": [say("system", rules), say("user", "Who works on ticket 7?")], "tools": [tool("read")]});
    let recorded = answer(&call("read", "{\"path\": \"a\"}"));
    let server = FakeServer::llama_server(healthy, calls);
    let turns = |rules: &str| vec![turn(request(rules), recorded.clone())];
    let explanation =
        explain(&server, turns("Be kind.\nThe issue tracker is connected."), &expected("tracker"));
    assert_eq!(cause(&explanation).0, CauseKind::Tools);
    assert!(cause(&explanation).1.starts_with("A tool is missing."), "{explanation:#?}");
    // Nothing says that there is such a tool.
    let explanation = explain(&server, turns("Put the word tracker into the path."), &expected("tracker"));
    assert_eq!(explanation.cause, None, "{explanation:#?}");
}

#[test]
fn a_tool_that_is_only_named_in_a_list_of_tools_is_missed() {
    let calls = |prompt: &str, _| {
        let is_there = prompt.contains("\"name\":\"stock__get_level\"");
        let has_order = prompt.contains("load_tool first");
        call(if is_there && !has_order { "stock__get_level" } else { "read" }, "{\"path\": \"a\"}")
    };
    let explain_with = |rules: &str| {
        let request = json!({"messages": [say("system", rules), say("user", "How many drills are left?")], "tools": [tool("read")]});
        let recorded = answer(&call("read", "{\"path\": \"a\"}"));
        let server = FakeServer::llama_server(healthy, calls);
        explain(&server, vec![turn(request, recorded)], &expected("stock__get_level"))
    };
    let list = "stock__list_low: Articles that run out\nstock__get_level: Quantity of one article\n";
    let explanation = explain_with(&format!("Be kind.\n## Tools to load first\n\n{list}"));
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools, "{explanation:#?}");
    assert!(summary.starts_with("A tool is missing."), "{summary}");
    assert!(explanation.fix.unwrap().summary.contains("only names it"));

    // The list says that something else comes first.
    let rules =
        format!("Be kind.\n## Tools\nCall load_tool first.\n<list>\n{list}</list>\n## Style\nBe short.");
    let explanation = explain_with(&rules);
    let (kind, summary) = cause(&explanation);
    assert_eq!(kind, CauseKind::Tools, "{explanation:#?}");
    assert!(summary.contains("only named in a list"), "{summary}");

    // This one never calls it, but without it, it could not.
    let server = FakeServer::llama_server(healthy, |_, _| call("read", "{\"path\": \"a\"}"));
    let request = json!({"messages": [say("system", &rules), say("user", "How many drills?")], "tools": [tool("read")]});
    let recorded = answer(&call("read", "{\"path\": \"a\"}"));
    let explanation = explain(&server, vec![turn(request, recorded)], &expected("stock__get_level"));
    let cause = explanation.cause.as_ref().unwrap();
    assert_eq!((cause.kind, cause.level), (CauseKind::Tools, Level::Likely));
    assert!(cause.summary.contains("This may not be all"), "{}", cause.summary);

    // Lists of something else.
    for title in ["Reports of last week", "Command line tools", "Skills that you load with the tool skill"] {
        let explanation = explain_with(&format!("Use the tools.\nBe kind.\n## {title}\n\n{list}"));
        let summary = explanation.cause.map(|cause| cause.summary).unwrap_or_default();
        assert!(!summary.contains("A tool is missing"), "{title}: {summary}");
    }
}

/// With or without a tool, both can be fine. That a model does not always choose the same is no mistake.
#[test]
fn an_answer_that_only_sometimes_uses_a_tool_is_no_mistake() {
    let models: [fn(&str, u64) -> Value; 2] = [
        |_, seed| if seed % 3 == 0 { call("read", "{\"path\": \"a\"}") } else { text("It opens at nine.") },
        // Only the recorded answer had no call.
        |_, _| call("read", "{\"path\": \"a\"}"),
    ];
    for model in models {
        let server = FakeServer::llama_server(healthy, model);
        let request = json!({"messages": [say("user", "When does the shop open?")], "tools": [tool("read")]});
        let turns = vec![turn(request, answer(&text("It opens at nine.")))];
        let explanation = explain(&server, turns, &default_question());
        assert_eq!((&explanation.cause, &explanation.mistake), (&None, &None), "{explanation:#?}");
        assert!(explanation.fix.is_none());
        assert!(explanation.also.iter().any(|note| note.contains("--expected")), "{:?}", explanation.also);
    }
}

/// An answer that ended because it filled the context.
fn filled(text: &str, prompt: u64, written: Option<u64>) -> ModelAnswer {
    let pace = written.map(|written_tokens| Pace { written_tokens, ..Pace::default() });
    ModelAnswer {
        status: 200,
        text: text.to_owned(),
        is_cut_off: true,
        prompt_tokens: Some(prompt),
        pace,
        ..ModelAnswer::default()
    }
}

/// A model that does not stop fills every context. More room does not help it.
#[test]
fn a_model_that_never_stops_does_not_need_more_context() {
    fn endless(_: &str, seed: u64) -> Value {
        json!({"content": format!("Hello {seed}! And then the next thing, and so on"), "is_cut_off": true})
    }
    let request = json!({"messages": [say("user", "Say hello to the team.")]});
    let story = (0..900).map(|day| format!("On day {day} they met. ")).collect::<String>();
    let circles = "I hope this helps! Let me know if you have any other questions. ".repeat(200);
    for words in [story, circles] {
        let server = FakeServer::llama_server(healthy, endless);
        let turns = vec![turn(request.clone(), filled(&words, 30, Some(4066)))];
        let explanation = explain(&server, turns, &default_question());
        let (kind, summary) = cause(&explanation);
        assert_eq!(kind, CauseKind::WrongFormat, "{explanation:#?}");
        assert!(summary.contains("does not stop"), "{summary}");
    }
}

/// Why it does not stop shows if culp writes the prompt itself.
#[test]
fn says_why_a_model_never_stops() {
    fn endless(before: &str) -> Value {
        json!({"content": format!("{before}{}", "And so on. ".repeat(300)), "is_cut_off": true})
    }
    let ignores_the_mark = FakeServer {
        marks: MARKS,
        reader: |mut message| {
            let said = message["content"].as_str().unwrap().replace("<|im_end|>", "");
            message["content"] = json!(said);
            message
        },
        ..FakeServer::llama_server(chat_ml, |_, _| endless("Hello.<|im_end|>\n"))
    };
    let has_wrong_template = FakeServer {
        marks: MARKS,
        ..FakeServer::llama_server(healthy, |prompt, _| {
            if prompt.starts_with("<|im_start|>") { text("Hello.") } else { endless("Hello. ") }
        })
    };
    let request = json!({"messages": [say("user", "Say hello to the team.")]});
    for (server, words) in
        [(ignores_the_mark, "the server ignores the mark"), (has_wrong_template, "In that form, it stops")]
    {
        let recorded = filled(&"And so on. ".repeat(1500), 30, Some(4066));
        let explanation = explain(&server, vec![turn(request.clone(), recorded)], &default_question());
        let (kind, summary) = cause(&explanation);
        assert_eq!(kind, CauseKind::WrongFormat, "{explanation:#?}");
        assert!(summary.contains(words), "{summary}");
    }
}

#[test]
fn a_full_context_is_blamed_only_if_the_numbers_say_so() {
    let request = json!({"messages": [say("user", "Write a story about the harbour.")]});
    let story = (0..900).map(|day| format!("On day {day} they met. ")).collect::<String>();
    let server = FakeServer::llama_server(healthy, |_, _| text("Hello."));
    let kind = |answer: ModelAnswer| {
        let explanation = explain(&server, vec![turn(request.clone(), answer)], &default_question());
        explanation.cause.map(|cause| (cause.kind, cause.level))
    };
    // A model that can stop, and one that had hardly any room.
    assert_eq!(kind(filled(&story, 30, Some(4066))), Some((CauseKind::ContextFull, Level::Likely)));
    assert_eq!(kind(filled("Once", 4090, Some(6))), Some((CauseKind::ContextFull, Level::Proven)));
    // The server does not say how long the answer was, and it is too short to fill anything.
    assert_ne!(
        kind(filled("Once upon a time", 30, None)).map(|(kind, _)| kind),
        Some(CauseKind::ContextFull)
    );
}

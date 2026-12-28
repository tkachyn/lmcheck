//! Sessions like those of real agents, in which a harmless part of the request could be taken for the cause.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use std::time::{Duration, Instant};

use lmcheck_core::{CauseKind, Turn};
use made_up::{
    FakeServer, answer, call, cause, default_question, expected, explain, healthy, say, text, tool, turn,
    wrong,
};
use serde_json::{Value, json};

/// A tool call and its result.
fn step(id: &str, tool: &str, argument: &str, result: &str) -> [Value; 2] {
    let arguments = json!({"path": argument}).to_string();
    let function = json!({"name": tool, "arguments": arguments});
    [
        json!({"role": "assistant", "content": "", "tool_calls": [{"id": id, "type": "function", "function": function}]}),
        json!({"role": "tool", "tool_call_id": id, "content": result}),
    ]
}

/// The request of an agent that has read a file.
fn after_reading(rules: &str, question: &str, result: &str) -> Value {
    let [asked, result] = step("1", "read", "a", result);
    json!({"messages": [say("system", rules), say("user", question), asked, result], "tools": [tool("read")]})
}

/// About as many tokens as a model needs: one for each letter of Chinese, and one for four others.
fn tokens(text: &str) -> usize {
    let chinese = text.chars().filter(|letter| *letter > '\u{2e80}').count();
    chinese + (text.chars().count() - chinese) / 4
}

#[test]
fn a_call_of_an_easier_tool_corrects_nothing() {
    // It always forgets what the edit tool needs. Without the failure, it only goes on reading.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("FAILED") {
            call("edit", "{\"path\": \"a\"}")
        } else {
            call("read", "{\"path\": \"b\"}")
        }
    });
    let mut edit = tool("edit");
    edit["function"]["parameters"] = json!({"type": "object", "properties": {"path": {"type": "string"},
        "old": {"type": "string"}, "new": {"type": "string"}}, "required": ["path", "old", "new"]});
    let mut request =
        after_reading("You are a coding agent.", "Fix the test.", "FAILED test_total: expected 3, got 4");
    request["tools"].as_array_mut().unwrap().push(edit);
    let recorded = answer(&call("edit", "{\"path\": \"a\"}"));
    let explanation = explain(&server, vec![turn(request, recorded)], &default_question());
    assert_eq!(explanation.cause, None);
}

/// Some templates read only the first text of a message.
fn first_text(body: &Value) -> Result<String, &'static str> {
    let mut body = body.clone();
    for message in body["messages"].as_array_mut().unwrap() {
        if let Some(text) = message["content"].pointer("/0/text").cloned() {
            message["content"] = text;
        }
    }
    healthy(&body)
}

#[test]
fn harmless_words_do_not_join_the_texts_of_a_message() {
    let server = FakeServer::llama_server(first_text, |prompt, _| {
        text(if prompt.contains("in German") { "Hallo." } else { "Hello." })
    });
    let texts = json!([{"type": "text", "text": "Greet me."}, {"type": "text", "text": "Say it in German."}]);
    let request = json!({"messages": [say("system", "Be short."), {"role": "user", "content": texts}]});
    let explanation = explain(&server, vec![turn(request, answer(&text("Hello.")))], &expected("Hallo"));
    assert_eq!(cause(&explanation).0, CauseKind::NeverArrived);
}

#[test]
fn a_full_context_is_seen_in_ollama_if_messages_are_lists() {
    // Ollama's own API refuses lists, and its other one takes them.
    fn template(body: &Value) -> Result<String, &'static str> {
        let has_list =
            body["messages"].as_array().unwrap().iter().any(|message| message["content"].is_array());
        if has_list { Err("json: cannot unmarshal array into Go struct field") } else { healthy(body) }
    }
    fn cuts_off_the_start(body: &mut Value) {
        let messages = body["messages"].as_array_mut().unwrap();
        for message in messages.iter_mut() {
            if let Some(text) = message["content"].pointer("/0/text").cloned() {
                message["content"] = text;
            }
        }
        let length = |message: &Value| message["content"].as_str().unwrap().len();
        if messages.iter().map(length).sum::<usize>() > 16_384 {
            messages.remove(0);
            messages[0]["content"] = "word ".repeat(2000).into();
        }
    }
    for is_list in [false, true] {
        let content =
            |text: &str| if is_list { json!([{"type": "text", "text": text}]) } else { json!(text) };
        let request = json!({"model": "fake", "messages": [
            {"role": "system", "content": content("Speak German.")},
            {"role": "user", "content": content(&"word ".repeat(5000))},
            {"role": "assistant", "content": content("Yes.")},
            {"role": "user", "content": content("Greet me")}]});
        let server = FakeServer {
            is_ollama: true,
            // The request to the native API would be refused.
            layer: cuts_off_the_start,
            ..FakeServer::llama_server(template, |prompt, _| {
                text(if prompt.contains("Speak German") { "Hallo." } else { "Hello." })
            })
        };
        let explanation = explain(&server, vec![turn(request, answer(&text("Hello.")))], &expected("Hallo"));
        assert_eq!(cause(&explanation).0, CauseKind::ContextFull, "{is_list}");
    }
}

#[test]
fn an_attempt_that_was_cut_off_is_not_a_mistake_of_the_model() {
    // It usually thinks for 1,500 tokens, and a little less in a shorter conversation.
    fn template(body: &Value) -> Result<String, &'static str> {
        let limit = body["max_tokens"].as_u64().unwrap_or(u64::MAX);
        Ok(format!("{}{}", healthy(body)?, if limit < 1500 { "SHORT" } else { "" }))
    }
    let server = FakeServer::other(template, |prompt, _| {
        if prompt.contains("three rules") && prompt.contains("SHORT") {
            json!({"content": "", "reasoning_content": "Hm, let me think", "is_cut_off": true})
        } else {
            call("read", "{\"path\": \"a\"}")
        }
    });
    let messages = json!([
        say("system", "You are an agent."),
        say("user", "Mind the three rules of the house."),
        say("assistant", "I will."),
        say("user", "Read a")
    ]);
    let request = json!({"messages": messages, "tools": [tool("read")], "max_tokens": 32_000});
    let explanation = explain(&server, vec![turn(request, answer(&text("I cannot.")))], &expected("read"));
    assert_eq!(cause(&explanation).0, CauseKind::Chance);
}

#[test]
fn a_command_without_output_does_not_end_the_search() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let command = if prompt.contains("use make") { "make test" } else { "pytest" };
        call("bash", &json!({"path": command}).to_string())
    });
    for order in [["ls", "mkdir out"], ["mkdir out", "ls"]] {
        let mut messages = vec![
            say("system", "You are a coding agent.\nAlways use make.\nBe short."),
            say("user", "Add a folder and run the tests"),
        ];
        for command in order {
            let result = if command == "ls" { "a.py\ntest_a.py\nout" } else { "" };
            messages.extend(step(command, "bash", command, result));
        }
        let request = json!({"messages": messages, "tools": [tool("bash")]});
        let recorded = answer(&call("bash", "{\"path\": \"make test\"}"));
        let explanation = explain(&server, vec![turn(request, recorded)], &expected("pytest"));
        assert!(cause(&explanation).1.contains("line 2 of the system prompt"), "{explanation:#?}");
    }
}

#[test]
fn the_length_of_the_context_is_not_a_setting_to_remove() {
    let server = FakeServer {
        is_ollama: true,
        ..FakeServer::llama_server(healthy, |prompt, _| {
            text(if prompt.contains("8080") { "Port 8080." } else { "Port 9090." })
        })
    };
    server.context.set(16_384);
    let old =
        format!("The port is 8080.\n{}", "Nothing else of interest was in the log today.\n".repeat(500));
    let messages = json!([
        say("user", "Here are my notes."),
        say("assistant", "Thanks."),
        say("user", &old),
        say("assistant", "Good."),
        say("user", "It is 9090 since today. Which port do I use?")
    ]);
    let request =
        json!({"model": "fake", "stream": false, "options": {"num_ctx": 16_384}, "messages": messages});
    let turn = Turn { path: "/api/chat".to_owned(), ..turn(request, answer(&text("Port 8080."))) };
    let explanation = explain(&server, vec![turn], &expected("9090"));
    assert!(cause(&explanation).1.contains("line 1 of message 3"), "{explanation:#?}");
}

#[test]
fn no_single_tool_is_blamed_if_there_are_too_many() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_too_much = prompt.matches("\"type\":\"function\"").count() >= 12;
        if is_too_much { text("I cannot do that.") } else { call("t0", "{\"path\": \"b\"}") }
    });
    let tools: Vec<_> = (0..12).map(|number| tool(&format!("t{number}"))).collect();
    let messages = json!([say("system", "You are an agent."), say("user", "Read b")]);
    let request = json!({"messages": messages, "tools": tools});
    let explanation =
        explain(&server, vec![turn(request, answer(&text("I cannot do that.")))], &expected("t0"));
    assert!(cause(&explanation).1.contains("more tools than this model can handle"), "{explanation:#?}");
}

#[test]
fn a_line_is_not_blamed_because_the_right_answer_was_written_into_it() {
    // It does not know the colour, and names whatever colour it reads.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("green") {
            "It is green."
        } else if prompt.contains("stylesheet") {
            "The button is blue in the stylesheet."
        } else {
            "The button is blue."
        })
    });
    let rules = "You help with a web shop.\nThe team keeps every stylesheet in one folder.\nBe short.";
    let request =
        json!({"messages": [say("system", rules), say("user", "Which colour does the button have?")]});
    let recorded = answer(&text("The button is blue in the stylesheet."));
    let explanation = explain(&server, vec![turn(request, recorded)], &expected("green"));
    assert_eq!(explanation.cause, None);
}

#[test]
fn a_list_of_values_is_not_wrong_if_the_right_one_is_in_it() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        call(
            "tag",
            if prompt.contains("enum") { "{\"name\": \"boston\"}" } else { "{\"name\": \"cambridge\"}" },
        )
    });
    let explain = |values: Value, question| {
        let mut tag = tool("tag");
        let properties = json!({"name": {"type": "string", "enum": values}});
        tag["function"]["parameters"] = json!({"type": "object", "properties": properties});
        let request = json!({"messages": [say("user", "Tag the photo of Harvard")], "tools": [tag]});
        explain(&server, vec![turn(request, answer(&call("tag", "{\"name\": \"boston\"}")))], &question)
    };
    let missing = explain(json!(["boston", "salem"]), expected("cambridge"));
    assert!(missing.fix.unwrap().summary.contains("Add the missing value"));
    for question in [expected("cambridge"), wrong("boston")] {
        let explanation = explain(json!(["boston", "cambridge"]), question);
        assert!(explanation.fix.unwrap().summary.starts_with("Look whether these definitions"));
    }
}

#[test]
fn a_text_that_says_nothing_is_as_long_in_every_language() {
    let server =
        FakeServer::other(healthy, |prompt, _| text(if tokens(prompt) > 1500 { "8080" } else { "9090" }));
    let note = "今天小镇上没有发生什么特别的事情，天气也很好。".repeat(75);
    let messages =
        json!([say("user", &note), say("assistant", "好的。"), say("user", "端口是9090。请问端口是多少？")]);
    let request = json!({"messages": messages});
    let explanation = explain(&server, vec![turn(request, answer(&text("8080")))], &expected("9090"));
    assert!(cause(&explanation).1.contains("too long for this model"), "{explanation:#?}");
}

#[test]
fn a_control_that_the_server_refuses_says_nothing() {
    fn small(body: &Value) -> Result<String, &'static str> {
        let prompt = healthy(body)?;
        if tokens(&prompt) > 1300 { Err("exceeds the available context size") } else { Ok(prompt) }
    }
    let server = FakeServer::llama_server(small, |prompt, _| {
        text(if prompt.contains("port is 8080") { "Port 8080." } else { "Port 9090." })
    });
    let page = format!(
        "{} The port is 8080. {}",
        "Our little shop sells many good things to all people. ".repeat(40),
        "We like it here a lot and so do you, I hope. ".repeat(48)
    );
    let mut request = after_reading("Be short.", "Read the page", &page);
    let messages = request["messages"].as_array_mut().unwrap();
    messages.push(say("assistant", "Done."));
    messages.push(say("user", "I set the port to 9090 today. Which port is it?"));
    let explanation = explain(&server, vec![turn(request, answer(&text("Port 8080.")))], &expected("9090"));
    let is_length = |summary: &str| summary.contains("too long");
    assert!(!explanation.cause.is_some_and(|cause| is_length(&cause.summary)));
}

#[test]
fn a_row_can_be_right_although_its_words_were_wrong_in_the_answer() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("217") { "Sara Berg has 217." } else { "Sara Lund has 214." })
    });
    let staff = "Name, team, phone\nSara Lund, Support, 214\nSara Berg, Sales, 217\nTom Reuter, Support, 219";
    let request = after_reading("Be short.", "Which number has Sara from support?", staff);
    let explanation =
        explain(&server, vec![turn(request, answer(&text("Sara Berg has 217.")))], &wrong("217"));
    assert!(cause(&explanation).1.contains("comes up only together with line 3 of message 4"));
    assert!(explanation.fix.unwrap().summary.starts_with("Look whether this text is right"));
}

#[test]
fn the_role_developer_is_searched_like_a_system_prompt() {
    // It needs the first rules to know its task, and the third one leads it astray.
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if !prompt.contains("Answer with one label") {
            "I can help you with many things, and with this one as well, if you tell me what it is about."
        } else if prompt.contains("never open a case") {
            "ignore"
        } else {
            "case"
        })
    });
    let rules = "You sort mail.\nAnswer with one label.\nWe never open a case.\nBe kind.\nBe quick.";
    for role in ["system", "developer"] {
        let request = json!({"messages": [say(role, rules), say("user", "Hello"), say("assistant", "Hello to you"),
            say("user", "My parcel is broken")]});
        let explanation = explain(&server, vec![turn(request, answer(&text("ignore")))], &wrong("ignore"));
        assert!(cause(&explanation).1.contains("line 3 of the system prompt"), "{role}");
    }
}

#[test]
fn a_long_file_does_not_take_long_to_look_at() {
    const ANSWER: &str = "The module loads several helpers before anything else happens there, which explains the \
                          delay. Later calls are quick because results stay in memory until somebody restarts it.";
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("8080") { ANSWER } else { "Port 9090." })
    });
    let file: String = (0..6000)
        .map(|line| format!("    let value_{line} = compute(input_{line}, other_{line});\n"))
        .collect();
    let mut request = after_reading("Be short.", "Read both", &file);
    let page = format!("Port 8080. {}", "a long page in one line ".repeat(2000));
    for message in
        [say("assistant", "Done."), say("user", &page), say("assistant", "Yes."), say("user", "Which port?")]
    {
        request["messages"].as_array_mut().unwrap().push(message);
    }
    let started = Instant::now();
    explain(&server, vec![turn(request, answer(&text(ANSWER)))], &expected("9090"));
    assert!(started.elapsed() < Duration::from_secs(60), "{:?}", started.elapsed());
}

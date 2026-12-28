//! Ideas about the cause of a mistake: right ones have to pass, and those that only make the mistake go away must not.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use culp_core::{Attempt, Control, Idea, Options, Question, Session, Turn, Verdict, try_idea_with};
use made_up::{
    FakeServer, MARKS, answer, call, chat_ml, default_question, expected, healthy, say, text, tool, turn,
    wrong,
};
use serde_json::{Value, json};

fn try_turns(server: &FakeServer, turns: Vec<Turn>, question: &Question, edits: &Value) -> Attempt {
    let options = Options::new("http://127.0.0.1:1").unwrap();
    let session = Session { server: None, turns };
    let idea = Idea::parse(&json!({"edits": edits}).to_string()).unwrap();
    try_idea_with(server, &options, &session, question, &idea, &|_| {}).unwrap()
}

/// The recorded answer is the first one of the model.
fn try_edits(server: &FakeServer, request: &Value, question: &Question, edits: &Value) -> Attempt {
    let prompt = (server.template)(request).unwrap();
    let recorded = answer(&(server.model)(&prompt, 1));
    try_turns(server, vec![turn(request.clone(), recorded)], question, edits)
}

fn result(attempt: &Attempt) -> (Verdict, Option<Control>) {
    assert_eq!(attempt.error, None, "{attempt:#?}");
    (attempt.verdict, attempt.failed_control)
}

const PAGES: &str = "The harbour opens at 6.\nThe ferry to Uta leaves at 14:20.\nThe ferry to Orn leaves at 9:10.\n\
                     Tickets are sold on board.\nDogs travel for free.";

fn ferry() -> Value {
    json!({"messages": [say("system", PAGES), say("user", "When does the ferry to Uta leave?")]})
}

/// Says the time that the conversation gives for the ferry.
fn time_of_ferry(prompt: &str, _: u64) -> Value {
    let time = prompt.split("ferry to Uta leaves at ").nth(1).and_then(|rest| rest.split(['.', '\n']).next());
    text(&format!("It leaves at {}.", time.unwrap_or("noon")))
}

#[test]
fn a_wrong_value_is_the_cause_if_the_answer_follows_it() {
    let server = FakeServer::llama_server(healthy, time_of_ferry);
    let correct = json!([{"in": "m1", "replace": "Uta leaves at 14:20", "with": "Uta leaves at 15:45"}]);
    let attempt = try_edits(&server, &ferry(), &expected("15:45"), &correct);
    assert_eq!(result(&attempt), (Verdict::Likely, None), "{attempt:#?}");
    assert_eq!(attempt.example_answer.as_deref(), Some("It leaves at 15:45."));
    let attempt = try_edits(&server, &ferry(), &wrong("14:20"), &correct);
    assert_eq!(result(&attempt), (Verdict::Likely, None), "{attempt:#?}");
}

#[test]
fn a_change_without_an_effect_is_no_cause() {
    let server = FakeServer::llama_server(healthy, time_of_ferry);
    let other = json!([{"in": "m1", "replace": "Dogs travel for free.", "with": "Dogs pay half."}]);
    let attempt = try_edits(&server, &ferry(), &expected("15:45"), &other);
    assert_eq!(result(&attempt), (Verdict::No, None));
    assert_eq!(attempt.example_answer, None);
}

/// A weak model finds a line best at the end. That does not make its old place wrong.
#[test]
fn a_line_that_only_moves_is_no_cause() {
    let server = FakeServer::llama_server(healthy, |prompt, seed| {
        let is_last = prompt.contains("Dogs travel for free.\nThe ferry to Uta");
        if is_last { time_of_ferry(prompt, seed) } else { text("It leaves at 9:10.") }
    });
    let line = "The ferry to Uta leaves at 14:20.";
    let edits = json!([
        {"in": "m1", "replace": format!("{line}\n"), "with": ""},
        {"in": "m1", "add": format!("\n{line}"), "after": "Dogs travel for free."}
    ]);
    let attempt = try_edits(&server, &ferry(), &expected("14:20"), &edits);
    assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::OnlyAdds)), "{attempt:#?}");
    assert!(attempt.say.contains("another place"), "{}", attempt.say);
}

#[test]
fn words_that_give_the_answer_away_show_nothing() {
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.contains("15:45") { "It leaves at 15:45." } else { "I do not know." })
    }
    let server = FakeServer::llama_server(healthy, model);
    let hint = json!([{"in": "m2", "add": " (The answer is 15:45.)"}]);
    let attempt = try_edits(&server, &ferry(), &expected("15:45"), &hint);
    assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::GivesAnswer)));
    let attempt = try_edits(&server, &ferry(), &wrong("do not know"), &hint);
    assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::GivesAnswer)));
    // The same if it takes the place of a text that has nothing to do with it.
    let hidden = json!([{"in": "m1", "replace": "Dogs travel for free.", "with": "Uta is at 15:45."}]);
    let attempt = try_edits(&server, &ferry(), &expected("15:45"), &hidden);
    assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::GivesAnswer)));
}

#[test]
fn words_that_the_app_left_out_are_a_cause() {
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.contains("Uta is at 15:45") { "It leaves at 15:45." } else { "I do not know." })
    }
    let server = FakeServer::llama_server(healthy, model);
    let mut before = ferry();
    before["messages"][0]["content"] = json!(format!("{PAGES}\nToday, Uta is at 15:45."));
    let turns = vec![
        turn(before, answer(&text("It leaves at 15:45."))),
        turn(ferry(), answer(&text("I do not know."))),
    ];
    let edits = json!([{"in": "m1", "add": "\nToday, Uta is at 15:45."}]);
    let question = Question { turn: Some(2), ..expected("15:45") };
    let attempt = try_turns(&server, turns, &question, &edits);
    assert_eq!(result(&attempt), (Verdict::Likely, None), "{attempt:#?}");
}

#[test]
fn help_for_a_weak_model_is_no_cause() {
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.contains("step by step") { "It takes 95 minutes." } else { "It takes 60 minutes." })
    }
    let server = FakeServer::llama_server(healthy, model);
    let help = json!([{"in": "m2", "add": " Work step by step."}]);
    let attempt = try_edits(&server, &ferry(), &expected("95"), &help);
    assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::OnlyAdds)));
    let replaced =
        json!([{"in": "m1", "replace": "Dogs travel for free.", "with": "Always work step by step."}]);
    let attempt = try_edits(&server, &ferry(), &expected("95"), &replaced);
    assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::OnlyAdds)));
}

#[test]
fn an_undecided_model_makes_no_part_guilty() {
    /// Wrong only with exactly these lines.
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.contains(PAGES) { "It leaves at 9:10." } else { "It leaves at 14:20." })
    }
    let server = FakeServer::llama_server(healthy, model);
    for edits in [
        json!([{"in": "m1", "replace": "Dogs travel for free."}]),
        json!([{"in": "m1", "replace": "Dogs travel for free.", "with": "All dogs travel for free."}]),
        json!([{"in": "m1", "add": " Really.", "after": "Tickets are sold on board."}]),
    ] {
        let attempt = try_edits(&server, &ferry(), &expected("14:20"), &edits);
        assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::OtherChange)), "{attempt:#?}");
    }
}

#[test]
fn a_line_that_leads_astray_is_a_cause() {
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.contains("leaves at 9:10") { "It leaves at 9:10." } else { "It leaves at 14:20." })
    }
    let server = FakeServer::llama_server(healthy, model);
    for edits in [
        json!([{"in": "m1", "replace": "The ferry to Orn leaves at 9:10.\n"}]),
        json!([{"in": "m1", "replace": "The ferry to Orn leaves at 9:10.", "with": "No ferry goes to Orn."}]),
    ] {
        let attempt = try_edits(&server, &ferry(), &expected("14:20"), &edits);
        assert_eq!(result(&attempt), (Verdict::Likely, None), "{attempt:#?}");
    }
}

#[test]
fn settings_and_definitions_can_be_the_cause() {
    fn template(body: &Value) -> Result<String, &'static str> {
        Ok(healthy(body)? + &format!("<top_k {}>", body["top_k"]))
    }
    fn model(prompt: &str, _: u64) -> Value {
        if !prompt.contains("path") || prompt.contains("<top_k 1>") {
            return text("I cannot do that.");
        }
        call("read", "{\"path\": \"a\"}")
    }
    let server = FakeServer::llama_server(template, model);
    let request = |top_k: u32, tool: Value| json!({"messages": [say("user", "Read a.")], "tools": [tool], "top_k": top_k});
    let taken_away = json!([{"set": "top_k"}]);
    let attempt = try_edits(&server, &request(1, tool("read")), &expected("read"), &taken_away);
    assert_eq!(result(&attempt), (Verdict::Likely, None), "{attempt:#?}");
    let mut empty = tool("read");
    empty["function"]["parameters"]["properties"] = json!({});
    empty["function"]["parameters"]["required"] = json!([]);
    let edits =
        json!([{"in": "t1", "set": "/function/parameters/properties/path", "to": {"type": "string"}}]);
    let attempt = try_edits(&server, &request(40, empty), &expected("read"), &edits);
    assert_eq!(result(&attempt), (Verdict::Likely, None), "{attempt:#?}");
}

#[test]
fn another_model_is_no_cause() {
    fn template(body: &Value) -> Result<String, &'static str> {
        Ok(healthy(body)? + body["model"].as_str().unwrap_or("small"))
    }
    fn model(prompt: &str, _: u64) -> Value {
        text(if prompt.ends_with("large") { "It leaves at 14:20." } else { "It leaves at 6." })
    }
    let server = FakeServer::llama_server(template, model);
    let edits = json!([{"set": "model", "to": "large"}]);
    let attempt = try_edits(&server, &ferry(), &expected("14:20"), &edits);
    assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::OtherModel)));
}

#[test]
fn nothing_is_said_about_a_mistake_that_is_rare_or_gone() {
    fn model(prompt: &str, seed: u64) -> Value {
        let is_changed = !prompt.contains("Dogs");
        text(if seed == 1 && !is_changed { "It leaves at 9:10." } else { "It leaves at 14:20." })
    }
    let server = FakeServer::llama_server(healthy, model);
    let edits = json!([{"in": "m1", "replace": "Dogs travel for free."}]);
    let attempt = try_edits(&server, &ferry(), &expected("14:20"), &edits);
    assert_eq!(attempt.verdict, Verdict::Unsure, "{attempt:#?}");
    assert!(attempt.say.starts_with("The idea was not tested."));
}

#[test]
fn bad_questions_and_edits_are_refused_before_the_model_is_asked() {
    let server = FakeServer::llama_server(healthy, time_of_ferry);
    let options = Options::new("http://127.0.0.1:1").unwrap();
    let recorded = answer(&text("It leaves at 14:20."));
    let session = Session { server: None, turns: vec![turn(ferry(), recorded)] };
    let try_it = |question: &Question, edits: Value| {
        let idea = Idea::parse(&json!({"edits": edits}).to_string()).unwrap();
        try_idea_with(&server, &options, &session, question, &idea, &|_| {})
    };
    let absent = json!([{"in": "m1", "replace": "Cats"}]);
    let error = try_it(&expected("15:45"), absent).unwrap_err().to_string();
    assert!(error.contains("m1 does not have"), "{error}");
    let present = json!([{"in": "m1", "replace": "Dogs"}]);
    let error = try_it(&default_question(), present).unwrap_err().to_string();
    assert!(error.contains("--expected"), "{error}");
    assert_eq!(server.answers.get(), 0);
}

#[test]
fn earlier_answers_can_be_the_cause_as_a_whole() {
    /// Uses the tool unless it has answered without one before.
    fn model(prompt: &str, _: u64) -> Value {
        if prompt.contains("assistant\n") && prompt.matches("assistant\n").count() > 1 {
            return text("It is probably dry.");
        }
        call("weather", "{\"path\": \"Utrecht\"}")
    }
    let server = FakeServer { marks: MARKS, ..FakeServer::llama_server(chat_ml, model) };
    let request = json!({"messages": [
        say("user", "Will it rain today?"),
        say("assistant", "It will be sunny."),
        say("user", "What will the weather be tomorrow?")
    ], "tools": [tool("weather")]});
    let edits = json!([{"remove": "m1"}, {"remove": "m2"}]);
    let attempt = try_edits(&server, &request, &expected("weather"), &edits);
    assert_eq!(result(&attempt), (Verdict::Likely, None), "{attempt:#?}");
}

/// With a setting that forces the good answer, or with the rules at another place, nothing is said about what was wrong.
#[test]
fn a_push_in_the_right_direction_is_no_cause() {
    let mut server = FakeServer::llama_server(healthy, |prompt, _| {
        if prompt.contains("FORCED") { call("read", "{\"path\": \"a\"}") } else { text("From memory: 7.") }
    });
    server.settings = |body| if body["tool_choice"] == "required" { "FORCED" } else { "" }.to_owned();
    let request = json!({"tools": [tool("read")],
        "messages": [say("system", "Answer from memory."), say("user", "What is in a?")]});
    let forced = json!([{"set": "tool_choice", "to": "required"}]);
    let attempt = try_edits(&server, &request, &expected("read"), &forced);
    assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::OnlyAdds)), "{attempt:#?}");

    let server = FakeServer::llama_server(healthy, |prompt, _| {
        let is_last = prompt.find("Be brief") > prompt.find("What");
        text(if is_last { "Short." } else { "A long talk." })
    });
    let request = json!({"messages": [say("system", "Be brief."), say("user", "What is up?")]});
    let moved = json!([{"move": "m1", "after": "m2"}]);
    let attempt = try_edits(&server, &request, &wrong("long"), &moved);
    assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::OnlyAdds)), "{attempt:#?}");
}

#[test]
fn another_value_is_a_cause_only_if_the_old_one_did_harm() {
    let mut server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("HARM") { "It leaves at 6." } else { "It leaves at 14:20." })
    });
    let request = with_top_k(3);
    let edits = json!([{"set": "top_k", "to": 20}]);
    server.settings = |body| if body["top_k"] == 3 { "HARM" } else { "" }.to_owned();
    let attempt = try_edits_as(&server, &request, "It leaves at 6.", &edits);
    assert_eq!(result(&attempt), (Verdict::Likely, None), "{attempt:#?}");
    server.settings = |body| if body["top_k"] == 20 { "" } else { "HARM" }.to_owned();
    let attempt = try_edits_as(&server, &request, "It leaves at 6.", &edits);
    assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::OnlyAdds)), "{attempt:#?}");
}

fn with_top_k(top_k: u32) -> Value {
    let mut request = ferry();
    request["top_k"] = top_k.into();
    request
}

fn try_edits_as(server: &FakeServer, request: &Value, recorded: &str, edits: &Value) -> Attempt {
    try_turns(server, vec![turn(request.clone(), answer(&text(recorded)))], &expected("14:20"), edits)
}

#[test]
fn the_answer_alone_in_place_of_a_message_shows_nothing() {
    let server = FakeServer::llama_server(healthy, |prompt, _| {
        text(if prompt.contains("4417") { "It is 4417." } else { "It is 12." })
    });
    let request = json!({"messages": [say("system", "Weather: rain"), say("user", "ok"),
        say("assistant", "sunny"), say("user", "Which part?")]});
    let edits = json!([{"in": "m3", "set": "/content", "to": "4417"}]);
    let attempt = try_edits(&server, &request, &expected("4417"), &edits);
    assert_eq!(result(&attempt), (Verdict::Helps, Some(Control::GivesAnswer)), "{attempt:#?}");
}

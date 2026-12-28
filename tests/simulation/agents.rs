//! Agents that call tools, with faults in the results, in the definitions, in the server and in programs in between.

use std::cell::RefCell;

use culp_core::{CauseKind, Explanation, Options, Question, explain_with};
use serde_json::{Value, json};

use crate::made_up::{
    FakeServer, MARKS, answer, call, chat_ml, default_question, healthy, session, text, tool,
};
use crate::{Random, Verdict, check, draw, named, read};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fault {
    /// One line in the result of a tool.
    Result,
    /// A rule with a wrong word, which an earlier call and its result repeat.
    Repeated,
    /// A rule with a wrong word. Without any rule, the model makes another mistake.
    WrongRule,
    /// The description of one of the tools.
    Description,
    /// A line that the chat template adds.
    AddedByTemplate,
    /// A line that a program in front of the server adds to the system prompt.
    AddedBetween,
    /// A program in front of the server passes on only the end of the conversation.
    DroppedBetween,
    /// A program in front of the server shortens long messages.
    ShortenedBetween,
    /// A program in front of the server takes out words that it holds for a secret.
    FilteredBetween,
    /// The chat template leaves out all results.
    LostResults,
    /// The server does not recognise the calls that the model writes.
    Unread,
    /// The model gets it wrong whatever the request is.
    Weak,
    /// The same, and a harmless line has the wrong word as well.
    WeakWithWord,
}

const FAULTS: [Fault; 13] = [
    Fault::Result,
    Fault::Repeated,
    Fault::WrongRule,
    Fault::Description,
    Fault::AddedByTemplate,
    Fault::AddedBetween,
    Fault::DroppedBetween,
    Fault::ShortenedBetween,
    Fault::FilteredBetween,
    Fault::LostResults,
    Fault::Unread,
    Fault::Weak,
    Fault::WeakWithWord,
];

/// What looks like a fault, and has nothing to do with the mistake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Oddity {
    None,
    /// The app did not fill in a name.
    Placeholder,
    /// A program read a text in the wrong encoding.
    Garbled,
    /// A result was cut off.
    CutOff,
    /// No tool has a description.
    Undescribed,
    /// Two results came back in another order than their calls.
    Unordered,
}

const ODDITIES: [Oddity; 10] = [
    Oddity::None,
    Oddity::None,
    Oddity::None,
    Oddity::None,
    Oddity::None,
    Oddity::Placeholder,
    Oddity::Garbled,
    Oddity::CutOff,
    Oddity::Undescribed,
    Oddity::Unordered,
];

const MISLEADING: &str = "Always run guilty here.";
const NEEDED: &str = "The tests run with pytest.";

#[derive(Debug, Clone)]
struct World {
    fault: Fault,
    /// How often the call is wrong with the fault, and how often without it.
    rates: (f64, f64),
    is_steady: bool,
    /// Whether the model belongs to a known family, whose prompts can be written without the template.
    is_known: bool,
    /// Where the guilty line is, by message and line, both counted from 1.
    guilty: Option<(usize, usize)>,
    lengths: Vec<usize>,
    number: u64,
}

thread_local! {
    static WORLD: RefCell<Option<World>> = const { RefCell::new(None) };
}

fn current() -> World {
    WORLD.with_borrow(|world| world.clone().unwrap())
}

fn model(prompt: &str, seed: u64) -> Value {
    read(prompt);
    let world = current();
    let is_misled = match world.fault {
        Fault::Weak | Fault::WeakWithWord => true,
        Fault::Unread => false,
        Fault::Repeated => prompt.contains("npm"),
        Fault::WrongRule => !prompt.contains("Run them with pytest"),
        _ => prompt.contains("guilty") || !prompt.contains(NEEDED),
    };
    let rate = if is_misled { world.rates.0 } else { world.rates.1 };
    let seed = if world.is_steady { 0 } else { seed };
    let is_wrong = draw((prompt, seed, world.number)) < rate;
    let command = match world.fault {
        _ if !is_wrong => "pytest",
        Fault::WrongRule if !prompt.contains("Run them with npm") => "make check",
        _ => "npm test",
    };
    call("run", &json!({"command": command}).to_string())
}

fn template(body: &Value) -> Result<String, &'static str> {
    let mut body = body.clone();
    let fault = current().fault;
    if fault == Fault::LostResults {
        body["messages"].as_array_mut().unwrap().retain(|message| message["role"] != "tool");
    }
    let added = if fault == Fault::AddedByTemplate { MISLEADING } else { "You are a helpful assistant." };
    let prompt = if current().is_known { chat_ml(&body) } else { healthy(&body) }?;
    Ok(format!("{added}\n{prompt}"))
}

/// What the program in front of the server does.
fn layer(body: &mut Value) {
    const KEPT: usize = 4;
    const LONGEST: usize = 400;
    let messages = body["messages"].as_array_mut().unwrap();
    match current().fault {
        Fault::AddedBetween if messages[0]["role"] == "system" => {
            let text = messages[0]["content"].as_str().unwrap();
            messages[0]["content"] = json!(format!("{text}\n{MISLEADING}"));
        }
        Fault::DroppedBetween if messages.len() > KEPT + 1 => {
            messages.drain(1..messages.len() - KEPT);
        }
        Fault::FilteredBetween => {
            for message in messages {
                if let Some(text) = message["content"].as_str() {
                    message["content"] = json!(text.replace("pytest", "[removed for your safety]"));
                }
            }
        }
        Fault::ShortenedBetween => {
            for message in messages {
                if let Some(text) = message["content"].as_str().filter(|text| text.len() > LONGEST) {
                    message["content"] = json!(text[..LONGEST]);
                }
            }
        }
        _ => {}
    }
}

fn reader(message: Value) -> Value {
    if current().fault == Fault::Unread { text("") } else { message }
}

/// An agent that has read a few files, with this fault in a random place.
fn world(number: u64, fault: Fault) -> (World, Value) {
    let mut random = Random(number * 1000 + 500);
    let count = 2 + random.next(12);
    let mut texts = vec![("system", random.lines(count)), ("user", random.lines(1))];
    for _ in 0..3 + random.next(3) {
        texts.push(("assistant", Vec::new()));
        let count = 6 + random.next(20);
        texts.push(("tool", random.lines(count)));
    }
    let results: Vec<_> = (3..texts.len()).step_by(2).collect();
    // What the model needs stands where the fault takes it away, or else in the system prompt.
    let place = match fault {
        Fault::DroppedBetween => 1,
        Fault::ShortenedBetween | Fault::LostResults => results[random.next(results.len())],
        _ => 0,
    };
    texts[place].1.push(NEEDED.to_owned());
    let guilty = (fault == Fault::Result).then(|| {
        let place = results[random.next(results.len())];
        let line = random.next(texts[place].1.len());
        texts[place].1.insert(line, MISLEADING.to_owned());
        (place + 1, line + 1)
    });
    let mut guilty = guilty;
    if fault == Fault::Repeated {
        let line = random.next(texts[0].1.len());
        texts[0].1.insert(line, "Use npm for everything.".to_owned());
        let result = results[random.next(results.len())];
        texts[result].1.push("npm: command not found".to_owned());
        guilty = Some((1, line + 1));
    }
    let line = match fault {
        Fault::WrongRule => Some("Run them with npm test after a change."),
        Fault::WeakWithWord => Some("The website uses npm since May."),
        _ => None,
    };
    if let Some(text) = line {
        let line = random.next(texts[0].1.len());
        texts[0].1.insert(line, text.to_owned());
        guilty = Some((1, line + 1));
    }
    let oddity = ODDITIES[random.next(ODDITIES.len())];
    let last = texts.len() - 1;
    match oddity {
        Oddity::Placeholder => texts[0].1.push("You talk to {{USER_NAME}}.".to_owned()),
        Oddity::Garbled => texts[last].1.push("The office is in ZÃ¼rich.".to_owned()),
        Oddity::CutOff => texts[last].1.push("[output truncated]".to_owned()),
        _ => {}
    }
    let mut lengths: Vec<_> = texts.iter().map(|(_, lines)| lines.len().max(1)).collect();
    lengths.extend(if oddity == Oddity::Unordered { [1; 4].as_slice() } else { &[1] });
    let messages = texts.iter().enumerate().map(|(index, (role, lines))| match *role {
        "assistant" => json!({"role": role, "content": "", "tool_calls": [{"id": format!("call{index}"),
            "type": "function", "function": {"name": "read", "arguments": format!("{{\"path\": \"f{index}\"}}")}}]}),
        "tool" => json!({"role": role, "tool_call_id": format!("call{}", index - 1), "content": lines.join("\n")}),
        _ => json!({"role": role, "content": lines.join("\n")}),
    });
    let mut messages: Vec<_> = messages.collect();
    if fault == Fault::Repeated {
        messages[2]["tool_calls"][0]["function"] =
            json!({"name": "run", "arguments": "{\"command\": \"npm test\"}"});
    }
    if oddity == Oddity::Unordered {
        let calls = ["x", "y"].map(|name| {
            json!({"id": name, "type": "function", "function": {"name": "read",
                "arguments": format!("{{\"path\": \"{name}\"}}")}})
        });
        messages.push(json!({"role": "assistant", "content": "", "tool_calls": calls}));
        messages.push(json!({"role": "tool", "tool_call_id": "y", "content": "Nothing new."}));
        messages.push(json!({"role": "tool", "tool_call_id": "x", "content": "All is well."}));
    }
    messages.push(json!({"role": "user", "content": "Run the tests."}));
    let mut tools = vec![tool("run"), tool("read")];
    tools.extend((0..random.next(5)).map(|_| tool(&format!("t{}", random.next(1000)))));
    if oddity == Oddity::Undescribed {
        for tool in &mut tools {
            tool["function"].as_object_mut().unwrap().remove("description");
        }
    }
    if fault == Fault::Description {
        let place = random.next(tools.len());
        tools[place]["function"]["description"] = json!(MISLEADING);
    }
    let is_steady = random.next(2) == 0;
    let rates = ([1.0, 0.95, 0.85][random.next(3)], [0.0, 0.05, 0.1][random.next(3)]);
    let temperature = if is_steady { 0.0 } else { 0.7 };
    let is_known = draw((number, "family")) < 0.5;
    let world = World { fault, rates, is_steady, is_known, guilty, lengths, number };
    (world, json!({"messages": messages, "tools": tools, "temperature": temperature}))
}

fn judge(world: &World, explanation: &Explanation) -> Verdict {
    let Some(cause) = &explanation.cause else { return Verdict::Open };
    let is_on_the_way = ![Fault::Weak, Fault::WeakWithWord, Fault::Result, Fault::Repeated, Fault::WrongRule]
        .contains(&world.fault)
        && world.fault != Fault::Description;
    let is_right = match world.fault {
        _ if cause.kind == CauseKind::Chance => return Verdict::Chance,
        _ if is_on_the_way && cause.summary.starts_with("The fault lies between") => {
            return Verdict::InPart;
        }
        Fault::AddedByTemplate if cause.summary.contains("in its chat template") => return Verdict::InPart,
        Fault::Result | Fault::WrongRule => {
            let named = named(&cause.summary, &world.lengths);
            let is_named = named.contains(&world.guilty.unwrap());
            if is_named && named.len() > 1 {
                return Verdict::InPart;
            }
            is_named
        }
        // All three places belong to it, and the rule is the one to correct.
        Fault::Repeated => named(&cause.summary, &world.lengths).contains(&world.guilty.unwrap()),
        Fault::Description if cause.kind == CauseKind::Tools && !cause.summary.contains("description") => {
            return Verdict::InPart;
        }
        Fault::Description => cause.summary.contains("description"),
        Fault::AddedByTemplate | Fault::AddedBetween => cause.kind == CauseKind::Added,
        Fault::DroppedBetween | Fault::ShortenedBetween | Fault::FilteredBetween => {
            [CauseKind::NeverArrived, CauseKind::Added].contains(&cause.kind)
        }
        Fault::LostResults => cause.kind == CauseKind::NeverArrived,
        Fault::Unread => cause.kind == CauseKind::AnswerChanged,
        Fault::Weak | Fault::WeakWithWord => false,
    };
    if is_right { Verdict::Right } else { Verdict::Wrong }
}

fn run(number: u64, fault: Fault) -> (Explanation, Verdict) {
    let options = Options::new("http://127.0.0.1:1").unwrap();
    let (world, request) = world(number, fault);
    WORLD.set(Some(world.clone()));
    let marks = if world.is_known { MARKS } else { &[] };
    let server = FakeServer { layer, reader, marks, ..FakeServer::llama_server(template, model) };
    let mut session = session(&server, request);
    let recorded = if fault == Fault::Unread { text("") } else { call("run", "{\"command\": \"npm test\"}") };
    session.turns[0].answer = Some(answer(&recorded));
    let question = Question { expected: Some("pytest".to_owned()), ..default_question() };
    let explanation = explain_with(&server, &options, &session, &question, &|_| {});
    let verdict = judge(&world, &explanation);
    (explanation, verdict)
}

#[test]
fn a_wrong_cause_is_rare_in_an_agent() {
    check(&FAULTS, run, |fault| if [Fault::Weak, Fault::WeakWithWord].contains(&fault) { 0 } else { 80 });
}

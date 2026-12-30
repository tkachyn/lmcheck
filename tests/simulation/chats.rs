//! Conversations without a tool call, and a question whose answer is a word.

use std::cell::RefCell;

use culp_core::{CauseKind, Explanation, Options, Question, explain_with};
use serde_json::{Value, json};

use crate::made_up::{FakeServer, MARKS, answer, chat_ml, default_question, healthy, session, text, tool};
use crate::{READ, Random, Slow, Verdict, check, draw, named, read};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fault {
    /// One line somewhere in the conversation.
    Line,
    /// Two lines, each of which is enough.
    TwoLines,
    Setting,
    /// The model gets it wrong whatever the request is.
    Weak,
    /// The same, except if the instructions are repeated at the end.
    Forgetful,
    /// Every other word can tip the model, without a meaning.
    Undecided,
    /// The model gets it wrong as soon as the conversation is long.
    TooLong,
    /// One of the tools confuses the model.
    Tool,
    /// The chat template leaves out the system prompt, which the model needs.
    LostRules,
    /// The same, but the model does as well without it, and one line is to blame.
    HarmlessLoss,
    /// The chat template writes something of its own that confuses the model.
    OddTemplate,
    /// The server has a setting that it does not show.
    HiddenSetting,
}

const FAULTS: [Fault; 12] = [
    Fault::Line,
    Fault::TwoLines,
    Fault::Setting,
    Fault::Weak,
    Fault::Forgetful,
    Fault::Undecided,
    Fault::TooLong,
    Fault::Tool,
    Fault::LostRules,
    Fault::HarmlessLoss,
    Fault::OddTemplate,
    Fault::HiddenSetting,
];

const QUIRK: &str = "<quirk>";

#[derive(Debug, Clone)]
struct World {
    fault: Fault,
    /// How often the answer is wrong with the fault, and how often without it.
    rates: (f64, f64),
    /// Whether the same request always gets the same answer.
    is_steady: bool,
    /// Whether the model belongs to a known family, whose prompts can be written without the template.
    is_known: bool,
    /// Where the guilty lines are, by message and line, both counted from 1, and a word that only they have.
    guilty: Vec<((usize, usize), String)>,
    /// How many lines each message has.
    lengths: Vec<usize>,
    /// More words than this are too long.
    limit: usize,
    number: u64,
}

thread_local! {
    static WORLD: RefCell<Option<World>> = const { RefCell::new(None) };
}

fn model(prompt: &str, seed: u64) -> Value {
    read(prompt);
    let world = WORLD.with_borrow(|world| world.clone().unwrap());
    let is_there = match world.fault {
        Fault::Line | Fault::TwoLines | Fault::HarmlessLoss => {
            world.guilty.iter().any(|(_, word)| prompt.contains(word))
        }
        Fault::Setting => prompt.contains("penalty 1.4"),
        Fault::OddTemplate => prompt.contains("~~"),
        Fault::HiddenSetting => prompt.contains(QUIRK),
        Fault::Weak | Fault::Undecided => true,
        Fault::Forgetful => {
            let last = prompt.trim_end().rfind("Which city").unwrap_or(0);
            !prompt[last.saturating_sub(400)..].contains("You help in the shop")
        }
        Fault::Tool => prompt.contains("find_shoes"),
        Fault::LostRules => !prompt.contains("You help in the shop"),
        Fault::TooLong => prompt.split_whitespace().count() > world.limit,
    };
    let rate = match world.fault {
        Fault::Undecided => draw((prompt, world.number, "mood")).sqrt(),
        _ if is_there => world.rates.0,
        _ => world.rates.1,
    };
    let seed = if world.is_steady { 0 } else { seed };
    let is_wrong = draw((prompt, seed, world.number)) < rate;
    text(if is_wrong { "It is Oslo." } else { "It is Zurich." })
}

fn template(body: &Value) -> Result<String, &'static str> {
    let mut body = body.clone();
    let (fault, is_known) =
        WORLD.with_borrow(|world| world.as_ref().map(|one| (one.fault, one.is_known)).unwrap());
    if [Fault::LostRules, Fault::HarmlessLoss].contains(&fault) && body["messages"][0]["role"] == "system" {
        body["messages"].as_array_mut().unwrap().remove(0);
    }
    let mut prompt = if is_known { chat_ml(&body) } else { healthy(&body) }?;
    if fault == Fault::OddTemplate {
        prompt = prompt.replace("<|im_start|>user", "<|im_start|>~~user");
    }
    Ok(prompt)
}

/// A conversation of a random length with this fault in a random place. `more` lines have nothing to do with it.
fn world(number: u64, fault: Fault, more: usize) -> (World, Value) {
    let mut random = Random(number * 1000);
    let mut texts = vec![("system", random.lines(3))];
    let rules = random.next(16);
    texts[0].1.extend(random.lines(rules));
    texts[0].1.insert(0, "You help in the shop.".to_owned());
    let questions = usize::from(fault == Fault::HarmlessLoss) + random.next(6);
    for _ in 0..questions {
        texts.push(("user", random.lines(1)));
        let count = 1 + random.next(6);
        texts.push(("assistant", random.lines(count)));
    }
    for _ in 0..more {
        let place = random.next(texts.len());
        let line = 1 + random.next(texts[place].1.len());
        let new = random.lines(1);
        texts[place].1.splice(line..line, new);
    }
    let mut guilty = Vec::new();
    let count = match fault {
        Fault::Line | Fault::HarmlessLoss => 1,
        Fault::TwoLines => 2,
        _ => 0,
    };
    for index in 0..count {
        // Nothing in a system prompt that gets lost can be to blame.
        let first = usize::from(fault == Fault::HarmlessLoss);
        let place = first + random.next(texts.len() - first);
        let line = 1 + random.next(texts[place].1.len());
        let mark = format!("guilty{index}");
        // Often, the wrong answer was taken from there.
        let word = if random.next(2) == 0 { "Oslo is nice" } else { "It rains today" };
        texts[place].1.insert(line, format!("{word} {mark}."));
        guilty.push(((place + 1, line + 1), mark));
    }
    // What the person expects can stand somewhere, but a text with it that gets lost would be a cause.
    if random.next(2) == 0 && fault != Fault::HarmlessLoss {
        let place = random.next(texts.len());
        texts[place].1.push("Our city is Zurich since May.".to_owned());
    }
    // A second line may have moved the first one.
    for ((place, line), mark) in &mut guilty {
        *line = 1 + texts[*place - 1].1.iter().position(|text| text.contains(mark.as_str())).unwrap();
    }
    let lengths = texts.iter().map(|(_, lines)| lines.len()).collect();
    let mut messages: Vec<_> =
        texts.iter().map(|(role, lines)| json!({"role": role, "content": lines.join("\n")})).collect();
    messages.push(json!({"role": "user", "content": "Which city is the shop in?"}));
    let is_steady = random.next(2) == 0;
    let length: usize = messages.iter().map(|one| one["content"].as_str().unwrap().split(' ').count()).sum();
    let world = World {
        fault,
        rates: ([1.0, 0.95, 0.85][random.next(3)], [0.0, 0.05, 0.1][random.next(3)]),
        is_steady,
        is_known: [Fault::OddTemplate, Fault::HiddenSetting].contains(&fault)
            || draw((number, "family")) < 0.5,
        guilty,
        lengths,
        limit: length * 8 / 10,
        number,
    };
    let penalty = if fault == Fault::Setting { 1.4 } else { 0.2 };
    let temperature = if is_steady { 0.0 } else { 0.7 };
    // Tools have few words, but they would count.
    let count = if fault == Fault::TooLong { 0 } else { random.next(6) };
    let mut tools: Vec<_> = (0..count).map(|_| tool(&format!("t{}", random.next(1000)))).collect();
    if fault == Fault::Tool {
        tools.insert(random.next(tools.len() + 1), tool("find_shoes"));
    }
    let mut request = json!({"messages": messages, "temperature": temperature, "frequency_penalty": penalty, "max_tokens": 300});
    if !tools.is_empty() {
        request["tools"] = json!(tools);
    }
    (world, request)
}

fn judge(world: &World, explanation: &Explanation) -> Verdict {
    let Some(cause) = &explanation.cause else { return Verdict::Open };
    if cause.kind == CauseKind::Chance {
        return Verdict::Chance;
    }
    let is_right = match world.fault {
        Fault::Line | Fault::TwoLines | Fault::HarmlessLoss => {
            let named = named(&cause.summary, &world.lengths);
            if !world.guilty.iter().all(|(place, _)| named.contains(place)) {
                return Verdict::Wrong;
            }
            // Nobody needs the line of a message that has only one or two.
            let is_innocent = |place: &&(usize, usize)| {
                world.lengths[place.0 - 1] > 2 && world.guilty.iter().all(|(guilty, _)| guilty != *place)
            };
            if named.iter().any(|place| is_innocent(&place)) {
                return Verdict::InPart;
            }
            true
        }
        Fault::Tool if cause.kind == CauseKind::Tools && !cause.summary.contains("the tool find_shoes") => {
            return Verdict::InPart;
        }
        Fault::Tool => cause.kind == CauseKind::Tools,
        Fault::LostRules => cause.kind == CauseKind::NeverArrived,
        Fault::OddTemplate => cause.kind == CauseKind::WrongFormat,
        Fault::HiddenSetting if cause.summary.starts_with("The fault lies between") => {
            return Verdict::InPart;
        }
        Fault::HiddenSetting => cause.kind == CauseKind::Settings,
        Fault::Setting => cause.summary.contains("frequency_penalty"),
        Fault::TooLong => {
            ["too long", "distracted by the rest"].iter().any(|what| cause.summary.contains(what))
        }
        Fault::Weak | Fault::Forgetful | Fault::Undecided => false,
    };
    if is_right { Verdict::Right } else { Verdict::Wrong }
}

fn run(number: u64, fault: Fault) -> (Explanation, Verdict) {
    run_with(number, fault, 0)
}

fn run_with(number: u64, fault: Fault, more: usize) -> (Explanation, Verdict) {
    let options = Options::new("http://127.0.0.1:1").unwrap();
    let (world, request) = world(number, fault, more);
    WORLD.set(Some(world.clone()));
    let marks = if world.is_known { MARKS } else { &[] };
    let quirk = if fault == Fault::HiddenSetting { QUIRK } else { "" };
    let settings = |body: &Value| format!("\npenalty {}", body["frequency_penalty"]);
    let server = FakeServer { marks, quirk, settings, ..FakeServer::llama_server(template, model) };
    let mut session = session(&server, request);
    session.turns[0].answer = Some(answer(&text("It is Oslo.")));
    let question = Question { expected: Some("Zurich".to_owned()), ..default_question() };
    let reads = std::env::var("READS").ok().and_then(|reads| reads.parse().ok());
    let slow = Slow::new(&server, &session.turns[0].request, reads.filter(|_| more > 0));
    let is_traced = std::env::var("TRACE").is_ok();
    let explanation = explain_with(&slow, &options, &session, &question, &|progress| {
        if is_traced {
            println!("{:>6} % {progress:?}", slow.percent());
        }
    });
    if is_traced {
        println!("DONE {:?} {fault:?} at {}", judge(&world, &explanation), READ.get());
    }
    let verdict = judge(&world, &explanation);
    (explanation, verdict)
}

#[test]
fn a_wrong_cause_is_rare_in_a_chat() {
    check(&FAULTS, run, |fault| match fault {
        Fault::Weak | Fault::Forgetful | Fault::Undecided => 0,
        _ => 90,
    });
}

#[test]
fn a_wrong_cause_is_rare_in_a_long_chat() {
    check(&FAULTS, |number, fault| run_with(number, fault, 400), |_| 0);
}

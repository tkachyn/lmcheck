//! Hundreds of made-up models with a known fault, to measure how often `why` finds it and how often it blames something
//! else. The models are noisy like real ones: they make the mistake without the fault as well, or not every time with it,
//! and some change their mind with every other word of the request.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

#[path = "support/made_up.rs"]
mod made_up;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use lmcheck_core::{CauseKind, Explanation, Options, Question, explain_with};
use made_up::{FakeServer, answer, default_question, healthy, session, text, tool};
use serde_json::{Value, json};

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
}

const FAULTS: [Fault; 10] = [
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
];

#[derive(Debug, Clone)]
struct World {
    fault: Fault,
    /// How often the answer is wrong with the fault, and how often without it.
    rates: (f64, f64),
    /// Whether the same request always gets the same answer.
    is_steady: bool,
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

/// A number from 0 to 1 that depends only on what is given.
fn draw(what: impl Hash) -> f64 {
    let mut hasher = DefaultHasher::new();
    what.hash(&mut hasher);
    (hasher.finish() % 1_000_000) as f64 / 1_000_000.0
}

struct Random(u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 += 1;
        (draw((self.0, "random")) * below as f64) as usize
    }

    fn sentence(&mut self) -> String {
        const WORDS: [&str; 24] = [
            "the", "shop", "opens", "early", "and", "every", "order", "leaves", "with", "a", "short", "note",
            "that", "names", "one", "person", "who", "packed", "it", "in", "blue", "paper", "before", "noon",
        ];
        let count = 5 + self.next(12);
        let words: Vec<_> = (0..count).map(|_| WORDS[self.next(WORDS.len())]).collect();
        format!("{} k{}.", words.join(" "), self.next(1_000_000))
    }

    fn lines(&mut self, count: usize) -> Vec<String> {
        (0..count).map(|_| self.sentence()).collect()
    }
}

fn model(prompt: &str, seed: u64) -> Value {
    let world = WORLD.with_borrow(|world| world.clone().unwrap());
    let is_there = match world.fault {
        Fault::Line | Fault::TwoLines | Fault::HarmlessLoss => {
            world.guilty.iter().any(|(_, word)| prompt.contains(word))
        }
        Fault::Setting => prompt.contains("penalty 1.4"),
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
    let fault = WORLD.with_borrow(|world| world.as_ref().unwrap().fault);
    if [Fault::LostRules, Fault::HarmlessLoss].contains(&fault) && body["messages"][0]["role"] == "system" {
        body["messages"].as_array_mut().unwrap().remove(0);
    }
    let body = &body;
    Ok(format!("penalty {}\n{}", body["frequency_penalty"], healthy(body)?))
}

/// A conversation of a random length with this fault in a random place.
fn world(number: u64, fault: Fault) -> (World, Value) {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Verdict {
    Right,
    /// The guilty line, with more around it.
    InPart,
    /// No cause.
    Open,
    /// That it is chance or that the model is undecided.
    Chance,
    Wrong,
}

/// The lines that a summary names, by message and line, both counted from 1.
fn named(summary: &str, lengths: &[usize]) -> Vec<(usize, usize)> {
    let is_all = summary.contains("everything that was said");
    let whole = |message: usize| (1..=lengths[message - 1]).map(move |line| (message, line));
    if is_all {
        return (1..=lengths.len()).flat_map(whole).collect();
    }
    let numbers = |words: &mut std::iter::Peekable<std::vec::IntoIter<&str>>| {
        let mut found: Vec<usize> = Vec::new();
        let mut is_range = false;
        while let Some(word) = words.peek() {
            match word.trim_end_matches([',', '.']).parse() {
                Ok(number) if is_range => found.extend(found.last().unwrap() + 1..=number),
                Ok(number) => found.push(number),
                Err(_) if ["and", "to"].contains(word) => {}
                Err(_) => break,
            }
            is_range = *word == "to";
            words.next();
        }
        found
    };
    let mut words = summary.split(' ').collect::<Vec<_>>().into_iter().peekable();
    let mut lines = None;
    let mut found = Vec::new();
    while let Some(word) = words.next() {
        let messages = match word {
            "line" | "lines" => {
                lines = Some(numbers(&mut words));
                continue;
            }
            "message" | "messages" => numbers(&mut words),
            "system" => vec![1],
            _ => continue,
        };
        match lines.take() {
            Some(lines) => found.extend(lines.into_iter().map(|line| (messages[0], line))),
            None => found.extend(messages.into_iter().flat_map(whole)),
        }
    }
    found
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
        Fault::Setting => cause.summary.contains("frequency_penalty"),
        Fault::TooLong => {
            ["too long", "distracted by the rest"].iter().any(|what| cause.summary.contains(what))
        }
        Fault::Weak | Fault::Forgetful | Fault::Undecided => false,
    };
    if is_right { Verdict::Right } else { Verdict::Wrong }
}

fn try_all(count: u64) -> BTreeMap<(Fault, Verdict), u32> {
    let options = Options::new("http://127.0.0.1:1").unwrap();
    let mut results = BTreeMap::new();
    for number in 0..count {
        let fault = FAULTS[usize::try_from(number).unwrap() % FAULTS.len()];
        let (world, request) = world(number, fault);
        WORLD.set(Some(world.clone()));
        let server = FakeServer::llama_server(template, model);
        let mut session = session(&server, request);
        session.turns[0].answer = Some(answer(&text("It is Oslo.")));
        let question = Question { expected: Some("Zurich".to_owned()), ..default_question() };
        let explanation = explain_with(&server, &options, &session, &question, &|_| {});
        assert_eq!(explanation.error, None);
        let verdict = judge(&world, &explanation);
        // For whoever looks at a test that failed.
        if verdict == Verdict::Wrong {
            let trials: Vec<_> =
                explanation.trials.iter().map(|one| (&one.change, one.mistakes, one.answers)).collect();
            println!(
                "{number} {world:?}\n  {:?}\n  {:?}\n  {trials:?}",
                explanation.cause, explanation.quote
            );
        }
        *results.entry((fault, verdict)).or_insert(0) += 1;
    }
    results
}

#[test]
fn a_wrong_cause_is_rare_whatever_the_model_is_like() {
    const EACH: u32 = 50;
    let results = try_all(u64::from(EACH) * FAULTS.len() as u64);
    let count = |fault, verdict| results.get(&(fault, verdict)).copied().unwrap_or(0);
    let wrong: u32 = FAULTS.into_iter().map(|fault| count(fault, Verdict::Wrong)).sum();
    assert!(wrong * 50 <= EACH * FAULTS.len() as u32, "more than 2 % are wrong: {results:#?}");
    for fault in FAULTS {
        let found = count(fault, Verdict::Right) + count(fault, Verdict::InPart);
        let least = match fault {
            Fault::Weak | Fault::Forgetful | Fault::Undecided => 0,
            Fault::TooLong => EACH * 7 / 10,
            _ => EACH * 9 / 10,
        };
        assert!(found >= least, "{fault:?} is found too rarely: {results:#?}");
    }
}

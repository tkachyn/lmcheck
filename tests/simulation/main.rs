//! Hundreds of made-up models with a known fault, to measure how often `why` finds it and how often it blames something
//! else. The models are noisy like real ones: they make the mistake without the fault as well, or not every time with it,
//! and some change their mind with every other word of the request.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod agent_world;
mod agents;
mod chats;
mod invented;
#[path = "../support/made_up.rs"]
mod made_up;
mod refusals;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use culp_core::{ErrorCode, Explanation, Failure, Reply, Request, Transport};
use made_up::FakeServer;
use serde_json::Value;

/// A number from 0 to 1 that depends only on what is given.
pub fn draw(what: impl Hash) -> f64 {
    let mut hasher = DefaultHasher::new();
    what.hash(&mut hasher);
    (hasher.finish() % 1_000_000) as f64 / 1_000_000.0
}

pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self, below: usize) -> usize {
        self.0 += 1;
        (draw((self.0, "random")) * below as f64) as usize
    }

    pub fn sentence(&mut self) -> String {
        const WORDS: [&str; 24] = [
            "the", "shop", "opens", "early", "and", "every", "order", "leaves", "with", "a", "short", "note",
            "that", "names", "one", "person", "who", "packed", "it", "in", "blue", "paper", "before", "noon",
        ];
        let count = 5 + self.next(12);
        let words: Vec<_> = (0..count).map(|_| WORDS[self.next(WORDS.len())]).collect();
        format!("{} k{}.", words.join(" "), self.next(1_000_000))
    }

    pub fn lines(&mut self, count: usize) -> Vec<String> {
        (0..count).map(|_| self.sentence()).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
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
pub fn named(summary: &str, lengths: &[usize]) -> Vec<(usize, usize)> {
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
        // "The last message" has no number.
        if messages.is_empty() {
            continue;
        }
        match lines.take() {
            Some(lines) => found.extend(lines.into_iter().map(|line| (messages[0], line))),
            None => found.extend(messages.into_iter().flat_map(whole)),
        }
    }
    found
}

thread_local! {
    static SEEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static READ: Cell<usize> = const { Cell::new(0) };
}

/// Counts the letters that a server has to read. It remembers the prompts that it has read before.
fn read(prompt: &str) {
    const BLOCK: usize = 64;
    let same = |seen: &String| {
        let blocks = seen.as_bytes().chunks(BLOCK).zip(prompt.as_bytes().chunks(BLOCK));
        BLOCK * blocks.take_while(|(one, other)| one == other).count()
    };
    let known = SEEN.with_borrow(|seen| seen.iter().map(same).max().unwrap_or(0));
    SEEN.with_borrow_mut(|seen| seen.push(prompt.to_owned()));
    READ.set(READ.get() + prompt.len().saturating_sub(known));
}

/// A server that is so slow that culp has only the time to let it read so many letters.
pub struct Slow<'a> {
    server: &'a FakeServer,
    length: usize,
    letters: usize,
}

impl<'a> Slow<'a> {
    /// `reads` is how often the server can read the whole conversation before the time is up.
    pub fn new(server: &'a FakeServer, request: &Value, reads: Option<usize>) -> Self {
        READ.set(0);
        SEEN.take();
        let length = request["messages"].to_string().len() + request["tools"].to_string().len();
        Self { server, length, letters: reads.map_or(usize::MAX, |reads| reads * length) }
    }

    /// What was read so far, compared with the conversation.
    pub fn percent(&self) -> usize {
        READ.get() * 100 / self.length
    }
}

impl Transport for Slow<'_> {
    fn send(&self, request: &Request) -> Result<Reply, Failure> {
        if READ.get() > self.letters {
            return Err(Failure { code: ErrorCode::Timeout, message: "too long".to_owned() });
        }
        self.server.send(request)
    }

    fn pause(&self, _: Duration) -> Result<(), Failure> {
        Ok(())
    }
}

/// Tries every kind of fault as often as the others. `run` explains one world and says how good that is.
fn try_all<Fault: Copy + Ord + Debug>(
    faults: &[Fault],
    each: u32,
    run: impl Fn(u64, Fault) -> (Explanation, Verdict),
) -> BTreeMap<(Fault, Verdict), u32> {
    let mut results = BTreeMap::new();
    let mut costs: BTreeMap<Fault, Vec<usize>> = BTreeMap::new();
    for (number, fault) in (0..each).flat_map(|_| faults).enumerate() {
        READ.set(0);
        SEEN.take();
        let (explanation, verdict) = run(number as u64, *fault);
        costs.entry(*fault).or_default().push(READ.get());
        assert!(explanation.error.as_ref().is_none_or(|error| error.code == ErrorCode::Timeout));
        // For whoever looks at a test that failed.
        if verdict == Verdict::Wrong {
            let trials = explanation.trials.iter().map(|one| (&one.change, one.mistakes, one.answers));
            let trials: Vec<_> = trials.collect();
            println!(
                "{number} {fault:?}\n  {:?}\n  {:?}\n  {trials:?}",
                explanation.cause, explanation.quote
            );
        }
        *results.entry((*fault, verdict)).or_insert(0) += 1;
    }
    for (fault, costs) in costs {
        println!("COST {fault:?} {}", costs.iter().sum::<usize>() / costs.len());
    }
    results
}

/// Checks that a wrong cause is rare, and that at least `least(fault)` of 100 faults are found.
fn check<Fault: Copy + Ord + Debug>(
    faults: &[Fault],
    run: impl Fn(u64, Fault) -> (Explanation, Verdict),
    least: impl Fn(Fault) -> u32,
) {
    const EACH: u32 = 50;
    let results = try_all(faults, EACH, run);
    let count = |fault: &Fault, verdict| results.get(&(*fault, verdict)).copied().unwrap_or(0);
    let wrong: u32 = faults.iter().map(|fault| count(fault, Verdict::Wrong)).sum();
    let all: u32 = results.values().sum();
    println!("{results:#?}");
    assert!(wrong * 50 <= all, "more than 2 % are wrong: {results:#?}");
    for fault in faults {
        let found = count(fault, Verdict::Right) + count(fault, Verdict::InPart);
        assert!(found * 100 >= EACH * least(*fault), "{fault:?} is found too rarely: {results:#?}");
    }
}

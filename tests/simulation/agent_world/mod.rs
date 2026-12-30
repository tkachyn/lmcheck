//! Whole sessions of made-up apps with tools, each with one fault that somebody planted. Other than in `invented.rs`, most
//! faults are made by the app itself, and often there is nothing in the request whose removal makes the answer right: a
//! tool failed or was asked for something else, a message was lost, an instruction is out of date. The model passes on
//! what it got. The judge wants to hear where the fault is and what is wrong there.
//!
//! Half of the kinds are held back: of these the tests print only sums, so that nobody works towards single ones.
//!
//! `EACH=8` runs more worlds, `ONLY=OtherThing` only one kind, `SHOW=5` prints whole sessions, `ALL=1` also the outcomes
//! that are right, and `TRACE=1` prints what was tried.

mod app;
mod domains;
mod faults;
mod judge;
mod model;
mod passage;
mod reading;
mod world;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use culp_core::{
    Explanation, Failure, ModelAnswer, Options, Question, Reply, Request, Session, Transport, explain_with,
};
use serde_json::{Value, json};

use crate::made_up::{FakeServer, default_question};
use crate::{Random, Slow, Verdict, draw, read};
use app::{App, Step, send};
use faults::Kind::{self, *};
use faults::{Group, KINDS, group_of, is_held_back, spec};
use world::{Task, World};

thread_local! {
    static WORLD: RefCell<Option<Rc<World>>> = const { RefCell::new(None) };
}

fn current() -> Rc<World> {
    WORLD.with_borrow(|world| world.clone().unwrap())
}

fn gateway(body: &mut Value) {
    if let Some(kind) = current().fault {
        passage::gateway(kind, body);
    }
}

fn write(prompt: &str, seed: u64) -> Value {
    let world = current();
    if world.is_counted {
        read(prompt);
    }
    world.mind.write(prompt, if world.is_steady { 0 } else { seed })
}

fn whole(message: Value) -> Value {
    if current().is_streamed { message } else { passage::back(&current(), message) }
}

fn pieces(message: Value) -> Value {
    if current().is_streamed { passage::back(&current(), message) } else { message }
}

/// Makes this the world of the thread.
fn server(world: &World) -> FakeServer {
    WORLD.set(Some(Rc::new(world.clone())));
    let marks: &[&str] = if world.is_llama {
        &["<|start_header_id|>", "<|end_header_id|>", "<|eot_id|>"]
    } else {
        &["<|im_start|>", "<|im_end|>"]
    };
    let server = FakeServer {
        layer: gateway,
        reader: whole,
        pieces,
        marks,
        settings: passage::settings,
        stop_words: if world.mind.runs_on { &["\nObservation:"] } else { &[] },
        drops_oldest: world.is_ollama,
        is_ollama: world.is_ollama,
        usual_context: world.context,
        ..FakeServer::llama_server(|body| passage::template(&current(), body), write)
    };
    FakeServer { is_other: world.is_other && !world.is_ollama, ..server }
}

/// The made-up server always says that its context is small.
///
/// Like real servers, this one also says which model answers.
struct Desk<'a> {
    server: Slow<'a>,
    fault: Option<Kind>,
}

impl Transport for Desk<'_> {
    fn send(&self, request: &Request) -> Result<Reply, Failure> {
        let mut reply = self.server.send(request)?;
        if request.path == "/props" {
            let text = String::from_utf8(reply.body).unwrap();
            reply.body = text.replace("\"n_ctx\":4096", "\"n_ctx\":32768").into_bytes();
        } else if ["/v1/chat/completions", "/v1/models"].contains(&request.path.as_str())
            && let Ok(mut body) = serde_json::from_slice::<Value>(&reply.body)
            && reply.status == 200
        {
            if let Some(models) = body["data"].as_array_mut() {
                models[0]["meta"]["n_params"] = json!(7_600_000_000_u64);
                if matches!(self.fault, Some(GatewaySmallModel | AsksSmallModel)) {
                    models.push(
                        json!({"id": "small", "meta": {"n_ctx_train": 32768, "n_params": 490_000_000}}),
                    );
                }
            } else {
                let asked = request.body.as_ref().and_then(|body| body["model"].as_str()).unwrap_or("fake");
                let is_small = self.fault == Some(GatewaySmallModel);
                body["model"] = json!(if is_small { "small" } else { asked });
            }
            reply.body = body.to_string().into_bytes();
        }
        Ok(reply)
    }

    fn pause(&self, _: Duration) -> Result<(), Failure> {
        Ok(())
    }
}

pub struct Case {
    world: World,
    steps: Vec<Step>,
    /// The place of the answer that the person asks about.
    asked: usize,
    question: Question,
}

impl Case {
    fn kind(&self) -> Kind {
        self.world.fault.unwrap()
    }

    fn answer(&self) -> &ModelAnswer {
        self.steps[self.asked].turn.answer.as_ref().unwrap()
    }
}

fn has(answer: &ModelAnswer, words: &str) -> bool {
    answer.text.contains(words)
        || answer.calls.iter().any(|call| call.name.contains(words) || call.arguments.contains(words))
}

/// What a person complains about if the answer has too much in it.
fn too_much(kind: Option<Kind>) -> Option<&'static str> {
    match kind {
        Some(ForcesClock) => Some("10:42"),
        Some(OwnStopWords) => Some("Observation:"),
        Some(CallAsText) => Some("<tool_call>"),
        _ => None,
    }
}

/// The answer that counts: the last one to the question, or the call that does what the person wants.
fn asked_step(world: &World, steps: &[Step]) -> Option<usize> {
    let own = || (0..steps.len()).filter(|index| steps[*index].line == world.key);
    let tool = match world.task {
        Task::Act | Task::Advice => world.domain().act.tool,
        Task::Note => "add_note",
        Task::Recall => "send_message",
        _ => "",
    };
    let calls = |index: &usize| {
        let answer = steps[*index].turn.answer.as_ref().unwrap();
        answer.calls.iter().any(|call| call.name.ends_with(tool))
    };
    own().filter(|_| !tool.is_empty()).find(calls).or_else(|| own().next_back())
}

/// The same world with a model that always does its best.
fn at_its_best(world: &World) -> World {
    let mut world = world.clone();
    world.mind.good = 1.0;
    world.mind.slip = 0.0;
    world.mind.is_touchy = false;
    world
}

/// What the answer says about the thing that the question that goes wrong is about.
fn own_line<'a>(world: &World, answer: &'a ModelAnswer) -> Option<&'a str> {
    let about = &world.things[*world.about.first()?];
    answer.text.lines().find(|line| line.contains(about.name) || line.contains(&about.id))
}

/// The question that a person would ask: with the words that they expected, or with those that are wrong.
fn question(world: &World, answer: &ModelAnswer, expected: &str) -> Question {
    let seed = (world.number, "question");
    // Of two answers in one text, only one has to be wrong.
    let line = own_line(world, answer).filter(|line| line.starts_with("The "));
    // Both values are there, but not where they belong.
    if let Some((_, words)) = line.and_then(|line| line.split_once(" of "))
        && has(answer, expected)
        && world.fault == Some(ResultsSwapped)
    {
        return Question { wrong: Some(words.trim_end_matches('.').to_owned()), ..default_question() };
    }
    let said = line.and_then(|line| line.split_once(" is ")).map(|(_, value)| value.trim_end_matches('.'));
    // Whoever only wants it in another form says which.
    let said = said.filter(|value| value.len() < 30 && !world.truth.contains(value)).map(str::to_owned);
    let wrong = match too_much(world.fault) {
        Some(words) => Some(words.to_owned()),
        None => said.filter(|_| draw(seed) < 0.4),
    };
    let is_expected = wrong.is_none() || too_much(world.fault).is_none() && draw(seed) < 0.1;
    Question { expected: is_expected.then(|| expected.to_owned()), wrong, ..default_question() }
}

/// Sentences of ordinary text for about 10,000 tokens.
const LONG: usize = 520;
/// Enough to fill the context that some servers have if nobody changes it.
const MEDIUM: usize = 200;
/// How often a slow server can read the whole conversation before the time is up.
const READS: usize = 6;

/// A session in which this fault leads to a wrong answer.
fn case(number: u64, fault: Option<Kind>, tasks: &[Task], length: usize) -> Option<Case> {
    const TRIES: u64 = 400;
    (0..TRIES).find_map(|attempt| {
        let seed = number * TRIES + attempt;
        let mut random = Random(seed * 77 + 1);
        let mut world = world::build(number, seed, world::pick(&mut random, tasks), length);
        match fault {
            Some(OwnStopWords) => world.mind.runs_on = true,
            Some(ThoughtsUseLimit) => world.mind.thinks = true,
            Some(OrphanResult) => {
                world.is_strict = true;
                world.is_ollama = false;
            }
            Some(ContextFull) => {
                world.is_ollama = true;
                world.context =
                    world::pick(&mut random, if length > LONG / 2 { &[8192, 10_240] } else { &[2048, 4096] });
            }
            _ => {}
        }
        // The templates of Ollama refuse nothing.
        world.is_strict &= !world.is_ollama;
        if fault == Some(ContextFull) {
            // Of the healthy world, everything fits.
            let context = std::mem::replace(&mut world.context, 32_768);
            let good = App::run(&world, &server(&world));
            let good = &good[asked_step(&world, &good)?];
            has(good.turn.answer.as_ref()?, &world.expected).then_some(())?;
            world.context = context;
        }
        let good = App::run(&world, &server(&world));
        let at = asked_step(&world, &good)?;
        let is_right = has(good[at].turn.answer.as_ref()?, &world.expected);
        if fault != Some(ContextFull) && is_right == world.mind.is_weak {
            return None;
        }
        world.fault = fault;
        let steps = App::run(&world, &server(&world));
        let mut asked = asked_step(&world, &steps)?;
        let mut expected = world.expected.clone();
        // What the model writes if nothing is wrong with the server and the model does its best.
        let best = |request: &Value, fault: Option<Kind>| {
            let world = World { fault, ..at_its_best(&world) };
            send(&server(&world), request)
        };
        if fault.is_some_and(|kind| kind >= CallLost) {
            // The first answer that did not arrive as the model wrote it.
            asked = (0..steps.len()).find(|index| {
                let step = &steps[*index];
                let answer = step.turn.answer.as_ref().unwrap();
                let better = best(&step.turn.request, None);
                step.line == world.key && (answer.text != better.text || answer.calls != better.calls)
            })?;
            let better = best(&steps[asked].turn.request, None);
            if let Some(call) = better.calls.first().filter(|_| !has(&better, &expected)) {
                let given: Value = serde_json::from_str(&call.arguments).unwrap();
                let given =
                    given.as_object().and_then(|all| all.values().next_back()).and_then(Value::as_str);
                expected = match (fault, given) {
                    (Some(ArgumentsEmptied | ArgumentsCut | NumbersLost), Some(given)) => given.to_owned(),
                    _ => call.name.clone(),
                };
            } else if !has(&better, &expected) {
                return None;
            }
        }
        let request = &steps[asked].turn.request;
        let answer = steps[asked].turn.answer.as_ref()?;
        if let Some(kind) = fault {
            let is_wrong = |answer: &ModelAnswer| match too_much(fault) {
                Some(words) => answer.text.contains(words),
                None if kind == NameChanged => answer.calls.iter().any(|call| call.name.contains(':')),
                None if kind == ResultsSwapped => {
                    own_line(&world, answer).is_some_and(|line| !line.contains(&expected))
                }
                None => !has(answer, &expected),
            };
            // A mistake by chance has nothing to do with the fault.
            let same = best(request, fault);
            let is_ours = is_wrong(answer) && answer.text == same.text && answer.calls == same.calls;
            if !is_ours || steps[asked].line != world.key {
                return None;
            }
            if faults::is_missing_tool(kind) && draw((number, "tool")) < 0.6 {
                expected = World { fault: None, ..world.clone() }.vital_tool();
            }
        }
        let mut question = question(&world, answer, &expected);
        if fault == Some(NameChanged) {
            question = Question { wrong: Some("default_api:".to_owned()), ..default_question() };
        }
        question.turn = Some(asked + 1);
        Some(Case { world, steps, asked, question })
    })
}

fn explain(case: &Case, reads: Option<usize>) -> Explanation {
    let options = Options::new("http://127.0.0.1:1").unwrap();
    let world = World { is_counted: reads.is_some(), ..case.world.clone() };
    let server = server(&world);
    let turns: Vec<_> = case.steps.iter().map(|step| step.turn.clone()).collect();
    let slow = Slow::new(&server, &turns[case.asked].request, reads);
    let slow = Desk { server: slow, fault: world.fault };
    explain_with(&slow, &options, &Session { server: None, turns }, &case.question, &|progress| {
        if std::env::var("TRACE").is_ok() {
            println!("    {progress:?}");
        }
    })
}

/// What is needed to see what happened, for a person.
fn describe(case: &Case, explanation: &Explanation, verdict: Verdict, number: u64) -> String {
    let answer = case.answer();
    let step = &case.steps[case.asked];
    let calls: Vec<_> =
        answer.calls.iter().map(|call| format!("{}({})", call.name, call.arguments)).collect();
    let trials: Vec<_> = explanation
        .trials
        .iter()
        .map(|trial| format!("{} {}/{}", trial.change, trial.mistakes, trial.answers))
        .collect();
    let cause = explanation.cause.as_ref().map(|cause| format!("{:?}: {}", cause.kind, cause.summary));
    format!(
        "CASE {verdict:?} {:?} {number} {:?} turn {} of {} touched {:?} {:?}\n  asked {:?}\n  expected {:?} wrong {:?} got {:?} {} {}\n  \
         cause {}\n  quote {:?}\n  fix {}\n  also {:?} error {:?}\n  trials {}",
        case.world.fault,
        case.world.task,
        case.asked + 1,
        case.steps.len(),
        step.touched,
        step.tools,
        case.world.script[case.world.key].lines().next().unwrap_or_default(),
        case.question.expected,
        case.question.wrong,
        answer.text,
        calls.join(" "),
        answer.refusal.as_deref().unwrap_or_default(),
        cause.unwrap_or_else(|| "-".to_owned()),
        explanation.quote.as_deref().map(|quote| quote.chars().take(120).collect::<String>()),
        explanation.fix.as_ref().map_or("-", |fix| fix.summary.as_str()),
        explanation.also,
        explanation.error.as_ref().map(|error| &error.message),
        trials.join("; "),
    )
}

/// The whole conversation, for a person who wants to know whether it could be real.
fn show(case: &Case) {
    let step = &case.steps[case.asked];
    println!("==== {:?}, {:?}, {:?}", case.world.fault, case.world.task, case.question);
    let tools = step.turn.request["tools"].as_array().into_iter().flatten();
    println!("TOOLS {}", tools.map(|tool| tool["function"].to_string()).collect::<Vec<_>>().join("\n      "));
    for (index, message) in step.turn.request["messages"].as_array().unwrap().iter().enumerate() {
        let text = message["content"].as_str().unwrap_or_default();
        let text: String =
            if text.len() > 2500 { text.chars().take(2500).collect() } else { text.to_owned() };
        println!("[{}] {}: {text} {}", index + 1, message["role"].as_str().unwrap(), message["tool_calls"]);
    }
    println!("ANSWER {:?}\n", case.answer());
}

fn number_from(name: &str) -> Option<usize> {
    std::env::var(name).ok()?.parse().ok()
}

/// Works through all jobs with as many threads as the computer has. Each world lives in its own thread.
fn in_parallel<Job: Sync, Done: Send>(jobs: &[Job], work: impl Fn(&Job) -> Done + Sync) -> Vec<Done> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(job) = jobs.get(next.load(Ordering::Relaxed)).and_then(|_| {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    jobs.get(index).map(|job| (index, job))
                }) {
                    let result = work(job.1);
                    done.lock().unwrap().push((job.0, result));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

type Counts = BTreeMap<Verdict, u32>;

fn shares(counts: &Counts) -> String {
    let all: u32 = counts.values().sum();
    let share = |verdict| counts.get(&verdict).copied().unwrap_or(0) * 100 / all.max(1);
    format!(
        "{} worlds: right {} %, in part {} %, open {} %, chance {} %, wrong {} %",
        all,
        share(Verdict::Right),
        share(Verdict::InPart),
        share(Verdict::Open),
        share(Verdict::Chance),
        share(Verdict::Wrong)
    )
}

/// The kinds and how often each is tried: 60 of 100 faults are made by the app, 25 on the way to the model, and 15 are
/// settings or happen to the answer.
fn plan(all: usize) -> Vec<(u64, Kind)> {
    let mut jobs = Vec::new();
    for (group, share) in [(Group::App, 60), (Group::Server, 25), (Group::Back, 15)] {
        let kinds: Vec<_> = KINDS.iter().copied().filter(|kind| group_of(*kind) == group).collect();
        jobs.extend((0..all * share / 100).map(|index| (index as u64, kinds[index % kinds.len()])));
    }
    jobs
}

#[test]
fn faults_of_whole_apps_are_explained() {
    let only = std::env::var("ONLY").ok();
    let mut jobs = plan(number_from("WORLDS").unwrap_or(400));
    jobs.retain(|(_, kind)| only.as_ref().is_none_or(|only| *only == format!("{kind:?}")));
    let results = in_parallel(&jobs, |(index, kind)| {
        let number = *kind as u64 * 10_000 + index;
        // Every fourth world is long, and its server slow.
        let is_long = draw((number, "long")) < 0.25;
        let length = match kind {
            _ if is_long => LONG,
            ContextFull => MEDIUM,
            _ => 0,
        };
        let made = case(number, Some(*kind), spec(*kind).tasks, length)?;
        let explanation = explain(&made, is_long.then_some(READS));
        let verdict = judge::judge(&made, &explanation);
        let text = describe(&made, &explanation, verdict, number);
        Some((verdict, is_long, text, made))
    });
    let mut sums: BTreeMap<(bool, Group), Counts> = BTreeMap::new();
    let mut lengths: BTreeMap<(bool, bool), Counts> = BTreeMap::new();
    let mut halves: BTreeMap<bool, Counts> = BTreeMap::new();
    let mut kinds: BTreeMap<Kind, Counts> = BTreeMap::new();
    let mut total = Counts::new();
    let mut failed = Vec::new();
    let mut shown = 0;
    for ((_, kind), result) in jobs.iter().zip(&results) {
        let Some((verdict, is_long, text, made)) = result else {
            failed.push(*kind);
            continue;
        };
        let is_hidden = is_held_back(*kind);
        *sums.entry((is_hidden, group_of(*kind))).or_default().entry(*verdict).or_default() += 1;
        *lengths.entry((is_hidden, *is_long)).or_default().entry(*verdict).or_default() += 1;
        *halves.entry(is_hidden).or_default().entry(*verdict).or_default() += 1;
        *total.entry(*verdict).or_default() += 1;
        if is_hidden {
            continue;
        }
        *kinds.entry(*kind).or_default().entry(*verdict).or_default() += 1;
        if *verdict != Verdict::Right || number_from("ALL").is_some() {
            println!("{text}");
        }
        if shown < number_from("SHOW").unwrap_or(0) && (!is_long || only.is_some()) {
            shown += 1;
            show(made);
        }
    }
    for (kind, counts) in &kinds {
        println!("REAL KIND {kind:?} {counts:?}");
    }
    for ((is_hidden, group), counts) in &sums {
        println!("REAL SUM ({is_hidden}, {group:?}) {counts:?}");
    }
    for ((is_hidden, is_long), counts) in &lengths {
        println!("REAL LENGTH (hidden {is_hidden}, long {is_long}) {}", shares(counts));
    }
    for (is_hidden, counts) in &halves {
        println!("REAL HALF (hidden {is_hidden}) {}", shares(counts));
    }
    println!("REAL ALL {}", shares(&total));
    // Kinds that are held back count as well. Their names say nothing about how well they are explained.
    assert!(failed.is_empty(), "no world in which these do harm: {failed:?}");
}

#[test]
fn a_healthy_app_and_a_weak_model_are_not_blamed() {
    const TASKS: [Task; 14] = [
        Task::ByName,
        Task::ById,
        Task::Pair,
        Task::Listed,
        Task::Handbook,
        Task::Step,
        Task::Act,
        Task::Reference,
        Task::Note,
        Task::FollowUp,
        Task::Recall,
        Task::Advice,
        Task::House,
        Task::Recheck,
    ];
    let jobs: Vec<u64> = (0..180).collect();
    let results = in_parallel(&jobs, |number| {
        let is_weak = number % 3 == 2;
        let is_long = draw((number, "long")) < 0.25;
        let tasks: &[Task] = if is_weak { &[Task::Sum] } else { &TASKS };
        let mut made = case(9_000_000 + number, None, tasks, if is_long { LONG } else { 0 })?;
        // Every other person asks although the answer was right, and the others had bad luck once.
        let request = made.steps[made.asked].turn.request.clone();
        let fits = |answer: &ModelAnswer| has(answer, &made.world.expected);
        let rate = {
            let server = server(&made.world);
            let good = (2..12).filter(|seed| {
                let mut body = request.clone();
                body["seed"] = json!(seed);
                let request =
                    Request { uses_model: true, ..Request::post("/v1/chat/completions".to_owned(), body) };
                let body: Value = serde_json::from_slice(&server.send(&request).unwrap().body).unwrap();
                fits(&crate::made_up::answer(&body["choices"][0]["message"]))
            });
            good.count()
        };
        if !is_weak && number % 2 == 0 {
            made.question = Question { turn: made.question.turn, ..default_question() };
        } else if !is_weak {
            let unlucky = ModelAnswer { text: model::SLIP.to_owned(), status: 200, ..ModelAnswer::default() };
            made.steps[made.asked].turn.answer = Some(unlucky);
        }
        let explanation = explain(&made, is_long.then_some(READS));
        let verdict = judge::judge(&made, &explanation);
        let text = match &explanation.cause {
            Some(_) if verdict == Verdict::Wrong => describe(&made, &explanation, verdict, *number),
            _ => String::new(),
        };
        Some((is_weak, verdict, text, rate))
    });
    let mut sums: BTreeMap<bool, Counts> = BTreeMap::new();
    let mut unreliable = 0;
    for result in &results {
        let (is_weak, verdict, text, rate) = result.as_ref().expect("a world without a fault");
        *sums.entry(*is_weak).or_default().entry(*verdict).or_default() += 1;
        if !text.is_empty() {
            println!("{text}");
        }
        unreliable += usize::from(if *is_weak { *rate > 0 } else { *rate < 5 });
    }
    for (is_weak, counts) in &sums {
        let name = if *is_weak { "TOO WEAK" } else { "HEALTHY" };
        let blamed = counts.get(&Verdict::Wrong).copied().unwrap_or(0);
        println!("REAL {name} blamed {blamed} of {}: {counts:?}", counts.values().sum::<u32>());
    }
    assert!(unreliable * 20 <= results.len(), "{unreliable} worlds are not what they should be");
}

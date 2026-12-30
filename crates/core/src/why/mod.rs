//! Finds out why a model gave a wrong answer, by trying it on the server it came from.
//!
//! The same request is sent again to see how often the mistake comes back. Then one thing is changed at a time: parts
//! that never reached the model are delivered in another way, and parts of the conversation are left out. A change that
//! makes the mistake go away more often than luck would is the cause.

mod absent;
mod added;
mod asked;
mod clean;
mod compare;
mod controls;
mod edits;
mod endless;
mod examples;
mod experiments;
mod facts;
mod fields;
mod first_look;
mod first_time;
mod formats;
mod garbled;
mod history;
mod images;
mod investigation;
mod lab;
mod links;
mod losses;
mod missing;
mod mistake;
mod names;
mod normal;
mod notation;
mod orders;
mod parts;
mod patience;
mod proof;
mod received;
mod records;
mod refusal;
mod rendering;
mod results;
mod rounds;
mod sanity;
mod search;
mod searches;
mod short;
mod shortened;
mod shortfall;
pub(crate) mod size;
mod spellings;
mod spoiled;
mod standard;
mod suspects;
mod swaps;
mod trace;
mod units;
mod unread;

use std::collections::BTreeMap;
use std::time::Instant;

use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::VERSION;
use crate::engine::{Overflow, detect_any};
use crate::http::{Failure, HttpTransport, Transport};
use crate::options::{InvalidOption, Options};
use crate::report::{EngineInfo, ErrorCode, Fix, Level, RunError};
use crate::session::history::dropped_tool;
use crate::session::{Session, Turn};
pub use edits::{Edit, Idea};
use investigation::Investigation;
use lab::Lab;
use losses::{Arrival, Losses, Sight};
use mistake::Mistake;
pub use proof::{ATTEMPT_VERSION, Attempt, Control, Verdict};

/// Version of the format of [`Explanation`].
pub const EXPLANATION_VERSION: u32 = 1;

/// How many of the last requests are looked at if no answer is visibly wrong. Later ones contain the earlier ones.
const LOOKED_AT: usize = 5;

/// What a search is doing, for someone who watches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress<'a> {
    /// Something that does not show whether the mistake comes back.
    Step(&'a str),
    /// What became certain before the model had to answer again.
    Found(&'a str),
    /// The request is now sent like this. An [`Answer`](Self::Answer) follows for each attempt.
    Trying(&'a str),
    Answer {
        is_wrong: bool,
    },
}

/// Which answer to explain, and what is wrong with it.
#[derive(Debug, Clone, Default)]
pub struct Question {
    /// Counted from 1. Without it, the answer is chosen where the last question of the user visibly went wrong first, or
    /// one whose request lost something.
    pub turn: Option<usize>,
    /// Words that should not be in the answer. Next to `expected`, they say which words were wrong.
    pub wrong: Option<String>,
    /// Words that should be in the answer, such as the name of a tool.
    pub expected: Option<String>,
    /// How often to try each variation.
    pub runs: u32,
}

/// Why a model gave a wrong answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Explanation {
    /// Version of this format. Fields can be added within a version, but never removed or changed.
    #[schemars(extend("const" = EXPLANATION_VERSION))]
    pub schema: u32,
    /// Version of the tool that wrote the explanation.
    pub tool_version: String,
    /// The engine that answered, or null if none was recognised.
    pub engine: Option<EngineInfo>,
    pub model: Option<String>,
    /// Tokens that one conversation can have on this server, if it says so.
    #[serde(default)]
    pub context: Option<u64>,
    /// How exactly the model's numbers are stored, such as "Q4_K_M", if the server says so.
    #[serde(default)]
    pub quantization: Option<String>,
    /// How much of the model is in graphics memory, in percent, as the server says. Some versions of Ollama count
    /// ordinary memory as well on some processors.
    #[serde(default)]
    pub on_gpu_percent: Option<u64>,
    /// The settings that the app sent with this request, such as the temperature. Only numbers and switches.
    #[serde(default)]
    pub settings: BTreeMap<String, Value>,
    /// The answer that is explained, counted from 1. Null if nothing is wrong with any of them, as far as can be seen.
    pub turn: Option<usize>,
    /// How many answers the session has.
    pub turns: usize,
    /// What went wrong, or null if there is no mistake to look for.
    pub mistake: Option<MistakeInfo>,
    /// Why, or null if it was not found out. Then `fix` is only what is worth a try, or a change that helped if it was
    /// tried.
    pub cause: Option<Cause>,
    /// What was tried. The first one is the request as the app sent it.
    pub trials: Vec<Trial>,
    /// What was tried without success or found to be in order, as sentences for a person.
    pub ruled_out: Vec<String>,
    pub fix: Option<Fix>,
    /// A chat template for the server that corrects the fault for every app, if there is one. It only takes effect when
    /// the server starts with it, or for Ollama when a model is created with it.
    pub corrected_template: Option<String>,
    /// Other losses, which did not cause this mistake.
    pub also: Vec<String>,
    /// How long it took.
    pub duration_ms: u64,
    /// Why the work ended early, or null.
    pub error: Option<RunError>,
    /// The beginning of the part of the conversation that is the cause, or the words with which the server refused it. For
    /// the person who asked, so it is not part of the JSON form.
    #[serde(skip)]
    pub quote: Option<String>,
}

/// What was wrong with the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MistakeInfo {
    /// Permanent name of this kind of mistake.
    pub id: String,
    /// Completes the sentence "The model ...".
    pub summary: String,
    /// The same with the words that were asked about. For the person who asked, so it is not part of the JSON form.
    #[serde(skip)]
    pub detail: Option<String>,
}

/// Why the answer was wrong.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Cause {
    pub kind: CauseKind,
    /// `proven` if the cause itself was seen, such as a text that never reached the model. `likely` if it explains the
    /// mistake, but there can be other reasons, also if a change there ended the mistake.
    pub level: Level,
    /// Names the parts of the request, but never quotes them.
    pub summary: String,
}

impl Cause {
    pub(crate) fn new(kind: CauseKind, summary: String) -> Self {
        let level = match kind {
            CauseKind::NeverArrived
            | CauseKind::ContextFull
            | CauseKind::AnswerChanged
            | CauseKind::Refused
            | CauseKind::Stored
            | CauseKind::Ignored => Level::Proven,
            CauseKind::Settings
            | CauseKind::OnTheWay
            | CauseKind::Rewritten
            | CauseKind::Added
            | CauseKind::WrongFormat
            | CauseKind::Conversation
            | CauseKind::Tools
            | CauseKind::Broken
            | CauseKind::OtherModel
            | CauseKind::Chance
            | CauseKind::Model => Level::Likely,
        };
        Self { kind, level, summary }
    }
}

/// Where the cause lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(transform = crate::report::open_list)]
#[serde(rename_all = "kebab-case")]
pub enum CauseKind {
    /// Parts of the request never reached the model.
    NeverArrived,
    /// The conversation is longer than the context, so the server left out parts of it.
    ContextFull,
    /// The server refused the request.
    Refused,
    /// Something between the app and the model gives a stored answer instead of asking the model.
    Stored,
    /// The model wrote something else than the app received.
    AnswerChanged,
    /// Something between the app and the model changes the request, the settings or the answer. It is certain that it does,
    /// but not which of them.
    OnTheWay,
    /// The server does not follow a setting with which the app demands a form of the answer, such as JSON.
    Ignored,
    /// A setting that the app sends leads to the mistake.
    Settings,
    /// The app changed or shortened the earlier conversation, and what the model needs was lost or came out wrong.
    Rewritten,
    /// The chat template puts a text of its own into the conversation, which leads the model to the mistake.
    Added,
    /// The server answers with a much smaller model than the one that the app asked for.
    OtherModel,
    /// The server writes the conversation in a form that belongs to another model.
    WrongFormat,
    /// Something that is part of the conversation leads the model to the mistake.
    Conversation,
    /// The app offers tools that lead the model to the mistake, or leaves out one that it needs.
    Tools,
    /// The model does not work on this server.
    Broken,
    /// A larger model on the same server gives a good answer to the same request.
    Model,
    /// The same request usually gives a good answer.
    Chance,
}

/// How often the mistake came up with one variation of the request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Trial {
    /// What was different.
    pub change: String,
    /// How many answers the model gave.
    pub answers: u32,
    /// How many of them had the mistake.
    pub mistakes: u32,
}

/// The JSON schema of [`Explanation`].
#[must_use]
pub fn explanation_schema() -> serde_json::Value {
    let settings = SchemaSettings::draft2020_12().for_serialize();
    settings.into_generator().into_root_schema_for::<Explanation>().to_value()
}

/// The JSON schema of [`Attempt`].
#[must_use]
pub fn attempt_schema() -> serde_json::Value {
    let settings = SchemaSettings::draft2020_12().for_serialize();
    settings.into_generator().into_root_schema_for::<Attempt>().to_value()
}

/// Explains one answer of a session. `progress` is told what happens.
#[must_use]
pub fn explain(
    options: &Options,
    session: &Session,
    question: &Question,
    progress: &dyn Fn(Progress),
) -> Explanation {
    explain_with(&HttpTransport::new(options), options, session, question, progress)
}

/// Like [`explain`], with a caller-supplied transport.
#[must_use]
pub fn explain_with(
    transport: &dyn Transport,
    options: &Options,
    session: &Session,
    question: &Question,
    progress: &dyn Fn(Progress),
) -> Explanation {
    look_into(transport, options, session, question, progress, |investigation| investigation.run())
}

/// Tests whether an idea about the cause of a mistake holds, with controls that a wrong idea does not pass.
///
/// # Errors
/// The edits of the idea do not fit the request.
pub fn try_idea(
    options: &Options,
    session: &Session,
    question: &Question,
    idea: &Idea,
    progress: &dyn Fn(Progress),
) -> Result<Attempt, InvalidOption> {
    try_idea_with(&HttpTransport::new(options), options, session, question, idea, progress)
}

/// Like [`try_idea`], with a caller-supplied transport.
///
/// # Errors
/// The edits of the idea do not fit the request.
pub fn try_idea_with(
    transport: &dyn Transport,
    options: &Options,
    session: &Session,
    question: &Question,
    idea: &Idea,
    progress: &dyn Fn(Progress),
) -> Result<Attempt, InvalidOption> {
    let is_asked = question.wrong.is_some() || question.expected.is_some();
    let last = session.turns.len();
    let number = answer_to_explain(session, question).or((is_asked || last == 1).then_some(last));
    let turn = number.and_then(|number| session.turns.get(number.checked_sub(1)?));
    let turn = turn.ok_or_else(|| InvalidOption::new("no answer to test the idea on; name its number"))?;
    if !is_asked
        && turn.answer.as_ref().is_some_and(|answer| !Mistake::in_answer(answer, &turn.chat()).is_certain())
    {
        return Err(InvalidOption::new(
            "nothing is visibly wrong with this answer; say what is with --wrong or --expected",
        ));
    }
    let changed = idea.apply(&turn.chat())?;
    let question = Question { turn: number, ..question.clone() };
    let mut finding = None;
    let explanation = look_into(transport, options, session, &question, progress, |investigation| {
        investigation.test(idea, &changed, &mut |found| finding = Some(found))
    });
    Ok(proof::attempt(explanation, finding))
}

fn look_into(
    transport: &dyn Transport,
    options: &Options,
    session: &Session,
    question: &Question,
    progress: &dyn Fn(Progress),
    work: impl FnOnce(Investigation) -> Result<(), Failure>,
) -> Explanation {
    let started = Instant::now();
    let mut explanation = Explanation {
        schema: EXPLANATION_VERSION,
        tool_version: VERSION.to_owned(),
        engine: None,
        model: None,
        context: None,
        quantization: None,
        on_gpu_percent: None,
        settings: BTreeMap::new(),
        turn: answer_to_explain(session, question),
        turns: session.turns.len(),
        mistake: None,
        cause: None,
        trials: Vec::new(),
        ruled_out: Vec::new(),
        fix: None,
        corrected_template: None,
        also: Vec::new(),
        duration_ms: 0,
        error: None,
        quote: None,
    };
    let mut options = options.clone();
    // The prompt can only be looked at while the model is loaded, and it is needed anyway.
    options.deep = true;
    let result = investigate(transport, options, session, question, progress, &mut explanation, work);
    let turn = explanation.turn.and_then(|number| session.turns.get(number.checked_sub(1)?));
    explanation.settings = turn.map(sent_settings).unwrap_or_default();
    explanation.error = result.err().as_ref().map(RunError::from);
    explanation.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    explanation
}

/// Texts are left out, because they can contain words of the conversation.
fn sent_settings(turn: &Turn) -> BTreeMap<String, Value> {
    let extra = turn.chat().extra;
    let options = extra.get("options").and_then(Value::as_object).cloned().unwrap_or_default();
    extra.into_iter().chain(options).filter(|(_, value)| value.is_number() || value.is_boolean()).collect()
}

/// Describes what is visibly wrong with an answer, for a list of turns.
#[must_use]
pub fn visible_mistake(turn: &Turn) -> Option<String> {
    let (answer, chat) = (turn.answer.as_ref()?, turn.chat());
    let mistake = Mistake::in_answer(answer, &chat);
    mistake.is_certain().then(|| mistake.describe_in(answer, &chat))
}

/// The number of the answer that a question is about. Nothing if none has the mistake.
#[must_use]
pub fn answer_to_explain(session: &Session, question: &Question) -> Option<usize> {
    let named = question.turn.or_else(|| asked_about(session, question));
    named.or_else(|| visibly_wrong(session)).or_else(|| patience::given_up(session))
}

/// The answer with the mistake that the person named. An agent repeats wrong words that it has written once, so these are
/// looked for from the last question of the user on. Expected words are missing in most steps before the last one.
fn asked_about(session: &Session, question: &Question) -> Option<usize> {
    let offers_tools = |turn: &Turn| !turn.chat().tools.is_empty();
    // Apps ask for a title of the conversation, without tools. Nobody means that answer without its number.
    let uses_tools = session.turns.iter().any(offers_tools);
    let is_meant = |turn: &Turn| !uses_tools || offers_tools(turn);
    let is_about_wrong = question.wrong.is_some();
    // Whole words come first, wherever they are: "write" is also in "rewrite".
    let mistakes = match (&question.wrong, &question.expected) {
        (Some(words), _) => vec![Mistake::Contains(words.clone()), Mistake::ContainsInside(words.clone())],
        (None, Some(words)) => vec![Mistake::Lacks(words.clone())],
        (None, None) => Vec::new(),
    };
    mistakes.into_iter().find_map(|mistake| {
        let has_it = |turn: &Turn| {
            let answer = turn.answer.as_ref();
            is_meant(turn) && answer.is_some_and(|answer| mistake.is_in(answer, &turn.chat()))
        };
        let last = session.turns.iter().rposition(has_it)?;
        let asked = asked_in(session.turns.get(last)?);
        let first =
            session.turns.iter().position(|turn| is_about_wrong && has_it(turn) && asked_in(turn) == asked);
        Some(first.unwrap_or(last) + 1)
    })
}

/// The answer to explain if nobody says which one: where the last question of the user went wrong first. What an agent
/// does after that is often only a consequence.
#[must_use]
pub fn visibly_wrong(session: &Session) -> Option<usize> {
    let is_wrong = |turn: &&Turn| visible_mistake(turn).is_some();
    let last = session.turns.iter().rfind(is_wrong)?;
    let question = asked_in(last);
    session.turns.iter().position(|turn| is_wrong(&turn) && asked_in(turn) == question).map(|index| index + 1)
}

/// The last question of the user with its position.
fn asked_in(turn: &Turn) -> Option<(usize, Value)> {
    let chat = turn.chat();
    parts::question(&chat).and_then(|index| Some((index, chat.messages.get(index)?.clone())))
}

fn investigate(
    transport: &dyn Transport,
    mut options: Options,
    session: &Session,
    question: &Question,
    progress: &dyn Fn(Progress),
    result: &mut Explanation,
    work: impl FnOnce(Investigation) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let bad_session = |text: &str| Failure::new(ErrorCode::BadSession, text);
    let is_asked = question.wrong.is_some() || question.expected.is_some();
    // With words to look for, the last answer is meant, and a single request has only one.
    let last = session.turns.len();
    let chosen = result.turn.or((is_asked || last == 1).then_some(last));
    let turn = |number: usize| session.turns.get(number.wrapping_sub(1));
    let earlier = |number: usize| session.turns.get(..number.saturating_sub(1)).unwrap_or_default();
    let any =
        turn(chosen.unwrap_or(last)).ok_or_else(|| bad_session("the session does not have this answer"))?;
    let named = [
        question.wrong.as_deref().map(|words| Mistake::unwanted(words, any.answer.as_ref(), &any.chat())),
        question.expected.clone().map(Mistake::Lacks),
    ];
    if let Some(answer) = any.answer.as_ref().filter(|answer| answer.refusal.is_none())
        && let Some(mistake) = named.iter().flatten().find(|mistake| !mistake.is_in(answer, &any.chat()))
    {
        return Err(bad_session(match mistake {
            Mistake::Contains(_) | Mistake::ContainsInside(_) => {
                "the answer does not have the words that should be wrong in it"
            }
            _ => "the answer already has the words that you expected",
        }));
    }
    if let Some(words) = &question.expected {
        let offers = |turn: &Turn| mistake::is_tool(&turn.chat(), words);
        // The same conversation had it before, so the app dropped it, and that may be the cause. A request for a summary
        // also comes without tools, so then the person has to choose the answer.
        let is_dropped = (question.turn.is_some() || !any.chat().tools.is_empty())
            && dropped_tool(earlier(chosen.unwrap_or(last)), any, words).is_some();
        if !offers(any) && !is_dropped && session.turns.iter().any(offers) {
            return Err(bad_session(
                "the app did not offer the tool that you expected with this request, so the model could not call it. \
                 Apps also send requests of their own, such as for a title",
            ));
        }
    }
    // From here on, it is worth waiting for.
    progress(Progress::Step("looking at the server"));
    options.model = options.model.or_else(|| any.model().map(str::to_owned));
    let mut engine = detect_any(transport, &options)?;
    if engine.context().is_ok_and(|context| context.overflow == Overflow::DropsOldest)
        && let Some(dialect) = any.dialect()
    {
        // The model may still run with the context of another app, or of an earlier search. The request of this app
        // gets the context that it had.
        Lab::new(transport, any, dialect, 1, progress).prompt_tokens(&any.chat())?;
        engine = detect_any(transport, &options)?;
    }
    result.engine = Some(engine.info());
    result.model = engine.model();
    result.quantization = engine.quantization().map(str::to_owned);
    result.on_gpu_percent =
        engine.residency().ok().map(|place| place.on_gpu.saturating_mul(100) / place.total.max(1));
    result.context = engine.context().ok().map(|context| context.per_slot);
    let Some(number) = chosen else {
        progress(Progress::Step("comparing the requests with what the model receives"));
        let mut has_arrived = Vec::new();
        let numbers =
            (1..=last).rev().filter(|number| turn(*number).is_some_and(|turn| turn.dialect().is_some()));
        for number in numbers.take(LOOKED_AT) {
            let Some(turn) = turn(number) else { continue };
            let Some(sight) = Sight::of(engine.as_ref(), transport, turn, progress)? else { continue };
            let arrival = Losses::find(sight, &turn.chat())?;
            has_arrived.push(matches!(arrival, Arrival::All));
            if let Arrival::Lost(losses) = arrival {
                result.turn = Some(number);
                return Investigation::new(
                    engine.as_ref(),
                    transport,
                    (turn, earlier(number)),
                    question,
                    progress,
                    result,
                )?
                .explain_loss(&losses);
            }
        }
        if !has_arrived.is_empty() && has_arrived.iter().all(|arrived| *arrived) {
            result.ruled_out.push(
                investigation::everything_arrived(&any.chat(), engine.cannot_render(&any.chat()).is_none())
                    .to_owned(),
            );
        }
        result.also.extend(rounds::loop_note(&session.turns));
        return Ok(());
    };
    result.turn = Some(number);
    let turns = (any, earlier(number));
    result.also.extend(session.turns.get(..number).and_then(rounds::loop_note));
    work(Investigation::new(engine.as_ref(), transport, turns, question, progress, result)?)
}

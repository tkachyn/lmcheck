//! Finds out why a model gave a wrong answer, by trying it on the server it came from.
//!
//! The same request is sent again to see how often the mistake comes back. Then one thing is changed at a time: parts
//! that never reached the model are delivered in another way, and parts of the conversation are left out. A change that
//! makes the mistake go away more often than luck would is the cause.

mod lab;
mod losses;
mod mistake;
mod parts;
mod search;

use std::time::Instant;

use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::{Deserialize, Serialize};

use crate::VERSION;
use crate::engine::{Chat, Engine, Remedy, detect};
use crate::http::{Failure, HttpTransport, Transport};
use crate::options::Options;
use crate::report::{EngineInfo, ErrorCode, Fix, FixKind, RunError};
use crate::session::{ModelAnswer, Session, Turn};
use crate::text::clean;
use lab::Lab;
use losses::Losses;
use mistake::Mistake;
use parts::Unit;
use search::{is_fewer, minimise};

/// Version of the format of [`Explanation`].
pub const EXPLANATION_VERSION: u32 = 1;

/// Enough to find one message among a hundred.
const MAX_SEARCH: usize = 40;

/// Which answer to explain, and what is wrong with it.
#[derive(Debug, Clone, Default)]
pub struct Question {
    /// Counted from 1. Without it, the last answer that is visibly wrong is chosen, or else the last one.
    pub turn: Option<usize>,
    /// Words that should not be in the answer.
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
    /// The answer that is explained, counted from 1.
    pub turn: usize,
    /// How many answers the session has.
    pub turns: usize,
    /// What went wrong, or null if nothing was asked of the model.
    pub mistake: Option<MistakeInfo>,
    /// Why, or null if it was not found out.
    pub cause: Option<Cause>,
    /// What was tried. The first one is the request as the app sent it.
    pub trials: Vec<Trial>,
    pub fix: Option<Fix>,
    /// A chat template for the server that corrects the fault for every app, if there is one. It only takes effect when
    /// the server starts with it, so it was not tried.
    pub corrected_template: Option<String>,
    /// Other losses, which did not cause this mistake.
    pub also: Vec<String>,
    /// How long it took.
    pub duration_ms: u64,
    /// Why the work ended early, or null.
    pub error: Option<RunError>,
    /// The beginning of the part of the conversation that is the cause. For the person who asked, so it is not part of
    /// the JSON form.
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
}

/// Why the answer was wrong.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Cause {
    pub kind: CauseKind,
    /// Names the parts of the request, but never quotes them.
    pub summary: String,
}

/// Where the cause lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CauseKind {
    /// Parts of the request never reached the model.
    NeverArrived,
    /// The conversation is longer than the context, so the server left out parts of it.
    ContextFull,
    /// The server refused the request.
    Refused,
    /// Something that is part of the conversation leads the model to the mistake.
    Conversation,
    /// The app offers tools that lead the model to the mistake.
    Tools,
    /// Everything arrived, and the model makes the mistake whatever else the conversation contains.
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

/// Explains one answer of a session. `progress` is told what is being tried.
#[must_use]
pub fn explain(
    options: &Options,
    session: &Session,
    question: &Question,
    progress: &dyn Fn(&str),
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
    progress: &dyn Fn(&str),
) -> Explanation {
    let started = Instant::now();
    let index = question.turn.map_or_else(|| choose(session), |turn| turn.saturating_sub(1));
    let mut explanation = Explanation {
        schema: EXPLANATION_VERSION,
        tool_version: VERSION.to_owned(),
        engine: None,
        model: None,
        turn: index + 1,
        turns: session.turns.len(),
        mistake: None,
        cause: None,
        trials: Vec::new(),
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
    let result = match session.turns.get(index) {
        None => Err(Failure::new(ErrorCode::BadSession, "the session does not have this answer")),
        Some(turn) => {
            options.model = options.model.or_else(|| turn.model().map(str::to_owned));
            detect(transport, &options).and_then(|engine| {
                explanation.engine = Some(engine.info());
                explanation.model = engine.model();
                investigate(engine.as_ref(), transport, turn, question, progress, &mut explanation)
            })
        }
    };
    explanation.error = result.err().as_ref().map(RunError::from);
    explanation.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    explanation
}

/// The turn that a person most likely asks about.
fn choose(session: &Session) -> usize {
    let mistake = |turn: &Turn| turn.answer.as_ref().map(|answer| Mistake::in_answer(answer, &turn.chat()));
    let last = |wanted: &dyn Fn(&Turn) -> bool| session.turns.iter().rposition(wanted);
    // Agents also ask small questions of their own, such as for a title, and those have no tools.
    let has_tools = |turn: &Turn| !turn.chat().tools.is_empty();
    last(&|turn| mistake(turn).is_some_and(|mistake| mistake.is_certain()))
        .or_else(|| {
            last(&|turn| has_tools(turn) && mistake(turn) == Some(Mistake::NoTool) && !used_tools(turn))
        })
        .or_else(|| last(&has_tools))
        .unwrap_or(session.turns.len().saturating_sub(1))
}

/// Whether the model has already used a tool for the last question.
fn used_tools(turn: &Turn) -> bool {
    let chat = turn.chat();
    chat.messages.last().is_some_and(|message| crate::session::role(message) == "tool")
}

/// Describes what is visibly wrong with an answer, for a list of turns.
#[must_use]
pub fn visible_mistake(turn: &Turn) -> Option<String> {
    let mistake = Mistake::in_answer(turn.answer.as_ref()?, &turn.chat());
    mistake.is_certain().then(|| mistake.describe())
}

fn investigate(
    engine: &dyn Engine,
    transport: &dyn Transport,
    turn: &Turn,
    question: &Question,
    progress: &dyn Fn(&str),
    result: &mut Explanation,
) -> Result<(), Failure> {
    let dialect = turn.dialect().ok_or_else(|| {
        Failure::new(ErrorCode::BadSession, "only requests to a chat completions API can be explained")
    })?;
    let chat = turn.chat();
    let mut lab = Lab::new(transport, turn, dialect, question.runs.max(1), progress);
    let recorded = match &turn.answer {
        Some(answer) => answer.clone(),
        None => {
            progress("sending the request");
            lab.answer(&chat, 0)?
        }
    };
    lab.mistake = match (&question.wrong, &question.expected) {
        _ if recorded.refusal.is_some() => Mistake::Refused,
        (Some(words), _) => Mistake::Contains(words.clone()),
        (None, Some(words)) => Mistake::Lacks(words.clone()),
        (None, None) => Mistake::in_answer(&recorded, &chat),
    };
    if lab.mistake == Mistake::Text {
        return Err(Failure::new(
            ErrorCode::BadSession,
            "the request has no tools, so say what is wrong with --wrong or --expected and some words",
        ));
    }
    result.mistake = Some(MistakeInfo { id: lab.mistake.id().to_owned(), summary: lab.mistake.describe() });

    if lab.mistake == Mistake::Refused {
        return explain_refusal(engine, &chat, &recorded, result);
    }
    progress("comparing the request with what the model receives");
    let losses = match engine.cannot_render(&chat) {
        Some(_) => None,
        None => Losses::find(engine, &chat)?,
    };
    if !repeat(&mut lab, &chat, result)? {
        return Ok(());
    }
    if let Some(losses) = &losses
        && deliver(engine, &lab, &chat, losses, result)?
    {
        return Ok(());
    }
    search_conversation(&lab, &chat, losses.is_some(), result)
}

/// Sends the request as it was. Returns whether the mistake comes up often enough to look for its cause.
fn repeat(lab: &mut Lab, chat: &Chat, result: &mut Explanation) -> Result<bool, Failure> {
    let runs = lab.runs;
    let mut mistakes = 0;
    let mut done = 0;
    // A mistake that is not made every time needs more answers before a difference means something.
    while done == 0 || (done == runs && mistakes > 0 && !is_fewer((mistakes, runs), (0, runs))) {
        for seed in done + 1..=done + runs {
            (lab.progress)(&format!("the request as your app sent it: answer {seed} of {}", done + runs));
            let answer = lab.answer(chat, seed)?;
            if lab.mistake.is_in(&answer, chat) {
                mistakes += 1;
                lab.seeds.push(seed);
            }
        }
        done += runs;
    }
    lab.as_sent = (mistakes, done);
    lab.runs = done;
    result.trials.push(Trial { change: "As your app sent it".to_owned(), answers: done, mistakes });
    if is_fewer(lab.as_sent, (0, done)) {
        return Ok(true);
    }
    let summary = if mistakes == 0 {
        "The same request did not lead to the mistake again. The model picks its words by chance, and this was bad luck."
    } else {
        "The same request leads to the mistake only sometimes. The model picks its words by chance, and is unsure here."
    };
    result.cause = Some(Cause { kind: CauseKind::Chance, summary: summary.to_owned() });
    result.fix = Some(Fix {
        kind: FixKind::Request,
        summary: "A lower temperature makes the model choose the likeliest answer more often.".to_owned(),
        command: Some("\"temperature\": 0.2".to_owned()),
        needs_restart: false,
        tried: false,
    });
    Ok(false)
}

/// Gives the model what it never got. Returns whether that was the cause.
fn deliver(
    engine: &dyn Engine,
    lab: &Lab,
    chat: &Chat,
    losses: &Losses,
    result: &mut Explanation,
) -> Result<bool, Failure> {
    (lab.progress)("looking for a way to deliver what is missing");
    let Some(delivery) = losses.delivery(engine, chat)? else {
        result.also.push(losses.describe());
        return Ok(false);
    };
    let (mistakes, answers) = lab.count(&delivery.chat, &delivery.change)?;
    result.trials.push(Trial { change: delivery.change.clone(), answers, mistakes });
    if !is_fewer(lab.as_sent, (mistakes, answers)) {
        result.also.push(format!("{} It is not the cause of this mistake.", losses.describe()));
        return Ok(false);
    }
    result.cause = Some(Cause { kind: delivery.kind, summary: losses.describe() });
    result.fix = Some(delivery.fix);
    result.corrected_template = delivery.template;
    Ok(true)
}

/// Leaves out parts of the conversation until only those are left out that make the difference.
fn search_conversation(
    lab: &Lab,
    chat: &Chat,
    is_complete: bool,
    result: &mut Explanation,
) -> Result<(), Failure> {
    let texts = parts::texts(chat);
    let mut tests = 0;
    let mut gone = |units: &[Unit]| {
        tests += 1;
        (lab.progress)(&format!("leaving out parts of the conversation: attempt {tests}"));
        lab.seems_gone(&parts::without(chat, units))
    };
    let mut found = Vec::new();
    if !texts.is_empty() && gone(&texts)? {
        found = minimise(texts, MAX_SEARCH, &mut gone)?;
    } else {
        // Without all other tools the model may have none that it needs, so only some are left out at once.
        let tools = parts::spare_tools(chat, &lab.mistake);
        for size in [tools.len().div_ceil(2), tools.len().div_ceil(4)] {
            for some in tools.chunks(size.max(1)) {
                if found.is_empty() && gone(some)? {
                    found = minimise(some.to_vec(), MAX_SEARCH, &mut gone)?;
                }
            }
        }
    }
    if let [Unit::Message(index)] = found.as_slice() {
        let lines = parts::lines(chat, *index);
        if !lines.is_empty() && gone(&lines)? {
            found = minimise(lines, MAX_SEARCH, &mut gone)?;
        }
    }
    if !found.is_empty() {
        let names = parts::names(chat, &found);
        let change = format!("Without {names}");
        let (mistakes, answers) = lab.count(&parts::without(chat, &found), &change)?;
        result.trials.push(Trial { change, answers, mistakes });
        if is_fewer(lab.as_sent, (mistakes, answers)) {
            describe_culprit(chat, &found, &names, result);
            return Ok(());
        }
        return Ok(());
    }
    let arrived = if is_complete { "Everything your app sent reached the model. " } else { "" };
    result.cause = Some(Cause {
        kind: CauseKind::Model,
        summary: format!(
            "{arrived}The model makes this mistake even if the rest of the conversation is left out, so it comes from \
             the model itself or from the wording of the last question."
        ),
    });
    result.fix = Some(Fix {
        kind: FixKind::Model,
        summary: "Say in the last message exactly what to do, or choose a stronger model.".to_owned(),
        command: None,
        needs_restart: false,
        tried: false,
    });
    Ok(())
}

fn describe_culprit(chat: &Chat, found: &[Unit], names: &str, result: &mut Explanation) {
    let is_tool = matches!(found.first(), Some(Unit::Tool(_)));
    let (kind, advice) = if is_tool {
        (CauseKind::Tools, "Switch these tools off in the app if you do not need them")
    } else {
        (CauseKind::Conversation, "Change this text, or start a new conversation without it")
    };
    let summary = format!("Everything your app sent reached the model. It is led to the mistake by {names}.");
    result.cause = Some(Cause { kind, summary });
    result.quote = parts::quote(chat, found);
    result.fix = Some(Fix {
        kind: FixKind::Request,
        summary: format!("{advice}."),
        command: None,
        needs_restart: false,
        tried: true,
    });
}

/// Finds the part of a request that the server does not accept. This needs no answers of the model.
fn explain_refusal(
    engine: &dyn Engine,
    chat: &Chat,
    recorded: &ModelAnswer,
    result: &mut Explanation,
) -> Result<(), Failure> {
    let words = recorded.refusal.as_deref().unwrap_or_default();
    let last = words.trim_end().lines().next_back().unwrap_or(words);
    let said = format!("The server says: {}", clean(last, 200));
    let refused = |summary: String| Some(Cause { kind: CauseKind::Refused, summary });
    if engine.cannot_render(chat).is_some() || engine.render(chat)?.is_ok() {
        // The prompt can be built, so it is about its length or about something that happens later.
        let numbers: Vec<u64> = last
            .split(|letter: char| !letter.is_ascii_digit())
            .filter_map(|word| word.parse().ok())
            .collect();
        if let (true, Some(needed), Ok(context)) =
            (words.contains("context"), numbers.first(), engine.context())
            && *needed > context.per_slot
        {
            result.cause = Some(Cause {
                kind: CauseKind::ContextFull,
                summary: format!(
                    "The conversation has {needed} tokens, but each conversation gets only {}.",
                    context.per_slot
                ),
            });
            // Room for the answer and the next few turns.
            let needed = (needed + needed / 4).next_multiple_of(1024);
            result.fix = Some(engine.fix(&Remedy::RaiseContext { needed, context }));
            return Ok(());
        }
        result.cause = refused(said);
        result.fix = Some(engine.fix(&Remedy::ReadServerError));
        return Ok(());
    }
    let accepts = |units: &[Unit]| Ok(engine.render(&parts::without(chat, units))?.is_ok());
    let all: Vec<_> = (0..chat.tools.len()).map(Unit::Tool).collect();
    if !all.is_empty() && accepts(&all)? {
        let found = minimise(all, MAX_SEARCH * 4, accepts)?;
        let names = parts::names(chat, &found);
        result.cause = refused(format!("The server accepts the request without {names}. {said}"));
        result.fix = Some(engine.fix(&Remedy::CorrectToolDefinitions));
        return Ok(());
    }
    result.cause = refused(said);
    result.fix = Some(engine.fix(&Remedy::CorrectTemplate));
    Ok(())
}

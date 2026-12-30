//! Sends variations of a request and counts how often the mistake comes back.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::Progress;
use super::mistake::Mistake;
use super::parts::{with_more_to_say, with_variation};
use super::search::is_fewer;
use crate::engine::{Chat, OwnSetting, Writing, native_message};
use crate::http::{Failure, Request, Transport};
use crate::report::ErrorCode;
use crate::session::{Dialect, ModelAnswer, Turn, reply_of};

/// Below this, the answers hardly differ, and the same answer every time says nothing about chance.
const LEAST_TEMPERATURE: f64 = 0.4;
/// Settings that can make every answer the same, and the least value that does not.
const STEADY: [(&str, f64); 3] = [("temperature", LEAST_TEMPERATURE), ("top_k", 2.0), ("top_p", 0.3)];
/// The most that an attempt may write if nothing is known about the answer.
pub(super) const MOST_TOKENS: u64 = 8192;
/// Seeds from here on are used only to count.
const FRESH_SEEDS: u32 = 1000;

pub(crate) struct Lab<'a> {
    pub transport: &'a dyn Transport,
    path: String,
    dialect: Dialect,
    /// Tokens for one answer if the app sets no limit. Some models never stop when they are led astray.
    enough: u64,
    pub model: Option<String>,
    pub mistake: Mistake,
    /// The answer that is explained.
    pub recorded: Option<ModelAnswer>,
    /// How many answers the first look at a variation takes.
    pub runs: u32,
    /// Mistakes and answers that the variations are compared with.
    pub before: (u32, u32),
    /// Whether every attempt has other harmless words at its end. A model that is undecided gives another answer with every
    /// other word, and with some settings the same request always gets the same answer. Those settings stay, because the
    /// model can do well with others.
    pub varies: bool,
    /// Settings of the server that have this effect, for requests without their own.
    pub server: Vec<OwnSetting>,
    /// Whether every attempt gets another number after the last message. For servers that give the same answer to the
    /// same request whatever the settings are.
    pub is_numbered: bool,
    /// Whether the answers come in pieces, as the app asked for them.
    pub streams: bool,
    /// Whether the attempts have only the limits of the app, so that the ones of the server come to light.
    pub is_unlimited: bool,
    /// How many answers were only a control.
    pub checks: u32,
    /// Seeds that gave the mistake with the request as it was.
    pub seeds: Vec<u32>,
    /// The names that the server gave to its answers.
    pub ids: RefCell<Vec<Option<String>>>,
    /// The answers since this was emptied.
    pub said: RefCell<Vec<String>>,
    /// Whether an answer without the wrong words is good even if it is of another kind, such as a call in place of a text.
    pub takes_any_form: bool,
    /// How many attempts were cut off by the limit of the attempts.
    pub cut_off: Cell<u32>,
    /// How many requests the server refused, although it answers the one of the app.
    pub refusals: Cell<u32>,
    /// How many answers the server could not read, so that it sent an error in their place.
    pub unreadable: Cell<u32>,
    /// The answer to a request that the server refuses now, although it once answered it.
    pub refused: RefCell<Option<ModelAnswer>>,
    /// The last request that was counted and had the mistake less often.
    pub helped: RefCell<Option<Chat>>,
    /// Changes that did not help a single time.
    pub useless: RefCell<BTreeSet<String>>,
    /// The same from the search in a short copy, which nobody has to try again in the whole conversation.
    pub known: BTreeSet<String>,
    pub progress: &'a dyn Fn(Progress),
}

/// The name of a change without the number of its parts, which is another one in a short copy.
fn without_counts(change: &str) -> String {
    const COUNTED: &str = "Without the types and limits of";
    if change.starts_with(COUNTED) { COUNTED.to_owned() } else { change.to_owned() }
}

impl<'a> Lab<'a> {
    pub fn new(
        transport: &'a dyn Transport,
        turn: &Turn,
        dialect: Dialect,
        runs: u32,
        progress: &'a dyn Fn(Progress),
    ) -> Self {
        Self {
            transport,
            path: turn.path.clone(),
            dialect,
            enough: turn.answer.as_ref().map_or(MOST_TOKENS, enough_for),
            model: turn.model().map(str::to_owned),
            mistake: Mistake::Text,
            recorded: None,
            runs,
            before: (0, 0),
            varies: false,
            server: Vec::new(),
            is_numbered: false,
            streams: is_streamed(turn, dialect),
            is_unlimited: false,
            checks: 0,
            seeds: Vec::new(),
            ids: RefCell::default(),
            said: RefCell::default(),
            takes_any_form: false,
            cut_off: Cell::default(),
            refusals: Cell::default(),
            unreadable: Cell::default(),
            refused: RefCell::default(),
            helped: RefCell::default(),
            useless: RefCell::default(),
            known: BTreeSet::new(),
            progress,
        }
    }

    /// Lets the model answer once.
    pub fn answer(&self, chat: &Chat, seed: u32) -> Result<ModelAnswer, Failure> {
        self.answer_as_it_is(&self.attempt(chat, seed), seed, self.streams)
    }

    fn answer_as_it_is(&self, chat: &Chat, seed: u32, streams: bool) -> Result<ModelAnswer, Failure> {
        let request = Request { uses_model: true, ..self.request(chat, seed, streams) };
        let reply = self.transport.send(&request)?;
        let id = id_of(&reply.body);
        self.ids.borrow_mut().push(id);
        let mut answer = match reply.status {
            401 | 403 => Err(Failure::new(ErrorCode::Unauthorized, "the server needs a valid API key")),
            503 => Err(Failure::new(ErrorCode::NotReady, "the server is busy or still loading the model")),
            status => reply_of(status, &reply.body).ok_or_else(|| {
                Failure::bad_reply(if status < 400 {
                    "the server sent an answer in an unknown form".to_owned()
                } else {
                    format!("the server refused the request with status {status} and gave no reason")
                })
            }),
        }?;
        // The server took the request, but not what the model made of it. That is an answer without any good words.
        if self.recorded.is_some() && self.mistake != Mistake::Refused && could_not_read(&answer) {
            self.unreadable.update(|count| count + 1);
            answer =
                ModelAnswer { status: 200, prompt_tokens: answer.prompt_tokens, ..ModelAnswer::default() };
        }
        self.said.borrow_mut().push(format!("{} {:?}", answer.text, answer.calls));
        Ok(answer)
    }

    /// The name of the answers since this was last emptied, if they all had the same.
    pub fn only_id(&self) -> Option<String> {
        let ids = self.ids.borrow();
        let first = ids.first()?.clone()?;
        (ids.len() > 1 && ids.iter().all(|id| id.as_ref() == Some(&first))).then_some(first)
    }

    /// Whether the server gave the same answer every time.
    pub fn has_said_the_same(&self) -> bool {
        let said = self.said.borrow();
        said.len() > 1 && said.windows(2).all(|pair| matches!(pair, [one, other] if one == other))
    }

    /// How long the prompt for a request is, if the server says so.
    pub fn prompt_tokens(&self, chat: &Chat) -> Result<Option<u64>, Failure> {
        Ok(self.shortest_answer(chat)?.prompt_tokens)
    }

    /// The first token of an answer, for what the server says about the prompt.
    pub fn shortest_answer(&self, chat: &Chat) -> Result<ModelAnswer, Failure> {
        let mut chat = chat.clone();
        chat.extra.remove("max_completion_tokens");
        self.limit(&mut chat, 1);
        // In pieces, servers often leave out how long the prompt was.
        self.answer_as_it_is(&chat, 1, false)
    }

    /// The request of an attempt, with whatever makes it different from the others.
    pub fn attempt(&self, chat: &Chat, seed: u32) -> Chat {
        if self.is_numbered {
            Self::numbered(chat, seed)
        } else if self.varies {
            with_variation(chat, seed)
        } else {
            chat.clone()
        }
    }

    /// One more answer to a request that is sent as it is, and what the server tells about it by the way. Nothing if it
    /// refuses the request.
    pub fn told(&self, chat: &Chat, seed: u32) -> Result<Option<Told>, Failure> {
        let mut chat = chat.clone();
        if !self.is_native() {
            chat.extra.insert("logprobs".into(), json!(true));
        }
        let request = Request { uses_model: true, ..self.request(&chat, seed, false) };
        let reply = self.transport.send(&request)?;
        let answer = reply_of(reply.status, &reply.body).filter(|answer| answer.refusal.is_none());
        let details = serde_json::from_slice::<Value>(&reply.body).ok();
        let Some((answer, details)) = answer.zip(details) else { return Ok(None) };
        let known = details
            .pointer("/timings/cache_n")
            .or_else(|| details.pointer("/usage/prompt_tokens_details/cached_tokens"))
            .and_then(Value::as_u64);
        Ok(Some(Told { written: written(&details), known: known.zip(answer.prompt_tokens), answer }))
    }

    /// Allows this many tokens for the answer.
    pub fn limit(&self, chat: &mut Chat, tokens: u32) {
        if self.dialect == Dialect::OpenAi {
            chat.extra.insert("max_tokens".into(), json!(tokens));
            return;
        }
        // The other settings stay, because the length of the context is one of them.
        let options = chat.extra.entry("options").or_insert_with(|| json!({}));
        if let Some(options) = options.as_object_mut() {
            options.insert("num_predict".into(), json!(tokens));
        }
    }

    /// Whether the app itself uses Ollama's own API.
    pub fn is_native(&self) -> bool {
        self.dialect == Dialect::Ollama
    }

    /// Whether an answer was cut off by the limit of the attempts and not by one that the app sets.
    pub fn was_too_short(&self, chat: &Chat, answer: &ModelAnswer) -> bool {
        answer.is_cut_off && self.limit_of_app(chat).is_none_or(|limit| limit > self.enough)
    }

    /// Gives the attempts more room for their answers, or takes it away again.
    pub fn allow(&mut self, tokens: u64) -> u64 {
        std::mem::replace(&mut self.enough, tokens)
    }

    /// Allows answers that are much longer than this one.
    pub fn expect(&mut self, answer: &ModelAnswer) {
        self.enough = enough_for(answer);
    }

    /// The request with a number that no other attempt has.
    pub fn numbered(chat: &Chat, seed: u32) -> Chat {
        with_more_to_say(chat, &format!(" ({})", u64::from(std::process::id()) * 10_000 + u64::from(seed)))
    }

    /// Whether the server gives the same answers whatever the seed is, even if it is asked for something random.
    pub fn is_deterministic(&self, chat: &Chat) -> Result<bool, Failure> {
        const TOKENS: u32 = 24;
        let question = "Write a random number with 12 digits, and nothing else.";
        let messages = vec![json!({"role": "user", "content": question})];
        let mut chat = Chat { messages, tools: Vec::new(), ..chat.clone() };
        self.limit(&mut chat, TOKENS);
        let first = self.answer(&chat, 1)?;
        for seed in 2..=3 {
            if self.answer(&chat, seed)?.text != first.text {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn request(&self, chat: &Chat, seed: u32, streams: bool) -> Request {
        // Only Ollama's own API accepts another context and all other settings.
        let is_native = self.dialect == Dialect::Ollama || chat.context.is_some() || !chat.own.is_empty();
        let mut body = chat.extra.clone();
        let mut options = Map::new();
        let mut path = self.path.clone();
        if is_native {
            if self.dialect == Dialect::OpenAi {
                body = native_settings(&chat.extra);
                "/api/chat".clone_into(&mut path);
            }
            if let Some(Value::Object(known)) = body.remove("options") {
                options = known;
            }
            options.extend(chat.own.clone());
            if let Some(context) = chat.context {
                options.insert("num_ctx".into(), json!(context));
            }
        }
        let place = if is_native { &mut options } else { &mut body };
        place.insert("seed".into(), json!(seed));
        if !self.is_unlimited {
            shorten(place, if is_native { "num_predict" } else { "max_tokens" }, self.enough);
        }
        if is_native {
            body.insert("options".into(), Value::Object(options));
        }
        let messages = chat.messages.iter();
        let messages: Vec<_> =
            if is_native { messages.map(native_message).collect() } else { messages.cloned().collect() };
        body.insert("messages".into(), Value::Array(messages));
        if !chat.tools.is_empty() {
            body.insert("tools".into(), Value::Array(chat.tools.clone()));
        }
        body.insert("stream".into(), json!(streams));
        if !streams {
            // Servers refuse it without a stream.
            body.shift_remove("stream_options");
        }
        Request::post(path, Value::Object(body))
    }

    /// Whether the settings of the app or of the server lead to answers that are always the same.
    pub fn is_steady(&self, chat: &Chat) -> bool {
        STEADY
            .iter()
            .any(|(name, least)| self.setting(chat, name).is_some_and(|value| is_low(name, *least, value)))
    }

    /// What the app sends, or else what the server uses.
    fn setting(&self, chat: &Chat, name: &str) -> Option<f64> {
        let own = || self.server.iter().find(|setting| setting.name == name)?.value.as_f64();
        setting(chat, name).or_else(own)
    }

    /// Whether the server now refuses a request that it once answered. That says nothing about the model.
    pub fn check_accepted(&self, answer: &ModelAnswer) -> Result<(), Failure> {
        if answer.refusal.is_none() || self.mistake == Mistake::Refused {
            return Ok(());
        }
        _ = self.refused.replace(Some(answer.clone()));
        Err(match answer.status {
            404 => Failure::new(
                ErrorCode::ModelNotAvailable,
                "the server does not have the model of the session",
            ),
            429 => Failure::new(ErrorCode::NotReady, "the server does not take so many requests"),
            status => Failure::bad_reply(format!(
                "the server refuses the request now with status {status}, but it answered when the session was recorded"
            )),
        })
    }

    /// Whether one more answer is wrong, with the same mistake or another one.
    pub fn fails(&self, chat: &Chat, seed: u32) -> Result<bool, Failure> {
        self.judged_answer(chat, seed).map(|(_, is_wrong)| is_wrong)
    }

    /// One more answer, and whether it is wrong.
    pub fn judged_answer(&self, chat: &Chat, seed: u32) -> Result<(ModelAnswer, bool), Failure> {
        let answer = self.accepted_answer(chat, seed)?;
        let is_wrong = !self.mistake.is_corrected_by(&answer, chat) || !self.keeps_form(&answer);
        Ok((answer, is_wrong))
    }

    fn keeps_form(&self, answer: &ModelAnswer) -> bool {
        self.takes_any_form
            || self.recorded.as_ref().is_none_or(|recorded| self.mistake.keeps_form(answer, recorded))
    }

    fn accepted_answer(&self, chat: &Chat, seed: u32) -> Result<ModelAnswer, Failure> {
        let answer = self.answer(chat, seed)?;
        if answer.status == 429 {
            self.check_accepted(&answer)?;
        }
        if self.was_too_short(chat, &answer) {
            self.cut_off.update(|count| count + 1);
        }
        if answer.refusal.is_some() {
            self.refusals.update(|count| count + 1);
        }
        Ok(answer)
    }

    /// The most tokens that the app allows for an answer.
    fn limit_of_app(&self, chat: &Chat) -> Option<u64> {
        let limits = ["max_tokens", "max_completion_tokens", "num_predict"];
        let limits = limits.iter().filter_map(|name| self.setting(chat, name)).filter(|limit| *limit >= 1.0);
        limits.map(|limit| limit as u64).min()
    }

    /// How the model picks its words in the attempts, for an answer that the server does not read. If the attempts do not
    /// differ, the answers have to.
    pub fn writing(&self, chat: &Chat, seed: u32, differs: bool) -> Writing {
        let usual = self.setting(chat, "temperature").unwrap_or(0.8);
        let temperature = match (self.is_steady(chat), differs) {
            (false, _) => usual,
            (true, true) if usual < LEAST_TEMPERATURE => usual,
            (true, true) => 0.0,
            (true, false) => usual.max(LEAST_TEMPERATURE),
        };
        // The search for settings has already shown that a limit of the app is not to blame.
        let max_tokens = self.limit_of_app(chat).map_or(self.enough, |limit| limit.min(self.enough));
        Writing { seed, temperature, max_tokens, is_neutral: false }
    }

    /// Counts the wrong answers with a variation. Stops as soon as it cannot be better than the request as it was, and
    /// takes twice as many answers if the mistake has only become rarer.
    pub fn count(&self, chat: &Chat, what: &str) -> Result<(u32, u32), Failure> {
        let counts = self.count_with(what, |seed| self.fails(chat, seed))?;
        self.remember(chat, counts);
        Ok(counts)
    }

    fn remember(&self, chat: &Chat, counts: (u32, u32)) {
        if is_fewer(self.before, counts) {
            _ = self.helped.replace(Some(chat.clone()));
        }
    }

    /// The same for a variation that leaves nothing out and only makes sure that everything arrives.
    pub fn count_delivered(&self, chat: &Chat, what: &str) -> Result<(u32, u32), Failure> {
        let counts = self.count_with(what, |seed| {
            let answer = self.accepted_answer(chat, seed)?;
            // Now the model gets what the app sent, so an answer in another form is what the app would get.
            Ok(!self.mistake.is_corrected_by_delivery(&answer, chat, self.recorded.as_ref()))
        })?;
        self.remember(chat, counts);
        Ok(counts)
    }

    /// How many answers the last look at a variation takes. A mistake that is not made every time needs more of them.
    pub fn most(&self) -> u32 {
        self.runs * if self.before.1 > self.runs { 4 } else { 2 }
    }

    /// The same for another way to get an answer. `fails` tells whether it has the mistake.
    ///
    /// The result is looked at only two or three times, each with twice as many answers as before. After every answer,
    /// luck would have more chances. Like this, a change without any effect passes in less than 1 % of all cases.
    ///
    /// A search tries many changes, though. If one of them only makes the mistake rarer, it has to do so once more with as
    /// many new answers. An undecided model would otherwise name a part that did nothing.
    pub fn count_with(
        &self,
        what: &str,
        fails: impl Fn(u32) -> Result<bool, Failure>,
    ) -> Result<(u32, u32), Failure> {
        let most = self.most();
        let mut look = self.runs;
        let mut mistakes = 0;
        (self.progress)(Progress::Trying(what));
        for run in 1..=most {
            // The seeds that a search has used say nothing new.
            let is_wrong = fails(FRESH_SEEDS + run)?;
            (self.progress)(Progress::Answer { is_wrong });
            mistakes += u32::from(is_wrong);
            if run == look && is_fewer(self.before, (mistakes, run)) {
                return if mistakes < 2 { Ok((mistakes, run)) } else { self.confirm((mistakes, run), fails) };
            }
            if mistakes * 2 > self.before.1 || !is_fewer(self.before, (mistakes, most)) {
                return Ok((mistakes, run));
            }
            if run == look {
                look *= 2;
            }
        }
        Ok((mistakes, most))
    }

    /// Adds as many new answers to these counts.
    fn confirm(
        &self,
        (mut mistakes, answers): (u32, u32),
        fails: impl Fn(u32) -> Result<bool, Failure>,
    ) -> Result<(u32, u32), Failure> {
        for run in answers + 1..=2 * answers {
            let is_wrong = fails(FRESH_SEEDS + run)?;
            (self.progress)(Progress::Answer { is_wrong });
            mistakes += u32::from(is_wrong);
        }
        Ok((mistakes, 2 * answers))
    }

    /// How many good answers in a row are more than luck. If the mistake is not made every time, two are not enough.
    pub fn doubts(&self) -> usize {
        let (mistakes, answers) = self.before;
        let luck = f64::from(answers - mistakes.min(answers)) / f64::from(answers.max(1));
        (2..5).find(|count| luck.powi(*count) < 0.03).map_or(5, |count| usize::try_from(count).unwrap_or(5))
    }

    /// Lets a search go on with answers that it has not used, as far as there are any.
    pub fn take_other_seeds(&mut self) {
        let used = self.doubts().min(self.seeds.len());
        self.seeds.rotate_left(used);
    }

    /// How many more answers of one kind than of the other say which one is usual. A model that makes the mistake every time
    /// says more with each answer.
    pub fn lead(&self) -> u32 {
        if self.before.0 == self.before.1 { 2 } else { 3 }
    }

    /// Whether good answers are usual with a change. For a search in which a wrong step in either direction leads astray, so
    /// it takes answers until one kind leads clearly.
    pub fn is_usually_good(&self, chat: &Chat, what: &str, first_seed: u32) -> Result<bool, Failure> {
        const MOST: u32 = 9;
        let lead = self.lead();
        (self.progress)(Progress::Trying(what));
        let (mut good, mut wrong) = (0_u32, 0_u32);
        for seed in first_seed..first_seed + MOST {
            let is_wrong = self.fails(chat, seed)?;
            (self.progress)(Progress::Answer { is_wrong });
            if is_wrong {
                wrong += 1;
            } else {
                good += 1;
            }
            if good.abs_diff(wrong) >= lead {
                break;
            }
        }
        Ok(good > wrong)
    }

    pub fn is_known_useless(&self, what: &str) -> bool {
        self.known.contains(&without_counts(what))
    }

    /// Whether the mistake seems to be gone, from as few answers as possible. For the many small steps of a search.
    pub fn seems_gone(&self, chat: &Chat, what: &str) -> Result<bool, Failure> {
        self.is_mostly_good(0, what, &|seed| self.fails(chat, seed))
    }

    /// The same for a change that is tried only once. Even with the right change, an answer can go wrong for another
    /// reason, so one of them may.
    pub fn may_help(&self, chat: &Chat, what: &str) -> Result<bool, Failure> {
        self.may_help_with(what, &|seed| self.fails(chat, seed))
    }

    /// The same for another way to get an answer.
    pub fn may_help_with(
        &self,
        what: &str,
        fails: &dyn Fn(u32) -> Result<bool, Failure>,
    ) -> Result<bool, Failure> {
        self.is_mostly_good(1, what, fails)
    }

    fn is_mostly_good(
        &self,
        mut chances: usize,
        what: &str,
        fails: &dyn Fn(u32) -> Result<bool, Failure>,
    ) -> Result<bool, Failure> {
        if self.is_known_useless(what) {
            return Ok(false);
        }
        (self.progress)(Progress::Trying(what));
        let mut good = 0;
        for seed in &self.seeds {
            if good >= self.doubts() {
                break;
            }
            let is_wrong = fails(*seed)?;
            (self.progress)(Progress::Answer { is_wrong });
            match (is_wrong, chances) {
                (false, _) => good += 1,
                (true, 0) => {
                    if good == 0 {
                        self.useless.borrow_mut().insert(without_counts(what));
                    }
                    return Ok(false);
                }
                (true, _) => chances -= 1,
            }
        }
        Ok(good > 0)
    }
}

/// An answer, and what the server tells about its work.
pub(crate) struct Told {
    pub answer: ModelAnswer,
    /// The tokens of the model, before anything was read into them.
    pub written: Option<String>,
    /// How many tokens of the prompt the server knew already, and how many it has.
    pub known: Option<(u64, u64)>,
}

fn written(details: &Value) -> Option<String> {
    let tokens = details.pointer("/choices/0/logprobs/content")?.as_array()?;
    let mut written = Vec::new();
    for token in tokens {
        // One letter can be spread over several tokens.
        if let Some(bytes) = token.get("bytes").and_then(Value::as_array) {
            let bytes = bytes.iter().filter_map(Value::as_u64);
            written.extend(bytes.filter_map(|byte| u8::try_from(byte).ok()));
        } else {
            written.extend_from_slice(token.get("token")?.as_str()?.as_bytes());
        }
    }
    (!written.is_empty()).then(|| String::from_utf8_lossy(&written).into_owned())
}

/// Ollama's own API does it unless the app says no.
fn is_streamed(turn: &Turn, dialect: Dialect) -> bool {
    turn.request.get("stream").and_then(Value::as_bool).unwrap_or(dialect == Dialect::Ollama)
}

/// The name that the server gave to an answer. In pieces, the first one has it as well.
fn id_of(body: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(body).ok()?;
    let parse = |text: &str| serde_json::from_str::<Value>(text).ok();
    let answer = parse(text).or_else(|| text.lines().find_map(|line| parse(line.strip_prefix("data:")?)))?;
    Some(answer.get("id")?.as_str()?.to_owned())
}

fn is_low(name: &str, least: f64, value: f64) -> bool {
    // Zero switches the filters off, but not the temperature.
    value < least && (name == "temperature" || value > 0.0)
}

fn setting(chat: &Chat, name: &str) -> Option<f64> {
    chat.extra.get(name).or_else(|| chat.extra.get("options")?.get(name)).and_then(Value::as_f64)
}

/// Whether the server reports that it cannot read what the model wrote, like llama-server if the words do not match the form
/// that it expects of a tool call.
pub(super) fn could_not_read(answer: &ModelAnswer) -> bool {
    const SIGNS: [&str; 3] =
        ["model produced output that does not match", "failed to parse input", "error parsing tool call"];
    let reason = answer.refusal.as_ref().filter(|_| answer.status >= 500).map(|reason| reason.to_lowercase());
    reason.is_some_and(|reason| SIGNS.iter().any(|sign| reason.contains(sign)))
}

/// Allows no more than `enough` tokens. Apps often allow more than anyone waits for, and a single answer that never
/// ends would take longer than the rest of the search.
fn shorten(settings: &mut Map<String, Value>, name: &str, enough: u64) {
    let mut has_limit = false;
    for name in ["max_tokens", "max_completion_tokens", "num_predict"] {
        // Ollama takes negative numbers as no limit.
        if let Some(limit) = settings.get_mut(name).filter(|limit| limit.as_u64().is_some()) {
            has_limit = true;
            if limit.as_u64() > Some(enough) {
                *limit = json!(enough);
            }
        }
    }
    if !has_limit {
        settings.insert(name.to_owned(), json!(enough));
    }
}

/// Room for answers that are twice as long as the recorded one, or much longer if that one was cut off.
fn enough_for(answer: &ModelAnswer) -> u64 {
    let calls = answer.calls.iter().map(|call| call.arguments.len()).sum::<usize>();
    let letters = answer.text.len() + answer.reasoning.len() + calls;
    // A token has about four letters if the server does not say how many it wrote.
    let written = answer.pace.map_or(letters as u64 / 4, |pace| pace.written_tokens);
    if answer.is_cut_off {
        return (written * 4).clamp(2048, MOST_TOKENS);
    }
    (written * 2).clamp(512, MOST_TOKENS)
}

/// The settings of the chat completions API in the words of Ollama's own.
fn native_settings(settings: &Map<String, Value>) -> Map<String, Value> {
    let mut body = Map::new();
    let mut options = Map::new();
    for (key, value) in settings {
        match key.as_str() {
            "model" | "keep_alive" => _ = body.insert(key.clone(), value.clone()),
            "reasoning_effort" => _ = body.insert("think".into(), json!(value != "none")),
            "max_tokens" | "max_completion_tokens" => {
                options.insert("num_predict".into(), value.clone());
            }
            "temperature" | "top_p" | "stop" | "frequency_penalty" | "presence_penalty" => {
                options.insert(key.clone(), value.clone());
            }
            // Without this, more than one thing would be different.
            "response_format" => {
                let schema = value.pointer("/json_schema/schema").cloned();
                if value.get("type").is_some_and(|kind| kind != "text") {
                    body.insert("format".into(), schema.unwrap_or_else(|| json!("json")));
                }
            }
            _ => {}
        }
    }
    body.insert("options".into(), Value::Object(options));
    body
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::shorten;

    #[test]
    fn no_answer_is_longer_than_needed() {
        let shortened = |settings: serde_json::Value| {
            let mut settings = settings.as_object().unwrap().clone();
            shorten(&mut settings, "max_tokens", 512);
            serde_json::Value::Object(settings)
        };
        assert_eq!(shortened(json!({})), json!({"max_tokens": 512}));
        assert_eq!(shortened(json!({"max_tokens": 32000})), json!({"max_tokens": 512}));
        assert_eq!(shortened(json!({"max_completion_tokens": 100})), json!({"max_completion_tokens": 100}));
        assert_eq!(shortened(json!({"max_tokens": -1})), json!({"max_tokens": 512}));
    }
}

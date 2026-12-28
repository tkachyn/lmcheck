//! The experiments, from the quickest and most certain to those that take many answers.

use std::cell::Cell;

use super::lab::Lab;
use super::losses::{Arrival, Losses, Sight, added_tokens, into_last_message};
use super::mistake::{Mistake, is_tool};
use super::parts::{self, Unit};
use super::refusal::{explain_length, explain_refusal};
use super::sanity::{knows_simple_things, remembers_long_text};
use super::search::{is_fewer, minimise};
use super::size::{billions, size_in_name};
use super::{Cause, CauseKind, Explanation, MistakeInfo, Progress, Question, Trial};
use crate::checks::into_first_user_message;
use crate::engine::{Chat, Engine, Remedy};
use crate::http::{Failure, Transport};
use crate::options::tool_name;
use crate::report::{ErrorCode, Fix, FixKind};
use crate::session::{ModelAnswer, Turn, has_images, role};
use crate::text::{group, model_name};

/// Attempts for one search. Enough to find one message among a hundred.
pub(super) const MAX_SEARCH: usize = 40;

/// Models with fewer parameters often fail at tasks with several steps.
const SMALL: u64 = 10_000_000_000;

/// Says that nothing was lost, and no more than can be seen.
pub(super) fn everything_arrived(chat: &Chat) -> &'static str {
    if has_images(&chat.messages) {
        "Every text that your app sent reached the model."
    } else {
        "Everything that your app sent reached the model."
    }
}

pub(crate) struct Investigation<'a> {
    pub(super) engine: &'a dyn Engine,
    pub(super) lab: Lab<'a>,
    /// Nothing if it cannot be found out what the model receives.
    sight: Option<Sight<'a>>,
    pub(super) chat: Chat,
    pub(super) turn: &'a Turn,
    /// The requests before this one.
    pub(super) earlier: &'a [Turn],
    recorded: Option<ModelAnswer>,
    /// Whether it was measured that the model gets everything.
    has_arrived: bool,
    /// Whether the model also makes the mistake if it gets the prompt without a chat API.
    pub(super) has_mistake_in_prompt: Cell<bool>,
    question: &'a Question,
    pub(super) result: &'a mut Explanation,
}

pub(super) fn advice(kind: FixKind, summary: &str, tried: bool) -> Fix {
    Fix { kind, summary: summary.to_owned(), command: None, needs_restart: false, tried }
}

impl<'a> Investigation<'a> {
    pub fn new(
        engine: &'a dyn Engine,
        transport: &'a dyn Transport,
        (turn, earlier): (&'a Turn, &'a [Turn]),
        question: &'a Question,
        progress: &'a dyn Fn(Progress),
        result: &'a mut Explanation,
    ) -> Result<Self, Failure> {
        let dialect = turn.dialect().ok_or_else(|| {
            Failure::new(ErrorCode::BadSession, "only requests to a chat completions API can be explained")
        })?;
        let mut lab = Lab::new(transport, turn, dialect, question.runs.max(1), progress);
        lab.server = engine.own_settings();
        let sight = Sight::of(engine, transport, turn, progress)?;
        let (chat, recorded) = (turn.chat(), turn.answer.clone());
        Ok(Self {
            engine,
            lab,
            sight,
            chat,
            turn,
            earlier,
            recorded,
            has_arrived: false,
            has_mistake_in_prompt: Cell::new(false),
            question,
            result,
        })
    }

    /// Explains the answer that was asked about.
    pub fn run(mut self) -> Result<(), Failure> {
        let recorded = self.find_mistake()?;
        if self.lab.mistake == Mistake::Refused {
            return explain_refusal(self.engine, &self.chat, &recorded, self.result);
        }
        if self.has_filled_context(&recorded) {
            return Ok(());
        }
        self.say(Progress::Step("comparing the request with what the model receives"));
        let sight = self.sight.take();
        let is_replaced = match (&sight, &self.lab.mistake) {
            (Some(sight), Mistake::Lacks(words)) => sight.shows(&self.chat, words)? == Some(false),
            _ => false,
        };
        let arrival = sight.map(|sight| Losses::find(sight, &self.chat)).transpose()?;
        self.has_arrived = matches!(arrival, Some(Arrival::All));
        let losses = if let Some(Arrival::Lost(losses)) = arrival { Some(losses) } else { None };
        if let Some(losses) = &losses {
            self.say(Progress::Found(&losses.describe(&self.chat)));
        } else if self.has_arrived {
            self.say(Progress::Found(everything_arrived(&self.chat)));
        }
        if self.is_fine() {
            if self.has_arrived {
                self.rule_out(everything_arrived(&self.chat));
            }
            return losses.map_or(Ok(()), |losses| self.report_loss(&losses));
        }
        let is_back = match self.repeat() {
            Err(failure) => {
                // Newer versions of a server refuse a long conversation that older ones cut off.
                let refused = self.lab.refused.take();
                if !refused.is_some_and(|answer| explain_length(self.engine, &answer, self.result)) {
                    return Err(failure);
                }
                self.result.also.push(
                    "The server refuses this request now. It answered when the session was recorded, probably without \
                     the parts that did not fit."
                        .to_owned(),
                );
                return Ok(());
            }
            Ok(is_back) => is_back,
        };
        if !is_back {
            let lost = losses.map(|losses| losses.describe(&self.chat));
            self.result.also.extend(lost);
            return Ok(());
        }
        if self.is_stored()? {
            return Ok(());
        }
        match &losses {
            Some(losses) if self.deliver(losses)? => return Ok(()),
            None if self.has_arrived => self.rule_out(everything_arrived(&self.chat)),
            _ => {}
        }
        // First what is certain or quick. What the server does comes before what the app says, because a request that is
        // shorter can hide a fault of the server. A search that leaves out a whole part comes after those that only
        // correct it, and the longest search comes last.
        if (is_replaced && self.explain_replaced()?)
            || self.try_usual_field()?
            || self.restore_history()?
            || self.search_settings()?
            || self.search_own_settings()?
            || self.search_rules()?
            || self.compare_with_written()?
            || self.try_other_format()?
            || self.is_damaged()?
            || self.search_added_text()?
            || self.name_results()?
            || self.search_conversation()?
            // Before the tools themselves: a tool that is described wrongly should be corrected, not switched off.
            || self.search_descriptions()?
            || self.search_tools()?
            || self.leave_out_all_tools()?
            || self.search_last_message()?
            || self.say_it_elsewhere()?
            || self.search_system_prompt()?
            || self.allow_an_answer()?
        {
            return Ok(());
        }
        let knows = knows_simple_things(&self.lab)?;
        if knows == Some(false) {
            self.blame_server(
                "The model cannot answer even the simplest questions on this server, so the file of the model is \
                 damaged, or the server runs it with settings that do not suit it.",
            );
            return Ok(());
        }
        if knows == Some(true) {
            self.rule_out("The model works on this server: it answers simple questions.");
        }
        if !self.is_smaller_model() && !self.try_larger_model()? {
            self.say_what_is_left();
        }
        Ok(())
    }

    /// Whether another model on the same server gives a good answer. Only that shows that it is about the model.
    fn try_larger_model(&mut self) -> Result<bool, Failure> {
        let Some(other) = self.engine.larger_model()? else { return Ok(false) };
        let mut chat = self.chat.clone();
        chat.extra.insert("model".to_owned(), other.clone().into());
        let name = model_name(&other);
        let change = format!("With {name}, a larger model that the server also has");
        if !self.lab.may_help(&chat, &change)? {
            self.rule_out(&format!("{name}, a larger model on this server, makes the same mistake."));
            return Ok(false);
        }
        let counts = self.lab.count(&chat, &change)?;
        if !self.judge(change, counts) {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Model,
            format!(
                "This step is too hard for the model. {name}, which is also on your server, gives a good answer to the \
                 same request."
            ),
            advice(FixKind::Model, &format!("Choose {name} in the app."), true),
        );
        Ok(true)
    }

    /// Names no cause, because everything that was tried left the mistake in place. That does not prove that it is the
    /// model: something that affects every request looks the same.
    fn say_what_is_left(&mut self) {
        if let Mistake::Lacks(words) = &self.lab.mistake
            && !parts::has_words(&self.chat, words)
        {
            self.rule_out(
                "The words that you expected are nowhere in the request, so the model has to work them out by itself.",
            );
        }
        let size = self.engine.parameters().filter(|count| *count < SMALL);
        let size =
            size.map(|count| format!(" This one is small, with {} billion parameters.", billions(count)));
        let text = format!(
            "Ask for one small step at a time and say exactly what to do, or try a larger model.{}",
            size.unwrap_or_default()
        );
        self.result.fix = Some(advice(FixKind::Model, &text, false));
    }

    /// Whether the server answers with a much smaller model than the app asks for by name. Servers with one model take
    /// every name.
    fn is_smaller_model(&mut self) -> bool {
        let asked = self.turn.model().and_then(|name| Some((model_name(name), size_in_name(name)?)));
        let Some(((name, wanted), actual)) = asked.zip(self.engine.parameters()) else { return false };
        // Names round the size, and some count only a part of the model.
        if actual >= wanted / 2 {
            return false;
        }
        self.conclude(
            CauseKind::OtherModel,
            format!(
                "Your app asks for {name}, but the server answers with a much smaller model, which has {} billion \
                 parameters. Nothing else that was tried makes a difference.",
                billions(actual)
            ),
            advice(
                FixKind::Model,
                "Start the server with the model that the app asks for. A server with one model takes every name.",
                false,
            ),
        );
        true
    }

    fn blame_server(&mut self, summary: &str) {
        self.conclude(CauseKind::Broken, summary.to_owned(), self.engine.fix(&Remedy::RestoreModel));
    }

    /// Whether the model loses track of what it reads. Then every shorter request looks like a correction.
    fn is_damaged(&mut self) -> Result<bool, Failure> {
        let remembers = remembers_long_text(&self.lab, self.engine)?;
        match remembers {
            Some(false) => self.blame_server(
                "The model loses track of longer texts on this server: it failed twice to repeat a long list of \
                 words, which healthy models can do even when they are very small. The server probably runs it with a \
                 setting that damages it.",
            ),
            Some(true) => self.rule_out("The model can use long texts on this server: it repeats a long list."),
            None => {}
        }
        Ok(remembers == Some(false))
    }

    /// Explains a request that lost something, although nothing is visibly wrong with its answer.
    pub fn explain_loss(mut self, losses: &Losses) -> Result<(), Failure> {
        self.find_mistake()?;
        // Whether the loss changes what the model does can only be seen from its use of tools.
        if !self.is_fine() && self.repeat()? && self.deliver(losses)? {
            return Ok(());
        }
        self.report_loss(losses)
    }

    /// Whether the answer looks like one that an app wants. Then only the person can say what is wrong with it.
    fn is_fine(&self) -> bool {
        let is_last = self.chat.messages.last().is_some_and(|message| role(message) == "tool");
        match self.lab.mistake {
            Mistake::Calls(_) | Mistake::Text => true,
            // After the result of a tool, an answer in words is what everyone hopes for.
            Mistake::NoTool => is_last,
            _ => false,
        }
    }

    /// Says what was lost without a claim about the answer.
    fn report_loss(&mut self, losses: &Losses) -> Result<(), Failure> {
        self.result.mistake = None;
        let delivery = losses.delivery(self.engine, &self.chat)?;
        let kind = delivery.as_ref().map_or(losses.kind(), |delivery| delivery.kind);
        self.result.also.clear();
        let summary = delivery.as_ref().and_then(|delivery| delivery.summary.clone());
        let summary = summary.unwrap_or_else(|| losses.describe(&self.chat));
        self.result.cause = Some(Cause { kind, summary });
        self.result.fix = Some(match delivery {
            Some(delivery) => {
                self.result.corrected_template = delivery.template;
                delivery.fix
            }
            None => losses.advice(self.engine, &self.chat),
        });
        Ok(())
    }

    fn find_mistake(&mut self) -> Result<ModelAnswer, Failure> {
        let recorded = match self.recorded.take() {
            Some(answer) => answer,
            None => {
                self.say(Progress::Step("sending the request"));
                let answer = self.lab.answer(&self.chat, 0)?;
                self.lab.expect(&answer);
                answer
            }
        };
        self.lab.mistake = match (&self.question.wrong, &self.question.expected) {
            _ if recorded.refusal.is_some() => Mistake::Refused,
            (Some(words), _) => Mistake::Contains(words.clone()),
            (None, Some(words)) => Mistake::Lacks(words.clone()),
            (None, None) => Mistake::in_answer(&recorded, &self.chat),
        };
        let mistake = &self.lab.mistake;
        self.result.mistake = (!self.is_fine()).then(|| MistakeInfo {
            id: mistake.id().to_owned(),
            summary: mistake.describe_without_words(&recorded, &self.chat),
            detail: Some(mistake.describe_in(&recorded, &self.chat)),
        });
        Ok(recorded)
    }

    /// Whether the answer ended because there was no more room for it. Leaving out any text would give it more room.
    fn has_filled_context(&mut self, recorded: &ModelAnswer) -> bool {
        let (true, Some(prompt), Ok(context)) =
            (recorded.is_cut_off, recorded.prompt_tokens, self.engine.context())
        else {
            return false;
        };
        let all: Vec<_> = parts::settings(&self.chat);
        let limit = all.iter().find_map(|unit| parts::limit(&self.chat, std::slice::from_ref(unit)));
        let own = self.chat.own_context().unwrap_or(context.per_slot);
        let room = own.saturating_sub(prompt);
        // Much shorter answers were ended by something else.
        let is_long = recorded.pace.is_none_or(|pace| pace.written_tokens + 16 >= room);
        if limit.is_some_and(|limit| limit < room) || !is_long {
            return false;
        }
        let needed = (own + own / 2).next_multiple_of(1024);
        self.conclude(
            CauseKind::ContextFull,
            format!(
                "The context was full before the answer was complete. Each conversation gets {} tokens, and {} of them \
                 were taken before the model wrote anything.",
                group(own),
                group(prompt)
            ),
            self.engine.fix(&Remedy::RaiseContext { needed, context }),
        );
        true
    }

    pub(super) fn rule_out(&mut self, what: &str) {
        self.result.ruled_out.push(what.to_owned());
    }

    pub(super) fn stays_without(&mut self, what: &str) {
        self.rule_out(&format!("The mistake stays without {what}."));
    }

    /// Notes how often the mistake came up. Returns whether that is less often than with the request as it was.
    pub(super) fn judge(&mut self, change: String, (mistakes, answers): (u32, u32)) -> bool {
        self.result.trials.push(Trial { change, answers, mistakes });
        is_fewer(self.lab.before, (mistakes, answers))
    }

    pub(super) fn conclude(&mut self, kind: CauseKind, summary: String, fix: Fix) {
        self.result.cause = Some(Cause { kind, summary });
        self.result.fix = Some(fix);
    }

    /// Sends the request as it was. Returns whether the mistake comes up often enough to look for its cause.
    fn repeat(&mut self) -> Result<bool, Failure> {
        if self.lab.is_steady(&self.chat) {
            // The app gets the same answer every time, so a second one is enough.
            let steady = self.ask_again("As your app sent it", 2, 2)?;
            self.judge("As your app sent it".to_owned(), steady);
            if steady.0 == 0 {
                self.blame_chance(0);
                return Ok(false);
            }
            self.lab.varies = true;
        }
        let runs = self.lab.runs;
        let change = if self.lab.is_numbered {
            "With another number after the last message each time"
        } else if self.lab.varies {
            "The same with a little variation, at temperature 0.4"
        } else {
            "As your app sent it"
        };
        self.lab.before = self.ask_again(change, runs, runs * 2)?;
        // Copies of one answer say nothing about chance. Only servers that say nothing about themselves can hide this.
        // Stored answers have the same name, and are looked at later.
        let is_unknown =
            !self.lab.is_numbered && self.engine.context().is_err() && self.lab.only_id().is_none();
        if is_unknown && runs > 1 && self.lab.has_said_the_same() && self.lab.is_deterministic(&self.chat)? {
            self.lab.is_numbered = true;
            return self.repeat();
        }
        self.lab.runs = self.lab.before.1;
        self.judge(change.to_owned(), self.lab.before);
        // A change gets twice as many attempts if it needs them.
        if is_fewer(self.lab.before, (0, self.lab.runs * 2)) {
            return Ok(true);
        }
        self.blame_chance(self.lab.before.0);
        Ok(false)
    }

    /// Counts the wrong answers to the request as it was. A mistake that is not made every time needs up to `most`
    /// answers before a difference means something.
    fn ask_again(&mut self, change: &str, runs: u32, most: u32) -> Result<(u32, u32), Failure> {
        self.lab.seeds.clear();
        self.lab.said.take();
        let mut mistakes = 0;
        let mut done = 0;
        self.say(Progress::Trying(change));
        while done < most && (done == 0 || (mistakes > 0 && !is_fewer((mistakes, done), (0, done)))) {
            for seed in done + 1..=done + runs {
                let answer = self.lab.answer(&self.chat, seed)?;
                self.lab.check_accepted(&answer)?;
                let is_wrong = !self.lab.mistake.is_corrected_by(&answer, &self.chat);
                self.say(Progress::Answer { is_wrong });
                if is_wrong {
                    mistakes += 1;
                    self.lab.seeds.push(seed);
                }
            }
            done += runs;
        }
        Ok((mistakes, done))
    }

    fn blame_chance(&mut self, mistakes: u32) {
        let summary = if self.lab.varies {
            "The model is unsure between good and wrong answers here. Your app always asks for the likeliest one, and \
             that happens to be wrong."
        } else if mistakes == 0 {
            "The same request did not lead to the mistake again. A model picks its words partly by chance, and this was \
             bad luck."
        } else {
            "The same request leads to the mistake only sometimes. A model picks its words partly by chance, and is \
             unsure here."
        };
        let fix = if self.lab.is_steady(&self.chat) {
            advice(FixKind::Request, "Say in the last message more exactly what to do.", false)
        } else {
            let text = "A lower temperature makes the model choose the likeliest answer more often.";
            let command = Some("\"temperature\": 0.2".to_owned());
            Fix { command, ..advice(FixKind::Request, text, false) }
        };
        self.conclude(CauseKind::Chance, summary.to_owned(), fix);
    }

    /// Whether other seeds and other questions still get the first answer.
    fn is_stored(&mut self) -> Result<bool, Failure> {
        let Some(id) = self.lab.only_id() else { return Ok(false) };
        self.lab.ids.take();
        // Some servers give every answer the same name.
        knows_simple_things(&self.lab)?;
        if self.lab.ids.take().first() == Some(&Some(id)) {
            return Ok(false);
        }
        let was_given_before = self.earlier.iter().any(|turn| {
            let is_same = |answer: &ModelAnswer, other: &ModelAnswer| {
                (&answer.text, &answer.calls) == (&other.text, &other.calls)
            };
            let answers = turn.answer.as_ref().zip(self.turn.answer.as_ref());
            turn.chat().messages != self.chat.messages
                && answers.is_some_and(|(one, other)| is_same(one, other))
        });
        if !was_given_before && !matches!(self.lab.mistake, Mistake::Repeated(_)) {
            // Then the model did write this answer, and only the attempts get a copy of it.
            self.result.also.push(
                "Something between your app and the model stores answers and gives the same one to the same request. So \
                 every attempt had another number after the last message."
                    .to_owned(),
            );
            self.lab.is_numbered = true;
            return Ok(!self.repeat()?);
        }
        let change = "With a number after the last message, for which no answer can be stored";
        let counts =
            self.lab.count_with(change, |seed| self.lab.fails(&Lab::numbered(&self.chat, seed), seed))?;
        let summary = "The model was not asked. Something between your app and the model stores answers, and gave an old \
                       one, although the conversation had gone on.";
        if !self.judge(change.to_owned(), counts) {
            self.result.also.push(format!("{summary} Without that, there was no clear difference."));
            return Ok(false);
        }
        let fix = "Switch off the store of answers in the program between your app and the model server, or connect \
                   the app to the model server itself.";
        self.conclude(CauseKind::Stored, summary.to_owned(), advice(FixKind::Option, fix, false));
        Ok(true)
    }

    /// The expected words are in the request, but the model gets something else. Tries whether other words arrive.
    fn explain_replaced(&mut self) -> Result<bool, Failure> {
        const PLAIN: &str = "Zanderfeld";
        let Mistake::Lacks(words) = self.lab.mistake.clone() else { return Ok(false) };
        let chat = parts::with_other_words(&self.chat, &words, PLAIN);
        let expected = Mistake::Lacks(PLAIN.to_owned());
        let change = "With a plain word in place of the expected words, and in the answer";
        let counts = self.lab.count_with(change, |seed| {
            Ok(!expected.is_corrected_by(&self.lab.answer(&chat, seed)?, &chat))
        })?;
        let summary = "The words that you expected are in the conversation, but the model gets something else in their \
                       place. Something between your app and the model replaces them.";
        if !self.judge(change.to_owned(), counts) {
            self.result.also.push(
                "The words that you expected are in the conversation, but the model does not get them as they are. A plain \
                 word in their place made no clear difference."
                    .to_owned(),
            );
            return Ok(false);
        }
        let fix = "Look for a filter between your app and the model server, such as one that hides private data. Let it \
                   leave these words alone, or connect the app to the model server itself.";
        self.conclude(CauseKind::NeverArrived, summary.to_owned(), advice(FixKind::Option, fix, false));
        Ok(true)
    }

    /// Gives the model what it never got. Returns whether that was the cause.
    fn deliver(&mut self, losses: &Losses) -> Result<bool, Failure> {
        self.say(Progress::Step("looking for a way to deliver what is missing"));
        let Some(delivery) = losses.delivery(self.engine, &self.chat)? else {
            if self.deliver_tools(losses)? {
                return Ok(true);
            }
            return self.deliver_by_hand(losses);
        };
        let counts = self.lab.count_delivered(&delivery.chat, &delivery.change)?;
        if !self.judge(delivery.change, counts) {
            self.result
                .also
                .push(format!("{} Bringing it back made no clear difference.", losses.describe(&self.chat)));
            return Ok(false);
        }
        let summary = delivery.summary.unwrap_or_else(|| losses.describe(&self.chat));
        self.conclude(delivery.kind, summary, delivery.fix);
        self.result.corrected_template = delivery.template;
        Ok(true)
    }

    /// Writes the missing texts into the last message, only to see whether they make the difference.
    fn deliver_by_hand(&mut self, losses: &Losses) -> Result<bool, Failure> {
        if let Some(chat) = into_last_message(&self.chat, &losses.texts(&self.chat)) {
            let change = "With the missing texts copied into the last message";
            // The person now seems to say something else, so another kind of answer proves nothing.
            let counts = self.lab.count(&chat, change)?;
            if self.judge(change.to_owned(), counts) {
                let fix = losses.advice(self.engine, &self.chat);
                self.conclude(losses.kind(), losses.describe(&self.chat), fix);
                return Ok(true);
            }
        }
        let lost: Vec<_> = losses.lost_tools().iter().filter_map(|tool| self.chat.tools.get(*tool)).collect();
        let is_needed = match &self.lab.mistake {
            Mistake::NoTool => lost.len() == self.chat.tools.len(),
            Mistake::Lacks(words) => lost.iter().any(|tool| tool_name(tool) == Some(words)),
            _ => false,
        };
        // This needs no experiment: nobody can call a tool that they never heard of.
        if is_needed {
            self.conclude(losses.kind(), losses.describe(&self.chat), losses.advice(self.engine, &self.chat));
            return Ok(true);
        }
        self.result.also.push(losses.describe(&self.chat));
        Ok(false)
    }

    /// Reads what the model writes before the server turns it into an answer.
    fn compare_with_written(&mut self) -> Result<bool, Failure> {
        let Some(is_fine) = self.judge_of_text() else { return Ok(false) };
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(false) };
        let added = added_tokens(self.engine, &self.lab, &self.chat)?;
        // A server does not put words into an answer, but a program in between can put them into the request.
        if added.is_none() && matches!(self.lab.mistake, Mistake::Contains(_)) {
            return Ok(false);
        }
        let change = "What the model wrote, before the server read it";
        let counts = self.lab.count_with(change, |seed| self.writes_badly(&prompt, seed, &is_fine))?;
        if !is_fewer(self.lab.before, counts) {
            self.rule_out("The model itself wrote it like this, so the server did not change the answer.");
            return Ok(false);
        }
        self.judge(change.to_owned(), counts);
        if let Some(added) = added {
            let amount = if added > 0 { "more" } else { "fewer" };
            self.say(Progress::Step("looking for the text that is changed"));
            let changed = self.find_changed_text()?.map(|unit| vec![unit]);
            let place = changed.as_ref().map(|units| parts::names(&self.chat, units));
            self.result.quote = changed.and_then(|units| parts::quote(&self.chat, &units));
            let summary = format!(
                "Something between your app and the model server changes {}. The model gets {} tokens {amount} than your \
                 app sent, and without that change it gives a good answer.",
                place.as_deref().unwrap_or("the request"),
                added.unsigned_abs()
            );
            let text = "Look at the settings of the program between your app and the model server, or connect the app to \
                        the server itself.";
            self.conclude(CauseKind::Added, summary, advice(FixKind::Option, text, true));
            return Ok(true);
        }
        let is_about_tools = matches!(self.lab.mistake, Mistake::NoTool | Mistake::CallAsText(_));
        let (summary, fix) = if is_about_tools {
            (
                "The model wrote a tool call, but the server did not recognise it, so your app did not receive one.",
                self.engine.fix(&Remedy::RecogniseToolCalls),
            )
        } else {
            (
                "The model gives a good answer if it gets the prompt directly. On the way through the chat API, the \
                 answer or the settings are changed.",
                advice(
                    FixKind::Option,
                    "Look at the options that the server was started with, and at any program between it and your app.",
                    false,
                ),
            )
        };
        self.conclude(CauseKind::AnswerChanged, summary.to_owned(), fix);
        Ok(true)
    }

    pub(super) fn seems_gone(&self, units: &[Unit]) -> Result<bool, Failure> {
        let change = format!("Without {}", parts::brief_names(&self.chat, units));
        self.lab.seems_gone(&parts::without(&self.chat, units), &change)
    }

    pub(super) fn say(&self, progress: Progress) {
        (self.lab.progress)(progress);
    }

    /// The same for the first step of a search, which decides whether there is a search at all.
    pub(super) fn may_help(&self, units: &[Unit]) -> Result<bool, Failure> {
        let change = format!("Without {}", parts::brief_names(&self.chat, units));
        self.lab.may_help(&parts::without(&self.chat, units), &change)
    }

    /// Tries once more what a search has found. Returns whether it makes the difference.
    fn confirm(&mut self, found: &[Unit], kind: CauseKind, advice_text: &str) -> Result<bool, Failure> {
        let names = parts::names(&self.chat, found);
        if let (Mistake::Contains(words), CauseKind::Conversation) = (&self.lab.mistake, kind)
            && !is_tool(&self.chat, words)
            && !parts::say(&self.chat, found, words)
        {
            // Without the numbers, a model cannot add them up wrongly. That does not make the numbers wrong.
            let summary = format!("The mistake comes up only together with {names}.");
            let text = "Look whether this text is right. If it is, the model draws the wrong conclusion from it: ask \
                        again with --expected and the right answer, and lmcheck can look for what helps.";
            return self.confirm_as(found, kind, summary, advice(FixKind::Request, text, false));
        }
        let summary = format!("The model is led to the mistake by {names}.");
        self.confirm_as(found, kind, summary, advice(FixKind::Request, advice_text, true))
    }

    pub(super) fn confirm_as(
        &mut self,
        found: &[Unit],
        kind: CauseKind,
        summary: String,
        fix: Fix,
    ) -> Result<bool, Failure> {
        self.say(Progress::Step("counting once more, to be sure"));
        let change = format!("Without {}", parts::names(&self.chat, found));
        let counts = self.lab.count(&parts::without(&self.chat, found), &change)?;
        if !self.judge(change, counts) {
            return Ok(false);
        }
        self.result.quote = parts::quote(&self.chat, found);
        self.conclude(kind, summary, fix);
        Ok(true)
    }

    fn search_settings(&mut self) -> Result<bool, Failure> {
        let settings = parts::settings(&self.chat);
        if settings.is_empty() {
            return Ok(false);
        }
        let all = parts::names(&self.chat, &settings);
        if self.may_help(&settings)? {
            let found = minimise(settings, MAX_SEARCH, |some| self.seems_gone(some))?;
            if let Some(limit) = parts::limit(&self.chat, &found) {
                let summary =
                    format!("The answer was cut off at {limit} tokens, the limit that the app sets.");
                let fix = "Raise the limit for the length of an answer in the settings of the app.";
                if self.confirm_as(
                    &found,
                    CauseKind::Settings,
                    summary,
                    advice(FixKind::Request, fix, true),
                )? {
                    return Ok(true);
                }
            }
            let advice = "Remove this from the request, or change its value, in the settings of the app.";
            return self.confirm(&found, CauseKind::Settings, advice);
        }
        self.stays_without(&all);
        Ok(false)
    }

    fn search_conversation(&mut self) -> Result<bool, Failure> {
        let texts = parts::texts(&self.chat);
        if texts.is_empty() {
            return Ok(false);
        }
        let mut searched = texts;
        let mut is_led = self.may_help(&searched)?;
        if !is_led && let Mistake::Lacks(words) = &self.lab.mistake {
            // Without the words themselves no answer can be good, whatever else is wrong.
            let others = parts::texts_without(&self.chat, words);
            if !others.is_empty() && others != searched && self.may_help(&others)? {
                (searched, is_led) = (others, true);
            }
        }
        let texts = searched;
        if is_led {
            let mut found = minimise(texts.clone(), MAX_SEARCH, |some| self.seems_gone(some))?;
            if let [Unit::Message(index)] = found.as_slice() {
                let lines = parts::lines(&self.chat, *index);
                // All lines are the whole text, so another result means that the first one was luck.
                if !lines.is_empty() && !self.seems_gone(&lines)? {
                    return Ok(false);
                }
                if !lines.is_empty() {
                    found = minimise(lines, MAX_SEARCH, |some| self.seems_gone(some))?;
                }
            }
            let advice = parts::advice_for_text(&self.chat, &found);
            // Several parts can lead to the mistake together, and then one of them is not enough.
            return Ok(self.confirm(&found, CauseKind::Conversation, advice)?
                || (found != texts && self.confirm(&texts, CauseKind::Conversation, advice)?));
        }
        self.stays_without("everything that was said before the last question");
        Ok(false)
    }

    /// Without all of its instructions, a model can make the same mistake for another reason. So only some of the lines
    /// are left out at once, which takes the most steps of all searches.
    fn search_system_prompt(&mut self) -> Result<bool, Failure> {
        let lines = parts::system_lines(&self.chat);
        if lines.is_empty() {
            return Ok(false);
        }
        if let Some(found) = self.search_some(&lines)? {
            let advice = parts::advice_for_text(&self.chat, &found);
            return self.confirm(&found, CauseKind::Conversation, advice);
        }
        self.stays_without("any part of the system prompt");
        Ok(false)
    }

    fn search_tools(&mut self) -> Result<bool, Failure> {
        let tools = parts::spare_tools(&self.chat, &self.lab.mistake);
        if tools.is_empty() {
            return Ok(false);
        }
        // Without all of them the model may have none that it needs, so only some are left out at once.
        if let Some(found) = self.search_some(&tools)? {
            let advice = "Switch this off in the app if you do not need it.";
            return self.confirm(&found, CauseKind::Tools, advice);
        }
        self.stays_without(if tools.len() == 1 { "the other tool" } else { "the other tools" });
        Ok(false)
    }

    fn search_descriptions(&mut self) -> Result<bool, Failure> {
        let units = parts::descriptions(&self.chat);
        if units.is_empty() {
            return Ok(false);
        }
        let found = if self.may_help(&units)? {
            Some(minimise(units, MAX_SEARCH, |some| self.seems_gone(some))?)
        } else {
            self.search_some(&units)?
        };
        if let Some(found) = found {
            let advice = "Correct what the app says about these tools, and look whether the texts of two tools were \
                          mixed up.";
            return self.confirm(&found, CauseKind::Tools, advice);
        }
        self.stays_without("what the app says about its tools");
        Ok(false)
    }

    /// Apps add files and reminders to what the user said.
    fn search_last_message(&mut self) -> Result<bool, Failure> {
        let lines =
            parts::question(&self.chat).map(|index| parts::lines(&self.chat, index)).unwrap_or_default();
        if lines.is_empty() {
            return Ok(false);
        }
        if let Some(found) = self.search_some(&lines)? {
            return self.confirm(&found, CauseKind::Conversation, "Change this text, or leave it out.");
        }
        self.stays_without("any part of the last message");
        Ok(false)
    }

    /// Looks for a part of `units` without which the answer is good, when leaving out all of them would take away too
    /// much.
    fn search_some(&self, units: &[Unit]) -> Result<Option<Vec<Unit>>, Failure> {
        for parts in [2, 4, 8] {
            if units.is_empty() || (parts > 2 && parts > units.len()) {
                break;
            }
            let size = units.len().div_ceil(parts);
            // Pieces that overlap, because what belongs together can lie across the middle.
            for start in (0..units.len()).step_by(size.div_ceil(2)) {
                let some = units.get(start..(start + size).min(units.len())).unwrap_or_default();
                let is_rest = start > 0 && some.len() < size;
                // A model without any tool cannot use one.
                let is_everything =
                    self.chat.tools.len() == some.len() && matches!(some, [Unit::Tool(_), ..]);
                if !is_rest && !is_everything && self.seems_gone(some)? {
                    return minimise(some.to_vec(), MAX_SEARCH, |some| self.seems_gone(some)).map(Some);
                }
            }
        }
        Ok(None)
    }

    /// Repeats the instructions where models pay the most attention.
    fn say_it_elsewhere(&mut self) -> Result<bool, Failure> {
        let moved = into_first_user_message(&self.chat);
        let repeated =
            parts::system_prompt(&self.chat).and_then(|text| into_last_message(&self.chat, &[text]));
        let changes = [
            (
                (moved.messages != self.chat.messages).then_some(moved),
                "at the start of the first user message",
            ),
            (repeated, "repeated in the last message"),
        ];
        for (chat, place) in changes {
            let Some(chat) = chat else { continue };
            let change = format!("With the system prompt {place}");
            if !self.lab.may_help(&chat, &change)? {
                continue;
            }
            let counts = self.lab.count(&chat, &change)?;
            if self.judge(change, counts) {
                let summary = if self.has_arrived {
                    "The system prompt reached the model, but the model does not follow it from there."
                        .to_owned()
                } else {
                    format!("The model follows the system prompt only if it stands {place}.")
                };
                let fix = format!("In the app, put the instructions that matter {place}.");
                self.conclude(CauseKind::Overlooked, summary, advice(FixKind::Request, &fix, true));
                return Ok(true);
            }
        }
        Ok(false)
    }
}

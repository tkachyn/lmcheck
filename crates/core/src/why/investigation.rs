//! The experiments, from the quickest and most certain to those that take many answers.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use serde_json::{Value, json};

use super::absent::LEFT_OUT;
use super::clean::Area;
use super::compare::Comparison;
use super::lab::{Lab, MOST_TOKENS};
use super::losses::{Arrival, Losses, Sight, added_tokens, into_last_message};
use super::mistake::{CALL_MARKS, Mistake, contains, is_tool};
use super::parts::{self, Unit};
use super::received::Change;
use super::refusal::{explain_length, explain_refusal};
use super::sanity::{knows_simple_things, remembers_long_text};
use super::search::{is_fewer, minimise};
use super::short::is_long;
use super::size::{billions, size_in_name};
use super::suspects::{lines_of_data, outdated_lines};
use super::trace::{Reading, Writer};
use super::{Cause, CauseKind, Explanation, Level, MistakeInfo, Progress, Question, Trial};
use crate::checks::into_first_user_message;
use crate::engine::{Chat, Engine, Remedy};
use crate::http::{Failure, Request, Transport};
use crate::options::tool_name;
use crate::report::{ErrorCode, Fix, FixKind};
use crate::session::{Call, ModelAnswer, Turn, has_images, role, text_of};

use crate::text::{clean, group, mentions, model_name, without_thoughts};

/// For an answer that the model can only know or work out.
const NOT_IN_REQUEST: &str =
    "The words that you expected are nowhere in the request, so the model has to work them out by itself.";

/// Attempts for one search. Enough to find one message among a hundred.
pub(super) const MAX_SEARCH: usize = 40;

/// Says that nothing was lost, and no more than can be seen. `is_shown` tells whether the server showed the prompt.
pub(super) fn everything_arrived(chat: &Chat, is_shown: bool) -> &'static str {
    if !is_shown {
        "Everything that your app sent reached the model, as far as its length shows. This server does not show the words."
    } else if has_images(&chat.messages) {
        "Every text that your app sent reached the model."
    } else {
        "Everything that your app sent reached the model."
    }
}

/// For an answer that is not the one before the last in the same conversation.
const STORED: &str = "Something between your app and the model stores answers, and gives this one every time. If the model \
                      is really asked, it gives a good answer. So the stored one was a bad one, or was written for \
                      another request that looks the same to the store, such as one with the same last message.";
const NO_STORE: &str = "Switch off the store of answers in the program between your app and the model server, or connect \
                        the app to the model server itself.";

pub(crate) struct Investigation<'a> {
    pub(super) engine: &'a dyn Engine,
    pub(super) lab: Lab<'a>,
    /// Parts of the conversation that make no difference, and that a search leaves out to have less to read.
    pub(super) spare: Vec<Unit>,
    /// Nothing if it cannot be found out what the model receives.
    sight: Option<Sight<'a>>,
    pub(super) chat: Chat,
    pub(super) turn: &'a Turn,
    /// The requests before this one.
    pub(super) earlier: &'a [Turn],
    recorded: Option<ModelAnswer>,
    /// What became of the texts of the request, if the server shows the prompt.
    pub(super) comparison: Option<Comparison>,
    /// Whether the model reads what the server shows.
    pub(super) reading: Reading,
    /// Where the wrong words of the answer come from.
    pub(super) writer: Writer,
    /// Whether it was measured that the model gets everything.
    pub(super) has_arrived: bool,
    /// Whether an answer without a tool only repeats what was said before.
    pub(super) is_known: bool,
    /// Whether a description of a tool helps, but a rule could be wrong as well.
    pub(super) may_be_undescribed: bool,
    /// Whether the model also makes the mistake if it gets the prompt without a chat API, once this was tried.
    pub(super) has_mistake_in_prompt: Cell<Option<bool>>,
    pub(super) question: &'a Question,
    /// The newest answer to the unchanged request with the same mistake.
    repeated: Option<ModelAnswer>,
    /// Whether the model wrote a call in a form that cannot be compared with what the app got.
    pub(super) is_unread: Rc<Cell<bool>>,
    /// A tool that the model called although the app does not offer it, so that the server left out the call.
    pub(super) dropped: Rc<RefCell<Option<String>>>,
    /// Whether the model can repeat a long list, if that was tried.
    remembers: Option<Option<bool>>,
    /// Whether it was tried if the model needs more room for its answers than the recorded one had.
    has_room: bool,
    /// Whether the mistake went away without a part, but not with a text that says nothing in its place.
    pub(super) may_be_too_long: bool,
    /// A change that helps without telling why, for the case that nothing explains the mistake.
    helps: Option<Fix>,
    /// Lines with the same kind of data as the right answer, by message and line. They are not wrong.
    pub(super) data: Vec<(usize, usize)>,
    /// Lines that have the expected words only in a sentence about something else, and another value in place of them.
    pub(super) outdated: Vec<(usize, usize)>,
    /// Whether a short copy had the same mistake, and nothing that was tried there helped.
    pub(super) is_known_from_copy: bool,
    /// Whether this is only a short copy of the conversation that the search is about.
    pub(super) is_copy: bool,
    /// Whether this is only the beginning of the conversation, where the model first made the mistake.
    pub(super) is_repeated: bool,
    /// What the whole system prompt says about a tool that the person expected and that is not in the request.
    pub(super) listed_tool: Option<parts::ListedTool>,
    /// Whether the person expected a name that the request does not have, in no form. Leaving something out does not help then,
    /// unless the model knows the name by itself.
    pub(super) is_unknown_name: bool,
    /// Whether the model says that name if it gets only the question.
    pub(super) knows_name: Option<bool>,
    /// A change that ended the mistake and is still being checked. Worth a note if the time ends before that.
    pub(super) unchecked: Option<String>,
    /// A line in which a program says that it has left something out. It is evidence only if nothing else is found.
    pub(super) cut_mark: Option<String>,
    /// Whether the form of the request and its thoughts were already tried without a result.
    pub(super) has_tried_form: bool,
    pub(super) result: &'a mut Explanation,
}

pub(super) fn advice(kind: FixKind, summary: &str, tried: bool) -> Fix {
    Fix { kind, summary: summary.to_owned(), command: None, needs_restart: false, tried }
}

const FILTER: &str = "Look for a filter between your app and the model server, such as one that hides private data. Let it \
                      leave these words alone, or connect the app to the model server itself.";

/// Whether a model is stored with fewer than three bits for each of its numbers.
fn is_very_small(quantization: &str) -> bool {
    let name = quantization.to_uppercase();
    ["Q1_", "Q2_", "IQ1_", "IQ2_", "TQ1_", "TQ2_"].iter().any(|start| name.starts_with(start))
}

/// Answers to exactly the request of the app if it matters whether other words at its end change something.
pub(super) const MORE: u32 = 6;
/// Seeds for them.
const EXACT_SEEDS: u32 = 9000;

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
            spare: Vec::new(),
            may_be_too_long: false,
            has_room: false,
            remembers: None,
            is_unread: Rc::default(),
            dropped: Rc::default(),
            sight,
            chat,
            turn,
            earlier,
            recorded,
            comparison: None,
            reading: Reading::Unknown,
            writer: Writer::Unknown,
            has_arrived: false,
            is_known: false,
            may_be_undescribed: false,
            has_mistake_in_prompt: Cell::new(None),
            question,
            repeated: None,
            helps: None,
            data: Vec::new(),
            outdated: Vec::new(),
            is_known_from_copy: false,
            is_copy: false,
            is_repeated: false,
            listed_tool: None,
            is_unknown_name: false,
            knows_name: None,
            unchecked: None,
            cut_mark: None,
            has_tried_form: false,
            result,
        })
    }

    /// Explains the answer that was asked about.
    pub fn run(self) -> Result<(), Failure> {
        self.run_and_tell().map(|_| ())
    }

    /// The same, and returns the last request that made the mistake rarer, and the changes that did not help at all.
    pub fn run_and_tell(mut self) -> Result<(Option<Chat>, BTreeSet<String>), Failure> {
        let ended = self.find_cause();
        if self.result.cause.is_none() && self.result.quote.is_none() {
            self.result.quote = self.cut_mark.take();
        }
        if self.result.cause.is_some() {
            // This was only a guess.
            self.result.also.retain(|note| !note.contains(LEFT_OUT));
        }
        if let Err(failure) = ended {
            if let Some(change) = self.unchecked.take().filter(|_| self.result.cause.is_none()) {
                let place = if self.is_copy { ", in a short copy of the conversation" } else { "" };
                self.result.also.push(format!(
                    "The mistake was gone with this change: \"{change}{place}\". The search ended before culp could check \
                     whether this is the reason."
                ));
            }
            return Err(failure);
        }
        self.mind_own_context();
        self.note_contradiction();
        self.note_details();
        let has_other_cause =
            self.result.cause.as_ref().is_some_and(|cause| cause.kind != CauseKind::OtherModel);
        if has_other_cause && let Some((name, actual)) = self.other_model() {
            self.result.also.push(format!(
                "Your app asks for {name}, but the server answers with a much smaller model, which has {} billion \
                 parameters.",
                billions(actual)
            ));
        }
        if self.lab.mistake == Mistake::NoTool && self.result.cause.is_none() {
            self.leave_to_person();
        }
        // A search in a short copy can have come to the same notes.
        let mut said = BTreeSet::new();
        self.result.also.retain(|note| said.insert(note.clone()));
        Ok((self.lab.helped.take(), self.lab.useless.take()))
    }

    /// Not every question needs a tool. If nothing on the way to the model or back went wrong, only the person can say
    /// whether this one did.
    fn leave_to_person(&mut self) {
        self.result.mistake = None;
        self.result.fix = None;
        self.result.trials.clear();
        let arrived = everything_arrived(&self.chat, self.engine.cannot_render(&self.chat).is_none());
        self.result.ruled_out.retain(|line| line == arrived);
        if !self.is_known {
            self.result.also.push(
                "The model answered without a tool. If it should have used one, name the tool with --expected, and culp \
                 looks for the cause."
                    .to_owned(),
            );
        }
    }

    /// For a mistake that is gone on another way to the model, with the same conversation. `is_replaced` tells whether the
    /// expected words do not arrive, and `is_changed` whether something in between changes the request.
    fn search_way(&mut self, (is_replaced, is_changed): (bool, bool), is_way: bool) -> Result<bool, Failure> {
        Ok((is_replaced && self.explain_replaced()?)
            || self.is_spoiled_in_pieces()?
            || self.has_mixed_up_name()?
            || self.writes_tools_as_python()?
            || (is_changed && self.compare_with_written()?)
            || (is_replaced && self.is_withheld()?)
            || self.has_unknown_marks()?
            || self.try_usual_field()?
            || self.restore_thoughts()?
            || self.take_out_thoughts()?
            || self.repair_form()?
            || self.try_without_empty_texts()?
            || self.search_settings()?
            || self.search_own_settings()?
            || self.search_hidden_settings()?
            || (!is_changed && is_way && self.imitates_other_form()?)
            || self.allow_expected()?
            || self.search_rules()?
            || (!is_changed && self.compare_with_written()?)
            || self.is_call_not_read()?
            || self.is_answer_in_thoughts()?
            || (self.lab.mistake != Mistake::Marks && self.try_other_format()?)
            || self.search_added_text()?)
    }

    /// For a mistake that the model also makes on another way. Then the template, the parser and the settings of the server
    /// are not to blame.
    fn search_content(&mut self) -> Result<bool, Failure> {
        Ok(self.has_lost_data()
            || self.has_cut_result()
            || self.is_subject_cut()
            || self.has_cleared_results()
            || self.restore_letters()?
            || self.fill_placeholder()?
            || self.has_empty_part()?
            || self.has_no_question()
            || self.allow_expected()?
            || self.restore_history()?
            || self.restore_thoughts()?
            || self.take_out_thoughts()?
            || self.repair_form()?
            || self.restore_own_rules()?
            || self.search_settings()?
            || (self.is_very_small() && self.is_damaged()?)
            || (parts::has_mixed_results(&self.chat) && self.name_results()?)
            || self.describe_tool(true)?
            || self.search_used_field()?
            || self.offer_values()?
            || self.try_suspects()?
            || self.convert_units()?
            || self.swap_words()?
            || self.search_rules()?
            || self.offer_missing_tool()?
            || (!self.is_very_small() && self.is_damaged()?)
            || (!parts::has_mixed_results(&self.chat) && self.name_results()?)
            || self.is_result_unclear()?
            || self.is_smaller_model()
            || self.search_parts()?
            // With a field that is demanded, a server can force the value, whatever led the model away from it.
            || self.demand_field()?)
    }

    /// For a server that offers no other way, or if that did not show a clear difference.
    ///
    /// First comes what is certain or quick. What the server does comes before what the app says, because a request that is
    /// shorter can hide a fault of the server. A search that leaves out a whole part comes after those that only correct
    /// it, and the longest search comes last.
    fn search_everywhere(&mut self, (is_replaced, is_changed): (bool, bool)) -> Result<bool, Failure> {
        Ok((is_replaced && self.explain_replaced()?)
            || self.has_lost_data()
            || self.has_cut_result()
            || self.is_subject_cut()
            || self.has_cleared_results()
            || self.restore_letters()?
            || self.fill_placeholder()?
            || self.has_empty_part()?
            || self.has_no_question()
            || self.allow_expected()?
            || self.is_spoiled_in_pieces()?
            || self.has_mixed_up_name()?
            || self.writes_tools_as_python()?
            // If a program in between changes the request, everything else that helps may only do so by accident.
            || (is_changed && self.compare_with_written()?)
            || (is_replaced && self.is_withheld()?)
            || self.has_unknown_marks()?
            || self.try_usual_field()?
            || self.restore_history()?
            || self.restore_thoughts()?
            || self.take_out_thoughts()?
            || self.repair_form()?
            || self.try_without_empty_texts()?
            || self.restore_own_rules()?
            || self.search_settings()?
            || self.search_own_settings()?
            || self.search_hidden_settings()?
            // A model that keeps so little of its numbers is under suspicion, and everything else would take long with it.
            || (self.is_very_small() && self.is_damaged()?)
            // Few answers, and often most of the prompt stays the same, which matters if a prompt takes a minute.
            || (parts::has_mixed_results(&self.chat) && self.name_results()?)
            || self.describe_tool(true)?
            || self.search_used_field()?
            || self.offer_values()?
            || self.try_suspects()?
            || self.convert_units()?
            || self.swap_words()?
            // Without its type, a number may arrive as it is, but the type is right.
            || (self.is_rounded() && self.compare_with_written()?)
            || self.search_rules()?
            || (!is_changed && self.compare_with_written()?)
            || self.is_call_not_read()?
            || self.is_answer_in_thoughts()?
            || (self.lab.mistake != Mistake::Marks && self.try_other_format()?)
            || self.search_added_text()?
            || self.offer_missing_tool()?
            || (!self.is_very_small() && self.is_damaged()?)
            || (!parts::has_mixed_results(&self.chat) && self.name_results()?)
            || self.is_result_unclear()?
            // Every shorter request is easier for a model that is too small. So this comes before the searches that only
            // leave something out.
            || self.is_smaller_model()
            || self.search_parts()?
            // With a field that is demanded, a server can force the value, whatever led the model away from it.
            || self.demand_field()?)
    }

    /// Leaves out what the app says, part by part.
    fn search_parts(&mut self) -> Result<bool, Failure> {
        Ok(self.search_conversation()?
            || self.search_history()?
            || self.is_too_long()?
            // Before the tools themselves: a tool that is described wrongly should be corrected, not switched off.
            || self.search_descriptions()?
            || self.search_tools()?
            || self.leave_out_all_tools()?
            || self.search_last_message()?
            || self.search_system_prompt()?
            || self.describe_tool(false)?
            || self.search_whole_request()?
            || self.allow_an_answer()?
            || self.search_other_forms()?)
    }

    /// What can be wrong with an answer without a tool whether or not the question needed one.
    fn is_call_lost(&mut self) -> Result<bool, Failure> {
        if self.compare_with_written()? || self.try_other_format()? {
            return Ok(true);
        }
        self.is_broken()
    }

    fn find_cause(&mut self) -> Result<(), Failure> {
        if self.has_given_up()? {
            return Ok(());
        }
        let recorded = self.find_mistake()?;
        if self.lab.mistake == Mistake::Refused {
            if recorded.status >= 500 && explain_length(self.engine, &recorded, self.result) {
                return Ok(());
            }
            if recorded.status >= 500 && (self.fails_at_reading()? || self.fails_at_limit()?) {
                return Ok(());
            }
            // The first token is enough to see whether the server takes a request.
            let accepts = |chat: &Chat| Ok(self.lab.shortest_answer(chat)?.refusal.is_none());
            // They are sent as a text here, whatever the app did.
            if self.turn.path.contains("/v1/")
                && let Some(original) = with_calls_as_objects(&self.turn.request, &self.chat)
                && !accepts(&original)?
                && accepts(&self.chat)?
            {
                self.conclude(
                    CauseKind::Refused,
                    "The app sends the arguments of earlier tool calls as an object. The server accepts the same request \
                     with these arguments as a text."
                        .to_owned(),
                    advice(
                        FixKind::Request,
                        "Let the app send the field arguments of every earlier call as JSON written as a text.",
                        true,
                    ),
                );
                self.is_only_likely();
                return Ok(());
            }
            return explain_refusal(self.engine, &self.chat, &recorded, &accepts, self.result);
        }
        if self.has_filled_context(&recorded)? || self.has_limit_of_server(&recorded)? {
            return Ok(());
        }
        if self.is_image_lost()? {
            if self.is_fine() {
                self.result.mistake = None;
            }
            return Ok(());
        }
        // Whether all of a long request arrives can take minutes, and a call that is lost on the way back shows sooner.
        let mut is_back = None;
        if is_long(&self.chat) && matches!(self.lab.mistake, Mistake::Lacks(_)) && !recorded.calls.is_empty()
        {
            is_back = self.repeat_or_explain()?;
            match is_back {
                None => return Ok(()),
                Some(true) if self.is_answer_too_short()? && self.are_calls_lost()? => return Ok(()),
                Some(_) => {}
            }
        }
        self.say(Progress::Step("comparing the request with what the model receives"));
        let sight = self.sight.take();
        let mut is_replaced = match (&sight, &self.lab.mistake) {
            (Some(sight), Mistake::Lacks(words)) => sight.shows(&self.chat, words)? == Some(false),
            _ => false,
        };
        let mut is_changed = sight.as_ref().is_some_and(Sight::is_changed);
        let arrival = sight.map(|sight| Losses::find(sight, &self.chat)).transpose()?;
        self.comparison = self.compare()?;
        // A text can arrive in part or with other words, so that nothing of it is lost for the account.
        self.has_arrived = matches!(arrival, Some(Arrival::All))
            && self.comparison.as_ref().is_none_or(Comparison::is_empty);
        let losses = if let Some(Arrival::Lost(losses)) = arrival { Some(losses) } else { None };
        if let (Some(losses), Mistake::Lacks(words)) = (&losses, &self.lab.mistake) {
            is_replaced &= parts::has_words(&self.chat, words) && !losses.has_words(&self.chat, words);
        }
        if let Some(losses) = &losses {
            self.say(Progress::Found(&losses.describe(&self.chat)));
        } else if self.has_arrived {
            self.say(Progress::Found(everything_arrived(
                &self.chat,
                self.engine.cannot_render(&self.chat).is_none(),
            )));
        }
        if self.is_fine() {
            if self.has_arrived {
                self.rule_out(everything_arrived(
                    &self.chat,
                    self.engine.cannot_render(&self.chat).is_none(),
                ));
            }
            return losses.map_or(Ok(()), |losses| self.report_loss(&losses));
        }
        if losses.is_none() && !self.lab.is_numbered && self.copies_old_name()? {
            return Ok(());
        }
        let Some(is_back) = is_back.map_or_else(|| self.repeat_or_explain(), |is_back| Ok(Some(is_back)))?
        else {
            return Ok(());
        };
        if !is_back && self.is_order_ignored()? {
            return Ok(());
        }
        if !is_back {
            // A model that is undecided without a text may be so because it never read it.
            if let Some(losses) = losses
                && !self.is_expected_in_any(&losses)?
            {
                if self.lab.mistake == Mistake::NoTool {
                    return self.report_loss(&losses);
                }
                self.result.also.push(losses.describe(&self.chat));
            }
            return Ok(());
        }
        if self.is_stored()? || self.loses_letters()? {
            return Ok(());
        }
        self.trace(losses.is_some() && (!is_changed || is_long(&self.chat)))?;
        is_changed |= matches!(self.reading, Reading::Differs(_));
        self.has_arrived &= !matches!(self.reading, Reading::Differs(_));
        if self.is_changed_on_the_way_back()? {
            return Ok(());
        }
        match &losses {
            Some(losses) if self.deliver(losses)? => return Ok(()),
            None if self.has_arrived => {
                self.rule_out(everything_arrived(&self.chat, self.engine.cannot_render(&self.chat).is_none()))
            }
            _ => {}
        }
        if self.mend_prompt(losses.is_some())? || self.show_unread_texts()? {
            return Ok(());
        }
        if self.is_order_ignored()? || self.restore_tools()? || self.offer_expected_tool(false)? {
            return Ok(());
        }
        if let (Mistake::Lacks(name), None) = (&self.lab.mistake, &self.listed_tool) {
            self.listed_tool = parts::listed_tool(&self.chat, name);
        }
        // Tools stand at the beginning, so a long conversation would be read again.
        if self.listed_tool.is_some() && !is_long(&self.chat) && self.offer_missing_tool()? {
            return Ok(());
        }
        if self.lab.mistake == Mistake::NoTool {
            _ = self.is_call_lost()? || self.is_known_already();
            return Ok(());
        }
        // Useful even if the time ends before a cause is found.
        if !self.is_copy
            && let Some(words) = self.absent_words()
        {
            self.rule_out(NOT_IN_REQUEST);
            self.note_silent_calls();
            self.is_unknown_name = self.is_name_unknown(&words);
            if self.restore_cut_text(&words)? {
                return Ok(());
            }
        }
        if self.has_lost_data()
            || self.restore_letters()?
            || self.fill_placeholder()?
            || self.has_no_question()
            || (!self.is_copy && self.is_question_wrong()?)
            || self.has_broken_link()
            || (!self.is_copy && self.is_error_misleading()?)
            || self.has_cut_result()
            || self.is_subject_cut()
            || self.has_cleared_results()
            || (is_long(&self.chat) && self.restore_history()?)
            || (is_long(&self.chat) && self.search_first_time()?)
            // Everything that follows can make the server read the whole conversation again.
            || self.search_short_copy()?
            || self.is_expected_tool_unsent()
            || self.has_empty_part()?
            || self.look_first()?
            || self.correct_form()?
            || self.says_otherwise()?
            || self.is_never_sent()
            || (!is_long(&self.chat) && self.search_first_time()?)
        {
            return Ok(());
        }
        // A copy with the same mistake has the same cause, so nothing that did not help there has to be tried again.
        let area = if self.is_known_from_copy { None } else { Some(self.find_area()?) };
        let is_found = match area {
            // Only the whole conversation has the thoughts of earlier answers.
            None => self.restore_thoughts()? || self.take_out_thoughts()?,
            Some(area) => match area {
                Area::Way => self.search_way((is_replaced, is_changed), true)? || self.blame_way()?,
                Area::Content => {
                    // Models of one family can have other forms for tools, and then nothing is good on the second way.
                    self.search_content()? || {
                        self.has_tried_form = true;
                        !self.chat.tools.is_empty() && self.search_way((is_replaced, is_changed), false)?
                    }
                }
                Area::Unknown => self.search_everywhere((is_replaced, is_changed))?,
            },
        };
        if is_found || self.is_copy || self.offer_expected_tool(true)? || self.answers_without_tools()? {
            return Ok(());
        }
        self.note_undescribed_fields();
        let knows = knows_simple_things(&self.lab)?;
        if knows != Some(false) {
            self.say_it_elsewhere()?;
            if self.helps.is_none() {
                self.try_alone()?;
            }
        }
        if knows == Some(false) {
            self.blame_whole_model();
            return Ok(());
        }
        if knows == Some(true) {
            self.rule_out("The model works on this server: it answers simple questions.");
        }
        if self.has_cleared_subject() {
            return Ok(());
        }
        // This is the result unless a larger model shows more. If that one fails or takes too long, nothing is lost.
        self.say_what_is_left();
        self.has_empty_result();
        self.note_thoughts();
        _ = self.try_larger_model();
        Ok(())
    }

    /// Whether the expected tool is only named in a list, in a conversation that is too long to try it.
    fn is_expected_tool_unsent(&mut self) -> bool {
        let is_unsent = self.listed_tool.is_some() && !self.is_copy && is_long(&self.chat);
        if is_unsent {
            self.blame_unsent_tool(
                "The conversation is long, so culp did not try what the model does with it.",
            );
        }
        is_unsent
    }

    /// A model can only guess what belongs into a field that nobody explains, such as the unit of a number.
    fn note_undescribed_fields(&mut self) {
        const NAMED: usize = 4;
        let calls = self.lab.recorded.iter().flat_map(|answer| &answer.calls);
        let found = calls.into_iter().find_map(|call| {
            let tool = self.chat.tools.iter().find(|tool| tool_name(tool) == Some(call.name.as_str()))?;
            let fields = tool.pointer("/function/parameters/properties")?.as_object()?;
            let is_silent = |schema: &Value| {
                let says = schema.get("description").and_then(Value::as_str).unwrap_or_default();
                says.trim().is_empty() && schema.get("enum").is_none()
            };
            let names: Vec<_> = fields.iter().filter(|(_, schema)| is_silent(schema)).collect();
            let names: Vec<_> = names.into_iter().map(|(name, _)| clean(name, 60)).take(NAMED).collect();
            (!names.is_empty()).then(|| (clean(&call.name, 60), names))
        });
        if let Some((tool, fields)) = found
            && matches!(self.lab.mistake, Mistake::Lacks(_) | Mistake::Contains(_))
        {
            self.result.also.push(format!(
                "The definition of {tool} does not say what belongs into {}. So the model has to guess, for example the unit \
                 of a number.",
                parts::joined(&fields)
            ));
        }
    }

    /// Whether the model fails at what every model can do, however small it is.
    pub(super) fn is_broken(&mut self) -> Result<bool, Failure> {
        let is_broken = knows_simple_things(&self.lab)? == Some(false);
        if is_broken {
            self.blame_whole_model();
        }
        Ok(is_broken)
    }

    fn blame_whole_model(&mut self) {
        self.blame_server(
            "The model cannot answer even the simplest questions on this server.",
            "The file of the model is damaged, or the server runs it with settings that do not suit it.",
        );
    }

    /// Whether another model on the same server gives a good answer. Only that shows that it is about the model.
    fn try_larger_model(&mut self) -> Result<bool, Failure> {
        let own = self.engine.larger_model()?;
        let is_from_list = own.is_none();
        let other = if is_from_list { self.larger_in_list()? } else { own };
        let Some(other) = other else { return Ok(false) };
        let mut chat = self.chat.clone();
        chat.extra.insert("model".to_owned(), other.clone().into());
        let name = model_name(&other);
        let change = format!("With {name}, a larger model that the server also has");
        // It may not know tools, not fit into memory or not be for conversations at all.
        self.say(Progress::Step(&format!("loading {name}, a larger model on this server")));
        if self.lab.answer(&chat, 1)?.refusal.is_some() {
            return Ok(false);
        }
        if !self.lab.may_help(&chat, &change)? {
            self.rule_out(&format!("{name}, a larger model on this server, makes the same mistake."));
            return Ok(false);
        }
        let counts = self.lab.count(&chat, &change)?;
        if !self.judge(change, counts)? {
            return Ok(false);
        }
        let asked = self.turn.model().filter(|asked| is_from_list && size_in_name(asked).is_none());
        if let Some(asked) = asked {
            let asked = clean(asked, 60);
            self.conclude(
                CauseKind::OtherModel,
                format!(
                    "Your app asks for \"{asked}\" and so leaves the choice of the model to the server. The one that it takes \
                     for this request is too small. {name}, which the server also offers, gives a good answer."
                ),
                advice(
                    FixKind::Model,
                    &format!("Let the app ask for {name} by its name, or change the rule by which the server chooses."),
                    true,
                ),
            );
            return Ok(true);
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

    /// The next larger model in the list of a server or of a program in front of several, as far as the names say their size.
    /// If the app asks for a name without one, such as "auto", it is the largest.
    fn larger_in_list(&self) -> Result<Option<String>, Failure> {
        let Some(asked) = self.turn.model() else { return Ok(None) };
        let reply = self.lab.transport.send(&Request::get("/v1/models"))?;
        let list = if reply.is_success() { reply.json() } else { None };
        let list = list.as_ref().and_then(|list| list.get("data")?.as_array()).into_iter().flatten();
        let names: Vec<&str> = list.filter_map(|model| model.get("id")?.as_str()).collect();
        let sizes = names.iter().filter_map(|name| Some((size_in_name(name)?, *name)));
        let found = match size_in_name(asked) {
            Some(size) => sizes.filter(|(other, _)| *other > size + size / 2).min(),
            None if names.contains(&asked) => sizes.max(),
            None => None,
        };
        Ok(found.map(|(_, name)| name.to_owned()))
    }

    /// Names no cause, because everything that was tried left the mistake in place. That does not prove that it is the
    /// model: something that affects every request looks the same.
    fn say_what_is_left(&mut self) {
        /// Whether these words are a number that somebody once gave to a thing, such as "P-4417". Nobody can work it out.
        fn is_code(words: &str) -> bool {
            let is_number = |part: &str| part.len() > 2 && part.chars().all(|letter| letter.is_ascii_digit());
            let parts = || words.split('-');
            !words.contains(char::is_whitespace)
                && parts().any(is_number)
                && parts().any(|part| part.contains(char::is_alphabetic))
        }

        let mut is_absent = false;
        if let Mistake::Lacks(words) = &self.lab.mistake
            && !parts::has_words(&self.chat, words)
        {
            // With tools, the model could have looked for it.
            let can_ask = !self.chat.tools.is_empty()
                && self.lab.recorded.as_ref().is_some_and(|answer| answer.calls.is_empty());
            let is_unknown = is_code(words) && !can_ask && !has_images(&self.chat.messages);
            is_absent = true;
            self.rule_out(NOT_IN_REQUEST);
            if is_unknown {
                self.conclude(
                    CauseKind::Conversation,
                    "Nothing in the request says what you expected, so the model has no way to know it."
                        .to_owned(),
                    advice(
                        FixKind::Request,
                        "Put it into the request, or give the model a tool that looks it up.",
                        false,
                    ),
                );
                return;
            }
        }
        // Something that affects every request looks the same as a model that is too weak, so this is a way to find out.
        let text = match self.engine.quantization().filter(|name| is_very_small(name)) {
            Some(name) => format!(
                "Send the same request to the same model with its numbers stored more exactly, such as Q4_K_M. This one is \
                 stored as {}, which keeps very little of them. If the answer is still wrong, the reason is another one.",
                crate::text::clean(name, 20)
            ),
            None if is_absent => {
                "Look whether your app should have sent what you expected. It is nowhere in the request. If the model can \
                 work it out or has to know it, send the same request to a larger model. If its answer is good, this step \
                 is too hard for the model that you use."
                    .to_owned()
            }
            None => "Send the same request to a larger model. If its answer is good, this step is too hard for the model \
                     that you use. If it is wrong too, the fault is somewhere else."
                .to_owned(),
        };
        self.result.fix = self.helps.take().or_else(|| Some(advice(FixKind::Model, &text, false)));
    }

    /// Remembers a change with which the mistake is gone, although that does not show why it is made.
    pub(super) fn suggest(&mut self, kind: FixKind, text: &str) {
        self.helps.get_or_insert_with(|| advice(kind, text, true));
    }

    /// The model that the app asks for, and the size of the one that answers, if that is much smaller. Servers with one
    /// model take every name.
    fn other_model(&self) -> Option<(String, u64)> {
        let name = self.turn.model()?;
        let actual = self.engine.parameters()?;
        // Names round the size, and some count only a part of the model.
        (actual < size_in_name(name)? / 2).then(|| (model_name(name), actual))
    }

    fn is_smaller_model(&mut self) -> bool {
        let Some((name, actual)) = self.other_model() else { return false };
        self.conclude(
            CauseKind::OtherModel,
            format!(
                "Your app asks for {name}, but the server answers with a much smaller model, which has {} billion \
                 parameters. No setting and no change on the way to the model explains the mistake.",
                billions(actual)
            ),
            advice(
                FixKind::Model,
                "Start the server with the model that the app asks for. A server with one model takes every name.",
                false,
            ),
        );
        // The other model was not tried.
        self.is_only_likely();
        true
    }

    /// Blames the server or the file for a model that fails at what every model can do. `sign` says at what, and `reason`
    /// what is usually behind it.
    fn blame_server(&mut self, sign: &str, reason: &str) {
        let (reason, fix) = match self.engine.quantization().filter(|name| is_very_small(name)) {
            Some(name) => {
                let reason = format!(
                    "Its numbers are stored as {}, which keeps very little of them. That is probably the reason.",
                    crate::text::clean(name, 20)
                );
                let fix = "Use the same model with its numbers stored more exactly, such as Q4_K_M.";
                (reason, advice(FixKind::Model, fix, false))
            }
            None => (reason.to_owned(), self.engine.fix(&Remedy::RestoreModel)),
        };
        self.conclude(CauseKind::Broken, format!("{sign} {reason}"), fix);
    }

    fn is_very_small(&self) -> bool {
        self.engine.quantization().is_some_and(is_very_small)
    }

    /// Whether the server loses letters or blanks when it splits a text into tokens, before the model sees any of them.
    fn loses_letters(&mut self) -> Result<bool, Failure> {
        /// Plain letters, which no tokenizer has a reason to change.
        const SAMPLE: &str = "Row 4 x 60  has 31 boxes, 75 cents each.\nThe next row is empty.";
        if self.is_copy || self.is_repeated {
            return Ok(false);
        }
        let Some(text) = self.engine.round_trip(SAMPLE)? else { return Ok(false) };
        if text.trim() == SAMPLE || text.trim().is_empty() {
            return Ok(false);
        }
        let blanks = |text: &str| text.chars().filter(|letter| letter.is_whitespace()).count();
        let letters = |text: &str| text.split_whitespace().collect::<String>();
        let what = if letters(&text) == letters(SAMPLE) && blanks(&text) < blanks(SAMPLE) {
            "blanks and line breaks are gone, so words and numbers run together"
        } else {
            "it is another text afterwards"
        };
        self.conclude(
            CauseKind::Broken,
            format!(
                "The server splits texts into tokens in the wrong way for this model. If it takes a simple sentence apart \
                 and puts it together again, {what}. So the model does not read what the app sent."
            ),
            advice(
                FixKind::Model,
                "Start the server without --override-kv for the tokenizer. If it has no such option, the file of the \
                 model names the wrong tokenizer: download the model from another publisher, or convert it again with a \
                 new version of llama.cpp.",
                true,
            ),
        );
        self.is_only_likely();
        Ok(true)
    }

    /// Whether the model loses track of what it reads. Then every shorter request looks like a correction.
    pub(super) fn is_damaged(&mut self) -> Result<bool, Failure> {
        let remembers = match self.remembers {
            Some(remembers) => remembers,
            None => remembers_long_text(&self.lab, self.engine)?,
        };
        self.remembers = Some(remembers);
        match remembers {
            Some(false) => self.blame_server(
                "The model loses track of longer texts on this server: it failed twice to repeat a long list of \
                 words, which healthy models can do even when they are very small.",
                "Either the file of the model is damaged, such as after a download that broke off, or the server runs it \
                 with a setting that does the same.",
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
    pub(super) fn is_fine(&self) -> bool {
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
        let kind = delivery.as_ref().map_or(losses.kind(&self.chat), |delivery| delivery.kind);
        self.result.also.clear();
        let summary = delivery.as_ref().and_then(|delivery| delivery.summary.clone());
        let summary = summary.unwrap_or_else(|| losses.describe(&self.chat));
        self.result.cause = Some(Cause::new(kind, summary));
        self.result.fix = Some(match delivery {
            Some(delivery) => {
                self.result.corrected_template = delivery.template;
                delivery.fix
            }
            None => losses.advice(self.engine, &self.chat),
        });
        Ok(())
    }

    /// Whether the server only fails because the answer ends too early, such as in the middle of a call that it cannot read
    /// then.
    fn fails_at_limit(&mut self) -> Result<bool, Failure> {
        const CONTROLS: u32 = 2;
        let settings = parts::settings(&self.chat);
        let limit = |unit: &Unit| parts::limit(&self.chat, std::slice::from_ref(unit));
        let limits: Vec<_> = settings.into_iter().filter(|unit| limit(unit).is_some()).collect();
        let Some(least) = limits.iter().filter_map(limit).min() else { return Ok(false) };
        let chat = parts::without(&self.chat, &limits);
        let before = self.lab.allow(MOST_TOKENS);
        let mut is_reason = true;
        for (chat, is_expected) in [(self.chat.clone(), true), (chat, false)] {
            let mut mistakes = 0;
            for seed in 1..=CONTROLS {
                mistakes += u32::from(self.lab.answer(&chat, seed)?.refusal.is_some());
            }
            let change = if is_expected {
                "As your app sent it"
            } else {
                "Without the limit for the length of the answer"
            };
            self.note(change, (mistakes, CONTROLS));
            is_reason &= mistakes == if is_expected { CONTROLS } else { 0 };
            if !is_reason {
                break;
            }
        }
        self.lab.allow(before);
        if is_reason {
            let summary = format!(
                "The answer was cut off at {least} tokens, the limit that the app sets. The server could not read what \
                 there was of it, and sent an error."
            );
            let fix = "Raise the limit for the length of an answer in the settings of the app.";
            self.conclude(CauseKind::Settings, summary, advice(FixKind::Request, fix, true));
            self.is_only_likely();
        }
        Ok(is_reason)
    }

    /// Whether the name of the tool in a call stands for the value of an argument. Then the server has read the call wrongly,
    /// and leaving out that value would only hide it.
    pub(super) fn has_mixed_up_name(&mut self) -> Result<bool, Failure> {
        let Some(recorded) = self.lab.recorded.as_ref().filter(|_| !self.chat.tools.is_empty()) else {
            return Ok(false);
        };
        let is_value = |call: &&Call| {
            let arguments = serde_json::from_str::<Value>(&call.arguments).unwrap_or_default();
            arguments.as_object().is_some_and(|fields| fields.values().any(|value| *value == *call.name))
        };
        let mut unknown = recorded.calls.iter().filter(|call| !is_tool(&self.chat, &call.name));
        let Some(name) = unknown.find(is_value).map(|call| call.name.clone()) else { return Ok(false) };
        if self.compare_with_written()? {
            return Ok(true);
        }
        self.conclude(
            CauseKind::AnswerChanged,
            format!(
                "In this call, {} is the name of the tool and also the value of an argument. So the server probably read \
                 the call wrongly, and the model wrote another name.",
                clean(&name, 60)
            ),
            advice(
                FixKind::Option,
                "Try a newer version of the server, or another parser for tool calls. If you cannot, give the argument \
                 another name than \"name\" in the tools of your app.",
                false,
            ),
        );
        self.is_only_likely();
        Ok(true)
    }

    pub(super) fn find_mistake(&mut self) -> Result<ModelAnswer, Failure> {
        let recorded = match self.recorded.take() {
            // Other programs that write sessions may leave out the reason of a refusal.
            Some(answer) if answer.status >= 400 && answer.refusal.is_none() => {
                let again = self.lab.answer(&self.chat, 0)?;
                let refusal = Some(again.refusal.clone().unwrap_or_default());
                ModelAnswer { refusal, ..answer }
            }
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
            // The marks of a call are not what is wrong with it.
            (Some(words), None) if CALL_MARKS.iter().any(|mark| words.trim().starts_with(mark)) => {
                match Mistake::in_answer(&recorded, &self.chat) {
                    Mistake::CallWithoutTools => Mistake::CallWithoutTools,
                    _ => Mistake::unwanted(words, Some(&recorded), &self.chat),
                }
            }
            (Some(words), None) => Mistake::unwanted(words, Some(&recorded), &self.chat),
            // Words that are there, but in a call that arrived as text, are not what is wrong.
            (_, Some(words)) => match Mistake::in_answer(&recorded, &self.chat) {
                mistake if mistake.is_certain() && contains(&recorded, words) => mistake,
                // With a tool that does not exist, the agent never gets to the words that would come after its call.
                mistake @ Mistake::UnknownTool(_)
                    if !is_tool(&self.chat, words) && !parts::has_words(&self.chat, words) =>
                {
                    mistake
                }
                _ => Mistake::Lacks(words.clone()),
            },
            (None, None) => Mistake::in_answer(&recorded, &self.chat),
        };
        self.lab.recorded = Some(recorded.clone());
        if let Mistake::Lacks(words) = &self.lab.mistake {
            self.data = lines_of_data(&self.chat, words);
            self.outdated = outdated_lines(&self.chat, words);
        }
        self.tell_mistake(&recorded);
        Ok(recorded)
    }

    pub(super) fn tell_mistake(&mut self, recorded: &ModelAnswer) {
        let mistake = &self.lab.mistake;
        self.result.mistake = (!self.is_fine()).then(|| MistakeInfo {
            id: mistake.id().to_owned(),
            summary: mistake.describe_without_words(recorded, &self.chat),
            detail: Some(mistake.describe_in(recorded, &self.chat)),
        });
    }

    /// Whether the answer ended because there was no more room for it. Leaving out any text would give it more room.
    fn has_filled_context(&mut self, recorded: &ModelAnswer) -> Result<bool, Failure> {
        /// Enough for most answers that come to an end.
        const MANY: u64 = 1024;
        /// With so little room, hardly any answer has a place.
        const LITTLE: u64 = 512;
        let (true, Some(prompt), Ok(context)) =
            (recorded.is_cut_off, recorded.prompt_tokens, self.engine.context())
        else {
            return Ok(false);
        };
        let all: Vec<_> = parts::settings(&self.chat);
        let limit = all.iter().find_map(|unit| parts::limit(&self.chat, std::slice::from_ref(unit)));
        let own = self.chat.own_context().unwrap_or(context.per_slot);
        let room = own.saturating_sub(prompt);
        // Much shorter answers were ended by something else. If nobody knows how long it was, a prompt that takes most of
        // the context says enough.
        let is_long = written_tokens(recorded) + 16 >= room || (recorded.pace.is_none() && room < own / 4);
        if limit.is_some_and(|limit| limit < room) || !is_long {
            return Ok(false);
        }
        // A model that does not stop fills every context, and a larger one only makes its answer longer.
        let is_in_circles = goes_in_circles(&recorded.text);
        if room >= LITTLE && (self.never_stops()? || is_in_circles) {
            if self.lab.mistake == Mistake::NoTool {
                self.lab.mistake = Mistake::CutOff;
                self.tell_mistake(recorded);
            }
            // It stops after a short answer, so something in this request makes it go on.
            self.lab.allow(MANY);
            return Ok(self.result.cause.is_some());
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
        if room >= LITTLE || recorded.pace.is_none() {
            self.is_only_likely();
        }
        Ok(true)
    }

    pub(super) fn rule_out(&mut self, what: &str) {
        if !self.result.ruled_out.iter().any(|one| one == what) {
            self.result.ruled_out.push(what.to_owned());
        }
    }

    pub(super) fn stays_without(&mut self, what: &str) {
        self.rule_out(&format!("The mistake stays without {what}."));
    }

    pub(super) fn note(&mut self, change: &str, (mistakes, answers): (u32, u32)) {
        self.result.trials.push(Trial { change: change.to_owned(), answers, mistakes });
    }

    pub(super) fn conclude(&mut self, kind: CauseKind, summary: String, fix: Fix) {
        self.result.cause = Some(Cause::new(kind, summary));
        self.result.fix = Some(fix);
    }

    /// The same as `repeat`, but nothing if the server refuses the request now and that explains the mistake.
    fn repeat_or_explain(&mut self) -> Result<Option<bool>, Failure> {
        let failure = match self.repeat() {
            Ok(is_back) => return Ok(Some(is_back)),
            Err(failure) => failure,
        };
        // Newer versions of a server refuse a long conversation that older ones cut off.
        let refused = self.lab.refused.take();
        if !refused.is_some_and(|answer| explain_length(self.engine, &answer, self.result)) {
            return Err(failure);
        }
        self.result.also.push(
            "The server refuses this request now. It answered when the session was recorded, probably without the parts \
             that did not fit."
                .to_owned(),
        );
        Ok(None)
    }

    /// Whether the model wrote clearly more than the app received when it made the mistake again.
    fn is_answer_too_short(&self) -> Result<bool, Failure> {
        /// For the marks around a call and at the end.
        const MARKS: u64 = 16;
        let Some(answer) = self.repeated.clone() else { return Ok(false) };
        let Some(written) = answer.written_tokens.filter(|_| !answer.is_cut_off) else { return Ok(false) };
        let calls = answer.calls.iter().map(|call| format!("{} {}", call.name, call.arguments));
        let received = calls.chain([answer.text, answer.reasoning]).collect::<Vec<_>>().join("\n");
        let received = self.engine.count(&received)?;
        Ok(received.is_some_and(|received| written > received + received / 2 + MARKS))
    }

    /// Sends the request as it was. Returns whether the mistake comes up often enough to look for its cause.
    pub(super) fn repeat(&mut self) -> Result<bool, Failure> {
        const EXACT: &str = "As your app sent it";
        let mut exact = (0, 0);
        if !self.lab.varies && !self.lab.is_numbered {
            // Copies of one answer say nothing about chance, so two of them are enough.
            exact = self.ask_again(EXACT, 2, 2)?;
            // Stored answers have the same name, and are looked at later.
            self.lab.varies = exact.0 == 0 || self.lab.only_id().is_none();
            if self.lab.varies {
                self.note(EXACT, exact);
            }
        }
        let runs = self.lab.runs;
        let change = if self.lab.is_numbered {
            "With another number after the last message each time"
        } else if self.lab.varies {
            "The same, with other harmless words at the end each time"
        } else {
            EXACT
        };
        self.lab.before = self.ask_again(change, runs, runs * 2)?;
        self.note(change, self.lab.before);
        // A change gets more attempts if it needs them.
        if is_fewer(self.lab.before, (0, self.lab.most())) {
            return Ok(true);
        }
        let mut is_tipped = false;
        if exact.0 > 0 && exact.0 == exact.1 {
            // Now it matters whether the exact request is different, and two answers cannot tell.
            let (mistakes, are_same) = self.ask_exactly()?;
            exact = (exact.0 + mistakes, exact.1 + MORE);
            if are_same && mistakes == MORE && self.is_stored_without_a_name()? {
                return Ok(false);
            }
            is_tipped = is_fewer(exact, self.lab.before);
        }
        self.blame_chance(exact.0 + self.lab.before.0, is_tipped);
        Ok(false)
    }

    /// Sends exactly the request of the app a few more times. Returns how many answers were wrong, and whether all of them
    /// were the same.
    pub(super) fn ask_exactly(&mut self) -> Result<(u32, bool), Failure> {
        const CHANGE: &str = "As your app sent it, more often";
        self.lab.said.take();
        self.say(Progress::Trying(CHANGE));
        let varies = std::mem::replace(&mut self.lab.varies, false);
        let mut mistakes = 0;
        for seed in 1..=MORE {
            let is_wrong = self.lab.fails(&self.chat, EXACT_SEEDS + seed)?;
            self.say(Progress::Answer { is_wrong });
            mistakes += u32::from(is_wrong);
        }
        self.lab.varies = varies;
        self.note(CHANGE, (mistakes, MORE));
        Ok((mistakes, self.lab.has_said_the_same()))
    }

    /// Whether something gives a whole answer although only its first token was asked for.
    fn ignores_the_length(&self) -> Result<bool, Failure> {
        /// Letters that no single token has.
        const LONG: usize = 16;
        let answer = self.lab.shortest_answer(&self.chat)?;
        Ok(!answer.calls.is_empty() || answer.text.trim().chars().count() > LONG)
    }

    /// Whether the same wrong answer comes to the same request although the model would write another one.
    fn is_stored_without_a_name(&mut self) -> Result<bool, Failure> {
        let writes_it_itself = self.writes_it_itself()?;
        let is_kept = match writes_it_itself {
            // The model can also do better with what this request loses on its way.
            Some(writes) => self.has_arrived && !writes,
            // At a temperature like this, answers differ unless something keeps them.
            // A short answer or a call is often the same without any store.
            None => {
                !self.lab.is_steady(&self.chat)
                    && self.ignores_the_length()?
                    && !self.lab.is_deterministic(&self.chat)?
            }
        };
        if is_kept {
            self.conclude(CauseKind::Stored, STORED.to_owned(), advice(FixKind::Option, NO_STORE, false));
            // Without a name, nothing shows that it is the same answer.
            self.is_only_likely();
        }
        Ok(is_kept)
    }

    /// Counts the wrong answers to the request as it was. A mistake that is not made every time needs up to `most`
    /// answers before a difference means something.
    fn ask_again(&mut self, change: &str, runs: u32, most: u32) -> Result<(u32, u32), Failure> {
        /// Tokens that are enough for most models that think before they answer.
        const MUCH: u64 = 4096;
        self.lab.seeds.clear();
        self.lab.said.take();
        let mut mistakes = 0;
        let mut done = 0;
        self.say(Progress::Trying(change));
        while done < most && (done == 0 || (mistakes > 0 && !is_fewer((mistakes, done), (0, done)))) {
            for seed in done + 1..=done + runs {
                let mut answer = self.lab.answer(&self.chat, seed)?;
                if !self.has_room && self.lab.was_too_short(&self.chat, &answer) {
                    self.has_room = true;
                    // The recorded answer can be shorter than what the model usually thinks.
                    let before = self.lab.allow(MUCH);
                    answer = self.lab.answer(&self.chat, seed)?;
                    if answer.is_cut_off {
                        self.lab.allow(before);
                    }
                }
                self.lab.check_accepted(&answer)?;
                let is_wrong = !self.lab.mistake.is_corrected_by(&answer, &self.chat);
                self.say(Progress::Answer { is_wrong });
                if is_wrong {
                    mistakes += 1;
                    self.lab.seeds.push(seed);
                    self.repeated = Some(answer);
                }
            }
            done += runs;
        }
        Ok((mistakes, done))
    }

    /// `mistakes` is how often the mistake came again, and `is_tipped` whether harmless words end it.
    fn blame_chance(&mut self, mistakes: u32, is_tipped: bool) {
        if self.lab.mistake == Mistake::NoTool {
            // Often a tool and words are both fine, so doing either is no mistake.
            self.result.also.push(
                "The model answered without a tool here, but uses one in other answers to the same request. If it should \
                 always use one, name the tool with --expected, and culp looks for the cause."
                    .to_owned(),
            );
            self.is_known = true;
            return;
        }
        let is_steady = self.lab.is_steady(&self.chat);
        let summary = if mistakes == 0 && is_steady {
            "The same request gets a good answer now, although your app always asks for the likeliest one. Either \
             something on the server has changed since then, or the model is so undecided here that the smallest \
             difference in its calculation matters."
        } else if is_steady {
            "The model is unsure between good and wrong answers here. Your app always asks for the likeliest one, and \
             that happens to be wrong."
        } else if mistakes == 0 {
            "The same request did not lead to the mistake again. A model picks its words partly by chance, and this was \
             bad luck."
        } else if is_tipped {
            "The model is undecided here: a word of thanks or a line at the end makes the difference. So no single part of \
             the request is to blame."
        } else {
            "The same request leads to the mistake only sometimes. A model picks its words partly by chance, and is \
             unsure here."
        };
        let fix = if is_steady || is_tipped {
            advice(FixKind::Request, "Say in the last message more exactly what to do.", false)
        } else {
            let text = "A lower temperature makes the model choose the likeliest answer more often.";
            let command = Some("\"temperature\": 0.2".to_owned());
            Fix { command, ..advice(FixKind::Request, text, false) }
        };
        self.conclude(CauseKind::Chance, summary.to_owned(), fix);
    }

    /// Whether other seeds and other questions still get the first answer.
    pub(super) fn is_stored(&mut self) -> Result<bool, Failure> {
        let Some(id) = self.lab.only_id() else { return Ok(false) };
        self.lab.ids.take();
        // Some servers give every answer the same name.
        knows_simple_things(&self.lab)?;
        if self.lab.ids.take().first() == Some(&Some(id)) {
            // Then the attempts had nothing that made them differ.
            self.lab.varies = true;
            return Ok(!self.repeat()?);
        }
        let was_given_before = self.earlier.iter().any(|turn| {
            let is_same = |answer: &ModelAnswer, other: &ModelAnswer| {
                (&answer.text, &answer.calls) == (&other.text, &other.calls)
            };
            let answers = turn.answer.as_ref().zip(self.turn.answer.as_ref());
            turn.chat().messages != self.chat.messages
                && answers.is_some_and(|(one, other)| is_same(one, other))
        });
        let is_old = was_given_before || matches!(self.lab.mistake, Mistake::Repeated(_));
        if !is_old && self.writes_it_itself()? == Some(true) {
            return self.look_behind_store();
        }
        let change = "With a number after the last message, for which no answer can be stored";
        let counts =
            self.lab.count_with(change, |seed| self.lab.fails(&Lab::numbered(&self.chat, seed), seed))?;
        let summary = if is_old {
            "The model was not asked. Something between your app and the model stores answers, and gave an old one, \
             although the conversation had gone on."
        } else {
            STORED
        };
        if !self.judge(change.to_owned(), counts)? {
            if !is_old {
                return self.look_behind_store();
            }
            self.result.also.push(format!("{summary} Without that, there was no clear difference."));
            return Ok(false);
        }
        self.conclude(CauseKind::Stored, summary.to_owned(), advice(FixKind::Option, NO_STORE, false));
        Ok(true)
    }

    /// Whether the model gives the wrong answer if it is asked without the chat API, where nothing is stored. Nothing if the
    /// server cannot be asked like that. An undecided model gives a good answer now and then, so one good answer does not
    /// say no.
    fn writes_it_itself(&self) -> Result<Option<bool>, Failure> {
        let Some(is_fine) = self.judge_of_text() else { return Ok(None) };
        if self.engine.cannot_render(&self.chat).is_some() {
            return Ok(None);
        }
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(None) };
        for seed in 1..=4 {
            if self.writes_badly_as_it_is(&prompt, seed, &is_fine)? {
                return Ok(Some(true));
            }
        }
        Ok(Some(false))
    }

    /// Goes on with requests that get no stored answer.
    fn look_behind_store(&mut self) -> Result<bool, Failure> {
        self.result.also.push(
            "Something between your app and the model stores answers and gives the same one to the same request. So every \
             attempt had another number after the last message."
                .to_owned(),
        );
        self.lab.is_numbered = true;
        Ok(!self.repeat()?)
    }

    /// Whether the answer is good if the server sends it as a whole. Reading a tool call while it is being written is where
    /// servers make the most mistakes.
    pub(super) fn is_spoiled_in_pieces(&mut self) -> Result<bool, Failure> {
        if !self.lab.streams {
            return Ok(false);
        }
        let change = "With the answer in one piece instead of a stream";
        self.lab.streams = false;
        // The request is the same, so an answer of another length is still an answer to it.
        let takes_any_form = std::mem::replace(&mut self.lab.takes_any_form, true);
        let whole = self.lab.answer(&self.chat, 1);
        let counts = self
            .lab
            .may_help(&self.chat, change)
            .and_then(|helps| helps.then(|| self.lab.count(&self.chat, change)).transpose());
        self.lab.streams = true;
        self.lab.takes_any_form = takes_any_form;
        let Some(counts) = counts? else { return Ok(false) };
        if !self.judge(change.to_owned(), counts)? {
            return Ok(false);
        }
        let has_thoughts = |answer: &ModelAnswer| !answer.reasoning.trim().is_empty();
        let mixes_thoughts =
            has_thoughts(&whole?) && self.lab.recorded.as_ref().is_some_and(|answer| !has_thoughts(answer));
        let what = if mixes_thoughts {
            "In the pieces, the thoughts of the model arrive as if they were part of the answer: the server, or a program \
             between it and your app, does not tell them apart."
        } else {
            "Then it arrives wrong: the server, or a program between it and your app, does not put them together right."
        };
        self.conclude(
            CauseKind::AnswerChanged,
            format!(
                "The answer is good if the server sends it in one piece. Your app asks for it in pieces, as a stream. {what}"
            ),
            advice(
                FixKind::Request,
                "Switch off streaming in the app, and look for a newer version of the server and of any program in \
                 between.",
                true,
            ),
        );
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
        if !self.judge(change.to_owned(), counts)? {
            return Ok(false);
        }
        self.conclude(CauseKind::NeverArrived, summary.to_owned(), advice(FixKind::Option, FILTER, false));
        Ok(true)
    }

    /// The expected words are in the request, but the prompt gets no longer with more letters there. So the server leaves out
    /// that part of the text, which it does not show. Nothing that the app says can explain the mistake then.
    fn is_withheld(&mut self) -> Result<bool, Failure> {
        let Mistake::Lacks(words) = &self.lab.mistake else { return Ok(false) };
        let messages = self.chat.messages.iter().enumerate();
        let place = messages.rev().filter(|(_, message)| role(message) != "assistant").find_map(
            |(index, message)| {
                let text = text_of(message)?;
                let line = text.lines().rfind(|line| mentions(line, words))?;
                // The marks around it can be why it was left out.
                Some((index, line.trim_matches(|letter: char| !letter.is_alphanumeric()).to_owned()))
            },
        );
        let Some((index, line)) = place else { return Ok(false) };
        let place = parts::name_of_message(&self.chat, index);
        let summary = format!(
            "What you expected is in {place}, but the model does not get it from there: the prompt gets no longer if more \
             stands in its place."
        );
        self.result.ruled_out.retain(|line| !line.starts_with("Everything that your app sent"));
        let mut chat = self.chat.clone();
        if let Some(last) = chat.messages.iter_mut().rfind(|message| role(message) == "user") {
            let text = text_of(last).unwrap_or_default();
            parts::set_text(last, &format!("{line}. {text}"));
        }
        let is_delivered = self
            .try_change(&chat, format!("With this line of {place} once more in front of the last message"))?;
        let text = "Look for a limit for the length of a message, or a filter, in the server and in any program between it \
                    and your app.";
        self.conclude(CauseKind::NeverArrived, summary, advice(FixKind::Option, text, false));
        if !is_delivered {
            self.is_only_likely();
        }
        Ok(true)
    }

    /// Whether these parts arrive as they are once a plain word takes the place of the one that was expected.
    fn is_expected_replaced(&self, changed: &[Unit]) -> Result<bool, Failure> {
        let Mistake::Lacks(words) = &self.lab.mistake else { return Ok(false) };
        let [Unit::Message(index) | Unit::Lines(index, ..)] = changed else { return Ok(false) };
        let Some(text) = self.chat.messages.get(*index).and_then(text_of) else { return Ok(false) };
        if !mentions(&text, words) {
            return Ok(false);
        }
        let messages = vec![json!({"role": "user", "content": text})];
        let chat = Chat { messages, tools: Vec::new(), ..self.chat.clone() };
        let plain = parts::with_other_words(&chat, words, "this");
        Ok(added_tokens(self.engine, &self.lab, &chat)?.is_some()
            && added_tokens(self.engine, &self.lab, &plain)?.is_none())
    }

    /// Gives the model what it never got. Returns whether that was the cause.
    fn deliver(&mut self, losses: &Losses) -> Result<bool, Failure> {
        self.say(Progress::Step("looking for a way to deliver what is missing"));
        let trials = self.result.trials.len();
        // A text that got lost from the middle of a message has another reason than a system prompt that is left out.
        if let Some(pieces) = losses.of_pieces() {
            let others = losses.except(&pieces);
            let is_only = others.is_none();
            if self.deliver_all(&pieces)? {
                self.result.quote = pieces.quote(&self.chat);
                self.result.also.extend(others.map(|others| others.describe(&self.chat)));
                return Ok(true);
            }
            if !is_only && self.deliver_all(losses)? {
                return Ok(true);
            }
        } else if self.deliver_all(losses)? {
            return Ok(true);
        }
        if self.is_expected_in(losses) {
            // The text is missing, but no experiment has shown that this is the reason.
            if let Some(cause) = self.result.cause.as_mut().filter(|_| self.result.trials.len() > trials) {
                cause.level = Level::Likely;
            }
            self.result.also.push(
                "With the missing text in another place, there was no clear difference. So something else can be wrong \
                 as well."
                    .to_owned(),
            );
            return Ok(true);
        }
        let what = losses.describe(&self.chat);
        let was_tried = self.result.trials.len() > trials;
        let effect = if was_tried { " Bringing it back made no clear difference." } else { "" };
        self.result.also.push(format!("{what}{effect}"));
        Ok(false)
    }

    /// The same, first for texts that got lost from the middle of a message, because these have another reason.
    fn is_expected_in_any(&mut self, losses: &Losses) -> Result<bool, Failure> {
        let pieces = losses.of_pieces().filter(|pieces| self.is_expected_in(pieces));
        if let Some(pieces) = &pieces {
            self.result.quote = pieces.quote(&self.chat);
            self.result.also.extend(losses.except(pieces).map(|others| others.describe(&self.chat)));
        } else if !self.is_expected_in(losses) {
            return Ok(false);
        }
        // The text arrives with this, but no answer has shown yet that this is enough.
        if let Some(delivery) = pieces.as_ref().unwrap_or(losses).delivery(self.engine, &self.chat)? {
            self.result.fix = Some(Fix { tried: false, ..delivery.fix });
            self.result.corrected_template = delivery.template;
        }
        Ok(true)
    }

    /// Whether what was expected stands in a text that got lost. Nobody can know what they never read, so this needs no
    /// experiment. There may be more that is wrong.
    fn is_expected_in(&mut self, losses: &Losses) -> bool {
        let Mistake::Lacks(words) = &self.lab.mistake else { return false };
        if is_tool(&self.chat, words) || !losses.has_words(&self.chat, words) {
            return false;
        }
        let summary = format!("{} What you expected is in there.", losses.describe(&self.chat));
        self.conclude(losses.kind(&self.chat), summary, losses.advice(self.engine, &self.chat));
        true
    }

    fn deliver_all(&mut self, losses: &Losses) -> Result<bool, Failure> {
        let Some(delivery) = losses.delivery(self.engine, &self.chat)? else {
            if self.deliver_tools(losses)? {
                return Ok(true);
            }
            return self.deliver_by_hand(losses);
        };
        let counts = self.lab.count_delivered(&delivery.chat, &delivery.change)?;
        if !self.judge(delivery.change, counts)? {
            return Ok(false);
        }
        let summary = delivery.summary.unwrap_or_else(|| losses.describe(&self.chat));
        self.conclude(delivery.kind, summary, delivery.fix);
        self.result.corrected_template = delivery.template;
        Ok(true)
    }

    /// Writes the missing texts into the last message, only to see whether they make the difference.
    fn deliver_by_hand(&mut self, losses: &Losses) -> Result<bool, Failure> {
        // An experiment would only cost time where the server reads for minutes.
        if is_long(&self.chat) && self.is_expected_in(losses) {
            self.is_only_likely();
            self.result.also.push(
                "The missing text was not tried in another place, because the conversation is long."
                    .to_owned(),
            );
            return Ok(true);
        }
        if let Some(chat) = into_last_message(&self.chat, &losses.texts(&self.chat)) {
            let change = "With the missing texts copied into the last message";
            // The person now seems to say something else, so another kind of answer proves nothing.
            let counts = self.lab.count(&chat, change)?;
            if self.judge(change.to_owned(), counts)? {
                let fix = losses.advice(self.engine, &self.chat);
                self.conclude(losses.kind(&self.chat), losses.describe(&self.chat), fix);
                return Ok(true);
            }
        }
        let lost: Vec<_> = losses.lost_tools().iter().filter_map(|tool| self.chat.tools.get(*tool)).collect();
        let is_expected = matches!(&self.lab.mistake, Mistake::Lacks(words)
            if lost.iter().any(|tool| tool_name(tool) == Some(words)));
        // After the result of a tool, a good answer can do without another call.
        let is_asked = self.chat.messages.last().is_some_and(|message| role(message) == "user");
        let speaks = is_asked && self.lab.recorded.as_ref().is_some_and(|answer| answer.calls.is_empty());
        let is_needed = is_expected || (!lost.is_empty() && lost.len() == self.chat.tools.len() && speaks);
        // This needs no experiment: nobody can call a tool that they never heard of.
        if is_needed {
            self.conclude(
                losses.kind(&self.chat),
                losses.describe(&self.chat),
                losses.advice(self.engine, &self.chat),
            );
            if !is_expected && self.lab.mistake != Mistake::NoTool {
                self.is_only_likely();
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// The mark in front of a call, if the app received the call without it.
    fn lost_mark(&self, prompt: &str) -> Result<Option<&'static str>, Failure> {
        let Some(recorded) =
            self.lab.recorded.as_ref().filter(|_| matches!(self.lab.mistake, Mistake::CallAsText(_)))
        else {
            return Ok(None);
        };
        let Ok(text) = self.engine.write(prompt, &self.lab.writing(&self.chat, 1, true))? else {
            return Ok(None);
        };
        let written = without_thoughts(prompt, &text).trim_start();
        // Servers leave out marks such as [TOOL_CALLS] and <|python_tag|> by themselves when they do not read calls.
        let is_text = |mark: &&str| !mark.starts_with(['[', '|']) && !mark.starts_with("<|");
        let mark = CALL_MARKS.into_iter().filter(is_text).find(|mark| written.starts_with(mark));
        Ok(mark.filter(|mark| !recorded.text.contains(mark) && !recorded.reasoning.contains(mark)))
    }

    /// Reads what the model writes before the server turns it into an answer.
    pub(super) fn compare_with_written(&mut self) -> Result<bool, Failure> {
        let Some(is_fine) = self.judge_of_text().or_else(|| self.judge_of_calls()) else { return Ok(false) };
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(false) };
        let added = added_tokens(self.engine, &self.lab, &self.chat)?;
        // A server does not put words into an answer except behind its end, but a program in between can put them into the
        // request.
        if added.is_none() && self.lab.mistake.unwanted_words().is_some() {
            return self.goes_on_after_end();
        }
        let change = "What the model wrote, before the server read it";
        let counts = self.lab.count_with(change, |seed| self.writes_badly(&prompt, seed, &is_fine))?;
        if self.is_unread.get() {
            return Ok(false);
        }
        if let Some(name) = self.dropped.take() {
            self.result.also.push(format!(
                "The model called {}, which is not one of the tools, and the server left out this call without telling \
                 your app.",
                clean(&name, 60)
            ));
        }
        if !is_fewer(self.lab.before, counts) {
            self.rule_out("The model itself wrote it like this, so the server did not change the answer.");
            return Ok(false);
        }
        if !self.judge(change.to_owned(), counts)? {
            return Ok(false);
        }
        let spot = if let Reading::Differs(spot) = &self.reading { Some(spot.clone()) } else { None };
        if added.is_some() || spot.is_some() {
            let spot = spot.flatten();
            let mut changed: Vec<_> = spot.iter().filter_map(|spot| spot.unit.clone()).collect();
            if spot.is_none() && added.is_some() {
                self.say(Progress::Step("looking for the text that is changed"));
                changed = self.find_changed_text()?.into_iter().collect();
                if changed.is_empty() {
                    changed = self.find_changed_messages()?;
                }
            }
            let place = (!changed.is_empty()).then(|| parts::names(&self.chat, &changed));
            self.result.quote = parts::quote(&self.chat, &changed);
            let verb = if added.is_some_and(|added| added < 0) { "shortens" } else { "changes" };
            let what = match (&spot, &place) {
                (Some(spot), _) => format!("the request {}", spot.name),
                (None, Some(place)) => place.clone(),
                (None, None) => "the request".to_owned(),
            };
            let amount = added.map_or_else(
                || "The model reads something else from there on".to_owned(),
                |added| {
                    let amount = if added > 0 { "more" } else { "fewer" };
                    format!("The model gets {} tokens {amount} than your app sent", added.unsigned_abs())
                },
            );
            let summary = format!(
                "Something between your app and the model server {verb} {what}. {amount}, and without that change it gives a \
                 good answer."
            );
            let text = "Look at the settings of the program between your app and the model server, or connect the app to \
                        the server itself.";
            let arrived = everything_arrived(&self.chat, self.engine.cannot_render(&self.chat).is_none());
            self.result.ruled_out.retain(|line| line != arrived);
            if self.is_expected_replaced(&changed)? {
                let summary = format!(
                    "Something between your app and the model server replaces what you expected in {}, so the model never \
                     sees it. Without that change, it gives a good answer.",
                    place.as_deref().unwrap_or("the request")
                );
                self.conclude(CauseKind::Added, summary, advice(FixKind::Option, FILTER, true));
                return Ok(true);
            }
            self.conclude(CauseKind::Added, summary, advice(FixKind::Option, text, true));
            return Ok(true);
        }
        if self.lab.unreadable.get() >= self.lab.before.1 {
            // Then this is no longer a note about some of the attempts.
            self.lab.unreadable.set(0);
            self.blame_reader();
            return Ok(true);
        }
        if let Some((summary, text)) = self.describe_spoiled(&prompt)? {
            self.conclude(CauseKind::AnswerChanged, summary, advice(FixKind::Option, text, false));
            return Ok(true);
        }
        let is_about_tools = matches!(self.lab.mistake, Mistake::NoTool | Mistake::CallAsText(_));
        // For a call that arrives as a text, the template says more.
        if !is_about_tools
            && !self.is_rounded()
            // Then the difference comes from the way in which the words are chosen.
            && self.writer != Writer::Model
            && let Some(change) = self.change_on_the_way_back(&prompt)?
        {
            self.blame_change(&change);
            if self.writer == Writer::Unknown {
                self.is_only_likely();
            }
            return Ok(true);
        }
        let is_about_calls = is_about_tools
            || matches!(self.lab.mistake, Mistake::BadArguments { .. } | Mistake::UnknownTool(_));
        if !is_about_calls && !self.is_rounded() {
            // The prompt went without the settings of the app, and the first look at them was short.
            let settings = parts::settings(&self.chat);
            let advice = "Remove this from the request, or change its value, in the settings of the app.";
            if !settings.is_empty() && self.confirm(&settings, CauseKind::Settings, advice)? {
                return Ok(true);
            }
        }
        if self.writer == Writer::Model && self.reading == Reading::Same && self.blame_form_of_calls()? {
            return Ok(true);
        }
        if self.writer == Writer::Model && self.reading == Reading::Same {
            // Neither the request nor the answer is changed, so there is only one thing left.
            self.conclude(
                CauseKind::Settings,
                "The model gets the whole request and its answer arrives as it wrote it, but it picks its words with other \
                 settings than your app asks for. Without them, it gives a good answer to the same prompt."
                    .to_owned(),
                advice(
                    FixKind::Option,
                    "Look for settings for sampling, such as penalties, a bias or a high temperature, in the options of the \
                     server and in any program between it and your app.",
                    false,
                ),
            );
            return Ok(true);
        }
        if is_about_tools && let Some(mark) = self.lost_mark(&prompt)? {
            let mark = if mark.ends_with(['>', ']']) { mark.to_owned() } else { format!("{mark}>") };
            self.conclude(
                CauseKind::AnswerChanged,
                format!(
                    "The model wrote a tool call that begins with {mark}, but this mark is gone in the text that your app \
                     received, so nothing reads it as a call. The server, or a program between it and your app, removes it."
                ),
                advice(
                    FixKind::Option,
                    "Look for a filter that takes such marks out of the answers, at the server and in any program between it and \
                     your app. It has to leave them alone until the calls are read.",
                    false,
                ),
            );
            return Ok(true);
        }
        let (summary, fix) = if is_about_tools && self.has_template_for_other_calls() {
            (
                "The model wrote a tool call, but the server did not recognise it: its chat template has another form for \
                 calls than this model writes.",
                self.engine.fix(&Remedy::CorrectTemplate),
            )
        } else if is_about_tools {
            (
                "The model wrote a tool call, but the server did not recognise it, so your app did not receive one.",
                self.engine.fix(&Remedy::RecogniseToolCalls),
            )
        } else if matches!(self.lab.mistake, Mistake::BadArguments { .. } | Mistake::UnknownTool(_)) {
            (
                "The model wrote this call right, but your app received another one. The server, or a program between it \
                 and your app, changes the calls of the model.",
                advice(
                    FixKind::Option,
                    "Look at the options that the server was started with, such as the parser for tool calls, and at any \
                     program between it and your app.",
                    false,
                ),
            )
        } else if self.is_rounded() {
            (
                "The model wrote the right number, but your app received a rounded one. Something between them reads \
                 numbers in a form that keeps only about 15 digits.",
                advice(
                    FixKind::Request,
                    "Define this argument as a string in the tools of your app, so that no program treats it as a number. \
                     Or look for the program between your app and the model server that rewrites the answers.",
                    false,
                ),
            )
        } else {
            (
                "The model gives a good answer if it gets the prompt directly. On the way through the chat API, \
                 the request, the settings or the answer are changed.",
                advice(
                    FixKind::Option,
                    "Look at the options that the server was started with, and at any program between it and your app.",
                    false,
                ),
            )
        };
        let is_vague = !is_about_calls && !self.is_rounded();
        let is_answer = !is_vague || matches!(self.writer, Writer::Way { .. });
        let kind = if is_answer { CauseKind::AnswerChanged } else { CauseKind::OnTheWay };
        self.conclude(kind, summary.to_owned(), fix);
        if is_vague {
            // It is certain that the way matters, but not what on it.
            self.is_only_likely();
        }
        Ok(true)
    }

    /// The same change was seen in every answer that was compared with what the model had written.
    pub(super) fn blame_change(&mut self, change: &Change) {
        let summary = format!(
            "{}. The server, or a program between it and your app, changes the answer on the way back.",
            change.describe()
        );
        self.conclude(CauseKind::AnswerChanged, summary, advice(FixKind::Option, change.advice(), false));
    }

    /// Whether the answer has a mark for calls that the template of the server never uses.
    fn has_template_for_other_calls(&self) -> bool {
        let tools = !self.chat.tools.is_empty();
        let (Some(template), Some(recorded)) = (self.engine.own_template(tools), &self.lab.recorded) else {
            return false;
        };
        let used = CALL_MARKS.iter().find(|mark| recorded.text.contains(**mark));
        used.is_some_and(|used| {
            !template.contains(used) && CALL_MARKS.iter().any(|mark| template.contains(mark))
        })
    }

    /// The request without these parts, and without those that make no difference.
    pub(super) fn without(&self, units: &[Unit]) -> Chat {
        parts::without(&self.chat, &[self.spare.as_slice(), units].concat())
    }

    pub(super) fn seems_gone(&self, units: &[Unit]) -> Result<bool, Failure> {
        let change = format!("Without {}", parts::brief_names(&self.chat, units));
        self.lab.seems_gone(&self.without(units), &change)
    }

    pub(super) fn say(&self, progress: Progress) {
        (self.lab.progress)(progress);
    }

    /// The same for the first step of a search, which decides whether there is a search at all.
    pub(super) fn may_help(&self, units: &[Unit]) -> Result<bool, Failure> {
        let change = format!("Without {}", parts::brief_names(&self.chat, units));
        self.lab.may_help(&self.without(units), &change)
    }

    /// The lines of the system prompt that the model follows only if they are repeated in the last message, or in the
    /// first one. Nothing if most of them are needed for that.
    fn rule_that_matters(&self, is_at_start: bool) -> Result<Vec<Unit>, Failure> {
        const TESTS: usize = 8;
        const FEW: usize = 2;
        let lines = parts::system_lines(&self.chat);
        if lines.len() <= FEW {
            return Ok(Vec::new());
        }
        let repeated = |lines: &[Unit]| {
            let text = parts::text_of_lines(&self.chat, lines);
            if !is_at_start {
                return into_last_message(&self.chat, &[text]);
            }
            let mut chat = self.chat.clone();
            let first = chat.messages.iter_mut().find(|message| role(message) == "user")?;
            let said = text_of(first)?;
            parts::set_text(first, &format!("{text}\n\n{said}"));
            Some(chat)
        };
        let found = minimise(lines, TESTS, |lines| match repeated(lines) {
            Some(chat) => {
                self.lab.seems_gone(&chat, "With some lines of the system prompt in a message of the user")
            }
            None => Ok(false),
        })?;
        Ok(if found.len() <= FEW { found } else { Vec::new() })
    }

    /// For a call that a rule forbids: whether the model follows the rule if it stands in the definition of the tool.
    fn put_into_description(&mut self, rule: &[Unit]) -> Result<bool, Failure> {
        let Some(words) = self.lab.mistake.unwanted_words().map(str::to_owned) else { return Ok(false) };
        let mut chat = self.chat.clone();
        let tool = chat.tools.iter_mut().find(|tool| tool_name(tool) == Some(&words));
        let Some(description) = tool.and_then(|tool| tool.pointer_mut("/function/description")) else {
            return Ok(false);
        };
        let text = parts::text_of_lines(&self.chat, rule);
        if mentions(description.as_str().unwrap_or_default(), text.trim()) {
            return Ok(false);
        }
        *description = format!("{} {}", description.as_str().unwrap_or_default(), text.trim()).trim().into();
        let (tool, names) = (clean(&words, 60), parts::names(&self.chat, rule));
        if !self.try_change(&chat, format!("With {names} in the description of {tool} as well"))? {
            return Ok(false);
        }
        self.result.quote = parts::quote(&self.chat, rule);
        self.suggest(
            FixKind::Request,
            &format!(
                "The model decides by the description of the tool {tool}, and does not follow the rule in {names}. Write the \
                 rule into the description as well: with that, the model follows it."
            ),
        );
        Ok(true)
    }

    /// Repeats the instructions where models pay the most attention. A model that is too weak also does better like this, so
    /// it says nothing about the cause.
    fn say_it_elsewhere(&mut self) -> Result<(), Failure> {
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
            if self.judge(change, counts)? {
                let otherwise = if self.has_arrived {
                    "With them there, the model gives a good answer, but that does not show what is wrong."
                } else {
                    "From where they are now, they may not even reach the model."
                };
                let rule = self.rule_that_matters(place.starts_with("at the start"))?;
                if !rule.is_empty() && self.put_into_description(&rule)? {
                    break;
                }
                let what = match rule.as_slice() {
                    [] => "the instructions that matter".to_owned(),
                    rule => parts::names(&self.chat, rule),
                };
                let text = format!("In the app, put {what} {place}. {otherwise}");
                self.suggest(FixKind::Request, &text);
                break;
            }
        }
        Ok(())
    }
}

/// How long an answer is. If the server does not say it, no more than one token for two letters, because a claim about a
/// full context needs a long answer.
fn written_tokens(answer: &ModelAnswer) -> u64 {
    let calls = answer.calls.iter().map(|call| call.arguments.len()).sum::<usize>();
    let letters = answer.text.len() + answer.reasoning.len() + calls;
    answer.pace.map_or(letters as u64 / 2, |pace| pace.written_tokens)
}

/// Whether a long text ends with words that it has already said several times.
fn goes_in_circles(text: &str) -> bool {
    const LETTERS: usize = 60;
    const TIMES: usize = 4;
    let text = text.trim_end();
    let start = text.char_indices().rev().nth(LETTERS).map(|(at, _)| at);
    // The last word may be cut off.
    let end = start.and_then(|start| text.get(start..)).and_then(|end| Some(end.rsplit_once(' ')?.0));
    end.is_some_and(|end| text.matches(end).count() >= TIMES)
}

/// The request with the arguments of earlier tool calls as the app sent them, if one of them is an object. Most servers
/// take only a text.
fn with_calls_as_objects(request: &Value, chat: &Chat) -> Option<Chat> {
    let messages = request.get("messages")?.as_array()?;
    let calls = messages.iter().filter_map(|message| message.get("tool_calls")?.as_array()).flatten();
    let mut arguments = calls.filter_map(|call| call.pointer("/function/arguments"));
    arguments.any(Value::is_object).then(|| Chat { messages: messages.clone(), ..chat.clone() })
}

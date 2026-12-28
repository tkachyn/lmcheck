//! Tests an idea of somebody else about the cause of a mistake.
//!
//! That the mistake goes away with a change proves little. The change can give the answer away, any other change could
//! do the same because the model is undecided, or the new words only help a weak model. So every change that helps has to
//! pass controls that would show this.

use std::cell::RefCell;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::controls::Reason;
use super::edits::{Change, Idea};
use super::investigation::Investigation;
use super::lab::Lab;
use super::mistake::{Mistake, contains, is_tool};
use super::parts::{self, Unit};
use super::search::is_fewer;
use super::{Explanation, Trial};
use crate::engine::{Chat, is_usual};
use crate::http::Failure;
use crate::report::{ErrorCode, RunError};
use crate::session::{ModelAnswer, role};
use crate::text::{clean, mentions};

/// Version of the format of [`Attempt`].
pub const ATTEMPT_VERSION: u32 = 1;

/// What became of an idea about the cause of a mistake.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Attempt {
    /// Version of this format. Fields can be added within a version, but never removed or changed.
    #[schemars(extend("const" = ATTEMPT_VERSION))]
    pub schema: u32,
    /// Version of the tool that tested the idea.
    pub tool_version: String,
    /// The answer that the idea is about, counted from 1.
    pub answer: Option<usize>,
    pub verdict: Verdict,
    /// The verdict in words for a person.
    pub say: String,
    /// What to do now.
    pub next: String,
    /// How many ideas about this session were tested so far. Of many ideas, some help only by luck.
    pub ideas_tested: usize,
    /// The control that a change did not pass, although it ended the mistake.
    pub failed_control: Option<Control>,
    /// What was sent to the model, and how often the mistake came up.
    pub trials: Vec<Trial>,
    /// The beginning of an answer with the change. It can contain words of the conversation, so it is private.
    pub example_answer: Option<String>,
    /// How long it took.
    pub duration_ms: u64,
    /// Why the work ended early, or null.
    pub error: Option<RunError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(transform = crate::report::open_list)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    /// What was changed is probably the cause: the mistake goes away with it, comes back without it, and no control
    /// had the same effect.
    Likely,
    /// The mistake goes away, but that does not show the cause.
    Helps,
    /// The mistake stays.
    No,
    /// The mistake does not come up reliably, or the difference is too small to mean something.
    Unsure,
    /// The time was over before there was a result.
    Running,
}

impl Verdict {
    const fn next(self) -> &'static str {
        match self {
            Self::Running => "Run the same command again. It goes on where it stopped.",
            Self::Likely => "Tell the person what was changed, and that it is likely and not certain.",
            Self::Helps => "This is no cause. Tell the person that it helps, or test another idea.",
            Self::No => "Test another idea.",
            Self::Unsure => "Do not call this a cause.",
        }
    }
}

/// How the effect of a change was put to the test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(transform = crate::report::open_list)]
#[serde(rename_all = "kebab-case")]
pub enum Control {
    /// Another change of the same size that should make no difference.
    OtherChange,
    /// The request as it was, once more.
    Undo,
    /// The new words themselves say what the answer should be.
    GivesAnswer,
    /// Nothing in the request was wrong, or the old words may stay. The new words are only help.
    OnlyAdds,
    /// Another model answered.
    OtherModel,
}

pub(crate) struct Finding {
    pub verdict: Verdict,
    pub say: String,
    pub failed_control: Option<Control>,
    pub example: Option<ModelAnswer>,
}

impl Finding {
    fn new(verdict: Verdict, say: &str) -> Self {
        Self { verdict, say: say.to_owned(), failed_control: None, example: None }
    }

    fn failed(control: Control, say: &str) -> Self {
        Self { failed_control: Some(control), ..Self::new(Verdict::Helps, say) }
    }

    /// The beginning of the answer, or of its calls.
    pub fn example(&self) -> Option<String> {
        const LETTERS: usize = 300;
        let answer = self.example.as_ref()?;
        let calls = answer.calls.iter().map(|call| format!("{} {}", call.name, call.arguments));
        let said = std::iter::once(answer.text.clone()).chain(calls).filter(|text| !text.trim().is_empty());
        Some(clean(&said.collect::<Vec<_>>().join(" "), LETTERS))
    }
}

/// What an idea takes out of the request and puts into it.
struct Words<'a> {
    removed: Vec<&'a str>,
    added: Vec<&'a str>,
}

impl<'a> Words<'a> {
    fn of(changes: &'a [Change]) -> Self {
        let mut words = Self { removed: Vec::new(), added: Vec::new() };
        for change in changes {
            match change {
                Change::Text { removed, added, .. } => {
                    words.removed.push(removed);
                    words.added.push(added);
                }
                Change::New(added) => words.added.push(added),
                _ => {}
            }
        }
        words.removed.retain(|text| !text.is_empty());
        words.added.retain(|text| !text.is_empty());
        words
    }

    /// Whether the same lines only stand at another place now.
    fn are_moved(&self) -> bool {
        let lines = |texts: &[&'a str]| {
            let lines = texts.iter().flat_map(|text| text.lines()).map(str::trim);
            let mut lines: Vec<_> = lines.filter(|line| !line.is_empty()).collect();
            lines.sort_unstable();
            lines
        };
        !self.removed.is_empty() && lines(&self.removed) == lines(&self.added)
    }

    fn adds(&self, words: &str) -> bool {
        self.added.iter().any(|text| mentions(text, words))
    }

    fn removes(&self, words: &str) -> bool {
        self.removed.iter().any(|text| mentions(text, words))
    }
}

/// Words, numbers, names and paths.
fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|letter: char| !(letter.is_alphanumeric() || "_-./:".contains(letter)))
        .map(|token| token.trim_matches(|letter: char| !letter.is_alphanumeric()))
        .filter(|token| !token.is_empty())
}

fn has_digit(text: &str) -> bool {
    text.chars().any(|letter| letter.is_ascii_digit())
}

impl Investigation<'_> {
    /// Tests one idea. The request is `chat` with it, and `changes` are what is different.
    pub fn test(
        mut self,
        idea: &Idea,
        (chat, changes): &(Chat, Vec<Change>),
        find: &mut dyn FnMut(Finding),
    ) -> Result<(), Failure> {
        /// More than the controls of one idea take.
        const CHECKS: u32 = 100;
        self.lab.checks = idea.number * CHECKS;
        self.find_mistake()?;
        let finding = self.judge_idea(idea, chat, changes)?;
        find(finding);
        Ok(())
    }

    fn judge_idea(&mut self, idea: &Idea, chat: &Chat, changes: &[Change]) -> Result<Finding, Failure> {
        if !self.repeat()? || self.is_stored()? {
            let why = self.result.cause.take().map(|cause| cause.summary).unwrap_or_default();
            return Ok(Finding::new(Verdict::Unsure, &format!("The idea was not tested. {why}")));
        }
        let good = RefCell::new(None);
        let refusals = self.lab.refusals.get();
        let counts = count_and_keep(&self.lab, chat, "With the change", &good)?;
        self.note("With the change", counts);
        let example = good.into_inner();
        if !is_fewer(self.lab.before, counts) {
            return Ok(if self.lab.refusals.get() > refusals {
                Finding::new(Verdict::No, "The server refuses the request with this change.")
            } else if counts.0 * 2 <= counts.1 {
                let text =
                    "The mistake became rarer, but that can be luck. More attempts can show it: --runs 20";
                Finding { example, ..Finding::new(Verdict::Unsure, text) }
            } else {
                Finding::new(Verdict::No, "The mistake stays with this change.")
            });
        }
        let finding = if self.is_back()? {
            self.find_other_reason(idea, (chat, changes), example.as_ref())?
        } else {
            let text = "The mistake is also gone without the change now. Something else has changed, such as the server.";
            Finding { verdict: Verdict::Unsure, ..Finding::failed(Control::Undo, text) }
        };
        Ok(Finding { example, ..finding })
    }

    /// Why the mistake could be gone although the changed part is not its cause.
    fn find_other_reason(
        &mut self,
        idea: &Idea,
        (chat, changes): (&Chat, &[Change]),
        answer: Option<&ModelAnswer>,
    ) -> Result<Finding, Failure> {
        if changes.iter().any(|change| matches!(change, Change::Setting(name) if name == "model")) {
            let text = "The other model gives a good answer to the same request. That can mean that the first one is too \
                        weak, but a better model also copes with a fault in the request.";
            return Ok(Finding::failed(Control::OtherModel, text));
        }
        let words = Words::of(changes);
        if words.are_moved() && changes.iter().all(|change| matches!(change, Change::Text { .. })) {
            return Ok(Finding::failed(Control::OnlyAdds, MOVED));
        }
        if words.added.is_empty() {
            if let Some(finding) = self.find_help(chat, changes)? {
                return Ok(finding);
            }
            // Other words in place of an earlier answer would still be an answer, and models go on as they began.
            let is_answer = |change: &Change| {
                let Change::Gone(Unit::Message(index)) = change else { return false };
                self.chat.messages.get(*index).is_some_and(|message| role(message) == "assistant")
            };
            if changes.iter().any(is_answer) && self.is_good_at_full_length(chat)? {
                return Ok(Finding::new(Verdict::Likely, CAUSE));
            }
            return self.find_reason_of_loss(changes);
        }
        let only_adds = words.removed.is_empty()
            && !changes.iter().any(|change| {
                matches!(change, Change::Gone(_) | Change::Value | Change::Setting(_) | Change::Moved { .. })
            });
        // Whether it matters what the new words say.
        let is_any_text_enough = match idea.with_filler() {
            Some(filled) => {
                let (filled, _) = self.make(&filled)?;
                self.are_usually_right("With a text that says nothing in place of the new one", &[filled])?
            }
            None => Some(false),
        };
        if only_adds && is_any_text_enough != Some(false) {
            let text = "A text that says nothing has the same effect in this place. So the model is undecided here, and \
                        what the new words say does not matter.";
            return Ok(Finding::failed(Control::OtherChange, text));
        }
        if is_any_text_enough == Some(true) {
            return self.find_reason_of_loss(changes);
        }
        let told = self.told(&words, answer);
        if only_adds {
            if self.was_said_before(&words) {
                let text = "The app sent these words in an earlier request and left them out in this one. With them, the \
                            answer is good.";
                return Ok(Finding::new(Verdict::Likely, text));
            }
            if told.is_some() {
                return Ok(Finding::failed(Control::GivesAnswer, TOLD));
            }
            let text = "With the new words, the answer is good. If your app should have sent them, that they are missing is \
                        probably the cause. If they only explain the task better, they help, and the cause is still open.";
            return Ok(Finding::failed(Control::OnlyAdds, text));
        }
        if let Some(told) = &told {
            return Ok(if self.is_source_removed(&words, told) {
                let text = "The model took the wrong words from the part that was changed. With other words there, its \
                            answer follows them.";
                Finding::new(Verdict::Likely, text)
            } else {
                Finding::failed(Control::GivesAnswer, TOLD)
            });
        }
        if let Some(beside) = idea.beside_old_text() {
            let (beside, _) = self.make(&beside)?;
            if self.are_usually_right("With the new words next to the old ones", &[beside])? == Some(true) {
                let text = "The new words also help if the old ones stay. So the old ones are probably not wrong, and \
                            the new ones are only help.";
                return Ok(Finding::failed(Control::OnlyAdds, text));
            }
        }
        Ok(Finding::new(Verdict::Likely, CAUSE))
    }

    /// Whether the change only pushes the model in the right direction, and nothing was wrong before.
    fn find_help(&mut self, chat: &Chat, changes: &[Change]) -> Result<Option<Finding>, Failure> {
        let helps = |text: &str| Ok(Some(Finding::failed(Control::OnlyAdds, text)));
        if changes.iter().all(|change| matches!(change, Change::Moved { is_result: false })) {
            return helps(MOVED);
        }
        let names = changes.iter().map(|change| match change {
            Change::Setting(name) if name != "num_ctx" => Some(format!("/{name}")),
            _ => None,
        });
        let Some(names) = names.collect::<Option<Vec<_>>>() else { return Ok(None) };
        let (old, new) = (Value::Object(self.chat.extra.clone()), Value::Object(chat.extra.clone()));
        let is_push = |name: &&String| {
            let last = name.rsplit('/').next().unwrap_or_default();
            new.pointer(name).is_some_and(|value| !is_usual(last, value))
        };
        let pushes: Vec<_> = names.iter().filter(is_push).collect();
        if pushes.is_empty() {
            return Ok(None);
        }
        if pushes.iter().any(|name| old.pointer(name).is_none()) {
            return helps(
                "Your app had not sent this setting, so nothing about it was wrong. It helps, and the cause is still open.",
            );
        }
        // If the old value is to blame, the answer is also good without any.
        let edits: Vec<_> = names.iter().map(|name| json!({"set": name})).collect();
        let without = Idea::parse(&json!({"edits": edits}).to_string());
        let without = without.and_then(|idea| idea.apply(&self.chat));
        let Ok((without, _)) = without else { return Ok(None) };
        if self.are_usually_right("Without the setting, in place of the new value", &[without])?
            == Some(false)
        {
            return helps(
                "Without the setting, the mistake stays. So it is the new value that helps, and not the old one that was \
                 wrong.",
            );
        }
        Ok(None)
    }

    fn make(&self, idea: &Idea) -> Result<(Chat, Vec<Change>), Failure> {
        let bad = |error: crate::InvalidOption| Failure::new(ErrorCode::BadSession, error.to_string());
        idea.apply(&self.chat).map_err(bad)
    }

    /// The same for a change that only takes something away.
    fn find_reason_of_loss(&mut self, changes: &[Change]) -> Result<Finding, Failure> {
        let mut units: Vec<Unit> = Vec::new();
        for change in changes {
            if let Change::Text { place: unit, .. } | Change::Gone(unit) = change
                && !units.contains(unit)
            {
                units.push(unit.clone());
            }
        }
        let (tools, said): (Vec<_>, Vec<_>) =
            units.into_iter().partition(|unit| matches!(unit, Unit::Tool(_)));
        // Other parts are left out in this control, so it only fits if this one is left out as well.
        let is_about_tools =
            !tools.is_empty() && changes.iter().all(|change| matches!(change, Change::Gone(_)));
        let has_other_reason = if said.is_empty() {
            is_about_tools && self.are_too_many_tools(&tools)?
        } else {
            !matches!(self.find_reason(&said)?, Reason::Content)
        };
        if !has_other_reason {
            return Ok(Finding::new(Verdict::Likely, CAUSE));
        }
        let why = self.result.cause.take().map(|cause| cause.summary).or_else(|| self.result.ruled_out.pop());
        let why = why.unwrap_or_default();
        Ok(Finding::failed(Control::OtherChange, &format!("Another change has the same effect. {why}")))
    }

    /// The words of the good answer that the new text already says and the rest of the request does not. A model that only
    /// repeats them shows nothing.
    fn told(&self, words: &Words, answer: Option<&ModelAnswer>) -> Option<String> {
        /// From so many others, the model had to choose.
        const CHOICE: usize = 2;
        let is_new =
            |word: &str| words.adds(word) && !words.removes(word) && !parts::has_words(&self.chat, word);
        if let Mistake::Lacks(expected) = &self.lab.mistake {
            let others = || {
                let mut others: Vec<_> = words.added.iter().flat_map(|text| tokens(text)).collect();
                others.retain(|word| has_digit(word) && !words.removes(word) && !mentions(expected, word));
                others.sort_unstable();
                others.dedup();
                others.len()
            };
            let is_choice = has_digit(expected) && others() >= CHOICE;
            // The name of a tool stands in the request anyway, but not in what is said there.
            let is_told = is_new(expected) || (is_tool(&self.chat, expected) && words.adds(expected));
            return (is_told && !is_choice).then(|| expected.clone());
        }
        let (answer, recorded) = (answer?, self.lab.recorded.as_ref()?);
        let mut told = words.added.iter().flat_map(|text| tokens(text));
        told.find(|word| {
            (has_digit(word) || word.contains(['/', '_']))
                && is_new(word)
                && contains(answer, word)
                && !contains(recorded, word)
        })
        .map(str::to_owned)
    }

    /// Whether the text that was taken away has the wrong words in it, in place of those that were told.
    fn is_source_removed(&self, words: &Words, told: &str) -> bool {
        if let Some(wrong) = &self.question.wrong {
            return words.removes(wrong);
        }
        let Some(recorded) = &self.lab.recorded else { return false };
        words.removed.iter().flat_map(|text| tokens(text)).any(|word| {
            word.chars().count() > 1
                && has_digit(word) == has_digit(told)
                && !words.adds(word)
                && contains(recorded, word)
        })
    }

    /// Whether an earlier request had all of the new words, and this one does not.
    fn was_said_before(&self, words: &Words) -> bool {
        let said = |turn: &crate::session::Turn| {
            let chat = turn.chat();
            let all = Value::Array(chat.messages.into_iter().chain(chat.tools).collect());
            let mut texts = String::new();
            collect(&all, &mut texts);
            texts
        };
        self.earlier.iter().map(said).any(|said| words.added.iter().all(|text| said.contains(text.trim())))
    }
}

const MOVED: &str = "The same words help at another place. Models follow some places more than others, so this does not \
                     show that the old place was wrong.";
const TOLD: &str = "The new words say what the answer should be, and the model repeats them. If your app should have sent \
                    them, that they are missing or wrong is probably the cause. Otherwise this shows nothing.";
const CAUSE: &str =
    "The mistake is gone with this change and comes back without it. No control had the same effect.";

fn collect(value: &Value, texts: &mut String) {
    match value {
        Value::String(text) => {
            texts.push_str(text);
            texts.push('\n');
        }
        Value::Array(items) => items.iter().for_each(|item| collect(item, texts)),
        Value::Object(fields) => fields.values().for_each(|field| collect(field, texts)),
        _ => {}
    }
}

/// Counts the mistakes, and keeps the last good answer.
fn count_and_keep(
    lab: &Lab,
    chat: &Chat,
    what: &str,
    good: &RefCell<Option<ModelAnswer>>,
) -> Result<(u32, u32), Failure> {
    lab.count_with(what, |seed| {
        let (answer, is_wrong) = lab.judged_answer(chat, seed)?;
        if !is_wrong {
            good.replace(Some(answer));
        }
        Ok(is_wrong)
    })
}

/// Fills in what is the same for every result.
pub(crate) fn attempt(explanation: Explanation, finding: Option<Finding>) -> Attempt {
    let error = explanation.error;
    let is_late = error.as_ref().is_some_and(|error| error.code == ErrorCode::Timeout);
    let finding = finding.unwrap_or_else(|| {
        if is_late {
            Finding::new(Verdict::Running, "The time was over before there was a result.")
        } else {
            Finding::new(Verdict::Unsure, "The idea was not tested.")
        }
    });
    Attempt {
        schema: ATTEMPT_VERSION,
        tool_version: explanation.tool_version,
        answer: explanation.turn,
        verdict: finding.verdict,
        example_answer: finding.example(),
        say: finding.say,
        next: finding.verdict.next().to_owned(),
        ideas_tested: 1,
        failed_control: finding.failed_control,
        trials: explanation.trials,
        duration_ms: explanation.duration_ms,
        error: error.filter(|_| !is_late),
    }
}

//! Shows a search while it runs, one line for each thing that is tried. Nothing is drawn over, so that it can be read
//! again afterwards and by a screen reader.

use std::cell::{Cell, RefCell};

use culp_core::{Progress, Session, Turn, clean};

use crate::arguments::WhyArguments;
use crate::page::{FAULT, GOOD, PLAIN, Page, QUIET, STRONG};
use crate::session::{chosen, say, seconds};
use crate::terminal::Terminal;

const INDENT: usize = 2;

/// With fewer answers, a search often ends before it has found anything.
const ENOUGH_ANSWERS: u64 = 20;

/// Enough for nearly every search.
const MANY_ANSWERS: u64 = 60;

pub struct SearchLog {
    width: usize,
    /// Where the last line ends, or 0 if there is nothing to go on with.
    column: Cell<usize>,
    last_step: RefCell<String>,
    /// Shown as soon as the search begins, because a wrong question is refused before.
    intro: RefCell<String>,
    /// Shows every step on its own line.
    is_verbose: bool,
    last_kind: RefCell<Option<String>>,
    /// The change that is tried, if it is one of several and has no answer yet.
    unnamed: RefCell<Option<String>>,
    shares_line: Cell<bool>,
}

impl SearchLog {
    /// `number` is the answer that is looked at, and `known` says how many answers an earlier search left.
    pub fn new(
        session: &Session,
        number: usize,
        arguments: &WhyArguments,
        known: usize,
        terminal: Terminal,
    ) -> Self {
        let turn = session.turns.get(number - 1);
        let intro = chosen(session, number, terminal.width)
            + "\n"
            + &announce(turn, arguments.minutes(), known, terminal.width);
        Self {
            width: terminal.width,
            column: Cell::new(0),
            last_step: RefCell::default(),
            intro: RefCell::new(intro),
            is_verbose: arguments.verbose,
            last_kind: RefCell::default(),
            unnamed: RefCell::default(),
            shares_line: Cell::new(false),
        }
    }

    pub fn add(&self, progress: Progress) {
        say(&self.intro.take());
        match progress {
            Progress::Step(step) => {
                self.last_kind.take();
                if *self.last_step.borrow() != step {
                    self.end_line();
                    let mut page = Page::new(self.width);
                    page.labelled((PLAIN, ""), INDENT, &[(QUIET, &clean(step, 200))]);
                    say(&page.finish());
                    step.clone_into(&mut self.last_step.borrow_mut());
                }
            }
            Progress::Found(found) => {
                self.end_line();
                say("\n");
                let mut page = Page::new(self.width);
                page.labelled((STRONG, "Seen"), 7, &[(PLAIN, &clean(found, 600))]);
                say(&(page.finish() + "\n"));
            }
            Progress::Trying(change) => {
                let kind = kind_of(change).filter(|_| !self.is_verbose);
                let is_one_of_several = kind.is_some() && *self.last_kind.borrow() == kind;
                if !is_one_of_several {
                    self.begin_line(change);
                    self.shares_line.set(false);
                }
                self.unnamed.replace(is_one_of_several.then(|| change.to_owned()));
                self.last_kind.replace(kind);
            }
            Progress::Answer { is_wrong } => {
                // The steps that change nothing share a line, and the others are worth their own.
                if let Some(change) = self.unnamed.take() {
                    if !is_wrong {
                        self.begin_line(&change);
                    } else if !self.shares_line.get() {
                        self.begin_line(self.last_kind.borrow().as_deref().unwrap_or(&change));
                    }
                    self.shares_line.set(is_wrong);
                }
                let (style, word) = if is_wrong { (FAULT, "wrong") } else { (GOOD, "good") };
                if self.column.get() + 1 + word.len() > self.width {
                    self.end_line();
                    say("   ");
                    self.column.set(3);
                }
                say(&format!(" {style}{word}{style:#}"));
                self.column.set(self.column.get() + 1 + word.len());
            }
        }
    }

    fn begin_line(&self, change: &str) {
        self.end_line();
        let mut page = Page::new(self.width);
        page.labelled((PLAIN, ""), INDENT, &[(PLAIN, &(clean(change, 300) + ":"))]);
        let text = page.finish();
        let text = text.trim_end();
        say(text);
        self.column.set(text.lines().last().map_or(0, |line| line.chars().count()));
    }

    pub fn finish(&self) {
        self.end_line();
        say("\n");
    }

    fn end_line(&self) {
        if self.column.replace(0) > 0 {
            say("\n");
        }
    }
}

/// Says how long it can take to get answers like this one.
fn announce(turn: Option<&Turn>, minutes: u64, known: usize, width: usize) -> String {
    let took_ms = turn.map_or(0, |turn| turn.duration_ms);
    // A server keeps the beginning of the last prompt, so it does not have to read all of it again.
    let pace = turn.and_then(|turn| turn.answer.as_ref()?.pace);
    let again_ms = pace.map_or(took_ms, |pace| pace.written_ms + pace.read_ms / 2);
    let mut page = Page::new(width);
    let took = if took_ms > 0 { format!(", which took {} before", seconds(took_ms)) } else { String::new() };
    let plural = if minutes == 1 { "" } else { "s" };
    let text = if known > 0 {
        let s = if known == 1 { "" } else { "s" };
        format!(
            "The search goes on with the {known} answer{s} from before, and stops after {minutes} more minute{plural} \
             at the latest."
        )
    } else {
        format!(
            "Now the model has to answer this request again and again{took}. The search stops after {minutes} \
             minute{plural} at the latest."
        )
    };
    page.text(&[(PLAIN, &text)]);
    let answers = (minutes * 60_000).checked_div(again_ms).unwrap_or(u64::MAX);
    if known == 0 && answers < ENOUGH_ANSWERS {
        let text = format!(
            "That is time for about {answers} more answers. A search can need more than that: --minutes {}",
            (again_ms * MANY_ANSWERS).div_ceil(60_000)
        );
        page.gap();
        page.text(&[(PLAIN, &text)]);
    }
    page.finish() + "\n"
}

/// What a step has in common with the ones around it, if a search tries many of its kind.
fn kind_of(change: &str) -> Option<String> {
    let rest = change.strip_prefix("Without ")?;
    let is_place = |text: &str| {
        text.split([' ', ',']).all(|word| {
            word.is_empty()
                || ["to", "and"].contains(&word)
                || word.chars().all(|digit| digit.is_ascii_digit())
        })
    };
    if let Some((lines, whole)) = rest.split_once(" of ")
        && lines.strip_prefix("lines ").or_else(|| lines.strip_prefix("line ")).is_some_and(is_place)
    {
        return Some(format!("Without other lines of {whole}"));
    }
    if let Some((some, whole)) = rest.split_once(" of the ")
        && is_place(some)
        && whole.ends_with(" that the template adds")
    {
        return Some("Without other lines that the template adds".to_owned());
    }
    let (some, all) = rest.strip_suffix(" tools")?.split_once(" of ")?;
    (is_place(some) && is_place(all)).then(|| "Without other tools".to_owned())
}

#[cfg(test)]
mod tests {
    use super::kind_of;

    #[test]
    fn steps_of_the_same_kind_can_share_a_line() {
        for (change, kind) in [
            ("Without lines 1 to 16 of the system prompt", Some("Without other lines of the system prompt")),
            (
                "Without line 7 of message 2, from the user",
                Some("Without other lines of message 2, from the user"),
            ),
            (
                "Without lines 1 to 2 and 5 to 6 of the system prompt",
                Some("Without other lines of the system prompt"),
            ),
            ("Without 5 of 10 tools", Some("Without other tools")),
            (
                "Without 2 of the 5 lines that the template adds",
                Some("Without other lines that the template adds"),
            ),
            ("Without the system prompt", None),
            ("Without the rule that zip_code of find_shop is an integer", None),
            ("With a context of 16384 instead of 4096 tokens", None),
        ] {
            assert_eq!(kind_of(change).as_deref(), kind, "{change}");
        }
    }
}

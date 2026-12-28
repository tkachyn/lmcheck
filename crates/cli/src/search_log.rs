//! Shows a search while it runs, one line for each thing that is tried. Nothing is drawn over, so that it can be read
//! again afterwards and by a screen reader.

use std::cell::{Cell, RefCell};

use lmcheck_core::{Progress, Turn, clean};

use crate::page::{FAULT, GOOD, PLAIN, Page, QUIET, STRONG};
use crate::session::{say, seconds};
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
}

impl SearchLog {
    pub fn new(terminal: Terminal) -> Self {
        Self { width: terminal.width, column: Cell::new(0), last_step: RefCell::default() }
    }

    /// Says how long it can take. `turn` is the answer that is looked at.
    pub fn start(&self, turn: Option<&Turn>, minutes: u64) {
        let took_ms = turn.map_or(0, |turn| turn.duration_ms);
        let took =
            if took_ms > 0 { format!(", which took {} before", seconds(took_ms)) } else { String::new() };
        let plural = if minutes == 1 { "" } else { "s" };
        let text = format!(
            "Now the model has to answer this request again and again{took}. The search stops after {minutes} \
             minute{plural} at the latest."
        );
        self.text(&text);
        let answers = (minutes * 60_000).checked_div(took_ms).unwrap_or(u64::MAX);
        if answers < ENOUGH_ANSWERS {
            say("\n");
            self.text(&format!(
                "That is time for about {answers} answers like the first one. The search can need more: --minutes {}",
                (took_ms * MANY_ANSWERS).div_ceil(60_000)
            ));
        }
        say("\n");
    }

    pub fn add(&self, progress: Progress) {
        match progress {
            Progress::Step(step) => {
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
                self.end_line();
                let mut page = Page::new(self.width);
                page.labelled((PLAIN, ""), INDENT, &[(PLAIN, &(clean(change, 300) + ":"))]);
                let text = page.finish();
                let text = text.trim_end();
                say(text);
                self.column.set(text.lines().last().map_or(0, |line| line.chars().count()));
            }
            Progress::Answer { is_wrong } => {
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

    pub fn finish(&self) {
        self.end_line();
        say("\n");
    }

    fn text(&self, text: &str) {
        let mut page = Page::new(self.width);
        page.text(&[(PLAIN, text)]);
        say(&page.finish());
    }

    fn end_line(&self) {
        if self.column.replace(0) > 0 {
            say("\n");
        }
    }
}

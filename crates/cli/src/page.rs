//! Lines with a label on the left and text that wraps on the right.

use anstyle::{AnsiColor, Style};

pub const PLAIN: Style = Style::new();
pub const STRONG: Style = Style::new().bold();
pub const QUIET: Style = Style::new().dimmed();
pub const FAULT: Style = AnsiColor::Red.on_default().bold();
/// Not yellow, which is hard to read on a light background.
pub const LIKELY: Style = AnsiColor::Magenta.on_default().bold();
pub const NOTE: Style = AnsiColor::Cyan.on_default().bold();
pub const GOOD: Style = AnsiColor::Green.on_default().bold();

/// Text in one style. Must not contain control characters.
pub type Span<'a> = (Style, &'a str);

pub struct Page {
    out: String,
    width: usize,
}

impl Page {
    pub fn new(width: usize) -> Self {
        Self { out: String::new(), width }
    }

    /// Adds an empty line, unless there is one already.
    pub fn gap(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with("\n\n") {
            self.out.push('\n');
        }
    }

    /// Adds one line that never wraps, so that it can be copied as a whole.
    pub fn line(&mut self, spans: &[Span]) {
        for (style, text) in spans {
            self.push(*style, text);
        }
        self.out.push('\n');
    }

    pub fn width(&self) -> usize {
        self.width
    }

    /// Adds text without a label.
    pub fn text(&mut self, spans: &[Span]) {
        self.labelled((PLAIN, ""), 0, spans);
    }

    /// Adds text that starts and continues at the column `indent`, with the label in front. Lines break only between
    /// words, and each span starts a new word.
    pub fn labelled(&mut self, label: Span, indent: usize, spans: &[Span]) {
        self.push(label.0, label.1);
        let mut column = label.1.chars().count();
        // Neighbours in the same style share one pair of escape sequences.
        let mut run = (PLAIN, String::new());
        let mut is_first = true;
        for (style, text) in spans {
            for word in text.split_whitespace() {
                let length = word.chars().count();
                let wraps = !is_first && column + 1 + length > self.width;
                if wraps || *style != run.0 {
                    self.push(run.0, &run.1);
                    run = (*style, String::new());
                }
                if wraps {
                    self.out.push('\n');
                    column = 0;
                }
                let space = indent.saturating_sub(column).max(usize::from(column > 0 && !wraps));
                let before = if run.1.is_empty() { &mut self.out } else { &mut run.1 };
                before.extend(std::iter::repeat_n(' ', space));
                run.1.push_str(word);
                column += space + length;
                is_first = false;
            }
        }
        self.push(run.0, &run.1);
        self.out.push('\n');
    }

    pub fn finish(mut self) -> String {
        self.out.truncate(self.out.trim_end().len());
        self.out.push('\n');
        self.out
    }

    fn push(&mut self, style: Style, text: &str) {
        if style == PLAIN || text.is_empty() {
            self.out.push_str(text);
        } else {
            self.out.push_str(&format!("{style}{text}{style:#}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FAULT, PLAIN, Page, STRONG};

    #[test]
    fn wraps_between_words_and_continues_below_the_text() {
        let mut page = Page::new(20);
        page.labelled((PLAIN, "Fix"), 6, &[(PLAIN, "one two three four"), (PLAIN, "five")]);
        assert_eq!(page.finish(), "Fix   one two three\n      four five\n");
    }

    #[test]
    fn a_label_as_wide_as_the_indent_keeps_a_space() {
        let mut page = Page::new(20);
        page.labelled((PLAIN, "Known"), 5, &[(PLAIN, "one two three four")]);
        assert_eq!(page.finish(), "Known one two three\n     four\n");
    }

    #[test]
    fn keeps_long_words_and_lines_whole() {
        let mut page = Page::new(10);
        page.labelled((PLAIN, ""), 2, &[(PLAIN, "a http://127.0.0.1:8080 b")]);
        page.line(&[(PLAIN, "--jinja --chat-template-file <file>")]);
        assert_eq!(page.finish(), "  a\n  http://127.0.0.1:8080\n  b\n--jinja --chat-template-file <file>\n");
    }

    #[test]
    fn styles_do_not_count_as_width_and_end_with_each_line() {
        let mut page = Page::new(11);
        page.text(&[(FAULT, "2 faults"), (STRONG, "in all of it")]);
        assert_eq!(
            page.finish(),
            "\u{1b}[1m\u{1b}[31m2 faults\u{1b}[0m \u{1b}[1min\u{1b}[0m\n\u{1b}[1mall of it\u{1b}[0m\n"
        );
    }

    #[test]
    fn never_leaves_two_empty_lines() {
        let mut page = Page::new(20);
        page.gap();
        page.text(&[(PLAIN, "a")]);
        page.gap();
        page.gap();
        page.text(&[(PLAIN, "b")]);
        page.gap();
        assert_eq!(page.finish(), "a\n\nb\n");
    }
}

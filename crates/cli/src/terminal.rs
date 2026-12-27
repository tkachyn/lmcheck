//! What the window that shows the output can do.

use std::io::{IsTerminal, stderr, stdout};

/// Lines stay readable up to this length, even in a wider window.
const MAX_WIDTH: usize = 79;
const MIN_WIDTH: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Terminal {
    /// Columns to use.
    pub width: usize,
    /// Whether to draw with characters outside of ASCII.
    pub unicode: bool,
    pub is_terminal: bool,
}

impl Terminal {
    /// For files, pipes and tests.
    pub const NONE: Self = Self { width: MAX_WIDTH, unicode: false, is_terminal: false };

    /// Describes standard output.
    pub fn of_stdout() -> Self {
        let columns = terminal_size::terminal_size_of(stdout());
        Self::new(stdout().is_terminal(), columns)
    }

    /// Describes standard error.
    pub fn of_stderr() -> Self {
        let columns = terminal_size::terminal_size_of(stderr());
        Self::new(stderr().is_terminal(), columns)
    }

    fn new(is_terminal: bool, size: Option<(terminal_size::Width, terminal_size::Height)>) -> Self {
        if !is_terminal {
            return Self::NONE;
        }
        let columns = size.map(|(width, _)| usize::from(width.0));
        let variable = |name: &str| std::env::var(name).unwrap_or_default();
        Self {
            width: usable_width(columns),
            unicode: draws_unicode(cfg!(windows), variable),
            is_terminal: true,
        }
    }
}

/// Some terminals break the line as soon as the last column is written, so it stays empty.
fn usable_width(columns: Option<usize>) -> usize {
    // A window that does not know its size reports 0.
    columns
        .filter(|columns| *columns > 0)
        .map_or(MAX_WIDTH, |columns| (columns - 1).clamp(MIN_WIDTH, MAX_WIDTH))
}

fn draws_unicode(is_windows: bool, variable: impl Fn(&str) -> String) -> bool {
    if variable("TERM") == "dumb" {
        return false;
    }
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"].map(variable).into_iter().find(|value| !value.is_empty());
    let locale = locale.unwrap_or_default().to_ascii_lowercase();
    is_windows || locale.contains("utf-8") || locale.contains("utf8")
}

#[cfg(test)]
mod tests {
    use super::{draws_unicode, usable_width};

    #[test]
    fn width_follows_the_window_within_limits() {
        assert_eq!([None, Some(0), Some(300), Some(60), Some(10)].map(usable_width), [79, 79, 79, 59, 40]);
    }

    #[test]
    fn unicode_depends_on_the_locale() {
        let with = |set: &'static [(&str, &str)]| {
            move |name: &str| {
                set.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
                    .unwrap_or_default()
            }
        };
        assert!(draws_unicode(false, with(&[("LANG", "en_US.UTF-8")])));
        assert!(draws_unicode(false, with(&[("LC_ALL", "C.utf8"), ("LANG", "C")])));
        assert!(!draws_unicode(false, with(&[("LC_ALL", "C"), ("LANG", "en_US.UTF-8")])));
        assert!(!draws_unicode(false, with(&[])));
        assert!(draws_unicode(true, with(&[])));
        assert!(!draws_unicode(true, with(&[("TERM", "dumb")])));
    }
}

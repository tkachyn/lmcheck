//! Handling of text that comes from the server.

/// Removes control and invisible formatting characters and shortens the text to `max_chars`.
///
/// Server replies, model names and error messages are untrusted. Printed as they are, they could move the cursor,
/// recolour a terminal or reorder the visible text.
#[must_use]
pub fn clean(text: &str, max_chars: usize) -> String {
    let mut kept = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !is_invisible(*c));
    let mut out: String = kept.by_ref().take(max_chars).collect();
    if kept.next().is_some() {
        out.pop();
        out.push('…');
    }
    out.trim().to_owned()
}

/// 12,345 is easier to read than 12345.
#[must_use]
pub fn group(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.char_indices() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// The last part of a path. Folder names are private.
pub(crate) fn without_folders(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// The name of a model for a person to read. Some servers take the path of a file as its name.
pub(crate) fn model_name(name: &str) -> String {
    let is_path = name.starts_with(['/', '.', '~']) || name.contains('\\') || name.ends_with(".gguf");
    clean(if is_path { without_folders(name) } else { name }, 200)
}

fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E007F}')
}

/// The marks between which models think before they answer.
const THOUGHTS: [(&str, &str); 6] = [
    ("<think>", "</think>"),
    ("[THINK]", "[/THINK]"),
    ("<seed:think>", "</seed:think>"),
    ("<|START_THINKING|>", "<|END_THINKING|>"),
    ("<|channel>thought", "<channel|>"),
    ("<|channel|>analysis", "<|channel|>final"),
];

/// What a model says after its thoughts. `prompt` can end with the mark that begins them.
pub(crate) fn without_thoughts<'a>(prompt: &str, written: &'a str) -> &'a str {
    for (start, end) in THOUGHTS {
        if let Some((_, answer)) = written.rsplit_once(end) {
            return answer;
        }
        let has_begun = written.trim_start().starts_with(start)
            || prompt.rfind(start) > prompt.rfind(end) && prompt.trim_end().ends_with(start);
        if has_begun {
            return "";
        }
    }
    written
}

/// Whether a text has these words. Upper case does not matter, and neither do the signs that group the digits of a
/// large number: "124,950" is the same as "124950". A number is not in a longer one: "12" is not in "2012".
pub(crate) fn mentions(text: &str, words: &str) -> bool {
    let (text, words) = (plain_numbers(text), plain_numbers(words));
    let is_digit = |letter: Option<char>| letter.is_some_and(|letter| letter.is_ascii_digit());
    let starts = is_digit(words.chars().next());
    let ends = is_digit(words.chars().next_back());
    text.match_indices(&words).any(|(at, found)| {
        let before = text.get(..at).and_then(|text| text.chars().next_back());
        let after = text.get(at + found.len()..).and_then(|text| text.chars().next());
        !(starts && is_digit(before)) && !(ends && is_digit(after))
    })
}

fn plain_numbers(text: &str) -> String {
    let letters: Vec<_> = text.to_lowercase().chars().collect();
    let is_digit = |index: usize| letters.get(index).is_some_and(char::is_ascii_digit);
    let is_group = |index: usize| {
        let has_three = (1..=3).all(|next| is_digit(index + next)) && !is_digit(index + 4);
        index.checked_sub(1).is_some_and(is_digit) && has_three
    };
    let letters = letters.iter().enumerate();
    letters
        .filter(|(index, letter)| !([',', '\u{a0}', '\u{202f}'].contains(letter) && is_group(*index)))
        .map(|(_, letter)| *letter)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{clean, without_thoughts};

    #[test]
    fn finds_words_whatever_their_case_and_grouping() {
        for (text, words) in [
            ("It is PARIS.", "paris"),
            ("124950 EUR", "124,950"),
            ("1,124,950 EUR", "1124950"),
            ("124\u{202f}950 EUR", "124950"),
        ] {
            assert!(super::mentions(text, words), "{text}");
        }
        for (text, words) in
            [("1249.50 EUR", "124,950"), ("[12,3456]", "123456"), ("1, 200", "1200"), ("in 2012", "12")]
        {
            assert!(!super::mentions(text, words), "{text}");
        }
    }

    #[test]
    fn thoughts_are_no_answer() {
        assert_eq!(without_thoughts("", "<think>a</think>b"), "b");
        assert_eq!(without_thoughts("", "<think>a"), "");
        assert_eq!(without_thoughts("x<think>\n", "a"), "");
        assert_eq!(without_thoughts("x<think>\n", "a</think>b"), "b");
        assert_eq!(without_thoughts("<think></think>x", "a"), "a");
    }

    #[test]
    fn removes_terminal_escapes_and_direction_overrides() {
        assert_eq!(clean("a\u{1b}[31mb\u{7}\u{202e}c", 50), "a[31mbc");
    }

    #[test]
    fn turns_line_breaks_into_spaces() {
        assert_eq!(clean("one\r\ntwo\tthree\n", 50), "one  two three");
    }

    #[test]
    fn shortens_long_text_without_splitting_characters() {
        assert_eq!(clean("žžžžž", 3), "žž…");
        assert_eq!(clean("žžž", 3), "žžž");
    }
}

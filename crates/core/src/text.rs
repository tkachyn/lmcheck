//! Handling of text that comes from the server.

use serde_json::Value;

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

/// Whether thoughts end in this text, so that it is clear what the answer is.
pub(crate) fn has_thoughts(written: &str) -> bool {
    THOUGHTS.iter().any(|(_, end)| written.contains(end))
}

/// Whether the arguments of a call have these words. In JSON, quotes and ends of lines are written in another way than the
/// person knows them.
pub(crate) fn mentions_in_json(arguments: &str, words: &str) -> bool {
    fn has(value: &Value, words: &str) -> bool {
        match value {
            Value::String(text) => mentions(text, words),
            Value::Array(items) => items.iter().any(|item| has(item, words)),
            Value::Object(fields) => fields.values().any(|field| has(field, words)),
            _ => false,
        }
    }
    serde_json::from_str(arguments).is_ok_and(|value| has(&value, words)) || mentions(arguments, words)
}

/// Letters of a word that is unlikely to be part of another one by chance.
const LONG: usize = 5;

/// Whether a text has these words. Upper case does not matter, and neither do the signs that group the digits of a
/// large number: "124,950" is the same as "124950". A number is not in a longer one: "12" is not in "2012". Neither is a
/// short word: "rm" is not in "format". A longer one can go on: "invoice" is in "invoices".
pub(crate) fn mentions(text: &str, words: &str) -> bool {
    let (letters, wanted) = (plain_numbers(text), plain_numbers(words));
    let small = |letter: &char| letter.to_lowercase().next().unwrap_or(*letter);
    let text: Vec<char> = letters.iter().map(small).collect();
    let words: Vec<char> = wanted.iter().map(small).collect();
    let (Some(first), Some(last)) = (words.first(), words.last()) else { return true };
    let is_long = words.len() >= LONG && last.is_alphabetic();
    // Whether a word or a number goes on from this letter to the next one. In "readFile", a word begins in the middle.
    let goes_on = |at: usize| match (letters.get(at), letters.get(at + 1)) {
        (Some(one), Some(other)) if one.is_ascii_digit() || other.is_ascii_digit() => {
            one.is_ascii_digit() && other.is_ascii_digit()
        }
        (Some(one), Some(other)) => {
            has_spaces(*one) && has_spaces(*other) && !(one.is_lowercase() && other.is_uppercase())
        }
        _ => false,
    };
    text.windows(words.len()).enumerate().any(|(at, found)| {
        found.first() == Some(first)
            && found == words.as_slice()
            && !at.checked_sub(1).is_some_and(goes_on)
            && (is_long || !goes_on(at + words.len() - 1))
    })
}

/// Whether a text has this word inside a longer one, such as "assistant" in "plumberassistant". Short words and numbers are
/// in many others by chance, so these do not count.
pub(crate) fn mentions_inside(text: &str, word: &str) -> bool {
    word.chars().count() >= LONG
        && word.chars().all(char::is_alphabetic)
        && text.to_lowercase().contains(&word.to_lowercase())
}

/// Whether this is a letter of a script that puts spaces between words, such as Latin, Greek and Cyrillic.
fn has_spaces(letter: char) -> bool {
    letter.is_alphabetic() && letter < '\u{590}'
}

fn plain_numbers(text: &str) -> Vec<char> {
    let letters: Vec<_> = text.chars().collect();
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
    use super::{clean, mentions, without_thoughts};

    #[test]
    fn finds_words_but_not_a_part_of_another_one() {
        for (text, words) in [
            ("Two invoices", "invoice"),
            ("getInvoice(3)", "invoice"),
            ("get_invoice", "Invoice"),
            ("npm run test", "npm run test"),
            ("in 124,950 days", "124950"),
            ("24h", "24"),
            ("端口是9090。", "端口"),
            ("cd /tmp && rm -rf x", "rm"),
        ] {
            assert!(mentions(text, words), "{words} in {text}");
        }
        for (text, words) in [
            ("npm run format", "rm"),
            ("Care makes good software", "make"),
            ("In 2012", "12"),
            ("the preinvoice", "invoice"),
        ] {
            assert!(!mentions(text, words), "{words} in {text}");
        }
    }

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

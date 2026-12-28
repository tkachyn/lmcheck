//! Text in UTF-8 that a program has read in another encoding, so that "ü" became "Ã¼".

use super::CauseKind;
use super::investigation::{Investigation, advice};
use super::parts;
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::text_of;

/// What Windows-1252 has in place of the bytes 0x80 to 0x9F. The other bytes have the same number as in Unicode.
const WINDOWS: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}',
    '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
];

impl Investigation<'_> {
    /// Gives the model the letters that were meant.
    pub(super) fn restore_letters(&mut self) -> Result<bool, Failure> {
        let mut chat = self.chat.clone();
        let mut found = Vec::new();
        for (index, message) in chat.messages.iter_mut().enumerate() {
            let Some(repaired) = text_of(message).and_then(|text| repaired(&text)) else { continue };
            parts::set_text(message, &repaired.text);
            found.push((index, repaired));
        }
        let Some((index, repaired)) = found.first() else { return Ok(false) };
        let place = match found.len() {
            1 => parts::name_of_message(&self.chat, *index),
            more => format!("{more} messages"),
        };
        let summary = format!(
            "Letters are garbled in {place}, with \"{}\" in place of \"{}\". A program has read text in UTF-8 as if it had \
             another encoding.",
            repaired.garbled, repaired.meant
        );
        if self.try_change(&chat, "With the letters that were meant".to_owned())? {
            self.conclude(
                CauseKind::Conversation,
                summary,
                advice(
                    FixKind::Request,
                    "Read the text as UTF-8 where your app gets it, such as from a file, a page or a tool.",
                    true,
                ),
            );
            return Ok(true);
        }
        self.result.also.push(summary);
        Ok(false)
    }
}

struct Repaired {
    text: String,
    /// The first letter that was garbled, as it arrived and as it was meant.
    garbled: String,
    meant: char,
}

/// The text as it was meant, if some of it was read in the wrong encoding.
fn repaired(text: &str) -> Option<Repaired> {
    /// These can follow such a letter in good text, as in «CAFÉ».
    const CLOSING: &str = "»”’…";
    let letters: Vec<char> = text.chars().collect();
    let mut result = String::with_capacity(text.len());
    let mut first = None;
    let mut rest = letters.as_slice();
    while let [letter, others @ ..] = rest {
        let Some((meant, length)) = letter_at(rest) else {
            result.push(*letter);
            rest = others;
            continue;
        };
        let (garbled, after) = rest.split_at_checked(length)?;
        if first.is_none() && !(length == 2 && garbled.iter().any(|letter| CLOSING.contains(*letter))) {
            first = Some((garbled.iter().collect(), meant));
        }
        result.push(meant);
        rest = after;
    }
    first.map(|(garbled, meant)| Repaired { text: result, garbled, meant })
}

/// The letter that was meant at the start of these, and how many letters it became.
fn letter_at(letters: &[char]) -> Option<(char, usize)> {
    let length = match byte_of(*letters.first()?)? {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let bytes: Option<Vec<u8>> = letters.get(..length)?.iter().map(|letter| byte_of(*letter)).collect();
    let meant = std::str::from_utf8(&bytes?).ok()?.chars().next()?;
    // Control characters are no letters that anyone meant.
    (!meant.is_control()).then_some((meant, length))
}

fn byte_of(letter: char) -> Option<u8> {
    if let Some(place) = WINDOWS.iter().position(|other| *other == letter) {
        return u8::try_from(0x80 + place).ok();
    }
    u8::try_from(u32::from(letter)).ok()
}

#[cfg(test)]
mod tests {
    use super::repaired;

    #[test]
    fn repairs_what_was_read_in_the_wrong_encoding() {
        for (garbled, meant) in [
            ("ZÃ¼rich", "Zürich"),
            ("It costs 5 â‚¬, itâ€™s cheap", "It costs 5 €, it’s cheap"),
            ("Ð¡Ð¾Ñ„Ð¸Ñ\u{8f}", "София"),
            ("æ\u{9d}±äº¬", "東京"),
        ] {
            assert_eq!(repaired(garbled).unwrap().text, meant);
        }
    }

    #[test]
    fn leaves_good_text_alone() {
        for text in ["Zürich", "«CAFÉ»", "“É”", "5 €", "IRMÃ", "Ünal Åsa", "東京", "São Paulo", "naïve"]
        {
            assert!(repaired(text).is_none(), "{text}");
        }
    }
}

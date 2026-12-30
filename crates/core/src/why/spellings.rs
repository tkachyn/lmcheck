//! Other ways to write a value: a model that reads "December 14, 2026" can answer with "2026-12-14".

use std::str::FromStr;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// How a date can stand in a text. W is the day of the week, and a letter twice has a leading zero or is a short name. The
/// longest come first, because a shorter one can be a part of them.
const FORMS: [&str; 17] = [
    "MMMM D, Y",
    "D MMMM Y",
    "D. MMMM Y",
    "MMMM D Y",
    "MMM D, Y",
    "D MMM Y",
    "MMM D Y",
    "MMMM DD, Y",
    "DD MMMM Y",
    "Y-MM-DD",
    "Y/MM/DD",
    "DD.MM.Y",
    "D.M.Y",
    "MM/DD/Y",
    "M/D/Y",
    "DD/MM/Y",
    "YMMDD",
];

/// What can stand between groups of three digits.
const MARKS: [&str; 8] = [",", ".", " ", "'", "\u{a0}", "\u{202f}", "_", ""];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Date {
    year: usize,
    month: usize,
    day: usize,
}

impl Date {
    /// The only date in this text, if its order is clear.
    fn read(text: &str) -> Option<Self> {
        let mut found: Vec<Self> = Vec::new();
        let tokens = tokens(text);
        for three in tokens.windows(3) {
            let [first, second, third] = three else { continue };
            let date = if let Some(month) = month(second) {
                Self::new(third, month, first)
            } else if let Some(month) = month(first) {
                Self::new(third, month, second)
            } else if first.len() == 4 {
                Self::new(first, number(second)?, third)
            } else if third.len() == 4 && text.contains(&format!("{first}.{second}.{third}")) {
                Self::new(third, number(second)?, first)
            } else {
                None
            };
            if let Some(date) = date.filter(|date| !found.contains(date)) {
                found.push(date);
            }
        }
        if let [date] = found.as_slice() { Some(*date) } else { None }
    }

    fn new(year: &str, month: usize, day: &str) -> Option<Self> {
        let date = Self { year: number(year)?, month, day: number(day)? };
        let is_date = year.len() == 4 && (1..=12).contains(&date.month) && (1..=31).contains(&date.day);
        is_date.then_some(date)
    }

    fn write(self, form: &str) -> String {
        let name = month_name(self.month);
        let short = name.get(..3).unwrap_or(name);
        // The marks of names are no letters of a name.
        let text = form.replace("MMMM", "\u{1}").replace("MMM", "\u{2}");
        let text = text.replace("DD", "\u{3}").replace("MM", "\u{4}").replace('D', &self.day.to_string());
        let text = text.replace('M', &self.month.to_string()).replace('Y', &self.year.to_string());
        let text = text.replace('\u{3}', &format!("{:02}", self.day));
        let text = text.replace('\u{4}', &format!("{:02}", self.month));
        text.replace('\u{1}', name).replace('\u{2}', short)
    }

    /// The day of the week in the calendar of today.
    fn day_name(self) -> &'static str {
        let year = if self.month < 3 { self.year.saturating_sub(1) } else { self.year };
        let shift = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4].get(self.month.saturating_sub(1)).copied();
        let day = year + year / 4 - year / 100 + year / 400 + shift.unwrap_or(0) + self.day;
        DAYS.get(day % 7).copied().unwrap_or_default()
    }
}

fn month_name(month: usize) -> &'static str {
    MONTHS.get(month.saturating_sub(1)).copied().unwrap_or_default()
}

fn number(text: &str) -> Option<usize> {
    usize::from_str(text).ok()
}

fn month(word: &str) -> Option<usize> {
    let word = word.to_lowercase();
    let is_month = |name: &&str| {
        let name = name.to_lowercase();
        name == word || name.get(..3) == Some(word.as_str())
    };
    MONTHS.iter().position(is_month).map(|index| index + 1)
}

/// Runs of digits and runs of letters, without the endings of "1st" and the like.
fn tokens(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(char::is_alphanumeric) {
        rest = rest.get(start..).unwrap_or_default();
        let is_digit = rest.starts_with(|letter: char| letter.is_ascii_digit());
        let belongs = |letter: char| letter.is_alphanumeric() && letter.is_ascii_digit() == is_digit;
        let end = rest.find(|letter: char| !belongs(letter)).unwrap_or(rest.len());
        let (token, after) = rest.split_at(end);
        if !["st", "nd", "rd", "th"].contains(&token) {
            found.push(token);
        }
        rest = after;
    }
    found
}

/// The date of a text as it is written there, if it has only one.
pub(super) fn date_in(text: &str) -> Option<String> {
    let date = Date::read(text)?;
    FORMS.iter().map(|form| date.write(form)).find(|written| text.contains(written))
}

/// All ways to write a date or a number with at least four digits. Nothing for other texts.
pub(super) fn spellings(value: &str) -> Vec<String> {
    match (Date::read(value), whole_number(value)) {
        (Some(date), _) if date_in(value).is_some_and(|written| written == value.trim()) => {
            FORMS.iter().map(|form| date.write(form)).collect()
        }
        (None, Some(digits)) => MARKS.iter().map(|mark| grouped(&digits, mark)).collect(),
        _ => Vec::new(),
    }
}

/// The other ways to write a wrong value, each with the expected one written in the same way. The longest come first.
pub(super) fn other_spellings(wrong: &str, expected: &str) -> Vec<(String, String)> {
    let mut found = match (Date::read(wrong), Date::read(expected)) {
        (Some(wrong), Some(expected)) if wrong != expected => {
            let with_day = |date: Date, form: &str, comma: &str| {
                format!("{}{comma} {}", date.day_name(), date.write(form))
            };
            let mut found = Vec::new();
            for form in FORMS {
                for comma in [",", ""] {
                    found.push((with_day(wrong, form, comma), with_day(expected, form, comma)));
                }
            }
            found.extend(FORMS.iter().map(|form| (wrong.write(form), expected.write(form))));
            found
        }
        _ => {
            let (Some(one), Some(other)) = (whole_number(wrong), whole_number(expected)) else {
                return Vec::new();
            };
            MARKS.iter().map(|mark| (grouped(&one, mark), grouped(&other, mark))).collect()
        }
    };
    // 03/04/2026 can be both of them.
    let both = spellings(expected);
    found.retain(|(one, other)| one != other && !wrong.eq_ignore_ascii_case(one) && !both.contains(one));
    found
}

/// The digits of a number with at least four, with or without marks between groups of three.
fn whole_number(text: &str) -> Option<String> {
    let text = text.trim();
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    let marks: Vec<char> = text.chars().filter(|letter| !letter.is_ascii_digit()).collect();
    let is_plain = marks.is_empty();
    let is_grouped = marks
        .first()
        .is_some_and(|mark| !mark.is_alphabetic() && text == grouped(&digits, mark.encode_utf8(&mut [0; 4])));
    let is_long = digits.len() > 3 && !digits.starts_with('0');
    (is_long && (is_plain || is_grouped)).then_some(digits)
}

fn grouped(digits: &str, mark: &str) -> String {
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text += mark;
        }
        text.push(digit);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{Date, date_in, other_spellings, spellings};

    #[test]
    fn reads_dates_whose_order_is_clear() {
        let date = Some(Date { year: 2026, month: 12, day: 7 });
        for text in [
            "2026-12-07",
            "December 7, 2026",
            "on Mon, 7 Dec 2026",
            "Dec 7th, 2026",
            "7.12.2026",
            "2026-12-07T09:30:00Z",
        ] {
            assert_eq!(Date::read(text), date, "{text}");
        }
        for text in ["12/07/2026", "7 of 2026", "2026-13-07", "2026-12-07 to 2026-12-09", "1.2.3", "may 2026"]
        {
            assert_eq!(Date::read(text), None, "{text}");
        }
    }

    #[test]
    fn writes_the_expected_value_in_the_same_way() {
        let found = other_spellings("2026-12-14", "2026-12-17");
        let has = |one: &str, other: &str| found.contains(&(one.to_owned(), other.to_owned()));
        assert!(has("Monday, December 14, 2026", "Thursday, December 17, 2026"), "{found:?}");
        assert!(has("14 Dec 2026", "17 Dec 2026") && has("12/14/2026", "12/17/2026"));
        assert!(!found.iter().any(|(one, _)| one == "2026-12-14"));

        // Both can be written as 03/04/2026.
        let found = other_spellings("2026-04-03", "2026-03-04");
        assert!(
            found.iter().all(|(one, _)| !["03/04/2026", "04/03/2026"].contains(&one.as_str())),
            "{found:?}"
        );
        assert_eq!(date_in("It is on 7 Dec 2026."), Some("7 Dec 2026".to_owned()));
        assert!(spellings("9100").contains(&"9 100".to_owned()) && spellings("on 9100 days").is_empty());

        let found = other_spellings("12500", "9100");
        assert!(found.contains(&("12,500".to_owned(), "9,100".to_owned())), "{found:?}");
        assert!(other_spellings("12,500", "9100").contains(&("12500".to_owned(), "9100".to_owned())));
        for (wrong, expected) in [("12", "14"), ("Oslo", "Bergen"), ("2026-12-14", "Bergen"), ("1.5", "2500")]
        {
            assert_eq!(other_spellings(wrong, expected), [], "{wrong}");
        }
    }
}

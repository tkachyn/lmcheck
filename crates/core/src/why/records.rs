//! Reads the fields of what a tool returned, whatever form the app wrote it in.

use serde_json::Value;

/// The fields of one thing, in their order.
pub(super) type Record = Vec<(String, String)>;

/// The things in a result: objects of JSON, rows of a table, or lines with a name and a value.
pub(super) fn records(text: &str) -> Vec<Record> {
    let text = text.trim();
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        let mut found = Vec::new();
        collect(&value, &mut found);
        return found;
    }
    let rows = rows(text);
    if rows.is_empty() { lines(text).into_iter().collect() } else { rows }
}

/// Every object that has a value of its own, the outer ones first.
fn collect(value: &Value, found: &mut Vec<Record>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect(item, found)),
        Value::Object(fields) => {
            let own: Record =
                fields.iter().filter_map(|(name, value)| Some((name.clone(), plain(value)?))).collect();
            if !own.is_empty() {
                found.push(own);
            }
            fields.values().for_each(|value| collect(value, found));
        }
        _ => {}
    }
}

/// A single value as a text, and nothing for lists and objects.
fn plain(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Null => Some(String::new()),
        Value::Bool(_) | Value::Number(_) => Some(value.to_string()),
        _ => None,
    }
}

/// The rows of the first table with bars, tabs, semicolons or commas between its columns.
fn rows(text: &str) -> Vec<Record> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    for mark in ['|', '\t', ';', ','] {
        let cells = |line: &str| -> Vec<String> {
            line.trim_matches(mark).split(mark).map(|cell| cell.trim().trim_matches('"').to_owned()).collect()
        };
        let is_name = |cell: &String| {
            !cell.is_empty()
                && cell.chars().count() < 40
                && !cell.contains(|letter: char| ".:!?".contains(letter))
        };
        let Some(first) = lines.iter().position(|line| line.contains(mark)) else { continue };
        let Some(names) = lines.get(first).map(|line| cells(line)) else { continue };
        if names.len() < 2 || !names.iter().all(is_name) {
            continue;
        }
        let is_line = |cells: &[String]| {
            cells.iter().all(|cell| !cell.is_empty() && cell.chars().all(|letter| "-:=".contains(letter)))
        };
        let rest = lines.iter().skip(first + 1).map(|line| cells(line));
        let rows = rest.take_while(|cells| cells.len() == names.len()).filter(|cells| !is_line(cells));
        let rows: Vec<Record> = rows.map(|cells| names.iter().cloned().zip(cells).collect()).collect();
        if !rows.is_empty() {
            return rows;
        }
    }
    Vec::new()
}

/// Lines such as "Caretaker: Mr. Albers", if they are most of the text.
fn lines(text: &str) -> Option<Record> {
    const LONGEST_NAME: usize = 40;
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let pair = |line: &&str| {
        let line = line.trim_start_matches(['-', '*', ' ']);
        let (name, value) = line.split_once([':', '='])?;
        let name = name.trim().trim_matches('*');
        let is_name = !name.is_empty() && name.chars().count() < LONGEST_NAME && !name.contains("//");
        is_name.then(|| (name.to_owned(), value.trim().trim_matches('*').trim().to_owned()))
    };
    let found: Record = lines.iter().filter_map(pair).collect();
    (found.len() > 1 && found.len() * 2 > lines.len()).then_some(found)
}

/// The words of the name of a field, such as "contact" and "phone" in `contact_phone` and `contactPhone`.
pub(super) fn words_of_field(name: &str) -> Vec<String> {
    let mut words = String::new();
    let mut was_small = false;
    for letter in name.chars() {
        if letter.is_uppercase() && was_small {
            words.push(' ');
        }
        was_small = letter.is_lowercase();
        if letter.is_alphanumeric() { words.extend(letter.to_lowercase()) } else { words.push(' ') }
    }
    words.split_whitespace().map(str::to_owned).collect()
}

/// Whether two names of fields mean the same: `id` in a record is `tenant_id` in a call.
pub(super) fn is_same_field(one: &str, other: &str) -> bool {
    let (one, other) = (words_of_field(one), words_of_field(other));
    let is_id = |words: &[String]| words.last().is_some_and(|word| word == "id");
    !one.is_empty() && (one == other || is_id(&one) && is_id(&other) && (one.len() == 1 || other.len() == 1))
}

#[cfg(test)]
mod tests {
    use super::{is_same_field, records};

    fn value(text: &str, place: usize, name: &str) -> Option<String> {
        let found = records(text);
        found.get(place)?.iter().find(|(other, _)| other == name).map(|(_, value)| value.clone())
    }

    #[test]
    fn reads_objects_tables_and_lines() {
        let nested = r#"{"count": 2, "items": [{"id": "A-1", "vet": null}, {"id": "A-2", "tags": []}]}"#;
        assert_eq!(value(nested, 1, "vet").as_deref(), Some(""));
        assert_eq!(value(nested, 2, "id").as_deref(), Some("A-2"));
        let table = "| id | name |\n| --- | --- |\n| A-1 | Rufus |\n| A-2 | Bella |";
        assert_eq!(value(table, 1, "name").as_deref(), Some("Bella"));
        assert_eq!(value("id,name\nA-1,Rufus", 0, "name").as_deref(), Some("Rufus"));
        assert_eq!(value("Name: Rufus\n**Vet:** Dr. Ade", 0, "Vet").as_deref(), Some("Dr. Ade"));
        assert!(records("The shop opens at 9, and closes at 5.\nAsk there: always.\nIt is new.").is_empty());
    }

    #[test]
    fn the_name_of_an_id_can_be_short() {
        assert!(is_same_field("id", "tenant_id") && is_same_field("tenantId", "tenant_id"));
        assert!(!is_same_field("owner_id", "tenant_id") && !is_same_field("name", "file_name"));
    }
}

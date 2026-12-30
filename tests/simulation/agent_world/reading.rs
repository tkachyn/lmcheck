//! How the made-up model reads its prompt: who said what, and which values stand where.

use serde_json::{Map, Value};

use super::domains::Domain;

pub const CHAT_ML: [&str; 3] = ["<|im_start|>", "\n", "<|im_end|>"];
pub const LLAMA: [&str; 3] = ["<|start_header_id|>", "<|end_header_id|>\n\n", "<|eot_id|>"];
pub const CALL: [&str; 2] = ["<tool_call>\n", "\n</tool_call>"];
pub const TOOLS: [&str; 2] = ["<tools>\n", "\n</tools>"];

#[derive(Debug, Clone, Default)]
pub struct Part {
    pub role: String,
    pub text: String,
    pub calls: Vec<(String, Value)>,
    /// For the result of a tool: the arguments of its call.
    pub asked: Option<(String, Value)>,
}

/// What a text says about one thing.
#[derive(Debug, Clone, Default)]
pub struct Record {
    pub ids: Vec<String>,
    pub fields: Vec<(String, String)>,
    /// The part of the prompt in which it stands.
    pub part: usize,
    pub is_from_model: bool,
}

impl Record {
    pub fn get(&self, label: &str) -> Option<&str> {
        self.fields.iter().rev().find(|(one, _)| one == label).map(|(_, value)| value.as_str())
    }
}

pub fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let rest = &text[text.find(start)? + start.len()..];
    Some(rest.split(end).next().unwrap_or(rest))
}

/// The messages of a prompt, and the tools that it shows.
pub fn parts_of(prompt: &str) -> (Vec<Part>, Vec<Value>) {
    let mut tools = Vec::new();
    let marks = if prompt.contains(CHAT_ML[0]) { CHAT_ML } else { LLAMA };
    let mut parts: Vec<Part> = Vec::new();
    for piece in prompt.split(marks[0]).filter(|piece| !piece.trim().is_empty()) {
        let (role, rest) = piece.split_once(marks[1]).unwrap_or(("user", piece));
        let role = if role.len() > 12 { "user" } else { role };
        let text = rest.split(marks[2]).next().unwrap_or(rest);
        let mut kept = String::new();
        let mut calls = Vec::new();
        for (index, piece) in text.split(CALL[0].trim_end()).enumerate() {
            let (call, after) = piece.split_once(CALL[1].trim_start()).unwrap_or((piece, ""));
            match serde_json::from_str::<Value>(call.trim()) {
                Ok(call) if index > 0 && role == "assistant" => {
                    let arguments = match &call["arguments"] {
                        Value::String(text) => serde_json::from_str(text).unwrap_or_default(),
                        other => other.clone(),
                    };
                    calls.push((call["name"].as_str().unwrap_or_default().to_owned(), arguments));
                    kept.push_str(after);
                }
                _ => kept.push_str(piece),
            }
        }
        if let Some(shown) = between(&kept, TOOLS[0], TOOLS[1]).filter(|_| role == "system") {
            tools.extend(shown.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()));
            kept = kept.split("\n\n# Tools").next().unwrap_or_default().to_owned();
        }
        let role = if role == "ipython" { "tool" } else { role }.to_owned();
        parts.push(Part { role, text: kept.trim().to_owned(), calls, asked: None });
    }
    // The model writes on from here.
    if parts
        .last()
        .is_some_and(|part| part.role == "assistant" && part.text.is_empty() && part.calls.is_empty())
    {
        parts.pop();
    }
    let mut open: Vec<(String, Value)> = Vec::new();
    for part in &mut parts {
        match part.role.as_str() {
            "assistant" => open.clone_from(&part.calls),
            "tool" if !open.is_empty() => part.asked = Some(open.remove(0)),
            _ => {}
        }
    }
    let tools = tools
        .into_iter()
        .map(|mut tool| if tool["function"].is_object() { tool["function"].take() } else { tool });
    let tools = tools.filter(|tool| tool["name"].is_string()).collect();
    (parts, tools)
}

/// Where these words stand in a text, not as a part of longer ones.
pub fn find_words(text: &str, words: &str) -> Option<usize> {
    let is_free = |letter: Option<char>| letter.is_none_or(|letter| !letter.is_alphanumeric());
    text.match_indices(words)
        .find(|(at, _)| {
            is_free(text[..*at].chars().next_back()) && is_free(text[at + words.len()..].chars().next())
        })
        .map(|(at, _)| at)
}

/// Reads the values in a text. Knows the words of the trade, but not what is true.
pub struct Reader {
    pub domain: &'static Domain,
    pub labels: Vec<String>,
}

fn plain(key: &str) -> String {
    key.trim().trim_matches(['"', '*', '-', ' ']).replace('_', " ").to_lowercase()
}

impl Reader {
    pub fn new(domain: &'static Domain) -> Self {
        let mut labels: Vec<_> = domain.fields.iter().map(|(field, _)| field.replace('_', " ")).collect();
        // The longest first, because some labels are parts of others.
        labels.sort_by_key(|label| std::cmp::Reverse(label.len()));
        Self { domain, labels }
    }

    fn is_id(&self, key: &str) -> bool {
        let key = plain(key);
        key == "name" || key == "id" || key == plain(&self.domain.id_field())
    }

    /// The names and ids in a text, in their order.
    pub fn mentions(&self, text: &str) -> Vec<String> {
        let mut found: Vec<(usize, String)> = Vec::new();
        for name in self.domain.names {
            if let Some(at) = find_words(text, name) {
                found.push((at, name.to_owned()));
            }
        }
        let is_end = |letter: char| letter.is_whitespace() || ",?!\"':()|;".contains(letter);
        if self.domain.prefix.is_empty() {
            for (at, _) in text.match_indices("services/") {
                let id = text[at..].split(is_end).next().unwrap_or_default();
                found.retain(|(place, _)| !(at..at + id.len()).contains(place));
                found.push((at, id.trim_end_matches('.').to_owned()));
            }
        } else {
            for (at, _) in text.match_indices(&format!("{}-", self.domain.prefix)) {
                let id: String =
                    text[at..].chars().take_while(|one| one.is_alphanumeric() || *one == '-').collect();
                found.push((at, id));
            }
        }
        found.sort();
        found.dedup();
        found.into_iter().map(|(_, what)| what).collect()
    }

    /// The label that a text asks for: the longest one that it contains.
    pub fn label(&self, text: &str) -> Option<&str> {
        self.labels.iter().find(|label| find_words(text, label).is_some()).map(String::as_str)
    }

    fn add(&self, record: &mut Record, key: &str, value: &str) {
        let value = value.trim().trim_end_matches(',').trim_matches('"');
        let key = plain(key);
        if self.is_id(&key) {
            record.ids.push(value.to_owned());
        } else if self.labels.contains(&key) && !value.is_empty() && value != "null" {
            record.fields.push((key, value.to_owned()));
        }
    }

    fn walk(&self, value: &Value, found: &mut Vec<Record>) {
        match value {
            Value::Object(object) => {
                let mut record = Record::default();
                for (key, value) in object {
                    match value {
                        Value::Object(_) | Value::Array(_) => self.walk(value, found),
                        Value::String(text) => self.add(&mut record, key, text),
                        other => self.add(&mut record, key, &other.to_string()),
                    }
                }
                found.push(record);
            }
            Value::Array(all) => all.iter().for_each(|one| self.walk(one, found)),
            _ => {}
        }
    }

    /// Sentences such as "The rack of Greta Vogt is C-14."
    fn sentences(&self, line: &str, found: &mut Vec<Record>) {
        for label in &self.labels {
            let words = format!("{label} of ");
            for (at, _) in line.match_indices(&words) {
                let rest = &line[at + words.len()..];
                let Some((who, rest)) = rest.split_once(" is ") else { continue };
                let who = self.mentions(who);
                let end = rest.find(". ").or_else(|| rest.find(" Is ")).unwrap_or(rest.len());
                let value = rest[..end].trim().trim_end_matches('.');
                if let [who] = who.as_slice() {
                    found.push(Record {
                        ids: vec![who.clone()],
                        fields: vec![(label.clone(), value.to_owned())],
                        ..Record::default()
                    });
                }
            }
        }
    }

    /// JSON that is not complete, or stands within other text.
    fn pairs(&self, line: &str, record: &mut Record, found: &mut Vec<Record>) {
        let mut rest = line;
        while let Some(end) = rest.find("\":") {
            let start = rest[..end].rfind('"').map_or(0, |start| start + 1);
            if rest[..start].contains('{') {
                found.push(std::mem::take(record));
            }
            let key = &rest[start..end];
            rest = rest[end + 2..].trim_start();
            let value = match rest.strip_prefix('"') {
                Some(text) => match text.split_once('"') {
                    Some((value, _)) => value,
                    // What is cut off is no value.
                    None => return,
                },
                None => rest.split([',', '}']).next().unwrap_or(rest),
            };
            if !value.starts_with(['{', '[']) {
                self.add(record, key, value);
            }
        }
    }

    pub fn records(&self, text: &str) -> Vec<Record> {
        let mut found = Vec::new();
        if let Ok(value) = serde_json::from_str::<Value>(text)
            && (value.is_object() || value.is_array())
        {
            self.walk(&value, &mut found);
            return found;
        }
        let mut record = Record::default();
        let mut head: Option<Vec<String>> = None;
        for line in text.lines() {
            let line = line.trim();
            if line.contains(" | ") {
                let cells: Vec<_> =
                    line.trim_matches('|').split('|').map(|cell| cell.trim().to_owned()).collect();
                let known = |cell: &&String| self.is_id(cell) || self.labels.contains(&plain(cell));
                if cells.iter().filter(known).count() > 1 {
                    head = Some(cells);
                } else if let Some(head) = head.as_ref().filter(|_| !line.contains("---")) {
                    let mut row = Record::default();
                    head.iter().zip(&cells).for_each(|(key, value)| self.add(&mut row, key, value));
                    found.push(row);
                }
                continue;
            }
            if line.is_empty() {
                found.push(std::mem::take(&mut record));
            } else if line.contains("\":") {
                self.pairs(line, &mut record, &mut found);
            } else if let Some((key, value)) = line.split_once(" = ").or_else(|| line.split_once(": "))
                && (self.is_id(key) || self.labels.contains(&plain(key)))
            {
                self.add(&mut record, key, value);
            } else if line.contains(" of ") {
                self.sentences(line, &mut found);
            } else if line.len() < 90
                && line.to_lowercase().trim_start_matches("# ").starts_with(self.domain.thing)
            {
                let ids = self.mentions(line);
                if !ids.is_empty() {
                    found.push(std::mem::replace(&mut record, Record { ids, ..Record::default() }));
                }
            }
        }
        found.push(record);
        found.retain(|record| !record.ids.is_empty() || !record.fields.is_empty());
        found
    }
}

/// The name of whatever a call was about.
pub fn subject(arguments: &Value) -> Vec<String> {
    let empty = Map::new();
    let values = arguments.as_object().unwrap_or(&empty).values();
    values.filter_map(Value::as_str).map(str::to_owned).collect()
}

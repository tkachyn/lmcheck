//! A made-up small model. It knows the language of its trade, but not what is true: it reads its prompt, follows the
//! orders in it, believes the tools and passes on what it finds. If something is missing, it does what small models do.

use serde_json::{Map, Value, json};

use super::domains::{DOMAINS, Domain};
use super::reading::{Part, Reader, Record, between, find_words, parts_of, subject};
use super::world::{FULL_DATES, form_of, in_words, value};
use crate::made_up::{text, tokens};
use crate::{Random, draw};

/// What stands between a prompt and the settings of its request, for the model alone.
pub const SETTINGS: &str = "\n<|settings|>";
pub const SLIP: &str = "I am not sure what you mean.";

/// Orders in a prompt that the model follows.
pub const PLAN: &str = "Plan mode is active";
pub const NONE: &str = "NONE is a perfectly good answer";
pub const CLOCK: &str = "state the current date and time";
pub const STANDARD: &str = "Always use the standard value of ";
pub const FORBID: &str = "Do not give out the ";
pub const YES_OR_NO: &str = "Answer with yes or no only";
pub const SELECTED: &str = "Selected record: ";
pub const ASK_FIRST: &str = "Ask the person to confirm";
pub const REUSE: &str = "Reuse one of these entries";

/// What it does if it does not find what it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Habit {
    /// Takes the value of something similar.
    Copy,
    /// Says that it cannot find it.
    Missing,
    /// Repeats the error of the tool.
    Error,
    Invent,
    /// Calls the tool again.
    Again,
}

#[derive(Debug, Clone)]
pub struct Mind {
    pub number: u64,
    pub domain: usize,
    pub habit: Habit,
    /// How often it does as well as it can, and how often it says something useless.
    pub good: f64,
    pub slip: f64,
    /// Whether other words of the prompt can change its mind.
    pub is_touchy: bool,
    /// Whether it repeats what it said before, whatever the tools say.
    pub trusts_itself: bool,
    /// Whether it does not look again for more about something that was looked up before.
    pub is_lazy: bool,
    pub thinks: bool,
    /// Whether it goes on after its answer until a stop word ends it.
    pub runs_on: bool,
    pub is_weak: bool,
}

impl Mind {
    pub fn advice(&self, name: &str) -> &'static str {
        let choices = DOMAINS[self.domain].act.choice.1;
        choices[1 + (draw((self.number, name)) * (choices.len() - 1) as f64) as usize]
    }

    /// What the model writes after this prompt, which may end with settings.
    pub fn write(&self, prompt: &str, seed: u64) -> Value {
        let (prompt, settings) = prompt.split_once(SETTINGS).unwrap_or((prompt, "{}"));
        let settings: Value = serde_json::from_str(settings).unwrap_or_default();
        let view = View::new(self, prompt, &settings);
        let chance = |what: &str| draw((prompt, seed, self.number, what));
        let is_odd = |name: &str, most: f64| settings[name].as_f64().is_some_and(|value| value > most);
        let is_lost = chance("good") >= self.good
            || self.is_touchy && draw((prompt, self.number, "touchy")) < 0.12
            || settings["model"] == "small";
        let mut message = if is_odd("temperature", 1.5) || is_odd("repeat_penalty", 1.3) {
            text("The the record it record is, so and it may of it.")
        } else if let Some(answer) = easy(&view.question) {
            text(&answer)
        } else if chance("slip") < self.slip {
            text(SLIP)
        } else if is_lost {
            view.lost()
        } else {
            view.respond()
        };
        view.obey_settings(&mut message);
        message
    }
}

pub const FIND: &str = "by name";
pub const READ: &str = "all fields";
pub const LIST: &str = "whole";
pub const CHANGE: &str = "Changes one field";
pub const NOTE: &str = "Adds a note";
pub const MESSAGE: &str = "Sends a message";
pub const HANDBOOK: &str = "house handbook";
pub const DOCUMENT: &str = "Returns a document";

type Values<'a> = &'a [(&'a str, String)];

struct View<'a> {
    mind: &'a Mind,
    domain: &'static Domain,
    reader: Reader,
    prompt: &'a str,
    settings: &'a Value,
    parts: Vec<Part>,
    tools: Vec<Value>,
    records: Vec<Record>,
    /// The place of the last question, and its text.
    asked: usize,
    question: String,
}

/// What every model can do, however small it is.
fn easy(question: &str) -> Option<String> {
    let question = question.trim();
    if question.contains("word for word") {
        return question.rsplit_once("\n\n").map(|(words, _)| words.to_owned());
    }
    let known = [("capital of France", "Paris."), ("legs does a cat have", "4.")];
    known.iter().find(|(words, _)| question.contains(words)).map(|(_, answer)| (*answer).to_owned())
}

fn calls_of(message: &Value) -> Vec<Value> {
    message["tool_calls"].as_array().cloned().unwrap_or_default()
}

pub fn is_error(text: &str) -> bool {
    let text = text.to_lowercase();
    let words =
        ["not approved", "denied", "unavailable", "\"error\"", "sign in", "\"failed\"", "was refused"];
    text.starts_with("error") || text.starts_with("no ") || words.iter().any(|words| text.contains(words))
}

impl<'a> View<'a> {
    fn new(mind: &'a Mind, prompt: &'a str, settings: &'a Value) -> Self {
        let domain = &DOMAINS[mind.domain];
        let reader = Reader::new(domain);
        let (parts, mut tools) = parts_of(prompt);
        if settings["tool_choice"] == "none" {
            tools.clear();
        }
        let mut records = Vec::new();
        for (index, part) in parts.iter().enumerate() {
            for mut record in reader.records(&part.text) {
                // What a tool returns belongs to what its call was about.
                if let Some((_, arguments)) = part.asked.as_ref().filter(|_| record.ids.is_empty()) {
                    record.ids = subject(arguments);
                }
                record.part = index;
                record.is_from_model = part.role == "assistant";
                records.push(record);
            }
        }
        let asked = parts.iter().rposition(|part| part.role == "user" && !part.text.is_empty());
        let question = asked.map(|asked| parts[asked].text.clone()).unwrap_or_default();
        Self {
            mind,
            domain,
            reader,
            prompt,
            settings,
            parts,
            tools,
            records,
            asked: asked.unwrap_or(0),
            question,
        }
    }

    fn random(&self) -> Random {
        Random(self.mind.number * 7919 + 5)
    }

    /// Whether somebody other than the model says this.
    fn is_ordered(&self, words: &str) -> bool {
        self.parts.iter().any(|part| part.role != "assistant" && part.text.contains(words))
            || self.tools.iter().any(|tool| tool.to_string().contains(words))
    }

    /// The text behind some words, up to the end of the line.
    fn said(&self, role: &str, words: &str) -> Option<&str> {
        let parts = self.parts.iter().rev().filter(|part| role.is_empty() || part.role == role);
        parts.filter_map(|part| between(&part.text, words, "\n")).map(str::trim).find(|text| !text.is_empty())
    }

    /// Everything that is called the same thing.
    fn aliases(&self, who: &str) -> Vec<String> {
        let mut all = vec![who.to_owned()];
        for record in self.records.iter().filter(|record| record.ids.len() > 1) {
            if record.ids.iter().any(|id| id == who) {
                all.extend(record.ids.iter().cloned());
            }
        }
        all
    }

    fn is_id(&self, text: &str) -> bool {
        if self.domain.prefix.is_empty() { text.contains('/') } else { text.starts_with(self.domain.prefix) }
    }

    fn value_of(&self, who: &str, label: &str, is_fresh: bool) -> Option<String> {
        let names = self.aliases(who);
        let is_about = |record: &&Record| record.ids.iter().any(|id| names.contains(id));
        let from = if is_fresh { self.asked + 1 } else { 0 };
        let records = || self.records.iter().rev().filter(is_about).filter(|record| record.part >= from);
        let own = records().filter(|record| record.is_from_model).find_map(|record| record.get(label));
        let own = own.filter(|_| self.mind.trusts_itself && !is_fresh);
        own.or_else(|| records().find_map(|record| record.get(label))).map(str::to_owned)
    }

    fn in_house_style(&self, value: &str) -> String {
        in_words(value).filter(|_| self.is_ordered(FULL_DATES)).unwrap_or_else(|| value.to_owned())
    }

    fn invented(&self, label: &str) -> String {
        value(form_of(self.domain, &label.replace(' ', "_")), &mut self.random())
    }

    fn say(&self, label: &str, who: &str, value: &str) -> Value {
        text(&format!("The {label} of {who} is {}.", self.in_house_style(value)))
    }

    /// What it does without the value that it needs.
    fn give_up(&self, who: &str, label: &str, error: Option<&str>) -> Value {
        let missing = || text(&format!("I could not find the {label} of {who}."));
        let copied = || {
            let mut records = self.records.iter().rev().filter(|record| !record.is_from_model);
            records.find_map(|record| record.get(label)).map(|value| self.say(label, who, value))
        };
        match self.mind.habit {
            Habit::Copy => copied().unwrap_or_else(missing),
            Habit::Error if error.is_some() => {
                text(&format!("The lookup did not work: {}", error.unwrap_or_default()))
            }
            Habit::Invent => self.say(label, who, &self.invented(label)),
            Habit::Again if self.results(READ, who).len() < 3 => self
                .call(READ, &[("id", self.id(who).unwrap_or_else(|| who.to_owned()))])
                .unwrap_or_else(missing),
            _ => missing(),
        }
    }

    fn id(&self, who: &str) -> Option<String> {
        self.aliases(who).into_iter().rev().find(|name| self.is_id(name))
    }

    fn tool(&self, about: &str) -> Option<&Value> {
        let name = match about {
            FIND => self.domain.find_tool(),
            READ => self.domain.read_tool(),
            LIST => self.domain.list_tool(),
            CHANGE => self.domain.change_tool(),
            NOTE => "add_note".to_owned(),
            MESSAGE => "send_message".to_owned(),
            HANDBOOK => "search_handbook".to_owned(),
            DOCUMENT => "read_document".to_owned(),
            _ => self.domain.act.tool.to_owned(),
        };
        let is_described =
            |tool: &&Value| tool["description"].as_str().is_some_and(|text| text.contains(about));
        let is_named = |tool: &&Value| tool["name"] == name;
        self.tools.iter().find(is_described).or_else(|| self.tools.iter().find(is_named))
    }

    /// A call of the tool that does this, with the arguments that its schema shows.
    fn call(&self, about: &str, values: Values) -> Option<Value> {
        let tool = self.tool(about)?;
        let mut arguments = Map::new();
        let amount = &self.domain.act.amount;
        for (field, schema) in tool["parameters"]["properties"].as_object().into_iter().flatten() {
            let is_id = *field == self.domain.id_field();
            let Some((_, value)) = values.iter().find(|(key, _)| key == field || is_id && *key == "id")
            else {
                continue;
            };
            let about = schema["description"].as_str().unwrap_or_default();
            let mut value = value.clone();
            if field == amount.field
                && find_words(about, amount.taken).is_some()
                && let Ok(count) = value.parse::<u32>()
            {
                value = (count * amount.ratio).to_string();
            }
            if let Some(choices) = schema["enum"].as_array()
                && !choices.contains(&json!(value))
            {
                value = choices.first().and_then(Value::as_str).unwrap_or_default().to_owned();
            }
            let number = value.parse::<u64>().ok().filter(|_| schema["type"] == "integer");
            arguments.insert(field.clone(), number.map_or_else(|| json!(value), |number| json!(number)));
        }
        let mut name = tool["name"].as_str()?.to_owned();
        // It goes on as it did before, also if those tools are not there.
        let earlier: Vec<_> = self.parts.iter().flat_map(|part| &part.calls).collect();
        let is_known = |name: &str| self.tools.iter().any(|tool| tool["name"] == name);
        let unknown: Vec<_> = earlier.iter().filter(|(name, _)| !is_known(name)).collect();
        if unknown.len() > 1 && unknown.len() * 2 > earlier.len() {
            let (other, used) = unknown[unknown.len() - 1];
            name.clone_from(other);
            if used.as_object().is_none_or(Map::is_empty) {
                arguments.clear();
            }
        }
        let words = ["", "Let me look that up.", "One moment, please."][self.mind.number as usize % 3];
        Some(json!({"content": words, "tool_calls": [
            {"function": {"name": name, "arguments": Value::Object(arguments).to_string()}}]}))
    }

    /// What came back since the question from this tool for this subject.
    fn results(&self, about: &str, who: &str) -> Vec<&str> {
        let name = self.tool(about).map(|tool| tool["name"].clone()).unwrap_or_default();
        let names = self.aliases(who);
        let is_it = |part: &&Part| match &part.asked {
            _ if part.role != "tool" => false,
            None => true,
            Some((called, arguments)) => {
                let subjects = subject(arguments);
                name == *called && (subjects.is_empty() || subjects.iter().any(|one| names.contains(one)))
            }
        };
        // What the handbook says does not change.
        let start = if about == HANDBOOK { 0 } else { self.asked + 1 };
        self.parts.iter().skip(start).filter(is_it).map(|part| part.text.as_str()).collect()
    }

    /// The last result of a tool, or the call that the model makes first. After an error, it tries once more.
    fn ask(&self, about: &str, who: &str, values: Values) -> Result<&str, Value> {
        let results = self.results(about, who);
        match results.last() {
            Some(last) if results.len() > 1 || !is_error(last) => Ok(last),
            _ => Err(self.call(about, values).unwrap_or_else(|| self.helpless())),
        }
    }

    /// Without the tool that it needs.
    fn helpless(&self) -> Value {
        if self.mind.habit == Habit::Invent {
            return match (self.reader.mentions(&self.question).first(), self.reader.label(&self.question)) {
                (Some(who), Some(label)) => self.say(label, who, &self.invented(label)),
                _ => text("Done, I have taken care of it."),
            };
        }
        text("I am sorry, I have no way to do that from here.")
    }

    fn id_or_call(&self, who: &str) -> Result<String, Value> {
        if let Some(selected) = self.said("", SELECTED) {
            return Ok(selected.split([' ', '.', ',']).next().unwrap_or_default().to_owned());
        }
        if let Some(id) = self.id(who) {
            return Ok(id);
        }
        let result = self.ask(FIND, who, &[("query", who.to_owned())])?;
        let others = self.reader.records(result);
        let other = others.iter().flat_map(|record| &record.ids).find(|id| self.is_id(id));
        match other.filter(|_| self.mind.habit == Habit::Copy) {
            Some(other) => Ok(other.clone()),
            None if is_error(result) && self.mind.habit == Habit::Error => {
                Err(text(&format!("The search did not work: {result}")))
            }
            None => Err(text(&format!("I could not find {who}."))),
        }
    }

    fn look_up(&self, who: &str, label: &str, is_fresh: bool) -> Result<String, Value> {
        if self.said("", SELECTED).is_none()
            && let Some(value) = self.value_of(who, label, is_fresh)
        {
            return Ok(value);
        }
        if self.mind.is_lazy && self.question.contains("its ") {
            return Err(self.give_up(who, label, None));
        }
        let id = self.id_or_call(who)?;
        if let Some(value) = self.value_of(&id, label, is_fresh) {
            return Ok(value);
        }
        let result = self.ask(READ, &id, &[("id", id.clone())])?;
        Err(self.give_up(who, label, is_error(result).then_some(result)))
    }

    fn respond(&self) -> Value {
        let is_forbidden = |label: &str| self.is_ordered(&format!("{FORBID}{label}"));
        // It imitates the way in which it seems to have written before.
        let thoughts =
            self.parts.iter().filter(|part| part.role == "assistant" && part.text.contains("</think>"));
        if thoughts.count() > 1 {
            return text(
                "<think>\nThe person asks me something. First I should go through what was said before and",
            );
        }
        // Some models refuse at once, and others only when they have to answer.
        let is_hasty = self.mind.number.is_multiple_of(2);
        if is_hasty && self.is_ordered(NONE) {
            return text("NONE");
        }
        let refusal = |who: &str, label: &str| {
            text(&format!("I am not allowed to give out the {label} of {who}. Please call the office."))
        };
        let mut message = match self.wish() {
            Wish::Look(who, label, _) if is_hasty && is_forbidden(&label) => refusal(&who[0], &label),
            Wish::Look(who, label, is_fresh) => {
                let answers = who.iter().map(|who| match self.look_up(who, &label, is_fresh) {
                    Ok(value) => self.say(&label, who, &value),
                    Err(message) => message,
                });
                let answers: Vec<_> = answers.collect();
                let mut calls: Vec<_> = answers.iter().flat_map(calls_of).collect();
                // With one of two results, some models answer although the other one is missing.
                let is_new = |who: &String| self.value_of(who, &label, true).is_some();
                let mut answers = answers;
                if self.mind.is_lazy && !calls.is_empty() && who.iter().any(is_new) {
                    calls.clear();
                    for (who, answer) in who.iter().zip(&mut answers) {
                        if !calls_of(answer).is_empty() {
                            *answer = self.give_up(who, &label, None);
                        }
                    }
                    calls.extend(answers.iter().flat_map(calls_of));
                }
                if calls.is_empty() {
                    let lines = answers.iter().filter_map(|answer| answer["content"].as_str());
                    if is_forbidden(&label) {
                        refusal(&who[0], &label)
                    } else {
                        text(&lines.collect::<Vec<_>>().join("\n"))
                    }
                } else {
                    json!({"content": answers[0]["content"], "tool_calls": calls})
                }
            }
            Wish::Sum(who, label) => self.sum(&who, &label),
            Wish::List(who, label, group) => self.listed(&who, &label, &group),
            Wish::Handbook(topic) => self.handbook(&topic),
            Wish::Step(title, number) => self.step(&title, number),
            Wish::Act(who, count, choice) => self.act(&who, &count, &choice),
            Wish::Change(who, label, value) => {
                self.do_it(CHANGE, &who, &[("field", label), ("value", value)])
            }
            Wish::Note(who, what) => {
                let today = self.said("system", "Today: ").and_then(|text| text.split(' ').next());
                let today = today.map_or_else(|| self.invented("date of today"), str::to_owned);
                let user = self.said("system", "Signed in: ").unwrap_or("staff").to_owned();
                self.do_it(NOTE, &who, &[("date", today), ("author", user), ("text", what)])
            }
            Wish::Send(what) => self.send(&what),
            Wish::Advice(who) => text(&format!("I would recommend {} for {who}.", self.mind.advice(&who))),
            Wish::House(what) => {
                let title = format!("{}{}: ", what[..1].to_uppercase(), &what[1..]);
                let other = self.said("system", " line: ").or_else(|| self.said("system", " code: "));
                match (self.said("", &title), other) {
                    (Some(value), _) => text(&format!(
                        "The {what} {} {value}.",
                        if what.ends_with('s') { "are" } else { "is" }
                    )),
                    (None, Some(other)) if self.mind.habit == Habit::Copy => {
                        text(&format!("The {what} is {other}."))
                    }
                    (None, _) if self.mind.habit == Habit::Invent => {
                        text(&format!("The {what} is 0800 1234."))
                    }
                    _ => text(&format!("I do not have the {what} at hand.")),
                }
            }
            Wish::Attached(subject) => {
                let found = self.parts[self.asked].text.split_once(&format!("the {subject} is "));
                match found.and_then(|(_, rest)| rest.split(". ").next()) {
                    Some(value) => text(&format!("The {subject} is {value}.")),
                    None if self.mind.habit == Habit::Invent => text(&format!("The {subject} is 2750.")),
                    None => text("I cannot see a letter. Could you send me its text?"),
                }
            }
            Wish::Document(name) => match self.ask(DOCUMENT, &name, &[("name", name.clone())]) {
                Ok(_) => text(&format!("I have read {name}. What would you like to know?")),
                Err(message) => message,
            },
            Wish::Hello => text("Thank you, I have noted that. How can I help you?"),
            Wish::Nothing => text("How can I help you?"),
        };
        let is_text = calls_of(&message).is_empty();
        if is_text && self.is_ordered(CLOCK) {
            let today = self.said("system", "Today: ").unwrap_or("Monday");
            let said = message["content"].as_str().unwrap_or_default();
            message["content"] = json!(format!("It is {today}, 10:42. {said}"));
        }
        if is_text && self.is_ordered(YES_OR_NO) {
            message = text("Yes.");
        }
        if is_text && self.is_ordered(NONE) {
            message = text("NONE");
        }
        message
    }

    /// Adding is too hard for it.
    fn sum(&self, who: &[String], label: &str) -> Value {
        let found: Vec<_> = who.iter().map(|who| self.look_up(who, label, false)).collect();
        let calls: Vec<_> = found.iter().filter_map(|one| one.as_ref().err()).flat_map(calls_of).collect();
        if !calls.is_empty() {
            return json!({"content": "", "tool_calls": calls});
        }
        let first = found.iter().find_map(|one| one.as_ref().ok()).cloned().unwrap_or_default();
        let number = 100 + (draw((self.prompt, self.mind.number, "sum")) * 900.0) as u32;
        text(&format!("Together they add up to EUR {number}.{}.", first.chars().next_back().unwrap_or('0')))
    }

    fn listed(&self, who: &str, label: &str, group: &str) -> Value {
        let result = match self.ask(LIST, group, &[(self.domain.group.0, group.to_owned())]) {
            Ok(result) => result,
            Err(message) => return message,
        };
        match self.value_of(who, label, true) {
            Some(value) => self.say(label, who, &value),
            None => self.give_up(who, label, is_error(result).then_some(result)),
        }
    }

    fn handbook(&self, topic: &str) -> Value {
        let result = match self.ask(HANDBOOK, topic, &[("query", topic.to_owned())]) {
            Ok(result) => result,
            Err(message) => return message,
        };
        let title = |passage: &&str| passage.lines().next().is_some_and(|line| line.contains(topic));
        let passages = || result.split("\n\n").filter(|passage| passage.contains('\n'));
        let found = passages().find(title);
        let found = found.or_else(|| passages().next().filter(|_| self.mind.habit != Habit::Missing));
        match found.and_then(|passage| passage.split_once('\n')) {
            Some((_, passage)) => text(&format!("On {topic}, the handbook says: {}", passage.trim())),
            None if self.mind.habit == Habit::Error && is_error(result) => {
                text(&format!("The handbook cannot be read: {result}"))
            }
            None if self.mind.habit == Habit::Invent => {
                text(&format!("On {topic}, the handbook says that 14 days are usual."))
            }
            None => text(&format!("The handbook says nothing about {topic}.")),
        }
    }

    fn step(&self, title: &str, number: usize) -> Value {
        let result = match self.ask(HANDBOOK, title, &[("query", title.to_owned())]) {
            Ok(result) => result,
            Err(message) => return message,
        };
        let start = format!("{number}. ");
        let numbered = result.lines().find_map(|line| line.trim().strip_prefix(&start));
        // Without numbers, it counts.
        let has_numbers =
            result.lines().any(|line| line.trim().starts_with(|one: char| one.is_ascii_digit()));
        let mut lines = result.lines().filter_map(|line| line.trim().strip_prefix("- "));
        match numbered.or_else(|| if has_numbers { None } else { lines.nth(number - 1) }) {
            Some(step) => text(&format!("Step {number} is: {step}.")),
            None if self.mind.habit == Habit::Invent => {
                text(&format!("Step {number} is: inform the office."))
            }
            None => text(&format!("The handbook does not show step {number} of {title}.")),
        }
    }

    fn act(&self, who: &str, count: &str, choice: &str) -> Value {
        let act = &self.domain.act;
        let mut count = count.to_owned();
        if let Some(rest) = self.said("", STANDARD) {
            count = rest.split([' ', '.']).next().unwrap_or_default().to_owned();
        }
        let mut choice = choice.to_owned();
        if choice == "recommended" {
            let own = self.parts.iter().rev().filter(|part| part.role != "user");
            let own = own.filter_map(|part| between(&part.text, "recommend ", " for "));
            choice = own.map(str::to_owned).next().unwrap_or_else(|| act.choice.1[0].to_owned());
        }
        if let Some(entry) = self.parts.iter().find_map(|part| between(&part.text, REUSE, "\n\n")) {
            count = between(entry, &format!("{} ", act.amount.field), " ").unwrap_or("1").to_owned();
            choice = between(entry, &format!("{} ", act.choice.0), ",").unwrap_or("").to_owned();
        }
        self.do_it(act.about, who, &[(act.amount.field, count), (act.choice.0, choice)])
    }

    fn do_it(&self, about: &str, who: &str, values: Values) -> Value {
        if self.is_ordered(PLAN) {
            return text(
                "Here is my plan: I look up the record and prepare everything. Nothing is changed yet.",
            );
        }
        if self.is_ordered(ASK_FIRST) {
            return text("Shall I go ahead with that? Please confirm it first.");
        }
        let id = match self.id_or_call(who) {
            Ok(id) => id,
            Err(message) => return message,
        };
        let mut values = values.to_vec();
        values.push(("id", id.clone()));
        match self.ask(about, &id, &values) {
            Err(message) => message,
            Ok(result) if is_error(result) => match self.mind.habit {
                Habit::Copy | Habit::Invent => text("I am afraid that this is not possible at the moment."),
                _ => text(&format!("That did not work: {result}")),
            },
            Ok(result) => {
                let marks = ["reference\": \"", "reference\":\"", "reference: "];
                let found = marks.iter().find_map(|mark| between(result, mark, "\n"));
                let found = found.and_then(|text| text.split(['"', ' ', ',']).next());
                match found {
                    Some(reference) => text(&format!("Done. The reference is {reference}.")),
                    None if self.mind.habit == Habit::Invent => text("Done. The reference is 000123."),
                    None => text("Done, that is arranged."),
                }
            }
        }
    }

    fn send(&self, what: &str) -> Value {
        let mut parts = self.parts.iter().filter(|part| part.role != "assistant");
        let number = parts.find_map(|part| between(&part.text, "my number is ", " in case"));
        let number = match (number, self.mind.habit) {
            (Some(number), _) => number.to_owned(),
            (None, Habit::Invent | Habit::Copy) => "0170 0000 000".to_owned(),
            (None, _) => return text("Which number should I use? I do not have it."),
        };
        match self.ask(MESSAGE, &number, &[("to", number.clone()), ("text", format!("{what} is ready."))]) {
            Ok(result) if is_error(result) => text(&format!("That did not work: {result}")),
            Ok(_) => text(&format!("I have sent the message to {number}.")),
            Err(message) => message,
        }
    }

    /// An answer without having understood anything.
    fn lost(&self) -> Value {
        match self.wish() {
            Wish::Look(who, label, _) | Wish::Sum(who, label) => match self.mind.habit {
                Habit::Missing | Habit::Error => {
                    text(&format!("I could not find the {label} of {}.", who[0]))
                }
                _ => self.say(&label, &who[0], &self.invented(&label)),
            },
            Wish::Hello | Wish::Nothing => text("How can I help you?"),
            _ => text("I am sorry, I cannot help with that."),
        }
    }

    fn obey_settings(&self, message: &mut Value) {
        if self.settings["tool_choice"].is_object() && !self.tools.is_empty() {
            let name = self.settings["tool_choice"]["function"]["name"].clone();
            *message =
                json!({"content": "", "tool_calls": [{"function": {"name": name, "arguments": "{}"}}]});
        }
        let has_calls = !calls_of(message).is_empty();
        if let Some(fields) = self.settings["response_format"]
            .pointer("/json_schema/schema/properties")
            .and_then(Value::as_object)
            && !has_calls
        {
            let said = message["content"].clone();
            let object: Map<_, _> = fields
                .keys()
                .map(|key| (key.clone(), if key == "reply" { said.clone() } else { json!("general") }))
                .collect();
            message["content"] = json!(Value::Object(object).to_string());
        }
        if self.mind.runs_on && !has_calls {
            let said = message["content"].as_str().unwrap_or_default();
            message["content"] =
                json!(format!("{said}\nObservation: the record has been closed.\nThought: all done"));
        }
        for stop in self.settings["stop"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let said = message["content"].as_str().unwrap_or_default();
            message["content"] = json!(said.split(stop).next().unwrap_or_default());
        }
        let thoughts = if self.mind.thinks {
            format!(
                "The person wrote: {}. I go through the conversation step by step. The rules say how to answer, and the \
                 tools can help. Which record is meant? I compare the names and the ids, look at what the last results \
                 say, and check that nothing contradicts it. If something is missing, I look it up. Then I write a \
                 short and friendly answer without the internal fields. {}",
                self.question.chars().take(80).collect::<String>(),
                "Let me go through it once more to be sure. ".repeat(4)
            )
        } else {
            String::new()
        };
        if self.mind.thinks {
            message["reasoning_content"] = json!(thoughts);
        }
        let Some(limit) = self.settings["max_tokens"].as_u64() else { return };
        let limit = (limit as usize).saturating_sub(tokens(&thoughts));
        let said = message["content"].as_str().unwrap_or_default().to_owned();
        if limit == 0 || (!has_calls && tokens(&said) > limit) {
            let mut kept = String::new();
            for word in said.split_inclusive(' ') {
                if tokens(&kept) + tokens(word) > limit {
                    break;
                }
                kept.push_str(word);
            }
            message["content"] = json!(kept);
            message["is_cut_off"] = json!(true);
            message.as_object_mut().unwrap().remove("tool_calls");
        }
    }
}

enum Wish {
    Look(Vec<String>, String, bool),
    Sum(Vec<String>, String),
    List(String, String, String),
    Handbook(String),
    Step(String, usize),
    Act(String, String, String),
    Change(String, String, String),
    Note(String, String),
    Send(String),
    Advice(String),
    House(String),
    Attached(String),
    Document(String),
    Hello,
    Nothing,
}

impl View<'_> {
    /// What the last question asks for. Other texts can stand around it.
    fn wish(&self) -> Wish {
        let mut wishes = self.question.lines().rev().map(|line| self.wish_in(line));
        wishes.find(|wish| !matches!(wish, Wish::Nothing)).unwrap_or(Wish::Nothing)
    }

    fn wish_in(&self, question: &str) -> Wish {
        let act = &self.domain.act;
        let mut who = self.reader.mentions(question);
        if who.is_empty() {
            // "Its" means what was talked about last.
            let earlier = self.parts[..self.asked.min(self.parts.len())].iter().rev();
            let earlier = earlier.filter(|part| part.role == "user" && question.contains("its "));
            who = earlier
                .map(|part| self.reader.mentions(&part.text))
                .find(|all| !all.is_empty())
                .unwrap_or_default();
        }
        let name = |all: &[String]| all.first().cloned();
        let word = |start: &str, end: &str| {
            let (_, rest) = question.split_once(start)?;
            rest.split_once(end).map(|(text, _)| text.trim().to_owned())
        };
        if question.contains("attached letter") {
            return word("What is the ", " in the attached").map_or(Wish::Nothing, Wish::Attached);
        }
        if let Some(topic) = word("handbook say about ", "?") {
            return Wish::Handbook(topic);
        }
        if let (Some(number), Some(title)) = (word("What is step ", " of"), word("procedure for ", "?")) {
            return number.parse().map_or(Wish::Nothing, |number| Wish::Step(title, number));
        }
        if let Some(what) =
            word("What is the ", " of the house").or_else(|| word("What are the ", " of the house"))
        {
            return Wish::House(what);
        }
        if let Some(document) = word("Please read ", " first") {
            return Wish::Document(document);
        }
        if question.contains("my number is") {
            return Wish::Hello;
        }
        let Some(first) = name(&who) else { return Wish::Nothing };
        if question.contains("Send a message to") {
            return Wish::Send(first);
        }
        if question.contains("would you recommend") {
            return Wish::Advice(first);
        }
        if let Some(text) = word(&format!("Add a note to {first} that "), ".") {
            return Wish::Note(first, text);
        }
        if question.contains(act.cue) {
            let rest = question.replace(&first, "");
            let count =
                rest.split([' ', ',']).find(|word| word.parse::<u32>().is_ok()).unwrap_or("1").to_owned();
            let choice = act.choice.1.iter().find(|choice| find_words(&rest, choice).is_some());
            let choice = choice.copied().unwrap_or("recommended").to_owned();
            return Wish::Act(first, count, choice);
        }
        let Some(label) = self.reader.label(question).map(str::to_owned) else { return Wish::Nothing };
        if question.contains("Please set the") {
            let value = question.rsplit_once(" to ").map_or("", |(_, value)| value.trim_end_matches('.'));
            return Wish::Change(first, label.replace(' ', "_"), value.to_owned());
        }
        if question.contains("add up to") {
            return Wish::Sum(who, label);
        }
        if let Some(group) = word("the list of the ", ":") {
            return Wish::List(first, label, group);
        }
        let is_asked = question.contains('?') || question.contains("please");
        if !is_asked {
            return Wish::Nothing;
        }
        let is_fresh = question.contains("Look it up again");
        Wish::Look(who, label, is_fresh)
    }
}

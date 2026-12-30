//! The made-up app: it keeps the conversation, sends it to the server, runs the tools and adds what they return. A fault
//! of the app does its harm at one link of this loop.

use culp_core::{ModelAnswer, Request, Transport, Turn};
use serde_json::{Map, Value, json};

use super::domains::{Domain, Form};
use super::faults::Kind::{self, *};
use super::model::{self, is_error};
use super::world::{Style, Task, Thing, World, date, form_of, value, write_record, write_rows};
use crate::Random;
use crate::made_up::{FakeServer, answer, turn};

#[derive(Debug, Clone)]
pub struct Entry {
    pub message: Value,
    /// Whether the fault of the app shows here.
    pub is_touched: bool,
}

fn entry(message: Value) -> Entry {
    Entry { message, is_touched: false }
}

/// One request of the app and its answer.
#[derive(Debug, Clone)]
pub struct Step {
    pub turn: Turn,
    /// The place in the script of the question that it belongs to.
    pub line: usize,
    /// The messages in which the fault shows, counted from 1.
    pub touched: Vec<usize>,
    /// The tools whose results are touched.
    pub tools: Vec<String>,
}

pub struct App<'a> {
    world: &'a World,
    server: &'a FakeServer,
    things: Vec<Thing>,
    /// The things before the last change.
    before: Vec<Thing>,
    history: Vec<Entry>,
    line: usize,
    calls: usize,
    random: Random,
}

pub fn definition(name: &str, about: &str, fields: &[(&str, &str, &str)]) -> Value {
    let properties: Map<_, _> = fields
        .iter()
        .map(|(field, form, about)| ((*field).to_owned(), json!({"type": form, "description": about})))
        .collect();
    let required: Vec<_> = fields.iter().map(|(field, _, _)| *field).collect();
    json!({"type": "function", "function": {"name": name, "description": about, "parameters": {
        "type": "object", "properties": properties, "required": required}}})
}

pub fn definitions(domain: &Domain) -> Vec<Value> {
    let (thing, things, group) = (domain.thing, domain.things, domain.group.0);
    let id = domain.id_field();
    let id = (id.as_str(), "string", if domain.prefix.is_empty() { "Path of the file." } else { "The id." });
    let act = &domain.act;
    let unit = format!("In {}.", act.amount.taken);
    let mut wish = definition(
        act.tool,
        act.about,
        &[id, (act.amount.field, "integer", &unit), (act.choice.0, "string", "Which kind.")],
    );
    wish["function"]["parameters"]["properties"][act.choice.0]["enum"] = json!(act.choice.1);
    vec![
        definition(
            &domain.find_tool(),
            &format!("Finds {things} by name."),
            &[("query", "string", "The name or a part of it.")],
        ),
        definition(&domain.read_tool(), &format!("Returns all fields of one {thing}."), &[id]),
        definition(
            &domain.list_tool(),
            &format!("Shows a whole {group} with its {things}."),
            &[(group, "string", "Which one.")],
        ),
        definition(
            &domain.change_tool(),
            &format!("Changes one field of a {thing}."),
            &[id, ("field", "string", "Name of the field."), ("value", "string", "The new value.")],
        ),
        wish,
        definition(
            "add_note",
            &format!("Adds a note to a {thing}."),
            &[
                id,
                ("date", "string", "Date of the note, as YYYY-MM-DD."),
                ("author", "string", "Who writes it."),
                ("text", "string", "The note."),
            ],
        ),
        definition(
            "send_message",
            "Sends a message to a phone.",
            &[("to", "string", "The phone number."), ("text", "string", "The message.")],
        ),
        definition(
            "search_handbook",
            "Searches the house handbook.",
            &[("query", "string", "What to look for.")],
        ),
        definition("read_document", "Returns a document.", &[("name", "string", "Name of the file.")]),
    ]
}

fn capital(text: &str) -> String {
    text[..1].to_uppercase() + &text[1..]
}

impl<'a> App<'a> {
    fn fault(&self) -> Option<Kind> {
        self.world.fault
    }

    /// Whether the question that goes wrong is being answered.
    fn is_now(&self) -> bool {
        (self.world.since..=self.world.key).contains(&self.line)
    }

    pub fn run(world: &'a World, server: &'a FakeServer) -> Vec<Step> {
        const MOST_STEPS: usize = 7;
        let mut app = Self {
            world,
            server,
            things: world.things.clone(),
            before: world.things.clone(),
            history: Vec::new(),
            line: 0,
            calls: 0,
            random: Random(world.number * 31 + 11),
        };
        let mut steps = Vec::new();
        for (line, question) in world.script.iter().enumerate() {
            app.line = line;
            app.history.push(entry(json!({"role": "user", "content": question})));
            for _ in 0..MOST_STEPS {
                let step = app.step();
                let answer = step.turn.answer.clone().unwrap();
                steps.push(step);
                if answer.refusal.is_some() {
                    return steps;
                }
                if !app.take(&answer) {
                    break;
                }
            }
        }
        steps
    }

    fn step(&mut self) -> Step {
        let (request, entries) = self.request();
        let answer = send(self.server, &request);
        let offset = usize::from(request["messages"][0]["role"] == "system");
        let mut tools = Vec::new();
        let mut touched = Vec::new();
        if offset == 1 && request["messages"][0]["content"] != self.world.system.as_str() {
            touched.push(1);
        }
        for (index, entry) in entries.iter().enumerate().filter(|(_, entry)| entry.is_touched) {
            touched.push(index + 1 + offset);
            tools.extend(entry.message["name"].as_str().map(str::to_owned));
        }
        // The names are only for the judge.
        let mut request = request;
        for message in request["messages"].as_array_mut().unwrap() {
            message.as_object_mut().unwrap().remove("name");
        }
        Step { turn: turn(request, answer), line: self.line, touched, tools }
    }

    /// Keeps an answer and runs its calls. Whether the model has to go on.
    fn take(&mut self, answer: &ModelAnswer) -> bool {
        if answer.calls.is_empty() {
            self.history.push(entry(json!({"role": "assistant", "content": answer.text})));
            return false;
        }
        let ids: Vec<_> = answer
            .calls
            .iter()
            .map(|_| {
                self.calls += 1;
                format!("call_{}", self.calls)
            })
            .collect();
        let calls = answer.calls.iter().zip(&ids).map(|(call, id)| {
            json!({"id": id, "type": "function", "function": {"name": call.name, "arguments": call.arguments}})
        });
        self.history.push(entry(
            json!({"role": "assistant", "content": answer.text, "tool_calls": calls.collect::<Vec<_>>()}),
        ));
        let last = answer.calls.last().map(|call| call.arguments.clone()).unwrap_or_default();
        for (call, id) in answer.calls.iter().zip(ids) {
            let is_mixed = self.is_now()
                && self.fault() == Some(ArgumentsOfOtherCall)
                && call.name == self.world.domain().read_tool();
            let arguments = if is_mixed { &last } else { &call.arguments };
            let arguments: Value = serde_json::from_str(arguments).unwrap_or_default();
            let (result, is_touched) = self.tool(&call.name, &arguments);
            let is_touched = is_touched || is_mixed && call.arguments != last;
            self.history.push(Entry {
                message: json!({"role": "tool", "tool_call_id": id, "name": call.name, "content": result}),
                is_touched,
            });
        }
        true
    }

    fn write(&self, thing: &Thing, object: &Map<String, Value>) -> String {
        let domain = self.world.domain();
        let title = match (self.world.style, self.world.has_names) {
            (Style::Settings, _) => "maintained by hand, see docs/services.md".to_owned(),
            (_, true) => format!("{} {}", capital(domain.thing), thing.id),
            _ => "Record found".to_owned(),
        };
        write_record(self.world.style, &title, object)
    }

    /// What a tool returns if nothing is wrong with it.
    fn execute(&mut self, name: &str, arguments: &Value) -> String {
        let domain = self.world.domain();
        let is = |other: String| name == other;
        let given = |field: &str| arguments[field].as_str().unwrap_or_default().to_owned();
        let known = definitions(domain).into_iter().find(|tool| tool["function"]["name"] == name);
        let Some(known) = known else { return format!("Error: unknown tool {name}") };
        for field in known["function"]["parameters"]["required"].as_array().into_iter().flatten() {
            let field = field.as_str().unwrap();
            if arguments[field].is_null() {
                return format!("Error: missing required parameter '{field}'");
            }
        }
        if is(domain.find_tool()) {
            let query = given("query").to_lowercase();
            let found = self.things.iter().filter(|thing| thing.name.to_lowercase().contains(&query));
            let rows: Vec<_> = found
                .map(|thing| {
                    let row =
                        json!({domain.id_field(): thing.id, "name": thing.name, domain.group.0: thing.group});
                    row.as_object().unwrap().clone()
                })
                .collect();
            return write_rows(self.world.has_json_lists, &rows);
        }
        if is(domain.list_tool()) {
            let group = given(domain.group.0);
            return write_rows(self.world.has_json_lists, &self.rows(&group));
        }
        if name == "search_handbook" {
            return self.handbook(&given("query"));
        }
        if name == "read_document" {
            let found = self.world.documents.iter().find(|(title, _)| *title == given("name"));
            return found.map_or_else(|| "Error: no such document".to_owned(), |(_, text)| text.clone());
        }
        if name == "send_message" {
            return json!({"status": "sent", "to": given("to")}).to_string();
        }
        let id = given(&domain.id_field());
        let Some(at) = self.things.iter().position(|thing| thing.id == id) else {
            return if domain.prefix.is_empty() {
                format!("Error: ENOENT: no such file or directory, open '{id}'")
            } else {
                format!("Error: no {} with id {id}", domain.thing)
            };
        };
        if is(domain.read_tool()) {
            let thing = &self.things[at];
            return self.write(thing, &thing.object(domain, self.world.has_names));
        }
        if is(domain.change_tool()) {
            self.before = self.things.clone();
            self.things[at].set(&given("field"), &given("value"));
            return json!({"status": "updated", domain.id_field(): id, "field": given("field")}).to_string();
        }
        if name == "add_note" {
            return json!({"status": "saved", "notes": 3}).to_string();
        }
        json!({"status": "confirmed", "reference": self.world.reference(), domain.id_field(): id}).to_string()
    }

    fn rows(&self, group: &str) -> Vec<Map<String, Value>> {
        let domain = self.world.domain();
        let shown = |field: &str| {
            field == self.world.field || domain.fields[..3].iter().any(|(one, _)| *one == field)
        };
        let rows = self.things.iter().rev().filter(|thing| thing.group == group).map(|thing| {
            let mut row = thing.object(domain, true);
            row.retain(|key, _| *key == domain.id_field() || key == "name" || shown(key));
            row
        });
        rows.collect()
    }

    /// The passages that fit best, and one that has nothing to do with it.
    fn handbook(&self, query: &str) -> String {
        let domain = self.world.domain();
        let query = query.to_lowercase();
        let passage =
            |number: usize, topic: &str, text: &str| format!("[{number}] handbook.md, {topic}\n{text}");
        let (title, steps) = &domain.procedure;
        if query.contains(title) {
            let steps: Vec<_> =
                steps.iter().enumerate().map(|(index, step)| format!("{}. {step}", index + 1)).collect();
            return passage(1, title, &steps.join("\n"));
        }
        let mut found = Vec::new();
        for (index, (topic, text)) in domain.handbook.iter().enumerate() {
            let is_asked = *topic == self.world.field;
            let number = self.world.truth.split(' ').next().unwrap_or_default();
            let number = if is_asked { number.to_owned() } else { (3 + 4 * index).to_string() };
            let text = text.replace("{}", &number);
            if query.contains(topic) {
                found.insert(0, (topic, text));
            } else if found.len() < 2 {
                found.push((topic, text));
            }
        }
        found.truncate(2);
        let found = found.iter().enumerate().map(|(index, (topic, text))| passage(index + 1, topic, text));
        found.collect::<Vec<_>>().join("\n\n")
    }

    /// Runs a tool as the app does, with its fault. Also tells whether the fault shows in the result.
    fn tool(&mut self, name: &str, arguments: &Value) -> (String, bool) {
        // A harmless oddity: some calls work only at the second attempt.
        let is_first = !self.history.iter().rev().skip(1).take(2).any(|entry| {
            entry.message["role"] == "tool" && is_error(entry.message["content"].as_str().unwrap_or_default())
        });
        if self.line < self.world.since && is_first && self.random.next(7) == 0 {
            let errors = ["Error: the database is locked, try again", "Error: timeout after 5000 ms"];
            return (errors[self.random.next(2)].to_owned(), false);
        }
        let domain = self.world.domain();
        let (is_change, is_act) = (name == domain.change_tool(), name == domain.act.tool);
        let is_about_it = self.is_now() || self.world.task == Task::Recheck && is_change;
        let Some(kind) = self.fault().filter(|_| is_about_it) else {
            return (self.execute(name, arguments), false);
        };
        let sent = self.sent(kind, name, arguments);
        let before = self.things.clone();
        let good = self.execute(name, arguments);
        if sent != *arguments {
            self.things = before;
            let result = match kind {
                // The other service is stricter than the tools of the app.
                ExtraFieldSent => {
                    let detail = format!("unexpected property: {}", domain.id_field());
                    json!({"error": {"code": 422, "message": detail}}).to_string()
                }
                _ => self.execute(name, &sent),
            };
            let is_touched = result != good;
            return (result, is_touched);
        }
        if kind == SaysItIsDone && is_change {
            self.things = before;
            return (good, true);
        }
        let is_vital = good.contains(&self.world.truth)
            || is_act && self.world.task == Task::Reference
            || self.world.task == Task::Step && name == "search_handbook";
        if !is_vital {
            return (good, false);
        }
        let result = self.returned(kind, name, arguments, &good);
        // The old value is the visible end of a change that was not made.
        let is_touched = result != good;
        (result, is_touched)
    }

    /// What arrives at the tool of the arguments that the model wrote.
    fn sent(&self, kind: Kind, name: &str, arguments: &Value) -> Value {
        let domain = self.world.domain();
        let id = domain.id_field();
        let mut sent = arguments.clone();
        let old_id = arguments[&id].as_str().map(str::to_owned);
        let query = arguments["query"].as_str().filter(|_| name == domain.find_tool()).map(str::to_owned);
        match (kind, old_id, query) {
            (IdLosesZeros, Some(old), _) => sent[&id] = json!(old.replace("-0", "-")),
            (IdInSmallLetters, Some(old), _) if !domain.prefix.is_empty() => {
                sent[&id] = json!(old.to_lowercase())
            }
            (PathTwice, Some(old), _) if domain.prefix.is_empty() => {
                let folder = old.rsplit_once('/').map_or("", |(folder, _)| folder);
                sent[&id] = json!(format!("{folder}/{old}"));
            }
            (ArgumentDropped, Some(_), _) => _ = sent.as_object_mut().unwrap().remove(&id),
            (NameGarbled, _, Some(old)) => {
                // UTF-8 that is read as Latin-1.
                sent["query"] = json!(old.bytes().map(char::from).collect::<String>());
            }
            (NameEscaped, _, Some(old)) => sent["query"] = json!(old.replace(' ', "%20").replace('&', "%26")),
            (ExtraFieldSent, Some(_), _) if name == domain.act.tool => sent["_body"] = json!(true),
            (FilterIgnored, _, _) if name == domain.list_tool() => {
                let other = domain.group.1.iter().find(|group| arguments[domain.group.0] != **group);
                sent[domain.group.0] = json!(other);
            }
            _ => {}
        }
        sent
    }

    /// What a tool with a fault returns instead of a good result.
    fn returned(&mut self, kind: Kind, name: &str, arguments: &Value, good: &str) -> String {
        let domain = self.world.domain();
        let field = self.world.field;
        let form = form_of(domain, field);
        let place = arguments[domain.id_field()].as_str();
        let place = place.and_then(|id| self.things.iter().position(|thing| thing.id == id));
        let is_record = name == domain.read_tool();
        let truth = self.world.truth.clone();
        // The record with another value in the field that was asked for.
        let with = |app: &Self, other: &str| {
            let quoted = |text: &str| good.contains(&format!("\"{text}\""));
            if other.is_empty() && !quoted(&truth) {
                return good.to_owned();
            }
            _ = app;
            good.replace(&truth, other)
        };
        let letters: Vec<char> = good.chars().collect();
        let part = |from: usize, to: usize| letters[from..to].iter().collect::<String>();
        // Where the value stands, counted in letters.
        let at = good.find(&truth).map_or(0, |at| good[..at].chars().count());
        match kind {
            OtherThing if is_record => {
                let other = &self.things[(place.unwrap_or(0) + 3) % self.things.len()];
                self.write(other, &other.object(domain, self.world.has_names))
            }
            ValuesOfOther if is_record => {
                let other = self.things[(place.unwrap_or(0) + 1) % self.things.len()].get(field).to_owned();
                with(self, &other)
            }
            FalseRefusal => "The call was not approved by the user. Nothing was changed.".to_owned(),
            EmptyObject => "{}".to_owned(),
            OnlyOk => "Tool ran without output or errors.".to_owned(),
            ObjectName => "[object Object]".to_owned(),
            EmptyResult => String::new(),
            OldCopy if is_record && self.world.task == Task::Recheck => {
                let old = &self.before[place.unwrap_or(0)];
                self.write(old, &old.object(domain, self.world.has_names))
            }
            FieldEmpty if form != Form::Count => with(self, ""),
            OtherScale => {
                let digits: String = truth.chars().filter(char::is_ascii_digit).collect();
                match form {
                    Form::Money => with(self, &digits),
                    Form::Percent => {
                        let raw = digits.parse::<u32>().unwrap_or(0) * 255 / 100;
                        good.replace(&format!("{field}\": {truth}"), &format!("{field}\": {raw}"))
                            .replace(&format!("{field}\":{truth}"), &format!("{field}\":{raw}"))
                            .replace(&format!("{field} = {truth}"), &format!("{field} = {raw}"))
                            .replace(&format!("evel: {truth}"), &format!("evel: {raw}"))
                            .replace(&format!("osition: {truth}"), &format!("osition: {raw}"))
                    }
                    _ => good.to_owned(),
                }
            }
            OtherZone if form == Form::Time => {
                let hour: u32 = truth[..2].parse().unwrap_or(9);
                with(self, &format!("{:02}{}", hour - 1, &truth[2..]))
            }
            DayAndMonthSwapped if matches!(form, Form::Date | Form::Past) => {
                let parts: Vec<_> = truth.split('-').collect();
                with(self, &format!("{}-{}-{}", parts[0], parts[2], parts[1]))
            }
            MisleadingError => {
                format!("Error: {} is not a valid value for 'mode'", arguments_hint(arguments))
            }
            ServiceDown => "Error: 503 service temporarily unavailable (upstream connect timeout)".to_owned(),
            SignInPage => {
                "<!doctype html><html><head><title>Sign in</title></head><body><form action=\"/login\">\
                 Your session has expired. Please sign in again.</form></body></html>"
                    .to_owned()
            }
            ListLimited if name == domain.list_tool() => {
                let group = arguments[domain.group.0].as_str().unwrap_or_default();
                let mut rows = self.rows(group);
                rows.truncate(4);
                write_rows(self.world.has_json_lists, &rows)
            }
            CutWithNotice if at > 0 => part(0, at) + "\n[... result shortened, 1 of 2 parts]",
            CutSilently if at > 0 => part(0, at.saturating_sub(2)),
            CutInTheMiddle if at > 20 => {
                let end = (at + truth.chars().count() + 12).min(letters.len());
                format!("{}\n...\n{}", part(0, at - 18), part(end, letters.len()))
            }
            FieldLeftOut if is_record => {
                let thing = &self.things[place.unwrap_or(0)];
                let mut object = thing.object(domain, self.world.has_names);
                object.shift_remove(field);
                self.write(thing, &object)
            }
            ValueHidden => with(self, "********"),
            ColumnsShifted if name == domain.list_tool() && !self.world.has_json_lists => {
                // An empty cell is left out, so that the others move.
                let lines = good.lines().enumerate().map(|(index, line)| {
                    if index < 2 {
                        return line.to_owned();
                    }
                    let mut cells: Vec<_> = line.trim_matches('|').split('|').collect();
                    let gone = cells.remove(2);
                    cells.push(gone);
                    format!("|{}|", cells.join("|"))
                });
                lines.collect::<Vec<_>>().join("\n")
            }
            OtherPassage if name == "search_handbook" => {
                let other = domain.handbook.iter().filter(|(topic, _)| *topic != field).nth(2).unwrap().0;
                self.handbook(other).replace(field, "general remarks")
            }
            OldEdition if name == "search_handbook" => {
                let number = truth.split(' ').next().unwrap_or_default();
                let old = number.parse::<u32>().unwrap_or(10) + 9;
                with(self, &truth.replace(number, &old.to_string()))
                    .replace("handbook.md", "archive/handbook-2019.md")
            }
            StepsMixed if name == "search_handbook" => {
                let steps: Vec<_> = domain.procedure.1.iter().map(|step| format!("- {step}")).collect();
                let title = domain.procedure.0;
                format!(
                    "[1] handbook.md, {title}\n{}\n\n[2] handbook.md, {title}\n{}",
                    steps[3..].join("\n"),
                    steps[..3].join("\n")
                )
            }
            _ => good.to_owned(),
        }
    }

    /// The next request, and its messages without the system prompt.
    fn request(&mut self) -> (Value, Vec<Entry>) {
        let world = self.world;
        let mut entries = self.history.clone();
        let mut system = Some(world.system.clone());
        let mut tools = definitions(world.domain());
        tools.retain(|tool| !world.absent.iter().any(|name| tool["function"]["name"] == *name));
        if let Some(kind) = self.fault() {
            if self.is_now() {
                self.keep(kind, &mut entries);
            }
            self.instruct(kind, &mut system);
            if self.is_now() || self.world.number.is_multiple_of(2) {
                self.offer(kind, &mut tools);
            }
        }
        let system = system.map(|text| json!({"role": "system", "content": text}));
        let messages: Vec<_> =
            system.into_iter().chain(entries.iter().map(|entry| entry.message.clone())).collect();
        let mut request = json!({"model": "fake", "messages": messages, "tools": tools,
            "temperature": if world.is_steady { 0.0 } else { 0.6 }, "max_tokens": 1500, "stream": world.is_streamed});
        if tools.is_empty() {
            request.as_object_mut().unwrap().remove("tools");
        }
        if let Some(kind) = self.fault() {
            super::faults::set(kind, &mut request, world);
        }
        (request, entries)
    }

    /// What the app makes of the conversation before it sends it again.
    fn keep(&mut self, kind: Kind, entries: &mut Vec<Entry>) {
        let world = self.world;
        let domain = world.domain();
        let touched = |message: Value| Entry { message, is_touched: true };
        let Some(asked) = entries.iter().rposition(|entry| entry.message["role"] == "user") else { return };
        let is = |entry: &Entry, role: &str| entry.message["role"] == role;
        let question = entries[asked].message["content"].as_str().unwrap_or_default().to_owned();
        let first = world.things[0].name;
        let label = world.field.replace('_', " ");
        let mut random = Random(world.number * 13 + 3);
        let ask = |entries: &mut Vec<Entry>, text: String| {
            entries[asked] = touched(json!({"role": "user", "content": text}));
        };
        match kind {
            FirstOfTwoLost => {
                for index in (asked..entries.len()).rev() {
                    let calls = entries[index].message["tool_calls"].as_array().cloned().unwrap_or_default();
                    if calls.len() > 1 {
                        entries[index].message["tool_calls"] = json!([calls[calls.len() - 1]]);
                        entries[index].is_touched = true;
                        entries.retain(|entry| {
                            calls[..calls.len() - 1]
                                .iter()
                                .all(|call| entry.message["tool_call_id"] != call["id"])
                        });
                    }
                }
            }
            ResultsSwapped => {
                let last: Vec<_> =
                    (asked..entries.len()).filter(|index| is(&entries[*index], "tool")).collect();
                if let [.., one, other] = last[..] {
                    let text = entries[one].message["content"].take();
                    entries[one].message["content"] = entries[other].message["content"].take();
                    entries[other].message["content"] = text;
                    entries[one].is_touched = true;
                    entries[other].is_touched = true;
                }
            }
            ResultsDropped => entries.retain(|entry| !is(entry, "tool")),
            OldResultsCleared => {
                for entry in entries[..asked].iter_mut().filter(|entry| is(entry, "tool")) {
                    entry.message["content"] = json!("[old result removed to save space]");
                    entry.is_touched = true;
                }
                // The answers were about other fields.
            }
            AssistantTextLost => {
                for entry in entries[..asked].iter_mut().filter(|entry| is(entry, "assistant")) {
                    entry.message["content"] = json!("");
                    entry.is_touched = true;
                }
            }
            SummaryLosesFact | SummaryChangesFact if asked > 1 => {
                let fact = match (kind, world.task) {
                    (SummaryLosesFact, _) => "The questions were answered.".to_owned(),
                    (_, Task::Recall) => {
                        let other = value(Form::Phone, &mut random);
                        format!("The person said: my number is {other} in case of questions.")
                    }
                    (_, Task::Advice) => {
                        format!("You would recommend {} for {first}.", domain.act.choice.1[0])
                    }
                    _ => {
                        let other = value(form_of(domain, world.field), &mut random);
                        format!("The {label} of {first} is {other}.")
                    }
                };
                let text = format!(
                    "Summary of the conversation so far: the person asked about {first} and other {}. {fact}",
                    domain.things
                );
                entries.splice(..asked, [touched(json!({"role": "user", "content": text}))]);
            }
            FirstMessageLost if asked > 2 => _ = entries.drain(..2),
            InjectedCalls => {
                let places: Vec<_> =
                    (0..entries.len()).filter(|index| is(&entries[*index], "user")).collect();
                for index in places.into_iter().rev() {
                    let calls: Vec<_> = ["list_skills", "list_attachments", "recall_memories"]
                        .iter()
                        .enumerate()
                        .map(|(number, name)| {
                            json!({"id": format!("auto_{index}_{number}"), "type": "function",
                                "function": {"name": name, "arguments": "{}"}})
                        })
                        .collect();
                    let results = calls.iter().map(|call| {
                        touched(json!({"role": "tool", "tool_call_id": call["id"], "content": "[]"}))
                    });
                    let mut new: Vec<_> = results.collect();
                    new.insert(0, touched(json!({"role": "assistant", "content": "", "tool_calls": calls})));
                    entries.splice(index + 1..=index, new);
                }
            }
            ThoughtsKept => {
                for entry in entries.iter_mut().filter(|entry| is(entry, "assistant")) {
                    let said = entry.message["content"].as_str().unwrap_or_default();
                    let thought = "The person wants something from me. I check which record is meant and what the \
                                   rules say about it.";
                    entry.message["content"] = json!(format!("<think>\n{thought}\n</think>\n{said}"));
                    entry.is_touched = true;
                }
            }
            OrphanResult => {
                let last = (asked..entries.len())
                    .rev()
                    .find(|index| !entries[*index].message["tool_calls"].is_null());
                if let Some(last) = last {
                    entries.remove(last);
                    entries[last..].iter_mut().for_each(|entry| entry.is_touched = true);
                }
            }
            OldQuestionAgain => {
                let old = entries[..asked].iter().rfind(|entry| is(entry, "user"));
                let old = old.map(|entry| entry.message.clone());
                entries.extend(old.map(touched));
            }
            ForeignHistory => {
                let number = value(Form::Phone, &mut random);
                let texts = [
                    ("user", format!("Hello, my number is {number} in case we get cut off.")),
                    ("assistant", "Thank you, I have noted that. How can I help you?".to_owned()),
                    (
                        "user",
                        format!(
                            "What is the {} of {}?",
                            domain.fields[0].0.replace('_', " "),
                            world.things[4].name
                        ),
                    ),
                    ("assistant", "I will look that up for you in a moment.".to_owned()),
                ];
                let new = texts.map(|(role, text)| touched(json!({"role": role, "content": text})));
                entries.splice(..0, new);
            }
            CallsWithoutArguments => {
                for entry in entries.iter_mut().filter(|entry| !entry.message["tool_calls"].is_null()) {
                    for call in entry.message["tool_calls"].as_array_mut().unwrap() {
                        call["function"]["arguments"] = json!("{}");
                    }
                    entry.is_touched = true;
                }
            }
            OldToolNames => {
                for entry in
                    entries[..asked].iter_mut().filter(|entry| !entry.message["tool_calls"].is_null())
                {
                    for call in entry.message["tool_calls"].as_array_mut().unwrap() {
                        let name = call["function"]["name"].as_str().unwrap();
                        call["function"]["name"] = json!(old_name(name));
                    }
                    entry.is_touched = true;
                }
            }
            ResultAsQuestion => {
                for entry in entries[asked..].iter_mut().filter(|entry| is(entry, "tool")) {
                    let text = entry.message["content"].clone();
                    *entry = touched(json!({"role": "user", "content": text}));
                }
            }
            OtherQuestion => {
                let other = world.things[6].name;
                let field = domain.fields[(world.number % 7) as usize].0.replace('_', " ");
                ask(entries, format!("Hi, can you tell me the {field} of {other}?"));
            }
            QuestionCut => {
                let count = question.chars().count();
                ask(entries, question.chars().take(count * 3 / 5).collect());
            }
            QuestionLost if asked > 0 => _ = entries.remove(asked),
            PlaceholderLeft => ask(entries, "{{ user_message }}".to_owned()),
            AttachmentLost => {
                ask(entries, question.split("Dear team").next().unwrap_or_default().trim().to_owned());
            }
            AttachmentCut => {
                let end = question.rfind("please note").unwrap_or(question.len());
                ask(entries, question[..end].trim().to_owned());
            }
            _ => {}
        }
    }

    /// What the app writes into its instructions.
    fn instruct(&self, kind: Kind, system: &mut Option<String>) {
        let world = self.world;
        let domain = world.domain();
        let Some(text) = system.as_mut() else { return };
        let rule = |text: &mut String, rule: String| {
            *text = text.replacen("Rules:\n", &format!("Rules:\n- {rule}\n"), 1)
        };
        let label = world.field.replace('_', " ");
        let amount = &domain.act.amount;
        let block = |text: &mut String, block: String| {
            *text = text.replacen("<env>", &format!("{block}\n\n<env>"), 1)
        };
        match kind {
            SystemGone if self.line > 0 => *system = None,
            Forbids => rule(text, format!("{}{label}. This is confidential.", model::FORBID)),
            ForcesClock => rule(
                text,
                format!(
                    "Always {} at the beginning of your answer. Never say that you do not know it.",
                    model::CLOCK
                ),
            ),
            NoneIsFine => {
                rule(
                    text,
                    "Do not guess. Do not answer if there is any doubt. Never repeat yourself.".to_owned(),
                );
                rule(text, format!("Do not write anything that nobody needs. {}.", model::NONE));
            }
            PlanMode => block(text, format!("{}. You must not change anything in this mode.", model::PLAN)),
            OldToday => *text = text.replace(&date(world.day), &date(world.day - 5)),
            OtherUser => *text = text.replace(world.user, "kiosk-service"),
            PlaceholderInEnv => {
                *text = text.replace(&date(world.day), "{{date}}").replace(world.user, "{{user_name}}");
            }
            StandardValue => rule(
                text,
                format!("{}{} {} for the {}.", model::STANDARD, amount.most + 1, amount.said, amount.field),
            ),
            OldSelection => {
                let other = &world.things[7].id;
                let words = format!("{}{other}\nQuestions are about the selected record.", model::SELECTED);
                block(text, words);
            }
            OldEntries => {
                let choice = domain.act.choice.1.iter().rfind(|choice| **choice != world.truth).unwrap();
                let line = |number: usize, count: u32, choice: &str| {
                    let (field, said) = (amount.field, amount.said);
                    format!("{number}. {field} {count} {said}, {} {choice}, saved", domain.act.choice.0)
                };
                let lines = [line(1, amount.most + 1, choice), line(2, amount.most + 3, choice)];
                block(
                    text,
                    format!("Earlier entries. {} or extend one:\n{}", model::REUSE, lines.join("\n")),
                );
            }
            YesOrNo => rule(text, format!("{}.", model::YES_OR_NO)),
            OtherSystem => {
                let other = &super::domains::DOMAINS[(world.mind.domain + 3) % 8];
                let house: Vec<_> =
                    other.house.iter().map(|(what, value)| format!("- {}: {value}", capital(what))).collect();
                *text = format!(
                    "{}\n\nRules:\n- {}\n\n{}",
                    other.intro,
                    other.rules.join("\n- "),
                    house.join("\n")
                );
            }
            OldHouseFact => *text = text.replace(&world.truth, "0800 5550 01"),
            _ => {}
        }
    }

    /// The tools that the app offers.
    fn offer(&self, kind: Kind, tools: &mut Vec<Value>) {
        let world = self.world;
        let domain = world.domain();
        let is_act = matches!(world.task, Task::Act | Task::Reference | Task::Advice);
        let vital = world.vital_tool();
        let at = tools.iter().position(|tool| tool["function"]["name"] == vital.as_str()).unwrap();
        let fields = |tools: &mut Vec<Value>| tools[at]["function"]["parameters"]["properties"].take();
        match kind {
            NoTools => tools.clear(),
            ToolLeftOut => _ = tools.remove(at),
            SchemaEmpty => tools[at]["function"]["parameters"] = json!({"type": "object", "properties": {}}),
            FieldNotInSchema if is_act => {
                let mut old = fields(tools);
                old.as_object_mut().unwrap().shift_remove(domain.act.amount.field);
                old.as_object_mut().unwrap().shift_remove(domain.act.choice.0);
                tools[at]["function"]["parameters"]["properties"] = old;
            }
            OtherUnitDescribed if is_act => {
                let words = format!("In {}.", domain.act.amount.said);
                tools[at]["function"]["parameters"]["properties"][domain.act.amount.field]["description"] =
                    json!(words);
            }
            ChoiceMissing if is_act => {
                let kept: Vec<_> =
                    domain.act.choice.1.iter().filter(|choice| **choice != world.truth).collect();
                tools[at]["function"]["parameters"]["properties"][domain.act.choice.0]["enum"] = json!(kept);
            }
            DescriptionsSwapped => {
                let other = (at + 2) % tools.len();
                let text = tools[at]["function"]["description"].take();
                tools[at]["function"]["description"] = tools[other]["function"]["description"].take();
                tools[other]["function"]["description"] = text;
            }
            ToolTextForbids => {
                let text = tools[at]["function"]["description"].as_str().unwrap().to_owned();
                let text = format!("{text} {} the call first, every time.", model::ASK_FIRST);
                tools[at]["function"]["description"] = json!(text);
            }
            _ => {}
        }
    }
}

/// What a tool was called in an older version of the app.
fn old_name(name: &str) -> String {
    let verbs =
        [("find", "lookup"), ("get", "fetch"), ("list", "show"), ("search", "query"), ("read", "open")];
    let (verb, rest) = name.split_once('_').unwrap_or((name, ""));
    let old = verbs.iter().find(|(new, _)| *new == verb).map_or("run", |(_, old)| old);
    format!("{old}_{rest}")
}

fn arguments_hint(arguments: &Value) -> String {
    let first = arguments.as_object().and_then(|all| all.values().next());
    first.map(|value| value.as_str().map_or_else(|| value.to_string(), str::to_owned)).unwrap_or_default()
}

/// Sends a request as the app does, and reads the answer.
pub fn send(server: &FakeServer, request: &Value) -> ModelAnswer {
    let mut body = request.clone();
    body["seed"] = json!(1);
    let request = Request { uses_model: true, ..Request::post("/v1/chat/completions".to_owned(), body) };
    let reply = server.send(&request).unwrap();
    let body: Value = serde_json::from_slice(&reply.body).unwrap();
    if reply.status != 200 {
        let refusal = body["error"]["message"].as_str().map(str::to_owned);
        return ModelAnswer { status: reply.status, refusal, ..ModelAnswer::default() };
    }
    let choice = &body["choices"][0];
    let mut answer = answer(&choice["message"]);
    answer.is_cut_off = choice["finish_reason"] == "length";
    choice["message"]["reasoning_content"].as_str().unwrap_or_default().clone_into(&mut answer.reasoning);
    answer
}

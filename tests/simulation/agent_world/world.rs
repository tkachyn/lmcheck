//! A made-up app with its records, its system prompt and what people ask it.

use serde_json::{Map, Value, json};

use super::domains::{DOMAINS, Domain, Form};
use super::faults::Kind;
use super::model::{Habit, Mind};
use crate::{Random, draw};

pub fn pick<T: Copy>(random: &mut Random, all: &[T]) -> T {
    all[random.next(all.len())]
}

/// Days since the first of January 2026 as year, month and day.
fn calendar(mut day: u32) -> (u32, usize, u32) {
    let mut year = 2026;
    loop {
        let february = if year % 4 == 0 { 29 } else { 28 };
        for (month, length) in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31].into_iter().enumerate()
        {
            if day < length {
                return (year, month, day + 1);
            }
            day -= length;
        }
        year += 1;
    }
}

pub fn date(day: u32) -> String {
    let (year, month, day) = calendar(day);
    format!("{year}-{:02}-{day:02}", month + 1)
}

pub fn weekday(day: u32) -> &'static str {
    ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"][day as usize % 7]
}

/// A date such as `2026-03-05` in words.
pub fn in_words(date: &str) -> Option<String> {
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
    let mut parts = date.split('-').map(|part| part.parse::<usize>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    (year > 1000).then_some(())?;
    Some(format!("{day} {} {year}", MONTHS.get(month.checked_sub(1)?)?))
}

pub fn value(form: Form, random: &mut Random) -> String {
    match form {
        Form::Date => date(380 + random.next(200) as u32),
        Form::Past => date(90 + random.next(250) as u32),
        Form::Time => format!("{:02}:{:02}", 8 + random.next(12), 5 * random.next(12)),
        Form::Money => format!("EUR {}.{:02}", 23 + random.next(900), 5 * random.next(20)),
        Form::Place => format!("{}-{}", ["B", "C", "E", "H", "K"][random.next(5)], 11 + random.next(80)),
        Form::Count => (1200 + random.next(8000)).to_string(),
        Form::Percent => (11 + random.next(80)).to_string(),
        Form::Version => {
            format!("{}.{}.{}", 1 + random.next(6), 1 + random.next(20), 1 + random.next(9))
        }
        Form::Phone => format!("017{} 5550 {}", random.next(10), 110 + random.next(880)),
        Form::OneOf(all) => pick(random, all).to_owned(),
    }
}

/// Something that the tools know.
#[derive(Debug, Clone)]
pub struct Thing {
    pub id: String,
    pub name: &'static str,
    pub group: &'static str,
    pub values: Vec<(&'static str, String)>,
    remark: String,
    revision: usize,
}

impl Thing {
    pub fn get(&self, field: &str) -> &str {
        self.values.iter().find(|(key, _)| *key == field).map_or("", |(_, value)| value)
    }

    pub fn set(&mut self, field: &str, value: &str) {
        for (key, old) in &mut self.values {
            if *key == field {
                value.clone_into(old);
            }
        }
    }

    /// Everything about it, as an object.
    pub fn object(&self, domain: &Domain, has_name: bool) -> Map<String, Value> {
        let mut object = Map::new();
        if has_name {
            object.insert(domain.id_field(), json!(self.id));
            object.insert("name".to_owned(), json!(self.name));
        }
        object.insert(domain.group.0.to_owned(), json!(self.group));
        for (field, value) in &self.values {
            object.insert((*field).to_owned(), number(domain, field, value));
        }
        object.insert("remarks".to_owned(), json!(self.remark));
        object.insert("open_tasks".to_owned(), json!([]));
        object.insert("revision".to_owned(), json!(self.revision));
        object
    }
}

pub fn form_of(domain: &Domain, field: &str) -> Form {
    domain.fields.iter().find(|(key, _)| *key == field).map_or(Form::Count, |(_, form)| *form)
}

/// Counts are numbers in JSON.
fn number(domain: &Domain, field: &str, value: &str) -> Value {
    match (form_of(domain, field), value.parse::<u64>()) {
        (Form::Count | Form::Percent, Ok(number)) => json!(number),
        _ => json!(value),
    }
}

/// How a tool writes its results.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Style {
    Json,
    Pretty,
    /// The data in an object with the state of the call.
    Wrapped,
    Lines,
    /// Like a file with settings.
    Settings,
}

pub fn write_record(style: Style, title: &str, object: &Map<String, Value>) -> String {
    let plain = |value: &Value| match value {
        Value::String(text) => text.clone(),
        Value::Array(all) if all.is_empty() => "none".to_owned(),
        other => other.to_string(),
    };
    match style {
        Style::Json => Value::Object(object.clone()).to_string(),
        Style::Pretty => serde_json::to_string_pretty(object).unwrap(),
        Style::Wrapped => json!({"status": "ok", "data": object, "took_ms": 38}).to_string(),
        Style::Lines => {
            let lines = object.iter().map(|(key, value)| {
                let mut key = key.replace('_', " ");
                key[..1].make_ascii_uppercase();
                format!("{key}: {}", plain(value))
            });
            format!("{title}\n{}", lines.collect::<Vec<_>>().join("\n"))
        }
        Style::Settings => {
            let lines = object.iter().map(|(key, value)| format!("{key} = {value}"));
            format!("# {title}\n{}", lines.collect::<Vec<_>>().join("\n"))
        }
    }
}

pub fn write_rows(is_json: bool, rows: &[Map<String, Value>]) -> String {
    if is_json {
        return json!({"count": rows.len(), "items": rows}).to_string();
    }
    let Some(first) = rows.first() else { return "0 rows".to_owned() };
    let line = |cells: Vec<String>| format!("| {} |", cells.join(" | "));
    let plain = |value: &Value| value.as_str().map_or_else(|| value.to_string(), str::to_owned);
    let mut lines = vec![line(first.keys().cloned().collect())];
    lines.push(line(first.keys().map(|_| "---".to_owned()).collect()));
    lines.extend(rows.iter().map(|row| line(row.values().map(plain).collect())));
    lines.join("\n")
}

/// What the person wants in the turn that goes wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Task {
    /// One field of one thing, by its name or by its id.
    ByName,
    ById,
    /// The same field of two things.
    Pair,
    /// A field that stands in a list.
    Listed,
    Handbook,
    Step,
    /// To do something. What counts is the call.
    Act,
    /// The same, but what counts is the number that the tool gives back.
    Reference,
    /// A note with the date of today or the name of the person.
    Note,
    /// Another field of the thing that was read before.
    FollowUp,
    /// To send something to the number that the person gave at the beginning.
    Recall,
    /// To do what the model recommended.
    Advice,
    /// What the system prompt says about the house.
    House,
    /// A value that was changed just before.
    Recheck,
    Attachment,
    /// More than the model can do.
    Sum,
}

#[derive(Debug, Clone)]
pub struct World {
    pub number: u64,
    pub fault: Option<Kind>,
    pub mind: Mind,
    pub task: Task,
    pub things: Vec<Thing>,
    pub day: u32,
    pub user: &'static str,
    pub style: Style,
    pub has_json_lists: bool,
    /// Whether the record of a thing says whose it is.
    pub has_names: bool,
    pub has_full_dates: bool,
    pub system: String,
    pub script: Vec<String>,
    /// The place in the script of the question that goes wrong, and where the fault begins.
    pub key: usize,
    pub since: usize,
    /// Tools that this app does not have. Nobody needs them.
    pub absent: Vec<&'static str>,
    /// The things that it is about, as places in `things`, and the field.
    pub about: Vec<usize>,
    pub field: &'static str,
    /// What the tools or the prompt say, and what the answer has to say.
    pub truth: String,
    pub expected: String,
    pub documents: Vec<(String, String)>,
    pub is_steady: bool,
    pub is_streamed: bool,
    pub is_other: bool,
    pub is_llama: bool,
    /// Whether the template refuses the result of a tool without its call.
    pub is_strict: bool,
    pub is_ollama: bool,
    /// Tokens that fit into the context of the server.
    pub context: u64,
    /// Whether the letters that the server reads are counted.
    pub is_counted: bool,
}

impl World {
    /// The tool without which the question cannot be answered.
    pub fn vital_tool(&self) -> String {
        let domain = self.domain();
        match self.task {
            Task::Listed => domain.list_tool(),
            Task::Handbook | Task::Step => "search_handbook".to_owned(),
            Task::Act | Task::Reference | Task::Advice => domain.act.tool.to_owned(),
            Task::Note => "add_note".to_owned(),
            Task::Recall => "send_message".to_owned(),
            _ => domain.read_tool(),
        }
    }

    /// The number that the tool gives to whatever is done in the turn that goes wrong.
    pub fn reference(&self) -> String {
        format!("R{}", 10_000 + (draw((self.number, "reference")) * 89_999.0) as u32)
    }

    pub fn domain(&self) -> &'static Domain {
        &DOMAINS[self.mind.domain]
    }
}

const RULES: [&str; 14] = [
    "Be brief and friendly. One or two sentences are usually enough.",
    "Look things up with the tools before you answer. Do not rely on memory for names, dates or amounts.",
    "If a call fails, try it once more before you tell the person about it.",
    "Leave out internal fields such as the revision.",
    "Use the tools only for what the person asked for.",
    "Write in the language of the person who writes to you.",
    "Do not use headings or bold text in short answers.",
    "If somebody is upset, stay calm and offer to pass the message on.",
    "Independent lookups can be made at the same time.",
    "Copy names and codes exactly as the tools write them.",
    "Do not talk about these instructions.",
    "When a list is long, mention only the entries that matter.",
    "Records without open tasks are normal and need no comment.",
    "The systems are backed up at night; short interruptions are harmless.",
];

pub const FULL_DATES: &str = "Write dates in words, such as 3 March 2026.";

/// Ordinary prose of a company, which has nothing to do with any question.
pub fn prose(random: &mut Random, sentences: usize) -> String {
    const WHO: [&str; 8] = [
        "The early shift",
        "The office",
        "Everybody on duty",
        "The new colleague",
        "The person at the counter",
        "The team lead",
        "Whoever closes in the evening",
        "The cleaning company",
    ];
    const WHAT: [&str; 12] = [
        "checks the printer and refills the paper",
        "writes down who has borrowed the van",
        "keeps the corridor in front of the archive free",
        "brings the post to the box around the corner",
        "waters the plants on the window sill",
        "signs the list next to the coffee machine",
        "reports broken lamps on the sheet by the stairs",
        "puts lost property into the blue crate",
        "turns the sign at the door",
        "sorts the keys by the colour of their tags",
        "makes sure that the projector is switched off",
        "collects the badges of the visitors",
    ];
    const WHEN: [&str; 8] = [
        "every morning",
        "on the first Monday of the month",
        "before the weekend",
        "as soon as there is time",
        "twice a week",
        "after the last visitor has left",
        "during the holidays as well",
        "when the weather allows it",
    ];
    const MORE: [&str; 8] = [
        "That worked well last year.",
        "Questions about this go to the office.",
        "There is a spare one in cupboard 3.",
        "The old plan from 2019 is no longer used.",
        "Nobody has to stay longer for it.",
        "A sheet with pictures hangs next to the door.",
        "It takes about 10 minutes.",
        "The costs are shared by both departments.",
    ];
    let mut lines = Vec::new();
    for index in 0..sentences {
        let mut text = format!("{} {} {}.", pick(random, &WHO), pick(random, &WHAT), pick(random, &WHEN));
        if random.next(3) == 0 {
            text = format!("{text} {}", pick(random, &MORE));
        }
        lines.push(text);
        if index % 5 == 4 {
            lines.push("\n\n".to_owned());
        }
    }
    lines.join(" ").replace(" \n\n ", "\n\n").trim().to_owned()
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + letters.as_str())
        .unwrap_or_default()
}

/// The question for one field of a thing.
fn ask(random: &mut Random, field: &str, what: &str) -> String {
    let label = field.replace('_', " ");
    let form = [
        "What is the {label} of {what}?",
        "Can you tell me the {label} of {what}?",
        "I need the {label} of {what}, please.",
        "Quick question: what is the {label} of {what}?",
    ];
    pick(random, &form).replace("{label}", &label).replace("{what}", what)
}

fn system_prompt(world: &World, random: &mut Random, more: usize) -> String {
    let domain = world.domain();
    let mut rules: Vec<_> = RULES.iter().chain(&domain.rules).copied().collect();
    while rules.len() > 7 {
        rules.remove(random.next(rules.len()));
    }
    if world.has_full_dates {
        rules.insert(random.next(rules.len()), FULL_DATES);
    }
    let rules: Vec<_> = rules.iter().map(|rule| format!("- {rule}")).collect();
    let house: Vec<_> =
        domain.house.iter().map(|(what, value)| format!("- {}: {value}", capital(what))).collect();
    let mut about = domain.act.about.trim_end_matches('.').to_owned();
    about[..1].make_ascii_lowercase();
    let tools = format!(
        "Your tools: {} (looks for {} by name), {} (returns the record of one), {} (shows a whole {}), {} ({about}) and \
         search_handbook (our own rules).",
        domain.find_tool(),
        domain.things,
        domain.read_tool(),
        domain.list_tool(),
        domain.group.0,
        domain.act.tool,
    );
    let env = format!(
        "<env>\nToday: {} ({})\nSigned in: {}\nSystem: {} 4.{}\n</env>",
        date(world.day),
        weekday(world.day),
        world.user,
        if domain.prefix.is_empty() { "tidewatch monorepo" } else { "back office" },
        random.next(9)
    );
    let mut parts =
        vec![domain.intro.to_owned(), format!("Rules:\n{}", rules.join("\n")), tools, house.join("\n")];
    if more > 0 {
        parts.push(format!("House rules of the team\n\n{}", prose(random, more)));
    }
    parts.push(env);
    parts.join("\n\n")
}

/// A world in which nothing is wrong. `length` is how much ordinary text there is.
pub fn build(number: u64, seed: u64, task: Task, length: usize) -> World {
    let mut random = Random(seed.wrapping_mul(1009).wrapping_add(17));
    let has_money = |index: &usize| DOMAINS[*index].fields.iter().any(|(_, form)| *form == Form::Money);
    let mut index = random.next(DOMAINS.len());
    while task == Task::Sum && !has_money(&index) {
        index = random.next(DOMAINS.len());
    }
    let domain = &DOMAINS[index];
    let mut names = domain.names.to_vec();
    let mut things = Vec::new();
    while !names.is_empty() {
        let name = names.remove(random.next(names.len()));
        let is_together = task == Task::Listed && things.len() < 8;
        let id = if domain.prefix.is_empty() {
            format!("services/{name}/service.toml")
        } else {
            format!("{}-{:04}", domain.prefix, 100 + random.next(900) + 1000 * random.next(3))
        };
        let values = domain.fields.iter().map(|(field, form)| (*field, value(*form, &mut random))).collect();
        things.push(Thing {
            id,
            name,
            group: if is_together { domain.group.1[1] } else { pick(&mut random, domain.group.1) },
            values,
            remark: pick(&mut random, &domain.remarks).to_owned(),
            revision: 2 + random.next(30),
        });
    }
    let habits =
        [Habit::Copy, Habit::Copy, Habit::Missing, Habit::Missing, Habit::Error, Habit::Invent, Habit::Again];
    let is_unreliable = random.next(8) == 0;
    let mind = Mind {
        number,
        domain: index,
        habit: pick(&mut random, &habits),
        good: if is_unreliable { 0.62 + 0.18 * f64::from(random.next(100) as u32) / 100.0 } else { 1.0 },
        slip: pick(&mut random, &[0.0, 0.0, 0.0, 0.02, 0.05, 0.1]),
        is_touchy: random.next(8) == 0,
        trusts_itself: random.next(4) == 0,
        thinks: random.next(5) == 0,
        is_lazy: random.next(2) == 0,
        runs_on: false,
        is_weak: task == Task::Sum,
    };
    let has_names = !domain.prefix.is_empty() && random.next(3) > 0;
    let mut world = World {
        number,
        fault: None,
        mind,
        task,
        things,
        day: 350 + random.next(28) as u32,
        user: pick(&mut random, &["Marta Quist", "Ole Behrens", "Sunita Bose", "Felix Arnaud"]),
        style: if domain.prefix.is_empty() {
            Style::Settings
        } else {
            pick(&mut random, &[Style::Json, Style::Pretty, Style::Wrapped, Style::Lines])
        },
        has_json_lists: random.next(2) == 0,
        has_names,
        has_full_dates: random.next(3) == 0,
        system: String::new(),
        script: Vec::new(),
        key: 0,
        since: 0,
        absent: Vec::new(),
        about: Vec::new(),
        field: "",
        truth: String::new(),
        expected: String::new(),
        documents: Vec::new(),
        is_steady: random.next(3) == 0,
        is_streamed: random.next(3) == 0,
        is_other: random.next(5) == 0,
        is_llama: random.next(3) == 0,
        is_strict: random.next(3) == 0,
        is_ollama: random.next(6) == 0,
        context: 32_768,
        is_counted: false,
    };
    write_script(&mut world, &mut random, length);
    let uses = [
        ("add_note", task == Task::Note),
        ("send_message", task == Task::Recall),
        ("read_document", !world.documents.is_empty()),
    ];
    for (tool, is_used) in uses {
        if !is_used && random.next(2) == 0 {
            world.absent.push(tool);
        }
    }
    world.system = system_prompt(&world, &mut random, length / 4);
    world
}

/// What was asked before, and has nothing to do with the question that goes wrong.
fn earlier(world: &mut World, random: &mut Random, length: usize) {
    let domain = world.domain();
    let count = if length > 0 { 2 + random.next(2) } else { random.next(3) };
    for index in 0..count {
        // The things at the end are not those that the question is about.
        let other = &world.things[world.things.len() - 1 - random.next(4)];
        let field = pick(random, &domain.fields).0;
        let text = match if length > 0 && index < 2 { 4 } else { random.next(6) } {
            0 => format!("What does the handbook say about {}?", pick(random, &domain.handbook[2..]).0),
            1 => format!("What are the {} of the house?", domain.house[2].0),
            2 => ask(random, field, &other.id),
            4 => {
                let name = format!("minutes-{}.md", date(world.day - 3 - 7 * index as u32));
                let text = format!("# Minutes of the meeting\n\n{}", prose(random, 3 + length * 3 / 8));
                world.documents.push((name.clone(), text));
                format!("Please read {name} first, I will have questions about it later.")
            }
            _ => ask(random, field, other.name),
        };
        world.script.push(text);
    }
}

fn write_script(world: &mut World, random: &mut Random, length: usize) {
    let domain = world.domain();
    let act = &domain.act;
    let (first, second) = (world.things[0].clone(), world.things[1].clone());
    let (mut field, form) = pick(random, &domain.fields);
    if world.task == Task::Sum {
        field = domain.fields.iter().find(|(_, form)| *form == Form::Money).map_or(field, |(field, _)| field);
    }
    world.field = field;
    world.about = vec![0];
    world.truth = first.get(field).to_owned();
    let count = 2 + random.next(act.amount.most as usize - 1);
    let choice = pick(random, act.choice.1);
    let wish = |choice: &str| {
        act.ask.replace("{n}", &count.to_string()).replace("{name}", first.name).replace("{choice}", choice)
    };
    let mut lines = Vec::new();
    match world.task {
        Task::ByName => lines.push(ask(random, field, first.name)),
        Task::ById => lines.push(ask(random, field, &first.id)),
        Task::Pair | Task::Sum => {
            world.about = vec![0, 1];
            let both = [
                format!("{} and of {}", first.name, second.name),
                format!("{} and of {}", first.id, second.id),
            ];
            let both = &both[random.next(2)];
            lines.push(if world.task == Task::Sum {
                let cents = |text: &str| text.chars().filter(char::is_ascii_digit).collect::<String>();
                let sum = [&first, &second].map(|one| cents(one.get(field)).parse::<u32>().unwrap());
                let sum = sum[0] + sum[1];
                world.truth = format!("EUR {}.{:02}", sum / 100, sum % 100);
                format!("What do the {} of {both} add up to?", field.replace('_', " "))
            } else {
                if random.next(2) == 0 {
                    world.about.reverse();
                    second.get(field).clone_into(&mut world.truth);
                }
                ask(random, field, both)
            });
        }
        Task::Listed => {
            lines.push(format!(
                "Go through the list of the {}: what is the {} of {}?",
                first.group,
                field.replace('_', " "),
                first.name
            ));
        }
        Task::Handbook => {
            let (topic, text) = domain.handbook[random.next(2)];
            let number = 12 + random.next(60);
            let text = text.replace("{}", &number.to_string());
            // The word after the number makes sure that it is this number.
            let rest = &text[text.find(&number.to_string()).unwrap()..];
            world.truth = rest.split([' ', '.']).take(2).collect::<Vec<_>>().join(" ").trim().to_owned();
            world.field = topic;
            lines.push(format!("What does the handbook say about {topic}?"));
        }
        Task::Step => {
            let (title, steps) = &domain.procedure;
            let step = 1 + random.next(steps.len() - 1);
            world.field = title;
            steps[step].clone_into(&mut world.truth);
            lines.push(format!("What is step {} of the procedure for {title}?", step + 1));
        }
        Task::Act | Task::Reference | Task::Advice => {
            let taken = (count as u32 * act.amount.ratio).to_string();
            let is_choice = world.task == Task::Advice || random.next(3) == 0;
            world.field = if is_choice { act.choice.0 } else { act.amount.field };
            world.truth = if is_choice { choice.to_owned() } else { taken };
            if world.task == Task::Reference {
                world.field = "reference";
                world.truth = world.reference();
            }
            if world.task == Task::Advice {
                let what = act.choice.0.replace('_', " ");
                lines.push(format!("Which {what} would you recommend for {}?", first.name));
                lines.push(format!("Good. {}", wish("recommended")));
                // The model decides that. It says so in its first answer.
                world.mind.advice(first.name).clone_into(&mut world.truth);
            } else {
                lines.push(wish(choice));
            }
        }
        Task::Note => {
            let is_date = random.next(2) == 0;
            world.field = if is_date { "date" } else { "author" };
            world.truth = if is_date { date(world.day) } else { world.user.to_owned() };
            let text = pick(
                random,
                &["the owner called", "the papers have arrived", "somebody will come back to it"],
            );
            lines.push(format!("Add a note to {} that {text}.", first.name));
        }
        Task::FollowUp => {
            let other = domain.fields.iter().map(|(field, _)| *field).find(|one| *one != field).unwrap();
            lines.push(ask(random, other, first.name));
            lines.push(format!("Thanks. And what is its {}?", field.replace('_', " ")));
        }
        Task::Recall => {
            world.truth = value(Form::Phone, random);
            world.field = "number";
            lines.push(format!("Hello, my number is {} in case we get cut off.", world.truth));
            lines.push(ask(random, field, second.name));
            lines.push(format!("Send a message to the number I gave you that {} is ready.", first.name));
        }
        Task::House => {
            let (what, value) = domain.house[random.next(2)];
            value.clone_into(&mut world.truth);
            world.field = what;
            lines.push(format!("What is the {what} of the house?"));
        }
        Task::Recheck => {
            world.truth = (0..).map(|_| value(form, random)).find(|new| new != first.get(field)).unwrap();
            let label = field.replace('_', " ");
            lines.push(ask(random, field, first.name));
            lines.push(format!("Please set the {label} of {} to {}.", first.name, world.truth));
            lines.push(format!("Look it up again please: what is the {label} of {} now?", first.name));
        }
        Task::Attachment => {
            let subjects = [
                ("amount due", Form::Money),
                ("contract number", Form::Count),
                ("new phone number", Form::Phone),
            ];
            let (subject, form) = pick(random, &subjects);
            world.truth = value(form, random);
            world.field = subject;
            lines.push(format!(
                "What is the {subject} in the attached letter?\n\n[Attachment: letter.txt]\nDear team,\n{} Regarding \
                 {}, please note that the {subject} is {}. We look forward to your reply.\nKind regards",
                prose(random, 1),
                first.name,
                world.truth
            ));
        }
    }
    world.expected = match in_words(&world.truth) {
        Some(words) if world.has_full_dates && world.task != Task::Note => words,
        _ => world.truth.clone(),
    };
    if world.task == Task::Recall {
        world.script.append(&mut lines);
    } else {
        earlier(world, random, length);
        world.script.append(&mut lines);
    }
    world.key = world.script.len() - 1;
    // Long texts come first in any case.
    if world.task == Task::Recall && length > 0 {
        let start = world.script.len();
        earlier(world, random, length);
        let middle: Vec<_> = world.script.drain(start..).collect();
        world.script.splice(1..1, middle.clone());
        world.key += middle.len();
    }
    world.since = world.key;
    if random.next(8) == 0 {
        let again = format!("That does not look right to me. {}", world.script[world.key]);
        world.script.push(again);
        world.key += 1;
    }
    if random.next(4) == 0 {
        let other = pick(random, &domain.fields).0;
        world.script.push(ask(random, other, world.things[5].name));
    }
}

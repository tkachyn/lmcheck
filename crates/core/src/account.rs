//! Accounts for every part of a request: does the prompt that the server builds contain it?
//!
//! Searching the prompt for the text that was sent is wrong in both directions. Templates escape, trim and split text,
//! which looks like a loss, and a lost text can stand elsewhere in the prompt. So the request is changed instead: a part
//! has arrived if a word that was put at its end appears, and it is lost only if the prompt stays exactly the same
//! whatever the part contains.

use serde_json::Value;

use crate::engine::{Answer, Chat};
use crate::http::Failure;
use crate::tools::{schema, schema_field};

type Render<'a> = &'a dyn Fn(&Chat) -> Result<Answer<String>, Failure>;

/// What a part of a request is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    System,
    User,
    /// An answer of the assistant.
    Assistant,
    /// What the assistant said next to a tool call.
    Remark,
    ToolArguments,
    ToolResult,
    /// A message with a role that is not in the API, so that many templates have no place for it.
    Other,
    ToolDescription,
    FieldName(Level),
    FieldDescription(Level),
    AllowedValue,
}

/// Where a tool field is. Templates often handle these differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    Top,
    InField,
    InList,
}

impl Level {
    fn of(field: &str) -> Self {
        match field {
            _ if field.contains('[') => Self::InList,
            _ if field.contains('.') => Self::InField,
            _ => Self::Top,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub role: Role,
    /// The position of the tool that this belongs to.
    pub tool: Option<usize>,
    /// Where a tool field is, such as `edits[].path`. Empty for everything else.
    pub field: String,
    place: Place,
}

impl Part {
    /// Servers can refuse a tool with another field name or value, but not one with another description.
    fn is_plain(&self) -> bool {
        self.role != Role::AllowedValue && matches!(self.place, Place::Text(_) | Place::Json(_))
    }

    /// Whether this is the text of a message, and not a remark next to a call, which many templates leave out.
    pub fn is_said(&self) -> bool {
        matches!(self.role, Role::System | Role::User | Role::Assistant | Role::ToolResult | Role::Other)
    }

    /// The position of the message that this belongs to.
    pub fn message(&self) -> Option<usize> {
        let (Place::Text(pointer) | Place::Json(pointer) | Place::Number(pointer) | Place::Name(pointer, _)) =
            &self.place;
        pointer.strip_prefix("/messages/")?.split('/').next()?.parse().ok()
    }

    /// What this part of a message says.
    pub fn text_in(&self, chat: &Chat) -> Option<String> {
        let (Place::Text(pointer) | Place::Json(pointer)) = &self.place else { return None };
        let (index, rest) = pointer.strip_prefix("/messages/")?.split_once('/')?;
        let message = chat.messages.get(index.parse::<usize>().ok()?)?;
        Some(message.pointer(&format!("/{rest}"))?.as_str()?.to_owned())
    }

    /// The position of a text in a message that consists of several.
    pub fn piece(&self) -> Option<usize> {
        let Place::Text(pointer) = &self.place else { return None };
        pointer.strip_prefix("/messages/")?.split_once("/content/")?.1.strip_suffix("/text")?.parse().ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// A JSON pointer to a text.
    Text(String),
    /// A JSON pointer to a text that holds JSON.
    Json(String),
    /// A JSON pointer to a number.
    Number(String),
    /// A JSON pointer to a schema, and the name of one of its properties.
    Name(String, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fate {
    Arrived,
    /// The prompt contains the beginning of the part, but not its end.
    Cut,
    /// The prompt does not depend on this part.
    Lost,
    /// The prompt depends on the part but does not show it, or the part could not be changed.
    Unclear,
}

pub(crate) type Account = Vec<(Part, Fate)>;

/// How often a prompt may be asked for to judge one request. Single losses among many parts take the most.
const MAX_RENDERS: usize = 60;

/// Finds out what happened to every part of `chat`. The error is the server's refusal of the request itself.
pub(crate) fn account(chat: &Chat, render: Render) -> Result<Answer<Account>, Failure> {
    let original = match render(chat)? {
        Ok(prompt) => prompt,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let request = Request::new(chat);
    let parts = request.parts();
    let mut words = Words::unused_in(&request.0);
    let mut fates = vec![Fate::Unclear; parts.len()];
    let all: Vec<usize> = (0..parts.len()).collect();
    let plain = positions(&parts, Part::is_plain);
    let mut suspects = Vec::new();
    for chosen in [&all, &plain] {
        let (changed, marks) = request.with_words(&parts, chosen, Change::LastWord, &mut words);
        if let Ok(prompt) = render(&changed.into_chat(chat))? {
            suspects = sort(&prompt, marks, &mut fates, Fate::Arrived);
            break;
        }
    }
    if !suspects.is_empty() {
        let (changed, marks) = request.with_words(&parts, &suspects, Change::FirstWord, &mut words);
        if let Ok(prompt) = render(&changed.into_chat(chat))? {
            sort(&prompt, marks, &mut fates, Fate::Cut);
        }
        suspects.retain(|index| fates.get(*index) == Some(&Fate::Unclear));
    }
    // Lost parts usually come together, so whole groups are tried before single parts.
    let mut groups = vec![suspects];
    let mut renders = 0;
    while let Some(group) = groups.pop() {
        if group.is_empty() || renders >= MAX_RENDERS {
            continue;
        }
        let mut is_ignored = true;
        // The second time with other words, in case the first ones happened to have no effect.
        for _ in 0..2 {
            let (changed, _) = request.with_words(&parts, &group, Change::Everything, &mut words);
            renders += 1;
            is_ignored = render(&changed.into_chat(chat))?.as_ref() == Ok(&original);
            if !is_ignored {
                break;
            }
        }
        if is_ignored {
            for index in group {
                set(&mut fates, index, Fate::Lost);
            }
        } else if group.len() > 1 {
            let (left, right) = group.split_at(group.len() / 2);
            groups.extend([right.to_vec(), left.to_vec()]);
        }
    }
    Ok(Ok(parts.into_iter().zip(fates).collect()))
}

/// Gives the parts whose word is in the prompt this fate, and returns the others in their order.
fn sort(prompt: &str, marks: Vec<(usize, String)>, fates: &mut [Fate], fate: Fate) -> Vec<usize> {
    let prompt = prompt.to_lowercase();
    let (found, mut others): (Vec<_>, Vec<_>) =
        marks.into_iter().partition(|(_, word)| prompt.contains(word.as_str()));
    for (index, _) in found {
        set(fates, index, fate);
    }
    others.sort_unstable();
    others.into_iter().map(|(index, _)| index).collect()
}

fn set(fates: &mut [Fate], index: usize, fate: Fate) {
    if let Some(slot) = fates.get_mut(index) {
        *slot = fate;
    }
}

/// Whether `remedy` works: afterwards the prompt contains the chosen parts, which are given by their position in the
/// account, and still everything that it contained before.
pub(crate) fn helps(
    chat: &Chat,
    account: &Account,
    chosen: &[usize],
    remedy: impl Fn(&Chat) -> Chat,
    render: Render,
) -> Result<bool, Failure> {
    let arrived = account.iter().enumerate().filter(|(_, (_, fate))| *fate == Fate::Arrived);
    let wanted: Vec<usize> = arrived.map(|(index, _)| index).chain(chosen.iter().copied()).collect();
    all_arrive(chat, &wanted, remedy, render)
}

/// Whether the prompt contains all parts of the request after `remedy`.
pub(crate) fn repairs(chat: &Chat, remedy: impl Fn(&Chat) -> Chat, render: Render) -> Result<bool, Failure> {
    let all: Vec<usize> = (0..Request::new(chat).parts().len()).collect();
    all_arrive(chat, &all, remedy, render)
}

/// What a text in a request belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Owner {
    /// The position of a message.
    Message(usize),
    /// The position of a message with calls, for what stands in their arguments.
    Call(usize),
    /// The position of a tool.
    ToolName(usize),
    /// The position of a tool, and what it says about itself.
    Tool(usize, Part),
}

/// A word that stands for a text of the request.
#[derive(Debug, Clone)]
pub(crate) struct Stand {
    pub word: String,
    pub text: String,
    pub owner: Owner,
}

/// The request with one word in place of each text. Whatever a template does with a text because of what it says, how it
/// begins or how long it is, it does not do with these. Servers never refuse them if there are `only_plain` ones.
pub(crate) fn with_stands(chat: &Chat, only_plain: bool) -> (Chat, Vec<Stand>) {
    let mut request = Request::new(chat);
    let parts = request.parts();
    let mut words = Words::unused_in(&request.0);
    let mut stands = Vec::new();
    // Fields inside a field come after it, and renaming that one first would move them.
    for part in parts.iter().rev().filter(|part| !only_plain || part.is_plain()) {
        let text = match &part.place {
            Place::Number(_) => continue,
            Place::Json(pointer) => {
                let text = request.0.pointer(pointer).and_then(Value::as_str);
                let arguments = text.and_then(|text| serde_json::from_str::<Value>(text).ok());
                arguments.and_then(|mut arguments| first_text(&mut arguments).cloned())
            }
            _ => request.text(part),
        };
        let word = words.next();
        let Some(text) = text else { continue };
        let is_set = match &part.place {
            Place::Text(pointer) => {
                request.0.pointer_mut(pointer).map(|text| *text = Value::String(word.clone()))
            }
            // A long text would keep some of its letters.
            Place::Json(pointer) => request.0.pointer_mut(pointer).and_then(|text| {
                let mut arguments: Value = serde_json::from_str(text.as_str()?).ok()?;
                *first_text(&mut arguments)? = word.clone();
                *text = Value::String(arguments.to_string());
                Some(())
            }),
            place => request.mark(place, Change::Everything, &word),
        };
        if is_set.is_none() || !request.0.to_string().contains(&word) {
            continue;
        }
        let owner = match (part.tool, part.message()) {
            (Some(tool), _) => Owner::Tool(tool, part.clone()),
            (None, Some(message)) if part.role == Role::ToolArguments => Owner::Call(message),
            (None, message) => Owner::Message(message.unwrap_or_default()),
        };
        stands.push(Stand { word, text, owner });
    }
    for index in 0..chat.tools.len() {
        let name = request.0.pointer_mut(&format!("/tools/{index}/function/name"));
        if let Some(name) = name.filter(|name| !only_plain && name.is_string()) {
            let text = name.as_str().unwrap_or_default().to_owned();
            let word = words.next();
            *name = Value::String(word.clone());
            stands.push(Stand { word, text, owner: Owner::ToolName(index) });
        }
    }
    (request.into_chat(chat), stands)
}

/// All parts of a request, in the order of its account.
pub(crate) fn all_parts(chat: &Chat) -> Vec<Part> {
    Request::new(chat).parts()
}

/// The request with other words in place of all texts and names, or only in place of what a server never refuses.
pub(crate) fn with_other_texts(chat: &Chat, only_plain: bool) -> Chat {
    let request = Request::new(chat);
    let parts = request.parts();
    let mut words = Words::unused_in(&request.0);
    let chosen = positions(&parts, |part| !only_plain || part.is_plain());
    request.with_words(&parts, &chosen, Change::Everything, &mut words).0.into_chat(chat)
}

/// The request with `words` at the end of the chosen texts.
pub(crate) fn longer(chat: &Chat, chosen: &[usize], words: &str) -> Chat {
    with_changed(chat, chosen, &|text| text.push_str(words))
}

/// The request with nothing but `words` in the chosen texts.
pub(crate) fn with_only(chat: &Chat, chosen: &[usize], words: &str) -> Chat {
    with_changed(chat, chosen, &|text| words.clone_into(text))
}

fn with_changed(chat: &Chat, chosen: &[usize], change: &dyn Fn(&mut String)) -> Chat {
    let mut request = Request::new(chat);
    let parts = request.parts();
    for part in chosen.iter().filter_map(|index| parts.get(*index)) {
        match &part.place {
            Place::Text(pointer) => {
                if let Some(Value::String(text)) = request.0.pointer_mut(pointer) {
                    change(text);
                }
            }
            Place::Json(pointer) => {
                if let Some(Value::String(text)) = request.0.pointer_mut(pointer)
                    && let Ok(mut arguments) = serde_json::from_str::<Value>(text)
                    && let Some(inner) = first_text(&mut arguments)
                {
                    let old = Value::String(inner.clone()).to_string();
                    change(inner);
                    let new = Value::String(inner.clone()).to_string();
                    // With other blanks, a server would have to read everything after it again.
                    *text = if text.matches(&old).count() == 1 {
                        text.replacen(&old, &new, 1)
                    } else {
                        arguments.to_string()
                    };
                }
            }
            Place::Number(_) | Place::Name(..) => {}
        }
    }
    request.into_chat(chat)
}

/// The request with only the beginning of every text. It has the same parts in the same order.
pub(crate) fn shorter(chat: &Chat, letters: usize) -> Chat {
    let cut = |text: &str| -> Option<String> {
        let (at, _) = text.char_indices().nth(letters)?;
        let start = text.get(..at)?;
        // No half of a word.
        Some(start.rsplit_once(char::is_whitespace).map_or(start, |(start, _)| start).to_owned())
    };
    let mut request = Request::new(chat);
    for part in request.parts() {
        match &part.place {
            Place::Text(pointer) => {
                if let Some(Value::String(text)) = request.0.pointer_mut(pointer)
                    && let Some(short) = cut(text)
                {
                    *text = short;
                }
            }
            Place::Json(pointer) => {
                if let Some(Value::String(text)) = request.0.pointer_mut(pointer)
                    && let Ok(mut arguments) = serde_json::from_str::<Value>(text)
                    && let Some(inner) = first_text(&mut arguments)
                    && let Some(short) = cut(inner)
                {
                    *inner = short;
                    *text = arguments.to_string();
                }
            }
            Place::Number(_) | Place::Name(..) => {}
        }
    }
    request.into_chat(chat)
}

/// Whether [`longer`] has an effect on this part.
pub(crate) fn can_be_longer(chat: &Chat, part: &Part) -> bool {
    match &part.place {
        Place::Text(_) => true,
        Place::Json(pointer) => {
            let request = Request::new(chat);
            let text = request.0.pointer(pointer).and_then(Value::as_str);
            let arguments = text.and_then(|text| serde_json::from_str::<Value>(text).ok());
            arguments.is_some_and(|mut arguments| first_text(&mut arguments).is_some())
        }
        Place::Number(_) | Place::Name(..) => false,
    }
}

fn all_arrive(
    chat: &Chat,
    wanted: &[usize],
    remedy: impl Fn(&Chat) -> Chat,
    render: Render,
) -> Result<bool, Failure> {
    let request = Request::new(chat);
    let mut words = Words::unused_in(&request.0);
    let mut wanted = wanted.to_vec();
    wanted.sort_unstable();
    let (changed, marks) = request.with_words(&request.parts(), &wanted, Change::LastWord, &mut words);
    let Ok(prompt) = render(&remedy(&changed.into_chat(chat)))? else { return Ok(false) };
    let prompt = prompt.to_lowercase();
    Ok(marks.len() == wanted.len() && marks.iter().all(|(_, word)| prompt.contains(word.as_str())))
}

/// The positions of the parts for which `wanted` holds.
fn positions(parts: &[Part], wanted: impl Fn(&Part) -> bool) -> Vec<usize> {
    parts.iter().enumerate().filter(|(_, part)| wanted(part)).map(|(index, _)| index).collect()
}

/// The positions of the parts that are lost and for which `wanted` holds.
pub(crate) fn lost(account: &Account, wanted: impl Fn(&Part) -> bool) -> Vec<usize> {
    let parts = account.iter().enumerate();
    parts.filter(|(_, (part, fate))| *fate == Fate::Lost && wanted(part)).map(|(index, _)| index).collect()
}

/// The positions of everything about tools that the model does not get in full, unless it can read the same in another
/// place of that tool: many descriptions name the allowed values.
pub(crate) fn missing_details(chat: &Chat, account: &Account) -> Vec<usize> {
    let request = Request::new(chat);
    let is_told = |part: &Part| {
        let Some(text) = request.text(part) else { return false };
        account.iter().filter(|(other, fate)| *fate == Fate::Arrived && other.tool == part.tool).any(
            |(other, _)| {
                let is_about = match other.role {
                    Role::ToolDescription => true,
                    Role::FieldDescription(_) => is_same_or_inside(&part.field, &other.field),
                    _ => false,
                };
                is_about && request.text(other).is_some_and(|other| contains_words(&other, &text))
            },
        )
    };
    let details = account.iter().enumerate();
    details
        .filter(|(_, (part, fate))| {
            part.tool.is_some() && matches!(fate, Fate::Lost | Fate::Cut) && !is_told(part)
        })
        .map(|(index, _)| index)
        .collect()
}

fn is_same_or_inside(field: &str, outer: &str) -> bool {
    field.strip_prefix(outer).is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

/// Whether `text` contains `words` as they are, and not only as a part of a longer word.
fn contains_words(text: &str, words: &str) -> bool {
    let words = words.trim();
    !words.is_empty()
        && text.match_indices(words).any(|(start, found)| {
            let (before, rest) = text.split_at(start);
            let after = rest.strip_prefix(found).unwrap_or_default();
            !before.ends_with(char::is_alphanumeric) && !after.starts_with(char::is_alphanumeric)
        })
}

/// Repeats tool fields, which are given by their position in the account, in the description of their tool.
pub(crate) fn repeat_in_tool_descriptions(chat: &Chat, chosen: &[usize]) -> Chat {
    let mut request = Request::new(chat);
    let parts = request.parts();
    let mut repeated: Vec<(Option<usize>, &str)> = Vec::new();
    for part in chosen.iter().filter_map(|index| parts.get(*index)) {
        let field = (part.tool, part.field.as_str());
        if part.field.is_empty() || repeated.contains(&field) {
            continue;
        }
        repeated.push(field);
        let texts = |wanted: fn(Role) -> bool| -> Vec<String> {
            let same = parts.iter().filter(|other| (other.tool, other.field.as_str()) == field);
            same.filter(|other| wanted(other.role)).filter_map(|other| request.text(other)).collect()
        };
        let mut line = format!("{}:", part.field);
        for text in texts(|role| matches!(role, Role::FieldDescription(_))) {
            line = format!("{line} {text}");
        }
        let values = texts(|role| role == Role::AllowedValue);
        if !values.is_empty() {
            line = format!("{line} Allowed values: {}.", values.join(", "));
        }
        let tool = part.tool.and_then(|index| request.0.pointer_mut(&format!("/tools/{index}/function")));
        if let Some(Value::Object(tool)) = tool {
            let described = match tool.get("description").and_then(Value::as_str) {
                Some(text) => format!("{text}\n{line}"),
                None => line,
            };
            tool.insert("description".to_owned(), Value::String(described));
        }
    }
    request.into_chat(chat)
}

/// Texts up to this many bytes hardly change how long a request is.
const SHORT: usize = 200;

/// What to change in a part.
#[derive(Clone, Copy)]
enum Change {
    /// The rest stays, because a template may look at how a text starts or ends.
    LastWord,
    FirstWord,
    Everything,
}

impl Change {
    /// The changed text. Fails if there is no first word apart from the last one.
    fn apply(self, text: &str, word: &str) -> Option<String> {
        // Words of plain letters. A text in another script has none and is replaced as a whole.
        let mut runs = text.split(|letter: char| !letter.is_ascii_alphabetic()).filter(|run| run.len() > 1);
        let (first, last) = (runs.next(), runs.next_back());
        let (run, start) = match self {
            Self::FirstWord => {
                last?;
                (first?, text.find(first?)?)
            }
            Self::LastWord => match last.or(first) {
                Some(run) => (run, text.rfind(run)?),
                None => (text, 0),
            },
            // A long text that is left out for its length would be back if it became short.
            Self::Everything if text.len() > SHORT => {
                let other = |letter: char| match letter {
                    'a'..='y' | 'A'..='Y' => char::from_u32(u32::from(letter) + 1).unwrap_or(letter),
                    _ => letter,
                };
                return Some(format!("{word} {}", text.chars().map(other).collect::<String>()));
            }
            Self::Everything => (text, 0),
        };
        let (before, rest) = text.split_at_checked(start)?;
        Some(format!("{before}{word}{}", rest.strip_prefix(run)?))
    }
}

/// The messages and tools of a chat as one JSON value, so that every part has a pointer.
#[derive(Clone)]
struct Request(Value);

impl Request {
    fn new(chat: &Chat) -> Self {
        Self(serde_json::json!({"messages": chat.messages, "tools": chat.tools}))
    }

    fn into_chat(mut self, like: &Chat) -> Chat {
        let mut take = |key: &str| match self.0.get_mut(key).map(Value::take) {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        };
        Chat { messages: take("messages"), tools: take("tools"), ..like.clone() }
    }

    fn parts(&self) -> Vec<Part> {
        let mut parts = Vec::new();
        let list = |key: &str| self.0.get(key).and_then(Value::as_array).into_iter().flatten().enumerate();
        for (index, message) in list("messages") {
            add_message(&mut parts, &format!("/messages/{index}"), message);
        }
        for (index, tool) in list("tools") {
            let mut fields = ToolParts { tool: index, parts: &mut parts };
            let at = format!("/tools/{index}/function");
            if tool.pointer("/function/description").is_some_and(is_text) {
                fields.add(Role::ToolDescription, "", Place::Text(format!("{at}/description")));
            }
            if let Some((field, schema)) = schema_field(tool).zip(schema(tool)) {
                fields.add_schema(&format!("{at}/{}", escape(field)), schema, "", 0);
            }
        }
        parts
    }

    /// What a part of a tool says.
    fn text(&self, part: &Part) -> Option<String> {
        match &part.place {
            Place::Text(pointer) => self.0.pointer(pointer)?.as_str().map(str::to_owned),
            Place::Number(pointer) => self.0.pointer(pointer).map(Value::to_string),
            Place::Name(_, name) => Some(name.clone()),
            Place::Json(_) => None,
        }
    }

    /// Changes each of the chosen parts, which are in their order, and returns the word that was put into it.
    fn with_words(
        &self,
        parts: &[Part],
        chosen: &[usize],
        change: Change,
        words: &mut Words,
    ) -> (Self, Vec<(usize, String)>) {
        let mut request = self.clone();
        let mut marks = Vec::new();
        // Fields inside a field come after it, and renaming that one first would move them.
        for index in chosen.iter().rev() {
            let Some(part) = parts.get(*index) else { continue };
            let word = if matches!(part.place, Place::Number(_)) { words.number() } else { words.next() };
            if request.mark(&part.place, change, &word).is_some() {
                marks.push((*index, word));
            }
        }
        (request, marks)
    }

    fn mark(&mut self, place: &Place, change: Change, word: &str) -> Option<()> {
        match place {
            Place::Text(pointer) => {
                let text = self.0.pointer_mut(pointer)?;
                *text = Value::String(change.apply(text.as_str()?, word)?);
            }
            Place::Json(pointer) => {
                let text = self.0.pointer_mut(pointer)?;
                let mut arguments: Value = serde_json::from_str(text.as_str()?).ok()?;
                let inner = first_text(&mut arguments)?;
                *inner = change.apply(inner, word)?;
                *text = Value::String(arguments.to_string());
            }
            Place::Number(pointer) => *self.0.pointer_mut(pointer)? = word.parse::<u64>().ok()?.into(),
            Place::Name(pointer, name) => {
                let schema = self.0.pointer_mut(pointer)?;
                let properties = schema.get_mut("properties")?.as_object_mut()?;
                // The order of the fields has to stay, because it is part of the prompt.
                *properties = std::mem::take(properties)
                    .into_iter()
                    .map(|(key, property)| (if key == *name { word.to_owned() } else { key }, property))
                    .collect();
                for required in schema.get_mut("required").and_then(Value::as_array_mut).into_iter().flatten()
                {
                    if required == name {
                        *required = Value::String(word.to_owned());
                    }
                }
                let root = pointer.split('/').take(5).collect::<Vec<_>>().join("/");
                let place = pointer.strip_prefix(&root)?;
                let old = format!("#{place}/properties/{}", escape(name));
                redirect(self.0.pointer_mut(&root)?, &old, &format!("#{place}/properties/{word}"));
            }
        }
        Some(())
    }
}

/// Makes references inside a schema follow a field to its new name.
fn redirect(schema: &mut Value, old: &str, new: &str) {
    match schema {
        Value::Array(items) => items.iter_mut().for_each(|item| redirect(item, old, new)),
        Value::Object(fields) => {
            if let Some(Value::String(target)) = fields.get_mut("$ref")
                && let Some(rest) = target.strip_prefix(old)
                && (rest.is_empty() || rest.starts_with('/'))
            {
                *target = format!("{new}{rest}");
            }
            fields.values_mut().for_each(|field| redirect(field, old, new));
        }
        _ => {}
    }
}

/// A name as a part of a JSON pointer.
fn escape(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

fn is_text(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !text.trim().is_empty())
}

fn add_message(parts: &mut Vec<Part>, at: &str, message: &Value) {
    let calls = message.get("tool_calls").and_then(Value::as_array);
    let role = match message.get("role").and_then(Value::as_str) {
        Some("system" | "developer") => Role::System,
        Some("user") => Role::User,
        Some("assistant") if calls.is_some_and(|calls| !calls.is_empty()) => Role::Remark,
        Some("assistant") => Role::Assistant,
        Some("tool" | "function") => Role::ToolResult,
        Some(_) => Role::Other,
        None => return,
    };
    let mut add = |role, place| parts.push(Part { role, tool: None, field: String::new(), place });
    match message.get("content") {
        Some(text) if is_text(text) => add(role, Place::Text(format!("{at}/content"))),
        Some(Value::Array(pieces)) => {
            for (index, piece) in pieces.iter().enumerate() {
                if piece.get("text").is_some_and(is_text) {
                    add(role, Place::Text(format!("{at}/content/{index}/text")));
                }
            }
        }
        _ => {}
    }
    for (index, call) in calls.into_iter().flatten().enumerate() {
        if call.pointer("/function/arguments").is_some_and(Value::is_string) {
            let pointer = format!("{at}/tool_calls/{index}/function/arguments");
            add(Role::ToolArguments, Place::Json(pointer));
        }
    }
}

/// Deeper schemas than this are not looked into.
const MAX_DEPTH: usize = 16;

/// Collects the parts of one tool.
struct ToolParts<'a> {
    tool: usize,
    parts: &'a mut Vec<Part>,
}

impl ToolParts<'_> {
    fn add(&mut self, role: Role, field: &str, place: Place) {
        self.parts.push(Part { role, tool: Some(self.tool), field: field.to_owned(), place });
    }

    fn add_schema(&mut self, at: &str, schema: &Value, field: &str, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        // The description of the whole parameter object says nothing about a field.
        if !field.is_empty() && schema.get("description").is_some_and(is_text) {
            let role = Role::FieldDescription(Level::of(field));
            self.add(role, field, Place::Text(format!("{at}/description")));
        }
        let list = |key: &str| schema.get(key).and_then(Value::as_array).into_iter().flatten().enumerate();
        let fixed = schema.get("const").map(|value| (format!("{at}/const"), value));
        let values = list("enum").map(|(index, value)| (format!("{at}/enum/{index}"), value));
        for (pointer, value) in values.chain(fixed) {
            if is_text(value) {
                self.add(Role::AllowedValue, field, Place::Text(pointer));
            } else if value.is_number() {
                self.add(Role::AllowedValue, field, Place::Number(pointer));
            }
        }
        let inside = |name: &str| if field.is_empty() { name.to_owned() } else { format!("{field}.{name}") };
        let fields = |key: &str| schema.get(key).and_then(Value::as_object).into_iter().flatten();
        for (name, property) in fields("properties") {
            let inner = inside(name);
            let place = Place::Name(at.to_owned(), name.clone());
            self.add(Role::FieldName(Level::of(&inner)), &inner, place);
            self.add_schema(&format!("{at}/properties/{}", escape(name)), property, &inner, depth + 1);
        }
        // Schemas that other fields refer to.
        for key in ["$defs", "definitions"] {
            for (name, definition) in fields(key) {
                self.add_schema(
                    &format!("{at}/{key}/{}", escape(name)),
                    definition,
                    &inside(name),
                    depth + 1,
                );
            }
        }
        for (key, name) in [("items", "[]"), ("additionalProperties", ".*")] {
            if let Some(inner) = schema.get(key).filter(|inner| inner.is_object()) {
                self.add_schema(&format!("{at}/{key}"), inner, &format!("{field}{name}"), depth + 1);
            }
        }
        for key in ["items", "prefixItems"] {
            for (index, inner) in list(key) {
                self.add_schema(
                    &format!("{at}/{key}/{index}"),
                    inner,
                    &format!("{field}[{index}]"),
                    depth + 1,
                );
            }
        }
        for key in ["anyOf", "oneOf", "allOf"] {
            for (index, choice) in list(key) {
                self.add_schema(&format!("{at}/{key}/{index}"), choice, field, depth + 1);
            }
        }
    }
}

fn first_text(value: &mut Value) -> Option<&mut String> {
    match value {
        Value::String(text) => Some(text),
        Value::Array(items) => items.iter_mut().find_map(first_text),
        Value::Object(fields) => fields.values_mut().find_map(first_text),
        _ => None,
    }
}

/// Words of plain letters, which no template escapes, and which do not appear in the request.
struct Words {
    prefix: String,
    count: u32,
}

impl Words {
    fn unused_in(request: &Value) -> Self {
        let text = request.to_string().to_lowercase();
        let mut prefix = "zqv".to_owned();
        while text.contains(&prefix) {
            prefix.push('q');
        }
        Self { prefix, count: 0 }
    }

    fn next(&mut self) -> String {
        let mut word = self.prefix.clone();
        let mut rest = self.count;
        self.count += 1;
        // All words have the same length, so that none is the beginning of another.
        for _ in 0..5 {
            word.push(char::from(b'a' + u8::try_from(rest % 26).unwrap_or_default()));
            rest /= 26;
        }
        word
    }

    /// A number that is unlikely to stand anywhere else. It is small enough to be exact in every program.
    fn number(&mut self) -> String {
        self.count += 1;
        (918_273_000_000 + u64::from(self.count)).to_string()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use std::cell::Cell;

    use serde_json::{Value, json};

    use super::{Fate, Role, account, helps, lost, missing_details, repeat_in_tool_descriptions};
    use crate::engine::{Answer, Chat, Refusal, RefusalReason};
    use crate::http::Failure;

    fn chat() -> Chat {
        Chat {
            messages: vec![
                json!({"role": "system", "content": "Answer briefly."}),
                json!({"role": "user", "content": "Say \"hello\" & stop."}),
                json!({"role": "assistant", "content": "", "tool_calls":
                    [{"function": {"name": "edit", "arguments": "{\"path\":\"notes\"}"}}]}),
            ],
            tools: vec![
                json!({"function": {"name": "edit", "description": "Changes a file.", "parameters": {
                "properties": {
                    "path": {"type": "string", "description": "The path to the file."},
                    "edits": {"type": "array", "items": {"properties": {
                        "from": {"type": "string", "description": "The path to the file."}}}},
                    "mode": {"type": "string", "enum": ["dry", "real"]}},
                "required": ["path"]}}}),
            ],
            ..Chat::default()
        }
    }

    fn fates(render: impl Fn(&Chat) -> String) -> Vec<(Role, String, Fate)> {
        let render = |chat: &Chat| Ok::<_, Failure>(Ok(render(chat)));
        let account = account(&chat(), &render).unwrap().unwrap();
        account.into_iter().map(|(part, fate)| (part.role, part.field, fate)).collect()
    }

    fn escaped(chat: &Chat) -> String {
        json!([chat.messages, chat.tools]).to_string().replace('&', "\\u0026")
    }

    fn lost_fields(fates: &[(Role, String, Fate)]) -> Vec<&str> {
        fates.iter().filter(|(.., fate)| *fate == Fate::Lost).map(|(_, field, _)| field.as_str()).collect()
    }

    #[test]
    fn escaped_text_has_arrived() {
        let fates = fates(escaped);
        assert_eq!(fates.len(), 12);
        assert!(fates.iter().all(|(.., fate)| *fate == Fate::Arrived), "{fates:?}");
    }

    /// The lost description has the same text as one that arrives, so searching for the text would miss the loss.
    #[test]
    fn finds_a_lost_text_that_also_stands_elsewhere() {
        let fates = fates(|chat| {
            let mut chat = chat.clone();
            let fields = chat.tools[0].pointer_mut("/function/parameters/properties").unwrap();
            for field in fields.as_object_mut().unwrap().values_mut() {
                let inner = field.pointer_mut("/items/properties").and_then(Value::as_object_mut);
                for field in inner.into_iter().flat_map(|fields| fields.values_mut()) {
                    field.as_object_mut().unwrap().remove("description");
                }
            }
            escaped(&chat)
        });
        assert_eq!(lost_fields(&fates), ["edits[].from"]);
    }

    /// Only a part that has no effect at all is lost.
    #[test]
    fn a_text_that_is_shown_in_another_form_is_not_lost() {
        let fates = fates(|chat| {
            let text = chat.messages[0]["content"].as_str().unwrap();
            format!("{}{}", text.chars().rev().collect::<String>(), escaped(&chat.clone()).len())
        });
        assert_eq!(fates[0], (Role::System, String::new(), Fate::Unclear));
    }

    #[test]
    fn a_prompt_with_a_clock_proves_nothing() {
        let time = Cell::new(0);
        let fates = fates(|_| {
            time.set(time.get() + 1);
            time.get().to_string()
        });
        assert!(fates.iter().all(|(.., fate)| *fate == Fate::Unclear));
    }

    fn with_tool(parameters: &Value) -> Chat {
        let tool = json!({"function": {"name": "t", "description": "A tool.", "parameters": parameters}});
        Chat { tools: vec![tool], ..Chat::default() }
    }

    /// Shows only the names and descriptions of the outer fields.
    fn outer_fields(chat: &Chat) -> Result<Answer<String>, Failure> {
        let tool = &chat.tools[0]["function"];
        let mut prompt = tool["description"].as_str().unwrap_or_default().to_owned();
        for (name, field) in tool["parameters"]["properties"].as_object().unwrap() {
            prompt = format!("{prompt}\n{name}: {}", field["description"].as_str().unwrap_or_default());
        }
        Ok(Ok(prompt))
    }

    fn missing_fields(chat: &Chat) -> Vec<String> {
        let account = account(chat, &outer_fields).unwrap().unwrap();
        missing_details(chat, &account).into_iter().map(|index| account[index].0.field.clone()).collect()
    }

    #[test]
    fn every_kind_of_value_is_judged() {
        let chat = with_tool(&json!({"properties": {
            "level": {"type": "integer", "enum": [1, 2]},
            "unit": {"type": "string", "enum": ["C", "F"]},
            "mode": {"type": "string", "enum": ["\u{447}\u{442}\u{435}\u{43d}\u{438}\u{435}"]},
            "kind": {"const": "file"},
            "place": {"$ref": "#/$defs/Place"},
            "tags": {"type": "object", "additionalProperties": {"type": "string", "description": "Any text."}}
        }, "$defs": {"Place": {"properties": {"city": {"type": "string"}}}}}));
        let expected = ["level", "level", "unit", "unit", "mode", "kind", "tags.*", "Place.city"];
        assert_eq!(missing_fields(&chat), expected);
        let account = account(&chat, &|chat| Ok(Ok(escaped(chat)))).unwrap().unwrap();
        assert!(account.iter().all(|(_, fate)| *fate == Fate::Arrived), "{account:?}");
    }

    #[test]
    fn values_that_the_description_names_are_not_missing() {
        let field = |description: &str| {
            with_tool(&json!({"properties": {
                "mode": {"type": "string", "description": description, "enum": ["fast", "safe"]}}}))
        };
        assert_eq!(missing_fields(&field("Either fast or safe.")), Vec::<String>::new());
        assert_eq!(missing_fields(&field("Use the fastest, or safe.")), ["mode"]);
    }

    /// Following the advice has to be the end of it.
    #[test]
    fn nothing_is_missing_after_the_advice() {
        let mut chat = with_tool(&json!({"properties": {
            "edits": {"items": {"properties": {"from": {"description": "Old text.", "enum": ["a", 5]}}}}}}));
        for has_description in [true, false] {
            if !has_description {
                chat.tools[0]["function"].as_object_mut().unwrap().remove("description");
            }
            let account = account(&chat, &outer_fields).unwrap().unwrap();
            let missing = missing_details(&chat, &account);
            assert_eq!(missing.len(), 4);
            let repeat = |chat: &Chat| repeat_in_tool_descriptions(chat, &missing);
            assert!(helps(&chat, &account, &missing, repeat, &outer_fields).unwrap());
            assert_eq!(missing_fields(&repeat(&chat)), Vec::<String>::new());
        }
    }

    #[test]
    fn a_text_that_is_cut_off_is_not_complete() {
        let account = account(&chat(), &|chat| {
            let text = chat.messages[1]["content"].as_str().unwrap();
            Ok(Ok(text.chars().take(9).collect()))
        });
        let account = account.unwrap().unwrap();
        assert_eq!((account[1].0.role, account[1].1), (Role::User, Fate::Cut));
    }

    fn refusal() -> Refusal {
        Refusal { status: 400, message: String::new(), reason: RefusalReason::Other }
    }

    #[test]
    fn references_follow_a_renamed_field() {
        let chat = with_tool(&json!({"properties": {
            "from": {"type": "object", "properties": {"path": {"type": "string"}}},
            "from_two": {"$ref": "#/properties/from"},
            "to": {"$ref": "#/properties/from/properties/path"}}}));
        // Refuses references to nothing, as llama-server does.
        let render = |chat: &Chat| {
            let schema = &chat.tools[0]["function"]["parameters"];
            for field in schema["properties"].as_object().unwrap().values() {
                let target = field.get("$ref").and_then(Value::as_str).unwrap_or("#");
                if schema.pointer(&target[1..]).is_none() {
                    return Ok(Err(refusal()));
                }
            }
            Ok(Ok(escaped(chat)))
        };
        let account = account(&chat, &render).unwrap().unwrap();
        assert!(account.iter().all(|(_, fate)| *fate == Fate::Arrived), "{account:?}");
    }

    #[test]
    fn descriptions_are_judged_even_if_no_name_can_be_changed() {
        let renders = Cell::new(0);
        let render = |chat: &Chat| {
            renders.set(renders.get() + 1);
            let is_known = chat.tools[0].pointer("/function/parameters/properties/path").is_some();
            Ok(if is_known { Ok(escaped(chat)) } else { Err(refusal()) })
        };
        let account = account(&chat(), &render).unwrap().unwrap();
        for (part, fate) in account {
            let is_plain = !matches!(part.role, Role::FieldName(_) | Role::AllowedValue);
            assert_eq!(fate, if is_plain { Fate::Arrived } else { Fate::Unclear }, "{part:?}");
        }
        assert_eq!(renders.get(), 3);
    }

    #[test]
    fn repeats_lost_fields_in_the_description_of_the_tool() {
        let render = |chat: &Chat| Ok::<Answer<String>, Failure>(Ok(json!(chat.messages).to_string()));
        let account = account(&chat(), &render).unwrap().unwrap();
        let inner = lost(&account, |part| part.role != Role::ToolDescription);
        let changed = repeat_in_tool_descriptions(&chat(), &inner);
        let description: &Value = &changed.tools[0]["function"]["description"];
        assert_eq!(
            description,
            "Changes a file.\npath: The path to the file.\nedits:\nedits[].from: The path to the file.\n\
             mode: Allowed values: dry, real."
        );
    }

    #[test]
    fn a_remedy_helps_only_if_everything_comes_back() {
        let only_descriptions = |chat: &Chat| {
            Ok::<Answer<String>, Failure>(Ok(chat.tools[0]["function"]["description"].to_string()))
        };
        let account = account(&chat(), &only_descriptions).unwrap().unwrap();
        let fields = lost(&account, |part| matches!(part.role, Role::FieldName(_) | Role::AllowedValue));
        assert_eq!(fields.len(), 6);
        let repeat = |chat: &Chat| repeat_in_tool_descriptions(chat, &fields);
        assert!(helps(&chat(), &account, &fields, repeat, &only_descriptions).unwrap());
        assert!(!helps(&chat(), &account, &fields, Clone::clone, &only_descriptions).unwrap());
        let repeat_first = |chat: &Chat| repeat_in_tool_descriptions(chat, &fields[..1]);
        assert!(!helps(&chat(), &account, &fields, repeat_first, &only_descriptions).unwrap());
        let loses_message = |chat: &Chat| {
            let is_changed = chat.tools[0].to_string().contains("Allowed values");
            only_descriptions(chat).map(|answer| {
                answer.map(|text| if is_changed { text } else { format!("{text}{}", chat.messages[0]) })
            })
        };
        let before = super::account(&chat(), &loses_message).unwrap().unwrap();
        assert!(!helps(&chat(), &before, &fields, repeat, &loses_message).unwrap());
    }
}

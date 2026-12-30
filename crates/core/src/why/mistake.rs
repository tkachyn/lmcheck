//! What went wrong in an answer, so that other answers can be compared with it.

use serde_json::Value;

use super::orders::Order;
use super::rounds::repeated_question;
use crate::checks::{calls_in, contains_call, names_in_calls};
use crate::engine::Chat;
use crate::options::tool_name;
use crate::session::{Call, ModelAnswer, role, text_of};
use crate::text::{clean, mentions, mentions_in_json, mentions_inside, without_thoughts};
use crate::tools::schema;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Mistake {
    /// Words that the person did not want to see in the answer.
    Contains(String),
    /// The same inside a longer word, such as "assistant" in "plumberassistant", which a model writes that does not stop.
    ContainsInside(String),
    /// Words that the person wanted to see in the answer, such as the name of a tool.
    Lacks(String),
    Refused,
    Empty,
    /// The answer reached the allowed length.
    CutOff,
    /// Somebody or something closed the connection while the model was still writing.
    Unfinished,
    /// The answer has marks in it with which chat templates divide a conversation.
    Marks,
    /// The model wrote a call, although the app sent no tools.
    CallWithoutTools,
    /// The call of this tool arrived as ordinary text.
    CallAsText(String),
    UnknownTool(String),
    /// The arguments of a call do not fit the definition of the tool.
    BadArguments {
        tool: String,
        problem: Problem,
    },
    /// The app demands another form of the answer in the settings of its request.
    Ignores(Order),
    /// The same call as the one before it, whose result is in the conversation.
    Repeated(Call),
    /// The app offered tools and got ordinary text.
    NoTool,
    /// Nothing is known to be wrong with this call. The question is what led to it.
    Calls(Call),
    /// The app offered no tools, so there is nothing to compare except for the text.
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Problem {
    NotJson,
    Missing(String),
    WrongType(String),
    NotAllowed(String),
    /// The text of this field has the names of others in it, and these are missing.
    Swallowed(String, Vec<String>),
}

impl Mistake {
    /// Finds what is visibly wrong, or else describes what the model did.
    pub fn in_answer(answer: &ModelAnswer, chat: &Chat) -> Self {
        let mistake = Self::whatever_was_ordered(answer, chat);
        // An answer that is empty or cut off has another reason, and a call that arrives as text was made.
        match Order::broken(answer, chat) {
            Some(order) if !mistake.is_certain() => Self::Ignores(order),
            _ => mistake,
        }
    }

    /// The same without a look at the form that the app demands. A server that does not see to it gives good answers in
    /// another form, too.
    fn whatever_was_ordered(answer: &ModelAnswer, chat: &Chat) -> Self {
        if answer.refusal.is_some() {
            return Self::Refused;
        }
        if answer.calls.is_empty() && written_mark(answer, chat).is_some() {
            return Self::Marks;
        }
        // Without a tool, the model talks until it is stopped, and then the length is not the problem.
        let text = said(answer);
        let talks = !chat.tools.is_empty() && !text.trim().is_empty();
        if answer.is_cut_off && !talks {
            return Self::CutOff;
        }
        if answer.is_unfinished {
            return Self::Unfinished;
        }
        if let Some(wrong) = answer.calls.iter().find_map(|call| wrong_call(call, chat)) {
            return wrong;
        }
        if let Some(call) = answer.calls.first() {
            return Self::Calls(call.clone());
        }
        match written_call(answer, chat) {
            Some(tool) => Self::CallAsText(tool),
            None if text.trim().is_empty() => Self::Empty,
            None if chat.tools.is_empty() && writes_unasked_call(text, chat) => Self::CallWithoutTools,
            None if chat.tools.is_empty() => Self::Text,
            None => Self::NoTool,
        }
    }

    /// Whether the answer is wrong whatever the app wanted.
    pub fn is_certain(&self) -> bool {
        !matches!(self, Self::NoTool | Self::Calls(_) | Self::Text | Self::Unfinished)
    }

    /// Whether this is an answer that the app could want instead. One that only makes another mistake is not.
    pub fn is_corrected_by(&self, answer: &ModelAnswer, chat: &Chat) -> bool {
        let other = Self::whatever_was_ordered(answer, chat);
        let is_unfinished = answer.is_cut_off && !matches!(other, Self::Calls(_));
        match self {
            Self::Lacks(words) if is_tool(chat, words) => {
                matches!(other, Self::Calls(_)) && answer.calls.iter().any(|call| call.name == *words)
            }
            Self::Lacks(words) => contains(answer, words) && (!other.is_certain() || other == Self::CutOff),
            _ if is_unfinished => false,
            // The conversation may have been changed so that the earlier call looks different now.
            Self::Repeated(call) if answer.calls.iter().any(|other| is_same_call(other, call)) => false,
            Self::Contains(words) => !contains(answer, words) && !other.is_certain(),
            Self::ContainsInside(words) => !mentions_inside(said(answer), words) && !other.is_certain(),
            Self::Ignores(order) => !order.is_broken_by(answer) && !other.is_certain(),
            Self::NoTool | Self::UnknownTool(_) => matches!(other, Self::Calls(_)),
            // Without a field of their own, the others can still be inside the text, in other words than before.
            Self::BadArguments { tool, problem: Problem::Swallowed(_, others) } => {
                let has_others = |call: &Call| {
                    let arguments = serde_json::from_str::<Value>(&call.arguments).unwrap_or_default();
                    others.iter().any(|field| arguments.get(field).is_some())
                };
                matches!(other, Self::Calls(_))
                    && answer.calls.iter().any(|call| call.name == *tool && has_others(call))
            }
            // Another tool that is easier to call does not show that the model can call this one now.
            Self::CallAsText(tool) | Self::BadArguments { tool, .. } => {
                matches!(other, Self::Calls(_)) && answer.calls.iter().any(|call| call.name == *tool)
            }
            _ => !other.is_certain(),
        }
    }

    /// Whether a new answer still has the form of the recorded one. Words that are only gone because the model does
    /// something else now, such as after its task was left out, prove nothing.
    pub fn keeps_form(&self, answer: &ModelAnswer, recorded: &ModelAnswer) -> bool {
        let (Self::Contains(words) | Self::ContainsInside(words)) = self else { return true };
        if recorded.calls.iter().any(|call| call.name == *words) {
            return true;
        }
        if !recorded.calls.is_empty() {
            return answer.calls.iter().any(|call| recorded.calls.iter().any(|old| old.name == call.name));
        }
        let (old, new) = (recorded.text.trim().chars().count(), answer.text.trim().chars().count());
        // An answer that had to be cut off went on for longer than it should.
        let is_long_enough = old <= new * 5 + 20 || recorded.is_cut_off && new > 0;
        answer.calls.is_empty() && new <= old * 4 + 60 && is_long_enough
    }

    /// Like [`is_corrected_by`](Self::is_corrected_by), if the model only got what the app had sent all along. Then an answer without a call can be the right one,
    /// such as to a greeting. After leaving something out, that would prove nothing: without its tools, a model calls none.
    pub fn is_corrected_by_delivery(
        &self,
        answer: &ModelAnswer,
        chat: &Chat,
        recorded: Option<&ModelAnswer>,
    ) -> bool {
        let is_wrong_call = match self {
            Self::CallAsText(_) | Self::UnknownTool(_) | Self::BadArguments { .. } => true,
            // To speak about what a tool has done is something else than to call it once more.
            Self::Contains(words) if is_tool(chat, words) => {
                recorded.is_some_and(|recorded| recorded.calls.iter().any(|call| call.name == *words))
            }
            _ => false,
        };
        let speaks = || !answer.is_cut_off && Self::whatever_was_ordered(answer, chat) == Self::NoTool;
        self.is_corrected_by(answer, chat) || (is_wrong_call && speaks())
    }

    /// The mistake of an answer with words that should not be there.
    pub fn unwanted(words: &str, answer: Option<&ModelAnswer>, chat: &Chat) -> Self {
        // Who complains about the mark of a call misses the call. The mark itself is right where the model writes it.
        let mark = words.trim().trim_start_matches(['<', '/', '|', '[']);
        let is_mark = |text: &str| {
            let marks = ["<", "</", "<|", "[", "[/"].map(|start| format!("{start}{mark}"));
            !mark.is_empty() && marks.iter().any(|mark| text.contains(mark))
        };
        if let Some(answer) = answer.filter(|answer| answer.calls.is_empty() && is_mark(said(answer)))
            && let Some(tool) = written_call(answer, chat)
        {
            return Self::CallAsText(tool);
        }
        let is_only_inside =
            |answer: &ModelAnswer| !contains(answer, words) && mentions_inside(said(answer), words);
        let words = words.to_owned();
        if answer.is_some_and(is_only_inside) { Self::ContainsInside(words) } else { Self::Contains(words) }
    }

    /// Whether an answer has this mistake, which the person may have remembered from another one.
    pub fn is_in(&self, answer: &ModelAnswer, chat: &Chat) -> bool {
        match self {
            Self::Contains(words) => contains(answer, words),
            Self::ContainsInside(words) => mentions_inside(said(answer), words),
            _ => !self.is_corrected_by(answer, chat),
        }
    }

    /// The words that the person did not want to see.
    pub fn unwanted_words(&self) -> Option<&str> {
        match self {
            Self::Contains(words) | Self::ContainsInside(words) => Some(words),
            _ => None,
        }
    }

    pub fn expected_words(&self) -> Option<&str> {
        if let Self::Lacks(words) = self { Some(words) } else { None }
    }

    /// Completes the sentence "The model ...".
    pub fn describe(&self) -> String {
        let name = |name: &str| clean(name, 60);
        match self {
            Self::Contains(words) | Self::ContainsInside(words) => format!("wrote \"{}\"", name(words)),
            Self::Lacks(words) => format!("did not write \"{}\"", name(words)),
            Self::Refused => "did not get the request, because the server refused it".to_owned(),
            Self::Empty => "gave an empty answer".to_owned(),
            Self::CutOff => "reached the allowed length before its answer was complete".to_owned(),
            Self::Unfinished => "was stopped before its answer was complete".to_owned(),
            Self::Marks => {
                "wrote marks into its answer that divide the messages of a conversation".to_owned()
            }
            Self::CallWithoutTools => {
                "wrote a call of a tool as ordinary text, and your app had sent no tools".to_owned()
            }
            Self::CallAsText(tool) => format!("called {}, but the call arrived as ordinary text", name(tool)),
            Self::UnknownTool(tool) => format!("called {}, which is not one of the tools", name(tool)),
            Self::BadArguments { tool, problem } => {
                let tool = name(tool);
                match problem {
                    Problem::NotJson => format!("called {tool} with arguments that are not valid JSON"),
                    Problem::Missing(field) => format!("called {tool} without the required {}", name(field)),
                    Problem::WrongType(field) => {
                        format!("called {tool} with a value of the wrong type in {}", name(field))
                    }
                    Problem::NotAllowed(field) => {
                        format!("called {tool} with a value that {} does not allow", name(field))
                    }
                    Problem::Swallowed(field, _) => {
                        format!("called {tool} with other fields inside the text of {}", name(field))
                    }
                }
            }
            Self::Ignores(order) => order.describe(),
            Self::Repeated(call) => {
                format!("called {} again, although it already had the result", name(&call.name))
            }
            Self::NoTool => "answered without using a tool".to_owned(),
            Self::Calls(call) => format!("called {}", name(&call.name)),
            Self::Text => "answered with text".to_owned(),
        }
    }

    /// The same for a known answer, in which the words can be the name of a tool.
    pub fn describe_in(&self, answer: &ModelAnswer, chat: &Chat) -> String {
        match self {
            Self::Contains(words) if answer.calls.iter().any(|call| call.name == *words) => {
                format!("called {}", clean(words, 60))
            }
            Self::Lacks(words) if is_tool(chat, words) => {
                format!("did not call {}", clean(words, 60))
            }
            // Servers throw away a call that they cannot read, and apps then stop without a word.
            Self::Empty => match answer.pace.map(|pace| pace.written_tokens) {
                Some(count) if count > 1 => {
                    format!("wrote {count} tokens, but your app received an empty answer")
                }
                _ => self.describe(),
            },
            _ => self.describe(),
        }
    }

    /// The same without the words that the person asked about, which can come from the conversation. Names of tools stay.
    pub fn describe_without_words(&self, answer: &ModelAnswer, chat: &Chat) -> String {
        match self {
            Self::Contains(words) | Self::ContainsInside(words) if !is_tool(chat, words) => {
                "wrote words that should not be there".to_owned()
            }
            Self::Lacks(words) if !is_tool(chat, words) => {
                "did not write the words that were expected".to_owned()
            }
            _ => self.describe_in(answer, chat),
        }
    }

    /// Permanent name for programs that read the result.
    pub fn id(&self) -> &'static str {
        match self {
            Self::Contains(_) | Self::ContainsInside(_) => "contains-words",
            Self::Lacks(_) => "lacks-words",
            Self::Refused => "refused",
            Self::Empty => "empty-answer",
            Self::CutOff => "cut-off",
            Self::Unfinished => "unfinished",
            Self::Marks => "template-marks",
            Self::CallWithoutTools => "call-without-tools",
            Self::CallAsText(_) => "call-as-text",
            Self::UnknownTool(_) => "unknown-tool",
            Self::BadArguments { .. } => "bad-arguments",
            Self::Ignores(order) => order.id(),
            Self::Repeated(_) => "repeated-call",
            Self::NoTool => "no-tool-used",
            Self::Calls(_) => "tool-call",
            Self::Text => "text",
        }
    }
}

/// What the calls of models begin with.
pub(super) const CALL_MARKS: [&str; 7] =
    ["<tool_call", "<|tool_call", "[TOOL_CALLS]", "<function", "<invoke", "<|python_tag|>", "<|channel|>"];

/// Whether a text has a call in the form that models learn, and nothing in the conversation asks for that form. Apps can
/// describe their tools in words and read the calls themselves.
fn writes_unasked_call(text: &str, chat: &Chat) -> bool {
    /// Other programs and pages have this in their text, too.
    const COMMON: [&str; 3] = ["<function", "<invoke", "<|channel|>"];
    let text = text.split('`').step_by(2).collect::<String>();
    // An example in an explanation is set off from the text around it.
    let begins = |mark: &str| text.lines().any(|line| line.starts_with(mark));
    let mark = CALL_MARKS.into_iter().filter(|mark| !COMMON.contains(mark)).find(|mark| begins(mark));
    let mark = mark.filter(|_| !calls_in(&text).is_empty() || !names_in_calls(&text).is_empty());
    mark.is_some_and(|mark| {
        let mut others =
            chat.messages.iter().filter(|message| role(message) != "assistant").filter_map(text_of);
        !others.any(|text| text.contains(mark))
    })
}

pub(crate) fn contains(answer: &ModelAnswer, words: &str) -> bool {
    let has_words = |call: &Call| mentions(&call.name, words) || mentions_in_json(&call.arguments, words);
    answer.calls.iter().any(has_words) || mentions(said(answer), words)
}

/// The text of an answer without the thoughts, which some servers leave in it.
pub(super) fn said(answer: &ModelAnswer) -> &str {
    without_thoughts("", &answer.text)
}

/// Marks around messages. Those for thoughts and calls are left out, because a server can leave them in a good answer.
const MARKS: [&str; 16] = [
    "<|im_start|>",
    "<|im_end|>",
    "<|start_header_id|>",
    "<|end_header_id|>",
    "<|eot_id|>",
    "<start_of_turn>",
    "<end_of_turn>",
    "<|start_of_role|>",
    "<|end_of_role|>",
    "<|end_of_text|>",
    "<|endoftext|>",
    "<|user|>",
    "<|assistant|>",
    "[|user|]",
    "[|assistant|]",
    "[/INST]",
];

/// The first mark of a chat template in a text.
pub(crate) fn mark_in(text: &str) -> Option<&'static str> {
    let found = MARKS.into_iter().filter_map(|mark| Some((text.find(mark)?, mark)));
    found.min().map(|(_, mark)| mark)
}

/// The same for an answer. Nothing if the conversation is about such marks, or if they are an example between backticks.
/// Earlier answers can have the same mistake.
pub(crate) fn written_mark(answer: &ModelAnswer, chat: &Chat) -> Option<&'static str> {
    let mark = mark_in(&answer.text.split('`').step_by(2).collect::<String>())?;
    let mut others = chat.messages.iter().filter(|message| role(message) != "assistant").filter_map(text_of);
    (!others.any(|text| text.contains(mark))).then_some(mark)
}

/// The tool that the model calls in the text of its answer.
fn written_call(answer: &ModelAnswer, chat: &Chat) -> Option<String> {
    let mut tools = chat.tools.iter().filter_map(tool_name);
    tools.find(|name| contains_call(said(answer), name)).map(str::to_owned)
}

pub(crate) fn is_tool(chat: &Chat, name: &str) -> bool {
    chat.tools.iter().any(|tool| tool_name(tool) == Some(name))
}

pub(super) fn is_same_call(one: &Call, other: &Call) -> bool {
    let arguments = |call: &Call| serde_json::from_str::<Value>(&call.arguments).ok();
    one.name == other.name && arguments(one) == arguments(other)
}

fn wrong_call(call: &Call, chat: &Chat) -> Option<Mistake> {
    // Without tools in the request, the server has invented the call, and nothing can be compared.
    let Some(tool) = chat.tools.iter().find(|tool| tool_name(tool) == Some(&call.name)) else {
        return (!chat.tools.is_empty()).then(|| Mistake::UnknownTool(call.name.clone()));
    };
    let bad = |problem| Some(Mistake::BadArguments { tool: call.name.clone(), problem });
    let arguments = if call.arguments.trim().is_empty() { "{}" } else { &call.arguments };
    let Ok(arguments @ Value::Object(_)) = serde_json::from_str(arguments) else {
        return bad(Problem::NotJson);
    };
    if let Some(problem) = schema(tool).and_then(|schema| problem(schema, &arguments, "")) {
        return bad(problem);
    }
    // Only the last step counts: after another call, or if the user asks again, the result can be different.
    /// A person can ask for the same thing twice, but an app does it after every step.
    const EVERY_TIME: usize = 3;
    let mut chat = chat.clone();
    while let Some((again, _)) = repeated_question(&chat).filter(|(_, times)| *times >= EVERY_TIME) {
        chat.messages.remove(again);
    }
    let chat = &chat;
    let steps = chat.messages.iter().rev().take_while(|message| role(message) != "user");
    let steps = steps.filter_map(|message| message.get("tool_calls")?.as_array());
    let was_made =
        |calls: &Vec<Value>| calls.iter().filter_map(known_call).any(|earlier| is_same_call(&earlier, call));
    let times = steps.take_while(|calls| was_made(calls)).count();
    let is_second_try = times == 1 && has_failed(chat);
    let is_repeated = times > 0 && !is_second_try && !can_change(&call.name, chat);
    if is_repeated {
        return Some(Mistake::Repeated(call.clone()));
    }
    let (field, others) = swallowed(schema(tool)?, &arguments, chat)?;
    bad(Problem::Swallowed(field, others))
}

/// The last results in small letters, except for long ones: these are files or pages, in which a single word means nothing.
fn short_results(chat: &Chat) -> impl Iterator<Item = String> {
    const LONGEST: usize = 400;
    let results = chat.messages.iter().rev().take_while(|message| role(message) == "tool");
    results.filter_map(text_of).filter(|text| text.len() <= LONGEST).map(|text| text.to_lowercase())
}

/// Whether the last call failed for a reason that can be gone the next time.
fn has_failed(chat: &Chat) -> bool {
    const REASONS: [&str; 8] = [
        "timeout",
        "timed out",
        "econn",
        "connection",
        "network",
        "unavailable",
        "rate limit",
        "too many requests",
    ];
    short_results(chat).any(|text| REASONS.iter().any(|reason| text.contains(reason)))
}

/// Whether asking a second time is what the last results call for, such as when something is still running.
fn can_change(tool: &str, chat: &Chat) -> bool {
    const TOOLS: [&str; 5] = ["status", "wait", "poll", "progress", "sleep"];
    const STATES: [&str; 14] = [
        "running",
        "pending",
        "in progress",
        "in_progress",
        "queued",
        "waiting",
        "processing",
        "not ready",
        "not finished",
        "not done",
        "starting",
        "loading",
        "try again",
        "retry",
    ];
    let has_one = |text: &str, words: &[&str]| words.iter().any(|word| text.contains(word));
    has_one(&tool.to_lowercase(), &TOOLS) || short_results(chat).any(|text| has_one(&text, &STATES))
}

pub(crate) fn known_call(call: &Value) -> Option<Call> {
    let field = |key: &str| Some(call.pointer(&format!("/function/{key}"))?.as_str()?.to_owned());
    Some(Call { name: field("name")?, arguments: field("arguments")? })
}

/// The first value that does not fit the schema. Looks only at rules that leave no doubt.
pub(super) fn problem(schema: &Value, value: &Value, field: &str) -> Option<Problem> {
    let name = || if field.is_empty() { "arguments".to_owned() } else { field.to_owned() };
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.contains(value)
    {
        return Some(Problem::NotAllowed(name()));
    }
    let types: Vec<&str> = match schema.get("type") {
        Some(Value::String(kind)) => vec![kind],
        Some(Value::Array(kinds)) => kinds.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let fits = |kind: &&str| match *kind {
        "string" => value.is_string(),
        "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => true,
    };
    if !types.is_empty() && !types.iter().any(fits) {
        return Some(Problem::WrongType(name()));
    }
    let inside = |key: &str| if field.is_empty() { key.to_owned() } else { format!("{field}.{key}") };
    if let Value::Object(fields) = value {
        let required = schema.get("required").and_then(Value::as_array).into_iter().flatten();
        if let Some(missing) = required.filter_map(Value::as_str).find(|key| !fields.contains_key(*key)) {
            return Some(Problem::Missing(inside(missing)));
        }
        let properties = schema.get("properties")?;
        return fields.iter().find_map(|(key, value)| problem(properties.get(key)?, value, &inside(key)));
    }
    let items = schema.get("items")?;
    value.as_array()?.iter().find_map(|item| problem(items, item, &format!("{}[]", name())))
}

/// Whether a value keeps every rule of a schema. Nothing if the schema has rules that are not known here.
pub(super) fn fits_exactly(schema: &Value, value: &Value) -> Option<bool> {
    const WORDS: [&str; 6] = ["title", "description", "$schema", "default", "examples", "name"];
    let rules = schema.as_object()?;
    if problem(schema, value, "").is_some() {
        return Some(false);
    }
    let number = |rule: &Value| rule.as_f64();
    let length = |count: usize| u32::try_from(count).ok().map(f64::from);
    for (name, rule) in rules {
        let is_kept = match name.as_str() {
            "type" | "enum" | "required" => true,
            "const" => rule == value,
            "properties" => {
                let Some(fields) = value.as_object() else { continue };
                for (field, value) in fields {
                    if let Some(schema) = rule.get(field)
                        && !fits_exactly(schema, value)?
                    {
                        return Some(false);
                    }
                }
                true
            }
            "additionalProperties" => match (rule, value.as_object()) {
                (Value::Bool(false), Some(fields)) => fields
                    .keys()
                    .all(|field| rules.get("properties").is_some_and(|all| all.get(field).is_some())),
                (Value::Bool(_), _) | (_, None) => true,
                _ => return None,
            },
            "items" => {
                for item in value.as_array().into_iter().flatten() {
                    if !fits_exactly(rule, item)? {
                        return Some(false);
                    }
                }
                true
            }
            "minItems" => value.as_array().is_none_or(|items| length(items.len()) >= number(rule)),
            "maxItems" => value.as_array().is_none_or(|items| length(items.len()) <= number(rule)),
            "minLength" => value.as_str().is_none_or(|text| length(text.chars().count()) >= number(rule)),
            "maxLength" => value.as_str().is_none_or(|text| length(text.chars().count()) <= number(rule)),
            "minimum" => value.as_f64().is_none_or(|value| Some(value) >= number(rule)),
            "maximum" => value.as_f64().is_none_or(|value| Some(value) <= number(rule)),
            name if WORDS.contains(&name) => true,
            _ => return None,
        };
        if !is_kept {
            return Some(false);
        }
    }
    Some(true)
}

/// The field whose text goes on with other fields of the same tool, such as "Lamp, location: hall, priority: high", and the
/// names of these.
fn swallowed(schema: &Value, arguments: &Value, chat: &Chat) -> Option<(String, Vec<String>)> {
    let (known, given) = (schema.get("properties")?.as_object()?, arguments.as_object()?);
    let said: Vec<_> = chat.messages.iter().filter_map(text_of).collect();
    // A search or an address can have such names in it as well, but not in a list with commas.
    let is_field = |text: &str, name: &str, at: usize| {
        let before = text.get(..at).unwrap_or_default().trim_end_matches([' ', '"', '\'']);
        let after = text.get(at + name.len()..).unwrap_or_default().trim_start_matches(['"', '\'']);
        let is_set = after.strip_prefix([':', '=']).is_some_and(|rest| rest.starts_with([' ', '"', '\'']));
        // What somebody wrote like this may stay like this.
        let piece: String =
            text.get(at..).unwrap_or_default().chars().take(name.chars().count() + 8).collect();
        before.ends_with([',', ';']) && is_set && !said.iter().any(|text| text.contains(&piece))
    };
    // A text of several lines can be a file or a form that somebody sent.
    let texts = given.iter().filter_map(|(field, value)| Some((field, value.as_str()?)));
    let mut texts = texts.filter(|(_, text)| {
        !text.contains('\n') && !serde_json::from_str::<Value>(text).is_ok_and(|value| !value.is_string())
    });
    texts.find_map(|(field, text)| {
        let missing = known.keys().filter(|name| !given.contains_key(*name));
        let others = missing.filter(|name| text.match_indices(*name).any(|(at, _)| is_field(text, name, at)));
        let others: Vec<_> = others.cloned().collect();
        (others.len() >= 2).then(|| (field.clone(), others))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Mistake, Problem, fits_exactly};
    use crate::engine::Chat;
    use crate::session::{Call, ModelAnswer};

    fn chat() -> Chat {
        let tool = json!({"type": "function", "function": {"name": "edit", "parameters": {
            "type": "object", "required": ["path"], "properties": {
                "path": {"type": "string"}, "mode": {"enum": ["a", "b"]},
                "edits": {"type": "array", "items": {"type": "object", "required": ["old"]}}}}}});
        let earlier = json!({"role": "assistant", "tool_calls": [
            {"function": {"name": "edit", "arguments": "{\"path\": \"old\"}"}}]});
        Chat { messages: vec![earlier], tools: vec![tool], ..Chat::default() }
    }

    fn call(name: &str, arguments: &str) -> ModelAnswer {
        let call = Call { name: name.to_owned(), arguments: arguments.to_owned() };
        ModelAnswer { calls: vec![call], ..ModelAnswer::default() }
    }

    fn problem_of(arguments: &str) -> Option<Problem> {
        match Mistake::in_answer(&call("edit", arguments), &chat()) {
            Mistake::BadArguments { problem, .. } => Some(problem),
            _ => None,
        }
    }

    #[test]
    fn compares_arguments_with_the_definition() {
        assert_eq!(problem_of("{\"path\": \"x\", \"mode\": \"b\", \"edits\": [{\"old\": 1}]}"), None);
        assert_eq!(problem_of("{\"path\""), Some(Problem::NotJson));
        assert_eq!(problem_of(""), Some(Problem::Missing("path".to_owned())));
        assert_eq!(problem_of("{\"path\": 1}"), Some(Problem::WrongType("path".to_owned())));
        assert_eq!(
            problem_of("{\"path\": \"x\", \"mode\": \"c\"}"),
            Some(Problem::NotAllowed("mode".to_owned()))
        );
        assert_eq!(
            problem_of("{\"path\": \"x\", \"edits\": [{}]}"),
            Some(Problem::Missing("edits[].old".to_owned()))
        );
    }

    #[test]
    fn sees_fields_inside_the_text_of_another_one() {
        let schema = json!({"properties": {"title": {}, "place": {}, "priority": {}}});
        let swallowed = |title: &str| {
            let chat = Chat {
                messages: vec![json!({"role": "user", "content": "a, place: b, priority: c"})],
                ..chat()
            };
            super::swallowed(&schema, &json!({"title": title}), &chat)
        };
        let others = vec!["place".to_owned(), "priority".to_owned()];
        assert_eq!(swallowed("Lamp, place: hall, priority: high"), Some(("title".to_owned(), others)));
        assert_eq!(swallowed("Lamp, place: hall"), None);
        assert_eq!(swallowed("The place has no priority"), None);
        assert_eq!(swallowed("Form\nplace: hall\npriority: high"), None);
        assert_eq!(swallowed("is:open place:hall priority:high"), None);
        assert_eq!(swallowed("https://a.b/c?place=1&priority=2"), None);
        assert_eq!(swallowed("{\"a\": 1, \"place\": \"b\", \"priority\": 1}"), None);
        assert_eq!(swallowed("Send a, place: b, priority: c"), None);
    }

    #[test]
    fn finds_what_is_visibly_wrong() {
        let mistake = |answer: &ModelAnswer| Mistake::in_answer(answer, &chat());
        assert!(matches!(mistake(&call("read", "{}")), Mistake::UnknownTool(_)));
        assert!(matches!(mistake(&call("edit", "{\"path\":\"old\"}")), Mistake::Repeated(_)));
        let text = |text: &str| ModelAnswer { text: text.to_owned(), ..ModelAnswer::default() };
        assert_eq!(mistake(&text(" ")), Mistake::Empty);
        assert_eq!(mistake(&text("Done.")), Mistake::NoTool);
        let written = text("{\"name\": \"edit\", \"arguments\": {}}");
        assert_eq!(mistake(&written), Mistake::CallAsText("edit".to_owned()));
        assert_eq!(mistake(&text("Done.<|im_end|>\n<|im_start|>user")), Mistake::Marks);
        assert_eq!(mistake(&text("A turn ends with `<|im_end|>`:\n```\nHi<|im_end|>\n```")), Mistake::NoTool);
        assert_eq!(mistake(&ModelAnswer { is_cut_off: true, ..text("Do") }), Mistake::NoTool);
        assert_eq!(mistake(&ModelAnswer { is_cut_off: true, ..text("") }), Mistake::CutOff);
    }

    #[test]
    fn a_call_is_repeated_only_if_nothing_happened_in_between() {
        let answer = call("edit", "{\"path\":\"old\"}");
        let mut chat = chat();
        chat.messages.push(json!({"role": "tool", "content": "done"}));
        assert!(matches!(Mistake::in_answer(&answer, &chat), Mistake::Repeated(_)));
        chat.messages.push(json!({"role": "user", "content": "Once more"}));
        assert!(matches!(Mistake::in_answer(&answer, &chat), Mistake::Calls(_)));
    }

    #[test]
    fn another_mistake_is_no_correction() {
        let good = call("edit", "{\"path\":\"new\"}");
        let bad = call("edit", "{}");
        let text = ModelAnswer { text: "It is pytest".to_owned(), ..ModelAnswer::default() };
        let corrects = |mistake: &Mistake, answer: &ModelAnswer| mistake.is_corrected_by(answer, &chat());
        assert!(corrects(&Mistake::NoTool, &good));
        assert!(!corrects(&Mistake::NoTool, &bad));
        assert!(!corrects(&Mistake::UnknownTool("x".to_owned()), &text));
        assert!(corrects(&Mistake::Empty, &text));
        assert!(!corrects(&Mistake::Empty, &bad));
        let pytest = Mistake::Contains("pytest".to_owned());
        assert!(corrects(&pytest, &good) && !corrects(&pytest, &bad) && !corrects(&pytest, &text));
        assert!(corrects(&Mistake::Lacks("pytest".to_owned()), &text));
    }

    #[test]
    fn who_complains_about_the_mark_of_a_call_misses_the_call() {
        let answer = ModelAnswer {
            text: "\n{\"name\": \"edit\", \"arguments\": {\"path\": \"a\"}}\n</tool_call>".to_owned(),
            ..ModelAnswer::default()
        };
        for words in ["tool_call", "</tool_call>", "<tool_call>"] {
            let mistake = Mistake::unwanted(words, Some(&answer), &chat());
            assert_eq!(mistake, Mistake::CallAsText("edit".to_owned()), "{words}");
        }
        for words in ["path", "edit", "a"] {
            assert_eq!(Mistake::unwanted(words, Some(&answer), &chat()), Mistake::Contains(words.to_owned()));
        }
        let speaks = ModelAnswer { text: "It writes <tool_call>.".to_owned(), ..ModelAnswer::default() };
        let mistake = Mistake::unwanted("<tool_call>", Some(&speaks), &chat());
        assert!(!matches!(mistake, Mistake::CallAsText(_)));
    }

    #[test]
    fn finds_unwanted_words_that_are_joined_to_another_one() {
        let said = |text: &str| ModelAnswer { text: text.to_owned(), ..ModelAnswer::default() };
        let joined = said("plumberassistant\n\n<form>");
        let mistake = Mistake::unwanted("assistant", Some(&joined), &chat());
        assert_eq!(mistake, Mistake::ContainsInside("assistant".to_owned()));
        assert!(mistake.is_in(&joined, &chat()) && !mistake.is_in(&said("plumber"), &chat()));
        assert!(mistake.is_corrected_by(&said("plumber"), &chat()));
        assert!(mistake.is_in(&said("plumber assistant"), &chat()));

        let apart = said("plumber\nassistant");
        let mistake = Mistake::unwanted("assistant", Some(&apart), &chat());
        assert_eq!(mistake, Mistake::Contains("assistant".to_owned()));
        // Short words and numbers are in many others by chance.
        for (text, words) in [("format", "rm"), ("in 2012", "12"), ("already", "read"), ("4912345", "12345")]
        {
            let mistake = Mistake::unwanted(words, Some(&said(text)), &chat());
            assert!(!mistake.is_in(&said(text), &chat()), "{words} in {text}");
        }
    }

    #[test]
    fn knows_whether_a_value_keeps_every_rule() {
        let extra = json!({"type": "object", "properties": {"item": {"type": "string", "maxLength": 12}},
            "required": ["item"], "additionalProperties": false});
        let schema = json!({"type": "object", "properties": {"extras": {"type": "array", "items": extra}}});
        let fits = |extras: Value| fits_exactly(&schema, &json!({"extras": extras}));
        assert_eq!(fits(json!([{"item": "life jackets"}])), Some(true));
        assert_eq!(fits(json!([{"item": "life jackets", "count": 4}])), Some(false));
        assert_eq!(fits(json!([{"item": "a very long fishing rod"}])), Some(false));
        assert_eq!(fits_exactly(&json!({"type": "string", "pattern": "^a"}), &json!("b")), None);
    }

    #[test]
    fn looks_for_words_in_texts_and_calls() {
        let answer = call("run", "{\"command\": \"PIP install x\"}");
        assert!(super::contains(&answer, "pip install") && super::contains(&answer, "Run"));
        assert!(!super::contains(&answer, "pytest"));
    }
}

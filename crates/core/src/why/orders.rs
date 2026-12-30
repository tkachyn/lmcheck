//! Settings with which an app demands a form of the answer, and servers that do not follow them.

use serde_json::{Map, Value, json};

use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_tool, problem, said};
use super::search::is_fewer;
use super::{CauseKind, parts};
use crate::engine::Chat;
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::{Fix, FixKind};
use crate::session::{ModelAnswer, role};
use crate::text::{clean, mentions};

/// Settings that switch the thinking off, in the words of the different servers.
const THINKING: [&str; 4] = ["think", "enable_thinking", "reasoning_effort", "chat_template_kwargs"];

/// How many answers are taken until one shows that the server does not follow an order.
const ATTEMPTS: u32 = 5;

/// What an app can demand of every answer, whatever the conversation says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Order {
    /// A call of a tool, or of this one.
    Call(Option<String>),
    NoCall,
    /// JSON, which has to fit this schema if there is one.
    Json(Option<Value>),
    NoThoughts,
}

impl Order {
    /// The orders in the settings of a request.
    pub(super) fn all(chat: &Chat) -> Vec<Self> {
        let call = chat.extra.get("tool_choice").filter(|_| !chat.tools.is_empty()).and_then(call_order);
        let json = json_order(&chat.extra);
        let is_quiet = THINKING.iter().any(|name| chat.extra.get(*name).is_some_and(is_thinking_off));
        call.into_iter().chain(json).chain(is_quiet.then_some(Self::NoThoughts)).collect()
    }

    /// The first order about the form of an answer that this one does not follow. Thoughts alone are no mistake.
    pub fn broken(answer: &ModelAnswer, chat: &Chat) -> Option<Self> {
        // After the result of a tool, an answer in words is what everyone hopes for.
        let is_last = chat.messages.last().is_some_and(|message| role(message) == "tool");
        let mut orders = Self::all(chat).into_iter();
        orders.find(|order| {
            !matches!(order, Self::NoThoughts)
                // Half of an answer may have been on the way to the right form.
                && !(matches!(order, Self::Json(_)) && answer.is_cut_off || answer.is_unfinished)
                && !(is_last && matches!(order, Self::Call(_)))
                && order.is_broken_by(answer)
        })
    }

    pub fn is_broken_by(&self, answer: &ModelAnswer) -> bool {
        let text = said(answer).trim();
        match self {
            Self::Call(None) => answer.calls.is_empty(),
            Self::Call(Some(name)) => !answer.calls.iter().any(|call| call.name == *name),
            Self::NoCall => !answer.calls.is_empty(),
            Self::Json(schema) => {
                answer.calls.is_empty()
                    && !text.is_empty()
                    && serde_json::from_str::<Value>(text).map_or(true, |value| {
                        schema.as_ref().is_some_and(|schema| problem(schema, &value, "").is_some())
                    })
            }
            Self::NoThoughts => {
                let written =
                    answer.text.split_once("<think>").map(|(_, rest)| rest.split("</think>").next());
                let written = written.flatten().unwrap_or_default();
                !answer.reasoning.trim().is_empty() || !written.trim().is_empty()
            }
        }
    }

    /// Completes the sentence "The model ...".
    pub fn describe(&self) -> String {
        match self {
            Self::Call(None) => "called no tool, although your app demands a call".to_owned(),
            Self::Call(Some(name)) => {
                format!("did not call {}, although your app demands it", clean(name, 60))
            }
            Self::NoCall => "called a tool, although your app forbids it".to_owned(),
            Self::Json(_) => "did not write the JSON that your app asked for".to_owned(),
            Self::NoThoughts => "thought first, although your app switches that off".to_owned(),
        }
    }

    pub fn id(&self) -> &'static str {
        match self {
            Self::Call(_) => "required-call-missing",
            Self::NoCall => "forbidden-call",
            Self::Json(_) => "not-the-json",
            Self::NoThoughts => "unwanted-thoughts",
        }
    }

    /// The name of the setting in the request.
    fn setting(&self, chat: &Chat) -> &'static str {
        let sent = |name: &&&str| chat.extra.contains_key(**name);
        match self {
            Self::Call(_) | Self::NoCall => "tool_choice",
            Self::Json(_) => ["response_format", "format"].iter().find(sent).unwrap_or(&"response_format"),
            Self::NoThoughts => {
                let is_off = |name: &&&str| chat.extra.get(**name).is_some_and(is_thinking_off);
                THINKING.iter().find(is_off).unwrap_or(&"think")
            }
        }
    }

    fn summary(&self, setting: &str) -> String {
        match self {
            Self::Call(None) => format!(
                "Your app demands a call of a tool with \"{setting}\", but the server lets the model answer without one."
            ),
            Self::Call(Some(name)) => format!(
                "Your app demands a call of {} with \"{setting}\", but the server lets the model do something else.",
                clean(name, 60)
            ),
            Self::NoCall => format!(
                "Your app forbids calls with \"{setting}\", but the server lets the model call tools all the same."
            ),
            Self::Json(_) => format!(
                "Your app asks for JSON with \"{setting}\", but the server does not hold the model to it."
            ),
            Self::NoThoughts => format!(
                "Your app switches the thinking off with \"{setting}\", but the model thinks all the same, and that takes \
                 the room for its answer."
            ),
        }
    }

    /// What to do as long as nothing better is known.
    fn advice(&self, setting: &str) -> Fix {
        let text = match self {
            Self::NoCall => {
                "Leave the tools out of requests in which the model must not call any.".to_owned()
            }
            _ => format!(
                "Update the server, or use one that follows \"{setting}\". Until then, let the app check the answer and ask \
                 again."
            ),
        };
        advice(FixKind::Request, &text, false)
    }

    /// The same order in the words of other servers, each with the name of the setting.
    pub(super) fn other_ways(&self, chat: &Chat) -> Vec<(&'static str, Chat)> {
        let sent = self.setting(chat);
        let with = |name: &'static str, value: Value| {
            let mut other = chat.clone();
            other.extra.shift_remove(sent);
            other.extra.insert(name.to_owned(), value);
            (name, other)
        };
        let ways = match self {
            Self::Call(_) | Self::NoCall => Vec::new(),
            Self::Json(schema) => {
                let form = schema.as_ref().map_or_else(
                    || json!({"type": "json_object"}),
                    |schema| json!({"type": "json_schema", "json_schema": {"name": "answer", "schema": schema}}),
                );
                let mut ways = vec![
                    with("response_format", form),
                    with("format", schema.clone().unwrap_or_else(|| json!("json"))),
                ];
                if let Some(schema) = schema {
                    ways.push(with("structured_outputs", json!({"json": schema})));
                    ways.push(with("guided_json", schema.clone()));
                }
                ways
            }
            Self::NoThoughts => {
                let mut more = chat.extra.get("chat_template_kwargs").and_then(Value::as_object).cloned();
                let more = more.get_or_insert_with(Map::new);
                for name in ["enable_thinking", "thinking"] {
                    more.insert(name.into(), json!(false));
                }
                vec![
                    with("chat_template_kwargs", json!(more)),
                    with("think", json!(false)),
                    with("reasoning_effort", json!("none")),
                ]
            }
        };
        // The name of a setting that is not in the request, or that asks for thoughts, is as good as any other.
        let is_free = *self == Self::NoThoughts && !chat.extra.get(sent).is_some_and(is_thinking_off);
        ways.into_iter().filter(|(name, _)| is_free || *name != sent).collect()
    }

    /// The order in words, for the end of the question.
    fn in_words(&self, chat: &Chat) -> Option<String> {
        Some(match self {
            Self::Call(None) => {
                let names: Vec<_> = chat.tools.iter().filter_map(tool_name).collect();
                format!("Answer only with a call of one of these tools: {}.", names.join(", "))
            }
            Self::Call(Some(name)) => format!("Answer only with a call of the tool {name}."),
            Self::Json(schema) => {
                let form = schema.as_ref().map(|schema| format!(" It has to fit this schema: {schema}"));
                format!(
                    "Answer only with JSON, without any other words and without a code block.{}",
                    form.unwrap_or_default()
                )
            }
            Self::NoCall | Self::NoThoughts => return None,
        })
    }
}

impl Investigation<'_> {
    /// Whether the app demands the right form of the answer, and the server does not see to it. Then it does not matter
    /// what in the conversation leads the model to another form.
    pub(super) fn is_order_ignored(&mut self) -> Result<bool, Failure> {
        let Some(order) = self.ignored_order() else { return Ok(false) };
        // The recorded answer may come from another version of the server. One new answer in another form is enough, because
        // a server that follows the order allows none.
        let mut is_seen = false;
        for seed in 1..=ATTEMPTS {
            let answer = self.lab.answer(&self.chat, seed)?;
            let is_half = matches!(order, Order::Json(_)) && answer.is_cut_off;
            is_seen = answer.refusal.is_none() && !is_half && order.is_broken_by(&answer);
            if is_seen || order == Order::NoThoughts {
                break;
            }
        }
        if !is_seen {
            return Ok(false);
        }
        let setting = order.setting(&self.chat);
        if order == Order::NoThoughts {
            let fix = self.other_order(&order, setting)?;
            let has_answer = self.lab.recorded.as_ref().is_some_and(|answer| !said(answer).trim().is_empty());
            if fix.is_none() && (self.lab.mistake == Mistake::Empty || has_answer) {
                // The server may have put a good answer in the place of the thoughts, or they took little room.
                return Ok(false);
            }
            let is_solved = fix.is_some();
            let fix = fix.unwrap_or_else(|| order.advice(setting));
            self.conclude(CauseKind::Ignored, order.summary(setting), fix);
            if !is_solved {
                // Nobody saw a good answer without the thoughts.
                self.is_only_likely();
            }
            return Ok(true);
        }
        // The cause is certain now, and stays if the time runs out during the search for another way.
        self.conclude(CauseKind::Ignored, order.summary(setting), order.advice(setting));
        if let Some(fix) = self.other_order(&order, setting)? {
            self.result.fix = Some(fix);
        }
        Ok(true)
    }

    /// The order that explains the mistake if the server does not follow it.
    fn ignored_order(&self) -> Option<Order> {
        let recorded = self.lab.recorded.as_ref()?;
        match &self.lab.mistake {
            Mistake::Ignores(order) => Some(order.clone()),
            Mistake::Lacks(words) if is_tool(&self.chat, words) => {
                let order = Order::broken(recorded, &self.chat)?;
                let is_about_it = match &order {
                    Order::Call(None) => true,
                    Order::Call(Some(name)) => name == words,
                    _ => false,
                };
                is_about_it.then_some(order)
            }
            // A server that holds the model to the form does not let it leave out a field.
            Mistake::Lacks(words) => {
                let order = Order::broken(recorded, &self.chat)?;
                let is_in_form =
                    matches!(&order, Order::Json(Some(schema)) if has_name(schema, words, &recorded.text));
                is_in_form.then_some(order)
            }
            Mistake::Empty | Mistake::CutOff => Order::all(&self.chat)
                .into_iter()
                .find(|order| *order == Order::NoThoughts && order.is_broken_by(recorded)),
            _ => None,
        }
    }

    /// Looks for a way to give the order that this server follows.
    fn other_order(&mut self, order: &Order, setting: &str) -> Result<Option<Fix>, Failure> {
        if !is_fewer(self.lab.before, (0, self.lab.most())) {
            // The mistake is too rare to show that a change helps.
            return Ok(None);
        }
        for (name, chat) in order.other_ways(&self.chat) {
            // Some servers refuse settings that they do not know.
            let answer = self.lab.answer(&chat, 1)?;
            if answer.refusal.is_none()
                && !order.is_broken_by(&answer)
                && self.try_change(&chat, format!("With \"{name}\" in place of \"{setting}\""))?
            {
                let text =
                    format!("Send \"{name}\" in place of \"{setting}\". This server follows that one.");
                return Ok(Some(advice(FixKind::Request, &text, true)));
            }
        }
        let Some(words) = order.in_words(&self.chat) else { return Ok(None) };
        let chat = parts::with_more_to_say(&self.chat, &format!("\n\n{words}"));
        if !self.try_change(&chat, "With the same order in words at the end of the question".to_owned())? {
            return Ok(None);
        }
        let quoted = match order {
            Order::Json(Some(_)) => {
                "\"Answer only with JSON, without any other words and without a code block.\" and the schema."
                    .to_owned()
            }
            _ => format!("\"{}\"", clean(&words, 200)),
        };
        let text = format!(
            "Say it in words as well, at the end of the question: {quoted} That helped here, but only a server that follows \
             \"{setting}\" can guarantee it."
        );
        Ok(Some(advice(FixKind::Request, &text, true)))
    }
}

fn call_order(choice: &Value) -> Option<Order> {
    let kind = choice.as_str().or_else(|| choice.get("type")?.as_str())?;
    let name = choice.pointer("/function/name").or_else(|| choice.get("name")).and_then(Value::as_str);
    match kind {
        "none" => Some(Order::NoCall),
        "required" | "any" | "function" | "tool" => Some(Order::Call(name.map(str::to_owned))),
        _ => None,
    }
}

fn json_order(settings: &Map<String, Value>) -> Option<Order> {
    let format = settings.get("response_format").or_else(|| settings.get("format"))?;
    let kind = format.as_str().or_else(|| format.get("type")?.as_str())?;
    match kind {
        "json" | "json_object" => Some(Order::Json(format.get("schema").cloned())),
        "json_schema" => {
            Some(Order::Json(format.pointer("/json_schema/schema").or_else(|| format.get("schema")).cloned()))
        }
        // Ollama takes the schema itself.
        "object" | "array" => Some(Order::Json(Some(format.clone()))),
        _ => None,
    }
}

/// Whether a schema has this name for one of its fields, or for a value of which the answer has none. If it has another one
/// of them, the form is not what is wrong.
fn has_name(schema: &Value, name: &str, answer: &str) -> bool {
    match schema {
        Value::Object(fields) => {
            let properties = fields.get("properties").and_then(Value::as_object);
            properties.is_some_and(|properties| properties.contains_key(name))
                || fields.get("enum").and_then(Value::as_array).is_some_and(|values| {
                    values.iter().any(|value| value == name)
                        && !values.iter().filter_map(Value::as_str).any(|value| mentions(answer, value))
                })
                || fields.values().any(|value| has_name(value, name, answer))
        }
        Value::Array(values) => values.iter().any(|value| has_name(value, name, answer)),
        _ => false,
    }
}

fn is_thinking_off(value: &Value) -> bool {
    match value {
        Value::Bool(is_on) => !is_on,
        Value::String(effort) => effort == "none",
        Value::Object(settings) => ["enable_thinking", "thinking"]
            .iter()
            .any(|name| settings.get(*name).is_some_and(|value| *value == json!(false))),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::Order;
    use crate::engine::Chat;
    use crate::session::{Call, ModelAnswer};

    fn chat(settings: &Value) -> Chat {
        let tool = json!({"type": "function", "function": {"name": "read"}});
        Chat { tools: vec![tool], extra: settings.as_object().unwrap().clone(), ..Chat::default() }
    }

    fn text(text: &str) -> ModelAnswer {
        ModelAnswer { text: text.to_owned(), ..ModelAnswer::default() }
    }

    #[test]
    fn reads_the_orders_of_all_dialects() {
        let orders = |settings: Value| Order::all(&chat(&settings));
        assert_eq!(orders(json!({"tool_choice": "auto", "response_format": {"type": "text"}})), []);
        assert_eq!(orders(json!({"tool_choice": "required"})), [Order::Call(None)]);
        let named = json!({"tool_choice": {"type": "function", "function": {"name": "read"}}});
        assert_eq!(orders(named), [Order::Call(Some("read".to_owned()))]);
        assert_eq!(
            orders(json!({"tool_choice": "none", "think": false})),
            [Order::NoCall, Order::NoThoughts]
        );
        assert_eq!(orders(json!({"format": "json"})), [Order::Json(None)]);
        let schema = json!({"type": "object", "required": ["a"]});
        assert_eq!(orders(json!({"format": schema})), [Order::Json(Some(schema.clone()))]);
        let form = json!({"type": "json_schema", "json_schema": {"name": "x", "schema": schema}});
        assert_eq!(orders(json!({"response_format": form})), [Order::Json(Some(schema))]);
        assert_eq!(orders(json!({"chat_template_kwargs": {"enable_thinking": false}})), [Order::NoThoughts]);
        assert_eq!(orders(json!({"think": true, "reasoning_effort": "low"})), []);
    }

    #[test]
    fn sees_which_answers_follow_an_order() {
        let schema = json!({"type": "object", "required": ["a"]});
        let form = Order::Json(Some(schema));
        assert!(!form.is_broken_by(&text("{\"a\": 1}\n")));
        assert!(!form.is_broken_by(&text("<think>Hm.</think>{\"a\": 1}")));
        assert!(form.is_broken_by(&text("{\"b\": 1}")));
        assert!(form.is_broken_by(&text("```json\n{\"a\": 1}\n```")));
        let call = Call { name: "read".to_owned(), arguments: "{}".to_owned() };
        let calls = ModelAnswer { calls: vec![call], ..ModelAnswer::default() };
        assert!(!Order::Call(None).is_broken_by(&calls));
        assert!(Order::Call(Some("write".to_owned())).is_broken_by(&calls));
        assert!(Order::NoCall.is_broken_by(&calls));
    }

    #[test]
    fn an_answer_after_a_result_needs_no_call() {
        let mut chat = chat(&json!({"tool_choice": "required"}));
        assert_eq!(Order::broken(&text("Done."), &chat), Some(Order::Call(None)));
        chat.messages.push(json!({"role": "tool", "content": "ok"}));
        assert_eq!(Order::broken(&text("Done."), &chat), None);
    }
}

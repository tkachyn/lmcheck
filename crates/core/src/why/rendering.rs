//! Faults in how earlier calls, thoughts and rules get from a request into the prompt.

use serde_json::{Value, json};

use super::CauseKind;
use super::first_look::without_empty_texts;
use super::investigation::{Investigation, advice};
use super::mistake::{Mistake, is_tool};
use super::orders::Order;
use super::parts::{self, REASONING, Unit};
use crate::checks::{contains_call, names_in_calls};
use crate::engine::{Chat, Remedy};
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::{FixKind, Level};
use crate::session::history::{with_thoughts, without_spoken_thoughts};
use crate::session::{ModelAnswer, is_rules, role, text_of};
use crate::text::{clean, mentions, without_thoughts};

impl Investigation<'_> {
    /// Puts back what the model thought before its earlier calls. Some models need it until the question is answered.
    pub(super) fn restore_thoughts(&mut self) -> Result<bool, Failure> {
        if self.has_tried_form {
            return Ok(false);
        }
        let Some(messages) = with_thoughts(self.earlier, &self.chat.messages) else { return Ok(false) };
        let chat = Chat { messages, ..self.chat.clone() };
        if !self
            .try_change(&chat, "With the thoughts that the model had before its earlier answers".to_owned())?
        {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Rewritten,
            "Your app does not send back what the model thought before its earlier answers, and this model needs it."
                .to_owned(),
            advice(
                FixKind::Request,
                "Let the app send the thoughts back with each earlier answer, in the field reasoning_content.",
                true,
            ),
        );
        Ok(true)
    }

    /// Takes out what the model thought before its earlier answers, if the app sends it back as if it had been said.
    pub(super) fn take_out_thoughts(&mut self) -> Result<bool, Failure> {
        if self.has_tried_form {
            return Ok(false);
        }
        let Some((messages, is_known)) = without_spoken_thoughts(self.earlier, &self.chat.messages) else {
            return Ok(false);
        };
        let chat = Chat { messages, ..self.chat.clone() };
        let what = if is_known {
            "the thoughts of the model that the app sends back as text"
        } else {
            "the long texts beside earlier calls of tools"
        };
        let helps = |search: &mut Self, words: &str| {
            Ok(search.try_change(&chat, format!("Without {what}{words}"))?
                && search.is_good_at_full_length(&chat)?)
        };
        if !helps(self, "")?
            && !(is_known
                && self.with_exact_words(|search| helps(search, ", in the exact words of your app"))?)
        {
            return Ok(false);
        }
        let is_about_form = match &self.lab.mistake {
            Mistake::CallAsText(_) | Mistake::NoTool | Mistake::Empty => true,
            Mistake::Lacks(words) => is_tool(&self.chat, words),
            _ => false,
        };
        let (summary, text) = if is_known && !is_about_form {
            (
                "Your app sends back what the model thought before its earlier answers as if it had said it aloud. That \
                 leads the model to the mistake.",
                "Send the thoughts back in the field reasoning_content, or leave them out. They do not belong in content.",
            )
        } else if !is_about_form {
            (
                "The model is led to the mistake by the long texts that stand beside its earlier calls of tools. They look \
                 like thoughts.",
                "If these are thoughts of the model, send them back in the field reasoning_content, or leave them out.",
            )
        } else if is_known {
            (
                "Your app sends back what the model thought before its earlier answers as if it had said it aloud. The model \
                 goes on like that, and puts its next answer or call among its thoughts.",
                "Send the thoughts back in the field reasoning_content, or leave them out. They do not belong in content.",
            )
        } else {
            (
                "The model is led to the mistake by the long texts that stand beside its earlier calls of tools. It goes on \
                 like that in place of a short call. They look like thoughts.",
                "If these are thoughts of the model, send them back in the field reasoning_content, or leave them out.",
            )
        };
        self.conclude(CauseKind::Conversation, summary.to_owned(), advice(FixKind::Request, text, true));
        if !is_known {
            self.is_only_likely();
        }
        Ok(true)
    }

    /// Sends no text with earlier calls instead of an empty one, which some templates write into the prompt.
    pub(super) fn try_without_empty_texts(&mut self) -> Result<bool, Failure> {
        let Some(chat) = without_empty_texts(&self.chat) else { return Ok(false) };
        let is_about_calls =
            matches!(self.lab.mistake, Mistake::CallAsText(_) | Mistake::NoTool | Mistake::Empty);
        let is_same = match (self.engine.render(&self.chat)?, self.engine.render(&chat)?) {
            (Ok(one), Ok(other)) => one == other,
            _ => !is_about_calls,
        };
        if is_same
            || !self.try_change(&chat, "With null in place of the empty text of earlier calls".to_owned())?
        {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Added,
            "Your app sends an empty text with the earlier calls of tools. The chat template writes something else for \
             it than for no text, and that leads the model to the mistake."
                .to_owned(),
            advice(
                FixKind::Request,
                "In the app, send null as the content of messages that have nothing but calls, or leave the field out.",
                true,
            ),
        );
        Ok(true)
    }

    /// Gives the model the system prompt that belongs to it, which is left out as soon as an app sends one.
    pub(super) fn restore_own_rules(&mut self) -> Result<bool, Failure> {
        let Some(own) = self.engine.own_rules().filter(|own| !own.trim().is_empty()) else {
            return Ok(false);
        };
        let mut chat = self.chat.clone();
        let Some(rules) = chat.messages.iter_mut().find(|message| is_rules(message)) else {
            return Ok(false);
        };
        let text = text_of(rules).unwrap_or_default();
        if text.contains(own.trim()) {
            return Ok(false);
        }
        if let Some(fields) = rules.as_object_mut() {
            fields.insert("content".to_owned(), json!(format!("{own}\n\n{text}")));
        }
        let own = clean(own, 160);
        if !self
            .try_change(&chat, "With the system prompt of the Modelfile in front of the app's".to_owned())?
        {
            return Ok(false);
        }
        self.result.quote = Some(own);
        self.conclude(
            CauseKind::NeverArrived,
            "The Modelfile of this model has a system prompt of its own. It never reached the model, because Ollama \
             leaves it out as soon as an app sends one."
                .to_owned(),
            advice(FixKind::Request, "Copy the system prompt of the Modelfile into the rules of the app.", true),
        );
        Ok(true)
    }

    /// Whether what a search has found is right, and only the server writes it wrongly into the prompt.
    pub(super) fn is_written_differently(&mut self, found: &[Unit]) -> Result<bool, Failure> {
        self.is_value_written_differently(found, None)
    }

    /// The same, if `words` are given only for a value that has them.
    pub(super) fn is_value_written_differently(
        &mut self,
        found: &[Unit],
        words: Option<&str>,
    ) -> Result<bool, Failure> {
        let calls =
            |unit: &Unit| if let Unit::Calls(index) = unit { self.chat.messages.get(*index) } else { None };
        let Some(messages) = found.iter().map(calls).collect::<Option<Vec<_>>>() else { return Ok(false) };
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(false) };
        // What stands like that in a file or in the result of a tool is not from the server.
        let texts: Vec<String> = self.chat.messages.iter().filter_map(text_of).collect();
        let calls =
            self.chat.messages.iter().filter_map(|message| message.get("tool_calls")?.as_array()).flatten();
        let calls: Vec<&str> =
            calls.filter_map(|call| call.pointer("/function/arguments")?.as_str()).collect();
        let is_from_app = |arguments: &Value, written: &str| {
            let has_form =
                |text: &String| other_form(arguments, text).is_some_and(|(_, form)| form.is_some());
            texts.iter().any(has_form)
                || (written.contains("\\u") && calls.iter().any(|call| call.contains(written)))
        };
        let mut arguments = messages.iter().flat_map(|message| arguments_of(message));
        let form = arguments.find_map(|arguments| {
            let (sent, written) = other_form(&arguments, &prompt)?;
            let is_meant = words.is_none_or(|words| mentions(&sent, words));
            let is_from_app = written.as_deref().is_some_and(|written| is_from_app(&arguments, written));
            (is_meant && !is_from_app).then_some((sent, written))
        });
        let Some((sent, written)) = form else {
            return Ok(false);
        };
        let is_coded = written.as_ref().is_some_and(|written| written.contains("\\u"));
        self.result.quote = Some(match written {
            Some(written) => format!("{} became {}", clean(&sent, 80), clean(&written, 80)),
            None => clean(&sent, 120),
        });
        self.result.ruled_out.retain(|text| !text.starts_with("Everything that your app sent"));
        let how = if is_coded {
            " Some letters and signs become codes such as \\u811a there, and the model cannot write such codes \
             from memory."
        } else {
            ""
        };
        let summary = format!(
            "The server changes earlier calls when it writes them into the prompt, and the model imitates that. It is about \
             {}.{how}",
            parts::names(&self.chat, found)
        );
        let fix = self.engine.fix(&Remedy::CorrectTemplate);
        self.conclude(CauseKind::NeverArrived, summary, fix);
        self.is_only_likely();
        Ok(true)
    }

    /// Whether it is only about what the model thought before an earlier answer, and not about the answer.
    pub(super) fn is_about_thoughts(&mut self, found: &[Unit]) -> Result<bool, Failure> {
        let [Unit::Message(index) | Unit::Exchange(index)] = found else { return Ok(false) };
        let index = index + usize::from(matches!(found, [Unit::Exchange(_)]));
        let mut chat = self.chat.clone();
        let Some(fields) = chat.messages.get_mut(index).and_then(Value::as_object_mut) else {
            return Ok(false);
        };
        for key in REASONING {
            fields.remove(key);
        }
        if chat.messages == self.chat.messages {
            return Ok(false);
        }
        let place = format!("message {}", index + 1);
        if !self.try_change(&chat, format!("Without the thoughts in {place}"))? {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Conversation,
            format!("The model is led to the mistake by its own thoughts in {place}, which the app sends back."),
            advice(
                FixKind::Request,
                "Let the app leave out the thoughts of earlier answers. If this model needs them, look whether the chat \
                 template marks where they end.",
                true,
            ),
        );
        Ok(true)
    }

    /// Says so if what is missing in the answer arrived as thoughts. Most apps do not show those.
    pub(super) fn note_thoughts(&mut self) {
        let Some(recorded) = &self.lab.recorded else { return };
        let text = without_thoughts("", &recorded.text);
        if recorded.is_cut_off || !recorded.calls.is_empty() || !text.trim().is_empty() {
            return;
        }
        let thoughts = &recorded.reasoning;
        let call = names_in_calls(thoughts).into_iter().find(|name| is_tool(&self.chat, name));
        let note = match (&self.lab.mistake, call) {
            _ if thoughts.trim().is_empty() => return,
            (_, Some(name)) => format!(
                "The thoughts of the model have a call of {} in them. Either the model did not end its thoughts before \
                 it, or the server does not see where they end.",
                clean(&name, 60)
            ),
            (Mistake::Lacks(words), None) if mentions(thoughts, words) => {
                "What you expected is in the thoughts of the model, and the answer itself is empty. The server may have \
                 taken the answer for thoughts."
                    .to_owned()
            }
            _ => "The answer is empty, but the model wrote something that arrived as its thoughts. Look there: the \
                  server may have taken the answer for thoughts."
                .to_owned(),
        };
        self.result.also.push(note);
    }

    /// Whether the server passes on the answers of this model as its thoughts, also those to a simple question.
    pub(super) fn is_answer_in_thoughts(&mut self) -> Result<bool, Failure> {
        /// So often even a model that thinks for long does not end without an answer.
        const QUESTIONS: [&str; 2] = ["Reply with the word yes.", "Reply with the word no."];
        let is_empty = |answer: &ModelAnswer| {
            !answer.is_cut_off
                && answer.refusal.is_none()
                && answer.calls.is_empty()
                && answer.text.trim().is_empty()
                && !answer.reasoning.trim().is_empty()
        };
        if !self.lab.recorded.as_ref().is_some_and(is_empty) {
            return Ok(false);
        }
        for question in QUESTIONS {
            let messages = vec![json!({"role": "user", "content": question})];
            let chat = Chat { messages, tools: Vec::new(), ..self.chat.clone() };
            if !is_empty(&self.lab.answer(&chat, 1)?) {
                return Ok(false);
            }
        }
        self.conclude(
            CauseKind::AnswerChanged,
            "The server passes on what the model writes as its thoughts, also for a simple question. So the answer itself \
             is empty."
                .to_owned(),
            advice(
                FixKind::Option,
                "Start the server without a parser for thoughts, or with the one for this model. In vLLM this is \
                 --reasoning-parser, and in llama-server --reasoning-format.",
                false,
            ),
        );
        self.is_only_likely();
        Ok(true)
    }

    /// For a call that the model wrote into its thoughts, where nobody reads it: whether it arrives without thoughts.
    pub(super) fn is_call_in_thoughts(&mut self) -> Result<bool, Failure> {
        let Some(recorded) = self.lab.recorded.clone() else { return Ok(false) };
        let has_answer =
            !without_thoughts("", &recorded.text).trim().is_empty() || !recorded.calls.is_empty();
        if has_answer || recorded.is_cut_off {
            return Ok(false);
        }
        let thoughts = format!("{}\n{}", recorded.reasoning, recorded.text);
        let mut tools = self.chat.tools.iter().filter_map(tool_name);
        let Some(name) = tools.find(|name| contains_call(&thoughts, name)).map(str::to_owned) else {
            return Ok(false);
        };
        // A server that takes everything for thoughts is another fault.
        if self.is_answer_in_thoughts()? {
            return Ok(true);
        }
        for (setting, chat) in Order::NoThoughts.other_ways(&self.chat) {
            // Servers ignore a setting that they do not know.
            let answer = self.lab.answer(&chat, 1)?;
            if answer.refusal.is_some() || !answer.reasoning.trim().is_empty() || answer.calls.is_empty() {
                continue;
            }
            if !self.try_change(&chat, format!("Without thoughts, through {setting}"))? {
                return Ok(false);
            }
            self.conclude(
                CauseKind::AnswerChanged,
                format!(
                    "The model writes the call of {} into its thoughts, and the server does not read calls there. Without \
                     thoughts, the call arrives.",
                    clean(&name, 60)
                ),
                advice(
                    FixKind::Request,
                    "Switch off the thoughts of the model for this app, or look for a newer version of the server that reads \
                     calls in thoughts. A model that does not end its thoughts can also have the wrong chat template.",
                    true,
                ),
            );
            self.is_only_likely();
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn is_only_likely(&mut self) {
        if let Some(cause) = &mut self.result.cause {
            cause.level = Level::Likely;
        }
    }
}

/// What a model gave to the tools that it called in this message.
fn arguments_of(message: &Value) -> Vec<Value> {
    let calls = message.get("tool_calls").and_then(Value::as_array).into_iter().flatten();
    let arguments = calls.filter_map(|call| call.pointer("/function/arguments"));
    let read = |arguments: &Value| match arguments {
        Value::String(text) => serde_json::from_str(text).ok(),
        other => Some(other.clone()),
    };
    if role(message) == "assistant" { arguments.filter_map(read).collect() } else { Vec::new() }
}

/// The first value of a call that is not in the prompt as the app sent it, and what is there if that is known.
fn other_form(arguments: &Value, prompt: &str) -> Option<(String, Option<String>)> {
    let fields = arguments.as_object()?;
    fields.iter().find_map(|(key, value)| match value {
        Value::Bool(_) | Value::Null => {
            let python = match value {
                Value::Bool(true) => "True",
                Value::Bool(false) => "False",
                _ => "None",
            };
            let is_written = |value: &str| {
                ["\": ", "\":", "': "]
                    .iter()
                    .any(|between| prompt.contains(&format!("{key}{between}{value}")))
            };
            (is_written(python) && !is_written(&value.to_string()))
                .then(|| (format!("{key}: {value}"), Some(python.to_owned())))
        }
        // The same words can stand in a message as they are.
        Value::String(text) if coded_in(text, prompt).is_some() => {
            Some((text.clone(), coded_in(text, prompt)))
        }
        Value::String(text) if text.contains(['\n', '"', '\\']) => {
            let escaped = Value::from(text.trim()).to_string();
            let escaped = escaped.trim_matches('"');
            let is_written = prompt.contains(text.trim()) || prompt.contains(escaped);
            // If not even its words are there, it is about something else.
            let mut words =
                text.split(|letter: char| !letter.is_alphanumeric()).filter(|word| word.len() > 1);
            (!is_written && words.all(|word| prompt.contains(word))).then(|| (text.clone(), None))
        }
        _ => None,
    })
}

/// The form with codes in which the prompt has this text, if it does.
fn coded_in(text: &str, prompt: &str) -> Option<String> {
    /// Signs that programs for web pages write as codes as well.
    const OF_PAGES: [char; 4] = ['&', '<', '>', '\''];
    let plain = as_codes(text, &[]);
    let of_pages = as_codes(text, &OF_PAGES);
    // A template can write the arguments as a text inside of JSON, and then every sign for a code is there twice.
    let is_there = |coded: &str| prompt.contains(coded) || prompt.contains(&coded.replace('\\', "\\\\"));
    [of_pages, plain].into_iter().find(|coded| coded != text && is_there(coded))
}

/// A text as some programs write it in JSON, with the number of each letter that is not in ASCII, and of the letters `more`.
fn as_codes(text: &str, more: &[char]) -> String {
    let code = |letter: char| {
        let mut units = [0; 2];
        letter.encode_utf16(&mut units).iter().map(|unit| format!("\\u{unit:04x}")).collect::<String>()
    };
    let is_plain = |letter: char| letter.is_ascii() && !more.contains(&letter);
    text.chars().map(|letter| if is_plain(letter) { letter.to_string() } else { code(letter) }).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::other_form;

    #[test]
    fn sees_a_value_that_is_written_differently() {
        let code = json!({"code": "x = 1\nprint(\"x\")"});
        for prompt in ["x = 1\nprint(\"x\")", "{\"code\": \"x = 1\\nprint(\\\"x\\\")\"}", "nothing of it"] {
            assert_eq!(other_form(&code, prompt), None, "{prompt}");
        }
        assert!(other_form(&code, "{\"code\": \"x = 1\\\nprint(\\\"x\\\")\"}").is_some());
        assert!(other_form(&code, "{\\\"code\\\": \\\"x = 1\\\\nprint(\\\\\\\"x\\\\\\\")\\\"}").is_some());
        let brakes = json!({"keyword": "\u{811a}\u{8e0f} 1"});
        assert_eq!(other_form(&brakes, "{\"keyword\": \"\u{811a}\u{8e0f} 1\"}"), None);
        let (_, written) = other_form(&brakes, "{\"keyword\": \"\\u811a\\u8e0f 1\"}").unwrap_or_default();
        assert_eq!(written.as_deref(), Some("\\u811a\\u8e0f 1"));
        let hidden = json!({"hidden": true});
        assert_eq!(other_form(&hidden, "{\"hidden\": true}"), None);
        let receiver = json!({"receiver": "Beck & K\u{f6}hler"});
        let (_, written) = other_form(&receiver, "\\\"Beck \\\\u0026 K\\\\u00f6hler\\\"").unwrap_or_default();
        assert_eq!(written.as_deref(), Some("Beck \\u0026 K\\u00f6hler"));
        assert_eq!(
            other_form(&hidden, "{'hidden': True}"),
            Some(("hidden: true".to_owned(), Some("True".to_owned())))
        );
    }
}

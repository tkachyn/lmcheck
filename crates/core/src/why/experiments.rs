//! Experiments that change more than one part of a request, or something that is not in the request at all.

use std::cmp::Reverse;
use std::rc::Rc;

use serde_json::{Value, json};

use super::investigation::{Investigation, MAX_SEARCH, MORE, advice};
use super::losses::{Delivery, Losses, difference_in_tokens, into_last_message};
use super::mistake::{CALL_MARKS, Mistake, is_tool, mark_in, written_mark};
use super::parts::{self, Definition, Rule, RuleKind, Unit};
use super::search::minimise;
use super::short::is_long;
use super::{CauseKind, added, formats};
use crate::Progress;
use crate::account::with_other_texts;
use crate::checks::{calls_in, contains_call, names_in_calls};
use crate::engine::{Chat, OwnSetting, Remedy, Writing};
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::{Fix, FixKind};
use crate::session::history::{
    Original, dropped_tool, first_new_text, is_same, lost_tools, only_earlier, original, similar_word,
};
use crate::session::{ModelAnswer, has_images, is_rules, role, text_of};
use crate::text::{clean, mentions, mentions_in_json, mentions_inside, without_thoughts};
use crate::tools::unusual_field;

/// How many lines of a template about tools are tried.
const MAX_ORDERS: usize = 3;
/// Letters of a text from the template that are shown.
const QUOTE: usize = 200;

/// Whether what the model wrote has these words, also in the arguments of a call.
fn written_words(text: &str, words: &str) -> bool {
    mentions(text, words) || calls_in(text).iter().any(|call| mentions_in_json(&call.arguments, words))
}

/// Tells whether what the model wrote, without its thoughts, is free of the mistake.
type IsFine = Box<dyn Fn(&str) -> bool>;

impl Investigation<'_> {
    /// A sentence on how the conversation is different from what it was, with which the model gives a good answer.
    fn what_was_changed(&mut self, before: &[Value]) -> Result<String, Failure> {
        let rules =
            |messages: &[Value]| messages.first().filter(|message| is_rules(message)).and_then(text_of);
        let (old, new) = (rules(before), rules(&self.chat.messages));
        if old != new
            && let Some(old) = old
        {
            let mut messages = self.chat.messages.clone();
            if new.is_some() {
                messages.remove(0);
            }
            messages.splice(0..0, before.first().cloned());
            let change = "With only the system prompt as it was";
            if self.lab.may_help(&Chat { messages, ..self.chat.clone() }, change)? {
                let length = |text: &str| text.chars().count();
                return Ok(match new {
                    Some(new) => format!(
                        "The system prompt is another one: it has {} characters now, and had {}. The old one alone is \
                         enough for a good answer.",
                        length(&new),
                        length(&old)
                    ),
                    None => "The system prompt is gone, and with it alone, the answer is good.".to_owned(),
                });
            }
        }
        let mut pairs = before.iter().zip(&self.chat.messages);
        let first = pairs
            .position(|(old, new)| !is_same(old, new))
            .unwrap_or(before.len().min(self.chat.messages.len()));
        let gone = before.len().saturating_sub(self.chat.messages.len());
        let name = parts::name_of_message(&self.chat, first);
        Ok(match gone {
            0 => format!("The first difference is in {name}."),
            1 => format!("One message is gone, and the first difference is in {name}."),
            _ => format!("{gone} messages are gone, and the first difference is in {name}."),
        })
    }

    /// Puts back what the app changed or left out of the earlier conversation.
    pub(super) fn restore_history(&mut self) -> Result<bool, Failure> {
        let original = original(self.earlier, self.turn);
        if let Some(original) = &original {
            let place = format!("request {}", original.turn);
            let chat = Chat { messages: original.messages.clone(), ..self.chat.clone() };
            if self.try_change(&chat, format!("With the earlier conversation as it was in {place}"))? {
                let quote = first_new_text(&original.messages, &self.chat.messages);
                self.result.quote = quote.map(|text| clean(&text, 160));
                let what = self.what_was_changed(&original.messages)?;
                self.blame_app_for_history(format!(
                    "Your app changed the earlier conversation after {place}. Something that the model needs was \
                     lost or came out wrong. {what}"
                ));
                return Ok(true);
            }
        }
        let Mistake::Lacks(words) = self.lab.mistake.clone() else { return Ok(false) };
        let Some((turn, text)) = only_earlier(self.earlier, self.turn, &words) else { return Ok(false) };
        if let Some(other) = similar_word(&self.chat.messages, &words) {
            let chat = parts::with_other_words(&self.chat, &other, &words);
            let change =
                format!("With the words that you expected, as in request {turn}, in place of similar ones");
            if self.try_change(&chat, change)? {
                self.result.quote = Some(clean(&other, 160));
                self.blame_app_for_history(format!(
                    "Your app changed the words that you expected. Until request {turn} they were right, and in this \
                     request something similar stands in their place."
                ));
                return Ok(true);
            }
        }
        let summary = format!(
            "The words that you expected were in the conversation until request {turn}, but this request does not have \
             them any more."
        );
        let quote = clean(&text, 160);
        let change = format!("With the text of request {turn} that had the expected words");
        // What the app wrote in its place could say something else.
        let chat = Chat { messages: with_old_rules(&self.chat, original.as_ref()), ..self.chat.clone() };
        if let Some(chat) = into_last_message(&chat, &[text])
            && self.try_change(&chat, change)?
        {
            self.result.quote = Some(quote);
            self.blame_app_for_history(summary);
            return Ok(true);
        }
        self.result.also.push(summary);
        Ok(false)
    }

    /// For servers that do not show what the model gets from the definitions of the tools.
    pub(super) fn try_usual_field(&mut self) -> Result<bool, Failure> {
        let Some(field) = unusual_field(&self.chat) else { return Ok(false) };
        let delivery = Delivery::in_usual_field(&self.chat, field);
        if !self.try_change(&delivery.chat, delivery.change)? {
            return Ok(false);
        }
        self.conclude(delivery.kind, delivery.summary.unwrap_or_default(), delivery.fix);
        Ok(true)
    }

    /// Asks the same question with nothing but what it takes to answer it. Models that can do it like this are distracted by
    /// the rest, even if no single part of it is to blame.
    pub(super) fn try_alone(&mut self) -> Result<(), Failure> {
        let Mistake::Lacks(words) = &self.lab.mistake else { return Ok(()) };
        let (tool, what) = if is_tool(&self.chat, words) {
            (Some(words.clone()), "the question and this one tool")
        } else {
            (None, "the question and the text with the answer")
        };
        let Some(chat) = parts::alone(&self.chat, words, tool.is_some()) else { return Ok(()) };
        let change = format!("With nothing but {what}");
        if !self.lab.may_help(&chat, &change)? {
            self.rule_out(&format!("The model also gets it wrong if it gets nothing but {what}."));
            return Ok(());
        }
        let counts = self.lab.count(&chat, &change)?;
        if self.judge(change, counts)? {
            let text = format!(
                "Start a new conversation for this step and give the model nothing but {what}. It can do this alone, but \
                 not with everything else that your app sends. Or choose a larger model."
            );
            self.suggest(FixKind::Request, &text);
        }
        Ok(())
    }

    /// Whether the model wants a tool that an earlier request had and this one does not.
    pub(super) fn restore_tools(&mut self) -> Result<bool, Failure> {
        let wanted = match &self.lab.mistake {
            Mistake::CallWithoutTools => None,
            Mistake::UnknownTool(name) | Mistake::Lacks(name) => Some(name.clone()),
            _ => return Ok(false),
        };
        let lost = lost_tools(self.earlier, self.turn).filter(|(_, tools)| {
            wanted.as_deref().is_none_or(|name| tools.iter().any(|tool| tool_name(tool) == Some(name)))
        });
        let dropped = || match &self.lab.mistake {
            Mistake::Lacks(name) if !is_tool(&self.chat, name) => {
                let (turn, tool) = dropped_tool(self.earlier, self.turn, name)?;
                Some((turn, vec![tool]))
            }
            _ => None,
        };
        let lost = lost.or_else(dropped);
        if let Some((turn, tools)) = lost {
            let mut chat = self.chat.clone();
            let names: Vec<_> = tools.iter().filter_map(tool_name).map(|name| clean(name, 60)).collect();
            let what = match names.as_slice() {
                [one] => format!("the tool {one}"),
                several => format!("{} tools", several.len()),
            };
            chat.tools.extend(tools);
            if self.try_change(&chat, format!("With {what} that request {turn} still had"))? {
                self.conclude(
                    CauseKind::Tools,
                    format!(
                        "Your app did not send {what} with this request. Request {turn} of the same conversation still had \
                         that, and with it the model gives a good answer."
                    ),
                    advice(FixKind::Request, "Send the same tools with every request of a conversation, or tell the model that this one is gone.", true),
                );
                return Ok(true);
            }
        }
        if self.lab.mistake != Mistake::CallWithoutTools {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Tools,
            "Your app sent no definitions of tools with this request. The model writes a call all the same, and nothing \
             reads it."
                .to_owned(),
            advice(
                FixKind::Request,
                "Look why the app does not send its tools: it may take the model for one that cannot use them. If it wants \
                 no call here, as for a summary, let it leave out the earlier calls as well.",
                false,
            ),
        );
        Ok(true)
    }

    /// Adds a tool that the rules of the app speak of, but that is not in the request. A model without it picks one that
    /// does not fit.
    pub(super) fn offer_missing_tool(&mut self) -> Result<bool, Failure> {
        let Mistake::Lacks(words) = &self.lab.mistake else { return Ok(false) };
        let listed = self.listed_tool.clone();
        let point = listed.as_ref().map(|listed| listed.point.as_str());
        let Some(chat) = parts::with_missing_tool(&self.chat, words, point) else {
            return Ok(false);
        };
        let words = words.clone();
        let change = "With a tool of the name that you expected";
        if self.is_called(&words, &chat, change)? {
            self.conclude(
                CauseKind::Tools,
                format!(
                    "A tool is missing. The system prompt speaks of what you expected, but none of the {} tools that your app \
                     sent has to do with it. If there is one, the model calls it.",
                    self.chat.tools.len()
                ),
                advice(
                    FixKind::Request,
                    "Look why the app does not send this tool. It may be switched off, its server, such as an MCP server, was \
                     not connected yet, or the app only names it and waits until the model asks for its definition. Then let \
                     the app send the definition from the start.",
                    false,
                ),
            );
            return Ok(true);
        }
        // Such a list often says that its tools have to be loaded first, and then the model does not call them.
        let Some(listed) = listed else { return Ok(false) };
        let chat = parts::without_rules_in(&chat, listed.lines);
        let helps =
            self.is_called(&words, &chat, "With that tool, and without the list that only names it")?;
        let effect = if helps {
            "If the app sends the tool and leaves out this list, the model calls it."
        } else {
            "This may not be all: when culp added a tool of this name, with a definition that it made up, the model did not \
             call it either."
        };
        self.blame_unsent_tool(effect);
        Ok(true)
    }

    /// For a tool that is not in the request. Nothing else can make the model call it.
    pub(super) fn blame_unsent_tool(&mut self, effect: &str) {
        self.conclude(
            CauseKind::Tools,
            format!(
                "Your app does not send the tool that you expected, so the model cannot call it. It is only named in a list in \
                 the system prompt. {effect}"
            ),
            advice(
                FixKind::Request,
                "Let the app send the definition of this tool from the start, and not only when the model asks for it. Look for \
                 a setting that loads tools later or on demand.",
                false,
            ),
        );
        self.is_only_likely();
    }

    /// Whether the model calls this tool in place of the mistake, if it gets this request.
    fn is_called(&mut self, tool: &str, chat: &Chat, change: &str) -> Result<bool, Failure> {
        let fails = |lab: &super::Lab, seed: u32| {
            Ok(!lab.answer(chat, seed)?.calls.iter().any(|call| call.name == tool))
        };
        if !self.lab.may_help_with(change, &|seed| fails(&self.lab, seed))? {
            return Ok(false);
        }
        let counts = self.lab.count_with(change, |seed| fails(&self.lab, seed))?;
        self.judge(change.to_owned(), counts)
    }

    fn blame_app_for_history(&mut self, summary: String) {
        let text = "Correct what the app writes in place of the old messages, or let it keep more of them.";
        self.conclude(CauseKind::Rewritten, summary, advice(FixKind::Request, text, true));
    }

    /// Whether the mistake is gone with another request.
    pub(super) fn try_change(&mut self, chat: &Chat, change: String) -> Result<bool, Failure> {
        if !self.lab.may_help(chat, &change)? {
            return Ok(false);
        }
        let counts = self.lab.count(chat, &change)?;
        self.unchecked = (counts.0 == 0).then(|| change.clone());
        let is_better = self.judge(change, counts)?;
        self.unchecked = None;
        Ok(is_better)
    }

    /// Tries once more a change that there is a good reason for, if some answers with it were good. The harmless words at the
    /// end of the attempts can lead a small model astray by themselves, so this time every attempt has the words of the app.
    pub(super) fn with_exact_words(
        &mut self,
        helps: impl FnOnce(&mut Self) -> Result<bool, Failure>,
    ) -> Result<bool, Failure> {
        let was_near = self.result.trials.last().is_some_and(|trial| trial.mistakes * 2 <= trial.answers);
        if !was_near || !self.lab.varies || self.lab.is_steady(&self.chat) {
            return Ok(false);
        }
        let varied = self.lab.before;
        let (mistakes, are_same) = self.ask_exactly()?;
        if are_same {
            // Copies of one answer say nothing.
            return Ok(false);
        }
        self.lab.before = (mistakes, MORE);
        self.lab.varies = false;
        let is_better = helps(self);
        self.lab.before = varied;
        self.lab.varies = true;
        is_better
    }

    /// Sends the tools that got lost before the others. Programs that pass on only some of them take the first ones.
    pub(super) fn deliver_tools(&mut self, losses: &Losses) -> Result<bool, Failure> {
        let lost = losses.lost_tools();
        if lost.is_empty() || lost.len() == self.chat.tools.len() {
            return Ok(false);
        }
        let mut chat = self.chat.clone();
        let tools = std::mem::take(&mut chat.tools).into_iter().enumerate();
        let (mut first, rest): (Vec<_>, Vec<_>) = tools.partition(|(index, _)| lost.contains(index));
        first.extend(rest);
        chat.tools = first.into_iter().map(|(_, tool)| tool).collect();
        let change = "With the missing tools in front of the others";
        let counts = self.lab.count_delivered(&chat, change)?;
        if !self.judge(change.to_owned(), counts)? {
            return Ok(false);
        }
        let kept = self.chat.tools.len() - lost.len();
        let summary = format!("{} Only the first {kept} tools arrive.", losses.describe(&self.chat));
        let text = format!(
            "Something between your app and the model takes no more than {kept} tools. Raise its limit, connect the app \
             to the model server itself, or switch off tools that you do not need."
        );
        self.conclude(CauseKind::NeverArrived, summary, advice(FixKind::Option, &text, false));
        Ok(true)
    }

    /// The messages that a program in between does not pass on as they are, seen from the number of tokens if other words
    /// stand in their place. Nothing if that does not tell.
    pub(super) fn find_changed_messages(&self) -> Result<Vec<Unit>, Failure> {
        const MAX_TESTS: usize = 24;
        const MAX_MARKS: i64 = 4;
        let has_text = |message: &Value| text_of(message).is_some_and(|text| text.len() > 40);
        let all = self.chat.messages.iter().enumerate().filter(|(_, message)| has_text(message));
        let all: Vec<_> = all.map(|(index, _)| Unit::Message(index)).collect();
        let is_same_without = |units: &[Unit]| {
            let mut chat = self.chat.clone();
            for (index, message) in chat.messages.iter_mut().enumerate() {
                if units.contains(&Unit::Message(index)) {
                    parts::set_text(message, "Yes.");
                }
            }
            let difference = difference_in_tokens(self.engine, &self.lab, &chat)?;
            Ok::<_, Failure>(difference.is_some_and(|difference| difference.abs() <= MAX_MARKS))
        };
        if all.is_empty() || !is_same_without(&all)? {
            return Ok(Vec::new());
        }
        minimise(all, MAX_TESTS, is_same_without)
    }

    /// The first text that a program in between does not pass on as it is. Nothing if it changes every request.
    pub(super) fn find_changed_text(&self) -> Result<Option<Unit>, Failure> {
        const MAX_MESSAGES: usize = 12;
        const MAX_MARKS: i64 = 4;
        let difference = |text: &str| {
            let messages = vec![json!({"role": "user", "content": text})];
            let chat = Chat { messages, tools: Vec::new(), ..self.chat.clone() };
            difference_in_tokens(self.engine, &self.lab, &chat)
        };
        // Servers add marks of their own to every request.
        let usual = difference("Hi")?;
        if usual.is_none_or(|usual| usual.abs() > MAX_MARKS) {
            return Ok(None);
        }
        let is_changed = |text: &str| Ok::<_, Failure>(difference(text)? != usual);
        let texts = self.chat.messages.iter().enumerate().rev();
        for (index, text) in
            texts.filter_map(|(at, message)| Some((at, text_of(message)?))).take(MAX_MESSAGES)
        {
            if !is_changed(&text)? {
                continue;
            }
            let lines: Vec<_> = text.lines().collect();
            let mut range = 0..lines.len();
            while range.len() > 1 {
                let middle = range.start + range.len() / 2;
                let halves = [range.start..middle, middle..range.end];
                let mut changed = None;
                for half in halves {
                    if is_changed(&lines.get(half.clone()).unwrap_or_default().join("\n"))? {
                        changed = Some(half);
                        break;
                    }
                }
                // Too little changes in each half, or only both together are changed.
                let Some(half) = changed else { break };
                range = half;
            }
            let is_all = range.len() == lines.len();
            return Ok(Some(if is_all {
                Unit::Message(index)
            } else {
                Unit::Lines(index, range.start, range.end)
            }));
        }
        Ok(None)
    }

    /// Settings that nobody sees in the request, because the server was started with them.
    pub(super) fn search_own_settings(&mut self) -> Result<bool, Failure> {
        let is_sent = |name: &str| {
            let options = self.chat.extra.get("options");
            self.chat.extra.contains_key(name) || options.is_some_and(|options| options.get(name).is_some())
        };
        let mut settings = self.engine.own_settings();
        // They only matter if the answer has a text that could go on.
        if self
            .lab
            .recorded
            .as_ref()
            .is_some_and(|recorded| recorded.calls.is_empty() && !recorded.is_cut_off)
        {
            settings.extend(self.engine.own_stop_words()?);
        }
        let settings = settings.into_iter().filter(|setting| !is_sent(&setting.name));
        let units: Vec<_> = settings.map(Unit::OwnSetting).collect();
        let Some(found) = self.search_all(units, "the server's own settings")? else { return Ok(false) };
        if !self.lab.is_native()
            && found.iter().any(|unit| matches!(unit, Unit::OwnSetting(own) if own.is_native))
        {
            // The attempts went to another API of the server, so that alone must not make the difference.
            let own = found.iter().filter_map(|unit| match unit {
                Unit::OwnSetting(own) => Some((own.name.clone(), own.value.clone())),
                _ => None,
            });
            let same = Chat { own: own.collect(), ..self.chat.clone() };
            if self.lab.may_help(&same, "With the same settings, sent with the request")? {
                return Ok(false);
            }
        }
        let values = found.iter().filter_map(|unit| match unit {
            Unit::OwnSetting(setting) => Some(format!("\"{}\": {}", setting.name, setting.neutral)),
            _ => None,
        });
        let command = Some(values.collect::<Vec<_>>().join(", "));
        let stop = match found.as_slice() {
            [Unit::OwnSetting(own)] if own.name == OwnSetting::STOP => Some(own),
            _ => None,
        };
        let (summary, text) = match stop {
            Some(stop) => (
                "The answer ends too early, because the server has a stop word: as soon as the model writes it, the \
                 server ends the answer."
                    .to_owned(),
                if stop.is_native {
                    "Remove this PARAMETER stop from the Modelfile and create the model again, or let the app send its own \
                     stop words."
                } else {
                    "Start the server without this stop word (--reverse-prompt or -r), or let the app send its own stop \
                     words."
                },
            ),
            None => (
                format!("The model is led to the mistake by {}.", parts::names(&self.chat, &found)),
                "Start the server without this, or let the app send another value.",
            ),
        };
        let words = stop
            .and_then(|stop| stop.value.as_array())
            .map(|words| clean(&words.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "), 160));
        let fix = Fix { command, ..advice(FixKind::Option, text, true) };
        let is_found = self.confirm_as(&found, CauseKind::Settings, summary, fix)?;
        if is_found {
            self.result.quote = words.or_else(|| self.result.quote.take());
        }
        Ok(is_found)
    }

    /// The same for a server that does not tell its settings. A penalty for words that were said before spoils names and
    /// numbers, and to send the neutral value does nothing except on a server that has another one.
    pub(super) fn search_hidden_settings(&mut self) -> Result<bool, Failure> {
        /// Each server reads one or two of these names. With the value for no penalty, and one that nobody can miss.
        const PENALTIES: [(&str, f64, f64); 4] = [
            ("repetition_penalty", 1.0, 1.8),
            ("repeat_penalty", 1.0, 1.8),
            ("frequency_penalty", 0.0, 2.0),
            ("presence_penalty", 0.0, 2.0),
        ];
        // The engines with a name of their own tell what they use.
        if self.engine.template(false).is_some() || self.engine.cannot_render(&self.chat).is_none() {
            return Ok(false);
        }
        let mut names: Vec<_> =
            PENALTIES.into_iter().filter(|(name, ..)| !self.chat.extra.contains_key(*name)).collect();
        let whole = self.chat.clone();
        let with = |settings: &[(&str, f64)]| {
            let mut chat = whole.clone();
            chat.extra.extend(settings.iter().map(|(name, value)| ((*name).to_owned(), json!(value))));
            chat
        };
        let neutral = |names: &[(&'static str, f64, f64)]| {
            with(&names.iter().map(|(name, neutral, _)| (*name, *neutral)).collect::<Vec<_>>())
        };
        if names.is_empty()
            || !self.lab.may_help(&neutral(&names), "Without any penalty for repeated words")?
        {
            // Some servers refuse a name that they do not know, and then the others have to go alone.
            names.retain(|(name, ..)| *name != "repetition_penalty" && *name != "repeat_penalty");
            if names.is_empty()
                || !self.lab.may_help(&neutral(&names), "Without a penalty for frequent words")?
            {
                return Ok(false);
            }
        }
        for (name, value, strong) in names {
            if !self.lab.may_help(&with(&[(name, value)]), &format!("With \"{name}\": {value}"))? {
                continue;
            }
            // A field that the server does not read cannot be what helped.
            let [usual, other] = [value, strong].map(|value| self.lab.answer(&with(&[(name, value)]), 1));
            let (usual, other) = (usual?, other?);
            if other.refusal.is_none() && (&usual.text, &usual.calls) == (&other.text, &other.calls) {
                continue;
            }
            let change = format!("With \"{name}\": {value}, which means no penalty");
            if !self.try_change(&with(&[(name, value)]), change)? {
                return Ok(false);
            }
            self.conclude(
                CauseKind::Settings,
                format!(
                    "The server gives the model a penalty for words that were said before ({name}), although your app does \
                     not ask for one. So the model avoids the right words."
                ),
                advice(
                    FixKind::Option,
                    "Take this default out of the settings of the server or the model, or let the app send the neutral \
                     value. vLLM takes its defaults from the generation_config.json of the model.",
                    true,
                ),
            );
            return Ok(true);
        }
        Ok(false)
    }

    /// Servers let the model write only what the definition of a tool allows, and a wrong definition forbids the right
    /// value.
    pub(super) fn search_rules(&mut self) -> Result<bool, Failure> {
        // Without the definition, arguments that break it would look right. So only words that the person knows count.
        if !matches!(self.lab.mistake, Mistake::Lacks(_)) && self.lab.mistake.unwanted_words().is_none() {
            return Ok(false);
        }
        // They rarely matter for an answer in words, and the definitions stand at the beginning, so that a server has to read
        // a long conversation once more.
        let is_in_words = self.lab.recorded.as_ref().is_some_and(|answer| answer.calls.is_empty())
            && !matches!(&self.lab.mistake, Mistake::Lacks(words)
                if is_tool(&self.chat, words) || (has_digit(words) && self.chat.tools.iter().any(limits_numbers)));
        if is_in_words && is_long(&self.chat) {
            return Ok(false);
        }
        let Some(found) =
            self.search_all(parts::rules(&self.chat), "the limits for the arguments of tools")?
        else {
            return Ok(false);
        };
        if self.try_as_text(&found)? {
            return Ok(true);
        }
        // The model can also pick a wrong value although the right one is allowed. If only the wrong one is known, or the right
        // one is in the list, nothing shows that the definition is wrong.
        let forbids = match &self.lab.mistake {
            Mistake::Lacks(words) => !parts::allow(&self.chat, &found, words),
            _ => false,
        };
        let only = if let [one] = found.as_slice() { parts::rule(&self.chat, one) } else { None };
        let (summary, text) = match only {
            _ if !forbids => (
                format!(
                    "The model makes the mistake only because of {}, which your app sends.",
                    parts::names(&self.chat, &found)
                ),
                "Look whether these definitions allow the right value, and correct them if they do not. If they do, the \
                 model picks the wrong one: say in the description of the argument when each value is right.",
            ),
            Some(Rule { argument, kind: RuleKind::Type(name) }) => (
                format!(
                    "Your app says that {argument} is {name}, and that keeps the model from the right value."
                ),
                "Correct the type in the definition of the tool that the app sends.",
            ),
            Some(Rule { argument, kind: RuleKind::Values }) => (
                format!(
                    "Your app allows only some values for {argument}, and that keeps the model from the right one."
                ),
                "Add the missing value to the list in the definition of the tool that the app sends.",
            ),
            _ => {
                let names = parts::names(&self.chat, &found);
                (
                    format!(
                        "Your app does not allow the right value: {names} in the definitions of the tools are wrong."
                    ),
                    "Correct the type or the list of allowed values in the definition that the app sends.",
                )
            }
        };
        // It was only left out, and the right definition is not known.
        self.confirm_as(&found, CauseKind::Tools, summary, advice(FixKind::Request, text, false))
    }

    /// Numbers with a 0 in front, or with more digits than programs keep, have to be strings.
    fn try_as_text(&mut self, found: &[Unit]) -> Result<bool, Failure> {
        let [unit] = found else { return Ok(false) };
        let (
            Some(Rule { argument, kind: RuleKind::Type(name @ ("an integer" | "a number")) }),
            Unit::Rules(Definition::Tool(tool), place),
        ) = (parts::rule(&self.chat, unit), unit)
        else {
            return Ok(false);
        };
        let mut chat = self.chat.clone();
        if let Some(field) = chat.tools.get_mut(*tool).and_then(|tool| tool.pointer_mut(place)) {
            field["type"] = json!("string");
        }
        if !self.try_change(&chat, format!("With {argument} as a string"))? {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Tools,
            format!("Your app says that {argument} is {name}, and that keeps the model from the right value."),
            advice(
                FixKind::Request,
                "Make it a string in the definition of the tool that the app sends. Codes that can begin with 0 are no \
                 numbers.",
                true,
            ),
        );
        Ok(true)
    }

    /// Leaves out all of these, and then as few as possible.
    fn search_all(&mut self, units: Vec<Unit>, what: &str) -> Result<Option<Vec<Unit>>, Failure> {
        if units.is_empty() {
            return Ok(None);
        }
        if self.may_help(&units)? {
            return minimise(units, MAX_SEARCH, |some| self.seems_gone(some)).map(Some);
        }
        self.stays_without(what);
        Ok(None)
    }

    /// Templates often leave out which result belongs to which call. Then the model has only the order.
    pub(super) fn name_results(&mut self) -> Result<bool, Failure> {
        let Some(chat) = parts::with_named_results(&self.chat) else { return Ok(false) };
        let change = "With the name and the arguments of the call in front of every result";
        if !self.try_change(&chat, change.to_owned())? {
            self.rule_out("The mistake stays if every result says which call it belongs to.");
            return Ok(false);
        }
        let (order, text) = if parts::has_mixed_results(&self.chat) {
            (
                " Your app sends the results in another order than the calls.",
                "In the app, send the results of tools in the order of the calls, or say in each one what it is for.",
            )
        } else {
            ("", "In the app, say in the result of each tool what it is for.")
        };
        let summary = format!("The model does not see which result belongs to which call of a tool.{order}");
        self.conclude(CauseKind::Conversation, summary, advice(FixKind::Request, text, true));
        Ok(true)
    }

    /// Looks for the mistake in what the model writes before the server turns it into an answer.
    /// Nothing if the server gives the model more than text, because then the prompt alone is another request.
    pub(super) fn judge_of_text(&self) -> Option<IsFine> {
        if has_images(&self.chat.messages) {
            return None;
        }
        let tools: Vec<_> = self.chat.tools.iter().filter_map(tool_name).map(str::to_owned).collect();
        Some(match self.lab.mistake.clone() {
            // The mark at the end of an answer is no answer.
            // Neither is a call that the server cannot pass on, because the app does not offer the tool.
            Mistake::Empty => {
                let dropped = Rc::clone(&self.dropped);
                Box::new(move |text| {
                    let text = text.trim();
                    let is_mark = text.starts_with('<') && text.ends_with('>') && !text.contains(' ');
                    let unknown = names_in_calls(text).into_iter().find(|name| !tools.contains(name));
                    let is_unknown = unknown.is_some() && !tools.is_empty();
                    if is_unknown {
                        dropped.replace(unknown);
                    }
                    !text.is_empty() && !is_mark && !is_unknown
                })
            }
            Mistake::Marks => Box::new(|text| {
                // The one at the end only ends the answer.
                let text = text.trim();
                let end = text.rfind(['<', '[']).unwrap_or(text.len());
                let text = if text.ends_with(['>', ']']) { text.get(..end).unwrap_or(text) } else { text };
                !text.is_empty() && mark_in(text).is_none()
            }),
            Mistake::NoTool | Mistake::CallAsText(_) => {
                Box::new(move |text| tools.iter().any(|tool| contains_call(text, tool)))
            }
            Mistake::Lacks(words) if is_tool(&self.chat, &words) => {
                Box::new(move |text| contains_call(text, &words))
            }
            Mistake::Lacks(words) => Box::new(move |text| written_words(text, &words)),
            Mistake::Contains(words) => {
                Box::new(move |text| !text.trim().is_empty() && !written_words(text, &words))
            }
            Mistake::ContainsInside(words) => {
                Box::new(move |text| !text.trim().is_empty() && !mentions_inside(text, &words))
            }
            _ => return None,
        })
    }

    /// The same for a call that is wrong in itself. Not every form in which models write calls can be read, so this is only
    /// good for a comparison that stops when one was not understood.
    pub(super) fn judge_of_calls(&self) -> Option<IsFine> {
        let mistake = self.lab.mistake.clone();
        if !matches!(mistake, Mistake::BadArguments { .. } | Mistake::UnknownTool(_)) {
            return None;
        }
        let (chat, is_unread) = (self.chat.clone(), Rc::clone(&self.is_unread));
        Some(Box::new(move |text| {
            let calls = calls_in(text);
            if calls.is_empty() && CALL_MARKS.iter().any(|mark| text.contains(mark)) {
                is_unread.set(true);
            }
            mistake.is_corrected_by(&ModelAnswer { calls, ..ModelAnswer::default() }, &chat)
        }))
    }

    /// Writes the conversation in the form that the model was trained with, if the server uses another one.
    pub(super) fn try_other_format(&mut self) -> Result<bool, Failure> {
        let Some(is_fine) = self.judge_of_text() else { return Ok(false) };
        if self.engine.cannot_render(&self.chat).is_some() {
            return Ok(false);
        }
        let Ok(shown) = self.engine.render(&self.chat)? else { return Ok(false) };
        let Some(format) = formats::unused(self.engine, &shown)? else { return Ok(false) };
        let prompt = format.write(&self.chat);
        let fails = |seed: u32| self.writes_badly(&prompt, seed, &is_fine);
        let change = format!("With the conversation in the {} format, which the model knows", format.name);
        let summary = format!(
            "The chat template on the server is for another model. This model was trained with the {} format, and the \
             server does not use it.",
            format.name
        );
        if !self.lab.may_help_with(&change, &fails)? || self.helps_to_explain_tools()? {
            return Ok(false);
        }
        let counts = self.lab.count_with(&change, fails)?;
        if !self.judge(change, counts)? {
            return Ok(false);
        }
        self.conclude(CauseKind::WrongFormat, summary, self.engine.fix(&Remedy::CorrectTemplate));
        Ok(true)
    }

    /// For a model that writes the marks of the template into its answer: whether it does not know them.
    pub(super) fn has_unknown_marks(&mut self) -> Result<bool, Failure> {
        if self.lab.mistake != Mistake::Marks {
            return Ok(false);
        }
        if self.try_other_format()? {
            return Ok(true);
        }
        let mark = self.lab.recorded.as_ref().and_then(|answer| written_mark(answer, &self.chat));
        let Some(mark) = mark else { return Ok(false) };
        if self.engine.cannot_render(&self.chat).is_some() || self.engine.count(mark)?.is_none() {
            return Ok(false);
        }
        let is_used = self.engine.render(&self.chat)?.is_ok_and(|prompt| prompt.contains(mark));
        if !is_used || formats::are_known(self.engine, &[mark])? {
            return Ok(false);
        }
        self.conclude(
            CauseKind::WrongFormat,
            format!(
                "The chat template on the server is for another model. It ends or begins messages with marks such as \
                 {mark}. This model does not know them: they are ordinary text for it, so it writes more of them \
                 instead of stopping."
            ),
            self.engine.fix(&Remedy::MatchTemplate),
        );
        Ok(true)
    }

    /// Whether a sentence on how to call a tool is enough. Then the form of the conversation is not what matters.
    fn helps_to_explain_tools(&self) -> Result<bool, Failure> {
        let words = formats::tools_in_words(&self.chat);
        let Some(chat) = words.and_then(|words| into_last_message(&self.chat, &[words])) else {
            return Ok(false);
        };
        self.lab.may_help(&chat, "With the tools explained in the last message")
    }

    /// Lets the model go on with a prompt, and tells whether that has the mistake.
    pub(super) fn writes_badly(&self, prompt: &str, seed: u32, is_fine: &IsFine) -> Result<bool, Failure> {
        let varied = parts::varied_prompt(&self.chat, prompt, seed);
        let writing = self.lab.writing(&self.chat, seed, varied.is_some());
        self.is_written_badly(varied.as_deref().unwrap_or(prompt), &writing, is_fine)
    }

    /// The same for a prompt that has to stay as it is.
    pub(super) fn writes_badly_as_it_is(
        &self,
        prompt: &str,
        seed: u32,
        is_fine: &IsFine,
    ) -> Result<bool, Failure> {
        self.is_written_badly(prompt, &self.lab.writing(&self.chat, seed, true), is_fine)
    }

    fn is_written_badly(&self, prompt: &str, writing: &Writing, is_fine: &IsFine) -> Result<bool, Failure> {
        let written = self.engine.write(prompt, writing)?;
        Ok(!written.is_ok_and(|text| is_fine(without_thoughts(prompt, &text))))
    }

    /// The prompt, and which of its lines come from the chat template itself. Nothing if there are none.
    fn added_lines(&self) -> Result<Option<(String, Vec<usize>)>, Failure> {
        let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(None) };
        // Servers can refuse other names, but not other texts.
        let mut other = self.engine.render(&with_other_texts(&self.chat, false))?;
        if other.is_err() {
            other = self.engine.render(&with_other_texts(&self.chat, true))?;
        }
        let Ok(other) = other else { return Ok(None) };
        let added = added::lines(&prompt, &other, &self.chat);
        Ok((!added.is_empty()).then_some((prompt, added)))
    }

    /// Whether an answer in words is a likely wish. In the middle of a task, or after an order, the person rather
    /// wanted another call, and the words that they expect belong into its arguments.
    fn may_want_words(&self) -> bool {
        !self.chat.tools.is_empty()
            && self.chat.messages.last().is_some_and(|message| {
                role(message) == "user"
                    && text_of(message).is_some_and(|text| text.contains(['?', '\u{ff1f}', '\u{61f}']))
            })
    }

    /// Some models use a tool for every question once they have any. Only for words that the person expects: a model
    /// without tools calls none, but it cannot write the right words by accident.
    pub(super) fn leave_out_all_tools(&mut self) -> Result<bool, Failure> {
        let is_about_words =
            matches!(&self.lab.mistake, Mistake::Lacks(words) if !is_tool(&self.chat, words));
        if !is_about_words || !self.may_want_words() {
            return Ok(false);
        }
        let chat = Chat { tools: Vec::new(), ..self.chat.clone() };
        let change = "Without any tools";
        if !self.lab.may_help(&chat, change)? {
            self.stays_without("any tools");
            return Ok(false);
        }
        let (prompt, orders) = self.orders()?;
        if self.make_tools_optional(&prompt, &orders)? {
            return Ok(true);
        }
        self.say(Progress::Step("counting once more, to be sure"));
        let counts = self.lab.count(&chat, change)?;
        if !self.judge(change.to_owned(), counts)? {
            return Ok(false);
        }
        let what = match self.chat.tools.as_slice() {
            [tool] => format!("the tool {}", clean(tool_name(tool).unwrap_or_default(), 60)),
            _ => "any of them".to_owned(),
        };
        let summary = format!(
            "If you expected an answer in words: the model gives one if your app offers no tools. With {what}, it is so \
             busy with the tools that it gets this wrong."
        );
        let text = "Let the app offer tools only where a question needs them, or choose a model that can decide by \
                    itself whether it needs one.";
        self.conclude(CauseKind::Tools, summary, advice(FixKind::Request, text, true));
        Ok(true)
    }

    /// The same if the person says that a tool should not have been called. An answer in words is only a guess at what
    /// they want instead, so this comes last.
    pub(super) fn allow_an_answer(&mut self) -> Result<bool, Failure> {
        let is_unwanted_call =
            matches!(&self.lab.mistake, Mistake::Contains(words) if is_tool(&self.chat, words));
        if !is_unwanted_call || !self.may_want_words() {
            return Ok(false);
        }
        let (prompt, orders) = self.orders()?;
        self.make_tools_optional(&prompt, &orders)
    }

    /// The prompt, and what the chat template itself says about tools. Nothing if the bare prompt does not lead to the
    /// mistake.
    fn orders(&self) -> Result<(String, Vec<String>), Failure> {
        let Some((prompt, added)) = self.added_lines()? else { return Ok(Default::default()) };
        if !self.is_wrong_without_api(&prompt)? {
            return Ok(Default::default());
        }
        let mut orders: Vec<_> = added::texts(&prompt, &added).into_iter().map(str::to_owned).collect();
        // What follows a colon belongs to it.
        orders.retain(|text| is_about_tools(text) && !text.ends_with(':'));
        // The longest ones say what to do, and the others only name things.
        orders.sort_by_key(|text| Reverse(text.len()));
        Ok((prompt, orders))
    }

    /// Whether the model also makes the mistake if it gets the prompt without a chat API. Asks only once.
    fn is_wrong_without_api(&self, prompt: &str) -> Result<bool, Failure> {
        if let Some(is_wrong) = self.has_mistake_in_prompt.get() {
            return Ok(is_wrong);
        }
        let Some(is_fine) = self.judge_of_text() else { return Ok(false) };
        let change = "The prompt without a chat API";
        let is_wrong = !self.lab.may_help_with(change, &|seed| self.writes_badly(prompt, seed, &is_fine))?;
        self.has_mistake_in_prompt.set(Some(is_wrong));
        Ok(is_wrong)
    }

    /// Some models take what the chat template says about tools as an order to call one. Adds to one of these `orders`
    /// that the model may also answer. It is no help if the model calls no tools any more, so that is tried as well.
    fn make_tools_optional(&mut self, prompt: &str, orders: &[String]) -> Result<bool, Failure> {
        let Some(is_fine) = self.judge_of_text() else { return Ok(false) };
        let tools: Vec<_> = self.chat.tools.iter().filter_map(tool_name).map(str::to_owned).collect();
        let is_fine: IsFine =
            Box::new(move |text| is_fine(text) && !tools.iter().any(|tool| contains_call(text, tool)));
        let Some((tool, request)) = self.request_for_a_tool()? else { return Ok(false) };
        let calls: IsFine = Box::new({
            let tool = tool.clone();
            move |text| contains_call(text, &tool)
        });
        for order in orders.iter().take(MAX_ORDERS) {
            let corrected = with_permission(order);
            let change = "With one more sentence in the template";
            let fails = |seed: u32| self.writes_badly(&prompt.replace(order, &corrected), seed, &is_fine);
            if !self.lab.may_help_with(change, &fails)? {
                continue;
            }
            let asked = request.replace(order, &corrected);
            let what = format!("Asked to call {tool}, with that sentence");
            let does_not_call = |seed: u32| self.writes_badly(&asked, seed, &calls);
            if !self.lab.may_help_with(&what, &does_not_call)? {
                continue;
            }
            self.say(Progress::Step("counting once more, to be sure"));
            let counts = self.lab.count_with(change, fails)?;
            if !self.judge(change.to_owned(), counts)? {
                continue;
            }
            let template = self.engine.own_template(true);
            self.result.corrected_template = template
                .filter(|template| template.contains(order.as_str()))
                .map(|template| template.replace(order, &corrected));
            let mut fix = if self.result.corrected_template.is_some() {
                self.engine.fix(&Remedy::UseCorrectedTemplate)
            } else {
                advice(
                    FixKind::Template,
                    "Add it behind that line, and start the server with the new template.",
                    true,
                )
            };
            fix.summary = format!(
                "Let the template say that it may answer: \"{}\" With this sentence, the model still called a tool when \
                 it was asked to. {}",
                permission(order),
                fix.summary
            );
            fix.tried = true;
            let mut summary = "If you expected an answer in words: this model takes a line of the chat template as an \
                               order to call a tool, although it needs none here. Your app never sees that line:"
                .to_owned();
            if self.result.corrected_template.is_some() {
                summary += &format!(" \"{}\"", clean(order, QUOTE));
            } else {
                // It can come from another setting of the server, which can be private.
                self.result.quote = Some(clean(order, QUOTE));
            }
            self.conclude(CauseKind::Added, summary, fix);
            return Ok(true);
        }
        Ok(false)
    }

    /// One of the tools, and the prompt for the same conversation if the person asks the model to call it.
    fn request_for_a_tool(&self) -> Result<Option<(String, String)>, Failure> {
        let Some(name) = self.chat.tools.iter().find_map(tool_name) else { return Ok(None) };
        let mut chat = self.chat.clone();
        let Some(message) = parts::question(&chat).and_then(|index| chat.messages.get_mut(index)) else {
            return Ok(None);
        };
        if let Some(content) = message.get_mut("content") {
            *content = format!("Call the tool {name} now. Choose the values for it yourself.").into();
        }
        Ok(self.engine.render(&chat)?.ok().map(|prompt| (name.to_owned(), prompt)))
    }

    /// Leaves out what the chat template says by itself.
    pub(super) fn search_added_text(&mut self) -> Result<bool, Failure> {
        let Some(is_fine) = self.judge_of_text() else { return Ok(false) };
        if self.engine.cannot_render(&self.chat).is_some() {
            return Ok(false);
        }
        let Some((prompt, mut added)) = self.added_lines()? else { return Ok(false) };
        let wants_call = match &self.lab.mistake {
            Mistake::NoTool | Mistake::CallAsText(_) => true,
            Mistake::Lacks(words) => is_tool(&self.chat, words),
            _ => false,
        };
        let count = added.len();
        if !wants_call && !self.chat.tools.is_empty() {
            // Without them the model answers in words, but only because it cannot call a tool any more.
            added.retain(|line| !added::texts(&prompt, &[*line]).into_iter().any(is_about_tools));
        }
        // What the change is called says so if only some of the lines were tried.
        let lines_of_template = if added.len() < count { "lines about other things" } else { "lines" };
        let all = added.len();
        let fails =
            |lines: &[usize], seed: u32| self.writes_badly(&added::without(&prompt, lines), seed, &is_fine);
        let is_gone = |lines: &[usize]| {
            let change = match lines.len() {
                count if count == all => format!("Without the {lines_of_template} that the template adds"),
                count => format!("Without {count} of the {all} {lines_of_template} that the template adds"),
            };
            self.lab.may_help_with(&change, &|seed| fails(lines, seed))
        };
        // The answers to the bare prompt can be better for another reason.
        if !self.is_wrong_without_api(&prompt)? || added.is_empty() {
            return Ok(false);
        }
        if !is_gone(&added)? {
            self.stays_without("the text that the chat template adds");
            return Ok(false);
        }
        let found = minimise(added, MAX_SEARCH, is_gone)?;
        let change = "Without a text that the chat template adds";
        let counts = self.lab.count_with(change, |seed| fails(&found, seed))?;
        if !self.judge(change.to_owned(), counts)? {
            return Ok(false);
        }
        let texts = added::texts(&prompt, &found);
        self.result.quote = Some(clean(&texts.join(" "), QUOTE));
        self.result.corrected_template =
            self.engine.own_template(!self.chat.tools.is_empty()).and_then(|template| {
                texts.iter().try_fold(template.to_owned(), |template, text| {
                    template.contains(text).then(|| template.replace(text, ""))
                })
            });
        let (place, fix) = if self.result.corrected_template.is_some() {
            (
                "chat template on the server",
                Fix { tried: true, ..self.engine.fix(&Remedy::UseCorrectedTemplate) },
            )
        } else {
            let text = "Take this text out of the chat template, or out of the other settings of the model on the \
                        server, such as SYSTEM in a Modelfile.";
            ("server", advice(FixKind::Template, text, false))
        };
        self.conclude(
            CauseKind::Added,
            format!(
                "The {place} puts a text of its own into the conversation, and that leads the model to the mistake. \
                 Your app never sees it."
            ),
            fix,
        );
        Ok(true)
    }
}

fn is_about_tools(text: &str) -> bool {
    let text = text.to_lowercase();
    ["function", "tool"].iter().any(|word| text.contains(word))
}

/// Lets the model answer without a tool, in the words of the template.
fn permission(order: &str) -> String {
    let word = if order.to_lowercase().contains("function") { "function" } else { "tool" };
    format!("If the prompt can be answered without a {word}, answer it in plain words instead.")
}

fn with_permission(order: &str) -> String {
    format!("{order} {}", permission(order))
}

/// The messages with the system prompt that the app sent before it changed the conversation.
fn with_old_rules(chat: &Chat, original: Option<&Original>) -> Vec<Value> {
    let mut messages = chat.messages.clone();
    let old = original.and_then(|original| original.messages.iter().find(|message| is_rules(message)));
    let new = messages.iter_mut().find(|message| is_rules(message));
    if let Some((new, old)) = new.zip(old) {
        new.clone_from(old);
    }
    messages
}

fn has_digit(words: &str) -> bool {
    words.contains(|letter: char| letter.is_ascii_digit())
}

/// Whether the definition of a tool allows only some numbers.
fn limits_numbers(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(name, value)| match name.as_str() {
            "minimum" | "maximum" => value.is_number(),
            "enum" => value.as_array().is_some_and(|list| list.iter().any(|one| has_digit(&one.to_string()))),
            _ => limits_numbers(value),
        }),
        Value::Array(items) => items.iter().any(limits_numbers),
        _ => false,
    }
}

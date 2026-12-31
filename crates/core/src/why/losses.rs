//! Parts of a request that never reached the model, and other ways to deliver them.

use std::rc::Rc;

use super::lab::Lab;
use super::parts::{self, joined, with_other_words};
use super::shortened::Shortened;
use super::shortfall;
use super::{CauseKind, Progress};
use serde_json::{Value, json};

use crate::account::{
    Account, Fate, Part, Role, account, can_be_longer, helps, lost, missing_details,
    repeat_in_tool_descriptions,
};
use crate::checks::into_first_user_message;
use crate::count::{Count, Counter};
use crate::engine::{Answer, Chat, Engine, Overflow, Remedy};
use crate::http::{Failure, Transport};
use crate::report::{Fix, FixKind};
use crate::session::{Turn, has_images, is_rules, role, text_of};
use crate::text::{clean, group, mentions};
use crate::tools::{unusual_field, with_usual_field};

/// How to find out what the model receives.
pub(crate) enum Sight<'a> {
    /// The server shows the prompt, but may shorten it afterwards.
    Prompt(&'a dyn Engine, Option<Shortened>),
    /// The server only says how long the prompt was. If it also shows a prompt, the model gets another one.
    Length(Counter<'a>, Option<&'a dyn Engine>),
}

impl<'a> Sight<'a> {
    /// Nothing if the server tells neither.
    pub fn of(
        engine: &'a dyn Engine,
        transport: &'a dyn Transport,
        turn: &Turn,
        progress: &'a dyn Fn(Progress),
    ) -> Result<Option<Self>, Failure> {
        let chat = turn.chat();
        let Some(dialect) = turn.dialect() else { return Ok(None) };
        let lab = Lab::new(transport, turn, dialect, 1, progress);
        let shows = engine.cannot_render(&chat).is_none();
        if shows && may_cut(engine) {
            let answer = lab.shortest_answer(&chat)?;
            // The prompt that the server shows would be shortened, and nobody gets it.
            if answer.refusal.is_some() {
                return Ok(None);
            }
            let got = answer.prompt_tokens;
            let shortened = got.map(|got| Shortened::find(engine, &chat, got)).transpose()?.flatten();
            return Ok(Some(Self::Prompt(engine, shortened)));
        }
        // A program in front of the server can change the request and leave alone the one that shows the prompt.
        if shows && added_tokens(engine, &lab, &chat)?.is_none() {
            return Ok(Some(Self::Prompt(engine, None)));
        }
        let lab = Rc::new(lab);
        let count = || -> Count<'a> {
            let lab = Rc::clone(&lab);
            Box::new(move |chat| lab.prompt_tokens(chat))
        };
        let missing = if shows { missing_by_length(engine, &lab, &chat, &count)? } else { None };
        let counter = match missing {
            Some(counter) => Some(counter),
            None => Counter::new(&chat, count())?,
        };
        Ok(match counter {
            Some(counter) => Some(Self::Length(counter, shows.then_some(engine))),
            None => shows.then_some(Self::Prompt(engine, None)),
        })
    }

    /// Whether the number of tokens shows that a program in between changes the request.
    pub fn is_changed(&self) -> bool {
        matches!(self, Self::Length(_, Some(_)))
    }

    /// Whether these words of the conversation get to the model as they are. Nothing if they are not in it.
    pub fn shows(&self, chat: &Chat, words: &str) -> Result<Option<bool>, Failure> {
        // Between two letters, so that a filter still takes it for the same kind of text.
        let place = words.char_indices().zip(words.chars().skip(1)).find_map(|((at, one), next)| {
            (one.is_ascii_alphanumeric() && next.is_ascii_alphanumeric()).then_some(at + 1)
        });
        let Some((start, end)) = place.and_then(|place| words.split_at_checked(place)) else {
            return Ok(None);
        };
        let longer = with_other_words(chat, words, &format!("{start}{INSIDE}{end}"));
        if longer.messages == chat.messages {
            return Ok(None);
        }
        Ok(match self {
            Self::Prompt(engine, cut) => received(*engine, cut.as_ref(), &longer)?
                .ok()
                .map(|prompt| prompt.to_lowercase().contains(INSIDE)),
            Self::Length(counter, _) => counter.grows(chat, &longer)?,
        })
    }

    fn account(&self, chat: &Chat) -> Result<Option<Account>, Failure> {
        match self {
            Self::Prompt(engine, cut) => {
                Ok(account(chat, &|chat| received(*engine, cut.as_ref(), chat))?.ok())
            }
            Self::Length(counter, _) => counter.account(chat),
        }
    }
}

/// For a request of which some messages or tools are missing, and nothing else is changed.
fn missing_by_length<'a>(
    engine: &dyn Engine,
    lab: &Lab,
    chat: &Chat,
    count: &dyn Fn() -> Count<'a>,
) -> Result<Option<Counter<'a>>, Failure> {
    let Some(added) = added_tokens(engine, lab, chat)?.filter(|added| *added < 0) else { return Ok(None) };
    let size: Count = Box::new(|chat| match engine.render(chat)? {
        Ok(prompt) => engine.count(&prompt),
        Err(_) => Ok(None),
    });
    let Some(all) = size(chat)? else { return Ok(None) };
    let missing = added.unsigned_abs();
    let weights = shortfall::Weights::of(&size, chat, all)?;
    // Several can have the same length, but only what is missing can get longer without a longer prompt.
    for gone in shortfall::find(&size, &weights, chat, all, missing)? {
        let counter = Counter::with_missing(chat, count(), &|part| gone.has(part), None, &size)?;
        if counter.is_some() {
            return Ok(counter);
        }
    }
    for gone in shortfall::likely(&weights, chat, all, missing) {
        let is_beside = |part: &Part| gone.is_beside(part);
        let counter = Counter::with_missing(chat, count(), &|part| gone.has(part), Some(&is_beside), &size)?;
        if counter.is_some() {
            return Ok(counter);
        }
    }
    Ok(None)
}

/// Whether the server shortens prompts after it has built them.
fn may_cut(engine: &dyn Engine) -> bool {
    engine.context().is_ok_and(|context| context.overflow == Overflow::DropsOldest)
}

/// How many tokens the model gets in addition to the prompt that the server builds from this request, or how many fewer.
/// Nothing if it is the same number, or if that cannot be told.
pub(crate) fn added_tokens(engine: &dyn Engine, lab: &Lab, chat: &Chat) -> Result<Option<i64>, Failure> {
    /// Servers add marks of their own at the start.
    const MOST_MARKS: i64 = 4;
    let Some(added) = difference_in_tokens(engine, lab, chat)?.filter(|added| *added != 0) else {
        return Ok(None);
    };
    if added.abs() > MOST_MARKS {
        return Ok(Some(added));
    }
    // The same marks are there if nothing is said.
    let messages = vec![json!({"role": "user", "content": "Hi"})];
    let nothing = Chat { messages, tools: Vec::new(), ..chat.clone() };
    let marks = difference_in_tokens(engine, lab, &nothing)?;
    Ok(marks.map(|marks| added - marks).filter(|added| *added != 0))
}

/// The same, however small the difference is. Nothing only if it cannot be told.
pub(crate) fn difference_in_tokens(
    engine: &dyn Engine,
    lab: &Lab,
    chat: &Chat,
) -> Result<Option<i64>, Failure> {
    // The tokens of an image are not in the prompt that the server shows.
    if has_images(&chat.messages) || may_cut(engine) || engine.cannot_render(chat).is_some() {
        return Ok(None);
    }
    let Ok(prompt) = engine.render(chat)? else { return Ok(None) };
    let Some(shown) = engine.count(&prompt)? else { return Ok(None) };
    let Some(got) = lab.prompt_tokens(chat)? else { return Ok(None) };
    Ok(Some(i64::try_from(got).unwrap_or(i64::MAX).saturating_sub_unsigned(shown)))
}

/// The prompt as the model gets it.
fn received(
    engine: &dyn Engine,
    shortened: Option<&Shortened>,
    chat: &Chat,
) -> Result<Answer<String>, Failure> {
    let prompt = engine.render(chat)?;
    Ok(match shortened {
        Some(shortened) => prompt.map(|prompt| shortened.apply(chat, prompt)),
        None => prompt,
    })
}

/// Many tokens for every model.
const INSIDE: &str = "qzvjxwkqpzgvbfxqkjzwvhqx";

#[derive(Clone)]
pub(crate) struct Losses<'a> {
    sight: Rc<Sight<'a>>,
    account: Account,
    /// Positions in the account.
    lost: Vec<usize>,
    details: Vec<usize>,
    /// Those that the server itself would have passed on.
    lost_before: Vec<usize>,
    messages: usize,
    tools: usize,
}

/// What became of the parts of a request.
pub(crate) enum Arrival<'a> {
    Lost(Losses<'a>),
    All,
    /// Nothing is known to be lost, but not every part could be followed.
    Unknown,
}

/// A variation of the request with which everything arrives.
pub(crate) struct Delivery {
    pub chat: Chat,
    pub change: String,
    pub kind: CauseKind,
    pub fix: Fix,
    /// A chat template that does the same for every app.
    pub template: Option<String>,
    /// Says more than the list of what is missing.
    pub summary: Option<String>,
}

impl Delivery {
    /// For an app that sends the arguments of its tools as `field`.
    pub fn in_usual_field(chat: &Chat, field: &str) -> Self {
        Self {
            chat: with_usual_field(chat),
            change: "With the arguments of the tools where the server looks for them".to_owned(),
            kind: CauseKind::NeverArrived,
            fix: Fix {
                kind: FixKind::Request,
                summary: "In the app, send the arguments of each tool as \"parameters\". If you cannot change it, look \
                          in its settings for another kind of API."
                    .to_owned(),
                command: None,
                needs_restart: false,
                tried: true,
            },
            template: None,
            summary: Some(format!(
                "The model never learned which arguments the tools take. Your app sends them as \"{}\", which belongs \
                 to another API, and the server ignores that without telling your app.",
                clean(field, 60)
            )),
        }
    }
}

/// Goes in front of a chat template that loses the system prompt.
const MOVE_SYSTEM_PROMPT: &str = "\
{#- Puts the system prompt at the start of the first user message, because the rest of this template loses it. #}
{%- if messages | length > 1 and messages[0].role == 'system' and messages[1].role == 'user'
    and messages[0].content is string and messages[1].content is string %}
    {%- set merged = {'role': 'user', 'content': messages[0].content + '\\n\\n' + messages[1].content} %}
    {%- set messages = [merged] + messages[2:] %}
{%- endif %}
";

impl<'a> Losses<'a> {
    pub fn find(sight: Sight<'a>, chat: &Chat) -> Result<Arrival<'a>, Failure> {
        let Some(account) = sight.account(chat)? else { return Ok(Arrival::Unknown) };
        let details = missing_details(chat, &account);
        // Models are often trained without what an earlier answer said next to a tool call.
        let lost: Vec<_> = lost(&account, |part| part.tool.is_none() && part.role != Role::Remark)
            .into_iter()
            .chain(details.iter().copied())
            .collect();
        if lost.is_empty() {
            let is_checked = |part: &Part| {
                part.is_said() || (part.role == Role::ToolArguments && can_be_longer(chat, part))
            };
            let is_unclear = |(part, fate): &(Part, Fate)| *fate != Fate::Arrived && is_checked(part);
            let last = chat.messages.len().checked_sub(1);
            let is_silent = |(part, _): &(Part, Fate)| {
                part.role == Role::ToolArguments && part.message() == last && !can_be_longer(chat, part)
            };
            let is_unknown = account.iter().any(|entry| is_unclear(entry) || is_silent(entry));
            return Ok(if is_unknown { Arrival::Unknown } else { Arrival::All });
        }
        let mut lost_before = Vec::new();
        if let Sight::Length(_, Some(engine)) = &sight
            && let Ok(shown) = crate::account::account(chat, &|chat| engine.render(chat))?
        {
            let arrives = |index: &usize| shown.get(*index).is_some_and(|(_, fate)| *fate == Fate::Arrived);
            lost_before = lost.iter().copied().filter(arrives).collect();
        }
        Ok(Arrival::Lost(Self {
            lost_before,
            sight: Rc::new(sight),
            account,
            lost,
            details,
            messages: chat.messages.len(),
            tools: chat.tools.len(),
        }))
    }

    /// Only the texts that got lost from messages that consist of several. Nothing if there are none.
    pub fn of_pieces(&self) -> Option<Self> {
        let is_piece =
            |index: &usize| self.account.get(*index).is_some_and(|(part, _)| self.is_one_of_several(part));
        let lost: Vec<_> = self.lost.iter().copied().filter(is_piece).collect();
        (!lost.is_empty()).then(|| Self { lost, details: Vec::new(), ..self.clone() })
    }

    /// What is missing apart from what `other` says.
    pub fn except(&self, other: &Self) -> Option<Self> {
        let without = |all: &[usize]| -> Vec<usize> {
            all.iter().copied().filter(|index| !other.lost.contains(index)).collect()
        };
        let (lost, details) = (without(&self.lost), without(&self.details));
        (!lost.is_empty()).then(|| Self { lost, details, ..self.clone() })
    }

    /// Whether another text of the same message arrived.
    fn is_one_of_several(&self, part: &Part) -> bool {
        part.piece().is_some()
            && self.account.iter().any(|(other, fate)| {
                other.piece().is_some() && other.message() == part.message() && *fate == Fate::Arrived
            })
    }

    /// Whether a program between the app and the server lost it.
    fn is_lost_before(&self) -> bool {
        let is_tool = |index: &&usize| self.account.get(**index).is_some_and(|(part, _)| part.tool.is_some());
        let (tools, texts): (Vec<&usize>, Vec<_>) = self.lost.iter().partition(is_tool);
        let is_before = |index: &&usize| self.lost_before.contains(*index);
        // The server can show a tool and still leave out some of its details.
        texts.iter().all(is_before) && (tools.is_empty() || tools.iter().any(is_before))
    }

    /// Whether these words are in a text that got lost, and in none that arrived.
    pub fn has_words(&self, chat: &Chat, words: &str) -> bool {
        let texts = |wanted: &dyn Fn(Fate) -> bool| {
            let parts = self.account.iter().filter(|(part, fate)| part.tool.is_none() && wanted(*fate));
            let mut texts = parts.filter_map(|(part, _)| part.text_in(chat));
            texts.any(|text| mentions(&text, words))
        };
        texts(&|fate| fate == Fate::Lost) && !texts(&|fate| fate != Fate::Lost)
    }

    /// The beginning of what is missing, for the person who asked.
    pub fn quote(&self, chat: &Chat) -> Option<String> {
        self.lost_parts().find_map(|part| Some(clean(&part.text_in(chat)?, 160)))
    }

    fn lost_parts(&self) -> impl Iterator<Item = &Part> {
        self.lost.iter().filter_map(|index| self.account.get(*index)).map(|(part, _)| part)
    }

    /// Whether a text of this message got to the model.
    fn has_arrived_text(&self, message: usize) -> bool {
        let is_text = |part: &Part| part.message() == Some(message) && part.is_said();
        self.account.iter().any(|(part, fate)| is_text(part) && *fate != Fate::Lost)
    }

    /// Positions of tools of which nothing arrived.
    pub fn lost_tools(&self) -> Vec<usize> {
        let is_lost = |tool: usize| {
            let mut parts = self.account.iter().filter(|(part, _)| part.tool == Some(tool)).peekable();
            parts.peek().is_some() && parts.all(|(_, fate)| *fate == Fate::Lost)
        };
        (0..self.tools).filter(|tool| is_lost(*tool)).collect()
    }

    /// One or two sentences on what is missing.
    pub fn describe(&self, chat: &Chat) -> String {
        let mut names = Vec::new();
        let question = parts::question(chat);
        let (pieces, whole): (Vec<_>, Vec<_>) =
            self.lost_parts().partition(|part| self.is_one_of_several(part));
        if whole.iter().any(|part| part.role == Role::User && part.message() == question) {
            names.push("your question".to_owned());
        }
        for (index, piece) in pieces.iter().filter_map(|part| Some((part.message()?, part.piece()?))) {
            let all = chat.messages.get(index).and_then(|message| message.get("content")?.as_array());
            names.push(format!(
                "part {} of {} of {}",
                piece + 1,
                all.map_or(0, Vec::len),
                parts::name_of_message(chat, index)
            ));
        }
        let rules = whole.iter().filter(|part| part.role == Role::System).map(|part| part.message());
        let rules: Vec<_> = rules.collect();
        // Some templates take instructions only from the first message.
        let later: Vec<_> = rules.iter().flatten().filter(|message| **message > 0).collect();
        if rules.iter().any(|message| message.is_none_or(|message| message == 0)) {
            names.push("your system prompt".to_owned());
        }
        if let Some(first) = later.first() {
            names.push(format!("message {} of {}, a later system prompt,", *first + 1, self.messages));
        }
        let said = whole.iter().filter(|part| part.is_said() && part.role != Role::System);
        let mut messages: Vec<usize> = said.filter_map(|part| part.message()).collect();
        let calls = whole.iter().filter(|part| part.role == Role::ToolArguments);
        let mut calls: Vec<usize> = calls.filter_map(|part| part.message()).collect();
        calls.dedup();
        calls.retain(|message| !messages.contains(message));
        messages.dedup();
        messages.retain(|message| Some(*message) != question);
        // Messages that stand together are easier to read about if those with nothing but a call are not told apart.
        let mut together: Vec<usize> = messages.iter().chain(&calls).copied().collect();
        together.sort_unstable();
        if !messages.is_empty()
            && calls.iter().all(|call| !self.has_arrived_text(*call))
            && together.windows(2).all(|pair| matches!(pair, [one, next] if one + 1 == *next))
        {
            messages = together;
            calls.clear();
        }
        match messages.as_slice() {
            [] => {}
            [one] => names.push(format!("message {} of {}", one + 1, self.messages)),
            [first, .., last] if last - first + 1 == messages.len() => {
                names.push(format!("messages {} to {} of {}", first + 1, last + 1, self.messages));
            }
            many => names.push(format!("{} of {} messages", many.len(), self.messages)),
        }
        match calls.as_slice() {
            [] => {}
            [one] => names.push(format!("the tool call in message {} of {}", one + 1, self.messages)),
            many => names.push(format!("the tool calls in {} of {} messages", many.len(), self.messages)),
        }
        let tools = self.lost_tools();
        match tools.len() {
            0 => {}
            all if all == self.tools && all == 1 => names.push("the tool".to_owned()),
            2 if self.tools == 2 => names.push("both tools".to_owned()),
            all if all == self.tools => names.push(format!("all {all} tools")),
            some => names.push(format!("{some} of {} tools", self.tools)),
        }
        let is_partial = |index: &&usize| {
            self.account
                .get(**index)
                .and_then(|(part, _)| part.tool)
                .is_some_and(|tool| !tools.contains(&tool))
        };
        let details = self.details.iter().filter(is_partial).count();
        if details > 0 {
            let of = if details == 1 { "part" } else { "parts" };
            names.push(format!("{details} {of} of the tool definitions"));
        }
        let mut text = joined(&names);
        if let Some(first) = text.get(..1).map(str::to_uppercase) {
            text.replace_range(..1, &first);
        }
        let reason = match &*self.sight {
            Sight::Prompt(_, Some(cut)) => format!(
                "The conversation is too long for the context of {} tokens. The server kept only the last {} of about \
                 {} tokens, and did not tell your app.",
                group(cut.context),
                group(cut.got),
                group(cut.all / 100 * 100)
            ),
            _ if self.is_lost_before() => {
                "A program between your app and the model server leaves this out without telling your app."
                    .to_owned()
            }
            _ => "The server accepted the request and left this out without telling your app.".to_owned(),
        };
        let reason = self.dropped_at(chat).map_or(reason, |context| {
            format!(
                "The conversation is too long for the context of {} tokens. The server dropped its oldest messages, and did \
                 not tell your app.",
                group(context)
            )
        });
        format!("{text} never reached the model. {reason}")
    }

    /// The context of a server that drops the oldest messages, if exactly these are missing and all of them surely do not
    /// fit into it.
    fn dropped_at(&self, chat: &Chat) -> Option<u64> {
        /// Hardly any text has more letters for one token.
        const MANY_LETTERS: usize = 5;
        let Sight::Prompt(engine, None) = &*self.sight else { return None };
        let context = engine.context().ok().filter(|context| context.overflow == Overflow::DropsOldest)?;
        let limit = chat.own_context().unwrap_or(context.per_slot);
        let letters: usize = chat.messages.iter().filter_map(text_of).map(|text| text.len()).sum();
        let mut lost: Vec<usize> = self.lost_parts().map(Part::message).collect::<Option<_>>()?;
        lost.dedup();
        let oldest = chat.messages.iter().position(|message| !is_rules(message))?;
        let is_oldest = lost.first() == Some(&oldest)
            && lost.windows(2).all(|pair| matches!(pair, [one, next] if *next <= one + 2))
            && lost.last().is_some_and(|last| last + 1 < chat.messages.len());
        (is_oldest && (letters / MANY_LETTERS) as u64 > limit).then_some(limit)
    }

    /// The cause, if there is no way to deliver what is missing.
    pub fn kind(&self, chat: &Chat) -> CauseKind {
        match *self.sight {
            Sight::Prompt(_, Some(_)) => CauseKind::ContextFull,
            _ if self.dropped_at(chat).is_some() => CauseKind::ContextFull,
            _ => CauseKind::NeverArrived,
        }
    }

    /// What to do if no other way to send the request helps.
    pub fn advice(&self, engine: &dyn Engine, chat: &Chat) -> Fix {
        match engine.context() {
            Ok(context) if self.kind(chat) == CauseKind::ContextFull => {
                engine.fix(&Remedy::RaiseContext { needed: estimated_tokens(chat), context })
            }
            _ if self.is_lost_before() => Fix {
                kind: FixKind::Option,
                summary: "Something between your app and the model server changes the request. Look at its settings, or \
                          connect the app to the server itself."
                    .to_owned(),
                command: None,
                needs_restart: false,
                tried: false,
            },
            _ => engine.fix(&Remedy::CorrectTemplate),
        }
    }

    /// The first message that got lost and has a role that is not in the API, with the name of the role.
    fn unknown_role(&self, chat: &Chat) -> Option<(usize, String)> {
        let index = self.lost_parts().find(|part| part.role == Role::Other)?.message()?;
        Some((index, clean(role(chat.messages.get(index)?), 40)))
    }

    fn has_lost_last_call(&self, chat: &Chat) -> bool {
        let last = chat.messages.len().checked_sub(1);
        self.lost_parts().any(|part| part.role == Role::ToolArguments && part.message() == last)
    }

    /// What the missing messages say.
    pub fn texts(&self, chat: &Chat) -> Vec<String> {
        let mut messages: Vec<_> = self.lost_parts().filter_map(Part::message).collect();
        messages.dedup();
        messages.iter().filter_map(|index| text_of(chat.messages.get(*index)?)).collect()
    }

    /// Looks for a change that brings back everything that is missing.
    pub fn delivery(&self, engine: &dyn Engine, chat: &Chat) -> Result<Option<Delivery>, Failure> {
        let works = |remedy: &dyn Fn(&Chat) -> Chat| match &*self.sight {
            Sight::Prompt(engine, cut) => {
                let render = |chat: &Chat| received(*engine, cut.as_ref(), chat);
                helps(chat, &self.account, &self.lost, remedy, &render)
            }
            Sight::Length(counter, _) => counter.helps(chat, &self.account, &self.lost, remedy),
        };
        let request = |summary: &str, otherwise: &str| Fix {
            kind: FixKind::Request,
            summary: format!("{summary} {otherwise}").trim_end().to_owned(),
            command: None,
            needs_restart: false,
            tried: true,
        };
        if self.lost_parts().any(|part| part.piece().is_some()) && works(&in_one_piece)? {
            let otherwise = if self.is_lost_before() {
                "If you cannot change the app, look at the settings of the program between it and the model server, or \
                 connect the app to the server itself."
            } else {
                "If you cannot change the app, correct the chat template."
            };
            return Ok(Some(Delivery {
                chat: in_one_piece(chat),
                change: "With the parts of each message joined into one text".to_owned(),
                kind: CauseKind::NeverArrived,
                fix: request("In the app, send the content of each message as one text.", otherwise),
                template: None,
                summary: None,
            }));
        }
        if let Some(other) = self.unknown_role(chat)
            && works(&with_known_roles)?
        {
            let (index, name) = other;
            return Ok(Some(Delivery {
                chat: with_known_roles(chat),
                change: format!("With the role user in place of {name}"),
                kind: CauseKind::NeverArrived,
                fix: request(
                    &format!("In the app, send this message with the role user in place of {name}."),
                    if self.is_lost_before() {
                        "If you cannot change the app, look at the settings of the program between it and the model server."
                    } else {
                        "If you cannot change the app, let the chat template write messages with this role as well."
                    },
                ),
                template: None,
                summary: Some(format!(
                    "Message {} of {} never reached the model. It has the role {name}, which {} does not know and leaves out \
                     without telling your app.",
                    index + 1,
                    self.messages,
                    if self.is_lost_before() {
                        "a program between your app and the server"
                    } else {
                        "the chat template"
                    }
                )),
            }));
        }
        if self.has_lost_last_call(chat) && works(&with_result_of_last_call)? {
            return Ok(Some(Delivery {
                chat: with_result_of_last_call(chat),
                change: "With a result after the tool call in the last message".to_owned(),
                kind: CauseKind::NeverArrived,
                fix: request(
                    "The conversation ends with a call of the model. Some servers and programs in front of them take that for \
                     the beginning of an answer that is to go on, and keep only its text. In the app, send the result of the \
                     call as the next message.",
                    if self.is_lost_before() {
                        "If you cannot change the app, look at the settings of the program between it and the model server."
                    } else {
                        "If you cannot change the app, update the server or switch this off, in llama-server with \
                         --no-prefill-assistant."
                    },
                ),
                template: None,
                summary: None,
            }));
        }
        // Only the instructions and the tools can get there in another place.
        let has_other_place = |part: &Part| part.role == Role::System || part.tool.is_some();
        if self.lost_parts().any(has_other_place) && works(&into_first_user_message)? {
            let has_tools = !chat.tools.is_empty();
            let otherwise = if engine.own_template(has_tools).is_some_and(has_no_place_for_system) {
                "If you cannot change the app, add {{ .System }} to the TEMPLATE in the model's Modelfile, which has no \
                 place for it, and create the model again."
            } else {
                "If you cannot change the app, use another model or correct the chat template."
            };
            let template = engine.template(has_tools);
            let template = template.map(|template| format!("{MOVE_SYSTEM_PROMPT}{template}"));
            return Ok(Some(Delivery {
                chat: into_first_user_message(chat),
                change: if self.lost_tools().is_empty() {
                    "With the system prompt at the start of the first user message".to_owned()
                } else {
                    "With the system prompt at the start of the first user message, which lets the tools arrive too"
                        .to_owned()
                },
                kind: CauseKind::NeverArrived,
                fix: request(
                    "In the app, put the text of the system prompt at the start of the first user message.",
                    otherwise,
                ),
                template,
                summary: None,
            }));
        }
        if let Some(field) = unusual_field(chat)
            && works(&with_usual_field)?
        {
            return Ok(Some(Delivery::in_usual_field(chat, field)));
        }
        let details = |chat: &Chat| repeat_in_tool_descriptions(chat, &self.details);
        if !self.details.is_empty() && works(&details)? {
            return Ok(Some(Delivery {
                chat: details(chat),
                change: "With the missing details in the descriptions of the tools".to_owned(),
                kind: CauseKind::NeverArrived,
                fix: request("In the app, repeat the missing details in the description of each tool.", ""),
                template: None,
                summary: None,
            }));
        }
        let Ok(context) = engine.context() else { return Ok(None) };
        if context.overflow != Overflow::DropsOldest {
            return Ok(None);
        }
        let limit = context.trained.unwrap_or(u64::MAX);
        let present = chat.own_context().unwrap_or(context.per_slot);
        let mut needed = estimated_tokens(chat).max(present * 2);
        loop {
            needed = needed.checked_next_power_of_two().unwrap_or(limit).min(limit);
            let larger = |chat: &Chat| Chat { context: Some(needed), ..chat.clone() };
            if works(&larger)? {
                let mut fix = engine.fix(&Remedy::RaiseContext { needed, context });
                fix.tried = true;
                return Ok(Some(Delivery {
                    chat: larger(chat),
                    change: format!("With a context of {needed} instead of {present} tokens"),
                    kind: CauseKind::ContextFull,
                    fix,
                    template: None,
                    summary: None,
                }));
            }
            if needed >= limit || needed > estimated_tokens(chat) * 4 {
                return Ok(None);
            }
            needed *= 2;
        }
    }
}

/// The request with every message that has a role of its own as one of the user.
fn with_known_roles(chat: &Chat) -> Chat {
    const KNOWN: [&str; 6] = ["system", "developer", "user", "assistant", "tool", "function"];
    let mut chat = chat.clone();
    for message in chat.messages.iter_mut().filter(|message| !KNOWN.contains(&role(message))) {
        if let Some(fields) = message.as_object_mut() {
            fields.insert("role".to_owned(), "user".into());
        }
    }
    chat
}

/// The request with a short result for each call of the last message.
fn with_result_of_last_call(chat: &Chat) -> Chat {
    let mut chat = chat.clone();
    let calls = chat.messages.last().and_then(|message| message.get("tool_calls")?.as_array().cloned());
    chat.messages.extend(
        calls
            .into_iter()
            .flatten()
            .map(|call| json!({"role": "tool", "tool_call_id": call.get("id"), "content": "Done."})),
    );
    chat
}

/// The request with every message that consists only of texts as one text.
fn in_one_piece(chat: &Chat) -> Chat {
    let mut chat = chat.clone();
    for message in &mut chat.messages {
        if message.get("content").is_some_and(Value::is_array)
            && let Some(text) = text_of(message)
        {
            parts::set_text(message, &text);
        }
    }
    chat
}

/// The request with these texts in front of the last thing the user said.
pub(crate) fn into_last_message(chat: &Chat, texts: &[String]) -> Option<Chat> {
    let mut chat = chat.clone();
    let last = chat.messages.iter_mut().rfind(|message| role(message) == "user")?;
    let text = text_of(last)?;
    let texts = texts.iter().map(String::as_str).chain([text.as_str()]).collect::<Vec<_>>();
    parts::set_text(last, &texts.join("\n\n"));
    (texts.len() > 1).then_some(chat)
}

/// A rough number, on the safe side for English and code.
fn estimated_tokens(chat: &Chat) -> u64 {
    let texts = chat.messages.iter().chain(&chat.tools).map(|value| value.to_string().len() as u64);
    texts.sum::<u64>() / 3 + 1024
}

/// Whether a template in the language of Ollama never writes the system prompt.
fn has_no_place_for_system(template: &str) -> bool {
    let is_go = [".Prompt", ".Messages"].iter().any(|name| template.contains(name));
    let writes_all_roles = [".Role }}", ".Role}}", ".Role -}}"].iter().any(|end| template.contains(end));
    is_go && !writes_all_roles && !template.contains(".System") && !template.contains("\"system\"")
}

#[cfg(test)]
mod tests {
    use super::has_no_place_for_system;

    #[test]
    fn sees_that_a_template_never_writes_the_system_prompt() {
        for (template, expected) in [
            ("{{ .System }}\n{{ .Prompt }}", false),
            ("{{ range .Messages }}<|im_start|>{{ .Role }}\n{{ .Content }}{{ end }}", false),
            ("{{ range .Messages }}{{ if eq .Role \"system\" }}{{ .Content }}{{ end }}{{ end }}", false),
            ("{{ range .Messages }}{{ if eq .Role \"user\" }}{{ .Content }}{{ end }}{{ end }}", true),
            ("<|user|>{{ .Prompt }}", true),
            ("{% for message in messages %}{{ message['content'] }}{% endfor %}", false),
        ] {
            assert_eq!(has_no_place_for_system(template), expected, "{template}");
        }
    }
}

//! Parts of a request that never reached the model, and other ways to deliver them.

use super::lab::Lab;
use super::parts::{self, joined, with_other_words};
use super::shortened::Shortened;
use super::{CauseKind, Progress};
use crate::account::{
    Account, Fate, Part, Role, account, helps, lost, missing_details, repeat_in_tool_descriptions,
};
use crate::checks::into_first_user_message;
use crate::count::Counter;
use crate::engine::{Answer, Chat, Engine, Overflow, Remedy};
use crate::http::{Failure, Transport};
use crate::report::{Fix, FixKind};
use crate::session::{Turn, has_images, role, text_of};
use crate::text::{clean, group};
use crate::tools::{unusual_field, with_usual_field};

/// How to find out what the model receives.
pub(crate) enum Sight<'a> {
    /// The server shows the prompt, but may shorten it afterwards.
    Prompt(&'a dyn Engine, Option<Shortened>),
    /// The server only says how long the prompt was.
    Length(Counter<'a>),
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
        let counter = Counter::new(&chat, Box::new(move |chat| lab.prompt_tokens(chat)))?;
        Ok(match counter {
            Some(counter) => Some(Self::Length(counter)),
            None => shows.then_some(Self::Prompt(engine, None)),
        })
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
            Self::Length(counter) => counter.grows(chat, &longer)?,
        })
    }

    fn account(&self, chat: &Chat) -> Result<Option<Account>, Failure> {
        match self {
            Self::Prompt(engine, cut) => {
                Ok(account(chat, &|chat| received(*engine, cut.as_ref(), chat))?.ok())
            }
            Self::Length(counter) => counter.account(chat),
        }
    }
}

/// Whether the server shortens prompts after it has built them.
fn may_cut(engine: &dyn Engine) -> bool {
    engine.context().is_ok_and(|context| context.overflow == Overflow::DropsOldest)
}

/// How many tokens the model gets in addition to the prompt that the server builds from this request, or how many fewer.
/// Nothing if it is the same number, or if that cannot be told.
pub(crate) fn added_tokens(engine: &dyn Engine, lab: &Lab, chat: &Chat) -> Result<Option<i64>, Failure> {
    // Servers add marks of their own at the start.
    const TOLERANCE: i64 = 4;
    Ok(difference_in_tokens(engine, lab, chat)?.filter(|added| added.abs() > TOLERANCE))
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

pub(crate) struct Losses<'a> {
    sight: Sight<'a>,
    account: Account,
    /// Positions in the account.
    lost: Vec<usize>,
    details: Vec<usize>,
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
            let is_unclear = |(part, fate): &(Part, Fate)| *fate != Fate::Arrived && part.is_said();
            return Ok(if account.iter().any(is_unclear) { Arrival::Unknown } else { Arrival::All });
        }
        Ok(Arrival::Lost(Self {
            sight,
            account,
            lost,
            details,
            messages: chat.messages.len(),
            tools: chat.tools.len(),
        }))
    }

    fn lost_parts(&self) -> impl Iterator<Item = &Part> {
        self.lost.iter().filter_map(|index| self.account.get(*index)).map(|(part, _)| part)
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
        if self.lost_parts().any(|part| part.role == Role::User && part.message() == question) {
            names.push("your question".to_owned());
        }
        let rules = self.lost_parts().filter(|part| part.role == Role::System).map(Part::message);
        let rules: Vec<_> = rules.collect();
        // Some templates take instructions only from the first message.
        let later: Vec<_> = rules.iter().flatten().filter(|message| **message > 0).collect();
        if rules.iter().any(|message| message.is_none_or(|message| message == 0)) {
            names.push("your system prompt".to_owned());
        }
        if let Some(first) = later.first() {
            names.push(format!("message {} of {}, a later system prompt,", *first + 1, self.messages));
        }
        let mut messages: Vec<usize> =
            self.lost_parts().filter(|part| part.role != Role::System).filter_map(Part::message).collect();
        messages.dedup();
        messages.retain(|message| Some(*message) != question);
        match messages.as_slice() {
            [] => {}
            [one] => names.push(format!("message {} of {}", one + 1, self.messages)),
            [first, .., last] if last - first + 1 == messages.len() => {
                names.push(format!("messages {} to {} of {}", first + 1, last + 1, self.messages));
            }
            many => names.push(format!("{} of {} messages", many.len(), self.messages)),
        }
        let tools = self.lost_tools();
        match tools.len() {
            0 => {}
            all if all == self.tools && all == 1 => names.push("the tool".to_owned()),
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
        let reason = match &self.sight {
            Sight::Prompt(_, Some(cut)) => format!(
                "The conversation is too long for the context of {} tokens. The server kept only the last {} of about \
                 {} tokens, and did not tell your app.",
                group(cut.context),
                group(cut.got),
                group(cut.all / 100 * 100)
            ),
            _ => "The server accepted the request and left this out without telling your app.".to_owned(),
        };
        format!("{text} never reached the model. {reason}")
    }

    /// The cause, if there is no way to deliver what is missing.
    pub fn kind(&self) -> CauseKind {
        match self.sight {
            Sight::Prompt(_, Some(_)) => CauseKind::ContextFull,
            _ => CauseKind::NeverArrived,
        }
    }

    /// What to do if no other way to send the request helps.
    pub fn advice(&self, engine: &dyn Engine, chat: &Chat) -> Fix {
        match engine.context() {
            Ok(context) if self.kind() == CauseKind::ContextFull => {
                engine.fix(&Remedy::RaiseContext { needed: estimated_tokens(chat), context })
            }
            // The server itself would have shown that it leaves something out.
            _ if matches!(self.sight, Sight::Length(_)) && engine.cannot_render(chat).is_none() => Fix {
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

    /// What the missing messages say.
    pub fn texts(&self, chat: &Chat) -> Vec<String> {
        let mut messages: Vec<_> = self.lost_parts().filter_map(Part::message).collect();
        messages.dedup();
        messages.iter().filter_map(|index| text_of(chat.messages.get(*index)?)).collect()
    }

    /// Looks for a change that brings back everything that is missing.
    pub fn delivery(&self, engine: &dyn Engine, chat: &Chat) -> Result<Option<Delivery>, Failure> {
        let works = |remedy: &dyn Fn(&Chat) -> Chat| match &self.sight {
            Sight::Prompt(engine, cut) => {
                let render = |chat: &Chat| received(*engine, cut.as_ref(), chat);
                helps(chat, &self.account, &self.lost, remedy, &render)
            }
            Sight::Length(counter) => counter.helps(chat, &self.account, &self.lost, remedy),
        };
        let request = |summary: &str, otherwise: &str| Fix {
            kind: FixKind::Request,
            summary: format!("{summary} {otherwise}").trim_end().to_owned(),
            command: None,
            needs_restart: false,
            tried: true,
        };
        if works(&into_first_user_message)? {
            let template = engine.template(!chat.tools.is_empty());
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
                    "If you cannot change the app, use another model or correct the chat template.",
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

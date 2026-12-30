//! Accounts for the parts of a request on a server that does not show its prompt but says how long it was.
//!
//! A part has arrived if the prompt becomes longer when the part does. This works with every server that reports the
//! tokens it was sent, but sees only whether a text arrived, not whether all of it did.

use std::cell::RefCell;

use serde_json::json;

use crate::account::{Account, Fate, Part, Role, all_parts, can_be_longer, longer, lost, shorter, with_only};
use crate::engine::Chat;
use crate::http::Failure;

/// Everyday words, which are one token each for almost every model.
const FILLER: &str =
    " one two three four five six seven eight nine ten one two three four five six seven eight nine ten";
/// More parts would make the request much longer than it was.
const MAX_PARTS: usize = 80;
/// Enough to find a few lost parts among many.
const MAX_COUNTS: usize = 24;

/// Tells how many tokens the prompt for a request had. Nothing if the server refused the request or does not say.
pub(crate) type Count<'a> = Box<dyn Fn(&Chat) -> Result<Option<u64>, Failure> + 'a>;

pub(crate) struct Counter<'a> {
    count: Count<'a>,
    /// Tokens of the filler.
    unit: u64,
    /// A much shorter request, if the same parts get lost from it.
    likeness: RefCell<Option<Box<Chat>>>,
    /// What became of the parts of the request, if the length of its prompt says so.
    known: Option<Account>,
}

impl<'a> Counter<'a> {
    /// Nothing if the count does not follow what the user said last, so that it means nothing.
    pub fn new(chat: &Chat, count: Count<'a>) -> Result<Option<Self>, Failure> {
        // The very last text can be the one that gets lost.
        const TRIED: usize = 3;
        let parts = all_parts(chat);
        let Some(before) = count(chat)? else { return Ok(None) };
        let said = parts.iter().enumerate().rev().filter(|(_, part)| part.role == Role::User);
        for (index, _) in said.take(TRIED) {
            let Some(after) = count(&longer(chat, &[index], FILLER))? else { return Ok(None) };
            let unit = after.saturating_sub(before);
            if unit >= FILLER.split_whitespace().count() as u64 / 2 {
                return Ok(Some(Self { count, unit, likeness: RefCell::default(), known: None }));
            }
        }
        Ok(None)
    }

    /// For a request of which only the parts in `gone` are missing by length. `size` counts prompts without the model.
    /// Nothing if the prompt does get longer with one of them, or if none of them can be made longer.
    pub fn with_missing(
        chat: &Chat,
        count: Count<'a>,
        gone: &dyn Fn(&Part) -> bool,
        unclear: Option<&dyn Fn(&Part) -> bool>,
        size: &Count,
    ) -> Result<Option<Self>, Failure> {
        let parts = all_parts(chat);
        let judged = parts.iter().enumerate().filter(|(_, part)| gone(part) && is_judged(chat, part));
        let judged: Vec<usize> = judged.map(|(index, _)| index).collect();
        if judged.is_empty() {
            return Ok(None);
        }
        let said = Chat { messages: vec![json!({"role": "user", "content": "Hi"})], ..Chat::default() };
        let Some((short, long)) = size(&said)?.zip(size(&longer(&said, &[0], FILLER))?) else {
            return Ok(None);
        };
        let unit = long.saturating_sub(short);
        if unit < FILLER.split_whitespace().count() as u64 / 2 {
            return Ok(None);
        }
        // The prompt that the server has read already stays the same if they are lost.
        let mut counter = Self { count, unit, likeness: RefCell::default(), known: None };
        if counter.added(chat, &judged, &|chat| chat.clone())? != Some(0) {
            return Ok(None);
        }
        // Their length does not say so if they are only a guess. Then the texts can also be there without their ends.
        if unclear.is_some() && !counter.is_nowhere(chat, &judged)? {
            return Ok(None);
        }
        let fate = |part: &Part| match gone(part) {
            true => Fate::Lost,
            false if unclear.is_some_and(|unclear| unclear(part)) => Fate::Unclear,
            false => Fate::Arrived,
        };
        counter.known = Some(
            parts.into_iter().map(|part| (fate(&part), part)).map(|(fate, part)| (part, fate)).collect(),
        );
        Ok(Some(counter))
    }

    /// Nothing if the server does not count this request.
    ///
    /// Without a fast graphics card, a server reads a long prompt for minutes. What gets lost because of its place or its
    /// role also gets lost from a short request, so that one is tried first.
    pub fn account(&self, chat: &Chat) -> Result<Option<Account>, Failure> {
        if let Some(known) = &self.known
            && known.iter().map(|(part, _)| part).eq(&all_parts(chat))
        {
            return Ok(Some(known.clone()));
        }
        let Some(short) = shorter_by_far(chat) else { return self.account_from(chat, &[], true) };
        let of_short = self.account_from(&short, &[], true)?.unwrap_or_default();
        let is_same = all_parts(&short) == all_parts(chat);
        let suspects = lost(&of_short, |_| true);
        let account = self.account_from(chat, &suspects, false)?;
        if let Some(account) = &account
            && is_same
            && !suspects.is_empty()
            && lost(account, |_| true) == suspects
        {
            self.likeness.replace(Some(Box::new(short)));
        }
        Ok(account)
    }

    /// The `suspects` are looked at by themselves. If they are lost, the prompt stays the same, which costs no time.
    ///
    /// In a request that is read quickly, the instructions and the tools are, too, because many small surpluses of other
    /// parts can hide that they are missing.
    fn account_from(
        &self,
        chat: &Chat,
        suspects: &[usize],
        is_short: bool,
    ) -> Result<Option<Account>, Failure> {
        let parts = all_parts(chat);
        let judged = parts.iter().enumerate().filter(|(_, part)| is_judged(chat, part));
        // The last ones matter most: the last messages and the tools.
        let mut judged: Vec<usize> = judged.map(|(index, _)| index).rev().take(MAX_PARTS).collect();
        judged.extend(parts.iter().position(|part| part.role == Role::System));
        judged.sort_unstable();
        judged.dedup();
        let mut fates = vec![Fate::Unclear; parts.len()];
        // Among many parts, a few tokens too many for each of them can make up for one that is lost. So the last message
        // is counted by itself, which takes little time.
        let last = chat.messages.len().checked_sub(1);
        let is_last = |index: &usize| last.is_some() && parts.get(*index).and_then(Part::message) == last;
        let (doubtful, judged): (Vec<_>, Vec<_>) = judged.into_iter().partition(|one| suspects.contains(one));
        let (end, rest): (Vec<_>, Vec<_>) = judged.into_iter().partition(is_last);
        let is_first = |index: &usize| {
            let role = parts.get(*index).map(|part| part.role);
            is_short && matches!(role, Some(Role::System | Role::ToolDescription))
        };
        let (first, rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(is_first);
        // With the number of tokens that they add, and whether that was counted or only follows from other counts.
        let mut groups = vec![(rest, None), (first, None), (end, None), (doubtful, None)];
        let mut counts = 0;
        while let Some((group, known)) = groups.pop() {
            if group.is_empty() {
                continue;
            }
            // What only follows is enough to say that all is well, and not that something is lost.
            let added = match known {
                Some((added, is_counted)) if is_counted || self.is_all(added, group.len()) => added,
                _ if counts >= MAX_COUNTS => continue,
                _ => {
                    counts += 1;
                    let Some(added) = self.added(chat, &group, &|chat| chat.clone())? else {
                        return Ok(None);
                    };
                    added
                }
            };
            let fate = if self.is_all(added, group.len()) {
                Fate::Arrived
            } else if added == 0 && self.is_nowhere(chat, &group)? {
                Fate::Lost
            } else if added == 0 {
                // The prompt has the beginning of at least one of them.
                if group.len() == 1 { Fate::Cut } else { Fate::Unclear }
            } else if group.len() > 1 {
                // The end comes first: servers have read everything before it already, and it is lost more often.
                let (left, right) = group.split_at(group.len() / 2);
                counts += 1;
                let Some(end) = self.added(chat, right, &|chat| chat.clone())? else { return Ok(None) };
                groups.push((left.to_vec(), Some((added.saturating_sub(end), false))));
                groups.push((right.to_vec(), Some((end, true))));
                continue;
            } else {
                Fate::Unclear
            };
            for (index, slot) in fates.iter_mut().enumerate() {
                if group.contains(&index) {
                    *slot = fate;
                }
            }
        }
        let mut account: Account = parts.into_iter().zip(fates).collect();
        self.add_whole_tools(chat, &mut account)?;
        Ok(Some(account))
    }

    /// A tool whose description is lost is lost as a whole if the prompt is not longer with it.
    fn add_whole_tools(&self, chat: &Chat, account: &mut Account) -> Result<(), Failure> {
        let lost = account.iter().filter(|(_, fate)| *fate == Fate::Lost);
        let tools: Vec<usize> = lost.filter_map(|(part, _)| part.tool).collect();
        if tools.is_empty() {
            return Ok(());
        }
        let mut without = chat.clone();
        let mut position = 0..;
        without.tools.retain(|_| position.next().is_some_and(|tool| !tools.contains(&tool)));
        if (self.count)(&without)? == (self.count)(chat)? {
            for (part, fate) in account.iter_mut() {
                if part.tool.is_some_and(|tool| tools.contains(&tool)) {
                    *fate = Fate::Lost;
                }
            }
        }
        Ok(())
    }

    /// Whether the chosen parts and everything that arrived before are in the prompt after `remedy`.
    pub fn helps(
        &self,
        chat: &Chat,
        account: &Account,
        chosen: &[usize],
        remedy: &dyn Fn(&Chat) -> Chat,
    ) -> Result<bool, Failure> {
        if self.likeness.borrow().is_none()
            && let Some(short) = shorter_by_far(chat)
            && self.is_missing(&short, account, chosen)?
        {
            self.likeness.replace(Some(Box::new(short)));
        }
        let likeness = self.likeness.borrow();
        let chat = likeness.as_deref().unwrap_or(chat);
        let arrived = account.iter().enumerate().filter(|(_, (_, fate))| *fate == Fate::Arrived);
        let mut wanted: Vec<_> = arrived.map(|(index, _)| index).chain(chosen.iter().copied()).collect();
        wanted.retain(|index| account.get(*index).is_some_and(|(part, _)| is_judged(chat, part)));
        wanted.sort_unstable();
        Ok(self.added(chat, &wanted, remedy)?.is_some_and(|added| self.is_all(added, wanted.len())))
    }

    /// Whether nothing of the parts whose end does not arrive is in the prompt. It stays as long as it is if only one word is
    /// left of them. If it gets shorter, a program has cut them.
    fn is_nowhere(&self, chat: &Chat, parts: &[usize]) -> Result<bool, Failure> {
        let before = (self.count)(chat)?;
        let after = (self.count)(&with_only(chat, parts, "one"))?;
        Ok(before.zip(after).is_some_and(|(before, after)| after >= before))
    }

    /// Whether the chosen parts get lost from this request, too, and the others arrive.
    fn is_missing(&self, short: &Chat, account: &Account, chosen: &[usize]) -> Result<bool, Failure> {
        if all_parts(short).iter().ne(account.iter().map(|(part, _)| part)) {
            return Ok(false);
        }
        let of = |wanted: Fate| -> Vec<usize> {
            let parts = account
                .iter()
                .enumerate()
                .filter(|(_, (part, fate))| *fate == wanted && is_judged(short, part));
            parts.map(|(index, _)| index).collect()
        };
        let (arrived, lost) = (of(Fate::Arrived), of(Fate::Lost));
        let is_known = !chosen.is_empty() && chosen.iter().all(|index| !arrived.contains(index));
        Ok(is_known
            && self.added(short, &lost, &|chat| chat.clone())? == Some(0)
            && self
                .added(short, &arrived, &|chat| chat.clone())?
                .is_some_and(|added| self.is_all(added, arrived.len())))
    }

    /// Whether the prompt for the other request is clearly longer.
    pub fn grows(&self, chat: &Chat, other: &Chat) -> Result<Option<bool>, Failure> {
        let before = (self.count)(chat)?;
        let after = (self.count)(other)?;
        Ok(before.zip(after).map(|(before, after)| after >= before + 4))
    }

    /// By how many tokens the prompt grows with the chosen parts.
    fn added(
        &self,
        chat: &Chat,
        chosen: &[usize],
        remedy: &dyn Fn(&Chat) -> Chat,
    ) -> Result<Option<u64>, Failure> {
        // The arguments of a call are written anew if they get longer, so the shorter ones have to be, too.
        let before = (self.count)(&remedy(&longer(chat, chosen, "")))?;
        let after = (self.count)(&remedy(&longer(chat, chosen, FILLER)))?;
        // A prompt that gets shorter shows nothing, but it does not show that nothing arrives either.
        Ok(before.zip(after).map(|(before, after)| after.checked_sub(before).unwrap_or(1)))
    }

    /// The same words can take a few tokens more or less next to other text, but less than a whole part.
    fn is_all(&self, added: u64, parts: usize) -> bool {
        let expected = self.unit * parts as u64;
        added + (expected / 10).min(self.unit / 2) >= expected
    }
}

/// The same request with only the beginning of each text. Nothing if a server reads the whole one quickly, or if the
/// short one is not much shorter.
fn shorter_by_far(chat: &Chat) -> Option<Chat> {
    /// Letters of a request that is read quickly.
    const LONG: usize = 12_000;
    /// Letters of each text in the short one.
    const KEPT: usize = 60;
    let letters = |chat: &Chat| -> usize {
        chat.messages.iter().chain(&chat.tools).map(|one| one.to_string().len()).sum()
    };
    let all = letters(chat);
    if all < LONG {
        return None;
    }
    let short = shorter(chat, KEPT);
    (letters(&short) * 2 <= all).then_some(short)
}

/// Whether this is a text that can be made longer.
fn is_judged(chat: &Chat, part: &Part) -> bool {
    is_text(part.role) && can_be_longer(chat, part)
}

fn is_text(role: Role) -> bool {
    matches!(
        role,
        Role::System
            | Role::User
            | Role::Assistant
            | Role::ToolResult
            | Role::Other
            | Role::ToolArguments
            | Role::ToolDescription
    )
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::Counter;
    use crate::account::{Fate, Role};
    use crate::engine::Chat;

    fn chat() -> Chat {
        let tool = |name| json!({"type": "function", "function": {"name": name, "description": "Reads."}});
        let messages = vec![
            json!({"role": "system", "content": "Be kind."}),
            json!({"role": "user", "content": "Hi"}),
            json!({"role": "assistant", "content": "Hello"}),
            json!({"role": "user", "content": "Go on"}),
        ];
        Chat { messages, tools: vec![tool("a"), tool("b")], ..Chat::default() }
    }

    fn words(chat: &Chat) -> u64 {
        format!("{:?}{:?}", chat.messages, chat.tools).split_whitespace().count() as u64
    }

    #[test]
    fn finds_the_one_lost_part() {
        let count = |chat: &Chat| {
            let mut chat = chat.clone();
            chat.messages.remove(0);
            Ok(Some(words(&chat)))
        };
        let chat = chat();
        let counter = Counter::new(&chat, Box::new(count)).unwrap().unwrap();
        for (part, fate) in counter.account(&chat).unwrap().unwrap() {
            assert_eq!(fate, if part.role == Role::System { Fate::Lost } else { Fate::Arrived });
        }
    }

    /// Servers that continue a last message of the assistant can drop the call in it.
    #[test]
    fn finds_a_lost_call_at_the_end_although_every_call_adds_more_than_expected() {
        let call = |path: &str| {
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "1", "type": "function",
                "function": {"name": "read", "arguments": json!({"path": path}).to_string()}}]})
        };
        let mut chat = chat();
        for index in 0..20 {
            chat.messages.push(call(&format!("{index}.txt")));
            chat.messages.push(json!({"role": "tool", "tool_call_id": "1", "content": "Text"}));
        }
        chat.messages.push(call("last.txt"));
        let count = |chat: &Chat| {
            let mut chat = chat.clone();
            chat.messages.pop();
            let is_longer = |message: &&Value| {
                message["tool_calls"][0]["function"]["arguments"].as_str().is_some_and(|text| text.len() > 60)
            };
            let more = chat.messages.iter().filter(is_longer).count() as u64;
            Ok(Some(words(&chat) + more))
        };
        let counter = Counter::new(&chat, Box::new(count)).unwrap().unwrap();
        let account = counter.account(&chat).unwrap().unwrap();
        let lost: Vec<_> = account.iter().filter(|(_, fate)| *fate == Fate::Lost).collect();
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].0.message(), chat.messages.len().checked_sub(1));
    }

    /// Only its end is missing, and it says something as it is.
    #[test]
    fn a_text_that_is_cut_is_not_lost() {
        let mut chat = chat();
        chat.messages[1]["content"] = "word ".repeat(300).into();
        let count = |chat: &Chat| {
            let mut chat = chat.clone();
            let text = chat.messages[1]["content"].as_str().unwrap();
            chat.messages[1]["content"] = text.chars().take(1000).collect::<String>().into();
            Ok(Some(words(&chat)))
        };
        let counter = Counter::new(&chat, Box::new(count)).unwrap().unwrap();
        let account = counter.account(&chat).unwrap().unwrap();
        assert!(account.iter().all(|(_, fate)| *fate != Fate::Lost), "{account:?}");
        assert!(account.iter().any(|(_, fate)| *fate == Fate::Cut), "{account:?}");
    }

    /// Next to other words, every result takes a token more than expected.
    #[test]
    fn many_small_surpluses_do_not_hide_a_lost_system_prompt() {
        let mut chat = chat();
        for index in 0..14 {
            chat.messages.push(json!({"role": "user", "content": format!("Text {index}")}));
        }
        let count = |chat: &Chat| {
            let mut chat = chat.clone();
            chat.messages.remove(0);
            let is_longer =
                |message: &&Value| message["content"].as_str().is_some_and(|text| text.len() > 60);
            let more = chat.messages.iter().filter(is_longer).count() as u64;
            Ok(Some(words(&chat) + more))
        };
        let counter = Counter::new(&chat, Box::new(count)).unwrap().unwrap();
        let account = counter.account(&chat).unwrap().unwrap();
        let fate = |role: Role| account.iter().find(|(part, _)| part.role == role).unwrap().1;
        assert_eq!((fate(Role::System), fate(Role::User)), (Fate::Lost, Fate::Arrived));
    }

    #[test]
    fn everything_arrives_on_a_healthy_server() {
        let chat = chat();
        let count = |chat: &Chat| Ok(Some(words(chat)));
        let counter = Counter::new(&chat, Box::new(count)).unwrap().unwrap();
        let account = counter.account(&chat).unwrap().unwrap();
        assert!(account.iter().all(|(_, fate)| *fate == Fate::Arrived));
    }

    #[test]
    fn does_not_judge_by_a_count_that_never_changes() {
        for tokens in [None, Some(0), Some(4096)] {
            assert!(Counter::new(&chat(), Box::new(move |_| Ok(tokens))).unwrap().is_none());
        }
    }
}

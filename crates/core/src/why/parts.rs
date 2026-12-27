//! The parts of a conversation that can be left out to see whether they make the difference.

use serde_json::{Value, json};

use super::mistake::{Mistake, known_call};
use crate::engine::Chat;
use crate::options::tool_name;
use crate::session::{role, text_of};
use crate::text::clean;

/// Stands in for a text that is left out. The message itself stays, because templates check the order of messages.
const LEFT_OUT: &str = "(left out)";
/// More pieces than this would take too many answers.
const MAX_PIECES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    /// The text of a message.
    Message(usize),
    /// Some lines of a message, from the first to before the last.
    Lines(usize, usize, usize),
    Tool(usize),
}

/// Every text except for the last thing the user said, which is the question itself.
pub(crate) fn texts(chat: &Chat) -> Vec<Unit> {
    let question = chat.messages.iter().rposition(|message| role(message) == "user");
    let texts = chat.messages.iter().enumerate();
    texts
        .filter(|(index, message)| {
            Some(*index) != question && text_of(message).is_some_and(|text| !text.trim().is_empty())
        })
        .map(|(index, _)| Unit::Message(index))
        .collect()
}

/// Tools that nothing depends on: they were not called before, and the mistake is not about them.
pub(crate) fn spare_tools(chat: &Chat, mistake: &Mistake) -> Vec<Unit> {
    let calls = chat.messages.iter().filter_map(|message| message.get("tool_calls")?.as_array()).flatten();
    let mut used: Vec<String> = calls.filter_map(known_call).map(|call| call.name).collect();
    match mistake {
        Mistake::Calls(call) | Mistake::Repeated(call) => used.push(call.name.clone()),
        Mistake::CallAsText(tool) | Mistake::BadArguments { tool, .. } => used.push(tool.clone()),
        _ => {}
    }
    let tools = chat.tools.iter().enumerate();
    tools
        .filter(|(_, tool)| tool_name(tool).is_some_and(|name| !used.iter().any(|used| used == name)))
        .map(|(index, _)| Unit::Tool(index))
        .collect()
}

/// The lines of a message, in pieces. Nothing for a short text.
pub(crate) fn lines(chat: &Chat, message: usize) -> Vec<Unit> {
    let count = chat.messages.get(message).and_then(text_of).map_or(0, |text| text.lines().count());
    if count < 3 {
        return Vec::new();
    }
    let size = count.div_ceil(MAX_PIECES);
    (0..count).step_by(size).map(|start| Unit::Lines(message, start, (start + size).min(count))).collect()
}

/// The request without these parts.
pub(crate) fn without(chat: &Chat, units: &[Unit]) -> Chat {
    let mut chat = chat.clone();
    let mut lines: Vec<(usize, usize, usize)> = Vec::new();
    for unit in units {
        match *unit {
            Unit::Message(index) => replace(&mut chat, index, LEFT_OUT),
            Unit::Lines(index, start, end) => lines.push((index, start, end)),
            Unit::Tool(_) => {}
        }
    }
    if let Some((index, ..)) = lines.first().copied()
        && let Some(text) = chat.messages.get(index).and_then(text_of)
    {
        let is_left_out = |line: usize| lines.iter().any(|(_, start, end)| (*start..*end).contains(&line));
        let kept: Vec<_> =
            text.lines().enumerate().filter(|(line, _)| !is_left_out(*line)).map(|(_, text)| text).collect();
        let rest = kept.join("\n");
        replace(&mut chat, index, if rest.trim().is_empty() { LEFT_OUT } else { &rest });
    }
    let mut position = 0;
    chat.tools.retain(|_| {
        position += 1;
        !units.contains(&Unit::Tool(position - 1))
    });
    chat
}

fn replace(chat: &mut Chat, message: usize, text: &str) {
    if let Some(message) = chat.messages.get_mut(message).and_then(Value::as_object_mut) {
        message.insert("content".into(), json!(text));
    }
}

/// Names a message the way a person would look for it.
pub(crate) fn name_of_message(chat: &Chat, index: usize) -> String {
    let Some(message) = chat.messages.get(index) else { return "a message".to_owned() };
    let number = index + 1;
    match role(message) {
        "system" | "developer" => "the system prompt".to_owned(),
        "user" => format!("message {number}, from the user"),
        "assistant" => format!("message {number}, an earlier answer of the model"),
        "tool" => {
            let id = message.get("tool_call_id").and_then(Value::as_str);
            let calls =
                chat.messages.iter().filter_map(|other| other.get("tool_calls")?.as_array()).flatten();
            let call =
                calls.clone().find(|call| id.is_some() && call.get("id").and_then(Value::as_str) == id);
            let name = call.and_then(known_call).map(|call| call.name).or_else(|| {
                Some(message.get("tool_name").or_else(|| message.get("name"))?.as_str()?.to_owned())
            });
            match name {
                Some(name) => format!("message {number}, the result of {}", clean(&name, 60)),
                None => format!("message {number}, the result of a tool"),
            }
        }
        _ => format!("message {number}"),
    }
}

/// Names several parts in one phrase.
pub(crate) fn names(chat: &Chat, units: &[Unit]) -> String {
    let mut names: Vec<String> = Vec::new();
    let tools: Vec<_> = units.iter().filter(|unit| matches!(unit, Unit::Tool(_))).collect();
    let lines: Vec<_> = units
        .iter()
        .filter_map(|unit| match unit {
            Unit::Lines(index, start, end) => Some((*index, *start, *end)),
            _ => None,
        })
        .collect();
    for unit in units {
        if let Unit::Message(index) = unit {
            names.push(name_of_message(chat, *index));
        }
    }
    if let (Some((index, start, _)), Some((_, _, end))) = (lines.first(), lines.last()) {
        let is_one = end - start == 1;
        // Pieces in between can be harmless, so the lines are only where to look.
        let place = if is_one { format!("line {end}") } else { format!("lines {} to {end}", start + 1) };
        names.push(format!("{place} of {}", name_of_message(chat, *index)));
    }
    match tools.as_slice() {
        [] => {}
        [Unit::Tool(index)] => {
            let name = chat.tools.get(*index).and_then(tool_name).unwrap_or_default();
            names.push(format!("the tool {}", clean(name, 60)));
        }
        many => names.push(format!("{} of {} tools", many.len(), chat.tools.len())),
    }
    joined(&names)
}

pub(crate) fn joined(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// What the parts say, for the person who asked. Never for a program or a report.
pub(crate) fn quote(chat: &Chat, units: &[Unit]) -> Option<String> {
    let (index, range) = match units.first()? {
        Unit::Message(index) => (*index, 0..usize::MAX),
        Unit::Lines(index, start, end) => (*index, *start..*end),
        Unit::Tool(_) => return None,
    };
    let text = text_of(chat.messages.get(index)?)?;
    let lines: Vec<_> = text.lines().skip(range.start).take(range.len()).collect();
    Some(clean(&lines.join(" "), 160)).filter(|quote| !quote.is_empty())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Unit, lines, names, quote, spare_tools, texts, without};
    use crate::engine::Chat;
    use crate::session::Call;
    use crate::why::mistake::Mistake;

    fn chat() -> Chat {
        let tool = |name: &str| json!({"type": "function", "function": {"name": name}});
        let messages = json!([
            {"role": "system", "content": "a\nb\nc\nd"},
            {"role": "user", "content": "Hi"},
            {"role": "assistant", "tool_calls": [{"id": "1", "function": {"name": "read", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "1", "content": [{"type": "text", "text": "secret"}]}
        ]);
        let messages = messages.as_array().unwrap().clone();
        Chat { messages, tools: vec![tool("read"), tool("write"), tool("list")], ..Chat::default() }
    }

    #[test]
    fn everything_but_the_question_can_be_left_out() {
        let chat = chat();
        assert_eq!(texts(&chat), [Unit::Message(0), Unit::Message(3)]);
        let mistake = Mistake::Calls(Call { name: "list".to_owned(), arguments: String::new() });
        assert_eq!(spare_tools(&chat, &mistake), [Unit::Tool(1)]);
        let less = without(&chat, &[Unit::Message(3), Unit::Tool(0), Unit::Tool(2)]);
        assert_eq!(less.messages[3]["content"], "(left out)");
        assert_eq!(less.messages[3]["tool_call_id"], "1");
        assert_eq!(less.tools, [chat.tools[1].clone()]);
    }

    #[test]
    fn single_lines_can_be_left_out() {
        let chat = chat();
        let all = lines(&chat, 0);
        assert_eq!(all.len(), 4);
        assert_eq!(without(&chat, &all[1..3]).messages[0]["content"], "a\nd");
        assert_eq!(without(&chat, &all).messages[0]["content"], "(left out)");
        assert!(lines(&chat, 1).is_empty());
    }

    #[test]
    fn names_what_a_person_can_find() {
        let chat = chat();
        let both = [Unit::Message(3), Unit::Tool(1)];
        assert_eq!(names(&chat, &both), "message 4, the result of read and the tool write");
        assert_eq!(names(&chat, &[Unit::Lines(0, 1, 2)]), "line 2 of the system prompt");
        assert_eq!(
            names(&chat, &[Unit::Lines(0, 1, 2), Unit::Lines(0, 3, 4)]),
            "lines 2 to 4 of the system prompt"
        );
        assert_eq!(quote(&chat, &[Unit::Lines(0, 1, 3)]).as_deref(), Some("b c"));
    }
}

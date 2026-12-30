//! The same conversation on a second way to the model: written by culp itself in the form that the model was trained
//! with, with usual settings, and read by culp itself. No template, no parser and no setting of the app or the server
//! takes part. If the answer is good there and wrong on the usual way, the fault lies on the way. If it is wrong on both,
//! it lies in what is said, or in the model.

use serde_json::{Map, Value, json};

use super::CauseKind;
use super::formats::are_known;
use super::investigation::{Investigation, advice};
use super::mistake::Mistake;
use super::parts::{self, Unit};
use super::search::is_fewer;
use super::trace::Writer;
use crate::checks::calls_in;
use crate::engine::{Chat, Engine, Remedy, Writing};
use crate::http::Failure;
use crate::report::FixKind;
use crate::session::{ModelAnswer, has_images, is_rules, role, text_of};
use crate::text::without_thoughts;

/// Where the fault lies, as far as the second way shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Area {
    /// Between the app and the model, or between the model and the app.
    Way,
    /// In what the app says, or in the model.
    Content,
    Unknown,
}

/// Whether an answer that culp has read by itself is free of the mistake.
type IsFine = Box<dyn Fn(&str) -> bool>;

/// A family of models that read a conversation in the same form, tools included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Family {
    ChatMl,
    Llama3,
    Gemma,
    Exaone,
}

/// With marks that only models of this family know as one token.
const FAMILIES: [(Family, [&str; 2]); 4] = [
    (Family::Llama3, ["<|start_header_id|>", "<|eot_id|>"]),
    (Family::Gemma, ["<start_of_turn>", "<end_of_turn>"]),
    (Family::Exaone, ["[|endofturn|]", "[|assistant|]"]),
    (Family::ChatMl, ["<|im_start|>", "<|im_end|>"]),
];

const NO_THOUGHTS: &str = "<think>\n\n</think>\n\n";

impl Investigation<'_> {
    /// Compares the usual way to the model with one without a template, a parser and settings.
    pub(super) fn find_area(&mut self) -> Result<Area, Failure> {
        let Some(is_fine) = self.judge_of_clean_way() else { return Ok(Area::Unknown) };
        let Some((family, thinks)) = self.family()? else { return Ok(Area::Unknown) };
        let change = "On a second way to the model: without the template and the settings of the server";
        if self.lab.is_known_useless(change) {
            return Ok(Area::Content);
        }
        let counts =
            self.lab.count_with(change, |seed| self.is_wrong_there(family, thinks, seed, true, &is_fine))?;
        self.note(change, counts);
        if self.is_unread.replace(false) {
            return Ok(Area::Unknown);
        }
        // The makers of Gemma name no form for tools, and other words are not always missing for a reason.
        let is_unsure_form = family == Family::Gemma && !self.chat.tools.is_empty();
        let is_about_absence = self.lab.mistake.unwanted_words().is_some();
        Ok(if is_fewer(self.lab.before, counts) && !is_about_absence {
            Area::Way
        } else if counts.0 == counts.1 && !is_unsure_form {
            self.lab.useless.borrow_mut().insert(change.to_owned());
            Area::Content
        } else {
            Area::Unknown
        })
    }

    /// For a fault on the way that nothing explains: whether it lies in how the server reads the answer, in the form of
    /// the conversation or in the settings.
    pub(super) fn blame_way(&mut self) -> Result<bool, Failure> {
        let (Some(is_fine), Some((family, thinks))) = (self.judge_of_clean_way(), self.family()?) else {
            return Ok(false);
        };
        let prompt = self.engine.render(&self.chat)?.ok();
        let mut usual = self.lab.before;
        let mut is_same_better = false;
        if let Some(prompt) = &prompt {
            let change = "The same prompt, without what the server makes of the answer";
            let same = self.lab.count_with(change, |seed| {
                let varied = parts::varied_prompt(&self.chat, prompt, seed);
                self.is_wrong_after(varied.as_deref().unwrap_or(prompt), seed, false, &is_fine)
            })?;
            self.note(change, same);
            usual = (usual.0 + same.0, usual.1 + same.1);
            is_same_better = same.0 * 2 < same.1;
            if is_fewer(self.lab.before, same) {
                if !self.is_back()? {
                    return Ok(false);
                }
                if self.writer == Writer::Model && self.blame_form_of_calls()? {
                    return Ok(true);
                }
                self.conclude(
                    CauseKind::AnswerChanged,
                    "The model gives a good answer, but the server makes something else of it.".to_owned(),
                    advice(
                        FixKind::Option,
                        "Update the server, or use a chat template that its reader for tool calls knows.",
                        false,
                    ),
                );
                return Ok(true);
            }
        }
        let change = "Only the form of the conversation is another one";
        let form =
            self.lab.count_with(change, |seed| self.is_wrong_there(family, thinks, seed, false, &is_fine))?;
        self.note(change, form);
        // If the same prompt was already better, a small difference says nothing about the form.
        let helps_form = !is_same_better && is_fewer(usual, form);
        let mut helps_settings = false;
        if !helps_form && let Some(prompt) = &prompt {
            let change = "Only the settings are other ones";
            let settings = self.lab.count_with(change, |seed| {
                let varied = parts::varied_prompt(&self.chat, prompt, seed);
                self.is_wrong_after(varied.as_deref().unwrap_or(prompt), seed, true, &is_fine)
            })?;
            self.note(change, settings);
            helps_settings = is_fewer(usual, settings);
        }
        if !helps_form && !helps_settings {
            // Neither of the two explains it, so it has to be there with new answers as well.
            const OTHERS: u32 = 500;
            let change = "On the second way to the model, once more";
            let again = self.lab.count_with(change, |seed| {
                self.is_wrong_there(family, thinks, seed + OTHERS, true, &is_fine)
            })?;
            self.note(change, again);
            if !is_fewer(usual, again) {
                return Ok(false);
            }
        }
        if !self.is_back()? {
            return Ok(false);
        }
        if helps_form && self.are_calls_written_differently(None)? {
            return Ok(true);
        }
        let changed = prompt.as_deref().map_or_else(Vec::new, |prompt| missing_lines(&self.chat, prompt));
        let (kind, summary, fix) = if helps_form && !changed.is_empty() {
            (
                CauseKind::WrongFormat,
                &*format!(
                    "The model gets a changed version of {}. The change is made by the chat template of the server, or by a \
                     program in front of it. The same conversation without a change gets a good answer.",
                    parts::brief_names(&self.chat, &changed)
                ),
                self.engine.fix(&Remedy::CorrectTemplate),
            )
        } else if helps_form {
            (
                CauseKind::WrongFormat,
                "The fault lies in how the server writes the conversation for the model, in its chat template. The same \
                 conversation in the form that this model was trained with gets a good answer.",
                self.engine.fix(&Remedy::CorrectTemplate),
            )
        } else if helps_settings {
            (
                CauseKind::Settings,
                "The fault lies in the settings with which the server lets the model choose its words. The same prompt \
                 gets a good answer with the usual ones.",
                advice(
                    FixKind::Option,
                    "Start the server without options for sampling, such as penalties and stop words.",
                    true,
                ),
            )
        } else {
            (
                CauseKind::WrongFormat,
                "The fault lies between your app and the model, and not in what your app says. The same conversation \
                 without the chat template and the settings of the server gets a good answer.",
                advice(
                    FixKind::Option,
                    "Start the server with its usual settings and with the chat template that came with the model.",
                    false,
                ),
            )
        };
        self.conclude(kind, summary.to_owned(), fix);
        Ok(true)
    }

    /// For a wrong call to a prompt in which the server has written the earlier calls in another way than the app sent them.
    pub(super) fn imitates_other_form(&mut self) -> Result<bool, Failure> {
        let is_call = self.lab.recorded.as_ref().is_some_and(|answer| !answer.calls.is_empty());
        // Another value in another form has nothing to do with the wrong one.
        let Mistake::Lacks(words) = self.lab.mistake.clone() else { return Ok(false) };
        Ok(is_call && self.are_calls_written_differently(Some(&words))?)
    }

    fn are_calls_written_differently(&mut self, words: Option<&str>) -> Result<bool, Failure> {
        for index in 0..self.chat.messages.len() {
            if self.is_value_written_differently(&[Unit::Calls(index)], words)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// For a wrong call that arrives as the model wrote it, although it writes a good one to the same prompt by itself. While a
    /// model writes a call, some servers let it write only the form that they know. If the prompt shows it another one, it does
    /// not find the right words in the one that it has to take.
    pub(super) fn blame_form_of_calls(&mut self) -> Result<bool, Failure> {
        if self.lab.recorded.as_ref().is_none_or(|answer| answer.calls.is_empty()) {
            return Ok(false);
        }
        if self.imitates_other_form()? {
            return Ok(true);
        }
        self.conclude(
            CauseKind::Settings,
            "The model gets the whole request and its call arrives as it wrote it, but to the same prompt it writes a good call \
             by itself. So its words are chosen in another way than your app asks for: with other settings, or because the \
             server lets it write calls only in a form that the prompt does not show."
                .to_owned(),
            advice(
                FixKind::Option,
                "Look for settings for sampling, such as penalties, a bias or a high temperature, in the options of the server \
                 and in any program between it and your app. If there are none, use the chat template that came with the model.",
                false,
            ),
        );
        self.is_only_likely();
        Ok(true)
    }

    fn is_wrong_there(
        &self,
        family: Family,
        thinks: bool,
        seed: u32,
        is_neutral: bool,
        is_fine: &IsFine,
    ) -> Result<bool, Failure> {
        let prompt = family.write(&parts::with_variation(&self.chat, seed), thinks);
        self.is_wrong_after(&prompt, seed, is_neutral, is_fine)
    }

    fn is_wrong_after(
        &self,
        prompt: &str,
        seed: u32,
        is_neutral: bool,
        is_fine: &IsFine,
    ) -> Result<bool, Failure> {
        let writing = Writing { is_neutral, ..self.lab.writing(&self.chat, seed, true) };
        let written = self.engine.write(prompt, &writing)?;
        Ok(!written.is_ok_and(|text| is_fine(without_thoughts(prompt, &text))))
    }

    /// Nothing if the mistake cannot be seen in a bare text, or if there is more in the conversation than text.
    fn judge_of_clean_way(&self) -> Option<IsFine> {
        if has_images(&self.chat.messages)
            || self.chat.messages.iter().any(|message| message.get("content").is_none())
        {
            return None;
        }
        let recorded = self.lab.recorded.as_ref()?;
        if self.lab.mistake.unwanted_words().is_some() && !recorded.calls.is_empty() {
            // Without a call, the words are only gone because the model does something else.
            let names: Vec<_> = recorded.calls.iter().map(|call| call.name.clone()).collect();
            let (mistake, chat) = (self.lab.mistake.clone(), self.chat.clone());
            return Some(Box::new(move |text| {
                let calls = calls_in(text);
                calls.iter().any(|call| names.contains(&call.name))
                    && mistake.is_corrected_by(&ModelAnswer { calls, ..ModelAnswer::default() }, &chat)
            }));
        }
        self.judge_of_text().or_else(|| self.judge_of_calls())
    }

    /// The family of the model, and whether it writes thoughts unless it is told not to.
    pub(super) fn family(&self) -> Result<Option<(Family, bool)>, Failure> {
        let mut known = Vec::new();
        for (family, marks) in FAMILIES {
            if are_known(self.engine, &marks)? {
                known.push((family, marks));
            }
        }
        // Models that were trained further can know the marks of several.
        let found = match known.as_slice() {
            [(family, _)] => *family,
            [] => return Ok(None),
            several => {
                let Ok(prompt) = self.engine.render(&self.chat)? else { return Ok(None) };
                let used = several.iter().find(|(_, marks)| marks.iter().any(|mark| prompt.contains(mark)));
                let Some((family, _)) = used else { return Ok(None) };
                *family
            }
        };
        let is_quiet =
            self.lab.recorded.as_ref().is_some_and(|answer| {
                answer.reasoning.trim().is_empty() && !answer.text.contains("</think>")
            });
        Ok(Some((found, is_quiet && knows_thoughts(self.engine, found)?)))
    }
}

/// The lines of the messages that are not in the prompt as they were written.
fn missing_lines(chat: &Chat, prompt: &str) -> Vec<Unit> {
    let mut found = Vec::new();
    for (index, message) in chat.messages.iter().enumerate() {
        let text = text_of(message).unwrap_or_default();
        let is_missing = |line: &str| !prompt.contains(line.trim());
        let missing: Vec<_> = text.lines().map(is_missing).collect();
        if missing.iter().all(|is_missing| *is_missing) && !missing.is_empty() {
            found.push(Unit::Message(index));
            continue;
        }
        for (line, _) in missing.iter().enumerate().filter(|(_, is_missing)| **is_missing) {
            match found.last_mut() {
                Some(Unit::Lines(same, _, end)) if *same == index && *end == line => *end += 1,
                _ => found.push(Unit::Lines(index, line, line + 1)),
            }
        }
    }
    found
}

fn knows_thoughts(engine: &dyn Engine, family: Family) -> Result<bool, Failure> {
    Ok(family == Family::Exaone || are_known(engine, &["<think>", "</think>"])?)
}

struct Said {
    role: &'static str,
    text: String,
    calls: Vec<(String, Value)>,
}

/// What everybody said, with the instructions at the beginning apart.
fn said(chat: &Chat) -> (String, Vec<Said>) {
    let first = chat.messages.first().filter(|message| is_rules(message)).and_then(text_of);
    let rest = chat.messages.iter().skip(usize::from(first.is_some()));
    let turns = rest.map(|message| {
        let calls = message.get("tool_calls").and_then(Value::as_array).into_iter().flatten();
        let calls = calls.filter_map(|call| {
            let function = call.get("function")?;
            let arguments = function.get("arguments").cloned().unwrap_or_default();
            let parsed = arguments.as_str().and_then(|text| serde_json::from_str(text).ok());
            Some((function.get("name")?.as_str()?.to_owned(), parsed.unwrap_or(arguments)))
        });
        Said {
            role: match role(message) {
                "assistant" => "assistant",
                "tool" => "tool",
                "system" | "developer" => "system",
                _ => "user",
            },
            text: text_of(message).unwrap_or_default(),
            calls: calls.collect(),
        }
    });
    (first.unwrap_or_default(), turns.collect())
}

fn as_call(name: &str, field: &str, arguments: &Value) -> String {
    let mut call = Map::new();
    call.insert("name".to_owned(), json!(name));
    call.insert(field.to_owned(), arguments.clone());
    Value::Object(call).to_string()
}

fn each_tool(chat: &Chat, before: &str, after: &str) -> String {
    chat.tools.iter().map(|tool| format!("{before}{tool}{after}")).collect()
}

impl Family {
    /// What these models write when an answer is complete.
    pub const fn end(self) -> &'static str {
        match self {
            Self::ChatMl => "<|im_end|>",
            Self::Llama3 => "<|eot_id|>",
            Self::Gemma => "<end_of_turn>",
            Self::Exaone => "[|endofturn|]",
        }
    }

    /// The conversation as the makers of these models write it. `is_quiet` ends the thoughts before they begin.
    pub fn write(self, chat: &Chat, is_quiet: bool) -> String {
        let (rules, turns) = said(chat);
        let prompt = match self {
            Self::ChatMl => chat_ml(chat, rules, &turns),
            Self::Llama3 => llama3(chat, &rules, &turns),
            Self::Gemma => gemma(chat, &rules, &turns),
            Self::Exaone => exaone(chat, &rules, &turns),
        };
        prompt + if is_quiet { NO_THOUGHTS } else { "" }
    }
}

fn chat_ml(chat: &Chat, mut rules: String, turns: &[Said]) -> String {
    if !chat.tools.is_empty() {
        if rules.is_empty() {
            "You are a helpful assistant.".clone_into(&mut rules);
        }
        rules += "\n\n# Tools\n\nYou may call one or more functions to assist with the user query.\n\nYou are provided with \
                  function signatures within <tools></tools> XML tags:\n<tools>";
        rules += &each_tool(chat, "\n", "");
        rules += "\n</tools>\n\nFor each function call, return a json object with function name and arguments within \
                  <tool_call></tool_call> XML tags:\n<tool_call>\n{\"name\": <function-name>, \"arguments\": \
                  <args-json-object>}\n</tool_call>";
    }
    let mut prompt = String::new();
    if !rules.is_empty() {
        prompt += &format!("<|im_start|>system\n{rules}<|im_end|>\n");
    }
    let mut is_among_results = false;
    for turn in turns {
        if is_among_results && turn.role != "tool" {
            prompt += "<|im_end|>\n";
            is_among_results = false;
        }
        if turn.role == "tool" {
            if !is_among_results {
                prompt += "<|im_start|>user";
            }
            is_among_results = true;
            prompt += &format!("\n<tool_response>\n{}\n</tool_response>", turn.text);
            continue;
        }
        let calls = turn.calls.iter().map(|(name, arguments)| {
            format!("\n<tool_call>\n{}\n</tool_call>", as_call(name, "arguments", arguments))
        });
        let calls: String = calls.collect();
        let text =
            if turn.text.is_empty() && !calls.is_empty() { calls } else { format!("\n{}{calls}", turn.text) };
        prompt += &format!("<|im_start|>{}{text}<|im_end|>\n", turn.role);
    }
    if is_among_results {
        prompt += "<|im_end|>\n";
    }
    prompt + "<|im_start|>assistant\n"
}

fn llama3(chat: &Chat, rules: &str, turns: &[Said]) -> String {
    let turn =
        |role: &str, text: &str| format!("<|start_header_id|>{role}<|end_header_id|>\n\n{text}<|eot_id|>");
    let head = if chat.tools.is_empty() { "" } else { "Environment: ipython\n" };
    let mut prompt =
        turn("system", &format!("{head}Cutting Knowledge Date: December 2023\n\n{}", rules.trim()));
    let mut is_told = chat.tools.is_empty();
    for said in turns {
        prompt += &match said.role {
            "user" if !is_told => {
                is_told = true;
                let tools = chat.tools.iter().filter_map(|tool| serde_json::to_string_pretty(tool).ok());
                let tools: String = tools.map(|tool| tool + "\n\n").collect();
                turn(
                    "user",
                    &format!(
                        "Given the following functions, please respond with a JSON for a function call with its proper \
                         arguments that best answers the given prompt.\n\nRespond in the format {{\"name\": function name, \
                         \"parameters\": dictionary of argument name and its value}}.Do not use variables.\n\n{tools}{}",
                        said.text.trim()
                    ),
                )
            }
            "tool" => turn("ipython", &json!(said.text).to_string()),
            role if said.calls.is_empty() => turn(role, said.text.trim()),
            role => {
                let calls = said.calls.iter();
                calls.map(|(name, arguments)| turn(role, &as_call(name, "parameters", arguments))).collect()
            }
        };
    }
    prompt + "<|start_header_id|>assistant<|end_header_id|>\n\n"
}

fn gemma(chat: &Chat, rules: &str, turns: &[Said]) -> String {
    let mut first = if rules.trim().is_empty() { String::new() } else { format!("{}\n\n", rules.trim()) };
    if !chat.tools.is_empty() {
        first += &format!(
            "You have access to functions. If you decide to invoke any of the function(s), you MUST put it in the format \
             of\n{{\"name\": function name, \"parameters\": dictionary of argument name and its value}}\n\nYou SHOULD NOT \
             include any other text in the response if you call a function\n{}\n\n",
            json!(chat.tools)
        );
    }
    let mut prompt = String::new();
    for said in turns {
        let calls: String =
            said.calls.iter().map(|(name, arguments)| as_call(name, "parameters", arguments)).collect();
        let text = said.text.trim();
        prompt += &if said.role == "assistant" {
            format!("<start_of_turn>model\n{text}{calls}<end_of_turn>\n")
        } else {
            format!("<start_of_turn>user\n{}{text}<end_of_turn>\n", std::mem::take(&mut first))
        };
    }
    prompt + "<start_of_turn>model\n"
}

fn exaone(chat: &Chat, rules: &str, turns: &[Said]) -> String {
    let mut rules = rules.to_owned();
    if !chat.tools.is_empty() {
        if !rules.is_empty() {
            rules += "\n\n";
        }
        rules += "# Available Tools\nYou can use none, one, or multiple of the following tools by calling them as functions \
                  to help with the user\u{2019}s query.\nHere are the tools available to you in JSON format within <tool> and \
                  </tool> tags:\n";
        rules += &each_tool(chat, "<tool>", "</tool>\n");
        rules += "\nFor each function call you want to make, return a JSON object with function name and arguments within \
                  <tool_call> and </tool_call> tags, like:\n<tool_call>{\"name\": function_1_name, \"arguments\": \
                  {argument_1_name: argument_1_value, argument_2_name: argument_2_value}}</tool_call>";
    }
    let mut prompt = String::new();
    if !rules.is_empty() {
        prompt += &format!("[|system|]\n{rules}[|endofturn|]\n");
    }
    for said in turns {
        let text = match said.role {
            "assistant" => {
                let calls = said.calls.iter();
                let calls = calls.map(|(name, arguments)| {
                    format!("<tool_call>{}</tool_call>", as_call(name, "arguments", arguments))
                });
                format!("{NO_THOUGHTS}{}{}", said.text, calls.collect::<String>())
            }
            "tool" => format!("<tool_result>{}</tool_result>", json!({"result": said.text})),
            _ => said.text.clone(),
        };
        prompt += &format!("[|{}|]\n{text}[|endofturn|]\n", said.role);
    }
    prompt + "[|assistant|]\n"
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::Family;
    use crate::engine::Chat;

    fn chat() -> Chat {
        let calls = json!([{"id": "1", "function": {"name": "read", "arguments": "{\"path\":\"a\"}"}}]);
        Chat {
            messages: vec![
                json!({"role": "system", "content": "Be kind."}),
                json!({"role": "user", "content": "Read a and b."}),
                json!({"role": "assistant", "content": "", "tool_calls": calls}),
                json!({"role": "tool", "content": "A"}),
                json!({"role": "tool", "content": "B"}),
                json!({"role": "user", "content": "And?"}),
            ],
            tools: vec![json!({"type": "function", "function": {"name": "read"}})],
            ..Chat::default()
        }
    }

    #[test]
    fn writes_calls_and_results_in_the_form_of_each_family() {
        let text = Family::ChatMl.write(&chat(), true);
        assert!(text.starts_with("<|im_start|>system\nBe kind.\n\n# Tools"), "{text}");
        assert!(text.contains(
            "<|im_start|>assistant\n<tool_call>\n{\"name\":\"read\",\"arguments\":{\"path\":\"a\"}}\n</tool_call><|im_end|>\n\
             <|im_start|>user\n<tool_response>\nA\n</tool_response>\n<tool_response>\nB\n</tool_response><|im_end|>\n\
             <|im_start|>user\nAnd?<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n"
        ), "{text}");
        let text = Family::Llama3.write(&chat(), false);
        assert!(text.contains("<|start_header_id|>ipython<|end_header_id|>\n\n\"A\"<|eot_id|>"), "{text}");
        assert!(text.contains("{\"name\":\"read\",\"parameters\":{\"path\":\"a\"}}<|eot_id|>"), "{text}");
        let text = Family::Gemma.write(&chat(), false);
        assert!(text.starts_with("<start_of_turn>user\nBe kind.\n\nYou have access"), "{text}");
        assert!(text.contains("Read a and b.<end_of_turn>\n<start_of_turn>model\n{\"name\""), "{text}");
        let text = Family::Exaone.write(&chat(), false);
        assert!(
            text.contains("[|tool|]\n<tool_result>{\"result\":\"A\"}</tool_result>[|endofturn|]\n"),
            "{text}"
        );
        assert!(text.ends_with("[|user|]\nAnd?[|endofturn|]\n[|assistant|]\n"), "{text}");
    }

    #[test]
    fn a_conversation_without_tools_and_rules_has_nothing_added() {
        let chat = Chat { messages: vec![json!({"role": "user", "content": "Hi"})], ..Chat::default() };
        assert_eq!(
            Family::ChatMl.write(&chat, false),
            "<|im_start|>user\nHi<|im_end|>\n<|im_start|>assistant\n"
        );
        assert_eq!(
            Family::Gemma.write(&chat, false),
            "<start_of_turn>user\nHi<end_of_turn>\n<start_of_turn>model\n"
        );
    }
}

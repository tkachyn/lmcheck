//! Searches that leave out parts of a request, to find the few without which the answer is good.

use serde_json::Value;

use super::controls::Reason;
use super::investigation::{Investigation, MAX_SEARCH, advice};
use super::lab::MOST_TOKENS;
use super::losses::into_last_message;
use super::mistake::{Mistake, fits_exactly, is_tool};
use super::orders::Order;
use super::parts::{self, Definition, RuleKind, Unit};
use super::search::{is_fewer, isolate, minimise};
use super::short::is_long;
use super::spoiled::share_of_thoughts;
use super::suspects::{are_rows, suspects};
use super::{CauseKind, Progress};
use crate::http::Failure;
use crate::options::tool_name;
use crate::report::{Fix, FixKind};
use crate::session::{is_rules, text_of};
use crate::text::{clean, mentions, mentions_in_json};

/// Seeds that no other experiment uses.
const SEEDS: u32 = 5000;
const ADVICE: &str = "Remove this from the request, or change its value, in the settings of the app.";

/// Whether a text has all of these words, if perhaps with other endings or in another order. Numbers are data.
fn repeats(text: &str, words: &str) -> bool {
    const STEM: usize = 4;
    let stems = |text: &str| -> Vec<String> {
        let words = text.split(|letter: char| !letter.is_alphanumeric()).filter(|word| !word.is_empty());
        words.map(|word| word.to_lowercase().chars().take(STEM).collect()).collect()
    };
    let (known, wanted) = (stems(text), stems(words));
    !words.contains(|letter: char| letter.is_ascii_digit())
        && wanted.len() > 1
        && wanted.iter().all(|word| known.contains(word))
}

/// The answer as JSON, if it is nothing else.
fn json_in(text: &str) -> Option<Value> {
    let text = text.trim().trim_start_matches("```json").trim_matches('`').trim();
    serde_json::from_str(text).ok()
}

fn names_of(value: &Value) -> Vec<String> {
    value.as_object().into_iter().flat_map(|fields| fields.keys().cloned()).collect()
}

/// Puts the fields of every object that a schema describes into this order, if it has exactly these. Returns whether
/// anything was in another one.
fn sort_fields(schema: &mut Value, order: &[String]) -> bool {
    let Value::Object(rules) = schema else { return false };
    let mut is_changed = false;
    if let Some(Value::Object(fields)) = rules.get_mut("properties") {
        let has_all = order.len() == fields.len() && order.iter().all(|name| fields.contains_key(name));
        if has_all && !fields.keys().eq(order) {
            let sorted = order.iter().filter_map(|name| Some((name.clone(), fields.shift_remove(name)?)));
            *fields = sorted.collect::<Vec<_>>().into_iter().collect();
            is_changed = true;
        }
    }
    let inner = rules.iter_mut().filter(|(name, _)| matches!(name.as_str(), "schema" | "json_schema"));
    inner.fold(is_changed, |is_changed, (_, rule)| sort_fields(rule, order) || is_changed)
}

/// Whether a text says what must not be done.
fn forbids(text: &str) -> bool {
    const WORDS: [&str; 7] = ["not", "never", "no", "without", "avoid", "don't", "cannot"];
    let text = text.to_lowercase().replace('\u{2019}', "'");
    text.split(|letter: char| !letter.is_alphanumeric() && letter != '\'').any(|word| WORDS.contains(&word))
}

impl Investigation<'_> {
    /// Whether the answer cannot be good without this part.
    pub(super) fn is_needed(&self, unit: &Unit) -> bool {
        let Mistake::Lacks(words) = &self.lab.mistake else { return false };
        (parts::says(&self.chat, unit, words) && !self.is_outdated(unit)) || self.is_data(unit)
    }

    /// The parts that the answer does not need.
    pub(super) fn without_needed(&self, units: Vec<Unit>) -> Vec<Unit> {
        let Mistake::Lacks(words) = &self.lab.mistake else { return units };
        let said = parts::said_by_each(&self.chat, &units);
        let units = units.into_iter().zip(said);
        let units = units
            .filter(|(unit, said)| (!mentions(said, words) || self.is_outdated(unit)) && !self.is_data(unit));
        units.map(|(unit, _)| unit).collect()
    }

    /// Whether this is an old version of a text, which has the expected words only in another sentence.
    fn is_outdated(&self, unit: &Unit) -> bool {
        matches!(unit, Unit::Lines(index, start, end) if end - start == 1 && self.outdated.contains(&(*index, *start)))
    }

    /// Whether these are lines of the same table or list as the right answer. Then the model only took the wrong one.
    fn is_data(&self, unit: &Unit) -> bool {
        let Unit::Lines(index, start, end) = unit else { return false };
        (*start..*end).all(|line| self.data.binary_search(&(*index, line)).is_ok())
    }

    /// Whether these are points of a list that have nothing but the wrong word. Without a choice, nobody can choose it, and
    /// that does not make it wrong.
    fn is_only_named(&mut self, found: &[Unit]) -> bool {
        let Mistake::Contains(words) = &self.lab.mistake else { return false };
        let is_name = |unit: &Unit| {
            let said = parts::said_by_each(&self.chat, std::slice::from_ref(unit)).join("");
            let point = said.trim().trim_start_matches(['-', '*', '+', ' ']);
            matches!(unit, Unit::Lines(..))
                && point.trim_end_matches(['.', ',', ';']).eq_ignore_ascii_case(words)
        };
        if found.is_empty() || !found.iter().all(is_name) {
            return false;
        }
        let names = parts::names(&self.chat, found);
        let note = format!(
            "What the model said stands in {names}, as one point of a list. Something else makes it choose that."
        );
        if !self.result.also.contains(&note) {
            self.result.also.push(note);
        }
        true
    }

    /// Notes that the model took its answer from the wrong place, if that is all that a part has to do with it.
    fn is_only_mixed_up(&mut self, found: &[Unit]) -> bool {
        if self.is_only_named(found) {
            return true;
        }
        if found.is_empty() || !found.iter().all(|unit| self.is_data(unit)) {
            return false;
        }
        let right = self.data.iter().find(|(index, line)| {
            let Mistake::Lacks(words) = &self.lab.mistake else { return false };
            parts::says(&self.chat, &Unit::Lines(*index, *line, line + 1), words)
        });
        if let Some((index, line)) = right {
            let taken = parts::names(&self.chat, found);
            let right = parts::names(&self.chat, &[Unit::Lines(*index, *line, line + 1)]);
            let note = format!("The model takes its answer from {taken}. What you expected is in {right}.");
            if !self.result.also.contains(&note) {
                self.result.also.push(note);
            }
        }
        true
    }

    /// Tries the parts first that have words of the wrong answer in them.
    pub(super) fn try_suspects(&mut self) -> Result<bool, Failure> {
        /// How many of them are tried alone if leaving out all of them does not help.
        const ALONE: usize = 2;
        let Some(recorded) = &self.lab.recorded else { return Ok(false) };
        let all = self.without_needed(suspects(
            &self.chat,
            &self.lab.mistake,
            recorded,
            self.question.wrong.as_deref(),
        ));
        // A wrong word is often repeated in calls and results, so leaving out only one place may not be enough.
        if all.len() > 1 && self.seems_gone(&all)? {
            self.shorten_around(&all)?;
            let found = self.smallest(all)?;
            let mut found = self.narrow(found)?;
            self.spare.clear();
            found.sort_by_key(parts::position);
            return self.confirm_suspects(&found);
        }
        if all.len() > 1 && is_long(&self.chat) {
            // One of them alone hardly helps where all of them do not, and a server reads for minutes for each.
            return Ok(false);
        }
        for suspect in all.into_iter().take(ALONE) {
            if !self.seems_gone(std::slice::from_ref(&suspect))? {
                continue;
            }
            let found = self.narrow(vec![suspect])?;
            if self.confirm_suspects(&found)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn confirm_suspects(&mut self, found: &[Unit]) -> Result<bool, Failure> {
        let advice = parts::advice_for_text(&self.chat, found);
        self.confirm(found, CauseKind::Conversation, advice)
    }

    /// The one of a few parts that makes the difference, if there is exactly one. A search keeps the others if the mistake
    /// comes up a single time without that one.
    fn only_one(&self, found: &[Unit]) -> Result<Vec<Unit>, Failure> {
        /// More of them were hardly kept by chance.
        const FEW: usize = 3;
        let mut helps = Vec::new();
        if (2..=FEW).contains(&found.len()) {
            for one in found.iter().map(std::slice::from_ref) {
                let change = format!("Without only {}", parts::brief_names(&self.chat, one));
                let (mistakes, answers) = self.lab.count(&self.without(one), &change)?;
                if is_fewer(self.lab.before, (mistakes, answers)) && mistakes * 2 < answers {
                    helps.push(one);
                }
            }
        }
        Ok(if let [one] = helps.as_slice() { one.to_vec() } else { found.to_vec() })
    }

    /// Tries once more what a search has found. Returns whether it makes the difference.
    pub(super) fn confirm(
        &mut self,
        found: &[Unit],
        kind: CauseKind,
        advice_text: &str,
    ) -> Result<bool, Failure> {
        if kind == CauseKind::Conversation && self.is_only_mixed_up(found) {
            return Ok(false);
        }
        let found = &self.only_one(found)?;
        let names = parts::names(&self.chat, found);
        if let (Mistake::Contains(words), CauseKind::Conversation) = (&self.lab.mistake, kind)
            && !is_tool(&self.chat, words)
            && (!parts::say(&self.chat, found, words) || are_rows(&self.chat, found))
        {
            let words = words.clone();
            if self.is_never_forbidden(found, &words, &names)? {
                return Ok(true);
            }
            // Without the numbers, a model cannot add them up wrongly, and without a row, it cannot take it for another one.
            // That does not make them wrong.
            let summary = format!("The mistake comes up only together with {names}.");
            let text = "Look whether this text is right. If it is, the model draws the wrong conclusion from it: ask \
                        again with --expected and the right answer, and culp can look for what helps.";
            return self.confirm_as(found, kind, summary, advice(FixKind::Request, text, false));
        }
        if self.lab.takes_any_form {
            let summary = format!(
                "The mistake comes up only together with {names}. Without that, the model gives another kind of answer."
            );
            let text = "Look whether this text is right, and correct it if it is not. If you do not want the other kind of \
                        answer, ask again with --expected and the right one.";
            return self.confirm_as(found, kind, summary, advice(FixKind::Request, text, false));
        }
        let summary = format!("The model is led to the mistake by {names}.");
        self.confirm_as(found, kind, summary, advice(FixKind::Request, advice_text, true))
    }

    /// For words that the model takes over from a text that is right: whether it leaves them out if the request says so.
    fn is_never_forbidden(&mut self, found: &[Unit], words: &str, names: &str) -> Result<bool, Failure> {
        let is_source = |text: &String| repeats(text, words) && !forbids(text);
        let Some(text) = parts::quote(&self.chat, found).filter(is_source) else {
            return Ok(false);
        };
        let rule =
            format!("Do not write \"{words}\" in the answer, and nothing else that was not asked for.");
        let Some(index) = parts::question(&self.chat) else { return Ok(false) };
        let mut chat = self.chat.clone();
        if let Some(message) = chat.messages.get_mut(index) {
            let asked = text_of(message).unwrap_or_default();
            parts::set_text(message, &format!("{asked}\n\n{rule}"));
        }
        if !self.try_change(&chat, "With a sentence that forbids the wrong words".to_owned())? {
            return Ok(false);
        }
        self.result.quote = Some(clean(&text, 160));
        self.conclude(
            CauseKind::Conversation,
            format!(
                "The request does not say clearly that the answer must not have this, and the model takes the words over from \
                 {names}. With a sentence at the end that says so, it gives a good answer."
            ),
            advice(
                FixKind::Request,
                "Say in the request what the answer may have in it and what not, such as \"Output only the result, without an \
                 introduction or an explanation\".",
                true,
            ),
        );
        Ok(true)
    }

    pub(super) fn confirm_as(
        &mut self,
        found: &[Unit],
        kind: CauseKind,
        summary: String,
        fix: Fix,
    ) -> Result<bool, Failure> {
        let is_reason = self.is_reason(found, kind, summary, fix)?;
        self.unchecked = None;
        Ok(is_reason)
    }

    fn is_reason(
        &mut self,
        found: &[Unit],
        kind: CauseKind,
        summary: String,
        fix: Fix,
    ) -> Result<bool, Failure> {
        self.say(Progress::Step("counting once more, to be sure"));
        let change = format!("Without {}", parts::names(&self.chat, found));
        let counts = self.lab.count(&parts::without(&self.chat, found), &change)?;
        self.unchecked = (counts.0 == 0).then(|| change.clone());
        if !self.judge(change, counts)? {
            return Ok(false);
        }
        if kind == CauseKind::Tools && self.helps_as_text(found)? {
            return Ok(true);
        }
        let is_tool =
            |unit: &Unit| matches!(unit, Unit::Tool(_) | Unit::Descriptions(_) | Unit::Description(..));
        if kind == CauseKind::Tools && found.iter().all(is_tool) && self.are_too_many_tools(found)? {
            return Ok(true);
        }
        if kind == CauseKind::Conversation {
            if self.is_written_differently(found)? || self.is_about_thoughts(found)? {
                return Ok(true);
            }
            match self.find_reason(found)? {
                Reason::Content => {}
                Reason::Another => return Ok(true),
                Reason::Unknown => return Ok(false),
            }
        }
        self.result.quote = parts::quote(&self.chat, found);
        self.conclude(kind, summary, fix);
        Ok(true)
    }

    /// For a server that does not show what it makes of the tools: whether the model does it right as soon as the request says
    /// once more, in plain text, what it says about them already. Then that is right, and the model gets something else.
    fn helps_as_text(&mut self, found: &[Unit]) -> Result<bool, Failure> {
        if self.engine.cannot_render(&self.chat).is_none() {
            return Ok(false);
        }
        let mut tools: Vec<usize> = Vec::new();
        for unit in found {
            let (Unit::Tool(tool)
            | Unit::Descriptions(tool)
            | Unit::Description(tool, _)
            | Unit::Rules(Definition::Tool(tool), _)) = unit
            else {
                return Ok(false);
            };
            tools.extend((!tools.contains(tool)).then_some(*tool));
        }
        // Two tools can say the same, so the one that the model chose in place of the right one belongs to it.
        let chosen = self.lab.recorded.iter().flat_map(|answer| &answer.calls).map(|call| call.name.as_str());
        let chosen: Vec<_> = chosen.collect();
        let others = self.chat.tools.iter().enumerate();
        let others = others.filter(|(_, tool)| tool_name(tool).is_some_and(|name| chosen.contains(&name)));
        let others: Vec<_> = others.map(|(index, _)| index).filter(|index| !tools.contains(index)).collect();
        tools.extend(others);
        let texts = tools.iter().filter_map(|index| {
            let tool = self.chat.tools.get(*index)?;
            let name = tool_name(tool)?;
            let about = |value: &Value| value.get("description").and_then(Value::as_str).map(str::to_owned);
            let own = tool.get("function").and_then(about).map(|text| format!("The tool {name}: {text}"));
            let fields = tool.pointer("/function/parameters/properties").and_then(Value::as_object);
            let fields = fields.into_iter().flatten();
            let fields =
                fields.filter_map(|(field, schema)| Some(format!("{field} of {name}: {}", about(schema)?)));
            Some(own.into_iter().chain(fields).collect::<Vec<_>>().join("\n"))
        });
        let texts: Vec<_> = texts.filter(|text| !text.is_empty()).collect();
        if texts.is_empty() {
            return Ok(false);
        }
        let texts = [format!("About the tools:\n{}", texts.join("\n"))];
        let what = match tools.len() {
            1 => "this tool",
            _ => "these tools",
        };
        let Some(chat) = into_last_message(&self.chat, &texts) else { return Ok(false) };
        let change = format!("With what the app says about {what} once more, in the last message");
        if !self.try_change(&chat, change)? {
            return Ok(false);
        }
        self.conclude(
            CauseKind::OnTheWay,
            format!(
                "The model does it as soon as a message says once more what your app says about {what}. Either the server \
                 changes the definitions of tools, which it does not show, or the model does not pay enough attention to \
                 them."
            ),
            advice(
                FixKind::Request,
                "Say in the system prompt as well what these tools and their fields are for. If you can, look at the chat \
                 template of the server, and at any program between it and your app that changes the tools.",
                true,
            ),
        );
        self.is_only_likely();
        Ok(true)
    }

    pub(super) fn search_settings(&mut self) -> Result<bool, Failure> {
        let mut settings = parts::settings(&self.chat);
        if self.lab.mistake == Mistake::Marks || self.lab.mistake.unwanted_words().is_some() {
            // The limit only ends the answer, which would get more of what is wrong without it.
            settings.retain(|unit| parts::limit(&self.chat, std::slice::from_ref(unit)).is_none());
        }
        if settings.is_empty() {
            return Ok(false);
        }
        let all = parts::names(&self.chat, &settings);
        let cut_off = self.lab.cut_off.get();
        let helps = self.may_help(&settings)?;
        let limits =
            settings.iter().filter(|unit| parts::limit(&self.chat, std::slice::from_ref(unit)).is_some());
        let limits: Vec<_> = limits.cloned().collect();
        if !helps && !limits.is_empty() && self.lab.cut_off.get() > cut_off {
            if self.never_stops()? {
                return Ok(true);
            }
            if self.lab.recorded.as_ref().is_some_and(|recorded| recorded.is_cut_off) {
                return self.raise_limit(&limits);
            }
            // The recorded answer came to its end, and now one goes on and on. Damaged models do that.
            if self.is_damaged()? || self.is_broken()? {
                return Ok(true);
            }
        }
        if helps {
            let found = minimise(settings, MAX_SEARCH, |some| self.seems_gone(some))?;
            if self.blame_limit(&found)? {
                return Ok(true);
            }
            let found = self.find_entry(found)?;
            if self.forbids_only_a_token(&found)? || self.limits_the_answer(&found)? {
                return Ok(true);
            }
            return self.confirm(&found, CauseKind::Settings, ADVICE);
        }
        if self.search_single_settings(&settings)? {
            return Ok(true);
        }
        self.stays_without(&all);
        Ok(false)
    }

    /// Leaves out one setting at a time. One can lead to the mistake while another one keeps the model from making more of
    /// them, and then nothing is better without both.
    fn search_single_settings(&mut self, settings: &[Unit]) -> Result<bool, Failure> {
        /// Every setting takes a few answers.
        const MOST: usize = 6;
        if settings.len() < 2 {
            return Ok(false);
        }
        for unit in settings.iter().take(MOST) {
            let unit = std::slice::from_ref(unit);
            if self.may_help(unit)?
                && !self.blame_limit(unit)?
                && !self.confirm(unit, CauseKind::Settings, ADVICE)?
            {
                continue;
            }
            if self.result.cause.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn blame_limit(&mut self, found: &[Unit]) -> Result<bool, Failure> {
        let Some(limit) = parts::limit(&self.chat, found) else { return Ok(false) };
        let share = self.lab.recorded.as_ref().and_then(share_of_thoughts).filter(|share| *share > 50);
        let (more, fix) = match share {
            Some(share) => (
                format!(" The model thinks first, and its thoughts took {share} % of that."),
                "Raise the limit for the length of an answer in the settings of the app by several times, or switch the \
                 thinking off.",
            ),
            None => {
                (String::new(), "Raise the limit for the length of an answer in the settings of the app.")
            }
        };
        let summary = format!("The answer was cut off at {limit} tokens, the limit that the app sets.{more}");
        self.confirm_as(found, CauseKind::Settings, summary, advice(FixKind::Request, fix, true))
    }

    /// Without the limit of the app, the model reached the one of the attempts. So nothing is known about it yet.
    fn raise_limit(&mut self, limits: &[Unit]) -> Result<bool, Failure> {
        let before = self.lab.allow(MOST_TOKENS);
        if self.may_help(limits)? && self.blame_limit(limits)? {
            return Ok(true);
        }
        self.lab.allow(before);
        self.result.also.push(format!(
            "The app limits the length of an answer. That is not all: the model did not get to a good answer with \
             {MOST_TOKENS} tokens either."
        ));
        Ok(false)
    }

    /// The values that matter, if the setting that was found has several.
    fn find_entry(&self, found: Vec<Unit>) -> Result<Vec<Unit>, Failure> {
        let entries = parts::entries(&self.chat, &found);
        if entries.is_empty() || !self.seems_gone(&entries)? {
            return Ok(found);
        }
        minimise(entries, MAX_SEARCH, |some| self.seems_gone(some))
    }

    /// Servers let the model write only what the form of the answer allows. It has to take a wrong value if the right one is
    /// not allowed.
    fn limits_the_answer(&mut self, found: &[Unit]) -> Result<bool, Failure> {
        const FORMS: [&str; 2] = ["response_format", "format"];
        if let [Unit::Setting(name)] = found
            && FORMS.contains(&name.as_str())
        {
            if self.change_order_of_fields()? {
                return Ok(true);
            }
            if self.is_good_answer_allowed(found)? && self.blame_form_of_server(found, "")? {
                // Which rule it is remains open.
                self.is_only_likely();
                return Ok(true);
            }
            return Ok(false);
        }
        let [unit @ Unit::Rules(..)] = found else { return Ok(false) };
        let Some(rule) = parts::rule(&self.chat, unit) else { return Ok(false) };
        let field = rule.argument.trim_end_matches(" of the answer");
        let (limit, text) = match rule.kind {
            RuleKind::Values => (
                format!("allows only some values for {field}"),
                "Look whether the right value is in this list, and add it if it is not.",
            ),
            RuleKind::Type(name) => (
                format!("says that {field} is {name}"),
                "Look whether the right value fits this type, and correct the type if it does not.",
            ),
            RuleKind::Other => (
                format!("limits what {field} can be"),
                "Look whether these limits allow the right value, and correct them if they do not.",
            ),
        };
        if self.is_good_answer_allowed(found)? {
            return self.blame_form_of_server(found, &format!(", at {field}"));
        }
        let summary = format!(
            "The form that your app sets for the answer {limit}, and the model makes the mistake only because of that."
        );
        self.confirm_as(found, CauseKind::Settings, summary, advice(FixKind::Request, text, false))
    }

    fn blame_form_of_server(&mut self, found: &[Unit], place: &str) -> Result<bool, Failure> {
        let summary = format!(
            "The server applies the form that your app sets for the answer wrongly{place}. Without the rules for it, the \
             model writes a good answer, and that keeps every rule of the form."
        );
        let text = "Update the server, or let it use another program for the form of answers if it has one, such as \
                    --structured-outputs-config in vLLM. Until then, let the app send a simpler form at this place.";
        self.confirm_as(found, CauseKind::Ignored, summary, advice(FixKind::Option, text, false))
    }

    /// Whether the model answers right if the fields of the form stand in the order in which it writes them by itself. A
    /// server demands the order of the form, and a result that comes before the reason for it is a guess.
    fn change_order_of_fields(&mut self) -> Result<bool, Failure> {
        const FORMS: [&str; 2] = ["response_format", "format"];
        let mut free = self.chat.clone();
        for name in FORMS {
            free.extra.shift_remove(name);
        }
        let answer = self.lab.answer(&free, 1)?;
        let Some(Value::Object(own)) = json_in(&answer.text) else { return Ok(false) };
        let order: Vec<_> = own.keys().cloned().collect();
        let mut chat = self.chat.clone();
        let forms = chat.extra.iter_mut().filter(|(name, _)| FORMS.contains(&name.as_str()));
        if !forms.fold(false, |is_changed, (_, form)| sort_fields(form, &order) || is_changed) {
            return Ok(false);
        }
        let first = clean(order.first().map_or("", String::as_str), 60);
        let change = format!(
            "With {first} as the first field in the form of the answer, as the model writes it by itself"
        );
        if !self.lab.may_help(&chat, &change)? || !self.try_change(&chat, change)? {
            return Ok(false);
        }
        self.conclude(
            CauseKind::Settings,
            format!(
                "The form that your app sets for the answer makes the model write its fields in another order than it does by \
                 itself. With {first} as the first field, it gives a good answer."
            ),
            advice(
                FixKind::Request,
                "Put the fields of the form into the order in which a person would find the answer: first the facts and \
                 reasons, then the result.",
                true,
            ),
        );
        Ok(true)
    }

    /// Whether the good answers that the model gives without these rules keep the whole form, rules included.
    fn is_good_answer_allowed(&self, rules: &[Unit]) -> Result<bool, Failure> {
        const ANSWERS: u32 = 3;
        let forms = Order::all(&self.chat);
        let Some(schema) = forms.iter().find_map(|order| match order {
            Order::Json(schema) => schema.as_ref(),
            _ => None,
        }) else {
            return Ok(false);
        };
        let chat = self.without(rules);
        let mut allowed = 0;
        for seed in 1..=ANSWERS {
            let answer = self.lab.answer(&chat, seed)?;
            if !self.lab.mistake.is_corrected_by(&answer, &self.chat) {
                continue;
            }
            let value = json_in(&answer.text);
            // A server that keeps to the form lets no model think before it answers, or write the fields in its own order.
            let is_free = !answer.reasoning.trim().is_empty()
                || value.as_ref().is_some_and(|value| sort_fields(&mut schema.clone(), &names_of(value)));
            if is_free || value.and_then(|value| fits_exactly(schema, &value)) != Some(true) {
                return Ok(false);
            }
            allowed += 1;
        }
        Ok(allowed > 1)
    }

    /// Lists of forbidden tokens are made for one model, and the same numbers mean something else for another one.
    fn forbids_only_a_token(&mut self, found: &[Unit]) -> Result<bool, Failure> {
        let [unit] = found else { return Ok(false) };
        let Some(token) = parts::token(&self.chat, unit) else { return Ok(false) };
        let text = self.engine.text_of_token(token)?.map(|text| crate::text::clean(&text, 40));
        let means = text.map(|text| format!(", which is \"{text}\" for this model")).unwrap_or_default();
        let summary =
            format!("The model is led to the mistake by {}{means}.", parts::names(&self.chat, found));
        let advice = advice(
            FixKind::Request,
            "Remove this token from logit_bias in the settings of the app. The numbers of tokens differ between models, \
             so such a list has to be made for each of them.",
            true,
        );
        self.confirm_as(found, CauseKind::Settings, summary, advice)
    }

    pub(super) fn search_conversation(&mut self) -> Result<bool, Failure> {
        let texts = parts::texts(&self.chat);
        if texts.is_empty() {
            return Ok(false);
        }
        let mut searched = texts;
        let mut is_led = self.may_help(&searched)?;
        if !is_led && let Mistake::Lacks(words) = &self.lab.mistake {
            // Without the words themselves no answer can be good, whatever else is wrong.
            let others = parts::texts_without(&self.chat, words, &self.data, &self.outdated);
            if !others.is_empty() && others != searched && self.may_help(&others)? {
                (searched, is_led) = (others, true);
            }
        }
        let texts = searched;
        if is_led {
            let mut last = Vec::new();
            // A lucky answer can lead the search to a harmless part, so it gets a second chance.
            for _ in 0..2 {
                let found = self.smallest(texts.clone())?;
                let found = self.narrow(found)?;
                if found == last || found == texts {
                    break;
                }
                if self.is_only_mixed_up(&found) {
                    return Ok(false);
                }
                let advice = parts::advice_for_text(&self.chat, &found);
                if self.confirm(&found, CauseKind::Conversation, advice)? {
                    return Ok(true);
                }
                last = found;
                self.lab.take_other_seeds();
            }
            // Several parts can lead to the mistake together, and then one of them is not enough.
            let advice = parts::advice_for_text(&self.chat, &texts);
            return self.confirm(&texts, CauseKind::Conversation, advice);
        }
        self.stays_without("everything that was said before the last question");
        self.shorten(texts)?;
        Ok(false)
    }

    /// Goes on without the parts of the conversation that make no difference, because a server has to read everything again
    /// that stands behind a change. The system prompt stays, because it is searched later.
    fn shorten(&mut self, texts: Vec<Unit>) -> Result<(), Failure> {
        let mut spare = match &self.lab.mistake {
            Mistake::Lacks(words) => parts::texts_without(&self.chat, words, &self.data, &self.outdated),
            _ => texts,
        };
        if self.chat.messages.first().is_some_and(is_rules) {
            spare.retain(|unit| parts::position(unit).0 != 0);
        }
        if spare.is_empty() {
            return Ok(());
        }
        let change = format!("Without {}", parts::brief_names(&self.chat, &spare));
        self.lab.checks += 1;
        let short = parts::without(&self.chat, &spare);
        if !self.lab.is_usually_good(&short, &change, SEEDS + self.lab.checks)? {
            self.spare = spare;
        }
        Ok(())
    }

    /// Leaves out everything else that these parts do not need to make the difference, for as long as they are searched.
    fn shorten_around(&mut self, found: &[Unit]) -> Result<(), Failure> {
        let mut spare = self.without_needed(parts::pieces(&self.chat));
        spare.retain(|unit| !found.iter().any(|one| parts::contains(one, unit)));
        if spare.is_empty() {
            return Ok(());
        }
        let mut gone = [spare.as_slice(), found].concat();
        gone.sort_by_key(parts::position);
        let change = |units: &[Unit]| format!("Without {}", parts::brief_names(&self.chat, units));
        let seed = SEEDS + self.lab.checks;
        if !self.lab.is_usually_good(&parts::without(&self.chat, &spare), &change(&spare), seed)?
            && self.lab.is_usually_good(&parts::without(&self.chat, &gone), &change(&gone), seed)?
        {
            self.spare = spare;
        }
        self.lab.checks += 1;
        Ok(())
    }

    /// Searches the rest of the request once more without having left out anything. Something that the model needs may have
    /// been missing. If it cannot even answer the question alone, that would be in vain.
    pub(super) fn search_whole_request(&mut self) -> Result<bool, Failure> {
        let Mistake::Lacks(words) = &self.lab.mistake else { return Ok(false) };
        if std::mem::take(&mut self.spare).is_empty() {
            return Ok(false);
        }
        let Some(chat) = parts::alone(&self.chat, words, is_tool(&self.chat, words)) else {
            return Ok(false);
        };
        Ok(self.lab.may_help(&chat, "With nothing but the question and what it needs")?
            && (self.search_descriptions()? || self.search_tools()? || self.search_system_prompt()?))
    }

    /// The few of these parts without which the mistake is gone. A single answer can go wrong for another reason, so what is
    /// left is looked at once more with other seeds.
    fn smallest(&mut self, units: Vec<Unit>) -> Result<Vec<Unit>, Failure> {
        if let Some(found) = self.isolated(&units)? {
            return Ok(found);
        }
        let count = units.len();
        let mut found = minimise(units, MAX_SEARCH, |some| self.seems_gone(some))?;
        if (2..count).contains(&found.len()) {
            self.lab.take_other_seeds();
            found = minimise(found, MAX_SEARCH, |some| self.seems_gone(some))?;
        }
        Ok(found)
    }

    /// The same, but with all harmless parts left out while it searches. That is much quicker in a long conversation. Nothing
    /// if more parts than a few matter.
    fn isolated(&mut self, units: &[Unit]) -> Result<Option<Vec<Unit>>, Failure> {
        const MOST_PARTS: usize = 3;
        let divided = |unit: &Unit| match unit {
            Unit::Message(index) => parts::lines(&self.chat, *index),
            _ => parts::one_by_one(unit),
        };
        let mut found: Vec<Unit> = Vec::new();
        for _ in 0..MOST_PARTS {
            let is_rest = |unit: &Unit| !found.iter().any(|one| one == unit);
            let rest = units.iter().filter(|unit| is_rest(unit)).cloned().collect();
            let mut gone = found.clone();
            let mut seed = SEEDS + self.lab.checks;
            let next = isolate(rest, &mut gone, divided, |some| {
                let mut some = some.to_vec();
                some.sort_by_key(parts::position);
                let change = format!("Without {}", parts::brief_names(&self.chat, &some));
                seed += 1;
                self.lab.is_usually_good(&self.without(&some), &change, seed)
            })?;
            self.lab.checks += 1;
            let Some(next) = next else { return Ok(None) };
            found.push(next);
            found.sort_by_key(parts::position);
            if self.seems_gone(&found)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// The lines that matter in whole messages, if leaving out all of their lines helps as well.
    fn narrow(&mut self, found: Vec<Unit>) -> Result<Vec<Unit>, Failure> {
        let of_message = |index: &usize| parts::lines_or_all(&self.chat, *index);
        let lines: Vec<_> = found
            .iter()
            .flat_map(|unit| match unit {
                Unit::Message(index) => of_message(index),
                Unit::Exchange(first) => {
                    let both = [of_message(first), of_message(&(first + 1))].concat();
                    // An answer without its question would be another example.
                    if both.len() > 2 { both } else { vec![unit.clone()] }
                }
                _ => vec![unit.clone()],
            })
            .collect();
        if lines == found {
            return Ok(found);
        }
        for _ in 0..2 {
            if self.seems_gone(&lines)? {
                return self.find_lines(lines);
            }
            self.lab.take_other_seeds();
        }
        Ok(found)
    }

    /// The lines that matter. A long text is divided into pieces of several lines first.
    fn find_lines(&mut self, lines: Vec<Unit>) -> Result<Vec<Unit>, Failure> {
        let found = self.smallest(lines)?;
        let single: Vec<_> = found.iter().flat_map(parts::one_by_one).collect();
        if single.len() == found.len() { Ok(found) } else { self.smallest(single) }
    }

    /// Without all of its instructions, a model can make the same mistake for another reason. So only some of the lines
    /// are left out at once, which takes the most steps of all searches.
    pub(super) fn search_system_prompt(&mut self) -> Result<bool, Failure> {
        let lines = parts::system_lines(&self.chat);
        if lines.is_empty() || self.cannot_know()? {
            return Ok(false);
        }
        if let Some(found) = self.search_some(&lines)? {
            let advice = parts::advice_for_text(&self.chat, &found);
            return self.confirm(&found, CauseKind::Conversation, advice);
        }
        self.stays_without("any part of the system prompt");
        Ok(false)
    }

    pub(super) fn search_tools(&mut self) -> Result<bool, Failure> {
        let tools = parts::spare_tools(&self.chat, &self.lab.mistake);
        if tools.is_empty() || self.cannot_know()? {
            return Ok(false);
        }
        // Without all of them the model may have none that it needs, so only some are left out at once.
        if let Some(found) = self.search_some(&tools)? {
            let advice = "Switch this off in the app if you do not need it.";
            return self.confirm(&found, CauseKind::Tools, advice);
        }
        self.stays_without(if tools.len() == 1 { "the other tool" } else { "the other tools" });
        Ok(false)
    }

    pub(super) fn search_descriptions(&mut self) -> Result<bool, Failure> {
        let units = parts::descriptions(&self.chat);
        if units.is_empty() {
            return Ok(false);
        }
        let found = if self.may_help(&units)? {
            Some(minimise(units, MAX_SEARCH, |some| self.seems_gone(some))?)
        } else {
            self.search_some(&units)?
        };
        if let Some(mut found) = found {
            if let [Unit::Descriptions(tool)] = found.as_slice() {
                let single = parts::single_descriptions(&self.chat, *tool);
                if single.len() > 1 && self.seems_gone(&single)? {
                    found = minimise(single, MAX_SEARCH, |some| self.seems_gone(some))?;
                }
            }
            let advice = if found.len() > 3 {
                "Look what the app says about these tools, switch off those that you do not need, or shorten the texts."
            } else {
                "Correct what the app says about these tools, and look whether the texts of two tools were mixed up."
            };
            return self.confirm(&found, CauseKind::Tools, advice);
        }
        self.stays_without("what the app says about its tools");
        Ok(false)
    }

    /// Looks at what the app says about the field that the wrong value is in, such as another unit than the tool takes.
    pub(super) fn search_used_field(&mut self) -> Result<bool, Failure> {
        let (Mistake::Contains(words), Some(recorded)) = (&self.lab.mistake, &self.lab.recorded) else {
            return Ok(false);
        };
        let Some((call, field)) = recorded.calls.iter().find_map(|call| {
            let arguments = serde_json::from_str::<Value>(&call.arguments).ok()?;
            let (field, _) = arguments
                .as_object()?
                .iter()
                .find(|(_, value)| mentions_in_json(&value.to_string(), words))?;
            Some((call, field.clone()))
        }) else {
            return Ok(false);
        };
        let Some(tool) = self.chat.tools.iter().position(|tool| tool_name(tool) == Some(&call.name)) else {
            return Ok(false);
        };
        let end = format!("/properties/{}", field.replace('~', "~0").replace('/', "~1"));
        let mut found = parts::single_descriptions(&self.chat, tool);
        found.retain(|unit| matches!(unit, Unit::Description(_, place) if place.ends_with(&end)));
        if found.is_empty() || !self.may_help(&found)? {
            return Ok(false);
        }
        self.confirm(&found, CauseKind::Tools, "Correct what the app says about this field of the tool.")
    }

    /// Searches once more for words that should not be there, now with every answer that does not have them. Before, one of
    /// another kind did not count, because it can also mean that the model no longer knows its task.
    pub(super) fn search_other_forms(&mut self) -> Result<bool, Failure> {
        if self.lab.mistake.unwanted_words().is_none() {
            return Ok(false);
        }
        self.lab.takes_any_form = true;
        self.spare.clear();
        let ruled_out = self.result.ruled_out.clone();
        let is_found =
            self.search_conversation()? || self.search_system_prompt()? || self.search_last_message()?;
        self.lab.takes_any_form = false;
        self.result.ruled_out = ruled_out;
        if is_found {
            // It only stayed in the answers of the same kind.
            self.result.ruled_out.retain(|text| !text.starts_with("The mistake stays without"));
        }
        Ok(is_found)
    }

    /// Apps add files and reminders to what the user said.
    pub(super) fn search_last_message(&mut self) -> Result<bool, Failure> {
        let lines =
            parts::question(&self.chat).map(|index| parts::lines(&self.chat, index)).unwrap_or_default();
        if lines.is_empty() || self.cannot_know()? {
            return Ok(false);
        }
        if let Some(found) = self.search_some(&lines)? {
            return self.confirm(&found, CauseKind::Conversation, "Change this text, or leave it out.");
        }
        self.stays_without("any part of the last message");
        Ok(false)
    }

    /// Looks for a part of `units` without which the answer is good, when leaving out all of them would take away too
    /// much.
    fn search_some(&mut self, units: &[Unit]) -> Result<Option<Vec<Unit>>, Failure> {
        for parts in [2, 4, 8] {
            if units.is_empty() || (parts > 2 && parts > units.len()) {
                break;
            }
            let size = units.len().div_ceil(parts);
            // Pieces that overlap, because what belongs together can lie across the middle.
            for start in (0..units.len()).step_by(size.div_ceil(2)) {
                let some = units.get(start..(start + size).min(units.len())).unwrap_or_default();
                let is_rest = start > 0 && some.len() < size;
                // A model without any tool cannot use one.
                let is_everything =
                    self.chat.tools.len() == some.len() && matches!(some, [Unit::Tool(_), ..]);
                if !is_rest && !is_everything && self.seems_gone(some)? {
                    return self.find_lines(some.to_vec()).map(Some);
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_line_that_forbids_something_is_told_from_one_that_says_it() {
        assert!(forbids("Do not mention prices or discounts."));
        assert!(forbids("Don\u{2019}t write an introduction."));
        assert!(!forbids("The following code was noted as an edit:"));
    }

    #[test]
    fn fields_are_sorted_only_where_all_of_them_are_known() {
        let order = ["why".to_owned(), "what".to_owned()];
        let inner = json!({"properties": {"what": {}, "why": {}, "who": {}}});
        let mut form =
            json!({"json_schema": {"schema": {"properties": {"what": {"properties": inner}, "why": {}}}}});
        assert!(sort_fields(&mut form, &order));
        let fields = form.pointer("/json_schema/schema/properties").and_then(Value::as_object).unwrap();
        assert!(fields.keys().eq(&order));
        assert!(!sort_fields(&mut form, &order));
        let mut other = json!({"schema": inner});
        assert!(!sort_fields(&mut other, &order));
    }
}

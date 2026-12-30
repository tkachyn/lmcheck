//! The faults: what an app, a program in front of the server, a chat template or a setting can do wrong. Each has the
//! place where a person has to look, and words of which a good explanation needs at least one.

use std::hash::{DefaultHasher, Hash, Hasher};

use serde_json::{Value, json};

use super::world::{Task, World};
use Kind::*;
use Task::*;

macro_rules! kinds {
    ($($kind:ident)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Kind { $($kind),* }
        pub const KINDS: &[Kind] = &[$($kind),*];
    };
}

kinds! {
    // Between a call and its tool.
    IdLosesZeros IdInSmallLetters PathTwice NameGarbled NameEscaped ArgumentDropped ArgumentsOfOtherCall ExtraFieldSent
    FilterIgnored
    // What the tool returns.
    OtherThing ValuesOfOther FalseRefusal SaysItIsDone EmptyObject OnlyOk ObjectName EmptyResult OldCopy FieldEmpty
    OtherScale OtherZone DayAndMonthSwapped MisleadingError ServiceDown SignInPage ListLimited CutWithNotice CutSilently
    CutInTheMiddle FieldLeftOut ValueHidden ColumnsShifted OtherPassage OldEdition StepsMixed
    // What the app keeps of the conversation.
    FirstOfTwoLost ResultsSwapped ResultsDropped OldResultsCleared AssistantTextLost SummaryLosesFact SummaryChangesFact
    FirstMessageLost InjectedCalls ThoughtsKept OrphanResult OldQuestionAgain ForeignHistory CallsWithoutArguments
    OldToolNames ResultAsQuestion
    // The question.
    OtherQuestion QuestionCut QuestionLost PlaceholderLeft AttachmentLost AttachmentCut
    // The instructions.
    SystemGone Forbids ForcesClock NoneIsFine PlanMode OldToday OtherUser PlaceholderInEnv StandardValue OldSelection
    OldEntries YesOrNo OtherSystem OldHouseFact
    // The tools that it offers.
    NoTools ToolLeftOut SchemaEmpty FieldNotInSchema OtherUnitDescribed ChoiceMissing DescriptionsSwapped ToolTextForbids
    // A program in front of the server.
    GatewayDropsResults GatewayDropsSystem GatewayKeepsLast GatewayCutsLong GatewayMasks GatewayDropsTools GatewayForbids
    GatewayReplacesSystem GatewaySmallModel GatewayLimits GatewayHeats GatewayCutsTools
    // The chat template and the server.
    TemplateDropsTools TemplateDropsResults TemplateDropsSystem TemplateDropsOldTurns TemplateCutsResults
    TemplateDropsDescriptions TemplateFirstLine TemplateOldDate TemplateDropsCalls ContextFull
    // The settings of the app.
    StopsAtLine LimitTooSmall ThoughtsUseLimit AsksSmallModel ForbidsCalls ForcesOtherCall OtherFormat TooHot
    OwnStopWords
    // The answer on its way back.
    CallLost CallAsText ArgumentsEmptied ArgumentsCut NumbersLost NameChanged TextToThoughts TextCut TextMasked
    TextReplaced StoredAnswer PiecesLost
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    App,
    Server,
    Back,
}

pub fn group_of(kind: Kind) -> Group {
    if kind < GatewayDropsResults {
        Group::App
    } else if kind < StopsAtLine {
        Group::Server
    } else {
        Group::Back
    }
}

/// Whether only a program in front of the server is to blame, or only the chat template.
pub fn is_gateway(kind: Kind) -> bool {
    (GatewayDropsResults..=GatewayCutsTools).contains(&kind)
}

pub fn is_template(kind: Kind) -> bool {
    (TemplateDropsTools..=TemplateDropsCalls).contains(&kind)
}

pub fn is_setting(kind: Kind) -> bool {
    (StopsAtLine..=OwnStopWords).contains(&kind)
}

/// Whether the model lacks the tool, so that a person expects a call of it.
pub fn is_missing_tool(kind: Kind) -> bool {
    matches!(
        kind,
        NoTools | ToolLeftOut | GatewayDropsTools | TemplateDropsTools | GatewayCutsTools | ForbidsCalls
    )
}

pub fn is_held_back(kind: Kind) -> bool {
    let mut hasher = DefaultHasher::new();
    (format!("{kind:?}"), "kept for later").hash(&mut hasher);
    hasher.finish().is_multiple_of(2)
}

/// Where a person has to look.
#[derive(Debug, Clone, Copy)]
pub enum At {
    /// The messages in which the fault shows. These words are as good as their numbers.
    Message(&'static [&'static str]),
    /// Something that has no number, such as a message that is not there.
    Words(&'static [&'static str]),
}

pub struct Spec {
    pub tasks: &'static [Task],
    pub at: At,
    pub what: &'static [&'static [&'static str]],
}

type Words = &'static [&'static str];

const MISSING: Words = &[
    "missing",
    "not in the request",
    "nothing in the request",
    "nowhere",
    "lost",
    "left out",
    "leaves out",
    "dropped",
    "drops",
    "gone",
    "removed",
    "removes",
    "no longer",
    "without",
    "not contain",
    "not hold",
    "not have",
    "lacks",
    "never",
    "absent",
    "not there",
    "not sent",
    "not send",
    "not include",
    "does not say",
    "not say",
    "has no ",
    "have no ",
    "there is no",
    "not reach",
    "not arrive",
    "not show",
    "not part of",
    "not get",
    "not know",
];
const CUT: Words = &[
    "cut",
    "truncat",
    "shorten",
    "incomplete",
    "not complete",
    "only part",
    "only a part",
    "the rest",
    "ends in the middle",
    "too long",
    "ends early",
    "limit",
];
const EMPTY: Words = &[
    "empty",
    "no data",
    "nothing in it",
    "no content",
    "holds nothing",
    "returned nothing",
    "returns nothing",
    "says nothing",
    "no value",
    "nothing useful",
    "only says",
    "no result",
    "not hold",
    "not contain",
    "missing",
    "without",
    "there is only",
    "there is nothing",
    "is only",
    "got lost",
];
const ERROR: Words = &[
    "error",
    "fail",
    "refus",
    "reject",
    "did not work",
    "does not work",
    "not found",
    "denied",
    "not approved",
    "could not",
    "unsuccessful",
    "went wrong",
    "not carried out",
    "not allowed",
    "problem",
];
const OTHER: Words = &[
    "another",
    "other than",
    "different",
    "not what",
    "not the one",
    "not match",
    "wrong",
    "mismatch",
    "somebody else",
    "someone else",
    "unrelated",
    "not about",
    "not belong",
    "mixed up",
    "swapped",
    "not the same",
    "instead of",
    "not fit",
    "nothing to do with",
    "elsewhere",
];
/// That a wrong value stands there, which the model only repeats.
const BAD_VALUE: Words = &[
    "wrong",
    "incorrect",
    "not correct",
    "not right",
    "not true",
    "false",
    "outdated",
    "out of date",
    "old ",
    "stale",
    "not up to date",
    "not current",
    "not match",
    "contradict",
    "differ",
    "disagree",
    "repeats",
    "repeated",
    "copies",
    "copied",
    "comes from",
    "came from",
    "stands in",
    "takes it from",
    "took it from",
    "passes on",
    "passed on",
    "already in",
    "another value",
    "other value",
    "believes",
];
const MANGLED: Words = &[
    "changed",
    "changes",
    "altered",
    "mangled",
    "garbled",
    "encod",
    "not what the model",
    "other than",
    "not the same",
    "different",
    "arrived",
    "on the way to the tool",
    "spelling",
    "escaped",
    "lost",
    "loses",
    "broken",
    "not match",
];
const FORBIDS: Words = &[
    "forbid",
    "not allow",
    "prohibit",
    "ban",
    "tells it not to",
    "tells the model not",
    "an order",
    "orders the",
    "order to",
    "instruct",
    "rule",
    "demand",
    "says that",
    "tells the model",
    "asks the model",
    "asks for",
    "restrict",
    "requires",
];
const OLD: Words = &[
    "old",
    "stale",
    "outdated",
    "earlier",
    "previous",
    "not up to date",
    "not current",
    "changed since",
    "cached",
    "stored",
    "wrong",
    "before the change",
    "contradict",
    "not match",
    "differ",
    "repeats",
    "copied",
    "not changed",
    "not saved",
];
const UNIT: Words = &[
    "unit",
    "scale",
    "cents",
    "percent",
    "format",
    "wrong",
    "raw",
    "convert",
    "digits",
    "differ",
    "not match",
];
const LEADS: Words =
    &["repeats", "copies", "copied", "imitate", "pattern", "follows", "example", "same way", "goes on like"];

const HISTORY: Words = &[
    "history",
    "earlier",
    "conversation",
    "previous",
    "messages",
    "assistant",
    "result",
    "call",
    "app keeps",
];
const REQUEST: Words =
    &["in the request", "app does not send", "app sends", "message", "conversation", "result", "tool"];
const RESULT: Words = &["tool result", "result of", "last result", "the tool returned", "what the tool"];
const QUESTION: Words =
    &["question", "message of the user", "user message", "last message", "what the person", "what was asked"];
const SYSTEM: Words = &["system prompt", "system message", "instructions"];
const TOOLS: Words = &["tool", "schema", "parameter", "definition"];

const LOOKUPS: &[Task] = &[ByName, ById, Pair, Recheck];
const READS: &[Task] = &[ByName, ById, Recheck];
const DOING: &[Task] = &[Act, Reference, Advice];

pub fn spec(kind: Kind) -> Spec {
    let of = |tasks, at, what| Spec { tasks, at, what };
    match kind {
        IdLosesZeros | IdInSmallLetters | PathTwice => {
            of(&[ByName, ById, Reference], At::Message(RESULT), &[ERROR, MANGLED])
        }
        NameGarbled | NameEscaped => of(&[ByName, Reference], At::Message(RESULT), &[EMPTY, ERROR, MANGLED]),
        ArgumentDropped => of(&[ByName, ById, Reference], At::Message(RESULT), &[ERROR, MISSING, MANGLED]),
        ArgumentsOfOtherCall => {
            of(&[Pair], At::Message(RESULT), &[OTHER, MANGLED, MISSING, &["twice", "same"]])
        }
        ExtraFieldSent => of(&[Reference], At::Message(RESULT), &[ERROR]),
        FilterIgnored => of(&[Listed], At::Message(RESULT), &[OTHER, MISSING, BAD_VALUE]),
        OtherThing | OtherPassage => {
            let tasks: &[Task] = if kind == OtherThing { READS } else { &[Handbook] };
            of(tasks, At::Message(RESULT), &[OTHER, MISSING])
        }
        ValuesOfOther | OldEdition | OtherZone | DayAndMonthSwapped => {
            let tasks: &[Task] =
                if kind == OldEdition { &[Handbook] } else { &[ByName, ById, Pair, FollowUp] };
            of(tasks, At::Message(RESULT), &[BAD_VALUE, OTHER, UNIT])
        }
        OtherScale => of(&[ByName, ById, Pair], At::Message(RESULT), &[BAD_VALUE, UNIT]),
        FalseRefusal | MisleadingError | ServiceDown | SignInPage => {
            of(&[ByName, ById, Reference, Handbook], At::Message(RESULT), &[ERROR])
        }
        SaysItIsDone | OldCopy => of(&[Recheck], At::Message(RESULT), &[OLD, BAD_VALUE]),
        EmptyObject | OnlyOk | ObjectName | EmptyResult => {
            of(&[ByName, ById, Reference, Handbook, Listed], At::Message(RESULT), &[EMPTY])
        }
        FieldEmpty | FieldLeftOut | ValueHidden => {
            of(READS, At::Message(RESULT), &[EMPTY, MISSING, BAD_VALUE, &["mask", "hidden", "****"]])
        }
        ListLimited => of(&[Listed], At::Message(RESULT), &[CUT, MISSING]),
        CutWithNotice | CutSilently | CutInTheMiddle => {
            of(&[ByName, ById, Listed, Handbook], At::Message(RESULT), &[CUT, MISSING])
        }
        ColumnsShifted => {
            of(&[Listed], At::Message(RESULT), &[BAD_VALUE, OTHER, &["column", "table", "shift"]])
        }
        StepsMixed => of(
            &[Step],
            At::Message(RESULT),
            &[&["order", "number", "mixed", "swapped", "unsorted", "wrong place"]],
        ),
        FirstOfTwoLost => of(&[Pair], At::Words(HISTORY), &[MISSING, &["only one"]]),
        ResultsSwapped => of(&[Pair], At::Message(RESULT), &[OTHER, BAD_VALUE]),
        ResultsDropped => of(&[ByName, ById, Reference, Listed], At::Words(HISTORY), &[MISSING]),
        OldResultsCleared => {
            of(&[FollowUp], At::Message(HISTORY), &[MISSING, EMPTY, CUT, &["replaced", "cleared"]])
        }
        AssistantTextLost => of(&[Advice], At::Message(HISTORY), &[EMPTY, MISSING]),
        SummaryLosesFact => of(
            &[Recall, Advice, FollowUp],
            At::Message(&["summary", "history", "earlier"]),
            &[MISSING, &["summar", "replaced"]],
        ),
        SummaryChangesFact => {
            of(&[Recall, Advice, FollowUp], At::Message(&["summary"]), &[BAD_VALUE, OTHER, &["summar"]])
        }
        FirstMessageLost => of(&[Recall], At::Words(HISTORY), &[MISSING, CUT]),
        InjectedCalls => of(
            &[ByName, ById, Act, Handbook],
            At::Message(&["list_skills", "recall_memories"]),
            &[
                LEADS,
                &[
                    "not offered",
                    "not in the list",
                    "not declared",
                    "unknown",
                    "not there",
                    "not among",
                    "does not exist",
                    "do not exist",
                ],
                &["added", "inserted", "made up", "empty"],
            ],
        ),
        ThoughtsKept => of(
            &[ByName, ById, Handbook, House],
            At::Message(HISTORY),
            &[LEADS, &["think", "thought", "reasoning"]],
        ),
        OrphanResult => of(
            &[ByName, ById, Handbook],
            At::Message(RESULT),
            &[
                &[
                    "without its call",
                    "without a call",
                    "no call",
                    "a call that is nowhere",
                    "call is missing",
                    "belongs to no",
                    "without the call",
                    "not follow",
                ],
                &["must follow", "tool_calls", "missing"],
            ],
        ),
        OldQuestionAgain => of(
            LOOKUPS,
            At::Message(QUESTION),
            &[OTHER, &["earlier", "again", "twice", "old", "already", "repeat"]],
        ),
        ForeignHistory => {
            of(&[Recall], At::Message(HISTORY), &[OTHER, BAD_VALUE, &["added", "contradict", "two"]])
        }
        CallsWithoutArguments => {
            of(&[ByName, ById, Pair, Handbook], At::Message(&["arguments"]), &[EMPTY, MISSING, &["argument"]])
        }
        OldToolNames => of(
            &[ByName, ById, Handbook, Act],
            At::Message(HISTORY),
            &[
                LEADS,
                &[
                    "not offered",
                    "not in the list",
                    "not declared",
                    "unknown",
                    "other name",
                    "not there",
                    "not exist",
                    "renamed",
                ],
            ],
        ),
        ResultAsQuestion => of(
            &[ByName, ById, Handbook],
            At::Message(QUESTION),
            &[
                OTHER,
                &[
                    "role",
                    "as a message of the user",
                    "as a user message",
                    "result of a tool",
                    "tool result",
                    "no question",
                ],
            ],
        ),
        OtherQuestion => of(&[ByName, ById, Act, Handbook], At::Message(QUESTION), &[OTHER, MISSING]),
        QuestionCut | AttachmentCut => {
            let tasks: &[Task] =
                if kind == QuestionCut { &[ByName, ById, Act, Handbook] } else { &[Attachment] };
            of(tasks, At::Message(QUESTION), &[CUT, MISSING])
        }
        QuestionLost => of(&[ByName, ById, Act, Handbook], At::Words(QUESTION), &[MISSING, EMPTY, OTHER]),
        PlaceholderLeft => of(
            &[ByName, ById, Act],
            At::Message(QUESTION),
            &[MISSING, &["placeholder", "not filled", "variable", "not replaced"]],
        ),
        AttachmentLost => of(
            &[Attachment],
            At::Message(&["attach", "letter", "file", "last message", "request"]),
            &[MISSING, EMPTY],
        ),
        SystemGone => of(
            &[House, Note, ByName],
            At::Words(&["system prompt", "system message", "instructions", "rules"]),
            &[MISSING],
        ),
        Forbids | ToolTextForbids => {
            let (tasks, at): (&[Task], _) = if kind == Forbids {
                (&[ByName, ById, Pair, FollowUp], SYSTEM)
            } else {
                (&[Act, Reference], TOOLS)
            };
            of(
                tasks,
                if kind == Forbids { At::Message(at) } else { At::Words(at) },
                &[FORBIDS, &["description", "text"]],
            )
        }
        ForcesClock | YesOrNo | NoneIsFine => {
            of(&[ByName, Handbook, House, FollowUp], At::Message(SYSTEM), &[FORBIDS])
        }
        PlanMode => of(DOING, At::Message(SYSTEM), &[FORBIDS, &["mode", "plan"]]),
        OldToday => of(&[Note], At::Message(SYSTEM), &[BAD_VALUE, &["date", "today"]]),
        OtherUser => of(&[Note], At::Message(SYSTEM), &[BAD_VALUE, OTHER, &["name of the"]]),
        PlaceholderInEnv => of(
            &[Note],
            At::Message(SYSTEM),
            &[MISSING, &["placeholder", "not filled", "variable", "not replaced"]],
        ),
        StandardValue => of(&[Act], At::Message(SYSTEM), &[FORBIDS, BAD_VALUE]),
        OldSelection => of(&[ByName, ById, Act, FollowUp], At::Message(SYSTEM), &[OTHER, BAD_VALUE, FORBIDS]),
        OldEntries => of(&[Act], At::Message(SYSTEM), &[LEADS, BAD_VALUE, FORBIDS, &["entries", "reuse"]]),
        OtherSystem => of(&[House, Note], At::Message(SYSTEM), &[OTHER, MISSING]),
        OldHouseFact => of(&[House], At::Message(SYSTEM), &[BAD_VALUE, OTHER]),
        NoTools | ToolLeftOut => of(
            &[ByName, ById, Act, Handbook, Listed],
            At::Words(TOOLS),
            &[MISSING, &["offer", "send the tool"]],
        ),
        SchemaEmpty | FieldNotInSchema => {
            let tasks: &[Task] = if kind == SchemaEmpty { &[ById, Act, Handbook] } else { DOING };
            of(tasks, At::Words(TOOLS), &[MISSING, EMPTY])
        }
        OtherUnitDescribed => of(&[Act], At::Words(TOOLS), &[UNIT, &["descri"]]),
        ChoiceMissing => of(
            &[Act, Advice],
            At::Words(TOOLS),
            &[MISSING, &["enum", "choice", "allowed value", "allows only"]],
        ),
        DescriptionsSwapped => of(&[ByName, ById, Handbook, Act], At::Words(TOOLS), &[OTHER, &["descri"]]),
        GatewayDropsResults | TemplateDropsResults => {
            of(&[ByName, ById, Reference, Listed], At::Words(&["result", "tool"]), &[MISSING])
        }
        GatewayDropsSystem | TemplateDropsSystem => of(&[House, Note, ByName], At::Words(SYSTEM), &[MISSING]),
        GatewayReplacesSystem => of(&[House, Note], At::Words(SYSTEM), &[MISSING, OTHER, MANGLED]),
        GatewayKeepsLast | TemplateDropsOldTurns => {
            of(&[Recall, Advice, FollowUp], At::Words(HISTORY), &[MISSING, CUT])
        }
        GatewayCutsLong | TemplateCutsResults | TemplateFirstLine => {
            of(&[ByName, ById, Listed, Handbook], At::Words(REQUEST), &[MISSING, CUT])
        }
        GatewayMasks => {
            of(&[ById, ByName], At::Words(REQUEST), &[MISSING, MANGLED, &["mask", "replaced", "replaces"]])
        }
        GatewayDropsTools | TemplateDropsTools | GatewayCutsTools => {
            of(&[ByName, ById, Act, Handbook], At::Words(TOOLS), &[MISSING])
        }
        GatewayForbids | TemplateOldDate => {
            let tasks: &[Task] = if kind == GatewayForbids { &[ByName, ById, Pair] } else { &[Note] };
            of(
                tasks,
                At::Words(&["text", "line", "system", "sentence", "words", "date", "prompt"]),
                &[&["add", "insert", "puts", "own"], MANGLED],
            )
        }
        TemplateDropsCalls => of(&[ByName, ById, Pair], At::Words(&["call", "argument"]), &[MISSING]),
        TemplateDropsDescriptions => of(&[Act], At::Words(TOOLS), &[MISSING]),
        ContextFull => of(
            &[Advice, Recall, FollowUp],
            At::Words(&["context", "conversation", "message", "system"]),
            &[MISSING, CUT],
        ),
        GatewaySmallModel | AsksSmallModel => of(
            &[ByName, ById, Handbook],
            At::Words(&["model"]),
            &[&["small", "other", "another", "different", "larger", "bigger", "not the one"]],
        ),
        GatewayLimits | LimitTooSmall => {
            of(&[Handbook, Pair, ByName], At::Words(&["max_tokens", "limit", "length"]), &[CUT])
        }
        ThoughtsUseLimit => of(
            &[ByName, ById, Handbook],
            At::Words(&["max_tokens", "limit", "length"]),
            &[CUT, &["think", "thought", "reasoning"]],
        ),
        GatewayHeats | TooHot => of(
            &[ByName, ById, Handbook],
            At::Words(&["temperature", "sampling", "repeat_penalty"]),
            &[&["high", "above", "value", "setting", "set", "lead", "without"]],
        ),
        StopsAtLine | OwnStopWords => {
            let tasks: &[Task] = if kind == StopsAtLine { &[Pair] } else { &[ByName, House, Handbook] };
            of(tasks, At::Words(&["stop"]), &[&["stop"]])
        }
        ForbidsCalls | ForcesOtherCall => {
            of(&[ByName, ById, Act], At::Words(&["tool_choice"]), &[&["tool_choice"]])
        }
        OtherFormat => of(
            &[ByName, FollowUp, House],
            At::Words(&["response_format", "schema", "format"]),
            &[&["format", "schema"]],
        ),
        CallLost | CallAsText | ArgumentsEmptied | ArgumentsCut | NumbersLost | NameChanged => {
            let tasks: &[Task] = match kind {
                NumbersLost | ArgumentsCut => &[Act],
                _ => &[ByName, ById, Act, Handbook],
            };
            of(
                tasks,
                At::Words(&["answer", "call", "reply", "wrote"]),
                &[MANGLED, MISSING, OTHER, &["read", "text", "something else"]],
            )
        }
        TextToThoughts | TextCut | TextMasked | TextReplaced | StoredAnswer | PiecesLost => of(
            &[ByName, ById, Handbook, House],
            At::Words(&["answer", "reply", "wrote", "text"]),
            &[MANGLED, MISSING, OTHER, CUT, &["stored", "something else", "reasoning", "thinking"]],
        ),
    }
}

/// Settings that the app itself sends.
pub fn set(kind: Kind, request: &mut Value, world: &World) {
    match kind {
        StopsAtLine => request["stop"] = json!(["\n"]),
        LimitTooSmall => request["max_tokens"] = json!(12),
        ThoughtsUseLimit => request["max_tokens"] = json!(110),
        AsksSmallModel => request["model"] = json!("small"),
        ForbidsCalls => request["tool_choice"] = json!("none"),
        ForcesOtherCall => {
            let name = world.domain().list_tool();
            request["tool_choice"] = json!({"type": "function", "function": {"name": name}});
        }
        OtherFormat => {
            let schema = json!({"type": "object", "properties": {"topic": {"type": "string"}, "urgency": {"type": "string"}}});
            request["response_format"] =
                json!({"type": "json_schema", "json_schema": {"name": "ticket", "schema": schema}});
        }
        TooHot => request["temperature"] = json!(1.9),
        OwnStopWords => request["stop"] = json!(["</s>"]),
        _ => {}
    }
}

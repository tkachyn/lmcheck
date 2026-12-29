//! Keeps the answers of the model, so that a command that ran out of time or was stopped can go on where it was, and every
//! idea about a session is compared with the same answers to the recorded request.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use culp_core::{ErrorCode, Failure, HttpTransport, InvalidOption, Options, Reply, Request, Transport};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::{cannot_write, create_private};

/// One line of the file.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Entry {
    Idea { idea: u64 },
    Answer { request: u64, status: u16, body: String },
}

pub struct Remembered {
    server: HttpTransport,
    /// What the server says about itself. After a restart with other settings, old answers are of no use.
    state: RefCell<DefaultHasher>,
    /// What earlier commands got for each request, in this order. The same request can have several answers, and a search
    /// that asks once more wants another one.
    answers: RefCell<HashMap<u64, VecDeque<Reply>>>,
    ideas: Vec<u64>,
    file: RefCell<File>,
    started: Instant,
    limit: Duration,
    last: Cell<Option<Duration>>,
}

/// The same for the same value, in every run of this version.
pub fn number_of(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

impl Remembered {
    /// Continues the file at `path` if `first` is its first line, and begins a new one with this line otherwise. After
    /// `limit`, no other answer is asked for.
    pub fn open(path: &Path, first: &str, options: &Options, limit: Duration) -> Result<Self, InvalidOption> {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mut answers: HashMap<_, VecDeque<_>> = HashMap::new();
        let mut ideas = Vec::new();
        let is_same = text.lines().next() == Some(first);
        // The last line can be incomplete if the program was stopped.
        let entries = text.lines().skip(1).filter(|_| is_same);
        for entry in entries.filter_map(|line| serde_json::from_str(line).ok()) {
            match entry {
                Entry::Idea { idea } => ideas.push(idea),
                Entry::Answer { request, status, body } => {
                    let reply = Reply { status, server: None, body: body.into_bytes() };
                    answers.entry(request).or_default().push_back(reply);
                }
            }
        }
        let failed = |error: std::io::Error| cannot_write(path, &error);
        let mut file = if is_same {
            OpenOptions::new().append(true).open(path).map_err(failed)?
        } else {
            create_private(path)?
        };
        // Also ends a line that is incomplete.
        writeln!(file, "{}", if is_same { "" } else { first }).map_err(failed)?;
        Ok(Self {
            server: HttpTransport::new(options),
            state: RefCell::new(DefaultHasher::new()),
            answers: RefCell::new(answers),
            ideas,
            file: RefCell::new(file),
            started: Instant::now(),
            limit,
            last: Cell::new(None),
        })
    }

    /// The position of an idea among all that were tested, counted from 0.
    pub fn position(&mut self, idea: &str) -> usize {
        let idea = number_of(idea);
        if let Some(position) = self.ideas.iter().position(|one| *one == idea) {
            return position;
        }
        self.ideas.push(idea);
        self.keep(&Entry::Idea { idea });
        self.ideas.len() - 1
    }

    /// How many answers an earlier command left.
    pub fn answers(&self) -> usize {
        self.answers.borrow().values().map(VecDeque::len).sum()
    }

    /// Whether another command could go on from here.
    pub fn has_begun(&self) -> bool {
        self.last.get().is_some()
    }

    pub fn ideas(&self) -> usize {
        self.ideas.len()
    }

    /// Without the file, the next command only takes longer.
    fn keep(&self, entry: &Entry) {
        if let Ok(line) = serde_json::to_string(entry) {
            _ = writeln!(self.file.borrow_mut(), "{line}");
        }
    }

    /// Whether another answer would probably take more time than there is. One is always asked for, or a slow model would
    /// never get anywhere.
    fn is_late(&self) -> bool {
        self.last.get().is_some_and(|last| self.started.elapsed() + last > self.limit)
    }
}

/// What a page of the server says, without what is new with every start or changes with use.
fn settings_in(reply: &Reply) -> String {
    let mut page: Value = serde_json::from_slice(&reply.body).unwrap_or_default();
    if let Some(fields) = page.as_object_mut() {
        fields.retain(|name, _| !["media_marker", "is_sleeping"].contains(&name.as_str()));
    }
    page.to_string()
}

impl Transport for Remembered {
    fn send(&self, request: &Request) -> Result<Reply, Failure> {
        let body = request.body.as_ref().map(ToString::to_string);
        if !request.uses_model {
            let reply = self.server.send(request)?;
            // Other pages change with every request.
            if ["/props", "/api/version", "/api/show"].contains(&request.path.as_str()) {
                settings_in(&reply).hash(&mut *self.state.borrow_mut());
            }
            return Ok(reply);
        }
        let number = number_of((self.state.borrow().finish(), &request.path, &body));
        if let Some(reply) = self.answers.borrow_mut().get_mut(&number).and_then(VecDeque::pop_front) {
            return Ok(reply);
        }
        if self.is_late() {
            return Err(Failure { code: ErrorCode::Timeout, message: "the time is over".to_owned() });
        }
        let started = Instant::now();
        let reply = self.server.send(request)?;
        self.last.set(Some(started.elapsed()));
        if let Ok(body) = String::from_utf8(reply.body.clone())
            && reply.status == 200
        {
            self.keep(&Entry::Answer { request: number, status: reply.status, body });
        }
        Ok(reply)
    }

    fn pause(&self, duration: Duration) -> Result<(), Failure> {
        self.server.pause(duration)
    }
}

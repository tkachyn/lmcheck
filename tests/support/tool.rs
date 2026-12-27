//! Runs the built program the way another app would.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

pub struct Outcome {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub fn lmcheck(arguments: &[&str]) -> Outcome {
    run(arguments, None, "")
}

/// Keeps its files in a folder of its own, so that other tests do not replace them.
pub fn lmcheck_in(folder: &str, arguments: &[&str]) -> Outcome {
    run_in(&format!("{}/{folder}", env!("CARGO_TARGET_TMPDIR")), arguments, None, "")
}

pub fn lmcheck_with_key(arguments: &[&str], key: Option<&str>) -> Outcome {
    run(arguments, key, "")
}

pub fn lmcheck_with_input(arguments: &[&str], input: &str) -> Outcome {
    run(arguments, None, input)
}

fn run(arguments: &[&str], key: Option<&str>, input: &str) -> Outcome {
    run_in(env!("CARGO_TARGET_TMPDIR"), arguments, key, input)
}

fn run_in(home: &str, arguments: &[&str], key: Option<&str>, input: &str) -> Outcome {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lmcheck"));
    command.args(arguments).env_remove("LMCHECK_API_KEY");
    // The last session of the person who runs the tests must stay as it is.
    for folder in ["XDG_STATE_HOME", "LOCALAPPDATA", "HOME"] {
        command.env(folder, home);
    }
    if let Some(key) = key {
        command.env("LMCHECK_API_KEY", key);
    }
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    // The program may end without reading its input.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains("panicked"), "{stderr}");
    Outcome {
        code: output.status.code().expect("an exit code"),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr,
    }
}

impl Outcome {
    /// Standard output as a report that follows the schema. Fails if there is anything besides the report.
    pub fn report(&self) -> Value {
        let report = serde_json::from_str(&self.stdout)
            .unwrap_or_else(|error| panic!("{error}: {:?} {:?}", self.stdout, self.stderr));
        assert_eq!(crate::schema::violations(&report), Vec::<String>::new(), "{report:#}");
        report
    }
}

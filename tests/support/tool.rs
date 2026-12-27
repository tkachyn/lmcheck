//! Runs the built program the way another app would.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::{Command, Stdio};

use serde_json::Value;

pub struct Outcome {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub fn lmcheck(arguments: &[&str]) -> Outcome {
    lmcheck_with_key(arguments, None)
}

pub fn lmcheck_with_key(arguments: &[&str], key: Option<&str>) -> Outcome {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lmcheck"));
    command.args(arguments).env_remove("LMCHECK_API_KEY").stdin(Stdio::null());
    if let Some(key) = key {
        command.env("LMCHECK_API_KEY", key);
    }
    let output = command.output().unwrap();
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

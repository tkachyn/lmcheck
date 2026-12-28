//! The committed schema is the public contract, so it must match the types.

#[path = "support/schema.rs"]
mod validator;

use serde_json::json;
use validator::{committed_schema, violations};

#[test]
fn committed_schema_matches_the_types() {
    assert_eq!(
        committed_schema("report"),
        culp_core::report_schema(),
        "run: cargo run -p culp-core --example schema > schema/report.v1.json"
    );
}

#[test]
fn committed_schema_of_explanations_matches_the_types() {
    assert_eq!(
        committed_schema("why"),
        culp_core::explanation_schema(),
        "run: cargo run -p culp-core --example schema why > schema/why.v1.json"
    );
}

#[test]
fn committed_schema_of_tested_ideas_matches_the_types() {
    assert_eq!(
        committed_schema("try"),
        culp_core::attempt_schema(),
        "run: cargo run -p culp-core --example schema try > schema/try.v1.json"
    );
}

#[test]
fn validator_finds_violations() {
    let good = json!({
        "schema": 1, "tool_version": "0.1.0", "engine": {"name": "x", "version": null}, "model": null,
        "context": {"per_conversation": 1, "supported_by_model": null}, "duration_ms": 1, "findings": [{
            "id": "a", "level": "proven", "title": "", "detail": "", "evidence": {"n": 1, "text": "x", "r": 0.5},
            "fix": {"kind": "option", "summary": "", "command": null, "needs_restart": true, "tried": false},
            "related": []
        }], "passed": ["b"], "skipped": [{"id": "c", "reason": ""}],
        "error": {"code": "timeout", "message": ""}
    });
    assert_eq!(violations(&good), Vec::<String>::new());
    // Lists that can grow. A new level would change what a finding means, so that list stays as it is.
    for path in ["/findings/0/fix/kind", "/error/code"] {
        let mut report = good.clone();
        *report.pointer_mut(path).expect(path) = json!("something-new");
        assert_eq!(violations(&report), Vec::<String>::new());
    }
    for (path, bad) in [
        ("/schema", json!(2)),
        ("/duration_ms", json!(-1)),
        ("/context", json!({"per_conversation": "1"})),
        ("/engine", json!({"version": null})),
        ("/findings/0/level", json!("certain")),
        ("/findings/0/evidence/n", json!([])),
        ("/findings/0/fix/kind", json!(1)),
        ("/passed/0", json!(1)),
        ("/error/code", json!(null)),
    ] {
        let mut report = good.clone();
        *report.pointer_mut(path).expect(path) = bad;
        assert!(!violations(&report).is_empty(), "{path}");
    }
}

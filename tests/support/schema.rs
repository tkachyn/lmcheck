//! Validates reports against the committed schema. Covers the keywords that the schema uses and refuses any other.
#![allow(dead_code, clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::path::Path;

use serde_json::Value;

pub fn committed_schema(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../schema/{name}.v1.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Every place where the report does not follow the schema.
pub fn violations(report: &Value) -> Vec<String> {
    violations_of("report", report)
}

/// The same for another committed schema.
pub fn violations_of(name: &str, report: &Value) -> Vec<String> {
    let schema = committed_schema(name);
    let mut found = Vec::new();
    check(&schema, &schema, report, name, &mut found);
    found
}

fn check(root: &Value, schema: &Value, value: &Value, at: &str, found: &mut Vec<String>) {
    let Some(rules) = schema.as_object() else { return };
    let matches = |option: &Value| {
        let mut inner = Vec::new();
        check(root, option, value, at, &mut inner);
        inner.is_empty()
    };
    for (keyword, rule) in rules {
        let valid = match keyword.as_str() {
            "$schema" | "$defs" | "title" | "description" | "format" | "default" => true,
            "$ref" => {
                let target = root.pointer(rule.as_str().unwrap().trim_start_matches('#')).unwrap();
                check(root, target, value, at, found);
                true
            }
            "type" => match rule {
                Value::Array(types) => types.iter().any(|name| has_type(value, name)),
                name => has_type(value, name),
            },
            "const" => value == rule,
            "enum" => rule.as_array().unwrap().contains(value),
            "minimum" => value.as_f64().is_none_or(|number| number >= rule.as_f64().unwrap()),
            "anyOf" => rule.as_array().unwrap().iter().any(matches),
            "oneOf" => rule.as_array().unwrap().iter().filter(|option| matches(option)).count() == 1,
            "required" => value.as_object().is_none_or(|object| {
                rule.as_array().unwrap().iter().all(|name| object.contains_key(name.as_str().unwrap()))
            }),
            "properties" => {
                for (name, rule) in rule.as_object().unwrap() {
                    if let Some(inner) = value.get(name) {
                        check(root, rule, inner, &format!("{at}.{name}"), found);
                    }
                }
                true
            }
            "additionalProperties" => {
                assert!(!rules.contains_key("properties"), "not covered together with properties");
                for (name, inner) in value.as_object().into_iter().flatten() {
                    check(root, rule, inner, &format!("{at}.{name}"), found);
                }
                true
            }
            "items" => {
                for (index, inner) in value.as_array().into_iter().flatten().enumerate() {
                    check(root, rule, inner, &format!("{at}[{index}]"), found);
                }
                true
            }
            other => panic!("the schema uses {other}, which this validator does not cover"),
        };
        if !valid {
            found.push(format!("{at}: breaks {keyword} {rule}"));
        }
    }
}

fn has_type(value: &Value, name: &Value) -> bool {
    match name.as_str().unwrap() {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "string" => value.is_string(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        other => panic!("unknown type {other}"),
    }
}

//! Where the definition of a tool says which arguments it takes.

use serde_json::Value;

use crate::engine::Chat;

/// The name that chat completions APIs give to the schema of the arguments.
const USUAL: &str = "parameters";

/// The field of `function` that has the schema of the arguments. Apps made for another API give it another name.
pub(crate) fn schema_field(tool: &Value) -> Option<&str> {
    let function = tool.get("function")?.as_object()?;
    if function.contains_key(USUAL) {
        return Some(USUAL);
    }
    let is_schema = |name: &str, field: &Value| {
        let name = name.to_lowercase();
        // Some tools also say what their result looks like.
        let is_result = ["output", "response", "return", "result"].iter().any(|word| name.contains(word));
        !is_result && field.get("properties").is_some_and(Value::is_object)
    };
    function.iter().find(|(name, field)| is_schema(name, field)).map(|(name, _)| name.as_str())
}

/// What the tool takes, whatever the app calls it.
pub(crate) fn schema(tool: &Value) -> Option<&Value> {
    tool.get("function")?.get(schema_field(tool)?)
}

/// The first name for the schemas that is not the usual one.
pub(crate) fn unusual_field(chat: &Chat) -> Option<&str> {
    chat.tools.iter().filter_map(schema_field).find(|field| *field != USUAL)
}

/// The request with the schemas of all tools where the API has them.
pub(crate) fn with_usual_field(chat: &Chat) -> Chat {
    let mut chat = chat.clone();
    for tool in &mut chat.tools {
        let Some(field) = schema_field(tool).filter(|field| *field != USUAL).map(str::to_owned) else {
            continue;
        };
        if let Some(function) = tool.get_mut("function").and_then(Value::as_object_mut)
            && let Some(schema) = function.shift_remove(&field)
        {
            function.insert(USUAL.to_owned(), schema);
        }
    }
    chat
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{schema, schema_field, unusual_field, with_usual_field};
    use crate::engine::Chat;

    fn tool(field: &str) -> Value {
        json!({"function": {"name": "read", "extra": {"a": 1}, field: {"type": "object", "properties": {"path": {}}}}})
    }

    #[test]
    fn finds_the_arguments_under_another_name() {
        let chat = Chat { tools: vec![tool("parameters"), tool("input_schema")], ..Chat::default() };
        assert_eq!(unusual_field(&chat), Some("input_schema"));
        assert_eq!(schema(&chat.tools[1]), schema(&chat.tools[0]));
        let usual = with_usual_field(&chat);
        assert_eq!(usual.tools, [tool("parameters"), tool("parameters")]);
        assert_eq!(unusual_field(&usual), None);
    }

    #[test]
    fn a_tool_without_arguments_has_no_schema() {
        assert_eq!(schema_field(&json!({"function": {"name": "now", "extra": {"a": 1}}})), None);
        assert_eq!(schema_field(&tool("outputSchema")), None);
    }
}

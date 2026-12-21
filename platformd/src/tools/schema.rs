//! Shared JSON schema and tool-spec constructors.

use super::*;

pub(crate) fn schema_object(properties: Value, required: &[&str]) -> SchemaDocument {
    let mut schema = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false
    });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    schema
}

pub(crate) fn simple_output_schema() -> Option<SchemaDocument> {
    Some(json!({
        "type": "object",
        "properties": {"ok": {"type": "boolean"}},
        "required": ["ok"],
        "additionalProperties": true
    }))
}

pub(crate) fn tool(
    name: &str,
    title: &str,
    description: &str,
    input_schema: SchemaDocument,
    mutating: bool,
    min_trust: TrustLevel,
    timeout_ms: u32,
) -> ToolDef {
    ToolDef {
        name: name.to_string(),
        spec: ToolSpec {
            name: name.to_string(),
            title: Some(title.to_string()),
            description: description.to_string(),
            scope: Scope::Platform,
            input_schema,
            output_schema: simple_output_schema(),
            min_trust,
            timeout_ms: Some(timeout_ms),
            annotations: Some(ToolSpecAnnotations {
                read_only_hint: Some(!mutating),
                idempotent_hint: Some(!mutating),
                destructive_hint: Some(false),
            }),
        },
        mutating,
    }
}

//! The output contract (SERVER-SPEC §7.5; `output-contract.ts`): a section
//! generated from the schema and appended to every structured system prompt,
//! with every property path, type, enum, limit and required flag and one
//! minimal valid example. Hand-written prompts never state the output shape.
//!
//! The renderer understands the keywords in [`SUPPORTED_KEYWORDS`] and fails
//! loudly on any other, so a registered schema uses only those (the registry
//! checks it when it compiles the schema).

use std::fmt;

use serde_json::{Map, Value};

use crate::error::LlmError;
use crate::json::Json;
use crate::registry;

/// The schema keywords the renderer and the example generator understand.
pub const SUPPORTED_KEYWORDS: &[&str] = &[
    "$id",
    "$schema",
    "$defs",
    "$ref",
    "description",
    "title",
    "examples",
    "type",
    "properties",
    "required",
    "additionalProperties",
    "propertyNames",
    "items",
    "enum",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "minItems",
    "maxItems",
    "pattern",
    "anyOf",
];

/// A schema the renderer cannot describe. The messages are the reference's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractError(String);

impl fmt::Display for ContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ContractError {}

fn fail<T>(message: String) -> Result<T, ContractError> {
    Err(ContractError(message))
}

/// The output contract of a registered schema.
///
/// # Errors
///
/// [`LlmError`] `unknown_schema` when the schema is not registered.
pub fn render_output_contract(schema_id: &str) -> Result<&'static str, LlmError> {
    Ok(&registry::schema(schema_id)?.contract)
}

/// A minimal valid example of a registered schema (a fresh value each call).
///
/// # Errors
///
/// [`LlmError`] `unknown_schema` when the schema is not registered.
pub fn example_for_schema(schema_id: &str) -> Result<Value, LlmError> {
    let schema = registry::schema(schema_id)?;
    // The example was parsed back and validated when the schema compiled.
    Ok(serde_json::from_str(&schema.example).unwrap_or(Value::Null))
}

/// The system message of a structured call: the prompt file with trailing
/// white space removed, a blank line, the contract and a newline.
///
/// # Errors
///
/// [`LlmError`] `prompt_not_found` or `unknown_schema`.
pub fn structured_system_prompt(
    prompt_id: &str,
    version: &str,
    schema_id: &str,
) -> Result<String, LlmError> {
    let prompt = registry::get_prompt(prompt_id, version)?;
    let contract = render_output_contract(schema_id)?;
    Ok(format!("{}\n\n{contract}\n", trim_end_js(prompt)))
}

/// The input of the one repair attempt: the original input with the
/// validation errors and, for a registered schema, the rendered contract
/// (`appendValidationErrors`). A non-object input is wrapped as `input`.
#[must_use]
pub fn append_validation_errors(
    input: &Value,
    errors: &[String],
    schema_id: Option<&str>,
) -> Value {
    let mut repaired = match input {
        Value::Object(map) => map.clone(),
        other => {
            let mut map = Map::new();
            map.insert("input".to_owned(), other.clone());
            map
        }
    };
    repaired.insert(
        "schemaValidationErrors".to_owned(),
        Value::Array(errors.iter().cloned().map(Value::String).collect()),
    );
    if let Some(contract) = schema_id.and_then(|id| render_output_contract(id).ok()) {
        repaired.insert(
            "outputContract".to_owned(),
            Value::String(contract.to_owned()),
        );
    }
    Value::Object(repaired)
}

/// JavaScript's `String.prototype.trimEnd`: white space and line terminators
/// as ECMAScript defines them (`str::trim_end` differs on U+0085 and U+FEFF).
fn trim_end_js(text: &str) -> &str {
    text.trim_end_matches(is_js_white_space)
}

fn is_js_white_space(ch: char) -> bool {
    const SINGLE: &[char] = &[
        '\t', '\n', '\u{b}', '\u{c}', '\r', ' ', '\u{a0}', '\u{1680}', '\u{2028}', '\u{2029}',
        '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}',
    ];
    SINGLE.contains(&ch) || ('\u{2000}'..='\u{200a}').contains(&ch)
}

/// Checks that every node of a schema uses only supported keywords and a
/// single `type` (Ajv's `allowUnionTypes: false`).
pub(crate) fn check_keywords(root: &Json) -> Result<(), ContractError> {
    check_node(root, "")
}

fn check_node(node: &Json, path: &str) -> Result<(), ContractError> {
    let Some(entries) = node.as_object() else {
        return Ok(());
    };
    assert_supported(node, path)?;
    if let Some(kind) = node.get("type")
        && kind.as_str().is_none()
    {
        return fail(format!("unsupported schema type {}", kind.js_string()));
    }
    for (keyword, value) in entries {
        match keyword.as_str() {
            "properties" | "$defs" => {
                for (name, child) in value.as_object().unwrap_or(&[]) {
                    check_node(child, &join(path, name))?;
                }
            }
            "items" => check_node(value, &format!("{path}[]"))?,
            "additionalProperties" => check_node(value, &join(path, "<key>"))?,
            "propertyNames" => check_node(value, path)?,
            "anyOf" => {
                for branch in value.as_array().unwrap_or(&[]) {
                    check_node(branch, path)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}.{name}")
    }
}

/// The rendered contract of a parsed schema (`renderOutputContract`).
pub(crate) fn render(schema_id: &str, root: &Json) -> Result<String, ContractError> {
    let mut lines = Vec::new();
    render_node(root, root, "", true, &mut lines)?;
    let example = example(root)?.stringify();
    let mut contract = vec![
        format!("# Output contract ({schema_id})"),
        String::new(),
        "Reply with exactly one JSON object that matches this contract and nothing else: no prose,"
            .to_owned(),
        "no Markdown code fences, no comments, no text before or after the object.".to_owned(),
        "- Use exactly these property names and this nesting. Do not add, rename, flatten or omit"
            .to_owned(),
        "  properties; every property marked (required) must be present, even when empty."
            .to_owned(),
        "- Respect every type, enum value and limit. Numbers are JSON numbers and booleans are"
            .to_owned(),
        "  true/false, never strings.".to_owned(),
        String::new(),
        "Fields:".to_owned(),
    ];
    contract.extend(lines);
    contract.push(String::new());
    contract.push(
        "Minimal valid example (shape only: replace every value with real content and add as many"
            .to_owned(),
    );
    contract.push("array items as the rules above require):".to_owned());
    contract.push(example);
    Ok(contract.join("\n"))
}

/// Follows a `$ref` of the form `#/$defs/<name>` (one level, as the
/// reference does).
fn resolve<'a>(root: &'a Json, node: &'a Json) -> Result<&'a Json, ContractError> {
    let Some(reference) = node.get("$ref").and_then(Json::as_str) else {
        return Ok(node);
    };
    let target = reference
        .strip_prefix("#/$defs/")
        .filter(|name| {
            !name.is_empty()
                && name
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        })
        .and_then(|name| root.get("$defs").and_then(|defs| defs.get(name)));
    match target {
        Some(target) => Ok(target),
        None => fail(format!("unsupported $ref {reference}")),
    }
}

fn assert_supported(node: &Json, path: &str) -> Result<(), ContractError> {
    for (keyword, _) in node.as_object().unwrap_or(&[]) {
        if !SUPPORTED_KEYWORDS.contains(&keyword.as_str()) {
            return fail(format!("unsupported schema keyword {keyword} at {path}"));
        }
    }
    Ok(())
}

fn type_of(node: &Json) -> Option<&str> {
    node.get("type").and_then(Json::as_str)
}

fn has_enum(node: &Json) -> bool {
    node.get("enum").and_then(Json::as_array).is_some()
}

fn describe_scalar(node: &Json) -> Result<String, ContractError> {
    if let Some(values) = node.get("enum").and_then(Json::as_array) {
        let values: Vec<String> = values.iter().map(Json::stringify).collect();
        return Ok(format!("one of {}", values.join(", ")));
    }
    if let Some(branches) = node.get("anyOf").and_then(Json::as_array) {
        let branches = branches
            .iter()
            .map(describe_scalar)
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(branches.join(" or "));
    }
    let text = |key: &str| node.get(key).map(Json::js_string);
    let mut parts: Vec<String> = Vec::new();
    match type_of(node) {
        Some("string") => {
            parts.push("string".to_owned());
            match (text("minLength"), text("maxLength")) {
                (Some(min), Some(max)) => parts.push(format!("{min}-{max} characters")),
                (None, Some(max)) => parts.push(format!("at most {max} characters")),
                (Some(min), None) => parts.push(format!("at least {min} characters")),
                (None, None) => {}
            }
            if let Some(pattern) = node.get("pattern").and_then(Json::as_str) {
                parts.push(format!("matching /{pattern}/"));
            }
        }
        Some(kind @ ("integer" | "number")) => {
            parts.push(kind.to_owned());
            match (text("minimum"), text("maximum")) {
                (Some(min), Some(max)) => parts.push(format!("{min} to {max}")),
                (Some(min), None) => parts.push(format!(">= {min}")),
                (None, Some(max)) => parts.push(format!("<= {max}")),
                (None, None) => {}
            }
        }
        Some("boolean") => parts.push("boolean (true or false)".to_owned()),
        Some("null") => parts.push("null".to_owned()),
        Some("object") => parts.push("object".to_owned()),
        Some("array") => {
            // Only reached for an array inside `anyOf` ("array or null"): say
            // what it holds.
            parts.push(describe_array(node));
            if let Some(items) = node.get("items") {
                parts.push(format!("each {}", describe_scalar(items)?));
            }
        }
        _ => {
            let kind = node
                .get("type")
                .map_or_else(|| "undefined".to_owned(), Json::js_string);
            return fail(format!("unsupported schema type {kind}"));
        }
    }
    Ok(parts.join(", "))
}

fn describe_array(node: &Json) -> String {
    let text = |key: &str| node.get(key).map(Json::js_string);
    let count = match (text("minItems"), text("maxItems")) {
        (Some(min), Some(max)) => format!("{min} to {max} items"),
        (None, Some(max)) => format!("at most {max} items"),
        (Some(min), None) => format!("at least {min} items"),
        (None, None) => "any number of items".to_owned(),
    };
    format!("array, {count}")
}

fn render_node(
    root: &Json,
    raw: &Json,
    path: &str,
    required: bool,
    lines: &mut Vec<String>,
) -> Result<(), ContractError> {
    let node = resolve(root, raw)?;
    assert_supported(node, path)?;
    let flag = if required { "required" } else { "optional" };
    let kind = type_of(node);
    if kind == Some("object") && !has_enum(node) {
        let properties = node
            .get("properties")
            .and_then(Json::as_object)
            .unwrap_or(&[]);
        let required_names: Vec<&str> = node
            .get("required")
            .and_then(Json::as_array)
            .unwrap_or(&[])
            .iter()
            .filter_map(Json::as_str)
            .collect();
        let extra = node.get("additionalProperties");
        let closed = extra == Some(&Json::Bool(false));
        if !path.is_empty() {
            let suffix = if closed { ", no other keys" } else { "" };
            lines.push(format!("- `{path}` ({flag}): object{suffix}"));
        }
        for (name, child) in properties {
            render_node(
                root,
                child,
                &join(path, name),
                required_names.contains(&name.as_str()),
                lines,
            )?;
        }
        if let Some(extra) = extra.filter(|_| !closed) {
            let key_rule = node
                .get("propertyNames")
                .and_then(|names| names.get("pattern"))
                .and_then(Json::as_str);
            let key_path = join(path, "<key>");
            let key_text = key_rule.map_or_else(
                || "other keys".to_owned(),
                |rule| format!("other keys matching /{rule}/"),
            );
            lines.push(format!(
                "- `{key_path}` (optional, {key_text}): {}",
                describe_scalar(extra)?
            ));
        }
        return Ok(());
    }
    if kind == Some("array") {
        let empty = Json::Object(Vec::new());
        let items = resolve(root, node.get("items").unwrap_or(&empty))?;
        lines.push(format!("- `{path}` ({flag}): {}", describe_array(node)));
        let item_path = format!("{path}[]");
        if type_of(items) == Some("object") && !has_enum(items) {
            // Every element has this shape, so its object line reads (required).
            render_node(root, items, &item_path, true, lines)?;
        } else {
            assert_supported(items, &item_path)?;
            lines.push(format!(
                "- `{item_path}` (each item): {}",
                describe_scalar(items)?
            ));
        }
        return Ok(());
    }
    lines.push(format!("- `{path}` ({flag}): {}", describe_scalar(node)?));
    Ok(())
}

/// The smallest string matching a simple anchored pattern: literals, one
/// class (its first member), `\d` `\w` `\s`, and the quantifiers `?` `*`
/// `+` `{n}` `{n,}` `{n,m}` (`exampleForPattern`).
///
/// # Errors
///
/// [`ContractError`] for groups, alternation, `.`, negated or empty classes
/// and malformed quantifiers.
pub fn example_for_pattern(pattern: &str) -> Result<String, ContractError> {
    let unsupported = || ContractError(format!("unsupported pattern {pattern}"));
    let chars: Vec<char> = pattern.chars().collect();
    let mut index = usize::from(chars.first() == Some(&'^'));
    let mut out = String::new();
    while index < chars.len() {
        let ch = chars[index];
        index += 1;
        if ch == '$' && index == chars.len() {
            break;
        }
        let unit = match ch {
            '[' => {
                let close = chars[index..]
                    .iter()
                    .position(|candidate| *candidate == ']')
                    .map(|offset| index + offset)
                    .ok_or_else(unsupported)?;
                let body = &chars[index..close];
                let unit = match body {
                    [] | ['^', ..] => return Err(unsupported()),
                    ['\\', escaped, ..] => *escaped,
                    ['\\'] => return Err(unsupported()),
                    [first, ..] => *first,
                };
                index = close + 1;
                unit
            }
            '\\' => {
                let escaped = *chars.get(index).ok_or_else(unsupported)?;
                index += 1;
                match escaped {
                    'd' => '0',
                    'w' => 'a',
                    'D' | 'W' | 's' | 'S' => ' ',
                    other => other,
                }
            }
            '(' | ')' | '|' | '.' => return Err(unsupported()),
            other => other,
        };
        let mut repeat = 1;
        match chars.get(index) {
            Some('{') => {
                let close = chars[index..]
                    .iter()
                    .position(|candidate| *candidate == '}')
                    .map(|offset| index + offset)
                    .ok_or_else(unsupported)?;
                repeat = quantifier_minimum(&chars[index + 1..close]).ok_or_else(unsupported)?;
                index = close + 1;
            }
            Some('?' | '*') => {
                repeat = 0;
                index += 1;
            }
            Some('+') => index += 1,
            _ => {}
        }
        out.extend(std::iter::repeat_n(unit, repeat));
    }
    Ok(out)
}

/// The lower bound of a `{n}`, `{n,}` or `{n,m}` quantifier body.
fn quantifier_minimum(body: &[char]) -> Option<usize> {
    let text: String = body.iter().collect();
    let (low, high) = match text.split_once(',') {
        Some((low, high)) => (low, Some(high)),
        None => (text.as_str(), None),
    };
    let digits = |part: &str| part.chars().all(|ch| ch.is_ascii_digit());
    if low.is_empty() || !digits(low) || !high.is_none_or(digits) {
        return None;
    }
    low.parse().ok()
}

/// A minimal valid example of a parsed schema (`exampleNode`): the first
/// `examples` entry, else the first enum value or `anyOf` branch, else the
/// required properties, `minItems` items, a string that meets the limits, the
/// `minimum` (or 0), `false` or `null`.
pub(crate) fn example(root: &Json) -> Result<Json, ContractError> {
    example_node(root, root, "")
}

fn example_node(root: &Json, raw: &Json, name: &str) -> Result<Json, ContractError> {
    let node = resolve(root, raw)?;
    if let Some(first) = node
        .get("examples")
        .and_then(Json::as_array)
        .and_then(<[Json]>::first)
    {
        return Ok(first.clone());
    }
    if let Some(values) = node.get("enum").and_then(Json::as_array) {
        return values
            .first()
            .cloned()
            .ok_or_else(|| ContractError("cannot build an example for an empty enum".to_owned()));
    }
    if let Some(branches) = node.get("anyOf").and_then(Json::as_array) {
        return match branches.first() {
            Some(first) => example_node(root, first, name),
            None => fail("cannot build an example for an empty anyOf".to_owned()),
        };
    }
    match type_of(node) {
        Some("object") => {
            let properties = node.get("properties");
            let mut entries = Vec::new();
            for key in node
                .get("required")
                .and_then(Json::as_array)
                .unwrap_or(&[])
                .iter()
                .filter_map(Json::as_str)
            {
                let Some(child) = properties.and_then(|properties| properties.get(key)) else {
                    return fail(format!("required {key} has no schema"));
                };
                entries.push((key.to_owned(), example_node(root, child, key)?));
            }
            Ok(Json::Object(entries))
        }
        Some("array") => {
            let count = node
                .get("minItems")
                .and_then(Json::as_f64)
                .filter(|count| count.is_finite() && *count > 0.0)
                .map_or(0, |count| count.floor() as usize);
            let empty = Json::Object(Vec::new());
            let items = node.get("items").unwrap_or(&empty);
            let mut values = Vec::with_capacity(count);
            for _ in 0..count {
                values.push(example_node(root, items, name)?);
            }
            Ok(Json::Array(values))
        }
        Some("string") => {
            if let Some(pattern) = node.get("pattern").and_then(Json::as_str) {
                return example_for_pattern(pattern).map(Json::String);
            }
            let bound = |key: &str, default: usize| {
                node.get(key)
                    .and_then(Json::as_f64)
                    .map_or(default, |value| value.max(0.0) as usize)
            };
            let min = bound("minLength", 0);
            let max = bound("maxLength", 1_000);
            let base = if name.is_empty() { "text" } else { name };
            // `padEnd` and `slice` count UTF-16 units.
            let mut units: Vec<u16> = base.encode_utf16().collect();
            while units.len() < min {
                units.push(u16::from(b'x'));
            }
            units.truncate(max);
            Ok(Json::String(String::from_utf16_lossy(&units)))
        }
        Some("integer" | "number") => Ok(node
            .get("minimum")
            .cloned()
            .unwrap_or_else(|| Json::Number(0.into()))),
        Some("boolean") => Ok(Json::Bool(false)),
        Some("null") => Ok(Json::Null),
        _ => {
            let kind = node
                .get("type")
                .map_or_else(|| "undefined".to_owned(), Json::js_string);
            fail(format!("cannot build an example for type {kind}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::registry::{list_prompt_keys, schema_id_for_prompt, schema_ids};
    use crate::validate::validate_output;

    /// Every required property path and every enum value, by a walker that
    /// shares no code with the renderer.
    fn required_paths_and_enums(schema: &Value) -> (Vec<String>, Vec<Value>) {
        fn visit(
            root: &Value,
            raw: &Value,
            path: &str,
            paths: &mut Vec<String>,
            enums: &mut Vec<Value>,
        ) {
            let node = match raw.get("$ref").and_then(Value::as_str) {
                Some(reference) => &root["$defs"][reference.trim_start_matches("#/$defs/")],
                None => raw,
            };
            if let Some(values) = node.get("enum").and_then(Value::as_array) {
                enums.extend(values.iter().cloned());
            }
            if let Some(items) = node.get("items") {
                visit(root, items, &format!("{path}[]"), paths, enums);
            }
            let required: Vec<&str> = node
                .get("required")
                .and_then(Value::as_array)
                .map(|names| names.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if let Some(properties) = node.get("properties").and_then(Value::as_object) {
                for (name, child) in properties {
                    let child_path = if path.is_empty() {
                        name.clone()
                    } else {
                        format!("{path}.{name}")
                    };
                    if required.contains(&name.as_str()) {
                        paths.push(child_path.clone());
                    }
                    visit(root, child, &child_path, paths, enums);
                }
            }
            for branch in node
                .get("anyOf")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                visit(root, branch, path, paths, enums);
            }
        }
        let (mut paths, mut enums) = (Vec::new(), Vec::new());
        visit(schema, schema, "", &mut paths, &mut enums);
        (paths, enums)
    }

    #[test]
    fn every_prompt_maps_to_a_schema_and_every_schema_has_a_prompt() {
        let mut used: Vec<String> = Vec::new();
        for key in list_prompt_keys() {
            let (id, version) = key.split_once('@').unwrap();
            let schema_id = schema_id_for_prompt(id, version);
            assert!(
                crate::registry::has_schema(&schema_id),
                "{key} → {schema_id}"
            );
            used.push(schema_id);
        }
        used.sort();
        used.dedup();
        assert_eq!(used, schema_ids());
    }

    #[test]
    fn every_system_prompt_states_every_required_path_enum_and_a_valid_example() {
        for key in list_prompt_keys() {
            let (id, version) = key.split_once('@').unwrap();
            let schema_id = schema_id_for_prompt(id, version);
            let system = structured_system_prompt(id, version, &schema_id).unwrap();
            let prompt = crate::registry::get_prompt(id, version).unwrap();
            assert!(system.starts_with(prompt.trim_end()), "{key}");
            assert!(
                system.contains(&format!("# Output contract ({schema_id})")),
                "{key}"
            );
            let schema: Value =
                serde_json::from_str(crate::registry::schema_source(&schema_id).unwrap()).unwrap();
            let (paths, enums) = required_paths_and_enums(&schema);
            assert!(!paths.is_empty(), "{key}");
            for path in paths {
                assert!(
                    system.contains(&format!("- `{path}` (required)")),
                    "{key}: {path}"
                );
            }
            for value in enums {
                assert!(
                    system.contains(&crate::json::stringify(&value)),
                    "{key}: {value}"
                );
            }
            // The example keeps the order of `required`, which a `Value` may not.
            let text = &crate::registry::schema(&schema_id).unwrap().example;
            let example = example_for_schema(&schema_id).unwrap();
            assert_eq!(
                example,
                serde_json::from_str::<Value>(text).unwrap(),
                "{key}"
            );
            assert!(
                validate_output(&schema_id, &example).unwrap().is_valid(),
                "{key}"
            );
            assert!(system.ends_with(&format!("{text}\n")), "{key}");
        }
    }

    #[test]
    fn decomposition_states_the_nested_step_shape() {
        let contract = render_output_contract("llm.decomposition.v2").unwrap();
        for line in [
            "- `steps[].deliverable` (required): string, at most 300 characters",
            "- `steps[].doneCriteria` (required): string, at most 300 characters",
            "- `steps[].kind` (required): one of \"prep\", \"work\", \"review\", \"buffer\"",
            "- `steps[].estimate` (required): object, no other keys",
            "- `steps[].estimate.p50Minutes` (required): integer, 5 to 2400",
            "- `steps[].splittable` (required): boolean (true or false)",
            "- `evidence[].stepKeys[]` (each item): string, matching /^s[0-9]{1,2}$/",
        ] {
            assert!(contract.contains(line), "{line}");
        }
        assert!(contract.contains("Do not add, rename, flatten or omit"));
        // Bounded so it does not dominate the prompt budget.
        assert!(contract.len() < 6_000);
    }

    #[test]
    fn optional_properties_are_marked_and_left_out_of_examples() {
        let root = Json::parse(
            r#"{"type": "object", "required": ["classification"], "properties": {
                "classification": {"enum": ["new", "similar"]},
                "templateId": {"type": "string", "maxLength": 120}}}"#,
        )
        .unwrap();
        let contract = render("llm.x.v1", &root).unwrap();
        assert!(contract.contains("- `templateId` (optional): string, at most 120 characters"));
        assert_eq!(
            example(&root).unwrap().stringify(),
            r#"{"classification":"new"}"#
        );
    }

    #[test]
    fn examples_are_fresh_and_rendering_is_deterministic() {
        let mut first = example_for_schema("llm.decomposition.v1").unwrap();
        first["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!("mutated"));
        let second = example_for_schema("llm.decomposition.v1").unwrap();
        assert_eq!(second["steps"].as_array().unwrap().len(), 1);
        assert_eq!(
            render_output_contract("llm.decomposition.v1").unwrap(),
            render_output_contract("llm.decomposition.v1").unwrap()
        );
    }

    #[test]
    fn pattern_examples_match_and_unsupported_patterns_fail() {
        for pattern in [
            "^s[0-9]{1,2}$",
            "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}$",
            "^ab?c+\\.d{2}$",
            "^x{2,}y*[\\-]\\w\\s\\d$",
        ] {
            let example = example_for_pattern(pattern).unwrap();
            let validator =
                crate::registry::compile(&json!({ "type": "string", "pattern": pattern })).unwrap();
            assert!(validator.is_valid(&json!(example)), "{pattern} → {example}");
        }
        for pattern in [
            "^(a|b)$", "^[^x]$", "^a.b$", "^a{x}$", "^[abc", "^a{,2}$", "^a\\",
        ] {
            assert_eq!(
                example_for_pattern(pattern).unwrap_err().to_string(),
                format!("unsupported pattern {pattern}")
            );
        }
        assert_eq!(
            render_output_contract("llm.missing.v1"),
            Err(LlmError::unknown_schema("llm.missing.v1"))
        );
        assert!(example_for_schema("llm.missing.v1").is_err());
    }

    #[test]
    fn the_repair_input_carries_the_errors_and_the_contract() {
        let errors = vec!["/ must be object".to_owned()];
        let repaired =
            append_validation_errors(&json!({ "task": 1 }), &errors, Some("llm.decomposition.v2"));
        assert_eq!(
            repaired,
            json!({
                "task": 1,
                "schemaValidationErrors": ["/ must be object"],
                "outputContract": render_output_contract("llm.decomposition.v2").unwrap()
            })
        );
        let errors = vec!["x".to_owned()];
        assert_eq!(
            append_validation_errors(&json!({ "task": 1 }), &errors, None),
            json!({ "task": 1, "schemaValidationErrors": ["x"] })
        );
        assert_eq!(
            append_validation_errors(&json!({ "task": 1 }), &errors, Some("llm.unknown.v9")),
            json!({ "task": 1, "schemaValidationErrors": ["x"] })
        );
        assert_eq!(
            append_validation_errors(&json!([1]), &errors, None),
            json!({ "input": [1], "schemaValidationErrors": ["x"] })
        );
        // Repair keys replace input keys of the same name.
        assert_eq!(
            append_validation_errors(&json!({ "schemaValidationErrors": "old" }), &errors, None),
            json!({ "schemaValidationErrors": ["x"] })
        );
    }

    #[test]
    fn trim_end_follows_javascript() {
        assert_eq!(trim_end_js("a \n\t\u{a0}\u{3000}\u{feff}"), "a");
        // U+0085 is not white space to JavaScript.
        assert_eq!(trim_end_js("a\u{85}"), "a\u{85}");
        assert_eq!(trim_end_js(""), "");
    }

    #[test]
    fn unsupported_schemas_fail_loudly() {
        let cases = [
            (
                r#"{"type": "object", "properties": {"a": {"type": "string", "format": "email"}}}"#,
                "unsupported schema keyword format at a",
            ),
            (
                r##"{"type": "object", "properties": {"a": {"$ref": "#/definitions/a"}}}"##,
                "unsupported $ref #/definitions/a",
            ),
            (
                r#"{"type": "object", "properties": {"a": {"type": ["string", "null"]}}}"#,
                "unsupported schema type string,null",
            ),
            (
                r#"{"type": "object", "properties": {"a": {}}}"#,
                "unsupported schema type undefined",
            ),
            (
                r#"{"type": "object", "additionalProperties": true}"#,
                "unsupported schema type undefined",
            ),
            (
                r#"{"type": "object", "required": ["a"]}"#,
                "required a has no schema",
            ),
        ];
        for (source, message) in cases {
            let root = Json::parse(source).unwrap();
            assert_eq!(
                render("llm.x.v1", &root).unwrap_err().to_string(),
                message,
                "{source}"
            );
        }
        let nested =
            Json::parse(r#"{"type": "object", "$defs": {"a": {"type": "string", "format": "x"}}}"#)
                .unwrap();
        assert_eq!(
            check_keywords(&nested).unwrap_err().to_string(),
            "unsupported schema keyword format at a"
        );
        let union = Json::parse(
            r#"{"type": "object", "properties": {"a": {"anyOf": [{"type": ["string", "null"]}]}}}"#,
        )
        .unwrap();
        assert_eq!(
            check_keywords(&union).unwrap_err().to_string(),
            "unsupported schema type string,null"
        );
    }
}

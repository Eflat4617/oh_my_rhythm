//! Output validation (SERVER-SPEC §7.5; `schema-registry.ts`).
//!
//! The reference validates with Ajv (`allErrors`, strict, no union types) and
//! reports each error as "path message [keyword]". Here `jsonschema` decides
//! validity under the same draft-07 rules, and its errors are reworded into
//! Ajv's messages. A message names the rule and the limit from the schema,
//! never the offending value, so model output (which may echo user text) does
//! not reach errors or logs. The set of errors matches Ajv's (pinned by
//! `src/reference_tests.rs`); their order is `jsonschema`'s, not Ajv's.

use jsonschema::error::{TypeKind, ValidationErrorKind};
use jsonschema::{ValidationError, Validator};
use serde_json::{Number, Value};

use crate::error::LlmError;
use crate::json;
use crate::registry;

/// One validation error.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SchemaIssue {
    /// The JSON pointer of the offending value; `/` for the root.
    pub path: String,
    /// The schema keyword that failed.
    pub keyword: String,
    /// Ajv's message for it.
    pub message: String,
}

impl SchemaIssue {
    /// "path message [keyword]", the reference's error string.
    #[must_use]
    pub fn formatted(&self) -> String {
        format!("{} {} [{}]", self.path, self.message, self.keyword)
    }
}

/// The result of validating one value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SchemaValidation {
    /// Every error; empty when the value is valid.
    pub issues: Vec<SchemaIssue>,
}

impl SchemaValidation {
    /// Whether the value matched.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.issues.is_empty()
    }

    /// The error strings (`formatIssues`).
    #[must_use]
    pub fn errors(&self) -> Vec<String> {
        format_issues(&self.issues)
    }
}

/// "path message [keyword]" for each issue.
#[must_use]
pub fn format_issues(issues: &[SchemaIssue]) -> Vec<String> {
    issues.iter().map(SchemaIssue::formatted).collect()
}

/// Validates an untrusted provider value against a registered schema.
///
/// # Errors
///
/// [`LlmError`] `unknown_schema` when the schema is not registered.
pub fn validate_output(schema_id: &str, value: &Value) -> Result<SchemaValidation, LlmError> {
    let schema = registry::schema(schema_id)?;
    Ok(validate_with(&schema.validator, value))
}

pub(crate) fn validate_with(validator: &Validator, value: &Value) -> SchemaValidation {
    let mut issues = Vec::new();
    for error in validator.iter_errors(value) {
        push_issues(&error, None, &mut issues);
    }
    SchemaValidation { issues }
}

fn limit(value: &Value) -> String {
    match value {
        Value::Number(number) => json::js_number(number),
        other => json::stringify(other),
    }
}

fn float(value: f64) -> String {
    Number::from_f64(value).map_or_else(|| value.to_string(), |number| json::js_number(&number))
}

/// Ajv's errors for one `jsonschema` error. `at` replaces the error's own path
/// (Ajv reports a property-name error at the object).
fn push_issues(error: &ValidationError<'_>, at: Option<&str>, out: &mut Vec<SchemaIssue>) {
    let path = at.map_or_else(
        || match error.instance_path().as_str() {
            "" => "/".to_owned(),
            pointer => pointer.to_owned(),
        },
        str::to_owned,
    );
    let issue = |keyword: &str, message: String| SchemaIssue {
        path: path.clone(),
        keyword: keyword.to_owned(),
        message,
    };
    match error.kind() {
        ValidationErrorKind::AdditionalItems { limit } => out.push(issue(
            "additionalItems",
            format!("must NOT have more than {limit} items"),
        )),
        ValidationErrorKind::AdditionalProperties { unexpected } => {
            // Ajv reports each extra property on its own.
            for _ in unexpected {
                out.push(issue(
                    "additionalProperties",
                    "must NOT have additional properties".to_owned(),
                ));
            }
        }
        ValidationErrorKind::AnyOf { context } => {
            for inner in context.iter().flatten() {
                push_issues(inner, None, out);
            }
            out.push(issue("anyOf", "must match a schema in anyOf".to_owned()));
        }
        ValidationErrorKind::OneOfNotValid { context } => {
            for inner in context.iter().flatten() {
                push_issues(inner, None, out);
            }
            out.push(issue(
                "oneOf",
                "must match exactly one schema in oneOf".to_owned(),
            ));
        }
        ValidationErrorKind::OneOfMultipleValid { .. } => out.push(issue(
            "oneOf",
            "must match exactly one schema in oneOf".to_owned(),
        )),
        ValidationErrorKind::Constant { .. } => {
            out.push(issue("const", "must be equal to constant".to_owned()));
        }
        ValidationErrorKind::Contains => out.push(issue(
            "contains",
            "must contain at least 1 valid item(s)".to_owned(),
        )),
        ValidationErrorKind::Enum { .. } => out.push(issue(
            "enum",
            "must be equal to one of the allowed values".to_owned(),
        )),
        ValidationErrorKind::ExclusiveMaximum { limit: bound } => out.push(issue(
            "exclusiveMaximum",
            format!("must be < {}", limit(bound)),
        )),
        ValidationErrorKind::ExclusiveMinimum { limit: bound } => out.push(issue(
            "exclusiveMinimum",
            format!("must be > {}", limit(bound)),
        )),
        ValidationErrorKind::FalseSchema => {
            out.push(issue("false schema", "boolean schema is false".to_owned()));
        }
        ValidationErrorKind::Format { format } => {
            out.push(issue("format", format!("must match format \"{format}\"")))
        }
        ValidationErrorKind::MaxItems { limit } => out.push(issue(
            "maxItems",
            format!("must NOT have more than {limit} items"),
        )),
        ValidationErrorKind::MinItems { limit } => out.push(issue(
            "minItems",
            format!("must NOT have fewer than {limit} items"),
        )),
        ValidationErrorKind::Maximum { limit: bound } => {
            out.push(issue("maximum", format!("must be <= {}", limit(bound))));
        }
        ValidationErrorKind::Minimum { limit: bound } => {
            out.push(issue("minimum", format!("must be >= {}", limit(bound))));
        }
        ValidationErrorKind::MaxLength { limit } => out.push(issue(
            "maxLength",
            format!("must NOT have more than {limit} characters"),
        )),
        ValidationErrorKind::MinLength { limit } => out.push(issue(
            "minLength",
            format!("must NOT have fewer than {limit} characters"),
        )),
        ValidationErrorKind::MaxProperties { limit } => out.push(issue(
            "maxProperties",
            format!("must NOT have more than {limit} properties"),
        )),
        ValidationErrorKind::MinProperties { limit } => out.push(issue(
            "minProperties",
            format!("must NOT have fewer than {limit} properties"),
        )),
        ValidationErrorKind::MultipleOf { multiple_of } => out.push(issue(
            "multipleOf",
            format!("must be multiple of {}", float(*multiple_of)),
        )),
        ValidationErrorKind::Not { .. } => out.push(issue("not", "must NOT be valid".to_owned())),
        ValidationErrorKind::Pattern { pattern } => out.push(issue(
            "pattern",
            format!("must match pattern \"{pattern}\""),
        )),
        ValidationErrorKind::PropertyNames { error: inner } => {
            push_issues(inner, Some(&path), out);
            out.push(issue(
                "propertyNames",
                "property name must be valid".to_owned(),
            ));
        }
        ValidationErrorKind::Required { property } => {
            let name = property
                .as_str()
                .map_or_else(|| json::stringify(property), str::to_owned);
            out.push(issue(
                "required",
                format!("must have required property '{name}'"),
            ));
        }
        ValidationErrorKind::Type { kind } => {
            let types = match kind {
                TypeKind::Single(single) => single.as_str().to_owned(),
                TypeKind::Multiple(set) => set
                    .iter()
                    .map(|single| single.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
            };
            out.push(issue("type", format!("must be {types}")));
        }
        ValidationErrorKind::UniqueItems => out.push(issue(
            "uniqueItems",
            "must NOT have duplicate items".to_owned(),
        )),
        ValidationErrorKind::UnevaluatedItems { .. } => out.push(issue(
            "unevaluatedItems",
            "must NOT have unevaluated items".to_owned(),
        )),
        ValidationErrorKind::UnevaluatedProperties { unexpected } => {
            for _ in unexpected {
                out.push(issue(
                    "unevaluatedProperties",
                    "must NOT have unevaluated properties".to_owned(),
                ));
            }
        }
        // Keywords the registered schemas cannot use (content*, custom) and
        // engine failures: name the keyword only.
        other => out.push(issue(other.keyword(), "must be valid".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::registry::compile;

    fn errors(schema: &Value, value: &Value) -> Vec<String> {
        validate_with(&compile(schema).unwrap(), value).errors()
    }

    #[test]
    fn a_valid_decomposition_passes() {
        let value = json!({
            "steps": [
                {
                    "key": "s1",
                    "title": "Collect sources",
                    "deliverable": "Source list",
                    "doneCriteria": "At least five sources",
                    "kind": "prep",
                    "estimate": { "p50Minutes": 30, "p90Minutes": 45 },
                    "dependsOn": [],
                    "splittable": true
                },
                {
                    "key": "s2",
                    "title": "Draft",
                    "deliverable": "Draft",
                    "doneCriteria": "Draft reviewed",
                    "kind": "review",
                    "estimate": { "p50Minutes": 120, "p90Minutes": 180 },
                    "dependsOn": ["s1"],
                    "splittable": true
                }
            ],
            "assumptions": [],
            "questionsRemaining": []
        });
        let validation = validate_output("llm.decomposition.v1", &value).unwrap();
        assert!(validation.is_valid(), "{:?}", validation.errors());
        assert!(validation.errors().is_empty());
    }

    #[test]
    fn invalid_output_reports_paths_instead_of_failing() {
        let validation =
            validate_output("llm.decomposition.v1", &json!({ "steps": "nope" })).unwrap();
        assert!(!validation.is_valid());
        assert!(validation.issues.iter().any(|issue| issue.path == "/steps"));
        assert_eq!(validation.errors().len(), validation.issues.len());
    }

    #[test]
    fn additional_properties_are_rejected() {
        let value = json!({ "items": [], "leftover": "", "unexpected": true });
        let validation = validate_output("llm.task_parse.v1", &value).unwrap();
        assert_eq!(
            validation.errors(),
            ["/ must NOT have additional properties [additionalProperties]"]
        );
    }

    #[test]
    fn messages_never_repeat_the_value() {
        let secret = "주민번호 900101-1234567 secret";
        let value = json!({
            "items": [{
                "title": secret.repeat(20),
                "dueDate": secret,
                "dueTime": secret,
                "dateWasGuessed": secret,
                "meridiemWasGuessed": false
            }],
            "leftover": secret,
            secret: secret
        });
        let validation = validate_output("llm.task_parse.v1", &value).unwrap();
        assert!(!validation.is_valid());
        for line in validation.errors() {
            assert!(
                !line.contains("secret") && !line.contains("900101"),
                "{line}"
            );
        }
    }

    #[test]
    fn unknown_schemas_are_errors() {
        assert_eq!(
            validate_output("llm.missing.v1", &json!({})),
            Err(LlmError::unknown_schema("llm.missing.v1"))
        );
    }

    /// Keywords the renderer refuses, so no registered schema has them. Their
    /// messages are Ajv's, except that Ajv also lists each item's errors under
    /// `contains` and the two indices under `uniqueItems`, and writes union
    /// types in the schema's order (`jsonschema` has its own).
    #[test]
    fn rarely_used_keywords_get_ajv_messages() {
        let schema = json!({
            "type": "object",
            "properties": {
                "a": { "const": 1 },
                "b": { "type": "array", "uniqueItems": true, "contains": { "type": "string" } },
                "c": { "type": "number", "exclusiveMaximum": 2, "exclusiveMinimum": 0.5, "multipleOf": 0.25 },
                "d": { "not": { "type": "string" } },
                "e": { "oneOf": [{ "type": "integer" }, { "type": "number" }] },
                "f": { "type": "object", "maxProperties": 1, "minProperties": 1 },
                "g": { "type": ["string", "null"] },
                "h": false,
                "i": { "oneOf": [{ "type": "string" }, { "type": "boolean" }] }
            }
        });
        let value = json!({
            "a": 2,
            "b": [1, 1],
            "c": 2.1,
            "d": "x",
            "e": 3,
            "f": { "x": 1, "y": 2 },
            "g": 1,
            "h": 1,
            "i": 1
        });
        let mut got = errors(&schema, &value);
        got.sort();
        let mut expected = vec![
            "/a must be equal to constant [const]",
            "/b must NOT have duplicate items [uniqueItems]",
            "/b must contain at least 1 valid item(s) [contains]",
            "/c must be < 2 [exclusiveMaximum]",
            "/c must be multiple of 0.25 [multipleOf]",
            "/d must NOT be valid [not]",
            "/e must match exactly one schema in oneOf [oneOf]",
            "/f must NOT have more than 1 properties [maxProperties]",
            "/g must be null,string [type]",
            "/h boolean schema is false [false schema]",
            "/i must be string [type]",
            "/i must be boolean [type]",
            "/i must match exactly one schema in oneOf [oneOf]",
        ];
        expected.sort_unstable();
        assert_eq!(got, expected);
        assert_eq!(
            errors(
                &json!({ "type": "number", "exclusiveMinimum": 0.5 }),
                &json!(0.5)
            ),
            ["/ must be > 0.5 [exclusiveMinimum]"]
        );
        assert_eq!(
            errors(&json!({ "type": "object", "minProperties": 2 }), &json!({})),
            ["/ must NOT have fewer than 2 properties [minProperties]"]
        );
        assert_eq!(
            errors(
                &json!({ "type": "array", "items": [{ "type": "string" }], "additionalItems": false }),
                &json!(["a", 1])
            ),
            ["/ must NOT have more than 1 items [additionalItems]"]
        );
    }
}

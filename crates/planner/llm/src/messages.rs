//! The chat messages of a structured call (SERVER-SPEC §7.3;
//! `structured-messages.ts`): the one builder both the adapter and the
//! budget reservation use, so the reservation always covers what is sent.

use std::fmt;

use serde_json::Value;

use crate::contract::structured_system_prompt;
use crate::error::LlmError;
use crate::json;

/// The longest message, in UTF-16 code units (`text.length`), that leaves
/// the process: 1 MiB, the reference's `MAX_REDACT_INPUT`. A longer one is
/// refused before anything is reserved or sent, so a hostile note cannot force
/// a multi-megabyte scan or request.
pub const MAX_REDACT_INPUT: usize = 1024 * 1024;

/// Appended to the system message on the single JSON-mode fallback request.
pub const STRICT_JSON_INSTRUCTION: &str = "\n\nReturn only a single valid JSON object that matches the requested schema. Do not wrap it in Markdown fences and do not add prose outside the JSON.";

/// Who a message is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// The system message: the prompt and the output contract.
    System,
    /// The user message: the JSON of the input.
    User,
}

impl Role {
    /// The role as Chat Completions writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
        }
    }
}

/// One chat message. Its `Debug` output gives the length, not the content.
#[derive(Clone, PartialEq, Eq)]
pub struct ChatMessage {
    /// Who it is from.
    pub role: Role,
    /// The text.
    pub content: String,
}

impl fmt::Debug for ChatMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatMessage")
            .field("role", &self.role)
            .field("content_bytes", &self.content.len())
            .finish()
    }
}

/// The two messages of a structured call: the system prompt with its output
/// contract, and the input as `JSON.stringify` writes it (`{}` for null).
///
/// # Errors
///
/// [`LlmError`] `prompt_not_found` or `unknown_schema`.
pub fn structured_messages(
    prompt_id: &str,
    version: &str,
    schema_id: &str,
    input: &Value,
) -> Result<[ChatMessage; 2], LlmError> {
    let system = structured_system_prompt(prompt_id, version, schema_id)?;
    let user = match input {
        Value::Null => "{}".to_owned(),
        other => json::stringify(other),
    };
    Ok([
        ChatMessage {
            role: Role::System,
            content: system,
        },
        ChatMessage {
            role: Role::User,
            content: user,
        },
    ])
}

/// The fallback message set: the same messages with
/// [`STRICT_JSON_INSTRUCTION`] appended to the system message.
#[must_use]
pub fn with_strict_json_instruction(messages: &[ChatMessage]) -> Vec<ChatMessage> {
    messages
        .iter()
        .map(|message| match message.role {
            Role::System => ChatMessage {
                role: Role::System,
                content: format!("{}{STRICT_JSON_INSTRUCTION}", message.content),
            },
            Role::User => message.clone(),
        })
        .collect()
}

/// Refuses messages longer than [`MAX_REDACT_INPUT`].
///
/// # Errors
///
/// An `llm_unavailable` that is not retried, naming the length (never the
/// text).
pub fn check_message_sizes(messages: &[ChatMessage]) -> Result<(), LlmError> {
    for message in messages {
        let length: usize = message.content.chars().map(char::len_utf16).sum();
        if length > MAX_REDACT_INPUT {
            return Err(LlmError::unavailable(
                format!(
                    "llm message length {length} exceeds MAX_REDACT_INPUT ({MAX_REDACT_INPUT})"
                ),
                false,
            ));
        }
    }
    Ok(())
}

/// The UTF-8 bytes of every message body (what a byte-based token bound must
/// cover).
#[must_use]
pub fn structured_content_bytes(messages: &[ChatMessage]) -> usize {
    messages.iter().map(|message| message.content.len()).sum()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_structured_call_sends_the_system_prompt_and_the_input() {
        let input = json!({ "task": { "title": "보고서" }, "n": 1.0 });
        let [system, user] =
            structured_messages("decomposition", "v3", "llm.decomposition.v1", &input).unwrap();
        assert_eq!(system.role, Role::System);
        assert_eq!(
            system.content,
            structured_system_prompt("decomposition", "v3", "llm.decomposition.v1").unwrap()
        );
        assert_eq!(user.role.as_str(), "user");
        let parsed: Value = serde_json::from_str(&user.content).unwrap();
        assert_eq!(parsed, json!({ "task": { "title": "보고서" }, "n": 1 }));
        // JavaScript prints the number 1.0 as 1.
        assert!(user.content.contains("\"n\":1") && !user.content.contains("1.0"));

        let [_, empty] =
            structured_messages("task_parse", "v1", "llm.task_parse.v1", &Value::Null).unwrap();
        assert_eq!(empty.content, "{}");
    }

    #[test]
    fn unknown_prompts_and_schemas_are_errors() {
        let input = json!({});
        assert_eq!(
            structured_messages("missing", "v1", "llm.task_parse.v1", &input).err(),
            Some(LlmError::prompt_not_found("missing", "v1"))
        );
        assert_eq!(
            structured_messages("task_parse", "v1", "llm.missing.v1", &input).err(),
            Some(LlmError::unknown_schema("llm.missing.v1"))
        );
    }

    #[test]
    fn the_fallback_appends_the_strict_instruction_to_the_system_message_only() {
        let messages =
            structured_messages("task_parse", "v1", "llm.task_parse.v1", &json!({ "a": 1 }))
                .unwrap();
        let fallback = with_strict_json_instruction(&messages);
        assert_eq!(
            fallback[0].content,
            format!("{}{STRICT_JSON_INSTRUCTION}", messages[0].content)
        );
        assert_eq!(fallback[1], messages[1]);
        assert_eq!(
            structured_content_bytes(&fallback),
            structured_content_bytes(&messages) + STRICT_JSON_INSTRUCTION.len()
        );
    }

    #[test]
    fn messages_longer_than_the_cap_are_refused() {
        let at_cap = ChatMessage {
            role: Role::User,
            content: "x".repeat(MAX_REDACT_INPUT),
        };
        assert_eq!(check_message_sizes(std::slice::from_ref(&at_cap)), Ok(()));
        // UTF-16 units: an astral character counts twice.
        let astral = ChatMessage {
            role: Role::User,
            content: format!("{}\u{1f642}", "x".repeat(MAX_REDACT_INPUT - 1)),
        };
        let error = check_message_sizes(&[at_cap, astral]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "llm message length 1048577 exceeds MAX_REDACT_INPUT (1048576)"
        );
        assert_eq!(
            error
                .unavailable_kind()
                .map(crate::error::Unavailable::retryable),
            Some(false)
        );
    }

    #[test]
    fn content_bytes_count_utf8() {
        let messages = [
            ChatMessage {
                role: Role::System,
                content: "ab".into(),
            },
            ChatMessage {
                role: Role::User,
                content: "가".into(),
            },
        ];
        assert_eq!(structured_content_bytes(&messages), 5);
        assert_eq!(
            format!("{:?}", messages[1]),
            "ChatMessage { role: User, content_bytes: 3 }"
        );
    }
}

//! The Chat Completions request body, the reading of replies and the
//! reservation arithmetic against the TypeScript reference
//! (`tests/fixtures/chat-reference.json`; how it was made is in
//! `docs/planner/README.md`, "LLM layer"). The reference's adapter ran with a
//! stubbed `fetch`, no session header and no `reasoning_effort`: the fork
//! sends no session header, and a reasoning effort only when the user picks
//! one (`chat.rs`'s tests check where it goes).

use std::fmt::Write as _;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::chat::{
    ChatCall, Pricing, REQUEST_HEADERS, Reply, completions_url, interpret_reply, retry_delay_ms,
};
use crate::error::LlmErrorKind;
use crate::messages::{STRICT_JSON_INSTRUCTION, structured_messages};
use crate::port::LlmRequest;
use crate::spend::{
    input_tokens_upper_bound, micro_usd_ceil, reservation_micro_usd,
    stale_reservation_threshold_ms, stale_reservation_threshold_with_fallback_ms,
};

const REFERENCE: &str = include_str!("../tests/fixtures/chat-reference.json");

fn reference() -> Value {
    serde_json::from_str(REFERENCE).unwrap()
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

fn pricing(value: &Value) -> Pricing {
    Pricing::new(
        value["inputUsd"].as_f64().unwrap(),
        value["outputUsd"].as_f64().unwrap(),
        value["cachedInputUsd"].as_f64().unwrap(),
    )
    .unwrap()
}

fn micros(usd: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    let micros = (usd * 1_000_000.0).round() as i64;
    micros
}

fn split_key(key: &str) -> (&str, &str) {
    key.split_once('@').unwrap()
}

fn call_for(case: &Value) -> ChatCall {
    let (prompt_id, version) = split_key(case["promptKey"].as_str().unwrap());
    let mut request = LlmRequest::new(
        prompt_id,
        version,
        case["schemaId"].as_str().unwrap(),
        &case["input"],
    );
    request.max_output_tokens = case["maxOutputTokens"]
        .as_u64()
        .map(|bound| u32::try_from(bound).unwrap());
    ChatCall::new(
        &request,
        case["model"].as_str().unwrap(),
        u32::try_from(case["defaultMaxOutputTokens"].as_u64().unwrap()).unwrap(),
    )
    .unwrap()
}

#[test]
fn the_request_shape_is_the_references() {
    let reference = reference();
    assert_eq!(reference["strictInstruction"], STRICT_JSON_INSTRUCTION);
    let first = &reference["requests"][0];
    assert_eq!(first["promptKey"], reference["shape"]["promptKey"]);
    let call = call_for(first);
    assert_eq!(
        call.body(),
        reference["shape"]["jsonModeBody"].as_str().unwrap()
    );
    assert_eq!(
        call.fallback_body(),
        reference["shape"]["fallbackBody"].as_str().unwrap()
    );
    let body: Value = serde_json::from_str(&call.body()).unwrap();
    let mut keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["max_tokens", "messages", "model", "response_format"]);
    assert!(!call.body().contains("authorization") && !call.body().contains("reasoning_effort"));
}

#[test]
fn every_request_body_is_the_references() {
    let reference = reference();
    let cases = reference["requests"].as_array().unwrap();
    assert_eq!(cases.len(), 16);
    for case in cases {
        let label = format!("{} max {}", case["promptKey"], case["maxOutputTokens"]);
        let call = call_for(case);
        assert_eq!(
            u64::from(call.max_tokens()),
            case["maxTokens"].as_u64().unwrap(),
            "{label}"
        );
        assert_eq!(
            sha256_hex(&call.body()),
            case["jsonModeBodySha256"],
            "{label}"
        );
        assert_eq!(
            sha256_hex(&call.fallback_body()),
            case["fallbackBodySha256"],
            "{label}"
        );
        assert_eq!(
            completions_url("https://api.example.test/v1/"),
            case["url"].as_str().unwrap(),
            "{label}"
        );
        assert_eq!(case["method"], "POST");
        let mut headers: Vec<&str> = REQUEST_HEADERS.iter().map(|(name, _)| *name).collect();
        headers.push("authorization");
        assert_eq!(
            Value::from(headers),
            case["headers"],
            "the transport adds authorization last"
        );
    }
}

fn result_of(reply: Reply) -> Value {
    match reply {
        Reply::Completed(completion) => serde_json::json!({
            "kind": "ok",
            "output": completion.output,
            "usage": {
                "inputTokens": completion.usage.input_tokens,
                "outputTokens": completion.usage.output_tokens,
                "cachedInputTokens": completion.usage.cached_input_tokens,
                "costUsd": completion.usage.cost_usd,
            },
            "model": completion.model,
        }),
        Reply::ResponseFormatUnsupported => serde_json::json!({ "kind": "fallback" }),
        Reply::Retry(error) | Reply::Failed(error) => {
            let unavailable = error.unavailable_kind().unwrap();
            let (status, classification) = match &error.kind {
                LlmErrorKind::Unavailable(crate::error::Unavailable::Gateway {
                    status,
                    classification,
                    ..
                }) => (Value::from(*status), Value::from(classification.as_str())),
                _ => (Value::Null, Value::Null),
            };
            serde_json::json!({
                "kind": "error",
                "message": error.to_string(),
                "reason": unavailable.reason().as_str(),
                "retryable": unavailable.retryable(),
                "status": status,
                "classification": classification,
            })
        }
    }
}

#[test]
fn every_reply_reads_as_the_reference_reads_it() {
    let reference = reference();
    let cases = reference["replies"].as_array().unwrap();
    assert_eq!(cases.len(), 102);
    for case in cases {
        let status = u16::try_from(case["status"].as_u64().unwrap()).unwrap();
        let body = case["body"].as_str().unwrap();
        let label = format!("{status} {body:.60}");
        let reply = interpret_reply(
            status,
            body.as_bytes(),
            &pricing(&case["pricing"]),
            "configured-model",
        );
        // A 429 or 5xx is retried by the transport; with no retries left the
        // reference throws the same error.
        let retried = matches!(reply, Reply::Retry(_));
        assert_eq!(
            retried,
            status == 429 || (status >= 500 && !matches!(reply, Reply::ResponseFormatUnsupported)),
            "{label}"
        );
        let actual = result_of(reply);
        let expected = &case["result"];
        assert_eq!(actual["kind"], expected["kind"], "{label}");
        match expected["kind"].as_str().unwrap() {
            "ok" => {
                assert_eq!(actual["output"], expected["output"], "{label}");
                assert_eq!(actual["model"], expected["model"], "{label}");
                let usage = &expected["usage"];
                assert_eq!(
                    actual["usage"]["inputTokens"], usage["inputTokens"],
                    "{label}"
                );
                assert_eq!(
                    actual["usage"]["outputTokens"], usage["outputTokens"],
                    "{label}"
                );
                assert_eq!(
                    actual["usage"]["cachedInputTokens"],
                    usage
                        .get("cachedInputTokens")
                        .cloned()
                        .unwrap_or(Value::Null),
                    "{label}"
                );
                // The same arithmetic in the same order: equal to the bit.
                assert_eq!(
                    actual["usage"]["costUsd"].as_f64(),
                    usage["costUsd"].as_f64(),
                    "{label}"
                );
            }
            "error" => {
                for field in ["message", "reason", "retryable", "status", "classification"] {
                    assert_eq!(actual[field], expected[field], "{label}: {field}");
                }
            }
            _ => {}
        }
    }
}

#[test]
fn reservations_are_the_references() {
    let reference = reference();
    for case in reference["reservations"].as_array().unwrap() {
        let bound = case["inputTokensUpperBound"].as_u64().unwrap();
        if let Some(key) = case["promptKey"].as_str() {
            let request = reference["requests"]
                .as_array()
                .unwrap()
                .iter()
                .find(|request| request["promptKey"] == key)
                .unwrap();
            let (prompt_id, version) = split_key(key);
            let [system, user] = structured_messages(
                prompt_id,
                version,
                request["schemaId"].as_str().unwrap(),
                &request["input"],
            )
            .unwrap();
            assert_eq!(
                input_tokens_upper_bound(&system.content, &user.content),
                bound,
                "{key}"
            );
        }
        let max_output = u32::try_from(case["maxOutputTokens"].as_u64().unwrap()).unwrap();
        assert_eq!(
            reservation_micro_usd(bound, max_output, &pricing(&case["pricing"])),
            Some(micros(case["reservationUsd"].as_f64().unwrap())),
            "{case}"
        );
    }
}

#[test]
fn rounding_up_is_the_references_in_whole_micro_dollars() {
    let reference = reference();
    for case in reference["roundUp"].as_array().unwrap() {
        let usd = case["usd"].as_f64().unwrap();
        let expected = micros(case["rounded"].as_f64().unwrap());
        if usd < 0.0 {
            // The reference rounds a negative amount to 0; the fork refuses it.
            assert_eq!(expected, 0);
            assert_eq!(micro_usd_ceil(usd), None, "{usd}");
        } else {
            assert_eq!(micro_usd_ceil(usd), Some(expected), "{usd}");
        }
    }
    assert_eq!(micro_usd_ceil(f64::NAN), None);
    assert_eq!(micro_usd_ceil(f64::INFINITY), None);
    assert_eq!(micro_usd_ceil(1e9), Some(1_000_000_000_000_000));
    assert_eq!(
        micro_usd_ceil(1e9 + 1.0),
        None,
        "above the ledger's largest amount"
    );
}

#[test]
fn thresholds_and_delays_are_the_references() {
    let reference = reference();
    for case in reference["stale"].as_array().unwrap() {
        let timeout = case["timeoutMs"].as_u64().unwrap();
        let retries = u32::try_from(case["retries"].as_u64().unwrap()).unwrap();
        let margin = case["marginMs"].as_u64().unwrap();
        assert_eq!(
            stale_reservation_threshold_ms(timeout, retries, margin),
            case["single"].as_u64().unwrap()
        );
        assert_eq!(
            stale_reservation_threshold_with_fallback_ms(timeout, retries, margin),
            case["withFallback"].as_u64().unwrap()
        );
    }
    for case in reference["retryDelays"].as_array().unwrap() {
        let base = case["baseMs"].as_u64().unwrap();
        let jitter = case["jitter"].as_f64().unwrap();
        let sleeps: Vec<u64> = (1..=2)
            .map(|retry| retry_delay_ms(retry, base, jitter))
            .collect();
        assert_eq!(Value::from(sleeps), case["sleeps"], "{case}");
        assert_eq!(case["requests"], 3, "two retries after the first request");
    }
}

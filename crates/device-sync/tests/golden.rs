//! Golden texts of the wire and the record hashes (PHASE5-PLAN §2.11).
//!
//! The server and every app version must keep reading and writing these
//! bytes; a change here is a protocol change (docs/SYNC.md "Protocol v1").
//! On a mismatch the test prints what the code writes now.

// Helpers outside #[test] functions unwrap too.
#![allow(clippy::unwrap_used)]

use rhythm_device_sync::account::{
    self, AccountKey, AuthKey, Ciphertext, Kdf, KeyCommit, Salt, WrappedKey,
};
use rhythm_device_sync::push::{self, PushKey, PushPayload};
use rhythm_device_sync::wire::{
    AccountStatus, BatchAccepted, BatchCommit, BatchPart, BatchRequest, Change, ChangeLine,
    ChangesQuery, DeviceInfo, DeviceList, ErrorBody, ErrorCode, Events, KeyAnswer, KeyState,
    KeySupply, LoggedIn, LoginParams, LoginParamsRequest, LoginRequest, NewPairingCode,
    PairRequest, Paired, PartAccepted, PasswordChange, PushNotice, PushOutcome, PushRegister,
    PushRegistration, PushState, PushUnregistered, QuietHours, RedeemRequest, SecretDeleted,
    SecretInfo, SecretList, SecretName, SecretPut, ServerAi, ServerBackup, Status,
};
use rhythm_device_sync::{
    Body, Digest, PairingCode, Record, RecordKey, RecordType, State, canonical,
};
use serde_json::json;

const TASK: &str = "0190d5c3-7a3b-7cde-8f00-123456789abc";
const PREDECESSOR: &str = "0190d5c3-7a3b-7cde-8f00-0000000000aa";
const EPOCH: &str = "0190d5c4-0000-7000-8000-00000000e70c";
const BATCH: &str = "0190d5c5-1111-7222-8333-444455556666";
const SPACE: &str = "0190d5c2-0000-7000-8000-0000000005ac";
const DEVICE: &str = "0190d5c6-2222-7333-8444-555566667777";
const OTHER_DEVICE: &str = "0190d5c7-3333-7444-8555-666677778888";

fn record(kind: &str, key: &[&str], state: State) -> Record {
    Record::new(
        RecordType::new(kind).unwrap(),
        RecordKey::new(key.iter().copied()).unwrap(),
        state,
    )
}

fn live(value: serde_json::Value) -> State {
    State::Live(Body::from_value(&value).unwrap())
}

fn records() -> Vec<Record> {
    vec![
        record(
            "task",
            &[TASK],
            live(json!({
                "id": TASK,
                "title": "과제 제출",
                "note": "line\nbreak \"quoted\"",
                "due_at": 1_764_000_000_000_i64,
                "estimate_minutes": 90,
                "rule": {"hours": 1.5, "days": [1, 3]},
                "deleted_at": null,
                "updated_at": 1_763_973_900_000_i64,
                "version": 3
            })),
        ),
        record(
            "notice_state",
            &["scc_notice", "12345"],
            live(json!({
                "read_at": "2026-11-24T08:45:00.000Z",
                "saved_at": null,
                "trashed_at": null,
                "feedback": "like"
            })),
        ),
        record("task_dependency", &[TASK, PREDECESSOR], State::Deleted),
        record(
            "settings",
            &["settings"],
            live(json!({"theme": "dark", "clock": "24h"})),
        ),
    ]
}

struct Golden {
    mismatches: Vec<String>,
}

impl Golden {
    fn check(&mut self, name: &str, expected: &str, actual: &str) {
        if expected != actual {
            self.mismatches
                .push(format!("--- {name} now reads:\n{actual}--- end {name}"));
        }
    }
}

impl Drop for Golden {
    fn drop(&mut self) {
        if !self.mismatches.is_empty() && !std::thread::panicking() {
            panic!("golden texts differ:\n{}", self.mismatches.join("\n"));
        }
    }
}

fn line<T: serde::Serialize>(value: &T) -> String {
    format!("{}\n", serde_json::to_string(value).unwrap())
}

#[test]
fn records_hash_as_recorded() {
    let mut golden = Golden {
        mismatches: Vec::new(),
    };
    let mut text = String::new();
    for record in records() {
        let hash: String = record
            .hash()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let body = record.state.body().map_or("", Body::as_str);
        // Canonical text, so the line does not depend on serde_json's map order.
        let value = json!({"type": record.kind.as_str(), "key": record.key.as_str(), "body": body, "hash": hash});
        text.push_str(&format!("{}\n", canonical::to_string(&value)));
    }
    text.push_str(&format!(
        "{}\n",
        canonical::to_string(&json!({"digest": Digest::of(&records()).to_hex()}))
    ));
    golden.check(
        "records.ndjson",
        include_str!("golden/records.ndjson"),
        &text,
    );
}

#[test]
fn a_batch_reads_and_writes_as_recorded() {
    let mut golden = Golden {
        mismatches: Vec::new(),
    };
    let batch = BatchRequest {
        batch_id: BATCH.into(),
        base: 8,
        epoch: EPOCH.into(),
        schema: 1,
        records: records(),
    };
    assert_eq!(batch.validate(), Ok(()));
    let expected = include_str!("golden/batch.json");
    golden.check("batch.json", expected, &line(&batch));
    let accepted = BatchAccepted { rev: 9 };
    golden.check(
        "batch-accepted.json",
        include_str!("golden/batch-accepted.json"),
        &line(&accepted),
    );
    if golden.mismatches.is_empty() {
        assert_eq!(
            serde_json::from_str::<BatchRequest>(expected).unwrap(),
            batch
        );
        assert_eq!(
            serde_json::from_str::<BatchAccepted>(include_str!("golden/batch-accepted.json"))
                .unwrap(),
            accepted
        );
    }
}

#[test]
fn a_batch_in_parts_reads_and_writes_as_recorded() {
    let mut golden = Golden {
        mismatches: Vec::new(),
    };
    let batch = BatchRequest {
        batch_id: BATCH.into(),
        base: 8,
        epoch: EPOCH.into(),
        schema: 1,
        records: records(),
    };
    let part = batch.part(1, 2, 2..4);
    assert_eq!(part.validate(), Ok(()));
    let commit = batch.commit(2);
    assert_eq!(commit.validate(), Ok(()));
    let accepted = PartAccepted { received: 2 };
    golden.check(
        "batch-part.json",
        include_str!("golden/batch-part.json"),
        &line(&part),
    );
    golden.check(
        "part-accepted.json",
        include_str!("golden/part-accepted.json"),
        &line(&accepted),
    );
    golden.check(
        "batch-commit.json",
        include_str!("golden/batch-commit.json"),
        &line(&commit),
    );
    if golden.mismatches.is_empty() {
        assert_eq!(
            serde_json::from_str::<BatchPart>(include_str!("golden/batch-part.json")).unwrap(),
            part
        );
        assert_eq!(
            serde_json::from_str::<PartAccepted>(include_str!("golden/part-accepted.json"))
                .unwrap(),
            accepted
        );
        assert_eq!(
            serde_json::from_str::<BatchCommit>(include_str!("golden/batch-commit.json")).unwrap(),
            commit
        );
    }
}

#[test]
fn a_change_stream_reads_and_writes_as_recorded() {
    let mut golden = Golden {
        mismatches: Vec::new(),
    };
    let mut lines: Vec<ChangeLine> = records()
        .into_iter()
        .zip(5..)
        .map(|(record, rev)| ChangeLine::Change(Change { rev, record }))
        .collect();
    lines.push(ChangeLine::End { head: 9 });
    let expected = include_str!("golden/changes.ndjson");
    golden.check(
        "changes.ndjson",
        expected,
        &lines.iter().map(line).collect::<String>(),
    );
    if golden.mismatches.is_empty() {
        let read: Vec<ChangeLine> = expected
            .lines()
            .map(|text| serde_json::from_str(text).unwrap())
            .collect();
        assert_eq!(read, lines);
    }
    let query = ChangesQuery {
        after: 4,
        epoch: EPOCH.into(),
        schema: 1,
    };
    golden.check(
        "changes-query.txt",
        include_str!("golden/changes-query.txt"),
        &format!("/v1/changes?{}\n", query.to_query_string()),
    );
}

#[test]
fn status_and_errors_read_and_write_as_recorded() {
    let mut golden = Golden {
        mismatches: Vec::new(),
    };
    let status = Status {
        head: 9,
        epoch: EPOCH.into(),
        sync_schema: 1,
        server_time_ms: 1_763_973_900_000,
        records: 4,
        digest: Digest::of(&records()),
    };
    golden.check(
        "status.json",
        include_str!("golden/status.json"),
        &line(&status),
    );
    let error = ErrorBody {
        code: ErrorCode::StaleBase,
        message: "head is 9, not 8".into(),
    };
    golden.check(
        "error.json",
        include_str!("golden/error.json"),
        &line(&error),
    );
    let backup = ServerBackup {
        epoch: EPOCH.into(),
        head: 9,
    };
    golden.check(
        "server-backup.json",
        include_str!("golden/server-backup.json"),
        &line(&backup),
    );
    if golden.mismatches.is_empty() {
        assert_eq!(
            serde_json::from_str::<ServerBackup>(include_str!("golden/server-backup.json"))
                .unwrap(),
            backup
        );
        assert_eq!(
            serde_json::from_str::<Status>(include_str!("golden/status.json")).unwrap(),
            status
        );
        assert_eq!(
            serde_json::from_str::<ErrorBody>(include_str!("golden/error.json")).unwrap(),
            error
        );
    }
}

#[test]
fn pairing_and_device_bodies_read_and_write_as_recorded() {
    let mut golden = Golden {
        mismatches: Vec::new(),
    };
    let code = PairingCode::from_bits(0x1234_5678_9abc);
    let request = PairRequest {
        code: code.clone(),
        name: "내 노트북".into(),
    };
    let paired = Paired {
        device_id: DEVICE.into(),
        token: "5f3c9a1e".repeat(8),
        space: SPACE.into(),
        epoch: EPOCH.into(),
    };
    let new_code = NewPairingCode {
        code,
        expires_at_ms: 1_763_974_500_000,
    };
    let devices = DeviceList {
        devices: vec![
            DeviceInfo {
                id: DEVICE.into(),
                name: "내 노트북".into(),
                created_at_ms: 1_763_973_900_000,
                last_seen_at_ms: 1_763_974_260_000,
                revoked_at_ms: None,
                current: true,
            },
            DeviceInfo {
                id: OTHER_DEVICE.into(),
                name: "phone \"old\"".into(),
                created_at_ms: 1_763_973_960_000,
                last_seen_at_ms: 1_763_973_960_000,
                revoked_at_ms: Some(1_763_974_320_000),
                current: false,
            },
        ],
    };
    golden.check(
        "pair-request.json",
        include_str!("golden/pair-request.json"),
        &line(&request),
    );
    golden.check(
        "paired.json",
        include_str!("golden/paired.json"),
        &line(&paired),
    );
    golden.check(
        "pairing-code.json",
        include_str!("golden/pairing-code.json"),
        &line(&new_code),
    );
    golden.check(
        "devices.json",
        include_str!("golden/devices.json"),
        &line(&devices),
    );
    if golden.mismatches.is_empty() {
        assert_eq!(
            serde_json::from_str::<PairRequest>(include_str!("golden/pair-request.json")).unwrap(),
            request
        );
        assert_eq!(
            serde_json::from_str::<Paired>(include_str!("golden/paired.json")).unwrap(),
            paired
        );
        assert_eq!(
            serde_json::from_str::<NewPairingCode>(include_str!("golden/pairing-code.json"))
                .unwrap(),
            new_code
        );
        assert_eq!(
            serde_json::from_str::<DeviceList>(include_str!("golden/devices.json")).unwrap(),
            devices
        );
        // A person types the code in any form; the wire carries one.
        let typed: PairRequest =
            serde_json::from_str(r#"{"code":"0j6hb-7h6nw","name":"내 노트북"}"#).unwrap();
        assert_eq!(typed, request);
    }
}

/// The device's derivation from a password, against values an independent
/// implementation computed (Python's `cryptography` Argon2id and the
/// standard library's HMAC, task S6): the server's
/// tests and every app version must derive the same `auth` from the same
/// password, or no one can log in.
#[test]
fn the_account_derivation_is_as_recorded() {
    let golden: serde_json::Value =
        serde_json::from_str(include_str!("golden/account-derivation.json")).unwrap();
    for case in ["small", "current"] {
        let case = &golden[case];
        let salt = Salt::parse(case["salt"].as_str().unwrap()).unwrap();
        let kdf: Kdf = serde_json::from_value(case["kdf"].clone()).unwrap();
        let derived =
            account::derive(case["password"].as_str().unwrap().as_bytes(), &salt, &kdf).unwrap();
        assert_eq!(derived.auth.to_hex(), case["auth"].as_str().unwrap());
        assert_eq!(
            account::Derived::from_master(&[0; 32])
                .unwrap()
                .auth
                .to_hex()
                .len(),
            64
        );
        let unlock: String = derived
            .unlock
            .bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(unlock, case["unlock"].as_str().unwrap());
    }
    assert_eq!(
        serde_json::to_value(Kdf::CURRENT).unwrap(),
        golden["current"]["kdf"]
    );
    let key = AccountKey::parse(golden["key"].as_str().unwrap()).unwrap();
    assert_eq!(
        key.commit().to_hex(),
        golden["key_commit"].as_str().unwrap()
    );
}

const ACCOUNT: &str = "0190d5c8-4444-7555-8666-777788889999";

fn hex32(byte: u8) -> String {
    format!("{byte:02x}").repeat(32)
}

/// Account mode's bodies, one per line in a fixed order.
fn account_bodies() -> Vec<String> {
    let salt = Salt::parse("000102030405060708090a0b0c0d0e0f").unwrap();
    let auth = AuthKey::parse(&hex32(0xa1)).unwrap();
    let new_auth = AuthKey::parse(&hex32(0xa2)).unwrap();
    let wrapped = WrappedKey::new(vec![0x5a; 60]).unwrap();
    let commit = KeyCommit::parse(&hex32(0xc0)).unwrap();
    let code = PairingCode::from_bits(0x1234_5678_9abc);
    let status = Status {
        head: 9,
        epoch: EPOCH.into(),
        sync_schema: 2,
        server_time_ms: 1_764_000_000_123,
        records: 4,
        digest: Digest::of(&records()),
    };
    vec![
        line(&LoginParamsRequest {
            name: "minji.kim".into(),
        }),
        line(&LoginParams {
            salt,
            kdf: Kdf::CURRENT,
        }),
        line(&LoginRequest {
            name: "minji.kim".into(),
            auth: auth.clone(),
            device_name: "민지의 노트북".into(),
            platform: "linux".into(),
        }),
        line(&LoggedIn {
            account: ACCOUNT.into(),
            name: "minji.kim".into(),
            device_id: DEVICE.into(),
            token: "0f".repeat(32),
            space: SPACE.into(),
            epoch: EPOCH.into(),
            wrapped_key: wrapped.clone(),
            key_commit: commit,
            key_version: 1,
        }),
        line(&RedeemRequest {
            name: "minji.kim".into(),
            code,
            salt,
            kdf: Kdf::CURRENT,
            auth: auth.clone(),
            wrapped_key: wrapped.clone(),
            key_commit: commit,
            device_name: "민지의 휴대폰".into(),
            platform: "android".into(),
        }),
        line(&PasswordChange {
            auth,
            salt,
            kdf: Kdf::CURRENT,
            new_auth,
            wrapped_key: wrapped,
        }),
        line(&KeySupply {
            key: AccountKey::parse(&hex32(0x4b)).unwrap(),
            resume: false,
        }),
        line(&KeyAnswer {
            key: KeyState::Held,
        }),
        line(&AccountStatus {
            status: status.clone(),
            key: KeyState::Needed,
            key_forgotten: false,
            ai: None,
            feed_alerts: false,
        }),
        line(&SecretPut {
            name: "cybercampus".into(),
            ciphertext: Ciphertext::new(vec![0xee; 40]).unwrap(),
        }),
        line(&SecretName {
            name: "assistant:https://opencode.ai".into(),
        }),
        line(&SecretList {
            secrets: vec![SecretInfo {
                name: "cybercampus".into(),
                updated_at_ms: 1_764_000_000_000,
            }],
        }),
        line(&SecretDeleted { deleted: true }),
        line(&ErrorBody {
            code: ErrorCode::LoginFailed,
            message: "the login failed".into(),
        }),
        line(&Events {
            head: 9,
            key: KeyState::Needed,
            key_forgotten: false,
        }),
        // The account-wide 서버에서 열쇠 지우기 (K3).
        line(&KeySupply {
            key: AccountKey::parse(&hex32(0x4b)).unwrap(),
            resume: true,
        }),
        line(&AccountStatus {
            status,
            key: KeyState::Needed,
            key_forgotten: true,
            ai: None,
            feed_alerts: false,
        }),
        line(&Events {
            head: 9,
            key: KeyState::Needed,
            key_forgotten: true,
        }),
    ]
}

#[test]
fn account_bodies_read_and_write_as_recorded() {
    let mut golden = Golden {
        mismatches: Vec::new(),
    };
    let expected = include_str!("golden/account-bodies.ndjson");
    golden.check(
        "account-bodies.ndjson",
        expected,
        &account_bodies().concat(),
    );
    if !golden.mismatches.is_empty() {
        return;
    }
    let lines: Vec<&str> = expected.lines().collect();
    let round = |index: usize| -> String {
        let text = lines[index];
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        match index {
            0 => line(&serde_json::from_value::<LoginParamsRequest>(value).unwrap()),
            1 => line(&serde_json::from_value::<LoginParams>(value).unwrap()),
            2 => line(&serde_json::from_value::<LoginRequest>(value).unwrap()),
            3 => line(&serde_json::from_value::<LoggedIn>(value).unwrap()),
            4 => line(&serde_json::from_value::<RedeemRequest>(value).unwrap()),
            5 => line(&serde_json::from_value::<PasswordChange>(value).unwrap()),
            6 => line(&serde_json::from_value::<KeySupply>(value).unwrap()),
            7 => line(&serde_json::from_value::<KeyAnswer>(value).unwrap()),
            8 => line(&serde_json::from_value::<AccountStatus>(value).unwrap()),
            9 => line(&serde_json::from_value::<SecretPut>(value).unwrap()),
            10 => line(&serde_json::from_value::<SecretName>(value).unwrap()),
            11 => line(&serde_json::from_value::<SecretList>(value).unwrap()),
            12 => line(&serde_json::from_value::<SecretDeleted>(value).unwrap()),
            13 => line(&serde_json::from_value::<ErrorBody>(value).unwrap()),
            14 | 17 => line(&serde_json::from_value::<Events>(value).unwrap()),
            15 => line(&serde_json::from_value::<KeySupply>(value).unwrap()),
            16 => line(&serde_json::from_value::<AccountStatus>(value).unwrap()),
            _ => panic!("line {index} has no body type"),
        }
    };
    for (index, text) in lines.iter().enumerate() {
        assert_eq!(round(index), format!("{text}\n"), "line {index}");
    }
    // An account-mode status reads as the space's status too, and that is
    // the golden status body's shape.
    let status: Status = serde_json::from_str(lines[8]).unwrap();
    assert_eq!(status.head, 9);
    // A body without the account-wide switch's fields reads it as off.
    assert!(!serde_json::from_str::<KeySupply>(lines[6]).unwrap().resume);
    assert!(
        !serde_json::from_str::<AccountStatus>(lines[8])
            .unwrap()
            .key_forgotten
    );
}

fn push_bodies() -> Vec<String> {
    let quiet = QuietHours {
        start_minute: 23 * 60,
        end_minute: 7 * 60,
        time_zone: "Asia/Seoul".into(),
    };
    vec![
        line(&PushRegister {
            provider: "fcm".into(),
            token: "cZ1x:APA91bF-golden_token".into(),
            key: PushKey::from_bytes([0x3c; 32]),
            categories: vec!["cybercampus".into(), "replan".into()],
            sensitivity: "important".into(),
            quiet: Some(quiet.clone()),
        }),
        line(&PushState {
            providers: vec!["fcm".into()],
            registration: Some(PushRegistration {
                provider: "fcm".into(),
                categories: vec!["cybercampus".into(), "replan".into()],
                sensitivity: "important".into(),
                quiet: Some(quiet),
                registered_at_ms: 1_764_000_000_000,
            }),
        }),
        line(&PushState {
            providers: Vec::new(),
            registration: None,
        }),
        line(&PushUnregistered { removed: true }),
        line(&PushNotice {
            category: "cybercampus".into(),
            title: "새 과제: 자료구조 3".into(),
            body: "마감 12월 1일 23:59".into(),
            target: Some("assignment/42".into()),
            dedupe: Some("assignment:42:new".into()),
            admits: Some(vec!["important".into(), "all".into()]),
            expires_at_ms: Some(1_764_086_400_000),
        }),
        line(&PushNotice {
            category: "replan".into(),
            title: "다시 맞추기 제안".into(),
            body: String::new(),
            target: None,
            dedupe: None,
            admits: None,
            expires_at_ms: None,
        }),
        line(&PushOutcome {
            devices: 2,
            queued: 1,
            duplicates: 0,
            filtered: 1,
            skipped: 0,
        }),
    ]
}

#[test]
fn push_bodies_read_and_write_as_recorded() {
    let mut golden = Golden {
        mismatches: Vec::new(),
    };
    let expected = include_str!("golden/push-bodies.ndjson");
    golden.check("push-bodies.ndjson", expected, &push_bodies().concat());
    if !golden.mismatches.is_empty() {
        return;
    }
    let lines: Vec<&str> = expected.lines().collect();
    let round = |index: usize| -> String {
        let value: serde_json::Value = serde_json::from_str(lines[index]).unwrap();
        match index {
            0 => line(&serde_json::from_value::<PushRegister>(value).unwrap()),
            1 | 2 => line(&serde_json::from_value::<PushState>(value).unwrap()),
            3 => line(&serde_json::from_value::<PushUnregistered>(value).unwrap()),
            4 | 5 => line(&serde_json::from_value::<PushNotice>(value).unwrap()),
            _ => line(&serde_json::from_value::<PushOutcome>(value).unwrap()),
        }
    };
    for (index, text) in lines.iter().enumerate() {
        assert_eq!(round(index), format!("{text}\n"), "line {index}");
    }
    // A registration without quiet hours may leave the field out.
    let register: PushRegister = serde_json::from_str(
        r#"{"provider":"fcm","token":"t","key":"3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c","categories":[],"sensitivity":"all"}"#,
    )
    .unwrap();
    assert_eq!(register.quiet, None);
}

/// `push-sealed.ndjson` was made by an independent implementation (Python's
/// `cryptography` AES-GCM and `json.dumps` with `ensure_ascii=False` and no
/// spaces): the payload's text, the sealed bytes and FCM's data map.
#[test]
fn push_payloads_seal_as_recorded() {
    let vectors = include_str!("golden/push-sealed.ndjson");
    let mut count = 0;
    for text in vectors.lines() {
        let vector: serde_json::Value = serde_json::from_str(text).unwrap();
        let field = |name: &str| vector[name].as_str().unwrap().to_owned();
        let key = PushKey::parse(&field("key")).unwrap();
        let device = field("device");
        let nonce_bytes: Vec<u8> = (0..12)
            .map(|index| u8::from_str_radix(&field("nonce")[index * 2..index * 2 + 2], 16).unwrap())
            .collect();
        let nonce: [u8; 12] = nonce_bytes.try_into().unwrap();
        let payload: PushPayload = serde_json::from_str(&field("payload")).unwrap();
        assert_eq!(
            String::from_utf8(push::payload_bytes(&payload).unwrap()).unwrap(),
            field("payload")
        );
        let sealed = push::seal(&key, &device, nonce, &payload).unwrap();
        let hex: String = sealed.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(hex, field("sealed"));
        assert_eq!(push::open(&key, &device, &sealed).unwrap(), payload);
        assert_eq!(vector["data"]["v"], "1");
        count += 1;
    }
    assert_eq!(count, 2);
}

/// An account's status when its server runs AI jobs (B36): the host and
/// model the account's consent and screen name, never the key. A status
/// without them (the server holds no key) is `account-bodies.ndjson`'s.
#[test]
fn ai_bodies_read_and_write_as_recorded() {
    let mut golden = Golden {
        mismatches: Vec::new(),
    };
    let status = AccountStatus {
        status: Status {
            head: 9,
            epoch: EPOCH.into(),
            sync_schema: 2,
            server_time_ms: 1_764_000_000_123,
            records: 4,
            digest: Digest::of(&records()),
        },
        key: KeyState::Held,
        key_forgotten: false,
        ai: Some(ServerAi {
            host: "opencode.ai".into(),
            model: "deepseek-v4.1-flash".into(),
        }),
        feed_alerts: false,
    };
    let expected = include_str!("golden/ai-bodies.ndjson");
    golden.check("ai-bodies.ndjson", expected, &line(&status));
    if !golden.mismatches.is_empty() {
        return;
    }
    let read: AccountStatus = serde_json::from_str(expected.trim_end()).unwrap();
    assert_eq!(read, status);
    // A device that reads it as the space's status sees the space's fields.
    let space: Status = serde_json::from_str(expected.trim_end()).unwrap();
    assert_eq!(space.head, 9);
}

/// An account's status when its server keeps the shared notice feed and its
/// cores push the feed's new notices (`serve --feed`, PHASE8-PLAN E1): one
/// field more, absent from every other status.
#[test]
fn feed_alert_bodies_read_and_write_as_recorded() {
    let mut golden = Golden {
        mismatches: Vec::new(),
    };
    let status = AccountStatus {
        status: Status {
            head: 9,
            epoch: EPOCH.into(),
            sync_schema: 2,
            server_time_ms: 1_764_000_000_123,
            records: 4,
            digest: Digest::of(&records()),
        },
        key: KeyState::Held,
        key_forgotten: false,
        ai: None,
        feed_alerts: true,
    };
    let expected = include_str!("golden/feed-bodies.ndjson");
    golden.check("feed-bodies.ndjson", expected, &line(&status));
    if !golden.mismatches.is_empty() {
        return;
    }
    let read: AccountStatus = serde_json::from_str(expected.trim_end()).unwrap();
    assert_eq!(read, status);
    // A device that reads it without the field reads false.
    let older: AccountStatus =
        serde_json::from_str(&expected.trim_end().replace(r#","feed_alerts":true"#, "")).unwrap();
    assert!(!older.feed_alerts);
}

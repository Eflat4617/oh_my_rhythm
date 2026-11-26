//! Persistent AI model inventory, preferences, notice vectors and classifications.
//! No filesystem or inference work.
use super::{trash::NOT_TRASHED, Store};
use crate::intelligence::classification::config_hash;
use rusqlite::{params, params_from_iter, types::Value as SqlValue, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiModel {
    pub id: String,
    pub catalog_id: Option<String>,
    pub name: String,
    pub ownership: String,
    /// `generation` or `embedding`; persisted so a retired catalog entry keeps
    /// its role. Generation models are no longer offered (#226); existing rows
    /// stay until the user removes them.
    #[serde(default = "default_model_kind")]
    pub kind: String,
    pub path: String,
    #[serde(default)]
    pub storage_directory: Option<String>,
    pub sha256: Option<String>,
    pub expected_sha256: Option<String>,
    pub expected_bytes: Option<u64>,
    pub bytes: u64,
    pub source_revision: Option<String>,
    pub source_filename: Option<String>,
    pub status: String,
    pub downloaded_bytes: u64,
    pub resume_etag: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

/// Optional vision projector (mmproj) belonging to one model. It is a separate
/// artifact with its own integrity identity, so a text-only install or a failed
/// projector download never invalidates the model weights.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiProjector {
    pub model_id: String,
    pub path: String,
    pub sha256: Option<String>,
    pub expected_sha256: String,
    pub expected_bytes: u64,
    pub bytes: u64,
    pub status: String,
    pub downloaded_bytes: u64,
    pub resume_etag: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiPreferences {
    #[serde(default)]
    pub model_directory: Option<String>,
    #[serde(default)]
    pub embedding_model_id: Option<String>,
    /// Automatic classification runs only when an embedding model is installed.
    #[serde(default = "default_enabled")]
    pub classification_enabled: bool,
}

fn default_model_kind() -> String {
    "generation".into()
}

fn default_enabled() -> bool {
    true
}

/// One revision-scoped embedding classification. The raw score and margin stay
/// local; the UI receives only the category and the low-confidence marker.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AiClassification {
    pub document_id: i64,
    pub revision_id: i64,
    pub category: String,
    pub low_confidence: bool,
}

/// A notice whose latest-revision embedding is close to another notice's. The
/// cosine score stays local; `duplicate` marks a likely cross-post.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SimilarNotice {
    pub document_id: i64,
    pub source_id: String,
    pub source_name: String,
    pub title: String,
    pub published_at: String,
    pub duplicate: bool,
}

/// One validated classification write. A struct keeps the persistence
/// boundary readable without loosening argument validation.
pub struct ClassificationWrite<'a> {
    pub document_id: i64,
    pub revision_id: i64,
    pub model_sha256: &'a str,
    pub config_hash: &'a str,
    pub category: &'a str,
    pub score: f32,
    pub margin: f32,
    pub low_confidence: bool,
}

#[derive(Clone, Debug)]
pub struct StoredEmbedding {
    pub dim: u32,
    pub vector: Vec<f32>,
}

const PROJECTOR_COLUMNS: &str = "model_id,path,sha256,expected_sha256,expected_bytes,bytes,status,downloaded_bytes,resume_etag,error";
const MODEL_COLUMNS: &str = "id,catalog_id,name,ownership,path,sha256,expected_sha256,expected_bytes,bytes,source_revision,source_filename,status,downloaded_bytes,resume_etag,error,created_at,updated_at,storage_directory,kind";
/// Upper bound on rows returned by the list/candidate queries below.
const MAX_LIST_LIMIT: u32 = 100;
/// Byte cap for stored paths and error text.
const MAX_FIELD_BYTES: usize = 8192;
/// Largest stored embedding dimension.
const MAX_EMBEDDING_DIM: usize = 8192;
/// Newest latest-revision vectors compared per similarity request, so cost
/// stays bounded as the archive grows. Older notices are not matched.
pub const SIMILARITY_WINDOW: usize = 2000;
/// Lowest cosine score shown as a similar notice.
const SIMILAR_MIN_SCORE: f32 = 0.75;
/// Duplicates need this score plus an identical normalized title and the same
/// digit runs in the body, so a notice with other dates, times or amounts is
/// never treated as a copy.
const DUPLICATE_MIN_SCORE: f32 = 0.97;
/// The Workers AI model of the feed's vectors and categories (`docs/FEED.md`,
/// `embedding.model`). A feed row is used while its scope (`<model>#<config
/// hash>`) names this model, whatever its config hash, so a collector config
/// change keeps working in apps not yet updated (user decision, #177 PR 5).
/// Its vectors are comparable with the local GGUF's (#170).
pub const FEED_MODEL: &str = "@cf/qwen/qwen3-embedding-0.6b";
/// SHA-256 of the catalog's pinned embedding model: the model of the classes
/// an account's server sends (`crates/sync-server` reads the same catalog).
fn pinned_embedding_sha() -> Option<String> {
    static PINNED: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    PINNED
        .get_or_init(|| {
            crate::intelligence::models::catalog()
                .into_iter()
                .find(|entry| entry.kind == "embedding")
                .map(|entry| entry.sha256)
        })
        .clone()
}
/// The latest revision of `d`.
pub(super) const LATEST_REVISION: &str =
    "(SELECT MAX(r.id) FROM document_revisions r WHERE r.document_id=d.id)";
/// Joins `d` to its category at `revision` (SQL): the feed's (`fc`) for a
/// notice the feed described, the local model's (`lc`) for any other. Binds
/// the feed model, then the local SHA-256 (NULL without an installed model)
/// and config hash.
pub(super) fn classification_join(revision: &str) -> String {
    format!(
        "LEFT JOIN feed_classifications fc ON d.from_feed=1 AND fc.document_id=d.id AND fc.revision_id={revision}
           AND substr(fc.scope,1,instr(fc.scope,'#')-1)=?
         LEFT JOIN notice_classifications lc ON d.from_feed=0 AND lc.document_id=d.id AND lc.revision_id={revision}
           AND lc.model_sha256=? AND lc.config_hash=?"
    )
}
/// The latest-revision category of `d` (NULL when unclassified), chosen as
/// `classification_join` chooses it and with the same bound values. Only the
/// branch of the notice's origin runs, so a whole-archive count stays close to
/// one lookup per notice.
pub(super) const CURRENT_CATEGORY: &str = "CASE WHEN d.from_feed=1 THEN
     (SELECT fc.category FROM feed_classifications fc WHERE fc.document_id=d.id
        AND fc.revision_id=(SELECT MAX(r.id) FROM document_revisions r WHERE r.document_id=d.id)
        AND substr(fc.scope,1,instr(fc.scope,'#')-1)=?)
   ELSE (SELECT lc.category FROM notice_classifications lc WHERE lc.document_id=d.id
        AND lc.revision_id=(SELECT MAX(r.id) FROM document_revisions r WHERE r.document_id=d.id)
        AND lc.model_sha256=? AND lc.config_hash=?) END";
/// Joins `d` to its vector at `revision` like `classification_join` (`fe`
/// from the feed, `le` local). Binds the feed model, then the local SHA-256.
/// `VECTOR_COLUMNS` reads the revision, the local dimension (NULL for the
/// feed's int8 encoding) and the bytes for `decode_vector`.
pub(super) fn vector_join(revision: &str) -> String {
    format!(
        "LEFT JOIN feed_embeddings fe ON d.from_feed=1 AND fe.document_id=d.id AND fe.revision_id={revision}
           AND substr(fe.scope,1,instr(fe.scope,'#')-1)=?
         LEFT JOIN notice_embeddings le ON d.from_feed=0 AND le.document_id=d.id AND le.revision_id={revision}
           AND le.model_sha256=?"
    )
}
pub(super) const VECTOR_COLUMNS: &str =
    "COALESCE(fe.revision_id,le.revision_id),le.dim,COALESCE(fe.vector,le.vector)";
pub(super) const HAS_VECTOR: &str = "COALESCE(fe.vector,le.vector) IS NOT NULL";
/// A vector read through `VECTOR_COLUMNS`: the feed's int8 encoding when
/// `dim` is NULL, the local f32 one otherwise. Both decode to unit length.
pub(super) fn decode_vector(dim: Option<i64>, bytes: &[u8]) -> Result<Vec<f32>, String> {
    let Some(dim) = dim else {
        return match rhythm_feed::vector::decode(bytes) {
            Ok(mut vectors) if vectors.len() == 1 => Ok(vectors.remove(0)),
            _ => Err("저장된 임베딩이 완전하지 않습니다.".into()),
        };
    };
    decode_embedding(dim, bytes)
}
pub(super) fn decode_embedding(dim: i64, bytes: &[u8]) -> Result<Vec<f32>, String> {
    let dim =
        usize::try_from(dim).map_err(|_| "저장된 임베딩 크기가 올바르지 않습니다.".to_string())?;
    if dim == 0 || dim > MAX_EMBEDDING_DIM || bytes.len() != dim * 4 {
        return Err("저장된 임베딩이 완전하지 않습니다.".into());
    }
    let vector = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect::<Vec<_>>();
    if vector.iter().any(|value| !value.is_finite()) {
        return Err("저장된 임베딩 값이 올바르지 않습니다.".into());
    }
    Ok(vector)
}
/// Stored vectors are unit length, so the dot product is the cosine.
pub(super) fn cosine(a: &[f32], b: &[f32]) -> Option<f32> {
    (a.len() == b.len()).then(|| a.iter().zip(b).map(|(x, y)| x * y).sum())
}
fn normalized_title(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
/// Splits leading board tags such as `[공지]` or `(학부)` from a title.
fn title_tags(title: &str) -> (Vec<String>, String) {
    const BRACKETS: [(char, char); 7] = [
        ('[', ']'),
        ('(', ')'),
        ('<', '>'),
        ('【', '】'),
        ('［', '］'),
        ('（', '）'),
        ('〈', '〉'),
    ];
    let mut tags = Vec::new();
    let mut rest = title.trim_start();
    while let Some(&(open, close)) = BRACKETS.iter().find(|(open, _)| rest.starts_with(*open)) {
        let Some(end) = rest.find(close) else {
            break;
        };
        tags.push(normalized_title(&rest[open.len_utf8()..end]));
        rest = rest[end + close.len_utf8()..].trim_start();
    }
    (tags, normalized_title(rest))
}
/// Board reposts add or drop tags; a conflicting tag can name another
/// audience (`[학부]` vs `[대학원]`), so one side's tags must contain the
/// other's. Digits anywhere in the title, tags included, must still agree.
fn same_title(a: &str, b: &str) -> bool {
    let ((a_tags, a_rest), (b_tags, b_rest)) = (title_tags(a), title_tags(b));
    let subset = |x: &[String], y: &[String]| x.iter().all(|tag| y.contains(tag));
    !a_rest.is_empty()
        && a_rest == b_rest
        && (subset(&a_tags, &b_tags) || subset(&b_tags, &a_tags))
        && digit_runs(a) == digit_runs(b)
}
/// Digit runs that are not contact numbers, so an appended contact line does
/// not split a cross-post. Full-width digits (U+FF10–U+FF19) read as ASCII,
/// so `３월` and `3월` match and two full-width dates still differ. Dates
/// written in words are not read.
fn digit_runs(text: &str) -> Vec<String> {
    let chars = text
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
            _ => c,
        })
        .collect::<Vec<_>>();
    let mut runs = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let start = index;
        while index < chars.len() && chars[index].is_ascii_digit() {
            index += 1;
        }
        if index > start {
            runs.push(start..index);
        } else {
            index += 1;
        }
    }
    // One separator, optionally followed by a space, joins two runs.
    let joined = |a: &std::ops::Range<usize>, b: &std::ops::Range<usize>, separators: &str| matches!(&chars[a.end..b.start], [s] | [s, ' '] if separators.contains(*s));
    let mut contact = vec![false; runs.len()];
    for k in 0..runs.len() {
        let run = &runs[k];
        // Area code: 02-705-8123, 02)705-8123, 010.1234.5678.
        if k + 2 < runs.len() {
            let (b, c) = (&runs[k + 1], &runs[k + 2]);
            if chars[run.start] == '0'
                && (2..=3).contains(&run.len())
                && joined(run, b, "-.)")
                && (3..=4).contains(&b.len())
                && joined(b, c, "-.")
                && c.len() == 4
            {
                contact[k..=k + 2].fill(true);
            }
        }
        // Local number: 705-8123, but not inside a longer chain. A four-digit
        // exchange is accepted only after a contact word, because `2025-2026`
        // is a year range.
        if k + 1 < runs.len() {
            let next = &runs[k + 1];
            let chained = (k > 0 && joined(&runs[k - 1], run, "-.)"))
                || (k + 2 < runs.len() && joined(next, &runs[k + 2], "-."));
            if !chained
                && next.len() == 4
                && joined(run, next, "-")
                && (run.len() == 3 || (run.len() == 4 && after_contact_word(&chars[..run.start])))
            {
                contact[k..=k + 1].fill(true);
            }
        }
        // Extension: 내선 8123, ☎ 8123, Tel. 8123.
        if (3..=4).contains(&run.len()) && after_contact_word(&chars[..run.start]) {
            contact[k] = true;
        }
    }
    runs.into_iter()
        .zip(contact)
        .filter(|(_, contact)| !contact)
        .map(|(run, _)| chars[run].iter().collect())
        .collect()
}
/// True when `prefix` ends with a contact word, ignoring spaces and `.:()`.
fn after_contact_word(prefix: &[char]) -> bool {
    let end = prefix
        .iter()
        .rposition(|c| !(c.is_whitespace() || ".:()".contains(*c)))
        .map_or(0, |i| i + 1);
    let tail = prefix[end.saturating_sub(3)..end]
        .iter()
        .collect::<String>()
        .to_lowercase();
    ["내선", "☎", "tel", "전화", "연락처"]
        .iter()
        .any(|word| tail.ends_with(word))
}
struct WindowNotice {
    document_id: i64,
    revision_id: i64,
    source_id: String,
    source_name: String,
    title: String,
    published_at: String,
    vector: Vec<f32>,
}
fn id_pair(row: &Row<'_>) -> rusqlite::Result<(i64, i64)> {
    Ok((row.get(0)?, row.get(1)?))
}
fn classification_row(row: &Row<'_>) -> rusqlite::Result<AiClassification> {
    Ok(AiClassification {
        document_id: row.get(0)?,
        revision_id: row.get(1)?,
        category: row.get(2)?,
        low_confidence: row.get(3)?,
    })
}
fn valid_local(local: Option<(&str, &str)>) -> bool {
    local.is_none_or(|(model, config)| valid_hash(model) && valid_hash(config))
}
/// The values `classification_join` binds.
fn classification_values(local: Option<(&str, &str)>) -> Vec<SqlValue> {
    let (model, config) = local.unzip();
    vec![
        SqlValue::Text(FEED_MODEL.into()),
        model.map_or(SqlValue::Null, |v| SqlValue::Text(v.into())),
        config.map_or(SqlValue::Null, |v| SqlValue::Text(v.into())),
    ]
}
fn model_row(row: &Row<'_>) -> rusqlite::Result<AiModel> {
    Ok(AiModel {
        id: row.get(0)?,
        catalog_id: row.get(1)?,
        name: row.get(2)?,
        ownership: row.get(3)?,
        path: row.get(4)?,
        sha256: row.get(5)?,
        expected_sha256: row.get(6)?,
        expected_bytes: row.get::<_, Option<i64>>(7)?.map(|v| v as u64),
        bytes: row.get::<_, i64>(8)? as u64,
        source_revision: row.get(9)?,
        source_filename: row.get(10)?,
        status: row.get(11)?,
        downloaded_bytes: row.get::<_, i64>(12)? as u64,
        resume_etag: row.get(13)?,
        error: row.get(14)?,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
        storage_directory: row.get(17)?,
        kind: row.get(18)?,
    })
}
fn projector_row(row: &Row<'_>) -> rusqlite::Result<AiProjector> {
    Ok(AiProjector {
        model_id: row.get(0)?,
        path: row.get(1)?,
        sha256: row.get(2)?,
        expected_sha256: row.get(3)?,
        expected_bytes: row.get::<_, i64>(4)? as u64,
        bytes: row.get::<_, i64>(5)? as u64,
        status: row.get(6)?,
        downloaded_bytes: row.get::<_, i64>(7)? as u64,
        resume_etag: row.get(8)?,
        error: row.get(9)?,
    })
}
pub(super) fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
// Filesystem permissions, link checks and canonicalization belong to the caller.
// The persistence boundary still rejects malformed or relative directory input.
fn validate_model_directory(directory: Option<&str>) -> Result<(), String> {
    if directory.is_some_and(|directory| {
        directory.len() > 4096
            || directory.contains('\0')
            || !std::path::Path::new(directory).is_absolute()
    }) {
        return Err("모델 저장 폴더는 올바른 절대 경로로 지정해 주세요.".into());
    }
    Ok(())
}
fn changed(count: usize) -> Result<(), String> {
    if count == 0 {
        Err("AI 항목을 찾을 수 없거나 상태가 변경되었습니다.".into())
    } else {
        Ok(())
    }
}

/// Service name the retired remote engine stored its API key under, keyed by
/// the normalized origin. It follows this build's identifier, so the fork never
/// deletes an item of the upstream Rhythm app. Migration 033 and every restore
/// delete keys under this service: never store a new credential under it.
#[cfg(all(not(test), any(target_os = "macos", windows)))]
const RETIRED_REMOTE_KEY_SERVICE: &str = "io.github.eflat4617.ohmyrhythm.remote-ai";

/// Deletes the retired remote engine's API key (#226) while migration 033 can
/// still read the saved origin. The key was only ever in the OS credential
/// store. Best effort: a locked or unavailable store must not keep the profile
/// from opening, so a failure is logged and the key stays behind.
pub(super) fn clear_retired_remote_key(connection: &rusqlite::Connection) {
    let base: Option<String> = connection
        .query_row(
            "SELECT remote_base_url FROM ai_preferences WHERE id=1",
            [],
            |row| row.get(0),
        )
        .ok()
        .flatten();
    let Some(origin) = base
        .as_deref()
        .and_then(|base| url::Url::parse(base).ok())
        .map(|url| url.origin().ascii_serialization())
        .filter(|origin| origin != "null")
    else {
        return;
    };
    if let Err(error) = delete_remote_key(&origin) {
        eprintln!("AI: 이전 원격 API 키를 삭제하지 못했습니다: {error}");
    }
}

#[cfg(test)]
thread_local! {
    /// Origins whose key a test migration deleted; tests never touch the real store.
    pub(super) static DELETED_REMOTE_KEYS: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn delete_remote_key(origin: &str) -> Result<(), String> {
    DELETED_REMOTE_KEYS.with(|keys| keys.borrow_mut().push(origin.to_owned()));
    Ok(())
}

#[cfg(all(not(test), any(target_os = "macos", windows)))]
fn delete_remote_key(origin: &str) -> Result<(), String> {
    let error = match keyring::Entry::new(RETIRED_REMOTE_KEY_SERVICE, origin)
        .map_err(|error| error.to_string())?
        .delete_credential()
    {
        Ok(()) | Err(keyring::Error::NoEntry) => return Ok(()),
        Err(error) => error.to_string(),
    };
    #[cfg(target_os = "macos")]
    return delete_with_security_tool(origin).map_err(|tool| format!("{error}; {tool}"));
    #[cfg(windows)]
    Err(error)
}

/// Every release is ad-hoc signed with a new code hash, and the keychain
/// refuses to let one binary delete an item another binary saved (-25244), so
/// the key an earlier Rhythm saved can't be deleted through `keyring`. Apple's
/// `security` tool can delete it without a prompt. Fixed arguments, no shell.
#[cfg(all(not(test), target_os = "macos"))]
fn delete_with_security_tool(origin: &str) -> Result<(), String> {
    let output = std::process::Command::new("/usr/bin/security")
        .args([
            "delete-generic-password",
            "-s",
            RETIRED_REMOTE_KEY_SERVICE,
            "-a",
            origin,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    // 44: no such item, so nothing is left to delete.
    match output.status.code() {
        Some(0 | 44) => Ok(()),
        _ => Err(String::from_utf8_lossy(&output.stderr).trim().to_owned()),
    }
}

/// Other hosts never had a credential store backend, so no key was saved.
#[cfg(all(not(test), not(any(target_os = "macos", windows))))]
fn delete_remote_key(_origin: &str) -> Result<(), String> {
    Ok(())
}

impl Store {
    pub(super) fn reset_ai_interrupted(&self) -> Result<(), String> {
        self.connection.execute_batch("UPDATE ai_models SET status='cancelled',error='설치가 중단되었습니다. 이어받기를 선택해 주세요.',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE status IN ('downloading','verifying'); UPDATE ai_projectors SET status='cancelled',error='이미지 인식 모듈 설치가 중단되었습니다. 이어받기를 선택해 주세요.',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE status IN ('downloading','verifying');").map_err(|e|e.to_string())
    }
    pub fn ai_models(&self) -> Result<Vec<AiModel>, String> {
        self.connection
            .prepare(&format!(
                "SELECT {MODEL_COLUMNS} FROM ai_models ORDER BY created_at,id"
            ))
            .map_err(|e| e.to_string())?
            .query_map([], model_row)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }
    pub fn ai_model(&self, id: &str) -> Result<Option<AiModel>, String> {
        self.connection
            .query_row(
                &format!("SELECT {MODEL_COLUMNS} FROM ai_models WHERE id=?1"),
                [id],
                model_row,
            )
            .optional()
            .map_err(|e| e.to_string())
    }
    /// Caller owns filesystem validation; `installed` requires an actual artifact identity.
    pub fn ai_upsert_model(&self, model: &AiModel) -> Result<(), String> {
        validate_model_directory(model.storage_directory.as_deref())?;
        if model.bytes > i64::MAX as u64
            || model.downloaded_bytes > i64::MAX as u64
            || model.expected_bytes.is_some_and(|v| v > i64::MAX as u64)
            || model.id.is_empty()
            || model.id.len() > 128
            || model.name.trim().is_empty()
            || model.name.len() > 512
            || model.path.is_empty()
            || model.path.len() > MAX_FIELD_BYTES
            || model.sha256.as_deref().is_some_and(|h| !valid_hash(h))
            || model
                .expected_sha256
                .as_deref()
                .is_some_and(|h| !valid_hash(h))
            || (model.status == "installed"
                && (model.sha256.is_none()
                    || model.bytes == 0
                    || model
                        .expected_sha256
                        .as_ref()
                        .is_some_and(|expected| model.sha256.as_ref() != Some(expected))
                    || model
                        .expected_bytes
                        .is_some_and(|expected| expected != model.bytes)))
            || !["generation", "embedding"].contains(&model.kind.as_str())
            || model
                .error
                .as_ref()
                .is_some_and(|e| e.len() > MAX_FIELD_BYTES)
        {
            return Err("모델 등록 정보를 확인해 주세요.".into());
        }
        self.connection.execute("INSERT INTO ai_models(id,catalog_id,name,ownership,path,sha256,expected_sha256,expected_bytes,bytes,source_revision,source_filename,status,downloaded_bytes,resume_etag,error,storage_directory,kind) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17) ON CONFLICT(id) DO UPDATE SET catalog_id=excluded.catalog_id,name=excluded.name,ownership=excluded.ownership,path=excluded.path,sha256=excluded.sha256,expected_sha256=excluded.expected_sha256,expected_bytes=excluded.expected_bytes,bytes=excluded.bytes,source_revision=excluded.source_revision,source_filename=excluded.source_filename,status=excluded.status,downloaded_bytes=excluded.downloaded_bytes,resume_etag=excluded.resume_etag,error=excluded.error,storage_directory=excluded.storage_directory,kind=excluded.kind,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')", params![model.id,model.catalog_id,model.name,model.ownership,model.path,model.sha256,model.expected_sha256,model.expected_bytes.map(|v|v as i64),model.bytes as i64,model.source_revision,model.source_filename,model.status,model.downloaded_bytes as i64,model.resume_etag,model.error,model.storage_directory,model.kind]).map_err(|e|e.to_string())?;
        Ok(())
    }
    /// Removes inventory only; never deletes files. Derived embedding vectors
    /// and classifications are removed with the model identity they belong to.
    pub fn ai_remove_model(&self, id: &str) -> Result<(), String> {
        let sha: Option<String> = self
            .connection
            .query_row("SELECT sha256 FROM ai_models WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .optional()
            .map_err(|e| e.to_string())?
            .flatten();
        changed(
            self.connection
                .execute("DELETE FROM ai_models WHERE id=?1", [id])
                .map_err(|e| e.to_string())?,
        )?;
        if let Some(sha) = sha {
            self.connection
                .execute(
                    "DELETE FROM notice_embeddings WHERE model_sha256=?1",
                    [&sha],
                )
                .map_err(|e| e.to_string())?;
            self.connection
                .execute(
                    "DELETE FROM notice_classifications WHERE model_sha256=?1",
                    [&sha],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    /// Projector rows only come from the retired vision install, so only tests
    /// write or list them; removal and restore read one through `ai_projector`.
    #[cfg(test)]
    pub fn ai_projectors(&self) -> Result<Vec<AiProjector>, String> {
        self.connection
            .prepare(&format!(
                "SELECT {PROJECTOR_COLUMNS} FROM ai_projectors ORDER BY model_id"
            ))
            .map_err(|e| e.to_string())?
            .query_map([], projector_row)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }
    pub fn ai_projector(&self, model_id: &str) -> Result<Option<AiProjector>, String> {
        self.connection
            .query_row(
                &format!("SELECT {PROJECTOR_COLUMNS} FROM ai_projectors WHERE model_id=?1"),
                [model_id],
                projector_row,
            )
            .optional()
            .map_err(|e| e.to_string())
    }
    /// Caller owns filesystem validation; `installed` requires the actual artifact identity.
    #[cfg(test)]
    pub fn ai_upsert_projector(&self, projector: &AiProjector) -> Result<(), String> {
        if projector.path.is_empty()
            || projector.path.len() > MAX_FIELD_BYTES
            || projector.expected_bytes == 0
            || projector.expected_bytes > i64::MAX as u64
            || projector.bytes > i64::MAX as u64
            || projector.downloaded_bytes > i64::MAX as u64
            || !valid_hash(&projector.expected_sha256)
            || projector.sha256.as_deref().is_some_and(|h| !valid_hash(h))
            || projector
                .error
                .as_ref()
                .is_some_and(|e| e.len() > MAX_FIELD_BYTES)
            || (projector.status == "installed"
                && (projector.sha256.as_deref() != Some(&projector.expected_sha256)
                    || projector.bytes != projector.expected_bytes))
        {
            return Err("이미지 인식 모듈 정보를 확인해 주세요.".into());
        }
        let exists: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM ai_models WHERE id=?1)",
                [&projector.model_id],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !exists {
            return Err("이미지 인식 모듈을 연결할 모델을 찾을 수 없습니다.".into());
        }
        self.connection
            .execute("INSERT INTO ai_projectors(model_id,path,sha256,expected_sha256,expected_bytes,bytes,status,downloaded_bytes,resume_etag,error) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT(model_id) DO UPDATE SET path=excluded.path,sha256=excluded.sha256,expected_sha256=excluded.expected_sha256,expected_bytes=excluded.expected_bytes,bytes=excluded.bytes,status=excluded.status,downloaded_bytes=excluded.downloaded_bytes,resume_etag=excluded.resume_etag,error=excluded.error,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')", params![projector.model_id, projector.path, projector.sha256, projector.expected_sha256, projector.expected_bytes as i64, projector.bytes as i64, projector.status, projector.downloaded_bytes as i64, projector.resume_etag, projector.error])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    /// Removes inventory only. The caller deletes verified managed bytes first.
    pub fn ai_remove_projector(&self, model_id: &str) -> Result<(), String> {
        self.connection
            .execute("DELETE FROM ai_projectors WHERE model_id=?1", [model_id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    /// The preferences automatic AI work obeys. With the AI extension off the
    /// stored choices are kept, but no classification or semantic search runs.
    pub fn ai_effective_preferences(&self) -> Result<AiPreferences, String> {
        let mut preferences = self.ai_preferences()?;
        if !self.enabled(crate::extensions::AI)? {
            preferences.classification_enabled = false;
        }
        Ok(preferences)
    }
    pub fn ai_preferences(&self) -> Result<AiPreferences, String> {
        self.connection
            .query_row(
                "SELECT model_directory,embedding_model_id,classification_enabled FROM ai_preferences WHERE id=1",
                [],
                |r| {
                    Ok(AiPreferences {
                        model_directory: r.get(0)?,
                        embedding_model_id: r.get(1)?,
                        classification_enabled: r.get(2)?,
                    })
                },
            )
            .map_err(|e| e.to_string())
    }
    pub fn ai_save_preferences(&self, preferences: &AiPreferences) -> Result<(), String> {
        validate_model_directory(preferences.model_directory.as_deref())?;
        if let Some(id) = &preferences.embedding_model_id {
            if self
                .ai_model(id)?
                .is_none_or(|m| m.status != "installed" || m.kind != "embedding")
            {
                return Err("설치가 완료된 분류 모델을 선택해 주세요.".into());
            }
        }
        self.connection
            .execute(
                "UPDATE ai_preferences SET model_directory=?1,embedding_model_id=?2,classification_enabled=?3 WHERE id=1",
                params![
                    preferences.model_directory,
                    preferences.embedding_model_id,
                    preferences.classification_enabled
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    /// Changes only the destination for future downloads, never model inventory.
    pub fn ai_save_model_directory(&self, directory: Option<&str>) -> Result<(), String> {
        validate_model_directory(directory)?;
        self.connection
            .execute(
                "UPDATE ai_preferences SET model_directory=?1 WHERE id=1",
                [directory],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }
    /// Latest revisions whose current model/config classification is missing,
    /// newest publication first. A stored vector from another config is reused
    /// by the caller, so this query only tracks the classification row. Only
    /// Cybercampus notices are embedded locally: public notices take the feed's
    /// vector and category, and v1 notices the feed never described keep what
    /// was stored before (#178).
    pub fn ai_embedding_candidates(
        &self,
        model_sha256: &str,
        config_hash: &str,
        limit: u32,
    ) -> Result<Vec<(i64, i64)>, String> {
        self.embedding_candidates(Some(model_sha256), config_hash, limit)
    }
    /// A server core's candidates (PHASE8-PLAN §2.7): as
    /// [`Store::ai_embedding_candidates`] for the model the shared embedding
    /// runs, or, while the core has not heard which (`None`), the notices
    /// with no classification under `config_hash` from any model.
    #[cfg(feature = "headless")]
    pub(crate) fn server_classification_candidates(
        &self,
        model_sha256: Option<&str>,
        config_hash: &str,
        limit: u32,
    ) -> Result<Vec<(i64, i64)>, String> {
        self.embedding_candidates(model_sha256, config_hash, limit)
    }
    fn embedding_candidates(
        &self,
        model_sha256: Option<&str>,
        config_hash: &str,
        limit: u32,
    ) -> Result<Vec<(i64, i64)>, String> {
        if !model_sha256.is_none_or(valid_hash) || !valid_hash(config_hash) {
            return Err("분류 모델 정보가 올바르지 않습니다.".into());
        }
        self.connection
            .prepare(&format!(
                "SELECT d.id,r.id FROM documents d
                 JOIN document_revisions r ON r.id=(
                     SELECT MAX(latest.id) FROM document_revisions latest WHERE latest.document_id=d.id
                 )
                 WHERE d.source_id='{}' AND length(trim(r.title))>0
                   AND NOT EXISTS(
                       SELECT 1 FROM notice_classifications c
                       WHERE c.document_id=d.id AND c.revision_id=r.id
                         AND (?1 IS NULL OR c.model_sha256=?1) AND c.config_hash=?2
                   )
                   AND {NOT_TRASHED}
                 ORDER BY r.collected_at DESC,r.id DESC LIMIT ?3",
                crate::archive::catalog::CYBERCAMPUS_SOURCE_ID
            ))
            .map_err(|e| e.to_string())?
            .query_map(
                params![model_sha256, config_hash, limit.min(MAX_LIST_LIMIT)],
                id_pair,
            )
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }
    /// Title and archived body for classification. Reads one revision only and
    /// never fetches the source or opens attachments.
    pub fn classification_text(
        &self,
        document_id: i64,
        revision_id: i64,
    ) -> Result<Option<(String, String)>, String> {
        self.connection
            .query_row(
                "SELECT title,body_text FROM document_revisions WHERE id=?1 AND document_id=?2",
                params![revision_id, document_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())
    }
    pub fn ai_embedding(
        &self,
        document_id: i64,
        revision_id: i64,
        model_sha256: &str,
    ) -> Result<Option<StoredEmbedding>, String> {
        if !valid_hash(model_sha256) {
            return Err("분류 모델 정보가 올바르지 않습니다.".into());
        }
        let row: Option<(i64, Vec<u8>)> = self
            .connection
            .query_row(
                "SELECT dim,vector FROM notice_embeddings WHERE document_id=?1 AND revision_id=?2 AND model_sha256=?3",
                params![document_id, revision_id, model_sha256],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        row.map(|(dim, bytes)| {
            let vector = decode_embedding(dim, &bytes)?;
            Ok(StoredEmbedding {
                dim: vector.len() as u32,
                vector,
            })
        })
        .transpose()
    }
    pub fn ai_save_embedding(
        &self,
        document_id: i64,
        revision_id: i64,
        model_sha256: &str,
        vector: &[f32],
    ) -> Result<(), String> {
        if !valid_hash(model_sha256)
            || vector.is_empty()
            || vector.len() > MAX_EMBEDDING_DIM
            || vector.iter().any(|value| !value.is_finite())
        {
            return Err("임베딩 값을 저장할 수 없습니다.".into());
        }
        let mut bytes = Vec::with_capacity(vector.len() * 4);
        for value in vector {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        self.connection
            .execute(
                "INSERT INTO notice_embeddings(document_id,revision_id,model_sha256,dim,vector)
                 VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(document_id,revision_id,model_sha256) DO UPDATE SET
                   dim=excluded.dim,vector=excluded.vector,created_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')",
                params![document_id, revision_id, model_sha256, vector.len() as i64, bytes],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn ai_save_classification(&self, value: &ClassificationWrite<'_>) -> Result<(), String> {
        if !valid_hash(value.model_sha256)
            || !valid_hash(value.config_hash)
            || value.category.is_empty()
            || value.category.len() > 32
            || !value.score.is_finite()
            || !value.margin.is_finite()
            || !(-1.0..=1.0).contains(&value.score)
            || !(-2.0..=2.0).contains(&value.margin)
        {
            return Err("분류 결과를 저장할 수 없습니다.".into());
        }
        self.connection
            .execute(
                "INSERT INTO notice_classifications(document_id,revision_id,model_sha256,config_hash,category,score,margin,low_confidence)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(document_id,revision_id,model_sha256,config_hash) DO UPDATE SET
                   category=excluded.category,score=excluded.score,margin=excluded.margin,
                   low_confidence=excluded.low_confidence,created_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')",
                params![
                    value.document_id,
                    value.revision_id,
                    value.model_sha256,
                    value.config_hash,
                    value.category,
                    value.score as f64,
                    value.margin as f64,
                    value.low_confidence
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    /// Saves a class the server's shared embedding gave (PHASE8-PLAN §2.7)
    /// as the only one of its revision under its config hash: a server's
    /// core keeps one model's class per notice, the one its `course_notice`
    /// carries. Another model's row there goes (a new pin).
    #[cfg(feature = "headless")]
    pub(crate) fn server_save_classification(
        &self,
        value: &ClassificationWrite<'_>,
    ) -> Result<(), String> {
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "DELETE FROM notice_classifications
                 WHERE document_id=?1 AND revision_id=?2 AND config_hash=?3 AND model_sha256<>?4",
                params![
                    value.document_id,
                    value.revision_id,
                    value.config_hash,
                    value.model_sha256
                ],
            )
            .map_err(|e| e.to_string())?;
        self.ai_save_classification(value)?;
        transaction.commit().map_err(|e| e.to_string())
    }
    /// The values `classification_join` binds for the classes this device
    /// shows ([`Store::ai_classification_model_sha`]).
    pub(super) fn classification_scope(&self) -> Result<Vec<SqlValue>, String> {
        let model = self.ai_classification_model_sha()?;
        Ok(classification_values(
            model.as_deref().map(|model| (model, config_hash())),
        ))
    }
    /// SHA-256 of the model whose classes a notice the feed did not describe
    /// shows: the chosen embedding model while it is installed. A device that
    /// never chose one and holds course notices from its account's server
    /// (`course_notice`, docs/SYNC.md: their classes come under the catalog's
    /// pinned model, the one the server runs) shows those, so a phone without
    /// a local model sees them too. A profile without such a record, with no
    /// server or not logged in, binds none, as before.
    pub fn ai_classification_model_sha(&self) -> Result<Option<String>, String> {
        if self.ai_preferences()?.embedding_model_id.is_some() {
            return self.ai_embedding_model_sha();
        }
        let from_server: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM device_sync_parked WHERE type='course_notice')",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        Ok(from_server.then(pinned_embedding_sha).flatten())
    }
    /// SHA-256 of the selected embedding model while it is installed; stored
    /// vectors and classifications are scoped by it.
    pub fn ai_embedding_model_sha(&self) -> Result<Option<String>, String> {
        let Some(id) = self.ai_preferences()?.embedding_model_id else {
            return Ok(None);
        };
        Ok(self
            .ai_model(&id)?
            .filter(|model| model.kind == "embedding" && model.status == "installed")
            .and_then(|model| model.sha256))
    }
    /// Latest-revision classifications for a visible page: the feed's for a
    /// feed notice, the local model's (in `local`, SHA-256 and config hash) for
    /// any other. Stale rows stay as history.
    pub fn ai_classifications_for_documents(
        &self,
        document_ids: &[i64],
        local: Option<(&str, &str)>,
    ) -> Result<Vec<AiClassification>, String> {
        if document_ids.is_empty() {
            return Ok(Vec::new());
        }
        if document_ids.len() > 200 || !valid_local(local) {
            return Err("분류 조회 범위를 확인해 주세요.".into());
        }
        let placeholders = vec!["?"; document_ids.len()].join(",");
        let sql = format!(
            "SELECT d.id,COALESCE(fc.revision_id,lc.revision_id),COALESCE(fc.category,lc.category),
                    COALESCE(fc.low_confidence,lc.low_confidence)
             FROM documents d {}
             WHERE d.id IN ({placeholders}) AND COALESCE(fc.category,lc.category) IS NOT NULL
             ORDER BY d.id",
            classification_join(LATEST_REVISION)
        );
        let mut values = classification_values(local);
        values.extend(document_ids.iter().map(|id| SqlValue::Integer(*id)));
        self.connection
            .prepare(&sql)
            .map_err(|e| e.to_string())?
            .query_map(params_from_iter(values), classification_row)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }
    pub fn ai_classification(
        &self,
        document_id: i64,
        revision_id: i64,
        local: Option<(&str, &str)>,
    ) -> Result<Option<AiClassification>, String> {
        if !valid_local(local) {
            return Err("분류 모델 정보가 올바르지 않습니다.".into());
        }
        let mut values = classification_values(local);
        values.push(SqlValue::Integer(document_id));
        self.connection
            .query_row(
                &format!(
                    "SELECT d.id,COALESCE(fc.revision_id,lc.revision_id),COALESCE(fc.category,lc.category),
                            COALESCE(fc.low_confidence,lc.low_confidence)
                     FROM documents d {}
                     WHERE d.id=? AND COALESCE(fc.category,lc.category) IS NOT NULL",
                    // An integer cannot inject SQL, and it appears twice.
                    classification_join(&revision_id.to_string())
                ),
                params_from_iter(values),
                classification_row,
            )
            .optional()
            .map_err(|e| e.to_string())
    }
    /// Similar notices for each requested document, compared by the cosine of
    /// latest-revision vectors: the feed's for a feed notice, the local
    /// model's (`local_model`, its SHA-256) for any other. Only the newest
    /// `SIMILARITY_WINDOW` notices with a vector are candidates, and a document
    /// without one gets an empty list. Each list holds every duplicate first,
    /// then up to `limit` matches in total.
    pub fn ai_similar_notices(
        &self,
        document_ids: &[i64],
        local_model: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(i64, Vec<SimilarNotice>)>, String> {
        if document_ids.is_empty() {
            return Ok(Vec::new());
        }
        if document_ids.len() > 200
            || !local_model.is_none_or(valid_hash)
            || limit == 0
            || limit > 50
        {
            return Err("비슷한 공지 조회 범위를 확인해 주세요.".into());
        }
        let window = self
            .connection
            .prepare(&format!(
                "SELECT d.id,{VECTOR_COLUMNS},d.source_id,{},d.title,d.published_at
                 FROM documents d
                 JOIN sources s ON s.id=d.source_id
                 {}
                 WHERE {HAS_VECTOR} AND {NOT_TRASHED}
                 ORDER BY d.published_at DESC,d.id DESC
                 LIMIT ?",
                source_label!(),
                vector_join(LATEST_REVISION)
            ))
            .map_err(|e| e.to_string())?
            .query_map(
                params![FEED_MODEL, local_model, SIMILARITY_WINDOW as i64],
                |row| {
                    Ok((
                        WindowNotice {
                            document_id: row.get(0)?,
                            revision_id: row.get(1)?,
                            source_id: row.get(4)?,
                            source_name: row.get(5)?,
                            title: row.get(6)?,
                            published_at: row.get(7)?,
                            vector: Vec::new(),
                        },
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Vec<u8>>(3)?,
                    ))
                },
            )
            .map_err(|e| e.to_string())?
            .map(|row| {
                let (mut notice, dim, bytes) = row.map_err(|e| e.to_string())?;
                notice.vector = decode_vector(dim, &bytes)?;
                Ok(notice)
            })
            .collect::<Result<Vec<_>, String>>()?;
        // Candidate bodies are reduced to their digit runs once, so a cached
        // entry holds a title and a few short strings instead of a whole body.
        let mut bodies = std::collections::HashMap::<i64, Option<(String, Vec<String>)>>::new();
        let mut results = Vec::with_capacity(document_ids.len());
        for &document_id in document_ids {
            let target = match window.iter().find(|n| n.document_id == document_id) {
                Some(notice) => Some((notice.revision_id, notice.vector.clone())),
                None => self.current_vector(document_id, local_model)?,
            };
            let Some((revision_id, vector)) = target else {
                results.push((document_id, Vec::new()));
                continue;
            };
            let target_text = self
                .classification_text(document_id, revision_id)?
                .map(|(title, body)| (title, digit_runs(&body)));
            let mut scored = Vec::new();
            for (notice, score) in window
                .iter()
                .filter(|n| n.document_id != document_id)
                .filter_map(|n| cosine(&vector, &n.vector).map(|score| (n, score)))
                .filter(|(_, score)| *score >= SIMILAR_MIN_SCORE)
            {
                let duplicate = score >= DUPLICATE_MIN_SCORE && {
                    if let std::collections::hash_map::Entry::Vacant(slot) =
                        bodies.entry(notice.document_id)
                    {
                        slot.insert(
                            self.classification_text(notice.document_id, notice.revision_id)?
                                .map(|(title, body)| (title, digit_runs(&body))),
                        );
                    }
                    match (&target_text, &bodies[&notice.document_id]) {
                        (Some((title, digits)), Some((other_title, other_digits))) => {
                            same_title(title, other_title) && digits == other_digits
                        }
                        _ => false,
                    }
                };
                scored.push((notice, score, duplicate));
            }
            scored.sort_by(|a, b| {
                b.2.cmp(&a.2)
                    .then(b.1.total_cmp(&a.1))
                    .then(b.0.document_id.cmp(&a.0.document_id))
            });
            let duplicates = scored.iter().filter(|(_, _, duplicate)| *duplicate).count();
            let similar = scored
                .into_iter()
                .take(duplicates.max(limit))
                .map(|(notice, _, duplicate)| SimilarNotice {
                    document_id: notice.document_id,
                    source_id: notice.source_id.clone(),
                    source_name: notice.source_name.clone(),
                    title: notice.title.clone(),
                    published_at: notice.published_at.clone(),
                    duplicate,
                })
                .collect();
            results.push((document_id, similar));
        }
        Ok(results)
    }
    /// A document's latest-revision vector, chosen as `ai_similar_notices`
    /// chooses it.
    fn current_vector(
        &self,
        document_id: i64,
        local_model: Option<&str>,
    ) -> Result<Option<(i64, Vec<f32>)>, String> {
        let row: Option<(i64, Option<i64>, Vec<u8>)> = self
            .connection
            .query_row(
                &format!(
                    "SELECT {VECTOR_COLUMNS} FROM documents d {} WHERE d.id=? AND {HAS_VECTOR}",
                    vector_join(LATEST_REVISION)
                ),
                params![FEED_MODEL, local_model, document_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        row.map(|(revision, dim, bytes)| Ok((revision, decode_vector(dim, &bytes)?)))
            .transpose()
    }
}

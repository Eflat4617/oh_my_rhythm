//! A device writes the course notices its account's server fetched into its
//! own archive (PHASE8-PLAN §2.2, B35): the notice a `course_notice` record
//! carries becomes the device's 사이버캠퍼스 notice, as if this device had
//! fetched it, and its files wait to be downloaded from the server when the
//! notice is opened (`GET /v1/files/<sha256>`).
//!
//! Nothing the server sends is trusted as it came: the body goes through this
//! device's own sanitizer again, the notice through the archive's bounds, and
//! a file's hash only names what the device asks for; the bytes it gets are
//! hashed again before they are kept (`archive::cybercampus::server`).
//!
//! The class the server's shared embedding gave the notice (`classification`,
//! K4) becomes the notice's `notice_classifications` row under the server's
//! model and this build's contract, as a local model's would be: a device with
//! that model installed shows it and does not classify the notice again.
//!
//! The record itself stays parked as it came (`super::write`), so device sync
//! reads back exactly what it received (I6) whatever the archive made of it.
//! A record the archive cannot hold (a notice this device deleted for good,
//! a body out of bounds) stays parked only.
use rhythm_device_sync::{Body, RecordKey};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::super::RecordError;
use crate::archive::cybercampus::{canonical_url, parser::ORIGIN, SOURCE_ID};
use crate::archive::model::{ArticleInput, ResourceInput};

/// A file of the notice as the server's core downloaded it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct File {
    pub(crate) url: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) mime: Option<String>,
    pub(crate) bytes: Option<i64>,
    pub(crate) sha256: String,
}

/// Whether `value` is a SHA-256 as the server names files: 64 lowercase hex.
pub(crate) fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The record's notice, or none when a field is missing or of the wrong kind.
struct Notice {
    title: String,
    author: Option<String>,
    category: Option<String>,
    published_at: String,
    body_html: Option<String>,
    body_text: String,
    content_hash: String,
    files: Vec<File>,
    class: Option<Class>,
}

/// The server's class of the notice's current text.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Class {
    model_sha256: String,
    config_hash: String,
    category: String,
    score: f64,
    margin: f64,
    low_confidence: bool,
}

impl Class {
    /// A class this build reads: its contract, a category it knows, a model
    /// named by its SHA-256, scores in their ranges.
    fn read(fields: &Map<String, Value>) -> Option<Self> {
        let class: Self = serde_json::from_str(fields.get("classification")?.as_str()?).ok()?;
        (class.config_hash == crate::intelligence::classification::config_hash()
            && crate::intelligence::classification::CATEGORIES.contains(&class.category.as_str())
            && is_sha256(&class.model_sha256)
            && (-1.0..=1.0).contains(&class.score)
            && (-2.0..=2.0).contains(&class.margin))
        .then_some(class)
    }
}

fn text(fields: &Map<String, Value>, name: &str) -> Option<String> {
    fields.get(name)?.as_str().map(str::to_owned)
}

/// A text field that may be null; `Err` when it is something else.
fn optional(fields: &Map<String, Value>, name: &str) -> Result<Option<String>, ()> {
    match fields.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(()),
    }
}

impl Notice {
    fn read(fields: &Map<String, Value>) -> Option<Self> {
        let files: Vec<File> = serde_json::from_str(&text(fields, "files")?).ok()?;
        let files = files
            .into_iter()
            .filter(|file| {
                is_sha256(&file.sha256)
                    && file.bytes.is_none_or(|bytes| bytes >= 0)
                    && file
                        .mime
                        .as_ref()
                        .is_none_or(|mime| mime.len() <= 255 && !mime.chars().any(char::is_control))
            })
            .collect();
        Some(Self {
            title: text(fields, "title")?,
            author: optional(fields, "author").ok()?,
            category: optional(fields, "category").ok()?,
            published_at: text(fields, "published_at")?,
            body_html: optional(fields, "body_html").ok()?,
            body_text: text(fields, "body_text")?,
            content_hash: text(fields, "content_hash")?,
            files,
            class: Class::read(fields),
        })
    }

    /// The notice as this device archives it: the body sanitized here
    /// again, its images found here, the server's files beside them.
    fn article(&self, external: &str) -> Option<ArticleInput> {
        let (body_html, body_text, inline) = match &self.body_html {
            Some(html) => {
                // The sanitizer keeps an image as a placeholder without its
                // `src`; give it back so the image survives a second pass.
                let html = html.replace("<img data-resource-url=\"", "<img src=\"");
                crate::archive::parser::sanitize(&html, &format!("{ORIGIN}/ilos/")).ok()?
            }
            // Too long to carry: the text alone, which is never rendered.
            None => (String::new(), self.body_text.clone(), Vec::new()),
        };
        let mut resources: Vec<ResourceInput> = Vec::new();
        for file in &self.files {
            if !resources
                .iter()
                .any(|resource| resource.url == file.url && resource.kind == file.kind)
            {
                resources.push(ResourceInput {
                    url: file.url.clone(),
                    filename: file.name.clone(),
                    kind: file.kind.clone(),
                });
            }
        }
        for image in inline {
            if !resources.iter().any(|resource| resource.url == image.url) {
                resources.push(image);
            }
        }
        Some(ArticleInput {
            external_id: external.to_owned(),
            canonical_url: canonical_url(),
            title: self.title.clone(),
            author: self.author.clone(),
            category: self.category.clone(),
            published_at: self.published_at.clone(),
            modified_at: None,
            original: String::new(),
            unsupported_body: false,
            body_html,
            body_text,
            resources,
            etag: None,
            last_modified: None,
        })
    }
}

/// Writes the notice of a live `course_notice` record into this device's
/// archive, in the round's transaction. A notice already here with the
/// server's content (this device fetched it itself before the login moved)
/// stays as it is; another becomes a revision, as a fetch would make it.
pub(super) fn arrive(
    connection: &Connection,
    key: &RecordKey,
    body: &Body,
) -> Result<(), RecordError> {
    let parts = key.parts();
    let [source, external] = parts.as_slice() else {
        return Ok(());
    };
    if source != SOURCE_ID {
        return Ok(());
    }
    let Some(notice) = Notice::read(&body.fields()) else {
        return Ok(());
    };
    let present: Option<(i64, String)> = connection
        .query_row(
            "SELECT id,content_hash FROM documents WHERE source_id=?1 AND external_id=?2",
            params![SOURCE_ID, external],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let document = match present {
        Some((id, hash)) if hash == notice.content_hash => id,
        _ => {
            let Some(article) = notice.article(external) else {
                return Ok(());
            };
            let (known, seeded, deleted): (bool, bool, bool) = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM sources WHERE id=?1 AND supported=1),
                        COALESCE((SELECT seed_complete FROM sources WHERE id=?1),0),
                        EXISTS(SELECT 1 FROM deleted_notices WHERE source_id=?1 AND external_id=?2)",
                params![SOURCE_ID, external],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            if !known || deleted || crate::storage::check_article(SOURCE_ID, &article).is_err() {
                return Ok(());
            }
            // As this device's own fetch counts it: nothing is new before the
            // source's first complete fetch here.
            crate::storage::store_article(connection, SOURCE_ID, &article, !seeded)
                .map_err(RecordError::Storage)?
                .0
        }
    };
    hint(connection, document, &notice.files)?;
    match &notice.class {
        Some(class) => keep_class(connection, document, class),
        None => Ok(()),
    }
}

/// The server's class as the notice's current revision's row.
fn keep_class(connection: &Connection, document: i64, class: &Class) -> Result<(), RecordError> {
    connection.execute(
        "INSERT INTO notice_classifications(document_id,revision_id,model_sha256,config_hash,category,score,margin,low_confidence)
         VALUES(?1,(SELECT MAX(id) FROM document_revisions WHERE document_id=?1),?2,?3,?4,?5,?6,?7)
         ON CONFLICT(document_id,revision_id,model_sha256,config_hash) DO UPDATE SET
           category=excluded.category,score=excluded.score,margin=excluded.margin,
           low_confidence=excluded.low_confidence",
        params![
            document,
            class.model_sha256,
            class.config_hash,
            class.category,
            class.score,
            class.margin,
            class.low_confidence
        ],
    )?;
    Ok(())
}

/// Names the server's hash on the files of the notice's current revision
/// this device has not downloaded: they come from the server when the
/// notice is opened. A downloaded file keeps its own.
fn hint(connection: &Connection, document: i64, files: &[File]) -> Result<(), RecordError> {
    let mut statement = connection.prepare_cached(
        "UPDATE resources SET sha256=?3,mime=COALESCE(mime,?4),bytes=COALESCE(bytes,?5)
         WHERE document_id=?1
           AND revision_id=(SELECT MAX(id) FROM document_revisions WHERE document_id=?1)
           AND url=?2 AND kind=?6 AND status IN ('pending','failed')",
    )?;
    for file in files {
        statement.execute(params![
            document,
            file.url,
            file.sha256,
            file.mime,
            file.bytes,
            file.kind
        ])?;
    }
    Ok(())
}

//! A notice as 공지 요건 읽기 sends it (PHASE4-PLAN §2.6 and B18; DECISIONS
//! D9, D44): its current title and text, and the dates Rhythm found in it,
//! which the AI 도우미 chooses the deadline from. Only a public notice outside
//! 휴지통 is offered; a Cybercampus course notice is personal (`archive.md`)
//! and stays on the deterministic prefill. Reading writes nothing.
use rusqlite::{params, OptionalExtension};

use super::notice_dates::{kind_name, NoticeDate};
use super::{trash::NOT_TRASHED, Store};
use crate::archive::catalog::{CYBERCAMPUS_FAMILY, CYBERCAMPUS_SOURCE_ID};
use crate::archive::dates::{self, EXTRACTOR_VERSION};

/// A public notice to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoticeText {
    pub source_id: String,
    pub external_id: String,
    pub title: String,
    /// The current text: the opened page's, or the feed's excerpt.
    pub body: String,
    /// The notice was not opened since the feed described its current
    /// revision, so `body` is only the feed's excerpt.
    pub excerpt_only: bool,
    /// The dates found in it, in the notice's order: the stored ones while
    /// they are current (a feed notice's come from its whole body), else
    /// found again in `title` and `body` here.
    pub dates: Vec<NoticeDate>,
}

/// What `Store::notice_for_reading` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoticeLookup {
    Found(NoticeText),
    /// No notice has the id (or it was deleted permanently).
    Missing,
    /// The notice is in 휴지통.
    Trashed,
    /// A Cybercampus course notice: never sent to the AI 도우미 (D44).
    Private,
}

impl Store {
    /// The notice `document_id` as 공지 요건 읽기 sends it.
    pub(crate) fn notice_for_reading(&self, document_id: i64) -> Result<NoticeLookup, String> {
        #[allow(clippy::type_complexity)]
        let row: Option<(String, String, String, String, String, bool, String, String)> = self
            .connection
            .query_row(
                &format!(
                    "SELECT d.source_id,s.family,d.external_id,d.title,d.body_text,d.body_pending,
                            d.published_at,d.content_hash
                     FROM documents d JOIN sources s ON s.id=d.source_id
                     WHERE d.id=?1 AND {NOT_TRASHED}"
                ),
                [document_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((source_id, family, external_id, title, body, excerpt_only, published, hash)) =
            row
        else {
            let trashed: bool = self
                .connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM trashed_documents WHERE document_id=?1)",
                    [document_id],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            return Ok(if trashed {
                NoticeLookup::Trashed
            } else {
                NoticeLookup::Missing
            });
        };
        if family == CYBERCAMPUS_FAMILY || source_id == CYBERCAMPUS_SOURCE_ID {
            return Ok(NoticeLookup::Private);
        }
        // A feed notice not yet opened keeps the feed's dates, found in its
        // whole body; any other notice's stored dates are current when they
        // were found in its present text by this extractor.
        let current: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM notice_date_extractions
                   WHERE document_id=?1 AND (?2 OR (content_hash=?3 AND version=?4)))",
                params![document_id, excerpt_only, hash, EXTRACTOR_VERSION],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let dates = if current {
            self.notice_dates(document_id)?
        } else {
            dates::extract_notice(&title, &body, &published)
                .into_iter()
                .enumerate()
                .map(|(ordinal, found)| NoticeDate {
                    document_id,
                    ordinal: ordinal as i64,
                    title: title.clone(),
                    day: found.day,
                    time: found.time,
                    end_day: found.end_day,
                    end_time: found.end_time,
                    label: found.label,
                    kind: kind_name(found.kind).to_owned(),
                })
                .collect()
        };
        Ok(NoticeLookup::Found(NoticeText {
            source_id,
            external_id,
            title,
            body,
            excerpt_only,
            dates,
        }))
    }
}

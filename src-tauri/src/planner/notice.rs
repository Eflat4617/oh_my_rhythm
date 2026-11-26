//! 공지 요건 읽기 (PHASE4-PLAN §2.6 and B18; DECISIONS D9, D44): the
//! command's side of `ohmydate_app::notice_intake`. When the person presses
//! 계획 세우기 on a public notice and the AI 도우미 is ready with
//! "공지에서 요건 읽기" on, the notice's current title and text and the dates
//! Rhythm found in it are read into a prefilled 계획 세우기 (`intake`) and
//! the requirements, deliverables and notes for the screen.
//!
//! A read is registered with the AI 도우미's runs under the screen's request
//! id (`notice:<id>`, which `planner_cancel_parse` stops as it stops a note's
//! read), is prepared in one write transaction, sent outside the store lock
//! through the gated provider, and finished in a second write transaction
//! that always commits how the run ended. Nothing but the `agent_run` row
//! and the spend ledger's rows is written.
//!
//! Before anything is sent the notice is checked: it must exist (404),
//! be outside 휴지통 (409), be public (a Cybercampus course notice is 403,
//! D44) and hold text (422 at `document_id` for a notice of images or files
//! only). Then, without the AI 도우미 or with the switch off, the read sends
//! nothing, starts no run and is 503 `llm_unavailable` saying why; the
//! screen keeps Rhythm's deterministic prefill.
//!
//! On a device logged in to a Rhythm 계정 the command's read
//! ([`read_routed`]) goes to the account's server instead (PHASE8-PLAN §2.5,
//! B36): after the same checks, the notice's title, text (at most
//! [`MAX_JOB_BODY_CHARS`]; the server keeps no feed) and dates are handed
//! over as an AI job, the server's core reads them with the operator's key
//! ([`run_job`]), and this device completes the reading with its notice.
use ohmydate_app::capture::CaptureFailure;
use ohmydate_app::notice_intake::NoticeRequirements;
use ohmydate_app::notice_intake::{self, NoticeDate, NoticeError, NoticeRequest};
use ohmydate_domain::is_blank_js;
use ohmydate_llm::run_structured;
use serde_json::{json, Value};

use super::capture::{locked, writable, Shared};
use super::error::{PlannerError, NOTICE_BY_HAND};
use super::model::ServerReading;
use super::model::{capture_request_id, PlannerNoticeReading};
use crate::assistant::jobs::{self, Waited};
use crate::assistant::runs::{RunOutcome, RunTicket, NOTICE_READ_PREFIX};
use crate::assistant::{Assistant, Connected, Manual, Route};
use crate::storage::ai_jobs::JobKind;
use crate::storage::notice_dates::NoticeDate as FoundDate;
use crate::storage::notice_reading::{NoticeLookup, NoticeText};

/// The most of a notice's text a read handed to the server carries: more
/// than the 16 KiB the read sends once masked.
pub(crate) const MAX_JOB_BODY_CHARS: usize = 24_000;

/// The registry key of a notice read.
pub(crate) fn run_key(request_id: &str) -> Result<String, PlannerError> {
    Ok(format!(
        "{NOTICE_READ_PREFIX}{}",
        capture_request_id(request_id)?
    ))
}

/// A stored date as the core reads it.
fn request_date(found: &FoundDate) -> NoticeDate {
    NoticeDate {
        date: found.day.clone(),
        time: found.time.clone(),
        end_date: found.end_day.clone(),
        end_time: found.end_time.clone(),
        kind: found.kind.clone(),
        label: found.label.clone(),
    }
}

/// Reads the notice `document_id` with this device's own AI 도우미 (the
/// tests' path; the command's is routed).
#[cfg(test)]
pub(crate) async fn read(
    assistant: &Assistant,
    store: &Shared,
    document_id: i64,
    request_id: &str,
) -> Result<PlannerNoticeReading, PlannerError> {
    let key = run_key(request_id)?;
    let ticket = assistant.runs().register(&key);
    let connected = assistant.connect(store);
    read_with(assistant, store, document_id, ticket, connected).await
}

/// Reads the notice `document_id` where its AI is: this device's own AI
/// 도우미 outside a Rhythm 계정, the account's server inside one.
pub(crate) async fn read_routed(
    assistant: &Assistant,
    store: &Shared,
    document_id: i64,
    request_id: &str,
) -> Result<PlannerNoticeReading, PlannerError> {
    let key = run_key(request_id)?;
    let ticket = assistant.runs().register(&key);
    match assistant.route(store).await {
        Route::Job(away) => {
            let notice = checked(store, document_id)?;
            let cut = notice.body.chars().count() > MAX_JOB_BODY_CHARS;
            let body: String = notice.body.chars().take(MAX_JOB_BODY_CHARS).collect();
            let dates: Vec<Value> = notice
                .dates
                .iter()
                .map(|found| {
                    let date = request_date(found);
                    json!({
                        "date": date.date,
                        "time": date.time,
                        "end_date": date.end_date,
                        "end_time": date.end_time,
                        "kind": date.kind,
                        "label": date.label,
                    })
                })
                .collect();
            let request =
                json!({ "title": notice.title, "body": body, "cut": cut, "dates": dates });
            let waited = jobs::ask(
                assistant,
                store,
                JobKind::NoticeRead,
                away.executor,
                &request,
                &ticket,
            )
            .await;
            ticket.finish(match &waited {
                Ok(Waited::Stopped(_) | Waited::TimedOut) => RunOutcome::Cancelled,
                _ => RunOutcome::Completed,
            });
            let waited =
                waited.map_err(|_| PlannerError::internal("로컬 저장소에 접근할 수 없습니다."))?;
            let value = PlannerError::server_read(NOTICE_BY_HAND, away.executor, waited)?;
            let read: ServerReading = serde_json::from_value(value).map_err(|_| {
                PlannerError::internal("서버가 보낸 공지 읽기 결과를 읽지 못했습니다.")
            })?;
            Ok(PlannerNoticeReading::from_server(&notice, &read))
        }
        route => read_with(assistant, store, document_id, ticket, route.here()).await,
    }
}

/// The notice `document_id`, checked as a read made here checks it before
/// anything is sent (and with 공지에서 요건 읽기 on), writing nothing.
fn checked(store: &Shared, document_id: i64) -> Result<NoticeText, PlannerError> {
    let store = locked(store)?;
    writable(&store)?;
    let notice = match store
        .notice_for_reading(document_id)
        .map_err(PlannerError::storage)?
    {
        NoticeLookup::Found(notice) => notice,
        NoticeLookup::Missing => return Err(PlannerError::notice_missing()),
        NoticeLookup::Trashed => return Err(PlannerError::notice_trashed()),
        NoticeLookup::Private => return Err(PlannerError::notice_private()),
    };
    if is_blank_js(&notice.body) {
        return Err(PlannerError::notice_empty());
    }
    if !store
        .assistant_notice_requirements()
        .map_err(PlannerError::storage)?
    {
        return Err(PlannerError::notice_switched_off());
    }
    let dates: Vec<NoticeDate> = notice.dates.iter().map(request_date).collect();
    let request = NoticeRequest {
        title: &notice.title,
        body: &notice.body,
        dates: &dates,
    };
    let prepared = store.planner_write(|unit| {
        let device = super::commands::this_device(unit)?;
        Ok(notice_intake::prepare(
            unit,
            &request,
            super::commands::caller(None, &device),
        ))
    })?;
    match prepared {
        Err(NoticeError::Unavailable {
            failure: CaptureFailure::NoProvider,
        }) => Ok(notice),
        Err(error) => Err(PlannerError::notice(error, None)),
        // `prepare` never starts a run without a provider.
        Ok(_) => Err(PlannerError::internal("읽기를 시작하지 못했습니다.")),
    }
}

/// A server's core reads a notice a device handed over (B36): `request` is
/// what [`read_routed`] sent, `connected` the operator's AI. Its answer is
/// a [`ServerReading`].
pub(crate) async fn run_job(
    assistant: &Assistant,
    store: &Shared,
    ticket: RunTicket,
    connected: Result<Connected, Manual>,
    request: &Value,
) -> Result<ServerReading, PlannerError> {
    let unreadable = || PlannerError::internal("기기가 보낸 공지를 읽지 못했습니다.");
    let text = |name: &str| request.get(name).and_then(Value::as_str).map(str::to_owned);
    let title = text("title").ok_or_else(unreadable)?;
    let body = text("body").ok_or_else(unreadable)?;
    let cut = request.get("cut").and_then(Value::as_bool).unwrap_or(false);
    let dates = request
        .get("dates")
        .and_then(Value::as_array)
        .ok_or_else(unreadable)?
        .iter()
        .map(|date| {
            let field = |name: &str| date.get(name).and_then(Value::as_str).map(str::to_owned);
            Some(NoticeDate {
                date: field("date")?,
                time: field("time"),
                end_date: field("end_date"),
                end_time: field("end_time"),
                kind: field("kind")?,
                label: field("label")?,
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(unreadable)?;
    let request = NoticeRequest {
        title: &title,
        body: &body,
        dates: &dates,
    };
    let provider = connected
        .as_ref()
        .ok()
        .map(|connected| connected.provider.clone());
    let prepared = {
        let store = locked(store)?;
        writable(&store)?;
        store.planner_write(|unit| {
            let device = super::commands::this_device(unit)?;
            Ok(notice_intake::prepare(
                unit,
                &request,
                super::commands::caller(provider.as_deref(), &device),
            ))
        })?
    };
    let (connected, prepared) = match (connected, prepared) {
        (Ok(connected), Ok(prepared)) => (connected, prepared),
        (
            Err(manual),
            Err(NoticeError::Unavailable {
                failure: CaptureFailure::NoProvider,
            }),
        ) => return Err(PlannerError::notice_manual(manual)),
        (_, Err(error)) => return Err(PlannerError::notice(error, None)),
        (Err(manual), Ok(_)) => return Err(PlannerError::notice_manual(manual)),
    };
    let read = call(assistant, store, &ticket, &connected, &prepared).await?;
    Ok(ServerReading::of(&read, cut))
}

/// Sends a prepared read and finishes it: the run's outcome is committed
/// whatever happens.
async fn call(
    assistant: &Assistant,
    store: &Shared,
    ticket: &RunTicket,
    connected: &Connected,
    prepared: &notice_intake::PreparedNotice,
) -> Result<NoticeRequirements, PlannerError> {
    let outcome = run_structured(
        &connected.port,
        prepared.request(),
        assistant.run_options(ticket, prepared.total_timeout_ms(None)),
    )
    .await;
    let aborted = ticket.signal().is_aborted();
    let cause = ticket.abort_cause();
    // A storage failure here leaves the run pending; the next start's sweep
    // cancels it.
    let finished = locked(store).and_then(|store| {
        store
            .planner_write(|unit| notice_intake::finish(unit, prepared, outcome, aborted))
            .map_err(PlannerError::from)
    });
    match finished {
        Ok(Ok(read)) => Ok(read),
        Ok(Err(error)) => Err(PlannerError::notice(error, cause)),
        Err(error) => Err(error),
    }
}

/// Reads the notice `document_id` with `connected` (or, without it, checks
/// the notice and refuses why), the run registered as `ticket`.
async fn read_with(
    assistant: &Assistant,
    store: &Shared,
    document_id: i64,
    ticket: RunTicket,
    connected: Result<Connected, Manual>,
) -> Result<PlannerNoticeReading, PlannerError> {
    let (notice, prepared) = {
        let store = locked(store)?;
        writable(&store)?;
        let notice = match store
            .notice_for_reading(document_id)
            .map_err(PlannerError::storage)?
        {
            NoticeLookup::Found(notice) => notice,
            NoticeLookup::Missing => return Err(PlannerError::notice_missing()),
            NoticeLookup::Trashed => return Err(PlannerError::notice_trashed()),
            NoticeLookup::Private => return Err(PlannerError::notice_private()),
        };
        if is_blank_js(&notice.body) {
            return Err(PlannerError::notice_empty());
        }
        let switched_on = store
            .assistant_notice_requirements()
            .map_err(PlannerError::storage)?;
        // No provider (the AI 도우미 cannot be used, or the switch is off):
        // the core checks the notice, then refuses without a run.
        let provider = connected
            .as_ref()
            .ok()
            .filter(|_| switched_on)
            .map(|connected| connected.provider.as_str());
        let dates: Vec<NoticeDate> = notice.dates.iter().map(request_date).collect();
        let request = NoticeRequest {
            title: &notice.title,
            body: &notice.body,
            dates: &dates,
        };
        // A refused read wrote nothing, so committing it is harmless.
        let prepared = store.planner_write(|unit| {
            let device = super::commands::this_device(unit)?;
            Ok(notice_intake::prepare(
                unit,
                &request,
                super::commands::caller(provider, &device),
            ))
        })?;
        (notice, prepared)
    };
    let (connected, prepared) = match (connected, prepared) {
        (Ok(connected), Ok(prepared)) => (connected, prepared),
        (
            Err(manual),
            Err(NoticeError::Unavailable {
                failure: CaptureFailure::NoProvider,
            }),
        ) => return Err(PlannerError::notice_manual(manual)),
        (
            Ok(_),
            Err(NoticeError::Unavailable {
                failure: CaptureFailure::NoProvider,
            }),
        ) => return Err(PlannerError::notice_switched_off()),
        (_, Err(error)) => return Err(PlannerError::notice(error, None)),
        // `prepare` never starts a run without a provider.
        (Err(manual), Ok(_)) => return Err(PlannerError::notice_manual(manual)),
    };
    let outcome = run_structured(
        &connected.port,
        prepared.request(),
        assistant.run_options(&ticket, prepared.total_timeout_ms(None)),
    )
    .await;
    let aborted = ticket.signal().is_aborted();
    let cause = ticket.abort_cause();
    // A storage failure here leaves the run pending; the next start's sweep
    // cancels it.
    let finished = locked(store).and_then(|store| {
        store
            .planner_write(|unit| notice_intake::finish(unit, &prepared, outcome, aborted))
            .map_err(PlannerError::from)
    });
    match finished {
        Ok(Ok(read)) => {
            ticket.finish(RunOutcome::Completed);
            Ok(PlannerNoticeReading::new(&notice, &read))
        }
        Ok(Err(error)) => {
            let cancelled = matches!(
                error,
                NoticeError::Unavailable {
                    failure: CaptureFailure::Cancelled,
                }
            );
            ticket.finish(if cancelled {
                RunOutcome::Cancelled
            } else {
                RunOutcome::Completed
            });
            Err(PlannerError::notice(error, cause))
        }
        Err(error) => {
            ticket.finish(if aborted {
                RunOutcome::Cancelled
            } else {
                RunOutcome::Completed
            });
            Err(error)
        }
    }
}

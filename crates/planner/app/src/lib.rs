//! Use-cases of the OhMyDate core.
//!
//! The HTTP layer calls this crate; this crate calls the domain (rules) and
//! the store (SQL). It owns transactions: every use-case runs inside one
//! SQLite transaction handed out by [`App::read`] or
//! [`App::mutate_idempotent`], so a rule check and the write it guards cannot
//! be separated.
//!
//! Functions here are synchronous. The server runs them on the blocking
//! thread pool.

pub mod ai_runs;
mod app;
pub mod approvals;
pub mod availability;
pub mod blocks;
pub mod calendar;
pub mod capture;
pub mod commitments;
pub mod conflicts;
mod cursor;
pub mod decomposition;
pub mod detection;
mod error;
pub mod estimation;
pub mod exams;
pub mod goals;
pub mod intake;
pub mod local;
pub mod notes;
pub mod notice_intake;
pub mod overview;
pub mod own;
pub mod planning;
pub mod plans;
pub mod projects;
pub mod replan;
pub mod semester;
pub mod sessions;
pub mod settings;
pub mod spend;
pub mod sync_repair;
pub mod tasks;
pub mod templates;
#[cfg(test)]
mod testing;
pub mod today;
pub mod today_proposals;

pub use app::{
    App, IDEMPOTENCY_TTL_MS, Idempotent, IdempotentRequest, OwnerDefaults, Unit, ensure_owner,
};
pub use cursor::{DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT, Page, PageQuery};
pub use error::AppError;
/// One occurrence of an appointment, as the expansion returns it.
pub use ohmydate_recurrence::Occurrence;
pub use ohmydate_store::idempotency::StoredResponse;

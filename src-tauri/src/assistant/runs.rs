//! The AI runs in flight in this process (SERVER-SPEC §7.11, the reference's
//! `IntakeAiRunRegistry`). One process owns the data file, so this registry
//! is the authority on whether a session's run is alive; across a restart
//! the startup sweep takes over (`Store::open`).
//!
//! A use-case registers its run under a key (an intake session id, or the
//! run's own id) **before** its preparing transaction commits, passes the
//! ticket's signal to `run_structured` and finishes the ticket when its
//! finishing transaction is done. A run stops when the user cancels it
//! (`Runs::cancel`, which waits up to five seconds for the run to record
//! how it ended), when the `assistant` or `planner` extension goes off,
//! when the address or the consent changes, and at exit or maintenance
//! (`Runs::cancel_all`). A client that stops waiting does not stop it.
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ohmydate_llm::AbortSignal;
use tokio::sync::{watch, Notify};

/// How long `Runs::cancel` waits for an aborted run to record its outcome
/// (the reference's `AI_CANCEL_SETTLE_WAIT_MS`).
pub(crate) const CANCEL_SETTLE_WAIT: Duration = Duration::from_secs(5);

/// The key prefix of a 공지 요건 읽기 run (`notice:<request id>`): turning
/// its switch off stops them all (`Runs::cancel_prefixed`).
pub(crate) const NOTICE_READ_PREFIX: &str = "notice:";

/// Why a run was aborted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AbortCause {
    /// The user cancelled it (`:manual`, `:cancel`, a draft's 취소).
    UserCancelled,
    /// The `assistant` or `planner` extension went off.
    ExtensionOff,
    /// The address or the consent changed.
    SettingsChanged,
    /// The app is quitting, or backup, restore or an update needs the data.
    Shutdown,
}

/// How a run ended, as its use-case recorded it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunOutcome {
    Completed,
    Cancelled,
}

/// What `Runs::cancel` found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CancelOutcome {
    /// No run of the key was in flight.
    None,
    /// Every run recorded its result before the abort reached it.
    Completed,
    /// At least one run ended because of the abort.
    Cancelled,
    /// A run did not finish in time; it still stops at its next step.
    Timeout,
}

struct Entry {
    id: u64,
    key: String,
    signal: AbortSignal,
    cause: Option<AbortCause>,
    done: watch::Receiver<Option<RunOutcome>>,
}

#[derive(Default)]
struct State {
    next_id: u64,
    entries: Vec<Entry>,
    /// Set while backup, restore, an update or exit needs every run stopped:
    /// a run registered meanwhile starts aborted.
    closed: Option<AbortCause>,
}

/// The registry. Methods never hold its lock across an await.
#[derive(Default)]
pub(crate) struct Runs {
    state: Mutex<State>,
    /// Woken whenever a run leaves the registry.
    left: Notify,
}

impl Runs {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Every change is a whole push or removal: a poisoned lock holds a
        // consistent list.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers a run under `key`. Register before the preparing
    /// transaction commits, or a concurrent read of the session would find
    /// it orphaned (`ai_runs::interrupt_orphaned`).
    pub(crate) fn register(self: &Arc<Self>, key: &str) -> RunTicket {
        let signal = AbortSignal::new();
        let (sender, receiver) = watch::channel(None);
        let mut state = self.state();
        let id = state.next_id;
        state.next_id += 1;
        let cause = state.closed;
        if cause.is_some() {
            signal.abort();
        }
        state.entries.push(Entry {
            id,
            key: key.to_owned(),
            signal: signal.clone(),
            cause,
            done: receiver,
        });
        RunTicket {
            runs: Arc::clone(self),
            id,
            signal,
            done: Some(sender),
        }
    }

    /// Whether a run of `key` is in flight in this process.
    pub(crate) fn in_flight(&self, key: &str) -> bool {
        self.state().entries.iter().any(|entry| entry.key == key)
    }

    /// How many runs are in flight.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.state().entries.len()
    }

    fn abort(entry: &mut Entry, cause: AbortCause) {
        if entry.cause.is_none() {
            entry.cause = Some(cause);
        }
        entry.signal.abort();
    }

    /// Aborts every run of `key` and waits up to `wait` for each to record
    /// how it ended.
    pub(crate) async fn cancel(&self, key: &str, wait: Duration) -> CancelOutcome {
        let receivers: Vec<_> = {
            let mut state = self.state();
            state
                .entries
                .iter_mut()
                .filter(|entry| entry.key == key)
                .map(|entry| {
                    Self::abort(entry, AbortCause::UserCancelled);
                    entry.done.clone()
                })
                .collect()
        };
        if receivers.is_empty() {
            return CancelOutcome::None;
        }
        let settled = async {
            let mut cancelled = false;
            for mut receiver in receivers {
                let outcome = match receiver.wait_for(Option::is_some).await {
                    Ok(outcome) => *outcome,
                    // A dropped ticket always sends first; treat a lost one
                    // as cancelled.
                    Err(_) => Some(RunOutcome::Cancelled),
                };
                cancelled |= outcome == Some(RunOutcome::Cancelled);
            }
            if cancelled {
                CancelOutcome::Cancelled
            } else {
                CancelOutcome::Completed
            }
        };
        tokio::time::timeout(wait, settled)
            .await
            .unwrap_or(CancelOutcome::Timeout)
    }

    /// Aborts every run at once (extension off, settings changed, exit,
    /// maintenance). Synchronous, so it can run under the store lock.
    pub(crate) fn cancel_all(&self, cause: AbortCause) {
        for entry in self.state().entries.iter_mut() {
            Self::abort(entry, cause);
        }
    }

    /// Aborts every run whose key starts with `prefix` (one kind of read
    /// was switched off) without waiting for them.
    pub(crate) fn cancel_prefixed(&self, prefix: &str, cause: AbortCause) {
        for entry in self
            .state()
            .entries
            .iter_mut()
            .filter(|entry| entry.key.starts_with(prefix))
        {
            Self::abort(entry, cause);
        }
    }

    /// Aborts every run and every run registered until [`Runs::reopen`]
    /// (exclusive maintenance, exit): a command admitted just before the gate
    /// closed cannot start a call that would hold maintenance up.
    pub(crate) fn close(&self, cause: AbortCause) {
        let mut state = self.state();
        state.closed = Some(cause);
        for entry in state.entries.iter_mut() {
            Self::abort(entry, cause);
        }
    }

    /// Lets new runs go on again after maintenance.
    pub(crate) fn reopen(&self) {
        self.state().closed = None;
    }

    /// Waits up to `wait` until no run is in flight; `true` once none is.
    pub(crate) async fn wait_idle(&self, wait: Duration) -> bool {
        let idle = async {
            loop {
                let left = self.left.notified();
                tokio::pin!(left);
                left.as_mut().enable();
                if self.state().entries.is_empty() {
                    return;
                }
                left.await;
            }
        };
        tokio::time::timeout(wait, idle).await.is_ok()
    }

    fn cause_of(&self, id: u64) -> Option<AbortCause> {
        self.state()
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .and_then(|entry| entry.cause)
    }

    fn remove(&self, id: u64) {
        self.state().entries.retain(|entry| entry.id != id);
        self.left.notify_waiters();
    }
}

/// A registered run. Dropping it unregisters the run; one never finished
/// counts as cancelled when it was aborted, else as completed.
pub(crate) struct RunTicket {
    runs: Arc<Runs>,
    id: u64,
    signal: AbortSignal,
    done: Option<watch::Sender<Option<RunOutcome>>>,
}

impl RunTicket {
    /// Fires on any abort; give it to `run_structured` (`RunOptions::signal`).
    pub(crate) fn signal(&self) -> &AbortSignal {
        &self.signal
    }

    /// Why the run was aborted, if it was.
    pub(crate) fn abort_cause(&self) -> Option<AbortCause> {
        self.runs.cause_of(self.id)
    }

    /// Records how the run ended and unregisters it.
    pub(crate) fn finish(mut self, outcome: RunOutcome) {
        self.settle(outcome);
    }

    fn settle(&mut self, outcome: RunOutcome) {
        if let Some(done) = self.done.take() {
            self.runs.remove(self.id);
            let _ = done.send(Some(outcome));
        }
    }
}

impl Drop for RunTicket {
    fn drop(&mut self) {
        let outcome = if self.signal.is_aborted() {
            RunOutcome::Cancelled
        } else {
            RunOutcome::Completed
        };
        self.settle(outcome);
    }
}

impl std::fmt::Debug for RunTicket {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RunTicket")
            .field("id", &self.id)
            .field("aborted", &self.signal.is_aborted())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancel_aborts_the_keys_runs_and_waits_for_their_outcome() {
        let runs = Runs::new();
        assert_eq!(
            runs.cancel("session-a", CANCEL_SETTLE_WAIT).await,
            CancelOutcome::None
        );
        let first = runs.register("session-a");
        let other = runs.register("session-b");
        assert!(runs.in_flight("session-a") && runs.in_flight("session-b"));
        assert_eq!(runs.len(), 2);

        let signal = first.signal().clone();
        let worker = tokio::spawn(async move {
            signal.aborted().await;
            assert_eq!(first.abort_cause(), Some(AbortCause::UserCancelled));
            first.finish(RunOutcome::Cancelled);
        });
        assert_eq!(
            runs.cancel("session-a", CANCEL_SETTLE_WAIT).await,
            CancelOutcome::Cancelled
        );
        worker.await.unwrap();
        assert!(!runs.in_flight("session-a"));
        assert!(
            !other.signal().is_aborted(),
            "another session's run goes on"
        );
        assert_eq!(other.abort_cause(), None);
        other.finish(RunOutcome::Completed);
        assert_eq!(runs.len(), 0);
    }

    #[tokio::test]
    async fn a_run_that_already_recorded_its_result_counts_as_completed() {
        let runs = Runs::new();
        let ticket = runs.register("session");
        let signal = ticket.signal().clone();
        let worker = tokio::spawn(async move {
            signal.aborted().await;
            // The finishing transaction had committed before the abort.
            ticket.finish(RunOutcome::Completed);
        });
        assert_eq!(
            runs.cancel("session", CANCEL_SETTLE_WAIT).await,
            CancelOutcome::Completed
        );
        worker.await.unwrap();
    }

    #[tokio::test]
    async fn a_run_that_does_not_settle_in_time_times_out() {
        let runs = Runs::new();
        let ticket = runs.register("session");
        assert_eq!(
            runs.cancel("session", Duration::from_millis(20)).await,
            CancelOutcome::Timeout
        );
        assert!(ticket.signal().is_aborted());
        assert!(runs.in_flight("session"), "it stops at its next step");
        drop(ticket);
        assert!(!runs.in_flight("session"));
    }

    #[tokio::test]
    async fn a_dropped_ticket_reports_whether_it_was_aborted() {
        let runs = Runs::new();
        let ticket = runs.register("session");
        let waiting = {
            let runs = Arc::clone(&runs);
            tokio::spawn(async move { runs.cancel("session", CANCEL_SETTLE_WAIT).await })
        };
        while !ticket.signal().is_aborted() {
            tokio::task::yield_now().await;
        }
        drop(ticket);
        assert_eq!(waiting.await.unwrap(), CancelOutcome::Cancelled);
    }

    #[tokio::test]
    async fn cancel_all_names_its_cause_and_wait_idle_sees_the_last_run_leave() {
        let runs = Runs::new();
        let first = runs.register("a");
        let second = runs.register("b");
        assert!(!runs.wait_idle(Duration::from_millis(10)).await);
        runs.cancel_all(AbortCause::ExtensionOff);
        // A later cause never replaces the first.
        runs.cancel_all(AbortCause::Shutdown);
        assert_eq!(first.abort_cause(), Some(AbortCause::ExtensionOff));
        assert!(first.signal().is_aborted() && second.signal().is_aborted());
        let idle = {
            let runs = Arc::clone(&runs);
            tokio::spawn(async move { runs.wait_idle(CANCEL_SETTLE_WAIT).await })
        };
        first.finish(RunOutcome::Cancelled);
        tokio::task::yield_now().await;
        drop(second);
        assert!(idle.await.unwrap());
        assert!(runs.wait_idle(Duration::ZERO).await);
    }

    #[tokio::test]
    async fn cancel_prefixed_stops_only_the_runs_of_its_prefix() {
        let runs = Runs::new();
        let notice = runs.register("notice:read-1");
        let other = runs.register("notice:read-2");
        let capture = runs.register("capture:read-1");
        let session = runs.register("019a0000-0000-7000-8000-000000000001");
        runs.cancel_prefixed(NOTICE_READ_PREFIX, AbortCause::SettingsChanged);
        assert_eq!(notice.abort_cause(), Some(AbortCause::SettingsChanged));
        assert_eq!(other.abort_cause(), Some(AbortCause::SettingsChanged));
        assert!(!capture.signal().is_aborted(), "a note's read goes on");
        assert!(!session.signal().is_aborted(), "a session's run goes on");
        assert_eq!(runs.len(), 4, "nothing waits: the runs leave as they end");
    }

    #[tokio::test]
    async fn a_closed_registry_aborts_new_runs_until_it_reopens() {
        let runs = Runs::new();
        let running = runs.register("a");
        runs.close(AbortCause::Shutdown);
        assert!(running.signal().is_aborted());
        let late = runs.register("b");
        assert!(late.signal().is_aborted());
        assert_eq!(late.abort_cause(), Some(AbortCause::Shutdown));
        runs.reopen();
        let after = runs.register("c");
        assert!(!after.signal().is_aborted());
        assert_eq!(after.abort_cause(), None);
    }
}

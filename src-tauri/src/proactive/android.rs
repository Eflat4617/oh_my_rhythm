//! Android notifications (PHASE6-PLAN §2.4, DECISIONS D59). Android freezes or
//! ends an app in the background, so reminders whose moment is known ahead
//! (todo and block reminders) are handed to the OS ahead of time: [`plan`]
//! turns the next week's reminders into the notifications the OS should hold,
//! applying quiet hours and the shared three-per-ten-minutes limit at the
//! moment each one will show, and [`reconcile`] makes the OS's pending list
//! match the plan. That list is the ledger: no table keeps what was scheduled,
//! and nothing here needs a migration. A reminder handed to the OS is latched
//! like a sent one, so the scheduler loop's passes, which still send a
//! reminder that became due before it could be scheduled (one made inside its
//! lead time), leave it to the OS and it never comes twice. Notifications that
//! need computing (new notices, seats, 다시 맞추기, 과부하) are still sent by the
//! loop while the app lives (`notifier_android.rs`).
use super::{
    notification,
    scheduler::{lock_store, notification_authorization_permits, quiet_end_delay_minutes},
};
use crate::{
    archive::sync::SharedStore,
    storage::{proactive::QuietHours, Store},
};
use chrono::Timelike;
use ohmydate_domain::Instant;
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    collections::{BTreeSet, BinaryHeap, HashSet},
};

/// How far ahead reminders are handed to the OS.
pub(crate) const HORIZON_MS: i64 = 7 * 24 * 60 * 60_000;
/// At most this many notifications wait in the OS at a time.
pub(crate) const MAX_SCHEDULED: usize = 64;
const RATE_WINDOW_MS: i64 = notification::RATE_WINDOW_SECS as i64 * 1000;
const RATE_LIMIT: usize = notification::RATE_LIMIT as usize;
/// Scheduled notifications take ids in `1..=ID_MASK`; notifications shown at
/// once take negative ids, so the two never meet.
const ID_MASK: u32 = 0x3fff_ffff;

/// What a scheduled reminder is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Kind {
    Block,
    Todo,
}
impl Kind {
    /// The name a tap carries back (`Scheduler::handle_android_action`).
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Todo => "todo",
        }
    }
}

/// What this device records once the OS holds a reminder: the latch a send
/// writes, keyed as the send keys it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Latch {
    Block {
        start_at: Instant,
    },
    Todo {
        due_at: Instant,
        due_all_day: bool,
        minutes: i64,
    },
}

/// A reminder the OS could hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub(crate) kind: Kind,
    /// The block's or the todo's id.
    pub(crate) target: String,
    /// When the reminder is due (epoch milliseconds) …
    pub(crate) at: i64,
    /// … and the moment from which it no longer helps: the block's start or
    /// the todo's due. A reminder held back that long is dropped, as on the
    /// desktop.
    pub(crate) until: i64,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) latch: Latch,
}

/// A notification the OS should hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Planned {
    pub(crate) id: i32,
    /// When the OS shows it (epoch milliseconds).
    pub(crate) at: i64,
    pub(crate) candidate: Candidate,
}

/// The notifications the OS should hold after `now`, soonest first: each
/// reminder at its moment, moved to the end of quiet hours (local time in
/// `zone`) or until the shared limit (three in any ten minutes) has room, and
/// dropped when that reaches its `until`. Reminders shown in the last ten
/// minutes count toward the limit, so the plan is the same on every pass:
/// what is planned for later keeps its moment until it shows. At most
/// [`MAX_SCHEDULED`] within [`HORIZON_MS`]. The same input gives the same
/// output, ids included.
pub(crate) fn plan<Z: chrono::TimeZone>(
    candidates: &[Candidate],
    quiet: &QuietHours,
    zone: &Z,
    now: i64,
) -> Vec<Planned> {
    let horizon = now.saturating_add(HORIZON_MS);
    let mut queue = candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            Reverse((
                candidate.at,
                candidate.kind,
                candidate.target.as_str(),
                index,
            ))
        })
        .collect::<BinaryHeap<_>>();
    // The moments taken so far; the queue pops in time order, so they never
    // decrease.
    let mut shown: Vec<i64> = Vec::new();
    let mut ids = HashSet::new();
    let mut planned = Vec::new();
    while let Some(Reverse((at, kind, target, index))) = queue.pop() {
        let candidate = &candidates[index];
        if at >= candidate.until {
            continue;
        }
        if at > horizon {
            break;
        }
        if let Some(later) = after_quiet_hours(quiet, zone, at) {
            queue.push(Reverse((later, kind, target, index)));
            continue;
        }
        let recent = shown
            .iter()
            .rev()
            .take_while(|&&moment| moment > at - RATE_WINDOW_MS)
            .count();
        if recent >= RATE_LIMIT {
            // Room comes when the oldest of the last three leaves the window.
            let oldest = shown[shown.len() - RATE_LIMIT];
            queue.push(Reverse((oldest + RATE_WINDOW_MS, kind, target, index)));
            continue;
        }
        shown.push(at);
        if at <= now {
            // Past moments only count toward the limit: the OS shows nothing
            // in the past, and the loop's pass sends what it never held.
            continue;
        }
        let mut id = notification_id(candidate, at);
        while !ids.insert(id) {
            id = (id as u32 % ID_MASK + 1) as i32;
        }
        planned.push(Planned {
            id,
            at,
            candidate: candidate.clone(),
        });
        if planned.len() == MAX_SCHEDULED {
            break;
        }
    }
    planned
}

/// The end of quiet hours, when `at` falls inside them.
fn after_quiet_hours<Z: chrono::TimeZone>(quiet: &QuietHours, zone: &Z, at: i64) -> Option<i64> {
    let local = chrono::DateTime::from_timestamp_millis(at)?.with_timezone(zone);
    let minutes = (local.hour() * 60 + local.minute()) as u16;
    let delay = quiet_end_delay_minutes(quiet, minutes)?;
    Some(at - at.rem_euclid(60_000) + i64::from(delay) * 60_000)
}

/// A stable id for the notification: the same reminder at the same moment
/// with the same words keeps its id, and any change gives another, so a
/// moved block or a renamed todo is cancelled and scheduled again.
fn notification_id(candidate: &Candidate, at: i64) -> i32 {
    let digest = Sha256::new()
        .chain_update(candidate.kind.name())
        .chain_update([0])
        .chain_update(&candidate.target)
        .chain_update([0])
        .chain_update(at.to_be_bytes())
        .chain_update(&candidate.title)
        .chain_update([0])
        .chain_update(&candidate.body)
        .finalize();
    let value = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) & ID_MASK;
    value.max(1) as i32
}

/// What one pass changes in the OS.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Changes {
    /// Pending notifications no longer planned.
    pub(crate) cancel: Vec<i32>,
    /// Planned notifications the OS does not hold yet.
    pub(crate) add: Vec<Planned>,
}
pub(crate) fn changes(pending: &[i32], planned: &[Planned]) -> Changes {
    let wanted = planned.iter().map(|p| p.id).collect::<BTreeSet<_>>();
    let held = pending.iter().copied().collect::<BTreeSet<_>>();
    Changes {
        cancel: held.difference(&wanted).copied().collect(),
        add: planned
            .iter()
            .filter(|p| !held.contains(&p.id))
            .cloned()
            .collect(),
    }
}

/// The notification plugin's permission state in the names
/// `notification_authorization` gives on every platform.
pub(crate) fn authorization(state: &str) -> &'static str {
    match state {
        "granted" => "authorized",
        "denied" => "denied",
        "prompt" | "prompt-with-rationale" => "not_determined",
        _ => "unavailable",
    }
}

/// The reminders a plan is made from: blocks and todos whose reminder is due
/// before the horizon and still helps after the last ten minutes.
pub(crate) fn candidates(store: &Store) -> Result<Vec<Candidate>, String> {
    use crate::storage::proactive::BLOCK_REMINDER_LEAD_MS;
    let now = store.planner_now();
    let (Some(from), Some(until)) = (
        now.checked_add_ms(-RATE_WINDOW_MS),
        now.checked_add_ms(HORIZON_MS),
    ) else {
        return Ok(Vec::new());
    };
    let clock = store.settings()?.clock_format;
    let mut candidates = Vec::new();
    let Some(last_start) = until.checked_add_ms(BLOCK_REMINDER_LEAD_MS) else {
        return Ok(Vec::new());
    };
    for block in store.planner_upcoming_block_reminders(from, last_start)? {
        let (title, body) = super::blocks::text(&block, &clock, None);
        candidates.push(Candidate {
            kind: Kind::Block,
            at: block.start_at.epoch_ms() - BLOCK_REMINDER_LEAD_MS,
            until: block.start_at.epoch_ms(),
            target: block.block_id,
            title,
            body,
            latch: Latch::Block {
                start_at: block.start_at,
            },
        });
    }
    for todo in store.calendar_upcoming_reminders(from, until)? {
        let (title, body) = super::reminders::text(&todo.reminder, &clock);
        candidates.push(Candidate {
            kind: Kind::Todo,
            target: todo.reminder.todo_id,
            at: todo.at.epoch_ms(),
            until: todo.until.epoch_ms(),
            title,
            body,
            latch: Latch::Todo {
                due_at: todo.until,
                due_all_day: todo.due_all_day,
                minutes: todo.reminder.minutes,
            },
        });
    }
    Ok(candidates)
}

/// Records that the OS holds the reminder (see the module comment).
fn latch(store: &Store, planned: &Planned, now: Instant) -> Result<(), String> {
    let target = &planned.candidate.target;
    match &planned.candidate.latch {
        Latch::Block { start_at } => store.planner_block_reminder_latch(target, *start_at, now),
        Latch::Todo {
            due_at,
            due_all_day,
            minutes,
        } => store.calendar_reminder_latch(target, *due_at, *due_all_day, *minutes),
    }
}

/// The OS side of scheduled notifications (`notifier_android.rs`), faked in
/// tests.
pub(crate) trait Os {
    /// The app's notification permission, as `notification_authorization`
    /// names it.
    async fn authorization(&self) -> String;
    /// The ids of the notifications the OS holds for this app.
    async fn pending(&self) -> Result<Vec<i32>, String>;
    async fn cancel(&self, ids: &[i32]) -> Result<(), String>;
    async fn schedule(&self, planned: &[Planned]) -> Result<(), String>;
}

/// What the last pass left in the OS, so an unchanged plan costs no call
/// into it.
#[derive(Debug, Default)]
pub(crate) struct Memory {
    applied: Option<BTreeSet<i32>>,
}

/// Makes the OS hold exactly the planned notifications and returns how many
/// it holds. Nothing is planned while notifications are off or not allowed,
/// so turning them off cancels what waits. `force` reads the OS again even
/// when the plan did not change (at start and back in the foreground). A
/// failed pass leaves `memory` as it was, so the next one tries again.
pub(crate) async fn reconcile<O: Os, Z: chrono::TimeZone>(
    store: &SharedStore,
    os: &O,
    memory: &tokio::sync::Mutex<Memory>,
    zone: &Z,
    force: bool,
) -> Result<usize, String> {
    let mut memory = memory.lock().await;
    let permitted = notification_authorization_permits(&os.authorization().await, false);
    let planned = {
        let store = lock_store(store)?;
        if permitted {
            let quiet = store.proactive_effective_settings()?.quiet_hours;
            let now = store.planner_now().epoch_ms();
            plan(&candidates(&store)?, &quiet, zone, now)
        } else {
            Vec::new()
        }
    };
    let wanted = planned.iter().map(|p| p.id).collect::<BTreeSet<_>>();
    if !force && memory.applied.as_ref() == Some(&wanted) {
        return Ok(wanted.len());
    }
    let Changes { cancel, add } = changes(&os.pending().await?, &planned);
    if !cancel.is_empty() {
        os.cancel(&cancel).await?;
    }
    if !add.is_empty() {
        // Latched first: a reminder latched but not scheduled is scheduled by
        // the next pass, one scheduled but not latched could come twice.
        {
            let store = lock_store(store)?;
            let now = store.planner_now();
            for planned in &add {
                latch(&store, planned, now)?;
            }
        }
        os.schedule(&add).await?;
    }
    memory.applied = Some(wanted);
    Ok(planned.len())
}

#[cfg(test)]
mod tests;

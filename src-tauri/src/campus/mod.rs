//! 생활 정보 (the `campus` extension; DECISIONS D45, D46, U26; PHASE4-PLAN
//! §2.7): the academic calendar, read from the school homepage only when the
//! person presses 받기 (`network.rs`, `calendar.rs`), the 학생식당's weekly
//! menu, read from the homepage's menu request when the person presses 식단
//! 받기 or once a day while they turned 하루 한 번 자동으로 받기 on
//! (`cafeteria.rs`; the scheduler's wake calls `commands::daily_cafeteria`),
//! and the dormitory's weekly menu posts the notice feed already brings
//! (`menu.rs`). Nothing else here runs on its own. The rows and switches are
//! `storage/campus.rs`'s.
pub(crate) mod cafeteria;
pub(crate) mod calendar;
pub(crate) mod commands;
pub(crate) mod menu;
pub(crate) mod model;
pub(crate) mod network;

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

pub(crate) const CANCELLED: &str = "학사 일정 받기를 취소했습니다.";

pub(crate) async fn cancelled(cancel: &AtomicBool) {
    while !cancel.load(Ordering::Acquire) {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

/// One kind of 받기 in flight, if any.
#[derive(Default)]
struct Slot {
    current: Mutex<Option<Arc<AtomicBool>>>,
}

impl Slot {
    fn begin(&self, busy: &str) -> Result<Arc<AtomicBool>, String> {
        let mut current = self
            .current
            .lock()
            .map_err(|_| "생활 정보 받기 상태를 확인하지 못했습니다.")?;
        if current.is_some() {
            return Err(busy.into());
        }
        let flag = Arc::new(AtomicBool::new(false));
        *current = Some(flag.clone());
        Ok(flag)
    }

    fn cancel(&self) {
        if let Ok(current) = self.current.lock() {
            if let Some(flag) = current.as_ref() {
                flag.store(true, Ordering::Release);
            }
        }
    }

    fn running(&self) -> bool {
        self.current
            .lock()
            .map(|current| current.is_some())
            .unwrap_or(false)
    }

    fn end(&self, flag: &Arc<AtomicBool>) {
        if let Ok(mut current) = self.current.lock() {
            if current
                .as_ref()
                .is_some_and(|value| Arc::ptr_eq(value, flag))
            {
                *current = None;
            }
        }
    }
}

/// The 받기 in flight: at most one 학사 일정 받기 and one 학생식당 식단 받기.
/// Cancelling one (the person, turning its switch off) or both (turning 생활
/// 정보 off, maintenance, exit) stops its requests; whatever it read is then
/// dropped, so the stored rows stay as they were.
#[derive(Default)]
pub(crate) struct Fetcher {
    calendar: Slot,
    cafeteria: Slot,
}

impl Fetcher {
    pub(crate) fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Registers a 학사 일정 받기; refused while another runs. Callers hold
    /// the store lock, the boundary every cancellation takes as well.
    pub(crate) fn begin(self: &Arc<Self>) -> Result<Running, String> {
        let flag = self.calendar.begin("학사 일정을 이미 받고 있습니다.")?;
        Ok(Running {
            fetcher: self.clone(),
            cafeteria: false,
            flag,
        })
    }

    /// Registers a 학생식당 식단 받기, the person's or the automatic one;
    /// refused while another runs. Callers hold the store lock.
    pub(crate) fn begin_cafeteria(self: &Arc<Self>) -> Result<Running, String> {
        let flag = self
            .cafeteria
            .begin("학생식당 식단을 이미 받고 있습니다.")?;
        Ok(Running {
            fetcher: self.clone(),
            cafeteria: true,
            flag,
        })
    }

    /// Stops both: 생활 정보 turned off, maintenance or exit.
    pub(crate) fn cancel(&self) {
        self.calendar.cancel();
        self.cafeteria.cancel();
    }

    pub(crate) fn cancel_calendar(&self) {
        self.calendar.cancel();
    }

    pub(crate) fn cancel_cafeteria(&self) {
        self.cafeteria.cancel();
    }

    /// A 학사 일정 받기 runs.
    pub(crate) fn running(&self) -> bool {
        self.calendar.running()
    }

    /// A 학생식당 식단 받기 runs.
    pub(crate) fn cafeteria_running(&self) -> bool {
        self.cafeteria.running()
    }
}

/// A registered 받기; dropping it ends the registration.
pub(crate) struct Running {
    fetcher: Arc<Fetcher>,
    cafeteria: bool,
    flag: Arc<AtomicBool>,
}

impl Running {
    pub(crate) fn flag(&self) -> &AtomicBool {
        &self.flag
    }
    pub(crate) fn cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.cafeteria {
            self.fetcher.cafeteria.end(&self.flag);
        } else {
            self.fetcher.calendar.end(&self.flag);
        }
    }
}

#[cfg(test)]
mod cafeteria_flow_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod tests;

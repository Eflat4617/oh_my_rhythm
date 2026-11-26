//! Timers for the structured call and the budget gate. The crate has no
//! clock or runtime: callers bring a [`Timer`] (the app's async runtime, or
//! the virtual timer of `testing` in tests).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// The future [`Timer::sleep`] returns.
pub type Sleep<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// A monotonic clock with sleeps. Only differences of [`Timer::now_ms`] are
/// used (the total deadline of a structured call), never its absolute value.
pub trait Timer: Send + Sync {
    /// Milliseconds on a monotonic clock.
    fn now_ms(&self) -> u64;

    /// A future that completes `ms` milliseconds after this call.
    fn sleep(&self, ms: u64) -> Sleep<'_>;
}

impl<T: Timer + ?Sized> Timer for &T {
    fn now_ms(&self) -> u64 {
        (**self).now_ms()
    }

    fn sleep(&self, ms: u64) -> Sleep<'_> {
        (**self).sleep(ms)
    }
}

impl<T: Timer + ?Sized> Timer for Box<T> {
    fn now_ms(&self) -> u64 {
        (**self).now_ms()
    }

    fn sleep(&self, ms: u64) -> Sleep<'_> {
        (**self).sleep(ms)
    }
}

impl<T: Timer + ?Sized> Timer for Arc<T> {
    fn now_ms(&self) -> u64 {
        (**self).now_ms()
    }

    fn sleep(&self, ms: u64) -> Sleep<'_> {
        (**self).sleep(ms)
    }
}

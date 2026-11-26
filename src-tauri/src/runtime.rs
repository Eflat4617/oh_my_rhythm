//! The async runtime the core's own tasks run on (PHASE8-PLAN §2.1). The app
//! keeps Tauri's runtime, as before; a headless build uses the Tokio runtime
//! it runs in, which a server's core starts before it opens the profile.
#[cfg(feature = "app")]
pub(crate) use tauri::async_runtime::{spawn, JoinHandle};

#[cfg(not(feature = "app"))]
pub(crate) use tokio::task::JoinHandle;

/// Starts `task` on the current Tokio runtime.
#[cfg(not(feature = "app"))]
pub(crate) fn spawn<F>(task: F) -> JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::runtime::Handle::current().spawn(task)
}

//! What the core asks of whatever runs it (PHASE8-PLAN §2.1): the app's
//! windows, or none on a server. The loops and the notifications that a
//! click brings back reach the windows only through [`Host`], so the same
//! code runs in the app ([`AppHost`]) and without Tauri (`headless`).
//!
//! Notifications themselves still go through each platform's notifier in
//! `proactive/`, which only the app sets up; a headless build has none, so
//! its passes see notifications as unavailable and claim nothing.
use serde::Serialize;
use std::sync::Arc;

/// The windows the core's work is shown in.
pub(crate) trait Host: Send + Sync + 'static {
    /// Sends `event` with its payload, already JSON, to every window. A host
    /// without windows drops it.
    fn emit_json(&self, event: &str, payload: String) -> Result<(), String>;
    /// Runs `task` on the thread that owns the windows, or right here when
    /// there are none.
    fn run_on_main_thread_boxed(&self, task: Box<dyn FnOnce() + Send>) -> Result<(), String>;
    /// Brings the main window forward, as a clicked notification does. Called
    /// on the main thread.
    fn show_main_window(&self) -> Result<(), String>;
}

impl dyn Host {
    /// Sends `event` with `payload` serialized as Tauri's own `emit` does
    /// (`serde_json::to_string`), so a window hears the same bytes.
    pub(crate) fn emit<S: Serialize>(&self, event: &str, payload: S) -> Result<(), String> {
        let payload = serde_json::to_string(&payload).map_err(|error| error.to_string())?;
        self.emit_json(event, payload)
    }

    /// Runs `task` on the thread that owns the windows.
    pub(crate) fn run_on_main_thread(
        &self,
        task: impl FnOnce() + Send + 'static,
    ) -> Result<(), String> {
        self.run_on_main_thread_boxed(Box::new(task))
    }
}

/// The host the loops and controllers share.
pub(crate) type SharedHost = Arc<dyn Host>;

/// The app's windows, through its handle.
#[cfg(feature = "app")]
pub(crate) struct AppHost(pub(crate) tauri::AppHandle);

#[cfg(feature = "app")]
impl AppHost {
    pub(crate) fn shared(app: &tauri::AppHandle) -> SharedHost {
        Arc::new(Self(app.clone()))
    }
}

#[cfg(feature = "app")]
impl Host for AppHost {
    fn emit_json(&self, event: &str, payload: String) -> Result<(), String> {
        use tauri::Emitter;
        self.0
            .emit_str(event, payload)
            .map_err(|error| error.to_string())
    }

    fn run_on_main_thread_boxed(&self, task: Box<dyn FnOnce() + Send>) -> Result<(), String> {
        self.0
            .run_on_main_thread(task)
            .map_err(|error| error.to_string())
    }

    fn show_main_window(&self) -> Result<(), String> {
        crate::core::lifecycle::show_main_window(&self.0).map_err(|error| error.to_string())
    }
}

/// A host without windows (a server's core, tests): events go nowhere and
/// nothing comes forward.
#[cfg(any(test, feature = "headless"))]
pub(crate) struct Windowless;

#[cfg(any(test, feature = "headless"))]
impl Windowless {
    pub(crate) fn shared() -> SharedHost {
        Arc::new(Self)
    }
}

#[cfg(any(test, feature = "headless"))]
impl Host for Windowless {
    fn emit_json(&self, _event: &str, _payload: String) -> Result<(), String> {
        Ok(())
    }

    fn run_on_main_thread_boxed(&self, task: Box<dyn FnOnce() + Send>) -> Result<(), String> {
        task();
        Ok(())
    }

    fn show_main_window(&self) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recording(Mutex<Vec<(String, String)>>);

    impl Host for Recording {
        fn emit_json(&self, event: &str, payload: String) -> Result<(), String> {
            self.0.lock().unwrap().push((event.into(), payload));
            Ok(())
        }
        fn run_on_main_thread_boxed(&self, task: Box<dyn FnOnce() + Send>) -> Result<(), String> {
            task();
            Ok(())
        }
        fn show_main_window(&self) -> Result<(), String> {
            Ok(())
        }
    }

    #[derive(Serialize)]
    struct Payload {
        id: i64,
        name: &'static str,
        days: Vec<(i64, u32)>,
    }

    #[test]
    fn an_event_carries_what_serde_json_writes() {
        let recording = Arc::new(Recording::default());
        let host: SharedHost = recording.clone();
        let payload = Payload {
            id: 7,
            name: "공지",
            days: vec![(1, 2)],
        };
        host.emit("planner://x", &payload).unwrap();
        host.emit("studium://y", ()).unwrap();
        assert_eq!(
            *recording.0.lock().unwrap(),
            vec![
                (
                    "planner://x".to_string(),
                    serde_json::to_string(&payload).unwrap()
                ),
                ("studium://y".to_string(), "null".to_string()),
            ]
        );
    }

    #[test]
    fn a_windowless_host_runs_main_thread_work_in_place() {
        let host = Windowless::shared();
        let ran = Arc::new(Mutex::new(false));
        let flag = ran.clone();
        host.run_on_main_thread(move || *flag.lock().unwrap() = true)
            .unwrap();
        assert!(*ran.lock().unwrap());
        assert_eq!(host.emit("x://y", 1), Ok(()));
        assert_eq!(host.show_main_window(), Ok(()));
    }
}

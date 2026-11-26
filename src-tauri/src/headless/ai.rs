//! The AI jobs of a server's core (PHASE8-PLAN §2.5, DECISIONS U43; task
//! B36): the operator's AI the supervisor hands over, and the loop that runs
//! the jobs the account's devices queue (`assistant::executor`). It looks
//! after every round that brought something, when the AI arrives, and every
//! half minute (a claim that lapsed, a job to expire). Without the AI it
//! runs nothing: the jobs wait, and expire after ten minutes.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rhythm_device_sync::wire::core_link::AiSettings;
use tokio::sync::Notify;

use crate::assistant::executor::{self, ServerAi};
use crate::state::Core;

/// How often the loop looks without being told to.
const LOOK: Duration = Duration::from_secs(30);

/// The operator's AI as this core holds it, and the loop's wake-up.
#[derive(Default)]
pub(super) struct AiJobs {
    ai: Mutex<Option<Arc<ServerAi>>>,
    wake: Notify,
}

impl AiJobs {
    fn held(&self) -> std::sync::MutexGuard<'_, Option<Arc<ServerAi>>> {
        self.ai
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Holds the operator's AI in memory; settings that do not check out
    /// leave the core without AI (and say so, never the key).
    pub(super) fn hold(&self, settings: &AiSettings) {
        match ServerAi::new(settings) {
            Ok(ai) => {
                eprintln!("AI 작업: 서버의 AI로 실행합니다 ({})", ai.host());
                *self.held() = Some(Arc::new(ai));
                self.wake();
            }
            Err(reason) => {
                eprintln!("AI 작업: 서버의 AI 설정을 쓸 수 없습니다: {reason}");
                *self.held() = None;
            }
        }
    }

    /// Whether the operator's AI is here.
    pub(super) fn has_ai(&self) -> bool {
        self.held().is_some()
    }

    /// Look at the jobs soon: a round brought something.
    pub(super) fn wake(&self) {
        self.wake.notify_one();
    }

    /// Drops the AI (the core stops).
    pub(super) fn forget(&self) {
        *self.held() = None;
    }
}

/// The loop, until the core stops.
pub(super) fn spawn(core: Arc<Core>, jobs: Arc<AiJobs>) -> crate::runtime::JoinHandle<()> {
    crate::runtime::spawn(async move {
        loop {
            let ai = jobs.held().clone();
            if let Some(ai) = ai {
                if let Err(error) = executor::pass(&core, &ai).await {
                    eprintln!("AI 작업: 로컬 저장소 오류: {error}");
                }
            }
            tokio::select! {
                () = jobs.wake.notified() => {}
                () = tokio::time::sleep(LOOK) => {}
            }
        }
    })
}

//! The LLM port (SERVER-SPEC §7.2; `packages/llm/src/port.ts`): the only LLM
//! surface the application knows. Provider adapters live behind it; tests use
//! [`crate::fake::FakeLlm`].
//!
//! The port is asynchronous so that an adapter can wait on the network without
//! a thread of its own, but this crate brings no runtime: [`AbortSignal`] and
//! the futures here use only the standard library.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{Context, Poll, Waker};

use serde_json::Value;

use crate::error::LlmError;

/// Tokens and cost of one attempt or of a whole call.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LlmUsage {
    /// Prompt tokens.
    pub input_tokens: u64,
    /// Completion tokens.
    pub output_tokens: u64,
    /// Prompt tokens the provider served from its cache, when it says.
    pub cached_input_tokens: Option<u64>,
    /// The cost in USD. Real adapters must fill it with a finite,
    /// non-negative number; a missing cost closes the budget. Only a fake
    /// model may leave it out.
    pub cost_usd: Option<f64>,
}

/// A hook the port calls with no arguments (`onDispatch`).
pub type DispatchHook<'a> = &'a (dyn Fn() + Send + Sync);

/// A hook the port calls with the charge it holds (`onCharge`).
pub type ChargeHook<'a> = &'a (dyn Fn(&LlmUsage) + Send + Sync);

/// One structured completion request (the reference's
/// `LlmCompleteRequest`). Its `Debug` output leaves the input out: it is
/// user text.
#[derive(Clone, Copy)]
pub struct LlmRequest<'a> {
    /// The prompt id, such as `decomposition`.
    pub prompt_id: &'a str,
    /// The prompt version, such as `v4`.
    pub version: &'a str,
    /// The schema the output must match.
    pub schema_id: &'a str,
    /// The structured input; the user message is its JSON.
    pub input: &'a Value,
    /// The owner whose consent and budget apply.
    pub owner_id: Option<&'a str>,
    /// The logical conversation (an intake session id or a run id).
    pub session_key: Option<&'a str>,
    /// The agent run recorded (pending) before this call; billing policies
    /// link their ledger rows to it.
    pub agent_run_id: Option<&'a str>,
    /// The per-call output bound; absent, the adapter's configured default.
    pub max_output_tokens: Option<u32>,
    /// The per-attempt timeout; absent, the adapter's configured timeout.
    pub timeout_ms: Option<u64>,
    /// Aborted by the caller; adapters stop when it fires.
    pub signal: Option<&'a AbortSignal>,
    /// Called just before the prompt leaves the process, on every network
    /// attempt (the fake: on every call). A call the consent or budget gate
    /// refuses never calls it. Must not panic.
    pub on_dispatch: Option<DispatchHook<'a>>,
    /// Billing policies report the charge they hold for the attempt: first the
    /// reservation, then the settled amount. Adapters ignore it. Must not
    /// panic.
    pub on_charge: Option<ChargeHook<'a>>,
}

impl<'a> LlmRequest<'a> {
    /// A request with no owner, session, limits, signal or hooks.
    #[must_use]
    pub const fn new(
        prompt_id: &'a str,
        version: &'a str,
        schema_id: &'a str,
        input: &'a Value,
    ) -> Self {
        Self {
            prompt_id,
            version,
            schema_id,
            input,
            owner_id: None,
            session_key: None,
            agent_run_id: None,
            max_output_tokens: None,
            timeout_ms: None,
            signal: None,
            on_dispatch: None,
            on_charge: None,
        }
    }

    /// Calls `on_dispatch` when there is one.
    pub fn dispatched(&self) {
        if let Some(hook) = self.on_dispatch {
            hook();
        }
    }

    /// Calls `on_charge` when there is one.
    pub fn charged(&self, usage: &LlmUsage) {
        if let Some(hook) = self.on_charge {
            hook(usage);
        }
    }
}

impl fmt::Debug for LlmRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlmRequest")
            .field("prompt_id", &self.prompt_id)
            .field("version", &self.version)
            .field("schema_id", &self.schema_id)
            .field("input", &"<omitted>")
            .field("owner_id", &self.owner_id)
            .field("session_key", &self.session_key)
            .field("agent_run_id", &self.agent_run_id)
            .field("max_output_tokens", &self.max_output_tokens)
            .field("timeout_ms", &self.timeout_ms)
            .field("signal", &self.signal)
            .field("on_dispatch", &self.on_dispatch.is_some())
            .field("on_charge", &self.on_charge.is_some())
            .finish()
    }
}

/// A provider's answer (the reference's `LlmCompleteResponse`). Its `Debug`
/// output leaves the output out.
#[derive(Clone, PartialEq)]
pub struct LlmResponse {
    /// The raw output. Callers validate it against the request's schema before
    /// any use.
    pub output: Value,
    /// Tokens and cost of this attempt.
    pub usage: LlmUsage,
    /// The model that answered.
    pub model: String,
    /// The provider id for `agent_run` (for example the base URL's host).
    pub provider: Option<String>,
    /// How long the attempt took.
    pub latency_ms: u64,
}

impl fmt::Debug for LlmResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlmResponse")
            .field("output", &"<omitted>")
            .field("usage", &self.usage)
            .field("model", &self.model)
            .field("provider", &self.provider)
            .field("latency_ms", &self.latency_ms)
            .finish()
    }
}

/// The future a port returns.
pub type LlmFuture<'a> = Pin<Box<dyn Future<Output = Result<LlmResponse, LlmError>> + Send + 'a>>;

/// The provider boundary. Real adapters must fill `usage.cost_usd`; only the
/// fake may leave it out.
pub trait LlmPort: Send + Sync {
    /// Sends one structured request.
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a>;
}

impl<P: LlmPort + ?Sized> LlmPort for &P {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        (**self).complete(request)
    }
}

impl<P: LlmPort + ?Sized> LlmPort for Box<P> {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        (**self).complete(request)
    }
}

impl<P: LlmPort + ?Sized> LlmPort for Arc<P> {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        (**self).complete(request)
    }
}

/// A caller's abort switch shared by clones (the reference's
/// `AbortController` and `AbortSignal` in one). Aborting is permanent.
#[derive(Clone, Default)]
pub struct AbortSignal {
    shared: Arc<Mutex<AbortState>>,
}

#[derive(Default)]
struct AbortState {
    aborted: bool,
    next_waiter: u64,
    waiters: Vec<(u64, Waker)>,
    /// Signals that fire with this one ([`AbortSignal::child`]).
    children: Vec<Weak<Mutex<AbortState>>>,
}

impl AbortSignal {
    /// A signal that has not fired.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, AbortState> {
        // The state stays consistent at every step, so a panic elsewhere
        // while the lock was held leaves nothing to repair.
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Fires the signal, wakes every waiting [`Aborted`] future and fires its
    /// children. Firing again does nothing.
    pub fn abort(&self) {
        let (waiters, children) = {
            let mut state = self.state();
            if state.aborted {
                return;
            }
            state.aborted = true;
            (
                std::mem::take(&mut state.waiters),
                std::mem::take(&mut state.children),
            )
        };
        for (_, waker) in waiters {
            waker.wake();
        }
        for child in children {
            if let Some(shared) = child.upgrade() {
                Self { shared }.abort();
            }
        }
    }

    /// A new signal that fires when this one fires (already fired if this one
    /// has), and that can also fire on its own without firing this one. The
    /// structured call gives each attempt a child of the caller's signal, so a
    /// caller's abort reaches the attempt at once.
    #[must_use]
    pub fn child(&self) -> Self {
        let child = Self::new();
        let mut state = self.state();
        if state.aborted {
            child.state().aborted = true;
        } else {
            state.children.retain(|weak| weak.strong_count() > 0);
            state.children.push(Arc::downgrade(&child.shared));
        }
        child
    }

    /// Whether the signal has fired.
    #[must_use]
    pub fn is_aborted(&self) -> bool {
        self.state().aborted
    }

    /// A future that completes once the signal fires (at once if it has).
    #[must_use]
    pub fn aborted(&self) -> Aborted {
        Aborted {
            signal: self.clone(),
            waiter: None,
        }
    }
}

impl fmt::Debug for AbortSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AbortSignal")
            .field("aborted", &self.is_aborted())
            .finish()
    }
}

/// Completes when its [`AbortSignal`] fires. Dropping it before then
/// unregisters it.
pub struct Aborted {
    signal: AbortSignal,
    waiter: Option<u64>,
}

impl Future for Aborted {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let mut state = this.signal.state();
        if state.aborted {
            return Poll::Ready(());
        }
        let registered = this
            .waiter
            .and_then(|id| state.waiters.iter_mut().find(|(waiter, _)| *waiter == id));
        match registered {
            Some((_, waker)) => {
                if !waker.will_wake(cx.waker()) {
                    waker.clone_from(cx.waker());
                }
            }
            None => {
                let id = state.next_waiter;
                state.next_waiter = id.wrapping_add(1);
                state.waiters.push((id, cx.waker().clone()));
                this.waiter = Some(id);
            }
        }
        Poll::Pending
    }
}

impl Drop for Aborted {
    fn drop(&mut self) {
        if let Some(id) = self.waiter {
            self.signal
                .state()
                .waiters
                .retain(|(waiter, _)| *waiter != id);
        }
    }
}

impl fmt::Debug for Aborted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Aborted")
            .field("signal", &self.signal)
            .field("registered", &self.waiter.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Wake;

    use serde_json::json;

    use super::*;

    struct CountingWaker(AtomicUsize);

    impl Wake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn counting() -> (Arc<CountingWaker>, Waker) {
        let counter = Arc::new(CountingWaker(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&counter));
        (counter, waker)
    }

    fn waiters(signal: &AbortSignal) -> usize {
        signal.state().waiters.len()
    }

    #[test]
    fn abort_wakes_a_pending_waiter_once() {
        let signal = AbortSignal::new();
        let (counter, waker) = counting();
        let mut cx = Context::from_waker(&waker);
        let mut future = signal.aborted();
        assert_eq!(Pin::new(&mut future).poll(&mut cx), Poll::Pending);
        // Polling again with the same waker does not register it twice.
        assert_eq!(Pin::new(&mut future).poll(&mut cx), Poll::Pending);
        assert_eq!(waiters(&signal), 1);
        assert!(!signal.is_aborted());

        signal.clone().abort();
        assert_eq!(counter.0.load(Ordering::SeqCst), 1);
        assert!(signal.is_aborted());
        assert_eq!(Pin::new(&mut future).poll(&mut cx), Poll::Ready(()));
        assert_eq!(waiters(&signal), 0);

        // Firing again wakes nobody.
        signal.abort();
        assert_eq!(counter.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_child_fires_with_its_parent_but_not_the_other_way() {
        let parent = AbortSignal::new();
        let child = parent.child();
        let grandchild = child.child();
        let (counter, waker) = counting();
        let mut cx = Context::from_waker(&waker);
        let mut waiting = grandchild.aborted();
        assert_eq!(Pin::new(&mut waiting).poll(&mut cx), Poll::Pending);

        let sibling = parent.child();
        sibling.abort();
        assert!(!parent.is_aborted(), "a child never fires its parent");
        assert!(!child.is_aborted());

        parent.abort();
        assert!(child.is_aborted() && grandchild.is_aborted());
        assert_eq!(
            counter.0.load(Ordering::SeqCst),
            1,
            "the grandchild's waiter woke"
        );
        assert_eq!(Pin::new(&mut waiting).poll(&mut cx), Poll::Ready(()));
        assert!(parent.state().children.is_empty());

        // A child of a fired signal starts fired.
        assert!(parent.child().is_aborted());
    }

    #[test]
    fn dropped_children_are_forgotten() {
        let parent = AbortSignal::new();
        for _ in 0..10 {
            drop(parent.child());
        }
        let kept = parent.child();
        assert_eq!(parent.state().children.len(), 1);
        parent.abort();
        assert!(kept.is_aborted());
    }

    #[test]
    fn an_aborted_signal_completes_at_once() {
        let signal = AbortSignal::new();
        signal.abort();
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(
            Pin::new(&mut signal.aborted()).poll(&mut cx),
            Poll::Ready(())
        );
        assert_eq!(waiters(&signal), 0);
    }

    #[test]
    fn a_dropped_waiter_unregisters() {
        let signal = AbortSignal::new();
        let (counter, waker) = counting();
        let mut cx = Context::from_waker(&waker);
        {
            let mut future = signal.aborted();
            assert_eq!(Pin::new(&mut future).poll(&mut cx), Poll::Pending);
            assert_eq!(waiters(&signal), 1);
        }
        assert_eq!(waiters(&signal), 0);
        signal.abort();
        assert_eq!(counter.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_new_waker_replaces_the_old_one() {
        let signal = AbortSignal::new();
        let (first, first_waker) = counting();
        let (second, second_waker) = counting();
        let mut future = signal.aborted();
        assert_eq!(
            Pin::new(&mut future).poll(&mut Context::from_waker(&first_waker)),
            Poll::Pending
        );
        assert_eq!(
            Pin::new(&mut future).poll(&mut Context::from_waker(&second_waker)),
            Poll::Pending
        );
        assert_eq!(waiters(&signal), 1);
        signal.abort();
        assert_eq!(first.0.load(Ordering::SeqCst), 0);
        assert_eq!(second.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn debug_output_leaves_user_text_out() {
        let input = json!({ "title": "secret plan" });
        let signal = AbortSignal::new();
        let hook = || {};
        let request = LlmRequest {
            owner_id: Some("owner-1"),
            signal: Some(&signal),
            on_dispatch: Some(&hook),
            ..LlmRequest::new("task_parse", "v1", "llm.task_parse.v1", &input)
        };
        let text = format!("{request:?}");
        assert!(!text.contains("secret"), "{text}");
        assert!(
            text.contains("task_parse") && text.contains("owner-1"),
            "{text}"
        );

        let response = LlmResponse {
            output: json!({ "items": [{ "title": "secret plan" }] }),
            usage: LlmUsage::default(),
            model: "m".into(),
            provider: None,
            latency_ms: 1,
        };
        let text = format!("{response:?}");
        assert!(!text.contains("secret"), "{text}");
    }

    #[test]
    fn hooks_fire_only_when_set() {
        let input = json!({});
        let fired = AtomicUsize::new(0);
        let charged = Mutex::new(Vec::new());
        let dispatch = || {
            fired.fetch_add(1, Ordering::SeqCst);
        };
        let charge = |usage: &LlmUsage| charged.lock().unwrap().push(*usage);
        let bare = LlmRequest::new("p", "v1", "s", &input);
        bare.dispatched();
        bare.charged(&LlmUsage::default());
        let hooked = LlmRequest {
            on_dispatch: Some(&dispatch),
            on_charge: Some(&charge),
            ..bare
        };
        hooked.dispatched();
        let usage = LlmUsage {
            cost_usd: Some(0.25),
            ..LlmUsage::default()
        };
        hooked.charged(&usage);
        assert_eq!(fired.load(Ordering::SeqCst), 1);
        assert_eq!(*charged.lock().unwrap(), vec![usage]);
    }
}

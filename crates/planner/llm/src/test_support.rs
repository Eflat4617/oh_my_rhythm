//! Fixtures shared by the tests of the structured call, the gate and the
//! ledger: ports that answer from a script, hang until aborted or never
//! answer, an owner table, and the reference's clock.

use std::collections::VecDeque;
use std::future::{pending, ready};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};

use crate::chat::REFERENCE_DEEPSEEK_PRICING;
use crate::error::LlmError;
use crate::policy::{
    AccessSource, BudgetLimits, ConsentRecord, OwnerAccess, PolicyLlm, PolicyOptions, SavedBudget,
};
use crate::port::{LlmFuture, LlmPort, LlmRequest, LlmResponse, LlmUsage};
use crate::spend::{SpendLedger, SpendWindow};
use crate::structured::StructuredRequest;
use crate::testing::VirtualTimer;

pub(crate) const HOUR: i64 = 3_600_000;
pub(crate) const DAY: i64 = 24 * HOUR;
/// 2026-11-11T12:00:00Z, the reference's test clock.
pub(crate) const NOW_MS: i64 = 1_794_398_400_000;
/// The owner's day and month at [`NOW_MS`] (UTC here; the windows are the
/// caller's).
pub(crate) const WINDOW: SpendWindow = SpendWindow {
    now_ms: NOW_MS,
    day_start_ms: 1_794_355_200_000,
    month_start_ms: 1_793_491_200_000,
};
pub(crate) const PROVIDER: &str = "deepseek";
pub(crate) const OWNER: &str = "owner-1";

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A valid `llm.task_parse.v1` output.
pub(crate) fn valid() -> Value {
    json!({ "items": [], "leftover": "" })
}

/// An output that breaks `llm.task_parse.v1`.
pub(crate) fn invalid() -> Value {
    json!({ "items": "maybe" })
}

pub(crate) fn input() -> Value {
    json!({ "text": "Write a report" })
}

pub(crate) fn task_request(input: &Value) -> StructuredRequest<'_> {
    StructuredRequest::new("task_parse", "v1", "llm.task_parse.v1", input)
}

pub(crate) fn owned_request(input: &Value) -> LlmRequest<'_> {
    let mut request = LlmRequest::new("task_parse", "v1", "llm.task_parse.v1", input);
    request.owner_id = Some(OWNER);
    request
}

pub(crate) const fn usage(
    input_tokens: u64,
    output_tokens: u64,
    cost_usd: Option<f64>,
) -> LlmUsage {
    LlmUsage {
        input_tokens,
        output_tokens,
        cached_input_tokens: None,
        cost_usd,
    }
}

pub(crate) fn answer(output: Value, usage: LlmUsage) -> LlmResponse {
    LlmResponse {
        output,
        usage,
        model: "deepseek-v4.1-flash".into(),
        provider: None,
        latency_ms: 1,
    }
}

/// What a port saw of one request.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Seen {
    pub(crate) input: Value,
    pub(crate) timeout_ms: Option<u64>,
    pub(crate) max_output_tokens: Option<u32>,
    pub(crate) agent_run_id: Option<String>,
    pub(crate) had_signal: bool,
}

/// Answers each call with the next result of a script (then fails); records
/// what it saw and calls `on_dispatch`.
#[derive(Debug, Default)]
pub(crate) struct ScriptPort {
    script: Mutex<VecDeque<Result<LlmResponse, LlmError>>>,
    seen: Mutex<Vec<Seen>>,
}

impl ScriptPort {
    pub(crate) fn new(script: impl IntoIterator<Item = Result<LlmResponse, LlmError>>) -> Self {
        Self {
            script: Mutex::new(script.into_iter().collect()),
            seen: Mutex::default(),
        }
    }

    pub(crate) fn seen(&self) -> Vec<Seen> {
        lock(&self.seen).clone()
    }

    pub(crate) fn calls(&self) -> usize {
        lock(&self.seen).len()
    }
}

impl LlmPort for ScriptPort {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        lock(&self.seen).push(Seen {
            input: request.input.clone(),
            timeout_ms: request.timeout_ms,
            max_output_tokens: request.max_output_tokens,
            agent_run_id: request.agent_run_id.map(str::to_owned),
            had_signal: request.signal.is_some(),
        });
        request.dispatched();
        let next = lock(&self.script)
            .pop_front()
            .unwrap_or_else(|| Err(LlmError::unavailable("script exhausted", false)));
        Box::pin(ready(next))
    }
}

/// Answers its first calls from a script, then hangs until its signal aborts
/// and fails as an abort (like the real adapter), or forever without one.
#[derive(Debug, Default)]
pub(crate) struct HangingPort {
    first: Mutex<VecDeque<LlmResponse>>,
    calls: AtomicUsize,
}

impl HangingPort {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn answering_first(response: LlmResponse) -> Self {
        Self {
            first: Mutex::new(VecDeque::from([response])),
            calls: AtomicUsize::new(0),
        }
    }

    pub(crate) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl LlmPort for HangingPort {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        request.dispatched();
        if let Some(response) = lock(&self.first).pop_front() {
            return Box::pin(ready(Ok(response)));
        }
        Box::pin(async move {
            match request.signal {
                Some(signal) => {
                    signal.aborted().await;
                    Err(LlmError::aborted())
                }
                None => pending().await,
            }
        })
    }
}

/// Never answers and ignores its signal (a transport that cannot be
/// cancelled).
#[derive(Debug, Default)]
pub(crate) struct DeafPort;

impl LlmPort for DeafPort {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        request.dispatched();
        Box::pin(pending())
    }
}

/// Answers after a virtual delay.
#[derive(Debug)]
pub(crate) struct SlowPort {
    pub(crate) timer: VirtualTimer,
    pub(crate) delay_ms: u64,
    pub(crate) response: LlmResponse,
    pub(crate) calls: AtomicUsize,
}

impl SlowPort {
    pub(crate) fn new(timer: &VirtualTimer, delay_ms: u64, response: LlmResponse) -> Self {
        Self {
            timer: timer.clone(),
            delay_ms,
            response,
            calls: AtomicUsize::new(0),
        }
    }

    pub(crate) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl LlmPort for SlowPort {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        request.dispatched();
        Box::pin(async move {
            crate::timer::Timer::sleep(&self.timer, self.delay_ms).await;
            Ok(self.response.clone())
        })
    }
}

/// An owner table; counts reads.
#[derive(Debug, Default)]
pub(crate) struct Owners {
    owners: Vec<(String, OwnerAccess)>,
    reads: AtomicUsize,
}

impl Owners {
    pub(crate) fn with(mut self, owner_id: &str, access: OwnerAccess) -> Self {
        self.owners.push((owner_id.to_owned(), access));
        self
    }

    pub(crate) fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl AccessSource for Owners {
    fn access(&self, owner_id: &str) -> Option<OwnerAccess> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.owners
            .iter()
            .find(|(id, _)| id == owner_id)
            .map(|(_, access)| access.clone())
    }
}

pub(crate) fn micros(usd: f64) -> i64 {
    crate::spend::micro_usd_ceil(usd).unwrap()
}

pub(crate) fn saved(daily_usd: f64, monthly_usd: f64) -> SavedBudget {
    SavedBudget::Saved(BudgetLimits {
        daily_micro_usd: micros(daily_usd),
        monthly_micro_usd: micros(monthly_usd),
    })
}

pub(crate) fn consent(provider: &str, granted: bool) -> Option<ConsentRecord> {
    Some(ConsentRecord {
        granted,
        provider: provider.to_owned(),
    })
}

/// An owner who consented to [`PROVIDER`] with this budget, at [`WINDOW`].
pub(crate) fn consented(budget: SavedBudget) -> OwnerAccess {
    OwnerAccess {
        consent: consent(PROVIDER, true),
        budget,
        window: WINDOW,
    }
}

pub(crate) fn one_owner(access: OwnerAccess) -> Arc<Owners> {
    Arc::new(Owners::default().with(OWNER, access))
}

pub(crate) fn options() -> PolicyOptions {
    PolicyOptions::new(PROVIDER, REFERENCE_DEEPSEEK_PRICING)
}

pub(crate) fn gate<P: LlmPort>(
    inner: P,
    options: PolicyOptions,
    access: Arc<dyn AccessSource>,
    ledger: Arc<dyn SpendLedger>,
    timer: &VirtualTimer,
) -> PolicyLlm<P> {
    PolicyLlm::new(inner, options, access, ledger, Arc::new(timer.clone()))
}

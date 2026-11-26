//! AI 작업의 자리, the server core's side (PHASE8-PLAN §2.5, DECISIONS
//! D87, U43; task B36): an account's core runs the AI jobs the account's
//! devices hand over (`super::jobs`) with the operator's shared key, which
//! its supervisor gives it over the link (`serve --ai-key`) and which stays
//! in this process's memory.
//!
//! A pass ([`pass`], the steps in `super::pass`, which a device with
//! ChatGPT connected takes for the executor `chatgpt`) expires the jobs
//! nobody can finish, deletes the ones finished an hour ago, and runs the
//! jobs this core may claim, one at a time.
//!
//! The owner's consent (for the AI's host) and the `assistant` and `planner`
//! extensions hold as on a device; the owner's budget does not: a job on the
//! operator's key has no daily limit (U43), and its spend is recorded.
use std::sync::{Arc, Mutex};

use ohmydate_llm::{
    is_opencode_host, AccessSource, BudgetLimits, OwnerAccess, PolicyLlm, PolicyOptions, Pricing,
    ReasoningEffort, SavedBudget, Timer,
};
use rhythm_device_sync::wire::core_link::AiSettings;

use super::endpoint::Endpoint;
use super::gate::{StoreAccess, StoreLedger};
use super::keys::ApiKey;
use super::transport::{self, HttpLlm, Transport};
use super::{Assistant, Connected, Facts, Manual};
use crate::storage::ai_jobs::Executor;
use crate::storage::Store;
use crate::Core;

type Shared = Arc<Mutex<Store>>;

/// The operator's AI as this core holds it: the address, the model, the
/// reasoning effort, the prices and the key.
pub(crate) struct ServerAi {
    endpoint: Endpoint,
    model: String,
    reasoning_effort: Option<ReasoningEffort>,
    pricing: Pricing,
    key: ApiKey,
}

impl std::fmt::Debug for ServerAi {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServerAi")
            .field("host", &self.endpoint.host())
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl ServerAi {
    /// The settings the supervisor handed over, checked as a device checks
    /// its own.
    pub(crate) fn new(settings: &AiSettings) -> Result<Self, &'static str> {
        let endpoint = Endpoint::parse_server(&settings.address)?;
        let model = settings.model.trim();
        if model.is_empty() || model.chars().any(char::is_control) {
            return Err("모델 이름을 확인해 주세요.");
        }
        let reasoning_effort = match settings.reasoning_effort.as_deref() {
            None => None,
            Some(text) => Some(ReasoningEffort::parse(text).ok_or("추론 강도를 확인해 주세요.")?),
        };
        let usd = |micros: i64| micros as f64 / 1_000_000.0;
        let pricing = Pricing::new(
            usd(settings.input_micro_usd_per_m),
            usd(settings.output_micro_usd_per_m),
            usd(settings.cached_input_micro_usd_per_m),
        )
        .ok_or("단가를 확인해 주세요.")?;
        let key = ApiKey::parse(settings.key.expose())?;
        Ok(Self {
            endpoint,
            model: model.to_owned(),
            reasoning_effort,
            pricing,
            key,
        })
    }

    /// The host requests go to: what the owner's consent must name.
    pub(crate) fn host(&self) -> &str {
        self.endpoint.host()
    }
}

/// The gate's view of the owner for a job on the operator's key: the
/// owner's consent and windows as they are, and no budget limit (U43). The
/// spend is still reserved and settled, so `llm_spend` records it.
struct ServerAccess(StoreAccess);

const UNLIMITED: BudgetLimits = BudgetLimits {
    daily_micro_usd: i64::MAX,
    monthly_micro_usd: i64::MAX,
};

impl AccessSource for ServerAccess {
    fn access(&self, owner_id: &str) -> Option<OwnerAccess> {
        self.0.access(owner_id).map(|access| OwnerAccess {
            budget: SavedBudget::Saved(UNLIMITED),
            ..access
        })
    }
}

impl Assistant {
    /// The gated provider for a job of this core's account, with the
    /// operator's AI: the `assistant` and `planner` extensions on and the
    /// owner's consent for its host, as on a device, but no budget limit.
    pub(crate) fn connect_server(
        &self,
        store: &Shared,
        ai: &ServerAi,
    ) -> Result<Connected, Manual> {
        let facts = {
            let store = store.lock().map_err(|_| Manual::Unavailable)?;
            Facts::read(&store).map_err(|_| Manual::Unavailable)?
        };
        if !facts.assistant_on {
            return Err(Manual::ExtensionOff);
        }
        if !facts.planner_on {
            return Err(Manual::PlannerOff);
        }
        let host = ai.host().to_owned();
        let consented = facts
            .owner
            .llm
            .consent
            .as_ref()
            .is_some_and(|consent| consent.granted && consent.provider == host);
        if !consented {
            return Err(Manual::NoConsent);
        }
        let client = transport::server_client(&ai.endpoint).map_err(|_| Manual::Unavailable)?;
        let session_secret = is_opencode_host(&host).then(|| Arc::clone(&self.session_secret));
        let timer: Arc<dyn Timer> = self.timer.clone();
        let port = HttpLlm::new(
            client,
            &ai.endpoint,
            &ai.model,
            ai.reasoning_effort,
            ai.pricing,
            ai.key.clone(),
            session_secret,
            Arc::clone(&timer),
            self.options,
        );
        Ok(Connected {
            port: PolicyLlm::new(
                Transport::Http(port),
                PolicyOptions::new(host.clone(), ai.pricing),
                Arc::new(ServerAccess(StoreAccess::new(Arc::clone(store)))),
                Arc::new(StoreLedger::new(Arc::clone(store))),
                timer,
            ),
            owner_id: facts.owner.id.to_string(),
            provider: host,
            model: ai.model.clone(),
        })
    }
}

/// One pass over the jobs this core may run, with `ai` (`super::pass`).
/// Returns how many it ran.
pub(crate) async fn pass(core: &Core, ai: &ServerAi) -> Result<usize, String> {
    let assistant = &core.assistant;
    super::pass::pass(core, Executor::Server, &|store| {
        assistant.connect_server(store, ai)
    })
    .await
}

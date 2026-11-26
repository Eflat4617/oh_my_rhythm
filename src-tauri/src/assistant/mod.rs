//! AI 도우미 (DECISIONS U5, D8, D24, D25; PHASE3-PLAN §2.2): the app's half
//! of the planner's LLM layer (`ohmydate-llm`). The layer is pure; this
//! module brings what touches the world:
//!
//! - `endpoint`: the one HTTPS address the user enters, its origin (the key's
//!   account) and host (the provider id consent names);
//! - `keys`: the API keys, only in the OS credential store under
//!   `<identifier>.assistant`, one per origin;
//! - `transport`: the OpenAI-compatible HTTP port (retries, the JSON-mode
//!   fallback, timers, the 1 MiB reply cap, no redirect, no proxy);
//! - `gate`: the owner's consent, budget and windows and the `llm_spend`
//!   ledger the consent and budget gate (`PolicyLlm`) reads and writes, each
//!   in one short store transaction;
//! - `runs`: the registry of runs in flight and their cancellation;
//! - `commands`: the settings, key, consent, budget and spend commands;
//! - `jobs`: AI 작업의 자리 (PHASE8-PLAN §2.5, B36): on a device logged in to
//!   a Rhythm 계정 whose server holds the operator's key, a pressed AI task
//!   goes to the account's server core as an `ai_job`; `executor` is the
//!   core's side, which runs it with that key;
//! - `chatgpt`: ChatGPT 연결 (PHASE8-PLAN §2.5, B37): the sign-in on this
//!   device, its credentials in the OS credential store only, and the
//!   Responses transport. With the provider `chatgpt` a device where it is
//!   connected runs a pressed task itself, and in a Rhythm 계정 a device
//!   without it hands the task to one that has it (an `ai_job` with the
//!   executor `chatgpt`, run by `pass` on that device).
//!
//! AI is used only from an explicit user action, while the `assistant` and
//! `planner` extensions are on, with an address, a model, a key for the
//! address's origin and the owner's consent for its host
//! ([`Assistant::connect`]); otherwise every AI path stays manual and sends
//! nothing. Every attempt is reserved against the owner's budget before it
//! leaves the process. A use-case calls in three steps: prepare in one write
//! transaction, call outside the store lock, finish in another transaction.
pub(crate) mod chatgpt;
pub(crate) mod commands;
mod endpoint;
pub(crate) mod error;
#[cfg(feature = "headless")]
pub(crate) mod executor;
pub(crate) mod gate;
pub(crate) mod jobs;
pub(crate) mod keys;
pub(crate) mod model;
pub(crate) mod pass;
pub(crate) mod runs;
pub(crate) mod transport;

#[cfg(test)]
pub(crate) mod tests;

use std::sync::{Arc, Mutex, OnceLock, Weak};

use ohmydate_app::settings;
use ohmydate_domain::Owner;
use ohmydate_llm::{is_opencode_host, PolicyLlm, PolicyOptions, Pricing, RunOptions, Timer};

pub(crate) use endpoint::Endpoint;
use gate::{StoreAccess, StoreLedger, TokioTimer};
use keys::KeyVault;
pub(crate) use runs::{AbortCause, RunTicket, Runs};
use transport::{HttpLlm, Transport, TransportOptions};

use crate::storage::ai_jobs::Executor;
use crate::storage::assistant::{AssistantSettings, Provider};
use crate::storage::Store;

/// Why AI is not used now: the use-case stays manual and nothing is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Manual {
    /// The `assistant` extension is off.
    ExtensionOff,
    /// The `planner` extension is off.
    PlannerOff,
    /// No address is saved (or a restored one is not valid).
    NoAddress,
    /// No model is saved.
    NoModel,
    /// This device has no credential store.
    NoKeyStore,
    /// No key is saved for the address's origin.
    NoKey,
    /// No consent, a refused one, or one given for another host.
    NoConsent,
    /// A saved limit of zero turns AI off.
    BudgetOff,
    /// The store or the credential store could not be read.
    Unavailable,
    /// A Rhythm 계정's AI goes through device sync, which is not on here.
    SyncOff,
    /// The account's server holds no AI key (or runs no cores).
    ServerNoAi,
    /// The account's server cannot be reached now.
    ServerOffline,
    /// The provider is ChatGPT and it is not connected on this device
    /// (outside a Rhythm 계정 nothing else can run it).
    ChatgptNotConnected,
    /// ChatGPT is connected without ChatGPT plan usage.
    ChatgptPlanOff,
}

impl Manual {
    /// The token `AssistantStatus::blocked` carries.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::ExtensionOff => "extension_off",
            Self::PlannerOff => "planner_off",
            Self::NoAddress => "no_address",
            Self::NoModel => "no_model",
            Self::NoKeyStore => "no_key_store",
            Self::NoKey => "no_key",
            Self::NoConsent => "no_consent",
            Self::BudgetOff => "budget_off",
            Self::Unavailable => "unavailable",
            Self::SyncOff => "sync_off",
            Self::ServerNoAi => "server_no_ai",
            Self::ServerOffline => "server_offline",
            Self::ChatgptNotConnected => "chatgpt_not_connected",
            Self::ChatgptPlanOff => "chatgpt_plan_off",
        }
    }
}

/// What decides whether AI may be used, read in one short store lock.
pub(crate) struct Facts {
    pub assistant_on: bool,
    pub planner_on: bool,
    pub settings: AssistantSettings,
    /// This device's provider outside a Rhythm 계정 (migration 059).
    pub device_provider: Provider,
    /// The account's provider inside one (`server_settings.ai_provider`).
    pub account_provider: Provider,
    pub owner: Owner,
    /// "공지에서 요건 읽기": only 공지 요건 읽기 looks at it.
    pub notice_requirements: bool,
}

impl Facts {
    pub(crate) fn read(store: &Store) -> Result<Self, String> {
        Ok(Self {
            assistant_on: store.enabled(crate::extensions::ASSISTANT)?,
            planner_on: store.enabled(crate::extensions::PLANNER)?,
            settings: store.assistant_settings()?,
            device_provider: store.assistant_provider()?,
            account_provider: store.server_ai_provider()?,
            owner: store
                .planner_read(settings::owner)
                .map_err(|error| error.to_string())?,
            notice_requirements: store.assistant_notice_requirements()?,
        })
    }

    /// The provider that applies: the account's in a Rhythm 계정, this
    /// device's outside one.
    pub(crate) const fn provider(&self, in_account: bool) -> Provider {
        if in_account {
            self.account_provider
        } else {
            self.device_provider
        }
    }

    /// Whether the owner consented to `provider` (a host, or `chatgpt`).
    pub(crate) fn consented(&self, provider: &str) -> bool {
        self.owner
            .llm
            .consent
            .as_ref()
            .is_some_and(|consent| consent.granted && consent.provider == provider)
    }

    /// The checked address, if one is saved.
    pub(crate) fn endpoint(&self) -> Option<Endpoint> {
        self.settings
            .base_url
            .as_deref()
            .and_then(|url| Endpoint::parse(url).ok())
    }

    /// The first thing that keeps AI manual before the key is looked at.
    fn blocked_before_key(&self) -> Option<Manual> {
        if !self.assistant_on {
            return Some(Manual::ExtensionOff);
        }
        if !self.planner_on {
            return Some(Manual::PlannerOff);
        }
        if self.endpoint().is_none() {
            return Some(Manual::NoAddress);
        }
        if self.settings.model.is_empty() {
            return Some(Manual::NoModel);
        }
        None
    }

    /// The first thing that keeps AI manual after the key.
    fn blocked_after_key(&self, endpoint: &Endpoint) -> Option<Manual> {
        let consented = self
            .owner
            .llm
            .consent
            .as_ref()
            .is_some_and(|consent| consent.granted && consent.provider == endpoint.host());
        if !consented {
            return Some(Manual::NoConsent);
        }
        if self
            .owner
            .llm
            .budget
            .is_some_and(|budget| budget.daily.micros() == 0 || budget.monthly.micros() == 0)
        {
            return Some(Manual::BudgetOff);
        }
        None
    }

    /// Why AI is manual, given whether a key is saved for the origin.
    pub(crate) fn blocked(&self, key_storage: bool, key_saved: bool) -> Option<Manual> {
        if let Some(blocked) = self.blocked_before_key() {
            return Some(blocked);
        }
        let endpoint = self.endpoint()?;
        if !key_storage {
            return Some(Manual::NoKeyStore);
        }
        if !key_saved {
            return Some(Manual::NoKey);
        }
        self.blocked_after_key(&endpoint)
    }

    fn pricing(&self) -> Option<Pricing> {
        let usd = |micros: i64| micros as f64 / 1_000_000.0;
        Pricing::new(
            usd(self.settings.input_micro_usd_per_m),
            usd(self.settings.output_micro_usd_per_m),
            usd(self.settings.cached_input_micro_usd_per_m),
        )
    }
}

/// A gated provider ready for one use-case's call.
pub(crate) struct Connected {
    /// The provider behind the owner's consent and budget gate; give it to
    /// `run_structured`.
    pub port: PolicyLlm<Transport>,
    /// The owner the gate checks (`StructuredRequest::owner_id`): the
    /// decomposition names it; 말로 적기 takes it from its prepared request.
    pub owner_id: String,
    /// The host: the provider id a run records (`RunStart::provider`).
    pub provider: String,
    /// The model the requests name.
    pub model: String,
}

impl std::fmt::Debug for Connected {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Connected")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

/// Where an AI task pressed now goes (PHASE8-PLAN §2.5): this device's own
/// AI 도우미 outside a Rhythm 계정 (or ChatGPT connected here), elsewhere in
/// the account inside one.
pub(crate) enum Route {
    /// This device calls its provider: its address and key outside a
    /// Rhythm 계정, or its ChatGPT.
    Here(Box<Connected>),
    /// Another place runs it as an `ai_job`.
    Job(Away),
    /// Nothing is sent; the use-case stays manual.
    Manual(Manual),
}

/// Who runs a task handed over as an `ai_job`, and the provider it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Away {
    /// The account's server core with the operator's key (U43), or a device
    /// of the account with ChatGPT connected (B37).
    pub executor: Executor,
    /// What the owner's consent names and the handed run records: the
    /// server AI's host, or `chatgpt`.
    pub provider: String,
}

impl Route {
    /// As [`Assistant::connect`] answers: the provider here, or why not.
    /// A task another place runs is no provider of this device's.
    pub(crate) fn here(self) -> Result<Connected, Manual> {
        match self {
            Self::Here(connected) => Ok(*connected),
            Self::Job(_) => Err(Manual::Unavailable),
            Self::Manual(manual) => Err(manual),
        }
    }
}

/// The AI 도우미 service, one per process (`AppState::assistant`).
pub(crate) struct Assistant {
    keys: KeyVault,
    /// ChatGPT 연결 on this device (B37).
    chatgpt: Arc<chatgpt::Chatgpt>,
    runs: Arc<Runs>,
    client: reqwest::Client,
    timer: Arc<TokioTimer>,
    options: TransportOptions,
    /// This process's secret for the OpenCode session header (the
    /// reference's default: random per process, never stored).
    session_secret: Arc<[u8; 32]>,
    /// Serializes changes of the address, the key and the consent, so a key
    /// is always saved under the origin the settings name.
    changes: tokio::sync::Mutex<()>,
    /// How this device reaches its Rhythm 계정's server: device sync
    /// (`Core::with_link` ties it), for the tasks the server runs (B36).
    reach: OnceLock<Weak<dyn jobs::Reach>>,
    /// Tests send to a plain-HTTP server on this machine.
    #[cfg(test)]
    local: Option<Endpoint>,
}

impl Assistant {
    /// The service with its keys in `keys` (the OS credential store in the
    /// app) and the HTTPS-only client. `runs` is the extension registry's,
    /// so turning `assistant` or `planner` off cancels what runs here.
    pub(crate) fn with_keys(
        runs: Arc<Runs>,
        keys: KeyVault,
        chatgpt: chatgpt::vault::Vault,
    ) -> Result<Self, String> {
        let client = transport::client()?;
        Ok(Self {
            keys,
            chatgpt: Arc::new(chatgpt::Chatgpt::new(
                chatgpt,
                chatgpt::Endpoints::openai(),
                client.clone(),
            )),
            runs,
            client,
            timer: Arc::new(TokioTimer::new()),
            options: TransportOptions::default(),
            session_secret: Arc::new(session_secret()?),
            changes: tokio::sync::Mutex::new(()),
            reach: OnceLock::new(),
            #[cfg(test)]
            local: None,
        })
    }

    /// A service with keys in memory that sends to `local` (when given)
    /// instead of the saved address.
    #[cfg(test)]
    pub(crate) fn for_tests(
        runs: Arc<Runs>,
        local: Option<Endpoint>,
        options: TransportOptions,
    ) -> Self {
        Self {
            keys: KeyVault::memory(),
            chatgpt: Arc::new(chatgpt::Chatgpt::new(
                chatgpt::vault::Vault::memory(),
                chatgpt::Endpoints::local("http://127.0.0.1:9"),
                transport::local_client(),
            )),
            runs,
            client: transport::local_client(),
            timer: Arc::new(TokioTimer::new()),
            options,
            session_secret: Arc::new(session_secret().unwrap()),
            changes: tokio::sync::Mutex::new(()),
            reach: OnceLock::new(),
            local,
        }
    }

    /// Ties the service to the way this device reaches its account's
    /// server: device sync. Once; later calls are ignored.
    pub(crate) fn attach_reach(&self, reach: Weak<dyn jobs::Reach>) {
        let _ = self.reach.set(reach);
    }

    /// How this device reaches its account's server, while it can.
    pub(crate) fn reach(&self) -> Option<Arc<dyn jobs::Reach>> {
        self.reach.get().and_then(Weak::upgrade)
    }

    pub(crate) fn runs(&self) -> &Arc<Runs> {
        &self.runs
    }

    /// ChatGPT 연결 on this device.
    pub(crate) fn chatgpt(&self) -> &Arc<chatgpt::Chatgpt> {
        &self.chatgpt
    }

    /// Points ChatGPT at a fake OpenAI (`chatgpt::testing`).
    #[cfg(test)]
    pub(crate) fn with_chatgpt(mut self, chatgpt: chatgpt::Chatgpt) -> Self {
        self.chatgpt = Arc::new(chatgpt);
        self
    }

    /// The OpenCode session header's secret, for tests that recompute it.
    #[cfg(test)]
    pub(crate) fn session_secret(&self) -> &[u8; 32] {
        &self.session_secret
    }

    pub(crate) fn keys(&self) -> &KeyVault {
        &self.keys
    }

    pub(crate) fn timer(&self) -> &dyn Timer {
        self.timer.as_ref()
    }

    /// `run_structured`'s options for a registered run: this runtime's timer,
    /// the ticket's signal and the bound of the whole call.
    pub(crate) fn run_options<'a>(
        &'a self,
        ticket: &'a RunTicket,
        total_timeout_ms: u64,
    ) -> RunOptions<'a> {
        RunOptions {
            signal: Some(ticket.signal()),
            total_timeout_ms: Some(total_timeout_ms),
            ..RunOptions::new(self.timer())
        }
    }

    /// The gated provider when AI may be used now, else why the use-case
    /// stays manual. Reads the store in one short lock and the key outside
    /// it; sends nothing.
    pub(crate) fn connect(&self, store: &Arc<Mutex<Store>>) -> Result<Connected, Manual> {
        let facts = {
            let store = store.lock().map_err(|_| Manual::Unavailable)?;
            Facts::read(&store).map_err(|error| {
                eprintln!("Assistant: 설정을 읽지 못했습니다 {}", error.len());
                Manual::Unavailable
            })?
        };
        if facts.device_provider == Provider::Chatgpt {
            return self.connect_chatgpt(store, &facts);
        }
        if let Some(blocked) = facts.blocked_before_key() {
            return Err(blocked);
        }
        let endpoint = facts.endpoint().ok_or(Manual::NoAddress)?;
        if !self.keys.available() {
            return Err(Manual::NoKeyStore);
        }
        // Only the key of the address's own origin is ever read.
        let key = self
            .keys
            .load(endpoint.origin())
            .map_err(|_| Manual::Unavailable)?
            .ok_or(Manual::NoKey)?;
        if let Some(blocked) = facts.blocked_after_key(&endpoint) {
            return Err(blocked);
        }
        let pricing = facts.pricing().ok_or(Manual::Unavailable)?;
        let host = endpoint.host().to_owned();
        // The saved address decides, also when tests send elsewhere.
        let session_secret = is_opencode_host(&host).then(|| Arc::clone(&self.session_secret));
        #[cfg(test)]
        let endpoint = self.local.clone().unwrap_or(endpoint);
        let timer: Arc<dyn Timer> = self.timer.clone();
        let transport = HttpLlm::new(
            self.client.clone(),
            &endpoint,
            &facts.settings.model,
            facts.settings.reasoning_effort,
            pricing,
            key,
            session_secret,
            Arc::clone(&timer),
            self.options,
        );
        Ok(Connected {
            port: PolicyLlm::new(
                Transport::Http(transport),
                // The gate checks the consent against this host at every
                // attempt, and names it on every answer.
                PolicyOptions::new(host.clone(), pricing),
                Arc::new(StoreAccess::new(Arc::clone(store))),
                Arc::new(StoreLedger::new(Arc::clone(store))),
                timer,
            ),
            owner_id: facts.owner.id.to_string(),
            provider: host,
            model: facts.settings.model,
        })
    }
}

/// The gate's view of the owner for a ChatGPT call: the owner's consent
/// and windows as they are, and no budget limit (the person's ChatGPT plan
/// pays, and its usage is ChatGPT's to limit). The spend is still reserved
/// and settled at no cost, so `llm_spend` records the tokens.
struct PlanAccess(StoreAccess);

impl ohmydate_llm::AccessSource for PlanAccess {
    fn access(&self, owner_id: &str) -> Option<ohmydate_llm::OwnerAccess> {
        self.0
            .access(owner_id)
            .map(|access| ohmydate_llm::OwnerAccess {
                budget: ohmydate_llm::SavedBudget::Saved(ohmydate_llm::BudgetLimits {
                    daily_micro_usd: i64::MAX,
                    monthly_micro_usd: i64::MAX,
                }),
                ..access
            })
    }
}

impl Assistant {
    /// Why this device's ChatGPT cannot run a task now, before consent:
    /// the extensions, a credential store, a sign-in with plan usage and a
    /// model.
    fn chatgpt_blocked(&self, facts: &Facts) -> Option<Manual> {
        if !facts.assistant_on {
            return Some(Manual::ExtensionOff);
        }
        if !facts.planner_on {
            return Some(Manual::PlannerOff);
        }
        let state = self.chatgpt.state();
        if !state.available {
            return Some(Manual::NoKeyStore);
        }
        if !state.connected {
            return Some(Manual::ChatgptNotConnected);
        }
        if !state.plan_usage {
            return Some(Manual::ChatgptPlanOff);
        }
        if state.model.is_none() {
            return Some(Manual::NoModel);
        }
        None
    }

    /// The gated ChatGPT provider of this device: signed in with plan
    /// usage, a model picked and the owner's consent for `chatgpt`. No
    /// budget limit, no cost (the spend records the tokens). Sends nothing.
    pub(crate) fn connect_chatgpt(
        &self,
        store: &Arc<Mutex<Store>>,
        facts: &Facts,
    ) -> Result<Connected, Manual> {
        if let Some(blocked) = self.chatgpt_blocked(facts) {
            return Err(blocked);
        }
        let model = self.chatgpt.ready_model().ok_or(Manual::NoModel)?;
        if !facts.consented(chatgpt::PROVIDER) {
            return Err(Manual::NoConsent);
        }
        let pricing = Pricing::new(0.0, 0.0, 0.0).ok_or(Manual::Unavailable)?;
        let timer: Arc<dyn Timer> = self.timer.clone();
        let port = chatgpt::responses::ChatgptLlm::new(
            Arc::clone(&self.chatgpt),
            &model,
            Arc::clone(&timer),
            self.options,
        );
        Ok(Connected {
            port: PolicyLlm::new(
                Transport::Chatgpt(port),
                PolicyOptions::new(chatgpt::PROVIDER.to_owned(), pricing),
                Arc::new(PlanAccess(StoreAccess::new(Arc::clone(store)))),
                Arc::new(StoreLedger::new(Arc::clone(store))),
                timer,
            ),
            owner_id: facts.owner.id.to_string(),
            provider: chatgpt::PROVIDER.to_owned(),
            model,
        })
    }

    /// The gated ChatGPT provider for a task (or job) run here, reading the
    /// store in one short lock.
    pub(crate) fn connect_chatgpt_now(
        &self,
        store: &Arc<Mutex<Store>>,
    ) -> Result<Connected, Manual> {
        let facts = {
            let store = store.lock().map_err(|_| Manual::Unavailable)?;
            Facts::read(&store).map_err(|_| Manual::Unavailable)?
        };
        self.connect_chatgpt(store, &facts)
    }

    /// Where an AI task pressed now goes. Outside a Rhythm 계정 it is
    /// [`Assistant::connect`], unchanged (ChatGPT connected here, with the
    /// provider `chatgpt`). Inside one, with the provider `api_key`, the
    /// account's server runs it (DECISIONS U43): the `assistant` and
    /// `planner` extensions must be on, device sync on, the server must say
    /// it holds an AI key, and the owner must have consented to that AI's
    /// host; there is no budget limit on the server's key. With the provider
    /// `chatgpt`, this device runs it when ChatGPT is connected here, and
    /// otherwise hands it to a device of the account where it is (U42), as
    /// long as sync is on and the server answers. When this device does not
    /// know yet whether the server answers or holds a key, one sync round
    /// asks.
    pub(crate) async fn route(&self, store: &Arc<Mutex<Store>>) -> Route {
        let Some(reach) = self.reach() else {
            return self.here(store);
        };
        let Some(account) = reach.account() else {
            return self.here(store);
        };
        let asks_server = !matches!(self.account_provider(store), Some(Provider::Chatgpt));
        if account.sync_on
            && (account.reachable != Some(true)
                || (asks_server && account.ai == jobs::Known::NotAsked))
        {
            reach.round().await;
        }
        match reach.account() {
            Some(account) => self.through(store, &account),
            None => self.here(store),
        }
    }

    /// The account's provider, if the store answers.
    fn account_provider(&self, store: &Arc<Mutex<Store>>) -> Option<Provider> {
        store.lock().ok()?.server_ai_provider().ok()
    }

    /// Whether 계획 세우기 starts as an AI interview now, as the provider it
    /// names (nothing is sent at the start): [`Assistant::route`] without
    /// asking the server, so a server this device has not heard from yet
    /// counts as one that runs it; the step that needs the AI asks.
    pub(crate) fn session_provider(&self, store: &Arc<Mutex<Store>>) -> Option<String> {
        let account = self.reach().and_then(|reach| reach.account());
        match account {
            None => self.connect(store).ok().map(|connected| connected.provider),
            Some(account) => {
                let hopeful = jobs::Account {
                    reachable: Some(true),
                    ..account.clone()
                };
                match (self.through(store, &hopeful), account.ai) {
                    (Route::Here(connected), _) => Some(connected.provider),
                    (Route::Job(away), _) => Some(away.provider),
                    (Route::Manual(Manual::ServerOffline), jobs::Known::NotAsked) => {
                        Some(jobs::SERVER_PROVIDER.to_owned())
                    }
                    _ => None,
                }
            }
        }
    }

    /// This device's Rhythm 계정 as AI needs it; none outside one.
    pub(crate) fn account(&self) -> Option<jobs::Account> {
        self.reach().and_then(|reach| reach.account())
    }

    /// Where a task would go now inside the Rhythm 계정 `account`, from what
    /// device sync knows (no request).
    pub(crate) fn route_in(&self, store: &Arc<Mutex<Store>>, account: &jobs::Account) -> Route {
        self.through(store, account)
    }

    fn here(&self, store: &Arc<Mutex<Store>>) -> Route {
        match self.connect(store) {
            Ok(connected) => Route::Here(Box::new(connected)),
            Err(manual) => Route::Manual(manual),
        }
    }

    /// The route inside a Rhythm 계정, from what device sync knows now.
    fn through(&self, store: &Arc<Mutex<Store>>, account: &jobs::Account) -> Route {
        let facts = match store.lock() {
            Ok(store) => Facts::read(&store),
            Err(_) => return Route::Manual(Manual::Unavailable),
        };
        let Ok(facts) = facts else {
            return Route::Manual(Manual::Unavailable);
        };
        if !facts.assistant_on {
            return Route::Manual(Manual::ExtensionOff);
        }
        if !facts.planner_on {
            return Route::Manual(Manual::PlannerOff);
        }
        if facts.account_provider == Provider::Chatgpt {
            return self.through_chatgpt(store, &facts, account);
        }
        if !account.sync_on {
            return Route::Manual(Manual::SyncOff);
        }
        let ai = match (&account.ai, account.reachable) {
            (jobs::Known::Absent, _) => return Route::Manual(Manual::ServerNoAi),
            (jobs::Known::Present(ai), Some(true)) => ai.clone(),
            _ => return Route::Manual(Manual::ServerOffline),
        };
        if facts.consented(&ai.host) {
            Route::Job(Away {
                executor: Executor::Server,
                provider: ai.host,
            })
        } else {
            Route::Manual(Manual::NoConsent)
        }
    }

    /// ChatGPT inside a Rhythm 계정: here when it is connected here, else a
    /// job for a device of the account where it is.
    fn through_chatgpt(
        &self,
        store: &Arc<Mutex<Store>>,
        facts: &Facts,
        account: &jobs::Account,
    ) -> Route {
        match self.connect_chatgpt(store, facts) {
            Ok(connected) => return Route::Here(Box::new(connected)),
            // Connected here but not usable (no plan usage, no model): it
            // says why rather than handing the task to another device.
            Err(manual @ (Manual::ChatgptPlanOff | Manual::NoModel | Manual::NoConsent)) => {
                return Route::Manual(manual)
            }
            Err(_) => {}
        }
        if !account.sync_on {
            return Route::Manual(Manual::SyncOff);
        }
        if account.reachable != Some(true) {
            return Route::Manual(Manual::ServerOffline);
        }
        if facts.consented(chatgpt::PROVIDER) {
            Route::Job(Away {
                executor: Executor::Chatgpt,
                provider: chatgpt::PROVIDER.to_owned(),
            })
        } else {
            Route::Manual(Manual::NoConsent)
        }
    }
}

/// 32 random bytes from the OS for the OpenCode session header's secret.
fn session_secret() -> Result<[u8; 32], String> {
    let mut secret = [0_u8; 32];
    getrandom::fill(&mut secret).map_err(|error| error.to_string())?;
    Ok(secret)
}

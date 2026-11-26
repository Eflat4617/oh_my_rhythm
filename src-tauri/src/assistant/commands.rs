//! The `assistant_*` commands (PHASE3-PLAN §2.2, B10): 설정 › AI 도우미's
//! status, address and model and prices, key, consent, budget and spend, and
//! the 공지에서 요건 읽기 switch (PHASE4-PLAN §2.6, B18). Each
//! awaits the operation gate, takes the store lock only for short reads and
//! writes, and reads or writes the credential store outside it. Changes are
//! refused while the `assistant` extension is off, except forgetting the
//! key. None of them sends anything over the network; AI calls are the
//! use-cases' (`Assistant::connect`).
use std::sync::{Arc, Mutex, MutexGuard};

use ohmydate_app::settings::{self, BudgetPatch, LlmPatch, SettingsPatch};
use ohmydate_app::{spend, AppError, Unit};
use ohmydate_domain::{LlmConsent, LlmSettings, Owner};
use ohmydate_llm::{ReasoningEffort, DEFAULT_BUDGET};

use super::error::AssistantError;
use super::keys::ApiKey;
use super::model::{
    usd, AssistantBudget, AssistantBudgetInput, AssistantConsent, AssistantPrices, AssistantServer,
    AssistantSettingsInput, AssistantSpend, AssistantStatus,
};
use super::runs::NOTICE_READ_PREFIX;
use super::{chatgpt, jobs, AbortCause, Assistant, Facts, Manual, Route};
use crate::storage::assistant::Provider;
use crate::storage::Store;
#[cfg(feature = "app")]
use crate::AppState;
use crate::{extensions, Core};

type Shared = Arc<Mutex<Store>>;

const NO_ADDRESS: &str = "먼저 주소를 저장해 주세요.";
const NO_KEY_STORE: &str = "이 기기에는 API 키를 둘 운영체제 보안 저장소가 없습니다.";
const KEY_NOT_SAVED: &str = "API 키를 운영체제 보안 저장소에 저장하지 못했습니다.";
const KEY_NOT_DELETED: &str = "API 키를 운영체제 보안 저장소에서 지우지 못했습니다.";
const OLD_KEY_NOT_DELETED: &str =
    "이전 주소의 API 키를 보안 저장소에서 지우지 못해 주소를 바꾸지 않았습니다. 다시 시도해 주세요.";
const HOST_CHANGED: &str = "그사이 주소가 바뀌었습니다. 받는 곳을 다시 확인해 주세요.";
const SERVER_AI_UNKNOWN: &str =
    "계정 서버의 AI를 아직 확인하지 못했습니다. 기기 동기화가 서버에 닿은 뒤 다시 시도해 주세요.";

pub(crate) fn locked(store: &Shared) -> Result<MutexGuard<'_, Store>, AssistantError> {
    store
        .lock()
        .map_err(|_| AssistantError::internal("로컬 저장소에 접근할 수 없습니다."))
}

pub(crate) fn writable(store: &Store) -> Result<(), AssistantError> {
    if store
        .enabled(extensions::ASSISTANT)
        .map_err(AssistantError::storage)?
    {
        Ok(())
    } else {
        Err(AssistantError::disabled())
    }
}

fn budget_of(owner: &Owner) -> AssistantBudget {
    match owner.llm.budget {
        Some(budget) => AssistantBudget {
            daily_usd: budget.daily.usd(),
            monthly_usd: budget.monthly.usd(),
            saved: true,
        },
        None => AssistantBudget {
            daily_usd: usd(DEFAULT_BUDGET.daily_micro_usd),
            monthly_usd: usd(DEFAULT_BUDGET.monthly_micro_usd),
            saved: false,
        },
    }
}

fn spend_of(store: &Store, owner: &Owner) -> Result<AssistantSpend, AssistantError> {
    let (totals, (chatgpt_day_tokens, chatgpt_month_tokens)) = store
        .planner_read(|unit| {
            let window = spend::window(unit)?;
            Ok((
                spend::totals(unit, &window)?,
                spend::provider_tokens(unit, &window, chatgpt::PROVIDER)?,
            ))
        })
        .map_err(AssistantError::planner)?;
    let budget = budget_of(owner);
    Ok(AssistantSpend {
        day_usd: usd(totals.day_micro_usd),
        month_usd: usd(totals.month_micro_usd),
        daily_limit_usd: budget.daily_usd,
        monthly_limit_usd: budget.monthly_usd,
        chatgpt_day_tokens,
        chatgpt_month_tokens,
    })
}

/// Everything 설정 › AI 도우미 shows. Never the key.
pub(crate) fn status(
    assistant: &Assistant,
    store: &Shared,
) -> Result<AssistantStatus, AssistantError> {
    let (facts, spend) = {
        let store = locked(store)?;
        let facts = Facts::read(&store).map_err(AssistantError::storage)?;
        let spend = spend_of(&store, &facts.owner)?;
        (facts, spend)
    };
    let endpoint = facts.endpoint();
    let key_storage = assistant.keys().available();
    let key_saved = match (&endpoint, key_storage) {
        (Some(endpoint), true) => assistant.keys().saved(endpoint.origin()).ok(),
        _ => Some(false),
    };
    let blocked = match key_saved {
        Some(saved) => facts.blocked(key_storage, saved),
        None => Some(Manual::Unavailable),
    };
    // Ready means a use-case would get the gated provider now: build it as
    // one would (it reads the key, sends nothing).
    let account = assistant.account();
    let provider = facts.provider(account.is_some());
    let blocked = match (&account, blocked) {
        // In a Rhythm 계정 the server (B36) or a device with ChatGPT (B37)
        // runs it: what device sync knows.
        (Some(account), _) => match assistant.route_in(store, account) {
            Route::Manual(manual) => Some(manual),
            Route::Here(_) | Route::Job(_) => None,
        },
        (None, None) => assistant.connect(store).err(),
        (None, _) if provider == Provider::Chatgpt => assistant.connect(store).err(),
        (None, blocked) => blocked,
    };
    let chatgpt_state = assistant.chatgpt().state();
    let server = account.as_ref().and_then(|account| match &account.ai {
        jobs::Known::Present(ai) => Some(AssistantServer {
            host: ai.host.clone(),
            model: ai.model.clone(),
        }),
        _ => None,
    });
    let host = match (&account, &server) {
        _ if provider == Provider::Chatgpt => Some(chatgpt::PROVIDER.to_owned()),
        (Some(_), server) => server.as_ref().map(|server| server.host.clone()),
        (None, _) => endpoint.as_ref().map(|endpoint| endpoint.host().to_owned()),
    };
    let executor = match (&account, provider) {
        (None, _) => "device",
        (Some(_), Provider::ApiKey) => "server",
        (Some(_), Provider::Chatgpt) if chatgpt_state.connected => "device",
        (Some(_), Provider::Chatgpt) => "chatgpt",
    };
    let settings = &facts.settings;
    Ok(AssistantStatus {
        base_url: endpoint
            .as_ref()
            .map(|endpoint| endpoint.base_url().to_owned()),
        host,
        model: settings.model.clone(),
        reasoning_effort: settings.reasoning_effort.map(ReasoningEffort::as_str),
        prices: AssistantPrices {
            input_usd_per_m: usd(settings.input_micro_usd_per_m),
            output_usd_per_m: usd(settings.output_micro_usd_per_m),
            cached_input_usd_per_m: usd(settings.cached_input_micro_usd_per_m),
        },
        key_saved: key_saved.unwrap_or(false),
        key_storage,
        consent: facts
            .owner
            .llm
            .consent
            .as_ref()
            .map(|consent| AssistantConsent {
                granted: consent.granted,
                host: consent.provider.clone(),
                at: consent.at.to_rfc3339(),
            }),
        budget: budget_of(&facts.owner),
        spend,
        ready: blocked.is_none(),
        blocked: blocked.map(Manual::as_str),
        notice_requirements: facts.notice_requirements,
        executor,
        provider: provider.as_str(),
        chatgpt: chatgpt_state,
        server,
        account: account.is_some(),
    })
}

/// The estimated spend of the owner's day and month with its limits.
pub(crate) fn spend(store: &Shared) -> Result<AssistantSpend, AssistantError> {
    let store = locked(store)?;
    let owner = store
        .planner_read(settings::owner)
        .map_err(AssistantError::planner)?;
    spend_of(&store, &owner)
}

/// Saves the address, model, reasoning effort and prices. A new origin (or a cleared address)
/// first deletes the previous origin's key, so a key never outlives its
/// address, and stops the runs in flight; a new host needs a new consent.
pub(crate) async fn save_settings(
    assistant: &Assistant,
    store: &Shared,
    input: &AssistantSettingsInput,
) -> Result<AssistantStatus, AssistantError> {
    let (settings, endpoint) = input.to_settings()?;
    let _change = assistant.changes.lock().await;
    let previous = {
        let store = locked(store)?;
        writable(&store)?;
        Facts::read(&store).map_err(AssistantError::storage)?
    };
    let previous_origin = previous
        .endpoint()
        .map(|endpoint| endpoint.origin().to_owned());
    let origin = endpoint
        .as_ref()
        .map(|endpoint| endpoint.origin().to_owned());
    if previous_origin != origin {
        if let Some(previous_origin) = &previous_origin {
            if assistant.keys().available() {
                assistant
                    .keys()
                    .delete(previous_origin)
                    .map_err(|_| AssistantError::key_store(OLD_KEY_NOT_DELETED))?;
            }
        }
        assistant.runs().cancel_all(AbortCause::SettingsChanged);
    }
    {
        let store = locked(store)?;
        writable(&store)?;
        store
            .assistant_save_settings(&settings)
            .map_err(AssistantError::storage)?;
    }
    status(assistant, store)
}

/// Saves the key of the saved address's origin. The key is never returned.
pub(crate) async fn save_key(
    assistant: &Assistant,
    store: &Shared,
    key: &str,
) -> Result<AssistantStatus, AssistantError> {
    let key = ApiKey::parse(key).map_err(|message| AssistantError::field("key", message))?;
    let _change = assistant.changes.lock().await;
    let endpoint = {
        let store = locked(store)?;
        writable(&store)?;
        Facts::read(&store)
            .map_err(AssistantError::storage)?
            .endpoint()
            .ok_or_else(|| AssistantError::field("base_url", NO_ADDRESS))?
    };
    if !assistant.keys().available() {
        let reason = assistant.keys().closed_reason().unwrap_or(NO_KEY_STORE);
        return Err(AssistantError::key_store(reason));
    }
    assistant
        .keys()
        .save(endpoint.origin(), &key)
        .map_err(|_| AssistantError::key_store(KEY_NOT_SAVED))?;
    status(assistant, store)
}

/// Deletes the key of the saved address's origin and stops the runs in
/// flight. Works while the extension is off.
pub(crate) async fn forget_key(
    assistant: &Assistant,
    store: &Shared,
) -> Result<AssistantStatus, AssistantError> {
    let _change = assistant.changes.lock().await;
    let endpoint = {
        let store = locked(store)?;
        Facts::read(&store)
            .map_err(AssistantError::storage)?
            .endpoint()
    };
    if let Some(endpoint) = endpoint {
        if assistant.keys().available() {
            assistant
                .keys()
                .delete(endpoint.origin())
                .map_err(|_| AssistantError::key_store(KEY_NOT_DELETED))?;
        }
    }
    assistant.runs().cancel_all(AbortCause::SettingsChanged);
    status(assistant, store)
}

/// Records the owner's answer for `host`, the address's host the consent
/// dialog showed (a new version of the owner). The core's settings use-case
/// records its own provider name; the fork's consent names the host, so it is
/// written here.
fn record_consent(unit: &Unit<'_>, granted: bool, host: &str) -> Result<Owner, AppError> {
    let current = settings::owner(unit)?;
    let now = unit.clock.now();
    let updated = Owner {
        llm: LlmSettings {
            consent: Some(LlmConsent {
                granted,
                at: now,
                provider: host.to_owned(),
            }),
            budget: current.llm.budget,
        },
        version: current.version.next(),
        updated_at: now,
        ..current
    };
    ohmydate_store::owner::update(unit.connection, &updated)?;
    Ok(updated)
}

/// Grants or refuses consent for the saved address's host, which must be the
/// `host` the dialog showed. Refusing stops the runs in flight.
pub(crate) async fn set_consent(
    assistant: &Assistant,
    store: &Shared,
    granted: bool,
    host: &str,
) -> Result<AssistantStatus, AssistantError> {
    let _change = assistant.changes.lock().await;
    {
        // In a Rhythm 계정 consent names the server AI's host (B36); with
        // ChatGPT, `chatgpt` wherever it runs (B37).
        let account = assistant.account();
        let store = locked(store)?;
        writable(&store)?;
        let provider = if account.is_some() {
            store.server_ai_provider()
        } else {
            store.assistant_provider()
        }
        .map_err(AssistantError::storage)?;
        let named = match account {
            _ if provider == Provider::Chatgpt => chatgpt::PROVIDER.to_owned(),
            Some(account) => match account.ai {
                jobs::Known::Present(ai) => ai.host,
                _ => return Err(AssistantError::conflict(SERVER_AI_UNKNOWN)),
            },
            None => Facts::read(&store)
                .map_err(AssistantError::storage)?
                .endpoint()
                .ok_or_else(|| AssistantError::field("base_url", NO_ADDRESS))?
                .host()
                .to_owned(),
        };
        if named != host {
            return Err(AssistantError::conflict(HOST_CHANGED));
        }
        store
            .planner_write(|unit| record_consent(unit, granted, &named))
            .map_err(AssistantError::planner)?;
    }
    if !granted {
        assistant.runs().cancel_all(AbortCause::SettingsChanged);
    }
    status(assistant, store)
}

/// Turns "공지에서 요건 읽기" on or off. Off stops the notice reads in
/// flight (they end as stopped by changed settings); other runs go on.
pub(crate) fn save_notice_requirements(
    assistant: &Assistant,
    store: &Shared,
    enabled: bool,
) -> Result<AssistantStatus, AssistantError> {
    {
        let store = locked(store)?;
        writable(&store)?;
        store
            .assistant_save_notice_requirements(enabled)
            .map_err(AssistantError::storage)?;
    }
    if !enabled {
        assistant
            .runs()
            .cancel_prefixed(NOTICE_READ_PREFIX, AbortCause::SettingsChanged);
    }
    status(assistant, store)
}

/// Saves the owner's daily and monthly limits (0 turns AI off).
pub(crate) async fn save_budget(
    assistant: &Assistant,
    store: &Shared,
    input: &AssistantBudgetInput,
) -> Result<AssistantStatus, AssistantError> {
    input.check()?;
    {
        let store = locked(store)?;
        writable(&store)?;
        let patch = SettingsPatch {
            llm: Some(LlmPatch {
                consent_granted: None,
                budget: Some(BudgetPatch {
                    daily_usd: Some(input.daily_usd),
                    monthly_usd: Some(input.monthly_usd),
                }),
            }),
            ..SettingsPatch::default()
        };
        store
            .planner_write(|unit| {
                let owner = settings::owner(unit)?;
                settings::update(unit, &patch, owner.version)
            })
            .map_err(AssistantError::planner)?;
    }
    status(assistant, store)
}

pub(crate) async fn admitted(
    state: &Core,
) -> Result<crate::operation_gate::AdmissionLease, AssistantError> {
    state
        .operation_gate
        .shared()
        .await
        .map_err(AssistantError::internal)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_status(
    state: tauri::State<'_, AppState>,
) -> Result<AssistantStatus, AssistantError> {
    let _lease = admitted(&state).await?;
    status(&state.assistant, &state.store)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_spend(
    state: tauri::State<'_, AppState>,
) -> Result<AssistantSpend, AssistantError> {
    let _lease = admitted(&state).await?;
    spend(&state.store)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_save_settings(
    state: tauri::State<'_, AppState>,
    settings: AssistantSettingsInput,
) -> Result<AssistantStatus, AssistantError> {
    let _lease = admitted(&state).await?;
    save_settings(&state.assistant, &state.store, &settings).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_save_key(
    state: tauri::State<'_, AppState>,
    key: String,
) -> Result<AssistantStatus, AssistantError> {
    let _lease = admitted(&state).await?;
    save_key(&state.assistant, &state.store, &key).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_forget_key(
    state: tauri::State<'_, AppState>,
) -> Result<AssistantStatus, AssistantError> {
    let _lease = admitted(&state).await?;
    forget_key(&state.assistant, &state.store).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_set_consent(
    state: tauri::State<'_, AppState>,
    granted: bool,
    host: String,
) -> Result<AssistantStatus, AssistantError> {
    let _lease = admitted(&state).await?;
    set_consent(&state.assistant, &state.store, granted, &host).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_save_budget(
    state: tauri::State<'_, AppState>,
    budget: AssistantBudgetInput,
) -> Result<AssistantStatus, AssistantError> {
    let _lease = admitted(&state).await?;
    save_budget(&state.assistant, &state.store, &budget).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_save_notice_requirements(
    state: tauri::State<'_, AppState>,
    enabled: bool,
) -> Result<AssistantStatus, AssistantError> {
    let _lease = admitted(&state).await?;
    save_notice_requirements(&state.assistant, &state.store, enabled)
}

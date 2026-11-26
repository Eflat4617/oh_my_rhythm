//! The ChatGPT 연결 commands (PHASE8-PLAN §2.5, §2.8; B37) and the loop that
//! runs a Rhythm 계정's ChatGPT jobs on a device where ChatGPT is connected.
//! The screen is C35's: these are what it calls. Every answer is the AI
//! 도우미's status (never a token), but the model list's and 끊기's.
//!
//! - `assistant_chatgpt_connect` (**ChatGPT로 계속하기**): the sign-in in
//!   the system browser, up to five minutes; on success the AI 도우미's
//!   provider becomes `chatgpt` (the account's in a Rhythm 계정, this
//!   device's outside one). `another` registers another ChatGPT
//!   account (only while not signed in here).
//! - `assistant_chatgpt_cancel`: stops a sign-in that waits for the browser.
//! - `assistant_chatgpt_disconnect` (**끊기**): revokes and clears the tokens
//!   here; answers whether OpenAI confirmed the revocation.
//! - `assistant_chatgpt_models`: `/v1/models` for the picker (a request to
//!   `api.openai.com`, only when the person opens it).
//! - `assistant_chatgpt_select_model`: the model requests name.
//! - `assistant_save_provider`: `api_key` or `chatgpt`: the account's
//!   (`server_settings.ai_provider`, synced) in a Rhythm 계정, this device's
//!   (`assistant_settings.provider`, never sent) outside one.
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ohmydate_domain::ProblemCode;
use serde::Serialize;

use super::{AccessError, ChatgptModel, SignInError};
use crate::assistant::commands::{locked, status, writable};
use crate::assistant::error::AssistantError;
use crate::assistant::model::AssistantStatus;
use crate::assistant::{pass, AbortCause, Assistant, Facts};
use crate::storage::ai_jobs::Executor;
use crate::storage::assistant::Provider;
use crate::storage::Store;
#[cfg(feature = "app")]
use crate::AppState;
use crate::Core;

type Shared = Arc<Mutex<Store>>;

/// How often a device with ChatGPT connected looks for its account's jobs
/// (a round, then the jobs it may claim): a job another device queued
/// reaches it within this and a round.
pub(crate) const SERVE_EVERY: Duration = Duration::from_secs(20);

const NO_STORE: &str = "이 기기에는 ChatGPT 연결을 둘 운영체제 보안 저장소가 없습니다.";
const NOT_SAVED: &str = "ChatGPT 연결을 운영체제 보안 저장소에 저장하지 못했습니다.";
const NOT_CLEARED: &str = "ChatGPT 연결을 운영체제 보안 저장소에서 지우지 못했습니다.";
const PROVIDER_NAME: &str = "AI 공급자는 목록에 있는 값으로 골라 주세요.";
const MODEL_NAME: &str = "모델은 ChatGPT가 보여 준 목록에서 골라 주세요.";
const NOT_CONNECTED: &str = "이 기기에 ChatGPT가 연결되어 있지 않습니다. 다시 연결해 주세요.";
const UNREACHABLE: &str = "ChatGPT에 닿지 못했습니다. 잠시 뒤 다시 시도해 주세요.";

/// 끊기's answer.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ChatgptSignedOut {
    /// OpenAI confirmed the revocation. When not, the tokens are cleared
    /// here anyway and the person can disconnect the app in ChatGPT's
    /// settings.
    pub revoked: bool,
    pub status: AssistantStatus,
}

fn sign_in_error(error: SignInError) -> AssistantError {
    match error {
        SignInError::NoStore(reason) => AssistantError::key_store(reason.unwrap_or(NO_STORE)),
        SignInError::Store => AssistantError::key_store(NOT_SAVED),
        SignInError::Browser => AssistantError::internal("기본 브라우저를 열지 못했습니다."),
        SignInError::Cancelled => AssistantError::chatgpt(
            ProblemCode::IllegalTransition,
            "ChatGPT 연결을 멈췄습니다.",
        ),
        SignInError::TimedOut => AssistantError::chatgpt(
            ProblemCode::ProviderUnavailable,
            "브라우저에서 5분 안에 연결을 마치지 않아 멈췄습니다. 다시 시도해 주세요.",
        ),
        SignInError::Denied => AssistantError::chatgpt(
            ProblemCode::Forbidden,
            "ChatGPT에서 허용하지 않아 연결하지 않았습니다.",
        ),
        SignInError::Refused => AssistantError::chatgpt(
            ProblemCode::Unauthenticated,
            "ChatGPT 연결을 확인하지 못했습니다. 다시 시도해 주세요.",
        ),
        SignInError::Again => AssistantError::chatgpt(
            ProblemCode::Unauthenticated,
            "ChatGPT 연결이 만료되었습니다. 다시 시도해 주세요.",
        ),
        SignInError::OtherAccount => AssistantError::chatgpt(
            ProblemCode::Unauthenticated,
            "이 기기에 연결했던 ChatGPT 계정과 다른 계정입니다. 같은 계정으로 다시 시도하거나, 다른 계정으로 연결해 주세요.",
        ),
        SignInError::Unreachable => {
            AssistantError::chatgpt(ProblemCode::ProviderUnavailable, UNREACHABLE)
        }
        SignInError::Internal => AssistantError::internal("ChatGPT 연결을 시작하지 못했습니다."),
    }
}

fn access_error(error: AccessError) -> AssistantError {
    match error {
        AccessError::NotConnected => {
            AssistantError::chatgpt(ProblemCode::Unauthenticated, NOT_CONNECTED)
        }
        AccessError::Unreachable => {
            AssistantError::chatgpt(ProblemCode::ProviderUnavailable, UNREACHABLE)
        }
        AccessError::Failed => AssistantError::key_store(NOT_SAVED),
    }
}

/// Saves `provider`: the account's in a Rhythm 계정 (all its devices
/// follow), this device's outside one. A change stops the runs in flight
/// (their AI moved).
fn keep_provider(
    assistant: &Assistant,
    store: &Shared,
    provider: Provider,
) -> Result<(), AssistantError> {
    let in_account = assistant.account().is_some();
    let changed = {
        let store = locked(store)?;
        writable(&store)?;
        let before = if in_account {
            store.server_ai_provider()
        } else {
            store.assistant_provider()
        }
        .map_err(AssistantError::storage)?;
        if in_account {
            store.server_save_ai_provider(provider)
        } else {
            store.assistant_save_provider(provider)
        }
        .map_err(AssistantError::storage)?;
        before != provider
    };
    if changed {
        assistant.runs().cancel_all(AbortCause::SettingsChanged);
    }
    Ok(())
}

/// **ChatGPT로 계속하기**: signs in with `open` opening the system browser,
/// and makes ChatGPT the provider. Refused while the `assistant` extension
/// is off.
pub(crate) async fn connect<F, Fut>(
    assistant: &Assistant,
    store: &Shared,
    another: bool,
    open: F,
) -> Result<AssistantStatus, AssistantError>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    writable(&*locked(store)?)?;
    assistant
        .chatgpt()
        .sign_in(another, open)
        .await
        .map_err(sign_in_error)?;
    let _change = assistant.changes.lock().await;
    keep_provider(assistant, store, Provider::Chatgpt)?;
    status(assistant, store)
}

/// Stops a sign-in waiting for the browser.
pub(crate) fn cancel(assistant: &Assistant) {
    assistant.chatgpt().cancel_sign_in();
}

/// **끊기**: stops the runs in flight, revokes and clears the tokens here
/// (the provider stays: another device may have ChatGPT). Works while the
/// extension is off.
pub(crate) async fn disconnect(
    assistant: &Assistant,
    store: &Shared,
) -> Result<ChatgptSignedOut, AssistantError> {
    let _change = assistant.changes.lock().await;
    assistant.runs().cancel_all(AbortCause::SettingsChanged);
    let revoked = if assistant.chatgpt().available() {
        assistant
            .chatgpt()
            .sign_out()
            .await
            .map_err(|_| AssistantError::key_store(NOT_CLEARED))?
    } else {
        assistant.chatgpt().cancel_sign_in();
        true
    };
    Ok(ChatgptSignedOut {
        revoked,
        status: status(assistant, store)?,
    })
}

/// The models this device's ChatGPT account may use, for the picker.
pub(crate) async fn models(
    assistant: &Assistant,
    store: &Shared,
) -> Result<Vec<ChatgptModel>, AssistantError> {
    writable(&*locked(store)?)?;
    assistant.chatgpt().models().await.map_err(access_error)
}

/// Picks the model this device's requests name.
pub(crate) async fn select_model(
    assistant: &Assistant,
    store: &Shared,
    slug: &str,
) -> Result<AssistantStatus, AssistantError> {
    writable(&*locked(store)?)?;
    let slug = slug.trim();
    if !super::valid_slug(slug) {
        return Err(AssistantError::field("model", MODEL_NAME));
    }
    if !assistant.chatgpt().state().connected {
        return Err(AssistantError::chatgpt(
            ProblemCode::Unauthenticated,
            NOT_CONNECTED,
        ));
    }
    assistant
        .chatgpt()
        .select_model(slug)
        .await
        .map_err(|_| AssistantError::key_store(NOT_SAVED))?;
    status(assistant, store)
}

/// Saves the provider (`api_key` or `chatgpt`): the account's in a Rhythm
/// 계정, this device's outside one.
pub(crate) async fn save_provider(
    assistant: &Assistant,
    store: &Shared,
    provider: &str,
) -> Result<AssistantStatus, AssistantError> {
    let provider = Provider::parse(provider)
        .ok_or_else(|| AssistantError::field("provider", PROVIDER_NAME))?;
    let _change = assistant.changes.lock().await;
    keep_provider(assistant, store, provider)?;
    status(assistant, store)
}

/// Whether this device runs its Rhythm 계정's ChatGPT jobs now: logged in
/// with sync on, the provider `chatgpt`, and ChatGPT usable here.
///
/// The provider is read first: a device that never picked ChatGPT touches
/// neither credential store here.
pub(crate) fn serves(assistant: &Assistant, store: &Shared) -> bool {
    let facts = match store.lock() {
        Ok(store) => Facts::read(&store),
        Err(_) => return false,
    };
    let Ok(facts) = facts else {
        return false;
    };
    facts.account_provider == Provider::Chatgpt
        && assistant.connect_chatgpt(store, &facts).is_ok()
        && assistant.account().is_some_and(|account| account.sync_on)
}

/// One look: a round, then the ChatGPT jobs this device may claim.
/// Returns how many it ran.
pub(crate) async fn serve_once(core: &Core) -> Result<usize, String> {
    if !serves(&core.assistant, &core.store) {
        return Ok(0);
    }
    if let Some(reach) = core.assistant.reach() {
        reach.round().await;
    }
    if !pass::claimable(&core.store, Executor::Chatgpt) {
        return Ok(0);
    }
    let assistant = &core.assistant;
    pass::pass(core, Executor::Chatgpt, &|store| {
        assistant.connect_chatgpt_now(store)
    })
    .await
}

/// The loop of a device's ChatGPT jobs, until `shutdown`: nothing at all
/// outside a Rhythm 계정, with sync off, another provider or no ChatGPT
/// here.
pub(crate) async fn serve(core: Arc<Core>, shutdown: Arc<AtomicBool>) {
    loop {
        if shutdown.load(Ordering::Acquire) {
            return;
        }
        if let Err(error) = serve_once(&core).await {
            eprintln!("AI 작업: 로컬 저장소 오류: {error}");
        }
        tokio::time::sleep(SERVE_EVERY).await;
    }
}

/// Opens `url` in the system browser (Android's through the bridge).
#[cfg(feature = "app")]
async fn open_browser(url: String) -> Result<(), String> {
    #[cfg(target_os = "android")]
    return crate::files_android::open_url(&url).await;
    #[cfg(not(target_os = "android"))]
    tauri_plugin_opener::open_url(url, None::<&str>).map_err(|_| "browser".to_owned())
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_chatgpt_connect(
    state: tauri::State<'_, AppState>,
    another: Option<bool>,
) -> Result<AssistantStatus, AssistantError> {
    // No lease while the browser is open: a backup may run meanwhile; the
    // store is touched only in short locks.
    connect(
        &state.assistant,
        &state.store,
        another.unwrap_or(false),
        open_browser,
    )
    .await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_chatgpt_cancel(state: tauri::State<'_, AppState>) -> Result<(), String> {
    cancel(&state.assistant);
    Ok(())
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_chatgpt_disconnect(
    state: tauri::State<'_, AppState>,
) -> Result<ChatgptSignedOut, AssistantError> {
    let _lease = crate::assistant::commands::admitted(&state).await?;
    disconnect(&state.assistant, &state.store).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_chatgpt_models(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<ChatgptModel>, AssistantError> {
    let _lease = crate::assistant::commands::admitted(&state).await?;
    models(&state.assistant, &state.store).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_chatgpt_select_model(
    state: tauri::State<'_, AppState>,
    model: String,
) -> Result<AssistantStatus, AssistantError> {
    let _lease = crate::assistant::commands::admitted(&state).await?;
    select_model(&state.assistant, &state.store, &model).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn assistant_save_provider(
    state: tauri::State<'_, AppState>,
    provider: String,
) -> Result<AssistantStatus, AssistantError> {
    let _lease = crate::assistant::commands::admitted(&state).await?;
    save_provider(&state.assistant, &state.store, &provider).await
}

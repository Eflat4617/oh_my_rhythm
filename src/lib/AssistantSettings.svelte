<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { AssistantProvider, AssistantReasoningEffort, AssistantSpend, AssistantStatus, ChatgptModel, ChatgptSignedOut, PlatformCapabilities } from './types';
  import { confirmAction } from './confirm';
  import { plannerError, plannerErrorCode, plannerIssues } from './planner';
  import { blockedLine, blockedText, CHATGPT_USAGE_URL, consentedFor, originOf, providerName, tokensText, usdText } from './assistant';
  import AssistantConsentDialog from './AssistantConsentDialog.svelte';
  import Hint from './Hint.svelte';
  import { credentialStoreName, isLinux } from './platform';

  // 설정 › AI 도우미 (PHASE3-PLAN §2.2, task C14; DECISIONS U5, D24, D25): the one
  // OpenAI-compatible address with its model, reasoning effort (추론 강도, not
  // sent unless picked) and prices, the API key, the consent
  // for the address's host, the budget and the estimated spend. Nothing here
  // sends a request to the provider. The key goes to the OS credential store and
  // never comes back: its field empties once a save ends, whatever the outcome,
  // and the pane only says whether one is saved. Saving a new origin, or
  // clearing the address, deletes the saved key, so the pane asks first.
  // 공지에서 요건 읽기 (PHASE4-PLAN §2.6, on by default) lets a public notice's
  // 계획 세우기 read the notice with the AI; turning it off stops such a read.
  // The provider (PHASE8-PLAN §2.5, §2.8, task C35; DECISIONS U42, U43): the API
  // key above, or ChatGPT on this device (ChatGPT로 계속하기 opens the system
  // browser and waits up to five minutes; 끊기 revokes). In a Rhythm 계정 the
  // choice is the account's and every device follows it: 서버의 공용 키 (the
  // server runs the pressed tasks with the operator's key, no budget limit, so
  // the address, key and budget fields go) or ChatGPT (a device of the account
  // where it is connected runs them while it is open). ChatGPT's calls cost
  // nothing here; the pane shows their tokens and links ChatGPT's usage page.
  // Only 모델 바꾸기 asks OpenAI for something (the model list).
  let { desktop }: { desktop: boolean } = $props();

  // A number field reads undefined while it is empty or not a number.
  type Amount = number | null | undefined;
  // '' is 보내지 않음: the request carries no reasoning_effort.
  interface ConnectionForm { base_url: string; model: string; effort: AssistantReasoningEffort | ''; input: Amount; output: Amount; cached: Amount }
  const efforts = [['', '보내지 않음'], ['low', '낮음 (low)'], ['medium', '보통 (medium)'], ['high', '높음 (high)']] as const;
  interface BudgetForm { daily: Amount; monthly: Amount }
  const priceFields = [['input', 'input_usd_per_m', '입력 단가'], ['output', 'output_usd_per_m', '출력 단가'], ['cached', 'cached_input_usd_per_m', '캐시 입력 단가']] as const;
  const budgetFields = [['daily', 'daily_usd', '하루 예산'], ['monthly', 'monthly_usd', '한 달 예산']] as const;
  const isAmount = (value: Amount): value is number => typeof value === 'number' && Number.isFinite(value);

  let status = $state<AssistantStatus | null>(null);
  let loading = $state(true);
  let loadError = $state('');
  let busy = $state(false);
  let error = $state('');
  let feedback = $state('');
  // Field messages of the last refusal, by the command's issue path.
  let issues = $state<Record<string, string>>({});
  let connection = $state<ConnectionForm>({ base_url: '', model: '', effort: '', input: null, output: null, cached: null });
  let budget = $state<BudgetForm>({ daily: null, monthly: null });
  let key = $state('');
  let consenting = $state(false);
  let keyField = $state<HTMLInputElement>();
  // Why Linux's Secret Service cannot keep the key now (missing or locked).
  let storeReason = $state('');
  // ChatGPT: a sign-in this pane started waits for the browser; the model list once asked for.
  let connecting = $state(false);
  let models = $state<ChatgptModel[] | null>(null);
  let modelsBusy = $state(false);
  let pickedModel = $state('');
  let disposed = false;

  let saved = $derived(status ? connectionOf(status) : null);
  let connectionChanged = $derived(saved !== null && JSON.stringify({ ...connection, base_url: connection.base_url.trim(), model: connection.model.trim() }) !== JSON.stringify(saved));
  // The key and the consent belong to the saved address, so both wait for a changed one to be saved.
  let addressChanged = $derived(saved !== null && connection.base_url.trim() !== saved.base_url);
  let budgetChanged = $derived(status !== null && (budget.daily !== status.budget.daily_usd || budget.monthly !== status.budget.monthly_usd));
  let consented = $derived(status ? consentedFor(status) : false);
  let writable = $derived(status !== null && status.blocked !== 'extension_off');
  // Which fields apply: this device's own address, key and budget only outside a Rhythm 계정 with an API key.
  let own = $derived(status !== null && !status.account && status.provider === 'api_key');
  let onServer = $derived(status !== null && status.account && status.provider === 'api_key');
  let chatgpt = $derived(status !== null && status.provider === 'chatgpt');
  let signingIn = $derived(connecting || status?.chatgpt.signing_in === true);
  // The host as the pane names it: ChatGPT by its name.
  let shownHost = $derived(status?.host === 'chatgpt' ? 'ChatGPT' : status?.host ?? '');
  let stateLine = $derived.by(() => {
    if (!status) return '';
    if (!status.ready) return blockedLine(status);
    if (status.executor === 'server') return `버튼을 누를 때만 계정 서버가 실행합니다 · 받는 곳 ${status.host}`;
    if (status.executor === 'chatgpt') return '버튼을 누를 때만 보냅니다 · ChatGPT가 연결된 기기가 열려 있을 때 대신 실행합니다';
    if (chatgpt) return '버튼을 누를 때만 이 기기의 ChatGPT로 보냅니다';
    return `버튼을 누를 때만 보냅니다 · 받는 곳 ${status.host}`;
  });
  let keyLocked = $derived(!status || !writable || !status.key_storage || !status.base_url || addressChanged);
  let keyState = $derived.by(() => {
    if (!status) return '';
    if (!status.key_storage) return isLinux && storeReason ? storeReason : `${blockedText.no_key_store} 이 기기에서는 AI 도우미를 쓸 수 없습니다.`;
    if (!status.base_url) return '먼저 주소를 저장해 주세요.';
    if (addressChanged) return '바꾼 주소를 먼저 저장해 주세요.';
    return status.key_saved ? `저장됨 · ${status.host}에만 보냅니다` : '저장 안 됨';
  });
  let consentState = $derived.by(() => {
    if (!status) return '';
    if (!status.host) return onServer ? '계정 서버의 AI를 확인하면 동의할 수 있습니다.' : '먼저 주소를 저장해 주세요.';
    if (own && addressChanged) return '바꾼 주소를 먼저 저장해 주세요.';
    if (consented) return `${shownHost}에 보내는 것에 동의함`;
    if (status.consent?.granted) return `다른 곳(${status.consent.host === 'chatgpt' ? 'ChatGPT' : status.consent.host})에 한 동의입니다. ${shownHost}에는 다시 동의해야 합니다.`;
    return status.consent ? '동의를 철회함 · AI를 부르지 않습니다' : '아직 동의하지 않음 · AI를 부르지 않습니다';
  });

  onMount(() => {
    if (desktop) void load();
    else loading = false;
    if (desktop && isLinux) void invoke<PlatformCapabilities>('platform_capabilities').then((value) => { if (!disposed) storeReason = value.credentials?.reason ?? ''; }).catch(() => {});
    // AI runs elsewhere move the spend; read it again now and then and when the window comes back.
    const timer = window.setInterval(() => void refreshSpend(), 30_000);
    const onFocus = () => void refreshSpend();
    window.addEventListener('focus', onFocus);
    return () => { disposed = true; window.clearInterval(timer); window.removeEventListener('focus', onFocus); };
  });

  function connectionOf(value: AssistantStatus): ConnectionForm {
    return { base_url: value.base_url ?? '', model: value.model, effort: value.reasoning_effort ?? '', input: value.prices.input_usd_per_m, output: value.prices.output_usd_per_m, cached: value.prices.cached_input_usd_per_m };
  }

  // Takes a status the backend returned. A form the user changed and did not just save keeps its edits.
  function apply(next: AssistantStatus, reset: { connection?: boolean; budget?: boolean } = {}) {
    const keepConnection = !reset.connection && connectionChanged;
    const keepBudget = !reset.budget && budgetChanged;
    status = next;
    if (!keepConnection) connection = connectionOf(next);
    if (!keepBudget) budget = { daily: next.budget.daily_usd, monthly: next.budget.monthly_usd };
  }

  async function load() {
    loading = true;
    loadError = '';
    try {
      const next = await invoke<AssistantStatus>('assistant_status');
      if (!disposed) apply(next, { connection: true, budget: true });
    } catch (reason) {
      if (!disposed) loadError = plannerError(reason);
    } finally {
      if (!disposed) loading = false;
    }
  }

  async function reread() {
    try {
      const next = await invoke<AssistantStatus>('assistant_status');
      if (!disposed) apply(next);
    } catch { /* the refusal already says what went wrong */ }
  }

  async function refreshSpend() {
    if (!desktop || !status || busy || disposed) return;
    try {
      const spend = await invoke<AssistantSpend>('assistant_spend');
      if (!disposed && status) status = { ...status, spend };
    } catch { /* the next read shows it */ }
  }

  // Runs one change. A refusal shows its field messages (or its message) and,
  // unless only the input was wrong, reads the state again keeping the edits.
  async function change(write: () => Promise<AssistantStatus>, done: (next: AssistantStatus) => string, reset: { connection?: boolean; budget?: boolean } = {}): Promise<boolean> {
    error = '';
    feedback = '';
    issues = {};
    try {
      const next = await write();
      if (disposed) return false;
      const message = done(next);
      apply(next, reset);
      feedback = message;
      return true;
    } catch (reason) {
      if (disposed) return false;
      const fields = plannerIssues(reason);
      issues = Object.fromEntries(fields.map((issue) => [issue.path, issue.message]));
      if (!fields.length) error = plannerError(reason);
      if (plannerErrorCode(reason) !== 'validation_failed') await reread();
      return false;
    }
  }

  async function saveConnection(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !status || !writable || !connectionChanged) return;
    error = '';
    feedback = '';
    issues = {};
    const local: Record<string, string> = {};
    for (const [field, path] of priceFields) {
      if (!isAmount(connection[field])) local[path] = '단가를 숫자로 적어 주세요.';
    }
    if (Object.keys(local).length) { issues = local; return; }
    busy = true;
    try {
      const before = status;
      const address = connection.base_url.trim();
      const previous = before.base_url ? originOf(before.base_url) : null;
      const next = address ? originOf(address) : null;
      // A key belongs to its origin: a new one, or none, deletes it (an address the backend refuses deletes nothing).
      if (before.key_saved && previous && (!address || (next !== null && next !== previous))) {
        const message = address
          ? `주소를 바꾸면 이 기기에 저장한 ${before.host}의 API 키를 지웁니다. 새 주소의 키를 다시 넣어야 합니다. 계속할까요?`
          : `주소를 지우면 이 기기에 저장한 ${before.host}의 API 키도 지웁니다. 계속할까요?`;
        let confirmed = false;
        try { confirmed = await confirmAction(message, address ? '주소 바꾸기' : '주소 지우기'); } catch { confirmed = false; }
        if (!confirmed || disposed) return;
      }
      await change(
        () => invoke<AssistantStatus>('assistant_save_settings', { settings: {
          base_url: address, model: connection.model.trim(), reasoning_effort: connection.effort || null,
          input_usd_per_m: connection.input, output_usd_per_m: connection.output, cached_input_usd_per_m: connection.cached,
        } }),
        (saved) => {
          const parts = [saved.base_url ? '주소와 모델, 단가를 저장했습니다.' : '주소를 지웠습니다.'];
          if (before.key_saved && !saved.key_saved) parts.push('이전 주소의 API 키를 지웠습니다.');
          if (consentedFor(before) && saved.host && !consentedFor(saved)) parts.push('새 주소로 보내려면 다시 동의해 주세요.');
          return parts.join(' ');
        },
        { connection: true },
      );
    } finally {
      if (!disposed) busy = false;
    }
  }

  async function saveKey(event: SubmitEvent) {
    event.preventDefault();
    if (busy || keyLocked || !key.trim()) return;
    busy = true;
    try {
      await change(() => invoke<AssistantStatus>('assistant_save_key', { key }), () => 'API 키를 운영체제 보안 저장소에 저장했습니다.');
    } finally {
      // The key never stays on screen, saved or not.
      key = '';
      if (!disposed) busy = false;
    }
  }

  async function forgetKey() {
    if (busy || !status?.key_saved) return;
    busy = true;
    try {
      const forgotten = await change(() => invoke<AssistantStatus>('assistant_forget_key'), () => 'API 키를 지웠습니다.');
      // The button goes with the key: focus moves to the field that takes a new one.
      if (forgotten) { await tick(); keyField?.focus(); }
    } finally {
      if (!disposed) busy = false;
    }
  }

  function consentAction() {
    if (busy || !status?.host || (own && addressChanged) || !writable) return;
    if (consented) void revoke();
    else { error = ''; feedback = ''; consenting = true; }
  }

  async function revoke() {
    const host = status?.host;
    if (!host) return;
    busy = true;
    try {
      await change(() => invoke<AssistantStatus>('assistant_set_consent', { granted: false, host }), () => '동의를 철회했습니다. AI를 부르지 않습니다.');
    } finally {
      if (!disposed) busy = false;
    }
  }

  async function consentClosed(outcome: { status?: AssistantStatus; error?: string } | null) {
    consenting = false;
    if (!outcome || disposed) return;
    if (outcome.status) {
      apply(outcome.status);
      feedback = `${outcome.status.host === 'chatgpt' ? 'ChatGPT' : outcome.status.host}에 보내는 것에 동의했습니다.`;
    } else if (outcome.error) {
      await reread();
      error = outcome.error;
    }
  }

  // One press saves the switch at once; a press while another change runs is ignored.
  async function toggleNoticeReading() {
    if (busy || !status || !writable) return;
    const enabled = !status.notice_requirements;
    busy = true;
    try {
      await change(
        () => invoke<AssistantStatus>('assistant_save_notice_requirements', { enabled }),
        (saved) => saved.notice_requirements ? '공지에서 요건 읽기를 켰습니다.' : '공지에서 요건 읽기를 껐습니다. 공지로 계획을 세울 때 AI에 보내지 않습니다.',
      );
    } finally {
      if (!disposed) busy = false;
    }
  }

  // 공급자: in a Rhythm 계정 the account's, which its other devices follow at their next round.
  async function chooseProvider(provider: AssistantProvider) {
    if (busy || signingIn || !status || !writable || status.provider === provider) return;
    busy = true;
    models = null;
    try {
      await change(
        () => invoke<AssistantStatus>('assistant_save_provider', { provider }),
        (saved) => saved.account ? `이 계정의 모든 기기가 ${providerName(saved)}로 AI를 씁니다.` : `이 기기는 ${providerName(saved)}로 AI를 씁니다.`,
      );
    } finally {
      if (!disposed) busy = false;
    }
  }

  // ChatGPT로 계속하기: the system browser signs in while this waits (up to five minutes); 취소 stops it.
  async function connectChatgpt(another = false) {
    if (busy || signingIn || !status || !writable) return;
    error = '';
    feedback = '';
    issues = {};
    connecting = true;
    try {
      const next = await invoke<AssistantStatus>('assistant_chatgpt_connect', another ? { another: true } : {});
      if (disposed) return;
      apply(next);
      models = null;
      const who = next.chatgpt.email ? ` (${next.chatgpt.email})` : '';
      feedback = next.chatgpt.plan_usage
        ? `ChatGPT를 연결했습니다${who}. 이제 AI 요청은 ChatGPT 요금제의 사용량으로 셉니다. 사용량은 ChatGPT 설정에서 확인하고 관리할 수 있습니다.`
        : `ChatGPT에 로그인했지만${who} 요금제 사용을 허용하지 않아 보내지 않습니다. ChatGPT로 계속하기를 다시 눌러 허용해 주세요.`;
    } catch (reason) {
      if (disposed) return;
      if (plannerErrorCode(reason) === 'illegal_transition') feedback = 'ChatGPT 연결을 취소했습니다.';
      else error = plannerError(reason);
      await reread();
    } finally {
      if (!disposed) connecting = false;
    }
  }

  async function cancelChatgpt() {
    try { await invoke('assistant_chatgpt_cancel'); } catch (reason) { if (!disposed) error = plannerError(reason); }
  }

  async function disconnectChatgpt() {
    if (busy || signingIn || !status?.chatgpt.connected) return;
    error = '';
    feedback = '';
    let confirmed = false;
    try {
      confirmed = await confirmAction('이 기기에서 ChatGPT 연결을 끊을까요? 이 기기에 둔 ChatGPT 로그인 정보를 지우고 OpenAI에 폐기를 요청합니다. 다시 쓰려면 ChatGPT로 계속하기를 눌러 로그인해야 합니다.', '연결 끊기');
    } catch { confirmed = false; }
    if (!confirmed || disposed) return;
    busy = true;
    try {
      const out = await invoke<ChatgptSignedOut>('assistant_chatgpt_disconnect');
      if (disposed) return;
      apply(out.status);
      models = null;
      feedback = out.revoked
        ? 'ChatGPT 연결을 끊었습니다.'
        : 'ChatGPT 연결을 끊었습니다. 원격 폐기를 확인하지 못했습니다. ChatGPT 설정에서 앱 연결을 끊을 수 있습니다.';
    } catch (reason) {
      if (disposed) return;
      error = plannerError(reason);
      await reread();
    } finally {
      if (!disposed) busy = false;
    }
  }

  // 모델 바꾸기 asks OpenAI for the account's models; nothing else in the pane sends a request.
  async function loadModels() {
    if (busy || modelsBusy || !status?.chatgpt.connected) return;
    error = '';
    feedback = '';
    modelsBusy = true;
    try {
      const list = await invoke<ChatgptModel[]>('assistant_chatgpt_models');
      if (disposed) return;
      models = list;
      pickedModel = list.some((model) => model.slug === status?.chatgpt.model) ? status?.chatgpt.model ?? '' : list[0]?.slug ?? '';
      if (!list.length) feedback = '이 ChatGPT 계정에서 고를 수 있는 모델이 없습니다.';
    } catch (reason) {
      if (!disposed) error = plannerError(reason);
    } finally {
      if (!disposed) modelsBusy = false;
    }
  }

  async function saveModel(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !models || !pickedModel) return;
    const model = pickedModel;
    const name = models.find((entry) => entry.slug === model)?.display_name || model;
    busy = true;
    try {
      const saved = await change(() => invoke<AssistantStatus>('assistant_chatgpt_select_model', { model }), () => `ChatGPT 모델을 바꿨습니다: ${name}`);
      if (saved) models = null;
    } finally {
      if (!disposed) busy = false;
    }
  }

  // ChatGPT's usage page in the system browser (the same command as a notice's 원문 보기).
  async function openUsage() {
    error = '';
    try { await invoke('archive_open_original', { url: CHATGPT_USAGE_URL }); }
    catch (reason) { if (!disposed) error = plannerError(reason); }
  }

  async function saveBudget(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !writable || !budgetChanged) return;
    error = '';
    feedback = '';
    issues = {};
    const local: Record<string, string> = {};
    for (const [field, path] of budgetFields) {
      if (!isAmount(budget[field])) local[path] = '예산을 숫자로 적어 주세요.';
    }
    if (Object.keys(local).length) { issues = local; return; }
    busy = true;
    try {
      await change(
        () => invoke<AssistantStatus>('assistant_save_budget', { budget: { daily_usd: budget.daily, monthly_usd: budget.monthly } }),
        (saved) => saved.blocked === 'budget_off' ? '예산을 저장했습니다. 0달러라 AI를 부르지 않습니다.' : '예산을 저장했습니다.',
        { budget: true },
      );
    } finally {
      if (!disposed) busy = false;
    }
  }
</script>

{#snippet issue(path: string)}
  {#if issues[path]}<span class="row-detail error-text" id={`assistant-${path}-issue`} role="alert">{issues[path]}</span>{/if}
{/snippet}

<div id="assistant-settings" class="assistant-settings" aria-busy={loading || busy}>
  {#if !desktop}
    <p class="muted">AI 도우미는 데스크톱 앱에서 설정할 수 있습니다.</p>
  {:else if loading}
    <p class="loading" role="status">AI 도우미 설정을 불러오는 중입니다…</p>
  {:else if loadError}
    <p class="archive-error" role="alert">{loadError}<button class="text-button" onclick={() => void load()}>다시 시도</button></p>
  {:else if status}
    {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
    <p class="archive-feedback" role="status" aria-live="polite">{feedback}</p>

    <div class="settings-group" role="group" aria-label="AI 도우미 상태">
      <div class="settings-row">
        <span class="row-label">AI 사용<Hint label="AI 사용">켜져 있으면 계획 세우기에서 단계를 나누거나 공지를 읽을 때, 말로 적기에서 읽을 때처럼 버튼을 누를 때만 {own ? '아래 주소로' : onServer ? '계정 서버에 맡겨' : 'ChatGPT로'} 보냅니다. 꺼져 있으면 아무것도 보내지 않고 직접 계획합니다.</Hint>
          <span class="row-detail" id="assistant-state-detail">{stateLine}</span></span>
        <span class="assistant-state" class:on={status.ready}>{status.ready ? '켜짐' : '꺼짐'}</span>
      </div>
    </div>

    <div class="settings-group-title"><h3 id="assistant-provider-title">공급자</h3><Hint label="공급자">{#if status.account}Rhythm 계정에서는 계정 서버가 운영자의 공용 키로 AI 작업을 실행하거나, 이 계정의 기기에 연결한 ChatGPT로 실행합니다. 고른 공급자는 이 계정의 모든 기기가 함께 씁니다.{:else}직접 넣은 OpenAI 호환 주소와 API 키로 보내거나, 이 기기에 연결한 ChatGPT 계정으로 보냅니다. 고른 공급자는 이 기기에만 적용됩니다.{/if}</Hint></div>
    <div class="settings-group" role="group" aria-labelledby="assistant-provider-title">
      <div class="settings-row">
        <span class="row-label">AI를 실행할 곳<span class="row-detail" id="assistant-provider-detail">{status.account ? '이 계정의 모든 기기가 따릅니다. 여기서 바꾸면 다른 기기도 바뀝니다.' : '이 기기에만 적용됩니다.'}</span></span>
        <div class="segmented" role="group" aria-label="공급자 고르기" aria-describedby="assistant-provider-detail">
          {#each [['api_key', status.account ? '서버의 공용 키' : 'API 키'], ['chatgpt', 'ChatGPT']] as const as [value, label] (value)}
            <button type="button" class:selected={status.provider === value} aria-pressed={status.provider === value} disabled={!writable || signingIn} onclick={() => void chooseProvider(value)}>{label}</button>
          {/each}
        </div>
      </div>
    </div>

    {#if own}
    <div class="settings-group-title"><h3 id="assistant-connection-title">연결</h3><Hint label="연결">OpenAI 호환 API의 기본 주소와 모델입니다. 요청은 주소 뒤에 /chat/completions를 붙인 곳으로 갑니다. https 주소만 쓸 수 있습니다. 추론 강도는 추론 모델이 답하기 전에 얼마나 생각할지 요청에 함께 보내는 값(reasoning_effort)입니다. 공급자가 받는 경우에만 고르고, 보내지 않음이면 요청에 넣지 않습니다. 주소를 바꾸면 이전 주소의 API 키를 이 기기에서 지우고, 받는 곳이 바뀌면 다시 동의해야 합니다. 단가는 예산을 셀 때 쓰는 100만 토큰당 가격(달러)이라 공급자의 가격표와 같게 적어 주세요.</Hint></div>
    <form id="assistant-connection" class="settings-group" aria-labelledby="assistant-connection-title" novalidate onsubmit={saveConnection}>
      <div class="settings-row">
        <span class="row-label"><label for="assistant-base-url">주소</label>{@render issue('base_url')}</span>
        <input id="assistant-base-url" class="assistant-text" type="url" inputmode="url" bind:value={connection.base_url} placeholder="https://api.deepseek.com" autocomplete="off" spellcheck="false" autocapitalize="off"
          readonly={busy} disabled={!writable} aria-invalid={Boolean(issues.base_url)} aria-describedby={issues.base_url ? 'assistant-base_url-issue' : undefined} />
      </div>
      <div class="settings-row">
        <span class="row-label"><label for="assistant-model">모델</label>{@render issue('model')}{#if !status.model && !issues.model}<span class="row-detail">공급자가 안내한 모델 이름을 적어 주세요.</span>{/if}</span>
        <input id="assistant-model" class="assistant-text" type="text" bind:value={connection.model} placeholder="모델 이름" maxlength="200" autocomplete="off" spellcheck="false" autocapitalize="off"
          readonly={busy} disabled={!writable} aria-invalid={Boolean(issues.model)} aria-describedby={issues.model ? 'assistant-model-issue' : undefined} />
      </div>
      <div class="settings-row">
        <span class="row-label"><label for="assistant-reasoning-effort">추론 강도</label>{@render issue('reasoning_effort')}</span>
        <select id="assistant-reasoning-effort" bind:value={connection.effort} disabled={!writable}
          aria-invalid={Boolean(issues.reasoning_effort)} aria-describedby={issues.reasoning_effort ? 'assistant-reasoning_effort-issue' : undefined}>
          {#each efforts as [value, label] (value)}<option {value}>{label}</option>{/each}
        </select>
      </div>
      {#each priceFields as [field, path, label] (field)}
        <div class="settings-row">
          <span class="row-label"><label for={`assistant-${field}-price`}>{label}</label>{@render issue(path)}</span>
          <span class="assistant-amount-field"><input id={`assistant-${field}-price`} type="number" inputmode="decimal" min="0" max="1000" step="any" bind:value={connection[field]}
            readonly={busy} disabled={!writable} aria-invalid={Boolean(issues[path])} aria-describedby={`assistant-${field}-unit${issues[path] ? ` assistant-${path}-issue` : ''}`} /><span class="assistant-unit" id={`assistant-${field}-unit`}>달러 / 100만 토큰</span></span>
        </div>
      {/each}
    </form>
    <div class="group-footer"><button class="button small" type="submit" form="assistant-connection" disabled={!writable} aria-disabled={!connectionChanged}>저장</button></div>

    <div class="settings-group assistant-key" role="group" aria-label="API 키">
      <div class="settings-row stacked">
        <span class="row-label">API 키<Hint label="API 키">키는 {credentialStoreName}에만 두고 Rhythm 데이터베이스, 백업, 로그에는 넣지 않습니다. 저장한 뒤에는 화면에 다시 보이지 않고, 저장한 주소로 보내는 요청에만 씁니다. 다른 기기에서는 따로 넣어야 합니다.</Hint><span class="row-detail" class:error-text={!status.key_storage} id="assistant-key-state">{keyState}</span>{@render issue('key')}</span>
        <form class="field-with-button" novalidate onsubmit={saveKey}>
          <input bind:this={keyField} id="assistant-key" aria-label="API 키" type="password" bind:value={key} placeholder={status.key_saved ? '새 키로 바꾸기' : 'API 키 붙여 넣기'}
            autocomplete="off" spellcheck="false" autocapitalize="off" readonly={busy} disabled={keyLocked} aria-describedby="assistant-key-state" aria-invalid={Boolean(issues.key)} />
          <button class="button secondary small" type="submit" disabled={keyLocked} aria-disabled={!key.trim()}>{status.key_saved ? '바꾸기' : '저장'}</button>
        </form>
        {#if status.key_saved}<div class="popover-actions"><button class="text-button danger" onclick={() => void forgetKey()}>API 키 지우기</button></div>{/if}
      </div>
    </div>

    {:else if onServer}
    <div class="settings-group-title"><h3 id="assistant-server-title">계정 서버</h3><Hint label="계정 서버">Rhythm 계정에서는 누른 AI 작업(단계 나누기, 말로 적기, 공지 요건 읽기)을 이 기기가 계정 서버에 맡기고, 서버가 운영자의 공용 키로 AI에 보낸 뒤 결과를 이 기기로 보냅니다. 이 기기에는 API 키를 두지 않고 하루 예산으로 막지 않습니다. 서버에 닿지 않는 동안에는 AI를 쓰지 않고 직접 계획합니다.</Hint></div>
    <div class="settings-group" role="group" aria-labelledby="assistant-server-title">
      <div class="settings-row">
        <span class="row-label">서버가 실행합니다<span class="row-detail" id="assistant-server-detail" class:error-text={!status.server}>{status.server ? `서버의 공용 키로 실행합니다 · 하루 한도 없음 · 모델 ${status.server.model} · 받는 곳 ${status.server.host}` : status.blocked === 'server_no_ai' || status.blocked === 'server_offline' || status.blocked === 'sync_off' ? blockedText[status.blocked] : '계정 서버의 AI를 아직 확인하지 못했습니다. 다음 동기화 때 확인합니다.'}</span></span>
      </div>
    </div>
    {:else if chatgpt}
    <div class="settings-group-title"><h3 id="assistant-chatgpt-title">ChatGPT</h3><Hint label="ChatGPT">ChatGPT 계정으로 로그인하면 AI 요청을 ChatGPT 요금제의 사용량으로 처리합니다. Rhythm은 요금을 받지 않습니다. 로그인 정보는 이 기기의 {credentialStoreName}에만 두고, 백업이나 기기 동기화로 옮겨 가지 않아 기기마다 따로 연결합니다.{#if status.account} Rhythm 계정에서는 ChatGPT가 연결된 기기가 열려 있는 동안 연결되지 않은 기기의 작업도 대신 실행합니다.{/if}</Hint></div>
    <div class="settings-group" role="group" aria-labelledby="assistant-chatgpt-title">
      {#if signingIn}
        <div class="settings-row" aria-live="polite">
          <span class="row-label">브라우저에서 로그인하는 중<span class="row-detail" id="assistant-chatgpt-signing">기본 브라우저에 열린 ChatGPT 로그인 창에서 로그인하고 Rhythm이 ChatGPT 요금제를 쓰도록 허용해 주세요. 마치면 여기로 돌아옵니다. 5분 안에 마치지 않으면 연결하지 않습니다.</span></span>
          <button type="button" class="button secondary small" aria-describedby="assistant-chatgpt-signing" onclick={() => void cancelChatgpt()}>취소</button>
        </div>
      {:else if !status.chatgpt.available}
        <div class="settings-row">
          <span class="row-label">ChatGPT 연결<span class="row-detail error-text" id="assistant-chatgpt-detail">{blockedLine({ blocked: 'no_key_store', provider: 'chatgpt' })}{status.account ? ' ChatGPT가 연결된 다른 기기가 열려 있을 때 대신 실행합니다.' : ''}</span></span>
        </div>
      {:else if !status.chatgpt.connected}
        <div class="settings-row">
          <span class="row-label">ChatGPT 연결<span class="row-detail" id="assistant-chatgpt-detail">{status.account ? '이 기기에는 연결되어 있지 않습니다. ChatGPT가 연결된 기기가 열려 있을 때 대신 실행합니다.' : '연결되어 있지 않습니다. ChatGPT 요금제를 쓰려면 ChatGPT 계정으로 로그인해 주세요.'}</span>{#if status.chatgpt.email}<span class="row-detail">지난번 계정: {status.chatgpt.email}</span>{/if}</span>
          <button type="button" class="button small chatgpt-continue" aria-describedby="assistant-chatgpt-detail" disabled={!writable || busy} onclick={() => void connectChatgpt()}>ChatGPT로 계속하기</button>
        </div>
        {#if status.chatgpt.email}<div class="popover-actions chatgpt-another"><button type="button" class="text-button" disabled={!writable || busy} onclick={() => void connectChatgpt(true)}>다른 ChatGPT 계정으로 계속하기</button></div>{/if}
      {:else}
        <div class="settings-row">
          <span class="row-label">연결된 계정<span class="row-detail" id="assistant-chatgpt-detail">{status.chatgpt.email ?? '이메일을 알 수 없는 계정'}</span>{#if !status.chatgpt.plan_usage}<span class="row-detail error-text" id="assistant-chatgpt-plan">{blockedText.chatgpt_plan_off}</span>{/if}</span>
          {#if !status.chatgpt.plan_usage}<button type="button" class="button small chatgpt-continue" aria-describedby="assistant-chatgpt-plan" disabled={!writable || busy} onclick={() => void connectChatgpt()}>ChatGPT로 계속하기</button>{/if}
          <button type="button" class="button secondary small" disabled={busy} onclick={() => void disconnectChatgpt()}>연결 끊기</button>
        </div>
        <div class="settings-row">
          <span class="row-label">모델<Hint label="ChatGPT 모델">바꾸기를 누를 때만 이 ChatGPT 계정에서 쓸 수 있는 모델 목록을 OpenAI에서 받아 옵니다. 고른 모델은 이 기기에만 둡니다.</Hint><span class="row-detail" id="assistant-chatgpt-model">{status.chatgpt.model ?? '아직 정하지 않음'}</span></span>
          {#if !models}<button type="button" class="button secondary small" aria-describedby="assistant-chatgpt-model" disabled={!writable || busy || modelsBusy} onclick={() => void loadModels()}>{modelsBusy ? '목록을 받는 중…' : '바꾸기'}</button>{/if}
        </div>
        {#if models?.length}
          <form class="settings-row chatgpt-models" novalidate onsubmit={saveModel}>
            <label class="row-label" for="assistant-chatgpt-models">고를 모델</label>
            <select id="assistant-chatgpt-models" bind:value={pickedModel} disabled={busy}>
              {#each models as model (model.slug)}<option value={model.slug}>{model.display_name || model.slug}</option>{/each}
            </select>
            <button type="submit" class="button small" disabled={busy}>저장</button>
            <button type="button" class="button secondary small" disabled={busy} onclick={() => models = null}>취소</button>
          </form>
        {/if}
      {/if}
      <div class="settings-row">
        <span class="row-label">사용량<span class="row-detail" id="assistant-chatgpt-usage">ChatGPT 요금제의 사용량으로 셉니다. Rhythm에서 쓴 양은 ChatGPT 설정에서 확인하고 한도를 바꿀 수 있습니다.</span></span>
        <button type="button" class="button secondary small" aria-describedby="assistant-chatgpt-usage" onclick={() => void openUsage()}>사용량 관리</button>
      </div>
    </div>
    {/if}

    <div class="settings-group-title"><h3 id="assistant-consent-group">동의</h3><Hint label="동의">{#if own}동의는 받는 곳(주소의 호스트)마다 따로 합니다. 호스트가 다른 주소로 바꾸면 다시 동의해야 합니다.{:else}동의는 받는 곳마다 따로 합니다. {chatgpt ? 'ChatGPT에 한 동의는 ChatGPT로 보낼 때만 씁니다.' : '계정 서버가 보내는 곳(서버 AI의 호스트)에 동의합니다.'} 공급자를 바꾸면 그 받는 곳에 다시 동의해야 합니다.{#if status.account} 동의는 이 계정의 모든 기기에 함께 적용됩니다.{/if}{/if} 철회하면 진행 중인 요청을 멈추고 AI를 부르지 않습니다.</Hint></div>
    <div class="settings-group" role="group" aria-labelledby="assistant-consent-group">
      <div class="settings-row">
        <span class="row-label">보내는 내용<span class="row-detail" id="assistant-consent-state">{consentState}</span></span>
        <!-- One button for both answers, so focus stays on it when the answer flips. -->
        <button id="assistant-consent-action" class="button small" class:secondary={consented} aria-describedby="assistant-consent-state"
          disabled={!writable || !status.host || (own && addressChanged)} onclick={consentAction}>{consented ? '동의 철회' : '내용 보고 동의'}</button>
      </div>
    </div>

    <div class="settings-group-title"><h3 id="assistant-notice-title">공지 읽기</h3><Hint label="공지 읽기">공개 공지에서 계획 세우기를 누르고 AI 도우미를 쓸 수 있을 때만 보냅니다. 마감은 Rhythm이 공지에서 찾은 날짜 가운데 AI가 고르고, 고를 날짜가 없으면 비워 둡니다. 끄면 읽던 공지도 멈추고 Rhythm이 찾은 날짜로만 채웁니다.</Hint></div>
    <div class="settings-group" role="group" aria-labelledby="assistant-notice-title">
      <div class="settings-row">
        <span class="row-label">공지에서 요건 읽기<span class="row-detail" id="assistant-notice-detail">공지로 계획 세우기를 누르면 공지의 제목과 본문(가린 뒤), Rhythm이 찾은 날짜를 보내 요건, 제출물과 마감을 채웁니다. 사이버캠퍼스 강의 공지는 보내지 않습니다.</span></span>
        <button class="switch" class:on={status.notice_requirements} role="switch" aria-checked={status.notice_requirements} aria-label="공지에서 요건 읽기" aria-describedby="assistant-notice-detail"
          disabled={!writable} onclick={() => void toggleNoticeReading()}><span></span></button>
      </div>
    </div>

    {#if own}
    <div class="settings-group-title"><h3 id="assistant-budget-title">예산</h3><Hint label="예산">하루와 한 달은 계획의 시간대로 셉니다. 요청을 보내기 전마다 그 요청에 들 수 있는 가장 큰 금액을 먼저 잡아 두고, 한도를 넘으면 보내지 않습니다. 0달러면 AI를 쓰지 않습니다.</Hint></div>
    <form id="assistant-budget" class="settings-group" aria-labelledby="assistant-budget-title" novalidate onsubmit={saveBudget}>
      {#each budgetFields as [field, path, label] (field)}
        <div class="settings-row">
          <span class="row-label"><label for={`assistant-${field}-budget`}>{label}</label>{@render issue(path)}{#if !status.budget.saved && !issues[path]}<span class="row-detail">기본값</span>{/if}</span>
          <span class="assistant-amount-field"><input id={`assistant-${field}-budget`} type="number" inputmode="decimal" min="0" max="1000" step="any" bind:value={budget[field]}
            readonly={busy} disabled={!writable} aria-invalid={Boolean(issues[path])} aria-describedby={`assistant-budget-unit-${field}${issues[path] ? ` assistant-${path}-issue` : ''}`} /><span class="assistant-unit" id={`assistant-budget-unit-${field}`}>달러</span></span>
        </div>
      {/each}
    </form>
    <div class="group-footer"><button class="button small" type="submit" form="assistant-budget" disabled={!writable} aria-disabled={!budgetChanged}>예산 저장</button></div>

    <div class="settings-group-title"><h3 id="assistant-spend-title">추정 사용액</h3><Hint label="추정 사용액">공급자가 알려 준 토큰 수에 위 단가를 곱한 추정 비용입니다. 응답을 받기 전에는 먼저 잡아 둔 금액으로 셉니다. 실제 청구액은 공급자의 사용 내역에서 확인해 주세요.</Hint></div>
    <div class="settings-group" role="group" aria-labelledby="assistant-spend-title">
      <div class="settings-row"><span class="row-label">오늘</span><span class="assistant-amount">{usdText(status.spend.day_usd)} / {usdText(status.spend.daily_limit_usd)}</span></div>
      <div class="settings-row"><span class="row-label">이번 달</span><span class="assistant-amount">{usdText(status.spend.month_usd)} / {usdText(status.spend.monthly_limit_usd)}</span></div>
    </div>
    {:else if onServer}
    <div class="settings-group-title"><h3 id="assistant-spend-title">추정 사용액</h3><Hint label="추정 사용액">계정 서버가 이 계정의 작업을 실행하며 쓴 토큰에 서버가 정한 단가를 곱한 추정 비용입니다. 운영자의 공용 키로 실행하므로 하루 한도 없이 기록만 합니다.</Hint></div>
    <div class="settings-group" role="group" aria-labelledby="assistant-spend-title">
      <div class="settings-row"><span class="row-label">오늘</span><span class="assistant-amount">{usdText(status.spend.day_usd)} · 한도 없음</span></div>
      <div class="settings-row"><span class="row-label">이번 달</span><span class="assistant-amount">{usdText(status.spend.month_usd)} · 한도 없음</span></div>
    </div>
    {:else}
    <div class="settings-group-title"><h3 id="assistant-spend-title">ChatGPT 사용량</h3><Hint label="ChatGPT 사용량">ChatGPT로 보낸 요청은 ChatGPT 요금제의 사용량으로 셉니다. Rhythm에서는 비용이 0달러로 기록되고, ChatGPT가 알려 준 토큰 수(입력과 출력)를 셉니다. 요금제의 한도와 남은 양은 ChatGPT 설정에서 확인해 주세요.</Hint></div>
    <div class="settings-group" role="group" aria-labelledby="assistant-spend-title">
      <div class="settings-row"><span class="row-label">오늘</span><span class="assistant-amount">{tokensText(status.spend.chatgpt_day_tokens)} · {usdText(0)}</span></div>
      <div class="settings-row"><span class="row-label">이번 달</span><span class="assistant-amount">{tokensText(status.spend.chatgpt_month_tokens)} · {usdText(0)}</span></div>
    </div>
    {/if}
  {/if}
</div>

{#if consenting && status}<AssistantConsentDialog {status} onclose={(outcome) => void consentClosed(outcome)} />{/if}

<style>
  .assistant-state { flex-shrink: 0; font-size: 12px; font-weight: 600; color: var(--secondary); padding: 2px 9px; border: 1px solid var(--line-strong); border-radius: 13px; }
  .assistant-state.on { color: var(--accent); border-color: var(--accent); background: var(--soft); }
  .assistant-text { width: min(300px, 100%); flex-shrink: 1; }
  .assistant-amount-field { display: inline-flex; align-items: center; gap: 6px; flex-shrink: 0; }
  .assistant-amount-field input { width: 96px; text-align: right; font-variant-numeric: tabular-nums; }
  .assistant-unit { font-size: 12px; color: var(--secondary); white-space: nowrap; }
  .assistant-amount { flex-shrink: 0; font-size: 13px; font-variant-numeric: tabular-nums; color: var(--text-2); }
  .group-footer + .settings-group-title { margin-top: 18px; }
  /* Unavailable but still focusable: a save that empties its form keeps the focus on its button. */
  .button[aria-disabled='true'], .button[aria-disabled='true']:hover { cursor: not-allowed; opacity: .48; filter: none; }
  .settings-row.stacked .field-with-button input { min-width: 0; }
  .group-footer + .assistant-key { margin-top: 18px; }
  /* The narrow layout's row-label basis is a width; in a stacked (column) row it would be a height. */
  .settings-row.stacked > .row-label { flex: none; }
  @media (max-width: 640px) {
    .assistant-text { flex: 1 1 100%; width: auto; }
  }
  /* The phone (PHASE6-PLAN §2.1–2.2): the small print two steps up. */
  :global(:root[data-form=phone]) .assistant-state { padding: 4px 11px; font-size: 13px; }
  /* The key field grows from nothing beside 저장, so its own width (its size) cannot widen the row past a narrow phone. */
  :global(:root[data-form=phone]) .settings-row.stacked .field-with-button input { width: 0; }
  :global(:root[data-form=phone]) .assistant-unit { font-size: 14px; }
  :global(:root[data-form=phone]) .assistant-amount { font-size: 15px; }
</style>

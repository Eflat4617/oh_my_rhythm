<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { AssistantStatus } from './types';
  import { plannerError, plannerErrorCode } from './planner';
  import { usdText } from './assistant';
  import SheetClose from './SheetClose.svelte';

  // The AI 도우미's consent dialog (SERVER-SPEC §7.7, §7.16; DECISIONS U5, D24, D44, D87):
  // who receives the requests (the saved address's host, the Rhythm 계정 server's AI or
  // ChatGPT), what a request may
  // carry and what it never does, what stays on the device, the budget and how
  // to take it back. 동의 records the owner's consent for exactly the host shown;
  // closing records nothing, so AI stays off. When the address changed
  // meanwhile the dialog closes with the reason and the opener reads again.
  let { status, onclose }: {
    status: AssistantStatus;
    // The status after consent; or an error after a refusal that closed the
    // dialog (the opener reads again); or null when nothing was recorded.
    onclose: (outcome: { status?: AssistantStatus; error?: string } | null) => void;
  } = $props();

  // What the dialog shows stays as it was opened: consent names this host.
  const shown = untrack(() => status);
  const host = shown.host ?? '';
  // Who sends (PHASE8-PLAN §2.5, task C35): this device to its address, the Rhythm 계정's server with the
  // operator's key, or ChatGPT (on this device, or on a device of the account where it is connected).
  const via: 'address' | 'server' | 'chatgpt' = shown.provider === 'chatgpt' ? 'chatgpt' : shown.account ? 'server' : 'address';
  const elsewhere = shown.executor === 'chatgpt';
  const hostName = via === 'chatgpt' ? 'ChatGPT' : host;
  const model = via === 'chatgpt' ? shown.chatgpt.model ?? (elsewhere ? 'ChatGPT가 연결된 기기에서 고른 모델' : '아직 정하지 않음')
    : via === 'server' ? shown.server?.model ?? '아직 정하지 않음' : shown.model || '아직 정하지 않음';
  const lede = via === 'chatgpt'
    ? `동의하면 계획 세우기와 말로 적기에서 버튼을 누를 때만 아래 내용을 ${elsewhere ? 'ChatGPT가 연결된 이 계정의 기기를 거쳐 ' : ''}ChatGPT로 보냅니다. 자동으로 보내지 않습니다.`
    : via === 'server'
      ? '동의하면 계획 세우기와 말로 적기에서 버튼을 누를 때만 아래 내용을 계정 서버에 맡기고, 서버가 이 곳으로 보냅니다. 자동으로 보내지 않습니다.'
      : '동의하면 계획 세우기와 말로 적기에서 버튼을 누를 때만 아래 내용을 이 주소로 보냅니다. 자동으로 보내지 않습니다.';

  let dialog: HTMLDialogElement;
  let heading: HTMLHeadingElement;
  let busy = $state(false);
  let error = $state('');
  let opener: HTMLElement | null = null;
  let closing = false;

  onMount(() => {
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    dialog.showModal();
    void tick().then(() => heading?.focus());
  });

  function close(outcome: { status?: AssistantStatus; error?: string } | null) {
    if (closing || (busy && outcome === null)) return;
    closing = true;
    dialog.close();
    if (opener?.isConnected) opener.focus();
    onclose(outcome);
  }

  async function grant() {
    if (busy || !host) return;
    busy = true;
    error = '';
    try {
      const next = await invoke<AssistantStatus>('assistant_set_consent', { granted: true, host });
      busy = false;
      close({ status: next });
    } catch (reason) {
      busy = false;
      // Another address was saved meanwhile (409), or the extension went off: the opener reads again.
      const code = plannerErrorCode(reason);
      if (code === 'illegal_transition' || code === 'forbidden') close({ error: plannerError(reason) });
      else error = plannerError(reason);
    }
  }
</script>

<!-- Escape stops here so a page behind does not close with it. Without a user activation the
     browser may close the dialog without a cancelable cancel event: it reopens and closes the same way. -->
<dialog bind:this={dialog} class="assistant-consent sheet" aria-labelledby="assistant-consent-title" aria-describedby="assistant-consent-lede" aria-busy={busy}
  oncancel={(event) => { event.preventDefault(); close(null); }}
  onclose={() => { if (!closing) { dialog.showModal(); close(null); } }}
  onkeydown={(event) => { if (event.key === 'Escape') event.stopPropagation(); }}>
  <header class="consent-head sheet-head">
    <h2 id="assistant-consent-title" bind:this={heading} tabindex="-1">AI에 보내는 내용</h2>
    <SheetClose disabled={busy} onclick={() => close(null)} />
    <p id="assistant-consent-lede" class="consent-lede">{lede}</p>
  </header>
  <div class="consent-body sheet-body">
    <dl class="consent-facts">
      <dt>받는 곳</dt>
      {#if via === 'chatgpt'}
      <dd><strong class="consent-host">ChatGPT (OpenAI)</strong><code class="path">api.openai.com/v1/responses</code><span class="consent-note">{elsewhere ? 'ChatGPT가 연결된 기기가' : '이 기기가'} 연결한 ChatGPT 계정으로 OpenAI에 보내고, OpenAI가 받아 처리합니다. OpenAI의 개인정보 처리 방침과 ChatGPT의 데이터 설정을 확인해 주세요.</span></dd>
      {:else if via === 'server'}
      <dd><strong class="consent-host">{host}</strong><span class="consent-note">이 계정의 서버가 작업을 받아 운영자의 공용 키로 이 곳에 보내고, 이 곳이 받아 처리합니다. 서버 운영자와 이 곳의 개인정보 처리 방침을 확인해 주세요.</span></dd>
      {:else}
      <dd><strong class="consent-host">{host}</strong><code class="path">{shown.base_url}/chat/completions</code><span class="consent-note">이 주소를 운영하는 곳이 보낸 내용을 받아 처리합니다. 그곳의 개인정보 처리 방침을 확인해 주세요.</span></dd>
      {/if}
      <dt>모델</dt>
      <dd>{model}</dd>
    </dl>
    <section aria-labelledby="assistant-consent-sent">
      <h3 id="assistant-consent-sent">보내는 것</h3>
      <ul aria-labelledby="assistant-consent-sent">
        <li>계획 세우기에 적은 내용(제목, 마감, 설명, 질문에 한 답)과 나눌 단계를 만드는 데 필요한 정보</li>
        <li>‘AI에 보내기 허용’을 켜고 그 목표에 연결한 노트의 관련 부분(노트 10개, 6KB까지)</li>
        <li>말로 적기에 적은 글과 오늘 날짜, 요일, 시각, 시간대</li>
        <li>공지로 계획 세우기를 누른 공개 공지의 제목과 본문(가린 뒤, 16KB까지), Rhythm이 그 공지에서 찾은 날짜와 오늘 날짜</li>
      </ul>
    </section>
    <section aria-labelledby="assistant-consent-unsent">
      <h3 id="assistant-consent-unsent">보내지 않는 것</h3>
      <ul aria-labelledby="assistant-consent-unsent">
        <li>‘AI에 보내기 허용’을 켜지 않았거나 목표에 연결하지 않은 노트, 지운 노트</li>
        <li>가용 시간, 약속, 다른 할 일 같은 일정 정보</li>
        <li>이메일, 전화번호, 주민등록번호, API 키처럼 보이는 값(가렸다는 표시만 갑니다)</li>
        <li>노트의 HTML 주석과 보이지 않는 글자</li>
        {#if via === 'chatgpt'}<li>이 기기를 알아볼 수 있는 식별자, 사이버캠퍼스 로그인 정보(ChatGPT 계정으로 보내므로 OpenAI는 어느 계정이 보냈는지 압니다)</li>
        {:else}<li>이 기기나 사용자를 알아볼 수 있는 식별자, 사이버캠퍼스 로그인 정보</li>{/if}
        <li>사이버캠퍼스 강의 공지</li>
      </ul>
      <p class="consent-note">형식을 바꿔 쓴 값은 가리지 못할 수 있고, 이름, 주소, 계좌번호 같은 다른 개인정보는 가리지 않습니다.</p>
    </section>
    <dl class="consent-facts">
      {#if via === 'chatgpt'}
      <dt>로그인</dt>
      <dd>ChatGPT 로그인 정보는 {elsewhere ? '그 기기' : '이 기기'}의 운영체제 보안 저장소에만 두고 OpenAI에만 보냅니다.</dd>
      <dt>남기는 것</dt>
      <dd>보낸 글과 AI의 답 원문은 기록하지 않습니다.{elsewhere ? ' 작업을 맡기는 동안 글과 답이 계정 서버와 그 기기를 거치고, 결과를 받으면 지웁니다.' : ''} 요청마다 시각, 모델과 토큰 수만 남고(비용 0달러), AI가 만든 초안은 계획 세우기에 저장됩니다.</dd>
      <dt>사용량</dt>
      <dd>Rhythm의 예산으로 막지 않고 ChatGPT 요금제의 사용량으로 셉니다. 사용량은 ChatGPT 설정에서 확인할 수 있습니다.</dd>
      {:else if via === 'server'}
      <dt>API 키</dt>
      <dd>서버 운영자의 공용 키를 서버에서만 씁니다. 이 기기에는 키를 두지 않습니다.</dd>
      <dt>남기는 것</dt>
      <dd>보낸 글과 AI의 답 원문은 기록하지 않습니다. 작업을 맡기는 동안 글과 답이 계정 서버를 거치고, 결과를 받으면 지웁니다. 요청마다 시각, 모델, 토큰 수와 추정 비용만 남고, AI가 만든 초안은 계획 세우기에 저장됩니다.</dd>
      <dt>예산</dt>
      <dd>운영자의 공용 키로 하루 한도 없이 실행합니다.</dd>
      {:else}
      <dt>API 키</dt>
      <dd>이 주소로 보내는 요청의 인증 헤더에만 넣고, 다른 주소로는 보내지 않습니다.</dd>
      <dt>남기는 것</dt>
      <dd>보낸 글과 AI의 답 원문은 기록하지 않습니다. 이 기기에는 요청마다 시각, 모델, 토큰 수와 추정 비용만 남고, AI가 만든 초안은 계획 세우기에 저장됩니다.</dd>
      <dt>예산</dt>
      <dd>하루 {usdText(shown.budget.daily_usd)}, 한 달 {usdText(shown.budget.monthly_usd)}(추정 비용) 안에서만 보냅니다.</dd>
      {/if}
      <dt>철회</dt>
      <dd>설정 › AI 도우미에서 언제든 철회할 수 있습니다. 동의하지 않으면 AI를 부르지 않고 직접 계획합니다.</dd>
    </dl>
    {#if error}<p class="archive-error consent-note" role="alert">{error}</p>{/if}
  </div>
  <footer class="consent-foot sheet-foot">
    <button type="button" class="button secondary small sheet-dismiss" disabled={busy} onclick={() => close(null)}>취소</button>
    <button type="button" class="button small" disabled={busy || !host} onclick={() => void grant()}>{busy ? '저장하는 중…' : `${hostName}에 보내는 것에 동의`}</button>
  </footer>
</dialog>

<style>
  .assistant-consent { width: min(560px, calc(100vw - 32px)); max-width: none; max-height: calc(100vh - 48px); margin: auto; padding: 0; border: 1px solid var(--line-strong); border-radius: 10px; background: var(--surface); color: var(--text); box-shadow: 0 10px 32px rgb(0 0 0 / .14), 0 1px 3px rgb(0 0 0 / .08); }
  :global(:root[data-theme=dark]) .assistant-consent { box-shadow: 0 10px 32px rgb(0 0 0 / .45), 0 1px 3px rgb(0 0 0 / .3); }
  .assistant-consent[open] { display: flex; flex-direction: column; }
  .assistant-consent::backdrop { background: rgb(0 0 0 / .28); }
  .consent-head { display: grid; gap: 6px; padding: 18px 22px 12px; border-bottom: 1px solid var(--line); }
  .consent-head h2 { font-size: 16px; font-weight: 700; }
  .consent-head h2:focus { outline: none; }
  .consent-lede { font-size: 13px; line-height: 1.55; color: var(--text-2); word-break: keep-all; }
  .consent-body { display: grid; gap: 14px; align-content: start; min-height: 0; overflow-y: auto; padding: 14px 22px 16px; font-size: 13px; line-height: 1.55; word-break: keep-all; }
  .consent-body h3 { margin: 0 0 4px; font-size: 13px; font-weight: 650; }
  .consent-body ul { display: grid; gap: 3px; margin: 0; padding-left: 18px; list-style: disc; color: var(--text-2); }
  .consent-facts { display: grid; grid-template-columns: 4.5em minmax(0, 1fr); gap: 6px 14px; margin: 0; }
  .consent-facts dt { font-weight: 650; }
  .consent-facts dd { display: grid; gap: 2px; margin: 0; min-width: 0; color: var(--text-2); }
  .consent-host { color: var(--text); font-weight: 650; overflow-wrap: anywhere; }
  .consent-note { margin: 0; font-size: 12px; color: var(--secondary); }
  .consent-foot { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 8px; padding: 12px 22px; border-top: 1px solid var(--line); }
  .consent-foot .button { max-width: 100%; overflow-wrap: anywhere; }
  @media (max-width: 640px) {
    .consent-facts { grid-template-columns: minmax(0, 1fr); gap: 2px; }
    .consent-facts dd { margin-bottom: 6px; }
  }
  /* The phone's sheet (app.css): text two steps up. */
  :global(:root[data-form=phone]) .consent-lede { font-size: 14px; }
  :global(:root[data-form=phone]) .consent-body h3 { font-size: 15px; }
  :global(:root[data-form=phone]) .consent-note { font-size: 13px; }
</style>

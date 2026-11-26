<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { CybercampusServerJob, CybercampusServerStatus, CybercampusStatus, PlatformCapabilities } from './types';
  import { archiveError } from './archive-format';
  import { agoText } from './device-sync';
  import { clock } from './clock.svelte';
  import { confirmAction } from './confirm';
  import Hint from './Hint.svelte';
  import { credentialStoreName, isLinux } from './platform';

  // `onserver` tells the pane whether the account's server fetches 사이버캠퍼스 (it hides
  // this device's own collect bar then).
  let { locked, onserver }: { locked: boolean; onserver?: (on: boolean) => void } = $props();
  let status = $state<CybercampusStatus | null>(null);
  let id = $state('');
  let password = $state('');
  let busy = $state(false);
  let error = $state('');
  let feedback = $state('');
  // Where the login is kept. Linux's Secret Service can be missing or locked, and says why.
  let store = $state<PlatformCapabilities['credentials'] | null>(null);
  let unsupported = $derived(store?.supported === false || (isLinux && store?.available === false));
  // A Rhythm 계정's device (status.server is there): what its server answered (PHASE8-PLAN §2.8).
  let server = $state<CybercampusServerStatus | null>(null);
  let onServer = $derived(server?.on_server ?? status?.server?.on_server ?? null);
  let job = $derived<CybercampusServerJob | null>(server?.job ?? null);
  let interval = $state('');
  let takingBack = $state(false);
  let now = $state(Date.now());
  let active = true;
  let asking = false;

  const INTERVALS: [string, string][] = [['', '끔 (새로고침할 때만)'], ['30', '30분마다'], ['60', '1시간마다'], ['180', '3시간마다'], ['360', '6시간마다'], ['720', '12시간마다'], ['1440', '하루에 한 번']];

  $effect(() => { onserver?.(onServer === true); });

  onMount(() => {
    void invoke<PlatformCapabilities>('platform_capabilities').then((value) => { if (active) store = value.credentials ?? null; }).catch(() => {});
    void invoke<CybercampusStatus>('cybercampus_status').then((value) => {
      if (!active) return;
      status = value;
      if (value.server) void askServer();
    }).catch((reason) => { if (active) error = archiveError(reason); });
    // The server's fetch is followed closely while it runs, and the "N분 전" counts on.
    const timer = window.setInterval(() => {
      now = Date.now();
      if (!status?.server || busy) return;
      if (job?.state === 'running' || now % 30_000 < 2_000) void askServer();
    }, 2_000);
    return () => { active = false; window.clearInterval(timer); };
  });

  async function askServer() {
    if (asking) return;
    asking = true;
    try {
      const next = await invoke<CybercampusServerStatus>('cybercampus_server_status');
      if (!active) return;
      server = next;
      interval = next.interval_minutes === null ? '' : String(next.interval_minutes);
    } catch (reason) { if (active) error = archiveError(reason); }
    finally { asking = false; }
  }

  async function reloadStatus() {
    status = await invoke<CybercampusStatus>('cybercampus_status');
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !id.trim() || !password) return;
    busy = true;
    error = '';
    feedback = '';
    try {
      if (takingBack) {
        server = await invoke<CybercampusServerStatus>('cybercampus_server_take_back', { id: id.trim(), password });
        takingBack = false;
        feedback = '로그인을 확인하고 서버에서 지운 뒤 운영체제 보안 저장소에 저장했습니다. 이제 이 기기가 사이버캠퍼스를 가져옵니다.';
        await reloadStatus();
      } else {
        status = await invoke<CybercampusStatus>('cybercampus_save_login', { id: id.trim(), password });
        feedback = '로그인을 확인하고 운영체제 보안 저장소에 저장했습니다. 강의 공지를 구독하고 새로고침하면 가져옵니다.';
      }
      id = '';
    } catch (reason) { error = archiveError(reason); }
    finally { password = ''; busy = false; }
  }

  async function forget() {
    busy = true;
    error = '';
    feedback = '';
    try {
      status = await invoke<CybercampusStatus>('cybercampus_forget_login');
      feedback = '저장된 로그인 정보를 삭제했습니다. 보관한 공지와 과제는 남습니다.';
    } catch (reason) { error = archiveError(reason); }
    finally { busy = false; }
  }

  // The login saved here, or (`typed`) the one in the fields: the device asks eClass nothing, and the
  // server's first fetch says whether eClass takes it.
  async function handOver(typed = false) {
    if (busy || (typed && (!id.trim() || !password))) return;
    error = '';
    feedback = '';
    let confirmed = false;
    try {
      confirmed = await confirmAction('사이버캠퍼스 로그인을 이 계정의 열쇠로 잠가 서버에 맡기고 이 기기에서는 지웁니다. 그 뒤로는 서버가 강의 공지·첨부·과제를 가져오고, 이 계정의 기기는 직접 가져오지 않습니다. 이 기기로 되돌리려면 비밀번호를 다시 넣어야 합니다.', '서버에 맡기기');
    } catch { error = '확인 창을 열지 못해 맡기지 않았습니다.'; }
    if (!confirmed) return;
    busy = true;
    try {
      server = await invoke<CybercampusServerStatus>('cybercampus_server_hand_over', typed ? { id: id.trim(), password } : {});
      feedback = typed ? '로그인을 서버에 맡겼습니다. 새로고침을 누르면 서버가 eClass에 로그인해 가져옵니다.' : '로그인을 서버에 맡기고 이 기기에서 지웠습니다. 새로고침을 누르면 서버가 가져옵니다.';
      id = '';
      await reloadStatus();
    } catch (reason) { error = archiveError(reason); }
    finally { password = ''; busy = false; }
  }

  async function refresh() {
    busy = true;
    error = '';
    feedback = '';
    try {
      const next = await invoke<CybercampusServerJob>('cybercampus_server_refresh');
      if (server) server = { ...server, reachable: true, job: next };
      feedback = next.state === 'running' ? '서버가 가져오기 시작했습니다. 끝나면 이 기기로 옵니다.' : next.problem ?? '';
    } catch (reason) {
      error = archiveError(reason);
      void askServer();
    } finally { busy = false; }
  }

  async function setInterval_() {
    busy = true;
    error = '';
    feedback = '';
    try {
      const kept = await invoke<number | null>('cybercampus_server_interval', { minutes: interval === '' ? null : Number(interval) });
      interval = kept === null ? '' : String(kept);
      if (server) server = { ...server, interval_minutes: kept };
      feedback = kept === null ? '서버는 새로고침할 때만 가져옵니다.' : `서버가 ${INTERVALS.find(([value]) => value === String(kept))?.[1] ?? `${kept}분마다`} 가져옵니다. 다음 동기화 때 서버에 전해집니다.`;
    } catch (reason) {
      error = archiveError(reason);
      interval = server?.interval_minutes == null ? '' : String(server.interval_minutes);
    } finally { busy = false; }
  }

  async function deleteFromServer() {
    error = '';
    feedback = '';
    let confirmed = false;
    try {
      confirmed = await confirmAction('서버에 맡긴 사이버캠퍼스 로그인을 지웁니다. 서버는 더 가져오지 않고, 가져온 공지와 과제는 남습니다. 이 기기에 저장하려면 학번과 비밀번호를 넣어 되돌려 주세요.', '서버에서 지우기');
    } catch { error = '확인 창을 열지 못해 지우지 않았습니다.'; }
    if (!confirmed) return;
    busy = true;
    try {
      server = await invoke<CybercampusServerStatus>('cybercampus_server_take_back');
      takingBack = false;
      feedback = '서버에 맡긴 로그인을 지웠습니다. 보관한 공지와 과제는 남습니다.';
      await reloadStatus();
    } catch (reason) { error = archiveError(reason); }
    finally { busy = false; }
  }

  // The server's 사이버캠퍼스 in one line.
  function serverLine(value: CybercampusServerStatus, at: number): string {
    const last = value.job?.last_success_at;
    const lastText = last ? `마지막 ${agoText(last, at, clock.format)}` : '아직 가져오지 않음';
    if (!value.reachable) return `서버에 닿지 않음 · ${lastText}`;
    if (value.job?.state === 'running') return `서버가 가져오는 중${value.job.message ? ` · ${value.job.message}` : ''}`;
    if (value.job?.problem) return value.job.problem;
    return `서버가 가져옵니다 · ${lastText}`;
  }
</script>

<div class="settings-group" role="group" aria-label="사이버캠퍼스 로그인">
  {#if onServer === true && server}
  <div class="settings-row stacked">
    <span class="row-label">사이버캠퍼스 로그인<Hint label="서버에 맡긴 로그인">로그인을 이 계정의 열쇠로 잠가 서버에 맡겼습니다. 서버가 eClass에서 본인 강좌의 공지·첨부·과제를 가져와 이 계정의 기기로 보내고, 이 기기는 직접 가져오지 않습니다. 첨부 파일은 공지를 열 때 서버에서 받습니다. 서버에 닿지 않을 때는 새로 가져오지 않습니다.</Hint>
      <span class="row-detail" id="cybercampus-server-line" class:error-text={!server.reachable || job?.state === 'rejected' || job?.state === 'waiting_for_key'}>{serverLine(server, now)}</span>
    </span>
    <div class="field-with-button cybercampus-server">
      <button class="button secondary small" disabled={busy || locked || job?.state === 'running'} onclick={refresh}>{job?.state === 'running' ? '가져오는 중…' : '새로고침'}</button>
      <label class="cybercampus-interval">자동으로 가져오기
        <select aria-label="서버가 자동으로 가져오는 간격" bind:value={interval} disabled={busy || locked} onchange={setInterval_}>
          {#each INTERVALS as [value, label] (value)}<option {value}>{label}</option>{/each}
        </select>
      </label>
    </div>
    {#if takingBack}
      <form class="field-with-button cybercampus-login" onsubmit={save}>
        <input aria-label="사이버캠퍼스 아이디(학번)" type="text" bind:value={id} placeholder="학번" autocomplete="username" spellcheck="false" disabled={busy || locked || unsupported} />
        <input aria-label="사이버캠퍼스 비밀번호" type="password" bind:value={password} placeholder="비밀번호" autocomplete="current-password" disabled={busy || locked || unsupported} />
        <button class="button secondary small" type="submit" disabled={busy || locked || unsupported || !id.trim() || !password}>{busy ? '확인하는 중…' : '확인 후 이 기기에 저장'}</button>
      </form>
      <div class="popover-actions">
        <button class="text-button" disabled={busy} onclick={() => { takingBack = false; id = ''; password = ''; }}>취소</button>
        <button class="text-button" disabled={busy || locked} onclick={deleteFromServer}>서버에서 로그인만 지우기</button>
      </div>
    {:else}
      <div class="popover-actions"><button class="text-button" disabled={busy || locked} onclick={() => { takingBack = true; }}>이 기기로 되돌리기</button></div>
    {/if}
    {#if status?.courses.length}<p class="row-detail">{status.courses.map((course) => course.name).join(' · ')}</p>{/if}
  </div>
  {:else}
  <div class="settings-row stacked">
    <span class="row-label">사이버캠퍼스 로그인<Hint label="사이버캠퍼스 로그인">학번과 SAINT 비밀번호로 eClass에 로그인해 이번 학기 수강 강좌의 공지, 첨부 파일, 과제와 마감을 이 기기에 가져옵니다. 비밀번호는 {credentialStoreName}에만 저장하며 Rhythm 데이터베이스, 백업, 진단에 포함되지 않습니다. 읽기만 하며 제출, 게시, 확인 표시는 하지 않습니다. 다만 공지 본문을 가져오면 eClass에는 그 공지를 연 것으로 기록됩니다.</Hint>
      <span class="row-detail" class:error-text={status?.rejected}>{#if status?.rejected}eClass가 저장된 로그인을 거부했습니다. 다시 저장하기 전까지 자동으로 시도하지 않습니다.{:else if status?.id}{status.id} 계정으로 로그인 정보 저장됨{#if status.courses.length}{' · '}강좌 {status.courses.length}개{/if}{:else if status}저장된 로그인 정보 없음{/if}{#if unsupported}{status ? ' · ' : ''}{store?.reason}{/if}</span>
    </span>
    <form class="field-with-button cybercampus-login" onsubmit={save}>
      <input aria-label="사이버캠퍼스 아이디(학번)" type="text" bind:value={id} placeholder="학번" autocomplete="username" spellcheck="false" disabled={busy || locked || unsupported} />
      <input aria-label="사이버캠퍼스 비밀번호" type="password" bind:value={password} placeholder="비밀번호" autocomplete="current-password" disabled={busy || locked || unsupported} />
      <button class="button secondary small" type="submit" disabled={busy || locked || unsupported || !id.trim() || !password}>{busy ? '확인하는 중…' : status?.id ? '다시 저장' : '확인 후 저장'}</button>
      {#if status?.server && onServer === false}<button class="button secondary small" type="button" disabled={busy || locked || !id.trim() || !password} onclick={() => handOver(true)}>서버에 맡기기</button>{/if}
    </form>
    {#if status?.id}<div class="popover-actions">{#if status.server && onServer === false}<button class="text-button" disabled={busy || locked} onclick={() => handOver()}>로그인을 서버에 맡기기</button>{/if}<button class="text-button" disabled={busy || locked} onclick={forget}>저장된 로그인 정보 삭제</button></div>{/if}
    {#if status?.server && server && !server.reachable && onServer === null}<p class="row-detail" id="cybercampus-server-unknown">서버에 닿지 않아 로그인을 서버에 맡겼는지 확인하지 못했습니다.</p>
    {:else if status?.server && onServer === false && !status.id}<p class="row-detail" id="cybercampus-server-hint">학번과 비밀번호를 넣고 서버에 맡기면 이 기기는 eClass에 접속하지 않고 Rhythm 계정의 서버가 대신 가져옵니다.</p>{/if}
    {#if status?.courses.length}<p class="row-detail">{status.courses.map((course) => course.name).join(' · ')}</p>{/if}
  </div>
  {/if}
  <!-- A closed store fails the status read with the reason the row already shows. -->
  {#if error && !(unsupported && error === store?.reason)}<p class="archive-error" role="alert">{error}</p>{/if}
  <p class="archive-feedback" role="status">{feedback}</p>
</div>

<style>
  /* The phone (PHASE6-PLAN §2.1–2.2): 학번 and 비밀번호 each take the row's width, the button under them. */
  :global(:root[data-form=phone]) .cybercampus-login { flex-wrap: wrap; }
  :global(:root[data-form=phone]) .cybercampus-login input { flex: 1 1 100%; }
  .cybercampus-server { flex-wrap: wrap; align-items: center; }
  .cybercampus-interval { display: inline-flex; align-items: center; gap: 8px; color: var(--secondary); font-size: 13px; }
  :global(:root[data-form=phone]) .cybercampus-interval { flex: 1 1 100%; justify-content: space-between; font-size: 16px; }
</style>

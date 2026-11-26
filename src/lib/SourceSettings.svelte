<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { FeedBoardHealth, SourceGroup, SourceInfo, SubscribeResult, SyncStatus } from './types';
  import { archiveDate, archiveError, organizationLabel, PHONE_IMPORT_BEHIND, PHONE_IMPORT_KEEP_OPEN, sourceStatus } from './archive-format';
  import { clock } from './clock.svelte';
  import Icon from './Icon.svelte';
  import Hint from './Hint.svelte';
  import Popover from './Popover.svelte';
  import CybercampusSettings from './CybercampusSettings.svelte';
  import { isAndroid } from './platform';

  // Each source extension's pane manages only the sources that extension owns.
  let { enabled, extension }: { enabled: boolean; extension: string } = $props();
  let catalog = $state<SourceInfo[]>([]);
  let sources = $derived(catalog.filter((source) => source.extension === extension));
  let groupList = $state<SourceGroup[]>([]);
  // Each group's own boards start folded behind their count; a group with none picked
  // starts open so the choice is visible. Kept only while the pane is open.
  let expanded = $state<Record<string, boolean>>({});
  // Below the top level, a group's sub-groups fold too (the catalog has dozens
  // of units, #80): open when a board somewhere below is picked, else folded.
  let childrenOpen = $state<Record<string, boolean>>({});
  let status = $state<SyncStatus | null>(null);
  let loading = $state(true);
  let busy = $state(false);
  let error = $state('');
  let feedback = $state('');
  let active = true;
  let polling = false;
  // The line under the collect bar follows the job this pane started (its
  // progress, then its result) until something else is said there.
  let following = false;
  // The phone: the page went hidden while the job ran, so Android may have cut the network under it (task Z8).
  let hiddenDuringJob = false;
  let refreshGeneration = 0;
  let subscribed = $derived(sources.filter((source) => source.subscribed && source.supported));
  // Public boards arrive through the signed feed (#177); the app collects only
  // Cybercampus, so only its pane has collect controls and job status.
  let collected = $derived(sources.some((source) => source.family === 'cybercampus'));
  // A Rhythm 계정's server fetches 사이버캠퍼스 (its login is there): this device collects none of it.
  let serverFetches = $state(false);
  let tree = $derived(nodes(null));
  let ungrouped = $derived(sources.filter((source) => !source.group));
  let supportedGroups = $derived(groups(ungrouped.filter((source) => source.supported)));
  let unsupportedGroups = $derived(groups(ungrouped.filter((source) => !source.supported)));
  let unsupportedCount = $derived(ungrouped.filter((source) => !source.supported).length);
  // Subscriptions stay open while a job runs; only starting another job waits.
  let switchesLocked = $derived(!enabled || busy || loading);
  let locked = $derived(switchesLocked || Boolean(status?.running));

  onMount(() => {
    void refresh();
    const timer = window.setInterval(() => {
      if (!active || polling || busy || loading || !enabled || !collected) return;
      polling = true;
      void invoke<SyncStatus>('archive_status').then(async (next) => {
        if (!active || busy || loading) return;
        const changed = status?.running !== next.running;
        const followed = following;
        status = next;
        if (following && (next.running || changed) && next.message) feedback = next.message;
        if (!next.running) following = false;
        if (next.running || changed) await refresh(false);
        if (changed && !next.running) {
          if (isAndroid && followed && hiddenDuringJob && sources.some((source) => source.family === 'cybercampus' && source.status === 'failed')) feedback = `${feedback} ${PHONE_IMPORT_BEHIND}`.trim();
          hiddenDuringJob = false;
        }
      }).catch((reason) => { if (active) error = archiveError(reason); }).finally(() => polling = false);
    }, 1000);
    const seen = () => { if (document.hidden && status?.running) hiddenDuringJob = true; };
    if (isAndroid) document.addEventListener('visibilitychange', seen);
    return () => { active = false; refreshGeneration++; window.clearInterval(timer); document.removeEventListener('visibilitychange', seen); };
  });

  function groups(list: SourceInfo[]): [string, SourceInfo[]][] {
    const map = new Map<string, SourceInfo[]>();
    for (const source of list) map.set(source.organization, [...(map.get(source.organization) ?? []), source]);
    return [...map];
  }

  // Whether `id` is `ancestor` or nested below it.
  function within(groups: SourceGroup[], id: string, ancestor: string): boolean {
    for (let current: string | null = id; current; current = groups.find((group) => group.id === current)?.parent ?? null) {
      if (current === ancestor) return true;
    }
    return false;
  }

  type GroupNode = { group: SourceGroup; boards: SourceInfo[]; children: GroupNode[]; total: SourceInfo[] };

  // Groups nest by `parent`; a group with no board of this extension anywhere
  // below it is left out.
  function nodes(parent: string | null): GroupNode[] {
    return groupList.filter((group) => group.parent === parent).map((group) => {
      const boards = sources.filter((source) => source.group === group.id);
      const children = nodes(group.id);
      return { group, boards, children, total: [...boards, ...children.flatMap((child) => child.total)] };
    }).filter((node) => node.total.length);
  }

  async function refresh(showLoading = true) {
    const request = ++refreshGeneration;
    if (showLoading) { loading = true; error = ''; }
    try {
      const [nextSources, nextGroups, nextStatus] = await Promise.all([invoke<SourceInfo[]>('archive_sources'), invoke<SourceGroup[]>('archive_source_groups'), invoke<SyncStatus>('archive_status')]);
      if (!active || request !== refreshGeneration) return;
      catalog = nextSources;
      groupList = nextGroups;
      status = nextStatus;
      for (const group of nextGroups) {
        if (!(group.id in expanded)) expanded[group.id] = !nextSources.some((source) => source.group === group.id && source.selected);
        if (!(group.id in childrenOpen)) childrenOpen[group.id] = nextSources.some((source) => source.selected && source.group !== null && within(nextGroups, source.group, group.id));
      }
    } catch (reason) { if (active && request === refreshGeneration) error = archiveError(reason); }
    finally { if (active && request === refreshGeneration) loading = false; }
  }

  async function subscribe(source: SourceInfo) {
    if (busy || loading || !enabled) return;
    busy = true;
    refreshGeneration++;
    error = '';
    const subscribed = !source.selected;
    try {
      const next = await invoke<SubscribeResult>('archive_subscribe', { id: source.id, subscribed });
      if (!active) return;
      catalog = next.sources;
      groupList = next.groups;
      const running = Boolean(status?.running);
      following = false;
      feedback = source.family !== 'cybercampus' ? (subscribed ? `${source.name} 구독을 시작했습니다. 이 게시판 공지를 추천과 알림에 포함합니다.` : `${source.name} 구독을 해제했습니다. 받은 공지는 목록에 남고 추천과 알림에서만 빠집니다.`)
        : !subscribed ? `${source.name} 구독을 해제했습니다.${running ? ' 이 게시판의 가져오기만 멈춥니다.' : ''} 보관한 공지는 남습니다.`
        : running ? `${source.name} 구독을 시작했습니다. 지금 진행 중인 작업이 끝난 뒤 새로고침을 눌러야 수집합니다.`
        : `${source.name} 구독을 시작했습니다. 가져오기를 눌러야 수집합니다.`;
    } catch (reason) { if (active) error = archiveError(reason); }
    finally { if (active) busy = false; }
  }

  async function setGroup(node: GroupNode) {
    if (busy || loading || !enabled) return;
    busy = true;
    refreshGeneration++;
    error = '';
    const on = !node.group.enabled;
    try {
      const next = await invoke<SubscribeResult>('archive_set_group', { id: node.group.id, enabled: on });
      if (!active) return;
      catalog = next.sources;
      groupList = next.groups;
      // Only public boards have groups.
      following = false;
      feedback = !on ? `${node.group.name} 그룹을 껐습니다. 아래 게시판 공지는 추천과 알림에서 빠지며, 고른 게시판과 받은 공지는 그대로 남습니다.`
        : `${node.group.name} 그룹을 켰습니다. 전에 고른 게시판을 다시 구독합니다.`;
    } catch (reason) { if (active) error = archiveError(reason); }
    finally { if (active) busy = false; }
  }

  async function start(mode: 'refresh' | 'skipped' | 'resources', ids: string[] = subscribed.map((source) => source.id)) {
    busy = true;
    error = '';
    feedback = '';
    try {
      status = await invoke<SyncStatus>('archive_start', { sourceIds: ids, mode });
      feedback = status.message;
      following = status.running;
      hiddenDuringJob = false;
      await refresh(false);
    } catch (reason) { error = archiveError(reason); }
    finally { busy = false; }
  }

  async function openOriginal(url: string) {
    error = '';
    try { await invoke('archive_open_original', { url }); }
    catch (reason) { error = archiveError(reason); }
  }

  async function cancel() {
    busy = true;
    error = '';
    try { status = await invoke<SyncStatus>('archive_cancel'); feedback = '중단을 요청했습니다. 이미 저장한 공지는 유지됩니다.'; following = false; }
    catch (reason) { error = archiveError(reason); }
    finally { busy = false; }
  }

  function runningLabel(value: SyncStatus) {
    const labels: Record<string, string> = { refresh: '새로고침 중', incremental: '새 소식 확인 중', historical: '이전 공지 가져오는 중', resource: '첨부 자료 내려받는 중', skipped: '가져오지 못한 공지 다시 확인 중', resources: '첨부 자료 모두 내려받는 중' };
    const boards = value.active.filter((board) => sources.some((item) => item.id === board.source_id));
    if (boards.length > 1) return `게시판 ${boards.length}개를 동시에 가져오는 중`;
    const board = boards[0];
    const mode = labels[board?.mode ?? value.mode] ?? '새 소식 확인 중';
    const source = sources.find((item) => item.id === board?.source_id)?.name;
    return [mode, source, board && board.page > 0 ? `${board.page}쪽` : ''].filter(Boolean).join(' · ');
  }

  function feedLabel(feed: FeedBoardHealth) {
    const health = feed.failing ? `서버가 연속 ${feed.consecutive_failures}회 가져오지 못함`
      : feed.consecutive_failures ? `정상 · 최근 ${feed.consecutive_failures}회 실패` : '정상';
    return `${health} · ${feed.history_complete ? '공개된 이전 공지 모두 받음' : '서버가 이전 공지를 모으는 중'}`;
  }

  function historyLabel(source: SourceInfo) {
    return source.history_complete ? '공개된 이전 공지 모두 가져옴' : !source.last_attempt ? '아직 가져오지 않음' : `이전 공지 ${source.next_page}쪽부터 이어받기`;
  }
</script>

<div class="source-manager" aria-label="정보원 관리" aria-busy={loading || busy}>
  <!-- The phone first says what device sync brings (PHASE6-PLAN §2.3): the tasks, not the course notices. -->
  {#if isAndroid && extension === 'cybercampus' && serverFetches}<p class="phone-sync-first" id="cybercampus-sync-first">Rhythm 계정의 서버가 가져온 강의 공지와 과제·마감이 이 휴대폰에 옵니다. 첨부 파일은 공지를 열 때 서버에서 받습니다.</p>
  {:else if isAndroid && extension === 'cybercampus'}<p class="phone-sync-first" id="cybercampus-sync-first">기기 동기화를 켰다면 데스크톱에서 가져온 과제와 마감이 이 휴대폰에도 옵니다. 강의 공지와 첨부 파일은 동기화하지 않으니, 휴대폰에서도 보려면 아래에 로그인을 저장하고 강좌를 구독한 뒤 새로고침합니다.</p>{/if}
  {#if collected && !serverFetches}
  <div class="collect-bar">
    <button class="button small" disabled={locked || !subscribed.length} onclick={() => start('refresh')}>새로고침</button>
    <button class="button secondary small" disabled={locked || !subscribed.length} onclick={() => start('resources')}>자료 모두 내려받기</button>
    <Hint label="가져오기">저장한 로그인으로 본인 강좌의 공지와 과제·마감을 가져옵니다. 구독만으로는 아무것도 가져오지 않습니다. 중단해도 지금까지 저장한 자료는 남고, 다시 누르면 이어갑니다. 처음 가져오는 기록은 새 소식으로 세지 않습니다. 자료 모두 내려받기는 아직 받지 못한 첨부 파일과 이미지를 한 번에 최대 256 MB까지 받고, 다시 누르면 이어서 받습니다. 어떤 접근 제한도 우회하지 않습니다.</Hint>
    <span class="collect-status" role="status" aria-live="polite">
      {#if status?.running}<Icon name="refresh" size={14} />{runningLabel(status)}{:else if !loading}구독 {subscribed.length}개{/if}
    </span>
    {#if status?.running}<button class="text-button" disabled={busy} aria-label="가져오기 중단" onclick={cancel}>중단</button>{/if}
  </div>
  {#if isAndroid && status?.running}<p class="footnote" id="cybercampus-keep-open">{PHONE_IMPORT_KEEP_OPEN}</p>{/if}
  {/if}
  {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
  <p class="archive-feedback" role="status">{feedback}</p>
  {#if loading && !sources.length}<p class="loading" role="status">게시판 목록을 불러오는 중입니다…</p>{/if}

  {#snippet tile(source: SourceInfo, organization: string)}
    {@const own = source.family === 'cybercampus'}
    {@const running = own && status?.running && status.active.some((board) => board.source_id === source.id)}
    {@const alert = own ? source.last_error && '최근 가져오기 오류' : source.feed?.failing && '서버가 계속 가져오지 못하는 게시판'}
    <li class="board-tile" class:on={source.selected} class:unsupported={!source.supported}>
      <button class="board-switch" role="switch" aria-checked={source.selected} aria-label={`${organization} ${source.name} 구독`} aria-describedby={alert ? `board-alert-${source.id}` : undefined} disabled={switchesLocked || !source.supported} onclick={() => subscribe(source)}>
        <span class="board-mark" aria-hidden="true">{#if source.subscribed}<Icon name="check" size={13} />{/if}</span>
        <span class="board-name">{source.name}</span>
        {#if running}<span class="board-state spinning" aria-hidden="true"><Icon name="refresh" size={14} /></span>
        {:else if alert}<span class="board-state alert" aria-hidden="true"><Icon name="warning" size={14} /></span>{/if}
      </button>
      {#if alert}<span class="sr-only" id={`board-alert-${source.id}`}>{alert}</span>{/if}
      {#if source.supported && !own}
        <button class="board-info" popovertarget={`board-${source.id}`} aria-label={`${organization} ${source.name} 상태`}><Icon name="info" size={15} /></button>
        <Popover sheet={isAndroid} id={`board-${source.id}`} label={`${source.name} 상태`} wide>
          <p class="popover-title">{source.name}</p>
          {#if source.feed}
            <p>{feedLabel(source.feed)}</p>
            <dl class="popover-facts"><div><dt>서버 마지막 수집</dt><dd>{archiveDate(source.feed.last_success_at, clock.format)}</dd></div></dl>
          {:else}<p>아직 공지 피드에서 이 게시판 소식을 받지 않았습니다.</p>{/if}
          <code class="popover-code">{source.url}</code>
        </Popover>
      {:else if source.supported}
        <button class="board-info" popovertarget={`board-${source.id}`} aria-label={`${organization} ${source.name} 상태`}><Icon name="info" size={15} /></button>
        <Popover sheet={isAndroid} id={`board-${source.id}`} label={`${source.name} 상태`} wide>
          <p class="popover-title">{source.name}</p>
          <p>{sourceStatus(source.status)} · {historyLabel(source)}</p>
          <dl class="popover-facts"><div><dt>마지막 시도</dt><dd>{archiveDate(source.last_attempt, clock.format)}</dd></div><div><dt>마지막 성공</dt><dd>{archiveDate(source.last_success, clock.format)}</dd></div>
            {#if source.discovered || source.archived || source.failed || source.status === 'running'}<div><dt>최근 시도</dt><dd>발견 {source.discovered} · 보관 {source.archived} · 실패 {source.failed}</dd></div>{/if}</dl>
          {#if source.last_error}<p class="archive-error">{archiveError(source.last_error)}</p>{/if}
          {#if source.skipped_count}
            <p class="popover-subtitle">가져오지 못한 공지 {source.skipped_count}건</p>
            <p>원문을 읽지 못해 건너뛰었고, 나머지 공지는 계속 가져왔습니다.</p>
            <ul class="skipped-list">
              {#each source.skipped as item (item.external_id)}
                <li><button class="text-button" onclick={() => openOriginal(item.url)}>공지 {item.external_id} 원문 열기</button><span>{item.archived ? '이전에 보관한 내용은 그대로 읽을 수 있습니다.' : archiveError(item.reason)}</span></li>
              {/each}
            </ul>
            {#if source.skipped_count > source.skipped.length}<p class="footnote">최근 {source.skipped.length}건만 표시합니다.</p>{/if}
          {/if}
          {#if source.subscribed}<div class="popover-actions"><button class="button secondary small" disabled={locked} onclick={() => start('refresh', [source.id])}>새로고침</button>{#if source.skipped_count}<button class="button secondary small" disabled={locked} onclick={() => start('skipped', [source.id])}>가져오지 못한 공지 다시 시도</button>{/if}</div>{/if}
          <code class="popover-code">{source.url}</code>
        </Popover>
      {/if}
    </li>
  {/snippet}

  {#snippet group(node: GroupNode, level: number)}
    {@const on = node.total.filter((source) => source.subscribed).length}
    <section class="board-group" class:off={!node.group.enabled} data-level={level} role="group" aria-labelledby={`board-group-${node.group.id}`}>
      <div class="board-group-head">
        <span class="board-group-name" id={`board-group-${node.group.id}`} role="heading" aria-level={level + 2}>{node.group.name}</span>
        <span class="board-group-count">{node.group.enabled ? `구독 ${on}/${node.total.length}` : `꺼짐 · 게시판 ${node.total.length}개`}</span>
        <button class="switch" class:on={node.group.enabled} role="switch" aria-checked={node.group.enabled} aria-label={`${node.group.name} 전체`} disabled={switchesLocked} onclick={() => setGroup(node)}><span></span></button>
      </div>
      {#if node.group.enabled}
        {#if node.boards.length}
          {@const own = node.boards.filter((source) => source.subscribed).length}
          <button class="text-button board-picker" aria-expanded={expanded[node.group.id] ?? false} aria-controls={`board-picker-${node.group.id}`} onclick={() => expanded[node.group.id] = !expanded[node.group.id]}>{expanded[node.group.id] ? '게시판 접기' : '게시판 고르기'} <span class="muted">{own}/{node.boards.length}</span></button>
          {#if expanded[node.group.id]}<ul class="board-grid" id={`board-picker-${node.group.id}`} aria-label={`${node.group.name} 게시판`}>{#each node.boards as source (source.id)}{@render tile(source, node.group.name)}{/each}</ul>{/if}
        {/if}
        {#if node.children.length && level > 1}
          {@const open = childrenOpen[node.group.id] ?? false}
          <button class="text-button board-picker" aria-expanded={open} aria-controls={`board-children-${node.group.id}`} onclick={() => childrenOpen[node.group.id] = !open}>{open ? '하위 그룹 접기' : '하위 그룹 보기'} <span class="muted">{node.children.length}개</span></button>
        {/if}
        {#if node.children.length && (level === 1 || childrenOpen[node.group.id])}
          <div class="board-children" id={`board-children-${node.group.id}`}>{#each node.children as child (child.group.id)}{@render group(child, level + 1)}{/each}</div>
        {/if}
      {/if}
    </section>
  {/snippet}

  {#each tree as node (node.group.id)}{@render group(node, 1)}{/each}

  {#each supportedGroups as [organization, members] (organization)}
    <h3 class="settings-group-title">{organizationLabel(organization)}</h3>
    <ul class="board-grid" aria-label={organization}>{#each members as source (source.id)}{@render tile(source, organization)}{/each}</ul>
    {#if members.some((source) => source.family === 'cybercampus')}<CybercampusSettings {locked} onserver={(on) => { serverFetches = on; }} />{/if}
  {/each}

  {#if unsupportedCount}
    <details class="board-unsupported">
      <summary>미지원 게시판 {unsupportedCount}개</summary>
      <p class="footnote">원문 수집을 확인하지 못한 게시판은 구독할 수 없습니다.</p>
      {#each unsupportedGroups as [organization, members] (organization)}
        <h3 class="settings-group-title">{organizationLabel(organization)}</h3>
        <ul class="board-grid" aria-label={organization}>{#each members as source (source.id)}{@render tile(source, organization)}{/each}</ul>
      {/each}
    </details>
  {/if}
</div>

<style>
  .phone-sync-first { margin: 0 4px 4px; color: var(--secondary); font-size: 14px; line-height: 1.6; word-break: keep-all; }
</style>

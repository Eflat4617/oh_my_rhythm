<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerEstimationGroup, PlannerEstimationItem, PlannerEstimationProfile, PlannerEstimationReset, PlannerTemplate, PlannerTemplatePage } from './types';
  import { confirmAction } from './confirm';
  import { confidenceLabel, dayLabel, durationLabel, ESTIMATION_MIN_SAMPLES, estimationRatio, estimationStandings, leanText, plannerError, plannerErrorCode, ratioLabel, stepKinds, zonedParts, type EstimationStanding } from './planner';
  import Icon from './Icon.svelte';
  import PlannerTemplates from './PlannerTemplates.svelte';
  import { backLayer } from './back';
  import { fade } from './motion';
  import { isAndroid } from './platform';

  // 내 패턴 (PHASE3-PLAN C15, SERVER-SPEC §3.14, §6.6), which the 할 일 page
  // shows in place of its list: what the reviews of finished focus taught
  // learning, in numbers and words. The counted samples' actual time against
  // their estimates, the step-kind (and template) groups with the correction
  // each applies, and every sample, newest first, which can be left out of
  // learning and taken back; all of them can be forgotten. Only 계획 세우기's
  // tasks have a group, so a task made on the 할 일 page is compared but never
  // corrected, and the words promise no more than that. Each write recomputes
  // learning, so the whole profile is read again after it. Templates saved
  // from goals (DECISIONS D30) name their groups and are listed to rename or
  // delete (PlannerTemplates); a group of a deleted template stays, unnamed.
  let { zone, onclose }: {
    // The owner's zone, for the day a sample was left.
    zone: string;
    onclose: () => void;
  } = $props();

  const PAGE = 20;
  const STALE = '그사이 다른 곳에서 이 기록이 바뀌어 내 패턴을 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.';
  const STANDINGS: Record<EstimationStanding, string> = {
    counted: '반영 중', outlier: '평소와 달라 빠짐', excluded: '직접 뺌', superseded: '최근 기록만 셈',
  };

  let profile = $state<PlannerEstimationProfile | null>(null);
  // The saved templates, by name; null until read, or when the read failed.
  let templates = $state<PlannerTemplate[] | null>(null);
  let loading = $state(true);
  let busy = $state(false);
  let error = $state('');
  let feedback = $state('');
  let shown = $state(PAGE);
  let heading = $state<HTMLHeadingElement>();
  let summary = $state<HTMLHeadingElement>();
  let active = true;

  let items = $derived(profile?.items ?? []);
  let standings = $derived(estimationStandings(items));
  let counted = $derived(items.filter((item) => standings.get(item.feedback_id) === 'counted'));
  let ratio = $derived(estimationRatio(items, standings));
  // Templates first, then the kinds, each the most samples first.
  let groups = $derived([...profile?.groups ?? []].sort((a, b) => (a.dimension === b.dimension ? 0 : a.dimension === 'template' ? -1 : 1) || b.sample_count - a.sample_count));
  // Counted samples of tasks made outside 계획 세우기: no group, so no correction.
  let ungrouped = $derived(counted.filter((item) => item.template_id === null && item.task_kind === null).length);

  // On the phone the back button leaves for the list as 할 일 목록 does (lib/back.ts, PHASE6-PLAN §2.1).
  onMount(() => isAndroid ? backLayer(() => onclose()) : undefined);

  onMount(() => {
    void load().then(() => heading?.focus());
    return () => { active = false; };
  });

  async function allTemplates(): Promise<PlannerTemplate[]> {
    const items: PlannerTemplate[] = [];
    let cursor: string | null = null;
    do {
      const query: { limit: number; cursor?: string } = cursor ? { limit: 100, cursor } : { limit: 100 };
      const page: PlannerTemplatePage = await invoke<PlannerTemplatePage>('planner_list_templates', { query });
      items.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    return items;
  }

  async function load() {
    try {
      // Without the templates their groups go unnamed and the list says so.
      const [fresh, saved] = await Promise.all([invoke<PlannerEstimationProfile>('planner_get_estimation_profile'), allTemplates().catch(() => null)]);
      if (!active) return;
      profile = fresh;
      templates = saved;
      error = '';
    } catch (reason) {
      if (active) error = profile ? `내 패턴을 다시 불러오지 못했습니다. ${plannerError(reason)}` : '내 패턴을 불러오지 못했습니다. 잠시 뒤 다시 시도해 주세요.';
    } finally {
      if (active) loading = false;
    }
  }

  async function retry() {
    loading = true;
    await load();
  }

  function itemTitle(item: PlannerEstimationItem): string {
    return item.task_title ?? '삭제한 할 일';
  }

  function itemDay(item: PlannerEstimationItem): string {
    return dayLabel(zonedParts(Date.parse(item.created_at), zone).date);
  }

  function standingText(item: PlannerEstimationItem): string {
    const standing = standings.get(item.feedback_id) ?? 'superseded';
    if (standing !== 'outlier') return STANDINGS[standing];
    if (item.estimated_p50 <= 0) return '예상 시간이 없어 빠짐';
    return item.actual_focus_min <= 0 ? '집중한 시간이 없어 빠짐' : STANDINGS.outlier;
  }

  function savedTemplate(group: PlannerEstimationGroup): PlannerTemplate | undefined {
    return templates?.find((template) => template.id === group.template_id);
  }

  function groupTitle(group: PlannerEstimationGroup): string {
    if (group.task_kind) return `${stepKinds[group.task_kind]} 단계`;
    const template = savedTemplate(group);
    if (template) return `틀 · ${template.name}`;
    return templates ? '지운 틀' : '틀';
  }

  // After a template was renamed or deleted, or a stale write: everything again.
  async function templatesChanged(message: string) {
    await load();
    feedback = message;
  }

  // What the group's correction does to an estimate's usual time.
  function groupNote(group: PlannerEstimationGroup): string {
    const percent = Math.round(Math.abs(group.stats.p50_ratio - 1) * 100);
    const what = group.dimension === 'template' ? '이 틀로 만든 할 일은' : '이 종류의 단계는';
    if (!percent) return `${what} 보통 시간을 그대로 둡니다.`;
    return `${what} 보통 시간을 ${percent}% ${group.stats.p50_ratio > 1 ? '늘려' : '줄여'} 잡습니다.`;
  }

  // Leaves a sample out of learning, or takes it back; the switch shows the backend's state.
  async function toggle(item: PlannerEstimationItem) {
    if (busy) return;
    busy = true;
    error = '';
    feedback = '';
    const excluded = !item.excluded;
    try {
      const updated = await invoke<PlannerEstimationItem>('planner_update_estimation_feedback', { id: item.feedback_id, patch: { excluded }, expectedVersion: item.version });
      if (!active) return;
      // The answer stands in until the whole profile is read again.
      if (profile) profile.items = profile.items.map((each) => each.feedback_id === updated.feedback_id ? updated : each);
      feedback = excluded ? '이 기록을 통계에서 뺐습니다.' : '이 기록을 다시 통계에 넣었습니다.';
      await load();
    } catch (reason) {
      if (!active) return;
      const code = plannerErrorCode(reason);
      const message = code === 'version_conflict' ? STALE : plannerError(reason);
      if (code === 'version_conflict' || code === 'not_found') await load();
      error = message;
    } finally {
      busy = false;
    }
  }

  async function reset(scope: PlannerEstimationReset, question: string, ok: string) {
    if (busy) return;
    let confirmed = false;
    try { confirmed = await confirmAction(question, ok); }
    catch { error = '확인 창을 열지 못해 기록을 지우지 않았습니다.'; return; }
    if (!confirmed || !active) return;
    busy = true;
    error = '';
    feedback = '';
    try {
      const fresh = await invoke<PlannerEstimationProfile>('planner_reset_estimation', { reset: scope });
      if (!active) return;
      profile = fresh;
      shown = PAGE;
      feedback = '학습 기록을 지웠습니다. 학습으로 바뀐 예상 시간은 처음 값으로 돌아갔습니다.';
      await tick();
      summary?.focus();
    } catch (reason) {
      if (!active) return;
      error = plannerError(reason);
      if (plannerErrorCode(reason) === 'not_found') await load();
    } finally {
      busy = false;
    }
  }

  function resetAll() {
    void reset({ scope: 'all' }, `모든 학습 기록을 지울까요? 기록 ${items.length}개가 지워지고, 학습으로 바뀐 예상 시간은 처음 값으로 돌아갑니다. 지운 기록은 되돌릴 수 없고, 이미 확정한 일정은 바뀌지 않습니다.`, '모두 지우기');
  }

  function resetTemplate(group: PlannerEstimationGroup) {
    const count = items.filter((item) => item.template_id === group.template_id).length;
    void reset({ scope: 'template', template_id: group.template_id! }, `이 틀의 학습 기록을 지울까요? 기록 ${count}개가 지워지고, 이 틀로 만든 할 일의 예상 시간은 처음 값으로 돌아갑니다. 지운 기록은 되돌릴 수 없습니다.`, '지우기');
  }
</script>

<section class="patterns" aria-labelledby="patterns-title" aria-busy={loading || busy} in:fade>
  <div class="patterns-head">
    <button class="text-button patterns-back" id="patterns-back" onclick={onclose}><Icon name="arrow" size={14} />할 일 목록</button>
    <h2 class="patterns-title" id="patterns-title" bind:this={heading} tabindex="-1">내 패턴</h2>
    <p class="patterns-lede">집중을 끝내고 남긴 회고에서 실제로 걸린 시간을 예상 시간과 비교합니다. 회고 메모는 쓰지 않고 시간만 봅니다.</p>
  </div>
  <p class="archive-feedback" role="status" aria-live="polite">{feedback}</p>
  {#if error}<p class="archive-error" role="alert">{error}{#if !profile}<button class="text-button" disabled={loading} onclick={() => void retry()}>다시 시도</button>{/if}</p>{/if}
  {#if loading && !profile}<p class="loading" role="status">내 패턴을 불러오는 중입니다…</p>
  {:else if profile}
    <section class="patterns-part" aria-labelledby="patterns-summary">
      <h3 class="settings-group-title" id="patterns-summary" bind:this={summary} tabindex="-1">예상과 실제</h3>
      <dl class="patterns-facts">
        <div><dt>반영된 기록</dt><dd>{profile.sample_count}개</dd></div>
        <div><dt>신뢰도</dt><dd>{confidenceLabel(profile.confidence)}</dd></div>
        {#if ratio !== null}<div><dt>실제 ÷ 예상</dt><dd>{ratioLabel(ratio)}</dd></div>{/if}
      </dl>
      {#if ratio !== null}
        <p class="patterns-lean">{leanText(ratio)}</p>
        <p class="footnote">반영된 기록 {counted.length}개의 실제 집중 시간 합을 예상 시간 합으로 나눈 값입니다.</p>
      {:else}
        <p class="patterns-lean">{items.length ? '아직 기록이 부족합니다.' : '아직 기록이 없습니다.'}</p>
        <p class="footnote">집중을 끝내고 회고를 남기면 실제로 걸린 시간이 기록됩니다. 반영된 기록이 {ESTIMATION_MIN_SAMPLES}개가 되면 예상과 실제를 비교해 보여 줍니다. 지금은 {counted.length}개입니다.</p>
      {/if}
    </section>

    <section class="patterns-part" aria-labelledby="patterns-uses">
      <h3 class="settings-group-title" id="patterns-uses">예상 시간에 쓰는 방법</h3>
      <ul class="patterns-uses">
        <li>계획 세우기로 만든 할 일은 같은 종류의 단계(준비·작업·검토·여유) 기록을 보고 예상 시간을 늘리거나 줄여 계획합니다.</li>
        <li>저장한 틀로 계획한 할 일은 그 틀의 기록이 있으면 그것을 먼저 봅니다.</li>
        <li>기록이 적을 때는 조금만 반영합니다. 기록이 n개면 n ÷ (n + {profile.shrinkage_k})만큼 반영합니다.</li>
        <li>같은 종류의 다른 기록이 3개 이상일 때, 평소와 크게 다른 기록(표준편차의 {profile.outlier_z_threshold.toLocaleString('ko-KR')}배 넘게 벗어남)은 자동으로 뺍니다.</li>
        <li>한 할 일에 회고가 여럿이면 가장 최근 것만 셉니다.</li>
        <li>할 일 페이지에서 직접 만든 할 일의 기록은 위의 비교에만 쓰고, 예상 시간을 고치지 않습니다.{#if ungrouped}{' '}지금 반영된 기록 가운데 {ungrouped}개가 그렇습니다.{/if}</li>
      </ul>
    </section>

    <section class="patterns-part" aria-labelledby="patterns-groups">
      <h3 class="settings-group-title" id="patterns-groups">종류별</h3>
      {#if groups.length}
        <ul class="patterns-groups" aria-labelledby="patterns-groups">
          {#each groups as group (group.key)}
            <li class="patterns-group">
              <div class="patterns-group-head">
                <span class="patterns-group-title">{groupTitle(group)}</span>
                <span class="notice-meta"><span>기록 {group.sample_count}개</span><span>신뢰도 {confidenceLabel(group.confidence)}</span></span>
              </div>
              <p class="patterns-figure">보통 시간 ×{Number(group.stats.p50_ratio.toFixed(2))} · 넉넉한 시간 ×{Number(group.stats.p90_ratio.toFixed(2))}</p>
              <p class="footnote">{groupNote(group)}</p>
              {#if group.dimension === 'template' && group.template_id && savedTemplate(group)}<button class="text-button danger patterns-reset" onclick={() => resetTemplate(group)}>이 틀의 기록 지우기</button>{/if}
            </li>
          {/each}
        </ul>
      {:else}
        <p class="muted">아직 종류별로 모인 기록이 없습니다. 계획 세우기로 만든 할 일을 집중해서 끝내고 회고를 남기면 종류별로 모입니다.</p>
      {/if}
    </section>

    {#if templates}<PlannerTemplates {templates} {zone} onchanged={templatesChanged} />
    {:else}
      <section class="patterns-part" aria-labelledby="patterns-templates-missing">
        <h3 class="settings-group-title" id="patterns-templates-missing">저장한 틀</h3>
        <p class="muted">저장한 틀을 불러오지 못했습니다. 내 패턴을 다시 열어 주세요.</p>
      </section>
    {/if}

    <section class="patterns-part" aria-labelledby="patterns-records">
      <h3 class="settings-group-title" id="patterns-records">기록 {#if items.length}<span class="patterns-count">{items.length}개</span>{/if}</h3>
      {#if items.length}
        <p class="footnote">회고마다 예상 시간과 실제 집중 시간입니다. 빼고 싶은 기록은 통계에서 빼고, 언제든 다시 넣을 수 있습니다.</p>
        <ul class="patterns-records" aria-label="회고 기록">
          {#each items.slice(0, shown) as item (item.feedback_id)}
            {@const standing = standings.get(item.feedback_id)}
            <li class="patterns-record" class:left={standing !== 'counted'}>
              <div class="patterns-record-body">
                <span class="patterns-record-title">{itemTitle(item)}</span>
                <span class="notice-meta">
                  <span>{itemDay(item)}</span>
                  <span>{item.estimated_p50 > 0 ? `예상 ${durationLabel(item.estimated_p50)}` : '예상 시간 없음'} → 실제 {durationLabel(item.actual_focus_min)}</span>
                  {#if item.ratio > 0}<span>{ratioLabel(item.ratio)}</span>{/if}
                  <span class="patterns-standing">{standingText(item)}</span>
                </span>
              </div>
              <button class="switch" class:on={!item.excluded} role="switch" aria-checked={!item.excluded} aria-label={`${itemTitle(item)} ${itemDay(item)} 기록을 통계에 포함`} onclick={() => void toggle(item)}><span></span></button>
            </li>
          {/each}
        </ul>
        {#if items.length > shown}<button class="text-button" onclick={() => shown += PAGE}>{Math.min(PAGE, items.length - shown)}개 더 보기</button>{/if}
        <button class="text-button danger patterns-reset" onclick={resetAll}>모든 학습 기록 지우기</button>
      {:else}
        <p class="muted">아직 기록이 없습니다.</p>
      {/if}
    </section>
  {/if}
</section>

<style>
  .patterns { display: grid; gap: 14px; }
  .patterns-head { display: grid; gap: 4px; justify-items: start; }
  .patterns-back { display: inline-flex; align-items: center; gap: 4px; }
  .patterns-back :global(svg) { transform: scaleX(-1); }
  .patterns-title { font-size: 17px; font-weight: 700; }
  .patterns-title:focus, .patterns-part h3:focus { outline: none; }
  .patterns-lede { font-size: 12.5px; color: var(--secondary); line-height: 1.6; word-break: keep-all; }
  .patterns .archive-feedback:empty { display: none; }
  .patterns-part { display: grid; gap: 6px; justify-items: start; }
  .patterns-part > * { justify-self: stretch; }
  .patterns-part > .text-button { justify-self: start; }
  .patterns-part .settings-group-title { margin-bottom: 0; }
  .patterns-facts { display: flex; flex-wrap: wrap; gap: 8px 28px; }
  .patterns-facts div { display: grid; gap: 2px; }
  .patterns-facts dt { font-size: 12px; color: var(--secondary); }
  .patterns-facts dd { font-size: 17px; font-weight: 650; font-variant-numeric: tabular-nums; }
  .patterns-lean { font-size: 14px; font-weight: 550; }
  .patterns-uses { display: grid; gap: 3px; padding-left: 18px; list-style: disc; font-size: 13px; color: var(--text-2); line-height: 1.6; word-break: keep-all; }
  .patterns-groups, .patterns-records { display: grid; gap: 2px; }
  .patterns-group { display: grid; gap: 3px; justify-items: start; padding: 8px 10px; border: 1px solid var(--line); border-radius: 8px; }
  .patterns-groups { gap: 6px; }
  .patterns-group-head { display: flex; flex-wrap: wrap; align-items: baseline; gap: 2px 10px; }
  .patterns-group-title { font-size: 14px; font-weight: 600; }
  .patterns-figure { font-size: 13px; font-variant-numeric: tabular-nums; }
  .patterns-group .footnote { margin: 0; }
  .patterns-count { margin-left: 4px; font-weight: 500; color: var(--secondary); font-variant-numeric: tabular-nums; }
  .patterns-record { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 10px; align-items: center; padding: 8px 10px; border-radius: 6px; }
  .patterns-record:hover { background: var(--hover); }
  .patterns-record-body { display: grid; gap: 3px; min-width: 0; }
  .patterns-record-title { font-size: 14px; font-weight: 550; overflow-wrap: anywhere; }
  .patterns-record.left .patterns-record-title { color: var(--secondary); }
  .patterns-standing { font-weight: 600; color: var(--secondary); }
  .patterns-record:not(.left) .patterns-standing { color: var(--text); }
  .patterns-reset { margin-top: 4px; }
  /* The phone (PHASE6-PLAN §2.1): the page's own view; text two steps up and controls a thumb can hit. */
  :global(:root[data-form=phone]) .patterns-back { min-height: 44px; margin-left: -4px; }
  :global(:root[data-form=phone]) .patterns-title { font-size: 20px; }
  :global(:root[data-form=phone]) .patterns-lede { font-size: 14px; }
  :global(:root[data-form=phone]) .patterns-facts dt { font-size: 13.5px; }
  :global(:root[data-form=phone]) .patterns-facts dd { font-size: 20px; }
  :global(:root[data-form=phone]) .patterns-lean,
  :global(:root[data-form=phone]) .patterns-group-title,
  :global(:root[data-form=phone]) .patterns-record-title { font-size: 16px; }
  :global(:root[data-form=phone]) .patterns-uses,
  :global(:root[data-form=phone]) .patterns-figure { font-size: 15px; }
  :global(:root[data-form=phone]) .patterns .footnote,
  :global(:root[data-form=phone]) .patterns .notice-meta { font-size: 13px; }
  :global(:root[data-form=phone]) .patterns .text-button { min-height: 44px; }
  :global(:root[data-form=phone]) .patterns-group { padding: 10px 12px; }
  :global(:root[data-form=phone]) .patterns-record { min-height: 56px; padding: 8px 4px; }
  /* A tap leaves :hover on the row touched. */
  :global(:root[data-form=phone]) .patterns-record:hover { background: none; }
  /* The switch keeps its look; its touch area reaches 44 px around it. */
  :global(:root[data-form=phone]) .patterns-record .switch { position: relative; }
  :global(:root[data-form=phone]) .patterns-record .switch::before { content: ''; position: absolute; inset: -12px -6px; }
</style>

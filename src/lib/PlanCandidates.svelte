<script lang="ts">
  import type { PlannerCodedItem, PlannerPlan, PlannerPlanCandidate } from './types';
  import { clock } from './clock.svelte';
  import { addDays, blockTime, dayLabel, durationLabel, explanationText, policies, spanLabel, zonedParts, type PlanWords } from './planner';
  import Icon from './Icon.svelte';
  import { isAndroid } from './platform';

  // 일정안 (PHASE2-PLAN §2.8, SERVER-SPEC §3.7): a plan's candidates side by
  // side as a radio group, one card each with its way of laying the work out,
  // the day it ends, three figures and its risk in words; under them the picked
  // candidate's blocks by day and why the scheduler laid them out so. Codes
  // become Korean here (planner.ts); titles come from the tasks the screen holds.
  let { plan, picked, titles, due, disabled, onpick }: {
    plan: PlannerPlan;
    picked: string | null;
    /** Task titles by id. */
    titles: Record<string, string>;
    /** Whether a task has a due: slack runs to it, otherwise to the horizon's end. */
    due: boolean;
    disabled: boolean;
    onpick: (id: string) => void;
  } = $props();

  type Risk = 'unplaced' | 'late' | 'blocked' | 'tight' | 'ok';
  const riskIcons: Record<Risk, string> = { unplaced: 'warning', late: 'warning', blocked: 'warning', tight: 'info', ok: 'check' };
  // The card already says the policy; a zero shortfall says nothing.
  const quiet = (item: PlannerCodedItem) => item.code === 'policy_summary'
    || (item.code === 'unplaced_minutes' && item.params.deficitMin === 0) || (item.code === 'capacity_deficit' && item.params.capacityDeficitMin === 0);

  let words = $derived<PlanWords>({ zone: plan.time_zone, format: clock.format, title: (id) => titles[id] });
  let cards = $derived.by(() => {
    const figures = plan.candidates.map((candidate) => {
      const ends = candidate.blocks.map((block) => Date.parse(block.end_at));
      return {
        candidate,
        finish: ends.length ? finishDay(Math.max(...ends)) : null,
        days: new Set(candidate.blocks.map((block) => zonedParts(Date.parse(block.start_at), plan.time_zone).date)).size,
        risk: riskOf(candidate),
      };
    });
    return figures.map((card, index) => ({ ...card, lead: leadOf(card, figures.filter((_, other) => other !== index)) }));
  });
  let chosen = $derived(plan.candidates.find((candidate) => candidate.id === picked) ?? null);
  let days = $derived.by(() => {
    const out: { date: string; blocks: { key: string; time: string; title: string }[] }[] = [];
    for (const block of chosen?.blocks ?? []) {
      const { date, time } = blockTime(block.start_at, block.end_at, plan.time_zone, clock.format);
      let day = out.find((item) => item.date === date);
      if (!day) out.push(day = { date, blocks: [] });
      day.blocks.push({ key: `${block.task_id}:${block.start_at}`, time, title: titles[block.task_id] ?? '할 일' });
    }
    return out;
  });
  let reasons = $derived((chosen?.explanation_items ?? [])
    .filter((item) => !quiet(item))
    .map((item) => explanationText(item, words))
    .filter((line): line is string => line !== null));
  let note = $derived.by(() => {
    const lines = (plan.candidates[0]?.diversity_note_items ?? []).map((item) => explanationText(item, words));
    return lines.length && lines.every((line) => line !== null) ? lines.join(' ') : '';
  });

  // The day a schedule ends on: an end at midnight is the day before.
  function finishDay(end: number): string {
    const parts = zonedParts(end, plan.time_zone);
    return parts.time === '00:00' ? addDays(parts.date, -1) : parts.date;
  }

  // The worst that applies: work left out, an end past a due, another broken rule, room only for the usual estimates.
  function riskOf(candidate: PlannerPlanCandidate): Risk {
    if (candidate.deficit_min > 0) return 'unplaced';
    if (candidate.metrics.min_slack_min < 0) return 'late';
    if (!candidate.feasible) return 'blocked';
    return candidate.metrics.p90_coverage_ratio < 1 ? 'tight' : 'ok';
  }

  function riskText(candidate: PlannerPlanCandidate, risk: Risk): string {
    if (risk === 'unplaced') return `${spanLabel(Math.ceil(candidate.deficit_min))}은 넣을 자리가 없습니다.`;
    if (risk === 'late') return `마감을 ${spanLabel(Math.ceil(-candidate.metrics.min_slack_min))} 넘깁니다.`;
    if (risk === 'blocked') return '지켜야 할 규칙에 어긋나는 곳이 있어 그대로 확정할 수 없습니다.';
    if (risk === 'tight') return `보통 걸리는 시간으로는 맞지만 넉넉하게 잡으면 ${Math.floor(candidate.metrics.p90_coverage_ratio * 100)}%만 들어갑니다.`;
    return '넉넉하게 잡은 시간까지 모두 들어갑니다.';
  }

  // What a candidate alone does best: ends first, has the lightest heaviest day, or switches least.
  function leadOf(own: { candidate: PlannerPlanCandidate; finish: string | null }, others: { candidate: PlannerPlanCandidate; finish: string | null }[]): string {
    if (!others.length) return '';
    const finish = own.finish;
    if (finish && others.every((other) => other.finish !== null && other.finish > finish)) return '가장 빨리 끝남';
    if (others.every((other) => other.candidate.metrics.max_daily_load_min > own.candidate.metrics.max_daily_load_min)) return '하루 부담이 가장 적음';
    if (others.every((other) => other.candidate.metrics.context_switches > own.candidate.metrics.context_switches)) return '전환이 가장 적음';
    return '';
  }

  // The phone shows one candidate at a time (PHASE6-PLAN §2.1): segments 일정안 1·2·3 pick it, and a
  // line per other candidate says how the one shown differs from it in the figures the cards give.
  const phone = isAndroid;
  let shown = $derived(cards.find((card) => card.candidate.id === picked) ?? null);
  let differences = $derived.by(() => {
    if (!shown) return [];
    const own = shown;
    return cards.flatMap((other, index) => other === own ? [] : [differenceLine(own, other, index + 1)]);
  });

  type Card = { candidate: PlannerPlanCandidate; finish: string | null; days: number };

  // "일정안 2보다 1일 빨리 끝남 · 하루 최대 30분 적음", or that the figures are the same.
  function differenceLine(own: Card, other: Card, number: number): string {
    const parts: string[] = [];
    if (own.finish && other.finish && own.finish !== other.finish) {
      const days = Math.round((Date.parse(own.finish) - Date.parse(other.finish)) / 86_400_000);
      parts.push(days < 0 ? `${-days}일 빨리 끝남` : `${days}일 늦게 끝남`);
    }
    const load = Math.round(own.candidate.metrics.max_daily_load_min) - Math.round(other.candidate.metrics.max_daily_load_min);
    if (load) parts.push(`하루 최대 ${durationLabel(Math.abs(load))} ${load < 0 ? '적음' : '많음'}`);
    const switches = own.candidate.metrics.context_switches - other.candidate.metrics.context_switches;
    if (switches) parts.push(`할 일 전환 ${Math.abs(switches)}번 ${switches < 0 ? '적음' : '많음'}`);
    const spread = own.days - other.days;
    if (spread) parts.push(`나눈 날 ${Math.abs(spread)}일 ${spread < 0 ? '적음' : '많음'}`);
    // 과 after a number read with a final consonant (일, 삼, 육, 칠, 팔, 영), 와 otherwise.
    return parts.length ? `일정안 ${number}보다 ${parts.join(' · ')}` : `일정안 ${number}${'013678'.includes(String(number).slice(-1)) ? '과' : '와'} 같은 수치`;
  }

  // Slack can be negative and carry a fraction: whole minutes, rounded toward the worse.
  function slack(minutes: number): string {
    return minutes < 0 ? `−${spanLabel(Math.ceil(-minutes))}` : spanLabel(Math.floor(minutes));
  }
</script>

<!-- A card's content: the desktop's radio label and the phone's one card shown. -->
{#snippet cardBody(card: (typeof cards)[number], id: string)}
  {@const candidate = card.candidate}
  <span class="plan-option-summary" id={`${id}-summary`}>{policies[candidate.policy]?.summary ?? ''}</span>
  <span class="plan-option-figures" id={`${id}-figures`}>
    <span class="plan-figure plan-finish"><span class="plan-figure-label">끝나는 날</span><span class="plan-figure-value">{card.finish ? dayLabel(card.finish) : '넣지 못함'}</span></span>
    <span class="plan-figure"><span class="plan-figure-label">{due ? '마감까지 여유' : '기간 끝까지 여유'}</span><span class="plan-figure-value">{slack(candidate.metrics.min_slack_min)}</span></span>
    <span class="plan-figure"><span class="plan-figure-label">하루 최대</span><span class="plan-figure-value">{durationLabel(Math.round(candidate.metrics.max_daily_load_min))}</span></span>
    <span class="plan-figure"><span class="plan-figure-label">할 일 전환</span><span class="plan-figure-value">{candidate.metrics.context_switches}번</span></span>
    <span class="plan-figure"><span class="plan-figure-label">나눈 날</span><span class="plan-figure-value">{card.days}일</span></span>
  </span>
  <span class="plan-option-risk" class:warn={card.risk !== 'ok' && card.risk !== 'tight'} id={`${id}-risk`}><Icon name={riskIcons[card.risk]} size={14} /><span>{riskText(candidate, card.risk)}</span></span>
{/snippet}

{#if phone}
  <div class="plan-segments" role="radiogroup" aria-label="일정안">
    {#each cards as card, index (card.candidate.id)}
      {@const candidate = card.candidate}
      {@const id = `plan-option-${candidate.id}`}
      <label class="plan-segment" class:picked={candidate.id === picked} class:off={disabled}>
        <input type="radio" name="plan-option" value={candidate.id} checked={candidate.id === picked} {disabled}
          aria-describedby={candidate.id === picked ? `plan-shown-name ${id}-summary ${id}-figures ${id}-risk` : undefined} onchange={() => onpick(candidate.id)} />
        <span class="plan-segment-number">일정안 {index + 1}</span>
        <span class="plan-segment-policy">{policies[candidate.policy]?.label ?? candidate.policy}</span>
      </label>
    {/each}
  </div>
  {#if shown}
    {@const id = `plan-option-${shown.candidate.id}`}
    <div class="plan-option plan-shown" aria-label={`일정안 ${cards.indexOf(shown) + 1}`} role="group">
      <span class="plan-option-head">
        <span class="plan-option-name" id="plan-shown-name">{policies[shown.candidate.policy]?.label ?? shown.candidate.policy}</span>
        {#if shown.lead}<span class="plan-option-lead">{shown.lead}</span>{/if}
      </span>
      {@render cardBody(shown, id)}
    </div>
    {#if differences.length}
      <ul class="plan-differences" aria-label="다른 일정안과 다른 점">{#each differences as line (line)}<li>{line}</li>{/each}</ul>
    {/if}
  {/if}
{:else}
<div class="plan-options" role="radiogroup" aria-label="일정안">
  {#each cards as card (card.candidate.id)}
    {@const candidate = card.candidate}
    {@const id = `plan-option-${candidate.id}`}
    {@const policy = policies[candidate.policy]}
    <label class="plan-option" class:picked={candidate.id === picked} class:off={disabled}>
      <span class="plan-option-head">
        <input type="radio" name="plan-option" value={candidate.id} checked={candidate.id === picked} {disabled}
          aria-labelledby={`${id}-name`} aria-describedby={`${id}-summary ${id}-figures ${id}-risk`} onchange={() => onpick(candidate.id)} />
        <span class="plan-option-name" id={`${id}-name`}>{policy?.label ?? candidate.policy}</span>
        {#if card.lead}<span class="plan-option-lead">{card.lead}</span>{/if}
      </span>
      {@render cardBody(card, id)}
    </label>
  {/each}
</div>
{/if}
{#if note}<p class="plan-options-note">{note}</p>{/if}

{#if chosen}
  <section class="plan-picked" aria-labelledby="plan-picked-title">
    <h4 id="plan-picked-title">{policies[chosen.policy]?.label ?? chosen.policy} · 블록 {chosen.blocks.length}개</h4>
    {#if days.length}
      <ol class="plan-days">
        {#each days as day (day.date)}
          <li class="plan-day">
            <span class="plan-day-label" id={`plan-day-${day.date}`}>{dayLabel(day.date)}</span>
            <ul class="plan-blocks" aria-labelledby={`plan-day-${day.date}`}>
              {#each day.blocks as block (block.key)}<li><span class="plan-block-time">{block.time}</span><span class="plan-block-title">{block.title}</span></li>{/each}
            </ul>
          </li>
        {/each}
      </ol>
    {:else}
      <p class="muted">이 일정안에는 넣은 블록이 없습니다.</p>
    {/if}
    {#if reasons.length}
      <h5 id="plan-reasons">이렇게 짠 이유</h5>
      <ul class="plan-reasons" aria-labelledby="plan-reasons">{#each reasons as line, index (index)}<li>{line}</li>{/each}</ul>
    {/if}
  </section>
{/if}

<style>
  .plan-options { display: grid; grid-template-columns: repeat(auto-fit, minmax(190px, 1fr)); gap: 8px; }
  .plan-option { display: grid; gap: 8px; align-content: start; padding: 11px 12px 12px; border: 1px solid var(--line-strong); border-radius: 10px; background: var(--surface); cursor: pointer; }
  .plan-option:hover { background: var(--hover); }
  .plan-option.picked { border-color: var(--accent); background: var(--soft); box-shadow: inset 0 0 0 1px var(--accent); }
  .plan-option.off { cursor: default; }
  .plan-option:has(input:focus-visible) { outline: 2px solid var(--accent); outline-offset: 2px; }
  .plan-option-head { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 8px; }
  .plan-option-head input { margin: 0; accent-color: var(--accent-fill); }
  .plan-option-name { font-size: 13.5px; font-weight: 650; color: var(--text); }
  .plan-option-lead { padding: 1px 7px; border: 1px solid var(--line-strong); border-radius: 13px; font-size: 11px; font-weight: 600; color: var(--secondary); white-space: nowrap; }
  .plan-option-summary { font-size: 12px; line-height: 1.5; color: var(--secondary); word-break: keep-all; }
  .plan-option-figures { display: grid; grid-template-columns: 1fr 1fr; gap: 6px 10px; }
  .plan-figure { display: grid; gap: 1px; min-width: 0; }
  .plan-finish { grid-column: 1 / -1; }
  .plan-figure-label { font-size: 11px; font-weight: 600; color: var(--muted); }
  .plan-figure-value { font-size: 12.5px; color: var(--text); font-variant-numeric: tabular-nums; }
  .plan-finish .plan-figure-value { font-size: 15px; font-weight: 650; }
  .plan-option-risk { display: flex; align-items: flex-start; gap: 5px; font-size: 12px; line-height: 1.5; color: var(--text-2); word-break: keep-all; }
  .plan-option-risk :global(svg) { flex: none; margin-top: 2px; color: var(--accent); }
  .plan-option-risk.warn { color: var(--danger); }
  .plan-option-risk.warn :global(svg) { color: var(--danger); }
  .plan-options-note { margin-top: -4px; font-size: 12px; color: var(--muted); }
  .plan-picked { display: grid; gap: 8px; padding: 10px 12px; border: 1px solid var(--line); border-radius: 8px; background: var(--pane); }
  .plan-picked h4 { font-size: 12.5px; font-weight: 650; color: var(--text); }
  .plan-picked h5 { font-size: 12px; font-weight: 650; color: var(--secondary); }
  .plan-days { display: grid; gap: 6px; }
  .plan-day { display: grid; grid-template-columns: 104px minmax(0, 1fr); gap: 2px 10px; font-size: 12.5px; }
  .plan-day-label { color: var(--secondary); font-variant-numeric: tabular-nums; }
  .plan-blocks { display: grid; gap: 2px; }
  .plan-blocks li { display: flex; flex-wrap: wrap; gap: 0 10px; }
  .plan-block-time { min-width: 128px; color: var(--text-2); font-variant-numeric: tabular-nums; }
  .plan-block-title { min-width: 0; color: var(--text); overflow-wrap: anywhere; }
  .plan-reasons { display: grid; gap: 2px; padding-left: 16px; list-style: disc; font-size: 12.5px; color: var(--text-2); line-height: 1.55; }
  @media (max-width: 640px) {
    .plan-day { grid-template-columns: 1fr; }
    .plan-block-time { min-width: 0; }
  }
  /* The phone (PHASE6-PLAN §2.1): one candidate at a time under segments, the differences under it, text two steps up. */
  :global(:root[data-form=phone]) .plan-segments { display: grid; grid-auto-flow: column; grid-auto-columns: minmax(0, 1fr); gap: 2px; padding: 2px; border: 1px solid var(--line); border-radius: 9px; background: var(--sidebar); }
  :global(:root[data-form=phone]) .plan-segment { position: relative; display: grid; justify-items: center; align-content: center; gap: 1px; min-height: 52px; padding: 5px 4px; border-radius: 7px; text-align: center; cursor: pointer; }
  :global(:root[data-form=phone]) .plan-segment.picked { background: var(--surface); box-shadow: 0 1px 3px #0000000a; }
  :global(:root[data-form=phone]) .plan-segment.off { cursor: default; }
  :global(:root[data-form=phone]) .plan-segment input[type=radio] { position: absolute; inset: 0; width: 100%; height: 100%; margin: 0; opacity: 0; cursor: inherit; }
  :global(:root[data-form=phone]) .plan-segment:has(input:focus-visible) { outline: 2px solid var(--accent); outline-offset: 1px; }
  :global(:root[data-form=phone]) .plan-segment-number { font-size: 15px; font-weight: 650; color: var(--text); font-variant-numeric: tabular-nums; }
  :global(:root[data-form=phone]) .plan-segment.picked .plan-segment-number { color: var(--accent); }
  :global(:root[data-form=phone]) .plan-segment-policy { max-width: 100%; font-size: 12.5px; color: var(--secondary); overflow-wrap: anywhere; }
  :global(:root[data-form=phone]) .plan-shown { padding: 14px; cursor: default; }
  :global(:root[data-form=phone]) .plan-shown:hover { background: var(--surface); }
  :global(:root[data-form=phone]) .plan-differences { display: grid; gap: 2px; margin-top: -4px; padding-left: 18px; list-style: disc; font-size: 14px; line-height: 1.55; color: var(--text-2); word-break: keep-all; }
  :global(:root[data-form=phone]) .plan-option-name { font-size: 16px; }
  :global(:root[data-form=phone]) .plan-option-lead { font-size: 12.5px; }
  :global(:root[data-form=phone]) .plan-option-summary,
  :global(:root[data-form=phone]) .plan-option-risk,
  :global(:root[data-form=phone]) .plan-picked h5,
  :global(:root[data-form=phone]) .plan-reasons { font-size: 14px; }
  :global(:root[data-form=phone]) .plan-figure-label { font-size: 12.5px; }
  :global(:root[data-form=phone]) .plan-figure-value,
  :global(:root[data-form=phone]) .plan-picked h4 { font-size: 15px; }
  :global(:root[data-form=phone]) .plan-finish .plan-figure-value { font-size: 19px; }
  :global(:root[data-form=phone]) .plan-options-note { font-size: 13.5px; }
  :global(:root[data-form=phone]) .plan-option-risk :global(svg) { margin-top: 3px; }
  :global(:root[data-form=phone]) .plan-day { grid-template-columns: 1fr; font-size: 14px; }
  :global(:root[data-form=phone]) .plan-block-time { min-width: 0; }
</style>

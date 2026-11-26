<script lang="ts">
  import { tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerStepKind, PlannerTemplate } from './types';
  import { confirmAction } from './confirm';
  import { dayLabel, durationLabel, plannerError, plannerErrorCode, stepKinds, zonedParts } from './planner';

  // 저장한 틀 (DECISIONS D30), a part of 내 패턴: the templates saved from
  // goals on the 할 일 page, each with its steps, to rename or delete.
  // Deleting one keeps the tasks planned with it and their learning; only the
  // next 계획 세우기 stops offering it. Every write names the version last
  // read (learning moves it too), and a stale one reads everything again.
  let { templates, zone, onchanged }: {
    templates: PlannerTemplate[];
    // The owner's zone, for the day a template was saved.
    zone: string;
    // After a write or a stale read: reads 내 패턴 and the templates again and shows `message`.
    onchanged: (message: string) => Promise<void>;
  } = $props();

  const STALE = '그사이 다른 곳에서 이 틀이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.';
  const GONE = '이 틀은 그사이 지워졌습니다.';

  // The template being renamed, and the name as typed.
  let renaming = $state<string | null>(null);
  let name = $state('');
  let busy = $state(false);
  let error = $state('');
  let heading = $state<HTMLHeadingElement>();

  function savedDay(template: PlannerTemplate): string {
    return dayLabel(zonedParts(Date.parse(template.created_at), zone).date);
  }

  function kindLabel(kind: string): string {
    return stepKinds[kind as PlannerStepKind] ?? kind;
  }

  async function startRename(template: PlannerTemplate) {
    if (busy) return;
    renaming = template.id;
    name = template.name;
    error = '';
    await tick();
    document.getElementById(`planner-template-name-${template.id}`)?.focus();
  }

  async function stopRename(id: string) {
    renaming = null;
    error = '';
    await tick();
    document.getElementById(`planner-template-rename-${id}`)?.focus();
  }

  // A stale write or a vanished template reads everything again and says so.
  async function refused(reason: unknown): Promise<boolean> {
    const code = plannerErrorCode(reason);
    if (code !== 'version_conflict' && code !== 'not_found') return false;
    renaming = null;
    await onchanged(code === 'version_conflict' ? STALE : GONE);
    return true;
  }

  async function rename(event: SubmitEvent, template: PlannerTemplate) {
    event.preventDefault();
    if (busy) return;
    busy = true;
    error = '';
    try {
      const renamed = await invoke<PlannerTemplate>('planner_rename_template', { id: template.id, name, expectedVersion: template.version });
      renaming = null;
      await onchanged(`틀 이름을 '${renamed.name}'(으)로 바꿨습니다.`);
      await tick();
      document.getElementById(`planner-template-rename-${template.id}`)?.focus();
    } catch (reason) {
      if (!(await refused(reason))) error = plannerError(reason);
    } finally {
      busy = false;
    }
  }

  async function remove(template: PlannerTemplate) {
    if (busy) return;
    let confirmed = false;
    try {
      confirmed = await confirmAction(`'${template.name}' 틀을 지울까요? 이 틀로 만든 할 일과 학습 기록은 그대로 남고, 다음 계획 세우기부터 이 틀을 보여 주지 않습니다.`, '지우기');
    } catch {
      error = '확인 창을 열지 못해 틀을 지우지 않았습니다.';
      return;
    }
    if (!confirmed) return;
    busy = true;
    error = '';
    try {
      await invoke('planner_delete_template', { id: template.id, expectedVersion: template.version });
      await onchanged(`'${template.name}' 틀을 지웠습니다.`);
      await tick();
      heading?.focus();
    } catch (reason) {
      if (!(await refused(reason))) error = plannerError(reason);
    } finally {
      busy = false;
    }
  }
</script>

<section class="templates-part" aria-labelledby="patterns-templates">
  <h3 class="settings-group-title" id="patterns-templates" bind:this={heading} tabindex="-1">저장한 틀 {#if templates.length}<span class="templates-count">{templates.length}개</span>{/if}</h3>
  {#if error && renaming === null}<p class="archive-error" role="alert">{error}</p>{/if}
  {#if templates.length}
    <p class="footnote">할 일 페이지의 목표에서 틀로 저장한 계획입니다. 비슷한 제목으로 계획을 세우면 이 틀로 단계를 채울지 묻습니다. 틀을 지워도 그 틀로 만든 할 일과 학습 기록은 남습니다.</p>
    <ul class="template-list" aria-label="저장한 틀">
      {#each templates as template (template.id)}
        <li class="template-row">
          {#if renaming === template.id}
            <form class="template-rename" onsubmit={(event) => void rename(event, template)}>
              <label class="template-field"><span class="field-label">새 이름</span><input id={`planner-template-name-${template.id}`} bind:value={name} maxlength="200" aria-invalid={error ? 'true' : undefined} /></label>
              <span class="template-actions">
                <button type="button" class="text-button" onclick={() => void stopRename(template.id)}>취소</button>
                <button type="submit" class="button small" disabled={busy}>저장</button>
              </span>
              {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
            </form>
          {:else}
            <div class="template-body">
              <span class="template-name">{template.name}</span>
              <span class="notice-meta">
                <span>단계 {template.steps.length}개</span>
                <span>{savedDay(template)} 저장</span>
                {#if template.stats.sample_count}<span>기록 {template.stats.sample_count}개</span>{/if}
              </span>
              <details class="template-steps">
                <summary>단계 보기</summary>
                <ol>
                  {#each template.steps as step (step.key)}
                    <li><span class="template-step-title">{step.title}</span> <span class="template-step-meta">{kindLabel(step.kind)} · 보통 {durationLabel(step.estimate.p50_minutes)}</span></li>
                  {/each}
                </ol>
              </details>
            </div>
            <span class="template-actions">
              <!-- Never disabled while busy: focus comes back to these buttons after a write. -->
              <button class="text-button" id={`planner-template-rename-${template.id}`} aria-label={`${template.name} 이름 바꾸기`} onclick={() => void startRename(template)}>이름 바꾸기</button>
              <button class="text-button danger" aria-label={`${template.name} 지우기`} onclick={() => void remove(template)}>지우기</button>
            </span>
          {/if}
        </li>
      {/each}
    </ul>
  {:else}
    <p class="muted">아직 저장한 틀이 없습니다. 할 일 페이지에서 계획 세우기로 만든 목표의 틀로 저장을 누르면 여기에 모입니다.</p>
  {/if}
</section>

<style>
  .templates-part { display: grid; gap: 6px; }
  .templates-part .settings-group-title { margin-bottom: 0; }
  .templates-part h3:focus { outline: none; }
  .templates-part .archive-error, .templates-part .footnote, .templates-part .muted { margin: 0; }
  .templates-count { margin-left: 4px; font-weight: 500; color: var(--secondary); font-variant-numeric: tabular-nums; }
  .template-list { display: grid; gap: 6px; }
  .template-row { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 6px 10px; align-items: start; padding: 8px 10px; border: 1px solid var(--line); border-radius: 8px; }
  .template-row:has(.template-rename) { grid-template-columns: minmax(0, 1fr); }
  .template-body { display: grid; gap: 3px; min-width: 0; }
  .template-name { font-size: 14px; font-weight: 600; overflow-wrap: anywhere; }
  .template-steps > summary { width: fit-content; cursor: pointer; padding: 2px 0; font-size: 12.5px; color: var(--secondary); }
  .template-steps > summary:hover { color: var(--text); }
  .template-steps ol { display: grid; gap: 2px; margin-top: 4px; padding-left: 20px; list-style: decimal; font-size: 13px; }
  .template-step-title { overflow-wrap: anywhere; }
  .template-step-meta { font-size: 12px; color: var(--secondary); font-variant-numeric: tabular-nums; white-space: nowrap; }
  .template-actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 2px 8px; }
  .template-rename { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 6px 12px; }
  .template-rename .archive-error { flex-basis: 100%; margin: 0; }
  .template-field { display: grid; gap: 4px; flex: 1 1 220px; min-width: 0; }
  .template-field .field-label { font-size: 12px; color: var(--secondary); }
  .template-field input { width: 100%; min-width: 0; font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 4px 8px; }
  .template-field input[aria-invalid=true] { border-color: var(--danger); }
  @media (max-width: 640px) {
    .template-row { grid-template-columns: minmax(0, 1fr); }
    .template-actions { justify-content: flex-start; }
  }
  /* The phone (PHASE6-PLAN §2.1): text two steps up and controls a thumb can hit. */
  :global(:root[data-form=phone]) .template-row { grid-template-columns: minmax(0, 1fr); padding: 10px 12px; }
  :global(:root[data-form=phone]) .template-name { font-size: 16px; }
  :global(:root[data-form=phone]) .template-steps > summary { padding-block: 12px; font-size: 14px; }
  :global(:root[data-form=phone]) .template-steps ol { font-size: 15px; }
  :global(:root[data-form=phone]) .template-step-meta,
  :global(:root[data-form=phone]) .templates-part .notice-meta,
  :global(:root[data-form=phone]) .templates-part .footnote { font-size: 13px; }
  :global(:root[data-form=phone]) .template-field .field-label { font-size: 13.5px; }
  :global(:root[data-form=phone]) .template-field input { min-height: 44px; font-size: 15px; }
  :global(:root[data-form=phone]) .template-actions { justify-content: flex-start; gap: 2px 16px; }
  :global(:root[data-form=phone]) .template-actions .text-button,
  :global(:root[data-form=phone]) .template-actions .button { min-height: 44px; }
</style>

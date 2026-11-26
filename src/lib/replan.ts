import type {
  PlannerBlockConflict, PlannerGoal, PlannerPlanScope, PlannerReplanBeforeBlock, PlannerReplanBlock, PlannerReplanFlag, PlannerReplanReason,
  PlannerReplanState, PlannerReplanTriggerKind,
} from './types';
import { spanLabel, zonedParts } from './planner';

// 다시 맞추기 on screen (PHASE3-PLAN §2.7, C16): the words of a proposal and its
// before and after. The before side is the backend's snapshot of the plan's
// blocks when the proposal was made (`proposal.before`); without it nothing is
// compared, so the screen never guesses a difference.

/** Why a proposal was made, as a short label. */
export const triggerLabels: Record<PlannerReplanTriggerKind, string> = {
  commitment_conflict: '약속과 겹침',
  deadline_risk: '마감 위험',
  early_completion: '일찍 끝남',
  user_request: '직접 요청',
};

/** Why a proposal was made, in a sentence. */
export const triggerTexts: Record<PlannerReplanTriggerKind, string> = {
  commitment_conflict: '새로 생긴 약속이 계획한 블록과 겹칩니다.',
  deadline_risk: '지금 일정대로라면 마감 전에 끝내기 빠듯합니다.',
  early_completion: '예상보다 빨리 끝난 할 일이 있어 시간이 남습니다.',
  user_request: '다시 맞추기를 직접 요청했습니다.',
};

/** The reason a rejection holds back for its plan, as a noun. */
export const reasonLabels: Record<PlannerReplanReason, string> = {
  commitment_overlap: '약속과 겹침',
  deadline_slack_negative: '마감 여유 부족',
  early_completion_capacity: '남는 시간',
  dependency_change: '선행 관계 변경',
  user_request: '직접 요청',
};

/** A candidate's flags: information only, none of them stops an approval. */
export const flagTexts: Record<PlannerReplanFlag, string> = {
  infeasible: '이 제안으로도 모든 할 일을 마감 안에 넣지는 못합니다.',
  bound_exceeded: '바뀌는 블록이 평소보다 많습니다.',
  scope_extended: '영향받은 할 일만으로는 맞출 수 없어 다른 할 일의 블록도 옮겼습니다.',
  capacity_deficit: '가용 시간이 모자랍니다. 가용 시간이나 마감을 확인해 주세요.',
};

/** What a proposal that is no longer pending says. */
export const stateTexts: Record<Exclude<PlannerReplanState, 'pending'>, string> = {
  approved: '이미 승인한 제안입니다. 새 일정이 반영되었습니다.',
  rejected: '거절한 제안입니다. 지금 일정은 그대로입니다.',
  expired: '기한이 지났거나 그사이 계획이 바뀌어 더는 승인할 수 없는 제안입니다.',
  superseded: '새 제안으로 바뀌어 더는 승인할 수 없는 제안입니다.',
};

/** A block either side of a proposal: its task, the task's title (null once deleted) and its times. */
export interface ReplanSpan { task_id: string; title: string | null; start_at: string; end_at: string }
export type ReplanChangeKind = 'moved' | 'shrunk' | 'extended' | 'added' | 'removed';
export interface ReplanChange { kind: ReplanChangeKind; task_id: string; before?: ReplanSpan; after?: ReplanSpan }
export interface ReplanDiff {
  /** Only the blocks that differ, by the earlier of their two starts. */
  changes: ReplanChange[];
  /** The locked blocks of the snapshot: an approval keeps them. */
  locked: PlannerReplanBeforeBlock[];
  /** Unlocked blocks that stay exactly where they are. */
  unchanged: number;
}

const ms = (instant: string) => Date.parse(instant);
const span = ({ task_id, title, start_at, end_at }: ReplanSpan): ReplanSpan => ({ task_id, title, start_at, end_at });
const byStart = (left: ReplanSpan, right: ReplanSpan) => ms(left.start_at) - ms(right.start_at) || ms(left.end_at) - ms(right.end_at);
const same = (left: ReplanSpan, right: ReplanSpan) => ms(left.start_at) === ms(right.start_at) && ms(left.end_at) === ms(right.end_at);

// A pair that keeps its length moved; otherwise the length change names it.
function changeKind(before: ReplanSpan, after: ReplanSpan): ReplanChangeKind {
  const was = ms(before.end_at) - ms(before.start_at);
  const now = ms(after.end_at) - ms(after.start_at);
  return now < was ? 'shrunk' : now > was ? 'extended' : 'moved';
}

function changeTime(change: ReplanChange): number {
  return Math.min(change.before ? ms(change.before.start_at) : Infinity, change.after ? ms(change.after.start_at) : Infinity);
}

/**
 * The candidate against the snapshot. Unlocked snapshot blocks are what an
 * approval replaces, locked ones stay. Per task, identical times are
 * unchanged, the rest pair up in time order (moved, shrunk, extended) and what
 * is left over is removed or added. As oh_my_date's `replanDiff`.
 */
export function replanDiff(before: PlannerReplanBeforeBlock[], candidate: PlannerReplanBlock[]): ReplanDiff {
  const replaced = before.filter((block) => !block.locked).sort(byStart);
  const locked = before.filter((block) => block.locked).sort(byStart);
  const changes: ReplanChange[] = [];
  let unchanged = 0;
  const tasks = [...new Set([...replaced.map((block) => block.task_id), ...candidate.map((block) => block.task_id)])];
  for (const task of tasks) {
    const unmatched = candidate.filter((block) => block.task_id === task).sort(byStart);
    const remaining: ReplanSpan[] = [];
    for (const block of replaced.filter((item) => item.task_id === task)) {
      const index = unmatched.findIndex((item) => same(item, block));
      if (index === -1) remaining.push(block);
      else {
        unmatched.splice(index, 1);
        unchanged += 1;
      }
    }
    const pairs = Math.min(remaining.length, unmatched.length);
    for (let index = 0; index < pairs; index += 1) {
      changes.push({ kind: changeKind(remaining[index], unmatched[index]), task_id: task, before: span(remaining[index]), after: span(unmatched[index]) });
    }
    for (const block of remaining.slice(pairs)) changes.push({ kind: 'removed', task_id: task, before: span(block) });
    for (const block of unmatched.slice(pairs)) changes.push({ kind: 'added', task_id: task, after: span(block) });
  }
  changes.sort((left, right) => changeTime(left) - changeTime(right) || left.task_id.localeCompare(right.task_id));
  return { changes, locked, unchanged };
}

/** One local day of a proposal: the blocks that leave it and the blocks that come to it, by start. */
export interface ReplanDay { date: string; removed: ReplanSpan[]; added: ReplanSpan[] }

/** The changes by the local day (in `zone`) each side starts on: a block moved to another day leaves one and comes to the other. */
export function replanDays(changes: ReplanChange[], zone: string): ReplanDay[] {
  const days = new Map<string, ReplanDay>();
  const day = (block: ReplanSpan) => {
    const date = zonedParts(ms(block.start_at), zone).date;
    let found = days.get(date);
    if (!found) days.set(date, found = { date, removed: [], added: [] });
    return found;
  };
  for (const change of changes) {
    if (change.before) day(change.before).removed.push(change.before);
    if (change.after) day(change.after).added.push(change.after);
  }
  for (const found of days.values()) {
    found.removed.sort(byStart);
    found.added.sort(byStart);
  }
  return [...days.values()].sort((left, right) => left.date.localeCompare(right.date));
}

/**
 * Which plan a proposal is about, as the screen names it (DECISIONS D33): its
 * goal's title, or its first task's (and how many more); null when neither is
 * known. `title` reads a task's title from what the screen holds.
 */
export function planName(scope: PlannerPlanScope, goals: PlannerGoal[], title: (taskId: string) => string | undefined): string | null {
  if ('goal_id' in scope) {
    const goal = goals.find((item) => item.id === scope.goal_id);
    return goal ? `‘${goal.title}’ 계획` : null;
  }
  const ids = scope.task_ids;
  const first = ids.map(title).find((text) => text !== undefined);
  if (first === undefined) return ids.length ? `할 일 ${ids.length}개의 계획` : null;
  return ids.length > 1 ? `‘${first}’ 외 ${ids.length - 1}개 계획` : `‘${first}’ 계획`;
}

/** A signed slack in minutes (it may have a fraction): "2시간", "−30분". */
export function slackText(minutes: number): string {
  return minutes < 0 ? `−${spanLabel(Math.ceil(-minutes))}` : spanLabel(Math.floor(minutes));
}

/** When a held-back request may be made again: `replan_suppressed`'s `retry_after_sec` from `now`, or null without one. */
export function retryInstant(seconds: number | undefined, now: number): string | null {
  if (seconds === undefined || !Number.isFinite(seconds) || seconds <= 0) return null;
  return new Date(now + Math.ceil(seconds) * 1000).toISOString();
}

/**
 * How a plan whose blocks lie over an appointment is named (DECISIONS D47):
 * its goal's title, else its first task's (and how many more it names), as
 * `planName` names a plan; null when neither is left.
 */
export function conflictSubject(conflict: PlannerBlockConflict): string | null {
  if (conflict.goal_title !== null) return `‘${conflict.goal_title}’`;
  if (conflict.task_title === null) return null;
  const count = 'task_ids' in conflict.scope ? conflict.scope.task_ids.length : 1;
  return count > 1 ? `‘${conflict.task_title}’ 외 ${count - 1}개` : `‘${conflict.task_title}’`;
}

/** "‘기말 보고서’의 블록 2개가 이 약속과 겹칩니다." for `against` "이 약속과". */
export function conflictText(conflict: PlannerBlockConflict, against: string): string {
  return `${conflictSubject(conflict) ?? '어떤 계획'}의 블록 ${conflict.block_count}개가 ${against} 겹칩니다.`;
}

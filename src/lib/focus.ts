import type { PlannerWorkSession } from './types';

// 집중's time and state words, shared by the main window (FocusView.svelte,
// the sidebar's focus row) and the Studium mini window (StudiumMini.svelte).
// The mini window's capability is derived from what it imports
// (tests/capabilities.test.mjs), so this module names no command.

type SessionTimes = Pick<PlannerWorkSession, 'state' | 'started_at' | 'focused_sec' | 'paused_sec'>;

/** The moment the backend last counted a session's seconds to: its start, or its last pause, resume or completion. */
export function focusCursor(session: SessionTimes): number {
  return Date.parse(session.started_at) + (session.focused_sec + session.paused_sec) * 1000;
}

/** The seconds a session has focused by `now`: the backend's count, plus the time since its last event while it is active. */
export function focusSeconds(session: SessionTimes, now: number): number {
  if (session.state !== 'active') return session.focused_sec;
  return session.focused_sec + Math.max(0, Math.floor((now - focusCursor(session)) / 1000));
}

/** The seconds a session has rested by `now`, the current pause included. */
export function pausedSeconds(session: SessionTimes, now: number): number {
  if (session.state !== 'paused') return session.paused_sec;
  return session.paused_sec + Math.max(0, Math.floor((now - focusCursor(session)) / 1000));
}

/** A stopwatch reading: "4:05" under an hour, "1:02:03" from one. */
export function focusClock(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(whole / 3_600);
  const minutes = Math.floor((whole % 3_600) / 60);
  const rest = String(whole % 60).padStart(2, '0');
  return hours ? `${hours}:${String(minutes).padStart(2, '0')}:${rest}` : `${minutes}:${rest}`;
}

/** What a session is doing, as the focus row and page say it. */
export function focusStateLabel(session: Pick<PlannerWorkSession, 'state'>): string {
  switch (session.state) {
    case 'active': return '집중 중';
    case 'paused': return '일시정지';
    case 'completed': return '끝남';
    default: return '중단됨';
  }
}

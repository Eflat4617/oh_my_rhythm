import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { archiveError, isStaleObservation, wallTime } from './archive-format';
import type { ClockFormat, StudiumSnapshot } from './types';

// 열람실 × 집중 on the planner's screens (DECISIONS D41, PHASE4-PLAN §2.3):
// the seats a block of focus may need, beside 오늘의 블록's popovers and the
// 집중 page while the 열람실 choice 집중과 함께 쓰기 is on. Reading asks the
// school nothing: the snapshot comes from the seat controller's memory, read
// on opening and on studium://state-changed, and its local status every
// 500 ms only while a check runs, as on the 열람실 page. The one school
// request is the user's own 좌석 확인 (the saved rooms, as 지금 확인).

/** How long the line's `now` may lag: it moves with every read and on this beat between them. */
const BEAT = 15_000;
const KOREA = 9 * 3_600_000;
/** Up to this many preferred numbers are named; more are counted (as the block reminder's line). */
const NAMED = 3;

export class SeatWatch {
  /** The latest snapshot, or null before the first read and after a failed one. */
  snapshot = $state<StudiumSnapshot | null>(null);
  /** The moment `snapshot` is judged at for its age. */
  now = $state(Date.now());
  /** A refused 좌석 확인, in Korean. */
  error = $state('');
  /** 좌석 확인 was pressed and studium_start has not answered yet. */
  starting = $state(false);
  #open = false;
  #generation = 0;
  #reading = false;
  #pending = false;

  /** 좌석 확인 and the line show: the choice is on (the snapshot reads only while studium is). */
  get shown(): boolean {
    return this.snapshot?.focus === true;
  }

  /** A check is starting or running, so 좌석 확인 waits. */
  get running(): boolean {
    return this.starting || this.snapshot?.running === true;
  }

  /** Starts watching; returns what stops it. */
  open(): () => void {
    this.#open = true;
    let unlisten: (() => void) | undefined;
    void listen<null>('studium://state-changed', () => void this.read()).then((stop) => {
      if (this.#open) unlisten = stop;
      else stop();
    }).catch(() => { /* Without the event the line still follows the reads below. */ }).finally(() => void this.read());
    const poll = window.setInterval(() => { if (this.snapshot?.running && !document.hidden) void this.read(true); }, 500);
    const beat = window.setInterval(() => { this.now = Date.now(); }, BEAT);
    return () => {
      this.#open = false;
      this.#generation++;
      window.clearInterval(poll);
      window.clearInterval(beat);
      unlisten?.();
      this.snapshot = null;
      this.error = '';
      this.starting = false;
      this.#reading = false;
      this.#pending = false;
    };
  }

  /** Reads the controller's memory again (`status` while a check runs); one read at a time, a later request runs after it. */
  async read(status = false) {
    if (!this.#open) return;
    if (this.#reading || this.starting) {
      this.#pending = true;
      return;
    }
    this.#reading = true;
    this.#pending = false;
    const token = this.#generation;
    try {
      const value = await invoke<StudiumSnapshot>(status ? 'studium_status' : 'studium_snapshot');
      if (this.#open && token === this.#generation) this.#apply(value);
    } catch {
      // Studium turned off (or its state is unreadable): the row goes until a read succeeds.
      if (this.#open && token === this.#generation) this.snapshot = null;
    } finally {
      this.#reading = false;
      if (this.#pending) void this.read();
    }
  }

  /** 좌석 확인: one check of the saved rooms, started by the user's press. */
  async check() {
    if (!this.#open || this.running || !this.shown) return;
    const token = ++this.#generation;
    this.starting = true;
    this.error = '';
    try {
      const value = await invoke<StudiumSnapshot>('studium_start');
      if (this.#open && token === this.#generation) this.#apply(value);
    } catch (reason) {
      if (this.#open && token === this.#generation) {
        this.error = archiveError(reason);
        this.#pending = true;
      }
    } finally {
      if (this.#open && token === this.#generation) {
        this.starting = false;
        if (this.#pending) void this.read();
      }
    }
  }

  #apply(value: StudiumSnapshot) {
    this.snapshot = value;
    this.now = Date.now();
  }
}

/** A source time in Korea, as the page printed it, in the clock format (as the block reminder's line). */
function koreaTime(value: string, format: ClockFormat): string | null {
  const at = Date.parse(value);
  if (!Number.isFinite(at)) return null;
  return wallTime(new Date(at + KOREA).toISOString().slice(11, 16), format);
}

/**
 * The display room's line: what a check found there in the block reminder's
 * words (`로욜라 인벤툼 II · 선호 좌석 12·14번 중 1석 빔 · 오후 2:02 기준`; a
 * count-only result never speaks of preferred numbers), with `stale` set
 * once the result is older than the 열람실 page trusts; otherwise what the
 * room is doing.
 */
export function seatLine(snapshot: StudiumSnapshot, now: number, format: ClockFormat): { text: string; stale: boolean } {
  const id = snapshot.preferences.view_room;
  const label = snapshot.rooms.find((room) => room.id === id)?.label ?? '열람실';
  const state = snapshot.results.find((room) => room.room_id === id);
  if (snapshot.running || state?.status === 'loading') return { text: `${label} · 좌석을 확인하는 중입니다…`, stale: false };
  const data = state?.result;
  const time = data ? koreaTime(data.source_time, format) : null;
  if (data && time && (state?.status === 'ready' || state?.status === 'count_only')) {
    const favorites = snapshot.favorites[id] ?? [];
    const open = state.status === 'ready' ? data.seat_numbers : null;
    let seats = `빈 ${data.remaining}석`;
    if (open && favorites.length) {
      const free = favorites.filter((number) => open.includes(number)).length;
      const named = favorites.length <= NAMED ? `선호 좌석 ${favorites.join('·')}번` : `선호 좌석 ${favorites.length}곳`;
      seats = free ? `${named} 중 ${free}석 빔` : `${named} 모두 사용 중 · 빈 ${data.remaining}석`;
    }
    return { text: `${label} · ${seats} · ${time} 기준`, stale: isStaleObservation(data.source_time, now) };
  }
  if (state?.status === 'failed') return { text: `${label} · 좌석을 확인하지 못했습니다`, stale: false };
  if (state?.status === 'cancelled') return { text: `${label} · 좌석 확인을 취소했습니다`, stale: false };
  return { text: `${label} · 아직 확인하지 않았습니다`, stale: false };
}

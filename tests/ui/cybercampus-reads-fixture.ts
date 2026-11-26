import type { Page } from '@playwright/test';
import type { CybercampusMaterialPost, CybercampusNotification, CybercampusSyllabus, CybercampusTimetable } from '../../src/lib/types';

// The mocked on-demand Cybercampus reads (src-tauri/src/archive/cybercampus/reads.rs; DECISIONS U35). fixture.ts knows
// none of them, so this wraps the IPC `mockDesktop` installs (call it first): the six commands are answered here and
// recorded in `window.__fixture.calls` like the others. As the backend: one read at a time, a new one cancels the one
// before (its answer is the cancellation), `cybercampus_cancel_read` cancels the read in flight, and a read needs the
// saved login (`mockDesktop`'s `cybercampusId`). A save answers the bytes of the file it "wrote" at the destination.
//   await mockDesktop(page, { cybercampusId: '20990001' });
//   await mockCybercampusReads(page, { materials: { A1: [cybercampusPost()] } });

export type ReadCommand = 'cybercampus_read_timetable' | 'cybercampus_materials' | 'cybercampus_notifications' | 'cybercampus_syllabus' | 'cybercampus_save_file';
export interface CybercampusReadsOptions {
  timetable?: CybercampusTimetable;
  /** By course key; a course without an entry has no 강의자료. */
  materials?: Record<string, CybercampusMaterialPost[]>;
  notifications?: CybercampusNotification[];
  /** By course key; a course without an entry has no plan (`missing`). */
  syllabus?: Record<string, CybercampusSyllabus>;
  /** The backend's refusals a command answers with, one per call in order; then it answers. */
  fail?: Partial<Record<ReadCommand, string[]>>;
  /** Commands whose answer waits for `releaseCybercampusReads` (or a cancellation). */
  hold?: ReadCommand[];
  /** What the desktop's save dialog answers (null: the person closed it); fixture.ts's backup path unless given. */
  savePath?: string | null;
}

export const READ_CANCELLED = '사이버캠퍼스에서 읽기를 멈췄습니다.';
export const NO_LOGIN = '설정의 정보원에서 사이버캠퍼스 로그인 정보를 먼저 저장해 주세요.';

export function cybercampusPost(overrides: Partial<CybercampusMaterialPost> = {}): CybercampusMaterialPost {
  return { week: '1 주', period: '9월 1일 ~ 9월 7일', title: '1주차 강의 슬라이드', files: [
    { name: 'slides-01.pdf', size: '1.6MB', url: 'https://eclass.sogang.ac.kr/ilos/co/efile_download.acl?FILE_SEQ=SYNMAT01&CONTENT_SEQ=8100001' },
  ], ...overrides };
}
export function cybercampusNotification(overrides: Partial<CybercampusNotification> = {}): CybercampusNotification {
  return { course_key: 'A1', course: '자료구조실습(01)', kind: '공지사항', title: '새로운 공지사항이 있습니다. "중간고사 안내"', posted: '10월 23일 15:00',
    at: '2026-10-23T15:00', read: false, target: { kind: 'course' }, ...overrides };
}
export function cybercampusSyllabus(overrides: Partial<CybercampusSyllabus> = {}): CybercampusSyllabus {
  return { course_key: 'A1', professor: '김교수', email: 'instructor@example.org', html: '<p>김교수</p><p>instructor@example.org</p><p>강의계획서.pdf</p>', text: '김교수 instructor@example.org 강의계획서.pdf',
    file: { name: '2026년도_2학기_자료구조실습_강의계획서.pdf', url: 'https://eclass.sogang.ac.kr/ilos/co/plan_download.acl?KJKEY=A1&FILE_SEQ=SYNPLAN01' }, missing: false, ...overrides };
}

export async function mockCybercampusReads(page: Page, options: CybercampusReadsOptions = {}) {
  await page.addInitScript((options: CybercampusReadsOptions) => {
    const pageWindow = window as any;
    const internals = pageWindow.__TAURI_INTERNALS__;
    const fixture = pageWindow.__fixture;
    if (!internals || !fixture) throw new Error('mockCybercampusReads needs mockDesktop first');
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const CANCELLED = '사이버캠퍼스에서 읽기를 멈췄습니다.';
    const NO_LOGIN = '설정의 정보원에서 사이버캠퍼스 로그인 정보를 먼저 저장해 주세요.';
    const OFF = '사이버캠퍼스 확장 기능을 먼저 켜 주세요.';
    const fails: Record<string, string[]> = copy(options.fail ?? {}) as Record<string, string[]>;
    // The read in flight: cancelling it rejects a held answer with the cancellation.
    let running: { cancelled: boolean; release: () => void } | null = null;
    let held: Array<() => void> = [];
    fixture.cybercampusReads = { cancelled: 0 };
    pageWindow.__releaseCybercampusReads = () => { held.splice(0).forEach((release) => release()); };
    const answer = (command: string, args: any): unknown => {
      switch (command) {
        case 'cybercampus_read_timetable': return copy(options.timetable ?? { year: 2026, term: '3', courses: [] });
        case 'cybercampus_materials': return copy(options.materials?.[args.courseKey] ?? []);
        case 'cybercampus_notifications': return copy(options.notifications ?? []);
        case 'cybercampus_syllabus': return copy(options.syllabus?.[args.courseKey] ?? { course_key: args.courseKey, professor: null, email: null, html: '', text: '', file: null, missing: true });
        default: return { bytes: 1_677_721 };
      }
    };
    const original = internals.invoke;
    internals.invoke = async (command: string, args: any = {}) => {
      if (command === 'plugin:dialog|save' && options.savePath !== undefined) {
        fixture.calls.push({ command, args: copy(args) });
        return options.savePath;
      }
      if (command === 'cybercampus_cancel_read') {
        fixture.calls.push({ command, args: copy(args) });
        fixture.cybercampusReads.cancelled += 1;
        if (running) { running.cancelled = true; running.release(); }
        return null;
      }
      if (!['cybercampus_read_timetable', 'cybercampus_materials', 'cybercampus_notifications', 'cybercampus_syllabus', 'cybercampus_save_file'].includes(command)) return original(command, args);
      fixture.calls.push({ command, args: copy(args) });
      const snapshot = await original('get_snapshot', {});
      fixture.calls.pop();
      if (!snapshot.extensions.some((item: any) => item.id === 'cybercampus' && item.enabled)) throw OFF;
      const status = await original('cybercampus_status', {});
      fixture.calls.pop();
      if (!status.id) throw NO_LOGIN;
      // A new read cancels the one before.
      if (running) { running.cancelled = true; running.release(); }
      const mine = { cancelled: false, release: () => {} };
      running = mine;
      try {
        if ((options.hold ?? []).includes(command as any)) {
          await new Promise<void>((resolve) => { mine.release = resolve; held.push(resolve); });
        }
        if (mine.cancelled) throw CANCELLED;
        const queue = fails[command];
        if (queue?.length) throw queue.shift();
        return answer(command, args);
      } finally {
        if (running === mine) running = null;
      }
    };
  }, options);
}

/** Lets the held reads answer. */
export async function releaseCybercampusReads(page: Page) {
  await page.evaluate(() => (window as any).__releaseCybercampusReads());
}

import type { Page } from '@playwright/test';
import type { CampusCafeteria, CampusCafeteriaAttempt, CampusCalendarAttempt, CampusDormMenu, CampusEvent, CampusSettings, CampusStatus } from '../../src/lib/types';

// The mocked `campus_*` commands and the `campus` extension (생활 정보). fixture.ts
// knows neither, so this wraps the IPC `mockDesktop` installs (call it first):
// `campus_*` invokes are answered here and recorded in `window.__fixture.calls`
// like the others, and every snapshot the shell reads gets the `campus`
// extension last, as the backend lists it. It mirrors src-tauri/src/campus
// (commands.rs, mod.rs) and storage/campus.rs: the Korean refusals, the
// ranges, one 받기 at a time whose answer is dropped once cancelled or turned
// off, a failure kept as the last attempt with every row as it was, and the
// empty answers while the extension or a switch is off. A 받기 reads
// `pages[year]`; a year without one fails as the homepage without that year.
// Menu posts are given with their weeks (the title is the backend's to read)
// and take over the fixture notice of the same id, so the reader opens them.
// The 학생식당's menu (B23) is given as weeks read; a 식단 받기 reads
// `cafeteriaReads` in turn (the last one repeats), one at a time, dropped once
// cancelled or turned off, its failure kept as the last attempt with every
// week as it was. The automatic 받기 is the backend's scheduler and is not
// mocked: only the switch is saved.
//   await mockDesktop(page);
//   await mockCampus(page, { pages: { 2026: { events: [['2026-09-01', '2026-09-01', '개강']] } } });

/** What 받기 reads for a year: its rows (first day, last day, name), the rows left out, the years the page offered. */
export type CampusPage = { events: [string, string, string][]; skipped?: number; offered?: number[] } | { error: string; offered?: number[] };

/** A week of the 학생식당's menu: its Monday, its origin note and each day's corners with their dishes ([corner, dish lines]). */
export interface CafeteriaWeekDishes { monday: string; origin?: string; days?: Record<string, [string, string][]>; skipped?: number }
/** What a 식단 받기 reads: this week and the next, or the failure it ends with. */
export type CafeteriaRead = { weeks: CafeteriaWeekDishes[] } | { error: string };

export interface CampusFixtureOptions {
  /** Whether the `campus` extension is on; true unless given. */
  enabled?: boolean;
  /** Migration 051's 학사 일정 on, 기숙사 식단 off unless given. */
  settings?: Partial<CampusSettings>;
  /** Years already read. */
  years?: { year: number; fetched_at: string; skipped?: number; events: [string, string, string][] }[];
  /** The years the page offered at its last read, newest first. */
  offered?: number[];
  last?: CampusCalendarAttempt | null;
  /** What each 받기 of a year reads. */
  pages?: Record<number, CampusPage>;
  /** A 받기 waits for `releaseCampusFetch` (or its cancellation) before it answers. */
  hold?: boolean;
  /** The feed mirror's dormitory menu posts, their weeks already read. */
  menus?: CampusDormMenu[];
  /** The 학생식당's weeks already read. */
  cafeteria?: (CafeteriaWeekDishes & { fetched_at: string })[];
  cafeteriaLast?: CampusCafeteriaAttempt | null;
  /** What each 식단 받기 reads, in turn; the last one repeats. None: it fails as the homepage refusing. */
  cafeteriaReads?: CafeteriaRead[];
  /** A 식단 받기 waits for `releaseCampusFetch` (or its cancellation) before it answers. */
  cafeteriaHold?: boolean;
}

export interface CampusFixtureState {
  enabled: boolean;
  settings: CampusSettings;
  events: CampusEvent[];
  years: number[];
  offered: number[];
  last: CampusCalendarAttempt | null;
  fetching: boolean;
  cafeteria: { mondays: string[]; last: CampusCafeteriaAttempt | null; fetching: boolean };
}

export async function mockCampus(page: Page, options: CampusFixtureOptions = {}) {
  await page.addInitScript((options: CampusFixtureOptions) => {
    const pageWindow = window as any;
    const internals = pageWindow.__TAURI_INTERNALS__;
    const fixture = pageWindow.__fixture;
    if (!internals || !fixture) throw new Error('mockCampus needs mockDesktop first');
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const OFF = '생활 정보 확장 기능이 꺼져 있습니다.';
    const CALENDAR_OFF = '학사 일정이 꺼져 있습니다. 설정 › 생활 정보에서 켜 주세요.';
    const RANGE = '달력 범위를 확인해 주세요.';
    const CANCELLED = '학사 일정 받기를 취소했습니다.';
    const CAFETERIA_OFF = '학생식당 식단이 꺼져 있습니다. 설정 › 생활 정보에서 켜 주세요.';
    const MENU_CANCELLED = '학생식당 식단 받기를 취소했습니다.';
    let enabled = options.enabled ?? true;
    let noticesOn = true;
    const settings: CampusSettings = { academic_calendar: true, dorm_menu: false, cafeteria_menu: false, cafeteria_daily: false, ...(options.settings ?? {}) };
    let nextId = 1;
    const years = new Map<number, { fetched_at: string; skipped: number; events: CampusEvent[] }>();
    const keep = (year: number, fetched_at: string, skipped: number, rows: [string, string, string][]) => {
      years.set(year, { fetched_at, skipped, events: rows.map(([start_day, end_day, title]) => ({ id: nextId++, year, start_day, end_day, title })) });
    };
    for (const row of options.years ?? []) keep(row.year, row.fetched_at, row.skipped ?? 0, row.events);
    let offered = [...(options.offered ?? [])];
    let last: CampusCalendarAttempt | null = options.last ? copy(options.last) : null;
    const menus: CampusDormMenu[] = copy(options.menus ?? []);
    for (const menu of menus) {
      const entry = fixture.entries.find((item: any) => item.id === menu.document_id);
      if (entry) Object.assign(entry, { title: menu.title, source_id: 'dorm-menu', source_name: '벨라르미노 학사 식단', published_at: menu.published_at.slice(0, 10) });
    }
    // The 받기 in flight: whether it was cancelled, and what lets a held one answer.
    let running: { cancelled: boolean; release: () => void } | null = null;
    const cancel = () => { if (running) { running.cancelled = true; running.release(); } };
    // The 학생식당's weeks read, by Monday, and its 식단 받기 in flight.
    const cafeteriaWeeks = new Map<string, { fetched_at: string; origin: string; days: Record<string, [string, string][]>; skipped: number }>();
    for (const week of options.cafeteria ?? []) cafeteriaWeeks.set(week.monday, { fetched_at: week.fetched_at, origin: week.origin ?? '', days: copy(week.days ?? {}), skipped: week.skipped ?? 0 });
    let cafeteriaLast: CampusCafeteriaAttempt | null = options.cafeteriaLast ? copy(options.cafeteriaLast) : null;
    let reads = 0;
    let menuRunning: { cancelled: boolean; release: () => void } | null = null;
    const cancelMenu = () => { if (menuRunning) { menuRunning.cancelled = true; menuRunning.release(); } };
    const ensureCafeteria = () => {
      if (!enabled) throw OFF;
      if (!settings.cafeteria_menu) throw CAFETERIA_OFF;
    };
    const shift = (day: string, days: number) => new Date(Date.parse(day + 'T00:00:00Z') + days * 86_400_000).toISOString().slice(0, 10);

    const status = (): CampusStatus => copy({
      enabled, notices_enabled: noticesOn, settings,
      calendar: {
        fetching: running !== null,
        years: [...years.entries()].sort(([a], [b]) => b - a).map(([year, row]) => ({ year, fetched_at: row.fetched_at, events: row.events.length, skipped: row.skipped })),
        offered_years: offered, last,
      },
      cafeteria: {
        fetching: menuRunning !== null,
        weeks: [...cafeteriaWeeks.entries()].sort(([a], [b]) => b.localeCompare(a)).slice(0, 12).map(([monday, week]) => ({
          monday, fetched_at: week.fetched_at,
          days: Object.values(week.days).filter((items) => items.length).length,
          items: Object.values(week.days).reduce((sum, items) => sum + items.length, 0),
          skipped: week.skipped,
        })),
        last: cafeteriaLast,
      },
    });
    const day = (value: unknown) => typeof value === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(value) && new Date(value + 'T00:00:00Z').toISOString().slice(0, 10) === value;
    const span = (from: unknown, to: unknown, limit: number) => {
      if (!day(from) || !day(to)) throw RANGE;
      const days = (Date.parse(to + 'T00:00:00Z') - Date.parse(from + 'T00:00:00Z')) / 86_400_000;
      if (days < 0 || days > limit) throw RANGE;
    };
    const ensureCalendar = () => {
      if (!enabled) throw OFF;
      if (!settings.academic_calendar) throw CALENDAR_OFF;
    };

    async function handle(command: string, args: any): Promise<unknown> {
      switch (command) {
        case 'campus_status': return status();
        case 'campus_save_settings': {
          const keys = Object.keys(args.settings ?? {}).sort();
          if (keys.join() !== 'academic_calendar,cafeteria_daily,cafeteria_menu,dorm_menu' || keys.some((key) => typeof args.settings[key] !== 'boolean')) throw 'invalid args `settings` for command `campus_save_settings`';
          if (!enabled) throw OFF;
          Object.assign(settings, args.settings);
          if (!settings.academic_calendar) cancel();
          if (!settings.cafeteria_menu) cancelMenu();
          return status();
        }
        case 'campus_cafeteria': {
          span(args.from, args.to, 62);
          if (!enabled || !settings.cafeteria_menu) return { on: false, weeks: [], days: [], last: null } satisfies CampusCafeteria;
          const weeks = [...cafeteriaWeeks.entries()].filter(([monday]) => monday >= shift(args.from, -6) && monday <= args.to)
            .sort(([a], [b]) => a.localeCompare(b));
          const days = weeks.flatMap(([, week]) => Object.entries(week.days))
            .filter(([day, items]) => day >= args.from && day <= args.to && items.length)
            .sort(([a], [b]) => a.localeCompare(b))
            .map(([day, items]) => ({ day, items: items.map(([corner, menu]) => ({ corner, menu })) }));
          return copy({ on: true, weeks: weeks.map(([monday, week]) => ({ monday, fetched_at: week.fetched_at, origin: week.origin })), days, last: cafeteriaLast } satisfies CampusCafeteria);
        }
        case 'campus_fetch_cafeteria': {
          ensureCafeteria();
          if (menuRunning) throw '학생식당 식단을 이미 받고 있습니다.';
          let release = () => {};
          const answered = new Promise<void>((resolve) => { release = resolve; });
          const current = { cancelled: false, release };
          menuRunning = current;
          if (!options.cafeteriaHold) current.release();
          await answered;
          menuRunning = null;
          // The commit boundary: off or cancelled meanwhile, nothing is kept.
          ensureCafeteria();
          if (current.cancelled) throw MENU_CANCELLED;
          const at = new Date().toISOString();
          const list = options.cafeteriaReads ?? [];
          const read = list[Math.min(reads++, list.length - 1)] ?? { error: '공개 자료에 접근할 수 없습니다. (HTTP 403)' };
          if ('error' in read) {
            cafeteriaLast = { at, automatic: false, result: 'failed', error: read.error };
            throw read.error;
          }
          for (const week of read.weeks) cafeteriaWeeks.set(week.monday, { fetched_at: at, origin: week.origin ?? '', days: copy(week.days ?? {}), skipped: week.skipped ?? 0 });
          cafeteriaLast = { at, automatic: false, result: 'ok', error: null };
          return status();
        }
        case 'campus_cancel_cafeteria':
          cancelMenu();
          return status();
        case 'campus_events': {
          span(args.from, args.to, 400);
          if (!enabled || !settings.academic_calendar) return [];
          return copy([...years.values()].flatMap((row) => row.events)
            .filter((event) => event.start_day <= args.to && event.end_day >= args.from)
            .sort((a, b) => a.start_day.localeCompare(b.start_day) || a.year - b.year || a.id - b.id));
        }
        case 'campus_dorm_menu': {
          span(args.from, args.to, 62);
          if (!enabled || !settings.dorm_menu) return [];
          return copy(menus.filter((menu) => menu.start_day <= args.to && menu.end_day >= args.from)
            .sort((a, b) => a.start_day.localeCompare(b.start_day) || b.published_at.localeCompare(a.published_at) || b.document_id - a.document_id));
        }
        case 'campus_fetch_calendar': {
          const year = args.year;
          if (!Number.isInteger(year) || year < 2000 || year > 2100) throw '학년도를 확인해 주세요.';
          ensureCalendar();
          if (running) throw '학사 일정을 이미 받고 있습니다.';
          let release = () => {};
          const answered = new Promise<void>((resolve) => { release = resolve; });
          const current = { cancelled: false, release };
          running = current;
          if (!options.hold) current.release();
          await answered;
          running = null;
          // The commit boundary: off or cancelled meanwhile, nothing is kept.
          ensureCalendar();
          if (current.cancelled) throw CANCELLED;
          const at = new Date().toISOString();
          const read = options.pages?.[year] ?? { error: `학교 홈페이지에 ${year}학년도 학사 일정이 없습니다.` };
          if (read.offered) offered = [...read.offered];
          if ('error' in read) {
            last = { year, at, result: 'failed', error: read.error };
            throw read.error;
          }
          keep(year, at, read.skipped ?? 0, read.events);
          last = { year, at, result: 'ok', error: null };
          return status();
        }
        case 'campus_cancel_fetch':
          cancel();
          return status();
      }
      throw `unknown command ${command}`;
    }

    const withCampus = (value: any) => {
      if (value && Array.isArray(value.extensions)) {
        noticesOn = Boolean(value.extensions.find((extension: any) => extension.id === 'sogang_notices')?.enabled);
        let entry = value.extensions.find((extension: any) => extension.id === 'campus');
        if (!entry) {
          entry = { id: 'campus', display_name: '생활 정보', description: '학교 홈페이지의 학사 일정과 학생식당 식단, 기숙사 주간 식단 글을 캘린더와 앞으로 7일에 함께 보여 줍니다. 학사 일정과 학생식당 식단은 직접 받기를 누르거나 켜 둔 자동 받기로만 학교에서 가져옵니다.', available: true };
          value.extensions.push(entry);
        }
        entry.enabled = enabled;
      }
      return value;
    };

    const base = internals.invoke;
    internals.invoke = async (command: string, args: any = {}, ...rest: unknown[]) => {
      if (command.startsWith('campus_')) {
        fixture.calls.push({ command, args: copy(args) });
        return handle(command, args);
      }
      if (command === 'set_extension' && args.id === 'campus') {
        fixture.calls.push({ command, args: copy(args) });
        enabled = Boolean(args.enabled);
        if (!enabled) { cancel(); cancelMenu(); }
        // fixture.ts has no such extension: answer with its snapshot, leaving no extra call in the log.
        const snapshot = base('get_snapshot', {});
        fixture.calls.pop();
        return withCampus(await snapshot);
      }
      return withCampus(await base(command, args, ...rest));
    };
    pageWindow.__campusFixture = {
      state: (): CampusFixtureState => copy({
        enabled, settings, events: [...years.values()].flatMap((row) => row.events), years: [...years.keys()], offered, last, fetching: running !== null,
        cafeteria: { mondays: [...cafeteriaWeeks.keys()].sort(), last: cafeteriaLast, fetching: menuRunning !== null },
      }),
      release: () => { running?.release(); menuRunning?.release(); },
    };
  }, options);
}

/** What the mocked backend keeps. */
export async function campusState(page: Page): Promise<CampusFixtureState> {
  return page.evaluate(() => (window as any).__campusFixture.state());
}

/** Lets a held 받기 (and a held 식단 받기) answer with what it reads. */
export async function releaseCampusFetch(page: Page) {
  await page.evaluate(() => (window as any).__campusFixture.release());
}

import { invoke } from '@tauri-apps/api/core';
import type { CampusCafeteria, CampusCafeteriaItem, CampusCafeteriaWeek, CampusDormMenu, CampusEvent, ClockFormat } from './types';
import { wallTime } from './archive-format';

// 생활 정보 (the `campus` extension; PHASE4-PLAN §2.7, DECISIONS D45) on
// screen: the academic calendar rows read on 받기, the 학생식당's menu read on
// 식단 받기 (or once a day while that is on) and the dormitory's weekly menu
// posts from the notice feed. Reading them never reaches the school; only
// 설정 › 생활 정보's 받기 and 식단 받기 do.

const weekdays = ['일', '월', '화', '수', '목', '금', '토'];

/** The school's academic year (학년도) of a local day: March to December belong to their year, January and February to the year before. */
export function academicYear(day: string): number {
  const year = Number(day.slice(0, 4));
  return Number(day.slice(5, 7)) >= 3 ? year : year - 1;
}

/** Whether a row with a first and a last local day covers the day. */
export function covers(row: { start_day: string; end_day: string }, day: string): boolean {
  return row.start_day <= day && day <= row.end_day;
}

/** The local day `days` after (or before) a `YYYY-MM-DD` day. */
export function shiftDay(day: string, days: number): string {
  const date = new Date(Date.UTC(Number(day.slice(0, 4)), Number(day.slice(5, 7)) - 1, Number(day.slice(8, 10)) + days));
  return date.toISOString().slice(0, 10);
}

/** "9월 1일", with the year first when it is not the reference day's ("2027년 3월 2일"). */
export function dayLabel(day: string, reference: string): string {
  const date = `${Number(day.slice(5, 7))}월 ${Number(day.slice(8, 10))}일`;
  return day.slice(0, 4) === reference.slice(0, 4) ? date : `${day.slice(0, 4)}년 ${date}`;
}

/** The weekday of a local day: "화". */
export function weekdayOf(day: string): string {
  return weekdays[new Date(Date.UTC(Number(day.slice(0, 4)), Number(day.slice(5, 7)) - 1, Number(day.slice(8, 10)))).getUTCDay()];
}

/** A row's days: "9월 1일", "9월 1일–5일", "8월 28일–9월 3일" or "12월 30일–2027년 1월 2일". */
export function spanLabel(start: string, end: string, reference: string): string {
  const first = dayLabel(start, reference);
  if (end === start) return first;
  if (end.slice(0, 7) === start.slice(0, 7)) return `${first}–${Number(end.slice(8, 10))}일`;
  return `${first}–${end.slice(0, 4) === start.slice(0, 4) ? `${Number(end.slice(5, 7))}월 ${Number(end.slice(8, 10))}일` : dayLabel(end, '')}`;
}

/**
 * A stored instant (RFC 3339) as a local day and time in the clock format: "11월 24일 오후 3:00",
 * with the year when it is not this one. Built by hand: WebKit's Intl writes the day period "PM".
 */
export function momentLabel(value: string, format: ClockFormat, now = new Date()): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  const pad = (number: number) => String(number).padStart(2, '0');
  const day = `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
  return `${dayLabel(day, String(now.getFullYear()))} ${wallTime(`${pad(date.getHours())}:${pad(date.getMinutes())}`, format)}`;
}

/** The academic calendar rows overlapping the local days `[from, to]` (at most 400 days apart); none while 생활 정보 or 학사 일정 is off. */
export function campusEvents(from: string, to: string): Promise<CampusEvent[]> {
  return invoke<CampusEvent[]>('campus_events', { from, to });
}

/** The dormitory menu posts whose weeks overlap `[from, to]` (at most 62 days apart), first week first; none while 생활 정보 or 기숙사 식단 is off. */
export function dormMenus(from: string, to: string): Promise<CampusDormMenu[]> {
  return invoke<CampusDormMenu[]>('campus_dorm_menu', { from, to });
}

/** One post per week: a week posted again keeps its newest post, which the backend lists first. */
export function weeklyMenus(menus: CampusDormMenu[]): CampusDormMenu[] {
  const seen = new Set<string>();
  return menus.filter((menu) => {
    const key = `${menu.start_day}/${menu.end_day}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

/** The 학생식당's menu over the local days `[from, to]` (at most 62 days apart); empty with `on` false while 생활 정보 or 학생식당 식단 is off. */
export function cafeteria(from: string, to: string): Promise<CampusCafeteria> {
  return invoke<CampusCafeteria>('campus_cafeteria', { from, to });
}

/** The Monday of a local day's week. */
export function mondayOf(day: string): string {
  const weekday = new Date(Date.UTC(Number(day.slice(0, 4)), Number(day.slice(5, 7)) - 1, Number(day.slice(8, 10)))).getUTCDay();
  return shiftDay(day, -((weekday + 6) % 7));
}

/**
 * What the menu read says about a day: the corners with dishes; none, when its week was read without any that
 * day (a weekend, a holiday, a week not posted yet); or unread, when no read covers its week.
 */
export type CafeteriaOfDay =
  | { state: 'menu'; items: CampusCafeteriaItem[]; week: CampusCafeteriaWeek }
  | { state: 'none'; week: CampusCafeteriaWeek }
  | { state: 'unread' };

export function cafeteriaOf(menu: CampusCafeteria, day: string): CafeteriaOfDay {
  const week = menu.weeks.find((entry) => entry.monday === mondayOf(day));
  if (!week) return { state: 'unread' };
  const items = menu.days.find((entry) => entry.day === day)?.items ?? [];
  return items.length ? { state: 'menu', items, week } : { state: 'none', week };
}

/** A read older than a day may no longer be the school's menu (it can change; the answer says so). */
export function staleMenu(fetchedAt: string, now = Date.now()): boolean {
  return now - Date.parse(fetchedAt) > 24 * 60 * 60 * 1000;
}

/** A corner's dishes on one line: "쌀밥 · 된장찌개 · 깍두기". */
export function dishLine(menu: string): string {
  return menu.split('\n').join(' · ');
}

/** How a read day's menu is described: when it was received, that it may be old, and that a later 받기 failed. */
export function cafeteriaMeta(week: CampusCafeteriaWeek, last: CampusCafeteria['last'], format: ClockFormat, now = new Date()): string {
  const parts = [`${momentLabel(week.fetched_at, format, now)}에 받음`];
  if (staleMenu(week.fetched_at, now.getTime())) parts.push('오래된 식단일 수 있습니다');
  if (last?.result === 'failed' && Date.parse(last.at) > Date.parse(week.fetched_at)) parts.push('마지막 받기 실패');
  return parts.join(' · ');
}

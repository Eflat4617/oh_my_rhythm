import type { CybercampusTimetable } from './types';

/** What the preview compares against: the timetable's rows as they stand, saved or not. */
export interface TimetableLine {
  title: string;
  course_key: string | null;
  weekdays: number[];
  start: string | null;
  end: string | null;
}
/** A row the preview would add: one weekly meeting of an eClass course. */
export interface TimetableAddition {
  title: string;
  course_key: string;
  weekdays: number[];
  start: string;
  end: string;
  location: string;
  /** The time is the course card's (no room stated). */
  from_card: boolean;
}
export interface TimetableSkip {
  title: string;
  reason: string;
}
export interface TimetablePreview {
  add: TimetableAddition[];
  skip: TimetableSkip[];
}

// Korean course names vary in their spacing (확률과 통계, 확률과통계), so spaces do not count.
const sameName = (a: string, b: string) => a.replace(/\s+/g, '').toLocaleLowerCase('ko-KR') === b.replace(/\s+/g, '').toLocaleLowerCase('ko-KR');
const overlaps = (a: { weekdays: number[]; start: string; end: string }, b: TimetableLine) =>
  b.start !== null && b.end !== null && a.weekdays.some((day) => b.weekdays.includes(day)) && a.start < b.end && b.start < a.end;

/**
 * The rows eClass's lecture times would add, and what is left out and why. A course is already in the timetable when a
 * row has its course key or its name (spaces and case aside); a meeting is left out when it overlaps a row's time on
 * one of its days, since that row may be the same class under another name. Rows already there are never changed, so
 * nothing the person entered or edited is overwritten.
 */
export function previewTimetable(timetable: CybercampusTimetable, lines: TimetableLine[], room: number): TimetablePreview {
  const add: TimetableAddition[] = [];
  const skip: TimetableSkip[] = [];
  for (const course of timetable.courses) {
    if (course.skipped || !course.slots.length) {
      skip.push({ title: course.name, reason: course.skipped ?? '사이버캠퍼스에 수업 시간이 적혀 있지 않습니다.' });
      continue;
    }
    const known = lines.find((line) => (line.course_key && line.course_key === course.course_key) || sameName(line.title, course.name));
    if (known) {
      skip.push({ title: course.name, reason: known.course_key === course.course_key ? '이미 시간표에 있는 강좌입니다.' : `같은 이름의 수업이 이미 시간표에 있습니다.` });
      continue;
    }
    for (const slot of course.slots) {
      const clash = [...lines, ...add].find((line) => overlaps(slot, line));
      if (clash) {
        skip.push({ title: course.name, reason: `같은 시간에 ‘${clash.title.trim() || '이름 없는 수업'}’ 수업이 이미 있습니다.` });
        continue;
      }
      if (add.length >= room) {
        skip.push({ title: course.name, reason: '시간표에는 수업을 60줄까지 넣을 수 있습니다.' });
        continue;
      }
      add.push({ title: course.name, course_key: course.course_key, weekdays: [...slot.weekdays], start: slot.start, end: slot.end, location: slot.room ?? '', from_card: course.from_card });
    }
  }
  return { add, skip };
}

/** eClass's term code as the live check of 2026-11-24 read it: 3 is 2학기, 1 is 1학기. */
export function eclassTerm(year: number, term: string): string {
  const words: Record<string, string> = { '1': '1학기', '3': '2학기' };
  return words[term] ? `${year}년 ${words[term]}` : `${year}년`;
}

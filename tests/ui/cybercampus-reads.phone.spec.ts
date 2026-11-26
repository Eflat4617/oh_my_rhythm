import { expect, test, type Page } from '@playwright/test';
import { mockDesktop, type FixtureOptions } from './fixture';
import { mockPlanner, plannerClass, plannerTerm } from './planner-fixture';
import { mockBackButton } from './phone-fixture';
import { mockAndroid, type AndroidFixtureOptions } from './android-fixture';
import { smallControls, smallText, wide } from './phone-measure';
import { cybercampusNotification, cybercampusPost, cybercampusSyllabus, mockCybercampusReads, type CybercampusReadsOptions } from './cybercampus-reads-fixture';
import type { CybercampusTimetable } from '../../src/lib/types';

// The Cybercampus reads on the phone (DECISIONS U35, U13): 알림 and 강좌 자료 beside 과제·마감 in Android's WebView,
// over mocked IPC with the Android backend's answers (android-fixture.ts). A file is saved through the document picker
// after the download, as a backup is (phone-files.ts). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const board = { id: 'cybercampus', name: '강의 공지', organization: '사이버캠퍼스', supported: true, subscribed: true, family: 'cybercampus' };
const courses = [
  { course_key: 'A1', name: '자료구조실습', year: 2026, term: '3', meeting: null },
  { course_key: 'A2', name: '확률과통계 · 공학수학을 위한 긴 이름의 강좌', year: 2026, term: '3', meeting: null },
];
const reads: CybercampusReadsOptions = {
  notifications: [
    cybercampusNotification(),
    cybercampusNotification({ kind: '강의자료', title: '새로운 강의자료가 있습니다. "2주차 읽기 자료와 실습 안내 · 아주 긴 제목"', posted: '3시간 전', at: null, read: true, target: { kind: 'materials' } }),
  ],
  materials: { A1: [cybercampusPost(), cybercampusPost({ title: '수업 안내', files: [] }), cybercampusPost({ week: '2 주', title: '2주차 읽기 자료', files: [{ name: '아주-긴-파일-이름의-읽기-자료-reading-02-final-v3.pdf', size: '300.5KB', url: 'https://eclass.sogang.ac.kr/ilos/co/efile_download.acl?FILE_SEQ=SYNMAT03' }] })] },
  syllabus: { A1: cybercampusSyllabus({ html: '<p>강의 개요</p><table><tr>' + Array.from({ length: 8 }, (_, n) => `<td>주차 ${n + 1} · 강의 주제와 읽을거리</td>`).join('') + '</tr></table>' }) },
};
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
const views = (page: Page) => page.getByRole('group', { name: '사이버캠퍼스 보기', exact: true });

async function open(page: Page, options: FixtureOptions = {}, android: AndroidFixtureOptions = {}) {
  await mockDesktop(page, { sourceList: [board], cybercampusId: '20990001', cybercampusCourses: courses, ...options });
  await mockBackButton(page);
  await mockAndroid(page, android);
  await mockCybercampusReads(page, reads);
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  const tabs = page.getByRole('navigation', { name: '기본 탐색', exact: true });
  await tabs.getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '과제·마감', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('과제·마감');
}
async function measure(page: Page, name: string) {
  await page.waitForTimeout(250);
  const main = page.locator('main');
  expect(await wide(page), name).toBeLessThanOrEqual(0);
  expect(await smallControls(main), name).toEqual([]);
  expect(await smallText(main), name).toEqual([]);
}

for (const width of [412, 358]) {
  test(`알림 and 강좌 자료 fit a ${width} CSS px phone, their controls a thumb's size and their text two steps up`, async ({ page }) => {
    await page.setViewportSize({ width, height: 800 });
    await open(page);
    await measure(page, '과제·마감');
    await views(page).getByRole('button', { name: '알림', exact: true }).click();
    await expect(page.getByRole('list', { name: '사이버캠퍼스 알림', exact: true }).getByRole('button')).toHaveCount(2);
    await measure(page, '알림');
    await views(page).getByRole('button', { name: '강좌 자료', exact: true }).click();
    await expect(page.locator('.material-title')).toHaveCount(3);
    await measure(page, '강의자료');
    await page.getByRole('group', { name: '강좌 자료 보기', exact: true }).getByRole('button', { name: '강의계획서', exact: true }).click();
    await expect(page.locator('.syllabus-facts dd')).toHaveText(['김교수', 'instructor@example.org']);
    await page.locator('.syllabus-page').evaluate((details) => { (details as HTMLDetailsElement).open = true; });
    // The plan's wide table scrolls inside its box, never the page.
    await measure(page, '강의계획서');
  });
}

test('a file is downloaded only when saved, then handed to the document picker', async ({ page }) => {
  await open(page, {}, { picker: { saveAs: '다운로드/slides-01.pdf' } });
  await views(page).getByRole('button', { name: '강좌 자료', exact: true }).click();
  await page.getByRole('button', { name: 'slides-01.pdf 저장', exact: true }).click();
  await expect(page.locator('.eclass-courses .archive-feedback')).toHaveText('다운로드/slides-01.pdf 파일을 저장했습니다. (1.6 MB)');
  const [target] = await calls(page, 'files_export_target');
  expect(target).toEqual({ name: 'slides-01.pdf' });
  const [saved] = await calls(page, 'cybercampus_save_file');
  expect(saved.courseKey).toBe('A1');
  expect(saved.destination).toMatch(/\/export\/1\/slides-01\.pdf$/);
  expect(await calls(page, 'files_export')).toEqual([{ path: saved.destination }]);
  // The desktop's save dialog is not the phone's.
  expect(await calls(page, 'plugin:dialog|save')).toEqual([]);
});

test('closing the document picker leaves nothing saved and says nothing', async ({ page }) => {
  await open(page, {}, { picker: { saveAs: null } });
  await views(page).getByRole('button', { name: '강좌 자료', exact: true }).click();
  await page.getByRole('button', { name: 'slides-01.pdf 저장', exact: true }).click();
  await expect.poll(async () => (await calls(page, 'files_export')).length).toBe(1);
  await expect(page.locator('.eclass-courses .archive-feedback')).toHaveText('');
  await expect(page.getByRole('button', { name: 'slides-01.pdf 저장', exact: true })).toHaveText('저장');
});

const term = plannerTerm();
const timetable: CybercampusTimetable = { year: 2026, term: '3', courses: [
  { course_key: 'A1', name: '자료구조실습', slots: [{ weekdays: [1, 3], start: '10:30', end: '11:45', room: null }], from_card: false, skipped: null },
  { course_key: 'A3', name: '운영체제와 시스템 프로그래밍 · 긴 이름', slots: [{ weekdays: [2, 4], start: '09:00', end: '10:15', room: null }], from_card: true, skipped: null },
  { course_key: 'A5', name: '온라인 교양', slots: [], from_card: false, skipped: '수업 시간 표기를 읽지 못했습니다. 온라인 강좌이거나 시간이 정해지지 않은 강좌일 수 있습니다.' },
] };

test('사이버캠퍼스에서 시간 읽기 fits the phone and fills the table on confirm', async ({ page }) => {
  await page.setViewportSize({ width: 358, height: 800 });
  await mockDesktop(page, { extensions: { planner: true }, cybercampusId: '20261234', cybercampusCourses: [] });
  await mockBackButton(page);
  await mockAndroid(page, {});
  await mockCybercampusReads(page, { timetable });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [plannerClass(term, { title: '자료구조실습', weekdays: [1, 3], start: '10:30', end: '11:45', course_key: 'A1' })] });
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await page.getByRole('navigation', { name: '기본 탐색', exact: true }).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '설정', exact: true }).click();
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '학기', exact: true }).click();
  await page.getByRole('button', { name: '사이버캠퍼스에서 시간 읽기', exact: true }).click();
  const panel = page.getByRole('region', { name: '사이버캠퍼스 수업 시간', exact: true });
  await expect(panel.getByRole('list', { name: '넣을 수업', exact: true }).getByRole('listitem')).toHaveCount(1);
  await expect(panel.getByRole('list', { name: '넣지 않는 강좌', exact: true }).getByRole('listitem')).toHaveCount(2);
  await page.waitForTimeout(250);
  expect(await wide(page)).toBeLessThanOrEqual(0);
  expect(await smallControls(panel)).toEqual([]);
  expect(await smallText(panel)).toEqual([]);
  await panel.getByRole('button', { name: '1개 수업을 표에 넣기', exact: true }).click();
  await expect(page.locator('#semester-timetable .timetable-row')).toHaveCount(2);
});

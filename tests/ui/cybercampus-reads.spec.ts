import { expect, test, type Page } from '@playwright/test';
import { callCount, mockDesktop, navigate, openSettings, type FixtureOptions } from './fixture';
import { mockPlanner, plannerAvailability, plannerClass, plannerCommitments, plannerTerm } from './planner-fixture';
import { cybercampusNotification, cybercampusPost, cybercampusSyllabus, mockCybercampusReads, releaseCybercampusReads, type CybercampusReadsOptions } from './cybercampus-reads-fixture';
import type { CybercampusTimetable } from '../../src/lib/types';

// What the Cybercampus connector reads from eClass only when the person asks (archive/cybercampus/reads.rs, DECISIONS
// U35): 알림 and 강좌 자료 (강의자료, 강의계획서) beside 과제·마감, and 사이버캠퍼스에서 시간 읽기 in 설정 › 학기. Only the IPC
// boundary is mocked (cybercampus-reads-fixture.ts). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const board = { id: 'cybercampus', name: '강의 공지', organization: '서강대학교 · 사이버캠퍼스', supported: true, family: 'cybercampus', subscribed: true };
const courses = [
  { course_key: 'A1', name: '자료구조실습', year: 2026, term: '3', meeting: null },
  { course_key: 'A2', name: '확률과통계', year: 2026, term: '3', meeting: null },
];
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);
const views = (page: Page) => page.getByRole('group', { name: '사이버캠퍼스 보기', exact: true });
const alerts = (page: Page) => page.getByRole('list', { name: '사이버캠퍼스 알림', exact: true }).getByRole('button');
const SLIDES = 'https://eclass.sogang.ac.kr/ilos/co/efile_download.acl?FILE_SEQ=SYNMAT01&CONTENT_SEQ=8100001';

async function open(page: Page, reads: CybercampusReadsOptions = {}, options: FixtureOptions = {}) {
  await mockDesktop(page, { sourceList: [board], cybercampusId: '20990001', cybercampusCourses: courses, ...options });
  await mockCybercampusReads(page, reads);
  await page.goto('/');
  await navigate(page, '과제·마감');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('과제·마감');
}

test('알림 reads eClass only when shown, follows the clock setting and leads each row to what it announces', async ({ page }) => {
  await open(page, { notifications: [
    cybercampusNotification({ target: { kind: 'notice', document_id: 1 } }),
    cybercampusNotification({ kind: '과제', title: '새로운 과제가 있습니다. "과제 1"', read: true, posted: '10월 20일 09:05', at: '2026-10-20T09:05', target: { kind: 'tasks' } }),
    cybercampusNotification({ course_key: 'A2', course: '확률과통계(02)', kind: '강의자료', title: '새로운 강의자료가 있습니다. "2주차 읽기 자료"', posted: '3시간 전', at: null, target: { kind: 'materials' } }),
    cybercampusNotification({ course_key: 'A9', course: '지난 강좌(01)', kind: '토론', title: '새로운 토론이 있습니다. "조별 토론"', target: { kind: 'course' } }),
  ], materials: { A2: [cybercampusPost({ title: '2주차 읽기 자료', week: '2 주', period: '9월 8일 ~ 9월 14일' })] } }, { clockFormat: '12h' });
  // 과제·마감 is shown first and is what the last sync stored: nothing is read from eClass.
  await expect(views(page).getByRole('button', { name: '과제·마감', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await views(page).getByRole('button', { name: '알림', exact: true }).click();
  await expect(alerts(page)).toHaveCount(4);
  expect(await callCount(page, 'cybercampus_notifications')).toBe(1);
  await expect(alerts(page).nth(0)).toHaveAccessibleName('읽지 않음, 공지사항, 새로운 공지사항이 있습니다. "중간고사 안내", 자료구조실습(01), 10월 23일 오후 3:00, 공지 열기');
  await expect(alerts(page).nth(1)).toHaveAccessibleName('과제, 새로운 과제가 있습니다. "과제 1", 자료구조실습(01), 10월 20일 오전 9:05, 과제·마감 보기');
  // A relative time names no clock time, so it shows as eClass wrote it.
  await expect(alerts(page).nth(2)).toContainText('3시간 전');
  await expect(page.locator('.eclass-alerts .footnote')).toContainText('알림을 보내지 않습니다');

  // 강의자료 opens the course's 강의자료.
  await alerts(page).nth(2).click();
  await expect(views(page).getByRole('button', { name: '강좌 자료', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByLabel('강좌', { exact: true })).toHaveValue('A2');
  await expect(page.getByRole('group', { name: '강좌 자료 보기', exact: true }).getByRole('button', { name: '강의자료', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.material-title')).toHaveText(['2주차 읽기 자료']);
  expect(await calls(page, 'cybercampus_materials')).toEqual([{ courseKey: 'A2' }]);

  // 과제 goes to 과제·마감; a course the last sync did not list is offered under the name the row gives it.
  await views(page).getByRole('button', { name: '알림', exact: true }).click();
  await alerts(page).nth(1).click();
  await expect(views(page).getByRole('button', { name: '과제·마감', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('heading', { name: '가져온 과제가 없습니다', exact: true })).toBeVisible();
  await views(page).getByRole('button', { name: '알림', exact: true }).click();
  await alerts(page).nth(3).click();
  await expect(page.getByLabel('강좌', { exact: true })).toHaveValue('A9');
  await expect(page.getByLabel('강좌', { exact: true }).locator('option')).toHaveText(['자료구조실습', '확률과통계', '지난 강좌(01)']);

  // An archived notice opens in the reader.
  await views(page).getByRole('button', { name: '알림', exact: true }).click();
  await alerts(page).nth(0).click();
  await expect(page.getByRole('region', { name: '보관된 공지 읽기', exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('받은 소식');
});

test('강좌 자료 lists 강의자료 by week and downloads a file only when it is saved where the person picks', async ({ page }) => {
  await open(page, { savePath: '/picked/slides-01.pdf', materials: { A1: [
    cybercampusPost(),
    cybercampusPost({ title: '수업 안내', files: [] }),
    cybercampusPost({ week: '2 주', period: '9월 8일 ~ 9월 14일', title: '2주차 읽기 자료', files: [{ name: 'reading-02.pdf', size: null, url: 'https://eclass.sogang.ac.kr/ilos/co/efile_download.acl?FILE_SEQ=SYNMAT03' }] }),
  ] } });
  await views(page).getByRole('button', { name: '강좌 자료', exact: true }).click();
  await expect(page.getByLabel('강좌', { exact: true })).toHaveValue('A1');
  const first = page.getByRole('region', { name: '1 주 9월 1일 ~ 9월 7일', exact: true });
  await expect(first.locator('.material-title')).toHaveText(['1주차 강의 슬라이드', '수업 안내']);
  await expect(first.getByRole('list', { name: '1주차 강의 슬라이드 파일', exact: true })).toContainText('slides-01.pdf1.6MB');
  await expect(first).toContainText('첨부 파일 없음');
  await expect(page.getByRole('region', { name: '2 주 9월 8일 ~ 9월 14일', exact: true })).toContainText('reading-02.pdf');
  // Nothing was downloaded to show the list.
  expect(await calls(page, 'cybercampus_save_file')).toEqual([]);
  await page.getByRole('button', { name: 'slides-01.pdf 저장', exact: true }).click();
  await expect(page.locator('.eclass-courses .archive-feedback')).toHaveText('slides-01.pdf 파일을 저장했습니다. (1.6 MB) Rhythm은 이 파일을 따로 보관하지 않습니다.');
  expect((await calls(page, 'plugin:dialog|save')).map((args) => args.options.defaultPath)).toEqual(['slides-01.pdf']);
  expect(await calls(page, 'cybercampus_save_file')).toEqual([{ courseKey: 'A1', url: SLIDES, destination: '/picked/slides-01.pdf' }]);
  // Another course reads its own list; one with none says so.
  await page.getByLabel('강좌', { exact: true }).selectOption('A2');
  await expect(page.getByText('이 강좌에는 올라온 강의자료가 없습니다.')).toBeVisible();
  expect(await calls(page, 'cybercampus_materials')).toEqual([{ courseKey: 'A1' }, { courseKey: 'A2' }]);
});

test('a closed save dialog downloads nothing', async ({ page }) => {
  await open(page, { savePath: null, materials: { A1: [cybercampusPost()] } });
  await views(page).getByRole('button', { name: '강좌 자료', exact: true }).click();
  await page.getByRole('button', { name: 'slides-01.pdf 저장', exact: true }).click();
  await expect.poll(() => callCount(page, 'plugin:dialog|save')).toBe(1);
  await expect(page.getByRole('button', { name: 'slides-01.pdf 저장', exact: true })).toHaveText('저장');
  expect(await calls(page, 'cybercampus_save_file')).toEqual([]);
  await expect(page.locator('.eclass-courses .archive-feedback')).toHaveText('');
});

test('강의계획서 shows the sanitized page and saves its file, and a course without one says so', async ({ page }) => {
  await open(page, { savePath: '/picked/plan.pdf', syllabus: { A1: cybercampusSyllabus({
    // The backend sanitized it; the screen copies it once more through its allowlist.
    html: '<p>강의 개요</p><table><tr><th>학점</th><td>3</td></tr></table><p><a href="https://eclass.sogang.ac.kr/ilos/main/main_form.acl">사이버캠퍼스에서 보기</a></p><img src="https://example.invalid/x.png"><script>window.__ran = true</script>',
  }) } });
  await views(page).getByRole('button', { name: '강좌 자료', exact: true }).click();
  await page.getByRole('group', { name: '강좌 자료 보기', exact: true }).getByRole('button', { name: '강의계획서', exact: true }).click();
  await expect(page.locator('.syllabus-facts dt')).toHaveText(['담당 교수', '이메일']);
  await expect(page.locator('.syllabus-facts dd')).toHaveText(['김교수', 'instructor@example.org']);
  expect(await calls(page, 'cybercampus_syllabus')).toEqual([{ courseKey: 'A1' }]);
  await page.getByText('사이버캠퍼스 강의계획서 화면의 글', { exact: true }).click();
  const body = page.locator('.syllabus-body');
  await expect(body.locator('table')).toContainText('학점3');
  await expect(body.locator('img, script')).toHaveCount(0);
  expect(await page.evaluate(() => (window as any).__ran)).toBeUndefined();
  await body.getByRole('link', { name: /사이버캠퍼스에서 보기/ }).click();
  expect(await calls(page, 'archive_open_original')).toEqual([{ url: 'https://eclass.sogang.ac.kr/ilos/main/main_form.acl' }]);
  await page.getByRole('button', { name: '계획서 파일 저장', exact: true }).click();
  await expect(page.locator('.eclass-courses .archive-feedback')).toContainText('2026년도_2학기_자료구조실습_강의계획서.pdf 파일을 저장했습니다.');
  expect(await calls(page, 'cybercampus_save_file')).toEqual([{ courseKey: 'A1', url: 'https://eclass.sogang.ac.kr/ilos/co/plan_download.acl?KJKEY=A1&FILE_SEQ=SYNPLAN01', destination: '/picked/plan.pdf' }]);
  await page.getByLabel('강좌', { exact: true }).selectOption('A2');
  await expect(page.getByText('이 강좌의 강의계획서가 사이버캠퍼스에 아직 없습니다.')).toBeVisible();
});

test('without a saved login nothing is asked of eClass, and the page says where to save one', async ({ page }) => {
  await open(page, {}, { cybercampusId: null });
  await views(page).getByRole('button', { name: '알림', exact: true }).click();
  await expect(page.getByRole('heading', { name: '사이버캠퍼스 로그인 정보가 없습니다' })).toBeVisible();
  await views(page).getByRole('button', { name: '강좌 자료', exact: true }).click();
  await expect(page.getByRole('heading', { name: '사이버캠퍼스 로그인 정보가 없습니다' })).toBeVisible();
  for (const command of ['cybercampus_notifications', 'cybercampus_materials', 'cybercampus_syllabus']) expect(await callCount(page, command), command).toBe(0);
  await page.getByRole('button', { name: '사이버캠퍼스 설정', exact: true }).click();
  await expect(page.getByRole('group', { name: '사이버캠퍼스 로그인' })).toBeVisible();
});

test('a rejected login is not used again until it is saved again', async ({ page }) => {
  await open(page, { notifications: [cybercampusNotification()] });
  await openSettings(page, '사이버캠퍼스');
  const login = page.getByRole('group', { name: '사이버캠퍼스 로그인' });
  await login.getByRole('textbox', { name: '사이버캠퍼스 아이디(학번)' }).fill('20990001');
  await login.getByLabel('사이버캠퍼스 비밀번호').fill('wrong');
  await login.getByRole('button', { name: '다시 저장', exact: true }).click();
  await expect(login.getByRole('alert')).toContainText('로그인에 실패했습니다');
  await navigate(page, '과제·마감');
  await views(page).getByRole('button', { name: '알림', exact: true }).click();
  await expect(page.getByRole('heading', { name: '사이버캠퍼스 로그인을 다시 저장해 주세요' })).toBeVisible();
  expect(await callCount(page, 'cybercampus_notifications')).toBe(0);
});

test('a read shows that it is loading, stops when the person leaves, and a failure offers to read again', async ({ page }) => {
  await open(page, { hold: ['cybercampus_materials'], fail: { cybercampus_notifications: ['사이버캠퍼스에 안전하게 연결하지 못했습니다. 연결 상태를 확인해 주세요.'] },
    notifications: [cybercampusNotification()] });
  await views(page).getByRole('button', { name: '강좌 자료', exact: true }).click();
  await expect(page.getByRole('status').filter({ hasText: '자료구조실습 강의자료를 사이버캠퍼스에서 불러오는 중입니다…' })).toBeVisible();
  await expect(page.locator('.eclass-courses')).toHaveAttribute('aria-busy', 'true');
  // Leaving the view cancels the read in flight.
  await views(page).getByRole('button', { name: '알림', exact: true }).click();
  await expect.poll(() => callCount(page, 'cybercampus_cancel_read')).toBe(1);
  await expect(page.locator('.eclass-alerts').getByRole('alert')).toHaveText('사이버캠퍼스에 안전하게 연결하지 못했습니다. 연결 상태를 확인해 주세요.');
  await page.locator('.eclass-alerts-retry').getByRole('button', { name: '다시 불러오기', exact: true }).click();
  await expect(alerts(page)).toHaveCount(1);
  await releaseCybercampusReads(page);
});

test('a read refused for the login offers 설정 › 사이버캠퍼스, and an empty list says so', async ({ page }) => {
  await open(page, { notifications: [], fail: { cybercampus_materials: ['사이버캠퍼스 로그인에 실패했습니다. 아이디와 비밀번호를 확인해 다시 저장해 주세요.'] } });
  await views(page).getByRole('button', { name: '알림', exact: true }).click();
  await expect(page.getByRole('heading', { name: '새 알림이 없습니다' })).toBeVisible();
  await views(page).getByRole('button', { name: '강좌 자료', exact: true }).click();
  await expect(page.locator('.eclass-courses').getByRole('alert')).toContainText('로그인에 실패했습니다');
  await page.getByRole('button', { name: '사이버캠퍼스 로그인 설정', exact: true }).click();
  await expect(page.getByRole('group', { name: '사이버캠퍼스 로그인' })).toBeVisible();
});

// 설정 › 학기's 사이버캠퍼스에서 시간 읽기.
const id = (n: number) => '01937000-0000-7000-8000-' + n.toString(16).padStart(12, '0');
const term = plannerTerm();
const dataStructures = plannerClass(term, { id: id(0xd301), title: '자료구조실습', weekdays: [1, 3], start: '10:30', end: '11:45', location: '정하상관 301호', course_key: 'A1' });
const statistics = plannerClass(term, { id: id(0xd302), title: '확률과 통계', weekdays: [2, 4], start: '15:00', end: '16:15' });
const seminar = plannerClass(term, { id: id(0xd303), title: '세미나', weekdays: [5], start: '13:00', end: '14:00' });
const timetable: CybercampusTimetable = { year: 2026, term: '3', courses: [
  { course_key: 'A1', name: '자료구조실습', slots: [{ weekdays: [1, 3], start: '09:00', end: '10:15', room: null }], from_card: false, skipped: null },
  { course_key: 'A2', name: '확률과통계', slots: [{ weekdays: [2, 4], start: '15:00', end: '16:15', room: null }], from_card: false, skipped: null },
  { course_key: 'A3', name: '운영체제', slots: [{ weekdays: [2], start: '09:00', end: '10:15', room: 'K관 301호' }, { weekdays: [4], start: '13:30', end: '14:45', room: null }], from_card: false, skipped: null },
  { course_key: 'A4', name: '컴퓨터네트워크', slots: [{ weekdays: [5], start: '13:30', end: '14:45', room: null }], from_card: true, skipped: null },
  { course_key: 'A5', name: '온라인 교양', slots: [], from_card: false, skipped: '수업 시간 표기를 읽지 못했습니다. 온라인 강좌이거나 시간이 정해지지 않은 강좌일 수 있습니다.' },
] };

async function openSemester(page: Page) {
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '학기', exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: '학기', exact: true })).toBeVisible();
}

test('사이버캠퍼스에서 시간 읽기 previews what would go in and why the rest would not, and fills the table only on confirm', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat: '12h', cybercampusId: '20261234', cybercampusCourses: [] });
  await mockCybercampusReads(page, { timetable });
  await mockPlanner(page, { semester: true, terms: [term], commitments: [dataStructures, statistics, seminar] });
  await page.goto('/');
  await openSemester(page);
  expect(await callCount(page, 'cybercampus_read_timetable')).toBe(0);
  await page.getByRole('button', { name: '사이버캠퍼스에서 시간 읽기', exact: true }).click();
  const panel = page.getByRole('region', { name: '사이버캠퍼스 수업 시간', exact: true });
  await expect(panel.getByRole('list', { name: '넣을 수업', exact: true }).getByRole('listitem')).toHaveText(['운영체제화 오전 9:00–오전 10:15K관 301호', '운영체제목 오후 1:30–오후 2:45']);
  await expect(panel.getByRole('list', { name: '넣지 않는 강좌', exact: true }).getByRole('listitem')).toHaveText([
    '자료구조실습이미 시간표에 있는 강좌입니다.',
    '확률과통계같은 이름의 수업이 이미 시간표에 있습니다.',
    '컴퓨터네트워크같은 시간에 ‘세미나’ 수업이 이미 있습니다.',
    '온라인 교양수업 시간 표기를 읽지 못했습니다. 온라인 강좌이거나 시간이 정해지지 않은 강좌일 수 있습니다.',
  ]);
  await expect(panel).toContainText('사이버캠퍼스 2026년 2학기 강좌 5개를 읽었습니다.');
  await panel.getByRole('button', { name: '2개 수업을 표에 넣기', exact: true }).click();
  await expect(panel).toHaveCount(0);
  await expect(page.locator('#semester-timetable > .archive-feedback')).toHaveText('사이버캠퍼스의 수업 2개를 표에 넣었습니다. 확인한 뒤 시간표를 저장해 주세요.');
  const rows = page.locator('#semester-timetable .timetable-row');
  await expect(rows).toHaveCount(5);
  await expect(rows.nth(3).getByLabel('과목', { exact: true })).toHaveValue('운영체제');
  await expect(rows.nth(3).getByLabel('장소 (선택)', { exact: true })).toHaveValue('K관 301호');
  await expect(rows.nth(4).getByRole('group', { name: '운영체제 요일', exact: true }).getByRole('button', { pressed: true })).toHaveText(['목']);
  // The rows already there are as they were, and nothing is saved before 시간표 저장.
  await expect(rows.nth(0).getByRole('group', { name: '자료구조실습 요일', exact: true }).getByRole('button', { pressed: true })).toHaveText(['월', '수']);
  expect(await calls(page, 'planner_put_timetable')).toEqual([]);
  await page.getByRole('button', { name: '시간표 저장', exact: true }).click();
  await expect(page.locator('#semester-timetable > .archive-feedback')).toContainText('시간표를 저장했습니다.');
  const saved = (await calls(page, 'planner_put_timetable'))[0].rows;
  expect(saved.filter((row: any) => row.course_key === 'A3').map((row: any) => [row.weekdays, row.start, row.end, row.location])).toEqual([[[2], '09:00', '10:15', 'K관 301호'], [[4], '13:30', '14:45', null]]);
  expect((await plannerCommitments(page)).filter((item) => item.course_key === 'A1')).toHaveLength(1);
});

test('the lecture times are not offered while the hours are in another zone, and a failed read can be read again', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, cybercampusId: '20261234', cybercampusCourses: [] });
  await mockCybercampusReads(page, { timetable, fail: { cybercampus_read_timetable: ['사이버캠퍼스 응답 시간이 초과되었습니다.'] } });
  await mockPlanner(page, { semester: true, terms: [term], availability: plannerAvailability({ time_zone: 'America/New_York' }) });
  await page.goto('/');
  await openSemester(page);
  await page.getByRole('button', { name: '사이버캠퍼스에서 시간 읽기', exact: true }).click();
  const panel = page.getByRole('region', { name: '사이버캠퍼스 수업 시간', exact: true });
  await expect(panel.getByRole('alert')).toHaveText('사이버캠퍼스 응답 시간이 초과되었습니다.');
  await panel.getByRole('button', { name: '다시 읽기', exact: true }).click();
  await expect(panel.getByRole('note')).toContainText('가용 시간의 시간대가 America/New_York이어서 넣지 않습니다.');
  await expect(panel.getByRole('button', { name: /수업을 표에 넣기/ })).toHaveCount(0);
  // Closing while it reads cancels the read.
  await panel.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(panel).toHaveCount(0);
  await expect(page.getByRole('button', { name: '사이버캠퍼스에서 시간 읽기', exact: true })).toBeFocused();
});

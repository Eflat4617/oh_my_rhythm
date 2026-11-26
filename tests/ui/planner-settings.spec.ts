import { expect, test, type Page } from '@playwright/test';
import { mockDesktop, navigate, openSettings } from './fixture';
import { changePlannerAvailability, mockPlanner, plannerAvailability, plannerState } from './planner-fixture';

// 설정 › 계획 (AvailabilitySettings.svelte) and the 할 일 menu item the
// `planner` extension adds. Only the IPC boundary is mocked (planner-fixture.ts).

async function openPlanner(page: Page) {
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '계획', exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: '가용 시간', exact: true })).toBeVisible();
}

// A weekday's window chips and its add button (not the editors inside them).
const weekday = (page: Page, name: string) => page.getByRole('list', { name, exact: true }).locator(':scope > li > button');
const feedback = (page: Page) => page.locator('#planner-settings .archive-feedback');

async function addWindow(page: Page, day: string) {
  await page.getByRole('button', { name: `${day} 시간 추가`, exact: true }).click();
  return page.getByRole('dialog', { name: `${day} 시간 추가`, exact: true });
}

test('the planner extension puts 할 일 below 오늘 and 계획 after 일반, and turning it off hides both', async ({ page }) => {
  await mockDesktop(page);
  await mockPlanner(page);
  await page.goto('/');
  const sidebar = page.getByRole('navigation', { name: '기본 탐색', exact: true });
  const primary = sidebar.locator('.source-list').first().locator('.source-label');
  const panes = page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button');
  await expect(sidebar.getByRole('button', { name: '할 일', exact: true })).toHaveCount(0);
  await openSettings(page, '확장 기능');
  await expect(panes.getByText('계획', { exact: true })).toHaveCount(0);

  await page.getByRole('switch', { name: '계획 사용 설정', exact: true }).click();
  // 노트 (the planner's notes) follows 할 일.
  await expect(primary).toHaveText(['오늘', '할 일', '노트', '받은 소식', '탐색', '보관함', '기회', '과제·마감', '캘린더', '휴지통']);
  await expect(panes).toHaveText(['확장 기능', '일반', '계획', '게시판', '사이버캠퍼스', '개인화', 'AI', '알림·백그라운드', '기기 동기화', '데이터 및 정보']);

  // Without weekly hours, the task page leads to the hours a plan needs.
  await sidebar.getByRole('button', { name: '할 일', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: '할 일', exact: true })).toBeVisible();
  await expect(sidebar.getByRole('button', { name: '할 일', exact: true })).toHaveAttribute('aria-current', 'page');
  await page.getByRole('button', { name: '가용 시간 정하기', exact: true }).click();
  await expect(page.getByRole('heading', { level: 2, name: '계획', exact: true })).toBeFocused();
  await expect(page.getByRole('heading', { level: 3, name: '가용 시간', exact: true })).toBeVisible();

  await panes.getByText('확장 기능', { exact: true }).click();
  await page.getByRole('switch', { name: '계획 사용 설정', exact: true }).click();
  await expect(sidebar.getByRole('button', { name: '할 일', exact: true })).toHaveCount(0);
  await expect(sidebar.getByRole('button', { name: '노트', exact: true })).toHaveCount(0);
  await expect(panes.getByText('계획', { exact: true })).toHaveCount(0);
});

test('weekly hours save, survive reopening, and can be changed and removed', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page);
  await page.goto('/');
  await openPlanner(page);
  await expect(page.getByText('아직 정한 시간이 없어 계획을 세울 수 없습니다.', { exact: false })).toBeVisible();

  // One window on every weekday at once, until the end of the day.
  const editor = await addWindow(page, '월요일');
  await expect(editor.getByRole('button', { name: '월요일', exact: true })).toHaveAttribute('aria-pressed', 'true');
  for (const name of ['화요일', '수요일', '목요일', '금요일']) await editor.getByRole('button', { name, exact: true }).click();
  await editor.getByRole('group', { name: '시작 시각', exact: true }).getByRole('combobox', { name: '시', exact: true }).selectOption('10');
  const end = editor.getByRole('group', { name: '끝나는 시각', exact: true });
  await end.getByRole('combobox', { name: '시', exact: true }).selectOption({ label: '밤 12시' });
  await expect(end.getByRole('combobox', { name: '분', exact: true })).toBeDisabled();
  await editor.getByRole('button', { name: '저장', exact: true }).click();
  await expect(editor).toBeHidden();
  await expect(feedback(page)).toHaveText('가용 시간을 저장했습니다.');
  await expect(page.getByText('아직 정한 시간이 없어', { exact: false })).toHaveCount(0);
  for (const day of ['월요일', '화요일', '수요일', '목요일', '금요일']) await expect(weekday(page, day)).toHaveText(['오전 10:00–밤 12:00', '+ 추가']);
  await expect(weekday(page, '토요일')).toHaveText(['+ 추가']);
  expect((await plannerState(page)).availability).toMatchObject({
    version: 2, rules: [1, 2, 3, 4, 5].map((day) => ({ weekday: day, start_local: '10:00', end_local: '24:00', kind: 'work' })),
  });

  await navigate(page, '오늘');
  await openPlanner(page);
  await expect(weekday(page, '월요일')).toHaveText(['오전 10:00–밤 12:00', '+ 추가']);

  await page.getByRole('button', { name: '월요일 오전 10:00–밤 12:00 수정', exact: true }).click();
  const change = page.getByRole('dialog', { name: '월요일 오전 10:00–밤 12:00 수정', exact: true });
  await expect(change.getByRole('group', { name: '요일', exact: true })).toHaveCount(0);
  const changeEnd = change.getByRole('group', { name: '끝나는 시각', exact: true });
  await changeEnd.getByRole('combobox', { name: '시', exact: true }).selectOption('6');
  await changeEnd.getByRole('combobox', { name: '분', exact: true }).selectOption('30');
  await change.getByRole('button', { name: '저장', exact: true }).click();
  await expect(change).toBeHidden();
  await expect(weekday(page, '월요일')).toHaveText(['오전 10:00–오후 6:30', '+ 추가']);

  await page.getByRole('button', { name: '화요일 오전 10:00–밤 12:00 수정', exact: true }).click();
  await page.getByRole('dialog', { name: '화요일 오전 10:00–밤 12:00 수정', exact: true }).getByRole('button', { name: '삭제', exact: true }).click();
  await expect(weekday(page, '화요일')).toHaveText(['+ 추가']);
  await expect(page.getByRole('button', { name: '화요일 시간 추가', exact: true })).toBeFocused();
  await expect(feedback(page)).toHaveText('가용 시간을 지웠습니다.');
  expect((await plannerState(page)).availability.rules).toEqual([
    { weekday: 1, start_local: '10:00', end_local: '18:30', kind: 'work' },
    ...[3, 4, 5].map((day) => ({ weekday: day, start_local: '10:00', end_local: '24:00', kind: 'work' })),
  ]);
});

test('a new window starts in free time, and one that ends before it starts or overlaps another cannot be saved', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { availability: plannerAvailability({ rules: [{ weekday: 1, start_local: '09:00', end_local: '12:00', kind: 'work' }] }) });
  await page.goto('/');
  await openPlanner(page);
  const editor = await addWindow(page, '월요일');
  const save = editor.getByRole('button', { name: '저장', exact: true });
  const start = editor.getByRole('group', { name: '시작 시각', exact: true });
  const end = editor.getByRole('group', { name: '끝나는 시각', exact: true });
  // Monday's morning is taken, so the new window follows it.
  await expect(start.getByRole('combobox', { name: '시', exact: true }).locator('option:checked')).toHaveText('12시');
  await expect(end.getByRole('combobox', { name: '시', exact: true }).locator('option:checked')).toHaveText('3시');
  await expect(editor.getByRole('alert')).toHaveCount(0);
  await expect(save).toBeEnabled();

  await start.getByRole('button', { name: '오전', exact: true }).click();
  await start.getByRole('combobox', { name: '시', exact: true }).selectOption('10');
  await expect(editor.getByRole('alert')).toHaveText('같은 요일의 다른 시간과 겹칩니다.');
  await expect(save).toBeDisabled();
  // Only on Tuesday, the same hours are free.
  await editor.getByRole('button', { name: '월요일', exact: true }).click();
  await expect(save).toBeDisabled();
  await editor.getByRole('button', { name: '화요일', exact: true }).click();
  await expect(editor.getByRole('alert')).toHaveCount(0);
  await expect(save).toBeEnabled();
  await start.getByRole('button', { name: '오후', exact: true }).click();
  await start.getByRole('combobox', { name: '시', exact: true }).selectOption('7');
  await expect(editor.getByRole('alert')).toHaveText('끝나는 시각은 시작 시각보다 늦어야 합니다.');
  await expect(save).toBeDisabled();
  await page.keyboard.press('Escape');
  await expect(editor).toBeHidden();
  expect((await plannerState(page)).availability.version).toBe(1);
});

test('the daily limit and the estimate save at once and keep what this pane does not edit', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true }, clockFormat: '24h' });
  const seeded = plannerAvailability({
    rules: [{ weekday: 6, start_local: '13:00', end_local: '18:00', kind: 'focus' }],
    exceptions: [{ date: '2026-12-25', kind: 'off', start_local: null, end_local: null }],
    prefs: { ...plannerAvailability().prefs, max_daily_focus_min: 200, break_after_min: 90, day_start_local: '07:00', day_end_local: '23:00' },
  });
  await mockPlanner(page, { availability: seeded });
  await page.goto('/');
  await openPlanner(page);
  await expect(weekday(page, '토요일')).toHaveText(['13:00–18:00', '+ 추가']);
  await expect(page.locator('#planner-settings .settings-row').filter({ hasText: '시간대' })).toContainText('Asia/Seoul');
  const limit = page.getByRole('combobox', { name: '하루 집중 한도', exact: true });
  await expect(limit.locator('option:checked')).toHaveText('3시간 20분');
  await limit.selectOption({ label: '6시간' });
  await expect(feedback(page)).toHaveText('하루 집중 한도를 저장했습니다.');
  const estimate = page.getByRole('group', { name: '추정 기준', exact: true });
  await expect(estimate.getByRole('button', { name: '보통', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await estimate.getByRole('button', { name: '넉넉하게', exact: true }).click();
  await expect(estimate.getByRole('button', { name: '넉넉하게', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(feedback(page)).toHaveText('추정 기준을 저장했습니다.');

  // A changed window keeps its kind.
  await page.getByRole('button', { name: '토요일 13:00–18:00 수정', exact: true }).click();
  const change = page.getByRole('dialog', { name: '토요일 13:00–18:00 수정', exact: true });
  await change.getByRole('group', { name: '끝나는 시각', exact: true }).getByRole('combobox', { name: '시', exact: true }).selectOption('20');
  await change.getByRole('button', { name: '저장', exact: true }).click();
  await expect(weekday(page, '토요일')).toHaveText(['13:00–20:00', '+ 추가']);

  expect((await plannerState(page)).availability).toEqual({
    ...seeded, version: 4,
    rules: [{ weekday: 6, start_local: '13:00', end_local: '20:00', kind: 'focus' }],
    prefs: { ...seeded.prefs, max_daily_focus_min: 360, risk_level: 'p90' },
  });
});

test('hours changed elsewhere (412) are read again and announced, and the next change saves', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page);
  await page.goto('/');
  await openPlanner(page);
  await changePlannerAvailability(page, { rules: [{ weekday: 2, start_local: '19:00', end_local: '22:00', kind: 'work' }] });

  const editor = await addWindow(page, '월요일');
  await editor.getByRole('button', { name: '저장', exact: true }).click();
  await expect(editor).toBeHidden();
  const stale = '그사이 다른 곳에서 가용 시간이 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 바꿔 주세요.';
  await expect(page.locator('#planner-settings').getByRole('alert')).toHaveText(stale);
  await expect(weekday(page, '화요일')).toHaveText(['오후 7:00–오후 10:00', '+ 추가']);
  await expect(weekday(page, '월요일')).toHaveText(['+ 추가']);
  expect((await plannerState(page)).availability).toMatchObject({ version: 2, rules: [{ weekday: 2 }] });

  // A preference refused the same way shows the stored value again.
  await changePlannerAvailability(page, {});
  const limit = page.getByRole('combobox', { name: '하루 집중 한도', exact: true });
  await limit.selectOption({ label: '6시간' });
  await expect(page.locator('#planner-settings').getByRole('alert')).toHaveText(stale);
  await expect(limit.locator('option:checked')).toHaveText('4시간');

  const again = await addWindow(page, '월요일');
  await again.getByRole('button', { name: '저장', exact: true }).click();
  await expect(again).toBeHidden();
  await expect(page.locator('#planner-settings').getByRole('alert')).toHaveCount(0);
  await expect(weekday(page, '월요일')).toHaveText(['오전 9:00–오후 6:00', '+ 추가']);
  expect((await plannerState(page)).availability).toMatchObject({
    version: 4, rules: [{ weekday: 1, start_local: '09:00', end_local: '18:00' }, { weekday: 2, start_local: '19:00' }],
    prefs: { max_daily_focus_min: 240 },
  });
});

test('a refused save keeps the editor open with the reason, and a failed load can be retried', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { failNext: {
    planner_get_availability: { code: 'internal_error', message: '계획 데이터를 저장하지 못했습니다.', issues: [] },
    planner_put_availability: { code: 'forbidden', message: '계획 확장 기능이 꺼져 있습니다.', issues: [] },
  } });
  await page.goto('/');
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '계획', exact: true }).click();
  await expect(page.locator('#planner-settings').getByRole('alert')).toContainText('가용 시간을 불러오지 못했습니다.');
  await page.locator('#planner-settings').getByRole('button', { name: '다시 시도', exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: '가용 시간', exact: true })).toBeVisible();
  await expect(page.locator('#planner-settings').getByRole('alert')).toHaveCount(0);

  const editor = await addWindow(page, '수요일');
  await editor.getByRole('button', { name: '저장', exact: true }).click();
  await expect(editor.getByRole('alert')).toHaveText('계획 확장 기능이 꺼져 있습니다.');
  await expect(weekday(page, '수요일')).toHaveText(['+ 추가']);
  await editor.getByRole('button', { name: '저장', exact: true }).click();
  await expect(editor).toBeHidden();
  await expect(weekday(page, '수요일')).toHaveText(['오전 9:00–오후 6:00', '+ 추가']);
});

test('at a narrow width the pane and its editor stay inside the window', async ({ page }) => {
  await page.setViewportSize({ width: 560, height: 900 });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page, { availability: plannerAvailability({ rules: [1, 2, 3].flatMap((day) => [
    { weekday: day, start_local: '09:00', end_local: '12:00', kind: 'work' as const },
    { weekday: day, start_local: '13:00', end_local: '18:00', kind: 'work' as const },
    { weekday: day, start_local: '19:30', end_local: '24:00', kind: 'work' as const },
  ]) }) });
  await page.goto('/');
  await openPlanner(page);
  await expect(weekday(page, '월요일')).toHaveCount(4);
  const overflow = () => page.evaluate(() => {
    const pane = document.querySelector('.settings-pane')!;
    return { page: document.documentElement.scrollWidth - document.documentElement.clientWidth, pane: pane.scrollWidth - pane.clientWidth };
  });
  expect(await overflow()).toEqual({ page: 0, pane: 0 });
  for (const chip of await weekday(page, '월요일').all()) {
    const box = (await chip.boundingBox())!;
    expect(box.x + box.width).toBeLessThanOrEqual(560);
  }
  const editor = await addWindow(page, '목요일');
  const box = (await editor.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(560);
  await expect(editor.getByRole('button', { name: '저장', exact: true })).toBeInViewport();
});

// Days that differ from the week, and the break rule. It is Tuesday
// 2026-11-24, 10:00 in Seoul, the owner's zone.
test.describe('day exceptions and breaks', () => {
  test.use({ timezoneId: 'Asia/Seoul' });
  test.beforeEach(async ({ page }) => {
    await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
  });

  const day = (page: Page, name: string) => page.getByRole('list', { name, exact: true }).getByRole('button');
  const exceptionRows = (page: Page) => page.getByRole('group', { name: '날짜별 예외', exact: true }).locator('.chip-row > .row-label');
  const alert = (page: Page) => page.locator('#planner-settings > [role="alert"]');

  async function addException(page: Page) {
    await page.getByRole('button', { name: '날짜별 예외 추가', exact: true }).click();
    return page.getByRole('dialog', { name: '날짜별 예외 추가', exact: true });
  }

  test('a day off, part of a day off and extra time save under their date, and can be changed and removed', async ({ page }) => {
    await mockDesktop(page, { extensions: { planner: true } });
    await mockPlanner(page);
    await page.goto('/');
    await openPlanner(page);
    await expect(page.getByText('주간 시간과 다르게 정한 날이 없습니다.', { exact: true })).toBeVisible();

    // A new exception starts today, off all day.
    let editor = await addException(page);
    const date = editor.getByLabel('날짜', { exact: true });
    await expect(date).toHaveValue('2026-11-24');
    await expect(editor.getByRole('button', { name: '하루 쉼', exact: true })).toHaveAttribute('aria-pressed', 'true');
    // A whole day off has no times; the fields stay in place, turned off.
    for (const name of ['시작 시각', '끝나는 시각']) await expect(editor.getByRole('group', { name, exact: true }).getByRole('combobox', { name: '시', exact: true })).toBeDisabled();
    await date.fill('2026-12-25');
    await editor.getByRole('button', { name: '저장', exact: true }).click();
    await expect(editor).toBeHidden();
    await expect(feedback(page)).toHaveText('날짜별 예외를 저장했습니다.');
    await expect(page.getByText('주간 시간과 다르게 정한 날이 없습니다.', { exact: true })).toHaveCount(0);
    await expect(day(page, '12월 25일 (금)')).toHaveText(['하루 쉼']);

    // Part of Christmas Eve's morning off, and the evening added.
    editor = await addException(page);
    await editor.getByLabel('날짜', { exact: true }).fill('2026-12-24');
    await editor.getByRole('button', { name: '일부 쉼', exact: true }).click();
    const end = editor.getByRole('group', { name: '끝나는 시각', exact: true });
    await end.getByRole('combobox', { name: '시', exact: true }).selectOption('12');
    await editor.getByRole('button', { name: '저장', exact: true }).click();
    await expect(editor).toBeHidden();
    editor = await addException(page);
    await editor.getByLabel('날짜', { exact: true }).fill('2026-12-24');
    await editor.getByRole('button', { name: '시간 추가', exact: true }).click();
    const start = editor.getByRole('group', { name: '시작 시각', exact: true });
    await start.getByRole('button', { name: '오후', exact: true }).click();
    await start.getByRole('combobox', { name: '시', exact: true }).selectOption('7');
    await editor.getByRole('group', { name: '끝나는 시각', exact: true }).getByRole('combobox', { name: '시', exact: true }).selectOption('10');
    await editor.getByRole('button', { name: '저장', exact: true }).click();
    await expect(editor).toBeHidden();
    await expect(exceptionRows(page)).toHaveText(['12월 24일 (목)', '12월 25일 (금)']);
    await expect(day(page, '12월 24일 (목)')).toHaveText(['쉼 오전 9:00–오후 12:00', '추가 오후 7:00–오후 10:00']);
    expect((await plannerState(page)).availability).toMatchObject({
      version: 4,
      exceptions: [
        { date: '2026-12-24', kind: 'off', start_local: '09:00', end_local: '12:00' },
        { date: '2026-12-24', kind: 'extra', start_local: '19:00', end_local: '22:00' },
        { date: '2026-12-25', kind: 'off', start_local: null, end_local: null },
      ],
    });

    // Moving the day off into the next year makes it time added there; focus follows it.
    await page.getByRole('button', { name: '12월 25일 (금) 하루 쉼 수정', exact: true }).click();
    const change = page.getByRole('dialog', { name: '12월 25일 (금) 하루 쉼 수정', exact: true });
    await change.getByLabel('날짜', { exact: true }).fill('2027-01-04');
    await change.getByRole('button', { name: '시간 추가', exact: true }).click();
    await change.getByRole('button', { name: '저장', exact: true }).click();
    await expect(change).toBeHidden();
    await expect(exceptionRows(page)).toHaveText(['12월 24일 (목)', '2027년 1월 4일 (월)']);
    await expect(page.getByRole('button', { name: '2027년 1월 4일 (월) 추가 오전 9:00–오후 6:00 수정', exact: true })).toBeFocused();

    await page.getByRole('button', { name: '12월 24일 (목) 쉼 오전 9:00–오후 12:00 수정', exact: true }).click();
    await page.getByRole('dialog', { name: '12월 24일 (목) 쉼 오전 9:00–오후 12:00 수정', exact: true }).getByRole('button', { name: '삭제', exact: true }).click();
    await expect(feedback(page)).toHaveText('날짜별 예외를 지웠습니다.');
    await expect(page.getByRole('button', { name: '날짜별 예외 추가', exact: true })).toBeFocused();
    await expect(day(page, '12월 24일 (목)')).toHaveText(['추가 오후 7:00–오후 10:00']);
    expect((await plannerState(page)).availability).toMatchObject({
      version: 6,
      exceptions: [
        { date: '2026-12-24', kind: 'extra', start_local: '19:00', end_local: '22:00' },
        { date: '2027-01-04', kind: 'extra', start_local: '09:00', end_local: '18:00' },
      ],
    });

    await navigate(page, '오늘');
    await openPlanner(page);
    await expect(exceptionRows(page)).toHaveText(['12월 24일 (목)', '2027년 1월 4일 (월)']);
  });

  test('an exception that ends before it starts, overlaps another, meets a day off or lies in the past cannot be saved', async ({ page }) => {
    await mockDesktop(page, { extensions: { planner: true } });
    await mockPlanner(page, { availability: plannerAvailability({ exceptions: [
      { date: '2026-12-24', kind: 'off', start_local: '09:00', end_local: '12:00' },
      { date: '2026-12-31', kind: 'off', start_local: null, end_local: null },
    ] }) });
    await page.goto('/');
    await openPlanner(page);
    const editor = await addException(page);
    const save = editor.getByRole('button', { name: '저장', exact: true });
    const problem = editor.getByRole('alert');
    await editor.getByLabel('날짜', { exact: true }).fill('2026-12-24');
    await expect(problem).toHaveText('이날의 다른 예외를 지운 뒤 하루 쉼으로 정해 주세요.');
    await expect(save).toBeDisabled();
    await editor.getByRole('button', { name: '시간 추가', exact: true }).click();
    await expect(problem).toHaveText('같은 날의 다른 시간과 겹칩니다.');
    await expect(save).toBeDisabled();
    const start = editor.getByRole('group', { name: '시작 시각', exact: true });
    await start.getByRole('button', { name: '오후', exact: true }).click();
    await expect(problem).toHaveText('끝나는 시각은 시작 시각보다 늦어야 합니다.');
    await expect(save).toBeDisabled();
    await start.getByRole('combobox', { name: '시', exact: true }).selectOption('1');
    await expect(problem).toHaveCount(0);
    await expect(save).toBeEnabled();
    await editor.getByLabel('날짜', { exact: true }).fill('2026-12-31');
    await expect(problem).toHaveText('이날은 이미 하루 쉬는 날로 정해 두었습니다.');
    await editor.getByLabel('날짜', { exact: true }).fill('2026-11-23');
    await expect(problem).toHaveText('지난 날짜에는 정할 수 없습니다.');
    await editor.getByLabel('날짜', { exact: true }).fill('');
    await expect(problem).toHaveText('날짜를 골라 주세요.');
    await expect(save).toBeDisabled();
    await page.keyboard.press('Escape');
    await expect(editor).toBeHidden();
    expect((await plannerState(page)).availability.version).toBe(1);
  });

  test('past exceptions stay out of the list and can be cleared', async ({ page }) => {
    await mockDesktop(page, { extensions: { planner: true }, clockFormat: '24h' });
    await mockPlanner(page, { availability: plannerAvailability({ exceptions: [
      { date: '2026-11-20', kind: 'off', start_local: null, end_local: null },
      { date: '2026-11-23', kind: 'extra', start_local: '19:00', end_local: '22:00' },
      { date: '2026-11-24', kind: 'off', start_local: '13:00', end_local: '15:00' },
    ] }) });
    await page.goto('/');
    await openPlanner(page);
    await expect(exceptionRows(page)).toHaveText(['11월 24일 (화)']);
    await expect(day(page, '11월 24일 (화)')).toHaveText(['쉼 13:00–15:00']);
    await page.getByRole('button', { name: '지난 날짜의 예외 2개 지우기', exact: true }).click();
    await expect(feedback(page)).toHaveText('지난 날짜의 예외를 지웠습니다.');
    await expect(page.getByRole('button', { name: '지난 날짜의 예외 2개 지우기', exact: true })).toHaveCount(0);
    await expect(page.getByRole('button', { name: '날짜별 예외 추가', exact: true })).toBeFocused();
    expect((await plannerState(page)).availability).toMatchObject({
      version: 2, exceptions: [{ date: '2026-11-24', kind: 'off', start_local: '13:00', end_local: '15:00' }],
    });
  });

  test('a refused exception keeps its editor open with the reason, and one changed elsewhere (412) is read again', async ({ page }) => {
    await mockDesktop(page, { extensions: { planner: true } });
    await mockPlanner(page, { failNext: { planner_put_availability: { code: 'forbidden', message: '계획 확장 기능이 꺼져 있습니다.', issues: [] } } });
    await page.goto('/');
    await openPlanner(page);
    const editor = await addException(page);
    await editor.getByLabel('날짜', { exact: true }).fill('2026-12-25');
    await editor.getByRole('button', { name: '저장', exact: true }).click();
    await expect(editor.getByRole('alert')).toHaveText('계획 확장 기능이 꺼져 있습니다.');
    await expect(page.getByText('주간 시간과 다르게 정한 날이 없습니다.', { exact: true })).toBeVisible();
    await editor.getByRole('button', { name: '저장', exact: true }).click();
    await expect(editor).toBeHidden();
    await expect(day(page, '12월 25일 (금)')).toHaveText(['하루 쉼']);

    await changePlannerAvailability(page, { exceptions: [{ date: '2026-12-01', kind: 'extra', start_local: '19:00', end_local: '22:00' }] });
    await page.getByRole('button', { name: '12월 25일 (금) 하루 쉼 수정', exact: true }).click();
    const change = page.getByRole('dialog', { name: '12월 25일 (금) 하루 쉼 수정', exact: true });
    await change.getByRole('button', { name: '일부 쉼', exact: true }).click();
    await change.getByRole('button', { name: '저장', exact: true }).click();
    await expect(change).toBeHidden();
    await expect(alert(page)).toHaveText('그사이 다른 곳에서 가용 시간이 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 바꿔 주세요.');
    await expect(exceptionRows(page)).toHaveText(['12월 1일 (화)']);
    await expect(day(page, '12월 1일 (화)')).toHaveText(['추가 오후 7:00–오후 10:00']);
    expect((await plannerState(page)).availability).toMatchObject({ version: 3, exceptions: [{ date: '2026-12-01' }] });
  });

  test('the break rule saves at once, and without a limit its length is off', async ({ page }) => {
    await mockDesktop(page, { extensions: { planner: true } });
    const seeded = plannerAvailability({ prefs: { ...plannerAvailability().prefs, break_after_min: 75 } });
    await mockPlanner(page, { availability: seeded });
    await page.goto('/');
    await openPlanner(page);
    const after = page.getByRole('combobox', { name: '연속 집중 한도', exact: true });
    const length = page.getByRole('combobox', { name: '쉬는 시간', exact: true });
    // A stored value the list lacks is kept as a choice.
    await expect(after.locator('option:checked')).toHaveText('1시간 15분');
    await expect(length.locator('option:checked')).toHaveText('15분');
    await after.selectOption({ label: '1시간 30분' });
    await expect(feedback(page)).toHaveText('연속 집중 한도를 저장했습니다.');
    await length.selectOption({ label: '10분' });
    await expect(feedback(page)).toHaveText('쉬는 시간을 저장했습니다.');
    await after.selectOption({ label: '제한 없음' });
    await expect(feedback(page)).toHaveText('연속 집중 한도를 저장했습니다.');
    await expect(length).toBeDisabled();
    await expect(length.locator('option:checked')).toHaveText('10분');
    expect((await plannerState(page)).availability).toEqual({
      ...seeded, version: 4, prefs: { ...seeded.prefs, break_after_min: 0, break_min: 10 },
    });
  });

  test('at a narrow width the exceptions and their editor stay inside the window', async ({ page }) => {
    await page.setViewportSize({ width: 560, height: 900 });
    await mockDesktop(page, { extensions: { planner: true } });
    await mockPlanner(page, { availability: plannerAvailability({ exceptions: [
      { date: '2026-12-24', kind: 'off', start_local: '09:00', end_local: '12:00' },
      { date: '2026-12-24', kind: 'extra', start_local: '13:30', end_local: '18:00' },
      { date: '2026-12-24', kind: 'extra', start_local: '19:30', end_local: '24:00' },
      { date: '2027-01-04', kind: 'off', start_local: null, end_local: null },
    ] }) });
    await page.goto('/');
    await openPlanner(page);
    await expect(day(page, '12월 24일 (목)')).toHaveCount(3);
    const overflow = () => page.evaluate(() => {
      const pane = document.querySelector('.settings-pane')!;
      return { page: document.documentElement.scrollWidth - document.documentElement.clientWidth, pane: pane.scrollWidth - pane.clientWidth };
    });
    expect(await overflow()).toEqual({ page: 0, pane: 0 });
    for (const chip of await day(page, '12월 24일 (목)').all()) {
      const box = (await chip.boundingBox())!;
      expect(box.x + box.width).toBeLessThanOrEqual(560);
    }
    const editor = await addException(page);
    await editor.getByRole('button', { name: '시간 추가', exact: true }).click();
    const box = (await editor.boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(560);
    await expect(editor.getByRole('button', { name: '저장', exact: true })).toBeInViewport();
  });
});

test.describe('with a Windows user agent', () => {
  test.use({ userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0' });

  test('the hours save and read back the same', async ({ page }) => {
    await mockDesktop(page, { windows: true, extensions: { planner: true } });
    await mockPlanner(page);
    await page.goto('/');
    await openPlanner(page);
    const editor = await addWindow(page, '토요일');
    await editor.getByRole('button', { name: '일요일', exact: true }).click();
    await editor.getByRole('button', { name: '저장', exact: true }).click();
    await expect(editor).toBeHidden();
    await navigate(page, '오늘');
    await openPlanner(page);
    for (const day of ['토요일', '일요일']) await expect(weekday(page, day)).toHaveText(['오전 9:00–오후 6:00', '+ 추가']);
    expect((await plannerState(page)).availability.rules.map((rule) => rule.weekday)).toEqual([6, 7]);
  });
});

import { expect, test } from '@playwright/test';
import type { Page } from '@playwright/test';
import { callCount, mockDesktop, navigate, openSettings, syncMode } from './fixture';
import { mockPlanner, plannerAvailability, plannerState } from './planner-fixture';
import { mockCybercampusServer } from './cybercampus-server-fixture';

function title(page: Page, name: string) {
  return page.getByRole('heading', { level: 1, name, exact: true });
}
const none = { sogang_notices: false, cybercampus: false, search: false, saved: false, recommendations: false, week: false, calendar: false, ai: false, proactive: false };
// With every extension on (the fixture default), each contributed step appears.
const allSteps = ['사용할 기능 고르기', '받아 볼 게시판', '사이버캠퍼스 연결', '관심사', '공지 분류', '백그라운드 실행', '알림', '준비가 끝났습니다'];
async function next(page: Page, name: string) {
  await page.getByRole('button', { name: '다음', exact: true }).click();
  await expect(title(page, name)).toBeFocused();
}

test('a fresh profile walks through setup, saving each choice without starting network work', async ({ page }) => {
  await mockDesktop(page, { onboardingNeeded: true, extensions: none });
  await page.goto('/');
  await expect(title(page, 'Rhythm에 오신 것을 환영합니다')).toBeFocused();
  await expect(page.getByRole('navigation', { name: '기본 탐색' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: '이전', exact: true })).toHaveCount(0);

  await page.getByRole('group', { name: '화면 테마' }).getByRole('button', { name: '다크' }).click();
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  const formats = page.getByRole('group', { name: '시간 표시' });
  await expect(formats.getByRole('button', { name: '12시간' })).toHaveAttribute('aria-pressed', 'true');
  await formats.getByRole('button', { name: '24시간' }).click();
  await expect(formats.getByRole('button', { name: '24시간' })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.settings-row', { has: formats })).toContainText('21:30');
  await expect(page.getByRole('group', { name: '전원 모드' })).toBeVisible();

  await next(page, '사용할 기능 고르기');
  const progress = page.getByRole('list', { name: '초기 설정 단계' }).getByRole('listitem');
  await expect(progress).toHaveText(['시작', '2기능', '3완료']);
  await expect(page.getByRole('switch', { checked: true })).toHaveCount(0);
  for (const name of ['서강대학교 공지', '나를 위한 소식', 'AI 분류', '알림·백그라운드']) await page.getByRole('switch', { name: `${name} 사용 설정` }).click();
  await expect(progress).toHaveText(['시작', '2기능', '3게시판', '4관심사', '5AI', '6백그라운드', '7알림', '8완료']);

  await next(page, '받아 볼 게시판');
  await page.getByRole('switch', { name: '소프트웨어융합대학 소식 구독' }).click();
  await expect(page.getByRole('switch', { name: '소프트웨어융합대학 소식 구독' })).toHaveAttribute('aria-checked', 'true');

  await next(page, '관심사');
  await expect(page.getByRole('textbox', { name: '관심 주제 추가' })).toBeVisible();
  await expect(page.getByRole('switch', { name: '관심사 학습' })).toHaveCount(0);

  await next(page, '공지 분류');
  await expect(page.getByRole('button', { name: 'Qwen3-Embedding 0.6B 다운로드 및 설치', exact: true })).toBeVisible();
  expect(await callCount(page, 'ai_install')).toBe(0);
  await page.getByRole('button', { name: 'Qwen3-Embedding 0.6B 다운로드 및 설치', exact: true }).click();
  await expect(page.getByRole('progressbar', { name: 'Qwen3-Embedding 0.6B 다운로드' })).toBeVisible();
  expect(await callCount(page, 'ai_install')).toBe(1);

  await next(page, '백그라운드 실행');
  await expect(page.getByRole('switch', { name: '자동 동기화', exact: true })).toBeVisible();
  await expect(page.getByRole('switch', { name: '자동 동기화 일시 중지' })).toHaveCount(0);

  await next(page, '알림');
  await expect(page.getByRole('switch', { name: '알림 활성화' })).toBeVisible();
  await expect(page.getByRole('heading', { name: '알림 기록' })).toHaveCount(0);
  await expect(page.getByRole('switch', { name: '블록 시작 전 알림' })).toHaveCount(0);
  expect(await callCount(page, 'proactive_history')).toBe(0);

  await next(page, '준비가 끝났습니다');
  const summary = page.getByRole('group', { name: '선택한 설정' });
  await expect(summary.locator('.settings-row').filter({ hasText: '구독한 게시판' }).first()).toContainText('1개');
  await expect(summary.locator('.settings-row').filter({ hasText: '공지 분류' })).toContainText('내려받는 중');
  await expect(summary.locator('.settings-row').filter({ hasText: '켠 기능' })).toContainText('4개');
  expect(await callCount(page, 'archive_start')).toBe(0);
  expect(await callCount(page, 'complete_onboarding')).toBe(0);

  await page.getByRole('button', { name: '시작하기', exact: true }).click();
  await expect(page.getByRole('navigation', { name: '기본 탐색' })).toBeVisible();
  await expect(page.getByRole('heading', { level: 1, name: '오늘' })).toBeVisible();
  await expect(page.getByRole('navigation', { name: '기본 탐색' }).getByRole('button', { name: '받은 소식', exact: true })).toBeVisible();
  await expect(page.getByRole('navigation', { name: '기본 탐색' }).getByRole('button', { name: '탐색', exact: true })).toHaveCount(0);
  expect(await callCount(page, 'complete_onboarding')).toBe(1);
  expect(await callCount(page, 'archive_start')).toBe(0);
});

test('choosing no extension finishes with only Today', async ({ page }) => {
  await mockDesktop(page, { onboardingNeeded: true, extensions: none });
  await page.goto('/');
  await next(page, '사용할 기능 고르기');
  await next(page, '준비가 끝났습니다');
  const summary = page.getByRole('group', { name: '선택한 설정' });
  await expect(summary.locator('.settings-row')).toHaveCount(1);
  await expect(summary).toContainText('오늘만 표시합니다');
  await expect(page.getByRole('button', { name: '가져오기', exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: '시작하기', exact: true }).click();
  await expect(page.getByRole('heading', { name: '오늘을 채울 확장 기능을 켜 보세요', exact: true })).toBeVisible();
  expect(await callCount(page, 'set_extension')).toBe(0);
});

test('the last step fetches Cybercampus only when asked, never the public boards', async ({ page }) => {
  await mockDesktop(page, { onboardingNeeded: true, sourceList: [
    { id: 'computing-updates', name: '소식', organization: '소프트웨어융합대학', supported: true, subscribed: true },
    { id: 'cybercampus', name: '강의 공지', organization: '서강대학교 · 사이버캠퍼스', supported: true, subscribed: true, family: 'cybercampus' },
  ] });
  await page.goto('/');
  for (const name of allSteps) await next(page, name);
  await expect(page.getByRole('group', { name: '선택한 설정' })).toContainText('사이버캠퍼스 가져오기');
  await page.getByRole('button', { name: '가져오기', exact: true }).click();
  await expect(page.getByText('공개 공지를 가져오는 중입니다.')).toBeVisible();
  const starts = await page.evaluate(() => (window as any).__fixture.calls.filter((call: any) => call.command === 'archive_start').map((call: any) => call.args));
  expect(starts).toEqual([{ sourceIds: ['cybercampus'], mode: 'refresh' }]);
  await expect(page.getByRole('button', { name: '가져오기', exact: true })).toBeDisabled();
  // The row follows the job it started (Z8: it kept its first line for the whole import): each step, then the result.
  const row = page.getByRole('group', { name: '선택한 설정' }).getByRole('status');
  await syncMode(page, 'refresh', 1, '자료구조실습 강좌를 확인하고 있습니다. (1/2)');
  await expect(row).toHaveText('자료구조실습 강좌를 확인하고 있습니다. (1/2)');
  await expect(page.getByRole('button', { name: '가져오기', exact: true })).toBeDisabled();
  await page.evaluate(() => (window as any).__fixture.completeSync());
  await expect(row).toHaveText('가져오기를 마쳤습니다.');
  await expect(page.getByRole('button', { name: '가져오기', exact: true })).toBeEnabled();
});

test('a device whose Rhythm 계정 keeps the eClass login on its server asks the server, never eClass (F2a)', async ({ page }) => {
  await mockDesktop(page, { onboardingNeeded: true, cybercampusId: null, sourceList: [
    { id: 'cybercampus', name: '강의 공지', organization: '서강대학교 · 사이버캠퍼스', supported: true, subscribed: true, family: 'cybercampus' },
  ] });
  await mockCybercampusServer(page, { onServer: true });
  await page.goto('/');
  for (const name of allSteps) await next(page, name);
  const summary = page.getByRole('group', { name: '선택한 설정' });
  await expect(summary).toContainText('사이버캠퍼스 가져오기');
  await page.getByRole('button', { name: '가져오기', exact: true }).click();
  await expect(summary.getByRole('status')).toHaveText('서버가 가져오기 시작했습니다. 끝나면 이 기기로 옵니다.');
  expect(await callCount(page, 'cybercampus_server_refresh')).toBe(1);
  expect(await callCount(page, 'archive_start')).toBe(0);
  await expect(page.getByRole('button', { name: '가져오기', exact: true })).toBeEnabled();
});

test('with only public boards the last step offers no fetch', async ({ page }) => {
  await mockDesktop(page, { onboardingNeeded: true, sourceList: [{ id: 'computing-updates', name: '소식', organization: '소프트웨어융합대학', supported: true, subscribed: true }] });
  await page.goto('/');
  for (const name of allSteps) await next(page, name);
  await expect(page.getByRole('group', { name: '선택한 설정' })).toContainText('구독한 게시판');
  await expect(page.getByRole('button', { name: '가져오기', exact: true })).toHaveCount(0);
});

test('skipping ends setup without changing settings', async ({ page }) => {
  await mockDesktop(page, { onboardingNeeded: true });
  await page.goto('/');
  await next(page, '사용할 기능 고르기');
  await page.getByRole('button', { name: '건너뛰기', exact: true }).click();
  await expect(page.getByRole('navigation', { name: '기본 탐색' })).toBeVisible();
  expect(await callCount(page, 'complete_onboarding')).toBe(1);
  expect(await callCount(page, 'save_settings')).toBe(0);
  expect(await callCount(page, 'set_extension')).toBe(0);
});

test('an installed classification model needs no action in setup and shows in the summary', async ({ page }) => {
  await mockDesktop(page, { onboardingNeeded: true, aiEmbeddingInstalled: true });
  await page.goto('/');
  for (const name of allSteps.slice(0, 5)) await next(page, name);
  const models = page.getByRole('list', { name: '분류 모델' });
  await expect(models).toContainText('설치됨');
  await expect(models.getByRole('button')).toHaveCount(0);
  for (const name of allSteps.slice(5)) await next(page, name);
  await expect(page.getByRole('group', { name: '선택한 설정' }).locator('.settings-row').filter({ hasText: '공지 분류' })).toContainText('설치함');
  expect(await callCount(page, 'ai_install')).toBe(0);
});
test('setup can be reopened from Settings and from the empty Today guide', async ({ page }) => {
  await mockDesktop(page, { count: 0 });
  await page.goto('/');
  await expect(page.getByRole('navigation', { name: '기본 탐색' })).toBeVisible();
  await page.getByRole('button', { name: '초기 설정 열기', exact: true }).click();
  await expect(title(page, 'Rhythm에 오신 것을 환영합니다')).toBeFocused();
  await expect(page.getByRole('group', { name: '화면 테마' }).getByRole('button', { name: '라이트' })).toHaveAttribute('aria-pressed', 'true');
  await page.getByRole('button', { name: '건너뛰기', exact: true }).click();

  await openSettings(page, '일반');
  await page.getByRole('button', { name: '다시 실행', exact: true }).click();
  await expect(title(page, 'Rhythm에 오신 것을 환영합니다')).toBeFocused();
  await page.getByRole('button', { name: '건너뛰기', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: '오늘' })).toBeVisible();
});

// A weekday's window chips and its add button (not the editors inside them).
const weekday = (page: Page, name: string) => page.getByRole('list', { name, exact: true }).locator(':scope > li > button');
function summaryRow(page: Page, name: string) {
  return page.getByRole('group', { name: '선택한 설정' }).locator('.settings-row').filter({ has: page.getByText(name, { exact: true }) });
}

test('turning the planner on adds the 계획 step, whose weekly hours the summary and Settings show', async ({ page }) => {
  await mockDesktop(page, { onboardingNeeded: true, extensions: none });
  await mockPlanner(page);
  await page.goto('/');
  await next(page, '사용할 기능 고르기');
  const progress = page.getByRole('list', { name: '초기 설정 단계' }).getByRole('listitem');
  await page.getByRole('switch', { name: '계획 사용 설정' }).click();
  await expect(progress).toHaveText(['시작', '2기능', '3계획', '4완료']);

  await next(page, '계획에 쓸 시간');
  await expect(page.getByText('아직 정한 시간이 없어 계획을 세울 수 없습니다.', { exact: false })).toBeVisible();
  // Only the weekly hours: the daily limit, estimate basis and zone rows stay in Settings.
  await expect(page.getByLabel('하루 집중 한도')).toHaveCount(0);
  await expect(page.getByRole('heading', { name: '날짜별 예외', exact: true })).toHaveCount(0);
  await expect(page.getByRole('group', { name: '추정 기준' })).toHaveCount(0);
  await page.getByRole('button', { name: '가용 시간 설명', exact: true }).click();
  await expect(page.getByText('Asia/Seoul 시간대의 시각으로 읽습니다', { exact: false })).toBeVisible();
  await page.keyboard.press('Escape');

  // One window on every weekday at once, with the editor's 9:00–18:00 start.
  await page.getByRole('button', { name: '월요일 시간 추가', exact: true }).click();
  const editor = page.getByRole('dialog', { name: '월요일 시간 추가', exact: true });
  for (const name of ['화요일', '수요일', '목요일', '금요일']) await editor.getByRole('button', { name, exact: true }).click();
  await editor.getByRole('button', { name: '저장', exact: true }).click();
  await expect(editor).toBeHidden();
  for (const day of ['월요일', '금요일']) await expect(weekday(page, day)).toHaveText(['오전 9:00–오후 6:00', '+ 추가']);
  await expect(weekday(page, '토요일')).toHaveText(['+ 추가']);
  expect((await plannerState(page)).availability.rules).toEqual([1, 2, 3, 4, 5].map((day) => ({ weekday: day, start_local: '09:00', end_local: '18:00', kind: 'work' })));

  await next(page, '준비가 끝났습니다');
  await expect(summaryRow(page, '가용 시간')).toContainText('주 5일 · 45시간');
  await expect(page.getByRole('group', { name: '선택한 설정' }).locator('.settings-row').filter({ hasText: '켠 기능' })).toContainText('계획');
  await page.getByRole('button', { name: '시작하기', exact: true }).click();
  await expect(page.getByRole('navigation', { name: '기본 탐색' }).getByRole('button', { name: '할 일', exact: true })).toBeVisible();
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '계획', exact: true }).click();
  await expect(weekday(page, '수요일')).toHaveText(['오전 9:00–오후 6:00', '+ 추가']);
  await expect(page.getByLabel('하루 집중 한도', { exact: true })).toBeVisible();
});

test('with the planner and notifications chosen, the 알림 step offers block reminders and the summary reports them', async ({ page }) => {
  await mockDesktop(page, { onboardingNeeded: true, extensions: { ...none, planner: true, proactive: true } });
  await mockPlanner(page, { availability: plannerAvailability({ rules: [{ weekday: 2, start_local: '09:00', end_local: '12:30', kind: 'work' }] }) });
  await page.goto('/');
  await next(page, '사용할 기능 고르기');
  await expect(page.getByRole('list', { name: '초기 설정 단계' }).getByRole('listitem')).toHaveText(['시작', '2기능', '3계획', '4백그라운드', '5알림', '6완료']);
  await next(page, '계획에 쓸 시간');
  await expect(weekday(page, '화요일')).toHaveText(['오전 9:00–오후 12:30', '+ 추가']);
  await next(page, '백그라운드 실행');
  await next(page, '알림');
  const blocks = page.getByRole('switch', { name: '블록 시작 전 알림' });
  await expect(blocks).toBeDisabled();
  await page.getByRole('switch', { name: '알림 활성화' }).click();
  await blocks.click();
  await expect(blocks).toHaveAttribute('aria-checked', 'true');

  await next(page, '준비가 끝났습니다');
  await expect(summaryRow(page, '가용 시간')).toContainText('주 1일 · 3시간 30분');
  await expect(summaryRow(page, '알림')).toContainText('켜짐');
  await expect(summaryRow(page, '블록 시작 전 알림')).toContainText('켜짐');
  expect(await callCount(page, 'notification_request_permission')).toBe(0);
});

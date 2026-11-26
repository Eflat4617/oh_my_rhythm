import { expect, test, type Page } from '@playwright/test';
import { dialogMessages, mockDesktop } from './fixture';
import { mockPlanner, plannerAvailability, plannerIntakeState, plannerPlanState } from './planner-fixture';
import { mockBackButton, pressBack } from './phone-fixture';
import { expectSheet, footBottom, shot } from './sheet-fixture';

// 계획 세우기 on the phone (PHASE6-PLAN §2.1): the dialog as a full-screen sheet, written by hand
// through 정보, 질문 and 단계 to 일정안, whose candidates show one at a time under segments with how
// the one shown differs from the others, then approved. Over mocked IPC (planner-fixture.ts); the
// real WebView is checked on the emulator (Z5). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const mornings = plannerAvailability({ rules: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, start_local: '09:00', end_local: '12:00', kind: 'work' as const })) });
const flow = (page: Page) => page.getByRole('dialog', { name: '계획 세우기', exact: true });
const tab = (page: Page, name: string) => page.getByRole('navigation', { name: '기본 탐색', exact: true }).getByRole('button', { name, exact: true });
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls
  .filter((call: any) => call.command === command).map((call: any) => call.args), command);

async function open(page: Page) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { availability: mornings });
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await tab(page, '할 일').click();
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  await expect(flow(page).getByRole('textbox', { name: '제목', exact: true })).toBeFocused();
}

test('계획 세우기 is a sheet from 정보 to 완료: written by hand, one 일정안 at a time, approved', async ({ page }) => {
  await open(page);
  const dialog = flow(page);
  const viewport = page.viewportSize()!;
  await expectSheet(page, dialog);
  await expect(dialog.locator('.sheet-head [aria-current="step"]')).toHaveText('1정보');
  await expect(dialog.getByRole('button', { name: '다음', exact: true })).toBeVisible();
  expect(await footBottom(dialog)).toBe(viewport.height);
  await shot(page, 'plan-info');

  await page.keyboard.insertText('기말 보고서');
  await dialog.getByLabel('마감 날짜 (선택)').fill('2026-12-01');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  await expectSheet(page, dialog);
  await expect(dialog.locator('.plan-prompt').first()).toHaveCSS('font-size', '15px');
  await shot(page, 'plan-questions');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await expectSheet(page, dialog);
  // A step's kind and minutes wrap under its name, each with its own label.
  const name = (await dialog.getByRole('textbox', { name: '2단계 이름' }).boundingBox())!;
  const usual = (await dialog.getByRole('spinbutton', { name: '2단계 보통 걸리는 시간 (분)' }).boundingBox())!;
  expect(usual.y).toBeGreaterThan(name.y + name.height);
  // A step's 자세히 and 빼기 are a thumb's size, the two-letter 빼기 too (Z6 found it 34 px wide on the emulator).
  const stepButtons = await dialog.locator('.plan-step-buttons button').evaluateAll((buttons) => buttons
    .map((button) => ({ name: button.getAttribute('aria-label'), box: button.getBoundingClientRect() }))
    .filter(({ box }) => box.width < 43.5 || box.height < 43.5).map(({ name, box }) => `${name}: ${Math.round(box.width)}×${Math.round(box.height)}`));
  expect(stepButtons).toEqual([]);
  await shot(page, 'plan-draft');
  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();

  // 일정안: segments pick the candidate shown, one card at a time.
  await expect(dialog.getByRole('heading', { name: '일정안을 골라 주세요' })).toBeFocused();
  await expectSheet(page, dialog);
  const options = dialog.getByRole('radiogroup', { name: '일정안' });
  await expect(options.getByRole('radio')).toHaveCount(2);
  const [first, second] = [options.getByRole('radio', { name: '일정안 1 앞당겨 끝내기' }), options.getByRole('radio', { name: '일정안 2 고르게 나누기' })];
  await expect(first).toBeChecked();
  await expect(dialog.locator('.plan-option')).toHaveCount(1);
  const card = dialog.getByRole('group', { name: '일정안 1', exact: true });
  await expect(card.locator('.plan-option-name')).toHaveText('앞당겨 끝내기');
  await expect(card.locator('.plan-figure')).toHaveText(['끝나는 날11월 25일 (수)', '마감까지 여유6일 13시간', '하루 최대1시간 50분', '할 일 전환2번', '나눈 날2일']);
  await expect(card.locator('.plan-option-risk')).toHaveText('넉넉하게 잡은 시간까지 모두 들어갑니다.');
  await expect(first).toHaveAccessibleDescription(/^앞당겨 끝내기 되도록 일찍 끝내/);
  const differences = dialog.getByRole('list', { name: '다른 일정안과 다른 점' });
  await expect(differences.locator('li')).toHaveText(['일정안 2보다 하루 최대 20분 많음']);
  await expect(dialog.locator('.plan-options-note')).toHaveText('같은 일정안이 나와 3개 가운데 2개만 보입니다.');
  await expect(dialog.getByRole('region', { name: '앞당겨 끝내기 · 블록 4개' }).getByRole('list', { name: '11월 24일 (화)' }).locator('li'))
    .toHaveText(['오전 10:00–11:00작업 환경과 자료 준비하기', '오전 11:10–오후 12:00기말 보고서']);
  expect(await footBottom(dialog)).toBe(viewport.height);
  await shot(page, 'plan-schedule');

  await second.check();
  await expect(second).toBeChecked();
  const other = dialog.getByRole('group', { name: '일정안 2', exact: true });
  await expect(other.locator('.plan-option-name')).toHaveText('고르게 나누기');
  await expect(other.locator('.plan-option-lead')).toHaveText('하루 부담이 가장 적음');
  await expect(differences.locator('li')).toHaveText(['일정안 1보다 하루 최대 20분 적음']);
  await expect(dialog.getByRole('region', { name: '고르게 나누기 · 블록 4개' }).getByRole('list', { name: '11월 24일 (화)' }).locator('li'))
    .toHaveText(['오전 10:00–11:00작업 환경과 자료 준비하기', '오전 11:10–11:40기말 보고서']);
  // Arrows move the choice as on the desktop.
  await page.keyboard.press('ArrowLeft');
  await expect(first).toBeChecked();
  await page.keyboard.press('ArrowRight');
  await expect(second).toBeChecked();

  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('heading', { name: '일정을 확정했습니다' })).toBeFocused();
  await expectSheet(page, dialog);
  const { plans: [plan] } = await plannerPlanState(page);
  const chosen = plan.candidates.find((candidate) => candidate.policy === 'balanced')!;
  expect(await calls(page, 'planner_approve_candidate')).toEqual([{ planId: plan.id, candidateId: chosen.id, availabilityVersion: 1 }]);
  await expect(dialog.locator('.sheet-foot:visible').getByRole('button')).toHaveText(['할 일에서 보기', '오늘에서 보기']);
  await shot(page, 'plan-done');
  await dialog.getByRole('button', { name: '오늘에서 보기' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(tab(page, '오늘')).toHaveAttribute('aria-current', 'page');
  expect(await dialogMessages(page)).toEqual([]);
});

test('the × and the back button close 계획 세우기 the way 닫기 does: asking only between 질문 and approval', async ({ page }) => {
  await open(page);
  const dialog = flow(page);
  const opener = page.getByRole('button', { name: '계획 세우기', exact: true });
  // 정보 stores nothing: the × closes without asking, focus back on the opener.
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(opener).toBeFocused();
  expect(await dialogMessages(page)).toEqual([]);

  await opener.click();
  await page.keyboard.insertText('발표 준비');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  // From 질문 the × asks first; no keeps the session.
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toMatch(/^계획 세우기를 그만둘까요\?/);
  await expect(dialog).toBeVisible();
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();
  await expect(dialog.getByRole('heading', { name: '일정안을 골라 주세요' })).toBeFocused();
  // From 일정안 the tasks stay, so back closes without asking.
  expect(await pressBack(page)).toBe('app');
  await expect(dialog).toHaveCount(0);
  expect(await dialogMessages(page)).toHaveLength(1);
  expect((await plannerIntakeState(page)).sessions.map((session) => session.state)).not.toContain('cancelled');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('할 일');
});

test('the sheet keeps its title and its actions clear of the system bars', async ({ page }) => {
  await open(page);
  await page.evaluate(() => {
    document.documentElement.style.setProperty('--safe-top', '40px');
    document.documentElement.style.setProperty('--safe-bottom', '48px');
  });
  const dialog = flow(page);
  const viewport = page.viewportSize()!;
  expect((await dialog.getByRole('heading', { name: '계획 세우기', exact: true }).boundingBox())!.y).toBeGreaterThanOrEqual(40);
  expect((await dialog.getByRole('button', { name: '닫기', exact: true }).boundingBox())!.y).toBeGreaterThanOrEqual(40);
  const next = (await dialog.getByRole('button', { name: '다음', exact: true }).boundingBox())!;
  expect(next.y + next.height).toBeLessThanOrEqual(viewport.height - 48);
  expect(await footBottom(dialog)).toBe(viewport.height);
});

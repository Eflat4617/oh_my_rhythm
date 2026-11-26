import { expect, test, type Page } from '@playwright/test';
import { mockDesktop } from './fixture';
import { mockPlanner, plannerAvailability, plannerBlock, plannerCommitment, plannerCommitments, plannerEstimate, plannerGoal, plannerIntakeState, plannerReplanProposal, plannerReplanState, plannerTask, plannerTaskDraft, plannerTemplateState, plannerTerm } from './planner-fixture';
import { assistantState, mockAssistant } from './assistant-fixture';
import { mockBackButton, pressBack } from './phone-fixture';
import { expectSheet, footBottom, shot } from './sheet-fixture';

// The dialogs as full-screen sheets on the phone (PHASE6-PLAN §2.1, DECISIONS D57, D58) over mocked
// IPC: each fills the screen, closes from the × in its title row (the footer's 닫기 or 취소 gives way
// to it), keeps its actions at the bottom, fits the width with 44 px controls, and closes with the
// back button the way Escape does. Android's real WebView is checked on the emulator (Z5). It is
// Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const tab = (page: Page, name: string) => tabs(page).getByRole('button', { name, exact: true });
const more = (page: Page) => page.getByRole('dialog', { name: '더 보기', exact: true });
const title = (page: Page) => page.getByRole('heading', { level: 1 });
const paneList = (page: Page) => page.getByRole('navigation', { name: '설정 항목', exact: true });

// Opens a settings pane on its page: 더 보기 › 설정 › the pane.
async function openPane(page: Page, name: string) {
  await tab(page, '더 보기').click();
  await more(page).getByRole('button', { name: '설정', exact: true }).click();
  await paneList(page).getByRole('button', { name, exact: true }).click();
  await expect(title(page)).toHaveText(name);
}

test('AI에 보내는 내용 is a sheet: × and back record nothing, its button records consent', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page);
  await mockAssistant(page, { model: 'deepseek-chat', keys: ['https://api.deepseek.com'] });
  await page.goto('/');
  await openPane(page, 'AI 도우미');
  const consent = page.getByRole('dialog', { name: 'AI에 보내는 내용', exact: true });
  const ask = page.getByRole('button', { name: '내용 보고 동의', exact: true });

  await ask.click();
  await expectSheet(page, consent);
  await expect(consent.getByRole('button', { name: '취소', exact: true })).toHaveCount(0);
  await expect(consent.locator('.consent-lede')).toHaveCSS('font-size', '14px');
  await shot(page, 'consent');
  await consent.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(consent).toHaveCount(0);
  await expect(ask).toBeFocused();

  await ask.click();
  await expect(consent).toBeVisible();
  expect(await pressBack(page)).toBe('app');
  await expect(consent).toHaveCount(0);
  await expect(ask).toBeFocused();
  await expect(title(page)).toHaveText('AI 도우미');
  expect((await assistantState(page)).consent).toBeNull();

  await ask.click();
  await consent.getByRole('button', { name: 'api.deepseek.com에 보내는 것에 동의', exact: true }).click();
  await expect(consent).toHaveCount(0);
  expect((await assistantState(page)).consent).toMatchObject({ granted: true, host: 'api.deepseek.com' });
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
// Seoul wall time as an instant.
const at = (time: string, date: string) => new Date(`${date}T${time}:00+09:00`).toISOString();
const weekdays = plannerAvailability({ rules: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, start_local: '09:00', end_local: '18:00', kind: 'work' as const })) });

test('약속 is a sheet: the × and back close it unwritten, 추가 at the bottom adds, and the saved view closes from the ×', async ({ page }) => {
  const report = plannerTask({ id: id(1), title: '보고서' });
  const PLAN = id(0xd1);
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, {
    tasks: [report],
    plans: [{ id: PLAN, scope: { task_ids: [report.id] }, status: 'active', current_version_id: id(0xd2), availability_version: 1,
      horizon: { start: at('09:00', '2026-11-24'), end: at('23:00', '2026-11-30') }, time_zone: 'Asia/Seoul', candidates: [], version: 2,
      created_at: '2026-11-23T01:00:00.000Z', updated_at: '2026-11-23T01:00:00.000Z' }],
    blocks: [{ ...plannerBlock({ id: id(0xb1), plan_version_id: id(0xd2), task_id: report.id, start_at: at('09:00', '2026-11-25'), end_at: at('10:00', '2026-11-25') }), plan_id: PLAN }],
  });
  await page.goto('/');
  await tab(page, '캘린더').click();
  await page.locator('[data-day="2026-11-25"]').click();
  const panel = page.getByRole('region', { name: /11월 25일/ });
  const opener = panel.getByRole('button', { name: '약속 추가' });
  const dialog = page.getByRole('dialog', { name: '약속 추가', exact: true });

  await opener.click();
  await expect(dialog.getByRole('textbox', { name: '제목' })).toBeFocused();
  await expectSheet(page, dialog);
  await expect(dialog.getByRole('button', { name: '취소', exact: true })).toHaveCount(0);
  expect(await footBottom(dialog)).toBe(page.viewportSize()!.height);
  // The weekdays of a weekly one are 44 px each.
  await dialog.getByRole('group', { name: '반복', exact: true }).getByRole('button', { name: '매주', exact: true }).click();
  for (const box of await dialog.getByRole('group', { name: '반복할 요일', exact: true }).getByRole('button').evaluateAll((buttons) => buttons.map((button) => button.getBoundingClientRect()))) {
    expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(44);
  }
  await expectSheet(page, dialog);
  await shot(page, 'commitment');
  expect(await pressBack(page)).toBe('app');
  await expect(dialog).toHaveCount(0);
  await expect(opener).toBeFocused();

  await opener.click();
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(await plannerCommitments(page)).toEqual([]);

  // Over the day's block the dialog stays to say so; its footer had only 닫기, so the × alone closes it.
  await opener.click();
  await dialog.getByRole('textbox', { name: '제목' }).fill('스터디');
  await dialog.getByRole('button', { name: '추가', exact: true }).click();
  await expect(dialog.locator('.commitment-saved')).toHaveText('약속을 추가했습니다.');
  await expectSheet(page, dialog);
  await expect(dialog.locator('.sheet-foot')).toBeHidden();
  await shot(page, 'commitment-saved');
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(await plannerCommitments(page)).toEqual([expect.objectContaining({ title: '스터디', start_at: at('09:00', '2026-11-25') })]);
});

test('시험 준비 is a sheet through its stages to 일정안, and back closes it without asking', async ({ page }) => {
  const term = plannerTerm();
  const exam = plannerCommitment({ id: id(0xd401), title: '자료구조', start_at: at('10:00', '2026-12-03'), end_at: at('12:00', '2026-12-03'), kind: 'exam', term_id: term.id, location: '정하상관 301호' });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { semester: true, terms: [term], commitments: [exam], availability: weekdays });
  await page.goto('/');
  await openPane(page, '학기');
  const opener = page.getByRole('button', { name: '시험 준비', exact: true });
  const dialog = page.getByRole('dialog', { name: '시험 준비', exact: true });
  const heading = (name: string) => dialog.getByRole('heading', { level: 3, name, exact: true });

  await opener.click();
  await expect(heading('준비할 시험을 골라 주세요')).toBeFocused();
  await expectSheet(page, dialog);
  // The one exam left is picked; its row is a thumb's height.
  const pick = dialog.locator('.exam-pick');
  await expect(dialog.getByRole('checkbox', { name: /^자료구조/ })).toBeChecked();
  expect((await pick.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(opener).toBeFocused();

  await opener.click();
  await dialog.getByRole('button', { name: '다음 · 시험 1개' }).click();
  await expect(heading('공부 시간을 정해 주세요')).toBeFocused();
  await expectSheet(page, dialog);
  const chips = dialog.getByRole('group', { name: '자료구조 공부 시간' }).getByRole('button');
  for (const box of await chips.evaluateAll((buttons) => buttons.map((button) => button.getBoundingClientRect()))) expect(box.height).toBeGreaterThanOrEqual(44);
  await chips.filter({ hasText: '3시간' }).click();
  // 이전 stays beside 다음; there is no 닫기 in the footer to hide.
  await expect(dialog.locator('.sheet-foot:visible').getByRole('button')).toHaveText(['이전', '다음']);
  await shot(page, 'exam-study');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(heading('언제부터 공부할까요?')).toBeFocused();
  await expectSheet(page, dialog);
  await dialog.getByRole('button', { name: '할 일 만들기', exact: true }).click();
  await expect(heading('일정안을 골라 주세요')).toBeFocused();
  await expectSheet(page, dialog);
  await expect(dialog.getByRole('radiogroup', { name: '일정안' }).getByRole('radio').first()).toHaveAccessibleName(/^일정안 1 /);
  await expect(dialog.locator('.plan-option')).toHaveCount(1);
  await shot(page, 'exam-schedule');
  // The tasks stay after 할 일 만들기: back closes as Escape does, asking nothing.
  expect(await pressBack(page)).toBe('app');
  await expect(dialog).toHaveCount(0);
  expect((await plannerIntakeState(page)).goals).toHaveLength(1);
});

// A goal on 할 일 with its three tasks, for 틀로 저장.
const report = [1, 2, 3].map((n) => plannerTask({ id: id(n), title: ['자료 조사', '초안 쓰기', '다듬고 검토'][n - 1], estimate: plannerEstimate({ p50: 30, p90: 60, method: 'template', confidence: 0.6 }) }));
const goal = plannerGoal({ id: id(0xc01), title: '기말 보고서', task_ids: report.map((task) => task.id) });

test('틀로 저장 is a sheet in place of the popover: the keyboard cannot close it, back and the × do', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { tasks: report, goals: [goal] });
  await page.goto('/');
  await tab(page, '할 일').click();
  const trigger = page.getByRole('button', { name: '기말 보고서 틀로 저장', exact: true });
  const dialog = page.getByRole('dialog', { name: '기말 보고서 틀로 저장', exact: true });
  const name = dialog.getByRole('textbox', { name: '틀 이름', exact: true });

  await trigger.click();
  await expectSheet(page, dialog);
  await expect(name).toBeFocused();
  await expect(name).toHaveValue('기말 보고서');
  await expect(dialog).toContainText('비슷한 제목으로 계획을 세우면 이 틀로 단계를 채울지 묻습니다.');
  await expect(dialog.getByRole('button', { name: '취소', exact: true })).toHaveCount(0);
  await shot(page, 'template-save');
  // The keyboard rising shrinks the window: the sheet stays (a popover closes on resize).
  await page.setViewportSize({ width: 412, height: 560 });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole('button', { name: '저장', exact: true })).toBeInViewport();
  await page.setViewportSize({ width: 412, height: 915 });

  expect(await pressBack(page)).toBe('app');
  await expect(dialog).toHaveCount(0);
  await expect(trigger).toBeFocused();
  await trigger.click();
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(trigger).toBeFocused();
  expect(await plannerTemplateState(page)).toEqual([]);

  await trigger.click();
  await name.fill('보고서 틀');
  await dialog.getByRole('button', { name: '저장', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.locator('.planner-tasks .archive-feedback')).toHaveText("'보고서 틀' 틀로 저장했습니다. 내 패턴에서 이름을 바꾸거나 지울 수 있습니다.");
  expect((await plannerTemplateState(page)).map((template) => template.name)).toEqual(['보고서 틀']);
});

test('내 패턴 is left by the back button as by 할 일 목록, and its text and controls are phone-sized', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { tasks: report, goals: [goal] });
  await page.goto('/');
  await tab(page, '할 일').click();
  const opener = page.getByRole('button', { name: '내 패턴', exact: true });
  await opener.click();
  const heading = page.getByRole('heading', { name: '내 패턴', exact: true });
  await expect(heading).toBeFocused();
  await expect(heading).toHaveCSS('font-size', '20px');
  await expect(page.locator('.patterns-lede')).toHaveCSS('font-size', '14px');
  expect((await page.getByRole('button', { name: '할 일 목록', exact: true }).boundingBox())!.height).toBeGreaterThanOrEqual(44);
  expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(0);
  await shot(page, 'patterns');

  expect(await pressBack(page)).toBe('app');
  await expect(heading).toHaveCount(0);
  await expect(opener).toBeFocused();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('할 일');
  // The next press leaves 할 일 for 오늘.
  expect(await pressBack(page)).toBe('app');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('오늘');
});

test('말로 적기 stays a card above the list with controls a thumb can hit, and back closes it', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { captures: [{ drafts: [
    plannerTaskDraft({ title: '보고서 초안', due_date: '2026-11-27', notes: ['date_assumed'] }),
    plannerTaskDraft({ title: '교수님께 메일', due_at: at('08:00', '2026-11-25'), notes: ['meridiem_assumed'] }),
  ] }] });
  await mockAssistant(page, { model: 'deepseek-chat', keys: ['https://api.deepseek.com'], consent: { granted: true, host: 'api.deepseek.com' } });
  await page.goto('/');
  await tab(page, '할 일').click();
  const toggle = page.getByRole('button', { name: '말로 적기', exact: true });
  const panel = page.getByRole('region', { name: '말로 적기', exact: true });
  await toggle.click();
  const note = panel.getByRole('textbox', { name: '할 일 메모', exact: true });
  await expect(note).toBeFocused();
  await expect(note).toHaveCSS('font-size', '15px');
  await page.keyboard.insertText('금요일까지 보고서 초안, 내일 8시까지 교수님께 메일');
  await panel.getByRole('button', { name: '읽기', exact: true }).click();
  await expect(panel.getByRole('heading', { name: '읽은 할 일', exact: true })).toBeFocused();
  await expect(panel.locator('.capture-draft-title')).toHaveText(['보고서 초안', '교수님께 메일']);
  await expect(panel.locator('.capture-draft-title').first()).toHaveCSS('font-size', '15px');
  const small = await panel.locator('button:not(.capture-switch), input:not([type=checkbox]), textarea').evaluateAll((elements) => elements
    .filter((element) => element.getClientRects().length)
    .map((element) => ({ name: element.getAttribute('aria-label') ?? element.textContent?.trim(), box: element.getBoundingClientRect() }))
    .filter(({ box }) => box.height < 44)
    .map(({ name, box }) => `${name}: ${Math.round(box.width)}×${Math.round(box.height)}`));
  expect(small).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(0);
  await shot(page, 'capture');

  expect(await pressBack(page)).toBe('app');
  await expect(panel).toHaveCount(0);
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('할 일');
});

test('다시 맞추기 is a sheet: × and back leave the proposal pending, 거절 asks in place, a request is approved at the bottom', async ({ page }) => {
  const research = plannerTask({ id: id(0x21), title: '자료 조사', due_at: at('18:00', '2026-11-26') });
  const PLAN = id(0xd1);
  const block = { ...plannerBlock({ id: id(0xb1), plan_version_id: id(0xd2), task_id: research.id, start_at: at('14:00', '2026-11-24'), end_at: at('15:30', '2026-11-24') }), plan_id: PLAN };
  const base = plannerReplanProposal();
  // A new appointment at 14:00 moves 자료 조사 to tomorrow at 11.
  const proposal = plannerReplanProposal({
    id: id(0xc1), plan_id: PLAN, base_plan_version_id: id(0xd2), base_plan_version: 4,
    trigger: { kind: 'commitment_conflict', reason: 'commitment_overlap', detected_at: at('09:30', '2026-11-24'), affected_task_ids: [research.id] },
    candidate: { ...base.candidate, blocks: [{ task_id: research.id, title: research.title, start_at: at('11:00', '2026-11-25'), end_at: at('12:30', '2026-11-25') }], changed_blocks: 1 },
    before: { captured_at: at('09:30', '2026-11-24'), blocks: [{ ...plannerBlock({ id: id(0xb1), plan_version_id: id(0xd2), task_id: research.id, start_at: block.start_at, end_at: block.end_at }), title: research.title }],
      metrics: { total_focus_min: 90, min_slack_min: 0, task_slack: [] } },
    created_at: at('09:30', '2026-11-24'), expires_at: at('09:30', '2026-11-25'),
  });
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, {
    tasks: [research], availability: weekdays, blocks: [block], replanProposals: [proposal],
    plans: [{ id: PLAN, scope: { task_ids: [research.id] }, status: 'active', current_version_id: id(0xd2), availability_version: 1,
      horizon: { start: at('09:00', '2026-11-24'), end: at('23:00', '2026-11-30') }, time_zone: 'Asia/Seoul', candidates: [], version: 4,
      created_at: '2026-11-23T01:00:00.000Z', updated_at: '2026-11-23T01:00:00.000Z' }],
  });
  await page.goto('/');
  const pane = page.getByRole('region', { name: '오늘의 블록', exact: true });
  const line = pane.getByRole('list', { name: '대기 중인 다시 맞추기 제안', exact: true }).getByRole('button');
  const dialog = page.getByRole('dialog', { name: '다시 맞추기 제안', exact: true });
  const states = async () => (await plannerReplanState(page)).proposals.map((item) => item.state);
  const sameRow = async (left: ReturnType<Page['getByRole']>, right: ReturnType<Page['getByRole']>) => {
    const [leftBox, rightBox] = [(await left.boundingBox())!, (await right.boundingBox())!];
    expect(leftBox.y).toBe(rightBox.y);
    expect(rightBox.x).toBeGreaterThan(leftBox.x);
  };

  await line.click();
  await expectSheet(page, dialog);
  await expect(dialog.getByRole('heading', { level: 3 })).toBeFocused();
  await expect(dialog.getByRole('button', { name: '닫기', exact: true })).toHaveClass(/sheet-close/);
  // Before and after, one above the other, each row a thumb's height.
  const [today, tomorrow] = [dialog.getByRole('region', { name: '오늘', exact: true }), dialog.getByRole('region', { name: '내일', exact: true })];
  await expect(today.getByRole('listitem')).toHaveText([/^빠짐 오후 2:00–3:30/]);
  await expect(tomorrow.getByRole('listitem')).toHaveText([/^생김 오전 11:00–오후 12:30/]);
  const [before, after] = [(await today.boundingBox())!, (await tomorrow.boundingBox())!];
  expect(after.y).toBeGreaterThanOrEqual(before.y + before.height);
  for (const box of await dialog.locator('.replan-day li').evaluateAll((rows) => rows.map((row) => row.getBoundingClientRect()))) expect(box.height).toBeGreaterThanOrEqual(44);
  await expect(dialog.locator('.replan-tag').first()).toHaveCSS('font-size', '14px');
  await expect(dialog.locator('.replan-summary')).toHaveCSS('font-size', '14px');
  // 거절 and 승인 share the bottom row, 승인 on the thumb's side.
  await sameRow(dialog.getByRole('button', { name: '거절', exact: true }), dialog.getByRole('button', { name: '승인', exact: true }));
  expect(await footBottom(dialog)).toBe(page.viewportSize()!.height);
  await shot(page, 'replan');

  // The × leaves the proposal pending and the focus on its line; so does the back button.
  await dialog.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(line).toBeFocused();
  await line.click();
  await expect(dialog).toBeVisible();
  expect(await pressBack(page)).toBe('app');
  await expect(dialog).toHaveCount(0);
  await expect(line).toBeFocused();
  expect(await states()).toEqual(['pending']);

  // 거절 asks in the same sheet; back closes it as Escape does, nothing rejected.
  await line.click();
  await dialog.getByRole('button', { name: '거절', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '이 제안을 거절할까요?', exact: true })).toBeFocused();
  await expectSheet(page, dialog);
  await expect(dialog.getByRole('textbox', { name: '거절 이유 (선택)', exact: true })).toHaveCSS('font-size', '16px');
  await sameRow(dialog.getByRole('button', { name: '돌아가기', exact: true }), dialog.getByRole('button', { name: '거절하기', exact: true }));
  await shot(page, 'replan-reject');
  expect(await pressBack(page)).toBe('app');
  await expect(dialog).toHaveCount(0);
  await expect(line).toBeFocused();
  expect(await states()).toEqual(['pending']);

  // A request opens with 제안 만들기 alone at the bottom; the proposal it makes is approved there.
  await pane.getByRole('button', { name: '다시 맞추기 요청', exact: true }).click();
  const ask = page.getByRole('dialog', { name: '다시 맞추기 요청', exact: true });
  await expectSheet(page, ask);
  await expect(ask.locator('.sheet-foot').getByRole('button')).toHaveText(['제안 만들기']);
  expect(await footBottom(ask)).toBe(page.viewportSize()!.height);
  await ask.getByRole('button', { name: '제안 만들기', exact: true }).click();
  await expect(dialog.getByRole('heading', { level: 3 })).toBeFocused();
  await expectSheet(page, dialog);
  await dialog.getByRole('button', { name: '승인', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect(pane.getByRole('status')).toHaveText(/다시 맞췄습니다\.$/);
});

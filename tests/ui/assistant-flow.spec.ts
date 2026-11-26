import { expect, test, type Page } from '@playwright/test';
import { dialogMessages, mockDesktop, navigate } from './fixture';
import { mockPlanner, plannerAvailability, plannerCaptureState, plannerIntakeState, plannerNote, plannerPlanState, plannerReplanState, plannerTaskDraft, plannerTemplateState } from './planner-fixture';
import { assistantState, mockAssistant } from './assistant-fixture';

// Phase 3 end to end over mocked IPC (PHASE3-PLAN Z2): the AI 도우미 set up
// from where 계획 세우기 says it is missing (model, key, consent), a plan
// whose AI draft is grounded on a note and says which part of it each
// evidence cites, its schedule on 오늘, a 다시 맞추기 request approved, the
// goal saved as a 틀 that 내 패턴 lists, and tasks read from a note by 말로
// 적기. The same flow over the real backend, with learning, detection and a
// restore, is src-tauri/src/planner/ai_flow_tests.rs; in the real window,
// scripts/real-app-check.mjs --scenario phase3 (--scenario ai with a real
// provider). Nothing reaches a provider. It is
// Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
const DEEPSEEK = 'https://api.deepseek.com';
const guide = plannerNote({ id: id(0xa001), title: '과제 안내문', llm_allowed: true, body_md: '개요는 마지막에.\n\n# 분량\nA4 5쪽 이내' });
const everyDay = plannerAvailability({ rules: [1, 2, 3, 4, 5, 6, 7].map((weekday) => ({ weekday, start_local: '09:00', end_local: '22:00', kind: 'work' as const })) });

const flow = (page: Page) => page.getByRole('dialog', { name: '계획 세우기', exact: true });
const pane = (page: Page) => page.getByRole('region', { name: '오늘의 블록', exact: true });
const rows = (page: Page) => pane(page).getByRole('list', { name: '오늘의 블록', exact: true }).locator(':scope > li > button');
const settings = (page: Page) => page.locator('#assistant-settings');
const capture = (page: Page) => page.getByRole('region', { name: '말로 적기', exact: true });

async function openTodos(page: Page) {
  await navigate(page, '할 일');
  await expect(page.getByRole('heading', { level: 1, name: '할 일', exact: true })).toBeVisible();
}

test('the AI 도우미 set up from 계획 세우기 drafts a grounded plan that 오늘, 다시 맞추기, 틀 and 말로 적기 carry on', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockAssistant(page);
  await mockPlanner(page, {
    notes: [guide],
    availability: everyDay,
    intakeAi: {
      evidence: [
        { kind: 'fact', statement: '분량은 A4 5쪽 이내', note_id: guide.id, section_hash: '0123456789abcdef', section_index: 1, section_heading: '분량', step_keys: ['s2'], note_updated_at: guide.updated_at },
      ],
    },
    captures: [{ drafts: [plannerTaskDraft({ title: '제출 전 인쇄', due_date: '2026-11-27' })], leftover: '' }],
  });
  await page.goto('/');

  // 계획 세우기 says what the AI 도우미 lacks and opens its settings.
  await openTodos(page);
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  await expect(flow(page)).toContainText('AI 없이 단계를 씁니다');
  await expect(flow(page)).toContainText('모델 이름을 저장해야 합니다.');
  await flow(page).getByRole('button', { name: '설정 › AI 도우미 열기' }).click();
  await expect(flow(page)).toHaveCount(0);
  await expect(page.getByRole('heading', { level: 3, name: '연결', exact: true })).toBeVisible();

  // The model, a key and consent: ready.
  await page.getByLabel('모델', { exact: true }).fill('deepseek-chat');
  await page.getByRole('button', { name: '저장', exact: true }).first().click();
  await expect(settings(page).locator('.archive-feedback')).toHaveText('주소와 모델, 단가를 저장했습니다.');
  const keyRow = page.getByRole('group', { name: 'API 키', exact: true });
  await keyRow.getByLabel('API 키', { exact: true }).fill('sk-test-synthetic-flow-key');
  await keyRow.getByRole('button', { name: '저장', exact: true }).click();
  await expect(settings(page).locator('.archive-feedback')).toHaveText('API 키를 운영체제 보안 저장소에 저장했습니다.');
  await page.getByRole('group', { name: '동의', exact: true }).getByRole('button', { name: '내용 보고 동의', exact: true }).click();
  await page.getByRole('dialog', { name: 'AI에 보내는 내용', exact: true }).getByRole('button', { name: 'api.deepseek.com에 보내는 것에 동의', exact: true }).click();
  await expect(page.getByRole('group', { name: 'AI 도우미 상태', exact: true })).toContainText('켜짐');
  expect(await assistantState(page)).toMatchObject({ model: 'deepseek-chat', keys: [DEEPSEEK], consent: { granted: true, host: 'api.deepseek.com' } });
  expect(await page.content()).not.toContain('sk-test-synthetic-flow-key');

  // 계획 세우기 with the AI: the note linked in the questions grounds the draft.
  await openTodos(page);
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  const dialog = flow(page);
  await expect(dialog.getByRole('region', { name: 'AI 도우미가 단계 초안을 만듭니다' })).toBeVisible();
  await expect(dialog.getByRole('textbox', { name: '제목', exact: true })).toBeFocused();
  await page.keyboard.insertText('기말 보고서');
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  const ground = dialog.getByRole('region', { name: '참고할 노트' });
  await ground.getByRole('button', { name: '노트 붙이기' }).click();
  await ground.getByRole('list', { name: '찾은 노트' }).getByRole('button', { name: '‘과제 안내문’ 붙이기' }).click();
  await expect(ground.getByRole('list', { name: '붙인 노트' }).locator('li')).toHaveText([/과제 안내문\s*AI에 보냄/]);
  await dialog.getByRole('button', { name: '다음', exact: true }).click();
  await expect(dialog.getByRole('heading', { name: '단계를 확인해 주세요' })).toBeFocused();
  await expect(dialog.locator('.plan-origin .plan-tag')).toHaveText('AI 초안');
  const cited = dialog.getByRole('region', { name: '노트 근거' }).getByRole('listitem');
  await expect(cited).toHaveCount(1);
  await expect(cited).toContainText('‘과제 안내문’ 노트 · ‘분량’ 부분, 2번째 문단');
  await expect(cited).toContainText('관련 단계: 2단계 · 초안 쓰기');
  expect((await plannerIntakeState(page)).sessions[0]).toMatchObject({ manual: false, error: null });

  // Approved and scheduled: 오늘 holds its blocks.
  await dialog.getByRole('button', { name: '승인하고 할 일 만들기' }).click();
  await expect(dialog.getByRole('heading', { name: '일정안을 골라 주세요' })).toBeFocused();
  await dialog.getByRole('button', { name: '이 일정으로 확정' }).click();
  await expect(dialog.getByRole('heading', { name: '일정을 확정했습니다' })).toBeFocused();
  await dialog.getByRole('button', { name: '오늘에서 보기' }).click();
  await expect(dialog).toHaveCount(0);
  const { plans: [plan] } = await plannerPlanState(page);
  expect(plan.status).toBe('active');
  await expect(rows(page).first()).toBeVisible();

  // 다시 맞추기 요청 on 오늘: the proposal reviewed and approved.
  await pane(page).getByRole('button', { name: '다시 맞추기 요청', exact: true }).click();
  const ask = page.getByRole('dialog', { name: '다시 맞추기 요청', exact: true });
  await ask.getByRole('button', { name: '제안 만들기', exact: true }).click();
  const review = page.getByRole('dialog', { name: '다시 맞추기 제안', exact: true });
  await expect(review).toContainText('직접 요청');
  await review.getByRole('button', { name: '승인', exact: true }).click();
  await expect(review).toHaveCount(0);
  const { proposals } = await plannerReplanState(page);
  expect(proposals.map((proposal) => [proposal.plan_id, proposal.state, proposal.trigger.reason])).toEqual([[plan.id, 'approved', 'user_request']]);

  // The goal saved as a 틀, which 내 패턴 lists.
  await openTodos(page);
  await page.getByRole('button', { name: '기말 보고서 틀로 저장', exact: true }).click();
  const save = page.getByRole('dialog', { name: '기말 보고서 틀로 저장', exact: true });
  await save.getByRole('button', { name: '저장', exact: true }).click();
  await expect(save).toBeHidden();
  expect((await plannerTemplateState(page)).map((template) => template.name)).toEqual(['기말 보고서']);
  await page.getByRole('button', { name: '내 패턴', exact: true }).click();
  await expect(page.getByRole('list', { name: '저장한 틀', exact: true })).toContainText('기말 보고서');

  // 말로 적기: a note read into a task, added as read.
  await page.getByRole('button', { name: '할 일 목록', exact: true }).click();
  await page.getByRole('button', { name: '말로 적기', exact: true }).click();
  await expect(capture(page)).toBeVisible();
  await page.keyboard.insertText('금요일까지 제출 전 인쇄');
  await capture(page).getByRole('button', { name: '읽기', exact: true }).click();
  await expect(capture(page).locator('.capture-draft-title')).toHaveText(['제출 전 인쇄']);
  await capture(page).getByRole('button', { name: '할 일 1개 추가' }).click();
  await expect(capture(page).locator('.capture-draft')).toContainText('추가함');
  expect((await plannerCaptureState(page)).map((read) => read.outcome)).toEqual(['answered']);
  expect(await dialogMessages(page)).toEqual([]);
});

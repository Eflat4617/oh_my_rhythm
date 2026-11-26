import { expect, test, type Page } from '@playwright/test';
import { mockDesktop } from './fixture';
import { mockBackButton, settled } from './phone-fixture';
import { mockPlanner, plannerEstimate, plannerGoal, plannerNote, plannerProject, plannerTask } from './planner-fixture';

// The three controls Z5 measured under a thumb's size in Android's real WebView (Z5),
// raised by phone rules alone (task C29): 오늘's 초기 설정 열기 on the Rhythm 시작하기
// card, 틀로 저장 in a goal's head on 할 일, and the notes' search field, whose box was 44 px while
// the field in it was 24 px, so a tap on the box's edge left the focus elsewhere.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const id = (n: number) => `01937000-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });

async function thumb(page: Page, name: string) {
  const control = page.getByRole('button', { name, exact: true });
  await expect(control).toBeVisible();
  await settled(control);
  const box = (await control.boundingBox())!;
  expect(Math.min(box.width, box.height), name).toBeGreaterThanOrEqual(44);
  return control;
}

test('오늘\'s Rhythm 시작하기 card opens 초기 설정 from a thumb-sized button', async ({ page }) => {
  await mockDesktop(page, { count: 0 });
  await mockBackButton(page);
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Rhythm 시작하기' })).toBeVisible();
  await (await thumb(page, '초기 설정 열기')).click();
  await expect(page.getByRole('list', { name: '초기 설정 단계', exact: true })).toBeVisible();
});

test('틀로 저장 in a goal\'s head is a thumb\'s size', async ({ page }) => {
  const tasks = [1, 2].map((n) => plannerTask({ id: id(n), title: ['자료 조사', '초안 쓰기'][n - 1], estimate: plannerEstimate({ p50: 30, p90: 60, method: 'template', confidence: 0.6 }) }));
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { tasks, goals: [plannerGoal({ id: id(0xc01), title: '기말 보고서', task_ids: tasks.map((task) => task.id) })] });
  await page.goto('/');
  await tabs(page).getByRole('button', { name: '할 일', exact: true }).click();
  await (await thumb(page, '기말 보고서 틀로 저장')).click();
  await expect(page.getByRole('dialog', { name: '기말 보고서 틀로 저장', exact: true })).toBeVisible();
});

test('a tap anywhere in the notes\' search box puts the focus in its field', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockBackButton(page);
  await mockPlanner(page, { projects: [plannerProject()], notes: [plannerNote({ id: id(0xa001), title: '논문 읽기 메모', body_md: '핵심 주장' })] });
  await page.goto('/');
  await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '노트', exact: true }).click();
  const field = page.getByRole('searchbox', { name: '노트 검색', exact: true });
  const form = page.getByRole('search').filter({ has: field });
  const [fieldBox, formBox] = [(await field.boundingBox())!, (await form.boundingBox())!];
  // The field is the whole box but its border.
  expect(fieldBox.height).toBeGreaterThanOrEqual(42);
  expect(fieldBox.width).toBeGreaterThanOrEqual(formBox.width - 2);
  for (const x of [formBox.x + 6, formBox.x + 18, formBox.x + formBox.width - 6]) {
    for (const y of [formBox.y + 4, formBox.y + formBox.height - 4]) {
      await page.locator('body').evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
      await page.touchscreen.tap(x, y);
      await expect(field, `${Math.round(x - formBox.x)}, ${Math.round(y - formBox.y)}`).toBeFocused();
    }
  }
  await field.fill('논문');
  await expect(page.locator('.note-item')).toHaveCount(1);
});

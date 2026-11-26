import { expect, test, type Page } from '@playwright/test';
import { mockDesktop, navigate } from './fixture';
import { mockPlanner, plannerAvailability, plannerSession, plannerTask } from './planner-fixture';

// The desktop baseline (PHASE6-PLAN §2.9-3, DECISIONS D64): the shell with 오늘, 할 일, 캘린더 and
// 설정 at 1180 and 640 px, as the accessibility tree reads them, recorded before the phone work
// began. Phone changes live under :root[data-form=phone] and {#if phone}, so these trees stay as
// they are; a deliberate desktop change rewrites them with --update-snapshots and says why. Phone
// behaviour is tested in *.phone.spec.ts, which the desktop projects never run.
// It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });

const board = { id: 'computing-updates', name: '소식', organization: '소프트웨어융합대학', supported: true, subscribed: true };
const weekdays = plannerAvailability({ rules: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, start_local: '09:00', end_local: '18:00', kind: 'work' as const })) });
const allDay = (date: string) => ({ due_at: `${date}T15:00:00.000Z`, due_all_day: true, due_date: date });
const report = plannerTask({ title: '자료구조 과제 제출', ...allDay('2026-11-24') });
const slides = plannerTask({ id: '01937000-0000-7000-8000-0000000000a2', title: '발표 자료 만들기', ...allDay('2026-11-27') });
const paused = plannerSession({ task_id: slides.id, task_title: slides.title, state: 'paused', focused_sec: 1500, started_at: '2026-11-24T00:10:00.000Z' });

async function open(page: Page, width: number) {
  await page.setViewportSize({ width, height: 800 });
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
  await mockDesktop(page, { count: 3, sourceList: [board], extensions: { planner: true, calendar: true } });
  await mockPlanner(page, { availability: weekdays, tasks: [report, slides], sessions: [paused] });
  await page.goto('/');
  await expect(page.locator('.sidebar .focus-row')).toBeVisible();
}

// The phone shell follows the platform (Android's user agent), never the width.
test('a desktop window never takes the phone form, however narrow', async ({ page }) => {
  await open(page, 360);
  await expect(page.locator('html')).not.toHaveAttribute('data-form');
  await expect(page.getByRole('complementary', { name: '주 메뉴' })).toBeVisible();
  await expect(page.locator('.phone-dock')).toHaveCount(0);
});

for (const width of [1180, 640]) {
  test.describe(`${width} px`, () => {
    test('오늘', async ({ page }) => {
      await open(page, width);
      await expect(page.getByRole('region', { name: '오늘의 블록', exact: true })).toBeVisible();
      await expect(page.locator('body')).toMatchAriaSnapshot({ name: `today-${width}.aria.yml` });
    });

    test('할 일', async ({ page }) => {
      await open(page, width);
      await navigate(page, '할 일');
      await expect(page.getByRole('list', { name: '오늘', exact: true })).toBeVisible();
      await expect(page.locator('body')).toMatchAriaSnapshot({ name: `todos-${width}.aria.yml` });
    });

    test('캘린더', async ({ page }) => {
      await open(page, width);
      await navigate(page, '캘린더');
      await expect(page.getByRole('heading', { level: 1, name: '캘린더', exact: true })).toBeVisible();
      await expect(page.locator('body')).toMatchAriaSnapshot({ name: `calendar-${width}.aria.yml` });
    });

    test('설정', async ({ page }) => {
      await open(page, width);
      await navigate(page, '설정');
      await expect(page.getByRole('heading', { level: 2, name: '확장 기능', exact: true })).toBeVisible();
      await expect(page.locator('body')).toMatchAriaSnapshot({ name: `settings-${width}.aria.yml` });
    });
  });
}

import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, dialogMessages, mockDesktop } from './fixture';
import { mockDeviceSync } from './device-sync-fixture';
import { mockPlanner, plannerAvailability, plannerSession, plannerTask } from './planner-fixture';
import { backListening, mockBackButton, pressBack, settled } from './phone-fixture';

// The phone shell (PHASE6-PLAN §2.1–2.2, DECISIONS D57, D58) in Android's WebView, over mocked IPC:
// four tabs and 더 보기 in place of the sidebar, the focus bar on the tabs, Settings as a list of
// pages, the back button through lib/back.ts, the system bars' insets, every screen within the
// phone's width and the shell's controls at 44 px or more. The real WebView is checked on the
// emulator (Z5). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const board = { id: 'computing-updates', name: '소식', organization: '소프트웨어융합대학', supported: true, subscribed: true };
const weekdays = plannerAvailability({ rules: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, start_local: '09:00', end_local: '18:00', kind: 'work' as const })) });
const allDay = (date: string) => ({ due_at: `${date}T15:00:00.000Z`, due_all_day: true, due_date: date });
const report = plannerTask({ title: '자료구조 과제 제출', ...allDay('2026-11-24') });
const slides = plannerTask({ id: '01937000-0000-7000-8000-0000000000a2', title: '발표 자료 만들기', ...allDay('2026-11-27') });
const paused = plannerSession({ task_id: slides.id, task_title: slides.title, state: 'paused', focused_sec: 1500, started_at: '2026-11-24T00:10:00.000Z' });
const everythingOff = { sogang_notices: false, cybercampus: false, search: false, saved: false, recommendations: false, week: false, calendar: false, planner: false, ai: false, proactive: false, studium: false };

const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const tab = (page: Page, name: string) => tabs(page).getByRole('button', { name, exact: true });
const tabNames = (page: Page) => tabs(page).getByRole('button').evaluateAll((buttons) => buttons.map((button) => button.getAttribute('aria-label')));
const sheet = (page: Page) => page.getByRole('dialog', { name: '더 보기', exact: true });
const sheetRow = (page: Page, name: string) => sheet(page).getByRole('button', { name, exact: true });
const title = (page: Page) => page.getByRole('heading', { level: 1 });
const paneList = (page: Page) => page.getByRole('navigation', { name: '설정 항목', exact: true });
const focusBar = (page: Page) => page.locator('.phone-focus');

async function open(page: Page, options: { extensions?: Record<string, boolean>; sessions?: typeof paused[]; sync?: Parameters<typeof mockDeviceSync>[1] } = {}) {
  await mockDesktop(page, { count: 3, sourceList: [board], extensions: options.extensions ?? { planner: true } });
  await mockBackButton(page);
  if (options.sync) await mockDeviceSync(page, options.sync);
  await mockPlanner(page, { availability: weekdays, tasks: [report, slides], sessions: options.sessions ?? [] });
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
}

// Opens a view from its tab, or else from 더 보기.
async function show(page: Page, name: string) {
  if (await tab(page, name).count()) await tab(page, name).click();
  else {
    await tab(page, '더 보기').click();
    await sheetRow(page, name).click();
  }
}

test('the phone shell takes the sidebar\'s place', async ({ page }) => {
  await open(page);
  await expect(page.getByRole('complementary', { name: '주 메뉴' })).toHaveCount(0);
  await expect(tabs(page)).toBeVisible();
  await expect(title(page)).toHaveText('오늘');
  await expect(tab(page, '오늘')).toHaveAttribute('aria-current', 'page');
  // The title bar is the page title at 22 px; text is 15 px.
  await expect(title(page)).toHaveCSS('font-size', '22px');
  await expect(page.locator('html')).toHaveCSS('font-size', '15px');
});

for (const [label, extensions, names] of [
  ['all four', { planner: true }, ['오늘', '할 일', '캘린더', '받은 소식']],
  ['the next views fill in for 할 일 and 캘린더', { planner: false, calendar: false }, ['오늘', '받은 소식', '탐색', '보관함']],
  ['the planner without notices', { ...everythingOff, planner: true }, ['오늘', '할 일', '노트']],
  ['오늘 alone', everythingOff, ['오늘']],
] as const) {
  test(`the tabs: ${label}`, async ({ page }) => {
    await open(page, { extensions });
    await expect.poll(() => tabNames(page)).toEqual([...names, '더 보기']);
  });
}

test('a tab counts what the sidebar counts', async ({ page }) => {
  await open(page);
  await expect(tab(page, '할 일')).toHaveAccessibleDescription('오늘까지 할 일 1개');
  await expect(tab(page, '받은 소식')).toHaveAccessibleDescription('읽지 않은 공지 3개');
  await expect(tab(page, '캘린더')).not.toHaveAttribute('aria-describedby');
  await expect(tab(page, '받은 소식').locator('.phone-tab-count')).toHaveText('3');
});

test('더 보기 holds the other views, the boards, the last check and 설정', async ({ page }) => {
  await open(page);
  await tab(page, '더 보기').click();
  await expect(sheet(page)).toBeVisible();
  await expect(tab(page, '더 보기')).toHaveAttribute('aria-expanded', 'true');
  const menu = sheet(page).getByRole('navigation', { name: '더 보기 메뉴', exact: true });
  await expect(menu.getByRole('list').first().getByRole('button')).toHaveText(['노트', /^탐색/, '보관함', '기회', '과제·마감', '휴지통']);
  await expect(sheetRow(page, '탐색')).toHaveAccessibleDescription('보관된 공지 3개');
  await expect(sheet(page).getByRole('list', { name: '서강대학교 공지' }).getByRole('button')).toHaveAccessibleName('소프트웨어융합대학 소식');
  await expect(sheetRow(page, '소프트웨어융합대학 소식')).toHaveAccessibleDescription('읽지 않은 공지 3개');
  await expect(sheet(page).getByRole('list', { name: '사이버캠퍼스' }).getByRole('button')).toHaveText('구독한 게시판 없음 · 설정');
  await expect(sheet(page).getByRole('status')).toHaveText(/^마지막 확인 /);
  await expect(sheetRow(page, '설정')).toBeVisible();

  // A view chosen there closes the sheet; 더 보기 stays the current tab.
  await sheetRow(page, '탐색').click();
  await expect(sheet(page)).toHaveCount(0);
  await expect(title(page)).toHaveText('탐색');
  await expect(tab(page, '더 보기')).toHaveAttribute('aria-current', 'true');
  await expect(tabs(page).locator('[aria-current=page]')).toHaveCount(0);

  // A board opens 받은 소식 scoped to it, as from the sidebar.
  await tab(page, '더 보기').click();
  await sheetRow(page, '소프트웨어융합대학 소식').click();
  await expect(title(page)).toHaveText('소식');
  await expect(page.locator('.page-header p')).toHaveText('소프트웨어융합대학 · 받은 소식');
  await expect(tab(page, '받은 소식')).not.toHaveAttribute('aria-current');

  // Escape and a tap on the dimmed page close it, focus back on its tab.
  await tab(page, '더 보기').click();
  await page.keyboard.press('Escape');
  await expect(sheet(page)).toHaveCount(0);
  await expect(tab(page, '더 보기')).toBeFocused();
  await tab(page, '더 보기').click();
  await page.mouse.click(200, 40);
  await expect(sheet(page)).toHaveCount(0);
  await tab(page, '더 보기').click();
  await sheet(page).getByRole('button', { name: '닫기', exact: true }).click();
  await expect(sheet(page)).toHaveCount(0);
  await expect(tab(page, '더 보기')).toBeFocused();

  // A row that leads to a settings pane opens that pane's page.
  await tab(page, '더 보기').click();
  await sheetRow(page, '구독한 게시판 없음 · 설정').click();
  await expect(title(page)).toHaveText('사이버캠퍼스');
  await expect(page.getByRole('button', { name: '설정 목록', exact: true })).toBeVisible();
});

test('기기 동기화 that needs the person marks 더 보기 and has its line there', async ({ page }) => {
  await open(page, { sync: { state: 'upgrade' } });
  await expect(tab(page, '더 보기')).toHaveAccessibleDescription('기기 동기화 업데이트 필요');
  await expect(tab(page, '더 보기').locator('.phone-tab-alert')).toBeVisible();
  await tab(page, '더 보기').click();
  await sheetRow(page, '기기 동기화 · 업데이트 필요').click();
  await expect(title(page)).toHaveText('기기 동기화');
  await expect(page.locator('#device-sync-state')).toHaveText('업데이트 필요');
});

test('the focus bar sits on the tabs and opens 집중', async ({ page }) => {
  await open(page, { sessions: [paused] });
  await expect(focusBar(page)).toHaveAccessibleName('일시정지 · 발표 자료 만들기');
  await expect(focusBar(page)).toContainText('25:00');
  const bar = await focusBar(page).boundingBox();
  const tabBar = await tabs(page).boundingBox();
  expect(bar!.y + bar!.height).toBeLessThanOrEqual(tabBar!.y + 1);
  await focusBar(page).click();
  await expect(title(page)).toHaveText('집중');
  await expect(focusBar(page)).toHaveCount(0);
  await tab(page, '할 일').click();
  await expect(focusBar(page)).toBeVisible();
});

test('설정 is a list of panes, each opening as its own page', async ({ page }) => {
  await open(page);
  await tab(page, '더 보기').click();
  await sheetRow(page, '설정').click();
  await expect(title(page)).toHaveText('설정');
  await expect(paneList(page).getByRole('button')).toHaveText(['확장 기능', '일반', '계획', '게시판', '사이버캠퍼스', '개인화', 'AI', '알림·백그라운드', '기기 동기화', '데이터 및 정보']);
  await expect(paneList(page).locator('[aria-current]')).toHaveCount(0);
  await expect(page.locator('.settings-pane')).toHaveCount(0);

  await paneList(page).getByRole('button', { name: '일반', exact: true }).click();
  await expect(title(page)).toHaveText('일반');
  await expect(paneList(page)).toHaveCount(0);
  await expect(page.getByRole('heading', { level: 2, name: '일반', exact: true })).toBeFocused();
  await expect(page.getByRole('group', { name: '화면 테마' })).toBeVisible();

  await page.getByRole('button', { name: '설정 목록', exact: true }).click();
  await expect(title(page)).toHaveText('설정');
  await expect(paneList(page).getByRole('button', { name: '일반', exact: true })).toBeFocused();
  await expect(page.getByRole('button', { name: '설정 목록', exact: true })).toHaveCount(0);
});

test('back closes the topmost layer, then goes to 오늘, then is Android\'s', async ({ page }) => {
  await open(page);
  // Nothing to close on 오늘: the page does not listen, so Android sends the app to the background.
  await expect(tab(page, '할 일')).toBeVisible();
  await expect.poll(() => backListening(page)).toBe(false);
  expect(await pressBack(page)).toBe('android');

  // Another page goes back to 오늘.
  await tab(page, '할 일').click();
  await expect(title(page)).toHaveText('할 일');
  await expect.poll(() => backListening(page)).toBe(true);
  expect(await pressBack(page)).toBe('app');
  await expect(title(page)).toHaveText('오늘');
  await expect.poll(() => backListening(page)).toBe(false);

  // 더 보기 closes, its tab keeping the focus.
  await tab(page, '더 보기').click();
  await expect(sheet(page)).toBeVisible();
  await expect.poll(() => backListening(page)).toBe(true);
  expect(await pressBack(page)).toBe('app');
  await expect(sheet(page)).toHaveCount(0);
  await expect(tab(page, '더 보기')).toBeFocused();
  await expect(title(page)).toHaveText('오늘');

  // 설정 › 일반 with an ⓘ open: the popover, then the pane, then 오늘.
  await tab(page, '더 보기').click();
  await sheetRow(page, '설정').click();
  await paneList(page).getByRole('button', { name: '일반', exact: true }).click();
  const hint = page.getByRole('button', { name: '초기 설정 설명', exact: true });
  await hint.click();
  const popover = page.getByRole('dialog', { name: '초기 설정 설명', exact: true });
  await expect(popover).toBeVisible();
  expect(await pressBack(page)).toBe('app');
  await expect(popover).toBeHidden();
  await expect(hint).toBeFocused();
  await expect(title(page)).toHaveText('일반');
  expect(await pressBack(page)).toBe('app');
  await expect(title(page)).toHaveText('설정');
  await expect(paneList(page).getByRole('button', { name: '일반', exact: true })).toBeFocused();
  expect(await pressBack(page)).toBe('app');
  await expect(title(page)).toHaveText('오늘');
  await expect.poll(() => backListening(page)).toBe(false);
  expect(await pressBack(page)).toBe('android');
});

test('back closes a dialog the way Escape does, its confirmation included', async ({ page }) => {
  await open(page);
  await tab(page, '할 일').click();
  await page.getByRole('button', { name: '계획 세우기', exact: true }).click();
  const flow = page.getByRole('dialog', { name: '계획 세우기', exact: true });
  await flow.getByRole('textbox', { name: '제목', exact: true }).fill('발표 준비');
  await flow.getByRole('button', { name: '다음', exact: true }).click();
  await expect(flow.getByRole('heading', { name: '몇 가지를 알려 주세요' })).toBeFocused();
  // 계획 세우기 asks before it drops the answers: no keeps it open …
  expect(await pressBack(page)).toBe('app');
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toMatch(/^계획 세우기를 그만둘까요\?/);
  await expect(flow).toBeVisible();
  // … yes closes it, and the next press goes back to 오늘.
  await answerDialogs(page, 'ok');
  expect(await pressBack(page)).toBe('app');
  await expect(flow).toHaveCount(0);
  await expect(title(page)).toHaveText('할 일');
  expect(await pressBack(page)).toBe('app');
  await expect(title(page)).toHaveText('오늘');
});

test('the title bar and the tabs keep clear of the system bars', async ({ page }) => {
  await open(page, { sessions: [paused] });
  // The insets env() gives, or the Android side sets where the WebView reports none.
  await page.evaluate(() => {
    document.documentElement.style.setProperty('--safe-top', '40px');
    document.documentElement.style.setProperty('--safe-bottom', '48px');
  });
  const viewport = page.viewportSize()!;
  const tabBar = (await tabs(page).boundingBox())!;
  expect(tabBar.y + tabBar.height).toBeCloseTo(viewport.height - 48, 0);
  expect((await title(page).boundingBox())!.y).toBeGreaterThanOrEqual(40);
  // The end of the page scrolls clear of the focus bar and the tabs.
  const dock = (await page.locator('.phone-dock').boundingBox())!;
  const padding = await page.locator('main').evaluate((main) => parseFloat(getComputedStyle(main).paddingBottom));
  expect(padding).toBeGreaterThanOrEqual(dock.height);
  await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
  const last = (await page.locator('main > :last-child').boundingBox())!;
  expect(last.y + last.height).toBeLessThanOrEqual(dock.y);
});

test('the Android app\'s insets come before env()', async ({ page }) => {
  await open(page, { sessions: [paused] });
  // What SystemInsets.kt sets on <html> (CSS pixels), here with buttons on the right.
  await page.evaluate(() => {
    for (const [name, value] of [['top', '48.76px'], ['right', '24px'], ['bottom', '48px'], ['left', '0px']]) {
      document.documentElement.style.setProperty(`--android-inset-${name}`, value);
    }
  });
  const viewport = page.viewportSize()!;
  const tabBar = (await tabs(page).boundingBox())!;
  expect(tabBar.y + tabBar.height).toBeCloseTo(viewport.height - 48, 0);
  expect(tabBar.x + tabBar.width).toBeCloseTo(viewport.width - 24, 0);
  expect((await title(page).boundingBox())!.y).toBeGreaterThanOrEqual(48.76);
  // Without them the page keeps env() (0 in this browser).
  await page.evaluate(() => {
    for (const name of ['top', 'right', 'bottom', 'left']) document.documentElement.style.removeProperty(`--android-inset-${name}`);
  });
  const free = (await tabs(page).boundingBox())!;
  expect(free.y + free.height).toBeCloseTo(viewport.height, 0);
});

test('no screen is wider than the phone', async ({ page }) => {
  await open(page, { extensions: { planner: true, studium: true }, sessions: [paused], sync: {} });
  const views = ['오늘', '할 일', '캘린더', '받은 소식', '노트', '탐색', '보관함', '기회', '과제·마감', '열람실', '휴지통'];
  const wide = async () => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  for (const view of views) {
    await show(page, view);
    await expect(title(page)).toHaveText(view);
    await page.waitForTimeout(300);
    expect(await wide(), view).toBeLessThanOrEqual(0);
  }
  await focusBar(page).click();
  await expect(title(page)).toHaveText('집중');
  expect(await wide(), '집중').toBeLessThanOrEqual(0);
  await show(page, '설정');
  expect(await wide(), '설정').toBeLessThanOrEqual(0);
  const panes = await paneList(page).getByRole('button').allTextContents();
  for (const pane of panes) {
    await paneList(page).getByRole('button', { name: pane, exact: true }).click();
    await expect(title(page)).toHaveText(pane);
    await page.waitForTimeout(300);
    expect(await wide(), `설정 › ${pane}`).toBeLessThanOrEqual(0);
    await page.getByRole('button', { name: '설정 목록', exact: true }).click();
  }
});

test('the shell\'s controls are at least 44 px', async ({ page }) => {
  await open(page, { sessions: [paused] });
  // Read once the controls settle: 더 보기 flies in (phone-fixture.ts settled).
  const small = async (selector: string) => {
    const controls = page.locator(selector);
    await settled(controls);
    return controls.evaluateAll((elements) => elements
      .map((element) => ({ name: element.getAttribute('aria-label') ?? element.textContent?.trim(), box: element.getBoundingClientRect() }))
      .filter(({ box }) => box.width < 44 || box.height < 44)
      .map(({ name, box }) => `${name}: ${Math.round(box.width)}×${Math.round(box.height)}`));
  };
  await expect(tab(page, '할 일')).toBeVisible();
  expect(await small('.phone-dock button')).toEqual([]);
  await tab(page, '더 보기').click();
  await expect(sheet(page)).toBeVisible();
  expect(await small('.more-sheet button')).toEqual([]);
  await sheetRow(page, '설정').click();
  expect(await small('.settings-nav button')).toEqual([]);
  await paneList(page).getByRole('button', { name: '일반', exact: true }).click();
  expect(await small('.phone-back')).toEqual([]);
});

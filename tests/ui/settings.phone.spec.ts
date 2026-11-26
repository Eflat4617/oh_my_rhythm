import { expect, test, type Page } from '@playwright/test';
import { mockDesktop } from './fixture';
import { mockBackButton, pressBack } from './phone-fixture';
import { androidText, mockAndroid, type AndroidFixtureOptions } from './android-fixture';
import { mockDeviceSync } from './device-sync-fixture';
import { mockPlanner, plannerAvailability } from './planner-fixture';
import { mockAssistant } from './assistant-fixture';
import { mockCampus } from './campus-fixture';
import { shot } from './sheet-fixture';
import { settled, smallControls, smallText, wide } from './phone-measure';

// Settings on the phone (PHASE6-PLAN §2.1–2.4, task C32) in Android's WebView, over mocked IPC with
// the Android backend's answers (android-fixture.ts): every pane within the phone's width with its
// controls a thumb's size, ⓘ as a sheet from the bottom, and the panes that say what the phone does
// differently: 알림·백그라운드 (no tray or login start, the loop only while the app is open, OS
// notifications once supported), AI (no local model), 데이터 및 정보 (a new APK by hand),
// 사이버캠퍼스 (what device sync brings, first) and the keys kept in the Keystore. The real WebView is
// checked on the emulator and the phone (Z5, Z6). It is Tuesday 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const boards = [
  { id: 'computing-updates', name: '소식', organization: '소프트웨어융합대학', supported: true, subscribed: true },
  { id: 'cybercampus', name: '강의 공지', organization: '사이버캠퍼스', supported: true, subscribed: true, family: 'cybercampus' },
];
const weekdays = plannerAvailability({ rules: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, start_local: '09:00', end_local: '18:00', kind: 'work' as const })) });

// 백그라운드에서 계속 실행 (B33): the row while it is off, and what Android limits on Android 15 and later.
const offLine = '꺼져 있어 앱이 열려 있을 때만 확인합니다. 켜면 다른 앱으로 가거나 화면을 꺼도 Android가 앱을 멈추지 않아 공지 피드와 자동 확인, 새 공지·열람실 좌석·다시 맞추기 알림이 계속 동작합니다. 그동안 알림 영역에 ‘백그라운드에서 실행 중’ 알림이 떠 있고 배터리를 더 씁니다.';
const limitsLine = '화면이 꺼져 있으면 15분마다 깨어나 확인합니다. Android는 하루에 백그라운드에서 모두 6시간까지만 실행하게 하므로, 그동안 앱을 열지 않으면 멈추고 앱을 열면 다시 이어 갑니다. 최근 앱 화면에서 Rhythm을 밀어 닫거나 휴대폰을 다시 켜면 멈추고, 앱을 다시 열면 시작합니다.';
const calls = (page: Page, command: string) => page.evaluate((name) => (window as any).__fixture.calls.filter((call: { command: string }) => call.command === name).map((call: { args: unknown }) => call.args), command);

const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const paneList = (page: Page) => page.getByRole('navigation', { name: '설정 항목', exact: true });
const title = (page: Page) => page.getByRole('heading', { level: 1 });
const pane = (page: Page) => page.locator('.settings-pane');

async function open(page: Page, android: AndroidFixtureOptions = {}) {
  await mockDesktop(page, { count: 3, extensions: { planner: true, studium: true }, cybercampusId: '20261234', sourceList: boards });
  await mockBackButton(page);
  await mockAndroid(page, android);
  await mockDeviceSync(page, {});
  await mockPlanner(page, { semester: true, availability: weekdays });
  await mockAssistant(page, {});
  await mockCampus(page, {});
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '설정', exact: true }).click();
  await expect(title(page)).toHaveText('설정');
}

async function openPane(page: Page, name: string) {
  await paneList(page).getByRole('button', { name, exact: true }).click();
  await expect(title(page)).toHaveText(name);
}

test('every pane fits the phone, its controls a thumb\'s size and its text two steps up', async ({ page }) => {
  test.setTimeout(60_000);
  await open(page);
  const panes = await paneList(page).getByRole('button').allTextContents();
  expect(panes).toEqual(['확장 기능', '일반', '계획', '학기', 'AI 도우미', '게시판', '사이버캠퍼스', '생활 정보', '개인화', 'AI', '알림·백그라운드', '기기 동기화', '데이터 및 정보']);
  for (const name of panes) {
    await openPane(page, name);
    await page.waitForTimeout(300);
    // What a fold keeps (고급, 설치 방법 …) is measured open.
    await pane(page).evaluate((root) => root.querySelectorAll('details').forEach((details) => { details.open = true; }));
    expect(await wide(page), name).toBeLessThanOrEqual(0);
    expect(await smallControls(pane(page)), name).toEqual([]);
    expect(await smallText(pane(page)), name).toEqual([]);
    await shot(page, `settings-${name}`);
    await page.getByRole('button', { name: '설정 목록', exact: true }).click();
  }
});

test('ⓘ opens as a sheet from the bottom, named for its row, with 닫기', async ({ page }) => {
  await open(page);
  await openPane(page, '일반');
  const hint = page.getByRole('button', { name: '전원 모드 설명', exact: true });
  const box = (await hint.boundingBox())!;
  expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(44);
  await hint.click();
  const sheet = page.getByRole('dialog', { name: '전원 모드 설명', exact: true });
  await expect(sheet).toBeVisible();
  await settled(sheet);
  const viewport = page.viewportSize()!;
  const placed = (await sheet.boundingBox())!;
  expect(placed.x).toBe(0);
  expect(placed.width).toBe(viewport.width);
  expect(placed.y + placed.height).toBeCloseTo(viewport.height, 0);
  await expect(sheet.locator('.popover-title')).toHaveText('전원 모드');
  await expect(sheet).toContainText('사이버캠퍼스 자동 동기화 간격에 적용됩니다.');
  await shot(page, 'settings-hint');
  // Anchored to nothing, it stays while the page scrolls or the keyboard resizes the window.
  await page.evaluate(() => window.scrollBy(0, 40));
  await page.setViewportSize({ width: viewport.width, height: 600 });
  await expect(sheet).toBeVisible();
  await page.setViewportSize(viewport);
  const close = sheet.getByRole('button', { name: '닫기', exact: true });
  expect(await smallControls(sheet)).toEqual([]);
  await close.click();
  await expect(sheet).toBeHidden();
  await expect(hint).toBeFocused();
  // The back button closes it too.
  await hint.click();
  await expect(sheet).toBeVisible();
  expect(await pressBack(page)).toBe('app');
  await expect(sheet).toBeHidden();
  await expect(title(page)).toHaveText('일반');
});

test('a settings editor opens as a sheet the keyboard cannot close', async ({ page }) => {
  await open(page);
  await openPane(page, '계획');
  await page.getByRole('button', { name: '월요일 시간 추가', exact: true }).click();
  const editor = page.getByRole('dialog', { name: '월요일 시간 추가', exact: true });
  await expect(editor).toBeVisible();
  await settled(editor);
  const viewport = page.viewportSize()!;
  const placed = (await editor.boundingBox())!;
  expect(placed.width).toBe(viewport.width);
  expect(placed.y + placed.height).toBeCloseTo(viewport.height, 0);
  expect(await smallControls(editor)).toEqual([]);
  await page.setViewportSize({ width: viewport.width, height: 560 });
  await expect(editor).toBeVisible();
  const lifted = (await editor.boundingBox())!;
  expect(lifted.y + lifted.height).toBeCloseTo(560, 0);
  await shot(page, 'settings-editor');
});

test('알림·백그라운드 on the phone: no tray or login start, and 백그라운드에서 계속 실행 says what it changes', async ({ page }) => {
  await open(page);
  await openPane(page, '알림·백그라운드');
  await expect(page.getByRole('heading', { name: '백그라운드', exact: true })).toBeVisible();
  // Off on a fresh phone, and before it is turned on the row says what turning it on changes (B33).
  const background = page.getByRole('switch', { name: '백그라운드에서 계속 실행', exact: true });
  await expect(background).toBeEnabled();
  await expect(background).toHaveAttribute('aria-checked', 'false');
  await expect(background).toHaveAccessibleDescription(offLine);
  // And what Android still limits: the quarter-hourly wake, Android 15's six hours a day, swiping it away.
  await expect(page.locator('#phone-background-limits')).toHaveText(limitsLine);
  // The permission is not asked yet, so neither its notification nor a new notice's would show.
  await expect(page.locator('#phone-background-permission')).toHaveText('알림 권한이 없으면 실행 중 알림과 새 공지 알림이 보이지 않습니다. 알림의 ‘운영체제 알림 권한’에서 허용하세요.');
  await page.getByRole('button', { name: '백그라운드에서 계속 실행 설명', exact: true }).click();
  await expect(page.getByRole('dialog', { name: '백그라운드에서 계속 실행 설명', exact: true })).toContainText('이 휴대폰에만 적용되며 백업이나 기기 동기화로 옮겨 가지 않습니다.');
  await page.keyboard.press('Escape');
  for (const name of ['창을 닫아도 백그라운드에서 실행', '로그인 시 자동 시작', '로그인 후 창 숨기기']) await expect(page.getByRole('switch', { name, exact: true })).toHaveCount(0);
  await expect(pane(page)).not.toContainText(androidText.tray);
  await page.getByRole('button', { name: '자동 동기화 설명', exact: true }).click();
  await expect(page.getByRole('dialog', { name: '자동 동기화 설명', exact: true })).toContainText('앱이 열려 있는 동안, 그리고 ‘백그라운드에서 계속 실행’이 켜져 있으면 다른 앱으로 가거나 화면을 꺼도 사이버캠퍼스의 새 공지와 과제를 확인합니다.');
  await expect(page.getByRole('dialog', { name: '자동 동기화 설명', exact: true })).toContainText('그 밖에는 Android가 앱을 멈춰 확인하지 않습니다.');
  await page.keyboard.press('Escape');

  // 방해 금지 시간: its switch beside its name, then 시작 and 끝 on a line each.
  const row = pane(page).locator('.quiet-hours');
  const label = (await row.locator('.row-label').boundingBox())!;
  const quiet = (await page.getByRole('switch', { name: '방해 금지 시간', exact: true }).boundingBox())!;
  expect(quiet.y).toBeLessThan(label.y + label.height);
  const start = (await row.getByRole('group', { name: '시작 시간', exact: true }).boundingBox())!;
  const end = (await row.getByRole('group', { name: '종료 시간', exact: true }).boundingBox())!;
  expect(start.y).toBeGreaterThanOrEqual(label.y + label.height - 1);
  expect(end.y).toBeGreaterThanOrEqual(start.y + start.height);
  await expect(row.locator('.time-range-part > span')).toHaveText(['시작', '끝']);
  await shot(page, 'settings-notifications');
});

test('알림 before the permission: which come with the app closed, which only while it is open', async ({ page }) => {
  await open(page);
  await openPane(page, '알림·백그라운드');
  // Android has not been asked: the platform's sentence, the switch usable, the permission to ask for.
  await expect(pane(page).getByText(androidText.notifications, { exact: true })).toBeVisible();
  await expect(page.getByRole('switch', { name: '알림 활성화', exact: true })).toBeEnabled();
  await expect(pane(page)).toContainText('운영체제 알림 권한아직 결정되지 않음');
  await expect(page.locator('#phone-notification-delivery')).toHaveText('휴대폰에서 블록 시작 전 알림과 할 일 알림은 미리 예약해 두어 앱이 닫혀 있어도 옵니다. 새 공지, 열람실 좌석, 다시 맞추기 제안, 과부하 주 알림은 앱이 열려 있거나 ‘백그라운드에서 계속 실행’이 켜져 있을 때만 확인해 보냅니다.');
  await page.getByRole('button', { name: '권한 요청 설명', exact: true }).click();
  await expect(page.getByRole('dialog', { name: '권한 요청 설명', exact: true })).toContainText('이 버튼을 누를 때만 Android가 알림 권한을 묻습니다.');
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: '블록 시작 전 알림 설명', exact: true }).click();
  await expect(page.getByRole('dialog', { name: '블록 시작 전 알림 설명', exact: true })).toContainText('휴대폰에서는 미리 예약해 두어 앱이 닫혀 있어도 옵니다. 방해 금지 시간이나 알림 횟수 제한에 걸리는 알림은 그 뒤로 미뤄 예약하고, 미룬 시각이 블록 시작을 넘으면 보내지 않습니다.');
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: '다시 맞추기 제안 알림 설명', exact: true }).click();
  await expect(page.getByRole('dialog', { name: '다시 맞추기 제안 알림 설명', exact: true })).toContainText('휴대폰에서는 앱이 열려 있거나 ‘백그라운드에서 계속 실행’이 켜져 있을 때만 찾고 알립니다.');
  await page.keyboard.press('Escape');
  // Nothing is scheduled yet, and the row says why.
  await expect(page.locator('#phone-scheduled')).toHaveText('알림이 꺼져 있어 예약한 알림이 없습니다.');
  await page.getByRole('switch', { name: '알림 활성화', exact: true }).click();
  await expect(page.getByRole('switch', { name: '알림 활성화', exact: true })).toHaveAttribute('aria-checked', 'true');
  await page.getByRole('button', { name: '예약된 알림 새로고침', exact: true }).click();
  await expect(page.locator('#phone-scheduled')).toHaveText('알림 권한이 없어 예약한 알림이 없습니다.');
  await page.getByRole('button', { name: '운영체제 알림 권한 요청', exact: true }).click();
  await expect(pane(page).getByText('알림 권한을 허용했습니다.', { exact: true })).toBeVisible();
  await expect(pane(page)).toContainText('운영체제 알림 권한허용됨');
  await page.getByRole('button', { name: '예약된 알림 새로고침', exact: true }).click();
  await expect(page.locator('#phone-scheduled')).toHaveText('앞으로 7일 동안 예약한 알림이 없습니다.');
});

test('예약된 알림 counts what Android holds and says when it can come late', async ({ page }) => {
  await open(page, { authorization: 'authorized', schedule: { scheduled: 5, exact: false } });
  await openPane(page, '알림·백그라운드');
  await expect(pane(page)).toContainText('운영체제 알림 권한허용됨');
  await expect(pane(page).getByText(androidText.notifications, { exact: true })).toHaveCount(0);
  // Under 블록 시작 전 알림: the count, and the sentence of a phone that refuses exact alarms.
  const rows = pane(page).locator('.settings-row .row-label');
  const labels = await rows.evaluateAll((list) => list.map((label) => label.firstChild?.textContent?.trim()));
  expect(labels.indexOf('예약된 알림')).toBe(labels.indexOf('블록 시작 전 알림') + 1);
  await expect(page.locator('#phone-scheduled')).toHaveText('5개');
  await expect(page.locator('#phone-inexact')).toHaveText('Android가 정확한 시각의 알람을 허용하지 않아 예약된 알림이 몇 분 늦게 올 수 있습니다. Android 설정에서 Rhythm의 ‘알람 및 리마인더’를 허용하면 제시각에 옵니다.');
  // The bridge opens Android's page for the app's exact alarms (알람 및 리마인더), and coming back reads it again.
  const settings = pane(page).getByRole('button', { name: 'Android 설정 열기: 알람 및 리마인더 허용', exact: true });
  await expect(pane(page).getByRole('button', { name: /Android 설정/ })).toHaveCount(1);
  await expect(settings).toHaveText('설정 열기');
  await settings.click();
  await expect.poll(() => calls(page, 'android_open_settings')).toEqual([{ target: 'exact_alarms' }]);
  await expect(pane(page).getByText('Android 설정에서 ‘알람 및 리마인더’를 허용하고 돌아오면 다시 확인합니다.', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: '예약된 알림 설명', exact: true }).click();
  const hint = page.getByRole('dialog', { name: '예약된 알림 설명', exact: true });
  await expect(hint).toContainText('앞으로 7일 안의 블록 시작 전 알림과 할 일 알림을 64개까지 Android에 미리 맡겨 둡니다.');
  await expect(hint).toContainText('앱을 닫거나 휴대폰을 다시 켜도 예약은 남고');
  await page.keyboard.press('Escape');
  const reads = async () => (await page.evaluate(() => (window as any).__fixture.calls.map((call: { command: string }) => call.command))).filter((command: string) => command === 'notification_schedule_status').length;
  expect(await reads()).toBe(1);
  await page.getByRole('button', { name: '예약된 알림 새로고침', exact: true }).click();
  await expect.poll(reads).toBe(2);
  // Back from Android's settings (the page is visible again): the pane is read again, once.
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await expect.poll(reads).toBe(3);
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await page.waitForTimeout(300);
  expect(await reads()).toBe(3);
  expect(await smallControls(pane(page))).toEqual([]);
  await shot(page, 'settings-notifications-scheduled');
});

test('예약된 알림 that cannot be read says so', async ({ page }) => {
  await open(page, { authorization: 'authorized', schedule: 'error' });
  await openPane(page, '알림·백그라운드');
  await expect(page.locator('#phone-scheduled')).toHaveText('예약된 알림 수를 확인하지 못했습니다.');
  await expect(page.locator('#phone-inexact')).toHaveCount(0);
  await expect(pane(page).getByRole('alert')).toHaveCount(0);
});

test('알림 권한 refused on the phone opens Android\'s settings for the app\'s notifications', async ({ page }) => {
  await open(page, { authorization: 'denied' });
  await openPane(page, '알림·백그라운드');
  await expect(pane(page)).toContainText('Android 설정 → 앱 → Rhythm → 알림에서 허용한 뒤 새로고침하세요.');
  await expect(page.locator('#phone-scheduled')).toHaveText('알림이 꺼져 있어 예약한 알림이 없습니다.');
  const settings = pane(page).getByRole('button', { name: 'Android 설정 열기: Rhythm 알림 허용', exact: true });
  await expect(settings).toHaveText('설정 열기');
  expect(await smallControls(pane(page))).toEqual([]);
  await settings.evaluate((element) => element.scrollIntoView({ block: 'center' }));
  await shot(page, 'settings-notifications-denied');
  const authorizations = async () => (await calls(page, 'notification_authorization')).length;
  const before = await authorizations();
  await settings.click();
  await expect.poll(() => calls(page, 'android_open_settings')).toEqual([{ target: 'notifications' }]);
  await expect(pane(page).getByText('Android 설정에서 Rhythm의 알림을 허용하고 돌아오면 다시 확인합니다.', { exact: true })).toBeVisible();
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await expect.poll(authorizations).toBeGreaterThan(before);
});

test('Android 설정 that cannot be opened says so and leaves the pane as it was', async ({ page }) => {
  await open(page, { authorization: 'denied', background: { fail: { android_open_settings: 'Android 설정을 열지 못했습니다. Android 설정 › 앱 › Rhythm에서 바꿔 주세요.' } } });
  await openPane(page, '알림·백그라운드');
  await pane(page).getByRole('button', { name: 'Android 설정 열기: Rhythm 알림 허용', exact: true }).click();
  await expect(pane(page).getByRole('alert')).toHaveText('Android 설정을 열지 못했습니다. Android 설정 › 앱 › Rhythm에서 바꿔 주세요.');
  await expect(pane(page)).toContainText('운영체제 알림 권한거부됨');
});

test('백그라운드에서 계속 실행 turns on and off, and says while it runs how to open the app', async ({ page }) => {
  await open(page, { authorization: 'authorized' });
  await openPane(page, '알림·백그라운드');
  const background = page.getByRole('switch', { name: '백그라운드에서 계속 실행', exact: true });
  await expect(page.locator('#phone-background-permission')).toHaveCount(0);
  await background.click();
  await expect(background).toHaveAttribute('aria-checked', 'true');
  await expect(background).toHaveAccessibleDescription('실행 중입니다. 다른 앱으로 가거나 화면을 꺼도 확인과 알림이 계속되고, 알림 영역의 ‘백그라운드에서 실행 중’을 누르면 앱이 열립니다.');
  await expect(pane(page).getByText('백그라운드에서 계속 실행을 켰습니다.', { exact: true })).toBeVisible();
  await expect(page.locator('#phone-background-limits')).toHaveText(limitsLine);
  expect(await smallControls(pane(page))).toEqual([]);
  expect(await wide(page)).toBeLessThanOrEqual(0);
  await shot(page, 'settings-background-running');
  await background.click();
  await expect(background).toHaveAttribute('aria-checked', 'false');
  await expect(background).toHaveAccessibleDescription(offLine);
  await expect(pane(page).getByText('백그라운드에서 계속 실행을 껐습니다.', { exact: true })).toBeVisible();
  expect(await calls(page, 'background_set')).toEqual([{ enabled: true }, { enabled: false }]);
  // Coming back from the background reads whether it still runs.
  const reads = async () => (await calls(page, 'background_status')).length;
  const before = await reads();
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await expect.poll(reads).toBe(before + 1);
});

test('백그라운드에서 계속 실행 that Android stopped after its six hours says so and when', async ({ page }) => {
  await open(page, { authorization: 'authorized', background: { enabled: true, running: false, stopped: 'timeout', stoppedAt: '2026-11-24T00:30:00Z' } });
  await openPane(page, '알림·백그라운드');
  const background = page.getByRole('switch', { name: '백그라운드에서 계속 실행', exact: true });
  await expect(background).toHaveAttribute('aria-checked', 'true');
  const at = await page.evaluate(() => new Intl.DateTimeFormat('ko-KR', { year: '2-digit', month: '2-digit', day: '2-digit', hour: 'numeric', minute: '2-digit', hourCycle: 'h12' }).format(new Date('2026-11-24T00:30:00Z')));
  await expect(background).toHaveAccessibleDescription(`Android가 하루 실행 한도(6시간)에 이르러 ${at}에 멈췄습니다. 앱을 열면 다시 실행합니다.`);
});

test('백그라운드에서 계속 실행 that Android refused to start says what to do', async ({ page }) => {
  await open(page, { authorization: 'authorized', background: { refuseStart: true } });
  await openPane(page, '알림·백그라운드');
  const background = page.getByRole('switch', { name: '백그라운드에서 계속 실행', exact: true });
  await background.click();
  await expect(background).toHaveAttribute('aria-checked', 'true');
  await expect(background).toHaveAccessibleDescription('Android가 백그라운드 실행을 시작하지 못하게 했습니다. 앱을 연 채로 스위치를 껐다가 다시 켜 보세요.');
  await expect(pane(page).getByText('백그라운드에서 계속 실행을 켰습니다.', { exact: true })).toHaveCount(0);
});

test('백그라운드에서 계속 실행 before Android 15 has no daily limit, and one that cannot be read cannot be turned on', async ({ page }) => {
  await open(page, { background: { dailyLimitHours: null } });
  await openPane(page, '알림·백그라운드');
  await expect(page.locator('#phone-background-limits')).toHaveText('화면이 꺼져 있으면 15분마다 깨어나 확인합니다. 최근 앱 화면에서 Rhythm을 밀어 닫거나 휴대폰을 다시 켜면 멈추고, 앱을 다시 열면 시작합니다.');

  const other = await page.context().newPage();
  await open(other, { background: { fail: { background_status: '휴대폰 앱이 Android의 백그라운드 실행을 준비하지 못했습니다. 앱을 다시 열어 주세요.' } } });
  await openPane(other, '알림·백그라운드');
  const background = other.getByRole('switch', { name: '백그라운드에서 계속 실행', exact: true });
  await expect(background).toBeDisabled();
  await expect(background).toHaveAccessibleDescription('백그라운드 실행 상태를 확인하지 못했습니다.');
  await expect(other.locator('#phone-background-limits')).toHaveText('화면이 꺼져 있으면 15분마다 깨어나 확인합니다. 최근 앱 화면에서 Rhythm을 밀어 닫거나 휴대폰을 다시 켜면 멈추고, 앱을 다시 열면 시작합니다.');
  await other.close();
});

test('알림 권한 that Android could not read asks for a refresh', async ({ page }) => {
  await open(page, { authorization: 'unavailable' });
  await openPane(page, '알림·백그라운드');
  await expect(pane(page)).toContainText('휴대폰 앱이 Android의 알림 권한 상태를 읽지 못했습니다. 잠시 뒤 새로고침해 주세요.');
  await expect(page.getByRole('button', { name: '운영체제 알림 권한 요청', exact: true })).toBeDisabled();
});

test('AI on the phone keeps the feed\'s classification and offers no model', async ({ page }) => {
  await open(page);
  await openPane(page, 'AI');
  await expect(page.locator('#ai-local-unsupported')).toHaveText(androidText.localAi);
  await expect(page.getByRole('group', { name: '공지 분류', exact: true }).locator('.row-label')).toHaveText(`공지 피드의 분류${androidText.localAi}`);
  await expect(pane(page).getByRole('button', { name: '분류 모델 설치', exact: true })).toHaveCount(0);
  await expect(pane(page).getByText('고급', { exact: true })).toHaveCount(0);
  await expect(pane(page).getByRole('button', { name: '설치 폴더 선택', exact: true })).toHaveCount(0);
  await expect(pane(page)).not.toContainText('원격 AI 연결은 더 이상 제공하지 않습니다');
});

test('데이터 및 정보 on the phone: no update check, a new APK installed by hand', async ({ page }) => {
  await open(page);
  await openPane(page, '데이터 및 정보');
  await expect(page.locator('#phone-update')).toHaveText(androidText.updater);
  await expect(pane(page).getByRole('button', { name: '업데이트 확인' })).toHaveCount(0);
  await expect(pane(page).getByRole('switch', { name: '자동으로 업데이트 확인' })).toHaveCount(0);
  await pane(page).getByText('설치 방법', { exact: true }).click();
  const steps = pane(page).locator('.manual-update li');
  await expect(steps).toHaveCount(4);
  await expect(steps.nth(0)).toContainText('새 APK를 받거나 직접 빌드합니다');
  await expect(steps.nth(2)).toContainText('Android가 APK를 연 앱(파일 관리자나 브라우저)에 앱 설치를 허용할지 묻습니다.');
  await expect(steps.nth(3)).toContainText('같은 서명의 APK는 지금 앱 위에 설치되어');
  await expect(pane(page)).toContainText('앱을 지우면 이 휴대폰의 자료와 저장한 로그인 정보가 함께 지워지고 Android 백업에도 남지 않습니다.');
  await expect(pane(page)).not.toContainText(/DMG|⌘Q|트레이|Windows/);
  const calls = await page.evaluate(() => (window as any).__fixture.calls.map((call: { command: string }) => call.command));
  // The pane asks nothing about an updater the phone does not have.
  for (const command of ['updater_configured', 'updater_check', 'updater_install', 'updater_set_auto_check']) expect(calls).not.toContain(command);
});

test('사이버캠퍼스 says first what device sync brings, and its login goes to the Keystore', async ({ page }) => {
  await open(page);
  await openPane(page, '사이버캠퍼스');
  const first = page.locator('#cybercampus-sync-first');
  await expect(first).toHaveText('기기 동기화를 켰다면 데스크톱에서 가져온 과제와 마감이 이 휴대폰에도 옵니다. 강의 공지와 첨부 파일은 동기화하지 않으니, 휴대폰에서도 보려면 아래에 로그인을 저장하고 강좌를 구독한 뒤 새로고침합니다.');
  // Nothing comes before it in the pane.
  expect(await pane(page).locator('.source-manager').evaluate((manager) => [...manager.children].find((child) => child.getClientRects().length)?.id)).toBe('cybercampus-sync-first');
  await page.getByRole('button', { name: '사이버캠퍼스 로그인 설명', exact: true }).click();
  const hint = page.getByRole('dialog', { name: '사이버캠퍼스 로그인 설명', exact: true });
  await expect(hint).toContainText('비밀번호는 Android Keystore가 지키는 이 앱의 저장소에만 저장하며');
  await expect(hint).not.toContainText('Keychain');
  await page.keyboard.press('Escape');
  // 학번 and 비밀번호 each take the row's width.
  const form = (await pane(page).locator('.cybercampus-login').boundingBox())!;
  for (const name of ['사이버캠퍼스 아이디(학번)', '사이버캠퍼스 비밀번호']) {
    expect((await page.getByRole('textbox', { name, exact: true }).boundingBox())!.width).toBeCloseTo(form.width, 0);
  }
});

test('AI 도우미\'s key is kept in the Keystore', async ({ page }) => {
  await open(page);
  await openPane(page, 'AI 도우미');
  await page.getByRole('button', { name: 'API 키 설명', exact: true }).click();
  const hint = page.getByRole('dialog', { name: 'API 키 설명', exact: true });
  await expect(hint).toContainText('키는 Android Keystore가 지키는 이 앱의 저장소에만 두고');
  await expect(hint).not.toContainText('Credential Manager');
});

test('권한 요청 that Android allows takes away the platform\'s 알림이 꺼져 있습니다 at once', async ({ page }) => {
  // Seen on the emulator (Z5): the row kept the sentence of a phone without the permission next to 허용됨
  // until the pane was opened again, since only the authorization was read after the request.
  await open(page);
  await openPane(page, '알림·백그라운드');
  await expect(pane(page).getByText(androidText.notifications, { exact: true })).toBeVisible();
  await page.getByRole('button', { name: '운영체제 알림 권한 요청', exact: true }).click();
  await expect(pane(page)).toContainText('운영체제 알림 권한허용됨');
  await expect(pane(page).getByText(androidText.notifications, { exact: true })).toHaveCount(0);
});

test('every pane fits a 360 dp phone at a larger display size too (358 CSS px)', async ({ page }) => {
  // The emulator at 483 dpi (Z5): 설정 › AI 도우미's API 키 row was 29 px wider than the screen.
  test.setTimeout(60_000);
  await page.setViewportSize({ width: 358, height: 796 });
  await open(page);
  const panes = await paneList(page).getByRole('button').allTextContents();
  for (const name of panes) {
    await openPane(page, name);
    await page.waitForTimeout(300);
    await pane(page).evaluate((root) => root.querySelectorAll('details').forEach((details) => { details.open = true; }));
    expect(await wide(page), name).toBeLessThanOrEqual(0);
    await page.getByRole('button', { name: '설정 목록', exact: true }).click();
  }
});

test('AI 도우미\'s 추론 강도 is a thumb-sized choice inside a 360 dp phone at a larger display size', async ({ page }) => {
  // The phone AI check (V2) picks 보통 here: the row sits within 358 CSS px and saves like the desktop's.
  await page.setViewportSize({ width: 358, height: 796 });
  await open(page);
  await openPane(page, 'AI 도우미');
  const effort = page.getByLabel('추론 강도', { exact: true });
  await effort.scrollIntoViewIfNeeded();
  await settled(effort);
  const box = (await effort.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(358);
  expect(box.height).toBeGreaterThanOrEqual(44);
  expect(await wide(page)).toBeLessThanOrEqual(0);
  await effort.selectOption('medium');
  await page.getByRole('button', { name: '저장', exact: true }).first().click();
  await expect(pane(page).locator('.archive-feedback')).toHaveText('주소와 모델, 단가를 저장했습니다.');
  expect(await page.evaluate(() => (window as any).__assistantFixture.state().reasoning_effort)).toBe('medium');
});

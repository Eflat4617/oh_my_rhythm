import { expect, test, type Page } from '@playwright/test';
import { mockDesktop, syntheticStudiumLayout } from './fixture';
import { mockBackButton } from './phone-fixture';
import { mockAndroid } from './android-fixture';
import { mockPlanner } from './planner-fixture';
import { shot } from './sheet-fixture';
import { smallControls, smallText, wide } from './phone-measure';
import type { StudiumRoomState } from '../../src/lib/types';

// 열람실 on the phone (PHASE6-PLAN §2.1, §2.3–2.4, task C32) in Android's WebView, over mocked IPC
// with the Android backend's answers: no mini window, the automatic check and the seat alerts only
// while the app is open, the map moved by a thumb, every control a thumb's size. Whether the school's
// seat server answers the phone's OpenSSL is checked on the phone with approval (V2). It is Tuesday
// 2026-11-24, 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
const now = new Date('2026-11-24T10:00:00+09:00');
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(now);
});

function row(numbers: number[] = [1, 42, 84], time = now.toISOString()): StudiumRoomState {
  const total = 102;
  return { room_id: '5', status: 'ready', error: null, checked_at: time, result: {
    total, used: total - numbers.length, remaining: numbers.length, seat_numbers: numbers,
    source_time: time, source_url: 'https://libseat.sogang.ac.kr:444/SEAT/roomview5.asp?room_no=5',
    layout: syntheticStudiumLayout(total), layout_error: null,
  } };
}

async function open(page: Page, results: StudiumRoomState[] = [row()]) {
  await mockDesktop(page, { extensions: { studium: true, planner: true }, initialNotificationsEnabled: true, studium: { results, favorites: { '5': [42] } } });
  await mockBackButton(page);
  await mockAndroid(page);
  await mockPlanner(page);
  await page.addInitScript(() => (window as any).__fixture.setNotificationSettings({ quiet_hours: { enabled: true, start: '22:00', end: '07:00' } }));
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await page.getByRole('navigation', { name: '기본 탐색', exact: true }).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '열람실', exact: true }).click();
  await expect(page.getByRole('heading', { name: '확인할 열람실', exact: true })).toBeVisible();
}

test('열람실 on the phone has no mini window, and checks and alerts while the app is open or kept running', async ({ page }) => {
  await open(page);
  await expect(page.getByRole('button', { name: '미니 창 열기' })).toHaveCount(0);
  await expect(page.locator('#studium-automatic-scope')).toHaveText('앱이 열려 있는 동안, 그리고 설정 › 알림·백그라운드의 ‘백그라운드에서 계속 실행’이 켜져 있으면 다른 앱으로 가거나 화면을 꺼도 동작합니다. 그 밖에는 Android가 앱을 멈춰 확인하지 않고, 앱을 다시 실행하면 자동 확인은 꺼집니다. 간격만 저장됩니다.');
  await expect(page.locator('#studium-focus-help')).toHaveText('켜면 오늘의 블록과 집중 화면에 좌석 확인 버튼과 표시할 열람실의 결과가 나옵니다. 휴대폰의 블록 시작 전 알림은 미리 예약해 두므로 좌석 결과를 붙이지 않습니다.');
  await expect(page.locator('#studium-alert-phone')).toHaveText('휴대폰에서는 앱이 열려 있거나 ‘백그라운드에서 계속 실행’이 켜져 있을 때만 좌석을 확인하고 알립니다.');
  await expect(page.locator('.studium')).toContainText('(휴대폰 현지 시각)에는 알리지 않습니다.');
  await expect(page.locator('.studium')).not.toContainText(/미니 창|PC/);
  const calls = await page.evaluate(() => (window as any).__fixture.calls.map((call: { command: string }) => call.command));
  expect(calls.filter((command: string) => command.startsWith('studium_mini'))).toEqual([]);
});

test('every control is a thumb\'s size, nothing is wider than the phone and a thumb moves the map', async ({ page }) => {
  await open(page);
  const studium = page.locator('.studium');
  expect(await wide(page)).toBeLessThanOrEqual(0);
  expect(await smallControls(studium)).toEqual([]);
  expect(await smallText(studium)).toEqual([]);
  await shot(page, 'studium');

  await page.getByRole('button', { name: '좌석 배치도 열기', exact: true }).click();
  const map = page.getByRole('region', { name: '로욜라 인벤툼 II 좌석 배치도', exact: true });
  await expect(map).toBeVisible();
  await expect(studium).toContainText('배치도를 손가락으로 밀어 이동합니다. 확대·이동·검색은 새로 조회하지 않습니다.');
  await page.getByRole('button', { name: '배치도 확대', exact: true }).click();
  await page.getByRole('button', { name: '배치도 확대', exact: true }).click();
  await expect(page.getByRole('status', { name: '배치도 확대 비율' })).toHaveText('150%');
  // The map scrolls inside its own frame, sideways too, and leaves the page its width.
  expect(await map.evaluate((node) => [getComputedStyle(node).overflowX, getComputedStyle(node).touchAction])).toEqual(['auto', 'pan-x pan-y']);
  expect(await map.evaluate((node) => node.scrollWidth > node.clientWidth)).toBe(true);
  expect(await map.evaluate((node) => { node.scrollLeft = 120; return node.scrollLeft; })).toBe(120);
  expect(await wide(page)).toBeLessThanOrEqual(0);
  expect(await smallControls(studium)).toEqual([]);
  expect(await smallText(studium)).toEqual([]);
  await shot(page, 'studium-map');
});

test('an old result names the phone\'s clock', async ({ page }) => {
  await open(page, [row([1], new Date(now.getTime() - 2 * 60 * 60_000).toISOString())]);
  await expect(page.locator('.studium .stale')).toHaveText('오래되었거나 휴대폰 시계와 맞지 않는 정보입니다. 지금 확인으로 다시 확인해 주세요.');
});

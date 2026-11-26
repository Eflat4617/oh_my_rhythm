import { test, expect, type Page } from '@playwright/test';
import { answerDialogs, callCount, mockDesktop, openSettings } from './fixture';
import { finishServerFetch, mockCybercampusServer, serverReachable, UNREACHABLE, WAITING_FOR_KEY } from './cybercampus-server-fixture';
import { changeDeviceSync, mockDeviceSync } from './device-sync-fixture';

// 설정 › 사이버캠퍼스 on a device of a Rhythm 계정 (PHASE8-PLAN §2.8, B35): 로그인을 서버에 맡기기 after a
// confirmation, then "서버가 가져옵니다 · 마지막 N분 전", 새로고침 and the interval on the server, and 이 기기로
// 되돌리기. The device's own collect bar goes while the server fetches. A device without an account (the
// fixture without `mockCybercampusServer`) is as it was: cybercampus.spec.ts.

const board = { id: 'cybercampus', name: '강의 공지', organization: '서강대학교 · 사이버캠퍼스', supported: true, subscribed: true, family: 'cybercampus' };
const login = (page: Page) => page.getByRole('group', { name: '사이버캠퍼스 로그인' });
const line = (page: Page) => page.locator('#cybercampus-server-line');
const calls = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls.filter((call: any) => call.command === command).map((call: any) => call.args), command);

async function open(page: Page, onServer: boolean, extra: Parameters<typeof mockCybercampusServer>[1] = {}) {
  await mockDesktop(page, { cybercampusId: onServer ? null : '20990001', sourceList: [board] });
  await mockCybercampusServer(page, { onServer, ...extra });
  await page.goto('/');
  await openSettings(page, '사이버캠퍼스');
}

test('a device without a Rhythm 계정 shows no server and asks it nothing', async ({ page }) => {
  await mockDesktop(page, { cybercampusId: '20990001', sourceList: [board] });
  await page.goto('/');
  await openSettings(page, '사이버캠퍼스');
  await expect(login(page)).toContainText('20990001 계정으로 로그인 정보 저장됨');
  await expect(login(page).getByRole('button', { name: '로그인을 서버에 맡기기' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: '새로고침', exact: true })).toBeVisible();
  expect(await callCount(page, 'cybercampus_server_status')).toBe(0);
});

test('the login is handed to the server after a confirmation, and the server fetches from then on', async ({ page }) => {
  await open(page, false);
  const group = login(page);
  await expect(group).toContainText('20990001 계정으로 로그인 정보 저장됨');
  // The device's own collect bar is here before.
  await expect(page.locator('.collect-bar')).toBeVisible();
  const handOver = group.getByRole('button', { name: '로그인을 서버에 맡기기' });
  await answerDialogs(page, 'cancel');
  await handOver.click();
  await expect.poll(() => page.evaluate(() => (window as any).__fixture.dialogs.length)).toBe(1);
  expect(await callCount(page, 'cybercampus_server_hand_over')).toBe(0);
  await answerDialogs(page, 'ok');
  await handOver.click();
  await expect(line(page)).toHaveText('서버가 가져옵니다 · 아직 가져오지 않음');
  expect(await calls(page, 'cybercampus_server_hand_over')).toEqual([{}]);
  await expect(group.getByRole('status')).toHaveText('로그인을 서버에 맡기고 이 기기에서 지웠습니다. 새로고침을 누르면 서버가 가져옵니다.');
  // No form, no collect bar of this device's own.
  await expect(group.getByRole('textbox', { name: '사이버캠퍼스 아이디(학번)' })).toHaveCount(0);
  await expect(page.locator('.collect-bar')).toHaveCount(0);

  // 새로고침 asks the server; its progress is the server's.
  await group.getByRole('button', { name: '새로고침', exact: true }).click();
  await expect(line(page)).toHaveText('서버가 가져오는 중 · 자료구조실습 강좌를 확인하고 있습니다.');
  await expect(group.getByRole('button', { name: '가져오는 중…' })).toBeDisabled();
  await finishServerFetch(page);
  await expect(line(page)).toHaveText('서버가 가져옵니다 · 마지막 방금');
  expect(await callCount(page, 'cybercampus_server_refresh')).toBe(1);
  expect(await callCount(page, 'archive_start')).toBe(0);

  // The interval goes to the account's switches.
  await group.getByLabel('서버가 자동으로 가져오는 간격').selectOption('60');
  await expect(group.getByRole('status')).toHaveText('서버가 1시간마다 가져옵니다. 다음 동기화 때 서버에 전해집니다.');
  expect(await calls(page, 'cybercampus_server_interval')).toEqual([{ minutes: 60 }]);
  await group.getByLabel('서버가 자동으로 가져오는 간격').selectOption('');
  await expect(group.getByRole('status')).toHaveText('서버는 새로고침할 때만 가져옵니다.');
  expect(await calls(page, 'cybercampus_server_interval')).toEqual([{ minutes: 60 }, { minutes: null }]);
});

test('waiting for the key, and an unreachable server, say why nothing is fetched', async ({ page }) => {
  await open(page, true, { job: { state: 'waiting_for_key', problem: WAITING_FOR_KEY, last_success_at: new Date(Date.now() - 5 * 60_000).toISOString() } });
  const group = login(page);
  await expect(line(page)).toHaveText(WAITING_FOR_KEY);
  await expect(line(page)).toHaveClass(/error-text/);
  await group.getByRole('button', { name: '새로고침', exact: true }).click();
  await expect(group.getByRole('status')).toHaveText(WAITING_FOR_KEY);

  await serverReachable(page, false);
  await group.getByRole('button', { name: '새로고침', exact: true }).click();
  await expect(group.getByRole('alert')).toHaveText(UNREACHABLE);
  await expect(line(page)).toHaveText('서버에 닿지 않음 · 마지막 5분 전');
  expect(await callCount(page, 'archive_start')).toBe(0);
});

test('the login comes back to this device, or is deleted from the server only', async ({ page }) => {
  await open(page, true);
  const group = login(page);
  await expect(line(page)).toHaveText('서버가 가져옵니다 · 아직 가져오지 않음');
  await group.getByRole('button', { name: '이 기기로 되돌리기' }).click();
  const id = group.getByRole('textbox', { name: '사이버캠퍼스 아이디(학번)' });
  const password = group.getByLabel('사이버캠퍼스 비밀번호');
  const save = group.getByRole('button', { name: '확인 후 이 기기에 저장' });
  await expect(save).toBeDisabled();
  await id.fill('20990001');
  await password.fill('wrong');
  await save.click();
  await expect(group.getByRole('alert')).toContainText('로그인에 실패했습니다');
  await expect(password).toHaveValue('');
  await expect(line(page)).toBeVisible();
  await password.fill('right');
  await save.click();
  await expect(group).toContainText('20990001 계정으로 로그인 정보 저장됨');
  await expect(group.getByRole('status')).toContainText('이제 이 기기가 사이버캠퍼스를 가져옵니다');
  expect(await calls(page, 'cybercampus_server_take_back')).toEqual([{ id: '20990001', password: 'wrong' }, { id: '20990001', password: 'right' }]);
  await expect(page.locator('.collect-bar')).toBeVisible();

  // Handed over again, then deleted from the server only.
  await answerDialogs(page, 'ok');
  await group.getByRole('button', { name: '로그인을 서버에 맡기기' }).click();
  await expect(line(page)).toBeVisible();
  await group.getByRole('button', { name: '이 기기로 되돌리기' }).click();
  await answerDialogs(page, 'ok');
  await group.getByRole('button', { name: '서버에서 로그인만 지우기' }).click();
  await expect(group).toContainText('저장된 로그인 정보 없음');
  await expect(group.getByRole('status')).toHaveText('서버에 맡긴 로그인을 지웠습니다. 보관한 공지와 과제는 남습니다.');
  expect((await calls(page, 'cybercampus_server_take_back')).at(-1)).toEqual({});
  await expect(page.locator('#cybercampus-server-hint')).toHaveText('학번과 비밀번호를 넣고 서버에 맡기면 이 기기는 eClass에 접속하지 않고 Rhythm 계정의 서버가 대신 가져옵니다.');

  // A login typed here goes to the server without this device asking eClass.
  await group.getByRole('textbox', { name: '사이버캠퍼스 아이디(학번)' }).fill('20990001');
  await group.getByLabel('사이버캠퍼스 비밀번호').fill('typed-secret');
  await answerDialogs(page, 'ok');
  await group.getByRole('button', { name: '서버에 맡기기', exact: true }).click();
  await expect(line(page)).toHaveText('서버가 가져옵니다 · 아직 가져오지 않음');
  expect((await calls(page, 'cybercampus_server_hand_over')).at(-1)).toEqual({ id: '20990001', password: 'typed-secret' });
  await expect(group.getByRole('status')).toHaveText('로그인을 서버에 맡겼습니다. 새로고침을 누르면 서버가 eClass에 로그인해 가져옵니다.');
  // No login was checked here: 되돌리기's check is the backend's own, not a save of this screen.
  expect(await callCount(page, 'cybercampus_save_login')).toBe(0);
});

test('the sidebar\'s 마지막 확인 is the server\'s last fetch on a device whose login is on the server (F2a)', async ({ page }) => {
  const fetched = new Date();
  fetched.setHours(9, 30, 0, 0);
  await mockDesktop(page, { cybercampusId: null, sourceList: [board] });
  await mockDeviceSync(page, { origin: 'https://rhythm.example.com', state: 'on', account: 'minji', lastSuccessAt: new Date().toISOString(), serverCampus: { last_success_at: null } });
  await page.goto('/');
  // Before the server's first fetch: none yet, as this device's own source says.
  await expect(page.locator('.sync-line')).toHaveText('아직 가져온 적 없음');
  // A round heard the server's last fetch: this device never fetches itself, the server did.
  await changeDeviceSync(page, { serverCampus: { last_success_at: fetched.toISOString() } });
  await expect(page.locator('.sync-line')).toHaveText(/^마지막 확인 오늘 /);
  // Back on this device (or logged out): its own source again.
  await changeDeviceSync(page, { serverCampus: null });
  await expect(page.locator('.sync-line')).toHaveText('아직 가져온 적 없음');
});

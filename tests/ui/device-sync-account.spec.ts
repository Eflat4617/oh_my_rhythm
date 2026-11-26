import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, callCount, dialogMessages, mockDesktop, navigate } from './fixture';
import { ACCOUNT_PASSWORD, ACCOUNT_SERVER, changeDeviceSync, deviceSyncState, failDeviceSyncNext, mockDeviceSync, syncAccount, syncDevice, type DeviceSyncFixtureOptions } from './device-sync-fixture';

// 설정 › 기기 동기화 with a Rhythm 계정 (PHASE8-PLAN §2.8, task C34 over B34's commands). Only the IPC
// boundary is mocked (device-sync-fixture.ts): nothing reaches a sync server or a credential store, and
// the passwords are fake. A login is the only way to join (DECISIONS U48: no pairing), so the pane opens
// on these forms; the rest of the pane is device-sync.spec.ts.

// No address is typed: a login goes to the account server the app names (DECISIONS U48).
const ORIGIN = ACCOUNT_SERVER;
const INVITE = 'Q8RT2-MZ4WN';
const NEW_PASSWORD = '새로 정한 긴 비밀번호';
const SENT_ACCOUNT = '켜면 계획·할 일·노트·공지 상태(읽음·저장·관심 표시·휴지통)·직접 넣은 관심사·사이버캠퍼스 과제 목록·열람실 설정·앱 설정이 로그인한 Rhythm 계정의 서버로 갑니다.';
const LOGGED_IN = '로그인했습니다. 합치기를 누르면 이 기기를 로컬 백업한 뒤 이 기기의 자료와 계정의 자료를 합쳐 동기화를 시작합니다. 서버 자료로 시작할 수도 있습니다.';
const LOGIN_FAILED = '아이디나 비밀번호가 맞지 않습니다. 아직 초대 코드로 시작하지 않았거나 운영자가 꺼 둔 계정일 수도 있습니다.';
const DERIVING = '비밀번호에서 열쇠를 만드는 중입니다. 몇 초 걸립니다.';

async function start(page: Page, options: DeviceSyncFixtureOptions = {}) {
  await mockDesktop(page);
  await mockDeviceSync(page, { origin: ORIGIN, ...options });
  await page.goto('/');
}

async function open(page: Page, options: DeviceSyncFixtureOptions = {}) {
  await start(page, options);
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '기기 동기화', exact: true }).click();
  await expect(badge(page)).toBeVisible();
}

const pane = (page: Page) => page.locator('#device-sync-settings');
const stateGroup = (page: Page) => page.getByRole('group', { name: '기기 동기화 상태', exact: true });
const badge = (page: Page) => page.locator('#device-sync-state');
const feedback = (page: Page) => pane(page).locator('.archive-feedback');
const alert = (page: Page) => pane(page).locator('.archive-error');
const button = (page: Page, name: string) => pane(page).getByRole('button', { name, exact: true });
const heading = (page: Page, name: string) => pane(page).getByRole('heading', { level: 3, name, exact: true });
const field = (page: Page, name: string) => pane(page).getByLabel(name, { exact: true });
const wait = (page: Page) => pane(page).locator('.device-sync-wait');
const sidebarLine = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true }).locator('.device-sync-row');
const syncCalls = (page: Page) => page.evaluate(() => (window as any).__fixture.calls.map((call: any) => call.command).filter((command: string) => command.startsWith('device_sync_')));
const lastArgs = (page: Page, command: string) => page.evaluate((command) => (window as any).__fixture.calls.filter((call: any) => call.command === command).at(-1)?.args, command);
const overflow = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
// Whether a text shows anywhere: in the page's markup or in a field's value.
const onScreen = (page: Page, text: string) => page.evaluate((text) => document.documentElement.outerHTML.includes(text)
  || [...document.querySelectorAll('input, textarea')].some((element) => (element as HTMLInputElement).value.includes(text)), text);

// The pane opens on the login: nothing to choose first.
async function chooseAccount(page: Page) {
  await expect(heading(page, 'Rhythm 계정 로그인')).toBeVisible();
}

async function logIn(page: Page, account: string, password: string) {
  await field(page, '아이디').fill(account);
  await field(page, '비밀번호').fill(password);
  await field(page, '기기 이름').fill('연구실 노트북');
  await button(page, '로그인').click();
}

test('while off, the pane opens on the Rhythm 계정 login, with no other way to join and no address, and asks no server', async ({ page }) => {
  await open(page);
  await expect(pane(page).getByRole('group', { name: '연결 방식', exact: true })).toHaveCount(0);
  for (const name of ['내 서버와 짝짓기', '짝짓기', 'Rhythm 계정']) await expect(button(page, name)).toHaveCount(0);
  await expect(page.getByRole('form', { name: '짝짓기', exact: true })).toHaveCount(0);
  const form = page.getByRole('form', { name: 'Rhythm 계정 로그인', exact: true });
  await expect(form).toBeVisible();
  for (const label of ['아이디', '비밀번호', '기기 이름']) await expect(form.getByLabel(label, { exact: true })).toBeVisible();
  for (const label of ['서버 주소', '짝짓기 코드']) await expect(pane(page).getByLabel(label, { exact: true })).toHaveCount(0);
  await expect(field(page, '비밀번호')).toHaveAttribute('type', 'password');
  await expect(field(page, '비밀번호')).toHaveAttribute('autocomplete', 'current-password');
  await expect(field(page, '아이디')).toHaveAttribute('autocomplete', 'username');
  await expect(stateGroup(page)).toContainText('꺼져 있습니다. 로그인한 뒤 합치기를 누르면 켜집니다.');
  await expect(page.getByRole('group', { name: '보내는 것과 보내지 않는 것', exact: true }).locator('p').nth(1)).toHaveText(SENT_ACCOUNT);

  // The device's name stays between 로그인 and 초대 코드로 시작.
  await field(page, '기기 이름').fill('연구실 노트북');
  await button(page, '초대 코드로 시작').click();
  await expect(field(page, '기기 이름')).toHaveValue('연구실 노트북');
  await expect(field(page, '초대 코드')).toBeVisible();
  await expect(field(page, '서버 주소')).toHaveCount(0);
  // Nothing of it reached a server (I1).
  expect([...new Set(await syncCalls(page))]).toEqual(['device_sync_status']);
});

test('a login checks its fields first, shows the wait once, empties the password with each answer and has one sentence for a wrong one', async ({ page }) => {
  await open(page, { accounts: [syncAccount()], deriveMs: 1500 });
  await chooseAccount(page);
  const password = field(page, '비밀번호');

  await button(page, '로그인').click();
  await expect(page.locator('#device-sync-origin-issue')).toHaveCount(0);
  await expect(page.locator('#device-sync-account-issue')).toHaveText('아이디를 입력해 주세요.');
  await expect(page.locator('#device-sync-password-issue')).toHaveText('비밀번호를 입력해 주세요.');
  await expect(page.locator('#device-sync-name-issue')).toHaveText('기기 이름을 입력해 주세요.');
  await expect(field(page, '아이디')).toBeFocused();
  expect(await callCount(page, 'device_sync_account_login')).toBe(0);

  // Pasting is a field's own; 보기 shows the text until the field empties.
  const pasted = await password.evaluate((element) => {
    const event = new Event('paste', { bubbles: true, cancelable: true });
    element.dispatchEvent(event);
    return !event.defaultPrevented;
  });
  expect(pasted).toBe(true);
  await password.fill('틀린 비밀번호입니다');
  await pane(page).getByRole('button', { name: '비밀번호 보기', exact: true }).click();
  await expect(password).toHaveAttribute('type', 'text');
  await expect(pane(page).getByRole('button', { name: '비밀번호 숨기기', exact: true })).toBeVisible();

  // A wrong password: the wait shows while Argon2id runs, a second press sends nothing more.
  await field(page, '아이디').fill(' Minji ');
  await field(page, '기기 이름').fill('연구실 노트북');
  await button(page, '로그인').click();
  await expect(wait(page)).toHaveText(DERIVING);
  await expect(button(page, '로그인하는 중…')).toHaveAttribute('aria-disabled', 'true');
  await button(page, '로그인하는 중…').click({ force: true });
  await expect(alert(page)).toHaveText(LOGIN_FAILED);
  await expect(wait(page)).toHaveCount(0);
  expect(await callCount(page, 'device_sync_account_login')).toBe(1);
  await expect(password).toHaveValue('');
  await expect(password).toHaveAttribute('type', 'password');
  await expect(password).toBeFocused();
  expect(await onScreen(page, '틀린 비밀번호입니다')).toBe(false);

  // A lock has its own words.
  await failDeviceSyncNext(page, 'device_sync_account_login', { code: 'login_locked', message: '로그인에 여러 번 실패해 잠시 막았습니다. 잠시 뒤에 다시 시도해 주세요.', issues: [] });
  await password.fill(ACCOUNT_PASSWORD);
  await button(page, '로그인').click();
  await expect(alert(page)).toHaveText('로그인에 여러 번 실패해 잠시 막았습니다. 잠시 뒤에 다시 시도해 주세요.');
  await expect(password).toHaveValue('');

  // The backend's field check (an 아이디 it cannot take) goes beside its field.
  await field(page, '아이디').fill('민지');
  await password.fill(ACCOUNT_PASSWORD);
  await button(page, '로그인').click();
  await expect(page.locator('#device-sync-account-issue')).toHaveText('아이디는 3~32자의 영문 소문자, 숫자, 점(.), 밑줄(_), 붙임표(-)로 입력해 주세요.');
  await expect(field(page, '아이디')).toBeFocused();

  // The right one: logged in, sync off until 합치기.
  await field(page, '아이디').fill(' Minji ');
  await password.fill(ACCOUNT_PASSWORD);
  await button(page, '로그인').click();
  await expect(feedback(page)).toHaveText('로그인했습니다.');
  await expect(button(page, '합치기')).toBeFocused();
  await expect(badge(page)).toHaveText('꺼짐');
  await expect(page.locator('#device-sync-message')).toHaveText(LOGGED_IN);
  await expect(page.locator('#device-sync-account')).toHaveText('아이디 minji · 이 기기의 이름 연구실 노트북');
  await expect(stateGroup(page)).toContainText(ORIGIN);
  await expect(page.locator('#device-sync-work')).toHaveText('동작 중');
  await expect(page.getByRole('group', { name: '보내는 것과 보내지 않는 것', exact: true }).locator('p').nth(1)).toHaveText(SENT_ACCOUNT);
  for (const title of ['합치기', '계정', '로그아웃']) await expect(heading(page, title)).toBeVisible();
  for (const title of ['연결 방식', '연결 끊기', 'Rhythm 계정 로그인']) await expect(heading(page, title)).toHaveCount(0);
  expect(await onScreen(page, ACCOUNT_PASSWORD)).toBe(false);
  expect(await lastArgs(page, 'device_sync_account_login')).toEqual({ account: ' Minji ', password: ACCOUNT_PASSWORD, name: '연구실 노트북' });
  expect(await deviceSyncState(page)).toMatchObject({ state: 'off', paired: true, login: { name: 'minji', supply: true } });
  expect(await callCount(page, 'device_sync_merge')).toBe(0);
});

test('a server that takes no accounts (a development build\'s stand-in) refuses a login and says so', async ({ page }) => {
  await open(page, { accounts: null });
  await chooseAccount(page);
  await logIn(page, 'minji', ACCOUNT_PASSWORD);
  await expect(alert(page)).toHaveText('이 서버는 Rhythm 계정을 받지 않습니다.');
  await expect(field(page, '비밀번호')).toHaveValue('');
  expect((await deviceSyncState(page)).paired).toBe(false);
});

test('초대 코드로 시작 asks for the new password twice, 10 characters at least, warns of a reset invitation and never shows the code again', async ({ page }) => {
  await open(page, { accounts: [syncAccount({ password: null, invite: INVITE })] });
  await chooseAccount(page);
  await field(page, '아이디').fill('minji');
  await button(page, '초대 코드로 시작').click();
  await expect(heading(page, '초대 코드로 시작')).toBeVisible();
  // 아이디 stays: focus goes to the first empty field.
  await expect(field(page, '초대 코드')).toBeFocused();
  await expect(field(page, '새 비밀번호')).toHaveAttribute('autocomplete', 'new-password');
  await expect(page.locator('#device-sync-password-rule')).toHaveText('10자 이상');
  const note = page.locator('#device-sync-redeem-note');
  await expect(note).toContainText('잊으면 운영자에게 재설정 초대 코드를 받아야 하고, 로그인된 기기가 하나도 없을 때 받으면 서버에 맡긴 사이버캠퍼스 로그인을 다시 넣어야 합니다.');
  await expect(note).toContainText('여기에서 넣으면 계정 열쇠가 새로 만들어져 서버에 맡긴 사이버캠퍼스 로그인이 지워지고, 다른 기기는 모두 로그아웃됩니다.');

  await field(page, '기기 이름').fill('연구실 노트북');
  await button(page, '초대 코드로 시작').click();
  await expect(page.locator('#device-sync-code-issue')).toHaveText('초대 코드를 입력해 주세요.');
  await expect(page.locator('#device-sync-password-issue')).toHaveText('새 비밀번호를 입력해 주세요.');
  await field(page, '초대 코드').fill(INVITE);
  await field(page, '새 비밀번호').fill('짧은 비밀번호');
  await button(page, '초대 코드로 시작').click();
  await expect(page.locator('#device-sync-password-issue')).toHaveText('새 비밀번호는 10자 이상으로 정해 주세요.');
  await expect(field(page, '새 비밀번호')).toBeFocused();
  // Counted composed, as the backend derives (F2a): seven syllables typed as 19 jamo are still seven.
  await field(page, '새 비밀번호').fill('가을저녁강변길'.normalize('NFD'));
  await button(page, '초대 코드로 시작').click();
  await expect(page.locator('#device-sync-password-issue')).toHaveText('새 비밀번호는 10자 이상으로 정해 주세요.');
  await field(page, '새 비밀번호').fill(NEW_PASSWORD);
  await field(page, '새 비밀번호 확인').fill(`${NEW_PASSWORD}!`);
  await button(page, '초대 코드로 시작').click();
  await expect(page.locator('#device-sync-confirm-issue')).toHaveText('두 번 입력한 새 비밀번호가 다릅니다. 같은 비밀번호를 다시 입력해 주세요.');
  await expect(field(page, '새 비밀번호 확인')).toBeFocused();
  // Nothing was sent, and the screen's refusals keep what was typed.
  expect(await callCount(page, 'device_sync_account_redeem')).toBe(0);
  await expect(field(page, '초대 코드')).toHaveValue(INVITE);

  // A wrong code: it leaves the field as it is sent, and both passwords go with the answer.
  await field(page, '초대 코드').fill('Q8RT2-MZ4WX');
  await field(page, '새 비밀번호 확인').fill(NEW_PASSWORD);
  await button(page, '초대 코드로 시작').click();
  await expect(alert(page)).toHaveText('초대 코드가 맞지 않거나, 이미 썼거나, 7일이 지났습니다. 아이디와 초대 코드를 확인해 주세요.');
  await expect(field(page, '초대 코드')).toHaveValue('');
  await expect(field(page, '초대 코드')).toBeFocused();
  for (const label of ['새 비밀번호', '새 비밀번호 확인']) await expect(field(page, label)).toHaveValue('');

  await field(page, '초대 코드').fill(INVITE.toLowerCase());
  await field(page, '새 비밀번호').fill(NEW_PASSWORD);
  await field(page, '새 비밀번호 확인').fill(NEW_PASSWORD);
  await button(page, '초대 코드로 시작').click();
  await expect(feedback(page)).toHaveText('초대 코드로 계정을 시작했습니다.');
  await expect(button(page, '합치기')).toBeFocused();
  await expect(page.locator('#device-sync-account')).toContainText('아이디 minji');
  expect(await lastArgs(page, 'device_sync_account_redeem')).toEqual({ account: 'minji', code: INVITE.toLowerCase(), password: NEW_PASSWORD, name: '연구실 노트북' });
  expect(await onScreen(page, NEW_PASSWORD)).toBe(false);
  expect(await onScreen(page, INVITE)).toBe(false);
  expect((await deviceSyncState(page)).accounts?.[0]).toMatchObject({ name: 'minji', password: NEW_PASSWORD, invite: null });

  // 합치기 then turns sync on as it does after pairing.
  await answerDialogs(page, 'ok');
  await button(page, '합치기').click();
  await expect(badge(page)).toHaveText('켜짐');
  await expect(heading(page, '계정')).toBeVisible();
});

test("a logged-in device shows its account, the core's key and a cut that counts on, in the pane and the sidebar", async ({ page }) => {
  await page.clock.install({ time: new Date('2026-11-24T01:00:00.000Z') });
  await open(page, { state: 'on', account: 'minji', lastSuccessAt: '2026-11-24T00:52:00.000Z', devices: [syncDevice()] });
  await expect(page.locator('#device-sync-account')).toHaveText('아이디 minji · 이 기기의 이름 연구실 노트북');
  const cut = page.locator('#device-sync-cut');
  await expect(cut).toHaveText('동기화가 끊겼습니다 · 마지막 동기화 8분 전');
  await expect(cut).toHaveClass(/error-text/);
  await expect(sidebarLine(page)).toHaveText('기기 동기화 · 끊김');
  await page.clock.fastForward('03:00');
  await expect(cut).toHaveText('동기화가 끊겼습니다 · 마지막 동기화 11분 전');
  // A round that goes through ends it.
  await button(page, '지금 동기화').click();
  await expect(cut).toHaveCount(0);
  await expect(sidebarLine(page)).toHaveCount(0);

  const work = page.locator('#device-sync-work');
  const detail = page.locator('#device-sync-work-detail');
  await expect(work).toHaveText('동작 중');
  await changeDeviceSync(page, { serverKey: 'needed' });
  await expect(work).toHaveText('열쇠를 기다리는 중');
  await expect(detail).toHaveText('이 기기가 곧 열쇠를 보냅니다.');
  await changeDeviceSync(page, { state: 'paused' });
  await expect(detail).toHaveText('로그인한 기기가 동기화하면 열쇠를 보내 이어집니다.');
  await changeDeviceSync(page, { state: 'on', offline: true, problem: 'offline' });
  await expect(work).toHaveText('서버에 닿지 않음');
  await changeDeviceSync(page, { offline: false, problem: null, keyRefused: true });
  await expect(work).toHaveText('열쇠가 맞지 않음');
  await expect(detail).toHaveClass(/error-text/);
  await changeDeviceSync(page, { keyRefused: false, serverKey: null });
  await expect(work).toHaveCount(0);

  // Devices join by logging in: no pairing code, but where and how to log in.
  await expect(button(page, '새 기기 연결')).toHaveCount(0);
  await expect(page.locator('#device-sync-new-login')).toHaveText('다른 기기에서 설정 › 기기 동기화를 열고 아이디 minji와 비밀번호로 로그인합니다.');
  await button(page, '기기 목록 보기').click();
  await expect(page.locator('#device-sync-devices > li')).toHaveCount(2);
  await expect(page.locator('#device-sync-devices > li').first()).toContainText('로그인한 날');
  await answerDialogs(page, 'cancel');
  await page.getByRole('button', { name: '집 데스크톱 연결 끊기', exact: true }).click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toContain('다시 쓰려면 다시 로그인해야 합니다.');
});

test('a device whose credential store cannot say its login now shows nothing of the account but 로그아웃', async ({ page }) => {
  // runner.rs: the status names an account only from the login it read (a locked Secret Service reads none).
  await page.clock.install({ time: new Date('2026-11-24T01:00:00.000Z') });
  await open(page, { state: 'on', account: null, lastSuccessAt: '2026-11-24T00:40:00.000Z' });
  await expect(stateGroup(page)).toContainText('이 기기의 이름 연구실 노트북');
  for (const selector of ['#device-sync-account', '#device-sync-work', '#device-sync-cut', '#device-sync-new-login']) await expect(page.locator(selector)).toHaveCount(0);
  await expect(heading(page, '계정')).toHaveCount(0);
  await expect(heading(page, '로그아웃')).toBeVisible();
  await expect(heading(page, '연결 끊기')).toHaveCount(0);
  await expect(sidebarLine(page)).toHaveCount(0);
  expect(await page.evaluate(() => (window as any).__fixture.calls.some((call: any) => call.command.startsWith('device_sync_account_')))).toBe(false);
});

test('비밀번호 바꾸기 opens under its row, keeps a wrong current password beside its field and changes nothing else', async ({ page }) => {
  await open(page, { state: 'on', account: 'minji', lastSuccessAt: new Date().toISOString(), deriveMs: 400 });
  const opener = button(page, '비밀번호 바꾸기');
  await opener.click();
  await expect(opener).toHaveAttribute('aria-expanded', 'true');
  const form = page.getByRole('form', { name: '비밀번호 바꾸기', exact: true });
  await expect(form).toBeVisible();
  await expect(field(page, '지금 비밀번호')).toBeFocused();
  // Escape closes it as 취소 does; nothing was sent.
  await page.keyboard.press('Escape');
  await expect(form).toHaveCount(0);
  await expect(opener).toBeFocused();
  await opener.click();

  await form.getByRole('button', { name: '바꾸기', exact: true }).click();
  await expect(page.locator('#device-sync-current-issue')).toHaveText('지금 비밀번호를 입력해 주세요.');
  await expect(page.locator('#device-sync-password-issue')).toHaveText('새 비밀번호를 입력해 주세요.');
  await field(page, '지금 비밀번호').fill(ACCOUNT_PASSWORD);
  await field(page, '새 비밀번호').fill(ACCOUNT_PASSWORD);
  await field(page, '새 비밀번호 확인').fill(ACCOUNT_PASSWORD);
  await form.getByRole('button', { name: '바꾸기', exact: true }).click();
  await expect(page.locator('#device-sync-password-issue')).toHaveText('새 비밀번호가 지금 비밀번호와 같습니다.');
  expect(await callCount(page, 'device_sync_account_change_password')).toBe(0);

  await field(page, '지금 비밀번호').fill('기억이 틀린 비밀번호');
  await field(page, '새 비밀번호').fill(NEW_PASSWORD);
  await field(page, '새 비밀번호 확인').fill(NEW_PASSWORD);
  await form.getByRole('button', { name: '바꾸기', exact: true }).click();
  await expect(wait(page)).toHaveText(DERIVING);
  await expect(page.locator('#device-sync-current-issue')).toHaveText('지금 비밀번호가 맞지 않습니다.');
  await expect(field(page, '지금 비밀번호')).toBeFocused();
  for (const label of ['지금 비밀번호', '새 비밀번호', '새 비밀번호 확인']) await expect(field(page, label)).toHaveValue('');

  await field(page, '지금 비밀번호').fill(ACCOUNT_PASSWORD);
  await field(page, '새 비밀번호').fill(NEW_PASSWORD);
  await field(page, '새 비밀번호 확인').fill(NEW_PASSWORD);
  await form.getByRole('button', { name: '바꾸기', exact: true }).click();
  await expect(feedback(page)).toHaveText('비밀번호를 바꿨습니다. 다른 기기는 로그인한 채로 남고, 다음에 로그인할 때 새 비밀번호를 씁니다.');
  await expect(form).toHaveCount(0);
  await expect(opener).toBeFocused();
  expect(await lastArgs(page, 'device_sync_account_change_password')).toEqual({ current: ACCOUNT_PASSWORD, password: NEW_PASSWORD });
  expect(await onScreen(page, NEW_PASSWORD)).toBe(false);
  const state = await deviceSyncState(page);
  expect(state.accounts?.[0].password).toBe(NEW_PASSWORD);
  expect(state).toMatchObject({ state: 'on', login: { name: 'minji', supply: true } });
});

test('a reset invitation taken on this logged-in device keeps the key and the other devices, and the key button flips in place', async ({ page }) => {
  await open(page, { state: 'on', account: 'minji', accounts: [syncAccount({ invite: INVITE })], lastSuccessAt: new Date().toISOString(), devices: [syncDevice()] });
  const opener = button(page, '재설정 초대 코드 넣기');
  await opener.click();
  const form = page.getByRole('form', { name: '재설정 초대 코드 넣기', exact: true });
  await expect(field(page, '초대 코드')).toBeFocused();
  await field(page, '초대 코드').fill(INVITE);
  await field(page, '새 비밀번호').fill(NEW_PASSWORD);
  await field(page, '새 비밀번호 확인').fill(NEW_PASSWORD);
  await form.getByRole('button', { name: '새 비밀번호 정하기', exact: true }).click();
  await expect(feedback(page)).toHaveText('새 비밀번호를 정했습니다. 이 기기의 계정 열쇠를 그대로 써서, 서버에 맡긴 것과 다른 기기의 로그인이 남아 있습니다.');
  await expect(opener).toBeFocused();
  expect(await lastArgs(page, 'device_sync_account_redeem')).toEqual({ account: 'minji', code: INVITE, password: NEW_PASSWORD, name: '연구실 노트북' });
  const state = await deviceSyncState(page);
  expect(state.devices.find((device) => device.name === '집 데스크톱')?.revoked_at).toBeNull();
  expect(state).toMatchObject({ state: 'on', login: { name: 'minji' } });

  // 서버에서 열쇠 지우기 asks first; then the same button sends it again.
  const key = page.locator('#device-sync-key');
  await answerDialogs(page, 'cancel', 'ok');
  await key.click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toContain('서버가 메모리에 둔 계정 열쇠를 지웁니다.');
  // The server keeps it forgotten for the whole account (K3): no other device sends it back either.
  expect((await dialogMessages(page))[0]).toContain('로그인한 다른 기기도 그때까지 열쇠를 보내지 않습니다.');
  expect(await callCount(page, 'device_sync_account_forget_key')).toBe(0);
  await key.click();
  await expect(feedback(page)).toHaveText('서버에서 계정 열쇠를 지웠습니다. 이 계정의 기기에서 열쇠 보내기를 누를 때까지 아무 기기도 열쇠를 보내지 않습니다.');
  await expect(key).toHaveText('열쇠 보내기');
  await expect(key).toBeFocused();
  await expect(page.locator('#device-sync-work')).toHaveText('열쇠를 지움');
  await expect(page.locator('#device-sync-work-detail')).toHaveText('이 계정의 기기에서 서버의 계정 열쇠를 지웠습니다. 어느 기기에서든 열쇠 보내기를 누르면 이어집니다.');
  // A round does not send it back.
  await button(page, '지금 동기화').click();
  await expect(page.locator('#device-sync-work')).toHaveText('열쇠를 지움');
  await key.click();
  await expect(feedback(page)).toHaveText('서버에 계정 열쇠를 보냈습니다. 동기화하는 동안 서버가 열쇠를 잃으면 이 기기가 다시 보냅니다.');
  await expect(key).toHaveText('서버에서 열쇠 지우기');
  await expect(key).toBeFocused();
  await expect(page.locator('#device-sync-work')).toHaveText('동작 중');

  // A key another device replaced: refused, said in the pane.
  await answerDialogs(page, 'ok');
  await key.click();
  await expect(key).toHaveText('열쇠 보내기');
  await changeDeviceSync(page, { keyRefused: true });
  await key.click();
  await expect(alert(page)).toHaveText('이 기기의 계정 열쇠가 서버의 것과 다릅니다. 로그아웃한 뒤 다시 로그인해 주세요.');
  await expect(page.locator('#device-sync-work')).toHaveText('열쇠가 맞지 않음');
});

test('로그아웃 leaves with the token and the key, and the login waits with its 아이디 filled in', async ({ page }) => {
  await open(page, { state: 'on', account: 'minji', lastSuccessAt: new Date().toISOString() });
  await expect(button(page, '이 기기 연결 끊기')).toHaveCount(0);
  await answerDialogs(page, 'ok');
  await button(page, '로그아웃').click();
  await expect.poll(() => dialogMessages(page)).toHaveLength(1);
  expect((await dialogMessages(page))[0]).toContain('이 기기에서 로그아웃합니다.');
  await expect(feedback(page)).toHaveText('로그아웃했습니다. 이 기기와 서버의 자료는 그대로 남아 있고, 다시 로그인해 합치면 로그아웃하기 전에 맞춘 상태에서 이어 합칩니다.');
  await expect(field(page, '서버 주소')).toHaveCount(0);
  await expect(field(page, '아이디')).toHaveValue('minji');
  await expect(field(page, '비밀번호')).toBeFocused();
  expect(await deviceSyncState(page)).toMatchObject({ paired: false, login: null });

  await field(page, '비밀번호').fill(ACCOUNT_PASSWORD);
  await field(page, '기기 이름').fill('연구실 노트북');
  await button(page, '로그인').click();
  await expect(feedback(page)).toHaveText('로그인했습니다.');
  await expect(button(page, '합치기')).toBeFocused();
});

test('a revoked account device offers only 로그아웃', async ({ page }) => {
  await open(page, { state: 'revoked', account: 'minji' });
  await expect(page.locator('#device-sync-message')).toHaveText('이 기기의 로그인이 끊겼습니다. 다시 쓰려면 로그아웃한 뒤 다시 로그인해 주세요.');
  for (const title of ['계정', '기기']) await expect(heading(page, title)).toHaveCount(0);
  await expect(page.locator('#device-sync-work')).toHaveCount(0);
  await expect(button(page, '로그아웃')).toBeVisible();
});

test('the account forms fit a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 800 });
  await open(page, { accounts: [syncAccount({ invite: INVITE })] });
  await chooseAccount(page);
  expect(await overflow(page)).toBe(false);
  await button(page, '초대 코드로 시작').click();
  await expect(field(page, '새 비밀번호 확인')).toBeVisible();
  expect(await overflow(page)).toBe(false);
  await button(page, '아이디와 비밀번호로 로그인').click();
  await logIn(page, 'minji', ACCOUNT_PASSWORD);
  await expect(button(page, '합치기')).toBeFocused();
  await button(page, '비밀번호 바꾸기').click();
  await expect(field(page, '새 비밀번호 확인')).toBeVisible();
  expect(await overflow(page)).toBe(false);
  // The password field and its 보기 share the row's width under the label.
  const [input, show] = [(await field(page, '새 비밀번호').boundingBox())!, (await pane(page).getByRole('button', { name: '새 비밀번호 보기', exact: true }).boundingBox())!];
  expect(Math.abs(input.y + input.height / 2 - (show.y + show.height / 2))).toBeLessThan(4);
  expect(show.x).toBeGreaterThan(input.x + input.width - 1);
});

test('another device\'s 서버에서 열쇠 지우기 shows here at once, and 열쇠 보내기 sends it again (F2a)', async ({ page }) => {
  await open(page, { state: 'on', account: 'minji', lastSuccessAt: new Date().toISOString() });
  const key = page.locator('#device-sync-key');
  const work = page.locator('#device-sync-work');
  await expect(key).toHaveText('서버에서 열쇠 지우기');
  await expect(work).toHaveText('동작 중');
  // What the events listener hears: the account asked the server to forget the key.
  await changeDeviceSync(page, { serverKey: 'needed', keyForgotten: true });
  await expect(work).toHaveText('열쇠를 지움');
  await expect(page.locator('#device-sync-work-detail')).toHaveText('이 계정의 기기에서 서버의 계정 열쇠를 지웠습니다. 어느 기기에서든 열쇠 보내기를 누르면 이어집니다.');
  // This device still sends the key, but nobody does until one presses 열쇠 보내기: it shows here too.
  expect((await deviceSyncState(page)).login).toMatchObject({ supply: true });
  await expect(key).toHaveText('열쇠 보내기');
  await expect(page.locator('#device-sync-key-detail')).toHaveText('이 계정의 기기에서 서버의 계정 열쇠를 지워, 아무 기기도 열쇠를 보내지 않습니다. 누르면 지금 보내고, 동기화하는 동안 서버가 열쇠를 잃으면 다시 보냅니다.');
  await key.click();
  await expect(feedback(page)).toHaveText('서버에 계정 열쇠를 보냈습니다. 동기화하는 동안 서버가 열쇠를 잃으면 이 기기가 다시 보냅니다.');
  expect(await callCount(page, 'device_sync_account_forget_key')).toBe(0);
  expect(await callCount(page, 'device_sync_account_supply_key')).toBe(1);
  await expect(key).toHaveText('서버에서 열쇠 지우기');
  await expect(work).toHaveText('동작 중');
});

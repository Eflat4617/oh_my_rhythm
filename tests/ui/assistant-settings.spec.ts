import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, callCount, dialogMessages, mockDesktop, navigate, openSettings } from './fixture';
import { mockPlanner } from './planner-fixture';
import { assistantState, changeAssistant, failAssistantNext, mockAssistant, type AssistantFixtureOptions } from './assistant-fixture';

// 설정 › AI 도우미 (AssistantSettings.svelte, AssistantConsentDialog.svelte).
// Only the IPC boundary is mocked (assistant-fixture.ts): nothing here reaches
// a provider or a credential store.

const DEEPSEEK = 'https://api.deepseek.com';
const KEY = 'sk-test-0123456789abcdefSECRET';

async function open(page: Page, options: AssistantFixtureOptions = {}, planner = true) {
  await mockDesktop(page, { extensions: { planner } });
  await mockPlanner(page);
  await mockAssistant(page, options);
  await page.goto('/');
  await openPane(page);
}

async function openPane(page: Page) {
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: 'AI 도우미', exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: '연결', exact: true })).toBeVisible();
}

const pane = (page: Page) => page.locator('#assistant-settings');
const stateRow = (page: Page) => page.getByRole('group', { name: 'AI 도우미 상태', exact: true });
const keyRow = (page: Page) => page.getByRole('group', { name: 'API 키', exact: true });
const consentRow = (page: Page) => page.getByRole('group', { name: '동의', exact: true });
const feedback = (page: Page) => pane(page).locator('.archive-feedback');
// The group is named API 키 too: look inside it.
const keyField = (page: Page) => keyRow(page).getByLabel('API 키', { exact: true });
const consentDialog = (page: Page) => page.getByRole('dialog', { name: 'AI에 보내는 내용', exact: true });

test('AI 도우미 shows its pane after 계획 only while it is on, with DeepSeek prefilled and the model left to the user', async ({ page }) => {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page);
  await mockAssistant(page, { enabled: false });
  await page.goto('/');
  const panes = page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button');
  await openSettings(page, '확장 기능');
  await expect(panes.getByText('AI 도우미', { exact: true })).toHaveCount(0);

  await page.getByRole('switch', { name: 'AI 도우미 사용 설정', exact: true }).click();
  await expect(panes).toHaveText(['확장 기능', '일반', '계획', 'AI 도우미', '게시판', '사이버캠퍼스', '개인화', 'AI', '알림·백그라운드', '기기 동기화', '데이터 및 정보']);
  await panes.getByText('AI 도우미', { exact: true }).click();
  await expect(page.getByRole('heading', { level: 2, name: 'AI 도우미', exact: true })).toBeVisible();
  await expect(page.getByLabel('주소', { exact: true })).toHaveValue(DEEPSEEK);
  await expect(page.getByLabel('모델', { exact: true })).toHaveValue('');
  await expect(stateRow(page)).toContainText('꺼짐');
  await expect(stateRow(page)).toContainText('모델 이름을 저장해야 합니다.');
  await expect(page.getByLabel('입력 단가', { exact: true })).toHaveValue('0.15');
  await expect(page.getByLabel('하루 예산', { exact: true })).toHaveValue('0.2');
  await expect(page.getByLabel('한 달 예산', { exact: true })).toHaveValue('5');
  await expect(page.getByRole('form', { name: '예산', exact: true })).toContainText('기본값');
  await expect(consentRow(page)).toContainText('아직 동의하지 않음');
  // Nothing is asked of the provider just by opening the pane.
  expect(await callCount(page, 'assistant_status')).toBe(1);

  await page.getByLabel('모델', { exact: true }).fill('  deepseek-chat ');
  await page.getByRole('button', { name: '저장', exact: true }).first().click();
  await expect(feedback(page)).toHaveText('주소와 모델, 단가를 저장했습니다.');
  await expect(page.getByLabel('모델', { exact: true })).toHaveValue('deepseek-chat');
  await expect(stateRow(page)).toContainText('API 키를 저장해야 합니다.');
  expect((await assistantState(page)).model).toBe('deepseek-chat');

  // Turning it off hides the pane again; Settings falls back to 확장 기능.
  await panes.getByText('확장 기능', { exact: true }).click();
  await page.getByRole('switch', { name: 'AI 도우미 사용 설정', exact: true }).click();
  await expect(panes.getByText('AI 도우미', { exact: true })).toHaveCount(0);
});

test('추론 강도 is not sent until picked, and is saved with the model when it is', async ({ page }) => {
  await open(page, { model: 'deepseek-v4.1-flash' });
  const effort = page.getByLabel('추론 강도', { exact: true });
  const save = page.getByRole('button', { name: '저장', exact: true }).first();
  const lastSaved = async () => page.evaluate(() => (window as any).__fixture.calls.filter((call: any) => call.command === 'assistant_save_settings').at(-1)?.args.settings);
  await expect(effort).toHaveValue('');
  await expect(effort.locator('option')).toHaveText(['보내지 않음', '낮음 (low)', '보통 (medium)', '높음 (high)']);
  await expect(save).toHaveAttribute('aria-disabled', 'true');
  // It sits in 연결, right after the model.
  await expect(page.getByRole('form', { name: '연결', exact: true }).locator('.settings-row .row-label')).toHaveText(['주소', '모델', '추론 강도', '입력 단가', '출력 단가', '캐시 입력 단가']);

  await effort.selectOption('medium');
  await expect(save).toHaveAttribute('aria-disabled', 'false');
  await save.click();
  await expect(feedback(page)).toHaveText('주소와 모델, 단가를 저장했습니다.');
  expect(await lastSaved()).toEqual({ base_url: DEEPSEEK, model: 'deepseek-v4.1-flash', reasoning_effort: 'medium', input_usd_per_m: 0.15, output_usd_per_m: 0.6, cached_input_usd_per_m: 0.003 });
  expect((await assistantState(page)).reasoning_effort).toBe('medium');
  await expect(effort).toHaveValue('medium');
  await expect(save).toHaveAttribute('aria-disabled', 'true');

  // Read back when the pane opens again.
  await navigate(page, '오늘');
  await openPane(page);
  await expect(effort).toHaveValue('medium');

  // 보내지 않음 again sends null: the request carries no reasoning_effort.
  await effort.selectOption('');
  await save.click();
  await expect(feedback(page)).toHaveText('주소와 모델, 단가를 저장했습니다.');
  expect((await lastSaved()).reasoning_effort).toBeNull();
  expect((await assistantState(page)).reasoning_effort).toBeNull();
  expect(await callCount(page, 'assistant_save_settings')).toBe(2);
});

test('a refused 추론 강도 is named at its field and the choice stays', async ({ page }) => {
  await open(page, { model: 'deepseek-v4.1-flash' });
  const effort = page.getByLabel('추론 강도', { exact: true });
  await failAssistantNext(page, 'assistant_save_settings', { code: 'validation_failed', message: '추론 강도는 목록에 있는 값으로 골라 주세요.', issues: [{ path: 'reasoning_effort', message: '추론 강도는 목록에 있는 값으로 골라 주세요.' }] });
  await effort.selectOption('high');
  await page.getByRole('button', { name: '저장', exact: true }).first().click();
  await expect(page.locator('#assistant-reasoning_effort-issue')).toHaveText('추론 강도는 목록에 있는 값으로 골라 주세요.');
  await expect(effort).toHaveAttribute('aria-invalid', 'true');
  await expect(effort).toHaveAttribute('aria-describedby', 'assistant-reasoning_effort-issue');
  await expect(effort).toHaveValue('high');
  expect((await assistantState(page)).reasoning_effort).toBeNull();
});

test('a key goes to the credential store and never shows again, saved or refused', async ({ page }) => {
  await open(page, { model: 'deepseek-chat' });
  await expect(keyRow(page)).toContainText('저장 안 됨');
  await expect(keyField(page)).toHaveAttribute('type', 'password');

  // A refused key leaves the field too.
  await keyField(page).fill('sk test with spaces');
  await keyField(page).press('Enter');
  await expect(keyRow(page).getByRole('alert')).toHaveText('API 키는 공백 없이 영문, 숫자와 기호로 512자 이내여야 합니다.');
  await expect(keyField(page)).toHaveValue('');

  await keyField(page).fill(KEY);
  await keyRow(page).getByRole('button', { name: '저장', exact: true }).click();
  await expect(feedback(page)).toHaveText('API 키를 운영체제 보안 저장소에 저장했습니다.');
  await expect(keyField(page)).toHaveValue('');
  await expect(keyRow(page)).toContainText('저장됨 · api.deepseek.com에만 보냅니다');
  await expect(keyField(page)).toHaveAttribute('placeholder', '새 키로 바꾸기');
  await expect(keyRow(page).getByRole('button', { name: '바꾸기', exact: true })).toBeFocused();
  expect((await page.evaluate(() => (window as any).__fixture.calls.filter((call: any) => call.command === 'assistant_save_key').map((call: any) => call.args.key)))).toEqual(['sk test with spaces', KEY]);
  expect((await assistantState(page)).keys).toEqual([DEEPSEEK]);
  // Neither the page nor any value of a field holds it.
  expect(await page.content()).not.toContain('SECRET');
  expect(await page.evaluate(() => [...document.querySelectorAll('input')].some((input) => input.value.includes('SECRET')))).toBe(false);
  await expect(stateRow(page)).toContainText('보내는 내용에 동의해야 합니다.');

  // Opened again, the pane only knows that a key is saved.
  await navigate(page, '오늘');
  await openPane(page);
  await expect(keyRow(page)).toContainText('저장됨');
  expect(await page.content()).not.toContain('SECRET');

  await keyRow(page).getByRole('button', { name: 'API 키 지우기', exact: true }).click();
  await expect(feedback(page)).toHaveText('API 키를 지웠습니다.');
  await expect(keyRow(page)).toContainText('저장 안 됨');
  await expect(keyField(page)).toBeFocused();
  expect((await assistantState(page)).keys).toEqual([]);
});

test('AI stays off until consent, and the dialog names the host and what is and is not sent', async ({ page }) => {
  await open(page, { model: 'deepseek-chat', keys: [DEEPSEEK] });
  await expect(stateRow(page)).toContainText('꺼짐');
  await expect(stateRow(page)).toContainText('보내는 내용에 동의해야 합니다.');

  const ask = consentRow(page).getByRole('button', { name: '내용 보고 동의', exact: true });
  await ask.click();
  const dialog = consentDialog(page);
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole('heading', { name: 'AI에 보내는 내용', exact: true })).toBeFocused();
  await expect(dialog.getByRole('definition').first()).toContainText('api.deepseek.com');
  await expect(dialog).toContainText(`${DEEPSEEK}/chat/completions`);
  await expect(dialog.getByRole('list', { name: '보내는 것', exact: true }).getByRole('listitem')).toHaveText([
    '계획 세우기에 적은 내용(제목, 마감, 설명, 질문에 한 답)과 나눌 단계를 만드는 데 필요한 정보',
    '‘AI에 보내기 허용’을 켜고 그 목표에 연결한 노트의 관련 부분(노트 10개, 6KB까지)',
    '말로 적기에 적은 글과 오늘 날짜, 요일, 시각, 시간대',
    '공지로 계획 세우기를 누른 공개 공지의 제목과 본문(가린 뒤, 16KB까지), Rhythm이 그 공지에서 찾은 날짜와 오늘 날짜',
  ]);
  const unsent = dialog.getByRole('list', { name: '보내지 않는 것', exact: true });
  await expect(unsent).toContainText('가용 시간, 약속, 다른 할 일 같은 일정 정보');
  await expect(unsent).toContainText('이메일, 전화번호, 주민등록번호, API 키처럼 보이는 값');
  await expect(unsent).toContainText('사이버캠퍼스 강의 공지');
  await expect(dialog).toContainText('하루 $0.20, 한 달 $5.00(추정 비용)');

  // Closing records nothing: Escape and 취소 both.
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(ask).toBeFocused();
  await ask.click();
  await consentDialog(page).getByRole('button', { name: '취소', exact: true }).click();
  await expect(consentDialog(page)).toHaveCount(0);
  expect(await callCount(page, 'assistant_set_consent')).toBe(0);
  await expect(stateRow(page)).toContainText('꺼짐');

  await ask.click();
  await consentDialog(page).getByRole('button', { name: 'api.deepseek.com에 보내는 것에 동의', exact: true }).click();
  await expect(consentDialog(page)).toHaveCount(0);
  await expect(feedback(page)).toHaveText('api.deepseek.com에 보내는 것에 동의했습니다.');
  await expect(stateRow(page)).toContainText('켜짐');
  await expect(stateRow(page)).toContainText('버튼을 누를 때만 보냅니다 · 받는 곳 api.deepseek.com');
  await expect(consentRow(page)).toContainText('api.deepseek.com에 보내는 것에 동의함');
  const revoke = consentRow(page).getByRole('button', { name: '동의 철회', exact: true });
  await expect(revoke).toBeFocused();
  expect((await assistantState(page)).consent).toMatchObject({ granted: true, host: 'api.deepseek.com' });

  await revoke.click();
  await expect(feedback(page)).toHaveText('동의를 철회했습니다. AI를 부르지 않습니다.');
  await expect(stateRow(page)).toContainText('꺼짐');
  await expect(consentRow(page)).toContainText('동의를 철회함');
  await expect(ask).toBeFocused();
  expect((await assistantState(page)).consent).toMatchObject({ granted: false, host: 'api.deepseek.com' });
});

test('a new address deletes the saved key after asking, and needs its own consent', async ({ page }) => {
  await open(page, { model: 'deepseek-chat', keys: [DEEPSEEK], consent: { granted: true, host: 'api.deepseek.com' } });
  await expect(stateRow(page)).toContainText('켜짐');
  const address = page.getByLabel('주소', { exact: true });
  const save = page.getByRole('button', { name: '저장', exact: true }).first();

  // A refused address deletes nothing and asks nothing.
  await address.fill('http://gateway.example/v1');
  await expect(keyRow(page)).toContainText('바꾼 주소를 먼저 저장해 주세요.');
  await expect(keyField(page)).toBeDisabled();
  await expect(consentRow(page).getByRole('button')).toBeDisabled();
  await save.click();
  await expect(pane(page).getByText('주소는 https://로 시작해야 합니다.', { exact: true })).toBeVisible();
  await expect(address).toHaveAttribute('aria-invalid', 'true');
  expect(await dialogMessages(page)).toEqual([]);
  expect((await assistantState(page)).keys).toEqual([DEEPSEEK]);

  // Declining keeps everything, including the edit.
  await address.fill('https://gateway.example/v1/');
  await answerDialogs(page, 'cancel');
  await save.click();
  await expect.poll(() => dialogMessages(page)).toEqual(['주소를 바꾸면 이 기기에 저장한 api.deepseek.com의 API 키를 지웁니다. 새 주소의 키를 다시 넣어야 합니다. 계속할까요?']);
  // Only the refused http address reached the backend.
  expect(await callCount(page, 'assistant_save_settings')).toBe(1);
  await expect(address).toHaveValue('https://gateway.example/v1/');
  await expect(address).toHaveAttribute('aria-invalid', 'false');

  await answerDialogs(page, 'ok');
  await save.click();
  await expect(feedback(page)).toHaveText('주소와 모델, 단가를 저장했습니다. 이전 주소의 API 키를 지웠습니다. 새 주소로 보내려면 다시 동의해 주세요.');
  await expect(address).toHaveValue('https://gateway.example/v1');
  await expect(keyRow(page)).toContainText('저장 안 됨');
  await expect(consentRow(page)).toContainText('다른 곳(api.deepseek.com)에 한 동의입니다. gateway.example에는 다시 동의해야 합니다.');
  await expect(stateRow(page)).toContainText('API 키를 저장해야 합니다.');
  expect((await assistantState(page)).keys).toEqual([]);

  // Clearing the address asks too, once a key is saved for it.
  await keyField(page).fill(KEY);
  await keyField(page).press('Enter');
  await expect(keyRow(page)).toContainText('저장됨 · gateway.example에만 보냅니다');
  await address.fill('');
  await answerDialogs(page, 'ok');
  await save.click();
  await expect(feedback(page)).toHaveText('주소를 지웠습니다. 이전 주소의 API 키를 지웠습니다.');
  expect((await dialogMessages(page)).at(-1)).toBe('주소를 지우면 이 기기에 저장한 gateway.example의 API 키도 지웁니다. 계속할까요?');
  await expect(keyRow(page)).toContainText('먼저 주소를 저장해 주세요.');
  await expect(stateRow(page)).toContainText('주소를 저장해야 합니다.');
  expect(await assistantState(page)).toMatchObject({ base_url: null, keys: [] });
});

test('consent refused for a host that changed meanwhile reads the address again', async ({ page }) => {
  await open(page, { model: 'deepseek-chat', keys: [DEEPSEEK] });
  await consentRow(page).getByRole('button', { name: '내용 보고 동의', exact: true }).click();
  await expect(consentDialog(page)).toBeVisible();
  await changeAssistant(page, { base_url: 'https://other.example' });
  await consentDialog(page).getByRole('button', { name: 'api.deepseek.com에 보내는 것에 동의', exact: true }).click();
  await expect(consentDialog(page)).toHaveCount(0);
  await expect(pane(page).getByRole('alert')).toHaveText('그사이 주소가 바뀌었습니다. 받는 곳을 다시 확인해 주세요.');
  await expect(page.getByLabel('주소', { exact: true })).toHaveValue('https://other.example');
  await expect(stateRow(page)).toContainText('꺼짐');
  expect((await assistantState(page)).consent).toBeNull();
});

test('a device without a credential store says so and takes no key', async ({ page }) => {
  await open(page, { model: 'deepseek-chat', keyStorage: false });
  await expect(keyRow(page)).toContainText('이 기기에는 API 키를 둘 운영체제 보안 저장소가 없습니다. 이 기기에서는 AI 도우미를 쓸 수 없습니다.');
  await expect(keyField(page)).toBeDisabled();
  await expect(keyRow(page).getByRole('button', { name: '저장', exact: true })).toBeDisabled();
  await expect(stateRow(page)).toContainText('꺼짐');
  await expect(stateRow(page)).toContainText('이 기기에는 API 키를 둘 운영체제 보안 저장소가 없습니다.');
});

test('the planner off keeps AI off and says why', async ({ page }) => {
  await open(page, { model: 'deepseek-chat', keys: [DEEPSEEK], consent: { granted: true, host: 'api.deepseek.com' } }, false);
  await expect(stateRow(page)).toContainText('꺼짐');
  await expect(stateRow(page)).toContainText('계획 확장 기능을 켜야 AI 도우미를 쓸 수 있습니다.');
});

test('the budget saves, 0 turns AI off, and the estimated spend shows against it', async ({ page }) => {
  await open(page, { model: 'deepseek-chat', keys: [DEEPSEEK], consent: { granted: true, host: 'api.deepseek.com' }, spend: { day_usd: 0.0123, month_usd: 0.5 } });
  const spend = page.getByRole('group', { name: '추정 사용액', exact: true });
  await expect(spend.locator('.settings-row').nth(0)).toHaveText('오늘$0.0123 / $0.20');
  await expect(spend.locator('.settings-row').nth(1)).toHaveText('이번 달$0.50 / $5.00');
  const daily = page.getByLabel('하루 예산', { exact: true });
  const saveBudget = page.getByRole('button', { name: '예산 저장', exact: true });

  // A limit out of range is refused under its field; nothing is stored.
  await daily.fill('2000');
  await saveBudget.click();
  await expect(page.getByRole('form', { name: '예산', exact: true }).getByRole('alert')).toHaveText('예산은 0달러에서 1,000달러 사이로 적어 주세요. 0이면 AI를 쓰지 않습니다.');
  await expect(daily).toHaveAttribute('aria-invalid', 'true');
  expect((await assistantState(page)).budget).toBeNull();

  await daily.fill('0');
  await saveBudget.click();
  await expect(feedback(page)).toHaveText('예산을 저장했습니다. 0달러라 AI를 부르지 않습니다.');
  await expect(saveBudget).toBeFocused();
  await expect(stateRow(page)).toContainText('예산이 0달러라 보내지 않습니다.');
  await expect(page.getByRole('form', { name: '예산', exact: true })).not.toContainText('기본값');
  await expect(spend.locator('.settings-row').nth(0)).toHaveText('오늘$0.0123 / $0.00');
  expect((await assistantState(page)).budget).toEqual({ daily_usd: 0, monthly_usd: 5 });

  await daily.fill('0.5');
  await saveBudget.click();
  await expect(feedback(page)).toHaveText('예산을 저장했습니다.');
  await expect(stateRow(page)).toContainText('켜짐');

  // A price is checked the same way; a later spend shows when the window comes back.
  await page.getByLabel('출력 단가', { exact: true }).fill('-1');
  await page.getByRole('button', { name: '저장', exact: true }).first().click();
  await expect(page.getByRole('form', { name: '연결', exact: true }).getByRole('alert')).toHaveText('단가는 100만 토큰당 0달러에서 1,000달러 사이로 적어 주세요.');
  await changeAssistant(page, { spend: { day_usd: 0.25, month_usd: 0.75 } });
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect(spend.locator('.settings-row').nth(0)).toHaveText('오늘$0.25 / $0.50');
  await expect(page.getByLabel('출력 단가', { exact: true })).toHaveValue('-1');
});

test('공지에서 요건 읽기 is on until turned off, and each press saves at once', async ({ page }) => {
  await open(page, { model: 'deepseek-chat', keys: [DEEPSEEK], consent: { granted: true, host: 'api.deepseek.com' } });
  const group = page.getByRole('group', { name: '공지 읽기', exact: true });
  const toggle = group.getByRole('switch', { name: '공지에서 요건 읽기', exact: true });
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  await expect(group).toContainText('공지로 계획 세우기를 누르면 공지의 제목과 본문(가린 뒤), Rhythm이 찾은 날짜를 보내 요건, 제출물과 마감을 채웁니다. 사이버캠퍼스 강의 공지는 보내지 않습니다.');
  // Opening the pane saves nothing.
  expect(await callCount(page, 'assistant_save_notice_requirements')).toBe(0);

  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  await expect(feedback(page)).toHaveText('공지에서 요건 읽기를 껐습니다. 공지로 계획을 세울 때 AI에 보내지 않습니다.');
  await expect(toggle).toBeFocused();
  expect((await assistantState(page)).noticeRequirements).toBe(false);
  // The rest of the AI 도우미 stays as it was.
  await expect(stateRow(page)).toContainText('켜짐');

  // A refusal leaves the switch as saved and says why.
  await failAssistantNext(page, 'assistant_save_notice_requirements', { code: 'internal_error', message: '설정을 저장하지 못했습니다. 다시 시도해 주세요.', issues: [] });
  await toggle.click();
  await expect(pane(page).getByRole('alert')).toHaveText('설정을 저장하지 못했습니다. 다시 시도해 주세요.');
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  await expect(feedback(page)).toHaveText('공지에서 요건 읽기를 켰습니다.');
  expect((await assistantState(page)).noticeRequirements).toBe(true);
  expect(await page.evaluate(() => (window as any).__fixture.calls.filter((call: any) => call.command === 'assistant_save_notice_requirements').map((call: any) => call.args)))
    .toEqual([{ enabled: false }, { enabled: true }, { enabled: true }]);
});

test('the pane and the consent dialog fit a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 760 });
  await open(page, { model: 'deepseek-chat', keys: [DEEPSEEK] });
  const overflow = () => page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
  expect(await overflow()).toBe(false);
  const toggle = page.getByRole('switch', { name: '공지에서 요건 읽기', exact: true });
  await toggle.scrollIntoViewIfNeeded();
  await expect(toggle).toBeInViewport();
  await consentRow(page).getByRole('button', { name: '내용 보고 동의', exact: true }).click();
  const dialog = consentDialog(page);
  await expect(dialog).toBeVisible();
  const box = await dialog.boundingBox();
  expect(box!.x).toBeGreaterThanOrEqual(0);
  expect(box!.x + box!.width).toBeLessThanOrEqual(640);
  expect(box!.y + box!.height).toBeLessThanOrEqual(760);
  await expect(dialog.getByRole('button', { name: 'api.deepseek.com에 보내는 것에 동의', exact: true })).toBeInViewport();
});

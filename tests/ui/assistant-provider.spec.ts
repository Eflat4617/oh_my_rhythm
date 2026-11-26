import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, callCount, dialogMessages, mockDesktop, navigate } from './fixture';
import { mockPlanner } from './planner-fixture';
import { assistantState, failAssistantNext, finishChatgptSignIn, mockAssistant, type AssistantFixtureOptions } from './assistant-fixture';

// 설정 › AI 도우미's provider (PHASE8-PLAN §2.5, §2.8, task C35; DECISIONS U42, U43): the API key or
// ChatGPT on this device outside a Rhythm 계정, and in one the account's choice of 서버의 공용 키 or
// ChatGPT, which every device of the account follows. Only the IPC boundary is mocked
// (assistant-fixture.ts): nothing here reaches OpenAI, a browser or a server. The own-key pane is
// assistant-settings.spec.ts's, unchanged.

const SERVER = { host: 'opencode.ai', model: 'deepseek-v4.1-flash' };
const EMAIL = 'minji@example.com';

async function open(page: Page, options: AssistantFixtureOptions = {}) {
  await mockDesktop(page, { extensions: { planner: true } });
  await mockPlanner(page);
  await mockAssistant(page, options);
  await page.goto('/');
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: 'AI 도우미', exact: true }).click();
  await expect(page.getByRole('heading', { level: 3, name: '공급자', exact: true })).toBeVisible();
}

const pane = (page: Page) => page.locator('#assistant-settings');
const providers = (page: Page) => page.getByRole('group', { name: '공급자 고르기', exact: true });
const stateDetail = (page: Page) => page.locator('#assistant-state-detail');
const chatgptGroup = (page: Page) => page.getByRole('group', { name: 'ChatGPT', exact: true });
const feedback = (page: Page) => pane(page).locator('.archive-feedback');
const consentDialog = (page: Page) => page.getByRole('dialog', { name: 'AI에 보내는 내용', exact: true });
const calls = (page: Page, command: string) => page.evaluate((name) => (window as any).__fixture.calls.filter((call: { command: string }) => call.command === name).map((call: { args: unknown }) => call.args), command);

test('outside a Rhythm 계정 ChatGPT is a provider of this device beside the API key, and the key fields go with it', async ({ page }) => {
  await open(page, { model: 'deepseek-chat' });
  await expect(providers(page).getByRole('button')).toHaveText(['API 키', 'ChatGPT']);
  await expect(providers(page).getByRole('button', { name: 'API 키', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('#assistant-provider-detail')).toHaveText('이 기기에만 적용됩니다.');
  await expect(page.getByLabel('주소', { exact: true })).toBeVisible();

  await providers(page).getByRole('button', { name: 'ChatGPT', exact: true }).click();
  await expect(feedback(page)).toHaveText('이 기기는 ChatGPT로 AI를 씁니다.');
  expect(await calls(page, 'assistant_save_provider')).toEqual([{ provider: 'chatgpt' }]);
  await expect(providers(page).getByRole('button', { name: 'ChatGPT', exact: true })).toHaveAttribute('aria-pressed', 'true');
  // The address, the key and the budget are the API key's: ChatGPT uses none of them.
  for (const heading of ['연결', '예산']) await expect(page.getByRole('heading', { level: 3, name: heading, exact: true })).toHaveCount(0);
  await expect(page.getByLabel('주소', { exact: true })).toHaveCount(0);
  await expect(page.getByRole('group', { name: 'API 키', exact: true })).toHaveCount(0);
  await expect(stateDetail(page)).toHaveText('이 기기에 ChatGPT가 연결되어 있지 않습니다. ChatGPT로 계속하기를 눌러 연결해 주세요.');
  await expect(page.locator('#assistant-chatgpt-detail')).toHaveText('연결되어 있지 않습니다. ChatGPT 요금제를 쓰려면 ChatGPT 계정으로 로그인해 주세요.');
  await expect(page.locator('#assistant-chatgpt-usage')).toHaveText('ChatGPT 요금제의 사용량으로 셉니다. Rhythm에서 쓴 양은 ChatGPT 설정에서 확인하고 한도를 바꿀 수 있습니다.');
  // Back to the API key: its fields return as they were.
  await providers(page).getByRole('button', { name: 'API 키', exact: true }).click();
  await expect(page.getByLabel('모델', { exact: true })).toHaveValue('deepseek-chat');
  expect((await assistantState(page)).provider).toBe('api_key');
});

test('ChatGPT로 계속하기 waits for the browser, then shows the account, its model and the plan usage, and nothing reaches OpenAI before', async ({ page }) => {
  await open(page, { provider: 'chatgpt', chatgptTokens: { day: 1234, month: 56789 } });
  const button = chatgptGroup(page).getByRole('button', { name: 'ChatGPT로 계속하기', exact: true });
  await button.click();
  const waiting = page.locator('#assistant-chatgpt-signing');
  await expect(waiting).toHaveText('기본 브라우저에 열린 ChatGPT 로그인 창에서 로그인하고 Rhythm이 ChatGPT 요금제를 쓰도록 허용해 주세요. 마치면 여기로 돌아옵니다. 5분 안에 마치지 않으면 연결하지 않습니다.');
  await expect(chatgptGroup(page).getByRole('button', { name: '취소', exact: true })).toBeVisible();
  // The provider cannot change while the browser is open.
  for (const name of ['API 키', 'ChatGPT']) await expect(providers(page).getByRole('button', { name, exact: true })).toBeDisabled();
  expect(await calls(page, 'assistant_chatgpt_connect')).toEqual([{}]);

  await finishChatgptSignIn(page, { email: EMAIL });
  await expect(feedback(page)).toHaveText(`ChatGPT를 연결했습니다 (${EMAIL}). 이제 AI 요청은 ChatGPT 요금제의 사용량으로 셉니다. 사용량은 ChatGPT 설정에서 확인하고 관리할 수 있습니다.`);
  await expect(page.locator('#assistant-chatgpt-detail')).toHaveText(EMAIL);
  await expect(page.locator('#assistant-chatgpt-model')).toHaveText('gpt-5.5');
  await expect(stateDetail(page)).toHaveText('보내는 내용에 동의해야 합니다.');
  // The spend: nothing in dollars, the tokens ChatGPT counted.
  await expect(page.getByRole('heading', { level: 3, name: 'ChatGPT 사용량', exact: true })).toBeVisible();
  const spend = page.getByRole('group', { name: 'ChatGPT 사용량', exact: true });
  await expect(spend.locator('.assistant-amount')).toHaveText(['토큰 1,234개 · $0.00', '토큰 56,789개 · $0.00']);
  // 사용량 관리 opens ChatGPT's usage settings in the browser.
  await chatgptGroup(page).getByRole('button', { name: '사용량 관리', exact: true }).click();
  await expect.poll(() => calls(page, 'archive_open_original')).toEqual([{ url: 'https://chatgpt.com/settings/usage' }]);
  // Only 모델 바꾸기 asks for the model list.
  expect(await callCount(page, 'assistant_chatgpt_models')).toBe(0);
});

test('consent names ChatGPT, and with it AI runs on this device', async ({ page }) => {
  await open(page, { provider: 'chatgpt', chatgpt: { connected: true, email: EMAIL, plan_usage: true, model: 'gpt-5.5' } });
  await page.getByRole('group', { name: '동의', exact: true }).getByRole('button', { name: '내용 보고 동의', exact: true }).click();
  const dialog = consentDialog(page);
  await expect(dialog.locator('#assistant-consent-lede')).toHaveText('동의하면 계획 세우기와 말로 적기에서 버튼을 누를 때만 아래 내용을 ChatGPT로 보냅니다. 자동으로 보내지 않습니다.');
  await expect(dialog.locator('.consent-host')).toHaveText('ChatGPT (OpenAI)');
  await expect(dialog.getByText('api.openai.com/v1/responses', { exact: true })).toBeVisible();
  await expect(dialog.getByText('Rhythm의 예산으로 막지 않고 ChatGPT 요금제의 사용량으로 셉니다. 사용량은 ChatGPT 설정에서 확인할 수 있습니다.', { exact: true })).toBeVisible();
  await expect(dialog.getByText(/OpenAI는 어느 계정이 보냈는지 압니다/)).toBeVisible();
  await dialog.getByRole('button', { name: 'ChatGPT에 보내는 것에 동의', exact: true }).click();
  await expect(feedback(page)).toHaveText('ChatGPT에 보내는 것에 동의했습니다.');
  expect(await calls(page, 'assistant_set_consent')).toEqual([{ granted: true, host: 'chatgpt' }]);
  await expect(page.locator('#assistant-consent-state')).toHaveText('ChatGPT에 보내는 것에 동의함');
  await expect(stateDetail(page)).toHaveText('버튼을 누를 때만 이 기기의 ChatGPT로 보냅니다');
  await expect(pane(page).locator('.assistant-state')).toHaveText('켜짐');
});

test('취소 stops a sign-in, and a refused one says why; the provider stays as it was', async ({ page }) => {
  await open(page, { provider: 'chatgpt', chatgpt: { email: EMAIL } });
  await expect(chatgptGroup(page).getByText(`지난번 계정: ${EMAIL}`, { exact: true })).toBeVisible();
  await chatgptGroup(page).getByRole('button', { name: 'ChatGPT로 계속하기', exact: true }).click();
  await chatgptGroup(page).getByRole('button', { name: '취소', exact: true }).click();
  await expect(feedback(page)).toHaveText('ChatGPT 연결을 취소했습니다.');
  expect(await callCount(page, 'assistant_chatgpt_cancel')).toBe(1);
  await expect(chatgptGroup(page).getByRole('button', { name: 'ChatGPT로 계속하기', exact: true })).toBeEnabled();

  // Another account: only while none is connected here.
  await page.getByRole('button', { name: '다른 ChatGPT 계정으로 계속하기', exact: true }).click();
  expect((await calls(page, 'assistant_chatgpt_connect')).at(-1)).toEqual({ another: true });
  await finishChatgptSignIn(page, { error: { code: 'forbidden', message: 'ChatGPT에서 허용하지 않아 연결하지 않았습니다.', issues: [] } });
  await expect(pane(page).getByRole('alert')).toHaveText('ChatGPT에서 허용하지 않아 연결하지 않았습니다.');
  expect((await assistantState(page)).chatgpt.connected).toBe(false);
});

test('a sign-in without plan usage keeps AI off and offers it again; 끊기 asks first and says when OpenAI did not confirm', async ({ page }) => {
  await open(page, { provider: 'chatgpt', chatgptRevoked: false });
  await answerDialogs(page, 'ok');
  await chatgptGroup(page).getByRole('button', { name: 'ChatGPT로 계속하기', exact: true }).click();
  await finishChatgptSignIn(page, { email: EMAIL, plan_usage: false });
  await expect(feedback(page)).toHaveText(`ChatGPT에 로그인했지만 (${EMAIL}) 요금제 사용을 허용하지 않아 보내지 않습니다. ChatGPT로 계속하기를 다시 눌러 허용해 주세요.`);
  await expect(page.locator('#assistant-chatgpt-plan')).toHaveText('ChatGPT 요금제 사용을 허용하지 않아 보내지 않습니다. ChatGPT로 계속하기를 다시 눌러 허용해 주세요.');
  await expect(stateDetail(page)).toHaveText('ChatGPT 요금제 사용을 허용하지 않아 보내지 않습니다. ChatGPT로 계속하기를 다시 눌러 허용해 주세요.');
  await expect(chatgptGroup(page).getByRole('button', { name: 'ChatGPT로 계속하기', exact: true })).toBeVisible();

  await chatgptGroup(page).getByRole('button', { name: '연결 끊기', exact: true }).click();
  await expect(feedback(page)).toHaveText('ChatGPT 연결을 끊었습니다. 원격 폐기를 확인하지 못했습니다. ChatGPT 설정에서 앱 연결을 끊을 수 있습니다.');
  expect(await dialogMessages(page)).toEqual(['이 기기에서 ChatGPT 연결을 끊을까요? 이 기기에 둔 ChatGPT 로그인 정보를 지우고 OpenAI에 폐기를 요청합니다. 다시 쓰려면 ChatGPT로 계속하기를 눌러 로그인해야 합니다.']);
  await expect(page.locator('#assistant-chatgpt-detail')).toHaveText('연결되어 있지 않습니다. ChatGPT 요금제를 쓰려면 ChatGPT 계정으로 로그인해 주세요.');
});

test('모델 바꾸기 asks for the list once pressed and saves the pick', async ({ page }) => {
  await open(page, { provider: 'chatgpt', chatgpt: { connected: true, email: EMAIL, plan_usage: true, model: 'gpt-5.5' } });
  await chatgptGroup(page).getByRole('button', { name: '바꾸기', exact: true }).click();
  const select = page.getByLabel('고를 모델', { exact: true });
  await expect(select).toHaveValue('gpt-5.5');
  await expect(select.locator('option')).toHaveText(['GPT-5.5', 'GPT-5.5 mini']);
  await select.selectOption('gpt-5.5-mini');
  await chatgptGroup(page).getByRole('button', { name: '저장', exact: true }).click();
  await expect(feedback(page)).toHaveText('ChatGPT 모델을 바꿨습니다: GPT-5.5 mini');
  await expect(page.locator('#assistant-chatgpt-model')).toHaveText('gpt-5.5-mini');
  await expect(select).toHaveCount(0);
  expect(await calls(page, 'assistant_chatgpt_select_model')).toEqual([{ model: 'gpt-5.5-mini' }]);
  // A list that cannot be read says why.
  await failAssistantNext(page, 'assistant_chatgpt_models', { code: 'provider_unavailable', message: 'ChatGPT에 닿지 못했습니다. 잠시 뒤 다시 시도해 주세요.', issues: [] });
  await chatgptGroup(page).getByRole('button', { name: '바꾸기', exact: true }).click();
  await expect(pane(page).getByRole('alert')).toHaveText('ChatGPT에 닿지 못했습니다. 잠시 뒤 다시 시도해 주세요.');
});

test('in a Rhythm 계정 the server runs it with the shared key: no address, key or budget, and consent names the server AI', async ({ page }) => {
  await open(page, { account: true, server: SERVER, spend: { day_usd: 0.0123, month_usd: 0.5 } });
  await expect(providers(page).getByRole('button')).toHaveText(['서버의 공용 키', 'ChatGPT']);
  await expect(page.locator('#assistant-provider-detail')).toHaveText('이 계정의 모든 기기가 따릅니다. 여기서 바꾸면 다른 기기도 바뀝니다.');
  await expect(page.locator('#assistant-server-detail')).toHaveText('서버의 공용 키로 실행합니다 · 하루 한도 없음 · 모델 deepseek-v4.1-flash · 받는 곳 opencode.ai');
  for (const heading of ['연결', '예산', 'ChatGPT']) await expect(page.getByRole('heading', { level: 3, name: heading, exact: true })).toHaveCount(0);
  await expect(page.getByLabel('주소', { exact: true })).toHaveCount(0);
  await expect(page.getByRole('group', { name: 'API 키', exact: true })).toHaveCount(0);
  await expect(page.getByRole('group', { name: '추정 사용액', exact: true }).locator('.assistant-amount')).toHaveText(['$0.0123 · 한도 없음', '$0.50 · 한도 없음']);
  await expect(stateDetail(page)).toHaveText('보내는 내용에 동의해야 합니다.');

  await page.getByRole('group', { name: '동의', exact: true }).getByRole('button', { name: '내용 보고 동의', exact: true }).click();
  const dialog = consentDialog(page);
  await expect(dialog.locator('#assistant-consent-lede')).toHaveText('동의하면 계획 세우기와 말로 적기에서 버튼을 누를 때만 아래 내용을 계정 서버에 맡기고, 서버가 이 곳으로 보냅니다. 자동으로 보내지 않습니다.');
  await expect(dialog.locator('.consent-host')).toHaveText('opencode.ai');
  await expect(dialog.getByText('서버 운영자의 공용 키를 서버에서만 씁니다. 이 기기에는 키를 두지 않습니다.', { exact: true })).toBeVisible();
  await expect(dialog.getByText('운영자의 공용 키로 하루 한도 없이 실행합니다.', { exact: true })).toBeVisible();
  await dialog.getByRole('button', { name: 'opencode.ai에 보내는 것에 동의', exact: true }).click();
  expect(await calls(page, 'assistant_set_consent')).toEqual([{ granted: true, host: 'opencode.ai' }]);
  await expect(stateDetail(page)).toHaveText('버튼을 누를 때만 계정 서버가 실행합니다 · 받는 곳 opencode.ai');
  await expect(pane(page).locator('.assistant-state')).toHaveText('켜짐');

  // The choice is the account's.
  await providers(page).getByRole('button', { name: 'ChatGPT', exact: true }).click();
  await expect(feedback(page)).toHaveText('이 계정의 모든 기기가 ChatGPT로 AI를 씁니다.');
});

test('in a Rhythm 계정 the server says why it cannot run AI: no key, not reached, sync off', async ({ page }) => {
  await open(page, { account: true, server: null });
  await expect(page.locator('#assistant-server-detail')).toHaveText('계정 서버에 AI 키가 없어 서버가 AI 작업을 실행하지 않습니다. 서버 운영자에게 알려 주세요.');
  await expect(stateDetail(page)).toHaveText('계정 서버에 AI 키가 없어 서버가 AI 작업을 실행하지 않습니다. 서버 운영자에게 알려 주세요.');
  await expect(page.locator('#assistant-consent-state')).toHaveText('계정 서버의 AI를 확인하면 동의할 수 있습니다.');
  await expect(page.getByRole('group', { name: '동의', exact: true }).getByRole('button', { name: '내용 보고 동의', exact: true })).toBeDisabled();

  await page.reload();
  await page.evaluate(() => (window as any).__assistantFixture.change({ server: { host: 'opencode.ai', model: 'deepseek-v4.1-flash' }, reachable: false, consent: { granted: true, host: 'opencode.ai', at: '2026-11-20T03:00:00+00:00' } }));
  await navigate(page, '설정');
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: 'AI 도우미', exact: true }).click();
  await expect(stateDetail(page)).toHaveText('계정 서버에 닿지 않아 지금은 AI를 쓸 수 없습니다. 서버에 다시 닿으면 쓸 수 있습니다.');
  await expect(page.locator('#assistant-server-detail')).toHaveText('서버의 공용 키로 실행합니다 · 하루 한도 없음 · 모델 deepseek-v4.1-flash · 받는 곳 opencode.ai');
});

test('in a Rhythm 계정 a device without ChatGPT says a device with it runs the tasks while open', async ({ page }) => {
  await open(page, { account: true, provider: 'chatgpt', server: SERVER, consent: { granted: true, host: 'chatgpt' } });
  await expect(stateDetail(page)).toHaveText('버튼을 누를 때만 보냅니다 · ChatGPT가 연결된 기기가 열려 있을 때 대신 실행합니다');
  await expect(pane(page).locator('.assistant-state')).toHaveText('켜짐');
  await expect(page.locator('#assistant-chatgpt-detail')).toHaveText('이 기기에는 연결되어 있지 않습니다. ChatGPT가 연결된 기기가 열려 있을 때 대신 실행합니다.');
  await expect(chatgptGroup(page).getByRole('button', { name: 'ChatGPT로 계속하기', exact: true })).toBeVisible();
  await page.getByRole('group', { name: '동의', exact: true }).getByRole('button', { name: '동의 철회', exact: true }).click();
  await expect(stateDetail(page)).toHaveText('보내는 내용에 동의해야 합니다.');
});

test('a device without a credential store cannot connect ChatGPT and says so', async ({ page }) => {
  await open(page, { provider: 'chatgpt', chatgpt: { available: false } });
  await expect(page.locator('#assistant-chatgpt-detail')).toHaveText(/ChatGPT/);
  await expect(chatgptGroup(page).getByRole('button', { name: 'ChatGPT로 계속하기', exact: true })).toHaveCount(0);
  await expect(stateDetail(page)).toHaveText(await page.locator('#assistant-chatgpt-detail').innerText());
});

test('the ChatGPT pane fits a narrow window', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 760 });
  await open(page, { provider: 'chatgpt', chatgpt: { connected: true, email: EMAIL, plan_usage: true, model: 'gpt-5.5' } });
  const overflow = () => page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
  expect(await overflow()).toBe(false);
  await chatgptGroup(page).getByRole('button', { name: '바꾸기', exact: true }).click();
  await expect(page.getByLabel('고를 모델', { exact: true })).toBeVisible();
  expect(await overflow()).toBe(false);
  await page.getByRole('group', { name: '동의', exact: true }).getByRole('button', { name: '내용 보고 동의', exact: true }).click();
  const box = await consentDialog(page).boundingBox();
  expect(box!.x + box!.width).toBeLessThanOrEqual(640);
  await expect(consentDialog(page).getByRole('button', { name: 'ChatGPT에 보내는 것에 동의', exact: true })).toBeInViewport();
});

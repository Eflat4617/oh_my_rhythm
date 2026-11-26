import { expect, test } from '@playwright/test';
import type { Page } from '@playwright/test';
import { callCount, mockDesktop, openSettings, permission } from './fixture';

// The frontend chooses Windows-specific controls and instructions from the
// WebView user agent; WebView2 reports "Windows NT". Only the IPC boundary is mocked.
test.use({ userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0' });

// Opens the AI pane with its 고급 section expanded, where the folder controls live.
async function openAiAdvanced(page: Page) {
  await openSettings(page, 'AI');
  await page.getByText('고급', { exact: true }).click();
}

test('Windows build offers manual installer updates without invoking updater commands', async ({ page }) => {
  await mockDesktop(page, { windows: true });
  await page.goto('/');
  await openSettings(page, '데이터 및 정보');
  const updater = page.locator('#about');
  await expect(updater).toContainText('새 Windows 설치 파일을 받거나 직접 빌드합니다.');
  await expect(updater).toContainText('원본 Rhythm의 릴리스는 데이터 폴더가 다른 별도 앱이라 이 앱을 업데이트하지 않습니다.');
  await expect(updater).toContainText('트레이 메뉴에서 완전히 종료');
  await expect(updater).not.toContainText('DMG');
  await expect(updater.getByRole('button', { name: '업데이트 확인', exact: true })).toHaveCount(0);
  expect(await callCount(page, 'updater_check')).toBe(0);
});

test('model installation folder changes persist and only new downloads use the chosen location', async ({ page }) => {
  const directory = 'D:\\로컬 모델\\Rhythm';
  await mockDesktop(page, { windows: true, aiInstalled: true, aiModelDirectoryChoice: directory, aiDelay: 10000 });
  await page.goto('/');
  await openAiAdvanced(page);
  const storage = page.getByRole('group', { name: '모델 설치 폴더', exact: true });
  await expect(storage.getByText('C:\\Rhythm-test\\models', { exact: true })).toBeVisible();
  await expect(storage.getByRole('button', { name: '기본 위치로 되돌리기', exact: true })).toBeDisabled();
  await storage.getByRole('button', { name: '설치 폴더 선택', exact: true }).click();
  await expect(storage.getByText(directory, { exact: true })).toBeVisible();
  await page.getByRole('button', { name: '받은 소식', exact: true }).click();
  await openAiAdvanced(page);
  await expect(storage.getByText(directory, { exact: true })).toBeVisible();
  const models = () => page.evaluate(() => (window as any).__fixture.ai.models.map((model: any) => [model.id, model.path, model.storage_directory]));
  await page.getByRole('button', { name: '분류 모델 설치', exact: true }).click();
  await expect(storage.getByRole('button', { name: '설치 폴더 선택', exact: true })).toBeDisabled();
  await expect(storage.getByRole('button', { name: '기본 위치로 되돌리기', exact: true })).toBeDisabled();
  // The existing model stays where it was; only the new download uses the chosen folder.
  expect(await models()).toEqual([['qwen35-4b', 'models/qwen35-4b.gguf', null], ['qwen3-embedding-0-6b', `${directory}\\qwen3-embedding-0-6b.gguf`, directory]]);
  await page.getByRole('group', { name: '공지 분류' }).getByRole('button', { name: '중단', exact: true }).click();
  await storage.getByRole('button', { name: '기본 위치로 되돌리기', exact: true }).click();
  await expect(storage.getByText('C:\\Rhythm-test\\models', { exact: true })).toBeVisible();
  expect((await models())[1]).toEqual(['qwen3-embedding-0-6b', `${directory}\\qwen3-embedding-0-6b.gguf`, directory]);
  expect(await callCount(page, 'ai_reset_model_directory')).toBe(1);
});
test('cancelling the model installation folder picker preserves the selected folder', async ({ page }) => {
  const directory = 'D:\\현재 모델';
  await mockDesktop(page, { windows: true, aiModelDirectory: directory, aiModelDirectoryChoice: null });
  await page.goto('/');
  await openAiAdvanced(page);
  const storage = page.getByRole('group', { name: '모델 설치 폴더', exact: true });
  await storage.getByRole('button', { name: '설치 폴더 선택', exact: true }).click();
  await expect(storage.getByRole('button', { name: '설치 폴더 선택', exact: true })).toBeEnabled();
  await expect(storage.getByText(directory, { exact: true })).toBeVisible();
  await expect(page.getByText('새 모델을 설치할 폴더를 바꿨습니다.', { exact: false })).toHaveCount(0);
  expect(await callCount(page, 'ai_choose_model_directory')).toBe(1);
  expect(await callCount(page, 'ai_install')).toBe(0);
});

test('model installation folder save and reset errors leave the previous location visible', async ({ page }) => {
  const directory = 'D:\\현재 모델';
  await mockDesktop(page, { windows: true, aiModelDirectory: directory, aiModelDirectoryError: true });
  await page.goto('/');
  await openAiAdvanced(page);
  const storage = page.getByRole('group', { name: '모델 설치 폴더', exact: true });
  await storage.getByRole('button', { name: '설치 폴더 선택', exact: true }).click();
  await expect(page.getByRole('alert').filter({ hasText: '모델 설치 폴더를 저장하지 못했습니다. 기존 위치를 유지합니다.' })).toBeVisible();
  await expect(storage.getByText(directory, { exact: true })).toBeVisible();
  await storage.getByRole('button', { name: '기본 위치로 되돌리기', exact: true }).click();
  await expect(storage.getByText(directory, { exact: true })).toBeVisible();
  await expect(storage.getByRole('button', { name: '기본 위치로 되돌리기', exact: true })).toBeEnabled();
  expect(await callCount(page, 'ai_reset_model_directory')).toBe(1);
});

test('model installation folder changes explain and preserve a cancelled download location when resuming', async ({ page }) => {
  await mockDesktop(page, { windows: true, aiDelay: 10000 });
  await page.goto('/');
  await openAiAdvanced(page);
  const section = page.getByRole('group', { name: '공지 분류' });
  await section.getByRole('button', { name: '분류 모델 설치', exact: true }).click();
  await section.getByRole('button', { name: '중단', exact: true }).click();
  const storage = page.getByRole('group', { name: '모델 설치 폴더', exact: true });
  await storage.getByRole('button', { name: '설치 폴더 선택', exact: true }).click();
  await expect(storage.getByText('D:\\로컬 모델\\Rhythm', { exact: true })).toBeVisible();
  await storage.getByRole('button', { name: '모델 설치 폴더 설명', exact: true }).click();
  await expect(page.getByText('중단한 다운로드는 원래 폴더에서 이어받습니다.', { exact: false })).toBeVisible();
  await page.keyboard.press('Escape');
  await section.getByRole('button', { name: '다시 설치', exact: true }).click();
  expect(await page.evaluate(() => (window as any).__fixture.ai.models[0].path)).toBe('C:\\Rhythm-test\\models\\qwen3-embedding-0-6b.gguf');
  expect(await callCount(page, 'ai_install')).toBe(2);
});
test('model installation folder picker locks its controls while pending and reports unavailable storage', async ({ page }) => {
  await mockDesktop(page, { windows: true, aiModelDirectory: 'D:\\현재 모델', aiModelDirectoryGate: true, aiModelStorageAvailable: null, aiModelStorageError: '설치 폴더에 접근할 수 없습니다. 다른 폴더를 선택해 주세요.' });
  await page.goto('/');
  await openSettings(page, 'AI');
  // A storage error opens 고급 by itself so the problem is not hidden.
  const storage = page.getByRole('group', { name: '모델 설치 폴더', exact: true });
  await expect(storage.getByText('남은 공간 확인하지 못함', { exact: true })).toBeVisible();
  await expect(storage.getByRole('alert')).toHaveText('설치 폴더에 접근할 수 없습니다. 다른 폴더를 선택해 주세요.');
  await storage.getByRole('button', { name: '설치 폴더 선택', exact: true }).click();
  await expect(storage.getByRole('button', { name: '설치 폴더 선택', exact: true })).toBeDisabled();
  await expect(storage.getByRole('button', { name: '기본 위치로 되돌리기', exact: true })).toBeDisabled();
  await page.evaluate(() => (window as any).__fixture.releaseModelDirectory());
  await expect(storage.getByText('D:\\로컬 모델\\Rhythm', { exact: true })).toBeVisible();
  await expect(storage.getByRole('alert')).toHaveCount(0);
  // The pane polls the snapshot, so a storage change shows without a manual refresh.
  await page.evaluate(() => { (window as any).__fixture.ai.model_storage.available_bytes = 0; });
  await expect(storage.getByText('남은 공간 0 B', { exact: true })).toBeVisible();
});

test('Windows notifications stay disabled until OS availability is confirmed', async ({ page }) => {
  await mockDesktop(page, { windows: true, notificationAuthorization: 'denied' });
  await page.goto('/');
  await openSettings(page, '알림·백그라운드');
  await expect(permission(page)).toContainText('거부됨');
  await expect(page.getByText(/Windows 설정 → 시스템 → 알림/)).toBeVisible();
  await expect(page.getByRole('button', { name: '시험 알림으로 연결 확인' })).toHaveCount(0);
  const toggle = page.getByRole('switch', { name: '알림 활성화', exact: true });
  await expect(toggle).toBeDisabled();
  expect(await callCount(page, 'notification_request_permission')).toBe(0);
  await page.evaluate(() => (window as any).__fixture.setNotificationAuthorization('authorized'));
  await page.getByRole('button', { name: '알림 권한 상태 새로고침', exact: true }).click();
  await expect(toggle).toBeEnabled();
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
});

test('first notification connection requires an explicit test and separate opt-in', async ({ page }) => {
  await mockDesktop(page, { windows: true, notificationAuthorization: 'not_determined' });
  await page.goto('/');
  await openSettings(page, '알림·백그라운드');
  const toggle = page.getByRole('switch', { name: '알림 활성화', exact: true });
  const testButton = page.getByRole('button', { name: '시험 알림으로 연결 확인', exact: true });
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  await expect(toggle).toBeDisabled();
  await expect(testButton).toBeVisible();
  expect(await callCount(page, 'notification_request_permission')).toBe(0);
  await testButton.click();
  await expect(page.getByText('Windows에 시험 알림 표시를 요청했습니다. 실제 화면 표시 여부는 확인하지 못했습니다.', { exact: true })).toBeVisible();
  await expect(toggle).toBeEnabled();
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  expect(await callCount(page, 'notification_request_permission')).toBe(1);
  expect(await callCount(page, 'proactive_save')).toBe(0);
});

test('unsent notification test is not reported as requested or enabled', async ({ page }) => {
  await mockDesktop(page, { windows: true, notificationAuthorization: 'not_determined', notificationRequestResult: 'not_determined', notificationTestRequested: false });
  await page.goto('/');
  await openSettings(page, '알림·백그라운드');
  await page.getByRole('button', { name: '시험 알림으로 연결 확인', exact: true }).click();
  await expect(page.getByText('시험 알림을 요청하지 못했습니다. Windows 알림 상태를 확인해 주세요.', { exact: true })).toBeVisible();
  await expect(page.getByRole('switch', { name: '알림 활성화', exact: true })).toBeDisabled();
  expect(await callCount(page, 'proactive_save')).toBe(0);
});

test('unavailable notification APIs are reported without claiming delivery', async ({ page }) => {
  await mockDesktop(page, { windows: true, notificationAuthorization: 'unavailable' });
  await page.goto('/');
  await openSettings(page, '알림·백그라운드');
  await expect(permission(page)).toContainText('이 환경에서 사용할 수 없음');
  await expect(page.getByText(/Windows 알림 상태를 확인할 수 없습니다/)).toBeVisible();
  await expect(page.getByRole('switch', { name: '알림 활성화', exact: true })).toBeDisabled();
  expect(await callCount(page, 'notification_request_permission')).toBe(0);
});

test('an existing enabled setting can be switched off when Windows notifications become unavailable', async ({ page }) => {
  await mockDesktop(page, { windows: true, notificationAuthorization: 'denied', initialNotificationsEnabled: true });
  await page.goto('/');
  await openSettings(page, '알림·백그라운드');
  const toggle = page.getByRole('switch', { name: '알림 활성화', exact: true });
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  await expect(toggle).toBeDisabled();
});

test('an unavailable capability check does not enable notifications', async ({ page }) => {
  await mockDesktop(page, { windows: true, capabilitiesError: true });
  await page.goto('/');
  await openSettings(page, '알림·백그라운드');
  await expect(page.getByText('알림 사용 가능 여부를 확인하지 못했습니다.', { exact: true })).toBeVisible();
  await expect(page.getByRole('switch', { name: '알림 활성화', exact: true })).toBeDisabled();
});

test('setup uses the Windows notification wording', async ({ page }) => {
  await mockDesktop(page, { windows: true, onboardingNeeded: true, extensions: { sogang_notices: false, cybercampus: false, recommendations: false, ai: false } });
  await page.goto('/');
  // 시작 → 기능 → 백그라운드 → 알림
  for (let step = 0; step < 3; step++) await page.getByRole('button', { name: '다음', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1, name: '알림', exact: true })).toBeFocused();
  await expect(page.getByRole('button', { name: '시험 알림으로 연결 확인' })).toBeVisible();
  await expect(page.getByRole('button', { name: '운영체제 알림 권한 요청' })).toHaveCount(0);
});

test('the notice feed status reads the same under a Windows user agent', async ({ page }) => {
  await mockDesktop(page, { windows: true, feed: { result: 'offline', stale: true }, feedSyncResult: { result: 'ok', stale: false } });
  await page.goto('/');
  await openSettings(page, '게시판');
  const feed = page.getByRole('region', { name: '공지 피드', exact: true });
  await expect(feed).toContainText('연결되면 자동으로 다시 받습니다');
  await feed.getByRole('button', { name: '지금 받기', exact: true }).click();
  await expect(feed).not.toContainText('연결되면 자동으로 다시 받습니다');
  expect(await callCount(page, 'feed_sync')).toBe(1);
});

test('an opened feed notice fetches its body under a Windows user agent', async ({ page }) => {
  await mockDesktop(page, { windows: true, feedBody: { result: 'fail' } });
  await page.goto('/');
  await page.locator('#notice-1').click();
  const summary = page.getByRole('region', { name: '공지 요약', exact: true });
  await expect(summary.getByRole('alert')).toContainText('본문을 가져오지 못했습니다');
  await summary.getByRole('button', { name: '다시 시도', exact: true }).click();
  await expect(page.locator('.reader-body')).toContainText('보관된 한국어 본문입니다.');
});

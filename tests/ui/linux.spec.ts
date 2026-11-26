import { test, expect, type Page } from '@playwright/test';
import { callCount, mockDesktop, navigate, openSettings } from './fixture';
import { mockAssistant } from './assistant-fixture';
import { mockDeviceSync } from './device-sync-fixture';
import { linuxLocalAi, linuxText, linuxUserAgent, mockLinux } from './linux-fixture';
import { mockPlanner } from './planner-fixture';

const board = { id: 'cybercampus', name: '강의 공지', organization: '서강대학교 · 사이버캠퍼스', supported: true, family: 'cybercampus' };

// Mocked IPC: this checks how Settings presents the features a Linux
// development build lacks, not native Linux behavior.
test('a Linux development build explains and disables the features it lacks', async ({ page }) => {
  await mockDesktop(page, { linuxDevelopment: true, sourceList: [board] });
  await page.goto('/');

  await openSettings(page, '알림·백그라운드');
  // The tray and login startup exist on Linux (DECISIONS D80); a development build on a desktop without a
  // tray host can use neither, and says why (linux-tray.spec.ts has the rest).
  await expect(page.getByRole('switch', { name: '창을 닫아도 백그라운드에서 실행', exact: true })).toBeDisabled();
  await expect(page.getByText(linuxText.trayNoHost, { exact: true })).toBeVisible();
  await expect(page.getByRole('switch', { name: '로그인 시 자동 시작', exact: true })).toBeDisabled();
  await expect(page.getByText(linuxText.autostartNotInstalled, { exact: true })).toBeVisible();
  await expect(page.getByText('Linux 개발 빌드에서는', { exact: false })).toHaveCount(0);
  // Notifications go to the desktop's notification server (DECISIONS D79): the switch works, and without a
  // server the row says so (linux-notifications.spec.ts has the rest).
  await expect(page.getByRole('switch', { name: '알림 활성화', exact: true })).toBeEnabled();
  await expect(page.getByText(linuxText.notifications, { exact: true })).toBeVisible();

  await openSettings(page, 'AI');
  const classification = page.getByRole('group', { name: '공지 분류' });
  await expect(classification).toContainText(linuxText.localAiMissing);
  await expect(classification.getByRole('button', { name: '분류 모델 설치', exact: true })).toBeDisabled();

  for (const command of ['lifecycle_set_close_to_background', 'lifecycle_set_launch_at_login', 'proactive_save', 'ai_install']) {
    expect(await callCount(page, command)).toBe(0);
  }
});

// Mocked IPC: the pane follows platform_capabilities.updater as the Linux backend
// answers it (DECISIONS D82); the .deb itself is checked by scripts/desktop-linux.mjs
// and the install records in docs/LINUX.md.
test.describe('updates', () => {
  // The pane picks its steps from the WebView's user agent (src/lib/platform.ts).
  test.use({ userAgent: linuxUserAgent });

  test('a Linux install never updates in the app and says how to install a new .deb over it', async ({ page }) => {
    await mockDesktop(page, { linuxDevelopment: true });
    await page.goto('/');
    await openSettings(page, '데이터 및 정보');
    const about = page.locator('#about');
    await expect(about.locator('#linux-update')).toHaveText(linuxText.updater);
    await expect(about.getByRole('listitem')).toHaveCount(0);
    await about.getByText('설치 방법', { exact: true }).click();
    await expect(about.getByRole('listitem')).toHaveCount(6);
    await expect(about).toContainText('sha256sum');
    await expect(about).toContainText('sudo apt install ./파일이름.deb');
    await expect(about).toContainText('원본 Rhythm의 릴리스는 데이터 폴더가 다른 별도 앱이라 이 앱을 업데이트하지 않습니다.');
    await expect(about).toContainText('sudo apt remove ohmyrhythm');
    // Not the macOS or Windows steps, and nothing that checks for an update.
    for (const other of ['DMG', 'shasum -a 256', 'Get-FileHash', '⌘Q', 'Apple 공증', '앱 안 업데이트를 지원하지 않습니다']) {
      await expect(about).not.toContainText(other);
    }
    await expect(about.getByRole('button', { name: '업데이트 확인', exact: true })).toHaveCount(0);
    await expect(about.getByRole('switch', { name: '자동으로 업데이트 확인', exact: true })).toHaveCount(0);
    // The pane asks nothing of the updater (the app's start still reads updater_auto_check on every desktop).
    for (const command of ['updater_check', 'updater_install', 'updater_restart', 'updater_set_auto_check']) {
      expect(await callCount(page, command)).toBe(0);
    }
  });
});

// Mocked IPC: the settings follow local_ai as the Linux backend answers it
// (intelligence/runtime_linux.rs); the real executable is checked by
// cargo test and scripts/real-app-check.mjs --scenario local-ai.
test('a Linux build offers the classification model once its llama.cpp build starts', async ({ page }) => {
  await mockDesktop(page, { linuxDevelopment: true, linuxLocalAi: linuxLocalAi('ready') });
  await page.goto('/');
  await openSettings(page, 'AI');
  const classification = page.getByRole('group', { name: '공지 분류' });
  const install = classification.getByRole('button', { name: '분류 모델 설치', exact: true });
  await expect(install).toBeEnabled();
  await expect(classification).not.toContainText('llama.cpp');
  await install.click();
  await expect.poll(() => callCount(page, 'ai_install')).toBe(1);
});

test('a Linux build whose llama.cpp build does not start says so and offers no download', async ({ page }) => {
  await mockDesktop(page, { linuxDevelopment: true, linuxLocalAi: linuxLocalAi('start-failed') });
  await page.goto('/');
  await openSettings(page, 'AI');
  const classification = page.getByRole('group', { name: '공지 분류' });
  await expect(classification).toContainText(linuxText.localAiStartFailed);
  await expect(classification.getByRole('button', { name: '분류 모델 설치', exact: true })).toBeDisabled();
  expect(await callCount(page, 'ai_install')).toBe(0);
});

// Mocked IPC: Secret Service (DECISIONS D78) as the Linux backend answers it, not the native store.
test.describe('Secret Service', () => {
  test.use({ userAgent: linuxUserAgent });

  const login = (page: Page) => page.getByRole('group', { name: '사이버캠퍼스 로그인' });
  const idField = (page: Page) => login(page).getByRole('textbox', { name: '사이버캠퍼스 아이디(학번)' });
  const passwordField = (page: Page) => login(page).getByLabel('사이버캠퍼스 비밀번호');

  test('Linux saves and forgets the Cybercampus login in Secret Service', async ({ page }) => {
    await mockDesktop(page, { linuxDevelopment: true, sourceList: [board] });
    await mockLinux(page);
    await page.goto('/');
    await openSettings(page, '사이버캠퍼스');
    await expect(login(page)).toContainText('저장된 로그인 정보 없음');
    await expect(login(page)).not.toContainText('개발 빌드');
    await login(page).getByRole('button', { name: '사이버캠퍼스 로그인 설명' }).click();
    await expect(page.getByText('GNOME 키링이나 KWallet 같은 Secret Service')).toBeVisible();
    await expect(page.getByText('Keychain 또는 Credential Manager')).toHaveCount(0);
    await page.keyboard.press('Escape');

    await idField(page).fill('20990001');
    await passwordField(page).fill('right');
    await login(page).getByRole('button', { name: '확인 후 저장', exact: true }).click();
    await expect(login(page).getByRole('status')).toHaveText('로그인을 확인하고 운영체제 보안 저장소에 저장했습니다. 강의 공지를 구독하고 새로고침하면 가져옵니다.');
    await expect(login(page)).toContainText('20990001 계정으로 로그인 정보 저장됨');
    await expect(passwordField(page)).toHaveValue('');

    await login(page).getByRole('button', { name: '저장된 로그인 정보 삭제', exact: true }).click();
    await expect(login(page).getByRole('status')).toHaveText('저장된 로그인 정보를 삭제했습니다. 보관한 공지와 과제는 남습니다.');
    await expect(login(page)).toContainText('저장된 로그인 정보 없음');
    expect(await callCount(page, 'cybercampus_save_login')).toBe(1);
    expect(await callCount(page, 'cybercampus_forget_login')).toBe(1);
  });

  for (const [state, reason] of [['missing', linuxText.secretServiceMissing], ['locked', linuxText.secretServiceLocked]] as const) {
    test(`a ${state} Secret Service says why in each pane that keeps a secret`, async ({ page }) => {
      await mockDesktop(page, { linuxDevelopment: true, sourceList: [board], extensions: { planner: true } });
      await mockPlanner(page);
      await mockAssistant(page, { model: 'deepseek-chat', keyStorage: false });
      await mockDeviceSync(page, { tokenStorage: false });
      await mockLinux(page, { credentials: state });
      await page.goto('/');

      await openSettings(page, '사이버캠퍼스');
      // The reason once, not again as the failed status read.
      await expect(login(page).locator('.row-detail').first()).toHaveText(reason);
      await expect(login(page).getByRole('alert')).toHaveCount(0);
      await expect(idField(page)).toBeDisabled();
      await expect(passwordField(page)).toBeDisabled();
      await expect(login(page).getByRole('button', { name: '확인 후 저장', exact: true })).toBeDisabled();

      await navigate(page, '설정');
      await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: 'AI 도우미', exact: true }).click();
      const keyRow = page.getByRole('group', { name: 'API 키', exact: true });
      await expect(keyRow).toContainText(reason);
      await expect(keyRow).not.toContainText('이 기기에서는 AI 도우미를 쓸 수 없습니다.');
      await expect(keyRow.getByLabel('API 키', { exact: true })).toBeDisabled();
      await expect(page.getByRole('group', { name: 'AI 도우미 상태', exact: true })).toContainText('운영체제 보안 저장소(Secret Service)가 응답하지 않거나 잠겨 있어 API 키를 쓸 수 없습니다.');

      await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '기기 동기화', exact: true }).click();
      await expect(page.locator('#device-sync-no-store')).toHaveText(reason);
      await expect(page.getByLabel('아이디', { exact: true })).toBeDisabled();

      for (const command of ['cybercampus_save_login', 'assistant_save_key', 'device_sync_account_login']) {
        expect(await callCount(page, command)).toBe(0);
      }
    });
  }
});

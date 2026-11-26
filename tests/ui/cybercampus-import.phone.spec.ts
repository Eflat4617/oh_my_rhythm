import { expect, test, type Page } from '@playwright/test';
import { mockDesktop, syncMode } from './fixture';
import { mockBackButton } from './phone-fixture';
import { mockAndroid } from './android-fixture';

// A Cybercampus import on the phone (Z8). A few seconds after Rhythm goes behind another
// app or the screen goes off, Android cuts its network, and what is left of the import fails at its next request
// ("주소를 찾을 수 없습니다. 인터넷 연결을 확인해 주세요."). So while one runs the screens say to keep Rhythm open, and
// a job that failed while the page was hidden says why. Both the 설정 pane and the first run's summary row.

const sources = [
  { id: 'cybercampus', name: '강의 공지', organization: '서강대학교 · 사이버캠퍼스', supported: true, subscribed: true, family: 'cybercampus' },
];
const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const KEEP_OPEN = /가져오는 동안 Rhythm을 열어 두세요/;
const BEHIND = /Rhythm이 뒤로 가 있는 동안 Android가 네트워크를 막아/;
const FAILED = '강의 공지: 자료구조실습: 사이버캠퍼스 주소를 찾을 수 없습니다. 인터넷 연결을 확인해 주세요.';

// What Android's WebView tells the page when the app goes behind, and later when it is in front again.
async function behind(page: Page) {
  await page.evaluate(() => {
    let hidden = true;
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => (hidden ? 'hidden' : 'visible') });
    document.dispatchEvent(new Event('visibilitychange'));
    (window as unknown as { __front: () => void }).__front = () => { hidden = false; document.dispatchEvent(new Event('visibilitychange')); };
  });
}
const front = (page: Page) => page.evaluate(() => (window as unknown as { __front: () => void }).__front());
const fail = (page: Page) => page.evaluate((message) => (window as any).__fixture.failSync(message), FAILED);

async function openPane(page: Page) {
  await mockDesktop(page, { extensions: { cybercampus: true }, cybercampusId: '20261234', sourceList: sources });
  await mockBackButton(page);
  await mockAndroid(page);
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '설정', exact: true }).click();
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '사이버캠퍼스', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('사이버캠퍼스');
}

test('설정 › 사이버캠퍼스: keep Rhythm open while it imports; a job that failed behind says Android cut its network', async ({ page }) => {
  await openPane(page);
  const note = page.locator('#cybercampus-keep-open');
  const feedback = page.locator('.source-manager > .archive-feedback');
  await expect(note).toHaveCount(0);
  await page.getByRole('button', { name: '새로고침', exact: true }).click();
  await expect(note).toHaveText(KEEP_OPEN);
  await syncMode(page, 'refresh', 1, '자료구조실습 강좌를 확인하고 있습니다. (1/2)');
  await expect(feedback).toHaveText('자료구조실습 강좌를 확인하고 있습니다. (1/2)');
  await behind(page);
  await fail(page);
  await front(page);
  await expect(feedback).toContainText('사이버캠퍼스 주소를 찾을 수 없습니다');
  await expect(feedback).toContainText(BEHIND);
  await expect(note).toHaveCount(0);
});

test('설정 › 사이버캠퍼스: a job that failed in front, or ended well behind, adds no Android line', async ({ page }) => {
  await openPane(page);
  const feedback = page.locator('.source-manager > .archive-feedback');
  await page.getByRole('button', { name: '새로고침', exact: true }).click();
  await syncMode(page, 'refresh', 1, '자료구조실습 강좌를 확인하고 있습니다. (1/2)');
  await fail(page);
  await expect(feedback).toHaveText(FAILED);
  await page.getByRole('button', { name: '새로고침', exact: true }).click();
  await syncMode(page, 'refresh', 1, '자료구조실습 강좌를 확인하고 있습니다. (1/2)');
  await behind(page);
  await page.evaluate(() => (window as any).__fixture.completeSync());
  await front(page);
  await expect(feedback).toHaveText('가져오기를 마쳤습니다.');
});

test('the first run\'s 가져오기 follows the job, says to keep Rhythm open, and says why a job failed behind', async ({ page }) => {
  await mockDesktop(page, { onboardingNeeded: true, extensions: { cybercampus: true }, sourceList: sources });
  await mockBackButton(page);
  await mockAndroid(page);
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  const done = page.getByRole('heading', { level: 1, name: '준비가 끝났습니다', exact: true });
  for (let step = 0; step < 12 && !(await done.isVisible()); step += 1) await page.locator('.setup-footer').getByRole('button', { name: '다음', exact: true }).click();
  await expect(done).toBeVisible();
  const summary = page.getByRole('group', { name: '선택한 설정' });
  const button = summary.getByRole('button', { name: '가져오기', exact: true });
  await button.click();
  await expect(summary.locator('#setup-keep-open')).toHaveText(KEEP_OPEN);
  await syncMode(page, 'refresh', 1, '자료구조실습 강좌를 확인하고 있습니다. (1/2)');
  await expect(summary.getByRole('status')).toHaveText('자료구조실습 강좌를 확인하고 있습니다. (1/2)');
  await expect(button).toBeDisabled();
  await behind(page);
  await fail(page);
  await front(page);
  await expect(summary.getByRole('status')).toContainText('사이버캠퍼스 주소를 찾을 수 없습니다');
  await expect(summary.getByRole('status')).toContainText(BEHIND);
  await expect(summary.locator('#setup-keep-open')).toHaveCount(0);
  await expect(button).toBeEnabled();
});

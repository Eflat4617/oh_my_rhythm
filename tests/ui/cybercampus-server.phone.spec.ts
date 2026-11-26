import { expect, test, type Page } from '@playwright/test';
import { answerDialogs, callCount, mockDesktop } from './fixture';
import { mockBackButton } from './phone-fixture';
import { mockAndroid } from './android-fixture';
import { finishServerFetch, mockCybercampusServer, serverReachable, UNREACHABLE } from './cybercampus-server-fixture';
import { smallControls, smallText, wide } from './phone-measure';

// 설정 › 사이버캠퍼스 on a phone of a Rhythm 계정 whose server fetches (PHASE8-PLAN §2.8, B35): the pane says what
// comes from the server, the phone fetches nothing itself (no 새로고침 of its own, no "keep Rhythm open"), and
// the controls stay a thumb's size at 412 and 358 px.

const sources = [
  { id: 'cybercampus', name: '강의 공지', organization: '서강대학교 · 사이버캠퍼스', supported: true, subscribed: true, family: 'cybercampus' },
];
const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });

async function openPane(page: Page, onServer: boolean) {
  await mockDesktop(page, { extensions: { cybercampus: true }, cybercampusId: onServer ? null : '20261234', sourceList: sources });
  await mockCybercampusServer(page, { onServer });
  await mockBackButton(page);
  await mockAndroid(page);
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
  await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '설정', exact: true }).click();
  await page.getByRole('navigation', { name: '설정 항목', exact: true }).getByRole('button', { name: '사이버캠퍼스', exact: true }).click();
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('사이버캠퍼스');
}

for (const width of [412, 358]) {
  test(`the server fetches for the phone, which says so and fetches nothing itself (${width} px)`, async ({ page }) => {
    await page.setViewportSize({ width, height: 915 });
    await openPane(page, true);
    const group = page.getByRole('group', { name: '사이버캠퍼스 로그인' });
    await expect(page.locator('#cybercampus-server-line')).toHaveText('서버가 가져옵니다 · 아직 가져오지 않음');
    await expect(page.locator('#cybercampus-sync-first')).toHaveText('Rhythm 계정의 서버가 가져온 강의 공지와 과제·마감이 이 휴대폰에 옵니다. 첨부 파일은 공지를 열 때 서버에서 받습니다.');
    await expect(page.locator('.collect-bar')).toHaveCount(0);
    await group.getByRole('button', { name: '새로고침', exact: true }).click();
    await expect(page.locator('#cybercampus-server-line')).toContainText('서버가 가져오는 중');
    // The phone does not import: Android's network cut does not concern it.
    await expect(page.locator('#cybercampus-keep-open')).toHaveCount(0);
    await finishServerFetch(page);
    await expect(page.locator('#cybercampus-server-line')).toHaveText('서버가 가져옵니다 · 마지막 방금');
    expect(await callCount(page, 'archive_start')).toBe(0);
    await serverReachable(page, false);
    await group.getByRole('button', { name: '새로고침', exact: true }).click();
    await expect(group.getByRole('alert')).toHaveText(UNREACHABLE);
    expect(await smallControls(group)).toEqual([]);
    expect(await smallText(group)).toEqual([]);
    expect(await wide(page)).toBeLessThanOrEqual(0);
  });
}

test('a phone of the account hands its saved login over, and its import note goes', async ({ page }) => {
  await openPane(page, false);
  const group = page.getByRole('group', { name: '사이버캠퍼스 로그인' });
  await expect(page.locator('#cybercampus-sync-first')).toContainText('강의 공지와 첨부 파일은 동기화하지 않으니');
  await answerDialogs(page, 'ok');
  await group.getByRole('button', { name: '로그인을 서버에 맡기기' }).click();
  await expect(page.locator('#cybercampus-server-line')).toHaveText('서버가 가져옵니다 · 아직 가져오지 않음');
  await expect(page.locator('#cybercampus-sync-first')).toContainText('Rhythm 계정의 서버가 가져온');
  await group.getByRole('button', { name: '이 기기로 되돌리기' }).click();
  expect(await smallControls(group)).toEqual([]);
  expect(await smallText(group)).toEqual([]);
  expect(await wide(page)).toBeLessThanOrEqual(0);
});

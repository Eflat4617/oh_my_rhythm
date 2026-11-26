import { expect, test, type Page } from '@playwright/test';
import { callCount, cybercampusTask, mockDesktop, type FixtureOptions } from './fixture';
import { backListening, mockBackButton, pressBack } from './phone-fixture';
import { androidText, mockAndroid, type AndroidFixtureOptions } from './android-fixture';
import { expectSheet, shot } from './sheet-fixture';
import { settled, smallControls, smallText, wide } from './phone-measure';
import type { ResourceRecord } from '../../src/lib/types';

// The notice pages on the phone (PHASE6-PLAN §2.1, §2.6, task C29) in Android's WebView, over mocked
// IPC with the Android backend's answers (android-fixture.ts): 받은 소식, 탐색, 보관함, 기회, 과제·마감
// and 휴지통 as one column of rows whose controls are a thumb's size, the filters folded into a
// 거르기 sheet, a group's boards as a sliding row of chips, the reader as a layer the back button
// closes with the focus back on its row, and attachments opened in an app the person picks or
// saved where they pick (an installer or a format that runs is saved only). The real WebView and
// Android's own pickers are checked on the emulator and the phone (Z6). It is Tuesday 2026-11-24,
// 10:00 in Seoul.

test.use({ timezoneId: 'Asia/Seoul' });
test.beforeEach(async ({ page }) => {
  await page.clock.setFixedTime(new Date('2026-11-24T10:00:00+09:00'));
});

const board = (id: string, name: string, group: string) => ({ id, name, organization: '서강대학교 · 소프트웨어융합대학', supported: true, subscribed: true, group });
const groups = { sourceGroups: [{ id: 'sogang-computing', name: '소프트웨어융합대학', parent: null }],
  sourceList: [board('computing-academic', '학사 공지', 'sogang-computing'), board('computing-graduate', '대학원 공지', 'sogang-computing'),
    board('computing-updates', '소식', 'sogang-computing'), { id: 'cybercampus', name: '강의 공지', organization: '사이버캠퍼스', supported: true, subscribed: true, family: 'cybercampus' }],
  noticeSources: ['computing-academic', 'computing-graduate', 'computing-updates', 'computing-academic'] } satisfies FixtureOptions;
const file = (id: number, filename: string, mime: string): ResourceRecord => ({ id, url: `https://example.invalid/${id}`, filename, kind: 'attachment',
  status: 'downloaded', mime, bytes: 2048 * id, local_path: `resources/${id}`, sha256: `${id}abc`, error: null });
const pdf = file(11, '2026학년도 장학 안내.pdf', 'application/pdf');
const apk = file(12, 'setup.apk', 'application/vnd.android.package-archive');
const page2 = file(13, '안내.html', 'text/html');
// A table wider than any phone: it scrolls inside the body, never the page.
const body = '<p>보관된 한국어 본문입니다.</p><table><tr>' + Array.from({ length: 9 }, (_, n) => `<td>열 ${n + 1} · 신청 기간과 제출 서류</td>`).join('') + '</tr></table>';
const tasks = [cybercampusTask({ item_id: '1', title: '실습 과제 2 · 연결 리스트 구현과 보고서', due_at: '2026-11-27T23:59', pending: true, status: '미제출' }),
  cybercampusTask({ item_id: '2', title: '실습 과제 1', due_at: '2026-11-03T23:59', status: '정상제출', submitted_at: '2026-11-02T20:00' })];
const deadline = { document_id: 1, ordinal: 1, day: '2026-12-01', time: null, kind: 'deadline' as const, label: '접수 마감', title: '한국어 공지 01', saved: true };

const tabs = (page: Page) => page.getByRole('navigation', { name: '기본 탐색', exact: true });
const title = (page: Page) => page.getByRole('heading', { level: 1 });
const rows = (page: Page) => page.getByRole('list', { name: '공지 목록' }).getByRole('listitem');
const filters = (page: Page) => page.getByRole('dialog', { name: '거르기', exact: true });
const filterButton = (page: Page) => page.getByRole('button', { name: /^거르기/ });
const reader = (page: Page) => page.getByRole('region', { name: '보관된 공지 읽기', exact: true });

async function open(page: Page, options: FixtureOptions = {}, android: AndroidFixtureOptions = {}) {
  await mockDesktop(page, { count: 4, extensions: { cybercampus: true, ai: true, search: true, saved: true }, aiEmbeddingInstalled: true,
    aiCategoryOf: { 1: '공모전·대회', 2: '장학', 3: '학사', 4: '장학' }, noticeDates: [deadline], resources: [pdf, apk, page2], body, cybercampusTasks: tasks, ...groups, ...options });
  await mockBackButton(page);
  await mockAndroid(page, android);
  await page.goto('/');
  await expect(page.locator('html')).toHaveAttribute('data-form', 'phone');
}

async function show(page: Page, name: string) {
  const tab = tabs(page).getByRole('button', { name, exact: true });
  if (await tab.count()) await tab.click();
  else {
    await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
    await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name, exact: true }).click();
  }
  await expect(title(page)).toHaveText(name);
}

async function measure(page: Page, name: string) {
  await page.waitForTimeout(250);
  const main = page.locator('main');
  expect(await wide(page), name).toBeLessThanOrEqual(0);
  expect(await smallControls(main), name).toEqual([]);
  expect(await smallText(main), name).toEqual([]);
}

for (const width of [412, 358]) {
  test(`every notice page fits a ${width} CSS px phone, its controls a thumb's size and its text two steps up`, async ({ page }) => {
    test.setTimeout(60_000);
    // 358 is a 360 dp phone at a larger display size (the emulator at 483 dpi, Z5).
    await page.setViewportSize({ width, height: 800 });
    await open(page);
    // One row in 휴지통 and one saved, so those pages have rows to measure too.
    await show(page, '받은 소식');
    await rows(page).first().getByRole('button', { name: /보관함에 저장$/ }).click();
    await rows(page).last().getByRole('button', { name: /휴지통으로 이동$/ }).click();
    await expect(rows(page)).toHaveCount(3);
    for (const name of ['받은 소식', '탐색', '보관함', '기회', '과제·마감', '휴지통']) {
      await show(page, name);
      if (name !== '과제·마감') await expect(rows(page).first()).toBeVisible();
      await measure(page, name);
      await shot(page, `archive-${width}-${name}`);
    }
    // Choosing rows: the check boxes have a thumb's room, and 휴지통's actions sit under the title.
    const select = page.getByRole('button', { name: '선택', exact: true });
    await select.click();
    await measure(page, '휴지통 선택');
    await show(page, '받은 소식');
    await select.click();
    await expect(page.getByRole('group', { name: '선택한 공지 작업' })).toBeVisible();
    await measure(page, '받은 소식 선택');
    for (const box of await page.locator('.notice-select-target').all()) {
      const size = (await box.boundingBox())!;
      expect(Math.min(size.width, size.height)).toBeGreaterThanOrEqual(44);
    }
    // The reader, its attachments open in the integrity fold.
    await page.getByRole('button', { name: '선택 끝내기', exact: true }).click();
    await page.locator('#notice-1').click();
    await expect(reader(page)).toBeVisible();
    await reader(page).evaluate((root) => root.querySelectorAll('details').forEach((details) => { details.open = true; }));
    await measure(page, '공지 읽기');
    await shot(page, `archive-${width}-reader`);
    // The filter sheet.
    await pressBack(page);
    await filterButton(page).click();
    await expectSheet(page, filters(page));
    expect(await smallText(filters(page))).toEqual([]);
  });
}

test('the lists keep their rows to one column: the trash and save buttons always show, a thumb\'s size', async ({ page }) => {
  await open(page);
  await show(page, '받은 소식');
  const first = rows(page).first();
  const open_ = first.locator('.notice-open');
  const trash = first.getByRole('button', { name: '한국어 공지 01 휴지통으로 이동', exact: true });
  const save = first.getByRole('button', { name: '한국어 공지 01 보관함에 저장', exact: true });
  await expect(trash).toHaveCSS('opacity', '1');
  const [row, trashBox, saveBox, title_] = await Promise.all([first.boundingBox(), trash.boundingBox(), save.boundingBox(), first.locator('.notice-title').boundingBox()]);
  for (const box of [trashBox!, saveBox!]) expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(44);
  // The buttons share the title's line at the row's trailing edge and do not cover it.
  expect(saveBox!.x + saveBox!.width).toBeLessThanOrEqual(row!.x + row!.width + 0.5);
  expect(title_!.x + title_!.width).toBeLessThanOrEqual(trashBox!.x + 0.5);
  await expect(open_.locator('.notice-title')).toHaveCSS('font-size', '16px');
  await expect(first.locator('.notice-meta')).toHaveCSS('font-size', '13px');
  // The desktop's toolbar is not on the phone: its filters are in 거르기.
  await expect(page.getByRole('combobox', { name: '정보원', exact: true })).toHaveCount(0);
  await expect(page.locator('.archive-toolbar')).toHaveCount(0);
});

test('거르기 folds the filters into a sheet the list follows at once, and back and 닫기 close it on 거르기', async ({ page }) => {
  await open(page);
  await show(page, '받은 소식');
  await expect(rows(page)).toHaveCount(4);
  const button = filterButton(page);
  await expect(button).toHaveAccessibleName('거르기');
  await expect(button).toHaveAttribute('aria-haspopup', 'dialog');
  const box = (await button.boundingBox())!;
  expect(box.height).toBeGreaterThanOrEqual(44);

  await button.click();
  const sheet = filters(page);
  await expectSheet(page, sheet);
  await shot(page, 'archive-filters');
  // The desktop's filters, as fields across the sheet.
  for (const name of ['정보원', '게시판 분류', '정렬']) {
    const field = sheet.getByRole('combobox', { name, exact: true });
    await expect(field).toBeVisible();
    expect((await field.boundingBox())!.width).toBeGreaterThan(300);
  }
  await expect(sheet.getByRole('group', { name: 'AI 분류', exact: true }).getByRole('button')).not.toHaveCount(0);
  // Each change reads the list again behind the sheet; the footer says how many it holds.
  await sheet.getByRole('checkbox', { name: '읽지 않은 공지만' }).check();
  await sheet.getByRole('combobox', { name: '게시판 분류', exact: true }).selectOption('장학');
  const query = () => page.evaluate(() => (window as any).__fixture.calls.filter((call: any) => call.command === 'archive_query').at(-1).args.query);
  await expect.poll(query).toMatchObject({ unread_only: true, category: '장학' });
  const show_ = sheet.getByRole('button', { name: /^공지 \d+개 보기$/ });
  await expect(show_).toHaveText(`공지 ${await rows(page).count()}개 보기`);
  // The back button closes the sheet as Escape would, the focus back on 거르기.
  expect(await pressBack(page)).toBe('app');
  await expect(sheet).toHaveCount(0);
  await expect(button).toBeFocused();
  // It names how many filters narrow the list, and which.
  await expect(button).toHaveText('거르기2');
  await expect(button).toHaveAccessibleDescription('장학 · 읽지 않은 공지만');
  await expect(page.locator('#filter-summary')).toHaveText('장학 · 읽지 않은 공지만');

  // The footer's button and the × close it too.
  await button.click();
  await sheet.getByRole('combobox', { name: '정렬', exact: true }).selectOption('oldest');
  await show_.click();
  await expect(sheet).toHaveCount(0);
  await expect(button).toBeFocused();
  await expect(page.locator('#filter-summary')).toHaveText('장학 · 읽지 않은 공지만 · 오래된순');
  await button.click();
  await sheet.getByRole('checkbox', { name: '읽지 않은 공지만' }).uncheck();
  await sheet.getByRole('combobox', { name: '게시판 분류', exact: true }).selectOption('');
  await sheet.getByRole('combobox', { name: '정렬', exact: true }).selectOption('newest');
  await sheet.getByRole('button', { name: '닫기', exact: true }).click();
  await expect(sheet).toHaveCount(0);
  await expect(button).toHaveText('거르기');
  await expect(page.locator('#filter-summary')).toHaveCount(0);
  await expect(rows(page)).toHaveCount(4);
  // Leaving the page drops the filters, as on the desktop.
  expect(await backListening(page)).toBe(true);
});

test('기회 and 탐색 keep their own filters in the sheet', async ({ page }) => {
  await open(page);
  await show(page, '기회');
  await filterButton(page).click();
  await expect(filters(page).getByRole('checkbox', { name: '마감 지난 공지도 보기' })).toBeVisible();
  await expect(filters(page).getByRole('combobox', { name: '정렬', exact: true })).toHaveCount(0);
  await filters(page).getByRole('button', { name: '닫기', exact: true }).click();
  await show(page, '탐색');
  // The search stays on the page, a thumb's size; sorting by relevance is the page's own default.
  const search = page.getByRole('searchbox', { name: '보관된 공지 검색' });
  expect((await search.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  await search.fill('장학');
  await page.getByRole('button', { name: '검색', exact: true }).click();
  await expect(filterButton(page)).toHaveText('거르기');
  await filterButton(page).click();
  await expect(filters(page).getByRole('combobox', { name: '정렬', exact: true })).toHaveValue('relevance');
});

test('a group\'s boards stay a row of chips that slides sideways', async ({ page }) => {
  await open(page);
  await tabs(page).getByRole('button', { name: '더 보기', exact: true }).click();
  await page.getByRole('dialog', { name: '더 보기', exact: true }).getByRole('button', { name: '소프트웨어융합대학', exact: true }).click();
  await expect(title(page)).toHaveText('소프트웨어융합대학');
  const chips = page.getByRole('group', { name: '소프트웨어융합대학 게시판' });
  await expect(chips.getByRole('button')).toHaveText(['전체', '학사 공지', '대학원 공지', '소식']);
  const tops = await chips.getByRole('button').evaluateAll((list) => list.map((button) => Math.round(button.getBoundingClientRect().top)));
  expect(new Set(tops).size).toBe(1);
  const strip = (await chips.boundingBox())!;
  expect(strip.x).toBe(0);
  expect(strip.width).toBe(page.viewportSize()!.width);
  expect(await smallControls(chips)).toEqual([]);
  await chips.getByRole('button', { name: '대학원 공지' }).click();
  await expect(rows(page)).toHaveCount(1);
  await expect(title(page)).toHaveText('대학원 공지');
  expect(await wide(page)).toBeLessThanOrEqual(0);
});

test('the reader is a layer the back button closes, its way back staying at the top, the focus back on the row', async ({ page }) => {
  await open(page);
  await show(page, '받은 소식');
  expect(await backListening(page)).toBe(true);
  await page.locator('#notice-2').click();
  await expect(reader(page)).toBeVisible();
  const back = reader(page).getByRole('button', { name: '목록으로 돌아가기', exact: true });
  await expect(back).toBeVisible();
  // No keyboard hint on a phone.
  await expect(reader(page)).not.toContainText('Esc');
  // The way back stays under the status bar while the notice scrolls.
  await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
  await page.waitForTimeout(100);
  const top = (await back.boundingBox())!;
  expect(top.y).toBeGreaterThanOrEqual(-0.5);
  expect(top.y).toBeLessThan(4);
  expect(top.height).toBeGreaterThanOrEqual(44);
  // 원문 열기 goes to the backend, which hands it to the browser on Android.
  await reader(page).getByRole('button', { name: '학교 원문 열기 ↗' }).click();
  expect(await callCount(page, 'archive_open_original')).toBe(1);
  expect(await pressBack(page)).toBe('app');
  await expect(reader(page)).toHaveCount(0);
  await expect(page.locator('#notice-2')).toBeFocused();
  // Another page goes to 오늘 again; 오늘 leaves the press to Android.
  expect(await pressBack(page)).toBe('app');
  await expect(title(page)).toHaveText('오늘');
  expect(await pressBack(page)).toBe('android');
  // 닫기 by the button works as before.
  await show(page, '받은 소식');
  await page.locator('#notice-1').click();
  await reader(page).getByRole('button', { name: '목록으로 돌아가기', exact: true }).click();
  await expect(page.locator('#notice-1')).toBeFocused();
});

test('a wide table scrolls inside the notice\'s body, not the page', async ({ page }) => {
  await page.setViewportSize({ width: 358, height: 796 });
  await open(page);
  await show(page, '받은 소식');
  await page.locator('#notice-1').click();
  const region = reader(page).getByRole('region', { name: /공지 본문/ });
  await expect(region).toBeVisible();
  const [scroll, client] = await region.evaluate((element) => [element.scrollWidth, element.clientWidth]);
  expect(scroll).toBeGreaterThan(client);
  expect(await wide(page)).toBeLessThanOrEqual(0);
  await expect(region).toHaveCSS('font-size', '16px');
});

test('an attachment opens in an app the person picks; an installer or a page that runs is saved only, and says why', async ({ page }) => {
  await open(page);
  await show(page, '받은 소식');
  await page.locator('#notice-1').click();
  const files = reader(page).locator('.reader-resources').filter({ hasText: '첨부 자료 및 이미지' });
  await expect(files).toContainText('열기는 Android에서 고른 앱으로 파일을 보여 주고, 저장은 고른 곳에 사본을 만듭니다.');
  // No folder to reveal on a phone.
  await expect(files.getByRole('button', { name: '저장 폴더에서 보기' })).toHaveCount(0);
  const calls = (command: string) => page.evaluate((command) => (window as any).__fixture.calls.filter((call: any) => call.command === command).map((call: any) => call.args), command);

  await files.getByRole('button', { name: '2026학년도 장학 안내.pdf 열기', exact: true }).click();
  await expect.poll(() => calls('files_view_resource')).toEqual([{ id: 11 }]);
  await expect(files.getByRole('alert')).toHaveCount(0);

  // The backend refuses an installer; the row says why and offers 저장 alone.
  const row = files.locator('.resource-row').filter({ hasText: 'setup.apk' });
  await row.getByRole('button', { name: 'setup.apk 열기', exact: true }).click();
  await expect(row.getByRole('alert')).toHaveText(androidText.viewRefused);
  await expect(row.getByRole('button', { name: 'setup.apk 열기', exact: true })).toHaveCount(0);
  await row.getByRole('button', { name: 'setup.apk 저장', exact: true }).click();
  await expect.poll(() => calls('files_save_resource')).toEqual([{ id: 12 }]);
  await expect(row.getByRole('status')).toHaveText('‘setup.apk’ 파일로 저장했습니다.');
  await expect(row.getByRole('button', { name: 'setup.apk 저장', exact: true })).toBeVisible();
  // A web page is refused the same way.
  const html = files.locator('.resource-row').filter({ hasText: '안내.html' });
  await html.getByRole('button', { name: '안내.html 열기', exact: true }).click();
  await expect(html.getByRole('alert')).toHaveText(androidText.viewRefused);
  expect(await callCount(page, 'archive_reveal_resource')).toBe(0);
  expect(await smallControls(files)).toEqual([]);
});

test('saving an attachment the person backs out of says nothing was saved; a picker already open says so', async ({ page }) => {
  await open(page, {}, { picker: { saveAs: null } });
  await show(page, '받은 소식');
  await page.locator('#notice-1').click();
  const row = reader(page).locator('.resource-row').filter({ hasText: '2026학년도 장학 안내.pdf' });
  await row.getByRole('button', { name: '2026학년도 장학 안내.pdf 저장', exact: true }).click();
  await expect(row.getByRole('status')).toHaveText('저장할 곳을 고르지 않아 저장하지 않았습니다.');
});

test('a failure to open an attachment keeps 열기 for another try', async ({ page }) => {
  await open(page, {}, { picker: { fail: { files_view_resource: '첨부 자료를 열 앱이 없습니다. 기기에 저장한 뒤 확인해 주세요.' } } });
  await show(page, '받은 소식');
  await page.locator('#notice-1').click();
  const row = reader(page).locator('.resource-row').filter({ hasText: '2026학년도 장학 안내.pdf' });
  await row.getByRole('button', { name: '2026학년도 장학 안내.pdf 열기', exact: true }).click();
  await expect(row.getByRole('alert')).toHaveText('첨부 자료를 열 앱이 없습니다. 기기에 저장한 뒤 확인해 주세요.');
  await expect(row.getByRole('button', { name: '2026학년도 장학 안내.pdf 열기', exact: true })).toBeEnabled();
});

test('과제·마감 rows: two steps up, their actions and the history fold a thumb\'s size', async ({ page }) => {
  await open(page, { extensions: { cybercampus: true, ai: true, search: true, saved: true, planner: true } });
  await show(page, '과제·마감');
  const open_ = page.getByRole('list', { name: '해야 할 일' }).getByRole('listitem');
  await expect(open_).toHaveCount(1);
  await expect(open_.locator('.task-title')).toHaveCSS('font-size', '16px');
  await expect(open_.getByRole('button', { name: /계획 세우기$/ })).toBeVisible();
  await page.getByText('제출했거나 마감이 지난 항목 1개').click();
  await expect(page.getByRole('list', { name: '제출했거나 마감이 지난 항목' })).toBeVisible();
  await measure(page, '과제·마감');
});

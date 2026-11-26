import { expect, type Locator, type Page } from '@playwright/test';
import { settled } from './phone-fixture';

// The phone's full-screen sheets (app.css .sheet, PHASE6-PLAN §2.1): what every dialog keeps on the
// phone. Phone specs call it on an open dialog.

/** The whole screen, the × in the title row as the only 닫기, nothing wider than the phone, and the ×, the footer's buttons and the fields at 44 px or more. */
export async function expectSheet(page: Page, dialog: Locator) {
  await expect(dialog).toBeVisible();
  const sized = dialog.locator('.sheet-close, .sheet-foot button, .sheet-body :is(input:not([type=checkbox], [type=radio]), select)');
  // Measured once nothing moves them (phone-fixture.ts settled).
  await settled(dialog);
  await settled(sized);
  const viewport = page.viewportSize()!;
  expect(await dialog.boundingBox()).toEqual({ x: 0, y: 0, width: viewport.width, height: viewport.height });
  const close = dialog.getByRole('button', { name: '닫기', exact: true });
  await expect(close).toHaveCount(1);
  const head = (await dialog.locator('.sheet-head').boundingBox())!;
  const x = (await close.boundingBox())!;
  expect(x.y).toBeGreaterThanOrEqual(head.y);
  expect(x.y + x.height).toBeLessThanOrEqual(head.y + head.height);
  expect(await dialog.evaluate((element) => [element, ...element.querySelectorAll('.sheet-body')]
    .filter((part) => part.scrollWidth > part.clientWidth).map((part) => part.className))).toEqual([]);
  expect(await sized.evaluateAll((elements) => elements
    .filter((element) => element.getClientRects().length)
    .map((element) => ({ name: element.getAttribute('aria-label') ?? element.textContent?.trim(), box: element.getBoundingClientRect() }))
    .filter(({ box }) => box.height < 44 || box.width < 44)
    .map(({ name, box }) => `${name}: ${Math.round(box.width)}×${Math.round(box.height)}`))).toEqual([]);
}

/** The footer's bottom edge: the sheet's actions sit at the bottom of the screen. */
export async function footBottom(dialog: Locator): Promise<number> {
  const box = (await dialog.locator('.sheet-foot:visible').last().boundingBox())!;
  return box.y + box.height;
}

/** With RHYTHM_PHONE_SHOTS set to a folder, a screenshot to look at (nothing is compared). */
export async function shot(page: Page, name: string) {
  const folder = process.env.RHYTHM_PHONE_SHOTS;
  if (folder) await page.screenshot({ path: `${folder}/${name}.png` });
}

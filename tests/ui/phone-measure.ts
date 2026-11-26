import type { Locator, Page } from '@playwright/test';

// Measures for the phone's screens (PHASE6-PLAN §2.2): a thumb's size, the smallest text, the
// phone's width.

/** The visible controls under `scope` smaller than a thumb (44 px, less half a pixel for rounding). */
export function smallControls(scope: Locator) {
  return scope.evaluate((root) => [...root.querySelectorAll('button, input:not([type=checkbox], [type=radio], [type=hidden]), select, summary, textarea')]
    .filter((element) => element.getClientRects().length && getComputedStyle(element).visibility !== 'hidden')
    .map((element) => ({ name: element.getAttribute('aria-label') ?? element.textContent?.trim().slice(0, 30), box: element.getBoundingClientRect() }))
    .filter(({ box }) => box.width < 43.5 || box.height < 43.5)
    .map(({ name, box }) => `${name}: ${Math.round(box.width)}×${Math.round(box.height)}`));
}

/** The visible text under `scope` set below 13 px, the phone's smallest (two steps over the desktop's). A drawing's own text (the seat map's numbers, which its zoom scales) is not counted. */
export function smallText(scope: Locator) {
  return scope.evaluate((root) => [...root.querySelectorAll('*')]
    .filter((element) => !element.closest('svg'))
    .filter((element) => element.getClientRects().length && [...element.childNodes].some((node) => node.nodeType === Node.TEXT_NODE && node.textContent!.trim()))
    .filter((element) => parseFloat(getComputedStyle(element).fontSize) < 13)
    .map((element) => `${element.textContent!.trim().slice(0, 24)}: ${getComputedStyle(element).fontSize}`));
}

/** How far the page is wider than the phone (0 or less when it fits). */
export function wide(page: Page) {
  return page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
}

/** Waits for the element's own transitions (a sheet's entry) to end. */
export function settled(target: Locator) {
  return target.evaluate((element) => Promise.all(element.getAnimations().map((animation) => animation.finished)).then(() => undefined));
}

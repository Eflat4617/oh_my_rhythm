import type { Locator, Page } from '@playwright/test';

// Android's back button over the mocked IPC (PHASE6-PLAN §2.1, lib/back.ts). Tauri's AppPlugin hands
// a press to the page while a `back-button` listener is registered (plugin:app|register_listener with
// a channel) and otherwise does Android's own thing, which sends the app to the background. This wraps
// the IPC internals mockDesktop installed, so call it after mockDesktop.
export async function mockBackButton(page: Page) {
  await page.addInitScript(() => {
    const pageWindow = window as any;
    const internals = pageWindow.__TAURI_INTERNALS__;
    const fixture = pageWindow.__fixture;
    if (!internals || !fixture) throw new Error('mockBackButton needs mockDesktop first');
    const callbacks = new Map<number, (message: unknown) => void>();
    const transform = internals.transformCallback;
    internals.transformCallback = (callback: (message: unknown) => void, once?: boolean) => {
      const id = transform(callback, once);
      callbacks.set(id, callback);
      return id;
    };
    let channel: number | null = null;
    let index = 0;
    const invoke = internals.invoke;
    internals.invoke = async (command: string, args: any = {}) => {
      if (command === 'plugin:app|register_listener' && args.event === 'back-button') {
        fixture.calls.push({ command, args: { event: args.event } });
        channel = args.handler.id;
        index = 0;
        return null;
      }
      if (command === 'plugin:app|remove_listener' && args.event === 'back-button') {
        fixture.calls.push({ command, args: { event: args.event } });
        if (args.channelId === channel) channel = null;
        return null;
      }
      return invoke(command, args);
    };
    pageWindow.__backButton = {
      press(): 'app' | 'android' {
        if (channel === null) return 'android';
        callbacks.get(channel)?.({ message: { canGoBack: false }, index: index++ });
        return 'app';
      },
      listening: () => channel !== null,
    };
  });
}

/** Presses Android's back button: 'app' when the page took the press, 'android' when Android kept it. */
export function pressBack(page: Page): Promise<'app' | 'android'> {
  return page.evaluate(() => (window as any).__backButton.press());
}

/**
 * Waits until no transition moves these elements or what holds them. A box read mid-transition is
 * mapped through a fractional translate and can come out a hair under its laid-out size: the 44 px
 * 닫기 of 더 보기 read 43.99997 px tall while the sheet flew in (`in:fly`), its layout 44 px all
 * along. Sizes are checked on what the screen settles on; endless animations are not waited for.
 */
export async function settled(locator: Locator) {
  await locator.evaluateAll(async (elements) => {
    const moving = new Set<Animation>();
    for (const element of elements) {
      for (let node: Element | null = element; node; node = node.parentElement) {
        for (const animation of node.getAnimations()) {
          if (Number.isFinite(Number(animation.effect?.getComputedTiming().endTime))) moving.add(animation);
        }
      }
    }
    await Promise.all([...moving].map((animation) => animation.finished.catch(() => undefined)));
  });
}

/** Whether the page listens to the back button now (it does only while it has something to close). */
export function backListening(page: Page): Promise<boolean> {
  return page.evaluate(() => (window as any).__backButton.listening());
}

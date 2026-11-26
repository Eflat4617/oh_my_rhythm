// The Android back button on the phone shell (PHASE6-PLAN §2.1, DECISIONS D57, D58). A press closes
// the topmost layer: an open popover, then a modal dialog through its own cancel path (the one Escape
// takes, with any confirmation it asks), then the layers screens register here, the newest first (a
// settings pane, 공지 읽기 …), and last the base the shell sets (another page goes back to 오늘).
// With nothing to close the press stays Android's own and the app goes to the background: Tauri
// hands every press to a listener while one is registered (its AppPlugin), so the listener is
// registered only while something can be closed. The desktop never connects it.

export type BackPress = () => void;
export type BackListener = { unregister: () => Promise<unknown> };
/** Registers the press handler with the platform, as `onBackButtonPress` from `@tauri-apps/api/app` does. */
export type BackSubscribe = (press: BackPress) => Promise<BackListener>;

const layers: (() => void)[] = [];
let base: (() => void) | null = null;
let subscribe: BackSubscribe | null = null;
let listener: BackListener | null = null;
let syncing = false;
let refused = false;

/** Adds a layer that the back button closes before the ones under it; the returned function removes it. */
export function backLayer(close: () => void): () => void {
  const entry = () => close();
  layers.push(entry);
  changed();
  return () => {
    const index = layers.lastIndexOf(entry);
    if (index >= 0) layers.splice(index, 1);
    changed();
  };
}

/** What a press does once no layer is open (the shell: another page goes to 오늘), or null to leave it to Android. */
export function backBase(handle: (() => void) | null) {
  base = handle;
  changed();
}

// The last open one in document order: a nested popover or dialog follows the one that opened it.
function topmost<T extends Element>(selector: string): T | null {
  try {
    const found = document.querySelectorAll<T>(selector);
    return found.length ? found[found.length - 1] : null;
  } catch {
    return null; // An engine without :popover-open has no popover open.
  }
}

export function canGoBack(): boolean {
  return Boolean(topmost(':popover-open') || topmost('dialog[open]') || layers.length || base);
}

/** Closes the topmost layer; false when there was none, which leaves the press to Android. */
export function goBack(): boolean {
  const popover = topmost<HTMLElement>(':popover-open');
  if (popover) {
    popover.hidePopover();
    return true;
  }
  const dialog = topmost<HTMLDialogElement>('dialog[open]');
  if (dialog) {
    // As Escape: the dialog's cancel handler runs its own close (or keeps it open while busy).
    if (dialog.dispatchEvent(new Event('cancel', { cancelable: true }))) dialog.close();
    return true;
  }
  const layer = layers[layers.length - 1];
  if (layer) {
    layer();
    return true;
  }
  if (base) {
    base();
    return true;
  }
  return false;
}

/**
 * Follows the back button through `next` while something can be closed. Popovers and dialogs are
 * found in the document, so their opening and closing is watched here; the returned function stops.
 */
export function connectBack(next: BackSubscribe): () => void {
  subscribe = next;
  const observer = new MutationObserver(changed);
  observer.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ['open'] });
  document.addEventListener('toggle', changed, true);
  changed();
  return () => {
    observer.disconnect();
    document.removeEventListener('toggle', changed, true);
    subscribe = null;
    changed();
  };
}

function changed() {
  if (subscribe || listener) void follow();
}

// One registration at a time: the wanted state is read again after each await.
async function follow() {
  if (syncing) return;
  syncing = true;
  try {
    for (;;) {
      const wanted = subscribe !== null && !refused && canGoBack();
      if (wanted && !listener) {
        try {
          listener = await subscribe!(press);
        } catch {
          refused = true; // Without the grant every press stays Android's.
        }
      } else if (!wanted && listener) {
        const current = listener;
        listener = null;
        await current.unregister().catch(() => { /* The next press finds nothing to close. */ });
      } else break;
    }
  } finally {
    syncing = false;
  }
}

function press() {
  goBack();
  changed();
}

// 나를 위한 소식's cards (task F1, DECISIONS U37): the summary line and the rules of the swipe, kept
// rune-free so tests/ui/pick-card.spec.ts checks them in Node. PickCard.svelte draws the card.

export type Side = 'interested' | 'not_interested';

/** How far a press moves before it is a swipe or something else, so a tap or a click stays one. */
export const SWIPE_SLOP = 10;
/** A swipe needs a clearly sideways start: its sideways distance at least this many times the vertical. */
export const SWIPE_SLANT = 1.2;
/** A flick commits below the distance: at least this fast (px/ms) at release and this far. */
export const FLICK_SPEED = 0.5;
export const FLICK_DISTANCE = 32;
/** The span (ms) the release speed is measured over. */
export const FLICK_WINDOW = 100;
/**
 * A touch that starts this close to the screen's side never swipes a card: with Android's gesture
 * navigation a slide from the edge is the system's back gesture, which takes the touch away.
 */
export const EDGE_GUARD = 32;
/** The characters the payload's excerpt holds at most (`substr(body_text, 1, 320)`, the feed's excerpt). */
export const EXCERPT_CHARS = 320;

/** What a press that has moved (dx, dy) is: still a press, a sideways swipe, or anything else (a scroll). */
export function swipeIntent(dx: number, dy: number): 'press' | 'swipe' | 'other' {
  const x = Math.abs(dx);
  const y = Math.abs(dy);
  if (x < SWIPE_SLOP && y < SWIPE_SLOP) return 'press';
  return x >= SWIPE_SLOP && x > y * SWIPE_SLANT ? 'swipe' : 'other';
}

/** The distance past which a released card commits: 30% of its width, from 64 to 120 px. */
export function swipeThreshold(width: number): number {
  return Math.min(120, Math.max(64, width * 0.3));
}

/** Where the card is drawn for a drag of dx: with the pointer up to the threshold, then at a third of the rest. */
export function swipeOffset(dx: number, width: number): number {
  const limit = swipeThreshold(width);
  const distance = Math.abs(dx);
  return Math.sign(dx) * (distance <= limit ? distance : limit + (distance - limit) / 3);
}

/** Whether a drag of dx would commit if released without speed. */
export function swipeArmed(dx: number, width: number): boolean {
  return Math.abs(dx) >= swipeThreshold(width);
}

/**
 * The side a released swipe takes, or null when the card goes back: past the threshold, or a flick
 * of at least FLICK_DISTANCE at FLICK_SPEED, unless the pointer was flicked back towards the start.
 */
export function swipeRelease(dx: number, velocity: number, width: number): Side | null {
  const direction = Math.sign(dx);
  if (!direction) return null;
  if (Math.sign(velocity) === -direction && Math.abs(velocity) >= FLICK_SPEED) return null;
  const flick = Math.abs(dx) >= FLICK_DISTANCE && velocity * direction >= FLICK_SPEED;
  return swipeArmed(dx, width) || flick ? (direction > 0 ? 'interested' : 'not_interested') : null;
}

/** The side a drag of dx is towards. */
export function swipeSide(dx: number): Side | null {
  return dx > 0 ? 'interested' : dx < 0 ? 'not_interested' : null;
}

/** The feedback a side sets, as its button does: the side, or none when the card has it already. */
export function sideFeedback(side: Side, current: string | null): Side | null {
  return current === side ? null : side;
}

/** The words behind a card swiped towards a side: what releasing it would do. */
export function sideLabel(side: Side, current: string | null): string {
  const name = side === 'interested' ? '관심 있음' : '관심 없음';
  return current === side ? `${name} 취소` : name;
}

/** What the status line says once a swipe's feedback is stored. */
export function feedbackSaid(title: string, feedback: string | null): string {
  if (feedback === 'interested') return `‘${title}’ 관심 있음으로 표시했습니다.`;
  if (feedback === 'not_interested') return `‘${title}’ 관심 없음으로 표시했습니다.`;
  return `‘${title}’ 관심 표시를 취소했습니다.`;
}

/**
 * A pick's summary line: the start of the stored body text (the feed's excerpt until the notice is
 * opened, then its body's), whitespace folded, a leading copy of the title dropped, and an ellipsis
 * when the payload cut it. Empty for a notice stored without body text (metadata only, images only).
 */
export function pickExcerpt(snippet: string, title: string): string {
  const fold = (value: string) => value.replace(/\s+/g, ' ').trim();
  let text = fold(snippet);
  const head = fold(title);
  if (head && text.startsWith(head)) text = text.slice(head.length).replace(/^[\s:·|\-–—]+/, '');
  if (!text) return '';
  return [...snippet].length >= EXCERPT_CHARS && !text.endsWith('…') ? `${text}…` : text;
}

/** The release speed (px/ms) from the pointer's recent positions, oldest first. */
export function releaseVelocity(samples: { t: number; x: number }[]): number {
  const last = samples.at(-1);
  if (!last) return 0;
  const first = samples.find((sample) => last.t - sample.t <= FLICK_WINDOW) ?? last;
  const span = last.t - first.t;
  return span > 0 ? (last.x - first.x) / span : 0;
}

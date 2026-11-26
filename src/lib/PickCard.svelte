<script lang="ts">
  // One card of 나를 위한 소식 (task F1, DECISIONS U37): the pick's title line, the start of its
  // body and the two feedback buttons, on a face that slides sideways under a finger or a mouse.
  // Released past the threshold (or flicked), right is 관심 있어요 and left 관심 없어요, exactly as
  // the button: `sideFeedback` gives both the same value, so a side the card already has clears it,
  // as pressing that button again does, and the words behind the card say so beforehand. Pointer
  // events carry touch, pen and mouse alike; the buttons stay for the keyboard and screen readers.
  import type { Attachment } from 'svelte/attachments';
  import { follows, settle } from './motion';
  import { EDGE_GUARD, pickExcerpt, releaseVelocity, sideFeedback, sideLabel, swipeArmed, swipeIntent, swipeOffset, swipeRelease, swipeSide, type Side } from './pick-card';
  import type { PersonalizedRecommendation } from './types';

  let { recommendation, pending, family, date, onopen, onfeedback }: {
    recommendation: PersonalizedRecommendation;
    /** A feedback write of this pick is running: its buttons and its swipe wait. */
    pending: boolean;
    family: string;
    date: string;
    onopen: () => void;
    /** `swiped` when the feedback came from a swipe, which the list announces. */
    onfeedback: (feedback: Side | null, swiped: boolean) => void;
  } = $props();

  const item = $derived(recommendation.item);
  const excerpt = $derived(pickExcerpt(item.snippet, item.title));

  // The face's offset while it follows the pointer, and what shows behind it.
  let offset = $state(0);
  let dragging = $state(false);
  // Reduced motion: the face stays put and the side shows as a tag over its edge.
  let still = $state(false);
  let reveal = $state<{ side: Side; label: string; armed: boolean } | null>(null);
  let settling = 0;

  const swipe: Attachment<HTMLDivElement> = (face) => {
    // `inert`: pressed while a write runs; it still swallows its click if it turns into a swipe, and moves nothing.
    let press: { id: number; x: number; y: number; width: number; samples: { t: number; x: number }[]; inert: boolean; swiped: boolean } | null = null;
    // A swipe ends in a click on what it started on (the card or a button); that click is the swipe's.
    let swallowUntil = 0;

    function down(event: PointerEvent) {
      swallowUntil = 0;
      if (press || !event.isPrimary || (event.pointerType === 'mouse' && event.button !== 0)) return;
      // Android's back gesture starts at the screen's side; a touch there is the system's, not the card's.
      if (event.pointerType !== 'mouse' && (event.clientX < EDGE_GUARD || event.clientX > window.innerWidth - EDGE_GUARD)) return;
      // Each sample is timed by its event (when the finger moved), not by when a busy page got to it: touches handled
      // late still read as the flick they were (task Z10, on the emulator).
      press = { id: event.pointerId, x: event.clientX, y: event.clientY, width: face.getBoundingClientRect().width, samples: [{ t: event.timeStamp, x: event.clientX }], inert: pending, swiped: false };
    }

    function move(event: PointerEvent) {
      if (!press || event.pointerId !== press.id) return;
      const dx = event.clientX - press.x;
      if (!dragging) {
        const intent = swipeIntent(dx, event.clientY - press.y);
        if (intent === 'press') return;
        // A scroll, or anything not clearly sideways, is left to the page.
        if (intent === 'other') { press = null; return; }
        press.swiped = true;
        if (press.inert) return;
        dragging = true;
        still = !follows();
        settling++;
        try { face.setPointerCapture(event.pointerId); } catch { /* the pointer is already gone */ }
      }
      const now = event.timeStamp;
      press.samples = [...press.samples.filter((sample) => now - sample.t <= 200), { t: now, x: event.clientX }];
      offset = still ? 0 : swipeOffset(dx, press.width);
      const side = swipeSide(dx);
      reveal = side ? { side, label: sideLabel(side, recommendation.feedback), armed: swipeArmed(dx, press.width) } : null;
    }

    function end(event: PointerEvent, released: boolean) {
      if (!press || event.pointerId !== press.id) return;
      const gesture = press;
      press = null;
      if (gesture.swiped) swallowUntil = performance.now() + 400;
      if (!dragging) return;
      const side = released ? swipeRelease(event.clientX - gesture.x, releaseVelocity([...gesture.samples, { t: event.timeStamp, x: event.clientX }]), gesture.width) : null;
      const from = offset;
      dragging = false;
      offset = 0;
      if (side && !pending) onfeedback(sideFeedback(side, recommendation.feedback), true);
      const token = ++settling;
      void settle(face, from).then(() => { if (token === settling) reveal = null; });
    }

    function click(event: MouseEvent) {
      if (performance.now() >= swallowUntil) return;
      swallowUntil = 0;
      event.preventDefault();
      event.stopPropagation();
    }

    const up = (event: PointerEvent) => end(event, true);
    const cancel = (event: PointerEvent) => end(event, false);
    // Taking the capture releases a touch's implicit one on the pressed element, whose lostpointercapture
    // bubbles here: only the face's own loss ends the swipe.
    const lost = (event: PointerEvent) => { if (event.target === face) end(event, false); };
    face.addEventListener('pointerdown', down);
    face.addEventListener('pointermove', move);
    face.addEventListener('pointerup', up);
    face.addEventListener('pointercancel', cancel);
    face.addEventListener('lostpointercapture', lost);
    face.addEventListener('click', click, true);
    return () => {
      face.removeEventListener('pointerdown', down);
      face.removeEventListener('pointermove', move);
      face.removeEventListener('pointerup', up);
      face.removeEventListener('pointercancel', cancel);
      face.removeEventListener('lostpointercapture', lost);
      face.removeEventListener('click', click, true);
    };
  };
</script>

<div class="pick-card" class:is-dragging={dragging} class:is-still={still}>
  {#if reveal}<div class={['pick-reveal', reveal.side === 'interested' ? 'to-interested' : 'to-not-interested']} class:armed={reveal.armed} aria-hidden="true">{reveal.label}</div>{/if}
  <div class="pick-face" style:transform={offset ? `translateX(${offset}px)` : undefined} {@attach swipe}>
    <button class="pick-open" id={`notice-${item.id}`} title={item.title} onclick={onopen}>
      <span class="pick-title"><span class="notice-read-dot" aria-hidden="true"></span><strong>{item.title}</strong><span class="sr-only">{item.is_read ? '읽음' : '읽지 않음'}</span></span>
      <span class="pick-meta">{#if recommendation.feedback}<span class="pick-feedback">{recommendation.feedback === 'interested' ? '관심' : '관심 없음'}</span>{/if}<span class={`board-swatch family-${family}`} aria-hidden="true"></span><span class="pick-source">{item.source_name}</span><time datetime={item.published_at}>{date}</time></span>
    </button>
    {#if excerpt}<p class="pick-excerpt">{excerpt}</p>{/if}
    <div class="recommendation-actions" role="group" aria-label={`${item.title} 추천 피드백`}>
      <button class="chip" aria-pressed={recommendation.feedback === 'interested'} disabled={pending} onclick={() => onfeedback(sideFeedback('interested', recommendation.feedback), false)}>관심 있어요</button>
      <button class="chip" aria-pressed={recommendation.feedback === 'not_interested'} disabled={pending} onclick={() => onfeedback(sideFeedback('not_interested', recommendation.feedback), false)}>관심 없어요</button>
    </div>
  </div>
</div>

// Two check scripts that walk one scenario together pass turns through a
// folder (PHASE6-PLAN §3, M1: scripts/android-app-check.mjs drives the Android
// app on the emulator and scripts/real-app-check.mjs the Linux development app
// beside it). Each side writes <side>-<name>.json when it reaches a point of
// the scenario and waits for the other side's file; a side that stops writes
// <side>-failed.json, so the other stops waiting at once instead of at its
// timeout. Files are written whole (a temporary name renamed into place), so
// a reader never sees half of one.
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';

const NAME = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;

function checked(kind, value) {
  if (!NAME.test(value)) throw new Error('A rendezvous ' + kind + ' is lowercase words joined by hyphens, not ' + JSON.stringify(value));
  return value;
}

export function rendezvousFile(dir, side, name) {
  return join(dir, checked('side', side) + '-' + checked('point', name) + '.json');
}

export function rendezvous(dir, side, peer, { now = Date.now, wait = sleep } = {}) {
  checked('side', side);
  checked('side', peer);
  if (side === peer) throw new Error('The two sides of a rendezvous need different names');
  mkdirSync(dir, { recursive: true });
  const put = (name, value) => {
    const path = rendezvousFile(dir, side, name);
    writeFileSync(path + '.part', JSON.stringify(value, null, 2) + '\n');
    renameSync(path + '.part', path);
  };
  const read = (path) => JSON.parse(readFileSync(path, 'utf8'));
  return {
    dir,
    // This side reached the point; data goes to the other side.
    signal(name, data = {}) {
      if (name === 'failed') throw new Error('"failed" is fail()\'s');
      put(name, { at: new Date(now()).toISOString(), data });
    },
    // This side stopped: the other side's wait() throws instead of waiting on. The first reason stays.
    fail(detail) {
      if (existsSync(rendezvousFile(dir, side, 'failed'))) return;
      try { put('failed', { at: new Date(now()).toISOString(), detail: String(detail) }); } catch { /* a stopping run goes on stopping */ }
    },
    // The other side's data for the point, once it has reached it.
    async wait(name, { timeout = 10 * 60000, interval = 500 } = {}) {
      const wanted = rendezvousFile(dir, peer, name);
      const failed = rendezvousFile(dir, peer, 'failed');
      const until = now() + timeout;
      for (;;) {
        if (existsSync(wanted)) return read(wanted).data;
        if (existsSync(failed)) throw new Error('The ' + peer + ' side stopped before "' + name + '": ' + read(failed).detail);
        if (now() > until) throw new Error('The ' + peer + ' side did not reach "' + name + '" in ' + Math.round(timeout / 1000) + ' s');
        await wait(interval);
      }
    },
    // Whether the other side has reached the point (or stopped), without waiting.
    reached(name) {
      return existsSync(rendezvousFile(dir, peer, name));
    },
    stopped() {
      const failed = rendezvousFile(dir, peer, 'failed');
      return existsSync(failed) ? read(failed).detail : null;
    },
  };
}

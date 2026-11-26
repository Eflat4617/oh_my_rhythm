#!/usr/bin/env node
// The Android app on the emulator, step by step: the Android counterpart of
// scripts/real-app-check.mjs (docs/ANDROID.md "Checking the app",
// PHASE6-PLAN §2.8). It boots the emulator itself (no window, 2 GB, airplane
// mode, Asia/Seoul), installs the debug APK on a fresh profile, launches the
// app, reads and drives the page through the debug WebView's DevTools socket
// (forwarded with adb, spoken to with Node's built-in WebSocket), taps where
// the element is on the screen with `adb shell input tap`, checks the Rust side
// over the app's own IPC, and leaves a screenshot of the whole screen per step,
// results.json, the app's logcat lines and its console messages in --out. It
// shuts the emulator down at the end, whatever happened.
//
// `--scenario smoke`: 실행 (the phone shell, data-form=phone) → 건너뛰기 →
// 오늘 → the bottom tabs clear of the navigation bar → planner_today over IPC
// → the back button closing 더 보기, then 설정, with the app still in front →
// back from 오늘 leaving the app (Android's own back) → 다시 시작 (force-stop,
// as Android ends an app, and launch again: the profile stays and onboarding
// stays done) → no panic or fatal error in the app's logcat and no uncaught
// error in its console.
//
// `--scenario notifications` (B31, PHASE6-PLAN §2.4): a plan whose first block
// starts in about a quarter of an hour and a todo due a little later, made
// over IPC with the network off → 알림 권한 요청 and the system dialog's Allow →
// the OS holds both reminders as exact alarms (notification_schedule_status,
// dumpsys alarm) → the app swiped away in recents (its process ends, the
// alarms stay) → at the block's reminder time its notification is posted with
// no app on screen (dumpsys notification) → tapping it opens 오늘 pointing at
// that block → a reboot brings the todo's alarm back, and its notification
// comes at its time.
//
// N3's three (docs/ANDROID.md "Checking the app"): `--scenario files` saves a backup with
// the document picker, picks it again and inspects it, opens an attachment in another app and
// refuses an APK; `--scenario config` turns the screen, switches dark mode, the font size and
// the navigation mode with the page kept, and the display size with the activity relaunched;
// `--scenario restore` restores a backup, reads how the process ended (FORTIFY lines) and
// what the restore left. Commands no screen calls yet need a build that grants them.
//
// `--scenario background` (B33, PHASE6-PLAN §2.4): a feed on the host's loopback (the
// committed check feed, signed with RFC 8032's test key, which a debug build takes from
// check-feed.json in its data folder; adb reverse reaches it in airplane mode) brings a first
// notice → 학부 학사공지 subscribed and notifications on (all notices) → 백그라운드에서 계속
// 실행 switched on in 설정 › 알림·백그라운드: a dataSync foreground service and its notification →
// home, the screen off, Doze forced (dumpsys deviceidle force-idle) → the feed gains a new
// notice and its notification is posted with the screen still off → back from 오늘 leaves the
// app running → Android 15's six hours a day, shortened to one minute (device_config), stop
// the service and coming to the front starts it again → switched off: no service, no
// notification, no wake alarm.
//
// `--scenario background-measure [--minutes 60]` is the measurement docs/ANDROID.md describes
// ("Checking the app"): with 백그라운드에서 계속 실행 on, then off,
// the app is left in the background with the screen off for --minutes each, and the app's
// numbers of dumpsys batterystats (wake locks, wake-up alarms, foreground service time, CPU,
// network, the power estimate) and dumpsys netstats are read before and after each; their
// differences go into measure-summary.json. The emulator's battery numbers mean nothing.
//
// `--scenario m1` (PHASE6-PLAN §3, the first stem M1) runs the Linux
// development app beside the emulator: it starts `scripts/real-app-check.mjs
// --scenario m1` (which owns a sync server with accounts on the host's loopback
// and the account's invitation) and the two pass turns through <out>/rendezvous
// (scripts/rendezvous.mjs). The phone goes through the first run with 계획 and
// 알림·백그라운드 switched on and the notification permission granted, adds a
// task with the on-screen keyboard, starts the Rhythm 계정 with its invitation
// (adb reverse reaches the server in airplane mode; the debug build's
// check-account-server.txt names it) and merges through the native
// confirmation; the 노트북 logs in to the same account and merges, finds the task, writes a plan with 직접 쓰기 and approves it; the
// phone syncs and finds the block on 오늘, the OS holds its reminder, the app
// comes back from the background with a sync round, is swiped away, the
// reminder is posted at its time and tapping it opens 오늘 at the block; a
// focus started on it survives Android ending the app, is paused, resumed,
// ended and reviewed; the 노트북 reads the finished block and the review; with
// the phone paused both rename the task and the phone's conflict list shows
// its lost title; both disconnect. Its results.json ends with the desktop's
// (desktop/results.json, desktop/*.png).
//
// `--scenario cards` (the emulator only) is --part cards's swipes on 나를 위한 소식 with no network, to run as often
// as wanted: the check feed's notice and seven put into the profile make eight cards; each is swiped with adb's
// input swipe (right and left past the threshold, short of it and just past it, the same side again, a flick, a
// vertical slide that scrolls the page, and slides from inside the 32 px edge guard and from the screen's edge).
//
// `--scenario push` (N5, the emulator only; the APK built with Firebase values of the right form, docs/ANDROID.md
// "Server push"): the APK has PushService and no Firebase start-up provider, Rust gave the Kotlin half its words,
// a push key goes on the phone through the debug build's check receiver, then sealed pushes come through Firebase's
// own receiver as Google Play services sends them (adb root; else the check receiver): the golden notify with no app
// running shows on 공지, a key push with no app running shows the quiet 서버 작업 one, a tap brings the app to the
// front and the page hears the push's target, a second delivery, a flipped byte or another device's push shows
// nothing, key and sync go to the running app, the key before the last still opens, and off drops what comes.
//
//   node scripts/android.mjs build --target x86_64 [--validation]
//   node scripts/android-app-check.mjs [--scenario smoke] [--out <dir>] [--apk <path>]
//       [--avd <name>] [--port <n>] [--navigation gesture|buttons] [--timezone <zone>] [--density <dpi>]
//   node scripts/android-app-check.mjs --device <serial> --network-approved [--fresh] ...
//
// The whole run holds the machine's Android lock (~/.cache/omr-android.lock,
// DECISIONS D63), so it waits for a build or another emulator run, and it
// refuses to boot the emulator with less than 3 GiB of memory available. Every
// adb command names its device (-s): a phone paired for debugging is never
// touched by an emulator run. --device names a running device instead of
// booting one; nothing is started or shut down then. On a phone (a --device
// that is not an emulator) the APK must be the .validation build (DECISIONS
// U27), no setting of the phone is changed, the app's data is cleared only
// with --fresh, and because the phone keeps its network the run needs
// --network-approved (PHASE6-PLAN V2).
import { spawn, spawnSync } from 'node:child_process';
import { createServer } from 'node:http';
import { createCipheriv, createHash, randomBytes, randomUUID } from 'node:crypto';
import { closeSync, existsSync, mkdirSync, mkdtempSync, openSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync, writeSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { holdsLock } from './android.mjs';
import { rendezvous } from './rendezvous.mjs';

// The Kotlin namespace (gen/android/app/build.gradle.kts): the activity's class
// keeps it in the .validation build, whose package only adds the suffix.
export const NAMESPACE = 'io.github.eflat4617.ohmyrhythm';
export const ACTIVITY = NAMESPACE + '.MainActivity';
export const VALIDATION_SUFFIX = '.validation';
export const PACKAGES = [NAMESPACE, NAMESPACE + VALIDATION_SUFFIX];
export const DEFAULT_APK = 'src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk';
export const DEFAULT_PORT = 5584;
export const DEFAULT_AVD = 'rhythm-spike';
export const MIN_AVAILABLE_MEMORY = 3 * 1024 ** 3;
export const SCENARIOS = ['smoke', 'insets', 'notifications', 'm1', 'screens', 'files', 'config', 'restore', 'background', 'background-measure', 'live', 'plan', 'documents', 'release', 'cards', 'push'];
// The parts of --scenario live (PHASE6-PLAN V2; DECISIONS U33: on the emulator), in the order a run takes them.
export const LIVE_PARTS = ['look', 'account', 'feed', 'cards', 'notice', 'studium', 'picker', 'ai', 'campus', 'campus-watch', 'reads', 'reminder', 'numbers'];
// The parts that start from a clean profile (--fresh, and first in their run); the others go on with the profile there is.
const LIVE_FRESH = ['look', 'account', 'campus-watch'];
// What --part account does between 합치기 and 로그아웃, in this order (--account-steps picks some). Without it, Z11's five;
// feed, capture and pushes (task Z12) run when named, pushes after push and beside the desktop's --live-steps conflicts
// with the same --rendezvous.
export const ACCOUNT_STEPS = ['lists', 'classes', 'attachment', 'push', 'feed', 'capture', 'pushes', 'chatgpt'];
export const ACCOUNT_DEFAULT_STEPS = ['lists', 'classes', 'attachment', 'push', 'chatgpt'];
// The scenarios a phone runs: they change none of its settings. Every other one (insets, notifications, m1,
// files, config, restore, and any added later) changes the device's settings, reboots it or seeds its data:
// the emulator only.
export const PHONE_SCENARIOS = ['smoke', 'screens', 'live'];
const USAGE = 'usage: node scripts/android-app-check.mjs [--scenario ' + SCENARIOS.join('|') + '] [--out <dir>] [--apk <path>] '
  + '[--avd <name>] [--port <n>] [--navigation gesture|buttons] [--timezone <zone>] [--density <dpi>] [--minutes <n>] | [--device <serial> [--network-approved] [--fresh]]'
  + ' [--part <' + LIVE_PARTS.join('|') + '>[,…] [--server-env <path> --invite-env <path> --password-file <path> [--account-steps <steps>] [--forget-login]] [--key-file <path>] [--login-file <path>] [--clear-after]]';

export function parseArgs(argv) {
  const options = {
    scenario: 'smoke', out: null, apk: DEFAULT_APK, avd: null, port: DEFAULT_PORT, device: null,
    navigation: 'gesture', timezone: 'Asia/Seoul', fresh: false, networkApproved: false, density: null, minutes: 60,
    part: null, keyFile: null, loginFile: null, clearAfter: false,
    serverEnv: null, inviteEnv: null, passwordFile: null, forgetLogin: false, accountSteps: null, rendezvous: null, pushStates: null,
  };
  const valued = {
    '--scenario': 'scenario', '--out': 'out', '--apk': 'apk', '--avd': 'avd', '--port': 'port',
    '--device': 'device', '--navigation': 'navigation', '--timezone': 'timezone', '--density': 'density', '--minutes': 'minutes',
    '--part': 'part', '--key-file': 'keyFile', '--login-file': 'loginFile',
    '--server-env': 'serverEnv', '--invite-env': 'inviteEnv', '--password-file': 'passwordFile', '--account-steps': 'accountSteps',
    '--rendezvous': 'rendezvous', '--push-states': 'pushStates',
  };
  const flags = { '--fresh': 'fresh', '--network-approved': 'networkApproved', '--clear-after': 'clearAfter', '--forget-login': 'forgetLogin' };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (Object.hasOwn(valued, arg)) {
      const value = argv[index += 1];
      if (value === undefined || value.startsWith('--')) throw new Error(arg + ' needs a value.\n' + USAGE);
      options[valued[arg]] = value;
    } else if (Object.hasOwn(flags, arg)) {
      options[flags[arg]] = true;
    } else {
      throw new Error('Unexpected argument ' + arg + '.\n' + USAGE);
    }
  }
  if (!SCENARIOS.includes(options.scenario)) throw new Error('--scenario is ' + SCENARIOS.join(' or ') + '.');
  options.port = Number(options.port);
  // The emulator's console port; adb names it emulator-<port>.
  if (!Number.isInteger(options.port) || options.port < 5554 || options.port > 5682 || options.port % 2) {
    throw new Error('--port is an even number from 5554 to 5682 (the emulator console port).');
  }
  if (!['gesture', 'buttons'].includes(options.navigation)) throw new Error('--navigation is gesture or buttons.');
  // background-measure's time with the screen off, for each of on and off (docs/ANDROID.md).
  options.minutes = Number(options.minutes);
  if (!Number.isInteger(options.minutes) || options.minutes < 1 || options.minutes > 180) throw new Error('--minutes is a whole number of minutes, 1 to 180.');
  if (argv.includes('--minutes') && options.scenario !== 'background-measure') throw new Error('--minutes goes with --scenario background-measure.');
  // A larger display size: 483 dpi makes the 1080 px emulator a 358 CSS px phone (a 360 dp phone's width).
  if (options.density !== null) {
    options.density = Number(options.density);
    if (!Number.isInteger(options.density) || options.density < 120 || options.density > 640) throw new Error('--density is the emulator\'s dpi, 120 to 640.');
    if (options.device !== null) throw new Error('--density changes the emulator only.');
  }
  if (options.device === null && options.scenario !== 'live' && (options.fresh || options.networkApproved)) {
    throw new Error('--fresh and --network-approved go with --device: the emulator always starts on a fresh profile in airplane mode.');
  }
  if (options.device !== null && options.avd !== null) throw new Error('--avd boots an emulator; --device names a running one.');
  if (options.scenario === 'live') {
    options.parts = String(options.part ?? '').split(',').filter(Boolean);
    if (!options.parts.length || options.parts.some((part) => !LIVE_PARTS.includes(part))) throw new Error('--scenario live needs --part ' + LIVE_PARTS.join('|') + ' (several with commas).');
    const order = options.parts.map((part) => LIVE_PARTS.indexOf(part));
    if (order.some((at, index) => index && at <= order[index - 1])) throw new Error('--part takes each part once, in the order ' + LIVE_PARTS.join(', ') + '.');
    if (!options.networkApproved) throw new Error('--scenario live reaches the feed, the school, the AI or a sync server: --network-approved (PHASE6-PLAN V2).');
    if (options.parts.slice(1).some((part) => LIVE_FRESH.includes(part))) throw new Error('--part ' + LIVE_FRESH.join(' and ') + ' start from a clean profile: first in their run.');
    // look and account start clean; any other first part may (--fresh), to try it again from the start.
    if (LIVE_FRESH.includes(options.parts[0]) && !options.fresh) throw new Error('--part ' + options.parts[0] + ' starts from a clean profile: --fresh.');
  } else if (options.part !== null || options.clearAfter) {
    throw new Error('--part and --clear-after go with --scenario live.');
  }
  // What a part reads from outside, from files, so that no secret stands in an argument (ps shows them): the
  // account server's values, the AI key and the Cybercampus login.
  const parts = options.parts ?? [];
  const inputs = [['keyFile', '--key-file', ['ai']], ['loginFile', '--login-file', ['campus', 'campus-watch']],
    ['serverEnv', '--server-env', ['account']], ['inviteEnv', '--invite-env', ['account']], ['passwordFile', '--password-file', ['account']]];
  for (const [key, flag, users] of inputs) {
    const user = users.find((part) => parts.includes(part));
    if (options[key] !== null && !user) throw new Error(flag + ' goes with --part ' + users.join(' or ') + '.');
    if (options[key] === null && user) throw new Error('--part ' + user + ' needs ' + flag + '.');
  }
  if (options.forgetLogin && !parts.includes('account')) throw new Error('--forget-login goes with --part account.');
  if (options.accountSteps !== null) {
    if (!parts.includes('account')) throw new Error('--account-steps goes with --part account.');
    options.accountSteps = options.accountSteps.split(',').filter(Boolean);
    if (!options.accountSteps.length || options.accountSteps.some((name) => !ACCOUNT_STEPS.includes(name))) throw new Error('--account-steps takes ' + ACCOUNT_STEPS.join(', ') + ' (several with commas).');
  } else if (parts.includes('account')) options.accountSteps = [...ACCOUNT_DEFAULT_STEPS];
  // pushes meets the desktop's live run in a folder both name, and needs the registration push makes first.
  const pushes = options.accountSteps?.includes('pushes') ?? false;
  if (options.rendezvous !== null && !pushes) throw new Error('--rendezvous goes with --part account --account-steps pushes.');
  if (pushes && options.rendezvous === null) throw new Error('--account-steps pushes needs --rendezvous <dir>, the desktop run\'s.');
  if (pushes && !options.accountSteps.includes('push')) throw new Error('--account-steps pushes needs push (the server registration) before it.');
  // The app's state for each push, in order: behind (home) or killed (am kill, no process).
  if (options.pushStates !== null && !pushes) throw new Error('--push-states goes with --account-steps pushes.');
  if (pushes) {
    options.pushStates = (options.pushStates ?? 'behind,killed').split(',').filter(Boolean);
    if (!options.pushStates.length || options.pushStates.some((state) => !['behind', 'killed'].includes(state))) throw new Error('--push-states takes behind and killed (several with commas).');
  }
  // reads uses the login campus-watch saved, in the same run (and removes it).
  if (parts.includes('reads') && !parts.includes('campus-watch')) throw new Error('--part reads goes after campus-watch in the same run (its login).');
  return options;
}

// Each flag keeps the machine usable: no window on the person's screen, 2 GB
// for the guest, a cold boot that saves nothing back, no usage metrics.
// A run that needs a tailnet's names can ask Tailscale's MagicDNS for them (DECISIONS U33): the emulator's own
// resolver cannot use the host's loopback one, which is what resolves the tailnet's names. The next boot takes the
// usual resolver again. No part does now: the app's account server is on the public internet (DECISIONS U48).
export const MAGIC_DNS = '100.100.100.100';
export function emulatorArgs({ avd, port, timezone, dns = null }) {
  return ['-avd', avd, '-port', String(port), '-no-window', '-no-audio', '-no-boot-anim', '-no-snapshot', '-no-metrics',
    '-gpu', 'swiftshader_indirect', '-memory', '2048', '-cores', '2', '-timezone', timezone, ...(dns ? ['-dns-server', dns] : [])];
}

export function availableMemory(meminfo) {
  const match = /^MemAvailable:\s+(\d+) kB$/m.exec(meminfo);
  if (!match) throw new Error('No MemAvailable in /proc/meminfo.');
  return Number(match[1]) * 1024;
}

// What a run may do to the device it is given.
export function devicePlan({ emulator, packageName, fresh = false, networkApproved = false, scenario = 'smoke' }) {
  if (!PACKAGES.includes(packageName)) throw new Error('The APK is ' + packageName + ', not ' + PACKAGES.join(' or ') + '.');
  if (emulator) {
    // DECISIONS U33: the real access of V2 runs on the emulator, with the network on for the run (and airplane
    // mode back on at its end, as every other scenario expects) and the profile kept unless the part starts clean.
    if (scenario === 'live') {
      if (!networkApproved) throw new Error('--scenario live reaches the network: --network-approved (PHASE6-PLAN V2).');
      return { clear: fresh, airplane: false, settings: true };
    }
    return { clear: true, airplane: true, settings: true };
  }
  if (!PHONE_SCENARIOS.includes(scenario)) {
    throw new Error('--scenario ' + scenario + ' changes the device\'s settings, reboots it or seeds its data: the emulator only, never the person\'s phone (DECISIONS U27).');
  }
  if (packageName !== NAMESPACE + VALIDATION_SUFFIX) {
    throw new Error('A phone gets only the .validation build (DECISIONS U27): node scripts/android.mjs build --target aarch64 --validation');
  }
  if (!networkApproved) {
    throw new Error('A phone keeps its network, so the app may reach the feed, the school or the AI: pass --network-approved only with the approval of PHASE6-PLAN V2.');
  }
  return { clear: fresh, airplane: false, settings: false };
}

// The WebView's place on the screen in uiautomator's dump.
export function parseWebViewBounds(xml) {
  for (const [node] of xml.matchAll(/<node\b[^>]*>/g)) {
    if (!/\bclass="android\.webkit\.WebView"/.test(node)) continue;
    const bounds = /\bbounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"/.exec(node);
    if (!bounds) continue;
    const [left, top, right, bottom] = bounds.slice(1).map(Number);
    if (right > left && bottom > top) return { left, top, width: right - left, height: bottom - top };
  }
  return null;
}

// A point in the page's CSS pixels to the screen's pixels.
export function toScreen(point, view) {
  const scale = view.width / view.innerWidth;
  return { x: Math.round(view.left + point.x * scale), y: Math.round(view.top + point.y * scale) };
}

// The visible system bars' and keyboard's frames on the screen from dumpsys
// window: the insets sources of WindowInsetsStateController (the default
// display's), else the first of each type.
export function parseSystemBars(dumpsys) {
  const bars = {};
  const section = /^  WindowInsetsStateController\n((?:    .*\n?|\n)*)/m.exec(dumpsys)?.[1] ?? dumpsys;
  const seen = new Set();
  for (const match of section.matchAll(/InsetsSource[^\n]*?type=(statusBars|navigationBars|ime)[^\n]*?frame=\[(-?\d+),(-?\d+)\]\[(-?\d+),(-?\d+)\][^\n]*?visible=(true|false)/g)) {
    const [, type, left, top, right, bottom, visible] = match;
    if (seen.has(type)) continue;
    seen.add(type);
    const frame = { left: Number(left), top: Number(top), right: Number(right), bottom: Number(bottom) };
    if (visible === 'true' && frame.right > frame.left && frame.bottom > frame.top) bars[type] = frame;
  }
  return bars;
}

// What the bars take from each side of a screen (width × height, as turned now).
export function barSides(bars, screen) {
  const sides = { top: 0, right: 0, bottom: 0, left: 0 };
  for (const [type, frame] of Object.entries(bars)) {
    if (type === 'ime') continue;
    const wide = frame.right - frame.left >= frame.bottom - frame.top;
    if (wide && frame.top <= 0) sides.top = Math.max(sides.top, frame.bottom);
    else if (wide && frame.bottom >= screen.height) sides.bottom = Math.max(sides.bottom, screen.height - frame.top);
    else if (frame.left <= 0) sides.left = Math.max(sides.left, frame.right);
    else if (frame.right >= screen.width) sides.right = Math.max(sides.right, screen.width - frame.left);
  }
  return sides;
}

// Which system bar takes a tap at point: the status bar always, the
// navigation bar only with buttons (gesture navigation passes taps through).
export function barAt(point, bars, navigation) {
  const inside = (frame) => frame && frame.right > frame.left && frame.bottom > frame.top
    && point.x >= frame.left && point.x < frame.right && point.y >= frame.top && point.y < frame.bottom;
  if (inside(bars.statusBars)) return 'the status bar';
  if (navigation === 'buttons' && inside(bars.navigationBars)) return 'the navigation bar';
  return null;
}

// A page rectangle (CSS pixels) on the screen.
export function screenRect(rect, view) {
  const topLeft = toScreen({ x: rect.left, y: rect.top }, view);
  const bottomRight = toScreen({ x: rect.right, y: rect.bottom }, view);
  return { left: topLeft.x, top: topLeft.y, right: bottomRight.x, bottom: bottomRight.y };
}

// The system bars a screen rectangle reaches into by more than slack pixels
// (a page edge rounded to device pixels can touch a bar it only meets).
export function barsOver(rect, bars, slack = 0) {
  return Object.entries(bars).filter(([type]) => type !== 'ime').filter(([, frame]) => frame.right > frame.left && frame.bottom > frame.top
    && rect.left + slack < frame.right && frame.left < rect.right - slack && rect.top + slack < frame.bottom && frame.top < rect.bottom - slack).map(([type]) => type);
}

// The package of the activity in front, from dumpsys activity activities.
export function resumedPackage(dumpsys) {
  return /\b(?:topResumedActivity|mResumedActivity|ResumedActivity)[=:]\s*ActivityRecord\{\S+ u\d+ ([^\s/]+)\//.exec(dumpsys)?.[1] ?? null;
}

export function launchTime(amOutput) {
  const match = /^TotalTime: (\d+)$/m.exec(amOutput);
  return match ? Number(match[1]) : null;
}

// The app's own logcat lines (its processes, or lines naming its package),
// and those that tell of a crash.
export function scanLogcat(text, { pids, packageName }) {
  const kept = [];
  const problems = [];
  for (const line of text.split('\n')) {
    const match = /^\d\d-\d\d \d\d:\d\d:\d\d\.\d+\s+(\d+)\s+\d+\s+[VDIWEFA]\s/.exec(line);
    if (!((match && pids.has(Number(match[1]))) || line.includes(packageName))) continue;
    kept.push(line);
    if (/panicked at|FATAL EXCEPTION|Fatal signal \d+|ANR in |UnsatisfiedLinkError/.test(line)) problems.push(line.trim());
  }
  return { kept, problems };
}

export function lockPath(env) {
  return join(env.XDG_CACHE_HOME || join(env.HOME || homedir(), '.cache'), 'omr-android.lock');
}

// ---- The device ----

let options;
let tools;
let out;
let serial;
let packageName;
let plan;
let emulator = null;
let cdp = null;
let view = null;
let forwarded = null;
let attached = 0;
let attaches = 0;
// The DevTools targets (pages) attached to so far; an activity relaunch makes a new one.
const seenPages = new Set();
let since = null;
const pids = new Set();
const consoleMessages = [];
const results = [];
let shots = 0;
let launches = 0;
// What the run never writes down (the account server's host and the account's values, the AI key): ‹비공개› instead.
const secrets = [];
// On a phone, set while the screen shows something private (the server's address, the Cybercampus pane): no screenshot.
let privateScreen = false;
// Set while the emulator's airplane mode is off for --scenario live: cleanup turns it on again.
let airplaneBack = false;
// Set when the run turned the emulator's network on: live waits for a default network before its parts.
let networkWait = false;
// The emulator's Wi-Fi and data settings before live turned them on, put back by cleanup.
let radiosBack = null;

// The emulator's default network as dumpsys connectivity tells it, or null while there is none.
export function defaultNetwork(dumpsys) {
  return /^\s*Active default network: (\d+)/m.exec(dumpsys)?.[1] ?? null;
}

// Whether a host name resolves inside the device (ping prints the address it resolved; slirp passes no ICMP, so
// nothing more is asked of the host than its name).
const resolves = (host) => /^PING \S+ \(\d+\.\d+\.\d+\.\d+\)/m.test(quiet('ping -c 1 -W 2 ' + host + ' 2>&1'));
const skippedShots = [];

export const SECRET_MARK = '‹비공개›';

export function redact(value, hidden) {
  let text = String(value);
  for (const secret of hidden) if (typeof secret === 'string' && secret.length >= 4) text = text.split(secret).join(SECRET_MARK);
  return text;
}

// Whether a screenshot may be taken now: never while the app shows something private (the server's address, a
// key field, the Cybercampus pane), and on a phone only of the app itself in front (another app, the launcher or a
// system picker may show the person's own things).
export function phoneShot({ phone, front, packageName, hidden = false }) {
  if (hidden) return false;
  if (!phone) return true;
  return front === packageName;
}

function sdkRoot(env) {
  return env.ANDROID_HOME || env.ANDROID_SDK_ROOT || join(homedir(), 'Android', 'Sdk');
}

function newestBuildTool(sdk, name) {
  const root = join(sdk, 'build-tools');
  const versions = existsSync(root) ? readdirSync(root).filter((version) => existsSync(join(root, version, name))) : [];
  versions.sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
  return versions.length ? join(root, versions.at(-1), name) : null;
}

function adbRaw(args, { allowFail = false, binary = false, timeout = 180000 } = {}) {
  const result = spawnSync(tools.adb, args, { encoding: binary ? 'buffer' : 'utf8', timeout, maxBuffer: 256 * 1024 * 1024 });
  if (result.error) throw new Error('adb ' + args.join(' ') + ': ' + result.error.message);
  if (result.status !== 0 && !allowFail) {
    const said = binary ? String(result.stderr) : result.stderr || result.stdout;
    throw new Error('adb ' + args.join(' ') + ' exited ' + result.status + ': ' + said.trim().slice(0, 400));
  }
  return result.stdout;
}
const adb = (args, settings) => adbRaw(['-s', serial, ...args], settings);
const shell = (command, settings) => String(adb(['shell', command], settings)).trim();
const quiet = (command) => shell(command, { allowFail: true });
// A phone may have a second user (Samsung's Secure Folder, which the shell may not reach): its pm and am calls and
// the install name the person's own user, 0. The emulator's stay as they were.
const forUser = () => (plan && !plan.settings ? '--user 0 ' : '');

function deviceState(name) {
  const result = spawnSync(tools.adb, ['-s', name, 'get-state'], { encoding: 'utf8', timeout: 10000 });
  return result.status === 0 ? result.stdout.trim() : null;
}

async function waitFor(probe, timeout, message, interval = 500) {
  const until = Date.now() + timeout;
  for (;;) {
    const value = await probe();
    if (value) return value;
    if (Date.now() > until) throw new Error(message);
    await sleep(interval);
  }
}

async function bootEmulator() {
  const avd = options.avd ?? DEFAULT_AVD;
  const listed = spawnSync(tools.emulator, ['-list-avds'], { encoding: 'utf8' }).stdout.split('\n').map((line) => line.trim());
  if (!listed.includes(avd)) throw new Error('No AVD named ' + avd + ' (' + (listed.filter(Boolean).join(', ') || 'none') + '); docs/ANDROID.md has the avdmanager command.');
  serial = 'emulator-' + options.port;
  if (deviceState(serial)) {
    // Left over from an interrupted run: this run holds the lock, so no one else owns it.
    console.log(serial + ' is already running (an interrupted run?); shutting it down first.');
    adbRaw(['-s', serial, 'emu', 'kill'], { allowFail: true, timeout: 20000 });
    await waitFor(() => !deviceState(serial), 60000, serial + ' did not shut down');
  }
  const available = availableMemory(readFileSync('/proc/meminfo', 'utf8'));
  if (available < MIN_AVAILABLE_MEMORY) {
    throw new Error('Not booting the emulator: ' + (available / 1024 ** 3).toFixed(1) + ' GiB of memory available, it needs '
      + (MIN_AVAILABLE_MEMORY / 1024 ** 3) + ' GiB (docs/agents/android.md).');
  }
  const log = openSync(join(out, 'emulator.log'), 'w');
  const env = { ...process.env };
  delete env.WAYLAND_DISPLAY;
  delete env.DISPLAY;
  const started = Date.now();
  const child = spawn(tools.emulator, emulatorArgs({ avd, port: options.port, timezone: options.timezone }),
    { env, detached: true, stdio: ['ignore', log, log] });
  emulator = { child, log, avd };
  const alive = () => child.exitCode === null && child.signalCode === null;
  await waitFor(() => {
    if (!alive()) throw new Error('The emulator exited (' + (child.exitCode ?? child.signalCode) + '); see ' + join(out, 'emulator.log'));
    return deviceState(serial) === 'device';
  }, 180000, 'The emulator did not come up in 3 minutes; see ' + join(out, 'emulator.log'), 1000);
  await waitFor(() => {
    if (!alive()) throw new Error('The emulator exited during boot; see ' + join(out, 'emulator.log'));
    return quiet('getprop sys.boot_completed') === '1';
  }, 240000, 'Android did not finish booting in 4 minutes', 1000);
  return { avd, seconds: Math.round((Date.now() - started) / 1000) };
}

async function shutdownEmulator() {
  if (!emulator) return '';
  const { child, log } = emulator;
  emulator = null;
  adbRaw(['-s', serial, 'emu', 'kill'], { allowFail: true, timeout: 20000 });
  const until = Date.now() + 40000;
  while (child.exitCode === null && child.signalCode === null && Date.now() < until) await sleep(500);
  let note = 'emulator shut down';
  if (child.exitCode === null && child.signalCode === null) {
    try { process.kill(-child.pid, 'SIGTERM'); } catch {}
    await sleep(3000);
    try { process.kill(-child.pid, 'SIGKILL'); } catch {}
    note = 'emulator killed after emu kill did not end it';
  }
  closeSync(log);
  // Nothing of this emulator may stay behind (docs/agents/android.md): what
  // it started runs in the launcher's process group, and may take a few
  // seconds more to close after the launcher has gone.
  const group = () => spawnSync('pgrep', ['-a', '-g', String(child.pid)], { encoding: 'utf8' }).stdout.trim();
  const settled = Date.now() + 30000;
  while (group() && Date.now() < settled) await sleep(1000);
  const left = group();
  if (left) {
    try { process.kill(-child.pid, 'SIGKILL'); } catch {}
    note += '; killed what was left of it (' + left.split('\n').map((line) => line.split(' ').slice(0, 2).join(' ').replace(/^(\d+) .*\//, '$1 ')).join(', ') + ')';
  }
  return note;
}

// The device as the scenario expects it: awake, its navigation mode set, no network.
function prepareDevice() {
  const facts = [
    'Android ' + quiet('getprop ro.build.version.release') + ' (API ' + quiet('getprop ro.build.version.sdk') + ')',
    quiet('getprop ro.product.cpu.abi'),
  ];
  const webview = /Current WebView package \(name, version\): \(([^)]*)\)/.exec(quiet('dumpsys webviewupdate'));
  if (webview) facts.push('WebView ' + webview[1].replace(/^[^,]*,\s*/, ''));
  if (plan.settings) {
    quiet('input keyevent KEYCODE_WAKEUP');
    quiet('wm dismiss-keyguard');
    quiet('svc power stayon true');
    // The on-screen keyboard shows although the emulator has a hardware one, and the screen starts upright.
    shell('settings put secure show_ime_with_hard_keyboard 1');
    // What another run may have left on the AVD, which keeps its settings across cold boots:
    // the display's size and density, the font size and dark mode (a configuration check changes them).
    quiet('wm size reset');
    quiet('wm density reset');
    quiet('cmd uimode night no');
    if (options.density) {
      shell('wm density ' + options.density);
      facts.push(options.density + ' dpi');
    }
    shell('settings put system font_scale 1.0');
    shell('wm user-rotation lock 0');
    setNavigation(options.navigation);
    facts.push(options.navigation + ' navigation');
  }
  if (plan.airplane) {
    shell('cmd connectivity airplane-mode enable');
    if (quiet('settings get global airplane_mode_on') !== '1') throw new Error('Airplane mode did not turn on');
    // Another run on the shared AVD (the live checks turn airplane mode off and on again) may have
    // left Wi-Fi or mobile data on under it: both off, and no network for the app until the run ends.
    // What this run turns off it turns on again at its end (cleanup), so the AVD stays as it was found.
    const network = () => /Active default network: (\S+)/.exec(quiet('dumpsys connectivity'))?.[1] ?? null;
    let up = network();
    for (let tries = 0; up !== 'none' && tries < 15; tries += 1) {
      if (!radiosTurnedOff.length) {
        if (quiet('settings get global wifi_on') !== '0') radiosTurnedOff.push('wifi');
        if (quiet('settings get global mobile_data') !== '0') radiosTurnedOff.push('data');
        for (const radio of radiosTurnedOff) quiet('svc ' + radio + ' disable');
      }
      quiet('sleep 1');
      up = network();
    }
    if (up !== 'none') throw new Error('A network is still up under airplane mode: ' + up);
    facts.push('airplane mode, no network' + (radiosTurnedOff.length ? ' (' + radiosTurnedOff.join(' and ') + ' were on under it: off for this run)' : ''));
  } else if (plan.settings) {
    // The emulator in --scenario live: the network for this run only; cleanup turns airplane mode on again.
    airplaneBack = true;
    shell('cmd connectivity airplane-mode disable');
    if (quiet('settings get global airplane_mode_on') !== '0') throw new Error('Airplane mode did not turn off');
    facts.push('airplane mode off for this run (--network-approved)');
    networkWait = true;
  } else {
    facts.push('network on (--network-approved)');
  }
  facts.push('time zone ' + quiet('getprop persist.sys.timezone'));
  return facts.join(', ');
}

function install(apk) {
  const started = Date.now();
  // A phone keeps the app between the parts of --scenario live: the same APK again would only restart it
  // (and lose the page a part left open), so it is installed only when the phone has another one.
  if (!plan.settings) {
    const installed = quiet('pm path ' + forUser() + packageName).split('\n').map((line) => line.replace(/^package:/, '').trim()).find((line) => line.endsWith('/base.apk'));
    const there = installed ? quiet('sha256sum ' + installed).split(/\s+/)[0] : null;
    if (there && there === createHash('sha256').update(readFileSync(apk)).digest('hex')) {
      if (plan.clear) shell('pm clear ' + forUser() + packageName);
      return packageName + ' already installed from this APK (SHA-256 of base.apk)' + (plan.clear ? ', data cleared' : ', data kept');
    }
  }
  // A phone takes the debug APK (over 130 MB) over wireless debugging, which can be slow.
  let replaced = '';
  try {
    adb(['install', ...(plan.settings ? [] : ['--user', '0']), '-r', apk], { timeout: plan.settings ? 300000 : 20 * 60000 });
  } catch (error) {
    // The emulator holds the same package signed with the other key (a debug build and the personal
    // release build, DECISIONS D63) or with a larger versionCode: it goes, with its data, and this APK goes in.
    // Never on a phone.
    if (!plan.clear || !/INSTALL_FAILED_(?:UPDATE_INCOMPATIBLE|VERSION_DOWNGRADE)/.test(String(error.message ?? error))) throw error;
    adb(['uninstall', packageName]);
    adb(['install', apk], { timeout: 300000 });
    replaced = ' (over a build signed with another key or of a later versionCode, uninstalled first)';
  }
  const seconds = ((Date.now() - started) / 1000).toFixed(0);
  if (plan.clear) shell('pm clear ' + forUser() + packageName);
  const flags = /pkgFlags=\[([^\]]*)\]/.exec(quiet('dumpsys package ' + packageName))?.[1].trim() ?? '?';
  if (/\bALLOW_BACKUP\b/.test(flags)) throw new Error('The package allows Android backup: ' + flags);
  return packageName + ' installed in ' + seconds + ' s' + replaced + (plan.clear ? ', data cleared' : ', data kept') + ', flags [' + flags + ']';
}

// ---- The page, over the WebView's DevTools protocol ----

class Cdp {
  static async connect(url) {
    const connection = new Cdp();
    connection.socket = new WebSocket(url);
    await new Promise((resolve, reject) => {
      connection.socket.onopen = resolve;
      connection.socket.onerror = (event) => reject(new Error('DevTools connection failed: ' + (event.message ?? url)));
    });
    connection.socket.onmessage = (message) => connection.receive(JSON.parse(String(message.data)));
    connection.socket.onclose = () => {
      connection.closed = true;
      for (const { reject } of connection.pending.values()) reject(new Error('The DevTools connection closed'));
      connection.pending.clear();
    };
    return connection;
  }

  constructor() {
    this.next = 0;
    this.pending = new Map();
    this.closed = false;
  }

  receive(message) {
    if (message.id !== undefined) {
      const waiting = this.pending.get(message.id);
      if (!waiting) return;
      this.pending.delete(message.id);
      if (message.error) waiting.reject(new Error(message.error.message));
      else waiting.resolve(message.result);
      return;
    }
    const at = new Date().toISOString();
    if (message.method === 'Runtime.consoleAPICalled') {
      const text = message.params.args.map((arg) => arg.value ?? arg.description ?? arg.unserializableValue ?? '').join(' ');
      // launch()'s own message, which shows that the page's messages reach the check.
      if (text.startsWith(PROBE)) attached = Number(text.slice(PROBE.length));
      else consoleMessages.push({ launch: launches, at, kind: 'console.' + message.params.type, text });
    } else if (message.method === 'Runtime.exceptionThrown') {
      const details = message.params.exceptionDetails;
      consoleMessages.push({ launch: launches, at, kind: 'uncaught', text: details.exception?.description ?? details.text });
    } else if (message.method === 'Log.entryAdded') {
      const { level, source, text, url } = message.params.entry;
      consoleMessages.push({ launch: launches, at, kind: 'log.' + level, text: '[' + source + '] ' + text + (url ? ' ' + url : '') });
    }
  }

  // A starved emulator (a loaded host) can stall the page for tens of seconds.
  send(method, params = {}, timeout = 90000) {
    const id = (this.next += 1);
    if (this.closed) return Promise.reject(new Error('The DevTools connection closed'));
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(method + ' timed out'));
      }, timeout);
      this.pending.set(id, {
        resolve: (value) => { clearTimeout(timer); resolve(value); },
        reject: (error) => { clearTimeout(timer); reject(error); },
      });
      this.socket.send(JSON.stringify({ id, method, params }));
    });
  }

  close() {
    try { this.socket.close(); } catch {}
  }
}

// Runs fn in the page with JSON arguments and returns its JSON result.
async function evaluate(fn, ...values) {
  const reply = await cdp.send('Runtime.evaluate', {
    expression: '(' + fn + ')(...' + JSON.stringify(values) + ')', awaitPromise: true, returnByValue: true,
  });
  if (reply.exceptionDetails) {
    throw new Error('In the page: ' + (reply.exceptionDetails.exception?.description ?? reply.exceptionDetails.text));
  }
  return reply.result.value;
}

// A command over the app's own IPC, to check what the screens show.
async function ipc(command, payload = {}) {
  const result = await evaluate(async (name, args) => {
    try {
      return { ok: await window.__TAURI_INTERNALS__.invoke(name, args) };
    } catch (error) {
      return { err: error instanceof Error ? error.message : error ?? null };
    }
  }, command, payload);
  if ('err' in result) throw new Error(command + ': ' + JSON.stringify(result.err));
  return result.ok;
}

// The visible element of selector whose accessible name (aria-label, label or
// text) is name, scrolled into view: its centre in CSS pixels, and what covers
// that centre if it is not the element.
function locate(selector, name, exact, within, index) {
  const root = within ? document.querySelector(within) : document;
  if (!root) return null;
  const label = (e) => (e.getAttribute('aria-label') || (e.labels && e.labels[0] && e.labels[0].textContent) || e.textContent || '').replace(/\s+/g, ' ').trim();
  const shown = (e) => Boolean(e.offsetWidth || e.offsetHeight || e.getClientRects().length);
  const element = [...root.querySelectorAll(selector)].filter(shown)
    .filter((e) => (exact ? label(e) === name : label(e).includes(name)))[index];
  if (!element) return null;
  let rect = element.getBoundingClientRect();
  if (rect.top < 0 || rect.left < 0 || rect.bottom > innerHeight || rect.right > innerWidth) {
    element.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    rect = element.getBoundingClientRect();
  }
  let x = rect.left + rect.width / 2;
  let y = rect.top + rect.height / 2;
  const over = (point) => { const e = document.elementFromPoint(point.x, point.y); return e && e !== element && !element.contains(e) ? e : null; };
  // Under a sticky bar (a footer, the tabs) a finger scrolls the element out first.
  if (over({ x, y })) {
    element.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' });
    rect = element.getBoundingClientRect();
    x = rect.left + rect.width / 2;
    y = rect.top + rect.height / 2;
  }
  const hit = over({ x, y });
  const describe = (e) => e.tagName.toLowerCase() + (e.id ? '#' + e.id : '') + (e.className && typeof e.className === 'string' ? '.' + e.className.trim().split(/\s+/).join('.') : '');
  return { x, y, left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom, width: rect.width, height: rect.height, covered: hit ? describe(hit) : null };
}

async function find(selector, name, { exact = true, within = null, index = 0, timeout = 8000 } = {}) {
  return waitFor(() => evaluate(locate, selector, name, exact, within, index), timeout,
    'Not found: ' + selector + ' "' + name + '"' + (within ? ' in ' + within : ''), 200);
}

// Taps the element as a finger would: adb's input tap at its centre on the
// screen. A point under a system bar (as the bars are now) fails the tap:
// a finger would press the bar.
async function tap(selector, name, settings) {
  let found = await find(selector, name, settings);
  // A finger presses where the element stands: wait out a moving layout (the keyboard coming up, a scroll).
  for (let tries = 0; tries < 8; tries += 1) {
    await sleep(250);
    const again = await evaluate(locate, selector, name, settings?.exact ?? true, settings?.within ?? null, settings?.index ?? 0);
    if (!again) break;
    const still = Math.abs(again.x - found.x) < 2 && Math.abs(again.y - found.y) < 2;
    found = again;
    if (still) break;
  }
  if (found.covered) throw new Error('"' + name + '" is covered by ' + found.covered);
  // On a person's phone a tap meant for the page lands only on the page: with another app in front (the person's,
  // the launcher, a system screen) it would press that app instead.
  if (plan && !plan.settings && frontPackage() !== packageName) throw new Error('"' + name + '" not tapped: ' + (frontPackage() ?? 'another app') + ' is in front, not the app');
  const point = toScreen(found, view);
  const bar = barAt(point, parseSystemBars(quiet('dumpsys window')), navigationMode());
  if (bar) throw new Error('"' + name + '" lies under ' + bar + ' at ' + point.x + ',' + point.y + ': a finger cannot reach it');
  shell('input tap ' + point.x + ' ' + point.y);
  return point;
}

// Sets a field as typing would (dates, selects, text of any script).
async function fill(selector, name, value, settings) {
  await find(selector, name, settings);
  await evaluate((selector, name, exact, within, index, value) => {
    const root = within ? document.querySelector(within) : document;
    const label = (e) => (e.getAttribute('aria-label') || (e.labels && e.labels[0] && e.labels[0].textContent) || e.textContent || '').replace(/\s+/g, ' ').trim();
    const e = [...root.querySelectorAll(selector)].filter((e) => (exact ? label(e) === name : label(e).includes(name)))[index];
    const proto = e.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : e.tagName === 'SELECT' ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value').set.call(e, value);
    e.dispatchEvent(new Event('input', { bubbles: true }));
    e.dispatchEvent(new Event('change', { bubbles: true }));
  }, selector, name, settings?.exact ?? true, settings?.within ?? null, settings?.index ?? 0, value);
}

// Types into the field the way a keyboard's text arrives (any script), once a tap gave it the focus.
async function type(selector, name, text, settings) {
  const focused = () => evaluate((selector, name, exact, within, index) => {
    const root = within ? document.querySelector(within) : document;
    const label = (e) => (e.getAttribute('aria-label') || (e.labels && e.labels[0] && e.labels[0].textContent) || e.textContent || '').replace(/\s+/g, ' ').trim();
    const shown = (e) => Boolean(e.offsetWidth || e.offsetHeight || e.getClientRects().length);
    const element = [...root.querySelectorAll(selector)].filter(shown).filter((e) => (exact ? label(e) === name : label(e).includes(name)))[index];
    return Boolean(element) && document.activeElement === element;
  }, selector, name, settings?.exact ?? true, settings?.within ?? null, settings?.index ?? 0);
  for (let attempt = 0; ; attempt += 1) {
    await tap(selector, name, settings);
    if (await waitFor(focused, 3000, '').catch(() => false)) break;
    if (attempt) throw new Error('"' + name + '" did not take the focus from a tap');
    await measureView();
  }
  await cdp.send('Input.insertText', { text });
}

const text = (selector) => evaluate((selector) => [...document.querySelectorAll(selector)]
  .map((e) => e.textContent.replace(/\s+/g, ' ').trim()).join('\n'), selector);

async function waitText(selector, wanted, timeout = 8000) {
  let seen = '';
  try {
    return await waitFor(async () => {
      seen = await text(selector);
      return seen.includes(wanted) ? seen : null;
    }, timeout, '');
  } catch {
    throw new Error('"' + wanted + '" not in ' + selector + ': ' + seen.slice(0, 400));
  }
}

// Lets a screen's or dialog's opening motion end before a screenshot, and the page paint it
// (a starved emulator can leave the screen frames behind the page).
async function settle() {
  await sleep(700);
  if (!cdp || cdp.closed) return;
  const painted = evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))).catch(() => false);
  await Promise.race([painted, sleep(3000)]);
}

// The whole screen, system bars and native dialogs included.
function shot(name) {
  const phone = Boolean(plan && !plan.settings);
  if (privateScreen || (phone && !phoneShot({ phone, front: resumedPackage(quiet('dumpsys activity activities')), packageName }))) {
    skippedShots.push(name);
    return null;
  }
  shots += 1;
  const file = join(out, String(shots).padStart(2, '0') + '-' + name + '.png');
  writeFileSync(file, adb(['exec-out', 'screencap', '-p'], { binary: true }));
  return file;
}

// The native UI (uiautomator), for what is not in the page: system dialogs,
// notifications. The dump goes through the shell's own temporary folder.
function nativeUi() {
  const path = '/data/local/tmp/rhythm-ui.xml';
  return shell('uiautomator dump ' + path + ' >/dev/null && cat ' + path + '; rm -f ' + path);
}

function setNavigation(mode) {
  shell('cmd overlay enable-exclusive --category com.android.internal.systemui.navbar.' + (mode === 'buttons' ? 'threebutton' : 'gestural'));
}

// The device's navigation mode, read from its overlays.
function navigationMode() {
  const enabled = /^\[x\] com\.android\.internal\.systemui\.navbar\.(\w+)$/m.exec(quiet('cmd overlay list'))?.[1];
  return enabled === 'gestural' ? 'gesture' : enabled ? 'buttons' : null;
}

const PROBE = 'android-app-check: console attached ';

// Launches the app and attaches to its page: am start, the WebView's DevTools
// socket forwarded to a free local port, the page's runtime and log events
// (Runtime.enable and Log.enable hand over what the page logged before).
async function launch({ measure = true } = {}) {
  launches += 1;
  const output = shell('am start -W ' + forUser() + '-n ' + packageName + '/' + ACTIVITY);
  if (!/^Status: ok$/m.test(output)) throw new Error('am start: ' + output);
  const pid = await waitFor(() => quiet('pidof ' + packageName) || null, 15000, 'The app process did not start');
  pids.add(Number(pid));
  // One forward at a time: a launch again (a part, a cold start) replaces the last one, which cleanup alone would leave.
  if (forwarded) adb(['forward', '--remove', 'tcp:' + forwarded], { allowFail: true });
  forwarded = Number(String(adb(['forward', 'tcp:0', 'localabstract:webview_devtools_remote_' + pid])).trim());
  const target = await waitFor(async () => (await appPages())[0] ?? null, 30000,
    "The WebView's DevTools socket did not answer (a debug build enables it)");
  await attachPage(target, { measure });
  return { pid: Number(pid), totalTime: launchTime(output) };
}

// The app's pages among the WebView's DevTools targets (none while the socket does not answer).
async function appPages() {
  try {
    const targets = await (await fetch('http://127.0.0.1:' + forwarded + '/json/list')).json();
    return targets.filter((entry) => entry.type === 'page' && entry.url.startsWith('http://tauri.localhost'));
  } catch {
    return [];
  }
}

// Speaks to one page: its runtime and log events, a probe that shows they arrive, the Tauri IPC loaded.
// Without measure, nothing of the screen is read (no uiautomator dump): the Cybercampus parts of --scenario live.
async function attachPage(target, { measure = true } = {}) {
  cdp?.close();
  seenPages.add(target.id);
  attaches += 1;
  cdp = await Cdp.connect(target.webSocketDebuggerUrl);
  await cdp.send('Runtime.enable');
  await cdp.send('Log.enable');
  await evaluate((text) => console.debug(text), PROBE + attaches);
  await waitFor(() => attached === attaches, 30000, "The page's console messages do not reach the check");
  await waitFor(() => evaluate(() => document.readyState === 'complete' && Boolean(window.__TAURI_INTERNALS__)), 90000,
    'The page did not load the Tauri IPC');
  if (measure) await measureView();
}

// A configuration change the activity does not take itself (an overlay such as the navigation
// mode, the font size) relaunches it, and the app comes back in a new WebView page: follow it.
async function followNewPage() {
  const fresh = (await appPages()).find((entry) => !seenPages.has(entry.id));
  if (!fresh) return false;
  await attachPage(fresh);
  return true;
}

// The display as turned now (wm size gives it upright).
async function screenSize() {
  const turned = await evaluate(() => innerWidth > innerHeight);
  const size = /(?:Override|Physical) size: (\d+)x(\d+)/.exec(quiet('wm size'));
  if (!size) return null;
  const [a, b] = [Number(size[1]), Number(size[2])];
  return turned ? { width: Math.max(a, b), height: Math.min(a, b) } : { width: Math.min(a, b), height: Math.max(a, b) };
}

// Where the WebView is on the screen, again after a turn or the keyboard.
async function measureView() {
  const page = await evaluate(() => ({ innerWidth, innerHeight, dpr: devicePixelRatio, agent: navigator.userAgent }));
  let bounds = null;
  for (let tries = 0; !bounds && tries < 2; tries += 1) {
    try { bounds = parseWebViewBounds(nativeUi()); } catch {}
  }
  // uiautomator gives up while the screen moves. Edge to edge (MainActivity)
  // the WebView then starts at the display's corner, as wide as the display.
  if (!bounds) {
    const screen = await screenSize();
    bounds = screen ? { left: 0, top: 0, width: screen.width, height: Math.round(page.innerHeight * page.dpr) }
      : { left: 0, top: 0, width: Math.round(page.innerWidth * page.dpr), height: Math.round(page.innerHeight * page.dpr) };
  }
  view = { ...bounds, innerWidth: page.innerWidth, innerHeight: page.innerHeight, dpr: page.dpr, agent: page.agent };
}

// Ends the app as Android ends one it no longer keeps: no exit event.
async function stopApp() {
  cdp?.close();
  cdp = null;
  shell('am force-stop ' + forUser() + packageName);
  if (forwarded) adb(['forward', '--remove', 'tcp:' + forwarded], { allowFail: true });
  forwarded = null;
  await waitFor(() => quiet('pidof ' + packageName) === '', 15000, 'The app did not stop');
}

// A failed step stops the run, unless it is soft: a check whose failure the
// later steps do not depend on is recorded and the run goes on.
async function step(name, action, { soft = false } = {}) {
  try {
    const detail = redact((await action()) ?? '', secrets);
    results.push({ step: name, ok: true, detail });
    console.log('✓ ' + name + (detail ? ' — ' + detail : ''));
  } catch (error) {
    const said = redact(error.message ?? error, secrets);
    results.push({ step: name, ok: false, detail: said });
    console.log('✗ ' + name + ' — ' + said);
    if (serial && deviceState(serial) === 'device') {
      try { shot('FAILED-' + name.replace(/[^\p{L}\p{N}]+/gu, '-')); } catch {}
    }
    if (!soft) throw error;
  }
}

// The app's logcat lines since the run began, into logcat.txt.
function collectLogcat() {
  const all = String(adb(['logcat', '-d', '-v', 'threadtime', '-T', since], { allowFail: true }));
  const scanned = scanLogcat(all, { pids, packageName });
  writeFileSync(join(out, 'logcat.txt'), scanned.kept.map((line) => redact(line, secrets)).join('\n') + '\n');
  return scanned;
}

// ---- Scenarios ----

// The phone shell's layers the back button closes (src/lib/back.ts), then
// Android's own back once nothing is open.
const SHEET = 'dialog.more-sheet';
const TABS = 'nav.phone-tabs';

function inFront(pid) {
  const now = quiet('pidof ' + packageName);
  if (now !== String(pid)) throw new Error('The app process changed: ' + pid + ' → ' + (now || 'none'));
  const front = resumedPackage(quiet('dumpsys activity activities'));
  if (front !== packageName) throw new Error('The app is no longer in front: ' + (front ?? 'unknown') + ' is');
}

// A press of the system back button, after the page had time to register its listener.
async function back() {
  await sleep(600);
  shell('input keyevent KEYCODE_BACK');
}

// The first steps of every scenario: a fresh profile's first run, then 오늘.
async function firstRun() {
  let pid = null;
  await step('앱 실행 (깨끗한 프로필)', async () => {
    const started = await launch();
    pid = started.pid;
    await find('button', '건너뛰기', { timeout: 60000 });
    const form = await evaluate(() => document.documentElement.dataset.form ?? null);
    if (form !== 'phone') throw new Error('<html data-form> is ' + form + ', not phone (PHASE6-PLAN §2.1)');
    await settle();
    shot('first-run');
    return 'cold start ' + started.totalTime + ' ms, pid ' + started.pid + ', data-form=phone, page ' + view.innerWidth + '×' + view.innerHeight
      + ' CSS px at ' + view.dpr + '×, WebView ' + view.width + '×' + view.height + ' px at ' + view.left + ',' + view.top;
  });

  await step('건너뛰기 → 오늘', async () => {
    const point = await tap('button', '건너뛰기');
    await waitText('main h1', '오늘', 10000);
    const snapshot = await ipc('get_snapshot');
    if (!snapshot.onboarding_completed) throw new Error('onboarding_completed is still false');
    await settle();
    shot('today');
    return 'tapped at ' + point.x + ',' + point.y + '; onboarding_completed; tabs: '
      + (await text(TABS + ' .phone-tab-label')).split('\n').join(' · ');
  });

  return pid;
}

// The last steps of every scenario: the app's logcat and console.
async function endChecks() {
  await step('logcat: 패닉·치명 오류 없음', async () => {
    const { kept, problems } = collectLogcat();
    if (problems.length) throw new Error(problems.length + ': ' + problems.slice(0, 3).join(' | '));
    // The longest frame tells a starved emulator (a loaded host) from a slow app.
    const frames = kept.map((line) => Number(/Davey! duration=(\d+)ms/.exec(line)?.[1] ?? 0));
    return kept.length + " of the app's lines in logcat.txt, " + kept.filter((line) => line.includes('RustStdoutStderr')).length + ' from Rust'
      + ', longest frame ' + Math.max(0, ...frames) + ' ms';
  });

  await step('콘솔: 잡히지 않은 오류 없음', async () => {
    const uncaught = consoleMessages.filter((message) => message.kind === 'uncaught');
    if (uncaught.length) throw new Error(uncaught.length + ' uncaught: ' + uncaught.slice(0, 3).map((message) => message.text.split('\n')[0]).join(' | '));
    const counted = (kinds) => {
      const found = consoleMessages.filter((message) => kinds.includes(message.kind));
      const kinds_ = [...new Set(found.map((message) => message.text.split('\n')[0].replace(/\d{4,}/g, 'N').slice(0, 100)))];
      return found.length + (found.length ? ' (' + kinds_.slice(0, 3).join(' | ') + ')' : '');
    };
    return consoleMessages.length + ' messages in console.json from ' + launches + ' launches; errors ' + counted(['console.error', 'log.error'])
      + ', warnings ' + counted(['console.warn', 'console.warning', 'log.warning']);
  });
}

async function smoke() {
  let pid = await firstRun();
  await step('아래 탭이 내비게이션 바에 가리지 않음', async () => {
    const tabs = screenRect(await find(TABS, '기본 탐색'), view);
    const bars = parseSystemBars(quiet('dumpsys window'));
    const insets = await evaluate(() => {
      const probe = document.createElement('div');
      probe.style.cssText = 'position:fixed;visibility:hidden;padding:env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left)';
      document.body.append(probe);
      const style = getComputedStyle(probe);
      const values = [style.paddingTop, style.paddingRight, style.paddingBottom, style.paddingLeft];
      probe.remove();
      return values.join(' ');
    });
    shot('tabs');
    const said = 'tabs ' + tabs.top + '–' + tabs.bottom + ' px, navigation bar ' + (bars.navigationBars ? bars.navigationBars.top + '–' + bars.navigationBars.bottom : 'none')
      + ' px (' + navigationMode() + ' navigation); from the app ' + insetsText(await insetsNow()) + '; env() ' + insets + ' (top right bottom left)';
    const under = barsOver(tabs, bars, 2);
    if (under.includes('navigationBars')) throw new Error('The tabs lie under the navigation bar: ' + said);
    return said;
  }, { soft: true });

  await step('planner_today (IPC)', async () => {
    const day = await ipc('planner_today');
    const date = quiet('date +%F');
    if (day.date !== date) throw new Error('planner_today.date ' + day.date + ' is not the device date ' + date);
    if (!Array.isArray(day.blocks) || day.blocks.length || day.done_count || day.more_count || day.risk?.level !== 'low') {
      throw new Error('A fresh profile has an empty day: ' + JSON.stringify(day).slice(0, 300));
    }
    return 'date ' + day.date + ' (the device date), time zone ' + day.time_zone + ', no blocks, risk ' + day.risk.level;
  });

  await step('뒤로: 더 보기 시트를 닫고 앱은 그대로', async () => {
    await tap('button', '더 보기', { within: TABS });
    await waitFor(() => evaluate((sheet) => Boolean(document.querySelector(sheet + '[open]')), SHEET), 5000, '더 보기 did not open');
    await settle();
    shot('more-sheet');
    await back();
    await waitFor(() => evaluate((sheet) => !document.querySelector(sheet + '[open]'), SHEET), 5000, 'The back button did not close 더 보기');
    inFront(pid);
    await waitText('main h1', '오늘', 2000);
    return '더 보기 closed, still 오늘, same process ' + pid + ' in front';
  });

  await step('뒤로: 설정 → 오늘', async () => {
    await tap('button', '더 보기', { within: TABS });
    await waitFor(() => evaluate((sheet) => Boolean(document.querySelector(sheet + '[open]')), SHEET), 5000, '더 보기 did not open');
    await settle();
    await tap('button', '설정', { within: SHEET });
    await waitText('main h1', '설정', 8000);
    await settle();
    shot('settings');
    await back();
    await waitText('main h1', '오늘', 5000);
    inFront(pid);
    await settle();
    shot('back-to-today');
    return '설정 → 오늘, same process ' + pid + ' in front';
  });

  await step('오늘에서 뒤로: 앱이 뒤로 감 (Android 기본)', async () => {
    await back();
    const front = await waitFor(() => {
      const now = resumedPackage(quiet('dumpsys activity activities'));
      return now && now !== packageName ? now : null;
    }, 8000, 'The app stayed in front: the back button went to the page with nothing to close');
    await sleep(2500);
    shot('backgrounded');
    const alive = quiet('pidof ' + packageName);
    return front + ' in front; the app process ' + (alive ? 'is still there (' + alive + ')' : 'ended');
  });

  await step('다시 시작 (force-stop → 실행)', async () => {
    await stopApp();
    const started = await launch();
    pid = started.pid;
    await waitText('main h1', '오늘', 60000);
    if (await evaluate(locate, 'button', '건너뛰기', true, null, 0)) throw new Error('The first-run screen came back');
    const day = await ipc('planner_today');
    const files = quiet('run-as ' + packageName + ' ls');
    if (!/\brhythm\.sqlite3\b/.test(files)) throw new Error('No rhythm.sqlite3 in the data folder: ' + files);
    await settle();
    shot('restarted');
    return 'cold start ' + started.totalTime + ' ms, pid ' + started.pid + ', 오늘 without the first-run screen, planner_today '
      + day.date + ', data folder: ' + files.split(/\s+/).join(' ');
  });

  await endChecks();
}

// ---- Insets (--scenario insets): the values SystemInsets.kt hands the page ----

// What the page has from SystemInsets.kt (CSS pixels, NaN when unset) and what --safe-* resolves to.
const insetsNow = () => evaluate(() => {
  const style = getComputedStyle(document.documentElement);
  const read = (name) => parseFloat(style.getPropertyValue(name));
  const probe = document.createElement('div');
  probe.style.cssText = 'position:fixed;visibility:hidden;padding:var(--safe-top) var(--safe-right) var(--safe-bottom) var(--safe-left)';
  document.body.append(probe);
  const resolved = getComputedStyle(probe);
  const safe = { top: parseFloat(resolved.paddingTop), right: parseFloat(resolved.paddingRight), bottom: parseFloat(resolved.paddingBottom), left: parseFloat(resolved.paddingLeft) };
  probe.remove();
  return {
    top: read('--android-inset-top'), right: read('--android-inset-right'), bottom: read('--android-inset-bottom'),
    left: read('--android-inset-left'), keyboard: read('--android-keyboard'), safe, dpr: devicePixelRatio,
  };
});

const SIDES = ['top', 'right', 'bottom', 'left'];
const insetsText = (now) => SIDES.map((side) => now[side]).join('/') + ' CSS px (top/right/bottom/left), keyboard ' + now.keyboard;

// The page's insets against the bars dumpsys shows, --safe-* following them, and the tabs clear of the bars.
async function checkInsets(shotName) {
  const now = await insetsNow();
  if (SIDES.some((side) => Number.isNaN(now[side]))) throw new Error('The app set no --android-inset-* on <html>');
  const bars = parseSystemBars(quiet('dumpsys window'));
  const sides = barSides(bars, await screenSize());
  const wrong = [];
  for (const side of SIDES) {
    // At least the bar (the display cutout may take more), in device pixels.
    if (now[side] * now.dpr < sides[side] - 3) wrong.push(side + ' ' + (now[side] * now.dpr).toFixed(0) + ' px < bar ' + sides[side] + ' px');
    if (Math.abs(now.safe[side] - now[side]) > 0.5) wrong.push('--safe-' + side + ' is ' + now.safe[side] + 'px, not ' + now[side] + 'px');
  }
  if (now.keyboard) wrong.push('--android-keyboard is ' + now.keyboard + ' with no keyboard');
  await measureView();
  const tabsRect = screenRect(await find(TABS, '기본 탐색'), view);
  const under = barsOver(tabsRect, bars, 2);
  if (under.length) wrong.push('the tabs (' + tabsRect.left + ',' + tabsRect.top + '–' + tabsRect.right + ',' + tabsRect.bottom + ') lie under ' + under.map((type) => type + ' ' + JSON.stringify(bars[type])).join(', '));
  if (shotName) shot(shotName);
  const said = navigationMode() + ' navigation, ' + insetsText(now) + '; bars ' + SIDES.map((side) => sides[side]).join('/') + ' px';
  if (wrong.length) throw new Error(wrong.join('; ') + ' — ' + said);
  return said;
}

async function turn(rotation) {
  shell('wm user-rotation lock ' + rotation);
  await waitFor(async () => {
    await followNewPage();
    try {
      return await evaluate((wide) => (innerWidth > innerHeight) === wide, rotation % 2 === 1);
    } catch (error) {
      if (cdp.closed) return null;
      throw error;
    }
  }, 30000, 'The app did not turn');
  // The insets arrive after the turn's layout.
  await sleep(1500);
}

async function insets() {
  const pid = await firstRun();
  const mode = navigationMode();

  await step('내비게이션 바와 값, 아래 탭', () => checkInsets('insets-' + mode));

  await step('가로로 돌리면 따라옴', async () => {
    await turn(1);
    return checkInsets('insets-landscape');
  });

  await step('세로로 돌아오면 따라옴', async () => {
    await turn(0);
    return checkInsets(null);
  });

  await step('키보드: 입력 칸이 가리지 않음', async () => {
    await tap('button', '더 보기', { within: TABS });
    await waitFor(() => evaluate((sheet) => Boolean(document.querySelector(sheet + '[open]')), SHEET), 5000, '더 보기 did not open');
    await settle();
    await tap('button', '설정', { within: SHEET });
    await waitText('main h1', '설정', 8000);
    await tap('button', '기기 동기화', { exact: false });
    await find('input', '기기 이름', { timeout: 10000 });
    // The login form's last field, near the bottom above the tabs, where the keyboard comes up.
    const before = await evaluate(() => {
      const field = document.getElementById('device-sync-account-device');
      const dock = document.querySelector('.phone-dock')?.getBoundingClientRect().height ?? 0;
      window.scrollBy(0, field.getBoundingClientRect().bottom - (innerHeight - dock - 16));
      const rect = field.getBoundingClientRect();
      return { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom, disabled: field.disabled };
    });
    if (before.disabled) throw new Error('The device name field is disabled (no credential store?)');
    await settle();
    shot('keyboard-before');
    const placed = screenRect(before, view);
    await tap('input', '기기 이름');
    const ime = await waitFor(() => parseSystemBars(quiet('dumpsys window')).ime ?? null, 10000, 'The keyboard did not come up');
    await waitFor(async () => (await insetsNow()).keyboard > 0, 10000, '--android-keyboard did not follow the keyboard');
    // The WebView scrolls the focused field into its shorter view.
    await sleep(1200);
    await measureView();
    const field = await evaluate(() => {
      const element = document.getElementById('device-sync-account-device');
      const rect = element.getBoundingClientRect();
      const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
      return { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom, focused: document.activeElement === element,
        covered: hit && hit !== element && !element.contains(hit) ? hit.tagName.toLowerCase() + '.' + String(hit.className).trim().split(/\s+/).join('.') : null };
    });
    const now = await insetsNow();
    const shown = screenRect(field, view);
    shot('keyboard');
    const wrong = [];
    if (!field.focused) wrong.push('the field lost the focus');
    if (field.covered) wrong.push('the field is covered by ' + field.covered);
    if (shown.bottom > ime.top) wrong.push('the field ends at ' + shown.bottom + ' px, under the keyboard from ' + ime.top + ' px');
    if (view.top + view.height > ime.top + 2) wrong.push('the WebView reaches ' + (view.top + view.height) + ' px, under the keyboard');
    if (now.bottom !== 0) wrong.push('--android-inset-bottom is ' + now.bottom + 'px under the keyboard');
    const said = 'keyboard from ' + ime.top + ' px (' + now.keyboard + ' CSS px), field ' + placed.top + '–' + placed.bottom + ' px before and '
      + shown.top + '–' + shown.bottom + ' px with the keyboard, WebView ' + view.height + ' px tall, ' + insetsText(now);
    if (wrong.length) throw new Error(wrong.join('; ') + ' — ' + said);
    await back();
    await waitFor(() => !parseSystemBars(quiet('dumpsys window')).ime, 10000, 'The keyboard did not go down');
    await waitFor(async () => { const after = await insetsNow(); return after.keyboard === 0 && after.bottom > 0; }, 10000, '--android-inset-* did not follow the keyboard down');
    await measureView();
    return said + '; after back: ' + insetsText(await insetsNow());
  });

  // Last, as it lets go of the page this check speaks to: changing the navigation mode is an
  // overlay change. It relaunched the activity until N3 (assetsPaths in configChanges), and a
  // DevTools session on the app across a relaunch aborted the process twice (FORTIFY: a
  // destroyed mutex), so the check still lets go first and looks from outside.
  await step('내비게이션을 바꾸면: 앱이 남고 탭이 새 바 위에', async () => {
    const other = mode === 'buttons' ? 'gesture' : 'buttons';
    const switched = quiet('date +%s') + '.000';
    cdp.close();
    setNavigation(other);
    await sleep(12000);
    inFront(pid);
    shot('relaunched-' + other);
    const log = String(adb(['logcat', '-d', '-v', 'threadtime', '-T', switched], { allowFail: true }));
    const relaunched = /finishDrawing of relaunch: Window\{\S+ u\d+ ([^\s/]+)\//.exec(log.split('\n').filter((line) => line.includes(packageName + '/')).join('\n'))?.[1] === packageName;
    const lost = log.split('\n').filter((line) => line.includes("Couldn't find callback id") && line.includes(' ' + pid + ' ')).length;
    return other + ' navigation; the activity ' + (relaunched ? 'relaunched' : 'stayed') + ', the same process ' + pid + ' is in front; '
      + lost + " \"Couldn't find callback id\" warnings in 12 s (see the screenshot for the tabs)";
  });

  await endChecks();
}

// ---- Notifications ----

// The centre of the first native node whose attributes match, from a uiautomator dump.
export function nodeCentre(xml, pattern) {
  for (const [node] of xml.matchAll(/<node\b[^>]*>/g)) {
    if (!pattern.test(node)) continue;
    const bounds = /\bbounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"/.exec(node);
    if (!bounds) continue;
    const [left, top, right, bottom] = bounds.slice(1).map(Number);
    if (right > left && bottom > top) return { x: Math.round((left + right) / 2), y: Math.round((top + bottom) / 2) };
  }
  return null;
}

// The alarms of a package in dumpsys alarm: each entry naming it with the lines
// that follow it (its type, origWhen, window and flags).
export function packageAlarms(dumpsys, packageName) {
  const lines = dumpsys.split('\n');
  const entries = [];
  for (let index = 0; index < lines.length; index += 1) {
    const owner = /^\s*(?:RTC|RTC_WAKEUP|ELAPSED|ELAPSED_WAKEUP) #\d+: Alarm\{.* (\S+)\}\s*$/.exec(lines[index])?.[1];
    if (owner !== packageName) continue;
    const entry = [lines[index].trim()];
    for (let next = index + 1; next < lines.length && /^\s{6,}\S/.test(lines[next]) && !/ #\d+: Alarm\{/.test(lines[next]); next += 1) {
      entry.push(lines[next].trim());
    }
    entries.push(entry.join(' | '));
  }
  return entries;
}

// The package's posted notifications in dumpsys notification --noredact,
// each record with its extras.
export function packageNotifications(dumpsys, packageName) {
  return dumpsys.split(/\n(?=\s*NotificationRecord\()/)
    .filter((record) => /^\s*NotificationRecord\(/.test(record) && record.includes('pkg=' + packageName + ' '))
    .map((record) => record.split(/\n\s*(?:mAdjustments|mSoundUri|  Notification List|NotificationRecord\()/)[0]);
}

// Attaches to the app the system started (a tap on its notification): the
// process, its WebView's DevTools socket, the page.
async function attachRunning() {
  const pid = await waitFor(() => quiet('pidof ' + packageName) || null, 30000, 'The app process did not start');
  pids.add(Number(pid));
  if (forwarded) adb(['forward', '--remove', 'tcp:' + forwarded], { allowFail: true });
  forwarded = Number(String(adb(['forward', 'tcp:0', 'localabstract:webview_devtools_remote_' + pid])).trim());
  const target = await waitFor(async () => (await appPages())[0] ?? null, 60000,
    "The WebView's DevTools socket did not answer (a debug build enables it)");
  await attachPage(target);
  return Number(pid);
}

function detach() {
  cdp?.close();
  cdp = null;
  if (forwarded) adb(['forward', '--remove', 'tcp:' + forwarded], { allowFail: true });
  forwarded = null;
}

// The device's clock (seconds are enough for minutes-away moments).
const deviceNow = () => Number(quiet('date +%s')) * 1000;

// Processes the system started for the app without an activity (an alarm's
// broadcast, a boot receiver): their pids, so their logcat lines are kept.
function trackStartedProcesses() {
  const all = String(adb(['logcat', '-d', '-v', 'threadtime', '-T', since], { allowFail: true }));
  const pattern = new RegExp('Start proc (\\d+):' + packageName.replace(/\./g, '\\.') + '/');
  for (const line of all.split('\n')) {
    const pid = pattern.exec(line)?.[1];
    if (pid) pids.add(Number(pid));
  }
}

async function until(at, what) {
  const wait = at - deviceNow();
  if (wait > 20 * 60000) throw new Error(what + ' is ' + Math.round(wait / 60000) + ' minutes away');
  if (wait > 0) await sleep(wait);
}

async function notifications() {
  await firstRun();
  let block = null;
  let todo = null;
  // Device wall-clock text for an instant: the page runs in the device's zone.
  const local = (ms) => evaluate((ms) => {
    const at = new Date(ms);
    const pad = (n) => String(n).padStart(2, '0');
    return { day: at.getFullYear() + '-' + pad(at.getMonth() + 1) + '-' + pad(at.getDate()), time: pad(at.getHours()) + ':' + pad(at.getMinutes()) };
  }, ms);

  await step('가짜 계획과 할 일 (IPC, 네트워크 없음)', async () => {
    for (const id of ['planner', 'proactive', 'calendar']) await ipc('set_extension', { id, enabled: true });
    // The planner takes whole minutes.
    const now = Math.floor(deviceNow() / 60000) * 60000;
    const five = 5 * 60000;
    const from = Math.floor(now / five) * five;
    const free = Math.ceil((now + 15 * 60000) / five) * five;
    const [today, start, end] = [await local(from), await local(from), await local(free)];
    if (end.day !== today.day) throw new Error('Run the check before 23:30: the plan must start today');
    // Every hour of every day, but the next quarter of an hour taken off, so the first block starts after it.
    const { version, ...hours } = await ipc('planner_get_availability');
    hours.time_zone = 'Asia/Seoul';
    hours.rules = [1, 2, 3, 4, 5, 6, 7].map((weekday) => ({ weekday, start_local: '00:00', end_local: '24:00', kind: 'work' }));
    hours.exceptions = [{ date: today.day, kind: 'off', start_local: start.time, end_local: end.time }];
    hours.prefs = { ...hours.prefs, day_start_local: '00:00', day_end_local: '24:00', max_daily_focus_min: 480 };
    await ipc('planner_put_availability', { availability: hours, expectedVersion: version });
    let session = await ipc('planner_start_intake', { intake: { input: {
      title: '알림 확인 보고서', deliverable: '보고서', due_at: new Date(now + 2 * 86400000).toISOString(),
      estimated_scope: 'small', current_progress: '시작 전',
    } } });
    session = await ipc('planner_answer_intake', { id: session.id, answers: [{ question_key: 'availability_confirmed', action: 'answer', value: true }], expectedVersion: session.version });
    const approval = await ipc('planner_approve_draft', { id: session.id, expectedVersion: session.version });
    const plan = await ipc('planner_create_plan', { plan: { scope: { goal_id: approval.session.goal_id }, horizon: {
      start: new Date(now).toISOString(), end: new Date(now + 3 * 86400000).toISOString(),
    } } });
    const first = (candidate) => Math.min(...candidate.blocks.map((b) => Date.parse(b.start_at)));
    const earliest = [...plan.candidates].filter((candidate) => candidate.blocks.length).sort((a, b) => first(a) - first(b))[0];
    if (!earliest) throw new Error('The plan has no candidate with blocks');
    const approved = await ipc('planner_approve_candidate', { planId: plan.id, candidateId: earliest.id, availabilityVersion: plan.availability_version });
    block = [...approved.blocks].sort((a, b) => Date.parse(a.start_at) - Date.parse(b.start_at))[0];
    block.reminder = Date.parse(block.start_at) - 10 * 60000;
    if (block.reminder < deviceNow() + 2 * 60000) throw new Error('The first block starts at ' + block.start_at + ': its reminder would come before the app is closed');
    // A todo due fourteen minutes after the block's reminder, reminded ten minutes before.
    const due = await local(block.reminder + 14 * 60000);
    todo = await ipc('calendar_create_todo', { todo: { title: '서류 제출', day: due.day, time: due.time, reminder_minutes: 10 } });
    todo.reminder = block.reminder + 4 * 60000;
    // As dumpsys alarm writes the moments (device time), read while the page is there.
    const stamp = async (ms) => { const { day, time } = await local(ms); return 'origWhen=' + day + ' ' + time + ':00'; };
    block.when = await stamp(block.reminder);
    todo.when = await stamp(todo.reminder);
    const snapshot = await ipc('proactive_snapshot');
    await ipc('proactive_save', { settings: {
      ...snapshot.settings, notifications_enabled: true, block_reminders: true,
      quiet_hours: { ...snapshot.settings.quiet_hours, enabled: false },
    } });
    return 'block ' + block.id + ' at ' + (await local(Date.parse(block.start_at))).time + ' (policy ' + earliest.policy + '), its reminder at '
      + (await local(block.reminder)).time + '; todo ' + due.time + ', its reminder at ' + (await local(todo.reminder)).time + '; block reminders on';
  });

  await step('알림 권한 요청 → 허용', async () => {
    const before = await ipc('notification_authorization');
    // The command waits for the person's answer in the system dialog.
    await evaluate(() => { window.__permission = window.__TAURI_INTERNALS__.invoke('notification_request_permission'); return true; });
    const allow = await waitFor(() => nodeCentre(nativeUi(), /resource-id="com\.android\.permissioncontroller:id\/permission_allow_button"/), 20000,
      'The system did not ask for the notification permission');
    await settle();
    shot('permission-dialog');
    shell('input tap ' + allow.x + ' ' + allow.y);
    const result = await evaluate(() => window.__permission);
    if (result.status !== 'authorized') throw new Error('notification_request_permission answered ' + JSON.stringify(result));
    const after = await ipc('notification_authorization');
    const granted = /android\.permission\.POST_NOTIFICATIONS: granted=true/.test(quiet('dumpsys package ' + packageName));
    if (after !== 'authorized' || !granted) throw new Error('After Allow: ' + after + ', POST_NOTIFICATIONS granted ' + granted);
    return before + ' → ' + after + ', POST_NOTIFICATIONS granted';
  });

  await step('OS가 두 알림을 정확한 알람으로 쥠', async () => {
    // What the OS holds, and what the app reads back from it (notification_schedule_status, which
    // 설정 › 알림's 예약된 알림 row shows, C33).
    const alarms = await waitFor(() => {
      const listed = packageAlarms(quiet('dumpsys alarm'), packageName);
      return listed.length >= 2 ? listed : null;
    }, 45000, 'The OS holds fewer than two alarms of the app');
    writeFileSync(join(out, 'alarms-scheduled.txt'), alarms.join('\n') + '\n');
    for (const [name, when] of [['block', block.when], ['todo', todo.when]]) {
      const alarm = alarms.find((entry) => entry.includes(when));
      if (!alarm) throw new Error('No alarm of the ' + name + ' at ' + when + ' in dumpsys alarm (alarms-scheduled.txt)');
      if (!/RTC_WAKEUP/.test(alarm) || !/window=0\b/.test(alarm)) throw new Error('The ' + name + "'s alarm is not an exact wake-up: " + alarm);
    }
    const held = await ipc('notification_schedule_status');
    if (!held.supported || held.exact !== true || !(held.scheduled >= 2)) throw new Error('notification_schedule_status answered ' + JSON.stringify(held));
    const today = await ipc('planner_today');
    await settle();
    shot('today-scheduled');
    return alarms.length + ' alarm(s) of the app, the block\'s and the todo\'s RTC_WAKEUP with window=0 at their moments; '
      + 'notification_schedule_status ' + JSON.stringify(held) + '; 오늘 shows ' + today.blocks.length + ' block(s)';
  });

  await step('최근 앱에서 밀어 닫기 → 프로세스 끝, 알람은 남음', async () => {
    detach();
    shell('input keyevent KEYCODE_APP_SWITCH');
    await sleep(2500);
    shot('recents');
    const size = /(?:Override|Physical) size: (\d+)x(\d+)/.exec(quiet('wm size'));
    const [width, height] = size ? [Number(size[1]), Number(size[2])] : [1080, 2400];
    shell('input swipe ' + Math.round(width / 2) + ' ' + Math.round(height * 0.5) + ' ' + Math.round(width / 2) + ' ' + Math.round(height * 0.05) + ' 300');
    let how = 'swiped up in recents';
    try {
      await waitFor(() => quiet('pidof ' + packageName) === '', 10000, '');
    } catch {
      // Not force-stop: that would take the alarms with the app.
      shell('am kill ' + packageName);
      how += '; the process stayed, so am kill (not force-stop)';
      await waitFor(() => quiet('pidof ' + packageName) === '', 15000, 'The app process did not end');
    }
    shell('input keyevent KEYCODE_HOME');
    const left = packageAlarms(quiet('dumpsys alarm'), packageName);
    if (left.length < 2) throw new Error('The alarms went with the app: ' + left.length + ' left');
    return how + '; no app process; ' + left.length + ' alarm(s) still set';
  });

  await step('그 시각: 앱 없이 블록 알림 (dumpsys notification)', async () => {
    await until(block.reminder - 5000, 'The block\'s reminder');
    const before = quiet('pidof ' + packageName) || 'none';
    const posted = await waitFor(() => packageNotifications(quiet('dumpsys notification --noredact'), packageName)
      .find((record) => record.includes('곧 시작하는 블록')) ?? null, 90000, 'No block reminder was posted')
      .finally(trackStartedProcesses);
    writeFileSync(join(out, 'notification-block.txt'), posted + '\n');
    const late = deviceNow() - block.reminder;
    shell('cmd statusbar expand-notifications');
    await sleep(1500);
    shot('shade-block');
    const channel = /channel=(\S+)/.exec(posted)?.[1] ?? '?';
    return 'app process 5 s before: ' + before + '; posted (channel ' + channel + '), read ' + Math.round(late / 1000) + ' s after its moment';
  });

  await step('알림 누르기 → 오늘이 그 블록을 가리킴', async () => {
    const node = await waitFor(() => nodeCentre(nativeUi(), /text="곧 시작하는 블록"/), 15000, 'The notification is not in the shade');
    shell('input tap ' + node.x + ' ' + node.y);
    await waitFor(() => resumedPackage(quiet('dumpsys activity activities')) === packageName, 30000, 'The app did not come to the front');
    const pid = await attachRunning();
    await waitText('main h1', '오늘', 30000);
    const pointed = await waitFor(() => evaluate((id) => {
      const row = document.getElementById('today-block-row-' + id);
      return row && (row.classList.contains('pointed') || document.activeElement === row) ? row.textContent.replace(/\s+/g, ' ').trim() : null;
    }, block.id), 30000, '오늘 does not point at the block');
    await settle();
    shot('tapped-today');
    return 'tapped at ' + node.x + ',' + node.y + '; pid ' + pid + '; 오늘 points at “' + pointed + '”';
  });

  // Logcat starts again with the reboot: what came before is kept and checked on its own.
  let beforeReboot = null;
  await step('재부팅 → 할 일 알림의 알람이 돌아옴', async () => {
    trackStartedProcesses();
    beforeReboot = collectLogcat();
    renameSync(join(out, 'logcat.txt'), join(out, 'logcat-before-reboot.txt'));
    detach();
    adb(['reboot'], { allowFail: true, timeout: 60000 });
    await waitFor(() => deviceState(serial) !== 'device', 60000, 'The emulator did not go down for the reboot', 1000).catch(() => {});
    await waitFor(() => deviceState(serial) === 'device' && quiet('getprop sys.boot_completed') === '1', 300000, 'The emulator did not boot again', 2000);
    quiet('input keyevent KEYCODE_WAKEUP');
    quiet('wm dismiss-keyguard');
    quiet('svc power stayon true');
    if (quiet('settings get global airplane_mode_on') !== '1') throw new Error('Airplane mode is off after the reboot');
    const when = todo.when;
    const alarms = await waitFor(() => {
      const listed = packageAlarms(quiet('dumpsys alarm'), packageName);
      return listed.some((entry) => entry.includes(when)) ? listed : null;
    }, 90000, "The todo's alarm (" + when + ') did not come back after the reboot');
    writeFileSync(join(out, 'alarms-rebooted.txt'), alarms.join('\n') + '\n');
    if (deviceNow() >= todo.reminder) throw new Error('The reboot outlasted the todo\'s reminder');
    const restorer = /Start proc \d+:[^ ]+ for broadcast \{[^}]*LocalNotificationRestoreReceiver\}/.test(String(adb(['logcat', '-d'], { allowFail: true })));
    return alarms.length + ' alarm(s) of the app after the reboot (alarms-rebooted.txt)'
      + (restorer ? ', put back by the plugin\'s boot receiver' : '') + '; no activity started';
  }, { soft: true });

  await step('그 시각: 재부팅 뒤 할 일 알림', async () => {
    await until(todo.reminder - 5000, 'The todo\'s reminder');
    const posted = await waitFor(() => packageNotifications(quiet('dumpsys notification --noredact'), packageName)
      .find((record) => record.includes('서류 제출')) ?? null, 90000, 'No todo reminder after the reboot')
      .finally(trackStartedProcesses);
    writeFileSync(join(out, 'notification-todo.txt'), posted + '\n');
    shell('cmd statusbar expand-notifications');
    await sleep(1500);
    shot('shade-todo');
    shell('cmd statusbar collapse');
    return 'posted ' + Math.round((deviceNow() - todo.reminder) / 1000) + ' s after its moment, the app process ' + (quiet('pidof ' + packageName) || 'none');
  }, { soft: true });

  await step('logcat 재부팅 전: 패닉·치명 오류 없음', async () => {
    if (!beforeReboot) throw new Error('The reboot step did not collect it');
    if (beforeReboot.problems.length) throw new Error(beforeReboot.problems.length + ': ' + beforeReboot.problems.slice(0, 3).join(' | '));
    return beforeReboot.kept.length + " of the app's lines in logcat-before-reboot.txt";
  });

  await endChecks();

  // What the run scheduled must not fire or be restored on the AVD's next boot.
  await step('정리: 앱 자료 지우기 (예약도 함께)', async () => {
    detach();
    shell('pm clear ' + forUser() + packageName);
    const left = packageAlarms(quiet('dumpsys alarm'), packageName);
    if (left.length) throw new Error(left.length + ' alarm(s) left after pm clear');
    return 'no alarm of the app left';
  });
}

// ---- Server push (--scenario push, N5; PHASE8-PLAN §2.6, docs/ANDROID.md "Server push") ----
// The emulator has no Google Play services, so no FCM token and no Google: a run puts a push key on the
// phone with the debug build's PushCheckReceiver (as PushPlugin.enable would after Firebase gave a token)
// and hands it sealed pushes the way Google Play services does, a broadcast to Firebase's own receiver
// (FirebaseInstanceIdReceiver, as root), which starts PushService; without root, PushCheckReceiver hands
// them to the same code. The first pushes are crates/device-sync's golden ones (Python's cryptography
// sealed them); sealPush seals the others the same way in Node. The APK must carry server push: built
// with Firebase values (any of the right form; nothing reaches Firebase).
export const PUSH_GOLDEN = 'crates/device-sync/tests/golden/push-sealed.ndjson';
export const PUSH_CHECK_RECEIVER = 'io.github.eflat4617.ohmyrhythm.push.PushCheckReceiver';
export const PUSH_CHECK_ACTION = 'io.github.eflat4617.ohmyrhythm.push.CHECK_';
export const FCM_RECEIVER = 'com.google.firebase.iid.FirebaseInstanceIdReceiver';
export const PUSH_SERVICE = 'io.github.eflat4617.ohmyrhythm.push.PushService';
// FLAG_INCLUDE_STOPPED_PACKAGES: a push reaches an app no one opened since it was installed, as FCM's do.
const INCLUDE_STOPPED = 0x20;

// A payload sealed for a device as the server seals it (crates/device-sync/src/push.rs): the nonce, the
// AES-256-GCM ciphertext and its tag, "rhythm/push/v1", a zero byte and the device id as associated data;
// the data message carries it unpadded base64url beside v "1".
export function sealPush({ key, device, nonce, payload }) {
  const cipher = createCipheriv('aes-256-gcm', Buffer.from(key, 'hex'), Buffer.from(nonce, 'hex'));
  cipher.setAAD(Buffer.concat([Buffer.from('rhythm/push/v1'), Buffer.from([0]), Buffer.from(device, 'utf8')]));
  const sealed = Buffer.concat([Buffer.from(nonce, 'hex'), cipher.update(payload, 'utf8'), cipher.final(), cipher.getAuthTag()]);
  return { sealed: sealed.toString('hex'), data: { v: '1', c: sealed.toString('base64url') } };
}

// A meta-data value in aapt2's xmltree of a manifest (`A: …android:value(0x01010024)=false` under its name).
export function metaValue(xmltree, name) {
  const lines = xmltree.split('\n');
  const at = lines.findIndex((line) => line.includes(':name(0x01010003)="' + name + '"'));
  if (at < 0) return null;
  const value = /android:value\(0x[0-9a-f]+\)=("?)([^"\s]*)\1/.exec(lines[at + 1] ?? '');
  return value ? value[2] : null;
}

// The permissions a manifest's xmltree asks for, sorted.
export function manifestPermissions(xmltree) {
  const lines = xmltree.split('\n');
  const names = lines.flatMap((line, index) => (/E: uses-permission\b/.test(line) ? [/:name\(0x01010003\)="([^"]+)"/.exec(lines[index + 1] ?? '')?.[1]] : []));
  return [...new Set(names.filter(Boolean))].sort();
}

// The am command that hands a data message to the app: as Google Play services does (root), or to the
// debug build's check receiver.
export function pushDelivery(packageName, data, { root }) {
  const extras = Object.entries(data).map(([name, value]) => {
    if (!/^[a-z]+$/.test(name) || !/^[A-Za-z0-9_-]+$/.test(value)) throw new Error('Not a data message of the push format: ' + name);
    return '--es ' + name + ' ' + value;
  }).join(' ');
  return root
    ? 'am broadcast -n ' + packageName + '/' + FCM_RECEIVER + ' -a com.google.android.c2dm.intent.RECEIVE -f ' + INCLUDE_STOPPED + ' ' + extras
    : 'am broadcast -n ' + packageName + '/' + PUSH_CHECK_RECEIVER + ' -a ' + PUSH_CHECK_ACTION + 'DELIVER -f ' + INCLUDE_STOPPED + ' ' + extras;
}

async function pushOnEmulator() {
  const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  const [notifyGolden, keyGolden] = readFileSync(join(repoRoot, PUSH_GOLDEN), 'utf8').trim().split('\n').map((line) => JSON.parse(line));
  const device = notifyGolden.device;
  const firstKey = notifyGolden.key;
  const secondKey = keyGolden.key;
  const nonce = () => randomBytes(12).toString('hex');
  const notify = (key, id, title, body, target) => sealPush({ key, device, nonce: nonce(), payload: JSON.stringify({
    v: 1, id, kind: 'notify', at_ms: deviceNow(), category: 'cybercampus', title, body, target,
  }) });
  const bare = (key, id, kind) => sealPush({ key, device, nonce: nonce(), payload: JSON.stringify({ v: 1, id, kind, at_ms: deviceNow() }) });
  let root = false;
  const deliver = (data) => {
    const answer = shell(pushDelivery(packageName, data, { root }));
    if (!/Broadcast completed: result=/.test(answer)) throw new Error('am broadcast answered ' + answer);
  };
  const pushLines = () => quiet('logcat -d -v brief -s RhythmPush:*').split('\n').filter((line) => /RhythmPush/.test(line)).map((line) => line.trim());
  // The RhythmPush lines a delivery added, once one says what is wanted.
  const afterDelivery = async (data, wanted) => {
    const before = pushLines().length;
    deliver(data);
    return waitFor(() => {
      const added = pushLines().slice(before);
      return added.some((line) => line.includes(wanted)) ? added : null;
    }, 20000, 'No "' + wanted + '" from the app after the push');
  };
  const posted = (title) => packageNotifications(quiet('dumpsys notification --noredact'), packageName).find((record) => record.includes(title)) ?? null;
  const checkKeys = (key) => shell('am broadcast -n ' + packageName + '/' + PUSH_CHECK_RECEIVER + ' -a ' + PUSH_CHECK_ACTION + 'KEYS -f ' + INCLUDE_STOPPED
    + ' --es key ' + key + ' --es device ' + device);
  const tapInShade = async (title) => {
    shell('cmd statusbar expand-notifications');
    const node = await waitFor(() => nodeCentre(nativeUi(), new RegExp('text="' + title + '"')), 15000, 'The push "' + title + '" is not in the shade');
    shell('input tap ' + node.x + ' ' + node.y);
    return node;
  };

  // A release has no check receiver: it gets only what needs no push key (`pushOnRelease`).
  let checkReceiver = true;

  await firstRun();

  await step('서버 알림이 든 APK: PushService, Firebase가 혼자 시작하지 않음', async () => {
    const manifest = String(spawnSync(tools.aapt2, ['dump', 'xmltree', '--file', 'AndroidManifest.xml', resolve(repoRoot, options.apk)], { encoding: 'utf8' }).stdout);
    writeFileSync(join(out, 'push-manifest.txt'), manifest);
    checkReceiver = manifest.includes(PUSH_CHECK_RECEIVER);
    if (!manifest.includes(PUSH_SERVICE)) throw new Error('No PushService in the APK: build it with the Firebase values (docs/ANDROID.md "Server push")');
    if (manifest.includes('com.google.firebase.provider.FirebaseInitProvider')) throw new Error("Firebase's start-up provider is in the APK");
    const flags = { firebase_messaging_auto_init_enabled: 'false', firebase_analytics_collection_deactivated: 'true',
      delivery_metrics_exported_to_big_query_enabled: 'false' };
    for (const [name, value] of Object.entries(flags)) {
      const found = metaValue(manifest, name);
      if (found !== value) throw new Error(name + ' is ' + found + ', not ' + value);
    }
    const permissions = manifestPermissions(manifest);
    if (!quiet('dumpsys package ' + packageName).includes('com.google.firebase.MESSAGING_EVENT')) throw new Error('PushService does not take MESSAGING_EVENT');
    return 'PushService with MESSAGING_EVENT, no FirebaseInitProvider, auto init, Analytics and BigQuery metrics off'
      + (checkReceiver ? '' : ', no check receiver (a release)') + '; permissions: ' + permissions.join(', ');
  });

  if (!checkReceiver) {
    await pushOnRelease({ notifyGolden, pushLines, posted });
    return;
  }

  await step('Rust가 서버 알림의 문구를 넘김', async () => {
    const preferences = await waitFor(() => {
      const text = quiet('run-as ' + packageName + ' cat shared_prefs/rhythm-push.xml');
      return text.includes('words') ? text : null;
    }, 20000, 'No words in shared_prefs/rhythm-push.xml: Rust did not configure PushPlugin');
    for (const word of ['notices', 'proposals', 'server', '서버 작업', 'cybercampus']) {
      if (!preferences.includes(word)) throw new Error('The words lack ' + word);
    }
    return 'shared_prefs/rhythm-push.xml holds the words (the channels, push\'s own server channel, the categories\' routes)';
  });

  await step('알림 권한 (pm grant)', async () => {
    shell('pm grant ' + forUser() + packageName + ' android.permission.POST_NOTIFICATIONS');
    if (!/android\.permission\.POST_NOTIFICATIONS: granted=true/.test(quiet('dumpsys package ' + packageName))) throw new Error('Not granted');
    return 'POST_NOTIFICATIONS granted';
  });

  await step('푸시 열쇠 (검사용 수신기): AndroidKeyStore로 잠긴 파일', async () => {
    checkKeys(firstKey);
    const sealed = await waitFor(() => {
      const bytes = adb(['exec-out', 'run-as', packageName, 'cat', 'no_backup/rhythm-push.keys'], { allowFail: true, binary: true });
      return bytes && bytes.length > 28 ? Buffer.from(bytes) : null;
    }, 15000, 'No no_backup/rhythm-push.keys');
    if (sealed.includes(Buffer.from(firstKey, 'hex')) || sealed.includes(Buffer.from(device))) throw new Error('The key or the device id is plain in the file');
    return 'no_backup/rhythm-push.keys, ' + sealed.length + ' bytes, neither the key nor the device id in it';
  });

  await step('앱 닫기 (프로세스 없음)', async () => {
    detach();
    shell('input keyevent KEYCODE_HOME');
    await sleep(1500);
    // As Android ends an app in the background; not force-stop, after which no push would wake it.
    const pid = quiet('pidof ' + packageName);
    if (pid) quiet('run-as ' + packageName + ' kill -9 ' + pid);
    await waitFor(() => quiet('pidof ' + packageName) === '', 15000, 'The app process did not end');
    return 'HOME, then the process ' + (pid || '?') + ' killed as Android does in the background (not force-stop): no process';
  });

  await step('root: Google Play 서비스처럼 Firebase의 수신기로', async () => {
    adb(['root'], { allowFail: true, timeout: 60000 });
    await sleep(2000);
    adb(['wait-for-device'], { timeout: 60000 });
    root = quiet('id -u') === '0';
    if (!root) throw new Error('adb root did not take: the pushes go to PushCheckReceiver');
    return 'adbd as root: pushes go to ' + FCM_RECEIVER;
  }, { soft: true });

  await step('앱 없이 골든 notify → PushService가 열어 알림 (채널 공지)', async () => {
    const lines = await afterDelivery(notifyGolden.data, 'notify: shown');
    const payload = JSON.parse(notifyGolden.payload);
    const record = await waitFor(() => posted(payload.title), 15000, 'No notification "' + payload.title + '"');
    writeFileSync(join(out, 'push-notification.txt'), record + '\n');
    const channel = /channel=(\S+)/.exec(record)?.[1];
    if (channel !== 'notices') throw new Error('Channel ' + channel + ', not notices');
    if (!record.includes('마감 12월 1일 23:59')) throw new Error('The body is not the golden one');
    trackStartedProcesses();
    if (resumedPackage(quiet('dumpsys activity activities')) === packageName) throw new Error('The activity started for a push');
    shell('cmd statusbar expand-notifications');
    await sleep(1500);
    shot('push-shade');
    shell('cmd statusbar collapse');
    return (root ? "through Firebase's receiver" : 'through PushCheckReceiver') + '; "' + payload.title + '" on channel notices, no activity; '
      + lines.join(' | ');
  });

  await step('앱 없이 key → 조용한 알림 (채널 서버 작업)', async () => {
    checkKeys(secondKey);
    await afterDelivery(keyGolden.data, 'key: no app running, shown');
    const record = await waitFor(() => posted('서버 작업이 멈춰 있습니다'), 15000, 'No quiet notification for the key push');
    const channel = /channel=(\S+)/.exec(record)?.[1];
    if (channel !== 'server') throw new Error('Channel ' + channel + ', not server');
    const importance = /mId='server'[^}]*?mImportance=(\d)/.exec(quiet('dumpsys notification'))?.[1];
    return 'the second key kept beside the first; "서버 작업이 멈춰 있습니다" on channel server' + (importance ? ' (importance ' + importance + ')' : '');
  });

  await step('알림 누르기 → 앱이 앞으로, 알림은 지워짐', async () => {
    const title = JSON.parse(notifyGolden.payload).title;
    const node = await tapInShade(title);
    await waitFor(() => resumedPackage(quiet('dumpsys activity activities')) === packageName, 30000, 'The app did not come to the front');
    const pid = await attachRunning();
    await waitText('main h1', '오늘', 30000);
    await waitFor(() => posted(title) === null, 15000, 'The tapped notification stayed');
    await settle();
    shot('push-tapped');
    return 'tapped at ' + node.x + ',' + node.y + '; pid ' + pid + ', 오늘 in front, the notification gone';
  });

  await step('앱이 떠 있을 때 notify → 알림 → 누르기 → 화면이 대상을 받음', async () => {
    await evaluate(() => {
      window.__pushOpened = [];
      const internals = window.__TAURI_INTERNALS__;
      return internals.invoke('plugin:event|listen', { event: 'device-sync://push-opened', target: { kind: 'Any' },
        handler: internals.transformCallback((event) => window.__pushOpened.push(event.payload)) });
    });
    const title = '새 과제: 운영체제 2';
    await afterDelivery(notify(secondKey, randomUUID(), title, '마감 12월 3일 18:00', 'assignment/43').data, 'notify: shown');
    await waitFor(() => posted(title), 15000, 'No notification "' + title + '"');
    await tapInShade(title);
    const opened = await waitFor(() => evaluate(() => (window.__pushOpened.length ? window.__pushOpened : null)), 20000, 'The page heard no device-sync://push-opened');
    if (JSON.stringify(opened) !== JSON.stringify(['assignment/43'])) throw new Error('The page heard ' + JSON.stringify(opened));
    return 'device-sync://push-opened ' + JSON.stringify(opened);
  });

  await step('같은 푸시는 한 번만, 틀린 잠금과 다른 기기의 것은 버림', async () => {
    const again = notify(secondKey, randomUUID(), '새 과제: 두 번', '', 'assignment/44');
    await afterDelivery(again.data, 'notify: shown');
    const first = posted('새 과제: 두 번');
    if (!first) throw new Error('No notification "새 과제: 두 번"');
    const twice = await afterDelivery(again.data, 'already shown');
    if (twice.some((line) => line.includes('notify: shown'))) throw new Error('The second delivery showed it again');
    const flipped = again.data.c.slice(0, 40) + (again.data.c[40] === 'A' ? 'B' : 'A') + again.data.c.slice(41);
    const tampered = await afterDelivery({ v: '1', c: flipped }, 'does not open');
    const other = sealPush({ key: secondKey, device: '0190d5c7-3333-7444-8555-666677778888', nonce: nonce(), payload: JSON.stringify({
      v: 1, id: randomUUID(), kind: 'notify', at_ms: deviceNow(), category: 'cybercampus', title: '다른 기기', body: '' }) });
    const elsewhere = await afterDelivery(other.data, 'does not open');
    if (posted('다른 기기')) throw new Error('A push sealed for another device was shown');
    return [twice.at(-1), tampered.at(-1), elsewhere.at(-1)].join(' | ');
  });

  await step('앱이 떠 있을 때 key·sync → 앱에 넘김, 알림 없음', async () => {
    const key = await afterDelivery(bare(secondKey, randomUUID(), 'key').data, 'key: handed to the app');
    const sync = await afterDelivery(bare(secondKey, randomUUID(), 'sync').data, 'sync: handed to the app');
    return key.at(-1) + ' | ' + sync.at(-1);
  });

  await step('앞 열쇠로 잠근 푸시도 열림 (다시 등록한 직후)', async () => {
    const title = '새 과제: 앞 열쇠';
    await afterDelivery(notify(firstKey, randomUUID(), title, '', 'assignment/45').data, 'notify: shown');
    await waitFor(() => posted(title), 15000, 'No notification "' + title + '"');
    return '"' + title + '" shown';
  });

  await step('끄면 열쇠가 지워지고 푸시는 버림', async () => {
    shell('am broadcast -n ' + packageName + '/' + PUSH_CHECK_RECEIVER + ' -a ' + PUSH_CHECK_ACTION + 'OFF -f ' + INCLUDE_STOPPED);
    await waitFor(() => (quiet('run-as ' + packageName + ' ls no_backup').includes('rhythm-push.keys') ? null : true), 10000, 'The keys stayed');
    const lines = await afterDelivery(notify(secondKey, randomUUID(), '새 과제: 끈 뒤', '', 'assignment/46').data, 'push is off: dropped');
    if (posted('새 과제: 끈 뒤')) throw new Error('Shown after push was turned off');
    return 'no_backup/rhythm-push.keys gone; ' + lines.at(-1);
  });

  await endChecks();

  await step('정리: 앱 자료 지우기, adb root 끄기', async () => {
    detach();
    shell('pm clear ' + forUser() + packageName);
    if (root) {
      adb(['unroot'], { allowFail: true, timeout: 60000 });
      await sleep(2000);
      adb(['wait-for-device'], { timeout: 60000 });
    }
    return 'app data cleared' + (root ? ', adbd back to shell' : '');
  });
}

// --scenario push with a release APK (R8 shrank it; no check receiver, so no push key): as root, Rust's words are
// read from the app's preferences, a push through Firebase's receiver is dropped while push is off, and with the
// choice turned on in those preferences it is dropped for want of a key. PushService, PushInbox, PushState and
// PushKeys run under R8; what needs a key is the debug build's part of the scenario.
async function pushOnRelease({ notifyGolden, pushLines, posted }) {
  const prefs = '/data/data/' + packageName + '/shared_prefs/rhythm-push.xml';
  const deliverAs = async (wanted) => {
    const before = pushLines().length;
    const answer = shell(pushDelivery(packageName, notifyGolden.data, { root: true }));
    if (!/Broadcast completed: result=/.test(answer)) throw new Error('am broadcast answered ' + answer);
    return waitFor(() => {
      const added = pushLines().slice(before);
      return added.some((line) => line.includes(wanted)) ? added : null;
    }, 20000, 'No "' + wanted + '" from the app after the push');
  };
  const closeApp = async () => {
    detach();
    shell('input keyevent KEYCODE_HOME');
    await sleep(1500);
    const pid = quiet('pidof ' + packageName);
    if (pid) quiet('kill -9 ' + pid);
    await waitFor(() => quiet('pidof ' + packageName) === '', 15000, 'The app process did not end');
    return pid;
  };

  await step('root (a release refuses run-as)', async () => {
    adb(['root'], { allowFail: true, timeout: 60000 });
    await sleep(2000);
    adb(['wait-for-device'], { timeout: 60000 });
    if (quiet('id -u') !== '0') throw new Error('adb root did not take');
    return 'adbd as root';
  });

  await step('Rust가 서버 알림의 문구를 넘김 (R8 뒤의 PushPlugin.configure)', async () => {
    const text = await waitFor(() => {
      const read = quiet('cat ' + prefs);
      return read.includes('words') ? read : null;
    }, 20000, 'No words in ' + prefs);
    for (const word of ['notices', 'server', '서버 작업', 'cybercampus']) if (!text.includes(word)) throw new Error('The words lack ' + word);
    return prefs + ' holds the words';
  });

  await step('푸시가 꺼져 있으면 버림 (앱 없이, Firebase의 수신기로)', async () => {
    shell('pm grant ' + packageName + ' android.permission.POST_NOTIFICATIONS');
    const pid = await closeApp();
    const lines = await deliverAs('a push while push is off: dropped');
    trackStartedProcesses();
    if (posted(JSON.parse(notifyGolden.payload).title)) throw new Error('Shown while push is off');
    return 'process ' + pid + ' killed; ' + lines.at(-1);
  });

  await step('켠 기기에 열쇠가 없으면 버림 (PushKeys)', async () => {
    await closeApp();
    const text = quiet('cat ' + prefs);
    if (!text.includes('</map>')) throw new Error('No preferences to turn push on in');
    // The app is not running, so nothing holds the preferences in memory.
    const enabledLine = '<boolean name="enabled" value="true" />';
    quiet("sed -i 's#</map>#" + enabledLine + "</map>#' " + prefs);
    if (!quiet('cat ' + prefs).includes('name="enabled" value="true"')) throw new Error('The choice did not go into the preferences');
    const lines = await deliverAs('no push key on this device: dropped');
    trackStartedProcesses();
    return lines.at(-1);
  });

  await endChecks();

  await step('정리: 앱 자료 지우기, adb root 끄기', async () => {
    detach();
    shell('pm clear ' + packageName);
    adb(['unroot'], { allowFail: true, timeout: 60000 });
    await sleep(2000);
    adb(['wait-for-device'], { timeout: 60000 });
    return 'app data cleared, adbd back to shell';
  });
}

// ---- 백그라운드 계속 실행 (--scenario background and background-measure, B33) ----

// The check feed on the host's loopback, which the device reaches through adb reverse, and the
// notices it brings (src-tauri/src/feed/tests.rs writes scripts/fixtures/check-feed: v1 has the
// first, v2 adds the new one).
export const CHECK_FEED_PORT = 7831;
export const CHECK_FIRST = '백그라운드 확인 — 먼저 있던 공지';
export const CHECK_NEW = '백그라운드 확인 — 새 공지';
const CHECK_BOARD = 'sogang-academic';
const BACKGROUND = '백그라운드에서 계속 실행';
const BACKGROUND_PANE = '알림·백그라운드';
// dataSync in ServiceInfo's foreground service types.
const FOREGROUND_SERVICE_TYPE_DATA_SYNC = 1;

// The app's BackgroundService in dumpsys activity services: whether it runs, whether in the
// foreground, and its foreground service types.
export function parseServices(dumpsys, packageName) {
  for (const record of dumpsys.split(/\n(?=\s*\* ServiceRecord\{)/)) {
    // "* ServiceRecord{2b6e1f u0 <package>/.BackgroundService c:<package>}" (Android 14+ adds c:, the caller).
    const head = /^\s*\* ServiceRecord\{\S+ u\d+ ([^/\s]+)\/([^\s}]+)/.exec(record);
    if (!head || head[1] !== packageName || !head[2].endsWith('.BackgroundService')) continue;
    const foreground = /\bisForeground=(true|false)/.exec(record)?.[1];
    const types = /\btypes=0x([0-9a-f]+)/i.exec(record)?.[1];
    return { running: true, foreground: foreground === undefined ? null : foreground === 'true', types: types === undefined ? null : parseInt(types, 16) };
  }
  return { running: false, foreground: null, types: null };
}

// batterystats' durations ("1h 2m 3s 45ms") in milliseconds; null when there is none.
export function durationMs(text) {
  let total = null;
  for (const [, value, unit] of String(text).matchAll(/(\d+)(ms|d|h|m|s)(?![a-z])/g)) {
    total = (total ?? 0) + Number(value) * { d: 86400000, h: 3600000, m: 60000, s: 1000, ms: 1 }[unit];
  }
  return total;
}

// batterystats' sizes ("1.5KB") in bytes; null when unreadable.
export function byteSize(text) {
  const size = /^([\d.]+)\s*(B|KB|MB|GB)$/i.exec(String(text).trim());
  return size ? Math.round(Number(size[1]) * { B: 1, KB: 1024, MB: 1024 ** 2, GB: 1024 ** 3 }[size[2].toUpperCase()]) : null;
}

// The label batterystats gives an app's uid in user 0: 10152 → u0a152.
export function uidLabel(uid) {
  return 'u0a' + (uid - 10000);
}

// The app's numbers in dumpsys batterystats (its uid's section, and its line of the power
// estimate), cumulative since the last charge; what cannot be read is null.
export function parseBatteryStats(text, uid) {
  const label = uidLabel(uid);
  const lines = String(text).split('\n');
  const start = lines.findIndex((line) => line.trim() === label + ':');
  const section = [];
  if (start >= 0) {
    const indent = lines[start].search(/\S/);
    for (let index = start + 1; index < lines.length; index += 1) {
      if (lines[index].trim() && lines[index].search(/\S/) <= indent) break;
      section.push(lines[index].trim());
    }
  }
  const sum = (pattern, pick) => {
    let total = null;
    for (const line of section) {
      const found = pattern.exec(line);
      if (found) total = (total ?? 0) + pick(found);
    }
    return total;
  };
  const power = new RegExp('^\\s*UID ' + label + ': ([\\d.]+)', 'm').exec(text)?.[1];
  return {
    found: start >= 0,
    wakeLockMs: sum(/^Wake lock \S*Rhythm:background\S*: (.+?) (?:partial|realtime)/, (found) => durationMs(found[1]) ?? 0),
    wakeLocks: sum(/^Wake lock \S*Rhythm:background\S*: .*?\((\d+) times\)/, (found) => Number(found[1])),
    wakeupAlarms: sum(/^Wakeup alarm \S*BackgroundWake\S*: (\d+) times/, (found) => Number(found[1])),
    allWakeupAlarms: sum(/^Wakeup alarm \S+: (\d+) times/, (found) => Number(found[1])),
    foregroundServiceMs: sum(/^Foreground services?: (.+?) realtime/, (found) => durationMs(found[1]) ?? 0),
    cpuMs: sum(/^Total cpu time: u=(.+?) s=(.+)$/, (found) => (durationMs(found[1]) ?? 0) + (durationMs(found[2]) ?? 0)),
    networkBytes: sum(/^(?:Wi-Fi|Mobile) network: (\S+) received, (\S+) sent/, (found) => (byteSize(found[1]) ?? 0) + (byteSize(found[2]) ?? 0)),
    powerMah: power === undefined ? null : Number(power),
  };
}

// The uid's bytes in dumpsys netstats detail: the untagged history buckets of every network
// (rxBytes, txBytes; none in airplane mode), and the kernel's count of everything the uid sent
// and received since boot, the loopback included (mAppUidStatsMap: mapRxBytes, mapTxBytes).
export function parseNetstats(text, uid) {
  let found = false;
  let inUid = false;
  let inMap = false;
  let rxBytes = 0;
  let txBytes = 0;
  let mapRxBytes = null;
  let mapTxBytes = null;
  for (const line of String(text).split('\n')) {
    if (/^\s*mAppUidStatsMap:/.test(line)) {
      inMap = true;
      continue;
    }
    if (inMap) {
      const row = /^\s*(\d+) (\d+) (\d+) (\d+) (\d+)\s*$/.exec(line);
      if (row) {
        if (Number(row[1]) === uid) [mapRxBytes, mapTxBytes] = [Number(row[2]), Number(row[4])];
        continue;
      }
      if (/^\s*uid rxBytes/.test(line)) continue;
      inMap = false;
    }
    if (/\bident=/.test(line)) {
      const owner = /\buid=(-?\d+)\b.*?\btag=(0x[0-9a-f]+)/i.exec(line);
      inUid = Boolean(owner) && Number(owner[1]) === uid && /^0x0+$/i.test(owner[2]);
      continue;
    }
    if (!inUid) continue;
    const bucket = /\brb=(\d+)\b.*?\btb=(\d+)\b/.exec(line);
    if (bucket) {
      found = true;
      rxBytes += Number(bucket[1]);
      txBytes += Number(bucket[2]);
    }
  }
  return { found, rxBytes, txBytes, mapRxBytes, mapTxBytes };
}

// after − before of each number read after. The values are cumulative since the last charge, and
// batterystats lists one only once it is not zero (on the emulator the count starts when the
// measurement unplugs it), so one missing before counts from zero.
export function difference(after, before) {
  const result = {};
  for (const [key, value] of Object.entries(after)) {
    if (typeof value !== 'number') continue;
    const from = typeof before[key] === 'number' ? before[key] : 0;
    result[key] = Math.round((value - from) * 1e6) / 1e6;
  }
  return result;
}

let checkFeed = null;
// Radios found on under airplane mode and turned off for the run (prepareDevice), on again at its end.
const radiosTurnedOff = [];
// Whether Doze was on before the background check turned it on (null: not touched).
let dozeWasEnabled = null;

// The page loaded again in the same WebView, so the shell reads what IPC changed behind it.
async function reloadPage() {
  await cdp.send('Page.reload', {});
  await sleep(1000);
  await waitFor(() => evaluate(() => document.readyState === 'complete' && Boolean(window.__TAURI_INTERNALS__)).catch(() => false), 60000,
    'The page did not load again');
  await waitText('main h1', '오늘', 30000);
  await measureView();
}

// Serves scripts/fixtures/check-feed/<version>/ on the host's loopback and reverses its port to the device.
async function startCheckFeed() {
  const root = join(dirname(fileURLToPath(import.meta.url)), 'fixtures', 'check-feed');
  const state = { version: 'v1', requests: [] };
  const server = createServer((request, response) => {
    const path = new URL(request.url, 'http://127.0.0.1').pathname.replace(/^\/+/, '');
    state.requests.push({ at: Date.now(), version: state.version, path });
    const file = join(root, state.version, path);
    if (path.split('/').includes('..') || !existsSync(file) || !statSync(file).isFile()) {
      response.writeHead(404).end();
      return;
    }
    const body = readFileSync(file);
    response.writeHead(200, { 'content-type': 'application/octet-stream', 'content-length': body.length }).end(body);
  });
  await new Promise((done, fail) => {
    server.once('error', fail);
    server.listen(CHECK_FEED_PORT, '127.0.0.1', done);
  });
  checkFeed = { server, state };
  adb(['reverse', 'tcp:' + CHECK_FEED_PORT, 'tcp:' + CHECK_FEED_PORT]);
  return state;
}

async function stopCheckFeed() {
  if (!checkFeed) return;
  const { server } = checkFeed;
  checkFeed = null;
  if (serial && deviceState(serial) === 'device') adb(['reverse', '--remove', 'tcp:' + CHECK_FEED_PORT], { allowFail: true });
  await new Promise((done) => server.close(done));
}

// The debug build's check-feed.json in the app's data folder (src-tauri/src/feed/check.rs).
function writeCheckFeedFile(intervalSeconds) {
  const json = JSON.stringify({ port: CHECK_FEED_PORT, interval_seconds: intervalSeconds });
  shell('run-as ' + packageName + " sh -c 'echo " + Buffer.from(json).toString('base64') + " | base64 -d > check-feed.json'");
  const back = quiet('run-as ' + packageName + ' cat check-feed.json');
  if (back !== json) throw new Error('check-feed.json reads ' + JSON.stringify(back) + ' (a debug build is needed for run-as)');
}

function removeCheckFeedFile() {
  quiet('run-as ' + packageName + ' rm -f check-feed.json');
}

// The Rhythm 계정 server the app logs in to: the address written in it (src-tauri/src/device_sync/origin.rs,
// DECISIONS U48; the screen has no address field), or in a debug build the one its data folder's
// check-account-server.txt names, written here with run-as as check-feed.json is. A release build reads no such file.
export const ACCOUNT_SERVER = 'https://rhythm.type-allegro.dev';
const ACCOUNT_SERVER_FILE = 'check-account-server.txt';

function setAccountServer(origin) {
  removeAccountServer();
  if (origin === ACCOUNT_SERVER) return 'the address written in the app';
  shell('run-as ' + packageName + " sh -c 'echo " + Buffer.from(origin).toString('base64') + ' | base64 -d > ' + ACCOUNT_SERVER_FILE + "'");
  const back = quiet('run-as ' + packageName + ' cat ' + ACCOUNT_SERVER_FILE);
  if (back.trim() !== origin) throw new Error(ACCOUNT_SERVER_FILE + ' reads something else (a debug build is needed for run-as)');
  return ACCOUNT_SERVER_FILE + ' (a debug build\'s stand-in)';
}

function removeAccountServer() {
  quiet('run-as ' + packageName + ' rm -f ' + ACCOUNT_SERVER_FILE);
}

const services = () => parseServices(quiet('dumpsys activity services ' + packageName), packageName);
const backgroundAlarms = () => packageAlarms(quiet('dumpsys alarm'), packageName).filter((entry) => entry.includes('BackgroundWake'));
const ongoing = () => packageNotifications(quiet('dumpsys notification --noredact'), packageName)
  .find((record) => /channel=background\b/.test(record) || record.includes('백그라운드에서 실행 중')) ?? null;

// The notices extension on, 학부 학사공지 subscribed, notifications on for every notice, the permission granted.
async function noticesOn({ notify = true } = {}) {
  for (const id of notify ? ['sogang_notices', 'proactive'] : ['sogang_notices']) await ipc('set_extension', { id, enabled: true });
  let board = (await ipc('archive_sources')).find((source) => source.id === CHECK_BOARD);
  if (!board) throw new Error(CHECK_BOARD + ' is not in the catalog');
  if (!board.subscribed) await ipc('archive_subscribe', { id: CHECK_BOARD, subscribed: true });
  board = (await ipc('archive_sources')).find((source) => source.id === CHECK_BOARD);
  if (!board.subscribed && board.group) await ipc('archive_set_group', { id: board.group, enabled: true });
  board = (await ipc('archive_sources')).find((source) => source.id === CHECK_BOARD);
  if (!board.subscribed) throw new Error(CHECK_BOARD + ' did not become subscribed: ' + JSON.stringify(board));
  if (!notify) {
    await reloadPage();
    return CHECK_BOARD + ' subscribed (group ' + (board.group ?? 'none') + '), no notifications';
  }
  const snapshot = await ipc('proactive_snapshot');
  await ipc('proactive_save', { settings: {
    ...snapshot.settings, notifications_enabled: true, notification_sensitivity: 'all',
    quiet_hours: { ...snapshot.settings.quiet_hours, enabled: false },
  } });
  shell('pm grant ' + packageName + ' android.permission.POST_NOTIFICATIONS');
  const authorization = await ipc('notification_authorization');
  if (authorization !== 'authorized') throw new Error('notification_authorization is ' + authorization);
  // The shell read the extensions at its start: a reload shows what IPC turned on (설정's panes).
  await reloadPage();
  return CHECK_BOARD + ' subscribed (group ' + (board.group ?? 'none') + '), notifications on for all notices, POST_NOTIFICATIONS granted';
}

// The feed's first sync, from the check feed's v1.
async function firstSync(state) {
  const status = await waitFor(async () => {
    const now = await ipc('feed_status');
    return now.result === 'ok' && now.checked_at ? now : null;
  }, 120000, 'The first sync from the check feed did not end ok');
  const page = await ipc('archive_query', { query: { ascending: true } });
  const titles = (page.items ?? []).map((item) => item.title);
  if (!titles.includes(CHECK_FIRST)) throw new Error('The first notice is not in the archive: ' + titles.slice(0, 5).join(' | '));
  return 'feed ok at ' + status.checked_at + ' (generated ' + status.generated_at + '), ' + state.requests.length + ' request(s) to the check feed, “' + CHECK_FIRST + '” archived';
}

// 설정 › 알림·백그라운드's switch, pressed as a finger does, then the OS's answer.
async function switchBackground(on) {
  await openSettings(BACKGROUND_PANE);
  const said = await setSwitch(BACKGROUND, on);
  const service = await waitFor(() => {
    const now = services();
    return now.running === on ? now : null;
  }, 20000, 'BackgroundService is ' + (on ? 'not running' : 'still running') + ' (dumpsys activity services)').catch((error) => {
    writeFileSync(join(out, 'services-' + (on ? 'on' : 'off') + '-unexpected.txt'), quiet('dumpsys activity services ' + packageName) + '\n');
    throw error;
  });
  const status = await ipc('background_status');
  if (status.enabled !== on || status.running !== on) throw new Error('background_status: ' + JSON.stringify(status));
  const description = await evaluate((id) => document.getElementById(id)?.textContent.trim() ?? null, 'phone-background');
  return { said, service, status, description };
}

async function background() {
  const state = await startCheckFeed();
  try {
    await step('가짜 피드 준비 (호스트 루프백, adb reverse)', async () => {
      writeCheckFeedFile(60);
      return 'serving scripts/fixtures/check-feed/v1 on 127.0.0.1:' + CHECK_FEED_PORT + ', check-feed.json in the app\'s data folder (60 s between syncs)';
    });
    await firstRun();
    await step('공지·알림 켜기 (IPC)', noticesOn);
    await step('첫 동기화: 가짜 피드 v1', () => firstSync(state));

    await step('켜기: 설정의 스위치 → dataSync 포그라운드 서비스와 알림', async () => {
      const { said, service, description } = await switchBackground(true);
      writeFileSync(join(out, 'services-on.txt'), quiet('dumpsys activity services ' + packageName) + '\n');
      if (!service.foreground) throw new Error('The service is not in the foreground: ' + JSON.stringify(service));
      if (service.types !== FOREGROUND_SERVICE_TYPE_DATA_SYNC) throw new Error('Its foreground service types are ' + service.types + ', not dataSync');
      const posted = await waitFor(ongoing, 10000, 'No ongoing notification of the service');
      writeFileSync(join(out, 'notification-background.txt'), posted + '\n');
      const alarms = await waitFor(() => backgroundAlarms().length ? backgroundAlarms() : null, 10000, 'No wake alarm of the service');
      writeFileSync(join(out, 'alarms-background.txt'), alarms.join('\n') + '\n');
      await settle();
      shot('background-on');
      shell('cmd statusbar expand-notifications');
      await sleep(1500);
      shot('shade-background');
      shell('cmd statusbar collapse');
      return said + '; isForeground=true types=dataSync; channel ' + (/channel=(\S+)/.exec(posted)?.[1] ?? '?') + '; wake alarm: ' + alarms[0].slice(0, 120) + '; row: ' + description;
    });

    let pid = null;
    await step('홈 → 화면 끔 → Doze(force-idle)', async () => {
      pid = Number(quiet('pidof ' + packageName));
      detach();
      shell('input keyevent KEYCODE_HOME');
      await sleep(1500);
      shell('dumpsys battery unplug');
      shell('input keyevent KEYCODE_SLEEP');
      await waitFor(() => /mWakefulness=Asleep|mWakefulness=Dozing/.test(quiet('dumpsys power')), 15000, 'The screen did not go off');
      // The AVD ships with Doze turned off (config_enableAutoPowerModes); on for this run only.
      dozeWasEnabled = quiet('dumpsys deviceidle enabled deep') === '1';
      if (!dozeWasEnabled) shell('dumpsys deviceidle enable deep');
      const forced = shell('dumpsys deviceidle force-idle');
      const deep = quiet('dumpsys deviceidle get deep');
      if (deep !== 'IDLE') throw new Error('Doze: ' + forced + ' / deep ' + deep);
      if (quiet('pidof ' + packageName) !== String(pid)) throw new Error('The app process ended');
      return 'pid ' + pid + ' alive, screen off, ' + forced.split('\n')[0] + ', deep ' + deep;
    });

    await step('화면이 꺼진 채: 가짜 피드의 새 공지 → 알림', async () => {
      const switched = Date.now();
      state.version = 'v2';
      const posted = await waitFor(() => packageNotifications(quiet('dumpsys notification --noredact'), packageName)
        .find((record) => record.includes(CHECK_NEW)) ?? null, 240000, 'No notification of the new notice within 4 minutes');
      const seconds = Math.round((Date.now() - switched) / 1000);
      writeFileSync(join(out, 'notification-new-notice.txt'), posted + '\n');
      const deep = quiet('dumpsys deviceidle get deep');
      const screen = /mWakefulness=(\w+)/.exec(quiet('dumpsys power'))?.[1] ?? '?';
      const fetched = state.requests.filter((request) => request.at >= switched && request.version === 'v2').map((request) => request.path);
      if (!fetched.includes('manifest.json')) throw new Error('The app did not read the new manifest: ' + JSON.stringify(fetched));
      if (quiet('pidof ' + packageName) !== String(pid)) throw new Error('The app process changed');
      return 'posted ' + seconds + ' s after the feed changed (channel ' + (/channel=(\S+)/.exec(posted)?.[1] ?? '?') + '), Doze still ' + deep + ', screen ' + screen
        + ', the app fetched ' + fetched.join(', ') + ' meanwhile';
    });

    // The quarter-hourly wake comes after the run would end: its receiver is sent the broadcast its
    // alarm would send (as root, on the emulator's userdebug image; not AlarmManager) while Doze
    // holds, to see the wake lock taken in Doze, not disabled, and the wake counted.
    await step('깨우기 수신기 (root 방송, Doze 중): wake lock과 횟수', async () => {
      if (quiet('su 0 id').indexOf('uid=0') < 0) return 'no su on this image: skipped';
      shell('su 0 am broadcast -n ' + packageName + '/' + NAMESPACE + '.BackgroundWake');
      const lock = await waitFor(() => quiet('dumpsys power').split('\n').find((line) => line.includes("'Rhythm:background'")) ?? null, 10000,
        'No Rhythm:background wake lock in dumpsys power');
      const saved = quiet('run-as ' + packageName + ' cat shared_prefs/rhythm-background.xml');
      const wakes = Number(/name="wakes" value="(\d+)"/.exec(saved)?.[1] ?? NaN);
      if (!(wakes >= 1)) throw new Error('The wake was not counted: ' + saved.slice(0, 300));
      if (/DISABLED/.test(lock)) throw new Error('Doze disabled the wake lock: ' + lock.trim());
      return 'Doze ' + quiet('dumpsys deviceidle get deep') + '; ' + lock.trim() + '; wakes ' + wakes + '; the next wake alarm: ' + (backgroundAlarms()[0] ?? 'none').slice(0, 90);
    }, { soft: true });

    await step('화면 켜기 → 알림 창', async () => {
      shell('dumpsys deviceidle unforce');
      shell('dumpsys battery reset');
      shell('input keyevent KEYCODE_WAKEUP');
      quiet('wm dismiss-keyguard');
      await sleep(1500);
      shell('cmd statusbar expand-notifications');
      await sleep(2000);
      shot('shade-new-notice');
      const shade = nativeUi();
      shell('cmd statusbar collapse');
      return ['백그라운드에서 실행 중', CHECK_NEW].map((wanted) => wanted + (shade.includes(wanted) ? ' in the shade' : ' not in the shade dump')).join('; ');
    });

    await step('알림 영역의 알림 누르기 → 앱이 열림 (같은 프로세스)', async () => {
      shell('cmd statusbar expand-notifications');
      const node = await waitFor(() => nodeCentre(nativeUi(), /text="백그라운드에서 실행 중"/), 15000, 'The ongoing notification is not in the shade');
      shell('input tap ' + node.x + ' ' + node.y);
      await waitFor(() => resumedPackage(quiet('dumpsys activity activities')) === packageName, 20000, 'The app did not come to the front');
      const now = await attachRunning();
      if (now !== pid) throw new Error('A new process ' + now + ' (was ' + pid + ')');
      await settle();
      shot('opened-from-notification');
      return 'tapped at ' + node.x + ',' + node.y + '; the app in front, pid ' + now;
    });

    await step('오늘에서 뒤로 → 앱은 뒤로 가고 계속 실행', async () => {
      await openScreen('오늘');
      await back();
      await waitFor(() => resumedPackage(quiet('dumpsys activity activities')) !== packageName, 10000, 'The app is still in front');
      await sleep(2000);
      if (quiet('pidof ' + packageName) !== String(pid)) throw new Error('Back ended the app process');
      const service = services();
      if (!service.running) throw new Error('Back stopped the service');
      detach();
      return 'the launcher in front, pid ' + pid + ' alive, the service running';
    });

    const sdk = Number(quiet('getprop ro.build.version.sdk'));
    await step('Android 15의 하루 한도(시험용 1분) → 멈춤, 앞으로 오면 다시 시작', async () => {
      if (sdk < 35) return 'Android API ' + sdk + ' has no dataSync time limit: skipped';
      try {
        // The count resets while the app is in front; it then runs one minute in the background.
        const started = await launch();
        pid = started.pid;
        shell('device_config put activity_manager data_sync_fgs_timeout_duration 60000');
        // Android reads the limit when the service starts: start it again under the short one.
        await ipc('background_set', { enabled: false });
        const restarted = await ipc('background_set', { enabled: true });
        if (!restarted.running) throw new Error('The service did not start again: ' + JSON.stringify(restarted));
        detach();
        shell('input keyevent KEYCODE_HOME');
        const left = Date.now();
        await waitFor(() => !services().running, 180000, 'The service still runs 3 minutes after the app went to the background');
        const after = Math.round((Date.now() - left) / 1000);
        const saved = quiet('run-as ' + packageName + ' cat shared_prefs/rhythm-background.xml');
        if (!/name="stopped">timeout</.test(saved)) throw new Error('The service did not record the time-out: ' + saved.slice(0, 300));
        if (quiet('pidof ' + packageName) !== String(pid)) throw new Error('The time-out ended the process');
        const crashed = /did not stop within its timeout|RemoteServiceException/.test(String(adb(['logcat', '-d', '-v', 'brief'], { allowFail: true })));
        if (crashed) throw new Error('The system says the service did not stop in time');
        const again = await launch();
        await waitFor(() => services().running, 15000, 'Coming to the front did not start the service again');
        const status = await ipc('background_status');
        if (!status.running || status.stopped) throw new Error('background_status after coming back: ' + JSON.stringify(status));
        return 'stopped ' + after + ' s after the app went to the background, the time-out recorded; coming to the front (pid ' + again.pid + ') started it again';
      } finally {
        quiet('device_config delete activity_manager data_sync_fgs_timeout_duration');
      }
    });

    await step('끄기: 서비스·알림·깨우기 알람 없음', async () => {
      if (!cdp) await launch();
      const { said, description } = await switchBackground(false);
      await waitFor(() => !ongoing(), 10000, 'The ongoing notification stayed');
      const alarms = backgroundAlarms();
      if (alarms.length) throw new Error('A wake alarm stayed: ' + alarms[0]);
      await settle();
      shot('background-off');
      return said + '; no BackgroundService in dumpsys activity services, no ongoing notification, no wake alarm; row: ' + description;
    });
  } finally {
    if (serial && deviceState(serial) === 'device') {
      quiet('dumpsys deviceidle unforce');
      if (dozeWasEnabled === false) quiet('dumpsys deviceidle disable deep');
      quiet('dumpsys battery reset');
      removeCheckFeedFile();
    }
    await stopCheckFeed();
  }
  await endChecks();
}

// One mode of the measurement: the app in the background with the screen off for --minutes.
async function measure(mode, uid, emulated) {
  const read = () => ({
    battery: quiet('dumpsys batterystats ' + packageName), net: quiet('dumpsys netstats detail'),
    level: Number(/^\s*level: (\d+)/m.exec(quiet('dumpsys battery'))?.[1] ?? NaN),
  });
  let summary = null;
  await step('측정 ' + mode + ': ' + options.minutes + '분, 앱은 뒤에, 화면 꺼짐', async () => {
    if (!cdp) await launch();
    await switchBackground(mode === 'on');
    const statusBefore = await ipc('background_status');
    detach();
    shell('input keyevent KEYCODE_HOME');
    await sleep(1500);
    if (emulated) shell('dumpsys battery unplug');
    else if (/(AC|USB|Wireless) powered: true/.test(quiet('dumpsys battery'))) throw new Error('The phone is charging: unplug it for the measurement');
    const before = read();
    const started = Date.now();
    shell('input keyevent KEYCODE_SLEEP');
    await sleep(options.minutes * 60000);
    const after = read();
    const elapsed = Math.round((Date.now() - started) / 1000);
    shell('input keyevent KEYCODE_WAKEUP');
    quiet('wm dismiss-keyguard');
    if (emulated) shell('dumpsys battery reset');
    for (const [when, value] of [['before', before], ['after', after]]) {
      writeFileSync(join(out, 'measure-' + mode + '-' + when + '-batterystats.txt'), value.battery + '\n');
      writeFileSync(join(out, 'measure-' + mode + '-' + when + '-netstats.txt'), value.net + '\n');
    }
    const battery = [parseBatteryStats(after.battery, uid), parseBatteryStats(before.battery, uid)];
    const net = [parseNetstats(after.net, uid), parseNetstats(before.net, uid)];
    await launch();
    const statusAfter = await ipc('background_status');
    summary = {
      mode, minutes: options.minutes, seconds: elapsed, uid: uidLabel(uid), found: battery[0].found,
      batteryLevel: { before: before.level, after: after.level },
      batterystats: difference(battery[0], battery[1]), netstats: difference(net[0], net[1]),
      wakes: mode === 'on' ? statusAfter.wakes - (statusBefore.wakes ?? 0) : null, running: statusAfter.running,
    };
    if (!battery[0].found) throw new Error('No ' + uidLabel(uid) + ' section in dumpsys batterystats (measure-' + mode + '-after-batterystats.txt)');
    return JSON.stringify(summary);
  });
  return summary;
}

async function backgroundMeasure() {
  // The emulator measures against the check feed with the real interval (30 minutes); a phone with
  // --network-approved (PHASE6-PLAN V2) against the real feed.
  const emulated = plan.airplane;
  const state = emulated ? await startCheckFeed() : null;
  const summaries = [];
  try {
    if (emulated) await step('가짜 피드 준비 (30분 간격)', async () => { writeCheckFeedFile(1800); return 'check-feed.json, 1800 s between syncs'; });
    await firstRun();
    await step('공지·알림 켜기 (IPC)', noticesOn);
    if (state) await step('첫 동기화: 가짜 피드 v1', () => firstSync(state));
    const uid = Number(/\b(?:userId|appId)=(\d+)/.exec(quiet('dumpsys package ' + packageName))?.[1]);
    if (!Number.isInteger(uid)) throw new Error('No uid of ' + packageName + ' in dumpsys package');
    for (const mode of ['on', 'off']) summaries.push(await measure(mode, uid, emulated));
    await step('측정 요약 (measure-summary.json)', async () => {
      const note = emulated ? 'The emulator does not suspend its CPU and has no real battery: its numbers only show that the procedure runs.' : 'Read on ' + serial + '.';
      writeFileSync(join(out, 'measure-summary.json'), JSON.stringify({ note, android: quiet('getprop ro.build.version.release'), feed: emulated ? 'check feed (loopback, 30 min)' : 'real feed', summaries }, null, 2) + '\n');
      const [on, off] = summaries;
      if (!on || !off) throw new Error('A mode did not finish');
      const pick = (s, key) => s.batterystats[key] ?? 'n/a';
      const bytes = (s) => (s.netstats.mapRxBytes ?? 'n/a') + '/' + (s.netstats.mapTxBytes ?? 'n/a');
      return ['foregroundServiceMs', 'wakeLockMs', 'wakeupAlarms', 'cpuMs', 'networkBytes', 'powerMah']
        .map((key) => key + ' on ' + pick(on, key) + ' / off ' + pick(off, key)).join(', ')
        + '; bytes received/sent (mAppUidStatsMap) on ' + bytes(on) + ' / off ' + bytes(off) + '; wakes counted by the app (on) ' + on.wakes;
    });
    await step('끝: 백그라운드 실행 끄기', async () => (await switchBackground(false)).said);
  } finally {
    if (serial && deviceState(serial) === 'device' && emulated) {
      quiet('dumpsys battery reset');
      removeCheckFeedFile();
    }
    await stopCheckFeed();
  }
  await endChecks();
}

// ---- Files (--scenario files, N3): the document picker and the attachment viewer ----

const DOCUMENTS_UI = /package="com\.(?:google\.)?android\.documentsui"/;
const CHOOSER = /package="(?:com\.android\.intentresolver|android)"/;
const runAs = (command) => shell('run-as ' + packageName + ' ' + command);

// A host file into the app's data folder: pushed to the shell's folder, copied by run-as.
function pushInto(local, target) {
  const staged = '/data/local/tmp/rhythm-check-' + target.replace(/[^\w.-]+/g, '-');
  adb(['push', local, staged]);
  try {
    runAs("sh -c 'cp " + staged + ' ' + target + "'");
  } finally {
    quiet('rm -f ' + staged);
  }
}

// The native screen once a node matches (a picker, the chooser).
async function nativeWith(pattern, what, timeout = 30000) {
  return waitFor(() => { const xml = nativeUi(); return pattern.test(xml) ? xml : null; }, timeout, what);
}

// Taps the first native node whose attributes match, from a fresh dump (the last dump is
// kept in --out when none does).
async function tapNative(pattern, what, timeout = 15000) {
  let xml = '';
  let point = null;
  try {
    point = await waitFor(() => nodeCentre((xml = nativeUi() || xml), pattern), timeout, what + ' is not on the screen');
  } catch (error) {
    writeFileSync(join(out, 'native-' + what.replace(/[^\p{L}\p{N}]+/gu, '-') + '.xml'), xml);
    throw error;
  }
  shell('input tap ' + point.x + ' ' + point.y);
  return point;
}

// The picker's Downloads, through its drawer of roots.
async function pickerDownloads() {
  await tapNative(/content-desc="(?:Show roots|루트 표시)"/, "The picker's drawer button");
  await sleep(1000);
  await tapNative(/text="(?:Downloads|다운로드)"/, 'Downloads in the picker');
  await sleep(1500);
}

// A command started in the page without waiting for it (it waits for a picker), then its answer.
async function ipcStart(key, command, payload = {}) {
  await evaluate((key, command, payload) => {
    window['__check_' + key] = window.__TAURI_INTERNALS__.invoke(command, payload)
      .then((ok) => ({ ok }), (error) => ({ err: error instanceof Error ? error.message : error ?? null }));
    return true;
  }, key, command, payload);
}
async function ipcAnswer(key, command) {
  const result = await evaluate((key) => window['__check_' + key], key);
  if ('err' in result) throw new Error(command + ': ' + JSON.stringify(result.err));
  return result.ok;
}

// A device path in single quotes for adb shell (the picker may name a file "x (1).ext").
const quoted = (path) => "'" + path.replace(/'/g, "'\\''") + "'";
const sha256Of = (path) => /^([0-9a-f]{64})\b/.exec(quiet('sha256sum ' + quoted(path)))?.[1] ?? null;
const sizeOf = (path) => Number(quiet('stat -c %s ' + quoted(path))) || null;

// Attachments as if downloaded, put into the profile while the app is stopped (a debug build's
// run-as, the emulator only): the network is off, so the archive cannot fetch one.
const ATTACHMENTS = [
  { local: 'resources/n3-check/0.txt', name: 'N3 첨부 안내.txt', mime: 'text/plain', body: Buffer.from('N3: 첨부 자료를 다른 앱으로 엽니다.\n') },
  { local: 'resources/n3-check/1.apk', name: 'n3-installer.apk', mime: 'application/vnd.android.package-archive', body: Buffer.from('PK\x03\x04 not an app') },
];

// The profile's database changed on the host while the app is stopped (a debug build's run-as, the emulator
// only): pulled with its log, changed by change(db), checkpointed and copied back. Returns what change returns.
async function changeProfileDatabase(change) {
  await stopApp();
  const folder = mkdtempSync(join(out, 'profile-'));
  const listed = runAs('ls').split(/\s+/);
  for (const name of ['rhythm.sqlite3', 'rhythm.sqlite3-wal', 'rhythm.sqlite3-shm']) {
    if (listed.includes(name)) writeFileSync(join(folder, name), adb(['exec-out', 'run-as ' + packageName + ' cat ' + name], { binary: true }));
  }
  const { DatabaseSync } = await import('node:sqlite');
  const db = new DatabaseSync(join(folder, 'rhythm.sqlite3'));
  let changed;
  try {
    db.exec('PRAGMA foreign_keys=ON');
    changed = change(db);
    db.exec('PRAGMA wal_checkpoint(TRUNCATE)');
  } finally {
    db.close();
  }
  runAs("sh -c 'rm -f rhythm.sqlite3-wal rhythm.sqlite3-shm'");
  pushInto(join(folder, 'rhythm.sqlite3'), 'rhythm.sqlite3');
  return changed;
}

// onTitle names a notice already in the profile (the check feed's) to carry them; without it a notice is made.
async function seedAttachments(onTitle = null) {
  if (!plan.clear) throw new Error('Attachments are put into the profile on the emulator only');
  const ids = await changeProfileDatabase((db) => {
    const ids = [];
    // A Cybercampus notice if the catalog has the source (the feed mirror manages the public boards).
    let url = 'https://www.sogang.ac.kr/n3-check';
    let documentId;
    let revision;
    if (onTitle) {
      const found = db.prepare('SELECT id, canonical_url AS url FROM documents WHERE title = ? ORDER BY id LIMIT 1').get(onTitle);
      if (!found) throw new Error('No notice "' + onTitle + '" in the profile');
      ({ id: documentId, url } = found);
      revision = db.prepare('SELECT id FROM document_revisions WHERE document_id = ? ORDER BY id DESC LIMIT 1').get(documentId)?.id
        ?? db.prepare('INSERT INTO document_revisions(document_id,canonical_url,title,published_at,original,body_html,body_text,content_hash) VALUES(?,?,?,?,?,?,?,?)')
          .run(documentId, url, onTitle, '2026-11-25T00:00:00Z', '', '<p>Z6</p>', 'Z6', 'z6-check').lastInsertRowid;
    } else {
      const source = db.prepare("SELECT id FROM sources ORDER BY id='cybercampus' DESC, id LIMIT 1").get()?.id;
      if (!source) throw new Error('The profile has no notice source');
      documentId = db.prepare('INSERT INTO documents(source_id,external_id,canonical_url,title,published_at,body_html,body_text,content_hash,historical) VALUES(?,?,?,?,?,?,?,?,0)')
        .run(source, 'n3-check', url, 'N3 첨부 확인', '2026-11-25T00:00:00Z', '<p>N3</p>', 'N3', 'n3-check').lastInsertRowid;
      revision = db.prepare('INSERT INTO document_revisions(document_id,canonical_url,title,published_at,original,body_html,body_text,content_hash) VALUES(?,?,?,?,?,?,?,?)')
        .run(documentId, url, 'N3 첨부 확인', '2026-11-25T00:00:00Z', '', '<p>N3</p>', 'N3', 'n3-check').lastInsertRowid;
    }
    for (const [index, file] of ATTACHMENTS.entries()) {
      ids.push(Number(db.prepare("INSERT INTO resources(document_id,revision_id,url,filename,kind,status,mime,bytes,local_path,sha256) VALUES(?,?,?,?,'attachment','downloaded',?,?,?,?)")
        .run(documentId, revision, url + '/' + index, file.name, file.mime, file.body.length, file.local, createHash('sha256').update(file.body).digest('hex')).lastInsertRowid));
    }
    return ids;
  });
  runAs("sh -c 'mkdir -p resources/n3-check'");
  const folder = mkdtempSync(join(out, 'attachments-'));
  for (const [index, file] of ATTACHMENTS.entries()) {
    const local = join(folder, 'attachment-' + index);
    writeFileSync(local, file.body);
    pushInto(local, file.local);
  }
  return ids;
}

// Notices of the check board put into the profile (the emulator only), newest first an hour apart, each with a body
// line for its card's summary: the check feed brings one notice, and --scenario cards wants a screenful of cards.
export const SEEDED_NOTICES = ['장학금 신청 기간 안내', '도서관 열람실 이용 시간 변경', '학생 상담 프로그램 참가자 모집', '동계 계절학기 수강 신청',
  '교내 근로 장학생 모집', '졸업 사정 서류 제출 안내', '학생증 재발급 절차 변경'];
async function seedNotices(count) {
  if (!plan.clear) throw new Error('Notices are put into the profile on the emulator only');
  const titles = SEEDED_NOTICES.slice(0, count);
  const now = Date.now();
  await changeProfileDatabase((db) => {
    for (const [index, title] of titles.entries()) {
      const id = 'z10-card-' + (index + 1);
      const url = 'https://www.sogang.ac.kr/' + id;
      const at = new Date(now - (index + 1) * 3600000).toISOString().replace(/\.\d{3}Z$/, 'Z');
      const text = title + ' 관련 확인용 공지입니다. 카드 요약 줄에 보이도록 본문 첫 문장을 넣었습니다.';
      const documentId = db.prepare('INSERT INTO documents(source_id,external_id,canonical_url,title,published_at,body_html,body_text,content_hash,historical) VALUES(?,?,?,?,?,?,?,?,0)')
        .run(CHECK_BOARD, id, url, title, at, '<p>' + text + '</p>', text, id).lastInsertRowid;
      db.prepare('INSERT INTO document_revisions(document_id,canonical_url,title,published_at,original,body_html,body_text,content_hash) VALUES(?,?,?,?,?,?,?,?)')
        .run(documentId, url, title, at, '', '<p>' + text + '</p>', text, id);
    }
  });
  return titles;
}

// How many of the seeded resources the profile's database holds now (its log included).
async function seededRows(ids) {
  const folder = mkdtempSync(join(out, 'profile-'));
  const listed = runAs('ls').split(/\s+/);
  for (const name of ['rhythm.sqlite3', 'rhythm.sqlite3-wal']) {
    if (listed.includes(name)) writeFileSync(join(folder, name), adb(['exec-out', 'run-as ' + packageName + ' cat ' + name], { binary: true }));
  }
  const { DatabaseSync } = await import('node:sqlite');
  const db = new DatabaseSync(join(folder, 'rhythm.sqlite3'));
  try {
    return db.prepare('SELECT COUNT(*) AS n FROM resources WHERE id IN (' + ids.map(Number).join(',') + ')').get().n;
  } finally {
    db.close();
  }
}

// Characters a regular expression would read as syntax, escaped.
const literal = (text) => text.replace(/[.*+?^()|[\]\\{}$]/g, '\\$&');

async function files() {
  // Earlier runs' files in the AVD's Download would make the picker pick another name.
  if (plan.clear) quiet('rm -f /sdcard/Download/Rhythm-n3*');
  let pid = await firstRun();
  let saved = null;

  await step('문서 고르기를 쓸 수 있음 (platform_capabilities)', async () => {
    const { document_picker: picker } = await ipc('platform_capabilities');
    if (!picker.available || !picker.supported) throw new Error('document_picker: ' + JSON.stringify(picker));
    return 'document_picker available';
  });

  await step('백업 → 문서 만들기로 저장', async () => {
    const target = await ipc('files_export_target', { name: 'Rhythm-n3.rhythm-backup' });
    const preview = await ipc('backup_create', { destination: target, operationId: randomUUID() });
    const inCache = { size: Number(runAs('stat -c %s ' + target)), sha: /^([0-9a-f]{64})/.exec(runAs('sha256sum ' + target))?.[1] };
    await ipcStart('export', 'files_export', { path: target });
    await nativeWith(DOCUMENTS_UI, 'The document picker did not open');
    await settle();
    shot('picker-save');
    const save = /text="(?:SAVE|Save|저장)"[^>]*enabled="true"/;
    if (!nodeCentre(nativeUi(), save)) await pickerDownloads();
    await tapNative(save, "The picker's Save");
    const answer = await ipcAnswer('export', 'files_export');
    if (!answer.saved || !answer.name) throw new Error('files_export answered ' + JSON.stringify(answer));
    saved = '/sdcard/Download/' + answer.name;
    await waitFor(() => sizeOf(saved) === inCache.size, 10000, saved + ' is not ' + inCache.size + ' bytes');
    if (sha256Of(saved) !== inCache.sha) throw new Error(saved + ' differs from the backup the app made');
    const left = runAs('ls -R cache/rhythm-files/export');
    if (/\.rhythm-backup/.test(left)) throw new Error('The cache still holds the export: ' + left);
    await settle();
    shot('saved');
    return 'backup of ' + preview.documents + ' notices, ' + inCache.size + ' bytes → ' + saved + ' (same SHA-256), the cache copy removed';
  });

  await step('문서 열기로 다시 골라 검사', async () => {
    await ipcStart('import', 'files_import', { kind: 'backup' });
    await nativeWith(DOCUMENTS_UI, 'The document picker did not open');
    // The picker lists its recent documents a moment after it opens.
    await sleep(2500);
    shot('picker-open');
    const name = saved.split('/').pop();
    const item = new RegExp('text="' + literal(name) + '"');
    let listed = false;
    try { listed = Boolean(await waitFor(() => nodeCentre(nativeUi(), item), 8000, 'not listed')); } catch {}
    if (!listed) await pickerDownloads();
    await tapNative(item, name + ' in the picker', 20000);
    const picked = await ipcAnswer('import', 'files_import');
    if (!picked || picked.bytes !== sizeOf(saved) || picked.name !== name) throw new Error('files_import answered ' + JSON.stringify(picked));
    const preview = await ipc('backup_inspect', { source: picked.path, operationId: randomUUID() });
    await settle();
    shot('inspected');
    return name + ' copied to ' + picked.path + ' (' + picked.bytes + ' bytes); backup_inspect: ' + preview.documents + ' notices, schema ' + preview.database_schema;
  });

  await step('고르기를 닫으면 아무것도 가져오지 않음', async () => {
    await ipcStart('cancel', 'files_import', { kind: 'backup' });
    await nativeWith(DOCUMENTS_UI, 'The document picker did not open');
    await back();
    const answer = await ipcAnswer('cancel', 'files_import');
    if (answer !== null) throw new Error('files_import answered ' + JSON.stringify(answer));
    inFront(pid);
    return 'files_import answered null; the app in front';
  });

  let ids = [];
  await step('첨부 자료 둘을 프로필에 넣음 (텍스트, APK)', async () => {
    ids = await seedAttachments();
    const pushed = await seededRows(ids);
    pid = (await launch()).pid;
    await waitText('main h1', '오늘', 60000);
    await sleep(2000);
    const kept = await seededRows(ids);
    if (pushed !== ids.length || kept !== ids.length) throw new Error('resources ' + ids.join(', ') + ': ' + pushed + ' in the pushed database, ' + kept + ' after the start');
    return 'resources ' + ids.join(', ') + ' (' + ATTACHMENTS.map((file) => file.name).join(', ') + '), app restarted as ' + pid;
  });

  await step('첨부 열기 → 앱 고르기', async () => {
    const from = quiet('date +%s') + '.000';
    await ipc('files_view_resource', { id: ids[0] });
    // The system chooser opens; with one app for the type it hands the file straight to it.
    const seen = await waitFor(() => {
      const log = String(adb(['logcat', '-d', '-v', 'threadtime', '-T', from], { allowFail: true })).split('\n');
      const chooser = log.some((line) => /ChooserHelper|ChooserActivity/.test(line) && line.includes('launchedFromPackage=' + packageName));
      const viewer = log.map((line) => new RegExp('START u0 \\{act=android\\.intent\\.action\\.VIEW dat=content://' + literal(packageName) + '\\.fileprovider/\\S* typ=(\\S+) .*cmp=(\\S+)\\}').exec(line)).find(Boolean);
      const xml = nativeUi();
      if (CHOOSER.test(xml)) return { chooser: true, ui: xml };
      return chooser && viewer && resumedPackage(quiet('dumpsys activity activities')) !== packageName ? { chooser, viewer: viewer[2], type: viewer[1] } : null;
    }, 20000, 'Neither the app chooser nor an app with the attachment came up');
    await settle();
    shot('chooser');
    const copies = runAs('ls -R cache/rhythm-files/view');
    if (!copies.includes(ATTACHMENTS[0].name)) throw new Error('No view copy in the cache: ' + copies);
    await back();
    await sleep(1500);
    if (resumedPackage(quiet('dumpsys activity activities')) !== packageName) shell('am start -n ' + packageName + '/' + ACTIVITY);
    await sleep(1000);
    inFront(pid);
    const said = seen.ui
      ? 'the app chooser opened (' + [...new Set([...seen.ui.matchAll(/text="([^"]+)"/g)].map((match) => match[1]))].slice(0, 10).join(' · ') + ')'
      : 'the system chooser started and, with one app for ' + seen.type + ', handed the file to ' + seen.viewer + ' (in front, see the screenshot)';
    return said + '; the copy is cache/rhythm-files/view/…/' + ATTACHMENTS[0].name + ' behind a FileProvider content:// URI';
  });

  await step('APK는 열지 않음 (저장은 가능)', async () => {
    let refused = null;
    try { await ipc('files_view_resource', { id: ids[1] }); } catch (error) { refused = error.message; }
    if (!refused || !refused.includes('설치 파일이나 실행되는 형식')) throw new Error('files_view_resource answered ' + (refused ?? 'without an error'));
    await sleep(1500);
    inFront(pid);
    const copies = runAs('ls -R cache/rhythm-files/view');
    if (copies.includes('.apk')) throw new Error('An APK copy was made: ' + copies);
    await ipcStart('save-apk', 'files_save_resource', { id: ids[1] });
    await nativeWith(DOCUMENTS_UI, 'The document picker did not open for saving');
    shot('apk-save-picker');
    await back();
    const answer = await ipcAnswer('save-apk', 'files_save_resource');
    if (answer.saved) throw new Error('files_save_resource answered ' + JSON.stringify(answer));
    if (/\.apk/.test(runAs('ls -R cache/rhythm-files/export'))) throw new Error('The APK copy stayed in the cache');
    return 'refused (' + refused.replace(/^files_view_resource: /, '') + '); saving offered the picker (closed: saved false), no copy left';
  });

  await step('원문 열기는 브라우저로 (opener 대신 다리)', async () => {
    // A reserved name that resolves nowhere, and the emulator is in airplane mode.
    let said = null;
    try { await ipc('archive_open_original', { url: 'https://example.invalid/n3' }); } catch (error) { said = error.message; }
    await sleep(2000);
    const front = resumedPackage(quiet('dumpsys activity activities'));
    shot('original');
    if (front !== packageName) shell('am start -n ' + packageName + '/' + ACTIVITY);
    await sleep(1500);
    const spawned = String(adb(['logcat', '-d', '-v', 'threadtime', '-T', since], { allowFail: true })).split('\n')
      .filter((line) => /xdg-open|gio open|avc: denied \{ execute/.test(line) && line.includes(String(pid))).length;
    if (spawned) throw new Error(spawned + ' xdg-open or exec denial lines');
    return said ? 'answered ' + said + ' (no browser on this image), no xdg-open' : front + ' took the link, no xdg-open';
  });

  await step('logcat: FORTIFY 없음', () => noFortify());
  await endChecks();
}

// ---- The phone's own flows through its screens (Z6) ----

// What the WebView opens for a <select> (a list) or a date field (a calendar), in the uiautomator dump.
// (Not by class alone: the WebView's own accessibility tree names an <ol> a ListView.)
const NATIVE_PICKER = /resource-id="android:id\/(?:select_dialog_listview|datePicker|date_picker_header|day_picker_view_pager|month_view)"|class="android\.widget\.(?:CheckedTextView|DatePicker)"/;

// A field tapped as a finger does, and the Android picker the WebView opens for it: its dump and words.
async function openNativePicker(selector, name, settings, shotName) {
  await tap(selector, name, settings);
  const xml = await nativeWith(NATIVE_PICKER, 'No Android picker opened for "' + name + '"', 10000);
  await settle();
  if (shotName) shot(shotName);
  const words = nativeNodes(xml).filter((node) => node.text && node.centre).map((node) => node.text);
  return { xml, words };
}

// The value of the <select> named name (as locate names it), within a part of the page.
const selectValue = (name, within) => evaluate((name, within) => {
  // A label wrapping its select also holds the options' words: only the label's own text counts.
  const own = (label, e) => [...label.childNodes].filter((n) => n !== e && !(n.contains && n.contains(e))).map((n) => n.textContent).join('');
  const label = (e) => (e.getAttribute('aria-label') || (e.labels && e.labels[0] && own(e.labels[0], e)) || '').replace(/\s+/g, ' ').trim();
  return [...document.querySelector(within).querySelectorAll('select')].find((e) => label(e) === name)?.value ?? null;
}, name, within);

// Each <select> of the open dialog's questions answered: the given value for a field, else its first choice.
const answerQuestions = (values) => evaluate((values) => {
  const said = [];
  for (const select of document.querySelectorAll('dialog[open] .plan-questions select')) {
    const field = select.id.replace(/^plan-answer-/, '');
    const wanted = values[field] ?? [...select.options].find((option) => option.value)?.value;
    if (!wanted || select.value === wanted) continue;
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(select, wanted);
    select.dispatchEvent(new Event('input', { bubbles: true }));
    select.dispatchEvent(new Event('change', { bubbles: true }));
    said.push(field + '=' + wanted);
  }
  return said;
}, values);

// --scenario plan: 계획 세우기 on the phone by taps and the keyboard, with 직접 쓰기 and no AI (PHASE6-PLAN
// §3 M1's "the phone's planning is Z6's"): the title typed, the due date in Android's date picker and the
// hour in its list, the questions, the steps approved, a candidate picked from the segments and confirmed,
// then its blocks on 오늘.
async function planOnPhone() {
  await firstRun();
  const PLAN = '운영체제 기말 보고서';
  const seen = {};

  await step('계획·캘린더·앞으로 7일 켜기, 매일 하루 종일 가용 (IPC) → 다시 시작', async () => {
    for (const id of ['planner', 'calendar', 'week']) await ipc('set_extension', { id, enabled: true });
    const { version, ...hours } = await ipc('planner_get_availability');
    hours.time_zone = options.timezone;
    hours.rules = [1, 2, 3, 4, 5, 6, 7].map((weekday) => ({ weekday, start_local: '00:00', end_local: '24:00', kind: 'work' }));
    hours.prefs = { ...hours.prefs, day_start_local: '00:00', day_end_local: '24:00', max_daily_focus_min: 480 };
    await ipc('planner_put_availability', { availability: hours, expectedVersion: version });
    await stopApp();
    await launch();
    await waitText('main h1', '오늘', 60000);
    return 'planner, calendar and 앞으로 7일 on; every day free from 00:00 to 24:00; relaunched';
  });

  await step('할 일 → 계획 세우기: 제목은 화면 키보드로', async () => {
    await openScreen('할 일');
    await tap('button', '계획 세우기', { within: 'main' });
    await waitFor(() => dialogOpen(), 8000, '계획 세우기 did not open');
    await waitText('dialog[open]', '무엇을 계획할까요?', 10000);
    await type('input', '제목', PLAN, { within: 'dialog[open]' });
    const placed = await fieldAboveKeyboard();
    shot('plan-title-keyboard');
    await hideKeyboard();
    return placed + '; "' + PLAN + '" typed';
  });

  await step('마감 날짜: Android 날짜 창에서 이틀 뒤를 누름', async () => {
    const due = await localClock(deviceNow() + 2 * 86400000);
    seen.due = due.day;
    const dateValue = () => evaluate(() => document.querySelector('dialog[open] input[type=date]')?.value ?? null);
    if ((await dateValue()) === null) throw new Error('No date field in 계획 세우기');
    const picker = await openNativePicker('input[type=date]', '', { within: 'dialog[open]', exact: false }, 'plan-date-picker');
    const day = String(Number(due.day.slice(8)));
    // The month view names each day by its number (and in its description by the full date).
    const cell = nativeNodes(picker.xml).find((node) => node.centre && (node.text === day || new RegExp('^' + day + '\\b').test(node['content-desc'] ?? '')) && !/button/.test(node['resource-id'] ?? ''));
    let how;
    if (cell) {
      shell('input tap ' + cell.centre.x + ' ' + cell.centre.y);
      await sleep(600);
      await tapNative(/resource-id="android:id\/button1"/, "The date picker's OK");
      how = 'picked ' + day + ' in the month view';
    } else {
      await back();
      await fill('input[type=date]', '', due.day, { within: 'dialog[open]', exact: false });
      how = 'not in the month view shown (' + picker.words.slice(0, 6).join(' · ') + '), closed with back and set by value';
    }
    await waitFor(async () => (await dateValue()) === due.day, 5000, 'The date field does not read ' + due.day).catch(async (error) => { throw new Error(error.message + ' but ' + (await dateValue())); });
    return how + '; the field reads ' + due.day;
  });

  await step('마감 시각: 오후, 시는 Android 목록에서 6', async () => {
    await tap('button', '오후', { within: 'dialog[open]' });
    const hour = await find('select', '시', { within: 'dialog[open]' });
    if (!hour) throw new Error('No 시 list');
    const picker = await openNativePicker('select', '시', { within: 'dialog[open]' }, 'plan-hour-list');
    const six = nativeNodes(picker.xml).find((node) => /^6(?:시)?$/.test(node.text ?? '') && node.centre);
    if (!six) throw new Error('No 6 in the list: ' + picker.words.join(' · '));
    shell('input tap ' + six.centre.x + ' ' + six.centre.y);
    await waitFor(async () => !NATIVE_PICKER.test(nativeUi()), 5000, 'The list stayed open');
    const read = await selectValue('시', 'dialog[open]');
    if (read !== '6') throw new Error('시 reads ' + read);
    await fill('select', '분', '00', { within: 'dialog[open]' });
    await settle();
    shot('plan-info');
    return 'the list showed ' + picker.words.slice(0, 14).join(' · ') + '; 6 tapped, 시 = 6, 분 00';
  });

  await step('다음 → 질문에 답함 → 다음 → 단계 확인', async () => {
    await tap('button', '다음', { within: 'dialog[open]' });
    await waitText('dialog[open]', '몇 가지를 알려 주세요', 15000);
    const answered = await answerQuestions({ estimated_scope: 'small', current_progress: '0', availability_confirmed: 'yes' });
    const questionsSaid = await look('plan-questions-answered');
    await tap('button', '다음', { within: 'dialog[open]' });
    await waitText('dialog[open]', '단계를 확인해 주세요', 20000);
    const steps = (await text('dialog[open] .plan-step-title, dialog[open] .plan-steps input[type=text]')).split('\n').filter(Boolean).length;
    const draftSaid = await look('plan-draft');
    return 'answered ' + (answered.join(', ') || 'nothing left to answer') + ' (' + questionsSaid + '); ' + steps + ' step field(s) (' + draftSaid + ')';
  });

  await step('승인하고 할 일 만들기 → 일정안 세그먼트에서 앞당겨 끝내기 → 이 일정으로 확정', async () => {
    await tap('button', '승인하고 할 일 만들기', { within: 'dialog[open]' });
    await waitText('dialog[open]', '일정안을 골라 주세요', 30000);
    const segments = await evaluate(() => [...document.querySelectorAll('dialog[open] [role=radiogroup] input[type=radio], dialog[open] [role=radiogroup] [role=radio]')]
      .map((e) => (e.getAttribute('aria-label') || (e.labels && e.labels[0] && e.labels[0].textContent) || e.textContent || '').replace(/\s+/g, ' ').trim()));
    const candidatesSaid = await look('plan-candidates');
    const early = segments.find((name) => name.includes('앞당겨 끝내기'));
    if (!early) throw new Error('No 앞당겨 끝내기 segment: ' + segments.join(' | '));
    await tap('input[type=radio], [role=radio]', early, { within: 'dialog[open]' });
    await settle();
    const differences = (await text('dialog[open] [aria-label="다른 일정안과 다른 점"] li')).split('\n').filter(Boolean);
    shot('plan-candidate-picked');
    await tap('button', '이 일정으로 확정', { within: 'dialog[open]' });
    await waitText('dialog[open]', '일정을 확정했습니다', 20000);
    await settle();
    shot('plan-confirmed');
    return 'segments ' + segments.join(' · ') + ' (' + candidatesSaid + '); picked "' + early + '", differences: ' + (differences.join(' / ') || 'none listed') + '; confirmed';
  });

  await step('× 닫기 → 오늘의 블록에 그 계획', async () => {
    await tap('button', '닫기', { within: 'dialog[open]' });
    await waitFor(async () => !(await dialogOpen()), 8000, '× did not close the sheet');
    await openScreen('오늘');
    const day = await ipc('planner_today');
    const plans = await ipc('planner_list_goals', { query: { limit: 20 } }).catch(() => null);
    const goal = plans?.items?.find((item) => item.title === PLAN) ?? null;
    if (!day.blocks.length) {
      const ahead = await ipc('planner_list_blocks', { query: { limit: 5 } }).catch(() => null);
      return 'no block today (' + (ahead?.items?.length ?? '?') + ' ahead, the first ' + (ahead?.items?.[0]?.start_at ?? 'none') + '); goal ' + (goal ? 'saved' : 'not found');
    }
    await waitFor(async () => (await text('.today-blocks')).length > 0, 10000, '오늘 shows no block');
    const rows = (await text('.today-blocks > li > button')).split('\n').filter(Boolean);
    const said = await look('today-planned');
    return day.blocks.length + ' block(s) today, the first ' + day.blocks[0].title + ' at ' + (await localClock(Date.parse(day.blocks[0].start_at))).time
      + '; 오늘 lists ' + rows.slice(0, 3).join(' / ') + ' (' + said + ')';
  });

  await endChecks();
}

// The picker's Save, enabled, from the folder it opened in or Downloads.
const PICKER_SAVE = /text="(?:SAVE|Save|저장)"[^>]*enabled="true"/;
async function pickerSave() {
  await nativeWith(DOCUMENTS_UI, 'The document picker did not open');
  await settle();
  if (!nodeCentre(nativeUi(), PICKER_SAVE)) await pickerDownloads();
  await tapNative(PICKER_SAVE, "The picker's Save");
}
// A document in the picker's open, from its recent files or Downloads.
async function pickerPick(name) {
  await nativeWith(DOCUMENTS_UI, 'The document picker did not open');
  await sleep(2500);
  const item = new RegExp('text="' + literal(name) + '"');
  let listed = false;
  try { listed = Boolean(await waitFor(() => nodeCentre(nativeUi(), item), 8000, 'not listed')); } catch {}
  if (!listed) await pickerDownloads();
  await tapNative(item, name + ' in the picker', 20000);
}
const returnToApp = async (pid) => {
  await sleep(1200);
  if (resumedPackage(quiet('dumpsys activity activities')) !== packageName) shell('am start -n ' + packageName + '/' + ACTIVITY);
  await sleep(1000);
  inFront(pid);
};
const statusText = (selector) => evaluate((selector) => [...document.querySelectorAll(selector + ' [role=status], ' + selector + ' [role=alert], ' + selector + ' .archive-feedback, ' + selector + ' .archive-error')]
  .map((e) => e.textContent.replace(/\s+/g, ' ').trim()).filter(Boolean).join(' | '), selector);

// --scenario documents: the notices' screens and every file through the screens (C29) and Android's
// pickers (N3): 받은 소식 with its 거르기 sheet and a select in Android's list, the reader layer, an
// attachment opened in the app chooser, an APK refused and offered for saving, a text attachment
// saved; 캘린더's .ics saved; in 데이터 및 정보 a backup saved (once left behind the home screen
// while the picker is up), picked again and inspected, restored, and what the restore left removed.
// The emulator only: its notices come from the debug build's check feed and its attachments are put
// into the profile with run-as.
async function documentsOnPhone() {
  if (!plan.clear) throw new Error('--scenario documents runs on the emulator only');
  quiet("rm -f /sdcard/Download/Rhythm-*.rhythm-backup* /sdcard/Download/Rhythm-calendar*.ics '/sdcard/Download/N3 첨부 안내'*");
  const state = await startCheckFeed();
  try {
    await step('가짜 피드 준비 (호스트 루프백, adb reverse)', async () => {
      writeCheckFeedFile(60);
      return 'serving scripts/fixtures/check-feed/v1 on 127.0.0.1:' + CHECK_FEED_PORT;
    });
    let pid = await firstRun();
    await step('캘린더와 할 일 하나, 공지 켜기 (IPC)', async () => {
      await ipc('set_extension', { id: 'calendar', enabled: true });
      const today = await localClock(deviceNow() + 86400000);
      await ipc('calendar_create_todo', { todo: { title: '장학금 서류 내기', day: today.day, time: '14:00', reminder_minutes: null } });
      return '캘린더 on, a todo on ' + today.day + '; ' + (await noticesOn());
    });
    await step('첫 동기화: 가짜 피드 v1', () => firstSync(state));

    let ids = [];
    await step('그 공지에 첨부 둘 (텍스트, APK)을 넣음', async () => {
      ids = await seedAttachments(CHECK_FIRST);
      pid = (await launch()).pid;
      await waitText('main h1', '오늘', 60000);
      return 'resources ' + ids.join(', ') + ' on “' + CHECK_FIRST + '”, app restarted as ' + pid;
    });

    await step('받은 소식: 한 열의 줄 → 거르기 시트, 정렬은 Android 목록', async () => {
      await openScreen('받은 소식');
      await waitText('main', CHECK_FIRST, 15000);
      const listSaid = await look('inbox');
      await tap('button', '거르기', { within: 'main', exact: false });
      await waitFor(() => dialogOpen(), 8000, '거르기 did not open');
      const sheet = await sheetFacts();
      if (!sheet?.full || !sheet.close) throw new Error('거르기 is not a full-screen sheet with 닫기: ' + JSON.stringify(sheet));
      const sheetSaid = await look('filter-sheet');
      const picker = await openNativePicker('select', '정렬', { within: 'dialog[open]', exact: false }, 'filter-sort-list');
      const oldest = nativeNodes(picker.xml).find((node) => node.text === '게시일 오래된순' && node.centre);
      if (!oldest) throw new Error('No 게시일 오래된순 in the list: ' + picker.words.join(' · '));
      shell('input tap ' + oldest.centre.x + ' ' + oldest.centre.y);
      await waitFor(async () => !NATIVE_PICKER.test(nativeUi()), 5000, 'The list stayed open');
      const sort = await selectValue('정렬', 'dialog[open]');
      if (sort !== 'oldest') throw new Error('정렬 reads ' + sort);
      const button = (await text('dialog[open] .sheet-foot .button')).trim();
      await tap('button', button, { within: 'dialog[open] .sheet-foot' });
      await waitFor(async () => !(await dialogOpen()), 8000, '"' + button + '" did not close the sheet');
      const summary = (await text('#filter-summary')).trim();
      await tap('button', '거르기', { within: 'main', exact: false });
      await waitFor(() => dialogOpen(), 8000, '거르기 did not open again');
      await fill('select', '정렬', 'newest', { within: 'dialog[open]', exact: false });
      await back();
      await waitFor(async () => !(await dialogOpen()), 8000, 'Back did not close 거르기');
      return 'list: ' + listSaid + '; sheet ' + sheetSaid + '; 정렬 list ' + picker.words.slice(0, 6).join(' · ') + ' → 게시일 오래된순 tapped; "' + button + '" closed it, summary "' + summary + '"; back closed it again';
    });

    await step('공지 읽기 층 → 텍스트 첨부 열기 = 앱 고르기', async () => {
      await tap('button.notice-open', CHECK_FIRST, { within: 'main', exact: false });
      await find('button', '목록으로 돌아가기', { timeout: 15000 });
      const readerSaid = await look('reader');
      const from = quiet('date +%s') + '.000';
      await tap('button', ATTACHMENTS[0].name + ' 열기', { within: 'main' });
      const seen = await waitFor(() => {
        const xml = nativeUi();
        if (CHOOSER.test(xml)) return { ui: xml };
        const log = String(adb(['logcat', '-d', '-v', 'threadtime', '-T', from], { allowFail: true })).split('\n');
        const viewer = log.map((line) => new RegExp('START u0 \\{act=android\\.intent\\.action\\.VIEW dat=content://' + literal(packageName) + '\\.fileprovider/\\S* typ=(\\S+) .*cmp=(\\S+)\\}').exec(line)).find(Boolean);
        return viewer && resumedPackage(quiet('dumpsys activity activities')) !== packageName ? { viewer: viewer[2], type: viewer[1] } : null;
      }, 20000, 'Neither the app chooser nor an app with the attachment came up');
      await settle();
      shot('attachment-opened');
      await back();
      await returnToApp(pid);
      const said = seen.ui ? 'the app chooser opened' : 'the chooser handed the file (' + seen.type + ') to ' + seen.viewer + ', the one app for it';
      return 'reader: ' + readerSaid + '; 열기 → ' + said + '; back in the app';
    });

    await step('APK 첨부: 열기 거부 → 저장은 문서 만들기 (닫음)', async () => {
      await tap('button', ATTACHMENTS[1].name + ' 열기', { within: 'main' });
      const refused = await waitFor(async () => {
        const said = await statusText('.reader-resources');
        return said.includes('설치 파일이나 실행되는 형식') ? said : null;
      }, 10000, 'No refusal under the APK');
      inFront(pid);
      if (await evaluate(locate, 'button', ATTACHMENTS[1].name + ' 열기', true, 'main', 0)) throw new Error('열기 is still offered for the APK');
      await tap('button', ATTACHMENTS[1].name + ' 저장', { within: 'main' });
      await nativeWith(DOCUMENTS_UI, 'The document picker did not open for saving');
      shot('apk-save-picker');
      await back();
      await returnToApp(pid);
      await sleep(800);
      const after = await statusText('.reader-resources');
      shot('apk-refused');
      if (/\.apk/.test(runAs('ls -R cache/rhythm-files'))) throw new Error('An APK copy stayed in the cache');
      return 'refused: "' + refused.slice(0, 120) + '"; 열기 gone; 저장 opened the picker, closed: "' + after.slice(-80) + '"';
    });

    await step('텍스트 첨부 저장 → Download, 같은 내용', async () => {
      await tap('button', ATTACHMENTS[0].name + ' 저장', { within: 'main' });
      await pickerSave();
      await returnToApp(pid);
      const said = await waitFor(async () => { const now = await statusText('.reader-resources'); return /저장했습니다/.test(now) ? now : null; }, 15000, 'No saved note');
      const name = /‘([^’]+)’/.exec(said)?.[1] ?? ATTACHMENTS[0].name;
      const path = '/sdcard/Download/' + name;
      const expected = createHash('sha256').update(ATTACHMENTS[0].body).digest('hex');
      await waitFor(() => sha256Of(path) === expected, 10000, path + ' is not the attachment');
      return '"' + said.slice(-80) + '"; ' + path + ' has the same SHA-256';
    });

    await step('뒤로: 읽기 → 목록, 초점은 그 줄', async () => {
      await back();
      await waitFor(async () => !(await evaluate(locate, 'button', '목록으로 돌아가기', true, null, 0)), 8000, 'Back did not close the reader');
      inFront(pid);
      const focused = await evaluate(() => document.activeElement?.id ?? null);
      shot('reader-closed');
      return 'the list again, focus on ' + focused;
    });

    await step('설정 › 개인화: 관심사를 키보드로 더함 → 그 수정 시트가 키보드 위에 남음 (C32)', async () => {
      await ipc('set_extension', { id: 'recommendations', enabled: true });
      await reloadPage();
      pid = Number(quiet('pidof ' + packageName));
      await openSettings('개인화');
      await type('input', '관심 주제 추가', '장학금');
      shell('input keyevent KEYCODE_ENTER');
      await find('button', '장학금 관심 수정', { timeout: 10000 });
      await hideKeyboard();
      await tap('button', '장학금 관심 수정');
      const sheet = await waitFor(() => evaluate(() => {
        const open = document.querySelector('[popover]:popover-open');
        return open ? { sheet: open.classList.contains('sheet-popover'), width: Math.round(open.getBoundingClientRect().width) } : null;
      }), 5000, 'The edit sheet did not open');
      if (!keyboardUp()) await tap('input', '이름', { within: '[popover]:popover-open', exact: false });
      const placed = await fieldAboveKeyboard();
      const kept = await evaluate(() => Boolean(document.querySelector('[popover]:popover-open')));
      shot('interest-sheet-keyboard');
      if (!kept) throw new Error('The keyboard closed the edit sheet');
      await hideKeyboard();
      await tap('button', '닫기', { within: '[popover]:popover-open' });
      await waitFor(() => evaluate(() => !document.querySelector('[popover]:popover-open')), 5000, '닫기 did not close the sheet');
      return 'a topic typed and added with Enter; its edit ' + (sheet.sheet ? 'bottom sheet' : 'popover') + ' (' + sheet.width + ' px) stayed open with the keyboard up: ' + placed;
    }, { soft: true });

    await step('캘린더 › 내보내기 → 문서 만들기 → Download의 .ics', async () => {
      await openScreen('캘린더');
      await tap('button', '내보내기', { within: 'main' });
      await pickerSave();
      await returnToApp(pid);
      const said = await waitFor(async () => { const now = await statusText('main'); return /저장/.test(now) ? now : null; }, 15000, 'No saved status in 캘린더');
      const listed = quiet('ls /sdcard/Download').split('\n').filter((name) => /^Rhythm-calendar.*\.ics$/.test(name));
      if (!listed.length) throw new Error('No Rhythm-calendar*.ics in Download: ' + said);
      const ics = quiet('cat ' + quoted('/sdcard/Download/' + listed.at(-1)));
      if (!ics.includes('BEGIN:VCALENDAR') || !ics.includes('장학금 서류 내기')) throw new Error(listed.at(-1) + ' lacks the calendar or the todo: ' + ics.slice(0, 200));
      return '"' + said.slice(0, 100) + '"; ' + listed.at(-1) + ' (' + ics.length + ' chars) holds VCALENDAR and the todo';
    });

    await step('데이터 및 정보: 백업 파일 저장 → 고르는 중 홈 → 다시 열기 → 닫기 = 저장 안 함', async () => {
      await openSettings('데이터 및 정보');
      await tap('button', '백업 파일 저장', { within: 'main' });
      await nativeWith(DOCUMENTS_UI, 'The document picker did not open');
      const waiting = await statusText('main');
      shell('input keyevent KEYCODE_HOME');
      await sleep(1500);
      shell('am start -n ' + packageName + '/' + ACTIVITY);
      await sleep(2000);
      const front = resumedPackage(quiet('dumpsys activity activities'));
      const pickerUp = DOCUMENTS_UI.test(nativeUi());
      shot('picker-after-home');
      if (pickerUp) await back();
      await returnToApp(pid);
      const after = await waitFor(async () => { const now = await statusText('main'); return /고르지 않아/.test(now) ? now : null; }, 15000, 'No 고르지 않아 status after closing the picker');
      const button = await evaluate(locate, 'button', '백업 파일 저장', true, 'main', 0);
      if (!button) throw new Error('백업 파일 저장 is not back');
      shot('backup-not-saved');
      return 'while picking: "' + waiting.slice(0, 80) + '"; after home and a launch ' + front + ' was in front (picker ' + (pickerUp ? 'still up' : 'gone') + '); closed: "' + after.slice(0, 80) + '", the button back';
    });

    let saved = null;
    await step('백업 파일 저장 → 문서 만들기 → Download', async () => {
      await tap('button', '백업 파일 저장', { within: 'main' });
      await pickerSave();
      await returnToApp(pid);
      const said = await waitFor(async () => { const now = await statusText('main'); return /백업을 .*저장했습니다/.test(now) ? now : null; }, 30000, 'No saved status');
      const name = /백업을 ‘([^’]+)’/.exec(said)?.[1];
      if (!name) throw new Error('The status names no file: ' + said);
      saved = '/sdcard/Download/' + name;
      const size = await waitFor(() => sizeOf(saved), 10000, saved + ' is not there');
      if (/\.rhythm-backup/.test(runAs('ls -R cache/rhythm-files/export'))) throw new Error('The export copy stayed in the cache');
      shot('backup-saved');
      return '"' + said.slice(0, 120) + '"; ' + saved + ' ' + size + ' bytes, the cache copy gone';
    });

    const calendarOn = async () => (await ipc('get_snapshot')).extensions.find((extension) => extension.id === 'calendar')?.enabled;
    let expected = null;
    await step('설정을 바꿈 (캘린더 끔) → 백업 파일 선택 → 문서 열기 → 복원할 백업 확인', async () => {
      expected = await calendarOn();
      await ipc('set_extension', { id: 'calendar', enabled: !expected });
      await tap('button', '백업 파일 선택', { within: 'main' });
      const name = saved.split('/').pop();
      await pickerPick(name);
      await returnToApp(pid);
      await waitText('main', '복원할 백업 확인', 30000);
      const file = (await text('.backup-file')).trim();
      const preview = await look('restore-preview');
      return '캘린더 ' + expected + ' → ' + !expected + '; picked ' + name + '; the pane shows "' + file + '" (' + preview + ')';
    });

    await step('이 백업으로 복원 → Android 확인 창 → 앱이 끝남, FORTIFY 없음', async () => {
      const threads = threadNames(pid);
      const from = quiet('date +%s') + '.000';
      await tap('button', '이 백업으로 복원', { within: 'main' });
      const dialog = await answerNative('복원하고 종료', 'restore-confirm');
      const ended = await processEnded(pid, from, 'After the restore');
      const said = 'asked "' + (dialog.message ?? '').replace(/\s+/g, ' ').slice(0, 90) + '…"; process ' + pid + ' ' + (ended.exit ? 'exited ' + ended.exit : 'ended');
      if (ended.fortify.length) throw new Error(ended.fortify.length + ' FORTIFY: ' + ended.fortify.map((line) => 'tid ' + line.tid + ' (' + (threads.get(line.tid) ?? '?') + ') ' + line.text).join(' | ') + ' — ' + said);
      return said + ', no FORTIFY line';
    });

    await step('다시 열기 → 복원 마무리, 설정이 돌아옴, 복원하기 전 자료 줄', async () => {
      pid = (await launch()).pid;
      await waitText('main h1', '오늘', 60000);
      const outcome = await ipc('backup_restore_outcome');
      if (!outcome) throw new Error('backup_restore_outcome is null');
      if ((await calendarOn()) !== expected) throw new Error('The setting changed after the backup is still there');
      const banner = (await text('main [role=status], .app-banner, .banner')).replace(/\s+/g, ' ').slice(0, 160);
      shot('restored-banner');
      await openSettings('데이터 및 정보');
      await waitText('main', '복원하기 전 자료', 15000);
      const row = (await text('#restore-previous')).trim() || (await text('main .settings-row')).split('\n').find((line) => line.includes('복원하기 전 자료')) || '';
      const said = await look('restore-previous');
      return 'restore finished, 캘린더 back to ' + expected + '; banner "' + banner + '"; row "' + row.slice(0, 120) + '" (' + said + ')';
    });

    await step('지금 지우기 → 확인 창 → 복원하기 전 자료 없음', async () => {
      await tap('button', '지금 지우기', { within: 'main' });
      const dialog = await answerNative('지우기', 'previous-remove-confirm');
      await waitText('main', '복원하기 전 자료를 지웠습니다.', 20000);
      const left = await ipc('backup_previous_data');
      const listed = runAs('ls -a').split(/\s+/).filter((name) => name.startsWith('.rhythm-restore-previous-'));
      if (left.folders !== 0 || listed.length) throw new Error('left ' + JSON.stringify(left) + ', folders ' + listed.join(' '));
      shot('previous-removed');
      return 'asked "' + (dialog.message ?? '').replace(/\s+/g, ' ').slice(0, 80) + '…"; removed, none left';
    });

    await step('logcat: FORTIFY 없음', () => noFortify());
    await endChecks();
  } finally {
    removeCheckFeedFile();
    await stopCheckFeed();
  }
}

// Exceptions a shrunk release build throws when R8 removed or renamed what is reached by reflection.
const SHRUNK = /ClassNotFoundException|NoClassDefFoundError|NoSuchMethodError|NoSuchMethodException|NoSuchFieldError|UnrecognizedPropertyException|InvalidDefinitionException|JsonMappingException|MismatchedInputException|AbstractMethodError/;

// --scenario release (a release APK on the emulator, PHASE6-PLAN R1): what R8 could strip, used through
// the screens. The notification plugin (permission, a reminder scheduled and read back from the OS's
// pending list), 백그라운드에서 계속 실행 (BackgroundService, its notification and the BackgroundWake
// alarm), the bridge (the picker's create and open, the browser link), then logcat for the exceptions a
// shrunk class throws. The AOSP image is userdebug, whose WebView opens DevTools for a release app too;
// no step needs run-as, which a release build refuses.
async function releaseCheck() {
  let pid = await firstRun();
  const flags = /pkgFlags=\[([^\]]*)\]/.exec(quiet('dumpsys package ' + packageName))?.[1].trim() ?? '?';
  await step('release 빌드 (DEBUGGABLE 없음)', async () => {
    if (/\bDEBUGGABLE\b/.test(flags)) throw new Error('A debuggable build: ' + flags);
    return 'flags [' + flags + ']';
  });
  if (quiet('getprop ro.build.type') !== 'userdebug') throw new Error('The release check needs a userdebug image (its WebView DevTools)');

  await step('알림·캘린더 켜기, 10분 뒤 할 일 알림 (IPC) → 설정 › 알림 › 권한 요청 → 허용', async () => {
    for (const id of ['proactive', 'calendar']) await ipc('set_extension', { id, enabled: true });
    const snapshot = await ipc('proactive_snapshot');
    await ipc('proactive_save', { settings: { ...snapshot.settings, notifications_enabled: true, quiet_hours: { ...snapshot.settings.quiet_hours, enabled: false } } });
    const at = await localClock(deviceNow() + 3 * 3600000);
    await ipc('calendar_create_todo', { todo: { title: 'R8 확인 알림', day: at.day, time: at.time, reminder_minutes: 10 } });
    await reloadPage();
    await openSettings(BACKGROUND_PANE);
    await tap('button', '운영체제 알림 권한 요청', { within: 'main' });
    const allow = await waitFor(() => nodeCentre(nativeUi(), /resource-id="com\.android\.permissioncontroller:id\/permission_allow_button"/), 20000, 'The system did not ask for the notification permission');
    shot('release-permission');
    shell('input tap ' + allow.x + ' ' + allow.y);
    await waitFor(async () => (await ipc('notification_authorization')) === 'authorized', 15000, 'Not authorized after Allow');
    return 'a todo at ' + at.day + ' ' + at.time + ' with a 10-minute reminder; POST_NOTIFICATIONS granted through the screen';
  });

  await step('예약: OS의 대기 목록과 정확한 알람 (getPending의 Jackson)', async () => {
    const status = await waitFor(async () => { const now = await ipc('notification_schedule_status'); return now.scheduled >= 1 ? now : null; }, 60000, 'notification_schedule_status never held the reminder');
    const alarms = packageAlarms(quiet('dumpsys alarm'), packageName).filter((entry) => !entry.includes('BackgroundWake'));
    if (!alarms.length) throw new Error('No alarm of the app in dumpsys alarm');
    await tap('button', '예약된 알림 새로고침', { within: 'main' });
    const row = (await waitText('#phone-scheduled', '개', 10000)).trim();
    shot('release-scheduled');
    return 'notification_schedule_status ' + JSON.stringify(status) + '; ' + alarms.length + ' alarm(s); 예약된 알림 "' + row + '"';
  });

  await step('백그라운드에서 계속 실행 켜기 → BackgroundService (dataSync), 알림, BackgroundWake', async () => {
    const { said, service } = await switchBackground(true);
    if (!service.foreground || service.types !== FOREGROUND_SERVICE_TYPE_DATA_SYNC) throw new Error('The service: ' + JSON.stringify(service));
    const posted = await waitFor(ongoing, 10000, 'No ongoing notification of the service');
    const alarms = await waitFor(() => backgroundAlarms().length ? backgroundAlarms() : null, 10000, 'No BackgroundWake alarm');
    shot('release-background-on');
    return said + '; foreground dataSync; channel ' + (/channel=(\S+)/.exec(posted)?.[1] ?? '?') + '; ' + alarms.length + ' BackgroundWake alarm(s)';
  });

  await step('끄기 → 서비스·알림·알람 없음', async () => {
    const { said } = await switchBackground(false);
    await waitFor(() => !ongoing() && !backgroundAlarms().length, 10000, 'The notification or the alarm stayed');
    return said + '; no service, notification or wake alarm';
  });

  let saved = null;
  await step('데이터 및 정보: 백업 파일 저장 → 문서 만들기 (BridgePlugin)', async () => {
    quiet('rm -f /sdcard/Download/Rhythm-*.rhythm-backup*');
    await openSettings('데이터 및 정보');
    await tap('button', '백업 파일 저장', { within: 'main' });
    await pickerSave();
    await returnToApp(pid);
    const said = await waitFor(async () => { const now = await statusText('main'); return /백업을 .*저장했습니다/.test(now) ? now : null; }, 30000, 'No saved status');
    saved = /백업을 ‘([^’]+)’/.exec(said)?.[1] ?? null;
    if (!saved || !sizeOf('/sdcard/Download/' + saved)) throw new Error('Not in Download: ' + said);
    return '"' + said.slice(0, 100) + '"';
  });

  await step('백업 파일 선택 → 문서 열기 → 복원할 백업 확인 → 취소', async () => {
    await tap('button', '백업 파일 선택', { within: 'main' });
    await pickerPick(saved);
    await returnToApp(pid);
    await waitText('main', '복원할 백업 확인', 30000);
    const file = (await text('.backup-file')).trim();
    shot('release-restore-preview');
    await tap('button', '취소', { within: 'main' });
    return 'the pane shows "' + file + '"; 취소';
  });

  await step('원문 열기는 다리로 (OpenUrlArgs)', async () => {
    let said = null;
    try { await ipc('archive_open_original', { url: 'https://example.invalid/r8' }); } catch (error) { said = error.message; }
    await sleep(2000);
    const front = resumedPackage(quiet('dumpsys activity activities'));
    if (front !== packageName) shell('am start -n ' + packageName + '/' + ACTIVITY);
    await sleep(1500);
    return said ? 'answered ' + said : front + ' took the link';
  });

  await step('logcat: 축소가 지운 클래스·멤버의 예외 없음', async () => {
    const log = String(adb(['logcat', '-d', '-v', 'threadtime', '-T', since], { allowFail: true })).split('\n');
    const mine = log.filter((line) => [...pids].some((p) => new RegExp('^\\S+ \\S+\\s+' + p + '\\s').test(line)));
    const shrunk = mine.filter((line) => SHRUNK.test(line));
    if (shrunk.length) throw new Error(shrunk.length + ': ' + shrunk.slice(0, 3).join(' | '));
    return mine.length + ' lines of the app, none naming ' + SHRUNK.source.split('|').slice(0, 4).join(', ') + '…';
  });

  await endChecks();
}

// ---- Configuration changes (--scenario config, N3): the activity takes them itself ----

// FORTIFY aborts of the app's processes since the run began.
function noFortify() {
  const log = String(adb(['logcat', '-d', '-v', 'threadtime', '-T', since], { allowFail: true }));
  const found = fortifyLines(log, pids);
  if (found.length) throw new Error(found.length + ': ' + found.map((line) => 'tid ' + line.tid + ' ' + line.text).join(' | '));
  return 'no FORTIFY line of the app';
}

// A 16 px line of text as the page lays it out, and what the display tells the page.
const textBox = () => evaluate(() => {
  const probe = document.createElement('span');
  probe.textContent = '가나다라 Rhythm 0123';
  probe.style.cssText = 'position:fixed;visibility:hidden;font-size:16px;white-space:nowrap';
  document.body.append(probe);
  const rect = probe.getBoundingClientRect();
  probe.remove();
  return { width: Math.round(rect.width * 10) / 10, dpr: devicePixelRatio, innerWidth, dark: matchMedia('(prefers-color-scheme: dark)').matches };
});

async function configChanges() {
  const pid = await firstRun();
  const mode = navigationMode();
  const other = mode === 'buttons' ? 'gesture' : 'buttons';
  const code = 'N3-KEEP';
  let mark = null;
  let title = null;

  await step('설정 › 기기 동기화에 입력해 둠', async () => {
    await tap('button', '더 보기', { within: TABS });
    await waitFor(() => evaluate((sheet) => Boolean(document.querySelector(sheet + '[open]')), SHEET), 5000, '더 보기 did not open');
    await settle();
    await tap('button', '설정', { within: SHEET });
    await waitText('main h1', '설정', 8000);
    await tap('button', '기기 동기화', { exact: false });
    await find('input', '아이디', { timeout: 10000 });
    await type('input', '아이디', code);
    // The keyboard down again (the typed 아이디 stays), so the insets are the bars'.
    try { await waitFor(() => parseSystemBars(quiet('dumpsys window')).ime ?? null, 5000, 'no keyboard'); } catch {}
    if (parseSystemBars(quiet('dumpsys window')).ime) {
      await back();
      await waitFor(() => !parseSystemBars(quiet('dumpsys window')).ime, 10000, 'The keyboard did not go down');
      await waitFor(async () => (await insetsNow()).keyboard === 0, 10000, '--android-keyboard did not go back to 0');
    }
    mark = await evaluate(() => (window.__checkMark = Math.random().toString(36).slice(2)));
    title = await evaluate(() => document.querySelector('main h1')?.textContent?.trim() ?? null);
    await settle();
    shot('config-before');
    return 'typed ' + code + ' on ' + title + ', page mark ' + mark;
  });

  // The same process, page and DevTools session, the mark and the typed code still there.
  const stayed = async () => {
    if (cdp.closed) throw new Error('The DevTools session closed: the page went away');
    inFront(pid);
    const fresh = (await appPages()).filter((entry) => !seenPages.has(entry.id));
    if (fresh.length) throw new Error('A new WebView page appeared: the activity was recreated');
    const now = await evaluate(() => ({ mark: window.__checkMark ?? null, code: document.getElementById('device-sync-account-name')?.value ?? null, title: document.querySelector('main h1')?.textContent?.trim() }));
    if (now.mark !== mark || now.code !== code || now.title !== title) throw new Error('The page changed: ' + JSON.stringify(now));
  };
  const logSince = (from) => String(adb(['logcat', '-d', '-v', 'threadtime', '-T', from], { allowFail: true })).split('\n');
  const innerOf = (page) => 'viewport ' + page.w + '×' + page.h + ' CSS px at ' + page.dpr + '×';
  const show = (box) => 'text ' + box.width + ' CSS px wide at ' + box.dpr + '×, page ' + box.innerWidth + ' CSS px, ' + (box.dark ? 'dark' : 'light');

  // The density the run set (--density) or the display's own, and how to come back to it.
  const densities = quiet('wm density');
  const density = Number(/Override density: (\d+)/.exec(densities)?.[1] ?? /Physical density: (\d+)/.exec(densities)?.[1] ?? 420);
  const densityBack = () => shell(options.density ? 'wm density ' + options.density : 'wm density reset');
  const changes = [
    { name: '화면 회전', apply: () => turn(1), revert: () => turn(0), insets: true },
    { name: '어두운 모드', apply: () => shell('cmd uimode night yes'), revert: () => shell('cmd uimode night no') },
    { name: '글자 크기 1.3배', apply: () => shell('settings put system font_scale 1.3'), revert: () => shell('settings put system font_scale 1.0') },
    { name: '내비게이션 방식 (' + other + ')', apply: () => setNavigation(other), revert: () => setNavigation(mode), insets: true },
  ];
  for (const change of changes) {
    await step(change.name + ': 액티비티가 남고 화면과 입력이 그대로', async () => {
      const from = quiet('date +%s') + '.000';
      const before = await textBox();
      let during = null;
      let insets = null;
      try {
        await change.apply();
        await sleep(4000);
        await stayed();
        await measureView();
        during = await textBox();
        try {
          insets = change.insets ? await checkInsets(null) : null;
        } catch (error) {
          throw new Error(error.message + ' — the page: ' + show(during) + ', ' + innerOf(await evaluate(() => ({ w: innerWidth, h: innerHeight, dpr: devicePixelRatio }))));
        }
        shot('config-' + change.name.split(' ')[0]);
      } finally {
        // The AVD keeps these settings: never leave one changed.
        await change.revert();
        await sleep(4000);
      }
      await stayed();
      await measureView();
      const after = await textBox();
      if (change.insets) await checkInsets(null);
      const lines = logSince(from);
      const relaunched = lines.some((line) => /relaunch/i.test(line) && line.includes(packageName + '/'));
      const lost = lines.filter((line) => line.includes("Couldn't find callback id") && line.includes(' ' + pid + ' ')).length;
      if (relaunched || lost) throw new Error((relaunched ? 'the activity relaunched; ' : '') + lost + ' "Couldn\'t find callback id"');
      return 'before ' + show(before) + '; during ' + show(during) + (insets ? ' (' + insets + ')' : '') + '; after ' + show(after);
    }, { soft: true });
  }

  // A display size change still relaunches the activity (no density in configChanges: a
  // WebView that lives on keeps its layout scale while it reports the new one). The check lets
  // go of the page across it, as --scenario insets did for relaunches (a DevTools session
  // attached across one aborted the process), then looks at the new page.
  await step('화면 크기 (밀도 ' + Math.round(density * 1.15) + '): 액티비티를 다시 만들고 새 페이지가 바르게', async () => {
    const reattach = async () => {
      inFront(pid);
      forwarded = Number(String(adb(['forward', 'tcp:0', 'localabstract:webview_devtools_remote_' + pid])).trim());
      await waitFor(() => followNewPage(), 30000, 'No new page after the relaunch');
      await waitText('main h1', '오늘', 30000);
      await settle();
      await measureView();
      return { box: await textBox(), insets: await checkInsets(null) };
    };
    let changed = null;
    detach();
    try {
      shell('wm density ' + Math.round(density * 1.15));
      await sleep(8000);
      changed = await reattach();
      shot('config-density');
    } finally {
      detach();
      densityBack();
      await sleep(8000);
    }
    const back = await reattach();
    return 'relaunched on 오늘 in a new page: ' + show(changed.box) + ' (' + changed.insets + '); back: ' + show(back.box) + ' (' + back.insets + ')';
  }, { soft: true });

  // Whether the WebView takes the system font size when it is made: a cold start at 1.3×
  // against the 1.0× start above (the activity no longer remakes it when the size changes).
  await step('글자 크기 1.3배로 새로 시작하면', async () => {
    const base = await textBox();
    try {
      shell('settings put system font_scale 1.3');
      await stopApp();
      await launch();
      await waitText('main h1', '오늘', 60000);
      const scaled = await textBox();
      shot('config-font-cold');
      return 'text ' + base.width + ' CSS px at 1.0× (this process), ' + scaled.width + ' CSS px after a cold start at 1.3× (ratio '
        + (scaled.width / base.width).toFixed(3) + ')';
    } finally {
      shell('settings put system font_scale 1.0');
    }
  }, { soft: true });

  await step('logcat: FORTIFY 없음', () => noFortify());
  await endChecks();
}

// ---- Restore (--scenario restore, N3): the exit after it, and what it left ----

// The names of a process's threads now, by thread id.
function threadNames(pid) {
  const names = new Map();
  for (const line of quiet('for t in /proc/' + pid + '/task/*; do echo "$(basename $t) $(cat $t/comm)"; done').split('\n')) {
    const match = /^(\d+) (.*)$/.exec(line.trim());
    if (match) names.set(Number(match[1]), match[2]);
  }
  return names;
}

// Waits for the app's process to end and reads how it ended.
async function processEnded(pid, from, what) {
  await waitFor(() => quiet('pidof ' + packageName) !== String(pid) || null, 30000, what + ': the process did not end');
  detach();
  await sleep(1500);
  const log = String(adb(['logcat', '-d', '-v', 'threadtime', '-T', from], { allowFail: true }));
  return { exit: processExit(log, pid), fortify: fortifyLines(log, new Set([pid])) };
}

async function restore() {
  let pid = await firstRun();
  let source = null;
  const calendarOn = async () => (await ipc('get_snapshot')).extensions.find((extension) => extension.id === 'calendar')?.enabled;

  await step('백업을 앱 캐시에 만들고 설정을 바꿈', async () => {
    source = await ipc('files_export_target', { name: 'Rhythm-n3-restore.rhythm-backup' });
    const preview = await ipc('backup_create', { destination: source, operationId: randomUUID() });
    const before = await calendarOn();
    await ipc('set_extension', { id: 'calendar', enabled: !before });
    return 'backup of ' + preview.documents + ' notices at ' + source + '; 캘린더 ' + before + ' → ' + !before;
  });

  let expected = null;
  await step('복원 → 앱이 끝남, FORTIFY 없음', async () => {
    expected = !(await calendarOn());
    const threads = threadNames(pid);
    const from = quiet('date +%s') + '.000';
    await ipcStart('restore', 'backup_restore', { source, confirmed: true, operationId: randomUUID() });
    const ended = await processEnded(pid, from, 'After the restore');
    shot('restored-exit');
    const said = 'process ' + pid + ' ' + (ended.exit ? 'exited ' + ended.exit : 'ended (no Zygote line)') + ', ' + threads.size + ' threads before';
    if (ended.fortify.length) {
      throw new Error(ended.fortify.length + ' FORTIFY: ' + ended.fortify.map((line) => 'tid ' + line.tid + ' (' + (threads.get(line.tid) ?? 'not seen before') + ') ' + line.text).join(' | ') + ' — ' + said);
    }
    return said + ', no FORTIFY line';
  }, { soft: true });

  await step('다시 열면 복원이 끝나고 이전 자료가 보임', async () => {
    const started = await launch();
    pid = started.pid;
    await waitText('main h1', '오늘', 60000);
    const outcome = await ipc('backup_restore_outcome');
    if (!outcome) throw new Error('backup_restore_outcome is null: the restore was not finished');
    if ((await calendarOn()) !== expected) throw new Error('The setting changed after the backup is still there');
    const previous = await ipc('backup_previous_data');
    const listed = runAs('ls -a').split(/\s+/).filter((name) => name.startsWith('.rhythm-restore-previous-'));
    if (previous.folders !== 1 || listed.length !== 1 || !(previous.bytes > 0)) throw new Error('backup_previous_data ' + JSON.stringify(previous) + ', folders ' + listed.join(' '));
    if (Number(previous.removed_after) - Number(previous.restored_at) !== 7 * 86400) throw new Error('removed_after is not a week after restored_at: ' + JSON.stringify(previous));
    shot('restored');
    return 'restore finished (' + JSON.stringify(outcome) + '), the setting back; ' + listed[0] + ': ' + previous.bytes + ' bytes, removed after ' + new Date(Number(previous.removed_after) * 1000).toISOString();
  });

  await step('이전 자료 지우기 (명령)', async () => {
    const left = await ipc('backup_remove_previous_data');
    const listed = runAs('ls -a').split(/\s+/).filter((name) => name.startsWith('.rhythm-restore-previous-'));
    if (left.folders !== 0 || left.bytes !== 0 || listed.length) throw new Error('left ' + JSON.stringify(left) + ', folders ' + listed.join(' '));
    if (!runAs('ls').split(/\s+/).includes('rhythm.sqlite3')) throw new Error('The live database is gone');
    return 'backup_remove_previous_data answered ' + JSON.stringify(left) + '; the live data stays';
  });

  await step('일주일 지난 이전 자료는 다음 시작에 지워짐', async () => {
    const now = Number(quiet('date +%s'));
    const old = '.rhythm-restore-previous-' + (now - 8 * 86400) + '-1';
    const recent = '.rhythm-restore-previous-' + (now - 86400) + '-2';
    runAs("sh -c 'mkdir -p " + old + '/resources ' + recent + ' && echo old > ' + old + '/resources/a && echo new > ' + recent + "/x'");
    await stopApp();
    pid = (await launch()).pid;
    await waitText('main h1', '오늘', 60000);
    await waitFor(() => !runAs('ls -a').split(/\s+/).includes(old), 15000, old + ' is still there');
    if (!runAs('ls -a').split(/\s+/).includes(recent)) throw new Error(recent + ' (a day old) was removed');
    await ipc('backup_remove_previous_data');
    return old + ' (8 days) removed at the start, ' + recent + ' (1 day) kept';
  });

  await step('오늘에서 뒤로: 프로세스가 끝남, FORTIFY 없음', async () => {
    const from = quiet('date +%s') + '.000';
    await back();
    await waitFor(() => resumedPackage(quiet('dumpsys activity activities')) !== packageName || null, 8000, 'The app stayed in front');
    let ended = null;
    try { ended = await processEnded(pid, from, 'Back from 오늘'); } catch (error) { return 'the process stayed (' + error.message + ')'; }
    if (ended.fortify.length) throw new Error(ended.fortify.length + ' FORTIFY: ' + ended.fortify.map((line) => 'tid ' + line.tid + ' ' + line.text).join(' | '));
    return 'process ' + pid + ' ' + (ended.exit ? 'exited ' + ended.exit : 'ended') + ', no FORTIFY line';
  }, { soft: true });

  await endChecks();
}

// The FORTIFY aborts of the given processes in threadtime logcat, with their thread ids.
export function fortifyLines(text, pids) {
  const found = [];
  for (const line of text.split('\n')) {
    const match = /^\d\d-\d\d \d\d:\d\d:\d\d\.\d+\s+(\d+)\s+(\d+)\s+F\s+libc\s*:\s*(FORTIFY: .*)$/.exec(line.trim());
    if (match && pids.has(Number(match[1]))) found.push({ pid: Number(match[1]), tid: Number(match[2]), text: match[3].trim() });
  }
  return found;
}

// How Zygote saw a process end: "cleanly (0)", "due to signal 6 (Aborted)", or null.
export function processExit(text, pid) {
  return new RegExp('Process ' + pid + ' exited (cleanly \\(\\d+\\)|due to signal \\d+ \\([^)]*\\))').exec(text)?.[1] ?? null;
}

// ---- The first stem with the desktop (--scenario m1, PHASE6-PLAN §3 M1) ----

// The Linux development app's WebDriver port for the run beside this one (scripts/real-app-check.mjs --scenario m1).
export const M1_DESKTOP_PORT = 4571;
const PANE = '#device-sync-settings';

// The conflicts a merge's preview says it will log (src/lib/device-sync.ts previewText): the values this
// device loses and the items deleted here whose content stays in the list.
export function previewConflicts(said) {
  const number = (pattern) => Number((pattern.exec(said)?.[1] ?? '0').replace(/,/g, ''));
  return number(/이 기기의 값 ([\d,]+)개/) + number(/지워지는 이 기기의 항목 ([\d,]+)개/);
}

const decodeXml = (value) => value.replace(/&#(\d+);/g, (_, code) => String.fromCodePoint(Number(code)))
  .replace(/&quot;/g, '"').replace(/&apos;/g, "'").replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');

// The nodes of a uiautomator dump: their attributes, and the centre of their bounds.
export function nativeNodes(xml) {
  return [...xml.matchAll(/<node\b[^>]*>/g)].map(([node]) => {
    const attributes = {};
    for (const [, key, value] of node.matchAll(/([\w:-]+)="([^"]*)"/g)) attributes[key] = decodeXml(value);
    const bounds = /^\[(\d+),(\d+)\]\[(\d+),(\d+)\]$/.exec(attributes.bounds ?? '');
    const [left, top, right, bottom] = bounds ? bounds.slice(1).map(Number) : [0, 0, 0, 0];
    return { ...attributes, centre: right > left && bottom > top ? { x: Math.round((left + right) / 2), y: Math.round((top + bottom) / 2) } : null };
  });
}

// A native dialog on the screen (the dialog plugin's confirmation, lib/confirm.ts): its title,
// message and the button named label, or null while there is none.
export function nativeDialog(xml, label) {
  const nodes = nativeNodes(xml);
  const button = nodes.find((node) => node.class === 'android.widget.Button' && node.text === label && node.centre);
  if (!button) return null;
  const said = (id) => nodes.find((node) => node['resource-id'] === id)?.text ?? null;
  return { title: said('android:id/alertTitle'), message: said('android:id/message'), button: button.centre };
}

// Presses the native dialog's button named label once the dialog shows: its words.
async function answerNative(label, shotName) {
  const dialog = await waitFor(() => nativeDialog(nativeUi(), label), 20000, 'No native dialog with a "' + label + '" button');
  await settle();
  if (shotName) shot(shotName);
  shell('input tap ' + dialog.button.x + ' ' + dialog.button.y);
  return dialog;
}

async function openMore() {
  await tap('button', '더 보기', { within: TABS });
  await waitFor(() => evaluate((sheet) => Boolean(document.querySelector(sheet + '[open]')), SHEET), 5000, '더 보기 did not open');
  await settle();
}

// A screen by its tab, else from 더 보기.
async function openScreen(name) {
  if (await evaluate(locate, 'button', name, true, TABS, 0)) await tap('button', name, { within: TABS });
  else {
    await openMore();
    await tap('button', name, { within: SHEET });
  }
  await waitText('main h1', name, 10000);
  await settle();
}

// 설정's list, or one of its panes, from anywhere.
async function openSettings(pane = null) {
  const heading = (await text('main h1')).trim();
  if (pane && heading === pane) return;
  if (await evaluate(locate, 'button', '설정 목록', true, null, 0)) await tap('button', '설정 목록');
  else if (heading !== '설정') {
    await openMore();
    await tap('button', '설정', { within: SHEET });
  }
  await waitFor(async () => (await text('main h1')).trim() === '설정', 8000, '설정 did not open');
  await settle();
  if (!pane) return;
  await tap('button', pane, { within: 'nav.settings-nav', exact: false });
  await waitFor(async () => (await text('main h1')).trim() === pane, 8000, pane + ' did not open');
  await settle();
}

const keyboardUp = () => parseSystemBars(quiet('dumpsys window')).ime ?? null;

// Lets the keyboard down with the back button, which closes it before anything else.
async function hideKeyboard() {
  if (!keyboardUp()) return;
  await back();
  await waitFor(() => !keyboardUp(), 10000, 'The keyboard did not go down');
  await measureView();
}

// The focused field with the keyboard up (K5): on the screen above the keyboard and not covered.
async function fieldAboveKeyboard() {
  const ime = await waitFor(keyboardUp, 10000, 'The keyboard did not come up');
  await sleep(1200);
  await measureView();
  const field = await evaluate(() => {
    const element = document.activeElement;
    if (!element || element === document.body) return null;
    const rect = element.getBoundingClientRect();
    const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
    return { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom, name: element.id || element.tagName.toLowerCase(),
      covered: hit && hit !== element && !element.contains(hit) ? hit.tagName.toLowerCase() + '.' + String(hit.className).trim().split(/\s+/).join('.') : null };
  });
  if (!field) throw new Error('No field has the focus with the keyboard up');
  const shown = screenRect(field, view);
  if (field.covered) throw new Error(field.name + ' is covered by ' + field.covered);
  if (shown.bottom > ime.top) throw new Error(field.name + ' ends at ' + shown.bottom + ' px, under the keyboard from ' + ime.top + ' px');
  return field.name + ' at ' + shown.top + '–' + shown.bottom + ' px, the keyboard from ' + ime.top + ' px';
}

// A switch named label pressed until it reads on (true) or off (false).
async function setSwitch(label, on) {
  const state = () => evaluate((label) => document.querySelector('[role="switch"][aria-label="' + label + '"]')?.getAttribute('aria-checked') ?? null, label);
  const before = await state();
  if (before === null) throw new Error('No switch "' + label + '"');
  if ((before === 'true') !== on) {
    await tap('[role="switch"]', label);
    await waitFor(async () => (await state()) === String(on), 8000, '"' + label + '" did not turn ' + (on ? 'on' : 'off'));
  }
  return label + ' ' + (before === String(on) ? 'already ' : '') + (on ? 'on' : 'off');
}

// Device wall-clock text for an instant: the page runs in the device's zone.
const localClock = (ms) => evaluate((ms) => {
  const at = new Date(ms);
  const pad = (n) => String(n).padStart(2, '0');
  return { day: at.getFullYear() + '-' + pad(at.getMonth() + 1) + '-' + pad(at.getDate()), time: pad(at.getHours()) + ':' + pad(at.getMinutes()) };
}, ms);

// The Linux half (scripts/real-app-check.mjs --scenario m1), its lines in desktop.log and on the console.
function startDesktop(turns) {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  const log = openSync(join(out, 'desktop.log'), 'w');
  const child = spawn(process.execPath, [join(root, 'scripts', 'real-app-check.mjs'), '--scenario', 'm1', '--rendezvous', turns.dir,
    '--out', join(out, 'desktop'), '--port', String(M1_DESKTOP_PORT)], { env: { ...process.env, TZ: options.timezone }, stdio: ['ignore', 'pipe', 'pipe'] });
  const relay = (chunk) => {
    writeSync(log, chunk);
    for (const line of String(chunk).split('\n').filter(Boolean)) console.log('  [데스크톱] ' + line);
  };
  child.stdout.on('data', relay);
  child.stderr.on('data', relay);
  const ended = new Promise((resolve) => child.on('exit', (code, signal) => { closeSync(log); resolve(code ?? signal); }));
  m1Desktop = { child, ended, turns, code: undefined };
  ended.then((code) => { m1Desktop.code = code; });
  return m1Desktop;
}

// The desktop side ends on its own once it passed its last point or saw this side stop;
// it is stopped only when it does not (its drivers, app and server then stay: see desktop.log).
async function stopDesktop(reason) {
  if (!m1Desktop || m1Desktop.code !== undefined) return m1Desktop?.code;
  if (reason) m1Desktop.turns.fail(reason);
  const code = await Promise.race([m1Desktop.ended, sleep(4 * 60000).then(() => undefined)]);
  if (code !== undefined) return code;
  m1Desktop.child.kill('SIGTERM');
  return Promise.race([m1Desktop.ended, sleep(10000).then(() => 'killed')]);
}

let m1Desktop = null;

async function m1() {
  const turns = rendezvous(join(out, 'rendezvous'), 'phone', 'desktop');
  const TASK = '통계학 과제';
  const seen = {};
  try {
    await step('데스크톱 앱과 동기화 서버 (real-app-check --scenario m1) → adb reverse', async () => {
      const available = availableMemory(readFileSync('/proc/meminfo', 'utf8'));
      if (available < 2.5 * 1024 ** 3) throw new Error('Not starting the desktop app beside the emulator: ' + (available / 1024 ** 3).toFixed(1) + ' GiB available');
      startDesktop(turns);
      const server = await turns.wait('server', { timeout: 3 * 60000 });
      seen.server = server;
      adb(['reverse', 'tcp:' + server.port, 'tcp:' + server.port]);
      return (available / 1024 ** 3).toFixed(1) + ' GiB available before the desktop app; server on the host\'s 127.0.0.1:' + server.port
        + ', the emulator\'s 127.0.0.1:' + server.port + ' through adb reverse (airplane mode stays on)';
    });

    await step('첫 실행: 계획·알림을 켜고 끝까지 (실제 누름)', async () => {
      const started = await launch();
      await find('button', '다음', { timeout: 60000 });
      const form = await evaluate(() => document.documentElement.dataset.form ?? null);
      if (form !== 'phone') throw new Error('<html data-form> is ' + form + ', not phone');
      await settle();
      shot('m1-setup-start');
      await tap('button', '다음');
      await waitText('#setup-title', '사용할 기능 고르기', 8000);
      const said = [];
      for (const name of ['계획', '알림·백그라운드']) said.push(await setSwitch(name + ' 사용 설정', true));
      await settle();
      shot('m1-setup-extensions');
      const titles = [];
      for (let guard = 0; guard < 8; guard += 1) {
        const before = (await text('#setup-title')).trim();
        await tap('button', '다음');
        await waitFor(async () => (await text('#setup-title')).trim() !== before, 8000, '다음 did not move on from ' + before);
        await settle();
        const title = (await text('#setup-title')).trim();
        titles.push(title);
        if (title === '알림') {
          await tap('button', '운영체제 알림 권한 요청');
          const allow = await waitFor(() => nodeCentre(nativeUi(), /resource-id="com\.android\.permissioncontroller:id\/permission_allow_button"/), 20000,
            'The system did not ask for the notification permission');
          await settle();
          shot('m1-setup-permission');
          shell('input tap ' + allow.x + ' ' + allow.y);
          await waitFor(async () => (await ipc('notification_authorization')) === 'authorized', 15000, 'The permission is not granted after Allow');
          said.push('permission authorized');
          said.push(await setSwitch('알림 활성화', true));
          said.push(await setSwitch('블록 시작 전 알림', true));
          await settle();
          shot('m1-setup-notifications');
        }
        if (title === '준비가 끝났습니다') break;
      }
      if (titles.at(-1) !== '준비가 끝났습니다') throw new Error('The setup steps: ' + titles.join(' → '));
      shot('m1-setup-done');
      await tap('button', '시작하기');
      await waitText('main h1', '오늘', 10000);
      const settings = (await ipc('proactive_snapshot')).settings;
      if (!settings.notifications_enabled || settings.block_reminders !== true || settings.quiet_hours.enabled) throw new Error('알림 settings: ' + JSON.stringify(settings).slice(0, 300));
      await settle();
      shot('m1-today-first');
      return 'cold start ' + started.totalTime + ' ms; steps ' + titles.join(' → ') + '; ' + said.join(', ') + '; tabs '
        + (await text(TABS + ' .phone-tab-label')).split('\n').join(' · ');
    });

    await step('할 일 추가 (화면 키보드, K5)', async () => {
      await openScreen('할 일');
      await tap('button', '할 일 추가');
      await settle();
      await tap('input', '제목', { within: 'main .task-form' });
      const placed = await fieldAboveKeyboard();
      await cdp.send('Input.insertText', { text: TASK });
      await settle();
      shot('m1-task-keyboard');
      await tap('button', '추가', { within: 'main .task-form' });
      await waitText('main', '할 일을 추가했습니다.', 10000);
      await hideKeyboard();
      const titles = (await ipc('planner_list_open_tasks')).map((task) => task.title);
      if (!titles.includes(TASK)) throw new Error('Open tasks: ' + titles.join(', '));
      await settle();
      shot('m1-todos');
      return placed + '; "' + TASK + '" added';
    });

    await step('설정 › 기기 동기화: Rhythm 계정 초대 코드로 시작 → 합치기 (Android 확인 창)', async () => {
      // The account server is the desktop's on the host's loopback (adb reverse): a debug build's stand-in.
      const server = setAccountServer('http://127.0.0.1:' + seen.server.port);
      await openSettings('기기 동기화');
      const name = await evaluate(() => document.getElementById('device-sync-account-device')?.value ?? null);
      if (name !== 'Android 휴대폰') throw new Error('기기 이름 starts as ' + JSON.stringify(name) + ', not "Android 휴대폰" (PHASE6-PLAN §2.11)');
      // The pane opens on the account's login: no other way to join, no address (DECISIONS U48).
      const other = await evaluate(() => ['device-sync-account-origin', 'device-sync-origin', 'device-sync-code'].filter((id) => document.getElementById(id))
        .concat([...document.querySelectorAll('#device-sync-settings button')].map((button) => button.textContent.trim()).filter((said) => /짝짓기|내 서버/.test(said))));
      if (other.length) throw new Error('The pane still offers ' + other.join(', '));
      await tap('button', '초대 코드로 시작', { within: PANE });
      await type('input', '아이디', seen.server.account, { within: PANE });
      await type('input', '초대 코드', seen.server.invite, { within: PANE });
      await type('input', '새 비밀번호', seen.server.password, { within: PANE });
      await type('input', '새 비밀번호 확인', seen.server.password, { within: PANE });
      const placed = await fieldAboveKeyboard();
      shot('m1-redeem-form');
      await hideKeyboard();
      const redeeming = Date.now();
      await tap('button', '초대 코드로 시작', { within: PANE });
      await waitText(PANE, '초대 코드로 계정을 시작했습니다.', 180000);
      const took = ((Date.now() - redeeming) / 1000).toFixed(1);
      const joined = await ipc('device_sync_status');
      if (joined.account?.name !== seen.server.account || joined.origin !== 'http://127.0.0.1:' + seen.server.port) throw new Error('After 초대 코드로 시작: ' + JSON.stringify({ origin: joined.origin, account: joined.account?.name }));
      await tap('button', '합치기', { within: PANE });
      const dialog = await answerNative('합치기', 'm1-merge-confirm');
      await waitText(PANE, '기기 동기화를 켰습니다.', 60000);
      const status = await ipc('device_sync_status');
      if (status.state !== 'on' || !status.token_saved) throw new Error('After 합치기: ' + JSON.stringify(status).slice(0, 300));
      // What the preview said the merge would log is what it logged (S5).
      const said = previewConflicts(dialog.message ?? '');
      const logged = (await ipc('device_sync_conflicts')).length;
      if (said !== logged) throw new Error('The preview said ' + said + ' conflict(s), the merge logged ' + logged);
      await settle();
      shot('m1-merged');
      return '기기 이름 "Android 휴대폰" by default; ' + placed + '; the account server from ' + server + '; redeemed in ' + took + ' s (Argon2id on the phone); asked "'
        + (dialog.message ?? '').replace(/\s+/g, ' ').slice(0, 160) + '…"; on, token kept; ' + said + ' conflict(s) said, ' + logged + ' logged';
    });

    await step('새 기기 연결: 다른 기기는 같은 계정으로 로그인 → 데스크톱', async () => {
      const said = (await text('#device-sync-new-login')).trim();
      if (!said.includes('아이디 ' + seen.server.account)) throw new Error('새 기기 연결 says ' + JSON.stringify(said));
      const made = await evaluate(() => [...document.querySelectorAll('#device-sync-settings button')].some((button) => button.textContent.trim() === '새 기기 연결'));
      if (made) throw new Error('A 새 기기 연결 code button is there');
      await evaluate(() => document.getElementById('device-sync-new-login')?.scrollIntoView({ block: 'center', behavior: 'instant' }));
      await settle();
      shot('m1-new-device-login');
      turns.signal('phone-merged', { task: TASK });
      return '"' + said + '"; no code';
    });

    await step('데스크톱이 확정한 블록이 휴대폰의 오늘에 (지금 동기화)', async () => {
      const planned = await turns.wait('planned', { timeout: 25 * 60000 });
      seen.block = planned.block;
      await openSettings('기기 동기화');
      await tap('button', '지금 동기화', { within: PANE });
      await waitText(PANE, '이 기기와 서버를 맞췄습니다.', 30000);
      await openScreen('오늘');
      await waitText('.today-blocks', planned.block.title, 15000);
      const first = await evaluate(() => {
        const plan = document.querySelector('.today-plan');
        const main = document.querySelector('.today-main');
        return plan && main ? Boolean(plan.compareDocumentPosition(main) & Node.DOCUMENT_POSITION_FOLLOWING) : null;
      });
      if (first === false) throw new Error('오늘의 블록 is not the first part of 오늘 on the phone (PHASE6-PLAN §2.1)');
      await settle();
      shot('m1-today-block');
      const start = await localClock(Date.parse(planned.block.start_at));
      return '"' + planned.block.title + '" at ' + start.time + ' of ' + planned.blocks + ' block(s) today'
        + (first === null ? ' (오늘 has no other part with these extensions)' : ', 오늘의 블록 first');
    });

    await step('OS가 블록 알림을 정확한 알람으로 쥠', async () => {
      seen.reminder = Date.parse(seen.block.start_at) - 10 * 60000;
      const { day, time } = await localClock(seen.reminder);
      seen.when = 'origWhen=' + day + ' ' + time + ':00';
      const alarms = await waitFor(() => {
        const listed = packageAlarms(quiet('dumpsys alarm'), packageName);
        return listed.some((entry) => entry.includes(seen.when)) ? listed : null;
      }, 45000, 'No alarm of the app at ' + seen.when);
      writeFileSync(join(out, 'm1-alarms.txt'), alarms.join('\n') + '\n');
      const alarm = alarms.find((entry) => entry.includes(seen.when));
      if (!/RTC_WAKEUP/.test(alarm) || !/window=0\b/.test(alarm)) throw new Error('Not an exact wake-up: ' + alarm);
      return alarms.length + ' alarm(s) of the app; the block\'s at ' + time + ' (RTC_WAKEUP, window=0)';
    });

    await step('뒤에 2분 넘게 있다가 앞으로: 동기화 회차', async () => {
      if (seen.reminder - deviceNow() < 5 * 60000) throw new Error('Not checked: the reminder is less than 5 minutes away');
      const pid = quiet('pidof ' + packageName);
      const before = (await ipc('device_sync_status')).last_attempt_at;
      shell('input keyevent KEYCODE_HOME');
      await sleep(135000);
      shell('am start -n ' + packageName + '/' + ACTIVITY);
      const after = await waitFor(async () => {
        const status = await ipc('device_sync_status');
        return status.last_attempt_at && status.last_attempt_at !== before ? status : null;
      }, 30000, 'No round after coming back (last attempt still ' + before + ')');
      inFront(pid);
      await settle();
      shot('m1-resumed');
      return 'same process ' + pid + ' in front again; last attempt ' + before + ' → ' + after.last_attempt_at + ', ' + after.state;
    }, { soft: true });

    await step('최근 앱에서 밀어 닫기 → 그 시각에 블록 알림 (앱 없이)', async () => {
      detach();
      shell('input keyevent KEYCODE_APP_SWITCH');
      await sleep(2500);
      const size = /(?:Override|Physical) size: (\d+)x(\d+)/.exec(quiet('wm size'));
      const [width, height] = size ? [Number(size[1]), Number(size[2])] : [1080, 2400];
      shell('input swipe ' + Math.round(width / 2) + ' ' + Math.round(height * 0.5) + ' ' + Math.round(width / 2) + ' ' + Math.round(height * 0.05) + ' 300');
      try {
        await waitFor(() => quiet('pidof ' + packageName) === '', 10000, '');
      } catch {
        shell('am kill ' + packageName);
        await waitFor(() => quiet('pidof ' + packageName) === '', 15000, 'The app process did not end');
      }
      shell('input keyevent KEYCODE_HOME');
      await until(seen.reminder - 5000, 'The block\'s reminder');
      const posted = await waitFor(() => packageNotifications(quiet('dumpsys notification --noredact'), packageName)
        .find((record) => record.includes('곧 시작하는 블록')) ?? null, 90000, 'No block reminder was posted')
        .finally(trackStartedProcesses);
      writeFileSync(join(out, 'm1-notification.txt'), posted + '\n');
      shell('cmd statusbar expand-notifications');
      await sleep(1500);
      shot('m1-shade');
      return 'posted ' + Math.round((deviceNow() - seen.reminder) / 1000) + ' s after its moment, channel ' + (/channel=(\S+)/.exec(posted)?.[1] ?? '?');
    });

    await step('알림 누르기 → 오늘이 그 블록을 가리킴', async () => {
      const node = await waitFor(() => nodeCentre(nativeUi(), /text="곧 시작하는 블록"/), 15000, 'The notification is not in the shade');
      shell('input tap ' + node.x + ' ' + node.y);
      await waitFor(() => resumedPackage(quiet('dumpsys activity activities')) === packageName, 30000, 'The app did not come to the front');
      await attachRunning();
      await waitText('main h1', '오늘', 30000);
      const pointed = await waitFor(() => evaluate((id) => {
        const row = document.getElementById('today-block-row-' + id);
        return row && (row.classList.contains('pointed') || document.activeElement === row) ? row.textContent.replace(/\s+/g, ' ').trim() : null;
      }, seen.block.id), 30000, '오늘 does not point at the block');
      await settle();
      shot('m1-tapped-today');
      return '오늘 points at “' + pointed + '”';
    });

    await step('집중 시작 → 앱이 끝났다 다시 열어도 이어 셈 (확인 필요 없음, D65)', async () => {
      await tap('#today-block-row-' + seen.block.id, '', { exact: false });
      await tap('button', '집중 시작', { within: '#today-block-' + seen.block.id });
      await waitText('main h1', '집중', 10000);
      await settle();
      shot('m1-focus');
      const started = await ipc('planner_active_session');
      if (!started || started.state !== 'active' || started.block_id !== seen.block.id) throw new Error('Active session: ' + JSON.stringify(started));
      seen.session = started.id;
      // Android ends an app it moved to the back without telling it (am kill, as the system does).
      detach();
      shell('input keyevent KEYCODE_HOME');
      await sleep(1500);
      shell('am kill ' + packageName);
      await waitFor(() => quiet('pidof ' + packageName) === '', 15000, 'The app process did not end');
      await sleep(5000);
      await launch();
      const row = await waitFor(async () => {
        const said = (await text('.phone-focus')).trim();
        return said ? said : null;
      }, 30000, 'No focus row after the relaunch');
      const body = await text('body');
      if (body.includes('확인 필요') || body.includes('지난번 집중이 멈추지 않은 채')) throw new Error('Shown as left running: ' + row);
      const again = await ipc('planner_active_session');
      if (again?.id !== seen.session || again.state !== 'active' || !again.this_device) throw new Error('After the relaunch: ' + JSON.stringify(again));
      await settle();
      shot('m1-focus-row-after-relaunch');
      return 'started on the block; after am kill and a launch the row reads "' + row.replace(/\s+/g, ' ') + '", still active on this device';
    });

    await step('집중 화면: 일시정지 → 다시 시작 → 끝내기 → 회고', async () => {
      await tap('.phone-focus button, button.phone-focus', '', { exact: false });
      await waitText('main h1', '집중', 10000);
      await waitText('.focus-state', '집중 중', 8000);
      const clock = await text('.focus-timer');
      await settle();
      shot('m1-focus-running');
      await tap('button', '일시정지', { within: '.focus-view' });
      await waitText('.focus-view', '집중을 잠시 멈췄습니다.', 8000);
      await settle();
      shot('m1-focus-paused');
      await sleep(3000);
      await tap('button', '다시 시작', { within: '.focus-view' });
      await waitText('.focus-view', '집중을 다시 시작했습니다.', 8000);
      await sleep(2000);
      await tap('button', '끝내기', { within: '.focus-view' });
      await waitText('.focus-view', '이번 집중은 어땠나요?', 10000);
      await tap('button', '생각보다 큼', { within: '.focus-view' });
      await settle();
      shot('m1-focus-review');
      await tap('button', '다 했음', { within: '.focus-view' });
      await waitText('.focus-view', '회고를 남겼습니다', 10000);
      const summary = (await text('.focus-review')).trim();
      await settle();
      shot('m1-focus-reviewed');
      await openSettings('기기 동기화');
      await tap('button', '지금 동기화', { within: PANE });
      await waitText(PANE, '이 기기와 서버를 맞췄습니다.', 30000);
      turns.signal('focused', { session: seen.session, outcome: '다 했음' });
      return 'timer ' + clock + ' after the relaunch; paused, resumed, ended, reviewed "' + summary.replace(/\s+/g, ' ').slice(0, 120) + '"; synced';
    });

    await step('같은 칸 충돌: 일시 중지 → 데스크톱이 이름을 바꾼 뒤 여기서도 → 다시 켜기 → 충돌 목록', async () => {
      await turns.wait('desktop-saw-focus', { timeout: 10 * 60000 });
      await openSettings('기기 동기화');
      await tap('button', '일시 중지', { within: PANE });
      await waitText(PANE, '일시 중지했습니다.', 15000);
      turns.signal('phone-paused');
      const renamed = await turns.wait('desktop-renamed', { timeout: 10 * 60000 });
      const mine = TASK + ' (휴대폰)';
      await openScreen('할 일');
      await tap('button', TASK + ' 수정');
      await settle();
      await fill('input', '제목', mine, { within: 'main .task-form' });
      await tap('button', '저장', { within: 'main .task-form' });
      await waitText('main', mine, 10000);
      await hideKeyboard();
      await openSettings('기기 동기화');
      await tap('button', '다시 켜기', { within: PANE });
      const conflict = '제목: 내 값 “' + mine + '” → 남은 값 “' + renamed.title + '”';
      await waitText('#device-sync-conflicts', conflict, 30000);
      const titles = (await ipc('planner_list_open_tasks')).map((task) => task.title);
      if (!titles.includes(renamed.title)) throw new Error('Tasks here after the round: ' + titles.join(', '));
      await evaluate(() => document.getElementById('device-sync-conflicts')?.scrollIntoView({ block: 'center', behavior: 'instant' }));
      await settle();
      shot('m1-conflict');
      turns.signal('phone-conflict', { conflict });
      return 'the server kept the 노트북\'s title; the phone lists "' + conflict + '"';
    });

    await step('로그아웃 (Android 확인 창)', async () => {
      await tap('button', '로그아웃', { within: PANE });
      const dialog = await answerNative('로그아웃', 'm1-logout-confirm');
      await waitText(PANE, '로그아웃했습니다.', 20000);
      const status = await ipc('device_sync_status');
      if (status.state !== 'off' || status.token_saved || status.account) throw new Error('After 로그아웃: ' + JSON.stringify(status).slice(0, 300));
      const left = [keyringCount(DEVICE_SYNC_SERVICE), keyringCount(ACCOUNT_KEY_SERVICE)];
      if (left.some(Boolean)) throw new Error('Keyring entries after 로그아웃: ' + left.join(', '));
      turns.signal('phone-done');
      return 'asked "' + (dialog.message ?? '').replace(/\s+/g, ' ') + '"; off, no token or account key (0 and 0 entries)';
    });

    await step('데스크톱 쪽 결과 (real-app-check --scenario m1)', async () => {
      const code = await stopDesktop(null);
      const desktop = JSON.parse(readFileSync(join(out, 'desktop', 'results.json'), 'utf8'));
      const failed = desktop.filter((result) => !result.ok);
      const said = desktop.filter((result) => result.ok).length + '/' + desktop.length + ' desktop steps, exit ' + code + ' (desktop/results.json)';
      if (failed.length || code !== 0) throw new Error(said + ': ' + failed.map((result) => result.step + ' — ' + result.detail).join(' | '));
      return said;
    });
  } catch (error) {
    turns.fail((results.findLast((result) => !result.ok)?.step ?? 'phone') + ': ' + (error.message ?? error));
    throw error;
  } finally {
    await stopDesktop('the phone side ended');
    if (seen.server) adb(['reverse', '--remove', 'tcp:' + seen.server.port], { allowFail: true });
    removeAccountServer();
  }

  await endChecks();
}

// ---- The phone's screens in the real WebView (--scenario screens) ----

// What a screen does to a phone: anything wider than the page (it would scroll sideways), and the
// controls a finger gets less than 44 px of (C27, C32: the Playwright phone project measures the same
// over mocked IPC), each named. Controls inside a closed popover or a hidden part are not counted.
const pageFacts = () => evaluate(() => {
  const width = document.documentElement.clientWidth;
  const shown = (e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0 && getComputedStyle(e).visibility !== 'hidden'; };
  const name = (e) => (e.getAttribute('aria-label') || (e.labels && e.labels[0] && e.labels[0].textContent) || e.textContent || e.id || e.tagName).replace(/\s+/g, ' ').trim().slice(0, 40);
  const scrolls = (e) => { for (let a = e.parentElement; a; a = a.parentElement) { const x = getComputedStyle(a).overflowX; if ((x === 'auto' || x === 'scroll' || x === 'hidden') && a.scrollWidth > a.clientWidth) return true; } return false; };
  const overWide = [...document.querySelectorAll('main *, .phone-dock *, dialog[open] *')].filter(shown).filter((e) => e.getBoundingClientRect().right > width + 1 && !scrolls(e));
  // The deepest of them (none of its children too wide) is what widens the page.
  const describe = (e) => { const s = getComputedStyle(e); return e.tagName.toLowerCase() + (e.id ? '#' + e.id : '') + (typeof e.className === 'string' && e.className.trim() ? '.' + e.className.trim().split(/\s+/)[0] : '')
    + ' ' + Math.round(e.getBoundingClientRect().width) + 'px (min-width ' + s.minWidth + ', width ' + s.width + ', display ' + s.display + ')'; };
  const wide = overWide.filter((e) => !overWide.some((other) => other !== e && e.contains(other))).map(describe).slice(0, 4)
    .concat(overWide.slice(0, 3).map(name));
  // With a modal dialog open only it can be pressed.
  const modal = [...document.querySelectorAll('dialog[open]')].at(-1);
  const pressable = modal ? [...modal.querySelectorAll('button, input, select, textarea, summary, a[href], [role=switch]')]
    : [...document.querySelectorAll('main button, main input, main select, main textarea, main summary, main a[href], main [role=switch], .phone-dock button, [popover]:popover-open button')];
  const small = pressable
    .filter((e) => shown(e) && !e.closest('[popover]:not(:popover-open), .sr-only, svg') && e.type !== 'hidden')
    // A check box or radio is pressed through its label too: the larger of the two counts.
    .map((e) => {
      const own = e.getBoundingClientRect();
      const label = (e.type === 'checkbox' || e.type === 'radio') ? e.closest('label') ?? (e.labels && e.labels[0]) : null;
      const outer = label ? label.getBoundingClientRect() : null;
      const r = outer && outer.width * outer.height > own.width * own.height ? outer : own;
      return { e, width: r.width, height: r.height, label: Boolean(label && r === outer) };
    })
    .filter(({ width, height }) => width < 43.5 || height < 43.5)
    .map(({ e, width, height, label }) => name(e) + ' ' + Math.round(width) + '×' + Math.round(height) + (label ? ' (label)' : ''));
  return { overflow: document.documentElement.scrollWidth > width + 1 ? document.documentElement.scrollWidth - width : 0, wide, small };
});

const smallControls = [];
const overflows = [];

// The screen as it is now: a screenshot, what is wider than the phone (checked at the end, so the
// tour goes on), its small controls kept for screens-small.json.
async function look(name) {
  await settle();
  const facts = await pageFacts();
  shot(name);
  if (facts.small.length) smallControls.push({ screen: name, controls: facts.small });
  let said = facts.small.length ? facts.small.length + ' control(s) under 44 px (' + facts.small.slice(0, 3).join(', ') + ')' : 'no control under 44 px';
  if (facts.overflow || facts.wide.length) {
    overflows.push({ screen: name, by: facts.overflow, wide: facts.wide });
    said = 'WIDER than the phone by ' + facts.overflow + ' px (' + facts.wide.join('; ') + '); ' + said;
  }
  return said;
}

// Before a tour step after one that failed: back out of what it left open (a native confirmation,
// the keyboard, a sheet or popover), so one failure does not cover the screens after it.
async function recover() {
  if (results.at(-1)?.ok !== false) return;
  for (let tries = 0; tries < 6; tries += 1) {
    const ui = nativeUi();
    const native = nativeDialog(ui, '그만두기') ?? nativeDialog(ui, '버리기');
    if (native) {
      shell('input tap ' + native.button.x + ' ' + native.button.y);
      await sleep(800);
      continue;
    }
    if (keyboardUp()) {
      await hideKeyboard();
      continue;
    }
    if (!(await evaluate(() => Boolean(document.querySelector('dialog[open], [popover]:popover-open'))))) return;
    await back();
    await sleep(600);
  }
}

const dialogOpen = (selector = 'dialog[open]') => evaluate((selector) => Boolean(document.querySelector(selector)), selector);

// An open <dialog> drawn as a full-screen sheet (C31): the page's size, its × named 닫기.
async function sheetFacts() {
  return evaluate(() => {
    const dialog = [...document.querySelectorAll('dialog[open]')].at(-1);
    if (!dialog) return null;
    const r = dialog.getBoundingClientRect();
    const head = dialog.querySelector('.sheet-head h2, h2');
    const foot = dialog.querySelector('.sheet-foot');
    return { full: Math.abs(r.width - innerWidth) < 2 && Math.abs(r.height - innerHeight) < 2, title: head?.textContent.trim() ?? null,
      close: Boolean(dialog.querySelector('.sheet-close, button[aria-label="닫기"]')), foot: foot ? foot.getBoundingClientRect().bottom : null, height: innerHeight };
  });
}

async function screens() {
  await firstRun();
  const seen = {};

  await step('가짜 자료 (IPC, 네트워크 없음) → 다시 시작', async () => {
    for (const id of ['planner', 'calendar', 'semester', 'studium', 'proactive', 'week', 'assistant']) await ipc('set_extension', { id, enabled: true });
    const now = Math.floor(deviceNow() / 60000) * 60000;
    const { version, ...hours } = await ipc('planner_get_availability');
    hours.time_zone = options.timezone;
    hours.rules = [1, 2, 3, 4, 5, 6, 7].map((weekday) => ({ weekday, start_local: '00:00', end_local: '24:00', kind: 'work' }));
    hours.prefs = { ...hours.prefs, day_start_local: '00:00', day_end_local: '24:00', max_daily_focus_min: 480 };
    await ipc('planner_put_availability', { availability: hours, expectedVersion: version });
    let session = await ipc('planner_start_intake', { intake: { input: {
      title: '자료구조 보고서', deliverable: '보고서', due_at: new Date(now + 3 * 86400000).toISOString(), estimated_scope: 'small', current_progress: '시작 전',
    } } });
    session = await ipc('planner_answer_intake', { id: session.id, answers: [{ question_key: 'availability_confirmed', action: 'answer', value: true }], expectedVersion: session.version });
    const approval = await ipc('planner_approve_draft', { id: session.id, expectedVersion: session.version });
    const plan = await ipc('planner_create_plan', { plan: { scope: { goal_id: approval.session.goal_id }, horizon: {
      start: new Date(now).toISOString(), end: new Date(now + 4 * 86400000).toISOString() } } });
    const first = (candidate) => Math.min(...candidate.blocks.map((b) => Date.parse(b.start_at)));
    const earliest = [...plan.candidates].filter((candidate) => candidate.blocks.length).sort((a, b) => first(a) - first(b))[0];
    await ipc('planner_approve_candidate', { planId: plan.id, candidateId: earliest.id, availabilityVersion: plan.availability_version });
    const today = await localClock(now);
    await ipc('calendar_create_todo', { todo: { title: '도서관 책 반납', day: today.day, time: '18:00', reminder_minutes: null } });
    const term = await ipc('planner_create_term', { term: { title: '2026년 2학기', start_date: today.day.slice(0, 5) + '09-01', end_date: today.day.slice(0, 5) + '12-20' } });
    await ipc('planner_create_note', { note: { title: '발표 개요', body_md: '1. 문제\n2. 방법\n3. 결과' } });
    await stopApp();
    await launch();
    await waitText('main h1', '오늘', 60000);
    const day = await ipc('planner_today');
    seen.block = day.blocks[0] ?? null;
    return 'extensions on; a plan with ' + day.blocks.length + ' block(s) today, a todo, the term ' + term.title + ', a note; relaunched';
  });

  await step('아래 탭과 더 보기 (× 닫기)', async () => {
    await recover();
    const tabs = (await text(TABS + ' .phone-tab-label')).split('\n');
    const tabsSaid = await look('tabs-today');
    await openMore();
    const rows = (await text(SHEET + ' nav button')).split('\n').map((row) => row.trim()).filter(Boolean);
    const sheetSaid = await look('more-sheet');
    await tap('button', '닫기', { within: SHEET });
    await waitFor(async () => !(await dialogOpen(SHEET + '[open]')), 5000, '닫기 did not close 더 보기');
    return 'tabs ' + tabs.join(' · ') + ' (' + tabsSaid + '); 더 보기: ' + rows.join(' · ') + ' (' + sheetSaid + ')';
  }, { soft: true });

  await step('오늘: 블록 팝오버 → 뒤로 닫기', async () => {
    await recover();
    if (!seen.block) throw new Error('No block today');
    await tap('#today-block-row-' + seen.block.id, '', { exact: false });
    await waitFor(() => evaluate((id) => document.getElementById(id)?.matches(':popover-open') ?? false, 'today-block-' + seen.block.id), 5000, 'The popover did not open');
    const said = await look('today-popover');
    await back();
    await waitFor(() => evaluate((id) => !document.getElementById(id)?.matches(':popover-open'), 'today-block-' + seen.block.id), 5000, 'Back did not close the popover');
    return said + '; back closed it';
  }, { soft: true });

  await step('할 일: 계획 세우기 시트, 키보드 위의 칸과 발, × 닫기', async () => {
    await recover();
    await openScreen('할 일');
    const listSaid = await look('todos');
    await tap('button', '계획 세우기', { within: 'main' });
    await waitFor(() => dialogOpen(), 8000, '계획 세우기 did not open');
    await settle();
    const sheet = await sheetFacts();
    if (!sheet?.full || !sheet.close) throw new Error('Not a full-screen sheet with 닫기: ' + JSON.stringify(sheet));
    const said = await look('plan-sheet');
    await tap('input', '제목', { within: 'dialog[open]' });
    const placed = await fieldAboveKeyboard();
    const ime = keyboardUp();
    const foot = await sheetFacts();
    const footBottom = foot.foot === null ? null : screenRect({ left: 0, right: 1, top: foot.foot, bottom: foot.foot }, view).bottom;
    shot('plan-sheet-keyboard');
    if (footBottom !== null && footBottom > ime.top + 2) throw new Error('The sheet\'s foot ends at ' + footBottom + ' px, under the keyboard from ' + ime.top + ' px');
    await hideKeyboard();
    await tap('button', '닫기', { within: 'dialog[open]' });
    await waitFor(async () => !(await dialogOpen()), 5000, '× did not close the sheet');
    return listSaid + '; sheet "' + sheet.title + '" ' + said + '; ' + placed + (footBottom !== null ? ', foot to ' + footBottom + ' px' : '') + '; × closed it';
  }, { soft: true });

  await step('계획 세우기: 질문 단계에서 뒤로 → Android 확인 창(취소 → 그대로, 그만두기 → 닫힘)', async () => {
    await recover();
    await tap('button', '계획 세우기', { within: 'main' });
    await waitFor(() => dialogOpen(), 8000, '계획 세우기 did not open');
    await type('input', '제목', '운영체제 과제', { within: 'dialog[open]' });
    await hideKeyboard();
    await tap('button', '다음', { within: 'dialog[open]' });
    await waitText('dialog[open]', '몇 가지를 알려 주세요', 15000);
    await look('plan-questions');
    await back();
    const asked = await answerNative('취소', 'plan-back-confirm');
    await sleep(800);
    if (!(await dialogOpen())) throw new Error('취소 closed the sheet');
    await back();
    await answerNative('그만두기', null);
    await waitFor(async () => !(await dialogOpen()), 8000, '그만두기 did not close the sheet');
    return 'asked "' + (asked.message ?? '').replace(/\s+/g, ' ') + '"; 취소 kept the sheet, 그만두기 closed it';
  }, { soft: true });

  await step('노트: 새 노트 → 키보드 → 뒤로 = 저장 뒤 목록', async () => {
    await recover();
    await openScreen('노트');
    const listSaid = await look('notes');
    await tap('button', '새 노트', { within: 'main', exact: false });
    await settle();
    await type('input', '제목', '실험 계획', { within: 'main' });
    const placed = await fieldAboveKeyboard();
    shot('note-keyboard');
    await hideKeyboard();
    await back();
    await waitFor(async () => (await text('main')).includes('실험 계획') && !(await evaluate(locate, 'input', '제목', true, 'main', 0)), 8000, 'Back did not return to the list with the note');
    const notes = await ipc('planner_list_notes', { query: { limit: 20 } }).catch(() => null);
    const said = await look('notes-after-back');
    return listSaid + '; ' + placed + '; back saved it and showed the list' + (notes?.items ? ' (' + notes.items.length + ' notes)' : '') + '; ' + said;
  }, { soft: true });

  await step('캘린더: 달 → 고른 날 → 학기 보기, 약속 시트와 키보드', async () => {
    await recover();
    await openScreen('캘린더');
    const monthSaid = await look('calendar-month');
    const today = await localClock(deviceNow());
    await tap('[aria-label]', today.day.slice(5).replace('-', '월 ').replace(/^0/, '').replace(/ 0/, ' ') + '일', { exact: false, within: 'main' }).catch(() => null);
    const daySaid = await look('calendar-day');
    await tap('button', '약속 추가', { within: 'main' });
    await waitFor(() => dialogOpen(), 8000, '약속 추가 did not open');
    const sheet = await sheetFacts();
    await tap('input', '제목', { within: 'dialog[open]', exact: false });
    const placed = await fieldAboveKeyboard();
    shot('commitment-keyboard');
    await hideKeyboard();
    await back();
    await waitFor(async () => !(await dialogOpen()), 8000, 'Back did not close 약속');
    await tap('button', '학기', { within: 'main' });
    await settle();
    const termSaid = await look('calendar-term');
    return 'month: ' + monthSaid + '; day: ' + daySaid + '; 약속 ' + (sheet?.full ? 'full-screen sheet' : 'NOT full screen') + ', ' + placed + ', back closed it; 학기: ' + termSaid;
  }, { soft: true });

  await step('집중: 전체 화면 카드 → 끝내기', async () => {
    await recover();
    await openScreen('오늘');
    await tap('#today-block-row-' + seen.block.id, '', { exact: false });
    await tap('button', '집중 시작', { within: '#today-block-' + seen.block.id });
    await waitText('main h1', '집중', 10000);
    await sleep(1500);
    const card = await evaluate(() => { const r = document.querySelector('.focus-session')?.getBoundingClientRect(); return r ? { top: r.top, bottom: r.bottom, height: innerHeight } : null; });
    const said = await look('focus-running');
    await tap('button', '끝내기', { within: '.focus-view' });
    await waitText('.focus-view', '이번 집중은 어땠나요?', 10000);
    const reviewSaid = await look('focus-review');
    return 'card ' + Math.round(card.top) + '–' + Math.round(card.bottom) + ' of ' + card.height + ' CSS px; ' + said + '; review: ' + reviewSaid;
  }, { soft: true });

  await step('설정: 목록 → 모든 창 (시스템 뒤로로 목록)', async () => {
    await recover();
    await openSettings();
    const panes = (await text('nav.settings-nav button')).split('\n').map((row) => row.trim()).filter(Boolean);
    await look('settings-list');
    const said = [];
    for (const pane of panes) {
      await tap('button', pane, { within: 'nav.settings-nav', exact: false });
      await waitFor(async () => (await text('main h1')).trim() !== '설정', 8000, pane + ' did not open');
      const heading = (await text('main h1')).trim();
      const facts = await look('settings-' + heading.replace(/[^\p{L}\p{N}]+/gu, '-'));
      said.push(heading + (facts.startsWith('no') ? '' : ' (' + facts.split(' (')[0] + ')'));
      await back();
      await waitFor(async () => (await text('main h1')).trim() === '설정', 8000, 'Back did not return from ' + heading + ' to the list');
    }
    return panes.length + ' panes: ' + said.join(', ');
  }, { soft: true });

  await step('설정: ⓘ 아래 시트 (알림·백그라운드), 스위치 누름 (계획)', async () => {
    await recover();
    await openSettings('알림·백그라운드');
    await tap('button', '블록 시작 전 알림 설명');
    await waitFor(() => evaluate(() => Boolean(document.querySelector('[popover]:popover-open'))), 5000, 'ⓘ did not open');
    const said = await look('hint-sheet');
    const sheet = await waitFor(() => evaluate(() => {
      const open = document.querySelector('[popover]:popover-open');
      if (!open) return null;
      const r = open.getBoundingClientRect();
      return { bottom: Math.round(innerHeight - r.bottom), width: Math.round(r.width), page: innerWidth, sheet: open.classList.contains('sheet-popover') };
    }), 5000, 'ⓘ did not open');
    await tap('button', '닫기', { within: '[popover]:popover-open' });
    await waitFor(() => evaluate(() => !document.querySelector('[popover]:popover-open')), 5000, '닫기 did not close the ⓘ sheet');
    await openSettings('계획');
    const on = await setSwitch('다시 맞추기 제안 자동으로 찾기', true);
    await look('switch-on');
    const off = await setSwitch('다시 맞추기 제안 자동으로 찾기', false);
    return 'ⓘ ' + (sheet.sheet ? 'bottom sheet' : 'popover') + ' ' + sheet.width + ' of ' + sheet.page + ' px, ' + sheet.bottom + ' px from the bottom (' + said + '); ' + on + ', then ' + off;
  }, { soft: true });

  await step('열람실 (좌석 확인은 누르지 않음)', async () => {
    await recover();
    await openScreen('열람실');
    const said = await look('studium');
    const map = await evaluate(() => {
      const toggle = [...document.querySelectorAll('button')].find((b) => /좌석 배치도 (열기|닫기)/.test(b.textContent));
      return toggle ? { disabled: toggle.disabled } : null;
    });
    const mini = await evaluate(locate, 'button', '미니 창', false, 'main', 0);
    if (mini) throw new Error('The phone shows a mini window button');
    return said + '; seat map ' + (map ? (map.disabled ? 'toggle disabled (no seat check yet: the layout comes with a check from the school, V2)' : 'toggle enabled') : 'not shown (no seat check yet, V2)') + '; no mini window button';
  }, { soft: true });

  await step('홈 → 다시 열기: 페이지가 visibilitychange를 받음 (C28의 앞으로 올 때)', async () => {
    await recover();
    const pid = Number(quiet('pidof ' + packageName));
    await evaluate(() => {
      window.__z6Visibility = [];
      document.addEventListener('visibilitychange', () => window.__z6Visibility.push(document.visibilityState));
      return true;
    });
    shell('input keyevent KEYCODE_HOME');
    await sleep(2500);
    shell('am start ' + forUser() + '-n ' + packageName + '/' + ACTIVITY);
    await waitFor(() => resumedPackage(quiet('dumpsys activity activities')) === packageName || null, 10000, 'The app did not come to the front');
    const seen = await waitFor(async () => { const now = await evaluate(() => window.__z6Visibility ?? null); return now?.includes('visible') ? now : null; }, 10000,
      'The page saw no visibilitychange to visible').catch(async (error) => { throw new Error(error.message + ': ' + JSON.stringify(await evaluate(() => window.__z6Visibility ?? null))); });
    inFront(pid);
    return 'the same process (' + pid + ') and page saw ' + seen.join(' → ') + ', which device sync\'s round on coming back listens to (lib/device-sync.ts)';
  }, { soft: true });

  await step('설정 › 알림·백그라운드: 예약된 알림, 백그라운드에서 계속 실행 줄과 ⓘ (C33·B33)', async () => {
    await recover();
    await openSettings('알림·백그라운드');
    const facts = await evaluate(() => {
      const read = (id) => document.getElementById(id)?.textContent.replace(/\s+/g, ' ').trim() ?? null;
      const toggle = document.querySelector('[role="switch"][aria-label="백그라운드에서 계속 실행"]');
      toggle?.scrollIntoView({ block: 'center', behavior: 'instant' });
      return { scheduled: read('phone-scheduled'), background: read('phone-background'), limits: read('phone-background-limits'),
        toggle: toggle ? { checked: toggle.getAttribute('aria-checked'), disabled: toggle.disabled } : null };
    });
    if (!facts.toggle) throw new Error('No 백그라운드에서 계속 실행 switch');
    const rowSaid = await look('settings-background-row');
    await tap('button', '백그라운드에서 계속 실행 설명');
    await waitFor(() => evaluate(() => Boolean(document.querySelector('[popover]:popover-open'))), 5000, 'ⓘ did not open');
    const hintSaid = await look('background-hint-sheet');
    await tap('button', '닫기', { within: '[popover]:popover-open' });
    await waitFor(() => evaluate(() => !document.querySelector('[popover]:popover-open')), 5000, '닫기 did not close the ⓘ sheet');
    return '예약된 알림 "' + (facts.scheduled ?? 'not shown') + '"; switch ' + (facts.toggle.checked === 'true' ? 'on' : 'off') + (facts.toggle.disabled ? ' (disabled)' : '')
      + ': "' + (facts.background ?? '').slice(0, 70) + '…"; limits "' + (facts.limits ?? '').slice(0, 60) + '…" (' + rowSaid + '); ⓘ sheet (' + hintSaid + ')';
  }, { soft: true });

  await step('설정 › AI 도우미: 추론 강도는 Android 목록 (V3)', async () => {
    await recover();
    await openSettings('AI 도우미');
    const field = await find('select', '추론 강도', { within: 'main' });
    const before = await selectValue('추론 강도', 'main');
    const picker = await openNativePicker('select', '추론 강도', { within: 'main' }, 'assistant-effort-list');
    await back();
    await waitFor(async () => !NATIVE_PICKER.test(nativeUi()), 5000, 'The list stayed open');
    if ((await selectValue('추론 강도', 'main')) !== before) throw new Error('Closing the list changed the value');
    const said = await look('settings-assistant-effort');
    return 'a ' + Math.round(field.width) + '×' + Math.round(field.height) + ' CSS px field; Android listed ' + picker.words.join(' · ') + '; back left it at "' + before + '" (' + said + ')';
  }, { soft: true });

  await step('작은 누를 곳 목록 (screens-small.json)', async () => {
    writeFileSync(join(out, 'screens-small.json'), JSON.stringify(smallControls, null, 2) + '\n');
    const total = smallControls.reduce((sum, entry) => sum + entry.controls.length, 0);
    return total + ' control(s) under 44 px on ' + smallControls.length + ' screen(s)';
  });

  await step('어느 화면도 휴대폰보다 넓지 않음', async () => {
    if (overflows.length) throw new Error(overflows.map((entry) => entry.screen + ' by ' + entry.by + ' px: ' + entry.wide.join('; ')).join(' | '));
    return 'every screen looked at fits the phone';
  });

  await endChecks();
}

// ---- The run ----

// ---- Real access (--scenario live --part <part>[,…], PHASE6-PLAN V2; DECISIONS U33: on the emulator) ----
//
// Each part makes only the requests the app makes when the person presses the same thing, once; several parts
// run in one boot, in LIVE_PARTS order, and a part that starts clean (--fresh) comes first. On the emulator the run
// turns airplane mode off and on again at its end. 'look' (no network): the first run, the insets against the bars
// and the punch hole, the arm64 library (a phone). 'account': the Rhythm 계정 on its real server (below; the
// app has no pairing, DECISIONS U48, so the earlier 'sync' part against a one-space server is gone).
// 'feed': 서강대학교 공지 on and the signed feed's sync, how long, notices in 받은 소식. 'notice': one notice with
// an attachment, its body from the school, the attachment downloaded, opened in the chooser and saved through the
// picker's create (both backed out of, so nothing is written to shared storage), the original link in the browser.
// 'studium': 열람실 on, one 지금 확인, the seat map moved with a finger and zoomed. 'ai': the AI 도우미 on the OpenCode
// Go gateway with the key from --key-file, one draft and one 말로 적기, the key removed. 'campus': one login from
// --login-file, one refresh, counts only, the login removed; its pane and the task list are never photographed.
// No screenshot shows the server's address, a key field or the Cybercampus pane, and on a phone none shows another
// app; results.json, console.json and logcat.txt carry ‹비공개› for the address, the code, the key and the login.
// --clear-after clears the app's data at the end.

const CYBERCAMPUS_SERVICE = NAMESPACE + '.cybercampus';
const DEVICE_SYNC_SERVICE = NAMESPACE + '.device-sync';
const ASSISTANT_SERVICE = NAMESPACE + '.assistant';

// How many entries the app's credential store (android-native-keyring-store's shared_prefs file, docs/ANDROID.md)
// holds under a service: never their names, which hold the account (a student number, the server's origin).
export function keyringEntries(xml, service) {
  return [...xml.matchAll(/<string name="([^"]*)"/g)].filter(([, name]) => decodeXml(name).includes(service)).length;
}
const keyringCount = (service) => keyringEntries(quiet('run-as ' + packageName + ' cat shared_prefs/keyring-default.xml'), service);

const frontPackage = () => resumedPackage(quiet('dumpsys activity activities'));

// Where the system's native loader took the app's library from for a process, as logcat says it
// ("Load base.apk!/lib/arm64-v8a/librhythm_lib.so … : ok": an APK that keeps its libraries uncompressed
// maps them from the APK, so /proc/<pid>/maps names base.apk, not the library).
export function nativeLoad(text, pid) {
  for (const line of text.split('\n')) {
    const match = /^\d\d-\d\d \d\d:\d\d:\d\d\.\d+\s+(\d+)\s+\d+\s+\w\s+nativeloader: Load (\S*librhythm_lib\.so) .*: ok$/.exec(line.trim());
    if (match && Number(match[1]) === pid) return match[2].replace(/^.*\/(?=[^/]*\.apk!)/, '');
  }
  return null;
}

// Another app (the chooser, the picker, the browser) over the app: its package.
const otherApp = (what) => waitFor(() => {
  const front = frontPackage();
  return front && front !== packageName ? front : null;
}, 20000, what + ' did not come up over the app');

// Backs out of another app, a press at a time, until the app is in front again: how many presses it took.
async function backToApp(what) {
  for (let presses = 0; presses < 4; presses += 1) {
    if (frontPackage() === packageName) return presses;
    shell('input keyevent KEYCODE_BACK');
    await sleep(1500);
  }
  if (frontPackage() !== packageName) throw new Error('The app did not come back from ' + what);
  return 4;
}

// The app as the phone has it, launched or brought to the front, past the first run if it shows.
async function liveOpen({ read = true } = {}) {
  const started = await launch({ measure: read });
  const how = 'pid ' + started.pid + (started.totalTime === null ? '' : ', am start ' + started.totalTime + ' ms');
  if (!read) return how + '; the screen is not read';
  const where = await waitFor(async () => {
    if (await evaluate(locate, 'button', '건너뛰기', true, null, 0)) return 'setup';
    return (await text('main h1')).trim() || null;
  }, 60000, 'The app showed neither the first run nor a screen');
  if (where === 'setup') {
    await tap('button', '건너뛰기');
    await waitText('main h1', '오늘', 10000);
  }
  return how + (where === 'setup' ? ', the first run skipped' : ', on ' + where);
}

async function liveLook() {
  await firstRun();
  await step('위·아래 여백: 상태 막대·펀치홀, 내비게이션 바', async () => {
    const said = await checkInsets('insets');
    const cutout = /DisplayCutout\{insets=Rect\(([^)]*)\)/.exec(quiet('dumpsys window displays'))?.[1] ?? null;
    return said + (cutout ? '; display cutout insets ' + cutout + ' px' : '; no display cutout in dumpsys');
  }, { soft: true });

  await step('arm64 라이브러리가 앱 프로세스에', async () => {
    const pid = Number(quiet('pidof ' + packageName));
    const abi = /primaryCpuAbi=(\S+)/.exec(quiet('dumpsys package ' + packageName))?.[1] ?? '?';
    const loaded = nativeLoad(String(adb(['logcat', '-d', '-v', 'threadtime', '-T', since], { allowFail: true })), pid);
    if (!loaded) throw new Error('No "nativeloader: Load …librhythm_lib.so …: ok" line of the app process ' + pid);
    return 'primaryCpuAbi ' + abi + ', device ABI ' + quiet('getprop ro.product.cpu.abi') + '; the system loaded ' + loaded + ' into process ' + pid;
  });

  await step('아래 탭', async () => {
    const tabs = (await text(TABS + ' .phone-tab-label')).split('\n');
    await settle();
    shot('tabs');
    return tabs.join(' · ') + '; page ' + view.innerWidth + '×' + view.innerHeight + ' CSS px at ' + view.dpr + '×';
  });

  await endChecks();
}

async function inbox() {
  await openScreen('받은 소식');
  await waitFor(async () => !(await evaluate(() => Boolean(document.querySelector('main .loading')))), 20000, '받은 소식 kept loading');
  return evaluate(() => ({
    rows: document.querySelectorAll('ul.notice-list > li').length,
    status: document.querySelector('.archive-result-status')?.textContent.trim() ?? '',
  }));
}

async function liveFeed() {
  await step('앱', () => liveOpen());
  await step('서강대학교 공지 켜기 → 공지 피드 동기화 한 번', async () => {
    const before = await ipc('feed_status');
    if (before.result === 'ok' || before.generated_at) throw new Error('This profile synced the feed before (' + before.result + ')');
    // A phone downloads the feed only on Wi-Fi (DECISIONS U39), never over its mobile data.
    if (plan && !plan.settings && !networkKind(quiet('dumpsys connectivity'))?.transport.includes('WIFI')) {
      throw new Error('The phone\'s default network is ' + networkNow() + ', not Wi-Fi: the feed is left out');
    }
    // The feed's host by name first: a device that cannot resolve it would only record an offline attempt.
    if (!resolves('rhythm-feed.hiyabye0465.workers.dev')) throw new Error('The feed\'s host name does not resolve on the device: no attempt made');
    await openSettings('확장 기능');
    const switched = Date.now();
    const said = await setSwitch('서강대학교 공지 사용 설정', true);
    let started = null;
    const poll = async () => {
      const now = await ipc('feed_status');
      if (now.running && started === null) started = Date.now();
      return now;
    };
    let how = 'on its own';
    const begun = await waitFor(async () => {
      const now = await poll();
      return now.running || now.result ? now : null;
    }, 30000, '', 250).catch(() => null);
    if (!begun) {
      how = 'by 지금 받기';
      await openSettings('서강대학교 공지');
      started = Date.now();
      await tap('button', '지금 받기');
    }
    const status = await waitFor(async () => {
      const now = await poll();
      return !now.running && now.result ? now : null;
    }, 6 * 60000, 'The feed sync did not end within six minutes', 250);
    const ended = Date.now();
    started ??= switched;
    if (status.result !== 'ok') throw new Error('The feed sync ended ' + status.result + ': ' + status.error);
    return said + '; the sync started ' + how + ' ' + ((started - switched) / 1000).toFixed(1) + ' s after the switch and ended ok '
      + ((ended - started) / 1000).toFixed(1) + ' s later (feed_status every 0.25 s): the signed manifest verified (one that does not is refused and nothing is applied), feed of '
      + status.generated_at + ', checked ' + status.checked_at + (status.stale ? ', STALE' : '') + ', boards failing on the server ' + status.failing_boards.length;
  });

  await step('받은 소식에 공지', async () => {
    let list = await inbox();
    let subscribed = '';
    if (!list.rows) {
      // A clean profile subscribes to no board: one, as the person picks it in 설정 › 서강대학교 공지 (no request).
      const sources = (await ipc('archive_sources')).filter((source) => source.family !== 'cybercampus');
      const board = sources.find((source) => /학사/.test(source.name)) ?? sources[0];
      if (!board) throw new Error('No board in the catalog');
      await ipc('archive_subscribe', { id: board.id, subscribed: true });
      subscribed = 'subscribed to ' + board.name + ' (' + sources.length + ' boards in the catalog); ';
      list = await inbox();
    }
    await settle();
    shot('inbox');
    if (!list.rows) throw new Error(subscribed + 'no notice in 받은 소식: ' + list.status);
    return subscribed + list.rows + ' row(s) on the page, "' + list.status + '"';
  });

  await endChecks();
}

async function liveNotice() {
  await step('앱', () => liveOpen());
  const seen = {};
  await step('첨부가 있는 공지 고르기 (이 기기의 자료만)', async () => {
    await inbox();
    const ids = await evaluate(() => [...document.querySelectorAll('ul.notice-list button.notice-open')].map((button) => Number(button.id.replace('notice-', ''))));
    let looked = 0;
    for (const id of ids.slice(0, 40)) {
      const detail = await ipc('archive_document', { id });
      looked += 1;
      const attachment = (detail.resources ?? []).find((resource) => resource.kind === 'attachment');
      if (attachment) {
        Object.assign(seen, { id, resources: detail.resources.length, summaryOnly: detail.summary_only });
        return 'notice ' + id + ' of ' + ids.length + ' listed (' + looked + ' looked at): ' + detail.resources.length + ' resource(s) known from the feed, '
          + (detail.summary_only ? 'its summary only' : 'its body kept');
      }
    }
    seen.id = ids[0];
    return 'no listed notice names an attachment before it is opened (' + looked + ' looked at): the first one, ' + ids[0];
  });

  await step('공지 열기: 본문을 학교 사이트에서', async () => {
    const started = Date.now();
    await tap('#notice-' + seen.id, '', { exact: false });
    await find('.archive-reader', '', { exact: false, timeout: 15000 });
    const body = await waitFor(() => evaluate(() => {
      const reader = document.querySelector('.archive-reader');
      if (!reader) return null;
      if (reader.querySelector('.reader-body')) return { ok: true };
      const error = reader.querySelector('.reader-summary .archive-error');
      if (error) return { ok: false, error: error.textContent.trim() };
      if (reader.querySelector('.reader-plain[role=status]')) return { ok: true, unsupported: true };
      return null;
    }), 90000, 'The body did not arrive within 90 s');
    const took = ((Date.now() - started) / 1000).toFixed(1);
    if (!body.ok) throw new Error('본문: ' + body.error);
    const files = await waitFor(() => evaluate(() => {
      const reader = document.querySelector('.archive-reader');
      if (reader.querySelector('.reader-resources .loading')) return null;
      return { rows: reader.querySelectorAll('.reader-resources .resource-row').length, error: reader.querySelector('.reader-resources > .archive-error')?.textContent.trim() ?? null };
    }), 120000, 'The images and attachments were still downloading after two minutes');
    const detail = await ipc('archive_document', { id: seen.id });
    const kinds = (kind, status) => detail.resources.filter((resource) => resource.kind === kind && (!status || resource.status === status)).length;
    const attachment = detail.resources.find((resource) => resource.kind === 'attachment' && resource.status === 'downloaded');
    seen.file = attachment ? attachment.filename || '첨부 자료' : null;
    seen.files = detail.resources;
    await settle();
    shot('reader');
    return (body.unsupported ? 'body unsupported (kept as 본문 미지원)' : 'body in ' + took + ' s') + '; resources ' + detail.resources.length + ': attachments '
      + kinds('attachment', 'downloaded') + '/' + kinds('attachment') + ' downloaded, images ' + kinds('image', 'downloaded') + '/' + kinds('image') + ' downloaded'
      + (files.error ? '; ' + files.error : '') + (attachment ? '; ' + (attachment.mime ?? '?') + ', ' + attachment.bytes + ' B' : '');
  });

  await step('첨부 열기: 앱 고르기 (고르지 않고 뒤로)', async () => {
    if (!seen.file) throw new Error('No downloaded attachment to open');
    await tap('button', seen.file + ' 열기');
    const front = await otherApp('The chooser');
    const copies = quiet('run-as ' + packageName + ' ls cache/rhythm-files/view').split(/\s+/).filter(Boolean).length;
    await sleep(1500);
    const presses = await backToApp(front);
    await sleep(500);
    const note = await evaluate(() => [...document.querySelectorAll('.reader-resources [role=alert]')].map((e) => e.textContent.trim()).join(' | '));
    return front + ' came up over the app (no app picked), ' + copies + ' view copy in rhythm-files/view, back in ' + presses + ' press(es)' + (note ? '; the page says ' + note : '');
  }, { soft: true });

  await step('첨부 저장: 문서 만들기 창 (저장하지 않고 닫음)', async () => {
    if (!seen.file) throw new Error('No downloaded attachment to save');
    await tap('button', seen.file + ' 저장');
    const front = await otherApp('The document picker');
    await sleep(1500);
    const presses = await backToApp(front);
    const note = await waitText('.reader-resources', '저장하지 않았습니다', 10000).then(() => '저장할 곳을 고르지 않아 저장하지 않았습니다.').catch((error) => error.message);
    const left = quiet('run-as ' + packageName + ' ls cache/rhythm-files/export').split(/\s+/).filter(Boolean).length;
    return front + ' (the picker\'s create) came up, closed with back (' + presses + ' press); the page: ' + note + '; ' + left + ' file(s) left in rhythm-files/export';
  }, { soft: true });

  await step('학교 원문 열기: 브라우저 (뒤로)', async () => {
    await tap('button', '학교 원문 열기 ↗');
    const front = await otherApp('The browser');
    await sleep(4000);
    const presses = await backToApp(front);
    return front + ' opened the original link; back to the app in ' + presses + ' press(es)';
  }, { soft: true });

  await step('다시 읽기: 본문은 이 기기에서', async () => {
    const detail = await ipc('archive_document', { id: seen.id });
    if (detail.summary_only) throw new Error('The body is not kept');
    return 'the body kept (no summary only); ' + detail.resources.filter((resource) => resource.status === 'downloaded').length + ' of ' + detail.resources.length + ' resource(s) downloaded';
  });

  await endChecks();
}

async function liveStudium() {
  await step('앱', () => liveOpen());
  const seen = {};
  await step('열람실 켜기 → 확인할 열람실 하나', async () => {
    await openSettings('확장 기능');
    const said = await setSwitch('열람실 사용 설정', true);
    await openScreen('열람실');
    await find('button', '지금 확인', { timeout: 15000 });
    const snapshot = await ipc('studium_snapshot');
    let picked = snapshot.preferences.room_ids ?? [];
    if (!picked.length) {
      const room = snapshot.rooms[0];
      await tap('input[type=checkbox]', room.label, { exact: false, within: '.targets' });
      await tap('button', '선택 저장');
      await waitFor(async () => ((await ipc('studium_snapshot')).preferences.room_ids ?? []).length, 8000, '선택 저장 kept nothing');
      picked = [room.id];
    }
    seen.rooms = picked;
    return said + '; ' + snapshot.rooms.length + ' rooms in the catalog, checking ' + picked.length + ' (' + picked.join(', ') + ')';
  });

  await step('지금 확인 한 번 (native-tls, OpenSSL)', async () => {
    const started = Date.now();
    await tap('button', '지금 확인');
    const ended = ['ready', 'count_only', 'failed', 'cancelled'];
    const snapshot = await waitFor(async () => {
      const now = await ipc('studium_snapshot');
      const mine = now.results.filter((result) => seen.rooms.includes(result.room_id));
      return !now.running && mine.length === seen.rooms.length && mine.every((result) => ended.includes(result.status)) ? now : null;
    }, 120000, 'The check did not end within two minutes', 500);
    const took = ((Date.now() - started) / 1000).toFixed(1);
    const states = snapshot.results.filter((result) => seen.rooms.includes(result.room_id)).map((result) => result.room_id + ' ' + result.status
      + (result.result?.layout ? ' with a layout of ' + result.result.layout.points.length + ' seats' : result.result ? ' without a layout' : '') + (result.error ? ' (' + result.error + ')' : ''));
    if (!snapshot.results.some((result) => result.result)) throw new Error('No room answered: ' + states.join('; '));
    await settle();
    shot('studium-checked');
    return 'ended in ' + took + ' s: ' + states.join('; ');
  });

  await step('좌석 배치도: 손가락으로 밀기와 확대', async () => {
    await tap('button', '좌석 배치도 열기');
    const box = await find('.map-viewport', '', { exact: false, timeout: 8000 });
    const scroll = () => evaluate(() => {
      const viewport = document.querySelector('.map-viewport');
      const svg = viewport.querySelector('svg');
      return { left: viewport.scrollLeft, top: viewport.scrollTop, width: viewport.scrollWidth, height: viewport.scrollHeight, client: viewport.clientWidth, clientHeight: viewport.clientHeight, svg: svg.getBoundingClientRect().width, zoom: document.querySelector('.map-controls output')?.textContent.trim() };
    });
    const swipe = async () => {
      const now = await evaluate(locate, '.map-viewport', '', false, null, 0);
      const from = toScreen({ x: now.left + now.width * 0.75, y: now.top + now.height * 0.7 }, view);
      const to = toScreen({ x: now.left + now.width * 0.25, y: now.top + now.height * 0.3 }, view);
      shell('input swipe ' + from.x + ' ' + from.y + ' ' + to.x + ' ' + to.y + ' 500');
      await sleep(900);
    };
    const first = await scroll();
    await swipe();
    const moved = await scroll();
    await tap('button', '배치도 확대');
    await tap('button', '배치도 확대');
    await sleep(500);
    const zoomed = await scroll();
    await swipe();
    const after = await scroll();
    await settle();
    shot('studium-map');
    const said = 'viewport ' + box.width.toFixed(0) + '×' + box.height.toFixed(0) + ' CSS px; map ' + first.width + '×' + first.height + ' at ' + first.zoom
      + ', a swipe moved it ' + first.left + ',' + first.top + ' → ' + moved.left + ',' + moved.top + '; 배치도 확대 twice: ' + zoomed.zoom + ', map ' + zoomed.width + '×' + zoomed.height
      + ', a swipe ' + zoomed.left + ',' + zoomed.top + ' → ' + after.left + ',' + after.top;
    const scrolled = (a, b) => a.left !== b.left || a.top !== b.top;
    if (!scrolled(zoomed, after)) throw new Error('A swipe did not move the zoomed map: ' + said);
    if (!(zoomed.svg > first.svg)) throw new Error('배치도 확대 did not enlarge the map: ' + said);
    return said;
  });

  await endChecks();
}

// The login file (--login-file: a file outside the repository with the lines the live test reads, docs/agents/archive.md),
// read here only: never printed, never in an argument, left out of what the run writes.
export function readLogin(text) {
  const unquote = (value) => {
    const bare = value.replace(/\r$/, '');
    for (const quote of ['"', "'"]) if (bare.length >= 2 && bare.startsWith(quote) && bare.endsWith(quote)) return bare.slice(1, -1);
    return bare;
  };
  let id = null;
  let password = null;
  for (const line of text.split('\n')) {
    if (line.startsWith('RHYTHM_CYBERCAMPUS_ID=')) id = unquote(line.slice('RHYTHM_CYBERCAMPUS_ID='.length).trim());
    else if (line.startsWith('RHYTHM_CYBERCAMPUS_PASSWORD=')) password = unquote(line.slice('RHYTHM_CYBERCAMPUS_PASSWORD='.length));
  }
  if (!id || !password) throw new Error('The login file lacks one of its two lines; nothing sent');
  return { id, password };
}

// --part campus: one login from --login-file, one refresh (its courses' notices and tasks, as 새로고침 does), counts
// only, then the saved login removed. The pane and the task list are never photographed or read.
async function liveCampus() {
  await step('앱', () => liveOpen());
  privateScreen = true;
  await step('사이버캠퍼스 켜기', async () => {
    await openSettings('확장 기능');
    const said = await setSwitch('사이버캠퍼스 사용 설정', true);
    if ((await ipc('cybercampus_status')).id) throw new Error('A login is saved already');
    return said + '; no login saved before';
  });
  let saved = false;
  try {
    await step('로그인 한 번 (--login-file에서, 저장소로)', async () => {
      const { id, password } = readLogin(readFileSync(options.loginFile, 'utf8'));
      secrets.push(id, password);
      const started = Date.now();
      const status = await ipc('cybercampus_save_login', { id, password });
      saved = Boolean(status.id);
      if (!saved) throw new Error('No login saved' + (status.rejected ? ': eClass refused it' : ''));
      return 'eClass took the login in ' + ((Date.now() - started) / 1000).toFixed(1) + ' s; ' + status.courses.length + ' course(s) of this term; '
        + keyringCount(CYBERCAMPUS_SERVICE) + ' entry under the Cybercampus service in the Keystore-backed store';
    });
    await step('과제 가져오기 한 번 (새로고침)', async () => {
      const source = (await ipc('archive_sources')).find((entry) => entry.family === 'cybercampus');
      if (!source) throw new Error('No Cybercampus source');
      if (!source.subscribed) await ipc('archive_subscribe', { id: source.id, subscribed: true });
      const started = Date.now();
      await ipc('archive_start', { sourceIds: [source.id], mode: 'refresh' });
      await waitFor(async () => !(await ipc('archive_status')).running, 15 * 60000, 'The refresh did not end within 15 minutes', 2000);
      const tasks = await ipc('cybercampus_tasks');
      const status = await ipc('cybercampus_status');
      return 'one refresh in ' + Math.round((Date.now() - started) / 1000) + ' s; ' + tasks.length + ' task(s) and deadline(s), ' + status.courses.length + ' course(s)' + (status.rejected ? '; the login was refused' : '');
    });
  } finally {
    if (saved || keyringCount(CYBERCAMPUS_SERVICE)) {
      await step('로그아웃: 저장된 로그인 지우기', async () => {
        const status = await ipc('cybercampus_forget_login');
        const left = keyringCount(CYBERCAMPUS_SERVICE);
        if (status.id || left) throw new Error('The login stayed: ' + left + ' entry');
        return 'no login saved, 0 entries under the Cybercampus service';
      });
    }
  }
  await endChecks();
}

// ---- The phone's own checks (Z8, DECISIONS U39) ----
//
// What only a phone shows, each part phone-safe (no setting of the phone changed, no other app touched, no screenshot
// of anything but the app) and within the requests U39 approves. 'cards' (after 'feed'): 나를 위한 소식 on and its
// cards swiped with adb's input swipe, the system's own touch path: right and left past the threshold, released just
// before and just after it, the same side again (it cancels), a vertical slide (the page scrolls), a slide from the
// side guard and one from the screen's very edge. 'picker': 데이터 및 정보's 백업 파일 저장 through the phone's own
// document picker, the file picked again with 백업 파일 선택 and inspected (not restored), then that one file removed.
// 'campus-watch': one eClass login from --login-file, then three imports watched second by second over IPC
// (archive_status) and on the screen, as kinds only (no course names): 가져오기 in the first run's summary on a fresh
// profile, 설정 › 사이버캠퍼스's 새로고침, and 새로고침 again with the app sent home for 30 seconds. 'reads' (after
// 'campus-watch', with its login): X6's reads once each from their screens (과제·마감's 알림 and 강좌 자료's 강의자료
// and 강의계획서, 설정 › 학기's 사이버캠퍼스에서 시간 읽기 up to 표에 넣기 and 시간표 저장), counts and forms only; then
// the Keystore-backed login across a force-stop, and the login removed. 'reminder': the notification permission's
// dialog answered Allow, a made-up plan whose first block's reminder comes within minutes, the app sent home, the
// reminder posted at its minute and a tap on it in the shade (never photographed) opens 오늘 at the block. 'numbers':
// cold starts (am start -W) and the time to 오늘, the database's size and the app's memory.

// The default network as dumpsys connectivity tells it: its transport and whether it has IPv4 and IPv6 (and a NAT64
// prefix), never a name or an address. A per-app VPN (Tailscale's) is not the app's default network.
export function networkKind(dumpsys) {
  const id = /^\s*Active default network: (\d+)/m.exec(dumpsys)?.[1];
  if (!id) return null;
  const agent = dumpsys.split('\n').find((line) => line.includes('NetworkAgentInfo{network{' + id + '}'));
  if (!agent) return { transport: 'unknown', ipv4: false, ipv6: false, nat64: false };
  const base = /LinkAddresses: \[([^\]]*)\]/.exec(agent)?.[1] ?? '';
  const addresses = base.split(',').map((address) => address.trim()).filter(Boolean);
  return {
    transport: /Transports: ([A-Z_|]+)/.exec(agent)?.[1] ?? 'unknown',
    ipv4: addresses.some((address) => /^\d+\.\d+\.\d+\.\d+\//.test(address)),
    ipv6: addresses.some((address) => address.includes(':') && !/^fe80:/i.test(address)),
    nat64: /Nat64Prefix: \S+\/96/.test(agent),
  };
}
const networkNow = () => {
  const kind = networkKind(quiet('dumpsys connectivity'));
  return kind ? kind.transport + (kind.ipv4 ? ' IPv4' : '') + (kind.ipv6 ? ' IPv6' : '') + (kind.nat64 ? ' NAT64' : '') : 'no default network';
};

// A Cybercampus status line as its kind: a course's step keeps only its n/m, course names and quoted titles go.
export function campusKind(message, names = []) {
  let text = String(message ?? '').replace(/\s+/g, ' ').trim();
  const course = /^(.+) 강좌를 확인하고 있습니다\. \((\d+)\/(\d+)\)$/.exec(text);
  if (course) return '강좌 확인 (' + course[2] + '/' + course[3] + ')';
  for (const name of [...names].sort((a, b) => b.length - a.length)) if (name && name.length >= 2) text = text.split(name).join('‹강좌›');
  return text.replace(/‘[^’]*’/g, '‘…’');
}

// The phases of a watched import: when each kind first showed, from the press (seconds).
export function importPhases(timeline) {
  const phases = [];
  for (const sample of timeline) {
    if (!phases.length || phases.at(-1).kind !== sample.kind) phases.push({ at: sample.t, kind: sample.kind });
  }
  return phases;
}

// The app process's CPU time (utime + stime, in clock ticks) from /proc, through run-as (the same uid).
function cpuTicks(pid) {
  const stat = quiet('run-as ' + packageName + ' cat /proc/' + pid + '/stat');
  const fields = stat.slice(stat.lastIndexOf(')') + 2).split(' ');
  const ticks = Number(fields[11]) + Number(fields[12]);
  return Number.isFinite(ticks) ? ticks : null;
}

let courseNames = [];
async function learnCourses() {
  if (courseNames.length) return;
  const names = (await ipc('cybercampus_status')).courses.map((course) => course.name).filter(Boolean);
  if (!names.length) return;
  courseNames = names;
  // Never in what the run writes (results.json, logcat.txt, console.json).
  secrets.push(...names);
}

// What the screen says about a running import: the collect bar's line, the pane's feedback line and the first run's
// summary row (where each is shown), as kinds.
const importScreen = () => evaluate(() => {
  const read = (selector) => document.querySelector(selector)?.textContent.replace(/\s+/g, ' ').trim() ?? null;
  const setup = [...document.querySelectorAll('.setup-flow .settings-row')].find((row) => row.textContent.includes('사이버캠퍼스 가져오기'));
  return {
    bar: read('.collect-status'),
    line: read('.archive-feedback'),
    setup: setup ? (setup.querySelector('[role=status]')?.textContent.replace(/\s+/g, ' ').trim() ?? '') : null,
    setupButton: setup ? (setup.querySelector('button.button')?.disabled ? 'disabled' : 'enabled') : null,
  };
});

// Presses an import's button and follows the job once a second until it ends: archive_status and the screen, as
// kinds, into <name>-timeline.json. With away, the app goes home once the courses' step has begun and comes back
// after away ms; nothing asks the page while it is behind (an answer would need the process awake), and its CPU
// time is read from /proc instead.
async function watchImport(name, press, { away = 0 } = {}) {
  const timeline = [];
  const kinds = (screen) => Object.fromEntries(Object.entries(screen).map(([key, value]) => [key, value === null ? null : campusKind(value, courseNames)]));
  let pid = Number(quiet('pidof ' + packageName));
  let wentAway = null;
  let sawRunning = false;
  let slowest = 0;
  const started = Date.now();
  await press();
  for (;;) {
    const asked = Date.now();
    const [status, screen] = await Promise.all([ipc('archive_status'), importScreen()]);
    slowest = Math.max(slowest, Date.now() - asked);
    if (status.running) {
      sawRunning = true;
      if (/\(\d+\/\d+\)/.test(status.message)) await learnCourses();
    }
    timeline.push({ t: Math.round((asked - started) / 100) / 10, running: status.running, kind: campusKind(status.message, courseNames), mode: status.mode, ...kinds(screen) });
    if (sawRunning && !status.running) break;
    if (!sawRunning && Date.now() - started > 15000) throw new Error('The import did not start within 15 s: ' + campusKind(status.message, courseNames));
    if (Date.now() - started > 20 * 60000) throw new Error('The import did not end within 20 minutes');
    if (away && !wentAway && status.running && (/\(\d+\/\d+\)/.test(status.message) || Date.now() - started > 8000)) {
      const before = { at: Math.round((Date.now() - started) / 1000), kind: campusKind(status.message, courseNames), ticks: cpuTicks(pid), pid };
      shell('input keyevent KEYCODE_HOME');
      const samples = [];
      const back = Date.now() + away;
      while (Date.now() < back) {
        await sleep(5000);
        samples.push({ t: Math.round((Date.now() - started) / 1000), ticks: cpuTicks(pid), front: frontPackage() === packageName });
      }
      shell('am start ' + forUser() + '-n ' + packageName + '/' + ACTIVITY);
      await waitFor(() => frontPackage() === packageName, 15000, 'The app did not come back to the front');
      const now = Number(quiet('pidof ' + packageName));
      if (now !== pid) {
        // Android ended the process while it was behind: the job ended with it.
        pids.add(now);
        pid = now;
        await attachRunning();
      } else if (!cdp || cdp.closed) {
        await attachRunning();
      }
      const after = await ipc('archive_status');
      wentAway = { ...before, samples, back: Math.round((Date.now() - started) / 1000), kindBack: campusKind(after.message, courseNames), runningBack: after.running, samePid: now === before.pid };
      continue;
    }
    await sleep(1000);
  }
  const seconds = Math.round((Date.now() - started) / 100) / 10;
  writeFileSync(join(out, name + '-timeline.json'), redact(JSON.stringify({ seconds, away: wentAway, timeline }, null, 2), secrets) + '\n');
  return { seconds, timeline, phases: importPhases(timeline), away: wentAway, slowest, last: timeline.at(-1) };
}

// The Cybercampus source's numbers after an import (its counters, the tasks and courses), never a name.
async function campusNumbers() {
  const source = (await ipc('archive_sources')).find((entry) => entry.family === 'cybercampus');
  const counters = Object.entries(source ?? {}).filter(([, value]) => typeof value === 'number').map(([key, value]) => key + ' ' + value).join(', ');
  const tasks = await ipc('cybercampus_tasks');
  const status = await ipc('cybercampus_status');
  return 'source ' + (source?.status ?? '?') + (source?.last_error ? ' (last error: ' + campusKind(source.last_error, courseNames) + ')' : '') + '; ' + counters
    + '; ' + tasks.length + ' task(s) and deadline(s), ' + status.courses.length + ' course(s)' + (status.rejected ? '; the login was refused' : '');
}

const phasesText = (watched) => watched.phases.map((phase) => phase.at.toFixed(1) + ' s ' + phase.kind).join(' → ');

// --part campus-watch (on a fresh profile, first in its run): one login from --login-file, then the three imports.
// The login stays for 'reads' when that part follows; otherwise, and whenever a step fails, it is removed here.
async function liveCampusWatch() {
  await step('앱과 휴대폰의 망', async () => {
    const started = await launch();
    await find('button', '건너뛰기', { timeout: 60000 });
    return 'pid ' + started.pid + ', am start ' + started.totalTime + ' ms, the first run; default network ' + networkNow();
  });
  privateScreen = true;
  let saved = false;
  try {
    await step('첫 실행: 시작 → 기능(사이버캠퍼스 켬) → 사이버캠퍼스 단계', async () => {
      await tap('button', '다음');
      await waitText('#setup-title', '사용할 기능 고르기', 10000);
      const said = await setSwitch('사이버캠퍼스 사용 설정', true);
      await tap('button', '다음');
      await waitText('#setup-title', '사이버캠퍼스 연결', 10000);
      return said + '; on the 사이버캠퍼스 step';
    });

    await step('로그인 한 번 (--login-file에서, 저장소로)', async () => {
      const { id, password } = readLogin(readFileSync(options.loginFile, 'utf8'));
      secrets.push(id, password);
      const before = keyringCount(CYBERCAMPUS_SERVICE);
      const started = Date.now();
      const status = await ipc('cybercampus_save_login', { id, password });
      saved = Boolean(status.id);
      if (!saved) throw new Error('No login saved' + (status.rejected ? ': eClass refused it' : ''));
      return 'eClass took the login in ' + ((Date.now() - started) / 1000).toFixed(1) + ' s; ' + keyringCount(CYBERCAMPUS_SERVICE)
        + ' entry under the Cybercampus service in the Keystore-backed store (' + before + ' before)';
    });

    await step('구독 → 요약 단계 (준비가 끝났습니다)', async () => {
      const source = (await ipc('archive_sources')).find((entry) => entry.family === 'cybercampus');
      if (!source) throw new Error('No Cybercampus source');
      if (!source.subscribed) await ipc('archive_subscribe', { id: source.id, subscribed: true });
      await tap('button', '다음');
      await waitText('#setup-title', '준비가 끝났습니다', 10000);
      await find('button', '가져오기', { within: '.setup-flow', timeout: 10000 });
      return 'subscribed; the summary has its 사이버캠퍼스 가져오기 row';
    });

    let watched = null;
    await step('가져오기 1: 첫 실행 요약의 가져오기 (처음) → 끝날 때까지 1초마다', async () => {
      watched = await watchImport('import-1', () => tap('button', '가져오기', { within: '.setup-flow' }));
      const rows = [...new Set(watched.timeline.map((sample) => sample.setup))];
      const after = await importScreen();
      return 'ended in ' + watched.seconds + ' s: ' + phasesText(watched) + '. The summary row said ' + rows.map((row) => '"' + row + '"').join(' → ')
        + ' and still says "' + campusKind(after.setup, courseNames) + '" with its button ' + after.setupButton + '; slowest archive_status answer '
        + watched.slowest + ' ms; ' + (await campusNumbers());
    });

    await step('시작하기 → 오늘', async () => {
      await tap('button', '시작하기');
      await waitText('main h1', '오늘', 15000);
      return 'on 오늘';
    });

    await step('가져오기 2: 설정 › 사이버캠퍼스 › 새로고침 (그사이 알림 읽기는 요청 없이 거절)', async () => {
      await openSettings('사이버캠퍼스');
      let refused = null;
      watched = await watchImport('import-2', async () => {
        await tap('button', '새로고침', { within: '.collect-bar' });
        await waitFor(async () => (await ipc('archive_status')).running, 10000, 'The import did not start');
        const asked = Date.now();
        try {
          await ipc('cybercampus_notifications');
          refused = 'ANSWERED (a read ran beside the sync)';
        } catch (error) {
          refused = 'refused in ' + (Date.now() - asked) + ' ms: "' + campusKind(String(error.message).replace(/^cybercampus_notifications: /, '').replace(/^"|"$/g, ''), courseNames) + '"';
        }
      });
      const bars = [...new Set(watched.timeline.map((sample) => sample.bar))];
      const lines = [...new Set(watched.timeline.map((sample) => sample.line))];
      return 'ended in ' + watched.seconds + ' s: ' + phasesText(watched) + '. The bar said ' + bars.map((bar) => '"' + bar + '"').join(' → ')
        + '; the line under it ' + lines.map((line) => '"' + line + '"').join(' → ') + '; 알림 read during it: ' + refused + '; ' + (await campusNumbers());
    });

    await step('가져오기 3: 새로고침 → 홈 30초 → 앱으로', async () => {
      watched = await watchImport('import-3', () => tap('button', '새로고침', { within: '.collect-bar' }), { away: 30000 });
      const away = watched.away;
      if (!away) return 'ended in ' + watched.seconds + ' s before the app could be sent home: ' + phasesText(watched);
      const ticks = [away.ticks, ...away.samples.map((sample) => sample.ticks)];
      return 'home at ' + away.at + ' s during "' + away.kind + '", CPU ticks every 5 s behind: ' + ticks.join(' → ')
        + '; back at ' + away.back + ' s (' + (away.samePid ? 'the same process' : 'a NEW process') + ') with "' + away.kindBack + '"' + (away.runningBack ? ', still running' : ', ended')
        + '; ended in ' + watched.seconds + ' s: ' + phasesText(watched) + '; ' + (await campusNumbers());
    });
  } catch (error) {
    if (saved || keyringCount(CYBERCAMPUS_SERVICE)) await forgetLogin();
    throw error;
  }
  if (!options.parts.includes('reads')) await forgetLogin();
  privateScreen = false;
  await endChecks();
}

async function forgetLogin() {
  await step('로그아웃: 저장된 로그인 지우기', async () => {
    const status = await ipc('cybercampus_forget_login');
    const left = keyringCount(CYBERCAMPUS_SERVICE);
    if (status.id || left) throw new Error('The login stayed: ' + left + ' entry');
    return 'no login saved, 0 entries under the Cybercampus service';
  });
}

// --part reads (after campus-watch, with its login): X6's reads once each from their screens, counts and forms only,
// then the Keystore-backed login across a force-stop, then the login removed.
const ECLASS_VIEWS = '[aria-label="사이버캠퍼스 보기"]';
const masked = (value) => String(value ?? '').replace(/\d/g, '9');

async function liveReads() {
  await step('앱', () => liveOpen());
  privateScreen = true;
  try {
    await step('저장된 로그인 (campus-watch의 것)', async () => {
      const status = await ipc('cybercampus_status');
      if (!status.id) throw new Error('No saved login: --part campus-watch first, in the same run');
      await learnCourses();
      return status.courses.length + ' course(s) stored, login not refused: ' + !status.rejected;
    });

    await step('과제·마감 › 알림 (사이버캠퍼스에서 한 번)', async () => {
      await openScreen('과제·마감');
      const started = Date.now();
      await tap('button', '알림', { within: ECLASS_VIEWS });
      const shown = await waitFor(() => evaluate(() => {
        const root = document.querySelector('.eclass-alerts');
        if (!root || root.querySelector('.loading')) return null;
        const rows = [...root.querySelectorAll('ul[aria-label="사이버캠퍼스 알림"] .alert-row')];
        const error = root.querySelector('.archive-error')?.textContent.trim() ?? null;
        const empty = Boolean(root.querySelector('.empty-state'));
        if (!rows.length && !error && !empty) return null;
        const count = (values) => values.reduce((all, value) => ({ ...all, [value]: (all[value] ?? 0) + 1 }), {});
        return {
          rows: rows.length, unread: rows.filter((row) => row.classList.contains('unread')).length,
          kinds: count(rows.map((row) => row.querySelector('.task-label')?.textContent.trim() ?? '(없음)')),
          leads: count(rows.map((row) => row.querySelector('.alert-lead')?.textContent.trim() ?? '')),
          times: rows.map((row) => row.querySelectorAll('.notice-meta > span')[1]?.textContent.trim() ?? ''),
          error, empty,
        };
      }), 60000, 'The 알림 list did not load');
      if (shown.error) throw new Error('알림: ' + campusKind(shown.error, courseNames));
      const forms = [...new Set(shown.times.map(masked))];
      return 'shown in ' + ((Date.now() - started) / 1000).toFixed(1) + ' s: ' + shown.rows + ' row(s), ' + shown.unread + ' unread; labels '
        + JSON.stringify(shown.kinds) + '; leads ' + JSON.stringify(shown.leads) + '; time forms ' + JSON.stringify(forms) + (shown.empty ? '; the empty state' : '');
    });

    await step('강좌 자료 › 강의자료 (첫 강좌, 한 번)', async () => {
      const started = Date.now();
      await tap('button', '강좌 자료', { within: ECLASS_VIEWS });
      const shown = await waitFor(() => evaluate(() => {
        const root = document.querySelector('.cybercampus-tasks');
        if (!root || root.querySelector('.loading')) return null;
        const posts = root.querySelectorAll('li.material');
        const none = [...root.querySelectorAll('.muted')].some((e) => e.textContent.includes('강의자료가 없습니다'));
        const error = root.querySelector('.archive-error')?.textContent.trim() ?? null;
        if (!posts.length && !none && !error) return null;
        return {
          courses: root.querySelectorAll('#eclass-course option').length, weeks: root.querySelectorAll('section.material-week').length, posts: posts.length,
          files: root.querySelectorAll('ul.material-files > li').length, withoutFiles: [...posts].filter((post) => !post.querySelector('ul.material-files')).length,
          sizes: [...root.querySelectorAll('ul.material-files .material-file .notice-meta')].map((e) => e.textContent.trim()),
          none, error,
        };
      }), 60000, '강의자료 did not load');
      if (shown.error) throw new Error('강의자료: ' + campusKind(shown.error, courseNames));
      return 'shown in ' + ((Date.now() - started) / 1000).toFixed(1) + ' s for the first of ' + shown.courses + ' course(s): ' + shown.weeks + ' week(s), '
        + shown.posts + ' post(s), ' + shown.files + ' file(s), ' + shown.withoutFiles + ' post(s) without a file; size forms '
        + JSON.stringify([...new Set(shown.sizes.map((size) => size.replace(/[\d.,]+/g, '9')))]) + (shown.none ? '; none posted' : '');
    });

    await step('강좌 자료 › 강의계획서 (같은 강좌, 한 번)', async () => {
      const started = Date.now();
      await tap('button', '강의계획서', { within: '[aria-label="강좌 자료 보기"]' });
      const shown = await waitFor(() => evaluate(() => {
        const root = document.querySelector('.cybercampus-tasks');
        if (!root || root.querySelector('.loading')) return null;
        const facts = root.querySelector('.syllabus-facts');
        const missing = [...root.querySelectorAll('.muted')].some((e) => e.textContent.includes('강의계획서가 사이버캠퍼스에 아직 없습니다'));
        const error = root.querySelector('.archive-error')?.textContent.trim() ?? null;
        if (!facts && !missing && !error) return null;
        const terms = facts ? [...facts.querySelectorAll('dt')].map((e) => e.textContent.trim()) : [];
        return { terms, file: Boolean(root.querySelector('.syllabus-file')), page: Boolean(root.querySelector('details.syllabus-page')), missing, error };
      }), 60000, '강의계획서 did not load');
      if (shown.error) throw new Error('강의계획서: ' + campusKind(shown.error, courseNames));
      return 'shown in ' + ((Date.now() - started) / 1000).toFixed(1) + ' s: ' + (shown.missing ? 'no plan on eClass' : 'facts ' + JSON.stringify(shown.terms)
        + ', plan file ' + (shown.file ? 'offered (not saved)' : 'none') + ', the page\'s text ' + (shown.page ? 'shown' : 'none'));
    });

    await step('설정 › 학기 › 사이버캠퍼스에서 시간 읽기 → 미리 보기 → 표에 넣기 → 시간표 저장', async () => {
      await openSettings('확장 기능');
      const said = [await setSwitch('계획 사용 설정', true), await setSwitch('학기 사용 설정', true)];
      const day = (offset) => new Date(deviceNow() + offset * 86400000).toISOString().slice(0, 10);
      if (!(await ipc('planner_list_terms')).length) await ipc('planner_create_term', { term: { title: 'Z8 확인용 학기', start_date: day(-60), end_date: day(40) } });
      await openSettings('학기');
      const started = Date.now();
      await tap('button', '사이버캠퍼스에서 시간 읽기');
      const shown = await waitFor(() => evaluate(() => {
        const panel = document.getElementById('timetable-eclass-panel');
        if (!panel || panel.querySelector('.loading')) return null;
        const error = panel.querySelector('.archive-error')?.textContent.trim() ?? null;
        const read = panel.querySelector('.footnote')?.textContent.trim() ?? null;
        if (!error && !read) return null;
        const add = [...panel.querySelectorAll('ul[aria-label="넣을 수업"] li')];
        const skip = [...panel.querySelectorAll('ul[aria-label="넣지 않는 강좌"] li')];
        return {
          error, read, zone: Boolean(panel.querySelector('.ai-caution')),
          add: add.length, meets: add.map((row) => row.querySelector('.notice-meta span')?.textContent.trim() ?? ''),
          rooms: add.filter((row) => row.querySelectorAll('.notice-meta span').length > 1).length,
          skip: skip.map((row) => row.querySelector('.notice-meta span')?.textContent.trim() ?? ''),
          button: document.getElementById('timetable-eclass-add')?.textContent.trim() ?? null,
        };
      }), 90000, 'The lecture times did not load');
      if (shown.error) throw new Error('시간 읽기: ' + campusKind(shown.error, courseNames));
      const courses = /강좌 (\d+)개를 읽었습니다/.exec(shown.read)?.[1] ?? '?';
      let saved = 'nothing to put in';
      if (shown.button) {
        await tap('#timetable-eclass-add', shown.button);
        await waitFor(async () => /표에 넣었습니다/.test(await text('#semester-timetable')), 10000, 'The rows did not join the table');
        await tap('#timetable-save', '시간표 저장');
        saved = await waitFor(async () => {
          const now = await text('#semester-timetable .archive-feedback');
          return /저장/.test(now) && !/표에 넣었습니다/.test(now) ? now : null;
        }, 20000, 'No saved status after 시간표 저장');
      }
      return said.join(', ') + '; read in ' + ((Date.now() - started) / 1000).toFixed(1) + ' s: ' + courses + ' course(s), ' + shown.add + ' to put in (forms '
        + JSON.stringify([...new Set(shown.meets.map(masked))]) + ', ' + shown.rooms + ' with a room), ' + shown.skip.length + ' left out ('
        + JSON.stringify(shown.skip.map((reason) => campusKind(reason, courseNames))) + ')' + (shown.zone ? ', the time-zone caution' : '') + '; "' + campusKind(saved, courseNames) + '"';
    });

    await step('Keystore: force-stop → 다시 실행 → 로그인이 남음 (요청 없음)', async () => {
      const before = keyringCount(CYBERCAMPUS_SERVICE);
      await stopApp();
      const started = await launch();
      await waitFor(async () => (await text('main h1')).trim() || null, 30000, 'No screen after the launch');
      const status = await ipc('cybercampus_status');
      const after = keyringCount(CYBERCAMPUS_SERVICE);
      if (!status.id || !after) throw new Error('The login did not survive the force-stop: saved ' + Boolean(status.id) + ', ' + after + ' entry');
      const props = quiet('getprop').split('\n').filter((line) => /keystore|strongbox|keymint|security_level/i.test(line) && /^\[ro\./.test(line)).map((line) => line.trim());
      return before + ' entry before, ' + after + ' after; pid ' + started.pid + ', the login is back from the store, eClass not asked; ' + (props.join(' ') || 'no keystore property');
    });
  } finally {
    await forgetLogin();
    privateScreen = false;
  }
  await endChecks();
}

// --part reminder: the permission's dialog answered Allow, a made-up plan's first block reminded within minutes, the
// app sent home, the reminder posted at its minute, and a tap on it in the shade opening 오늘 at the block.
async function liveReminder() {
  await step('앱', () => liveOpen());
  let block = null;
  await step('가짜 계획 (IPC, 요청 없음): 첫 블록의 알림이 몇 분 뒤', async () => {
    for (const id of ['planner', 'proactive']) await ipc('set_extension', { id, enabled: true });
    const now = Math.floor(deviceNow() / 60000) * 60000;
    const five = 5 * 60000;
    const from = Math.floor(now / five) * five;
    const free = Math.ceil((now + 13 * 60000) / five) * five;
    const [today, start, end] = [await localClock(from), await localClock(from), await localClock(free)];
    if (end.day !== today.day) throw new Error('Run the check before 23:30: the plan must start today');
    const { version, ...hours } = await ipc('planner_get_availability');
    hours.rules = [1, 2, 3, 4, 5, 6, 7].map((weekday) => ({ weekday, start_local: '00:00', end_local: '24:00', kind: 'work' }));
    hours.exceptions = [{ date: today.day, kind: 'off', start_local: start.time, end_local: end.time }];
    hours.prefs = { ...hours.prefs, day_start_local: '00:00', day_end_local: '24:00', max_daily_focus_min: 480 };
    await ipc('planner_put_availability', { availability: hours, expectedVersion: version });
    let session = await ipc('planner_start_intake', { intake: { input: {
      title: 'Z8 알림 확인', deliverable: '보고서', due_at: new Date(now + 2 * 86400000).toISOString(), estimated_scope: 'small', current_progress: '시작 전',
    } } });
    session = await ipc('planner_answer_intake', { id: session.id, answers: [{ question_key: 'availability_confirmed', action: 'answer', value: true }], expectedVersion: session.version });
    const approval = await ipc('planner_approve_draft', { id: session.id, expectedVersion: session.version });
    const plan = await ipc('planner_create_plan', { plan: { scope: { goal_id: approval.session.goal_id }, horizon: {
      start: new Date(now).toISOString(), end: new Date(now + 3 * 86400000).toISOString(),
    } } });
    const first = (candidate) => Math.min(...candidate.blocks.map((b) => Date.parse(b.start_at)));
    const earliest = [...plan.candidates].filter((candidate) => candidate.blocks.length).sort((a, b) => first(a) - first(b))[0];
    if (!earliest) throw new Error('The plan has no candidate with blocks');
    const approved = await ipc('planner_approve_candidate', { planId: plan.id, candidateId: earliest.id, availabilityVersion: plan.availability_version });
    block = [...approved.blocks].sort((a, b) => Date.parse(a.start_at) - Date.parse(b.start_at))[0];
    block.reminder = Date.parse(block.start_at) - 10 * 60000;
    if (block.reminder < deviceNow() + 90000) throw new Error('The first block starts at ' + block.start_at + ': its reminder would come too soon');
    const snapshot = await ipc('proactive_snapshot');
    await ipc('proactive_save', { settings: { ...snapshot.settings, notifications_enabled: true, block_reminders: true, quiet_hours: { ...snapshot.settings.quiet_hours, enabled: false } } });
    await reloadPage();
    return 'block at ' + (await localClock(Date.parse(block.start_at))).time + ', its reminder at ' + (await localClock(block.reminder)).time + ' (device time); block reminders on';
  });

  await step('알림 권한 요청 → 시스템 창의 허용', async () => {
    const before = await ipc('notification_authorization');
    await evaluate(() => { window.__permission = window.__TAURI_INTERNALS__.invoke('notification_request_permission'); return true; });
    const allow = await waitFor(() => nodeCentre(nativeUi(), /resource-id="[\w.]+:id\/permission_allow_button"/), 20000, 'The system did not ask for the notification permission');
    const owner = frontPackage();
    shell('input tap ' + allow.x + ' ' + allow.y);
    const result = await evaluate(() => window.__permission);
    if (result.status !== 'authorized') throw new Error('notification_request_permission answered ' + JSON.stringify(result));
    const granted = /android\.permission\.POST_NOTIFICATIONS: granted=true/.test(quiet('dumpsys package ' + packageName));
    if (!granted) throw new Error('POST_NOTIFICATIONS is not granted after Allow');
    return before + ' → ' + (await ipc('notification_authorization')) + ' (the dialog of ' + owner + '), POST_NOTIFICATIONS granted';
  });

  await step('OS가 블록 알림을 정확한 알람으로 쥠', async () => {
    const when = 'origWhen=' + (await localClock(block.reminder)).day + ' ' + (await localClock(block.reminder)).time + ':00';
    const alarm = await waitFor(() => packageAlarms(quiet('dumpsys alarm'), packageName).find((entry) => entry.includes(when)) ?? null, 45000, 'No alarm of the block at ' + when);
    if (!/RTC_WAKEUP/.test(alarm) || !/window=0\b/.test(alarm)) throw new Error('Not an exact wake-up: ' + alarm);
    const held = await ipc('notification_schedule_status');
    await settle();
    shot('today-scheduled');
    return 'RTC_WAKEUP, window=0 at ' + when + '; notification_schedule_status ' + JSON.stringify(held);
  });

  await step('홈으로 → 그 시각에 블록 알림', async () => {
    shell('input keyevent KEYCODE_HOME');
    await until(block.reminder - 5000, 'The block\'s reminder');
    const posted = await waitFor(() => packageNotifications(quiet('dumpsys notification --noredact'), packageName)
      .find((record) => record.includes('곧 시작하는 블록')) ?? null, 120000, 'No block reminder was posted');
    const late = deviceNow() - block.reminder;
    writeFileSync(join(out, 'notification-block.txt'), posted + '\n');
    return 'posted (channel ' + (/channel=(\S+)/.exec(posted)?.[1] ?? '?') + '), seen ' + Math.round(late / 1000) + ' s after its moment; app process '
      + (quiet('pidof ' + packageName) || 'none');
  });

  await step('알림 창을 내려 그 알림 누르기 → 오늘이 그 블록', async () => {
    // The shade shows the person's other notifications: no screenshot, and the dump stays in memory.
    privateScreen = true;
    try {
      const size = /(?:Override|Physical) size: (\d+)x(\d+)/.exec(quiet('wm size'));
      const [width, height] = size ? [Number(size[1]), Number(size[2])] : [1080, 2400];
      shell('input swipe ' + Math.round(width / 2) + ' 3 ' + Math.round(width / 2) + ' ' + Math.round(height * 0.6) + ' 350');
      const node = await waitFor(() => nodeCentre(nativeUi(), /text="곧 시작하는 블록"/), 15000, 'The reminder is not in the shade');
      shell('input tap ' + node.x + ' ' + node.y);
      await waitFor(() => frontPackage() === packageName, 30000, 'The app did not come to the front');
    } catch (error) {
      if (frontPackage() !== packageName) shell('input keyevent KEYCODE_BACK');
      throw error;
    } finally {
      privateScreen = false;
    }
    const pid = await attachRunning();
    await waitText('main h1', '오늘', 30000);
    const pointed = await waitFor(() => evaluate((id) => {
      const row = document.getElementById('today-block-row-' + id);
      return row && (row.classList.contains('pointed') || document.activeElement === row) ? row.textContent.replace(/\s+/g, ' ').trim() : null;
    }, block.id), 30000, '오늘 does not point at the block');
    await settle();
    shot('tapped-today');
    return 'pid ' + pid + '; 오늘 points at “' + pointed + '”';
  });
  await endChecks();
}

// --part numbers: three cold starts, the database's size and the app's memory, on the profile there is.
async function liveNumbers() {
  await step('콜드 스타트 세 번 (am start -W TotalTime, 첫 그리기, 오늘을 본 때)', async () => {
    const runs = [];
    for (let index = 0; index < 3; index += 1) {
      await stopApp();
      await sleep(3000);
      const asked = Date.now();
      const started = await launch({ measure: false });
      await waitText('main h1', '오늘', 60000);
      const page = await evaluate(() => ({ paint: Math.round(performance.getEntriesByType('paint').find((entry) => entry.name === 'first-contentful-paint')?.startTime ?? -1), now: Math.round(performance.now()) }));
      runs.push({ total: started.totalTime, paint: page.paint, today: page.now, wall: Date.now() - asked });
    }
    const totals = runs.map((run) => run.total).sort((a, b) => a - b);
    return runs.map((run) => run.total + ' ms (first paint ' + run.paint + ' ms, 오늘 seen at ' + run.today + ' ms of the page)').join('; ') + '; TotalTime median ' + totals[1] + ' ms';
  });

  await step('자료 크기 (run-as)', async () => {
    const sizes = runAs('ls -l').split('\n').filter((line) => /rhythm\.sqlite3/.test(line)).map((line) => line.trim().split(/\s+/)).map((parts) => parts.at(-1) + ' ' + parts[4] + ' B');
    const total = /^(\d+)/.exec(runAs('du -sk .'))?.[1];
    const cache = /^(\d+)/.exec(quiet('run-as ' + packageName + ' du -sk cache'))?.[1];
    const feed = await ipc('feed_status');
    return sizes.join(', ') + '; the data folder ' + total + ' KiB, cache ' + cache + ' KiB; feed ' + (feed.result ?? 'never synced') + (feed.generated_at ? ' of ' + feed.generated_at : '');
  });

  await step('메모리 (dumpsys meminfo, 오늘에서 멈춘 뒤)', async () => {
    await sleep(5000);
    const info = quiet('dumpsys meminfo ' + packageName);
    const field = (name) => new RegExp('(?:^|\\s)' + name + ':\\s+(\\d+)', 'm').exec(info)?.[1];
    const parts = ['Java Heap', 'Native Heap', 'Code', 'Graphics', 'Private Other', 'System'].map((name) => name + ' ' + field(name) + ' KB');
    return 'TOTAL PSS ' + field('TOTAL PSS') + ' KB, TOTAL RSS ' + field('TOTAL RSS') + ' KB; ' + parts.join(', ') + ' (the app process; the WebView renderer is a separate process)';
  });
  await endChecks();
}

// --part picker: 데이터 및 정보's 백업 파일 저장 through the phone's own document picker and 백업 파일 선택 of the same
// file (inspected, not restored), then that one file removed. Neither the picker nor its dump is kept: it lists the
// person's files.
const PICKED_BACKUPS = "ls /sdcard/Download/ | grep -E '^Rhythm-.*\\.rhythm-backup$'";
async function pickerTap(pattern, what, timeout = 15000) {
  const point = await waitFor(() => nodeCentre(nativeUi(), pattern), timeout, what + ' is not on the screen');
  shell('input tap ' + point.x + ' ' + point.y);
}
// The picker's buttons (class Button), without anything that names a file.
const pickerButtons = (xml) => [...xml.matchAll(/<node\b[^>]*>/g)].map(([node]) => node)
  .filter((node) => /class="android\.widget\.Button"/.test(node))
  .map((node) => (/resource-id="([^"]*)"/.exec(node)?.[1] ?? '') + ' "' + (/text="([^"]{0,12})"/.exec(node)?.[1] ?? '') + '"').join(', ');

async function livePicker() {
  await step('앱', () => liveOpen());
  const pid = Number(quiet('pidof ' + packageName));
  const before = new Set(quiet(PICKED_BACKUPS).split('\n').map((name) => name.trim()).filter(Boolean));
  let name = null;
  let saved = null;
  await step('데이터 및 정보 › 백업 파일 저장 → 휴대폰의 문서 창 → 저장', async () => {
    await openSettings('데이터 및 정보');
    const pressed = Date.now();
    await tap('button', '백업 파일 저장', { within: 'main' });
    // The phone makes the whole backup in the app's cache before it opens the picker (BackupSettings.svelte).
    const picker = await waitFor(() => {
      const front = frontPackage();
      return front && front !== packageName ? front : null;
    }, 5 * 60000, 'The document picker did not come up within five minutes of the press', 1000);
    const made = Math.round((Date.now() - pressed) / 1000);
    const cached = /^(\d+)/.exec(quiet('run-as ' + packageName + ' du -sk cache'))?.[1];
    await sleep(2500);
    let xml = nativeUi();
    if (!nodeCentre(xml, PICKER_SAVE)) {
      try { await pickerDownloads(); } catch {}
      xml = nativeUi();
    }
    const point = nodeCentre(xml, PICKER_SAVE);
    if (!point) {
      const buttons = pickerButtons(xml);
      await backToApp('the picker');
      throw new Error('No Save in ' + picker + ' (its buttons: ' + buttons + ')');
    }
    shell('input tap ' + point.x + ' ' + point.y);
    await returnToApp(pid);
    const said = await waitFor(async () => { const now = await statusText('main'); return /백업을 .*저장했습니다/.test(now) ? now : null; }, 60000, 'No saved status');
    name = /백업을 ‘([^’]+)’/.exec(said)?.[1] ?? null;
    if (!name) throw new Error('The status names no file: ' + said);
    saved = '/sdcard/Download/' + name;
    const size = sizeOf(saved);
    shot('backup-saved');
    return 'the backup made in ' + made + ' s (cache ' + cached + ' KiB), then the picker of ' + picker + '; "' + said.slice(0, 120) + '"; '
      + (size ? 'in Download, ' + size + ' bytes' : 'NOT in Download (saved elsewhere)');
  });

  await step('백업 파일 선택 → 같은 파일 → 복원할 백업 확인 (복원하지 않음)', async () => {
    await tap('button', '백업 파일 선택', { within: 'main' });
    const picker = await otherApp('The document picker');
    await sleep(2500);
    const item = new RegExp('text="' + literal(name) + '"');
    if (!nodeCentre(nativeUi(), item)) {
      try { await pickerDownloads(); } catch {}
    }
    try {
      await pickerTap(item, name + ' in the picker', 20000);
    } catch (error) {
      await backToApp('the picker');
      throw error;
    }
    await returnToApp(pid);
    await waitText('main', '복원할 백업 확인', 30000);
    const file = (await text('.backup-file')).trim();
    shot('restore-preview');
    return 'picked in ' + picker + '; the pane shows "' + file + '"';
  });

  await step('이 실행이 저장한 백업 파일 지우기', async () => {
    if (!saved || !sizeOf(saved)) return 'nothing of this run in Download';
    if (before.has(name)) return name + ' was there before the run: left as it is';
    quiet('rm ' + quoted(saved));
    if (sizeOf(saved)) throw new Error(saved + ' is still there');
    return 'removed ' + saved;
  });
  await endChecks();
}

// --part cards (after feed): 나를 위한 소식's cards swiped by adb's input swipe, the touch path a finger takes.
const PICK_FACES = 'ul.pick-list .pick-face';
// The card's own guard at the screen's sides (EDGE_GUARD in src/lib/pick-card.ts), in CSS px.
export const CARD_EDGE_GUARD = 32;

// How far the system's back gesture area reaches in from the screen's left side (screen px; 0 with button navigation):
// dumpsys window's systemGestures source on the left.
export function systemGestureLeft(dumpsys) {
  for (const [, left, right, bottom] of dumpsys.matchAll(/InsetsSource[^\n]*?type=systemGestures frame=\[(-?\d+),-?\d+\]\[(-?\d+),(-?\d+)\][^\n]*?visible=true/g)) {
    if (Number(left) === 0 && Number(right) > 0 && Number(bottom) > Number(right)) return Number(right);
  }
  return 0;
}
const pickCards = () => evaluate((selector) => [...document.querySelectorAll(selector)].map((face) => {
  const rect = face.getBoundingClientRect();
  const chips = [...face.querySelectorAll('.recommendation-actions .chip')].map((chip) => chip.getAttribute('aria-pressed') === 'true');
  return { id: face.querySelector('.pick-open')?.id ?? null, left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom, width: rect.width, height: rect.height,
    feedback: chips[0] ? 'interested' : chips[1] ? 'not_interested' : null };
}), PICK_FACES);
const cardById = async (id) => (await pickCards()).find((card) => card.id === id) ?? null;
const pageScroll = () => evaluate(() => Math.round(scrollY));

// One card brought into the middle of the screen, as a finger scrolls it there.
async function cardInView(id) {
  await evaluate((id) => document.getElementById(id)?.closest('.pick-face')?.scrollIntoView({ block: 'center', behavior: 'instant' }), id);
  await sleep(500);
  return cardById(id);
}

// A slide from (x, y) by dx, dy CSS px over ms, as adb's input swipe draws it on the screen.
async function slide(x, y, dx, dy, ms) {
  const from = toScreen({ x, y }, view);
  const to = toScreen({ x: x + dx, y: y + dy }, view);
  shell('input swipe ' + from.x + ' ' + from.y + ' ' + to.x + ' ' + to.y + ' ' + ms);
  // The face slides back (180 ms) and the list reads again.
  await sleep(1500);
}

// What a swipe on one card left: its feedback now (null when it left the list) and whether the list is still there.
async function swipeCard(id, { at = 0.4, by, ms = 600, dy = 0 }) {
  const card = await cardInView(id);
  if (!card) throw new Error(id + ' is not on 오늘');
  const y = card.top + Math.min(card.height / 2, 40);
  const x = card.left + card.width * at;
  await slide(x, y, by, dy, ms);
  // The feedback write and the list's reload: up to 4 s for a change (a card that keeps its value waits them out).
  let now = card;
  const until = Date.now() + 4000;
  while (Date.now() < until) {
    now = await cardById(id);
    if (!now || now.feedback !== card.feedback) break;
    await sleep(250);
  }
  const status = await evaluate(() => [...document.querySelectorAll('p.sr-only[role=status]')].map((e) => e.textContent.trim()).filter(Boolean).at(-1) ?? '');
  return { before: card.feedback, after: now ? now.feedback : 'gone', status, x, by };
}

async function liveCards() {
  await step('앱', () => liveOpen());
  await cardSwipes();
  await endChecks();
}

// 나를 위한 소식 switched on and its cards swiped, as --part cards does on a phone and --scenario cards on the emulator.
async function cardSwipes() {
  let width = 0;
  let threshold = 0;
  let ids = [];
  await step('나를 위한 소식 켜기 → 오늘의 카드', async () => {
    await openSettings('확장 기능');
    const said = await setSwitch('나를 위한 소식 사용 설정', true);
    await openScreen('오늘');
    const cards = await waitFor(async () => { const now = await pickCards(); return now.length >= 4 ? now : null; }, 30000, 'Fewer than four cards on 오늘');
    width = cards[0].width;
    threshold = Math.min(120, Math.max(64, width * 0.3));
    ids = cards.map((card) => card.id);
    await evaluate((id) => document.getElementById(id)?.closest('.pick-face')?.scrollIntoView({ block: 'center', behavior: 'instant' }), ids[0]);
    await settle();
    shot('cards');
    const nav = quiet('settings get secure navigation_mode');
    return said + '; ' + cards.length + ' cards, each ' + Math.round(width) + ' CSS px wide from x ' + Math.round(cards[0].left) + ' → threshold ' + threshold.toFixed(1)
      + ' CSS px (' + Math.round(threshold * view.width / view.innerWidth) + ' screen px); navigation_mode ' + nav + ' (0 three buttons, 2 gestures; read only)';
  });

  const expect = (result, wanted, what) => {
    const allowed = [wanted].flat();
    if (!allowed.includes(result.after)) throw new Error(what + ': ' + result.before + ' → ' + result.after + ' (wanted ' + allowed.join(' or ') + ')');
    return result.before + ' → ' + result.after + ' (slide ' + Math.round(result.by) + ' CSS px from x ' + Math.round(result.x) + ')' + (result.status ? '; status "' + result.status.replace(/‘[^’]*’/, '‘…’') + '"' : '');
  };
  await step('오른쪽, 문턱 넘게 (천천히 놓음) → 관심 있음', async () => expect(await swipeCard(ids[0], { by: threshold * 1.5, ms: 700 }), 'interested', 'right past the threshold'));
  await step('왼쪽, 문턱 넘게 → 관심 없음', async () => expect(await swipeCard(ids[1], { at: 0.7, by: -threshold * 1.5, ms: 700 }), ['not_interested', 'gone'], 'left past the threshold'));
  await step('오른쪽, 문턱 앞(0.8배)에서 천천히 놓음 → 그대로', async () => expect(await swipeCard(ids[2], { by: threshold * 0.8, ms: 900 }), null, 'right before the threshold'));
  await step('오른쪽, 문턱 바로 뒤(1.1배)에서 천천히 놓음 → 관심 있음', async () => expect(await swipeCard(ids[2], { by: threshold * 1.1, ms: 900 }), 'interested', 'right just past the threshold'));
  await step('같은 쪽 다시 (오른쪽) → 취소', async () => expect(await swipeCard(ids[2], { by: threshold * 1.5, ms: 700 }), null, 'right again'));
  await step('빠르게 튕기기 (문턱 앞, 짧고 빠름) → 관심 있음', async () => expect(await swipeCard(ids[3], { by: threshold * 0.6, ms: 80 }), 'interested', 'a flick'));

  await step('세로 밀기 → 페이지가 스크롤, 피드백 없음', async () => {
    const before = await pickCards();
    // A card in the middle of the list, and the finger goes the way the page has room to scroll: from the last card
    // the page may already be at its end (the emulator's eight cards were, and the page moved 0 px).
    const card = await cardInView(ids[Math.floor(ids.length / 2)]);
    const top = await pageScroll();
    const below = await evaluate(() => Math.round(document.scrollingElement.scrollHeight - innerHeight - scrollY));
    const y = card.top + card.height / 2;
    const dy = below >= 100 ? -Math.min(260, view.innerHeight / 3, y - 8) : Math.min(260, view.innerHeight / 3, view.innerHeight - 8 - y);
    await slide(card.left + card.width / 2, y, 0, dy, 400);
    const after = await pickCards();
    const changed = after.filter((now) => before.find((then) => then.id === now.id)?.feedback !== now.feedback);
    const moved = (await pageScroll()) - top;
    if (changed.length) throw new Error(changed.length + ' card(s) changed their feedback');
    if (Math.abs(moved) < 40) throw new Error('The page moved ' + moved + ' px only (a slide of ' + Math.round(dy) + ' CSS px, ' + below + ' px of page below)');
    return 'a slide of ' + Math.round(dy) + ' CSS px scrolled the page ' + moved + ' CSS px, no card changed';
  });

  await step('옆 가장자리 막이(32 px) 안에서 시작한 밀기 → 그대로', async () => {
    const card = await cardInView(ids[4] ?? ids.at(-1));
    // With gesture navigation the screen's side is the system's back area, where a slide goes back and never reaches the
    // page (the emulator's: 78 px, 29.8 CSS px; Z10 saw slides from 24 and 28 leave the app). The guard is the card's own,
    // so the slide starts inside it and outside the system's area; with buttons there is no such area and it starts at 24.
    const system = systemGestureLeft(quiet('dumpsys window')) * view.innerWidth / view.width;
    if (system >= CARD_EDGE_GUARD - 1) throw new Error('The system\'s back area (' + system.toFixed(1) + ' CSS px) covers the card\'s ' + CARD_EDGE_GUARD + ' px guard: no slide inside the guard reaches the page');
    const x = system > 0 ? (system + CARD_EDGE_GUARD) / 2 : 24;
    const result = await swipeCard(card.id, { at: (x - card.left) / card.width, by: threshold * 1.5, ms: 600 });
    inFront(Number(quiet('pidof ' + packageName)));
    return expect(result, card.feedback, 'a slide from x ' + x.toFixed(1) + ' (the guard is ' + CARD_EDGE_GUARD + ' px'
      + (system > 0 ? ', the system\'s back area ' + system.toFixed(1) + ' px' : ', no system back area') + ')') + '; the app still in front';
  });

  await step('화면 맨 가장자리에서 시작한 밀기 → 카드 그대로, 시스템이 받은 것', async () => {
    const id = ids[4] ?? ids.at(-1);
    const card = await cardInView(id);
    const pid = Number(quiet('pidof ' + packageName));
    const heading = (await text('main h1')).trim();
    await slide(1, card.top + Math.min(card.height / 2, 40), threshold * 1.5, 0, 500);
    const front = frontPackage();
    let what = front === packageName ? 'the app stayed in front on ' + (await text('main h1')).trim() : front + ' in front (the system took it as back)';
    if (front !== packageName) {
      shell('am start ' + forUser() + '-n ' + packageName + '/' + ACTIVITY);
      await waitFor(() => frontPackage() === packageName, 15000, 'The app did not come back');
      if (Number(quiet('pidof ' + packageName)) !== pid || !cdp || cdp.closed) await attachRunning();
      what += ', then brought back';
    }
    const now = await cardById(id);
    if (now && now.feedback !== card.feedback) throw new Error('The card changed: ' + card.feedback + ' → ' + now.feedback);
    return 'from x 1 on ' + heading + ': ' + what + '; the card unchanged (' + (now ? now.feedback : 'not listed') + ')';
  });
}

// --scenario cards (Z10, the emulator only): --part cards's swipes again and again, with no network. The check feed
// brings its one notice and seven more are put into the profile, so 나를 위한 소식 holds eight cards, as on the phone.
async function cardsOnEmulator() {
  if (!plan.clear) throw new Error('--scenario cards runs on the emulator only; a phone takes --scenario live --part cards');
  const state = await startCheckFeed();
  try {
    // Half an hour between syncs: no sync redraws the list while a card is under the finger.
    await step('가짜 피드 준비 (호스트 루프백, adb reverse, 30분 간격)', async () => {
      writeCheckFeedFile(1800);
      return 'serving scripts/fixtures/check-feed/v1 on 127.0.0.1:' + CHECK_FEED_PORT + ', check-feed.json in the app\'s data folder (1800 s between syncs)';
    });
    await firstRun();
    await step('공지 켜기 (IPC, 알림 없이)', () => noticesOn({ notify: false }));
    await step('첫 동기화: 가짜 피드 v1', () => firstSync(state));
    await step('공지 일곱을 더 넣음 (프로필)', async () => {
      const titles = await seedNotices(7);
      const { pid } = await launch();
      await waitText('main h1', '오늘', 60000);
      return titles.length + ' notices of ' + CHECK_BOARD + ' beside “' + CHECK_FIRST + '”, app restarted as ' + pid;
    });
    await cardSwipes();
  } finally {
    if (serial && deviceState(serial) === 'device') removeCheckFeedFile();
    await stopCheckFeed();
  }
  await endChecks();
}

// The AI 도우미's settings for V2 (as V3 used them, docs/agents/ai.md): the OpenCode Go gateway, DeepSeek V4.1 Flash, medium effort.
const AI_BASE = 'https://opencode.ai/inference/go/openai/v1';
const AI_MODEL = 'deepseek-v4.1-flash';
const AI_HOST = new URL(AI_BASE).hostname;

async function aiSetup() {
  await openSettings('확장 기능');
  const said = [await setSwitch('계획 사용 설정', true), await setSwitch('AI 도우미 사용 설정', true)];
  await openSettings('AI 도우미');
  await fill('input', '주소', AI_BASE);
  await fill('input', '모델', AI_MODEL);
  await fill('select', '추론 강도', 'medium');
  for (const [label, value] of [['입력 단가', '0.30'], ['출력 단가', '1.20'], ['캐시 입력 단가', '0.006']]) await fill('input', label, value);
  await tap('button', '저장', { within: 'main' });
  await waitText('main', '주소와 모델, 단가를 저장했습니다.', 10000);
  const status = await ipc('assistant_status');
  if (status.host !== AI_HOST || status.model !== AI_MODEL || status.reasoning_effort !== 'medium') throw new Error('Saved ' + status.host + ' · ' + status.model + ' · ' + status.reasoning_effort);
  return said.join(', ') + '; ' + status.base_url + ' · ' + status.model + ' · effort ' + status.reasoning_effort + ' · prices ' + JSON.stringify(status.prices);
}

// The key from --key-file into the key field (never on a screenshot, never written down), then consent and budget.
async function aiKeyConsentBudget() {
  const key = readFileSync(options.keyFile, 'utf8').trim();
  if (!key) throw new Error('The key file is empty');
  secrets.push(key);
  privateScreen = true;
  await fill('input', 'API 키', key);
  await tap('button', '저장', { within: 'main .assistant-key' });
  await waitText('#assistant-key-state', '저장됨 · ' + AI_HOST + '에만 보냅니다', 15000);
  const left = await evaluate(() => document.getElementById('assistant-key')?.value.length ?? -1);
  privateScreen = false;
  if (left !== 0) throw new Error('The key field kept ' + left + ' characters');
  const entries = keyringCount(ASSISTANT_SERVICE);
  await tap('button', '내용 보고 동의');
  await tap('button', AI_HOST + '에 보내는 것에 동의', { within: 'dialog[open]' });
  await waitText('#assistant-consent-state', AI_HOST + '에 보내는 것에 동의함', 10000);
  await fill('input', '하루 예산', '0.20');
  await fill('input', '한 달 예산', '1');
  await tap('button', '예산 저장');
  await waitText('main', '예산을 저장했습니다.', 10000);
  const status = await ipc('assistant_status');
  if (!status.ready) throw new Error('Not ready: ' + status.blocked);
  return 'key saved from the file (' + entries + ' entry under the AI 도우미 service, the field empty); consent for ' + AI_HOST + '; budget $' + status.spend.daily_limit_usd + ' a day, $' + status.spend.monthly_limit_usd + ' a month; ready';
}

// One 계획 세우기 with the AI's draft of the steps: kinds and minutes only (the step names are the AI's words).
async function aiPlan() {
  await openScreen('할 일');
  await tap('button', '계획 세우기', { within: 'main' });
  await waitText('dialog[open]', '무엇을 계획할까요?', 10000);
  const info = await text('dialog[open]');
  if (!info.includes(AI_HOST)) throw new Error('정보 does not name ' + AI_HOST);
  // The title without the keyboard: a tap on 다음 while the keyboard moves can land on a key instead.
  await fill('input', '제목', '기말 보고서', { within: 'dialog[open]' });
  await settle();
  await tap('button', '다음', { within: 'dialog[open]' });
  await waitText('dialog[open]', '몇 가지를 알려 주세요', 15000);
  await tap('button', '다음', { within: 'dialog[open]' });
  const started = Date.now();
  let waited = false;
  for (;;) {
    const now = await text('dialog[open]');
    if (now.includes('AI가 단계를 나누고 있습니다')) waited = true;
    if (now.includes('단계를 확인해 주세요')) break;
    if (Date.now() - started > 300000) throw new Error('No draft after 300 s');
    await sleep(500);
  }
  const took = ((Date.now() - started) / 1000).toFixed(1);
  const draft = await evaluate(() => {
    const dialog = document.querySelector('dialog[open]');
    const kinds = [...dialog.querySelectorAll('select[aria-label$="단계 종류"]')].map((select) => select.value);
    return { origin: dialog.querySelector('.plan-origin')?.textContent.replace(/\s+/g, ' ').trim() ?? '', kinds };
  });
  await settle();
  shot('ai-plan-draft');
  await tap('button', '닫기', { within: 'dialog[open]' });
  const asked = await answerNative('그만두기').catch(() => null);
  return (waited ? 'waited ' : 'no wait screen, ') + took + ' s; ' + draft.origin.slice(0, 80) + '; ' + draft.kinds.length + ' steps (' + draft.kinds.join(', ') + '); closed without a plan' + (asked ? ' (그만두기)' : '');
}

// One 말로 적기 in 할 일: how many drafts it read (their words are the AI's).
async function aiCapture() {
  await openScreen('할 일');
  await tap('button', '말로 적기', { within: 'main' });
  await fill('textarea', '할 일 메모', '금요일까지 보고서 초안, 내일 오후 3시 교수님 면담 메일');
  await tap('button', '읽기', { within: 'main' });
  const started = Date.now();
  for (;;) {
    if ((await text('main .capture')).includes('읽은 할 일')) break;
    const failed = await text('main .capture .archive-error');
    if (failed) throw new Error('Refused after ' + (Date.now() - started) + ' ms: ' + failed);
    if (Date.now() - started > 150000) throw new Error('Nothing read after 150 s');
    await sleep(500);
  }
  const took = ((Date.now() - started) / 1000).toFixed(1);
  const drafts = await evaluate(() => document.querySelectorAll('main .capture .capture-draft').length);
  await settle();
  shot('ai-capture');
  await tap('button', '닫기', { within: 'main .capture-head' });
  return took + ' s; ' + drafts + ' draft(s), none added';
}

// The estimated spend as 설정 › AI 도우미 shows it, then the key removed (the store's entry gone too).
async function aiFinish() {
  // Out of whatever a failed step left open (the 계획 세우기 sheet, its confirmation, the keyboard).
  for (let tries = 0; tries < 4 && (await dialogOpen()); tries += 1) {
    await hideKeyboard();
    await tap('button', '닫기', { within: 'dialog[open]' }).catch(() => back());
    await answerNative('그만두기').catch(() => null);
    await sleep(800);
  }
  await openSettings('AI 도우미');
  const shown = (await text('[aria-labelledby="assistant-spend-title"]')).replace(/\s+/g, ' ').trim();
  const { spend } = await ipc('assistant_status');
  await tap('button', 'API 키 지우기');
  await waitText('#assistant-key-state', '저장 안 됨', 10000);
  const left = keyringCount(ASSISTANT_SERVICE);
  if (left) throw new Error(left + ' entry left under the AI 도우미 service');
  return 'on the screen "' + shown + '" (today $' + spend.day_usd.toFixed(6) + ', month $' + spend.month_usd.toFixed(6) + '); the key removed, 0 entries left';
}

// --part ai: at most two AI requests (a draft and a 말로 적기, each with the transport's own retries), and the key
// removed at the end whatever happened. A failed draft stops the part before the second request.
async function liveAi() {
  await step('앱', () => liveOpen());
  await step('AI 도우미 연결: 주소, 모델, 추론 강도, 단가', aiSetup);
  let saved = false;
  try {
    await step('API 키(파일에서), 동의, 예산', async () => {
      const said = await aiKeyConsentBudget();
      saved = true;
      return said;
    });
    await step('계획 세우기: AI 초안 한 번', async () => {
      const said = await aiPlan();
      if (!/AI 초안/.test(said.split('; ')[1] ?? '')) throw new Error('No AI draft: ' + said);
      return said;
    });
    await step('할 일 › 말로 적기 한 번', aiCapture);
  } finally {
    if (saved || keyringCount(ASSISTANT_SERVICE)) await step('추정 사용액과 API 키 지우기', aiFinish, { soft: true });
    // Whatever the screen did, the key does not stay.
    if (keyringCount(ASSISTANT_SERVICE)) {
      await step('API 키 지우기 (명령)', async () => {
        await ipc('assistant_forget_key');
        const left = keyringCount(ASSISTANT_SERVICE);
        if (left) throw new Error(left + ' entry left under the AI 도우미 service');
        return 'assistant_forget_key: 0 entries left';
      });
    }
  }
  await endChecks();
}

// --part account (a clean profile, first in its run; task Z11, PHASE8-PLAN §3 M8): the phone joins the Rhythm 계정
// that the desktop's live run (\`real-app-check.mjs --scenario campus --server-env\`) started, with the server's host from
// --server-env (RHYTHM_SERVER_HOST), the account from --invite-env (RHYTHM_Z11_ACCOUNT) and the password that run
// kept in --password-file: 로그인 → 합치기, 사이버캠퍼스 and AI 분류 on, then the account's course notices and
// 과제·마감 as counts, the server's classes on the list, one attachment from the server with its hash, 서버에서
// 휴대폰 알림 받기 turned on (a real FCM token registered with the server; no push is asked for), ChatGPT로 계속하기
// with the browser in front while wrong-state requests reach the app's loopback receiver from the browser and the
// shell at 2, 8, 20 and 45 s, beside the uid's network policy (no sign-in: 취소 at the end); with --forget-login,
// 서버에서 로그인만 지우기 (the account's eClass login off the server); and 로그아웃, which turns push off. Every name it
// learns joins the secrets and it says counts only; no screen of it is photographed.

// One NAME=value line of an env file, quotes taken off (a password keeps its spaces).
export function envFileValue(text, name) {
  for (const raw of String(text).split('\n')) {
    const line = raw.replace(/\r$/, '');
    const at = line.indexOf('=');
    if (at < 1 || line.slice(0, at).trim().replace(/^export\s+/, '') !== name) continue;
    let value = line.slice(at + 1);
    if (!name.includes('PASSWORD')) value = value.trim();
    for (const quote of ['"', "'"]) if (value.length >= 2 && value.startsWith(quote) && value.endsWith(quote)) value = value.slice(1, -1);
    if (value) return value;
  }
  throw new Error('No ' + name + ' in the file; nothing sent');
}

// The invitation file's value of a kind (ACCOUNT, INVITE) under the task's names: RHYTHM_Z12_* (task Z12), else
// RHYTHM_Z11_* (task Z11), with the task's tag for the device's name.
export function inviteFileValue(text, kind) {
  for (const tag of ['Z12', 'Z11']) {
    const name = 'RHYTHM_' + tag + '_' + kind;
    if (new RegExp('^(?:export\\s+)?' + name + '=', 'm').test(String(text))) return { tag, value: envFileValue(text, name) };
  }
  throw new Error('No RHYTHM_Z12_' + kind + ' or RHYTHM_Z11_' + kind + ' in the file; nothing sent');
}

// The ids push's notifications take (PushNotifier.idOf: -0x5FFFFFFF..-0x50000000), below the notification plugin's
// and above the background service's: a record in that range is the server's push, any other the app's own.
export const PUSH_IDS = { lowest: -0x5FFFFFFF, highest: -0x50000000 };

// One record of packageNotifications as its id, whether a push posted it, its channel, title and post time (ms).
export function notificationOf(record) {
  const id = /\bid=(-?\d+)\b/.exec(record)?.[1];
  if (id === undefined) return null;
  const number = Number(id);
  return {
    id: number,
    push: number >= PUSH_IDS.lowest && number <= PUSH_IDS.highest,
    channel: /\bchannel=([^\s)]+)/.exec(record)?.[1] ?? null,
    title: /\bandroid\.title=\w+ \((.*)\)\s*$/m.exec(record)?.[1] ?? null,
    posted: Number(/\bpostTime=(\d+)/.exec(record)?.[1] ?? /\bmCreationTimeMs=(\d+)/.exec(record)?.[1] ?? NaN),
  };
}

// The ports the app listens on at 127.0.0.1, from /proc/net/tcp (its uid's sockets in state LISTEN).
export function loopbackListening(procNetTcp, uid) {
  const ports = [];
  for (const line of String(procNetTcp).split('\n')) {
    const fields = line.trim().split(/\s+/);
    if (fields.length < 8 || !/^\d+:$/.test(fields[0])) continue;
    const [address, port] = fields[1].split(':');
    if (address === '0100007F' && fields[3] === '0A' && Number(fields[7]) === uid) ports.push(parseInt(port, 16));
  }
  return ports;
}

// The client ports of the connections to a loopback port, from /proc/net/tcp (either side's entry, any state but LISTEN).
export function loopbackPeers(procNetTcp, port) {
  const peers = [];
  for (const line of String(procNetTcp).split('\n')) {
    const fields = line.trim().split(/\s+/);
    if (fields.length < 8 || !/^\d+:$/.test(fields[0]) || fields[3] === '0A') continue;
    const [address, local] = fields[1].split(':');
    const [farAddress, remote] = fields[2].split(':');
    // The app's side names the far end's port; the far end's own side (if it closed first) names it as local.
    if (address === '0100007F' && parseInt(local, 16) === port) peers.push(parseInt(remote, 16));
    else if (farAddress === '0100007F' && parseInt(remote, 16) === port) peers.push(parseInt(local, 16));
  }
  return peers;
}

// The uid's network policy line of dumpsys netpolicy, as its parts (procState, blocked, allowed, effective).
export function uidPolicy(netpolicy, uid) {
  const line = String(netpolicy).split('\n').find((entry) => new RegExp('\\bUID=' + uid + '\\b').test(entry));
  if (!line) return null;
  const parts = {};
  for (const [, name, value] of line.matchAll(/\b(procState|blocked|allowed|effective)=([A-Z_|]+)/g)) parts[name] ??= value;
  return parts;
}

const ACCOUNT_KEY_SERVICE = NAMESPACE + '.account-key';

async function liveAccount() {
  const host = envFileValue(readFileSync(options.serverEnv, 'utf8'), 'RHYTHM_SERVER_HOST').replace(/^https:\/\//, '').replace(/\/+$/, '').toLowerCase();
  if (!/^[a-z0-9.-]+$/.test(host)) throw new Error('RHYTHM_SERVER_HOST is not a host name');
  const origin = 'https://' + host;
  const { tag, value: account } = inviteFileValue(readFileSync(options.inviteEnv, 'utf8'), 'ACCOUNT');
  const password = readFileSync(options.passwordFile, 'utf8').trim();
  secrets.push(origin, host, account, password);
  const seconds = (from) => ((Date.now() - from) / 1000).toFixed(1);
  // A wait whose failure never quotes the page (it may hold a name shorter than redact catches).
  const quietWait = (selector, wanted, timeout) => waitFor(async () => (await text(selector)).includes(wanted), timeout, '"' + wanted + '" did not show in ' + selector);
  const setValue = (selector, value) => evaluate((selector, value) => {
    const field = document.querySelector(selector);
    if (!field) return false;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, value);
    field.dispatchEvent(new Event('input', { bubbles: true }));
    field.dispatchEvent(new Event('change', { bubbles: true }));
    return true;
  }, selector, value);
  const learn = (...values) => {
    for (const value of values.flat()) if (typeof value === 'string' && value.trim().length >= 2 && !secrets.includes(value.trim())) secrets.push(value.trim());
  };
  // The course notices and tasks here, every name among the secrets before anything is said.
  const counts = async () => {
    const items = [];
    for (let offset = 0; ; offset += 100) {
      const page = await ipc('archive_query', { query: { source_id: 'cybercampus', limit: 100, offset } });
      items.push(...page.items);
      if (!page.items.length || items.length >= page.total) break;
    }
    const tasks = await ipc('cybercampus_tasks');
    const courses = (await ipc('cybercampus_status')).courses ?? [];
    learn(items.flatMap((item) => [item.title, item.author, item.category]), tasks.flatMap((task) => [task.title, task.course_name]), courses.map((course) => course.name));
    return { items, notices: items.length, tasks: tasks.length, courses: courses.length };
  };
  const syncNow = async () => {
    await openSettings('기기 동기화');
    await tap('button', '지금 동기화', { within: PANE });
    await quietWait(PANE, '이 기기와 서버를 맞췄습니다.', 60000);
  };
  const seen = {};

  await firstRun();
  privateScreen = true;

  // Task Z12: with the notices on (by default), a fresh profile takes the public feed's first download soon after it
  // starts, and its snapshot holds the app's store for a while (one transaction): the screens' calls wait meanwhile
  // (합치기's preview did not come in 60 s). Wait it out first, timing the calls.
  if (options.accountSteps.includes('pushes')) await step('피드의 첫 받기가 끝나기를 기다림 (그동안 명령의 응답 시간)', async () => {
    const notices = (await ipc('get_snapshot')).extensions.find((extension) => extension.id === 'sogang_notices')?.enabled ?? false;
    if (!notices) return 'the notices are off: no first download';
    const from = Date.now();
    let slowest = 0;
    let failed = 0;
    let seenRunning = false;
    for (;;) {
      const asked = Date.now();
      const feed = await ipc('feed_status').catch(() => { failed += 1; return null; });
      slowest = Math.max(slowest, Date.now() - asked);
      if (feed?.running) seenRunning = true;
      if (feed && !feed.running && feed.result !== null) break;
      if (Date.now() - from > 20 * 60000) throw new Error('The feed did not settle in 20 minutes');
      await sleep(2000);
    }
    const feed = await ipc('feed_status');
    return 'the first download ' + (seenRunning ? 'ran' : 'had ended') + ' and settled ' + seconds(from) + ' s after the first run (' + feed.result + '); the slowest feed_status meanwhile ' + (slowest / 1000).toFixed(1) + ' s' + (failed ? ', ' + failed + ' call(s) failed' : '');
  }, { soft: true });

  await step('설정 › 기기 동기화: Rhythm 계정에 로그인 (아이디·비밀번호; 주소는 앱에 적힌 것)', async () => {
    const server = setAccountServer(origin);
    await openSettings('기기 동기화');
    const status = await ipc('device_sync_status');
    if (status.state !== 'off' || status.paired) throw new Error('기기 동기화 is ' + status.state + (status.paired ? ' and paired' : ''));
    if (await evaluate(() => Boolean(document.getElementById('device-sync-account-origin')))) throw new Error('The login form has an address field');
    await type('input', '아이디', account, { within: PANE });
    await type('input', '비밀번호', password, { within: PANE });
    if (!(await setValue('#device-sync-account-device', tag + ' 휴대폰'))) throw new Error('No 기기 이름 field');
    await hideKeyboard();
    const started = Date.now();
    await tap('button', '로그인', { within: PANE });
    await quietWait(PANE, '로그인했습니다.', 180000);
    const took = seconds(started);
    const after = await ipc('device_sync_status');
    if (after.account?.name !== account || after.state !== 'off') throw new Error('After 로그인: ' + after.state + ', the account ' + (after.account ? 'another' : 'missing'));
    if (after.origin !== origin) throw new Error('The phone logged in to another server');
    return 'logged in in ' + took + ' s (Argon2id on the phone, then the server; its address from ' + server + '); the token and the account key in the Keystore-backed store ('
      + keyringCount(DEVICE_SYNC_SERVICE) + ' and ' + keyringCount(ACCOUNT_KEY_SERVICE) + ' entries)';
  });

  await step('합치기 (Android 확인 창) → 켜짐', async () => {
    const started = Date.now();
    await tap('button', '합치기', { within: PANE });
    await waitFor(async () => (await text('#device-sync-preview')).trim() || null, 60000, 'No 합치기 미리 보기');
    await answerNative('합치기');
    await quietWait(PANE, '기기 동기화를 켰습니다.', 300000);
    const status = await ipc('device_sync_status');
    if (status.state !== 'on') throw new Error('After 합치기 the state is ' + status.state);
    await quietWait(PANE + ' #device-sync-work', '동작 중', 180000).catch(() => {});
    return 'on ' + seconds(started) + ' s after the tap; 서버 작업 "' + redact(await text(PANE + ' #device-sync-work'), secrets) + '", pending ' + status.pending;
  });

  await step('확장 기능: 사이버캠퍼스·AI 분류 켜기, 강의 공지 구독 → 지금 동기화', async () => {
    await openSettings('확장 기능');
    const said = [await setSwitch('사이버캠퍼스 사용 설정', true), await setSwitch('AI 분류 사용 설정', true)];
    const source = (await ipc('archive_sources')).find((entry) => entry.id === 'cybercampus');
    if (!source) throw new Error('No 사이버캠퍼스 source');
    if (!source.subscribed) await ipc('archive_subscribe', { id: source.id, subscribed: true });
    await syncNow();
    const campus = await ipc('cybercampus_status');
    return said.join(', ') + '; ' + (source.subscribed ? 'already subscribed' : 'subscribed') + '; the login on the server: ' + campus.server?.on_server
      + ', none on this phone (' + keyringCount(CYBERCAMPUS_SERVICE) + ' entries)';
  });

  const want = (name) => options.accountSteps.includes(name);
  if (want('lists') || want('classes') || want('attachment')) await step('같은 목록: 강의 공지·과제·마감의 수', async () => {
    const started = Date.now();
    let last = null;
    for (;;) {
      const now = await counts();
      if (last && now.notices === last.notices && now.tasks === last.tasks && now.notices + now.tasks > 0) { last = now; break; }
      last = now;
      if (Date.now() - started > 5 * 60000) throw new Error(now.notices + ' course notices and ' + now.tasks + ' tasks after 5 minutes');
      await syncNow();
    }
    seen.counts = last;
    return last.notices + ' course notices, ' + last.tasks + ' tasks, ' + last.courses + ' courses on the phone';
  });

  if (want('classes')) await step('서버 분류가 폰에 (로컬 모델 없음): 목록의 분류 꼬리표', async () => {
    const ids = seen.counts.items.map((item) => item.id);
    const classes = [];
    for (let index = 0; index < ids.length; index += 200) classes.push(...await ipc('ai_classifications', { documentIds: ids.slice(index, index + 200) }));
    const categories = {};
    for (const row of classes) categories[row.category] = (categories[row.category] ?? 0) + 1;
    await openMore();
    await tap('button', '강의 공지', { within: SHEET, exact: false });
    await sleep(2500);
    const tags = await evaluate(() => document.querySelectorAll('main .ai-tag').length);
    const chips = await evaluate(() => document.querySelectorAll('.ai-category-chips button').length);
    if (!classes.length || !tags) throw new Error(classes.length + '/' + ids.length + ' classified over IPC, ' + tags + ' class tags on the list');
    return classes.length + '/' + ids.length + ' classified ' + JSON.stringify(categories) + '; the list shows ' + tags + ' class tags and ' + chips + ' AI 분류 chips';
  }, { soft: true });

  if (want('attachment')) await step('첨부 하나 열기: 서버에서 받아 해시가 맞음', async () => {
    let chosen = null;
    for (const item of (await ipc('archive_query', { query: { source_id: 'cybercampus', limit: 30 } })).items) {
      const detail = await ipc('archive_document', { id: item.id, revisionId: null });
      learn(item.title, detail.resources.map((resource) => resource.filename));
      const waiting = detail.resources.find((resource) => resource.kind === 'attachment' && resource.status !== 'downloaded' && /^[0-9a-f]{64}$/.test(resource.sha256 ?? '') && (resource.bytes ?? 0) < 20 * 1024 * 1024);
      if (waiting) { chosen = { item, file: waiting }; break; }
    }
    if (!chosen) throw new Error('No notice on the first page has a file waiting on the server');
    // A file comes from the server only while the account's login is on it; otherwise opening would ask eClass.
    if ((await ipc('cybercampus_status')).server?.on_server !== true) throw new Error('The account\'s login is not on the server: the file is not opened');
    const started = Date.now();
    await tap('button, a, [role=button], article', chosen.item.title, { within: 'main', exact: false });
    const got = await waitFor(async () => {
      const resource = (await ipc('archive_document', { id: chosen.item.id, revisionId: null })).resources.find((entry) => entry.id === chosen.file.id);
      return resource && ['downloaded', 'failed'].includes(resource.status) ? resource : null;
    }, 120000, 'The file did not come in 2 minutes');
    const took = seconds(started);
    if (got.status !== 'downloaded') throw new Error('The file failed: ' + redact(got.error ?? '', secrets));
    const name = got.local_path.split('/').pop();
    const found = quiet('run-as ' + packageName + ' find . -type f -name ' + name).split('\n').map((line) => line.trim()).filter((line) => line.endsWith(got.local_path));
    if (found.length !== 1) throw new Error(found.length + ' files at the resource\'s path in the app\'s data');
    const bytes = adb(['exec-out', 'run-as', packageName, 'cat', found[0]], { binary: true });
    const hash = createHash('sha256').update(bytes).digest('hex');
    if (hash !== chosen.file.sha256 || got.sha256 !== chosen.file.sha256) throw new Error('The file\'s hash differs from the record\'s');
    await back();
    return (got.mime ?? 'no type') + ', ' + bytes.length + ' B from the server in ' + took + ' s; its SHA-256 in the app\'s data is the record\'s';
  }, { soft: true });

  if (want('push')) await step('서버에서 휴대폰 알림 받기: FCM 토큰 → 계정 서버에 등록', async () => {
    await openSettings('확장 기능');
    const said = await setSwitch('알림·백그라운드 사용 설정', true);
    const before = await ipc('device_sync_push_status');
    if (!before.available) throw new Error('Not available here: ' + redact(before.reason ?? '', secrets));
    await openSettings('알림·백그라운드');
    await waitFor(() => evaluate(() => Boolean(document.getElementById('server-push-detail'))), 20000, 'No 서버에서 휴대폰 알림 받기 row');
    const started = Date.now();
    await tap('[role="switch"]', '서버에서 휴대폰 알림 받기');
    // Turning it on asks Android for the notification permission first (the validation app's own, as 'reminder' does).
    const allow = await waitFor(() => nodeCentre(nativeUi(), /resource-id="[\w.]+:id\/permission_allow_button"/), 15000, '').catch(() => null);
    const asked = allow ? frontPackage() : null;
    if (allow) shell('input tap ' + allow.x + ' ' + allow.y);
    // The first answers may say not registered yet (the registration on its way): wait for the server to hold it.
    let unregistered = 0;
    const status = await waitFor(async () => {
      const now = await ipc('device_sync_push_status');
      if (now.enabled && now.registered === false) unregistered += 1;
      return now.enabled && now.registered === true ? now : null;
    }, 90000, 'The registration did not settle in 90 s').catch(async (error) => {
      throw new Error('On, but the server holds no registration (' + unregistered + ' answer(s) said so; ' + error.message + ')');
    });
    const took = seconds(started) + (unregistered ? ' (' + unregistered + ' answer(s) "not registered" before)' : '');
    const keys = quiet('run-as ' + packageName + ' ls no_backup').split('\n').includes('rhythm-push.keys');
    const row = redact(await evaluate(() => document.getElementById('server-push-detail')?.textContent.trim() ?? ''), secrets);
    seen.push = true;
    const granted = /android\.permission\.POST_NOTIFICATIONS: granted=true/.test(quiet('dumpsys package ' + packageName));
    return said + '; ' + (asked ? 'the notification permission asked (' + asked + '), 허용 → ' + (granted ? 'granted' : 'not granted') : 'no permission dialog') + '; registered with the server ' + took + ' s after the switch (Firebase gave the token; the push key '
      + (keys ? 'sealed in no_backup/rhythm-push.keys' : 'file not found') + '); the row says "' + row + '"';
  }, { soft: true });

  // Task Z12: the shared feed's pushes (E1). The account follows 학부 학사공지 with every notice announced, quiet hours
  // off (the server keeps each phone's quiet hours: a push at night would wait), and this phone hears the server's
  // `feed_alerts`: it then passes its own feed's new notices (they come from the server).
  if (want('feed')) await step('피드: 학부 학사공지 구독·모든 공지 알림·방해 금지 끔 → feed_alerts를 들음 → 서버 알림 문장', async () => {
    const said = await noticesOn();
    // The notices on, a fresh profile takes the public feed's first download, which holds the app's store for a while
    // (its snapshot in one transaction): wait it out before the screens are used, timing the calls meanwhile.
    const feedFrom = Date.now();
    let slowest = 0;
    let failed = 0;
    for (;;) {
      const asked = Date.now();
      const feed = await ipc('feed_status').catch(() => { failed += 1; return null; });
      slowest = Math.max(slowest, Date.now() - asked);
      if (feed && !feed.running && feed.checked_at) break;
      if (Date.now() - feedFrom > 20 * 60000) throw new Error('The feed did not settle in 20 minutes');
      await sleep(2000);
    }
    seen.firstFeed = 'the first feed download settled ' + seconds(feedFrom) + ' s after the notices turned on; the slowest feed_status meanwhile ' + (slowest / 1000).toFixed(1) + ' s' + (failed ? ', ' + failed + ' call(s) failed' : '');
    await syncNow();
    const checks = await waitFor(async () => {
      const now = await ipc('device_sync_server_checks');
      return now.feed_alerts ? now : null;
    }, 150000, 'feed_alerts not heard in 150 s');
    const settings = (await ipc('proactive_snapshot')).settings;
    const push = await ipc('device_sync_push_status');
    await openSettings('알림·백그라운드');
    const row = redact(await evaluate(() => document.getElementById('server-push-detail')?.textContent.replace(/\s+/g, ' ').trim() ?? ''), secrets);
    const footnote = redact(await evaluate(() => document.getElementById('phone-notification-delivery')?.textContent.replace(/\s+/g, ' ').trim() ?? ''), secrets);
    if (!footnote.includes('학교 게시판의 새 공지')) throw new Error('The footnote does not name the feed: "' + footnote.slice(0, 200) + '"');
    seen.feedFrom = Date.now();
    return said + '; ' + seen.firstFeed + '; quiet hours ' + (settings.quiet_hours.enabled ? 'on' : 'off') + ', sensitivity ' + settings.notification_sensitivity + '; push ' + (push.enabled ? 'on' : 'off') + ', registered ' + push.registered
      + '; device_sync_server_checks ' + JSON.stringify(checks) + '; the row: "' + row.slice(0, 160) + '"; the footnote: "' + footnote.slice(0, 220) + '"';
  }, { soft: true });

  // Task Z12: one 말로 적기 run by the account's server with the shared key (one real call, synthetic words).
  if (want('capture')) await step('할 일 › 말로 적기 한 번 (계정 서버가 실행, 실제 호출 하나): 초안이 폰에 옴', async () => {
    const status = await ipc('assistant_status');
    if (!status.ready || status.executor !== 'server') throw new Error('Not ready on the server: ' + JSON.stringify({ ready: status.ready, blocked: status.blocked, executor: status.executor }));
    const before = (await ipc('assistant_spend')).day_usd;
    await openScreen('할 일');
    await tap('button', '말로 적기', { within: 'main' });
    await type('textarea', '할 일 메모', '모레 오전 10시까지 실험 장비 대여 신청하기', { within: 'main' });
    await hideKeyboard();
    const pressed = Date.now();
    await tap('button', '읽기', { within: 'main' });
    let outcome = null;
    for (;;) {
      const now = await text('main .capture');
      if (now.includes('읽은 할 일')) { outcome = 'read'; break; }
      const failed = await text('main .capture .archive-error');
      if (failed) { outcome = 'refused: ' + failed; break; }
      if (Date.now() - pressed > 240000) { outcome = 'nothing after 240 s'; break; }
      await sleep(250);
    }
    const took = seconds(pressed);
    const drafts = await evaluate(() => [...document.querySelectorAll('main .capture .capture-draft')].map((li) => (li.querySelector('.capture-when')?.textContent ?? '').trim()));
    await tap('button', '닫기', { within: 'main .capture-head' }).catch(() => {});
    await syncNow();
    const spent = (await ipc('assistant_spend')).day_usd;
    if (outcome !== 'read') throw new Error(redact(outcome, secrets) + ' after ' + took + ' s (blocked: ' + ((await ipc('assistant_status')).blocked ?? 'none') + ')');
    return 'read in ' + took + ' s by the server (executor server, model ' + status.server?.model + '); ' + drafts.length + ' draft(s) (' + drafts.join(' | ') + '); the account\'s spend today $' + before + ' → $' + spent;
  });

  // Task Z12 (beside real-app-check.mjs --live-steps conflicts, the same --rendezvous): two pushes the server works out
  // itself, 다시 맞추기 proposals its detection makes when the desktop lays an appointment over a block ahead. The first
  // comes with the app behind (home), the second with no process (am kill, as Android ends one; force-stop would
  // stop pushes too). Each is read from dumpsys notification (this package's records, in memory), tapped in the shade
  // (never photographed) and followed to 오늘 with its proposal open; then no second notice of either, and none of
  // this phone's own (the notification plugin's ids) for them.
  if (want('pushes')) {
    const turns = rendezvous(options.rendezvous, 'phone', 'desktop');
    const records = () => packageNotifications(quiet('dumpsys notification --noredact'), packageName).map(notificationOf).filter(Boolean);
    const shade = async (title) => {
      privateScreen = true;
      try {
        const size = /(?:Override|Physical) size: (\d+)x(\d+)/.exec(quiet('wm size'));
        const [width, height] = size ? [Number(size[1]), Number(size[2])] : [1080, 2400];
        shell('input swipe ' + Math.round(width / 2) + ' 3 ' + Math.round(width / 2) + ' ' + Math.round(height * 0.6) + ' 350');
        const node = await waitFor(() => nativeNodes(nativeUi()).find((entry) => entry.centre && entry.text === title) ?? null, 15000, 'The push is not in the shade');
        const tapped = Date.now();
        shell('input tap ' + node.centre.x + ' ' + node.centre.y);
        await waitFor(() => frontPackage() === packageName, 30000, 'The app did not come to the front');
        return tapped;
      } catch (error) {
        if (frontPackage() !== packageName) shell('input keyevent KEYCODE_BACK');
        throw error;
      } finally {
        privateScreen = false;
      }
    };
    // 오늘 with the proposal's review open (TodayReplan's pointAt): the review's words, and the pending proposal's id.
    const opened = async () => {
      await waitText('main h1', '오늘', 30000);
      return waitFor(() => evaluate(() => {
        const review = [...document.querySelectorAll('dialog[open], [role="dialog"]')].map((e) => e.textContent.replace(/\s+/g, ' ').trim()).find((said) => said.includes('다시 맞추기'));
        return review ? review.slice(0, 120) : null;
      }), 30000, '오늘 did not open the proposal');
    };
    const close = async () => {
      for (let tries = 0; tries < 3 && await evaluate(() => Boolean(document.querySelector('dialog[open]'))); tries += 1) await back();
    };
    const wait = async (n, before, made) => {
      const posted = await waitFor(() => records().find((entry) => entry.push && !before.has(entry.id)) ?? null, 20 * 60000, 'No push in 20 minutes after the appointment', 1000);
      const arrived = Date.now();
      learn(posted.title);
      seen['push' + n] = posted;
      return { posted, after: ((arrived - made) / 1000).toFixed(1) };
    };
    const pushIds = () => new Set(records().map((entry) => entry.id));
    try {
      // Once per state named (--push-states, both by default: behind, then with no process), each with its own
      // proposal (the desktop's appointment n).
      let feedChecked = false;
      for (const [index, state] of options.pushStates.entries()) {
        const n = index + 1;
        await step('푸시 ' + n + (state === 'behind' ? ' (앱이 뒤에 있음)' : ' (앱의 프로세스 없음, am kill)') + ': 서버가 감지한 다시 맞추기 제안 → 알림 → 누르면 오늘의 그 제안', async () => {
          let said = '';
          if (!feedChecked) {
            // A fresh profile that follows the notices takes the public feed's first download first: wait it out,
            // timing the calls (a page call that takes too long would fail the tap or the read after the push).
            const feedFrom = Date.now();
            let slowest = 0;
            for (;;) {
              const asked = Date.now();
              const feed = await ipc('feed_status').catch(() => null);
              slowest = Math.max(slowest, Date.now() - asked);
              if (feed && !feed.running && feed.checked_at) break;
              if (Date.now() - feedFrom > 20 * 60000) throw new Error('The feed did not settle in 20 minutes');
              await sleep(2000);
            }
            // This phone registers 다시 맞추기 with the server only while its own "다시 맞추기 제안 알림" is on (push.rs
            // `categories`, B38); a save registers again at once (C35).
            let settings = (await ipc('proactive_snapshot')).settings;
            const replanBefore = settings.replan_alerts;
            if (!settings.replan_alerts) {
              await ipc('proactive_save', { settings: { ...settings, replan_alerts: true } });
              settings = (await ipc('proactive_snapshot')).settings;
              await sleep(8000);
            }
            if (!settings.replan_alerts) throw new Error('다시 맞추기 제안 알림 did not turn on');
            if (settings.quiet_hours.enabled || !settings.notifications_enabled) throw new Error('Quiet hours ' + settings.quiet_hours.enabled + ', notifications ' + settings.notifications_enabled + ': the server would hold the push');
            const push = await ipc('device_sync_push_status');
            if (!push.enabled || push.registered !== true) throw new Error('Push on ' + push.enabled + ', registered ' + push.registered);
            feedChecked = true;
            said = 'the feed settled in ' + seconds(feedFrom) + ' s (the slowest feed_status ' + (slowest / 1000).toFixed(1) + ' s); 다시 맞추기 제안 알림 ' + (replanBefore ? 'on' : 'turned on (registered again)') + '; ';
          }
          await openScreen('오늘');
          const before = pushIds();
          const pid = quiet('pidof ' + packageName);
          if (state === 'behind') {
            shell('input keyevent KEYCODE_HOME');
            await waitFor(() => frontPackage() !== packageName, 10000, 'The app stayed in front');
          } else {
            detach();
            shell('input keyevent KEYCODE_HOME');
            await sleep(1500);
            shell('am kill ' + forUser() + packageName);
            await waitFor(() => quiet('pidof ' + packageName) === '', 15000, 'The app process did not end');
          }
          turns.signal('push-ready-' + n, { state: state === 'behind' ? 'behind' : 'no process' });
          const made = Date.parse((await turns.wait('conflict-' + n, { timeout: 90 * 60000 })).at);
          const { posted, after } = await wait(n, before, made);
          const process = quiet('pidof ' + packageName);
          const proposal = await turns.wait('proposal-' + n, { timeout: 20 * 60000 });
          const tapped = await shade(posted.title);
          if (state !== 'behind' || !cdp || cdp.closed || quiet('pidof ' + packageName) !== pid) await attachRunning();
          const review = await opened().catch(async (error) => {
            // What the page and the backend say when the review did not open: whether the tapped target still waits
            // (the page never took it), whether this phone has the proposal, its sync and 오늘's line.
            const waiting = await ipc('device_sync_push_opened').then((value) => (value ? 'still waiting: ' + value.target.split('/')[0] : 'none waiting')).catch((reason) => 'push_opened ' + reason.message.slice(0, 60));
            const here = await ipc('planner_get_replan_proposal', { id: proposal.id }).then((value) => 'here, ' + value.state).catch((reason) => 'not here: ' + reason.message.slice(0, 80));
            const sync = await ipc('device_sync_status').then((value) => value.state + ', last attempt ' + value.last_attempt_at).catch(() => 'unknown');
            const line = (await text('main .today-plan .archive-feedback, main .replan-feedback, main [role=status]').catch(() => '')).slice(0, 120);
            throw new Error(error.message + ' (the tapped target ' + waiting + '; the proposal ' + here + '; sync ' + sync + '; 오늘 says "' + line + '")');
          });
          const pending = (await ipc('planner_list_replan_proposals', { query: { state: 'pending', limit: 50 } })).items.map((item) => item.id);
          await close();
          return said + 'posted ' + after + ' s after the desktop\'s appointment (channel ' + posted.channel + ', id in push\'s range); the app process then: '
            + (state === 'behind' ? (process === pid ? 'the same, behind' : process || 'none') : (process ? 'one Firebase started for it' : 'none'))
            + '; tapped → in front in ' + ((Date.now() - tapped) / 1000).toFixed(1) + ' s, 오늘 with the review "' + review.slice(0, 60) + '…"; the desktop\'s proposal is pending here: ' + pending.includes(proposal.id);
        });
      }
      await step('같은 일로 두 번 오지 않음, 이 휴대폰의 같은 알림 없음 (5분 더 봄)', async () => {
        await sleep(5 * 60000);
        const now = records();
        const titles = [seen.push1?.title, seen.push2?.title].filter(Boolean);
        const pushes = now.filter((entry) => entry.push);
        const own = now.filter((entry) => !entry.push && titles.includes(entry.title));
        const same = titles.map((title) => pushes.filter((entry) => entry.title === title).length);
        const channels = {};
        for (const entry of now) channels[(entry.push ? 'push ' : 'own ') + entry.channel] = (channels[(entry.push ? 'push ' : 'own ') + entry.channel] ?? 0) + 1;
        const feed = pushes.filter((entry) => entry.title !== null && !titles.includes(entry.title));
        seen.feedPushes = feed.length;
        if (own.length) throw new Error(own.length + ' of this phone\'s own notifications for the same proposals');
        if (same.some((count) => count > 1)) throw new Error('A push came twice: ' + same.join(', '));
        return 'each push once (' + same.join(', ') + ' shown; tapped ones auto-cancel), none of this phone\'s own for them; this package\'s notifications now ' + JSON.stringify(channels)
          + '; other pushes (the feed\'s new notices) ' + feed.length;
      });
      turns.signal('push-done', { said: 'two pushes seen and tapped' });
    } catch (error) {
      turns.fail(error?.message ?? error);
      // The steps after this one (로그아웃) need the app in front and its page attached: a push step may have
      // left it behind or ended.
      if (frontPackage() !== packageName) {
        shell('am start ' + forUser() + '-n ' + packageName + '/' + ACTIVITY);
        await waitFor(() => frontPackage() === packageName, 30000, 'The app did not come back to the front').catch(() => {});
      }
      if (frontPackage() === packageName && (!cdp || cdp.closed || !(await evaluate(() => true).catch(() => false)))) await attachRunning().catch(() => {});
    }
  }

  if (want('chatgpt')) await step('ChatGPT로 계속하기 → 브라우저 → 뒤로 간 앱의 127.0.0.1 수신기 (틀린 state, 시간별)', async () => {
    await openSettings('확장 기능');
    const said = await setSwitch('AI 도우미 사용 설정', true);
    await openSettings('AI 도우미');
    const provider = (await ipc('assistant_status')).provider;
    if (provider !== 'chatgpt') {
      await tap('button', 'ChatGPT', { within: '[aria-label="공급자 고르기"]' });
      await waitFor(async () => (await ipc('assistant_status')).provider === 'chatgpt', 30000, 'The provider did not become ChatGPT');
    }
    const uid = Number(/\b(?:userId|appId)=(\d+)/.exec(quiet('dumpsys package ' + packageName))?.[1]);
    const policy = () => {
      const parts = uidPolicy(quiet('dumpsys netpolicy'), uid);
      return parts ? [parts.procState, parts.effective ?? parts.blocked].filter(Boolean).join('/') : 'no line';
    };
    const atFront = policy();
    await tap('button', 'ChatGPT로 계속하기');
    const browser = await otherApp('The browser');
    const left = Date.now();
    const port = (await waitFor(() => loopbackListening(quiet('cat /proc/net/tcp'), uid)[0] ?? null, 15000, 'No listening socket of the app on 127.0.0.1'));
    const probes = [];
    // The connections to the app's port, by the far end's port (whoever made them: the browser's, then the shell's).
    const peers = () => new Set(loopbackPeers(quiet('cat /proc/net/tcp'), port));
    for (const at of [2, 8, 20, 45]) {
      const wait = left + at * 1000 - Date.now();
      if (wait > 0) await sleep(wait);
      const t = seconds(left);
      const when = policy();
      const asked = '/auth/callback?state=z11-wrong-' + at + '&code=z11';
      // From the browser in front, as the real callback comes: did it connect to the app, and did the app's page show?
      const before = peers();
      shell('am start ' + forUser() + '-a android.intent.action.VIEW -d ' + "'http://127.0.0.1:" + port + asked + "'" + ' -p ' + browser);
      let reached = false;
      let page = false;
      let address = false;
      const until = Date.now() + 8000;
      while (Date.now() < until && !(reached && page)) {
        if ([...peers()].some((peer) => !before.has(peer))) reached = true;
        const ui = nativeUi();
        if (ui.includes('ChatGPT 연결을 마치지 못했습니다')) page = true;
        if (ui.includes('127.0.0.1:' + port)) address = true;
        await sleep(500);
      }
      // From the shell (another uid, which Android never cuts): does the app still answer on loopback?
      const shellSaid = quiet("printf 'GET " + asked + " HTTP/1.0\\r\\nHost: 127.0.0.1\\r\\n\\r\\n' | toybox nc -w 4 127.0.0.1 " + port + ' | head -1').trim();
      probes.push({ at: t, policy: when || 'no fields', browser: (reached ? 'connected' : 'no connection') + (page ? ', the app\'s 400 page shown' : '') + (address ? ', the loopback address in its bar' : ''), shell: /^HTTP\/1\.[01] (\d{3})/.exec(shellSaid)?.[1] ?? (shellSaid ? 'other' : 'no answer'), front: frontPackage() === browser ? 'browser' : 'other' });
    }
    const presses = await backToApp('the browser');
    const waiting = await ipc('assistant_status');
    await tap('button', '취소');
    const after = await waitFor(async () => {
      const now = await ipc('assistant_status');
      return now.chatgpt.signing_in ? null : now;
    }, 15000, 'The sign-in did not stop after 취소');
    if (after.chatgpt.connected) throw new Error('ChatGPT got connected: disconnect it at once');
    seen.loopback = probes;
    return said + '; provider ChatGPT (the account\'s); at the front ' + atFront + '; the browser (' + browser + ') came up and the app listened on 127.0.0.1; '
      + probes.map((probe) => probe.at + ' s [' + probe.policy + ']: browser ' + probe.browser + '; shell ' + probe.shell + (probe.front === 'browser' ? '' : ' (the browser was not in front)')).join(' | ')
      + '; back to the app in ' + presses + ' presses, still signing in: ' + waiting.chatgpt.signing_in + '; 취소 → not connected';
  }, { soft: true });

  if (options.forgetLogin) await step('서버에서 로그인만 지우기 (Android 확인 창)', async () => {
    await openSettings('사이버캠퍼스');
    await quietWait('#cybercampus-server-line', '서버', 30000);
    await tap('button', '이 기기로 되돌리기');
    await tap('button', '서버에서 로그인만 지우기');
    await answerNative('서버에서 지우기');
    await quietWait('[aria-label="사이버캠퍼스 로그인"]', '서버에 맡긴 로그인을 지웠습니다.', 60000);
    const status = await ipc('cybercampus_server_status');
    if (status.on_server !== false) throw new Error('on_server is ' + status.on_server);
    return 'the account\'s eClass login is off the server; no login on the phone (' + keyringCount(CYBERCAMPUS_SERVICE) + ' entries)';
  });

  await step('로그아웃 (Android 확인 창): 토큰·계정 열쇠가 없어짐', async () => {
    await openSettings('기기 동기화');
    await tap('button', '로그아웃', { within: PANE });
    await answerNative('로그아웃');
    await quietWait(PANE, '로그아웃했습니다.', 60000);
    const left = [keyringCount(DEVICE_SYNC_SERVICE), keyringCount(ACCOUNT_KEY_SERVICE), keyringCount(CYBERCAMPUS_SERVICE)];
    if (left.some(Boolean)) throw new Error('Entries left: ' + left.join(', '));
    return 'logged out; no token, account key or eClass login in the store';
  });

  await endChecks();
}

async function live() {
  if (networkWait) {
    await step('네트워크 (비행기 모드를 끈 뒤)', async () => {
      const started = Date.now();
      const up = () => defaultNetwork(quiet('dumpsys connectivity'));
      const radios = () => 'Wi-Fi ' + quiet('settings get global wifi_on') + ', mobile data ' + quiet('settings get global mobile_data');
      const before = radios();
      let network = await waitFor(up, 20000, '', 1000).catch(() => null);
      let turned = '';
      if (!network) {
        // The AVD keeps the radios as an earlier run left them: Wi-Fi and data on for this run, put back at its end.
        radiosBack = { wifi: quiet('settings get global wifi_on'), data: quiet('settings get global mobile_data') };
        quiet('svc wifi enable');
        quiet('svc data enable');
        turned = '; Wi-Fi and data turned on for this run (' + before + ' before)';
        network = await waitFor(up, 90000, 'No default network after airplane mode went off and Wi-Fi and data on (' + before + ' before; ' + radios() + ' now)', 1000);
      }
      return 'default network ' + network + ' after ' + ((Date.now() - started) / 1000).toFixed(0) + ' s (' + before + ')' + turned;
    });
  }
  const parts = { look: liveLook, account: liveAccount, feed: liveFeed, cards: liveCards, notice: liveNotice, studium: liveStudium, picker: livePicker, ai: liveAi,
    campus: liveCampus, 'campus-watch': liveCampusWatch, reads: liveReads, reminder: liveReminder, numbers: liveNumbers };
  try {
    for (const [index, part] of options.parts.entries()) {
      if (index) {
        // Off the last part's screen (it may have shown the server's address) before the next one looks.
        await step('다음 항목 전에 오늘로', async () => { await openScreen('오늘'); return 'on 오늘'; });
        privateScreen = false;
      }
      console.log('— part ' + part);
      await parts[part]();
    }
  } finally {
    if (options.clearAfter && serial && deviceState(serial) === 'device') {
      shell('pm clear ' + forUser() + packageName);
      console.log('The app\'s data cleared (--clear-after)');
    }
  }
  if (skippedShots.length) console.log('Screenshots not taken (another app in front or a private screen): ' + skippedShots.join(', '));
}

async function cleanup() {
  cdp?.close();
  cdp = null;
  if (serial && forwarded) adbRaw(['-s', serial, 'forward', '--remove', 'tcp:' + forwarded], { allowFail: true, timeout: 10000 });
  forwarded = null;
  if (serial && since && pids.size && !existsSync(join(out, 'logcat.txt')) && deviceState(serial) === 'device') {
    try { collectLogcat(); } catch {}
  }
  if (radiosBack && serial && deviceState(serial) === 'device') {
    quiet('svc wifi ' + (radiosBack.wifi === '1' ? 'enable' : 'disable'));
    quiet('svc data ' + (radiosBack.data === '1' ? 'enable' : 'disable'));
    radiosBack = null;
  }
  if (airplaneBack && serial && deviceState(serial) === 'device') {
    quiet('cmd connectivity airplane-mode enable');
    airplaneBack = quiet('settings get global airplane_mode_on') !== '1';
    if (airplaneBack) console.log('Airplane mode did not turn on again: turn it on before the next run');
  }
  if (plan?.settings && serial && deviceState(serial) === 'device') quiet('svc power stayon false');
  if (serial && deviceState(serial) === 'device') for (const radio of radiosTurnedOff.splice(0)) quiet('svc ' + radio + ' enable');
  // An interrupted m1 run lets the desktop side end on its own first (its drivers, app and server).
  try { await stopDesktop('the phone side stopped'); } catch {}
  // An interrupted background run: the device's Doze and battery back, the check feed down.
  if (checkFeed && serial && deviceState(serial) === 'device') {
    quiet('dumpsys deviceidle unforce');
    if (dozeWasEnabled === false) quiet('dumpsys deviceidle disable deep');
    quiet('dumpsys battery reset');
    quiet('device_config delete activity_manager data_sync_fgs_timeout_duration');
  }
  try { await stopCheckFeed(); } catch {}
  const note = await shutdownEmulator();
  if (out) {
    writeFileSync(join(out, 'console.json'), redact(JSON.stringify(consoleMessages, null, 2), secrets) + '\n');
    writeFileSync(join(out, 'results.json'), JSON.stringify(results, null, 2) + '\n');
  }
  return note;
}

async function run() {
  if (process.platform !== 'linux' || process.arch !== 'x64') throw new Error('The Android check runs on the Linux x86_64 host (docs/ANDROID.md).');
  const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
  const sdk = sdkRoot(process.env);
  tools = { adb: join(sdk, 'platform-tools', 'adb'), emulator: join(sdk, 'emulator', 'emulator'), aapt2: newestBuildTool(sdk, 'aapt2') };
  for (const [name, path] of Object.entries(tools)) if (!path || !existsSync(path)) throw new Error('Missing ' + name + ' in ' + sdk + ' (docs/ANDROID.md).');
  const apk = resolve(root, options.apk);
  if (!existsSync(apk)) throw new Error('No APK at ' + apk + ': node scripts/android.mjs build --target x86_64');
  packageName = spawnSync(tools.aapt2, ['dump', 'packagename', apk], { encoding: 'utf8' }).stdout.trim();
  out = resolve(options.out ?? mkdtempSync(join(tmpdir(), 'rhythm-android-check-')));
  mkdirSync(out, { recursive: true });

  await step('기기 준비', async () => {
    let booted = null;
    if (options.device) {
      serial = options.device;
      if (deviceState(serial) !== 'device') throw new Error(serial + ' is not an attached device (adb devices)');
    } else {
      plan = devicePlan({ emulator: true, packageName, fresh: options.fresh, networkApproved: options.networkApproved, scenario: options.scenario });
      booted = await bootEmulator();
    }
    const isEmulator = quiet('getprop ro.kernel.qemu') === '1' || quiet('getprop ro.boot.qemu') === '1';
    // A phone's serial number stays out of what the run writes (DECISIONS U27).
    if (!isEmulator) secrets.push(serial);
    plan = devicePlan({ emulator: isEmulator, packageName, fresh: options.fresh, networkApproved: options.networkApproved, scenario: options.scenario });
    since = quiet('date +%s') + '.000';
    const facts = prepareDevice();
    return serial + (booted ? ' (AVD ' + booted.avd + ', booted in ' + booted.seconds + ' s)' : isEmulator ? ' (running emulator)' : ' (phone)') + ': ' + facts;
  });

  await step('설치', async () => install(apk) + ', APK ' + Math.round(statSync(apk).size / 1024 ** 2) + ' MB');

  await ({ smoke, insets, notifications, m1, screens, files, config: configChanges, restore, background, 'background-measure': backgroundMeasure, live,
    plan: planOnPhone, documents: documentsOnPhone, release: releaseCheck, cards: cardsOnEmulator, push: pushOnEmulator })[options.scenario]();
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    console.error(error.message);
    process.exit(2);
  }
  const lock = lockPath(process.env);
  if (!holdsLock(lock)) {
    // Run again under flock(1), which holds the machine's Android lock until
    // this run ends (and hands it to the run, which then sees it held).
    mkdirSync(dirname(lock), { recursive: true });
    console.log('Waiting for the Android lock (' + lock + ') if a build or another emulator run holds it.');
    const again = spawnSync('flock', [lock, process.execPath, fileURLToPath(import.meta.url), ...process.argv.slice(2)], { stdio: 'inherit' });
    process.exit(again.status ?? 1);
  }
  let failed = false;
  let stopping = false;
  const finish = async (code) => {
    if (stopping) return;
    stopping = true;
    let note = '';
    try { note = await cleanup(); } catch (error) { note = 'cleanup failed: ' + error.message; }
    failed ||= results.some((result) => !result.ok);
    console.log((failed ? 'FAILED' : 'Done') + ': ' + results.filter((result) => result.ok).length + '/' + results.length + ' steps'
      + (out ? '; screenshots, results.json, logcat.txt and console.json in ' + out : '') + (note ? '; ' + note : ''));
    process.exit(code ?? (failed ? 1 : 0));
  };
  // An interrupted run still shuts its emulator down.
  for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.once(signal, () => { failed = true; void finish(130); });
  try {
    await run();
  } catch (error) {
    failed = true;
    if (!results.some((result) => !result.ok)) console.error(redact(error.message ?? error, secrets));
  }
  await finish();
}

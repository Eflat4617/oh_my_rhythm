import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  ACTIVITY, DEFAULT_APK, DEFAULT_PORT, MIN_AVAILABLE_MEMORY, NAMESPACE, PACKAGES, VALIDATION_SUFFIX,
  LIVE_PARTS, MAGIC_DNS, PHONE_SCENARIOS, M1_DESKTOP_PORT, SCENARIOS, SECRET_MARK, availableMemory, barAt, barSides, barsOver, devicePlan, emulatorArgs, fortifyLines, launchTime, lockPath,
  CHECK_FEED_PORT, CHECK_FIRST, CHECK_NEW, byteSize, difference, durationMs, parseBatteryStats, parseNetstats, parseServices, uidLabel,
  nativeDialog, nativeNodes, nodeCentre, packageAlarms, packageNotifications, parseArgs, parseSystemBars, parseWebViewBounds,
  defaultNetwork, keyringEntries, nativeLoad, readLogin, phoneShot, processExit, redact, scanLogcat, toScreen,
  campusKind, importPhases, networkKind, envFileValue, loopbackListening, loopbackPeers, uidPolicy, ACCOUNT_STEPS,
  ACCOUNT_DEFAULT_STEPS, inviteFileValue, notificationOf, PUSH_IDS,
} from '../scripts/android-app-check.mjs';
import { rendezvous, rendezvousFile } from '../scripts/rendezvous.mjs';
import { VALIDATION_SUFFIX as BUILD_SUFFIX } from '../scripts/android.mjs';

const repo = new URL('..', import.meta.url).pathname;
const read = (path) => readFileSync(join(repo, path), 'utf8');

test('arguments: the smoke scenario on the emulator by default, a phone only by name', () => {
  assert.deepEqual(parseArgs([]), {
    scenario: 'smoke', out: null, apk: DEFAULT_APK, avd: null, port: DEFAULT_PORT, device: null,
    navigation: 'gesture', timezone: 'Asia/Seoul', fresh: false, networkApproved: false, density: null, minutes: 60,
    part: null, keyFile: null, loginFile: null, clearAfter: false,
    serverEnv: null, inviteEnv: null, passwordFile: null, forgetLogin: false, accountSteps: null, rendezvous: null, pushStates: null,
  });
  assert.equal(parseArgs(['--scenario', 'screens', '--density', '483']).density, 483);
  const phone = parseArgs(['--device', 'R5CX', '--network-approved', '--fresh', '--out', '/tmp/x']);
  assert.equal(phone.device, 'R5CX');
  assert.equal(phone.networkApproved, true);
  assert.equal(phone.fresh, true);
  assert.equal(parseArgs(['--port', '5554', '--navigation', 'buttons']).navigation, 'buttons');
  for (const argv of [['--scenario', 'everything'], ['--port', '5585'], ['--port', '80'], ['--port'], ['--out', '--fresh'],
    ['--navigation', 'swipe'], ['--fresh'], ['--network-approved'], ['--device', 'R5CX', '--avd', 'pixel'], ['extra'],
    ['--density', 'large'], ['--density', '80'], ['--device', 'R5CX', '--network-approved', '--density', '483']]) {
    assert.throws(() => parseArgs(argv), undefined, argv.join(' '));
  }
});

test('the emulator runs without a window, in 2 GB, from a cold boot that saves nothing', () => {
  const args = emulatorArgs({ avd: 'rhythm-spike', port: 5584, timezone: 'Asia/Seoul' });
  const value = (flag) => args[args.indexOf(flag) + 1];
  assert.equal(value('-avd'), 'rhythm-spike');
  assert.equal(value('-port'), '5584');
  assert.equal(value('-memory'), '2048');
  assert.equal(value('-timezone'), 'Asia/Seoul');
  for (const flag of ['-no-window', '-no-audio', '-no-snapshot', '-no-metrics']) assert.ok(args.includes(flag), flag);
  assert.ok(!args.includes('-dns-server'), 'the usual resolver');
  const dns = emulatorArgs({ avd: 'rhythm-spike', port: 5584, timezone: 'Asia/Seoul', dns: MAGIC_DNS });
  assert.equal(dns[dns.indexOf('-dns-server') + 1], '100.100.100.100');
  assert.ok(!args.some((arg) => /wipe|writable-system|metrics-collection/.test(arg)));
});

test('memory is read from MemAvailable and the emulator needs 3 GiB of it', () => {
  assert.equal(availableMemory('MemTotal:       15453696 kB\nMemFree:  1 kB\nMemAvailable:    3145728 kB\n'), 3 * 1024 ** 3);
  assert.equal(MIN_AVAILABLE_MEMORY, 3 * 1024 ** 3);
  assert.throws(() => availableMemory('MemTotal: 1 kB\n'), /MemAvailable/);
});

test('an emulator gets a fresh profile in airplane mode; a phone only the .validation build, with approval', () => {
  const validation = NAMESPACE + VALIDATION_SUFFIX;
  for (const packageName of PACKAGES) {
    assert.deepEqual(devicePlan({ emulator: true, packageName }), { clear: true, airplane: true, settings: true });
  }
  assert.throws(() => devicePlan({ emulator: false, packageName: NAMESPACE, networkApproved: true }), /only the \.validation build/);
  assert.throws(() => devicePlan({ emulator: false, packageName: validation }), /--network-approved/);
  assert.deepEqual(devicePlan({ emulator: false, packageName: validation, networkApproved: true }), { clear: false, airplane: false, settings: false });
  assert.deepEqual(devicePlan({ emulator: false, packageName: validation, networkApproved: true, fresh: true }), { clear: true, airplane: false, settings: false });
  for (const emulator of [true, false]) {
    assert.throws(() => devicePlan({ emulator, packageName: 'com.example.other', networkApproved: true }), /not io\.github/);
  }
});

test('the package and activity match the Android project and the build script', () => {
  assert.equal(VALIDATION_SUFFIX, BUILD_SUFFIX);
  assert.deepEqual(PACKAGES, [NAMESPACE, NAMESPACE + '.validation']);
  const gradle = read('src-tauri/gen/android/app/build.gradle.kts');
  assert.match(gradle, new RegExp('namespace = "' + NAMESPACE.replace(/\./g, '\\.') + '"'));
  assert.match(gradle, new RegExp('applicationId = "' + NAMESPACE.replace(/\./g, '\\.') + '"'));
  assert.match(gradle, /applicationIdSuffix = "\.validation"/);
  const activity = join(repo, 'src-tauri/gen/android/app/src/main/java', ...NAMESPACE.split('.'), 'MainActivity.kt');
  assert.ok(existsSync(activity));
  assert.match(readFileSync(activity, 'utf8'), new RegExp('^package ' + NAMESPACE.replace(/\./g, '\\.') + '$', 'm'));
  assert.equal(ACTIVITY, NAMESPACE + '.MainActivity');
});

test('the WebView is found in a uiautomator dump and page points map onto the screen', () => {
  const xml = '<hierarchy><node index="0" class="android.widget.FrameLayout" bounds="[0,0][1080,2400]">'
    + '<node index="0" text="" class="android.webkit.WebView" package="io.github.eflat4617.ohmyrhythm" bounds="[0,63][1080,2337]" /></node></hierarchy>';
  const bounds = parseWebViewBounds(xml);
  assert.deepEqual(bounds, { left: 0, top: 63, width: 1080, height: 2274 });
  assert.equal(parseWebViewBounds('<hierarchy><node class="android.widget.TextView" bounds="[0,0][10,10]" /></hierarchy>'), null);
  const view = { ...bounds, innerWidth: 412 };
  assert.deepEqual(toScreen({ x: 0, y: 0 }, view), { x: 0, y: 63 });
  assert.deepEqual(toScreen({ x: 206, y: 100 }, view), { x: 540, y: 63 + Math.round(100 * 1080 / 412) });
});

// From dumpsys window on the Android 16 emulator: an earlier, stale entry and
// the insets controller's sources.
const WINDOW = [
  '  Display: mDisplayId=0 (organized)',
  '        InsetsSource id=1 type=statusBars frame=[0,0][1,1] visible=true flags= sideHint=NONE',
  '  WindowInsetsStateController',
  '    InsetsState: {',
  '        InsetsSource id=97a80000 type=statusBars frame=[0,0][1080,128] visible=true flags= sideHint=TOP boundingRects=null',
  '',
  '        InsetsSource id=59550001 type=navigationBars frame=[0,2274][1080,2400] visible=true flags=INSETS_ROUNDED_CORNER sideHint=BOTTOM boundingRects=null',
  '        InsetsSource id=3 type=ime frame=[0,1395][1080,2400] visible=false flags= sideHint=BOTTOM boundingRects=null',
  '  InsetsPolicy',
  '        InsetsSource id=9 type=navigationBars frame=[0,0][5,5] visible=true',
].join('\n');

test('the system bars come from the insets controller, and only the bars a finger would press stop a tap', () => {
  const bars = parseSystemBars(WINDOW);
  assert.deepEqual(bars, {
    statusBars: { left: 0, top: 0, right: 1080, bottom: 128 },
    navigationBars: { left: 0, top: 2274, right: 1080, bottom: 2400 },
  });
  // "건너뛰기" on the first-run screen sat at y 2274 on the emulator.
  assert.equal(barAt({ x: 111, y: 2274 }, bars, 'buttons'), 'the navigation bar');
  assert.equal(barAt({ x: 111, y: 2274 }, bars, 'gesture'), null);
  assert.equal(barAt({ x: 111, y: 2273 }, bars, 'buttons'), null);
  assert.equal(barAt({ x: 500, y: 60 }, bars, 'gesture'), 'the status bar');
  // A hidden bar has an empty frame.
  assert.equal(barAt({ x: 0, y: 0 }, { statusBars: { left: 0, top: 0, right: 0, bottom: 0 } }, 'gesture'), null);
  assert.deepEqual(parseSystemBars('no insets here'), {});
  // A hidden bar or keyboard is left out; a shown keyboard is there, but no tap or bar test looks at it.
  const typing = WINDOW.replace('type=ime frame=[0,1395][1080,2400] visible=false', 'type=ime frame=[0,1395][1080,2400] visible=true')
    .replace('type=statusBars frame=[0,0][1080,128] visible=true', 'type=statusBars frame=[0,0][1080,128] visible=false');
  assert.deepEqual(parseSystemBars(typing), {
    navigationBars: { left: 0, top: 2274, right: 1080, bottom: 2400 }, ime: { left: 0, top: 1395, right: 1080, bottom: 2400 },
  });
  assert.deepEqual(barsOver({ left: 0, top: 1500, right: 1080, bottom: 1600 }, { ime: { left: 0, top: 1395, right: 1080, bottom: 2400 } }), []);
  // Tabs that end where the bar starts, rounded a pixel into it, are clear with slack; 60 px in is not.
  const nav = { navigationBars: { left: 0, top: 1017, right: 2400, bottom: 1080 } };
  assert.deepEqual(barsOver({ left: 0, top: 860, right: 2400, bottom: 1018 }, nav), ['navigationBars']);
  assert.deepEqual(barsOver({ left: 0, top: 860, right: 2400, bottom: 1018 }, nav, 2), []);
  assert.deepEqual(barsOver({ left: 0, top: 920, right: 2400, bottom: 1078 }, nav, 2), ['navigationBars']);
});

test('the bars become insets per side, upright and turned', () => {
  const upright = { width: 1080, height: 2400 };
  assert.deepEqual(barSides(parseSystemBars(WINDOW), upright), { top: 128, right: 0, bottom: 126, left: 0 });
  // Turned with buttons: the navigation bar on the right, the status bar on top.
  const turned = { statusBars: { left: 0, top: 0, right: 2400, bottom: 63 }, navigationBars: { left: 2274, top: 0, right: 2400, bottom: 1080 } };
  assert.deepEqual(barSides(turned, { width: 2400, height: 1080 }), { top: 63, right: 126, bottom: 0, left: 0 });
  // Turned the other way: the bar on the left.
  assert.deepEqual(barSides({ navigationBars: { left: 0, top: 0, right: 126, bottom: 1080 } }, { width: 2400, height: 1080 }), { top: 0, right: 0, bottom: 0, left: 126 });
  // Gesture navigation, turned: a thin bar along the bottom.
  assert.deepEqual(barSides({ navigationBars: { left: 0, top: 1017, right: 2400, bottom: 1080 }, ime: { left: 0, top: 500, right: 2400, bottom: 1080 } }, { width: 2400, height: 1080 }),
    { top: 0, right: 0, bottom: 63, left: 0 });
});

test('logcat: the app\'s own lines are kept and crashes are found', () => {
  const lines = [
    '11-25 01:57:47.438  1985  2056 I RustStdoutStderr: Lifecycle: 시스템 트레이를 만들지 못했습니다: 휴대폰 앱에는 시스템 트레이가 없습니다.',
    '11-25 01:57:48.000   612   700 E AndroidRuntime: FATAL EXCEPTION: main (another app)',
    '11-25 01:57:49.000   612   700 I ActivityManager: Start proc 2218:io.github.eflat4617.ohmyrhythm/u0a190',
    "11-25 01:57:50.000  2218  2237 I RustStdoutStderr: thread 'main' panicked at src/lib.rs:1:1:",
    '11-25 01:57:51.000  2218  2218 F libc    : Fatal signal 6 (SIGABRT), code -1 in tid 2218',
    '11-25 01:57:52.000   700   700 E ActivityManager: ANR in io.github.eflat4617.ohmyrhythm',
    '--------- beginning of crash',
  ];
  const { kept, problems } = scanLogcat(lines.join('\n'), { pids: new Set([1985, 2218]), packageName: NAMESPACE });
  assert.deepEqual(kept, [lines[0], lines[2], lines[3], lines[4], lines[5]]);
  assert.equal(problems.length, 3);
  assert.match(problems[0], /panicked at/);
  assert.match(problems[1], /Fatal signal 6/);
  assert.match(problems[2], /ANR in/);
  assert.deepEqual(scanLogcat(lines[1], { pids: new Set([1985]), packageName: NAMESPACE }), { kept: [], problems: [] });
});

test('am start reports the launch time; the lock is the one scripts/android.mjs takes', () => {
  assert.equal(launchTime('Starting: Intent { cmp=x/.MainActivity }\nStatus: ok\nLaunchState: COLD\nActivity: x/.MainActivity\nTotalTime: 2786\nWaitTime: 2790\nComplete\n'), 2786);
  assert.equal(launchTime('Status: ok\n'), null);
  assert.equal(lockPath({ HOME: '/home/u' }), '/home/u/.cache/omr-android.lock');
  assert.equal(lockPath({ HOME: '/home/u', XDG_CACHE_HOME: '/c' }), '/c/omr-android.lock');
  // Same path as the build script's lock (scripts/android.mjs main).
  assert.match(read('scripts/android.mjs'), /join\(env\.XDG_CACHE_HOME \|\| join\(env\.HOME \|\| homedir\(\), '\.cache'\), 'omr-android\.lock'\)/);
});

test('notifications: native nodes by attribute, the app\'s alarms and notifications in dumpsys', () => {
  const xml = '<hierarchy><node index="0" text="ALLOW" resource-id="com.android.permissioncontroller:id/permission_allow_button" bounds="[133,1240][947,1386]" />'
    + '<node text="DONT ALLOW" resource-id="com.android.permissioncontroller:id/permission_deny_button" bounds="[133,1397][947,1543]" />'
    + '<node text="곧 시작하는 블록" bounds="[0,0][0,0]" /><node text="곧 시작하는 블록" bounds="[160,420][700,470]" /></hierarchy>';
  assert.deepEqual(nodeCentre(xml, /permission_allow_button/), { x: 540, y: 1313 });
  // An empty frame is skipped.
  assert.deepEqual(nodeCentre(xml, /text="곧 시작하는 블록"/), { x: 430, y: 445 });
  assert.equal(nodeCentre(xml, /text="없음"/), null);
  const alarmSample = "Pending alarm batches: 12\n  Batch{3c0 num=1 start=463151 end=463151 flgs=0x5}:\n    RTC_WAKEUP #5: Alarm{d79b2df type 0 origWhen 1795547400000 whenElapsed 463151 io.github.eflat4617.ohmyrhythm}\n      tag=*walarm*:io.github.eflat4617.ohmyrhythm/app.tauri.notification.TimedNotificationPublisher\n      type=RTC_WAKEUP origWhen=2026-11-25 04:10:00.000 window=0 exactAllowReason=policy_permission repeatInterval=0 count=0 flags=0x5\n      policyWhenElapsed: requester=+7m1s326ms app_standby=-125ms device_idle=-- battery_saver=-125ms\n      whenElapsed=+7m1s326ms maxWhenElapsed=+7m1s326ms\n    ELAPSED #6: Alarm{1a2b3c type 3 origWhen 900000 whenElapsed 900000 android}\n      tag=*alarm*:com.android.server.SomeTimer\n      type=ELAPSED origWhen=+15m0s0ms window=+1m0s0ms repeatInterval=0 count=0 flags=0x0\n    RTC #7: Alarm{9eed173 type 1 origWhen 1795557300000 whenElapsed 10363151 io.github.eflat4617.ohmyrhythm.validation}\n      type=RTC origWhen=2026-11-25 06:55:00.000 window=0 repeatInterval=0 count=0 flags=0x1";
  const alarms = packageAlarms(alarmSample, NAMESPACE);
  assert.equal(alarms.length, 1);
  assert.match(alarms[0], /^RTC_WAKEUP #5: Alarm\{/);
  assert.match(alarms[0], /origWhen=2026-11-25 04:10:00\.000 window=0 exactAllowReason=policy_permission/);
  assert.doesNotMatch(alarms[0], /SomeTimer/);
  // The validation build's alarm is its own.
  assert.deepEqual(packageAlarms(alarmSample, NAMESPACE + VALIDATION_SUFFIX).map((alarm) => alarm.split(' | ')[0]),
    ['RTC #7: Alarm{9eed173 type 1 origWhen 1795557300000 whenElapsed 10363151 io.github.eflat4617.ohmyrhythm.validation}']);
  const notificationSample = "  Notification List:\n    NotificationRecord(0x06c7e1bc: pkg=io.github.eflat4617.ohmyrhythm user=UserHandle{0} id=181609050 tag=null importance=4 key=0|io.github.eflat4617.ohmyrhythm|181609050|null|10151: Notification(channel=planner shortcut=null contentView=null vibrate=null sound=null defaults=0 flags=ONLY_ALERT_ONCE color=0x00000000 vis=PRIVATE))\n      uid=10151 userId=0\n      extras={\n                android.title=String (곧 시작하는 블록)\n                android.text=String (작업 환경과 자료 준비하기 · 오전 4:30–오전 5:00)\n      }\n    NotificationRecord(0x0aa: pkg=com.android.emulator.radio.config user=UserHandle{0} id=1 tag=null importance=2 key=0|x|1|null|1000: Notification(channel=serial))\n      extras={\n                android.title=String (Serial console enabled)\n      }";
  const posted = packageNotifications(notificationSample, NAMESPACE);
  assert.equal(posted.length, 1);
  assert.match(posted[0], /channel=planner/);
  assert.match(posted[0], /android\.title=String \(곧 시작하는 블록\)/);
  assert.doesNotMatch(posted[0], /Serial console/);
  assert.deepEqual(packageNotifications(notificationSample, NAMESPACE + VALIDATION_SUFFIX), []);
});

test('restore and exit: FORTIFY aborts of the app by thread, and how Zygote saw the process end', () => {
  const log = [
    '11-25 05:30:01.120  4242  4242 I RustStdoutStderr: 복원을 준비했습니다',
    '11-25 05:30:01.410  4242  4301 F libc    : FORTIFY: pthread_mutex_lock called on a destroyed mutex (0x7a1c3e5a10)',
    '11-25 05:30:01.411  4242  4290 F libc    : FORTIFY: pthread_mutex_lock called on a destroyed mutex (0x7a1c3e5a10)',
    '11-25 05:30:01.412  5151  5151 F libc    : FORTIFY: another app',
    '11-25 05:30:01.500   612   612 I Zygote  : Process 4242 exited cleanly (0)',
    '11-25 05:31:02.000   612   612 I Zygote  : Process 4343 exited due to signal 6 (Aborted)',
  ].join('\n');
  assert.deepEqual(fortifyLines(log, new Set([4242])), [
    { pid: 4242, tid: 4301, text: 'FORTIFY: pthread_mutex_lock called on a destroyed mutex (0x7a1c3e5a10)' },
    { pid: 4242, tid: 4290, text: 'FORTIFY: pthread_mutex_lock called on a destroyed mutex (0x7a1c3e5a10)' },
  ]);
  assert.deepEqual(fortifyLines(log, new Set([1])), []);
  assert.equal(processExit(log, 4242), 'cleanly (0)');
  assert.equal(processExit(log, 4343), 'due to signal 6 (Aborted)');
  assert.equal(processExit(log, 424), null);
  for (const scenario of ['files', 'config', 'restore']) assert.ok(SCENARIOS.includes(scenario), scenario);
});

test('the native dialog: its words and the button a finger presses, not the page behind it', () => {
  const dump = '<?xml version=\'1.0\' encoding=\'UTF-8\' standalone=\'yes\' ?><hierarchy rotation="0">'
    + '<node index="0" text="" resource-id="" class="android.widget.FrameLayout" package="io.github.eflat4617.ohmyrhythm" bounds="[0,0][1080,2400]">'
    + '<node index="0" text="" resource-id="" class="android.webkit.WebView" package="io.github.eflat4617.ohmyrhythm" bounds="[0,0][1080,2400]" />'
    + '<node index="0" text="Rhythm" resource-id="android:id/alertTitle" class="android.widget.TextView" package="io.github.eflat4617.ohmyrhythm" bounds="[100,900][980,980]" />'
    + '<node index="1" text="서버 http://127.0.0.1:4591의 자료와 합칩니다.&#10;&#10;계속할까요? &quot;합치기&quot;" resource-id="android:id/message" class="android.widget.TextView" package="io.github.eflat4617.ohmyrhythm" bounds="[100,1000][980,1300]" />'
    + '<node index="2" text="취소" resource-id="android:id/button2" class="android.widget.Button" package="io.github.eflat4617.ohmyrhythm" bounds="[500,1350][700,1450]" />'
    + '<node index="3" text="합치기" resource-id="android:id/button1" class="android.widget.Button" package="io.github.eflat4617.ohmyrhythm" bounds="[720,1350][960,1450]" />'
    + '</node></hierarchy>';
  const nodes = nativeNodes(dump);
  assert.equal(nodes.length, 6);
  assert.deepEqual(nodes[5].centre, { x: 840, y: 1400 });
  assert.deepEqual(nativeDialog(dump, '합치기'), {
    title: 'Rhythm', message: '서버 http://127.0.0.1:4591의 자료와 합칩니다.\n\n계속할까요? "합치기"', button: { x: 840, y: 1400 },
  });
  assert.deepEqual(nativeDialog(dump, '취소').button, { x: 600, y: 1400 });
  // The message names the button too, but only a Button is pressed; no dialog yet is null.
  assert.equal(nativeDialog(dump, '계속할까요?'), null);
  assert.equal(nativeDialog('<hierarchy rotation="0"></hierarchy>', '합치기'), null);
});

test('m1 runs the Linux development app beside the emulator on a port of its own', () => {
  assert.ok(SCENARIOS.includes('m1'));
  assert.equal(parseArgs(['--scenario', 'm1']).scenario, 'm1');
  const desktop = read('scripts/real-app-check.mjs');
  assert.match(desktop, /\['core', 'phase3', 'phase4', 'sync', 'account', 'campus', 'account-ai', 'm1', 'ai', 'notifications', 'local-ai', 'secrets', 'tray', 'gnome'\]/);
  // The Linux check's own scenarios take 4471 and up (sync: two drivers and a server at +20).
  assert.ok(M1_DESKTOP_PORT > 4471 + 20 && M1_DESKTOP_PORT < 65535 - 20);
});

test('rendezvous: each side waits for the other\'s point and stops when the other stops', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'rendezvous-test-'));
  try {
    const phone = rendezvous(dir, 'phone', 'desktop');
    const desktop = rendezvous(dir, 'desktop', 'phone');
    desktop.signal('server', { port: 4591, code: 'ABCDE-FGHJK' });
    assert.deepEqual(await phone.wait('server', { timeout: 1000, interval: 10 }), { port: 4591, code: 'ABCDE-FGHJK' });
    assert.equal(phone.reached('planned'), false);
    // Written whole: no temporary file is left beside the point.
    assert.deepEqual(readdirSync(dir).sort(), ['desktop-server.json']);
    assert.equal(rendezvousFile(dir, 'desktop', 'server'), join(dir, 'desktop-server.json'));
    // A point not reached in time names what was awaited.
    await assert.rejects(phone.wait('planned', { timeout: 30, interval: 10 }), /did not reach "planned"/);
    // A side that stops ends the other's wait at once, with its reason.
    const waiting = desktop.wait('phone-merged', { timeout: 60000, interval: 10 });
    phone.fail('첫 실행: The keyboard did not come up');
    await assert.rejects(waiting, /The phone side stopped before "phone-merged": 첫 실행: The keyboard did not come up/);
    assert.equal(desktop.stopped(), '첫 실행: The keyboard did not come up');
    phone.fail('the phone side ended');
    assert.equal(desktop.stopped(), '첫 실행: The keyboard did not come up', 'the first reason stays');
    assert.equal(phone.stopped(), null);
    for (const bad of ['Server', 'a b', '../x', '', 'x--y']) assert.throws(() => desktop.signal(bad), /lowercase words/);
    assert.throws(() => desktop.signal('failed'), /fail\(\)/);
    assert.throws(() => rendezvous(dir, 'phone', 'phone'), /different names/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('live: parts in order in one run, on the emulator or a phone, with what they read named once', () => {
  const emulator = ['--scenario', 'live', '--network-approved'];
  const phone = ['--device', 'R5CX', ...emulator];
  assert.ok(SCENARIOS.includes('live'));
  assert.deepEqual(LIVE_PARTS, ['look', 'account', 'feed', 'cards', 'notice', 'studium', 'picker', 'ai', 'campus', 'campus-watch', 'reads', 'reminder', 'numbers']);
  assert.deepEqual(parseArgs([...phone, '--part', 'look', '--fresh']).parts, ['look']);
  const many = parseArgs([...emulator, '--part', 'feed,notice,studium,ai,campus', '--key-file', '/tmp/key', '--login-file', '/tmp/login', '--clear-after']);
  assert.deepEqual(many.parts, ['feed', 'notice', 'studium', 'ai', 'campus']);
  assert.equal(many.fresh, false);
  assert.equal(many.clearAfter, true);
  assert.equal(parseArgs([...emulator, '--part', 'feed,notice', '--fresh']).fresh, true);
  // The app has no pairing (DECISIONS U48): the part that paired with a one-space server and its inputs are gone.
  assert.throws(() => parseArgs([...emulator, '--part', 'sync', '--fresh']), /needs --part/);
  assert.throws(() => parseArgs([...emulator, '--part', 'feed', '--server', 'https://sync.example.ts.net']), /Unexpected argument --server/);
  assert.throws(() => parseArgs([...emulator, '--part', 'feed', '--code-file', '/tmp/code']), /Unexpected argument --code-file/);
  const refused = [
    [['--scenario', 'live', '--part', 'feed'], /--network-approved/],
    [[...emulator], /needs --part/],
    [[...emulator, '--part', 'everything'], /needs --part/],
    [[...emulator, '--part', 'notice,feed'], /in the order/],
    [[...emulator, '--part', 'feed,feed'], /in the order/],
    [['--part', 'feed'], /go with --scenario live/],
    [['--clear-after'], /go with --scenario live/],
    [[...emulator, '--part', 'look'], /clean profile: --fresh/],
    [[...emulator, '--part', 'look,account', '--fresh', '--server-env', '/tmp/server.env', '--invite-env', '/tmp/invite.env', '--password-file', '/tmp/password'], /first in their run/],
    [[...emulator, '--part', 'ai'], /needs --key-file/],
    [[...emulator, '--part', 'campus'], /needs --login-file/],
    [[...emulator, '--part', 'feed', '--key-file', '/tmp/key'], /--key-file goes with/],
    [[...emulator, '--part', 'feed', '--login-file', '/tmp/login'], /--login-file goes with/],
  ];
  for (const [argv, said] of refused) assert.throws(() => parseArgs(argv), said, argv.join(' '));
});

test('live on a phone (Z8): campus-watch starts clean with the login file, reads follows it in the same run', () => {
  const phone = ['--device', 'R5CX', '--scenario', 'live', '--network-approved'];
  const watch = parseArgs([...phone, '--part', 'campus-watch,reads', '--fresh', '--login-file', '/tmp/login']);
  assert.deepEqual(watch.parts, ['campus-watch', 'reads']);
  assert.equal(watch.loginFile, '/tmp/login');
  assert.deepEqual(parseArgs([...phone, '--part', 'look,feed,cards,studium,picker,numbers', '--fresh']).parts, ['look', 'feed', 'cards', 'studium', 'picker', 'numbers']);
  assert.deepEqual(parseArgs([...phone, '--part', 'reminder']).parts, ['reminder']);
  const refused = [
    [[...phone, '--part', 'campus-watch', '--login-file', '/tmp/login'], /clean profile: --fresh/],
    [[...phone, '--part', 'feed,campus-watch', '--fresh', '--login-file', '/tmp/login'], /first in their run/],
    [[...phone, '--part', 'campus-watch', '--fresh'], /--part campus-watch needs --login-file/],
    [[...phone, '--part', 'reads'], /reads goes after campus-watch/],
    [[...phone, '--part', 'cards', '--login-file', '/tmp/login'], /--login-file goes with --part campus or campus-watch/],
  ];
  for (const [argv, said] of refused) assert.throws(() => parseArgs(argv), said, argv.join(' '));
});

test('networkKind: the default network\'s transport and address families, never an address', () => {
  const dumpsys = [
    'Active default network: 188',
    '  NetworkAgentInfo{network{100}  ni{MOBILE[LTE] CONNECTED extra: ims} lp{{InterfaceName: rmnet_data0 LinkAddresses: [ 2001:db8::1/64 ] Nat64Prefix: 64:ff9b::/96 Stacked: [[ {InterfaceName: v4-rmnet_data0 LinkAddresses: [ 192.0.0.4/32 ]} ]]}}  nc{[ Transports: CELLULAR Capabilities: IMS]}',
    '  NetworkAgentInfo{network{181}  ni{VPN CONNECTED extra: VPN:com.tailscale.ipn} lp{{InterfaceName: tun1 LinkAddresses: [ 100.64.0.1/32 ]}}  nc{[ Transports: WIFI|VPN ]}',
    '  NetworkAgentInfo{network{188}  ni{WIFI CONNECTED extra: } lp{{InterfaceName: wlan0 LinkAddresses: [ fe80::1/64,2001:db8::2/64,192.168.0.5/24 ] DnsAddresses: [ /192.168.0.1 ]}}  nc{[ Transports: WIFI Capabilities: INTERNET]}',
  ].join('\n');
  assert.deepEqual(networkKind(dumpsys), { transport: 'WIFI', ipv4: true, ipv6: true, nat64: false });
  assert.deepEqual(networkKind(dumpsys.replace('Active default network: 188', 'Active default network: 100')), { transport: 'CELLULAR', ipv4: false, ipv6: true, nat64: true });
  assert.deepEqual(networkKind(dumpsys.replace('Active default network: 188', 'Active default network: 7')), { transport: 'unknown', ipv4: false, ipv6: false, nat64: false });
  assert.equal(networkKind('Active default network: none\n'), null);
  assert.ok(!JSON.stringify(networkKind(dumpsys)).includes('192.168'));
});

test('campusKind and importPhases: an import\'s steps as kinds, course names left out', () => {
  assert.equal(campusKind('확률과 통계 강좌를 확인하고 있습니다. (2/5)'), '강좌 확인 (2/5)');
  assert.equal(campusKind('동기화를 준비하고 있습니다.'), '동기화를 준비하고 있습니다.');
  assert.equal(campusKind('사이버캠퍼스: 확률과 통계: 공지 게시일을 확인하지 못했습니다.', ['확률과 통계', '통계']), '사이버캠퍼스: ‹강좌›: 공지 게시일을 확인하지 못했습니다.');
  assert.equal(campusKind('‘중간고사 안내’ 관심 있음으로 표시했습니다.'), '‘…’ 관심 있음으로 표시했습니다.');
  assert.equal(campusKind(null), '');
  const phases = importPhases([
    { t: 0.1, kind: '동기화를 준비하고 있습니다.' }, { t: 1.2, kind: '사이버캠퍼스에 로그인하고 있습니다.' }, { t: 2.2, kind: '사이버캠퍼스에 로그인하고 있습니다.' },
    { t: 3.3, kind: '강좌 확인 (1/2)' }, { t: 40.4, kind: '강좌 확인 (2/2)' }, { t: 71.5, kind: '동기화 작업이 끝났습니다. 정보원별 결과를 확인해 주세요.' },
  ]);
  assert.deepEqual(phases.map((phase) => phase.at), [0.1, 1.2, 3.3, 40.4, 71.5]);
  assert.equal(phases[3].kind, '강좌 확인 (2/2)');
});

test('live on a phone (Z11): account joins the desktop\'s Rhythm 계정 from a clean profile, with its three files named once', () => {
  const phone = ['--device', 'R5CX', '--scenario', 'live', '--network-approved'];
  const files = ['--server-env', '/tmp/server.env', '--invite-env', '/tmp/invite.env', '--password-file', '/tmp/password'];
  const joined = parseArgs([...phone, '--part', 'account', '--fresh', ...files]);
  assert.deepEqual(joined.parts, ['account']);
  assert.deepEqual([joined.serverEnv, joined.inviteEnv, joined.passwordFile, joined.forgetLogin], ['/tmp/server.env', '/tmp/invite.env', '/tmp/password', false]);
  assert.deepEqual(joined.accountSteps, ACCOUNT_DEFAULT_STEPS);
  assert.deepEqual(ACCOUNT_DEFAULT_STEPS, ['lists', 'classes', 'attachment', 'push', 'chatgpt']);
  assert.deepEqual(parseArgs([...phone, '--part', 'account', '--fresh', ...files, '--account-steps', 'push,chatgpt']).accountSteps, ['push', 'chatgpt']);
  assert.equal(parseArgs([...phone, '--part', 'account,numbers', '--fresh', ...files, '--forget-login']).forgetLogin, true);
  const refused = [
    [[...phone, '--part', 'account', ...files], /clean profile: --fresh/],
    [[...phone, '--part', 'look,account', '--fresh', ...files], /first in their run/],
    [[...phone, '--part', 'account', '--fresh', ...files.slice(2)], /needs --server-env/],
    [[...phone, '--part', 'account', '--fresh', ...files.slice(0, 2), ...files.slice(4)], /needs --invite-env/],
    [[...phone, '--part', 'account', '--fresh', ...files.slice(0, 4)], /needs --password-file/],
    [[...phone, '--part', 'feed', '--server-env', '/tmp/server.env'], /--server-env goes with --part account/],
    [[...phone, '--part', 'feed', '--forget-login'], /--forget-login goes with --part account/],
    [[...phone, '--part', 'feed', '--account-steps', 'push'], /--account-steps goes with --part account/],
    [[...phone, '--part', 'account', '--fresh', ...files, '--account-steps', 'push,everything'], /--account-steps takes/],
  ];
  for (const [argv, said] of refused) assert.throws(() => parseArgs(argv), said, argv.join(' '));
});

test('live on a phone (Z12): account takes feed, capture and pushes when named, pushes after push and with the desktop\'s --rendezvous', () => {
  const phone = ['--device', 'R5CX', '--scenario', 'live', '--network-approved', '--part', 'account', '--fresh',
    '--server-env', '/tmp/server.env', '--invite-env', '/tmp/invite.env', '--password-file', '/tmp/password'];
  assert.deepEqual(ACCOUNT_STEPS, ['lists', 'classes', 'attachment', 'push', 'feed', 'capture', 'pushes', 'chatgpt']);
  for (const name of ACCOUNT_DEFAULT_STEPS) assert.ok(ACCOUNT_STEPS.includes(name), name);
  const both = parseArgs([...phone, '--account-steps', 'push,feed,capture,pushes', '--rendezvous', '/tmp/rv']);
  assert.deepEqual([both.accountSteps, both.rendezvous, both.pushStates], [['push', 'feed', 'capture', 'pushes'], '/tmp/rv', ['behind', 'killed']]);
  assert.deepEqual(parseArgs([...phone, '--account-steps', 'push,pushes', '--rendezvous', '/tmp/rv', '--push-states', 'killed']).pushStates, ['killed']);
  assert.equal(parseArgs([...phone, '--account-steps', 'feed,capture']).rendezvous, null);
  const refused = [
    [[...phone, '--account-steps', 'push,pushes'], /pushes needs --rendezvous/],
    [[...phone, '--account-steps', 'feed,pushes', '--rendezvous', '/tmp/rv'], /pushes needs push/],
    [[...phone, '--account-steps', 'push', '--rendezvous', '/tmp/rv'], /--rendezvous goes with --part account --account-steps pushes/],
    [[...phone, '--rendezvous', '/tmp/rv'], /--rendezvous goes with/],
    [[...phone, '--account-steps', 'push', '--push-states', 'killed'], /--push-states goes with --account-steps pushes/],
    [[...phone, '--account-steps', 'push,pushes', '--rendezvous', '/tmp/rv', '--push-states', 'asleep'], /--push-states takes behind and killed/],
  ];
  for (const [argv, said] of refused) assert.throws(() => parseArgs(argv), said, argv.join(' '));
});

test('the invitation file: Z12\'s names first, else Z11\'s, and a file with neither names only the names', () => {
  assert.deepEqual(inviteFileValue('RHYTHM_Z12_ACCOUNT=jiho\nRHYTHM_Z11_ACCOUNT=minji\n', 'ACCOUNT'), { tag: 'Z12', value: 'jiho' });
  assert.deepEqual(inviteFileValue('export RHYTHM_Z11_INVITE="ABCDE-FGHJK"\n', 'INVITE'), { tag: 'Z11', value: 'ABCDE-FGHJK' });
  assert.throws(() => inviteFileValue('RHYTHM_Z10_ACCOUNT=secret-value\n', 'ACCOUNT'), (error) => /No RHYTHM_Z12_ACCOUNT or RHYTHM_Z11_ACCOUNT/.test(error.message) && !error.message.includes('secret-value'));
});

test('a notification record: a push by its id in PushNotifier\'s range, else the app\'s own; its channel, title and post time', () => {
  const record = (id, channel, title) => '  NotificationRecord(0x0e5f1c2a: pkg=io.github.eflat4617.ohmyrhythm.validation user=UserHandle{0} id=' + id
    + ' tag=null importance=3 key=0|io.github.eflat4617.ohmyrhythm.validation|' + id + '|null|10644: Notification(channel=' + channel + ' shortcut=null contentView=null vibrate=null sound=null defaults=0x0 flags=AUTO_CANCEL color=0x00000000 vis=PRIVATE))\n'
    + '      uid=10644 userId=0\n      postTime=1764201234567\n      extras={\n        android.title=String (' + title + ')\n        android.text=String (본문)\n      }';
  assert.deepEqual(notificationOf(record(-1342177281, 'planner', '다시 맞추기 제안')), { id: -1342177281, push: true, channel: 'planner', title: '다시 맞추기 제안', posted: 1764201234567 });
  assert.equal(notificationOf(record(PUSH_IDS.lowest, 'notices', '새 소식')).push, true);
  assert.equal(notificationOf(record(PUSH_IDS.lowest - 1, 'background', 'Rhythm')).push, false);
  assert.equal(notificationOf(record(PUSH_IDS.highest + 1, 'planner', '곧 시작하는 블록')).push, false);
  assert.equal(notificationOf(record(42, 'planner', '곧 시작하는 블록')).push, false);
  assert.equal(notificationOf('no record here'), null);
});

test('an env file\'s value: quotes taken off, a password keeps its spaces, a missing one names only the name', () => {
  assert.equal(envFileValue('A=1\nRHYTHM_SERVER_HOST= rhythm.example.com \n', 'RHYTHM_SERVER_HOST'), 'rhythm.example.com');
  assert.equal(envFileValue('export RHYTHM_Z11_ACCOUNT="minji"\r\n', 'RHYTHM_Z11_ACCOUNT'), 'minji');
  assert.equal(envFileValue("RHYTHM_X_PASSWORD=' a b '\n", 'RHYTHM_X_PASSWORD'), ' a b ');
  assert.throws(() => envFileValue('RHYTHM_SERVER_HOST=\nOTHER=secret-value\n', 'RHYTHM_SERVER_HOST'), (error) => /No RHYTHM_SERVER_HOST/.test(error.message) && !error.message.includes('secret-value'));
});

test('account: the app\'s loopback listener from /proc/net/tcp, and its uid\'s network policy from dumpsys netpolicy', () => {
  const tcp = [
    '  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode',
    '   0: 0100007F:A1B2 00000000:0000 0A 00000000:00000000 00:00000000 00000000 10644        0 81234 1 0000000000000000 100 0 0 10 0',
    '   1: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000 10233        0 81235 1 0000000000000000 100 0 0 10 0',
    '   2: 0100007F:C350 0100007F:A1B2 01 00000000:00000000 00:00000000 00000000 10644        0 81236 1 0000000000000000 100 0 0 10 0',
    '   3: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000 10644        0 81237 1 0000000000000000 100 0 0 10 0',
  ].join('\n');
  // Only its own LISTEN socket on 127.0.0.1: not another uid's, not a connection, not one on every address.
  assert.deepEqual(loopbackListening(tcp, 10644), [0xA1B2]);
  assert.deepEqual(loopbackListening(tcp, 10999), []);
  // The connections to that port by their client port, from either side's entry, never the listener itself.
  assert.deepEqual(loopbackPeers(tcp, 0xA1B2), [0xC350]);
  assert.deepEqual(loopbackPeers(tcp + '\n   4: 0100007F:A1B2 0100007F:C351 06 00000000:00000000 03:00000000 00000000     0        0 0 3', 0xA1B2), [0xC350, 0xC351]);
  assert.deepEqual(loopbackPeers(tcp, 0x1F90), []);
  const policy = [
    'Status for known UIDs:',
    '  UID=10233 state={procState=TOP seq=4} blocked_state={blocked=NONE,allowed=FOREGROUND,effective=NONE}',
    '  UID=10644 state={procState=LAST seq=9} blocked_state={blocked=APP_BACKGROUND,allowed=NONE,effective=APP_BACKGROUND|RESTRICTED_MODE}',
    '  UID=106440 state={procState=TOP seq=1}',
  ].join('\n');
  assert.deepEqual(uidPolicy(policy, 10644), { procState: 'LAST', blocked: 'APP_BACKGROUND', allowed: 'NONE', effective: 'APP_BACKGROUND|RESTRICTED_MODE' });
  assert.deepEqual(uidPolicy(policy, 10233), { procState: 'TOP', blocked: 'NONE', allowed: 'FOREGROUND', effective: 'NONE' });
  assert.equal(uidPolicy(policy, 10645), null);
});

test('the Cybercampus login file: its two lines, quotes taken off, nothing else read', () => {
  assert.deepEqual(readLogin('RHYTHM_CYBERCAMPUS_ID=20261234\nRHYTHM_CYBERCAMPUS_PASSWORD="p=a ss"\n'), { id: '20261234', password: 'p=a ss' });
  assert.deepEqual(readLogin("# a comment\r\nRHYTHM_CYBERCAMPUS_ID='20261234'\r\nRHYTHM_CYBERCAMPUS_PASSWORD=word\r\n"), { id: '20261234', password: 'word' });
  for (const text of ['', 'RHYTHM_CYBERCAMPUS_ID=20261234\n', 'RHYTHM_CYBERCAMPUS_PASSWORD=word\n', 'ID=1\nPASSWORD=2\n']) {
    assert.throws(() => readLogin(text), /lacks one of its two lines; nothing sent/);
  }
});

test('a phone runs no scenario that changes its settings, reboots it or seeds its data; the emulator no live part', () => {
  const validation = NAMESPACE + VALIDATION_SUFFIX;
  for (const scenario of ['insets', 'notifications', 'm1', 'files', 'config', 'restore', 'a-scenario-added-later']) {
    assert.throws(() => devicePlan({ emulator: false, packageName: validation, networkApproved: true, scenario }), /the emulator only/);
    assert.deepEqual(devicePlan({ emulator: true, packageName: validation, scenario }), { clear: true, airplane: true, settings: true });
  }
  assert.deepEqual(PHONE_SCENARIOS, ['smoke', 'screens', 'live']);
  for (const scenario of PHONE_SCENARIOS) {
    assert.ok(SCENARIOS.includes(scenario));
    assert.deepEqual(devicePlan({ emulator: false, packageName: validation, networkApproved: true, scenario }), { clear: false, airplane: false, settings: false });
  }
  assert.throws(() => devicePlan({ emulator: true, packageName: validation, scenario: 'live' }), /--network-approved/);
  // DECISIONS U33: live on the emulator keeps the profile unless the part starts clean, with the network on for the run.
  assert.deepEqual(devicePlan({ emulator: true, packageName: validation, networkApproved: true, scenario: 'live' }), { clear: false, airplane: false, settings: true });
  assert.deepEqual(devicePlan({ emulator: true, packageName: validation, networkApproved: true, fresh: true, scenario: 'live' }), { clear: true, airplane: false, settings: true });
});

test('on a phone a screenshot is of the app itself and of nothing private', () => {
  const app = NAMESPACE + VALIDATION_SUFFIX;
  assert.equal(phoneShot({ phone: false, front: 'com.example.launcher', packageName: app }), true);
  assert.equal(phoneShot({ phone: false, front: app, packageName: app, hidden: true }), false);
  assert.equal(phoneShot({ phone: true, front: app, packageName: app }), true);
  assert.equal(phoneShot({ phone: true, front: app, packageName: app, hidden: true }), false);
  for (const front of ['com.sec.android.app.launcher', 'com.android.intentresolver', 'com.google.android.documentsui', null]) {
    assert.equal(phoneShot({ phone: true, front, packageName: app }), false, String(front));
  }
});

test('what the run writes leaves the server, the code and the key out', () => {
  const hidden = ['https://sync.example.ts.net:8443', 'sync.example.ts.net', 'ABCDE-FGHJK', 'abc'];
  const said = redact('paired with https://sync.example.ts.net:8443 (sync.example.ts.net) using ABCDE-FGHJK, abc stays', hidden);
  assert.equal(said, 'paired with ' + SECRET_MARK + ' (' + SECRET_MARK + ') using ' + SECRET_MARK + ', abc stays');
  assert.equal(redact(42, hidden), '42');
});

test('the credential store is counted by service, never by its entries\' names', () => {
  const xml = '<?xml version="1.0" encoding="utf-8" standalone="yes" ?>\n<map>\n'
    + '    <string name="20261234&#65279;@&#65279;io.github.eflat4617.ohmyrhythm.cybercampus">AAAA</string>\n'
    + '    <string name="https://sync.example.ts.net&#65279;@&#65279;io.github.eflat4617.ohmyrhythm.device-sync">BBBB</string>\n'
    + '    <string name="keyring-settings">CCCC</string>\n</map>\n';
  assert.equal(keyringEntries(xml, NAMESPACE + '.cybercampus'), 1);
  assert.equal(keyringEntries(xml, NAMESPACE + '.device-sync'), 1);
  assert.equal(keyringEntries(xml, NAMESPACE + '.assistant'), 0);
  assert.equal(keyringEntries('', NAMESPACE + '.cybercampus'), 0);
});

test('logcat: a native library that does not load is a crash too', () => {
  const line = '11-25 10:02:11.123  4321  4321 E AndroidRuntime: java.lang.UnsatisfiedLinkError: dlopen failed: library "librhythm_lib.so" not found';
  assert.deepEqual(scanLogcat(line, { pids: new Set([4321]), packageName: NAMESPACE }).problems, [line]);
});

test('the arm64 library: where the native loader took it from, for the app process only', () => {
  const lines = [
    '11-25 10:29:37.163 13950 13950 D nativeloader: Load /data/app/~~x==/io.github.eflat4617.ohmyrhythm.validation-y==/base.apk!/lib/arm64-v8a/librhythm_lib.so using class loader ns clns-9 (caller=/data/app/~~x==/base.apk!classes9.dex): ok',
    '11-25 10:29:37.221 13950 13950 D nativeloader: Load base.apk!/lib/arm64-v8a/libwebviewchromium.so using class loader ns clns-10 (caller=/data/app/webview/base.apk): ok',
  ];
  assert.equal(nativeLoad(lines.join('\n'), 13950), 'base.apk!/lib/arm64-v8a/librhythm_lib.so');
  assert.equal(nativeLoad(lines.join('\n'), 4242), null);
  assert.equal(nativeLoad(lines[0].replace(': ok', ': dlopen failed'), 13950), null);
  assert.equal(nativeLoad(lines[1], 13950), null);
});

test('background-measure takes --minutes for each of on and off, and no other scenario does', () => {
  assert.ok(SCENARIOS.includes('background') && SCENARIOS.includes('background-measure'));
  assert.equal(parseArgs(['--scenario', 'background-measure']).minutes, 60);
  assert.equal(parseArgs(['--scenario', 'background-measure', '--minutes', '5']).minutes, 5);
  for (const argv of [['--scenario', 'background-measure', '--minutes', '0'], ['--scenario', 'background-measure', '--minutes', '1.5'],
    ['--scenario', 'background-measure', '--minutes', '181'], ['--scenario', 'background', '--minutes', '5'], ['--minutes', '5']]) {
    assert.throws(() => parseArgs(argv), /--minutes/, argv.join(' '));
  }
});

// From dumpsys activity services on the emulator (Android 16), the app's foreground service.
const SERVICES = `ACTIVITY MANAGER SERVICES (dumpsys activity services)
  User 0 active services:
  * ServiceRecord{e63cc50 u0 io.github.eflat4617.ohmyrhythm/.BackgroundService c:io.github.eflat4617.ohmyrhythm}
    intent={cmp=io.github.eflat4617.ohmyrhythm/.BackgroundService}
    packageName=io.github.eflat4617.ohmyrhythm
    startForegroundCount=1
    isForeground=true foregroundId=-1610612736 types=0x00000001 foregroundNoti=Notification(channel=background shortcut=null contentView=null vibrate=null sound=null defaults=0 flags=ONGOING_EVENT|NO_CLEAR|FOREGROUND_SERVICE color=0x00000000 category=service vis=PUBLIC)
    createTime=-556ms startingBgTimeout=--

  * ServiceRecord{314e1c2 u0 io.github.eflat4617.ohmyrhythm/org.chromium.content.app.SandboxedProcessService0:0 c:io.github.eflat4617.ohmyrhythm}
    intent={cmp=io.github.eflat4617.ohmyrhythm/org.chromium.content.app.SandboxedProcessService0:0}
    isForeground=false foregroundId=0 types=0x00000000
`;

test('background: the app\'s service in dumpsys activity services, foreground and of type dataSync', () => {
  assert.deepEqual(parseServices(SERVICES, 'io.github.eflat4617.ohmyrhythm'), { running: true, foreground: true, types: 1 });
  // The WebView's sandboxed service of the same package is not it; another package has none.
  const sandboxOnly = SERVICES.split('\n\n')[1];
  assert.deepEqual(parseServices(sandboxOnly, 'io.github.eflat4617.ohmyrhythm'), { running: false, foreground: null, types: null });
  assert.equal(parseServices(SERVICES, 'io.github.eflat4617.ohmyrhythm.validation').running, false);
  // The .validation build keeps the class in the app module's namespace.
  const validation = SERVICES.replace('u0 io.github.eflat4617.ohmyrhythm/.BackgroundService', 'u0 io.github.eflat4617.ohmyrhythm.validation/io.github.eflat4617.ohmyrhythm.BackgroundService');
  assert.equal(parseServices(validation, 'io.github.eflat4617.ohmyrhythm.validation').running, true);
  // Before Android 14 the record had no caller.
  assert.equal(parseServices(SERVICES.replace(' c:io.github.eflat4617.ohmyrhythm}', '}'), 'io.github.eflat4617.ohmyrhythm').running, true);
});

// From dumpsys batterystats <package> on the emulator, with a wake lock and a wake-up alarm in
// AOSP's form (a 5-minute run had none: the first wake comes after 15).
const BATTERY = `  UID u0a151: 0.00404 bg: 0.00404
      cpu=0.00404 cpu:bg=0.00404
  UID 1000: 0.00315 bg: 0.00315
  u0a150:
    Total cpu time: u=9s 0ms s=1s 0ms
  u0a151:
    Wake lock Rhythm:background: 3m 0s 0ms partial (2 times) max=90000 actual=180013 realtime
    Wake lock *alarm*: 120ms partial (2 times) max=60 realtime
    Wakeup alarm *walarm*:io.github.eflat4617.ohmyrhythm/.BackgroundWake: 2 times
    Wakeup alarm *walarm*:app.tauri.notification: 1 times
    Foreground services: 5m 0s 265ms realtime (0 times) (running)
    Fg Service for: 5m 0s 265ms
    Total running: 5m 0s 265ms
    Total cpu time: u=2s 62ms s=383ms
    Wi-Fi network: 1.50KB received, 512B sent (packets 3 received, 2 sent)
    Proc io.github.eflat4617.ohmyrhythm:
      CPU: 1s 690ms usr + 420ms krn ; 0ms fg

Per process state tracking available: true
`;

test('background-measure: the app\'s numbers in batterystats and netstats, and their differences', () => {
  assert.equal(durationMs('5m 0s 265ms'), 300265);
  assert.equal(durationMs('1h 2m 3s 4ms'), 3723004);
  assert.equal(durationMs('1d 0ms'), 86400000);
  assert.equal(durationMs('--'), null);
  assert.equal(byteSize('1.50KB'), 1536);
  assert.equal(byteSize('512B'), 512);
  assert.equal(byteSize('n/a'), null);
  assert.equal(uidLabel(10151), 'u0a151');
  assert.deepEqual(parseBatteryStats(BATTERY, 10151), {
    found: true, wakeLockMs: 180000, wakeLocks: 2, wakeupAlarms: 2, allWakeupAlarms: 3, foregroundServiceMs: 300265,
    cpuMs: 2445, networkBytes: 2048, powerMah: 0.00404,
  });
  const none = parseBatteryStats(BATTERY, 10149);
  assert.equal(none.found, false);
  assert.equal(none.cpuMs, null);
  assert.equal(none.powerMah, null);
  // dumpsys netstats detail: the history of a network, and the kernel's count of everything (the loopback too).
  const netstats = [
    'UID stats:',
    '  ident=[{type=WIFI, ratType=COMBINED, wifiNetworkKey=null, metered=false, defaultNetwork=true}] uid=10151 set=DEFAULT tag=0x0',
    '    NetworkStatsHistory: bucketDuration=7200',
    '      st=1795564800 rb=1000 rp=4 tb=300 tp=3 op=0',
    '      st=1795572000 rb=24 rp=1 tb=12 tp=1 op=0',
    '  ident=[{type=WIFI}] uid=10151 set=DEFAULT tag=0x10',
    '      st=1795564800 rb=999 rp=4 tb=999 tp=3 op=0',
    '  ident=[{type=WIFI}] uid=10150 set=DEFAULT tag=0x0',
    '      st=1795564800 rb=5 rp=1 tb=5 tp=1 op=0',
    'BPF map content:',
    '  mAppUidStatsMap:',
    '    uid rxBytes rxPackets txBytes txPackets',
    '    0 0 0 772 12',
    '    10151 2202 12 1251 18',
    '    1000 228 3 0 0',
    '  mStatsMapA:',
  ].join('\n');
  assert.deepEqual(parseNetstats(netstats, 10151), { found: true, rxBytes: 1024, txBytes: 312, mapRxBytes: 2202, mapTxBytes: 1251 });
  assert.deepEqual(parseNetstats('BPF map content:\n  mAppUidStatsMap:\n', 10151), { found: false, rxBytes: 0, txBytes: 0, mapRxBytes: null, mapTxBytes: null });
  assert.deepEqual(difference({ a: 5, b: null, c: 2.5, d: 'x' }, { a: 2, b: 1, c: 1.25 }), { a: 3, c: 1.25 });
  // A count batterystats did not list yet (zero before the window) counts from zero.
  assert.deepEqual(difference({ cpuMs: 2616, powerMah: 0.00425 }, { cpuMs: null, powerMah: null }), { cpuMs: 2616, powerMah: 0.00425 });
});

test('background: the check feed the scenario serves is the committed one, with the notices the Rust test wrote', () => {
  for (const path of ['v1/manifest.json', 'v1/manifest.json.sig', 'v1/snapshots/1.jsonl.zst', 'v2/manifest.json',
    'v2/manifest.json.sig', 'v2/snapshots/1.jsonl.zst', 'v2/segments/run-2-2.jsonl.zst']) {
    assert.ok(existsSync(join(repo, 'scripts/fixtures/check-feed', path)), path);
  }
  const rust = read('src-tauri/src/feed/tests.rs');
  assert.ok(rust.includes('const CHECK_FIRST: &str = "' + CHECK_FIRST + '";'));
  assert.ok(rust.includes('const CHECK_NEW: &str = "' + CHECK_NEW + '";'));
  assert.ok(CHECK_FEED_PORT >= 1024);
  // v2 lists the new segment; v1 does not.
  assert.match(read('scripts/fixtures/check-feed/v2/manifest.json'), /segments\/run-2-2\.jsonl\.zst/);
  assert.doesNotMatch(read('scripts/fixtures/check-feed/v1/manifest.json'), /segments\/run-2-2/);
});

test('plan, documents and release: the phone\'s own flows and a release build, on the emulator', () => {
  for (const scenario of ['plan', 'documents', 'release']) {
    assert.ok(SCENARIOS.includes(scenario), scenario);
    assert.equal(parseArgs(['--scenario', scenario]).scenario, scenario);
  }
  const script = read('scripts/android-app-check.mjs');
  // The documents scenario seeds the profile with run-as and serves the check feed: never on a phone.
  assert.match(script, /async function documentsOnPhone\(\) \{\n  if \(!plan\.clear\) throw new Error\('--scenario documents runs on the emulator only'\);/);
  // The release check needs no run-as, which a release build refuses.
  const release = script.slice(script.indexOf('async function releaseCheck()'), script.indexOf('// ---- Configuration changes'));
  assert.ok(release.length > 0);
  assert.doesNotMatch(release, /runAs\(|run-as/);
  // Every emulator run starts in airplane mode with no network up, whatever another run left.
  assert.match(script, /Active default network: /);
});

test('cards: --part cards\'s swipes on the emulator, on the check feed and notices put into the profile', async () => {
  const validation = NAMESPACE + VALIDATION_SUFFIX;
  assert.ok(SCENARIOS.includes('cards'));
  assert.equal(parseArgs(['--scenario', 'cards']).scenario, 'cards');
  // It seeds the profile with run-as: never on a phone, which takes --scenario live --part cards instead.
  assert.ok(!PHONE_SCENARIOS.includes('cards'));
  assert.throws(() => devicePlan({ emulator: false, packageName: validation, networkApproved: true, scenario: 'cards' }), /the emulator only/);
  assert.deepEqual(devicePlan({ emulator: true, packageName: validation, scenario: 'cards' }), { clear: true, airplane: true, settings: true });
  const script = read('scripts/android-app-check.mjs');
  assert.match(script, /async function cardsOnEmulator\(\) \{\n  if \(!plan\.clear\) throw new Error\('--scenario cards runs on the emulator only/);
  // The same swipes as the phone's part, and eight cards as the phone had: the feed's one and seven more.
  const scenario = script.slice(script.indexOf('async function cardsOnEmulator()'), script.indexOf("// The AI 도우미's settings for V2"));
  assert.match(scenario, /await cardSwipes\(\);/);
  assert.match(scenario, /seedNotices\(7\)/);
  assert.match(script, /async function liveCards\(\) \{\n  await step\('앱', \(\) => liveOpen\(\)\);\n  await cardSwipes\(\);/);
  const { SEEDED_NOTICES, CARD_EDGE_GUARD, systemGestureLeft } = await import('../scripts/android-app-check.mjs');
  assert.equal(new Set(SEEDED_NOTICES).size, 7);
  // The guard a slide starts inside is the card's own.
  assert.match(read('src/lib/pick-card.ts'), new RegExp('export const EDGE_GUARD = ' + CARD_EDGE_GUARD + ';'));
  // Gesture navigation's back areas, as the emulator's dumpsys window lists them (Z10): the left one's width.
  const gestures = [
    '        InsetsSource id=7ce0005 type=mandatorySystemGestures frame=[0,0][1080,160] visible=true flags= sideHint=TOP boundingRects=null',
    '        InsetsSource id=dee0004 type=systemGestures frame=[0,0][78,2400] visible=true flags= sideHint=LEFT boundingRects=null',
    '        InsetsSource id=dee0024 type=systemGestures frame=[1002,0][1080,2400] visible=true flags= sideHint=RIGHT boundingRects=null',
  ].join('\n');
  assert.equal(systemGestureLeft(gestures), 78);
  // Button navigation: none, or an empty one.
  assert.equal(systemGestureLeft('        InsetsSource id=dee0004 type=systemGestures frame=[0,0][0,0] visible=true flags='), 0);
  assert.equal(systemGestureLeft(gestures.split('\n')[0]), 0);
});

import { previewConflicts } from '../scripts/android-app-check.mjs';

test('m1: the conflicts a merge preview says it will log, read from its words', () => {
  assert.equal(previewConflicts('서버가 비어 있어 이 기기의 자료 28개를 모두 올립니다.'), 0);
  assert.equal(previewConflicts('양쪽에서 다른 항목 4개를 합칩니다. 충돌 목록에 남는 값은 없습니다.'), 0);
  assert.equal(previewConflicts('서버에만 있는 항목 2개를 이 기기에 더합니다. 이 기기의 값 1개는 서버의 값에 밀려 충돌 목록에 남고, 거기서 되돌릴 수 있습니다.'), 1);
  assert.equal(previewConflicts('이 기기의 값 1,204개는 서버의 값에 밀려 충돌 목록에 남고, 거기서 되돌릴 수 있습니다. 서버에서 지운 항목 3개는 이 기기에서도 지웁니다. 지워지는 이 기기의 항목 2개는 충돌 목록에 내용이 남지만 되살리지는 않습니다.'), 1206);
  // The words come from src/lib/device-sync.ts; a change there must change the reading here.
  const words = read('src/lib/device-sync.ts');
  assert.ok(words.includes('`이 기기의 값 ${count(values)}는'));
  assert.ok(words.includes('`지워지는 이 기기의 항목 ${count(preview.deleted_conflicts)}는'));
  assert.ok(read('scripts/real-app-check.mjs').includes("return number(/이 기기의 값 ([\\d,]+)개/) + number(/지워지는 이 기기의 항목 ([\\d,]+)개/);"));
});

test('the emulator\'s default network, from dumpsys connectivity', () => {
  assert.equal(defaultNetwork('Current state:\n  Active default network: 101\n  Current network preferences:'), '101');
  assert.equal(defaultNetwork('Current state:\n  Active default network: none\n'), null);
  assert.equal(defaultNetwork(''), null);
});

import { FCM_RECEIVER, PUSH_CHECK_RECEIVER, PUSH_GOLDEN, manifestPermissions, metaValue, pushDelivery, sealPush } from '../scripts/android-app-check.mjs';

test('push: a meta-data value and the permissions from aapt2\'s xmltree', () => {
  const xmltree = [
    '      E: uses-permission (line=11)',
    '        A: http://schemas.android.com/apk/res/android:name(0x01010003)="android.permission.INTERNET" (Raw: "android.permission.INTERNET")',
    '      E: uses-permission (line=48)',
    '        A: http://schemas.android.com/apk/res/android:name(0x01010003)="com.google.android.c2dm.permission.RECEIVE" (Raw: "com.google.android.c2dm.permission.RECEIVE")',
    '          E: meta-data (line=147)',
    '            A: http://schemas.android.com/apk/res/android:name(0x01010003)="firebase_messaging_auto_init_enabled" (Raw: "firebase_messaging_auto_init_enabled")',
    '            A: http://schemas.android.com/apk/res/android:value(0x01010024)=false',
    '          E: meta-data (line=160)',
    '            A: http://schemas.android.com/apk/res/android:name(0x01010003)="androidx.startup" (Raw: "androidx.startup")',
    '            A: http://schemas.android.com/apk/res/android:value(0x01010024)="androidx.startup" (Raw: "androidx.startup")',
  ].join('\n');
  assert.equal(metaValue(xmltree, 'firebase_messaging_auto_init_enabled'), 'false');
  assert.equal(metaValue(xmltree, 'androidx.startup'), 'androidx.startup');
  assert.equal(metaValue(xmltree, 'delivery_metrics_exported_to_big_query_enabled'), null);
  assert.deepEqual(manifestPermissions(xmltree), ['android.permission.INTERNET', 'com.google.android.c2dm.permission.RECEIVE']);
});

test('push: Node seals a payload byte for byte as the golden pushes, and hands it over as Google Play services does', () => {
  const golden = read(PUSH_GOLDEN).trim().split('\n').map((line) => JSON.parse(line));
  assert.equal(golden.length, 2);
  for (const line of golden) {
    const sealed = sealPush({ key: line.key, device: line.device, nonce: line.nonce, payload: line.payload });
    assert.equal(sealed.sealed, line.sealed);
    assert.deepEqual(sealed.data, line.data);
  }
  const { data } = sealPush({ key: golden[0].key, device: golden[0].device, nonce: golden[0].nonce, payload: golden[0].payload });
  const package_ = 'io.github.eflat4617.ohmyrhythm.validation';
  assert.equal(pushDelivery(package_, data, { root: true }),
    'am broadcast -n ' + package_ + '/' + FCM_RECEIVER + ' -a com.google.android.c2dm.intent.RECEIVE -f 32 --es v 1 --es c ' + data.c);
  assert.equal(pushDelivery(package_, data, { root: false }),
    'am broadcast -n ' + package_ + '/' + PUSH_CHECK_RECEIVER + ' -a io.github.eflat4617.ohmyrhythm.push.CHECK_DELIVER -f 32 --es v 1 --es c ' + data.c);
  // Nothing but the push format reaches the shell.
  assert.throws(() => pushDelivery(package_, { v: '1', c: 'a; reboot' }, { root: true }));
  assert.throws(() => pushDelivery(package_, { 'v x': '1' }, { root: true }));
  // The receivers exist where the commands name them.
  assert.match(read('src-tauri/gen/android/push/src/debug/AndroidManifest.xml'), /android:name="\.PushCheckReceiver"/);
  assert.ok(read('src-tauri/gen/android/push/src/debug/java/io/github/eflat4617/ohmyrhythm/push/PushCheckReceiver.kt').includes('"io.github.eflat4617.ohmyrhythm.push.CHECK_DELIVER"'));
  assert.ok(SCENARIOS.includes('push') && !PHONE_SCENARIOS.includes('push'));
});

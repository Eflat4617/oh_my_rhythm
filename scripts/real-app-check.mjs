#!/usr/bin/env node
// The planner's core flow in the real Linux development window
// (docs/agents/commands.md "Real app check"): a debug build of the app is driven over
// WebDriver (tauri-driver + WebKitWebDriver) in a virtual X display with a
// throwaway profile, step by step through 계획 확장 → 가용 시간 → 할 일의
// 계획 세우기 → 질문 → 단계 → 일정안 → 오늘 → 집중 → 회고, a second goal
// sharing 오늘 (D33), a shortened block, a focus from 할 일, and a normal quit
// and reopen. Each step leaves a screenshot. Not part of any test suite: it
// needs the native build and its blocks follow the wall clock, so run it before
// 21:00 local time.
//
// `--scenario phase3` walks phase 3's screens instead: a date exception, a
// weekly appointment, the AI 도우미's settings and consent (no key is saved and
// no provider is called), notes and their search, a folder and a task's
// details planned on their own, 계획 세우기 telling the AI 도우미 is not
// ready, a note linked to the goal, 틀로 저장 and the next similar title, a
// move that keeps the break rule (D37), 내 패턴, a 다시 맞추기 request
// approved, an appointment saved over a block (the 약속 dialog names the plan
// and offers its 다시 맞추기, D47) and its detection, another plan's move
// approved meanwhile (D47), the calendar, and a
// backup restored over IPC (no file dialog) with the app quit and reopened.
// It measures every <dialog> it opens.
//
// `--scenario phase4` walks phase 4's screens: a term and a timetable typed in
// over a goal already planned (the conflict notice and its 다시 맞추기, D47 and
// D48), the class in the calendar, a plan made around the classes, an exam
// added and prepared (시험 준비 → 일정안 → 승인, blocks only before it), the
// term view's weeks against counts made here, 열람실 × 집중 (the switch, the
// block popover's and the focus card's 좌석 확인 left unpressed, the mini
// window's focus line paused and resumed), 설정 › 생활 정보 before anything is
// received, and 계획 세우기 on a notice while the AI 도우미 is not ready (one
// synthetic saved notice written into the closed profile). No seat check,
// academic calendar or AI read is started.
//
// `--scenario sync` walks device sync (phase 5) between two devices on this
// machine through one Rhythm 계정 (DECISIONS U48: the app has no pairing): a
// `rhythm-sync-server` with accounts started in a temporary folder on a loopback
// port (init --accounts → serve → account add; the second app reaches it at
// 127.0.0.2 through a forwarder), and two apps with throwaway profiles side by
// side, each under its own driver, display, session bus and keyring daemon,
// each told the run's server by RHYTHM_ACCOUNT_SERVER: 계획 and a task on each,
// 초대 코드로 시작 on one and 로그인 on the other, each with 합치기 and its
// preview, 새 기기 연결 saying how to log in, the other device's tasks and focus
// session (shown as another device's, not as one left running, across a
// restart), a same-field conflict and 내 값으로 되돌리기, a deletion reaching the
// other device, 서버와 같은지 확인, a backup restored and 이 기기를 서버에 맞추기 in
// the choice dialog, another restored and 복원한 자료를 서버에 올리기 (the server
// backs up first), 로그아웃 with a task deleted meanwhile and 로그인 again (합치기
// three ways from the kept base, so the deletion holds), one device revoking the
// other from the device list (폐기됨, then 로그아웃) and 로그아웃. The dialog plugin's native confirmations are answered in the page and
// their words recorded. Nothing leaves loopback; the user's server is never
// touched.
//
// `--scenario account` walks a Rhythm 계정 (PHASE8-PLAN §2.8, task C34) with a
// real `rhythm-sync-server` in account mode in a temporary folder on a loopback
// port (init --accounts → account add → serve): 설정 › 기기 동기화's 초대 코드로
// 시작 and 합치기, 로그아웃, 로그인 and 합치기 again, 비밀번호 바꾸기 (a wrong
// current password first), and a login that takes only the new password. The
// passwords are made for the run; it checks the keyring items come and go, and
// that no file of the profile, the server or its log holds either password.
//
// `--scenario campus` walks 사이버캠퍼스 on the account's server (PHASE8-PLAN §2.2,
// §2.8, task B35): the account server in account mode with its core host, built
// with the scripted eClass (`test-eclass`) whose loopback server is the Rust
// tests' own (an ignored test that serves until killed). 초대 코드로 시작 and
// 합치기, 사이버캠퍼스 on and subscribed, 설정 › 사이버캠퍼스's 서버에 맡기기 (the app
// asks eClass nothing: no login item in the keyring), the server's 새로고침, the
// course notices and 과제·마감 on the app, a notice's attachment from the server
// with its hash, and 새로고침 with the server stopped. The app's requests other
// than loopback go to a proxy that answers nothing (it never asks eClass).
//   cargo build -p rhythm-sync-server -p rhythm-core-host --features rhythm-core-host/test-eclass
//   cargo test -p rhythm --no-default-features --features headless --no-run   # the --eclass binary
//   node scripts/real-app-check.mjs --scenario campus --eclass <target>/debug/deps/rhythm_lib-<hash>
//
// `--scenario account-ai` walks the AI 도우미 of a Rhythm 계정 (PHASE8-PLAN §2.5,
// §2.8, task C35): the account server in account mode with its core host and
// the operator's AI (`--ai-key` a made-up key in a 0600 file, `--ai-address` a
// fake OpenAI-compatible provider this script serves on loopback), 초대 코드로
// 시작 and 합치기, 설정 › AI 도우미 saying the server runs it with the shared key
// (no address, key or budget fields), consent for the server AI's host, and one
// 계획 세우기 whose 단계 나누기 the account's core runs: the draft reaches the app.
// Then ChatGPT as the account's provider: ChatGPT로 계속하기 opens "the browser"
// (an xdg-open in front of the app's PATH that only records the address, so
// nothing reaches OpenAI; requests other than loopback go to a proxy that
// answers nothing) and the pane waits for the sign-in until 취소. It checks the
// fake key is in no file of the app's profile or the server's folder and that
// the provider saw it only from the core.
//   npm run build; cargo build -p rhythm --features tauri/custom-protocol
//   cargo build -p rhythm-sync-server -p rhythm-core-host
//   node scripts/real-app-check.mjs --scenario account-ai
//
// `--scenario campus --server-env <file>` walks the same stem on the account's real server instead (task Z11,
// PHASE8-PLAN §3 M8): an approved run with real school requests. The server's
// public HTTPS host is the file's RHYTHM_SERVER_HOST; --invite-env names the account and its one-time invitation
// code (RHYTHM_Z11_ACCOUNT, RHYTHM_Z11_INVITE); --password-file keeps the account's password (made at random, 0600,
// by the first run, which redeems the code; a later run logs in with it); --login-file holds the eClass login
// (RHYTHM_CYBERCAMPUS_ID, RHYTHM_CYBERCAMPUS_PASSWORD) typed into 서버에 맡기기. No value read from these files is
// printed, written to the results or seen in a screenshot (window text holding one is blurred first), nor the names
// of courses, notices, files and tasks, which the run learns as they come: counts, times and kinds only. The app's
// clients take no proxy (`no_proxy`), so the run checks the other way that this device asks eClass nothing: no
// eClass login in its keyring and its own 사이버캠퍼스 source never attempted. --live-steps picks the steps, run in this order: start (초대 코드로 시작 or
// 로그인, 합치기, 사이버캠퍼스 and AI 분류 on), hand-over (서버에 맡기기), fetch (the server's first fetch, followed),
// lists, classes (the server's classes as they come), attachment, restart (waits while someone else restarts the
// server: the run writes <out>/restart-wanted and follows the key coming back), refresh (one more fetch), forget
// (서버에서 로그인만 지우기) and logout; all but forget by default. Task Z12 added steps that run only when named:
// second (a second profile logs in to the same account and merges; a task written on one profile is timed into the
// other's list, nobody pressing 지금 동기화), plans (two synthetic plans for pushes, with the AI 도우미 off, and the
// account's 다시 맞추기 감지 on), ai (the server's shared key: one 말로 적기 and one 단계 나누기, real calls), feed (the
// server's feed_alerts and its words) and conflicts (beside the phone's android-app-check.mjs --account-steps pushes
// through --rendezvous: an appointment over a block ahead for each push the phone is ready for, and the proposal the
// server's detection makes); restart without an eClass login on the server follows each profile's key state and its
// 서버 작업 line. The run gives the app no address: --server-env must name the one written in the app (U48), and
// --invite-env may use RHYTHM_Z12_* instead.
//   node scripts/real-app-check.mjs --scenario campus --server-env <file> --invite-env <file> --password-file <file> --login-file <file> [--live-steps <steps>] --out <dir>
//
// `--scenario m1` is the Linux half of phase 6's first stem (PHASE6-PLAN §3,
// M1), started by `scripts/android-app-check.mjs --scenario m1` with
// --rendezvous: the two scripts pass turns through that folder
// (scripts/rendezvous.mjs) while the Android app runs on the emulator beside
// this window. This side owns the sync server (loopback; the emulator reaches
// it through adb reverse) with an account whose invitation it hands to the
// phone, and plays the 노트북: it logs in to the account the phone started,
// merges and finds the phone's task, writes a plan with 직접 쓰기 whose first
// block starts in about half an hour and approves it, then reads the phone's
// finished focus and its review, renames the phone's task while the phone is
// paused (the same-field conflict lands on the phone) and logs out.
//
// `--scenario notifications` is the Linux OS notification path (DECISIONS D79,
// docs/LINUX.md): the app's private session bus also holds a test notification
// server (scripts/test-notification-server.py, never the user's), which logs
// every Notify and answers a click the script asks for. 계획 and 알림·백그라운드
// are turned on in the setup flow with the 알림 and 블록 시작 전 알림 switches,
// a plan's first block is put about a quarter of an hour ahead, and the script
// waits: no Notify before ten minutes ahead of the block, then one, whose app
// name, desktop entry, title, body and default action it reads. From 설정 the
// server's ActivationToken and ActionInvoked bring 오늘 with that block pointed
// at; a second click on the same notification does nothing (one-use token).
//
// `--scenario tray` is the Linux tray and login startup (DECISIONS D80,
// docs/LINUX.md): the app's private session bus also holds a test
// StatusNotifierWatcher with a host (scripts/test-status-notifier-host.py, never
// the user's panel), which logs the app's item and its menu and clicks a menu
// entry the script asks for. The setup flow turns on 창을 닫아도 계속 실행;
// closing the window hides it, the tray's Rhythm 열기 and a second launch bring it
// back, the host going away while it is hidden brings it back too, and the
// tray's Rhythm 종료 ends the app. Without a host the window's close quits. Login
// startup: refused in the development build (no file), then from a copy of the
// build in a temporary prefix with its desktop entry (the installed shape) the
// entry appears in the profile's XDG_CONFIG_HOME/autostart and goes away, and the
// entry's own command starts the app hidden in the tray with a host and shown
// without one.
//
// `--scenario ai` is the one real AI 도우미 check (DECISIONS U29,
// docs/agents/ai.md): the only scenario that leaves the
// machine, and only to the address it is given. It sets 설정 › AI 도우미 (address,
// model, 추론 강도, prices, the key read from --key-file, consent, a low budget),
// then presses each AI path once: 계획 세우기's AI draft with a note attached, 할 일's
// 말로 적기, 캘린더's 말로 적기 and 계획 세우기 on a synthetic public notice. It
// records times, sources, evidence, the AI 사용 기록 and the estimated spend, and
// the attempts and tokens from the closed profile (numbers only), then forgets
// the key. The key goes from the file into the key field only: it is never
// printed, logged or put on a command line, no screenshot is taken while the key
// field is on screen (dialogs and settings groups are shot as elements), and the
// run fails if any file it leaves holds the key. The key lives in the run's own
// throwaway keyring, which is deleted with the profile.
//
// `--scenario secrets` walks Secret Service (DECISIONS D78, docs/LINUX.md): with
// the run's keyring unlocked, 설정 › 사이버캠퍼스 takes a login (nothing is sent:
// eClass is never asked), an AI 도우미 key and a Rhythm 계정's token and account
// key (초대 코드로 시작 on a loopback `rhythm-sync-server` with accounts) are
// saved; the app starts again over a new session bus and keyring daemon on the
// same keyring file, as after a reboot, and finds them (the token still
// authenticates), then forgets them (로그아웃); then the keyring locked and no
// Secret Service at all, where 설정 shows why and saving a login, a key or an
// account login is refused with that reason before any request.
//
//   node scripts/real-app-check.mjs --scenario ai --key-file <path> [--base-url <url>] [--model <id>]
//        [--effort low|medium|high|none] [--prices <in,out,cached>] [--budget <daily,monthly>]
//        [--ai-steps plan,tasks,commitments,notice]
//
// `--scenario local-ai` is the Linux local AI check (DECISIONS D81, U36; docs/LINUX.md): with the
// staged llama.cpp build (node scripts/stage-llama.mjs; the build copies it beside the binary as
// llama/), 설정 › AI must offer 분류 모델 설치 with no reason; it installs the catalog's pinned model
// through that button once (639 MB from Hugging Face into the throwaway profile, so set TMPDIR to a
// disk folder), lets the real llama-server classify 18 synthetic notices seeded as Cybercampus
// notices and checks that closing the app ends the server. Only with the user's approval of the
// download. It records the times and the categories (classifications.json in --out). With
// --no-model it stops once 설정 › AI offers the button (nothing is downloaded).
//
// `--scenario gnome` runs the app in a private GNOME Shell instead of Xvfb and the test servers (DECISIONS D79,
// D80, docs/LINUX.md): gnome-shell 50 --headless --no-x11 --unsafe-mode on the launch's private bus, with the
// profile's own dconf, HOME and runtime folder, the Ubuntu session mode with Ubuntu Dock and Ubuntu
// AppIndicators. The scenario reads the shell itself (org.gnome.Shell.Eval) and clicks with a virtual pointer
// of its seat: the shell's app system knows the desktop entry (name, icon, search), a launch from the shell is
// tracked to it; through the setup flow the app's block reminder reaches the shell's notification daemon as
// Rhythm's, its banner click brings the minimized window forward on 오늘's block, a todo reminder brings a
// window from another workspace; the panel's item opens its menu, Rhythm 열기 brings the hidden and the
// minimized window forward, turning the extension off brings the hidden window back; the login entry's
// command starts hidden in the panel. Shell screenshots (NN-shell-*.png) go beside the app's. Run it with the
// installed or an unpacked package (--binary <root>/usr/bin/rhythm puts that root first in PATH and
// XDG_DATA_DIRS for the shell).
//
// `--binary <root>/usr/bin/rhythm` runs the app as the .deb lays it out (DECISIONS D82): a package
// unpacked with `dpkg-deb -x` into a temporary root, so its resources are <root>/usr/lib/Rhythm and its
// desktop entry <root>/usr/share/applications/<identifier>.desktop (docs/LINUX.md "Install package").
// The tray scenario then expects login startup to work from the start (no development-build refusal,
// no copy of its own), and local-ai --no-model checks that the llama.cpp build it finds is the
// package's.
//
//   npm run build
//   cargo build -p rhythm --features tauri/custom-protocol
//   cargo build -p rhythm-sync-server            # --scenario sync, account and secrets
//   node scripts/real-app-check.mjs [--scenario core|phase3|phase4|sync|account|notifications|secrets|tray|gnome] [--out <dir>] [--port <n>] [--binary <path>] [--server <path>] [--keep-profile]
//   node scripts/android-app-check.mjs --scenario m1   # starts this with --scenario m1 --rendezvous <dir>
//
// It never touches the real profile, keyring or desktop: WAYLAND_DISPLAY and
// the session bus are dropped, XDG folders and XDG_RUNTIME_DIR are temporary,
// dbus-run-session gives the app a private bus that activates nothing (no
// service of the desktop's starts beside the check), and a gnome-keyring-daemon
// of the run's own keeps its secrets (Secret Service, DECISIONS D78) in a login
// keyring unlocked with a throwaway password. Nothing reaches the network (no
// notice feed, Cybercampus or 열람실 is turned on).
import { spawn, spawnSync } from 'node:child_process';
import { createServer, connect } from 'node:net';
import { appendFileSync, chmodSync, closeSync, copyFileSync, existsSync, linkSync, mkdirSync, mkdtempSync, openSync, readdirSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { createHash, randomBytes } from 'node:crypto';
import { dirname, join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { rendezvous } from './rendezvous.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
const option = (name, fallback) => {
  const index = args.indexOf(name);
  return index === -1 ? fallback : args[index + 1];
};
const port = Number(option('--port', '4471'));
const binary = resolve(option('--binary', join(process.env.CARGO_TARGET_DIR ?? join(root, 'target'), 'debug', 'rhythm')));
// A temporary folder only when none is given (made here, not before: an
// unused one would be left behind).
const outOption = option('--out', null);
const out = resolve(outOption ?? mkdtempSync(join(tmpdir(), 'rhythm-real-app-')));
const keepProfile = args.includes('--keep-profile');
// `core`: phase 2's core flow; `phase3`, `phase4`: the screens of phase 3 and 4; `sync`: device sync;
// `m1`: the desktop half of phase 6's first stem, beside scripts/android-app-check.mjs.
const scenario = option('--scenario', 'core');
if (!['core', 'phase3', 'phase4', 'sync', 'account', 'campus', 'account-ai', 'm1', 'ai', 'notifications', 'local-ai', 'secrets', 'tray', 'gnome'].includes(scenario)) throw new Error('--scenario is core, phase3, phase4, sync, account, campus, account-ai, m1, ai, notifications, local-ai, secrets, tray or gnome');
// `gnome`: the app in a private GNOME Shell session instead of Xvfb (see launch()).
const gnome = scenario === 'gnome';
// The scenarios with a sync server and a device sync token in the run's keyring.
const syncing = scenario === 'sync' || scenario === 'account' || scenario === 'campus' || scenario === 'account-ai' || scenario === 'm1' || scenario === 'secrets';
// `ai`: the key file (read by the scenario only), where it goes and what it costs.
const keyFile = option('--key-file', null);
if (scenario === 'ai' && (!keyFile || !existsSync(keyFile))) throw new Error('--scenario ai needs --key-file <path>');
const aiBase = option('--base-url', 'https://opencode.ai/inference/go/openai/v1');
const aiModel = option('--model', 'deepseek-v4.1-flash');
const aiEffort = option('--effort', 'medium');
const aiPrices = option('--prices', '0.30,1.20,0.006').split(',');
const aiBudget = option('--budget', '0.2,1').split(',');
// Which AI paths to press (a rerun after a failure elsewhere leaves out the ones already checked).
const aiSteps = option('--ai-steps', 'plan,tasks,commitments,notice').split(',');
// `campus --server-env`: the account's real server (tasks Z11, Z12) and the files the run reads its values from.
const serverEnv = option('--server-env', null);
const live = scenario === 'campus' && serverEnv !== null;
const LIVE_STEPS = ['start', 'second', 'plans', 'hand-over', 'fetch', 'lists', 'classes', 'attachment', 'restart', 'refresh', 'ai', 'feed', 'conflicts', 'forget', 'logout'];
// Without --live-steps, Z11's first stem: forget and the steps Z12 added run when named.
const LIVE_DEFAULT = ['start', 'hand-over', 'fetch', 'lists', 'classes', 'attachment', 'restart', 'refresh', 'logout'];
const liveSteps = option('--live-steps', LIVE_DEFAULT.join(',')).split(',');
if (live && liveSteps.some((name) => !LIVE_STEPS.includes(name))) throw new Error('--live-steps takes ' + LIVE_STEPS.join(', '));
const inviteEnv = option('--invite-env', null);
const passwordFile = option('--password-file', null);
const loginFile = option('--login-file', null);
if (live && (!existsSync(serverEnv) || !inviteEnv || !existsSync(inviteEnv) || !passwordFile || (liveSteps.includes('hand-over') && !(loginFile && existsSync(loginFile))))) throw new Error('--scenario campus --server-env needs --invite-env, --password-file and, for hand-over, --login-file');
const serverBinary = resolve(option('--server', join(process.env.CARGO_TARGET_DIR ?? join(root, 'target'), 'debug', 'rhythm-sync-server')));
if (syncing && !live && !existsSync(serverBinary)) throw new Error('Missing ' + serverBinary + ' (cargo build -p rhythm-sync-server)');
// `campus`: the account's core host built with the scripted eClass, and the Rust test binary that serves it.
const coreHostBinary = resolve(option('--core-host', join(process.env.CARGO_TARGET_DIR ?? join(root, 'target'), 'debug', 'rhythm-core-host')));
const eclassBinary = option('--eclass', null);
if (scenario === 'campus' && !live && (!existsSync(coreHostBinary) || !eclassBinary || !existsSync(eclassBinary))) throw new Error('--scenario campus needs the core host built with test-eclass (--core-host <path>) and --eclass <the rhythm test binary with headless>');
// `account-ai`: the core host as it is built.
if (scenario === 'account-ai' && !existsSync(coreHostBinary)) throw new Error('Missing ' + coreHostBinary + ' (cargo build -p rhythm-core-host)');
const rendezvousDir = option('--rendezvous', null);
if (scenario === 'm1' && !rendezvousDir) throw new Error('--scenario m1 runs beside scripts/android-app-check.mjs --scenario m1, which passes --rendezvous <dir>');
if (live && liveSteps.includes('conflicts') && !rendezvousDir) throw new Error('--live-steps conflicts runs beside the phone\'s android-app-check.mjs --part account --account-steps pushes: --rendezvous <dir>, the same for both');

if (process.platform !== 'linux') throw new Error('The real-app check runs the Linux development build only.');
const tauriDriver = [join(homedir(), '.cargo', 'bin', 'tauri-driver'), '/usr/local/bin/tauri-driver', '/usr/bin/tauri-driver'].find(existsSync);
for (const [what, found] of [[binary, existsSync(binary)], ['tauri-driver (cargo install tauri-driver)', tauriDriver], ['/usr/bin/WebKitWebDriver', existsSync('/usr/bin/WebKitWebDriver')]]) {
  if (!found) throw new Error('Missing ' + what);
}
for (const tool of ['xvfb-run', 'dbus-run-session', 'gnome-keyring-daemon', 'busctl', 'xdotool', 'python3', ...(scenario === 'tray' ? ['xwininfo'] : []), ...(gnome ? ['gnome-shell', 'gdbus', 'dconf', 'gsettings'] : [])]) {
  if (spawnSync('which', [tool]).status !== 0) throw new Error('Missing ' + tool);
}
mkdirSync(out, { recursive: true });

// The app keeps logins, keys and the sync token in Secret Service on Linux (credential_store_linux.rs).
// Each session bus gets a gnome-keyring-daemon of the run's own before the driver starts: its login
// keyring (in the profile's XDG_DATA_HOME) unlocked with the profile's throwaway password, left
// locked, or no daemon at all (`keyring`: unlocked, locked, none). Its control socket is in the
// launch's own XDG_RUNTIME_DIR, so the user's daemon is never reached.
const KEYRING_START = [
  'case "$RHYTHM_KEYRING" in',
  '  unlocked) printf %s "$RHYTHM_KEYRING_PASSWORD" | gnome-keyring-daemon --unlock --components=secrets >/dev/null || exit 90 ;;',
  '  locked) gnome-keyring-daemon --start --components=secrets >/dev/null || exit 90 ;;',
  'esac',
  'unset RHYTHM_KEYRING RHYTHM_KEYRING_PASSWORD',
  'exec "$@"',
].join('\n');
// The private session bus can activate nothing: only what a launch starts itself is on it. An activated
// service would inherit this bus and the check's display, and the xdg-desktop-portal WebKitGTK activates
// is where a remote-desktop service that restarts when a new portal appears (seen with RustDesk) would
// take its session from, cutting a remote session.
const noActivation = (home) => '<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">\n'
  + '<busconfig><type>session</type><keep_umask/><listen>unix:tmpdir=' + home + '</listen><auth>EXTERNAL</auth>'
  + '<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>\n';
let launches = 0;

// `--scenario gnome` runs the app in a private GNOME Shell instead of Xvfb: gnome-shell --headless
// (mutter's virtual monitor, Wayland only: --no-x11 starts no Xwayland) on the launch's private bus,
// with --unsafe-mode so that the scenario can read the shell's own state (org.gnome.Shell.Eval) and
// take its screenshots. The shell's dconf, HOME and XDG folders are the profile's; the Ubuntu session
// mode with Ubuntu Dock and Ubuntu AppIndicators (the user's panel), the other mode extensions off.
const GNOME_DISPLAY = 'rhythm-check';
const SESSION_IDENTIFIER = JSON.parse(readFileSync(join(root, 'src-tauri', 'tauri.conf.json'), 'utf8')).identifier;
// A package unpacked with dpkg-deb -x (--binary <root>/usr/bin/rhythm): the shell finds its desktop
// entry, icons and `rhythm` before the installed package's.
const GNOME_PACKAGE_ROOT = binary !== '/usr/bin/rhythm' && binary.endsWith('/usr/bin/rhythm')
  && existsSync(join(dirname(dirname(binary)), 'share', 'applications', SESSION_IDENTIFIER + '.desktop'))
  ? dirname(dirname(dirname(binary))) : null;
// gnome-shell starts the input method daemon itself when no systemd unit does (none answers on the
// private bus). A remote-desktop service may read its session from the newest process of that name,
// as from the newest xdg-desktop-portal (seen with RustDesk): the session's PATH is every /usr/bin
// program but that one.
function gnomeBin(home) {
  const bin = join(home, 'bin');
  mkdirSync(bin, { recursive: true });
  for (const name of readdirSync('/usr/bin')) {
    if (name !== 'ibus-daemon') try { symlinkSync(join('/usr/bin', name), join(bin, name)); } catch {}
  }
  return bin;
}
// The shell's settings, compiled into the profile's dconf database before it starts: no welcome tour,
// no idle lock or blanking, no location lookups, and of the Ubuntu mode's extensions only the dock and
// AppIndicators.
function gnomeSettings(home) {
  const source = join(home, 'dconf-source');
  mkdirSync(source, { recursive: true });
  mkdirSync(join(home, 'config', 'dconf'), { recursive: true });
  writeFileSync(join(source, '00-rhythm-check'), [
    '[org/gnome/shell]',
    "welcome-dialog-last-shown-version='999'",
    "disabled-extensions=['ding@rastersoft.com', 'snapd-prompting@canonical.com', 'snapd-search-provider@canonical.com', 'web-search-provider@ubuntu.com', 'tiling-assistant@ubuntu.com']",
    '', '[org/gnome/desktop/session]', 'idle-delay=uint32 0',
    '', '[org/gnome/desktop/screensaver]', 'lock-enabled=false', 'idle-activation-enabled=false',
    '', '[org/gnome/desktop/lockdown]', 'disable-lock-screen=true',
    '', '[org/gnome/system/location]', 'enabled=false', '',
  ].join('\n'));
  const compiled = spawnSync('dconf', ['compile', join(home, 'config', 'dconf', 'user'), source], { encoding: 'utf8' });
  if (compiled.status !== 0) throw new Error('dconf compile: ' + compiled.stderr);
}
// Starts the shell's dconf service and the shell, waits for its Wayland socket, starts its notifications
// service, then the driver.
const GNOME_START = [
  '/usr/libexec/dconf-service >"$RHYTHM_GNOME_LOG.dconf" 2>&1 &',
  'env -u WAYLAND_DISPLAY gnome-shell --headless --no-x11 --unsafe-mode --mode=ubuntu --virtual-monitor 1440x900 --wayland-display "$WAYLAND_DISPLAY" >"$RHYTHM_GNOME_LOG" 2>&1 &',
  'i=0; while [ ! -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; do i=$((i+1)); [ $i -gt 150 ] && exit 91; sleep 0.2; done',
  // org.freedesktop.Notifications is the shell's notifications service (a D-Bus activated gjs program in
  // the desktop's session), which hands each notification to gnome-shell.
  'gjs -m /usr/share/gnome-shell/org.gnome.Shell.Notifications >"$RHYTHM_GNOME_LOG.notifications" 2>&1 &',
  'unset RHYTHM_GNOME_LOG',
  'exec "$@"',
].join('\n');

// What the notifications scenario's test server logs: one JSON object per line.
const NOTIFY_LOG = join(out, 'notify-server.jsonl');
if (scenario === 'notifications') rmSync(NOTIFY_LOG, { force: true });
// What the tray scenario's test StatusNotifierWatcher logs.
const TRAY_LOG = join(out, 'tray-host.jsonl');
if (scenario === 'tray') rmSync(TRAY_LOG, { force: true });

// One app under WebDriver: its throwaway profile (`home`, to start it again on the same one), the
// environment of everything it starts, and its tauri-driver with its own virtual display, private
// session bus and keyring daemon.
function launch(label, driverPort, { home = null, password = null, keyring = 'unlocked' } = {}) {
  home ??= mkdtempSync(join(tmpdir(), 'rhythm-real-app-profile-'));
  password ??= randomBytes(18).toString('hex');
  launches += 1;
  const runtime = join(home, 'run-' + launches);
  mkdirSync(runtime, { mode: 0o700 });
  const environment = {
    ...process.env, GDK_BACKEND: 'x11', GTK_USE_PORTAL: '0', NO_AT_BRIDGE: '1',
    XDG_DATA_HOME: join(home, 'data'), XDG_CONFIG_HOME: join(home, 'config'), XDG_CACHE_HOME: join(home, 'cache'),
    XDG_RUNTIME_DIR: runtime, RHYTHM_KEYRING: keyring, RHYTHM_KEYRING_PASSWORD: password,
  };
  // The tray scenario writes login entries: a temporary HOME as well, should anything read it.
  if (scenario === 'tray') {
    environment.HOME = join(home, 'home');
    mkdirSync(environment.HOME, { recursive: true });
  }
  for (const name of ['WAYLAND_DISPLAY', 'DBUS_SESSION_BUS_ADDRESS', 'GNOME_KEYRING_CONTROL', 'SSH_AUTH_SOCK']) delete environment[name];
  // 사이버캠퍼스 on the scripted account server: a proxy that answers nothing, for anything but loopback. Only a
  // guard: the app's clients take no proxy (`no_proxy`); that it asks eClass nothing rests on its having no eClass
  // login (the scenario checks its keyring).
  if (scenario === 'campus' && !live) Object.assign(environment, { HTTPS_PROXY: 'http://127.0.0.1:9', https_proxy: 'http://127.0.0.1:9', HTTP_PROXY: 'http://127.0.0.1:9', http_proxy: 'http://127.0.0.1:9', NO_PROXY: '127.0.0.1,localhost', no_proxy: '127.0.0.1,localhost' });
  // The account's AI: "the browser" only records what ChatGPT로 계속하기 opens, and anything but loopback goes nowhere.
  if (scenario === 'account-ai') {
    const bin = join(home, 'bin');
    mkdirSync(bin, { recursive: true });
    writeFileSync(join(bin, 'xdg-open'), '#!/bin/sh\nprintf \'%s\\n\' "$1" >> \'' + join(home, 'opened.txt') + '\'\n', { mode: 0o700 });
    Object.assign(environment, { PATH: bin + ':' + environment.PATH, BROWSER: join(bin, 'xdg-open'),
      HTTPS_PROXY: 'http://127.0.0.1:9', https_proxy: 'http://127.0.0.1:9', HTTP_PROXY: 'http://127.0.0.1:9', http_proxy: 'http://127.0.0.1:9', NO_PROXY: '127.0.0.1,localhost', no_proxy: '127.0.0.1,localhost' });
  }
  // The Rhythm 계정 server a development build logs in to instead of the one written in the app
  // (device_sync/origin.rs's RHYTHM_ACCOUNT_SERVER, DECISIONS U48: the screen has no address field): the run's own
  // server on loopback, the second app's through 127.0.0.2 (a device keeps its token under the origin). With
  // `campus --server-env` (the account's real server) no override at all: the app goes to the address written in it,
  // which the run checked is --server-env's (task Z12), and each app keeps its token in its own run's keyring.
  if (syncing && !live) environment.RHYTHM_ACCOUNT_SERVER = 'http://' + (label === 'b' ? '127.0.0.2' : '127.0.0.1') + ':' + (port + 20);
  // The local AI check downloads a model: its home is temporary too.
  if (scenario === 'local-ai') { environment.HOME = join(home, 'home'); mkdirSync(environment.HOME, { recursive: true }); }
  if (gnome) {
    // The private shell's session: only the locale and user of this one and the launch's own folders,
    // nothing of the desktop's session (its bus, display, systemd unit or logind session).
    const kept = Object.entries(environment).filter(([name]) => /^(LANG|LANGUAGE|LC_[A-Z_]+|USER|LOGNAME|USERNAME|SHELL|TERM|TMPDIR|XDG_DATA_DIRS|XDG_CONFIG_DIRS|GTK_USE_PORTAL|NO_AT_BRIDGE|XDG_(DATA|CONFIG|CACHE)_HOME|XDG_RUNTIME_DIR|RHYTHM_KEYRING(_PASSWORD)?)$/.test(name));
    for (const name of Object.keys(environment)) delete environment[name];
    Object.assign(environment, Object.fromEntries(kept), {
      HOME: join(home, 'home'), XDG_STATE_HOME: join(home, 'state'),
      GDK_BACKEND: 'wayland', WAYLAND_DISPLAY: GNOME_DISPLAY, XDG_SESSION_TYPE: 'wayland',
      XDG_CURRENT_DESKTOP: 'ubuntu:GNOME', XDG_SESSION_DESKTOP: 'ubuntu', DESKTOP_SESSION: 'ubuntu',
      // Names no logind session: without it the shell would follow the user's own graphical session
      // (its Lock signals, and the LockedHint it sets when it locks).
      XDG_SESSION_ID: 'rhythm-real-app-check',
      PATH: [GNOME_PACKAGE_ROOT && join(GNOME_PACKAGE_ROOT, 'usr', 'bin'), gnomeBin(home), '/usr/sbin'].filter(Boolean).join(':'),
      RHYTHM_GNOME_LOG: join(out, 'gnome-shell' + (launches > 1 ? '-' + launches : '') + '.log'),
    });
    if (GNOME_PACKAGE_ROOT) environment.XDG_DATA_DIRS = join(GNOME_PACKAGE_ROOT, 'usr', 'share') + ':' + (environment.XDG_DATA_DIRS || '/usr/local/share:/usr/share');
    mkdirSync(environment.HOME, { recursive: true });
    if (!existsSync(join(home, 'config', 'dconf', 'user'))) gnomeSettings(home);
  }
  const path = join(out, (label ? 'driver-' + label : 'driver') + (launches > 1 ? '-' + launches : '') + '.log');
  const handle = openSync(path, 'w');
  writeFileSync(join(home, 'session-bus.conf'), noActivation(home));
  const bus = ['--config-file=' + join(home, 'session-bus.conf')];
  // The notifications scenario puts its test notification server on the same private bus first.
  // The tray scenario puts its test StatusNotifierWatcher there.
  const server = scenario === 'notifications'
    ? ['python3', '-I', join(root, 'scripts', 'test-notification-server.py'), '--log', NOTIFY_LOG, '--control', join(home, 'notify-control.jsonl'), '--']
    : scenario === 'tray'
      ? ['python3', '-I', join(root, 'scripts', 'test-status-notifier-host.py'), '--log', TRAY_LOG, '--control', join(home, 'tray-control.jsonl'), '--']
      : [];
  const display = gnome ? ['sh', '-c', GNOME_START, 'sh'] : ['xvfb-run', '-a', '-s', '-screen 0 1440x900x24'];
  const command = ['dbus-run-session', ...bus, '--', 'sh', '-c', KEYRING_START, 'sh', ...server, ...display, tauriDriver,
    '--port', String(driverPort), '--native-port', String(driverPort + 1), '--native-driver', '/usr/bin/WebKitWebDriver'];
  const child = spawn(command[0], command.slice(1), { env: environment, detached: true, stdio: ['ignore', handle, handle] });
  // The app's environment does not carry the password (KEYRING_START unsets it).
  delete environment.RHYTHM_KEYRING_PASSWORD;
  return { label, profile: home, password, keyring, env: environment, driver: child, log: handle, logPath: path, base: 'http://127.0.0.1:' + driverPort, session: null };
}
const devices = [launch(scenario === 'sync' ? 'a' : '', port)];
let current = devices[0];
let { profile, env, logPath, base } = current;
// Points the WebDriver helpers at another app (the sync scenario's second device).
function use(device) {
  current.session = session;
  current = device;
  ({ profile, env, logPath, base } = device);
  session = device.session;
}
const ELEMENT = 'element-6066-11e4-a52e-4f735466cecf';
let session = null;
const results = [];
let shots = 0;

async function wd(method, path, body) {
  const response = await fetch(base + path, { method, headers: { 'content-type': 'application/json' }, body: body === undefined ? undefined : JSON.stringify(body) });
  const json = await response.json();
  if (json.value?.error) throw new Error(path + ': ' + json.value.error + ': ' + json.value.message);
  return json.value;
}
const run = (script, values = []) => wd('POST', '/session/' + session + '/execute/sync', { script, args: values });
const runAsync = (script, values = []) => wd('POST', '/session/' + session + '/execute/async', { script, args: values });
// A planner command over the app's own IPC, to check what the screens show.
const ipc = async (command, payload = {}) => {
  const result = await runAsync('const [c, a] = arguments; const done = arguments[arguments.length - 1]; window.__TAURI_INTERNALS__.invoke(c, a).then((ok) => done({ ok }), (err) => done({ err }));', [command, payload]);
  if ('err' in result) throw new Error(command + ': ' + JSON.stringify(result.err));
  return result.ok;
};

async function shot(name) {
  // The AI check never shoots the window while the API key field is on screen.
  if (scenario === 'ai' && await run(KEY_FIELD_SHOWN).catch(() => true)) return null;
  shots += 1;
  const file = join(out, String(shots).padStart(2, '0') + '-' + name + '.png');
  // The live run blurs what holds a value it keeps out of its records (the server's host, the account, names).
  if (live) await run(MASK, [hidden]);
  try {
    writeFileSync(file, Buffer.from(await wd('GET', '/session/' + session + '/screenshot'), 'base64'));
  } finally {
    if (live) await run(UNMASK).catch(() => {});
  }
  return file;
}

// The visible element of selector whose accessible name (aria-label, label or text) is name.
const FIND = 'const [selector, name, exact, within, index] = arguments;'
  + 'const root = within ? document.querySelector(within) : document; if (!root) return null;'
  + 'const label = (e) => (e.getAttribute("aria-label") || (e.labels && e.labels[0] && e.labels[0].textContent) || e.textContent || "").replace(/\\s+/g, " ").trim();'
  + 'const shown = (e) => !!(e.offsetWidth || e.offsetHeight || e.getClientRects().length);'
  + 'return [...root.querySelectorAll(selector)].filter(shown).filter((e) => exact ? label(e) === name : label(e).includes(name))[index] || null;';
async function find(selector, name, { exact = true, within = null, index = 0, timeout = 8000 } = {}) {
  const until = Date.now() + timeout;
  for (;;) {
    const element = await run(FIND, [selector, name, exact, within, index]);
    if (element) return element;
    if (Date.now() > until) throw new Error('Not found: ' + selector + ' "' + name + '"' + (within ? ' in ' + within : ''));
    await sleep(200);
  }
}
const click = async (selector, name, options) => wd('POST', '/session/' + session + '/element/' + (await find(selector, name, options))[ELEMENT] + '/click', {});
const type = async (element, text) => wd('POST', '/session/' + session + '/element/' + element[ELEMENT] + '/value', { text });
// Sets a field as typing would, for inputs WebKitWebDriver cannot type into (dates) or text with capitals.
const fill = (element, value) => run('const [e, v] = arguments; const proto = e.tagName === "TEXTAREA" ? HTMLTextAreaElement.prototype : e.tagName === "SELECT" ? HTMLSelectElement.prototype : HTMLInputElement.prototype;'
  + 'Object.getOwnPropertyDescriptor(proto, "value").set.call(e, v); e.dispatchEvent(new Event("input", { bubbles: true })); e.dispatchEvent(new Event("change", { bubbles: true }));', [element, value]);
// Picks an option of the index-th visible select named label by clicking it.
async function choose(label, value, { within = 'body', index = 0 } = {}) {
  const until = Date.now() + 8000;
  for (;;) {
    const choice = await run('const [label, value, within, index] = arguments;'
      + 'const shown = (e) => !!(e.offsetWidth || e.offsetHeight || e.getClientRects().length);'
      + 'const name = (s) => (s.getAttribute("aria-label") || (s.labels && s.labels[0] && [...s.labels[0].childNodes].filter((n) => n !== s && !(n.contains && n.contains(s))).map((n) => n.textContent).join("")) || "").replace(/\\s+/g, " ").trim();'
      + 'const select = [...document.querySelector(within).querySelectorAll("select")].filter(shown).filter((s) => label === null || name(s) === label)[index];'
      + 'return select ? [...select.options].find((o) => o.value === String(value)) || null : null;', [label, value, within, index]);
    if (choice) return wd('POST', '/session/' + session + '/element/' + choice[ELEMENT] + '/click', {});
    if (Date.now() > until) throw new Error('No option ' + value + ' in ' + label);
    await sleep(200);
  }
}
const text = (selector) => run('return [...document.querySelectorAll(arguments[0])].map((e) => e.textContent.replace(/\\s+/g, " ").trim()).join("\\n");', [selector]);
async function waitText(selector, wanted, timeout = 8000) {
  const until = Date.now() + timeout;
  for (;;) {
    const seen = await text(selector);
    if (seen.includes(wanted)) return seen;
    if (Date.now() > until) throw new Error('"' + wanted + '" not in ' + selector + (live ? '' : ': ' + seen.slice(0, 400)));
    await sleep(200);
  }
}
const field = (label, within = 'body') => find('input, textarea, select', label, { within });
const DIALOG = 'dialog[open]';
const POPOVER = '[popover]:popover-open';
// Lets a dialog's or popover's opening motion end before a screenshot.
const settle = () => sleep(700);

// A failed step stops the run, unless it is soft: a check whose failure the
// later steps do not depend on (a known defect, say) is recorded and the run goes on.
async function step(name, action, { soft = false } = {}) {
  try {
    const detail = shown(await action());
    results.push({ step: name, ok: true, detail: detail ?? '' });
    console.log('✓ ' + name + (detail ? ' — ' + detail : ''));
  } catch (error) {
    const said = shown(String(error.message ?? error));
    results.push({ step: name, ok: false, detail: said });
    console.log('✗ ' + name + ' — ' + said);
    // In the GNOME session a window hidden in the tray has no surface, and WebDriver's screenshot of it never
    // answers: the shell's screenshot stands in.
    let mapped = true;
    if (gnome) try { mapped = windows().windows.length > 0; } catch {}
    if (session && mapped) await shot('FAILED-' + name.replace(/[^\p{L}\p{N}]+/gu, '-')).catch(() => {});
    if (gnome) try { shellShot('FAILED-' + name.replace(/[^\p{L}\p{N}]+/gu, '-').slice(0, 40)); } catch {}
    if (!soft) throw error;
  }
}

async function open(application = binary) {
  const created = await wd('POST', '/session', { capabilities: { alwaysMatch: { 'tauri:options': { application } } } });
  session = created.sessionId;
  const url = await wd('GET', '/session/' + session + '/url');
  if (url.startsWith('http://localhost:1420')) throw new Error('The binary loads the dev server: build it with --features tauri/custom-protocol.');
  await waitText('body', 'Rhythm', 15000);
}

// The app's main X window, and the display it is on (read from the app's own environment). With two
// apps running, the one whose profile is the current device's.
const environOf = (pid) => {
  try {
    return Object.fromEntries(readFileSync('/proc/' + pid + '/environ', 'utf8').split('\0').filter(Boolean).map((line) => [line.slice(0, line.indexOf('=')), line.slice(line.indexOf('=') + 1)]));
  } catch { return {}; }
};
function appWindow(exe = binary, args = '') {
  const pids = spawnSync('pgrep', ['-f', '^' + exe + args + '$'], { encoding: 'utf8' }).stdout.trim().split('\n').filter(Boolean)
    .filter((pid) => environOf(pid).XDG_DATA_HOME === env.XDG_DATA_HOME);
  if (pids.length !== 1) throw new Error('Expected one app process, found ' + pids.length);
  const environ = environOf(pids[0]);
  const display = { ...env, DISPLAY: environ.DISPLAY, XAUTHORITY: environ.XAUTHORITY };
  // xdotool matches names without case, and GTK keeps a small "rhythm" leader window too.
  const ids = spawnSync('xdotool', ['search', '--pid', pids[0], '--name', 'Rhythm'], { env: display, encoding: 'utf8' }).stdout.trim().split('\n').filter(Boolean);
  const id = ids.find((candidate) => spawnSync('xdotool', ['getwindowname', candidate], { env: display, encoding: 'utf8' }).stdout.trim() === 'Rhythm');
  if (!id) throw new Error('The main window was not found');
  return { pid: pids[0], id, display };
}

async function quit() {
  const window = appWindow();
  const sent = spawnSync('python3', ['-I', join(root, 'scripts', 'x11-close-window.py'), window.id], { env: window.display, encoding: 'utf8' });
  if (sent.status !== 0) throw new Error('Closing the window failed: ' + sent.stderr);
  const until = Date.now() + 10000;
  while (existsSync('/proc/' + window.pid)) {
    if (Date.now() > until) throw new Error('The app did not quit after its window was closed');
    await sleep(200);
  }
  await wd('DELETE', '/session/' + session).catch(() => {});
  session = null;
}

// The Secret Service services of this build (credentials.rs, assistant/keys.rs, device_sync/token.rs).
const CYBERCAMPUS_SERVICE = 'io.github.eflat4617.ohmyrhythm.cybercampus';
const ASSISTANT_SERVICE = 'io.github.eflat4617.ohmyrhythm.assistant';
const SYNC_SERVICE = 'io.github.eflat4617.ohmyrhythm.device-sync';
// The private session bus of `device`'s driver, read from the driver's environment.
function busOf(device) {
  const address = spawnSync('pgrep', ['-f', tauriDriver], { encoding: 'utf8' }).stdout.trim().split('\n').filter(Boolean)
    .map(environOf).filter((environ) => environ.XDG_RUNTIME_DIR === device.env.XDG_RUNTIME_DIR)
    .map((environ) => environ.DBUS_SESSION_BUS_ADDRESS).find(Boolean);
  if (!address) throw new Error('No session bus for ' + (device.label || 'the app'));
  return address;
}
// How many items the run's Secret Service holds for `service` (and `account`): it reads object paths
// only, never a secret.
function secretItems(device, service, account = null) {
  const pairs = account === null ? ['1', 'service', service] : ['2', 'service', service, 'username', account];
  const found = spawnSync('busctl', ['--user', 'call', 'org.freedesktop.secrets', '/org/freedesktop/secrets', 'org.freedesktop.Secret.Service', 'SearchItems', 'a{ss}', ...pairs],
    { env: { ...device.env, DBUS_SESSION_BUS_ADDRESS: busOf(device) }, encoding: 'utf8' });
  if (found.status !== 0) throw new Error('SearchItems: ' + found.stderr.trim());
  // "aoao <unlocked> <paths…> <locked> <paths…>"
  const words = found.stdout.trim().split(/\s+/);
  const unlocked = Number(words[1]);
  return unlocked + Number(words[2 + unlocked]);
}
// Ends one app's driver, display, session bus and keyring daemon.
async function stopDriver(device) {
  try { process.kill(-device.driver.pid, 'SIGTERM'); } catch {}
  const until = Date.now() + 10000;
  while (device.driver.exitCode === null && device.driver.signalCode === null && Date.now() < until) await sleep(200);
  try { process.kill(-device.driver.pid, 'SIGKILL'); } catch {}
  // gnome-keyring-daemon leaves the process group; it is the one of this launch's runtime folder.
  for (const pid of spawnSync('pgrep', ['-x', 'gnome-keyring-d'], { encoding: 'utf8' }).stdout.trim().split('\n').filter(Boolean)) {
    if (environOf(pid).XDG_RUNTIME_DIR === device.env.XDG_RUNTIME_DIR) try { process.kill(Number(pid), 'SIGTERM'); } catch {}
  }
  await sleep(1000);
}

const pad = (n) => String(n).padStart(2, '0');
const localDay = (offset) => {
  const day = new Date(Date.now() + offset * 86400000);
  return day.getFullYear() + '-' + pad(day.getMonth() + 1) + '-' + pad(day.getDate());
};

// Takes the next minutes off today's hours (an 일부 쉼 exception, written over
// IPC: the exception editor is not part of the flow), or gives them back with 0.
// The first goal is planned around them, so its first block starts later and a
// focus can finish it before its start (D35), and the second goal's blocks come
// first among 오늘's blocks still to do, beside the first plan's (D33, D36).
async function hold(minutes) {
  const { version, ...hours } = await ipc('planner_get_availability');
  const today = localDay(0);
  const exceptions = hours.exceptions.filter((exception) => exception.date !== today);
  if (minutes > 0) {
    const start = Math.ceil(Date.now() / 300000) * 300000;
    const clock = (ms) => { const at = new Date(ms); return pad(at.getHours()) + ':' + pad(at.getMinutes()); };
    const end = start + minutes * 60000;
    const ends = new Date(end).getDate() !== new Date(start).getDate() ? '24:00' : clock(end);
    exceptions.push({ date: today, kind: 'off', start_local: clock(start), end_local: ends });
    exceptions.sort((a, b) => a.date.localeCompare(b.date));
  }
  await ipc('planner_put_availability', { availability: { ...hours, exceptions }, expectedVersion: version });
}

// 계획 세우기 from 할 일, through its questions and the draft as made, to 일정안.
async function planFlow({ title, date, evening, scope, shotPrefix }) {
  await click('button', '할 일');
  await waitText('main h1', '할 일');
  await click('button', '계획 세우기', { within: 'main' });
  await waitText(DIALOG, '무엇을 계획할까요?');
  await type(await field('제목', DIALOG), title);
  await fill(await field('마감 날짜 (선택)', DIALOG), date);
  await click('button', '오후', { within: DIALOG });
  await choose('시', evening.hour, { within: DIALOG });
  await choose('분', evening.minute, { within: DIALOG });
  await settle();
  if (shotPrefix) await shot(shotPrefix + '-info');
  await click('button', '다음', { within: DIALOG });
  await waitText(DIALOG, '몇 가지를 알려 주세요');
  const asked = await text(DIALOG + ' .plan-prompt');
  if (asked.includes('일의 크기')) await choose('일의 크기는 어느 정도인가요? 작음, 보통, 큼 중에서 골라 주세요.', scope, { within: DIALOG });
  if (asked.includes('지금까지 얼마나')) await choose('지금까지 얼마나 해 두었나요?', '0', { within: DIALOG });
  if (asked.includes('쓸 시간을')) await choose('이 일에 쓸 시간을 이미 정해 두었나요?', 'yes', { within: DIALOG });
  await settle();
  if (shotPrefix) await shot(shotPrefix + '-questions');
  await click('button', '다음', { within: DIALOG });
  await waitText(DIALOG, '단계를 확인해 주세요');
  await settle();
  if (shotPrefix) await shot(shotPrefix + '-draft');
  await click('button', '승인하고 할 일 만들기', { within: DIALOG });
  await waitText(DIALOG, '일정안을 골라 주세요', 15000);
  await settle();
}

async function confirmCandidate(policy) {
  await click('input', policy, { within: DIALOG, exact: false });
  await click('button', '이 일정으로 확정', { within: DIALOG });
  await waitText(DIALOG, '일정을 확정했습니다', 15000);
}

async function main() {
  for (let tries = 0; ; tries += 1) {
    try { await wd('GET', '/status'); break; } catch { if (tries > 100) throw new Error('tauri-driver did not start; see ' + logPath); await sleep(200); }
  }
  await step('앱 실행', async () => { await open(); await shot('first-run'); });

  await step('계획 확장 켜기', async () => {
    await click('button', '다음');
    await waitText('main', '사용할 기능 고르기');
    for (const name of ['계획 사용 설정', '앞으로 7일 사용 설정', '캘린더 사용 설정']) await click('button', name);
    await shot('setup-features');
    await click('button', '다음');
    await waitText('main', '계획에 쓸 시간');
  });

  await step('가용 시간 정하기', async () => {
    await click('button', '월요일 시간 추가');
    for (const day of ['화요일', '수요일', '목요일', '금요일', '토요일', '일요일']) await click('button', day, { within: POPOVER });
    // 오전 12시 (00:00) to 밤 12시 (24:00), every day.
    await click('button', '오전', { within: POPOVER });
    await choose('시', '12', { within: POPOVER });
    await choose('시', '24', { within: POPOVER, index: 1 });
    await settle();
    await shot('setup-hours-popover');
    await click('button', '저장', { within: POPOVER });
    await waitText('main', '가용 시간을 저장했습니다.');
    await settle();
    await shot('setup-hours');
    await click('button', '다음');
    await waitText('main', '준비가 끝났습니다');
    await click('button', '시작하기');
    await waitText('body', '오늘 잡힌 블록이 없습니다');
    // Eight hours a day, so that two plans share one.
    await click('button', '설정');
    await click('button', '계획', { within: 'main' });
    await choose('하루 집중 한도', '480');
    await waitText('main', '하루 집중 한도를 저장했습니다.');
    await shot('settings-planner');
    await click('button', '오늘');
    return 'every day 00:00–24:00, 8 hours a day';
  });

  let first;
  await step('할 일 페이지에서 계획 세우기 → 질문 → 단계 → 승인', async () => {
    await hold(90);
    await planFlow({ title: '운영체제 기말 보고서', date: localDay(7), evening: { hour: '6', minute: '00' }, scope: 'medium', shotPrefix: 'plan' });
    await shot('plan-candidates');
    return await text(DIALOG + ' .plan-option');
  });

  await step('일정안 비교 → 확정', async () => {
    await confirmCandidate('앞당겨 끝내기');
    await shot('plan-confirmed');
    await click('button', '오늘에서 보기', { within: DIALOG });
    await waitText('body', '오늘의 블록');
    await hold(0);
    first = await ipc('planner_today');
    if (!first.blocks.length) throw new Error('The plan put no block on today: run the check earlier in the day');
    await settle();
    await shot('today-blocks');
    return first.blocks.map((line) => line.title).join(', ');
  });

  let focused;
  await step('오늘의 블록 → 집중 시작', async () => {
    focused = first.blocks[0];
    await run('document.getElementById(arguments[0]).click();', ['today-block-row-' + focused.id]);
    await settle();
    await shot('block-popover');
    await click('button', '집중 시작', { within: POPOVER });
    await waitText('main h1', '집중');
    await sleep(3000);
    await shot('focus-running');
  });

  await step('일시정지 → 다시 시작 → 끝내기', async () => {
    await click('button', '일시정지', { within: 'main' });
    await waitText('main', '집중을 잠시 멈췄습니다');
    const paused = await text('main [role=timer]');
    await sleep(2500);
    if ((await text('main [role=timer]')) !== paused) throw new Error('The timer ran while paused');
    await shot('focus-paused');
    await click('button', '다시 시작', { within: 'main' });
    await sleep(2000);
    await click('button', '끝내기', { within: 'main' });
    await waitText('main', '이번 집중은 어땠나요?');
    await shot('focus-finished');
    return 'paused at ' + paused;
  });

  await step('회고', async () => {
    await click('button', '생각보다 작음', { within: 'main' });
    await click('button', '다 했음', { within: 'main' });
    await waitText('main', '회고를 남겼습니다');
    await shot('focus-reviewed');
    await click('button', '오늘로 돌아가기', { within: 'main' });
    // Finished, the block leaves the blocks still to do and the pane counts it (D36).
    await waitText('main', '오늘 끝낸 블록 1개');
    const day = await ipc('planner_today');
    if (day.blocks.some((line) => line.id === focused.id)) throw new Error('The finished block is still among the blocks to do');
    const [block] = (await ipc('planner_list_blocks', { query: { from: focused.start_at, to: focused.end_at, limit: 10 } })).items
      .filter((item) => item.id === focused.id);
    if (block?.status !== 'done') throw new Error('The focused block is ' + block?.status);
    if (Date.parse(focused.start_at) <= Date.now()) throw new Error('The focus did not finish the block before its start');
    await settle();
    await shot('today-after-focus');
    return 'done before its start; 오늘 끝낸 블록 ' + day.done_count + '개';
  });

  let shared;
  await step('두 번째 목표: 오늘에 두 계획의 블록 (D33)', async () => {
    await planFlow({ title: '자료구조 과제 4', date: localDay(1), evening: { hour: '11', minute: '00' }, scope: 'small' });
    await confirmCandidate('앞당겨 끝내기');
    await click('button', '오늘에서 보기', { within: DIALOG });
    await waitText('body', '오늘의 블록');
    shared = await ipc('planner_today');
    await settle();
    await shot('today-two-plans');
    if (shared.plans.length !== 2) throw new Error('planner_today has ' + shared.plans.length + ' plans in force');
    const shown = new Set(shared.blocks.map((line) => line.plan.id)).size;
    if (shown !== 2) throw new Error('The blocks still to do come from ' + shown + ' plan');
    return '2 plans in force; the first three blocks still to do come from both; ' + shared.more_count + ' more, ' + shared.done_count + ' finished';
  });

  let shrunk;
  await step('블록 줄이기 → 미리 보기 → 승인', async () => {
    const day = await ipc('planner_today');
    const open = await ipc('planner_list_open_tasks');
    const now = Date.now();
    const length = (line) => (Date.parse(line.end_at) - Date.parse(line.start_at)) / 60000;
    const shrinkable = (line) => line.status === 'planned' && !line.locked && Date.parse(line.start_at) > now + 60000 && length(line) >= 40;
    // A block of the focused block's plan when one shows, so that the next step checks the finished block (D35).
    const target = day.blocks.find((line) => shrinkable(line) && line.plan.id === focused.plan.id) ?? day.blocks.find(shrinkable);
    if (!target) return 'no block of 40 minutes or more ahead among the three: skipped';
    shrunk = target;
    await run('document.getElementById(arguments[0]).click();', ['today-block-row-' + target.id]);
    await click('button', '줄이기', { within: POPOVER });
    await waitText(DIALOG, '블록 줄이기');
    await settle();
    await shot('shrink-choose');
    await click('button', '미리 보기', { within: DIALOG });
    await waitText(DIALOG, '바뀌는 내용을 확인해 주세요');
    await settle();
    await shot('shrink-preview');
    await click('button', '이대로 확정', { within: DIALOG });
    await waitText('body', '블록을 ');
    await settle();
    await shot('shrink-approved');
    const task = open.find((item) => item.id === target.task_id);
    return target.title + (task && !task.splittable ? ' (done in one go, split by the scheduler)' : '') + (target.plan.id === focused.plan.id ? ', of the focused block\'s plan' : '');
  });

  // The focus finished its block before the block's start; an approval of the
  // same plan writes the plan's blocks from now on again, and keeps it done (D35).
  await step('집중으로 끝낸 블록이 승인 뒤에도 완료', async () => {
    if (shrunk?.plan.id !== focused.plan.id) throw new Error('The approved change was not of the focused block\'s plan: nothing to check');
    const items = (await ipc('planner_list_blocks', { query: { from: focused.start_at, to: focused.end_at, limit: 10 } })).items
      .filter((item) => item.start_at < focused.end_at && item.end_at > focused.start_at);
    const [block] = items.filter((item) => item.id === focused.id);
    if (block?.status !== 'done') throw new Error('The finished block is ' + block?.status + ' after the approval');
    if (items.length !== 1) throw new Error('Another block took the finished block\'s time: ' + JSON.stringify(items.map((item) => item.status)));
    return 'the same row, done; no block in its time';
  });

  await step('할 일에서 집중 시작', async () => {
    await click('button', '할 일');
    await waitText('main h1', '할 일');
    await click('button', '집중 시작', { within: 'main', exact: false });
    await waitText('main h1', '집중');
    await sleep(2000);
    await shot('focus-from-todos');
  });

  let before;
  await step('앱을 닫았다 열기: 자료가 남고 집중은 일시정지', async () => {
    before = await ipc('planner_today');
    await quit();
    await open();
    await waitText('body', '일시정지 · ', 15000);
    const after = await ipc('planner_today');
    const active = await ipc('planner_active_session');
    await settle();
    await shot('reopened');
    if (JSON.stringify(after.blocks) !== JSON.stringify(before.blocks)) throw new Error('The day changed across the restart');
    if (active?.state !== 'paused') throw new Error('The focus is ' + active?.state + ' after a normal quit');
    return 'blocks kept, focus paused';
  });

  await step('WebKitGTK의 한국어 오전·오후', async () => {
    const intl = await run('const d = new Date("2026-11-24T05:30:00Z"); return new Intl.DateTimeFormat("ko-KR", { hour: "numeric", minute: "2-digit", hourCycle: "h12", timeZone: "Asia/Seoul" }).format(d);');
    return 'Intl ko-KR 12-hour: ' + intl;
  });
}


// ---- Phase 3 (`--scenario phase3`) ----

// The open <dialog>'s size; WebKitGTK once folded dialogs to their header
// (Z1, C17), so every dialog of phase 3 is measured once.
const dialogs = {};
async function measure(name) {
  const box = await run('const d = document.querySelector("dialog[open]"); if (!d) return null; const r = d.getBoundingClientRect(); return [Math.round(r.width), Math.round(r.height)];');
  if (!box) throw new Error('No open dialog for ' + name);
  dialogs[name] = box;
  if (box[1] < 200) throw new Error(name + ' folded to ' + box[1] + 'px');
  return box;
}
const today3 = () => ipc('planner_today');
// Opens the popover of the button named `name`. Popover.svelte closes a panel
// on the next window scroll, and the click's own scroll into view can arrive
// just after it opened, so the click is tried again until the panel stays.
async function openPopover(name, options) {
  for (let tries = 0; tries < 3; tries += 1) {
    await click('button', name, options);
    await settle();
    if (await run('return !!document.querySelector("[popover]:popover-open");')) return;
  }
  throw new Error('The popover of ' + name + ' did not stay open');
}
const scrollTo = (selector) => run('document.querySelector(arguments[0])?.scrollIntoView({ block: "center" });', [selector]);

async function phase3() {
  for (let tries = 0; ; tries += 1) {
    try { await wd('GET', '/status'); break; } catch { if (tries > 100) throw new Error('tauri-driver did not start; see ' + logPath); await sleep(200); }
  }
  await step('앱 실행', async () => { await open(); await shot('first-run'); });

  await step('계획·캘린더·AI 도우미 켜기와 가용 시간', async () => {
    await click('button', '다음');
    await waitText('main', '사용할 기능 고르기');
    for (const name of ['계획 사용 설정', '앞으로 7일 사용 설정', '캘린더 사용 설정', 'AI 도우미 사용 설정']) await click('button', name);
    await click('button', '다음');
    await waitText('main', '계획에 쓸 시간');
    await click('button', '월요일 시간 추가');
    for (const day of ['화요일', '수요일', '목요일', '금요일', '토요일', '일요일']) await click('button', day, { within: POPOVER });
    await click('button', '오전', { within: POPOVER });
    await choose('시', '12', { within: POPOVER });
    await choose('시', '24', { within: POPOVER, index: 1 });
    await click('button', '저장', { within: POPOVER });
    await waitText('main', '가용 시간을 저장했습니다.');
    await click('button', '다음');
    await waitText('main', '준비가 끝났습니다');
    await click('button', '시작하기');
    await waitText('body', '오늘');
    await click('button', '설정');
    await click('button', '계획', { within: 'main' });
    await choose('하루 집중 한도', '480');
    await waitText('main', '하루 집중 한도를 저장했습니다.');
    return 'every day 00:00–24:00, 8 hours a day';
  });

  await step('날짜별 예외: 모레 오후 2–4시 일부 쉼', async () => {
    await scrollTo('[popovertarget=availability-exception-new]');
    await settle();
    await openPopover('날짜별 예외 추가');
    await fill(await field('날짜', POPOVER), localDay(2));
    await click('button', '일부 쉼', { within: POPOVER });
    await click('button', '오후', { within: POPOVER });
    await choose('시', '2', { within: POPOVER });
    await click('button', '오후', { within: POPOVER, index: 1 });
    await choose('시', '4', { within: POPOVER, index: 1 });
    await settle();
    await shot('exception-popover');
    await click('button', '저장', { within: POPOVER });
    await waitText('main', '쉼 오후 2:00–오후 4:00');
    const { exceptions } = await ipc('planner_get_availability');
    if (exceptions.length !== 1 || exceptions[0].kind !== 'off' || exceptions[0].start_local !== '14:00') throw new Error(JSON.stringify(exceptions));
    return exceptions[0].date + ' 14:00–16:00 off';
  });

  let weekday;
  await step('약속: 내일부터 매주, 요일은 고른 날짜를 따른다', async () => {
    await click('button', '약속 추가');
    await settle();
    await measure('약속 추가');
    await type(await field('제목', DIALOG), '자료구조 수업');
    await fill(await field('날짜', DIALOG), localDay(1));
    await choose('시', '10', { within: DIALOG });
    await choose('분', '30', { within: DIALOG });
    await click('button', '오후', { within: DIALOG, index: 1 });
    await choose('시', '12', { within: DIALOG, index: 1 });
    await click('button', '매주', { within: DIALOG });
    await settle();
    await measure('약속 추가 (매주)');
    await shot('commitment-weekly');
    weekday = await run('return [...document.querySelectorAll("dialog[open] [aria-label=\'반복할 요일\'] button[aria-pressed=true]")].map((b) => b.getAttribute("aria-label")).join(",");');
    const expected = ['일요일', '월요일', '화요일', '수요일', '목요일', '금요일', '토요일'][new Date(localDay(1) + 'T12:00:00').getDay()];
    if (weekday !== expected) throw new Error('매주 picked ' + weekday + ', not ' + expected);
    await click('button', '추가', { within: DIALOG });
    await waitText('main', '약속을 추가했습니다.');
    await settle();
    await shot('commitments-listed');
    return 'repeats every ' + weekday;
  });

  await step('AI 도우미 설정: 모델, 동의 대화상자, 예산 (키는 넣지 않음)', async () => {
    await click('button', 'AI 도우미', { within: 'main' });
    await waitText('main', '연결');
    await type(await field('모델', 'main'), 'deepseek-chat');
    await click('button', '저장', { within: 'main' });
    await waitText('main', '주소와 모델, 단가를 저장했습니다.');
    await click('button', '내용 보고 동의');
    await settle();
    await measure('AI에 보내는 내용');
    await shot('consent-dialog');
    await click('button', 'api.deepseek.com에 보내는 것에 동의', { within: DIALOG });
    await fill(await field('하루 예산', 'main'), '0.1');
    await click('button', '예산 저장', { within: 'main' });
    await waitText('main', '예산을 저장했습니다.');
    await run('document.querySelector("main").scrollTop = 0; window.scrollTo(0, 0);');
    await settle();
    await shot('assistant-settings');
    const status = await ipc('assistant_status');
    if (status.ready || status.blocked !== 'no_key' || !status.consent?.granted || status.budget.daily_usd !== 0.1) throw new Error(JSON.stringify(status));
    return 'blocked: no_key; consent for ' + status.consent.host + '; key storage ' + status.key_storage;
  });

  await step('노트: 만들기와 1·2·3자 검색', async () => {
    await click('button', '노트');
    await click('button', '새 노트');
    await type(await field('제목', 'main'), '운영체제 보고서 자료');
    await fill(await field('본문', 'main'), '# 주제\n가상 메모리와 페이지 교체 알고리즘을 비교한다.\n\n# 참고 자료\n교재 9장, 강의 슬라이드 12주차.\n\n논문을 두 편 더 읽는다.');
    await click('input', 'AI에 보내도 됨', { within: 'main' });
    await click('button', '저장', { within: 'main' });
    await waitText('main', '노트를 만들었습니다.');
    await click('button', '새 노트');
    await type(await field('제목', 'main'), '동아리 회의록');
    await fill(await field('본문', 'main'), '다음 회의는 목요일. 문을 닫고 나간다.');
    await click('button', '저장', { within: 'main' });
    await waitText('main', '노트를 만들었습니다.');
    const search = await field('노트 검색', 'main');
    const found = {};
    for (const [q, want] of [['문', 2], ['문을', 2], ['논문', 1], ['메모리', 1], ['페이지 교체', 1], ['목요일', 1]]) {
      await fill(search, q);
      await sleep(900);
      found[q] = await run('return [...document.querySelectorAll("main .note-item-title")].map((e) => e.textContent.trim());');
      if (found[q].length !== want) throw new Error(q + ': ' + JSON.stringify(found[q]));
      if (q === '문을') await shot('notes-search-two-characters');
    }
    await fill(search, '');
    return Object.entries(found).map(([q, titles]) => q + ' → ' + titles.join('·')).join('; ');
  });

  let single;
  await step('폴더와 할 일 자세히 → 계획하기', async () => {
    await click('button', '할 일');
    await waitText('main h1', '할 일');
    await click('button', '새 폴더');
    await settle();
    await type(await field('새 폴더 이름', 'main'), '운영체제');
    await click('button', '만들기', { within: 'main' });
    await waitText('main', '폴더를 만들었습니다.');
    // The folder form slides away and the toolbar moves up: click once it stands still.
    await settle();
    await click('button', '할 일 추가');
    await settle();
    await type(await field('제목', 'main .task-form'), '페이지 교체 실험 코드');
    await fill(await field('마감 날짜 (선택)', 'main .task-form'), localDay(3));
    await click('summary', '자세히', { within: 'main .task-form', exact: false });
    await settle();
    await fill(await field('보통 (분)', 'main .task-form'), '90');
    await fill(await field('넉넉히 (분, 선택)', 'main .task-form'), '150');
    await choose('우선순위', '1', { within: 'main .task-form' });
    await click('input', '여러 번에 나눠서 해도 됨', { within: 'main .task-form' });
    await settle();
    await shot('task-details');
    await click('button', '추가', { within: 'main .task-form' });
    await waitText('main', '할 일을 추가했습니다.');
    // The list is read again after the add: click its new row once it is drawn.
    await settle();
    await click('button', '페이지 교체 실험 코드 계획하기', { within: 'main' });
    await waitText(DIALOG, '일정안을 골라 주세요', 15000);
    await settle();
    await measure('일정 잡기');
    await shot('plan-one-task');
    await click('button', '이 일정으로 확정', { within: DIALOG });
    await waitText(DIALOG, '일정을 확정했습니다', 15000);
    await click('button', '닫기', { within: DIALOG });
    const [task] = await ipc('planner_list_open_tasks');
    single = task;
    if (task.priority !== 1 || !task.splittable || task.estimate?.base.p50_minutes !== 90 || task.estimate.base.method !== 'personal') throw new Error(JSON.stringify(task));
    return 'P50 90, P90 150 (personal), priority 1, splittable, in its folder';
  });

  let goalId;
  await step('계획 세우기: AI 도우미가 준비되지 않았다는 안내 → 직접 → 일정안 설명 (D37)', async () => {
    await click('button', '계획 세우기', { within: 'main' });
    await waitText(DIALOG, '무엇을 계획할까요?');
    await waitText(DIALOG, 'API 키를 저장해야 합니다.');
    await measure('계획 세우기 (정보)');
    await shot('plan-assistant-not-ready');
    await type(await field('제목', DIALOG), '운영체제 기말 보고서');
    await fill(await field('마감 날짜 (선택)', DIALOG), localDay(5));
    await click('button', '오후', { within: DIALOG });
    await choose('시', '6', { within: DIALOG });
    await choose('분', '00', { within: DIALOG });
    await click('button', '다음', { within: DIALOG });
    await waitText(DIALOG, '몇 가지를 알려 주세요');
    const asked = await text(DIALOG + ' .plan-prompt');
    if (asked.includes('일의 크기')) await choose('일의 크기는 어느 정도인가요? 작음, 보통, 큼 중에서 골라 주세요.', 'medium', { within: DIALOG });
    if (asked.includes('지금까지 얼마나')) await choose('지금까지 얼마나 해 두었나요?', '0', { within: DIALOG });
    if (asked.includes('쓸 시간을')) await choose('이 일에 쓸 시간을 이미 정해 두었나요?', 'yes', { within: DIALOG });
    await click('button', '다음', { within: DIALOG });
    await waitText(DIALOG, '단계를 확인해 주세요');
    await click('button', '승인하고 할 일 만들기', { within: DIALOG });
    await waitText(DIALOG, '일정안을 골라 주세요', 15000);
    await click('input', '앞당겨 끝내기', { within: DIALOG, exact: false });
    await settle();
    const reasons = await text(DIALOG + ' .plan-why, ' + DIALOG + ' [aria-label="이렇게 짠 이유"]');
    await shot('plan-candidates-explained');
    const why = await text(DIALOG);
    if (!why.includes('필요한 4시간 가운데 4시간을')) throw new Error('The explanation counts other plans: ' + (reasons || why).slice(0, 300));
    await click('button', '이 일정으로 확정', { within: DIALOG });
    await waitText(DIALOG, '일정을 확정했습니다', 15000);
    await click('button', '닫기', { within: DIALOG });
    const goals = await ipc('planner_list_goals', { query: { limit: 10 } });
    goalId = goals.items.find((goal) => goal.title === '운영체제 기말 보고서').id;
    return '"필요한 4시간 가운데 4시간을 블록 5개에 넣었습니다" with another plan\'s blocks in force';
  });

  await step('노트 연결: 목표에 붙이기, 할 일 메모를 노트로', async () => {
    await click('button', '전체', { within: 'main', exact: false });
    await click('button', '운영체제 기말 보고서 노트', { within: 'main' });
    await waitText('main h1', '노트');
    await click('button', '메모를 노트로 옮기기', { within: 'main' });
    await waitText('main', '할 일의 메모를 노트로 옮겼습니다.');
    await choose('연결', '', { within: 'main' });
    await click('button', '운영체제 보고서 자료', { within: 'main', exact: false });
    await choose('연결할 항목', 'goal:' + goalId, { within: 'main' });
    await click('button', '연결', { within: 'main .note-editor' });
    await waitText('main', '목표 ‘운영체제 기말 보고서’에 연결했습니다.');
    await settle();
    await shot('note-linked');
    const linked = await ipc('planner_list_notes', { query: { target_kind: 'goal', target_id: goalId, limit: 10 } });
    return linked.items.map((note) => note.title + (note.llm_allowed ? ' (AI 허용)' : '')).join(', ');
  });

  await step('틀로 저장 → 비슷한 제목에서 틀 확인 → 틀의 단계로 초안', async () => {
    await click('button', '할 일');
    await click('button', '전체', { within: 'main', exact: false });
    await openPopover('운영체제 기말 보고서 틀로 저장', { within: 'main' });
    await fill(await field('틀 이름', POPOVER), '기말 보고서');
    await click('button', '저장', { within: POPOVER });
    await waitText('main', "'기말 보고서' 틀로 저장했습니다.");
    await click('button', '계획 세우기', { within: 'main' });
    await waitText(DIALOG, '무엇을 계획할까요?');
    await type(await field('제목', DIALOG), '자료구조 기말 보고서');
    await fill(await field('마감 날짜 (선택)', DIALOG), localDay(6));
    await click('button', '다음', { within: DIALOG });
    await waitText(DIALOG, '전에 저장한 틀과 비슷합니다');
    await settle();
    await measure('계획 세우기 (비슷한 틀)');
    await shot('plan-similar-template');
    const similar = (await text(DIALOG + ' h3, ' + DIALOG + ' p')).split('\n').find((line) => line.includes('% 비슷합니다'));
    await click('button', '이 틀로 나누기', { within: DIALOG });
    for (let i = 0; i < 2 && !(await text(DIALOG)).includes('단계를 확인해 주세요'); i += 1) {
      await sleep(600);
      if ((await text(DIALOG)).includes('몇 가지를 알려 주세요')) await click('button', '다음', { within: DIALOG });
    }
    await waitText(DIALOG, '‘기말 보고서’ 틀의 단계로 시작합니다.');
    await click('button', '승인하고 할 일 만들기', { within: DIALOG });
    await waitText(DIALOG, '일정안을 골라 주세요', 15000);
    await click('input', '고르게 나누기', { within: DIALOG, exact: false });
    await click('button', '이 일정으로 확정', { within: DIALOG });
    await waitText(DIALOG, '일정을 확정했습니다', 15000);
    await click('button', '닫기', { within: DIALOG });
    return similar;
  });

  await step('옮기기: 쉬는 시간을 지키는 가장 가까운 빈 시간 (D37)', async () => {
    await click('button', '오늘');
    await waitText('body', '오늘의 블록');
    const day = await today3();
    const block = day.blocks.find((line) => line.task_id === single.id) ?? day.blocks[0];
    const id = block.id;
    await run('document.getElementById(arguments[0]).click();', ['today-block-row-' + id]);
    await settle();
    await click('button', '옮기기', { within: POPOVER });
    await settle();
    await measure('블록 옮기기');
    await click('button', '미리 보기', { within: DIALOG });
    await waitText(DIALOG, '바꾼 뒤', 15000);
    await settle();
    await shot('move-preview');
    const preview = await text(DIALOG);
    await click('button', '이대로 확정', { within: DIALOG });
    await waitText('body', '블록을 옮겼습니다.');
    // The moved block keeps the break rule: no longer than the hour at a stretch with what is around it.
    const after = (await ipc('planner_list_blocks', { query: { from: new Date(Date.now() - 86400000).toISOString(), to: new Date(Date.now() + 2 * 86400000).toISOString(), limit: 200 } })).items
      .filter((item) => item.status === 'planned').sort((a, b) => a.start_at.localeCompare(b.start_at));
    let stretch = 0; let end = 0;
    for (const item of after) {
      const start = Date.parse(item.start_at);
      stretch = start - end < 15 * 60000 ? stretch + (Date.parse(item.end_at) - start) : Date.parse(item.end_at) - start;
      end = Date.parse(item.end_at);
      if (stretch > 60 * 60000) throw new Error('More than an hour without a break by ' + item.end_at);
    }
    const length = '(?:\\d+시간(?: \\d+분)?|\\d+분)';
    return (preview.match(new RegExp('지금 .+? · ' + length + ' 바꾼 뒤 .+? · ' + length)) ?? [preview.slice(0, 160)])[0];
  });

  await step('집중과 회고 → 내 패턴', async () => {
    const day = await today3();
    const id = day.blocks[0].id;
    await run('document.getElementById(arguments[0]).click();', ['today-block-row-' + id]);
    await settle();
    await click('button', '집중 시작', { within: POPOVER });
    await waitText('main h1', '집중');
    await sleep(2000);
    await click('button', '끝내기', { within: 'main' });
    await waitText('main', '이번 집중은 어땠나요?');
    await click('button', '다 했음', { within: 'main' });
    await waitText('main', '회고를 남겼습니다');
    await click('button', '할 일');
    await click('button', '내 패턴', { within: 'main' });
    await waitText('main', '저장한 틀');
    await settle();
    await shot('my-patterns');
    const profile = await ipc('planner_get_estimation_profile');
    await click('button', '할 일 목록', { within: 'main' });
    return 'samples listed ' + profile.items.length + ', saved templates ' + (await ipc('planner_list_templates', { query: {} })).items.length;
  });

  await step('다시 맞추기 요청 → 전·후 → 승인', async () => {
    await click('button', '오늘');
    await click('button', '다시 맞추기 요청');
    await settle();
    await measure('다시 맞추기 요청');
    await click('input', '‘운영체제 기말 보고서’ 계획', { within: DIALOG, exact: false });
    await click('button', '제안 만들기', { within: DIALOG });
    await waitText(DIALOG, '승인하기 전에는 아무것도 바뀌지 않습니다.', 15000);
    await settle();
    await measure('다시 맞추기 제안');
    await shot('replan-review');
    await click('button', '승인', { within: DIALOG });
    await waitText('body', '다시 맞췄습니다.', 15000);
    await settle();
    await shot('replan-approved');
    const proposals = (await ipc('planner_list_replan_proposals', { query: { limit: 10 } })).items;
    if (!proposals.some((proposal) => proposal.state === 'approved')) throw new Error(JSON.stringify(proposals.map((proposal) => proposal.state)));
    return proposals.map((proposal) => proposal.trigger.reason + ' ' + proposal.state).join(', ');
  });

  let conflict;
  await step('자동으로 찾기 + 블록과 겹치는 약속 → 감지된 제안 → 거절', async () => {
    await click('button', '설정');
    await click('button', '계획', { within: 'main' });
    await scrollTo('main [role=switch]');
    await click('[role=switch], input[type=checkbox]', '다시 맞추기 제안 자동으로 찾기', { within: 'main' });
    await waitText('main', '설정을 저장했습니다.');
    // An appointment over the first block still ahead of the goal's plan.
    const goal = (await ipc('planner_list_goals', { query: { limit: 10 } })).items.find((item) => item.id === goalId);
    const ahead = (await ipc('planner_list_blocks', { query: { from: new Date().toISOString(), to: new Date(Date.now() + 6 * 86400000).toISOString(), limit: 500 } })).items
      .filter((block) => block.status === 'planned' && goal.task_ids.includes(block.task_id) && Date.parse(block.start_at) > Date.now() + 10 * 60000)
      .sort((a, b) => a.start_at.localeCompare(b.start_at));
    conflict = ahead[0];
    if (!conflict) throw new Error('No block of the goal ahead');
    const start = new Date(conflict.start_at); const end = new Date(conflict.end_at);
    const clock = (date) => [date.getHours() % 12 || 12, String(date.getMinutes()).padStart(2, '0'), date.getHours() >= 12 ? '오후' : '오전'];
    await click('button', '약속 추가');
    await settle();
    await type(await field('제목', DIALOG), '교수님 면담');
    const pad2 = (n) => String(n).padStart(2, '0');
    await fill(await field('날짜', DIALOG), start.getFullYear() + '-' + pad2(start.getMonth() + 1) + '-' + pad2(start.getDate()));
    const [h1, m1, ap1] = clock(start); const [h2, m2, ap2] = clock(end);
    await click('button', ap1, { within: DIALOG });
    await choose('시', String(h1), { within: DIALOG });
    await choose('분', m1, { within: DIALOG });
    await click('button', ap2, { within: DIALOG, index: 1 });
    await choose('시', String(h2), { within: DIALOG, index: 1 });
    await choose('분', m2, { within: DIALOG, index: 1 });
    await click('button', '추가', { within: DIALOG });
    // The appointment lies over the goal's block: the dialog stays, names the plan
    // and offers its 다시 맞추기 (DECISIONS D47). Closed here; detection makes its own.
    await waitText(DIALOG, '이 약속과 겹칩니다.');
    await settle();
    await measure('약속 추가 (겹친 블록)');
    await shot('commitment-conflict');
    const notice = await text(DIALOG + ' .block-conflict-text');
    if (!notice.includes('운영체제 기말 보고서')) throw new Error('The notice names another plan: ' + notice);
    await click('button', '닫기', { within: DIALOG });
    await waitText('main', '약속을 추가했습니다.');
    // The scheduler loop wakes every 15 s; the first wake after turning it on detects.
    const until = Date.now() + 60000;
    let pending = [];
    while (Date.now() < until) {
      pending = (await ipc('planner_list_replan_proposals', { query: { state: 'pending', limit: 10 } })).items;
      if (pending.length) break;
      await sleep(2000);
    }
    if (!pending.length) throw new Error('Nothing detected in a minute');
    await click('button', '오늘');
    await waitText('aside', '다시 맞추기 제안 · ');
    await settle();
    await shot('replan-detected');
    await click('button', '다시 맞추기 제안 · ', { exact: false });
    await waitText(DIALOG, '승인하기 전에는 아무것도 바뀌지 않습니다.');
    await click('button', '거절', { within: DIALOG });
    await waitText(DIALOG, '이 제안을 거절할까요?');
    await fill(await field('거절 이유 (선택)', DIALOG), '지금 일정이 괜찮다');
    await click('button', '거절하기', { within: DIALOG });
    await waitText('body', '제안을 거절했습니다.');
    return notice + ' (dialog); ' + pending.map((proposal) => proposal.trigger.reason).join(', ') + '; rejected';
  });

  // DECISIONS D47: the goal's block still lies over the appointment (its
  // proposal was rejected); the one-task plan's move is not refused for it, and
  // its approval goes through.
  await step('다른 계획의 블록이 약속과 겹쳐도 이 계획의 옮기기는 된다 (D47)', async () => {
    const day = await today3();
    let plan = null;
    for (const item of day.plans) {
      const read = await ipc('planner_get_plan', { id: item.id });
      if (read.scope.task_ids?.includes(single.id)) plan = item;
    }
    const block = (await ipc('planner_list_blocks', { query: { from: new Date().toISOString(), to: new Date(Date.now() + 3 * 86400000).toISOString(), limit: 500 } })).items
      .find((item) => item.task_id === single.id && item.status === 'planned' && Date.parse(item.start_at) > Date.now());
    if (!plan || !block) throw new Error('No block of the one-task plan ahead');
    const conflicts = await ipc('planner_list_block_conflicts');
    if (!conflicts.some((conflict) => conflict.goal_title === '운영체제 기말 보고서')) throw new Error('The goal is not over the appointment: ' + JSON.stringify(conflicts));
    let proposal;
    try {
      proposal = await ipc('planner_reschedule_today', { reschedule: { date: day.date, block_ids: [block.id] }, expectedVersion: plan.version });
      await ipc('planner_approve_today_proposal', { id: proposal.id, availabilityVersion: proposal.availability_version });
    } catch (error) {
      throw new Error('Refused: ' + String(error.message ?? error).slice(0, 400));
    }
    return 'proposed and approved while ' + conflicts.map((conflict) => '‘' + (conflict.goal_title ?? conflict.task_title) + '’ ' + conflict.block_count).join(', ') + ' block(s) lie over appointments';
  });

  await step('캘린더: 매주 약속과 그날 블록, 말로 적기 안내', async () => {
    await click('button', '캘린더');
    const tomorrow = new Date(localDay(1) + 'T12:00:00');
    const label = (tomorrow.getMonth() + 1) + '월 ' + tomorrow.getDate() + '일 ' + '일월화수목금토'[tomorrow.getDay()] + '요일';
    if (tomorrow.getMonth() !== new Date().getMonth()) await click('button', '다음 달', { within: 'main' });
    await click('button', label, { within: 'main', exact: false });
    await waitText('main', '매주');
    await settle();
    await shot('calendar-day');
    await click('button', '말로 적기', { within: 'main' });
    await waitText('main', 'AI 도우미를 아직 쓸 수 없습니다.');
    await settle();
    await shot('calendar-capture-not-ready');
    const shown = await text('main section.capture');
    await click('button', '닫기', { within: 'main section.capture' });
    return shown.slice(0, 120);
  });

  await step('백업 → 바꾸기 → 복원 → 다시 열기', async () => {
    const snapshot = async () => ({
      notes: (await ipc('planner_list_notes', { query: { limit: 50 } })).items.map((note) => [note.id, note.title, note.version, note.links.length, note.llm_allowed]),
      search: [(await ipc('planner_list_notes', { query: { q: '문을', limit: 50 } })).items.length, (await ipc('planner_list_notes', { query: { q: '메모리', limit: 50 } })).items.length],
      templates: (await ipc('planner_list_templates', { query: {} })).items.map((item) => [item.id, item.name, item.version]),
      proposals: (await ipc('planner_list_replan_proposals', { query: { limit: 50 } })).items.map((item) => [item.id, item.state]),
      tasks: (await ipc('planner_list_open_tasks')).map((task) => [task.id, task.title, task.version]),
      hours: await ipc('planner_get_availability'),
      samples: (await ipc('planner_get_estimation_profile')).items.map((item) => [item.feedback_id, item.version]),
      assistant: await ipc('assistant_status').then(({ model, consent, budget }) => ({ model, consent, budget })),
    });
    const before = await snapshot();
    const archive = join(out, 'real-app-check.rhythm-backup');
    rmSync(archive, { force: true });
    const operation = () => run('return crypto.randomUUID();');
    await ipc('backup_create', { destination: archive, operationId: await operation() });
    // Changed after the backup: the restore brings these back.
    const club = before.notes.find((note) => note[1] === '동아리 회의록');
    await ipc('planner_delete_note', { id: club[0], expectedVersion: club[2] });
    const [template] = before.templates;
    await ipc('planner_rename_template', { id: template[0], name: '바뀐 이름', expectedVersion: template[2] });
    await ipc('backup_inspect', { source: archive, operationId: await operation() });
    const { pid } = appWindow();
    await run('const [s, o] = arguments; window.__TAURI_INTERNALS__.invoke("backup_restore", { source: s, confirmed: true, operationId: o }); return true;', [archive, await operation()]);
    const until = Date.now() + 20000;
    while (existsSync('/proc/' + pid)) {
      if (Date.now() > until) throw new Error('The app did not quit to restore');
      await sleep(200);
    }
    await wd('DELETE', '/session/' + session).catch(() => {});
    session = null;
    await open();
    await waitText('body', '백업 복원을 마쳤습니다', 15000);
    await settle();
    await shot('restored');
    const after = await snapshot();
    const differ = Object.keys(before).filter((key) => JSON.stringify(before[key]) !== JSON.stringify(after[key]));
    rmSync(archive, { force: true });
    if (differ.length) throw new Error('Differs after the restore: ' + differ.join(', '));
    return 'notes ' + after.notes.length + ' (search 2 chars ' + after.search[0] + ', 3 chars ' + after.search[1] + '), templates, proposals, tasks, hours, samples and the AI 도우미 settings as backed up';
  });

  await step('대화상자 크기 (WebKitGTK)', async () => Object.entries(dialogs).map(([name, [width, height]]) => name + ' ' + width + '×' + height).join(', '));
}

// ---- Phase 4 (`--scenario phase4`) ----

const WEEKDAYS = ['월요일', '화요일', '수요일', '목요일', '금요일', '토요일', '일요일'];
// ISO weekday (1 Monday … 7 Sunday) of a local instant.
const isoWeekday = (ms) => ((new Date(ms).getDay() + 6) % 7) + 1;
// [hour on the 12-hour dial, minutes, 오전 or 오후] of a local instant.
const dial = (ms) => { const at = new Date(ms); return [String(at.getHours() % 12 || 12), pad(at.getMinutes()), at.getHours() >= 12 ? '오후' : '오전']; };
const localDate = (ms) => { const at = new Date(ms); return at.getFullYear() + '-' + pad(at.getMonth() + 1) + '-' + pad(at.getDate()); };
const overlap = (a, b) => Date.parse(a.start_at) < Date.parse(b.end_at) && Date.parse(b.start_at) < Date.parse(a.end_at);
const minutesOf = (item) => (Date.parse(item.end_at) - Date.parse(item.start_at)) / 60000;
const FIVE = 5 * 60000;
// The screens' duration words (lib/planner.ts durationLabel).
const durationLabel = (minutes) => { const hours = Math.floor(minutes / 60); const rest = minutes % 60; return !hours ? rest + '분' : rest ? hours + '시간 ' + rest + '분' : hours + '시간'; };

// Sets the TimeField whose group is named group to the local time of ms.
async function setTime(group, ms) {
  const [hour, minute, half] = dial(ms);
  const within = group;
  await click('button', half, { within });
  await choose('시', hour, { within });
  await choose('분', minute, { within });
}
// Planned blocks in force from now to days ahead, by start.
const plannedAhead = async (days = 9) => (await ipc('planner_list_blocks', { query: { from: new Date().toISOString(), to: new Date(Date.now() + days * 86400000).toISOString(), limit: 500 } })).items
  .filter((block) => block.status === 'planned').sort((a, b) => a.start_at.localeCompare(b.start_at));
// Every occurrence of every appointment (classes and exams too) from yesterday to days ahead.
// The window is in whole minutes.
const occurrences = async (days = 9) => { const minute = Math.floor(Date.now() / 60000) * 60000; return (await ipc('planner_list_commitments', { query: { from: new Date(minute - 86400000).toISOString(), to: new Date(minute + days * 86400000).toISOString() } })).items
  .flatMap((item) => item.occurrences.map((at) => ({ ...at, title: item.title, kind: item.kind }))); };
const goalNamed = async (title) => (await ipc('planner_list_goals', { query: { limit: 50 } })).items.find((goal) => goal.title === title);
// The goal's planned blocks ahead that lie over an appointment.
async function overClasses(taskIds) {
  const blocks = (await plannedAhead()).filter((block) => taskIds.includes(block.task_id));
  const busy = await occurrences();
  return { blocks, busy, over: blocks.filter((block) => busy.some((at) => overlap(block, at))) };
}

async function phase4() {
  for (let tries = 0; ; tries += 1) {
    try { await wd('GET', '/status'); break; } catch { if (tries > 100) throw new Error('tauri-driver did not start; see ' + logPath); await sleep(200); }
  }
  await step('앱 실행', async () => { await open(); await shot('first-run'); });

  await step('기능 켜기(계획·학기·생활 정보·열람실·AI 도우미)와 가용 시간', async () => {
    await click('button', '다음');
    await waitText('main', '사용할 기능 고르기');
    for (const name of ['계획 사용 설정', '앞으로 7일 사용 설정', '캘린더 사용 설정', 'AI 도우미 사용 설정', '학기 사용 설정', '생활 정보 사용 설정', '열람실 사용 설정']) await click('button', name);
    await shot('setup-features');
    await click('button', '다음');
    await waitText('main', '계획에 쓸 시간');
    // Every day 09:00–22:00.
    await click('button', '월요일 시간 추가');
    for (const day of ['화요일', '수요일', '목요일', '금요일', '토요일', '일요일']) await click('button', day, { within: POPOVER });
    await click('button', '오전', { within: POPOVER });
    await choose('시', '9', { within: POPOVER });
    await click('button', '오후', { within: POPOVER, index: 1 });
    await choose('시', '10', { within: POPOVER, index: 1 });
    await click('button', '저장', { within: POPOVER });
    await waitText('main', '가용 시간을 저장했습니다.');
    await click('button', '다음');
    await waitText('main', '준비가 끝났습니다');
    await click('button', '시작하기');
    await waitText('body', '오늘');
    await click('button', '설정');
    await click('button', '계획', { within: 'main' });
    await choose('하루 집중 한도', '480');
    await waitText('main', '하루 집중 한도를 저장했습니다.');
    const listed = await ipc('get_snapshot').catch(() => null);
    const on = (listed?.extensions ?? []).filter((item) => item.enabled).map((item) => item.id);
    for (const id of ['planner', 'semester', 'campus', 'studium', 'assistant']) if (on.length && !on.includes(id)) throw new Error(id + ' is off: ' + on.join(','));
    return 'every day 09:00–22:00, 8 hours a day; on: ' + on.join(', ');
  });

  // A goal planned before the timetable: a class saved later lies over one of its blocks.
  let target;
  let report;
  await step('시간표 전의 목표: 계획 세우기 → 확정', async () => {
    await planFlow({ title: '운영체제 기말 보고서', date: localDay(6), evening: { hour: '6', minute: '00' }, scope: 'medium' });
    await confirmCandidate('앞당겨 끝내기');
    await click('button', '닫기', { within: DIALOG });
    report = await goalNamed('운영체제 기말 보고서');
    // The first block ahead (20 minutes on, so it is still ahead when the proposal is made) within one day.
    target = (await plannedAhead()).find((block) => report.task_ids.includes(block.task_id) && Date.parse(block.start_at) > Date.now() + 20 * 60000
      && localDate(Date.parse(block.start_at)) === localDate(Date.parse(block.end_at) - 1));
    if (!target) throw new Error('No block of the goal ahead to put a class over');
    return 'a block ' + target.start_at + '–' + target.end_at;
  });

  let term;
  let classes;
  await step('학기 만들기 → 시간표 직접 입력 → 겹친 블록 안내', async () => {
    await click('button', '설정');
    await click('button', '학기', { within: 'main' });
    await waitText('main', '아직 학기가 없습니다.');
    await fill(await field('학기 이름', 'main'), '2026년 2학기');
    await fill(await field('개강일', 'main'), localDay(-70));
    await fill(await field('종강일', 'main'), localDay(35));
    await click('button', '학기 추가', { within: 'main' });
    await waitText('main', '학기를 만들었습니다.');
    // Two rows typed in: one over the goal's block, one on other days.
    const start = Math.floor(Date.parse(target.start_at) / FIVE) * FIVE;
    const end = Math.ceil(Date.parse(target.end_at) / FIVE) * FIVE;
    classes = [
      { title: '운영체제', days: [isoWeekday(start)], start, end, location: 'AS관 501' },
      { title: '자료구조', days: [1, 3, 5].filter((day) => day !== isoWeekday(start)), start: new Date(localDay(0) + 'T10:30:00').getTime(), end: new Date(localDay(0) + 'T11:45:00').getTime(), location: 'J관 201' },
    ];
    for (const lecture of classes) {
      await click('button', '+ 수업 추가', { within: 'main' });
      const rows = await run('return [...document.querySelectorAll(".timetable-row")].map((e) => e.id);');
      const row = '#' + rows[rows.length - 1];
      await fill(await field('과목', row), lecture.title);
      await fill(await field('장소 (선택)', row), lecture.location);
      for (const day of lecture.days) await click('button', WEEKDAYS[day - 1], { within: '[aria-label="' + lecture.title + ' 요일"]' });
      await setTime('[aria-label="' + lecture.title + ' 시작 시각"]', lecture.start);
      await setTime('[aria-label="' + lecture.title + ' 끝나는 시각"]', lecture.end);
    }
    await settle();
    await shot('timetable-typed');
    await click('button', '시간표 저장', { within: 'main' });
    await waitText('main', '시간표를 저장했습니다. 수업 2개가');
    await waitText('#semester-timetable', '시간표의 수업과 겹칩니다.');
    await scrollTo('#semester-timetable .block-conflicts');
    await settle();
    await shot('timetable-conflicts');
    term = (await ipc('planner_list_terms'))[0];
    const saved = await ipc('planner_get_timetable', { termId: term.id });
    const rules = saved.rows.map((row) => row.title + ' ' + row.rrule + ' ' + row.start + '–' + row.end).join('; ');
    return (await text('#semester-timetable .block-conflict-text')) + ' — ' + rules;
  });

  await step('겹친 블록의 다시 맞추기 → 승인 → 수업을 피한 블록 (D47·D48)', async () => {
    await click('button', '다시 맞추기', { within: '#semester-timetable .block-conflicts', exact: false });
    await waitText(DIALOG, '승인하기 전에는 아무것도 바뀌지 않습니다.', 15000);
    await settle();
    await measure('다시 맞추기 제안 (시간표)');
    await shot('timetable-replan');
    await click('button', '승인', { within: DIALOG });
    await waitText('#semester-timetable', '다시 맞췄습니다.', 15000);
    await settle();
    await shot('timetable-replanned');
    const left = await ipc('planner_list_block_conflicts');
    if (left.length) throw new Error('Still over a class: ' + JSON.stringify(left));
    const { blocks, busy, over } = await overClasses(report.task_ids);
    if (over.length) throw new Error('Blocks over a class: ' + JSON.stringify(over));
    return blocks.length + ' blocks ahead, none over the ' + busy.length + ' class times ahead';
  });

  await step('캘린더에 수업 표시', async () => {
    await click('button', '캘린더');
    const day = new Date(localDate(classes[0].start) + 'T12:00:00');
    if (day.getMonth() !== new Date().getMonth()) await click('button', '다음 달', { within: 'main' });
    await click('button', (day.getMonth() + 1) + '월 ' + day.getDate() + '일 ' + '일월화수목금토'[day.getDay()] + '요일', { within: 'main', exact: false });
    await waitText('main', '운영체제');
    await settle();
    await shot('calendar-class');
    const shown = (await text('main .event')).split('\n').filter((line) => line.includes('운영체제') || line.includes('자료구조'));
    if (!shown.some((line) => line.includes('수업'))) throw new Error('No 수업 in the day: ' + shown.join(' / '));
    return shown.join(' / ');
  });

  await step('시간표 뒤의 목표: 일정안이 수업을 피한다', async () => {
    await planFlow({ title: '자료구조 과제 5', date: localDay(4), evening: { hour: '11', minute: '00' }, scope: 'small' });
    await settle();
    await shot('plan-around-classes');
    await confirmCandidate('앞당겨 끝내기');
    await click('button', '닫기', { within: DIALOG });
    const goal = await goalNamed('자료구조 과제 5');
    const { blocks, busy, over } = await overClasses(goal.task_ids);
    if (!blocks.length) throw new Error('The plan put no block ahead');
    if (over.length) throw new Error('Blocks over a class: ' + JSON.stringify(over));
    const near = blocks.filter((block) => busy.some((at) => Math.abs(Date.parse(at.start_at) - Date.parse(block.end_at)) <= 3 * 3600000)).length;
    return blocks.length + ' blocks, none over a class (' + near + ' within three hours of one)';
  });

  let exam;
  await step('시험 넣기 (시험 추가 대화상자)', async () => {
    await click('button', '설정');
    await click('button', '학기', { within: 'main' });
    await waitText('main', '시험과 보강');
    await click('button', '+ 시험 추가', { within: 'main' });
    await waitText(DIALOG, '과목');
    await settle();
    await measure('시험 추가');
    await fill(await field('과목', DIALOG), '운영체제');
    await fill(await field('장소 (선택)', DIALOG), 'AS관 501');
    await fill(await field('날짜', DIALOG), localDay(5));
    const at = new Date(localDay(5) + 'T14:00:00').getTime();
    await setTime(DIALOG + ' [aria-label="시작 시각"]', at);
    await setTime(DIALOG + ' [aria-label="끝나는 시각"]', at + 2 * 3600000);
    await settle();
    await shot('exam-dialog');
    await click('button', '추가', { within: DIALOG });
    // A block of a plan may already lie there: the dialog then names it and stays (D47).
    const until = Date.now() + 8000;
    for (;;) {
      if ((await text('main')).includes('시험을 추가했습니다.')) break;
      if ((await text(DIALOG)).includes('이 약속과 겹칩니다.')) { await click('button', '닫기', { within: DIALOG }); await waitText('main', '시험을 추가했습니다.'); break; }
      if (Date.now() > until) throw new Error('The exam was not added');
      await sleep(200);
    }
    exam = (await ipc('planner_list_term_commitments', { termId: term.id })).find((item) => item.kind === 'exam');
    return exam.title + ' ' + exam.start_at + '–' + exam.end_at + ', ' + exam.location;
  });

  let prepared;
  await step('시험 준비 → 일정안 → 승인: 블록은 시험 전에만', async () => {
    await click('button', '시험 준비', { within: '#semester-exams' });
    await waitText(DIALOG, '준비할 시험을 골라 주세요');
    await settle();
    await measure('시험 준비');
    await shot('exam-prep-exams');
    await click('button', '다음', { within: DIALOG, exact: false });
    await waitText(DIALOG, '공부 시간을 정해 주세요');
    await click('button', '3시간', { within: '[aria-label="운영체제 공부 시간"]' });
    await settle();
    await shot('exam-prep-hours');
    await click('button', '다음', { within: DIALOG });
    await waitText(DIALOG, '언제부터 공부할까요?');
    await click('button', '할 일 만들기', { within: DIALOG });
    await waitText(DIALOG, '일정안을 골라 주세요', 15000);
    await settle();
    await shot('exam-prep-candidates');
    await click('input', '고르게 나누기', { within: DIALOG, exact: false });
    await click('button', '이 일정으로 확정', { within: DIALOG });
    await waitText(DIALOG, '일정을 확정했습니다', 15000);
    await settle();
    await shot('exam-prep-done');
    await click('button', '닫기', { within: DIALOG });
    prepared = await goalNamed('운영체제 시험 준비');
    if (prepared?.exam_commitment_id !== exam.id) throw new Error('The goal is not the exam\'s: ' + JSON.stringify(prepared));
    const { blocks, over } = await overClasses(prepared.task_ids);
    if (!blocks.length) throw new Error('No block for the exam');
    const late = blocks.filter((block) => block.end_at > exam.start_at);
    if (late.length) throw new Error('Blocks after the exam starts: ' + JSON.stringify(late));
    if (over.length) throw new Error('Blocks over a class or the exam: ' + JSON.stringify(over));
    return blocks.length + ' blocks (' + blocks.reduce((sum, block) => sum + minutesOf(block), 0) + ' min), the last ending ' + blocks[blocks.length - 1].end_at + ' before the exam at ' + exam.start_at;
  });

  await step('학기 보기: 주별 부하와 손으로 센 값', async () => {
    await click('button', '캘린더');
    await click('#calendar-view-term', '', { exact: false });
    await waitText('main', '주차');
    await settle();
    const overview = await ipc('planner_term_overview', {});
    const blocks = await plannedAhead(40);
    const weekOf = (ms) => localDate(ms - (isoWeekday(ms) - 1) * 86400000);
    const checked = [];
    for (const week of overview.weeks.filter((item) => item.phase !== 'past').slice(0, 3)) {
      // Hand counts: planned blocks from now in the week; one exam in the exam's week.
      const planned = blocks.filter((block) => weekOf(Date.parse(block.start_at)) === week.start).reduce((sum, block) => sum + minutesOf(block), 0);
      const exams = weekOf(Date.parse(exam.start_at)) === week.start ? 1 : 0;
      if (week.planned_min !== planned) throw new Error(week.start + ': planned ' + week.planned_min + ', counted ' + planned);
      if (week.exam_count !== exams) throw new Error(week.start + ': exams ' + week.exam_count + ', counted ' + exams);
      if (week.remaining_min !== 0) throw new Error(week.start + ': ' + week.remaining_min + ' min of estimates outside the blocks');
      // Every day 09:00–22:00 (780 min) less the classes holds more than the 480 a day may take,
      // so a week ahead has 7 × 480; this week, the days after today 480 each and today at most 480.
      const after = week.phase === 'ahead' ? 7 : 7 - isoWeekday(Date.now());
      const lower = after * 480;
      if (week.phase === 'ahead' ? week.available_min !== lower : week.available_min < lower || week.available_min > lower + 480) throw new Error(week.start + ': available ' + week.available_min + ', counted ' + lower + (week.phase === 'ahead' ? '' : '–' + (lower + 480)));
      const shown = await text('#term-week-' + week.start);
      const work = week.planned_min + week.remaining_min;
      const words = [work ? '할 일 ' + durationLabel(work) : '할 일 없음', '쓸 수 있는 시간 ' + durationLabel(week.available_min), ...(work ? [Math.round(work / week.available_min * 100) + '%'] : []), ...(exams ? ['시험 1개'] : [])];
      const missing = words.filter((word) => !shown.includes(word));
      if (missing.length) throw new Error(week.start + ' shows "' + shown + '" without ' + missing.join(', '));
      checked.push(week.start + ' ' + (work ? durationLabel(work) + '/' + durationLabel(week.available_min) + ' ' + Math.round(work / week.available_min * 100) + '%' : '할 일 없음') + (exams ? ' 시험 1' : ''));
    }
    await scrollTo('#term-week-' + overview.weeks.find((item) => item.phase === 'current').start);
    await settle();
    await shot('term-overview');
    return overview.weeks.length + ' weeks; ' + checked.join('; ');
  });

  let focusTitle;
  await step('열람실 × 집중: 집중과 함께 쓰기 → 블록 팝오버의 좌석 확인 (누르지 않음) → 집중 시작', async () => {
    await click('button', '열람실');
    await waitText('main', '집중과 함께 쓰기');
    await click('input', '집중과 함께 쓰기', { within: 'main' });
    await waitText('main', '집중과 함께 쓰기를 켰습니다. 좌석은 확인하지 않았습니다.');
    await scrollTo('#studium-focus-title');
    await settle();
    await shot('studium-focus-switch');
    await click('button', '오늘');
    await waitText('body', '오늘의 블록');
    const day = await ipc('planner_today');
    const block = day.blocks.find((line) => line.status === 'planned') ?? day.blocks[0];
    if (!block) throw new Error('No block today: run the check earlier in the day');
    focusTitle = block.title;
    await run('document.getElementById(arguments[0]).click();', ['today-block-row-' + block.id]);
    await settle();
    const seats = await text(POPOVER);
    if (!seats.includes('좌석 확인')) throw new Error('No 좌석 확인 in the popover: ' + seats.slice(0, 300));
    await shot('block-popover-seats');
    await click('button', '집중 시작', { within: POPOVER });
    await waitText('main h1', '집중');
    await waitText('main', '좌석 확인');
    await settle();
    await shot('focus-seats');
    const snapshot = await ipc('studium_snapshot');
    if (snapshot.running || (snapshot.results ?? []).some((result) => result.result)) throw new Error('A seat check ran: ' + JSON.stringify(snapshot).slice(0, 300));
    return block.title + '; the popover and the focus card offer 좌석 확인, nothing was asked of the school';
  });

  await step('열람실 미니 창의 집중 줄: 일시정지 → 다시 시작', async () => {
    const main = await wd('GET', '/session/' + session + '/window');
    await click('button', '열람실');
    await click('button', '미니 창 열기', { within: 'main' });
    await waitText('main', '미니 창을 열었습니다.');
    let mini = null;
    for (let tries = 0; tries < 25 && !mini; tries += 1) {
      mini = (await wd('GET', '/session/' + session + '/window/handles')).find((handle) => handle !== main) ?? null;
      if (!mini) await sleep(200);
    }
    if (!mini) throw new Error('The mini window has no WebDriver handle');
    await wd('POST', '/session/' + session + '/window', { handle: mini });
    try {
      await waitText('body', 'Studium 미니 창');
      await waitText('#mini-main', focusTitle);
      const timer = await text('#mini-main [role=timer]');
      await settle();
      await shot('mini-focus');
      await click('button', '일시정지', { within: '#mini-main' });
      await waitText('#mini-main', '다시 시작');
      const paused = await ipc('planner_active_session');
      if (paused?.state !== 'paused') throw new Error('The mini window\'s pause left the focus ' + paused?.state);
      await shot('mini-focus-paused');
      await click('button', '다시 시작', { within: '#mini-main' });
      await waitText('#mini-main', '일시정지');
      const resumed = await ipc('planner_active_session');
      if (resumed?.state !== 'active') throw new Error('The mini window\'s resume left the focus ' + resumed?.state);
      const room = await text('#mini-main');
      if (room.includes('기준 ')) throw new Error('The mini window shows a seat result nobody asked for');
      await click('button', '미니 창 닫기', { within: '#mini-main' });
      return 'timer ' + timer + ', paused and resumed from the mini window';
    } finally {
      await wd('POST', '/session/' + session + '/window', { handle: main });
    }
  });

  await step('설정 › 생활 정보: 빈 상태와 스위치 (받기는 누르지 않음)', async () => {
    await click('button', '설정');
    await click('button', '생활 정보', { within: 'main' });
    await waitText('main', '아직 받은 학사 일정이 없습니다.');
    await settle();
    await shot('campus-settings');
    await click('[role=switch]', '기숙사 식단', { within: 'main' });
    await waitText('main', '서강대학교 공지 확장 기능이 꺼져 있어 새 식단 글이 오지 않습니다.');
    await settle();
    await shot('campus-dorm-on');
    await click('[role=switch]', '기숙사 식단', { within: 'main' });
    await waitText('main', '아직 받은 학사 일정이 없습니다.');
    const status = await ipc('campus_status');
    if (status.calendar.last || status.calendar.fetching || status.calendar.years.length) throw new Error('Something was fetched: ' + JSON.stringify(status.calendar));
    return 'nothing received, 기숙사 식단 on and off; 학사 일정 ' + (status.settings.academic_calendar ? 'on' : 'off');
  });

  // A synthetic saved notice written into the profile while the app is closed
  // (no feed, no school): its dates are found at the next launch.
  const deadline = new Date(localDay(9) + 'T12:00:00');
  const noticeTitle = '교내 창업 경진대회 참가팀 모집';
  await step('공지 계획 세우기: AI 도우미가 준비되지 않으면 결정적 미리 채움', async () => {
    await quit();
    const database = join(profile, 'data', 'io.github.eflat4617.ohmyrhythm', 'rhythm.sqlite3');
    const body = '2026학년도 교내 창업 경진대회 참가팀을 모집합니다.\n신청 마감: ' + deadline.getFullYear() + '. ' + (deadline.getMonth() + 1) + '. ' + deadline.getDate() + '.(' + '일월화수목금토'[deadline.getDay()] + ') 17:00\n제출 서류: 사업계획서, 팀원 명단';
    const seeded = spawnSync('python3', ['-I', '-c', SEED_NOTICE, database, noticeTitle, body, localDay(-1)], { encoding: 'utf8' });
    if (seeded.status !== 0) throw new Error('Seeding failed: ' + seeded.stderr);
    await open();
    await click('button', '캘린더');
    await click('#calendar-view-month', '', { exact: false }).catch(() => {});
    if (deadline.getMonth() !== new Date().getMonth()) await click('button', '다음 달', { within: 'main' });
    await click('button', (deadline.getMonth() + 1) + '월 ' + deadline.getDate() + '일 ' + '일월화수목금토'[deadline.getDay()] + '요일', { within: 'main', exact: false });
    await click('button', noticeTitle, { within: 'main', exact: false });
    // The reader draws its revision, then its dates: press once it stands still.
    await waitText('main', '공지 속 날짜');
    await settle();
    await shot('notice-reader');
    let presses = 0;
    for (let tries = 0; ; tries += 1) {
      presses += 1;
      await click('button', '이 공지로 계획 세우기', { within: 'main' });
      await sleep(1000);
      if (await run('return !!document.querySelector("dialog[open]");')) break;
      if (tries === 2) throw new Error('No dialog after three presses: ' + JSON.stringify(await run('return { dialogs: document.querySelectorAll("dialog").length, active: document.activeElement?.outerHTML.slice(0, 200), alert: [...document.querySelectorAll("[role=alert]")].map((e) => e.textContent).join(" / ") };')));
    }
    await waitText(DIALOG, '무엇을 계획할까요?');
    // No model or key was saved: the AI 도우미 is on but cannot be used.
    await waitText(DIALOG, 'AI 없이 단계를 씁니다');
    await settle();
    await measure('계획 세우기 (공지)');
    await shot('notice-plan');
    const title = await run('return arguments[0].value;', [await field('제목', DIALOG)]);
    const day = await run('return [...document.querySelectorAll("dialog[open] input[type=date]")].map((e) => e.value);');
    const shown = await text(DIALOG);
    if (title !== noticeTitle) throw new Error('The title is ' + title);
    if (!day.includes(localDay(9))) throw new Error('The due date is ' + day.join(','));
    if (shown.includes('공지 읽는 중') || shown.includes('AI가 공지에서 읽음')) throw new Error('The AI 도우미 read the notice');
    await click('button', '닫기', { within: DIALOG });
    return 'title "' + title + '", due ' + day.join(',') + ' (the notice\'s deadline), no AI read; ' + (shown.match(/AI 없이 단계를 씁니다[^설]*/) ?? [''])[0].trim() + '; opened on press ' + presses;
  });

  await step('대화상자 크기 (WebKitGTK)', async () => Object.entries(dialogs).map(([name, [width, height]]) => name + ' ' + width + '×' + height).join(', '));
}

// Writes one saved public notice into a closed profile: argv database, title, body, published day.
const SEED_NOTICE = [
  'import sqlite3, sys',
  'database, title, body, day = sys.argv[1:5]',
  'db = sqlite3.connect(database)',
  'source = db.execute("SELECT id FROM sources WHERE family NOT IN (\'cybercampus\') AND supported=1 ORDER BY id LIMIT 1").fetchone()[0]',
  'url = "https://www.sogang.ac.kr/ko/detail/real-app-check"',
  'html = "".join("<p>" + line + "</p>" for line in body.split("\\n"))',
  'cursor = db.execute("INSERT INTO documents(source_id,external_id,canonical_url,title,published_at,body_html,body_text,content_hash,historical) VALUES(?,?,?,?,?,?,?,?,0)", (source, "real-app-check", url, title, day, html, body, "real-app-check"))',
  'document = cursor.lastrowid',
  'columns = {row[1] for row in db.execute("PRAGMA table_info(document_revisions)")}',
  'extra = {"body_hash": "real-app-check"} if "body_hash" in columns else {}',
  'names = ["document_id", "canonical_url", "title", "published_at", "original", "body_html", "body_text", "content_hash"] + list(extra)',
  'values = [document, url, title, day, "{}", html, body, "real-app-check"] + list(extra.values())',
  'db.execute("INSERT INTO document_revisions(" + ",".join(names) + ") VALUES(" + ",".join("?" for _ in names) + ")", values)',
  'db.execute("INSERT INTO document_state(document_id,saved,saved_at) VALUES(?,1,strftime(\'%Y-%m-%dT%H:%M:%fZ\',\'now\'))", (document,))',
  'db.commit()',
].join('\n');


// ---- Device sync (`--scenario sync`) ----

// The server listens on a loopback port of its own; the second device reaches it through a
// forwarder on another loopback address. A device keeps its token in the OS store under the
// server's origin (token.rs), so two devices on one machine need two origins.
const serverPort = port + 20;
const ORIGIN_A = 'http://127.0.0.1:' + serverPort;
const ORIGIN_B = 'http://127.0.0.2:' + serverPort;
let syncServer = null;
let serverLogHandle = null;
let forwarder = null;
let serverDir = null;

// The dialog plugin's native confirmation (lib/confirm.ts) is a GTK window WebDriver cannot reach:
// answered in the page (OK unless window.__confirmAnswer is false), its words recorded.
// Tauri defines __TAURI_INTERNALS__.invoke read-only; its IPC is a fetch of ipc://localhost/<command>
// on Linux (window.ipc.postMessage after a failed fetch), so the answer is given there.
const CONFIRMS = 'if (!window.__confirms) { window.__confirms = []; const command = encodeURIComponent("plugin:dialog|message");'
  + 'const answer = (payload) => { window.__confirms.push(payload.message); const custom = payload.buttons && payload.buttons.OkCancelCustom;'
  + 'const yes = window.__confirmAnswer !== false; return custom ? custom[yes ? 0 : 1] : yes ? "Ok" : "Cancel"; };'
  + 'const original = window.fetch; window.fetch = function (resource, init) { const url = String((resource && resource.url) || resource);'
  + 'if (url.startsWith("ipc:") && url.endsWith("/" + command)) return Promise.resolve(new Response(JSON.stringify(answer(JSON.parse(init.body))), { headers: { "Content-Type": "application/json", "Tauri-Response": "ok" } }));'
  + 'return original.call(this, resource, init); };'
  + 'if (window.ipc && window.ipc.postMessage) { const post = window.ipc.postMessage.bind(window.ipc); try { window.ipc.postMessage = function (data) { const message = JSON.parse(data);'
  + 'if (message.cmd === "plugin:dialog|message") { window.__TAURI_INTERNALS__.runCallback(message.callback, answer(message.payload)); return; } return post(data); }; } catch (error) { /* read-only: the fetch path is the one Linux uses */ } } } return true;';
async function openDevice() {
  await open();
  await run(CONFIRMS);
}
const answerConfirm = (yes) => run('window.__confirmAnswer = arguments[0]; return true;', [yes]);
const confirmsSeen = () => run('return (window.__confirms || []).length;');
async function confirmed(before, timeout = 15000) {
  const until = Date.now() + timeout;
  for (;;) {
    const seen = await run('return window.__confirms || [];');
    if (seen.length > before) return seen[seen.length - 1];
    if (Date.now() > until) throw new Error('No confirmation was asked');
    await sleep(200);
  }
}

// One command of the server's CLI on the scenario's data directory.
function serverCommand(...argv) {
  const result = spawnSync(serverBinary, [...argv, '--data-dir', serverDir], { encoding: 'utf8' });
  if (result.status !== 0) throw new Error('rhythm-sync-server ' + argv[0] + ' failed: ' + result.stdout + result.stderr);
  return result.stdout;
}
// head and record count from the server's own check: of the one account's space when the server has accounts
// (every scenario's since DECISIONS U48), the one-space check of that space's own directory.
function spaceDir() {
  if (!existsSync(join(serverDir, 'accounts.sqlite3'))) return serverDir;
  const ids = readdirSync(join(serverDir, 'accounts')).filter((name) => existsSync(join(serverDir, 'accounts', name, 'space', 'sync.sqlite3')));
  if (ids.length !== 1) throw new Error(ids.length + ' account spaces on the server');
  return join(serverDir, 'accounts', ids[0], 'space');
}
function serverHead() {
  const space = spaceDir();
  const result = spawnSync(serverBinary, ['check', '--data-dir', space], { encoding: 'utf8' });
  if (result.status !== 0) throw new Error('rhythm-sync-server check failed: ' + result.stdout + result.stderr);
  const checked = result.stdout;
  const match = /head (\d+), (\d+) records \((\d+) tombstones\)/.exec(checked);
  if (!match || !checked.includes('The data file is consistent.')) throw new Error('check: ' + checked);
  return { head: Number(match[1]), records: Number(match[2]), tombstones: Number(match[3]) };
}

async function waitDriver() {
  for (let tries = 0; ; tries += 1) {
    try { await wd('GET', '/status'); return; } catch { if (tries > 100) throw new Error('tauri-driver did not start; see ' + logPath); await sleep(200); }
  }
}

async function firstRun() {
  await openDevice();
  await click('button', '다음');
  await waitText('main', '사용할 기능 고르기');
  await click('button', '계획 사용 설정');
  // The wizard's steps follow the extensions: 다음 before the switch reads on would skip 계획's own step.
  await waitFor(async () => (await run('const s = [...document.querySelectorAll("[role=switch]")].find((e) => e.getAttribute("aria-label") === "계획 사용 설정"); return s ? s.getAttribute("aria-checked") : null;')) === 'true', '계획 사용 설정 on');
  await click('button', '다음');
  await waitText('main', '계획에 쓸 시간');
  await click('button', '다음');
  await waitText('main', '준비가 끝났습니다');
  await click('button', '시작하기');
  await waitText('body', '오늘 잡힌 블록이 없습니다', 15000);
}
async function openTodos() {
  await click('button', '할 일');
  await waitText('main h1', '할 일');
}
async function addTask(title) {
  await openTodos();
  await click('button', '할 일 추가', { within: 'main' });
  await settle();
  await fill(await field('제목', 'main'), title);
  await click('button', '추가', { within: 'main' });
  await waitText('main .task-title', title);
}
async function renameTask(from, to) {
  await openTodos();
  await click('button', from + ' 수정');
  await settle();
  await fill(await field('제목', 'main'), to);
  await click('button', '저장', { within: 'main' });
  await waitText('main .task-title', to);
}
const taskTitles = async () => (await ipc('planner_list_open_tasks')).map((task) => task.title).sort();
const PANE = '#device-sync-settings';
async function syncPane() {
  await click('button', '설정');
  await click('button', '기기 동기화', { within: '.settings-nav' });
  await find(PANE + ' #device-sync-state', '', { exact: false, timeout: 15000 });
}
const syncState = async () => (await ipc('device_sync_status')).state;
// 지금 동기화, as the person presses it.
async function syncNow() {
  await syncPane();
  await click('button', '지금 동기화', { within: PANE });
  await waitText(PANE, '이 기기와 서버를 맞췄습니다.', 30000);
}
// 초대 코드로 시작 (with `invite`) or 로그인 in 설정 › 기기 동기화, which opens on the Rhythm 계정's login: no other
// way to join and no address to type (DECISIONS U48; the app's RHYTHM_ACCOUNT_SERVER names the run's server).
async function joinAccount({ name, password, device, invite = null }) {
  await syncPane();
  const other = await run('return ["device-sync-account-origin", "device-sync-origin", "device-sync-code"].filter((id) => document.getElementById(id))'
    + '.concat([...document.querySelectorAll(arguments[0] + " button")].map((b) => b.textContent.trim()).filter((t) => /짝짓기|내 서버/.test(t)));', [PANE]);
  if (other.length) throw new Error('The pane still offers ' + other.join(', '));
  if (invite) await click('button', '초대 코드로 시작', { within: PANE });
  await fill(await field('아이디', PANE), name);
  if (invite) {
    await fill(await field('초대 코드', PANE), invite);
    await fill(await field('새 비밀번호', PANE), password);
    await fill(await field('새 비밀번호 확인', PANE), password);
  } else await fill(await field('비밀번호', PANE), password);
  await fill(await field('기기 이름', PANE), device);
  const pressed = Date.now();
  await click('button', invite ? '초대 코드로 시작' : '로그인', { within: PANE });
  await waitText(PANE, invite ? '초대 코드로 계정을 시작했습니다.' : '로그인했습니다.', 90000);
  return ((Date.now() - pressed) / 1000).toFixed(1) + ' s';
}
// 로그아웃, after its confirmation: the question.
async function logOutHere() {
  await syncPane();
  await answerConfirm(true);
  const before = await confirmsSeen();
  await click('button', '로그아웃', { within: PANE });
  const asked = await confirmed(before);
  await waitText(PANE, '로그아웃했습니다.', 30000);
  return asked;
}
// The account server's CLI (its pepper beside the data directory, in the first device's profile).
const accountCli = (...argv) => serverCommand('account', ...argv, '--pepper', join(devices[0].profile, 'pepper'));
// 합치기 reads the preview and asks; a first press answered 취소 keeps the preview on the pane.
async function merge({ cancelFirst }) {
  let question = null;
  let preview = null;
  if (cancelFirst) {
    await answerConfirm(false);
    const before = await confirmsSeen();
    await click('button', '합치기', { within: PANE });
    question = await confirmed(before);
    await find('#device-sync-preview', '', { exact: false, timeout: 15000 });
    preview = await text('#device-sync-preview');
    if (await syncState() !== 'off') throw new Error('취소 still merged');
    await settle();
    await shot(current.label + '-merge-preview');
  }
  await answerConfirm(true);
  const before = await confirmsSeen();
  await click('button', '합치기', { within: PANE });
  question ??= await confirmed(before);
  await waitText(PANE, '기기 동기화를 켰습니다.', 60000);
  if (await syncState() !== 'on') throw new Error('Sync is not on after 합치기');
  return { question, preview };
}

async function sync() {
  const A = devices[0];
  let B = null;
  const shown = (value) => value.replace(/\s+/g, ' ').trim();
  const seen = {};
  // The run's own account, its password made for the run (at least ten characters: never a real one).
  const NAME = 'minji';
  const PASSWORD = 'sync-' + randomBytes(12).toString('base64url');
  const keyring = (device) => ({ token: secretItems(device, SYNC_SERVICE), key: secretItems(device, ACCOUNT_SERVICE) });

  await step('계정 서버: init --accounts → serve → account add (임시 폴더, 루프백, 127.0.0.2로 하나 더)', async () => {
    const made = await startAccountServer(A, join(A.profile, 'pepper'));
    forwarder = createServer((socket) => {
      const upstream = connect(serverPort, '127.0.0.1');
      socket.pipe(upstream).pipe(socket);
      socket.on('error', () => upstream.destroy());
      upstream.on('error', () => socket.destroy());
    });
    await new Promise((resolve, reject) => { forwarder.once('error', reject); forwarder.listen(serverPort, '127.0.0.2', resolve); });
    if ((await (await fetch(ORIGIN_B + '/healthz')).json()).status !== 'ok') throw new Error('The forwarder does not reach the server');
    const added = accountCli('add', NAME);
    seen.invite = /[0-9A-Z]{5}-[0-9A-Z]{5}/.exec(added)?.[0];
    if (!seen.invite) throw new Error('No invitation code in: ' + shown(added));
    return shown(made.split('\n')[0].replace(serverDir, '<임시 폴더>')) + '; ' + ORIGIN_A + ' and ' + ORIGIN_B + '; account ' + NAME + ' with an invitation';
  });

  await step('노트북: 첫 실행 → 계획 켜기 → 할 일', async () => {
    await waitDriver();
    await firstRun();
    await addTask('운영체제 보고서');
    await settle();
    await shot('a-todos');
    return (await taskTitles()).join(', ');
  });

  await step('노트북: 초대 코드로 시작 → 합치기 (빈 서버)', async () => {
    seen.joined = await joinAccount({ name: NAME, password: PASSWORD, device: '노트북', invite: seen.invite });
    await settle();
    await shot('a-joined');
    const { question } = await merge({ cancelFirst: false });
    if (!question.includes('서버가 비어 있어 이 기기의 자료')) throw new Error('The confirmation said: ' + question);
    const server = serverHead();
    if (server.head < 1 || server.records < 1) throw new Error('Nothing reached the server: ' + JSON.stringify(server));
    await settle();
    await shot('a-merged');
    return 'redeemed in ' + seen.joined + '; ' + shown(question.split('\n\n')[1]) + ' Server head ' + server.head + ', ' + server.records + ' records';
  });

  await step('노트북: 새 기기 연결은 같은 계정으로 로그인하라고 말함 (코드 없음)', async () => {
    const said = shown(await text('#device-sync-new-login'));
    if (!said.includes('아이디 ' + NAME)) throw new Error('새 기기 연결 says ' + said);
    if (await run('return [...document.querySelectorAll(arguments[0] + " button")].some((b) => b.textContent.trim() === "새 기기 연결");', [PANE])) throw new Error('A 새 기기 연결 button is there');
    await settle();
    await shot('a-new-device');
    return '"' + said + '"';
  });

  await step('데스크톱: 메모리를 보고 함께 띄우기 → 첫 실행 → 할 일', async () => {
    const available = Number(/MemAvailable:\s+(\d+)/.exec(readFileSync('/proc/meminfo', 'utf8'))[1]) / 1024;
    if (available < 2500) throw new Error('Only ' + Math.round(available) + ' MiB available: run the devices one at a time');
    B = launch('b', port + 2);
    devices.push(B);
    use(B);
    await waitDriver();
    await firstRun();
    await addTask('발표 자료 만들기');
    return Math.round(available) + ' MiB available before the second app; ' + (await taskTitles()).join(', ');
  });

  await step('데스크톱: 같은 계정으로 로그인 → 합치기 미리 보기(취소) → 합치기', async () => {
    const took = await joinAccount({ name: NAME, password: PASSWORD, device: '데스크톱' });
    const joined = await ipc('device_sync_status');
    if (joined.origin !== ORIGIN_B || joined.account?.name !== NAME) throw new Error('After 로그인: ' + JSON.stringify({ origin: joined.origin, account: joined.account?.name }));
    const { question, preview } = await merge({ cancelFirst: true });
    if (!preview.includes('서버에만 있는 항목') || !preview.includes('이 기기에만 있는 항목')) throw new Error('The preview said: ' + preview);
    await settle();
    await shot('b-merged');
    const titles = await taskTitles();
    if (!titles.includes('운영체제 보고서') || !titles.includes('발표 자료 만들기')) throw new Error('Tasks here: ' + titles.join(', '));
    // What the merge logged here: the preview's "다름" counts records that differ in any field, the log only values this device lost.
    const logged = (await ipc('device_sync_conflicts')).map((entry) => entry.label + ' ' + (entry.field ?? '삭제'));
    return 'logged in in ' + took + ' at ' + ORIGIN_B + '; preview "' + shown(preview) + '"; asked "' + shown(question.split('\n\n')[1]) + '"; conflicts logged: ' + (logged.join(', ') || 'none');
  });

  await step('반대편에서 보기: 두 기기의 할 일이 같다', async () => {
    await openTodos();
    await waitText('main', '운영체제 보고서');
    await settle();
    await shot('b-todos-both');
    use(A);
    await syncNow();
    await openTodos();
    await waitText('main', '발표 자료 만들기', 15000);
    await settle();
    await shot('a-todos-both');
    const titles = await taskTitles();
    use(B);
    const there = await taskTitles();
    if (JSON.stringify(titles) !== JSON.stringify(there)) throw new Error('노트북 ' + titles.join(', ') + ' / 데스크톱 ' + there.join(', '));
    return titles.join(', ') + ' on both';
  });

  await step('다른 기기의 집중: 확인 필요가 아니고 닫았다 열어도 그대로', async () => {
    use(A);
    await openTodos();
    await click('button', '운영체제 보고서 집중 시작');
    await waitText('main h1', '집중');
    await syncNow();
    use(B);
    await syncNow();
    const row = '집중 중 · 다른 기기 · 운영체제 보고서';
    await waitText('.sidebar', row, 15000);
    await click('button', row);
    await waitText('#focus-elsewhere', '다른 기기에서 시작한 집중입니다.');
    await settle();
    await shot('b-focus-elsewhere');
    // A normal quit pauses this device's session only; the reopened window does not take another device's for one left running.
    await quit();
    await openDevice();
    await waitText('.sidebar', row, 15000);
    if ((await run('return document.querySelector(".sidebar")?.textContent ?? "";')).includes('확인 필요')) throw new Error('Shown as left running');
    const active = await ipc('planner_active_session');
    if (active?.state !== 'active' || active.this_device !== false) throw new Error('The session here: ' + JSON.stringify(active));
    // 노트북 pauses it, as its own.
    use(A);
    await click('button', '집중 중 · 운영체제 보고서');
    await click('button', '일시정지', { within: 'main' });
    await waitText('.sidebar', '일시정지 · 운영체제 보고서');
    await syncNow();
    use(B);
    await syncNow();
    await waitText('.sidebar', '일시정지 · 다른 기기 · 운영체제 보고서', 15000);
    return 'the 데스크톱 showed "' + row + '" and kept it active across its own quit; paused on the 노트북, it reads paused here';
  });

  await step('같은 칸 충돌 → 내 값으로 되돌리기', async () => {
    use(B);
    await syncPane();
    await click('button', '일시 중지', { within: PANE });
    await waitText(PANE, '일시 중지했습니다.');
    use(A);
    await renameTask('운영체제 보고서', '운영체제 보고서 (노트북)');
    await syncNow();
    use(B);
    await renameTask('운영체제 보고서', '운영체제 보고서 (데스크톱)');
    await syncPane();
    await click('button', '다시 켜기', { within: PANE });
    const conflict = '제목: 내 값 “운영체제 보고서 (데스크톱)” → 남은 값 “운영체제 보고서 (노트북)”';
    await waitText('#device-sync-conflicts', conflict, 30000);
    const kept = await taskTitles();
    if (!kept.includes('운영체제 보고서 (노트북)')) throw new Error('Tasks here after the round: ' + kept.join(', '));
    await settle();
    await shot('b-conflict');
    await click('button', '내 값으로 되돌리기', { within: '#device-sync-conflicts' });
    await waitText(PANE, '내 값으로 되돌렸습니다.');
    await waitText('#device-sync-conflicts', '내 값으로 되돌림');
    await syncNow();
    use(A);
    await syncNow();
    await openTodos();
    await waitText('main', '운영체제 보고서 (데스크톱)', 15000);
    await settle();
    await shot('a-reverted-value');
    return 'the server kept the 노트북\'s title, the 데스크톱 logged its own ("' + conflict + '") and put it back; the 노트북 now reads it';
  });

  await step('삭제가 반대편에 닿는다', async () => {
    use(A);
    await openTodos();
    const before = await confirmsSeen();
    await click('button', '발표 자료 만들기 삭제');
    const question = await confirmed(before);
    await syncNow();
    use(B);
    await syncNow();
    const titles = await taskTitles();
    if (titles.includes('발표 자료 만들기')) throw new Error('Still here: ' + titles.join(', '));
    await openTodos();
    await settle();
    await shot('b-deleted');
    const server = serverHead();
    return 'asked "' + shown(question) + '"; here now ' + titles.join(', ') + '; server head ' + server.head + ', ' + server.tombstones + ' tombstones';
  });

  await step('서버와 같은지 확인 (두 기기)', async () => {
    const answers = [];
    for (const device of [B, A]) {
      use(device);
      await syncPane();
      await click('button', '서버와 같은지 확인', { within: PANE });
      answers.push(await waitText('#device-sync-check-result', '이 기기와 서버의 자료가 같습니다.', 30000));
    }
    await settle();
    await shot('a-check-same');
    return answers.map(shown).join(' / ');
  });

  await step('데스크톱: 백업 → 바꾸기 → 복원 → 고르기 → 이 기기를 서버에 맞추기', async () => {
    use(B);
    const archive = join(out, 'sync-check.rhythm-backup');
    rmSync(archive, { force: true });
    const operation = () => run('return crypto.randomUUID();');
    await ipc('backup_create', { destination: archive, operationId: await operation() });
    // Made after the backup and sent to the server: the restore takes it away here, the choice brings it back.
    await addTask('백업 뒤에 만든 할 일');
    await syncNow();
    const { pid } = appWindow();
    await run('const [s, o] = arguments; window.__TAURI_INTERNALS__.invoke("backup_restore", { source: s, confirmed: true, operationId: o }); return true;', [archive, await operation()]);
    const until = Date.now() + 30000;
    while (existsSync('/proc/' + pid)) {
      if (Date.now() > until) throw new Error('The app did not quit to restore');
      await sleep(200);
    }
    await wd('DELETE', '/session/' + session).catch(() => {});
    session = null;
    await openDevice();
    await waitText('body', '백업 복원을 마쳤습니다', 20000);
    await waitText('.sidebar', '기기 동기화 · 고르기 필요', 15000);
    const status = await ipc('device_sync_status');
    if (status.state !== 'choose' || status.choose_reason !== 'restored') throw new Error('After the restore: ' + JSON.stringify(status));
    if ((await taskTitles()).includes('백업 뒤에 만든 할 일')) throw new Error('The restore kept a task made after the backup');
    const head = serverHead().head;
    await settle();
    await shot('b-restored');
    await click('button', '기기 동기화 · 고르기 필요');
    await click('button', '고르기', { within: PANE });
    await waitText(DIALOG, '기기 동기화 이어 가기');
    await settle();
    const box = await measure('기기 동기화 이어 가기');
    await shot('b-choice-dialog');
    // Nothing was pulled or pushed while it waited (I12).
    if (serverHead().head !== head) throw new Error('The server moved while the device waited for a choice');
    await click('button', '이 기기를 서버에 맞추기', { within: DIALOG });
    await waitText(PANE, '이 기기를 서버에 맞추기를 마쳤습니다.', 60000);
    const done = await text(PANE + ' .archive-feedback');
    if (await syncState() !== 'on') throw new Error('Sync is not on after the choice');
    const titles = await taskTitles();
    if (!titles.includes('백업 뒤에 만든 할 일')) throw new Error('Tasks after matching: ' + titles.join(', '));
    await settle();
    await shot('b-matched');
    rmSync(archive, { force: true });
    return 'dialog ' + box.join('×') + '; "' + shown(done) + '"; tasks ' + titles.join(', ');
  });

  await step('데스크톱: 백업 → 이름 바꾸기 → 복원 → 고르기 → 복원한 자료를 서버에 올리기 (서버가 먼저 백업)', async () => {
    use(B);
    const archive = join(out, 'sync-upload.rhythm-backup');
    rmSync(archive, { force: true });
    const operation = () => run('return crypto.randomUUID();');
    await ipc('backup_create', { destination: archive, operationId: await operation() });
    // Renamed after the backup and sent to the server: the upload puts the backup's title back on the server.
    await renameTask('백업 뒤에 만든 할 일', '백업 뒤에 바꾼 이름');
    await syncNow();
    const pre = () => (existsSync(join(spaceDir(), 'backups')) ? readdirSync(join(spaceDir(), 'backups')) : []).filter((name) => name.startsWith('pre-upload-')).length;
    const before = pre();
    const { pid } = appWindow();
    await run('const [s, o] = arguments; window.__TAURI_INTERNALS__.invoke("backup_restore", { source: s, confirmed: true, operationId: o }); return true;', [archive, await operation()]);
    const until = Date.now() + 30000;
    while (existsSync('/proc/' + pid)) {
      if (Date.now() > until) throw new Error('The app did not quit to restore');
      await sleep(200);
    }
    await wd('DELETE', '/session/' + session).catch(() => {});
    session = null;
    await openDevice();
    await waitText('body', '백업 복원을 마쳤습니다', 20000);
    await waitText('.sidebar', '기기 동기화 · 고르기 필요', 15000);
    if ((await ipc('device_sync_status')).choose_reason !== 'restored') throw new Error('Not waiting for the restore\'s choice');
    await click('button', '기기 동기화 · 고르기 필요');
    await click('button', '고르기', { within: PANE });
    await waitText(DIALOG, '기기 동기화 이어 가기');
    await click('button', '복원한 자료를 서버에 올리기', { within: DIALOG });
    await waitText(PANE, '복원한 자료를 서버에 올리기를 마쳤습니다.', 60000);
    if (await syncState() !== 'on') throw new Error('Sync is not on after the upload');
    const here = await taskTitles();
    if (!here.includes('백업 뒤에 만든 할 일') || here.includes('백업 뒤에 바꾼 이름')) throw new Error('Tasks after the upload: ' + here.join(', '));
    if (pre() <= before) throw new Error('The server made no pre-upload backup');
    await settle();
    await shot('b-uploaded');
    use(A);
    await syncNow();
    const there = await taskTitles();
    if (!there.includes('백업 뒤에 만든 할 일') || there.includes('백업 뒤에 바꾼 이름')) throw new Error('노트북 after the upload: ' + there.join(', '));
    rmSync(archive, { force: true });
    return 'the restored title went up over the renamed one (the 노트북 reads it too); the server backed itself up first (' + pre() + ' pre-upload backup(s))';
  });

  await step('데스크톱: 로그아웃 → 그 사이 할 일 지우기 → 다시 로그인 → 합치기 (로그아웃하기 전에 맞춘 상태에서 3방향, D66)', async () => {
    use(B);
    const asked = await logOutHere();
    if (await syncState() !== 'off' || (await ipc('device_sync_status')).paired) throw new Error('Still logged in');
    const left = keyring(B);
    if (left.token || left.key) throw new Error('Keyring after 로그아웃: ' + JSON.stringify(left));
    // Deleted while logged out: a two-way merge would bring it back from the server; three ways from the kept base, it goes.
    await openTodos();
    const before = await confirmsSeen();
    await click('button', '백업 뒤에 만든 할 일 삭제');
    await confirmed(before);
    seen.relogin = await joinAccount({ name: NAME, password: PASSWORD, device: '데스크톱' });
    const { preview } = await merge({ cancelFirst: true });
    // Three ways: the deletion (a task's deleted_at) is this device's own change since the base, not a difference to settle.
    if (!/이 기기에서 (바꾼|지운) 항목/.test(preview) || preview.includes('양쪽에서 다른 항목')) throw new Error('The preview said: ' + preview);
    const here = await taskTitles();
    if (here.includes('백업 뒤에 만든 할 일')) throw new Error('The deleted task came back: ' + here.join(', '));
    await settle();
    await shot('b-rejoined');
    use(A);
    await syncNow();
    const there = await taskTitles();
    if (there.includes('백업 뒤에 만든 할 일')) throw new Error('The deletion did not reach the 노트북: ' + there.join(', '));
    return 'asked "' + shown(asked).slice(0, 60) + '…"; no token or account key after 로그아웃; logged in again in ' + seen.relogin + '; preview "' + shown(preview) + '"; both read ' + there.join(', ');
  });

  await step('노트북: 기기 목록에서 데스크톱 연결 끊기 → 데스크톱은 폐기됨 → 로그아웃', async () => {
    use(A);
    await syncPane();
    await click('button', '기기 목록 보기', { within: PANE });
    await waitText('#device-sync-devices', '데스크톱', 15000);
    await answerConfirm(true);
    const before = await confirmsSeen();
    await click('button', '데스크톱 연결 끊기', { within: '#device-sync-devices' });
    const question = await confirmed(before);
    await waitText(PANE, '‘데스크톱’ 기기의 연결을 끊었습니다.', 15000);
    await settle();
    await shot('a-revoked-other');
    use(B);
    await syncPane();
    // The next round hears it: 지금 동기화, unless the loop's own round heard it first.
    if (await syncState() === 'on') await click('button', '지금 동기화', { within: PANE }).catch(() => {});
    await waitText(PANE + ' #device-sync-state', '폐기됨', 30000);
    const message = await text('#device-sync-message');
    await waitText('.sidebar', '기기 동기화 · 폐기됨', 15000);
    await settle();
    await shot('b-revoked');
    const kept = await taskTitles();
    const asked = await logOutHere();
    const left = keyring(B);
    if (await syncState() !== 'off' || left.token || left.key) throw new Error('After 로그아웃: ' + JSON.stringify(left));
    return 'asked "' + shown(question) + '"; the 데스크톱 read "' + shown(message) + '" and kept ' + kept.join(', ') + '; logged out ("' + shown(asked).slice(0, 40) + '…")';
  });

  await step('정리: 노트북 로그아웃, 토큰과 계정 열쇠가 남지 않음, 서버의 기기 목록', async () => {
    use(A);
    await logOutHere();
    const listed = accountCli('devices', NAME);
    const left = keyring(A);
    if (left.token || left.key) throw new Error('Keyring items left: ' + JSON.stringify(left));
    return 'account devices: ' + shown(listed) + '; no token or account key left in either keyring';
  });

  await step('대화상자 크기 (WebKitGTK)', async () => Object.entries(dialogs).map(([name, [width, height]]) => name + ' ' + width + '×' + height).join(', '));
}

// ---- The first stem with the phone (`--scenario m1`, PHASE6-PLAN §3 M1) ----

// Every hour of every day is free (the time zone the run gives both devices), so
// the plan's first block lands on the clock the scenario needs, not on the
// default weekday hours.
async function allDay() {
  const { version, ...hours } = await ipc('planner_get_availability');
  hours.time_zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  hours.rules = [1, 2, 3, 4, 5, 6, 7].map((weekday) => ({ weekday, start_local: '00:00', end_local: '24:00', kind: 'work' }));
  hours.prefs = { ...hours.prefs, day_start_local: '00:00', day_end_local: '24:00', max_daily_focus_min: 480 };
  await ipc('planner_put_availability', { availability: hours, expectedVersion: version });
}

// The conflicts a merge's preview says it will log (src/lib/device-sync.ts previewText): the values this
// device loses and the items deleted here whose content stays in the list.
function previewConflicts(said) {
  const number = (pattern) => Number((pattern.exec(said)?.[1] ?? '0').replace(/,/g, ''));
  return number(/이 기기의 값 ([\d,]+)개/) + number(/지워지는 이 기기의 항목 ([\d,]+)개/);
}
const LAPTOP_TASK = '발표 자료 찾기 (노트북)';

async function m1() {
  const turns = rendezvous(rendezvousDir, 'desktop', 'phone');
  const A = devices[0];
  const shown = (value) => value.replace(/\s+/g, ' ').trim();
  const seen = {};
  const PLAN_TITLE = '통계학 발표 준비';
  // The run's own account: the phone starts it with the invitation, the 노트북 logs in (DECISIONS U48: no pairing).
  // The password is made for the run, at least ten characters, never a real one.
  const ACCOUNT = 'minji';
  const PASSWORD = 'm1-' + randomBytes(12).toString('hex');
  try {
    await step('계정 서버: init --accounts → serve → account add (임시 폴더, 루프백) → 휴대폰에 초대', async () => {
      const made = await startAccountServer(A, join(A.profile, 'pepper'));
      const added = accountCli('add', ACCOUNT);
      const invite = /[0-9A-Z]{5}-[0-9A-Z]{5}/.exec(added)?.[0];
      if (!invite) throw new Error('No invitation code in: ' + shown(added));
      turns.signal('server', { port: serverPort, account: ACCOUNT, invite, password: PASSWORD });
      return shown(made.split('\n')[0].replace(serverDir, '<임시 폴더>')) + '; ' + ORIGIN_A + '; account ' + ACCOUNT + ' and its invitation handed to the phone';
    });

    await step('노트북: 첫 실행 → 계획 켜기', async () => {
      await waitDriver();
      await firstRun();
      await settle();
      await shot('desktop-today');
      return 'planner on; time zone ' + Intl.DateTimeFormat().resolvedOptions().timeZone;
    });

    await step('노트북: 할 일 하나 → 휴대폰이 시작한 계정에 로그인 → 합치기 (미리 보기의 충돌 수 = 적힌 수) → 휴대폰의 할 일', async () => {
      // A task of the 노트북's own in its Inbox before it merges: the first merge's repair moves it into the
      // server's Inbox and logs that, which the preview must count (Z4, S5).
      await addTask(LAPTOP_TASK);
      const phone = await turns.wait('phone-merged', { timeout: 25 * 60000 });
      seen.task = phone.task;
      const took = await joinAccount({ name: ACCOUNT, password: PASSWORD, device: '노트북' });
      const { question } = await merge({ cancelFirst: false });
      const said = previewConflicts(question);
      const conflicts = await ipc('device_sync_conflicts');
      if (said !== conflicts.length) throw new Error('The preview said ' + said + ' conflict(s), the merge logged ' + conflicts.length + ': ' + shown(question));
      await openTodos();
      await waitText('main', phone.task, 15000);
      await settle();
      await shot('desktop-phone-task');
      const logged = conflicts.map((entry) => entry.label + ' ' + (entry.field ?? '삭제'));
      return 'logged in in ' + took + '; asked "' + shown(question.split('\n\n')[1] ?? question) + '"; the preview\'s ' + said + ' = ' + conflicts.length + ' logged (' + (logged.join(', ') || 'none')
        + '); 할 일 here: ' + (await taskTitles()).join(', ');
    });

    await step('노트북: 계획 세우기(직접 쓰기) → 단계 승인 → 일정 확정 → 지금 동기화', async () => {
      // The next 25 minutes are taken off, so the first block starts after them and its
      // reminder (10 minutes before) comes while the phone waits with the app closed.
      await allDay();
      await hold(25);
      await planFlow({ title: PLAN_TITLE, date: localDay(2), evening: { hour: '6', minute: '00' }, scope: 'small', shotPrefix: 'desktop-plan' });
      await shot('desktop-plan-candidates');
      await confirmCandidate('앞당겨 끝내기');
      await settle();
      await shot('desktop-plan-confirmed');
      await click('button', '닫기', { within: DIALOG });
      const today = await ipc('planner_today');
      const first = [...today.blocks].sort((a, b) => Date.parse(a.start_at) - Date.parse(b.start_at))[0];
      if (!first) throw new Error('오늘 has no block: ' + JSON.stringify(today).slice(0, 300));
      const lead = Date.parse(first.start_at) - 10 * 60000 - Date.now();
      if (lead < 8 * 60000) throw new Error('The first block starts at ' + first.start_at + ': its reminder comes too soon for the phone');
      await syncNow();
      await click('button', '오늘');
      await waitText('main h1', '오늘');
      await waitText('.today-blocks', first.title, 15000);
      await settle();
      await shot('desktop-today-blocks');
      seen.block = first;
      turns.signal('planned', { block: { id: first.id, start_at: first.start_at, title: first.title }, plan: PLAN_TITLE, blocks: today.blocks.length });
      return today.blocks.length + ' block(s) today, the first "' + first.title + '" at ' + first.start_at + ' (its reminder in ' + Math.round(lead / 60000) + ' min)';
    });

    await step('노트북: 휴대폰의 집중이 끝냄과 회고로 옴', async () => {
      const phone = await turns.wait('focused', { timeout: 50 * 60000 });
      await syncNow();
      const start = Date.parse(seen.block.start_at);
      const page = await ipc('planner_list_blocks', { query: { from: new Date(start - 86400000).toISOString(), to: new Date(start + 86400000).toISOString(), limit: 500 } });
      const block = page.items.find((item) => item.id === seen.block.id);
      if (block?.status !== 'done') throw new Error('The block here: ' + JSON.stringify(block));
      const profile = await ipc('planner_get_estimation_profile');
      const record = profile.items.find((item) => item.task_id === seen.block.task_id);
      if (!record) throw new Error('No review of ' + seen.block.title + ' in 내 패턴: ' + JSON.stringify(profile.items).slice(0, 300));
      await click('button', '오늘');
      await waitText('main h1', '오늘');
      const counts = await text('.today-plan .today-counts');
      await settle();
      await shot('desktop-today-after-focus');
      await openTodos();
      await click('button', '내 패턴', { within: 'main' });
      await waitText('main', seen.block.title, 15000);
      await settle();
      await shot('desktop-patterns');
      await click('button', '할 일 목록', { within: 'main' });
      await waitText('main', seen.task, 8000);
      turns.signal('desktop-saw-focus');
      return 'block ' + block.status + (counts ? ' ("' + shown(counts) + '")' : '') + '; 내 패턴 holds the review of "' + record.task_title + '" ('
        + record.actual_focus_min + ' of ' + record.estimated_p50 + ' min); the phone\'s session ' + phone.session + ' ' + phone.outcome;
    });

    await step('같은 칸 충돌: 휴대폰이 멈춘 사이 노트북이 할 일 이름을 바꿈', async () => {
      await turns.wait('phone-paused', { timeout: 10 * 60000 });
      seen.renamed = seen.task + ' (노트북)';
      await renameTask(seen.task, seen.renamed);
      await syncNow();
      turns.signal('desktop-renamed', { title: seen.renamed });
      return '"' + seen.task + '" → "' + seen.renamed + '", on the server first';
    });

    await step('노트북: 서버에 먼저 오른 값이 남고 충돌은 휴대폰에', async () => {
      const phone = await turns.wait('phone-conflict', { timeout: 10 * 60000 });
      await syncNow();
      const titles = await taskTitles();
      if (!titles.includes(seen.renamed)) throw new Error('Tasks here: ' + titles.join(', '));
      const mine = (await ipc('device_sync_conflicts')).filter((entry) => entry.kind === 'task' && entry.field === 'title');
      if (mine.length) throw new Error('The 노트북 logged a title conflict too: ' + JSON.stringify(mine));
      await openTodos();
      await settle();
      await shot('desktop-kept-title');
      return 'here "' + seen.renamed + '"; the phone logged "' + shown(phone.conflict) + '"';
    });

    await step('정리: 노트북 로그아웃, 계정의 기기 목록, 토큰과 계정 열쇠가 남지 않음', async () => {
      await turns.wait('phone-done', { timeout: 10 * 60000 });
      const question = await logOutHere();
      const listed = accountCli('devices', ACCOUNT);
      const server = serverHead();
      const keys = secretItems(current, SYNC_SERVICE) + secretItems(current, ACCOUNT_SERVICE);
      if (keys) throw new Error(keys + ' token or key item(s) are still in the keyring');
      await settle();
      await shot('desktop-logged-out');
      return 'asked "' + shown(question) + '"; server head ' + server.head + ', ' + server.records + ' records; devices: ' + shown(listed) + '; no token or account key left';
    });
  } catch (error) {
    turns.fail((results.findLast((result) => !result.ok)?.step ?? 'desktop') + ': ' + (error.message ?? error));
    throw error;
  }
}


// ---- The real AI 도우미 check (`--scenario ai`, docs/agents/ai.md) ----

const KEY_FIELD_SHOWN = 'const e = document.getElementById("assistant-key"); if (!e) return false; const r = e.getBoundingClientRect();'
  + 'return r.width > 0 && r.height > 0 && r.bottom > 0 && r.top < window.innerHeight;';

// One element as a picture (a dialog, a settings group), never the whole window.
async function shotOf(selector, name) {
  const element = await run('return document.querySelector(arguments[0]);', [selector]);
  if (!element) throw new Error('Nothing to shoot: ' + selector);
  if (await run('return !!arguments[0].querySelector("#assistant-key");', [element])) throw new Error(selector + ' holds the key field');
  shots += 1;
  const file = join(out, String(shots).padStart(2, '0') + '-' + name + '.png');
  writeFileSync(file, Buffer.from(await wd('GET', '/session/' + session + '/element/' + element[ELEMENT] + '/screenshot'), 'base64'));
  return file;
}

// What the closed profile recorded of the AI runs: numbers and labels only, never a prompt or an answer.
const AI_LEDGER = [
  'import json, sqlite3, sys',
  'db = sqlite3.connect(sys.argv[1])',
  'runs = [dict(zip(["purpose", "prompt", "model", "provider", "tokens_in", "tokens_out", "cost_micro_usd", "latency_ms", "status", "id"], row)) for row in db.execute("SELECT purpose, prompt_id_version, model, provider, tokens_in, tokens_out, cost_micro_usd, latency_ms, status, id FROM agent_run ORDER BY created_at")]',
  'spends = [dict(zip(["run", "purpose", "state", "reserved", "actual", "input", "output", "cached", "reason"], row)) for row in db.execute("SELECT agent_run_id, purpose, state, reserved_micro_usd, actual_micro_usd, input_tokens, output_tokens, cached_tokens, settle_reason FROM llm_spend ORDER BY created_at")]',
  'proposals = [dict(zip(["run", "schema_ok", "policy_ok"], row)) for row in db.execute("SELECT run_id, schema_ok, policy_ok FROM agent_proposal")]',
  'print(json.dumps({"runs": runs, "spends": spends, "proposals": proposals}))',
].join('\n');

// Whether any file under `roots` holds `secret`: the number of such files, never the secret.
function filesHolding(secret, roots) {
  const needle = Buffer.from(secret);
  let holding = 0;
  const walk = (path) => {
    let entries;
    try { entries = readdirSync(path, { withFileTypes: true }); } catch { return; }
    for (const entry of entries) {
      const child = join(path, entry.name);
      if (entry.isDirectory()) walk(child);
      else if (entry.isFile()) { try { if (readFileSync(child).includes(needle)) holding += 1; } catch {} }
    }
  };
  for (const root of roots) walk(root);
  return holding;
}

// Clicks an element after scrolling it to the middle of its scroller (a dialog's body hides what
// is below its footer from WebKitWebDriver's click).
async function clickSeen(selector, name, options) {
  const element = await find(selector, name, options);
  await run('arguments[0].scrollIntoView({ block: "center" });', [element]);
  await sleep(400);
  return wd('POST', '/session/' + session + '/element/' + element[ELEMENT] + '/click', {});
}

async function ai() {
  const host = new URL(aiBase).hostname;
  const origin = new URL(aiBase).origin;
  const effort = aiEffort === 'none' ? '' : aiEffort;
  const timed = {};
  let secret = readFileSync(keyFile, 'utf8').trim();
  if (!secret) throw new Error('The key file is empty');
  await waitDriver();
  await step('앱 실행', async () => { await open(); await shot('first-run'); });

  await step('계획·캘린더·AI 도우미 켜기와 가용 시간', async () => {
    await click('button', '다음');
    await waitText('main', '사용할 기능 고르기');
    for (const name of ['계획 사용 설정', '앞으로 7일 사용 설정', '캘린더 사용 설정', 'AI 도우미 사용 설정']) await click('button', name);
    await click('button', '다음');
    await waitText('main', '계획에 쓸 시간');
    await click('button', '월요일 시간 추가');
    for (const day of ['화요일', '수요일', '목요일', '금요일', '토요일', '일요일']) await click('button', day, { within: POPOVER });
    await click('button', '오전', { within: POPOVER });
    await choose('시', '12', { within: POPOVER });
    await choose('시', '24', { within: POPOVER, index: 1 });
    await click('button', '저장', { within: POPOVER });
    await waitText('main', '가용 시간을 저장했습니다.');
    await click('button', '다음');
    await waitText('main', '준비가 끝났습니다');
    await click('button', '시작하기');
    await waitText('body', '오늘');
    return 'every day 00:00–24:00';
  });

  // A synthetic saved public notice for 공지 요건 읽기, written while the app is closed (no feed, no school).
  const deadline = new Date(localDay(9) + 'T12:00:00');
  const noticeTitle = '교내 창업 경진대회 참가팀 모집';
  await step('합성 공지 하나를 닫힌 프로필에 쓰기', async () => {
    await quit();
    const database = join(profile, 'data', 'io.github.eflat4617.ohmyrhythm', 'rhythm.sqlite3');
    const body = '2026학년도 교내 창업 경진대회 참가팀을 모집합니다.\n신청 마감: ' + deadline.getFullYear() + '. ' + (deadline.getMonth() + 1) + '. ' + deadline.getDate() + '.(' + '일월화수목금토'[deadline.getDay()] + ') 17:00\n제출 서류: 사업계획서, 팀원 명단\n참가 자격: 재학생 2–4인 팀';
    const seeded = spawnSync('python3', ['-I', '-c', SEED_NOTICE, database, noticeTitle, body, localDay(-1)], { encoding: 'utf8' });
    if (seeded.status !== 0) throw new Error('Seeding failed: ' + seeded.stderr);
    await open();
    return 'saved, due ' + localDay(9) + ' 17:00';
  });

  await step('AI 도우미 연결: 주소, 모델, 추론 강도, 단가', async () => {
    await click('button', '설정');
    await click('button', 'AI 도우미', { within: 'main' });
    await waitText('main', '연결');
    await fill(await field('주소', 'main'), aiBase);
    await fill(await field('모델', 'main'), aiModel);
    await choose('추론 강도', effort, { within: 'main' });
    for (const [label, value] of [['입력 단가', aiPrices[0]], ['출력 단가', aiPrices[1]], ['캐시 입력 단가', aiPrices[2]]]) await fill(await field(label, 'main'), value);
    await click('button', '저장', { within: 'main' });
    await waitText('main', '주소와 모델, 단가를 저장했습니다.');
    await settle();
    await shotOf('#assistant-connection', 'assistant-connection');
    const status = await ipc('assistant_status');
    if (status.host !== host || status.model !== aiModel || status.reasoning_effort !== (effort || null)) throw new Error(JSON.stringify({ host: status.host, model: status.model, effort: status.reasoning_effort }));
    return status.base_url + ' · ' + status.model + ' · effort ' + status.reasoning_effort + ' · prices ' + JSON.stringify(status.prices) + ' · ' + status.blocked;
  });

  await step('API 키: 파일에서 키 칸으로, 다시 보이지 않음', async () => {
    const keyField = await find('input', 'API 키', { within: 'main' });
    await fill(keyField, secret);
    await click('button', '저장', { within: 'main .assistant-key' });
    await waitText('#assistant-key-state', '저장됨 · ' + host + '에만 보냅니다', 15000);
    const left = await run('return document.getElementById("assistant-key").value.length;');
    if (left !== 0) throw new Error('The key field kept ' + left + ' characters');
    const status = await ipc('assistant_status');
    if (!status.key_saved || JSON.stringify(status).includes(secret)) throw new Error('key_saved ' + status.key_saved);
    return (await text('#assistant-key-state')) + '; the field is empty; the status holds no key';
  });

  await step('동의: 받는 곳과 보내는 것', async () => {
    await click('button', '내용 보고 동의');
    await settle();
    const shown = await text(DIALOG);
    if (!shown.includes(host)) throw new Error('The dialog names no ' + host + ': ' + shown.slice(0, 300));
    await shotOf(DIALOG, 'consent-dialog');
    await click('button', host + '에 보내는 것에 동의', { within: DIALOG });
    await waitText('#assistant-consent-state', host + '에 보내는 것에 동의함');
    return (shown.match(new RegExp('[^ ]*' + host.replace(/\./g, '\\.') + '[^ ]*', 'g')) ?? []).slice(0, 3).join(' | ');
  });

  await step('예산: 하루 ' + aiBudget[0] + '달러, 한 달 ' + aiBudget[1] + '달러', async () => {
    await fill(await field('하루 예산', 'main'), aiBudget[0]);
    await fill(await field('한 달 예산', 'main'), aiBudget[1]);
    await click('button', '예산 저장', { within: 'main' });
    await waitText('main', '예산을 저장했습니다.');
    const status = await ipc('assistant_status');
    if (!status.ready) throw new Error('Not ready: ' + status.blocked);
    await settle();
    await shotOf('[aria-label="AI 도우미 상태"]', 'assistant-ready');
    await shotOf('#assistant-budget', 'assistant-budget');
    return 'ready; ' + (await text('#assistant-state-detail'));
  });

  let noteId;
  if (aiSteps.includes('plan')) {
    await step('노트 하나 (AI에 보내도 됨)', async () => {
      await click('button', '노트');
      await click('button', '새 노트');
      await type(await field('제목', 'main'), '보고서 안내');
      await fill(await field('본문', 'main'), '# 분량\nA4 5쪽 이내, PDF로 제출한다.\n\n# 평가\n문제 정의 30%, 실험 40%, 정리와 발표 30%.\n\n# 참고\n교재 9장과 12주차 강의 슬라이드를 인용한다.');
      await click('input', 'AI에 보내도 됨', { within: 'main' });
      await click('button', '저장', { within: 'main' });
      await waitText('main', '노트를 만들었습니다.');
      const notes = await ipc('planner_list_notes', { query: { limit: 10 } });
      noteId = notes.items.find((note) => note.title === '보고서 안내')?.id;
      if (!noteId) throw new Error('No note');
      return 'llm_allowed ' + notes.items.find((note) => note.id === noteId).llm_allowed;
    });

    let draft = null;
    await step('계획 세우기: AI 초안 한 번 (노트를 붙여서)', async () => {
      await click('button', '할 일');
      await waitText('main h1', '할 일');
      await click('button', '계획 세우기', { within: 'main' });
      await waitText(DIALOG, '무엇을 계획할까요?');
      const info = await text(DIALOG);
      if (!info.includes(host)) throw new Error('정보 does not name ' + host + ': ' + info.slice(0, 300));
      await type(await field('제목', DIALOG), '기말 보고서');
      await fill(await field('마감 날짜 (선택)', DIALOG), localDay(7));
      await click('button', '오후', { within: DIALOG });
      await choose('시', '6', { within: DIALOG });
      await choose('분', '00', { within: DIALOG });
      await click('button', '다음', { within: DIALOG });
      await waitText(DIALOG, '몇 가지를 알려 주세요');
      await clickSeen('button', '노트 붙이기', { within: DIALOG, exact: false });
      await clickSeen('button', '‘보고서 안내’ 붙이기', { within: DIALOG });
      await waitText(DIALOG + ' [aria-label="붙인 노트"]', '보고서 안내');
      const asked = await text(DIALOG + ' .plan-prompt');
      if (asked.includes('일의 크기')) await choose('일의 크기는 어느 정도인가요? 작음, 보통, 큼 중에서 골라 주세요.', 'medium', { within: DIALOG });
      if (asked.includes('지금까지 얼마나')) await choose('지금까지 얼마나 해 두었나요?', '0', { within: DIALOG });
      if (asked.includes('쓸 시간을')) await choose('이 일에 쓸 시간을 이미 정해 두었나요?', 'yes', { within: DIALOG });
      await settle();
      await shotOf(DIALOG, 'plan-questions-note');
      await click('button', '다음', { within: DIALOG });
      const started = Date.now();
      let waited = false;
      for (;;) {
        const now = await text(DIALOG);
        if (now.includes('AI가 단계를 나누고 있습니다')) waited = true;
        if (now.includes('단계를 확인해 주세요')) break;
        if (Date.now() - started > 300000) throw new Error('No draft after 300 s: ' + now.slice(0, 300));
        await sleep(500);
      }
      timed.decomposition = Date.now() - started;
      await settle();
      await shotOf(DIALOG, 'plan-draft');
      draft = await run('const d = document.querySelector("dialog[open]");'
        + 'const steps = [...d.querySelectorAll("select[aria-label$=\'단계 종류\']")].map((s) => { const li = s.closest("li"); const name = li && [...li.querySelectorAll("input")].find((i) => i.type === "text"); const minutes = li ? [...li.querySelectorAll("input[type=number]")].map((i) => i.value) : []; return { kind: s.value, name: name ? name.value : "", minutes }; });'
        + 'return { origin: (d.querySelector(".plan-origin") || {}).textContent?.replace(/\\s+/g, " ").trim() || "", steps,'
        + ' evidence: [...d.querySelectorAll("[aria-label=\'노트 근거 목록\'] li")].map((li) => [...li.querySelectorAll(".plan-evidence-meta")].map((p) => p.textContent.replace(/\\s+/g, " ").trim()).join(" / ")),'
        + ' assumptions: d.querySelectorAll("[aria-labelledby=plan-assumptions] li").length };');
      await click('button', '승인하고 할 일 만들기', { within: DIALOG });
      await waitText(DIALOG, '일정안을 골라 주세요', 20000);
      await confirmCandidate('앞당겨 끝내기');
      await click('button', '닫기', { within: DIALOG });
      // Step names are the AI's words: the record keeps kinds and minutes, and the evidence lines' note and section.
      return (waited ? 'waited ' : 'no wait screen, ') + Math.round(timed.decomposition / 100) / 10 + ' s; ' + draft.origin.slice(0, 80) + '; ' + draft.steps.length + ' steps ('
        + draft.steps.map((item) => item.kind + ' ' + item.minutes.join('/')).join(', ') + '); ' + draft.assumptions + ' assumptions; evidence: ' + draft.evidence.join(' | ');
    });

    await step('노트의 AI 사용 기록', async () => {
      const usage = await ipc('planner_list_note_ai_usage', { id: noteId });
      await click('button', '노트');
      await click('button', '보고서 안내', { within: 'main', exact: false });
      await clickSeen('summary', 'AI 사용 기록', { within: 'main' });
      await sleep(800);
      const listed = await text('main [aria-label="AI 사용 기록"]');
      return usage.items.length + ' item(s): ' + usage.items.map((item) => [item.purpose, item.status, item.provider, item.model, item.sent_bytes + ' bytes'].join(' · ')).join('; ') + ' | shown: ' + listed.slice(0, 160);
    });
  }

  async function capture(page, noun, note) {
    await click('button', page);
    await click('button', '말로 적기', { within: 'main' });
    await fill(await field(noun + ' 메모', 'main'), note);
    const helpText = await text('main .capture-help');
    if (!helpText.includes(host)) throw new Error('The help names no ' + host);
    await click('button', '읽기', { within: 'main' });
    const started = Date.now();
    for (;;) {
      const now = await text('main .capture');
      if (now.includes('읽은 ' + noun)) break;
      const failed = await text('main .capture .archive-error');
      if (failed) throw new Error('Refused after ' + (Date.now() - started) + ' ms: ' + failed);
      if (Date.now() - started > 150000) throw new Error('Nothing read after 150 s');
      await sleep(500);
    }
    const elapsed = Date.now() - started;
    await settle();
    await shotOf('main .capture', 'capture-' + (noun === '할 일' ? 'tasks' : 'commitments'));
    const read = await run('const c = document.querySelector("main .capture");'
      + 'return { drafts: [...c.querySelectorAll(".capture-draft")].map((li) => ({ when: (li.querySelector(".capture-when") || {}).textContent || "", repeat: li.querySelectorAll(".notice-meta span").length, notes: [...li.querySelectorAll(".capture-note")].map((n) => n.textContent.trim()) })),'
      + ' skipped: c.querySelectorAll(".capture-skipped li").length, leftover: !!c.querySelector(".capture-leftover") };');
    await click('button', '닫기', { within: 'main .capture-head' });
    return { elapsed, ...read };
  }

  if (aiSteps.includes('tasks')) {
    await step('할 일 › 말로 적기 한 번', async () => {
      const read = await capture('할 일', '할 일', '금요일까지 보고서 초안, 내일 오후 3시 교수님 면담 메일');
      timed.capture_tasks = read.elapsed;
      return Math.round(read.elapsed / 100) / 10 + ' s; ' + read.drafts.length + ' drafts: ' + read.drafts.map((draft) => draft.when + (draft.notes.length ? ' [' + draft.notes.join(', ') + ']' : '')).join(' | ') + '; skipped ' + read.skipped + '; leftover ' + read.leftover;
    });
  }

  if (aiSteps.includes('commitments')) {
    await step('캘린더 › 말로 적기 한 번 (약속)', async () => {
      const read = await capture('캘린더', '약속', '매주 수요일 10시 반부터 12시 반까지 자료구조 수업');
      timed.capture_commitments = read.elapsed;
      return Math.round(read.elapsed / 100) / 10 + ' s; ' + read.drafts.length + ' drafts: ' + read.drafts.map((draft) => draft.when + (draft.notes.length ? ' [' + draft.notes.join(', ') + ']' : '')).join(' | ') + '; skipped ' + read.skipped + '; leftover ' + read.leftover;
    });
  }

  if (aiSteps.includes('notice')) {
    await step('공지로 계획 세우기: AI로 공지 읽기 한 번', async () => {
      await click('button', '캘린더');
      if (deadline.getMonth() !== new Date().getMonth()) await click('button', '다음 달', { within: 'main' });
      await click('button', (deadline.getMonth() + 1) + '월 ' + deadline.getDate() + '일 ' + '일월화수목금토'[deadline.getDay()] + '요일', { within: 'main', exact: false });
      await click('button', noticeTitle, { within: 'main', exact: false });
      await waitText('main', '공지 속 날짜');
      await settle();
      for (let tries = 0; ; tries += 1) {
        await clickSeen('button', '이 공지로 계획 세우기', { within: 'main' });
        await sleep(1000);
        if (await run('return !!document.querySelector("dialog[open]");')) break;
        if (tries === 2) throw new Error('No dialog after three presses');
      }
      const started = Date.now();
      let outcome;
      for (;;) {
        const now = await text(DIALOG);
        if (now.includes('AI가 공지를 읽고 칸을 채웠습니다')) { outcome = 'read'; break; }
        if (now.includes('공지를 AI로 읽지 못했습니다')) { outcome = 'failed'; break; }
        if (now.includes('AI로 공지 읽기') && Date.now() - started > 3000) { await click('button', 'AI로 공지 읽기', { within: DIALOG }); }
        if (Date.now() - started > 150000) throw new Error('No reading after 150 s: ' + now.slice(0, 300));
        await sleep(500);
      }
      timed.notice = Date.now() - started;
      await settle();
      await shotOf(DIALOG, 'notice-read');
      const read = await run('const d = document.querySelector("dialog[open]"); const s = d.querySelector(".plan-read");'
        + 'return { due: (s.querySelector(".plan-read-due") || {}).textContent || "", lists: (s.querySelector(".plan-read-lists summary") || {}).textContent || "", summary: !!s.querySelector(".plan-read-summary"),'
        + ' title: d.querySelector("input[type=text]")?.value || "", dates: [...d.querySelectorAll("input[type=date]")].map((e) => e.value), failure: outcome === "failed" ? s.textContent.replace(/\\s+/g, " ").trim() : "" };'.replace('outcome === "failed"', JSON.stringify(outcome) + ' === "failed"'));
      await click('button', '닫기', { within: DIALOG });
      if (outcome === 'failed') throw new Error('Not read: ' + read.failure);
      return Math.round(timed.notice / 100) / 10 + ' s; ' + read.due.slice(0, 90) + '; ' + read.lists + '; summary ' + read.summary + '; dates ' + read.dates.join(',');
    });
  }

  let spend;
  await step('추정 사용액', async () => {
    await click('button', '설정');
    await click('button', 'AI 도우미', { within: 'main' });
    await waitText('main', '추정 사용액');
    await scrollTo('#assistant-spend-title');
    await settle();
    await shotOf('[aria-labelledby="assistant-spend-title"]', 'assistant-spend');
    spend = (await ipc('assistant_status')).spend;
    return 'today $' + spend.day_usd.toFixed(6) + ' of $' + spend.daily_limit_usd + ', month $' + spend.month_usd.toFixed(6) + ' of $' + spend.monthly_limit_usd;
  });

  await step('API 키 지우기와 키링', async () => {
    await scrollTo('#assistant-key-state');
    await clickSeen('button', 'API 키 지우기', { within: 'main' });
    await waitText('#assistant-key-state', '저장 안 됨');
    const left = secretItems(current, ASSISTANT_SERVICE, origin);
    if (left) throw new Error(left + ' key(s) left in the keyring');
    return (await text('#assistant-key-state')) + '; none left in the keyring';
  });

  await step('기록: 닫힌 프로필의 AI 실행과 원장 (숫자만)', async () => {
    await quit();
    const database = join(profile, 'data', 'io.github.eflat4617.ohmyrhythm', 'rhythm.sqlite3');
    const ledger = spawnSync('python3', ['-I', '-c', AI_LEDGER, database], { encoding: 'utf8' });
    if (ledger.status !== 0) throw new Error('Reading failed: ' + ledger.stderr);
    const { runs, spends, proposals } = JSON.parse(ledger.stdout);
    const perRun = runs.map((run) => {
      const own = spends.filter((spend) => spend.run === run.id);
      const proposal = proposals.filter((item) => item.run === run.id);
      return run.purpose + ' ' + run.status + ' ' + run.model + ' in ' + run.tokens_in + ' out ' + run.tokens_out + ' $' + (run.cost_micro_usd / 1e6).toFixed(6) + ' ' + run.latency_ms + ' ms, ' + own.length + ' attempt(s) [' + own.map((spend) => spend.state + '/' + spend.reason + ' reserved $' + (spend.reserved / 1e6).toFixed(6) + ' cached ' + spend.cached).join('; ') + ']' + (proposal.length ? ' proposal schema ' + proposal.map((item) => item.schema_ok + '/' + item.policy_ok).join(',') : '');
    });
    const loose = spends.filter((spend) => !runs.some((run) => run.id === spend.run));
    writeFileSync(join(out, 'ai-ledger.json'), JSON.stringify({ runs: runs.map(({ id, ...run }) => run), spends: spends.map(({ run, ...spend }) => spend), timed }, null, 2) + '\n');
    return runs.length + ' run(s), ' + spends.length + ' attempt(s)' + (loose.length ? ' (' + loose.length + ' without a run)' : '') + ': ' + perRun.join(' || ');
  });

  await step('키가 남은 파일 없음', async () => {
    const holding = filesHolding(secret, [out, profile]);
    secret = null;
    if (holding) throw new Error(holding + ' file(s) hold the key');
    return 'no file in the output or the profile holds the key';
  });
}

// ---- Secret Service (`--scenario secrets`, DECISIONS D78, docs/LINUX.md) ----

async function waitFor(check, what, timeout = 8000) {
  const until = Date.now() + timeout;
  while (!(await check())) {
    if (Date.now() > until) throw new Error('Timed out waiting for ' + what);
    await sleep(200);
  }
}

// A command's refusal, as the screen gets it.
async function refusal(command, payload) {
  const result = await runAsync('const [c, a] = arguments; const done = arguments[arguments.length - 1]; window.__TAURI_INTERNALS__.invoke(c, a).then(() => done({ ok: true }), (err) => done({ err }));', [command, payload]);
  if (!('err' in result)) throw new Error(command + ' was not refused');
  return typeof result.err === 'string' ? result.err : result.err.message;
}

async function secrets() {
  const source = readFileSync(join(root, 'src-tauri', 'src', 'platform_support.rs'), 'utf8');
  const sentence = (pattern, name) => {
    const found = source.match(pattern);
    if (!found) throw new Error('platform_support.rs has no ' + name + ' sentence in the form this check reads');
    return found[1];
  };
  const reasons = {
    locked: sentence(/const SECRET_SERVICE_LOCKED: &str =\s*"([^"]+)"/, 'locked keyring'),
    none: sentence(/\(_, Feature::Credentials\) =>\s*\{?\s*"([^"]+)"/, 'missing Secret Service'),
  };
  const first = devices[0];
  const LOGIN = '[aria-label="사이버캠퍼스 로그인"]';
  const KEY = 'sk-synthetic-secret-service-check';
  const DEEPSEEK = 'https://api.deepseek.com';
  // The Rhythm 계정's password, made for the run (never a real one).
  const ACCOUNT_PASSWORD = 'secrets-' + randomBytes(12).toString('hex');
  const settingsPane = async (name) => {
    await click('button', '설정');
    await click('button', name, { within: '.settings-nav' });
  };
  const again = async (keyring) => {
    await stopDriver(current);
    const next = launch('', port, { home: first.profile, password: first.password, keyring });
    devices.push(next);
    use(next);
    await waitDriver();
    await openDevice();
  };

  await step('첫 실행 → 계획 켜기 (임시 로그인 키링, 잠금 풀림)', async () => {
    await waitDriver();
    await firstRun();
    return 'keyring unlocked in ' + first.env.XDG_RUNTIME_DIR.replace(first.profile, '<프로필>');
  });

  await step('확장 기능: 사이버캠퍼스, AI 도우미 켜기', async () => {
    await settingsPane('확장 기능');
    for (const name of ['사이버캠퍼스 사용 설정', 'AI 도우미 사용 설정']) {
      await click('button', name, { within: 'main' });
      await waitFor(async () => (await run('const s = [...document.querySelectorAll("[role=switch]")].find((e) => e.getAttribute("aria-label") === arguments[0]); return s ? s.getAttribute("aria-checked") : null;', [name])) === 'true', name + ' on');
    }
    return 'both on';
  });

  await step('platform_capabilities: 운영체제 보안 저장소 사용 가능', async () => {
    const { credentials } = await ipc('platform_capabilities');
    if (!credentials.available || !credentials.supported || credentials.reason) throw new Error(JSON.stringify(credentials));
    return JSON.stringify(credentials);
  });

  await step('설정 › 사이버캠퍼스: 입력 칸과 저장 단추가 켜짐 (eClass에는 보내지 않음)', async () => {
    await settingsPane('사이버캠퍼스');
    const id = await find('input', '사이버캠퍼스 아이디(학번)', { within: LOGIN });
    const password = await find('input', '사이버캠퍼스 비밀번호', { within: LOGIN });
    for (const input of [id, password]) if (await run('return arguments[0].disabled;', [input])) throw new Error('A login field is disabled');
    await fill(id, '20990001');
    await fill(password, 'synthetic-unsent');
    const button = await find('button', '확인 후 저장', { within: LOGIN });
    if (await run('return arguments[0].disabled;', [button])) throw new Error('확인 후 저장 is disabled');
    await settle();
    await shot('cybercampus-open');
    // Not pressed: saving checks the login with eClass first (Z7 does that once).
    await fill(password, '');
    await fill(id, '');
    return (await text(LOGIN + ' .row-detail')).split('\n')[0];
  });

  await step('AI 도우미: 주소·모델 저장 → 키 저장 → 키링에 한 항목', async () => {
    await settingsPane('AI 도우미');
    await waitText('main', '연결');
    await fill(await field('주소', 'main'), DEEPSEEK);
    await fill(await field('모델', 'main'), 'deepseek-chat');
    await click('button', '저장', { within: 'main' });
    await waitText('main', '주소와 모델, 단가를 저장했습니다.');
    await fill(await find('input', 'API 키', { within: 'main' }), KEY);
    await click('button', '저장', { within: 'main .assistant-key' });
    await waitText('#assistant-key-state', '저장됨 · api.deepseek.com에만 보냅니다', 15000);
    const items = secretItems(current, ASSISTANT_SERVICE, DEEPSEEK);
    if (items !== 1) throw new Error(items + ' item(s) for the key');
    return (await text('#assistant-key-state')) + '; 1 item in the keyring under ' + ASSISTANT_SERVICE;
  });

  await step('기기 동기화: 루프백의 계정 서버에 초대 코드로 시작 → 키링에 토큰과 계정 열쇠 한 항목씩', async () => {
    await startAccountServer(first, join(first.profile, 'pepper'));
    const invite = /[0-9A-Z]{5}-[0-9A-Z]{5}/.exec(accountCli('add', 'minji'))?.[0];
    if (!invite) throw new Error('No invitation code');
    await joinAccount({ name: 'minji', password: ACCOUNT_PASSWORD, device: '노트북', invite });
    const status = await ipc('device_sync_status');
    if (!status.paired || !status.token_saved || status.account?.name !== 'minji') throw new Error(JSON.stringify({ paired: status.paired, token_saved: status.token_saved, account: status.account?.name }));
    const items = [secretItems(current, SYNC_SERVICE), secretItems(current, ACCOUNT_SERVICE)];
    if (items.some((count) => count !== 1)) throw new Error(items.join(' and ') + ' item(s) for the token and the account key');
    await settle();
    await shot('device-sync-joined');
    return 'logged in at ' + ORIGIN_A + '; 1 item each under ' + SYNC_SERVICE + ' and ' + ACCOUNT_SERVICE;
  });

  await step('다시 띄우기: 새 세션 버스와 키링 데몬, 같은 키링 파일 → 키와 토큰이 남아 있음', async () => {
    await quit();
    await again('unlocked');
    const assistant = await ipc('assistant_status');
    const sync = await ipc('device_sync_status');
    if (!assistant.key_saved || !sync.token_saved || sync.account?.name !== 'minji') throw new Error(JSON.stringify({ key_saved: assistant.key_saved, token_saved: sync.token_saved, account: sync.account?.name }));
    // The token still authenticates with the server.
    const listed = await ipc('device_sync_devices');
    if (!listed.some((device) => device.current)) throw new Error('The server does not list this device');
    return 'key saved, token saved, the account read from its key item; the server lists ' + listed.length + ' device(s) for the kept token';
  });

  await step('지우기: 로그아웃, API 키 지우기 → 키링에 남지 않음', async () => {
    // Logged in, the AI 도우미 runs on the account's server and its pane has no key of this device's (C35).
    await logOutHere();
    await settingsPane('AI 도우미');
    await waitText('main', '연결');
    await clickSeen('button', 'API 키 지우기', { within: 'main' });
    await waitText('#assistant-key-state', '저장 안 됨');
    const left = secretItems(current, ASSISTANT_SERVICE) + secretItems(current, SYNC_SERVICE) + secretItems(current, ACCOUNT_SERVICE) + secretItems(current, CYBERCAMPUS_SERVICE);
    if (left) throw new Error(left + ' item(s) left in the keyring');
    await quit();
    return 'no item of this build left in the keyring';
  });

  for (const [keyring, label] of [['locked', '잠긴 로그인 키링'], ['none', 'Secret Service 없음 (활성화할 서비스도 없는 버스)']]) {
    const reason = reasons[keyring];
    await step(label + ': 설정이 이유를 보이고 저장을 거절함', async () => {
      await again(keyring);
      const { credentials } = await ipc('platform_capabilities');
      if (credentials.available || !credentials.supported || credentials.reason !== reason) throw new Error(JSON.stringify(credentials));
      await settingsPane('사이버캠퍼스');
      await waitText(LOGIN, reason);
      // Said once: the failed status read is not shown again as an alert.
      const alerts = await run('return document.querySelectorAll(arguments[0] + " [role=alert]").length;', [LOGIN]);
      if (alerts) throw new Error(alerts + ' alert(s) repeat the reason');
      for (const name of ['사이버캠퍼스 아이디(학번)', '사이버캠퍼스 비밀번호']) {
        if (!await run('return arguments[0].disabled;', [await find('input', name, { within: LOGIN })])) throw new Error(name + ' is enabled');
      }
      await settle();
      await shot('cybercampus-' + keyring);
      // Refused here, before eClass, the provider or the server is asked.
      const refusals = [
        await refusal('cybercampus_save_login', { id: '20990001', password: 'synthetic-unsent' }),
        await refusal('assistant_save_key', { key: KEY }),
        await refusal('device_sync_account_login', { account: 'minji', password: ACCOUNT_PASSWORD, name: '노트북' }),
      ];
      if (refusals.some((message) => message !== reason)) throw new Error('Refused with: ' + refusals.join(' | '));
      await settingsPane('AI 도우미');
      await waitText('#assistant-key-state', reason);
      // No password prompt was raised on the run's display.
      const prompts = spawnSync('pgrep', ['-f', 'gcr-prompter'], { encoding: 'utf8' }).stdout.trim().split('\n').filter(Boolean)
        .filter((pid) => environOf(pid).XDG_RUNTIME_DIR === current.env.XDG_RUNTIME_DIR).length;
      if (prompts) throw new Error(prompts + ' password prompt(s)');
      await quit();
      return 'credentials: ' + JSON.stringify(credentials) + '; the eClass login, the key and the account login refused with it; no prompt';
    });
  }
}

// ---- Local AI on Linux (`--scenario local-ai`, X4; docs/LINUX.md) ----
// The bundled llama.cpp build (staged into target/debug/llama by tauri-build) is checked by
// platform_capabilities, then 분류 모델 설치 downloads the catalog's pinned model once (DECISIONS
// U36) into the throwaway profile, and the classifier embeds 18 synthetic notices seeded as
// Cybercampus notices (the local model embeds only those). Set TMPDIR to a disk folder: the
// model is 639 MB. Nothing else reaches the network.

// Writes intelligence/evaluation.json's synthetic notices as Cybercampus notices: argv database, json.
const SEED_CYBERCAMPUS = [
  'import json, sqlite3, sys',
  'database, fixtures = sys.argv[1:3]',
  'db = sqlite3.connect(database)',
  'if not db.execute("SELECT 1 FROM sources WHERE id=\'cybercampus\'").fetchone(): sys.exit("no cybercampus source row")',
  'columns = {row[1] for row in db.execute("PRAGMA table_info(document_revisions)")}',
  'for item in json.load(open(fixtures, encoding="utf-8")):',
  '    key = "real-app-check-" + item["id"]',
  '    url = "https://cybercampus.sogang.ac.kr/real-app-check/" + item["id"]',
  '    html = "<p>" + item["text"] + "</p>"',
  '    cursor = db.execute("INSERT INTO documents(source_id,external_id,canonical_url,title,published_at,body_html,body_text,content_hash,historical) VALUES(\'cybercampus\',?,?,?,?,?,?,?,0)", (key, url, item["title"], "2026-03-02", html, item["text"], key))',
  '    document = cursor.lastrowid',
  '    extra = {"body_hash": key} if "body_hash" in columns else {}',
  '    names = ["document_id", "canonical_url", "title", "published_at", "original", "body_html", "body_text", "content_hash"] + list(extra)',
  '    values = [document, url, item["title"], "2026-03-02", "{}", html, item["text"], key] + list(extra.values())',
  '    db.execute("INSERT INTO document_revisions(" + ",".join(names) + ") VALUES(" + ",".join("?" for _ in names) + ")", values)',
  'db.commit()',
].join('\n');

// The classifications of the seeded notices: argv database; prints JSON rows.
const READ_CLASSIFICATIONS = [
  'import json, sqlite3, sys',
  'db = sqlite3.connect(sys.argv[1])',
  'rows = db.execute("SELECT d.external_id, c.category, c.score, c.low_confidence FROM notice_classifications c JOIN documents d ON d.id=c.document_id WHERE d.external_id LIKE \'real-app-check-%\'").fetchall()',
  'print(json.dumps([{"id": r[0][len("real-app-check-"):], "category": r[1], "score": r[2], "low": r[3]} for r in rows], ensure_ascii=False))',
].join('\n');

// llama-server processes started for this run's profile (their command line names its run folder).
const llamaServers = () => spawnSync('pgrep', ['-af', 'llama-server'], { encoding: 'utf8' }).stdout.split('\n')
  .filter((line) => line.includes(profile));

async function localAi() {
  const fixtures = JSON.parse(readFileSync(join(root, 'src-tauri', 'src', 'intelligence', 'evaluation.json'), 'utf8'));
  const database = join(profile, 'data', 'io.github.eflat4617.ohmyrhythm', 'rhythm.sqlite3');
  const timed = {};
  await waitDriver();
  await step('앱 실행', async () => { await open(); await shot('first-run'); });

  await step('AI 분류 켜기', async () => {
    await click('button', '다음');
    await waitText('main', '사용할 기능 고르기');
    await click('button', 'AI 분류 사용 설정');
    await click('button', '건너뛰기');
    const extensions = (await ipc('get_snapshot')).extensions ?? [];
    const ai = extensions.find((extension) => extension.id === 'ai');
    if (ai && !ai.enabled) throw new Error('AI 분류 is off: ' + JSON.stringify(ai));
    return ai ? 'on' : 'on (snapshot lists no extensions)';
  });

  await step('분류할 사이버캠퍼스 공지 ' + fixtures.length + '건을 닫힌 프로필에 쓰기', async () => {
    await quit();
    const seeded = spawnSync('python3', ['-I', '-c', SEED_CYBERCAMPUS, database, join(root, 'src-tauri', 'src', 'intelligence', 'evaluation.json')], { encoding: 'utf8' });
    if (seeded.status !== 0) throw new Error('Seeding failed: ' + seeded.stderr);
    await open();
    return fixtures.length + ' synthetic notices (intelligence/evaluation.json)';
  });

  let catalogBytes = 0;
  await step('AI 설정: llama.cpp가 뜨고 설치 버튼이 열림', async () => {
    await click('button', '설정');
    await click('button', 'AI', { within: 'main' });
    await waitText('main', '공지 분류');
    const capabilities = await ipc('platform_capabilities');
    if (!capabilities.local_ai.available || !capabilities.local_ai.supported) throw new Error(JSON.stringify(capabilities.local_ai));
    const snapshot = await ipc('ai_snapshot');
    const { hardware } = snapshot;
    if (hardware.os !== 'linux' || hardware.backend !== 'CPU' || !(hardware.ram_bytes > 0) || !(hardware.disk_available_bytes > 0)) throw new Error(JSON.stringify(hardware));
    const entry = snapshot.catalog.find((candidate) => candidate.kind === 'embedding');
    catalogBytes = entry.bytes;
    const group = await text('[aria-label="공지 분류"]');
    if (group.includes('llama.cpp')) throw new Error('The pane still gives a reason: ' + group);
    await find('button', '분류 모델 설치', { within: 'main' });
    await click('summary', '고급', { within: 'main' });
    await settle();
    await shot('ai-settings-ready');
    return 'local_ai available · ' + entry.repository + '@' + entry.revision.slice(0, 8) + ' ' + entry.filename + ' (' + entry.bytes + ' bytes, sha256 ' + entry.sha256.slice(0, 12) + '…) · RAM ' + hardware.ram_bytes + ' · free ' + hardware.disk_available_bytes + ' · backend ' + hardware.backend;
  });

  await step('데이터 폴더와 llama.cpp 실행 파일의 자리', async () => {
    const data = join(env.XDG_DATA_HOME, IDENTIFIER);
    if (!existsSync(join(data, 'rhythm.sqlite3'))) throw new Error('No rhythm.sqlite3 in ' + data);
    const beside = join(dirname(binary), 'llama', 'cpu', 'llama-server');
    const packaged = join(dirname(dirname(binary)), 'lib', 'Rhythm', 'llama', 'cpu', 'llama-server');
    if (installedLayout) {
      // The package has the build only in its resource folder: available means the app found it there.
      if (existsSync(beside)) throw new Error('A llama.cpp build beside the binary: ' + beside);
      if (!existsSync(packaged)) throw new Error('No ' + packaged);
    }
    const shown = (path) => path.replace(profile, '<profile>').replace(dirname(dirname(dirname(binary))), '<root>');
    return 'data ' + shown(data) + '/rhythm.sqlite3; llama-server ' + shown(installedLayout ? packaged : beside) + (installedLayout ? ' (the package\'s, none beside the binary)' : '');
  });
  if (args.includes('--no-model')) return;

  await step('분류 모델 설치: 내려받기 → 무결성 확인 → 설치됨', async () => {
    const started = Date.now();
    await click('button', '분류 모델 설치', { within: 'main' });
    let downloadedAt = null;
    let pictured = false;
    for (;;) {
      const model = (await ipc('ai_snapshot')).models.find((candidate) => candidate.kind === 'embedding');
      if (model?.status === 'installed') break;
      if (model && ['failed', 'cancelled', 'missing'].includes(model.status)) throw new Error(model.status + ': ' + model.error);
      if (model?.status === 'verifying' && downloadedAt === null) downloadedAt = Date.now();
      if (!pictured && model?.status === 'downloading' && model.downloaded_bytes > 0) { await shot('ai-downloading'); pictured = true; }
      if (Date.now() - started > 45 * 60000) throw new Error('Not installed after 45 minutes: ' + JSON.stringify(model));
      await sleep(1000);
    }
    timed.install = Date.now() - started;
    const model = (await ipc('ai_snapshot')).models.find((candidate) => candidate.kind === 'embedding');
    if (model.bytes !== catalogBytes) throw new Error('Installed ' + model.bytes + ' bytes, the catalog pins ' + catalogBytes);
    await settle();
    await shot('ai-installed');
    const download = downloadedAt === null ? null : (downloadedAt - started) / 1000;
    return model.bytes + ' bytes in ' + (timed.install / 1000).toFixed(1) + ' s' + (download === null ? '' : ' (download ' + download.toFixed(1) + ' s, verify ' + ((Date.now() - downloadedAt) / 1000).toFixed(1) + ' s)');
  });

  await step('공지 ' + fixtures.length + '건 분류 (실제 llama-server)', async () => {
    const started = Date.now();
    let snapshot = await ipc('ai_snapshot');
    if (!snapshot.preferences.classification_enabled) {
      await click('input', '새 공지 자동 분류', { within: 'main' });
      snapshot = await ipc('ai_snapshot');
    }
    for (;;) {
      snapshot = await ipc('ai_snapshot');
      if (snapshot.classification.processed >= fixtures.length) break;
      if (snapshot.classification.state === 'failed') throw new Error('Classification failed: ' + snapshot.classification.detail);
      if (Date.now() - started > 15 * 60000) throw new Error('Not classified after 15 minutes: ' + JSON.stringify(snapshot.classification));
      await sleep(500);
    }
    timed.classify = Date.now() - started;
    if (!llamaServers().length) throw new Error('No llama-server of this profile is running after classifying');
    await settle();
    await shot('ai-classified');
    return snapshot.classification.processed + ' notices in ' + (timed.classify / 1000).toFixed(1) + ' s (model check, server start and embedding) · ' + snapshot.classification.state;
  });

  await step('앱을 닫으면 llama-server도 끝남', async () => {
    await quit();
    const until = Date.now() + 5000;
    while (llamaServers().length && Date.now() < until) await sleep(200);
    if (llamaServers().length) throw new Error('Still running: ' + llamaServers().join(' | '));
    return 'no llama-server names this profile';
  });

  await step('분류 결과', async () => {
    const read = spawnSync('python3', ['-I', '-c', READ_CLASSIFICATIONS, database], { encoding: 'utf8' });
    if (read.status !== 0) throw new Error('Reading failed: ' + read.stderr);
    const rows = JSON.parse(read.stdout);
    if (rows.length !== fixtures.length) throw new Error(rows.length + ' classifications for ' + fixtures.length + ' notices');
    const expected = Object.fromEntries(fixtures.map((item) => [item.id, item.category]));
    const right = rows.filter((row) => row.category === expected[row.id]);
    writeFileSync(join(out, 'classifications.json'), JSON.stringify(rows.map((row) => ({ ...row, expected: expected[row.id] })), null, 2) + '\n');
    const engine = readFileSync(logPath, 'utf8').split('\n').filter((line) => /AI engine: .*(load_backend|system_info|device_info|  - CPU)/.test(line)).slice(0, 4);
    return right.length + '/' + rows.length + ' match the fixtures\' categories; ' + rows.filter((row) => row.low).length + ' low confidence' + (engine.length ? ' · ' + engine.map((line) => line.replace(/^.*AI engine: /, '').trim()).join(' | ') : '');
  });
}

// ---- Linux notifications (`--scenario notifications`, DECISIONS D79, docs/LINUX.md) ----

// The identifier the app gives the server as its desktop entry.
const IDENTIFIER = JSON.parse(readFileSync(join(root, 'src-tauri', 'tauri.conf.json'), 'utf8')).identifier;
// The binary as the .deb installs it: <prefix>/bin/<name> beside <prefix>/share/applications/<identifier>.desktop
// (core/autostart_linux.rs's installed check), for example a package unpacked with dpkg-deb -x.
const installedLayout = dirname(binary).endsWith('/bin') && existsSync(join(dirname(dirname(binary)), 'share', 'applications', IDENTIFIER + '.desktop'));
// What the test server logged.
const serverLog = () => existsSync(NOTIFY_LOG)
  ? readFileSync(NOTIFY_LOG, 'utf8').split('\n').filter(Boolean).map((line) => JSON.parse(line))
  : [];
const notifyCalls = () => serverLog().filter((entry) => entry.event === 'notify');
// A click on notification id, as the desktop's server reports one: its activation token, then the action.
const clickNotification = (id) => appendFileSync(join(profile, 'notify-control.jsonl'), JSON.stringify({ invoke: id, action: 'default', token: 'rhythm-real-app-check-activation' }) + '\n');
const clock = (ms) => new Intl.DateTimeFormat('ko-KR', { hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' }).format(new Date(ms));
const pointedRow = (id) => run('const row = document.getElementById("today-block-row-" + arguments[0]);'
  + 'return row ? { pointed: row.classList.contains("pointed"), focused: document.activeElement === row } : null;', [id]);
async function notificationsPane() {
  await click('button', '설정');
  await click('button', '알림·백그라운드', { within: '.settings-nav' });
  await waitText('main', '운영체제 알림 권한', 15000);
}

async function notifications() {
  await waitDriver();
  let block;
  let notify;
  await step('테스트 알림 서버가 앱의 세션 버스에 있음', async () => {
    const until = Date.now() + 15000;
    while (!serverLog().some((entry) => entry.event === 'ready')) {
      if (Date.now() > until) throw new Error('The test notification server did not start; see ' + logPath);
      await sleep(200);
    }
    return 'capabilities ' + serverLog().find((entry) => entry.event === 'ready').capabilities.join(', ');
  });

  await step('첫 실행 → 계획·알림·백그라운드 켜기 → 알림 단계에서 알림과 블록 시작 전 알림 켜기', async () => {
    await open();
    await click('button', '다음');
    await waitText('main', '사용할 기능 고르기');
    for (const name of ['계획 사용 설정', '알림·백그라운드 사용 설정']) await click('button', name);
    await click('button', '다음');
    await waitText('main', '계획에 쓸 시간');
    await click('button', '다음');
    await waitText('main', '백그라운드 실행');
    await click('button', '다음');
    await waitText('main', '새 공지를 운영체제 알림으로 받습니다');
    // Linux has no permission prompt: the server answering reads as allowed (D79).
    await waitText('main', '허용됨', 15000);
    const unavailable = await text('main .row-detail');
    if (unavailable.includes('개발 빌드')) throw new Error('The old development-build sentence is still shown: ' + unavailable);
    await click('button', '알림 활성화');
    await waitText('main', '설정을 저장했습니다.');
    await click('button', '블록 시작 전 알림');
    await waitText('main', '설정을 저장했습니다.');
    await settle();
    await shot('setup-notifications');
    await click('button', '다음');
    await waitText('main', '준비가 끝났습니다');
    await click('button', '시작하기');
    await waitText('body', '오늘 잡힌 블록이 없습니다', 15000);
    const { settings } = await ipc('proactive_snapshot');
    if (!settings.notifications_enabled || !settings.block_reminders) throw new Error('Saved: ' + JSON.stringify(settings).slice(0, 300));
    const authorization = await ipc('notification_authorization');
    const capabilities = (await ipc('platform_capabilities')).notifications;
    if (authorization !== 'authorized' || !capabilities.available || !capabilities.supported || capabilities.reason) {
      throw new Error('notification_authorization ' + authorization + ', platform_capabilities.notifications ' + JSON.stringify(capabilities));
    }
    await notificationsPane();
    await settle();
    await shot('settings-notifications');
    const note = await text('#linux-notification-lifetime');
    if (!note.includes('창을 닫으면')) throw new Error('No note on closing the window: ' + note);
    return 'notification_authorization ' + authorization + '; platform_capabilities.notifications ' + JSON.stringify(capabilities) + '; note "' + note + '"';
  });

  await step('계획 세우기 → 첫 블록이 15분쯤 뒤에 시작하는 일정 확정 → 설정으로', async () => {
    if (notifyCalls().length) throw new Error('A notification before anything was planned: ' + JSON.stringify(notifyCalls()));
    await click('button', '오늘');
    await allDay();
    await hold(Number(option('--lead-minutes', '15')));
    await planFlow({ title: '운영체제 보고서', date: localDay(2), evening: { hour: '6', minute: '00' }, scope: 'small' });
    await confirmCandidate('앞당겨 끝내기');
    await click('button', '닫기', { within: DIALOG });
    await hold(0);
    const today = await ipc('planner_today');
    block = [...today.blocks].sort((a, b) => Date.parse(a.start_at) - Date.parse(b.start_at))[0];
    if (!block) throw new Error('오늘 has no block: ' + JSON.stringify(today).slice(0, 300));
    const lead = Date.parse(block.start_at) - 10 * 60000 - Date.now();
    if (lead < 30000) throw new Error('The first block starts at ' + block.start_at + ': its reminder is due too soon to see it wait');
    // Somewhere else than 오늘, so that the click visibly brings it.
    await notificationsPane();
    return 'first block "' + block.title + '" ' + clock(Date.parse(block.start_at)) + '–' + clock(Date.parse(block.end_at)) + '; its reminder due in ' + Math.round(lead / 1000) + ' s';
  });

  await step('블록 시작 10분 전에 Notify 하나 (그 전에는 없음)', async () => {
    const start = Date.parse(block.start_at);
    const due = start - 10 * 60000;
    for (;;) {
      const calls = notifyCalls();
      if (calls.length) {
        if (calls[0].at < due) throw new Error('Notify ' + Math.round((due - calls[0].at) / 1000) + ' s before the reminder was due');
        [notify] = calls;
        break;
      }
      if (Date.now() > start) throw new Error('No Notify before the block started');
      await sleep(1000);
    }
    // One wake later the block is still the only one announced.
    await sleep(20000);
    const calls = notifyCalls();
    if (calls.length !== 1) throw new Error(calls.length + ' Notify calls: ' + JSON.stringify(calls));
    const problems = [];
    if (notify.app_name !== 'Rhythm') problems.push('app_name ' + notify.app_name);
    if (notify.hints['desktop-entry'] !== IDENTIFIER) problems.push('desktop-entry ' + notify.hints['desktop-entry']);
    if (notify.summary !== '곧 시작하는 블록') problems.push('summary ' + notify.summary);
    if (!notify.body.startsWith(block.title + '\n') || !notify.body.includes('–')) problems.push('body ' + JSON.stringify(notify.body));
    if (!notify.actions.includes('default')) problems.push('actions ' + JSON.stringify(notify.actions));
    if (notify.replaces_id !== 0) problems.push('replaces_id ' + notify.replaces_id);
    if (notify.at >= start) problems.push('sent at the start');
    if (problems.length) throw new Error(problems.join('; '));
    return 'Notify #' + notify.id + ' at ' + clock(notify.at) + ' (' + Math.round((notify.at - due) / 1000) + ' s after start − 10 min, a 15 s wake), app_name "' + notify.app_name
      + '", desktop-entry ' + notify.hints['desktop-entry'] + ', "' + notify.summary + '" / ' + JSON.stringify(notify.body) + ', actions ' + JSON.stringify(notify.actions) + '; no second Notify';
  });

  await step('ActivationToken + ActionInvoked(default) → 오늘이 그 블록을 가리킴', async () => {
    await shot('before-click');
    // What took and left focus, for a row that is not pointed at.
    await run('window.__focusLog = []; const log = (what) => (event) => window.__focusLog.push([what, event.target && (event.target.id || event.target.tagName), Math.round(performance.now())]);'
      + 'document.addEventListener("focusin", log("focusin"), true); document.addEventListener("focusout", log("focusout"), true);'
      + 'window.addEventListener("focus", log("window-focus")); window.addEventListener("blur", log("window-blur"));');
    clickNotification(notify.id);
    await waitText('main h1', '오늘', 10000);
    const until = Date.now() + 8000;
    let row;
    while (!(row = await pointedRow(block.id))?.pointed) {
      if (Date.now() > until) {
        const focus = await run('return { log: window.__focusLog, active: document.activeElement && (document.activeElement.id || document.activeElement.tagName), hasFocus: document.hasFocus() };');
        throw new Error('The block row is not pointed at: ' + JSON.stringify(row) + '; focus ' + JSON.stringify(focus));
      }
      await sleep(200);
    }
    if (!serverLog().some((entry) => entry.event === 'invoked' && entry.id === notify.id)) throw new Error('The server did not record the click');
    await settle();
    await shot('today-pointed');
    return '오늘, row today-block-row-' + block.id + ' pointed' + (row.focused ? ' and focused' : '');
  });

  await step('같은 알림을 다시 눌러도 아무 일도 없음 (누르기는 한 번만 받음)', async () => {
    await notificationsPane();
    clickNotification(notify.id);
    await sleep(3000);
    const heading = await text('main h1');
    if (heading.includes('오늘')) throw new Error('A second click opened 오늘 again');
    const invoked = serverLog().filter((entry) => entry.event === 'invoked').length;
    return 'the server reported ' + invoked + ' clicks; the window stayed on 설정';
  });
}

// ---- Linux tray and login startup (`--scenario tray`, DECISIONS D80, docs/LINUX.md) ----

// The app's item among the ones the test host saw (another program on the bus could register one too).
const OUR_ITEM = 'rhythm_status';
const trayLog = () => existsSync(TRAY_LOG)
  ? readFileSync(TRAY_LOG, 'utf8').split('\n').filter(Boolean).map((line) => JSON.parse(line))
  : [];
// Asks the test host for a host action: a menu click, the watcher or host going away or coming back.
const trayControl = (request) => appendFileSync(join(profile, 'tray-control.jsonl'), JSON.stringify(request) + '\n');
// The test host's entries of one kind about the app's item, from position from of its log on.
const trayEvents = (event, from = 0) => trayLog().slice(from).filter((entry) => entry.event === event && (!entry.item || entry.item.includes(OUR_ITEM)));
async function trayWait(event, from, { timeout = 15000, test = () => true } = {}) {
  const until = Date.now() + timeout;
  for (;;) {
    const found = trayEvents(event, from).find(test);
    if (found) return found;
    if (Date.now() > until) throw new Error('The test host logged no ' + event + '; see ' + TRAY_LOG);
    await sleep(200);
  }
}
// The sentences the app answers with, from platform_support.rs.
const PLATFORM_SUPPORT = readFileSync(join(root, 'src-tauri', 'src', 'platform_support.rs'), 'utf8');
const platformText = (name) => {
  const found = PLATFORM_SUPPORT.match(new RegExp('const ' + name + ': &str =\\s*"([^"]+)"'));
  if (!found) throw new Error('platform_support.rs has no ' + name);
  return found[1];
};
// What the X server says of the window: IsViewable while shown, IsUnMapped while hidden.
const mapState = (window) => /Map State:\s*(\w+)/.exec(spawnSync('xwininfo', ['-id', window.id], { env: window.display, encoding: 'utf8' }).stdout)?.[1] ?? 'gone';
async function waitMap(window, wanted, timeout = 10000) {
  const until = Date.now() + timeout;
  for (;;) {
    const state = mapState(window);
    if (state === wanted) return state;
    if (Date.now() > until) throw new Error('The window is ' + state + ', not ' + wanted);
    await sleep(200);
  }
}
function closeWindow(window) {
  const sent = spawnSync('python3', ['-I', join(root, 'scripts', 'x11-close-window.py'), window.id], { env: window.display, encoding: 'utf8' });
  if (sent.status !== 0) throw new Error('Closing the window failed: ' + sent.stderr);
}
async function waitGone(pid, timeout = 10000) {
  const until = Date.now() + timeout;
  while (existsSync('/proc/' + pid)) {
    if (Date.now() > until) throw new Error('The app (pid ' + pid + ') is still running');
    await sleep(200);
  }
}
async function waitLifecycle(test, what, timeout = 25000) {
  const until = Date.now() + timeout;
  for (;;) {
    const status = await ipc('lifecycle_status');
    if (test(status)) return status;
    if (Date.now() > until) throw new Error('lifecycle_status never ' + what + ': ' + JSON.stringify(status));
    await sleep(500);
  }
}
async function backgroundPane() {
  // Through another pane: the pane reads its state again only when it opens.
  await click('button', '설정');
  await click('button', '일반', { within: '.settings-nav' });
  await settle();
  await click('button', '알림·백그라운드', { within: '.settings-nav' });
  await waitText('main', '시작과 종료', 15000);
  await settle();
}
const switchState = (name) => run('const e = [...document.querySelectorAll("button[role=switch]")].find((b) => b.getAttribute("aria-label") === arguments[0]);'
  + 'return e ? { checked: e.getAttribute("aria-checked") === "true", disabled: e.disabled } : null;', [name]);
// A copy of the build installed the way the .deb lays it out, beside the build (a hard link, no space).
let installRoot = null;
// Apps this scenario started itself (the entry's command), stopped at the end.
const trayLaunches = [];
// The real login items, which the scenario only reads.
const realEntry = join(homedir(), '.config', 'autostart', IDENTIFIER + '.desktop');

async function tray() {
  await waitDriver();
  const NO_HOST = platformText('LINUX_TRAY_NO_HOST');
  const NOT_INSTALLED = platformText('LINUX_AUTOSTART_NOT_INSTALLED');
  const realEntryBefore = existsSync(realEntry);
  const entryPath = join(env.XDG_CONFIG_HOME, 'autostart', IDENTIFIER + '.desktop');
  let window;
  let fakeExe;
  let appEnv;
  await step('시험용 StatusNotifierWatcher(호스트 있음)가 앱의 세션 버스에 있음', async () => {
    const until = Date.now() + 15000;
    while (!trayLog().some((entry) => entry.event === 'ready')) {
      if (Date.now() > until) throw new Error('The test host did not start; see ' + logPath);
      await sleep(200);
    }
    return 'watcher owned, host registered';
  });

  await step('첫 실행 → 알림·백그라운드 켜기 → 백그라운드 단계에서 창을 닫아도 계속 실행 켜기 → 트레이 아이템과 메뉴', async () => {
    await open();
    await click('button', '다음');
    await waitText('main', '사용할 기능 고르기');
    await click('button', '알림·백그라운드 사용 설정');
    await click('button', '다음');
    await waitText('main', '백그라운드 실행');
    // The step draws its switches once proactive_snapshot and lifecycle_status answer ("설정을 불러오는 중입니다…" until then).
    const shown = Date.now();
    let before = null;
    await waitFor(async () => (before = await switchState('창을 닫아도 백그라운드에서 실행')) !== null, 'the setup flow\'s background switches', 15000).catch(() => {});
    const loadedIn = Date.now() - shown;
    if (!before || before.disabled || before.checked) throw new Error('The switch in the setup flow: ' + JSON.stringify(before) + ' after ' + loadedIn + ' ms');
    await click('button', '창을 닫아도 백그라운드에서 실행');
    await waitText('main', '시작 및 종료 설정을 저장했습니다.');
    await settle();
    await shot('setup-background');
    await click('button', '다음');
    await waitText('main', '새 공지를 운영체제 알림으로 받습니다');
    await click('button', '다음');
    await waitText('main', '준비가 끝났습니다');
    await click('button', '시작하기');
    await settle();
    const item = await trayWait('item-properties', 0);
    const menu = await trayWait('menu', 0);
    const labels = menu.entries.filter((entry) => entry.label).map((entry) => entry.label);
    const problems = [];
    if (item.properties.Id !== 'tray-icon tray app rhythm-status') problems.push('Id ' + item.properties.Id);
    if (item.properties.Status !== 'Active') problems.push('Status ' + item.properties.Status);
    if (!item.properties.icon_file?.startsWith(join(env.XDG_CACHE_HOME, IDENTIFIER, 'tray-icon'))) problems.push('icon ' + item.properties.icon_file);
    if (labels.join('|') !== 'Rhythm 열기|Rhythm 종료') problems.push('menu ' + JSON.stringify(labels));
    const status = await ipc('lifecycle_status');
    if (!status.tray_available || !status.close_to_background) problems.push('lifecycle_status ' + JSON.stringify(status));
    const capabilities = (await ipc('platform_capabilities')).tray;
    if (!capabilities.available || !capabilities.supported || capabilities.reason) problems.push('platform_capabilities.tray ' + JSON.stringify(capabilities));
    if (problems.length) throw new Error(problems.join('; '));
    return 'the step\'s switches drawn ' + loadedIn + ' ms after its heading; item ' + item.item + ' (Id "' + item.properties.Id + '", Status ' + item.properties.Status + ', icon in the profile\'s cache), menu ' + JSON.stringify(labels)
      + '; lifecycle_status tray_available/close_to_background true; platform_capabilities.tray ' + JSON.stringify(capabilities);
  });

  await step('설정 › 알림·백그라운드: 스위치가 켜져 있고 쓸 수 없다는 문장이 없음', async () => {
    await backgroundPane();
    const state = await switchState('창을 닫아도 백그라운드에서 실행');
    if (!state?.checked || state.disabled) throw new Error('The switch: ' + JSON.stringify(state));
    const reason = await text('#tray-availability');
    if (reason) throw new Error('A reason is shown: ' + reason);
    const note = await text('#linux-notification-lifetime');
    if (!note.includes('트레이에서 계속 실행')) throw new Error('The note: ' + note);
    await shot('settings-tray');
    return 'note "' + note + '"';
  });

  await step('창 닫기 → 프로세스는 살아 있고 창은 숨음', async () => {
    window = appWindow();
    if (mapState(window) !== 'IsViewable') throw new Error('The window is ' + mapState(window) + ' before closing');
    closeWindow(window);
    await waitMap(window, 'IsUnMapped');
    await sleep(3000);
    if (!existsSync('/proc/' + window.pid)) throw new Error('The app quit');
    if (mapState(window) !== 'IsUnMapped') throw new Error('The window came back by itself: ' + mapState(window));
    const status = await ipc('lifecycle_status');
    return 'pid ' + window.pid + ' alive 3 s after the close, window ' + mapState(window) + '; the app still answers (tray_available ' + status.tray_available + ')';
  });

  await step('트레이 아이템의 Activate는 없음(Ayatana): 창은 숨은 채', async () => {
    const from = trayLog().length;
    trayControl({ activate: true });
    const answer = await trayWait('activate', from);
    await sleep(1000);
    if (mapState(window) !== 'IsUnMapped') throw new Error('The window is ' + mapState(window));
    return 'Activate: ' + (answer.error ?? 'answered') + '; the host opens the menu instead';
  }, { soft: true });

  await step('트레이 메뉴의 Rhythm 열기(dbusmenu Event clicked) → 창이 돌아옴', async () => {
    const from = trayLog().length;
    trayControl({ menu: 'Rhythm 열기' });
    const clicked = await trayWait('menu-click', from);
    if (clicked.error) throw new Error('The click: ' + clicked.error);
    await waitMap(window, 'IsViewable');
    await waitText('body', 'Rhythm');
    await shot('reopened-from-tray');
    return 'entry ' + clicked.id + ' clicked, window ' + mapState(window);
  });

  await step('다시 숨기고 같은 앱을 한 번 더 실행 → 숨은 창이 앞으로 옴(single-instance), 두 번째는 바로 끝남', async () => {
    closeWindow(window);
    await waitMap(window, 'IsUnMapped');
    const started = Date.now();
    const second = spawnSync(binary, [], { env: environOf(window.pid), encoding: 'utf8', timeout: 30000 });
    const took = Date.now() - started;
    if (second.status !== 0) throw new Error('The second launch ended with ' + second.status + ' ' + second.signal + ': ' + (second.stderr || '').slice(-400));
    await waitMap(window, 'IsViewable');
    const count = spawnSync('pgrep', ['-f', '^' + binary + '$'], { encoding: 'utf8' }).stdout.trim().split('\n').filter(Boolean)
      .filter((pid) => environOf(pid).XDG_DATA_HOME === env.XDG_DATA_HOME).length;
    if (count !== 1) throw new Error(count + ' app processes');
    return 'second launch exited 0 after ' + took + ' ms; the first window is ' + mapState(window) + '; one app process';
  });

  await step('숨은 동안 호스트가 사라짐(watcher 이름을 놓음) → 창이 다시 보이고 닫으면 끝나는 상태', async () => {
    closeWindow(window);
    await waitMap(window, 'IsUnMapped');
    const from = trayLog().length;
    trayControl({ watcher: false });
    await trayWait('watcher', from, { test: () => true });
    const since = Date.now();
    await waitMap(window, 'IsViewable', 10000);
    const came = Date.now() - since;
    const status = await waitLifecycle((value) => !value.tray_available, 'lost the tray');
    if (!status.close_to_background) throw new Error('The saved choice changed: ' + JSON.stringify(status));
    const capabilities = (await ipc('platform_capabilities')).tray;
    if (capabilities.available || capabilities.reason !== NO_HOST) throw new Error('platform_capabilities.tray ' + JSON.stringify(capabilities));
    await backgroundPane();
    const reason = await text('#tray-availability');
    if (reason !== NO_HOST) throw new Error('The row says: ' + reason);
    const note = await text('#linux-notification-lifetime');
    await shot('settings-no-host');
    return 'window back ' + came + ' ms after the watcher left; tray_available false, close_to_background still true; the row says the no-host sentence; note "' + note + '"';
  });

  await step('호스트가 돌아옴 → 아이템이 다시 등록되고 다시 숨길 수 있음; 호스트만 빠져도 알아챔', async () => {
    let from = trayLog().length;
    trayControl({ watcher: true });
    await trayWait('item-registered', from, { timeout: 20000 });
    await waitLifecycle((value) => value.tray_available, 'regained the tray');
    from = trayLog().length;
    trayControl({ host: false });
    await trayWait('host', from, { test: () => true });
    await waitLifecycle((value) => !value.tray_available, 'noticed the host leaving', 15000);
    trayControl({ host: true });
    await waitLifecycle((value) => value.tray_available, 'noticed the host again', 15000);
    if (mapState(window) !== 'IsViewable') throw new Error('The window is ' + mapState(window));
    return 'item registered again with the new watcher; StatusNotifierHostUnregistered → tray_available false, StatusNotifierHostRegistered → true';
  });

  await step('트레이 메뉴의 Rhythm 종료 → 프로세스가 끝남', async () => {
    const from = trayLog().length;
    trayControl({ menu: 'Rhythm 종료' });
    const clicked = await trayWait('menu-click', from);
    if (clicked.error) throw new Error('The click: ' + clicked.error);
    await waitGone(window.pid);
    await trayWait('item-gone', from);
    await wd('DELETE', '/session/' + session).catch(() => {});
    session = null;
    return 'pid ' + window.pid + ' ended; the item left the watcher';
  });

  await step(installedLayout
    ? '호스트 없이 다시 실행 → 쓸 수 없음과 이유; 설치 배치라 자동 시작은 켤 수 있음(아직 파일 없음) → 창 닫기 → 앱이 끝남'
    : '호스트 없이 다시 실행 → 쓸 수 없음과 이유; 개발 빌드라 자동 시작도 거부(파일 없음) → 창 닫기 → 앱이 끝남', async () => {
    const from = trayLog().length;
    trayControl({ watcher: false });
    await trayWait('watcher', from, { test: () => true });
    await open();
    await settle();
    const status = await ipc('lifecycle_status');
    if (status.tray_available || !status.close_to_background || status.autostart_enabled !== (installedLayout ? false : null)) throw new Error('lifecycle_status ' + JSON.stringify(status));
    const capabilities = await ipc('platform_capabilities');
    if (capabilities.tray.reason !== NO_HOST) throw new Error('tray ' + JSON.stringify(capabilities.tray));
    const autostartUsable = capabilities.autostart.available && !capabilities.autostart.reason;
    if (installedLayout ? !autostartUsable : (capabilities.autostart.available || capabilities.autostart.reason !== NOT_INSTALLED)) throw new Error('autostart ' + JSON.stringify(capabilities.autostart));
    let refused = '';
    if (!installedLayout) {
      try { await ipc('lifecycle_set_launch_at_login', { enabled: true }); } catch (error) { refused = error.message; }
      if (!refused.includes(NOT_INSTALLED)) throw new Error('lifecycle_set_launch_at_login: ' + (refused || 'accepted'));
    }
    if (existsSync(join(env.XDG_CONFIG_HOME, 'autostart'))) throw new Error('An autostart folder was made: ' + readdirSync(join(env.XDG_CONFIG_HOME, 'autostart')));
    await backgroundPane();
    const rows = { tray: await text('#tray-availability'), autostart: await text('#autostart-availability'), login: await switchState('로그인 시 자동 시작'), background: await switchState('창을 닫아도 백그라운드에서 실행') };
    const loginRow = installedLayout ? rows.autostart === '' && rows.login && !rows.login.disabled : rows.autostart === NOT_INSTALLED && rows.login?.disabled;
    if (rows.tray !== NO_HOST || !loginRow || !rows.background?.disabled) throw new Error('Settings: ' + JSON.stringify(rows));
    await shot(installedLayout ? 'settings-no-host-installed' : 'settings-no-host-development');
    appEnv = environOf(appWindow().pid);
    await quit();
    return 'tray "' + rows.tray.slice(0, 40) + '…", ' + (installedLayout ? 'autostart available (installed layout, switch enabled, no entry yet)' : 'autostart refused ("' + NOT_INSTALLED.slice(0, 30) + '…")') + ', no autostart folder; closing the window ended the app';
  });

  await step(installedLayout
    ? '설치 배치의 실행 파일 → 자동 시작 켜기: 파일이 생김 → 끄기: 사라짐'
    : '설치를 흉내 낸 실행 파일(임시 prefix의 bin과 desktop entry) → 자동 시작 켜기: 파일이 생김 → 끄기: 사라짐', async () => {
    if (installedLayout) {
      // The package's own layout: nothing to copy, and nothing of it is removed at the end.
      fakeExe = binary;
    } else {
      installRoot = join(dirname(binary), 'real-app-check-install-' + process.pid);
      fakeExe = join(installRoot, 'usr', 'bin', 'rhythm');
      mkdirSync(dirname(fakeExe), { recursive: true });
      try { linkSync(binary, fakeExe); } catch { copyFileSync(binary, fakeExe); chmodSync(fakeExe, 0o755); }
      const applications = join(installRoot, 'usr', 'share', 'applications');
      mkdirSync(applications, { recursive: true });
      writeFileSync(join(applications, IDENTIFIER + '.desktop'), '[Desktop Entry]\nType=Application\nName=Rhythm\nExec=rhythm\nIcon=rhythm\nTerminal=false\n');
    }
    const prefixRoot = installRoot ?? dirname(dirname(dirname(fakeExe)));
    const from = trayLog().length;
    trayControl({ watcher: true });
    await trayWait('watcher', from, { test: (entry) => entry.owned });
    await open(fakeExe);
    await settle();
    const capabilities = (await ipc('platform_capabilities')).autostart;
    if (!capabilities.available || capabilities.reason) throw new Error('autostart ' + JSON.stringify(capabilities));
    await backgroundPane();
    if (await text('#autostart-availability')) throw new Error('A reason is shown: ' + await text('#autostart-availability'));
    await click('button', '로그인 시 자동 시작');
    const appears = Date.now() + 5000;
    while (!existsSync(entryPath)) {
      if (Date.now() > appears) throw new Error('No entry at ' + entryPath);
      await sleep(200);
    }
    await waitLifecycle((value) => value.autostart_enabled === true, 'read the entry', 5000);
    const written = readFileSync(entryPath, 'utf8');
    // TryExec: the session skips the entry once the package is removed (core/autostart_linux.rs).
    if (!written.includes('\nExec=' + fakeExe + ' --autostart\n') || !written.includes('\nTryExec=' + fakeExe + '\n') || !written.includes('\nName=Rhythm\n')) throw new Error('The entry: ' + written);
    const on = await ipc('lifecycle_status');
    if (on.autostart_enabled !== true || on.launch_at_login !== true) throw new Error('lifecycle_status ' + JSON.stringify(on));
    await settle();
    await shot('settings-autostart-on');
    await click('button', '로그인 시 자동 시작');
    const until = Date.now() + 5000;
    while (existsSync(entryPath)) {
      if (Date.now() > until) throw new Error('The entry is still there');
      await sleep(200);
    }
    const off = await ipc('lifecycle_status');
    if (off.autostart_enabled !== false) throw new Error('lifecycle_status ' + JSON.stringify(off));
    if (existsSync(realEntry) !== realEntryBefore) throw new Error('The real autostart folder changed');
    return 'on: ' + entryPath.replace(profile, '<profile>') + ' with ' + JSON.stringify(written.split('\n').filter((line) => line.startsWith('Exec=') || line.startsWith('TryExec=')).map((line) => line.replace(prefixRoot, '<prefix>'))) + '; off: removed; ' + realEntry + ' untouched';
  });

  await step('자동 시작 항목의 명령(로그인 후 창 숨기기 켬): 호스트가 있으면 창 없이 트레이로 시작하고 트레이 메뉴로 열림', async () => {
    await click('button', '로그인 시 자동 시작');
    await waitLifecycle((value) => value.autostart_enabled === true, 'turned login startup on', 5000);
    const enabled = Date.now() + 5000;
    while ((await switchState('로그인 후 창 숨기기'))?.disabled !== false) {
      if (Date.now() > enabled) throw new Error('로그인 후 창 숨기기 stays disabled');
      await sleep(200);
    }
    await click('button', '로그인 후 창 숨기기');
    await waitLifecycle((value) => value.autostart_enabled && value.start_hidden, 'saved 로그인 후 창 숨기기', 5000);
    const running = appWindow(fakeExe);
    let from = trayLog().length;
    trayControl({ menu: 'Rhythm 종료' });
    await trayWait('item-gone', from);
    await waitGone(running.pid);
    await wd('DELETE', '/session/' + session).catch(() => {});
    session = null;
    const exec = /\nExec=(.+)\n/.exec(readFileSync(entryPath, 'utf8'))[1].split(' ');
    from = trayLog().length;
    const logged = openSync(join(out, 'autostart-launch.log'), 'w');
    const child = spawn(exec[0], exec.slice(1), { env: appEnv, detached: true, stdio: ['ignore', logged, logged] });
    trayLaunches.push(child);
    await trayWait('item-registered', from, { timeout: 20000 });
    // A window never shown may have no X window yet: what counts is that none of the app's is viewable.
    const args = ' ' + exec.slice(1).join(' ');
    const pid = spawnSync('pgrep', ['-f', '^' + exec[0] + args + '$'], { encoding: 'utf8' }).stdout.trim().split('\n').filter(Boolean)
      .find((candidate) => environOf(candidate).XDG_DATA_HOME === env.XDG_DATA_HOME);
    if (!pid) throw new Error('The login launch is not running');
    const display = { ...env, DISPLAY: environOf(pid).DISPLAY, XAUTHORITY: environOf(pid).XAUTHORITY };
    const viewable = () => spawnSync('xdotool', ['search', '--onlyvisible', '--pid', pid, '--name', 'Rhythm'], { env: display, encoding: 'utf8' }).stdout.trim().split('\n').filter(Boolean)
      .filter((id) => spawnSync('xdotool', ['getwindowname', id], { env: display, encoding: 'utf8' }).stdout.trim() === 'Rhythm');
    for (let waited = 0; waited < 7000; waited += 500) {
      if (viewable().length) throw new Error('The login launch showed its window after ' + waited + ' ms');
      await sleep(500);
    }
    const state = 'not viewable';
    trayControl({ menu: 'Rhythm 열기' });
    const opened = Date.now() + 10000;
    while (!viewable().length) {
      if (Date.now() > opened) throw new Error('Rhythm 열기 did not show the window');
      await sleep(200);
    }
    const launched = { pid };
    from = trayLog().length;
    trayControl({ menu: 'Rhythm 종료' });
    await waitGone(launched.pid);
    return 'started by "' + exec.join(' ').replace(installRoot ?? dirname(dirname(dirname(fakeExe))), '<prefix>') + '": item registered, window ' + state + ' for 7 s, then Rhythm 열기 showed it and Rhythm 종료 ended it';
  });

  await step('같은 명령, 호스트 없음 → 창이 보임(트레이 없이 숨은 앱을 만들지 않음) → 닫으면 끝남', async () => {
    let from = trayLog().length;
    trayControl({ watcher: false });
    await trayWait('watcher', from, { test: () => true });
    const exec = /\nExec=(.+)\n/.exec(readFileSync(entryPath, 'utf8'))[1].split(' ');
    const started = Date.now();
    const child = spawn(exec[0], exec.slice(1), { env: appEnv, detached: true, stdio: 'ignore' });
    trayLaunches.push(child);
    let launched;
    const until = Date.now() + 15000;
    for (;;) {
      try { launched = appWindow(exec[0], ' ' + exec.slice(1).join(' ')); break; } catch (error) { if (Date.now() > until) throw error; await sleep(300); }
    }
    await waitMap(launched, 'IsViewable', 15000);
    const shown = Date.now() - started;
    closeWindow(launched);
    await waitGone(launched.pid);
    if (existsSync(realEntry) !== realEntryBefore) throw new Error('The real autostart folder changed');
    return 'window shown ' + shown + ' ms after the launch (it waits up to 5 s for a host); closing it ended the app';
  });
}

// ---- The app in a private GNOME Shell (--scenario gnome, DECISIONS D79, D80; docs/LINUX.md) ----

// The desktop's own shell instead of test servers: gnome-shell's notification daemon, its Ubuntu
// AppIndicators panel, its app system and window tracker (see launch()). The scenario reads the shell's
// state through org.gnome.Shell.Eval on the launch's private bus, and clicks with a virtual pointer of
// the shell's own seat.
const SHELL_BUS = () => ({ PATH: env.PATH, HOME: env.HOME, XDG_RUNTIME_DIR: env.XDG_RUNTIME_DIR, XDG_CONFIG_HOME: env.XDG_CONFIG_HOME, DBUS_SESSION_BUS_ADDRESS: busOf(current) });
// A gdbus call on the private bus (never the user's).
function privateCall(...argv) {
  const called = spawnSync('gdbus', ['call', '--session', '--timeout', '30', ...argv], { env: SHELL_BUS(), encoding: 'utf8' });
  if (called.status !== 0) throw new Error('gdbus ' + argv.slice(0, 6).join(' ') + ': ' + called.stderr.trim().slice(0, 300));
  return called.stdout.trim();
}
// The expression's value, carried as base64 JSON so that gdbus's quoting cannot change it.
function shellEval(expression) {
  const wrapped = '(() => { let value; try { value = { ok: (' + expression + ') }; } catch (error) { value = { error: String(error) + " " + (error.stack || "") }; }'
    + ' return imports.gi.GLib.base64_encode(new TextEncoder().encode(JSON.stringify(value))); })()';
  const said = privateCall('--dest', 'org.gnome.Shell', '--object-path', '/org/gnome/Shell', '--method', 'org.gnome.Shell.Eval', wrapped);
  // Eval answers with the value as JSON: a quoted string here.
  const answer = /^\((true|false), '"([A-Za-z0-9+/=]*)"'\)$/.exec(said);
  if (!answer || answer[1] !== 'true') throw new Error('Eval did not run (' + said.slice(0, 300) + '): ' + expression.slice(0, 120));
  const value = JSON.parse(Buffer.from(answer[2], 'base64').toString('utf8'));
  if ('error' in value) throw new Error('Eval: ' + value.error.slice(0, 500));
  return value.ok ?? null;
}
const MAIN = 'globalThis.rhythmCheck.Main';
async function shellReady(timeout = 40000) {
  const until = Date.now() + timeout;
  for (;;) {
    try {
      shellEval("(import('resource:///org/gnome/shell/ui/main.js').then((Main) => { globalThis.rhythmCheck = { Main }; }), true)");
      await sleep(300);
      if (shellEval("typeof globalThis.rhythmCheck === 'object' && !!globalThis.rhythmCheck.Main.panel && globalThis.rhythmCheck.Main.layoutManager._startingUp === false")) return;
    } catch (error) {
      if (Date.now() > until) throw error;
    }
    if (Date.now() > until) throw new Error('The shell never finished starting');
    await sleep(500);
  }
}
// The shell's own screenshot of the whole virtual monitor (org.gnome.Shell.Screenshot; unsafe mode).
function shellShot(name) {
  shots += 1;
  const file = join(out, String(shots).padStart(2, '0') + '-shell-' + name + '.png');
  privateCall('--dest', 'org.gnome.Shell.Screenshot', '--object-path', '/org/gnome/Shell/Screenshot', '--method', 'org.gnome.Shell.Screenshot.Screenshot', 'false', 'false', file);
  if (!existsSync(file)) throw new Error('No screenshot at ' + file);
  return file;
}
const SHELL_APP = "imports.gi.Shell.AppSystem.get_default().lookup_app('" + SESSION_IDENTIFIER + ".desktop')";
const MAIN_WINDOWS = "global.get_window_actors().map((actor) => actor.meta_window).filter((w) => w.get_wm_class() === 'rhythm' && w.get_title() === 'Rhythm')";
const TIME = '(global.get_current_time() || global.display.get_current_time_roundtrip())';
// The app's main windows as the shell sees them, the app's state (0 stopped, 1 starting, 2 running),
// the focus and the workspaces.
const windows = () => shellEval('(() => { const tracker = imports.gi.Shell.WindowTracker.get_default(); const app = ' + SHELL_APP + ';'
  + ' return { app: app ? app.state : null, windows: ' + MAIN_WINDOWS + '.map((w) => ({ pid: w.get_pid(), wmClass: w.get_wm_class(), client: w.get_client_type(), gtkApplicationId: w.get_gtk_application_id(),'
  + ' tracked: tracker.get_window_app(w)?.get_id() ?? null, focus: w.has_focus(), minimized: w.minimized, attention: w.demands_attention, workspace: w.get_workspace()?.index() ?? null })),'
  + ' active: global.workspace_manager.get_active_workspace_index(), workspaces: global.workspace_manager.get_n_workspaces(),'
  + ' focus: global.display.focus_window?.get_title() ?? null, focusApp: tracker.focus_app?.get_id() ?? null }; })()');
async function waitWindows(test, what, timeout = 10000) {
  const until = Date.now() + timeout;
  for (;;) {
    const state = windows();
    if (test(state)) return state;
    if (Date.now() > until) throw new Error(what + ': ' + JSON.stringify(state));
    await sleep(250);
  }
}
// Something done to the app's main window (w), as the user would through the shell.
const windowDo = (action) => shellEval('(() => { const w = ' + MAIN_WINDOWS + '[0]; if (!w) return false; ' + action + '; return true; })()');
// A click with a virtual pointer of the shell's seat at the middle of the actor the expression names.
function pointerClick(actor) {
  return shellEval('(() => { const Clutter = imports.gi.Clutter; const GLib = imports.gi.GLib; const actor = ' + actor + '; if (!actor || !actor.mapped) return false;'
    + ' globalThis.rhythmCheck.pointer ??= Clutter.get_default_backend().get_default_seat().create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);'
    + ' const pointer = globalThis.rhythmCheck.pointer; const [x, y] = actor.get_transformed_position(); const [width, height] = actor.get_transformed_size();'
    + ' const at = GLib.get_monotonic_time(); pointer.notify_absolute_motion(at, x + width / 2, y + height / 2);'
    + ' pointer.notify_button(at + 20000, Clutter.BUTTON_PRIMARY, Clutter.ButtonState.PRESSED); pointer.notify_button(at + 60000, Clutter.BUTTON_PRIMARY, Clutter.ButtonState.RELEASED); return true; })()');
}
// The app's item in the panel (the AppIndicators extension's indicator for it).
const TRAY_INDICATOR = "Object.entries(" + MAIN + ".panel.statusArea).find(([key]) => key.startsWith('appindicator-') && key.includes('" + OUR_ITEM + "'))?.[1]";
const trayState = () => shellEval('(() => { const indicator = ' + TRAY_INDICATOR + '; if (!indicator) return null; const item = indicator._indicator;'
  + ' return { shown: indicator.visible && indicator.mapped, id: item?.id ?? null, title: item?.title ?? null, status: item?.status ?? null,'
  + ' icon: indicator._icon?.gicon?.to_string?.() ?? null, open: indicator.menu.isOpen, menu: indicator.menu._getMenuItems().map((entry) => entry.label?.text).filter(Boolean),'
  + ' items: indicator.menu.numMenuItems, menuPath: item?.menuPath ?? null, client: !!indicator._menuClient }; })()');
async function waitTray(test, what, timeout = 20000) {
  const until = Date.now() + timeout;
  for (;;) {
    const state = trayState();
    if (test(state)) return state;
    if (Date.now() > until) throw new Error(what + ': ' + JSON.stringify(state));
    await sleep(250);
  }
}
// Opens the item's menu with a click on the icon and clicks the entry, as the user does.
// How often a menu opened with its entries but no labels (the extension fills them in a second round)
// and was opened again.
let blankMenus = 0;
async function trayMenu(label) {
  if (!trayState()?.open && !pointerClick(TRAY_INDICATOR)) throw new Error('The tray icon is not on the panel');
  try {
    await waitTray((state) => state?.open && state.menu.includes(label), 'The menu did not open with ' + label, 5000);
  } catch (error) {
    const state = trayState();
    if (!state?.open || state.menu.length || !state.items) throw error;
    // Entries without labels: close it and open it again, as a user would.
    blankMenus += 1;
    shellEval(TRAY_INDICATOR + '.menu.close()');
    await sleep(1000);
    pointerClick(TRAY_INDICATOR);
    await waitTray((value) => value?.open && value.menu.includes(label), 'The menu opened blank (' + state.items + ' entries without labels) twice', 10000);
  }
  await sleep(400);
  const entry = TRAY_INDICATOR + '.menu._getMenuItems().find((item) => item.label?.text === ' + JSON.stringify(label) + ')';
  if (!pointerClick(entry)) throw new Error('No ' + label + ' in the menu');
  await waitTray((state) => !state || !state.open, 'The menu stayed open', 5000);
}
// The shell's notification sources and what they hold.
const sources = () => shellEval(MAIN + '.messageTray.getSources().map((source) => ({ title: source.title, app: source.app?.get_id() ?? null, icon: source.icon?.to_string?.() ?? null,'
  + ' policy: source.policy?._canonicalId ?? null, notifications: source.notifications.map((n) => ({ title: n.title, body: n.body, urgency: n.urgency })) }))');
const ourNotification = (title) => sources().flatMap((source) => source.notifications.filter((n) => n.title === title).map((n) => ({ ...n, source })))[0] ?? null;
// The banner on screen, if it is this notification.
const BANNER = MAIN + '.messageTray._banner';
const bannerShows = (title) => shellEval('(() => { const tray = ' + MAIN + '.messageTray; return !!tray._banner && tray._notification?.title === ' + JSON.stringify(title) + ' && tray._notificationState === 2; })()');
// Clicks the notification's banner; once the banner is gone, the notification in the message list does
// the same (its activate()).
async function clickShellNotification(title) {
  const until = Date.now() + 3000;
  while (Date.now() < until) {
    if (bannerShows(title)) {
      await sleep(300);
      if (pointerClick(BANNER)) return 'banner clicked';
    }
    await sleep(150);
  }
  const done = shellEval('(() => { for (const source of ' + MAIN + '.messageTray.getSources()) { const n = source.notifications.find((x) => x.title === ' + JSON.stringify(title) + '); if (n) { n.activate(); return true; } } return false; })()');
  if (!done) throw new Error('No notification "' + title + '" to click');
  return 'banner gone: the message list entry activated';
}
async function waitNotification(title, until, what) {
  for (;;) {
    const found = ourNotification(title);
    if (found) return found;
    if (Date.now() > until) throw new Error(what);
    await sleep(500);
  }
}
// What GNOME Settings › 알림 lists: the apps the shell stored in application-children (and their
// settings), and the desktop entry's X-GNOME-UsesNotifications.
const CANONICAL = SESSION_IDENTIFIER.toLowerCase().replace(/[^a-z0-9-]/g, '-').replace(/--+/g, '-');
const notificationSettings = () => shellEval('(() => { const Gio = imports.gi.Gio; const children = new Gio.Settings({ schema_id: "org.gnome.desktop.notifications" }).get_strv("application-children");'
  + ' const mine = new Gio.Settings({ schema_id: "org.gnome.desktop.notifications.application", path: "/org/gnome/desktop/notifications/application/' + CANONICAL + '/" });'
  + ' return { children, applicationId: mine.get_string("application-id"), enable: mine.get_boolean("enable"), banners: mine.get_boolean("show-banners"), usesNotifications: ' + SHELL_APP + '.get_app_info().get_boolean("X-GNOME-UsesNotifications") }; })()');
// Processes of this launch that the private session must never start: the ones a remote-desktop
// service may read its session from (seen with RustDesk: Xwayland, the portals, the input method and
// online accounts daemons).
function sessionLeaks() {
  const found = [];
  for (const pid of readdirSync('/proc').filter((name) => /^\d+$/.test(name))) {
    if (environOf(pid).XDG_RUNTIME_DIR !== env.XDG_RUNTIME_DIR) continue;
    let args = '';
    try { args = readFileSync('/proc/' + pid + '/cmdline', 'utf8').replace(/\0/g, ' ').trim(); } catch { continue; }
    if (/Xwayland|xdg-desktop-portal|ibus-daemon|goa-daemon|kded\d|xfce4-panel|sddm-greeter/.test(args)) found.push(pid + ' ' + args.slice(0, 80));
  }
  return found;
}
const gnomeStarted = Date.now();
// RustDesk, where it runs, restarts its server with the session environment it finds; a restart naming
// this run's bus or folders would mean the private session reached it.
function rustdeskRestarts() {
  const read = spawnSync('journalctl', ['--since', '@' + Math.floor(gnomeStarted / 1000), '--no-pager', '-o', 'short-iso'], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  return (read.stdout || '').split('\n').filter((line) => line.includes('rustdesk --server'))
    .map((line) => ({ at: line.slice(0, 25), ours: line.includes(profile) || line.includes(env.XDG_RUNTIME_DIR) || /DBUS_SESSION_BUS_ADDRESS=unix:(path=\/tmp|tmpdir|abstract)/.test(line) }));
}
const gnomeLaunches = [];

async function gnomeShell() {
  await waitDriver();
  const realEntryBefore = existsSync(realEntry);
  const entryPath = join(env.XDG_CONFIG_HOME, 'autostart', IDENTIFIER + '.desktop');
  let block;
  let appPid;

  await step('사설 GNOME Shell(헤드리스 Wayland, Xwayland 없음)이 앱의 세션 버스에 있음', async () => {
    await shellReady();
    const shell = shellEval('({ unsafe: global.context.unsafe_mode, mode: ' + MAIN + '.sessionMode.currentMode, x11: !!global.display.get_x11_display?.(),'
      + ' stage: [global.stage.width, global.stage.height], extensions: Object.fromEntries(["ubuntu-appindicators@ubuntu.com", "ubuntu-dock@ubuntu.com", "ding@rastersoft.com"].map((uuid) => [uuid, ' + MAIN + '.extensionManager.lookup(uuid)?.state ?? null])) })');
    const version = spawnSync('gnome-shell', ['--version'], { encoding: 'utf8' }).stdout.trim();
    const server = privateCall('--dest', 'org.freedesktop.Notifications', '--object-path', '/org/freedesktop/Notifications', '--method', 'org.freedesktop.Notifications.GetServerInformation');
    const host = privateCall('--dest', 'org.kde.StatusNotifierWatcher', '--object-path', '/StatusNotifierWatcher', '--method', 'org.freedesktop.DBus.Properties.Get', 'org.kde.StatusNotifierWatcher', 'IsStatusNotifierHostRegistered');
    const leaks = sessionLeaks();
    const problems = [];
    if (!shell.unsafe || shell.x11) problems.push('shell ' + JSON.stringify(shell));
    if (shell.extensions['ubuntu-appindicators@ubuntu.com'] !== 1) problems.push('AppIndicators ' + JSON.stringify(shell.extensions));
    if (!server.includes("'gnome-shell'")) problems.push('notification server ' + server);
    if (!host.includes('true')) problems.push('StatusNotifierWatcher ' + host);
    if (leaks.length) problems.push('started ' + leaks.join(', '));
    if (problems.length) throw new Error(problems.join('; '));
    await settle();
    shellShot('started');
    return version + ', mode ' + shell.mode + ', ' + shell.stage.join('×') + ' virtual monitor, Wayland only, unsafe mode; extensions ' + JSON.stringify(shell.extensions) + '; notification server ' + server + '; watcher host ' + host;
  });

  await step('앱 목록: 셸의 앱 시스템이 desktop 항목을 "Rhythm"과 아이콘으로 알고 검색에 나옴', async () => {
    const app = shellEval('(() => { const app = ' + SHELL_APP + '; if (!app) return null; const info = app.get_app_info(); let file = null;'
      + ' try { file = new imports.gi.St.IconTheme().lookup_by_gicon(app.get_icon(), 64, 0)?.get_filename() ?? null; } catch (error) { file = "lookup failed: " + error; }'
      + ' return { id: app.get_id(), name: app.get_name(), icon: app.get_icon()?.to_string() ?? null, iconFile: file, file: info.get_filename(), shown: info.should_show(), wmClass: info.get_startup_wm_class(),'
      + ' startupNotify: info.get_boolean("StartupNotify"), usesNotifications: info.get_boolean("X-GNOME-UsesNotifications"),'
      + ' search: imports.gi.Shell.AppSystem.search("rhythm").flat(), searchKorean: imports.gi.Shell.AppSystem.search("공지").flat() }; })()');
    const problems = [];
    if (!app) throw new Error('lookup_app(' + SESSION_IDENTIFIER + '.desktop) found nothing');
    if (app.name !== 'Rhythm' || app.icon !== 'rhythm' || !app.shown || app.wmClass !== 'rhythm') problems.push(JSON.stringify(app));
    if (!app.iconFile || !app.iconFile.includes('/icons/hicolor/')) problems.push('icon file ' + app.iconFile);
    if (!app.search.includes(SESSION_IDENTIFIER + '.desktop') || !app.searchKorean.includes(SESSION_IDENTIFIER + '.desktop')) problems.push('search ' + JSON.stringify([app.search, app.searchKorean]));
    if (problems.length) throw new Error(problems.join('; '));
    return app.id + ' from ' + app.file + ': "' + app.name + '", icon ' + app.icon + ' → ' + app.iconFile + ', StartupWMClass ' + app.wmClass + ', StartupNotify ' + app.startupNotify
      + ', X-GNOME-UsesNotifications ' + app.usesNotifications + '; search "rhythm" and "공지" both find it';
  });

  await step('셸에서 실행: 창이 뜨고 그 항목에 묶이며(창 추적기, Wayland app_id) 실행 중으로 보임 → 닫으면 끝남', async () => {
    shellEval('(' + SHELL_APP + '.activate(), true)');
    const state = await waitWindows((value) => value.windows.length === 1 && value.app === 2, 'No window of the shell\'s launch', 25000);
    const [window] = state.windows;
    const launched = environOf(window.pid);
    const problems = [];
    if (window.client !== 0) problems.push('not a Wayland client (' + window.client + ')');
    if (window.wmClass !== 'rhythm' || window.tracked !== SESSION_IDENTIFIER + '.desktop') problems.push('window ' + JSON.stringify(window));
    if (launched.XDG_DATA_HOME !== env.XDG_DATA_HOME) problems.push('launched with another profile');
    await sleep(2500);
    const settled = windows();
    if (!settled.windows[0]?.focus || settled.focusApp !== SESSION_IDENTIFIER + '.desktop') problems.push('focus ' + JSON.stringify(settled));
    shellShot('launched-from-shell');
    windowDo('w.delete(' + TIME + ')');
    await waitGone(window.pid, 15000);
    const after = await waitWindows((value) => value.windows.length === 0 && value.app === 0, 'Still running after its window closed', 10000);
    if (problems.length) throw new Error(problems.join('; '));
    return 'app_id/WM class ' + window.wmClass + ' (Wayland client), tracked to ' + window.tracked + ', state running with focus, pid ' + window.pid + ' on the profile; closed → state ' + after.app + ', process gone';
  });

  await step('첫 실행(WebDriver, 같은 셸) → 계획·알림·백그라운드 → 창을 닫아도 계속 실행 → 알림과 블록 시작 전 알림', async () => {
    await open();
    await click('button', '다음');
    await waitText('main', '사용할 기능 고르기');
    // A switch is disabled while the one before it saves: each is turned on before the next.
    for (const name of ['계획 사용 설정', '캘린더 사용 설정', '알림·백그라운드 사용 설정']) {
      await click('button', name);
      const until = Date.now() + 8000;
      while (!(await switchState(name))?.checked) {
        if (Date.now() > until) throw new Error(name + ' did not turn on');
        await sleep(200);
      }
    }
    await click('button', '다음');
    await waitText('main', '계획에 쓸 시간');
    await click('button', '다음');
    await waitText('main', '백그라운드 실행');
    await click('button', '창을 닫아도 백그라운드에서 실행');
    await waitText('main', '시작 및 종료 설정을 저장했습니다.');
    await click('button', '다음');
    await waitText('main', '새 공지를 운영체제 알림으로 받습니다');
    await waitText('main', '허용됨', 15000);
    await click('button', '알림 활성화');
    await waitText('main', '설정을 저장했습니다.');
    await click('button', '블록 시작 전 알림');
    await waitText('main', '설정을 저장했습니다.');
    await settle();
    await shot('setup-notifications');
    await click('button', '다음');
    await waitText('main', '준비가 끝났습니다');
    await click('button', '시작하기');
    await waitText('body', '오늘 잡힌 블록이 없습니다', 15000);
    const { settings } = await ipc('proactive_snapshot');
    const authorization = await ipc('notification_authorization');
    const capabilities = await ipc('platform_capabilities');
    const status = await ipc('lifecycle_status');
    const state = await waitWindows((value) => value.windows.length === 1, 'No window', 5000);
    appPid = state.windows[0].pid;
    const problems = [];
    if (!settings.notifications_enabled || !settings.block_reminders) problems.push('settings ' + JSON.stringify(settings).slice(0, 200));
    if (authorization !== 'authorized' || !capabilities.notifications.available || capabilities.notifications.reason) problems.push('notifications ' + authorization + ' ' + JSON.stringify(capabilities.notifications));
    if (!capabilities.tray.available || !status.tray_available || !status.close_to_background) problems.push('tray ' + JSON.stringify(capabilities.tray) + ' ' + JSON.stringify(status));
    if (state.windows[0].tracked !== SESSION_IDENTIFIER + '.desktop') problems.push('window ' + JSON.stringify(state.windows[0]));
    if (problems.length) throw new Error(problems.join('; '));
    shellShot('setup-done');
    return 'notification_authorization ' + authorization + ' (gnome-shell answers), tray available (the AppIndicators host), close_to_background on; the driven window is tracked to ' + state.windows[0].tracked;
  });

  await step('계획 세우기 → 첫 블록이 15분쯤 뒤에 시작 → 설정으로', async () => {
    await click('button', '오늘');
    await allDay();
    await hold(Number(option('--lead-minutes', '16')));
    await planFlow({ title: '운영체제 보고서', date: localDay(2), evening: { hour: '6', minute: '00' }, scope: 'small' });
    await confirmCandidate('앞당겨 끝내기');
    await click('button', '닫기', { within: DIALOG });
    await hold(0);
    const today = await ipc('planner_today');
    block = [...today.blocks].sort((a, b) => Date.parse(a.start_at) - Date.parse(b.start_at))[0];
    if (!block) throw new Error('오늘 has no block: ' + JSON.stringify(today).slice(0, 300));
    const lead = Date.parse(block.start_at) - 10 * 60000 - Date.now();
    if (lead < 240000) throw new Error('The first block starts at ' + block.start_at + ': its reminder is due before the tray checks end');
    await notificationsPane();
    return 'first block "' + block.title + '" ' + clock(Date.parse(block.start_at)) + '–' + clock(Date.parse(block.end_at)) + '; its reminder due in ' + Math.round(lead / 1000) + ' s';
  });

  await step('패널의 트레이 아이콘(Ubuntu AppIndicators): 아이콘과 메뉴(Rhythm 열기/Rhythm 종료)', async () => {
    const tray = await waitTray((state) => state?.shown, 'The app has no item on the panel');
    const problems = [];
    if (tray.id !== 'tray-icon tray app rhythm-status' || tray.status !== 'Active') problems.push(JSON.stringify(tray));
    if (!pointerClick(TRAY_INDICATOR)) problems.push('the icon could not be clicked');
    // The extension fills the menu from the app's dbusmenu when it opens.
    const open = await waitTray((state) => state?.open && state.menu.length, 'A click on the icon opened its menu with ' + (trayState()?.items ?? 0) + ' entries and no labels for 15 s', 15000);
    await settle();
    if (open.menu.join('|') !== 'Rhythm 열기|Rhythm 종료') problems.push('menu ' + JSON.stringify(open.menu));
    shellShot('tray-menu');
    shellEval(TRAY_INDICATOR + '.menu.close()');
    if (problems.length) throw new Error(problems.join('; '));
    return 'item ' + tray.id + ' (' + tray.status + ', title "' + tray.title + '", icon ' + (tray.icon ?? '').replace(env.XDG_CACHE_HOME, '<cache>') + '), a click on it opens ' + JSON.stringify(open.menu);
  }, { soft: true });

  // What the shell did instead of bringing the window forward, if it did not.
  const readyNote = () => (sources().find((source) => source.app === SESSION_IDENTIFIER + '.desktop' || source.title === 'Rhythm')?.notifications ?? []).map((n) => n.body).filter((body) => body.includes('준비'));
  await step('창 닫기 → 트레이로 숨음 → 트레이 메뉴의 Rhythm 열기 → 창이 다시 보이고 앞에 옴', async () => {
    windowDo('w.delete(' + TIME + ')');
    await waitWindows((value) => value.windows.length === 0, 'The window stayed after its close', 10000);
    if (!existsSync('/proc/' + appPid)) throw new Error('The app ended instead of hiding');
    await settle();
    shellShot('hidden-in-tray');
    await trayMenu('Rhythm 열기');
    await waitWindows((value) => value.windows.length === 1, 'Rhythm 열기 did not show the window', 10000);
    await sleep(2000);
    const state = windows();
    shellShot('tray-opened-hidden');
    const [window] = state.windows;
    if (!window.focus) throw new Error('The window came back behind, without focus (demands attention ' + window.attention + ', shell notification ' + JSON.stringify(readyNote()) + ')');
    return 'shown with focus on workspace ' + window.workspace;
  }, { soft: true });

  await step('숨은 창 → 셸에서 다시 실행(대시의 Rhythm): 두 번째 실행이 첫 창을 앞으로 데려오고 끝남', async () => {
    if (!windows().windows.length) {
      await trayMenu('Rhythm 열기');
      await waitWindows((value) => value.windows.length === 1, 'No window', 10000);
    }
    windowDo('w.delete(' + TIME + ')');
    await waitWindows((value) => value.windows.length === 0, 'The window stayed after its close', 10000);
    const before = new Set(readdirSync('/proc'));
    // With no window the shell starts the app again, as a click on its dash icon does.
    shellEval('(' + SHELL_APP + '.activate(), true)');
    const state = await waitWindows((value) => value.windows.length === 1, 'The second launch did not bring the window back', 15000);
    await sleep(2000);
    const settled = windows();
    const seconds = [...new Set(readdirSync('/proc'))].filter((pid) => !before.has(pid) && /^\d+$/.test(pid) && environOf(pid).XDG_DATA_HOME === env.XDG_DATA_HOME
      && (readFileSync('/proc/' + pid + '/cmdline', 'utf8').split('\0')[0] || '').endsWith('rhythm'));
    shellShot('second-launch');
    if (state.windows[0].pid !== appPid) throw new Error('Another instance opened a window: ' + JSON.stringify(state.windows));
    if (seconds.length) throw new Error('The second launch is still running: ' + seconds.join(', '));
    if (!settled.windows[0].focus) throw new Error('The first window came back behind, without focus (demands attention ' + settled.windows[0].attention + ', shell notification ' + JSON.stringify(readyNote()) + ')');
    return 'the first instance (pid ' + appPid + ') showed its window with focus; the second launch ended';
  }, { soft: true });

  await step('최소화한 창 → 트레이 메뉴의 Rhythm 열기 → 창이 복원되고 앞에 옴', async () => {
    if (!windows().windows.length) {
      await trayMenu('Rhythm 열기');
      await waitWindows((value) => value.windows.length === 1, 'No window to minimize', 10000);
    }
    windowDo('w.minimize()');
    await waitWindows((value) => value.windows[0]?.minimized, 'The window did not minimize', 5000);
    await trayMenu('Rhythm 열기');
    await sleep(2500);
    const state = windows();
    shellShot('tray-opened-minimized');
    const [window] = state.windows;
    if (window.minimized || !window.focus) throw new Error('minimized ' + window.minimized + ', focus ' + window.focus + ', demands attention ' + window.attention + ', shell notification ' + JSON.stringify(readyNote()));
    return 'restored with focus';
  }, { soft: true });

  await step('창이 숨은 동안 Ubuntu AppIndicators 끄기 → 창이 돌아옴 → 다시 켜기 → 아이템 다시 등록, 트레이 다시 씀', async () => {
    // Back to a plain shown window first, whatever the two checks above left.
    if (windows().windows[0]?.minimized) windowDo('w.unminimize(); w.activate(' + TIME + ')');
    if (!windows().windows.length) {
      await trayMenu('Rhythm 열기');
      await waitWindows((value) => value.windows.length === 1, 'No window', 10000);
    }
    windowDo('w.delete(' + TIME + ')');
    await waitWindows((value) => value.windows.length === 0, 'The window stayed after its close', 10000);
    const started = Date.now();
    shellEval(MAIN + '.extensionManager.disableExtension("ubuntu-appindicators@ubuntu.com")');
    const back = await waitWindows((value) => value.windows.length === 1, 'The hidden window did not come back with the host gone', 30000);
    const returned = Date.now() - started;
    const lost = await waitLifecycle((value) => !value.tray_available, 'lost its tray', 25000);
    await settle();
    shellShot('extension-off');
    shellEval(MAIN + '.extensionManager.enableExtension("ubuntu-appindicators@ubuntu.com")');
    await waitTray((state) => state?.shown, 'The item did not come back on the panel', 30000);
    const regained = await waitLifecycle((value) => value.tray_available, 'got its tray back', 30000);
    const disabled = shellEval('new imports.gi.Gio.Settings({ schema_id: "org.gnome.shell" }).get_strv("disabled-extensions")');
    if (disabled.includes('ubuntu-appindicators@ubuntu.com')) throw new Error('The extension stayed in disabled-extensions');
    return 'window back ' + returned + ' ms after the extension went off (focus ' + back.windows[0].focus + '), tray_available false and close_to_background ' + lost.close_to_background + '; on again: item on the panel, tray_available ' + regained.tray_available;
  }, { soft: true });

  let notification;
  await step('블록 시작 10분 전: 셸의 알림 서버에 하나, 앱 이름·아이콘으로 묶여 배너로 뜸 (창은 최소화)', async () => {
    if (!windows().windows.length) {
      await trayMenu('Rhythm 열기');
      await waitWindows((value) => value.windows.length === 1, 'No window', 10000);
    }
    await notificationsPane();
    windowDo('w.minimize()');
    const start = Date.parse(block.start_at);
    const due = start - 10 * 60000;
    if (ourNotification('곧 시작하는 블록')) throw new Error('A block reminder before it was due');
    notification = await waitNotification('곧 시작하는 블록', start, 'No block reminder in the shell before the block started');
    const arrived = Date.now();
    let banner = false;
    for (let tries = 0; tries < 20 && !banner; tries += 1) { banner = bannerShows('곧 시작하는 블록'); if (!banner) await sleep(150); }
    await sleep(400);
    shellShot('block-banner');
    const problems = [];
    if (notification.source.title !== 'Rhythm' || notification.source.app !== SESSION_IDENTIFIER + '.desktop') problems.push('source ' + JSON.stringify(notification.source));
    if (!notification.body.startsWith(block.title + '\n')) problems.push('body ' + JSON.stringify(notification.body));
    if (!banner) problems.push('no banner');
    if (arrived < due) problems.push('early');
    if (problems.length) throw new Error(problems.join('; '));
    return 'at ' + clock(arrived) + ' (' + Math.round((arrived - due) / 1000) + ' s after start − 10 min): source "' + notification.source.title + '" of ' + notification.source.app + ' (icon ' + notification.source.icon + ', policy ' + notification.source.policy + '), "'
      + notification.title + '" / ' + JSON.stringify(notification.body) + ', banner shown';
  });

  await step('GNOME 설정 › 알림: 알림을 받은 뒤 Rhythm이 셸의 앱 목록(application-children)에 있음', async () => {
    const settings = notificationSettings();
    if (!settings.children.includes(CANONICAL) || settings.applicationId !== SESSION_IDENTIFIER + '.desktop' || !settings.enable) throw new Error(JSON.stringify(settings));
    return 'application-children ' + JSON.stringify(settings.children) + '; ' + CANONICAL + ': application-id ' + settings.applicationId + ', enable ' + settings.enable + ', show-banners ' + settings.banners + '; X-GNOME-UsesNotifications ' + settings.usesNotifications;
  });

  await step('알림 누르기(창이 최소화된 채) → 창이 복원되어 앞에 오고 오늘이 그 블록을 가리킴', async () => {
    const how = await clickShellNotification('곧 시작하는 블록');
    const state = await waitWindows((value) => value.windows[0] && !value.windows[0].minimized && value.windows[0].focus, 'The window did not come forward', 10000).catch((error) => error);
    await waitText('main h1', '오늘', 10000);
    const until = Date.now() + 8000;
    let row;
    while (!(row = await pointedRow(block.id))?.pointed) {
      if (Date.now() > until) throw new Error('The block row is not pointed at: ' + JSON.stringify(row));
      await sleep(200);
    }
    await settle();
    shellShot('block-activated');
    await shot('today-pointed');
    if (state instanceof Error) throw new Error(how + '; 오늘 points at the block, but ' + state.message + '; shell notification ' + JSON.stringify(readyNote()));
    return how + '; window restored with focus; 오늘, row today-block-row-' + block.id + ' pointed' + (row.focused ? ' and focused' : '');
  });

  await step('다른 작업 공간의 창: 할 일 알림을 누르면 창이 보이는 작업 공간에서 앞에 옴', async () => {
    const at = new Date(Math.ceil((Date.now() + 80000) / 60000) * 60000);
    const time = pad(at.getHours()) + ':' + pad(at.getMinutes());
    const day = at.getFullYear() + '-' + pad(at.getMonth() + 1) + '-' + pad(at.getDate());
    await ipc('calendar_create_todo', { todo: { title: '작업 공간 확인', day, time, memo: '', reminder_minutes: 0 } });
    await notificationsPane();
    windowDo('w.change_workspace_by_index(1, false)');
    shellEval('global.workspace_manager.get_workspace_by_index(0).activate(' + TIME + ')');
    const moved = await waitWindows((value) => value.windows[0]?.workspace === 1 && value.active === 0, 'The window did not move to workspace 2', 5000);
    const found = await waitNotification('할 일 알림', at.getTime() + 90000, 'No todo reminder by ' + time);
    await sleep(600);
    shellShot('todo-banner');
    const how = await clickShellNotification('할 일 알림');
    const state = await waitWindows((value) => value.windows[0]?.focus && value.active === value.windows[0].workspace, 'The window did not come forward on its workspace', 10000).catch((error) => error);
    await sleep(1500);
    const heading = await text('main h1');
    shellShot('todo-activated');
    if (state instanceof Error) throw new Error(how + '; ' + state.message);
    return 'todo at ' + time + ', reminder "' + found.title + '" / ' + JSON.stringify(found.body) + '; window on workspace ' + (moved.windows[0].workspace + 1) + ' while 1 was active; ' + how
      + ' → active workspace ' + (state.active + 1) + ' with the window on it (' + (state.windows[0].workspace === moved.windows[0].workspace ? 'the shell switched to its workspace' : 'the shell moved it to the active one') + '), focused; the window shows "' + heading + '"';
  }, { soft: true });

  await step('GNOME 설정(gnome-control-center notifications) 화면에 Rhythm이 있음', async () => {
    const settingsLog = openSync(join(out, 'gnome-control-center.log'), 'w');
    const child = spawn('gnome-control-center', ['notifications'], { env: { ...env, DBUS_SESSION_BUS_ADDRESS: busOf(current), GDK_DEBUG: 'no-portals', GTK_A11Y: 'none' }, detached: true, stdio: ['ignore', settingsLog, settingsLog] });
    gnomeLaunches.push(child);
    const opened = Date.now() + 20000;
    let seen;
    while (!(seen = shellEval('global.get_window_actors().map((a) => a.meta_window).filter((w) => w.get_pid() === ' + child.pid + ').map((w) => w.get_title())'))?.length) {
      if (Date.now() > opened) throw new Error('No GNOME Settings window');
      await sleep(500);
    }
    await sleep(3000);
    shellShot('gnome-settings-notifications');
    try { process.kill(child.pid, 'SIGTERM'); } catch {}
    return 'window ' + JSON.stringify(seen) + ' (see the screenshot)';
  }, { soft: true });

  let exec;
  await step('로그인 시 자동 시작 켜기 → 사설 XDG_CONFIG_HOME/autostart의 항목 → systemd의 XDG autostart 생성기가 만드는 단위', async () => {
    if (!windows().windows.length) {
      await trayMenu('Rhythm 열기');
      await waitWindows((value) => value.windows.length === 1, 'No window', 10000);
    }
    const capabilities = (await ipc('platform_capabilities')).autostart;
    if (!capabilities.available || capabilities.reason) throw new Error('autostart ' + JSON.stringify(capabilities));
    await backgroundPane();
    await click('button', '로그인 시 자동 시작');
    await waitLifecycle((value) => value.autostart_enabled === true, 'read the entry', 5000);
    const written = readFileSync(entryPath, 'utf8');
    exec = /\nExec=(.+)\n/.exec(written)?.[1].split(' ');
    if (!exec || exec[0] !== binary || exec[1] !== '--autostart' || !written.includes('\nTryExec=' + binary + '\n')) throw new Error('The entry: ' + written);
    const enabled = Date.now() + 5000;
    while ((await switchState('로그인 후 창 숨기기'))?.disabled !== false) {
      if (Date.now() > enabled) throw new Error('로그인 후 창 숨기기 stays disabled');
      await sleep(200);
    }
    await click('button', '로그인 후 창 숨기기');
    await waitLifecycle((value) => value.autostart_enabled && value.start_hidden, 'saved 로그인 후 창 숨기기', 5000);
    await settle();
    await shot('settings-autostart-on');
    const units = ['normal', 'early', 'late'].map((name) => join(profile, 'generator', name));
    for (const dir of units) mkdirSync(dir, { recursive: true });
    const generator = '/usr/lib/systemd/user-generators/systemd-xdg-autostart-generator';
    const generated = spawnSync(generator, units, { env: { PATH: env.PATH, HOME: env.HOME, XDG_CONFIG_HOME: env.XDG_CONFIG_HOME, XDG_CONFIG_DIRS: join(profile, 'no-system-autostart'), XDG_CURRENT_DESKTOP: env.XDG_CURRENT_DESKTOP }, encoding: 'utf8' });
    // The generator writes its units into the late folder (systemd.generator(7)).
    const unit = join(units[2], 'app-' + IDENTIFIER + '@autostart.service');
    if (generated.status !== 0 || !existsSync(unit)) throw new Error('The generator made no unit: ' + generated.stderr);
    const execStart = /\nExecStart=(.+)\n/.exec(readFileSync(unit, 'utf8'))?.[1];
    if (execStart !== ':' + exec.join(' ')) throw new Error('ExecStart ' + execStart);
    if (existsSync(realEntry) !== realEntryBefore) throw new Error('The real autostart folder changed');
    return 'entry Exec=' + exec.join(' ') + ', TryExec=' + binary + '; the generator\'s app-' + IDENTIFIER + '@autostart.service ExecStart=' + execStart + '; ' + realEntry + ' untouched';
  });

  await step('자동 시작의 명령(로그인 후 창 숨기기 켬)으로 시작: 창 없이 트레이에만 → 트레이의 Rhythm 열기로 창이 앞에 옴', async () => {
    await trayMenu('Rhythm 종료');
    await waitGone(appPid, 15000);
    await wd('DELETE', '/session/' + session).catch(() => {});
    session = null;
    await waitTray((state) => !state, 'The item stayed on the panel after Rhythm 종료', 10000);
    const logged = openSync(join(out, 'autostart-launch.log'), 'w');
    // The session's environment, as its autostart would start the entry: the private bus included.
    const child = spawn(exec[0], exec.slice(1), { env: { ...env, DBUS_SESSION_BUS_ADDRESS: busOf(current) }, detached: true, stdio: ['ignore', logged, logged] });
    gnomeLaunches.push(child);
    await waitTray((state) => state?.shown, 'The login launch put no item on the panel', 25000);
    for (let waited = 0; waited < 7000; waited += 500) {
      if (windows().windows.length) throw new Error('The login launch showed its window after ' + waited + ' ms');
      await sleep(500);
    }
    shellShot('autostart-hidden');
    await trayMenu('Rhythm 열기');
    await waitWindows((value) => value.windows.length === 1, 'Rhythm 열기 did not show the window', 15000);
    await sleep(2000);
    const state = windows();
    shellShot('autostart-opened');
    await trayMenu('Rhythm 종료');
    await waitGone(child.pid, 15000);
    if (!state.windows[0].focus) throw new Error('Hidden in the tray as it should; Rhythm 열기 showed the window behind, without focus (demands attention ' + state.windows[0].attention + ', shell notification ' + JSON.stringify(readyNote()) + ')');
    return 'started by "' + exec.join(' ') + '": item on the panel, no window for 7 s; Rhythm 열기 showed it with focus; Rhythm 종료 ended it';
  }, { soft: true });

  await step('사설 세션이 사용자의 세션에 닿지 않음: 포털·Xwayland·입력기 데몬 없음, 실제 자동 시작 폴더 그대로, RustDesk 재시작 없음', async () => {
    const leaks = sessionLeaks();
    const restarts = rustdeskRestarts();
    const problems = [];
    if (leaks.length) problems.push('started ' + leaks.join(', '));
    if (existsSync(realEntry) !== realEntryBefore) problems.push('the real autostart folder changed');
    if (restarts.some((restart) => restart.ours)) problems.push('RustDesk restarted with this run\'s session: ' + JSON.stringify(restarts));
    if (problems.length) throw new Error(problems.join('; '));
    return 'tray menus opened blank and opened again: ' + blankMenus + '; no portal, Xwayland or input method daemon of this run; ' + realEntry + ' untouched; RustDesk server restarts since the start: ' + restarts.length + (restarts.length ? ' (' + restarts.map((restart) => restart.at).join(', ') + ', with the user\'s own session)' : '');
  });
}

// ---- Rhythm 계정 (`--scenario account`, PHASE8-PLAN §2.8, task C34) ----

const ACCOUNT_SERVICE = 'io.github.eflat4617.ohmyrhythm.account-key';

// The account server in a folder of the device's throwaway profile, its pepper beside it (outside
// the data directory, as account mode requires), serving on loopback.
async function startAccountServer(device, pepper) {
  serverDir = join(device.profile, 'sync-server');
  const made = serverCommand('init', '--accounts', '--pepper', pepper);
  const serverLog = join(out, 'sync-server.log');
  serverLogHandle = openSync(serverLog, 'w');
  syncServer = spawn(serverBinary, ['serve', '--data-dir', serverDir, '--listen', '127.0.0.1:' + serverPort, '--pepper', pepper], { detached: true, stdio: ['ignore', serverLogHandle, serverLogHandle] });
  for (let tries = 0; ; tries += 1) {
    try { if ((await (await fetch(ORIGIN_A + '/healthz')).json()).status === 'ok') break; } catch { /* not yet */ }
    if (tries > 50) throw new Error('The sync server did not start; see ' + serverLog);
    await sleep(200);
  }
  return made;
}

async function account() {
  const A = devices[0];
  const NAME = 'minji';
  // Made for the run, at least ten characters: never a real password.
  const FIRST = 'first-' + randomBytes(12).toString('base64url');
  const SECOND = 'second-' + randomBytes(12).toString('base64url');
  const pepper = join(A.profile, 'pepper');
  const accountCommand = (...argv) => serverCommand('account', ...argv, '--pepper', pepper);
  const keyring = () => ({ token: secretItems(A, SYNC_SERVICE), key: secretItems(A, ACCOUNT_SERVICE) });
  const value = (selector) => run('const e = document.querySelector(arguments[0]); return e ? e.value : null;', [selector]);
  const seen = {};

  // 로그인 or 초대 코드로 시작: the wait shows while Argon2id runs, then the pane says it went.
  const derive = async (press, done) => {
    const pressed = Date.now();
    await click('button', press, { within: PANE });
    const waited = await find(PANE + ' .device-sync-wait', '비밀번호에서 열쇠를 만드는 중입니다', { exact: false, timeout: 5000 }).then(() => true, () => false);
    await waitText(PANE, done, 90000);
    return (Date.now() - pressed) + ' ms' + (waited ? ', the wait shown' : ', the wait not caught');
  };
  const logIn = async (password) => {
    await fill(await field('비밀번호', PANE), password);
    return derive('로그인', '로그인했습니다.');
  };
  const logOut = async () => {
    await answerConfirm(true);
    const before = await confirmsSeen();
    await click('button', '로그아웃', { within: PANE });
    const asked = await confirmed(before);
    await waitText(PANE, '로그아웃했습니다.', 30000);
    return asked;
  };

  await step('계정 서버: init --accounts → account add → serve (임시 폴더, 루프백)', async () => {
    await startAccountServer(A, pepper);
    const added = accountCommand('add', NAME);
    seen.invite = /[0-9A-Z]{5}-[0-9A-Z]{5}/.exec(added)?.[0];
    if (!seen.invite) throw new Error('No invitation code in: ' + added.replace(/\s+/g, ' '));
    return ORIGIN_A + '; account ' + NAME + ' with an invitation';
  });

  await step('첫 실행 → 계획 켜기', async () => {
    await waitDriver();
    await firstRun();
  });

  await step('설정 › 기기 동기화: 처음 화면이 계정 → 초대 코드로 시작 (Argon2id 동안 기다림 표시)', async () => {
    await syncPane();
    await click('button', '초대 코드로 시작', { within: PANE });
    await waitText(PANE + ' h3', '초대 코드로 시작');
    await fill(await field('아이디', PANE), NAME);
    await fill(await field('초대 코드', PANE), seen.invite);
    await fill(await field('새 비밀번호', PANE), FIRST);
    await fill(await field('새 비밀번호 확인', PANE), FIRST);
    await fill(await field('기기 이름', PANE), '연구실 노트북');
    await settle();
    await shot('account-redeem');
    const took = await derive('초대 코드로 시작', '초대 코드로 계정을 시작했습니다.');
    await settle();
    await shot('account-redeemed');
    const status = await ipc('device_sync_status');
    if (status.state !== 'off' || status.account?.name !== NAME) throw new Error('After the invitation: ' + JSON.stringify({ state: status.state, account: status.account }));
    const items = keyring();
    if (items.token !== 1 || items.key !== 1) throw new Error('Keyring items: ' + JSON.stringify(items));
    if (await value('#device-sync-invite') !== null) throw new Error('The invitation form is still there');
    return 'redeemed in ' + took + '; sync off; the token and the account key in the run\'s keyring (one item each)';
  });

  await step('합치기 → 켜짐, 서버 작업', async () => {
    await merge({ cancelFirst: false });
    await waitText(PANE + ' #device-sync-work', '동작 중', 30000);
    await settle();
    await shot('account-on');
    const listed = accountCommand('list');
    if (!listed.includes(NAME)) throw new Error('account list: ' + listed);
    return 'server work 동작 중; ' + listed.split('\n').find((line) => line.includes(NAME))?.replace(/\s+/g, ' ').trim();
  });

  await step('로그아웃 → 토큰과 계정 열쇠가 키링에서 빠지고 로그인이 아이디와 함께 기다림 (주소 칸 없음)', async () => {
    const asked = await logOut();
    const items = keyring();
    if (items.token !== 0 || items.key !== 0) throw new Error('Keyring items after 로그아웃: ' + JSON.stringify(items));
    const origin = await value('#device-sync-account-origin');
    const name = await value('#device-sync-account-name');
    if (origin !== null || name !== NAME) throw new Error('The login form holds ' + JSON.stringify({ origin, name }));
    if ((await ipc('device_sync_status')).paired) throw new Error('Still paired after 로그아웃');
    await settle();
    await shot('account-logged-out');
    return 'asked: ' + asked.replace(/\s+/g, ' ').slice(0, 60) + '…';
  });

  await step('로그인 → 합치기', async () => {
    const took = await logIn(FIRST);
    await merge({ cancelFirst: false });
    const items = keyring();
    if (items.token !== 1 || items.key !== 1) throw new Error('Keyring items: ' + JSON.stringify(items));
    return 'logged in in ' + took + '; sync on';
  });

  await step('비밀번호 바꾸기: 틀린 지금 비밀번호는 그 칸에, 맞으면 바뀜', async () => {
    await click('button', '비밀번호 바꾸기', { within: PANE });
    await fill(await field('지금 비밀번호', PANE), FIRST + '-wrong');
    await fill(await field('새 비밀번호', PANE), SECOND);
    await fill(await field('새 비밀번호 확인', PANE), SECOND);
    await click('button', '바꾸기', { within: PANE });
    await waitText('#device-sync-current-issue', '지금 비밀번호가 맞지 않습니다.', 90000);
    if (await value('#device-sync-new-password') !== '') throw new Error('The new password stayed in its field');
    await fill(await field('지금 비밀번호', PANE), FIRST);
    await fill(await field('새 비밀번호', PANE), SECOND);
    await fill(await field('새 비밀번호 확인', PANE), SECOND);
    const pressed = Date.now();
    await click('button', '바꾸기', { within: PANE });
    await waitText(PANE, '비밀번호를 바꿨습니다.', 90000);
    const took = Date.now() - pressed;
    await settle();
    await shot('account-password-changed');
    if ((await ipc('device_sync_status')).state !== 'on') throw new Error('Sync left on');
    return 'changed in ' + took + ' ms (two derivations); sync still on';
  });

  await step('로그아웃 → 옛 비밀번호는 거절, 새 비밀번호로 로그인', async () => {
    await logOut();
    await fill(await field('비밀번호', PANE), FIRST);
    await click('button', '로그인', { within: PANE });
    await waitText(PANE + ' .archive-error', '아이디나 비밀번호가 맞지 않습니다.', 90000);
    const took = await logIn(SECOND);
    await settle();
    await shot('account-new-password');
    return 'the old password refused with the one sentence; the new one logged in in ' + took;
  });

  await step('두 비밀번호가 프로필·서버 폴더·서버 기록의 어느 파일에도 없음', async () => {
    const roots = [A.profile, join(out, 'sync-server.log')];
    const holding = filesHolding(FIRST, [A.profile]) + filesHolding(SECOND, [A.profile]);
    const logged = [FIRST, SECOND].map((secret) => (readFileSync(roots[1]).includes(Buffer.from(secret)) ? 1 : 0)).reduce((a, b) => a + b, 0);
    if (holding || logged) throw new Error('Files holding a password: ' + holding + ' in the profile, ' + logged + ' in the server log');
    return 'no file holds either password (the profile with its keyring and the server folder, and the server log)';
  });
}

// ---- 사이버캠퍼스 on the account's server (`--scenario campus`, PHASE8-PLAN §2.2, §2.8, task B35) ----

let eclassServer = null;

// The scripted eClass of the Rust tests (headless/e2e_tests.rs's LoopbackEclass) on a loopback port of
// its own: the ignored test that serves it until killed. The account's core reaches it through the core
// host built with `test-eclass` (`--test-eclass <port>`, added by a wrapper the supervisor runs).
async function startEclass() {
  const handle = openSync(join(out, 'eclass.log'), 'w');
  eclassServer = spawn(eclassBinary, ['headless::e2e_tests::loopback_eclass_for_the_real_app_check', '--exact', '--ignored', '--nocapture', '--test-threads=1'], { detached: true, stdio: ['ignore', 'pipe', handle] });
  let seen = '';
  const eclassPort = await new Promise((done, fail) => {
    const timer = setTimeout(() => fail(new Error('The scripted eClass did not start: ' + seen.slice(0, 300))), 30000);
    eclassServer.stdout.on('data', (chunk) => {
      seen += chunk;
      const match = /eclass (\d+)/.exec(seen);
      if (match) { clearTimeout(timer); done(Number(match[1])); }
    });
    eclassServer.on('exit', (code) => fail(new Error('The scripted eClass exited (' + code + '): ' + seen.slice(0, 300))));
  });
  closeSync(handle);
  return eclassPort;
}

async function campus() {
  const A = devices[0];
  const NAME = 'minji';
  const PASSWORD = 'campus-' + randomBytes(12).toString('base64url');
  const pepper = join(A.profile, 'pepper');
  const accountCommand = (...argv) => serverCommand('account', ...argv, '--pepper', pepper);
  const LOGIN = '[aria-label="사이버캠퍼스 로그인"]';
  const LINE = '#cybercampus-server-line';
  const settingsPane = async (name) => {
    await click('button', '설정');
    await click('button', name, { within: '.settings-nav' });
  };
  const seen = {};

  await step('각본 eClass(루프백) → 계정 서버: init --accounts → account add → serve --core-host (임시 폴더, 루프백)', async () => {
    const eclassPort = await startEclass();
    const wrapper = join(A.profile, 'core-host.sh');
    writeFileSync(wrapper, '#!/bin/sh\nexec \'' + coreHostBinary + '\' --test-eclass ' + eclassPort + ' "$@"\n');
    chmodSync(wrapper, 0o700);
    seen.wrapper = wrapper;
    serverDir = join(A.profile, 'sync-server');
    serverCommand('init', '--accounts', '--pepper', pepper);
    const serverLog = join(out, 'sync-server.log');
    serverLogHandle = openSync(serverLog, 'w');
    syncServer = spawn(serverBinary, ['serve', '--data-dir', serverDir, '--listen', '127.0.0.1:' + serverPort, '--pepper', pepper, '--core-host', wrapper], { detached: true, stdio: ['ignore', serverLogHandle, serverLogHandle] });
    for (let tries = 0; ; tries += 1) {
      try { if ((await (await fetch(ORIGIN_A + '/healthz')).json()).status === 'ok') break; } catch { /* not yet */ }
      if (tries > 50) throw new Error('The sync server did not start; see ' + serverLog);
      await sleep(200);
    }
    const added = accountCommand('add', NAME);
    seen.invite = /[0-9A-Z]{5}-[0-9A-Z]{5}/.exec(added)?.[0];
    if (!seen.invite) throw new Error('No invitation code in: ' + added.replace(/\s+/g, ' '));
    return ORIGIN_A + ' with the core host; the scripted eClass on 127.0.0.1:' + eclassPort;
  });

  await step('첫 실행 → 초대 코드로 시작 → 합치기', async () => {
    await waitDriver();
    await firstRun();
    await syncPane();
    await click('button', '초대 코드로 시작', { within: PANE });
    await fill(await field('아이디', PANE), NAME);
    await fill(await field('초대 코드', PANE), seen.invite);
    await fill(await field('새 비밀번호', PANE), PASSWORD);
    await fill(await field('새 비밀번호 확인', PANE), PASSWORD);
    await fill(await field('기기 이름', PANE), '연구실 노트북');
    await click('button', '초대 코드로 시작', { within: PANE });
    await waitText(PANE, '초대 코드로 계정을 시작했습니다.', 90000);
    await merge({ cancelFirst: false });
    return 'logged in; sync on';
  });

  await step('확장 기능: 사이버캠퍼스 켜기 → 강의 공지 구독 → 지금 동기화', async () => {
    await settingsPane('확장 기능');
    await click('button', '사이버캠퍼스 사용 설정', { within: 'main' });
    await waitFor(async () => (await run('const s = [...document.querySelectorAll("[role=switch]")].find((e) => e.getAttribute("aria-label") === arguments[0]); return s ? s.getAttribute("aria-checked") : null;', ['사이버캠퍼스 사용 설정'])) === 'true', '사이버캠퍼스 on');
    await settingsPane('사이버캠퍼스');
    await click('button', '강의 공지 구독', { exact: false, within: 'main' });
    await waitFor(async () => (await ipc('archive_sources')).some((source) => source.id === 'cybercampus' && source.subscribed), 'subscribed');
    await syncNow();
    return 'on and subscribed; the settings went to the server';
  });

  await step('설정 › 사이버캠퍼스: 학번·비밀번호 → 서버에 맡기기 (확인 창) → 이 기기에는 로그인 없음, eClass에 보내지 않음', async () => {
    await settingsPane('사이버캠퍼스');
    await waitText(LOGIN, '서버에 맡기면', 15000);
    await fill(await find('input', '사이버캠퍼스 아이디(학번)', { within: LOGIN }), '20990001');
    await fill(await find('input', '사이버캠퍼스 비밀번호', { within: LOGIN }), 'right');
    await settle();
    await shot('campus-hand-over');
    await answerConfirm(true);
    const before = await confirmsSeen();
    await click('button', '서버에 맡기기', { within: LOGIN });
    const asked = await confirmed(before);
    await waitText(LINE, '서버가 가져옵니다', 30000);
    const status = await ipc('cybercampus_status');
    if (status.id !== null || status.server?.on_server !== true) throw new Error('cybercampus_status: ' + JSON.stringify(status));
    const items = secretItems(A, CYBERCAMPUS_SERVICE);
    if (items !== 0) throw new Error('Cybercampus login items in the keyring: ' + items);
    await settle();
    await shot('campus-handed-over');
    return 'asked: ' + asked.slice(0, 50) + '…; ' + (await text(LINE)) + '; no login item in the keyring';
  });

  await step('새로고침 → 서버가 가져오는 중 → 서버가 가져옵니다 · 마지막 …', async () => {
    // The core needs the account key, which this device's rounds supply.
    const until = Date.now() + 90000;
    for (;;) {
      const state = (await ipc('cybercampus_server_status')).job?.state;
      if (state === 'idle') break;
      if (Date.now() > until) throw new Error('The core stays ' + state);
      await syncNow();
      await settingsPane('사이버캠퍼스');
      await sleep(2000);
    }
    await click('button', '새로고침', { within: LOGIN });
    const running = await waitText(LINE, '서버가 가져오는 중', 15000).then(() => true, () => false);
    await waitText(LINE, '서버가 가져옵니다 · 마지막', 180000);
    await settle();
    await shot('campus-fetched');
    return (running ? 'the fetch shown running, then ' : '') + (await text(LINE));
  });

  await step('강의 공지와 과제·마감이 이 기기에', async () => {
    const until = Date.now() + 60000;
    let notices = [];
    let tasks = [];
    for (;;) {
      await syncNow();
      notices = (await ipc('archive_query', { query: { source_id: 'cybercampus' } })).items ?? [];
      tasks = await ipc('cybercampus_tasks');
      if (notices.length && tasks.length) break;
      if (Date.now() > until) throw new Error(notices.length + ' course notices and ' + tasks.length + ' tasks came');
      await sleep(2000);
    }
    await click('button', '과제·마감');
    await waitText('main', tasks[0].title, 15000);
    await settle();
    await shot('campus-tasks');
    seen.notice = notices.find((notice) => notice.title === '[중요] 중간고사 범위 안내') ?? notices[0];
    return notices.length + ' course notices (' + notices.map((notice) => notice.title).join(', ') + '), ' + tasks.length + ' tasks';
  });

  await step('공지를 열면 첨부를 서버에서 받아 해시를 맞춤', async () => {
    await click('button', '강의 공지', { exact: false, within: 'ul[aria-labelledby="group-cybercampus"]' });
    await click('button, a, [role=button], article', seen.notice.title, { exact: false, within: 'main' });
    await waitText('.archive-reader', seen.notice.title, 15000);
    await waitText('.reader-resources', '저장 폴더에서 보기', 30000);
    const detail = await ipc('archive_document', { id: seen.notice.id, revisionId: null });
    const files = detail.resources.filter((resource) => resource.kind === 'attachment');
    if (!files.length || files.some((file) => file.status !== 'downloaded' || !/^[0-9a-f]{64}$/.test(file.sha256 ?? ''))) throw new Error('Attachments: ' + JSON.stringify(files.map(({ filename, status, sha256 }) => ({ filename, status, sha256 }))));
    await settle();
    await shot('campus-notice-open');
    return files.map((file) => file.filename + ' ' + file.status + ' ' + file.sha256.slice(0, 12) + '…').join(', ');
  });

  // 빨리 받기 (F2a): Z11 measured 87–97 s on the real server from a restart to the core holding the key,
  // the device's next two-minute round. This device keeps GET /v1/events open, so it hears the core
  // come up waiting and sends the key at once.
  await step('감독자를 다시 띄우면 코어는 열쇠를 기다리고, 이 기기가 몇 초 안에 보냄 (빨리 받기)', async () => {
    const serverLog = join(out, 'sync-server.log');
    const supplied = () => (readFileSync(serverLog, 'utf8').match(/key supplied/g) ?? []).length;
    const before = supplied();
    if ((await ipc('device_sync_status')).account?.server_key !== 'held') throw new Error('The core held no key before the restart');
    // It stops listening before it has drained and its core has stopped: wait for the process itself,
    // which holds the data folder until then.
    const old = syncServer;
    const gone = () => old.exitCode !== null || old.signalCode !== null;
    const exited = gone() ? Promise.resolve() : new Promise((done) => old.once('exit', done));
    try { process.kill(-old.pid, 'SIGTERM'); } catch {}
    await Promise.race([exited, sleep(30000)]);
    if (!gone()) throw new Error('The sync server did not stop');
    const stopped = Date.now();
    serverLogHandle = openSync(serverLog, 'a');
    syncServer = spawn(serverBinary, ['serve', '--data-dir', serverDir, '--listen', '127.0.0.1:' + serverPort, '--pepper', pepper, '--core-host', seen.wrapper], { detached: true, stdio: ['ignore', serverLogHandle, serverLogHandle] });
    for (let tries = 0; ; tries += 1) {
      try { if ((await (await fetch(ORIGIN_A + '/healthz')).json()).status === 'ok') break; } catch { /* not yet */ }
      if (tries > 100) throw new Error('The sync server did not start again; see ' + serverLog);
      await sleep(100);
    }
    const listening = Date.now();
    let waited = false;
    let back = null;
    for (;;) {
      const job = (await ipc('cybercampus_server_status').catch(() => null))?.job;
      if (job?.state === 'waiting_for_key') waited = true;
      if (supplied() > before && job?.state === 'idle') { back = Date.now() - listening; break; }
      if (Date.now() - listening > 60000) throw new Error('The core still waits a minute after the restart: ' + JSON.stringify(job));
      await sleep(250);
    }
    if (back > 20000) throw new Error('The key came back only after ' + back + ' ms');
    await syncPane();
    await waitText(PANE + ' #device-sync-work', '동작 중', 10000);
    return 'down ' + (listening - stopped) + ' ms; the core ' + (waited ? 'waited for the key, then ' : '') + 'held it ' + back + ' ms after the server listened (key supplied once more in the server log); 서버 작업 동작 중';
  });

  await step('서버를 멈추면 새로고침은 가져오지 않고 그렇게 말함', async () => {
    try { process.kill(-syncServer.pid, 'SIGTERM'); } catch {}
    for (let tries = 0; ; tries += 1) {
      try { await fetch(ORIGIN_A + '/healthz'); } catch { break; }
      if (tries > 50) throw new Error('The sync server did not stop');
      await sleep(200);
    }
    await settingsPane('사이버캠퍼스');
    await waitText(LINE, '서버', 15000);
    await click('button', '새로고침', { within: LOGIN });
    await waitText(LOGIN + ' .archive-error', '서버에 닿지 않아 사이버캠퍼스를 새로 가져오지 못했습니다.', 30000);
    await settle();
    await shot('campus-unreachable');
    return await text(LOGIN + ' .archive-error');
  });
}

// ---- The AI 도우미 of a Rhythm 계정 (`--scenario account-ai`, PHASE8-PLAN §2.5, §2.8, task C35) ----

let fakeProvider = null;

// The operator's AI as the core reaches it: an OpenAI-compatible /chat/completions on loopback that answers
// 단계 나누기 with two steps and anything else with one to-do, and logs each request (path, whether it
// carried the key, size) to fake-ai.jsonl. The answers are the Rust tests' (headless/ai_tests.rs).
async function startFakeProvider(key, aiPort) {
  const http = await import('node:http');
  const log = join(out, 'fake-ai.jsonl');
  const completion = (output) => JSON.stringify({ model: 'fake-model', choices: [{ message: { content: JSON.stringify(output) } }], usage: { prompt_tokens: 1000, completion_tokens: 100 } });
  const step = (key, title, kind, dependsOn) => ({ key, title, deliverable: title + ' 결과', doneCriteria: title + ' 끝', kind, estimate: { p50Minutes: 60, p90Minutes: 90 }, dependsOn, splittable: kind === 'work' });
  fakeProvider = http.createServer((request, response) => {
    let body = '';
    request.on('data', (chunk) => { body += chunk; });
    request.on('end', () => {
      const decomposition = body.includes('dependsOn');
      appendFileSync(log, JSON.stringify({ at: new Date().toISOString(), method: request.method, path: request.url, key: request.headers.authorization === 'Bearer ' + key, bytes: body.length, answered: decomposition ? 'decomposition' : 'tasks' }) + '\n');
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(decomposition
        ? completion({ steps: [step('s1', '자료 모으기', 'prep', []), step('s2', '본문 쓰기', 'work', ['s1'])], assumptions: [], questionsRemaining: [] })
        : completion({ items: [{ title: '보고서 내기', dueDate: null, dueTime: null, dateWasGuessed: false, meridiemWasGuessed: false }], leftover: '' }));
    });
  });
  await new Promise((done) => fakeProvider.listen(aiPort, '127.0.0.1', done));
  return log;
}

async function accountAi() {
  const A = devices[0];
  const NAME = 'minji';
  const PASSWORD = 'account-' + randomBytes(12).toString('base64url');
  // A made-up key: never a real one.
  const KEY = 'sk-fake-' + randomBytes(16).toString('hex');
  const aiPort = serverPort + 10;
  const AI_HOST = '127.0.0.1';
  const pepper = join(A.profile, 'pepper');
  const keyFile = join(A.profile, 'ai-key');
  const accountCommand = (...argv) => serverCommand('account', ...argv, '--pepper', pepper);
  const AI = '#assistant-settings';
  const settingsPane = async (name) => {
    await click('button', '설정');
    await click('button', name, { within: '.settings-nav' });
  };
  const opened = join(A.profile, 'opened.txt');
  const seen = {};
  let providerLog = null;

  await step('가짜 AI(루프백) → 계정 서버: init --accounts → account add → serve --core-host --ai-key --ai-address (임시 폴더, 루프백)', async () => {
    providerLog = await startFakeProvider(KEY, aiPort);
    writeFileSync(keyFile, KEY + '\n', { mode: 0o600 });
    serverDir = join(A.profile, 'sync-server');
    serverCommand('init', '--accounts', '--pepper', pepper);
    const serverLog = join(out, 'sync-server.log');
    serverLogHandle = openSync(serverLog, 'w');
    syncServer = spawn(serverBinary, ['serve', '--data-dir', serverDir, '--listen', '127.0.0.1:' + serverPort, '--pepper', pepper, '--core-host', coreHostBinary,
      '--ai-key', keyFile, '--ai-address', 'http://' + AI_HOST + ':' + aiPort + '/v1', '--ai-model', 'fake-model'], { detached: true, stdio: ['ignore', serverLogHandle, serverLogHandle] });
    for (let tries = 0; ; tries += 1) {
      try { if ((await (await fetch(ORIGIN_A + '/healthz')).json()).status === 'ok') break; } catch { /* not yet */ }
      if (tries > 50) throw new Error('The sync server did not start; see ' + serverLog);
      await sleep(200);
    }
    const added = accountCommand('add', NAME);
    seen.invite = /[0-9A-Z]{5}-[0-9A-Z]{5}/.exec(added)?.[0];
    if (!seen.invite) throw new Error('No invitation code in: ' + added.replace(/\s+/g, ' '));
    return ORIGIN_A + ' with the core host and the AI at http://' + AI_HOST + ':' + aiPort + '/v1 (fake-model)';
  });

  await step('첫 실행 → 초대 코드로 시작 → 합치기', async () => {
    await waitDriver();
    await firstRun();
    await syncPane();
    await click('button', '초대 코드로 시작', { within: PANE });
    await fill(await field('아이디', PANE), NAME);
    await fill(await field('초대 코드', PANE), seen.invite);
    await fill(await field('새 비밀번호', PANE), PASSWORD);
    await fill(await field('새 비밀번호 확인', PANE), PASSWORD);
    await fill(await field('기기 이름', PANE), '연구실 노트북');
    await click('button', '초대 코드로 시작', { within: PANE });
    await waitText(PANE, '초대 코드로 계정을 시작했습니다.', 90000);
    await merge({ cancelFirst: false });
    return 'logged in; sync on';
  });

  await step('확장 기능: AI 도우미 켜기 → 설정 › AI 도우미: 서버가 실행합니다', async () => {
    await settingsPane('확장 기능');
    await click('button', 'AI 도우미 사용 설정', { within: 'main' });
    await waitFor(async () => (await run('const s = [...document.querySelectorAll("[role=switch]")].find((e) => e.getAttribute("aria-label") === arguments[0]); return s ? s.getAttribute("aria-checked") : null;', ['AI 도우미 사용 설정'])) === 'true', 'AI 도우미 on');
    // The server's AI is heard of with a round.
    await syncNow();
    await settingsPane('AI 도우미');
    const line = await waitText(AI + ' #assistant-server-detail', '서버의 공용 키로 실행합니다 · 하루 한도 없음 · 모델 fake-model · 받는 곳 ' + AI_HOST, 30000);
    const fields = await run('return [...document.querySelectorAll(arguments[0] + " input")].map((e) => e.id || e.type);', [AI]);
    if (fields.some((id) => ['assistant-base-url', 'assistant-key', 'assistant-daily-budget'].includes(id))) throw new Error('Own-key fields shown: ' + fields.join(', '));
    const providers = await text(AI + ' [aria-label="공급자 고르기"]');
    await settle();
    await shot('account-ai-server');
    return line + ' | providers: ' + providers + ' | inputs: ' + (fields.join(', ') || 'none');
  });

  await step('동의: 받는 곳은 서버 AI의 호스트, 운영자의 공용 키', async () => {
    await click('button', '내용 보고 동의', { within: AI });
    await settle();
    const shown = await text(DIALOG);
    for (const words of [AI_HOST, '계정 서버에 맡기고', '서버 운영자의 공용 키를 서버에서만 씁니다.', '하루 한도 없이']) if (!shown.includes(words)) throw new Error('The dialog lacks "' + words + '": ' + shown.slice(0, 300));
    await shotOf(DIALOG, 'account-ai-consent');
    await click('button', AI_HOST + '에 보내는 것에 동의', { within: DIALOG });
    const state = await waitText(AI + ' #assistant-state-detail', '버튼을 누를 때만 계정 서버가 실행합니다 · 받는 곳 ' + AI_HOST, 15000);
    const status = await ipc('assistant_status');
    if (!status.ready || status.executor !== 'server' || !status.account) throw new Error('Not ready on the server: ' + JSON.stringify({ ready: status.ready, blocked: status.blocked, executor: status.executor }));
    return state;
  });

  await step('계획 세우기 → 단계 나누기를 계정 서버가 실행 → 초안이 옴', async () => {
    await click('button', '할 일');
    await waitText('main h1', '할 일');
    await click('button', '계획 세우기', { within: 'main' });
    await waitText(DIALOG, '무엇을 계획할까요?');
    await type(await field('제목', DIALOG), '기말 보고서');
    await click('button', '다음', { within: DIALOG });
    await waitText(DIALOG, '몇 가지를 알려 주세요');
    const asked = await text(DIALOG + ' .plan-prompt');
    if (asked.includes('일의 크기')) await choose('일의 크기는 어느 정도인가요? 작음, 보통, 큼 중에서 골라 주세요.', 'medium', { within: DIALOG });
    if (asked.includes('지금까지 얼마나')) await choose('지금까지 얼마나 해 두었나요?', '0', { within: DIALOG });
    if (asked.includes('쓸 시간을')) await choose('이 일에 쓸 시간을 이미 정해 두었나요?', 'yes', { within: DIALOG });
    await click('button', '다음', { within: DIALOG });
    const started = Date.now();
    let waited = false;
    for (;;) {
      const now = await text(DIALOG);
      if (now.includes('AI가 단계를 나누고 있습니다')) waited = true;
      if (now.includes('단계를 확인해 주세요')) break;
      if (Date.now() - started > 180000) throw new Error('No draft after 180 s: ' + now.slice(0, 300));
      await sleep(500);
    }
    const took = Date.now() - started;
    await settle();
    await shotOf(DIALOG, 'account-ai-draft');
    const steps = await run('return [...document.querySelectorAll("dialog[open] select[aria-label$=\'단계 종류\']")].map((s) => s.value);');
    const calls = readFileSync(providerLog, 'utf8').trim().split('\n').map((line) => JSON.parse(line));
    const decompositions = calls.filter((call) => call.answered === 'decomposition');
    if (decompositions.length !== 1 || !decompositions[0].key || decompositions[0].path !== '/v1/chat/completions') throw new Error('The provider saw: ' + JSON.stringify(calls));
    await click('button', '닫기', { within: DIALOG }).catch(() => {});
    return (waited ? 'the wait shown, ' : 'no wait screen, ') + Math.round(took / 100) / 10 + ' s; steps ' + steps.join(', ') + '; the provider: ' + calls.length + ' call(s), 1 decomposition with the key, from the core';
  });

  await step('ChatGPT: 계정의 공급자로 → ChatGPT로 계속하기 → 브라우저 대기 화면 → 취소', async () => {
    await settingsPane('AI 도우미');
    await click('button', 'ChatGPT', { within: AI + ' [aria-label="공급자 고르기"]' });
    await waitText(AI + ' .archive-feedback', '이 계정의 모든 기기가 ChatGPT로 AI를 씁니다.', 15000);
    const detail = await waitText(AI + ' #assistant-chatgpt-detail', 'ChatGPT가 연결된 기기가 열려 있을 때 대신 실행합니다.');
    await click('button', 'ChatGPT로 계속하기', { within: AI });
    const waiting = await waitText(AI + ' #assistant-chatgpt-signing', '기본 브라우저에 열린 ChatGPT 로그인 창에서', 15000);
    await waitFor(async () => existsSync(opened), 'the browser opened');
    await settle();
    await shot('account-ai-chatgpt-waiting');
    const url = new URL(readFileSync(opened, 'utf8').trim().split('\n').pop());
    const query = url.searchParams;
    const redirect = new URL(query.get('redirect_uri'));
    const checks = { host: url.host === 'auth.openai.com', client: query.get('client_id') === 'dynamic_agent_client', name: query.get('agent_name_hint') === 'Rhythm',
      loopback: redirect.hostname === '127.0.0.1' && redirect.pathname === '/auth/callback', pkce: query.get('code_challenge_method') === 'S256' };
    if (Object.values(checks).some((ok) => !ok)) throw new Error('The sign-in address: ' + JSON.stringify(checks));
    await click('button', '취소', { within: AI });
    await waitText(AI + ' .archive-feedback', 'ChatGPT 연결을 취소했습니다.', 15000);
    const status = await ipc('assistant_status');
    if (status.chatgpt.connected || status.chatgpt.signing_in || status.provider !== 'chatgpt' || status.executor !== 'chatgpt') throw new Error('After 취소: ' + JSON.stringify(status.chatgpt) + ' ' + status.executor);
    await settle();
    await shot('account-ai-chatgpt-cancelled');
    return detail.slice(0, 60) + ' | ' + waiting.slice(0, 40) + '… | opened ' + url.origin + url.pathname + ' (client dynamic_agent_client, PKCE S256, redirect 127.0.0.1:' + redirect.port + '/auth/callback) | 취소: not connected, the account follows ChatGPT';
  });

  await step('가짜 키가 앱 프로필과 서버 폴더의 어느 파일에도 없음', async () => {
    const roots = ['data', 'config', 'cache'].map((name) => join(A.profile, name)).filter(existsSync);
    const holding = filesHolding(KEY, [...roots, serverDir]);
    const logged = readFileSync(join(out, 'sync-server.log')).includes(Buffer.from(KEY));
    if (holding || logged) throw new Error(holding + ' file(s) of the profile or the server folder hold the key' + (logged ? '; the server log too' : ''));
    return 'only its own file holds it';
  });
}

// ---- 사이버캠퍼스 on the account's real server (\`--scenario campus --server-env\`, task Z11, PHASE8-PLAN §3 M8) ----

// What the live run never writes or shows: the values it reads, then the names of courses, notices, files and tasks
// as it learns them. Steps' words and the results pass through \`shown\`.
const hidden = [];
const learn = (...values) => {
  for (const value of values.flat()) {
    const kept = typeof value === 'string' ? value.trim() : '';
    if (kept.length >= 2 && !hidden.includes(kept)) hidden.push(kept);
  }
};
function shown(text) {
  if (!live || typeof text !== 'string') return text;
  let said = text;
  for (const value of [...hidden].sort((a, b) => b.length - a.length)) said = said.split(value).join('‹가림›');
  return said;
}
// Blurs, for one screenshot, the fields and text holding one of \`hidden\`; UNMASK puts them back.
const MASK = 'const needles = arguments[0]; const hit = (s) => !!s && needles.some((n) => s.includes(n)); const marked = new Set();'
  + 'for (const e of document.querySelectorAll("input, textarea")) if (hit(e.value)) marked.add(e);'
  + 'const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);'
  + 'for (let n = walker.nextNode(); n; n = walker.nextNode()) if (hit(n.nodeValue) && n.parentElement) marked.add(n.parentElement);'
  + 'for (const e of marked) { e.setAttribute("data-run-mask", e.style.filter); e.style.filter = "blur(8px)"; } return marked.size;';
const UNMASK = 'for (const e of document.querySelectorAll("[data-run-mask]")) { e.style.filter = e.getAttribute("data-run-mask"); e.removeAttribute("data-run-mask"); } return true;';

// NAME=value lines of a file (quotes taken off; a password keeps its spaces), the names given only.
function envValues(path, names) {
  const values = {};
  for (const raw of readFileSync(path, 'utf8').split('\n')) {
    const line = raw.replace(/\r$/, '');
    const at = line.indexOf('=');
    if (at < 1) continue;
    const name = line.slice(0, at).trim().replace(/^export\s+/, '');
    if (!names.includes(name)) continue;
    let value = line.slice(at + 1);
    if (!name.includes('PASSWORD')) value = value.trim();
    for (const quote of ['"', "'"]) if (value.length >= 2 && value.startsWith(quote) && value.endsWith(quote)) value = value.slice(1, -1);
    values[name] = value;
  }
  for (const name of names) if (!values[name]) throw new Error(path + ' has no ' + name + '; nothing sent');
  return values;
}

// The account's real server: https:// and --server-env's RHYTHM_SERVER_HOST, which must be the address written in
// the app (device_sync/origin.rs's ACCOUNT_SERVER, DECISIONS U48): the live run gives the app no override.
function liveOrigin() {
  const host = envValues(serverEnv, ['RHYTHM_SERVER_HOST']).RHYTHM_SERVER_HOST.replace(/^https:\/\//, '').replace(/\/+$/, '').toLowerCase();
  if (!/^[a-z0-9.-]+$/.test(host)) throw new Error('RHYTHM_SERVER_HOST is not a host name');
  const written = /const ACCOUNT_SERVER: &str = "([^"]+)";/.exec(readFileSync(join(root, 'src-tauri', 'src', 'device_sync', 'origin.rs'), 'utf8'))?.[1];
  if (!written) throw new Error('No ACCOUNT_SERVER in src-tauri/src/device_sync/origin.rs');
  if ('https://' + host !== written) throw new Error('--server-env names another server than the one written in the app; nothing sent');
  return 'https://' + host;
}

// The invitation file's value of a kind (ACCOUNT, INVITE) under the task's names: RHYTHM_Z12_* (task Z12), else
// RHYTHM_Z11_* (task Z11), with the task's tag for the devices' names.
function inviteValue(kind) {
  const text = readFileSync(inviteEnv, 'utf8');
  for (const tag of ['Z12', 'Z11']) {
    const name = 'RHYTHM_' + tag + '_' + kind;
    if (new RegExp('^(?:export\\s+)?' + name + '=', 'm').test(text)) return { tag, value: envValues(inviteEnv, [name])[name] };
  }
  throw new Error(inviteEnv + ' has no RHYTHM_Z12_' + kind + ' or RHYTHM_Z11_' + kind + '; nothing sent');
}

// A progress line of the server's fetch as its kind: a course's step keeps its n/m only, quoted titles go.
function progressKind(message) {
  const said = String(message ?? '').replace(/\s+/g, ' ').trim();
  const course = /^(.+) 강좌를 확인하고 있습니다\. \((\d+)\/(\d+)\)$/.exec(said);
  if (course) return '강좌 확인 (' + course[2] + '/' + course[3] + ')';
  return shown(said).replace(/‘[^’]*’/g, '‘…’').replace(/'[^']*'/g, "'…'");
}

async function campusLive() {
  const A = devices[0];
  const ORIGIN = liveOrigin();
  const { tag, value: account } = inviteValue('ACCOUNT');
  learn(new URL(ORIGIN).hostname, account);
  // The first run makes the password and redeems the invitation; a later one logs in with the password kept.
  const redeeming = !existsSync(passwordFile);
  let invitation = null;
  if (redeeming) {
    invitation = inviteValue('INVITE').value;
    learn(invitation);
    writeFileSync(passwordFile, randomBytes(18).toString('base64url') + '\n', { mode: 0o600, flag: 'wx' });
  }
  if ((statSync(passwordFile).mode & 0o077) !== 0) throw new Error(passwordFile + ' can be read by others');
  const PASSWORD = readFileSync(passwordFile, 'utf8').trim();
  if (PASSWORD.length < 10) throw new Error(passwordFile + ' holds no password of ten characters');
  learn(PASSWORD);
  const LOGIN = '[aria-label="사이버캠퍼스 로그인"]';
  const LINE = '#cybercampus-server-line';
  const want = (name) => liveSteps.includes(name);
  const seconds = (from) => Number(((Date.now() - from) / 1000).toFixed(1));
  const settingsPane = async (name) => {
    await click('button', '설정');
    await click('button', name, { within: '.settings-nav' });
  };
  const switchOn = (label) => run('const s = [...document.querySelectorAll("[role=switch]")].find((e) => e.getAttribute("aria-label") === arguments[0]); return s ? s.getAttribute("aria-checked") : null;', [label]);
  const coreStatus = () => ipc('cybercampus_server_status');
  const keyring = () => ({ token: secretItems(A, SYNC_SERVICE), key: secretItems(A, ACCOUNT_SERVICE), campus: secretItems(A, CYBERCAMPUS_SERVICE) });
  // The course notices and tasks here, every name learned before anything is said about them.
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
    return { notices: items.length, items, tasks: tasks.length, courses: courses.length };
  };
  // The app's data folder in the profile (where rhythm.sqlite3 is), for a file's local path.
  const dataRoot = () => {
    const base = join(A.profile, 'data');
    const found = readdirSync(base).map((name) => join(base, name)).find((path) => existsSync(join(path, 'rhythm.sqlite3')));
    if (!found) throw new Error('No app data folder in the profile');
    return found;
  };
  const seen = {};

  // One fetch by the server (school requests): once the core holds the key, 새로고침 and the core's state every 2 s
  // until it is done, as kinds and times from the press.
  const serverFetch = async (label) => {
    await settingsPane('사이버캠퍼스');
    const ready = Date.now() + 5 * 60000;
    for (;;) {
      const job = (await coreStatus()).job;
      if (job?.state === 'idle') break;
      if (job?.state === 'rejected' || Date.now() > ready) throw new Error('The core is ' + (job?.state ?? 'unknown') + ': ' + (job?.problem ?? ''));
      await syncNow();
      await settingsPane('사이버캠퍼스');
      await sleep(3000);
    }
    const before = (await coreStatus()).job;
    const pressed = Date.now();
    await click('button', '새로고침', { within: LOGIN });
    const timeline = [];
    let ran = false;
    let job = before;
    for (;;) {
      const status = await coreStatus();
      job = status.job;
      const kind = !status.reachable ? 'unreachable' : job?.state === 'running' ? 'running · ' + progressKind(job.message) : job?.state ?? 'none';
      if (!timeline.length || timeline.at(-1).kind !== kind) {
        timeline.push({ at: seconds(pressed), kind });
        console.log('  ' + label + ' ' + seconds(pressed) + ' s ' + kind);
      }
      if (job?.state === 'running' && !ran) {
        ran = true;
        await settle();
        await shot('live-' + label + '-running');
      }
      if (job && job.state !== 'running' && (ran || job.last_attempt_at !== before?.last_attempt_at)) break;
      if (Date.now() - pressed > 20 * 60000) throw new Error('Still running after 20 minutes: ' + JSON.stringify(timeline));
      await sleep(2000);
    }
    const took = seconds(pressed);
    await settle();
    await shot('live-' + label + '-done');
    if (job.state !== 'idle' || job.last_success_at === before?.last_success_at) throw new Error('The fetch ended ' + job.state + ': ' + (job.problem ?? '') + ' after ' + took + ' s; ' + JSON.stringify(timeline));
    return { took, done: Date.now(), timeline, line: await text(LINE) };
  };

  await step('서버: 공개 HTTPS의 /healthz', async () => {
    const answer = await fetch(ORIGIN + '/healthz', { signal: AbortSignal.timeout(15000) });
    if (answer.status !== 200) throw new Error('/healthz answered ' + answer.status);
    return '/healthz 200' + (answer.headers.get('strict-transport-security') ? ' with HSTS' : '');
  });

  if (want('start')) await step(redeeming ? '첫 실행 → 초대 코드로 시작 (계정 열쇠를 만든다) → 합치기' : '첫 실행 → 로그인 → 합치기', async () => {
    await waitDriver();
    await firstRun();
    await syncPane();
    // The pane opens on the account's login with no address to type and no other way to join (C37, DECISIONS U48).
    const other = await run('return ["device-sync-account-origin", "device-sync-origin", "device-sync-code"].filter((id) => document.getElementById(id))'
      + '.concat([...document.querySelectorAll(arguments[0] + " button")].map((b) => b.textContent.trim()).filter((t) => /짝짓기|내 서버/.test(t)));', [PANE]);
    if (other.length) throw new Error('The pane still offers ' + other.join(', '));
    if (redeeming) await click('button', '초대 코드로 시작', { within: PANE });
    await fill(await field('아이디', PANE), account);
    if (redeeming) {
      await fill(await field('초대 코드', PANE), invitation);
      await fill(await field('새 비밀번호', PANE), PASSWORD);
      await fill(await field('새 비밀번호 확인', PANE), PASSWORD);
    } else await fill(await field('비밀번호', PANE), PASSWORD);
    await fill(await field('기기 이름', PANE), tag + ' 노트북');
    await settle();
    await shot(redeeming ? 'live-redeem' : 'live-login');
    const pressed = Date.now();
    await click('button', redeeming ? '초대 코드로 시작' : '로그인', { within: PANE });
    await waitText(PANE, redeeming ? '초대 코드로 계정을 시작했습니다.' : '로그인했습니다.', 120000);
    const took = seconds(pressed);
    const merging = Date.now();
    await merge({ cancelFirst: false });
    const merged = seconds(merging);
    const status = await ipc('device_sync_status');
    if (status.state !== 'on' || status.account?.name !== account) throw new Error('After 합치기: ' + status.state + ', the account ' + (status.account ? 'another' : 'missing'));
    if (status.origin !== ORIGIN) throw new Error('The app logged in to another server than the one written in it');
    const items = keyring();
    if (items.token !== 1 || items.key !== 1) throw new Error('Keyring items: ' + JSON.stringify(items));
    await waitText(PANE + ' #device-sync-work', '동작 중', 120000);
    await settle();
    await shot('live-on');
    return (redeeming ? 'redeemed' : 'logged in') + ' in ' + took + ' s (Argon2id here, then the server), 합치기 in ' + merged + ' s; no address field, the address written in the app; sync on, 서버 작업 동작 중; the token and the account key in the run\'s keyring';
  });

  // 사이버캠퍼스 is turned on for the school's steps, and for a run that names none of Z12's (Z11's reruns as they were).
  const school = ['hand-over', 'fetch', 'lists', 'classes', 'attachment', 'refresh', 'forget'].some(want)
    || !['second', 'plans', 'ai', 'feed', 'conflicts'].some(want);
  if (want('start') && school) await step('확장 기능: 사이버캠퍼스·AI 분류 켜기 → 강의 공지 구독 → 지금 동기화', async () => {
    await settingsPane('확장 기능');
    for (const label of ['사이버캠퍼스 사용 설정', 'AI 분류 사용 설정']) {
      if (await switchOn(label) !== 'true') await click('button', label, { within: 'main' });
      await waitFor(async () => (await switchOn(label)) === 'true', label);
    }
    await settingsPane('사이버캠퍼스');
    if (!(await ipc('archive_sources')).some((source) => source.id === 'cybercampus' && source.subscribed)) {
      await click('button', '강의 공지 구독', { exact: false, within: 'main' });
      await waitFor(async () => (await ipc('archive_sources')).some((source) => source.id === 'cybercampus' && source.subscribed), 'subscribed');
    }
    await syncNow();
    // The names already here (an account that has fetched before) are blurred in every screenshot from now on.
    await counts();
    return 'on and subscribed; 지금 동기화 went through';
  });

  // Task Z12: a second profile on the same account, its own driver, display, session bus and keyring daemon, on the
  // same origin (each keyring keeps its own token). Its device name, the tag's.
  // Korean only: WebKitWebDriver types capitals in lower case (planFlow types the title).
  const PUSH_PLANS = ['푸시 확인 하나', '푸시 확인 둘'];
  const otherProfile = () => devices.find((device) => device.label === 'b') ?? null;
  if (want('second')) await step('둘째 프로필: 같은 계정에 로그인 → 합치기 → 한 방향 변경이 건너가는 시간 (지금 동기화 없이)', async () => {
    const available = Number(/MemAvailable:\s+(\d+)/.exec(readFileSync('/proc/meminfo', 'utf8'))[1]) / 1024;
    if (available < 2500) throw new Error('Only ' + Math.round(available) + ' MiB available: no second app');
    const B = launch('b', port + 2);
    devices.push(B);
    use(B);
    await waitDriver();
    await firstRun();
    const took = await joinAccount({ name: account, password: PASSWORD, device: tag + ' 노트북 2' });
    const merging = Date.now();
    const { question } = await merge({ cancelFirst: false });
    const merged = seconds(merging);
    const status = await ipc('device_sync_status');
    if (status.state !== 'on' || status.account?.name !== account || status.origin !== ORIGIN) throw new Error('The second profile: ' + status.state + ', the account ' + (status.account?.name === account ? 'the same' : 'another') + ', the origin ' + (status.origin === ORIGIN ? 'the app\'s' : 'another'));
    const items = { a: secretItems(A, SYNC_SERVICE) + '/' + secretItems(A, ACCOUNT_SERVICE), b: secretItems(B, SYNC_SERVICE) + '/' + secretItems(B, ACCOUNT_SERVICE) };
    if (items.a !== '1/1' || items.b !== '1/1') throw new Error('Keyring items (token/key): ' + JSON.stringify(items));
    await waitText(PANE + ' #device-sync-work', '동작 중', 120000);
    // One change each way: from the write on one profile to the task in the other's list, nobody pressing 지금 동기화.
    const cross = async (from, to, title) => {
      use(from);
      const written = Date.now();
      await ipc('planner_create_task', { task: { title } });
      const wrote = Date.now() - written;
      use(to);
      for (;;) {
        if ((await ipc('planner_list_open_tasks')).some((task) => task.title === title)) return { wrote, arrived: seconds(written) };
        if (Date.now() - written > 180000) throw new Error('"' + title + '" did not arrive in 3 minutes');
        await sleep(250);
      }
    };
    seen.crossings = [];
    for (const [from, to, label] of [[A, B, 'A→B'], [B, A, 'B→A'], [A, B, 'A→B']]) {
      const crossed = await cross(from, to, 'Z12 건너가기 ' + label + ' ' + (seen.crossings.length + 1));
      seen.crossings.push(label + ' ' + crossed.arrived + ' s');
      console.log('  crossing ' + label + ' ' + crossed.arrived + ' s');
      await sleep(5000);
    }
    use(A);
    return 'logged in in ' + took + ', 합치기 in ' + merged + ' s (asked "' + shown(question.split('\n\n')[1] ?? question).slice(0, 80) + '"), the same origin, one token and key in each run\'s keyring; '
      + 'a new task in the other\'s list (from the write, no press): ' + seen.crossings.join(', ');
  });

  if (want('plans')) await step('푸시에 쓸 합성 계획 둘 (AI 없이): 오늘은 쉼·내일부터 종일·P90 → 계획 세우기 둘 → 계정의 다시 맞추기 감지 켬', async () => {
    use(A);
    if ((await ipc('assistant_status')).blocked !== 'extension_off') throw new Error('The AI 도우미 is on: 계획 세우기 would call it');
    const { version, ...hours } = await ipc('planner_get_availability');
    hours.time_zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
    hours.rules = [1, 2, 3, 4, 5, 6, 7].map((weekday) => ({ weekday, start_local: '00:00', end_local: '24:00', kind: 'work' }));
    // Blocks reserve P90 (no deadline risk to detect), from tomorrow (today off): they stay ahead for a day.
    hours.prefs = { ...hours.prefs, day_start_local: '00:00', day_end_local: '24:00', max_daily_focus_min: 480, risk_level: 'p90' };
    hours.exceptions = [...hours.exceptions.filter((exception) => exception.date !== localDay(0)), { date: localDay(0), kind: 'off', start_local: '00:00', end_local: '24:00' }]
      .sort((a, b) => a.date.localeCompare(b.date));
    await ipc('planner_put_availability', { availability: hours, expectedVersion: version });
    const made = [];
    for (const [index, title] of PUSH_PLANS.entries()) {
      if ((await ipc('planner_list_goals', { query: { limit: 100 } })).items.some((goal) => goal.title === title)) { made.push(title + ' (there already)'); continue; }
      await planFlow({ title, date: localDay(3 + index), evening: { hour: '6', minute: '00' }, scope: 'small' });
      await confirmCandidate('앞당겨 끝내기');
      await click('button', '닫기', { within: DIALOG });
      made.push(title);
    }
    const goals = (await ipc('planner_list_goals', { query: { limit: 100 } })).items.filter((goal) => PUSH_PLANS.includes(goal.title));
    const ids = new Set(goals.flatMap((goal) => goal.task_ids));
    const blocks = (await ipc('planner_list_blocks', { query: { from: new Date().toISOString(), to: new Date(Date.now() + 7 * 86400000).toISOString(), limit: 500 } })).items
      .filter((block) => ids.has(block.task_id));
    const checks = await ipc('device_sync_server_checks');
    await ipc('device_sync_server_checks_set', { input: { replanDetection: true, overloadCheck: checks.overload_check, serverAlerts: checks.server_alerts } });
    await syncNow();
    const after = await ipc('device_sync_server_checks');
    if (!after.on_server || !after.replan_detection) throw new Error('The account\'s checks: ' + JSON.stringify(after));
    const pending = (await ipc('planner_list_replan_proposals', { query: { state: 'pending', limit: 50 } })).items.length;
    const first = blocks.map((block) => Date.parse(block.start_at)).sort((a, b) => a - b)[0];
    return made.join(', ') + '; ' + blocks.length + ' blocks ahead, the first ' + Math.round((first - Date.now()) / 3600000) + ' h from now; the account\'s 다시 맞추기 감지 on (server alerts '
      + after.server_alerts + '), ' + pending + ' pending proposal(s)';
  });

  if (want('hand-over')) await step('설정 › 사이버캠퍼스: 학번·비밀번호 → 서버에 맡기기 (확인 창) → 이 기기에는 로그인 없음', async () => {
    const login = envValues(loginFile, ['RHYTHM_CYBERCAMPUS_ID', 'RHYTHM_CYBERCAMPUS_PASSWORD']);
    learn(login.RHYTHM_CYBERCAMPUS_ID, login.RHYTHM_CYBERCAMPUS_PASSWORD);
    await settingsPane('사이버캠퍼스');
    await waitText(LOGIN, '서버에 맡기면', 30000);
    await fill(await find('input', '사이버캠퍼스 아이디(학번)', { within: LOGIN }), login.RHYTHM_CYBERCAMPUS_ID);
    await fill(await find('input', '사이버캠퍼스 비밀번호', { within: LOGIN }), login.RHYTHM_CYBERCAMPUS_PASSWORD);
    await answerConfirm(true);
    const before = await confirmsSeen();
    const pressed = Date.now();
    await click('button', '서버에 맡기기', { within: LOGIN });
    const asked = await confirmed(before);
    await waitText(LINE, '서버가 가져옵니다', 60000);
    const took = seconds(pressed);
    const status = await ipc('cybercampus_status');
    if (status.id !== null || status.server?.on_server !== true) throw new Error('cybercampus_status: id ' + (status.id === null ? 'none' : 'kept') + ', on_server ' + status.server?.on_server);
    const items = keyring();
    if (items.campus !== 0) throw new Error('Cybercampus login items in the keyring: ' + items.campus);
    await settle();
    await shot('live-handed-over');
    return 'asked: ' + asked.slice(0, 40) + '…; ' + took + ' s; "' + (await text(LINE)) + '"; no login item in the keyring';
  });

  if (want('fetch')) await step('서버가 가져옴: 새로고침 → 진행 → 끝 (걸린 시간)', async () => {
    seen.first = await serverFetch('first');
    return seen.first.took + ' s: ' + seen.first.timeline.map((entry) => entry.at + ' s ' + entry.kind).join(' → ') + '; then "' + seen.first.line + '"';
  });

  if (want('lists')) await step('과제·강의 공지가 이 기기에 (수)', async () => {
    const from = seen.first?.done ?? Date.now();
    let last = null;
    for (;;) {
      await syncNow();
      const now = await counts();
      if (last && now.notices === last.notices && now.tasks === last.tasks && now.notices + now.tasks > 0) { last = now; break; }
      last = now;
      if (Date.now() - from > 5 * 60000) throw new Error(now.notices + ' course notices and ' + now.tasks + ' tasks after 5 minutes');
      await sleep(5000);
    }
    seen.counts = last;
    await click('button', '과제·마감');
    await sleep(1500);
    await shot('live-tasks');
    seen.sidebar = await text('.sync-line');
    return last.notices + ' course notices, ' + last.tasks + ' tasks, ' + last.courses + ' courses here ' + seconds(from) + ' s after the fetch ended; the sidebar line says "' + seen.sidebar + '"';
  });

  if (want('classes')) await step('강의 공지의 분류가 뒤따라 옴 (서버의 실제 모델)', async () => {
    const from = seen.first?.done ?? Date.now();
    const ids = (seen.counts ?? await counts()).items.map((item) => item.id);
    if (!ids.length) throw new Error('No course notice here');
    const timeline = [];
    let classes = [];
    for (;;) {
      await syncNow();
      classes = [];
      for (let index = 0; index < ids.length; index += 200) classes.push(...await ipc('ai_classifications', { documentIds: ids.slice(index, index + 200) }));
      if (!timeline.length || timeline.at(-1).classified !== classes.length) {
        timeline.push({ at: seconds(from), classified: classes.length });
        console.log('  classes ' + seconds(from) + ' s: ' + classes.length + '/' + ids.length);
      }
      if (classes.length >= ids.length || Date.now() - from > 30 * 60000) break;
      await sleep(15000);
    }
    const categories = {};
    for (const row of classes) categories[row.category] = (categories[row.category] ?? 0) + 1;
    const low = classes.filter((row) => row.low_confidence).length;
    await click('button', '강의 공지', { exact: false, within: 'ul[aria-labelledby="group-cybercampus"]' });
    await sleep(2500);
    const tags = await run('return document.querySelectorAll("main .ai-tag").length;');
    const chips = await run('return document.querySelectorAll(".ai-category-chips button").length;');
    await shot('live-classes');
    seen.classes = { classified: classes.length, of: ids.length, categories, low };
    if (classes.length < ids.length) throw new Error(classes.length + '/' + ids.length + ' classified in 30 minutes: ' + JSON.stringify(timeline));
    return classes.length + '/' + ids.length + ' classified by ' + timeline.at(-1).at + ' s after the fetch ended (' + timeline.map((entry) => entry.at + ' s ' + entry.classified).join(', ') + '); ' + JSON.stringify(categories) + ', low confidence ' + low + '; the list shows ' + tags + ' class tags and ' + chips + ' AI 분류 chips';
  });

  if (want('attachment')) await step('첨부 하나 열기: 서버에서 받아 해시가 맞음', async () => {
    // A notice of the list's first page whose file waits on the server (pending, with the server's hash).
    let chosen = null;
    for (const item of (await ipc('archive_query', { query: { source_id: 'cybercampus', limit: 30 } })).items) {
      const detail = await ipc('archive_document', { id: item.id, revisionId: null });
      const waiting = detail.resources.find((resource) => resource.kind === 'attachment' && resource.status !== 'downloaded' && /^[0-9a-f]{64}$/.test(resource.sha256 ?? '') && (resource.bytes ?? 0) < 20 * 1024 * 1024);
      learn(item.title, detail.resources.map((resource) => resource.filename));
      if (waiting) { chosen = { item, file: waiting, files: detail.resources.filter((resource) => resource.kind === 'attachment').length }; break; }
    }
    if (!chosen) throw new Error('No notice on the first page has a file waiting on the server');
    await click('button', '강의 공지', { exact: false, within: 'ul[aria-labelledby="group-cybercampus"]' });
    const pressed = Date.now();
    await click('button, a, [role=button], article', chosen.item.title, { exact: false, within: 'main' });
    const until = Date.now() + 120000;
    let got = null;
    for (;;) {
      got = (await ipc('archive_document', { id: chosen.item.id, revisionId: null })).resources.find((resource) => resource.id === chosen.file.id);
      if (got?.status === 'downloaded' || got?.status === 'failed' || Date.now() > until) break;
      await sleep(1000);
    }
    const took = seconds(pressed);
    if (got?.status !== 'downloaded') throw new Error('The file is ' + got?.status + ' after ' + took + ' s: ' + (got?.error ?? ''));
    const bytes = readFileSync(join(dataRoot(), got.local_path));
    const hash = createHash('sha256').update(bytes).digest('hex');
    if (hash !== chosen.file.sha256 || got.sha256 !== chosen.file.sha256) throw new Error('The file\'s hash differs from the record\'s');
    await settle();
    await shot('live-attachment');
    return (got.mime ?? 'no type') + ', ' + bytes.length + ' B (one of ' + chosen.files + ' in its notice) from the server in ' + took + ' s; the file\'s SHA-256 here is the record\'s';
  });

  // Z11's restart reads the core through the 사이버캠퍼스 pane, which says something only while the account's eClass
  // login is on the server; without one (Z12) the 기기 동기화 pane stays open below.
  const campusOnServer = want('restart') && (await coreStatus().catch(() => null))?.on_server === true;
  if (want('restart') && campusOnServer) await step('서버 다시 시작 → 열쇠를 기다리는 중 → 이 기기가 열쇠를 보냄', async () => {
    await settingsPane('사이버캠퍼스');
    const asked = Date.now();
    writeFileSync(join(out, 'restart-wanted'), new Date(asked).toISOString() + '\n');
    console.log('RESTART-WANTED ' + new Date(asked).toISOString());
    const timeline = [];
    const last = {};
    const note = (channel, value) => {
      if (last[channel] === value) return;
      last[channel] = value;
      timeline.push({ at: seconds(asked), [channel]: value });
      console.log('  restart ' + seconds(asked) + ' s ' + channel + ' ' + value);
    };
    let restarted = false;
    let looked = 0;
    for (;;) {
      let health;
      try {
        const answer = await fetch(ORIGIN + '/healthz', { signal: AbortSignal.timeout(3000) });
        health = answer.status === 200 ? 'up' : 'http ' + answer.status;
      } catch { health = 'unreachable'; }
      note('server', health);
      if (health !== 'up') restarted = true;
      if (health === 'up' && (restarted || Date.now() - looked > 5000)) {
        looked = Date.now();
        const status = await coreStatus().catch(() => null);
        const state = !status ? 'error' : !status.reachable ? 'unreachable' : status.job?.state ?? 'none';
        note('core', state);
        const device = await ipc('device_sync_status');
        note('device', (device.account?.server_key ?? 'unknown') + (device.offline ? ', offline' : '') + (device.problem ? ', ' + device.problem : ''));
        if (state === 'waiting_for_key') {
          if (!restarted) restarted = true;
          if (!seen.waiting) {
            seen.waiting = seconds(asked);
            // What the screens say meanwhile: 서버 작업 (the device's status, from its last round) and the
            // 사이버캠퍼스 pane, opened afresh so that it asks the core at once (it asks every 30 s while idle).
            await syncPane();
            await settle();
            seen.waitingWork = await text(PANE + ' #device-sync-work').catch(() => '');
            await shot('live-waiting-for-key-sync');
            await settingsPane('사이버캠퍼스');
            const shownBy = Date.now() + 40000;
            for (;;) {
              seen.waitingLine = await text(LINE);
              if ((seen.waitingLine && !seen.waitingLine.startsWith('서버가 가져옵니다')) || Date.now() > shownBy) break;
              await sleep(500);
            }
            seen.waitingShown = seconds(asked);
            await settle();
            await shot('live-waiting-for-key-campus');
          }
        }
        if (restarted && state === 'idle') break;
      }
      if (Date.now() - asked > 60 * 60000) throw new Error('No restart and key in an hour: ' + JSON.stringify(timeline));
      await sleep(restarted ? 2000 : 1000);
    }
    rmSync(join(out, 'restart-wanted'), { force: true });
    seen.restart = timeline;
    await settle();
    await shot('live-key-back');
    return timeline.map((entry) => entry.at + ' s ' + Object.entries(entry).filter(([name]) => name !== 'at').map(([name, value]) => name + ' ' + value).join('')).join(' → ')
      + (seen.waiting ? '; while it waited, 서버 작업 said "' + seen.waitingWork + '" and the 사이버캠퍼스 pane, opened at ' + seen.waitingShown + ' s, "' + seen.waitingLine + '"' : '; the core was never seen waiting for the key');
  });

  // Z12: the restart with no eClass login on the server. Each second, whether the server answers, and on every profile
  // the device's `account.server_key` (what its runner heard: F2a's listener hears `/v1/events` drop, asks
  // `/v1/status` and sends the key) and the 서버 작업 line of its open 기기 동기화 pane. The restart is seen as the
  // server down, the key needed or the line changed; a person may also write <out>/restart-done once it happened.
  if (want('restart') && !campusOnServer) await step('서버 다시 시작 → 열쇠가 돌아오는 시간 → 서버 작업 줄 (기기마다)', async () => {
    const watched = devices.filter((device) => device === A || device.label === 'b');
    for (const device of watched) { use(device); await syncPane(); }
    use(A);
    // Steady first: every profile hears the key held and says 동작 중, so what changes below is the restart's.
    await waitFor(async () => {
      let steady = true;
      for (const device of watched) {
        use(device);
        const status = await ipc('device_sync_status');
        const work = (await text(PANE + ' #device-sync-work').catch(() => '')).replace(/\s+/g, ' ').trim();
        if (status.account?.server_key !== 'held' || work !== '동작 중') steady = false;
      }
      use(A);
      return steady;
    }, 'every profile steady (key held, 서버 작업 동작 중) before the restart', 180000);
    const asked = Date.now();
    const done = join(out, 'restart-done');
    rmSync(done, { force: true });
    writeFileSync(join(out, 'restart-wanted'), new Date(asked).toISOString() + '\n');
    console.log('RESTART-WANTED ' + new Date(asked).toISOString());
    const timeline = [];
    const last = {};
    const note = (channel, value) => {
      if (last[channel] === value) return;
      const first = !(channel in last);
      last[channel] = value;
      timeline.push({ at: seconds(asked), [channel]: value });
      if (!first) console.log('  restart ' + seconds(asked) + ' s ' + channel + ' ' + value);
    };
    let restarted = null;
    let doneAt = null;
    for (;;) {
      let health;
      try {
        const answer = await fetch(ORIGIN + '/healthz', { signal: AbortSignal.timeout(3000) });
        health = answer.status === 200 ? 'up' : 'http ' + answer.status;
      } catch { health = 'unreachable'; }
      note('server', health);
      if (health !== 'up') restarted ??= seconds(asked);
      const held = [];
      for (const device of watched) {
        use(device);
        const name = device === A ? 'A' : 'B';
        const status = await ipc('device_sync_status');
        const key = status.account?.server_key ?? 'unknown';
        note(name + ' key', key + (status.offline ? ', offline' : '') + (status.problem ? ', ' + status.problem : ''));
        const work = (await text(PANE + ' #device-sync-work').catch(() => '')).replace(/\s+/g, ' ').trim();
        note(name + ' 서버 작업', work);
        if (key !== 'held' || (work && work !== '동작 중')) restarted ??= seconds(asked);
        held.push(key === 'held' && !status.offline);
      }
      use(A);
      if (existsSync(done)) doneAt ??= Date.now();
      // Over once the restart was seen (or said done) and every profile hears the key held again, 20 s on.
      if ((restarted !== null || doneAt) && health === 'up' && held.every(Boolean)) {
        seen.keyBack ??= Date.now();
        if (Date.now() - seen.keyBack > 20000) break;
      } else seen.keyBack = null;
      if (Date.now() - asked > 60 * 60000) throw new Error('No restart and key in an hour: ' + JSON.stringify(timeline));
      await sleep(1000);
    }
    rmSync(join(out, 'restart-wanted'), { force: true });
    rmSync(done, { force: true });
    seen.restart = timeline;
    const core = await coreStatus().catch(() => null);
    await settle();
    await shot('live-key-back');
    return timeline.map((entry) => entry.at + ' s ' + Object.entries(entry).filter(([name]) => name !== 'at').map(([name, value]) => name + ' ' + value).join('')).join(' → ')
      + '; the restart first seen at ' + (restarted ?? 'never') + ' s; the core\'s 사이버캠퍼스 job ' + (core?.job?.state ?? 'unknown') + ' (no eClass login on the server)';
  });

  if (want('refresh')) await step('새로고침이 다시 됨 (열쇠를 받은 코어)', async () => {
    const again = await serverFetch('again');
    await syncNow();
    const now = await counts();
    return again.took + ' s: ' + again.timeline.map((entry) => entry.at + ' s ' + entry.kind).join(' → ') + '; then ' + now.notices + ' course notices, ' + now.tasks + ' tasks here' + (seen.counts ? ' (before: ' + seen.counts.notices + ', ' + seen.counts.tasks + ')' : '');
  });

  // Task Z12: the server's shared AI key, one real call each for 말로 적기 and 단계 나누기 (synthetic words), never retried.
  const AI = '#assistant-settings';
  const spendNow = async () => (await ipc('assistant_spend')).day_usd;
  if (want('ai')) await step('AI 도우미 켜기 → 설정 › AI 도우미: 서버가 실행합니다 → 동의 (받는 곳은 서버 AI의 호스트)', async () => {
    use(A);
    await settingsPane('확장 기능');
    if (await switchOn('AI 도우미 사용 설정') !== 'true') await click('button', 'AI 도우미 사용 설정', { within: 'main' });
    await waitFor(async () => (await switchOn('AI 도우미 사용 설정')) === 'true', 'AI 도우미 on');
    await syncNow();
    await settingsPane('AI 도우미');
    const line = await waitText(AI + ' #assistant-server-detail', '서버의 공용 키로 실행합니다', 30000);
    const fields = await run('return [...document.querySelectorAll(arguments[0] + " input")].map((e) => e.id || e.type);', [AI]);
    if (fields.some((id) => ['assistant-base-url', 'assistant-key', 'assistant-daily-budget'].includes(id))) throw new Error('Own-key fields shown: ' + fields.join(', '));
    const before = await ipc('assistant_status');
    const host = before.server?.host;
    if (!host) throw new Error('The server\'s AI is not heard: ' + (before.blocked ?? 'no reason'));
    if (!before.ready) {
      await click('button', '내용 보고 동의', { within: AI });
      await settle();
      const said = await text(DIALOG);
      for (const words of [host, '계정 서버에 맡기고', '서버 운영자의 공용 키를 서버에서만 씁니다.', '하루 한도 없이']) if (!said.includes(words)) throw new Error('The dialog lacks "' + words + '"');
      await click('button', host + '에 보내는 것에 동의', { within: DIALOG });
    }
    const state = await waitText(AI + ' #assistant-state-detail', '버튼을 누를 때만 계정 서버가 실행합니다', 15000);
    const status = await ipc('assistant_status');
    if (!status.ready || status.executor !== 'server' || !status.account) throw new Error('Not ready on the server: ' + JSON.stringify({ ready: status.ready, blocked: status.blocked, executor: status.executor }));
    seen.aiModel = status.server?.model;
    seen.spend = await spendNow();
    await settle();
    await shot('live-ai-server');
    return line + ' | ' + state + ' | model ' + status.server?.model + ', today so far $' + seen.spend;
  });

  if (want('ai')) await step('할 일 › 말로 적기 한 번 (서버의 공용 키, 실제 호출 하나): 초안이 오는 시간·지출·실패면 그 분류', async () => {
    await click('button', '할 일');
    await waitText('main h1', '할 일');
    await click('button', '말로 적기', { within: 'main' });
    await fill(await field('할 일 메모', 'main'), '다음 주 화요일까지 실험 보고서 초안 쓰기, 금요일 오후 2시 조별 회의 자료 준비');
    const help = await text('main .capture-help').catch(() => '');
    const pressed = Date.now();
    await click('button', '읽기', { within: 'main' });
    let outcome = null;
    for (;;) {
      const now = await text('main .capture');
      if (now.includes('읽은 할 일')) { outcome = 'read'; break; }
      const failed = await text('main .capture .archive-error').catch(() => '');
      if (failed) { outcome = 'refused: ' + failed; break; }
      if (Date.now() - pressed > 240000) { outcome = 'nothing after 240 s'; break; }
      await sleep(250);
    }
    const took = seconds(pressed);
    await settle();
    await shotOf('main .capture', 'live-ai-capture');
    const drafts = await run('return [...document.querySelectorAll("main .capture .capture-draft")].map((li) => ((li.querySelector(".capture-when") || {}).textContent || "").trim());');
    await click('button', '닫기', { within: 'main .capture-head' }).catch(() => {});
    await syncNow();
    const spent = await spendNow();
    seen.captureSpend = Number((spent - seen.spend).toFixed(6));
    seen.spend = spent;
    if (outcome !== 'read') throw new Error(outcome + ' after ' + took + ' s (blocked: ' + ((await ipc('assistant_status')).blocked ?? 'none') + ')');
    return 'read in ' + took + ' s; ' + drafts.length + ' drafts (' + drafts.join(' | ') + '); spend +$' + seen.captureSpend + ' after a round; the help said "' + help.slice(0, 80) + '"';
  });

  if (want('ai')) await step('계획 세우기의 단계 나누기 한 번 (실제 호출 하나): 초안이 오는 시간·지출', async () => {
    await click('button', '할 일');
    await waitText('main h1', '할 일');
    await click('button', '계획 세우기', { within: 'main' });
    await waitText(DIALOG, '무엇을 계획할까요?');
    await type(await field('제목', DIALOG), '실험 보고서 쓰기');
    await click('button', '다음', { within: DIALOG });
    await waitText(DIALOG, '몇 가지를 알려 주세요');
    const asked = await text(DIALOG + ' .plan-prompt');
    if (asked.includes('일의 크기')) await choose('일의 크기는 어느 정도인가요? 작음, 보통, 큼 중에서 골라 주세요.', 'medium', { within: DIALOG });
    if (asked.includes('지금까지 얼마나')) await choose('지금까지 얼마나 해 두었나요?', '0', { within: DIALOG });
    if (asked.includes('쓸 시간을')) await choose('이 일에 쓸 시간을 이미 정해 두었나요?', 'yes', { within: DIALOG });
    const pressed = Date.now();
    await click('button', '다음', { within: DIALOG });
    let waited = false;
    let outcome = null;
    for (;;) {
      const now = await text(DIALOG);
      if (now.includes('AI가 단계를 나누고 있습니다')) waited = true;
      if (now.includes('단계를 확인해 주세요')) { outcome = /직접 쓰기로 바꿨습니다|AI 없이/.test(now) ? 'manual: ' + (/[^.]*AI[^.]*\./.exec(now)?.[0] ?? '') : 'draft'; break; }
      if (Date.now() - pressed > 300000) { outcome = 'nothing after 300 s'; break; }
      await sleep(250);
    }
    const took = seconds(pressed);
    await settle();
    await shotOf(DIALOG, 'live-ai-draft');
    const said = await text(DIALOG);
    const origin = (await run('return (document.querySelector("dialog[open] .plan-origin") || {}).textContent || "";')).replace(/\s+/g, ' ').trim();
    const kinds = await run('return [...document.querySelectorAll("dialog[open] select[aria-label$=\'단계 종류\']")].map((s) => s.value);');
    console.log('  단계 나누기: ' + outcome + ' in ' + took + ' s');
    // 닫기 before approval asks first (그만두기), then cancels the session: wait for the dialog to go.
    await answerConfirm(true);
    const confirms = await confirmsSeen();
    await click('button', '닫기', { within: DIALOG });
    await confirmed(confirms);
    await waitFor(async () => !(await run('return !!document.querySelector("dialog[open]");')), 'the plan dialog closed', 30000);
    await syncNow();
    const spent = await spendNow();
    seen.stepSpend = Number((spent - seen.spend).toFixed(6));
    seen.spend = spent;
    if (outcome !== 'draft') throw new Error(outcome + ' after ' + took + ' s; ' + said.replace(/\s+/g, ' ').slice(0, 200));
    return (waited ? 'the wait shown, ' : 'no wait screen, ') + 'the draft in ' + took + ' s (' + origin.slice(0, 60) + '); steps ' + kinds.join(', ') + '; spend +$' + seen.stepSpend + ', today $' + spent + ' (model ' + seen.aiModel + ')';
  });

  // Task Z12: the server pushes the shared feed's new notices too (E1's `feed_alerts`): the status and the words.
  if (want('feed')) await step('서버가 피드 알림을 함 (feed_alerts): 상태와 설정 › 알림·백그라운드의 문장', async () => {
    use(A);
    await syncNow();
    const checks = await ipc('device_sync_server_checks');
    await settingsPane('확장 기능');
    if (await switchOn('알림·백그라운드 사용 설정') !== 'true') await click('button', '알림·백그라운드 사용 설정', { within: 'main' });
    await waitFor(async () => (await switchOn('알림·백그라운드 사용 설정')) === 'true', '알림·백그라운드 on');
    await settingsPane('알림·백그라운드');
    await click('button', '서버 알림 설명', { within: 'main' });
    await sleep(700);
    const hint = (await run('const p = [...document.querySelectorAll("[popover]")].find((e) => e.matches(":popover-open")); return p ? p.textContent : "";')).replace(/\s+/g, ' ').trim();
    await shot('live-feed-hint');
    await run('const p = [...document.querySelectorAll("[popover]")].find((e) => e.matches(":popover-open")); if (p) p.hidePopover(); return true;');
    if (!checks.feed_alerts) throw new Error('feed_alerts is false: ' + JSON.stringify(checks));
    if (!hint.includes('학교 게시판의 새 공지')) throw new Error('The 서버 알림 hint does not name the feed: "' + hint.slice(0, 160) + '"');
    const spend = await ipc('assistant_spend');
    return 'device_sync_server_checks: ' + JSON.stringify(checks) + '; the 서버 알림 hint: "' + hint.slice(0, 200) + '"; the account\'s AI spend today $' + spend.day_usd + ', this month $' + spend.month_usd;
  });

  // Task Z12, beside the phone (android-app-check.mjs --part account --account-steps pushes, the same --rendezvous):
  // for each push the phone says it is ready (behind, then with no process), this profile lays an appointment over a
  // block ahead of one of PUSH_PLANS, syncs, and follows the server's detection to the proposal it made (D27, B38).
  if (want('conflicts')) {
    const turns = rendezvous(rendezvousDir, 'desktop', 'phone');
    const goalTasks = async (title) => {
      const goal = (await ipc('planner_list_goals', { query: { limit: 100 } })).items.find((item) => item.title === title);
      if (!goal) throw new Error('No goal "' + title + '": run the plans step first');
      return new Set(goal.task_ids);
    };
    const pushed = async (n) => {
      use(A);
      const phone = await turns.wait('push-ready-' + n, { timeout: 90 * 60000 });
      const ids = await goalTasks(PUSH_PLANS[n - 1]);
      const ahead = Date.now() + 15 * 60000;
      const blocks = (await ipc('planner_list_blocks', { query: { from: new Date(ahead).toISOString(), to: new Date(Date.now() + 7 * 86400000).toISOString(), limit: 500 } })).items
        .filter((block) => ids.has(block.task_id) && block.status === 'planned' && Date.parse(block.start_at) > ahead)
        .sort((a, b) => Date.parse(a.start_at) - Date.parse(b.start_at));
      if (!blocks.length) throw new Error('"' + PUSH_PLANS[n - 1] + '" has no block 15 minutes ahead');
      const before = new Set((await ipc('planner_list_replan_proposals', { query: { limit: 50 } })).items.map((item) => item.id));
      const block = blocks[0];
      await ipc('planner_create_commitment', { commitment: { title: '약속 ' + n, start_at: block.start_at, end_at: block.end_at, time_zone: Intl.DateTimeFormat().resolvedOptions().timeZone } });
      const made = Date.now();
      await syncNow();
      const synced = seconds(made);
      turns.signal('conflict-' + n, { at: new Date(made).toISOString() });
      for (;;) {
        const found = (await ipc('planner_list_replan_proposals', { query: { limit: 50 } })).items
          .find((item) => !before.has(item.id) && item.trigger.affected_task_ids.some((id) => ids.has(id)));
        if (found) {
          turns.signal('proposal-' + n, { id: found.id, at: new Date().toISOString() });
          return 'the phone ready (' + phone.state + '); an appointment over the block ' + Math.round((Date.parse(block.start_at) - made) / 60000) + ' min ahead, on the server ' + synced + ' s later; '
            + 'the proposal (' + found.trigger.kind + ', ' + found.trigger.reason + ', ' + found.state + ') here ' + seconds(made) + ' s after the appointment';
        }
        if (Date.now() - made > 15 * 60000) throw new Error('No proposal for "' + PUSH_PLANS[n - 1] + '" in 15 minutes');
        await sleep(10000);
        await syncNow();
      }
    };
    // Before the pushes: a proposal still pending for one of PUSH_PLANS is approved (its blocks move off the earlier
    // appointment, so a new one can be detected), and detection's daily cap (two proposals, D34; counted in the day of
    // the availability's zone, PolicyWindow) must leave two. A run after one that used them moves this account's
    // synthetic hours (all day, so nothing else moves) to a zone whose day began after the newest proposal.
    const ZONES = ['Asia/Seoul', 'Asia/Shanghai', 'Asia/Bangkok', 'Asia/Dhaka', 'Asia/Karachi', 'Asia/Dubai', 'Europe/Moscow', 'Africa/Cairo', 'Africa/Lagos', 'UTC',
      'Atlantic/Azores', 'America/Sao_Paulo', 'America/Halifax', 'America/New_York', 'America/Chicago', 'America/Denver', 'America/Los_Angeles', 'Pacific/Honolulu'];
    const midnight = (zone, at) => {
      const part = Object.fromEntries(new Intl.DateTimeFormat('en-US', { timeZone: zone, hourCycle: 'h23', hour: 'numeric', minute: 'numeric', second: 'numeric' })
        .formatToParts(new Date(at)).map((entry) => [entry.type, entry.value]));
      return at - ((Number(part.hour) * 60 + Number(part.minute)) * 60 + Number(part.second)) * 1000 - (at % 1000);
    };
    // A fresh profile on an account that follows the notices takes the public feed's first download first (E1 measured
    // 110 s in a debug build): wait for it, timing each command meanwhile (a page call has 30 s).
    const feedSettled = async () => {
      const from = Date.now();
      let slowest = 0;
      let stalls = 0;
      let status = null;
      for (;;) {
        const asked = Date.now();
        status = await ipc('feed_status').catch((error) => ({ failed: String(error?.message ?? error).slice(0, 80) }));
        const took = Date.now() - asked;
        slowest = Math.max(slowest, took);
        if (status.failed) stalls += 1;
        if (!status.failed && !status.running && status.checked_at) break;
        if (Date.now() - from > 20 * 60000) throw new Error('The feed did not settle in 20 minutes: ' + JSON.stringify(status));
        await sleep(2000);
      }
      return 'the feed settled ' + seconds(from) + ' s after the wait began (checked ' + status.checked_at + '); the slowest feed_status ' + (slowest / 1000).toFixed(1) + ' s, ' + stalls + ' call(s) over the page\'s 30 s';
    };
    const prepare = async () => {
      use(A);
      const feed = await feedSettled();
      const ids = new Set();
      for (const title of PUSH_PLANS) for (const id of await goalTasks(title)) ids.add(id);
      const approved = [];
      for (const item of (await ipc('planner_list_replan_proposals', { query: { state: 'pending', limit: 50 } })).items) {
        if (!item.trigger.affected_task_ids.some((id) => ids.has(id))) continue;
        await ipc('planner_approve_replan_proposal', { id: item.id, availabilityVersion: item.availability_version });
        approved.push(item.trigger.reason);
      }
      const made = (await ipc('planner_list_replan_proposals', { query: { limit: 50 } })).items.map((item) => Date.parse(item.created_at));
      const { version, ...hours } = await ipc('planner_get_availability');
      const now = Date.now();
      const room = (zone) => {
        const start = midnight(zone, now);
        return made.filter((at) => at >= start).length <= 1 && start + 86400000 - now > 60 * 60000;
      };
      const zone = [hours.time_zone, ...ZONES].find(room);
      if (!zone) throw new Error('No zone\'s day began after the newest of ' + made.length + ' proposals: run after midnight');
      if (zone !== hours.time_zone) await ipc('planner_put_availability', { availability: { ...hours, time_zone: zone }, expectedVersion: version });
      await syncNow();
      return feed + '; ' + (approved.length ? 'approved ' + approved.length + ' pending proposal(s) (' + approved.join(', ') + '); ' : 'none pending; ')
        + made.length + ' proposal(s) made so far; the cap\'s day in ' + (zone === hours.time_zone ? 'the hours\' zone as it was' : zone + ' (the synthetic hours moved from ' + hours.time_zone + ')')
        + ' holds none of them';
    };
    try {
      await step('푸시 준비: 남은 제안 승인, 다시 맞추기의 하루 한도에 하나 이상 남음', prepare);
      // As many pushes as the phone asks for (its --push-states), each when it says it is ready, until it is done.
      for (let n = 1; n <= PUSH_PLANS.length; n += 1) {
        const until = Date.now() + 90 * 60000;
        while (!turns.reached('push-ready-' + n) && !turns.reached('push-done')) {
          if (Date.now() > until) throw new Error('The phone did not get ready for push ' + n + ' in 90 minutes');
          if (turns.stopped()) throw new Error('The phone side stopped: ' + turns.stopped());
          await sleep(1000);
        }
        if (!turns.reached('push-ready-' + n)) break;
        await step('푸시 ' + n + ': ' + PUSH_PLANS[n - 1] + '의 앞 블록 위에 약속 → 서버가 감지한 제안', async () => {
          if (n > 1) await prepare();
          return pushed(n);
        });
      }
      await step('휴대폰이 끝날 때까지 (중복 확인)', async () => {
        const phone = await turns.wait('push-done', { timeout: 60 * 60000 });
        return 'the phone: ' + (phone.said ?? 'done');
      });
    } catch (error) {
      turns.fail(error?.message ?? error);
      throw error;
    }
  }

  if (want('forget')) await step('서버에서 로그인만 지우기', async () => {
    await settingsPane('사이버캠퍼스');
    await waitText(LINE, '서버', 30000);
    await click('button', '이 기기로 되돌리기', { within: LOGIN });
    await answerConfirm(true);
    const before = await confirmsSeen();
    await click('button', '서버에서 로그인만 지우기', { within: LOGIN });
    await confirmed(before);
    await waitText(LOGIN, '서버에 맡긴 로그인을 지웠습니다.', 60000);
    const status = await coreStatus();
    if (status.on_server !== false) throw new Error('on_server is ' + status.on_server);
    await settle();
    await shot('live-forgotten');
    return 'the login is off the server (on_server false, the core ' + (status.job?.state ?? 'unknown') + ')';
  });

  if (want('logout')) await step('로그아웃 → 토큰·계정 열쇠가 키링에서 빠짐' + (otherProfile() ? ' (두 프로필)' : ''), async () => {
    const said = [];
    for (const device of [otherProfile(), A].filter(Boolean)) {
      use(device);
      await syncPane();
      await answerConfirm(true);
      const before = await confirmsSeen();
      await click('button', '로그아웃', { within: PANE });
      await confirmed(before);
      await waitText(PANE, '로그아웃했습니다.', 60000);
      const items = { token: secretItems(device, SYNC_SERVICE), key: secretItems(device, ACCOUNT_SERVICE), campus: secretItems(device, CYBERCAMPUS_SERVICE) };
      if (items.token || items.key || items.campus) throw new Error('Keyring items after 로그아웃: ' + JSON.stringify(items));
      said.push(device === A ? 'A' : 'B');
    }
    use(A);
    return 'logged out (' + said.join(', ') + '); no item left in the run\'s keyrings';
  });

  await step('이 기기는 eClass에 묻지 않음: 이 기기의 사이버캠퍼스 원천은 한 번도 시도하지 않음', async () => {
    const source = (await ipc('archive_sources')).find((item) => item.id === 'cybercampus');
    if (!source) throw new Error('No 사이버캠퍼스 source');
    if (source.last_attempt || source.last_success) throw new Error('This device\'s own 사이버캠퍼스 source was attempted');
    return 'last_attempt and last_success empty, status ' + source.status + '; no eClass login in the keyring' + (keyring().campus ? ' (but one now)' : '');
  }, { soft: true });
}

let failed = false;
try {
  await ({ core: main, phase3, phase4, sync, account, 'account-ai': accountAi, campus: live ? campusLive : campus, m1, ai, notifications, 'local-ai': localAi, secrets, tray, gnome: gnomeShell })[scenario]();
} catch (error) {
  failed = true;
  // A live run's error outside a step (reading its files, say), in the words it may keep.
  if (live && !results.some((result) => !result.ok)) console.log('✗ ' + shown(String(error?.message ?? error)));
} finally {
  failed ||= results.some((result) => !result.ok);
  use(current);
  for (const device of devices) {
    use(device);
    if (session) await wd('DELETE', '/session/' + session).catch(() => {});
    session = null;
  }
  for (const device of devices) try { process.kill(-device.driver.pid, 'SIGTERM'); } catch {}
  if (syncServer) try { process.kill(-syncServer.pid, 'SIGTERM'); } catch {}
  if (eclassServer) try { process.kill(-eclassServer.pid, 'SIGTERM'); } catch {}
  forwarder?.close();
  fakeProvider?.close();
  for (const child of trayLaunches) try { process.kill(child.pid, 'SIGTERM'); } catch {}
  for (const child of gnomeLaunches) try { process.kill(child.pid, 'SIGTERM'); } catch {}
  if (installRoot) rmSync(installRoot, { recursive: true, force: true });
  await sleep(1500);
  for (const device of devices) try { process.kill(-device.driver.pid, 'SIGKILL'); } catch {}
  if (syncServer) try { process.kill(-syncServer.pid, 'SIGKILL'); } catch {}
  if (eclassServer) try { process.kill(-eclassServer.pid, 'SIGKILL'); } catch {}
  if (serverLogHandle !== null) closeSync(serverLogHandle);
  // Secrets live in each profile's throwaway keyring, gone with the profile; the real AI key's
  // keyring goes even when the profile is kept.
  if (scenario === 'ai') for (const device of devices) rmSync(join(device.profile, 'data', 'keyrings'), { recursive: true, force: true });
  for (const device of devices) {
    closeSync(device.log);
    if (!keepProfile) rmSync(device.profile, { recursive: true, force: true });
  }
  // Scrubbed again with every name the live run learned since a step said it.
  writeFileSync(join(out, 'results.json'), shown(JSON.stringify(results, null, 2)) + '\n');
  console.log((failed ? 'FAILED' : 'Done') + ': ' + results.filter((result) => result.ok).length + '/' + results.length + ' steps; screenshots in ' + out + (keepProfile ? '; profile kept in ' + devices.map((device) => device.profile).join(', ') : ''));
}
process.exit(failed ? 1 : 0);

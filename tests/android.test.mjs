import { test } from 'node:test';
import assert from 'node:assert/strict';
import { closeSync, existsSync, mkdirSync, mkdtempSync, openSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { tmpdir } from 'node:os';
import { join, relative } from 'node:path';
import { spawnSync } from 'node:child_process';
import {
  ABIS, FIREBASE_ENV, FIREBASE_FILE, KEY_ALIAS, MIN_SDK, PUSH_PROPERTY, RELEASE_APK, SIGNING_DIR, SIGNING_ENV, SIGNING_FILE, SIGNING_KEYS, TARGETS,
  VALIDATION_PROPERTY, VALIDATION_SUFFIX,
  buildEnv, buildTool, certificateDigest, checkHost, cleanPaths, commandFor, firebasePath, holdsLock, keygenPlan, locateToolchain, parseArgs,
  parseProperties, pushPlan, readSigning, releaseName, releaseVersion, signingPath,
} from '../scripts/android.mjs';

const repo = new URL('..', import.meta.url).pathname;
const read = (path) => readFileSync(join(repo, path), 'utf8');
const android = 'src-tauri/gen/android';

test('arguments name a mode, at most a target, and a release only for build', () => {
  const plain = { extra: [], validation: false, release: false, out: null, noPush: false };
  assert.deepEqual(parseArgs(['check']), { ...plain, mode: 'check', target: 'x86_64' });
  assert.deepEqual(parseArgs(['build', '--target', 'aarch64']), { ...plain, mode: 'build', target: 'aarch64' });
  assert.deepEqual(parseArgs(['build', '--target', 'aarch64', '--validation']), { ...plain, mode: 'build', target: 'aarch64', validation: true });
  assert.deepEqual(parseArgs(['build', '--release', '--target', 'aarch64', '--out', '/apks']),
    { ...plain, mode: 'build', target: 'aarch64', release: true, out: '/apks' });
  assert.deepEqual(parseArgs(['build', '--release']), { ...plain, mode: 'build', target: 'x86_64', release: true });
  assert.deepEqual(parseArgs(['build', '--no-push']), { ...plain, mode: 'build', target: 'x86_64', noPush: true });
  assert.deepEqual(parseArgs(['build', '--release', '--no-push', '--target', 'aarch64']),
    { ...plain, mode: 'build', target: 'aarch64', release: true, noPush: true });
  assert.deepEqual(parseArgs(['dev', '--', 'emulator-5584']), { ...plain, mode: 'dev', target: 'x86_64', extra: ['emulator-5584'] });
  assert.deepEqual(parseArgs(['clean']), { ...plain, mode: 'clean', target: 'x86_64' });
  assert.deepEqual(parseArgs(['keygen']), { ...plain, mode: 'keygen', target: 'x86_64' });
  for (const argv of [[], ['release'], ['build', '--target', 'armv7'], ['check', 'extra'],
    ['clean', '--target', 'x86_64'], ['build', '--', 'device'], ['check', '--validation'], ['dev', '--validation'], ['clean', '--validation'],
    // The validation build is a debug build of its own package, never signed with the personal key.
    ['build', '--release', '--validation'], ['build', '--out', '/apks'], ['build', '--release', '--out'], ['build', '--release', '--out', '--target'],
    ['check', '--release'], ['dev', '--release'], ['keygen', '--target', 'aarch64'], ['keygen', '--release'],
    ['check', '--no-push'], ['dev', '--no-push'], ['clean', '--no-push']]) {
    assert.throws(() => parseArgs(argv), undefined, argv.join(' '));
  }
});

test('only a Linux x86_64 host builds Android', () => {
  assert.doesNotThrow(() => checkHost('linux', 'x64'));
  for (const [platform, arch] of [['darwin', 'arm64'], ['win32', 'x64'], ['linux', 'arm64']]) {
    assert.throws(() => checkHost(platform, arch), /Linux x86_64 host/);
  }
});

test('the toolchain comes from the environment, else the newest NDK under the SDK', () => {
  const tree = new Set(['/home/u/Android/Sdk', '/home/u/Android/Sdk/ndk', '/usr/lib/jvm/java-21-openjdk-amd64', '/opt/ndk']);
  const options = {
    home: '/home/u',
    exists: (path) => tree.has(path) || path.startsWith('/home/u/Android/Sdk/ndk/'),
    list: () => ['27.2.12479018', '29.0.14206865', '9.1.0', 'README'],
  };
  assert.deepEqual(locateToolchain({}, options), {
    sdk: '/home/u/Android/Sdk', ndk: '/home/u/Android/Sdk/ndk/29.0.14206865', java: '/usr/lib/jvm/java-21-openjdk-amd64',
  });
  assert.equal(locateToolchain({ NDK_HOME: '/opt/ndk', JAVA_HOME: '/opt/jdk' }, options).ndk, '/opt/ndk');
  assert.equal(locateToolchain({ JAVA_HOME: '/opt/jdk' }, options).java, '/opt/jdk');
  assert.throws(() => locateToolchain({ ANDROID_HOME: '/missing' }, options), /Android SDK not found/);
  assert.throws(() => locateToolchain({}, { ...options, list: () => [] }), /Android NDK not found/);
});

test('cargo gets the NDK compilers for the target and no update key', () => {
  const env = buildEnv({ PATH: '/bin', RHYTHM_UPDATER_PUBKEY: 'key' }, { sdk: '/sdk', ndk: '/ndk', java: '/jdk' }, 'aarch64');
  const bin = '/ndk/toolchains/llvm/prebuilt/linux-x86_64/bin';
  assert.equal(env.CC_aarch64_linux_android, `${bin}/aarch64-linux-android${MIN_SDK}-clang`);
  assert.equal(env.CXX_aarch64_linux_android, `${bin}/aarch64-linux-android${MIN_SDK}-clang++`);
  assert.equal(env.AR_aarch64_linux_android, `${bin}/llvm-ar`);
  assert.equal(env.RANLIB_aarch64_linux_android, `${bin}/llvm-ranlib`);
  assert.equal(env.CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER, `${bin}/aarch64-linux-android${MIN_SDK}-clang`);
  assert.equal(env.ANDROID_HOME, '/sdk');
  assert.equal(env.NDK_HOME, '/ndk');
  assert.equal(env.JAVA_HOME, '/jdk');
  assert.equal(env.PATH, '/bin');
  assert.ok(!('RHYTHM_UPDATER_PUBKEY' in env));
  assert.ok(!Object.keys(env).some((key) => key.includes('x86_64')));
});

test('only a release build gets the signing properties', () => {
  const toolchain = { sdk: '/sdk', ndk: '/ndk', java: '/jdk' };
  const signing = { path: '/keys/signing.properties' };
  assert.equal(SIGNING_ENV, 'RHYTHM_ANDROID_SIGNING');
  assert.equal(buildEnv({}, toolchain, 'aarch64', { release: true, signing })[SIGNING_ENV], '/keys/signing.properties');
  // A value left in the shell never reaches a debug build.
  assert.ok(!(SIGNING_ENV in buildEnv({ [SIGNING_ENV]: '/elsewhere' }, toolchain, 'aarch64')));
});

test('only --validation asks Gradle for the validation package', () => {
  const toolchain = { sdk: '/sdk', ndk: '/ndk', java: '/jdk' };
  assert.equal(VALIDATION_PROPERTY, 'ORG_GRADLE_PROJECT_rhythmValidation');
  assert.equal(buildEnv({}, toolchain, 'x86_64', { validation: true })[VALIDATION_PROPERTY], 'true');
  // A value left in the shell does not turn an ordinary build into the validation build.
  assert.ok(!(VALIDATION_PROPERTY in buildEnv({ [VALIDATION_PROPERTY]: 'true' }, toolchain, 'x86_64')));
  assert.ok(!(VALIDATION_PROPERTY in buildEnv({ [VALIDATION_PROPERTY]: 'true' }, toolchain, 'x86_64', { validation: false })));
});

test('only --no-push leaves server push out, and the Firebase values file decides the rest', () => {
  const toolchain = { sdk: '/sdk', ndk: '/ndk', java: '/jdk' };
  assert.equal(PUSH_PROPERTY, 'ORG_GRADLE_PROJECT_rhythmPush');
  assert.equal(buildEnv({}, toolchain, 'x86_64', { noPush: true })[PUSH_PROPERTY], 'false');
  // A value left in the shell does not leave push out of an ordinary build.
  assert.ok(!(PUSH_PROPERTY in buildEnv({ [PUSH_PROPERTY]: 'false' }, toolchain, 'x86_64')));
  // The values file is the one settings.gradle reads, beside the signing key by default.
  assert.equal(FIREBASE_ENV, 'RHYTHM_ANDROID_FIREBASE');
  assert.equal(firebasePath({}, '/home/u'), `/home/u/${SIGNING_DIR}/${FIREBASE_FILE}`);
  assert.equal(firebasePath({ [FIREBASE_ENV]: '/keys/firebase.properties' }, '/home/u'), '/keys/firebase.properties');
  const there = { exists: () => true, home: '/home/u' };
  const missing = { exists: () => false, home: '/home/u' };
  assert.deepEqual(pushPlan({ noPush: false }, {}, there), { included: true, path: `/home/u/${SIGNING_DIR}/${FIREBASE_FILE}`, reason: null });
  assert.equal(pushPlan({ noPush: true }, {}, there).included, false);
  assert.match(pushPlan({ noPush: false }, {}, missing).reason, /^no \//);
  const settings = read(`${android}/settings.gradle`);
  assert.ok(settings.includes(`providers.environmentVariable('${FIREBASE_ENV}')`));
  assert.ok(settings.includes(`/${SIGNING_DIR}/${FIREBASE_FILE}"`));
  assert.ok(settings.includes("providers.gradleProperty('rhythmPush')"));
});

test('server push is a module of its own, included only with the Firebase values and without telemetry', () => {
  // settings.gradle includes :push only with the values; the app depends on it only then.
  const settings = read(`${android}/settings.gradle`);
  assert.equal(settings.match(/include ':push'/g)?.length, 1);
  assert.match(settings, /if \(firebase != null\) \{\s*include ':push'\s*\}/);
  assert.match(settings, /def firebaseText = rhythmPush == 'false' \? null :/);
  for (const key of ['project_id', 'mobilesdk_app_id', 'current_key', 'project_number']) assert.ok(settings.includes(`read('${key}'`), key);
  const app = read(`${android}/app/build.gradle.kts`);
  assert.match(app, /if \(findProject\(":push"\) != null\) \{\s*implementation\(project\(":push"\)\)\s*\}/);
  assert.doesNotMatch(app, /com\.google\.firebase|google-services|com\.google\.android\.gms/i);
  const push = read(`${android}/push/build.gradle.kts`);
  assert.match(push, /implementation\("com\.google\.firebase:firebase-messaging:26\.0\.2"\)/);
  // FirebaseOptions from the values, never the google-services plugin, Analytics or Crashlytics.
  for (const file of [push, app, read(`${android}/build.gradle.kts`)]) {
    assert.doesNotMatch(file, /id\("com\.google\.gms\.google-services"\)|com\.google\.gms:google-services|crashlytics|firebase-analytics|firebase-bom/i);
  }
  const manifest = read(`${android}/push/src/main/AndroidManifest.xml`);
  assert.match(manifest, /<service\s+android:name="\.PushService"\s+android:exported="false">\s*<intent-filter>\s*<action android:name="com\.google\.firebase\.MESSAGING_EVENT" \/>/);
  assert.match(manifest, /android:name="com\.google\.firebase\.provider\.FirebaseInitProvider"[^>]*tools:node="remove"/);
  for (const [name, value] of [['firebase_messaging_auto_init_enabled', 'false'], ['firebase_analytics_collection_deactivated', 'true'],
    ['google_analytics_adid_collection_enabled', 'false'], ['delivery_metrics_exported_to_big_query_enabled', 'false']]) {
    assert.match(manifest, new RegExp(`android:name="${name}"\\s+android:value="${value}"`), name);
  }
  assert.doesNotMatch(manifest, /<receiver\b|<uses-permission\b/);
  // The check's way in is in debug builds only.
  const debug = read(`${android}/push/src/debug/AndroidManifest.xml`);
  assert.match(debug, /android:name="\.PushCheckReceiver"/);
  const java = `${android}/push/src/main/java/io/github/eflat4617/ohmyrhythm/push`;
  assert.ok(!existsSync(join(repo, java, 'PushCheckReceiver.kt')));
  // The push key lives sealed in noBackupFilesDir under an AndroidKeyStore key; the token is never logged.
  const keys = read(`${java}/PushKeys.kt`);
  assert.match(keys, /noBackupFilesDir/);
  assert.match(keys, /KeyGenerator\.getInstance\(KeyProperties\.KEY_ALGORITHM_AES, "AndroidKeyStore"\)/);
  // Log lines are fixed words: nothing interpolated or joined into them.
  for (const file of readdirSync(join(repo, java))) {
    for (const line of read(`${java}/${file}`).split('\n').filter((text) => /\bLog\.[a-z]\(/.test(text))) {
      assert.doesNotMatch(line, /\$|" \+|\+ "|toString\(\)/, `${file}: ${line.trim()}`);
    }
  }
  // Rust registers the plugin by the module's package, and turns tokens on only through enable.
  const plugin = read(`${java}/PushPlugin.kt`);
  assert.doesNotMatch(plugin, /setAutoInitEnabled\(true\)/);
  assert.match(plugin, /deleteToken\(\)/);
  const rust = read('src-tauri/src/device_sync/push_android.rs');
  assert.match(rust, /const PLUGIN_IDENTIFIER: &str = "io\.github\.eflat4617\.ohmyrhythm\.push";/);
  assert.match(push, /namespace = "io\.github\.eflat4617\.ohmyrhythm\.push"/);
});

test('check runs Clippy for one Android target and build makes a debug APK, or with --release the release one', () => {
  assert.deepEqual(commandFor({ mode: 'check', target: 'x86_64', extra: [] }),
    ['cargo', ['clippy', '--locked', '-p', 'rhythm', '--target', TARGETS.x86_64, '--', '-D', 'warnings']]);
  assert.deepEqual(commandFor({ mode: 'build', target: 'aarch64', extra: [] }),
    ['npm', ['exec', 'tauri', '--', 'android', 'build', '--debug', '--apk', '--target', 'aarch64', '--ci']]);
  assert.deepEqual(commandFor({ mode: 'build', target: 'aarch64', extra: [], release: true }),
    ['npm', ['exec', 'tauri', '--', 'android', 'build', '--apk', '--target', 'aarch64', '--ci']]);
  assert.deepEqual(commandFor({ mode: 'dev', target: 'x86_64', extra: ['emulator-5584'] }),
    ['npm', ['exec', 'tauri', '--', 'android', 'dev', 'emulator-5584']]);
});

test('clean removes only Android build output', () => {
  const paths = cleanPaths({ CARGO_TARGET_DIR: '/targets/w' }, '/repo');
  assert.deepEqual(paths.slice(0, 2), ['/targets/w/x86_64-linux-android', '/targets/w/aarch64-linux-android']);
  for (const path of paths.slice(2)) assert.ok(path.startsWith('/repo/src-tauri/gen/android/'), path);
  assert.ok(!paths.some((path) => path.endsWith('/debug') || path.endsWith('/src')));
  assert.equal(cleanPaths({}, '/repo')[0], '/repo/target/x86_64-linux-android');
});

test('the signing properties live outside the repository and name files beside them', () => {
  assert.equal(signingPath({}, '/home/u'), `/home/u/${SIGNING_DIR}/${SIGNING_FILE}`);
  assert.equal(signingPath({}, '/home/u'), '/home/u/.config/ohmyrhythm-android/signing.properties');
  assert.equal(signingPath({ HOME: '/home/v' }, '/home/u'), '/home/v/.config/ohmyrhythm-android/signing.properties');
  assert.equal(signingPath({ [SIGNING_ENV]: '/keys/other.properties' }, '/home/u'), '/keys/other.properties');
  assert.deepEqual(parseProperties('# comment\n! comment\nstoreFile = a.p12\nkeyAlias:rhythm\n\nstorePasswordFile=/abs/pass\n'),
    { storeFile: 'a.p12', keyAlias: 'rhythm', storePasswordFile: '/abs/pass' });
  const files = new Map([['/keys/signing.properties', 'storeFile=a.p12\nstorePasswordFile=/abs/pass\nkeyAlias=rhythm\n'], ['/keys/a.p12', ''], ['/abs/pass', '']]);
  const io = { exists: (path) => files.has(path), read: (path) => files.get(path) };
  assert.deepEqual(readSigning('/keys/signing.properties', io),
    { path: '/keys/signing.properties', storeFile: '/keys/a.p12', passwordFile: '/abs/pass', keyAlias: 'rhythm' });
  assert.throws(() => readSigning('/missing.properties', io), /No release signing properties at \/missing\.properties.*keygen/s);
  files.set('/keys/signing.properties', 'storeFile=a.p12\n');
  assert.throws(() => readSigning('/keys/signing.properties', io), /does not name storePasswordFile, keyAlias/);
  files.set('/keys/signing.properties', 'storeFile=gone.p12\nstorePasswordFile=/abs/pass\nkeyAlias=rhythm\n');
  assert.throws(() => readSigning('/keys/signing.properties', io), /names \/keys\/gone\.p12, which does not exist/);
  assert.deepEqual(SIGNING_KEYS, ['storeFile', 'storePasswordFile', 'keyAlias']);
});

test('the personal APK is named by version, versionCode and ABI', () => {
  const config = JSON.parse(read('src-tauri/tauri.conf.json'));
  const version = releaseVersion(repo);
  assert.equal(version.version, config.version);
  assert.ok(Number.isInteger(version.versionCode) && version.versionCode >= 1);
  assert.equal(releaseName({ version: '3.0.0-alpha.0', versionCode: 3000001 }, 'aarch64'), 'Rhythm-3.0.0-alpha.0-3000001-arm64-v8a.apk');
  assert.equal(releaseName({ version: '3.0.0', versionCode: 7 }, 'x86_64'), 'Rhythm-3.0.0-7-x86_64.apk');
  assert.deepEqual(ABIS, { x86_64: 'x86_64', aarch64: 'arm64-v8a' });
  const configs = (android) => (path) => path.endsWith('tauri.conf.json') ? '{"version":"1.2.3"}' : JSON.stringify(android);
  assert.throws(() => releaseVersion('/r', { read: configs({ bundle: { android: { minSdkVersion: 26 } } }) }), /versionCode/);
  assert.throws(() => releaseVersion('/r', { read: configs({ bundle: { android: { versionCode: 0 } } }) }), /versionCode/);
  assert.deepEqual(releaseVersion('/r', { read: configs({ bundle: { android: { versionCode: 4 } } }) }), { version: '1.2.3', versionCode: 4 });
});

test('apksigner comes from the newest build-tools', () => {
  const tree = new Set(['/sdk/build-tools', '/sdk/build-tools/36.0.0/apksigner', '/sdk/build-tools/9.0.0/apksigner']);
  const io = { exists: (path) => tree.has(path), list: () => ['9.0.0', '36.0.0', 'README'] };
  assert.equal(buildTool('/sdk', 'apksigner', io), '/sdk/build-tools/36.0.0/apksigner');
  assert.throws(() => buildTool('/sdk', 'aapt2', io), /aapt2 not found/);
  assert.throws(() => buildTool('/none', 'apksigner', { exists: () => false, list: () => [] }), /apksigner not found/);
});

test('keygen hands keytool the password only as a file', () => {
  const plan = keygenPlan('/home/u/.config/ohmyrhythm-android/signing.properties', '/jdk');
  assert.equal(plan.folder, '/home/u/.config/ohmyrhythm-android');
  assert.equal(plan.store, '/home/u/.config/ohmyrhythm-android/rhythm-release.p12');
  assert.equal(plan.password, '/home/u/.config/ohmyrhythm-android/rhythm-release.pass');
  for (const [tool, args] of [plan.generate, plan.list]) {
    assert.equal(tool, '/jdk/bin/keytool');
    assert.ok(!args.some((arg) => /^-(store|key)pass$/.test(arg)), 'no password argument');
    assert.equal(args[args.indexOf('-storepass:file') + 1], plan.password);
  }
  assert.equal(plan.generate[1][plan.generate[1].indexOf('-keypass:file') + 1], plan.password);
  assert.equal(plan.generate[1][plan.generate[1].indexOf('-alias') + 1], KEY_ALIAS);
  assert.ok(plan.generate[1].includes('PKCS12'));
  // Relative names, so the backed-up folder works wherever it is restored.
  assert.deepEqual(parseProperties(plan.text), { storeFile: 'rhythm-release.p12', storePasswordFile: 'rhythm-release.pass', keyAlias: KEY_ALIAS });
  const digest = Array.from({ length: 32 }, () => 'AB').join(':');
  assert.equal(certificateDigest(`Certificate fingerprints:\n\t SHA1: 00:11\n\t SHA256: ${digest}\n`), digest);
  assert.equal(certificateDigest('nothing'), null);
});

// Runs the script's main with stand-ins for flock, cargo and npm.
function run(argv, { platform = 'linux', arch = 'x64', minFree = 0, setup, hold = false, makeApk = false, env: extraEnv = {}, inspect } = {}) {
  const root = mkdtempSync(join(tmpdir(), 'rhythm-android-test-'));
  try {
    const bin = join(root, 'bin');
    mkdirSync(bin);
    const sdk = join(root, 'sdk');
    mkdirSync(join(sdk, 'ndk', '29.0.1'), { recursive: true });
    setup?.(root);
    const stub = join(root, 'stub.mjs');
    writeFileSync(stub, `import { appendFileSync } from 'node:fs';
import { basename } from 'node:path';
appendFileSync(process.env.TEST_LOG, JSON.stringify([basename(process.argv[2]), ...process.argv.slice(3),
  process.env.RANLIB_x86_64_linux_android ?? null, process.env.RHYTHM_UPDATER_PUBKEY ?? null,
  process.env.ORG_GRADLE_PROJECT_rhythmValidation ?? null]) + '\\n');
appendFileSync(process.env.TEST_LOG + '.signing', JSON.stringify(process.env.RHYTHM_ANDROID_SIGNING ?? null) + '\\n');
// The build Gradle would run leaves its signed APK.
if (process.env.TEST_MAKE_APK) {
  const { mkdirSync, writeFileSync } = await import('node:fs');
  const { dirname } = await import('node:path');
  mkdirSync(dirname(process.env.TEST_MAKE_APK), { recursive: true });
  writeFileSync(process.env.TEST_MAKE_APK, 'signed apk');
}
`);
    // apksigner and keytool stand-ins: the first prints a certificate digest, the second makes a keystore.
    const buildTools = join(sdk, 'build-tools', '36.0.0');
    mkdirSync(buildTools, { recursive: true });
    writeFileSync(join(buildTools, 'apksigner'), `#!/bin/sh\necho "$@" >> "$TEST_LOG.apksigner"\necho "Signer #1 certificate SHA-256 digest: 00ff"\n`, { mode: 0o755 });
    mkdirSync(join(root, 'jdk', 'bin'), { recursive: true });
    writeFileSync(join(root, 'jdk', 'bin', 'keytool'), `#!/bin/sh
echo "$@" >> "$TEST_LOG.keytool"
store=""; previous=""
for arg in "$@"; do [ "$previous" = "-keystore" ] && store="$arg"; previous="$arg"; done
case "$1" in
  -genkeypair) [ -n "$TEST_KEYTOOL_FAIL" ] && exit 3; echo keystore > "$store" ;;
  -list) echo "SHA256: ${Array.from({ length: 32 }, () => 'AB').join(':')}" ;;
esac
`, { mode: 0o755 });
    for (const command of ['flock', 'cargo', 'npm']) {
      writeFileSync(join(bin, command), `#!/bin/sh\nexec "${process.execPath}" "${stub}" "$0" "$@"\n`, { mode: 0o755 });
    }
    const env = {
      PATH: `${bin}:${process.env.PATH}`, HOME: root, XDG_CACHE_HOME: join(root, 'cache'), ANDROID_HOME: sdk,
      JAVA_HOME: join(root, 'jdk'), CARGO_TARGET_DIR: join(root, 'target'), RHYTHM_UPDATER_PUBKEY: 'key', TEST_LOG: join(root, 'calls'),
      ORG_GRADLE_PROJECT_rhythmValidation: 'true',
      ...(makeApk ? { TEST_MAKE_APK: join(root, RELEASE_APK) } : {}),
      ...extraEnv,
    };
    const script = new URL('../scripts/android.mjs', import.meta.url).href;
    const result = spawnSync(process.execPath, ['--input-type=module', '-e', `
      Object.defineProperty(process, 'platform', { value: ${JSON.stringify(platform)} });
      Object.defineProperty(process, 'arch', { value: ${JSON.stringify(arch)} });
      if (${hold}) {
        const fs = await import('node:fs');
        fs.mkdirSync(process.env.XDG_CACHE_HOME, { recursive: true });
        globalThis.heldLock = fs.openSync(process.env.XDG_CACHE_HOME + '/omr-android.lock', 'w');
      }
      const { main } = await import(${JSON.stringify(script)});
      main(${JSON.stringify(argv)}, process.env, ${JSON.stringify(root)}, { minFree: ${minFree} });
    `], { cwd: root, env, encoding: 'utf8' });
    const lines = (name) => existsSync(join(root, name)) ? readFileSync(join(root, name), 'utf8').trim().split('\n') : [];
    const calls = lines('calls').map(JSON.parse);
    const signing = lines('calls.signing').map(JSON.parse);
    const tools = { apksigner: lines('calls.apksigner'), keytool: lines('calls.keytool') };
    const left = readdirSync(root, { recursive: true }).map(String);
    const seen = inspect?.(root);
    return { ...result, calls, signing, tools, root, left, seen };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

const posix = { skip: process.platform === 'win32' ? 'POSIX command stubs' : false };
test('commands run under the machine-wide Android lock with the NDK environment', posix, () => {
  const check = run(['check']);
  assert.equal(check.status, 0, check.stderr);
  assert.equal(check.calls.length, 1);
  const [command, lock, ...rest] = check.calls[0];
  assert.equal(command, 'flock');
  assert.equal(lock, join(check.root, 'cache', 'omr-android.lock'));
  assert.deepEqual(rest.slice(0, -3), ['cargo', 'clippy', '--locked', '-p', 'rhythm', '--target', 'x86_64-linux-android', '--', '-D', 'warnings']);
  // The NDK's ranlib is set, and the update key never reaches the build.
  assert.match(rest.at(-3), /ndk\/29\.0\.1\/toolchains\/llvm\/prebuilt\/linux-x86_64\/bin\/llvm-ranlib$/);
  assert.equal(rest.at(-2), null);
  // The shell's validation property is dropped unless --validation asks for it, the signing properties unless --release.
  assert.equal(rest.at(-1), null);
  assert.deepEqual(check.signing, [null]);
  const build = run(['build'], { env: { RHYTHM_ANDROID_SIGNING: '/left/in/the/shell.properties' } });
  assert.equal(build.status, 0, build.stderr);
  assert.deepEqual(build.calls[0].slice(2, -3), ['npm', 'exec', 'tauri', '--', 'android', 'build', '--debug', '--apk', '--target', 'x86_64', '--ci']);
  assert.equal(build.calls[0].at(-1), null);
  assert.deepEqual(build.signing, [null]);
  assert.deepEqual(build.tools.apksigner, []);
  const validation = run(['build', '--target', 'aarch64', '--validation']);
  assert.equal(validation.status, 0, validation.stderr);
  assert.deepEqual(validation.calls[0].slice(2, -3), ['npm', 'exec', 'tauri', '--', 'android', 'build', '--debug', '--apk', '--target', 'aarch64', '--ci']);
  assert.equal(validation.calls[0].at(-1), 'true');
  // Under `flock <lock> …` already (android-app-check.mjs, or by hand), the command runs without waiting for itself.
  const held = run(['check'], { hold: true });
  assert.equal(held.status, 0, held.stderr);
  assert.deepEqual(held.calls[0].slice(0, 3), ['cargo', 'clippy', '--locked']);
});

// A personal key's three files in the home folder's signing folder.
function signingKey(root) {
  const folder = join(root, SIGNING_DIR);
  mkdirSync(folder, { recursive: true });
  writeFileSync(join(folder, SIGNING_FILE), 'storeFile=rhythm-release.p12\nstorePasswordFile=rhythm-release.pass\nkeyAlias=rhythm\n');
  writeFileSync(join(folder, 'rhythm-release.p12'), 'keystore');
  writeFileSync(join(folder, 'rhythm-release.pass'), 'not a real password\n');
}

function releaseConfig(root, versionCode = 3000001) {
  mkdirSync(join(root, 'src-tauri'), { recursive: true });
  writeFileSync(join(root, 'src-tauri', 'tauri.conf.json'), JSON.stringify({ version: '3.0.0-alpha.0' }));
  writeFileSync(join(root, 'src-tauri', 'tauri.android.conf.json'), JSON.stringify({ bundle: { android: { versionCode } } }));
}

test('a release build needs the signing key before anything builds', posix, () => {
  const none = run(['build', '--release', '--target', 'aarch64'], { setup: releaseConfig });
  assert.notEqual(none.status, 0);
  assert.match(none.stderr, /No release signing properties at .*\.config\/ohmyrhythm-android\/signing\.properties/);
  assert.match(none.stderr, /keygen/);
  assert.deepEqual(none.calls, []);
  const broken = run(['build', '--release'], {
    setup: (root) => { releaseConfig(root); signingKey(root); rmSync(join(root, SIGNING_DIR, 'rhythm-release.pass')); },
  });
  assert.notEqual(broken.status, 0);
  assert.match(broken.stderr, /rhythm-release\.pass, which does not exist/);
  assert.deepEqual(broken.calls, []);
});

test('a release build is signed by Gradle and staged under its name with its checksum', posix, () => {
  const out = 'apks';
  const name = 'Rhythm-3.0.0-alpha.0-3000001-arm64-v8a.apk';
  const release = run(['build', '--release', '--target', 'aarch64', '--out', out], {
    makeApk: true,
    setup: (root) => { releaseConfig(root); signingKey(root); },
    inspect: (root) => ({
      apk: readFileSync(join(root, out, name), 'utf8'),
      sum: readFileSync(join(root, out, `${name}.sha256`), 'utf8'),
    }),
  });
  assert.equal(release.status, 0, release.stderr);
  assert.equal(release.calls.length, 1);
  assert.deepEqual(release.calls[0].slice(0, 1), ['flock']);
  assert.deepEqual(release.calls[0].slice(2, -3), ['npm', 'exec', 'tauri', '--', 'android', 'build', '--apk', '--target', 'aarch64', '--ci']);
  // Gradle gets the checked properties file, not the shell's leftover value; the validation property stays off.
  assert.deepEqual(release.signing, [join(release.root, SIGNING_DIR, SIGNING_FILE)]);
  assert.equal(release.calls[0].at(-1), null);
  assert.equal(release.tools.apksigner.length, 1);
  assert.match(release.tools.apksigner[0], /^verify --print-certs .*app-universal-release\.apk$/);
  assert.equal(release.seen.apk, 'signed apk');
  const digest = createHash('sha256').update('signed apk').digest('hex');
  assert.equal(release.seen.sum, `${digest}  ${name}\n`);
  assert.match(release.stdout, new RegExp(`${name}\\n  10 bytes, SHA-256 ${digest}`));
  assert.match(release.stdout, /certificate SHA-256 digest: 00ff/);
  // A delivered APK is never replaced: the next one needs a larger versionCode.
  const again = run(['build', '--release', '--target', 'aarch64', '--out', out], {
    makeApk: true,
    setup: (root) => { releaseConfig(root); signingKey(root); mkdirSync(join(root, out)); writeFileSync(join(root, out, name), 'delivered'); },
    inspect: (root) => readFileSync(join(root, out, name), 'utf8'),
  });
  assert.notEqual(again.status, 0);
  assert.match(again.stderr, /exists\. A new personal APK needs a larger bundle\.android\.versionCode/);
  assert.deepEqual(again.calls, []);
  assert.equal(again.seen, 'delivered');
  // A build that leaves no APK fails instead of staging an older one.
  const stale = run(['build', '--release'], {
    setup: (root) => {
      releaseConfig(root); signingKey(root);
      mkdirSync(join(root, RELEASE_APK, '..'), { recursive: true });
      writeFileSync(join(root, RELEASE_APK), 'old apk');
    },
  });
  assert.notEqual(stale.status, 0);
  assert.match(stale.stderr, /left no signed APK/);
});

test('keygen makes one private key folder and never replaces it', posix, () => {
  const folder = SIGNING_DIR;
  const made = run(['keygen'], {
    inspect: (root) => {
      const mode = (path) => statSync(join(root, folder, path)).mode & 0o777;
      return {
        modes: { folder: mode('.'), properties: mode(SIGNING_FILE), store: mode('rhythm-release.p12'), password: mode('rhythm-release.pass') },
        password: readFileSync(join(root, folder, 'rhythm-release.pass'), 'utf8'),
        properties: readFileSync(join(root, folder, SIGNING_FILE), 'utf8'),
      };
    },
  });
  assert.equal(made.status, 0, made.stderr);
  assert.deepEqual(made.seen.modes, { folder: 0o700, properties: 0o600, store: 0o600, password: 0o600 });
  // 32 random bytes in base64, read by keytool from the file only.
  assert.match(made.seen.password, /^[A-Za-z0-9+/]{43}=\n$/);
  const secret = made.seen.password.trim();
  assert.equal(made.tools.keytool.length, 2);
  assert.ok(made.tools.keytool.every((line) => !line.includes(secret)));
  assert.ok(!made.stdout.includes(secret) && !made.stderr.includes(secret));
  assert.match(made.tools.keytool[0], /^-genkeypair .*-storepass:file \S+rhythm-release\.pass/);
  assert.deepEqual(parseProperties(made.seen.properties), { storeFile: 'rhythm-release.p12', storePasswordFile: 'rhythm-release.pass', keyAlias: KEY_ALIAS });
  assert.match(made.stdout, /Certificate SHA-256: AB(:AB){31}/);
  assert.deepEqual(made.calls, []);
  // An existing key stays exactly as it was.
  const kept = run(['keygen'], {
    setup: signingKey,
    inspect: (root) => readFileSync(join(root, folder, 'rhythm-release.pass'), 'utf8'),
  });
  assert.notEqual(kept.status, 0);
  assert.match(kept.stderr, /already set up.*Nothing was changed/s);
  assert.deepEqual(kept.tools.keytool, []);
  assert.equal(kept.seen, 'not a real password\n');
  // A keytool that fails leaves nothing half made behind.
  const failed = run(['keygen'], { env: { TEST_KEYTOOL_FAIL: '1' }, inspect: (root) => readdirSync(join(root, folder)) });
  assert.notEqual(failed.status, 0);
  assert.deepEqual(failed.seen, []);
});

test('a process that already holds the lock does not take it again', { skip: process.platform !== 'linux' ? '/proc/self/fd' : false }, () => {
  const root = mkdtempSync(join(tmpdir(), 'rhythm-android-lock-'));
  try {
    const lock = join(root, 'omr-android.lock');
    writeFileSync(lock, '');
    assert.equal(holdsLock(lock), false);
    const fd = openSync(lock, 'r');
    try {
      assert.equal(holdsLock(lock), true);
      assert.equal(holdsLock(join(root, 'other.lock')), false);
    } finally {
      closeSync(fd);
    }
    assert.equal(holdsLock(lock), false);
    assert.equal(holdsLock(lock, join(root, 'missing')), false);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('nothing runs on another host or without enough disk', posix, () => {
  const mac = run(['build'], { platform: 'darwin', arch: 'arm64' });
  assert.notEqual(mac.status, 0);
  assert.match(mac.stderr, /Linux x86_64 host/);
  assert.deepEqual(mac.calls, []);
  const full = run(['build'], { minFree: Number.MAX_SAFE_INTEGER });
  assert.notEqual(full.status, 0);
  assert.match(full.stderr, /Not starting: .* GiB free/);
  assert.deepEqual(full.calls, []);
});

test('clean deletes the Android output without taking the lock', posix, () => {
  const result = run(['clean'], {
    setup: (root) => {
      for (const path of ['target/x86_64-linux-android/debug', 'target/debug', `${android}/app/build/outputs`,
        `${android}/app/src/main/jniLibs/x86_64`, `${android}/app/src/main/res`]) {
        mkdirSync(join(root, path), { recursive: true });
      }
    },
  });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls, []);
  assert.ok(result.left.includes(join('target', 'debug')));
  assert.ok(result.left.includes(join(android, 'app', 'src', 'main', 'res')));
  assert.ok(!result.left.some((path) => path.includes('x86_64-linux-android') || path.includes('jniLibs')
    || path.startsWith(join(android, 'app', 'build'))));
});

test('the Android config drops the bundled llama.cpp build and sets minSdk', () => {
  const config = JSON.parse(read('src-tauri/tauri.android.conf.json'));
  assert.deepEqual(config.bundle.resources, { 'binaries/llama/': null });
  assert.equal(config.bundle.android.minSdkVersion, MIN_SDK);
  assert.match(read(`${android}/app/build.gradle.kts`), new RegExp(`\\n\\s*minSdk = ${MIN_SDK}\\n`));
});

test('the manifest keeps personal data out of Android backup and runs one activity', () => {
  const manifest = read(`${android}/app/src/main/AndroidManifest.xml`);
  assert.match(manifest, /android:allowBackup="false"/);
  assert.match(manifest, /android:fullBackupContent="false"/);
  assert.match(manifest, /android:dataExtractionRules="@xml\/data_extraction_rules"/);
  assert.equal(manifest.match(/<activity\b/g)?.length, 1);
  assert.match(manifest, /android:launchMode="singleTask"/);
  // Permissions need a decision: the network now, notifications in PHASE6-PLAN §2.4, and
  // 백그라운드 계속 실행 (B33): a dataSync foreground service and the wake lock of its wakes.
  const allowed = ['INTERNET', 'POST_NOTIFICATIONS', 'USE_EXACT_ALARM', 'SCHEDULE_EXACT_ALARM',
    'FOREGROUND_SERVICE', 'FOREGROUND_SERVICE_DATA_SYNC', 'WAKE_LOCK'];
  for (const [, permission] of manifest.matchAll(/uses-permission[^>]*android:name="android\.permission\.([A-Z_]+)"/g)) {
    assert.ok(allowed.includes(permission), `unexpected permission ${permission}`);
  }
  // Reminders are exact alarms; the older permission only where USE_EXACT_ALARM does not exist.
  assert.match(manifest, /android:name="android\.permission\.POST_NOTIFICATIONS"/);
  assert.match(manifest, /android:name="android\.permission\.USE_EXACT_ALARM"/);
  assert.match(manifest, /android:name="android\.permission\.SCHEDULE_EXACT_ALARM"\s+android:maxSdkVersion="32"/);
  assert.doesNotMatch(manifest, /LEANBACK|requestLegacyExternalStorage/);
  // The launcher name comes from the build: "Rhythm", or the validation build's own.
  assert.equal(manifest.match(/android:label="\$\{appLabel\}"/g)?.length, 2);
  assert.doesNotMatch(manifest, /android:label="@string/);
  const rules = read(`${android}/app/src/main/res/xml/data_extraction_rules.xml`);
  const domains = ['root', 'file', 'database', 'sharedpref', 'external', 'device_root', 'device_file', 'device_database', 'device_sharedpref'];
  for (const section of ['cloud-backup', 'device-transfer']) {
    const body = rules.split(`<${section}>`)[1]?.split(`</${section}>`)[0] ?? '';
    assert.doesNotMatch(body, /<include/, section);
    for (const domain of domains) assert.match(body, new RegExp(`<exclude domain="${domain}" path="\\." />`), `${section} ${domain}`);
  }
});

test('the activity hands its WebView the window insets', () => {
  // tauri android init would write a MainActivity without this (docs/ANDROID.md "Insets").
  const java = `${android}/app/src/main/java/io/github/eflat4617/ohmyrhythm`;
  const activity = read(`${java}/MainActivity.kt`);
  assert.match(activity, /enableEdgeToEdge\(\)/);
  assert.match(activity, /override fun onWebViewCreate\(webView: WebView\) \{\s*SystemInsets\.attach\(this, webView\)/);
  const insets = read(`${java}/SystemInsets.kt`);
  for (const name of ['--android-inset-top', '--android-inset-right', '--android-inset-bottom', '--android-inset-left', '--android-keyboard']) {
    assert.ok(insets.includes(`"${name}"`), name);
  }
  // The page takes them before env() on the phone only.
  const css = read('src/app.css');
  for (const side of ['top', 'right', 'bottom', 'left']) {
    assert.match(css, new RegExp(`--safe-${side}: var\\(--android-inset-${side}, env\\(safe-area-inset-${side}, 0px\\)\\);`), side);
  }
});

test('the validation build is its own package with its own launcher name', () => {
  const gradle = read(`${android}/app/build.gradle.kts`);
  const branch = /if \(project\.findProperty\("rhythmValidation"\) == "true"\) \{([^}]*)\} else \{([^}]*)\}/.exec(gradle);
  assert.ok(branch, 'the rhythmValidation branch in defaultConfig');
  assert.match(branch[1], new RegExp(`applicationIdSuffix = "${VALIDATION_SUFFIX.replace('.', '\\.')}"`));
  assert.match(branch[1], /manifestPlaceholders\["appLabel"\] = "@string\/validation_app_name"/);
  assert.match(branch[2], /manifestPlaceholders\["appLabel"\] = "@string\/app_name"/);
  assert.equal(VALIDATION_PROPERTY, `ORG_GRADLE_PROJECT_rhythmValidation`);
  const strings = read(`${android}/app/src/main/res/values/strings.xml`);
  assert.match(strings, /<string name="app_name">"Rhythm"<\/string>/);
  assert.match(strings, /<string name="validation_app_name">"Rhythm 검증"<\/string>/);
});

test('Gradle signs only a release, with the key the script checked', () => {
  const gradle = read(`${android}/app/build.gradle.kts`);
  // The same variable and default path as scripts/android.mjs.
  assert.ok(gradle.includes(`providers.environmentVariable("${SIGNING_ENV}")`));
  assert.ok(gradle.includes(`/${SIGNING_DIR}/${SIGNING_FILE}"`));
  for (const key of SIGNING_KEYS) assert.ok(gradle.includes(`named("${key}")`) || gradle.includes(`fileNamed("${key}")`), key);
  // Read only for a requested release task; a missing key is an error, never an unsigned APK.
  assert.match(gradle, /val releaseRequested = gradle\.startParameter\.taskNames\.any \{ it\.contains\("Release"\) \}/);
  assert.match(gradle, /signingConfigs \{\s*if \(releaseRequested\) \{\s*val signing = readReleaseSigning\(\)\s*create\("release"\)/);
  assert.match(gradle, /if \(!properties\.isFile\) throw GradleException\(releaseSigningMissing\)/);
  assert.match(gradle, /if \(!releaseRequested\) \{\s*tasks\.configureEach \{\s*if \(name\.startsWith\("package"\) && name\.endsWith\("Release"\)\)/);
  const types = gradle.split('buildTypes {')[1];
  const debug = types.split('getByName("release")')[0];
  const release = types.split('getByName("release")')[1];
  assert.doesNotMatch(debug, /signingConfig/);
  assert.match(release, /^\s*\{\s*signingConfig = signingConfigs\.findByName\("release"\)/);
  // The personal APK is the fork's own identifier; only the validation build adds a suffix.
  const { identifier } = JSON.parse(read('src-tauri/tauri.conf.json'));
  assert.match(gradle, new RegExp(`\\n\\s*applicationId = "${identifier.replace(/\./g, '\\.')}"\\n`));
  assert.equal(gradle.match(/applicationIdSuffix/g)?.length, 1);
});

test('Gradle leaves no daemon behind and signing material stays out of git', () => {
  const properties = read(`${android}/gradle.properties`);
  assert.match(properties, /^org\.gradle\.daemon=false$/m);
  assert.match(properties, /^kotlin\.compiler\.execution\.strategy=in-process$/m);
  assert.match(properties, /^org\.gradle\.jvmargs=-Xmx2g\b/m);
  const ignored = read(`${android}/.gitignore`).split('\n');
  for (const entry of ['keystore.properties', 'key.properties', 'local.properties', 'build', '.gradle']) {
    assert.ok(ignored.includes(entry), entry);
  }
  assert.ok(read(`${android}/app/.gitignore`).split('\n').includes('/src/main/jniLibs/**/*.so'));
  const root = read('.gitignore').split('\n');
  assert.ok(root.includes('/src-tauri/gen/schemas/'));
  assert.ok(!root.includes('/src-tauri/gen/') && !root.includes('/src-tauri/icons/android/'));
});

test('the launcher icon is Rhythm\'s, copied unchanged into the Android project', () => {
  const background = /fill="(#[0-9A-F]{6})"/i.exec(read('assets/branding/beat.svg'))[1];
  assert.match(read('src-tauri/icons/android/values/ic_launcher_background.xml'), new RegExp(`>${background}<`, 'i'));
  const icons = join(repo, 'src-tauri/icons/android');
  const files = readdirSync(icons, { recursive: true }).map(String).filter((path) => statSync(join(icons, path)).isFile());
  assert.ok(files.includes(join('mipmap-anydpi-v26', 'ic_launcher.xml')));
  for (const path of files) {
    const copy = join(repo, android, 'app/src/main/res', path);
    assert.ok(existsSync(copy), relative(repo, copy));
    assert.ok(readFileSync(copy).equals(readFileSync(join(icons, path))), path);
  }
  assert.ok(!existsSync(join(repo, android, 'app/src/main/res/drawable-v24/ic_launcher_foreground.xml')));
});

test('백그라운드 계속 실행 is a dataSync service the app starts in front, never at boot, and stops in time', () => {
  // PHASE6-PLAN §2.4, B33: Android 14+ needs the type and its permission; Android 15+ stops a
  // dataSync service after six hours in the background a day and forbids starting one at boot.
  const manifest = read(`${android}/app/src/main/AndroidManifest.xml`);
  assert.match(manifest, /<service\s+android:name="\.BackgroundService"\s+android:exported="false"\s+android:foregroundServiceType="dataSync" \/>/);
  assert.match(manifest, /<receiver\s+android:name="\.BackgroundWake"\s+android:exported="false" \/>/);
  for (const permission of ['FOREGROUND_SERVICE', 'FOREGROUND_SERVICE_DATA_SYNC', 'WAKE_LOCK']) {
    assert.match(manifest, new RegExp(`<uses-permission android:name="android\\.permission\\.${permission}" />`), permission);
  }
  assert.doesNotMatch(manifest, /<action android:name="android\.intent\.action\.(LOCKED_)?BOOT_COMPLETED"/, 'the app itself listens to no boot');
  assert.equal(manifest.match(/<service\b/g)?.length, 1);
  const kotlin = read(`${android}/app/src/main/java/io/github/eflat4617/ohmyrhythm/BackgroundService.kt`);
  assert.match(kotlin, /startForeground\(NOTIFICATION_ID, notification\(saved\), ServiceInfo\.FOREGROUND_SERVICE_TYPE_DATA_SYNC\)/);
  assert.match(kotlin, /override fun onTimeout\(startId: Int, fgsType: Int\) \{\s+record\(this, STOPPED_TIMEOUT\)\s+stopSelf\(\)/);
  assert.match(kotlin, /return START_NOT_STICKY\s+\}\s+\/\*\* Android 15\+/, 'a service the system brings back alone keeps nothing running');
  assert.doesNotMatch(kotlin, /START_STICKY\b|START_REDELIVER_INTENT/);
  assert.match(kotlin, /setExactAndAllowWhileIdle\(AlarmManager\.ELAPSED_REALTIME_WAKEUP/);
  assert.match(kotlin, /PARTIAL_WAKE_LOCK[\s\S]*lock\.acquire\(WAKE_HOLD_MS\)/, 'every wake lock has a timeout');
  assert.match(kotlin, /NotificationManager\.IMPORTANCE_LOW/);
  // Started again only when the app is in front (the six hours reset then), and back leaves it running.
  const activity = read(`${android}/app/src/main/java/io/github/eflat4617/ohmyrhythm/MainActivity.kt`);
  assert.match(activity, /override fun onResume\(\) \{\s+super\.onResume\(\)\s+BackgroundService\.resume\(this\)/);
  assert.match(activity, /if \(BackgroundService\.running\) \{\s+moveTaskToBack\(true\)/);
  const bridge = read(`${android}/app/src/main/java/io/github/eflat4617/ohmyrhythm/BridgePlugin.kt`);
  for (const command of ['background', 'setBackground', 'openSettings']) {
    assert.match(bridge, new RegExp(`@Command\\s+fun ${command}\\(invoke: Invoke\\)`), command);
  }
  assert.match(bridge, /Settings\.ACTION_APP_NOTIFICATION_SETTINGS/);
  assert.match(bridge, /Settings\.ACTION_REQUEST_SCHEDULE_EXACT_ALARM/);
  const rust = read('src-tauri/src/background_android.rs');
  for (const command of ['"background"', '"setBackground"', '"openSettings"']) assert.ok(rust.includes(command), command);
});

test('the activity takes configuration changes itself, and the FileProvider shares only the bridge\'s view copies', () => {
  // A relaunch would reload the page on 오늘 and lose what was typed (docs/ANDROID.md "Configuration changes").
  const manifest = read(`${android}/app/src/main/AndroidManifest.xml`);
  const changes = /android:configChanges="([^"]+)"/.exec(manifest)[1].split('|');
  for (const change of ['orientation', 'screenSize', 'smallestScreenSize', 'screenLayout', 'uiMode', 'fontScale',
    'assetsPaths', 'navigation', 'locale', 'layoutDirection', 'keyboard', 'keyboardHidden']) {
    assert.ok(changes.includes(change), change);
  }
  // A live WebView keeps its layout scale after a display size change while it reports the new one.
  assert.ok(!changes.includes('density'), 'a display size change must make a new WebView');
  assert.ok(!changes.includes('resourcesUnused'), 'resourcesUnused would hide resource changes from the activity');
  // The WebView takes the system font size only when it is made: the activity applies a change.
  const activity = read(`${android}/app/src/main/java/io/github/eflat4617/ohmyrhythm/MainActivity.kt`);
  assert.match(activity, /override fun onConfigurationChanged\(newConfig: Configuration\)[\s\S]*settings\.textZoom = \(createdTextZoom \* newConfig\.fontScale \/ createdFontScale\)/);
  // The template's provider shared all of external storage and the cache; now only rhythm-files/view/.
  assert.match(manifest, /android:authorities="\$\{applicationId\}\.fileprovider"\s+android:exported="false"\s+android:grantUriPermissions="true"/);
  const paths = read(`${android}/app/src/main/res/xml/file_paths.xml`);
  assert.deepEqual([...paths.matchAll(/<([a-z-]+-path)\b[^>]*\bpath="([^"]*)"/g)].map((match) => [match[1], match[2]]),
    [['cache-path', 'rhythm-files/view/']]);
  const bridge = read(`${android}/app/src/main/java/io/github/eflat4617/ohmyrhythm/BridgePlugin.kt`);
  for (const command of ['createDocument', 'openDocument', 'viewFile', 'openUrl']) {
    assert.match(bridge, new RegExp(`@Command\\s+fun ${command}\\(invoke: Invoke\\)`), command);
  }
  assert.match(bridge, /FileProvider\.getUriForFile\(activity, activity\.packageName \+ "\.fileprovider"/);
  // Rust registers the class by the app module's namespace, which the .validation build keeps.
  const rust = read('src-tauri/src/files_android.rs');
  assert.match(rust, /const PLUGIN_IDENTIFIER: &str = "io\.github\.eflat4617\.ohmyrhythm";/);
  assert.match(rust, /const PLUGIN_CLASS: &str = "BridgePlugin";/);
  assert.match(read(`${android}/app/build.gradle.kts`), /namespace = "io\.github\.eflat4617\.ohmyrhythm"/);
});

import { spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import {
  chmodSync, copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, readlinkSync, rmSync, statfsSync, statSync, writeFileSync,
} from 'node:fs';
import { homedir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checksumLine } from './release-common.mjs';

// Builds and checks the Android app (docs/ANDROID.md, PHASE6-PLAN §2.8).
//
//   node scripts/android.mjs check [--target x86_64|aarch64]   Clippy for the target, -D warnings
//   node scripts/android.mjs build [--target x86_64|aarch64] [--validation] [--no-push]
//                                                              debug APK (Tauri CLI, then Gradle)
//   node scripts/android.mjs build --release [--target x86_64|aarch64] [--out <dir>] [--no-push]
//                                                              the signed personal APK
//   node scripts/android.mjs keygen                            create the personal signing key, once
//   node scripts/android.mjs dev [-- <tauri android dev args>] development run on a named device
//   node scripts/android.mjs clean                             remove Android build output
//
// x86_64 is the emulator, aarch64 the phone. Only one Android build or
// emulator runs on the machine at a time (DECISIONS D63): every build, check
// and dev run holds ~/.cache/omr-android.lock through flock(1) and refuses to
// start with less than MIN_FREE_BYTES of free disk.
//
// --release builds the personal APK (PHASE6-PLAN §2.8, DECISIONS D63): the
// fork's own package, signed by Gradle with the one key kept outside the
// repository. SIGNING_ENV, or SIGNING_DIR/SIGNING_FILE in the home folder,
// names a properties file with the keystore, its alias and a file holding its
// password; the password itself never passes through this script, a command
// line or the output. keygen creates that key once and refuses to replace it,
// since an APK signed with another key cannot update the installed app.
// --out copies the signed APK there as releaseName() with its .sha256.
//
// --validation builds the phone's validation APK (DECISIONS U27): Gradle adds
// VALIDATION_SUFFIX to the package and names it "Rhythm 검증", so it installs
// beside the personal APK with data of its own. The Rust library is the same.
//
// Server push (PHASE8-PLAN §2.6, docs/ANDROID.md "Server push") is in an APK
// when Gradle finds the Firebase app's values: FIREBASE_ENV, or
// SIGNING_DIR/FIREBASE_FILE in the home folder (settings.gradle reads and
// checks them; this script only says whether the file is there). --no-push
// sets PUSH_PROPERTY to false: the APK then has neither FCM nor PushService.

export const TARGETS = {
  x86_64: 'x86_64-linux-android',
  aarch64: 'aarch64-linux-android',
};
// The C toolchain's API level; src-tauri/tauri.android.conf.json sets the same minSdk.
export const MIN_SDK = 26;
export const MIN_FREE_BYTES = 8 * 1024 ** 3;
export const VALIDATION_SUFFIX = '.validation';
// A Gradle project property from the environment (app/build.gradle.kts reads it).
export const VALIDATION_PROPERTY = 'ORG_GRADLE_PROJECT_rhythmValidation';
// The personal APK's signing properties (app/build.gradle.kts reads the same).
export const SIGNING_ENV = 'RHYTHM_ANDROID_SIGNING';
export const SIGNING_DIR = join('.config', 'ohmyrhythm-android');
export const SIGNING_FILE = 'signing.properties';
export const SIGNING_KEYS = ['storeFile', 'storePasswordFile', 'keyAlias'];
// Server push: the Gradle property that leaves it out, and the Firebase app's
// values (settings.gradle reads the same).
export const PUSH_PROPERTY = 'ORG_GRADLE_PROJECT_rhythmPush';
export const FIREBASE_ENV = 'RHYTHM_ANDROID_FIREBASE';
export const FIREBASE_FILE = 'firebase.properties';
// The ABI each target's APK carries, as Android names it.
export const ABIS = { x86_64: 'x86_64', aarch64: 'arm64-v8a' };
// Where Gradle leaves a signed release APK of the universal flavour.
export const RELEASE_APK = join('src-tauri', 'gen', 'android', 'app', 'build', 'outputs', 'apk', 'universal', 'release', 'app-universal-release.apk');
const MODES = ['check', 'build', 'dev', 'clean', 'keygen'];
const USAGE = 'usage: node scripts/android.mjs <check|build|dev|clean|keygen> [--target x86_64|aarch64] [--validation | --release [--out <dir>]] [--no-push] [-- <tauri android dev arguments>]';

export function parseArgs(argv) {
  const [mode, ...rest] = argv;
  if (!MODES.includes(mode)) throw new Error(USAGE);
  let target = 'x86_64';
  let validation = false;
  let release = false;
  let out = null;
  let noPush = false;
  const extra = [];
  for (let index = 0; index < rest.length; index += 1) {
    const arg = rest[index];
    if (arg === '--target' && (mode === 'check' || mode === 'build')) {
      target = rest[index += 1];
      if (!Object.hasOwn(TARGETS, target)) throw new Error(`Unknown Android target ${target}; use x86_64 (emulator) or aarch64 (phone).`);
    } else if (arg === '--validation' && mode === 'build') {
      validation = true;
    } else if (arg === '--release' && mode === 'build') {
      release = true;
    } else if (arg === '--no-push' && mode === 'build') {
      noPush = true;
    } else if (arg === '--out' && mode === 'build' && rest[index + 1] && !rest[index + 1].startsWith('--')) {
      out = rest[index += 1];
    } else if (arg === '--' && mode === 'dev') {
      extra.push(...rest.slice(index + 1));
      break;
    } else {
      throw new Error(`Unexpected argument ${arg}.\n${USAGE}`);
    }
  }
  // The validation build is a debug build of its own package; the personal APK is the release one.
  if (release && validation) throw new Error(`--release builds the personal APK and --validation a debug check build; pick one.\n${USAGE}`);
  if (out !== null && !release) throw new Error(`--out names where a --release build copies the signed APK.\n${USAGE}`);
  return { mode, target, extra, validation, release, out, noPush };
}

export function checkHost(platform, arch) {
  if (platform !== 'linux' || arch !== 'x64') {
    throw new Error('Android builds run on a Linux x86_64 host (docs/ANDROID.md).');
  }
}

// Version directories such as 29.0.14206865, newest last.
function byVersion(a, b) {
  const left = a.split('.').map(Number);
  const right = b.split('.').map(Number);
  for (let index = 0; index < Math.max(left.length, right.length); index += 1) {
    const difference = (left[index] ?? 0) - (right[index] ?? 0);
    if (difference) return difference;
  }
  return 0;
}

// The SDK, NDK and JDK: from the environment, else the development machine's
// locations (~/Android/Sdk, the newest NDK in it, OpenJDK 21).
export function locateToolchain(env, { home = homedir(), exists = existsSync, list = readdirSync } = {}) {
  const sdk = env.ANDROID_HOME || env.ANDROID_SDK_ROOT || join(home, 'Android', 'Sdk');
  if (!exists(sdk)) throw new Error(`Android SDK not found at ${sdk}; set ANDROID_HOME (docs/ANDROID.md).`);
  let ndk = env.NDK_HOME || env.ANDROID_NDK_HOME;
  if (!ndk) {
    const root = join(sdk, 'ndk');
    const versions = exists(root) ? list(root).filter((name) => /^\d+(\.\d+)*$/.test(name)).sort(byVersion) : [];
    ndk = versions.length ? join(root, versions.at(-1)) : env.ANDROID_NDK_LATEST_HOME;
  }
  if (!ndk || !exists(ndk)) throw new Error(`Android NDK not found in ${join(sdk, 'ndk')}; set NDK_HOME (docs/ANDROID.md).`);
  const java = env.JAVA_HOME || ['/usr/lib/jvm/java-21-openjdk-amd64'].find((path) => exists(path));
  if (!java) throw new Error('JDK 21 not found; set JAVA_HOME (docs/ANDROID.md).');
  return { sdk, ndk, java };
}

// Cargo's C toolchain for the target: the NDK's clang at MIN_SDK, llvm-ar and
// llvm-ranlib (vendored OpenSSL's make looks for a ranlib named after the
// target otherwise). The phone app has no updater, so no update key reaches it.
// Only --validation makes the validation package, and only --release passes
// the signing properties, whatever the shell exports.
export function buildEnv(env, { sdk, ndk, java }, target, { validation = false, signing = null, noPush = false } = {}) {
  const triple = TARGETS[target];
  const bin = join(ndk, 'toolchains', 'llvm', 'prebuilt', 'linux-x86_64', 'bin');
  const key = triple.replace(/-/g, '_');
  const clang = join(bin, `${triple}${MIN_SDK}-clang`);
  const next = {
    ...env,
    ANDROID_HOME: sdk,
    NDK_HOME: ndk,
    JAVA_HOME: java,
    [`CC_${key}`]: clang,
    [`CXX_${key}`]: `${clang}++`,
    [`AR_${key}`]: join(bin, 'llvm-ar'),
    [`RANLIB_${key}`]: join(bin, 'llvm-ranlib'),
    [`CARGO_TARGET_${key.toUpperCase()}_LINKER`]: clang,
  };
  delete next.RHYTHM_UPDATER_PUBKEY;
  delete next[VALIDATION_PROPERTY];
  if (validation) next[VALIDATION_PROPERTY] = 'true';
  // Only --no-push leaves server push out, whatever the shell exports.
  delete next[PUSH_PROPERTY];
  if (noPush) next[PUSH_PROPERTY] = 'false';
  // Gradle signs a release with the properties the script checked; a debug
  // build never sees them.
  delete next[SIGNING_ENV];
  if (signing) next[SIGNING_ENV] = signing.path;
  return next;
}

export function commandFor({ mode, target, extra, release = false }) {
  switch (mode) {
    case 'check':
      return ['cargo', ['clippy', '--locked', '-p', 'rhythm', '--target', TARGETS[target], '--', '-D', 'warnings']];
    case 'build':
      return ['npm', ['exec', 'tauri', '--', 'android', 'build', ...(release ? [] : ['--debug']), '--apk', '--target', target, '--ci']];
    case 'dev':
      return ['npm', ['exec', 'tauri', '--', 'android', 'dev', ...extra]];
    default:
      throw new Error(`No command for ${mode}`);
  }
}

// The signing properties file: SIGNING_ENV, else SIGNING_DIR/SIGNING_FILE in
// the home folder (the same default as app/build.gradle.kts).
export function signingPath(env, home = homedir()) {
  return resolve(env[SIGNING_ENV] || join(env.HOME || home, SIGNING_DIR, SIGNING_FILE));
}

// The Firebase app's values: FIREBASE_ENV, else beside the signing key in the
// home folder (the same default as settings.gradle).
export function firebasePath(env, home = homedir()) {
  return resolve(env[FIREBASE_ENV] || join(env.HOME || home, SIGNING_DIR, FIREBASE_FILE));
}

// Whether an APK of these options gets server push, as Gradle will decide it
// (settings.gradle also checks the values' form and stops on a bad one).
export function pushPlan(options, env, { exists = existsSync, home = homedir() } = {}) {
  const path = firebasePath(env, home);
  if (options.noPush) return { included: false, path, reason: '--no-push' };
  return exists(path) ? { included: true, path, reason: null } : { included: false, path, reason: `no ${path}` };
}

// java.util.Properties' plain form: key=value (or key: value) lines, # and ! comments.
export function parseProperties(text) {
  const values = {};
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith('#') || line.startsWith('!')) continue;
    const match = /^([^=:\s]+)\s*[=:\s]\s*(.*)$/.exec(line);
    if (match) values[match[1]] = match[2];
  }
  return values;
}

// What a release build signs with, resolved against the properties file's
// folder. Checks that the files exist; never reads the password.
export function readSigning(path, { read = readFileSync, exists = existsSync } = {}) {
  if (!exists(path)) {
    throw new Error(`No release signing properties at ${path}. The personal APK is signed with its one key, kept outside the repository (docs/ANDROID.md "The personal APK"): restore its folder from the backup, or run \`node scripts/android.mjs keygen\` once if no key exists yet; ${SIGNING_ENV} names another properties file.`);
  }
  const values = parseProperties(String(read(path, 'utf8')));
  const missing = SIGNING_KEYS.filter((key) => !values[key]);
  if (missing.length) throw new Error(`${path} does not name ${missing.join(', ')}.`);
  const folder = dirname(path);
  const signing = {
    path,
    storeFile: resolve(folder, values.storeFile),
    passwordFile: resolve(folder, values.storePasswordFile),
    keyAlias: values.keyAlias,
  };
  for (const file of [signing.storeFile, signing.passwordFile]) {
    if (!exists(file)) throw new Error(`${path} names ${file}, which does not exist.`);
  }
  return signing;
}

// The version a release build carries: the app's version and the Android
// versionCode, which only goes up (one more for every personal APK).
export function releaseVersion(root, { read = readFileSync } = {}) {
  const version = JSON.parse(String(read(join(root, 'src-tauri', 'tauri.conf.json'), 'utf8'))).version;
  const versionCode = JSON.parse(String(read(join(root, 'src-tauri', 'tauri.android.conf.json'), 'utf8'))).bundle?.android?.versionCode;
  if (!version) throw new Error('src-tauri/tauri.conf.json has no version.');
  if (!Number.isInteger(versionCode) || versionCode < 1) {
    throw new Error('src-tauri/tauri.android.conf.json needs bundle.android.versionCode, a whole number that goes up with every personal APK.');
  }
  return { version, versionCode };
}

export function releaseName({ version, versionCode }, target) {
  return `Rhythm-${version}-${versionCode}-${ABIS[target]}.apk`;
}

// The newest build-tools folder's tool (apksigner, aapt2).
export function buildTool(sdk, name, { exists = existsSync, list = readdirSync } = {}) {
  const root = join(sdk, 'build-tools');
  const versions = exists(root) ? list(root).filter((entry) => /^\d+(\.\d+)*$/.test(entry)).sort(byVersion) : [];
  const tool = versions.length ? join(root, versions.at(-1), name) : null;
  if (!tool || !exists(tool)) throw new Error(`${name} not found in ${root}; install the Android build-tools (docs/ANDROID.md).`);
  return tool;
}

// keygen's files beside the properties file, and keytool's arguments. The
// password goes to keytool only as a file (-storepass:file), never as an
// argument; a PKCS12 keystore uses the same password for its key.
export const KEY_ALIAS = 'rhythm';
export function keygenPlan(path, java) {
  const folder = dirname(path);
  const store = join(folder, 'rhythm-release.p12');
  const password = join(folder, 'rhythm-release.pass');
  const keytool = join(java, 'bin', 'keytool');
  return {
    folder,
    properties: path,
    store,
    password,
    generate: [keytool, ['-genkeypair', '-noprompt', '-keystore', store, '-storetype', 'PKCS12', '-storepass:file', password,
      '-keypass:file', password, '-alias', KEY_ALIAS, '-keyalg', 'RSA', '-keysize', '4096', '-validity', '10950',
      '-dname', 'CN=Rhythm, O=oh_my_rhythm']],
    list: [keytool, ['-list', '-v', '-keystore', store, '-storepass:file', password, '-alias', KEY_ALIAS]],
    // Relative to the properties file, so the folder can be restored anywhere.
    text: `# The personal APK's signing key (docs/ANDROID.md "The personal APK").\n# Back up this whole folder; without it the installed app cannot be updated.\nstoreFile=${basename(store)}\nstorePasswordFile=${basename(password)}\nkeyAlias=${KEY_ALIAS}\n`,
  };
}

// The certificate's SHA-256 fingerprint in keytool -list -v's output.
export function certificateDigest(listing) {
  return /SHA256:\s*([0-9A-F]{2}(?::[0-9A-F]{2}){31})/.exec(listing)?.[1] ?? null;
}

// What `clean` removes: the Android targets in Cargo's target directory and
// the Android project's build output (the .so copies in jniLibs too).
export function cleanPaths(env, root) {
  const targetDir = resolve(root, env.CARGO_TARGET_DIR || 'target');
  const android = join(root, 'src-tauri', 'gen', 'android');
  return [
    ...Object.values(TARGETS).map((triple) => join(targetDir, triple)),
    join(android, 'build'),
    join(android, '.gradle'),
    join(android, 'app', 'build'),
    join(android, 'push', 'build'),
    join(android, 'buildSrc', 'build'),
    join(android, 'buildSrc', '.gradle'),
    join(android, 'app', 'src', 'main', 'jniLibs'),
  ];
}

// Whether this process already holds the lock: flock(1) hands its locked file
// to the command it runs, so a script run under `flock <lock> …` (by hand, or
// by android-app-check.mjs) must not take it again on a new descriptor, which
// would wait for itself.
export function holdsLock(lock, fds = '/proc/self/fd') {
  try {
    return readdirSync(fds).some((fd) => {
      try { return readlinkSync(join(fds, fd)) === resolve(lock); } catch { return false; }
    });
  } catch {
    return false;
  }
}

export function freeBytes(path) {
  let current = resolve(path);
  while (!existsSync(current) && dirname(current) !== current) current = dirname(current);
  const stats = statfsSync(current);
  return stats.bavail * stats.bsize;
}

function run(command, args, env, { capture = false } = {}) {
  const result = spawnSync(command, args, { stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit', env, encoding: 'utf8' });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
  return result.stdout;
}

// Creates the personal signing key once (see keygenPlan). The folder is 0700
// and its files 0600; the password is random and only ever in its file.
function keygen(env) {
  const plan = keygenPlan(signingPath(env), locateToolchain(env).java);
  const present = [plan.properties, plan.store, plan.password].filter((path) => existsSync(path));
  if (present.length) {
    throw new Error(`A signing key is already set up (${present.join(', ')}). Keep using it: an APK signed with another key cannot update the installed app. Nothing was changed.`);
  }
  mkdirSync(plan.folder, { recursive: true, mode: 0o700 });
  chmodSync(plan.folder, 0o700);
  writeFileSync(plan.password, `${randomBytes(32).toString('base64')}\n`, { mode: 0o600, flag: 'wx' });
  const [keytool, args] = plan.generate;
  const made = spawnSync(keytool, args, { stdio: ['ignore', 'inherit', 'inherit'], env });
  if (made.error || made.status !== 0 || !existsSync(plan.store)) {
    // Nothing half made stays behind, so keygen can run again.
    rmSync(plan.password, { force: true });
    rmSync(plan.store, { force: true });
    throw made.error ?? new Error(`keytool failed (exit ${made.status}); nothing was kept.`);
  }
  chmodSync(plan.store, 0o600);
  writeFileSync(plan.properties, plan.text, { mode: 0o600, flag: 'wx' });
  const digest = certificateDigest(run(...plan.list, env, { capture: true }));
  console.log(`Signing key created in ${plan.folder}. Certificate SHA-256: ${digest ?? '(not found in keytool -list)'}`);
  console.log('Back up this folder now: without it no later APK can update the installed app (docs/ANDROID.md "The personal APK").');
}

// After a release build: the APK Gradle signed, checked with apksigner, and
// with --out copied as releaseName() beside its `shasum -a 256` line.
function stageRelease(options, root, toolchain, version, env) {
  const apk = join(root, RELEASE_APK);
  if (!existsSync(apk)) throw new Error(`The release build left no signed APK at ${apk}.`);
  const certificates = run(buildTool(toolchain.sdk, 'apksigner'), ['verify', '--print-certs', apk], env, { capture: true });
  const bytes = readFileSync(apk);
  let staged = apk;
  if (options.out) {
    const name = releaseName(version, options.target);
    staged = join(resolve(options.out), name);
    mkdirSync(dirname(staged), { recursive: true });
    copyFileSync(apk, staged);
    writeFileSync(`${staged}.sha256`, checksumLine(name, bytes).text);
  }
  console.log(`${staged}\n  ${statSync(staged).size} bytes, SHA-256 ${checksumLine(basename(staged), bytes).digest}\n${certificates.trim()}`);
}

export function main(argv, env = process.env, root = process.cwd(), { minFree = MIN_FREE_BYTES } = {}) {
  const options = parseArgs(argv);
  checkHost(process.platform, process.arch);
  if (options.mode === 'clean') {
    for (const path of cleanPaths(env, root)) rmSync(path, { recursive: true, force: true });
    return;
  }
  if (options.mode === 'keygen') {
    keygen(env);
    return;
  }
  // A release build checks its key, version and destination before anything builds.
  const signing = options.release ? readSigning(signingPath(env)) : null;
  const version = options.release ? releaseVersion(root) : null;
  if (options.out) {
    const staged = join(resolve(options.out), releaseName(version, options.target));
    if (existsSync(staged)) {
      throw new Error(`${staged} exists. A new personal APK needs a larger bundle.android.versionCode in src-tauri/tauri.android.conf.json.`);
    }
  }
  const disk = resolve(root, env.CARGO_TARGET_DIR || 'target');
  const free = freeBytes(disk);
  if (free < minFree) {
    throw new Error(`Not starting: ${(free / 1024 ** 3).toFixed(1)} GiB free for ${disk}; an Android build needs ${(minFree / 1024 ** 3).toFixed(1)} GiB.`);
  }
  const toolchain = locateToolchain(env);
  const toolchainEnv = buildEnv(env, toolchain, options.target, { ...options, signing });
  const lock = join(env.XDG_CACHE_HOME || join(env.HOME || homedir(), '.cache'), 'omr-android.lock');
  mkdirSync(dirname(lock), { recursive: true });
  const [command, args] = commandFor(options);
  if (options.mode === 'build') {
    const push = pushPlan(options, env);
    console.log(push.included
      ? `Server push: in this APK (the Firebase app's values from ${push.path}).`
      : `Server push: not in this APK (${push.reason}; docs/ANDROID.md "Server push").`);
  }
  if (options.release) {
    // An earlier release APK must not pass for this one.
    rmSync(join(root, RELEASE_APK), { force: true });
  }
  if (holdsLock(lock)) {
    run(command, args, toolchainEnv);
  } else {
    console.log(`Waiting for the Android lock (${lock}) if another build or emulator holds it.`);
    run('flock', [lock, command, ...args], toolchainEnv);
  }
  if (options.release) stageRelease(options, root, toolchain, version, toolchainEnv);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2));
}

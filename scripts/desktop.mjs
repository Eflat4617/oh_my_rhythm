import { spawnSync } from 'node:child_process';
import { mkdirSync, copyFileSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { checksumLine, remapFlags } from './release-common.mjs';
import { updaterSigningArgs } from './updater-signing.mjs';

function run(command, args, env = process.env) {
  const result = spawnSync(command, args, { stdio: 'inherit', env });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}

if (process.platform === 'win32') {
  const { desktop } = await import('./desktop-windows.mjs');
  desktop();
  process.exit(0);
}
// Linux x86_64 runs the development app and builds the personal-install .deb
// (docs/LINUX.md, DECISIONS D81, D82), with the pinned llama.cpp CPU build
// staged as on the other desktops.
if (process.platform === 'linux' && process.arch === 'x64') {
  const { desktop } = await import('./desktop-linux.mjs');
  desktop(process.argv.slice(2));
  process.exit(0);
}
if (process.platform !== 'darwin') {
  throw new Error('Rhythm desktop builds support macOS, Windows 11 x64 and Linux x86_64.');
}

const mode = process.argv[2] ?? 'dev';
const args = process.argv.slice(3);
const release = mode === 'build' && !args.includes('--debug');
const rust = spawnSync('rustc', ['-vV'], { encoding: 'utf8' });
if (rust.status !== 0) {
  throw new Error('Rust toolchain not found. Install Rust and put cargo/rustc on PATH.');
}
const target = rust.stdout.match(/host: (.+)/)?.[1]?.trim();
if (target !== 'aarch64-apple-darwin') {
  throw new Error('Rhythm macOS builds require Apple Silicon (aarch64-apple-darwin).');
}

// Release binaries embed source paths in panic locations. Map the builder's
// home, Cargo home and checkout to neutral prefixes so they do not leak.
// The last matching remap wins, so the more specific prefixes come later.
function releaseEnv() {
  const home = homedir();
  return remapFlags(process.env, [
    [home, '/home'],
    [process.env.CARGO_HOME ?? join(home, '.cargo'), '/cargo'],
    [resolve('.'), '/rhythm'],
  ]);
}
const env = release ? releaseEnv() : process.env;
// A default release build produces the distributable DMG. Custom bundle
// selections and --no-bundle builds are left alone.
const distribute = release && !args.some((arg) => arg === '--no-bundle' || arg.startsWith('--bundles') || arg === '-b');
// Checked before staging so a half-configured key fails fast.
// Tauri makes the updater archive only from an `app` target, which the
// committed DMG-only config otherwise builds and discards.
const signing = distribute ? updaterSigningArgs(process.env, { targets: ['app', 'dmg'] }) : null;

// The pinned, checksum-verified llama.cpp build is bundled as resources.
run(process.execPath, [join('scripts', 'stage-llama.mjs')]);
// Earlier bundles (other versions, validation builds, updater archives) must
// not sit next to the new artifact.
if (distribute) rmSync(join('target', 'release', 'bundle'), { recursive: true, force: true });
run('npm', ['exec', 'tauri', '--', mode, ...args, ...(signing ?? [])], env);

if (distribute) {
  const { version } = JSON.parse(readFileSync('src-tauri/tauri.conf.json', 'utf8'));
  const arch = target.split('-')[0];
  const name = `Rhythm_${version}_${arch}.dmg`;
  const bundle = join('target', 'release', 'bundle', 'dmg');
  const dmgs = readdirSync(bundle).filter((file) => file.endsWith('.dmg'));
  if (dmgs.length !== 1 || dmgs[0] !== name) {
    throw new Error(`Expected exactly ${name} in ${bundle}, found: ${dmgs.join(', ') || 'none'}`);
  }
  // The distribution folder holds exactly the files to publish.
  const output = join('target', 'release', 'distribution');
  rmSync(output, { recursive: true, force: true });
  mkdirSync(output, { recursive: true });
  copyFileSync(join(bundle, name), join(output, name));
  const { digest, text } = checksumLine(name, readFileSync(join(output, name)));
  writeFileSync(join(output, `${name}.sha256`), text);
  // The updater archive keeps Tauri's name: its signature binds the file name.
  const updater = signing ? ['Rhythm.app.tar.gz', 'Rhythm.app.tar.gz.sig'] : [];
  for (const file of updater) copyFileSync(join('target', 'release', 'bundle', 'macos', file), join(output, file));
  console.log(`Distribution files in ${output}:\n  ${name}\n  ${name}.sha256 (${digest})${updater.map((file) => `\n  ${file}`).join('')}`);
}

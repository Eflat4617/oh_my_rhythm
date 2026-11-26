// Linux x86_64: the development run (npm run desktop) and the personal-install
// .deb (npm run desktop:build), DECISIONS U34, D81, D82. Tauri's deb bundle
// lays out the app (/usr/bin/rhythm, the resources in /usr/lib/Rhythm with the
// pinned llama.cpp CPU build, the icons and the desktop entry rendered from
// src-tauri/linux/); this script then gives the package the fork's names:
// Tauri names the desktop entry after the product (Rhythm.desktop), and the
// notifications' desktop-entry hint and login startup's installed check need
// <identifier>.desktop (docs/LINUX.md "Install package"). It writes the control
// file (package ohmyrhythm, a Debian version, the dependencies below), the
// md5sums and normal file modes, checks the layout and rebuilds the package
// with dpkg-deb. No signing, repository or in-app update: a new .deb is
// installed over the old one.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, closeSync, existsSync, lstatSync, mkdirSync, openSync, readFileSync, readSync, readdirSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { basename, dirname, join, relative, resolve } from 'node:path';
import { checksumLine, remapFlags } from './release-common.mjs';

/** The Debian package (DECISIONS D22: the install names are the fork's, apart from upstream Rhythm's). */
export const PACKAGE = 'ohmyrhythm';
/** The distribution file's prefix, as D22 names installers. */
export const FILE_PREFIX = 'OhMyRhythm';
/** The hicolor sizes the package must hold (tauri.linux.conf.json's bundle.icon). */
export const ICON_SIZES = [32, 64, 128, 512];
// Ubuntu 26.04's packages (apt-cache policy, 2026-11-25), checked by installing the package in a
// clean ubuntu:26.04 container (docs/LINUX.md). The first thirteen are what dpkg-shlibdeps reads
// from the ELF files' NEEDED entries (the app: WebKitGTK, GTK, GLib, libsoup, cairo, gdk-pixbuf,
// D-Bus, OpenSSL and the C runtime; llama-server and its libraries: the C and C++ runtimes, OpenMP
// and OpenSSL); the build checks that list again when dpkg-shlibdeps is installed. The tray loads
// libayatana-appindicator3 at run time (core/tray_linux.rs), and procps gives /bin/ps and
// /bin/kill, which end a llama-server a killed app left behind (intelligence/runtime_linux.rs).
export const DEPENDS = [
  'libc6 (>= 2.39)',
  'libcairo2 (>= 1.10.0)',
  'libdbus-1-3 (>= 1.10)',
  'libgcc-s1 (>= 4.2)',
  'libgdk-pixbuf-2.0-0 (>= 2.36.9)',
  'libglib2.0-0t64 (>= 2.66.0)',
  'libgomp1 (>= 6)',
  'libgtk-3-0t64 (>= 3.22.4)',
  'libjavascriptcoregtk-4.1-0',
  'libsoup-3.0-0 (>= 3.0.3)',
  'libssl3t64 (>= 3.0.0)',
  'libstdc++6 (>= 12)',
  'libwebkit2gtk-4.1-0 (>= 2.41.90)',
  'libayatana-appindicator3-1',
  'procps',
];
/** A dependency's package names (the alternatives of `a (>= 1) | b`). */
const names = (dependency) => dependency.split('|').map((part) => part.trim().split(/[\s(]/)[0]);
// Debian's copyright file: where the licenses of the app and of what it bundles are.
const COPYRIGHT = `Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Rhythm (oh_my_rhythm fork)
Source: https://github.com/Hiyabye/Rhythm

Files: *
Copyright: Rhythm contributors
License: GPL-3.0-or-later
 The full text is in /usr/lib/Rhythm/licenses/Rhythm-GPL-3.0.txt and in
 /usr/share/common-licenses/GPL-3.
Comment: The licenses of the bundled font, llama.cpp, eclass-cli and the Rust
 crates that ask for their notice are in /usr/lib/Rhythm/licenses/; llama.cpp's
 own is also /usr/lib/Rhythm/llama/cpu/LICENSE.
`;
// Secret Service (DECISIONS D78) is a desktop service, not a library: GNOME has gnome-keyring, KDE
// kwallet6. Without one the app runs and says why it cannot keep a login, so it is recommended
// (installed by default, removable). xdg-utils opens links and attachments in other apps.
export const RECOMMENDS = ['gnome-keyring | kwallet6 | keepassxc', 'xdg-utils'];
// GNOME shows the tray only with the AppIndicator extension (DECISIONS D80); Ubuntu's comes with
// its GNOME session.
export const SUGGESTS = ['gnome-shell-ubuntu-extensions | gnome-shell-extension-appindicator'];
const MAINTAINER = 'oh_my_rhythm (personal build)';
const SUMMARY = 'Sogang University notices, Cybercampus, calendar and planner';
const DESCRIPTION = [
  'Rhythm keeps Sogang University notices, Cybercampus tasks, a calendar, the',
  'reading-room seats and a planner on this computer. This is the oh_my_rhythm',
  'fork\'s personal Linux build: it has no in-app update and no repository; a',
  'newer .deb is installed over it. Its data stays in',
  '~/.local/share/io.github.eflat4617.ohmyrhythm when the package is removed.',
];

function run(command, args, env = process.env) {
  const result = spawnSync(command, args, { stdio: 'inherit', env });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}

/**
 * The Debian version of a semantic version: a pre-release sorts before its release (`3.0.0-alpha.0` is
 * `3.0.0~alpha.0`, older than `3.0.0`). A hyphen has no place in a version without a Debian revision,
 * so the pre-release's own hyphens become dots.
 */
export function debianVersion(version) {
  const match = /^(\d+\.\d+\.\d+)(?:-([0-9A-Za-z.-]+))?(?:\+([0-9A-Za-z.-]+))?$/.exec(version);
  if (!match) throw new Error(`Not a semantic version: ${version}`);
  const [, release, pre, build] = match;
  return release + (pre ? '~' + pre.replaceAll('-', '.') : '') + (build ? '+' + build.replaceAll('-', '.') : '');
}

/** The distribution file for the app version (the version as the app reads it, no tilde for the shell). */
export const packageFile = (version) => `${FILE_PREFIX}_${version}_amd64.deb`;

/** The control file. */
export function control({ version, installedSize }) {
  return [
    `Package: ${PACKAGE}`,
    `Version: ${debianVersion(version)}`,
    'Architecture: amd64',
    `Maintainer: ${MAINTAINER}`,
    `Installed-Size: ${installedSize}`,
    `Depends: ${DEPENDS.join(', ')}`,
    `Recommends: ${RECOMMENDS.join(', ')}`,
    `Suggests: ${SUGGESTS.join(', ')}`,
    'Section: education',
    'Priority: optional',
    `Description: ${SUMMARY}`,
    ...DESCRIPTION.map((line) => ` ${line}`),
  ].join('\n') + '\n';
}

/** The keys of a desktop entry's [Desktop Entry] group (first value of each). */
export function desktopEntry(text) {
  const entry = {};
  let group = null;
  for (const raw of text.split('\n')) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    if (line.startsWith('[')) { group = line; continue; }
    const at = line.indexOf('=');
    if (group !== '[Desktop Entry]' || at < 0) continue;
    const key = line.slice(0, at).trim();
    if (!(key in entry)) entry[key] = line.slice(at + 1).trim();
  }
  return entry;
}

function walk(root, visit, from = root) {
  for (const name of readdirSync(from).sort()) {
    const path = join(from, name);
    const stat = lstatSync(path);
    visit(path, stat);
    if (stat.isDirectory()) walk(root, visit, path);
  }
}

/** Whether a file name is a shared library's (`libggml.so.0`, `libllama-server-impl.so`). */
const sharedLibrary = (name) => /\.so(\.\d+)*$/.test(name);
/** The mode a packaged file gets: 0755 for programs, 0644 for everything else, shared libraries too (Debian policy). */
export const packagedMode = (name, mode) => ((mode & 0o111) !== 0 && !sharedLibrary(name) ? 0o755 : 0o644);

/** Every directory 0755, every file as packagedMode says (Tauri keeps the umask's group write). */
export function normalizeModes(root) {
  chmodSync(root, 0o755);
  walk(root, (path, stat) => {
    if (stat.isSymbolicLink()) return;
    chmodSync(path, stat.isDirectory() ? 0o755 : packagedMode(basename(path), stat.mode));
  });
}

/**
 * The packages dpkg-shlibdeps says the package's ELF files need (null without the tool or without ELF
 * files, as in the script's own tests). The bundled llama.cpp libraries are the package's own.
 */
export function shlibsPackages(root, { productName, shlibdeps = 'dpkg-shlibdeps' }) {
  const llama = join(root, 'usr', 'lib', productName, 'llama', 'cpu');
  const elf = [];
  for (const folder of [join(root, 'usr', 'bin'), llama]) {
    if (!existsSync(folder)) continue;
    for (const name of readdirSync(folder)) {
      const path = join(folder, name);
      if (!lstatSync(path).isFile()) continue;
      const head = Buffer.alloc(4);
      const handle = openSync(path, 'r');
      readSync(handle, head, 0, 4, 0);
      closeSync(handle);
      if (head.toString('latin1') === '\x7fELF') elf.push(path);
    }
  }
  if (!elf.length) return null;
  // dpkg-shlibdeps wants a source tree: a debian/control of one binary package beside the files.
  const work = join(dirname(root), `${basename(root)}.shlibs`);
  rmSync(work, { recursive: true, force: true });
  mkdirSync(join(work, 'debian'), { recursive: true });
  writeFileSync(join(work, 'debian', 'control'), `Source: ${PACKAGE}\n\nPackage: ${PACKAGE}\nArchitecture: amd64\n`);
  const result = spawnSync(shlibdeps, ['--ignore-missing-info', '-O', `-l${llama}`, ...elf], { cwd: work, encoding: 'utf8' });
  rmSync(work, { recursive: true, force: true });
  if (result.error?.code === 'ENOENT') return null;
  const line = result.stdout?.split('\n').find((text) => text.startsWith('shlibs:Depends='));
  if (result.status !== 0 || !line) throw new Error(`dpkg-shlibdeps failed:\n${result.stderr}`);
  return line.slice('shlibs:Depends='.length).split(',').flatMap(names).filter(Boolean);
}

/** DEBIAN/md5sums for the package's files. */
export function md5sums(root) {
  const lines = [];
  walk(root, (path, stat) => {
    const name = relative(root, path);
    if (!stat.isFile() || name === 'DEBIAN' || name.startsWith('DEBIAN/')) return;
    lines.push(`${createHash('md5').update(readFileSync(path)).digest('hex')}  ${name}`);
  });
  return lines.join('\n') + '\n';
}

/** Installed-Size in KiB: each file rounded up, one per directory, as dpkg-gencontrol counts. */
export function installedSize(root) {
  let kib = 0;
  walk(root, (path, stat) => {
    const name = relative(root, path);
    if (name === 'DEBIAN' || name.startsWith('DEBIAN/')) return;
    kib += stat.isFile() ? Math.ceil(stat.size / 1024) : 1;
  });
  return kib;
}

/**
 * What is wrong with the package tree at root (an empty list when nothing is): the executable, the
 * desktop entry under the identifier's name with the keys X2 and X3 rely on, the icons, every
 * bundled resource of tauri.conf.json and every file of the staged llama.cpp build with its mode.
 */
export function problems(root, { config, binary, staged }) {
  const found = [];
  const { productName, identifier } = config;
  const file = (path) => existsSync(join(root, path)) && lstatSync(join(root, path)).isFile();
  const mode = (path) => lstatSync(join(root, path)).mode & 0o7777;
  const exe = join('usr', 'bin', binary);
  if (!file(exe)) found.push(`no ${exe}`);
  else if (mode(exe) !== 0o755) found.push(`${exe} is ${mode(exe).toString(8)}, not 755`);
  const applications = join('usr', 'share', 'applications');
  const entries = existsSync(join(root, applications)) ? readdirSync(join(root, applications)).sort() : [];
  if (entries.join() !== `${identifier}.desktop`) found.push(`${applications} holds ${JSON.stringify(entries)}, not only ${identifier}.desktop`);
  if (entries.includes(`${identifier}.desktop`)) {
    const entry = desktopEntry(readFileSync(join(root, applications, `${identifier}.desktop`), 'utf8'));
    const expected = {
      Type: 'Application', Name: productName, Exec: binary, Icon: binary, Terminal: 'false',
      // GTK's Wayland app_id is the program name: GNOME ties the window to this entry through it.
      StartupWMClass: binary, 'X-GNOME-UsesNotifications': 'true',
    };
    for (const [key, value] of Object.entries(expected)) {
      if (entry[key] !== value) found.push(`the desktop entry's ${key} is ${JSON.stringify(entry[key])}, not ${JSON.stringify(value)}`);
    }
    for (const key of ['Comment', 'Categories']) if (!entry[key]) found.push(`the desktop entry has no ${key}`);
  }
  for (const size of ICON_SIZES) {
    const icon = join('usr', 'share', 'icons', 'hicolor', `${size}x${size}`, 'apps', `${binary}.png`);
    if (!file(icon)) found.push(`no ${icon}`);
  }
  const copyright = join('usr', 'share', 'doc', PACKAGE, 'copyright');
  if (!file(copyright)) found.push(`no ${copyright}`);
  const resources = join('usr', 'lib', productName);
  for (const destination of Object.values(config.bundle?.resources ?? {})) {
    const path = join(resources, destination);
    if (!existsSync(join(root, path))) found.push(`no resource ${path}`);
  }
  const llama = join(resources, 'llama', 'cpu');
  for (const name of readdirSync(staged)) {
    const source = lstatSync(join(staged, name));
    const path = join(llama, name);
    if (!file(path)) { found.push(`no ${path}`); continue; }
    if (lstatSync(join(root, path)).size !== source.size) found.push(`${path} differs from the staged file`);
    const wanted = packagedMode(name, source.mode);
    if (mode(path) !== wanted) found.push(`${path} is ${mode(path).toString(8)}, not ${wanted.toString(8)}`);
  }
  if (!file(join(llama, 'llama-server'))) found.push(`no ${join(llama, 'llama-server')}`);
  walk(root, (path, stat) => {
    const name = relative(root, path);
    if (name === 'DEBIAN' || name.startsWith('DEBIAN/')) return;
    if (!name.startsWith('usr')) found.push(`${name} is outside /usr`);
    if (!stat.isSymbolicLink() && (stat.mode & 0o7022) !== 0) found.push(`${name} is ${(stat.mode & 0o7777).toString(8)}`);
  });
  return found;
}

/** Turns Tauri's .deb into the distributed one at `output`. */
export function repackage({ tauriDeb, output, config, staged, binary = 'rhythm', dpkgDeb = 'dpkg-deb', validate = 'desktop-file-validate', shlibdeps = 'dpkg-shlibdeps' }) {
  const work = `${output}.root`;
  rmSync(work, { recursive: true, force: true });
  run(dpkgDeb, ['--raw-extract', tauriDeb, work]);
  const tauriControl = readdirSync(join(work, 'DEBIAN')).sort();
  if (tauriControl.join() !== 'control,md5sums') throw new Error(`Tauri's package has control files this script does not carry over: ${tauriControl.join(', ')}`);
  rmSync(join(work, 'DEBIAN'), { recursive: true });
  const applications = join(work, 'usr', 'share', 'applications');
  const tauriEntry = join(applications, `${config.productName}.desktop`);
  if (existsSync(tauriEntry)) renameSync(tauriEntry, join(applications, `${config.identifier}.desktop`));
  // Debian's copyright file, with the licenses' places.
  mkdirSync(join(work, 'usr', 'share', 'doc', PACKAGE), { recursive: true });
  writeFileSync(join(work, 'usr', 'share', 'doc', PACKAGE, 'copyright'), COPYRIGHT);
  normalizeModes(work);
  const found = problems(work, { config, binary, staged });
  // A library the binaries started to need since the list above was written.
  const needed = shlibsPackages(work, { productName: config.productName, shlibdeps });
  const declared = new Set(DEPENDS.flatMap(names));
  for (const name of needed ?? []) if (!declared.has(name)) found.push(`dpkg-shlibdeps needs ${name}, which DEPENDS does not name`);
  if (found.length) throw new Error(`The package would be wrong:\n  ${found.join('\n  ')}`);
  const entry = join(applications, `${config.identifier}.desktop`);
  const checked = spawnSync(validate, [entry], { encoding: 'utf8' });
  if (!checked.error && checked.status !== 0) throw new Error(`desktop-file-validate rejects the entry:\n${checked.stdout}${checked.stderr}`);
  mkdirSync(join(work, 'DEBIAN'), { mode: 0o755 });
  writeFileSync(join(work, 'DEBIAN', 'md5sums'), md5sums(work), { mode: 0o644 });
  writeFileSync(join(work, 'DEBIAN', 'control'), control({ version: config.version, installedSize: installedSize(work) }), { mode: 0o644 });
  run(dpkgDeb, ['--root-owner-group', '--build', work, output]);
  rmSync(work, { recursive: true, force: true });
}

// Release binaries embed source paths in panic locations; map the builder's
// home, Cargo home and checkout to neutral prefixes (the last match wins).
function releaseEnv(env) {
  const home = homedir();
  return remapFlags(env, [
    [home, '/home'],
    [env.CARGO_HOME ?? join(home, '.cargo'), '/cargo'],
    [resolve('.'), '/rhythm'],
  ]);
}

export function desktop(argv, env = process.env) {
  const [mode = 'dev', ...rest] = argv;
  if (mode === 'dev') {
    run(process.execPath, [join('scripts', 'stage-llama.mjs')]);
    run('npm', ['exec', 'tauri', '--', 'dev', ...rest]);
    return;
  }
  if (mode !== 'build') throw new Error(`Unknown mode ${mode}: Linux runs dev (npm run desktop) or build (npm run desktop:build).`);
  const rust = spawnSync('rustc', ['-vV'], { encoding: 'utf8' });
  if (rust.status !== 0) throw new Error('Rust toolchain not found. Install Rust and put cargo/rustc on PATH.');
  const host = rust.stdout.match(/host: (.+)/)?.[1]?.trim();
  if (host !== 'x86_64-unknown-linux-gnu') throw new Error(`The Linux package is built on x86_64-unknown-linux-gnu, not ${host}.`);
  // DECISIONS D82: no updater on Linux, so no updater key either (updater::IN_APP_UPDATES ignores one).
  if (env.TAURI_SIGNING_PRIVATE_KEY || env.RHYTHM_UPDATER_PUBKEY) {
    throw new Error('Linux packages have no in-app update (DECISIONS D82): unset TAURI_SIGNING_PRIVATE_KEY and RHYTHM_UPDATER_PUBKEY.');
  }
  const release = !rest.includes('--debug');
  // A default release build produces the distributable .deb; custom bundle selections and
  // --no-bundle builds are left alone.
  const distribute = release && !rest.some((arg) => arg === '--no-bundle' || arg.startsWith('--bundles') || arg === '-b');
  // The pinned, checksum-verified llama.cpp CPU build is bundled as resources (DECISIONS D81). Without
  // it build.rs gives Tauri an empty folder and the package would quietly have no local AI.
  run(process.execPath, [join('scripts', 'stage-llama.mjs')]);
  const staged = join('src-tauri', 'binaries', 'llama', 'cpu');
  for (const name of ['llama-server', 'LICENSE']) {
    if (!existsSync(join(staged, name))) throw new Error(`${join(staged, name)} is missing after staging; run node scripts/stage-llama.mjs and see why it failed.`);
  }
  const target = resolve(env.CARGO_TARGET_DIR || 'target');
  const bundle = join(target, 'release', 'bundle', 'deb');
  // Earlier packages (other versions) must not sit next to the new one.
  if (distribute) rmSync(bundle, { recursive: true, force: true });
  run('npm', ['exec', 'tauri', '--', 'build', ...rest], release ? releaseEnv(env) : env);
  if (!distribute) return;

  const config = JSON.parse(readFileSync(join('src-tauri', 'tauri.conf.json'), 'utf8'));
  const tauriName = `${config.productName}_${config.version}_amd64.deb`;
  const debs = readdirSync(bundle).filter((file) => file.endsWith('.deb'));
  if (debs.length !== 1 || debs[0] !== tauriName) throw new Error(`Expected exactly ${tauriName} in ${bundle}, found: ${debs.join(', ') || 'none'}`);
  // The distribution folder holds exactly the files to hand over.
  const output = join(target, 'release', 'distribution');
  rmSync(output, { recursive: true, force: true });
  mkdirSync(output, { recursive: true });
  const name = packageFile(config.version);
  repackage({ tauriDeb: join(bundle, tauriName), output: join(output, name), config, staged });
  const { digest, text } = checksumLine(name, readFileSync(join(output, name)));
  writeFileSync(join(output, `${name}.sha256`), text);
  console.log(`Distribution files in ${output}:\n  ${name}\n  ${name}.sha256 (${digest})\nInstall: sudo apt install ${join(output, name)}`);
  return basename(name);
}

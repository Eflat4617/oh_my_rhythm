import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chmodSync, mkdtempSync, mkdirSync, writeFileSync, readFileSync, readdirSync, rmSync, existsSync, statSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const script = new URL('../scripts/desktop.mjs', import.meta.url).href;
// The committed desktop entry template as Tauri renders it for the binary `rhythm`.
const desktopEntry = readFileSync(new URL('../src-tauri/linux/io.github.eflat4617.ohmyrhythm.desktop', import.meta.url), 'utf8')
  .replaceAll('{{exec}}', 'rhythm').replaceAll('{{icon}}', 'rhythm');
// These tests substitute locally authored executables, never Cargo/Tauri/toolchain installs.
function build({ platform = 'darwin', arch = 'arm64', stageStatus = 0, argv = ['build', '--debug'], env: extraEnv = {}, setup, inspect } = {}) {
  const root = mkdtempSync(join(tmpdir(), 'rhythm-desktop-test-'));
  try {
    mkdirSync(join(root, 'bin'));
    mkdirSync(join(root, 'src-tauri'));
    writeFileSync(join(root, 'src-tauri/tauri.conf.json'), JSON.stringify({ version: '9.8.7' }));
    // Stand-in for the llama.cpp staging script: records the call, never downloads.
    mkdirSync(join(root, 'scripts'));
    writeFileSync(join(root, 'scripts/stage-llama.mjs'), `import { appendFileSync } from 'node:fs';
appendFileSync(process.env.TEST_LOG, JSON.stringify(['stage-llama']) + '\\n');
process.exit(${stageStatus});
`);
    setup?.(root);
    const mock = `#!${process.execPath}
import { appendFileSync, chmodSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { basename, dirname, join } from 'node:path';
const command = basename(process.argv[1]);
appendFileSync(process.env.TEST_LOG, JSON.stringify([command, ...process.argv.slice(2)]) + '\\n');
if (command === 'npm') appendFileSync(process.env.TEST_LOG + '.env', JSON.stringify([command, process.env.CARGO_ENCODED_RUSTFLAGS ?? null, process.env.RHYTHM_UPDATER_PUBKEY ?? null]) + '\\n');
if (command === 'rustc') console.log('host: ' + process.env.TEST_RUST_HOST);
// Stand-in for Tauri's Linux deb bundle: its layout with the umask's group write, built by the real dpkg-deb.
if (command === 'npm' && process.env.TEST_PLATFORM === 'linux' && process.argv.includes('build') && !process.argv.includes('--debug') && !process.argv.includes('--no-bundle')) {
  const tree = 'target/release/bundle/deb/Rhythm_9.8.7_amd64/data';
  const put = (path, content, mode = 0o664) => {
    if (process.env.TEST_DROP && path.endsWith(process.env.TEST_DROP)) return;
    mkdirSync(dirname(join(tree, path)), { recursive: true });
    writeFileSync(join(tree, path), content);
    chmodSync(join(tree, path), mode);
  };
  put('usr/bin/rhythm', 'app', 0o775);
  const staged = 'src-tauri/binaries/llama/cpu';
  for (const name of readdirSync(staged)) put('usr/lib/Rhythm/llama/cpu/' + name, readFileSync(join(staged, name)), statSync(join(staged, name)).mode & 0o777);
  put('usr/lib/Rhythm/licenses/Rhythm-GPL-3.0.txt', 'gpl');
  for (const size of [32, 64, 128, 512]) put('usr/share/icons/hicolor/' + size + 'x' + size + '/apps/rhythm.png', 'png');
  put('usr/share/applications/Rhythm.desktop', process.env.TEST_DESKTOP_ENTRY);
  put('DEBIAN/control', 'Package: rhythm\\nVersion: 9.8.7\\nArchitecture: amd64\\nMaintainer: github\\nDescription: (none)\\n', 0o644);
  put('DEBIAN/md5sums', '', 0o644);
  const built = spawnSync('dpkg-deb', ['--root-owner-group', '--build', tree, 'target/release/bundle/deb/Rhythm_9.8.7_amd64.deb'], { encoding: 'utf8' });
  if (built.status !== 0) { console.error(built.stderr); process.exit(1); }
}
// Stand-in for a default Tauri release bundle.
else if (command === 'npm' && process.argv.includes('build') && !process.argv.includes('--debug')) {
  mkdirSync('target/release/bundle/dmg', { recursive: true });
  writeFileSync('target/release/bundle/dmg/Rhythm_9.8.7_aarch64.dmg', 'final-dmg');
  // Like Tauri, the updater archive needs both the flag and an app target.
  const config = process.argv.includes('--config') ? JSON.parse(process.argv[process.argv.indexOf('--config') + 1]) : {};
  if (config.bundle?.createUpdaterArtifacts && config.bundle.targets?.includes('app')) {
    mkdirSync('target/release/bundle/macos', { recursive: true });
    writeFileSync('target/release/bundle/macos/Rhythm.app.tar.gz', 'updater-archive');
    writeFileSync('target/release/bundle/macos/Rhythm.app.tar.gz.sig', 'updater-signature');
  }
}
`;
    // .mjs source keeps the stub independent of the temporary directory's package type.
    const source = join(root, 'mock.mjs');
    for (const command of ['rustc', 'npm']) {
      writeFileSync(join(root, 'bin', command), `#!/bin/sh\nexec "${process.execPath}" "${source}" "$0" "$@"\n`, { mode: 0o755 });
    }
    // The wrapper forwards command name as argv[2].
    writeFileSync(source, mock.replace('process.argv[1]', 'process.argv[2]').replace('slice(2)', 'slice(3)'));
    const host = platform === 'linux' ? 'x86_64-unknown-linux-gnu' : arch === 'arm64' ? 'aarch64-apple-darwin' : 'x86_64-apple-darwin';
    const env = { ...process.env, TAURI_SIGNING_PRIVATE_KEY: '', RHYTHM_UPDATER_PUBKEY: '', CARGO_TARGET_DIR: join(root, 'target'), TEST_PLATFORM: platform, TEST_DESKTOP_ENTRY: desktopEntry, ...extraEnv, PATH: `${join(root, 'bin')}:${process.env.PATH}`, TEST_LOG: join(root, 'calls'), TEST_RUST_HOST: host };
    const result = spawnSync(process.execPath, ['--input-type=module', '-e', `
      Object.defineProperty(process, 'platform', { value: ${JSON.stringify(platform)} });
      Object.defineProperty(process, 'arch', { value: ${JSON.stringify(arch)} });
      process.argv = [process.execPath, 'desktop.mjs', ...${JSON.stringify(argv)}];
      await import(${JSON.stringify(script)});
    `], { cwd: root, env, encoding: 'utf8' });
    const read = (file) => existsSync(file) ? readFileSync(file, 'utf8').trim().split('\n').filter(Boolean).map(JSON.parse) : [];
    return { ...result, calls: read(join(root, 'calls')), envs: read(join(root, 'calls.env')), ...inspect?.(root) };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

const options = { skip: process.platform === 'win32' ? 'POSIX command stubs' : false };
test('builds stage the pinned llama.cpp build before invoking Tauri', options, () => {
  const result = build();
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls.map(([command]) => command), ['rustc', 'stage-llama', 'npm']);
  assert.deepEqual(result.calls.at(-1), ['npm', 'exec', 'tauri', '--', 'build', '--debug']);
});
test('failed staging never invokes Tauri', options, () => {
  const result = build({ stageStatus: 1 });
  assert.notEqual(result.status, 0);
  assert.ok(!result.calls.some(([command]) => command === 'npm'));
});
// Windows hosts route to scripts/desktop-windows.mjs (tests/desktop-windows.test.mjs).
test('unsupported build hosts are rejected before staging or Tauri', options, () => {
  for (const platform of ['linux', 'freebsd']) {
    const result = build({ platform });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /support macOS, Windows 11 x64 and Linux x86_64/);
    assert.deepEqual(result.calls, []);
  }
  const intel = build({ arch: 'x64' });
  assert.notEqual(intel.status, 0);
  assert.match(intel.stderr, /require Apple Silicon/);
  assert.ok(!intel.calls.some(([command]) => command !== 'rustc'));
});
test('Linux x86_64 runs the development app after staging the llama.cpp build', options, () => {
  const dev = build({ platform: 'linux', arch: 'x64', argv: ['dev'] });
  assert.equal(dev.status, 0, dev.stderr);
  assert.deepEqual(dev.calls, [['stage-llama'], ['npm', 'exec', 'tauri', '--', 'dev']]);
  const failed = build({ platform: 'linux', arch: 'x64', argv: ['dev'], stageStatus: 1 });
  assert.notEqual(failed.status, 0);
  assert.deepEqual(failed.calls, [['stage-llama']]);
});

// DECISIONS D82: npm run desktop:build on Linux makes one .deb.
const hasDpkg = spawnSync('dpkg-deb', ['--version']).status === 0;
const linuxPackage = { skip: process.platform === 'win32' ? 'POSIX command stubs' : !hasDpkg && 'needs dpkg-deb' };
const forkConfig = { productName: 'Rhythm', version: '9.8.7', identifier: 'io.github.eflat4617.ohmyrhythm', bundle: { resources: { '../LICENSE': 'licenses/Rhythm-GPL-3.0.txt', 'binaries/llama/': 'llama/' } } };
// The staged llama.cpp CPU build (scripts/stage-llama.mjs) and the fork's config in the test's checkout.
function linuxCheckout(root, { staged = ['llama-server', 'LICENSE', 'libllama.so.0'] } = {}) {
  writeFileSync(join(root, 'src-tauri/tauri.conf.json'), JSON.stringify(forkConfig));
  mkdirSync(join(root, 'src-tauri/binaries/llama/cpu'), { recursive: true });
  for (const name of staged) {
    writeFileSync(join(root, 'src-tauri/binaries/llama/cpu', name), name);
    chmodSync(join(root, 'src-tauri/binaries/llama/cpu', name), name === 'LICENSE' ? 0o644 : 0o755);
  }
}
const dpkg = (...args) => spawnSync('dpkg-deb', args, { encoding: 'utf8' }).stdout;
test('a Linux release build makes one .deb with the fork\'s names, dependencies and modes', linuxPackage, () => {
  const result = build({
    platform: 'linux', arch: 'x64', argv: ['build'],
    setup: (root) => {
      linuxCheckout(root);
      // Stale output from earlier builds must not survive.
      mkdirSync(join(root, 'target/release/bundle/deb'), { recursive: true });
      writeFileSync(join(root, 'target/release/bundle/deb/Rhythm_0.9.2_amd64.deb'), 'old');
    },
    inspect: (root) => {
      const output = join(root, 'target/release/distribution');
      const deb = join(output, 'OhMyRhythm_9.8.7_amd64.deb');
      return {
        distribution: readdirSync(output).sort(),
        checksum: readFileSync(join(output, 'OhMyRhythm_9.8.7_amd64.deb.sha256'), 'utf8'),
        digest: createHash('sha256').update(readFileSync(deb)).digest('hex'),
        fields: Object.fromEntries(['Package', 'Version', 'Architecture', 'Depends', 'Recommends', 'Suggests'].map((field) => [field, dpkg('--field', deb, field).trim()])),
        contents: dpkg('--contents', deb),
        md5sums: spawnSync('sh', ['-c', 'dpkg-deb --ctrl-tarfile "$1" | tar -xOf - ./md5sums', 'sh', deb], { encoding: 'utf8' }).stdout,
      };
    },
  });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls.map(([command]) => command), ['rustc', 'stage-llama', 'npm']);
  assert.deepEqual(result.calls.at(-1), ['npm', 'exec', 'tauri', '--', 'build']);
  // Release builds remap the builder's paths, as on macOS.
  assert.ok(result.envs.at(-1)[1].split('\x1f').includes(`--remap-path-prefix=${homedir()}=/home`));
  assert.deepEqual(result.distribution, ['OhMyRhythm_9.8.7_amd64.deb', 'OhMyRhythm_9.8.7_amd64.deb.sha256']);
  assert.equal(result.checksum, `${result.digest}  OhMyRhythm_9.8.7_amd64.deb\n`);
  assert.equal(result.fields.Package, 'ohmyrhythm');
  assert.equal(result.fields.Version, '9.8.7');
  assert.equal(result.fields.Architecture, 'amd64');
  const depends = result.fields.Depends.split(', ').map((dependency) => dependency.split(' ')[0]);
  for (const name of ['libwebkit2gtk-4.1-0', 'libgtk-3-0t64', 'libayatana-appindicator3-1', 'libssl3t64', 'libgomp1', 'procps']) {
    assert.ok(depends.includes(name), name);
  }
  // Secret Service is a desktop service the app can do without (it says why): recommended, not required.
  assert.ok(!/keyring|kwallet/.test(result.fields.Depends));
  assert.match(result.fields.Recommends, /gnome-keyring \| kwallet6/);
  assert.match(result.fields.Suggests, /appindicator/);
  const line = (path) => result.contents.split('\n').find((entry) => entry.endsWith(' ./' + path)) ?? '';
  // The desktop entry carries the identifier (notifications' desktop-entry hint, login startup's check).
  assert.match(line('usr/share/applications/io.github.eflat4617.ohmyrhythm.desktop'), /^-rw-r--r-- root\/root /);
  assert.equal(line('usr/share/applications/Rhythm.desktop'), '');
  assert.match(line('usr/bin/rhythm'), /^-rwxr-xr-x root\/root /);
  assert.match(line('usr/lib/Rhythm/llama/cpu/llama-server'), /^-rwxr-xr-x root\/root /);
  // Shared libraries are 0644 (Debian policy); the loader needs no execute bit.
  assert.match(line('usr/lib/Rhythm/llama/cpu/libllama.so.0'), /^-rw-r--r-- root\/root /);
  assert.match(line('usr/share/doc/ohmyrhythm/copyright'), /^-rw-r--r-- root\/root /);
  // Tauri kept the umask's group write; the package has normal modes.
  assert.match(line('usr/lib/Rhythm/llama/cpu/LICENSE'), /^-rw-r--r-- root\/root /);
  assert.match(line('usr/share/icons/hicolor/512x512/apps/rhythm.png'), /^-rw-r--r-- root\/root /);
  assert.ok(!result.contents.split('\n').some((entry) => /^.....w/.test(entry)), result.contents);
  assert.match(result.md5sums, /^[0-9a-f]{32} {2}usr\/share\/applications\/io\.github\.eflat4617\.ohmyrhythm\.desktop$/m);
  assert.ok(!result.md5sums.includes('Rhythm.desktop'));
});
test('a Linux package missing a staged llama.cpp file is refused', linuxPackage, () => {
  const result = build({
    platform: 'linux', arch: 'x64', argv: ['build'], env: { TEST_DROP: 'libllama.so.0' }, setup: linuxCheckout,
    inspect: (root) => ({ distributed: existsSync(join(root, 'target/release/distribution/OhMyRhythm_9.8.7_amd64.deb')) }),
  });
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /The package would be wrong:\n {2}no usr\/lib\/Rhythm\/llama\/cpu\/libllama\.so\.0/);
  assert.equal(result.distributed, false);
});
test('a Linux build stops before Tauri without a staged llama.cpp build or with an updater key', options, () => {
  const unstaged = build({ platform: 'linux', arch: 'x64', argv: ['build'], setup: (root) => linuxCheckout(root, { staged: [] }) });
  assert.notEqual(unstaged.status, 0);
  assert.match(unstaged.stderr, /llama-server is missing after staging/);
  assert.deepEqual(unstaged.calls.map(([command]) => command), ['rustc', 'stage-llama']);
  const failed = build({ platform: 'linux', arch: 'x64', argv: ['build'], stageStatus: 1, setup: linuxCheckout });
  assert.notEqual(failed.status, 0);
  assert.deepEqual(failed.calls.map(([command]) => command), ['rustc', 'stage-llama']);
  for (const env of [{ TAURI_SIGNING_PRIVATE_KEY: 'disposable-private' }, { RHYTHM_UPDATER_PUBKEY: 'disposable-public' }]) {
    const keyed = build({ platform: 'linux', arch: 'x64', argv: ['build'], env, setup: linuxCheckout });
    assert.notEqual(keyed.status, 0);
    assert.match(keyed.stderr, /no in-app update \(DECISIONS D82\)/);
    assert.deepEqual(keyed.calls.map(([command]) => command), ['rustc']);
  }
  // Other bundles and --no-bundle leave the distribution folder alone.
  const native = build({ platform: 'linux', arch: 'x64', argv: ['build', '--no-bundle'], setup: linuxCheckout, inspect: (root) => ({ distributed: existsSync(join(root, 'target/release/distribution')) }) });
  assert.equal(native.status, 0, native.stderr);
  assert.equal(native.distributed, false);
});
test('Linux package versions sort a pre-release before its release', async () => {
  const { debianVersion, packageFile } = await import('../scripts/desktop-linux.mjs');
  assert.equal(debianVersion('3.0.0-alpha.0'), '3.0.0~alpha.0');
  assert.equal(debianVersion('3.0.0'), '3.0.0');
  assert.equal(debianVersion('3.1.0-rc-1+build-7'), '3.1.0~rc.1+build.7');
  assert.throws(() => debianVersion('3.0'), /Not a semantic version/);
  // The file keeps the app's version: no tilde for the shell to read.
  assert.equal(packageFile('3.0.0-alpha.0'), 'OhMyRhythm_3.0.0-alpha.0_amd64.deb');
  if (spawnSync('dpkg', ['--version']).status !== 0) return;
  const order = ['3.0.0-alpha.0', '3.0.0-alpha.1', '3.0.0-beta.0', '3.0.0-rc.1', '3.0.0', '3.0.1-alpha.0', '3.0.1'].map(debianVersion);
  for (let index = 1; index < order.length; index += 1) {
    assert.equal(spawnSync('dpkg', ['--compare-versions', order[index - 1], 'lt', order[index]]).status, 0, `${order[index - 1]} < ${order[index]}`);
  }
});
test('the Linux layout check names what a package lacks', async () => {
  const { problems, normalizeModes } = await import('../scripts/desktop-linux.mjs');
  const root = mkdtempSync(join(tmpdir(), 'rhythm-deb-layout-'));
  try {
    const staged = join(root, 'staged');
    mkdirSync(staged);
    writeFileSync(join(staged, 'llama-server'), 'server');
    chmodSync(join(staged, 'llama-server'), 0o755);
    const tree = join(root, 'tree');
    const put = (path, content = 'x', mode = 0o644) => { mkdirSync(join(tree, path, '..'), { recursive: true }); writeFileSync(join(tree, path), content); chmodSync(join(tree, path), mode); };
    put('usr/bin/rhythm', 'app', 0o755);
    put('usr/lib/Rhythm/llama/cpu/llama-server', 'server', 0o755);
    put('usr/lib/Rhythm/licenses/Rhythm-GPL-3.0.txt');
    for (const size of [32, 64, 128, 512]) put(`usr/share/icons/hicolor/${size}x${size}/apps/rhythm.png`);
    put('usr/share/applications/io.github.eflat4617.ohmyrhythm.desktop', desktopEntry);
    put('usr/share/doc/ohmyrhythm/copyright');
    normalizeModes(tree);
    const check = () => problems(tree, { config: forkConfig, binary: 'rhythm', staged });
    assert.deepEqual(check(), []);
    // Each is a reason the package is refused.
    put('usr/share/applications/io.github.eflat4617.ohmyrhythm.desktop', desktopEntry.replace('StartupWMClass=rhythm', 'StartupWMClass=Rhythm').replace('X-GNOME-UsesNotifications=true\n', ''));
    put('usr/share/applications/Rhythm.desktop', desktopEntry);
    put('usr/lib/Rhythm/llama/cpu/llama-server', 'server', 0o644);
    put('usr/share/icons/hicolor/64x64/apps/rhythm.png', 'x', 0o664);
    rmSync(join(tree, 'usr/share/icons/hicolor/512x512'), { recursive: true });
    assert.deepEqual(check(), [
      'usr/share/applications holds ["Rhythm.desktop","io.github.eflat4617.ohmyrhythm.desktop"], not only io.github.eflat4617.ohmyrhythm.desktop',
      'the desktop entry\'s StartupWMClass is "Rhythm", not "rhythm"',
      'the desktop entry\'s X-GNOME-UsesNotifications is undefined, not "true"',
      'no usr/share/icons/hicolor/512x512/apps/rhythm.png',
      'usr/lib/Rhythm/llama/cpu/llama-server is 644, not 755',
      'usr/share/icons/hicolor/64x64/apps/rhythm.png is 664',
    ]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
test('the committed Linux bundle config: a deb, the desktop entry template and standard icon sizes', () => {
  const linux = JSON.parse(readFileSync(new URL('../src-tauri/tauri.linux.conf.json', import.meta.url), 'utf8'));
  assert.deepEqual(linux.bundle.targets, ['deb']);
  assert.equal(linux.bundle.linux.deb.desktopTemplate, 'linux/io.github.eflat4617.ohmyrhythm.desktop');
  // The first PNG stays the window icon Tauri picks (32x32, as before).
  assert.equal(linux.bundle.icon[0], 'icons/32x32.png');
  const sizes = linux.bundle.icon.map((icon) => {
    const png = readFileSync(new URL(`../src-tauri/${icon}`, import.meta.url));
    assert.ok(!icon.includes('@2x'), icon);
    return [png.readUInt32BE(16), png.readUInt32BE(20)];
  });
  assert.deepEqual(sizes, [[32, 32], [64, 64], [128, 128], [512, 512]]);
  const entry = Object.fromEntries(desktopEntry.split('\n').filter((line) => line.includes('=')).map((line) => line.split(/=(.*)/s).slice(0, 2)));
  assert.equal(entry.Name, 'Rhythm');
  assert.equal(entry.Exec, 'rhythm');
  assert.equal(entry.StartupWMClass, 'rhythm');
  assert.equal(entry['X-GNOME-UsesNotifications'], 'true');
  assert.match(entry.Comment, /[가-힣]/);
});
test('Linux bundles the llama.cpp resource like the other desktops', () => {
  const read = (name) => JSON.parse(readFileSync(new URL(`../src-tauri/${name}`, import.meta.url), 'utf8'));
  const linux = read('tauri.linux.conf.json');
  assert.equal(linux.bundle?.resources?.['binaries/llama/'], undefined);
  assert.equal(read('tauri.conf.json').bundle.resources['binaries/llama/'], 'llama/');
  // Without staging, build.rs gives tauri-build an empty folder on Linux only.
  const buildScript = readFileSync(new URL('../src-tauri/build.rs', import.meta.url), 'utf8');
  assert.match(buildScript, /CARGO_CFG_TARGET_OS"\)\.as_deref\(\) == Ok\("linux"\)[\s\S]*create_dir_all\("binaries\/llama"\)/);
});
test('release builds remap local source paths for the app build', options, () => {
  const result = build({ argv: ['build'] });
  assert.equal(result.status, 0, result.stderr);
  for (const [command, flags] of result.envs) {
    const parts = flags.split('\x1f');
    assert.ok(parts.includes(`--remap-path-prefix=${homedir()}=/home`), command);
    assert.ok(parts.some((flag) => flag.startsWith('--remap-path-prefix=') && flag.endsWith('=/cargo')), command);
    assert.ok(parts.some((flag) => flag.startsWith('--remap-path-prefix=') && flag.endsWith('=/rhythm')), command);
  }
  // Debug builds keep real paths for local debugging.
  const debug = build();
  assert.deepEqual(debug.envs.map(([, flags]) => flags), debug.envs.map(() => process.env.CARGO_ENCODED_RUSTFLAGS ?? null));
});
test('release builds publish only the fresh DMG and its checksum', options, () => {
  const result = build({
    argv: ['build'],
    setup: (root) => {
      // Stale output from earlier builds must not survive.
      mkdirSync(join(root, 'target/release/bundle/dmg'), { recursive: true });
      writeFileSync(join(root, 'target/release/bundle/dmg/Rhythm_0.9.2_aarch64.dmg'), 'old');
      mkdirSync(join(root, 'target/release/bundle/macos'), { recursive: true });
      writeFileSync(join(root, 'target/release/bundle/macos/Rhythm.app.tar.gz'), 'old');
      mkdirSync(join(root, 'target/release/distribution'), { recursive: true });
      writeFileSync(join(root, 'target/release/distribution/Rhythm_0.9.2_aarch64.dmg'), 'old');
    },
    inspect: (root) => ({
      distribution: readdirSync(join(root, 'target/release/distribution')).sort(),
      checksum: readFileSync(join(root, 'target/release/distribution/Rhythm_9.8.7_aarch64.dmg.sha256'), 'utf8'),
      staleBundle: existsSync(join(root, 'target/release/bundle/macos/Rhythm.app.tar.gz')),
    }),
  });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.distribution, ['Rhythm_9.8.7_aarch64.dmg', 'Rhythm_9.8.7_aarch64.dmg.sha256']);
  const digest = createHash('sha256').update('final-dmg').digest('hex');
  assert.equal(result.checksum, `${digest}  Rhythm_9.8.7_aarch64.dmg\n`);
  assert.equal(result.staleBundle, false);
});
test('custom bundle selections do not produce distribution files', options, () => {
  const result = build({ argv: ['build', '--no-bundle'], inspect: (root) => ({ distributed: existsSync(join(root, 'target/release/distribution')) }) });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.distributed, false);
});
test('a signing key adds exactly the updater archive and its signature', options, () => {
  const result = build({
    argv: ['build'],
    env: { TAURI_SIGNING_PRIVATE_KEY: 'disposable-private', RHYTHM_UPDATER_PUBKEY: 'disposable-public' },
    inspect: (root) => ({ distribution: readdirSync(join(root, 'target/release/distribution')).sort() }),
  });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.distribution, ['Rhythm.app.tar.gz', 'Rhythm.app.tar.gz.sig', 'Rhythm_9.8.7_aarch64.dmg', 'Rhythm_9.8.7_aarch64.dmg.sha256']);
  const tauri = result.calls.at(-1);
  assert.deepEqual(tauri.slice(0, 6), ['npm', 'exec', 'tauri', '--', 'build', '--config']);
  assert.deepEqual(JSON.parse(tauri[6]), { bundle: { targets: ['app', 'dmg'], createUpdaterArtifacts: true }, plugins: { updater: { pubkey: 'disposable-public' } } });
  // option_env! compiles the same key into the app.
  assert.equal(result.envs.at(-1)[2], 'disposable-public');
});
test('a half-configured updater key fails before staging', options, () => {
  for (const env of [{ TAURI_SIGNING_PRIVATE_KEY: 'disposable-private' }, { RHYTHM_UPDATER_PUBKEY: 'disposable-public' }]) {
    const result = build({ argv: ['build'], env });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /needs both TAURI_SIGNING_PRIVATE_KEY and RHYTHM_UPDATER_PUBKEY/);
    assert.deepEqual(result.calls.map(([command]) => command), ['rustc']);
  }
});
test('non-distribution builds never request updater artifacts', options, () => {
  const env = { TAURI_SIGNING_PRIVATE_KEY: 'disposable-private', RHYTHM_UPDATER_PUBKEY: 'disposable-public' };
  for (const argv of [['build', '--debug'], ['build', '--bundles', 'app'], ['build', '--no-bundle']]) {
    const result = build({ argv, env });
    assert.equal(result.status, 0, result.stderr);
    assert.ok(!result.calls.at(-1).includes('--config'), argv.join(' '));
  }
});
// The one-line installer the download page serves (curl … | sh, docs/LINUX.md): sh must parse it.
test('the Linux installer script parses as POSIX sh', options, () => {
  const result = spawnSync('sh', ['-n', fileURLToPath(new URL('../scripts/install-linux.sh', import.meta.url))], { encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr);
});

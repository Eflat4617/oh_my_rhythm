import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// Tauri generates an `allow-<command>` permission for every command declared in
// the app manifest (`src-tauri/build.rs`), and a capability grants a window only
// the permissions it lists. Playwright mocks IPC, so it cannot detect a window
// that lacks a command permission; these checks are what catch that drift.
const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const read = (path) => readFileSync(join(root, path), 'utf8');

// Rust function names from the `generate_handler!` list: the authoritative set
// of callable commands.
function registeredCommands() {
  const source = read('src-tauri/src/lib.rs');
  const block = /generate_handler!\[([\s\S]*?)\]\)/.exec(source);
  assert.ok(block, 'generate_handler! list not found in src-tauri/src/lib.rs');
  return block[1].split('\n').map((line) => line.trim().replace(/,$/, '')).filter(Boolean)
    .map((entry) => entry.split('::').pop());
}

// The manifest declares the commands Tauri generates permissions for. A command
// missing here has no permission, so no window can invoke it.
function manifestCommands() {
  const source = read('src-tauri/build.rs');
  const block = /let commands: &\[&str\] = &\[([\s\S]*?)\];/.exec(source);
  assert.ok(block, 'app manifest command list not found in src-tauri/build.rs');
  assert.match(source, /app_manifest\(/, 'src-tauri/build.rs must pass an app_manifest to tauri_build');
  return [...block[1].matchAll(/"([^"]*)"/g)].map((match) => match[1]);
}

function capabilities() {
  const dir = join(root, 'src-tauri/capabilities');
  return readdirSync(dir).filter((name) => name.endsWith('.json')).map((name) => {
    const file = `src-tauri/capabilities/${name}`;
    return { file, ...JSON.parse(read(file)) };
  });
}

// A capability entry is either an app command permission (`allow-foo-bar`,
// slugified from `foo_bar`) or a core/plugin permission (`dialog:allow-open`).
const pluginPermission = /^[a-z-]+:/;

function appCommands(capability) {
  return capability.permissions
    .filter((permission) => !pluginPermission.test(permission))
    .map((permission) => {
      const match = /^(?:allow|deny)-(.+)$/.exec(permission);
      assert.ok(match, `${capability.file}: ${permission} is neither a core/plugin permission nor allow-*/deny-*`);
      return match[1].replace(/-/g, '_');
    });
}

function pluginPermissions(capability) {
  return capability.permissions.filter((permission) => pluginPermission.test(permission));
}

function sourceFiles() {
  const files = [];
  const walk = (dir) => {
    for (const entry of readdirSync(join(root, dir), { withFileTypes: true })) {
      const path = `${dir}/${entry.name}`;
      if (entry.isDirectory()) walk(path);
      else if (/\.(svelte|ts)$/.test(entry.name)) files.push(path);
    }
  };
  walk('src');
  return files;
}

// Commands are always passed to `invoke` (directly or through a helper) as
// string literals, so every registered name in a literal is a used command.
function commandsIn(file) {
  const source = read(file);
  return [...new Set([...source.matchAll(/(['"`])([a-z][a-z0-9_]*)\1/g)].map((match) => match[2]))];
}

// The mini window mounts only this component (`src/main.ts`), so its commands
// are the literals reachable through its imports.
function miniWindowFiles() {
  const files = new Set();
  const visit = (file) => {
    if (files.has(file)) return;
    files.add(file);
    const source = read(file);
    for (const match of source.matchAll(/(?:from|import)\s+'(\.[^']+)'/g)) {
      const base = resolve(join(root, dirname(file)), match[1]);
      const target = ['', '.ts', '.svelte', '/index.ts'].map((suffix) => base + suffix)
        .find((candidate) => existsSync(candidate) && !candidate.endsWith('/'));
      assert.ok(target, `${file}: cannot resolve ${match[1]}`);
      visit(target.slice(root.length + 1));
    }
  };
  visit('src/lib/StudiumMini.svelte');
  return files;
}

// The phone app (PHASE6-PLAN §2.9) runs the same screens in its one window but
// has no mini window, tray, login startup or update install, and no folder to
// reveal an attachment in (it opens or saves one through the document picker),
// so the mobile capability grants the main window's commands without these.
const desktopOnly = ['studium_open_mini', 'lifecycle_set_close_to_background', 'lifecycle_set_start_hidden',
  'lifecycle_set_launch_at_login', 'updater_install', 'updater_restart', 'archive_reveal_resource'];
// The other way round for app commands, by the phone module that alone names
// them and refuses each call off the phone, so no desktop screen reaches them;
// they refuse on the desktop too, so only mobile grants them. phone-files.ts:
// the phone's file paths through the document picker and what a restore left
// on the phone (PHASE6-PLAN §2.6, DECISIONS D62, D73, D74; the desktop has file
// dialogs). phone-system.ts: 백그라운드 계속 실행 and the app's pages of
// Android's settings (PHASE6-PLAN §2.4, B33; the desktop has its tray).
// phone-push.ts: 서버에서 휴대폰 알림 받기 (PHASE8-PLAN §2.6, N5, C36; the
// desktop hears from the server while it is open).
const phoneModules = {
  'src/lib/phone-files.ts': ['files_export_target', 'files_export', 'files_import', 'files_view_resource',
    'files_save_resource', 'backup_previous_data', 'backup_remove_previous_data'],
  'src/lib/phone-system.ts': ['background_status', 'background_set', 'android_open_settings'],
  'src/lib/phone-push.ts': ['device_sync_push_status', 'device_sync_push_set', 'device_sync_push_opened'],
};
const phoneOnlyCommands = Object.values(phoneModules).flat();
// The phone takes files through those commands, never the dialog plugin's pickers.
const desktopOnlyPlugins = ['dialog:allow-open', 'dialog:allow-save'];
const desktopPlatforms = ['linux', 'macOS', 'windows'];
// The other way round: plugin permissions only the phone grants. The back
// button's listener (`onBackButtonPress`, src/lib/back.ts through App.svelte)
// is registered only on the phone; the desktop never listens to it.
const phoneOnly = ['core:app:allow-register-listener', 'core:app:allow-remove-listener'];

const registered = registeredCommands();
const capabilityFiles = capabilities();
const miniFiles = miniWindowFiles();
const mainFiles = sourceFiles().filter((file) => !miniFiles.has(file));
const windows = {
  main: { files: mainFiles, capability: 'default', without: phoneOnlyCommands },
  'studium-mini': { files: [...miniFiles], capability: 'studium-mini' },
  'main (phone)': { files: mainFiles, capability: 'mobile', without: desktopOnly },
};

function commandsByWindow(label) {
  const { files, without = [] } = windows[label];
  return new Set(files.flatMap(commandsIn).filter((name) => registered.includes(name) && !without.includes(name)));
}

test('the app manifest declares exactly the registered commands', () => {
  const manifest = manifestCommands();
  assert.equal(new Set(manifest).size, manifest.length, 'duplicate command in the app manifest');
  assert.deepEqual([...manifest].sort(), [...registered].sort());
  assert.equal(new Set(registered).size, registered.length, 'duplicate command in generate_handler!');
});

test('capabilities only grant registered commands and known plugin permissions', () => {
  for (const capability of capabilityFiles) {
    for (const command of appCommands(capability)) {
      assert.ok(registered.includes(command), `${capability.file}: ${command} is not a registered command`);
    }
    for (const permission of pluginPermissions(capability)) {
      assert.match(permission, /^(core|dialog|opener|updater|autostart|single-instance):/,
        `${capability.file}: unexpected plugin permission ${permission}`);
    }
  }
});

test('each window grants exactly the commands its own code invokes', () => {
  for (const [label, { capability }] of Object.entries(windows)) {
    const granted = new Set(appCommands(capabilityFiles.find((entry) => entry.identifier === capability)));
    const used = commandsByWindow(label);
    assert.deepEqual([...used].filter((command) => !granted.has(command)).sort(), [],
      `${label}: invoked commands are missing from the ${capability} capability`);
    assert.deepEqual([...granted].filter((command) => !used.has(command)).sort(), [],
      `${label}: the ${capability} capability grants commands this window never invokes`);
  }
});

test('desktop capabilities never apply to the phone, and the phone grants nothing desktop-only', () => {
  // A capability without `platforms` applies everywhere, Android included.
  for (const capability of capabilityFiles) {
    assert.ok(Array.isArray(capability.platforms) && capability.platforms.length > 0,
      `${capability.file} must name its platforms`);
  }
  for (const identifier of ['default', 'studium-mini']) {
    const capability = capabilityFiles.find((entry) => entry.identifier === identifier);
    assert.deepEqual([...capability.platforms].sort(), desktopPlatforms, capability.file);
  }
  const mobile = capabilityFiles.find((entry) => entry.identifier === 'mobile');
  assert.ok(mobile, 'src-tauri/capabilities/mobile.json is missing');
  assert.deepEqual(mobile.platforms, ['android']);
  assert.deepEqual(mobile.windows, ['main']);
  const granted = new Set(appCommands(mobile));
  // The list itself must name commands the main window really invokes.
  const mainCommands = new Set(mainFiles.flatMap(commandsIn).filter((name) => registered.includes(name)));
  for (const command of desktopOnly) {
    assert.ok(mainCommands.has(command), `${command} is no longer a main window command`);
    assert.ok(!granted.has(command), `mobile must not grant ${command}`);
  }
  for (const command of ['studium_close_mini', 'studium_mini_status', 'studium_mini_set_on_top', 'studium_mini_show_main']) {
    assert.ok(!granted.has(command), `mobile must not grant ${command}`);
  }
  const desktopPlugins = new Set(pluginPermissions(capabilityFiles.find((entry) => entry.identifier === 'default')));
  for (const permission of pluginPermissions(mobile)) {
    assert.doesNotMatch(permission, /^(updater|autostart|single-instance):/, permission);
    assert.ok(!desktopOnlyPlugins.includes(permission), `mobile must not grant ${permission}`);
    if (phoneOnly.includes(permission)) continue;
    assert.ok(desktopPlugins.has(permission), `mobile grants ${permission}, which the main window does not`);
  }
  // The phone-only list names what the phone grants and its code uses, and no desktop window has it.
  for (const permission of phoneOnly) {
    assert.ok(pluginPermissions(mobile).includes(permission), `mobile must grant ${permission}`);
    for (const capability of capabilityFiles.filter((entry) => entry.identifier !== 'mobile')) {
      assert.ok(!capability.permissions.includes(permission), `${capability.file} must not grant ${permission}`);
    }
  }
  assert.ok(mainFiles.some((file) => /\bonBackButtonPress\b/.test(read(file))), 'the phone shell no longer listens to the back button');
});

test('phone-only commands are the phone\'s alone, and only their phone module invokes them', () => {
  const mobile = new Set(appCommands(capabilityFiles.find((entry) => entry.identifier === 'mobile')));
  const desktopCapabilities = capabilityFiles.filter((entry) => entry.identifier !== 'mobile');
  assert.equal(new Set(phoneOnlyCommands).size, phoneOnlyCommands.length, 'a phone-only command is listed twice');
  for (const [phoneFile, commands] of Object.entries(phoneModules)) {
    for (const command of commands) {
      assert.ok(registered.includes(command), `${command} is not a registered command`);
      assert.ok(mobile.has(command), `mobile must grant ${command}`);
      for (const capability of desktopCapabilities) {
        assert.ok(!appCommands(capability).includes(command), `${capability.file} must not grant ${command}`);
      }
      assert.deepEqual(mainFiles.filter((file) => commandsIn(file).includes(command)), [phoneFile],
        `${command} must be invoked from ${phoneFile} alone`);
    }
    assert.ok(!miniFiles.has(phoneFile), `the mini window must not reach ${phoneFile}`);
    // Every call in the module refuses off the phone before it invokes anything.
    const source = read(phoneFile);
    assert.match(source, /function phoneOnly\(\) \{[^}]*if \(!isAndroid\) throw/, `${phoneFile} must refuse off the phone`);
    const calls = source.match(/\binvoke(?:<[^>]*>)?\(/g) ?? [];
    assert.equal(calls.length, commands.length, `${phoneFile} invokes each of its phone-only commands once`);
    assert.equal((source.match(/^  phoneOnly\(\);$/gm) ?? []).length, calls.length, `each call in ${phoneFile} starts with phoneOnly()`);
  }
  for (const capability of desktopCapabilities.filter((entry) => entry.identifier === 'default')) {
    for (const permission of desktopOnlyPlugins) assert.ok(capability.permissions.includes(permission), `${capability.file} keeps ${permission}`);
  }
});

test('the mini window cannot reach the main window authority', () => {
  const mini = new Set(appCommands(capabilityFiles.find((entry) => entry.identifier === 'studium-mini')));
  for (const command of ['backup_restore', 'set_extension', 'save_settings', 'cybercampus_save_login',
    'ai_install', 'ai_remove', 'archive_purge']) {
    assert.ok(!mini.has(command), `studium-mini must not grant ${command}`);
  }
});

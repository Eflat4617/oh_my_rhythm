import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { classify } from '../scripts/ci-changes.mjs';

const none = { frontend: false, rust: false, packaging: false, worker: false, android: false };
const all = { frontend: true, rust: true, packaging: true, worker: true, android: true };

test('documentation-only changes run no jobs', () => {
  assert.deepEqual(classify(['README.md', 'AGENTS.md', 'docs/ROADMAP.md', 'PRODUCT.md']), none);
});

test('markdown never runs the Rust or packaging jobs', () => {
  assert.deepEqual(classify(['crates/sources/src/certificates/README.md', 'crates/sources/src/fixtures/README.md']), none);
  // Still a frontend change: tests/ and scripts/ hold Node test inputs.
  assert.deepEqual(classify(['scripts/NOTES.md']), { ...none, frontend: true });
  // A real Rust change in the same diff still runs Rust.
  assert.deepEqual(classify(['crates/sources/src/fixtures/README.md', 'src-tauri/src/lib.rs']), { ...none, frontend: true, rust: true, android: true });
});

test('markdown the Rust build compiles in runs the Rust job', () => {
  // The planner's LLM prompts are read through include_str!.
  assert.deepEqual(classify(['crates/planner/llm/prompts/decomposition/v4.md']), { ...none, rust: true, android: true });
  assert.deepEqual(classify(['crates/planner/llm/README.md']), none);
});

test('each area selects only its own jobs', () => {
  assert.deepEqual(classify(['src/App.svelte', 'tests/ui/archive.spec.ts']), { ...none, frontend: true });
  assert.deepEqual(classify(['playwright.screenshots.config.ts']), { ...none, frontend: true });
  assert.deepEqual(classify(['src-tauri/src/lib.rs']), { ...none, frontend: true, rust: true, android: true });
  assert.deepEqual(classify(['src-tauri/vendor/mac-usernotifications/src/lib.rs']), { ...none, rust: true, android: true });
  assert.deepEqual(classify(['src-tauri/vendor/mac-usernotifications/Cargo.toml']), { ...none, rust: true, android: true });
  assert.deepEqual(classify(['crates/sources/src/parser.rs']), { ...none, rust: true, android: true });
  assert.deepEqual(classify(['crates/sources/src/fixtures/main-detail.json']), { ...none, rust: true, android: true });
  assert.deepEqual(classify(['crates/sources/Cargo.toml']), { ...none, rust: true, packaging: true, android: true });
  assert.deepEqual(classify(['Cargo.lock']), { ...none, rust: true, packaging: true, android: true });
  assert.deepEqual(classify(['scripts/desktop.mjs']), { ...none, frontend: true, packaging: true });
  // The feed's Rust tests verify the Android background check's committed feed (B33).
  assert.deepEqual(classify(['scripts/fixtures/check-feed/v2/manifest.json']), { ...none, frontend: true, rust: true, packaging: true });
  for (const file of ['src-tauri/tauri.conf.json', 'src-tauri/tauri.windows.conf.json', 'src-tauri/tauri.linux.conf.json',
    'src-tauri/tauri.android.conf.json']) {
    // tests/desktop*.test.mjs and tests/android.test.mjs read the Tauri configs.
    assert.deepEqual(classify([file]), { ...none, frontend: true, rust: true, packaging: true, android: true }, file);
  }
  // The Linux .deb's desktop entry template: tests/desktop.test.mjs reads it and Tauri's deb bundle renders it.
  assert.deepEqual(classify(['src-tauri/linux/io.github.eflat4617.ohmyrhythm.desktop']), { ...none, frontend: true, rust: true, packaging: true, android: true });
  assert.deepEqual(classify(['scripts/desktop-linux.mjs']), { ...none, frontend: true, packaging: true });
  assert.deepEqual(classify(['LICENSE']), { ...none, packaging: true });
  assert.deepEqual(classify(['assets/licenses/chrono-LICENSE.txt']), { ...none, rust: true, packaging: true, android: true });
  assert.equal(classify(['rust-toolchain.toml']).rust, true);
  for (const file of ['worker/src/index.ts', 'worker/test/index.test.mjs', 'worker/package-lock.json', 'worker/wrangler.toml']) {
    assert.deepEqual(classify([file]), { ...none, worker: true }, file);
  }
});

test('the device sync crate runs the Rust job', () => {
  // Its golden wire texts are JSON, NDJSON and text read through include_str!,
  // and the app will build it in, so its manifest is a packaging input too.
  for (const file of ['crates/device-sync/src/merge.rs', 'crates/device-sync/tests/golden/batch.json',
    'crates/device-sync/tests/golden/changes.ndjson', 'crates/device-sync/tests/golden/changes-query.txt',
    'crates/device-sync/clippy.toml']) {
    assert.deepEqual(classify([file]), { ...none, rust: true, android: true }, file);
  }
  assert.deepEqual(classify(['crates/device-sync/Cargo.toml']), { ...none, rust: true, packaging: true, android: true });
  assert.deepEqual(classify(['docs/SYNC.md']), none);
});

test('the sync server crate runs the Rust job', () => {
  // Its API tests read the device sync crate's golden texts through
  // include_str!, the binary's tests read its systemd unit the same way, and
  // the workspace builds it on every platform.
  for (const file of ['crates/sync-server/src/store.rs', 'crates/sync-server/src/main.rs',
    'crates/sync-server/src/maintenance.rs', 'crates/sync-server/tests/api.rs',
    'crates/sync-server/tests/cli.rs', 'crates/sync-server/tests/maintenance.rs',
    'crates/sync-server/deploy/rhythm-sync-server.service', 'crates/sync-server/clippy.toml']) {
    assert.deepEqual(classify([file]), { ...none, rust: true, android: true }, file);
  }
  assert.deepEqual(classify(['crates/sync-server/Cargo.toml']), { ...none, rust: true, packaging: true, android: true });
});

test('the headless core runs the Rust jobs', () => {
  // The headless job (PHASE8-PLAN §2.1) runs on the Rust flag: the core's
  // windowless state, its host, runtime and secret slot are app-crate files.
  for (const file of ['src-tauri/src/state.rs', 'src-tauri/src/state/tests.rs', 'src-tauri/src/host.rs',
    'src-tauri/src/runtime.rs', 'src-tauri/src/secrets.rs', 'src-tauri/src/headless.rs',
    'src-tauri/src/headless/tests.rs', 'src-tauri/src/headless/e2e_tests.rs',
    'src-tauri/src/device_sync/link.rs']) {
    assert.deepEqual(classify([file]), { ...none, rust: true, android: true }, file);
  }
  // The core host a server runs per account, and the supervisor's side of
  // its link.
  for (const file of ['crates/core-host/src/main.rs', 'crates/core-host/src/link.rs',
    'crates/sync-server/src/accounts/cores.rs', 'crates/sync-server/tests/cores.rs',
    'crates/device-sync/src/wire/core_link.rs']) {
    assert.deepEqual(classify([file]), { ...none, rust: true, android: true }, file);
  }
  assert.deepEqual(classify(['crates/core-host/Cargo.toml']), { ...none, rust: true, packaging: true, android: true });
  // The features live in the crate's manifest, a packaging input too.
  assert.deepEqual(classify(['src-tauri/Cargo.toml']), { ...none, rust: true, packaging: true, android: true });
});

test('frontend files read by Rust tests also run the Rust jobs', () => {
  for (const file of ['src/lib/UpdaterSettings.svelte']) {
    assert.deepEqual(classify([file]), { ...none, frontend: true, rust: true }, file);
  }
  // Windows CI runs its PowerShell scripts before the Rust tests.
  assert.equal(classify(['scripts/stage-vc-runtime.ps1']).rust, true);
  for (const file of ['scripts/stage-llama.mjs', 'scripts/llama-cpp.json']) {
    assert.deepEqual(classify([file]), { ...none, frontend: true, rust: true, packaging: true }, file);
  }
});

test('the Android job runs for the app, its crates and the Android project', () => {
  for (const file of ['src-tauri/gen/android/app/src/main/AndroidManifest.xml',
    'src-tauri/gen/android/app/build.gradle.kts', 'src-tauri/gen/android/gradle.properties',
    'src-tauri/icons/android/mipmap-hdpi/ic_launcher.png', 'src-tauri/capabilities/mobile.json']) {
    assert.equal(classify([file]).android, true, file);
  }
  for (const file of ['scripts/android.mjs', 'scripts/android-app-check.mjs', 'scripts/release-common.mjs', 'package.json', 'package-lock.json', 'crates/planner/app/src/lib.rs']) {
    assert.equal(classify([file]).android, true, file);
  }
  // The Android script's test is a Node test: the frontend job runs it.
  assert.deepEqual(classify(['tests/android.test.mjs']), { ...none, frontend: true });
  // Neither the frontend alone nor the Worker builds an APK.
  assert.equal(classify(['src/App.svelte']).android, false);
  assert.equal(classify(['worker/src/index.ts']).android, false);
  assert.deepEqual(classify(['docs/ANDROID.md', 'docs/agents/android.md']), none);
  // Markdown in the Android project builds nothing, though the Node tests read that folder.
  assert.deepEqual(classify(['src-tauri/gen/android/README.md']), { ...none, frontend: true });
  // tests/android.test.mjs reads the Android project, its icons and the icon source.
  for (const file of ['src-tauri/gen/android/app/src/main/AndroidManifest.xml', 'src-tauri/icons/android/values/ic_launcher_background.xml',
    'assets/branding/beat.svg']) {
    assert.equal(classify([file]).frontend, true, file);
  }
});

test('the command permission check runs for every file it reads', () => {
  // tests/capabilities.test.mjs compares the registered commands, the app
  // manifest and the capability files, so a change to any of them must run the
  // frontend job that holds the check.
  for (const file of ['src-tauri/build.rs', 'src-tauri/src/lib.rs', 'src-tauri/capabilities/default.json',
    'src-tauri/capabilities/studium-mini.json', 'src-tauri/capabilities/mobile.json']) {
    assert.equal(classify([file]).frontend, true, file);
  }
  // Other Rust paths keep the Rust-only behavior.
  assert.equal(classify(['src-tauri/src/commands.rs']).frontend, false);
});

test('the UI tests run when the platforms\' sentences they read change', () => {
  // tests/ui/android-fixture.ts and linux-fixture.ts read src-tauri/src/platform_support.rs.
  assert.deepEqual(classify(['src-tauri/src/platform_support.rs']), { ...none, frontend: true, rust: true, android: true });
  // android-fixture.ts also reads files.rs, and linux-fixture.ts intelligence/runtime_linux.rs.
  for (const file of ['src-tauri/src/files.rs', 'src-tauri/src/intelligence/runtime_linux.rs']) {
    assert.equal(classify([file]).frontend, true, file);
    assert.equal(classify([file]).rust, true, file);
  }
  assert.equal(classify(['src-tauri/src/intelligence/server.rs']).frontend, false);
});

test('workflow changes and unknown change sets run everything', () => {
  assert.deepEqual(classify(['.github/workflows/ci.yml']), all);
  assert.deepEqual(classify(['.github/actions/windows-build-tools/action.yml']), all);
  assert.deepEqual(classify(null), all);
});

test('pull requests never build packages', () => {
  assert.deepEqual(classify(['Cargo.lock'], { pullRequest: true }), { ...none, rust: true, android: true });
  assert.deepEqual(classify(null, { pullRequest: true }), { ...all, packaging: false });
});

const script = join(dirname(fileURLToPath(import.meta.url)), '..', 'scripts', 'ci-changes.mjs');
function run(cwd, env) {
  const output = join(cwd, 'github-output');
  writeFileSync(output, '');
  execFileSync(process.execPath, [script], { cwd, env: { ...process.env, GITHUB_OUTPUT: output, ...env }, stdio: 'pipe' });
  return Object.fromEntries(readFileSync(output, 'utf8').trim().split('\n').map((line) => {
    const [name, value] = line.split('=');
    return [name, value === 'true'];
  }));
}

test('pull requests diff the merge commit against the current base, not older base history', () => {
  const root = mkdtempSync(join(tmpdir(), 'rhythm-ci-changes-'));
  try {
    const git = (...args) => execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.com', ...args], { cwd: root, stdio: 'pipe', encoding: 'utf8' });
    const commit = (file, message) => {
      mkdirSync(dirname(join(root, file)), { recursive: true });
      writeFileSync(join(root, file), message);
      git('add', '.');
      git('commit', '-qm', message);
    };
    git('init', '-q', '-b', 'main');
    commit('README.md', 'base');
    git('checkout', '-qb', 'feature');
    commit('src/App.svelte', 'feature');
    git('checkout', '-q', 'main');
    // Lands on main after the branch point; must not count as part of the PR.
    commit('src-tauri/src/main.rs', 'other merge');
    git('merge', '-q', '--no-ff', '-m', 'merge', 'feature');
    assert.deepEqual(run(root, { GITHUB_EVENT_NAME: 'pull_request' }), { ...none, frontend: true });
    // Without a known previous commit, every job runs.
    assert.deepEqual(run(root, { GITHUB_EVENT_NAME: 'push', CI_BEFORE: '0'.repeat(40) }), all);
    assert.deepEqual(run(root, { GITHUB_EVENT_NAME: 'workflow_dispatch' }), all);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

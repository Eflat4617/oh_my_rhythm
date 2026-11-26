import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';

// A Windows checkout with core.autocrlf converts the workflows to CRLF.
const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8').replace(/\r\n/g, '\n');

test('the tag release workflow creates a draft from distribution files only', () => {
  const workflow = read('.github/workflows/release.yml');
  assert.match(workflow, /tags: \['v\*\.\*\.\*'\]/);
  assert.match(workflow, /merge-base --is-ancestor/);
  assert.match(workflow, /refusing to overwrite/);
  assert.match(workflow, /gh release create "\$RELEASE_TAG" release-assets\/\* --draft --verify-tag/);
  assert.doesNotMatch(workflow, /gh release (edit|upload)|--draft=false|--latest/);
  assert.doesNotMatch(workflow, /release\/bundle/);
  assert.equal(workflow.match(/path: target\/release\/distribution\/\*/g)?.length, 2);
  // No OS code signing: Apple credentials never reach this workflow.
  assert.doesNotMatch(workflow, /APPLE_|codesign|notarytool|signtool/);
  // Updater signing secrets reach only the two build steps, in jobs gated
  // by the reviewer-approved `release` environment.
  assert.equal(workflow.match(/secrets\.TAURI_SIGNING_PRIVATE_KEY }}/g)?.length, 2);
  assert.equal(workflow.match(/secrets\.TAURI_SIGNING_PRIVATE_KEY_PASSWORD }}/g)?.length, 2);
  assert.equal(workflow.match(/secrets\./g)?.length, 4);
  assert.equal(workflow.match(/environment: release/g)?.length, 2);
  for (const job of ['desktop', 'windows']) {
    assert.match(workflow, new RegExp(`\\n  ${job}:\\n(    .*\\n)*?    environment: release\\n`), job);
  }
  // Missing secrets fail the release instead of dropping updater files.
  assert.equal(workflow.match(/TAURI_SIGNING_PRIVATE_KEY is not configured/g)?.length, 2);
  // Write access only in the job that creates the release.
  assert.equal(workflow.match(/contents: write/g)?.length, 1);
  assert.match(workflow, /draft-release:[\s\S]*permissions:\s*\n\s*contents: write/);
  // The DMG bundles the pinned llama.cpp build; no worker backend is compiled.
  assert.match(workflow, /name: Build DMG and signed updater archive\n[\s\S]*?npm run desktop:build/);
  assert.doesNotMatch(workflow, /RHYTHM_AI_BACKEND|metaltoolchain/);
});

test('CI and the release share the Windows build tools, which install no GPU toolchain', () => {
  for (const path of ['.github/workflows/ci.yml', '.github/workflows/release.yml']) {
    const workflow = read(path);
    assert.match(workflow, /uses: \.\/\.github\/actions\/windows-build-tools/, path);
    assert.doesNotMatch(workflow, /vulkansdk-windows|LLVM-.*-win64|CMAKE_/, path);
  }
  assert.doesNotMatch(read('.github/actions/windows-build-tools/action.yml'), /vulkan|llvm|libclang|ninja/i);
});

test('vendored notification cancellation tests run only in macOS CI', () => {
  const workflow = read('.github/workflows/ci.yml');
  const desktop = workflow.split('\n  desktop:\n')[1].split('\n  windows:\n')[0];
  const windows = workflow.split('\n  windows:\n')[1];
  assert.match(desktop, /runs-on: macos-15/);
  assert.match(desktop, /run: cargo test --locked -p mac-usernotifications --lib send::tests\n/);
  assert.doesNotMatch(windows, /-p mac-usernotifications/);
  assert.equal(workflow.match(/cargo test --locked -p mac-usernotifications --lib send::tests/g)?.length, 1);
});

test('the headless core is checked on Linux without Tauri', () => {
  const workflow = read('.github/workflows/ci.yml');
  const headless = workflow.split('\n  headless:\n')[1].split(/\n  [a-z-]+:\n/)[0];
  assert.match(headless, /runs-on: ubuntu-24\.04/);
  assert.match(headless, /if: needs\.changes\.outputs\.rust == 'true'/);
  assert.match(headless, /run: cargo clippy --locked -p rhythm --no-default-features --features headless --all-targets -- -D warnings\n/);
  assert.match(headless, /run: cargo test --locked -p rhythm --no-default-features --features headless\n/);
  assert.match(headless, /! cargo tree --locked -p rhythm --no-default-features --features headless/);
  // No frontend, no bundled llama.cpp: nothing of the app's windows.
  assert.doesNotMatch(headless, /npm|stage-llama/);
});

test('release.yml is the only publishing workflow', () => {
  const workflows = readdirSync(new URL('../.github/workflows/', import.meta.url)).sort();
  assert.deepEqual(workflows, ['ci.yml', 'release.yml']);
});

test('every tests/*.test.mjs file runs in a package.json test script', () => {
  const { scripts } = JSON.parse(read('package.json'));
  const commands = scripts['test:desktop'] + ' ' + scripts['test:release'];
  const tests = readdirSync(new URL('../tests/', import.meta.url)).filter((file) => file.endsWith('.test.mjs'));
  assert.ok(tests.length > 0);
  for (const file of tests) assert.ok(commands.includes(file), `${file} is in no test script`);
});

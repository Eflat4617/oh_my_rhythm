import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

// Decides which CI jobs a change needs. A path missing from a rule silently
// skips its checks, so rules err toward running, and any workflow or action
// change runs everything.
const workflow = /^\.github\//;
const rules = {
  frontend: [/^src\//, /^tests\//, /^scripts\//, /^package(-lock)?\.json$/, /^index\.html$/,
    /^vite\.config\.ts$/, /^tsconfig\.json$/, /^playwright(\.screenshots)?\.config\.ts$/,
    // tests/capabilities.test.mjs compares these Rust-side files with src/.
    /^src-tauri\/(build\.rs|src\/lib\.rs|capabilities\/)/,
    // tests/desktop*.test.mjs read the Tauri configs (bundled resources) and the Linux desktop entry template.
    /^src-tauri\/tauri[^/]*\.conf\.json$/, /^src-tauri\/linux\//,
    // tests/android.test.mjs reads the Android project and its icons.
    /^src-tauri\/(gen\/android|icons\/android)\//, /^assets\/branding\//,
    // tests/ui/android-fixture.ts and linux-fixture.ts read the platforms' sentences from these.
    /^src-tauri\/src\/(platform_support|files|intelligence\/runtime_linux)\.rs$/],
  // Also the headless core's Linux job (PHASE8-PLAN §2.1), which reads a
  // subset of these: the app crate without Tauri and the crates it uses.
  rust: [/^src-tauri\//, /^crates\//, /^Cargo\.(toml|lock)$/, /^\.cargo\//, /^rust-toolchain/,
    /^(rustfmt|clippy)\.toml$/,
    // Windows CI runs these PowerShell scripts before its Rust tests.
    /^scripts\/[^/]+\.ps1$/,
    // Rust CI stages the pinned llama.cpp build; the real-server test runs it.
    /^scripts\/(stage-llama\.mjs|llama-cpp\.json)$/,
    // Rust tests read these through include_str!.
    /^src\/lib\/UpdaterSettings\.svelte$/,
    // The feed's tests verify the Android background check's committed feed.
    /^scripts\/fixtures\/check-feed\//,
    // tauri-build fails when a bundled resource is missing or renamed.
    /^assets\/licenses\//],
  // Release builds run on main only; a pull request never builds packages.
  packaging: [/^scripts\//, /^src-tauri\/(tauri[^/]*\.conf\.json|build\.rs|Cargo\.toml)$/,
    /^crates\/[^/]+\/Cargo\.toml$/,
    /^src-tauri\/(icons|capabilities|linux)\//, /^Cargo\.(toml|lock)$/,
    /^package(-lock)?\.json$/,
    // Bundled as app resources.
    /^LICENSE$/, /^assets\/licenses\//],
  // The feed Worker is its own npm package.
  worker: [/^worker\//],
  // The Android app (docs/ANDROID.md): the app crate and everything it
  // compiles for Android, the Android project, its script and the Tauri CLI.
  android: [/^src-tauri\//, /^crates\//, /^Cargo\.(toml|lock)$/, /^\.cargo\//, /^rust-toolchain/,
    /^(rustfmt|clippy)\.toml$/, /^scripts\/android[^/]*\.mjs$/, /^package(-lock)?\.json$/,
    // scripts/android.mjs imports it (the release APK's checksum line).
    /^scripts\/release-common\.mjs$/,
    // tauri-build fails when a bundled resource is missing or renamed.
    /^assets\/licenses\//],
};

// Markdown under src-tauri/, crates/ or scripts/ is documentation; no Rust
// build or test reads it, except the planner's LLM prompts, which the crate
// compiles in with include_str!.
const markdown = /\.md$/i;
const compiledMarkdown = /^crates\/planner\/llm\/prompts\//;
const ignoresMarkdown = new Set(['rust', 'packaging', 'android']);
const isDocumentation = (file) => markdown.test(file) && !compiledMarkdown.test(file);

// `files` is null when the changed set is unknown, which runs everything.
export function classify(files, { pullRequest = false } = {}) {
  const all = files === null || files.some((file) => workflow.test(file));
  const flags = Object.fromEntries(Object.entries(rules).map(([name, patterns]) =>
    [name, all || files.some((file) => !(ignoresMarkdown.has(name) && isDocumentation(file))
      && patterns.some((pattern) => pattern.test(file)))]));
  if (pullRequest) flags.packaging = false;
  return flags;
}

// Changed files for this event, or null when they cannot be determined.
function changedFiles({ event, before }) {
  const git = (...args) => execFileSync('git', args, { encoding: 'utf8' });
  // A pull request checks out its merge commit; the first parent is the base tip.
  if (event === 'pull_request') return git('diff', '--name-only', 'HEAD^1', 'HEAD').split('\n').filter(Boolean);
  if (event !== 'push' || !before || /^0+$/.test(before)) return null;
  try {
    git('fetch', '--quiet', '--depth=1', 'origin', before);
  } catch {
    return null; // force-pushed or otherwise unreachable
  }
  return git('diff', '--name-only', before, 'HEAD').split('\n').filter(Boolean);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const event = process.env.GITHUB_EVENT_NAME;
  const files = changedFiles({ event, before: process.env.CI_BEFORE });
  console.log(files === null ? 'Changed files unknown; running every job.' : `Changed files:\n${files.join('\n')}`);
  const flags = classify(files, { pullRequest: event === 'pull_request' });
  console.log(flags);
  appendFileSync(process.env.GITHUB_OUTPUT, Object.entries(flags).map(([name, value]) => `${name}=${value}\n`).join(''));
}

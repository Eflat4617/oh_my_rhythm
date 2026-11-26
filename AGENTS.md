# Rhythm development (oh_my_rhythm fork)

This repository is an independent fork of Rhythm (Hiyabye/Rhythm v2.1.0), a Korean-first, local-first Tauri 2 desktop app for Sogang University notices, Cybercampus, a calendar and Studium seats, into which the oh_my_date planner is being merged. The fork's settled decisions that act as rules are written into `docs/agents/` and the reference docs in `docs/`: read the area file before changing an area (the index below). The maintainer's planning record (plan, decision log and worker guide) is kept outside this repository.

This file holds the overview, common commands, the rules that apply everywhere and an index. The detailed rules are in `docs/agents/`: read the file for an area before changing it. Upstream rules the fork changed are kept and marked `포크에서 바뀜: DECISIONS <id>`; the decision wins where they differ. The main changes:

- Platforms: macOS arm64 and Windows 11 x64 stay the distribution targets; Linux x86_64 is a platform the fork uses, from a personal `.deb` built on the machine with no signing, package repository or in-app update (U34, D82), and Android comes after the desktop core flow (U12).
- Remote AI: a remote LLM returns as an opt-in extension, off and manual by default, with consent, a budget and redaction (U5, D8); in a Rhythm 계정 the pressed tasks run on the account's server with the operator's shared key, with consent and redaction and no budget limit (U43, D87); with ChatGPT connected on a device (Sign in with ChatGPT, its tokens in that device's credential store only) they run on that device instead, also for the account's other devices (U42, D87).
- Personal data: opt-in sync through a Rhythm 계정 on the account server written in the app (`https://rhythm.type-allegro.dev`; no pairing, U48) carries planner data, notice state, Cybercampus tasks and course notices, Studium and app settings, and the account's core runs there as one more of its devices (U2–U4, U40, D83, D84); passwords stay on each device, except the Cybercampus login a device hands to the server, sealed with the account key that only the account's devices and its core process hold (U42, D85).
- Identity: the Rhythm name and icon stay; the identifier and data folder are the fork's own (U9, U10).
- Upstream: the fork works in its own repository and never merges back; upstream's releases, collector, feed Worker and signing keys are not the fork's to run or change, but the app keeps reading upstream's signed feed (U7, D9, D10).

Decision and task labels: comments, tests and docs cite entries such as `DECISIONS U43`, `D85` or `PHASE8-PLAN §2.5` and task names such as `Z11` or `B33`. They name entries of the maintainer's planning record, which is not in this repository, and need nothing behind them: every decision that is a rule is written out in `docs/agents/` or `docs/`, and `포크에서 바뀜: DECISIONS <id>` marks an upstream rule the fork changed. Keep the labels as they are; when a decision changes a rule, change the rule's text where it lives.

## Layout at a glance

- `src/`: Svelte 5 + TypeScript frontend (`App.svelte` shell, `lib/` components; `lib/types.ts` mirrors the command payloads).
- `src-tauri/`: the app. `lib.rs` (startup, the command list; `main.rs` only starts it)/`commands.rs` commands, `state.rs` the windowless `Core` with `host.rs` its `Host` (the default `app` feature adds Tauri and the windows; `headless` builds the core alone for a server), `storage/` SQLite with `migrations/`, `archive/` (Cybercampus, notice bodies and files on open), `feed/` signed feed sync, `intelligence/` local embedding, `proactive/` scheduler and notifications, `studium/` seats, `extensions/` built-in extensions, `device_sync/` device sync's registry and change triggers, `backup.rs`, `capabilities/`, `gen/android/` the Android project (`docs/ANDROID.md`).
- `crates/`: `sources` (notice sources, parsers, transport), `feed` (signed feed format), `embed` (embedding contract), `collector` (server collector), `planner` (oh_my_date's Rust core, arriving with the merge), `device-sync` (device sync's records, merge and protocol, shared by the app and the sync server), `sync-server` (the sync server, `rhythm-sync-server`) and `core-host` (one account's headless core on a server with accounts, `rhythm-core-host`).
- `worker/`: the Cloudflare Worker that serves the feed (its own npm package, outside the Cargo workspace).
- `scripts/`: desktop and Android builds, llama.cpp staging, release and CI helpers. `tests/`: Node script tests; `tests/ui/`: Playwright.
- `docs/`: `ARCHITECTURE.md` (read before changing component boundaries), `ROADMAP.md` (read before adding product scope), `DESIGN.md`, `FEED.md`, `SYNC.md`, `AI_EVALUATION.md`, `WINDOWS*.md`; `docs/agents/` agent rules.

## Common commands

Stable Rust 1.90+, Node.js 22.12+ and npm, with the committed `Cargo.lock` and `package-lock.json`. Rust builds and tests need `dist/` and the staged llama.cpp resources. Every script, the CI rules and the UI-test setup are in `docs/agents/commands.md`; focused tests are in the area files.

```sh
npm ci
node scripts/stage-llama.mjs   # stage the pinned llama.cpp build
npm run build                  # frontend into dist/
npm run desktop                # run the app in development
npm run check                  # Svelte/TypeScript diagnostics, no warnings allowed
npm run test:ui                # compiled frontend + mocked IPC, Chromium/WebKit
npm run test:desktop           # desktop script tests
npm run test:release           # updater verifier, release preflight, workflow rules
node scripts/android.mjs check --target aarch64   # Android Clippy (docs/ANDROID.md)
cargo fmt --all
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo clippy --locked -p rhythm --no-default-features --features headless --all-targets -- -D warnings
cargo test --locked -p rhythm --no-default-features --features headless   # the core without Tauri
```

## Core rules

The area files hold the full rules; these are the ones every change must keep.

- User-facing UI, feedback and errors are natural Korean; code, comments and docs are English. Keep `src/lib/types.ts` and the Rust payloads in sync and validate backend inputs.
- Persist through Rust/SQLite, never frontend `localStorage`. Never rewrite a released migration: append one, add its `UNDO_*` fragment and upgrade, rollback and newer-schema tests (`data.md`), and classify its tables and columns for device sync (`sync.md`).
- Never hold a SQLite mutex guard across async network, worker or filesystem work; check cancellation and extension enablement at commit boundaries.
- Every new query over `documents` applies `trash::NOT_TRASHED`.
- A new command needs the handler list, the `build.rs` manifest and the capability of the window that invokes it, and no grant comes before the code that invokes it (`tests/capabilities.test.mjs`).
- Network use stays within the approved hosts, routes and purposes (`security.md`); no telemetry. Render only sanitized content, never execute downloaded files and never accept invalid certificates.
- Automatic behavior is off by default (the update check and the feed sync are the exceptions); school requests, notifications, model downloads and OS registration need an explicit user action or opt-in.
- Keep storage, filesystem and Tauri out of `crates/sources`, `crates/embed` and `crates/feed`, and source-specific parsing out of generic code. Add no crate or plugin infrastructure without a concrete need. Feed format changes follow `docs/FEED.md`; any `crates/embed` change changes `config_hash`.
- Ordinary tests are network-free, download no model weights and never touch the real profile or an installed Rhythm. Live school, Cybercampus, feed or AI checks, deploys, pushes, tags and releases need explicit approval.
- Never print, commit or write secrets: signing keys, credentials, API keys, the Cybercampus login. Never commit captured private pages.
- Never delete, skip or weaken tests to pass; rewrite only the tests of deliberately changed behavior.
- Report exact evidence. Mocked IPC, compilation, ignored tests or a real-worker test that returned early do not verify native or runtime behavior; native claims stay within `docs/ROADMAP.md#verification-status` and `docs/WINDOWS_VALIDATION.md`.
- Frontend: transitions and tweens come from `lib/motion.ts`; every time follows the 12/24-hour setting through `lib/archive-format.ts` and `lib/TimeField.svelte`.
- New dependencies must be GPLv3-compatible; never suppress advisories. Use Rustfmt; `npm run check` passes without warnings.
- A new `tests/*.test.mjs` is listed in `package.json`; when a job's code starts reading a new path, update `scripts/ci-changes.mjs` and its test.
- Docs describe the current state, each fact in one place (ownership table in `verification.md`).

## Index: read before changing

| When you change | Read first (in `docs/agents/` unless a path is given) |
| --- | --- |
| `src/**` | `structure.md`, the area file of the feature, `docs/DESIGN.md` |
| `src-tauri/src/lib.rs`, `main.rs`, `commands.rs`, `build.rs`, `capabilities/`, `extensions/` | `structure.md`, `security.md` |
| `src-tauri/src/storage/**`, `src-tauri/migrations/**`, backup and restore, calendar todos, notice dates, 휴지통 | `data.md` |
| `crates/sources/**`, `src-tauri/src/feed/**`, `src-tauri/src/archive/**` (Cybercampus too) | `archive.md`, `security.md` |
| `crates/collector/**`, `worker/**`, public-board crawl rules | `collector.md`, `docs/FEED.md` |
| `crates/feed/**` | `structure.md`, `docs/FEED.md`, `collector.md` |
| `src-tauri/src/intelligence/**`, `crates/embed/**`, llama.cpp pins | `ai.md`, `docs/AI_EVALUATION.md` |
| Personalization and ranking | `personalization.md` |
| `src-tauri/src/proactive/**`, `core/lifecycle.rs`, notifications, todo reminders | `proactive.md` |
| `src-tauri/src/studium/**`, Studium UI | `studium.md` |
| `crates/planner/**` | `planner.md` |
| `crates/device-sync/**`, `crates/sync-server/**`, `crates/core-host/**`, `src-tauri/src/device_sync/**`, `src-tauri/src/headless.rs`, device sync, a new table or column | `sync.md`, `docs/SYNC.md` |
| Packaging, updater, `release.yml`, `scripts/desktop*.mjs`, Windows installer | `release.md`, `commands.md`, `docs/WINDOWS.md` |
| The Android app: `src-tauri/gen/android`, `tauri.android.conf.json`, `capabilities/mobile.json`, `scripts/android.mjs`, `cfg(mobile)` code | `android.md`, `docs/ANDROID.md` |
| CI (`.github/`, `scripts/ci-changes.mjs`), toolchain, UI tests | `commands.md` |
| Opt-in live, benchmark and model tests | `archive.md`, `data.md`, `ai.md` |
| Docs, or a verification report | `verification.md` |

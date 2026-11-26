# Verification and documentation

Moved from `AGENTS.md` ("Verification and documentation"; the signing credentials paragraph is in `release.md`).

Run affected checks, inspect the final diff and report exact evidence/limits. At minimum, settings changes need persistence/reopen tests; inference-process changes need supervisor lifecycle/protocol tests; archive changes need affected migration/parser/sync/offline regressions; AI changes need classification scope/reclassification, model install/removal, process stop/reap and opt-in regressions; proactive changes need migration, opt-in defaults, lifecycle settings, task reconciliation and notification filtering/dedupe/action tests. Studium changes need bounded parser/encoding/time cases, isolated 444-route policy, multiple rooms and count-only/failed results, no implicit requests, job-specific cancellation, disable/re-enable and maintenance races, settings-only backup and migration/reopen/rollback checks. Mocked-IPC UI tests, real school access and native platform runs are separate evidence. Native compilation does not establish rendering, accessibility, offline reader behavior, full historical coverage or runtime behavior on untested platforms. An ignored test or a real-worker test that returned early is not verification. Unless the corresponding evidence was actually collected, describe tests/builds as unverified. Native tray/login behavior remains scoped to the observations in `docs/ROADMAP.md` and `docs/WINDOWS_VALIDATION.md`; do not generalize from implementation. Windows code can be type-checked from macOS with `cargo check --target x86_64-pc-windows-msvc` only when stub C/RC tools replace the missing Windows SDK; that is not a Windows build or test.

Docs describe the current state only; history lives in git and merged PRs, so do not add per-version logs. Keep each fact in one place and update it when claims change:

| File | Owns |
| --- | --- |
| `README.md` | Users (Korean): features, install, update, backup, limits, basic build. Development workflows belong in AGENTS.md and `docs/agents/` instead |
| `AGENTS.md`, `docs/agents/` | Agents: `AGENTS.md` holds the overview, common commands, core rules and the index; `docs/agents/` holds the detailed rules per area |
| `PRODUCT.md` | Product context for design work (users, principles, constraints) |
| `docs/ARCHITECTURE.md` | Component boundaries, schemas, contracts and invariants |
| `docs/DESIGN.md` | Visual system and UI behavior (frontmatter tokens; `.impeccable/design.json` is its sidecar) |
| `docs/ROADMAP.md` | Current state, the verification-status table, open decisions, possible extensions |
| `docs/AI_EVALUATION.md` | Pinned artifacts, AI evidence, known quality limits, evaluation commands |
| `docs/FEED.md` | The v2 feed format: files, versioning, manifest, signature, records, vectors, retention, client apply rules |
| `docs/SYNC.md` | Device sync: records, canonical JSON, digest, merge rules, protocol v1, invariants, running the sync server; Rhythm 계정: accounts, keys, the accounts' cores, push, the shared embedding, AI jobs, deploying, upgrading and rolling back the server with accounts |
| `docs/WINDOWS.md`, `docs/WINDOWS_VALIDATION.md` | Windows build setup; Windows evidence |
| `docs/ANDROID.md` | The Android app: toolchain, build, emulator run, the Android project's edits (its evidence is a row in `docs/ROADMAP.md`) |
| `docs/LINUX.md` | The Linux desktop build (personal installs, DECISIONS U34): its native features, a section each (their evidence is in `docs/ROADMAP.md`) |
| `crates/sources/src/fixtures/README.md`, `crates/sources/src/certificates/README.md` | Fixture and certificate provenance |

Planned work lives in GitHub issues, not in docs. (포크에서 바뀜: DECISIONS U7: this fork's plan and decision log are the maintainer's planning record, kept outside this repository; the `DECISIONS …`, `PHASE…-PLAN …` and task labels in the docs name its entries (`AGENTS.md`), a decision that is a rule is written into the file above that owns its area, and the docs never depend on it) Mark verification complete only after the corresponding checks actually ran. Linux x86_64 is a personal-install platform, not a distribution target: a `.deb` built on the machine, with no signing, package repository or in-app update (`docs/LINUX.md`). It links `glib 0.18.5` through Tauri's GTK stack, and the RUSTSEC-2024-0429 finding is due for review. (포크에서 바뀜: DECISIONS U34; upstream: Linux is unsupported, and the finding is re-reviewed before any Linux work) Do not suppress advisories or force incompatible dependencies. Do not claim a signed/notarized release or updater install from workflow configuration or standalone signature tests.

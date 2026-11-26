# Planner core

The planner backend of this fork (DECISIONS D1): the Rust core of
oh_my_date, imported into the Cargo workspace as six crates under
`crates/planner/`, plus the fork's LLM layer (`crates/planner/llm`, below). It
is not wired into the Tauri app yet; the functions the app will embed it with
are under "Fork changes".

## Source

- Repository: oh_my_date, its integration branch, commit
  `b7dbd54a362829a8b3f227e862c542abfe82d7bb` (2026-11-24).
- Imported: `core/crates/*`, `core/clippy.toml`, `core/rustfmt.toml`, and the
  files the core's tests read from outside `core/`:
  `packages/contracts/openapi.json` and `packages/scheduler/test/golden/*.json`.
- Package names (`ohmydate-*`) are unchanged. The import itself edited only
  paths (listed below) and the formatting `cargo fmt` asked for after them;
  the fork's changes since are under "Fork changes".

## Layout

| Path | What |
|---|---|
| `crates/planner/domain` | `ohmydate-domain`: pure domain types and rules, no I/O |
| `crates/planner/scheduler` | `ohmydate-scheduler`: the deterministic scheduler (port of `packages/scheduler`), plus the `sched-diff` binary |
| `crates/planner/recurrence` | `ohmydate-recurrence`: recurring appointments (port of `rrule.ts`) |
| `crates/planner/store` | `ohmydate-store`: SQLite storage with embedded migrations (`store/migrations/`) |
| `crates/planner/app` | `ohmydate-app`: use-cases tying the domain to storage |
| `crates/planner/server` | `ohmydate-server`: the HTTP surface (`ohmydate-core` and `schema-verdict` binaries) |
| `crates/planner/llm` | `ohmydate-llm`: the LLM layer (port of `packages/llm`, see "LLM layer"); prompts in `llm/prompts/`, schemas in `llm/schemas/` |
| `crates/planner/contracts/openapi.json` | Copy of oh_my_date's generated `packages/contracts/openapi.json`; embedded by the server (`server/src/contract.rs`) and read by a scheduler test (`scheduler/src/codes.rs`) |
| `crates/planner/scheduler/tests/golden/` | The fifteen golden fixtures (G01–G15) of `packages/scheduler/test/golden` |
| `crates/planner/scheduler/tests/oracle/`, `crates/planner/recurrence/tests/oracle/` | Committed oracle samples written by the TypeScript reference (see each README) |
| `crates/planner/clippy.toml`, `crates/planner/rustfmt.toml` | The core's workspace-level Clippy and rustfmt settings |
| `crates/planner/scheduler/clippy.toml` | The scheduler's own Clippy settings (no `HashMap`/`HashSet`, no unstable sorts) |
| `docs/planner/` | This file and the moved planner docs (below) |

Path edits made for the move:

- `server/src/contract.rs` embeds `../../contracts/openapi.json`;
  `scheduler/src/codes.rs` reads `../contracts/openapi.json`.
- `scheduler/tests/golden.rs` and `scheduler/tests/generate_codes.rs` read
  `tests/golden`.
- A relative `OHMYDATE_ORACLE_DIR` or `OHMYDATE_RECURRENCE_ORACLE_DIR` is taken
  from the repository root (the workspace root), as it was taken from `core/`.
- The web fixture README names its new test path.

## Workspace settings

Cargo allows one workspace, so the core's workspace settings were split:

- **Root `Cargo.toml`**: the planner members, the core's `[workspace.package]`
  (edition 2024, rust-version 1.90, version 0.1.0, `UNLICENSED`, unpublished)
  and `[workspace.dependencies]`. Only crates that write `*.workspace = true`
  use them; Rhythm's crates set their own fields and dependencies.
- **Lints**: each planner `Cargo.toml` carries the core's lint tables
  (`unsafe_code = "forbid"`, `missing_debug_implementations`, Clippy `all`,
  `unwrap_used`, `expect_used`, `print_stdout`/`print_stderr`, `dbg_macro`,
  `todo`). They were `[workspace.lints]` in oh_my_date; at the root that table
  makes Cargo warn about every Rhythm crate without a `[lints]` table. Keep the
  copies identical (seven with `ohmydate-llm`).
- **Clippy and rustfmt**: both tools look for their file from the crate (or
  source file) upward, so `crates/planner/clippy.toml` and
  `crates/planner/rustfmt.toml` reach only the planner crates, and
  `scheduler/clippy.toml` only the scheduler. Rhythm's crates still use the
  defaults.
- **Resolver**: `resolver = "3"` (the core's; Rhythm had `"2"`). Every member
  declares rust-version 1.90, so new or updated dependencies stay buildable on
  it. Feature resolution is the same as `"2"`.
- **rusqlite**: 0.38 (Rhythm's), not the core's 0.42. Both bundle SQLite
  through `libsqlite3-sys`, which links `sqlite3`, and a dependency graph may
  hold only one such package. The store compiles and passes its tests on
  0.38. Move both sides together when upgrading.
- **Shared dependencies**: the lock keeps Rhythm's versions where both use a
  package (`regex`, `syn`, `cc`, …); `jiff` moved from 0.2.38 to 0.2.43, the
  core's minimum (no Rhythm crate compiles it; it was an unused optional
  dependency of `serde_with`). `jiff-tzdb`, whose time-zone data the
  recurrence oracle depends on, is the same version as in the core's lock.
  When the planner and Rhythm crates are built together (`--workspace`),
  Cargo unifies features, so Rhythm's `serde_json` gains `float_roundtrip`
  and its `rusqlite` the default features.
- **`unicode-normalization`** (0.1.26, MIT or Apache-2.0): added for the NFKC
  of note search queries (`app::notes::search_terms`, task A8). Rhythm's PDF
  extraction already locked this version, so the lock gained only the edge
  from `ohmydate-app`.
- **`regex`** (1.12.4, MIT or Apache-2.0): `ohmydate-app` splits intake titles
  at `[^\p{L}\p{N}]+` with it, as the reference does
  (`app::detection::tokenize`, task A9). Rhythm and `jsonschema` already
  locked this version, so the lock gained only the edge from `ohmydate-app`.
  `ohmydate-llm` is in `[workspace.dependencies]`; `ohmydate-app` takes it as
  a dev-dependency with `testing` for the spend-ledger contract.
- **Dev profile**: the root's (`debug = "line-tables-only"`, dependencies
  without debug info) is kept; the core's `opt-level = 1` for dependencies is
  not. Measured here on 2026-11-24 with dependencies at `opt-level = 0`: the
  six crates' tests run in about 10 s, and the scheduler's performance test
  reports a p95 of 20–40 ms against its 500 ms budget. One run with the
  scheduler's dependencies at `opt-level = 1` was not faster (other builds
  shared the machine, so the timings are noisy). The setting never covered
  the planner crates themselves, which are workspace members, and applying it
  to `"*"` here would rebuild every Rhythm dependency in the shared target
  directory.
- `core/rust-toolchain.toml` (stable with Clippy and rustfmt) was not
  imported; the workspace already builds on stable.

## LLM layer (`ohmydate-llm`, PHASE3-PLAN L1)

The fork's port of oh_my_date's `packages/llm` (commit b7dbd54) for DECISIONS
D23. Pure code: no I/O, clock, randomness, network or async runtime. Its
dependencies (`serde`, `serde_json`, `jsonschema`, `ryu-js`, `sha2`,
`unicode-normalization`; `regex` for tests only) were already in the lock and
are MIT or Apache-2.0. Tasks L1 to L4 brought the modules below (PHASE3-PLAN
§2.2).

| Module | Reference (`packages/llm/src`) | What |
|---|---|---|
| `port` | `port.ts` | `LlmPort` (async, returns a boxed future, usable as `dyn`), `LlmRequest` with the `on_dispatch`/`on_charge` hooks and an `AbortSignal` (standard library only; `child()` fires with its parent), `LlmResponse`, `LlmUsage`. `Debug` leaves inputs and outputs out |
| `error` | `errors.ts` | `LlmError`: an `LlmErrorKind` (`Unavailable` with the reference's subclasses as variants, `BudgetExceeded`, `SchemaViolation`, `PromptNotFound`, `UnknownSchema`) and the usage billed so far; the reference's messages |
| `registry` | `prompt-registry.ts`, `schema-registry.ts`, `PROMPT_SCHEMA_IDS` | `PROMPTS` (id, version, schema, text by `include_str!`); schemas compiled once, on first use |
| `validate` | `schema-registry.ts` | `validate_output`: "path message [keyword]" issues |
| `contract` | `output-contract.ts`, `appendValidationErrors` | the output contract, minimal examples, `structured_system_prompt`, the repair input |
| `messages` | `structured-messages.ts`, `MAX_REDACT_INPUT` of `privacy.ts` | the two chat messages, the strict-JSON fallback, content bytes, the 1 MiB cap per message (`check_message_sizes`) |
| `limits` | `prompt-limits.ts` | per-prompt output bound and timeout, `effective_max_output_tokens` |
| `fake` | `fake-llm.ts` | `FakeLlm` and `hash_input` |
| `json` | — | JSON written as JavaScript writes it (numbers, escapes, the fake's canonical form); `parse` reads whole numbers (`60.0`) as integers, as `JSON.parse` does |
| `structured` | `run-structured.ts` | `run_structured`: attempts, the one repair, retries, attempt timers and the total deadline, the usage of every attempt on the result and on every error; `GatedPort` (only gated ports reach it) and `Ungated` (tests) |
| `policy` | `policy-llm.ts`, the gate's part of `budget.ts` | `PolicyLlm`, the consent and budget gate around the provider port; `AccessSource`/`OwnerAccess` (consent, saved budget, the owner's day and month), `PolicyOptions` |
| `spend` | `spend-ledger.ts` | the `SpendLedger` contract (synchronous), the reservation bound, whole micro-dollar rounding, recovery thresholds, `InMemorySpendLedger` |
| `chat` | `openai-compatible-llm.ts` (all but the transport) | `ChatCall` (request body, fallback body, `max_tokens`), `interpret_reply` → `Reply`, `Pricing` and the cost, `retry_delay_ms`, `completions_url` |
| `timer` | — | `Timer`: a monotonic `now_ms` and `sleep`, brought by the caller |
| `redact` | `privacy.ts` (`redact`, `redactWithSpans`, `mergeSpans`, `assertRedactInputSize`), intake's `redactValue` | `redact`, `redact_with_spans` (byte spans), `merge_spans`, `check_redact_input_size` (UTF-16 units against `MAX_REDACT_INPUT`), `RedactionReport` (kinds and counts, `to_json`), `redact_into`, `redact_value` |
| `fence` | `buildUntrustedBlock` of `privacy.ts` | `untrusted_block`; the fork's `untrusted_block_capped` (content byte cap, `TRUNCATION_MARKER`) and `redacted_block` (redact, then fence and cap); `truncate_utf8` (note-context's `truncateBytes`) |
| `note_context` | `note-context.ts` (all but the grounding index, the partition and the links) | `build_note_context` (`NoteContextRequest` of borrowed `NoteDocument`s, `NoteContextLimits`) → `NoteContext` (blocks, sections, per-note usage, exclusions, redaction report, bytes); `split_note_sections`, `sanitize_untrusted_text`, `escape_untrusted_content`, `note_terms`, `note_block`, `section_hash_of`, `body_hash_of`; `tables.rs` Node's `[\p{L}\p{N}]`, Hangul and Han |
| `grounded` | `grounded-output.ts`; `groundingIndexOf`, `partitionGroundedRefs`, `neutralizeLinks` of `note-context.ts` | `GroundingIndex`, `partition_grounded_refs` (`GroundedRef`), `neutralize_links`, the typed `decomposition@v4` output (`GroundedDecomposition`) and `sanitize_grounded_decomposition` → `GroundedSanitized` |
| `testing` (feature `testing`) | — | `VirtualTimer` (runs a future in virtual time), `join_all`/`join2`, `check_spend_ledger` (the ledger contract for any implementation) |

**Prompts and schemas.** Copied byte for byte from b7dbd54: `decomposition@v3`
and `@v4`, `task_parse@v1`, `commitment_parse@v1` and the schemas
`llm.decomposition.v1`, `.v2`, `llm.task_parse.v1` and
`llm.commitment_parse.v1`. `tests/registry.rs` pins each file's SHA-256 and
checks that every file is registered verbatim. Not copied (PHASE3-PLAN §2.2,
DECISIONS D32): `type_detection@v1/v2` and its schema, `decomposition@v1/v2`,
and `questions`, `replan_explanation` and `layout_suggestion`. A released
file is never edited: a new output shape is a new schema version, new wording
a new prompt version naming the schema it keeps. A prompt the fork writes
(phase 4's `notice_requirements@v1` and `llm.notice_requirements.v1`,
task A20) is a row in `registry::PROMPTS` and `FORK_PROMPT_KEYS`, its two
files and their digests in `tests/registry.rs`; with no TypeScript
reference, its rendered system message is pinned there by SHA-256 and UTF-16
length, and `src/reference_tests.rs` leaves it out.

**Checked against the reference.** `tests/fixtures/reference.json` holds what
the TypeScript code produced: the SHA-256 and UTF-16 length of the four system
messages, every contract and example (of the registered schemas and of the
synthetic schemas in `tests/fixtures/synthetic/`, which use every keyword the
renderer supports), the renderer's and the pattern generator's failures,
`hashInput` of 15 inputs, one user message, and Ajv's errors for invalid
outputs. `src/reference_tests.rs` matches all of it. To regenerate it, run Node
24 in oh_my_date at b7dbd54 with `--experimental-transform-types` and a resolve
hook that maps relative `.js` imports to `.ts`, import
`packages/llm/src/{output-contract,fake-llm,structured-messages,schema-registry}.ts`
and `ajv` from `packages/llm/node_modules`, add each synthetic schema to the
exported `SCHEMA_SOURCES` object before rendering it, and validate with
`new Ajv({ allErrors: true, strict: true, allowUnionTypes: false })`. The
scripts were not committed.

Deliberate differences from the reference:

- Validation: `jsonschema` with draft-07 rules (Ajv's default) decides, and its
  errors are reworded into Ajv's messages without the offending value. The
  fixtures give the same set of errors as Ajv; the order is `jsonschema`'s.
  For keywords no registered schema may use, Ajv also lists each item's errors
  under `contains` and the indices under `uniqueItems`, and orders union types
  as written.
- The registry refuses, when it compiles a schema, a keyword the renderer does
  not support, a `type` list, or an example that fails its own schema; the
  reference fails only when it renders. A pattern ending in a backslash is
  refused (the reference reads "undefined").
- An abort or a timeout is never retryable (`Unavailable::retryable()`); the
  reference leaves its flag `true` there and never reads it. There is no
  `MissingSessionIdError`: a `MissingSessionID` 400 is a gateway error with
  class `missing_session`. The `x-opencode-session` header is the app's
  transport's (`opencode_session_id` here computes it, as the reference does).
- JSON text (the user message, the fake's hash) prints numbers and escapes as
  JavaScript does, but object keys follow the map's order: `serde_json` sorts
  them unless some crate enables `preserve_order`, where the reference keeps
  insertion order. The hash sorts keys, so it equals the reference's.
- Limits are typed: `PromptLimits::new` refuses 0, more than 32,768 tokens and a
  zero timeout. The fake has no circular-input check (a `Value` cannot be
  circular), and the scripted and scenario fakes of `services/api` are not
  ported.

**Wiring the structured call (L2).** Every product call goes through
`run_structured(&port, StructuredRequest, RunOptions)`, outside the store lock.
It accepts only a `GatedPort`: `PolicyLlm` in the app, `Ungated(fake)` in tests.
The pieces the app brings:

- The transport (B10) implements `LlmPort`: `ChatCall::new(&request, model,
  default_max_tokens)` (refuses an unknown prompt or schema and a message over
  1 MiB), then for each POST of `ChatCall::body()` to `completions_url(base)`
  with `REQUEST_HEADERS` and `authorization: Bearer <key>`: call
  `request.dispatched()` first, time it out after
  `effective_timeout_ms(request.timeout_ms, 30_000)`, stop on
  `request.signal`, and read the reply with `interpret_reply(status, body,
  &pricing, model)`. `Reply::Retry` is retried twice after
  `retry_delay_ms(n, 250, random)` and then returned as is;
  `Reply::ResponseFormatUnsupported` gets exactly one `fallback_body()` request
  with retries of its own; `Reply::Completed` becomes `into_response(provider,
  latency)`. A timer is `LlmError::timeout(ms)`, the signal
  `LlmError::aborted()`, a transport failure
  `LlmError::unavailable("llm provider request failed", false)`.
- `PolicyLlm::new(transport, PolicyOptions::new(provider_id, pricing), access,
  ledger, timer)` with the transport's own `Pricing`. `AccessSource::access`
  reads the owner's consent record and saved budget and gives the owner's day
  and month (`SpendWindow`, the owner's time zone, A9). `SpendLedger` is the
  `llm_spend` table (A9); each method is one short write transaction, and
  `testing::check_spend_ledger` must pass against it.
- `RunOptions`: the `Timer`, the run registry's `AbortSignal` (each attempt
  gets a child of it), and `total_timeout_ms` (attempt + repair + 10 s, §7.1).
  The result's and every error's `usage` sums all attempts; the run's cost
  comes from the ledger rows (`agent_run_id`). `on_dispatch` fires once per
  network attempt and never for a call the gate refused (note AI use, A14).

Deliberate differences from the reference (L2):

- No process-wide `BudgetGuard` (PHASE3-PLAN §2.2): the owner's gate is the
  only budget. A call without one does not compile (`GatedPort`; the
  `compile_fail` example on `run_structured`), where the reference throws
  `not_configured`; `Ungated` is the tests' `allowUnbudgeted`.
- Money is whole micro-dollars. Reservations and actual costs round up to the
  next micro-dollar, and the gate returns and reports the settled amount, so a
  run's recorded cost equals its ledger rows to the micro-dollar.
  `micro_usd_ceil` refuses a negative, non-finite or over-$1 billion amount
  (the reference rounds those to 0): an estimate becomes `invalid_estimate`, a
  cost `unpriced_usage`. A saved budget that cannot be read reports limit 0
  (the reference: NaN).
- The day and month are the caller's (`SpendWindow`, in the owner's time
  zone; the reference counts UTC). The gate passes them to the ledger, which
  does not compute them; the ledger names the reservation (`reserve` returns
  its id) and its methods are synchronous.
- The default recovery threshold is the server's, 780 s (the 120 s
  decomposition attempt, the fallback chain, 60 s), not `PolicyLlm`'s 240 s.
- A message over `MAX_REDACT_INPUT` (UTF-16 units) is refused by the gate
  before anything is reserved, as an `llm_unavailable` that is not retried;
  the reference throws a `RangeError` from the adapter after reserving and
  settles at the reservation.
- Each attempt's signal is a child of the caller's, so a caller's abort reaches
  the attempt at once (the reference's abort listener). An attempt that has
  not settled within the grace is dropped (a Rust future is cancelled by
  dropping it) where the reference's promise runs on; either way its row stays
  open for recovery.
- `reasoning_effort` only when the caller sets one
  (`ChatCall::with_reasoning_effort`, the reference's place in the body), and
  `x-opencode-session` only for an `opencode.ai` host, added by the app's
  transport with `opencode_session_id` (PHASE3-PLAN §2.2 left both out; the
  real OpenCode Go gateway refuses a request without the header, U29).
- Token counts must be whole JSON numbers below 2^64 (the reference takes any
  integral double); whole numbers in the model's output become integers; a
  `null` reply body is missing usage (the reference throws a `TypeError`).
  `estimateInputTokensFromChars` (no caller) is not ported.

**L2 against the reference.** `tests/fixtures/chat-reference.json` holds what
oh_my_date's adapter and ledger code produced at b7dbd54: 16 request bodies of
the four prompts (`OpenAICompatibleLlm` with a stubbed `fetch`,
`sessionHeader: 'off'`, no `reasoningEffort`, output bounds unset, 8,000, 0 and
40,000; the bodies of the first whole, the others as SHA-256), 51 replies with
two price lists each (`maxRetries: 0`; a second `fetch` answers a fallback),
reservations and their input bounds, `roundUpToMicroUsd`, the recovery
thresholds and the adapter's jittered delays. `src/chat_reference_tests.rs`
matches all of it, costs to the bit. The inputs' keys are already sorted, as
the Rust user message writes them. The script (Node with the same resolve hook, a
trimming step that hashes the bodies) was not committed.

Ported tests (L2): `run-structured.test.ts` (`structured_tests`; its
budget-guard cases are the gate's), `spend-ledger.test.ts`, the `PolicyLlm`
cases of `openai-compatible-llm.test.ts` and the cases of `budget.test.ts` with
a counterpart in the owner's gate (`policy_tests`), `fu54-abort-usage.test.ts`
(`fu54_tests`), the rest of `prompt-limits.test.ts` and of
`dispatch-hook.test.ts` but the HTTP ones. Not ported from `budget.test.ts`:
NaN, infinite and missing limits (amounts are whole micro-dollars), invalid
initial spend and the unpriced-model allow-list (they test the guard itself).
The adapter's wire behavior is in the fixture; its HTTP retries, timeouts,
fallback chain and key handling are B10's to test against a local server. The
tests run in virtual time (`testing::VirtualTimer`), with no runtime.

**Redaction and untrusted blocks (L3).** `src/redact/` ports the ADR-019
scanner of `privacy.ts`: `patterns.rs` is the reference's pattern table in
its order; `matcher.rs` a small backtracking matcher with ECMAScript
semantics (greedy quantifiers, alternatives in order, the first match in that
order wins), because the scanner depends on that order where it retries a
shorter end or puts a negative lookahead after a body, which the `regex`
crate's automata do not expose (PHASE3-PLAN R2); `scanner.rs` the
normalisation map, the original-character digit and word boundaries, the
adjacency pass, the capped-key run extension and the union by priority;
`tables.rs` JavaScript's `\s`, `Default_Ignorable_Code_Point` and `Nd` as
Node 24 (Unicode 17) defines them. NFKC is `unicode-normalization`'s. How the
layers above use it: every user or document text reaches a model as
`redacted_block(id, text, cap, &mut report)` (or `redact_value` for the
strings of a structured input), redacted before it is fenced and capped
(capping first could cut a value so the scanner misses it), after
`check_redact_input_size`; the agent run keeps `report.to_json()`.

**The oracle pack.** `tests/fixtures/redaction-pack.json` holds what the
reference's `redactWithSpans` gave (UTF-16 spans and kinds): 1,281 curated
cases (every literal input of `privacy.test.ts` and `privacy-gate.test.ts`, as
written and inside `x … y`, the injection fixtures, and edge cases of each
rule written for the port); 26 long repeated units (the reference's
performance shapes at 8,192 units); seven seeded corpora as chunked SHA-256 of
the inputs and of the inputs with their spans: the reference tests' own
generators (the 20,009-case fuzz, the gate's 452 cases, 2,600 A/B classes,
2,400 whitespace contexts and 1,200 whitespace runs, ported in
`redact/test_corpus.rs`, whose input digests show they make the same texts)
and a token soup (2 × 20,000 concatenations of fragments around every rule);
the FU-32 snapshot's coverage for the gate's no-regression checks; the
reference oracle's coverage digest; Node's Unicode tables and NFKC digest.
`src/redact/pack_tests.rs` requires zero mismatches. To regenerate it, run
Node 24 on oh_my_date at b7dbd54:

```sh
node crates/planner/llm/tests/redaction-pack/export.mjs <oh_my_date> crates/planner/llm/tests/fixtures
```

The script imports `privacy.ts`, the FU-32 snapshot and the oracle (Node strips
their types) and evaluates the two test files in a `vm` sandbox with stubbed
`test` and `expect`, so their generators and tables are used as written and
no test runs; it also writes `injection.json`. Its output is deterministic (a
second run is byte-identical). For a larger check,
`REDACTION_EXTRA=<file> REDACTION_EXTRA_COUNT=<n>` makes it also write `n`
seeded cases (fragments, numeric fragments, single characters; about 80 MB per
million, not committed), and
`REDACTION_EXTRA=<file> cargo test -p ohmydate-llm --test redaction_extra -- --ignored`
compares them: 2.5 million cases matched when L3 landed. All values are
synthetic.

Deliberate differences from the reference (L3):

- Spans are byte offsets of the input (the reference's are UTF-16 units); the
  masked text and the report are the same. The input is a `&str`, so it has no
  lone surrogates.
- NFKC follows Unicode 18 (`unicode-normalization` 0.1.26), Node 24 Unicode
  17: 68 code points unassigned in Unicode 17 fold in the port and stay in the
  reference (`NFKC_SKEW` in `pack_tests.rs`). The other tables are Node's.
- The reference's ASCII and compact fast paths are one general map here (the
  pack's ASCII cases cover them).
- The fence's byte cap and `redacted_block` are the fork's (PHASE3-PLAN §2.5); a
  cap below the 12-byte marker is an error.
- The performance gates count the scanner's steps, so the 4× ratio (≤ 5) is
  deterministic; the 100 KB wall-clock bounds (the reference's
  `PRIVACY_PERF_ASSERT`) are the ignored `wall_clock_bounds_of_the_reference`;
  the 1 MiB prose comparison with FU-32's time is a step-linearity check (FU-32
  is not ported, only its coverage is in the pack).
- `RedactionReport` writes the kinds in report order; the reference's object
  keeps insertion order.

Ported tests (L3): `privacy.test.ts` (`redact::tests`; its untrusted-wrapper
cases in `fence::tests`), `privacy-gate.test.ts` (`redact::gate_tests`, with
`privacy-oracle.ts` ported on `regex` and checked against the reference
oracle's output), and of `injection.test.ts` the fixture set, the fence and
redaction of each fixture (its block equals the reference's to the byte), the
hijacked outputs rejected after the one repair (on `decomposition@v4`; the
reference's `@v2` was not copied), the prompt's statements and a scan of the
sources for process, socket, file and environment access (`injection_tests`).
The 20 fixtures are in `tests/fixtures/injection.json` (JSON, not Markdown:
`scripts/ci-changes.mjs` reads Markdown under `crates/` as documentation). The
note-context cases (excluded and hidden documents, the byte budget, smuggled
references and links) are L4's, below.

**Note grounding (L4).** `note_context` ports `buildNoteContext` (SERVER-SPEC
§7.8) and `grounded` the check of what a model cites from it. How the intake
uses them (A14, `app::decomposition`, "AI decomposition" below):

1. Prepare (write transaction): read the goal's notes with
   `store::notes::linked_for_context(.., &[goal], limits.max_documents)`, map
   each to a `NoteDocument` (the unit's owner as `owner_id`, `version`,
   `updated_at` and `deleted_at` in epoch milliseconds) and call
   `build_note_context(&NoteContextRequest { owner_id, query, documents, limits })`
   with `limits = NoteContextLimits::default()` and the intake's query text
   (title, description, deliverable, progress, prerequisites: never sent). If
   `context.is_empty()`, send the ungrounded `decomposition@v3` input without
   `notes`; else `decomposition@v4` with `notes: context.blocks`. Merge
   `context.redaction_report` into the run's report. Keep `context.sections`
   and `context.documents` for the finish (both `Serialize`/`Deserialize`);
   the blocks are needed only for the input.
2. Once `on_dispatch` has fired, success or not, write `note_ai_usage` from
   `context.documents` (note id, version, `body_hash`, `section_hashes`,
   `sent_bytes`).
3. Finish: `GroundedDecomposition::from_value(&result.output)` (the output
   passed `llm.decomposition.v2`), then
   `sanitize_grounded_decomposition(output, &GroundingIndex::of(&sections, &[]))`.
   Build the draft from the cleaned output; add a `hallucinated_ref` issue per
   `hallucinated_refs` entry (ids only; the audit event counts by reason) and
   `untrusted_link_removed` when `links_removed > 0`; an evidence item's
   `updatedAt` is its note's `updated_at` in `context.documents`.

`build_note_context` fails only with a zero limit, an eligible note over
`MAX_REDACT_INPUT` (the first, in request order) or a picked note whose id
cannot be an attribute (`NoteContextError`; never note text). The planner's
UUIDs always can.

**L4 against the reference.** `tests/fixtures/note-context-reference.json`
holds what `note-context.ts` and `grounded-output.ts` gave at b7dbd54: Node's
`[\p{L}\p{N}]`, Hangul and Han ranges and its lower-case map; curated
sections, sanitised and escaped texts, term sets, links, hashes, 33 contexts
(every request of `note-context.test.ts` and edge cases written for the port:
duplicates, the document limit, the budget skipping a section, a cap below
the marker, unsafe ids picked or not, hidden and empty bodies, the second
redaction pass, fence look-alikes, ties), partitions and cleaned outputs; each
injection fixture's context and cleaned output as `injection.test.ts` builds
them; and five seeded corpora (20,000 term texts, 4,000 Markdown bodies,
10,000 texts for the sanitiser, escaper and links, 2,000 contexts, 3,000
model outputs) as chunked SHA-256 of the inputs and of the results, with the
fragment lists they are built from. `src/note_context/reference_tests.rs`
rebuilds the corpora and requires every digest to match (they did at once).
To regenerate it, run Node 24 on oh_my_date at b7dbd54:

```sh
node crates/planner/llm/tests/note-context/export.mjs <oh_my_date> crates/planner/llm/tests/fixtures
```

The script imports the two files (Node strips their types; a resolve hook maps
their `.js` imports to `.ts`) and writes the same bytes on every run.

Deliberate differences from the reference (L4):

- Inputs are typed and borrowed: `NoteDocument` with `version: u32` and epoch
  milliseconds for `updated_at`/`deleted_at` (the reference's ISO strings);
  both are passed through to the usage. The core has one owner per store, so
  the owner check always passes; it stays as the reference's defence in depth.
- Limits are `usize`; a zero is `InvalidLimit` (the reference's `RangeError`,
  which also covers non-integers). Errors are `NoteContextError`, raised in the
  reference's order.
- Lower case is Rust's standard library, so its Unicode version is the
  toolchain's: with Rust 1.100, 20 code points that Unicode 17 (Node 24) has
  not assigned are lower-cased by the port and not by the reference.
  `lower_case_is_nodes` allows a difference only on a character one side has
  not assigned. NFKC differs as in L3 (68 code points). The splitter's letter,
  number, Hangul and Han classes are Node's.
- The model output is the typed `GroundedDecomposition` (unknown fields
  refused), taken by value; the grounding index is built from the sent
  sections (`GroundingIndex::of`), not the whole context, so the finish can
  rebuild it; `partition_grounded_refs` works on any `GroundedRef` and returns
  each removed item with its reason.
- `Debug` of `NoteDocument`, `NoteContextRequest` and `NoteContext` leaves
  titles, bodies, the query and the blocks out.

Ported tests (L4): `note-context.test.ts` (`note_context::tests`; its
grounded-reference cases in `grounded::tests`) and the note-context cases of
`injection.test.ts` (`injection_tests`: the fence, excluded notes, redaction
and hidden text, the byte budget, a compromised model's output, hijacked
outputs with the note input, and each fixture's context and cleaned output
against the reference). Not ported: the `fetch` spy (the crate has no network
path; `the_crate_has_no_path_to_processes_sockets_or_files` checks the
sources).

`commitment-parse.ts` and `task-parse.ts` are the core's `app::capture` (A13,
"Capture" below). The transport, keys, run registry and the store-backed
`AccessSource` and `SpendLedger` are the app's (`src-tauri/src/assistant/`,
B10): `Assistant::connect` returns the gated port (`PolicyLlm<HttpLlm>`) or
why a use-case stays manual, and the HTTP retries, timeouts, fallback chain and
key handling are tested there against a fake provider on 127.0.0.1
(`check_spend_ledger` runs against `StoreLedger`). Consent records the
address's host, written by the app (`assistant::commands::record_consent`);
`settings::update` still records `LLM_PROVIDER` and is used only for the
budget. Never: `contract-eval.ts` and `injection-eval.ts` (live
provider checks). Ported in L1: `registry.test.ts` for the copied files,
`output-contract.test.ts` (optional properties on a synthetic schema),
`fake-llm.test.ts` but the circular input, the pure cases of
`prompt-limits.test.ts`, and the `FakeLlm` cases of `dispatch-hook.test.ts`.

CI: the prompts are Markdown that a Rust build reads, so `scripts/ci-changes.mjs`
runs the Rust job for `crates/planner/llm/prompts/`.

## Fork changes

Changes made here after the import, each for a fork decision (`DECISIONS …`)
or a plan task (`PHASE2-PLAN …`, labels as `AGENTS.md` explains).

### Embedding (PHASE2-PLAN §2.1–2.2, task A1)

The desktop app keeps the planner's tables in its own database file and
connection instead of opening a planner `Store`:

- `ohmydate_store::apply_migrations(&mut Connection)` applies the planner
  migrations to a connection the host owns. It never writes the `.pre-vN`
  copy (the host owns backups), needs `PRAGMA foreign_keys = ON` (otherwise
  `StoreError::ForeignKeysOff` before any write) and no open transaction.
  The planner migrations reference no host table.
- `ohmydate_store::verify_schema(&Connection)` reads the planner schema version
  (0 when its tables were never created) and checks the applied history
  against this build without writing: `NewerSchema` and `MigrationChanged`
  as at open. For a backup the host is about to restore.
- `ohmydate_app::ensure_owner(&Unit, &OwnerDefaults)` creates the owner row and
  the Inbox when missing, inside the caller's write transaction. `App::open`
  calls it after its idempotency housekeeping.
- The operating-system adapters moved from the server crate to
  `ohmydate_store::system`: `SystemClock`, `OsRandom`, `is_iana_time_zone`
  (`server::contract` re-exports it) and `system_time_zone()`, which now
  returns `None` when there is no usable zone (the server still falls back to
  `UTC`). `server::system` keeps the test clock, the launch token, the data
  directory and the locale.
- `ohmydate_app::local::OwnerZone` turns local days and wall-clock times of the
  owner's zone into instants and back (a day starts at its first instant; a
  skipped time moves forward, a repeated one is its first occurrence).
- `ohmydate_app::ai_runs::sweep(&Unit, device)` clears what AI calls of a
  previous process of `device` left in flight (its pending runs, their open
  reservations, sessions waiting for one of its results, and what no device
  claims; "Which device makes an AI call"). Run it once at start in a write
  transaction, before any AI call; `App::open` does, as `App::DEVICE`.

### Tasks that replace Rhythm's calendar todos (DECISIONS D4, PHASE2-PLAN §2.7)

Migration 0005 (`task_calendar`) adds four columns to `task`, all synced user
data:

| Column | Meaning | Rule |
|---|---|---|
| `due_all_day` | 1 when the due is a whole day | then `due_at` is the start of the next day in the owner's zone, and the day is the local date just before it (`OwnerZone::due_date`) |
| `reminder_minutes` | how long before the due to remind | 0, 10, 30, 60 or 1440; needs a due; an all-day due allows 0 and 1440 |
| `origin_kind`, `origin_ref` | what the task was made from | `notice` with `["<source_id>", "<external_id>"]` or `cybercampus` with `["<course_key>", "<category>", "<item_id>"]`, a compact JSON array of strings; both or neither |

`CHECK`s hold the rules of the table and that `origin_ref` is a JSON array.
The domain refuses the same input first with 422 issues (`dueDate`,
`reminderMinutes`, `origin.ref`) and also checks the reference: as many parts
as its kind has, each non-blank text without NUL and at most 1,000 UTF-16
units.

- `TaskCreate` gains `due_date` (`YYYY-MM-DD`, exclusive with `due_at`),
  `reminder_minutes` and `origin`; `TaskPatch` the same as nullable fields.
  A patch value in `due_at` or `due_date` replaces the due whatever its kind
  (values in both are refused), `null` in either clears it when the other
  sets nothing, and clearing the due clears its reminder unless the patch sets
  one (which is then refused). A reminder the patch keeps is checked against the new
  due (an all-day due refuses a kept 10-minute reminder).
- This is a deliberate difference from SERVER-SPEC §4.8, where the domain has
  no date-only due. The HTTP contract is unchanged: its handlers never set the
  new fields and `dto::task` leaves them out (an all-day due shows as its
  `dueAt`). Sync (phase 5) decides their wire form.
- New use-cases in `app::tasks`: `list_due_between(from, to)` (live tasks of
  any status due on those local days, at most 366 days, by day with all-day
  ones first, then due time), `list_open(due_through)` (live tasks not done;
  with a day, only those due on it or before; undated ones last) and
  `list_by_origin(origin)`.

### Manual planning intake (DECISIONS D18, PHASE2-PLAN §2.8, task A2)

Migration 0006 (`intake`) adds the manual path of "계획 세우기". Every table
is synced user data with the fork's sync fields (D12: id, `version`,
`deleted_at`, `updated_at`); JSON columns hold the contract's camelCase
shapes.

| Table or column | What |
|---|---|
| `goal` | what a plan is for: `title`, `target_date`, `status` (`active`, `completed`, `archived`) |
| `task.goal_id`, `task.goal_position` | the goal whose approval made the task and its place in that goal's list (unique per goal); both or neither. Only an approval sets them (`Task::goal`); they stay when the task is deleted |
| `intake_session` | the interview: `state`, `input` (the contract's `IntakeInput` plus `dueDate`), `origin_kind`/`origin_ref` (as on `task`), `detected_type`, `round`, `manual`, `error` |
| `intake_answer` | one row per answer, skip or "I don't know": `question_key`, `question_text` as shown, `answer` `{action, value?}` |
| `agent_run`, `agent_proposal` | the (here deterministic) run behind a draft and the draft itself, kind `intake.decomposition:<session id>`, the newest one current; cost in micro-dollars |
| `estimate` | a task's P50/P90 in minutes, `method`, `confidence`; one current per task |

Not created: `intake_approval`/`intake_approval_step` (approval is one
transaction, and the goal link on `task` replaces the ledger, blueprint §6.5),
`estimate_evidence` and `outbox_event` (nothing reads them). The template
tables and `intake_session.template_id` came with 0011 ("AI readiness"
below).

| Contract operation | Use-case |
|---|---|
| `createIntakeSession` | `app::intake::create_session` |
| `getIntakeSession` | `app::intake::get_session` |
| `answerIntakeQuestions` | `app::intake::answer_questions` |
| `getIntakeDraft` | `app::intake::get_draft` |
| `updateIntakeDraft` | `app::intake::update_draft` |
| `approveIntakeDraft` | `app::intake::approve_draft` |
| `cancelIntakeSession` | `app::intake::cancel_session` |
| `listGoals` | `app::goals::list`; `app::goals::task_ids` resolves a `{goalId}` scope |

`domain::intake` ports the state machine, the question planner, the
decomposition rules and the manual draft (SERVER-SPEC §7.9–7.10). Without an
HTTP validator in the desktop path, the contract's schema rules are domain
functions too: `validate_intake_input`, `IntakeInput::set` (an answer value
for one field) and `check_draft_shape`. `find_cycle` (the cycle search of
`assert_acyclic` over any node type) and `validate_task_origin` are now
public. No HTTP handler was added; the server is unchanged apart from a test.

Deliberate differences from the reference:

- Without a provider (the use-cases without `_ai`, which the app calls
  until B15) every session is `manual` with `error = llm_unavailable`, and
  the draft is the fixed prep → work → review outline. The AI path is "AI
  decomposition" below. Templates, type confirmation, pause, resume and
  manual mode are in "AI readiness" below.
- A call is one transaction. Approval writes its tasks, dependencies,
  estimates (`template` 0.6, or `personal` 0.5 for a step whose estimate the
  user edited, on the five-minute grid), goal links, the session state
  (`feasibility_check`) and the draft's `approved` decision inside a
  savepoint, so a failure leaves nothing even if the caller commits. There is
  no lock, ledger or succession wait; a second approval is 409.
- A new session is stored once, at version 1 (the reference stores it and
  then the detection result, version 2).
- Text follows the owner's locale (`OutputLanguage`: Korean for `ko` and
  for anything that is not a language tag, English otherwise; only the
  tag's shape is checked, not ICU's language list): questions, assumed
  defaults, assumption lines (`마감: 마감 없음` / `dueAt=no deadline assumed`),
  the manual draft, and approved task descriptions (`목표:`/`완료 기준:` /
  `Goal:`/`Done when:`). The reference writes questions and descriptions in
  English only.
- Fork additions: `IntakeInput::due_date` (an all-day due that answers
  `dueAt`; an answer to `dueAt` replaces it) and a session `origin`;
  approval gives both, the input's priority (3 when none) and its focus limit
  to every task.
- Stricter than the schema: the intake title and step titles must not be
  blank (they become task titles), NUL is refused in all text, and lengths
  count UTF-16 units. The manual draft trims the title and deliverable, and an
  empty deliverable falls back to the title.
- A goal lists its tasks by approval, then step number; the reference orders
  by session creation. They differ only when two sessions of one goal are
  approved out of creation order.

### Plans and their candidates (PHASE2-PLAN §3, task A3)

Migration 0007 (`planning`) adds the plan tables of oh_my_date's 0007 and
the audit log of its 0001, each with the fork's sync fields (D12: id,
`version`, `deleted_at`, `updated_at`):

| Table | What |
|---|---|
| `plan` | a scope (`{"goalId"}` or `{"taskIds"}`), horizon, time zone, the availability version it was made for, `status` (`draft`, `active`, `superseded`) and `current_version_id`, a deferred reference to a version of the same plan |
| `plan_candidate` | one scheduler candidate: `position`, `policy`, `blocks`, `metrics`, `explanation` with `explanation_items`, the diversity note with its items (first candidate only), `feasible`, `deficit_min`, `input_hash`, `generator_version` |
| `plan_version` | an approved state: `seq` per plan, `candidate_id` (no reference), `created_by` (`user`, `replan`), the availability version |
| `schedule_block` | an approved block of a version: task, `[start_at, end_at)`, `locked`, `status` (`planned`, `done`, `skipped`, `moved`, `superseded`) |
| `schedule_approval` | one approval: version, idempotency key (unique), availability version |
| `audit_event` | actor, action, entity and id, `diff_summary` (ids and states only) |

Blocks that are not superseded must not overlap; the approving code checks
that in its write transaction (blueprint 15 §3.2) with `store::invariants`,
served by the partial index `schedule_block_active_start_idx`. The store
reads and writes plans, candidates, versions and blocks (`store::plans`,
`store::blocks`), approvals (`store::approvals`) and the audit log
(`store::audit`).

| Contract operation | Use-case |
|---|---|
| `createPlan` | `app::plans::create` |
| `getPlan` | `app::plans::get` |
| `regeneratePlan` | `app::plans::regenerate` (the plan version is an argument) |

`app::planning` ports what every scheduler input is built with
(SERVER-SPEC §5.5, §5.13): `session_bounds` (`schedulingSessionBounds`,
FU-96), `planning_task_set` (scope plus dependencies, without done tasks;
`ScopeMode::Create` answers 422, `Conflict` 409), `resolve_extra_tasks`,
`gather` (everything a plan reads, in the reference's order), `assemble`
(`assembleScheduleInput`) and `derive_seed` with the `create`,
`regenerate`, `approve` and `preview` keys. Approval and the edit preview
use them (below); replanning and Today are to.

Checked against the reference: given the same rows, oh_my_date's
`assembleScheduleInput`, `deriveSeed` and `generate` (run with Node from
its `services/api/dist` and `packages/scheduler/src`) made the same input,
seed, `inputHash` and result as this crate, for a new plan and for the
regeneration of an active plan with history and movable blocks. The test
`the_same_state_plans_the_same_bytes_and_the_result_hashes_are_pinned` keeps
those seeds and result hashes (SHA-256 of the canonical JSON).

Deliberate differences from the reference:

- A `{goalId}` scope leaves out tasks deleted since the approval; a goal
  with none left is "no tasks to plan" (422, or 409 after creation). The
  reference calls a deleted goal task unknown and refuses the plan.
- The horizon is kept and hashed in its canonical spelling
  (`2026-11-11T00:00:00.000Z`), so the seed of a new plan does not depend
  on how the request wrote it; the reference seeds from the request's text.
- Blocks in force are read in `(start_at, id)` order (the reference reads
  them in no order), appointments by start and id as in the reference, so
  the same rows always give the same input.
- Regenerating soft-deletes the old candidates (the reference deletes them);
  a candidate keeps its `position` instead of relying on `(created_at,
  id)`, and the coded items have columns of their own instead of an
  envelope object at the end of `explanation`. Parameters of a coded item
  come back ordered by name.
- Every appointment that does not expand is 422 under `/commitments`
  (the reference answers only rule errors so and the rest with 500), and a
  time zone failure of the generator on a validated input (a horizon at the
  edge of the calendar) is 422 under `/horizon` (500 there).
- `deficit_min` refuses a candidate whose shortfall is not whole minutes
  instead of rounding it (with whole-minute estimates it always is).

### Approval, edit preview, blocks and locks (PHASE2-PLAN §3, task A4)

| Contract operation | Use-case |
|---|---|
| `previewPlanCandidateEdit` | `app::approvals::preview_edit` (the plan version is an argument) |
| `approvePlanCandidate` | `app::approvals::approve` (the availability version and the idempotency key are arguments) |
| `listScheduleBlocks` | `app::blocks::list` |
| `lockScheduleBlock`, `unlockScheduleBlock` | `app::blocks::set_lock` (the block version is an argument) |

Both the preview and the approval assemble the scheduler input as plan
creation does (`app::planning`, seed keys `preview` and `approve`) and
give the blocks to the scheduler's validator. Findings of H1–H8 are the
preview's answer and refuse an approval with 422 `constraint_violation`
(`DomainError::ConstraintViolation` with `domain::PlanViolation`s, which
the server writes as the problem's `violations`); a block of a task the
plan cannot place or outside the horizon is the request's fault (422 under
`/blocks` or `/editedBlocks`, or 409 for an unedited candidate). An
approval supersedes the plan's blocks from now on except locked blocks of
tasks it keeps and finished blocks (task A16, D35), releases the future blocks of deleted tasks in any plan,
writes the version, its blocks, the plan (`active`) and the
`schedule_approval` row, and answers a repeated key with the version it
made. A lock changes only the block's `locked`; the block and its plan
take their next version and the audit log gets `schedule_block.locked` or
`.unlocked` with the plan id, the state and the version.

`store::invariants` holds what the schema cannot: blocks in force (not
superseded, not deleted, whatever their plan, as the reference's exclusion
constraint) never overlap. The approval checks the blocks it wrote against
their neighbours (`overlap_among`) and answers an overlap with 422
`h1_active_block_overlap`, which the caller's rollback undoes; `check` goes
over a whole file for tests and backup verification. Property tests write
random blocks through that check and compare it and the whole-file check
with a brute-force oracle.

Deliberate differences from the reference:

- Everything runs in one write transaction, so the reference's second
  reads inside its approval transaction (the plan version read before it,
  the scope tasks' state) cannot differ from the first and are not
  repeated. The scope's vanished tasks are still a 409.
- No `outbox_event` `plan.approved` (the fork has no outbox; sync is
  phase 5) and no planner-side task identity rows (tasks are local).
- An approval returns its blocks in `(start_at, id)` order, as a replay
  does; the reference answers a new approval in candidate order.
- Edited instants are parsed (fractions beyond milliseconds truncated, as
  `Date.parse` does) and the validator audits that canonical spelling; the
  reference audits the request's text.
- The idempotency key must be 1 to 200 characters without NUL
  (`/idempotencyKey`) and the block list's limit 1 to 500 (`/limit`); the
  reference left both to its HTTP validator. A block of a deleted plan
  version is not listed and cannot be locked (the reference has no version
  soft delete).
- `DomainError` is `PartialEq` but no longer `Eq`: a violation carries
  numeric parameters.

The reference keeps a finished task's future blocks in force, so approving
another plan over them is 422 `h1_active_block_overlap` until their own plan
is approved again; the fork releases them when the task is finished or
deleted (D29, "Estimation learning and finished tasks' blocks" below). The
refusal stays for blocks the validator does not audit, such as those of a
task changed outside the use cases
(`a_block_the_validator_does_not_see_still_refuses_an_overlapping_approval`).
The reference's block-lock cases that need replan proposals are ported with
regeneration where it stands in; of the Today ones, the version a lock moves
is ported with Today and the stale proposal with Today proposals (below).

### Today (PHASE2-PLAN §3, task A5)

| Contract operation | Use-case |
|---|---|
| `getToday` | `app::today::get` |
| `acceptToday` | `app::today::accept` (the plan version is an argument) |

The caller names the local day (`YYYY-MM-DD`; anything else is 422 under
`/date`). The day reads every plan in force and their blocks in force, from
every live version of each; which plans, and the zone the day is read in,
are under "Today across every plan in force" below. A block belongs to the
local day of its start in the day's time zone, converted by `OwnerZone`, so
the day of a clock change has 23 or 25 hours. The day shows:

- its first three blocks not over (planned and not ended, or under a focus
  session), by start whatever their plan, each with its plan's id and
  version, and how many of its blocks are finished and how many more are
  left (task A16, D36; the reference: its first three whatever their
  status);
- the slack: the least, in whole minutes rounded down, over the open tasks
  of the plans' blocks and scopes that still exist and are due within seven
  days (overdue ones included), counted from the end of the task's last
  block, or from now when that is later; 0 when no task counts;
- the risk: `high` for an overdue task or a negative slack, `medium` when
  the day's blocks still to start add up to more minutes than the daily
  focus limit, `low` otherwise, with at most twenty reasons (overdue tasks,
  then the slack, then the limit);
- every plan in force with its version.

Without a plan in force the day is empty, with no plans, in the
availability's time zone. `accept` writes nothing; it takes the plans and
versions the caller saw. A lock moves its plan's version and so that of the
day's blocks of the plan (block-lock.test's "Today.version follows the plan
revision after a lock").

Checked against the reference: oh_my_date's `TodayService.getToday` (run with
Node from `services/api/src`, over stores answering the same rows) gave the
slack, risk, reasons, time zone and blocks that `app::today::tests` expect,
case by case, the New York clock changes of 2026 included.

Deliberate differences from the reference:

- Every plan in force takes part, not only the one changed last, and the
  versions are per plan (DECISIONS D33; "Today across every plan in force").
- The block of a task that no longer exists has no title (`None`), for the
  app to word; the reference shows `Task`.
- A day's block is the whole stored block, with the lock state and version
  that locking needs (PHASE2-PLAN §2.5); the contract's `TodayBlock` has the
  id, task, title, times and status.
- Reasons are `today::RiskReason` values; `token()` gives the contract's
  text (`task_overdue:<taskId>`, `negative_slack:<n>`,
  `daily_focus_cap_exceeded:<n>`).
- Blocks come in `(start_at, id)` order and the risk reads their tasks in
  that order, then the scope's, so the overdue reasons have a fixed order;
  the reference reads the blocks in no order.
- `accept` takes no block ids: the reference's request may name them but
  it never reads them.

Kept from the reference, worth knowing: the day's minutes still to start
count blocks whatever their status (a done block starting later counts), the
slack reads a task's past blocks too, and the daily limit is the current
availability's, not the one the plan was made with. The slack of a long
overdue task may pass the contract's ±100,000.

### Focus sessions (PHASE2-PLAN §3, task A6)

Migration 0008 (`sessions`) adds the session tables of oh_my_date's 0009,
each with the fork's sync fields (D12: id, `version`, `deleted_at`,
`updated_at`):

| Table | What |
|---|---|
| `work_session` | one focus session: task, optional block, `state` (`active`, `paused`, `completed`, `abandoned`), `started_at`, `ended_at` (set exactly when it ended), `focused_sec`, `paused_sec`, `client_id`; at most one live row is active (`work_session_one_active`) |
| `task_completion_review` | the review of a completed session: `outcome` (`done`, `partial`, `blocked`), `reason_chips` (a JSON array of chip names; the code checks each), `note` (personal text, at most 2,000); one live review per session |
| `estimation_feedback` | one learning sample: task, `estimated_p50`, `actual_focus_min`, `quality` (`ok`, `outlier`, `excluded`) |

| Contract operation | Use-case |
|---|---|
| `createSession` | `app::sessions::create` |
| `getSession` | `app::sessions::get`; `app::sessions::active` reads the active one |
| `listSessions` | `app::sessions::list` |
| `pauseSession`, `resumeSession`, `completeSession` | `app::sessions::pause`, `resume`, `complete` (the session version is an argument) |
| `reviewSession` | `app::sessions::review` (the session version is an argument) |

`domain::session` holds the state machine and the time arithmetic
(SERVER-SPEC §6.3, `WorkSession::apply`). A start is the client's time
clamped to [now − 24 h, now + 2 min]. An event's time is the client's clamped
to [start, now + 2 min] and never before the session's cursor (its start plus
the seconds it counted); the whole seconds from the cursor to the event count
as focus when the session was active and as a pause when it was paused.
Client times out of range or out of order are clamped, never refused: 409
`session_state_conflict` is only for a transition the state does not allow,
and 409 `active_session_exists` for a second start or a resume while another
session is active (paused sessions do not count). A replayed event names a
version that is no longer current and is 412, so it lands once.

Completing marks the session's block `done` as its next version in the same
transaction, unless the block was superseded or deleted. A review, only of a
completed session and only once, writes the review and the learning sample
together and leaves the session's version: the task's base P50 (its latest
live base estimate, by creation and id; 0 without one) against the focus of
all its completed sessions, in minutes rounded half up, `outlier` when
either is 0. Estimation learning then recomputes in the same transaction and
the answer carries the sample's quality after it ("Estimation learning and
finished tasks' blocks" below). `DomainError` gains `ActiveSessionExists` and
`SessionStateConflict`, which the server answers with those two 409 codes.

Checked against the reference: oh_my_date's `SessionService` (run with Node
from `services/api/src` over an in-memory store) gave the same starts,
seconds, ends and errors as `domain::session` for the reference test's trail,
fractions of a second, out-of-order and future client times and both ends of
the start window; `a_replayed_trail_counts_what_the_reference_counts` keeps
one trail.

Deliberate differences from the reference:

- The use-cases check what the reference left to its HTTP validator:
  `clientId` of 1 to 200 UTF-16 units without NUL (`/clientId`), the
  instants (`/clientStartedAt`, `/clientAt`), at most ten distinct reason
  chips (`/reasonChips`), a note of at most 2,000 UTF-16 units without NUL
  (`/note`), a list limit of 1 to 100 (`/limit`) and a session id as cursor
  (`/cursor`). These are 422 here, 400 there, and come before any lookup.
- A start for a deleted task is 422 under `/taskId`, as for an unknown one
  (the reference only had the foreign key, which a soft-deleted row passes).
- A soft-deleted block is not marked done (the reference has no soft delete).

Kept from the reference, worth knowing: the block's status is not read at
the start (a done or superseded block of the same task is accepted), a block
already done is marked again (its version moves), completing a block changes
neither its plan's version nor its `updated_at` (Today's version stays), the
list's cursor is the last session's id (newest id first, 20 by default), and
the estimated P50 stays the base one after learning replaced the current
estimate.

### Today proposals (PHASE2-PLAN §3, task A7)

Migration 0009 (`today_proposals`) adds the `today_proposal` table of
oh_my_date's 0010 with the fork's sync fields (D12: id, `version`,
`deleted_at`, `updated_at`). The reference's `payload` object is columns
here; the two block lists are JSON in the contract's camelCase shapes.

| Column | What |
|---|---|
| `plan_id`, `kind` | the plan in force whose blocks the proposal changes; `shrink` or `reschedule` |
| `date`, `time_zone` | the day the caller looked at (recorded, never computed with); the plan's zone |
| `blocks` | the blocks it changes as the user is shown them: `[{blockId, taskId, startAt, endAt}]` |
| `candidate_blocks` | every block its approval writes: `[{taskId, startAt, endAt}]` |
| `base_plan_version_id`, `base_plan_version` | the plan's current version (of the same plan) and the plan's own version when it was made |
| `availability_version` | the availability version it was checked against |
| `state`, `approved_version_id`, `expires_at` | `pending`, `approved` or `expired`; the version its approval made, set exactly when approved (not in the reference); a day after it was made |

| Contract operation | Use-case |
|---|---|
| `shrinkToday` | `app::today_proposals::shrink` (the version of the block's plan is an argument) |
| `rescheduleToday` | `app::today_proposals::reschedule` (the version of the blocks' plan is an argument) |
| `approveTodayProposal` | `app::today_proposals::approve` (the availability version and the idempotency key are arguments) |

A proposal changes blocks of one plan in force, the plan of the blocks it
names, that are in force, have not started (one starting now has not) and
are not locked. `shrink` ends one
block earlier at the same start (1 minute to its length). `reschedule`
moves 1 to 50 blocks in start order, each keeping its length, to the first
free room on the five-minute grid of UTC time from five minutes after its
start, or from the start of `to_date` (a local day of the plan's zone
inside its horizon), that misses the blocks placed before it. The free time
is the availability less the appointments and every other future block in
force. The candidate, the plan's future unlocked blocks with the changed
ones replaced, goes to the scheduler's validator with Today's own input
(`TodayService.#scheduleInput`: every task with a block in force, in the
plan's zone and horizon, seed 0; the other plans' future blocks and this
plan's locked ones fixed; a task with fixed minutes and no block in this
plan only audited). Any finding but a task left short (H7 "short by") is
422 `constraint_violation`. Only the proposal is written.

The approval is 409 `illegal_transition` for a proposal already approved or
past `expires_at`, when its plan is no longer in force or has another
current version, and when a task of the candidate was deleted or finished
since; 412 `version_conflict` when only the plan's version moved (a lock);
412 `availability_changed` when the caller's or the current availability
version is not the proposal's. It validates the same blocks again over the
current state, supersedes the plan's unlocked blocks from now on in every
version (locked and finished ones stay the same rows) and writes the version (`seq` one
more, reason `shrink` or `reschedule`, the current availability version),
one planned unlocked block per candidate block, the plan at its next version,
the `schedule_approval` row and the proposal as approved. As for plan
approval, a written block that overlaps a block in force the validator did
not see (one of a deleted plan) is 422 `h1_active_block_overlap`, which the
caller's rollback undoes.

Checked against the reference: oh_my_date's `TodayService` (`shrink`,
`reschedule` and `approveProposal` with its `prepare` callback, run with
Node from `services/api/src` over stores answering the same rows) gave the
proposed blocks, candidates and refusals that `app::today_proposals::tests`
expect: the reference tests' rows, a move next to another plan's block (H6),
two blocks where a room's first fit collides (these two now differ on
purpose, task A16 below), the last block of the horizon,
a target day on New York's return to standard time, an approval after the
estimate dropped (H7) and one at expiry after the block started (H1, H7).

Deliberate differences from the reference:

- **A proposal records the availability version it was checked against:
  the current one when it is made.** The reference records the plan's (the
  version its candidates were last generated for) and requires it to be the
  current one at approval, so once the hours or an appointment changed
  after the plan's last generation every Today proposal was 412 at approval
  (SERVER-SPEC §9.6). For the same reason the reference's check that the
  active plan's availability version is the proposal's is left out; the
  current version must still be the proposal's.
- An approval sent again under its key returns the version it made, found
  through `approved_version_id`; the key of any other approval is 422
  `idempotency_mismatch`. The reference compares only the plan and looks at
  the proposal's state first, so its replays come from the HTTP layer.
- Everything runs in one write transaction, so what the reference reads
  before its approval transaction and again inside it is read once. No
  `outbox_event` `plan.approved`.
- The use-cases check what the reference left to its HTTP validator, first
  and as 422 (400 there): `/date` and `/toDate` are days, `/targetMin` 1 to
  100,000, `/blockIds` 1 to 50 ids, `/idempotencyKey` 1 to 200 characters
  without NUL.
- Without a plan in force the 404 names `active plan` without an id.
- Blocks are read in `(start_at, id)` order, so blocks with the same start
  move in a fixed order (the reference reads them in no order).

Kept from the reference, worth knowing: `to_date` is where the search
starts, not a limit, and without it the search is not limited to the day; a
shrink is not put on the grid; a future block marked `skipped` (nothing in
the app writes that status) is in the candidate and comes back `planned`;
several proposals can be pending, and the first one approved
makes the others 409; nothing writes `expired`, a proposal past its expiry
stays `pending` and is refused by the time alone.

### Notes (PHASE3-PLAN §2.8, task A8)

Migration 0010 (`notes`) adds the note tables of oh_my_date's 0013 with the
fork's sync fields (D12: id, `version`, `deleted_at`, `updated_at`) and no
`owner_id`:

| Table | What |
|---|---|
| `context_document` | a note: `title` (1–200 characters, not blank), `body_md` (raw Markdown, at most 262,144 UTF-8 bytes), `sensitivity` (`P1` or `P2`, a label nothing acts on), `llm_allowed` (the note's own consent to AI calls), `source` (`manual` or `task_description`) and `source_task_id` (set exactly for a promoted note, a foreign key to `task`; at most one live promoted note per task) |
| `context_document_fts` | the search index replacing the reference's `body_tsv`: an external-content FTS5 table over `title` and `body_md` with the `trigram` tokenizer, kept in step by three triggers. It indexes every row, deleted ones too, so FTS5's `integrity-check` holds; queries filter `deleted_at`. Its rowid is `context_document`'s implicit rowid, which `VACUUM` and `VACUUM INTO` keep (`store::notes` test) |
| `document_link` | a note's link to a goal, a project or a task (`target_kind`, `target_id`; no foreign key, the target is checked when linked); one live link per note and target |
| `note_ai_usage` | which note an AI run received, never its text: `agent_run_id` (a foreign key to `agent_run`), `purpose`, `document_version`, `body_hash`, `section_hashes` (a JSON array of 1–64; the code checks each hash), `sent_bytes`; one live record per run and note |

| Contract operation | Use-case |
|---|---|
| `listDocuments` | `app::notes::list` |
| `createDocument` | `app::notes::create` |
| `getDocument` | `app::notes::get` |
| `updateDocument` | `app::notes::update` (the note version is an argument) |
| `deleteDocument` | `app::notes::delete` (the note version is an argument) |
| `addDocumentLink` | `app::notes::add_link` (the note version is an argument) |
| `removeDocumentLink` | `app::notes::remove_link` (the note version is an argument) |
| `listDocumentAiUsage` | `app::notes::list_ai_usage` |
| `promoteTaskDescription` | `app::notes::promote_task_description` (the task version is an argument) |

In Rhythm each operation is one command, `planner_<verb>_note…` and
`planner_promote_task_description` (task B9, `docs/ARCHITECTURE.md`).

`domain::note` holds the rules (`validateNoteContent`): a title that is not
blank by JavaScript's `trim` and at most 200 code points, kept as written; a
body of at most 65,536 code points, which bounds it to 262,144 bytes; no NUL
in either; at most 50 live links. Lengths are code points here, not UTF-16
units as for task titles. A link target is a live goal, a project (archived
ones too) or a live task of the file, else 404 named by its kind. Linking,
unlinking and any field change move the note's version, which makes its
earlier usage records `stale`; a deleted note leaves every listing, search
and AI context, and every read or change of it is 404. `store::notes` also
writes usage records (`insert_usage`) and picks the notes an AI call may take
(`linked_for_context`: live, `llm_allowed`, with a live link to one of the
targets, newest change first, then the smaller id) for the AI tasks that
follow (L4, A14).

Search is Rhythm's notice search (DECISIONS D26). The query alone is
normalised (`app::notes::search_terms`): NFKC, lower case, split at every
character that is not a letter or a digit, each term cut to 64 code points,
repeats dropped, the first eight kept; a query without a term matches
nothing. A term of three or more characters must match the trigram index (a
substring of the title or the body, case-insensitive), a shorter one must be
found in the title or the body by `LIKE` (ASCII case-insensitive), and every
term must match. Matches come with more terms found in the title first
(Rhythm's notice order), then `bm25` with the title weighted 10 to the
body's 1 when a term is indexed, then the newest change, then the larger id.
Without a query the list is the newest change first. Listings and usage
lists page by the reference's offset cursor (base64url of `n1:<offset>`, at
most seven digits), 20 a page by default, a limit cut to 1–100 as the
reference does.

Checked against the reference: `notes-service.test.ts` and the API test
`notes.test.ts` are ported to `app::notes::tests` (owner isolation and
idempotent replay have no counterpart here: one owner per file, and in-app
calls keep no idempotency records), `packages/domain/test/notes.test.ts` to
`domain::note`'s tests. `noteSearchTerms`, run with Node on the test's
queries, gave the terms `search_terms` gives, except for the case below.
Rhythm's backup round trip (`backup::populated_tests`) compares every table,
the FTS5 shadow tables included, and passed both as committed and, in a
local run, with notes added to its profile (PHASE3-PLAN R7): nothing needed
filtering.

Deliberate differences from the reference:

- **Search finds a word inside a longer one** ("문을" finds "논문을"); the
  reference's PostgreSQL `simple` prefix query (`token:*`) did not, and
  ranked by `ts_rank`. Matching sets and order differ from the reference's.
- **Promotion copies the task's description as it is**: here it is the
  user's plain text, so the reference's HTML-to-Markdown conversion
  (`taskDescriptionToMarkdown`) is not ported (blueprint 15 §6.7). A
  description that is missing or blank by JavaScript's `trim` is 422
  `/description`.
- A removed link is soft-deleted (D12), not deleted; the same target can be
  linked again as a new link.
- The use-cases check what the reference left to its HTTP validator: more
  than 50 links at creation (422 `/links`, before any target is looked at)
  and a query of 0 or more than 200 characters (422 `/q`). A patch without
  fields, which the contract does not allow, changes nothing and keeps the
  version (as a project patch does); the reference's use-case bumped it.
- A term is letters and digits by `char::is_alphanumeric`, the reference's
  `\p{L}`/`\p{N}` plus the vowel signs some scripts combine
  (`Other_Alphabetic`): "हिन्दी" gives "हिन" and "दी" here, three single
  consonants there. Korean and English split the same.
- Everything runs in one transaction, so the reference's second check of a
  duplicate promotion or link inside its lock is the first one here.

Kept from the reference, worth knowing: `stale` compares versions, not body
hashes, so a link change makes earlier records stale; an offset cursor can
repeat or skip a note that changed between pages; links to a target deleted
later stay; a usage record's run status can be `cancelled`, which the
contract's enum lacks; the title of a promoted note falls back to
`Task description` when the task's trimmed title is empty, which a task
here never is.

### Today across every plan in force (DECISIONS D33, task A15)

The reference's Today reads one plan, the active one changed last
(`getActivePlan`). Here a goal planned on its own gets a plan of its own, so
with two goals scheduled one by one the reference's day showed only the
later goal's blocks, and its proposals, slack and risk saw that plan alone.
Every plan in force takes part instead:

- `store::plans::in_force` replaces `store::plans::active`: every live,
  active plan with an approved version, by id.
- `today::get` shows the first three blocks starting on the day of all those
  plans together, by start (then id); since task A16 the first three not
  over (D36). The slack and the risk read the tasks
  of every plan's blocks and scope (the blocks' tasks first, by first block,
  then each plan's scope in plan order), and the day's minutes still to
  start add up the blocks of every plan.
- The day's single `version` is gone. Each `TodayBlock` carries `plan`
  (`TodayPlan { id, version }`, the plan's own version, which a proposal of
  the block expects), and `Today.plans` lists every plan in force with its
  version; it is empty without one (the reference's version 1). `accept`
  takes that list: 409 `illegal_transition` "the plans in force changed"
  when the plans named are not the ones in force, 412 `version_conflict`
  when one of them is at another version.
- The zone: the plans' when they all have the same one (so the one plan's,
  as before), the owner's (`owner.time_zone`) when their zones differ, the
  availability's without a plan. `today::current_date` is today in that
  zone, for a caller with no day to name (the app's `planner_today` without
  `date`).
- Proposals: the blocks named decide the plan, found through each block's
  version whatever the block's status (`store::blocks::plan_of`), so a block
  id read before an approval of its plan meets the moved version as 412. The
  caller's version is that plan's. Blocks of two plans are 422 under
  `/blockIds` ("the blocks must all be of one plan"); a block of no plan in
  force is 422 under `/blockId` or `/blockIds`, after the 404 when no plan
  is in force at all. The snapshot, the validation (every other plan's
  future blocks fixed) and the approval's overlap check are A7's unchanged:
  they already covered every block in force.
- Approval: another plan coming into force does not make a proposal stale.
  It is 409 "the plan is no longer in force since the proposal was created"
  when its own plan left force while others remain, and 404 `active plan`
  when none is in force.

With one plan in force the results are the reference's, the shapes above
aside, with one change of order: an id that names no block, sent with a
stale version, is now 422 rather than 412, since the plan comes from the
blocks. The reference cases kept in `app::today::tests` and
`app::today_proposals::tests` pass with their single-plan expectations.

### AI readiness: spend ledger, runs, templates and detection (PHASE3-PLAN §2.2–2.3, task A9)

Migration 0011 (`ai_readiness`) adds what the AI path stands on before it
calls anything, with the sync fields of D12 on every table:

| Table or column | What |
|---|---|
| `llm_spend` | one row per provider attempt: `purpose` (`<prompt>@<version>`), `state` (`reserved`, `settled`; `released` is allowed and never written), `reserved_micro_usd`, `actual_micro_usd`, tokens, `created_at` (the reservation's instant, by which the windows count), `settled_at`, `settle_reason` (`actual`, `reserved_fallback`, `recovered`), `agent_run_id` (references `agent_run`) |
| `task_template` | `name` (1–200), `steps` (draft steps), `stats`, `source` (`user`, `system`), `confidence` |
| `task_type_fingerprint` | a template's `false_positive_count`; detection's penalty is the sum over its live fingerprints. `tags`, `keywords` (JSON arrays; a saved template's are detection's tokens, see "Templates saved from approved plans") and `meta` are kept and not read |
| `intake_session.template_id` | the template the user confirmed as similar |

| Contract operation or job | Use-case |
|---|---|
| `confirmIntakeType` | `app::intake::confirm_type` with `TypeConfirmation::{Similar { template_id }, NotSimilar}` |
| `pauseIntakeSession` | `app::intake::pause_session` |
| `resumeIntakeSession` | `app::intake::resume_session(…, run_in_flight)` |
| `enterManualIntakeMode` | `app::intake::enter_manual_mode(…, run_cancelled)` |
| `listTaskTemplates`, `getTaskTemplate` | `app::templates::list` (`TemplateListQuery`), `app::templates::get` |
| detection in `createIntakeSession` | `app::detection::detect`; pure `tokenize`, `score_template`, `detect_deterministic` |
| the gate's `SpendLedger` and `AccessSource` window | `app::spend::reserve`, `settle`, `window` (`window_at`), `totals` |
| a run's life (§7.11) | `app::ai_runs::start`, `complete`, `sweep`, `interrupt_orphaned` |

**The ledger** keeps `ohmydate_llm::SpendLedger`'s contract;
`testing::check_spend_ledger` runs against it in `spend::tests` (one data
file per owner). `reserve` refuses a limit that is not positive or an
estimate that is negative or over $1 billion (`InvalidLimit`) before it
changes anything, then recovers open rows older than `stale_after_ms` (the
reserving run's device's and those no device claims, "Which device makes an
AI call"), then refuses when the day, then the month, would pass its limit
(`ProjectedLimit`; reaching it exactly is allowed). A refusal is
`Ok(Reservation::Refused)`, so the caller commits the recovery (FU-54).
`settle` changes only an open row (a negative amount keeps the reservation)
and returns the window's totals; an unknown row gives zero totals, as the
reference. A row counts from its window's start with no upper bound, as the
reference. The windows are the owner's day and month in the owner's zone
(`window` reads `owner.time_zone`; a day starts at its first instant, a
start before 1970 is the epoch). A run's cost and tokens are its rows' sum
(open rows at their reservation), rewritten on every settlement, recovery and
completion of a run with rows (FU-76R-1 H1).

**Runs.** `start` writes a pending run (model `unknown`, the redaction
report as counts by kind) and `complete` records how a pending run ended
(`false` when it is no longer pending); an empty or NUL-holding model or
provider is kept as `unknown`, a long one cut to 200 characters. `sweep`
cancels the device's pending runs, recovers their open reservations and marks
the sessions that wait for one of its AI results
(`IntakeSession::looks_in_flight`) `ai_interrupted`, and does the same for
what no device claims ("Which device makes an AI call"); type detection also
becomes manual, a decomposition stays retryable. `App::open` runs it after
its idempotency housekeeping; an app that embeds the planner runs it once at
start.

**Detection** (`intake-agent-config@1`): `0.35 × name Jaccard + 0.25 + 0.30
× text Jaccard + 0.10 × source − 0.15 × min(rejections, 3) / 3` over the
first 100 live templates by name, then id; the first best scoring at least
0.5 is `similar` (from 0.5 to below 0.75 with `weak_similarity`). Tokens
are the lowercased title split at `[^\p{L}\p{N}]+` (`regex`, MIT/Apache-2.0,
already locked through `jsonschema`), at least two UTF-16 units long.
`tests/fixtures/detection-reference.json` holds what the reference computed
for 36 titles (Korean, English, Greek final sigma, Turkish dotted İ, Hindi
combining marks, astral letters, ties at sixteenths) against 8 templates:
the tokens, 864 scores with both similarities and the reasons (JavaScript's
`toFixed(3)`, ties up), and 144 detections over four catalogs; the scores
match bit for bit. To regenerate it, run Node 24 in oh_my_date at b7dbd54
with `--experimental-transform-types` and a resolve hook that maps relative `.js` imports to `.ts`
from `services/api`, import `src/application/intake/detection.ts`, and call
`tokenizeText`, `scoreTemplate` and `detectTypeDeterministic` (the script
was not committed).

**Intake operations.** Without a provider (the `_ai` variants are in "AI
decomposition" below), each is the reference's with no provider configured:
a session is manual and records `llm_unavailable`; a `similar` session
waits in `type_detection` for `confirm_type`. `Similar` records the template and moves to
`decomposition` with the manual draft (the template's own steps, "Templates
saved from approved plans") when no required field is open, else
to `clarification`; `NotSimilar` counts a rejection on the proposed
template's fingerprints (none when it has none) and clarifies as `new` with
`user_rejected_similarity` (at most ten reasons). `pause_session` and
`resume_session` move between `clarification` and `needs_input`.
`resume_session` retries an interrupted AI decomposition
(`IntakeSession::is_interrupted_decomposition`) when `run_in_flight` is
false: the error is cleared and, with no provider, the manual draft written
(version + 2). `enter_manual_mode` makes the session manual, `ai_cancelled`
when `run_cancelled`, else no error; out of `type_detection` it is `new`
(`manual_mode`) in `clarification`, and a decomposition without a draft
gets the manual one. A 404 for a template names `task template`.

Deliberate differences from the reference:

- No 270 s wait (PHASE3-PLAN §2.2): one process of a device makes its
  calls, so the sweep takes everything that device has in flight at start. `getIntakeSession` stays a read; the
  reference's check there is `interrupt_orphaned`, which the app calls when
  its run registry has no run of the session (a run must be registered
  before its preparing transaction commits).
- No LLM type detection (DECISIONS D32): the reasons are the deterministic
  ones.
- Template search matches the trimmed query as literal text, case folded by
  Unicode (the reference's `ILIKE` reads `%` and `_` as wildcards); names
  sort in code-point order (the reference's database collation); a malformed
  cursor (base64url of the decimal offset, as the reference) is 422
  `/cursor` (the reference starts over); a query over 200 characters is 422
  `/query`; a limit is cut to 1–100 (default 20).
- Manual mode out of type detection writes once (version + 1; the reference
  twice), and a manual draft it writes for a decomposition keeps the
  answers' assumptions (the reference passes no answers).
- Resume and manual mode take the run registry's answer as an argument
  (`run_in_flight`, `run_cancelled`); the registry and its 5 s settling wait
  are the app's (B10, B15).
- `llm_spend` rows carry D12's soft delete; the totals count live rows.

### Estimation learning and finished tasks' blocks (PHASE3-PLAN §2.6, task A10)

Migration 0012 (`estimation`), with the sync fields of D12 on the new table:

| Table or column | What |
|---|---|
| `estimation_feedback.excluded` | the owner left the sample out of learning; the `excluded` quality stays allowed and is never written |
| `estimate.is_base` | an estimate an approval or the user made (every row a file already has); learning's rows are not bases |
| `task_step` | learning's context of an approved task: `session_id`, `step_key`, `kind` and the confirmed `template_id`; its id is `task_id` |

| Contract operation or job | Use-case |
|---|---|
| `getEstimationProfile` | `app::estimation::profile` → `EstimationProfile` (groups, items) |
| `patchEstimationFeedback` | `app::estimation::set_excluded(unit, id, excluded, expected)` → `ProfileItem` |
| `resetEstimation` | `app::estimation::reset(unit, &EstimationReset { scope: ResetScope, template_id })` |
| the refresh after a review (`refreshAfterReview`) | `app::sessions::review` calls `app::estimation::refresh_after_review` in its transaction |
| the fork's `setTaskEstimate` (D28) | `app::estimation::set_task_estimate(unit, task, &TaskEstimateInput { p50_minutes, p90_minutes }, expected)` |
| a task's current estimate | `app::estimation::current` |
| the estimator (§4.6) | domain `classify_samples`, `group_corrections`, `correction_for`, `personal_estimate`, `cold_start_estimate` (with `EstimateSource::Llm`), `prior_estimate`, `stated_estimate`, `grid_minutes` |
| a finished or deleted task's blocks (D29) | `app::tasks::{complete, update, delete}` → `app::blocks::release_unstarted` |

In Rhythm the four operations are `planner_get_estimation_profile`,
`planner_update_estimation_feedback`, `planner_reset_estimation` and
`planner_set_task_estimate`, and every task the commands return carries its
current estimate with its latest base (task B11, `docs/ARCHITECTURE.md`).
The profile's and groups' `method` texts are not sent.

**A refresh** runs in the caller's write transaction: it applies the change
(an exclusion at the sample's next version; a reset), reads the newest 2,000
live samples (`MAX_LEARNING_FEEDBACK_ROWS`), the open tasks (live, not done,
with a current estimate) with their latest base, the contexts and the live
templates, computes the plan (`compute_refresh`, pure) and writes it:
changed qualities (the sample's version stays: it is the exclusion's
If-Match), a new current row for every task whose personal estimate differs
from its current one (P50, P90, method, or confidence by 1e-6; the old row
is retired at its next version), and each live template's learned
statistics, stored with `"source": "estimator@1"` (`TemplateStats::learned`,
not in the contract's shape) and cleared when no sample of it counts; seeded
and shipped statistics are replaced only by learned ones and never cleared.
`build_profile` (pure) is "내 패턴". A sample older than the window that is
changed joins the answer, never the computation (FU-88). A 404 names
`estimation feedback`; a reset's missing or unknown template is 422
`/templateId`; a stated estimate's numbers are 422 `/p50Minutes` (1 to
100,000) or `/p90Minutes` (P50 to 100,000), checked before the task (404,
then 412).

**The oracle.** `app/tests/fixtures/estimation-reference.json` holds what the
reference computed for 33 seeded random snapshots (672 samples, 0 to 150 per
snapshot, with ties in time, excluded, unusable and wild samples, up to three
templates, tasks with and without context): the classification's
superseded and counted flags, `computeRefresh`'s plan (282 estimate changes)
and `buildProfile`'s profile (83 outliers), plus 41 cold starts and 14 grid
roundings. Minutes, methods and keys match exactly; ratios, z-scores and
confidences within 1e-9 (they matched to the last bits here). To regenerate
it, run Node 24 in oh_my_date at b7dbd54 with `--experimental-transform-types`
and a resolve hook that maps relative `.js` imports to `.ts`, import
`packages/domain/src/estimation.ts` and
`services/api/src/application/estimation-service.ts`, build the snapshots
with a seeded PRNG (ids `0193a8f2-6c1e-7b41-9a2e-000000` + six random hex
digits, which the fixture keeps), and write the outputs in the shape the test
reads (the script was not committed).

Deliberate differences from the reference:

- **Context**: a task's template and step kind come from `task_step`, which
  approval writes from 0012 on; tasks approved before have none (not
  backfilled: few samples, U18) and learn only in the owner-wide group,
  which is never applied. An approved task always has its step's kind.
- **Base**: learning corrects the task's latest base row and a review
  measures against it (the reference: the earliest row, its only base).
  Without a stated estimate the two are the same.
- **setTaskEstimate** (fork): a new base row, `personal` at 0.5 on the grid,
  without a P90 the spread of the prior without a kind (σ 0.6), then a
  refresh, so the current estimate is the stated base with the task's
  learned correction. The task's version is checked and stays (as
  promotion). Stating the latest base again writes nothing.
- The refresh after a review runs in the review's transaction (the
  reference runs it after the commit and swallows its failure).
- A reset forgets samples by soft delete, each at its next version (the
  reference deletes them); learned statistics and retired estimates take
  their next version (the reference changes only `updated_at`).
- No `estimate_evidence` rows (0006): `PersonalEstimate::correction` names
  the group instead of evidence text. No ETag or 304 (HTTP), and one owner
  per file (no other owner's 404).
- **Finished tasks' blocks (D29)**: completing a task, an update that sets it
  done, or deleting it supersedes its blocks in force that start at or
  after now and are not finished (task A16, D35), in every plan and locked
  or not, each at its next version, and
  moves each live plan that had one to its next version (its `updated_at`
  stays, as with a lock), so Today proposals made before are stale (412).
  Blocks that have started stay; reopening the task restores nothing. The
  approval's own release of deleted tasks' blocks and the
  `h1_active_block_overlap` refusal remain for rows changed outside the use
  cases. Replanning's `early_completion` trigger for a finished task (A12)
  can no longer fire through the use cases.

Not ported: the relative CPU timing gate of `estimation-profile-bound` (its
counts are), the deadline-risk detection at the end of the G09 learning test
(A12), and the LLM cold starts of FU-48's approval (A14 ported them: "AI decomposition").

### Capture: a note read into drafts (PHASE3-PLAN §2.4, task A13)

`app::capture` ports the reference's "말로 적기" readers (SERVER-SPEC §3.17,
§7.14): `nl-read/note-draft-reader.ts`, `task-parse/task-parse-service.ts`,
`commitment-parse/commitment-parse-service.ts` and `packages/llm`'s
`task-parse.ts` and `commitment-parse.ts`. No migration: a read writes one
`agent_run` and nothing else.

| Contract operation | Use-case |
|---|---|
| `parseTasks` | `capture::prepare(unit, CaptureKind::Tasks, &CaptureRequest { text, time_zone }, provider)` → `ohmydate_llm::run_structured(port, prepared.request(), options)` outside the lock → `capture::finish(unit, &prepared, outcome, cancelled)` → `Drafts::Tasks(TaskCapture)` |
| `parseCommitments` | the same with `CaptureKind::Commitments` → `Drafts::Commitments(CommitmentCapture)` |

In Rhythm the two operations are `planner_parse_tasks` and
`planner_parse_commitments`, with the fork's `planner_cancel_parse` for the
screen's 취소 (task B14, `docs/ARCHITECTURE.md`): the provider is the AI
도우미's (`Assistant::connect`; none while it is off or unset), the run is
registered with its runs under the screen's request id, and the drafts travel
as `due_at`/`due_date` and `start_at`/`end_at` with the note codes. The 할 일
page and the calendar's day panel read with them and add only the drafts the
person picks (task C17, `PlannerCapture.svelte` in `docs/DESIGN.md`).

**The three steps.** `prepare` (a write transaction) checks the note (1 to
500 characters, not only spaces: 422 `/text`) and the zone (422 `/timeZone`;
absent, the owner's for tasks and the available hours' for appointments),
then with no `provider` fails as `NoProvider` without a run, else masks and
fences the note in its one block (`task-text`, `commitment-text`), works out
the local now and the 21-day calendar (`calendar`, `local_now`; the model
does no date arithmetic), takes `outputLanguage` from the owner's locale
(`ohmydate_domain::resolve_output_language`) and starts the pending run
(`purpose` = prompt id, `<prompt>@v1`, the provider, the redaction counts).
`PreparedCapture::request` names the owner, and the run as session and ledger
link; `total_timeout_ms` is `ai_runs::call_timeout_ms` (one attempt, the
repair and 10 s: 50 s with the defaults). `finish` completes the run
(`succeeded` with the answer's model, provider, tokens and latency;
`cancelled`, `budget_exceeded` or `failed` with model `unknown` and what was
billed; the ledger rows replace the cost when there are any) and converts the
answer. Its result is `Result<Result<Drafts, CaptureError>, AppError>`: the
read's own failure is the inner `Err`, returned in an `Ok` so the run's
completion commits (an `Err` from a `Store::write` closure rolls back);
only a storage failure is the outer one. `CaptureError::code()` gives the
problem code: `Unavailable { failure }` is 503 `llm_unavailable`
(`NoProvider`, `Cancelled`, `TimedOut`, `Failed`), `BudgetExceeded` 503
`budget_exceeded`, `App` the 422s and storage. Its `Display` is the
reference's detail, never note text.

**Conversion** (pure: `task_drafts`, `commitment_drafts` over
`TaskParseOutput`/`CommitmentParseOutput::from_value`, in a `DraftContext` of
zone and instant). Local date and time become an instant in the zone of the
read (a skipped wall time moves forward, a repeated one is its first
occurrence: `OwnerZone::instant_of`); "two years ahead" is the same wall clock
two years on (`OwnerZone::years_after`, Temporal's `add({ years })`). A task
keeps every to-do with a title: a deadline that is no real date or time, more
than a day back or more than two years ahead is removed (`due_dropped`); a
blank title leaves only "(date time)" in the leftover. An appointment that
cannot be offered (no real date or time, end not after start, start more than
a day back or two years ahead, an `UNTIL` before the start, a rule or interval
`commitments::create` refuses, a blank title or one over 200 UTF-16 units) goes
to the leftover as "title (date time)". Weekly days are ordered Monday first
and deduplicated, the date moves to the first listed day, the rule is
`FREQ=WEEKLY;BYDAY=…[;UNTIL=YYYYMMDD]`. Notes keep the reference's order. The
leftover joins the model's leftover and the dropped items with " / " and is cut
to 3,000 characters with "…".

Deliberate differences from the reference:

- D31: a task with a date and no time is due all day on that date
  (`TaskDue::AllDay`, made with `TaskCreate::due_date`), with no
  `due_time_defaulted`; the reference made it due 23:59 that day. Such a date
  is kept from yesterday (local) on, as an appointment's date; the reference
  compares 23:59 of the date with now − 24 h, which differs only in the last
  minute of a day (`from_yesterday_to_two_years_ahead_a_deadline_is_kept`).
- No idempotency record (D16) and no HTTP; the 503s are `CaptureError` values.
  The contract's request checks (length, `\S`, a known zone) are the core's.
  Consent and budget are the gate's (`PolicyLlm`, B10); `provider` absent is
  the reference's "no provider" (the app passes none when the assistant is off
  or has no key).
- An aborted call is `Cancelled` even when the caller's flag is not set.
- `resolve_output_language` checks the tag's shape only: ICU's aliases (`iw`,
  `kor`, `eng`, kept as written) and its list of known languages (`qq` is
  kept) are not ported.
- The input's object keys are sorted (`serde_json`), so the user message's
  bytes differ from the reference's insertion order; the values are the same.
- `calendar` stops at 9999-12-31 (the reference prints `10000-…`), and an
  appointment ending past the last instant jiff converts a wall clock to
  (9999-12-30T22:00Z) is not offered, where the reference offers it.
- The fake-provider readers of the E2E scenarios
  (`adapters/fake-task-parse.ts`, `fake-commitment-parse.ts`, the scripted and
  scenario fakes) and the injection evaluation (a live check) are not ported.

**Against the reference.** `app/tests/fixtures/capture-reference.json`
(about 400 KB) holds what b7dbd54 gave: 11 calendars (leap days, year ends,
9999), 14 local nows (both sides of New York's changes, Santiago's skipped
midnight, Kathmandu, Kiritimati, Pago Pago, Lord Howe), 56 locales' output
languages, the input and redaction report of 39 reads (every recorded text,
masked phone, mail, card and key, a fence attack), the 17 task and 15
appointment answers recorded in `packages/llm/test/fixtures` with their
drafts, and 155 task and 155 appointment answers drawn from a seeded generator
(mulberry32, seed 20261124) over 11 zones and instants (Seoul; New York before
both changes, on the autumn change and two years before a spring gap; Lord
Howe; London on 29 February; UTC at a year end; Santiago; Kiritimati;
Kolkata), with their drafts. `capture::reference_tests` matches all of it;
task drafts compare after the D31 mapping above, and the reference's date-only
dues are checked to be 23:59 of that date. To regenerate it, run Node 24 in
oh_my_date at b7dbd54 with `--experimental-transform-types` and a resolve
hook that maps relative `.js` imports to `.ts`, import `services/api/src/application/{task-parse/task-parse-service,commitment-parse/commitment-parse-service,intake/output-language}.ts`,
`packages/llm/src/index.ts` and `temporal-polyfill` from
`services/api/node_modules`, and call `commitmentCalendar`, `localNowOf`,
`resolveOutputLanguage`, `buildTaskParseInput`/`buildCommitmentParseInput`,
`taskDraftsFromOutput` and `draftsFromOutput` (the script was not committed;
it writes the same bytes on every run).

Ported tests: `services/api/test/task-parse.test.ts` and
`commitment-parse.test.ts` (the drafts, the clock changes, the refused
deadlines and items, the leftover bound, the run's life and every failure;
not the fake-provider reader blocks), and of `packages/llm/test`'s
`task-parse.test.ts` and `commitment-parse.test.ts` the schemas, the prompts'
statements and limits, the calendar, the input builder and the recorded
answers replayed for their exact input (`capture::tests`). Not ported: the
injection evaluation and the HTTP tests (`*-parse-api.test.ts`).

### Replanning, part 1: requests, proposals and their approval (PHASE3-PLAN §2.7, task A11)

Migration 0013 (`replanning`) adds oh_my_date's two tables of its 0012 with
the fork's sync fields (D12: id, `version`, `deleted_at`, `updated_at`). The
reference's `payload` object is columns here, JSON in the contract's camelCase
shapes.

| Table or column | What |
|---|---|
| `replan_proposal.plan_id`, `trigger_kind`, `reason_code`, `detected_at`, `affected_task_ids` | the plan whose future blocks it reschedules and its trigger (`affected_task_ids` without repeats, in id order) |
| `candidate` | `{blocks, metrics, changedBlocks, bound, flags, explanation, explanationItems}` |
| `before_snapshot` | `{capturedAt, blocks, metrics}`; read as absent when it does not hold together (FU-72) |
| `policy`, `base_plan_version_id`, `base_plan_version`, `availability_version` | the scheduler policy chosen; the plan's current version and revision, and the availability version, when it was computed |
| `state`, `result_plan_version_id`, `expires_at` | `pending`, `approved`, `rejected`, `expired` or `superseded`; the version its approval made (set exactly when approved); a day after it was made |
| `reject_reason`, `rejected_at` | the user's optional reason (≤ 500 UTF-16 units, own text: written, never read back) and when; only on a rejected row |
| `replan_suppression` | one row per plan and reason (unique, since 0014) with `until`; a rejection moves it to the later of the two instants |

At most one proposal per plan and reason is pending (a partial unique index,
keyed by plan since 0014; see part 2).

| Contract operation | Use-case |
|---|---|
| `requestReplanProposal` | `app::replan::request(unit, &ReplanRequest { plan_id, reason, affected_task_ids })` |
| `listReplanProposals` | `app::replan::list(unit, &ReplanListQuery { state, cursor, limit })` (write transaction: it expires first) |
| `getReplanProposal` | `app::replan::get` (write transaction: it expires first) |
| `rejectReplanProposal` | `app::replan::reject(unit, id, reason, expected)` |
| `approveReplanProposal` | `app::replan::approve(unit, id, edited, expected_availability, idempotency_key)` → `ApprovedVersion` |
| detection (task A12, part 2) | `app::replan::detect_once(unit)`, built on `context`, `build_candidate` → `BuiltCandidate { candidate, before, policy, noop }`, `new_proposal`, `policy_window`, `check_policy(unit, plan_id, kind, reason, window, mode)`, `insert` (`InsertMode::{Detected, Requested}`), `blocked_error`, `expire_stale` |

In Rhythm the five operations are `planner_request_replan_proposal`,
`planner_list_replan_proposals`, `planner_get_replan_proposal`,
`planner_reject_replan_proposal` and `planner_approve_replan_proposal` (task
B12, `docs/ARCHITECTURE.md`); a 409 `replan_suppressed` carries its
`Retry-After` seconds as `retry_after_sec`.

**A proposal** is of one plan in force (active, with an approved version). Its
input is the plan's (`planning::assemble`, not Today's): the open tasks of
its scope and what they depend on (a task that no longer exists, or a goal
that does not, leaves the scope quietly; the walk stops at a done task), the
tasks of other plans' blocks only audited, the current estimates, the
appointments of the horizon, the availability's zone, the seed of
`planning::replan_seed_key` (`{kind: "replan", planId, basePlanVersionId,
availabilityVersion, reason, affected}`) and the affected tasks that are open
tasks of the plan in the scheduler's replan mode. Of the scheduler's
candidates it takes the feasible one, then the fewest changed blocks, the
smallest shortfall and the policy order. The change bound is 2 × the plan's
future movable blocks of the tasks in scope (the affected ones and those
depending on them) or changed, + 2. Flags (`infeasible`, `bound_exceeded`,
`scope_extended`, `capacity_deficit`) inform and stop nothing. The before
side is every block of the plan starting from now that is neither done nor
superseded (locked ones too, the whole horizon), measured by the scheduler's
candidate rules with the input's other fixed blocks and the history. A
candidate is a no-op when its blocks are exactly the plan's future unlocked
blocks that are not done; a request stores it anyway (detection will skip it).

**The policy**, in order: a suppression of the plan and reason that ends
after now (`replan_suppressed`, `retry_after_sec` until it ends, rounded up,
at least 1); for detection only, a pending proposal of the plan with the
reason (skipped, never replaced); two proposals made in the local day of the
availability's zone, whatever their plan, state, kind or author
(`replan_suppressed` until midnight); one early completion that day (the
same answer). A request supersedes the pending proposal of its plan with its
reason.

**Rejection** expires the stale ones, then is 404, 412 `version_conflict` and
409 `proposal_state_conflict` (not pending), and holds the reason back for
the proposal's plan for 24 hours. **Expiry** (`list`, `get`, `reject`): a pending proposal past
`expires_at` (inclusive), or whose plan's current version is no longer its
base or whose plan was deleted, becomes `expired` at its next version.
**Approval** is the plan approval's contract with the reference's order:
`/idempotencyKey` and at most 5,000 `/editedBlocks`; 404 proposal, 404 plan;
the edited blocks' preflight under `/editedBlocks/<i>` (an instant, end after
start, inside the horizon, from now on, whole minutes, an open task of the
plan); the replay of its key (422 `idempotency_mismatch` for any other
approval's key); 412 `availability_changed` for the caller's tag; 409
`proposal_state_conflict` when not pending or at or past its expiry; 412 when
it was computed with another availability; 409 when the plan has another
current version; then the validator over every block in force (an exact
copy of a locked block left out): without an edit a proposed block that has
started or a task the plan can no longer place is 409, with one 422
`/editedBlocks`, and any finding, a shortfall too (unlike Today), is 422
`constraint_violation`. It supersedes the plan's future blocks except the
locked ones of tasks it still has, and the future blocks of deleted tasks in
any plan, and writes the version (`reason` `replan:<reason>`, `created_by`
`replan`), the blocks, the plan at its next version, `schedule_approval` and
the proposal as approved; an overlap with a block in force the validator did
not see is 422 `h1_active_block_overlap` under the caller's rollback.

**The oracle.** oh_my_date's `ReplanService.request` (b7dbd54), run with Node
from `services/api/src` over stores answering the rows of ten scenarios (an
appointment over the last of three blocks, a locked block and a free task, a
dependency with dues and another plan's blocks, a locked block under an
appointment, the 81-day horizon of the before-snapshot test, a capacity
deficit, a raised estimate in short sessions, P90 hours with breaks in
Seoul, a task marked done outside the use cases, deleted tasks in and out of
the plan), gave the candidates, before sides and policies
`app::replan::tests::proposals_match_the_reference_for_the_same_rows` pins:
the SHA-256 of the canonical JSON of `{candidate, before, policy}` and the
seed, all ten equal (the flags `infeasible`, `capacity_deficit` and
`bound_exceeded` and a `balanced` choice among them; `scope_extended` did
not occur). The comparison writes the instants of blocks, slacks and the
capture in the canonical form and leaves explanation parameters as the
scheduler wrote them. To repeat it, dump each scenario's rows (availability,
plan, live tasks, blocks in force, current estimates, appointments, request)
from a test, run Node 24 in oh_my_date with `--experimental-transform-types`
and a resolve hook that maps relative `.js` imports to `.ts`, construct `ReplanService` with
plain-object stores (`getPlan`, `getActivePlan` → null, `getAvailability`,
`listActiveBlocks`, `getCurrent`, `listCommitmentsInRange`, `tasks.get`,
and a `store` whose `checkPolicy` is null and `insert` captures its input)
and hash with `application/canonical.ts` (the script was not committed).
Ported besides: `replanning` (requests, approval once, edits, rejection,
suppression and caps, supersession, the policy checks of G08; G04 with a
request instead of detection), `replan-before-snapshot` (snapshot, parity of
the before metrics with the scheduler's, what it keeps, malformed and absent
snapshots in the store's tests), `replanning-locks-races` without locks
(H1's three cases, three requests against the cap, the wait of a held-back
request, an appointment after the proposal) and `block-lock`'s replan cases
(a lock or an unlock after the proposal, the next replan around a lock, both
orders of FU-86's race).

Deliberate differences from the reference:

- One write transaction per use-case: no advisory lock, the policy is
  checked once before the candidate and again by `insert`, and everything
  the reference reads before its approval transaction and again inside is
  read once (its `#assertTasksLive` is the validator's `H0` here: a task
  done or deleted since is 409). No `outbox_event` or in-app `notification`
  rows (D20; detection's notice is task B13's).
- **D33**: a proposal reschedules the blocks of one plan; the other plans'
  blocks are fixed and an approval leaves them. **D34**: the one pending
  proposal and the suppression are per plan and reason, not per reason (see
  part 2); the daily caps stay owner-wide as in the spec.
- **D29**: finishing or deleting a task releases its future blocks and moves
  the plan's revision, not its version, so a pending proposal does not
  expire by it; its approval is 409 while it still places the task. A done
  task's leftover future block (rows changed outside the use cases) is still
  part of what an approval replaces.
- Candidate blocks are stored with canonical instants (`….000Z`); the
  reference keeps the scheduler's spelling (`…Z`). Explanation lines are
  cut at 500 UTF-16 units without splitting a surrogate pair.
- The use-cases check what the reference left to its HTTP validator, first
  and as 422: `/affectedTaskIds` 1 to 500 ids, `/editedBlocks` at most
  5,000, `/reason` at most 500 UTF-16 units without NUL, `/idempotencyKey`,
  `/limit` 1 to 100 and `/cursor` a proposal id.
- One owner per file (no other owner's 404); no ETag, 304, 428 or the stored
  replay of a 409 with its `Retry-After` (the server's `Problem` keeps the
  header and stores the 409).

Kept from the reference, worth knowing: the daily cap counts every proposal
made that day, rejected, expired, superseded and requested ones too; an
approval does not expire anything first (a pending proposal past its expiry
is refused by the time); the plan's revision (a lock) does not make a
proposal stale, but a lock or unlock since makes its approval 422.

### Replanning, part 2: detection, and holds by plan (DECISIONS D33–D34, task A12)

Migration 0014 (`replan_by_plan`) keys what 0013 keyed by reason by plan and
reason (D34): the partial unique index of pending proposals is on
`(plan_id, reason_code)`, and `replan_suppression` is rebuilt with
`plan_id` (cascading with its plan) and `UNIQUE (plan_id, reason_code)`. On
upgrade, a suppression of 0013 (which held its reason back for every plan)
holds back, until the same instant, each plan with a rejected proposal of the
reason and no other; the plan of the reason's latest rejection keeps the
row's id, another plan's row takes the id of its latest rejected proposal of
the reason, and a suppression whose reason has no live rejected proposal is
dropped. The daily caps still count every proposal of the file.

| Reference | Here |
|---|---|
| `detectTriggers`, `p90Slack` (`replan-detection.ts`) | `ohmydate_domain::detect_triggers(&DetectionInput) -> Vec<DetectedTrigger>`, `p90_slack` → `P90Slack`, `EARLY_COMPLETION_MARGIN_MIN` (pure, no clock) |
| `ReplanService.runDetection` / `detectForOwner` | `app::replan::detect_once(unit)` → `DetectionRun { expired, created, failed }` |
| `ReplanDetectionJob` (5 minutes, leader only) | the app's scheduler loop (`src-tauri/src/proactive/replan.rs`): every five minutes in one write transaction while "다시 맞추기 제안 자동으로 찾기" and the planner are on, off by default (D27, task B13) |

**The rules** are SERVER-SPEC §6.7.1 to the minute: a block's minutes are
its length rounded halves up; history is a `done` block or one started
before now; a deadline risk is measured at P90 whatever the risk level, and
the count of blocks before the due stops at the first block (by start, then
end) that ends after it; an early completion is a done task with future
blocks, or a task neither at risk nor in a conflict whose future minutes
exceed its remaining need at the risk level by 30 or more. Triggers come as
conflict, risk, early completion, each with its tasks in id order.

**A pass** expires the stale proposals, then reads every plan in force (D33),
by id, at one `now` from the unit's clock, skipping a plan whose horizon has
ended. A plan's input is its replan context: the tasks it knows (its scope
and what that depends on, done ones too), its blocks in force (of done tasks
too), the current estimates (learning's corrections included), the
availability's risk level and the appointment occurrences of its scheduler
input at seed 0. Per trigger: the policy in detection mode (a suppression of
the plan's reason, a pending proposal of the plan with the reason or the
day's early completion skip the trigger; the daily cap ends the whole pass),
then the candidate (a no-op is not stored), then the insert. It writes only
proposals and their expiry: no notification (the app's alert is its own,
`src-tauri/src/proactive/replan.rs`, task B13).

Deliberate differences from the reference:

- **D33**: every plan in force is read, not `getActivePlan`'s one; the daily
  cap, counted over every plan, still stops the whole pass.
- **D34**: a pending proposal, a request's supersession and a rejection's
  suppression are per plan and reason, so one plan's proposal neither hides
  nor replaces nor holds back another plan's proposal with the same reason.
  With one plan in force nothing changes: part 1's ten reference scenarios
  still match unchanged.
- One write transaction for the whole pass: a refusal of the use cases for
  one plan (a task without an estimate, appointments that do not expand, no
  candidate) is named in `DetectionRun::failed` (plan id and problem code,
  no text) and the pass goes on with the next plan, as the reference goes on
  with the next owner; a failure of the data file is returned, and the
  caller's rollback undoes the pass (the reference commits each insert
  alone).
- `now` is the unit's clock, read once per pass (the reference passes it in).

**The oracle.** `app::replan::tests::detection_matches_the_reference_on_seeded_inputs`
compares `detect_triggers` and `p90_slack` with oh_my_date's (b7dbd54) on 400
seeded inputs in `crates/planner/app/tests/fixtures/replan-detection-reference.json`
(245 KB: one to six tasks of a pool of eight ids, todo, in progress or done,
dues absent, past, now or ahead, estimates on the 5-minute grid or none,
up to nine blocks of any status with lengths off the minute and backwards,
up to four appointments, either risk level, and an explicit margin of 0 to 60
minutes in a fifth of them; 65 conflicts, 232 risks and 138 early completions). Ids are
stored as their last two hex digits after `idPrefix` and instants as epoch
milliseconds. To make it again, Node 24 imports
`services/api/src/application/replan-detection.ts` directly (it imports
types only, so type stripping is enough) and runs a SplitMix-style generator
seeded `0x5eed1234`; the script was not committed, and two runs wrote the
same bytes. Ported besides: `replan-detection` (every case),
`replanning`'s detection tests (G04 detected and detected again after its
approval, one proposal from two passes, the rejection's hold, expiry by a new
version, the 2/day cap over three triggers, G08's freed time and its 1/day
cap), `replan-before-snapshot`'s detected snapshot,
`replanning-locks-races`' detection after an approval, and
`estimation-learning`'s G09 detection (learning puts a sibling task at risk).

### AI decomposition (PHASE3-PLAN §2.3, task A14)

`app::decomposition` ports the AI half of the reference's intake service
(SERVER-SPEC §7.8, §7.10 "초안 만들기", §7.12-4, §7.16): `#generateDraft`,
`#noteContext`, `#recordNoteUsage`, `buildDecompositionLlmInput`,
`intakeQueryText`, and `recordHallucinatedRefs` of `pg-note-store.ts`. No
migration: the draft's evidence and removed references live in the
`agent_proposal` payload, the rest in `agent_run`, `note_ai_usage` and
`audit_event`.

| Contract operation | Use-case |
|---|---|
| `createIntakeSession` | `intake::create_session_ai(unit, &request, provider)` |
| `answerIntakeQuestions` | `intake::answer_questions_ai(unit, &id, &answers, expected, provider)` → `IntakeProgress { view, decomposition }` |
| `confirmIntakeType` | `intake::confirm_type_ai(…, provider)` → `IntakeProgress` |
| `resumeIntakeSession` | `intake::resume_session_ai(…, run_in_flight, provider)` → `IntakeProgress` |
| the call those start | `ohmydate_llm::run_structured(port, prepared.request(), options)` outside the lock → `decomposition::finish(unit, &prepared, outcome, abort)` |

The use-cases without `_ai` are the same with `provider: None` and return
the view only; the app calls them until B15. `provider` is the id consent
names (the base URL's host), none when the assistant is off or has no key.

**Sessions.** With a provider a new session is an AI one: not `manual`, no
error (no AI is called at creation: detection is deterministic, D32). When an
answer, a confirmation or a resume brings an AI session to `decomposition`,
the same transaction prepares the call instead of writing the manual draft
(`draft_or_prepare`); a manual session, or no provider, gets the manual
draft as before. While the call runs the session is the "AI 대기" shape
(`decomposition`, not manual, no draft, no error: `looks_in_flight`).

**Prepare** (`decomposition::prepare`, crate-private): the confirmed
template if it is still live, the goal's notes (`linked_for_context`, at
most 10, then `build_note_context` with the default limits and
`intake_query_text`, which is never sent), the input (`build_input`) and
the pending run (`purpose` `decomposition`, `decomposition@v3` or `@v4`,
the provider, the redaction counts including the notes'). `build_input`
sends `configVersion`, the owner's `outputLanguage`, `task` (the stored
input's fields that are not free text, masked; a numeric progress goes
nowhere; the prerequisites only when neither text nor a list), `template`
(id, source, confidence, stats, step keys and kinds, or `null`),
`documents` (the title, description, deliverable, text progress and
prerequisites, then the template's name and each step's title, deliverable
and done criteria, each masked and fenced, blank ones left out) and, for a
grounded call only, `notes` (the sections' blocks). Nothing about available
hours, appointments or other tasks is sent. `PreparedDecomposition::request`
names the owner, the session as the conversation, the run as the ledger's
link, and a dispatch hook; `dispatched()` says whether the prompt left the
process. `total_timeout_ms` is `ai_runs::call_timeout_ms` (250 s with the
defaults).

**Finish** completes the run (`succeeded`; `cancelled` for any abort,
`budget_exceeded` or `failed`, model `unknown`; cost from the ledger
rows), records each sent note's usage when `dispatched()` (success or not),
then, only while the session still waits for this draft:

| Outcome | Session |
|---|---|
| an answer | the cleaned, checked draft is saved with every issue (approval refuses the blocking ones until the person edits); version unchanged |
| `Some(DecompositionAbort::UserCancelled)` | unchanged: `enter_manual_mode(…, run_cancelled)` (or the cancel) takes over |
| `Some(DecompositionAbort::Shutdown)` | `error = ai_interrupted` (version + 1); `resume_session_ai` runs it again with a new run |
| any other failure, an abort with no cause | the manual draft, `manual`, no error (version + 1) |
| a used-up budget | the same, then the inner `DecompositionError::BudgetExceeded { session }` (503 `budget_exceeded`) |

The result is `Result<Result<IntakeSessionView, DecompositionError>, AppError>`
as in the capture: the inner error lets the transaction commit.

**The draft.** A `@v3` answer is read as draft steps; a `@v4` answer is
cleaned first (`sanitize_grounded_decomposition` over the sent sections):
evidence citing a note or section that was not sent, and step keys the draft
lacks, are removed, links in every free text become `[link removed]`. The
draft then passes `validate_decomposition`. The proposal keeps the domain
issues, one `hallucinated_ref` issue per removed reference ("evidence <i>
cites an unknown step; reference removed") and `untrusted_link_removed`
("<n> link(s) removed from note-grounded output"), and `hallucinatedRefs`:
the unknown dependencies, then `step:<key>`, `doc:<id>`,
`section:<id>#<hash>`. `constraint_ok` is the domain issues' alone.
`DecompositionDraft.evidence` is `None` but for a grounded draft
(`Some`, possibly empty): kind, statement, the note and section cited, the
section's place (`EvidenceSection`: its number in the note from 0 and its
nearest heading as sent, from the sent `NoteContextSection`), the step
keys, and the note's `updated_at` when it was sent; the store writes it as
the contract's `DecompositionEvidence` (`source.kind` `note`) with the
fork's `source.sectionIndex` and `source.sectionHeading` (left out when
unknown: drafts written before Z2 read back without them). Removed
references are audited once per run: actor `agent`, action
`hallucinated_ref`, entity `agent_run`, the counts by reason. A draft edit
keeps the evidence with the step keys the edited steps still have
(`evidence_for_steps`, which `validate_decomposition` applies).

**Approval** (§7.12-4): a step whose estimate the person changed is
`personal` 0.5; otherwise a manual session or one with a confirmed template
is `template` 0.6, an AI draft `llm` (× 1.3, confidence 0.3); all on the
five-minute grid, all base rows with their `task_step`.

**In the app (B15).** `src-tauri/src/planner/intake_ai.rs` creates sessions
with `create_session_ai` and `connected.provider` (none when `connect` says
manual). Answers, a type confirmation and a resume register the session id
with the run registry before the preparing `planner_write` commits, pass the
provider to the `_ai` use-case, run the returned `decomposition` with
`connected.port` (the request naming `connected.owner_id`) and
`run_options(&ticket, prepared.total_timeout_ms(None))`, and finish in a
second `planner_write` with `abort` from `ticket.abort_cause()`:
`UserCancelled` → `UserCancelled`, `Shutdown` → `Shutdown`, `ExtensionOff`
and `SettingsChanged` → `None` (a failed call: the manual draft). A resume's
`run_in_flight` is whether the registry held a run of the session before the
resume registered its own. `getIntakeSession` calls `interrupt_orphaned` when
a session looks in flight and the registry has none of its runs. `:manual`
and `:cancel` check the version first, then cancel the session's runs (up to
5 s) and, when one was in flight, continue from the session as the stopped
call left it, as the reference does; `run_cancelled` is the registry's
`Cancelled`. The commands are in `docs/ARCHITECTURE.md`. The 계획 세우기
dialog shows the wait, 직접 쓰기, 다시 시도, the 틀 question and the draft's
evidence (task C18, `PlanFlow.svelte` in `docs/DESIGN.md`).

Deliberate differences from the reference:

- No AI at creation (D32): an AI session starts without an error; the
  reference's detection-time `llm_unavailable` and `budget_exceeded` do not
  arise.
- The finish writes nothing to a session that no longer waits for this draft
  (it went manual, was cancelled, has a draft or an error) and nothing at all
  for a run already completed; the reference saves the AI draft whatever
  happened meanwhile.
- Only the person's cancel and a shutdown are causes; other aborts (the
  assistant turned off, its settings changed) are a failed call. An aborted
  run is `cancelled` even without a cause.
- The audit summary is flat (`{"unknown_document": 1, …}`); the reference
  nests it under `counts`.
- A draft edit's `hallucinatedRefs` are the edit's own unknown dependencies,
  as its issues are; the reference drops the key.
- `task` carries the fork's `dueDate` when the input has one, as any other
  field that is not free text.
- The approval's `template` method follows the session (manual, or a
  confirmed template); the reference also uses it when the server has no
  provider, which in the fork makes the session manual.
- A schema-valid answer that cannot be read as a draft (the schemas do not
  allow one) is a failed call: the manual draft, the run still `succeeded`.
- The input's object keys are sorted (`serde_json`), as in the capture.
- Evidence keeps the cited section's number and nearest heading (task Z2,
  for the 계획 세우기 dialog's "‘노트’ 노트 · ‘제목’ 부분, 2번째 문단"); the
  reference keeps only the 16-digit hash, which nothing can trace back to the
  note's text. `NoteContextSection.heading` carries it from the builder and
  stays out of the serialized context, so the context still equals the
  reference's.

**Against the reference.** `app/tests/fixtures/decomposition-reference.json`
(28 KB) holds what b7dbd54's `buildDecompositionLlmInput` and
`intakeQueryText` gave for 15 inputs: every field, blank texts,
prerequisites as text, list, flag, null and empty list, masked mail, phone
and keys, fence attacks, two templates, and notes (four grounded cases, one
where only the first section is picked), each with the note context the
service builds (none without a picked section). `decomposition::reference_tests`
rebuilds every input and redaction report and matches them. To regenerate it,
run Node 24 in oh_my_date at b7dbd54 with `--experimental-transform-types`
and a resolve hook that maps relative `.js` imports to `.ts` from `services/api`, import
`src/application/intake/intake-service.ts` and `packages/llm/src/index.ts`,
and call `intakeQueryText`, `buildNoteContext` (default limits; undefined
without a section, as `#noteContext`) and `buildDecompositionLlmInput` (the
script was not committed; it writes the same bytes on every run).

Ported tests (`decomposition::tests`, a fake provider in virtual time): the
decomposition parts of `intake.test.ts` (scenario A to the approval, the
repair once, the repair failing to manual, the budget), of
`intake-long-ai-calls.test.ts` (manual mode taking over a cancelled call,
shutdown → `ai_interrupted` → resume with a new run; the registry, HTTP and
ledger parts are the app's) and every case of `notes-intake.test.ts` (the
grounded prompt and what it leaves out, evidence and removed references, the
audit, usage and its staleness, a draft edit, the ungrounded call, the gate
refusing before dispatch, a failed call that was sent). FU-48's LLM cold
starts are in the approval case. `intake-hardening.test.ts` has no AI case;
its approval-ledger cases do not apply (one transaction). Not ported: the log
assertions of `notes-intake.test.ts` (the core logs nothing) and the HTTP
idempotency replays.

### Templates saved from approved plans (DECISIONS D30, task T1)

The reference has no way to make a template (SERVER-SPEC §3.6 663, §7.13):
its catalog stays empty, detection is always `new` and learning has no
template groups. The fork saves the approved plan of a goal as a user
template. The 0011 tables hold it; there is no migration.

| Fork operation | Use-case |
|---|---|
| save a goal's plan as a template | `app::templates::save_from_goal(unit, &TemplateSave { goal_id, name })` |
| rename a template | `app::templates::rename(unit, id, name, expected)` |
| delete a template | `app::templates::delete(unit, id, expected)` |

**What is saved.** The goal's live tasks in the goal's order (its
approvals' step order), keyed `s1`, `s2`, …: each task's title as it is
now (trimmed, cut to 120 UTF-16 units), its step kind from `task_step`
(`work` without one), the tasks of the goal it waits for (others are
dropped), its splitting, and its latest base estimate (else its current one;
an approval always writes one, so the fallback 30/60 needs a damaged file).
The deliverable and done criteria are the approved draft's for that step,
else the title and the manual draft's done criteria. Finished tasks stay;
deleted ones go. The name is the one given (trimmed, 1–200 UTF-16 units, no
NUL; `validate_template_name`) or the goal's title. A saved template is
`user`, confidence 0.6 (`SAVED_TEMPLATE_CONFIDENCE`, as a template
draft's estimates), with empty statistics.

**What is refused.** In order: 422 `/name`; 404 `goal` (unknown or
deleted); 422 `/goalId` for a goal without live tasks; and the outline is
checked with the rules a draft is approved by (`check_draft_shape`, then
the blocking issues of `validate_decomposition`: 3 to 12 steps, a P50 of
at most 240 minutes, P90 not below P50, a review or buffer step, no cycle),
with the draft's paths (`/steps`, a step key, `/steps/<i>/…`). More than
12 tasks is one `/steps` issue. A template its draft could not approve as it
is would only hand the user a draft to repair, so it is not saved.

**Fingerprint.** Saving writes one: `tags` are the name's detection tokens
(`detection::tokenize`), `keywords` those of all the text detection scores
(`detection::template_text`: the name and each step's title, deliverable,
done criteria and kind). Detection scores the template's own text; the
fingerprint is what carries the rejection count, so `NotSimilar` now
penalises the template (the reference's increment changes nothing without a
fingerprint row). A rename rewrites the tokens at each fingerprint's next
version and keeps the count; the same name again writes nothing. A deletion
soft-deletes the template and its fingerprints (D12).

**Drafting.** A manual session whose confirmed template is still live with
steps drafts the template's steps, with the session's assumption lines
(`template_draft`), instead of the fixed prep → work → review outline; the
reference gives a confirmed template only to the AI. That covers the
fallback of a failed AI call and manual mode too; an AI call still gets the
template as its input. If the template was deleted after the confirmation
the fixed outline is drafted, and the session keeps naming it. Approval then
writes the template's times as `template` 0.6 with `task_step.template_id`,
so learning groups those tasks by the template.

**Deleting keeps what was planned.** Tasks, their `task_step` context and
their samples stay, and learning keeps grouping the samples by the deleted
template (its group stays in the profile); its statistics are no longer
written, a session can no longer confirm it (404 `task template`) and a
template-scope reset of it is 422 `/templateId`.

Learning writes a template's statistics at the template's next version
(`templates::set_stats`), so after a review a rename or deletion needs the
template's current version (412 otherwise).

Tests: `templates::save_tests` (saved plan → `similar` → confirmation →
the template's draft → approval at `template` 0.6 with the template as
context → a rejection counted; the draft after an interview; a template
deleted before the draft; rename; delete; the template-scope reset, which
B11 could not reach; refusals; the outline's dependencies, deleted and
finished tasks), store `renaming_and_deleting_move_versions_…`, domain
`template_names_are_trimmed_and_bounded` and
`a_template_draft_is_the_templates_steps_with_the_assumptions`.

### Finished blocks, the day's blocks still to do, moves that keep the rules (DECISIONS D35–D37, task A16)

The real window (Z1, `scripts/real-app-check.mjs`) showed three
reference behaviours this fork changes.

**A finished block is history whatever its start (D35).** The reference
counts as history only what started before now. A focus can finish a block
before its start (the block becomes `done` and the plan's version stays),
and the next approval of its plan superseded it and wrote its time again as
a new planned block. `ScheduleBlock::is_history(now)` is now `done` or
started before `now` (replan detection, A12, already used it), and
`is_finished_ahead(now)` is `done` and starting at or after `now`:

- `store::blocks::supersede_future_of_plan`, `supersede_future_of_tasks` and
  `plans_with_future_of_tasks` leave `done` blocks alone, so no approval (Today
  proposal, plan candidate, replan) and no release of a finished or deleted
  task (D29) supersedes one. Such a block of a finished or deleted task stays
  in force with its time.
- Plans (`planning::assemble`, used by creation, regeneration, the edit
  preview, approval and replanning): a task's history minutes include its
  finished blocks whatever their start, so its remaining minutes leave them
  out. The scheduler's own history is only what started before `now`, and a
  block passed as the task's locked block would be credited to the task and
  audited for its session bounds (an unsplittable task with a finished block
  and a changed estimate could not be planned at all). So each block finished
  ahead goes into the input as a locked block of a stand-in task of its own,
  named by the block's id, after every other task: remaining minutes the
  block's, sessions 1 to 100,000 minutes, no due or dependency. It holds its
  time for H1 and counts toward its day's focus and the run of focus it is in
  (H6), as history does once it has started, and needs nothing placed. It is
  never movable, so no candidate has it. `planning::resolve_extra_tasks`
  keeps the blocks finished ahead of done and vanished tasks for the same
  reason (it now takes `now`). Without a block finished ahead the input is
  the reference's, byte for byte.
- Today proposals: the candidate leaves finished blocks out and their minutes
  count as history; the validation passes them as history; shortening or
  moving one is 422 under `/blockId` or `/blockIds` ("a finished block cannot
  be changed"). An approval whose candidate overlaps a block of its plan
  finished since the proposal was made is 409 `illegal_transition` ("a block
  of the plan was finished since the proposal was created") and writes
  nothing; otherwise it would bring the block back.
- Plan candidates made before a block was finished give its time to planned
  work; their approval is refused by the validator (422
  `constraint_violation`, H1 against the stand-in). Regenerating makes
  candidates around it.

**The day shows its blocks still to do (D36).** The reference shows the day's
first three blocks whatever became of them, all day long, so by the
afternoon the blocks left were out of sight. `today::get` returns the first
three blocks starting on the day that are not over, by start then id,
whatever their plan: `planned` and not ended, or a `planned` block that a
session under way (active or paused, `store::sessions::open_block_ids`) is
on, ended or not. `Today.done_count` counts the day's `done` blocks (finished
ahead too) and `Today.more_count` the blocks not over past the three.
Skipped, moved and superseded blocks, and planned blocks that ended
unfinished, are neither shown nor counted. The slack and the risk are
unchanged: the risk's minutes still to start count every block of the day
from now on, whatever its status.

**Moves keep the rules, and a plan's summary counts its own tasks (D37).** The
reference moved each block to the first start of the first free interval
(skipping an interval whose first start collided with a block placed before
it), without the break rule, so a block next to another often came back
refused (H6). `today_proposals::reschedule` now takes, block by block, the
earliest start on the five-minute grid from the same search start that the
validator accepts with the blocks that stay and those placed before it.
Starts that overlap a block (history included), join a run of focus past
`break_after_min` or take a local day past `max_daily_focus_min` are passed
over first (`Load`, the validator's H1 and H6 arithmetic); the validator is
asked about the others, at most 24 per block (`MAX_MOVE_CHECKS`), and its
first refusal is the answer when none passes (a dependency or a due, which a
later start does not mend). When the blocks that stay already break a rule,
that is the answer before any search. "No later slot fits" remains for a
block with no start that passes the first checks. The scheduler is not
changed: its oracle packs and goldens pass as before.

The scheduler's `placement_summary` (and its English line) counts every task
of its input, so a plan's "이렇게 짠 이유" counted other plans' fixed blocks
(and now the stand-ins) as minutes it needed and placed. Plan candidates and
replan candidates store the summary over the plan's planning set only
(`planning::own_placement`, `own_summary`): required is the sum of those
tasks' remaining minutes, placed that less their shortfall against the
candidate's and the locked blocks. With no other task in the input the
scheduler's summary is kept as it is.

Tests that pinned the reference's behaviour now pin the fork's:
`other_plans_blocks_hold_their_time` (the move goes a break past the other
plan's block instead of being refused), the move whose first fit collided
(`blocks_move_one_by_one_each_to_the_first_start_the_rules_allow`), the day's
blocks in `app::today::tests`, the stored explanation in
`plans::tests::the_same_state_plans_the_same_bytes_and_the_result_hashes_are_pinned`
(the generator's own hashes are unchanged), and the replan reference case
`dependency-due-extras`, whose stored candidate differs from the reference
only in that summary: the test adds the other plans' 90 minutes back and
matches the reference's hash byte for byte. With one plan, no finished block
and no move the reference cases pass unchanged.

### Terms and timetables (DECISIONS D38–D40, PHASE4-PLAN §2.2, task A17)

A fork addition: the contract and the reference have no terms and no kinds
of appointment. Migration 0015 adds the `term` table (D12 fields) and, by
`ADD COLUMN`, the appointment's `kind` (`appointment`, the default and the
only kind an imported one has; `class`; `exam`), `term_id` (a class always
has one, an exam may, an appointment never), `course_key` (the Cybercampus
key of a class or an exam, 1–64 characters, no foreign key) and `location`
(1–60 characters, kept as written), and `goal.exam_commitment_id` for the
exam preparation (written and read by task A18, "Exam preparation" below). A class or an
exam is an appointment, so availability, planning, Today, replan detection
and the `.ics` export block its time without change. The fields are not in
the contract: the HTTP layer neither reads nor answers them, so an
appointment made over HTTP is a plain one.

| Fork operation | Use-case |
|---|---|
| list the live terms | `app::semester::terms(unit)` (by first day) |
| read a term | `app::semester::term(unit, id)` |
| create a term | `app::semester::create_term(unit, &TermCreate { title, start_date, end_date })` |
| change a term | `app::semester::update_term(unit, id, &TermPatch, expected)` |
| delete a term | `app::semester::delete_term(unit, id, expected)` |
| read a timetable | `app::semester::timetable(unit, term_id)` → `Timetable { term, rows }` |
| replace a timetable | `app::semester::put_timetable(unit, term_id, &[TimetableRowInput], expected)` |
| a term's classes and exams | `app::semester::term_commitments(unit, term_id)` |
| a single class or an exam | `app::commitments::{create, update}` with `kind`, `term_id`, `course_key`, `location` |

**Terms.** Days `start_date` to `end_date`, both included, as
`YYYY-MM-DD` text checked by the core. The title is trimmed to 1–40
characters (`/title`). A term lasts 7 to 200 days (`/endDate`): seven so
every weekday falls inside it. It starts at most ten years before now and
ends at most ten years after (`/startDate`, `/endDate`, read in the zone
of the hours), so its classes pass the appointment's own bounds and their
last day has an instant. Live terms share no day (422 `/startDate` "term
overlaps another term"); a deleted one frees its days. Order of the
answers: the fields' shape, 404 `term`, 412, then the merged days, the ten
years and the overlap. Every accepted change is a new version of the term.

**A timetable row** is a class with a rule: `FREQ=WEEKLY;BYDAY=<days>;
UNTIL=<the term's last day>`. Its first occurrence is the first of its days
on or after the term's first day, at the row's `HH:MM` on the wall clock of
the appointment's zone; its length is the wall-clock difference of the
row's times (an end of `24:00` is allowed). `UNTIL` in its date form ends
the rule with the last day on that wall clock, so a clock change inside
the term (New York, 1 November and 14 March) keeps every class at its
time and the last class on the last day. A new row repeats in the zone of
the hours (as a capture's appointments do); a changed row keeps its zone.
A row is read back from its rule's `BYDAY` and its first occurrence
(`TimetableRow { commitment, weekdays, start, end }`). A class time its
zone skips on the first day (02:30 on a spring-forward Sunday) would shift
every later occurrence and is refused.

**Replacing a timetable** is one request: a row with `id` (and its
`version`) changes that class, a row without one makes a class, and a
timetable class no row names is deleted. Answers in order: the rows on
their own (422 under `/rows/<i>/title|weekdays|start|end|location|
courseKey|version|id`, 60 rows at most under `/rows`), 404 `term`, 412
for the term, 404 `commitment` for an id that is not a row of this
timetable (a make-up class, another term's class), 412 for a row, 422
`/rows/<i>/start` for a skipped time. All of it is decided before the
first write, so a refusal writes nothing. A row that changes nothing keeps
its class's version; every accepted request is a new term version, and the
availability version moves once when a class changed.

**New term days** rewrite every timetable class in the same transaction:
its first occurrence moves to its first day in the new days, its `UNTIL` to
the new last day; each class that changed is a new version and the
availability version moves once. A skipped class time on the new first day
refuses the change (422 `/startDate`). A new title alone writes no class.
**Deleting a term** deletes its classes and exams with it (each as its next
version) and moves the availability version when there was one.

**The appointment use-cases** check the fork's fields after the
reference's own checks: a place (`/location`) or course key (`/courseKey`)
of the wrong shape; a plain appointment with a term (`/termId`) or a
course key (`/courseKey`); a class without a term (`/termId`); a class or
an exam with a rule (`/rrule`: a weekly class comes only from the
timetable, an exam happens once); then 404 `term` for a term that is not
there. So they make single classes (a make-up class, D40) and exams. On a
timetable class an update may change the title, place and course key, but
a start, end, zone, rule, kind or term other than the class's own is 422
under that field's pointer ("a timetable class changes through its term's
timetable"); naming the same values again is fine. Deleting a timetable
class through `commitments::delete` removes its row. There are no
exceptions for single days: a holiday's class stays blocked (D40).

Tests: `semester::tests` (terms CRUD and refusals, the overlap, Seoul's
first and last class days, New York across both clock changes, a skipped
class time, replace with keep/change/make/delete, a refused replace writing
nothing, row pointers, new term days, deleting a term, the appointment
use-cases on classes and exams, a timetable class kept whole, a plan that
leaves the classes free), store `terms::tests` and the fork-field tests of
`commitments::tests`, domain `term::tests` and the kind, place and key
tests of `commitment::tests`, and the 14 → 15 upgrade test.

In Rhythm the fork operations are `planner_list_terms`,
`planner_create_term`, `planner_update_term`, `planner_delete_term`,
`planner_get_timetable`, `planner_put_timetable` and
`planner_list_term_commitments`, and the appointment commands carry the four
fields (task B16, `docs/ARCHITECTURE.md`).

### Exam preparation (DECISIONS D43, PHASE4-PLAN §2.5, task A18)

A fork addition with no counterpart in the contract or the reference, and no
new scheduler policy: an exam is an appointment of kind `exam` (D38), and
preparing for it makes ordinary goals, tasks and estimates that the existing
plan flow schedules. No migration: it writes `goal.exam_commitment_id`
(0015), which `Goal` now carries.

| Fork operation | Use-case |
|---|---|
| prepare for exams | `app::exams::prepare_reviews(unit, &ExamReviewRequest { exams: [ExamReviewInput { exam_id, study_minutes, template_id }], start_date })` → `ExamReviews { reviews: [ExamReview { exam, goal, tasks: [ReviewTask { task, estimate }] }], horizon }` |
| the tasks to plan | `ExamReviews::task_ids()` (exam by exam in the request's order, steps in order) |
| the goal that prepares for an exam | `app::exams::prepared_goal(unit, exam_id)` → `Option<GoalSummary>` (store `goals::active_for_exam`) |

**What it writes**, for 1–12 exams in one transaction (a savepoint, so a
failure leaves nothing even when the caller commits): per exam a goal
`<course> 시험 준비` (English owners: `<course> exam prep`) with the exam's
day on its own clock as target date and `exam_commitment_id` the exam, and
one task per step in the Inbox, titled `<course> <step>`, due at the exam's
start, splittable, priority 3 (an intake's default), each depending on the
steps its step waits for, with the description an approval writes
(`목표: …`, deliverable, done criteria). The course is the exam's title,
cut so a title stays within 200 UTF-16 units (`domain::exam_title`). Steps
are the default outline (`domain::exam_outline`: concepts 40 % → problems
40 % → final review 20 %) or a template's steps, created in dependency order
and placed in the goal by step number. Every task is splittable whatever the
template says: the study time no longer matches the template's sizes.

**The study time** (30–6,000 minutes on the five-minute grid, chosen by the
user; nothing is made up) is split over the steps in proportion to their
weights, the outline's shares or the template's P50s, by largest remainder
on the grid (`domain::split_study_minutes`): every step gets at least five
minutes, the parts add up to the study time exactly, a rounding tie goes to
the earlier step. Each part is the task's current base estimate, `personal`
0.5 with P90 by the rule of a stated estimate (`stated_estimate(p50, None)`,
as `estimation::set_task_estimate` without a P90). No `task_step` is written
(it names an intake session), so learning counts these tasks in the
owner-wide group only; like an approval, preparing does not run learning.

**One live preparation per exam.** A live (not deleted) `active` goal that
names the exam refuses another preparation with 409 `illegal_transition`
(`app::exams::EXAM_PREPARED_REASON`, "a live goal already prepares for the
exam"); completed, archived and deleted goals do not count. The core has no
use-case that completes, archives or deletes a goal yet, so in practice an
exam is prepared once and the app points to the prepared goal
(`prepared_goal`) instead.

**The horizon** of the plan that follows: from the first day of study at
00:00 in the zone of the available hours (`start_date`, or 14 days before
the first exam's day) or now rounded up to the minute when that has passed,
to the last exam's start. The caller passes it to `plans::create` with the
`{taskIds}` scope of `task_ids()`. The dues (H4) keep every block before its
own exam and the dependencies (H3) keep the steps in order; exams, being
appointments, block their own time; other plans' blocks stay fixed.

Refused, in this order, and nothing is written: 422 for no or more than 12
exams (`/exams`), study minutes outside 30–6,000 or off the grid
(`/exams/<i>/studyMinutes`), an exam named twice (`/exams/<i>/examId`), a
start day that is no date (`/startDate`); then exam by exam 404
`commitment` (unknown or deleted), 422 `/exams/<i>/examId` (not an exam, or
started), 404 `task template`, 422 `/exams/<i>/templateId` (a template
without steps), 422 `/exams/<i>/studyMinutes` (under five minutes a step),
409 as above; then 422 `/exams` for more than 100 tasks (one plan's scope);
then 422 when study does not start before the first exam or spans more than
366 days to the last (`/startDate`, or `/exams` when no day was named).

Tests: `exams::tests` (the outline's goal, tasks, chain, estimates and
horizon; several exams in order and the horizon's days in Seoul and UTC; a
template's shares and dependencies, sums at several study times, a mixed
request; a plan of the prepared tasks whose every block ends before its
exam, in step order, clear of the exams, under all three policies; the 409
and what no longer counts; the shape and the lookups in order with nothing
written; a failed write; English words and a long course), domain
`exam::tests` (limits, splits, the outline, titles) and store
`goals::tests::a_goal_names_its_exam_and_only_a_live_active_one_prepares_for_it`.

In Rhythm the operation is `planner_prepare_exam_reviews` (task B17,
`docs/ARCHITECTURE.md`): it waits for the `semester` extension and the
시험 준비 switch as well as `planner`, and its answer carries the plan request
`planner_create_plan` takes as it is. The app does not call
`prepared_goal`: every goal payload carries `exam_commitment_id`, which finds
the goal a refused second preparation points to.

### A public notice read into the planning intake (DECISIONS D9 and D44, PHASE4-PLAN §2.6, task A20)

A fork addition with no counterpart in oh_my_date: when the person presses
"계획 세우기" on a public notice and the AI 도우미 is ready, `app::notice_intake`
reads the notice's title and body into a summary, requirements,
deliverables and a deadline that prefill the planning intake. It has
capture's shape (A13) and no migration: a read writes one `agent_run` and
nothing else.

| Fork operation | Use-case |
|---|---|
| read a notice's requirements | `notice_intake::prepare(unit, &NoticeRequest { title, body, dates }, provider)` → `ohmydate_llm::run_structured(port, prepared.request(), options)` outside the lock → `notice_intake::finish(unit, &prepared, outcome, cancelled)` → `NoticeRequirements` |

**The prompt.** `notice_requirements@v1` with the schema
`llm.notice_requirements.v1` (the fork's own: `registry::FORK_PROMPT_KEYS`
and `FORK_SCHEMA_IDS`; `tests/registry.rs` pins both files and the
rendered system message's SHA-256 and UTF-16 length, and the reference
tests leave them out). The answer: `summary` (1–300 characters),
`requirements` (at most 8, each 1–200), `deliverables` (at most 6, each
1–150), `deadlineCandidate` (`d<n>` or null) and `notes` (at most 3, each
1–200). PHASE4-PLAN §2.6 wrote the deadline as `{ candidate } | null`; the
contract renderer, like the reference's, states only "object or null" for a
union and never the object's required field, which the crate's own check
(every required path is stated) refuses, so the deadline is a flat
nullable id. Limits: 4,000 output tokens and 45 s an attempt, so a read is
bounded at 100 s (`ai_runs::call_timeout_ms`).

**The model counts no dates** (D44). The request brings the dates Rhythm's
deterministic extraction found in the notice (its `notice_dates` rows as
text: `YYYY-MM-DD` date, `HH:MM` time, an optional end date and end time
for a period, kind `deadline`, `start` or `date`, the label). They are
offered as candidates `d1`…`d40` in the notice's order; a notice with more
keeps its deadlines first, then its other dates, then its starts, and
numbers what it keeps in order. The model names one candidate or null.
Every notice date is Seoul wall clock (Rhythm's rule), whatever the owner's
zone: a candidate with a time is due at that instant (`due_at`), one
without a time or at `24:00` is due all day on its date (`due_date`), and a
period is due at its end, as the screen's own notice plan reads them
(`noticePlan` in `src/lib/planner.ts`). `NoticeDeadline` says what became of the
answer: `Picked` (the input is due then), `None`, `Refused` (an id that
was not offered: the schema takes `d1`–`d99`, so it is caught here, not
repaired) or `Past` (a timed deadline at or before now, a day before today
in Seoul); the last two leave the due empty for the person to fill (the
deterministic prefill, `src/lib/planner.ts`, also takes only a deadline
still ahead).

**The steps.** `prepare` (a write transaction) checks the request: 422
`/title` for a blank title or one with NUL, `/body` for a blank body or
one over the masking bound (1 MiB in UTF-16 units), `/dates` for more than
1,000 dates and `/dates/<i>/date|time|endDate|endTime|kind` for a date
that is not one; then with no `provider` it fails as `NoProvider` without
a run. It masks the title and the body before fencing and cutting them
(`notice-title` capped at 1 KiB, `notice-body` at 16 KiB of content, the
marker included), so a value across the cut is masked whole; `bodyTruncated`
and `PreparedNotice::truncated` say the body was cut. Labels are notice
text outside the fences: masked, put on one line, cut to 60 characters and
their `<` escaped. The input also holds `today` in Seoul and the owner's
`outputLanguage`; the run is `purpose` `notice_requirements` with the
redaction counts of all three. `finish` completes the run (as capture's:
the shared `ai_runs::complete_failed` maps a failed call to `cancelled`,
`budget_exceeded` or `failed`) and returns
`Result<Result<NoticeRequirements, NoticeError>, AppError>`: the inner
`Err` is 503 `llm_unavailable` (`CaptureFailure`: `NoProvider`,
`Cancelled`, `TimedOut`, `Failed`) or `budget_exceeded`, returned in an
`Ok` so the run's completion commits. Its `Display` never holds notice text,
nor does `PreparedNotice`'s `Debug`.

**The prefill** (`NoticeRequirements::input`): the notice's title (trimmed,
cut to 200 UTF-16 units); the description is the summary, a blank line and
one `- ` line per requirement; the deliverable is the one deliverable, or
one `- ` line each; the due as above. Texts are trimmed and blank items left
out; the schema's limits keep the description and the deliverable within
the intake's 4,000 and 2,000 units even in characters outside the Basic
Multilingual Plane. The lists and the notes come back too, for the screen.

In Rhythm the operation is `planner_read_notice` (task B18,
`docs/ARCHITECTURE.md`): only public notices are read (a Cybercampus
course notice is refused and stays on the deterministic prefill, D44), from
the notice's current text outside the trash (a feed notice not yet opened
by its excerpt, and its reading says so) with its stored `notice_dates`, or
the dates found again when those are not current; the provider is
`Assistant::connect`'s and none while the 공지에서 요건 읽기 switch is off.
The reading carries the prefilled input with the notice as the origin, for
`planner_start_intake`.

Tests: `notice_intake::tests` (the prefill and the input sent, no deadline
and no candidates, a refused id, the repair and a failure after it, the
budget and a refusal, 취소, a timeout, the request checks before the
provider, the output language, the 16 KiB cut and its flag, masking before
the cut, the fences and the labels, more than forty dates, Seoul deadlines
for a New York owner, deadlines that passed, blank items and the intake's
limits, the schema), `tests/registry.rs` (the pins and the prompt's
statements) and `limits::tests`.

### Term overview (DECISIONS D42, PHASE4-PLAN §2.4, task A19)

A fork addition with no counterpart in the contract or the reference. It
only reads: there is no migration and nothing is written.

| Fork operation | Use-case |
|---|---|
| the load of a term's weeks | `app::overview::weeks(unit, from, count)` → `Overview { time_zone, risk_level, weeks: [OverviewWeek { start, end, phase, open_min, available_min, planned_min, done_min, remaining_min, load, level, unestimated_count, exam_count }], undated_count, undated_min }` |

**Weeks** run Monday to Sunday in the owner's zone (the zone of the
calendar and of whole-day dues), from the week `from` (`YYYY-MM-DD`, any
day of it) falls in, 1 to 26 of them (`MAX_OVERVIEW_WEEKS`); a week with a
clock change is 167 or 169 hours long. A week is `past` (over before now),
`current` or `ahead`. Time counts from now: a past week has none and owes
nothing, and the current week has only what is left of it.

**Open time** (`open_min`) is the available hours (weekly windows and date
exceptions, in the hours' zone) less every occurrence of every appointment
(classes and exams are appointments) and the time finished blocks took, by
the scheduler's own slot computation (`slots::available_intervals`: merged,
on the five-minute grid). The appointments are expanded without planning's
limit of 2,000 occurrences, so a full calendar does not refuse the overview;
a stored rule that does not expand is 422 `/commitments`, as in planning.

**Available time** (`available_min`, what the load divides by) is the open
time within each day's focus limit (`max_daily_focus_min`, over a day of the
hours' zone), less the focus the day already had: its finished blocks and
its planned blocks up to now. The scheduler never places more on a day, and
with the default hours (08:00–18:00) and limit (240 minutes) the open time
is two and a half times what can be planned. Breaks are not taken off.
PHASE4-PLAN §2.4 divided by the open time; the limit is this task's
decision.

**Owed time.** `planned_min` is the planned blocks in force, of every plan
(DECISIONS D33), whose task is open, from now on (the rest of a block under
way counts). `remaining_min` is, for each open task with a current
estimate, the estimate at the hours' risk level (P50 or P90) less what its
blocks hold as planning counts it: its history whole (started before now,
or finished whatever its start, D35) and its planned blocks ahead; never
below zero. It goes to the week the due falls in, `start < due ≤ end`, so a
whole-day due on a Sunday (stored as the next Monday 00:00) is that week's;
a due at or before now goes to the current week. Planned blocks of done or
deleted tasks hold nothing, and a skipped or moved block ahead is neither
planned nor work done. `done_min` is the finished blocks in the week, whatever its
phase.

**Load** = (planned + remaining) ÷ available, before the minutes are
rounded: `overloaded` above 1.0 (`FULL_LOAD`), `tight` from 0.85
(`TIGHT_LOAD`), `clear` below. Without available time the load is `None`,
`overloaded` when the week owes anything and `clear` otherwise.

**Counts, not minutes**: `unestimated_count`, the open tasks due in the week
(overdue ones in the current week) without an estimate, which add no
minutes; `exam_count`, the exams that start in the week. Open tasks with an
estimate and no due are in no week: `undated_count` and `undated_min` count
those with minutes left. Cybercampus assignments, notice dues and the
academic calendar are the app's to count (task B17).

Refused, in this order: 422 `/from` for a date that is not `YYYY-MM-DD` of
a real day ("invalid date") or whose weeks reach outside 1970–9999 ("from
is outside the supported range"); 422 `/weeks` outside 1–26 ("weeks must
be 1 to 26").

**Cost** (PHASE4-PLAN R5): one read each of the blocks in force, the open
tasks and the range's appointments, an estimate per open task, and one slot
computation for the whole range. Twenty-six weeks with 100 tasks, 160
blocks ahead, 400 finished blocks behind and five weekly classes read in
about 15 ms in a debug build (the test
`twenty_six_weeks_of_a_hundred_tasks_read_at_once` prints it), a tenth of
the 150 ms past which the plan would have split the work by week.

Tests: `overview::tests` (a three-week term counted by hand: classes, an
exam, a day off and an extra day, a block under way, two plans, a block
finished ahead, overdue, whole-day, unestimated and undated tasks, at P50
and P90; the current week from now and a past week; New York's 23- and
25-hour Sundays and the edges of a week; other plans' blocks, finished
blocks and the blocks of done, skipped and deleted tasks; the daily limit;
weeks without time; the levels' thresholds; the checks; a calendar over
2,000 occurrences and a rule that does not expand; the 26-week timing).

In Rhythm the operation is `planner_term_overview` (task B17,
`docs/ARCHITECTURE.md`): a term's weeks (the term named or the one today
falls in, up to 30 weeks, read in two parts at one instant past 26) or the
16 weeks from this one, with the app's counts of Cybercampus assignments,
notice deadlines and academic calendar events, by the day the calendar
shows each on, read in the same transaction.

### Other plans' blocks, and appointments over a plan's blocks (DECISIONS D47, task A21)

The real window (Z2, `scripts/real-app-check.mjs`) showed that one
plan's future block over an appointment refused every other plan: their new
candidates were all infeasible, and their Today moves and shrinks, replans and
approvals were `constraint_violation` (H1 `h1_commitment_overlap`) for the
other plan's task. A plan's input holds blocks it does not use: the locked
blocks of tasks outside its planning set (other plans' tasks) and the
stand-ins of blocks finished ahead (D35). They hold their time (H1) and count
toward the daily focus and breaks (H6) of the days and runs this plan's blocks
share with them, but the scheduler audits a locked block like the plan's own.
The scheduler is not changed (its oracle packs and goldens pass as before);
the app answers for a plan's own blocks only, in three layers.

**The assembly clips the blocks the plan does not use** (`planning::assemble`,
`Free`). Each such block keeps only its pieces inside the time the plan could
use: `scheduler::slots::available_intervals` over the horizon and every such
block, without locked blocks (the hours less the appointments, on the
five-minute grid), less what an earlier such block already holds. A task
outside the set holds the minutes left of its blocks (0 when none is left); a
stand-in left with nothing is dropped. A block the plan uses (a task of its
set, of any plan, and the plan's own locked blocks) is never clipped. Without
such a conflict every block lies whole in free time and the input is the
reference's, byte for byte. This layer is why the fix is in the input and not
only in the findings: the generator steers by its own audit (it improves a
greedy plan only when feasible, repairs an infeasible one, and widens a
replan level by level until feasible), so a candidate filtered afterwards
would be unimproved and a replan would release every task.

**Findings about the plan only** (`own::findings`, every audit of a plan:
`approvals::audit` for approval, the edit preview and replan approval,
`today_proposals::refusals` for shrinks, moves and their approval, and a
generated candidate audited again). A finding naming blocks is kept when one
of them is of a task of the plan; one naming only a task, when that task is
the plan's; a day's focus (`h6_daily_focus_exceeded`) when one of the plan's
audited blocks (the candidate's or its locked blocks) is on that day; a run
without a break (`h6_break_missing`) when a run starting that day holds one;
anything else (an input fault) stays. Today's plan is the tasks with a block
in it. What the input cannot clip is left out here: another plan's day over a
lowered daily limit, its block past its own due, two other plans' blocks over
each other. In those rare cases the generator was steered by the finding, so
its candidates are feasible but may be less improved.

**Candidates and their measures are the plan's** (`own::candidate`, used by
`plans` when storing candidates and by `replan::build_candidate`, which also
chooses among candidates by that feasibility). An infeasible candidate is
audited again with `own::findings`: feasible when nothing is left, and its
verdict line (`infeasible_summary` with the findings it lists, at most four,
or `constraints_satisfied`) is rewritten to what is left. Its measures
(`own::metrics_of`) count the plan's tasks only, with the scheduler's rules:
focus minutes, loads per local day, changes of task between neighbouring
blocks of a day, the least slack to a due (to the horizon's end without one),
the shortfall and the share covered; a stand-in of one of the plan's finished
blocks counts as its task. `changed_blocks` and `capacity_deficit_min` stay
the scheduler's. A replan's before side (`build_before`) measures the same
tasks and lists only their slack. With every task of the input the plan's
the scheduler's measures are kept.

Still refused, as before: the plan's own blocks (a candidate's, its locked
blocks, and its tasks' blocks in another plan) over an appointment or another
plan's block, outside the hours or past their due, and a day or run that
holds one of them over the limits. A task in two plans' sets is used by both,
so its block over an appointment refuses both until one of them moves it.

**Appointments over a plan's blocks** (`conflicts::over_appointments`, read
only): the plans in force whose blocks that have not started and are not done
lie over occurrences of given appointments (every appointment without ids, at
most 500 ids), by plan id, with the goal's title or the first live task the
scope names, the block count, the first start and the open tasks of those
blocks (a replan request's affected tasks). Saving an appointment or a
timetable reads it (the 약속 dialog and 설정 › 학기 offer each plan's 다시
맞추기). **A user's request for a plan with a block ahead over an appointment
is not held back by the daily cap** (`InsertMode::RequestedOverAppointment`,
chosen by `replan::request`): only that plan's replanning resolves the
overlap, and a timetable saved at once can put several plans over their
classes. It still counts toward the day's cap, and a rejection's hold still
applies.

Tests that pinned the reference's measures now pin the plan's own:
`plans::tests::the_same_state_plans_the_same_bytes_and_the_result_hashes_are_pinned`
(the other plan's hour leaves the stored focus, daily loads and changes of
task; the generator's hashes are unchanged) and the replan reference case
`dependency-due-extras` (`own_measures`: the test checks the fork's measures
and before side, puts the reference's back and matches its hash byte for
byte). The other reference cases pass unchanged. New: `own::tests` (another
plan's block over an appointment leaves this plan's candidates, approval,
moves, shrinks and replans alone while its own block is still refused; a day
another plan overfills; another plan's due; the clipped input and a finished
block's stand-in) and `conflicts::tests` (the read, and the cap).

### Which device makes an AI call (PHASE5-PLAN §2.5, task A22)

With opt-in sync (DECISIONS D49–D55) one data file holds the runs of every
paired device, so the sweep's premise, that a run still pending at start
belongs to a process that ended, holds only for this device's runs.
Migration 0016 (`run_device`) adds two columns to `agent_run`, written with
the run and never changed:

| Column | Meaning |
|---|---|
| `device_id` | the name the app gives the device whose process makes the call (the name its focus sessions keep in `client_id`), 1–200 characters; NULL on a deterministic run and on every run from before 0016, which no device claims |
| `intake_session_id` | the interview a decomposition run drafts for (a foreign key to `intake_session`); NULL on other runs and on old ones |

The use-cases that start a call take an `ai_runs::Caller { provider, device }`
where they took the provider: `capture::prepare`, `notice_intake::prepare`
and `intake::{answer_questions_ai, confirm_type_ai, resume_session_ai}`
(`create_session_ai` still takes the provider; it starts no run). `RunStart`
carries `device` and `intake_session_id`; an empty, too long or NUL-holding
device name is 422 `/device`.

What a device cleans up:

- `sweep(unit, device)` cancels `device`'s pending runs and those that name
  no device, recovers the open reservations of those runs and of no run, and
  marks `ai_interrupted` the sessions that wait for an AI result unless
  another device has a pending run drafting them
  (`store::agents::drafting_elsewhere`). Another device's pending runs, its
  reservations and the sessions it drafts are left as they are: that device
  may still be calling, and its own sweep ends them after its restart.
- `interrupt_orphaned(unit, session, device)` follows the same rule; the
  device name is checked before the session is read (422 before 404).
- `spend::reserve` recovers the stale open rows of the reserving run's
  device and those no device claims. Another device's open row waits for
  that device: its clock is not this one's, and an open row already counts
  at its reservation, so no total changes. A reservation of no run recovers
  only rows no device claims.
- `App::open` sweeps as `App::DEVICE` (`core`). Rhythm names its device
  `desktop` (`DESKTOP_CLIENT`, as its focus sessions' `client_id`) until
  device sync gives the device an id.

Tests: store `agents::tests` (a device's sweep, the columns and their
checks, a session drafted elsewhere), `spend::tests` (recovery by device),
`migrate::tests` (the upgrade of runs from 0015, the migration applied
whole or not at all, a newer file refused), app `ai_runs::tests` (the
sweep, the orphan check and the device name across two devices; reopening
leaves the other device's call) and `spend::tests` (a reservation's stale
recovery by device).

### Repairs after a device-sync merge (DECISIONS D50–D51, PHASE5-PLAN §2.5, task A23)

A device-sync round writes the server's rows, each merged field by field
with this device's, into the planner's tables (docs/SYNC.md). Every row is
then a state some device had, but rules that span rows can break: two
approvals of one plan, two active focus sessions, two blocks in force on the
same time, a dependency cycle. `app::sync_repair` repairs them inside the
round's write transaction:

```rust
let prepared = sync_repair::prepare(&unit, Round { pulled: &pulled, pending: &pending })?;
// write each pulled row's merged state, every column, or delete the row
let repairs = prepared.finish(&unit)?;
// then PRAGMA foreign_key_check and store::invariants::check; any failure rolls the round back (I7)
```

- `RowKey { table, key }` names a row as device sync names the record: the
  table is the record type, the key `[id]`, or `[task_id,
  depends_on_task_id]` for a dependency. `Round.pulled` holds the rows the
  round writes; `Round.pending` this device's changes the server has not
  taken yet (its sync marks as the round began). Keys of other tables or
  shapes are skipped.
- **Who gives way.** The server's state passed these rules on the device
  that pushed it (I3), so a broken rule always sets a row the server holds
  against a change of this device, and the change gives way ("먼저 오른 쪽이
  이긴다", D50). A row that is not pending holds the server's claim; a
  pending row the round also pulled holds the server's claim when its claim
  columns differ from what this device had before the round (`prepare`
  reads them); any other pending row holds this device's. Ties go to the
  smaller id. No clock but one `now` and no new rows: the same file and
  round give the same repair.
- **What changes** (`Repairs.changed` lists every row with its `Rule`):

| Broken | Repair | `Rule` |
|---|---|---|
| Two versions of one plan | The plan row's merge keeps the server's `current_version_id`; this device's versions of the plan take the next sequence numbers and their blocks that are not done are superseded. A lost version already numbered after the plan's others keeps its number (a later round while its push fails changes nothing) | `LostApproval` |
| One suppression per plan and reason (a table `UNIQUE` the plan's table did not list) | This device's row is removed | `Suppression` |
| Two live Inboxes (a first merge) | This device's live tasks move to the server's Inbox; this device's Inbox is soft-deleted | `Inbox` |
| Two tasks at one goal position | This device's moves to the goal's end | `GoalPosition` |
| Two current estimates of a task | This device's stops being current | `CurrentEstimate` |
| Two candidates at one position | This device's is soft-deleted (positions are 0–2, so there is no end to move to) | `CandidatePosition` |
| Two active focus sessions | This device's is paused now | `ActiveSession` |
| Two pending replan proposals of one plan and reason | This device's expires | `PendingProposal` |
| A second live review of a session, promotion of one task, link of a note to one target, record of one note sent to one run | This device's is soft-deleted | `Duplicate` |
| A live task depending on a deleted task | The edge is removed and the task takes its next version, as `tasks::delete` does | `DeletedDependency` |
| A dependency cycle | The live tasks' edges come back the server's first, in key order; an edge that would close a cycle is removed | `DependencyCycle` |
| A block this device finished that the merge superseded (the other device's approval did not know) | Done again (D35) | `FinishedBlock` |
| A block not done, starting at or after now, of a done or deleted task | Superseded (D29), as `blocks::release_unstarted` does | `FinishedTask` |
| Blocks in force sharing time | The stronger stays: `done`, then started before now or under an open focus session, then ahead; then the server's side; then the smaller id. The others are superseded | `BlockOverlap` |
| Overlapping terms | Left; `Repairs.overlapping_terms` names the pairs for the term settings' warning | |

  A plan whose blocks the D29 or overlap repair superseded takes its next
  version (`PlanBlocks`), so Today proposals made before are refused. A
  live plan whose blocks ahead gave way is in `Repairs.replan` ("다시
  맞추기 필요"); the app shows it, the repair proposes nothing. This
  device's lost approval stays as its `schedule_approval` and its version.
- **Differences from the PHASE5-PLAN table.** A candidate is not moved to
  the end but deleted (the schema keeps positions 0–2). The overlap rule
  also covers blocks that are not ahead: a past planned block of this device
  gives way like a block ahead, a finished block wins over any block that is
  not, and a block under way (started, or under a focus session) wins over
  one ahead, so the block someone is working on is never superseded by a
  plan; two finished blocks on one time keep the server's, the only way a
  finished block is superseded (both cannot stay in force: the invariant
  would refuse the round for ever).
- **Unique places.** A partial unique index cannot be deferred, and a round
  cannot write its rows in an order that always keeps one (the server may
  have swapped two tasks' places in a goal). `prepare` drops the indexes of
  `store::repair::PLACES` whose table the round touches, and `finish`
  builds them again from their own SQL after settling every place, failing
  while one is still contested. Table `UNIQUE` constraints cannot be
  dropped: `prepare` moves this device's plan versions the round did not
  pull out of the way (`seq + 1,000,000,000`), and its rows of the versions
  the round writes too (the server may have renumbered one, and the round
  writes in key order), and takes its suppressions out; `finish` puts back
  what the round left as it was, then puts each of this device's back or
  renumbers it. A round must not commit between `prepare` and `finish`.
- **Numbers.** A version's `seq` is a number across rows the approvals and
  this repair give (`sync_repair::NUMBERED`). The server's numbers hold
  among themselves, so the app's merges keep the server's number of a
  version both sides hold (a round's, and the restore upload's, where the
  restored side wins every other value) and the repair numbers only the
  versions the server does not hold. Two merged rows then never share a
  number when the round writes them.
- **Left to I7** (the round fails and rolls back whole): an imported
  appointment's or all-day event's external reference (only the Google
  import, not part of the fork, writes them; `store::repair`'s tests keep
  every unique index either a place or listed as left out). A round that
  fails there stops the device until it is matched to the server
  (docs/SYNC.md "A round on a device"). A merge that gives one row two
  columns its own CHECK refuses together (a session this device completed
  while the server paused it, merged to `paused` with an end) is out of the
  repair's reach, since it runs after the writes: the app's registry merges
  the columns a CHECK ties as one group (DECISIONS D56; docs/SYNC.md
  "Groups"), and this crate's harness, which merges with conventional
  policies, still shows the failure.
- **Not repaired:** two live active goals for one exam (A18's 409 holds at
  creation only; `goals::active_for_exam` takes the newer). Nothing reads it
  as a contradiction.
- **`invariants::check`** now also finds a dependency cycle among the live
  tasks' edges (`Broken::DependencyCycle`). The rules about blocks ahead of
  now (D29, the superseded future of a replaced version) stay out of it: they
  depend on the time, and a file must pass or fail the check the same at any
  time (it judges every server state, I3).

Tests: app `sync_repair::tests` run two devices and a server in one
process (`sync_repair::harness`: every planner row is a record keyed by its
primary key, a round merges with `rhythm-device-sync`'s three-way merge,
writes between `prepare` and `finish` and checks foreign keys and
`invariants::check` before it commits; the owner row stays on its device).
Each rule runs in both orders: this device's change second (it gives way)
and first (it stays). Every case also repeats the losing round on a copy of
the device (the same repair, the same rows), checks that the winning
device's round repairs nothing and that both devices end with the server's
rows. A randomized case (`SYNC_REPAIR_RUNS`, 64 seeds by default) writes
approvals, finished and superseded blocks and new blocks on both devices and
merges them in a random order; its default seeds reach the lost approval,
the finished block and the overlap repairs. Store `repair::tests` keep
`PLACES` in step with the schema's unique indexes, and
`invariants::tests` the cycle check.

## Checks

```sh
P="-p ohmydate-domain -p ohmydate-scheduler -p ohmydate-recurrence -p ohmydate-store -p ohmydate-app -p ohmydate-server -p ohmydate-llm"
cargo fmt $P --check
cargo clippy --locked $P --all-targets -- -D warnings
cargo clippy --locked -p ohmydate-server --all-targets --features test-clock -- -D warnings
cargo test --locked $P
cargo test --locked -p ohmydate-server --features test-clock
```

These are the commands of oh_my_date's `core:check`, scoped to the planner
crates. The sources hold 1,367 `#[test]` functions: 1,364 run by default and
1,366 with the server's `--features test-clock` (three tests exist only with the
feature and one only without it). `test-clock` adds `--clock-offset-ms` to the
`ohmydate-core` binary for tests; never enable it in anything packaged. Those
counts are the six imported crates'; `ohmydate-llm` adds 283 (275 in the
library, 8 in `tests/registry.rs`) and two doctests run by default, with no
network and no Node, and two ignored tests that run on request (the wall-clock
bounds and `tests/redaction_extra.rs`, both under "Redaction and untrusted
blocks").

Large oracle packs are not committed. With a pack written by oh_my_date's
generators, point the tests at it (relative paths start at the repository root):

```sh
OHMYDATE_ORACLE_DIR=<dir> cargo test -p ohmydate-scheduler --test oracle -- --nocapture
OHMYDATE_RECURRENCE_ORACLE_DIR=<dir> cargo test -p ohmydate-recurrence --test oracle -- --nocapture
```

`SCHED_PERF_ASSERT=1` makes the scheduler's performance test hold the 500 ms
budget instead of only printing the numbers.

## Not imported, and what that costs

- **The TypeScript reference implementation** (`packages/scheduler`,
  `packages/domain`, `packages/contracts` sources, `services/api`): the Rust
  crates are now the only implementation here. Their comments still name the
  TypeScript files they port; those paths are in oh_my_date. The committed
  oracle samples, golden fixtures and `openapi.json` are frozen copies: a
  change to the contract or to a scheduling rule has to update them by hand,
  or regenerate them in oh_my_date and copy them over.
- **The `tests-core` harness**: the black-box parity suite that ran the
  TypeScript API tests against the `ohmydate-core` binary, the schema
  comparison that drives `schema-verdict`, and the check that the committed
  recurrence sample still matches the reference, and the ledger check that
  kept `PARITY.md` in step with the test files. Parity with the TypeScript
  server is no longer re-checked, `PARITY.md` is a snapshot, and
  `schema-verdict` stays buildable but has no driver.
- **The oracle generators** (`export-oracle.mts`, `shrink-oracle.mts`,
  `tests-core/support/recurrence-oracle.ts`): large seeded packs and the
  shrinker (`sched-diff`'s caller) are unavailable; only the committed samples
  run. The `corepack pnpm run core:*` commands in the oracle READMEs and in the
  moved docs are oh_my_date's.
- **E2E** (Playwright against the web app on the core): no end-to-end test
  covers the planner. The web app itself (`apps/web`) was not imported; the
  server's static serving keeps its own small fixture
  (`server/tests/fixtures/web`).

## Platforms

The planner crates are meant to build on Unix (Linux, macOS, Android) and
Windows. The only platform-specific code is in `ohmydate-server`'s binary
(`server/src/main.rs`), each part behind `cfg(unix)` or `cfg(windows)`:

- **Owner-only files:** the lock file and the ready file (which holds the
  launch token) are created with mode 0600 on Unix (`owner_only`). Windows
  has no mode bits: there they take the access rules of their directory,
  because setting rules of our own needs the Win32 security API and the crate
  forbids `unsafe`. Put `--ready-file` under the user's profile (for example
  `%LOCALAPPDATA%` or `%TEMP%`), which other users cannot read.
- **Stopping:** Ctrl+C everywhere; SIGTERM on Unix; Ctrl+Break on Windows,
  which is how a parent stops a console child started in a process group of
  its own. Each drains requests in flight for up to 12 seconds.
- **Data directory:** the default (`system::default_data_dir`) is the XDG one
  and needs `XDG_DATA_HOME` or `HOME` to be an absolute Unix path (one that
  starts with `/`); on Windows pass `--data-dir`.

`server/tests/web.rs`'s test that a link out of `--web-dir` is not followed
runs on Unix only: a symbolic link on Windows needs a privilege a test cannot
count on, and the guard it checks (`WebRoot::read`) is the same code on every
platform. The other crates have no platform-specific code.

Checked here: Linux only (build, clippy, tests). No Windows build was run (the
development machine has no Windows target installed); the Windows branches
were checked by reading them against tokio's and std's Windows APIs, and
Rhythm's Windows CI job (`cargo clippy`/`cargo test --workspace`) is their
first build. macOS and Android were not built either.

## Moved docs

Reference material from oh_my_date, moved as written. They describe
oh_my_date's layout (`core/`, `packages/`, `services/api`), not this
repository's; the branch owner's name in `SERVER-SPEC.md` is masked.

| File | From |
|---|---|
| `SERVER-SPEC.md` | `docs/SERVER-SPEC.md`: the server's modules, features and rules, the basis for porting (D3) |
| `15-DESKTOP-RUST-CORE.md` | `docs/blueprint/15-DESKTOP-RUST-CORE.md`: the Rust core's plan |
| `06-SCHEDULER-SPEC.md` | `docs/blueprint/06-SCHEDULER-SPEC.md`: the scheduler specification |
| `PARITY.md` | `core/PARITY.md`: the parity ledger, one row per TypeScript test file saying how the Rust core keeps what it guarded |

# Changelog

All notable changes to LEIO Code. Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow the crate version in `Cargo.toml`.

## [Unreleased]

### Fixed

- `leio-harness day` with parallel lanes no longer fails a lane when another lane retires its worktree at the same moment. Git deletes `.git/worktrees` with the last worktree, and a concurrent `git worktree add` then stopped with `could not create directory`. The harness now runs these changes one at a time per repository. If a conflicted integration worktree cannot be removed, the report says `cleanup: "failed"` instead of `retired`.
- `leio-harness task status` (and `list`, `result`) no longer reports a task as `failed`/`interrupted` when its supervisor finishes while the status is being read.
- A `task status` call made while a task is being dispatched can no longer make its supervisor exit with `task already supervised`.
- `leio_code_task` `prepare` retries when a harness lane removes the repository's last worktree at the same moment, instead of failing.

## [2.8.0] — 2026-12-23

### Added

- Sounio (`.sio`) is a supported language. The index lists functions, types, effects, units, ontology classes and the other declarations; the code graph resolves imports and calls by the compiler's own module and binding rules, so an edge names the function the compiled program calls. A method call is linked only when the receiver's type is written in the source (a typed parameter, `let` or module-level variable, a struct literal, a `T::new(..)` declared to return `T`, `self`); a call the rules cannot decide stays unresolved. The grammar is in `crates/tree-sitter-sounio`.
- Added an optional local evidence view and a hosted MCP Apps handshake. Clients without UI support retain text output. Local stdio also accepts three earlier Claude Desktop protocol revisions.
- Added form input for incomplete repository queries, progress on request, cancellation of active analysis and change notifications for local indexes and the public widget.
- Added interactive language selection for the `code_review` prompt, validated multi-round responses, and a loopback MCP requirements check in CI. The test catalog stays separate from deployed tools.
- Added MCP 2026-07-28 discovery, cache hints, the `code_review` prompt, language checklists and contextual completions on stdio and HTTP. Kept the 2025-11-25 handshake for existing clients.
- Added local `ingest` for streaming text, document contents and optional code declaration ranges into Arrow IPC batches. The reusable `fast-code-parsers` crate shares grammars and declaration recognition with the index and graph.
- Added optional whole-line reading plans to CLI and MCP context. The planner uses the existing graph encoder to suggest tests and distributes a source byte budget across files while preserving the original ranking.
- Added a local LeJEPA code graph encoder for CLI and stdio MCP context. Rust trains two 64-dimensional spaces for task retrieval and file relationships. The `encoder` command supports fitting, inspection, vector queries, related files and a held-out link audit.
- Fixed local Python import resolution at the repository root and under `src/`, including the package depth of `from . import name`. Existing graph caches refresh on the next graph request.
- Made `--index-path` select the same state directory for the index, model, graph exports and search sidecar. This flag takes precedence over `LEIO_INDEX_PATH`.
- Filtered watcher notifications about creation and metadata of the repository root while preserving child changes and explicit rescan requests.
- Added `scripts/benchmark_encoder.py` to compare the default with encoder-off and lexical controls on the same tasks and verify model reuse.
- Extended JavaScript and TypeScript indexing and code graph discovery to `.jsx`, `.cjs`, `.mts` and `.cts`.
- Added opt-in `context --codec b1` and `--codec b3` for paired path and declaration evidence. Fitting and inference run locally in Rust. The CLI reports how many files received a bonus.
- Added paired retrieval benchmarks with per-task file recall, full coverage, hit rate, reciprocal rank, repeated CLI timings and input fingerprints. `scripts/retrieval_history.py` builds task fixtures from later Git commits.
- Added `contracts-and-docs` CI job in `.github/workflows/ci.yml` enforcing `scripts/check_doc_links.py`, `.agents/scripts/validate_swe_os.py --strict`, Python routing/distribution tests, `apps-sdk` tests, and stdio `mcp` tests (`TD-007`).
- Aligned repository to the 3-tier Antigravity Engineering Operating System (`AGENTS.md`, scoped `.agents/rules/`, read-only specialist subagents, deterministic `.agents/hooks.json` & validator, opt-in `.githooks/commit-msg`, `.github/PULL_REQUEST_TEMPLATE.md`, and additive `docs/{engineering,adr,research}/`) plus synchronized four-repository integration ADR (`ADR-0001`).

### Changed

- Multiline `context` requests can use the fifth file slot for a distinct opening-line match when logs or reproduction steps dominate the description. Unambiguous test and header matches can move closer to their source. Explicit references, component scopes and diff priority remain intact.
- `index` prepares the repository model by default. `context` reports model use, fallback and cache state in `selection_policy.codec`. Use `--codec off` for one context request or `LEIO_CONTEXT_CODEC=off` for a process. The index schema is now version 22.
- The indexer and code graph now use one iterative Tree-sitter cursor per walk, avoiding recursive descent and preserving parent scope on deeply nested input.
- Swift, Kotlin, SQL and HTML declaration scans now count line breaks in a single pass, as the CSS extractor already did.
- Descriptive `context` queries use bounded source matches and O-Laya's concept extent and order projection to rerank indexed files. Scoring reuses normalized text and path scores, defers symbol JSON construction, and loads only the graph tables needed for retrieval.

### Fixed

- A very deeply nested file can no longer overflow the stack and abort indexing or `export code-graph`.
- `make install` and the other `make` targets run where `/bin/sh` is not bash (Debian, Ubuntu). They stopped at `set: Illegal option -o pipefail`.
- A file with a source extension that is not valid UTF-8 no longer fails the whole index. It is listed with no symbols and reported as skipped.
- `export code-graph` no longer slows down with the square of the nesting depth around a string literal in Python, JavaScript and TypeScript: a 12 KB chain of 2,000 concatenated strings took 51 s and takes 0.02 s.
- `graph importers-of app.go` (or `app.c`, `app.sio`) reports the importers of the Python module `app.go` when the index holds that module and no such file. It used to report every importer of the package `app`.
- The code graph names the function in a Rust `f::<T>()` call. It used to name the type argument.
- RDF files between 2 and 8 MiB, which were already indexed, can now be read back by `nav` and `find text`.
- Dead-code queries treat top-level `tests/`, `test/`, `__tests__/`, `benches/` and `examples/` directories like nested ones, as entry points.
- The path-only and symbol-only retrieval controls now measure separate evidence, including term rarity. Symbol-only file ranking no longer rewards paths or environment keys.
- Source matching recognizes both words in identifiers such as `HTTPServer` and uses descriptions to separate ambiguous call definitions. Empty call syntax no longer counts as a name.
- Kotlin anchors skip leading blank lines. SQL declaration kinds now respect case-insensitive keywords.
- A non-UTF-8 source fixture no longer prevents indexing the rest of a repository. The index keeps its file metadata, reports the affected path and resumes extraction after a valid edit.
- Root-level paths now receive the same intent hints as nested paths. Lowercase calls, benchmark tasks and code coverage queries get explicit routing. Context skips graph evidence when the export manifest is missing, unreadable or stale.
- The documentation checker keeps linked checkouts under `.worktrees/` separate from the selected revision. Each checkout remains independently checkable.
- The repository self-check reads the shared plugin payload list, verifies each required entry against the checkout and checks that both packaging scripts consume the list.

- Fixed broken relative link `../../src/graph.rs` → `../../src/code_graph.rs` in `papers/leio-code-icse/PAPER.md` so `scripts/check_doc_links.py` passes cleanly (`TD-001`).
- Updated stale `"18-tool"` stdio MCP references in `README.md` and `docs/PUBLIC-SOURCE.md` to `"19-tool"` matching `schema/leio-code-mcp-service-descriptor.json` (`TD-002`).

## [2.7.3] — 2026-12-08

### Fixed

- A read-only checkout can be indexed and queried. `LEIO_INDEX_PATH` moves the index, its summary, its rebuild lock, nav sessions, the search sidecar and exports to a writable directory, and `--index-path` now keeps the index's summary and lock beside it instead of under the repository. Before, every query on a read-only root failed creating `.leio-code/index.lock`.

## [2.7.2] — 2026-11-27

### Fixed

- Seeded Cargo coverage queries now identify public functions with no observed direct test call when they share a caller with a locally tested peer. They also identify shared test helpers that reuse a clock-named temporary directory. These findings keep their place ahead of generic graph suggestions.
- With a file limit above eight, coverage queries can also include files flagged by the checkout's pinned, locally installed rustfmt. The check is read-only and has a five-second deadline. Source-based retrieval works without the formatter.
- On the later-commit benchmark, a 20-file limit recovered all 20 co-edit partners, up from 17 in 2.7.1. Both versions recovered 15 of 20 at six files. On the largest change, one named seed left five places for ten partners. The wider lookup took 1.35 seconds on that prompt, up from 0.57 seconds on the same Mac.

## [2.7.1] — 2026-11-26

### Fixed

- Co-edit retrieval finds Rust tests that still expect an earlier value after a change in a local Cargo dependency. Direct evidence keeps its place in a full result set. The six-file later-commit benchmark recovered 15 of 20 partners, up from 12.
- Coverage queries with spare capacity can surface public Rust functions used by other files when no direct test call appears in the scanned sources.
- `context --diff` now lists all live changed files ahead of related files when no task is supplied and the changes fit within the file limit.

## [2.7.0] — 2026-11-26

### Added

- Return evidence-backed co-edit companions in bounded context bundles and preserve exact file and symbol references at the cutoff. Qualified symbol lookups accept either `.` or `::`.
- Add a Windows x64 portable distribution with statically linked LEIO executables, bundled Node.js, Git for Windows MinGit, locked MCP dependencies, and native command launchers.
- Build and verify the raw binaries, Python wheels, npm archive, desktop MCP bundle, and source plugin archives before publishing. The release records SHA-256 digests and the source commit.
- Add the paired patch-completion benchmark with request-time token limits, source-anchored edits, and regression feedback from the parent revision's tests.

### Changed

- Give repeated declarations in a single file separate graph identities and keep their call edges attached to the selected declaration. Code-graph caches refresh automatically. Reordering declarations with the same qualified name can change their IDs.
- Validate lattice parent and child relationships against their attributes. Rank peers by shared parents and attribute overlap.
- Suggest doctor checks from their catalog descriptions as well as their names.
- Support configurable embedding models and dimensions, re-embed vectorless knowledge-base rows, and report the model used.

### Fixed

- Update bundled MCP dependencies and validate schemas with Zod 4.
- Restore Unix executable permissions when a desktop bundle extractor drops them.
- Normalize Windows index paths to Git's `/` separator and accept native Windows paths in graph and navigation queries.
- Keep source revision stamps current when Git HEAD moves.
- Honor the requested file limit in compact MCP context.
- Emit the session routing skill even when its frontmatter lacks a closing delimiter.

## [2.6.8] — 2026-10-28

### Fixed
- Windows installation and runtime POSIX hardening across `.gitattributes` (`eol=lf`), `scripts/launch-stdio-mcp.sh`, `hooks/session-context.sh`, `packaging/register-mcp.js`, `packaging/python/src/leio_code/register.py`, `scripts/install_codex_plugin.py`, `mcp/resolve-binary.js`, `mcp/watch-state.js`, `mcp/harness-tasks.js`, `mcp/harness-review.js`, and Rust (`leio-code` and `leio-harness` environment allowlists, verbatim `\\?\` drive prefix stripping, `leio-code update` `.exe` handling, and Win32 sidecar PID liveness probing).

## [2.6.7] — 2026-10-28

### Added
- Windows x64 (`x86_64-pc-windows-msvc` / `win32-x64`) release support across `leio-code` and `leio-harness`, GitHub Release assets (`leio-code-windows-amd64.exe` and `leio-code-windows-amd64-harness.exe`), `cargo-binstall` metadata, `@leio/leio-code-mcp` binary installer, `leio-code` npm package, and `leio_code` `win_amd64` Python wheel.
- Cross-platform `leio-harness` process supervision, local TCP managed bus fallback, file-backed shared-memory ring and loopback UDP signaling plane, and native/local doctor pack execution on Windows.

## [2.6.5] — 2026-09-23

- Move product-specific doctors, baselines and regression tests into their owning
  repositories. The engine retains generic checks and discovers local declarative
  or explicitly trusted Rust packs. Catalog discovery executes no repository code;
  native execution binds canonical root, catalog and binary hashes and enforces
  bounded input/output, process deadlines and response identity. Hosted execution
  stays disabled. Sovereign parsers-rs remains a separate repository. Other product repositories stay separate.

- Complete the local navigation editing loop with bounded live source, definition
  relocation after edits, exact candidate open actions, context-to-nav routes and
  one-call unambiguous edge following. Compact MCP context/graph/nav by default;
  `full: true` preserves diagnostics and source paging avoids a separate file read.
- Enable bus participation by default for `run` and `day`, with a managed private
  Unix socket fallback, explicit `--no-bus`, configured endpoint precedence,
  child lane identity propagation and protocol health checks.
- Make delivery failures visible in result receipts, day events and exit status.
  Serialize snapshot commits and sequence allocation, fsync before acknowledging,
  reject corruption, validate/bound Arrow input and protect live socket ownership.
- Bound process output and event queues, drain inherited pipes without hanging,
  clean up owned process groups and reject log overwrites. Replace truncated
  timestamp IDs with full timestamp/process/counter identities.
- Shared-memory ABI v2: exclusive creation, nondestructive attachment, release/
  acquire readiness, serialized slot access, owned payload snapshots and
  generation-bound verifier claims. Stop ABI v1 peers before upgrading.
- Add subprocess regressions for concurrent bus startup, persistence/restart,
  delivery loss, parallel worktree lanes and 2,000 cross-process ring messages.


## [2.6.6] — 2026-10-26

### Fixed
- env-contract: `${NAME}` inside JavaScript, TypeScript and TSX sources is a template-literal interpolation, not a shell expansion, and no longer counts as an environment read. The shell form still applies to every other language.
- env-contract: YAML `KEY: value` mappings (GitHub Actions `env:` blocks, Compose `environment:`) now declare the variable, so a workflow that reads `${KEY}` in a `run:` step is not reported as undeclared.

### Changed
- JSON-LD results embed a JSON-LD 1.1 context. `rdf:type` is `prov:Activity`, provenance links are IRIs, and `meta` and `checkout` are RDF JSON literals. `@version: 1.2` is not emitted: oxjsonld 0.2.6 rejects it. Historical journal lines are left as written.
- Hosted `graph_repository` accepts `full`. The default packet keeps 20 entities; `full: true` returns the complete result.
- A missing, stale, or mismatched FCA lattice includes a pinned `recovery` command. A current lattice sets `recovery` to null.

### Added
- Hosted `/.well-known/host-meta.json` links to the JSON Schema 2020-12 query-result document and the context document. URLs come from `LEIO_APPS_SDK_PUBLIC_URL`.
- `docs/linked-data-standards.md` records the RDF 1.2, SPARQL 1.2, JSON-LD, JSON Schema, and well-known targets, including the JSON-LD 1.2 parser gap.

## [2.6.4] — 2026-09-23

### Fixed
- Build Intel macOS release binaries on the supported `macos-15-intel` runner
  and Apple Silicon binaries on `macos-15`; smoke both executables before upload.
- Pin release builds to Rust 1.98.1 and the checked-in dependency lockfile.
  Include the Rust toolchain pin in portable plugin packages and installs.
- Preserve the portable `.leio-code/config.toml` in generated public exports
  while excluding local indexes and events.
- Align the plugin marketplace version with all first-party release manifests.

### Included
- Includes the 2.6.3 knowledge, retrieval, RDF 1.2, and MCP improvements below,
  plus export permission preservation and local scratch protection.

## [2.6.3] — 2026-09-12

### Added
- **Knowledge: a failed SPARQL call names the prefix that broke it.**
  `knowledge sparql` / `explain` / `exec` now triage a failed query against the
  formal graph's prefix bindings instead of reporting only a parse error: an
  unknown prefix is named with the nearest known binding, and declarations that
  are unused or that shadow the graph's own binding are flagged. Grounding stays
  separate from executability — the envelope keeps `grounded: false`, adds
  `unknown-prefix` / `shadowed-prefix` / `unused-prefix` warnings, and exposes
  `meta.prefix_triage` for machine readers.
- **MCP: bundled binary install and stdio/hosted surface parity.** The stdio
  package downloads the release binary into `mcp/vendor/` from a postinstall
  step (soft-fails offline, on an unsupported platform, or when the release is
  missing), and both transports prefer it right after `LEIO_CODE_BIN`.
  `apps-sdk/tool-name-map.js` is the single source of truth for the
  stdio→hosted remap; `apps-sdk/surface-parity.test.js` fails when either
  surface gains a tool that is neither remapped nor declared local-only or
  hosted-only, and `docs/MCP-SURFACE-GAP.md` lists both sets.
- **Retrieval: on-demand BGE-M3 reranking, IDF-weighted lexical scoring, and
  multi-endpoint encoders** (recovered from the public source line). `find`,
  `context` and the local node store rerank a bounded lexical + FCA shortlist
  with query-time BGE-M3 cosine: compatible stored vectors are the fast path,
  zero or incompatible candidates are embedded on demand and never persisted,
  and the envelope reports the semantic source (`none` / `precomputed` /
  `on_demand`). Encoders accept a direct TEI `/embed` endpoint or a
  LiteLLM/OpenAI-compatible base that receives `/v1/embeddings`. Lexical term
  bonuses are weighted by inverse document frequency so rare terms outrank
  substring floods, and code-graph proximity orders score ties on the row
  instead of rewriting scores. `scripts/evaluate_retrieval.py` reports rank
  quality beside the semantic source; both retrieval suites run in `make verify`.
- **RDF 1.2 support** across the knowledge stack. Oxigraph is upgraded from
  0.4 to 0.5.10 with the `rdf-12` feature, so formal.nq ingestion, dumping,
  and SPARQL now understand RDF 1.2: `<<(...)>>` triple terms
  (`rdf:reifies` reification), directional language literals
  (`"..."@he--rtl`, `rdf:dirLangString`), and SPARQL 1.2 triple-term
  patterns. The formal knowledge graph gains statement-level provenance:
  heading-alignment and functor-coherence triples are reified with
  `rdf:reifies` and annotated `prov:wasDerivedFrom` back to the source file
  / lattice artifact, queryable directly with
  `?r rdf:reifies <<( ?s ?p ?o )>> ; prov:wasDerivedFrom ?src`
  (`FormalStats.provenance` counts the pairs). SPARQL execution migrates to
  the oxigraph 0.5 `SparqlEvaluator` API via a `SparqlQueryExt` trait, the
  deprecated `model::Subject` alias is replaced by `NamedOrBlankNode`, and
  the toolchain pin follows current Rust `stable`. Spec research briefs
  (RDF 1.2 concepts/N-Triples/N-Quads/Turtle, JSON-LD 1.2 + JSON-LD-star,
  yaml-ld/cbor-ld/streaming/bp) are reflected in the design: the JSON-LD
  emitter stays exact 1.1 (directional literals map to `rdf:dirLangString`
  only when JSON-LD 1.2 lands), and yaml-ld/cbor-ld/streaming are watched
  not adopted.

### Added
- **Pure-Arrow knowledge bases (`kb`)**: fuse any repos/docs folders (git
  not required) into one queryable collection — Milvus-style scalar+vector
  array-of-structs in plain Arrow IPC, no server. New CLI family
  `leio-code kb add|remove|list|build|query|drop` and MCP tool
  `leio_code_kb`. Build chunks with the wiki article walk, content-hashes
  chunks (unchanged chunks keep embeddings across rebuilds), embeds new
  chunks via the configured OpenAI-compatible endpoint (`LEIO_CODE_EMBED_URL`),
  and degrades to lexical-only scoring when no endpoint is reachable —
  upgrading in place when one appears. Query is hybrid: lexical coverage +
  cosine over the `embedding` list column, top-k with source filters.
- **Live OpenRouter work-shape table** for the harness. New
  `leio-harness models refresh|show` fetches OpenRouter's public `/models`
  list (no API key), filters to text-only-output models with >= 100k context
  (skipping `:free`, `preview`, and zero-priced loss leaders), and ranks
  volume (cheapest), quality (priciest), and verifier (nearest median) into
  `~/.config/leio-harness/openrouter-models.json` — valid one week. Lane
  `workShape` resolution consults the cache first and falls back to the
  built-in 2026-08-17 snapshot; refresh is operator-invoked only and never
  blocks lane execution. First live refresh resolved mistral-nemo / glm-5 /
  o1-pro for volume / verifier / quality.
- **JSON Schema service descriptor** for the MCP surface:
  `schema/leio-code-mcp-service-descriptor.json` is generated from a live
  `tools/list` (`mcp/generate-descriptor.mjs`) — one document describing all
  16 tools as methods (`type`, `params`, `returns`) plus their full MCP
  `inputSchema`/`outputSchema` contracts. `mcp/service-descriptor.test.js`
  regenerates and fails on drift; `make verify` runs it.
- JSON-LD API Best Practices conformance note on the emitter (explicit
  `@id`/`@type`, node-object references, directional-value pass-through).
- **Dual-era initialize echo** for the stdio MCP server: when a host
  requests the `2026-07-28` protocol version in the handshake, the SDK 1.30
  downgrade to `2025-11-25` made strict 2026-era hosts close the connection
  immediately after initialize (observed as repeated
  "sibling did not complete the exchange" + close-after-initialize cycles on
  a Claude Desktop Cowork pool after an app auto-update). The server now
  echoes the requested `2026-07-28` back — this server implements that
  era's surface (`server/discover`, `resultType`, per-request `_meta`) —
  while `2025-11-25` clients are unaffected. `scripts/mcp-capture.sh` adds
  a stdio MITM wire-capture wrapper for protocol forensics.

## [2.6.2] — 2026-09-08

### Added
- Local static-site delivery stages content-addressed build artifacts, serves
  them over loopback HTTP, verifies the running revision and every file, and
  supports verified rollback. Deployment authorization binds the target,
  action, artifact revision, and transition generation. A real local fixture
  exercises build A, deploy A, build B, deploy B, and rollback A; PyLD validates
  the persisted JSON-LD documents. This adapter does not claim production
  deployment coverage.
- Native Rust engineering workflows in `leio-harness` persist plans, input
  revisions, approvals, execution progress, failures, and artifact hashes as
  JSON-LD. Revision history preserves approval evidence and binds approval
  digests to the run and input revision; uncertain execution outcomes require
  reconciliation before retry.
- Knowledge references for JSON-LD 1.1, the RDF 1.2 Primer, and RDF 1.2
  Concepts, with source provenance and specification maturity recorded.
- Regression coverage for supported language extensions through discovery,
  indexing, and graph extraction, including C# top-level calls and Razor code
  blocks. C# and Razor remain input languages; workflow implementation is Rust.

### Fixed
- File discovery now admits supported source extensions, including C# and
  Razor, so available parsers receive the files during repository indexing.
- C# generic invocations retain the method as the graph callee rather than
  incorrectly selecting its type argument.
- CSS selector line counting uses one pass instead of repeatedly scanning
  source prefixes, avoiding quadratic indexing work on large stylesheets.
- Release coherence checks cover the Harness and knowledge-core crate
  manifests and lock entries, and both npm lockfile version locations.
- First-party plugin and extension metadata now agrees with the 2.6.2 Rust,
  MCP, and Apps SDK packages.

## [2.6.1] — 2026-09-01

### Fixed
- The stdio MCP server no longer dies at startup when the `leio-code` binary
  cannot be resolved (scrubbed `HOME`/`PATH`, missing Cargo install, stale
  binary without `capabilities --catalog`). The kind catalog used to load via
  `execFileSync` at module scope: any resolution or spawn failure — including
  the `cargo run` fallback with no `cargo` on `PATH` (`spawnSync cargo
  ENOENT`) — killed the process before the transport started, which clients
  observe as an instant close on their `server/discover` / `initialize`
  probe ("Version negotiation failed: the connection closed during the
  server/discover probe" in shared-pool hosts). The catalog now loads
  lazily, gated behind the first `tools/list` / `tools/call`
  (`installLazyToolAccess` in `mcp-spec-2025-11-25.js`): tools register
  pre-connect with permissive string kind schemas, and once
  `capabilities --catalog` answers (bounded by a 30 s timeout,
  `LEIO_CODE_CATALOG_TIMEOUT_MS`) the six kind-bearing tools upgrade their
  input schemas to catalog enums in place via the SDK's registered-tool
  `update()`. A failed catalog keeps the permissive schemas, sets
  `kind_catalog_warning` on tool results, and appends the failure to
  `~/.leio-code/mcp-startup-errors.log` (new startup diagnostics log;
  `uncaughtException` / `unhandledRejection` / connect failures are logged
  there too). Net effect: every probe pattern a host uses — modern
  `server/discover` pre-initialize, legacy handshake, tools/list without
  initialize, probe-then-abort — is answered in ~100–200 ms regardless of
  binary state, and degraded environments serve free-form kinds validated by
  the CLI instead of a dead server.
- `scripts/launch-stdio-mcp.sh` passes `--ignore-workspace` to pnpm: with a
  `pnpm-workspace.yaml` above the checkout (e.g. a home-level workspace),
  pnpm walked up to the workspace root, reported "Already up to date", and
  left the plugin cache's `mcp/node_modules` empty — every launch died with
  `ERR_MODULE_NOT_FOUND: @modelcontextprotocol/sdk`.
- `find api-route` no longer loses to grep. Two independent defects: the
  query path only re-parsed Python route files, so every axum/Express route
  already sitting in `cross_language.routes` was invisible — indexed
  non-Python routes now feed `find`/`collect` candidates; and the FastAPI
  indexer extractor ignored `APIRouter(prefix=...)`, dropping empty-path
  decorators (`@router.post("")` is the collection route) and storing
  unprefixed parameterized paths. Hyphenated needles (`phone-lines`) also
  never matched because tokenization split both sides — multi-token needles
  now get a substring branch. Verified against the workspace that motivated
  the report: `find api-route webhooks/chatwoot` 0 → 2 hits (axum),
  `find api-route phone-lines` 0 → 10 hits (FastAPI, prefix-joined, with
  handler and auth metadata).

### Changed
- Cross-file axum nest resolution disambiguates generic callee names
  (`api::extract::routes` vs `api::config::routes`) by module path before
  falling back to unique bare-name declarations, follows `.merge(fn())`
  chains transitively (cycle-safe BFS) so routers merged inside a mounted
  router receive the prefix, and mounts root routes to the bare prefix
  (`/api/extract` instead of `/api/extract/`). Verified on the gateway:
  the extract family indexes as `/api/extract`, `/api/extract/rdf`, ...
- Cross-file axum nests mount at index build: `.nest("/prefix",
  module::router_fn())` resolves the callee against the indexed Rust
  symbols and prefixes every route from the declaring file, composing with
  inline nests (verified: `/ops_console/api/ingest/webhooks`). Files whose
  router is only merged inside the callee keep no prefix — a documented
  approximation pending a real call graph. `explain route` now surfaces
  handler and auth metadata on route declarations.
- Inline axum `.nest("/prefix", Router::new()...)` mounts resolve to their
  full path (recursively for nested nests): the ops-console ingest family
  indexes as `/api/ingest/*` instead of bare `/webhooks`, `/stats`. When a
  Rust file scopes its builder chain with an auth `route_layer`
  (`middleware::from_fn*` + jwt/auth), routes declared before the layer
  index as `protected (route_layer)` and after it as
  `public (post route_layer)`, surfaced in `find api-route` auth metadata
  (absent hint stays `unknown`; cross-file `.nest(module::routes())`
  mounts are a documented limitation).
- Indexed routes now carry their handler where the declaration names one:
  axum `.route("/x", post(handler))` and Express `app.get("/x", handler)`
  capture the handler into the RouteRecord (serde-defaulted, so older
  indexes stay loadable), and `find api-route` surfaces it in
  `handlers`/`handler` — the review's axum results no longer come back
  with empty handler metadata.
- Kind surfaces derive from the binary. `capabilities --catalog` prints
  the full static catalog (CLI value enums + the doctor registry + the
  `all` meta-kind), and both JS surfaces (stdio MCP, Apps SDK) build
  their zod kind schemas from it at startup instead of hand-maintained
  mirror arrays — the five-copy drift class is gone. The MCP and Apps SDK
  now also advertise the kinds the CLI already supported (binary/route
  explain, subprocess-caller/binary/route find, knowledge exec). The
  self-contract doctor and the capabilities contract test now assert
  derivation (no literal kind arrays may reappear).
- Context/envelope diet. Default `context` bundles are 56–60% smaller:
  zone items became `{kind, source_field, path, line}` references instead
  of second copies of the payload, per-file `symbols`/`env_vars`/
  `redis_keys` cap at 3 with `*_count` totals, envelope `evidence` keeps
  file/instruction/anchor items only, and the duplicated
  `agent_instructions`/`memory_banks` keys plus the full
  `workspace_capabilities` block stay behind `context --full`. `--json`
  output is now compact for every command. The MCP surface stopped
  embedding the raw stdout (a full re-serialized copy of the envelope)
  and the duplicated `envelope_meta` in successful results; stderr is
  capped to a 2 KB tail.

### Added
- Binary freshness self-check. `--version` now prints the exact source
  commit the binary was built from (`2.6.0 (19d1aa0c6a77, clean)`), baked by
  `build.rs`, and the `self-contract` doctor compares that commit against the
  checkout HEAD — an installed binary serving an older surface warns with the
  remediation `leio-code update`. Dev builds running from inside the checkout
  never warn (drift mid-edit is the normal developer state).
- `leio-code update`: one-command install refresh. Locates the checkout
  (`LEIO_CODE_ROOT` or the compile-time source path), refuses a dirty tree,
  fast-forwards `main`, rebuilds, reinstalls `leio-code` + `leio-harness` into
  `DEST_DIR` (default `~/.cargo/bin`), and refreshes the Codex / Claude Code
  plugin caches through their own CLIs (`--no-plugins` skips; `--force`
  rebuilds even when current).

### Removed
- The entire Milvus integration. `src/milvus/` (REST client, Flight sync,
  adaptive/hybrid retrieval, KB search), the `milvus` CLI family,
  `explain milvus`, the `milvus-collection-drift` / `milvus-reachability` /
  `knowledge-bootstrap` doctors, the pymilvus ingest/sync/eval scripts, the
  tenant-scoped collection env plumbing, and every docs/skills/mirror
  reference are gone. The local node store is Arrow-only:
  `export arrow-nodes` writes `.leio-code/exports/arrow-nodes-v1/nodes.arrow`
  (formerly `milvus-nodes`), and `find` keeps its lexical + FCA + optional
  cosine ranking over that file with no server. `knowledge` answers from the
  local compiled wiki only; the MCP `leio_code_milvus` and
  `leio_code_kb_bootstrap` tools were removed and `search_repository_memory`
  now runs read-only `leio-code find symbol`.
- Vendored crates removed. `vendor/fca-fast-core` and the client
  path dependency are deleted; leio-code no longer vendors or path-depends on
  any external-workspace crate. FCA concept-lattice induction now runs in the
  pre-built `fca_fast` parser wheel (PyO3, committed for macos-arm64 and
  manylinux aarch64/x86_64 under `artifacts/wheels/`, invoked hermetically via
  `uv run --no-project`; override with `LEIO_FCA_WHEEL` /
  `LEIO_FCA_FIND_LINKS`). Membership derivation and single-premise implication
  mining moved into `src/fca.rs` as leio-code code; `export formal-context`
  skips the optional lattice artifacts with a warning when no wheel resolves,
  and nav keeps its index + Arrow fallbacks.

### Fixed
- `skill-contract` no longer warns on non-skills repositories: a repo with
  neither `skills/registry.toml` nor tracked `SKILL.md` manifests now
  deactivates the doctor cleanly (info, never a `--strict` failure), instead
  of emitting an unsilenceable `registry-missing-or-unreadable` warning.
  Repos that do track skill manifests without a registry still get the
  finding.
- Local Apps SDK HTTP (`start-local.sh` on `:8181`) now indexes this
  checkout instead of the parent of `leio-code/` (`apps-sdk/../..` was
  `~/projects`, so `inspect_repository_status` with no args walked every
  sibling tree and died on binary files). Loopback binds accept `repo_root`
  without `LEIO_APPS_SDK_ALLOW_SERVER_REPO_ROOT`; hosted non-loopback still
  rejects it. An unmarked `LEIO_CODE_REPO_ROOT` (no `.git` / `Cargo.toml` /
  `package.json`) falls back to the leio-code tree next to `server.js`.
- `nav goto` no longer hangs when `lattice.json` is missing. Nav loads the
  lattice opportunistically (`try_load_lattice`) and falls back to index +
  Arrow hits, so symbol/file navigation works on any repo; lattice verbs
  (`parent` / `child` / `peer` / `align`) and `export formal-context` fail
  fast with an actionable error instead of running unbounded FCA concept
  enumeration (one workspace context is 36,505 objects / 287,170
  incidences — full Ganter next-closure never finishes there).
- CLI lookups no longer reindex on almost every invocation: the
  `LEIO_INDEX_TTL_SECS` default is 300s (was 5s), so a typical `find` on the
  that workspace went from ~1.2s (full reindex) to ~130ms (search only).
- Claude/Grok plugin stdio no longer depends on the host cwd. Plugin
  `mcpServers` launches `${CLAUDE_PLUGIN_ROOT}/scripts/launch-stdio-mcp.sh`
  instead of pointing at the project-relative `.mcp.json`, so initialize
  works when the host spawns off the plugin root (the previous relative
  path died with a broken pipe). `self-contract` now checks that map.

### Changed
- On-demand lattice induction is bounded by
  `LEIO_LATTICE_MAX_ON_DEMAND_OBJECTS` (default 5000) and
  `LEIO_LATTICE_MAX_ON_DEMAND_PAIRS` (default 100000). Oversized contexts
  return instructions to build the lattice explicitly (`leio-code export
  formal-context` on a tractable repo) or use the bounded structural route
  (`leio-code export milvus-nodes`).
- MCP surfaces are **dual-era**: **2026-07-28** plus **2025-11-25**
  handshake (`docs/MCP-SPEC-2025-11-25.md`). `server/discover` answers
  before initialize; results carry `resultType: complete` and
  `io.modelcontextprotocol/serverInfo`; `tools/list` includes `ttlMs` /
  `cacheScope`. Legacy hosts keep using `initialize`. Tasks stay
  forbidden. The TypeScript SDK (1.30) is still handshake-based.

## [2.6.0] — 2026-08-13

### Added
- Formal knowledge graph: `knowledge compile` writes `formal.nq` (repo RDF
  + induced OWL + wiki citations; RDF-star → `rdf:Statement`). `knowledge
  explain` answers only through SPARQL or refuses. `knowledge sparql` runs
  a raw query. `nav explain` uses the same proof from the cursor. Identity
  SPARQL (label/heading/IRI) outranks loose facts; ambiguous subjects are
  refused. Prefixes `rdf`/`rdfs`/`owl`/`leio` and discovered `:` are
  injected. Stale `formal.nq` rebuilds when sources are newer. Scoped
  explain prefers `leio:cites` from the current heading. Provenance lists
  `leio:statedIn`. `nav` pins `current_iri`. `knowledge status` reports
  `meta.formal` (triples, prefixes, freshness).
- Concurrent agents: atomic sidecar writes and `.leio-code/*.lock` around
  index / wiki / formal / lattice rebuilds. Nav sessions isolate on
  `LEIO_SESSION` / `--session` (`.leio-code/sessions/nav-<id>.json`).
  Monorepo walks skip `.leio-code`, cap at `LEIO_MAX_INDEX_FILES`, and
  list Cargo/pnpm/npm `workspace_members` on `status`.
- JSON-LD PROV events: every command appends `.leio-code/events/events.ndjson`
  with absolute `fullPath`, `file://` `@id`, and `prov:used`. Checkout
  identity (`repoId`, origin, worktree, branch, HEAD, git common dir)
  keeps multi-repo / multi-worktree / multi-branch journals joinable.
  `LEIO_EVENTS_DIR` collects `{repoId}/{worktreeHash}-{branch}.ndjson`.
- Claude/Codex plugin: SessionStart hook, `scripts/launch-stdio-mcp.sh`
  (pnpm, npm ci fallback), `.claude-plugin/marketplace.json`, doctor
  agent reads live `capabilities`.

## [2.5.0] — 2026-08-13

### Added
- Wiki heading stacks are a category (`Child --subClassOf--> Parent` in one
  file). `lattice.json` v3 stores that category, the `section:path#line` →
  primary-concept alignment, and a real functor witness
  (`wiki_heading_to_lattice`). Heading-stack attributes (`heading:Root`,
  `heading:Child`, …) make nested sections more specific in the lattice.
  `nav goto` sits on a heading (`section:…`, `path#line`, or `Root > Child`);
  `nav related` walks heading parent/child/peer plus lattice family;
  `nav align` reports both identity and heading functors.
- Lattice `nav parent`/`child` keep only strictly more-general / more-specific
  cover neighbors (intent/extent). Wiki sections join the formal context as
  `section:path#line` objects.
- Concept lattice as a category: `export formal-context` writes `lattice.json`
  (cover morphisms = `subClassOf`) and `induced.ttl` (OWL TBox). Identity
  alignment is checked as a functor (fast-align coherence). `nav parent|child|peer|align`
  walks those morphisms and persists `current_concept` on the nav session.
- Local knowledge wiki: `leio-code knowledge compile` writes
  `.leio-code/exports/knowledge-v1/`. `knowledge adaptive|text|status`
  read that store first (Milvus only if it is empty or explicitly forced).
  Ranking is IDF-weighted with phrase/title boosts, YAML titles, match
  snippets, changelog/license/fixture skips, and a header identity so
  the store rebuilds when sources change. v4 stores heading sections
  plus a packed inverted index; search is BM25 on posting candidates,
  collapses sibling sections, and optionally reranks with BGE-M3 when
  `LEIO_CODE_EMBED_URL` is set. Unchanged files are reused.
- Remote BGE-M3 encoder: `[embed] url` / `LEIO_CODE_EMBED_URL` posts to
  OpenAI `/v1/embeddings` (TEI on Proxmox GPU). Fallback remains
  `/v2/embed`.
- Local Arrow adaptive/find ranks with query-time BGE-M3 cosine against
  `semantic_vec` / `code_vec` when the encoder is configured.
- Stateful node navigation: `leio-code nav` / MCP `leio_code_nav`
  (here/goto/select/callers/callees/neighbors/related/back/forward/reset)
  persists `.leio-code/nav-session.json`.

## [2.4.0] — 2026-08-13

### Added
- Local Arrow adaptive search: `milvus adaptive` / multi-word `find` /
  `context` read `.leio-code/exports/milvus-nodes-v1/nodes.arrow` first
  (FCA tags + text). No Milvus process.
- `fca_ready` is local first: Arrow `nodes.arrow` / formal-context export.
  Milvus is an optional ANN/KB sink, not the FCA store.
- `[rdf] namespace` in `.leio-code/config.toml` (env `LEIO_CODE_RDF_NAMESPACE`
  still wins). Default vocabulary is unchanged.
- `leio-code audit` extras now run `graph dead-code` instead of skipping it.
- stdio MCP: `leio_code_milvus`, `leio_code_init`, `leio_code_verify`,
  `leio_code_watch` (start/stop/status). `leio_code_export` accepts
  `format` / `object_kind` / `out`. `leio_code_graph` needle is optional for
  `dead-code`.
- Homebrew formula at `dist/homebrew/leio-code.rb`. Binary release matrix
  includes macOS x86_64.
- Retrieval micro-benchmark: `scripts/benchmark_retrieval.py` and
  `docs/BENCHMARKS.md`.

### Fixed
- Linux `watch` story documented against notify 8 (inotify is a target dep,
  not a missing feature).
- `c4gym_evo_integration` tree-sitter helpers now name lifetimes so rustc
  1.97 accepts the crate.

### Removed
- Milvus Lite (`milvus serve|stop|provision`, `[milvus] mode = "lite"`,
  `scripts/milvus_lite_gateway.py`). Local store is Arrow `nodes.arrow`.

## [2.3.0] — 2026-07-12

### Added
- LEIO-native Codex orchestration with five explicit model/effort/sandbox roles
  and bounded lifecycle hooks.
- Generic `codex-orchestration` and `leio-release-coherence` doctors across
  CLI, capabilities, MCP, Apps SDK, audits, and registry-derived exports.
- Apps SDK: `guide_repository_tools`, `audit_repository_rollup`; Carlos Motta
  tool registers only when `LEIO_VIGOROS_MCP_URL` is set.
- stdio MCP: `leio_code_audit` composite; shared `mcp/guide.js`.
- Docs: `docs/RELEASE-CHECKLIST.md`; POSITIONING/README honesty for generic
  repos + install path (`make leio-code-install-global`).

### Fixed
- First-party LEIO release identity now advances coherently instead of
  remaining at `2.2.0` after the post-release doctor, Flight, knowledge, and
  routing work.
- Apps SDK graph remap and release-surface guidance previously accumulated
  under Unreleased. `leio_code_graph` now maps to `graph_repository` (real
  `leio-code graph`), not `search_repository` / find.

## [2.2.0] — 2026-07-01

### Fixed
- **Main CI health gate** — `pdf-studio-env-coherence` accepts `.env.example` and
  Dockerfile defaults when gitignored `.env` is absent; tessellation FFI contract
  needles restored; `llm-provider-egress` allowlists Plusoft doctor fixtures;
  Sara OpenAI runtime regression test added; `owl_fast` wheel indexed in
  `artifacts/manifest.json`.

## [2.1.0] — 2026-06-10

### Added
- **Generic doctor pack** — the doctor system now delivers value on any repo,
  not just one large workspace:
  - `env-contract` (generic profile): flags env vars read in code but declared
    nowhere in the repo (.env* files, profiles, secret sets, k8s ConfigMaps,
    inline declarations). Inactive when the repo has zero declaration sources;
    `[doctors.env_contract] allow` supports exact and `*`-suffix exemptions.
  - `import-boundary` (all profiles): ArchUnit-style, cross-language import
    boundaries declared as `[[doctors.import_boundary.rules]]`
    (`name` / `from_prefix` / `deny_prefixes`). No-ops with zero rules.
  - `orphan-files` is now registered for the generic profile with
    config-driven surfaces (`[doctors.orphan_files] surfaces`); workspace-profile
    defaults unchanged.
  - `redis-key-hygiene` and `rust-toolchain-pin-coherence` promoted to the
    generic profile (both no-op cleanly when their inputs are absent).
- **`leio-code init`** — one-command onboarding: scaffolds a commented
  `.leio-code/config.toml` (idempotent; `--force` rewrites), builds the index,
  and prints detected facets, capabilities, next-step commands, and an MCP
  wiring hint. Supports `--json`.
- **tsconfig-based TS import aliases** — `compilerOptions.paths` + `baseUrl`
  (JSONC-tolerant, one level of `extends`) now drive TypeScript import
  resolution in the code graph; the legacy hardcoded workspace aliases remain
  only as a fallback when tsconfig produces no candidates.
- `LEIO_CODE_RDF_NAMESPACE` overrides the RDF namespace used by the code-graph
  export (default unchanged).
- Shared JSONC parsing module (`src/jsonc.rs`) extracted from
  `typescript-config-hygiene`.
- **Milvus Lite mode** — single-bundle local vector backend: `[milvus]
  mode = "lite"` plus `leio-code milvus serve|stop|provision`. The embedded
  `scripts/milvus_lite_gateway.py` supervises a `milvus-lite` server and a
  REST v2 shim for the six endpoints the Rust client uses (client
  unchanged); all state lives under `.leio-code/milvus/`. Trace /
  binary-vector search remains standalone-only. See
  `docs/milvus-lite-mode.md`.
- `docs/POSITIONING.md`: market positioning, ICPs, killer use cases, feature
  matrix, SOTA scorecard, prioritized backlog.
- README: Install & Quick Start and Local persistence & privacy sections.

### Fixed
- `mcp/index.js` / `apps-sdk/server.js` doctor lists were missing
  `assurant-seed-wiring` (drift introduced by PR #299), breaking the
  JS/Rust doctor-surface parity test.

## [2.0.0] — 2026-06-08

Crate + plugin release as packaged under `releases/leio-code-plugin-v2.0.0.*`.
Highlights since 1.1.0: context bundles with ordered agent workflow zones,
cross-language route/binary queries, doctor `--explain`, SARIF output,
knowledge-base surfaces, watch mode, Codex/Gemini/Apps SDK packaging.

## [1.1.0] — 2026-05-01

First packaged plugin release (`releases/leio-code-plugin-v1.1.0.*`).

# Technical Debt Register — LEIO Code

Point-in-time register of consciously accepted (`Deliberate / Prudent`) and discovered (`Inadvertent`) debt using Martin Fowler's Quadrant. `Deliberate / Reckless` debt is rejected. Every new `TODO(TD-NNN)` in code MUST map here.

## Active Entries (`TD-001`–`TD-010`)

### `TD-001` — Broken Relative Link in ICSE Paper (`papers/leio-code-icse/PAPER.md`)
- **Status:** `Closed` (`2026-12-14` — updated `../../src/graph.rs` to `../../src/code_graph.rs`; `check_doc_links.py` now exits `0`)
- **Date / Ref:** `2026-12-13` · Commit `901b549`
- **Fowler Quadrant:** `Inadvertent / Prudent`
- **Rationale:** `python3 scripts/check_doc_links.py --leio-root . --workspace-root .` failed on `papers/leio-code-icse/PAPER.md` linking `../../src/graph.rs` (actual modules are `src/code_graph.rs` / `src/graph_query.rs`).
- **Affected Files:** `papers/leio-code-icse/PAPER.md`
- **Ongoing Cost:** Resolved — doc-link checker passes cleanly and is now gated in CI.
- **Repayment Trigger:** Next doc/paper hygiene pass (`M2`).
- **Owner / Target Milestone:** `@josaum` · Milestone `M2`

### `TD-002` — Stale MCP Tool Count ("18" vs Actual 19) in Docs
- **Status:** `Closed` (`2026-12-14` — updated `README.md` and `docs/PUBLIC-SOURCE.md` to `19-tool` matching `schema/leio-code-mcp-service-descriptor.json`)
- **Date / Ref:** `2026-12-13` · Commit `901b549`
- **Fowler Quadrant:** `Inadvertent / Prudent`
- **Rationale:** `README.md:12` and `docs/PUBLIC-SOURCE.md:29` still advertised `"18-tool stdio MCP"`, while `schema/leio-code-mcp-service-descriptor.json` and `docs/MCP-SURFACE-GAP.md` expose 19 stdio tools (after adding `leio_code_task`).
- **Affected Files:** `README.md`, `docs/PUBLIC-SOURCE.md`
- **Ongoing Cost:** Resolved.
- **Repayment Trigger:** Next release (`v2.7.4` / `M2`).
- **Owner / Target Milestone:** `@josaum` · Milestone `M2`

### `TD-003` — Missing `public/README.md` Referenced by `Cargo.toml:13`
- **Status:** `Open`
- **Date / Ref:** `2026-12-13` · Commit `901b549`
- **Fowler Quadrant:** `Inadvertent / Prudent`
- **Rationale:** `Cargo.toml:13` specifies `readme = "public/README.md"` from the upstream private-export layout, whereas this public repository places `README.md` at root.
- **Affected Files:** `Cargo.toml`
- **Ongoing Cost:** `cargo package` / crates.io packaging warns or fails without `public/README.md`.
- **Repayment Trigger:** Next upstream export / crates.io release (`M2`).
- **Owner / Target Milestone:** `@josaum` · Milestone `M2`

### `TD-004` — Unpinned Major-Only Rust Builder in Root `Dockerfile`
- **Status:** `Open`
- **Date / Ref:** `2026-12-13` · Commit `901b549`
- **Fowler Quadrant:** `Deliberate / Prudent`
- **Rationale:** Root `Dockerfile:1` uses `FROM lukemathwalker/cargo-chef:latest-rust-1 AS chef` instead of pinning `1.98` like `rust-toolchain.toml` (`1.98.1`) and `apps-sdk/Dockerfile:3` (`FROM rust:1.98-bookworm`), and line 36 installs `uv` via `curl ... | sh || true`.
- **Affected Files:** `Dockerfile`
- **Ongoing Cost:** Docker builds can silently drift ahead of pinned `1.98.1`.
- **Repayment Trigger:** Pin builder image to `1.98` (`M2`).
- **Owner / Target Milestone:** `@josaum` · Milestone `M2`

### `TD-005` — Stale Private/Legacy Paths in Repo-Local Agent Docs & Scripts
- **Status:** `Open`
- **Date / Ref:** `2026-12-13` · Commit `901b549`
- **Fowler Quadrant:** `Inadvertent / Prudent`
- **Rationale:** `.agents/skills/run-leio-code/SKILL.md:47` invokes `.Codex/skills/run-leio-code/smoke.sh .` (actual path `.agents/skills/run-leio-code/smoke.sh`); `crates/leio-harness/AGENTS.md:3-17` references private host paths (`~/projects/leio-code`, `~/.hermes/SHIP.md`); `scripts/check_doc_links.py:19` retains `_WS_PREFIX = Path("/Users/josaum/projects/example-workspace")`.
- **Affected Files:** `.agents/skills/run-leio-code/SKILL.md`, `crates/leio-harness/AGENTS.md`, `scripts/check_doc_links.py`
- **Ongoing Cost:** Confusing smoke invocation on case-sensitive Linux filesystems and stale host paths.
- **Repayment Trigger:** Next upstream export sync (`M2`).
- **Owner / Target Milestone:** `@josaum` · Milestone `M2`

### `TD-006` — `CHANGELOG.md` Historical Ordering & Format Drift
- **Status:** `Open`
- **Date / Ref:** `2026-12-13` · Commit `901b549`
- **Fowler Quadrant:** `Inadvertent / Prudent`
- **Rationale:** Historical entries use em-dashes (`—`) rather than Keep a Changelog hyphens (`-`), and `## [2.6.5] — 2026-09-23` appears above `## [2.6.6] — 2026-10-26` (`CHANGELOG.md:63,92`).
- **Affected Files:** `CHANGELOG.md`
- **Ongoing Cost:** Minor chronological confusion when reading `v2.6.x` history.
- **Repayment Trigger:** Next release cleanup (`M2`).
- **Owner / Target Milestone:** `@josaum` · Milestone `M2`

### `TD-007` — Missing JS, Python & Doc-Link Gates in `.github/workflows/ci.yml`
- **Status:** `Closed` (`2026-12-14` — added `contracts-and-docs` CI job running `check_doc_links.py`, `validate_swe_os.py --strict`, Python routing/distribution tests, `apps-sdk` tests, and stdio `mcp` tests)
- **Date / Ref:** `2026-12-13` · Commit `901b549`
- **Fowler Quadrant:** `Deliberate / Prudent`
- **Rationale:** `.github/workflows/ci.yml` previously ran only Rust `fmt`, `clippy`, `cargo test`, and `leio-harness` coverage — omitting `npm test --prefix mcp`, `npm test --prefix apps-sdk`, Python routing tests, and `scripts/check_doc_links.py` (which allowed `TD-001` to slip past CI).
- **Affected Files:** `.github/workflows/ci.yml`
- **Ongoing Cost:** Resolved — JS, Python routing, SWE OS, and doc-link gates now execute on every PR.
- **Repayment Trigger:** Expand `ci.yml` with Node/Python/doc-link jobs (`M2`).
- **Owner / Target Milestone:** `@josaum` · Milestone `M2`

### `TD-008` — JSON-LD 1.2 Parser Blocker (`oxjsonld 0.2.6`)
- **Status:** `Open`
- **Date / Ref:** `2026-12-13` · Commit `901b549`
- **Fowler Quadrant:** `Deliberate / Prudent`
- **Rationale:** `oxjsonld 0.2.6` rejects `@version: 1.2`, keeping `src/jsonld.rs` in JSON-LD 1.1 compatibility mode (`docs/linked-data-standards.md:10`).
- **Affected Files:** `src/jsonld.rs`, `mcp/contracts/context.jsonld`, `Cargo.toml`
- **Ongoing Cost:** Cannot emit RDF 1.2 JSON-LD `@version: 1.2` native syntax yet.
- **Repayment Trigger:** Upstream `oxjsonld` / `oxigraph` release supporting JSON-LD 1.2 (`M3`).
- **Owner / Target Milestone:** `@josaum` · Milestone `M3`

### `TD-009` — Sounio Call Edges the Code Graph Leaves Out
- **Status:** `Open`
- **Date / Ref:** `2026-12-22` · Sounio language support (`src/sounio.rs`)
- **Fowler Quadrant:** `Deliberate / Prudent`
- **Rationale:** A Sounio `calls` edge is written only when the source decides it. Six shapes the compiler resolves are left unresolved instead of guessed: a method call on a value whose type is not written at its binding (`let x = make()`, a pattern variable, a call chain, `self.field.m()`); a bare `extern fn` without `pub` reached through a named import; `perform GPU.launch(..)(..)`, where the grammar ends the `perform` at the first call; a call that no import of its file decides, in a file other files import, when more than one file declares the function (the program calls the one it loaded first, which depends on where the program starts); `q::f()` when no import is called `q`; and `Declaration(Class(X))` ontology axioms, which produce no symbol. Five more follow defects of the shipped compiler, whose lowering and type checker disagree, and can be dropped when it is fixed: a name bound by a `match` arm, an `if let` or a `for` hides an outer variable or function of that name until the enclosing block ends (the lowering binds it with no scope of its own; a call through it crashes); a parameter typed `Self`, a typed closure or handler parameter and a refinement type are not used to find a method when the program has a function of the method's name; a `let` of a number narrower than `i64` or `f64` runs the wider type's method; `(&x).m()` and `G.m()` on a module-level number call a function `m`; and a function declared under a name the lowering answers itself (`meet`, `meet_birge`, `en_of`, `birge_of`, `neff_of`, `covariance_of`, `f128_from_limbs`, `f128_to_lo`, `f128_to_hi`, `Some`, three-argument `str_slice`) is accepted and never called. Four edges can be wrong. Imports resolve among indexed files only, so a module file that is ignored or over the size limit, and that the compiler would find first, is not seen, and the import goes to the next candidate. A method call on a `Self`-typed, closure or refinement-typed parameter keeps its edge when no function has the method's name, though the compiled program traps there. Two structs of the same name and layout in different modules each keep their own methods in the graph, where the compiled program runs the first loaded one's for both. And a public function named `Type_method` takes the symbol of the method `Type::method` in the compiled program. Two parses differ in shape. After `return`, `break` or a closure body that is a block-like expression, an operator on the next line is taken into that expression, where the compiler applies it to the whole `return`; no call is lost. And the scanner looks past at most 32 adjacent block comments for the token a newline stands before, so with more of them between a statement and a `(` on the next line the parenthesis is read as a call.
- **Affected Files:** `src/sounio.rs`, `crates/tree-sitter-sounio/grammar.js`
- **Ongoing Cost:** Callers and impact queries under-report method calls in Sounio code; the edges that are reported are not affected.
- **Repayment Trigger:** Field and return types in the receiver lookup (needs the declared types of struct fields and function results in `CallScopes`).
- **Owner / Target Milestone:** `@josaum` · Milestone `M3`

### `TD-010` — Callee Text Grows with the Square of a Call Chain
- **Status:** `Open`
- **Date / Ref:** `2026-12-22` · Review of the Sounio language support (`src/code_graph.rs`)
- **Fowler Quadrant:** `Inadvertent / Prudent`
- **Rationale:** `call_from_node` stores the whole source text of every callee, so a chain `a.f().f()…` of N calls stores about N²/2 bytes: 40 KB of JavaScript (10,000 calls) peaks at 1.25 GB and writes a 200 MB `parsed-files.json`; 80 KB needs 4.2 GB. `reference_name` has a cost of the same shape for `f()()()` (4,000 calls take 6.4 s). Both are as old as the call records; the previous release overflowed the stack on such a file before reaching them, and the walker's own stack now lets it run. Cutting the stored text needs a marker the Sounio resolver treats as unresolved (a bare tail can read as another callee), a different callsite identity for cut callees, and a bump of both graph versions.
- **Affected Files:** `src/code_graph.rs`
- **Ongoing Cost:** One generated or minified file with a very long call chain can exhaust memory during `export code-graph`. In the Sounio repository (13,950 files) the worst file stores 7.6 times its size in callee text.
- **Repayment Trigger:** The first export that runs out of memory on real code, or the next change to the stored call record.
- **Owner / Target Milestone:** `@josaum` · Milestone `M3`

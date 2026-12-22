# LEIO Code — Engineering OS & Repository Guidelines

Canonical engineering index and always-on Antigravity rules for `josaum/leio-code` (`v2.8.0`, dual `MIT OR Apache-2.0`, Rust `1.98.1`, Edition `2024`).

For LEIO Code tool routing and session discipline, follow [`skills/leio-code/SKILL.md`](skills/leio-code/SKILL.md) (the sole routing contract; see also [`GEMINI.md`](GEMINI.md) and [`docs/AGENT-ROUTING.md`](docs/AGENT-ROUTING.md)).

## Project Identity (SSoT: `docs/engineering/CHARTER.md`)

- **Title:** `LEIO Code` — Local Code Graph, Persistent Navigation & JSON-LD Evidence MCP
- **Vision:** Give coding agents a deterministic, bounded map of local repositories through an indexed Rust code graph, stateful navigation sessions, executable repository doctors, anchored-or-refuse Oxigraph SPARQL knowledge, Arrow Flight `SemanticBus` multi-agent harness, and offline JSON-LD 1.1 + W3C PROV provenance.
- **Non-Goals:** Never expose local filesystem/git/harness execution tools on the hosted Apps SDK surface; never persist conversation transcript text into `.leio-code/` or event logs; never emit `meta.grounded = true` without Oxigraph SPARQL bindings; never float `rust-toolchain.toml` to `stable`.
- **Attribution:** Solo-led (`Dionisio Chiuratto Agourakis`, `@josaum` + AI `Co-Authored-By:` provenance; scaling triggers in `docs/engineering/CHARTER.md`). Note [`docs/PUBLIC-SOURCE.md`](docs/PUBLIC-SOURCE.md) regarding public-export provenance.

## Hard Invariants (Registry: `docs/engineering/INVARIANTS.md`, `INV-001`–`INV-012`)

- **`INV-001` (Single Agent Routing Home):** `skills/leio-code/SKILL.md` is the sole LEIO tool-routing contract (`tests/test_agent_routing_home.py`, `tests/test_instruction_distribution.py`).
- **`INV-002` & `INV-003` (Toolchain Pin & Manifest Coherence):** `rust-toolchain.toml` pins exact `1.98.1` (`rust-toolchain-pin-coherence` doctor); all 17 first-party version surfaces + `CHANGELOG.md` match `2.8.0` (`self-contract` & `leio-release-coherence` doctors).
- **`INV-004` (Tracked Skill Contract):** Every git-tracked `SKILL.md` (including `.agents/skills/*/SKILL.md`) must be registered in `skills/registry.toml`, ship a quoted `agents/openai.yaml` mentioning `$<name>`, stay `< 500` lines, and resolve tracked links (`skill-contract` doctor).
- **`INV-005` & `INV-006` (Anchored Knowledge & Local/Hosted Boundary):** `leio-knowledge-core` sets `meta.grounded = true` strictly on non-empty Oxigraph SPARQL bindings (otherwise refuses with `confidence = 0`); hosted Apps SDK exposes only the 9 read-only remapped surfaces + hosted tools (`apps-sdk/surface-parity.test.js`); `conversation` never writes transcripts.
- **`INV-007` & `INV-008` (Read-Only Checkouts & Harness Bus/SHM):** Honor `LEIO_INDEX_PATH` / `--index-path` and `LEIO_CODE_BIN`; Arrow Flight `SemanticBus` enforces `1..=4096` rows, `<= 2 MiB`/publish, `<= 128 MiB` cap, atomic snapshots, `0700`/`0600` paths; SHM ABI v2 and integration gates fail closed with `SIGReg` isotropy + SHA-256 digests.
- **`INV-009` & `INV-010` (CI Coverage & Offline JSON-LD 1.1):** Zero warnings on `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `cargo llvm-cov -p leio-harness --locked --fail-under-lines 87`; JSON-LD emits offline `@version: 1.1` (`context.jsonld`) + W3C PROV (`oxjsonld`-compatible).
- **`INV-011` & `INV-012` (Workspace Hygiene & Ecosystem Contracts):** `.agents/teamwork/` stays gitignored, `validate_swe_os.py --strict` exits `0`, zero broken doc links (`scripts/check_doc_links.py`), every new `TODO`/`FIXME`/`HACK` cites `TD-NNN`, and cross-repo MCP/Arrow/JSON-LD contracts (`ADR-0001`) stay stable.

## Verified Commands

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo llvm-cov -p leio-harness --locked --summary-only --fail-under-lines 87
make verify
npm run check --prefix mcp && npm test --prefix mcp
npm run check --prefix apps-sdk && npm test --prefix apps-sdk
python3 -m unittest discover -s tests
python3 scripts/check_doc_links.py --leio-root . --workspace-root .
python3 .agents/scripts/validate_swe_os.py --strict
```

## Directory Map

- `src/` — `leio-code` Rust CLI/lib (indexer, code graph, FCA lattice, knowledge/ontology, JSON-LD, Arrow IPC, doctors, nav, watcher).
- `crates/leio-harness/` & `crates/leio-knowledge-core/` — Arrow Flight `SemanticBus` + SHM ABI v2 + `EmbeddingGEPA`/`SIGReg` harness, and embeddable Oxigraph `0.5.10` formal knowledge core.
- `crates/tree-sitter-sounio/` — Sounio (`.sio`) grammar. Edit `grammar.js` and `src/scanner.c`; `src/parser.c` is generated (see its `README.md`).
- `mcp/` & `apps-sdk/` — 19-tool local stdio MCP server and hosted Streamable HTTP Apps SDK adapter.
- `skills/`, `agents/`, `hooks/`, `packaging/`, `tools/leio-self-doctors/` — Plugin routing skills, doctor subagents, SessionStart hook, multi-host packaging, and repo-local native doctors.
- `docs/{engineering,adr,research}/`, `papers/`, `benchmarks/`, `.agents/` — Living Engineering OS governance, ICSE/ICLR manuscripts, evaluation suites, scoped rules, hooks, and validator.

## Ecosystem Integration (ADR-0001)

- **Feeds `josaum/atlas-brain`:** Read-only engineering evidence via `atlas-brain/app/atlas_brain/{leio_bridge,leio_mcp_client}.py` and `.codex/config.toml` (`scripts/launch-stdio-mcp.sh`), entering Atlas strictly as **Standard data**.
- **Maps `josaum/jcube` & `josaum/leanbc`:** `src/code_graph.rs` resolves `event_jepa_cube` imports (`jcube/event_jepa_cube`); `packaging/register-mcp.js` registers into Antigravity `mcp_config.json`; `leanbc` and `atlas-brain` isolate `.leio-code/` locally.

## Progressive Disclosure Index

- **Rules (`.agents/rules/`):** `invariants-and-architecture.md`, `rust-and-mcp-standards.md`, `testing-and-doctors.md`, `git-and-evolution.md`, `problem-solving-and-research.md`, `self-critic-and-debt.md`, `docs-and-changelog.md`.
- **Skills:** Repo-local tracked skills in `skills/` and `.agents/skills/{run-leio-code,run-leio-bench}` (registered in `skills/registry.toml`); SWE OS skills consumed globally via `antigravity-swe-os` (`Y-001`).
- **Subagents (`.agents/agents/`):** `self-critic.md`, `research-synthesizer.md` (read-only).

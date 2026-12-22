# Project Charter — LEIO Code

**Status:** Active (Living Single Source of Truth)
**Snapshot Anchor:** `2026-12-13` · Package `v2.7.3` · Git `HEAD` `901b549`
**Governance Meta-ADR:** [ADR-0000: Adopt MADR 4.0.0 & 3-Tier Antigravity SWE OS](../adr/0000-use-madr-and-engineering-os.md)
**Ecosystem ADR:** [ADR-0001: Four-Repo Ecosystem Integration (`jcube`, `atlas-brain`, `leio-code`, `leanbc`)](../adr/0001-ecosystem-integration-jcube-atlas-leio-leanbc.md)

---

## 1. Canonical Project Identity

- **Title:** `LEIO Code` — Local Code Graph, Navigation & JSON-LD Evidence MCP
- **Repository:** [`https://github.com/josaum/leio-code`](https://github.com/josaum/leio-code) *(public export; see [`docs/PUBLIC-SOURCE.md`](../PUBLIC-SOURCE.md))*
- **Version / Toolchain / License:** `2.7.3` · Rust `1.98.1` (Edition `2024`) · Node `>=22.0.0` · Dual `MIT OR Apache-2.0`
- **North-Star Vision:** Give coding agents a fast, deterministic, bounded map of local repositories via an indexed Rust code graph, stateful navigation sessions, executable doctors, anchored-or-refuse Oxigraph SPARQL knowledge, Arrow Flight `SemanticBus` multi-agent orchestration, and offline JSON-LD 1.1 + W3C PROV evidence.
- **Explicit Non-Goals:**
  1. Never expose local execution tools (`conversation`, `task`, `nav`, `export`, `watch`, `knowledge`, `kb`, `init`, `index`, `verify`) on the hosted Apps SDK surface (`INV-006`).
  2. Never persist raw conversation transcripts into `.leio-code/` or event logs (`INV-006`).
  3. Never set `meta.grounded = true` on `leio-knowledge-core` queries without non-empty Oxigraph SPARQL graph bindings (`INV-005`).
  4. Never duplicate the LEIO tool-routing contract outside [`skills/leio-code/SKILL.md`](../../skills/leio-code/SKILL.md) (`INV-001`).
  5. Never float `rust-toolchain.toml` away from an exact pinned numeric version (`INV-002`).

## 2. Contributor Attribution Policy (`solo`)

- **Primary Human Author & Maintainer:** **Dionisio Chiuratto Agourakis** (`@josaum`, `71/75` commits through `901b549`, with `4` Claude commits).
- **AI-Assisted Provenance:** AI sessions carry `Co-Authored-By:` trailers; the human maintainer approves release tags, manifest synchronization, and ADR acceptance.
- **Conditional Scaling Triggers:**
  - *Stage 1 (Current — Solo-led + AI):* `LICENSE-MIT`, `LICENSE-APACHE`, `THIRD_PARTY.md`, `Co-Authored-By:` trailers.
  - *Stage 2 (Small Team — `>=2` sustained maintainers across `>=2` months):* Activate `.github/CODEOWNERS` across `src/`, `crates/leio-harness/`, `mcp/`, `apps-sdk/`, and assign milestone DRIs.
  - *Stage 3 (Multi-Team / Research Consortium):* Adopt All Contributors and CRediT (`ANSI/NISO Z39.104-2022`) for ICSE/ICLR papers and releases.

## 3. Repository Architecture & Crate Map

| Path | Role |
| :--- | :--- |
| `src/` (`leio-code`) | Core Rust library & CLI: indexer, bounded context, cross-language code graph, FCA lattice, ontology/knowledge, JSON-LD 1.1 PROV, Arrow IPC, 9 built-in doctors, nav, watcher |
| `crates/leio-harness/` | Multi-agent runtime: Arrow Flight `SemanticBus`, SHM ABI v2 ring, spherical `EmbeddingGEPA`, Epps–Pulley `SIGReg` gate, fail-closed Pareto integration gate, worktrees/leases |
| `crates/leio-knowledge-core/` | Embeddable Oxigraph `0.5.10` (`rdf-12`) formal store + anchored-or-refuse SPARQL envelope |
| `crates/tree-sitter-sounio/` | tree-sitter grammar for Sounio (`.sio`); versioned on its own, independent of the release version |
| `tools/leio-self-doctors/` | Excluded crate implementing repo-local native doctors (`self-contract`, `leio-release-coherence`) |
| `mcp/` & `apps-sdk/` | 19-tool local stdio MCP server (`@leio/leio-code-mcp`) and hosted Streamable HTTP Apps SDK adapter (`@leio/leio-code-apps-sdk`) |
| `skills/`, `agents/`, `hooks/`, `packaging/` | Canonical routing skills (`skills/registry.toml`), doctor subagents, SessionStart hook, multi-host packaging (`npm`, `python`, `windows`, `.mcpb`, `register-mcp.js`) |
| `papers/` & `benchmarks/` | ICSE (`leio-code`) & ICLR (`leio-harness`) manuscripts plus 9 committed retrieval/navigation evaluation suites |
| `docs/{engineering,adr,research}/`, `.agents/` | Living Engineering OS governance, MADR 4.0.0 ADRs, research ledger, scoped rules, hooks, and validator |

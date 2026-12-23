# Engineering Lab Notebook: Ideas, Hypotheses & Discoveries — LEIO Code

Keep exploratory work strictly isolated from committed release guarantees in [`ROADMAP.md`](../../ROADMAP.md). Committed benchmark suites live under `benchmarks/` and manuscripts under `papers/`.

## Ideas & Curiosities Inbox *(Untested — Zero Claims)*

- **CUR-001 (Federated 4-Repo N-Quads Graph):** Indexing `jcube`, `atlas-brain`, `leio-code`, and `leanbc` together under revision-pinned named graphs (`docs/superpowers/specs/2026-08-26-multi-repo-orchestration-design.md`) to trace cross-repo Arrow IPC (`entry-digests-v1`, `jcube-arrow-ipc`) and Python/Rust call edges automatically.

## Validated Empirical Results & Papers

- **`HYP-001` (Infrastructure-Aware Code Graphs & FCA Lattices — `papers/leio-code-icse/`):** Evaluated across 9 committed benchmark suites in `benchmarks/` (`context-golden-tasks.json`, `heldout-retrieval.json`, `navigation-results.json`, `retrieval-agent-results.json`); co-edit coverage retrieval (`v2.7.1`–`v2.7.2`) recovered 20/20 co-edit partners at 20-file limit (`CHANGELOG.md`).
- **`HYP-002` (Zero-Chatter Arrow Flight `SemanticBus` + `SIGReg` + `EmbeddingGEPA` — `papers/leio-harness-iclr/`):** Multi-agent synthesis evaluated via fail-closed merged-tree Pareto gates (`crates/leio-harness/src/{bus,gepa,sigreg,integrate}.rs`).

- **`HYP-003` (Bounded retrieval evidence)**. Matching source terms and literal
  identifiers can help locate files when definitions alone leave a gap. The
  [paired replay and O-Laya ablation](RETRIEVAL_REPLAY.md) record the change,
  its per-repository variation, and the cases where it lost relevant files.

## Negative Results & Known Boundaries

- Propagating full source term counts between files lost two development
  labels. LEIO retains file-local frequencies and projects mean term weight
  as a bounded additional signal. Got still loses first-place hits on some
  tasks. Changed paths provide partial evidence of relevance.

- **JSON-LD 1.2 Direct Emission Blocked (`TD-008`):** Rejected by `oxjsonld 0.2.6`; held at offline JSON-LD 1.1 (`mcp/contracts/context.jsonld`) until upstream parser support lands.
- **Unanchored Lexical Fallback Cannot Claim Formal Proof (`INV-005`):** Lexical `adaptive`/`text` retrieval is explicitly separated from Oxigraph SPARQL proof (`meta.grounded = true` strictly on non-empty graph bindings).

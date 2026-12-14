---
trigger: glob
globs: "**/src/**/*.rs, **/crates/**/*.rs, **/tools/**/*.rs, **/Cargo.toml, **/mcp/**/*.js, **/mcp/**/*.mjs, **/apps-sdk/**/*.js, **/apps-sdk/**/*.mjs, **/schema/**/*.json"
---

# Rust, MCP & Harness Standards (`leio-code`)

## 1. Rust Toolchain, Lockfiles & Workspace Lint (`INV-002`, `INV-009`)

- `rust-toolchain.toml` pins exact `1.98.1` (`rustfmt`, `clippy`). Never switch to floating `stable`.
- Always run `--locked`: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --locked`.
- Preserve `crates/leio-harness` line coverage `>= 87%` (`cargo llvm-cov -p leio-harness --locked --summary-only --fail-under-lines 87`).

## 2. Anchored Knowledge, Offline JSON-LD 1.1 & Harness Safety (`INV-005`, `INV-008`, `INV-010`)

- `leio-knowledge-core` and `knowledge explain` MUST set `meta.grounded = true` ONLY when Oxigraph SPARQL yields graph bindings; empty results or errors MUST refuse (`confidence = 0`).
- Keep JSON-LD output on offline `@version: 1.1` (`mcp/contracts/context.jsonld`, `oxjsonld 0.2.6` compatible; tracked in `TD-008`).
- Enforce Arrow Flight `SemanticBus` bounds (`1..=4096` rows, `<= 2 MiB`/publish, `<= 128 MiB` memory, `0700`/`0600` permissions, atomic snapshots) and fail-closed SHM ABI v2 + `SIGReg` integration gates.

## 3. MCP Local vs. Hosted Surface Parity (`INV-003`, `INV-006`)

- Keep local execution tools strictly on local stdio/CLI; hosted `apps-sdk` exposes only read-only remapped tools and hosted-only tools verified by `apps-sdk/surface-parity.test.js`.
- Keep all 17 first-party version manifests synchronized with `Cargo.toml` and `CHANGELOG.md` (`leio-release-coherence` & `self-contract` doctors).
- Do not add bare `TODO`/`FIXME`/`HACK` comments; cite `TODO(TD-NNN): ...` referencing `docs/engineering/TECH_DEBT.md`.

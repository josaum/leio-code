# Session-by-Session Deliverables Log — LEIO Code

Append one compact 5-field entry at the close of each substantial session.

### 2026-12-14 — Milestone `M2`: Doc Links, 19-Tool MCP Docs & `contracts-and-docs` CI (`TD-001`, `TD-002`, `TD-007`)

1. **Goal:** Close `TD-001` (broken `../../src/graph.rs` link in `papers/leio-code-icse/PAPER.md`), `TD-002` (stale `"18-tool"` count in `README.md` and `docs/PUBLIC-SOURCE.md`), and `TD-007` (add doc-link, SWE OS, Python routing, Apps SDK, and stdio MCP gates to `.github/workflows/ci.yml`).
2. **Deliverables (files/commits):**
   - `papers/leio-code-icse/PAPER.md`: updated `src/graph.rs` references to `src/code_graph.rs`.
   - `README.md`, `docs/PUBLIC-SOURCE.md`: updated `"18-tool"` stdio MCP references to `"19-tool"` matching `schema/leio-code-mcp-service-descriptor.json`.
   - `.github/workflows/ci.yml`: added `contracts-and-docs` job running `scripts/check_doc_links.py`, `validate_swe_os.py --strict`, Python routing/distribution tests, `apps-sdk` tests, and stdio `mcp` tests (`env -u CARGO_HOME`).
   - Updated `docs/engineering/TECH_DEBT.md` (`TD-001`, `TD-002`, `TD-007` → `Closed`), `CHANGELOG.md`, and `docs/engineering/SESSION_LOG.md`.
3. **Decisions Made:**
   - Unset `CARGO_HOME` in the CI `mcp` test step so `resolve-binary.test.js` resolves `~/.cargo` deterministically across runner images.
   - Kept `skills/leio-code/SKILL.md`, `skills/registry.toml`, and `## [2.7.3]` in `CHANGELOG.md` untouched (`INV-001`, `INV-003`, `INV-004`).
4. **Verification Commands & Outcomes:**
   - `python3 -B .agents/scripts/validate_swe_os.py --strict` → `13/13` passed, `failed=0` (exit `0`).
   - `python3 scripts/check_doc_links.py --leio-root . --workspace-root .` → `0` broken links (exit `0`).
   - `python3 -m unittest tests/test_agent_routing_home.py tests/test_instruction_distribution.py -v` → `15/15` passed (exit `0`).
   - `npm test --prefix apps-sdk` → `84/84` passed (exit `0`).
   - `env -u CARGO_HOME npm test --prefix mcp` → `123 passed, 0 failed, 5 skipped` (exit `0`).
5. **Next Concrete Step / Blockers:** Mirror these public-repo fixes into the upstream private export tree per `docs/PUBLIC-SOURCE.md` and address `TD-003`/`TD-004` (`Cargo.toml` readme path and pinned `Dockerfile` Rust image).

### 2026-12-13 — Align Antigravity SWE OS & Four-Repo Ecosystem Integration (`ADR-0001`)

1. **Goal:** Align `josaum/leio-code` non-destructively to the 3-tier Antigravity Engineering Operating System without disturbing `GEMINI.md`, `skills/leio-code/SKILL.md`, `skills/registry.toml`, or `leio-release-coherence`, and codify cross-repo contracts with `josaum/jcube`, `josaum/atlas-brain`, and `josaum/leanbc`.
2. **Deliverables (files/commits):**
   - Root `AGENTS.md` (`6,169` bytes, pointing cleanly to `skills/leio-code/SKILL.md`), `.gitignore` (+`.agents/teamwork/`), `.githooks/commit-msg` (executable), `.github/PULL_REQUEST_TEMPLATE.md`, additive `## [Unreleased]` in `CHANGELOG.md`.
   - `.agents/rules/` (7 flat rules incl. `rust-and-mcp-standards.md`, `testing-and-doctors.md`), `.agents/agents/{self-critic,research-synthesizer}.md`, `.agents/hooks.json`, stdlib-only `.agents/scripts/{pre_tool_guard,commit_msg_check,validate_swe_os}.py`.
   - `docs/engineering/{CHARTER,INVARIANTS,ROADMAP_AND_MILESTONES,SESSION_LOG,LESSONS_LEARNED,TECH_DEBT}.md` (`INV-001`–`INV-012`, `TD-001`–`TD-008`, `LL-001`–`LL-004`).
   - `docs/adr/{README,0000-use-madr-and-engineering-os,0001-ecosystem-integration-jcube-atlas-leio-leanbc,DECISION_LOG}.md` (`Y-001`–`Y-003`) and `docs/research/{HYPOTHESES_AND_DISCOVERIES,SOTA_LITERATURE}.md`.
3. **Decisions Made:**
   - Preserved repo-native `.agents/skills/{run-leio-code,run-leio-bench}` and avoided adding unregistered SWE OS skills into `skills/registry.toml` (`Y-001`, `INV-004`).
   - Preserved `skills/leio-code/SKILL.md` as the sole LEIO tool-routing contract (`Y-002`, `INV-001`) and kept `## [2.7.3]` untouched in `CHANGELOG.md` (`Y-003`, `INV-003`).
   - Codified 4-repo integration & read-only evidence contracts ([ADR-0001](../adr/0001-ecosystem-integration-jcube-atlas-leio-leanbc.md)).
4. **Verification Commands & Outcomes:**
   - `python3 -B .agents/scripts/validate_swe_os.py --strict` → `13/13` passed, `failed=0`, `ok=True` (exit `0`).
   - `python3 -m unittest tests/test_agent_routing_home.py tests/test_instruction_distribution.py -v` → `15/15` passed (exit `0`).
   - `cargo test --test skill_contract_doctor --locked` → `11/11` passed (exit `0`).
   - `python3 scripts/check_doc_links.py --leio-root . --workspace-root .` → zero broken links in any newly added doc (only pre-existing `TD-001` in `papers/leio-code-icse/PAPER.md`).
   - `pre_tool_guard.py` hook smoke check → denied `rm -rf /`, allowed `git status` (exit `0`).
5. **Next Concrete Step / Blockers:** Execute Milestone `M2` (`TD-001`–`TD-007`), mirroring upstream export fixes for `TD-001` (`papers/leio-code-icse/PAPER.md`), `TD-002` (19-tool README count), and expanding `.github/workflows/ci.yml` (`TD-007`).

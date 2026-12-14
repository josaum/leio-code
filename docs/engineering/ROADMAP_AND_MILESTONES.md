# Roadmap & Milestone Charters — LEIO Code

Product P0/P1 priorities and shipped phases remain in [`ROADMAP.md`](../../ROADMAP.md). This charter tracks Engineering OS governance milestones (`PLANNED` → `IN_PROGRESS` → `BLOCKED` → `DONE` / `DEFERRED`).

## Active Milestones

### M1 — Antigravity Engineering OS Alignment & Four-Repo Integration
- **Status:** `DONE` (`2026-12-13`)
- **DRI:** Dionisio Chiuratto Agourakis (`@josaum`)
- **Objective:** Align `leio-code` non-destructively to the 3-tier Antigravity SWE OS (`AGENTS.md`, scoped rules, read-only subagents, hooks/validator, living `docs/{engineering,adr,research}/`, `## [Unreleased]` in `CHANGELOG.md`) while keeping `skills/registry.toml`, `GEMINI.md`, `skills/leio-code/SKILL.md`, and `leio-release-coherence` 100% green, and codify 4-repo integration (`ADR-0001`).
- **Explicit Non-Goals:** Modifying `GEMINI.md`, `skills/leio-code/SKILL.md`, `hooks/session-context.sh`, or runtime CLI/MCP code.
- **Binary Exit Criteria (DoD):**
  - [x] `python3 .agents/scripts/validate_swe_os.py --strict` exits `0`.
  - [x] `python3 -m unittest discover -s tests` (`test_agent_routing_home.py`, `test_instruction_distribution.py`) passes 100%.
  - [x] `cargo test --workspace --locked` passes 100%.

### M2 — CI Surface Expansion & Hygiene Debt Paydown (`TD-001`–`TD-007`)
- **Status:** `PLANNED`
- **DRI:** Dionisio Chiuratto Agourakis (`@josaum`)
- **Objective:** Mirror upstream fixes for broken ICSE paper link (`TD-001`), 19-tool README count (`TD-002`), `Cargo.toml` readme path (`TD-003`), pinned `Dockerfile` Rust builder (`TD-004`), stale skill/harness paths (`TD-005`), and add `mcp`/`apps-sdk`/Python/doc-link checks to `.github/workflows/ci.yml` (`TD-007`).
- **Binary Exit Criteria (DoD):**
  - [ ] `python3 scripts/check_doc_links.py --leio-root . --workspace-root .` exits `0`.
  - [ ] `.github/workflows/ci.yml` gates Rust, `mcp`, `apps-sdk`, Python unittests, and doc links.

### M3 — Multi-Repo Federation & JSON-LD 1.2 Upgrade (`TD-008`)
- **Status:** `PLANNED`
- **DRI:** Dionisio Chiuratto Agourakis (`@josaum`)
- **Objective:** Operationalize revision-pinned multi-repo N-Quads federation (`docs/superpowers/specs/2026-08-26-multi-repo-orchestration-design.md`) across `jcube`, `atlas-brain`, `leio-code`, and `leanbc`, and upgrade JSON-LD output once `oxjsonld` supports `@version: 1.2` (`TD-008`).
- **Binary Exit Criteria (DoD):**
  - [ ] Multi-repo federated code graph indexes all four sibling repositories with deterministic revision pins.

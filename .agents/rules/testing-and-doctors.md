---
trigger: glob
globs: "**/tests/**, **/skills/**, **/.agents/skills/**, **/hooks/**, **/scripts/check_doc_links.py, **/Makefile"
---

# Doctors, Skill Contracts & Regression Testing (`leio-code`)

## 1. Single Agent Routing Home & Tracked Skill Contract (`INV-001`, `INV-004`)

- Never edit `GEMINI.md`, `codex/AGENTS.md`, `docs/AGENT-ROUTING.md`, `.agents/skills/run-leio-code/SKILL.md`, or `hooks/session-context.sh` in ways that remove the pointer to `skills/leio-code/SKILL.md`, duplicate `"One loop per repo_root"`, or add MCP hedge phrases (`tests/test_agent_routing_home.py`, `tests/test_instruction_distribution.py`).
- Every git-tracked `SKILL.md` anywhere in the repo (including `.agents/skills/*/SKILL.md`) MUST be registered in `skills/registry.toml`, carry an `agents/openai.yaml` with double-quoted fields referencing `$<name>`, stay `< 500` lines, and pass `skill-contract` doctor (`tests/skill_contract_doctor.rs`).

## 2. Verification Matrix

- Run `make verify` (or targeted `cargo test --workspace --locked`, `npm test --prefix mcp`, `npm test --prefix apps-sdk`, `python3 -m unittest discover -s tests`).
- Run `python3 scripts/check_doc_links.py --leio-root . --workspace-root .` on every documentation edit (note known pre-existing link debt `TD-001` in `papers/leio-code-icse/PAPER.md`; zero new broken links allowed).
- Run `python3 .agents/scripts/validate_swe_os.py --strict` on `.agents/` or governance doc changes.

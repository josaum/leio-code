# Lessons Learned & Postmortem Index — LEIO Code

Curated evergreen lessons promoted from `CHANGELOG.md`, `SESSION_LOG.md`, and regression suites.

## Index (`LL-001`–`LL-004`)

- **`LL-001` (Read-Only Checkouts Fail on `.leio-code/index.lock` — `ced4a06`, `v2.7.3`):** Writing index summary and rebuild locks inside the repository broke read-only checkouts and sandboxed CI mounts. **Graduated to:** `LEIO_INDEX_PATH` and side-by-side `--index-path` lock/summary placement (`INV-007`).
- **`LL-002` (Multi-Host Prompt Drift Breaks Agent Tool Routing — `tests/test_agent_routing_home.py`):** Duplicating full tool-routing loops across `GEMINI.md`, `codex/AGENTS.md`, `AGENTS.md`, and skills caused conflicting instructions and hedge-phrase regressions. **Graduated to:** Single canonical routing home (`skills/leio-code/SKILL.md`, `INV-001`) enforced by `test_agent_routing_home.py` and `test_instruction_distribution.py`.
- **`LL-003` (Every Tracked `SKILL.md` Must Obey `skill-contract` Doctor — `tests/skill_contract_doctor.rs`):** Dropping unregistered skills into `.agents/skills/` fails `skill-contract` doctor unless registered in `skills/registry.toml` with valid `agents/openai.yaml`. **Graduated to:** Keeping SWE OS skills external via `antigravity-swe-os` (`Y-001`) while preserving `.agents/skills/{run-leio-code,run-leio-bench}` (`INV-004`).
- **`LL-004` (Offline JSON-LD 1.1 Compatibility with `oxjsonld 0.2.6` — `docs/linked-data-standards.md`):** Emitting `@version: 1.2` broke offline Oxigraph parsing. **Graduated to:** Pinned `@version: 1.1` offline `mcp/contracts/context.jsonld` (`INV-010`, `TD-008`).

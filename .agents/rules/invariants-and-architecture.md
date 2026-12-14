---
trigger: model_decision
description: "Enforce LEIO Code single-routing-home, skill-contract, anchored-or-refuse knowledge, Arrow Flight SemanticBus, release coherence invariants (INV-001 to INV-012), and 4-repo ecosystem contracts."
---

# Invariants & Architectural Discipline (`leio-code`)

- Consult `docs/engineering/INVARIANTS.md` (`INV-001`–`INV-012`) before editing CLI/MCP surfaces, `leio-knowledge-core`, `leio-harness`, `skills/`, or version manifests.
- Never relax or remove an invariant without authoring an accepted MADR 4.0.0 ADR under `docs/adr/`.
- Respect `docs/PUBLIC-SOURCE.md` and `CONTRIBUTING.md` export boundaries, and keep all new SWE OS governance docs strictly additive under `docs/{engineering,adr,research}/`.
- Enforce cross-repo integration contracts in `docs/adr/0001-ecosystem-integration-jcube-atlas-leio-leanbc.md` (`leio_bridge.py` read-only evidence into `atlas-brain`, `event_jepa_cube` import resolution for `jcube`, Antigravity MCP registration).

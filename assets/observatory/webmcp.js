/**
 * Universal 100% Spec-Compliant WebMCP Module for any `.leio-code` Repository.
 *
 * Implements W3C Web Machine Learning CG / Chrome WebMCP standards:
 *  - Entrypoint detection: `document.modelContext` (Chrome 152+) with fallback
 *    to `navigator.modelContext` (Chrome 146–151 early preview).
 *  - Incremental registration via `registerTool(descriptor, { signal })` with
 *    `AbortController` (aborted on `pagehide`; never calls removed `provideContext`).
 *  - SPA readiness handshake via `waitForToolsUntil(promise)` (Chrome 160+).
 *  - Full JSON Schema `inputSchema`, `outputSchema`, `annotations`
 *    (`readOnlyHint`, `consequentialHint`, `untrustedContentHint`), and
 *    `execute(input, client)` honoring `signal` & `client.requestUserInteraction`.
 *  - Declarative HTML form lifecycle (`SubmitEvent.agentInvoked`, `respondWith`,
 *    `toolactivated`, `toolcancel`).
 */

const WEBMCP_SPEC_VERSION = "W3C-WebML-CG-2026 (Chrome 146–160+)";

function getModelContextRuntime() {
  if (typeof document !== "undefined" && document.modelContext) {
    return { api: document.modelContext, surface: "document.modelContext", native: true };
  }
  if (typeof navigator !== "undefined" && navigator.modelContext) {
    return { api: navigator.modelContext, surface: "navigator.modelContext (legacy preview)", native: true };
  }
  return { api: null, surface: "inspector-fallback (no native browser WebMCP flag)", native: false };
}

function wrapToolResult(summary, data) {
  return {
    summary,
    data,
    content: [{ type: "text", text: JSON.stringify({ summary, data }, null, 2) }],
  };
}

const STANDARD_OUTPUT_SCHEMA = {
  type: "object",
  properties: {
    summary: { type: "string", description: "Concise human-readable summary of the result" },
    data: { type: "object", description: "Structured JSON payload from .leio-code" },
    content: {
      type: "array",
      items: {
        type: "object",
        properties: {
          type: { type: "string", enum: ["text"] },
          text: { type: "string" },
        },
        required: ["type", "text"],
      },
    },
  },
  required: ["summary", "data", "content"],
};

export function createWebMcpBridge(appActions) {
  const runtime = getModelContextRuntime();
  const abortController = new AbortController();
  const registeredTools = new Map();
  const declarativeForms = [];
  const activityLog = [];
  const listeners = new Set();

  function emitLog(entry) {
    activityLog.unshift({ ts: new Date().toISOString(), ...entry });
    if (activityLog.length > 60) activityLog.pop();
    listeners.forEach((fn) => {
      try {
        fn(getStatus());
      } catch (err) {
        console.error("[WebMCP listener]", err);
      }
    });
  }

  function buildImperativeToolDescriptors() {
    return [
      {
        name: "leio_agent_guide",
        description:
          "START HERE if you are an AI agent exploring this Observatory for the first time. Returns the complete, live repo-tailored WebMCP Playbook: golden rules, tool selection decision matrix, 6 multi-tool workflows with real example symbols/concepts from this repo, imperative-vs-declarative rules, and anti-patterns. (<5 ms, read-only.)",
        inputSchema: {
          type: "object",
          properties: {
            focusTab: { type: "boolean", description: "Switch visible UI to the WebMCP Playbook & Inspector tab.", default: false },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}, client) => {
          if (input.focusTab) appActions.switchTab("webmcp");
          const manifest = await appActions.fetchWebMcpManifest(client?.signal);
          const appName = manifest.application?.name || "LEIO Code Observatory";
          const summary = `AI Agent WebMCP Playbook for ${appName}: ${(manifest.imperative_tools || []).length} imperative + ${(manifest.declarative_forms || []).length} declarative tools, ${(manifest.agent_playbook?.workflows || []).length} workflows, full guide at /llms.txt.`;
          return wrapToolResult(summary, {
            llms_txt: manifest.llms_txt || "/llms.txt",
            application: manifest.application,
            live_repo_examples: manifest.live_repo_examples,
            agent_playbook: manifest.agent_playbook,
            imperative_tools: manifest.imperative_tools,
            declarative_forms: manifest.declarative_forms,
          });
        },
      },
      {
        name: "leio_triage_signals",
        description:
          "SIGNAL-TO-ACTION TRIAGE (5–45 ms, read-only): Synthesize ALL live LEIO signals (boundary guardrails, dirty-tree blast radius, missing historical co-edits, FCA tangles/hotspots/twins, functor coherence, missing artifacts, and cached doctors) into prioritized RED ALERTS (STOP/BLOCK), WARNING FLAGS (VERIFY), CLEAR INSTRUCTIONS, and a copy-ready `agent_directives_markdown` block. Set `autoPinRedAlerts: true` to visually pin the #1 Red Alert for the human user immediately.",
        inputSchema: {
          type: "object",
          properties: {
            focusTab: { type: "boolean", description: "Switch visible UI to Overview Signal Triage.", default: false },
            autoPinRedAlerts: {
              type: "boolean",
              description: "If true and at least one Red Alert exists, automatically pin the top Red Alert in the user's Agent Pin Banner.",
              default: false,
            },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}, client) => {
          if (input.focusTab) appActions.switchTab("overview");
          const res = await appActions.loadSignals(client?.signal);
          if (input.autoPinRedAlerts && (res.counts?.red_alerts || 0) > 0 && res.top_pin) {
            await appActions.highlightFinding(res.top_pin);
          }
          const c = res.counts || {};
          const summary = `Signal Triage [${res.status}]: ${c.red_alerts || 0} Red Alert(s), ${c.warnings || 0} Warning Flag(s), ${c.instructions || 0} Clear Instruction(s) (${res.timing_ms} ms).`;
          return wrapToolResult(summary, res);
        },
      },
      {
        name: "leio_get_overview",
        description:
          "ORIENT FIRST (<5 ms): Return the repository's LEIO Code overview — git revision, languages, parsed files, symbols, call/import counts, FCA concept lattice coherence, formal RDF triple count, and matched Pure-Arrow KBs. CHAIN WITH: leio_inspect_module_dag or leio_search_symbols. Prefer this over scraping the Overview tab.",
        inputSchema: {
          type: "object",
          properties: {
            focusTab: { type: "boolean", description: "Switch visible UI to Overview & Audit tab.", default: false },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}, client) => {
          if (input.focusTab) appActions.switchTab("overview");
          const ov = await appActions.fetchOverview(client?.signal);
          const m = ov.metrics;
          const summary = `${ov.repo.name}@${ov.repo.revision_short}: ${m.parsed_files} files, ${m.symbols} symbols, ${m.call_edges} calls (${m.resolved_calls} resolved), ${m.fca_concepts} FCA concepts, ${m.formal_triples} RDF triples.`;
          return wrapToolResult(summary, {
            repo: ov.repo,
            metrics: m,
            fca_coherence: ov.fca.functor,
            heading_coherence: ov.fca.heading_functor,
            kbs: ov.knowledge.kbs,
            default_kb: ov.knowledge.default_kb,
          });
        },
      },
      {
        name: "leio_run_audit",
        description:
          "Run live in-process `leio-code doctor all` and `graph dead-code` across this repository, refreshing the Audit and Dead-Code Triage panels. USE ONCE per audit milestone (100–1500 ms); do not call repeatedly in tight loops.",
        inputSchema: {
          type: "object",
          properties: {
            requireConfirmation: {
              type: "boolean",
              description: "If true and ModelContextClient.requestUserInteraction is available, prompt user before running CLI audit.",
              default: false,
            },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}, client) => {
          if (input.requireConfirmation && typeof client?.requestUserInteraction === "function") {
            const ok = await client.requestUserInteraction(async () =>
              window.confirm("Run live `leio-code doctor all` and dead-code scan?")
            );
            if (!ok) throw new Error("User declined live audit execution.");
          }
          appActions.switchTab("overview");
          const res = await appActions.runLiveAudit();
          const summary = `Audit ${res.audit.passed ? "PASSED" : "WARN"}: ${res.audit.doctor_count} doctors, ${res.audit.warning_count} warnings (${res.audit.timing_ms} ms); ${res.dead_code.total} dead-code candidates.`;
          return wrapToolResult(summary, res);
        },
      },
      {
        name: "leio_diff_impact",
        description:
          "FIRST CALL FOR CODE REVIEW / PRE-EDIT SAFETY (5–40 ms): Compute live dirty-tree blast radius (`git status --porcelain`): modified files, 1-hop/2-hop importers, missing historical co-edit partners from playbook.json, recommended tests, and a ready-to-paste markdown agent context block. CHAIN WITH: leio_check_boundaries + leio_highlight.",
        inputSchema: {
          type: "object",
          properties: {
            focusTab: { type: "boolean", description: "Switch UI to the Diff Radar tab.", default: true },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}) => {
          if (input.focusTab !== false) appActions.switchTab("diff");
          const res = await appActions.loadDiffImpact();
          const c = res.counts || {};
          const summary = res.clean
            ? "Working tree is clean (0 modified files)."
            : `Diff impact: ${c.modified} modified, ${c.hop1_importers} hop-1 importers, ${c.hop2_importers} hop-2 importers, ${c.missing_coedits} missing co-edit partners, ${c.affected_tests} recommended tests.`;
          return wrapToolResult(summary, res);
        },
      },
      {
        name: "leio_find_call_path",
        description:
          "PROOF OF REACHABILITY (<5 ms): Find the shortest multi-hop call chain between two symbols in the code graph via in-memory BFS (tries forward `from -> to`, then reverse). CHAIN WITH: leio_search_symbols (to resolve exact names) -> leio_inspect_symbol on critical hops.",
        inputSchema: {
          type: "object",
          properties: {
            from: { type: "string", description: "Source symbol name, qualified name, or LEIO URN." },
            to: { type: "string", description: "Target symbol name, qualified name, or LEIO URN." },
            maxDepth: { type: "integer", minimum: 1, maximum: 16, default: 8, description: "Maximum BFS hop depth." },
          },
          required: ["from", "to"],
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input) => {
          appActions.switchTab("graph");
          const res = await appActions.findCallPath(input.from, input.to, input.maxDepth || 8);
          if (res.error) throw new Error(res.error);
          const summary = res.found
            ? `Found ${res.direction} path in ${res.hop_count} hop(s) (${res.timing_ms} ms): ${(res.hops || []).map((h) => h.qual_name).join(" -> ")}`
            : `No call path found within depth ${res.max_depth} between ${res.source?.qual_name} and ${res.target?.qual_name}.`;
          return wrapToolResult(summary, res);
        },
      },
      {
        name: "leio_fca_insights",
        description:
          "ARCHITECTURAL TRIAGE (<15 ms): Return actionable FCA lenses — undocumented high fan-in hotspots (3+ callers), tangled high-intent/high-fan-out files, and cross-module structural twins sharing an FCA concept. CHAIN WITH: leio_explore_fca_concept.",
        inputSchema: {
          type: "object",
          properties: {
            focusTab: { type: "boolean", description: "Switch UI to the FCA Lattice tab.", default: true },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}) => {
          if (input.focusTab !== false) appActions.switchTab("fca");
          const res = await appActions.loadFcaInsights();
          const summary = `FCA insights: ${res.undocumented_total ?? (res.undocumented_hotspots || []).length} undocumented hotspots, ${(res.tangled_files || []).length} tangled files, ${(res.structural_twins || []).length} cross-module structural twins.`;
          return wrapToolResult(summary, res);
        },
      },
      {
        name: "leio_check_boundaries",
        description:
          "ARCHITECTURE GUARDRAIL CHECK (<5 ms): Evaluate configured module boundary rules (e.g., forbidding core/TCB imports into outer modules) or live-test custom `rules` (`[{from, to, note}]`, supports `*` wildcards) against the resolved module DAG. CHAIN WITH: leio_highlight on any violation.",
        inputSchema: {
          type: "object",
          properties: {
            rules: {
              type: "array",
              description: "Optional list of forbidden edge rules to apply and evaluate immediately.",
              items: {
                type: "object",
                properties: {
                  from: { type: "string" },
                  to: { type: "string" },
                  note: { type: "string" },
                },
                required: ["from", "to"],
              },
            },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}) => {
          appActions.switchTab("overview");
          const res = await appActions.checkBoundaries(input.rules || null);
          const summary = res.passed
            ? `Boundaries PASSED (${res.rule_count} rules, 0 violations).`
            : `Boundaries FAILED: ${res.violation_count} violation(s) across ${res.rule_count} rules.`;
          return wrapToolResult(summary, res);
        },
      },
      {
        name: "leio_query_facets",
        description:
          "OPERATIONAL WIRING AUDIT (<10 ms): Search repository env vars, HTTP API routes, Redis keys, and cartridges with exact file:line locations. Prefer over grepping config/route files. CHAIN WITH: leio_highlight on target file:line.",
        inputSchema: {
          type: "object",
          properties: {
            kind: {
              type: "string",
              enum: ["", "env_vars", "api_routes", "redis_keys", "cartridges"],
              default: "",
              description: "Optional facet family filter.",
            },
            query: { type: "string", default: "", description: "Optional case-insensitive filter string." },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}) => {
          appActions.switchTab("facets");
          const res = await appActions.loadFacets(input.kind || "", input.query || "");
          const c = res.counts || {};
          const summary = `Facets: ${c.env_vars || 0} env vars, ${c.api_routes || 0} routes, ${c.redis_keys || 0} redis keys, ${c.cartridges || 0} cartridges.`;
          return wrapToolResult(summary, res);
        },
      },
      {
        name: "leio_highlight",
        description:
          "HUMAN CO-NAVIGATION (<10 ms): Visually drive the human user's live Observatory tab straight to a symbol, FCA concept, or file:line and display a color-coded Agent Pin Banner (`info` | `warn` | `critical`) with your concise rationale. Use whenever presenting a key finding or root cause.",
        inputSchema: {
          type: "object",
          properties: {
            note: { type: "string", description: "Concise finding or explanation to display to the human user." },
            severity: { type: "string", enum: ["info", "warn", "critical"], default: "info" },
            symbol: { type: "string", description: "Optional symbol name/URN to open in Call Graph + Source Viewer." },
            conceptId: { type: "string", description: "Optional FCA concept ID to open in FCA Lattice." },
            path: { type: "string", description: "Optional repo-relative file path to preview." },
            line: { type: "integer", minimum: 1, description: "Optional 1-based line number to highlight." },
          },
          required: ["note"],
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input) => {
          const pin = await appActions.highlightFinding(input);
          return wrapToolResult(`Pinned [${pin.severity}] ${pin.target}: ${pin.note}`, pin);
        },
      },
      {
        name: "leio_inspect_module_dag",
        description:
          "MODULE ARCHITECTURE (<5 ms): Inspect the repository's cross-module resolved import DAG (auto-discovered architectural zones, tiers, file/symbol counts, edges) and optionally focus one module zone.",
        inputSchema: {
          type: "object",
          properties: {
            module: { type: "string", description: "Optional module/zone ID to highlight in the SVG DAG." },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}) => {
          const res = appActions.inspectModule(input.module || "");
          const summary = `Module DAG: ${res.shown_modules}/${res.total_modules} zones, ${res.edges.length} cross-module edges. Focused: ${res.focused?.id || "none"}.`;
          return wrapToolResult(summary, res);
        },
      },
      {
        name: "leio_search_symbols",
        description:
          "SYMBOL DISCOVERY (<10 ms): Search and rank indexed code symbols across all languages by substring, module zone, language, and fan-in/fan-out. Keep `limit <= 25` to protect context budget. CHAIN WITH: leio_inspect_symbol or leio_find_call_path.",
        inputSchema: {
          type: "object",
          properties: {
            query: { type: "string", description: "Case-insensitive substring matched against symbol name, file path, or module.", default: "" },
            module: { type: "string", description: "Optional module/zone filter.", default: "" },
            language: { type: "string", description: "Optional language filter (e.g., python, rust, typescript).", default: "" },
            sort: { type: "string", enum: ["fan_in", "fan_out", "name"], default: "fan_in" },
            limit: { type: "integer", minimum: 1, maximum: 100, default: 25 },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}) => {
          const res = await appActions.searchSymbols({
            q: input.query || "",
            module: input.module || "",
            language: input.language || "",
            sort: input.sort || "fan_in",
            limit: input.limit || 25,
          });
          const summary = `Matched ${res.total} symbols (returning ${res.items.length}, sorted by ${input.sort || "fan_in"}).`;
          return wrapToolResult(summary, res);
        },
      },
      {
        name: "leio_inspect_symbol",
        description:
          "DEEP SYMBOL INSPECTION (<10 ms): Open a symbol by name or LEIO URN and return callers, callees, callsites, FCA concept anchor, AND a bounded live source excerpt in ONE call — avoids reading full files. CHAIN WITH: leio_find_call_path or leio_highlight.",
        inputSchema: {
          type: "object",
          properties: {
            symbol: { type: "string", description: "Exact symbol name, qualified name, or LEIO symbol URN." },
          },
          required: ["symbol"],
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input) => {
          const detail = await appActions.openSymbol(input.symbol, true);
          if (!detail || detail.error) throw new Error(detail?.error || `Symbol not found: ${input.symbol}`);
          const s = detail.symbol;
          const summary = `${s.qual_name} (${s.path}:${s.line}, ${s.module}): ${detail.total_callers} callers, ${detail.total_callees} callees, ${detail.callsites.length} callsites.`;
          return wrapToolResult(summary, {
            symbol: s,
            total_callers: detail.total_callers,
            total_callees: detail.total_callees,
            callers: detail.callers.slice(0, 20).map((c) => ({ qual_name: c.qual_name, path: c.path, line: c.line, module: c.module })),
            callees: detail.callees.slice(0, 20).map((c) => ({ qual_name: c.qual_name, path: c.path, line: c.line, module: c.module })),
            fca_concept: detail.fca_concept,
            source_excerpt: (detail.source?.lines || []).map((l) => `${l.num}: ${l.text}`).join("\n"),
          });
        },
      },
      {
        name: "leio_explore_fca_concept",
        description:
          "CONCEPT LATTICE WALK (<10 ms): Navigate the Formal Concept Analysis (FCA) lattice. Pass `conceptId` for parents, children, sibling peers sharing a parent, intent attributes, and direct members; or omit `conceptId` to search by `query`/`family`.",
        inputSchema: {
          type: "object",
          properties: {
            conceptId: { type: "string", description: "Exact FCA concept ID (e.g., fca:...)." },
            query: { type: "string", description: "Optional search string when conceptId is omitted." },
            family: { type: "string", description: "Optional FCA family filter." },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}) => {
          if (input.conceptId) {
            const detail = await appActions.openConcept(input.conceptId, true);
            if (!detail || detail.error) throw new Error(detail?.error || `Concept not found: ${input.conceptId}`);
            const c = detail.concept;
            const summary = `FCA ${c.id} (family=${c.family}, extent=${c.extent_size}): ${detail.parents.length} parents, ${detail.children.length} children, ${detail.peers.length} peers, ${detail.total_members} members.`;
            return wrapToolResult(summary, detail);
          }
          const list = await appActions.searchConcepts(input.query || "", input.family || "");
          const summary = `Found ${list.total} FCA concepts (showing ${list.items.length}).`;
          return wrapToolResult(summary, { total: list.total, items: list.items.slice(0, 25) });
        },
      },
      {
        name: "leio_run_sparql",
        description:
          "FORMAL RDF QUERY (2–90 ms warm in-process Oxigraph): Execute a read-only SPARQL SELECT query over `knowledge-v1/formal.nq`. IMPORTANT: Always include `LIMIT 25` (or smaller) — large repos hold 600k+ triples.",
        inputSchema: {
          type: "object",
          properties: {
            query: { type: "string", description: "SPARQL SELECT query string." },
          },
          required: ["query"],
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input) => {
          appActions.switchTab("knowledge");
          const res = await appActions.runSparql(input.query);
          if (!res.ok) throw new Error(res.error || res.stderr || "SPARQL query failed");
          const rows = res.data?.entities || res.data?.solutions || [];
          const summary = `SPARQL returned ${rows.length} solution(s) in ${res.timing_ms} ms.`;
          return wrapToolResult(summary, { timing_ms: res.timing_ms, count: rows.length, solutions: rows });
        },
      },
      {
        name: "leio_knowledge_explain",
        description:
          "FAIL-CLOSED PROOF GATE (5–120 ms): Verify a heading, concept, or claim via SPARQL bindings + FCA lattice trail. IMPORTANT: If `data.refused === true` or `warnings` includes `ungrounded`, do NOT fabricate — verify via leio_inspect_symbol, leio_run_sparql, or leio_query_kb.",
        inputSchema: {
          type: "object",
          properties: {
            needle: { type: "string", description: "Heading, concept, or claim to ground via SPARQL." },
          },
          required: ["needle"],
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input) => {
          appActions.switchTab("knowledge");
          const res = await appActions.runExplain(input.needle);
          const d = res.data || {};
          const refused =
            (d.confidence ?? 0) === 0 ||
            (d.warnings || []).includes("ungrounded") ||
            String(d.summary || "").startsWith("refused");
          const summary = refused
            ? `Refused (ungrounded): ${d.summary || input.needle}`
            : `Grounded (confidence ${(d.confidence ?? 0).toFixed(2)}): ${d.summary || input.needle}`;
          return wrapToolResult(summary, {
            refused,
            confidence: d.confidence ?? 0,
            summary: d.summary || "",
            warnings: d.warnings || [],
            entities: d.entities || [],
            timing_ms: res.timing_ms,
          });
        },
      },
      {
        name: "leio_query_kb",
        description:
          "OFFLINE ARROW KB SEARCH (5–40 ms): Search the matched offline Pure-Arrow knowledge base (`leio-code kb query`) for ranked documentation and reference passages.",
        inputSchema: {
          type: "object",
          properties: {
            query: { type: "string", description: "Search keywords." },
            kb: { type: "string", description: "Optional KB name (defaults to repository's matched KB)." },
            topK: { type: "integer", minimum: 1, maximum: 15, default: 6 },
          },
          required: ["query"],
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input) => {
          appActions.switchTab("knowledge");
          const res = await appActions.runKbQuery(input.query, input.kb || "", input.topK || 6);
          const hits = res.data?.hits || [];
          const summary = `KB query "${input.query}" returned ${hits.length} hit(s).`;
          return wrapToolResult(summary, { query: input.query, kb: res.data?.kb || input.kb || "", hits });
        },
      },
      {
        name: "leio_prepare_adaptive_prompt",
        description:
          "SELF-ADAPTIVE PROMPT COMPOSER (<15 ms, read-only): Synthesize a task-specific, repo-aware prompt tailored to a signal ID, category (boundary, diff_blast_radius, co_edit, fca_coupling, docs_gap, doctor, coherence, artifacts, symbol), detected test runner, and permission mode (`plan` | `acceptEdits` | `auto`). CHAIN WITH: leio_solve_with_claude.",
        inputSchema: {
          type: "object",
          properties: {
            signal_id: { type: "string", description: "Optional LEIO signal ID from leio_triage_signals." },
            category: { type: "string", description: "Optional task category override." },
            symbol: { type: "string", description: "Optional symbol name/URN to anchor the prompt." },
            mode: { type: "string", enum: ["plan", "acceptEdits", "auto"], default: "plan" },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: true, consequentialHint: false, untrustedContentHint: false },
        execute: async (input = {}) => {
          const res = await appActions.prepareAdaptivePrompt(input);
          const summary = `Adaptive prompt ready for profile=${res.profile} (mode=${res.mode}, test=${res.detected_test_cmd}).`;
          return wrapToolResult(summary, res);
        },
      },
      {
        name: "leio_solve_with_claude",
        description:
          "SOLVE WITH CLAUDE (Enterprise/Max subscription OAuth, Fable 5.2 effort:low -> automatic fallback Sonnet 5.5 effort:high): Launch local `claude -p` on a triaged issue or self-adaptive prompt. Defaults to read-only `plan` mode; prompts human confirmation via `ModelContextClient.requestUserInteraction` before running edit modes (`acceptEdits` / `auto`).",
        inputSchema: {
          type: "object",
          properties: {
            mode: { type: "string", enum: ["plan", "acceptEdits", "auto"], default: "plan" },
            model: {
              type: "string",
              enum: ["auto_fable", "claude-fable-5-2", "claude-sonnet-5-5", "claude-opus-5-5", "claude-haiku-5-5"],
              default: "auto_fable",
              description: "auto_fable runs claude-fable-5-2 (effort: low) and auto-falls back to claude-sonnet-5-5 (effort: high) if unavailable.",
            },
            signal_id: { type: "string", description: "Optional signal ID from leio_triage_signals to auto-build a task-adaptive prompt." },
            prompt: { type: "string", description: "Optional explicit prompt; when omitted, a self-adaptive prompt is generated automatically." },
          },
          additionalProperties: false,
        },
        outputSchema: STANDARD_OUTPUT_SCHEMA,
        annotations: { readOnlyHint: false, consequentialHint: true, untrustedContentHint: false },
        execute: async (input = {}, client) => {
          const mode = input.mode || "plan";
          if (mode !== "plan" && typeof client?.requestUserInteraction === "function") {
            const ok = await client.requestUserInteraction(async () =>
              window.confirm(`Allow Claude Code CLI (${mode}) to edit files in this workspace using your subscription?`)
            );
            if (!ok) throw new Error("User declined Claude workspace edit mode.");
          }
          const res = await appActions.solveWithClaude(input);
          if (!res.ok) throw new Error(res.error || "Claude solve failed to start");
          const summary = `Started Claude solve job ${res.job_id} (${res.primary || "claude-fable-5-2"}, mode=${res.mode}).`;
          return wrapToolResult(summary, res);
        },
      },
    ];
  }

  function wrapExecute(descriptor) {
    const rawExec = descriptor.execute;
    return async (input, client) => {
      const t0 = performance.now();
      emitLog({ kind: "invoke", source: client ? "browser-agent" : "local-tester", toolName: descriptor.name, input });
      try {
        const result = await rawExec(input || {}, client);
        emitLog({
          kind: "result",
          source: client ? "browser-agent" : "local-tester",
          toolName: descriptor.name,
          timing_ms: Math.round(performance.now() - t0),
          summary: result?.summary || "OK",
        });
        return result;
      } catch (err) {
        emitLog({
          kind: "error",
          source: client ? "browser-agent" : "local-tester",
          toolName: descriptor.name,
          timing_ms: Math.round(performance.now() - t0),
          error: err?.message || String(err),
        });
        throw err;
      }
    };
  }

  function scanDeclarativeForms() {
    declarativeForms.length = 0;
    document.querySelectorAll("form[toolname]").forEach((form) => {
      const params = [];
      form.querySelectorAll("input[name], select[name], textarea[name]").forEach((el) => {
        params.push({
          name: el.getAttribute("name"),
          type: el.tagName.toLowerCase() === "select" ? "enum" : el.getAttribute("type") || "string",
          required: el.hasAttribute("required"),
          description: el.getAttribute("toolparamdescription") || el.getAttribute("placeholder") || "",
        });
      });
      declarativeForms.push({
        name: form.getAttribute("toolname"),
        description: form.getAttribute("tooldescription") || "",
        autoSubmit: form.hasAttribute("toolautosubmit"),
        formId: form.id,
        parameters: params,
      });
    });
  }

  function bindLifecycleEvents() {
    const targets = [runtime.api, document, window].filter((t) => t && typeof t.addEventListener === "function");
    const seen = new Set();
    for (const target of targets) {
      if (seen.has(target)) continue;
      seen.add(target);
      target.addEventListener("toolactivated", (ev) => {
        emitLog({ kind: "toolactivated", source: "declarative-event", toolName: ev.toolName || "(unknown)" });
      });
      target.addEventListener("toolcancel", (ev) => {
        emitLog({ kind: "toolcancel", source: "declarative-event", toolName: ev.toolName || "(unknown)" });
      });
    }
    window.addEventListener("pagehide", () => abortController.abort("pagehide"));
  }

  async function registerAll(readyPromise) {
    scanDeclarativeForms();
    bindLifecycleEvents();

    const descriptors = buildImperativeToolDescriptors();
    const registrationPromise = (async () => {
      if (readyPromise) await readyPromise;
      for (const desc of descriptors) {
        const wrapped = { ...desc, execute: wrapExecute(desc) };
        registeredTools.set(desc.name, wrapped);
        if (runtime.api && typeof runtime.api.registerTool === "function") {
          try {
            await runtime.api.registerTool(wrapped, { signal: abortController.signal });
          } catch (firstErr) {
            try {
              const { outputSchema: _omit, ...compatDesc } = wrapped;
              await runtime.api.registerTool(compatDesc);
            } catch (secondErr) {
              emitLog({
                kind: "error",
                source: "registration",
                toolName: desc.name,
                error: secondErr?.message || firstErr?.message || "registerTool failed",
              });
            }
          }
        }
      }
      emitLog({
        kind: "registered",
        source: runtime.surface,
        toolName: `${registeredTools.size} imperative + ${declarativeForms.length} declarative`,
        summary: `Registered ${registeredTools.size} imperative WebMCP tools and discovered ${declarativeForms.length} declarative HTML forms.`,
      });
    })();

    if (runtime.api && typeof runtime.api.waitForToolsUntil === "function") {
      try {
        runtime.api.waitForToolsUntil(registrationPromise);
      } catch (err) {
        console.warn("[WebMCP] waitForToolsUntil warning:", err);
      }
    }

    await registrationPromise;
    return getStatus();
  }

  async function invokeLocal(name, input = {}) {
    const tool = registeredTools.get(name);
    if (!tool) throw new Error(`Unknown WebMCP tool: ${name}`);
    return await tool.execute(input, null);
  }

  function handleDeclarativeSubmit(event, toolName, runner) {
    event.preventDefault();
    const isAgent = Boolean(event.agentInvoked);
    if (isAgent) emitLog({ kind: "declarative-submit", source: "browser-agent", toolName });
    const promise = Promise.resolve()
      .then(() => runner())
      .then((res) => {
        if (isAgent) emitLog({ kind: "declarative-result", source: "browser-agent", toolName, summary: res?.summary || "OK" });
        return res;
      })
      .catch((err) => {
        if (isAgent) emitLog({ kind: "error", source: "browser-agent", toolName, error: err?.message || String(err) });
        return { error: err?.message || String(err) };
      });
    if (isAgent && typeof event.respondWith === "function") {
      event.respondWith(promise);
    }
    return promise;
  }

  function getStatus() {
    return {
      specVersion: WEBMCP_SPEC_VERSION,
      nativeSupported: runtime.native,
      surface: runtime.surface,
      hasDocumentModelContext: typeof document !== "undefined" && Boolean(document.modelContext),
      hasNavigatorModelContext: typeof navigator !== "undefined" && Boolean(navigator.modelContext),
      hasWaitForToolsUntil: Boolean(runtime.api && typeof runtime.api.waitForToolsUntil === "function"),
      hasModelContextTesting: typeof navigator !== "undefined" && Boolean(navigator.modelContextTesting),
      imperativeTools: Array.from(registeredTools.values()).map((t) => ({
        name: t.name,
        description: t.description,
        inputSchema: t.inputSchema,
        outputSchema: t.outputSchema,
        annotations: t.annotations,
      })),
      declarativeForms: [...declarativeForms],
      activityLog: [...activityLog],
    };
  }

  const publicApi = {
    registerAll,
    invokeLocal,
    handleDeclarativeSubmit,
    getStatus,
    subscribe: (fn) => {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    unregisterAll: () => abortController.abort("manual-unregister"),
  };

  window.__LEIO_WEBMCP__ = {
    specVersion: WEBMCP_SPEC_VERSION,
    getStatus,
    listTools: () => getStatus().imperativeTools,
    listDeclarativeForms: () => getStatus().declarativeForms,
    invoke: invokeLocal,
  };

  return publicApi;
}

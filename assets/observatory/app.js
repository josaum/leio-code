import { documentationQueue } from "/hotspots.js";
import { createWebMcpBridge } from "/webmcp.js";

const state = {
  overview: null,
  activeTab: "overview",
  selectedModule: null,
  selectedSymbolId: null,
  selectedConceptId: null,
  selectedWebMcpTool: "leio_agent_guide",
  boundaryRules: [],
  symbols: [],
  concepts: [],
};

let webmcp = null;
let sseSource = null;
let cmdItems = [];
let cmdActiveIdx = 0;
let lastSourceText = "";
let lastSourceLoc = "";
let lastPathMarkdown = "";
let lastSignals = null;
let signalSeverityFilter = "all";
let lastDeadCodePayload = null;
let activeClaudeJobId = null;
let claudePollTimer = null;
let claudeLastOutput = "";
let activeClaudeSignal = null;
let claudePromptDirty = false;
let signalItemsById = new Map();
let suppressHashSync = false;
const expandedLists = new Set();

function formatInlineMd(raw) {
  return esc(raw)
    .replace(/`([^`]+)`/g, "<code>$1</code>")
    .replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
}

function renderMarkdownRich(md) {
  const text = String(md || "").replace(/\r\n/g, "\n");
  const lines = text.split("\n");
  const out = [];
  let inFence = false;
  let fenceLines = [];
  let listTag = null;

  const closeList = () => {
    if (listTag) {
      out.push(`</${listTag}>`);
      listTag = null;
    }
  };

  for (const line of lines) {
    if (line.trim().startsWith("```")) {
      closeList();
      if (!inFence) {
        inFence = true;
        fenceLines = [];
      } else {
        out.push(
          `<pre class="code-viewer">${fenceLines.map((l) => `<div class="code-txt">${highlightCodeLine(l)}</div>`).join("")}</pre>`
        );
        inFence = false;
      }
      continue;
    }
    if (inFence) {
      fenceLines.push(line);
      continue;
    }
    const trimmed = line.trim();
    if (!trimmed) {
      closeList();
      continue;
    }
    const hm = trimmed.match(/^(#{1,4})\s+(.+)$/);
    if (hm) {
      closeList();
      const lvl = Math.min(4, Math.max(2, hm[1].length));
      out.push(`<h${lvl}>${formatInlineMd(hm[2])}</h${lvl}>`);
      continue;
    }
    const ulm = trimmed.match(/^[-*]\s+(.+)$/);
    if (ulm) {
      if (listTag !== "ul") {
        closeList();
        out.push("<ul>");
        listTag = "ul";
      }
      out.push(`<li>${formatInlineMd(ulm[1])}</li>`);
      continue;
    }
    const olm = trimmed.match(/^\d+\.\s+(.+)$/);
    if (olm) {
      if (listTag !== "ol") {
        closeList();
        out.push("<ol>");
        listTag = "ol";
      }
      out.push(`<li>${formatInlineMd(olm[1])}</li>`);
      continue;
    }
    closeList();
    out.push(`<p>${formatInlineMd(trimmed)}</p>`);
  }
  closeList();
  if (inFence && fenceLines.length) {
    out.push(
      `<pre class="code-viewer">${fenceLines.map((l) => `<div class="code-txt">${highlightCodeLine(l)}</div>`).join("")}</pre>`
    );
  }
  return out.join("");
}

function hydrateInteractiveA11y(root = document) {
  root
    .querySelectorAll(
      ".list-item[data-open-symbol], .list-item[data-open-concept], .list-item[data-select-webmcp], .list-item[data-facet-source], .list-item[data-source-path], .hotspot-row"
    )
    .forEach((el) => {
      if (!el.hasAttribute("tabindex")) el.setAttribute("tabindex", "0");
      if (!el.hasAttribute("role")) el.setAttribute("role", "button");
    });
}

function renderCappedList(containerId, items, limit, renderRow, emptyText) {
  const el = document.getElementById(containerId);
  if (!el) return;
  if (!items || !items.length) {
    el.innerHTML = `<div class="muted" style="padding:8px 0">${esc(emptyText)}</div>`;
    return;
  }
  const expanded = expandedLists.has(containerId);
  const visible = expanded ? items : items.slice(0, limit);
  const remaining = items.length - visible.length;
  el.innerHTML =
    visible.map(renderRow).join("") +
    (remaining > 0
      ? `<button type="button" class="btn btn-sm show-more-btn" data-expand-list="${esc(containerId)}">Show all ${items.length} (+${remaining} more)</button>`
      : expanded && items.length > limit
        ? `<button type="button" class="btn btn-sm show-more-btn" data-collapse-list="${esc(containerId)}">Show fewer</button>`
        : "");
  el._lastCappedArgs = { items, limit, renderRow, emptyText };
  hydrateInteractiveA11y(el);
}
const stageZoom = { moduleDagStage: 1, callGraphStage: 1, fcaLatticeStage: 1 };

function showProgress(active) {
  const bar = document.getElementById("topProgress");
  if (!bar) return;
  if (active) {
    bar.classList.remove("done");
    bar.classList.add("active");
  } else {
    bar.classList.remove("active");
    bar.classList.add("done");
    setTimeout(() => bar.classList.remove("done"), 260);
  }
}

function showToast(message, level = "ok") {
  const stack = document.getElementById("toastStack");
  if (!stack) return;
  const el = document.createElement("div");
  el.className = `toast ${level === "warn" ? "warn" : level === "error" ? "error" : ""}`;
  el.textContent = message;
  stack.appendChild(el);
  setTimeout(() => {
    el.style.opacity = "0";
    el.style.transition = "opacity 0.2s ease";
    setTimeout(() => el.remove(), 220);
  }, 2600);
}

function applyTheme(theme) {
  const normalized = theme === "dark" ? "dark" : "light";
  document.documentElement.setAttribute("data-theme", normalized);
  try {
    localStorage.setItem("leio-observatory-theme", normalized);
  } catch {
    /* ignore storage errors */
  }
  const btn = document.getElementById("btnThemeToggle");
  if (btn) btn.textContent = normalized === "light" ? "Dark" : "Light";
}

function initTheme() {
  let saved = "light";
  try {
    saved = localStorage.getItem("leio-observatory-theme") || "light";
  } catch {
    saved = "light";
  }
  applyTheme(saved);
}

const SPARQL_PRESETS = [
  {
    label: "Functor Coherence",
    query: "SELECT ?f ?p ?o WHERE { ?f ?p ?o . FILTER(CONTAINS(STR(?f), 'functor')) } LIMIT 25",
  },
  {
    label: "Predicate Counts (top 15)",
    query: "SELECT ?p (COUNT(*) AS ?n) WHERE { ?s ?p ?o } GROUP BY ?p ORDER BY DESC(?n) LIMIT 15",
  },
  {
    label: "FCA Cover Relations (OWL)",
    query: "SELECT ?child ?parent WHERE { ?child <http://www.w3.org/2000/01/rdf-schema#subClassOf> ?parent } LIMIT 25",
  },
  {
    label: "Provenance Derivations",
    query: "SELECT ?s ?o WHERE { ?s <http://www.w3.org/ns/prov#wasDerivedFrom> ?o } LIMIT 25",
  },
];

function esc(str) {
  return String(str ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

const SYNTAX_TOKEN_RE =
  /(\/\/.*$|#(?![![\]]).*$|--\s.*$|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`|\b(?:fn|pub|struct|enum|impl|trait|let|mut|const|static|match|if|else|for|while|loop|return|async|await|use|mod|crate|self|Self|where|type|def|class|import|from|export|default|function|interface|try|catch|except|finally|raise|throw|with|as|in|not|and|or|yield|break|continue|None|True|False|true|false|null|undefined|SELECT|WHERE|FILTER|LIMIT|ORDER|GROUP|BY|OPTIONAL|UNION)\b|\b0x[0-9a-fA-F_]+\b|\b\d+(?:\.\d+)?\b|\b[A-Z][A-Za-z0-9_]{1,}\b)/g;

function highlightCodeLine(text) {
  const raw = String(text ?? "");
  let out = "";
  let lastIdx = 0;
  SYNTAX_TOKEN_RE.lastIndex = 0;
  let m;
  while ((m = SYNTAX_TOKEN_RE.exec(raw)) !== null) {
    if (m.index > lastIdx) out += esc(raw.slice(lastIdx, m.index));
    const tok = m[0];
    let cls = "tok-kw";
    if (tok.startsWith("//") || tok.startsWith("#") || tok.startsWith("--")) {
      cls = "tok-com";
    } else if (tok.startsWith('"') || tok.startsWith("'") || tok.startsWith("`")) {
      cls = "tok-str";
    } else if (/^(?:0x[0-9a-fA-F_]+|\d)/.test(tok)) {
      cls = "tok-num";
    } else if (/^[A-Z]/.test(tok) && !/^(?:None|True|False|Self|SELECT|WHERE|FILTER|LIMIT|ORDER|GROUP|BY|OPTIONAL|UNION)$/.test(tok)) {
      cls = "tok-typ";
    }
    out += `<span class="${cls}">${esc(tok)}</span>`;
    lastIdx = m.index + tok.length;
  }
  if (lastIdx < raw.length) out += esc(raw.slice(lastIdx));
  return out;
}

function applyStageZoom(stageId) {
  const scale = stageZoom[stageId] || 1;
  const stage = document.getElementById(stageId);
  const svg = stage?.querySelector("svg");
  if (svg) {
    svg.style.width = `${Math.round(scale * 100)}%`;
    svg.style.maxWidth = scale === 1 ? "100%" : "none";
  }
  const resetBtn = document.querySelector(`.svg-toolbar[data-svg-stage="${stageId}"] [data-svg-zoom="reset"]`);
  if (resetBtn) resetBtn.textContent = `${Math.round(scale * 100)}%`;
}

function exportStageSvg(stageId, prefix) {
  const svg = document.getElementById(stageId)?.querySelector("svg");
  if (!svg) {
    showToast("No SVG diagram available to export", "warn");
    return;
  }
  const clone = svg.cloneNode(true);
  clone.setAttribute("xmlns", "http://www.w3.org/2000/svg");
  clone.removeAttribute("style");
  const cs = getComputedStyle(document.documentElement);
  const vars = [
    "--bg-elev", "--border-strong", "--emerald", "--emerald-bg", "--indigo", "--indigo-bg",
    "--cyan", "--cyan-bg", "--rose", "--svg-text", "--svg-sub", "--svg-center-text",
    "--svg-center-sub", "--svg-center-fill", "--svg-edge-muted", "--font-mono",
  ];
  const varCss = vars.map((v) => `${v}:${cs.getPropertyValue(v).trim()};`).join("");
  const styleEl = document.createElementNS("http://www.w3.org/2000/svg", "style");
  styleEl.textContent = `:root{${varCss}}svg{background:${cs.getPropertyValue("--bg-elev").trim()};}`;
  clone.insertBefore(styleEl, clone.firstChild);
  const xml = new XMLSerializer().serializeToString(clone);
  const blob = new Blob([xml], { type: "image/svg+xml;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  const repoSlug = (state.overview?.repo?.name || "leio").replace(/[^a-zA-Z0-9_-]+/g, "-");
  a.href = url;
  a.download = `${repoSlug}-${prefix}.svg`;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
  showToast(`Exported ${repoSlug}-${prefix}.svg`);
}

function syncHash() {
  if (suppressHashSync) return;
  const p = new URLSearchParams();
  if (state.activeTab && state.activeTab !== "overview") p.set("tab", state.activeTab);
  const repoSel = document.getElementById("repoSwitcher");
  if (repoSel && repoSel.style.display !== "none" && repoSel.value) p.set("repo", repoSel.value);
  if (state.activeTab === "graph" && state.selectedSymbolId) p.set("symbol", state.selectedSymbolId);
  if (state.activeTab === "fca" && state.selectedConceptId) p.set("concept", state.selectedConceptId);
  const next = p.toString() ? `#${p.toString()}` : "";
  if (location.hash !== next) {
    try {
      history.replaceState(null, "", next || location.pathname + location.search);
    } catch {
      /* ignore history restriction */
    }
  }
}

function parseHashState() {
  const raw = (location.hash || "").replace(/^#/, "").trim();
  if (!raw) return {};
  const validTabs = new Set(["overview", "diff", "graph", "facets", "fca", "knowledge", "webmcp"]);
  if (validTabs.has(raw)) return { tab: raw };
  const p = new URLSearchParams(raw);
  const tab = p.get("tab");
  return {
    tab: tab && validTabs.has(tab) ? tab : null,
    repo: p.get("repo") || null,
    symbol: p.get("symbol") || null,
    concept: p.get("concept") || null,
  };
}

function updateSymbolSuggestions(extra = []) {
  const dl = document.getElementById("symbolSuggestions");
  if (!dl) return;
  const seen = new Set();
  const names = [];
  const add = (n) => {
    if (n && !seen.has(n)) {
      seen.add(n);
      names.push(n);
    }
  };
  const h = state.overview?.hotspots || {};
  (h.spotlights || []).forEach((s) => add(s.qual_name || s.name));
  (h.fan_in || []).forEach((s) => add(s.qual_name || s.name));
  (h.fan_out || []).forEach((s) => add(s.qual_name || s.name));
  (extra || []).forEach((s) => add(s.qual_name || s.name));
  dl.innerHTML = names
    .slice(0, 120)
    .map((n) => `<option value="${esc(n)}"></option>`)
    .join("");
}

function shortLabel(id, label, max = 42) {
  const txt = label || id || "";
  return txt.length > max ? txt.slice(0, max - 3) + "…" : txt;
}

async function fetchJson(url, opts = {}) {
  const res = await fetch(url, opts);
  const data = await res.json();
  if (!res.ok && !data.error) throw new Error(`HTTP ${res.status}`);
  return data;
}

function switchTab(tab) {
  state.activeTab = tab;
  document.querySelectorAll(".tab-btn").forEach((btn) => {
    const active = btn.dataset.tab === tab;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-selected", String(active));
  });
  document.querySelectorAll(".view").forEach((v) => {
    v.classList.toggle("active", v.id === `view-${tab}`);
  });
  syncHash();
}

/* ==================== VIEW 1: OVERVIEW ==================== */

function renderOverview(ov) {
  const { repo, metrics, module_graph, hotspots, fca, knowledge, artifacts, audit } = ov;

  document.title = `${repo.name} · LEIO Code Observatory`;
  document.getElementById("repoTitle").textContent = repo.name;
  document.getElementById("repoMeta").textContent =
    `${repo.revision_short || "HEAD"} · ${metrics.parsed_files.toLocaleString()} parsed files · ${metrics.symbols.toLocaleString()} symbols · loaded in ${ov.load_timing_ms} ms`;

  const kpis = [
    {
      label: "Parsed Files",
      value: metrics.parsed_files.toLocaleString(),
      cls: "cyan",
      sub: `${Object.keys(repo.languages || {}).length} languages · ${metrics.indexed_files.toLocaleString()} indexed`,
    },
    {
      label: "Code Graph Symbols",
      value: metrics.symbols.toLocaleString(),
      cls: "ok",
      sub: `${metrics.call_edges.toLocaleString()} calls (${metrics.resolved_calls.toLocaleString()} resolved) · ${metrics.import_edges.toLocaleString()} imports`,
    },
    {
      label: "FCA Concept Lattice",
      value: metrics.fca_concepts.toLocaleString(),
      cls: "accent",
      sub: `coherence ${(fca.functor?.coherence ?? 1).toFixed(3)} · ${metrics.fca_objects.toLocaleString()} objects`,
    },
    {
      label: "Formal Knowledge",
      value: metrics.formal_triples.toLocaleString(),
      cls: "cyan",
      sub: `RDF triples · ${metrics.wiki_sections.toLocaleString()} wiki sections`,
    },
    {
      label: "Arrow Nodes",
      value: metrics.arrow_nodes.toLocaleString(),
      cls: "",
      sub: `${metrics.arrow_fca_tags.toLocaleString()} FCA tags attached`,
    },
    {
      label: "Matched KBs",
      value: `${(knowledge.kbs || []).length}`,
      cls: "ok",
      sub: knowledge.default_kb ? `default: ${knowledge.default_kb}` : "no local KB matched",
    },
  ];
  document.getElementById("kpiGrid").innerHTML = kpis
    .map(
      (k) => `
      <div class="kpi-card">
        <div class="kpi-label">${esc(k.label)}</div>
        <div class="kpi-value ${k.cls}">${esc(k.value)}</div>
        <div class="kpi-sub">${esc(k.sub)}</div>
      </div>`
    )
    .join("");

  const langs = Object.entries(repo.languages || {}).sort((a, b) => b[1] - a[1]);
  document.getElementById("languageStrip").innerHTML = langs
    .map(([lang, cnt]) => `<button class="chip" data-filter-lang="${esc(lang)}">${esc(lang)} (${cnt})</button>`)
    .join("");

  if (!state.selectedModule && module_graph.nodes.length) {
    state.selectedModule = module_graph.nodes[0].id;
  }
  document.getElementById("moduleCountBadge").textContent =
    `${module_graph.shown_modules}/${module_graph.total_modules} modules · ${module_graph.edges.length} edges`;
  renderModuleDag(module_graph);
  renderModuleInspector(module_graph, state.selectedModule);

  document.getElementById("artifactChecklist").innerHTML = artifacts
    .map(
      (a) => `
      <div class="check-row">
        <span>${esc(a.path)}</span>
        <span class="badge ${a.present ? "badge-ok" : "badge-danger"}">${a.present ? "OK" : "MISSING"}</span>
      </div>`
    )
    .join("");

  const missingAll = (artifacts || []).filter((a) => !a.present);
  const artBadge = document.getElementById("artifactSummaryBadge");
  if (artBadge) {
    artBadge.className = `badge ${missingAll.length ? "badge-danger" : "badge-ok"}`;
    artBadge.textContent = missingAll.length ? `${missingAll.length} MISSING` : `All ${(artifacts || []).length} OK`;
  }
  const artDisc = document.getElementById("disclosureArtifacts");
  if (artDisc && missingAll.length) artDisc.open = true;

  const coreMissing = (artifacts || []).filter(
    (a) =>
      !a.present &&
      (a.path.includes("index.json") ||
        a.path.includes("query-cache.json") ||
        a.path.includes("lattice.json") ||
        a.path.includes("formal.nq"))
  );
  const bootBanner = document.getElementById("bootstrapBanner");
  if (bootBanner) {
    if (coreMissing.length) {
      bootBanner.style.display = "flex";
      document.getElementById("bootstrapBannerText").innerHTML =
        `Missing ${coreMissing.length} core export(s): <code>${coreMissing.map((a) => esc(a.path.split("/").pop())).join(", ")}</code> — build them in-process right now.`;
    } else {
      bootBanner.style.display = "none";
    }
  }

  if (audit) renderAuditPanel(audit);

  renderHotspotList("fanInList", (hotspots.fan_in || []).slice(0, 5), "fan_in", "callers", "");
  renderHotspotList("fanOutList", (hotspots.fan_out || []).slice(0, 5), "fan_out", "callees", "fanout");

  document.getElementById("symbolModuleFilter").innerHTML =
    `<option value="">All modules</option>` +
    module_graph.nodes.map((n) => `<option value="${esc(n.id)}">${esc(n.id)} (${n.symbol_count})</option>`).join("");
  document.getElementById("symbolLangFilter").innerHTML =
    `<option value="">All languages</option>` +
    langs.map(([lang, cnt]) => `<option value="${esc(lang)}">${esc(lang)} (${cnt})</option>`).join("");
  document.getElementById("spotlightChips").innerHTML = hotspots.spotlights
    .map((s) => `<button type="button" class="chip" data-open-symbol="${esc(s.id)}">${esc(s.name)}</button>`)
    .join("");

  renderFcaOverview(fca, metrics);
  renderKnowledgeOverview(knowledge, fca);
  if (ov.boundaries) {
    state.boundaryRules = ov.boundaries.rules || [];
    renderBoundaries(ov.boundaries);
  }

  // Pre-fill Path Finder placeholders with real repo symbols
  updateSymbolSuggestions(state.symbols);
  if (hotspots.fan_out.length && hotspots.fan_in.length) {
    const fromIn = document.getElementById("pathFromInput");
    const toIn = document.getElementById("pathToInput");
    if (fromIn && !fromIn.value) fromIn.value = hotspots.fan_out[0].qual_name;
    if (toIn && !toIn.value) toIn.value = hotspots.fan_in[0].qual_name;
  }
}

/* ==================== BOUNDARY GUARDRAILS ==================== */

function renderBoundaries(b) {
  const badge = document.getElementById("boundaryStatusBadge");
  if (!b.rule_count) {
    badge.className = "badge badge-neutral";
    badge.textContent = "0 rules";
  } else if (b.passed) {
    badge.className = "badge badge-ok";
    badge.textContent = `${b.rule_count} rules · 0 violations`;
  } else {
    badge.className = "badge badge-danger";
    badge.textContent = `${b.violation_count} VIOLATION(S)`;
  }

  document.getElementById("boundaryRulesChips").innerHTML = (b.rules || [])
    .map(
      (r, idx) =>
        `<button type="button" class="chip" data-remove-boundary="${idx}" title="Click to remove rule">✕ forbid ${esc(r.from)} → ${esc(r.to)}</button>`
    )
    .join("");

  const vbox = document.getElementById("boundaryViolationsBox");
  const viols = b.violations || [];
  vbox.innerHTML = viols.length
    ? `<div style="margin-top:8px;display:flex;flex-direction:column;gap:5px">${viols
        .map(
          (v) => `
          <div class="check-row" style="border-color:var(--rose);background:var(--rose-bg)">
            <span><strong>${esc(v.source)} → ${esc(v.target)}</strong> (${v.import_count} imports · rule <code>${esc(v.rule)}</code>)</span>
            <span class="muted">${esc((v.sample_files || []).slice(0, 2).join(", "))}</span>
          </div>`
        )
        .join("")}</div>`
    : "";
}

async function applyBoundaryRules(rules) {
  state.boundaryRules = rules;
  const res = await fetchJson("/api/boundaries", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ rules }),
  });
  renderBoundaries(res);
  const ov = await fetchJson("/api/overview");
  state.overview = ov;
  renderModuleDag(ov.module_graph);
  await loadSignals();
  return res;
}

/* ==================== SIGNAL TRIAGE (ATTENTION-FIRST DIRECT FEED) ==================== */

function renderAttentionItem(item) {
  const tgt = item.target || {};
  let navBtn = "";
  if (tgt.symbol) {
    navBtn = `<button type="button" class="btn btn-sm" data-open-symbol="${esc(tgt.symbol)}">Inspect Symbol</button>`;
  } else if (tgt.conceptId) {
    navBtn = `<button type="button" class="btn btn-sm" data-open-concept="${esc(tgt.conceptId)}">Open Concept</button>`;
  } else if (tgt.path) {
    navBtn = `<button type="button" class="btn btn-sm" data-source-path="${esc(tgt.path)}" data-source-line="${tgt.line || 1}">Open Source</button>`;
  } else if (tgt.tab && tgt.tab !== "overview") {
    navBtn = `<button type="button" class="btn btn-sm" data-jump-tab="${esc(tgt.tab)}">Open View</button>`;
  }
  const sevBadge =
    item.severity === "red_alert"
      ? `<span class="badge badge-danger">RED ALERT</span>`
      : item.severity === "warning"
        ? `<span class="badge badge-warn">WARNING</span>`
        : `<span class="badge badge-ok">NEXT STEP</span>`;
  const toolName = item.recommended_tool?.name || "";
  if (item.id) signalItemsById.set(item.id, item);
  return `
    <div class="attention-item ${esc(item.severity)}">
      <div class="attention-body">
        <div class="attention-title-row">
          ${sevBadge}
          <span class="attention-title">${esc(item.title)}</span>
        </div>
        <div class="attention-evidence">${esc(item.evidence)}</div>
        <div class="attention-directive">${esc(item.agent_instruction).replace(/`([^`]+)`/g, "<code>$1</code>")}</div>
      </div>
      <div class="attention-cta">
        <button type="button" class="btn btn-primary btn-sm" data-solve-signal="${esc(item.id || "")}">Solve with Claude</button>
        ${navBtn}
        ${toolName ? `<button type="button" class="chip" data-select-webmcp-jump="${esc(toolName)}" title="Open in WebMCP Tool Invoker">${esc(toolName)}</button>` : ""}
      </div>
    </div>`;
}

function renderSignalFeed() {
  const data = lastSignals;
  const feed = document.getElementById("signalFeed");
  if (!data || !feed) return;
  const reds = data.red_alerts || [];
  const warns = data.warnings || [];
  const insts = data.instructions || [];
  const f = signalSeverityFilter;

  document.querySelectorAll("[data-signal-filter]").forEach((btn) => {
    btn.setAttribute("aria-pressed", String(btn.dataset.signalFilter === f));
  });

  signalItemsById.clear();
  const blocks = [];
  if (reds.length && (f === "all" || f === "red_alert")) {
    blocks.push(`<div class="attention-group-label">Blocking Issues (Stop / Fix First)</div>`);
    blocks.push(...reds.map(renderAttentionItem));
  }
  if (warns.length && (f === "all" || f === "warning")) {
    blocks.push(`<div class="attention-group-label">Anomalies &amp; Drift to Verify</div>`);
    blocks.push(...warns.map(renderAttentionItem));
  }
  if (insts.length && (f === "all" || f === "instruction")) {
    blocks.push(`<div class="attention-group-label">Recommended Next Actions</div>`);
    blocks.push(...insts.map(renderAttentionItem));
  }
  feed.innerHTML = blocks.length
    ? blocks.join("")
    : `<div class="muted" style="padding:8px 0">No signals in this filter tier.</div>`;
}

async function loadSignals(signal = null) {
  const data = await fetchJson("/api/signals", signal ? { signal } : {});
  lastSignals = data;
  const c = data.counts || {};
  const reds = data.red_alerts || [];
  const warns = data.warnings || [];
  const insts = data.instructions || [];

  const card = document.getElementById("signalTriageCard");
  if (card) {
    card.className = `verdict-hero ${reds.length ? "verdict-red" : warns.length ? "verdict-warn" : "verdict-clear"}`;
  }

  const statusBadge = document.getElementById("signalStatusBadge");
  if (statusBadge) {
    statusBadge.className = `badge ${reds.length ? "badge-danger" : warns.length ? "badge-warn" : "badge-ok"}`;
    statusBadge.textContent = `${data.status} · ${data.timing_ms} ms`;
  }

  const rc = document.getElementById("signalRedCount");
  const wc = document.getElementById("signalWarnCount");
  const ic = document.getElementById("signalInstCount");
  if (rc) rc.textContent = String(c.red_alerts || 0);
  if (wc) wc.textContent = String(c.warnings || 0);
  if (ic) ic.textContent = String(c.instructions || 0);

  const rPill = document.getElementById("signalRedPill");
  const wPill = document.getElementById("signalWarnPill");
  if (rPill) rPill.style.display = reds.length ? "inline-flex" : "none";
  if (wPill) wPill.style.display = warns.length ? "inline-flex" : "none";
  if ((signalSeverityFilter === "red_alert" && !reds.length) || (signalSeverityFilter === "warning" && !warns.length)) {
    signalSeverityFilter = "all";
  }

  const alertTotal = reds.length + warns.length;
  const tabAlerts = document.getElementById("tabCountAlerts");
  if (tabAlerts) {
    tabAlerts.style.display = alertTotal > 0 ? "inline-block" : "none";
    tabAlerts.textContent = String(alertTotal);
  }

  const headline = document.getElementById("verdictHeadline");
  const sub = document.getElementById("verdictSub");
  if (headline && sub) {
    if (reds.length) {
      headline.textContent = `${reds.length} Red Alert${reds.length === 1 ? "" : "s"} require attention before proceeding`;
      sub.textContent = `Top blocker: ${reds[0].title}${warns.length ? ` · Plus ${warns.length} warning(s) to verify.` : ""}`;
    } else if (warns.length) {
      headline.textContent = `${warns.length} Warning${warns.length === 1 ? "" : "s"} deserve review before shipping`;
      sub.textContent = `0 blocking Red Alerts · Top check: ${warns[0].title}`;
    } else {
      headline.textContent = "All clear — 0 Red Alerts, 0 boundary violations";
      sub.textContent = "No blocking anomalies detected in the current snapshot. Recommended next steps are listed below.";
    }
  }

  renderSignalFeed();
  return data;
}

/* ==================== FACETS & LINEAGE ==================== */

async function loadFacets(kind = "", qOverride = null) {
  const input = document.getElementById("facetSearchInput");
  if (qOverride !== null && input) input.value = qOverride;
  const q = input ? input.value.trim() : "";
  const params = new URLSearchParams();
  if (kind) params.set("kind", kind);
  if (q) params.set("q", q);
  const data = await fetchJson(`/api/facets?${params}`);
  const c = data.counts || {};
  const totalFacets = (c.env_vars || 0) + (c.api_routes || 0) + (c.redis_keys || 0) + (c.cartridges || 0);
  const fBadge = document.getElementById("tabCountFacets");
  if (fBadge) {
    if (totalFacets > 0) {
      fBadge.style.display = "inline-block";
      fBadge.textContent = String(totalFacets);
    } else {
      fBadge.style.display = "none";
    }
  }

  document.getElementById("facetsKpiGrid").innerHTML = [
    { label: "Environment Vars", value: `${c.env_vars || 0}`, cls: "cyan", sub: "indexed env references" },
    { label: "HTTP API Routes", value: `${c.api_routes || 0}`, cls: "accent", sub: "discovered endpoints" },
    { label: "Redis Keys", value: `${c.redis_keys || 0}`, cls: "ok", sub: "cache / keyspace patterns" },
    { label: "Cartridges", value: `${c.cartridges || 0}`, cls: "", sub: "domain modules under cartridges/" },
  ]
    .map(
      (k) => `
      <div class="kpi-card">
        <div class="kpi-label">${esc(k.label)}</div>
        <div class="kpi-value ${k.cls}">${esc(k.value)}</div>
        <div class="kpi-sub">${esc(k.sub)}</div>
      </div>`
    )
    .join("");

  const envs = data.env_vars || [];
  renderCappedList(
    "facetEnvList",
    envs,
    6,
    (e) => {
      const first = (e.locations || [])[0] || {};
      return `
        <div class="list-item" data-facet-source="${esc(first.path || "")}" data-facet-line="${first.line || 1}">
          <div class="list-item-top">
            <span class="list-item-title">${esc(e.name)}</span>
            <span class="badge badge-cyan">${e.occurrences} refs</span>
          </div>
          <div class="list-item-sub">${esc((e.locations || []).slice(0, 3).map((l) => `${l.path}:${l.line}`).join(" · "))}</div>
        </div>`;
    },
    "No matching environment variables indexed."
  );

  const routes = data.api_routes || [];
  renderCappedList(
    "facetRouteList",
    routes,
    6,
    (r) => `
      <div class="list-item" data-facet-source="${esc(r.path)}" data-facet-line="${r.line}">
        <div class="list-item-top">
          <span class="list-item-title">${esc(r.route)}</span>
          <span class="badge badge-accent">${esc(r.method)}</span>
        </div>
        <div class="list-item-sub">${esc(r.module)} · ${esc(r.path)}:${r.line}</div>
      </div>`,
    "No HTTP routes indexed in this repository."
  );

  const rks = data.redis_keys || [];
  const carts = data.cartridges || [];
  const combined = [
    ...carts.map((ct) => ({ kind: "cart", ct })),
    ...rks.map((rk) => ({ kind: "rk", rk })),
  ];
  renderCappedList(
    "facetRedisCartList",
    combined,
    6,
    (row) => {
      if (row.kind === "cart") {
        const ct = row.ct;
        return `
          <div class="list-item">
            <div class="list-item-top">
              <span class="list-item-title">cartridge:${esc(ct.name)}</span>
              <span class="badge badge-ok">${ct.file_count} files</span>
            </div>
            <div class="list-item-sub">${esc(ct.root)}</div>
          </div>`;
      }
      const rk = row.rk;
      const first = (rk.locations || [])[0] || {};
      return `
        <div class="list-item" data-facet-source="${esc(first.path || "")}" data-facet-line="${first.line || 1}">
          <div class="list-item-top">
            <span class="list-item-title">${esc(rk.name)}</span>
            <span class="badge badge-neutral">${rk.occurrences} refs</span>
          </div>
          <div class="list-item-sub">${esc(first.path || "")}:${first.line || 1}</div>
        </div>`;
    },
    "No Redis keys or cartridges indexed."
  );

  return data;
}

/* ==================== SPATIAL PIN & LIVE SSE ==================== */

async function highlightFinding({ note, severity = "info", symbol, conceptId, path, line }) {
  let target = "observatory";
  if (symbol) {
    await openSymbol(symbol, true);
    target = symbol;
  } else if (conceptId) {
    await openConcept(conceptId, true);
    target = conceptId;
  } else if (path) {
    switchTab("graph");
    const src = await fetchJson(`/api/source?path=${encodeURIComponent(path)}&line=${encodeURIComponent(String(line || 1))}`);
    renderSourceWindow(src);
    target = `${path}:${line || 1}`;
  }
  const banner = document.getElementById("agentPinBanner");
  banner.style.display = "flex";
  banner.className = `agent-pin-banner ${severity === "warn" ? "warn" : severity === "critical" ? "critical" : ""}`;
  const sevBadge = document.getElementById("agentPinSeverity");
  sevBadge.className = `badge ${severity === "critical" ? "badge-danger" : severity === "warn" ? "badge-warn" : "badge-cyan"}`;
  sevBadge.textContent = `AGENT PIN · ${severity.toUpperCase()}`;
  document.getElementById("agentPinTarget").textContent = target;
  document.getElementById("agentPinNote").textContent = note;
  return { severity, target, note };
}

function connectSse() {
  if (sseSource) {
    sseSource.close();
    sseSource = null;
  }
  if (typeof EventSource === "undefined") return;
  const pill = document.getElementById("ssePill");
  sseSource = new EventSource("/api/events");
  sseSource.onmessage = (ev) => {
    try {
      const msg = JSON.parse(ev.data);
      if (msg.type === "connected") {
        pill.textContent = "LIVE · SSE";
      } else if (msg.type === "fs_change") {
        pill.classList.add("pulse");
        pill.textContent = `CHANGED · ${(msg.path || "").split("/").pop()}`;
        loadDiffImpact();
        loadSignals();
        setTimeout(() => {
          pill.classList.remove("pulse");
          pill.textContent = "LIVE · SSE";
        }, 2500);
      }
    } catch {
      /* ignore keepalive */
    }
  };
}

async function loadRepos() {
  const data = await fetchJson("/api/repos");
  const sel = document.getElementById("repoSwitcher");
  if ((data.repos || []).length > 1) {
    sel.style.display = "inline-block";
    sel.innerHTML = data.repos
      .map((r) => `<option value="${esc(r.slug)}" ${r.active ? "selected" : ""}>repo: ${esc(r.slug)}</option>`)
      .join("");
  } else {
    sel.style.display = "none";
  }
}

/* ==================== VIEW 1B: DIFF RADAR ==================== */

let lastDiffContext = "";

async function loadDiffImpact() {
  const data = await fetchJson("/api/diff-impact");
  lastDiffContext = data.agent_context_markdown || "";
  const c = data.counts || {};

  document.getElementById("diffKpiGrid").innerHTML = [
    { label: "Modified Files", value: `${c.modified || 0}`, cls: c.modified ? "cyan" : "ok", sub: data.clean ? "working tree clean" : `computed in ${data.timing_ms} ms` },
    { label: "1-Hop Importers", value: `${c.hop1_importers || 0}`, cls: c.hop1_importers ? "accent" : "", sub: "direct downstream files" },
    { label: "2-Hop Importers", value: `${c.hop2_importers || 0}`, cls: "", sub: "transitive downstream files" },
    { label: "Missing Co-Edits", value: `${c.missing_coedits || 0}`, cls: c.missing_coedits ? "warn" : "ok", sub: "historical playbook partners" },
    { label: "Recommended Tests", value: `${c.affected_tests || 0}`, cls: "ok", sub: "tests in blast radius or co-edits" },
  ]
    .map(
      (k) => `
      <div class="kpi-card">
        <div class="kpi-label">${esc(k.label)}</div>
        <div class="kpi-value ${k.cls === "warn" ? "" : k.cls}" style="${k.cls === "warn" ? "color:var(--amber)" : ""}">${esc(k.value)}</div>
        <div class="kpi-sub">${esc(k.sub)}</div>
      </div>`
    )
    .join("");

  const mods = data.modified_files || [];
  const diffBadge = document.getElementById("tabCountDiff");
  if (diffBadge) {
    if (mods.length > 0) {
      diffBadge.style.display = "inline-block";
      diffBadge.textContent = String(mods.length);
    } else {
      diffBadge.style.display = "none";
    }
  }
  renderCappedList(
    "diffModifiedList",
    mods,
    6,
    (m) => `
      <div class="list-item">
        <div class="list-item-top">
          <span class="list-item-title">${esc(m.path)}</span>
          <span class="badge badge-cyan">${esc(m.status || "M")}</span>
        </div>
        <div class="list-item-sub">${esc(m.module)} · ${m.symbol_count} symbols</div>
      </div>`,
    "Working tree is clean — edit any tracked file and click Refresh Diff to see its blast radius."
  );

  const coedits = data.missing_coedits || [];
  renderCappedList(
    "diffCoeditsList",
    coedits,
    6,
    (ce) => `
      <div class="list-item">
        <div class="list-item-top">
          <span class="list-item-title">${esc(ce.path)}</span>
          <span class="badge ${ce.is_test ? "badge-ok" : "badge-warn"}">co-edited ${ce.co_edit_score}×</span>
        </div>
        <div class="list-item-sub">triggered by: ${esc((ce.triggered_by || []).join(", "))}</div>
      </div>`,
    "No missing historical co-edit partners detected for current diff."
  );

  const imps = [...(data.hop1_importers || []), ...(data.hop2_importers || [])];
  document.getElementById("diffImportersCount").textContent = `${imps.length} downstream files`;
  renderCappedList(
    "diffImportersList",
    imps,
    8,
    (imp) => `
      <div class="list-item">
        <div class="list-item-top">
          <span class="list-item-title">${esc(imp.path)}</span>
          <span class="badge ${imp.hop === 1 ? "badge-accent" : "badge-neutral"}">hop ${imp.hop}</span>
        </div>
        <div class="list-item-sub">${esc(imp.module)} · imports ${esc((imp.via || []).join(", "))}</div>
      </div>`,
    "No downstream importers affected by current uncommitted changes."
  );

  const tests = data.affected_tests || [];
  document.getElementById("diffTestsCount").textContent = `${tests.length} tests`;
  document.getElementById("diffTestsList").innerHTML = tests.length
    ? tests.map((t) => `<span class="attr-tag decl">${esc(t)}</span>`).join("")
    : `<span class="muted">No specific test files flagged.</span>`;
  document.getElementById("diffContextPreview").textContent = lastDiffContext || "Working tree clean.";

  return data;
}

/* ==================== MULTI-HOP CALL PATH FINDER ==================== */

async function findCallPath(fromArg, toArg, maxDepth = 8) {
  const fromEl = document.getElementById("pathFromInput");
  const toEl = document.getElementById("pathToInput");
  if (fromArg !== undefined) fromEl.value = fromArg;
  if (toArg !== undefined) toEl.value = toArg;
  const from = fromEl.value.trim();
  const to = toEl.value.trim();
  const meta = document.getElementById("pathFinderMeta");
  const box = document.getElementById("pathResultBox");
  meta.textContent = "Running BFS…";

  const data = await fetchJson(
    `/api/graph/path?from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}&max_depth=${maxDepth}`
  );
  if (data.error) {
    meta.textContent = "Not found";
    box.innerHTML = `<span style="color:var(--rose)">${esc(data.error)}</span>`;
    return data;
  }
  if (!data.found) {
    meta.textContent = `No path (≤ ${data.max_depth} hops · ${data.timing_ms} ms)`;
    box.innerHTML = `<span class="muted">No forward or reverse call chain found within depth ${data.max_depth} between <code>${esc(data.source?.qual_name)}</code> and <code>${esc(data.target?.qual_name)}</code>.</span>`;
    return data;
  }

  meta.textContent = `${data.direction} · ${data.hop_count} hop(s) · ${data.timing_ms} ms`;
  lastPathMarkdown =
    `### Call Path (${data.direction}, ${data.hop_count} hops)\n` +
    (data.hops || [])
      .map((h, i) => `${i + 1}. \`${h.qual_name}\` (${h.module} · \`${h.path}:${h.line}\`)`)
      .join("\n");
  box.innerHTML = `
    <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;margin-bottom:8px;flex-wrap:wrap">
      <span class="badge ${data.direction === "forward" ? "badge-ok" : "badge-warn"}">${esc(data.direction.toUpperCase())} PATH (${data.hop_count} HOPS)</span>
      <button type="button" class="btn btn-sm" id="btnCopyPathChain">Copy Chain</button>
    </div>
    <div class="path-chain">
      ${(data.hops || [])
        .map(
          (h, idx) => `
          ${idx > 0 ? `<span class="path-arrow">──▶</span>` : ""}
          <button type="button" class="path-hop" data-open-symbol="${esc(h.id)}">
            <strong>${esc(h.qual_name)}</strong>
            <span class="muted">${esc(h.module)} · ${esc(h.path.split("/").pop())}:${h.line}</span>
          </button>`
        )
        .join("")}
    </div>`;
  return data;
}

/* ==================== FCA INSIGHT LENSES ==================== */

const docs = documentationQueue({ esc, getRepo: () => state.overview?.repo, showToast });

async function loadFcaInsights() {
  const data = await docs.load();
  if (!data) return {};
  const tangled = data.tangled_files || [];
  const twins = data.structural_twins || [];

  document.getElementById("fcaTangledBadge").textContent = `${tangled.length}`;
  renderCappedList(
    "fcaTangledList",
    tangled,
    4,
    (t) => `
      <div class="list-item" data-open-concept="${esc(t.concept_id)}">
        <div class="list-item-top">
          <span class="list-item-title">${esc(t.path.split("/").pop())}</span>
          <span class="badge badge-accent">score ${t.tangle_score}</span>
        </div>
        <div class="list-item-sub">${esc(t.module)} · ${t.intent_breadth} intents · ${t.total_fan_out} fan-out</div>
      </div>`,
    "No tangled high-intent files flagged."
  );

  document.getElementById("fcaTwinsBadge").textContent = `${twins.length}`;
  renderCappedList(
    "fcaTwinsList",
    twins,
    4,
    (tw) => `
      <div class="list-item" data-open-concept="${esc(tw.concept_id)}">
        <div class="list-item-top">
          <span class="list-item-title">${esc((tw.modules || []).join(" ↔ "))}</span>
          <span class="badge badge-cyan">${tw.intent_count} attrs</span>
        </div>
        <div class="list-item-sub">${esc((tw.files || []).slice(0, 2).map((f) => f.split("/").pop()).join(" · "))}</div>
      </div>`,
    "No cross-module structural twins detected."
  );

  return data;
}

function renderAuditPanel(audit) {
  document.getElementById("auditTimingSub").innerHTML =
    `Live <code>leio-code doctor all</code> · ${audit.doctor_count} doctors · ${audit.timing_ms} ms`;
  const badge = document.getElementById("auditBadge");
  badge.className = audit.passed ? "badge badge-ok" : "badge badge-warn";
  badge.textContent = audit.passed ? "PASSED · 0 WARN" : `${audit.warning_count} WARNINGS`;
  document.getElementById("doctorList").innerHTML = audit.doctors
    .map(
      (d) => `
      <div class="doctor-row" title="${esc(d.summary)}">
        <span class="doctor-name">
          <span class="doctor-dot ${d.warning_count > 0 ? "warn" : ""}"></span>
          <span>${esc(d.doctor)}</span>
        </span>
        <span class="muted">${d.warning_count}w · ${d.timing_ms}ms</span>
      </div>`
    )
    .join("");
}

function renderDeadCode(deadPayload) {
  lastDeadCodePayload = deadPayload;
  const items = deadPayload.items || [];
  const total = deadPayload.total ?? items.length;
  const reviewItems = items.filter((x) => x.category === "review");
  const showAll = Boolean(document.getElementById("toggleAllDeadCode")?.checked);
  const shown = showAll ? items.slice(0, 40) : reviewItems.slice(0, 30);

  const badge = document.getElementById("deadCodeCountBadge");
  if (badge) {
    badge.className = `badge ${reviewItems.length ? "badge-warn" : "badge-ok"}`;
    badge.textContent = reviewItems.length
      ? `${reviewItems.length} to review (${total.toLocaleString()} total)`
      : `0 anomalies (${total.toLocaleString()} expected entrypoints)`;
  }
  const disc = document.getElementById("disclosureAudit");
  if (disc) disc.open = true;

  const badgeMap = {
    test: "badge-neutral",
    "ffi-export": "badge-cyan",
    "cli-entry": "badge-accent",
    "framework-hook": "badge-accent",
    "script-tool": "badge-neutral",
    review: "badge-warn",
  };
  document.getElementById("deadCodeBody").innerHTML = shown.length
    ? shown
        .map(
          (item) => `
          <tr>
            <td><button class="link-btn" data-open-symbol="${esc(item.id || item.qual_name)}">${esc(item.qual_name)}</button></td>
            <td class="mono">${esc(item.module)}</td>
            <td class="mono muted">${esc(item.path)}:${item.line}</td>
            <td><span class="badge ${badgeMap[item.category] || "badge-neutral"}">${esc(item.category)}</span></td>
            <td class="muted">${esc(item.reason)}</td>
          </tr>`
        )
        .join("")
    : `<tr><td colspan="5" class="muted">${
        !showAll && items.length
          ? `0 dead production anomalies — all ${total.toLocaleString()} zero-caller symbols are expected test, FFI, CLI, or framework entrypoints. Check "Include expected entrypoints" above to inspect them.`
          : "No dead-code candidates found."
      }</td></tr>`;
}

function renderModuleDag(mg) {
  const outer = mg.nodes.filter((n) => !n.is_core);
  const core = mg.nodes.filter((n) => n.is_core);
  const topRow = outer.length ? outer : mg.nodes.slice(0, Math.ceil(mg.nodes.length / 2));
  const botRow = core.length ? core : mg.nodes.slice(topRow.length);

  const W = 920;
  const H = 310;
  const boxH = 54;
  const pos = {};

  const layoutBand = (items, y) => {
    if (!items.length) return;
    const bw = Math.min(160, Math.max(105, Math.floor((W - 44 - (items.length - 1) * 12) / items.length)));
    const totalW = items.length * bw + (items.length - 1) * 12;
    const startX = (W - totalW) / 2;
    items.forEach((n, idx) => {
      pos[n.id] = { x: startX + idx * (bw + 12), y, w: bw };
    });
  };
  layoutBand(topRow, 42);
  layoutBand(botRow, 204);

  const edgeSvg = mg.edges
    .map((e) => {
      const a = pos[e.source];
      const b = pos[e.target];
      if (!a || !b) return "";
      const x1 = a.x + a.w / 2;
      const x2 = b.x + b.w / 2;
      const highlight = e.source === state.selectedModule || e.target === state.selectedModule;
      const stroke = e.is_violation ? "var(--rose)" : highlight ? "var(--cyan)" : "var(--svg-edge-muted)";
      const baseW = Math.min(3.2, 1.0 + Math.log2(1 + (e.import_count || 1)) * 0.42);
      const sw = e.is_violation ? 2.8 : highlight ? Math.max(2.2, baseW) : baseW;
      let d;
      if (a.y === b.y) {
        const arcY = a.y > 150 ? a.y + boxH + 26 : a.y - 24;
        const py = a.y > 150 ? a.y + boxH : a.y;
        d = `M ${x1} ${py} Q ${(x1 + x2) / 2} ${arcY} ${x2} ${py}`;
      } else {
        const y1 = a.y < b.y ? a.y + boxH : a.y;
        const y2 = a.y < b.y ? b.y : b.y + boxH;
        const my = (y1 + y2) / 2;
        d = `M ${x1} ${y1} C ${x1} ${my}, ${x2} ${my}, ${x2} ${y2}`;
      }
      const tip = `${e.source} -> ${e.target}: ${e.import_count} resolved import(s)${e.is_violation ? " [BOUNDARY VIOLATION]" : ""}`;
      return `<path d="${d}" fill="none" stroke="${stroke}" stroke-width="${sw.toFixed(2)}" marker-end="url(#mod-arrow-${highlight ? "cyan" : "muted"})"><title>${esc(tip)}</title></path>`;
    })
    .join("");

  const nodesSvg = mg.nodes
    .map((n) => {
      const p = pos[n.id];
      if (!p) return "";
      const selected = n.id === state.selectedModule;
      const fill = n.is_core ? "var(--emerald-bg)" : "var(--indigo-bg)";
      const stroke = selected ? "var(--cyan)" : n.is_core ? "var(--emerald)" : "var(--indigo)";
      return `
        <g class="svg-node" data-module="${esc(n.id)}">
          <title>${esc(n.id)} (${esc(n.tier)} · ${esc(n.primary_language)} · ${n.file_count} files · ${n.symbol_count} symbols)</title>
          <rect x="${p.x}" y="${p.y}" width="${p.w}" height="${boxH}" rx="9" fill="${fill}" stroke="${stroke}" stroke-width="${selected ? 2.2 : 1.3}" />
          <text x="${p.x + p.w / 2}" y="${p.y + 23}" text-anchor="middle" fill="var(--svg-text)" font-family="var(--font-mono)" font-size="12" font-weight="700">${esc(shortLabel(n.id, n.id, 17))}</text>
          <text x="${p.x + p.w / 2}" y="${p.y + 41}" text-anchor="middle" fill="var(--svg-sub)" font-family="var(--font-mono)" font-size="11">${n.file_count}f · ${n.symbol_count} sym</text>
        </g>`;
    })
    .join("");

  const stage = document.getElementById("moduleDagStage");
  stage.innerHTML = `
    <svg viewBox="0 0 ${W} ${H}">
      <defs>
        <marker id="mod-arrow-muted" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="5" markerHeight="5" orient="auto-start-reverse">
          <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--svg-edge-muted)" />
        </marker>
        <marker id="mod-arrow-cyan" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
          <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--cyan)" />
        </marker>
      </defs>
      <text x="16" y="24" fill="var(--indigo)" font-family="var(--font-mono)" font-size="11.5" font-weight="700">APPLICATION / OUTER MODULES</text>
      <line x1="16" y1="158" x2="${W - 16}" y2="158" stroke="var(--border-strong)" stroke-dasharray="6 5" stroke-width="1.2" />
      <text x="16" y="192" fill="var(--emerald)" font-family="var(--font-mono)" font-size="11.5" font-weight="700">CORE / HIGH FAN-IN FOUNDATION MODULES</text>
      ${edgeSvg}
      ${nodesSvg}
    </svg>`;

  stage.querySelectorAll("[data-module]").forEach((el) => {
    el.addEventListener("click", () => {
      state.selectedModule = el.dataset.module;
      renderModuleDag(mg);
      renderModuleInspector(mg, state.selectedModule);
    });
  });
  applyStageZoom("moduleDagStage");
}

function renderModuleInspector(mg, modId) {
  const node = mg.nodes.find((n) => n.id === modId);
  const el = document.getElementById("moduleInspector");
  if (!node) {
    el.innerHTML = `<span class="muted">Select a module zone above.</span>`;
    return;
  }
  el.innerHTML = `
    <div style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap">
      <div>
        <strong class="mono" style="font-size:15px">${esc(node.id)}</strong>
        <span class="badge ${node.is_core ? "badge-ok" : "badge-accent"}" style="margin-left:8px">${esc(node.tier)}</span>
        <span class="badge badge-neutral" style="margin-left:6px">${esc(node.primary_language)}</span>
      </div>
      <div class="mono muted" style="font-size:13.5px">
        depends_on: [${node.depends_on.map(esc).join(", ") || "none"}] · depended_by: [${node.depended_by.map(esc).join(", ") || "none"}]
      </div>
    </div>
    <div class="crate-file-grid">
      ${node.files
        .slice(0, 12)
        .map(
          (f) => `
          <div class="crate-file-pill" data-filter-module="${esc(node.id)}">
            <span>${esc(shortLabel(f.path, f.path, 34))}</span>
            <span class="muted">${f.symbol_count} sym</span>
          </div>`
        )
        .join("")}
    </div>`;

  el.querySelectorAll("[data-filter-module]").forEach((pill) => {
    pill.addEventListener("click", () => {
      document.getElementById("symbolModuleFilter").value = pill.dataset.filterModule;
      switchTab("graph");
      loadSymbols();
    });
  });
}

function renderHotspotList(containerId, items, metricKey, unit, barClass) {
  const maxVal = Math.max(1, ...items.map((x) => x[metricKey] || 0));
  const box = document.getElementById(containerId);
  box.innerHTML = items
    .map((item) => {
      const val = item[metricKey] || 0;
      const pct = Math.max(4, Math.round((val / maxVal) * 100));
      return `
        <div class="hotspot-row" data-open-symbol="${esc(item.id)}">
          <div class="hotspot-top">
            <div>
              <span class="hotspot-name">${esc(shortLabel(item.qual_name, item.qual_name, 34))}</span>
              <span class="badge badge-accent" style="margin-left:6px">${esc(item.module)}</span>
            </div>
            <span class="mono" style="font-weight:650">${val} <span class="muted">${unit}</span></span>
          </div>
          <div class="hotspot-path">${esc(item.path)}:${item.line}</div>
          <div class="bar-track"><div class="bar-fill ${barClass}" style="width:${pct}%"></div></div>
        </div>`;
    })
    .join("");
  hydrateInteractiveA11y(box);
}

/* ==================== VIEW 2: CALL GRAPH ==================== */

async function loadSymbols(overrides = null) {
  if (overrides) {
    if (overrides.q !== undefined) document.getElementById("symbolSearch").value = overrides.q;
    if (overrides.module !== undefined) document.getElementById("symbolModuleFilter").value = overrides.module;
    if (overrides.language !== undefined) document.getElementById("symbolLangFilter").value = overrides.language;
    if (overrides.sort !== undefined) document.getElementById("symbolSort").value = overrides.sort;
  }
  const params = new URLSearchParams({
    q: document.getElementById("symbolSearch").value,
    module: document.getElementById("symbolModuleFilter").value,
    language: document.getElementById("symbolLangFilter").value,
    sort: document.getElementById("symbolSort").value,
    limit: String(overrides?.limit || 100),
  });
  const data = await fetchJson(`/api/symbols?${params}`);
  state.symbols = data.items;
  updateSymbolSuggestions(data.items);
  document.getElementById("symbolTotalLabel").textContent = `${data.total.toLocaleString()} matches`;

  renderCappedList(
    "symbolList",
    data.items,
    10,
    (s) => `
      <div class="list-item ${s.id === state.selectedSymbolId ? "selected" : ""}" data-open-symbol="${esc(s.id)}">
        <div class="list-item-top">
          <span class="list-item-title">${esc(s.qual_name)}</span>
          <span class="mono muted">↓${s.fan_in} ↑${s.fan_out}</span>
        </div>
        <div class="list-item-sub">${esc(s.module)} · ${esc(s.path.split("/").pop())}:${s.line}</div>
      </div>`,
    "No symbols match the current filter."
  );
  return data;
}

async function openSymbol(symbolId, focusTab = false) {
  if (focusTab) switchTab("graph");
  state.selectedSymbolId = symbolId;
  const detail = await fetchJson(`/api/symbol?id=${encodeURIComponent(symbolId)}`);
  if (detail.error) return detail;

  const { symbol, total_callers, total_callees, callers, callees, callsites, source, fca_concept } = detail;
  state.selectedSymbolId = symbol.id;

  document.getElementById("graphSymbolTitle").textContent = symbol.qual_name;
  document.getElementById("graphSymbolMeta").textContent =
    `${symbol.path}:${symbol.line} · ${total_callers} callers · ${total_callees} callees · ${callsites.length} callsites`;
  document.getElementById("graphSymbolBadges").innerHTML = `
    <span class="badge badge-accent">${esc(symbol.module)}</span>
    <span class="badge badge-cyan">${esc(symbol.language || symbol.kind)}</span>`;

  renderCallGraphSvg(symbol, callers, callees, total_callers, total_callees);
  renderSourceWindow(source);
  renderCallsitesAndBridge(callsites, fca_concept);

  document.querySelectorAll("#symbolList .list-item").forEach((el) => {
    el.classList.toggle("selected", el.dataset.openSymbol === symbol.id);
  });
  syncHash();
  return detail;
}

function renderCallGraphSvg(center, callers, callees, totalCallers, totalCallees) {
  const maxLeft = callers.slice(0, 10);
  const maxRight = callees.slice(0, 10);
  const rows = Math.max(1, maxLeft.length, maxRight.length);
  const W = 880;
  const H = Math.max(250, rows * 42 + 64);
  const centerY = H / 2 - 26;
  const centerX = W / 2 - 115;
  const nodeW = 215;
  const nodeH = 32;

  const drawSide = (items, x, isLeft) =>
    items
      .map((item, idx) => {
        const spacing = (H - 54) / Math.max(1, items.length);
        const y = 32 + idx * spacing + (spacing - nodeH) / 2;
        const x1 = isLeft ? x + nodeW : centerX + 230;
        const y1 = isLeft ? y + nodeH / 2 : centerY + 26;
        const x2 = isLeft ? centerX : x;
        const y2 = isLeft ? centerY + 26 : y + nodeH / 2;
        const mx = (x1 + x2) / 2;
        const stroke = isLeft ? "var(--emerald)" : "var(--indigo)";
        const fill = isLeft ? "var(--emerald-bg)" : "var(--indigo-bg)";
        const label = (item.qual_name || item.name || item.id).slice(0, 26);
        return `
          <path d="M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}" fill="none" stroke="${stroke}" stroke-opacity="0.65" stroke-width="1.35" marker-end="url(#cg-arrow)" />
          <g class="svg-node" data-open-symbol="${esc(item.id)}">
            <title>${esc(item.qual_name || item.name || item.id)} (${esc(item.module || "")}${item.path ? ` · ${esc(item.path)}:${item.line || ""}` : ""})</title>
            <rect x="${x}" y="${y}" width="${nodeW}" height="${nodeH}" rx="7" fill="${fill}" stroke="${stroke}" stroke-width="1.2" />
            <text x="${x + 10}" y="${y + 21}" fill="var(--svg-text)" font-family="var(--font-mono)" font-size="12" font-weight="600">${esc(label)}</text>
          </g>`;
      })
      .join("");

  document.getElementById("callGraphStage").innerHTML = `
    <svg viewBox="0 0 ${W} ${H}">
      <defs>
        <marker id="cg-arrow" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
          <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--svg-edge-muted)" />
        </marker>
      </defs>
      <text x="18" y="20" fill="var(--svg-sub)" font-family="var(--font-mono)" font-size="11.5" font-weight="700">CALLERS (${totalCallers}${totalCallers > 10 ? ", top 10" : ""})</text>
      <text x="${W - 233}" y="20" fill="var(--svg-sub)" font-family="var(--font-mono)" font-size="11.5" font-weight="700">CALLEES (${totalCallees}${totalCallees > 10 ? ", top 10" : ""})</text>
      ${drawSide(maxLeft, 18, true)}
      ${drawSide(maxRight, W - 233, false)}
      <g>
        <title>${esc(center.qual_name)} (${esc(center.module)} · ${esc(center.path)}:${center.line} · ${totalCallers} callers · ${totalCallees} callees)</title>
        <rect x="${centerX}" y="${centerY}" width="230" height="54" rx="10" fill="var(--svg-center-fill)" stroke="var(--cyan)" stroke-width="2" />
        <text x="${centerX + 115}" y="${centerY + 23}" text-anchor="middle" fill="var(--svg-center-text)" font-family="var(--font-mono)" font-size="12.5" font-weight="700">${esc(center.qual_name.slice(0, 24))}</text>
        <text x="${centerX + 115}" y="${centerY + 41}" text-anchor="middle" fill="var(--svg-center-sub)" font-family="var(--font-mono)" font-size="11.5" font-weight="600">${esc(center.module)} · line ${center.line}</text>
      </g>
    </svg>`;
  applyStageZoom("callGraphStage");
}

function renderSourceWindow(source) {
  lastSourceLoc = source.path ? `${source.path}:${source.highlight_line}` : "";
  document.getElementById("sourceLocationLabel").textContent = lastSourceLoc;
  const viewer = document.getElementById("sourceViewer");
  if (!source.lines || !source.lines.length) {
    lastSourceText = "";
    viewer.innerHTML = `<div class="muted" style="padding:12px">Source excerpt unavailable.</div>`;
    return;
  }
  lastSourceText = source.lines.map((ln) => ln.text).join("\n");
  viewer.innerHTML = source.lines
    .map(
      (ln) =>
        `<div class="code-line ${ln.num === source.highlight_line ? "hl" : ""}"><span class="code-ln">${ln.num}</span><span class="code-txt">${highlightCodeLine(ln.text)}</span></div>`
    )
    .join("");
}

function renderCallsitesAndBridge(callsites, fcaConcept) {
  document.getElementById("callsitesCountLabel").textContent = `${callsites.length} callsites`;
  const bridge = document.getElementById("symbolFcaBridge");
  if (fcaConcept) {
    bridge.innerHTML = `
      <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap">
        <div>
          <span class="muted">FCA Concept Anchor:</span>
          <button class="link-btn" style="margin-left:6px" data-open-concept="${esc(fcaConcept.id)}">${esc(shortLabel(fcaConcept.id, fcaConcept.id, 46))}</button>
        </div>
        <span class="badge badge-accent">${esc(fcaConcept.family || "fca")}</span>
      </div>`;
  } else {
    bridge.innerHTML = `<span class="muted">No direct FCA concept membership recorded for this file.</span>`;
  }

  renderCappedList(
    "callsitesList",
    callsites,
    8,
    (cs) => {
      const path = cs.path || cs.file || "";
      const line = cs.line || 0;
      const caller = cs.caller_name || cs.caller || cs.symbol || "";
      return `
        <div class="list-item" data-source-path="${esc(path)}" data-source-line="${line}">
          <div class="list-item-top">
            <span class="list-item-title">${esc(caller || path)}</span>
            <span class="mono muted">:${line}</span>
          </div>
          <div class="list-item-sub">${esc(path)}</div>
        </div>`;
    },
    "No indexed callsites."
  );
}

/* ==================== VIEW 3: FCA LATTICE ==================== */

function renderFcaOverview(fca, metrics) {
  document.getElementById("fcaKpiGrid").innerHTML = [
    { label: "Formal Context Objects", value: metrics.fca_objects.toLocaleString(), cls: "cyan", sub: Object.entries(metrics.object_kinds || {}).map(([k, v]) => `${k}:${v}`).join(" · ") },
    { label: "Attributes / Incidences", value: `${metrics.fca_attributes.toLocaleString()} / ${metrics.fca_incidences.toLocaleString()}`, cls: "", sub: "indexed structural predicates" },
    { label: "Concepts", value: metrics.fca_concepts.toLocaleString(), cls: "accent", sub: `${fca.families.length}+ concept families` },
    { label: "OWL Cover Functor", value: `${(fca.functor?.coherence ?? 1).toFixed(3)}`, cls: "ok", sub: `${(fca.functor?.preserved ?? 0).toLocaleString()}/${(fca.functor?.total ?? 0).toLocaleString()} preserved` },
    { label: "Heading Functor", value: `${(fca.heading_functor?.coherence ?? 1).toFixed(3)}`, cls: "ok", sub: `${(fca.heading_functor?.preserved ?? 0).toLocaleString()}/${(fca.heading_functor?.total ?? 0).toLocaleString()} headings` },
  ]
    .map(
      (k) => `
      <div class="kpi-card">
        <div class="kpi-label">${esc(k.label)}</div>
        <div class="kpi-value ${k.cls}" style="font-size:20px">${esc(k.value)}</div>
        <div class="kpi-sub">${esc(k.sub)}</div>
      </div>`
    )
    .join("");

  document.getElementById("fcaFamilyFilter").innerHTML =
    `<option value="">All families</option>` +
    fca.families.map((f) => `<option value="${esc(f.family)}">${esc(f.family)} (${f.count})</option>`).join("");
}

async function loadFcaConcepts(overrideQ, overrideFamily) {
  if (overrideQ !== undefined) document.getElementById("fcaSearch").value = overrideQ;
  if (overrideFamily !== undefined) document.getElementById("fcaFamilyFilter").value = overrideFamily;
  const params = new URLSearchParams({
    q: document.getElementById("fcaSearch").value,
    family: document.getElementById("fcaFamilyFilter").value,
    limit: "100",
  });
  const data = await fetchJson(`/api/fca/concepts?${params}`);
  state.concepts = data.items;
  document.getElementById("fcaTotalLabel").textContent = `${data.total.toLocaleString()}`;

  renderCappedList(
    "fcaConceptList",
    data.items,
    10,
    (c) => `
      <div class="list-item ${c.id === state.selectedConceptId ? "selected" : ""}" data-open-concept="${esc(c.id)}">
        <div class="list-item-top">
          <span class="list-item-title">${esc(shortLabel(c.id, c.label, 38))}</span>
          <span class="mono muted">ext ${c.extent_size}</span>
        </div>
        <div class="list-item-sub">${esc(c.family || "—")} · ↑${c.parent_count} ↓${c.child_count} · ${c.member_count}m</div>
      </div>`,
    "No FCA concepts match the current filter."
  );
  return data;
}

async function openConcept(conceptId, focusTab = false) {
  if (!conceptId) return null;
  if (focusTab) switchTab("fca");
  state.selectedConceptId = conceptId;
  const detail = await fetchJson(`/api/fca/concept?id=${encodeURIComponent(conceptId)}`);
  if (detail.error) return detail;

  const { concept, parents, children, peers, members, total_members } = detail;
  document.getElementById("fcaConceptTitle").textContent = shortLabel(concept.id, concept.id, 68);
  document.getElementById("fcaConceptSub").textContent =
    `${concept.label || concept.id} · extent=${concept.extent_size} · ${parents.length} parents · ${children.length} children · ${peers.length} peers`;
  document.getElementById("fcaConceptFamilyBadge").textContent = concept.family || "fca";

  renderFcaSubLatticeSvg(concept, parents, children);

  const intent = concept.intent || [];
  document.getElementById("fcaIntentCount").textContent = `${intent.length} attrs`;
  document.getElementById("fcaIntentTags").innerHTML = intent
    .slice(0, 40)
    .map((attr) => {
      const cls = attr.startsWith("topic:") ? "topic" : attr.startsWith("declares") ? "decl" : attr.startsWith("kind:") || attr.startsWith("lang:") ? "kind" : "";
      return `<span class="attr-tag ${cls}">${esc(attr)}</span>`;
    })
    .join("");

  document.getElementById("fcaPeersCount").textContent = `${peers.length}`;
  renderCappedList(
    "fcaPeersList",
    peers,
    6,
    (p) => `
      <div class="list-item" data-open-concept="${esc(p.id)}">
        <div class="list-item-top">
          <span class="list-item-title">${esc(shortLabel(p.id, p.label, 38))}</span>
          <span class="mono muted">ext ${p.extent_size}</span>
        </div>
        <div class="list-item-sub">${esc(p.id)}</div>
      </div>`,
    "No sibling peers share a direct parent."
  );

  document.getElementById("fcaMembersCount").textContent = `${total_members} direct`;
  renderCappedList(
    "fcaMembersList",
    members,
    8,
    (m) => `
      <div class="list-item">
        <div class="list-item-top">
          <span class="list-item-title">${esc(m.label)}</span>
          <span class="badge badge-neutral">${esc(m.kind)}</span>
        </div>
        <div class="list-item-sub">${esc(m.object_id)}</div>
      </div>`,
    "Abstract / upper lattice concept (members live on child concepts)."
  );

  document.querySelectorAll("#fcaConceptList .list-item").forEach((el) => {
    el.classList.toggle("selected", el.dataset.openConcept === concept.id);
  });
  syncHash();
  return detail;
}

function renderFcaSubLatticeSvg(concept, parents, children) {
  const W = 860;
  const H = 290;
  const topNodes = parents.slice(0, 6);
  const botNodes = children.slice(0, 6);

  const layoutRow = (items, y, color, bg) => {
    if (!items.length) return "";
    const bw = Math.min(180, Math.floor((W - 40 - (items.length - 1) * 14) / items.length));
    const totalW = items.length * bw + (items.length - 1) * 14;
    const startX = (W - totalW) / 2;
    return items
      .map((item, idx) => {
        const x = startX + idx * (bw + 14);
        const cx = x + bw / 2;
        const isParent = y < 120;
        const path = isParent
          ? `M ${W / 2} 122 C ${W / 2} 96, ${cx} 96, ${cx} ${y + 38}`
          : `M ${cx} ${y} C ${cx} 194, ${W / 2} 194, ${W / 2} 170`;
        return `
          <path d="${path}" fill="none" stroke="${color}" stroke-opacity="0.65" stroke-width="1.4" />
          <g class="svg-node" data-open-concept="${esc(item.id)}">
            <title>${esc(item.label || item.id)} (${esc(item.id)} · extent ${item.extent_size} · ${item.member_count} direct members)</title>
            <rect x="${x}" y="${y}" width="${bw}" height="38" rx="8" fill="${bg}" stroke="${color}" stroke-width="1.2" />
            <text x="${cx}" y="${y + 17}" text-anchor="middle" fill="var(--svg-text)" font-family="var(--font-mono)" font-size="11.5" font-weight="600">${esc(shortLabel(item.id, item.label, 20))}</text>
            <text x="${cx}" y="${y + 32}" text-anchor="middle" fill="var(--svg-sub)" font-family="var(--font-mono)" font-size="11">ext ${item.extent_size} · ${item.member_count}m</text>
          </g>`;
      })
      .join("");
  };

  document.getElementById("fcaLatticeStage").innerHTML = `
    <svg viewBox="0 0 ${W} ${H}">
      <text x="16" y="20" fill="var(--indigo)" font-family="var(--font-mono)" font-size="11.5" font-weight="700">PARENTS (${parents.length})</text>
      <text x="16" y="${H - 8}" fill="var(--emerald)" font-family="var(--font-mono)" font-size="11.5" font-weight="700">CHILDREN (${children.length})</text>
      ${layoutRow(topNodes, 30, "var(--indigo)", "var(--indigo-bg)")}
      ${layoutRow(botNodes, 214, "var(--emerald)", "var(--emerald-bg)")}
      <g>
        <title>${esc(concept.label || concept.id)} (${esc(concept.id)} · extent ${concept.extent_size} · ${parents.length} parents · ${children.length} children)</title>
        <rect x="${W / 2 - 205}" y="120" width="410" height="52" rx="10" fill="var(--svg-center-fill)" stroke="var(--cyan)" stroke-width="2" />
        <text x="${W / 2}" y="142" text-anchor="middle" fill="var(--svg-center-text)" font-family="var(--font-mono)" font-size="12" font-weight="700">${esc(shortLabel(concept.id, concept.label, 46))}</text>
        <text x="${W / 2}" y="161" text-anchor="middle" fill="var(--svg-center-sub)" font-family="var(--font-mono)" font-size="11" font-weight="600">${esc(shortLabel(concept.id, concept.id, 54))}</text>
      </g>
    </svg>`;
  applyStageZoom("fcaLatticeStage");
}

/* ==================== VIEW 4: SPARQL & KNOWLEDGE ==================== */

function renderKnowledgeOverview(knowledge, fca) {
  document.getElementById("formalTriplesBadge").textContent = `${(knowledge.formal?.triples ?? 0).toLocaleString()} triples`;
  document.getElementById("predicateSub").innerHTML = knowledge.sampled
    ? `Sampled from first 40,000 lines of <code>formal.nq</code> (use SPARQL for exact full-graph counts)`
    : `Observed predicates in <code>formal.nq</code>`;

  const preds = knowledge.predicates || [];
  const maxC = Math.max(1, ...preds.map((p) => p.count));
  document.getElementById("predicateList").innerHTML = preds
    .map((p) => {
      const pct = Math.max(5, Math.round((p.count / maxC) * 100));
      return `
        <div class="hotspot-row" data-sparql-pred="${esc(p.predicate)}">
          <div class="hotspot-top">
            <span class="hotspot-name">${esc(p.short)}</span>
            <span class="mono" style="font-weight:650">${p.count.toLocaleString()}</span>
          </div>
          <div class="hotspot-path">${esc(p.predicate)}</div>
          <div class="bar-track"><div class="bar-fill" style="width:${pct}%"></div></div>
        </div>`;
    })
    .join("");

  document.getElementById("sparqlPresets").innerHTML = SPARQL_PRESETS.map(
    (p, idx) => `<button type="button" class="chip" data-sparql-preset="${idx}">${esc(p.label)}</button>`
  ).join("");

  const kbSel = document.getElementById("kbSelect");
  kbSel.innerHTML = (knowledge.kbs || [])
    .map((name) => `<option value="${esc(name)}" ${name === knowledge.default_kb ? "selected" : ""}>${esc(name)}</option>`)
    .join("");

  const hf = fca.heading_functor || {};
  document.getElementById("headingFunctorBadge").textContent =
    `${(hf.preserved ?? 0).toLocaleString()}/${(hf.total ?? 0).toLocaleString()} · ${(hf.coherence ?? 1).toFixed(3)}`;

  document.getElementById("headingAlignmentBody").innerHTML = (fca.sample_alignments || [])
    .map(
      (a) => `
      <tr>
        <td class="mono">${esc(shortLabel(a.source_uri, a.source_uri, 46))}</td>
        <td>${esc(shortLabel(a.title, a.title, 56))}</td>
        <td><button class="link-btn" data-open-concept="${esc(a.target_uri)}">${esc(shortLabel(a.target_uri, a.target_uri, 46))}</button></td>
      </tr>`
    )
    .join("");
}

async function runSparql(overrideQuery) {
  if (overrideQuery !== undefined) document.getElementById("sparqlInput").value = overrideQuery;
  const query = document.getElementById("sparqlInput").value.trim();
  const meta = document.getElementById("sparqlMeta");
  const box = document.getElementById("sparqlResultBox");
  meta.textContent = "Running leio-code knowledge sparql…";
  const res = await fetchJson("/api/sparql", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ query }),
  });

  if (!res.ok) {
    meta.textContent = `Error (${res.timing_ms || 0} ms): ${res.error || res.stderr || "SPARQL failed"}`;
    box.innerHTML = `<pre style="padding:10px;margin:0;color:var(--rose)">${esc(JSON.stringify(res.data || res.stderr, null, 2))}</pre>`;
    return res;
  }

  const rows = res.data?.entities || res.data?.solutions || [];
  meta.textContent = `${res.data?.summary || `${rows.length} solutions`} · ${res.timing_ms} ms`;
  if (!rows.length) {
    box.innerHTML = `<div class="muted" style="padding:12px">0 solutions returned.</div>`;
    return res;
  }
  const cols = Object.keys(rows[0]).filter((k) => !k.startsWith("@"));
  box.innerHTML = `
    <table class="data-table">
      <thead><tr>${cols.map((c) => `<th>${esc(c)}</th>`).join("")}</tr></thead>
      <tbody>
        ${rows.map((r) => `<tr>${cols.map((c) => `<td class="mono">${esc(typeof r[c] === "object" ? JSON.stringify(r[c]) : r[c])}</td>`).join("")}</tr>`).join("")}
      </tbody>
    </table>`;
  return res;
}

async function runExplain(overrideNeedle) {
  const input = document.getElementById("explainInput");
  if (overrideNeedle !== undefined) input.value = overrideNeedle;
  const needle = input.value.trim();
  const out = document.getElementById("explainOutput");
  out.className = "explain-output";
  out.innerHTML = `<span class="muted">Querying SPARQL-gated proof engine…</span>`;

  const res = await fetchJson("/api/explain", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ needle }),
  });
  const d = res.data || {};
  const refused = (d.confidence ?? 0) === 0 || (d.warnings || []).includes("ungrounded") || String(d.summary || "").startsWith("refused");
  out.className = `explain-output ${refused ? "refused" : "grounded"}`;
  out.innerHTML = `
    <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;margin-bottom:6px">
      <span class="badge ${refused ? "badge-warn" : "badge-ok"}">${refused ? "FAIL-CLOSED REFUSAL (UNGROUNDED)" : "SPARQL-GROUNDED PROOF"}</span>
      <span class="mono muted" style="font-size:13.5px">confidence ${(d.confidence ?? 0).toFixed(2)} · ${res.timing_ms} ms</span>
    </div>
    <div class="mono" style="font-size:14px;margin-bottom:8px">${esc(d.summary || res.error || "No response")}</div>
    ${(d.entities || []).length ? `<pre class="code-snippet" style="margin:0">${esc(JSON.stringify(d.entities.slice(0, 4), null, 2))}</pre>` : ""}`;
  return res;
}

async function runKbQuery(overrideQ, overrideKb = "", topK = 6) {
  if (overrideQ !== undefined) document.getElementById("kbInput").value = overrideQ;
  if (overrideKb) document.getElementById("kbSelect").value = overrideKb;
  const q = document.getElementById("kbInput").value.trim();
  const kb = document.getElementById("kbSelect").value;
  const box = document.getElementById("kbResults");
  box.innerHTML = `<div class="muted" style="padding:8px">Searching Pure-Arrow KB "${esc(kb)}"…</div>`;
  const res = await fetchJson(`/api/kb/query?q=${encodeURIComponent(q)}&kb=${encodeURIComponent(kb)}&top_k=${topK}`);
  const hits = res.data?.hits || [];
  if (!hits.length) {
    box.innerHTML = `<div class="muted" style="padding:8px">No KB hits for "${esc(q)}".</div>`;
    return res;
  }
  box.innerHTML = hits
    .map(
      (h) => `
      <div class="list-item">
        <div class="list-item-top">
          <span class="list-item-title">${esc(h.title || h.path)}</span>
          <span class="badge badge-cyan">score ${Number(h.score || 0).toFixed(2)}</span>
        </div>
        <div class="list-item-sub">${esc(h.path)}:${h.line} · ${esc(h.kind)}</div>
        <div class="muted" style="font-size:14px;margin-top:4px">${esc((h.snippet || "").slice(0, 190))}…</div>
      </div>`
    )
    .join("");
  return res;
}

/* ==================== VIEW 5: WEBMCP INSPECTOR ==================== */

function getSampleArgs(toolName) {
  const firstSym = state.overview?.hotspots?.spotlights?.[0]?.name || "main";
  const firstMod = state.overview?.module_graph?.nodes?.[0]?.id || "";
  const firstConcept = state.overview?.fca?.default_concept || "";
  const defaultKb = state.overview?.knowledge?.default_kb || "";
  const map = {
    leio_agent_guide: { focusTab: false },
    leio_triage_signals: { focusTab: false, autoPinRedAlerts: false },
    leio_get_overview: { focusTab: false },
    leio_run_audit: { requireConfirmation: false },
    leio_diff_impact: { focusTab: true },
    leio_check_boundaries: { rules: [{ from: state.overview?.module_graph?.nodes?.[0]?.id || "core", to: state.overview?.module_graph?.nodes?.[1]?.id || "outer", note: "sample boundary rule" }] },
    leio_query_facets: { kind: "env_vars", query: "" },
    leio_highlight: { symbol: firstSym, severity: "info", note: "Agent highlighted highest-impact entry symbol." },
    leio_inspect_module_dag: { module: firstMod },
    leio_search_symbols: { query: "", module: firstMod, sort: "fan_in", limit: 15 },
    leio_inspect_symbol: { symbol: firstSym },
    leio_find_call_path: {
      from: state.overview?.hotspots?.fan_out?.[0]?.qual_name || firstSym,
      to: state.overview?.hotspots?.fan_in?.[0]?.qual_name || firstSym,
      maxDepth: 8,
    },
    leio_explore_fca_concept: firstConcept ? { conceptId: firstConcept } : { query: "app" },
    leio_fca_insights: { focusTab: true },
    leio_run_sparql: { query: SPARQL_PRESETS[0].query },
    leio_knowledge_explain: { needle: "Architecture" },
    leio_query_kb: { query: "formal-context lattice", kb: defaultKb, topK: 5 },
    leio_prepare_adaptive_prompt: { mode: "plan" },
    leio_solve_with_claude: { mode: "plan", model: "auto_fable" },
  };
  return map[toolName] || {};
}

function renderWebMcpPanel(status) {
  const pill = document.getElementById("webmcpPill");
  pill.className = `status-pill webmcp-pill ${status.nativeSupported ? "native" : ""}`;
  const totalTools = status.imperativeTools.length + status.declarativeForms.length;
  pill.textContent = `WEBMCP · ${totalTools}`;
  const wmBadge = document.getElementById("tabCountWebmcp");
  if (wmBadge) wmBadge.textContent = String(totalTools);

  document.getElementById("webmcpKpiGrid").innerHTML = [
    {
      label: "Browser Surface",
      value: status.hasDocumentModelContext ? "document.modelContext" : status.hasNavigatorModelContext ? "navigator.modelContext" : "Spec-Ready Shim",
      cls: status.nativeSupported ? "ok" : "cyan",
      sub: status.surface,
    },
    { label: "Imperative Tools", value: `${status.imperativeTools.length}`, cls: "ok", sub: "registerTool(desc, { signal }) · 100% readOnlyHint" },
    { label: "Declarative Forms", value: `${status.declarativeForms.length}`, cls: "accent", sub: "toolname + tooldescription + toolautosubmit + respondWith" },
    { label: "Lifecycle Hooks", value: status.hasWaitForToolsUntil ? "waitForToolsUntil ✓" : "AbortSignal ✓", cls: "cyan", sub: `modelContextTesting=${status.hasModelContextTesting ? "yes" : "no"} · pagehide cleanup` },
  ]
    .map(
      (k) => `
      <div class="kpi-card">
        <div class="kpi-label">${esc(k.label)}</div>
        <div class="kpi-value ${k.cls}" style="font-size:18px">${esc(k.value)}</div>
        <div class="kpi-sub">${esc(k.sub)}</div>
      </div>`
    )
    .join("");

  document.getElementById("webmcpToolCountLabel").textContent = `${status.imperativeTools.length} imperative`;
  renderCappedList(
    "webmcpToolList",
    status.imperativeTools,
    10,
    (t) => `
      <div class="list-item ${t.name === state.selectedWebMcpTool ? "selected" : ""}" data-select-webmcp="${esc(t.name)}">
        <div class="list-item-top">
          <span class="list-item-title">${esc(t.name)}</span>
          <span class="badge badge-ok">readOnly</span>
        </div>
        <div class="list-item-sub">${esc(t.description)}</div>
      </div>`,
    "No WebMCP tools registered."
  );

  selectWebMcpTool(state.selectedWebMcpTool, status, false);

  document.getElementById("webmcpDeclBadge").textContent = `${status.declarativeForms.length} HTML forms`;
  document.getElementById("webmcpDeclList").innerHTML = status.declarativeForms
    .map(
      (f) => `
      <div class="list-item">
        <div class="list-item-top">
          <span class="list-item-title">${esc(f.name)}</span>
          <span class="badge badge-cyan">${f.autoSubmit ? "toolautosubmit" : "manual"}</span>
        </div>
        <div class="list-item-sub">#${esc(f.formId)} · params: ${f.parameters.map((p) => p.name).join(", ")}</div>
      </div>`
    )
    .join("");

  document.getElementById("webmcpActivityLog").innerHTML = status.activityLog.length
    ? status.activityLog
        .map(
          (ev) => `
          <div class="list-item">
            <div class="list-item-top">
              <span class="list-item-title">[${esc(ev.kind)}] ${esc(ev.toolName || "")}</span>
              <span class="mono muted" style="font-size:13.5px">${ev.timing_ms !== undefined ? `${ev.timing_ms}ms` : ev.ts.slice(11, 19)}</span>
            </div>
            <div class="list-item-sub">${esc(ev.summary || ev.error || ev.source || "")}</div>
          </div>`
        )
        .join("")
    : `<div class="muted" style="padding:8px">No WebMCP events yet.</div>`;
}

async function loadWebMcpPlaybook() {
  const manifest = await fetchJson("/.well-known/webmcp.json").catch(() => null);
  const pb = manifest?.agent_playbook;
  if (!pb) return manifest;

  const protoEl = document.getElementById("playbookSignalProtocol");
  if (protoEl && pb.signal_to_action_protocol) {
    const sp = pb.signal_to_action_protocol;
    const fmt = (s) => esc(s || "").replace(/`([^`]+)`/g, "<code>$1</code>");
    protoEl.innerHTML = `
      <div class="protocol-tier red">
        <span class="badge badge-danger" style="align-self:flex-start">RED ALERTS · STOP / BLOCK</span>
        <div><strong>Triggers:</strong> ${fmt((sp.red_alerts?.triggers || []).join(" · "))}</div>
        <div><strong>Agent Behavior:</strong> ${fmt(sp.red_alerts?.agent_behavior)}</div>
      </div>
      <div class="protocol-tier warn">
        <span class="badge badge-warn" style="align-self:flex-start">WARNING FLAGS · VERIFY</span>
        <div><strong>Triggers:</strong> ${fmt((sp.warning_flags?.triggers || []).join(" · "))}</div>
        <div><strong>Agent Behavior:</strong> ${fmt(sp.warning_flags?.agent_behavior)}</div>
      </div>
      <div class="protocol-tier ok">
        <span class="badge badge-ok" style="align-self:flex-start">CLEAR INSTRUCTIONS · NEXT</span>
        <div><strong>Triggers:</strong> ${fmt((sp.clear_instructions?.triggers || []).join(" · "))}</div>
        <div><strong>Agent Behavior:</strong> ${fmt(sp.clear_instructions?.agent_behavior)}</div>
      </div>`;
  }

  const rulesEl = document.getElementById("playbookGoldenRules");
  if (rulesEl) {
    rulesEl.innerHTML = (pb.golden_rules || [])
      .map((r) => `<li>${esc(r).replace(/`([^`]+)`/g, "<code>$1</code>")}</li>`)
      .join("");
  }

  const transportEl = document.getElementById("playbookTransportNote");
  if (transportEl && pb.imperative_vs_declarative) {
    const ivd = pb.imperative_vs_declarative;
    transportEl.innerHTML = `
      <div><strong>Imperative first:</strong> ${esc(ivd.prefer_imperative).replace(/`([^`]+)`/g, "<code>$1</code>")}</div>
      <div style="margin-top:5px"><strong>Declarative forms:</strong> ${esc(ivd.when_to_use_declarative).replace(/`([^`]+)`/g, "<code>$1</code>")}</div>
      <div style="margin-top:5px"><strong>Rule:</strong> ${esc(ivd.rule).replace(/`([^`]+)`/g, "<code>$1</code>")}</div>`;
  }

  const antiEl = document.getElementById("playbookAntiPatterns");
  if (antiEl) {
    antiEl.innerHTML = (pb.anti_patterns || [])
      .map((a) => `<li>${esc(a).replace(/`([^`]+)`/g, "<code>$1</code>")}</li>`)
      .join("");
  }

  const wfEl = document.getElementById("playbookWorkflows");
  if (wfEl) {
    wfEl.innerHTML = (pb.workflows || [])
      .map(
        (wf) => `
        <div class="workflow-card">
          <h4>${esc(wf.name)}</h4>
          <p class="workflow-goal">${esc(wf.goal)}</p>
          <div class="workflow-steps">
            ${(wf.steps || [])
              .map(
                (st) => `
                <div class="workflow-step">
                  <button type="button" class="chip chip-accent" data-select-webmcp="${esc(st.tool)}">${esc(st.tool)}</button>
                  <span>${esc(st.why).replace(/`([^`]+)`/g, "<code>$1</code>")}</span>
                </div>`
              )
              .join("")}
          </div>
        </div>`
      )
      .join("");
  }

  const matEl = document.getElementById("playbookMatrixBody");
  if (matEl) {
    matEl.innerHTML = (pb.tool_selection_matrix || [])
      .map(
        (row) => `
        <tr>
          <td>${esc(row.intent)}</td>
          <td><button type="button" class="link-btn" data-select-webmcp="${esc(row.tool)}">${esc(row.tool)}</button></td>
          <td class="mono muted">${esc(row.next)}</td>
        </tr>`
      )
      .join("");
  }
  return manifest;
}

function selectWebMcpTool(toolName, statusObj = null, overwriteArgs = true) {
  const status = statusObj || webmcp?.getStatus();
  if (!status) return;
  const tool = status.imperativeTools.find((t) => t.name === toolName) || status.imperativeTools[0];
  if (!tool) return;
  state.selectedWebMcpTool = tool.name;

  document.getElementById("webmcpSelectedTitle").textContent = tool.name;
  document.getElementById("webmcpSelectedDesc").textContent = tool.description;
  document.getElementById("webmcpSelectedBadges").innerHTML = `
    <span class="badge badge-ok">readOnlyHint: ${tool.annotations?.readOnlyHint}</span>
    <span class="badge badge-neutral">outputSchema ✓</span>`;
  document.getElementById("webmcpSchemaView").textContent = JSON.stringify(
    { inputSchema: tool.inputSchema, annotations: tool.annotations },
    null,
    2
  );
  if (overwriteArgs || document.getElementById("webmcpArgsInput").value.trim() === "{}") {
    document.getElementById("webmcpArgsInput").value = JSON.stringify(getSampleArgs(tool.name), null, 2);
  }
  document.querySelectorAll("#webmcpToolList .list-item").forEach((el) => {
    el.classList.toggle("selected", el.dataset.selectWebmcp === tool.name);
  });
}

/* ==================== EVENTS & INIT ==================== */

document.addEventListener("click", async (ev) => {
  const tabBtn = ev.target.closest(".tab-btn");
  if (tabBtn) return switchTab(tabBtn.dataset.tab);

  const webmcpItem = ev.target.closest("[data-select-webmcp]");
  if (webmcpItem) return selectWebMcpTool(webmcpItem.dataset.selectWebmcp, null, true);

  const webmcpJump = ev.target.closest("[data-select-webmcp-jump]");
  if (webmcpJump) {
    switchTab("webmcp");
    selectWebMcpTool(webmcpJump.dataset.selectWebmcpJump, null, true);
    return;
  }

  const tabJump = ev.target.closest("[data-jump-tab]");
  if (tabJump) return switchTab(tabJump.dataset.jumpTab);

  const sigFilter = ev.target.closest("[data-signal-filter]");
  if (sigFilter) {
    signalSeverityFilter = sigFilter.dataset.signalFilter || "all";
    renderSignalFeed();
    return;
  }

  const solveSig = ev.target.closest("[data-solve-signal]");
  if (solveSig) {
    const item = signalItemsById.get(solveSig.dataset.solveSignal) || null;
    await openClaudeSolveModal(item);
    return;
  }

  const expandBtn = ev.target.closest("[data-expand-list]");
  if (expandBtn) {
    const id = expandBtn.dataset.expandList;
    expandedLists.add(id);
    const el = document.getElementById(id);
    if (el?._lastCappedArgs) {
      const a = el._lastCappedArgs;
      renderCappedList(id, a.items, a.limit, a.renderRow, a.emptyText);
    }
    return;
  }

  const collapseBtn = ev.target.closest("[data-collapse-list]");
  if (collapseBtn) {
    const id = collapseBtn.dataset.collapseList;
    expandedLists.delete(id);
    const el = document.getElementById(id);
    if (el?._lastCappedArgs) {
      const a = el._lastCappedArgs;
      renderCappedList(id, a.items, a.limit, a.renderRow, a.emptyText);
    }
    return;
  }

  const langBtn = ev.target.closest("[data-filter-lang]");
  if (langBtn) {
    document.getElementById("symbolLangFilter").value = langBtn.dataset.filterLang;
    switchTab("graph");
    await loadSymbols();
    return;
  }

  const symEl = ev.target.closest("[data-open-symbol]");
  if (symEl) return await openSymbol(symEl.dataset.openSymbol, state.activeTab !== "graph");

  const fcaEl = ev.target.closest("[data-open-concept]");
  if (fcaEl) return await openConcept(fcaEl.dataset.openConcept, state.activeTab !== "fca");

  const srcEl = ev.target.closest("[data-source-path]");
  if (srcEl && state.activeTab === "graph") {
    const src = await fetchJson(`/api/source?path=${encodeURIComponent(srcEl.dataset.sourcePath)}&line=${encodeURIComponent(srcEl.dataset.sourceLine || "1")}`);
    renderSourceWindow(src);
    return;
  }

  const spPreset = ev.target.closest("[data-sparql-preset]");
  if (spPreset) {
    const preset = SPARQL_PRESETS[Number(spPreset.dataset.sparqlPreset)];
    if (preset) await runSparql(preset.query);
    return;
  }

  const spPred = ev.target.closest("[data-sparql-pred]");
  if (spPred) {
    await runSparql(`SELECT ?s ?o WHERE { ?s <${spPred.dataset.sparqlPred}> ?o } LIMIT 25`);
    return;
  }

  const rmRule = ev.target.closest("[data-remove-boundary]");
  if (rmRule) {
    const idx = Number(rmRule.dataset.removeBoundary);
    const next = state.boundaryRules.filter((_, i) => i !== idx);
    await applyBoundaryRules(next);
    return;
  }

  const facetSrc = ev.target.closest("[data-facet-source]");
  if (facetSrc && facetSrc.dataset.facetSource) {
    const src = await fetchJson(`/api/source?path=${encodeURIComponent(facetSrc.dataset.facetSource)}&line=${encodeURIComponent(facetSrc.dataset.facetLine || "1")}`);
    document.getElementById("facetSourceLabel").textContent = `${src.path}:${src.highlight_line}`;
    document.getElementById("facetSourceViewer").innerHTML = (src.lines || [])
      .map((ln) => `<div class="code-line ${ln.num === src.highlight_line ? "hl" : ""}"><span class="code-ln">${ln.num}</span><span class="code-txt">${highlightCodeLine(ln.text)}</span></div>`)
      .join("");
    return;
  }

  const zoomBtn = ev.target.closest("[data-svg-zoom]");
  if (zoomBtn) {
    const stageId = zoomBtn.closest("[data-svg-stage]")?.dataset.svgStage;
    if (stageId) {
      const action = zoomBtn.dataset.svgZoom;
      const cur = stageZoom[stageId] || 1;
      stageZoom[stageId] =
        action === "reset" ? 1 : action === "in" ? Math.min(2.2, +(cur + 0.2).toFixed(2)) : Math.max(0.6, +(cur - 0.2).toFixed(2));
      applyStageZoom(stageId);
    }
    return;
  }

  const exportBtn = ev.target.closest("[data-svg-export]");
  if (exportBtn) {
    const stageId = exportBtn.closest("[data-svg-stage]")?.dataset.svgStage;
    if (stageId) exportStageSvg(stageId, exportBtn.dataset.svgExport);
    return;
  }

  if (ev.target.closest("#btnCopyPathChain")) {
    if (!lastPathMarkdown) return;
    try {
      await navigator.clipboard.writeText(lastPathMarkdown);
      showToast("Copied call path chain as Markdown");
    } catch {
      showToast("Clipboard blocked by browser", "warn");
    }
    return;
  }
});

/* ==================== COMMAND PALETTE (CMD+K) & SHORTCUTS ==================== */

const CMD_BASE_ACTIONS = [
  { group: "Tab", title: "Overview & Audit", sub: "Shortcut 1", run: () => switchTab("overview") },
  { group: "Tab", title: "Diff Radar & Co-Edit Blast Radius", sub: "Shortcut 2", run: () => switchTab("diff") },
  { group: "Tab", title: "Call Graph & Multi-Hop Path Finder", sub: "Shortcut 3", run: () => switchTab("graph") },
  { group: "Tab", title: "Operational Facets & Lineage", sub: "Shortcut 4", run: () => switchTab("facets") },
  { group: "Tab", title: "FCA Concept Lattice & Insight Lenses", sub: "Shortcut 5", run: () => switchTab("fca") },
  { group: "Tab", title: "SPARQL Playground & Pure-Arrow KB", sub: "Shortcut 6", run: () => switchTab("knowledge") },
  { group: "Tab", title: "WebMCP Inspector & Tool Tester", sub: "Shortcut 7", run: () => switchTab("webmcp") },
  { group: "Action", title: "Run Live Audit (9 Doctors + Dead Code)", sub: "in-process", run: () => document.getElementById("btnRunAudit").click() },
  { group: "Action", title: "Refresh Diff Radar", sub: "git status + playbook", run: () => { switchTab("diff"); loadDiffImpact(); showToast("Diff Radar refreshed"); } },
  { group: "Action", title: "Copy Bounded Agent Diff Context", sub: "clipboard", run: () => document.getElementById("btnCopyDiffContext").click() },
  { group: "Action", title: "Toggle Light / Dark Theme", sub: "WCAG 2.0 AA/AAA", run: () => document.getElementById("btnThemeToggle").click() },
  { group: "Action", title: "Copy AI Agent WebMCP Playbook (/llms.txt)", sub: "clipboard · system prompt", run: () => document.getElementById("btnCopyAgentPrompt")?.click() },
  { group: "Action", title: "Copy Live Signal Triage Directives (Red Alerts + Warnings)", sub: "clipboard · coding agent", run: () => document.getElementById("btnCopySignals")?.click() },
  { group: "Action", title: "Solve Issues with Claude Code (Enterprise Subscription)", sub: "local claude -p · claude.ai OAuth", run: () => openClaudeSolveModal(null) },
  { group: "Action", title: "Bootstrap / Rebuild .leio-code Exports", sub: "index + code-graph + FCA + knowledge", run: () => runBootstrapExports(false) },
];

async function runBootstrapExports(force = false) {
  const btn = document.getElementById("btnBootstrapExports");
  if (btn) {
    btn.disabled = true;
    btn.textContent = "Building…";
  }
  showProgress(true);
  try {
    const res = await fetchJson("/api/bootstrap", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ force }),
    });
    if (res.ok) {
      await hydrateAllViews();
      showToast(`Built ${res.steps?.length || 0} export step(s) in ${res.timing_ms} ms`);
    } else {
      showToast(`Bootstrap error: ${res.error || "check server logs"}`, "error");
    }
    return res;
  } finally {
    showProgress(false);
    if (btn) {
      btn.disabled = false;
      btn.textContent = "Build Missing Exports";
    }
  }
}

function openCmdPalette() {
  const bd = document.getElementById("cmdBackdrop");
  const inp = document.getElementById("cmdInput");
  bd.style.display = "flex";
  inp.value = "";
  inp.focus();
  updateCmdResults("");
}

function closeCmdPalette() {
  document.getElementById("cmdBackdrop").style.display = "none";
}

function renderCmdList() {
  const box = document.getElementById("cmdResults");
  if (!cmdItems.length) {
    box.innerHTML = `<div class="muted" style="padding:14px;text-align:center">No matching symbols, concepts, or actions.</div>`;
    return;
  }
  box.innerHTML = cmdItems
    .map(
      (item, idx) => `
      <button type="button" class="cmd-item ${idx === cmdActiveIdx ? "active" : ""}" data-cmd-idx="${idx}">
        <span style="display:flex;flex-direction:column;gap:2px;min-width:0">
          <strong class="mono" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(item.title)}</strong>
          <span class="muted mono" style="font-size:13.5px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(item.sub)}</span>
        </span>
        <span class="badge ${item.group === "Symbol" ? "badge-ok" : item.group === "FCA" ? "badge-accent" : "badge-neutral"}">${esc(item.group)}</span>
      </button>`
    )
    .join("");
}

let cmdSearchSeq = 0;
async function updateCmdResults(raw) {
  const seq = ++cmdSearchSeq;
  const q = raw.trim().toLowerCase();
  const base = CMD_BASE_ACTIONS.filter(
    (a) => !q || a.title.toLowerCase().includes(q) || a.sub.toLowerCase().includes(q)
  );
  if (!q) {
    cmdItems = base;
    cmdActiveIdx = 0;
    renderCmdList();
    return;
  }
  const [syms, fcas] = await Promise.all([
    fetchJson(`/api/symbols?q=${encodeURIComponent(q)}&limit=8`).catch(() => ({ items: [] })),
    fetchJson(`/api/fca/concepts?q=${encodeURIComponent(q)}&limit=5`).catch(() => ({ items: [] })),
  ]);
  if (seq !== cmdSearchSeq) return;
  cmdItems = [
    ...(syms.items || []).map((s) => ({
      group: "Symbol",
      title: s.qual_name,
      sub: `${s.module} · ${s.path}:${s.line} · ↓${s.fan_in} ↑${s.fan_out}`,
      run: () => openSymbol(s.id, true),
    })),
    ...(fcas.items || []).map((c) => ({
      group: "FCA",
      title: shortLabel(c.id, c.label, 48),
      sub: `${c.family} · ext ${c.extent_size} · ${c.id}`,
      run: () => openConcept(c.id, true),
    })),
    ...base,
  ];
  cmdActiveIdx = 0;
  renderCmdList();
}

document.getElementById("btnCmdPalette").addEventListener("click", openCmdPalette);
document.getElementById("cmdBackdrop").addEventListener("click", (ev) => {
  if (ev.target.id === "cmdBackdrop") closeCmdPalette();
  const btn = ev.target.closest("[data-cmd-idx]");
  if (btn) {
    const item = cmdItems[Number(btn.dataset.cmdIdx)];
    closeCmdPalette();
    if (item) item.run();
  }
});
document.getElementById("cmdInput").addEventListener("input", (ev) => updateCmdResults(ev.target.value));
document.getElementById("cmdInput").addEventListener("keydown", (ev) => {
  if (ev.key === "ArrowDown") {
    ev.preventDefault();
    cmdActiveIdx = Math.min(cmdItems.length - 1, cmdActiveIdx + 1);
    renderCmdList();
  } else if (ev.key === "ArrowUp") {
    ev.preventDefault();
    cmdActiveIdx = Math.max(0, cmdActiveIdx - 1);
    renderCmdList();
  } else if (ev.key === "Enter") {
    ev.preventDefault();
    const item = cmdItems[cmdActiveIdx];
    closeCmdPalette();
    if (item) item.run();
  } else if (ev.key === "Escape") {
    closeCmdPalette();
  }
});

document.addEventListener("keydown", (ev) => {
  if ((ev.key === "Enter" || ev.key === " ") && ev.target?.matches?.(".list-item[tabindex='0'], .hotspot-row[tabindex='0']")) {
    ev.preventDefault();
    ev.target.click();
    return;
  }
  if ((ev.metaKey || ev.ctrlKey) && ev.key.toLowerCase() === "k") {
    ev.preventDefault();
    const open = document.getElementById("cmdBackdrop").style.display === "flex";
    if (open) closeCmdPalette();
    else openCmdPalette();
    return;
  }
  if (ev.key === "Escape") {
    closeCmdPalette();
    return;
  }
  const tag = (document.activeElement?.tagName || "").toLowerCase();
  if (tag === "input" || tag === "textarea" || tag === "select") return;
  const tabOrder = ["overview", "diff", "graph", "facets", "fca", "knowledge", "webmcp"];
  const idx = Number(ev.key) - 1;
  if (idx >= 0 && idx < tabOrder.length && !ev.metaKey && !ev.ctrlKey && !ev.altKey) {
    switchTab(tabOrder[idx]);
  }
});

document.getElementById("btnDismissPin").addEventListener("click", () => {
  document.getElementById("agentPinBanner").style.display = "none";
});

document.getElementById("btnBootstrapExports")?.addEventListener("click", () => runBootstrapExports(false));

document.getElementById("btnCopyAgentPrompt")?.addEventListener("click", async () => {
  const btn = document.getElementById("btnCopyAgentPrompt");
  try {
    const res = await fetch("/llms.txt");
    const md = await res.text();
    await navigator.clipboard.writeText(md);
    if (btn) {
      btn.textContent = "Copied ✓";
      setTimeout(() => (btn.textContent = "Copy Agent Prompt"), 1800);
    }
    showToast("Copied AI Agent WebMCP Playbook (/llms.txt) to clipboard");
  } catch {
    showToast("Clipboard blocked — open /llms.txt directly", "warn");
  }
});

document.getElementById("btnCopySignals")?.addEventListener("click", async () => {
  const md = lastSignals?.agent_directives_markdown || "";
  if (!md) return;
  try {
    await navigator.clipboard.writeText(md);
    showToast("Copied live Red Alerts, Warnings & Agent Directives");
  } catch {
    showToast("Clipboard blocked by browser", "warn");
  }
});

document.getElementById("btnPinTopSignal")?.addEventListener("click", async () => {
  if (!lastSignals?.top_pin) {
    showToast("No Red Alerts or Warning Flags to pin right now", "ok");
    return;
  }
  await highlightFinding(lastSignals.top_pin);
  showToast("Pinned top signal alert in Observatory banner");
});

/* ==================== SOLVE WITH CLAUDE (SELF-ADAPTIVE + ENTERPRISE/MAX CLI) ==================== */

async function prepareAdaptivePrompt(opts = {}) {
  return await fetchJson("/api/claude/prompt", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(opts || {}),
  });
}

async function refreshAdaptivePromptInModal(force = false) {
  if (claudePromptDirty && !force) return;
  const promptEl = document.getElementById("claudePromptInput");
  const profileBadge = document.getElementById("claudeProfileBadge");
  const mode = document.getElementById("claudeModeSelect")?.value || "plan";
  const req = activeClaudeSignal
    ? {
        signal_id: activeClaudeSignal.id || "",
        category: activeClaudeSignal.category || "",
        severity: activeClaudeSignal.severity || "",
        title: activeClaudeSignal.title || "",
        evidence: activeClaudeSignal.evidence || "",
        directive: activeClaudeSignal.agent_instruction || "",
        target: activeClaudeSignal.target || {},
        mode,
      }
    : { mode };
  if (profileBadge) profileBadge.textContent = "Adapting prompt…";
  const res = await prepareAdaptivePrompt(req).catch(() => null);
  if (res?.ok && promptEl) {
    promptEl.value = res.prompt || "";
    claudePromptDirty = false;
    if (profileBadge) {
      profileBadge.textContent = `Profile: ${res.profile} · ${res.mode} · ${res.detected_test_cmd}`;
    }
  }
}

async function openClaudeSolveModal(signalItem = null) {
  const dlg = document.getElementById("claudeSolveDialog");
  if (!dlg) return;
  activeClaudeSignal = signalItem;
  claudePromptDirty = false;
  const titleEl = document.getElementById("claudeSolveTitle");
  const authBadge = document.getElementById("claudeAuthBadge");
  const authSub = document.getElementById("claudeAuthSub");
  const startBtn = document.getElementById("btnClaudeStart");

  if (titleEl) {
    titleEl.textContent = signalItem
      ? `Solve with Claude · ${signalItem.title}`
      : `Solve with Claude · ${state.overview?.repo?.name || "Repository"} Issues`;
  }
  if (!dlg.open) dlg.showModal();

  authBadge.className = "badge badge-neutral";
  authBadge.textContent = "Checking Claude CLI…";
  const [st] = await Promise.all([
    fetchJson("/api/claude/status").catch((e) => ({ available: false, error: e.message })),
    refreshAdaptivePromptInModal(true),
  ]);
  if (st.uses_subscription) {
    authBadge.className = "badge badge-ok";
    const tier = st.plan_tier || st.subscription_type || "claude.ai";
    authBadge.textContent = `Claude ${tier} · Logged In`;
    authSub.textContent = `${st.org_name || st.email || "Enterprise/Max seat"} · ${st.binary} · ${st.login_hint}`;
    startBtn.disabled = false;
  } else {
    authBadge.className = "badge badge-danger";
    authBadge.textContent = st.available ? "Subscription Login Required" : "Claude CLI Missing";
    authSub.textContent = st.login_hint || st.error || "Run `claude auth login` first.";
    startBtn.disabled = true;
  }
}

function stopClaudePolling() {
  if (claudePollTimer) {
    clearInterval(claudePollTimer);
    claudePollTimer = null;
  }
}

async function startClaudeSolve() {
  const prompt = document.getElementById("claudePromptInput").value.trim();
  if (!prompt) return;
  const mode = document.getElementById("claudeModeSelect").value || "plan";
  const model = document.getElementById("claudeModelSelect").value || "";
  const startBtn = document.getElementById("btnClaudeStart");
  const stopBtn = document.getElementById("btnClaudeStop");
  const copyBtn = document.getElementById("btnClaudeCopy");
  const statusEl = document.getElementById("claudeStatusLine");
  const toolsEl = document.getElementById("claudeToolsStrip");
  const outEl = document.getElementById("claudeOutputBox");

  stopClaudePolling();
  claudeLastOutput = "";
  toolsEl.innerHTML = "";
  outEl.style.display = "flex";
  outEl.innerHTML = `<p class="muted">Launching Claude Code CLI on your Enterprise/Max subscription…</p>`;
  startBtn.disabled = true;
  stopBtn.style.display = "inline-flex";
  copyBtn.style.display = "none";
  statusEl.textContent = `Starting (${mode})…`;
  showProgress(true);

  const res = await fetchJson("/api/claude/solve", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      mode,
      model,
      prompt,
      signal_id: activeClaudeSignal?.id || "",
    }),
  });
  if (!res.ok) {
    showProgress(false);
    startBtn.disabled = false;
    stopBtn.style.display = "none";
    statusEl.textContent = `Error: ${res.error || "failed to start"}`;
    outEl.innerHTML = `<p style="color:var(--rose)">${esc(res.error || "Failed to start Claude Code CLI.")}</p>`;
    showToast(res.error || "Failed to start Claude", "error");
    return res;
  }

  activeClaudeJobId = res.job_id;
  let since = 0;
  let chunks = [];

  const poll = async () => {
    if (!activeClaudeJobId) return;
    const st = await fetchJson(
      `/api/claude/solve/status?job_id=${encodeURIComponent(activeClaudeJobId)}&since=${since}`
    ).catch(() => null);
    if (!st || !st.ok) return;
    since = st.next_index ?? since;

    for (const ev of st.events || []) {
      if (ev.kind === "init" && ev.model) {
        const eff = ev.effort ? ` · effort:${ev.effort}` : "";
        statusEl.textContent = `Running ${ev.model}${eff} (${st.mode}) · ${(st.elapsed_ms / 1000).toFixed(1)}s`;
      } else if (ev.kind === "fallback") {
        const chip = document.createElement("span");
        chip.className = "badge badge-warn";
        chip.textContent = `Fallback: ${ev.from_model} (${ev.from_effort}) → ${ev.to_model} (${ev.to_effort})`;
        toolsEl.appendChild(chip);
        chunks = [];
        outEl.innerHTML = `<p class="muted">${esc(ev.from_model)} (${esc(ev.from_effort)}) unavailable — switching to ${esc(ev.to_model)} (effort: ${esc(ev.to_effort)})…</p>`;
        showToast(`Fable 5.2 unavailable — switched to Sonnet 5.5 (effort: high)`, "warn");
      } else if (ev.kind === "tool_use") {
        const chip = document.createElement("span");
        chip.className = "chip";
        chip.textContent = ev.detail ? `${ev.name}: ${ev.detail.slice(0, 60)}` : ev.name;
        toolsEl.appendChild(chip);
      } else if (ev.kind === "text" && ev.text) {
        chunks.push(ev.text);
        outEl.innerHTML = renderMarkdownRich(chunks.join("\n\n"));
      } else if (ev.kind === "stderr" && ev.text) {
        chunks.push(`\`[stderr]\` ${ev.text}`);
        outEl.innerHTML = renderMarkdownRich(chunks.join("\n\n"));
      } else if (ev.kind === "result" && ev.text) {
        claudeLastOutput = ev.text;
        outEl.innerHTML = renderMarkdownRich(ev.text);
      }
    }

    if (st.status === "running") {
      statusEl.textContent = `Running (${st.mode}) · ${(st.elapsed_ms / 1000).toFixed(1)}s…`;
      return;
    }

    stopClaudePolling();
    showProgress(false);
    startBtn.disabled = false;
    stopBtn.style.display = "none";
    claudeLastOutput = st.final_text || chunks.join("\n\n");
    if (claudeLastOutput) {
      outEl.innerHTML = renderMarkdownRich(claudeLastOutput);
      copyBtn.style.display = "inline-flex";
    }
    const turns = st.usage?.num_turns ? ` · ${st.usage.num_turns} turn(s)` : "";
    statusEl.textContent = `${st.status.toUpperCase()} (${(st.elapsed_ms / 1000).toFixed(1)}s${turns})`;
    showToast(
      st.status === "done"
        ? `Claude finished (${(st.elapsed_ms / 1000).toFixed(1)}s)`
        : `Claude run ${st.status}`,
      st.status === "done" ? "ok" : "warn"
    );
    activeClaudeJobId = null;
    if (st.mode !== "plan") {
      await Promise.all([loadSignals(), loadDiffImpact()]);
    }
  };

  claudePollTimer = setInterval(() => {
    poll().catch(() => {});
  }, 500);
  await poll();
  return res;
}

document.getElementById("btnSolveClaudeHero")?.addEventListener("click", () => openClaudeSolveModal(null));
document.getElementById("btnRefreshSignals")?.addEventListener("click", async () => {
  showProgress(true);
  try {
    await Promise.all([loadSignals(), loadDiffImpact()]);
    showToast("Re-checked live repository signals");
  } finally {
    showProgress(false);
  }
});
document.getElementById("claudeModeSelect")?.addEventListener("change", () => refreshAdaptivePromptInModal(false));
document.getElementById("claudePromptInput")?.addEventListener("input", () => {
  claudePromptDirty = true;
});
document.getElementById("btnClaudeRegenPrompt")?.addEventListener("click", () => {
  refreshAdaptivePromptInModal(true);
  showToast("Re-adapted prompt to current task & permission mode");
});
document.getElementById("formSolveClaude")?.addEventListener("submit", (ev) => {
  webmcp.handleDeclarativeSubmit(ev, "leio_form_solve_claude", async () => {
    const res = await startClaudeSolve();
    return { summary: res?.ok ? `Started ${res.job_id} (${res.primary})` : res?.error || "failed", ...res };
  });
});
document.getElementById("btnClaudeStop")?.addEventListener("click", async () => {
  if (!activeClaudeJobId) return;
  await fetchJson("/api/claude/solve/cancel", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ job_id: activeClaudeJobId }),
  });
  stopClaudePolling();
  showProgress(false);
  document.getElementById("btnClaudeStart").disabled = false;
  document.getElementById("btnClaudeStop").style.display = "none";
  document.getElementById("claudeStatusLine").textContent = "Cancelled by user";
  activeClaudeJobId = null;
  showToast("Stopped Claude run", "warn");
});
document.getElementById("btnClaudeCopy")?.addEventListener("click", async () => {
  if (!claudeLastOutput) return;
  try {
    await navigator.clipboard.writeText(claudeLastOutput);
    showToast("Copied Claude output to clipboard");
  } catch {
    showToast("Clipboard blocked by browser", "warn");
  }
});
document.getElementById("btnClaudeClose")?.addEventListener("click", () => {
  document.getElementById("claudeSolveDialog")?.close();
});

document.getElementById("btnSwapPath")?.addEventListener("click", () => {
  const fromEl = document.getElementById("pathFromInput");
  const toEl = document.getElementById("pathToInput");
  if (!fromEl || !toEl) return;
  const tmp = fromEl.value;
  fromEl.value = toEl.value;
  toEl.value = tmp;
  if (fromEl.value.trim() && toEl.value.trim()) findCallPath();
});

document.getElementById("btnCopySource")?.addEventListener("click", async () => {
  if (!lastSourceText) {
    showToast("No source snippet loaded", "warn");
    return;
  }
  try {
    await navigator.clipboard.writeText(lastSourceText);
    showToast(`Copied source snippet (${lastSourceLoc || "code"})`);
  } catch {
    showToast("Clipboard blocked by browser", "warn");
  }
});

document.getElementById("btnAddBoundary").addEventListener("click", async () => {
  const from = document.getElementById("boundaryFromInput").value.trim();
  const to = document.getElementById("boundaryToInput").value.trim();
  if (!from || !to) return;
  document.getElementById("boundaryFromInput").value = "";
  document.getElementById("boundaryToInput").value = "";
  const res = await applyBoundaryRules([...state.boundaryRules, { from, to, note: "interactive UI rule" }]);
  showToast(
    res.passed ? `Rule ${from} → ${to} passed (0 violations)` : `Rule ${from} → ${to}: ${res.violation_count} violation(s)!`,
    res.passed ? "ok" : "error"
  );
});

document.getElementById("facetSearchInput").addEventListener("input", () => loadFacets());
document.getElementById("toggleAllDeadCode")?.addEventListener("change", () => {
  if (lastDeadCodePayload) renderDeadCode(lastDeadCodePayload);
});

document.getElementById("repoSwitcher").addEventListener("change", async (ev) => {
  const slug = ev.target.value;
  docs.reset();
  showProgress(true);
  try {
    await fetchJson("/api/repos/switch", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ slug }),
    });
    state.selectedModule = null;
    state.selectedSymbolId = null;
    state.selectedConceptId = null;
    document.getElementById("pathFromInput").value = "";
    document.getElementById("pathToInput").value = "";
    await hydrateAllViews();
    connectSse();
    syncHash();
    showToast(`Switched Observatory to ${slug}`);
  } finally {
    showProgress(false);
  }
});

document.getElementById("webmcpPill").addEventListener("click", () => switchTab("webmcp"));
document.getElementById("btnThemeToggle").addEventListener("click", () => {
  const cur = document.documentElement.getAttribute("data-theme") || "light";
  applyTheme(cur === "light" ? "dark" : "light");
});

document.getElementById("btnWebmcpInvoke").addEventListener("click", async () => {
  const meta = document.getElementById("webmcpInvokeMeta");
  const out = document.getElementById("webmcpResultView");
  let args = {};
  try {
    args = JSON.parse(document.getElementById("webmcpArgsInput").value || "{}");
  } catch (err) {
    meta.textContent = `Invalid JSON: ${err.message}`;
    return;
  }
  meta.textContent = `Invoking ${state.selectedWebMcpTool}…`;
  const t0 = performance.now();
  try {
    const res = await webmcp.invokeLocal(state.selectedWebMcpTool, args);
    meta.textContent = `OK (${Math.round(performance.now() - t0)} ms) — ${res.summary}`;
    out.textContent = JSON.stringify(res, null, 2);
  } catch (err) {
    meta.textContent = `Error: ${err.message}`;
    out.textContent = String(err.stack || err.message);
  }
});

document.getElementById("btnRunAudit").addEventListener("click", async () => {
  const btn = document.getElementById("btnRunAudit");
  btn.disabled = true;
  btn.textContent = "Auditing…";
  showProgress(true);
  try {
    const res = await fetchJson("/api/audit/run", { method: "POST" });
    renderAuditPanel(res.audit);
    renderDeadCode(res.dead_code);
    await loadSignals();
    showToast(
      `Audit complete: ${res.audit.doctor_count} doctors, ${res.audit.warning_count} warnings (${res.audit.timing_ms} ms)`,
      res.audit.warning_count > 0 ? "warn" : "ok"
    );
  } finally {
    showProgress(false);
    btn.disabled = false;
    btn.innerHTML = `<span class="dot"></span>Audit`;
  }
});

document.getElementById("btnRefreshDiff").addEventListener("click", async () => {
  await loadDiffImpact();
  showToast("Diff Radar refreshed");
});
document.getElementById("btnCopyDiffContext").addEventListener("click", async () => {
  const btn = document.getElementById("btnCopyDiffContext");
  try {
    await navigator.clipboard.writeText(lastDiffContext || "");
    btn.textContent = "Copied ✓";
    showToast("Copied bounded agent diff context to clipboard");
    setTimeout(() => (btn.textContent = "Copy Agent Context"), 1800);
  } catch {
    btn.textContent = "Select & Copy Below";
    showToast("Clipboard blocked — copy from preview below", "warn");
    setTimeout(() => (btn.textContent = "Copy Agent Context"), 1800);
  }
});

document.getElementById("formPathFinder").addEventListener("submit", (ev) => {
  webmcp.handleDeclarativeSubmit(ev, "leio_form_find_path", async () => {
    switchTab("graph");
    const res = await findCallPath();
    return {
      summary: res.found ? `Found ${res.direction} path (${res.hop_count} hops)` : "No path found",
      ...res,
    };
  });
});

document.getElementById("formSymbolSearch").addEventListener("submit", (ev) => {
  webmcp.handleDeclarativeSubmit(ev, "leio_form_search_symbols", async () => {
    switchTab("graph");
    const data = await loadSymbols();
    return { summary: `Matched ${data.total} symbols`, total: data.total, items: data.items.slice(0, 25) };
  });
});

document.getElementById("formFcaSearch").addEventListener("submit", (ev) => {
  webmcp.handleDeclarativeSubmit(ev, "leio_form_search_fca", async () => {
    switchTab("fca");
    const data = await loadFcaConcepts();
    return { summary: `Matched ${data.total} FCA concepts`, total: data.total, items: data.items.slice(0, 25) };
  });
});

document.getElementById("formSparql").addEventListener("submit", (ev) => {
  webmcp.handleDeclarativeSubmit(ev, "leio_form_run_sparql", async () => {
    switchTab("knowledge");
    const res = await runSparql();
    const rows = res.data?.entities || res.data?.solutions || [];
    return { summary: `SPARQL returned ${rows.length} solutions`, solutions: rows, timing_ms: res.timing_ms };
  });
});

document.getElementById("formExplain").addEventListener("submit", (ev) => {
  webmcp.handleDeclarativeSubmit(ev, "leio_form_knowledge_explain", async () => {
    switchTab("knowledge");
    const res = await runExplain();
    return { summary: res.data?.summary || "done", data: res.data, timing_ms: res.timing_ms };
  });
});

document.getElementById("formKbQuery").addEventListener("submit", (ev) => {
  webmcp.handleDeclarativeSubmit(ev, "leio_form_query_kb", async () => {
    switchTab("knowledge");
    const res = await runKbQuery();
    return { summary: `${(res.data?.hits || []).length} KB hits`, hits: res.data?.hits || [] };
  });
});

document.getElementById("symbolSearch").addEventListener("input", () => loadSymbols());
document.getElementById("symbolModuleFilter").addEventListener("change", () => loadSymbols());
document.getElementById("symbolLangFilter").addEventListener("change", () => loadSymbols());
document.getElementById("symbolSort").addEventListener("change", () => loadSymbols());
document.getElementById("fcaSearch").addEventListener("input", () => loadFcaConcepts());
document.getElementById("fcaFamilyFilter").addEventListener("change", () => loadFcaConcepts());

async function hydrateAllViews() {
  const ov = await fetchJson("/api/overview");
  state.overview = ov;
  renderOverview(ov);

  const firstSym = ov.hotspots?.spotlights?.[0]?.id;
  const firstConcept = ov.fca?.default_concept;
  await Promise.all([
    loadSignals(),
    loadDiffImpact(),
    loadFacets(),
    loadFcaInsights(),
    loadSymbols(),
    firstSym ? openSymbol(firstSym, false) : Promise.resolve(),
    loadFcaConcepts(),
    firstConcept ? openConcept(firstConcept, false) : Promise.resolve(),
    runKbQuery(),
    loadWebMcpPlaybook(),
  ]);
}

async function applyHashState() {
  const h = parseHashState();
  suppressHashSync = true;
  try {
    const repoSel = document.getElementById("repoSwitcher");
    if (h.repo && repoSel && repoSel.style.display !== "none" && repoSel.value !== h.repo) {
      const hasOption = Array.from(repoSel.options).some((o) => o.value === h.repo);
      if (hasOption) {
        repoSel.value = h.repo;
        await fetchJson("/api/repos/switch", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ slug: h.repo }),
        });
        await hydrateAllViews();
        connectSse();
      }
    }
    if (h.tab) switchTab(h.tab);
    if (h.symbol) await openSymbol(h.symbol, false);
    if (h.concept) await openConcept(h.concept, false);
  } finally {
    suppressHashSync = false;
  }
}

window.addEventListener("hashchange", () => {
  applyHashState().catch((err) => console.error(err));
});

async function init() {
  initTheme();
  const initialHash = parseHashState();
  if (initialHash.tab) {
    suppressHashSync = true;
    switchTab(initialHash.tab);
    suppressHashSync = false;
  }
  webmcp = createWebMcpBridge({
    switchTab,
    fetchWebMcpManifest: async (signal) =>
      await fetchJson("/.well-known/webmcp.json", signal ? { signal } : {}),
    loadSignals,
    fetchOverview: async (signal) => {
      const ov = await fetchJson("/api/overview", signal ? { signal } : {});
      state.overview = ov;
      renderOverview(ov);
      return ov;
    },
    runLiveAudit: async () => {
      const res = await fetchJson("/api/audit/run", { method: "POST" });
      renderAuditPanel(res.audit);
      renderDeadCode(res.dead_code);
      return res;
    },
    loadDiffImpact,
    findCallPath,
    loadFcaInsights,
    checkBoundaries: async (rules) => (rules ? await applyBoundaryRules(rules) : await fetchJson("/api/boundaries")),
    loadFacets,
    highlightFinding,
    inspectModule: (modId) => {
      switchTab("overview");
      const mg = state.overview?.module_graph || { nodes: [], edges: [], total_modules: 0, shown_modules: 0 };
      const chosen = modId || mg.nodes[0]?.id || "";
      state.selectedModule = chosen;
      if (state.overview) {
        renderModuleDag(mg);
        renderModuleInspector(mg, chosen);
      }
      return {
        total_modules: mg.total_modules,
        shown_modules: mg.shown_modules,
        edges: mg.edges,
        focused: mg.nodes.find((n) => n.id === chosen) || null,
      };
    },
    searchSymbols: async (opts) => {
      switchTab("graph");
      return await loadSymbols(opts);
    },
    openSymbol,
    openConcept,
    searchConcepts: async (q, family) => {
      switchTab("fca");
      return await loadFcaConcepts(q, family);
    },
    runSparql,
    runExplain,
    runKbQuery,
    prepareAdaptivePrompt,
    solveWithClaude: async (opts = {}) => {
      const mode = opts.mode || "plan";
      const model = opts.model || "auto_fable";
      let prompt = (opts.prompt || "").trim();
      if (!prompt) {
        const adapted = await prepareAdaptivePrompt({
          signal_id: opts.signal_id || "",
          mode,
        });
        prompt = adapted.prompt || "";
      }
      return await fetchJson("/api/claude/solve", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ mode, model, prompt, signal_id: opts.signal_id || "" }),
      });
    },
  });

  webmcp.subscribe((status) => renderWebMcpPanel(status));

  const readyPromise = (async () => {
    await loadRepos();
    await hydrateAllViews();
    await applyHashState();
    connectSse();
  })();

  await webmcp.registerAll(readyPromise);
  renderWebMcpPanel(webmcp.getStatus());
}

init().catch((err) => {
  document.getElementById("repoMeta").textContent = `Load error: ${err.message}`;
  console.error(err);
});

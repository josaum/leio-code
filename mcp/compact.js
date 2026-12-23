/** Compact successful editing-loop results; full=true retains the diagnostic packet. */
const pick = (value, keys) => Object.fromEntries(keys.filter(k => value?.[k] !== undefined).map(k => [k,value[k]]));

function formatCompactText(toolFamily, lean) {
  const lines = [typeof lean.summary === "string" ? lean.summary : "LEIO result"];
  if (toolFamily === "context") {
    const ctx = lean.entities?.[0] ?? {};
    if (ctx.read_plan) {
      lines.push(`Reading plan uses ${ctx.read_plan.source_bytes} of ${ctx.read_plan.budget_bytes} source bytes`);
      for (const f of ctx.read_plan.files) {
        const ranges = f.ranges.map(r => `${r.start_line}-${r.end_line}`).join(", ");
        lines.push(`- [${f.role}] ${f.path} lines ${ranges}`);
      }
      lines.push("Original file ranking");
    }
    for (const f of ctx.files_to_read ?? []) {
      const syms = (f.symbols ?? []).map(s => `${s.name}:${s.line ?? "?"}`).join(", ");
      lines.push(`- ${f.path}${syms ? ` [${syms}]` : ""}`);
    }
    for (const t of (ctx.tests_to_run ?? []).slice(0, 3)) {
      if (t?.command) lines.push(`test: ${t.command}`);
    }
    for (const r of (ctx.risk_notes ?? []).slice(0, 3)) {
      lines.push(`risk: ${r}`);
    }
  } else if (toolFamily === "nav") {
    for (const row of (lean.entities ?? []).slice(0, 10)) {
      const loc = row.path ? `${row.path}${row.line ? `:${row.line}` : ""}` : "";
      lines.push(`- [${row.role ?? "item"}${row.index !== undefined ? ` #${row.index}` : ""}] ${loc} ${row.symbol ?? ""}`.trim());
    }
  } else if (toolFamily === "graph") {
    for (const row of (lean.entities ?? []).slice(0, 12)) {
      if (row.path || row.name || row.qual_name || row.import) {
        const loc = row.path ? `${row.path}${row.line ? `:${row.line}` : ""}` : "";
        lines.push(`- ${loc} ${row.qual_name ?? row.name ?? row.import ?? ""}`.trim());
      }
    }
  }
  return lines.join("\n");
}

export function compactEditingResult(result, {full = false, scope = {}} = {}) {
  const original = result.structuredContent;
  if (full || !original?.ok || !["context","graph","nav"].includes(original.tool_family)) return result;
  const data = pick(original,["ok","exit_code","repo_root","tool_family","orientation","next_calls","kind_catalog_warning"]);
  const envelope = original.envelope;
  if (!envelope) return result;
  const lean = pick(envelope,["schema_version","query_id","kind","summary","timing_ms"]);
  lean.evidence = (envelope.evidence ?? []).slice(0,3);
  lean.warnings = envelope.warnings ?? [];
  if (original.tool_family === "context") {
    const context = envelope.entities?.[0] ?? {};
    const rankedFiles = context.files_to_read ?? [];
    const visibleFiles = rankedFiles.slice(0, scope.limit ?? 5);
    lean.entities = [{...pick(context,["task","diff_summary","instruction_sources","memory_sources","verification_anchors","tests_to_run","risk_notes","read_plan"]),
      files_to_read:visibleFiles.map(row => ({...pick(row,["path","language","reasons"]),symbols:row.symbols?.slice(0,3)})),
      omitted_files:rankedFiles.length-visibleFiles.length}];
    const codec = context.selection_policy?.codec;
    if (codec) {
      // Keep the model identity and fit state visible without the full trace.
      const receipt = pick(codec, ["requested", "status", "mode", "cache", "files_with_bonus"]);
      if (codec.model) receipt.model = pick(codec.model, ["model_id", "width", "student"]);
      lean.entities[0].selection_policy = {codec: receipt};
    }
    lean.meta = pick(envelope.meta,["workspace_profile"]);
  } else if (original.tool_family === "nav") {
    const current = envelope.entities?.find(row => row.role === "current");
    const graphMode = envelope.meta?.navigation_mode === "graph";
    lean.entities = (envelope.entities ?? []).filter(row => !(row.role === "result" && current && row.graph_symbol && row.graph_symbol === current.graph_symbol))
      .map(row => graphMode ? pick(row,["role","index","path","line","symbol","kind","graph_symbol","source"]) : {...row});
    lean.meta = pick(envelope.meta,["action","history_len","future_len","session","navigation_mode","followed_edge","result_page"]);
    if (!graphMode) lean.meta.lattice = envelope.meta?.lattice;
    else lean.warnings = lean.warnings.filter(w => !(typeof w === "string" && w.startsWith("lattice ")));
    if (lean.meta.result_page) lean.meta.result_page = {...lean.meta.result_page,query:pick(lean.meta.result_page.query,["kind","needle"])};
  } else {
    lean.entities = (envelope.entities ?? []).slice(0,20).map(row => ({...row}));
    lean.meta = {...pick(envelope.meta,["kind","direction"]), returned:lean.entities.length,total:envelope.entities?.length ?? 0,truncated:(envelope.entities?.length ?? 0)>20};
  }
  data.envelope = lean;
  data.limitation = "Source and indexed relationships are engineering observations, not runtime proof.";
  data.next_calls = (data.next_calls ?? []).slice(0,3);
  for (const row of lean.entities ?? []) {
    const needle = row.graph_symbol ?? (typeof row.symbol === "string" && row.symbol.startsWith("urn:") ? row.symbol : undefined);
    if (needle) row.open = {tool:"leio_code_nav",arguments:{repo_root:original.repo_root,...pick(scope,["index_path","session"]),kind:"goto",needle}};
  }
  data.diagnostics = {tool:`leio_code_${original.tool_family}`,arguments:{...scope,repo_root:original.repo_root,full:true}};
  // Source text appears once, in structuredContent. The text block is a compact grounded digest.
  return {...result,content:[{type:"text",text:formatCompactText(original.tool_family, lean)}],structuredContent:data};
}

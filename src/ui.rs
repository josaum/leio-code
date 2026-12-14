//! Embedded, zero-dependency HTTP/1.1 LEIO Code Observatory & WebMCP server (`leio-code ui`).
//!
//! Features:
//! - Light-Mode-default WCAG 2.0 AA/AAA UI embedded via `include_str!`.
//! - 100% W3C WebMCP compliance (14 imperative tools + 6 declarative HTML form tools + `/.well-known/webmcp.json`).
//! - In-process warm Oxigraph `FormalStore` (`sparql_with_store`), in-process Pure-Arrow `kb`, and in-process `doctors`.
//! - Live Dirty-Tree Blast Radius & Co-Edit Radar (`git status` + `playbook.json`).
//! - Multi-Hop Call Path BFS (`A -> B`) + Env/Route/Redis/Cartridge Facet Lineage.
//! - FCA Insight Lenses (Undocumented Hotspots, Tangled Files, Cross-Module Twins).
//! - Declarative Module Boundary Guardrails (`.leio-code/config.toml` + live rules).
//! - Live SSE filesystem watcher (`notify`) + Multi-Repo Switcher (`--extra-repo`).

mod hotspots;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{Map, Value, json};

use crate::code_graph::{default_code_graph_output_dir, export_code_graph};
use crate::doctors::run_all_doctors;
use crate::export::{default_formal_context_output_dir, export_formal_context};
use crate::graph_query::query_dead_code;
use crate::indexer::{build_or_update_index, default_index_path, load_or_build_index};
use crate::kb::{load_registry, query_kb};
use crate::knowledge::compile_knowledge;
use crate::knowledge_explain::{explain_knowledge, sparql_with_store};
use crate::knowledge_graph::{FormalStore, load_formal_store};

const INDEX_HTML: &str = include_str!("../assets/observatory/index.html");
const STYLES_CSS: &str = include_str!("../assets/observatory/styles.css");
const APP_JS: &str = include_str!("../assets/observatory/app.js");
const WEBMCP_JS: &str = include_str!("../assets/observatory/webmcp.js");

/// Configuration for `leio-code ui`.
#[derive(Debug, Clone)]
pub struct UiOptions {
    pub repo_root: PathBuf,
    pub extra_repos: Vec<PathBuf>,
    pub host: String,
    pub port: u16,
    pub open_browser: bool,
}

#[derive(Debug, Clone)]
struct SymbolRow {
    id: String,
    name: String,
    qual_name: String,
    kind: String,
    path: String,
    line: u64,
    language: String,
    module: String,
    fan_in: usize,
    fan_out: usize,
    callsite_count: usize,
    fca_concept_id: Option<String>,
}

impl SymbolRow {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "qual_name": self.qual_name,
            "kind": self.kind,
            "path": self.path,
            "line": self.line,
            "language": self.language,
            "module": self.module,
            "fan_in": self.fan_in,
            "fan_out": self.fan_out,
            "callsite_count": self.callsite_count,
            "fca_concept_id": self.fca_concept_id,
        })
    }
}

#[derive(Debug, Clone)]
struct ConceptMember {
    object_id: String,
    kind: String,
    label: String,
    family: String,
}

impl ConceptMember {
    fn to_json(&self) -> Value {
        json!({
            "object_id": self.object_id,
            "kind": self.kind,
            "label": self.label,
            "family": self.family,
        })
    }
}

#[derive(Debug, Clone)]
struct BoundaryRule {
    from: String,
    to: String,
    note: String,
}

#[derive(Default)]
struct StoreData {
    loading_state: String,
    load_timing_ms: f64,
    load_error: Option<String>,

    graph_manifest: Value,
    fca_manifest: Value,
    arrow_manifest: Value,
    formal_meta: Value,
    index_summary: Value,

    qc: Value,
    lattice: Value,

    concepts_by_id: HashMap<String, Value>,
    members_by_concept: HashMap<String, Vec<ConceptMember>>,
    peers_by_concept: HashMap<String, Vec<String>>,
    fca_families: Vec<(String, usize)>,
    default_concept: String,

    symbol_rows: Vec<SymbolRow>,
    symbols_by_id: HashMap<String, usize>,
    top_fan_in: Vec<Value>,
    top_fan_out: Vec<Value>,
    spotlights: Vec<Value>,

    module_graph: Value,
    module_edges_raw: Vec<(String, String, usize, Vec<String>)>,
    boundary_rules: Vec<BoundaryRule>,

    formal_predicates: Vec<Value>,
    formal_sampled: bool,

    callees_adj: HashMap<usize, Vec<usize>>,
    importers_by_path: HashMap<String, Vec<String>>,
    file_symbol_counts: HashMap<String, usize>,
    fca_insights: Value,
    facets_cache: Value,

    kb_names: Vec<String>,
    default_kb: Option<String>,

    audit_cache: Option<Value>,
    dead_code_cache: Option<Vec<Value>>,
}

struct ObservatoryStore {
    slug: String,
    repo_root: PathBuf,
    leio_dir: PathBuf,
    exports_dir: PathBuf,
    ready_gate: (Mutex<bool>, Condvar),
    data: RwLock<StoreData>,
    wiki: Mutex<Option<hotspots::Headings>>,
    formal_store: Mutex<Option<Arc<FormalStore>>>,
    fs_change_seq: AtomicU64,
    last_fs_path: Mutex<String>,
    _watcher: Mutex<Option<RecommendedWatcher>>,
}

impl ObservatoryStore {
    fn new(repo_root: PathBuf, slug: String) -> Arc<Self> {
        let leio_dir = repo_root.join(".leio-code");
        let exports_dir = leio_dir.join("exports");

        let mut init_data = StoreData {
            loading_state: "initializing".to_string(),
            ..Default::default()
        };
        init_data.graph_manifest =
            read_json_or_empty(&exports_dir.join("code-graph-v1/manifest.json"));
        init_data.fca_manifest =
            read_json_or_empty(&exports_dir.join("formal-context-v1/manifest.json"));
        init_data.arrow_manifest =
            read_json_or_empty(&exports_dir.join("arrow-nodes-v1/manifest.json"));
        init_data.formal_meta = read_json_or_empty(&exports_dir.join("knowledge-v1/formal.json"));
        init_data.index_summary = read_json_or_empty(&leio_dir.join("index-summary.json"));

        let store = Arc::new(Self {
            slug,
            repo_root,
            leio_dir,
            exports_dir,
            ready_gate: (Mutex::new(false), Condvar::new()),
            data: RwLock::new(init_data),
            wiki: Mutex::new(None),
            formal_store: Mutex::new(None),
            fs_change_seq: AtomicU64::new(0),
            last_fs_path: Mutex::new(String::new()),
            _watcher: Mutex::new(None),
        });

        store.start_fs_watcher();

        let bg = Arc::clone(&store);
        thread::spawn(move || {
            bg.hydrate();
        });
        store.prewarm_formal_background();
        store
    }

    fn new_hydrated_sync(repo_root: PathBuf) -> Arc<Self> {
        let slug = repo_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("repo")
            .to_string();
        let leio_dir = repo_root.join(".leio-code");
        let exports_dir = leio_dir.join("exports");

        let mut init_data = StoreData {
            loading_state: "initializing".to_string(),
            ..Default::default()
        };
        init_data.graph_manifest =
            read_json_or_empty(&exports_dir.join("code-graph-v1/manifest.json"));
        init_data.fca_manifest =
            read_json_or_empty(&exports_dir.join("formal-context-v1/manifest.json"));
        init_data.arrow_manifest =
            read_json_or_empty(&exports_dir.join("arrow-nodes-v1/manifest.json"));
        init_data.formal_meta = read_json_or_empty(&exports_dir.join("knowledge-v1/formal.json"));
        init_data.index_summary = read_json_or_empty(&leio_dir.join("index-summary.json"));

        let store = Arc::new(Self {
            slug,
            repo_root,
            leio_dir,
            exports_dir,
            ready_gate: (Mutex::new(false), Condvar::new()),
            data: RwLock::new(init_data),
            wiki: Mutex::new(None),
            formal_store: Mutex::new(None),
            fs_change_seq: AtomicU64::new(0),
            last_fs_path: Mutex::new(String::new()),
            _watcher: Mutex::new(None),
        });
        store.hydrate();
        store
    }

    fn start_fs_watcher(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let root = self.repo_root.clone();
        let watcher =
            notify::recommended_watcher(move |res: std::result::Result<Event, notify::Error>| {
                let Ok(ev) = res else { return };
                let Some(st) = weak.upgrade() else { return };
                for p in &ev.paths {
                    let Ok(rel) = p.strip_prefix(&root) else {
                        continue;
                    };
                    let s = rel.to_string_lossy().replace('\\', "/");
                    if s.is_empty()
                        || s.starts_with(".git/")
                        || s.starts_with(".leio-code/")
                        || s.starts_with("target/")
                        || s.starts_with("node_modules/")
                        || s.contains("__pycache__")
                        || s.ends_with(".DS_Store")
                    {
                        continue;
                    }
                    if let Ok(mut lp) = st.last_fs_path.lock() {
                        *lp = s;
                    }
                    st.fs_change_seq.fetch_add(1, Ordering::Relaxed);
                    break;
                }
            });
        if let Ok(mut w) = watcher
            && w.watch(&self.repo_root, RecursiveMode::Recursive).is_ok()
            && let Ok(mut slot) = self._watcher.lock()
        {
            *slot = Some(w);
        }
    }

    fn wait_ready(&self) {
        let (lock, cvar) = &self.ready_gate;
        let mut ready = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*ready {
            ready = cvar.wait(ready).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn warm_formal_store(&self) -> Result<Arc<FormalStore>> {
        let mut guard = self.formal_store.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref existing) = *guard {
            return Ok(Arc::clone(existing));
        }
        let loaded = Arc::new(load_formal_store(&self.repo_root)?);
        *guard = Some(Arc::clone(&loaded));
        Ok(loaded)
    }

    fn hydrate(&self) {
        let t0 = Instant::now();
        if let Ok(mut d) = self.data.write() {
            d.loading_state = "loading code-graph & FCA lattice".to_string();
        }

        let graph_manifest =
            read_json_or_empty(&self.exports_dir.join("code-graph-v1/manifest.json"));
        let fca_manifest =
            read_json_or_empty(&self.exports_dir.join("formal-context-v1/manifest.json"));
        let arrow_manifest =
            read_json_or_empty(&self.exports_dir.join("arrow-nodes-v1/manifest.json"));
        let formal_meta = read_json_or_empty(&self.exports_dir.join("knowledge-v1/formal.json"));
        let index_summary = read_json_or_empty(&self.leio_dir.join("index-summary.json"));
        let qc = read_json_or_empty(&self.exports_dir.join("code-graph-v1/query-cache.json"));
        let lattice = read_json_or_empty(&self.exports_dir.join("formal-context-v1/lattice.json"));

        let (kb_names, default_kb) = discover_kbs_in_process(&self.repo_root);
        let (formal_predicates, formal_sampled) =
            scan_formal_predicates(&self.exports_dir.join("knowledge-v1/formal.nq"));
        let boundary_rules = load_boundary_rules(&self.leio_dir.join("config.toml"));
        let facets_cache = extract_facets(&self.leio_dir.join("index.json"), &self.repo_root);

        let mut built = StoreData {
            loading_state: "ready".to_string(),
            load_timing_ms: 0.0,
            load_error: None,
            graph_manifest,
            fca_manifest,
            arrow_manifest,
            formal_meta,
            index_summary,
            qc,
            lattice,
            kb_names,
            default_kb,
            formal_predicates,
            formal_sampled,
            boundary_rules,
            facets_cache,
            ..Default::default()
        };

        build_indices(&mut built);
        built.load_timing_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;

        if let Ok(mut d) = self.data.write() {
            built.audit_cache = d.audit_cache.clone();
            built.dead_code_cache = d.dead_code_cache.clone();
            *d = built;
        }
        // Reset cached formal store on reload so next query reflects fresh formal.nq
        if let Ok(mut fs_guard) = self.formal_store.lock() {
            *fs_guard = None;
        }

        let (lock, cvar) = &self.ready_gate;
        if let Ok(mut ready) = lock.lock() {
            *ready = true;
            cvar.notify_all();
        }
    }

    fn prewarm_formal_background(self: &Arc<Self>) {
        if !self.exports_dir.join("knowledge-v1/formal.nq").is_file() {
            return;
        }
        let bg = Arc::clone(self);
        thread::spawn(move || {
            bg.wait_ready();
            let _ = bg.warm_formal_store();
        });
    }

    fn reload_sync(&self) {
        let (lock, _) = &self.ready_gate;
        if let Ok(mut ready) = lock.lock() {
            *ready = false;
        }
        *self.wiki.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.formal_store.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.hydrate();
    }

    /// Build or refresh missing/stale `.leio-code` index, code-graph, FCA lattice, and knowledge artifacts in-process.
    fn bootstrap_exports(&self, force: bool) -> Value {
        let t0 = Instant::now();
        let mut steps: Vec<Value> = Vec::new();
        let index_path = default_index_path(&self.repo_root);

        let s0 = Instant::now();
        let index = match build_or_update_index(&self.repo_root, &index_path, true) {
            Ok(idx) => {
                steps.push(json!({
                    "step": "index",
                    "ok": true,
                    "files": idx.files.len(),
                    "timing_ms": s0.elapsed().as_millis() as u64,
                }));
                idx
            }
            Err(err) => {
                steps.push(json!({
                    "step": "index",
                    "ok": false,
                    "error": err.to_string(),
                    "timing_ms": s0.elapsed().as_millis() as u64,
                }));
                return json!({
                    "ok": false,
                    "error": format!("index build failed: {err}"),
                    "steps": steps,
                    "timing_ms": t0.elapsed().as_millis() as u64,
                });
            }
        };

        let cg_dir = default_code_graph_output_dir(&self.repo_root);
        if force || !cg_dir.join("query-cache.json").is_file() {
            let s = Instant::now();
            match export_code_graph(&index, &self.repo_root, &cg_dir) {
                Ok(env) => steps.push(json!({
                    "step": "code-graph",
                    "ok": true,
                    "summary": env.summary,
                    "timing_ms": s.elapsed().as_millis() as u64,
                })),
                Err(err) => steps.push(json!({
                    "step": "code-graph",
                    "ok": false,
                    "error": err.to_string(),
                    "timing_ms": s.elapsed().as_millis() as u64,
                })),
            }
        }

        let fca_dir = default_formal_context_output_dir(&self.repo_root);
        if force || !fca_dir.join("lattice.json").is_file() {
            let s = Instant::now();
            match export_formal_context(&index, &self.repo_root, &fca_dir) {
                Ok(env) => steps.push(json!({
                    "step": "formal-context",
                    "ok": true,
                    "summary": env.summary,
                    "timing_ms": s.elapsed().as_millis() as u64,
                })),
                Err(err) => steps.push(json!({
                    "step": "formal-context",
                    "ok": false,
                    "error": err.to_string(),
                    "timing_ms": s.elapsed().as_millis() as u64,
                })),
            }
        }

        if force || !self.exports_dir.join("knowledge-v1/formal.nq").is_file() {
            let s = Instant::now();
            match compile_knowledge(&self.repo_root) {
                Ok(env) => steps.push(json!({
                    "step": "knowledge",
                    "ok": true,
                    "summary": env.summary,
                    "timing_ms": s.elapsed().as_millis() as u64,
                })),
                Err(err) => steps.push(json!({
                    "step": "knowledge",
                    "ok": false,
                    "error": err.to_string(),
                    "timing_ms": s.elapsed().as_millis() as u64,
                })),
            }
        }

        self.reload_sync();
        let all_ok = steps
            .iter()
            .all(|s| s.get("ok").and_then(Value::as_bool).unwrap_or(false));
        json!({
            "ok": all_ok,
            "steps": steps,
            "timing_ms": t0.elapsed().as_millis() as u64,
            "overview": self.get_overview(),
        })
    }

    fn get_health(&self) -> Value {
        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        let oxigraph_warm = self
            .formal_store
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);
        json!({
            "ok": true,
            "slug": self.slug,
            "repo": self.repo_root.display().to_string(),
            "status": d.loading_state,
            "load_timing_ms": d.load_timing_ms,
            "oxigraph_warm": oxigraph_warm,
            "fs_seq": self.fs_change_seq.load(Ordering::Relaxed),
        })
    }

    fn get_boundaries(&self) -> Value {
        self.wait_ready();
        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        evaluate_boundaries(&d.boundary_rules, &d.module_edges_raw)
    }

    fn set_boundary_rules(&self, rules: Vec<BoundaryRule>) -> Value {
        self.wait_ready();
        let mut d = self.data.write().unwrap_or_else(|e| e.into_inner());
        d.boundary_rules = rules;
        let eval = evaluate_boundaries(&d.boundary_rules, &d.module_edges_raw);
        // Also annotate module_graph edges with violation flags
        let rules_clone = d.boundary_rules.clone();
        annotate_module_graph_violations(&mut d.module_graph, &rules_clone);
        eval
    }

    fn get_facets(&self, kind_filter: &str, q: &str) -> Value {
        self.wait_ready();
        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        let low = q.trim().to_lowercase();
        let filter_list = |key: &str| -> Vec<Value> {
            d.facets_cache
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|item| {
                    if low.is_empty() {
                        return true;
                    }
                    item.to_string().to_lowercase().contains(&low)
                })
                .take(80)
                .cloned()
                .collect()
        };

        let counts = d
            .facets_cache
            .get("counts")
            .cloned()
            .unwrap_or_else(|| json!({}));

        if !kind_filter.is_empty() {
            let items = filter_list(kind_filter);
            return json!({ "kind": kind_filter, "counts": counts, "total": items.len(), "items": items });
        }
        json!({
            "counts": counts,
            "env_vars": filter_list("env_vars"),
            "api_routes": filter_list("api_routes"),
            "redis_keys": filter_list("redis_keys"),
            "cartridges": filter_list("cartridges"),
        })
    }

    fn get_overview(&self) -> Value {
        self.wait_ready();
        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        let repo_name = self
            .repo_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("repo");
        let revision = d
            .graph_manifest
            .get("revision")
            .and_then(Value::as_str)
            .unwrap_or("");
        let rev_short: String = revision.chars().take(7).collect();

        let artifact_paths = [
            "code-graph-v1/manifest.json",
            "code-graph-v1/query-cache.json",
            "formal-context-v1/manifest.json",
            "formal-context-v1/lattice.json",
            "arrow-nodes-v1/nodes.arrow",
            "knowledge-v1/formal.nq",
        ];
        let artifacts: Vec<Value> = artifact_paths
            .iter()
            .map(|p| json!({ "path": p, "present": self.exports_dir.join(p).exists() }))
            .collect();

        let headings = d
            .lattice
            .get("heading_objects")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut heading_titles: HashMap<String, String> = HashMap::new();
        for h in &headings {
            if let Some(id) = h.get("id").and_then(Value::as_str) {
                let title = h.get("title").and_then(Value::as_str).unwrap_or(id);
                heading_titles.insert(id.to_string(), title.to_string());
            }
        }
        let alignments = d
            .lattice
            .get("heading_alignment")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let sample_alignments: Vec<Value> = alignments
            .iter()
            .take(40)
            .filter_map(|a| {
                let src = a.get("source_uri").and_then(Value::as_str)?;
                let tgt = a.get("target_uri").and_then(Value::as_str)?;
                let title = heading_titles.get(src).map(String::as_str).unwrap_or(src);
                Some(json!({ "source_uri": src, "title": title, "target_uri": tgt }))
            })
            .collect();

        let families_json: Vec<Value> = d
            .fca_families
            .iter()
            .take(40)
            .map(|(f, c)| json!({ "family": f, "count": c }))
            .collect();

        let indexed_files = d
            .index_summary
            .get("file_count")
            .and_then(Value::as_u64)
            .or_else(|| {
                d.fca_manifest
                    .get("object_kinds")
                    .and_then(|k| k.get("file"))
                    .and_then(Value::as_u64)
            })
            .unwrap_or(0);

        let boundaries = evaluate_boundaries(&d.boundary_rules, &d.module_edges_raw);
        let oxigraph_warm = self
            .formal_store
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);

        json!({
            "status": d.loading_state,
            "load_timing_ms": d.load_timing_ms,
            "load_error": d.load_error,
            "oxigraph_warm": oxigraph_warm,
            "repo": {
                "slug": self.slug,
                "name": repo_name,
                "root": self.repo_root.display().to_string(),
                "revision": revision,
                "revision_short": rev_short,
                "indexed_at": d.graph_manifest.get("indexed_at").and_then(Value::as_str).unwrap_or(""),
                "exported_at": d.graph_manifest.get("exported_at").and_then(Value::as_str).unwrap_or(""),
                "graph_iri": d.graph_manifest.get("graph_iri").and_then(Value::as_str).unwrap_or(""),
                "languages": d.graph_manifest.get("language_counts").cloned().unwrap_or_else(|| json!({})),
            },
            "metrics": {
                "indexed_files": indexed_files,
                "parsed_files": d.graph_manifest.get("parsed_file_count").and_then(Value::as_u64).unwrap_or(0),
                "symbols": d.graph_manifest.get("symbol_count").and_then(Value::as_u64).unwrap_or(0),
                "import_edges": d.graph_manifest.get("import_edge_count").and_then(Value::as_u64).unwrap_or(0),
                "call_edges": d.graph_manifest.get("call_edge_count").and_then(Value::as_u64).unwrap_or(0),
                "resolved_calls": d.graph_manifest.get("resolved_call_edge_count").and_then(Value::as_u64).unwrap_or(0),
                "fca_objects": d.fca_manifest.get("object_count").and_then(Value::as_u64).unwrap_or(0),
                "fca_attributes": d.fca_manifest.get("attribute_count").and_then(Value::as_u64).unwrap_or(0),
                "fca_incidences": d.fca_manifest.get("incidence_count").and_then(Value::as_u64).unwrap_or(0),
                "fca_concepts": d.concepts_by_id.len(),
                "object_kinds": d.fca_manifest.get("object_kinds").cloned().unwrap_or_else(|| json!({})),
                "arrow_nodes": d.arrow_manifest.get("row_count").and_then(Value::as_u64).unwrap_or(0),
                "arrow_fca_tags": d.arrow_manifest.get("fca").and_then(|f| f.get("tags_added")).and_then(Value::as_u64).unwrap_or(0),
                "formal_triples": d.formal_meta.get("triples").and_then(Value::as_u64).unwrap_or(0),
                "wiki_sections": headings.len(),
                "facets": d.facets_cache.get("counts").cloned().unwrap_or_else(|| json!({})),
            },
            "audit": d.audit_cache,
            "module_graph": d.module_graph,
            "boundaries": boundaries,
            "hotspots": {
                "fan_in": d.top_fan_in,
                "fan_out": d.top_fan_out,
                "spotlights": d.spotlights,
            },
            "fca": {
                "schema": d.lattice.get("schema").and_then(Value::as_str).unwrap_or(""),
                "functor": d.lattice.get("functor").cloned().unwrap_or_else(|| json!({})),
                "heading_functor": d.lattice.get("heading_functor").cloned().unwrap_or_else(|| json!({})),
                "total_headings": alignments.len(),
                "sample_alignments": sample_alignments,
                "families": families_json,
                "default_concept": d.default_concept,
                "provenance": d.lattice.get("provenance").cloned().unwrap_or_else(|| json!({})),
            },
            "knowledge": {
                "formal": d.formal_meta,
                "predicates": d.formal_predicates,
                "sampled": d.formal_sampled,
                "kbs": d.kb_names,
                "default_kb": d.default_kb,
            },
            "artifacts": artifacts,
        })
    }

    fn search_symbols(&self, qs: &HashMap<String, String>) -> Value {
        self.wait_ready();
        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        let q = qs
            .get("q")
            .map(|s| s.trim().to_lowercase())
            .unwrap_or_default();
        let module = qs.get("module").map(|s| s.trim()).unwrap_or("");
        let language = qs
            .get("language")
            .map(|s| s.trim().to_lowercase())
            .unwrap_or_default();
        let sort_key = qs.get("sort").map(|s| s.trim()).unwrap_or("fan_in");
        let limit = qs
            .get("limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(80)
            .clamp(1, 200);

        let mut matched: Vec<&SymbolRow> = d
            .symbol_rows
            .iter()
            .filter(|r| {
                if !module.is_empty() && r.module != module {
                    return false;
                }
                if !language.is_empty() && r.language.to_lowercase() != language {
                    return false;
                }
                if !q.is_empty()
                    && !r.qual_name.to_lowercase().contains(&q)
                    && !r.path.to_lowercase().contains(&q)
                    && !r.module.to_lowercase().contains(&q)
                {
                    return false;
                }
                true
            })
            .collect();

        match sort_key {
            "fan_out" => matched.sort_by(|a, b| {
                b.fan_out
                    .cmp(&a.fan_out)
                    .then_with(|| b.fan_in.cmp(&a.fan_in))
                    .then_with(|| a.qual_name.cmp(&b.qual_name))
            }),
            "name" => matched.sort_by(|a, b| {
                a.qual_name
                    .to_lowercase()
                    .cmp(&b.qual_name.to_lowercase())
                    .then_with(|| a.path.cmp(&b.path))
            }),
            _ => matched.sort_by(|a, b| {
                b.fan_in
                    .cmp(&a.fan_in)
                    .then_with(|| b.fan_out.cmp(&a.fan_out))
                    .then_with(|| a.qual_name.cmp(&b.qual_name))
            }),
        }

        let total = matched.len();
        let items: Vec<Value> = matched
            .into_iter()
            .take(limit)
            .map(SymbolRow::to_json)
            .collect();
        json!({ "total": total, "items": items })
    }

    fn get_symbol_detail(&self, raw_id: &str) -> Option<Value> {
        self.wait_ready();
        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        let row = d
            .symbols_by_id
            .get(raw_id)
            .map(|&idx| &d.symbol_rows[idx])
            .or_else(|| {
                d.symbol_rows
                    .iter()
                    .find(|r| r.qual_name == raw_id || r.name == raw_id)
            })?;

        let callers_raw =
            d.qc.get("callers_by_symbol")
                .and_then(|m| m.get(&row.id))
                .and_then(Value::as_array);
        let callees_raw =
            d.qc.get("callees_by_symbol")
                .and_then(|m| m.get(&row.id))
                .and_then(Value::as_array);
        let callsites_raw =
            d.qc.get("callsites_by_symbol")
                .and_then(|m| m.get(&row.id))
                .and_then(Value::as_array);

        let hydrate = |v: &Value| -> Value {
            if let Some(s) = v.as_str() {
                if let Some(&idx) = d.symbols_by_id.get(s) {
                    return d.symbol_rows[idx].to_json();
                }
                return json!({ "id": s, "qual_name": s, "path": "", "line": 0, "module": "" });
            }
            if let Some(obj) = v.as_object() {
                let tid = obj
                    .get("symbol")
                    .or_else(|| obj.get("iri"))
                    .or_else(|| obj.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(&idx) = d.symbols_by_id.get(tid) {
                    return d.symbol_rows[idx].to_json();
                }
                let p = obj.get("path").and_then(Value::as_str).unwrap_or("");
                let qn = obj
                    .get("qual_name")
                    .or_else(|| obj.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or(tid);
                return json!({
                    "id": tid,
                    "qual_name": qn,
                    "path": p,
                    "line": obj.get("line").and_then(Value::as_u64).unwrap_or(0),
                    "module": module_zone_of_path(p),
                });
            }
            json!({ "id": v.to_string(), "qual_name": v.to_string(), "path": "", "line": 0, "module": "" })
        };

        let total_callers = callers_raw.map_or(0, Vec::len);
        let total_callees = callees_raw.map_or(0, Vec::len);
        let callers: Vec<Value> = callers_raw
            .into_iter()
            .flatten()
            .take(60)
            .map(hydrate)
            .collect();
        let callees: Vec<Value> = callees_raw
            .into_iter()
            .flatten()
            .take(60)
            .map(hydrate)
            .collect();
        let callsites: Vec<Value> = callsites_raw
            .into_iter()
            .flatten()
            .take(40)
            .cloned()
            .collect();

        let source =
            read_source_window(&self.repo_root, &row.path, row.line.max(1) as usize, 6, 24);
        let fca_concept = row.fca_concept_id.as_ref().and_then(|cid| {
            d.concepts_by_id.get(cid).map(|c| {
                json!({
                    "id": cid,
                    "label": c.get("label").and_then(Value::as_str).unwrap_or(""),
                    "family": c.get("family").and_then(Value::as_str).unwrap_or(""),
                    "parents": c.get("parents").cloned().unwrap_or_else(|| json!([])),
                    "children": c.get("children").cloned().unwrap_or_else(|| json!([])),
                    "peers": d.peers_by_concept.get(cid).cloned().unwrap_or_default(),
                })
            })
        });

        Some(json!({
            "symbol": row.to_json(),
            "total_callers": total_callers,
            "total_callees": total_callees,
            "callers": callers,
            "callees": callees,
            "callsites": callsites,
            "source": source,
            "fca_concept": fca_concept,
        }))
    }

    fn search_fca_concepts(&self, qs: &HashMap<String, String>) -> Value {
        self.wait_ready();
        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        let q = qs
            .get("q")
            .map(|s| s.trim().to_lowercase())
            .unwrap_or_default();
        let family = qs.get("family").map(|s| s.trim()).unwrap_or("");
        let limit = qs
            .get("limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(100)
            .clamp(1, 200);

        let concepts = d
            .lattice
            .get("concepts")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let mut rows: Vec<(usize, u64, String, Value)> = Vec::new();
        for c in concepts {
            let Some(cid) = c.get("id").and_then(Value::as_str) else {
                continue;
            };
            let fam = c.get("family").and_then(Value::as_str).unwrap_or("");
            if !family.is_empty() && fam != family {
                continue;
            }
            let label = c.get("label").and_then(Value::as_str).unwrap_or(cid);
            if !q.is_empty() {
                let mut hay = format!("{cid} {label}").to_lowercase();
                if let Some(intents) = c.get("intent").and_then(Value::as_array) {
                    for it in intents {
                        if let Some(s) = it.as_str() {
                            hay.push(' ');
                            hay.push_str(&s.to_lowercase());
                        }
                    }
                }
                if !hay.contains(&q) {
                    continue;
                }
            }
            let extent = c.get("extent_size").and_then(Value::as_u64).unwrap_or(0);
            let intent_count = c
                .get("intent")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let parent_count = c
                .get("parents")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let child_count = c
                .get("children")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let member_count = d.members_by_concept.get(cid).map_or(0, Vec::len);
            let peer_count = d.peers_by_concept.get(cid).map_or(0, Vec::len);
            rows.push((
                member_count,
                extent,
                cid.to_string(),
                json!({
                    "id": cid,
                    "label": label,
                    "family": fam,
                    "extent_size": extent,
                    "intent_count": intent_count,
                    "parent_count": parent_count,
                    "child_count": child_count,
                    "member_count": member_count,
                    "peer_count": peer_count,
                }),
            ));
        }

        rows.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        let total = rows.len();
        let items: Vec<Value> = rows.into_iter().take(limit).map(|r| r.3).collect();
        json!({ "total": total, "items": items })
    }

    fn get_concept_detail(&self, cid: &str) -> Option<Value> {
        self.wait_ready();
        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        let c = d.concepts_by_id.get(cid)?;

        let brief = |id: &str| -> Value {
            let x = d.concepts_by_id.get(id);
            json!({
                "id": id,
                "label": x.and_then(|v| v.get("label")).and_then(Value::as_str).unwrap_or(id),
                "family": x.and_then(|v| v.get("family")).and_then(Value::as_str).unwrap_or(""),
                "extent_size": x.and_then(|v| v.get("extent_size")).and_then(Value::as_u64).unwrap_or(0),
                "intent_count": x.and_then(|v| v.get("intent")).and_then(Value::as_array).map_or(0, Vec::len),
                "member_count": d.members_by_concept.get(id).map_or(0, Vec::len),
            })
        };

        let parents: Vec<Value> = c
            .get("parents")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(20)
            .map(brief)
            .collect();
        let children: Vec<Value> = c
            .get("children")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(20)
            .map(brief)
            .collect();
        let peers: Vec<Value> = d
            .peers_by_concept
            .get(cid)
            .into_iter()
            .flatten()
            .take(20)
            .map(|p| brief(p))
            .collect();

        let members_all = d.members_by_concept.get(cid);
        let total_members = members_all.map_or(0, Vec::len);
        let members: Vec<Value> = members_all
            .into_iter()
            .flatten()
            .take(80)
            .map(ConceptMember::to_json)
            .collect();

        Some(json!({
            "concept": c,
            "parents": parents,
            "children": children,
            "peers": peers,
            "total_members": total_members,
            "members": members,
        }))
    }

    fn find_call_path(&self, from_q: &str, to_q: &str, max_depth: usize) -> Value {
        self.wait_ready();
        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        let t0 = Instant::now();

        let resolve = |needle: &str, prefer_out: bool| -> Option<usize> {
            let trimmed = needle.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Some(&idx) = d.symbols_by_id.get(trimmed) {
                return Some(idx);
            }
            let low = trimmed.to_lowercase();
            let mut exact: Vec<usize> = d
                .symbol_rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.qual_name == trimmed || r.name == trimmed)
                .map(|(i, _)| i)
                .collect();
            if !exact.is_empty() {
                exact.sort_by_key(|&i| {
                    let r = &d.symbol_rows[i];
                    if prefer_out {
                        std::cmp::Reverse((r.fan_out, r.fan_in))
                    } else {
                        std::cmp::Reverse((r.fan_in, r.fan_out))
                    }
                });
                return exact.into_iter().next();
            }
            let mut partial: Vec<usize> = d
                .symbol_rows
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    r.qual_name.to_lowercase().contains(&low)
                        || r.name.to_lowercase().contains(&low)
                })
                .map(|(i, _)| i)
                .collect();
            partial.sort_by_key(|&i| {
                let r = &d.symbol_rows[i];
                if prefer_out {
                    std::cmp::Reverse((r.fan_out, r.fan_in))
                } else {
                    std::cmp::Reverse((r.fan_in, r.fan_out))
                }
            });
            partial.into_iter().next()
        };

        let Some(src_idx) = resolve(from_q, true) else {
            return json!({ "found": false, "error": format!("source symbol not found: {from_q}") });
        };
        let Some(dst_idx) = resolve(to_q, false) else {
            return json!({ "found": false, "error": format!("target symbol not found: {to_q}") });
        };

        let bfs = |start: usize, goal: usize| -> Option<Vec<usize>> {
            if start == goal {
                return Some(vec![start]);
            }
            let mut visited: HashMap<usize, usize> = HashMap::new();
            let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
            visited.insert(start, start);
            queue.push_back((start, 0));

            while let Some((cur, depth)) = queue.pop_front() {
                if depth >= max_depth {
                    continue;
                }
                if let Some(nexts) = d.callees_adj.get(&cur) {
                    for &nxt in nexts {
                        if visited.contains_key(&nxt) {
                            continue;
                        }
                        visited.insert(nxt, cur);
                        if nxt == goal {
                            let mut path = vec![goal];
                            let mut p = cur;
                            while p != start {
                                path.push(p);
                                p = visited[&p];
                            }
                            path.push(start);
                            path.reverse();
                            return Some(path);
                        }
                        queue.push_back((nxt, depth + 1));
                    }
                }
            }
            None
        };

        let (direction, found_path) = match bfs(src_idx, dst_idx) {
            Some(p) => ("forward", Some(p)),
            None => match bfs(dst_idx, src_idx) {
                Some(p) => ("reverse", Some(p)),
                None => ("none", None),
            },
        };

        let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
        let hops: Vec<Value> = found_path
            .as_ref()
            .map(|p| p.iter().map(|&i| d.symbol_rows[i].to_json()).collect())
            .unwrap_or_default();

        json!({
            "found": found_path.is_some(),
            "direction": direction,
            "hop_count": hops.len().saturating_sub(1),
            "max_depth": max_depth,
            "timing_ms": elapsed_ms,
            "source": d.symbol_rows[src_idx].to_json(),
            "target": d.symbol_rows[dst_idx].to_json(),
            "hops": hops,
        })
    }

    fn compute_diff_impact(&self) -> Value {
        self.wait_ready();
        let t0 = Instant::now();

        let git_out = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&self.repo_root)
            .output();

        let mut modified_files: Vec<(String, String)> = Vec::new();
        let mut modified_set: BTreeSet<String> = BTreeSet::new();
        if let Ok(out) = git_out
            && out.status.success()
        {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if line.len() < 4 {
                    continue;
                }
                let status = line[..2].trim().to_string();
                let mut rel = line[3..].trim().to_string();
                if let Some((_, rhs)) = rel.split_once(" -> ") {
                    rel = rhs.to_string();
                }
                rel = rel.trim_matches('"').to_string();
                if rel.ends_with('/') {
                    if let Ok(entries) = fs::read_dir(self.repo_root.join(&rel)) {
                        for entry in entries.flatten().take(20) {
                            let p = entry.path();
                            if p.is_file()
                                && let Ok(sub) = p.strip_prefix(&self.repo_root)
                            {
                                let s = sub.to_string_lossy().replace('\\', "/");
                                if modified_set.insert(s.clone()) {
                                    modified_files.push((status.clone(), s));
                                }
                            }
                        }
                    }
                } else if modified_set.insert(rel.clone()) {
                    modified_files.push((status, rel));
                }
            }
        }

        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        let mut hop1_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (_, mpath) in &modified_files {
            if let Some(imps) = d.importers_by_path.get(mpath) {
                for imp in imps {
                    if !modified_set.contains(imp) {
                        hop1_map
                            .entry(imp.clone())
                            .or_default()
                            .insert(mpath.clone());
                    }
                }
            }
        }
        let mut hop2_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for h1 in hop1_map.keys() {
            if let Some(imps) = d.importers_by_path.get(h1) {
                for imp in imps {
                    if !modified_set.contains(imp) && !hop1_map.contains_key(imp) {
                        hop2_map.entry(imp.clone()).or_default().insert(h1.clone());
                    }
                }
            }
        }

        let playbook = read_json_or_empty(&self.leio_dir.join("playbook.json"));
        let mut coedit_scores: HashMap<String, (u64, BTreeSet<String>)> = HashMap::new();
        if let Some(co_edits) = playbook.get("co_edits").and_then(Value::as_object) {
            for (fa, inner) in co_edits {
                let Some(inner_map) = inner.as_object() else {
                    continue;
                };
                for (fb, cnt_val) in inner_map {
                    let cnt = cnt_val.as_u64().unwrap_or(0);
                    if cnt == 0 {
                        continue;
                    }
                    if modified_set.contains(fa) && !modified_set.contains(fb) {
                        let entry = coedit_scores
                            .entry(fb.clone())
                            .or_insert_with(|| (0, BTreeSet::new()));
                        entry.0 += cnt;
                        entry.1.insert(fa.clone());
                    } else if modified_set.contains(fb) && !modified_set.contains(fa) {
                        let entry = coedit_scores
                            .entry(fa.clone())
                            .or_insert_with(|| (0, BTreeSet::new()));
                        entry.0 += cnt;
                        entry.1.insert(fb.clone());
                    }
                }
            }
        }
        let mut missing_coedits: Vec<(u64, String, Vec<String>)> = coedit_scores
            .into_iter()
            .map(|(partner, (score, triggers))| (score, partner, triggers.into_iter().collect()))
            .collect();
        missing_coedits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        let is_test_path = |p: &str| {
            let l = p.to_lowercase();
            l.contains("/tests/")
                || l.starts_with("tests/")
                || l.contains("test_")
                || l.ends_with("_test.rs")
                || l.ends_with(".test.js")
        };
        let mut affected_tests: BTreeSet<String> = BTreeSet::new();
        for (_, p) in &modified_files {
            if is_test_path(p) {
                affected_tests.insert(p.clone());
            }
        }
        for p in hop1_map.keys().chain(hop2_map.keys()) {
            if is_test_path(p) {
                affected_tests.insert(p.clone());
            }
        }
        for (_, p, _) in missing_coedits.iter().take(25) {
            if is_test_path(p) {
                affected_tests.insert(p.clone());
            }
        }

        let modified_json: Vec<Value> = modified_files
            .iter()
            .map(|(st, p)| {
                json!({
                    "status": st,
                    "path": p,
                    "module": module_zone_of_path(p),
                    "symbol_count": d.file_symbol_counts.get(p).copied().unwrap_or(0),
                })
            })
            .collect();
        let hop1_json: Vec<Value> = hop1_map
            .iter()
            .take(40)
            .map(|(p, via)| {
                json!({
                    "path": p,
                    "module": module_zone_of_path(p),
                    "hop": 1,
                    "via": via.iter().cloned().collect::<Vec<_>>(),
                    "symbol_count": d.file_symbol_counts.get(p).copied().unwrap_or(0),
                })
            })
            .collect();
        let hop2_json: Vec<Value> = hop2_map
            .iter()
            .take(40)
            .map(|(p, via)| {
                json!({
                    "path": p,
                    "module": module_zone_of_path(p),
                    "hop": 2,
                    "via": via.iter().cloned().collect::<Vec<_>>(),
                    "symbol_count": d.file_symbol_counts.get(p).copied().unwrap_or(0),
                })
            })
            .collect();
        let coedits_json: Vec<Value> = missing_coedits
            .iter()
            .take(20)
            .map(|(score, p, triggers)| {
                json!({
                    "path": p,
                    "module": module_zone_of_path(p),
                    "co_edit_score": score,
                    "triggered_by": triggers,
                    "is_test": is_test_path(p),
                })
            })
            .collect();
        let tests_vec: Vec<String> = affected_tests.into_iter().take(25).collect();

        let mut context_lines = vec![format!(
            "# LEIO Diff Impact ({} modified, {} hop-1, {} hop-2, {} missing co-edits)",
            modified_files.len(),
            hop1_map.len(),
            hop2_map.len(),
            missing_coedits.len()
        )];
        if !modified_files.is_empty() {
            context_lines.push("## Modified Files".to_string());
            for (st, p) in modified_files.iter().take(20) {
                context_lines.push(format!("- [{st}] {p}"));
            }
        }
        if !hop1_map.is_empty() {
            context_lines.push("## 1-Hop Importers".to_string());
            for (p, via) in hop1_map.iter().take(15) {
                let v: Vec<&str> = via.iter().map(String::as_str).collect();
                context_lines.push(format!("- {p} (imports {})", v.join(", ")));
            }
        }
        if !missing_coedits.is_empty() {
            context_lines.push("## Missing Historical Co-Edit Partners".to_string());
            for (score, p, triggers) in missing_coedits.iter().take(10) {
                context_lines.push(format!(
                    "- {p} (co-edited {score}x with {})",
                    triggers.join(", ")
                ));
            }
        }
        if !tests_vec.is_empty() {
            context_lines.push("## Recommended Tests".to_string());
            for t in &tests_vec {
                context_lines.push(format!("- {t}"));
            }
        }

        let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
        json!({
            "clean": modified_files.is_empty(),
            "timing_ms": elapsed_ms,
            "counts": {
                "modified": modified_files.len(),
                "hop1_importers": hop1_map.len(),
                "hop2_importers": hop2_map.len(),
                "missing_coedits": missing_coedits.len(),
                "affected_tests": tests_vec.len(),
            },
            "modified_files": modified_json,
            "hop1_importers": hop1_json,
            "hop2_importers": hop2_json,
            "missing_coedits": coedits_json,
            "affected_tests": tests_vec,
            "agent_context_markdown": context_lines.join("\n"),
        })
    }

    /// Synthesize all live LEIO Code signals (boundaries, dirty-tree blast radius, missing co-edits,
    /// FCA tangles/hotspots/twins, functor coherence, missing artifacts, and cached audit results)
    /// into prioritized RED ALERTS, WARNING FLAGS, and CLEAR INSTRUCTIONS for users & coding agents.
    fn compute_signal_triage(&self) -> Value {
        self.wait_ready();
        let t0 = Instant::now();
        let diff = self.compute_diff_impact();
        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        let repo_name = self
            .repo_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("repo");

        let mut red_alerts: Vec<Value> = Vec::new();
        let mut warnings: Vec<Value> = Vec::new();
        let mut instructions: Vec<Value> = Vec::new();

        // 1. Boundary Guardrail Violations -> RED ALERT
        let boundaries = evaluate_boundaries(&d.boundary_rules, &d.module_edges_raw);
        if let Some(viols) = boundaries.get("violations").and_then(Value::as_array) {
            for (idx, v) in viols.iter().enumerate() {
                let src = v.get("source").and_then(Value::as_str).unwrap_or("?");
                let dst = v.get("target").and_then(Value::as_str).unwrap_or("?");
                let cnt = v.get("import_count").and_then(Value::as_u64).unwrap_or(0);
                let rule = v.get("rule").and_then(Value::as_str).unwrap_or("");
                let sample_file = v
                    .get("sample_files")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
                    .unwrap_or("");
                red_alerts.push(json!({
                    "id": format!("red-boundary-{idx}"),
                    "severity": "red_alert",
                    "category": "boundary",
                    "title": format!("Forbidden boundary dependency: {src} -> {dst}"),
                    "evidence": format!("{cnt} resolved import(s) violate guardrail `{rule}`{}", if sample_file.is_empty() { String::new() } else { format!(" (e.g., {sample_file})") }),
                    "agent_instruction": format!("STOP: Remove forbidden imports from `{src}` into `{dst}` (inspect `{sample_file}`), then re-verify with `leio_check_boundaries` before proceeding."),
                    "user_action": format!("Block merge until `{src} -> {dst}` boundary violation is eliminated."),
                    "recommended_tool": { "name": "leio_check_boundaries", "args": {} },
                    "target": if sample_file.is_empty() { json!({ "module": src }) } else { json!({ "path": sample_file, "line": 1 }) },
                }));
            }
        }

        // 2. Missing Core `.leio-code` Exports -> RED ALERT
        let core_artifacts = [
            "code-graph-v1/query-cache.json",
            "formal-context-v1/lattice.json",
            "knowledge-v1/formal.nq",
        ];
        let missing_core: Vec<&str> = core_artifacts
            .iter()
            .copied()
            .filter(|p| !self.exports_dir.join(p).is_file())
            .collect();
        if !missing_core.is_empty() {
            red_alerts.push(json!({
                "id": "red-missing-exports",
                "severity": "red_alert",
                "category": "artifacts",
                "title": format!("{} core .leio-code export(s) missing", missing_core.len()),
                "evidence": format!("Absent: {}", missing_core.join(", ")),
                "agent_instruction": "STOP: Call `POST /api/bootstrap` (or click 'Build Missing Exports') so call-graph, FCA, and SPARQL signals are complete before reasoning over architecture.",
                "user_action": "Click 'Build Missing Exports' in the Observatory top banner.",
                "recommended_tool": { "name": "leio_get_overview", "args": { "focusTab": true } },
                "target": { "tab": "overview" },
            }));
        }

        // 3. Formal OWL Functor Coherence Drift -> RED ALERT
        if let Some(coherence) = d
            .lattice
            .get("functor")
            .and_then(|f| f.get("coherence"))
            .and_then(Value::as_f64)
            && coherence < 0.999
        {
            red_alerts.push(json!({
                "id": "red-functor-coherence",
                "severity": "red_alert",
                "category": "coherence",
                "title": format!("FCA -> OWL functor coherence degraded ({coherence:.3})"),
                "evidence": "identity_cover_to_owl dropped below 1.000; formal RDF cover relations may be stale.",
                "agent_instruction": "STOP: Rebuild formal-context and knowledge-v1 exports before relying on `leio_knowledge_explain` or `leio_run_sparql`.",
                "user_action": "Rebuild `.leio-code` exports to restore 1.000 functor coherence.",
                "recommended_tool": { "name": "leio_explore_fca_concept", "args": {} },
                "target": { "tab": "fca" },
            }));
        }

        // 4. Dirty-Tree Blast Radius & Missing Co-Edits -> RED ALERT / WARNING / INSTRUCTION
        let mod_count = diff
            .pointer("/counts/modified")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let hop1_count = diff
            .pointer("/counts/hop1_importers")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let hop2_count = diff
            .pointer("/counts/hop2_importers")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let first_mod = diff
            .get("modified_files")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|v| v.get("path"))
            .and_then(Value::as_str)
            .unwrap_or("");

        if hop1_count >= 10 || (hop1_count + hop2_count) >= 25 {
            red_alerts.push(json!({
                "id": "red-diff-blast-radius",
                "severity": "red_alert",
                "category": "diff_blast_radius",
                "title": format!("High-impact dirty-tree blast radius ({hop1_count} hop-1, {hop2_count} hop-2 importers)"),
                "evidence": format!("{mod_count} uncommitted file(s) affect {} downstream files (e.g., {first_mod}).", hop1_count + hop2_count),
                "agent_instruction": "HIGH RISK EDIT: Call `leio_diff_impact` and inspect callers of modified symbols via `leio_inspect_symbol` before editing further; run all affected tests before commit.",
                "user_action": "Review the Diff Radar blast radius carefully before merging or committing.",
                "recommended_tool": { "name": "leio_diff_impact", "args": { "focusTab": true } },
                "target": if first_mod.is_empty() { json!({ "tab": "diff" }) } else { json!({ "path": first_mod, "line": 1 }) },
            }));
        } else if mod_count > 0 && (hop1_count + hop2_count) > 0 {
            warnings.push(json!({
                "id": "warn-diff-importers",
                "severity": "warning",
                "category": "diff_blast_radius",
                "title": format!("Uncommitted edits have {hop1_count} direct and {hop2_count} transitive importers"),
                "evidence": format!("{mod_count} modified file(s) in working tree (e.g., {first_mod})."),
                "agent_instruction": "Verify all 1-hop importers via `leio_diff_impact` and confirm public signatures/contracts remain backwards-compatible.",
                "user_action": "Check Diff Radar importers before committing.",
                "recommended_tool": { "name": "leio_diff_impact", "args": { "focusTab": true } },
                "target": if first_mod.is_empty() { json!({ "tab": "diff" }) } else { json!({ "path": first_mod, "line": 1 }) },
            }));
        }

        if let Some(coedits) = diff.get("missing_coedits").and_then(Value::as_array) {
            for (idx, c) in coedits.iter().take(3).enumerate() {
                let partner = c.get("path").and_then(Value::as_str).unwrap_or("");
                let score = c.get("co_edit_score").and_then(Value::as_u64).unwrap_or(0);
                let triggers: Vec<&str> = c
                    .get("triggered_by")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .take(2)
                    .collect();
                if partner.is_empty() {
                    continue;
                }
                warnings.push(json!({
                    "id": format!("warn-coedit-{idx}"),
                    "severity": "warning",
                    "category": "co_edit",
                    "title": format!("Missing historical co-edit partner: {partner}"),
                    "evidence": format!("Historically co-edited {score}x with {} but untouched in current working tree.", triggers.join(", ")),
                    "agent_instruction": format!("Inspect `{partner}` to confirm whether corresponding updates, docs, or tests are required alongside {}.", triggers.join(", ")),
                    "user_action": format!("Verify `{partner}` does not need a companion edit."),
                    "recommended_tool": { "name": "leio_highlight", "args": { "path": partner, "line": 1, "severity": "warn", "note": format!("Missing co-edit partner ({score}x)") } },
                    "target": { "path": partner, "line": 1 },
                }));
            }
        }

        // 5. Cached Workspace Doctor Warnings & Dead-Code Review Candidates -> WARNING
        if let Some(audit) = &d.audit_cache {
            if let Some(doctors) = audit.get("doctors").and_then(Value::as_array) {
                for doc in doctors {
                    let w = doc
                        .get("warning_count")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    if w > 0 {
                        let name = doc
                            .get("doctor")
                            .and_then(Value::as_str)
                            .unwrap_or("doctor");
                        let summary = doc.get("summary").and_then(Value::as_str).unwrap_or("");
                        warnings.push(json!({
                            "id": format!("warn-doctor-{name}"),
                            "severity": "warning",
                            "category": "doctor",
                            "title": format!("Workspace doctor `{name}` reported {w} warning(s)"),
                            "evidence": summary,
                            "agent_instruction": format!("Address the {w} warning(s) from doctor `{name}` and re-verify with `leio_run_audit`."),
                            "user_action": format!("Inspect `{name}` findings in Overview -> Workspace Doctors."),
                            "recommended_tool": { "name": "leio_run_audit", "args": {} },
                            "target": { "tab": "overview" },
                        }));
                    }
                }
            }
        } else {
            instructions.push(json!({
                "id": "inst-run-audit",
                "severity": "instruction",
                "category": "doctor",
                "title": "Run workspace doctors & dead-code triage once per milestone",
                "evidence": "Live doctor audit has not been run in this session yet (runs on demand for instant startup).",
                "agent_instruction": "Call `leio_run_audit` once before finalizing changes to fold all workspace doctors and dead-code review candidates into triage.",
                "user_action": "Click Audit in the top bar once you are ready to validate repo hygiene.",
                "recommended_tool": { "name": "leio_run_audit", "args": { "requireConfirmation": false } },
                "target": { "tab": "overview" },
            }));
        }

        if let Some(dead) = &d.dead_code_cache {
            let review_items: Vec<&Value> = dead
                .iter()
                .filter(|x| x.get("category").and_then(Value::as_str) == Some("review"))
                .collect();
            if !review_items.is_empty() {
                let first = review_items[0];
                let qn = first.get("qual_name").and_then(Value::as_str).unwrap_or("");
                let sid = first.get("id").and_then(Value::as_str).unwrap_or(qn);
                warnings.push(json!({
                    "id": "warn-dead-code-review",
                    "severity": "warning",
                    "category": "doctor",
                    "title": format!("{} production dead-code candidate(s) need review", review_items.len()),
                    "evidence": format!("Zero resolved callers/importers (e.g., `{qn}`)."),
                    "agent_instruction": format!("Inspect `{qn}` via `leio_inspect_symbol` to confirm whether it is dynamically dispatched or safe to prune."),
                    "user_action": "Triage `review` rows in the Overview Dead-Code table.",
                    "recommended_tool": { "name": "leio_inspect_symbol", "args": { "symbol": sid } },
                    "target": { "symbol": sid },
                }));
            }
        }

        // 6. FCA Tangled Files & Undocumented High Fan-In Hotspots -> WARNING
        if let Some(tangled) = d
            .fca_insights
            .get("tangled_files")
            .and_then(Value::as_array)
        {
            for (idx, tf) in tangled.iter().take(2).enumerate() {
                let path = tf.get("path").and_then(Value::as_str).unwrap_or("");
                let score = tf.get("tangle_score").and_then(Value::as_u64).unwrap_or(0);
                let intents = tf
                    .get("intent_breadth")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let fan_out = tf.get("total_fan_out").and_then(Value::as_u64).unwrap_or(0);
                let cid = tf.get("concept_id").and_then(Value::as_str).unwrap_or("");
                if path.is_empty() || score == 0 {
                    continue;
                }
                warnings.push(json!({
                    "id": format!("warn-tangled-{idx}"),
                    "severity": "warning",
                    "category": "fca_coupling",
                    "title": format!("High-coupling tangled file: {path}"),
                    "evidence": format!("Tangle score {score} ({intents} FCA intent attributes · {fan_out} total fan-out)."),
                    "agent_instruction": format!("Before refactoring `{path}`, inspect its FCA neighborhood (`{cid}`) via `leio_explore_fca_concept` and trace critical call paths with `leio_find_call_path`."),
                    "user_action": format!("Avoid broad edits to `{path}` without tracing downstream impact."),
                    "recommended_tool": { "name": "leio_explore_fca_concept", "args": { "conceptId": cid } },
                    "target": { "conceptId": cid, "path": path, "line": 1 },
                }));
            }
        }

        let undoc_total = d
            .fca_insights
            .get("undocumented_total")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if undoc_total > 0
            && let Some(top_u) = d
                .fca_insights
                .get("undocumented_hotspots")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|u| {
                            let p = u.get("path").and_then(Value::as_str).unwrap_or("");
                            let qn = u.get("qual_name").and_then(Value::as_str).unwrap_or("");
                            !is_hotspot_noise(p, qn)
                        })
                        .or_else(|| arr.first())
                })
        {
            let qn = top_u.get("qual_name").and_then(Value::as_str).unwrap_or("");
            let sid = top_u.get("id").and_then(Value::as_str).unwrap_or(qn);
            let fan_in = top_u.get("fan_in").and_then(Value::as_u64).unwrap_or(0);
            warnings.push(json!({
                "id": "warn-undoc-hotspots",
                "severity": "warning",
                "category": "docs_gap",
                "title": format!("{undoc_total} high fan-in hotspot(s) lack wiki/SYMBOLS.md docs (top: {qn}, {fan_in} callers)"),
                "evidence": format!("`{qn}` has {fan_in} callers with no matching documentation heading."),
                "agent_instruction": format!("Do not guess `{qn}`'s contract from its name — read its exact source & callers via `leio_inspect_symbol` before changing any caller."),
                "user_action": "Open FCA Lattice -> Undocumented Hotspots -> Start review to document core primitives.",
                "recommended_tool": { "name": "leio_inspect_symbol", "args": { "symbol": sid } },
                "target": { "symbol": sid },
            }));
        }

        // 7. Actionable Next-Step Instructions -> INSTRUCTION
        if let Some(tests) = diff.get("affected_tests").and_then(Value::as_array)
            && !tests.is_empty()
        {
            let sample_tests: Vec<&str> = tests.iter().filter_map(Value::as_str).take(6).collect();
            instructions.push(json!({
                "id": "inst-run-affected-tests",
                "severity": "instruction",
                "category": "diff_blast_radius",
                "title": format!("Run {} targeted test file(s) impacted by current edits", tests.len()),
                "evidence": sample_tests.join(", "),
                "agent_instruction": format!("Execute these impacted test targets before concluding your task: {}", sample_tests.join(", ")),
                "user_action": "Verify the impacted test suite passes locally.",
                "recommended_tool": { "name": "leio_diff_impact", "args": { "focusTab": true } },
                "target": { "tab": "diff" },
            }));
        }

        if let Some(twins) = d
            .fca_insights
            .get("structural_twins")
            .and_then(Value::as_array)
            && let Some(tw) = twins.first()
        {
            let mods: Vec<&str> = tw
                .get("modules")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let cid = tw.get("concept_id").and_then(Value::as_str).unwrap_or("");
            if !mods.is_empty() && !cid.is_empty() {
                instructions.push(json!({
                    "id": "inst-check-twins",
                    "severity": "instruction",
                    "category": "fca_coupling",
                    "title": format!("Check cross-module structural twins ({})", mods.join(" <-> ")),
                    "evidence": format!("Shared FCA concept `{cid}` links parallel implementations across {}.", mods.join(", ")),
                    "agent_instruction": format!("When fixing a bug or pattern in one twin module, call `leio_explore_fca_concept` on `{cid}` to check whether the peer module needs the same fix."),
                    "user_action": "Review Cross-Module Twins in the FCA Lattice tab to keep parallel modules in sync.",
                    "recommended_tool": { "name": "leio_explore_fca_concept", "args": { "conceptId": cid } },
                    "target": { "conceptId": cid },
                }));
            }
        }

        instructions.push(json!({
            "id": "inst-ground-and-pin",
            "severity": "instruction",
            "category": "coherence",
            "title": "Verify architectural claims fail-closed & pin key findings visually",
            "evidence": "All 17 WebMCP imperative tools are read-only and return structured JSON + live source excerpts.",
            "agent_instruction": "Ground architectural claims with `leio_knowledge_explain` (respecting `refused: true`) and call `leio_highlight` whenever surfacing a root cause or alert to the human user.",
            "user_action": "Watch the top Agent Pin Banner as the AI agent co-navigates to key findings.",
            "recommended_tool": { "name": "leio_agent_guide", "args": {} },
            "target": { "tab": "webmcp" },
        }));

        let status = if !red_alerts.is_empty() {
            "RED_ALERT"
        } else if !warnings.is_empty() {
            "WARNING"
        } else {
            "CLEAR"
        };

        let top_pin = red_alerts.first().or_else(|| warnings.first()).map(|item| {
            let mut pin = Map::new();
            pin.insert(
                "severity".to_string(),
                json!(if item["severity"] == "red_alert" {
                    "critical"
                } else {
                    "warn"
                }),
            );
            pin.insert(
                "note".to_string(),
                json!(format!(
                    "{} — {}",
                    item.get("title").and_then(Value::as_str).unwrap_or(""),
                    item.get("agent_instruction")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                )),
            );
            if let Some(tgt) = item.get("target").and_then(Value::as_object) {
                for k in ["symbol", "conceptId", "path", "line"] {
                    if let Some(val) = tgt.get(k) {
                        pin.insert(k.to_string(), val.clone());
                    }
                }
            }
            Value::Object(pin)
        });

        let mut md: Vec<String> = vec![format!(
            "# LEIO Signal Triage Directives · `{repo_name}` ({status}: {} Red Alert(s), {} Warning(s), {} Instruction(s))",
            red_alerts.len(),
            warnings.len(),
            instructions.len()
        )];
        if !red_alerts.is_empty() {
            md.push("\n## RED ALERTS (STOP / BLOCK BEFORE MERGE)".to_string());
            for a in &red_alerts {
                md.push(format!(
                    "- **{}** — {} -> *Directive:* {}",
                    a["title"].as_str().unwrap_or(""),
                    a["evidence"].as_str().unwrap_or(""),
                    a["agent_instruction"].as_str().unwrap_or("")
                ));
            }
        }
        if !warnings.is_empty() {
            md.push("\n## WARNING FLAGS (VERIFY BEFORE SHIPPING)".to_string());
            for w in &warnings {
                md.push(format!(
                    "- **{}** — {} -> *Directive:* {}",
                    w["title"].as_str().unwrap_or(""),
                    w["evidence"].as_str().unwrap_or(""),
                    w["agent_instruction"].as_str().unwrap_or("")
                ));
            }
        }
        if !instructions.is_empty() {
            md.push("\n## CLEAR INSTRUCTIONS (ORDERED NEXT STEPS)".to_string());
            for (i, inst) in instructions.iter().enumerate() {
                md.push(format!(
                    "{}. **{}** — {}",
                    i + 1,
                    inst["title"].as_str().unwrap_or(""),
                    inst["agent_instruction"].as_str().unwrap_or("")
                ));
            }
        }

        let mut by_category: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for item in red_alerts
            .iter()
            .chain(warnings.iter())
            .chain(instructions.iter())
        {
            let cat = item
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("general")
                .to_string();
            by_category.entry(cat).or_default().push(item.clone());
        }

        let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
        json!({
            "repo": repo_name,
            "status": status,
            "timing_ms": elapsed_ms,
            "counts": {
                "red_alerts": red_alerts.len(),
                "warnings": warnings.len(),
                "instructions": instructions.len(),
            },
            "red_alerts": red_alerts,
            "warnings": warnings,
            "instructions": instructions,
            "by_category": by_category,
            "top_pin": top_pin,
            "agent_directives_markdown": md.join("\n"),
        })
    }

    /// Detect the repository's native test runner command for adaptive prompts.
    fn detect_test_command(&self) -> String {
        if self.repo_root.join("app/.venv/bin/pytest").is_file() {
            return "app/.venv/bin/pytest -q".to_string();
        }
        if self.repo_root.join("Cargo.toml").is_file() {
            return "cargo test".to_string();
        }
        if self.repo_root.join("pyproject.toml").is_file()
            || self.repo_root.join("pytest.ini").is_file()
        {
            return "pytest -q".to_string();
        }
        if self.repo_root.join("pnpm-lock.yaml").is_file() {
            return "pnpm test".to_string();
        }
        if self.repo_root.join("package.json").is_file() {
            return "npm test".to_string();
        }
        "leio-code signals".to_string()
    }

    /// Build a self-adaptive, task-specific prompt tailored to the exact LEIO signal,
    /// symbol, FCA concept, repository toolchain, and Claude permission mode.
    fn compose_adaptive_prompt(&self, req: &Map<String, Value>) -> Value {
        self.wait_ready();
        let mode = match req.get("mode").and_then(Value::as_str).unwrap_or("plan") {
            "plan" => "plan",
            "acceptEdits" => "acceptEdits",
            "auto" => "auto",
            _ => "plan",
        };
        let repo_name = self.slug.as_str();
        let test_cmd = self.detect_test_command();
        let triage = self.compute_signal_triage();

        // Locate matching signal item by signal_id or inline fields
        let signal_id = req
            .get("signal_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let found_signal: Option<Value> = if !signal_id.is_empty() {
            ["red_alerts", "warnings", "instructions"]
                .iter()
                .filter_map(|k| triage.get(*k).and_then(Value::as_array))
                .flatten()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(signal_id))
                .cloned()
        } else {
            None
        };

        let category = req
            .get("category")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                found_signal
                    .as_ref()
                    .and_then(|s| s.get("category").and_then(Value::as_str))
            })
            .unwrap_or(
                if req
                    .get("symbol")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    "symbol"
                } else {
                    "triage_all"
                },
            );
        let severity = req
            .get("severity")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                found_signal
                    .as_ref()
                    .and_then(|s| s.get("severity").and_then(Value::as_str))
            })
            .unwrap_or("info");
        let title = req
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                found_signal
                    .as_ref()
                    .and_then(|s| s.get("title").and_then(Value::as_str))
            })
            .unwrap_or("Prioritized Repository Issues");
        let evidence = req
            .get("evidence")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                found_signal
                    .as_ref()
                    .and_then(|s| s.get("evidence").and_then(Value::as_str))
            })
            .unwrap_or("");
        let directive = req
            .get("directive")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                found_signal
                    .as_ref()
                    .and_then(|s| s.get("agent_instruction").and_then(Value::as_str))
            })
            .unwrap_or("");
        let target = req
            .get("target")
            .cloned()
            .or_else(|| found_signal.as_ref().and_then(|s| s.get("target").cloned()))
            .unwrap_or_else(|| json!({}));

        let mut context_blocks: Vec<String> = Vec::new();
        let mut strategy_steps: Vec<String> = Vec::new();
        let mut verify_cmds: Vec<String> = Vec::new();

        match category {
            "boundary" => {
                let b = self.get_boundaries();
                context_blocks.push(format!(
                    "Boundary Rules Snapshot: {} rule(s), {} violation(s).",
                    b.get("rule_count").and_then(Value::as_u64).unwrap_or(0),
                    b.get("violation_count")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                ));
                strategy_steps.push("Inspect the exact forbidden cross-module import edge and identify why the lower/inner module imports the outer module.".to_string());
                strategy_steps.push("Eliminate the violation via dependency inversion (trait/interface hook in the core module) or moving shared pure types to the foundation module — NEVER weaken the boundary rule.".to_string());
                verify_cmds.push(format!(
                    "leio-code --repo {} signals --category boundary --fail-on red",
                    self.repo_root.display()
                ));
                verify_cmds.push(test_cmd.clone());
            }
            "diff_blast_radius" => {
                let diff = self.compute_diff_impact();
                let tests: Vec<&str> = diff
                    .get("affected_tests")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .take(8)
                    .collect();
                let hop1_cnt = diff
                    .pointer("/counts/hop1_importers")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let hop2_cnt = diff
                    .pointer("/counts/hop2_importers")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                context_blocks.push(format!(
                    "Live Dirty-Tree Blast Radius: {hop1_cnt} direct (hop-1) and {hop2_cnt} transitive (hop-2) importers."
                ));
                if !tests.is_empty() {
                    context_blocks.push(format!("Impacted test targets: {}", tests.join(", ")));
                }
                strategy_steps.push("Run `git diff --stat` and inspect changed public signatures/types against every 1-hop importer.".to_string());
                strategy_steps.push("Preserve backwards compatibility or update all callers atomically so no downstream module breaks.".to_string());
                if !tests.is_empty() && test_cmd.contains("pytest") {
                    verify_cmds.push(format!("{test_cmd} {}", tests.join(" ")));
                } else {
                    verify_cmds.push(test_cmd.clone());
                }
                verify_cmds.push(format!(
                    "leio-code --repo {} signals",
                    self.repo_root.display()
                ));
            }
            "co_edit" => {
                let partner = target.get("path").and_then(Value::as_str).unwrap_or("");
                if !partner.is_empty() {
                    context_blocks
                        .push(format!("Untouched Historical Co-Edit Partner: `{partner}`"));
                }
                strategy_steps.push("Compare the current `git diff` on the modified trigger files against the untouched historical co-edit partner.".to_string());
                strategy_steps.push("Determine concretely whether a companion doc, schema, contract, fixture, or test update is required; if intentionally untouched, state why with evidence.".to_string());
                verify_cmds.push(test_cmd.clone());
                verify_cmds.push(format!(
                    "leio-code --repo {} signals --category co_edit",
                    self.repo_root.display()
                ));
            }
            "fca_coupling" => {
                if let Some(cid) = target.get("conceptId").and_then(Value::as_str)
                    && let Some(detail) = self.get_concept_detail(cid)
                {
                    let intents: Vec<&str> = detail
                        .pointer("/concept/intent")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .take(12)
                        .collect();
                    let members: Vec<&str> = detail
                        .get("members")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|m| m.get("object_id").and_then(Value::as_str))
                        .take(8)
                        .collect();
                    context_blocks.push(format!(
                        "FCA Concept `{cid}` intents: {}",
                        intents.join(", ")
                    ));
                    if !members.is_empty() {
                        context_blocks.push(format!("FCA Member objects: {}", members.join(", ")));
                    }
                }
                strategy_steps.push("Check whether this is a tangled high-fan-out file needing cohesion separation OR a cross-module structural twin needing parity across peer modules.".to_string());
                strategy_steps.push("Trace callers before moving or extracting helpers so call-graph boundaries stay clean.".to_string());
                verify_cmds.push(test_cmd.clone());
            }
            "docs_gap" | "symbol" => {
                let sym_ref = req
                    .get("symbol")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| target.get("symbol").and_then(Value::as_str))
                    .unwrap_or("");
                if !sym_ref.is_empty()
                    && let Some(detail) = self.get_symbol_detail(sym_ref)
                {
                    let qn = detail
                        .pointer("/symbol/qual_name")
                        .and_then(Value::as_str)
                        .unwrap_or(sym_ref);
                    let sp = detail
                        .pointer("/symbol/path")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let sl = detail
                        .pointer("/symbol/line")
                        .and_then(Value::as_u64)
                        .unwrap_or(1);
                    let tc = detail
                        .get("total_callers")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let te = detail
                        .get("total_callees")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    context_blocks.push(format!(
                        "Symbol Anchor: `{qn}` at `{sp}:{sl}` ({tc} callers, {te} callees)."
                    ));
                }
                if category == "docs_gap" {
                    strategy_steps.push("Read the exact symbol definition and top 3 caller sites to capture its true invariants, preconditions, and side effects.".to_string());
                    strategy_steps.push("Draft or append a concise, grounded section in `SYMBOLS.md` (zero speculation) and verify the heading aligns in FCA.".to_string());
                } else {
                    strategy_steps.push("Inspect the symbol's callers, callees, and invariants directly from source before proposing or applying changes.".to_string());
                }
                verify_cmds.push(test_cmd.clone());
            }
            "doctor" => {
                strategy_steps.push("Run `leio-code doctor all` (or the flagged doctor suite) to capture exact failing locations.".to_string());
                strategy_steps.push("For dead-code `review` candidates, verify there is no dynamic dispatch, reflection, FFI export, or macro invocation before removing anything.".to_string());
                verify_cmds.push(format!(
                    "leio-code --repo {} doctor all",
                    self.repo_root.display()
                ));
                verify_cmds.push(test_cmd.clone());
            }
            "artifacts" | "coherence" => {
                strategy_steps.push("Refresh `.leio-code/` index, code-graph, formal-context, and compiled knowledge exports so formal OWL functor coherence is 1.000.".to_string());
                verify_cmds.push(format!("leio-code --repo {} index && leio-code --repo {} export formal-context && leio-code --repo {} knowledge compile", self.repo_root.display(), self.repo_root.display(), self.repo_root.display()));
                verify_cmds.push(format!(
                    "leio-code --repo {} signals --fail-on red",
                    self.repo_root.display()
                ));
            }
            _ => {
                let md = triage
                    .get("agent_directives_markdown")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !md.is_empty() {
                    context_blocks.push(md.to_string());
                }
                strategy_steps.push("Resolve RED ALERTS first (stop/blockers), then verify WARNING FLAGS, then execute ordered CLEAR INSTRUCTIONS.".to_string());
                strategy_steps.push("Use `leio-code` CLI/MCP tools for callers, paths, and fail-closed `knowledge explain` before broad greps.".to_string());
                verify_cmds.push(test_cmd.clone());
                verify_cmds.push(format!(
                    "leio-code --repo {} signals",
                    self.repo_root.display()
                ));
            }
        }

        let execution_contract = if mode == "plan" {
            "EXECUTION CONTRACT (PLAN ONLY — READ-ONLY):\n\
             - Do NOT modify or create any files on disk.\n\
             - Deliver: (1) Verified Root Cause with exact file:line citations, (2) Minimal Surgical Patch Plan, (3) Regression / Blast-Radius Risks, and (4) Exact Verification Commands."
        } else {
            "EXECUTION CONTRACT (APPLY FIXES & VERIFY):\n\
             - Apply the minimal, surgical edits required — avoid unrelated refactors.\n\
             - Run the verification commands below and include exact pass/fail counts.\n\
             - Re-check `leio-code signals` to confirm the targeted alert/warning is cleared."
        };

        let mut sections: Vec<String> = vec![format!(
            "Task Profile: `{category}` ({severity}) in repository `{repo_name}` (`{}`)",
            self.repo_root.display()
        )];
        if category != "triage_all" {
            sections.push(format!("Issue: {title}"));
            if !evidence.is_empty() {
                sections.push(format!("Evidence: {evidence}"));
            }
            if !directive.is_empty() {
                sections.push(format!("LEIO Directive: {directive}"));
            }
        }
        if !context_blocks.is_empty() {
            sections.push(format!(
                "## Grounded LEIO Context\n{}",
                context_blocks.join("\n")
            ));
        }
        sections.push(format!(
            "## Task-Adaptive Strategy\n{}",
            strategy_steps
                .iter()
                .enumerate()
                .map(|(i, s)| format!("{}. {s}", i + 1))
                .collect::<Vec<_>>()
                .join("\n")
        ));
        sections.push(format!("## {execution_contract}"));
        if !verify_cmds.is_empty() {
            sections.push(format!(
                "## Verification Commands\n```bash\n{}\n```",
                verify_cmds.join("\n")
            ));
        }

        json!({
            "ok": true,
            "repo": repo_name,
            "profile": category,
            "severity": severity,
            "mode": mode,
            "detected_test_cmd": test_cmd,
            "primary_model": "claude-fable-5-2 (effort: low)",
            "fallback_model": "claude-sonnet-5-5 (effort: high)",
            "prompt": sections.join("\n\n"),
        })
    }

    fn run_sparql_in_process(&self, query: &str) -> Value {
        let t0 = Instant::now();
        let was_warm = self
            .formal_store
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);
        match self.warm_formal_store() {
            Ok(store) => {
                let envelope = sparql_with_store(&store, query, 50);
                let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
                let ok = envelope
                    .warnings
                    .iter()
                    .all(|w| !w.to_lowercase().contains("error"));
                json!({
                    "ok": ok,
                    "in_process": true,
                    "warm_cache": was_warm,
                    "timing_ms": elapsed_ms,
                    "data": serde_json::to_value(&envelope).unwrap_or_else(|_| json!({})),
                })
            }
            Err(err) => {
                let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
                json!({ "ok": false, "in_process": true, "timing_ms": elapsed_ms, "error": err.to_string() })
            }
        }
    }

    fn run_explain_in_process(&self, needle: &str) -> Value {
        let t0 = Instant::now();
        match explain_knowledge(&self.repo_root, needle, 20) {
            Ok(envelope) => {
                let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
                json!({
                    "ok": true,
                    "in_process": true,
                    "timing_ms": elapsed_ms,
                    "data": serde_json::to_value(&envelope).unwrap_or_else(|_| json!({})),
                })
            }
            Err(err) => {
                let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
                json!({ "ok": false, "in_process": true, "timing_ms": elapsed_ms, "error": err.to_string() })
            }
        }
    }

    fn run_kb_in_process(&self, kb_name: &str, query: &str, top_k: usize) -> Value {
        let t0 = Instant::now();
        match query_kb(kb_name, query, top_k, None, &self.repo_root) {
            Ok(hits) => {
                let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
                json!({
                    "ok": true,
                    "in_process": true,
                    "timing_ms": elapsed_ms,
                    "data": { "kb": kb_name, "hits": hits },
                })
            }
            Err(err) => {
                let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
                json!({ "ok": false, "in_process": true, "timing_ms": elapsed_ms, "error": err.to_string() })
            }
        }
    }

    fn run_audit_and_dead_code(&self) -> Value {
        let t0 = Instant::now();
        let idx_path = default_index_path(&self.repo_root);
        let audit = match load_or_build_index(&self.repo_root, &idx_path) {
            Ok(index) => {
                let envelope = run_all_doctors(&index, &self.repo_root);
                let mut doctors: Vec<Value> = Vec::new();
                let mut total_warnings: u64 = 0;
                for e in &envelope.entities {
                    if let Some(name) = e.get("doctor").and_then(Value::as_str) {
                        let w = e.get("warning_count").and_then(Value::as_u64).unwrap_or(0);
                        total_warnings += w;
                        doctors.push(json!({
                            "doctor": name,
                            "status": if w == 0 { "ok" } else { "warn" },
                            "warning_count": w,
                            "evidence_count": e.get("evidence_count").and_then(Value::as_u64).unwrap_or(0),
                            "timing_ms": e.get("timing_ms").and_then(Value::as_u64).unwrap_or(0),
                            "summary": e.get("summary").and_then(Value::as_str).unwrap_or(""),
                        }));
                    }
                }
                let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
                json!({
                    "passed": total_warnings == 0,
                    "in_process": true,
                    "doctor_count": doctors.len(),
                    "warning_count": total_warnings,
                    "timing_ms": elapsed_ms,
                    "doctors": doctors,
                })
            }
            Err(err) => json!({
                "passed": false,
                "in_process": true,
                "doctor_count": 0,
                "warning_count": 1,
                "timing_ms": 0,
                "error": err.to_string(),
                "doctors": [],
            }),
        };

        let dead = self.compute_dead_code(60);
        if let Ok(mut d) = self.data.write() {
            d.audit_cache = Some(audit.clone());
        }
        json!({ "audit": audit, "dead_code": dead })
    }

    fn compute_dead_code(&self, limit: usize) -> Value {
        self.wait_ready();
        let idx_path = default_index_path(&self.repo_root);
        let entities = match load_or_build_index(&self.repo_root, &idx_path) {
            Ok(index) => match query_dead_code(&index, &self.repo_root, 0) {
                Ok(env) => env.entities,
                Err(_) => Vec::new(),
            },
            Err(_) => Vec::new(),
        };

        let by_loc: HashMap<(String, u64, String), String> = {
            let d = self.data.read().unwrap_or_else(|e| e.into_inner());
            d.symbol_rows
                .iter()
                .map(|r| ((r.path.clone(), r.line, r.qual_name.clone()), r.id.clone()))
                .collect()
        };

        let mut items: Vec<Value> = Vec::new();
        for e in &entities {
            if e.get("query").and_then(Value::as_str) == Some("dead-code") {
                continue;
            }
            let qname = e
                .get("qual_name")
                .or_else(|| e.get("symbol_name"))
                .or_else(|| e.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let fpath = e
                .get("file")
                .or_else(|| e.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let line = e.get("line").and_then(Value::as_u64).unwrap_or(1);
            if qname.is_empty() && fpath.is_empty() {
                continue;
            }
            let sid = e
                .get("symbol")
                .or_else(|| e.get("iri"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    by_loc
                        .get(&(fpath.to_string(), line, qname.to_string()))
                        .cloned()
                })
                .unwrap_or_default();
            let (category, reason) = classify_dead_code(qname, fpath);
            items.push(json!({
                "id": sid,
                "qual_name": qname,
                "path": fpath,
                "line": line,
                "module": module_zone_of_path(fpath),
                "language": e.get("language").and_then(Value::as_str).unwrap_or(""),
                "category": category,
                "reason": reason,
            }));
        }

        let total = items.len();
        if let Ok(mut d) = self.data.write() {
            d.dead_code_cache = Some(items.clone());
        }
        items.truncate(limit);
        json!({ "total": total, "items": items })
    }
}

struct MultiRepoHub {
    repos: Vec<Arc<ObservatoryStore>>,
    active_slug: RwLock<String>,
    claude: Arc<ClaudeSolveManager>,
}

struct ClaudeSolveJob {
    id: String,
    repo: String,
    mode: String,
    started: Instant,
    status: Mutex<String>,
    events: Mutex<Vec<Value>>,
    final_text: Mutex<String>,
    usage: Mutex<Value>,
    exit_code: Mutex<Option<i32>>,
    child_pid: AtomicU32,
    cancelled: AtomicBool,
}

struct ClaudeSolveManager {
    next_id: AtomicU64,
    jobs: Mutex<HashMap<String, Arc<ClaudeSolveJob>>>,
}

impl ClaudeSolveManager {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            next_id: AtomicU64::new(1),
            jobs: Mutex::new(HashMap::new()),
        })
    }

    fn find_binary() -> Option<PathBuf> {
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join("claude");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            for rel in [".local/bin/claude", ".claude/local/claude"] {
                let candidate = PathBuf::from(&home).join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        for fallback in ["/opt/homebrew/bin/claude", "/usr/local/bin/claude"] {
            let candidate = PathBuf::from(fallback);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    fn probe_status(&self) -> Value {
        let Some(bin) = Self::find_binary() else {
            return json!({
                "available": false,
                "logged_in": false,
                "uses_subscription": false,
                "billing_mode": "binary_missing",
                "login_hint": "Install Claude Code CLI (`claude`) and sign in with `claude auth login` using your Claude Enterprise/Max subscription.",
            });
        };
        let out = Command::new(&bin)
            .args(["auth", "status"])
            .env_remove("ANTHROPIC_API_KEY")
            .output();
        match out {
            Ok(res) if res.status.success() => {
                let parsed: Value =
                    serde_json::from_slice(&res.stdout).unwrap_or_else(|_| json!({}));
                let logged_in = parsed
                    .get("loggedIn")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let auth_method = parsed
                    .get("authMethod")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let api_provider = parsed
                    .get("apiProvider")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let sub_type = parsed
                    .get("subscriptionType")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let plan_tier = parsed.get("planTier").and_then(Value::as_str).unwrap_or("");
                let org_name = parsed.get("orgName").and_then(Value::as_str).unwrap_or("");
                let email = parsed.get("email").and_then(Value::as_str).unwrap_or("");
                let uses_sub = logged_in && auth_method == "claude.ai";
                json!({
                    "available": true,
                    "binary": bin.display().to_string(),
                    "logged_in": logged_in,
                    "auth_method": auth_method,
                    "api_provider": api_provider,
                    "subscription_type": sub_type,
                    "plan_tier": plan_tier,
                    "org_name": org_name,
                    "email": email,
                    "uses_subscription": uses_sub,
                    "billing_mode": if uses_sub { "subscription_oauth" } else if logged_in { "other_auth" } else { "not_logged_in" },
                    "login_hint": if uses_sub {
                        "Authenticated via claude.ai OAuth (firstParty subscription seat). ANTHROPIC_API_KEY is stripped so runs use your subscription instead of metered API billing."
                    } else {
                        "Run `claude auth login` in your terminal to sign in with your Claude Enterprise/Max subscription."
                    },
                })
            }
            Ok(res) => json!({
                "available": true,
                "binary": bin.display().to_string(),
                "logged_in": false,
                "uses_subscription": false,
                "billing_mode": "not_logged_in",
                "error": String::from_utf8_lossy(&res.stderr).trim().to_string(),
                "login_hint": "Run `claude auth login` to sign in with your Claude Enterprise/Max subscription.",
            }),
            Err(err) => json!({
                "available": false,
                "logged_in": false,
                "uses_subscription": false,
                "billing_mode": "error",
                "error": err.to_string(),
            }),
        }
    }

    fn start_solve(&self, store: &Arc<ObservatoryStore>, req: &Map<String, Value>) -> Value {
        let status = self.probe_status();
        if !status
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return json!({
                "ok": false,
                "error": "Claude Code CLI (`claude`) was not found on PATH or ~/.local/bin/claude.",
                "claude_status": status,
            });
        }
        if !status
            .get("uses_subscription")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return json!({
                "ok": false,
                "error": "Claude Code CLI is not signed into a claude.ai Enterprise/Max subscription. Run `claude auth login` first.",
                "claude_status": status,
            });
        }

        let bin = PathBuf::from(
            status
                .get("binary")
                .and_then(Value::as_str)
                .unwrap_or("claude"),
        );
        let raw_mode = req.get("mode").and_then(Value::as_str).unwrap_or("plan");
        let mode = match raw_mode {
            "plan" | "acceptEdits" | "auto" => raw_mode.to_string(),
            _ => "plan".to_string(),
        };
        let raw_model = req
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let raw_effort = req
            .get("effort")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|e| matches!(*e, "low" | "medium" | "high" | "xhigh" | "max"))
            .map(str::to_owned);

        let attempts: Vec<(String, String)> = match raw_model {
            "" | "auto_fable" => vec![
                (
                    "claude-fable-5-2".to_string(),
                    raw_effort.clone().unwrap_or_else(|| "low".to_string()),
                ),
                ("claude-sonnet-5-5".to_string(), "high".to_string()),
            ],
            m if m
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':')) =>
            {
                let default_eff = if m.contains("fable") || m.contains("haiku") {
                    "low"
                } else {
                    "high"
                };
                vec![(
                    m.to_string(),
                    raw_effort.unwrap_or_else(|| default_eff.to_string()),
                )]
            }
            _ => vec![
                ("claude-fable-5-2".to_string(), "low".to_string()),
                ("claude-sonnet-5-5".to_string(), "high".to_string()),
            ],
        };

        let custom_prompt = req
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let prompt = if !custom_prompt.is_empty() {
            custom_prompt.to_string()
        } else {
            store
                .compose_adaptive_prompt(req)
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or(
                    "Run `leio-code signals` and address the highest-priority repository findings.",
                )
                .to_string()
        };

        let job_num = self.next_id.fetch_add(1, Ordering::Relaxed);
        let job_id = format!("claude-solve-{job_num}");
        let primary_desc = format!("{} (effort: {})", attempts[0].0, attempts[0].1);
        let fallback_desc = attempts.get(1).map(|(m, e)| format!("{m} (effort: {e})"));
        let job = Arc::new(ClaudeSolveJob {
            id: job_id.clone(),
            repo: store.slug.clone(),
            mode: mode.clone(),
            started: Instant::now(),
            status: Mutex::new("running".to_string()),
            events: Mutex::new(vec![json!({
                "kind": "started",
                "mode": mode,
                "repo": store.slug,
                "model": attempts[0].0,
                "effort": attempts[0].1,
                "fallback": fallback_desc,
                "subscription": status.get("plan_tier").and_then(Value::as_str).unwrap_or("claude.ai"),
            })]),
            final_text: Mutex::new(String::new()),
            usage: Mutex::new(json!({})),
            exit_code: Mutex::new(None),
            child_pid: AtomicU32::new(0),
            cancelled: AtomicBool::new(false),
        });

        if let Ok(mut map) = self.jobs.lock() {
            if map.len() > 24 {
                let oldest: Vec<String> = map.keys().take(8).cloned().collect();
                for k in oldest {
                    map.remove(&k);
                }
            }
            map.insert(job_id.clone(), Arc::clone(&job));
        }

        let job_bg = Arc::clone(&job);
        let repo_root = store.repo_root.clone();
        let mode_bg = mode.clone();

        thread::spawn(move || {
            let mut last_code = -1;
            let mut last_is_error = false;

            for (attempt_idx, (att_model, att_effort)) in attempts.iter().enumerate() {
                if job_bg.cancelled.load(Ordering::Relaxed) {
                    break;
                }
                if attempt_idx > 0 {
                    let prev = &attempts[attempt_idx - 1];
                    if let Ok(mut ft) = job_bg.final_text.lock() {
                        ft.clear();
                    }
                    if let Ok(mut evs) = job_bg.events.lock() {
                        evs.push(json!({
                            "kind": "fallback",
                            "from_model": prev.0,
                            "from_effort": prev.1,
                            "to_model": att_model,
                            "to_effort": att_effort,
                            "reason": format!("{} (effort: {}) unavailable or returned exit_code={last_code}", prev.0, prev.1),
                        }));
                    }
                }

                let mut cmd = Command::new(&bin);
                cmd.current_dir(&repo_root)
                    // Guarantee claude.ai Enterprise/Max subscription OAuth billing — never metered API key:
                    .env_remove("ANTHROPIC_API_KEY")
                    .arg("-p")
                    .arg(&prompt)
                    .args([
                        "--output-format",
                        "stream-json",
                        "--verbose",
                        "--permission-mode",
                        &mode_bg,
                        "--model",
                        att_model,
                        "--effort",
                        att_effort,
                        "--no-session-persistence",
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());

                let mut child = match cmd.spawn() {
                    Ok(c) => c,
                    Err(err) => {
                        if let Ok(mut evs) = job_bg.events.lock() {
                            evs.push(
                                json!({ "kind": "stderr", "text": format!("spawn failed: {err}") }),
                            );
                        }
                        last_code = -1;
                        last_is_error = true;
                        continue;
                    }
                };
                job_bg.child_pid.store(child.id(), Ordering::Relaxed);

                let stdout = child.stdout.take();
                let stderr = child.stderr.take();
                let job_err = Arc::clone(&job_bg);
                let err_handle = stderr.map(|se| {
                    thread::spawn(move || {
                        let reader = BufReader::new(se);
                        for line in reader.lines().map_while(Result::ok) {
                            let trimmed = line.trim();
                            if !trimmed.is_empty()
                                && let Ok(mut evs) = job_err.events.lock()
                            {
                                evs.push(json!({ "kind": "stderr", "text": trimmed }));
                            }
                        }
                    })
                });

                let mut attempt_err = false;
                if let Some(so) = stdout {
                    let reader = BufReader::new(so);
                    for line in reader.lines().map_while(Result::ok) {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        let ev_type = v.get("type").and_then(Value::as_str).unwrap_or("");
                        match ev_type {
                            "system"
                                if v.get("subtype").and_then(Value::as_str) == Some("init") =>
                            {
                                if let Ok(mut evs) = job_bg.events.lock() {
                                    evs.push(json!({
                                        "kind": "init",
                                        "model": v.get("model").and_then(Value::as_str).unwrap_or(att_model),
                                        "effort": att_effort,
                                        "permission_mode": v.get("permissionMode").and_then(Value::as_str).unwrap_or(""),
                                    }));
                                }
                            }
                            "assistant" => {
                                if let Some(blocks) =
                                    v.pointer("/message/content").and_then(Value::as_array)
                                {
                                    for blk in blocks {
                                        match blk.get("type").and_then(Value::as_str).unwrap_or("")
                                        {
                                            "text" => {
                                                let txt = blk
                                                    .get("text")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("")
                                                    .trim();
                                                if !txt.is_empty() {
                                                    if let Ok(mut ft) = job_bg.final_text.lock() {
                                                        if !ft.is_empty() {
                                                            ft.push_str("\n\n");
                                                        }
                                                        ft.push_str(txt);
                                                    }
                                                    if let Ok(mut evs) = job_bg.events.lock() {
                                                        evs.push(
                                                            json!({ "kind": "text", "text": txt }),
                                                        );
                                                    }
                                                }
                                            }
                                            "tool_use" => {
                                                let name = blk
                                                    .get("name")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("tool");
                                                let input = blk
                                                    .get("input")
                                                    .cloned()
                                                    .unwrap_or_else(|| json!({}));
                                                let detail = input
                                                    .get("file_path")
                                                    .or_else(|| input.get("path"))
                                                    .or_else(|| input.get("command"))
                                                    .or_else(|| input.get("pattern"))
                                                    .or_else(|| input.get("query"))
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("")
                                                    .chars()
                                                    .take(120)
                                                    .collect::<String>();
                                                if let Ok(mut evs) = job_bg.events.lock() {
                                                    evs.push(json!({
                                                        "kind": "tool_use",
                                                        "name": name,
                                                        "detail": detail,
                                                    }));
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                            "result" => {
                                let res_txt = v.get("result").and_then(Value::as_str).unwrap_or("");
                                let is_err =
                                    v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                                if is_err {
                                    attempt_err = true;
                                }
                                if !res_txt.is_empty()
                                    && let Ok(mut ft) = job_bg.final_text.lock()
                                {
                                    *ft = res_txt.to_string();
                                }
                                let usage = json!({
                                    "model": att_model,
                                    "effort": att_effort,
                                    "duration_ms": v.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
                                    "num_turns": v.get("num_turns").and_then(Value::as_u64).unwrap_or(0),
                                    "is_error": is_err,
                                    "usage": v.get("usage").cloned().unwrap_or_else(|| json!({})),
                                });
                                if let Ok(mut u) = job_bg.usage.lock() {
                                    *u = usage.clone();
                                }
                                if let Ok(mut evs) = job_bg.events.lock() {
                                    evs.push(json!({
                                        "kind": "result",
                                        "text": res_txt,
                                        "usage": usage,
                                    }));
                                }
                            }
                            _ => {}
                        }
                    }
                }

                if let Some(eh) = err_handle {
                    let _ = eh.join();
                }

                last_code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
                last_is_error = attempt_err || last_code != 0;
                if !last_is_error {
                    break;
                }
            }

            if let Ok(mut ec) = job_bg.exit_code.lock() {
                *ec = Some(last_code);
            }
            let final_status = if job_bg.cancelled.load(Ordering::Relaxed) {
                "cancelled"
            } else if !last_is_error {
                "done"
            } else {
                "error"
            };
            if let Ok(mut st) = job_bg.status.lock() {
                *st = final_status.to_string();
            }
        });

        json!({
            "ok": true,
            "job_id": job_id,
            "repo": store.slug,
            "mode": mode,
            "primary": primary_desc,
            "fallback": fallback_desc,
            "claude_status": status,
        })
    }

    fn get_job_status(&self, job_id: &str, since: usize) -> Value {
        let job = self.jobs.lock().ok().and_then(|m| m.get(job_id).cloned());
        let Some(job) = job else {
            return json!({ "ok": false, "error": format!("unknown solve job: {job_id}") });
        };
        let status = job.status.lock().map(|s| s.clone()).unwrap_or_default();
        let all_events = job.events.lock().map(|e| e.clone()).unwrap_or_default();
        let next_index = all_events.len();
        let slice = if since < all_events.len() {
            all_events[since..].to_vec()
        } else {
            Vec::new()
        };
        let final_text = job.final_text.lock().map(|t| t.clone()).unwrap_or_default();
        let usage = job
            .usage
            .lock()
            .map(|u| u.clone())
            .unwrap_or_else(|_| json!({}));
        let exit_code = job.exit_code.lock().ok().and_then(|c| *c);
        json!({
            "ok": true,
            "job_id": job.id,
            "repo": job.repo,
            "mode": job.mode,
            "status": status,
            "elapsed_ms": job.started.elapsed().as_millis() as u64,
            "next_index": next_index,
            "events": slice,
            "final_text": final_text,
            "usage": usage,
            "exit_code": exit_code,
        })
    }

    fn cancel_job(&self, job_id: &str) -> Value {
        let job = self.jobs.lock().ok().and_then(|m| m.get(job_id).cloned());
        let Some(job) = job else {
            return json!({ "ok": false, "error": format!("unknown solve job: {job_id}") });
        };
        job.cancelled.store(true, Ordering::Relaxed);
        let pid = job.child_pid.load(Ordering::Relaxed);
        if pid > 0 {
            #[cfg(unix)]
            {
                let _ = Command::new("kill")
                    .args(["-TERM", &pid.to_string()])
                    .status();
            }
        }
        if let Ok(mut st) = job.status.lock()
            && *st == "running"
        {
            *st = "cancelled".to_string();
        }
        json!({ "ok": true, "job_id": job.id, "cancelled": true })
    }
}

impl MultiRepoHub {
    fn new(primary: PathBuf, extras: Vec<PathBuf>) -> Arc<Self> {
        let mut all_paths: Vec<PathBuf> = vec![primary];
        for p in extras {
            let resolved = p.canonicalize().unwrap_or(p);
            if !all_paths.contains(&resolved) {
                all_paths.push(resolved);
            }
        }
        let mut used_slugs: HashMap<String, usize> = HashMap::new();
        let mut repos = Vec::new();
        for p in all_paths {
            let base = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("repo")
                .to_string();
            let cnt = used_slugs.entry(base.clone()).or_insert(0);
            *cnt += 1;
            let slug = if *cnt == 1 {
                base
            } else {
                format!("{base}-{cnt}")
            };
            repos.push(ObservatoryStore::new(p, slug));
        }
        let first_slug = repos[0].slug.clone();
        Arc::new(Self {
            repos,
            active_slug: RwLock::new(first_slug),
            claude: ClaudeSolveManager::new(),
        })
    }

    fn resolve(&self, explicit_slug: Option<&str>) -> Arc<ObservatoryStore> {
        if let Some(slug) = explicit_slug
            && !slug.is_empty()
            && let Some(found) = self.repos.iter().find(|r| r.slug == slug)
        {
            return Arc::clone(found);
        }
        let active = self
            .active_slug
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.repos
            .iter()
            .find(|r| r.slug == active)
            .cloned()
            .unwrap_or_else(|| Arc::clone(&self.repos[0]))
    }

    fn list_repos(&self) -> Value {
        let active = self
            .active_slug
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let list: Vec<Value> = self
            .repos
            .iter()
            .map(|r| {
                let st = r
                    .data
                    .read()
                    .map(|d| d.loading_state.clone())
                    .unwrap_or_default();
                json!({
                    "slug": r.slug,
                    "root": r.repo_root.display().to_string(),
                    "status": st,
                    "active": r.slug == active,
                })
            })
            .collect();
        json!({ "active": active, "repos": list })
    }

    fn set_active(&self, slug: &str) -> bool {
        if self.repos.iter().any(|r| r.slug == slug) {
            if let Ok(mut a) = self.active_slug.write() {
                *a = slug.to_string();
            }
            return true;
        }
        false
    }

    fn build_webmcp_manifest(&self) -> Value {
        let store = self.resolve(None);
        store.wait_ready();
        let d = store.data.read().unwrap_or_else(|e| e.into_inner());
        let repo_name = store
            .repo_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("repo");
        let revision = d
            .graph_manifest
            .get("revision")
            .and_then(Value::as_str)
            .unwrap_or("");
        let sample_from = d
            .top_fan_out
            .first()
            .and_then(|v| v.get("qual_name"))
            .and_then(Value::as_str)
            .unwrap_or("main");
        let sample_to = d
            .top_fan_in
            .first()
            .and_then(|v| v.get("qual_name"))
            .and_then(Value::as_str)
            .unwrap_or("verify");
        let sample_concept = if d.default_concept.is_empty() {
            "fca:topic-core"
        } else {
            d.default_concept.as_str()
        };
        let formal_triples = d
            .formal_meta
            .get("triples")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let repo_slugs: Vec<String> = self.repos.iter().map(|r| r.slug.clone()).collect();
        let default_kb = d.default_kb.clone().unwrap_or_default();

        json!({
            "schema": "webmcp.manifest.v1",
            "spec": "W3C-WebML-CG-2026 (document.modelContext / navigator.modelContext)",
            "llms_txt": "/llms.txt",
            "discovery": {
                "webmcp_manifest": "/.well-known/webmcp.json",
                "webmcp_alias": "/.well-known/webmcp",
                "mcp_manifest": "/.well-known/mcp.json",
                "llms_txt": "/llms.txt",
                "llm_txt": "/llm.txt",
                "llms_full_txt": "/llms-full.txt",
                "well_known_llms": "/.well-known/llms.txt",
            },
            "guide_tool": "leio_agent_guide",
            "application": {
                "name": format!("{repo_name} · LEIO Code Observatory"),
                "repo_root": store.repo_root.display().to_string(),
                "revision": revision,
                "default_kb": d.default_kb,
                "multi_repo_count": self.repos.len(),
                "repos": repo_slugs,
                "stats": {
                    "symbols": d.symbol_rows.len(),
                    "fca_concepts": d.concepts_by_id.len(),
                    "formal_triples": formal_triples,
                    "boundary_rules": d.boundary_rules.len(),
                }
            },
            "transports": {
                "imperative": ["document.modelContext.registerTool", "navigator.modelContext.registerTool"],
                "declarative": ["form[toolname][tooldescription][toolautosubmit]", "SubmitEvent.agentInvoked", "SubmitEvent.respondWith"],
                "lifecycle": ["AbortSignal", "waitForToolsUntil", "toolactivated", "toolcancel"],
                "programmatic_fallback": "window.__LEIO_WEBMCP__.invoke(toolName, args)",
                "http_mirror": "Every imperative tool maps 1:1 to a read-only local HTTP JSON endpoint on this origin."
            },
            "live_repo_examples": {
                "sample_from_symbol": sample_from,
                "sample_to_symbol": sample_to,
                "sample_concept_id": sample_concept,
                "default_kb": default_kb,
                "available_repos": repo_slugs,
            },
            "agent_playbook": {
                "summary": "LEIO Code Observatory exposes 17 read-only imperative WebMCP tools and 6 declarative HTML form tools backed by precomputed tree-sitter call/import graphs, Formal Concept Analysis (FCA) lattices, an in-process warm Oxigraph RDF/SPARQL store, and offline Pure-Arrow KBs. Use `leio_triage_signals` first to convert all raw signals into prioritized RED ALERTS, WARNING FLAGS, and CLEAR INSTRUCTIONS.",
                "signal_to_action_protocol": {
                    "one_call_entry": "Call `leio_triage_signals` (`GET /api/signals`) to synthesize boundaries, dirty-tree blast radius, missing historical co-edits, FCA tangles/hotspots/twins, functor coherence, missing artifacts, and doctor warnings into structured RED ALERTS, WARNING FLAGS, and CLEAR INSTRUCTIONS.",
                    "red_alerts": {
                        "triggers": ["Module boundary / TCB import violation", "Missing core .leio-code exports", "FCA->OWL functor coherence < 1.000", "High dirty-tree blast radius (>=10 hop-1 or >=25 total importers)"],
                        "agent_behavior": "STOP / BLOCK edits or merge immediately. Pin the #1 Red Alert visually via `leio_highlight(severity='critical')` (or pass `autoPinRedAlerts: true` to `leio_triage_signals`), present the exact evidence + remediation to the user, and do not proceed until resolved or explicitly waived."
                    },
                    "warning_flags": {
                        "triggers": ["Missing historical co-edit partners in playbook.json", "Workspace doctor warnings", "Zero-caller production dead-code `review` candidates", "Tangled high-intent/high-fan-out files", "Undocumented high fan-in hotspots (3+ callers)"],
                        "agent_behavior": "WARN clearly with exact file/symbol evidence, inspect the target via `leio_inspect_symbol` / `leio_explore_fca_concept` / `leio_find_call_path`, and confirm with the user before shipping."
                    },
                    "clear_instructions": {
                        "triggers": ["Targeted affected test files from dirty tree", "Cross-module structural twins to keep synchronized", "Milestone audit reminder when doctors not yet run", "Fail-closed claim grounding via `leio_knowledge_explain`"],
                        "agent_behavior": "Execute directly or present as a crisp, numbered action checklist (with `agent_directives_markdown` ready to forward to subagents or humans)."
                    }
                },
                "golden_rules": [
                    "1. Triage signals in ONE call: Start with `leio_triage_signals` (synthesized RED ALERTS, WARNING FLAGS, and CLEAR INSTRUCTIONS) or `leio_get_overview` (repo scale). Never scrape the page HTML/SVG.",
                    "2. Prefer imperative tools over declarative forms: The 16 imperative tools return clean `{ summary, data, content }` JSON directly without mutating form inputs unnecessarily. Use declarative `<form toolname>` tools only if your harness is form-driven; never invoke both for the same query.",
                    "3. Trace before reading files: Use `leio_search_symbols` -> `leio_inspect_symbol` (which includes callers, callees, FCA anchor, AND a bounded live source excerpt) or `leio_find_call_path` instead of scanning entire files.",
                    "4. Respect fail-closed epistemic proof: Call `leio_knowledge_explain` to verify claims against the formal RDF graph. If `data.refused === true` or `warnings` includes `ungrounded`, DO NOT fabricate — fall back to `leio_inspect_symbol`, `leio_query_kb`, or explicit `leio_run_sparql`.",
                    "5. Always bound SPARQL & search queries: Include `LIMIT 25` (or smaller) in `leio_run_sparql` and keep `limit <= 25` in `leio_search_symbols` to preserve your context window.",
                    "6. Co-navigate with the human using `leio_highlight`: Whenever you find a bug, risk, or key architecture node, call `leio_highlight` with `{ symbol | conceptId | path+line, severity, note }` so the human's live browser tab jumps straight to your finding with an explanatory pin banner.",
                    "7. Keep expensive sweeps targeted: `leio_run_audit` executes all workspace doctors + dead-code scan in-process; call it once per milestone rather than in a tight loop. All other tools execute in <100 ms (many in <5 ms)."
                ],
                "imperative_vs_declarative": {
                    "prefer_imperative": "Use `document.modelContext` imperative tools (`leio_*`) by default: stricter JSON Schema validation, explicit `outputSchema`, `readOnlyHint: true`, AbortSignal cancellation, and rich structured JSON payloads.",
                    "when_to_use_declarative": "Use the 6 `leio_form_*` declarative HTML forms only when a browser agent interacts strictly through DOM form submission (`toolautosubmit` + `SubmitEvent.respondWith`).",
                    "rule": "Never call both an imperative tool and its mirror declarative form (e.g., `leio_run_sparql` AND `leio_form_run_sparql`) for the same question."
                },
                "tool_selection_matrix": [
                    {"intent": "First-time orientation / how to use WebMCP here", "tool": "leio_agent_guide", "args": {}, "next": "leio_triage_signals"},
                    {"intent": "Turn ALL LEIO signals into Red Alerts, Warning Flags & Clear Instructions", "tool": "leio_triage_signals", "args": {"autoPinRedAlerts": true}, "next": "Follow top recommended_tool + leio_highlight"},
                    {"intent": "Understand repo scale, modules, languages, KBs, coherence", "tool": "leio_get_overview", "args": {"focusTab": false}, "next": "leio_inspect_module_dag"},
                    {"intent": "Review uncommitted git edits & blast radius", "tool": "leio_diff_impact", "args": {"focusTab": true}, "next": "leio_check_boundaries + leio_highlight"},
                    {"intent": "Locate functions/types/methods by keyword or hotspot rank", "tool": "leio_search_symbols", "args": {"query": "...", "sort": "fan_in", "limit": 15}, "next": "leio_inspect_symbol"},
                    {"intent": "Read callers, callees, callsites, FCA anchor & source excerpt", "tool": "leio_inspect_symbol", "args": {"symbol": sample_to}, "next": "leio_find_call_path or leio_explore_fca_concept"},
                    {"intent": "Prove whether symbol A reaches symbol B", "tool": "leio_find_call_path", "args": {"from": sample_from, "to": sample_to, "maxDepth": 8}, "next": "leio_inspect_symbol on critical hop"},
                    {"intent": "Audit env vars, HTTP routes, Redis keys, or cartridges", "tool": "leio_query_facets", "args": {"kind": "api_routes", "query": ""}, "next": "leio_highlight on target file:line"},
                    {"intent": "Enforce or test architecture boundary rules (e.g., TCB isolation)", "tool": "leio_check_boundaries", "args": {"rules": [{"from": "core", "to": "outer"}]}, "next": "leio_highlight on violating edge"},
                    {"intent": "Find undocumented hotspots, tangled files, or cross-module twins", "tool": "leio_fca_insights", "args": {"focusTab": true}, "next": "leio_explore_fca_concept"},
                    {"intent": "Query formal RDF triples or verify a claim without hallucinating", "tool": "leio_knowledge_explain", "args": {"needle": "Architecture"}, "next": "leio_run_sparql or leio_query_kb"},
                    {"intent": "Show a finding visually to the human user right now", "tool": "leio_highlight", "args": {"symbol": sample_to, "severity": "info", "note": "Core high fan-in primitive"}, "next": "Done"}
                ],
                "workflows": [
                    {
                        "name": "1. Pre-Edit Safety & Blast Radius Check",
                        "goal": "Before modifying code or reviewing a PR, know every downstream importer, missing historical co-edit, and test to run.",
                        "steps": [
                            {"tool": "leio_diff_impact", "why": "Returns modified files, 1-hop/2-hop importers, missing playbook co-edits, affected tests, and a bounded markdown context block."},
                            {"tool": "leio_check_boundaries", "why": "Verify zero forbidden cross-module import edges were introduced."},
                            {"tool": "leio_highlight", "why": "Pin any risky missing co-edit or boundary violation in the human's Observatory."}
                        ]
                    },
                    {
                        "name": "2. Root-Cause & Call-Chain Investigation",
                        "goal": "Trace execution from an entrypoint or high fan-out orchestrator down to a low-level primitive.",
                        "steps": [
                            {"tool": "leio_search_symbols", "why": "Resolve exact symbol URNs/qualified names cleanly."},
                            {"tool": "leio_find_call_path", "args_example": {"from": sample_from, "to": sample_to, "maxDepth": 8}, "why": "Instant BFS shortest path across resolved calls (tries forward then reverse)."},
                            {"tool": "leio_inspect_symbol", "why": "Inspect each pivotal hop's callers, callees, callsites, FCA anchor, and live source excerpt in one call."},
                            {"tool": "leio_highlight", "why": "Pin the root-cause symbol and note for the user."}
                        ]
                    },
                    {
                        "name": "3. Architectural Hygiene & Refactoring Triage",
                        "goal": "Identify coupling hotspots, missing documentation, structural duplicates, and workspace doctor warnings.",
                        "steps": [
                            {"tool": "leio_fca_insights", "why": "Surfaces undocumented hotspots (3+ callers), tangled high-intent files, and cross-module structural twins."},
                            {"tool": "leio_explore_fca_concept", "args_example": {"conceptId": sample_concept}, "why": "Walk parents, children, and sibling peers sharing the same structural intent."},
                            {"tool": "leio_run_audit", "why": "Run all workspace doctors + dead-code classification once to complete the audit."}
                        ]
                    },
                    {
                        "name": "4. Operational Facet & Wiring Audit",
                        "goal": "Trace environment variables, HTTP routes, Redis keyspaces, and cartridges across services.",
                        "steps": [
                            {"tool": "leio_query_facets", "why": "Filter by kind (`env_vars`, `api_routes`, `redis_keys`, `cartridges`) to get exact file:line bindings."},
                            {"tool": "leio_highlight", "why": "Jump the human's source viewer directly to the exact wiring line."}
                        ]
                    },
                    {
                        "name": "5. Verified Epistemic Proof (Zero-Hallucination Q&A)",
                        "goal": "Answer architecture or governance questions backed strictly by formal RDF triples and compiled documentation.",
                        "steps": [
                            {"tool": "leio_knowledge_explain", "why": "Fail-closed SPARQL proof engine; explicitly returns `refused: true` if ungrounded."},
                            {"tool": "leio_run_sparql", "args_example": {"query": "SELECT ?p (COUNT(*) AS ?n) WHERE { ?s ?p ?o } GROUP BY ?p ORDER BY DESC(?n) LIMIT 15"}, "why": "Run custom read-only SPARQL over the warm in-process Oxigraph store (~2–90 ms)."},
                            {"tool": "leio_query_kb", "args_example": {"query": "architecture", "kb": default_kb, "topK": 6}, "why": "Retrieve ranked passages from the offline Pure-Arrow KB."}
                        ]
                    },
                    {
                        "name": "6. Human-in-the-Loop Spatial Co-Navigation",
                        "goal": "Eliminate back-and-forth file-path explanations by driving the Observatory UI in sync with your reasoning.",
                        "steps": [
                            {"tool": "leio_highlight", "why": "Opens the exact tab + symbol/concept/file:line and displays a color-coded Agent Pin Banner (`info` | `warn` | `critical`) with your concise rationale."}
                        ]
                    }
                ],
                "anti_patterns": [
                    "DO NOT scrape SVG nodes, tables, or DOM text — every chart and table is backed by a lossless WebMCP tool returning structured JSON.",
                    "DO NOT call deprecated WebMCP methods `provideContext` or `clearContext` — this server implements W3C WebML CG 2026 (`document.modelContext.registerTool` + `AbortSignal` + `waitForToolsUntil`).",
                    "DO NOT run unbounded SPARQL queries (`SELECT * WHERE { ?s ?p ?o }` without `LIMIT`) — large repos have 600k+ RDF triples.",
                    "DO NOT ignore `data.refused === true` from `leio_knowledge_explain` — refusal means the formal RDF graph has no proof for that claim; verify via code-graph tools instead.",
                    "DO NOT invoke `leio_run_audit` repeatedly inside loops — cache its result for the current git state and re-run only after edits.",
                    "DO NOT double-call an imperative tool and its mirror declarative `<form toolname>` for the same step."
                ]
            },
            "imperative_tools": [
                {"name": "leio_agent_guide", "readOnlyHint": true, "endpoint": "GET /.well-known/webmcp.json", "typical_latency": "<5ms", "when_to_use": "Start here to fetch the live repo-tailored AI Agent WebMCP Playbook, decision matrix, and workflows."},
                {"name": "leio_triage_signals", "readOnlyHint": true, "endpoint": "GET /api/signals", "typical_latency": "5-45ms", "when_to_use": "Transform ALL live LEIO signals (boundaries, dirty-tree blast radius, missing co-edits, FCA tangles/hotspots, coherence, doctors) into prioritized RED ALERTS, WARNING FLAGS, and CLEAR INSTRUCTIONS."},
                {"name": "leio_get_overview", "readOnlyHint": true, "endpoint": "GET /api/overview", "typical_latency": "<5ms", "when_to_use": "First call for repo metrics, languages, modules, FCA coherence, RDF triple count, and available KBs."},
                {"name": "leio_diff_impact", "readOnlyHint": true, "endpoint": "GET /api/diff-impact", "typical_latency": "5-40ms", "when_to_use": "First call during code review or before editing: uncommitted files, 1/2-hop importers, missing co-edits, affected tests."},
                {"name": "leio_search_symbols", "readOnlyHint": true, "endpoint": "GET /api/symbols", "typical_latency": "<10ms", "when_to_use": "Find symbols by substring, module, language, or top fan-in/fan-out hotspots."},
                {"name": "leio_inspect_symbol", "readOnlyHint": true, "endpoint": "GET /api/symbol", "typical_latency": "<10ms", "when_to_use": "Get callers, callees, callsites, FCA concept anchor, and bounded live source excerpt for one symbol."},
                {"name": "leio_find_call_path", "readOnlyHint": true, "endpoint": "GET /api/graph/path", "typical_latency": "<5ms", "when_to_use": "Compute shortest multi-hop call chain A -> B (or reverse) via in-memory BFS."},
                {"name": "leio_inspect_module_dag", "readOnlyHint": true, "endpoint": "GET /api/overview", "typical_latency": "<5ms", "when_to_use": "Inspect cross-module resolved import dependencies and focus one architectural zone."},
                {"name": "leio_check_boundaries", "readOnlyHint": true, "endpoint": "GET /api/boundaries", "typical_latency": "<5ms", "when_to_use": "Verify or live-test forbidden cross-module import guardrails (supports wildcard patterns)."},
                {"name": "leio_query_facets", "readOnlyHint": true, "endpoint": "GET /api/facets", "typical_latency": "<10ms", "when_to_use": "Search env vars, HTTP API routes, Redis keys, and cartridges with file:line locations."},
                {"name": "leio_fca_insights", "readOnlyHint": true, "endpoint": "GET /api/fca/insights", "typical_latency": "<15ms", "when_to_use": "Surface undocumented hotspots, tangled files, and cross-module structural twins."},
                {"name": "leio_explore_fca_concept", "readOnlyHint": true, "endpoint": "GET /api/fca/concept", "typical_latency": "<10ms", "when_to_use": "Walk Hasse sub-lattice parents, children, sibling peers, intent attributes, and direct members."},
                {"name": "leio_knowledge_explain", "readOnlyHint": true, "endpoint": "POST /api/explain", "typical_latency": "5-120ms", "when_to_use": "Fail-closed SPARQL-grounded proof check for a heading, concept, or claim."},
                {"name": "leio_run_sparql", "readOnlyHint": true, "endpoint": "POST /api/sparql", "typical_latency": "2-90ms (warm)", "when_to_use": "Run custom read-only SPARQL SELECT (always include LIMIT) against warm in-process Oxigraph."},
                {"name": "leio_query_kb", "readOnlyHint": true, "endpoint": "GET /api/kb/query", "typical_latency": "5-40ms", "when_to_use": "Search offline Pure-Arrow knowledge bases matched to this repository."},
                {"name": "leio_run_audit", "readOnlyHint": true, "endpoint": "POST /api/audit/run", "typical_latency": "100-1500ms", "when_to_use": "Run full workspace doctors + dead-code triage once per audit milestone."},
                {"name": "leio_highlight", "readOnlyHint": true, "endpoint": "client-spatial-pin", "typical_latency": "<10ms", "when_to_use": "Visually pin a symbol, FCA concept, or file:line with a rationale banner in the human's browser tab."},
                {"name": "leio_prepare_adaptive_prompt", "readOnlyHint": true, "endpoint": "POST /api/claude/prompt", "typical_latency": "<15ms", "when_to_use": "Compose a self-adaptive, task-specific prompt tailored to the exact LEIO signal category, symbol/FCA context, repo test runner, and plan/edit mode."},
                {"name": "leio_solve_with_claude", "readOnlyHint": false, "consequentialHint": true, "endpoint": "POST /api/claude/solve", "typical_latency": "2-60s", "when_to_use": "Delegate a triaged issue to local Claude Code CLI on your claude.ai Enterprise/Max subscription (Fable 5.2 effort:low -> fallback Sonnet 5.5 effort:high). Prompts user confirmation via requestUserInteraction for non-plan modes."}
            ],
            "declarative_forms": [
                {"toolname": "leio_form_search_symbols", "formId": "formSymbolSearch", "autoSubmit": true, "mirror_imperative": "leio_search_symbols"},
                {"toolname": "leio_form_find_path", "formId": "formPathFinder", "autoSubmit": true, "mirror_imperative": "leio_find_call_path"},
                {"toolname": "leio_form_search_fca", "formId": "formFcaSearch", "autoSubmit": true, "mirror_imperative": "leio_explore_fca_concept"},
                {"toolname": "leio_form_run_sparql", "formId": "formSparql", "autoSubmit": true, "mirror_imperative": "leio_run_sparql"},
                {"toolname": "leio_form_knowledge_explain", "formId": "formExplain", "autoSubmit": true, "mirror_imperative": "leio_knowledge_explain"},
                {"toolname": "leio_form_query_kb", "formId": "formKbQuery", "autoSubmit": true, "mirror_imperative": "leio_query_kb"},
                {"toolname": "leio_form_solve_claude", "formId": "formSolveClaude", "autoSubmit": false, "mirror_imperative": "leio_solve_with_claude"}
            ],
        })
    }

    fn build_llms_txt(&self) -> String {
        let store = self.resolve(None);
        store.wait_ready();
        let d = store.data.read().unwrap_or_else(|e| e.into_inner());
        let repo_name = store
            .repo_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("repo");
        let revision = d
            .graph_manifest
            .get("revision")
            .and_then(Value::as_str)
            .unwrap_or("workspace");
        let formal_triples = d
            .formal_meta
            .get("triples")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let sample_from = d
            .top_fan_out
            .first()
            .and_then(|v| v.get("qual_name"))
            .and_then(Value::as_str)
            .unwrap_or("main");
        let sample_to = d
            .top_fan_in
            .first()
            .and_then(|v| v.get("qual_name"))
            .and_then(Value::as_str)
            .unwrap_or("verify");
        let sample_concept = if d.default_concept.is_empty() {
            "fca:topic-core"
        } else {
            d.default_concept.as_str()
        };
        let default_kb = d.default_kb.as_deref().unwrap_or("(none)");
        let repo_list = self
            .repos
            .iter()
            .map(|r| format!("`{}`", r.slug))
            .collect::<Vec<_>>()
            .join(", ");

        format!(
            r#"# {repo_name} · LEIO Code Observatory — AI Agent WebMCP Playbook

> Machine-readable manifest: `GET /.well-known/webmcp.json`
> Spec: W3C WebML CG 2026 (`document.modelContext.registerTool` + `AbortSignal` + `waitForToolsUntil` + declarative `<form toolname>`)
> Active Repository: `{repo_name}` (`{revision}`) · {symbols} symbols · {concepts} FCA concepts · {triples} formal RDF triples · Default KB: `{default_kb}`
> Loaded Hub Repositories ({repo_count}): {repo_list}

## Signal-to-Action Translation Protocol (Red Alerts -> Warning Flags -> Clear Instructions)
Call `leio_triage_signals({{"autoPinRedAlerts": true}})` (`GET /api/signals`) to collapse all LEIO signals into three strict severity tiers with ready-to-execute `agent_instruction`, `user_action`, `recommended_tool`, and `agent_directives_markdown`:

1. **RED ALERTS (`severity: "red_alert"` — STOP / BLOCK):**
   - *Triggers:* Module boundary / TCB import violation, missing core `.leio-code` exports, FCA->OWL functor coherence `< 1.000`, or high dirty-tree blast radius (`>= 10` hop-1 or `>= 25` total importers).
   - *Required Agent Action:* STOP edits or merge recommendation immediately, pin the finding via `leio_highlight({{"severity": "critical", ...}})`, report exact evidence + fix, and do not proceed until resolved or explicitly waived.
2. **WARNING FLAGS (`severity: "warning"` — VERIFY BEFORE SHIPPING):**
   - *Triggers:* Missing historical co-edit partners (`playbook.json`), workspace doctor warnings, zero-caller production dead-code `review` candidates, tangled high-intent/high-fan-out files, or undocumented high fan-in hotspots (3+ callers).
   - *Required Agent Action:* Surface clearly with exact file/symbol evidence, verify via `leio_inspect_symbol` / `leio_explore_fca_concept` / `leio_find_call_path`, and confirm before merging.
3. **CLEAR INSTRUCTIONS (`severity: "instruction"` — ORDERED NEXT STEPS):**
   - *Triggers:* Targeted impacted test files to run, cross-module structural twins to synchronize, milestone audit reminder, and fail-closed verification via `leio_knowledge_explain`.
   - *Required Agent Action:* Execute directly or emit as an ordered checklist for the user or downstream coding agent.

## Golden Rules for AI Agents
1. **Never scrape DOM or SVG elements.** Every diagram, table, source pane, and badge is backed by a lossless, read-only WebMCP tool returning `{{ summary, data, content }}`.
2. **Triage in one call.** Start with `leio_triage_signals` (prioritized Red Alerts, Warning Flags & Clear Instructions) or `leio_get_overview` (architecture & scale). Call `leio_agent_guide` anytime for structured live examples.
3. **Prefer the 17 imperative tools (`leio_*`) over the 6 declarative forms (`leio_form_*`).** Imperative tools carry full JSON Schema `inputSchema` + `outputSchema` + `readOnlyHint: true`. Never invoke both an imperative tool and its mirror form for the same query.
4. **Trace before opening raw files.** Chain `leio_search_symbols` -> `leio_find_call_path` -> `leio_inspect_symbol` (returns callers, callees, callsites, FCA anchor, AND a bounded live source excerpt in a single call).
5. **Respect fail-closed proofs.** When calling `leio_knowledge_explain`, if `data.refused === true` or `warnings` contains `"ungrounded"`, do **not** guess — verify directly via `leio_inspect_symbol`, `leio_run_sparql`, or `leio_query_kb`.
6. **Always bound SPARQL & search payloads.** Include `LIMIT 25` (or smaller) in `leio_run_sparql` and `limit <= 25` in `leio_search_symbols`.
7. **Co-navigate visually with the human.** Call `leio_highlight` whenever you pinpoint a bug, hotspot, or architectural finding so the user's browser tab jumps straight there with a color-coded Agent Pin Banner (`info` | `warn` | `critical`).

## Tool Selection Decision Matrix

| Your Goal | Call This WebMCP Tool | Example Arguments (Live for `{repo_name}`) | Typical Latency |
|---|---|---|---|
| Fetch this guide programmatically | `leio_agent_guide` | `{{}}` | <5 ms |
| **Synthesize Red Alerts, Warnings & Instructions** | `leio_triage_signals` | `{{"autoPinRedAlerts": true}}` | 5–45 ms |
| Repo scale, modules, coherence, KBs | `leio_get_overview` | `{{"focusTab": false}}` | <5 ms |
| Uncommitted diff blast radius & co-edits | `leio_diff_impact` | `{{"focusTab": true}}` | 5–40 ms |
| Search symbols / hotspots | `leio_search_symbols` | `{{"query": "", "sort": "fan_in", "limit": 15}}` | <10 ms |
| Callers, callees, callsites & source | `leio_inspect_symbol` | `{{"symbol": "{sample_to}"}}` | <10 ms |
| Shortest multi-hop call chain A -> B | `leio_find_call_path` | `{{"from": "{sample_from}", "to": "{sample_to}", "maxDepth": 8}}` | <5 ms |
| Cross-module import DAG & focus zone | `leio_inspect_module_dag` | `{{"module": ""}}` | <5 ms |
| Check / test forbidden import boundaries | `leio_check_boundaries` | `{{"rules": [{{"from": "core", "to": "outer"}}]}}` | <5 ms |
| Env vars, HTTP routes, Redis keys, cartridges | `leio_query_facets` | `{{"kind": "api_routes", "query": ""}}` | <10 ms |
| Undocumented hotspots, tangled files, twins | `leio_fca_insights` | `{{"focusTab": true}}` | <15 ms |
| Walk FCA Hasse lattice (parents/children/peers) | `leio_explore_fca_concept` | `{{"conceptId": "{sample_concept}"}}` | <10 ms |
| Fail-closed SPARQL-grounded explanation | `leio_knowledge_explain` | `{{"needle": "Architecture"}}` | 5–120 ms |
| Custom read-only SPARQL over `formal.nq` | `leio_run_sparql` | `{{"query": "SELECT ?p (COUNT(*) AS ?n) WHERE {{ ?s ?p ?o }} GROUP BY ?p ORDER BY DESC(?n) LIMIT 15"}}` | 2–90 ms (warm) |
| Offline Pure-Arrow KB search | `leio_query_kb` | `{{"query": "architecture", "topK": 6}}` | 5–40 ms |
| Full workspace doctors + dead-code scan | `leio_run_audit` | `{{"requireConfirmation": false}}` | 100–1500 ms |
| Pin finding visually for the human user | `leio_highlight` | `{{"symbol": "{sample_to}", "severity": "info", "note": "High fan-in primitive"}}` | <10 ms |

## High-Leverage Multi-Tool Workflows

### Workflow 1: Pre-Edit Safety & PR Review
1. `leio_diff_impact({{"focusTab": true}})` -> get modified files, 1/2-hop importers, missing historical co-edits, affected tests, and bounded markdown context.
2. `leio_check_boundaries({{}})` -> confirm zero forbidden cross-module import violations.
3. `leio_highlight({{"path": "<file>", "line": 1, "severity": "warn", "note": "Missing co-edit partner"}})` -> flag risks visually for the human.

### Workflow 2: Root-Cause & Call-Chain Trace
1. `leio_search_symbols({{"query": "<keyword>", "limit": 15}})` -> resolve exact symbol names/URNs.
2. `leio_find_call_path({{"from": "{sample_from}", "to": "{sample_to}", "maxDepth": 8}})` -> instant BFS shortest chain (forward, else reverse).
3. `leio_inspect_symbol({{"symbol": "<hop>"}})` -> inspect callers, callees, FCA anchor, and live source excerpt.
4. `leio_highlight({{"symbol": "<root_cause>", "severity": "critical", "note": "<concise root cause>"}})` -> pin for human review.

### Workflow 3: Architectural Hygiene & Documentation Triage
1. `leio_fca_insights({{"focusTab": true}})` -> identify undocumented hotspots (3+ callers), tangled files, and cross-module structural twins.
2. `leio_explore_fca_concept({{"conceptId": "{sample_concept}"}})` -> inspect shared structural intent and sibling modules.
3. `leio_run_audit({{}})` -> run all workspace doctors + dead-code triage once at the end.

### Workflow 4: Zero-Hallucination Knowledge & SPARQL Verification
1. `leio_knowledge_explain({{"needle": "<claim or heading>"}})` -> check formal proof; respect `refused: true`.
2. `leio_run_sparql({{"query": "... LIMIT 25"}})` -> verify exact RDF triples against warm in-process Oxigraph.
3. `leio_query_kb({{"query": "<terms>", "topK": 6}})` -> retrieve offline Pure-Arrow KB passages.

## Declarative Forms (Fallback for Form-Only Harnesses)
`leio_form_search_symbols`, `leio_form_find_path`, `leio_form_search_fca`, `leio_form_run_sparql`, `leio_form_knowledge_explain`, `leio_form_query_kb`, `leio_form_solve_claude`.
All 7 support `SubmitEvent.agentInvoked`, `SubmitEvent.respondWith(promise)`, and `:tool-form-active` CSS highlighting.

## Discovery Endpoints
- `GET /.well-known/webmcp.json` (aliases: `/.well-known/webmcp`, `/.well-known/mcp.json`) — full WebMCP manifest + live repo playbook
- `GET /llms.txt` (aliases: `/llm.txt`, `/.well-known/llms.txt`) — concise Markdown AI Agent Handbook
- `GET /llms-full.txt` — expanded reference including live signal triage directives and complete tool endpoints
- `POST /api/claude/prompt` / WebMCP `leio_prepare_adaptive_prompt` — task-adaptive prompt composer
- `POST /api/claude/solve` / WebMCP `leio_solve_with_claude` — local Claude Code Enterprise/Max runner (`claude-fable-5-2` effort:low -> fallback `claude-sonnet-5-5` effort:high)

## Anti-Patterns to Avoid
- Do **not** scrape HTML tables or SVG `<text>` nodes; call the corresponding WebMCP tool instead.
- Do **not** call removed `provideContext()` or `clearContext()`.
- Do **not** run SPARQL without `LIMIT` on large graphs ({triples} triples loaded).
- Do **not** run `leio_run_audit` in a loop — call once per milestone.
- Do **not** treat `leio_knowledge_explain` refusal as a tool failure; it is an intentional fail-closed guard against ungrounded claims.
"#,
            symbols = d.symbol_rows.len(),
            concepts = d.concepts_by_id.len(),
            triples = formal_triples,
            repo_count = self.repos.len(),
        )
    }

    fn build_llms_full_txt(&self) -> String {
        let base = self.build_llms_txt();
        let store = self.resolve(None);
        let signals = store.compute_signal_triage();
        let directives = signals
            .get("agent_directives_markdown")
            .and_then(Value::as_str)
            .unwrap_or("");
        let manifest_pretty =
            serde_json::to_string_pretty(&self.build_webmcp_manifest()).unwrap_or_default();
        format!(
            "{base}\n\n---\n\n## Live Repository Signal Triage Directives\n\n{directives}\n\n---\n\n## Complete WebMCP Manifest (`/.well-known/webmcp.json`)\n\n```json\n{manifest_pretty}\n```\n"
        )
    }
}

fn read_json_or_empty(path: &Path) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}))
}

fn load_boundary_rules(config_path: &Path) -> Vec<BoundaryRule> {
    let Ok(raw) = fs::read_to_string(config_path) else {
        return Vec::new();
    };
    let Ok(parsed) = raw.parse::<toml::Value>() else {
        return Vec::new();
    };
    let mut rules = Vec::new();
    if let Some(arr) = parsed
        .get("boundaries")
        .and_then(|b| b.get("forbid"))
        .and_then(toml::Value::as_array)
    {
        for item in arr {
            if let Some(spec) = item.as_str()
                && let Some((a, b)) = spec.split_once("->")
            {
                rules.push(BoundaryRule {
                    from: a.trim().to_string(),
                    to: b.trim().to_string(),
                    note: "from .leio-code/config.toml".to_string(),
                });
            }
        }
    }
    if let Some(arr) = parsed
        .get("ui")
        .and_then(|u| u.get("forbid_edges"))
        .and_then(toml::Value::as_array)
    {
        for item in arr {
            if let (Some(f), Some(t)) = (
                item.get("from").and_then(toml::Value::as_str),
                item.get("to").and_then(toml::Value::as_str),
            ) {
                rules.push(BoundaryRule {
                    from: f.trim().to_string(),
                    to: t.trim().to_string(),
                    note: item
                        .get("note")
                        .and_then(toml::Value::as_str)
                        .unwrap_or("config.toml")
                        .to_string(),
                });
            }
        }
    }
    rules
}

fn rule_matches(rule: &BoundaryRule, src: &str, dst: &str) -> bool {
    let m = |pat: &str, val: &str| {
        pat == "*" || pat == val || (pat.ends_with('*') && val.starts_with(&pat[..pat.len() - 1]))
    };
    m(&rule.from, src) && m(&rule.to, dst)
}

fn evaluate_boundaries(
    rules: &[BoundaryRule],
    edges: &[(String, String, usize, Vec<String>)],
) -> Value {
    let mut violations: Vec<Value> = Vec::new();
    for (src, dst, cnt, files) in edges {
        for r in rules {
            if rule_matches(r, src, dst) {
                violations.push(json!({
                    "source": src,
                    "target": dst,
                    "import_count": cnt,
                    "rule": format!("{} -> {}", r.from, r.to),
                    "note": r.note,
                    "sample_files": files.iter().take(6).cloned().collect::<Vec<_>>(),
                }));
            }
        }
    }
    let rules_json: Vec<Value> = rules
        .iter()
        .map(|r| json!({ "from": r.from, "to": r.to, "note": r.note }))
        .collect();
    json!({
        "passed": violations.is_empty(),
        "rule_count": rules.len(),
        "violation_count": violations.len(),
        "rules": rules_json,
        "violations": violations,
    })
}

fn annotate_module_graph_violations(module_graph: &mut Value, rules: &[BoundaryRule]) {
    if let Some(edges) = module_graph.get_mut("edges").and_then(Value::as_array_mut) {
        for e in edges {
            let src = e.get("source").and_then(Value::as_str).unwrap_or("");
            let dst = e.get("target").and_then(Value::as_str).unwrap_or("");
            let violated = rules.iter().any(|r| rule_matches(r, src, dst));
            if let Some(obj) = e.as_object_mut() {
                obj.insert("is_violation".to_string(), json!(violated));
            }
        }
    }
}

fn extract_facets(index_path: &Path, repo_root: &Path) -> Value {
    let raw = read_json_or_empty(index_path);
    let mut env_map: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut route_list: Vec<Value> = Vec::new();
    let mut redis_map: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut cartridge_files: BTreeMap<String, usize> = BTreeMap::new();

    if let Some(files) = raw.get("files").and_then(Value::as_array) {
        for f in files {
            let fpath = f.get("path").and_then(Value::as_str).unwrap_or("");
            if let Some(rest) = fpath.strip_prefix("cartridges/")
                && let Some(cname) = rest.split('/').next()
                && !cname.is_empty()
                && !cname.contains('.')
            {
                *cartridge_files.entry(cname.to_string()).or_insert(0) += 1;
            }
            if let Some(evs) = f.get("env_vars").and_then(Value::as_array) {
                for ev in evs {
                    if let Some(name) = ev.get("name").and_then(Value::as_str) {
                        let line = ev.get("line").and_then(Value::as_u64).unwrap_or(1);
                        let list = env_map.entry(name.to_string()).or_default();
                        if list.len() < 12 {
                            list.push(json!({ "path": fpath, "line": line }));
                        }
                    }
                }
            }
            if let Some(rks) = f.get("redis_keys").and_then(Value::as_array) {
                for rk in rks {
                    let key = rk
                        .get("key")
                        .or_else(|| rk.get("pattern"))
                        .or_else(|| rk.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !key.is_empty() {
                        let line = rk.get("line").and_then(Value::as_u64).unwrap_or(1);
                        let list = redis_map.entry(key.to_string()).or_default();
                        if list.len() < 12 {
                            list.push(json!({ "path": fpath, "line": line }));
                        }
                    }
                }
            }
            if let Some(routes) = f.get("routes").and_then(Value::as_array) {
                for rt in routes {
                    let method = rt.get("method").and_then(Value::as_str).unwrap_or("ANY");
                    let rpath = rt
                        .get("path")
                        .or_else(|| rt.get("route"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !rpath.is_empty() && route_list.len() < 200 {
                        route_list.push(json!({
                            "method": method,
                            "route": rpath,
                            "path": fpath,
                            "line": rt.get("line").and_then(Value::as_u64).unwrap_or(1),
                            "module": module_zone_of_path(fpath),
                        }));
                    }
                }
            }
        }
    }

    let mut env_rows: Vec<(usize, Value)> = env_map
        .into_iter()
        .map(|(name, occs)| {
            let n = occs.len();
            (
                n,
                json!({ "name": name, "occurrences": n, "locations": occs }),
            )
        })
        .collect();
    env_rows.sort_by_key(|b| std::cmp::Reverse(b.0));

    let mut redis_rows: Vec<(usize, Value)> = redis_map
        .into_iter()
        .map(|(key, occs)| {
            let n = occs.len();
            (
                n,
                json!({ "name": key, "occurrences": n, "locations": occs }),
            )
        })
        .collect();
    redis_rows.sort_by_key(|b| std::cmp::Reverse(b.0));

    let cart_rows: Vec<Value> = cartridge_files
        .into_iter()
        .map(|(name, files)| {
            json!({
                "name": name,
                "file_count": files,
                "root": repo_root.join("cartridges").join(&name).display().to_string(),
            })
        })
        .collect();

    let counts = json!({
        "env_vars": env_rows.len(),
        "api_routes": route_list.len(),
        "redis_keys": redis_rows.len(),
        "cartridges": cart_rows.len(),
    });
    json!({
        "counts": counts,
        "env_vars": env_rows.into_iter().take(120).map(|x| x.1).collect::<Vec<_>>(),
        "api_routes": route_list,
        "redis_keys": redis_rows.into_iter().take(120).map(|x| x.1).collect::<Vec<_>>(),
        "cartridges": cart_rows,
    })
}

fn module_zone_of_path(path: &str) -> String {
    if path.is_empty() {
        return "root".to_string();
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 1 {
        return "root".to_string();
    }
    let head = parts[0];
    if matches!(head, "crates" | "packages" | "libs" | "services") && parts.len() >= 2 {
        return parts[1].to_string();
    }
    if head == "cartridges" && parts.len() >= 2 {
        return format!("cartridges/{}", parts[1]);
    }
    head.to_string()
}

fn classify_dead_code(name: &str, path: &str) -> (&'static str, &'static str) {
    let low = path.to_lowercase();
    if name.contains("tests::")
        || low.contains("/tests/")
        || low.starts_with("tests/")
        || name.contains("test_")
    {
        return ("test", "Test suite / harness entrypoint");
    }
    if name.starts_with("lbc_wasm_") || name.starts_with("ffi_") || low.contains("/ffi/") {
        return ("ffi-export", "Extern C / FFI / WASM ABI entrypoint");
    }
    if matches!(name, "main" | "usage" | "run_cli")
        || low.ends_with("main.rs")
        || low.ends_with("__main__.py")
    {
        return ("cli-entry", "CLI / binary entrypoint");
    }
    if name.ends_with("::forward")
        || name.starts_with("do_")
        || name.starts_with("on_")
        || name.starts_with("handle_")
    {
        return ("framework-hook", "Framework / dynamic dispatch callback");
    }
    if low.starts_with("scripts/") || low.starts_with("tools/") {
        return ("script-tool", "Standalone script / tool entrypoint");
    }
    (
        "review",
        "Zero indexed callers/importers — inspect manually",
    )
}

fn discover_kbs_in_process(repo_root: &Path) -> (Vec<String>, Option<String>) {
    let registry = load_registry();
    let repo_str = repo_root.display().to_string();
    let mut matching = Vec::new();
    let mut all = Vec::new();
    for (name, sources) in &registry.bases {
        all.push(name.clone());
        if sources.iter().any(|s| s.path.starts_with(&repo_str)) {
            matching.push(name.clone());
        }
    }
    let names = if matching.is_empty() {
        all
    } else {
        matching.clone()
    };
    let slug = repo_root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let brain_slug = format!("{slug}-brain");
    let default_kb = if names.iter().any(|n| n == &slug) {
        Some(slug)
    } else if names.iter().any(|n| n == &brain_slug) {
        Some(brain_slug)
    } else {
        matching.into_iter().next()
    };
    (names, default_kb)
}

fn scan_formal_predicates(formal_nq: &Path) -> (Vec<Value>, bool) {
    let Ok(file) = fs::File::open(formal_nq) else {
        return (Vec::new(), false);
    };
    let reader = BufReader::new(file);
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut sampled = false;
    for (idx, line) in reader.lines().enumerate() {
        if idx >= 40_000 {
            sampled = true;
            break;
        }
        let Ok(line) = line else { continue };
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(3, ' ');
        let _subj = parts.next();
        if let Some(pred) = parts.next()
            && pred.starts_with('<')
            && pred.ends_with('>')
            && pred.len() > 2
        {
            *counts
                .entry(pred[1..pred.len() - 1].to_string())
                .or_insert(0) += 1;
        }
    }
    let mut pairs: Vec<(String, usize)> = counts.into_iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let out = pairs
        .into_iter()
        .take(16)
        .map(|(pred, count)| {
            let short = pred
                .rsplit('#')
                .next()
                .unwrap_or(&pred)
                .rsplit('/')
                .next()
                .unwrap_or(&pred);
            json!({ "predicate": pred, "short": short, "count": count })
        })
        .collect();
    (out, sampled)
}

fn build_indices(d: &mut StoreData) {
    let mut fam_counts: HashMap<String, usize> = HashMap::new();
    let mut children_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    let mut default_concept = String::new();

    if let Some(concepts) = d.lattice.get("concepts").and_then(Value::as_array) {
        for c in concepts {
            let Some(cid) = c.get("id").and_then(Value::as_str) else {
                continue;
            };
            d.concepts_by_id.insert(cid.to_string(), c.clone());
            let fam = c.get("family").and_then(Value::as_str).unwrap_or("other");
            *fam_counts.entry(fam.to_string()).or_insert(0) += 1;

            let p_len = c
                .get("parents")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let c_len = c
                .get("children")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if default_concept.is_empty() && p_len >= 1 && (2..=10).contains(&c_len) {
                default_concept = cid.to_string();
            }
            if let Some(parents) = c.get("parents").and_then(Value::as_array) {
                for p in parents.iter().filter_map(Value::as_str) {
                    children_by_parent
                        .entry(p.to_string())
                        .or_default()
                        .push(cid.to_string());
                }
            }
        }
        if default_concept.is_empty()
            && let Some(first) = concepts
                .first()
                .and_then(|c| c.get("id"))
                .and_then(Value::as_str)
        {
            default_concept = first.to_string();
        }
    }
    d.default_concept = default_concept;

    let mut fams: Vec<(String, usize)> = fam_counts.into_iter().collect();
    fams.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    d.fca_families = fams;

    if let Some(mems) = d.lattice.get("memberships").and_then(Value::as_object) {
        for (obj_id, info) in mems {
            if let Some(cid) = info.get("concept_id").and_then(Value::as_str) {
                let (kind, label) = match obj_id.split_once(':') {
                    Some((k, rest)) => (k.to_string(), rest.to_string()),
                    None => ("object".to_string(), obj_id.clone()),
                };
                d.members_by_concept
                    .entry(cid.to_string())
                    .or_default()
                    .push(ConceptMember {
                        object_id: obj_id.clone(),
                        kind,
                        label,
                        family: info
                            .get("family")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    });
            }
        }
        for list in d.members_by_concept.values_mut() {
            list.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.label.cmp(&b.label)));
        }
    }

    for (cid, c) in &d.concepts_by_id {
        let mut peers: BTreeSet<String> = BTreeSet::new();
        if let Some(parents) = c.get("parents").and_then(Value::as_array) {
            for p in parents.iter().filter_map(Value::as_str) {
                if let Some(sibs) = children_by_parent.get(p) {
                    for sib in sibs {
                        if sib != cid {
                            peers.insert(sib.clone());
                            if peers.len() >= 32 {
                                break;
                            }
                        }
                    }
                }
                if peers.len() >= 32 {
                    break;
                }
            }
        }
        d.peers_by_concept
            .insert(cid.clone(), peers.into_iter().collect());
    }

    let files_map = d.qc.get("files").and_then(Value::as_object);
    let file_symbols_map = d.qc.get("file_symbols").and_then(Value::as_object);
    let callers_map = d.qc.get("callers_by_symbol").and_then(Value::as_object);
    let callees_map = d.qc.get("callees_by_symbol").and_then(Value::as_object);
    let callsites_map = d.qc.get("callsites_by_symbol").and_then(Value::as_object);
    let memberships = d.lattice.get("memberships").and_then(Value::as_object);

    let mut zone_file_counts: HashMap<String, usize> = HashMap::new();
    let mut zone_symbol_counts: HashMap<String, usize> = HashMap::new();
    let mut zone_lang_counts: HashMap<String, HashMap<String, usize>> = HashMap::new();
    let mut zone_files_detail: HashMap<String, Vec<(usize, String, Value)>> = HashMap::new();

    if let Some(files) = files_map {
        for (fid, fobj) in files {
            let fpath = fobj.get("path").and_then(Value::as_str).unwrap_or("");
            let lang = fobj.get("language").and_then(Value::as_str).unwrap_or("");
            let zone = module_zone_of_path(fpath);
            *zone_file_counts.entry(zone.clone()).or_insert(0) += 1;
            if !lang.is_empty() {
                *zone_lang_counts
                    .entry(zone.clone())
                    .or_default()
                    .entry(lang.to_string())
                    .or_insert(0) += 1;
            }
            let sym_cnt = file_symbols_map
                .and_then(|m| m.get(fid))
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            d.file_symbol_counts.insert(fpath.to_string(), sym_cnt);
            let fca_id = memberships
                .and_then(|m| m.get(&format!("file:{fpath}")))
                .and_then(|v| v.get("concept_id"))
                .and_then(Value::as_str);
            zone_files_detail.entry(zone).or_default().push((
                sym_cnt,
                fpath.to_string(),
                json!({
                    "path": fpath,
                    "language": lang,
                    "symbol_count": sym_cnt,
                    "fca_concept_id": fca_id,
                }),
            ));
        }
    }
    for list in zone_files_detail.values_mut() {
        list.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    }

    if let Some(raw_syms) = d.qc.get("symbols").and_then(Value::as_object) {
        d.symbol_rows.reserve(raw_syms.len());
        for (sid, s) in raw_syms {
            let path = s.get("path").and_then(Value::as_str).unwrap_or("");
            let zone = module_zone_of_path(path);
            *zone_symbol_counts.entry(zone.clone()).or_insert(0) += 1;
            let name = s.get("name").and_then(Value::as_str).unwrap_or("");
            let qual = s.get("qual_name").and_then(Value::as_str).unwrap_or(name);
            let fan_in = callers_map
                .and_then(|m| m.get(sid))
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let fan_out = callees_map
                .and_then(|m| m.get(sid))
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let callsite_count = callsites_map
                .and_then(|m| m.get(sid))
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let fca_concept_id = memberships
                .and_then(|m| m.get(&format!("file:{path}")))
                .and_then(|v| v.get("concept_id"))
                .and_then(Value::as_str)
                .map(str::to_owned);

            let idx = d.symbol_rows.len();
            d.symbol_rows.push(SymbolRow {
                id: sid.clone(),
                name: name.to_string(),
                qual_name: qual.to_string(),
                kind: s
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("symbol")
                    .to_string(),
                path: path.to_string(),
                line: s.get("line").and_then(Value::as_u64).unwrap_or(1),
                language: s
                    .get("language")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                module: zone,
                fan_in,
                fan_out,
                callsite_count,
                fca_concept_id,
            });
            d.symbols_by_id.insert(sid.clone(), idx);
        }
    }

    let non_test: Vec<&SymbolRow> = d
        .symbol_rows
        .iter()
        .filter(|r| {
            !(r.module == "tests"
                || r.path.contains("/tests/")
                || r.name.starts_with("test_")
                || is_hotspot_noise(&r.path, &r.qual_name))
        })
        .collect();
    let mut pool: Vec<&SymbolRow> = if non_test.len() >= 12 {
        non_test
    } else {
        d.symbol_rows.iter().collect()
    };

    pool.sort_by(|a, b| {
        b.fan_in
            .cmp(&a.fan_in)
            .then_with(|| b.fan_out.cmp(&a.fan_out))
            .then_with(|| a.qual_name.cmp(&b.qual_name))
    });
    let top_in: Vec<&SymbolRow> = pool.iter().copied().take(12).collect();

    pool.sort_by(|a, b| {
        b.fan_out
            .cmp(&a.fan_out)
            .then_with(|| b.fan_in.cmp(&a.fan_in))
            .then_with(|| a.qual_name.cmp(&b.qual_name))
    });
    let top_out: Vec<&SymbolRow> = pool.iter().copied().take(12).collect();

    let mut seen_sp: BTreeSet<String> = BTreeSet::new();
    let mut spotlights: Vec<Value> = Vec::new();
    for s in top_in.iter().take(5).chain(top_out.iter().take(5)) {
        if seen_sp.insert(s.id.clone()) {
            spotlights.push(s.to_json());
        }
        if spotlights.len() >= 8 {
            break;
        }
    }
    d.top_fan_in = top_in.into_iter().map(SymbolRow::to_json).collect();
    d.top_fan_out = top_out.into_iter().map(SymbolRow::to_json).collect();
    d.spotlights = spotlights;

    // Cross-module resolved import DAG + reverse importer map
    let mut edge_counts: HashMap<(String, String), (usize, BTreeSet<String>)> = HashMap::new();
    let mut rev_sets: HashMap<String, BTreeSet<String>> = HashMap::new();
    if let (Some(files), Some(details_map)) = (
        files_map,
        d.qc.get("file_import_details").and_then(Value::as_object),
    ) {
        for (fid, details) in details_map {
            let Some(fpath) = files
                .get(fid)
                .and_then(|v| v.get("path"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let src_zone = module_zone_of_path(fpath);
            if let Some(arr) = details.as_array() {
                for item in arr {
                    if let Some(cands) = item.get("candidate_paths").and_then(Value::as_array) {
                        for cp in cands.iter().filter_map(Value::as_str) {
                            if cp != fpath {
                                rev_sets
                                    .entry(cp.to_string())
                                    .or_default()
                                    .insert(fpath.to_string());
                            }
                            let tgt_zone = module_zone_of_path(cp);
                            if tgt_zone != src_zone {
                                let e = edge_counts
                                    .entry((src_zone.clone(), tgt_zone))
                                    .or_insert_with(|| (0, BTreeSet::new()));
                                e.0 += 1;
                                e.1.insert(fpath.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    d.importers_by_path = rev_sets
        .into_iter()
        .map(|(k, v)| (k, v.into_iter().collect()))
        .collect();

    d.module_edges_raw = edge_counts
        .iter()
        .map(|((s, t), (cnt, fs))| (s.clone(), t.clone(), *cnt, fs.iter().cloned().collect()))
        .collect();

    let mut all_zones: Vec<String> = zone_file_counts.keys().cloned().collect();
    all_zones.sort_by(|a, b| {
        let wa = zone_symbol_counts.get(a).copied().unwrap_or(0)
            + zone_file_counts.get(a).copied().unwrap_or(0) * 5;
        let wb = zone_symbol_counts.get(b).copied().unwrap_or(0)
            + zone_file_counts.get(b).copied().unwrap_or(0) * 5;
        wb.cmp(&wa).then_with(|| a.cmp(b))
    });
    let total_modules = all_zones.len();
    let top_zones: Vec<String> = all_zones.into_iter().take(12).collect();
    let top_set: BTreeSet<String> = top_zones.iter().cloned().collect();

    let mut nodes: Vec<Value> = Vec::new();
    for z in &top_zones {
        let deps: Vec<String> = edge_counts
            .keys()
            .filter(|(s, t)| s == z && top_set.contains(t))
            .map(|(_, t)| t.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let rdeps: Vec<String> = edge_counts
            .keys()
            .filter(|(s, t)| t == z && top_set.contains(s))
            .map(|(s, _)| s.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let in_weight: usize = edge_counts
            .iter()
            .filter(|((s, t), _)| t == z && top_set.contains(s))
            .map(|(_, (c, _))| *c)
            .sum();
        let out_weight: usize = edge_counts
            .iter()
            .filter(|((s, t), _)| s == z && top_set.contains(t))
            .map(|(_, (c, _))| *c)
            .sum();
        let is_core =
            (in_weight > out_weight && in_weight > 0) || (deps.is_empty() && !rdeps.is_empty());
        let tier = if is_core {
            "Core / Foundation"
        } else {
            "Application / Outer"
        };
        let primary_lang = zone_lang_counts
            .get(z)
            .and_then(|m| m.iter().max_by_key(|(_, c)| *c).map(|(l, _)| l.clone()))
            .unwrap_or_else(|| "mixed".to_string());
        let files_top: Vec<Value> = zone_files_detail
            .get(z)
            .into_iter()
            .flatten()
            .take(36)
            .map(|(_, _, v)| v.clone())
            .collect();

        nodes.push(json!({
            "id": z,
            "tier": tier,
            "is_core": is_core,
            "primary_language": primary_lang,
            "file_count": zone_file_counts.get(z).copied().unwrap_or(0),
            "symbol_count": zone_symbol_counts.get(z).copied().unwrap_or(0),
            "depends_on": deps,
            "depended_by": rdeps,
            "in_imports": in_weight,
            "out_imports": out_weight,
            "files": files_top,
        }));
    }

    let mut edges_sorted: Vec<((String, String), usize)> = edge_counts
        .into_iter()
        .filter(|((s, t), _)| top_set.contains(s) && top_set.contains(t))
        .map(|(k, (c, _))| (k, c))
        .collect();
    edges_sorted.sort_by_key(|b| std::cmp::Reverse(b.1));
    let edges: Vec<Value> = edges_sorted
        .into_iter()
        .take(60)
        .map(|((s, t), cnt)| {
            let is_violation = d.boundary_rules.iter().any(|r| rule_matches(r, &s, &t));
            json!({ "source": s, "target": t, "import_count": cnt, "is_violation": is_violation })
        })
        .collect();

    d.module_graph = json!({
        "total_modules": total_modules,
        "shown_modules": nodes.len(),
        "nodes": nodes,
        "edges": edges,
    });

    // Callee adjacency list for instant multi-hop BFS
    if let Some(callees_obj) = callees_map {
        for (src_iri, arr_val) in callees_obj {
            let Some(&src_idx) = d.symbols_by_id.get(src_iri) else {
                continue;
            };
            let Some(arr) = arr_val.as_array() else {
                continue;
            };
            let mut nexts: Vec<usize> = Vec::new();
            for item in arr {
                let tid = item.as_str().or_else(|| {
                    item.as_object().and_then(|o| {
                        o.get("symbol")
                            .or_else(|| o.get("iri"))
                            .or_else(|| o.get("id"))
                            .and_then(Value::as_str)
                    })
                });
                if let Some(tid) = tid
                    && let Some(&dst_idx) = d.symbols_by_id.get(tid)
                    && dst_idx != src_idx
                {
                    nexts.push(dst_idx);
                }
            }
            if !nexts.is_empty() {
                d.callees_adj.insert(src_idx, nexts);
            }
        }
    }

    // FCA Insight Lenses
    let mut file_fanout: HashMap<String, (usize, usize)> = HashMap::new();
    for r in &d.symbol_rows {
        let e = file_fanout.entry(r.path.clone()).or_insert((0, 0));
        e.0 += r.fan_out;
        e.1 += 1;
    }
    let mut tangled_raw: Vec<(f64, Value)> = Vec::new();
    if let Some(mems) = memberships {
        for (obj_id, info) in mems {
            let Some(fpath) = obj_id.strip_prefix("file:") else {
                continue;
            };
            if fpath.contains("/tests/") || fpath.starts_with("tests/") {
                continue;
            }
            let Some(cid) = info.get("concept_id").and_then(Value::as_str) else {
                continue;
            };
            let Some(concept) = d.concepts_by_id.get(cid) else {
                continue;
            };
            let intents = concept.get("intent").and_then(Value::as_array);
            let intent_len = intents.map_or(0, Vec::len);
            let topic_count = intents
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|a| a.starts_with("topic:"))
                .count();
            let (sum_out, sym_cnt) = file_fanout.get(fpath).copied().unwrap_or((0, 0));
            if sym_cnt == 0 || intent_len < 4 {
                continue;
            }
            let score = (intent_len as f64) * ((1 + sum_out) as f64).log2();
            tangled_raw.push((
                score,
                json!({
                    "path": fpath,
                    "module": module_zone_of_path(fpath),
                    "concept_id": cid,
                    "intent_breadth": intent_len,
                    "topic_count": topic_count,
                    "symbol_count": sym_cnt,
                    "total_fan_out": sum_out,
                    "tangle_score": (score * 10.0).round() / 10.0,
                }),
            ));
        }
    }
    tangled_raw.sort_by(|a, b| b.0.total_cmp(&a.0));
    let tangled_json: Vec<Value> = tangled_raw.into_iter().take(15).map(|x| x.1).collect();

    let mut twins: Vec<Value> = Vec::new();
    let mut concepts_sorted: Vec<(&String, &Vec<ConceptMember>)> = d
        .members_by_concept
        .iter()
        .filter(|(_, ms)| ms.len() >= 2)
        .collect();
    concepts_sorted.sort_by(|a, b| {
        let ia = d
            .concepts_by_id
            .get(a.0)
            .and_then(|c| c.get("intent"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let ib = d
            .concepts_by_id
            .get(b.0)
            .and_then(|c| c.get("intent"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        ib.cmp(&ia).then_with(|| a.1.len().cmp(&b.1.len()))
    });
    for (cid, ms) in concepts_sorted {
        let file_members: Vec<&ConceptMember> = ms
            .iter()
            .filter(|m| {
                m.kind == "file" && !m.label.ends_with("Cargo.toml") && !m.label.ends_with(".json")
            })
            .collect();
        if file_members.len() < 2 {
            continue;
        }
        let mods: BTreeSet<String> = file_members
            .iter()
            .map(|m| module_zone_of_path(&m.label))
            .collect();
        if mods.len() < 2 {
            continue;
        }
        let concept = d.concepts_by_id.get(cid);
        let intent_len = concept
            .and_then(|c| c.get("intent"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let label = concept
            .and_then(|c| c.get("label"))
            .and_then(Value::as_str)
            .unwrap_or(cid);
        twins.push(json!({
            "concept_id": cid,
            "label": label,
            "intent_count": intent_len,
            "modules": mods.into_iter().collect::<Vec<_>>(),
            "files": file_members.iter().take(6).map(|m| m.label.clone()).collect::<Vec<_>>(),
        }));
        if twins.len() >= 15 {
            break;
        }
    }

    d.fca_insights = json!({
        "tangled_files": tangled_json,
        "structural_twins": twins,
    });
}

fn read_source_window(
    repo_root: &Path,
    rel_path: &str,
    center_line: usize,
    before: usize,
    after: usize,
) -> Value {
    if rel_path.is_empty() {
        return json!({ "path": "", "start_line": 1, "highlight_line": center_line, "lines": [] });
    }
    let Ok(canonical_root) = repo_root.canonicalize() else {
        return json!({ "path": rel_path, "start_line": 1, "highlight_line": center_line, "lines": [] });
    };
    let Ok(candidate) = repo_root.join(rel_path).canonicalize() else {
        return json!({ "path": rel_path, "start_line": 1, "highlight_line": center_line, "lines": [] });
    };
    if !candidate.starts_with(&canonical_root) || !candidate.is_file() {
        return json!({ "path": rel_path, "start_line": 1, "highlight_line": center_line, "lines": [] });
    }
    let Ok(content) = fs::read_to_string(&candidate) else {
        return json!({ "path": rel_path, "start_line": 1, "highlight_line": center_line, "lines": [] });
    };
    let all_lines: Vec<&str> = content.lines().collect();
    let start = center_line.saturating_sub(before).max(1);
    let end = (center_line + after).min(all_lines.len());
    let lines: Vec<Value> = if start <= end && !all_lines.is_empty() {
        (start..=end)
            .map(|n| json!({ "num": n, "text": all_lines[n - 1] }))
            .collect()
    } else {
        Vec::new()
    };
    json!({
        "path": rel_path,
        "start_line": start,
        "highlight_line": center_line,
        "total_lines": all_lines.len(),
        "lines": lines,
    })
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push(((h << 4) | l) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(pair), String::new()),
        };
        map.insert(k, v);
    }
    map
}

fn write_response_with_headers(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    extra_headers: &str,
    body: &[u8],
    head_only: bool,
) {
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Frame-Options: DENY\r\n{extra_headers}Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    if !head_only {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) {
    write_response_with_headers(stream, status, reason, content_type, "", body, false);
}

fn write_json(stream: &mut TcpStream, status: u16, value: &Value) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        405 => "Method Not Allowed",
        _ => "Internal Server Error",
    };
    let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    write_response(
        stream,
        status,
        reason,
        "application/json; charset=utf-8",
        &bytes,
    );
}

fn handle_sse(mut stream: TcpStream, store: Arc<ObservatoryStore>) {
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n";
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }
    let mut last_seq = store.fs_change_seq.load(Ordering::Relaxed);
    let hello = format!(
        "data: {}\n\n",
        json!({ "type": "connected", "slug": store.slug, "seq": last_seq })
    );
    if stream.write_all(hello.as_bytes()).is_err() || stream.flush().is_err() {
        return;
    }

    let mut ticks = 0u32;
    loop {
        thread::sleep(Duration::from_millis(800));
        ticks += 1;
        let cur = store.fs_change_seq.load(Ordering::Relaxed);
        if cur != last_seq {
            last_seq = cur;
            let path = store
                .last_fs_path
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let msg = format!(
                "data: {}\n\n",
                json!({ "type": "fs_change", "slug": store.slug, "seq": cur, "path": path })
            );
            if stream.write_all(msg.as_bytes()).is_err() || stream.flush().is_err() {
                break;
            }
        } else if ticks.is_multiple_of(20)
            && (stream.write_all(b": keepalive\n\n").is_err() || stream.flush().is_err())
        {
            break;
        }
    }
}

fn handle_connection(mut stream: TcpStream, hub: Arc<MultiRepoHub>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let target = parts[1];

    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(2_000_000);
    let mut body_bytes = vec![0u8; content_len];
    if content_len > 0 && reader.read_exact(&mut body_bytes).is_err() {
        write_json(
            &mut stream,
            400,
            &json!({ "error": "incomplete request body" }),
        );
        return;
    }
    let body_json: Map<String, Value> = if content_len > 0 {
        serde_json::from_slice::<Value>(&body_bytes)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    } else {
        Map::new()
    };

    let (path, query_str) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };
    let qs = parse_query(query_str);
    let store = hub.resolve(qs.get("repo").map(String::as_str));

    let discovery_link = "Link: </.well-known/webmcp.json>; rel=\"webmcp-manifest\", </llms.txt>; rel=\"alternate\"; type=\"text/markdown\", </llm.txt>; rel=\"alternate\"; type=\"text/markdown\", </llms-full.txt>; rel=\"alternate\"; type=\"text/markdown\"\r\n";

    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") | ("HEAD", "/") | ("HEAD", "/index.html") => {
            write_response_with_headers(
                &mut stream,
                200,
                "OK",
                "text/html; charset=utf-8",
                discovery_link,
                INDEX_HTML.as_bytes(),
                method == "HEAD",
            );
        }
        ("GET", "/styles.css") => {
            write_response(
                &mut stream,
                200,
                "OK",
                "text/css; charset=utf-8",
                STYLES_CSS.as_bytes(),
            );
        }
        ("GET", "/app.js") => {
            write_response(
                &mut stream,
                200,
                "OK",
                "application/javascript; charset=utf-8",
                APP_JS.as_bytes(),
            );
        }
        ("GET", "/hotspots.js") => {
            write_response(
                &mut stream,
                200,
                "OK",
                "application/javascript; charset=utf-8",
                include_bytes!("../assets/observatory/hotspots.js"),
            );
        }
        ("GET", "/webmcp.js") => {
            write_response(
                &mut stream,
                200,
                "OK",
                "application/javascript; charset=utf-8",
                WEBMCP_JS.as_bytes(),
            );
        }
        ("GET", "/.well-known/webmcp.json")
        | ("GET", "/.well-known/webmcp")
        | ("GET", "/.well-known/mcp.json")
        | ("GET", "/api/webmcp/manifest.json")
        | ("HEAD", "/.well-known/webmcp.json")
        | ("HEAD", "/.well-known/mcp.json") => {
            let bytes =
                serde_json::to_vec(&hub.build_webmcp_manifest()).unwrap_or_else(|_| b"{}".to_vec());
            write_response_with_headers(
                &mut stream,
                200,
                "OK",
                "application/json; charset=utf-8",
                discovery_link,
                &bytes,
                method == "HEAD",
            );
        }
        ("GET", "/llms.txt")
        | ("GET", "/llm.txt")
        | ("GET", "/.well-known/llms.txt")
        | ("GET", "/api/webmcp/guide.md")
        | ("HEAD", "/llms.txt")
        | ("HEAD", "/llm.txt") => {
            let md = hub.build_llms_txt();
            write_response_with_headers(
                &mut stream,
                200,
                "OK",
                "text/markdown; charset=utf-8",
                discovery_link,
                md.as_bytes(),
                method == "HEAD",
            );
        }
        ("GET", "/llms-full.txt") | ("HEAD", "/llms-full.txt") => {
            let md = hub.build_llms_full_txt();
            write_response_with_headers(
                &mut stream,
                200,
                "OK",
                "text/markdown; charset=utf-8",
                discovery_link,
                md.as_bytes(),
                method == "HEAD",
            );
        }
        ("GET", "/api/repos") => {
            write_json(&mut stream, 200, &hub.list_repos());
        }
        ("POST", "/api/repos/switch") => {
            let slug = body_json.get("slug").and_then(Value::as_str).unwrap_or("");
            if hub.set_active(slug) {
                write_json(
                    &mut stream,
                    200,
                    &json!({ "ok": true, "repos": hub.list_repos() }),
                );
            } else {
                write_json(
                    &mut stream,
                    404,
                    &json!({ "ok": false, "error": format!("unknown repo slug: {slug}") }),
                );
            }
        }
        ("GET", "/api/events") => {
            handle_sse(stream, store);
        }
        ("GET", "/api/health") => {
            write_json(&mut stream, 200, &store.get_health());
        }
        ("GET", "/api/overview") => {
            write_json(&mut stream, 200, &store.get_overview());
        }
        ("GET", "/api/diff-impact") => {
            write_json(&mut stream, 200, &store.compute_diff_impact());
        }
        ("GET", "/api/signals") => {
            write_json(&mut stream, 200, &store.compute_signal_triage());
        }
        ("GET", "/api/graph/path") => {
            let from_q = qs.get("from").map(String::as_str).unwrap_or("");
            let to_q = qs.get("to").map(String::as_str).unwrap_or("");
            let max_depth = qs
                .get("max_depth")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(8)
                .clamp(1, 16);
            write_json(
                &mut stream,
                200,
                &store.find_call_path(from_q, to_q, max_depth),
            );
        }
        ("GET", "/api/facets") => {
            let kind = qs.get("kind").map(String::as_str).unwrap_or("");
            let q = qs.get("q").map(String::as_str).unwrap_or("");
            write_json(&mut stream, 200, &store.get_facets(kind, q));
        }
        ("GET", "/api/boundaries") => {
            write_json(&mut stream, 200, &store.get_boundaries());
        }
        ("POST", "/api/boundaries") => {
            let mut rules = Vec::new();
            if let Some(arr) = body_json.get("rules").and_then(Value::as_array) {
                for item in arr {
                    if let (Some(f), Some(t)) = (
                        item.get("from").and_then(Value::as_str),
                        item.get("to").and_then(Value::as_str),
                    ) && !f.trim().is_empty()
                        && !t.trim().is_empty()
                    {
                        rules.push(BoundaryRule {
                            from: f.trim().to_string(),
                            to: t.trim().to_string(),
                            note: item
                                .get("note")
                                .and_then(Value::as_str)
                                .unwrap_or("interactive rule")
                                .to_string(),
                        });
                    }
                }
            }
            write_json(&mut stream, 200, &store.set_boundary_rules(rules));
        }
        ("GET", "/api/fca/insights") => {
            let limit = qs
                .get("limit")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(15)
                .clamp(1, 500);
            match store.documentation_queue(qs.contains_key("check"), limit) {
                Ok(data) => write_json(&mut stream, 200, &data),
                Err(_) => write_json(
                    &mut stream,
                    500,
                    &json!({"error":"Could not read the wiki."}),
                ),
            }
        }
        ("POST", "/api/fca/document") => {
            if !hotspots::local_editor(&stream, &headers) {
                write_json(
                    &mut stream,
                    403,
                    &json!({"error":"Saving requires the local Observatory. Copy the Markdown instead."}),
                );
            } else if qs.get("repo") != Some(&store.slug) {
                write_json(
                    &mut stream,
                    400,
                    &json!({"error":"Select a repository first."}),
                );
            } else {
                match store.document_symbol(&body_json) {
                    Ok(data) => write_json(&mut stream, 200, &data),
                    Err(e) => write_json(&mut stream, 409, &json!({"error":e.to_string()})),
                }
            }
        }
        ("GET", "/api/dead-code") => {
            let limit = qs
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(60)
                .clamp(1, 200);
            write_json(&mut stream, 200, &store.compute_dead_code(limit));
        }
        ("GET", "/api/symbols") => {
            write_json(&mut stream, 200, &store.search_symbols(&qs));
        }
        ("GET", "/api/symbol") => {
            let id = qs.get("id").map(String::as_str).unwrap_or("");
            match store.get_symbol_detail(id) {
                Some(v) => write_json(&mut stream, 200, &v),
                None => write_json(
                    &mut stream,
                    404,
                    &json!({ "error": format!("symbol not found: {id}") }),
                ),
            }
        }
        ("GET", "/api/fca/concepts") => {
            write_json(&mut stream, 200, &store.search_fca_concepts(&qs));
        }
        ("GET", "/api/fca/concept") => {
            let id = qs.get("id").map(String::as_str).unwrap_or("");
            match store.get_concept_detail(id) {
                Some(v) => write_json(&mut stream, 200, &v),
                None => write_json(
                    &mut stream,
                    404,
                    &json!({ "error": format!("concept not found: {id}") }),
                ),
            }
        }
        ("GET", "/api/kb/query") => {
            let q = qs.get("q").map(|s| s.trim()).unwrap_or("");
            let default_kb = store
                .data
                .read()
                .ok()
                .and_then(|d| d.default_kb.clone())
                .unwrap_or_default();
            let kb = qs
                .get("kb")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(&default_kb);
            let top_k = qs
                .get("top_k")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(6)
                .clamp(1, 20);
            if q.is_empty() || kb.is_empty() {
                write_json(
                    &mut stream,
                    200,
                    &json!({ "ok": true, "in_process": true, "kb": kb, "data": { "hits": [] } }),
                );
            } else {
                write_json(&mut stream, 200, &store.run_kb_in_process(kb, q, top_k));
            }
        }
        ("GET", "/api/source") => {
            let rel = qs.get("path").map(String::as_str).unwrap_or("");
            let line = qs
                .get("line")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1)
                .max(1);
            write_json(
                &mut stream,
                200,
                &read_source_window(&store.repo_root, rel, line, 10, 45),
            );
        }
        ("POST", "/api/audit/run") => {
            write_json(&mut stream, 200, &store.run_audit_and_dead_code());
        }
        ("POST", "/api/sparql") => {
            let query = body_json
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if query.is_empty() {
                write_json(
                    &mut stream,
                    400,
                    &json!({ "ok": false, "error": "empty SPARQL query" }),
                );
            } else {
                write_json(&mut stream, 200, &store.run_sparql_in_process(query));
            }
        }
        ("POST", "/api/explain") => {
            let needle = body_json
                .get("needle")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if needle.is_empty() {
                write_json(
                    &mut stream,
                    400,
                    &json!({ "ok": false, "error": "empty explain needle" }),
                );
            } else {
                write_json(&mut stream, 200, &store.run_explain_in_process(needle));
            }
        }
        ("POST", "/api/refresh") => {
            store.reload_sync();
            write_json(
                &mut stream,
                200,
                &json!({ "ok": true, "overview": store.get_overview() }),
            );
        }
        ("POST", "/api/bootstrap") => {
            let force = body_json
                .get("force")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            write_json(&mut stream, 200, &store.bootstrap_exports(force));
        }
        ("GET", "/api/claude/status") => {
            write_json(&mut stream, 200, &hub.claude.probe_status());
        }
        ("POST", "/api/claude/prompt") => {
            write_json(&mut stream, 200, &store.compose_adaptive_prompt(&body_json));
        }
        ("POST", "/api/claude/solve") => {
            write_json(
                &mut stream,
                200,
                &hub.claude.start_solve(&store, &body_json),
            );
        }
        ("GET", "/api/claude/solve/status") => {
            let job_id = qs.get("job_id").map(String::as_str).unwrap_or("");
            let since = qs
                .get("since")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            write_json(&mut stream, 200, &hub.claude.get_job_status(job_id, since));
        }
        ("POST", "/api/claude/solve/cancel") => {
            let job_id = body_json
                .get("job_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            write_json(&mut stream, 200, &hub.claude.cancel_job(job_id));
        }
        ("GET", _) => write_json(
            &mut stream,
            404,
            &json!({ "error": format!("not found: {path}") }),
        ),
        ("POST", _) => write_json(
            &mut stream,
            404,
            &json!({ "error": format!("unknown endpoint: {path}") }),
        ),
        _ => write_json(
            &mut stream,
            405,
            &json!({ "error": format!("method not allowed: {method}") }),
        ),
    }
}

fn open_url_in_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = Command::new("xdg-open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let _ = Command::new("cmd").args(["/C", "start", url]).spawn();
}

/// CLI options for `leio-code signals`.
#[derive(Debug, Clone)]
pub struct SignalsCliOptions {
    pub repo_root: PathBuf,
    pub severity: String,
    pub category: Option<String>,
    pub with_audit: bool,
    pub directives_only: bool,
    pub json: bool,
    pub fail_on: String,
}

/// Compute classified repository signals (Red Alerts, Warning Flags, Clear Instructions)
/// synchronously for CLI / CI consumption without starting the HTTP server.
pub fn run_signals_cli(opts: SignalsCliOptions) -> Result<bool> {
    let store = ObservatoryStore::new_hydrated_sync(opts.repo_root.clone());
    if opts.with_audit {
        let _ = store.run_audit_and_dead_code();
    }
    let mut payload = store.compute_signal_triage();

    let sev_filter = opts.severity.trim().to_ascii_lowercase();
    let cat_filter = opts
        .category
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());

    let filter_arr = |val: &Value, keep_sev: bool| -> Vec<Value> {
        if !keep_sev {
            return Vec::new();
        }
        val.as_array()
            .into_iter()
            .flatten()
            .filter(|item| match &cat_filter {
                Some(cf) if !cf.is_empty() => item
                    .get("category")
                    .and_then(Value::as_str)
                    .map(|c| c.eq_ignore_ascii_case(cf))
                    .unwrap_or(false),
                _ => true,
            })
            .cloned()
            .collect()
    };

    let keep_red = matches!(
        sev_filter.as_str(),
        "" | "all" | "red" | "red_alert" | "critical"
    );
    let keep_warn = matches!(
        sev_filter.as_str(),
        "" | "all" | "warn" | "warning" | "warnings"
    );
    let keep_inst = matches!(
        sev_filter.as_str(),
        "" | "all" | "inst" | "instruction" | "instructions" | "info"
    );

    let reds = filter_arr(&payload["red_alerts"], keep_red);
    let warns = filter_arr(&payload["warnings"], keep_warn);
    let insts = filter_arr(&payload["instructions"], keep_inst);

    let mut by_category: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for item in reds.iter().chain(warns.iter()).chain(insts.iter()) {
        let cat = item
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("general")
            .to_string();
        by_category.entry(cat).or_default().push(item.clone());
    }

    let status = if !reds.is_empty() {
        "RED_ALERT"
    } else if !warns.is_empty() {
        "WARNING"
    } else {
        "CLEAR"
    };

    if let Some(obj) = payload.as_object_mut() {
        obj.insert("status".to_string(), json!(status));
        obj.insert(
            "counts".to_string(),
            json!({
                "red_alerts": reds.len(),
                "warnings": warns.len(),
                "instructions": insts.len(),
            }),
        );
        obj.insert("red_alerts".to_string(), Value::Array(reds.clone()));
        obj.insert("warnings".to_string(), Value::Array(warns.clone()));
        obj.insert("instructions".to_string(), Value::Array(insts.clone()));
        obj.insert("by_category".to_string(), json!(by_category));
        obj.insert(
            "filters".to_string(),
            json!({
                "severity": sev_filter,
                "category": cat_filter,
                "with_audit": opts.with_audit,
            }),
        );
    }

    if opts.json {
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else if opts.directives_only {
        println!(
            "{}",
            payload
                .get("agent_directives_markdown")
                .and_then(Value::as_str)
                .unwrap_or("")
        );
    } else {
        let repo_name = payload
            .get("repo")
            .and_then(Value::as_str)
            .unwrap_or("repo");
        let timing = payload
            .get("timing_ms")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let use_color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
        let (c_reset, c_bold, c_dim, c_red, c_amber, c_green, c_cyan) = if use_color {
            (
                "\x1b[0m",
                "\x1b[1m",
                "\x1b[2m",
                "\x1b[1;31m",
                "\x1b[1;33m",
                "\x1b[1;32m",
                "\x1b[36m",
            )
        } else {
            ("", "", "", "", "", "", "")
        };
        let status_color = match status {
            "RED_ALERT" => c_red,
            "WARNING" => c_amber,
            _ => c_green,
        };
        println!(
            "{c_bold}LEIO Signal Triage · {repo_name}{c_reset} {status_color}[{status}]{c_reset} {c_dim}({} red alert(s), {} warning(s), {} instruction(s) · {timing:.1} ms){c_reset}",
            reds.len(),
            warns.len(),
            insts.len()
        );
        let print_group = |heading: &str, color: &str, items: &[Value]| {
            if items.is_empty() {
                return;
            }
            println!("\n{color}{heading} ({}){c_reset}", items.len());
            for (idx, item) in items.iter().enumerate() {
                let cat = item
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or("general");
                let title = item.get("title").and_then(Value::as_str).unwrap_or("");
                let ev = item.get("evidence").and_then(Value::as_str).unwrap_or("");
                let dir = item
                    .get("agent_instruction")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                println!(
                    "  {c_bold}{}. {c_cyan}[{cat}]{c_reset} {c_bold}{title}{c_reset}",
                    idx + 1
                );
                if !ev.is_empty() {
                    println!("     {c_dim}Evidence:  {ev}{c_reset}");
                }
                if !dir.is_empty() {
                    println!("     Directive: {dir}");
                }
            }
        };
        print_group("RED ALERTS (STOP / BLOCK)", c_red, &reds);
        print_group("WARNING FLAGS (VERIFY BEFORE SHIPPING)", c_amber, &warns);
        print_group("CLEAR INSTRUCTIONS (ORDERED NEXT STEPS)", c_green, &insts);
        if reds.is_empty() && warns.is_empty() && insts.is_empty() {
            println!("\nNo signals matched the active filter.");
        }
    }

    let fail_mode = opts.fail_on.trim().to_ascii_lowercase();
    let should_fail = match fail_mode.as_str() {
        "red" | "red_alert" | "critical" => !reds.is_empty(),
        "warn" | "warning" | "warnings" => !reds.is_empty() || !warns.is_empty(),
        _ => false,
    };
    Ok(should_fail)
}

/// Start the embedded LEIO Code Observatory HTTP/1.1 + WebMCP server.
pub fn run_ui_server(opts: UiOptions) -> Result<()> {
    let bind_addr = format!("{}:{}", opts.host, opts.port);
    let listener = TcpListener::bind(&bind_addr)
        .with_context(|| format!("failed to bind LEIO Code Observatory on {bind_addr}"))?;
    let actual_port = listener.local_addr()?.port();
    let url = format!("http://{}:{actual_port}", opts.host);

    let hub = MultiRepoHub::new(opts.repo_root.clone(), opts.extra_repos.clone());
    println!(
        "LEIO Code Observatory (WebMCP · {} repo{}) listening on {url} (primary={})",
        hub.repos.len(),
        if hub.repos.len() == 1 { "" } else { "s" },
        opts.repo_root.display()
    );
    if opts.open_browser {
        open_url_in_browser(&url);
    }

    for incoming in listener.incoming() {
        let Ok(stream) = incoming else { continue };
        let hub_ref = Arc::clone(&hub);
        thread::spawn(move || {
            handle_connection(stream, hub_ref);
        });
    }
    Ok(())
}

fn is_hotspot_noise(path: &str, qual_name: &str) -> bool {
    let low_path = path.to_ascii_lowercase();
    if low_path.starts_with("evidence/")
        || low_path.contains("/evidence/")
        || low_path.starts_with("vendor/")
        || low_path.contains("/vendor/")
        || low_path.starts_with("fixtures/")
        || low_path.contains("/fixtures/")
        || low_path.contains("node_modules/")
    {
        return true;
    }
    let bare = qual_name
        .rsplit("::")
        .next()
        .unwrap_or(qual_name)
        .rsplit('.')
        .next()
        .unwrap_or(qual_name);
    matches!(
        bare,
        "str"
            | "bool"
            | "int"
            | "float"
            | "list"
            | "dict"
            | "set"
            | "len"
            | "get"
            | "pop"
            | "push"
            | "collect"
            | "now"
            | "loads"
            | "dumps"
            | "items"
            | "keys"
            | "values"
            | "update"
            | "append"
            | "extend"
            | "format"
            | "join"
            | "split"
            | "strip"
            | "replace"
            | "lower"
            | "upper"
            | "read"
            | "write"
            | "open"
            | "close"
            | "entry"
            | "new"
            | "default"
            | "clone"
            | "from"
            | "into"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_zone_detects_crates_cartridges_and_top_level() {
        assert_eq!(
            module_zone_of_path("crates/lbc-vm/src/machine.rs"),
            "lbc-vm"
        );
        assert_eq!(
            module_zone_of_path("cartridges/atlas/manifest.json"),
            "cartridges/atlas"
        );
        assert_eq!(module_zone_of_path("app/atlas_brain/leio_bridge.py"), "app");
        assert_eq!(module_zone_of_path("README.md"), "root");
    }

    #[test]
    fn boundary_rules_match_exact_and_wildcards() {
        let rules = vec![
            BoundaryRule {
                from: "lbc-kernel".into(),
                to: "lbc-profile".into(),
                note: "tcb".into(),
            },
            BoundaryRule {
                from: "lbc-*".into(),
                to: "scripts".into(),
                note: "no scripts".into(),
            },
        ];
        let edges = vec![
            ("lbc-kernel".into(), "lbc-vm".into(), 5, vec!["a.rs".into()]),
            (
                "lbc-kernel".into(),
                "lbc-profile".into(),
                2,
                vec!["b.rs".into()],
            ),
            ("lbc-isa".into(), "scripts".into(), 1, vec!["c.rs".into()]),
        ];
        let eval = evaluate_boundaries(&rules, &edges);
        assert_eq!(eval["passed"], false);
        assert_eq!(eval["violation_count"], 2);
    }

    #[test]
    fn percent_decode_and_query_parsing_handle_encoded_uris() {
        let qs = parse_query("id=fca%3Atopic-machine%3A181&q=hello+world&limit=25");
        assert_eq!(
            qs.get("id").map(String::as_str),
            Some("fca:topic-machine:181")
        );
        assert_eq!(qs.get("q").map(String::as_str), Some("hello world"));
        assert_eq!(qs.get("limit").map(String::as_str), Some("25"));
    }

    #[test]
    fn dead_code_classifier_separates_entrypoints_from_review() {
        assert_eq!(
            classify_dead_code("tests::foo", "crates/x/src/lib.rs").0,
            "test"
        );
        assert_eq!(
            classify_dead_code("lbc_wasm_verify", "crates/lbc-ffi/src/lib.rs").0,
            "ffi-export"
        );
        assert_eq!(
            classify_dead_code("helper_unused", "crates/x/src/core.rs").0,
            "review"
        );
    }

    #[test]
    fn hotspot_noise_filter_excludes_archives_and_builtins() {
        assert!(is_hotspot_noise(
            "evidence/central-2026/update.mjs",
            "update"
        ));
        assert!(is_hotspot_noise(
            "vendor/parsers-rs/src/lib.rs",
            "parse_fast"
        ));
        assert!(is_hotspot_noise("crates/core/src/task.rs", "collect"));
        assert!(!is_hotspot_noise(
            "app/atlas_brain/receipts.py",
            "ReceiptStore"
        ));
        assert!(!is_hotspot_noise(
            "crates/lbc-isa/src/arena.rs",
            "expr_kind"
        ));
    }
}

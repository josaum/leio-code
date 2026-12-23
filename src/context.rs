//! Context bundles rank repo artifacts for agent coding tasks.
//!
//! Human-facing reference: `leio-code/docs/CONTEXT_BUNDLE.md`.
//!
//! Ranking blends **hybrid sparse signals** aligned with repo-scale agent practice (SWE-bench–style
//! localization, hybrid lexical + structural cues, intent-conditioned routing):
//! - Lexical overlap on paths, symbols, env vars, and Redis keys with **smoothed IDF-style**
//!   weighting so rare discriminating terms outweigh ubiquitous path fragments.
//! - **Intent-conditioned path boosts** (tests/spec, deploy/CI, frontend, security-sensitive paths)
//!   when the task vocabulary matches—mirroring heuristic routing used in strong issue-localizers.
//! - **Identifier needles** (PascalCase / `SCREAMING_SNAKE`) extracted from the raw task for
//!   case-sensitive hits on paths and symbols—high precision for concrete edits.
//! - **Path-segment boost** when a task term equals a directory or file stem (one extension strip).
//! - **Reciprocal Rank Fusion (RRF)** across path / symbol / config layers (hybrid retrieval fusion).
//! - Optional **graph proximity** uses a current export to mark import and call neighbors
//!   of top seeds. Only diff mode can refresh the graph. Proximity never changes a score.
//! - For descriptive queries, matching multiple terms in a bounded source prefix can
//!   promote an already-ranked file. Explicit references and scoped tasks take precedence.
//! - A local LeJEPA encoder and term postings rerank general context. Scoped and diff
//!   requests use the encoder only within exact score ties.
//! - Ties break on **graph proximity**, then **newer `modified_unix_ms`**, then path order.

mod companions;
mod encoder;
mod graph;
mod layout;
mod olaya;
mod plan;
mod platonic;
mod source;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Instant;

use rayon::prelude::*;
use regex::Regex;
use serde_json::{Value, json};

use self::graph::ContextGraph;
pub use self::platonic::ContextCodec;
use crate::capabilities::capabilities_with_doctors;
use crate::doctors::utils::query_id;
use crate::model::{
    DeployTargetRecord, EvidenceItem, FileRecord, QueryEnvelope, RedisKeyOccurrence, RepoIndex,
    SymbolOccurrence,
};
use crate::query::qualified_symbol_key;

/// Default file budget for a context request. Larger budgets can accommodate optional verification.
pub const DEFAULT_FILE_LIMIT: usize = 8;

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "code", "do", "does", "for", "from",
    "go", "how", "i", "in", "into", "is", "it", "make", "of", "on", "or", "our", "the", "this",
    "to", "tool", "use", "we", "what", "when", "where", "with",
];

const AGENT_INSTRUCTION_FILENAMES: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "GEMINI.md",
    ".cursorrules",
    "codex.md",
];
const MEMORY_BANK_DIRS: &[&str] = &[
    ".leio-code/memory",
    ".leio-code/memories",
    ".codex/memory",
    "memory-bank",
    "docs/memory",
];
const MEMORY_BANK_FILES: &[&str] = &[
    ".leio-code/memory.md",
    ".codex/memory.md",
    "docs/agent-memory.md",
    "docs/agent-session-summary.md",
    "AGENT_MEMORY.md",
    "MEMORY.md",
];
const MAX_DISCOVERY_DOC_BYTES: u64 = 512 * 1024;

#[derive(Debug, Clone, Copy)]
struct IntentHints {
    wants_tests: bool,
    wants_benchmarks: bool,
    wants_deploy: bool,
    wants_frontend: bool,
    wants_security: bool,
}

#[derive(Debug, Clone, Copy)]
struct LayeredScore {
    path: i64,
    symbol: i64,
    config: i64,
}

#[derive(Debug, Clone)]
struct ScoredFile {
    path: String,
    language: String,
    score: i64,
    explicit_match: ExplicitMatch,
    /// Indexer mtime (ms); used only for tie-breaking when scores match.
    modified_unix_ms: i128,
    /// Code-graph proximity to the top seeds: 3 import+call, 2 import, 1 call, 0 none.
    /// Breaks ties ahead of mtime. Never folded into `score` — proximity is indirect
    /// evidence and must not outrank a file the direct channels scored higher.
    graph_proximity: u8,
    reasons: BTreeSet<String>,
    symbols: Vec<Value>,
    env_vars: Vec<Value>,
    redis_keys: Vec<Value>,
}

impl ScoredFile {
    fn rank_order(&self, other: &Self) -> std::cmp::Ordering {
        other
            .score
            .cmp(&self.score)
            .then_with(|| other.graph_proximity.cmp(&self.graph_proximity))
            .then_with(|| other.modified_unix_ms.cmp(&self.modified_unix_ms))
            .then_with(|| self.path.cmp(&other.path))
    }
}

#[derive(Debug, Clone)]
struct ScoredEntity {
    score: i64,
    value: Value,
    evidence: EvidenceItem,
}

struct ContextZoneInputs<'a> {
    agent_instructions: &'a [Value],
    memory_banks: &'a [Value],
    files: &'a [ScoredFile],
    symbols: &'a [ScoredEntity],
    env_vars: &'a [ScoredEntity],
    redis_keys: &'a [ScoredEntity],
    deploy_targets: &'a [ScoredEntity],
    graph_queries: &'a [Value],
    tests_to_run: &'a [Value],
    doctor_suggestions: &'a [Value],
    verification_anchors: &'a [Value],
    risk_notes: &'a [String],
}

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
enum ExplicitMatch {
    #[default]
    None,
    Definition,
    Path,
}

#[derive(Default)]
struct ExplicitReferences {
    paths: HashMap<String, Vec<std::ops::Range<usize>>>,
    names: HashSet<String>,
    qualified_names: HashSet<String>,
    literal_tokens: HashSet<String>,
}

impl ExplicitReferences {
    fn from_task(task: &str) -> Self {
        static REFERENCES: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"`([^`\n]+)`|[\w./\\:-]+").expect("valid reference regex")
        });
        let mut refs = Self::default();
        for captures in REFERENCES.captures_iter(task) {
            let matched = captures.get(0).unwrap();
            let quoted = captures.get(1);
            let token = quoted.unwrap_or(matched).as_str();
            let token = token.trim_end_matches(['.', ':']);
            if token.is_empty() {
                continue;
            }
            refs.literal_tokens.insert(token.to_owned());
            if token.contains(['/', '\\', '.']) || quoted.is_some() {
                let token = token
                    .rsplit_once(':')
                    .filter(|(_, line)| {
                        !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit())
                    })
                    .map_or(token, |(path, _)| path);
                let path = token.replace('\\', "/");
                refs.paths
                    .entry(path.strip_prefix("./").unwrap_or(&path).to_owned())
                    .or_default()
                    .push(matched.range());
            }
            if quoted.is_some()
                || task[matched.end()..].starts_with("()")
                || token.contains('_')
                || token.contains("::")
                || token.contains('.')
                || token.bytes().skip(1).any(|ch| ch.is_ascii_uppercase())
                    && token.bytes().any(|ch| ch.is_ascii_lowercase())
            {
                // An explicit call such as parse() can be an all-lowercase
                // name. Backticks include the parentheses in the capture.
                let token = token.strip_suffix("()").unwrap_or(token);
                if token.is_empty() {
                    continue;
                }
                refs.names.insert(token.to_owned());
                if let Some(qualified) = qualified_symbol_key(token) {
                    refs.qualified_names.insert(qualified.into_owned());
                }
            }
        }
        refs
    }

    /// Exact files are retained by identity. Use the remaining words for
    /// other candidates, so the named directory and suffix are not counted twice.
    fn description_without_files(&self, task: &str, index: &RepoIndex) -> Option<String> {
        if self.paths.is_empty() {
            return None;
        }
        let mut spans: Vec<_> = index
            .files
            .iter()
            .filter_map(|f| self.paths.get(&f.path))
            .flatten()
            .collect();
        if spans.is_empty() {
            return None;
        }
        spans.sort_by_key(|span| span.start);
        spans.dedup();
        static FILE_DIRECTIVE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)(?:^|[.!?]\s+)(?:update|edit|modify|change)\s+$")
                .expect("valid file directive")
        });
        let mut description = String::with_capacity(task.len());
        let mut start = 0;
        for span in spans {
            let before = &task[start..span.start];
            let remainder = task[span.end..].trim();
            if remainder.trim_matches(['.', '!', '?']).is_empty()
                && let Some(directive) = FILE_DIRECTIVE.find(before)
            {
                description.push_str(&before[..directive.start()]);
                return Some(description);
            }
            description.push_str(before);
            description.push(' ');
            start = span.end;
        }
        description.push_str(&task[start..]);
        Some(description)
    }

    fn names_symbol(&self, symbol: &SymbolOccurrence) -> bool {
        !self.names.is_empty()
            && (self.names.contains(&symbol.name)
                || symbol.qual_name.as_ref().is_some_and(|name| {
                    self.names.contains(name)
                        || (!self.qualified_names.is_empty()
                            && qualified_symbol_key(name)
                                .is_some_and(|key| self.qualified_names.contains(key.as_ref())))
                }))
    }
}

/// A commit scope is a component hint. A path written as a directory is a
/// stronger hint. Neither overrides a named file or definition.
/// Return whether a scope matched so source evidence is counted only once.
fn apply_component_hints(
    files: &mut [ScoredFile],
    root: &Path,
    task: &str,
    references: &ExplicitReferences,
) -> bool {
    static SCOPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ix)(?:^[a-z][a-z0-9_-]*\(([a-z0-9_./-]+)\)!?:\s|\bin\s+(?:the\s+)?([a-z0-9_./-]+)\s+(?:module|component|package|directory)\b)").expect("valid component scope")
    });
    let captures = SCOPE.captures(task);
    let scope = captures
        .as_ref()
        .and_then(|c| c.get(1).or_else(|| c.get(2)))
        .map(|m| m.as_str());
    if scope.is_none() && references.paths.is_empty() {
        return false;
    }
    let mut scoped = Vec::new();
    let best = files.first().map_or(0, |f| f.score);
    for (i, file) in files.iter_mut().enumerate() {
        let path = Path::new(&file.path);
        let parent = path.parent().unwrap_or(Path::new(""));
        let directory = references
            .paths
            .keys()
            .any(|hint| !hint.is_empty() && parent.starts_with(hint));
        let component = scope.is_some_and(|scope| {
            parent.starts_with(scope)
                || parent.iter().any(|seg| seg == scope)
                || path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| {
                        stem.strip_prefix(scope).is_some_and(|suffix| {
                            suffix.is_empty() || suffix.starts_with(['_', '-'])
                        })
                    })
        });
        if directory || component {
            scoped.push(i);
            let (bonus, reason) = if directory {
                (best, "file under repository directory named in task")
            } else {
                (best / 2, "file matches the component named in task")
            };
            file.score += bonus;
            file.reasons.insert(reason.into());
        }
    }
    if scoped.is_empty() {
        return false;
    }
    if let Some(captures) = captures {
        let marker = captures.get(0).unwrap();
        let description = format!("{} {}", &task[..marker.start()], &task[marker.end()..]);
        let terms: HashSet<_> = task_tokens(&description)
            .into_iter()
            .filter(|term| term.len() >= 3 && term.bytes().any(|b| b.is_ascii_alphabetic()))
            .collect();
        if terms.len() >= 2
            && let Ok(root) = root.canonicalize()
        {
            // Rerank only scoped candidates. Source-only terms distinguish modules
            // whose names overlap, without a repository-wide text scan.
            for &i in scoped.iter().take(32) {
                let hits = scoped_source_hits(&root, &files[i].path, &terms);
                if hits >= 2 {
                    files[i].score += best * hits as i64 / terms.len() as i64;
                    files[i].reasons.insert(format!(
                        "{hits}/{} description terms in scoped source prefix",
                        terms.len()
                    ));
                }
            }
        }
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.score));
    true
}

fn scoped_source_hits(root: &Path, path: &str, terms: &HashSet<String>) -> usize {
    let Some(bytes) = source::prefix(root, Path::new(path), 96 * 1024) else {
        return 0;
    };
    normalize_token_boundaries(&String::from_utf8_lossy(&bytes))
        .split_ascii_whitespace()
        .filter(|term| terms.contains(*term))
        .collect::<HashSet<_>>()
        .len()
}

/// Repeated co-changes with named files receive a bounded share of the
/// working set. Evidence can include tracked docs outside the code index.
fn add_named_co_edits(
    files: &mut Vec<ScoredFile>,
    index: &RepoIndex,
    root: &Path,
    playbook: &crate::playbook::Playbook,
    seeds: &[String],
    limit: usize,
) -> usize {
    let Ok(root) = root.canonicalize() else {
        return 0;
    };
    let mut candidates = HashMap::new();
    for seed in seeds {
        if let Some(partners) = playbook.co_edits.get(seed) {
            for (path, &count) in partners {
                if count < 2 || seeds.contains(path) {
                    continue;
                }
                let entry = candidates.entry(path).or_insert((0u32, seed));
                if count > entry.0 {
                    *entry = (count, seed);
                }
            }
        }
    }
    let scores: HashMap<_, _> = files.iter().map(|f| (f.path.as_str(), f.score)).collect();
    let mut candidates: Vec<_> = candidates
        .into_iter()
        .map(|(path, (count, seed))| {
            (
                path,
                count,
                seed,
                scores.get(path.as_str()).copied().unwrap_or(0),
            )
        })
        .collect();
    candidates.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| a.0.cmp(b.0))
    });
    let floor = files.iter().map(|f| f.score).max().unwrap_or(0) + 1;
    let mut added = 0;
    for (path, count, seed, score) in candidates {
        if added == (limit / 2).min(3) {
            break;
        }
        if companions::live_file(&root, Path::new(path)).is_none() {
            continue;
        }
        upsert_scored_file(
            files,
            index,
            path,
            floor - score + (3 - added) as i64,
            &format!("co-edited with named file `{seed}` in {count} focused commits"),
        );
        added += 1;
    }
    added
}

fn apply_local_node_hits(
    files: &mut [ScoredFile],
    result: &crate::local_nodes::DetailedSearchResult,
) {
    for file in files {
        let mut matching_hits = result.hits.iter().filter(|hit| hit.path == file.path);
        let Some(first) = matching_hits.next() else {
            continue;
        };
        file.score += 40;
        file.reasons.insert("local Arrow node/FCA hit".to_string());
        if first.cosine.is_some() || matching_hits.any(|hit| hit.cosine.is_some()) {
            file.reasons
                .insert("BGE-M3 semantic cosine hit".to_string());
        }
    }
}

pub fn build_context_bundle(
    index: &RepoIndex,
    root: &Path,
    task: &str,
    limit: usize,
    full: bool,
) -> QueryEnvelope {
    build_context_bundle_with_options(index, root, task, limit, full, false)
}

/// Discover modified, staged, or untracked repo-relative file paths from `git status --porcelain`.
pub fn discover_working_tree_changed_files(root: &Path) -> Vec<String> {
    let Ok(out) = std::process::Command::new("git")
        .args(["status", "--porcelain=v1", "-z", "-uall"])
        .current_dir(root)
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let mut paths = Vec::new();
    let mut records = out.stdout.split(|&byte| byte == 0);
    while let Some(record) = records.next() {
        if record.len() < 4 {
            continue;
        }
        // In -z format the destination comes first, followed by a separate source field.
        if record[..2].iter().any(|byte| matches!(byte, b'R' | b'C')) {
            records.next();
        }
        let target = String::from_utf8_lossy(&record[3..]).into_owned();
        if !target.is_empty() && !target.starts_with(".leio-code/") && seen.insert(target.clone()) {
            paths.push(target);
        }
    }
    paths
}

fn upsert_scored_file(
    files: &mut Vec<ScoredFile>,
    index: &RepoIndex,
    path: &str,
    delta: i64,
    reason: &str,
) {
    if let Some(existing) = files.iter_mut().find(|f| f.path == path) {
        existing.score += delta;
        existing.reasons.insert(reason.to_string());
        return;
    }
    if let Some(record) = index.files.iter().find(|f| f.path == path) {
        let mut reasons = BTreeSet::new();
        reasons.insert(reason.to_string());
        files.push(ScoredFile {
            path: record.path.clone(),
            language: record.language.as_str().to_string(),
            score: delta,
            explicit_match: ExplicitMatch::None,
            modified_unix_ms: record.modified_unix_ms,
            graph_proximity: 2,
            reasons,
            symbols: record
                .symbols
                .iter()
                .take(8)
                .map(|s| {
                    json!({
                        "name": s.name,
                        "kind": s.kind.as_str(),
                        "line": s.line,
                    })
                })
                .collect(),
            env_vars: record
                .env_vars
                .iter()
                .take(5)
                .map(|e| json!({ "name": e.name, "line": e.line }))
                .collect(),
            redis_keys: record
                .redis_keys
                .iter()
                .take(5)
                .map(|r| json!({ "key": r.key, "line": r.line }))
                .collect(),
        });
    } else {
        let mut reasons = BTreeSet::new();
        reasons.insert(reason.to_string());
        files.push(ScoredFile {
            path: path.to_string(),
            language: "manifest".to_string(),
            score: delta,
            explicit_match: ExplicitMatch::None,
            modified_unix_ms: 0,
            graph_proximity: 1,
            reasons,
            symbols: Vec::new(),
            env_vars: Vec::new(),
            redis_keys: Vec::new(),
        });
    }
}

pub fn build_context_bundle_with_options(
    index: &RepoIndex,
    root: &Path,
    task: &str,
    limit: usize,
    full: bool,
    diff: bool,
) -> QueryEnvelope {
    build_context_bundle_with_codec(
        index,
        root,
        task,
        limit,
        full,
        diff,
        ContextCodec::from_env(),
    )
}

/// Rank a single request with an explicit codec, without changing process state.
pub fn build_context_bundle_with_codec(
    index: &RepoIndex,
    root: &Path,
    task: &str,
    limit: usize,
    full: bool,
    diff: bool,
    codec: ContextCodec,
) -> QueryEnvelope {
    context_for(
        index,
        root,
        task,
        ContextSettings {
            limit,
            full,
            diff,
            codec,
            read_budget: None,
            test_slots: None,
        },
    )
}

/// Reading is opt-in. A byte budget never changes the ordinary ranked list.
pub struct ContextSettings {
    pub limit: usize,
    pub full: bool,
    pub diff: bool,
    pub codec: ContextCodec,
    pub read_budget: Option<u32>,
    pub test_slots: Option<u8>,
}

pub fn context_for(
    index: &RepoIndex,
    root: &Path,
    task: &str,
    settings: ContextSettings,
) -> QueryEnvelope {
    let ContextSettings {
        limit,
        full,
        diff,
        codec,
        read_budget,
        test_slots,
    } = settings;
    let started = Instant::now();
    let limit = limit.clamp(1, 40);
    let changed_files = if diff {
        discover_working_tree_changed_files(root)
    } else {
        Vec::new()
    };
    let requested_task = task;
    let effective_task_owned: String;
    let task: &str = if task.trim().is_empty() && diff {
        if changed_files.is_empty() {
            "working-tree diff"
        } else {
            effective_task_owned = changed_files.join(" ");
            &effective_task_owned
        }
    } else {
        task
    };
    let mut task_tokens = task_tokens(task);
    if diff {
        for changed in &changed_files {
            for tok in crate::context::task_tokens(changed) {
                if !task_tokens.contains(&tok) {
                    task_tokens.push(tok);
                }
            }
        }
    }
    let doctor_catalog = crate::doctors::doctor_catalog_for_root(root);
    let capabilities = capabilities_with_doctors(
        &index.workspace_facets(),
        root,
        doctor_catalog
            .iter()
            .map(|(name, _)| name.clone())
            .collect(),
    );
    let mut warnings = Vec::new();

    if task_tokens.is_empty() && !diff {
        warnings.push("context task did not contain enough searchable terms".to_string());
    }

    let task_lc = task.to_ascii_lowercase();
    let ablation = active_context_ablation();
    let idf = sparse_token_idf(index, &task_tokens, ablation);
    let intents = classify_intents(&task_lc, &task_tokens);
    let identifier_needles = extract_identifier_needles(task);

    let references = if ablation.uses_role_priors() {
        ExplicitReferences::from_task(requested_task)
    } else {
        ExplicitReferences::default()
    };
    let graph_cache = if matches!(
        ablation,
        ContextAblation::PathOnly | ContextAblation::AstSymbolOnly
    ) {
        None
    } else {
        ContextGraph::load(index, root, diff)
    };
    let description = if diff {
        None
    } else {
        references.description_without_files(task, index)
    };
    let residual = description
        .as_deref()
        .map(|text| (text, crate::context::task_tokens(text)))
        .filter(|(_, terms)| !terms.is_empty());
    let (rank_text, rank_terms) = residual
        .as_ref()
        .map_or((task, &task_tokens), |(text, terms)| (*text, terms));
    let rank_intents = if residual.is_some() {
        classify_intents(&rank_text.to_ascii_lowercase(), rank_terms)
    } else {
        intents
    };
    let rank_needles = residual
        .as_ref()
        .map(|_| extract_identifier_needles(rank_text));
    let trace_enabled = std::env::var("LEIO_CONTEXT_TRACE").as_deref() == Ok("1");
    let mut files = rank_files(
        index,
        rank_terms,
        rank_text,
        limit,
        &idf,
        rank_intents,
        rank_needles.as_ref().unwrap_or(&identifier_needles),
        &references,
        graph_cache.as_ref(),
        ablation,
    );
    let use_encoder = ablation.uses_role_priors() && codec.uses_encoder();
    let mut constrained = diff;
    let mut codec_bonuses = 0;
    if ablation.uses_role_priors() {
        let scoped = apply_component_hints(&mut files, root, requested_task, &references);
        constrained |= scoped;
        if !constrained {
            codec_bonuses = platonic::rerank(&mut files, index, rank_text, codec);
            source::rerank(&mut files, root, rank_terms, &references, ablation);
        }
    }
    let initial_ranks = trace_enabled.then(|| {
        files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.clone(), i + 1))
            .collect::<HashMap<_, _>>()
    });
    let mut impacted_dependents: Vec<String> = Vec::new();
    if diff {
        for changed in &changed_files {
            upsert_scored_file(
                &mut files,
                index,
                changed,
                180,
                "modified in git working tree (--diff)",
            );
            if let Some(ref cache) = graph_cache
                && let Some(importers) = cache.importers_by_target_path.get(changed)
            {
                for imp in importers.iter().take(8) {
                    if !changed_files.contains(&imp.path) {
                        if !impacted_dependents.contains(&imp.path) {
                            impacted_dependents.push(imp.path.clone());
                        }
                        upsert_scored_file(
                            &mut files,
                            index,
                            &imp.path,
                            95,
                            "1-hop importer of modified file (--diff)",
                        );
                    }
                }
            }
        }
    }
    let local_node_semantic_source = if !matches!(
        ablation,
        ContextAblation::PathOnly | ContextAblation::AstSymbolOnly
    ) && crate::local_nodes::available(root)
    {
        crate::local_nodes::search_hits_detailed(root, task, limit.saturating_mul(3))
            .ok()
            .map(|result| {
                let semantic_source = result.semantic_source.as_str();
                if !result.hits.is_empty() {
                    apply_local_node_hits(&mut files, &result);
                    files.sort_by(ScoredFile::rank_order);
                }
                semantic_source
            })
    } else {
        None
    };
    let playbook = if matches!(
        ablation,
        ContextAblation::PathOnly
            | ContextAblation::AstSymbolOnly
            | ContextAblation::NaiveRrf
            | ContextAblation::NoPlaybook
    ) {
        None
    } else {
        crate::playbook::load_or_auto_sync(root)
    };
    let named_paths: Vec<_> = files
        .iter()
        .filter(|f| f.explicit_match == ExplicitMatch::Path)
        .map(|f| f.path.clone())
        .collect();
    let targeted_slots_full = residual.is_some()
        && !named_paths.is_empty()
        && companions::add_task_companions(
            &mut files,
            index,
            root,
            rank_text,
            &named_paths,
            limit,
            playbook.is_some(),
        );
    let before_playbook =
        trace_enabled.then(|| files.iter().map(|f| f.path.clone()).collect::<HashSet<_>>());
    let mut playbook_boost_count = 0usize;
    let mut missing_co_edits: Vec<Value> = Vec::new();
    if let Some(ref pb) = playbook {
        let seed_paths: Vec<String> = if diff && !changed_files.is_empty() {
            changed_files.clone()
        } else if !named_paths.is_empty() {
            named_paths.clone()
        } else {
            files.iter().take(3).map(|f| f.path.clone()).collect()
        };
        if diff {
            for changed in &changed_files {
                if let Some(partners) = pb.co_edits.get(changed) {
                    let mut pairs: Vec<(&String, &u32)> = partners.iter().collect();
                    pairs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
                    for (partner, count) in pairs.into_iter().take(3) {
                        if *count >= 2 && !changed_files.contains(partner) {
                            missing_co_edits.push(json!({
                                "changed_file": changed,
                                "partner_file": partner,
                                "co_edit_count": *count,
                            }));
                            upsert_scored_file(
                                &mut files,
                                index,
                                partner,
                                70,
                                &format!("co-edit partner of dirty file `{changed}` ({count}x)"),
                            );
                        }
                    }
                }
            }
        }
        let mut boosted = diff;
        let top_seed_snapshot = if !diff && named_paths.is_empty() {
            files.first().map(|f| (f.path.clone(), f.score))
        } else {
            None
        };
        if let Some(ref top_seed) = top_seed_snapshot
            && let Some(partners) = pb.co_edits.get(&top_seed.0)
        {
            let mut pairs: Vec<(&String, &u32)> = partners
                .iter()
                .filter(|(p, c)| **c >= 4 && !is_test_like_file_path(p))
                .collect();
            pairs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            for (partner, count) in pairs.into_iter().take(2) {
                let partner_delta = (top_seed.1 * 3 / 4).max(i64::from((*count).min(8)) * 260);
                upsert_scored_file(
                    &mut files,
                    index,
                    partner,
                    partner_delta.min((top_seed.1 - 1).max(1)),
                    &format!("playbook co-edit with `{}` ({count}x)", top_seed.0),
                );
                playbook_boost_count += 1;
                boosted = true;
            }
        }
        for file in &mut files {
            let (delta, reason) = crate::playbook::file_playbook_boost(pb, &file.path, &seed_paths);
            if delta != 0 {
                file.score += delta;
                if let Some(r) = reason {
                    file.reasons.insert(r);
                }
                playbook_boost_count += 1;
                boosted = true;
            }
        }
        if let Some((ref top_path, top_score)) = top_seed_snapshot {
            let current_top_score = files
                .iter()
                .find(|f| &f.path == top_path)
                .map(|f| f.score)
                .unwrap_or(top_score);
            for file in &mut files {
                if &file.path != top_path && file.score >= current_top_score {
                    file.score = (current_top_score - 1).max(1);
                }
            }
        }
        if !diff && !named_paths.is_empty() {
            let added = add_named_co_edits(&mut files, index, root, pb, &named_paths, limit);
            playbook_boost_count += added;
            boosted |= added > 0;
        }
        if boosted {
            files.sort_by(ScoredFile::rank_order);
        }
    } else if diff {
        files.sort_by(ScoredFile::rank_order);
    }
    let related_path =
        if !diff && residual.is_some() && !named_paths.is_empty() && !targeted_slots_full {
            companions::add_linked_companion(
                &mut files,
                index,
                root,
                &named_paths,
                rank_terms,
                graph_cache.as_ref(),
                limit,
            )
        } else {
            None
        };
    // A taskless diff names its files through Git. If the live change set fits,
    // keep it together and use the remaining slots for the existing impact ranking.
    let mut dirty_seeds = HashSet::new();
    if diff
        && requested_task.trim().is_empty()
        && !changed_files.is_empty()
        && let Ok(root) = root.canonicalize()
    {
        dirty_seeds.extend(
            changed_files
                .iter()
                .map(String::as_str)
                .filter(|p| companions::live_file(&root, Path::new(p)).is_some())
                .take(limit + 1),
        );
        if dirty_seeds.len() > limit {
            dirty_seeds.clear();
        }
    }
    // Keep directly observed paths and explicit references ahead of indirect evidence.
    if !dirty_seeds.is_empty()
        || files
            .iter()
            .any(|file| file.explicit_match != ExplicitMatch::None)
    {
        let (min, max) = files.iter().fold((0, 0), |(min, max), file| {
            (min.min(file.score), max.max(file.score))
        });
        let band = max - min + 1;
        for file in &mut files {
            let priority = (file.explicit_match as i64)
                .max(i64::from(dirty_seeds.contains(file.path.as_str())));
            file.score += band * priority;
        }
        files.sort_by_key(|file| std::cmp::Reverse(file.score));
    }
    let (encoder_receipt, pool) = use_encoder
        .then(|| {
            encoder::rerank(
                &mut files,
                index,
                root,
                encoder::Request {
                    query: rank_text,
                    limit,
                    codec,
                    constrained,
                    graph: graph_cache.as_ref(),
                    idf: &idf,
                    ablation,
                },
            )
        })
        .unzip();
    let read_plan = read_budget.map(|bytes| {
        let request = plan::Request {
            task: requested_task,
            references: &references,
            budget: bytes.min(131_072) as usize,
            limit,
            slots: test_slots.map_or(limit / 3, usize::from).min(4),
            terms: rank_terms,
            project: ablation != ContextAblation::NoOlaya,
            equal: ablation == ContextAblation::EqualShare,
        };
        let graph = pool
            .as_ref()
            .and_then(Option::as_ref)
            .filter(|_| !constrained && codec == ContextCodec::Lejepa);
        request.build(root, index, &files, graph)
    });
    drop(pool);
    // The benchmark joins these rows with hidden labels only after retrieval.
    // Leave this opt-in trace out of ordinary CLI and MCP responses.
    let candidate_trace = initial_ranks.as_ref().map(|ranks| files.iter().enumerate().map(|(i, f)| {
        let stage = if ranks.contains_key(&f.path) { "initial_ranking" }
            else if before_playbook.as_ref().is_some_and(|paths| paths.contains(&f.path)) { "companion_or_diff" }
            else if related_path.as_ref().is_some_and(|p| p == &f.path) { "resolved_relationship" }
            else if f.reasons.contains(encoder::OPENING_REASON) { "opening_line" }
            else if use_encoder && f.reasons.iter().any(|r|r.starts_with("source terms ")) { "code_encoder" }
            else { "playbook" };
        json!({"path": f.path, "initial_rank": ranks.get(&f.path), "rank_before_cutoff": i+1,
               "first_stage": stage, "evidence": f.reasons})
    }).collect::<Vec<_>>());
    files.truncate(limit);
    // Line-only anchors remain usable by older clients. Disambiguate the bounded
    // suggestions using the full file inventory, including unranked declarations.
    for file in &mut files {
        if file.symbols.is_empty() {
            continue;
        }
        if let Some(record) = index.files.iter().find(|row| row.path == file.path) {
            for symbol in &mut file.symbols {
                let Some(line) = symbol["line"].as_u64() else {
                    continue;
                };
                let on_line = || record.symbols.iter().filter(|row| row.line as u64 == line);
                if on_line().nth(1).is_some() {
                    let name = symbol["name"].as_str();
                    let unique_name = on_line()
                        .filter(|row| Some(row.name.as_str()) == name)
                        .count()
                        == 1;
                    symbol["anchor_selection"] =
                        json!(if unique_name { "named" } else { "inventory" });
                }
            }
        }
    }

    let symbols = rank_symbols(
        index,
        &task_tokens,
        limit,
        &idf,
        &references,
        playbook.as_ref(),
    );
    let env_vars = rank_env_vars(index, &task_tokens, limit, &idf);
    let redis_keys = rank_redis_keys(index, &task_tokens, limit, &idf);
    let deploy_targets = rank_deploy_targets(index, &task_tokens, limit, &idf);
    let tests_to_run = tests_to_run(&files, &task_tokens);
    let graph_queries = graph_queries(&files, &symbols, limit);
    let doctor_suggestions = doctor_suggestions(&doctor_catalog, &task_tokens, playbook.as_ref());
    let mut risk_notes = risk_notes(&files, &env_vars, &redis_keys, &deploy_targets);
    for m in &missing_co_edits {
        if let (Some(changed), Some(partner), Some(count)) = (
            m.get("changed_file").and_then(Value::as_str),
            m.get("partner_file").and_then(Value::as_str),
            m.get("co_edit_count").and_then(Value::as_u64),
        ) {
            risk_notes.push(format!(
                "co-edit partner `{partner}` is frequently co-edited with `{changed}` ({count}x) but has no working-tree edits yet"
            ));
        }
    }
    let agent_instructions = discover_agent_instructions(root, &files, limit);
    let memory_banks = discover_memory_banks(root, &task_tokens, limit);
    let verification_anchors = verification_anchors(root, &files, &task_tokens, limit);
    let context_zones = context_zones_with_detail(
        ContextZoneInputs {
            agent_instructions: &agent_instructions,
            memory_banks: &memory_banks,
            files: &files,
            symbols: &symbols,
            env_vars: &env_vars,
            redis_keys: &redis_keys,
            deploy_targets: &deploy_targets,
            graph_queries: &graph_queries,
            tests_to_run: &tests_to_run,
            doctor_suggestions: &doctor_suggestions,
            verification_anchors: &verification_anchors,
            risk_notes: &risk_notes,
        },
        full,
    );
    let execution_loop = execution_loop(&tests_to_run, &doctor_suggestions, &graph_queries);
    let mut selection_policy = selection_policy(limit, files.len(), intents);
    if codec.uses_encoder() {
        selection_policy["codec"] = encoder_receipt
            .unwrap_or_else(|| json!({"requested":codec,"status":"bypassed","files_with_bonus":0}));
    } else if codec != ContextCodec::Off {
        selection_policy["codec"] = json!({
            "requested": codec,
            "files_with_bonus": codec_bonuses,
        });
    }

    if files.is_empty() && symbols.is_empty() && env_vars.is_empty() && redis_keys.is_empty() {
        warnings.push("no indexed files or entities matched the task; try a more specific symbol, path, env var, Redis key, or API route".to_string());
    }

    let mut evidence = Vec::new();
    evidence.extend(files.iter().map(|file| EvidenceItem {
        kind: "context_file".to_string(),
        path: file.path.clone(),
        line: None,
        detail: format!(
            "score={} {}",
            file.score,
            file.reasons.iter().cloned().collect::<Vec<_>>().join("; ")
        ),
    }));
    if full {
        evidence.extend(
            symbols
                .iter()
                .take(limit)
                .map(|entity| entity.evidence.clone()),
        );
        evidence.extend(
            env_vars
                .iter()
                .take(limit)
                .map(|entity| entity.evidence.clone()),
        );
        evidence.extend(
            redis_keys
                .iter()
                .take(limit)
                .map(|entity| entity.evidence.clone()),
        );
    }
    evidence.extend(agent_instructions.iter().filter_map(|item| {
        Some(EvidenceItem {
            kind: "context_agent_instruction".to_string(),
            path: item.get("path")?.as_str()?.to_string(),
            line: None,
            detail: item.get("reason")?.as_str()?.to_string(),
        })
    }));
    evidence.extend(verification_anchors.iter().filter_map(|item| {
        Some(EvidenceItem {
            kind: "context_verification_anchor".to_string(),
            path: item.get("path")?.as_str()?.to_string(),
            line: item
                .get("line")
                .and_then(Value::as_u64)
                .and_then(|line| usize::try_from(line).ok()),
            detail: format!(
                "{} anchor",
                item.get("anchor").and_then(Value::as_str).unwrap_or("")
            ),
        })
    }));

    let workspace_profile = capabilities.workspace_profile.clone();
    // Default bundle is a diet: per-file entity lists are capped to the top
    // few plus counts, the duplicated instruction/memory keys stay only under
    // their zone-referenced names, and the full workspace capabilities block
    // stays out of meta. `--full` restores the exhaustive shape.
    let mut bundle = json!({
        "task": task,
        "tokens": task_tokens,
        "selection_policy": selection_policy,
        "retrieval_signals": retrieval_signals(
            intents,
            identifier_needles.len(),
            graph_cache.is_some(),
            playbook.is_some(),
            playbook_boost_count,
        ),
        "context_zones": context_zones,
        "instruction_sources": &agent_instructions,
        "memory_sources": &memory_banks,
        "files_to_read": files
            .iter()
            .map(|file| scored_file_json(file, full))
            .collect::<Vec<_>>(),
        "symbols": symbols.iter().map(|entity| entity.value.clone()).collect::<Vec<_>>(),
        "env_vars": env_vars.iter().map(|entity| entity.value.clone()).collect::<Vec<_>>(),
        "redis_keys": redis_keys.iter().map(|entity| entity.value.clone()).collect::<Vec<_>>(),
        "deploy_targets": deploy_targets.iter().map(|entity| entity.value.clone()).collect::<Vec<_>>(),
        "verification_anchors": verification_anchors,
        "graph_queries": graph_queries,
        "execution_loop": execution_loop,
        "tests_to_run": tests_to_run,
        "doctor_suggestions": doctor_suggestions,
        "risk_notes": risk_notes,
    });
    if let Some(trace) = candidate_trace {
        bundle["candidate_trace"] = json!(trace);
    }
    if let Some(plan) = read_plan {
        bundle["read_plan"] = plan;
    }
    if diff {
        bundle["diff_summary"] = json!({
            "changed_files": changed_files,
            "impacted_dependents": impacted_dependents,
            "missing_co_edits": missing_co_edits,
        });
    }
    if full {
        // Exhaustive shape keeps the historical duplicate keys alongside
        // their zone-referenced names.
        bundle["agent_instructions"] = Value::Array(agent_instructions.clone());
        bundle["memory_banks"] = Value::Array(memory_banks.clone());
    }

    let file_count = files.len();
    let symbol_count = symbols.len();

    QueryEnvelope {
        schema_version: crate::model::SCHEMA_VERSION.to_string(),
        query_id: query_id("context"),
        kind: "context".to_string(),
        summary: format!(
            "context bundle for `{task}`: {file_count} files, {symbol_count} symbols, {} tests, {} doctor suggestions, {} instruction docs, {} anchors",
            tests_to_run.len(),
            doctor_suggestions.len(),
            agent_instructions.len(),
            verification_anchors.len(),
        ),
        confidence: if file_count == 0 && symbol_count == 0 {
            0.45
        } else {
            0.86
        },
        entities: vec![bundle],
        evidence,
        warnings,
        meta: Some(json!({
            "limit": limit,
            "semantic_source": local_node_semantic_source,
            "workspace_profile": workspace_profile,
            "workspace_capabilities": if full { Some(capabilities) } else { None },
            "next_tools": [
                "leio_code_context",
                "leio_code_find",
                "leio_code_graph",
                "leio_code_explain",
                "leio_code_doctor"
            ],
        })),
        timing_ms: started.elapsed().as_millis(),
    }
}

fn scored_file_json(file: &ScoredFile, full: bool) -> Value {
    let cap = |items: &[Value]| {
        if full {
            items.to_vec()
        } else {
            items.iter().take(3).cloned().collect::<Vec<_>>()
        }
    };
    if full {
        json!({
            "path": &file.path,
            "language": &file.language,
            "score": file.score,
            "modified_unix_ms": file.modified_unix_ms,
            "reasons": file.reasons.iter().cloned().collect::<Vec<_>>(),
            "symbols": cap(&file.symbols),
            "symbol_count": file.symbols.len(),
            "env_vars": cap(&file.env_vars),
            "env_var_count": file.env_vars.len(),
            "redis_keys": cap(&file.redis_keys),
            "redis_key_count": file.redis_keys.len(),
        })
    } else {
        json!({
            "path": &file.path,
            "language": &file.language,
            "score": file.score,
            "reasons": file.reasons.iter().filter(|reason| reason.starts_with("exact ") || reason.starts_with("co-edited with named file"))
                .chain(file.reasons.iter().filter(|reason| !reason.starts_with("exact ") && !reason.starts_with("co-edited with named file")))
                .take(2).collect::<Vec<_>>(),
            "symbols": cap(&file.symbols),
            "symbol_count": file.symbols.len(),
            "env_vars": cap(&file.env_vars),
            "env_var_count": file.env_vars.len(),
            "redis_keys": cap(&file.redis_keys),
            "redis_key_count": file.redis_keys.len(),
        })
    }
}

fn sparse_token_idf(
    index: &RepoIndex,
    task_tokens: &[String],
    ablation: ContextAblation,
) -> HashMap<String, f64> {
    if task_tokens.is_empty() {
        return HashMap::new();
    }
    // Each field used to be lowercased once per query term. Reuse one buffer
    // per document. The separator cannot occur inside a normalized task token.
    let mut document = String::new();
    let mut frequencies = vec![0usize; task_tokens.len()];
    for file in &index.files {
        document.clear();
        // Single-channel controls must also exclude the other field from IDF.
        if ablation != ContextAblation::AstSymbolOnly {
            document.push_str(&file.path);
        }
        if ablation != ContextAblation::PathOnly {
            for symbol in &file.symbols {
                document.push('\0');
                document.push_str(&symbol.name);
            }
        }
        document.make_ascii_lowercase();
        for (term, count) in task_tokens.iter().zip(&mut frequencies) {
            *count += usize::from(document.contains(term.as_str()));
        }
    }
    let n = index.files.len().max(1) as f64;
    task_tokens
        .iter()
        .zip(frequencies)
        .map(|(token, df)| {
            let idf = 1.0 + ((n + 1.0) / (df as f64 + 1.0)).ln();
            (token.clone(), idf.min(3.5))
        })
        .collect()
}

fn benchmark_term(token: &str) -> bool {
    matches!(
        token,
        "bench" | "benches" | "benchmark" | "benchmarks" | "benchmarking"
    )
}

fn classify_intents(task_lc: &str, tokens: &[String]) -> IntentHints {
    let set: HashSet<&str> = tokens.iter().map(|value| value.as_str()).collect();
    IntentHints {
        wants_tests: set.contains("test")
            || set.contains("tests")
            || set.contains("spec")
            || set.contains("jest")
            || set.contains("pytest")
            || set.contains("e2e")
            || task_lc.contains("unit test")
            || task_lc.contains("code coverage")
            || task_lc.contains("ci ")
            || task_lc.contains("playwright"),
        wants_benchmarks: tokens.iter().any(|token| benchmark_term(token)),
        wants_deploy: set.contains("docker")
            || set.contains("deploy")
            || set.contains("kubernetes")
            || set.contains("k8s")
            || set.contains("compose")
            || set.contains("helm")
            || task_lc.contains("dockerfile")
            || task_lc.contains("workflow"),
        wants_frontend: set.contains("react")
            || set.contains("next")
            || set.contains("css")
            || set.contains("frontend")
            || set.contains("ui")
            || set.contains("tsx")
            || set.contains("jsx")
            || set.contains("tailwind"),
        wants_security: set.contains("auth")
            || set.contains("jwt")
            || set.contains("oauth")
            || set.contains("secret")
            || set.contains("password")
            || set.contains("token")
            || set.contains("vault"),
    }
}

fn intent_path_bonus(path: &str, hints: IntentHints) -> (i64, Vec<&'static str>) {
    if !(hints.wants_tests || hints.wants_deploy || hints.wants_frontend || hints.wants_security) {
        return (0, Vec::new());
    }
    // Treat a root-level directory like the same directory inside a package.
    let mut p = format!("/{path}");
    p.make_ascii_lowercase();
    let mut bonus = 0i64;
    let mut tags = Vec::new();

    if hints.wants_tests
        && (p.contains("/tests/")
            || p.contains("__tests__")
            || p.contains("/test/")
            || p.contains(".spec.")
            || p.contains(".test.")
            || p.ends_with("_test.rs")
            || p.ends_with("_test.py")
            || p.contains("/spec/")
            || p.contains("/e2e/"))
    {
        bonus += 18;
        tags.push("intent_route_tests_specs");
    }
    if hints.wants_deploy
        && (p.contains("dockerfile")
            || p.contains("/deploy/")
            || p.contains(".github/workflows")
            || p.contains("docker-compose")
            || p.contains("/kubernetes/")
            || p.contains("/helm/")
            || p.contains("/k8s/"))
    {
        bonus += 18;
        tags.push("intent_route_deploy_ci");
    }
    if hints.wants_frontend
        && (p.contains("/components/")
            || p.contains("/pages/")
            || p.contains("/app/")
            || p.ends_with(".tsx")
            || p.ends_with(".jsx")
            || p.contains("/styles/")
            || p.contains(".css"))
    {
        bonus += 14;
        tags.push("intent_route_frontend");
    }
    if hints.wants_security
        && (p.contains("/auth/")
            || p.contains("vault")
            || p.contains("/secrets/")
            || p.ends_with(".pem")
            || p.contains("/oauth"))
    {
        bonus += 14;
        tags.push("intent_route_security");
    }

    (bonus, tags)
}

static IDENTIFIER_PASCAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[A-Z][a-z]+(?:[A-Z][a-z0-9]*)+\b").expect("valid identifier regex")
});
static IDENTIFIER_UPPER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Z][A-Z0-9_]{3,}\b").expect("valid upper identifier regex"));

fn extract_identifier_needles(task: &str) -> Vec<String> {
    let mut out = Vec::new();
    for found in IDENTIFIER_PASCAL.find_iter(task) {
        out.push(found.as_str().to_string());
    }
    for found in IDENTIFIER_UPPER.find_iter(task) {
        let fragment = found.as_str();
        if fragment.contains('_') || fragment.len() >= 6 {
            out.push(fragment.to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

fn identifier_needle_path_bonus(file: &FileRecord, needles: &[String]) -> i64 {
    if needles.is_empty() {
        return 0;
    }
    let path = file.path.as_str();
    let mut bonus = 0i64;
    for needle in needles {
        if path.contains(needle.as_str()) {
            bonus += 26;
        }
    }
    bonus.min(80)
}

fn identifier_needle_symbol_bonus(
    file: &FileRecord,
    needles: &[String],
    include_config: bool,
) -> i64 {
    if needles.is_empty() {
        return 0;
    }
    let mut bonus = 0i64;
    for needle in needles {
        if file
            .symbols
            .iter()
            .any(|symbol| symbol.name.contains(needle.as_str()))
        {
            bonus += 30;
        }
        if include_config
            && file
                .env_vars
                .iter()
                .any(|env| env.name.contains(needle.as_str()))
        {
            bonus += 22;
        }
    }
    bonus.min(120)
}

fn intent_route_labels(intents: IntentHints) -> Vec<&'static str> {
    let mut routes = Vec::new();
    if intents.wants_tests {
        routes.push("tests_specs_ci");
    }
    if intents.wants_benchmarks {
        routes.push("benchmarks");
    }
    if intents.wants_deploy {
        routes.push("deploy_docker_ops");
    }
    if intents.wants_frontend {
        routes.push("frontend_ui");
    }
    if intents.wants_security {
        routes.push("security_auth_secrets");
    }
    routes
}

fn retrieval_signals(
    intents: IntentHints,
    needle_count: usize,
    graph_cache_loaded: bool,
    playbook_loaded: bool,
    playbook_co_edit_boosts: usize,
) -> Value {
    json!({
        "sparse_idf_weighting": true,
        "intent_routes_considered": intent_route_labels(intents),
        "identifier_needles_extracted": needle_count,
        "graph_cache_loaded": graph_cache_loaded,
        "playbook_loaded": playbook_loaded,
        "playbook_co_edit_boosts": playbook_co_edit_boosts,
        "code_graph_refresh_hint": if graph_cache_loaded {
            json!(null)
        } else {
            json!("Run `leio-code export code-graph` from the repo root (after `leio-code index`) to populate `.leio-code/exports/code-graph-v1/query-cache.json` and let import + call-chain proximity order otherwise-tied context candidates.")
        },
        "reading_order": "Prefer files_to_read from the top down; truncate from the bottom if you must save tokens—later rows are weaker priors (mitigates lost-in-the-middle when consumers clip context).",
        "signal_stack": "lexical_sparse_idf · identifier_needles · intent_path_routes · path_segment_stem · rrf_path_symbol_config_layers · graph_import_proximity · graph_callchain_proximity_optional · bounded_source_terms · ace_playbook_co_edits · mtime_tiebreak",
    })
}

/// Competition-style ranks: tied scores share the same rank (so identical layers → identical RRF).
fn assign_dense_ranks(scores: &[i64]) -> Vec<i64> {
    let n = scores.len();
    if n == 0 {
        return vec![];
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| scores[b].cmp(&scores[a]).then_with(|| a.cmp(&b)));

    let mut ranks = vec![0i64; n];
    let mut pos = 0;
    while pos < n {
        let value = scores[order[pos]];
        let rank = (pos + 1) as i64;
        let mut next = pos + 1;
        while next < n && scores[order[next]] == value {
            next += 1;
        }
        for k in pos..next {
            ranks[order[k]] = rank;
        }
        pos = next;
    }
    ranks
}

fn graph_neighbor_paths(cache: &ContextGraph, seeds: &[String]) -> HashSet<String> {
    let mut out = HashSet::new();
    for seed in seeds {
        if let Some(imps) = cache.importers_by_target_path.get(seed.as_str()) {
            for imp in imps {
                out.insert(imp.path.clone());
            }
        }
        if let Some(iris) = cache.file_lookup_path.get(seed.as_str()) {
            for iri in iris {
                if let Some(details) = cache.file_import_details.get(iri) {
                    for detail in details {
                        for candidate in &detail.candidate_paths {
                            out.insert(candidate.clone());
                        }
                    }
                }
            }
        }
    }
    out
}

/// Paths of symbols that call—or are called from—definitions in top-ranked files (call graph).
///
/// Seeds resolve through each file's own stable symbol identities. Resolving by bare name
/// unions the call neighborhood of every same-named symbol in the repository: trait-impl
/// methods such as `run`, `name` or `description` collide across a hundred files and turn
/// proximity into a near-random sample of the tree.
fn graph_symbol_edge_paths(
    cache: &ContextGraph,
    top_files: &[&ScoredFile],
    mut symbol_budget: usize,
) -> HashSet<String> {
    let mut out = HashSet::new();
    const MAX_PATHS: usize = 256;
    for file in top_files {
        if symbol_budget == 0 || out.len() >= MAX_PATHS {
            break;
        }
        let Some(file_iris) = cache.file_lookup_path.get(file.path.as_str()) else {
            continue;
        };
        for sym in &file.symbols {
            if symbol_budget == 0 || out.len() >= MAX_PATHS {
                break;
            }
            let Some(name) = sym.get("name").and_then(Value::as_str) else {
                continue;
            };
            let mut expanded = false;
            for file_iri in file_iris {
                let Some(definitions) = cache.file_symbols.get(file_iri) else {
                    continue;
                };
                for definition in definitions.iter().filter(|entry| entry.name == name) {
                    expanded = true;
                    for neighbors in [
                        cache.callers_by_symbol.get(&definition.iri),
                        cache.callees_by_symbol.get(&definition.iri),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        for neighbor in neighbors {
                            out.insert(neighbor.path.clone());
                            if out.len() >= MAX_PATHS {
                                return out;
                            }
                        }
                    }
                }
            }
            // Spend budget only on a symbol this seed file actually defines.
            if expanded {
                symbol_budget -= 1;
            }
        }
    }
    out
}

fn finalize_file_ranking(
    mut rows: Vec<(ScoredFile, LayeredScore)>,
    graph_cache: Option<&ContextGraph>,
) -> Vec<ScoredFile> {
    let n = rows.len();
    if n == 0 {
        return vec![];
    }

    let path_v: Vec<i64> = rows.iter().map(|(_, layer)| layer.path).collect();
    let sym_v: Vec<i64> = rows.iter().map(|(_, layer)| layer.symbol).collect();
    let cfg_v: Vec<i64> = rows.iter().map(|(_, layer)| layer.config).collect();
    let rank_path = assign_dense_ranks(&path_v);
    let rank_sym = assign_dense_ranks(&sym_v);
    let rank_cfg = assign_dense_ranks(&cfg_v);

    const RRF_K: f64 = 60.0;
    const RRF_SCALE: f64 = 25_000.0;

    for i in 0..n {
        // A zero-score channel did not retrieve this file. Tied zero scores
        // must not manufacture rank-one evidence (especially config channels).
        let contribution = |score: i64, rank: i64| {
            if score > 0 {
                1.0 / (RRF_K + rank as f64)
            } else {
                0.0
            }
        };
        let rrf = contribution(path_v[i], rank_path[i])
            + contribution(sym_v[i], rank_sym[i])
            + contribution(cfg_v[i], rank_cfg[i]);
        let base = rows[i].1.path + rows[i].1.symbol + rows[i].1.config;
        rows[i].0.score = base + (rrf * RRF_SCALE) as i64;
    }

    rows.sort_by(|(left, _), (right, _)| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| right.modified_unix_ms.cmp(&left.modified_unix_ms))
            .then_with(|| left.path.cmp(&right.path))
    });

    if let Some(cache) = graph_cache {
        let seeds: Vec<String> = rows.iter().take(4).map(|(f, _)| f.path.clone()).collect();
        let top_refs: Vec<&ScoredFile> = rows.iter().take(4).map(|(f, _)| f).collect();
        let seed_set: HashSet<String> = seeds.iter().cloned().collect();
        let import_neighbors = graph_neighbor_paths(cache, &seeds);
        let chain_neighbors = graph_symbol_edge_paths(cache, &top_refs, 12);
        // Proximity is indirect evidence: it says a file is coupled to what lexical
        // retrieval already liked, not that it answers the task. Coupling must not
        // outrank a file that matched the task directly, so proximity orders files
        // the direct channels scored equally and never moves one past a better score.
        for (file, _) in rows.iter_mut() {
            if seed_set.contains(&file.path) {
                continue;
            }
            let tier = match (
                import_neighbors.contains(&file.path),
                chain_neighbors.contains(&file.path),
            ) {
                (true, true) => 3,
                (true, false) => 2,
                (false, true) => 1,
                (false, false) => continue,
            };
            file.reasons.insert(
                match tier {
                    3 => "graph proximity: import edges + symbol caller/callee chain to top seeds",
                    2 => "graph proximity to top-ranked seeds (import edge in code-graph cache)",
                    _ => {
                        "graph proximity via matched symbols (callers/callees in code-graph cache)"
                    }
                }
                .to_string(),
            );
            // Carried on the row: later stages re-sort, and a tier that lives only
            // in this function is silently dropped by the next sort.
            file.graph_proximity = tier;
        }
        rows.sort_by(|(left, _), (right, _)| left.rank_order(right));
    }

    rows.into_iter().map(|(file, _)| file).collect()
}

#[allow(clippy::too_many_arguments)]
fn rank_files(
    index: &RepoIndex,
    task_tokens: &[String],
    task: &str,
    limit: usize,
    idf: &HashMap<String, f64>,
    intents: IntentHints,
    identifier_needles: &[String],
    references: &ExplicitReferences,
    graph_cache: Option<&ContextGraph>,
    ablation: ContextAblation,
) -> Vec<ScoredFile> {
    let compounds = compound_path_tokens(task);
    let rows: Vec<_> = index
        .files
        .par_iter()
        .filter_map(|file| {
            score_file(
                file,
                task_tokens,
                &compounds,
                limit,
                idf,
                intents,
                identifier_needles,
                references,
                ablation,
            )
        })
        .collect();
    finalize_file_ranking(rows, graph_cache)
}

#[allow(clippy::too_many_arguments)]
fn score_file(
    file: &FileRecord,
    task_tokens: &[String],
    compounds: &[String],
    limit: usize,
    idf: &HashMap<String, f64>,
    mut intents: IntentHints,
    identifier_needles: &[String],
    references: &ExplicitReferences,
    ablation: ContextAblation,
) -> Option<(ScoredFile, LayeredScore)> {
    let paths_enabled = ablation != ContextAblation::AstSymbolOnly;
    let symbols_enabled = ablation != ContextAblation::PathOnly;
    let config_enabled = paths_enabled && symbols_enabled;
    let mut reasons = BTreeSet::new();
    let mut path_layer = 0;
    let mut path_needles = 0;
    if paths_enabled {
        path_layer = match_score_idf(task_tokens, &file.path, 12, idf);
        if path_layer > 0 {
            reasons.insert("path matches task terms (IDF-weighted)".to_string());
        }

        let seg_bonus = path_segment_match_bonus(task_tokens, compounds, &file.path);
        if seg_bonus > 0 {
            path_layer += seg_bonus;
            reasons.insert("task term matches a path segment (directory or file stem)".to_string());
        }

        let (intent_bonus, intent_tags) = intent_path_bonus(&file.path, intents);
        if intent_bonus > 0 {
            path_layer += intent_bonus;
            reasons.insert(format!(
                "intent-conditioned path boost ({})",
                intent_tags.join(", ")
            ));
        }

        // Benchmark suites often live in test files. Keep their definitions
        // eligible for the symbol channel without boosting unrelated tests.
        if intents.wants_benchmarks
            && file
                .path
                .to_ascii_lowercase()
                .split(['/', '.', '-', '_'])
                .any(benchmark_term)
        {
            path_layer += 18;
            reasons.insert("intent-conditioned path boost (benchmarks)".to_string());
            intents.wants_tests = true;
        }

        path_needles = identifier_needle_path_bonus(file, identifier_needles);
        path_layer += path_needles;
    }
    let sym_needles = if symbols_enabled {
        identifier_needle_symbol_bonus(file, identifier_needles, config_enabled)
    } else {
        0
    };
    if path_needles > 0 || sym_needles > 0 {
        let reason = match ablation {
            ContextAblation::PathOnly => "raw task identifiers match path",
            ContextAblation::AstSymbolOnly => "raw task identifiers match symbols",
            _ => "raw task identifiers (PascalCase / SCREAMING_SNAKE) match path, symbols, or env",
        };
        reasons.insert(reason.to_string());
    }

    let definitions = if symbols_enabled {
        &file.symbols[..]
    } else {
        &[]
    };
    let mut symbols = definitions
        .iter()
        .filter_map(|symbol| {
            let symbol_score = match_score_idf(task_tokens, &symbol.name, 14, idf)
                + match_score_idf(task_tokens, symbol.kind.as_str(), 4, idf);
            let exact = references.names_symbol(symbol);
            if symbol_score == 0 && !exact {
                return None;
            }
            Some(((exact, symbol_score), symbol))
        })
        .collect::<Vec<_>>();
    symbols.sort_by_key(|right| std::cmp::Reverse(right.0));

    let mut symbol_layer = sym_needles;
    if let Some(((_, symbol_score), _)) = symbols.first() {
        let mut combined_sym_score = *symbol_score;
        if ablation.uses_role_priors() && symbols.len() >= 2 && task_tokens.len() >= 2 {
            let prod_syms: Vec<&str> = file
                .symbols
                .iter()
                .map(|s| s.name.as_str())
                .filter(|name| intents.wants_tests || !is_likely_test_symbol_name(name))
                .collect();
            let joined_names = prod_syms.join(" ");
            let union_score = match_score_idf(task_tokens, &joined_names, 14, idf);
            let damped = if prod_syms.len() > 40 {
                ((union_score as f64) / (1.0 + (prod_syms.len() as f64 / 20.0))).round() as i64
            } else {
                union_score
            };
            combined_sym_score = combined_sym_score.max(damped);
        }
        symbol_layer += combined_sym_score;
        reasons.insert("defines matching symbols".to_string());
    }

    let (env, keys) = if config_enabled {
        (file.env_vars.as_slice(), file.redis_keys.as_slice())
    } else {
        (&[][..], &[][..])
    };
    let mut env_vars = env
        .iter()
        .filter_map(|env| {
            let env_score = match_score_idf(task_tokens, &env.name, 12, idf);
            if env_score == 0 {
                return None;
            }
            Some((
                env_score,
                json!({
                    "name": &env.name,
                    "access": env.access.as_str(),
                    "line": env.line,
                }),
            ))
        })
        .collect::<Vec<_>>();
    env_vars.sort_by_key(|right| std::cmp::Reverse(right.0));

    let mut redis_keys = keys
        .iter()
        .filter_map(|key| {
            let key_score = match_score_idf(task_tokens, &key.key, 12, idf);
            if key_score == 0 {
                return None;
            }
            Some((
                key_score,
                json!({
                    "key": &key.key,
                    "access": key.access.as_str(),
                    "line": key.line,
                }),
            ))
        })
        .collect::<Vec<_>>();
    redis_keys.sort_by_key(|right| std::cmp::Reverse(right.0));

    let mut config_layer = 0i64;
    if let Some((env_score, _)) = env_vars.first() {
        config_layer += *env_score;
        reasons.insert("touches matching env vars".to_string());
    }
    if let Some((redis_score, _)) = redis_keys.first() {
        config_layer += *redis_score;
        reasons.insert("touches matching Redis keys".to_string());
    }

    if ablation.uses_role_priors()
        && task_tokens.len() >= 2
        && (path_layer > 0 || symbol_layer > 0 || config_layer > 0)
    {
        apply_query_coverage_and_role_priors(
            file,
            task_tokens,
            idf,
            intents,
            references,
            &mut path_layer,
            &mut symbol_layer,
            &mut config_layer,
            &mut reasons,
        );
    }

    let explicit_match = if references.paths.contains_key(&file.path) {
        reasons.insert("exact repository path in task".into());
        ExplicitMatch::Path
    } else if symbols.first().is_some_and(|((exact, _), _)| *exact) {
        reasons.insert("exact symbol definition in task".into());
        ExplicitMatch::Definition
    } else {
        ExplicitMatch::None
    };
    let score = path_layer + symbol_layer + config_layer;
    if score == 0 && explicit_match == ExplicitMatch::None {
        return None;
    }

    let layers = LayeredScore {
        path: path_layer,
        symbol: symbol_layer,
        config: config_layer,
    };

    Some((
        ScoredFile {
            path: file.path.clone(),
            explicit_match,
            graph_proximity: 0,
            language: file.language.as_str().to_string(),
            score,
            modified_unix_ms: file.modified_unix_ms,
            reasons,
            symbols: symbols
                .into_iter()
                .take(limit.min(5))
                .map(|(_, symbol)| {
                    json!({
                        "name": &symbol.name,
                        "kind": symbol.kind.as_str(),
                        "line": symbol.line,
                    })
                })
                .collect(),
            env_vars: env_vars
                .into_iter()
                .take(limit.min(5))
                .map(|(_, value)| value)
                .collect(),
            redis_keys: redis_keys
                .into_iter()
                .take(limit.min(5))
                .map(|(_, value)| value)
                .collect(),
        },
        layers,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContextAblation {
    Full,
    PathOnly,
    AstSymbolOnly,
    NaiveRrf,
    NoPlaybook,
    NoOlaya,
    EqualShare,
}

impl ContextAblation {
    fn uses_role_priors(self) -> bool {
        matches!(
            self,
            Self::Full | Self::NoPlaybook | Self::NoOlaya | Self::EqualShare
        )
    }
}

fn active_context_ablation() -> ContextAblation {
    match std::env::var("LEIO_CONTEXT_ABLATION")
        .ok()
        .as_deref()
        .map(str::trim)
    {
        Some("path_only") => ContextAblation::PathOnly,
        Some("ast_symbol_only") => ContextAblation::AstSymbolOnly,
        Some("naive_rrf") => ContextAblation::NaiveRrf,
        Some("no_playbook") => ContextAblation::NoPlaybook,
        Some("no_olaya") => ContextAblation::NoOlaya,
        Some("equal_share") => ContextAblation::EqualShare,
        _ => ContextAblation::Full,
    }
}

fn is_test_like_file_path(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.starts_with("tests/")
        || p.starts_with("test/")
        || p.contains("/tests/")
        || p.contains("__tests__")
        || p.contains("/test/")
        || p.contains(".spec.")
        || p.contains(".test.")
        || p.ends_with("_test.rs")
        || p.ends_with("_test.py")
        || p.contains("/test_")
        || p.starts_with("test_")
}

fn is_likely_test_symbol_name(name: &str) -> bool {
    name.starts_with("test_")
        || name == "tests"
        || (name.len() >= 24 && name.matches('_').count() >= 3)
}

#[allow(clippy::too_many_arguments)]
fn apply_query_coverage_and_role_priors(
    file: &FileRecord,
    task_tokens: &[String],
    idf: &HashMap<String, f64>,
    intents: IntentHints,
    references: &ExplicitReferences,
    path_layer: &mut i64,
    symbol_layer: &mut i64,
    config_layer: &mut i64,
    reasons: &mut BTreeSet<String>,
) {
    let (parent_dir, filename) = file
        .path
        .rsplit_once(['/', '\\'])
        .unwrap_or(("", &file.path));
    let file_stem = filename.split('.').next().unwrap_or(filename);
    let mut stem_tokens = tokenize(file_stem);
    if matches!(file_stem, "mod" | "index" | "lib" | "__init__") {
        let parent_seg = parent_dir
            .rsplit_once(['/', '\\'])
            .map(|(_, seg)| seg)
            .unwrap_or(parent_dir);
        stem_tokens.extend(tokenize(parent_seg));
    }
    let mut stem_matched_count = 0usize;
    let mut stem_idf_sum = 0.0f64;
    for token in task_tokens {
        if stem_tokens
            .iter()
            .any(|st| st == token || fuzzy_token_match(token, st))
        {
            stem_matched_count += 1;
            stem_idf_sum += idf.get(token).copied().unwrap_or(1.0);
        }
    }
    if !intents.wants_tests && is_test_like_file_path(&file.path) {
        // Keep tests in a single fusion channel for implementation queries.
        // A topical filename corroborates the matching definitions, even
        // when the task does not explicitly ask for tests.
        let symbols = if stem_matched_count > 0 && *symbol_layer > 0 {
            reasons.insert("task matches both test filename and definitions".into());
            *symbol_layer
        } else {
            *symbol_layer / 3
        };
        *path_layer = (*path_layer + symbols + *config_layer / 3).max(1);
        *symbol_layer = 0;
        *config_layer = 0;
        return;
    }
    let path_tokens = tokenize(&file.path);
    let mut path_distinct_covered = 0usize;
    for token in task_tokens {
        if path_tokens
            .iter()
            .any(|pt| pt == token || fuzzy_token_match(token, pt))
        {
            path_distinct_covered += 1;
        }
    }

    let mut prod_sym_count = 0usize;
    let mut vocab_tokens: HashSet<String> = path_tokens.into_iter().collect();
    for sym in &file.symbols {
        if !intents.wants_tests && is_likely_test_symbol_name(&sym.name) {
            continue;
        }
        prod_sym_count += 1;
        vocab_tokens.extend(tokenize(&sym.name));
    }
    for env in &file.env_vars {
        vocab_tokens.extend(tokenize(&env.name));
    }
    for key in &file.redis_keys {
        vocab_tokens.extend(tokenize(&key.key));
    }

    let mut distinct_covered = 0usize;
    let mut covered_idf = 0.0f64;
    for token in task_tokens {
        if vocab_tokens
            .iter()
            .any(|vt| vt == token || fuzzy_token_match(token, vt))
        {
            distinct_covered += 1;
            covered_idf += idf.get(token).copied().unwrap_or(1.0);
        }
    }

    if stem_matched_count >= 1 {
        let coverage_ratio = (distinct_covered.max(1) as f64) / (task_tokens.len().max(1) as f64);
        let stem_bonus =
            (stem_idf_sum * 240.0 * (stem_matched_count as f64) * coverage_ratio).round() as i64;
        *path_layer += stem_bonus;
        if stem_matched_count >= 2 {
            *path_layer += (260.0 * coverage_ratio).round() as i64;
            if *symbol_layer == 0 {
                *symbol_layer = (*path_layer / 2).max(1);
            }
            reasons.insert("multiple task terms match filename stem".to_string());
        }
    }

    let p_lc = file.path.to_ascii_lowercase();
    if (p_lc.starts_with("hooks/") || p_lc.contains("/hooks/"))
        && task_tokens
            .iter()
            .any(|t| matches!(t.as_str(), "session" | "startup" | "hook" | "inject"))
    {
        *path_layer += 240;
        if *symbol_layer == 0 {
            *symbol_layer = (*path_layer / 2).max(1);
        }
        reasons.insert("session/startup hook script path".to_string());
    }

    let wants_config_channel = intents.wants_deploy
        || intents.wants_security
        || task_tokens.iter().any(|t| {
            matches!(
                t.as_str(),
                "env"
                    | "redis"
                    | "config"
                    | "secret"
                    | "token"
                    | "key"
                    | "keys"
                    | "ttl"
                    | "port"
                    | "url"
                    | "bridge"
                    | "session"
                    | "smoke"
            )
        })
        || (*config_layer > 0
            && (file
                .env_vars
                .iter()
                .any(|env| references.literal_tokens.contains(&env.name))
                || file
                    .redis_keys
                    .iter()
                    .any(|key| references.literal_tokens.contains(&key.key))));

    if distinct_covered >= 3 {
        let scale = if distinct_covered >= 5 && prod_sym_count <= 40 {
            62.0
        } else {
            38.0
        };
        let raw_bonus = covered_idf * (distinct_covered as f64) * scale;
        let damped_bonus = if stem_matched_count == 0 && prod_sym_count > 40 {
            raw_bonus / (1.0 + (prod_sym_count as f64 / 6.0))
        } else if stem_matched_count == 0 && distinct_covered < 5 {
            raw_bonus / (1.0 + (prod_sym_count as f64 / 25.0))
        } else {
            raw_bonus
        };
        let coverage_bonus = damped_bonus.round() as i64;
        if *path_layer >= *symbol_layer {
            *path_layer += coverage_bonus;
        } else {
            *symbol_layer += coverage_bonus;
        }
        reasons.insert(format!(
            "covers {distinct_covered}/{} distinct task terms across file facets",
            task_tokens.len()
        ));
        if distinct_covered >= 4 && *path_layer == 0 && prod_sym_count <= 45 {
            *path_layer = (*symbol_layer / 2).max(1);
        }
        if path_distinct_covered >= 3 && *symbol_layer == 0 {
            *symbol_layer = (*path_layer / 2).max(1);
        }
    } else if distinct_covered == 2
        && stem_matched_count >= 1
        && *config_layer > 0
        && *symbol_layer == 0
    {
        *symbol_layer = (*path_layer / 2).max(1);
    }

    if *config_layer > 0 && !wants_config_channel && (*path_layer > 0 || *symbol_layer > 0) {
        if *symbol_layer > 0 {
            *symbol_layer += *config_layer;
        } else {
            *path_layer += *config_layer;
        }
        *config_layer = 0;
    }

    if task_tokens.len() >= 4 && distinct_covered <= 1 && stem_matched_count == 0 {
        if *path_layer > 0 {
            *path_layer += *symbol_layer + *config_layer;
            *symbol_layer = 0;
            *config_layer = 0;
        } else if *symbol_layer > 0 {
            *symbol_layer += *config_layer;
            *config_layer = 0;
        }
    }
}

fn rank_symbols(
    index: &RepoIndex,
    task_tokens: &[String],
    limit: usize,
    idf: &HashMap<String, f64>,
    references: &ExplicitReferences,
    playbook: Option<&crate::playbook::Playbook>,
) -> Vec<ScoredEntity> {
    // Rank borrowed records before constructing JSON and evidence. A path
    // match can otherwise allocate a full entity for every symbol in a file.
    let mut matches = Vec::new();
    let mut kinds = HashMap::new();
    for file in &index.files {
        let path_score = match_score_idf(task_tokens, &file.path, 5, idf);
        for symbol in &file.symbols {
            let exact = references.names_symbol(symbol);
            let kind_score = *kinds
                .entry(symbol.kind)
                .or_insert_with(|| match_score_idf(task_tokens, symbol.kind.as_str(), 4, idf));
            let score =
                match_score_idf(task_tokens, &symbol.name, 16, idf) + kind_score + path_score;
            if score != 0 || exact {
                matches.push((exact, score, symbol));
            }
        }
    }
    // Stable ties preserve declaration order within a path.
    matches.sort_by_key(|&(exact, score, symbol)| {
        (std::cmp::Reverse((exact, score)), symbol.path.as_str())
    });
    let mut definitions = Vec::new();
    let mut entities = Vec::new();
    for (exact, score, symbol) in matches.into_iter().take(limit) {
        let group = if exact {
            &mut definitions
        } else {
            &mut entities
        };
        group.push(symbol_entity(symbol, score));
    }
    // History reorders the retained symbols within each group.
    if let Some(pb) = playbook
        && !pb.query_counts.is_empty()
    {
        for entity in definitions.iter_mut().chain(&mut entities) {
            if let Some(count) = entity.value["name"]
                .as_str()
                .and_then(|name| pb.query_counts.get(name))
            {
                entity.score += i64::from((*count).min(5)) * 5;
                entity.value["score"] = json!(entity.score);
                entity.evidence.detail = format!("score={} {}", entity.score, entity.value["name"]);
            }
        }
        sort_entities(&mut entities);
        sort_entities(&mut definitions);
    }
    if definitions.is_empty() {
        return entities;
    }
    let band = entities
        .iter()
        .map(|entity| entity.score)
        .max()
        .unwrap_or(0)
        + 1;
    for entity in &mut definitions {
        entity.score += band;
        entity.value["score"] = json!(entity.score);
        entity.evidence.detail = format!("exact definition, score={}", entity.score);
    }
    definitions.extend(entities);
    definitions
}

fn symbol_entity(symbol: &SymbolOccurrence, score: i64) -> ScoredEntity {
    ScoredEntity {
        score,
        value: json!({
            "name": &symbol.name,
            "kind": symbol.kind.as_str(),
            "path": &symbol.path,
            "line": symbol.line,
            "language": symbol.language.as_str(),
            "score": score,
        }),
        evidence: EvidenceItem {
            kind: "context_symbol".to_string(),
            path: symbol.path.clone(),
            line: Some(symbol.line),
            detail: format!("score={score} {} {}", symbol.kind.as_str(), symbol.name),
        },
    }
}

fn rank_env_vars(
    index: &RepoIndex,
    task_tokens: &[String],
    limit: usize,
    idf: &HashMap<String, f64>,
) -> Vec<ScoredEntity> {
    let mut entities = index
        .all_env_vars()
        .filter_map(|env| {
            let score = match_score_idf(task_tokens, &env.name, 14, idf)
                + match_score_idf(task_tokens, env.access.as_str(), 3, idf)
                + match_score_idf(task_tokens, &env.path, 4, idf);
            if score == 0 {
                return None;
            }
            Some(ScoredEntity {
                score,
                value: json!({
                    "name": &env.name,
                    "access": env.access.as_str(),
                    "path": &env.path,
                    "line": env.line,
                    "language": env.language.as_str(),
                    "score": score,
                }),
                evidence: EvidenceItem {
                    kind: "context_env_var".to_string(),
                    path: env.path.clone(),
                    line: Some(env.line),
                    detail: format!("score={score} {} {}", env.access.as_str(), env.name),
                },
            })
        })
        .collect::<Vec<_>>();
    sort_entities(&mut entities);
    entities.truncate(limit);
    entities
}

fn rank_redis_keys(
    index: &RepoIndex,
    task_tokens: &[String],
    limit: usize,
    idf: &HashMap<String, f64>,
) -> Vec<ScoredEntity> {
    let mut entities = index
        .all_redis_keys()
        .filter_map(|key| score_redis_key(key, task_tokens, idf))
        .collect::<Vec<_>>();
    sort_entities(&mut entities);
    entities.truncate(limit);
    entities
}

fn score_redis_key(
    key: &RedisKeyOccurrence,
    task_tokens: &[String],
    idf: &HashMap<String, f64>,
) -> Option<ScoredEntity> {
    let score = match_score_idf(task_tokens, &key.key, 14, idf)
        + match_score_idf(task_tokens, key.access.as_str(), 3, idf)
        + match_score_idf(task_tokens, &key.path, 4, idf);
    if score == 0 {
        return None;
    }
    Some(ScoredEntity {
        score,
        value: json!({
            "key": &key.key,
            "access": key.access.as_str(),
            "path": &key.path,
            "line": key.line,
            "language": key.language.as_str(),
            "score": score,
        }),
        evidence: EvidenceItem {
            kind: "context_redis_key".to_string(),
            path: key.path.clone(),
            line: Some(key.line),
            detail: format!("score={score} {} {}", key.access.as_str(), key.key),
        },
    })
}

fn rank_deploy_targets(
    index: &RepoIndex,
    task_tokens: &[String],
    limit: usize,
    idf: &HashMap<String, f64>,
) -> Vec<ScoredEntity> {
    let mut entities = index
        .deploy_targets
        .iter()
        .filter_map(|target| score_deploy_target(target, task_tokens, idf))
        .collect::<Vec<_>>();
    sort_entities(&mut entities);
    entities.truncate(limit);
    entities
}

fn score_deploy_target(
    target: &DeployTargetRecord,
    task_tokens: &[String],
    idf: &HashMap<String, f64>,
) -> Option<ScoredEntity> {
    let mut score = match_score_idf(task_tokens, &target.name, 16, idf)
        + match_score_idf(task_tokens, &target.path, 5, idf)
        + target
            .backend_profile
            .as_deref()
            .map(|value| match_score_idf(task_tokens, value, 8, idf))
            .unwrap_or(0)
        + target
            .frontend_project
            .as_deref()
            .map(|value| match_score_idf(task_tokens, value, 8, idf))
            .unwrap_or(0);
    for cartridge in &target.cartridges {
        score += match_score_idf(task_tokens, cartridge, 6, idf);
    }
    if score == 0 {
        return None;
    }
    Some(ScoredEntity {
        score,
        value: json!({
            "name": &target.name,
            "path": &target.path,
            "backend_profile": &target.backend_profile,
            "frontend_project": &target.frontend_project,
            "cartridges": &target.cartridges,
            "score": score,
        }),
        evidence: EvidenceItem {
            kind: "context_deploy_target".to_string(),
            path: target.path.clone(),
            line: None,
            detail: format!("score={score} deploy target {}", target.name),
        },
    })
}

fn graph_queries(files: &[ScoredFile], symbols: &[ScoredEntity], limit: usize) -> Vec<Value> {
    let mut queries = Vec::new();
    let mut seen = HashSet::new();

    for symbol in symbols.iter().take(limit.min(4)) {
        let Some(name) = symbol.value.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(kind) = symbol.value.get("kind").and_then(Value::as_str) else {
            continue;
        };
        if matches!(kind, "function" | "method" | "class" | "interface")
            && seen.insert(format!("callers:{name}"))
        {
            queries.push(json!({
                "tool": "leio_code_graph",
                "kind": "callers-of",
                "needle": name,
                "reason": "inspect impact before editing matched callable",
            }));
            queries.push(json!({
                "tool": "leio_code_graph",
                "kind": "callsites-of",
                "needle": name,
                "reason": "inspect concrete callsites before editing matched callable",
            }));
        }
    }

    for file in files.iter().take(limit.min(4)) {
        if seen.insert(format!("symbols:{}", file.path)) {
            queries.push(json!({
                "tool": "leio_code_graph",
                "kind": "symbols-in",
                "needle": &file.path,
                "reason": "inventory local symbols before editing a ranked file",
            }));
        }
        if seen.insert(format!("imports:{}", file.path)) {
            queries.push(json!({
                "tool": "leio_code_graph",
                "kind": "resolved-imports-in",
                "needle": &file.path,
                "reason": "inspect dependency edges around a ranked file",
            }));
        }
    }

    queries.truncate(limit.max(4));
    queries
}

/// A file path as one argument of a POSIX shell command. File names come from
/// the repository, and the command is handed to whoever runs the plan.
fn shell_word(path: &str) -> String {
    // A leading `-` would be read as an option.
    let path = match path.starts_with('-') {
        true => format!("./{path}"),
        false => path.to_string(),
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-');
    match path.chars().all(plain) && !path.is_empty() {
        true => path,
        false => format!("'{}'", path.replace('\'', "'\\''")),
    }
}

fn tests_to_run(files: &[ScoredFile], task_tokens: &[String]) -> Vec<Value> {
    let mut commands = BTreeSet::new();

    for file in files {
        let path = file.path.as_str();
        if path.ends_with(".sio") {
            // Most Sounio files are libraries, so checking a file is its test.
            // The directory rules below would answer with Cargo or Python.
            commands.insert((
                format!("souc check {}", shell_word(path)),
                "Sounio source is in the ranked context".to_string(),
            ));
            continue;
        }
        if path.ends_with(".rs") || path.starts_with("src/") {
            commands.insert((
                "cargo test".to_string(),
                "Rust source or crate metadata is in the ranked context".to_string(),
            ));
        }
        if path.starts_with("mcp/") {
            commands.insert((
                "cd mcp && npm run check && npm test".to_string(),
                "MCP wrapper files are in the ranked context".to_string(),
            ));
        }
        if path.starts_with("apps-sdk/") {
            commands.insert((
                "cd apps-sdk && npm run check && npm test".to_string(),
                "Apps SDK files are in the ranked context".to_string(),
            ));
        }
        if path.contains("Dockerfile")
            || path.contains("smoke-docker")
            || task_tokens
                .iter()
                .any(|token| token == "docker" || token == "smoke")
        {
            commands.insert((
                "cd apps-sdk && npm run docker:smoke".to_string(),
                "Docker or smoke-test surface is in scope".to_string(),
            ));
        }
        if path.starts_with("scripts/") || path.starts_with("tests/") || path.ends_with(".py") {
            commands.insert((
                "python3 -m unittest discover -s tests".to_string(),
                "Python scripts or tests are in the ranked context".to_string(),
            ));
        }
        if path.starts_with("packages/trpc/") {
            commands.insert((
                "pnpm -C packages/trpc typecheck".to_string(),
                "Shared tRPC package surface is in the ranked context".to_string(),
            ));
        }
        for layout in crate::config::platform_layouts() {
            if crate::config::path_has_platform_prefix(path, &layout.ops_root) {
                let ops = &layout.ops_root;
                commands.insert((
                    format!("pnpm --dir {ops} typecheck && pnpm --dir {ops} test"),
                    "Ops frontend surface is in the ranked context".to_string(),
                ));
            }
        }
    }

    if task_tokens
        .iter()
        .any(|token| matches!(token.as_str(), "verify" | "contract" | "doctor" | "plugin"))
    {
        commands.insert((
            "cargo run -- verify".to_string(),
            "Task mentions verification, contract, doctor, or plugin behavior".to_string(),
        ));
    }

    commands
        .into_iter()
        .map(|(command, reason)| json!({ "command": command, "reason": reason }))
        .collect()
}

fn doctor_suggestions(
    available: &[(String, String)],
    task_tokens: &[String],
    playbook: Option<&crate::playbook::Playbook>,
) -> Vec<Value> {
    // Names come from the selected repository's catalog. The engine does not
    // own mappings from product symptoms to product-specific doctor policy.
    let tokens: HashSet<_> = task_tokens.iter().map(String::as_str).collect();
    let mut matched: Vec<_> = available
        .iter()
        .filter_map(|(name, description)| {
            let named = name.split('-').any(|part| tokens.contains(part));
            let overlap = tokenize(description)
                .into_iter()
                .filter(|term| tokens.contains(term.as_str()))
                .collect::<HashSet<_>>()
                .len();
            if !named && overlap < 2 {
                return None;
            }
            let (priority, status) = playbook
                .map(|pb| crate::playbook::doctor_triage_priority(pb, name))
                .unwrap_or((0, None));
            Some((name, named, priority, overlap, status))
        })
        .collect();
    matched.sort_by_key(|(_, named, priority, overlap, _)| {
        std::cmp::Reverse((*named, *priority, *overlap))
    });

    let mut suggestions: Vec<Value> = matched
        .into_iter()
        .take(3)
        .map(|(name, _, _, _, status)| {
            let reason = match status {
                Some("high_signal") => {
                    "task matches a high-signal doctor (resolved/fired > 0.9 in playbook)"
                }
                Some("candidate_for_demotion") => {
                    "task matches a doctor advertised by the selected repository (demoted: ignored/fired > 0.8 in playbook)"
                }
                _ => "task matches a doctor advertised by the selected repository",
            };
            let mut obj = json!({
                "tool": "leio_code_doctor",
                "kind": name,
                "reason": reason,
            });
            if let Some(st) = status {
                obj["triage_status"] = json!(st);
            }
            obj
        })
        .collect();
    if !available.is_empty() && suggestions.is_empty() {
        suggestions.push(json!({
            "tool": "leio_code_doctor",
            "kind": "all",
            "reason": "profile exposes doctors; run the registered suite before a broad edit",
        }));
    }

    suggestions
}

fn risk_notes(
    files: &[ScoredFile],
    env_vars: &[ScoredEntity],
    redis_keys: &[ScoredEntity],
    deploy_targets: &[ScoredEntity],
) -> Vec<String> {
    let mut notes = BTreeSet::new();

    for file in files {
        let path = file.path.as_str();
        if path.contains("Cargo.toml")
            || path.contains("Cargo.lock")
            || path.contains("package.json")
            || path.contains("package-lock.json")
        {
            notes.insert("Manifest or lockfile changes can affect packaging, Docker builds, and plugin distribution.".to_string());
        }
        if path.contains("Dockerfile")
            || path.contains("entrypoint")
            || path.contains("smoke-docker")
        {
            notes.insert("Container/runtime changes should be verified with the Docker smoke path, not only unit tests.".to_string());
        }
        if path.starts_with("mcp/") || path.starts_with("apps-sdk/") {
            notes.insert("MCP and Apps SDK surfaces need tool-name and structuredContent parity after edits.".to_string());
        }
        if path.starts_with("src/doctors/") {
            notes.insert("Doctor changes should include focused regression tests plus self-contract coverage when they affect exposed surfaces.".to_string());
        }
    }

    if !env_vars.is_empty() {
        notes.insert("Env-var changes can affect deploy profiles and runtime auth; explain the variable before editing.".to_string());
    }
    if !redis_keys.is_empty() {
        notes.insert("Redis key changes can alter hot state/session contracts; inspect readers and writers together.".to_string());
    }
    if !deploy_targets.is_empty() {
        notes.insert("Deploy-target changes should keep health, smoke, rollback, profile, and secret-set lineage aligned.".to_string());
    }

    notes.into_iter().collect()
}

fn discover_agent_instructions(root: &Path, files: &[ScoredFile], limit: usize) -> Vec<Value> {
    let mut candidates = BTreeSet::new();

    for filename in AGENT_INSTRUCTION_FILENAMES {
        candidates.insert(PathBuf::from(filename));
    }
    candidates.insert(PathBuf::from(".github/copilot-instructions.md"));

    for dir in ranked_file_scope_dirs(files) {
        for filename in AGENT_INSTRUCTION_FILENAMES {
            candidates.insert(dir.join(filename));
        }
    }

    let mut discovered = candidates
        .into_iter()
        .filter_map(|relative_path| {
            let full_path = root.join(&relative_path);
            if !is_small_existing_file(&full_path) {
                return None;
            }
            let path = normalize_relative_path(&relative_path);
            Some(json!({
                "path": path,
                "kind": instruction_kind(&relative_path),
                "scope": instruction_scope(&relative_path),
                "line": 1,
                "trust_level": "repo_guidance_not_system",
                "reason": "agent instruction file discovered for the ranked context scope",
            }))
        })
        .collect::<Vec<_>>();

    discovered.sort_by(|left, right| {
        let left_path = left.get("path").and_then(Value::as_str).unwrap_or("");
        let right_path = right.get("path").and_then(Value::as_str).unwrap_or("");
        path_depth(left_path)
            .cmp(&path_depth(right_path))
            .then_with(|| left_path.cmp(right_path))
    });
    discovered.truncate(limit.clamp(6, 20));
    discovered
}

fn ranked_file_scope_dirs(files: &[ScoredFile]) -> BTreeSet<PathBuf> {
    let mut dirs = BTreeSet::new();

    for file in files {
        let Some(parent) = Path::new(&file.path).parent() else {
            continue;
        };
        let mut current = PathBuf::new();
        for component in parent.components().take(4) {
            current.push(component.as_os_str());
            dirs.insert(current.clone());
        }
    }

    dirs
}

fn discover_memory_banks(root: &Path, task_tokens: &[String], limit: usize) -> Vec<Value> {
    let mut candidates = BTreeSet::new();

    for filename in MEMORY_BANK_FILES {
        candidates.insert(PathBuf::from(filename));
    }

    for dirname in MEMORY_BANK_DIRS {
        let dir = root.join(dirname);
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_memory_doc_path(&path) {
                candidates.insert(PathBuf::from(dirname).join(entry.file_name()));
            }
        }
    }

    let mut discovered = candidates
        .into_iter()
        .filter_map(|relative_path| {
            let full_path = root.join(&relative_path);
            if !is_small_existing_file(&full_path) {
                return None;
            }
            let (line, matched_terms) = memory_match(&full_path, task_tokens);
            Some(json!({
                "path": normalize_relative_path(&relative_path),
                "kind": memory_kind(&relative_path),
                "scope": instruction_scope(&relative_path),
                "line": line,
                "matched_terms": matched_terms,
                "reason": "persistent agent memory source; read only the relevant lines before planning",
            }))
        })
        .collect::<Vec<_>>();

    discovered.sort_by(|left, right| {
        let left_terms = left
            .get("matched_terms")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        let right_terms = right
            .get("matched_terms")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        let left_path = left.get("path").and_then(Value::as_str).unwrap_or("");
        let right_path = right.get("path").and_then(Value::as_str).unwrap_or("");
        right_terms
            .cmp(&left_terms)
            .then_with(|| path_depth(left_path).cmp(&path_depth(right_path)))
            .then_with(|| left_path.cmp(right_path))
    });
    discovered.truncate(limit.clamp(4, 12));
    discovered
}

fn verification_anchors(
    root: &Path,
    files: &[ScoredFile],
    task_tokens: &[String],
    limit: usize,
) -> Vec<Value> {
    let anchor_re = Regex::new(r"#([A-Za-z][A-Za-z0-9_-]{2,})").expect("valid anchor regex");
    let mut anchors = Vec::new();
    let mut seen = HashSet::new();

    for file in files.iter().take(limit.clamp(6, 16)) {
        let full_path = root.join(&file.path);
        if !is_small_existing_file(&full_path) {
            continue;
        }
        let Ok(src) = fs::read_to_string(&full_path) else {
            continue;
        };
        for (idx, line) in src.lines().enumerate() {
            if !looks_like_comment_line(line) {
                continue;
            }
            for capture in anchor_re.captures_iter(line) {
                let Some(raw) = capture.get(1).map(|value| value.as_str()) else {
                    continue;
                };
                if looks_like_color_literal(raw) || !anchor_matches_task(raw, line, task_tokens) {
                    continue;
                }
                let anchor = format!("#{raw}");
                let key = format!("{}:{anchor}", file.path);
                if !seen.insert(key) {
                    continue;
                }
                anchors.push(json!({
                    "anchor": anchor,
                    "kind": "comment_anchor",
                    "path": file.path,
                    "line": idx + 1,
                    "source_field": "verification_anchors",
                    "reason": "task terms matched an explicit verification anchor in a ranked file",
                }));
                if anchors.len() >= limit.clamp(4, 16) {
                    return anchors;
                }
            }
        }
    }

    anchors
}

/// Diet mode compacts every zone item to a `{kind, source_field, path, line}`
/// reference: the pointed-to section already carries the full payload, and
/// the zone's job is ordering + purpose, not a second copy.
fn context_zones_with_detail(inputs: ContextZoneInputs<'_>, full: bool) -> Vec<Value> {
    vec![
        json!({
            "name": "instructions",
            "purpose": "Repo guidance the agent should inspect before planning edits",
            "items": inputs.agent_instructions.iter().take(if full { 8 } else { 4 }).map(|item| context_zone_ref(item, "instruction_source", "instruction_sources", full)).collect::<Vec<_>>(),
        }),
        json!({
            "name": "memory",
            "purpose": "Persistent project or session memory to consult without dumping chat history",
            "items": inputs.memory_banks.iter().take(if full { 6 } else { 4 }).map(|item| context_zone_ref(item, "memory_source", "memory_sources", full)).collect::<Vec<_>>(),
        }),
        json!({
            "name": "anchors",
            "purpose": "Task-specific verification anchors found in comments",
            "items": inputs.verification_anchors.iter().take(if full { 8 } else { 4 }).map(|item| context_zone_ref(item, "verification_anchor", "verification_anchors", full)).collect::<Vec<_>>(),
        }),
        json!({
            "name": "ranked_files",
            "purpose": "Primary bounded working set: hybrid lexical (IDF-weighted), identifier needles, intent routes, segment stems, symbols/env/redis/deploy cues—read top-first",
            "items": inputs.files.iter().take(12).map(|file| if full {
                json!({
                    "kind": "ranked_file",
                    "source_field": "files_to_read",
                    "path": file.path,
                    "score": file.score,
                    "reason": file.reasons.iter().cloned().collect::<Vec<_>>().join("; "),
                })
            } else {
                json!({
                    "kind": "ranked_file",
                    "source_field": "files_to_read",
                    "path": file.path,
                })
            }).collect::<Vec<_>>(),
            "related_entity_counts": {
                "symbols": inputs.symbols.len(),
                "env_vars": inputs.env_vars.len(),
                "redis_keys": inputs.redis_keys.len(),
                "deploy_targets": inputs.deploy_targets.len(),
            },
        }),
        json!({
            "name": "graph_followups",
            "purpose": "Structural queries to run before editing high-impact files or symbols",
            "items": inputs.graph_queries.iter().take(if full { 8 } else { 4 }).map(|item| context_zone_ref(item, "graph_query", "graph_queries", full)).collect::<Vec<_>>(),
        }),
        json!({
            "name": "verification",
            "purpose": "Suggested tests and doctors for the self-correction loop",
            "items": inputs.tests_to_run.iter().take(if full { 8 } else { 4 }).map(|item| context_zone_ref(item, "test_command", "tests_to_run", full))
                .chain(inputs.doctor_suggestions.iter().take(if full { 8 } else { 4 }).map(|item| context_zone_ref(item, "doctor_suggestion", "doctor_suggestions", full)))
                .collect::<Vec<_>>(),
        }),
        json!({
            "name": "risks",
            "purpose": "Context-specific hazards to account for in the plan and final review",
            "items": inputs.risk_notes.iter().take(8).map(|note| json!({
                "kind": "risk_note",
                "source_field": "risk_notes",
                "reason": note,
            })).collect::<Vec<_>>(),
        }),
    ]
}

fn context_zone_ref(item: &Value, kind: &str, source_field: &str, full: bool) -> Value {
    if full {
        json!({
            "kind": kind,
            "source_field": source_field,
            "path": item.get("path").cloned(),
            "line": item.get("line").cloned(),
            "tool": item.get("tool").cloned(),
            "command": item.get("command").cloned(),
            "anchor": item.get("anchor").cloned(),
            "reason": item.get("reason").cloned(),
        })
    } else {
        // Diet ref: the source section carries tool/command/reason; the
        // zone only needs to say where to look.
        json!({
            "kind": kind,
            "source_field": source_field,
            "path": item.get("path").cloned(),
            "line": item.get("line").cloned(),
        })
    }
}

fn execution_loop(
    tests_to_run: &[Value],
    doctor_suggestions: &[Value],
    graph_queries: &[Value],
) -> Vec<Value> {
    let mut loop_steps = vec![
        json!({
            "phase": "plan",
            "action": "Read instruction, memory, anchor, and ranked-file zones; keep the edit plan scoped to the selected working set.",
        }),
        json!({
            "phase": "inspect",
            "action": "Run graph follow-up queries before changing matched callable or import-heavy files.",
            "available_followups": graph_queries.len(),
        }),
        json!({
            "phase": "write_tests",
            "action": "Add or update the smallest test that proves the intended behavior before broad implementation.",
        }),
        json!({
            "phase": "implement",
            "action": "Make the minimal code and policy changes needed to satisfy the plan and tests.",
        }),
        json!({
            "phase": "verify",
            "action": "Run the suggested commands and iterate on failures until the scoped checks pass.",
            "suggested_commands": tests_to_run,
        }),
    ];

    if !doctor_suggestions.is_empty() {
        loop_steps.push(json!({
            "phase": "policy_check",
            "action": "Run the suggested LEIO doctors after implementation to catch profile-specific contract drift.",
            "suggested_doctors": doctor_suggestions,
        }));
    }

    loop_steps
}

fn selection_policy(limit: usize, selected_files: usize, intents: IntentHints) -> Value {
    json!({
        "strategy": "bounded_ranked_context",
        "reranker": "hybrid_sparse_idf_identifier_intent_segment_rrf_path_symbol_config_graph_optional_mtime",
        "max_files": limit,
        "selected_files": selected_files,
        "intent_routes_considered": intent_route_labels(intents),
        "noise_control": "Prefer the top ranked files and structural follow-ups instead of dumping the full repository.",
    })
}

fn instruction_kind(path: &Path) -> &'static str {
    match path.file_name().and_then(|value| value.to_str()) {
        Some(".cursorrules") => "cursor_rules",
        Some("codex.md") => "codex_instructions",
        Some("AGENTS.md") => "agent_instructions",
        Some("CLAUDE.md") => "claude_instructions",
        Some("GEMINI.md") => "gemini_instructions",
        Some("copilot-instructions.md") => "copilot_instructions",
        _ => "agent_instructions",
    }
}

fn memory_kind(path: &Path) -> &'static str {
    let normalized = normalize_relative_path(path);
    if normalized.contains("session") {
        "session_summary"
    } else {
        "memory_bank"
    }
}

fn instruction_scope(path: &Path) -> &'static str {
    if path
        .parent()
        .is_none_or(|parent| parent.as_os_str().is_empty())
        || normalize_relative_path(path).starts_with(".github/")
    {
        "repo"
    } else {
        "workspace_area"
    }
}

fn memory_match(path: &Path, task_tokens: &[String]) -> (usize, Vec<String>) {
    if task_tokens.is_empty() {
        return (1, Vec::new());
    }

    let Ok(src) = fs::read_to_string(path) else {
        return (1, Vec::new());
    };
    for (idx, line) in src.lines().enumerate() {
        let line_tokens = tokenize(line).into_iter().collect::<HashSet<_>>();
        let mut matched = task_tokens
            .iter()
            .filter(|token| line_tokens.contains(*token))
            .cloned()
            .collect::<Vec<_>>();
        matched.sort();
        matched.dedup();
        if !matched.is_empty() {
            return (idx + 1, matched);
        }
    }

    (1, Vec::new())
}

fn is_memory_doc_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|value| value.to_str()),
        Some("md" | "txt" | "json" | "jsonl")
    )
}

fn is_small_existing_file(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= MAX_DISCOVERY_DOC_BYTES)
}

fn looks_like_comment_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with("<!--")
        || trimmed.starts_with("--")
}

fn looks_like_color_literal(value: &str) -> bool {
    matches!(value.len(), 3 | 6 | 8) && value.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn anchor_matches_task(anchor: &str, line: &str, task_tokens: &[String]) -> bool {
    if task_tokens.is_empty() {
        return true;
    }
    let anchor_tokens = tokenize(anchor);
    let line_tokens = tokenize(line);
    task_tokens.iter().any(|token| {
        anchor_tokens
            .iter()
            .any(|anchor_token| anchor_token == token)
            || line_tokens.iter().any(|line_token| line_token == token)
    })
}

fn normalize_relative_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn path_depth(path: &str) -> usize {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .count()
}

/// Adjacent raw tokens as hyphen/underscore path slugs.
///
/// Uses original order and keeps stop words so `LEIO Code` still becomes
/// `leio-code` even though `code` is dropped from IDF tokens.
fn compound_path_tokens(task: &str) -> Vec<String> {
    let ordered = tokenize_keep_stops(task);
    let mut out = Vec::new();
    for pair in ordered.windows(2) {
        if pair[0].len() < 3 || pair[1].len() < 3 {
            continue;
        }
        out.push(format!("{}-{}", pair[0], pair[1]));
        out.push(format!("{}_{}", pair[0], pair[1]));
    }
    out
}

/// Bonus when a task token (len ≥ 3) equals a path segment stem — e.g. task `context` boosts
/// `src/context/mod.rs` beyond incidental substring matches elsewhere.
fn path_segment_match_bonus(task_tokens: &[String], compounds: &[String], path: &str) -> i64 {
    let segments: Vec<&str> = path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    let mut bonus = 0i64;
    for token in task_tokens {
        if token.len() < 3 {
            continue;
        }
        for seg in &segments {
            let stem = seg.rsplit_once('.').map(|(a, _)| a).unwrap_or(seg);
            if stem.eq_ignore_ascii_case(token.as_str()) {
                bonus += 8;
                break;
            }
        }
    }
    for compound in compounds {
        for seg in &segments {
            let stem = seg.rsplit_once('.').map(|(a, _)| a).unwrap_or(seg);
            if stem.eq_ignore_ascii_case(compound.as_str()) {
                bonus += 22;
                break;
            }
        }
    }
    bonus
}

fn sort_entities(entities: &mut [ScoredEntity]) {
    entities.sort_by(|left, right| {
        right.score.cmp(&left.score).then_with(|| {
            let left_path = left.value.get("path").and_then(Value::as_str).unwrap_or("");
            let right_path = right
                .value
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("");
            left_path.cmp(right_path)
        })
    });
}

fn match_score_idf(
    task_tokens: &[String],
    candidate: &str,
    exact_weight: i64,
    idf: &HashMap<String, f64>,
) -> i64 {
    if task_tokens.is_empty() {
        return 0;
    }
    // Most candidates are short identifiers. Borrow their normalized
    // components instead of allocating a String per word and a hash table.
    let normalized = normalize_token_boundaries(candidate);
    let candidate_tokens: Vec<_> = normalized
        .split_ascii_whitespace()
        .filter(|token| token.len() >= 2 && !STOP_WORDS.contains(token))
        .collect();
    if candidate_tokens.is_empty() {
        return 0;
    }
    let mut candidate_lower = None;
    let mut score = 0i64;

    for token in task_tokens {
        let token_str = token.as_str();
        let base = if candidate_tokens.contains(&token_str) {
            exact_weight
        } else if candidate_tokens
            .iter()
            .any(|candidate_token| fuzzy_token_match(token_str, candidate_token))
        {
            exact_weight / 2
        } else if token_str.len() >= 4
            && candidate_lower
                .get_or_insert_with(|| candidate.to_ascii_lowercase())
                .contains(token_str)
        {
            exact_weight / 3
        } else {
            0
        };
        if base != 0 {
            let mult = idf.get(token).copied().unwrap_or(1.0);
            score += (base as f64 * mult).round() as i64;
        }
    }

    score
}

fn fuzzy_token_match(left: &str, right: &str) -> bool {
    if left.len() < 3 || right.len() < 3 {
        return false;
    }
    if left.starts_with(right) || right.starts_with(left) {
        return true;
    }
    if left.len() >= 6 && right.len() >= 6 {
        return left.as_bytes()[..5] == right.as_bytes()[..5];
    }
    false
}

fn task_tokens(task: &str) -> Vec<String> {
    let mut tokens = tokenize(task);
    tokens.sort();
    tokens.dedup();
    tokens
}

/// Keep query tokenization and whole-word matches in source in sync.
/// Split HTTPServer at S. Requiring two letters on each side of the
/// acronym transition avoids splitting OAuth, IPv6 or plural APIs.
fn case_boundary(text: &[u8], at: usize) -> bool {
    at > 0
        && text[at].is_ascii_uppercase()
        && (text[at - 1].is_ascii_lowercase()
            || text[at - 1].is_ascii_digit()
            || (at >= 2
                && text[at - 1].is_ascii_uppercase()
                && text[at - 2].is_ascii_uppercase()
                && text.get(at + 1).is_some_and(u8::is_ascii_lowercase)
                && text.get(at + 2).is_some_and(u8::is_ascii_lowercase)))
}

fn normalize_token_boundaries(value: &str) -> String {
    let mut normalized = String::with_capacity(value.len());
    for (at, ch) in value.char_indices() {
        if ch.is_ascii_alphanumeric() {
            if case_boundary(value.as_bytes(), at) {
                normalized.push(' ');
            }
            normalized.push(ch.to_ascii_lowercase());
        } else {
            normalized.push(' ');
        }
    }

    normalized
}

fn tokenize_keep_stops(value: &str) -> Vec<String> {
    normalize_token_boundaries(value)
        .split_whitespace()
        .filter(|token| token.len() >= 2)
        .map(str::to_string)
        .collect()
}

fn tokenize(value: &str) -> Vec<String> {
    tokenize_keep_stops(value)
        .into_iter()
        .filter(|token| !STOP_WORDS.contains(&token.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_is_one_argument_of_the_command_it_goes_into() {
        for (path, word) in [
            ("stdlib/math/core.sio", "stdlib/math/core.sio"),
            ("a b.sio", "'a b.sio'"),
            ("x; rm -rf y.sio", "'x; rm -rf y.sio'"),
            ("$(id).sio", "'$(id).sio'"),
            ("it's.sio", "'it'\\''s.sio'"),
            ("-o.sio", "./-o.sio"),
            ("-o x.sio", "'./-o x.sio'"),
        ] {
            assert_eq!(shell_word(path), word, "{path}");
        }
    }
    use crate::model::{
        AccessKind, FileRecord, RepoIndex, SourceLanguage, SymbolKind, SymbolOccurrence,
    };

    fn test_index() -> RepoIndex {
        RepoIndex {
            version: 1,
            root: "/tmp/repo".to_string(),
            indexed_at: "2026-01-01T00:00:00Z".to_string(),
            files: vec![
                FileRecord {
                    path: "src/doctors/self_contract.rs".to_string(),
                    language: SourceLanguage::Rust,
                    bytes: 1000,
                    modified_unix_ms: 0,
                    symbols: vec![SymbolOccurrence {
                        name: "SelfContractDoctor".to_string(),
                        kind: SymbolKind::Struct,
                        path: "src/doctors/self_contract.rs".to_string(),
                        line: 42,
                        language: SourceLanguage::Rust,
                        qual_name: None,
                    }],
                    env_vars: Vec::new(),
                    redis_keys: Vec::new(),
                    subprocess_calls: Vec::new(),
                    http_calls: Vec::new(),
                    unresolved_edges: Vec::new(),
                },
                FileRecord {
                    path: "apps-sdk/server.js".to_string(),
                    language: SourceLanguage::JavaScript,
                    bytes: 2000,
                    modified_unix_ms: 0,
                    symbols: vec![SymbolOccurrence {
                        name: "buildVigorosBridgeInfo".to_string(),
                        kind: SymbolKind::Function,
                        path: "apps-sdk/server.js".to_string(),
                        line: 12,
                        language: SourceLanguage::JavaScript,
                        qual_name: None,
                    }],
                    env_vars: vec![crate::model::EnvVarOccurrence {
                        name: "LEIO_VIGOROS_MCP_URL".to_string(),
                        access: AccessKind::Read,
                        path: "apps-sdk/server.js".to_string(),
                        line: 14,
                        language: SourceLanguage::JavaScript,
                    }],
                    redis_keys: Vec::new(),
                    subprocess_calls: Vec::new(),
                    http_calls: Vec::new(),
                    unresolved_edges: Vec::new(),
                },
            ],
            deploy_targets: Vec::new(),
            profiles: Vec::new(),
            secret_sets: Vec::new(),
            env_files: Vec::new(),
            cross_language: Default::default(),
            k8s_configmaps: Vec::new(),
        }
    }

    #[test]
    fn rank_fusion_does_not_reward_missing_channels() {
        let file = |path: &str| ScoredFile {
            path: path.into(),
            language: "rust".into(),
            score: 0,
            explicit_match: ExplicitMatch::None,
            modified_unix_ms: 0,
            graph_proximity: 0,
            reasons: BTreeSet::new(),
            symbols: vec![],
            env_vars: vec![],
            redis_keys: vec![],
        };
        let ranked = finalize_file_ranking(
            vec![
                (
                    file("weak.rs"),
                    LayeredScore {
                        path: 1,
                        symbol: 0,
                        config: 0,
                    },
                ),
                (
                    file("matched.rs"),
                    LayeredScore {
                        path: 30,
                        symbol: 20,
                        config: 0,
                    },
                ),
            ],
            None,
        );
        assert_eq!(ranked[0].path, "matched.rs");
        // One real path match contributes one rank term, not three.
        assert!(ranked[1].score < 420);
        assert!(ranked[0].score > ranked[1].score * 2);
    }

    #[test]
    fn tokenize_splits_camel_case_and_ignores_stop_words() {
        assert_eq!(
            task_tokens("Fix the SelfContractDoctor packaging"),
            vec![
                "contract".to_string(),
                "doctor".to_string(),
                "fix".to_string(),
                "packaging".to_string(),
                "self".to_string(),
            ]
        );
    }

    #[test]
    fn local_node_hits_keep_boost_and_only_mark_cosine_files_as_bge_m3() {
        let file = |path: &str| ScoredFile {
            path: path.to_string(),
            language: "rust".to_string(),
            score: 10,
            explicit_match: ExplicitMatch::None,
            modified_unix_ms: 0,
            graph_proximity: 0,
            reasons: BTreeSet::new(),
            symbols: Vec::new(),
            env_vars: Vec::new(),
            redis_keys: Vec::new(),
        };
        let hit = |path: &str, cosine| crate::local_nodes::NodeHit {
            path: path.to_string(),
            kind: "function".to_string(),
            symbol: "marker".to_string(),
            score: 1,
            matched_relations: Vec::new(),
            snippet: String::new(),
            cosine,
        };
        let mut files = vec![file("src/semantic.rs"), file("src/lexical.rs")];
        let result = crate::local_nodes::DetailedSearchResult {
            hits: vec![
                hit("src/semantic.rs", Some(0.75)),
                hit("src/lexical.rs", None),
            ],
            semantic_source: crate::local_nodes::SemanticSource::OnDemand,
        };

        apply_local_node_hits(&mut files, &result);

        for file in &files {
            assert_eq!(file.score, 50);
            assert!(file.reasons.contains("local Arrow node/FCA hit"));
        }
        let semantic = files
            .iter()
            .find(|file| file.path == "src/semantic.rs")
            .expect("semantic file");
        let lexical = files
            .iter()
            .find(|file| file.path == "src/lexical.rs")
            .expect("lexical file");
        assert!(semantic.reasons.contains("BGE-M3 semantic cosine hit"));
        assert!(!lexical.reasons.contains("BGE-M3 semantic cosine hit"));
    }

    #[test]
    fn context_metadata_marks_absent_local_store_unavailable() {
        let env = build_context_bundle(
            &test_index(),
            Path::new("/tmp/no-such-leio-context-repo"),
            "self contract packaging",
            5,
            false,
        );
        assert_eq!(
            env.meta
                .as_ref()
                .and_then(|meta| meta.get("semantic_source")),
            Some(&Value::Null)
        );
    }

    #[test]
    fn context_bundle_ranks_files_and_suggests_followups() {
        let index = test_index();
        let env = build_context_bundle(
            &index,
            Path::new("/tmp/repo"),
            "fix Apps SDK VIGOROS bridge env and self contract packaging",
            5,
            false,
        );

        assert_eq!(env.kind, "context");
        assert!(env.summary.contains("context bundle"));
        assert!(env.warnings.is_empty());
        let bundle = &env.entities[0];
        let files = bundle
            .get("files_to_read")
            .and_then(Value::as_array)
            .expect("files");
        assert_eq!(
            files[0].get("path").and_then(Value::as_str),
            Some("apps-sdk/server.js")
        );
        assert!(
            bundle
                .get("tests_to_run")
                .and_then(Value::as_array)
                .expect("tests")
                .iter()
                .any(|item| item
                    .get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|command| command.contains("npm run check")))
        );
        let zone_names = bundle
            .get("context_zones")
            .and_then(Value::as_array)
            .expect("context zones")
            .iter()
            .filter_map(|item| item.get("name").and_then(Value::as_str))
            .collect::<Vec<_>>();
        assert_eq!(
            zone_names,
            vec![
                "instructions",
                "memory",
                "anchors",
                "ranked_files",
                "graph_followups",
                "verification",
                "risks",
            ]
        );
    }

    #[test]
    fn context_bundle_discovers_instructions_memory_and_verification_anchors() {
        let root = std::env::temp_dir().join(format!(
            "leio-code-context-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("time")
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join(".leio-code")).expect("memory dir");
        std::fs::create_dir_all(root.join("apps-sdk")).expect("apps dir");
        std::fs::write(
            root.join("AGENTS.md"),
            "Run focused tests before broad implementation.",
        )
        .expect("agents");
        std::fs::write(
            root.join(".leio-code/memory.md"),
            "Auth edge cases prefer canonical token verification.",
        )
        .expect("memory");
        std::fs::write(
            root.join("apps-sdk/server.js"),
            "// #auth-edge-case verifies canonical token handling\nfunction handler() {}\n",
        )
        .expect("source");

        let mut index = test_index();
        index.root = root.display().to_string();
        let env = build_context_bundle(
            &index,
            &root,
            "fix Apps SDK auth edge case canonical token handling",
            5,
            false,
        );
        let bundle = &env.entities[0];

        let instructions = bundle
            .get("instruction_sources")
            .and_then(Value::as_array)
            .expect("instructions");
        assert!(instructions.iter().any(|item| {
            item.get("path")
                .and_then(Value::as_str)
                .is_some_and(|path| path == "AGENTS.md")
        }));

        let memory = bundle
            .get("memory_sources")
            .and_then(Value::as_array)
            .expect("memory");
        assert!(memory.iter().any(|item| {
            item.get("path")
                .and_then(Value::as_str)
                .is_some_and(|path| path == ".leio-code/memory.md")
        }));

        let anchors = bundle
            .get("verification_anchors")
            .and_then(Value::as_array)
            .expect("anchors");
        assert!(anchors.iter().any(|item| {
            item.get("anchor")
                .and_then(Value::as_str)
                .is_some_and(|anchor| anchor == "#auth-edge-case")
        }));

        std::fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn path_segment_match_bonus_matches_file_or_dir_stem() {
        let task = "refine context ranking logic";
        let tokens = task_tokens(task);
        let compounds = compound_path_tokens(task);
        assert!(path_segment_match_bonus(&tokens, &compounds, "src/context.rs") >= 8);
        assert_eq!(
            path_segment_match_bonus(&tokens, &compounds, "src/foo/bar.rs"),
            0
        );
    }

    #[test]
    fn path_segment_match_bonus_joins_adjacent_tokens_into_hyphen_stems() {
        let task = "fix unified Example Ops auth brokering";
        let tokens = task_tokens(task);
        let compounds = compound_path_tokens(task);
        let example = path_segment_match_bonus(
            &tokens,
            &compounds,
            "example-ops/src/app/api/auth/shared.ts",
        );
        let assurant = path_segment_match_bonus(
            &tokens,
            &compounds,
            "assurant-ops/src/app/api/auth/me/route.ts",
        );
        assert!(example >= 22, "example-ops stem should match Example+Ops");
        assert!(example > assurant);
    }

    #[test]
    fn path_segment_match_bonus_recovers_leio_code_after_token_sort() {
        let task = "harden LEIO Code context ranking";
        let tokens = task_tokens(task);
        let compounds = compound_path_tokens(task);
        assert!(
            tokens.iter().all(|token| token != "code"),
            "code stays a stop word for IDF"
        );
        assert!(
            compounds.iter().any(|c| c == "leio-code"),
            "compounds={compounds:?}"
        );
        assert_eq!(
            path_segment_match_bonus(&tokens, &compounds, "leio-code/src/foo.rs"),
            22
        );
        assert_eq!(
            path_segment_match_bonus(&tokens, &compounds, "src/code-graph.rs"),
            0
        );
        assert_eq!(
            path_segment_match_bonus(&tokens, &compounds, "src/unrelated/mod.rs"),
            0
        );
    }

    #[test]
    fn compound_path_tokens_table() {
        let leio = compound_path_tokens("LEIO Code");
        assert!(leio.contains(&"leio-code".to_string()));
        assert!(leio.contains(&"leio_code".to_string()));
        let mcp = compound_path_tokens("MCP Tool");
        assert!(mcp.contains(&"mcp-tool".to_string()));
        assert!(!compound_path_tokens("Code LEIO").contains(&"leio-code".to_string()));
        assert!(!compound_path_tokens("LEIO the Code").contains(&"leio-code".to_string()));
    }

    #[test]
    fn rank_files_breaks_score_ties_with_recency() {
        let index = RepoIndex {
            version: 1,
            root: "/tmp/repo".to_string(),
            indexed_at: "2026-01-01T00:00:00Z".to_string(),
            files: vec![
                FileRecord {
                    path: "z/old.rs".to_string(),
                    language: SourceLanguage::Rust,
                    bytes: 10,
                    modified_unix_ms: 100,
                    symbols: vec![SymbolOccurrence {
                        name: "marker".to_string(),
                        kind: SymbolKind::Function,
                        path: "z/old.rs".to_string(),
                        line: 1,
                        language: SourceLanguage::Rust,
                        qual_name: None,
                    }],
                    env_vars: Vec::new(),
                    redis_keys: Vec::new(),
                    subprocess_calls: Vec::new(),
                    http_calls: Vec::new(),
                    unresolved_edges: Vec::new(),
                },
                FileRecord {
                    path: "z/new.rs".to_string(),
                    language: SourceLanguage::Rust,
                    bytes: 10,
                    modified_unix_ms: 999_999,
                    symbols: vec![SymbolOccurrence {
                        name: "marker".to_string(),
                        kind: SymbolKind::Function,
                        path: "z/new.rs".to_string(),
                        line: 1,
                        language: SourceLanguage::Rust,
                        qual_name: None,
                    }],
                    env_vars: Vec::new(),
                    redis_keys: Vec::new(),
                    subprocess_calls: Vec::new(),
                    http_calls: Vec::new(),
                    unresolved_edges: Vec::new(),
                },
            ],
            deploy_targets: Vec::new(),
            profiles: Vec::new(),
            secret_sets: Vec::new(),
            env_files: Vec::new(),
            cross_language: Default::default(),
            k8s_configmaps: Vec::new(),
        };
        let tokens = task_tokens("marker");
        let idf = sparse_token_idf(&index, &tokens, ContextAblation::Full);
        let intents = classify_intents("marker", &tokens);
        let needles = extract_identifier_needles("marker");
        let ranked = rank_files(
            &index,
            &tokens,
            "marker",
            10,
            &idf,
            intents,
            &needles,
            &ExplicitReferences::default(),
            None,
            ContextAblation::Full,
        );
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].path, "z/new.rs");
        assert_eq!(ranked[1].path, "z/old.rs");
    }

    fn marker_file(path: &str) -> FileRecord {
        FileRecord {
            path: path.to_string(),
            language: SourceLanguage::Rust,
            bytes: 10,
            modified_unix_ms: 100,
            symbols: vec![SymbolOccurrence {
                name: "marker".to_string(),
                kind: SymbolKind::Function,
                path: path.to_string(),
                line: 1,
                language: SourceLanguage::Rust,
                qual_name: None,
            }],
            env_vars: Vec::new(),
            redis_keys: Vec::new(),
            subprocess_calls: Vec::new(),
            http_calls: Vec::new(),
            unresolved_edges: Vec::new(),
        }
    }

    #[test]
    fn single_channel_idf_excludes_hidden_paths_and_symbols() {
        let mut index = test_index();
        index.files = vec![marker_file("alpha.rs"), marker_file("beta.rs")];
        let tokens = task_tokens("alpha marker");
        let paths = sparse_token_idf(&index, &tokens, ContextAblation::PathOnly);
        let symbols = sparse_token_idf(&index, &tokens, ContextAblation::AstSymbolOnly);
        assert_eq!(symbols["marker"], 1.0);
        assert_eq!(paths["alpha"], 1.0 + 1.5_f64.ln());
        assert_eq!(symbols["alpha"], 1.0 + 3.0_f64.ln());
        assert_eq!(paths["marker"], symbols["alpha"]);
    }

    #[test]
    fn document_frequency_counts_each_file_once_and_keeps_fields_separate() {
        let mut index = test_index();
        index.files = vec![marker_file("marker.rs"), marker_file("other.rs")];
        let repeated = index.files[0].symbols[0].clone();
        index.files[0].symbols.push(repeated);
        index.files[1].symbols[0].name = "Other".into();
        let terms = task_tokens("marker OTHER rsmarker markermarker");
        let weights = sparse_token_idf(&index, &terms, ContextAblation::Full);
        assert_eq!(weights["marker"], 1.0 + 1.5_f64.ln());
        assert_eq!(weights["other"], weights["marker"]);
        assert_eq!(weights["rsmarker"], 1.0 + 3.0_f64.ln());
        assert_eq!(weights["markermarker"], weights["rsmarker"]);
    }

    #[test]
    fn residual_description_removes_only_complete_indexed_paths() {
        let mut index = test_index();
        index.files = vec![marker_file("core/format.rs")];
        let task = "Compare `./core/format.rs:4` and core/format.rs with other/core/format.rs for `my_symbol`.";
        let refs = ExplicitReferences::from_task(task);
        let description = refs.description_without_files(task, &index).unwrap();
        assert_eq!(
            description.split_whitespace().collect::<Vec<_>>(),
            [
                "Compare",
                "and",
                "with",
                "other/core/format.rs",
                "for",
                "`my_symbol`."
            ]
        );
    }

    #[test]
    fn file_directives_do_not_supply_task_vocabulary() {
        let mut index = test_index();
        index.files = vec![marker_file("src/example.rs")];
        for task in [
            "Repair codec. Update src/example.rs.",
            "Repair codec. Edit `src/example.rs`.",
        ] {
            assert_eq!(
                ExplicitReferences::from_task(task)
                    .description_without_files(task, &index)
                    .as_deref(),
                Some("Repair codec")
            );
        }
        let task = "Update src/example.rs to support batches.";
        assert!(
            ExplicitReferences::from_task(task)
                .description_without_files(task, &index)
                .unwrap()
                .contains("Update")
        );
    }

    fn track_fixture_files(root: &Path) {
        for args in [&["init", "-q"][..], &["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(root)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }

    #[test]
    fn documentation_backlinks_require_topic_words_in_the_same_paragraph() {
        let root = tempfile::tempdir().unwrap();
        let mut index = test_index();
        index.files = vec![marker_file("src/probe.rs")];
        fs::create_dir(root.path().join("src")).unwrap();
        fs::write(root.path().join("src/probe.rs"), "").unwrap();
        for (name, body) in [
            ("a-crlf.md", "`src/probe.rs`\r\n\r\nLatency sampling"),
            ("b-spaces.md", "`src/probe.rs`\n \t\nLatency sampling"),
            ("z-same.rst", "`src/probe.rs`\r\nLatency sampling"),
        ] {
            fs::write(root.path().join(name), body).unwrap();
        }
        track_fixture_files(root.path());
        let bundle = build_context_bundle(
            &index,
            root.path(),
            "Latency sampling. Edit `src/probe.rs`.",
            2,
            true,
        );
        assert_eq!(bundle.entities[0]["files_to_read"][1]["path"], "z-same.rst");
    }

    #[test]
    fn markdown_backlinks_resolve_from_the_document_directory() {
        let root = tempfile::tempdir().unwrap();
        let mut index = test_index();
        index.files = vec![marker_file("src/probe.rs"), marker_file("src/frame.rs")];
        for dir in ["src", "docs/src"] {
            fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        for (name, text) in [
            ("src/probe.rs", ""),
            ("src/frame.rs", ""),
            ("docs/src/probe.rs", ""),
            ("docs/a-wrong.md", "Latency sampling [probe](src/probe.rs)"),
            (
                "docs/b-external.md",
                "Latency sampling [frame](https://example.invalid/#src/frame.rs)",
            ),
            (
                "docs/c-outside.md",
                "Latency sampling [probe](../../src/probe.rs)",
            ),
            (
                "docs/d-valid.md",
                "Latency sampling [probe](../src/probe.rs#L10)",
            ),
            (
                "src/guide.md",
                "Latency sampling [frame](<frame.rs> \"implementation\")",
            ),
        ] {
            fs::write(root.path().join(name), text).unwrap();
        }
        track_fixture_files(root.path());
        for (seed, doc) in [
            ("src/probe.rs", "docs/d-valid.md"),
            ("src/frame.rs", "src/guide.md"),
        ] {
            let task = format!("Latency sampling. Edit `{seed}`.");
            let bundle = build_context_bundle(&index, root.path(), &task, 2, true);
            assert_eq!(bundle.entities[0]["files_to_read"][1]["path"], doc);
        }
    }

    #[test]
    fn named_interfaces_retrieve_distinct_consumers_and_configuration_docs() {
        let root = tempfile::tempdir().unwrap();
        let mut index = test_index();
        index.files.clear();
        fs::create_dir(root.path().join("src")).unwrap();
        for (path, text, definitions) in [
            (
                "src/codec.rs",
                "",
                vec!["decode_frame", "FrameLength", "CommonType"],
            ),
            ("src/reader.rs", "decode_frame FrameLength", vec!["read"]),
            ("src/stream.rs", "FrameLength decode_frame", vec!["recv"]),
            ("src/near.rs", "decode_frames FrameLength", vec!["other"]),
            (
                "src/ambiguous.rs",
                "CommonType decode_frame",
                vec!["CommonType"],
            ),
        ] {
            fs::write(root.path().join(path), text).unwrap();
            let mut f = marker_file(path);
            let sym = f.symbols.pop().unwrap();
            f.symbols = definitions
                .into_iter()
                .map(|name| SymbolOccurrence {
                    name: name.into(),
                    ..sym.clone()
                })
                .collect();
            index.files.push(f);
        }
        index.files[0]
            .env_vars
            .push(crate::model::EnvVarOccurrence {
                name: "FRAME_WIDTH".into(),
                path: "src/codec.rs".into(),
                line: 1,
                access: crate::model::AccessKind::Read,
                language: SourceLanguage::Rust,
            });
        fs::write(
            root.path().join("reference.rst"),
            "Set FRAME_WIDTH on binary input.",
        )
        .unwrap();
        fs::write(
            root.path().join("old.md"),
            "Set FRAME_WIDTH_V2 on binary input.",
        )
        .unwrap();
        track_fixture_files(root.path());
        let result = build_context_bundle(
            &index,
            root.path(),
            "Change frame decoding. Edit `src/codec.rs`.",
            4,
            true,
        );
        let paths: Vec<_> = result.entities[0]["files_to_read"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["path"].as_str().unwrap())
            .collect();
        assert_eq!(
            paths,
            [
                "src/codec.rs",
                "src/reader.rs",
                "src/stream.rs",
                "reference.rst"
            ]
        );
    }

    #[test]
    fn verification_companions_require_package_and_definition_evidence() {
        let root = tempfile::tempdir().unwrap();
        let mut index = test_index();
        index.files.clear();
        for (path, text, names, kind) in [
            (
                "alpha/src/wire.rs",
                "Envelope Signature Common Shared",
                vec![],
                SymbolKind::Function,
            ),
            (
                "alpha/src/types.rs",
                "",
                vec!["Envelope", "Signature"],
                SymbolKind::Struct,
            ),
            (
                "alpha/src/weak.rs",
                "",
                vec!["Common", "Shared"],
                SymbolKind::Struct,
            ),
            ("alpha/src/other.rs", "", vec!["Shared"], SymbolKind::Struct),
            (
                "alpha/tests/check.rs",
                "",
                vec!["decodes_wire_messages"],
                SymbolKind::Function,
            ),
            (
                "alpha/tests/near.rs",
                "",
                vec!["decodes_wireless_messages"],
                SymbolKind::Function,
            ),
            (
                "beta/tests/check.rs",
                "",
                vec!["validates_wire_messages", "reads_wire_headers"],
                SymbolKind::Function,
            ),
        ] {
            let full = root.path().join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, text).unwrap();
            let mut file = marker_file(path);
            let template = file.symbols.pop().unwrap();
            file.symbols = names
                .into_iter()
                .map(|name| SymbolOccurrence {
                    name: name.into(),
                    kind,
                    ..template.clone()
                })
                .collect();
            index.files.push(file);
        }
        for package in ["alpha", "beta"] {
            fs::write(root.path().join(package).join("Cargo.toml"), "").unwrap();
        }
        let bundle = build_context_bundle(
            &index,
            root.path(),
            "CI coverage. Edit `alpha/src/wire.rs`.",
            4,
            true,
        );
        let paths: Vec<_> = bundle.entities[0]["files_to_read"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["path"].as_str().unwrap())
            .collect();
        assert_eq!(
            paths[..3],
            [
                "alpha/src/wire.rs",
                "alpha/tests/check.rs",
                "alpha/src/types.rs"
            ]
        );
    }

    #[test]
    fn scoped_source_evidence_disambiguates_equal_component_names() {
        let root = tempfile::tempdir().unwrap();
        let mut index = test_index();
        index.files = vec![marker_file("a/codec.rs"), marker_file("b/codec.rs")];
        for (path, text) in [
            ("a", "fn marker() {}"),
            ("b", "// validate sampleWidth and channelCount"),
        ] {
            fs::create_dir(root.path().join(path)).unwrap();
            fs::write(root.path().join(path).join("codec.rs"), text).unwrap();
        }
        let env = build_context_bundle(
            &index,
            root.path(),
            "fix(codec): validate sample width and channel count",
            2,
            true,
        );
        assert_eq!(env.entities[0]["files_to_read"][0]["path"], "b/codec.rs");
    }

    #[test]
    fn component_scopes_match_complete_path_segments_and_keep_named_files_first() {
        let root = tempfile::tempdir().unwrap();
        let mut index = test_index();
        index.files = vec![
            marker_file("a/panel_old/model.rs"),
            marker_file("z/panel/model.rs"),
        ];
        for task in [
            "fix(panel): change model",
            "change model in the panel module",
            "change model under z/panel",
        ] {
            let env = build_context_bundle(&index, root.path(), task, 2, true);
            assert_eq!(
                env.entities[0]["files_to_read"][0]["path"], "z/panel/model.rs",
                "{task}"
            );
        }
        let env = build_context_bundle(
            &index,
            root.path(),
            "fix(panel): edit a/panel_old/model.rs",
            2,
            false,
        );
        assert_eq!(
            env.entities[0]["files_to_read"][0]["path"],
            "a/panel_old/model.rs"
        );
    }

    #[test]
    fn named_seed_retrieves_repeated_existing_companions_with_a_bounded_budget() {
        let root = tempfile::tempdir().unwrap();
        let mut index = test_index();
        index.files = vec![marker_file("z/model.rs"), marker_file("a/model_tests.rs")];
        for path in ["review.md", "unused.md", "once.md"] {
            fs::write(root.path().join(path), "context").unwrap();
        }
        let mut pb = crate::playbook::Playbook::default();
        pb.co_edits.insert(
            "z/model.rs".into(),
            [
                ("../outside.rs".into(), 8),
                ("removed.rs".into(), 7),
                ("review.md".into(), 3),
                ("unused.md".into(), 2),
                ("once.md".into(), 1),
            ]
            .into(),
        );
        crate::playbook::save_playbook(root.path(), &pb).unwrap();
        let env =
            build_context_bundle(&index, root.path(), "change tests for z/model.rs", 2, false);
        let files = env.entities[0]["files_to_read"].as_array().unwrap();
        assert_eq!(files[0]["path"], "z/model.rs");
        assert_eq!(files[1]["path"], "review.md");
        assert!(
            files[1]["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r.as_str().unwrap().contains("3 focused commits"))
        );
    }

    #[test]
    fn doctor_descriptions_match_distinct_terms_and_names_take_precedence() {
        let catalog = vec![
            (
                "release-check".into(),
                "Checks container images and package contents".into(),
            ),
            ("container-layout".into(), "Checks paths".into()),
        ];
        let suggestions = doctor_suggestions(&catalog, &task_tokens("container images"), None);
        assert_eq!(suggestions[0]["kind"], "container-layout");
        assert_eq!(suggestions[1]["kind"], "release-check");
        let suggestions = doctor_suggestions(&catalog, &task_tokens("images images"), None);
        assert_eq!(suggestions[0]["kind"], "all");
    }

    #[test]
    fn explicit_references_survive_truncation_and_keep_the_matched_definition() {
        let root = tempfile::tempdir().unwrap();
        let mut index = test_index();
        let mut target = marker_file("lib/a b.rs");
        target.symbols[0].name = "resolveEntry".into();
        target.symbols[0].qual_name = Some("Resolver::resolveEntry".into());
        let mut decoy = marker_file("src/resolve_entry_dependencies.rs");
        decoy.symbols[0].name = "resolveEntryDependencies".into();
        index.files = vec![decoy, target];
        let query = |task: &str| build_context_bundle(&index, root.path(), task, 1, false).entities;
        for name in [
            "resolveEntry",
            "`Resolver::resolveEntry`",
            "`Resolver.resolveEntry`",
        ] {
            let task = format!("Review {name} dependencies");
            let entities = query(&task);
            let file = &entities[0]["files_to_read"][0];
            assert_eq!(file["path"], "lib/a b.rs");
            assert_eq!(file["symbols"][0]["name"], "resolveEntry");
            assert_eq!(entities[0]["symbols"][0]["name"], "resolveEntry");
            assert_eq!(file["reasons"][0], "exact symbol definition in task");
        }
        let entities = query("Review resolveEntryDependencies in `./lib/a b.rs:1`");
        assert_eq!(entities[0]["files_to_read"][0]["path"], "lib/a b.rs");
        assert_eq!(
            entities[0]["files_to_read"][0]["reasons"][0],
            "exact repository path in task"
        );
    }

    #[test]
    fn empty_call_syntax_does_not_name_a_definition() {
        let refs = ExplicitReferences::from_task("return `()` from handler");
        assert!(refs.names.is_empty());
        assert!(refs.qualified_names.is_empty());
        let refs = ExplicitReferences::from_task("call `run()` and parse()");
        assert_eq!(refs.names, HashSet::from(["run".into(), "parse".into()]));
    }

    #[test]
    fn case_boundaries_distinguish_an_acronym_from_a_plural() {
        assert_eq!(
            normalize_token_boundaries("HTTPServer XMLParser OAuth APIs IPv6 getURLValue"),
            "http server xml parser oauth apis ipv6 get url value"
        );
        assert_eq!(normalize_token_boundaries("αHTTPServer"), " http server");
    }

    #[test]
    fn plain_prose_and_path_suffixes_are_not_explicit_references_to_a_definition() {
        let refs = ExplicitReferences::from_task("Review the marker in other/src/lib.rs");
        assert!(!refs.names.contains("Review"));
        assert!(!refs.names.contains("marker"));
        assert!(!refs.paths.contains_key("src/lib.rs"));
        assert!(refs.paths.contains_key("other/src/lib.rs"));
    }

    /// Every seed path imports `z/neighbor.rs`, so proximity fires whichever files
    /// the lexical channels happen to seed from.
    fn graph_cache_pointing_at(neighbor: &str, seeds: &[&str]) -> ContextGraph {
        let importers: serde_json::Map<String, Value> = seeds
            .iter()
            .map(|seed| {
                (
                    (*seed).to_string(),
                    json!([{
                        "raw_import": "use crate::neighbor;",
                        "file_iri": "urn:test:file:neighbor",
                        "path": neighbor,
                        "language": "rust",
                        "line": 1
                    }]),
                )
            })
            .collect();
        serde_json::from_value(json!({
            "version": 1,
            "revision": "test",
            "graph_iri": "urn:test:graph",
            "symbols": {},
            "symbol_lookup_name": {},
            "symbol_lookup_qual_name": {},
            "files": {},
            "file_lookup_path": {},
            "callers_by_symbol": {},
            "callees_by_symbol": {},
            "callsites_by_symbol": {},
            "file_symbols": {},
            "importers_by_target_path": importers
        }))
        .expect("graph cache fixture")
    }

    #[test]
    fn graph_proximity_reorders_ties_without_changing_any_score() {
        // Proximity is indirect evidence. It may order files the direct channels
        // scored equally; it must never rewrite a score and push a weaker match
        // past a stronger one. A flat additive bonus did exactly that, demoting a
        // file that led on direct evidence by fewer points than the bonus.
        let seeds = [
            "marker/one.rs",
            "marker/two.rs",
            "marker/three.rs",
            "marker/four.rs",
            "marker/five.rs",
        ];
        let mut files: Vec<FileRecord> = seeds.iter().map(|path| marker_file(path)).collect();
        files.push(marker_file("z/neighbor.rs"));
        let index = RepoIndex {
            version: 1,
            root: "/tmp/repo".to_string(),
            indexed_at: "2026-01-01T00:00:00Z".to_string(),
            files,
            deploy_targets: Vec::new(),
            profiles: Vec::new(),
            secret_sets: Vec::new(),
            env_files: Vec::new(),
            cross_language: Default::default(),
            k8s_configmaps: Vec::new(),
        };
        let cache = graph_cache_pointing_at("z/neighbor.rs", &seeds);

        let tokens = task_tokens("marker");
        let idf = sparse_token_idf(&index, &tokens, ContextAblation::Full);
        let intents = classify_intents("marker", &tokens);
        let needles = extract_identifier_needles("marker");
        let rank = |cache: Option<&ContextGraph>| {
            rank_files(
                &index,
                &tokens,
                "marker",
                10,
                &idf,
                intents,
                &needles,
                &ExplicitReferences::default(),
                cache,
                ContextAblation::Full,
            )
        };
        let plain = rank(None);
        let with_graph = rank(Some(&cache));

        let plain_scores: Vec<i64> = plain.iter().map(|file| file.score).collect();
        let graph_scores: Vec<i64> = with_graph.iter().map(|file| file.score).collect();
        assert_eq!(
            graph_scores, plain_scores,
            "graph proximity must order files, never restate their score"
        );
        for pair in with_graph.windows(2) {
            assert!(
                pair[0].score >= pair[1].score,
                "proximity must not lift a lower-scoring file above a higher one: {with_graph:?}"
            );
        }
        let neighbor = with_graph
            .iter()
            .find(|file| file.path == "z/neighbor.rs")
            .expect("neighbor stays in the bundle");
        assert!(
            neighbor
                .reasons
                .iter()
                .any(|reason| reason.starts_with("graph proximity")),
            "proximity evidence must still be reported: {:?}",
            neighbor.reasons
        );
        // The tier has to ride on the row. Later stages re-sort the bundle, so a tier
        // held only inside the ranking function is silently dropped by the next sort.
        assert_eq!(
            neighbor.graph_proximity, 2,
            "import-edge proximity must be carried on the row for later sorts"
        );
    }

    #[test]
    fn call_chain_proximity_ignores_same_named_symbols_in_other_files() {
        // `marker` is defined in the seed and again in an unrelated file. Resolving
        // seeds by bare name unions the call neighborhood of every same-named symbol,
        // and trait-impl names like `run` or `name` recur in a hundred files, so the
        // set stops describing proximity. Seeds must resolve to their own identity.
        let index = RepoIndex {
            version: 1,
            root: "/tmp/repo".to_string(),
            indexed_at: "2026-01-01T00:00:00Z".to_string(),
            files: vec![marker_file("marker/one.rs"), marker_file("z/decoy.rs")],
            deploy_targets: Vec::new(),
            profiles: Vec::new(),
            secret_sets: Vec::new(),
            env_files: Vec::new(),
            cross_language: Default::default(),
            k8s_configmaps: Vec::new(),
        };
        let neighbor = |path: &str, iri: &str| {
            json!({
                "iri": iri,
                "name": "marker",
                "qual_name": "marker",
                "kind": "function",
                "path": path,
                "line": 1
            })
        };
        let cache: ContextGraph = serde_json::from_value(json!({
            "version": 1,
            "revision": "test",
            "graph_iri": "urn:test:graph",
            "symbols": {},
            // Both definitions share a name; only one lives in the seed file.
            "symbol_lookup_name": { "marker": ["urn:sym:seed", "urn:sym:far"] },
            "symbol_lookup_qual_name": {},
            "files": {},
            "file_lookup_path": { "marker/one.rs": ["urn:file:one"] },
            "file_symbols": { "urn:file:one": [neighbor("marker/one.rs", "urn:sym:seed")] },
            // Only the unrelated definition reaches the decoy.
            "callees_by_symbol": { "urn:sym:far": [neighbor("z/decoy.rs", "urn:sym:decoy")] },
            "callers_by_symbol": {},
            "callsites_by_symbol": {}
        }))
        .expect("graph cache fixture");

        let tokens = task_tokens("marker");
        let idf = sparse_token_idf(&index, &tokens, ContextAblation::Full);
        let intents = classify_intents("marker", &tokens);
        let needles = extract_identifier_needles("marker");
        let ranked = rank_files(
            &index,
            &tokens,
            "marker",
            10,
            &idf,
            intents,
            &needles,
            &ExplicitReferences::default(),
            Some(&cache),
            ContextAblation::Full,
        );

        let decoy = ranked
            .iter()
            .find(|file| file.path == "z/decoy.rs")
            .expect("decoy stays in the bundle");
        assert!(
            !decoy
                .reasons
                .iter()
                .any(|reason| reason.starts_with("graph proximity")),
            "a same-named symbol in another file must not create proximity: {:?}",
            decoy.reasons
        );
    }

    #[test]
    fn intent_route_prefers_tests_when_task_mentions_testing() {
        let index = RepoIndex {
            version: 1,
            root: "/tmp/repo".to_string(),
            indexed_at: "2026-01-01T00:00:00Z".to_string(),
            files: vec![
                FileRecord {
                    path: "src/helper.rs".to_string(),
                    language: SourceLanguage::Rust,
                    bytes: 10,
                    modified_unix_ms: 500,
                    symbols: vec![SymbolOccurrence {
                        name: "helper".to_string(),
                        kind: SymbolKind::Function,
                        path: "src/helper.rs".to_string(),
                        line: 1,
                        language: SourceLanguage::Rust,
                        qual_name: None,
                    }],
                    env_vars: Vec::new(),
                    redis_keys: Vec::new(),
                    subprocess_calls: Vec::new(),
                    http_calls: Vec::new(),
                    unresolved_edges: Vec::new(),
                },
                FileRecord {
                    path: "tests/helper.rs".to_string(),
                    language: SourceLanguage::Rust,
                    bytes: 10,
                    modified_unix_ms: 500,
                    symbols: vec![SymbolOccurrence {
                        name: "helper".to_string(),
                        kind: SymbolKind::Function,
                        path: "tests/helper.rs".to_string(),
                        line: 1,
                        language: SourceLanguage::Rust,
                        qual_name: None,
                    }],
                    env_vars: Vec::new(),
                    redis_keys: Vec::new(),
                    subprocess_calls: Vec::new(),
                    http_calls: Vec::new(),
                    unresolved_edges: Vec::new(),
                },
            ],
            deploy_targets: Vec::new(),
            profiles: Vec::new(),
            secret_sets: Vec::new(),
            env_files: Vec::new(),
            cross_language: Default::default(),
            k8s_configmaps: Vec::new(),
        };
        let task = "fix helper unit test regression";
        let tokens = task_tokens(task);
        let idf = sparse_token_idf(&index, &tokens, ContextAblation::Full);
        let intents = classify_intents(&task.to_ascii_lowercase(), &tokens);
        assert!(intents.wants_tests);
        let needles = extract_identifier_needles(task);
        let ranked = rank_files(
            &index,
            &tokens,
            task,
            10,
            &idf,
            intents,
            &needles,
            &ExplicitReferences::default(),
            None,
            ContextAblation::Full,
        );
        assert_eq!(ranked[0].path, "tests/helper.rs");
    }

    #[test]
    fn identifier_needle_boosts_file_defining_that_symbol() {
        let index = RepoIndex {
            version: 1,
            root: "/tmp/repo".to_string(),
            indexed_at: "2026-01-01T00:00:00Z".to_string(),
            files: vec![
                FileRecord {
                    path: "src/other.rs".to_string(),
                    language: SourceLanguage::Rust,
                    bytes: 10,
                    modified_unix_ms: 100,
                    symbols: vec![SymbolOccurrence {
                        name: "UnrelatedFn".to_string(),
                        kind: SymbolKind::Function,
                        path: "src/other.rs".to_string(),
                        line: 1,
                        language: SourceLanguage::Rust,
                        qual_name: None,
                    }],
                    env_vars: Vec::new(),
                    redis_keys: Vec::new(),
                    subprocess_calls: Vec::new(),
                    http_calls: Vec::new(),
                    unresolved_edges: Vec::new(),
                },
                FileRecord {
                    path: "src/target.rs".to_string(),
                    language: SourceLanguage::Rust,
                    bytes: 10,
                    modified_unix_ms: 100,
                    symbols: vec![SymbolOccurrence {
                        name: "SelfContractDoctor".to_string(),
                        kind: SymbolKind::Struct,
                        path: "src/target.rs".to_string(),
                        line: 2,
                        language: SourceLanguage::Rust,
                        qual_name: None,
                    }],
                    env_vars: Vec::new(),
                    redis_keys: Vec::new(),
                    subprocess_calls: Vec::new(),
                    http_calls: Vec::new(),
                    unresolved_edges: Vec::new(),
                },
            ],
            deploy_targets: Vec::new(),
            profiles: Vec::new(),
            secret_sets: Vec::new(),
            env_files: Vec::new(),
            cross_language: Default::default(),
            k8s_configmaps: Vec::new(),
        };
        let task = "refactor SelfContractDoctor packaging";
        let tokens = task_tokens(task);
        let idf = sparse_token_idf(&index, &tokens, ContextAblation::Full);
        let intents = classify_intents(&task.to_ascii_lowercase(), &tokens);
        let needles = extract_identifier_needles(task);
        assert!(
            needles.iter().any(|n| n.contains("SelfContractDoctor")),
            "needles={needles:?}"
        );
        let ranked = rank_files(
            &index,
            &tokens,
            task,
            10,
            &idf,
            intents,
            &needles,
            &ExplicitReferences::default(),
            None,
            ContextAblation::Full,
        );
        assert_eq!(ranked[0].path, "src/target.rs");
    }

    #[test]
    fn default_bundle_is_a_diet_and_full_restores_the_exhaustive_shape() {
        let index = test_index();
        let root = temp_context_root();
        let diet = build_context_bundle(
            &index,
            &root,
            "fix Apps SDK VIGOROS bridge env and self contract packaging",
            5,
            false,
        );
        let bundle = &diet.entities[0];

        // Duplicated legacy keys stay out of the default bundle.
        assert!(bundle.get("agent_instructions").is_none());
        assert!(bundle.get("memory_banks").is_none());
        // Meta carries no capabilities block in the diet.
        assert!(
            diet.meta
                .as_ref()
                .and_then(|meta| meta.get("workspace_capabilities"))
                .is_none_or(|value| value.is_null())
        );
        // Per-file entity lists are capped with counts alongside.
        for file in bundle
            .get("files_to_read")
            .and_then(Value::as_array)
            .unwrap_or(&Vec::new())
        {
            let symbols = file
                .get("symbols")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            assert!(symbols <= 3, "diet caps per-file symbols at 3");
            assert!(file.get("symbol_count").is_some());
        }
        // Zone items are compact references, not second copies.
        for zone in bundle
            .get("context_zones")
            .and_then(Value::as_array)
            .unwrap_or(&Vec::new())
        {
            for item in zone
                .get("items")
                .and_then(Value::as_array)
                .unwrap_or(&Vec::new())
            {
                assert!(
                    item.get("reason").is_none() || zone.get("name") == Some(&json!("risks")),
                    "diet zone refs drop the reason payload"
                );
            }
        }

        let exhaustive = build_context_bundle(
            &index,
            &root,
            "fix Apps SDK VIGOROS bridge env and self contract packaging",
            5,
            true,
        );
        let full_bundle = &exhaustive.entities[0];
        assert!(
            exhaustive
                .meta
                .as_ref()
                .and_then(|meta| meta.get("workspace_capabilities"))
                .is_some_and(|value| !value.is_null())
        );
        assert!(full_bundle.get("agent_instructions").is_some());

        let _ = fs::remove_dir_all(&root);
    }

    fn temp_context_root() -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("leio-context-diet-{nanos}"));
        fs::create_dir_all(&dir).expect("temp root");
        dir
    }

    #[test]
    fn bundle_surfaces_retrieval_signals() {
        let index = test_index();
        let env = build_context_bundle(
            &index,
            Path::new("/tmp/repo"),
            "deploy docker smoke test for JWT auth",
            5,
            false,
        );
        let bundle = &env.entities[0];
        let signals = bundle.get("retrieval_signals").expect("retrieval_signals");
        assert_eq!(signals.get("sparse_idf_weighting"), Some(&json!(true)));
        let routes = signals
            .get("intent_routes_considered")
            .and_then(Value::as_array)
            .expect("routes");
        assert!(!routes.is_empty());
        assert_eq!(signals.get("graph_cache_loaded"), Some(&json!(false)));
        assert!(
            signals
                .get("code_graph_refresh_hint")
                .and_then(Value::as_str)
                .is_some_and(|hint| hint.contains("export code-graph")),
            "expected actionable hint when graph cache is absent, got {:?}",
            signals.get("code_graph_refresh_hint")
        );
    }

    #[test]
    fn path_intent_applies_at_the_root_and_at_package_depth() {
        for (task, path) in [
            ("test", "tests/parser.rs"),
            ("test", "test/parser.js"),
            ("docker", "deploy/config.yml"),
            ("frontend", "components/Menu.ts"),
            ("auth", "auth/handlers.py"),
        ] {
            let hints = classify_intents(task, &task_tokens(task));
            let expected = intent_path_bonus(&format!("package/{path}"), hints);
            assert!(expected.0 > 0);
            assert_eq!(intent_path_bonus(path, hints), expected);
        }
    }

    #[test]
    fn test_filename_can_corroborate_a_definition_in_one_ranking_channel() {
        let terms = task_tokens("marker");
        for (path, expected) in [("tests/test_marker.py", 34), ("tests/test_other.py", 14)] {
            let mut layers = (4, 30, 0);
            let mut reasons = BTreeSet::new();
            apply_query_coverage_and_role_priors(
                &marker_file(path),
                &terms,
                &HashMap::new(),
                classify_intents("marker", &terms),
                &ExplicitReferences::default(),
                &mut layers.0,
                &mut layers.1,
                &mut layers.2,
                &mut reasons,
            );
            assert_eq!(layers, (expected, 0, 0));
            assert_eq!(reasons.is_empty(), expected == 14);
        }
    }

    #[test]
    fn test_file_and_symbol_role_classifiers() {
        assert!(is_test_like_file_path("tests/watch_smoke.rs"));
        assert!(is_test_like_file_path("test/parse.js"));
        assert!(is_test_like_file_path("mcp/tools.test.js"));
        assert!(is_test_like_file_path("scripts/test_benchmark_models.py"));
        assert!(!is_test_like_file_path("src/context.rs"));
        assert!(!is_test_like_file_path("mcp/tools.js"));

        assert!(is_likely_test_symbol_name("test_bundle_ranking"));
        assert!(is_likely_test_symbol_name("gate_promotes_when_improved"));
        assert!(!is_likely_test_symbol_name("build_context_bundle"));
    }

    #[test]
    fn morphological_prefix_matching_links_stems() {
        assert!(fuzzy_token_match("configurable", "configure"));
        assert!(fuzzy_token_match("validation", "validate"));
        assert!(!fuzzy_token_match("catastrophe", "catalog"));
    }

    #[test]
    fn upsert_scored_file_supports_manifest_and_doc_partners() {
        let index = test_index();
        let mut files = Vec::new();
        upsert_scored_file(
            &mut files,
            &index,
            "schema/leio-code-mcp-service-descriptor.json",
            850,
            "playbook co-edit with `mcp/tools.js` (6x)",
        );
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].path,
            "schema/leio-code-mcp-service-descriptor.json"
        );
        assert_eq!(files[0].language, "manifest");
        assert_eq!(files[0].score, 850);
    }
}

//! Read just the relationships used by context. Full graph queries also need
//! the symbol directory, reverse name indexes, raw imports and call sites.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::code_graph::{
    CachedGraphImport, CachedGraphImporter, CachedGraphNeighbor, CodeGraphQueryCache,
    QUERY_CACHE_VERSION, code_graph_refresh_reason, default_code_graph_cache_path,
    default_code_graph_output_dir,
};
use crate::model::RepoIndex;

#[derive(Deserialize)]
pub(super) struct ContextGraph {
    #[serde(default)]
    query_cache_version: u32,
    pub file_lookup_path: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub file_import_details: BTreeMap<String, Vec<CachedGraphImport>>,
    #[serde(default)]
    pub importers_by_target_path: BTreeMap<String, Vec<CachedGraphImporter>>,
    pub file_symbols: BTreeMap<String, Vec<CachedGraphNeighbor>>,
    pub callers_by_symbol: BTreeMap<String, Vec<CachedGraphNeighbor>>,
    pub callees_by_symbol: BTreeMap<String, Vec<CachedGraphNeighbor>>,
}

impl ContextGraph {
    pub fn load(index: &RepoIndex, root: &Path, diff: bool) -> Option<Self> {
        let dir = default_code_graph_output_dir(root);
        // Only diff mode may trigger a refresh. Its best-effort loader can
        // also return a stale cache if rebuilding is unavailable.
        let full = if diff {
            Some(crate::graph_query::ensure_or_load_graph_query_cache(
                index, root,
            )?)
        } else {
            None
        };
        if code_graph_refresh_reason(index, &dir).is_some() {
            return None;
        }
        if let Some(cache) = full {
            return Some(cache.into());
        }
        let bytes = std::fs::read(default_code_graph_cache_path(&dir)).ok()?;
        let cache: Self = serde_json::from_slice(&bytes).ok()?;
        (cache.query_cache_version == QUERY_CACHE_VERSION).then_some(cache)
    }
}

// Diff mode can already have a full cache from a synchronous graph refresh.
impl From<CodeGraphQueryCache> for ContextGraph {
    fn from(cache: CodeGraphQueryCache) -> Self {
        Self {
            query_cache_version: cache.query_cache_version,
            file_lookup_path: cache.file_lookup_path,
            file_import_details: cache.file_import_details,
            importers_by_target_path: cache.importers_by_target_path,
            file_symbols: cache.file_symbols,
            callers_by_symbol: cache.callers_by_symbol,
            callees_by_symbol: cache.callees_by_symbol,
        }
    }
}

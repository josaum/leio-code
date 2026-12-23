//! In-memory projection for the local encoder. Retain file IDs, callable names
//! and unresolved calls only. Never construct an RDF export or open its cache.
use super::{
    ImportResolverContext, build_import_resolver_context, is_callable_kind, parse_file_graph,
    resolve_import_paths, walk_file_graph,
};
use crate::model::RepoIndex;
use anyhow::{Result, ensure};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use tree_sitter::Node;

const MAX_FACTS: usize = 2_000_000;

#[derive(Eq, Hash, PartialEq, Debug, Clone, Copy)]
pub(crate) enum Link {
    Import,
    Call,
}

pub(crate) struct FileLinks<'a> {
    index: &'a RepoIndex,
    resolver: ImportResolverContext,
    paths: HashMap<&'a str, usize>,
    definitions: HashMap<String, Option<usize>>,
    calls: Vec<(usize, String)>,
    imports: HashSet<(usize, usize)>,
    remaining: usize,
}

impl<'a> FileLinks<'a> {
    pub(crate) fn new(index: &'a RepoIndex, root: &Path) -> Self {
        Self {
            index,
            resolver: build_import_resolver_context(index, root),
            paths: index
                .files
                .iter()
                .enumerate()
                .map(|(id, f)| (f.path.as_str(), id))
                .collect(),
            definitions: HashMap::new(),
            calls: vec![],
            imports: HashSet::new(),
            remaining: MAX_FACTS,
        }
    }

    fn reserve(&mut self, n: usize) -> Result<()> {
        ensure!(
            n <= self.remaining,
            "too many facts for the local code graph"
        );
        self.remaining -= n;
        Ok(())
    }

    /// A complete Tree-sitter parse can serve structural counts and the
    /// graph walk. SQL and Kotlin use the normal declaration extractor.
    pub(crate) fn observe(
        &mut self,
        id: usize,
        source: &str,
        tree: Option<Node<'_>>,
    ) -> Result<()> {
        let index = self.index;
        let file = &index.files[id];
        let graph = match tree {
            Some(root) => {
                walk_file_graph(root, source, file.language, &file.path, "local", "encoder")
            }
            None => parse_file_graph(&file.path, file.language, source, "local", "encoder")?,
        };
        self.reserve(graph.definitions.len() + graph.calls.len() + graph.imports.len())?;
        let mut owners = HashSet::new();
        for def in graph.definitions {
            owners.insert(def.occurrence_iri);
            // The exported graph resolves a call only when exactly one
            // callable definition has this name, even within the same file.
            if is_callable_kind(def.kind) {
                self.definitions
                    .entry(def.name)
                    .and_modify(|dst| *dst = None)
                    .or_insert(Some(id));
            }
        }
        for call in graph.calls {
            if owners.contains(&call.owner_iri) {
                self.calls.push((id, call.callee_name));
            }
        }
        for import in graph.imports {
            let resolution = resolve_import_paths(
                &self.resolver,
                &file.path,
                file.language,
                &import.module_specifiers,
            );
            if matches!(resolution.kind.as_str(), "resolved" | "ambiguous") {
                self.reserve(resolution.candidate_paths.len())?;
                for path in resolution.candidate_paths {
                    if let Some(&dst) = self.paths.get(path.as_str()) {
                        self.imports.insert((id, dst));
                    }
                }
            }
        }
        Ok(())
    }

    /// Consumers collapse duplicates and impose a stable order before training.
    pub(crate) fn finish(self) -> impl Iterator<Item = (usize, usize, Link)> {
        let definitions = self.definitions;
        self.imports
            .into_iter()
            .map(|(i, j)| (i, j, Link::Import))
            .chain(self.calls.into_iter().filter_map(move |(i, name)| {
                definitions
                    .get(&name)
                    .copied()
                    .flatten()
                    .map(|j| (i, j, Link::Call))
            }))
    }
}

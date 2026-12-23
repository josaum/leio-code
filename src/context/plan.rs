//! Optional local reading plan. The ranked context, verification commands,
//! and graph hints remain unchanged. Only paths and line ranges leave here.
mod ranges;
mod test_ranges;
mod tests_for;

use super::{ExplicitMatch, ScoredFile, companions, encoder::Pool, layout::is_test};
use crate::{
    indexer::system_time_to_unix_ms,
    model::{FileRecord, RepoIndex},
};
use serde_json::{Value, json};
use std::{collections::HashMap, fs::File, io::Read, path::Path};
use tests_for::Support;

const MAX_FILE: usize = 2 * 1024 * 1024;
const MAX_SCAN: usize = 16 * 1024 * 1024;

pub(super) struct Request<'a> {
    pub task: &'a str,
    pub references: &'a super::ExplicitReferences,
    pub limit: usize,
    pub budget: usize,
    pub slots: usize,
    pub terms: &'a [String],
    pub project: bool,
    pub equal: bool,
}

struct Selection<'a> {
    record: &'a FileRecord,
    rank: Option<usize>,
    ranked: Option<&'a ScoredFile>,
    support: Option<Support<'a>>,
    weight: usize,
    loaded: Option<Vec<u8>>,
}

impl Selection<'_> {
    /// Common method names can fill the entire list. Preserve every
    /// explicit path and qualified reference. A bare definition in the
    /// tail can yield only if at least two earlier files cover each name.
    fn redundant_definition(&self, earlier: &[Self], refs: &super::ExplicitReferences) -> bool {
        if earlier.len() < 4
            || !self.ranked.is_some_and(|r| {
                r.explicit_match == ExplicitMatch::Definition
                    && !r.reasons.contains("exact task identifier in source prefix")
            })
        {
            return false;
        }
        let mut found = false;
        for sym in self.record.symbols.iter().filter(|s| refs.names_symbol(s)) {
            if !refs.names.contains(&sym.name)
                || sym
                    .qual_name
                    .as_deref()
                    .and_then(crate::query::qualified_symbol_key)
                    .is_some_and(|k| refs.qualified_names.contains(k.as_ref()))
                || earlier
                    .iter()
                    .filter(|f| f.record.symbols.iter().any(|s| s.name == sym.name))
                    .nth(1)
                    .is_none()
            {
                return false;
            }
            found = true;
        }
        found
    }

    fn pinned(&self) -> bool {
        self.rank.is_some_and(|r| r <= 2)
            || self.ranked.is_some_and(|r| {
                r.explicit_match != ExplicitMatch::None
                    || r.reasons.contains("exact task identifier in source prefix")
            })
    }

    fn source(&mut self, root: &Path) -> Option<Vec<u8>> {
        if let Some(data) = self.loaded.take() {
            return Some(data);
        }
        let path = Path::new(&self.record.path);
        let live = companions::live_file(root, path)?;
        if live != root.join(path) {
            return None;
        }
        let file = File::open(live).ok()?;
        let current = || {
            file.metadata().is_ok_and(|meta| {
                meta.is_file()
                    && meta.len() == self.record.bytes as u64
                    && system_time_to_unix_ms(meta.modified().ok()) == self.record.modified_unix_ms
            })
        };
        if !current() {
            return None;
        }
        let mut data = Vec::with_capacity(self.record.bytes);
        (&file)
            .take(self.record.bytes as u64 + 1)
            .read_to_end(&mut data)
            .ok()?;
        (current()
            && data.len() == self.record.bytes
            && !data.contains(&0)
            && std::str::from_utf8(&data).is_ok())
        .then_some(data)
    }
}

// Redistribute the unused shares of small files across the remaining files.
fn allocate(files: &[Selection<'_>], mut budget: usize) -> Vec<usize> {
    let mut caps = vec![0; files.len()];
    let mut pending: Vec<_> = (0..files.len()).collect();
    pending.sort_by_key(|&i| files[i].record.bytes * 100 / files[i].weight);
    let mut total: usize = files.iter().map(|f| f.weight).sum();
    for i in pending {
        let f = &files[i];
        let cap = f.record.bytes.min(budget * f.weight / total);
        caps[i] = cap;
        budget -= cap;
        total -= f.weight;
    }
    caps
}

impl Request<'_> {
    pub(super) fn build(
        &self,
        root: &Path,
        index: &RepoIndex,
        files: &[ScoredFile],
        pool: Option<&Pool<'_>>,
    ) -> Value {
        let root = root.canonicalize().ok();
        let mut skipped = Vec::new();
        let ranked = &files[..files.len().min(self.limit)];
        let by_path: HashMap<_, _> = index.files.iter().map(|r| (r.path.as_str(), r)).collect();
        let eligible = |path: &str| {
            by_path
                .get(path)
                .copied()
                .filter(|r| r.bytes > 0 && r.bytes <= MAX_FILE && r.language.as_str() != "env")
        };
        let mut selected = Vec::new();
        for (i, f) in ranked.iter().enumerate() {
            if let Some(record) = eligible(&f.path) {
                selected.push(Selection {
                    record,
                    ranked: Some(f),
                    rank: Some(i + 1),
                    support: None,
                    loaded: None,
                    weight: match i {
                        0 => 180,
                        1 => 150,
                        2 | 3 => 120,
                        _ => 100,
                    },
                });
            } else {
                skipped.push(json!({"path":f.path,"reason":"ineligible"}));
            }
        }
        let existing = selected.iter().filter(|s| is_test(&s.record.path)).count();
        let desired = self.slots.saturating_sub(existing);
        let mut scanned = 0;
        if desired > 0
            && let (Some(pool), Some(root)) = (pool, &root)
        {
            // Diversify across implementation seeds. Keep each witness in
            // the plan and avoid reading tests that cannot earn a slot.
            let mut seeds = Vec::new();
            let candidates = tests_for::discover(pool, ranked, self.project);
            // Preserve the normal choices. Only try the wider shortlist if
            // the first pass left room. Compute subject frequencies at most
            // once, and only for a fallback with competitive graph evidence.
            let subjects = std::cell::LazyCell::new(|| {
                tests_for::subjects(self, pool.signals.iter().map(|s| s.path), &by_path)
            });
            let primary = candidates.iter().take(desired).map(|t| (t, false));
            let fallback = candidates.iter().map(|t| (t, true));
            let mut attempts = Vec::new();
            for (test, fallback) in primary.chain(fallback) {
                if attempts.len() == desired {
                    break;
                }
                let mut support = test.support;
                let seed = support.seed;
                if attempts.contains(&test.path)
                    || seeds.contains(&seed)
                    || !selected.iter().any(|s| s.record.path == seed)
                {
                    continue;
                }
                let Some(record) = eligible(test.path) else {
                    continue;
                };
                if fallback
                    && (support.lexical < 0.4 || !(support.call_or_import || support.mirrored_name))
                {
                    continue;
                }
                let replace = if selected.len() == self.limit {
                    let victim = selected
                        .iter()
                        .rposition(|s| !s.pinned() && !is_test(&s.record.path));
                    let Some(i) = victim.or_else(|| {
                        let (last, earlier) = selected.split_last()?;
                        (!is_test(&last.record.path)
                            && last.redundant_definition(earlier, self.references))
                        .then_some(earlier.len())
                    }) else {
                        break;
                    };
                    let path = selected[i].record.path.as_str();
                    let named = Path::new(path)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|stem| {
                            self.terms.iter().any(|t| stem.eq_ignore_ascii_case(t))
                        });
                    if named || seeds.contains(&path) {
                        break;
                    }
                    if path == seed {
                        continue;
                    }
                    let displaced = pool
                        .signals
                        .iter()
                        .find(|s| s.path == path)
                        .map_or(0., |s| s.lexical);
                    let scarce = victim.is_none() || self.slots == 1;
                    if fallback && support.lexical < displaced {
                        continue;
                    }
                    if (!fallback || scarce)
                        && !support.warrants_slot(displaced, !seeds.is_empty(), scarce)
                    {
                        continue;
                    }
                    Some(i)
                } else {
                    None
                };
                if fallback {
                    let Some(&extent) = subjects.get(test.path) else {
                        continue;
                    };
                    support.subject_extent = Some(extent);
                }
                let mut candidate = Selection {
                    record,
                    ranked: None,
                    rank: None,
                    support: Some(support),
                    weight: 100,
                    loaded: None,
                };
                // Failed opens still count against the original scan allowance.
                attempts.push(test.path);
                scanned += record.bytes;
                let Some(data) = candidate.source(root) else {
                    continue;
                };
                candidate.loaded = Some(data);
                if let Some(i) = replace {
                    selected.remove(i);
                }
                selected.push(candidate);
                seeds.push(seed);
            }
        }
        let matcher = ranges::matcher(self.terms);
        let clues = std::cell::LazyCell::new(|| test_ranges::Query::new(self));
        let mut remaining = self.budget;
        let mut planned = Vec::new();
        let equal = self.equal;
        let caps = if equal {
            vec![self.budget / self.limit; selected.len()]
        } else {
            allocate(&selected, self.budget)
        };
        let mut carry = 0;
        for (mut file, cap) in selected.into_iter().zip(caps) {
            let path = &file.record.path;
            carry = if equal { cap } else { carry + cap };
            let cost = if file.loaded.is_some() {
                0
            } else {
                file.record.bytes
            };
            if scanned + cost > MAX_SCAN {
                skipped.push(json!({"path":path,"reason":"scan_limit"}));
                continue;
            }
            scanned += cost;
            let Some(bytes) = root.as_deref().and_then(|root| file.source(root)) else {
                skipped.push(json!({"path":path,"reason":"unavailable_or_stale"}));
                continue;
            };
            let offsets = ranges::offsets(&bytes);
            let mut spans = ranges::choose(&bytes, &offsets, carry, matcher.as_ref(), file.ranked);
            let reserved: usize = spans.iter().map(|s| s.bytes).sum();
            if reserved == 0 {
                skipped.push(json!({"path":path,"reason":"no_complete_line"}));
                continue;
            }
            // Keep the original reservation even when a different set of
            // complete lines leaves a few bytes unused. Subsequent files
            // then get exactly the same budget as before.
            let test = is_test(path);
            if test
                && !equal
                && reserved < bytes.len()
                && let Some(better) =
                    test_ranges::pinned(self, path, &offsets, reserved).or_else(|| {
                        if !test_ranges::eligible(reserved, offsets.len() - 1) {
                            return None;
                        }
                        clues
                            .as_ref()?
                            .select(&bytes, &offsets, &file.record.symbols, reserved)
                    })
            {
                spans = better;
            }
            let used: usize = spans.iter().map(|s| s.bytes).sum();
            debug_assert!(used <= reserved);
            carry -= reserved;
            remaining -= used;
            planned.push(json!({"path":path,"role":if test {"test"} else {"source"},
                "rank":file.rank,"support":file.support,"ranges":spans,"bytes":used}));
        }
        json!({"budget_bytes":self.budget,"source_bytes":self.budget-remaining,"file_limit":self.limit,
            "test_target":self.slots, "discovery":pool.is_some() && self.slots > 0, "files":planned, "skipped":skipped})
    }
}

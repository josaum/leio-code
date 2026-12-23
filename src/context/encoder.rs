//! Fuse whole-repository evidence only when a valid model and at least
//! one selective posting are present. A score alone cannot introduce a file.
use super::{
    ContextAblation, ContextCodec, ContextGraph, ExplicitMatch, ScoredFile, layout,
    upsert_scored_file,
};
use crate::{
    code_encoder::{Encoder, Signal},
    model::RepoIndex,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

fn contribution(s: &Signal<'_>) -> f32 {
    0.65 * s.lexical + 0.45 * s.cosine.max(0.) + 0.22 * s.size_prior
}

fn detail(s: &Signal<'_>, dense: bool) -> String {
    let mut text = format!(
        "source terms {:.3}, size prior {:.3}",
        s.lexical, s.size_prior
    );
    if dense {
        text.push_str(&format!(", LeJEPA cosine {:.3}", s.cosine));
    }
    text
}

fn scale(v: f32) -> i64 {
    (1_000_000. * v).round() as i64
}

/// Keep the validated graph and query scores only until selection finishes.
/// The reading planner reuses the full query's signals and the open model.
pub(super) struct Pool<'a> {
    pub model: Encoder<'a>,
    pub signals: Vec<Signal<'a>>,
}

pub(super) struct Request<'a> {
    pub query: &'a str,
    pub limit: usize,
    pub codec: ContextCodec,
    pub constrained: bool,
    pub graph: Option<&'a ContextGraph>,
    pub idf: &'a HashMap<String, f64>,
    pub ablation: ContextAblation,
}

pub(super) fn rerank<'a>(
    files: &mut Vec<ScoredFile>,
    index: &'a RepoIndex,
    root: &Path,
    request: Request<'_>,
) -> (Value, Option<Pool<'a>>) {
    let Request {
        query,
        limit,
        codec,
        constrained,
        ..
    } = request;
    let mut receipt = json!({"requested":codec,"status":"unavailable","files_with_bonus":0});
    let (encoder, _) = match Encoder::ensure(index, root) {
        Ok(v) => v,
        Err(err) => {
            receipt["reason"] = json!(err.to_string());
            return (receipt, None);
        }
    };
    receipt["cache"] = json!(encoder.cache_status());
    receipt["mode"] = json!(if constrained { "ties" } else { "fusion" });
    let dense = codec == ContextCodec::Lejepa;
    let meta = encoder.metadata();
    receipt["model"] = json!({"version":meta.version,"seed":meta.seed,"student":meta.student,
        "model_id":encoder.model_id(),"fingerprint":meta.fingerprint,"width":meta.width});
    let signals = encoder.signals(query, dense);
    if signals.is_empty() {
        receipt["status"] = json!("no_selective_terms");
        return (receipt, None);
    }
    let credited = if constrained {
        let mut credited = HashSet::new();
        let extra: HashMap<_, _> = signals.iter().map(|s| (s.path, s)).collect();
        // A directory scope or --diff has its own evidence ordering. Keep
        // the same candidate set and never cross a score or reference band.
        for group in
            files.chunk_by_mut(|a, b| a.score == b.score && a.explicit_match == b.explicit_match)
        {
            if group.len() < 2 || group[0].explicit_match != ExplicitMatch::None {
                continue;
            }
            for f in group.iter_mut() {
                if let Some(s) = extra.get(f.path.as_str()) {
                    f.reasons.insert(detail(s, dense));
                    credited.insert(s.path);
                }
            }
            group.sort_by_cached_key(|f| {
                std::cmp::Reverse(
                    extra
                        .get(f.path.as_str())
                        .map_or(0, |s| scale(contribution(s))),
                )
            });
        }
        credited
    } else {
        let mut credited = fuse(files, index, query, limit, dense, &signals);
        if request.promote_opening(files, index, &encoder, &mut credited) {
            receipt["opening_line_rank"] = json!(OPENING_RANK);
        }
        credited
    };
    receipt["status"] = json!("applied");
    receipt["files_with_bonus"] = json!(
        files
            .iter()
            .take(limit)
            .filter(|f| credited.contains(f.path.as_str()))
            .count()
    );
    (
        receipt,
        Some(Pool {
            model: encoder,
            signals,
        }),
    )
}

fn fuse<'a>(
    files: &mut Vec<ScoredFile>,
    index: &RepoIndex,
    query: &str,
    limit: usize,
    dense: bool,
    signals: &[Signal<'a>],
) -> HashSet<&'a str> {
    let mut extra: HashMap<_, _> = signals.iter().map(|s| (s.path, s)).collect();
    let mut credited = HashSet::new();
    for (i, file) in files.iter_mut().enumerate() {
        let signal = extra.remove(file.path.as_str());
        if file.explicit_match != ExplicitMatch::None
            || (i < limit
                && file
                    .reasons
                    .contains("exact task identifier in source prefix"))
        {
            // Preserve the order of directly observed references.
            file.score = 4_000_000 - i as i64;
            continue;
        }
        let mut score = 6. / (6. + i as f32);
        if let Some(s) = signal {
            score += contribution(s);
            file.reasons.insert(detail(s, dense));
            credited.insert(s.path);
        }
        file.score = scale(score);
    }
    let mut additions: Vec<_> = extra.into_values().filter(|s| s.lexical > 0.).collect();
    additions.sort_unstable_by(|a, b| {
        scale(contribution(b))
            .cmp(&scale(contribution(a)))
            .then(a.path.cmp(b.path))
    });
    for s in additions.into_iter().take(limit) {
        upsert_scored_file(
            files,
            index,
            s.path,
            scale(contribution(s)),
            &detail(s, dense),
        );
        credited.insert(s.path);
    }
    if !layout::wants_supporting_files(query) {
        for file in files.iter_mut() {
            if file.explicit_match == ExplicitMatch::None
                && layout::supporting_file(&file.path)
                && !file
                    .reasons
                    .contains("exact task identifier in source prefix")
            {
                file.score /= 2;
                file.reasons
                    .insert("example, fixture or benchmark outside the requested scope".into());
            }
        }
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.score));
    reinforce_counterparts(files);

    credited
}

// A long reproduction or stack trace can bury the problem described in
// the heading. Preserve the first four matches to the complete request.
const OPENING_RANK: usize = 5;
pub(super) const OPENING_REASON: &str = "distinct match for the opening line";

impl Request<'_> {
    fn promote_opening<'a>(
        &self,
        files: &mut Vec<ScoredFile>,
        index: &RepoIndex,
        encoder: &Encoder<'a>,
        credited: &mut HashSet<&'a str>,
    ) -> bool {
        let slot = OPENING_RANK - 1;
        if self.limit < OPENING_RANK
            || files.len() < OPENING_RANK
            || files[slot].explicit_match != ExplicitMatch::None
            || files[slot]
                .reasons
                .contains("exact task identifier in source prefix")
        {
            return false;
        }
        let Some((line, _)) = self.query.trim().split_once('\n') else {
            return false;
        };
        let line = line.trim();
        if line.len() > 512 || line.starts_with("```") {
            return false;
        }
        let terms = super::task_tokens(line);
        if terms.len() < 2 {
            return false;
        }
        // Reuse the open model, graph and term weights. This projection
        // never reads source prefixes, loads the playbook or calls context.
        let dense = self.codec == ContextCodec::Lejepa;
        let signals = encoder.signals(line, dense);
        if signals.is_empty() {
            return false;
        }
        let mut head = super::rank_files(
            index,
            &terms,
            line,
            OPENING_RANK,
            self.idf,
            super::classify_intents(&line.to_ascii_lowercase(), &terms),
            &super::extract_identifier_needles(line),
            &super::ExplicitReferences::from_task(line),
            self.graph,
            self.ablation,
        );
        let votes = fuse(&mut head, index, line, OPENING_RANK, dense, &signals);
        let Some(mut suggestion) = head
            .into_iter()
            .take(OPENING_RANK)
            .find(|row| !files[..slot].iter().any(|f| f.path == row.path))
        else {
            return false;
        };
        if files[slot].path == suggestion.path {
            return false;
        }
        if let Some(&path) = votes.get(suggestion.path.as_str()) {
            credited.insert(path);
        }
        // Retain full-query evidence when both views nominated the file.
        // Tie the previous fifth score instead of mixing scores from
        // different queries. All other candidates keep their relative order.
        if let Some(i) = files.iter().position(|f| f.path == suggestion.path) {
            suggestion = files.remove(i);
        }
        suggestion.score = files[slot].score;
        suggestion.reasons.insert(OPENING_REASON.to_owned());
        files.insert(slot, suggestion);
        true
    }
}

/// Only reorder existing candidates. A matching path is supporting
/// evidence, never a reason to replace either of the two leading results.
fn reinforce_counterparts(files: &mut [ScoredFile]) {
    const SHORTLIST: usize = 24;
    if files.len() < 3 {
        return;
    }
    let n = files.len().min(SHORTLIST);
    let shortlist = &mut files[..n];
    let paths: Vec<_> = shortlist.iter().map(|file| file.path.as_str()).collect();
    let partners = [0, 1].map(|i| layout::unique_partner(&paths, i));
    let mut changed = false;
    for (seed, partner) in partners.into_iter().enumerate() {
        let Some(i) = partner.filter(|&i| i >= 2) else {
            continue;
        };
        // Require independent query support. The initial fusion prior
        // alone already falls below 0.75 after the third result.
        if shortlist[i].explicit_match != ExplicitMatch::None
            || shortlist[i]
                .reasons
                .contains("exact task identifier in source prefix")
            || shortlist[i].score < scale(0.75)
            || shortlist[i].score >= shortlist[1].score
        {
            continue;
        }
        // At most one cosine vote, discounted for the second seed.
        let bonus = scale(if seed == 0 { 0.45 } else { 0.30 });
        shortlist[i].score = (shortlist[i].score + bonus).min(shortlist[1].score);
        let reason = format!(
            "matching source, header or test path for {}",
            shortlist[seed].path
        );
        shortlist[i].reasons.insert(reason);
        changed = true;
    }
    if changed {
        shortlist[2..].sort_by_key(|f| std::cmp::Reverse(f.score));
    }
}

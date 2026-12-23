//! Anchored two-view retrieval on a bounded candidate set.
//!
//! A path and the declarations indexed in the same file are paired observations.
//! Only those observations train the teacher and codecs. The request enters
//! after the vocabulary is frozen. No weights or requests are persisted.

mod codec;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use super::{ExplicitMatch, ScoredFile, tokenize};
use crate::model::{FileRecord, RepoIndex};
use codec::Codec;

/// The local repository encoder is on by default. Other modes isolate the ranking controls.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, clap::ValueEnum, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextCodec {
    /// Use the ordinary graph and identifier ranking without the encoder.
    Off,
    /// Hellinger TF-IDF with a static unigram ridge table.
    B1,
    /// Add hashed bigrams and a fixed GELU layer with a fitted output.
    B3,
    /// Use only the lexical postings and size prior of a fitted local encoder.
    Lexical,
    /// Fuse an automatically maintained graph encoder with its sparse postings.
    #[default]
    Lejepa,
}

impl ContextCodec {
    pub fn uses_encoder(self) -> bool {
        matches!(self, Self::Lexical | Self::Lejepa)
    }

    /// An explicit CLI choice takes precedence over this process default.
    pub fn from_env() -> Self {
        std::env::var("LEIO_CONTEXT_CODEC")
            .ok()
            .and_then(|s| <Self as clap::ValueEnum>::from_str(&s, true).ok())
            .unwrap_or_default()
    }
}

const MAX_FILES: usize = 24;
const MAX_TOKENS: usize = 64;
const MAX_DECLARATIONS: usize = 32;

fn terms(s: &str) -> impl Iterator<Item = String> {
    // Limit normalization work even on generated names or very long requests.
    let text = &s[..s.floor_char_boundary(4096)];
    tokenize(text).into_iter().filter(|term| {
        (2..=64).contains(&term.len())
            && term.bytes().any(|b| b.is_ascii_alphabetic())
            && !matches!(
                term.as_str(),
                "src" | "lib" | "index" | "mod" | "test" | "tests"
            )
    })
}

fn views(file: &FileRecord) -> Option<[Vec<String>; 2]> {
    if file.symbols.is_empty() {
        return None;
    }
    let path = Path::new(&file.path);
    let stem = path.file_stem()?.to_str()?;
    let mut names: Vec<_> = path.parent()?.components().rev().take(2).collect();
    names.reverse();
    let lexical: Vec<_> = names
        .into_iter()
        .filter_map(|p| p.as_os_str().to_str())
        .chain([stem])
        .flat_map(terms)
        .take(MAX_TOKENS)
        .collect();
    // Sample across the declaration inventory so large generated files
    // cannot monopolize the fit. Never use query-selected symbol snippets.
    let stride = file.symbols.len().div_ceil(MAX_DECLARATIONS);
    let declarations: Vec<_> = file
        .symbols
        .iter()
        .step_by(stride)
        .flat_map(|s| terms(&s.name))
        .take(MAX_TOKENS)
        .collect();
    if lexical.is_empty() || declarations.is_empty() || lexical == declarations {
        return None;
    }
    Some([lexical, declarations])
}

// Require separate witnesses. One repeated word in both views is insufficient.
fn corroborated(path: &[usize], declarations: &[usize], terms: &HashSet<usize>) -> bool {
    let Some(p) = path.iter().find(|&t| terms.contains(t)) else {
        return false;
    };
    let Some(d) = declarations.iter().find(|&t| terms.contains(t)) else {
        return false;
    };
    p != d
        || path
            .iter()
            .chain(declarations)
            .any(|t| t != p && terms.contains(t))
}

fn query_ids(query: &str, vocabulary: &BTreeMap<&str, usize>) -> Vec<usize> {
    let mut unseen = BTreeMap::new();
    terms(query)
        .take(MAX_TOKENS)
        .map(|word| {
            vocabulary.get(word.as_str()).copied().unwrap_or_else(|| {
                let next = vocabulary.len() + 1 + unseen.len();
                *unseen.entry(word).or_insert(next)
            })
        })
        .collect()
}

fn rank(
    files: &[ScoredFile],
    index: &RepoIndex,
    query: &str,
    codec: Codec,
) -> Option<Vec<(usize, f64)>> {
    let paths: HashMap<_, _> = files
        .iter()
        .enumerate()
        .map(|(i, file)| (file.path.as_str(), i))
        .collect();
    if paths.len() != files.len() {
        return None;
    }
    let mut examples: Vec<_> = index
        .files
        .iter()
        .filter_map(|record| {
            let &slot = paths.get(record.path.as_str())?;
            Some((slot, views(record)?))
        })
        .take(MAX_FILES + 1)
        .collect();
    if examples.len() < 3 || examples.len() > MAX_FILES {
        return None;
    }
    // A permutation of input rows must not relabel the model.
    examples.sort_unstable_by_key(|(i, _)| &files[*i].path);
    if examples.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return None;
    }
    let mut vocabulary: BTreeMap<&str, usize> = examples
        .iter()
        .flat_map(|(_, pair)| pair.iter().flatten())
        .map(|s| (s.as_str(), 0))
        .collect();
    for (i, id) in vocabulary.values_mut().enumerate() {
        *id = i + 1;
    }
    let question = query_ids(query, &vocabulary);
    let terms: HashSet<_> = question
        .iter()
        .copied()
        .filter(|&i| i <= vocabulary.len())
        .collect();
    if terms.len() < 2 {
        return None;
    }
    let rows: Vec<Vec<_>> = examples
        .iter()
        .flat_map(|(_, pair)| pair)
        .map(|tokens| tokens.iter().map(|s| vocabulary[s.as_str()]).collect())
        .collect();
    let (pairs, _) = rows.as_chunks::<2>();
    let supported: Vec<_> = pairs
        .iter()
        .enumerate()
        .filter(|(_, [path, declarations])| corroborated(path, declarations, &terms))
        .map(|(i, _)| i)
        .collect();
    if supported.is_empty() {
        return None;
    }
    // Fit all paired files, including the distractors. The evidence rule
    // limits which scores we apply, not which observations train the model.
    let similarities = codec.score(&rows, &question, vocabulary.len() + 1)?;
    Some(
        supported
            .into_iter()
            .map(|i| (examples[i].0, similarities[i]))
            .collect(),
    )
}

pub(super) fn rerank(
    files: &mut [ScoredFile],
    index: &RepoIndex,
    task: &str,
    mode: ContextCodec,
) -> usize {
    let codec = match mode {
        ContextCodec::B1 => Codec::B1,
        ContextCodec::B3 => Codec::B3,
        ContextCodec::Off | ContextCodec::Lexical | ContextCodec::Lejepa => return 0,
    };
    if files.len() < 3
        || files
            .iter()
            .any(|f| f.explicit_match != ExplicitMatch::None)
    {
        return 0;
    }
    let n = files.len().min(MAX_FILES);
    let shortlist = &mut files[..n];
    let Some(scores) = rank(shortlist, index, task, codec) else {
        return 0;
    };
    // Same-file anchors only. Never promote an unrelated file on the
    // strength of vector geometry alone.
    let mut changed = 0;
    for (i, cosine) in scores {
        let bonus = (64.0 * cosine.clamp(0.0, 1.0)).round() as i64;
        if bonus > 0 {
            changed += 1;
            shortlist[i].score += bonus;
            shortlist[i].reasons.insert(format!(
                "{codec:?} path and declaration agreement ({bonus} points)"
            ));
        }
    }
    if changed > 0 {
        shortlist.sort_by(ScoredFile::rank_order);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_tokens_retain_their_position_and_frequency() {
        let table = BTreeMap::from([("auth", 1), ("token", 2)]);
        assert_eq!(
            query_ids("auth unknown token unknown extra", &table),
            [1, 3, 2, 3, 4]
        );
        assert_eq!(table.len(), 2);
    }

    #[test]
    fn two_distinct_query_terms_must_support_both_views() {
        let words = HashSet::from([1, 2]);
        assert!(corroborated(&[1], &[2], &words));
        assert!(corroborated(&[1, 2], &[1], &words));
        assert!(corroborated(&[1], &[1, 2], &words));
        assert!(!corroborated(&[1, 1], &[1, 3], &words));
        assert!(!corroborated(&[1, 2], &[3], &words));
        assert!(!corroborated(&[3], &[1, 2], &words));
    }
}

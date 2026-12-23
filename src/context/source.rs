//! Bounded source evidence for candidates already retrieved from the index.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use aho_corasick::AhoCorasick;

use super::{
    ContextAblation, ExplicitMatch, ExplicitReferences, ScoredFile, companions, olaya::Evidence,
};

const MAX_FILES: usize = 24;
const MAX_TERMS: usize = u32::BITS as usize;
const TERM_BYTES: usize = 64 * 1024;
const IDENTIFIER_BYTES: usize = 128 * 1024;
const MAX_IDENTIFIERS: usize = 8;

pub(super) fn prefix(root: &Path, file: &Path, limit: u64) -> Option<Vec<u8>> {
    let source = File::open(companions::live_file(root, file)?).ok()?;
    let mut bytes = Vec::new();
    source.take(limit).read_to_end(&mut bytes).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    if let Err(error) = std::str::from_utf8(&bytes) {
        // Only the byte cap itself may cut a valid sequence short.
        if error.error_len().is_some() || bytes.len() as u64 != limit {
            return None;
        }
        bytes.truncate(error.valid_up_to());
    }
    Some(bytes)
}

// Match the same punctuation and camelCase boundaries as task tokenization,
// without allocating a normalized copy of each source file.
pub(super) fn boundary(text: &[u8], at: usize) -> bool {
    at == 0
        || at == text.len()
        || !text[at - 1].is_ascii_alphanumeric()
        || !text[at].is_ascii_alphanumeric()
        || super::case_boundary(text, at)
}

fn evidence(matcher: &AhoCorasick, text: &[u8]) -> Evidence {
    let mut counts = [0u8; MAX_TERMS];
    for hit in matcher.find_overlapping_iter(text) {
        // A hard read limit can cut an identifier in half. Without a
        // following byte we cannot establish a word boundary there.
        if hit.end() < TERM_BYTES && boundary(text, hit.start()) && boundary(text, hit.end()) {
            let n = &mut counts[hit.pattern().as_usize()];
            *n = (*n + 1).min(16);
        }
    }
    // A repeated keyword is weak evidence by itself. Compute the mean
    // from the full sum. Only the final contribution is capped.
    let mut result = Evidence::default();
    for (i, n) in counts.into_iter().enumerate() {
        if n > 0 {
            result.intent |= 1 << i;
            result.weight += 16 * (1 + i64::from(n.ilog2()));
        }
    }
    if result.intent.count_ones() < 2 {
        return Evidence::default();
    }
    result
}

// Parameters and dynamically attached methods may have no indexed definition.
// Only match identifier-shaped references, never arbitrary quoted prose.
fn identifiers(references: &ExplicitReferences) -> Option<AhoCorasick> {
    let mut names: Vec<_> = references
        .names
        .iter()
        .filter(|name| {
            (5..=96).contains(&name.len())
                && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                && name.bytes().any(|c| c.is_ascii_alphabetic())
                && (name.contains('_')
                    || (name.bytes().any(|c| c.is_ascii_uppercase())
                        && name.bytes().any(|c| c.is_ascii_lowercase())))
        })
        .take(MAX_IDENTIFIERS + 1)
        .collect();
    if !(1..=MAX_IDENTIFIERS).contains(&names.len()) {
        return None;
    }
    names.sort_unstable();
    AhoCorasick::new(names).ok()
}

fn mentions_identifier(matcher: &AhoCorasick, text: &[u8]) -> bool {
    let part = |c: &u8| c.is_ascii_alphanumeric() || *c == b'_';
    matcher.find_overlapping_iter(text).any(|hit| {
        hit.end() < IDENTIFIER_BYTES
            && (hit.start() == 0 || !part(&text[hit.start() - 1]))
            && !text.get(hit.end()).is_some_and(part)
    })
}

pub(super) fn rerank(
    files: &mut [ScoredFile],
    root: &Path,
    tokens: &[String],
    references: &ExplicitReferences,
    ablation: ContextAblation,
) {
    if files.len() < 2 {
        return;
    }
    // A path or a single defining file already answers the reference.
    // If several files define parse(), the description can separate them.
    // The final priority pass still puts definitions ahead of indirect hits.
    let mut definitions = 0;
    for file in files.iter() {
        match file.explicit_match {
            ExplicitMatch::Path => return,
            ExplicitMatch::Definition => definitions += 1,
            ExplicitMatch::None => {}
        }
    }
    if definitions == 1 {
        return;
    }
    let terms: Vec<_> = tokens
        .iter()
        .filter(|t| {
            (3..=64).contains(&t.len())
                && t.bytes().any(|b| b.is_ascii_alphabetic())
                && !matches!(
                    t.as_str(),
                    "add" | "change" | "fix" | "remove" | "test" | "tests" | "update"
                )
        })
        .take(MAX_TERMS + 1)
        .collect();
    let words = if (2..=MAX_TERMS).contains(&terms.len()) {
        AhoCorasick::builder()
            .ascii_case_insensitive(true)
            .build(&terms)
            .ok()
    } else {
        None
    };
    let names = identifiers(references);
    if words.is_none() && names.is_none() {
        return;
    }
    let Ok(root) = root.canonicalize() else {
        return;
    };
    let limit = if names.is_some() {
        IDENTIFIER_BYTES
    } else {
        TERM_BYTES
    };
    let mut mentions = Vec::new();
    let mut signals = [Evidence::default(); MAX_FILES];
    let mut changed = false;
    // Only nonnegative bonuses are applied, so the tail cannot move up.
    let checked = files.len().min(MAX_FILES);
    let candidates = &mut files[..checked];
    for (i, file) in candidates.iter().enumerate() {
        if matches!(
            file.language.as_str(),
            "env" | "json" | "npm_script" | "rdf" | "text" | "toml" | "yaml"
        ) {
            continue;
        }
        let Some(bytes) = prefix(&root, Path::new(&file.path), limit as u64) else {
            continue;
        };
        if let Some(matcher) = &words {
            signals[i] = evidence(matcher, &bytes[..bytes.len().min(TERM_BYTES)]);
        }
        if names
            .as_ref()
            .is_some_and(|m| mentions_identifier(m, &bytes))
        {
            mentions.push(i);
        }
    }
    let signals = &signals[..checked];
    for (file, &row) in candidates.iter_mut().zip(signals) {
        if row.intent == 0 {
            continue;
        }
        let distinct = row.intent.count_ones();
        let mut reason = format!(
            "{distinct}/{} exact task terms in source prefix",
            terms.len()
        );
        let (bonus, extent) = if ablation == ContextAblation::NoOlaya {
            (0, 0)
        } else {
            row.project(signals, terms.len())
        };
        // Stay below a single leading reciprocal-rank channel (~410).
        let score = (row.weight + bonus).min(256);
        if extent != 0 {
            reason.push_str(&format!(" (O-Laya extent {extent}, {score} points total)"));
        }
        file.score += score;
        file.reasons.insert(reason);
        changed = true;
    }
    // Keep a small group of literal matches ahead of descriptive matches,
    // preserving the lexical and graph ordering within each group. Widespread
    // identifiers offer little discrimination.
    if (1..=4).contains(&mentions.len()) && mentions.len() < checked {
        let lead = candidates.iter().map(|file| file.score).max().unwrap_or(0);
        for i in mentions {
            candidates[i].score += lead;
            candidates[i]
                .reasons
                .insert("exact task identifier in source prefix".into());
        }
        changed = true;
    }
    if changed {
        candidates.sort_by(ScoredFile::rank_order);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_checks_distinguish_invalid_bytes_from_a_cutoff() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = Path::new("fixture.py");
        std::fs::write(root.join(file), "keyé").unwrap();
        assert_eq!(prefix(&root, file, 4).unwrap(), b"key");
        assert_eq!(prefix(&root, file, 5).unwrap(), "keyé".as_bytes());
        for raw in [b"key\xe9", b"key\0", b"key\xff"] {
            std::fs::write(root.join(file), raw).unwrap();
            assert!(prefix(&root, file, 5).is_none());
        }
    }

    #[test]
    fn a_prefix_cutoff_is_not_an_identifier_boundary() {
        let matcher = AhoCorasick::new(["read_packet"]).unwrap();
        let mut prefix = vec![b' '; IDENTIFIER_BYTES];
        prefix[IDENTIFIER_BYTES - 11..].copy_from_slice(b"read_packet");
        assert!(!mentions_identifier(&matcher, &prefix));
        let words = AhoCorasick::new(["key", "count"]).unwrap();
        prefix[TERM_BYTES - 9..TERM_BYTES].copy_from_slice(b"key count");
        assert_eq!(evidence(&words, &prefix[..TERM_BYTES]), Evidence::default());
    }

    #[test]
    fn identifiers_are_case_sensitive_and_require_whole_names() {
        let refs =
            ExplicitReferences::from_task("read_packet and StreamReader with `normal prose`");
        let matcher = identifiers(&refs).unwrap();
        assert!(mentions_identifier(&matcher, b"input.read_packet()"));
        assert!(mentions_identifier(&matcher, b"new StreamReader"));
        assert!(!mentions_identifier(
            &matcher,
            b"READ_PACKET read_packet_buf myStreamReader"
        ));
        assert!(
            identifiers(&ExplicitReferences::from_task(
                "`normal prose` in src/core.rs"
            ))
            .is_none()
        );
    }

    #[test]
    fn whole_terms_observe_identifier_boundaries_and_saturate() {
        let matcher = AhoCorasick::builder()
            .ascii_case_insensitive(true)
            .build(["key", "keys", "count", "rows"])
            .unwrap();
        assert_eq!(
            evidence(&matcher, b"key key key discount monkey"),
            Evidence::default()
        );
        assert_eq!(
            evidence(&matcher, b"readKeys_count"),
            Evidence {
                intent: 6,
                weight: 32
            }
        );
        assert_eq!(
            evidence(&matcher, b"KEY key count"),
            Evidence {
                intent: 5,
                weight: 48
            }
        );
        assert_eq!(evidence(&matcher, &b"key count ".repeat(512)).weight, 160);
        let row = evidence(&matcher, &b"key keys count rows ".repeat(512));
        assert_eq!(row.weight, 320);
        assert_eq!(row.project(&[row], 4), (80, 1));
    }

    #[test]
    fn prefix_is_bounded_and_skips_binary_and_outside_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("text.rs"), b"abcdefgh").unwrap();
        std::fs::write(root.join("binary.rs"), b"abc\0").unwrap();
        assert_eq!(prefix(&root, Path::new("text.rs"), 3).unwrap(), b"abc");
        assert!(prefix(&root, Path::new("binary.rs"), 9).is_none());
        assert!(prefix(&root, &root.join("text.rs"), 3).is_none());
        #[cfg(unix)]
        {
            let other = tempfile::NamedTempFile::new().unwrap();
            std::os::unix::fs::symlink(other.path(), root.join("outside.rs")).unwrap();
            assert!(prefix(&root, Path::new("outside.rs"), 3).is_none());
        }
    }
}

//! Link tests to highly ranked program files using the trained file graph.
//! A vector alone never certifies that a particular test exercises a file.
use super::{FileRecord, Request, ScoredFile, is_test};
use crate::context::layout::{named, stem, subject};
use crate::context::{encoder::Pool, olaya::Evidence};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Clone, Copy, Serialize)]
pub(super) struct Support<'a> {
    pub seed: &'a str,
    pub call_or_import: bool,
    pub mirrored_name: bool,
    pub lexical: f32,
    pub affinity: f32,
    pub direct_name: bool,
    /// For a fallback only, the number of indexed tests that share the
    /// rarest matching subject. No query text is serialized.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_extent: Option<usize>,
}

pub(super) struct Candidate<'a> {
    pub path: &'a str,
    pub support: Support<'a>,
    evidence: Evidence,
    score: i64,
}

fn mirrors(seed: &str, test: &str) -> bool {
    let base = stem(seed).trim_start_matches('_');
    let name = subject(test);
    (named(base) && (name.eq_ignore_ascii_case(base) || test.split('/').any(|t| t == base)))
        || (named(name) && seed.split('/').any(|s| s == name))
}

impl Support<'_> {
    /// An extra test costs a ranked source slot. Compare the same
    /// normalized posting scores before giving up that source. A direct
    /// counterpart of a leading seed can also have no task words in it.
    pub(super) fn warrants_slot(&self, displaced: f32, additional: bool, scarce: bool) -> bool {
        let counterpart = self.call_or_import && self.direct_name;
        if scarce {
            return counterpart || (self.mirrored_name && self.lexical >= displaced);
        }
        let competitive = self.lexical + 0.5 * self.affinity >= displaced;
        if additional {
            return competitive
                && self.lexical >= 0.5
                && (self.lexical >= 0.7 || self.affinity >= 0.5);
        }
        (self.mirrored_name && self.call_or_import) || (competitive && self.affinity >= 0.25)
    }
}

pub(super) fn discover<'a>(
    pool: &Pool<'a>,
    ranked: &'a [ScoredFile],
    project: bool,
) -> Vec<Candidate<'a>> {
    let seeds: Vec<_> = ranked
        .iter()
        .map(|f| f.path.as_str())
        .filter(|p| !is_test(p) && pool.model.file_vector(p).is_some())
        .take(6)
        .collect();
    if seeds.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for signal in &pool.signals {
        let path = signal.path;
        if !is_test(path) || ranked.iter().any(|f| f.path == path) {
            continue;
        }
        let mut strongest = None;
        let mut evidence = Evidence::default();
        for (i, &seed) in seeds.iter().enumerate() {
            let linked = pool.model.linked(seed, path);
            let mirrored = mirrors(seed, path);
            let direct_name =
                mirrored && subject(path).eq_ignore_ascii_case(stem(seed).trim_start_matches('_'));
            let affinity = pool.model.affinity(seed, path).unwrap_or_default().max(0.);
            if linked || mirrored {
                evidence.intent |= 1 << i;
                evidence.weight += (if linked && mirrored { 64 } else { 40 }) - 3 * i as i64;
            }
            let strength = (0.30 * f32::from(linked)
                + 0.32 * f32::from(mirrored)
                + 0.20 * affinity
                + 0.16 * f32::from(direct_name))
                / (1. + 0.24 * i as f32);
            if strongest.as_ref().is_none_or(|(best, _)| strength > *best) {
                strongest = Some((
                    strength,
                    Support {
                        seed,
                        call_or_import: linked,
                        mirrored_name: mirrored,
                        lexical: signal.lexical,
                        affinity,
                        direct_name,
                        subject_extent: None,
                    },
                ));
            }
        }
        let Some((strength, support)) = strongest else {
            continue;
        };
        // Weak matches in generic test helpers do not earn a reading slot.
        if evidence.intent == 0 && (signal.lexical < 0.15 || support.affinity < 0.15) {
            continue;
        }
        let score = signal.lexical + 0.28 * signal.cosine.max(0.) + strength;
        if score >= 0.36 {
            found.push(Candidate {
                path,
                support,
                evidence,
                score: (score * 1000.).round() as i64,
            });
        }
    }
    let order =
        |a: &Candidate<'_>, b: &Candidate<'_>| b.score.cmp(&a.score).then(a.path.cmp(b.path));
    found.sort_unstable_by(order);
    found.truncate(32);
    if project {
        // The intent is the subset of seed files supported by actual edges
        // or mirrored names. The projection only compares this small shortlist.
        let intents: Vec<_> = found.iter().map(|f| f.evidence).collect();
        for f in &mut found {
            f.score += 2 * f.evidence.project(&intents, seeds.len()).0;
        }
        found.sort_unstable_by(order);
    }
    found
}

/// Prefer exact counterparts of a named query subject. A declaration like
/// `test_date_field` can cover `DateField` even in a file called `tests.py`.
/// Discard ambiguous subjects shared by many different test files.
pub(super) fn subjects<'a>(
    request: &Request<'_>,
    paths: impl Iterator<Item = &'a str>,
    files: &HashMap<&str, &FileRecord>,
) -> HashMap<&'a str, usize> {
    const MAX_FILES: usize = 4;
    let mut names: HashMap<String, Vec<&'a str>> = HashMap::new();
    let mut add = |name: &str| {
        if (4..=64).contains(&name.len()) && name.is_ascii() {
            let key = name.replace('_', "").to_ascii_lowercase();
            if key.len() >= 4
                && !matches!(
                    key.as_str(),
                    "test"
                        | "tests"
                        | "error"
                        | "python"
                        | "none"
                        | "self"
                        | "from"
                        | "with"
                        | "return"
                        | "false"
                        | "true"
                )
            {
                names.entry(key).or_default();
            }
        }
    };
    for name in &request.references.names {
        add(name);
    }
    for word in request
        .task
        .trim_start()
        .lines()
        .next()
        .unwrap_or_default()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
    {
        add(word);
    }
    if names.is_empty() {
        return HashMap::new();
    }
    let mut key = String::new();
    for path in paths {
        if !is_test(path) {
            continue;
        }
        let mut check = |name: &str| {
            if !(4..=72).contains(&name.len()) || !name.is_ascii() {
                return;
            }
            key.clear();
            key.extend(
                name.bytes()
                    .filter(|&c| c != b'_')
                    .map(|c| c.to_ascii_lowercase() as char),
            );
            if let Some(paths) = names.get_mut(key.as_str())
                && paths.len() <= MAX_FILES
                && paths.last() != Some(&path)
            {
                paths.push(path);
            }
        };
        check(subject(path));
        if let Some(record) = files.get(path) {
            for symbol in &record.symbols {
                let name = symbol.name.as_str();
                if let Some(test) = name
                    .strip_prefix("test_")
                    .or_else(|| name.strip_prefix("Test"))
                    .or_else(|| name.strip_suffix("Tests"))
                {
                    check(test);
                }
            }
        }
    }
    let mut counts = HashMap::new();
    for paths in names.into_values().filter(|paths| paths.len() <= MAX_FILES) {
        for &path in &paths {
            let count = counts.entry(path).or_insert(paths.len());
            *count = (*count).min(paths.len());
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::ExplicitReferences;

    #[test]
    fn subjects_count_distinct_test_files_and_drop_common_names() {
        let task = "DateField checks\nReproduce via `formatValue()`";
        let req = Request {
            task,
            references: &ExplicitReferences::from_task(task),
            limit: 8,
            budget: 16_384,
            slots: 2,
            terms: &[],
            project: true,
            equal: false,
        };
        let path = "tests/test_dates.py";
        let symbols = ["test_date_field", "DateFieldTests", "test_date_field"].map(|name| {
            serde_json::json!({
                "name":name, "kind":"function", "path":path, "line":1, "language":"python"
            })
        });
        let record: FileRecord = serde_json::from_value(serde_json::json!({
            "path":path, "language":"python", "bytes":500, "modified_unix_ms":0,
            "env_vars":[], "redis_keys":[], "symbols":symbols,
        }))
        .unwrap();
        let files = HashMap::from([(path, &record)]);
        let paths = [
            path,
            "src/datefield.py",
            "tests/datefield_test.rs",
            "tests/test_format_value.py",
            "tests/test_date.py",
        ];
        let hits = subjects(&req, paths.into_iter(), &files);
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[path], 2);
        assert_eq!(hits["tests/test_format_value.py"], 1);
        let repeated = [
            path,
            "tests/a/test_date_field.py",
            "tests/b/test_date_field.py",
            "tests/c/test_date_field.py",
            "tests/d/test_date_field.py",
        ];
        assert!(subjects(&req, repeated.into_iter(), &files).is_empty());
    }

    #[test]
    fn ordinary_support_keeps_its_wire_shape() {
        let mut support = Support {
            seed: "app.py",
            call_or_import: true,
            mirrored_name: false,
            lexical: 0.7,
            affinity: 0.5,
            direct_name: false,
            subject_extent: None,
        };
        assert!(
            serde_json::to_value(support)
                .unwrap()
                .get("subject_extent")
                .is_none()
        );
        support.subject_extent = Some(2);
        assert_eq!(serde_json::to_value(support).unwrap()["subject_extent"], 2);
    }
}

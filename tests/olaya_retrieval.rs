//! Independent, pure Rust checks for source order and paired-view distillation.
//! Every file in the order test has identical indexed signals. Subtract the
//! first file's score to isolate the source contribution in the actual CLI.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use std::{env, fs};

fn context(root: &Path, query: &str, ablation: &str, codec: &str) -> Vec<Value> {
    serde_json::from_value(bundle(root, query, ablation, codec, None)["files_to_read"].take())
        .unwrap()
}

fn bundle(
    root: &Path,
    query: &str,
    ablation: &str,
    codec: &str,
    override_mode: Option<&str>,
) -> Value {
    let binary =
        env::var_os("LEIO_CODE_BIN").unwrap_or_else(|| env!("CARGO_BIN_EXE_leio-code").into());
    let mut command = Command::new(binary);
    command
        .arg("--repo")
        .arg(root)
        .args(["--json", "context", "--limit", "24"]);
    if let Some(mode) = override_mode {
        command.args(["--codec", mode]);
    }
    let result = command
        .args(["--", query])
        .env_remove("LEIO_INDEX_PATH")
        .env("LEIO_CONTEXT_ABLATION", ablation)
        .env("LEIO_CONTEXT_CODEC", codec)
        .env("LEIO_REUSE_INDEX", "1")
        .env("LEIO_DISABLE_EVENTS", "1")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut data: Value = serde_json::from_slice(&result.stdout).unwrap();
    data["entities"][0].take()
}

type Intent = BTreeSet<usize>;
type Rows = Vec<Vec<usize>>;

fn cases() -> Vec<(usize, Rows)> {
    let mut cases = vec![
        (
            5,
            vec![
                vec![],
                vec![1],
                [1, 2].repeat(16),
                vec![1, 2],
                vec![1, 2, 3],
                vec![1, 2, 3, 4],
                vec![4, 5],
            ],
        ),
        (
            31,
            vec![
                vec![],
                vec![1, 31],
                vec![1, 30, 31],
                [1, 2, 3, 4].repeat(32),
                vec![2, 3, 4, 31],
            ],
        ),
    ];
    // Every eligible subset of four terms, including a diamond and its joins.
    let mut rows = vec![vec![]];
    for mask in 1_u32..16 {
        let subset: Vec<_> = (1..=4).filter(|t| mask & (1 << (t - 1)) != 0).collect();
        if subset.len() >= 2 {
            rows.push(subset.repeat(5 - subset.len()));
        }
    }
    cases.push((4, rows));

    let mut seed = 20261222_u64;
    let mut choose = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize % n
    };
    for size in [3_usize, 5, 9, 15, 31] {
        let mut rows = vec![vec![]];
        for _ in 1..24 {
            let mut pool: Vec<_> = (1..=size).collect();
            let mut row = vec![];
            for _ in 0..=choose(size.min(6)) {
                let t = pool.swap_remove(choose(pool.len()));
                row.extend(std::iter::repeat_n(t, [1, 2, 4, 16, 32][choose(5)]));
            }
            rows.push(row);
        }
        cases.push((size, rows));
    }
    cases
}

fn evidence(row: &[usize]) -> (Intent, i64) {
    let mut counts = BTreeMap::<usize, u32>::new();
    for &t in row {
        *counts.entry(t).or_default() += 1;
    }
    if counts.len() < 2 {
        return (Intent::new(), 0);
    }
    let weight = counts
        .values()
        .map(|&n| 16 * i64::from(u32::BITS - n.min(16).leading_zeros()))
        .sum();
    (counts.into_keys().collect(), weight)
}

// Compute cover arrows on distinct sets. Propagate density over those arrows
// in increasing cardinality order, independently of the production bitmasks.
fn reference(size: usize, rows: &Rows) -> (Vec<i64>, Vec<i64>, usize) {
    let evidence: Vec<_> = rows.iter().map(|row| evidence(row)).collect();
    let mut raw = BTreeMap::<&Intent, f64>::new();
    for (key, weight) in &evidence {
        let d = *weight as f64 / key.len().max(1) as f64;
        raw.entry(key).and_modify(|v| *v = v.max(d)).or_insert(d);
    }
    let mut keys: Vec<_> = raw.keys().copied().collect();
    keys.sort_by_key(|k| k.len());
    let strict = |a: &Intent, b: &Intent| a.len() < b.len() && a.is_subset(b);
    let mut lift = raw.clone();
    let mut bonus = BTreeMap::new();
    let mut arrows = 0;
    for &key in &keys {
        for &sub in &keys {
            if !strict(sub, key) {
                continue;
            }
            arrows += 1;
            if !keys.iter().any(|mid| strict(sub, mid) && strict(mid, key)) {
                let value = lift[&key].max(lift[&sub]);
                lift.insert(key, value);
            }
        }
        // Check leastness before rounding and clipping can mask errors.
        let least = keys
            .iter()
            .filter(|k| k.is_subset(key))
            .map(|k| raw[k])
            .fold(0., f64::max);
        assert_eq!(lift[&key], least);
        let extent = evidence.iter().filter(|(k, _)| key.is_subset(k)).count();
        let factor = if extent == 1 {
            1.25
        } else {
            1. / (extent as f64).powf(0.35)
        };
        let specificity = factor * key.len() as f64 / (size + 1) as f64;
        bonus.insert(key, ((least + 64. * specificity) / 2.).round() as i64);
    }
    for &key in &keys {
        for &sub in &keys {
            if sub.is_subset(key) {
                assert!(bonus[&sub] <= bonus[&key]);
            }
        }
    }
    let plain = evidence.iter().map(|(_, w)| (*w).min(256)).collect();
    let full = evidence
        .iter()
        .map(|(key, w)| (w + bonus[key]).min(256))
        .collect();
    (plain, full, arrows)
}

#[test]
fn source_scores_agree_with_cover_propagation() {
    let mut total = 0;
    let mut arrows = 0;
    let cases = cases();
    for (size, rows) in &cases {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut paths = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let path = format!("part{i:02}/dispatch.rs");
            let file = root.join(&path);
            fs::create_dir(file.parent().unwrap()).unwrap();
            let body = row
                .iter()
                .map(|t| format!("v{t:02}"))
                .collect::<Vec<_>>()
                .join(" ");
            fs::write(file, format!("fn marker() {{}} // {body}\n")).unwrap();
            paths.push(path);
        }
        let terms = (1..=*size)
            .map(|t| format!("v{t:02}"))
            .collect::<Vec<_>>()
            .join(" ");
        let query = format!("dispatch {terms}");
        let (plain, full, count) = reference(*size, rows);
        for (arm, expected) in [("no_olaya", plain), ("full", full)] {
            let files = context(&root, &query, arm, "off");
            let scores: BTreeMap<_, _> = files
                .iter()
                .map(|f| (f["path"].as_str().unwrap(), f["score"].as_i64().unwrap()))
                .collect();
            let control = scores[paths[0].as_str()];
            let observed: Vec<_> = paths.iter().map(|p| scores[p.as_str()] - control).collect();
            assert_eq!(observed, expected, "{size} terms, {arm}");
        }
        arrows += count;
        total += rows.len();
    }
    println!(
        "OLAYA_REFERENCE {}",
        json!({"runtime":"Rust","contexts":cases.len(),"files":total,"strict_inclusions":arrows,"modes":["no_olaya","full"],"status":"ok"})
    );
}

#[test]
fn codecs_are_bounded_optional_and_respect_explicit_references() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["billing", "storage", "signals", "cache", "mailer"] {
        fs::write(
            root.join(format!("dispatch_{name}.rs")),
            format!("pub fn route_{name}_event() {{}}\n"),
        )
        .unwrap();
    }
    let query = "dispatch billing cache";
    let baseline = context(&root, query, "full", "off");
    let signature = |files: &[Value]| {
        files
            .iter()
            .map(|f| (f["path"].clone(), f["score"].clone()))
            .collect::<Vec<_>>()
    };
    let explicit = "dispatch billing cache in dispatch_mailer.rs";
    let protected = signature(&context(&root, explicit, "full", "off"));
    assert_eq!(protected[0].0, "dispatch_mailer.rs");
    for (mode, label) in [("b1", "B1"), ("b3", "B3")] {
        let result = context(&root, query, "full", mode);
        assert_ne!(signature(&result), signature(&baseline));
        let cli = bundle(&root, query, "full", "off", Some(mode));
        let receipt = &cli["selection_policy"]["codec"];
        assert_eq!(receipt["requested"], mode);
        assert!((1..=2).contains(&receipt["files_with_bonus"].as_u64().unwrap()));
        assert_eq!(
            signature(cli["files_to_read"].as_array().unwrap()),
            signature(&result)
        );
        let disabled = bundle(&root, query, "full", mode, Some("off"));
        assert!(disabled["selection_policy"].get("codec").is_none());
        assert_eq!(
            signature(disabled["files_to_read"].as_array().unwrap()),
            signature(&baseline)
        );
        // "dispatch" occurs in every path. It cannot supply a second,
        // distinct declaration term, even when repeated in the request.
        let repeated = bundle(&root, "dispatch dispatch", "full", "off", Some(mode));
        assert_eq!(repeated["selection_policy"]["codec"]["files_with_bonus"], 0);
        assert!(result.iter().any(|f| {
            f["reasons"]
                .to_string()
                .contains(&format!("{label} path and declaration"))
        }));
        assert_eq!(
            signature(&result),
            signature(&context(&root, query, "full", mode))
        );
        assert_eq!(
            protected,
            signature(&context(&root, explicit, "full", mode))
        );
        let paths = context(&root, query, "path_only", mode);
        assert!(
            paths
                .iter()
                .all(|f| !f.to_string().contains("path and declaration"))
        );
    }
}

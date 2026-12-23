//! Exercise real CLI persistence, read-only state and both students.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    state: TempDir,
    by_flag: bool,
}
impl Fixture {
    fn new(by_flag: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        for (name, src) in [
            (
                "weather.py",
                "from cloud import drizzle\n\ndef rainfall(precipitation):\n    return drizzle(precipitation)\n",
            ),
            (
                "cloud.py",
                "def drizzle(amount):\n    return amount * 100\n",
            ),
            (
                "planets.py",
                "def lunar_orbit(planet):\n    return planet.angle\n",
            ),
            (
                "orders.py",
                "def invoice_amount(price):\n    return price * 100\n",
            ),
            (
                "shapes.rs",
                "struct Ticket { buyer: String, prices: Vec<f64> }\n",
            ),
            (
                "ledger.ts",
                "export const revenue = (sales: number[]) => sales.length\n",
            ),
            (".env", "PRIVATE_VALUE=never_embed_this_value\n"),
        ] {
            fs::write(root.path().join(name), src).unwrap();
        }
        Self {
            root,
            state,
            by_flag,
        }
    }
    fn index(&self) -> PathBuf {
        self.state.path().join("index.json")
    }
    fn model(&self) -> PathBuf {
        self.state.path().join("exports/code-encoder-v1/model.bin")
    }
    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_leio-code"));
        cmd.args(["--json", "--repo"])
            .arg(self.root.path())
            .env("LEIO_DISABLE_EVENTS", "1")
            .env("LEIO_INDEX_TTL_SECS", "300")
            .env_remove("LEIO_REUSE_INDEX")
            .env_remove("LEIO_CONTEXT_ABLATION")
            .env_remove("LEIO_CONTEXT_CODEC")
            .env_remove("LEIO_CONTEXT_TRACE");
        if self.by_flag {
            cmd.arg("--index-path")
                .arg(self.index())
                .env("LEIO_INDEX_PATH", self.state.path().join("other/bad.json"));
        } else {
            cmd.env("LEIO_INDEX_PATH", self.index());
        }
        cmd
    }
    fn call(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }
    fn cli(&self, args: &[&str]) -> Value {
        let o = self.call(args);
        assert!(
            o.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&o.stderr)
        );
        serde_json::from_slice(&o.stdout).unwrap()
    }
    fn context(&self, task: &str, codec: &str) -> Value {
        self.cli(&["context", task, "--codec", codec, "--limit", "3"])["entities"][0].clone()
    }
}
fn paths(value: &Value) -> Vec<&str> {
    value["files_to_read"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["path"].as_str().unwrap())
        .collect()
}

#[test]
fn noisy_reproduction_keeps_one_distinct_opening_match_without_displacing_references() {
    let fixture = Fixture::new(true);
    let dir = fixture.root.path().join("network");
    fs::create_dir(&dir).unwrap();
    for n in 0..6 {
        fs::write(
            dir.join(format!("timeout_{n}.py")),
            format!(
                "def report_connection_network_timeout_{n}(retry, wait, status): return \"lost connection timeout socket error failure\"\n"
            ),
        )
        .unwrap();
    }
    let query = |task: &str, limit: &str| {
        fixture.cli(&["context", "--full", "--limit", limit, "--", task])["entities"][0].clone()
    };
    let heading = "invoice amount price";
    let noise = "network connection timeout retry wait status report socket failure lost error";
    let single = query(&format!("{heading} {noise}"), "5");
    let task = format!("\r\n{heading}\r\n\r\n{noise}");
    let multi = query(&task, "5");
    assert!(!paths(&single).contains(&"orders.py"));
    assert_eq!(paths(&multi)[..4], paths(&single)[..4]);
    assert_eq!(paths(&multi)[4], "orders.py");
    assert_eq!(multi["selection_policy"]["codec"]["opening_line_rank"], 5);
    assert!(
        multi["files_to_read"][4]["reasons"]
            .to_string()
            .contains("opening line")
    );

    let small = query(&task, "4");
    assert_eq!(
        paths(&small),
        paths(&query(&format!("{heading} {noise}"), "4"))
    );
    let larger = query(&task, "8");
    let ordered = paths(&larger);
    assert_eq!(
        ordered.len(),
        ordered
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
    );
    assert_eq!(ordered[4], "orders.py");
    assert!(
        larger["files_to_read"]
            .as_array()
            .unwrap()
            .windows(2)
            .all(|w| w[0]["score"].as_i64() >= w[1]["score"].as_i64())
    );

    let named = (0..5)
        .map(|n| format!("network/timeout_{n}.py"))
        .collect::<Vec<_>>();
    let exact = query(&format!("{heading}\n{} {noise}", named.join(" ")), "5");
    assert!(
        named
            .iter()
            .all(|path| paths(&exact).contains(&path.as_str()))
    );
    for result in [&single, &small, &exact] {
        assert!(
            result["selection_policy"]["codec"]
                .get("opening_line_rank")
                .is_none()
        );
    }
}

#[test]
fn ordinary_ranking_keeps_the_implementation_and_matching_test_ahead_of_sample_code() {
    let fixture = Fixture::new(true);
    let root = fixture.root.path();
    for (name, body) in [
        (
            "examples/rain.py",
            "def rainfall_precipitation(): return \"precipitation rainfall drizzle\"\n",
        ),
        (
            "tests/test_weather.py",
            "def test_rainfall(): return \"precipitation\"\n",
        ),
        (
            "rain.py",
            "def rainfall_gauge(): return \"precipitation\"\n",
        ),
        (
            "forecast.py",
            "def check_forecast(): return \"rainfall drizzle\"\n",
        ),
        (
            "snow.py",
            "def snowfall(): return \"precipitation rainfall\"\n",
        ),
    ] {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    let query = |task: &str| {
        fixture.cli(&["context", task, "--full", "--limit", "6"])["entities"][0].clone()
    };
    let ctx = query("rainfall drizzle precipitation");
    assert_eq!(paths(&ctx)[0], "weather.py");
    assert!(paths(&ctx)[..3].contains(&"tests/test_weather.py"));
    let rows = ctx["files_to_read"].as_array().unwrap();
    assert!(
        rows.windows(2)
            .all(|w| w[0]["score"].as_i64() >= w[1]["score"].as_i64())
    );
    for row in rows {
        let reasons = row["reasons"].to_string();
        assert_eq!(
            reasons.contains("example, fixture or benchmark"),
            row["path"] == "examples/rain.py"
        );
        assert_eq!(
            reasons.contains("matching source, header or test path"),
            row["path"] == "tests/test_weather.py"
        );
    }
    for task in [
        "rainfall example precipitation",
        "fix examples/rain.py rainfall precipitation",
    ] {
        let result = query(task);
        assert_eq!(paths(&result)[0], "examples/rain.py");
        assert!(
            !result["files_to_read"][0]["reasons"]
                .to_string()
                .contains("outside the requested scope")
        );
    }
}

#[test]
fn test_excerpts_retain_setup_independent_examples_and_cited_lines() {
    let f = Fixture::new(true);
    let path = "test_weather.py";
    let mut body = "from weather import rainfall\r\n".to_owned();
    for i in 0..400 {
        let name = match i {
            100 => "drizzle",
            300 => "sleet",
            _ => "weather",
        };
        body.push_str(&format!(
            "def test_{name}_{i}():\r\n    assert {i} >= 0  # 雨\r\n"
        ));
    }
    fs::write(f.root.path().join(path), &body).unwrap();
    let plan = |task: &str| {
        let ctx = f.cli(&["context", task, "--limit", "1", "--read-budget", "4096"]);
        let file = &ctx["entities"][0]["read_plan"]["files"][0];
        assert_eq!(file["path"], path);
        assert_eq!(file["role"], "test");
        assert!(file["bytes"].as_u64().unwrap() <= 4096);
        let mut lines = Vec::new();
        for span in file["ranges"].as_array().unwrap() {
            let lo = span["start_line"].as_u64().unwrap() as usize;
            let hi = span["end_line"].as_u64().unwrap() as usize;
            let size: usize = body
                .split_inclusive('\n')
                .skip(lo - 1)
                .take(hi - lo + 1)
                .map(str::len)
                .sum();
            assert_eq!(span["bytes"], size);
            lines.extend(lo..=hi);
        }
        assert!(lines.windows(2).all(|w| w[0] < w[1]));
        lines
    };
    let excerpts = plan("drizzle sleet in test_weather.py");
    for line in [1, 202, 203, 602, 603, 801] {
        assert!(excerpts.contains(&line), "missing line {line}");
    }
    let pinned = plan("drizzle sleet in `test_weather.py:401`");
    assert!(pinned.contains(&401));
}

#[test]
fn budgeted_context_finds_a_linked_test_without_changing_the_ranking() {
    let f = Fixture::new(true);
    let root = f.root.path();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(root.join("rainfall.py"), "def rainfall0(precipitation):\n    severe_hail_crystals = precipitation * 2\n    return severe_hail_crystals\n").unwrap();
    fs::write(
        root.join("tests/test_rainfall.py"),
        "import rainfall\n\ndef test_moisture():\n    assert rainfall.rainfall0(10) == 20\n",
    )
    .unwrap();
    for i in 1..6 {
        fs::write(root.join(format!("cloud{i}.py")), format!("def rainfall{i}(precipitation, severe_hail_crystals=None):\n    return precipitation * {i}\n")).unwrap();
    }
    for i in 6..12 {
        fs::write(
            root.join(format!("cloud{i}.py")),
            "def rain(depth): return depth\n",
        )
        .unwrap();
    }
    let task = "severe hail crystals precipitation";
    let base = f.cli(&["context", task, "--limit", "4"]);
    let ordinary = &base["entities"][0];
    assert!(ordinary.get("read_plan").is_none());
    let query = |extra: &[&str]| {
        let mut args = vec!["context", task, "--limit", "4", "--read-budget", "1024"];
        args.extend_from_slice(extra);
        f.cli(&args)["entities"][0].clone()
    };
    let active = query(&[]);
    assert_eq!(active["files_to_read"], ordinary["files_to_read"]);
    let plan = &active["read_plan"];
    let files = plan["files"].as_array().unwrap();
    assert_eq!(files.len(), 4);
    assert_eq!(files[0]["path"], paths(ordinary)[0]);
    assert_eq!(files[1]["path"], paths(ordinary)[1]);
    let test = files.iter().find(|e| e["role"] == "test").unwrap();
    assert_eq!(test["path"], "tests/test_rainfall.py");
    assert_eq!(test["support"]["seed"], "rainfall.py");
    assert_eq!(test["support"]["call_or_import"], true);
    assert_eq!(test["support"]["mirrored_name"], true);
    assert_eq!(test["support"]["lexical"], 0.);
    assert!(!plan.to_string().contains("severe_hail_crystals"));
    assert_eq!(plan, &query(&["--full"])["read_plan"]);
    assert!(plan["source_bytes"].as_u64().unwrap() <= 1024);
    assert_eq!(
        query(&["--test-slots", "0"])["read_plan"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["path"].as_str().unwrap())
            .collect::<Vec<_>>(),
        paths(ordinary)
    );
    assert_eq!(query(&["--codec", "off"])["read_plan"]["discovery"], false);
    for invalid in [
        &["context", task, "--read-budget", "0"][..],
        &["context", task, "--read-budget", "131073"],
        &["context", task, "--test-slots", "2"],
        &["context", task, "--read-budget", "1", "--test-slots", "5"],
    ] {
        assert!(!f.call(invalid).status.success());
    }
    assert!(!root.join(".leio-code").exists());
}

#[test]
fn a_test_can_replace_a_repeated_bare_definition_but_never_a_named_target() {
    let f = Fixture::new(true);
    for i in 0..8 {
        fs::write(
            f.root.path().join(format!("variant{i}.py")),
            format!("class Variant{i}:\n    def common_call(self):\n        return {i}\n"),
        )
        .unwrap();
    }
    fs::write(f.root.path().join("test_variant0.py"),
        "from variant0 import Variant0\n\ndef test_example():\n    assert Variant0().common_call() == 0\n").unwrap();
    let query = |task| {
        f.cli(&["context", task, "--limit", "8", "--read-budget", "16384"])["entities"][0].clone()
    };
    let c = query("common_call() Variant0");
    let plan = c["read_plan"]["files"].as_array().unwrap();
    assert_eq!(plan.len(), 8);
    assert!(!paths(&c).contains(&"test_variant0.py"));
    assert_eq!(plan[7]["path"], "test_variant0.py");
    assert_eq!(plan[7]["support"]["seed"], "variant0.py");
    assert_eq!(plan[7]["support"]["direct_name"], true);
    for task in [
        "common_call() Variant0 variant7.py",
        "common_call() Variant0 Variant7.common_call",
    ] {
        let c = query(task);
        assert!(
            c["read_plan"]["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["path"] == "variant7.py")
        );
    }
    let explicit = query(
        "Variant0.common_call Variant1.common_call Variant2.common_call Variant3.common_call Variant4.common_call Variant5.common_call Variant6.common_call Variant7.common_call",
    );
    assert!(
        explicit["read_plan"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["rank"].is_number())
    );
}

#[cfg(unix)]
#[test]
fn a_reused_index_cannot_plan_a_replaced_file_or_external_symlink() {
    use leio_code::context::{ContextCodec, ContextSettings, context_for};
    use std::os::unix::fs::symlink;
    let f = Fixture::new(false);
    f.cli(&["index"]);
    // The CLI refreshes a changed snapshot at startup. Keep the earlier
    // snapshot to exercise changes that happen after that freshness check.
    let snapshot = leio_code::indexer::load_index(&f.index()).unwrap();
    let file = f.root.path().join("weather.py");
    fs::write(&file, "stale\n").unwrap();
    for linked in [false, true] {
        if linked {
            fs::remove_file(&file).unwrap();
            symlink(f.state.path().join("index.json"), &file).unwrap();
        }
        let value = context_for(
            &snapshot,
            f.root.path(),
            "weather.py",
            ContextSettings {
                limit: 3,
                full: false,
                diff: false,
                codec: ContextCodec::Off,
                read_budget: Some(8192),
                test_slots: None,
            },
        );
        let plan = &value.entities[0]["read_plan"];
        assert!(
            plan["files"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["path"] != "weather.py")
        );
        assert!(
            plan["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["path"] == "weather.py" && v["reason"] == "unavailable_or_stale")
        );
    }
}

fn unit(value: &Value) {
    let v = value.as_array().unwrap();
    assert_eq!(v.len(), 64);
    let n = v.iter().map(|x| x.as_f64().unwrap().powi(2)).sum::<f64>();
    assert!((n - 1.).abs() < 1e-5);
}
fn assert_private(path: &Path) {
    assert!(path.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
    }
}

#[test]
fn both_students_are_persistent_and_do_not_emit_raw_inputs() {
    for (student, by_flag) in [("b1", true), ("b3", false)] {
        let f = Fixture::new(by_flag);
        let args = ["encoder", "fit", "--student", student, "--seed", "19"];
        let report = f.cli(&args);
        let meta = &report["model"];
        assert_eq!(meta["seed"], 19);
        assert_eq!(meta["student"], student);
        assert_eq!(meta["width"], 64);
        assert_eq!(meta["files"], 6);
        assert_eq!(meta["edges"].as_array().unwrap().len(), 4);
        assert!(meta["loss_after"][0].as_f64().unwrap() < meta["loss_before"][0].as_f64().unwrap());
        assert_eq!(f.cli(&["encoder", "inspect"])["model"], *meta);
        assert_private(&f.model());
        assert!(
            !f.state
                .path()
                .join("exports/code-graph-v1/query-cache.json")
                .exists()
        );
        let bytes = fs::read(f.model()).unwrap();
        assert_eq!(bytes.len() as u64, report["bytes"]);
        for s in [
            "lunar_orbit",
            "weather.py",
            "precipitation",
            "never_embed_this_value",
            "invoice_amount",
        ] {
            assert!(!bytes.windows(s.len()).any(|w| w == s.as_bytes()), "{s}");
        }
        f.cli(&args);
        assert_eq!(fs::read(f.model()).unwrap(), bytes);
        let vector = f.cli(&["encoder", "file", "weather.py"]);
        unit(&vector["vector"]);
        assert!(!f.call(&["encoder", "file", "../outside"]).status.success());
        assert!(!f.call(&["encoder", "file", ".env"]).status.success());
        let query = f.cli(&[
            "encoder",
            "query",
            "rainfall precipitation drizzle",
            "--limit",
            "3",
        ]);
        unit(&query["vector"]);
        assert_eq!(query["model_id"], report["model_id"]);
        assert_eq!(query["space"], "retrieval");
        assert_eq!(query["model_id"].as_str().unwrap().len(), 64);
        assert_eq!(query["model_id"], vector["model_id"]);
        let related = f.cli(&["encoder", "related", "weather.py", "--limit", "40"]);
        assert_eq!(related["space"], "relations");
        assert_eq!(related["model_id"], query["model_id"]);
        unit(&related["vector"]);
        assert_ne!(related["vector"], vector["vector"]);
        let hints = related["suggestions"].as_array().unwrap();
        assert!(meta["known_pairs"].as_u64().unwrap() > 0);
        assert!(!hints.is_empty());
        assert!(
            hints
                .iter()
                .all(|h| h["path"] != "weather.py" && h["path"] != "cloud.py")
        );
        let near = query["nearest"].as_array().unwrap();
        assert_eq!(near.len(), 3);
        assert_eq!(near[0]["path"], "weather.py");
        let cos = near[0]["cosine"].as_f64().unwrap();
        assert!(cos > 0. && cos <= 1.);
        let v = f.cli(&["encoder", "query", "xyzunknownkey"]);
        assert!(v["vector"].is_null() && v["nearest"].as_array().unwrap().is_empty());
        for codec in ["lejepa", "lexical"] {
            let context = f.context("precipitation drizzle", codec);
            let info = &context["selection_policy"]["codec"];
            assert_eq!(info["requested"], codec);
            assert_eq!(info["model"]["model_id"], report["model_id"]);
            assert_eq!(info["status"], "applied");
            assert!(paths(&context).contains(&"weather.py"));
            let named = f.context("Change orders.py for precipitation drizzle", codec);
            assert_eq!(paths(&named)[0], "orders.py");
            let absent = f.context("xyzunknownkey", codec);
            assert_eq!(
                absent["selection_policy"]["codec"]["status"],
                "no_selective_terms"
            );
            assert_eq!(paths(&absent), paths(&f.context("xyzunknownkey", "off")));
        }
        assert_eq!(fs::read(f.model()).unwrap(), bytes);
        assert!(!f.root.path().join(".leio-code").exists());
        assert!(!f.state.path().join("other").exists());
    }
}

#[test]
fn default_first_use_repairs_damage_and_honors_the_off_control() {
    let f = Fixture::new(true);
    let q = "invoice amount";
    let context = || f.cli(&["context", q, "--limit", "3"])["entities"][0].clone();
    let off = f.context(q, "off");
    assert!(!f.model().exists());
    assert!(off["selection_policy"].get("codec").is_none());
    assert!(!f.call(&["encoder", "inspect"]).status.success());
    let active = context();
    let receipt = &active["selection_policy"]["codec"];
    assert_eq!(receipt["cache"], "trained");
    assert_eq!(receipt["requested"], "lejepa");
    assert_eq!(receipt["status"], "applied");
    assert_eq!(receipt["model"]["student"], "b3");
    assert_eq!(receipt["model"]["seed"], 42);
    assert_private(&f.model());
    let again = context();
    assert_eq!(paths(&active), paths(&again));
    assert_eq!(again["selection_policy"]["codec"]["cache"], "reused");
    let bytes = fs::read(f.model()).unwrap();
    let mut broken = bytes.clone();
    broken[7] ^= 1;
    // A valid checksum does not excuse an invalid header length.
    let mut malformed = bytes[..bytes.len() - 32].to_owned();
    let i = b"LEIO-JEPA\x01".len();
    malformed[i..i + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    malformed.extend(Sha256::digest(&malformed));
    for bad in [
        &broken[..],
        &bytes[..12],
        &bytes[..bytes.len() - 1],
        &malformed,
    ] {
        fs::write(f.model(), bad).unwrap();
        assert!(!f.call(&["encoder", "inspect"]).status.success());
        assert_eq!(paths(&off), paths(&f.context(q, "off")));
        assert_eq!(fs::read(f.model()).unwrap(), bad);
        assert_eq!(context()["selection_policy"]["codec"]["cache"], "trained");
        assert_eq!(fs::read(f.model()).unwrap(), bytes);
    }
    for (query, extra) in [("fix(orders): invoice amount", None), (q, Some("--diff"))] {
        let mut args = vec!["context", query];
        args.extend(extra);
        let info = f.cli(&args);
        assert_eq!(
            info["entities"][0]["selection_policy"]["codec"]["mode"],
            "ties"
        );
    }
    assert!(!f.root.path().join(".leio-code").exists());
    assert!(!f.state.path().join("other").exists());
}

#[test]
fn exact_refresh_rekeys_the_vocabulary_and_matches_forced_training() {
    for student in ["b1", "b3"] {
        let f = Fixture::new(true);
        let file = f.root.path().join("planets.py");
        let fit = || f.cli(&["encoder", "fit", "--seed", "13", "--student", student]);
        let index = || f.cli(&["index"])["entities"][0]["encoder"].clone();
        let previous = fit();
        let rename = "def lunar_orbit(satellite):\n    return satellite.angle\n";
        fs::write(&file, rename).unwrap();
        let refresh = index();
        assert_eq!(refresh["status"], "refreshed");
        assert_ne!(refresh["model_id"], previous["model_id"]);
        assert_eq!(refresh["student"], student);
        let bytes = fs::read(f.model()).unwrap();
        assert_eq!(index()["status"], "reused");
        let query = f.cli(&["encoder", "query", "satellite"]);
        assert_eq!(refresh["model_id"], fit()["model_id"]);
        assert_eq!(bytes, fs::read(f.model()).unwrap());
        assert_eq!(query, f.cli(&["encoder", "query", "satellite"]));

        fs::write(&file, format!("{rename}\n")).unwrap();
        let context = f.context("lunar satellite", "lejepa");
        assert_eq!(context["selection_policy"]["codec"]["cache"], "refreshed");
        assert_eq!(index()["model_id"], fit()["model_id"]);
        // A collision with a different word is not a bijection.
        fs::write(&file, rename.replace("satellite", "price")).unwrap();
        assert_eq!(index()["status"], "trained");
        assert_eq!(index()["model_id"], fit()["model_id"]);
    }
}

#[test]
fn a_missing_corrupt_or_mismatched_input_stamp_forces_a_fit() {
    let f = Fixture::new(false);
    let stamp = f.model().with_extension("inputs");
    let fit = |seed| f.cli(&["encoder", "fit", "--seed", seed]);
    let index = || f.cli(&["index"])["entities"][0]["encoder"].clone();
    fit("15");
    let wrong = fs::read(&stamp).unwrap();
    assert_eq!(wrong.len(), 64);
    fit("17");
    for (i, bad) in [Some(wrong), Some(vec![0; 64]), None]
        .into_iter()
        .enumerate()
    {
        if let Some(data) = bad {
            fs::write(&stamp, data).unwrap();
        } else {
            fs::remove_file(&stamp).unwrap();
        }
        fs::write(
            f.root.path().join("planets.py"),
            format!(
                "def lunar_orbit(planet):\n    return planet.angle\n{}",
                "\n".repeat(i + 1)
            ),
        )
        .unwrap();
        let new = index();
        assert_eq!(new["status"], "trained");
        assert_eq!(new["model_id"], fit("17")["model_id"]);
    }
}

#[test]
fn indexing_prepares_the_model_and_only_code_drift_refits_it() {
    let f = Fixture::new(true);
    let index = || f.cli(&["index"])["entities"][0]["encoder"].clone();
    assert_eq!(index()["status"], "trained");
    let old = f.cli(&["encoder", "fit", "--seed", "13", "--student", "b1"]);
    let path = "orders.py";
    let before = f.cli(&["encoder", "file", path]);
    // Move the ordinal of orders.py in the index without changing its code.
    let first: Value = serde_json::from_slice(&fs::read(f.index()).unwrap()).unwrap();
    fs::write(f.root.path().join("a.json"), "{}").unwrap();
    let reuse = index();
    let second: Value = serde_json::from_slice(&fs::read(f.index()).unwrap()).unwrap();
    assert!(second["files"].as_array().unwrap().len() > first["files"].as_array().unwrap().len());
    assert_eq!(reuse["status"], "reused");
    assert_eq!(reuse["model_id"], old["model_id"]);
    assert_eq!(f.cli(&["encoder", "file", path]), before);
    fs::write(f.root.path().join(path), "def cancelled():\n    pass\n").unwrap();
    let new = index();
    assert_eq!(new["status"], "trained");
    assert_ne!(new["model_id"], old["model_id"]);
    assert_eq!(new["student"], "b1");
    let query = f.cli(&["encoder", "query", "cancelled"]);
    assert_eq!(query["model"]["seed"], 13);
    assert_eq!(query["model_id"], new["model_id"]);
    assert!(!f.root.path().join(".leio-code").exists());
    assert!(!f.state.path().join("other").exists());
}

#[test]
fn parallel_first_queries_share_one_model() {
    let f = Fixture::new(false);
    let mut cmd = f.command();
    assert!(
        cmd.env("LEIO_CONTEXT_CODEC", "off")
            .arg("index")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!f.model().exists());
    let mut jobs = vec![];
    for _ in 0..3 {
        jobs.push(
            f.command()
                .args(["context", "precipitation drizzle"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    let mut trained = 0;
    let mut ids = std::collections::HashSet::new();
    for job in jobs {
        let value = job.wait_with_output().unwrap();
        assert!(value.status.success());
        let reply: Value = serde_json::from_slice(&value.stdout).unwrap();
        let receipt = &reply["entities"][0]["selection_policy"]["codec"];
        assert_eq!(receipt["status"], "applied");
        trained += usize::from(receipt["cache"] == "trained");
        ids.insert(receipt["model"]["model_id"].as_str().unwrap().to_owned());
    }
    assert_eq!(trained, 1);
    assert_eq!(ids.len(), 1);
}

#[test]
fn link_audit_masks_pairs_before_training_and_never_replaces_the_model() {
    let f = Fixture::new(false);
    assert_eq!(f.cli(&["encoder", "audit"])["evaluated_sources"], 0);
    assert!(!f.model().exists());
    for i in 0..10 {
        let j = (i + 1) % 10;
        fs::write(
            f.root.path().join(format!("unit{i}.py")),
            format!("from unit{j} import shade{j}\n\ndef shade{i}(x):\n    return shade{j}(x)\n"),
        )
        .unwrap();
    }
    f.cli(&["index"]);
    let before = fs::read(f.model()).unwrap();
    let args = ["encoder", "audit", "--seed", "7", "--split-seed", "456"];
    let audit = f.cli(&args);
    let n = f.cli(&["encoder", "inspect"])["model"]["known_pairs"]
        .as_u64()
        .unwrap();
    assert!(n >= 10);
    assert_eq!(audit["withheld_pairs"], n / 5);
    assert_eq!(audit["retained_pairs"], n - n / 5);
    assert!(audit["evaluated_sources"].as_u64().unwrap() >= 2);
    for name in [
        "degree",
        "body",
        "body_degree",
        "views01_degree",
        "cosine",
        "related",
        "no_edges",
        "shuffled",
        "retrieval",
    ] {
        for key in ["recall_at_5", "hit_at_1", "mean_fraction_ahead"] {
            let v = audit["metrics"][name][key].as_f64().unwrap();
            assert!((0.0..=1.0).contains(&v));
        }
    }
    assert_eq!(audit, f.cli(&args));
    assert_eq!(before, fs::read(f.model()).unwrap());
}

#[test]
fn insufficient_code_never_overwrites_an_earlier_model() {
    let f = Fixture::new(false);
    f.cli(&["encoder", "fit"]);
    let before = fs::read(f.model()).unwrap();
    for name in [
        "weather.py",
        "orders.py",
        "planets.py",
        "shapes.rs",
        "ledger.ts",
    ] {
        fs::remove_file(f.root.path().join(name)).unwrap();
    }
    assert_eq!(
        f.cli(&["index"])["entities"][0]["encoder"]["status"],
        "unavailable"
    );
    assert!(!f.call(&["encoder", "fit"]).status.success());
    let receipt = f.context("cloud drizzle", "lejepa");
    assert_eq!(
        receipt["selection_policy"]["codec"]["status"],
        "unavailable"
    );
    assert_eq!(paths(&receipt), paths(&f.context("cloud drizzle", "off")));
    assert_eq!(fs::read(f.model()).unwrap(), before);
}

#[test]
fn upgrading_reextracts_old_sql_kinds_before_the_default_fit() {
    let f = Fixture::new(false);
    fs::write(
        f.root.path().join("schema.sql"),
        "CREATE TABLE product (id INTEGER);\n",
    )
    .unwrap();
    let initial = f.cli(&["index"]);
    let mut index: Value = serde_json::from_slice(&fs::read(f.index()).unwrap()).unwrap();
    let current = index["version"].as_u64().unwrap();
    assert!(current >= 21);
    index["version"] = Value::from(20);
    let key = index["files"]
        .as_array()
        .unwrap()
        .iter()
        .position(|f| f["path"] == "schema.sql")
        .unwrap();
    assert_eq!(index["files"][key]["symbols"][0]["kind"], "module");
    index["files"][key]["symbols"][0]["kind"] = Value::from("variable");
    fs::write(f.index(), serde_json::to_vec(&index).unwrap()).unwrap();
    fs::remove_file(f.model()).unwrap();
    let context = f.cli(&["context", "product"]);
    let new: Value = serde_json::from_slice(&fs::read(f.index()).unwrap()).unwrap();
    assert_eq!(new["version"], current);
    assert_eq!(new["files"][key]["symbols"][0]["kind"], "module");
    let codec = &context["entities"][0]["selection_policy"]["codec"];
    assert_eq!(codec["cache"], "trained");
    assert_eq!(
        codec["model"]["model_id"],
        initial["entities"][0]["encoder"]["model_id"]
    );
}

#[test]
#[cfg(unix)]
fn automatic_repairs_do_not_overwrite_a_link_target() {
    let f = Fixture::new(true);
    let marker = f.state.path().join("do-not-replace");
    fs::write(&marker, b"original").unwrap();
    fs::create_dir_all(f.model().parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&marker, f.model()).unwrap();
    let result = f.cli(&["context", "drizzle"]);
    assert_eq!(
        result["entities"][0]["selection_policy"]["codec"]["status"],
        "unavailable"
    );
    assert!(fs::symlink_metadata(f.model()).unwrap().is_symlink());
    assert_eq!(fs::read(marker).unwrap(), b"original");
}

#[test]
fn numeric_training_matches_the_saved_centroids_without_paths_or_labels() {
    use leio_code::{code_encoder::TrainingSet, indexer::load_index};
    let f = Fixture::new(true);
    f.cli(&["index"]);
    let index = load_index(&f.index()).unwrap();
    let set = TrainingSet::from_index(&index, f.root.path()).unwrap();
    let wire = serde_json::to_string(&set).unwrap();
    for needle in [
        "weather",
        "drizzle",
        "precipitation",
        "schema.sql",
        "private",
        "labels",
        "task",
    ] {
        assert!(!wire.contains(needle));
    }
    let decoded: TrainingSet = serde_json::from_str(&wire).unwrap();
    let vectors = decoded.train(42).unwrap();
    assert_eq!(vectors.retrieval.len(), 6);
    for (i, path) in [
        "cloud.py",
        "ledger.ts",
        "orders.py",
        "planets.py",
        "shapes.rs",
        "weather.py",
    ]
    .iter()
    .enumerate()
    {
        for (mode, expected) in [
            ("file", &vectors.retrieval[i]),
            ("related", &vectors.relations[i]),
        ] {
            let v = f.cli(&["encoder", mode, path]);
            let values = v["vector"].as_array().unwrap();
            assert_eq!(values.len(), expected.len());
            assert!(
                values
                    .iter()
                    .zip(expected)
                    .all(|(a, &b)| (a.as_f64().unwrap() - f64::from(b)).abs() < 1e-6)
            );
        }
    }
}

#[test]
fn newer_encoder_headers_are_left_for_their_writer() {
    let f = Fixture::new(true);
    f.cli(&["index"]);
    let bytes = fs::read(f.model()).unwrap();
    let header = b"LEIO-JEPA\x01".len();
    let n = u32::from_le_bytes(bytes[header..header + 4].try_into().unwrap()) as usize;
    let end = header + 4 + n;
    let mut metadata: Value = serde_json::from_slice(&bytes[header + 4..end]).unwrap();
    metadata["version"] = 2.into();
    metadata["future_field"] = true.into();
    let new_header = serde_json::to_vec(&metadata).unwrap();
    let mut future = bytes[..header].to_vec();
    future.extend((new_header.len() as u32).to_le_bytes());
    future.extend(new_header);
    future.extend(&bytes[end..bytes.len() - 32]);
    future.extend(Sha256::digest(&future));
    fs::write(f.model(), &future).unwrap();
    let item = f.context("invoice amount", "lejepa");
    assert_eq!(item["selection_policy"]["codec"]["status"], "unavailable");
    assert!(
        item["selection_policy"]["codec"]["reason"]
            .as_str()
            .unwrap()
            .contains("newer")
    );
    assert_eq!(future, fs::read(f.model()).unwrap());
    assert!(!f.model().with_extension("retry").exists());
}

#[test]
fn an_older_in_memory_index_cannot_replace_a_newer_fit() {
    use leio_code::{
        code_encoder::{Encoder, Student, fit, model_path},
        indexer::{build_or_update_index, default_index_path},
    };
    let f = Fixture::new(false);
    let root = f.root.path().canonicalize().unwrap();
    let path = default_index_path(&root);
    let index = || build_or_update_index(&root, &path, true).unwrap();
    let older = index();
    fs::write(root.join("add.py"), "def important(ready): return ready\n").unwrap();
    let newer = index();
    assert!(newer.files.len() > older.files.len());
    let (enc, trained) = Encoder::ensure(&newer, &root).unwrap();
    assert!(trained);
    let before = fs::read(model_path(&root)).unwrap();
    assert!(Encoder::ensure(&older, &root).is_err());
    assert!(fit(&older, &root, 12, Student::B1).is_err());
    assert_eq!(fs::read(model_path(&root)).unwrap(), before);
    assert_eq!(
        enc.model_id(),
        Encoder::open(&newer, &root).unwrap().model_id()
    );
}

#[test]
fn failed_cold_fits_back_off_until_the_snapshot_changes() {
    use leio_code::{
        code_encoder::{Encoder, model_path},
        indexer::{build_or_update_index, default_index_path},
    };
    let f = Fixture::new(false);
    let root = f.root.path().canonicalize().unwrap();
    let index = build_or_update_index(&root, &default_index_path(&root), true).unwrap();
    let path = root.join("weather.py");
    fs::remove_file(&path).unwrap();
    assert!(Encoder::ensure(&index, &root).is_err());
    let marker = model_path(&root).with_extension("retry");
    let key = fs::read(&marker).unwrap();
    assert!(key.len() == 64 && key.iter().all(u8::is_ascii_hexdigit));
    let err = Encoder::ensure(&index, &root).err().unwrap();
    assert!(err.to_string().contains("last minute"));
    fs::write(&path, "def revised(): pass\n").unwrap();
    let latest = build_or_update_index(&root, &default_index_path(&root), true).unwrap();
    assert!(Encoder::ensure(&latest, &root).unwrap().1);
    assert!(!marker.exists());
}

#[test]
fn explicit_index_keeps_graph_export_and_encoder_in_the_same_state_directory() {
    let f = Fixture::new(true);
    let first = f.cli(&["index"])["entities"][0]["encoder"].clone();
    assert_eq!(first["status"], "trained");
    let model = fs::read(f.model()).unwrap();
    f.cli(&["export", "code-graph"]);
    let graph = f.state.path().join("exports/code-graph-v1");
    for name in ["query-cache.json", "manifest.json", "graph.nq"] {
        assert!(graph.join(name).is_file(), "{name}");
    }
    let policy = &f.context("precipitation drizzle", "lejepa")["selection_policy"]["codec"];
    assert_eq!(policy["cache"], "reused");
    assert_eq!(policy["model"]["model_id"], first["model_id"]);
    assert_eq!(fs::read(f.model()).unwrap(), model);
    assert!(!f.state.path().join("other").exists());
    assert!(!f.root.path().join(".leio-code").exists());
}

#[test]
fn fit_projects_links_without_reading_or_overwriting_the_export() {
    let f = Fixture::new(true);
    let meta = f.cli(&["encoder", "fit"]);
    let edges = &meta["model"]["edges"];
    assert!(edges[0].as_u64().unwrap() > 0 && edges[2].as_u64().unwrap() > 0);
    let dir = f.state.path().join("exports/code-graph-v1");
    assert!(!dir.exists());
    fs::create_dir_all(&dir).unwrap();
    let cache = dir.join("query-cache.json");
    let marker = b"independent artifact";
    fs::write(&cache, marker).unwrap();
    assert_eq!(f.cli(&["encoder", "fit"]), meta);
    assert_eq!(fs::read(cache).unwrap(), marker);
    assert!(!dir.join("graph.nq").exists());
}

#[test]
fn changes_to_import_resolution_inputs_invalidate_the_model() {
    let f = Fixture::new(true);
    let index = || f.cli(&["index"])["entities"][0]["encoder"].clone();
    let first = index();
    fs::write(
        f.root.path().join("Cargo.toml"),
        "[package]\nname = 'cloud'\n",
    )
    .unwrap();
    let second = index();
    assert_eq!(second["status"], "trained");
    assert_ne!(first["model_id"], second["model_id"]);
    fs::write(
        f.root.path().join("tsconfig.json"),
        r#"{"extends":"./base.json"}"#,
    )
    .unwrap();
    fs::write(f.root.path().join("base.json"), "{}").unwrap();
    let third = index();
    assert_eq!(third["status"], "trained");
    assert_eq!(index()["status"], "reused");
    fs::write(
        f.root.path().join("base.json"),
        r#"{"compilerOptions":{"baseUrl":"."}}"#,
    )
    .unwrap();
    let fourth = index();
    assert_eq!(fourth["status"], "trained");
    assert_ne!(third["model_id"], fourth["model_id"]);
}

#[cfg(unix)]
#[test]
fn automatic_fits_enforce_source_and_cache_boundaries() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new(false);
    let alias = f.root.path().join("alias.py");
    symlink(f.root.path().join("cloud.py"), &alias).unwrap();
    f.cli(&["index"]);
    assert!(f.model().exists());
    let dir = f.model().parent().unwrap().to_path_buf();
    let over = f.state.path().join("redirect");
    fs::rename(&dir, &over).unwrap();
    symlink(&over, &dir).unwrap();
    assert!(!f.call(&["encoder", "inspect"]).status.success());
    assert_eq!(
        f.context("drizzle amount", "lejepa")["selection_policy"]["codec"]["status"],
        "unavailable"
    );
    assert!(over.join("model.bin").is_file());
}

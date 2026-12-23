"""CLI regressions for source evidence, graph relationships and Cargo ownership."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class ContextRelationships(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.binary = os.environ.get(
            "LEIO_CODE_BIN", str(Path.home() / ".cargo/bin/leio-code")
        )

    def write(self, name, source):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source)

    def run_cli(self, *args, ablation="full"):
        out = subprocess.check_output(
            [self.binary, "--repo", str(self.root), "--json", *args],
            env=dict(os.environ, LEIO_REUSE_INDEX="1", LEIO_DISABLE_EVENTS="1",
                     LEIO_CONTEXT_ABLATION=ablation),
        )
        return json.loads(out)

    def test_symbol_ablation_excludes_paths_and_env_evidence(self):
        self.write("TokenBroker.rs", "fn idle() {}")
        self.write("live.py", "class TokenBroker:\n    pass\n")
        self.write("settings.js", "const url = process.env.TOKEN_BROKER;")
        self.run_cli("index")

        def paths(mode):
            record = self.run_cli("context", "TOKEN_BROKER", ablation=mode)
            return [r["path"] for r in record["entities"][0]["files_to_read"]]

        self.assertEqual(paths("ast_symbol_only"), ["live.py"])
        self.assertEqual(paths("path_only"), ["TokenBroker.rs"])
        self.assertCountEqual(paths("full"), ["TokenBroker.rs", "live.py", "settings.js"])

    def test_existing_grammars_parse_jsx_and_module_extensions(self):
        fixtures = {
            "ui.jsx": ("LoginCard", "export function LoginCard() {return <section/>;}"),
            "hook.cjs": ("LoadEntry", "function LoadEntry() {}\nmodule.exports = LoadEntry;"),
            "net.mts": ("OpenStream", "export function OpenStream(): number {return 0;}"),
            "types.cts": ("PacketHeader", "export interface PacketHeader {length: number}"),
        }
        for path, (_, source) in fixtures.items():
            self.write(path, source)
        self.run_cli("index")
        for path, (name, _) in fixtures.items():
            with self.subTest(path=path):
                data = self.run_cli("context", name, ablation="ast_symbol_only")
                self.assertEqual(data["entities"][0]["files_to_read"][0]["path"], path)

    def query(self, text):
        return self.run_cli("context", text, "--limit", "2")["entities"][0][
            "files_to_read"
        ]

    def test_non_utf8_fixture_keeps_its_path_without_blocking_other_files(self):
        self.write("src/dispatch.py", "def send_packet():\n    pass\n")
        fixture = self.root / "fixture_dispatch.py"
        raw = b"# coding: latin-1\n# caf\xe9\ndef retry_budget():\n    pass\n"
        fixture.write_bytes(raw)
        result = subprocess.run(
            [self.binary, "--repo", str(self.root), "--json", "index"],
            capture_output=True, text=True, env=dict(os.environ, LEIO_DISABLE_EVENTS="1"),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("non-UTF-8", result.stderr)
        self.assertIn(fixture.name, result.stderr)
        self.assertNotIn("retry_budget", result.stderr)
        self.assertEqual(self.query("send_packet()")[0]["path"], "src/dispatch.py")
        self.assertEqual(self.query("inspect `fixture_dispatch.py`")[0]["path"], fixture.name)
        rows = self.query("dispatch retry budget")
        row = next(r for r in rows if r["path"] == fixture.name)
        self.assertFalse(any("source prefix" in r for r in row["reasons"]))
        self.assertEqual(fixture.read_bytes(), raw)

    def test_body_terms_break_a_tie_without_overriding_exact_references(self):
        # The indexed path and symbol tokens tie. Only a body literal names
        # both concepts, while a repeated single term is insufficient.
        for folder, body in [
            ("a", "retry " * 40),
            ("b", "readRetryBudget"),
            ("c", " " * 65536 + "retry_budget"),
        ]:
            path = f"{folder}/dispatch.rs"
            self.write(path, f'fn marker() {{ consume("{body}"); }}\n')
            os.utime(self.root / path, (1_700_000_000, 1_700_000_000))
        self.run_cli("index")
        rows = self.query("dispatch retry budget")
        self.assertEqual([row["path"] for row in rows], ["b/dispatch.rs", "a/dispatch.rs"])
        self.assertTrue(any("source prefix" in reason for reason in rows[0]["reasons"]))
        self.assertNotIn("readRetryBudget", json.dumps(rows))
        self.assertEqual(self.query("retry budget in `a/dispatch.rs`")[0]["path"], "a/dispatch.rs")

    def test_acronym_and_word_in_one_identifier_are_separate_source_terms(self):
        for folder, body in [("a", "httpserver"), ("b", "HTTPServer")]:
            path = f"{folder}/dispatch.rs"
            self.write(path, f"fn marker() {{}} // {body}\n")
            os.utime(self.root / path, (1_700_000_000, 1_700_000_000))
        self.run_cli("index")
        rows = self.query("dispatch http server")
        self.assertEqual(rows[0]["path"], "b/dispatch.rs")
        self.assertTrue(any("2/3 exact task terms" in reason for reason in rows[0]["reasons"]))
        self.assertFalse(any("source prefix" in reason for reason in rows[1]["reasons"]))

    def test_source_terms_disambiguate_calls_without_displacing_definitions(self):
        for folder, body in [("a", "stream"), ("b", "chunked body timeout")]:
            path = f"{folder}/reader.rs"
            self.write(path, f"fn parse() {{}} // {body}\n")
            os.utime(self.root / path, (1_700_000_000, 1_700_000_000))
        self.write("chunked_body.rs", "fn timeout() {} // chunked body timeout\n")
        self.run_cli("index")
        for call in ("parse()", "`parse()`"):
            rows = self.query(f"fix {call} timeout on chunked body")
            self.assertEqual([r["path"] for r in rows], ["b/reader.rs", "a/reader.rs"])
            self.assertTrue(all("exact symbol definition in task" in r["reasons"] for r in rows))
        rows = self.query("fix parse() timeout on chunked body in `a/reader.rs`")
        self.assertEqual(rows[0]["path"], "a/reader.rs")

    def test_context_ignores_stale_or_unreadable_graph_without_rebuilding_it(self):
        self.write("src/codec.rs", "fn encode() {}\n")
        self.run_cli("index")
        self.run_cli("export", "code-graph")
        graph = self.root / ".leio-code/exports/code-graph-v1/query-cache.json"
        raw = graph.read_bytes()

        def loaded():
            bundle = self.run_cli("context", "encode")["entities"][0]
            self.assertEqual(bundle["files_to_read"][0]["path"], "src/codec.rs")
            return bundle["retrieval_signals"]["graph_cache_loaded"]

        self.assertTrue(loaded())
        manifest = graph.with_name("manifest.json")
        saved = manifest.read_bytes()
        manifest.unlink()
        self.assertFalse(loaded())
        for broken in (b"{", b"\xff"):
            manifest.write_bytes(broken)
            self.assertFalse(loaded())
            self.assertEqual(manifest.read_bytes(), broken)
        manifest.write_bytes(saved)
        for broken in (b"{", json.dumps({**json.loads(raw), "query_cache_version": 0}).encode()):
            graph.write_bytes(broken)
            self.assertFalse(loaded())
            self.assertEqual(graph.read_bytes(), broken)
        graph.write_bytes(raw)
        self.write("src/codec.rs", "fn encode() {}\nfn decode() {}\n")
        self.run_cli("index")
        self.assertFalse(loaded())
        self.assertEqual(graph.read_bytes(), raw)

    def test_lowercase_call_references_take_precedence_over_descriptive_matches(self):
        self.write("src/core.py", "def decode(): pass\n")
        self.write("src/decode_packet.py", "def decode_packet(): pass\n")
        self.run_cli("index")
        for call in ("decode()", "`decode()`"):
            row = self.query(f"decode packet errors in {call}")[0]
            self.assertEqual(row["path"], "src/core.py")
            self.assertIn("exact symbol definition in task", row["reasons"])
        self.assertNotIn("exact symbol definition in task",
                         self.query("decode packet errors")[0]["reasons"])

    def test_unindexed_identifier_can_locate_a_parameter_in_a_long_request(self):
        self.write("src/packet.py", "def packet(): return 'read_packet_again'\n")
        self.write("src/stream.py", "def stream(): return 'READ_PACKET'\n")
        self.write("src/worker.py", "#" + " " * 70000 + "\ndef stream(read_packet): pass\n")
        self.write("src/other.py", "#" + " " * 131072 + "\ndef stream(read_packet): pass\n")
        self.run_cli("index")
        long_query = "read_packet stream " + " ".join(f"term{i}" for i in range(40))
        first = self.query(long_query)[0]
        self.assertEqual(first["path"], "src/worker.py")
        self.assertIn("exact task identifier in source prefix", first["reasons"])
        self.assertEqual(self.query("`src/packet.py` " + long_query)[0]["path"], "src/packet.py")

    def test_benchmark_and_coverage_tasks_use_distinct_routes(self):
        self.write("tests/test_stream.py", "def test_parse_stream(): pass\n")
        self.write("benches/test_stream.py", "def test_parse_stream(): pass\n")
        self.write("src/stream.py", "def parse_stream(): pass\n")
        self.run_cli("index")
        # The compact bundle keeps only the two highest-priority reasons.
        def full_rows(task):
            return self.run_cli("context", "--full", task)["entities"][0]["files_to_read"]

        rows = full_rows("benchmark parse stream")
        self.assertEqual(rows[0]["path"], "benches/test_stream.py")
        self.assertIn("intent-conditioned path boost (benchmarks)", rows[0]["reasons"])
        rows = full_rows("increase code coverage of stream")
        self.assertTrue(any(row["path"] == "tests/test_stream.py" and
                            any("intent_route_tests_specs" in r for r in row["reasons"])
                            for row in rows))

    def test_cross_package_consumer(self):
        for package in ("core", "client", "unrelated"):
            self.write(package + "/package.json", json.dumps({"name": package}))
        self.write("core/logic.ts", "export function parseSignal() { return 1; }\n")
        self.write(
            "client/receiver.ts",
            "import { parseSignal } from '../core/logic';\nexport function receive() { return parseSignal(); }\n",
        )
        self.write("unrelated/receiver.ts", "export function receive() { return 1; }\n")
        self.run_cli("index")
        self.run_cli("export", "code-graph")
        rows = self.query("Update receiver behavior for `core/logic.ts`.")
        self.assertEqual(
            [r["path"] for r in rows], ["core/logic.ts", "client/receiver.ts"]
        )
        self.assertTrue(
            any(
                "resolved import" in s or "indexed caller" in s
                for s in rows[1]["reasons"]
            ),
            rows,
        )

    def test_cargo_binary_integration(self):
        for pkg in ("toolbox", "another"):
            self.write(
                pkg + "/Cargo.toml",
                f'[package]\nname = "{pkg}"\nversion = "0.1.0"\nedition = "2021"\n',
            )
        self.write("toolbox/src/bin/relay.rs", "fn main() {}\n")
        for pkg in ("toolbox", "another"):
            self.write(
                pkg + "/tests/smoke.rs",
                '#[test]\nfn invoke() { let _cmd = env!("CARGO_BIN_EXE_relay"); }\n',
            )
        self.run_cli("index")
        rows = self.query("Verify tests after editing `toolbox/src/bin/relay.rs`.")
        self.assertEqual(
            [r["path"] for r in rows],
            ["toolbox/src/bin/relay.rs", "toolbox/tests/smoke.rs"],
        )
        self.assertTrue(any("Cargo binary" in s for s in rows[1]["reasons"]), rows)

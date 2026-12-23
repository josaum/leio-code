import importlib.util
import json
from pathlib import Path
import stat
import tempfile
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location('evaluate', Path(__file__).resolve().parents[1] / 'scripts/evaluate_retrieval.py')
evaluate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(evaluate)


class RetrievalMetricsTests(unittest.TestCase):
    def test_recall_counts_distinct_labels_without_compressing_rank(self):
        row = evaluate.metrics(["a", "a", "b"], ["a", "a", "b"], (1, 2, 3))
        self.assertTrue(row["hit_at_1"])
        self.assertEqual(row["recall_at_1"], .5)
        self.assertEqual(row["recall_at_2"], .5)
        self.assertEqual(row["recall_at_3"], 1)
        self.assertFalse(row["complete_at_2"])
        self.assertTrue(row["complete_at_3"])
        self.assertEqual(evaluate.metrics([], ["missing"])["recall_at_3"], 0)
        with self.assertRaisesRegex(ValueError, "relevant path"):
            evaluate.metrics([], [])

    def test_rank_uses_first_relevant_and_counts_misses_as_zero(self):
        self.assertEqual(evaluate.metrics(['noise','right','also'], ['right','also'])['reciprocal_rank'], .5)
        self.assertEqual(evaluate.metrics(['noise'], ['right'])['reciprocal_rank'], 0)
        self.assertFalse(evaluate.metrics([], ['right'])['hit_at_3'])
        self.assertTrue(evaluate.metrics(['right'], ['right'])['hit_at_1'])


class StrictContextTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.repo = self.root / 'repo'
        self.repo.mkdir()

    def fake_binary(self, stdout, *, stderr='', exit_code=0, delay=0, output_after_delay=False):
        """A stand-in for leio-code. With ``output_after_delay`` nothing is written
        before ``delay`` elapses, so a shorter timeout observes no output at all."""
        binary = self.root / 'fake-leio-code'
        sleep = f'time.sleep({delay!r})\n'
        write = (
            f'sys.stdout.write({stdout!r})\n'
            'sys.stdout.flush()\n'
            f'sys.stderr.write({stderr!r})\n'
            'sys.stderr.flush()\n'
        )
        body = sleep + write if output_after_delay else write + sleep
        binary.write_text(
            '#!/usr/bin/env python3\n'
            'import sys, time\n'
            + body
            + f'raise SystemExit({exit_code})\n'
        )
        binary.chmod(binary.stat().st_mode | stat.S_IXUSR)
        return binary

    def test_nonzero_context_exit_reports_bounded_stdout_and_stderr(self):
        binary = self.fake_binary('x' * 1500, stderr='backend exploded', exit_code=7)
        with self.assertRaises(RuntimeError) as raised:
            evaluate.run_context(binary, self.repo, 'task')
        message = str(raised.exception)
        self.assertIn('exited 7', message)
        self.assertIn("stdout='", message)
        self.assertIn('backend exploded', message)
        self.assertIn('…', message)
        self.assertLess(len(message), 2400)

    def test_context_timeout_reports_partial_diagnostics(self):
        binary = self.fake_binary('partial stdout', stderr='partial stderr', delay=2)
        with self.assertRaisesRegex(RuntimeError, 'timed out'):
            evaluate.run_context(binary, self.repo, 'task', timeout=0.05)
        # Python's TimeoutExpired carries None output when nothing was written
        # before the deadline; the runner must then emit the empty diagnostic
        # rather than crash. The binary writes only after the timeout has
        # passed, so this does not race interpreter start-up.
        slow = self.fake_binary('partial stdout', stderr='partial stderr', delay=1, output_after_delay=True)
        with self.assertRaisesRegex(RuntimeError, "stdout=''"):
            evaluate.run_context(slow, self.repo, 'task', timeout=0.02)

    def test_invalid_context_json_reports_stdout_and_stderr(self):
        binary = self.fake_binary('not-json', stderr='decoder context')
        with self.assertRaisesRegex(
            RuntimeError,
            'invalid JSON.*not-json.*decoder context',
        ):
            evaluate.run_context(binary, self.repo, 'task')

    def test_context_requires_first_bundle_files_to_read(self):
        for payload in [
            {'entities': []},
            {'entities': {'unexpected': True}},
            {'entities': [{}]},
            {'entities': [{'files_to_read': None}]},
        ]:
            binary = self.fake_binary(json.dumps(payload))
            with self.assertRaisesRegex(RuntimeError, r'entities\[0\].*files_to_read'):
                evaluate.run_context(binary, self.repo, 'task')

    def test_context_rejects_malformed_file_rows(self):
        for rows in [[None], [{}], [{'path': 3}], [{'path': ''}], [{'path': 'x'}] * 6]:
            payload = {'entities': [{'files_to_read': rows}], 'meta': {}}
            binary = self.fake_binary(json.dumps(payload))
            with self.assertRaisesRegex(RuntimeError, 'malformed.*files_to_read'):
                evaluate.run_context(binary, self.repo, 'task')

    def test_context_returns_paths_and_semantic_source(self):
        payload = {
            'entities': [{'files_to_read': [{'path': 'src/right.rs'}]}],
            'meta': {'semantic_source': 'on_demand'},
        }
        binary = self.fake_binary(json.dumps(payload))
        self.assertEqual(
            evaluate.run_context(binary, self.repo, 'task'),
            (['src/right.rs'], 'on_demand'),
        )

    def test_codec_requires_an_explicit_matching_receipt(self):
        for receipt in (None, {"requested": "b1", "files_with_bonus": 1},
                        {"requested": "b3", "files_with_bonus": 25},
                        {"requested": "b3", "files_with_bonus": True}):
            payload = {"entities": [{"files_to_read": [], "selection_policy": {"codec": receipt}}]}
            binary = self.fake_binary(json.dumps(payload))
            with self.assertRaisesRegex(RuntimeError, "requested codec"):
                evaluate.run_context(binary, self.repo, "task", codec="b3")
        expected = {"requested": "b3", "files_with_bonus": 0}
        payload["entities"][0]["selection_policy"]["codec"] = expected
        binary = self.fake_binary(json.dumps(payload))
        observed = {}
        evaluate.run_context(binary, self.repo, "task", codec="b3", codec_stats=observed)
        self.assertEqual(observed, expected)

    def test_default_encoder_requires_a_valid_bound_model_and_tracks_state(self):
        model = dict(version=1, seed=42, student="b3", width=64,
                     model_id="a" * 64, fingerprint="b" * 64)
        receipt = dict(requested="lejepa", files_with_bonus=1, cache="reused",
                       mode="fusion", status="applied", model=model)
        for update in [dict(status="unavailable"), dict(status="bypassed"),
                       dict(status="no_selective_terms"), dict(cache="unsaved"),
                       dict(model=None), dict(model=dict(model, model_id="legacy")),
                       dict(model=dict(model, fingerprint="x" * 64)),
                       dict(model=dict(model, seed=True))]:
            self.assertFalse(evaluate._valid_receipt(dict(receipt, **update), "lejepa", 5, "full"))
        payload = dict(entities=[dict(files_to_read=[dict(path="main.rs")],
                                      selection_policy=dict(codec=receipt))])
        binary = self.fake_binary(json.dumps(payload))
        observed = {}
        with mock.patch.dict(evaluate.os.environ, {"LEIO_CONTEXT_CODEC": "off"}):
            evaluate.run_context(binary, self.repo, "task", codec="default", codec_stats=observed)
        self.assertEqual(observed, receipt)
        index = self.root / "scratch" / "index.json"
        model_file = index.parent / "exports/code-encoder-v1/model.bin"
        model_file.parent.mkdir(parents=True)
        model_file.write_bytes(b"weights")
        self.assertEqual(evaluate.snapshot(self.repo, index)["encoder"], evaluate.digest(model_file))

    def test_report_adds_per_task_semantic_source_and_aggregate_counts(self):
        relevant = self.repo / 'src' / 'right.rs'
        relevant.parent.mkdir()
        relevant.write_text('fn right() {}\n')
        payload = {
            'entities': [{'files_to_read': [{'path': 'src/right.rs'}]}],
            'meta': {'semantic_source': 'precomputed'},
        }
        binary = self.root / 'versioned-leio-code'
        binary.write_text(
            '#!/usr/bin/env python3\n'
            'import json, sys\n'
            'if "--version" in sys.argv:\n'
            '    print("leio-code test")\n'
            'else:\n'
            f'    print(json.dumps({payload!r}))\n'
        )
        binary.chmod(binary.stat().st_mode | stat.S_IXUSR)

        report = evaluate.evaluate(binary, self.repo, [{
            'task': 'private task',
            'relevant_paths': ['src/right.rs'],
        }])

        self.assertEqual(report['results'][0]['semantic_source'], 'precomputed')
        self.assertEqual(report['semantic_source_counts'], {'precomputed': 1})

    def test_paired_replay_alternates_order_and_weights_each_task_once(self):
        for name in ("a", "b", "c", "old", "new"):
            (self.repo / name).touch()
        tasks = [
            {"task": "two", "relevant_paths": ["a", "b"]},
            {"task": "one", "relevant_paths": ["c"]},
        ]
        calls = []

        def run(binary, repo, task, *, limit, codec):
            self.assertEqual(limit, 2)
            self.assertEqual(codec, "off")
            calls.append((binary.name, task))
            return (["a"] if binary.name == "new" else []), "none"

        times = [v * 1_000_000 for v in (0, 10, 10, 11, 11, 13, 13, 23,
                                          23, 26, 26, 36, 36, 46, 46, 50)]
        with (
            mock.patch.object(evaluate, "run_context", side_effect=run),
            mock.patch.object(evaluate.time, "perf_counter_ns", side_effect=times),
            mock.patch.object(evaluate.subprocess, "check_output", return_value="test"),
        ):
            report = evaluate.evaluate(self.repo / "new", self.repo, tasks,
                                       baseline=self.repo / "old", limit=2, repeats=2)
        self.assertEqual([name for name, _ in calls], ["old", "new",  # warm-up
                                                       "old", "new", "new", "old",
                                                       "new", "old", "old", "new"])
        result = report["candidate"]
        self.assertEqual(result["latency_ms"], {"samples": 4, "p50": 2.5, "p95": 4})
        self.assertEqual(result["results"][0]["elapsed_ms"], [1, 2])
        self.assertEqual(result["task_count"], 2)
        self.assertEqual(result["recall_at_2"], .25)
        self.assertEqual(result["micro_recall"], 1 / 3)
        self.assertEqual(result["hit_at_2"], .5)
        self.assertEqual(result["complete_at_2"], 0)
        self.assertNotIn("hit_at_3", result)
        self.assertEqual(report["baseline"]["micro_recall"], 0)
        self.assertEqual(report["comparison"], {
            "metric": "recall_at_2", "mean_delta": .25,
            "improved": 1, "unchanged": 1, "regressed": 0,
        })

    def test_replay_rejects_invalid_inputs_and_drift(self):
        binary = self.repo / "binary"
        binary.touch()
        tasks = [{"task": "query", "relevant_paths": ["binary"]}]
        for options in ({"limit": 0}, {"limit": 41}, {"repeats": 0}):
            with self.assertRaises(ValueError):
                evaluate.evaluate(binary, self.repo, tasks, **options)
        with self.assertRaises(ValueError):
            evaluate.evaluate(binary, self.repo, [])
        with self.assertRaisesRegex(ValueError, "baseline ablation"):
            evaluate.evaluate(binary, self.repo, tasks, baseline_ablation="no_olaya")
        with self.assertRaisesRegex(ValueError, "nonempty query"):
            evaluate.evaluate(binary, self.repo, [None])
        escape = self.repo / "escape"
        escape.symlink_to(Path(__file__).resolve())
        with self.assertRaisesRegex(ValueError, "Missing labeled file"):
            evaluate.evaluate(binary, self.repo, [{"task": "query", "relevant_paths": ["escape"]}])
        with self.assertRaisesRegex(ValueError, "relevant path"):
            evaluate.evaluate(binary, self.repo, [{"task": "query", "relevant_paths": []}])
        miss = ([], "none")
        with mock.patch.object(evaluate, "run_context", side_effect=[miss, miss, (["a"], "none")]):
            with self.assertRaisesRegex(RuntimeError, "retrieval changed"):
                evaluate.evaluate(binary, self.repo, tasks, repeats=2)
        with (
            mock.patch.object(evaluate, "run_context", return_value=miss),
            mock.patch.object(evaluate, "snapshot", side_effect=[{}, {"index": "new"}]),
        ):
            with self.assertRaisesRegex(RuntimeError, "artifacts changed"):
                evaluate.evaluate(binary, self.repo, tasks)

    def test_same_binary_ablation_is_isolated_per_arm(self):
        binary = self.repo / "binary"
        binary.touch()
        tasks = [{"task": "query", "relevant_paths": ["binary"]}]
        with (
            mock.patch.object(evaluate, "run_context", return_value=([], "none")) as run,
            mock.patch.object(evaluate.subprocess, "check_output", return_value="test"),
        ):
            report = evaluate.evaluate(binary, self.repo, tasks, baseline=binary,
                                       baseline_ablation="no_olaya")
        self.assertEqual([call.kwargs["ablation"] for call in run.call_args_list],
                         ["no_olaya", "full", "no_olaya", "full"])
        self.assertEqual(report["candidate"]["ablation"], "full")
        self.assertEqual(report["baseline"]["ablation"], "no_olaya")

    def test_codec_is_selected_per_arm_and_validated_before_warming(self):
        binary = self.repo / "binary"
        binary.touch()
        tasks = [{"task": "query", "relevant_paths": ["binary"]}]
        for options in (dict(codec="typo"), dict(baseline_codec="b1")):
            with self.assertRaisesRegex(ValueError, "codec"):
                evaluate.evaluate(binary, self.repo, tasks, **options)
        with (
            mock.patch.object(evaluate, "run_context", return_value=([], "none")) as run,
            mock.patch.object(evaluate.subprocess, "check_output", return_value="test"),
        ):
            report = evaluate.evaluate(binary, self.repo, tasks, baseline=binary,
                                       codec="b3", baseline_codec="b1")
        self.assertEqual([call.kwargs["codec"] for call in run.call_args_list],
                         ["b1", "b3", "b1", "b3"])
        self.assertEqual(report["candidate"]["codec"], "b3")
        self.assertEqual(report["baseline"]["codec"], "b1")

    def test_distinct_index_state_per_arm_and_drift_detection(self):
        binary = self.repo / "binary"
        binary.touch()
        tasks = [{"task": "query", "relevant_paths": ["binary"]}]
        old_index = self.root / "old" / "index.json"
        old_index.parent.mkdir()
        old_index.write_bytes(b"original files")
        options = dict(baseline=binary, baseline_index_path=old_index)
        with self.assertRaisesRegex(ValueError, "requires a baseline"):
            evaluate.evaluate(binary, self.repo, tasks, baseline_index_path=old_index)
        with mock.patch.dict(evaluate.os.environ, {"LEIO_INDEX_PATH": str(self.root / "old" / "new.json")}):
            with self.assertRaisesRegex(ValueError, "separate directory"):
                evaluate.evaluate(binary, self.repo, tasks, **options)
        with (
            mock.patch.object(evaluate, "run_context", return_value=([], "none")) as run,
            mock.patch.object(evaluate.subprocess, "check_output", return_value="test"),
        ):
            pair = evaluate.evaluate(binary, self.repo, tasks, **options)
            self.assertEqual([call.kwargs.get("index_path") for call in run.call_args_list],
                             [old_index.resolve(), None] * 2)
            self.assertEqual(pair["baseline_artifacts_sha256"]["index"], evaluate.digest(old_index))
        with (
            mock.patch.object(evaluate, "run_context", return_value=([], "none")),
            mock.patch.object(evaluate, "snapshot", side_effect=[{}, {"index": "old"}, {}, {}]),
        ):
            with self.assertRaisesRegex(RuntimeError, "Baseline retrieval artifacts changed"):
                evaluate.evaluate(binary, self.repo, tasks, **options)


if __name__ == '__main__':
    unittest.main()

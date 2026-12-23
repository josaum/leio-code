"""Counterbalancing, denominators and model identity in the encoder replay."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from scripts import benchmark_encoder as bench


class EncoderBenchmark(unittest.TestCase):
    def test_each_arm_occupies_every_position_and_runs_in_the_reverse_order(self):
        arms = ["baseline", "candidate", "lexical", "lejepa"]
        for i in range(len(arms)):
            self.assertEqual(bench.order(arms, i, 0), bench.order(arms, i, 1)[::-1])
            self.assertEqual(bench.order(arms, i, 2), bench.order(arms, i, 3)[::-1])
        for pos in range(len(arms)):
            self.assertCountEqual([bench.order(arms, i, 0)[pos] for i in range(len(arms))], arms)

    def test_macro_recall_keeps_every_task_and_deduplicates_labels(self):
        rows = [dict(labels=["a", "a"], arm=dict(paths=["a"], ms=[1, 3])),
                dict(labels=["b", "c", "d"], arm=dict(paths=["x", "d"], ms=[2, 7]))]
        out = bench.summarize(rows, "arm", 5)
        self.assertEqual(out["queries"], 2)
        self.assertEqual(out["labels"], 4)
        self.assertEqual(out["found"], 2)
        self.assertAlmostEqual(out["recall_at_k"], 2 / 3)
        self.assertEqual(out["mrr_at_k"], .75)
        self.assertEqual(out["complete_at_k"], 1)
        self.assertEqual(out["p50_ms"], 2.5)
        self.assertEqual(out["p95_ms"], 7)

    def test_first_timed_request_cannot_fit_or_switch_models(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp).resolve()
            repo = work / "tree"
            repo.mkdir()
            (repo / "a.py").touch()
            tasks = [{"task": "alpha", "relevant_paths": ["a.py"]}]
            binary = work / "leio-code"
            binary.touch()

            def fake_run(*args, codec, codec_stats, **kwargs):
                if codec != "off":
                    codec_stats.update(status="applied", files_with_bonus=1, mode="fusion",
                                       model=dict(model_id=observed), cache=cache)
                return ["a.py"], "none"

            for cache, observed in [("trained", "expected"), ("reused", "other")]:
                with (
                    patch.object(bench, "prepare", return_value=({"model_id": "expected"}, {"a.py"})),
                    patch.object(bench.ev, "run_context", side_effect=fake_run),
                    self.assertRaisesRegex(ValueError, "fitted or switched"),
                ):
                    bench.measure(repo, tasks, work / "state", binary)

    def test_do_not_allow_state_or_labels_to_escape_their_roots(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp).resolve()
            repo = work / "tree"
            repo.mkdir()
            binary = work / "binary"
            binary.touch()
            tasks = [{"task": "target", "relevant_paths": ["../binary"]}]
            with self.assertRaisesRegex(ValueError, "label outside"):
                bench.measure(repo, tasks, work / "state", binary)
            with self.assertRaisesRegex(ValueError, "outside the source"):
                bench.measure(repo, tasks, repo / "state", binary)


if __name__ == "__main__":
    unittest.main()

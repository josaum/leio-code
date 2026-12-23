from pathlib import Path
import subprocess
import tempfile
import unittest

from scripts.retrieval_history import history_tasks


class HistoryTasksTests(unittest.TestCase):
    def test_labels_are_existing_modified_sources_across_an_ordered_range(self):
        with tempfile.TemporaryDirectory() as temp:
            repo = Path(temp)

            def git(*args):
                return subprocess.check_output([
                    "git", "-C", temp, "-c", "user.name=Test",
                    "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false",
                    *args,
                ], text=True).strip()

            def commit(message, files):
                for name in files:
                    (repo / name).write_text(message, encoding="utf-8")
                git("add", ".")
                git("commit", "-q", "-m", message)
                return git("rev-parse", "HEAD")

            git("init", "-q")
            original = ["one file.py", "b.rs", "c.js", "d.ts", "e.jsx"]
            base = commit("original", [*original, "notes.md", "types.cts", "entry.cjs"])
            first = "Handle quoted file names in an existing module"
            a = commit(first, ["one file.py", "added.py", "notes.md"])
            commit("Short", ["b.rs"])
            commit("Change more than four sources at the same time", original)
            commit("Only edit the newly added module", ["added.py"])
            second = "Keep only files that existed before the observation period"
            b = commit(second, ["b.rs", "added.py", "types.cts"])
            c = commit("Include a standalone CommonJS change", ["entry.cjs"])
            commit("Apply the source cap to the expanded label set", [*original[:4], "types.cts"])
            head = commit("Unrelated changes beyond the tip", ["c.js"])
            actual = history_tasks(repo, base, b)
            self.assertEqual(actual, {
                "base": base, "tip": b,
                "tasks": [
                    {"id": a, "task": first, "relevant_paths": ["one file.py"]},
                    {"id": b, "task": second, "relevant_paths": ["b.rs"]},
                ],
            })
            self.assertEqual(git("rev-parse", "HEAD"), head)
            self.assertEqual(git("status", "--porcelain"), "")
            self.assertEqual(history_tasks(repo, b, b)["tasks"], [])
            expanded = history_tasks(repo, base, "HEAD~1", extra_suffixes=[".cjs", ".cts"])["tasks"]
            self.assertEqual([r["id"] for r in expanded], [a, b, c])
            self.assertEqual(expanded[1]["relevant_paths"], ["b.rs", "types.cts"])
            self.assertEqual(expanded[2]["relevant_paths"], ["entry.cjs"])
            self.assertEqual(history_tasks(repo, base, b), actual)
            with self.assertRaises(ValueError):
                history_tasks(repo, base, b, extra_suffixes=["cts"])
            with self.assertRaises(subprocess.CalledProcessError):
                history_tasks(repo, head, base)

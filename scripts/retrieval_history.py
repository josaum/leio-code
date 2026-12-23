#!/usr/bin/env python3
"""Build retrieval labels from later commits without changing the source checkout."""

import argparse
import json
from pathlib import Path
import subprocess


# Keep the historical cohort reproducible as parser support grows.
SOURCE_SUFFIXES = frozenset({".rs", ".py", ".js", ".jsx", ".ts", ".tsx"})


def history_tasks(repo, base, tip, *, extra_suffixes=()):
    suffixes = SOURCE_SUFFIXES.union(extra_suffixes)
    for suffix in suffixes:
        if not suffix.startswith(".") or Path("file" + suffix).suffix != suffix:
            raise ValueError(f"Expected one file extension such as .cjs, got {suffix!r}")

    def git(*args):
        return subprocess.check_output(["git", "-C", str(repo), *args]).decode("utf-8")

    def resolve(ref):
        return git("rev-parse", "--verify", "--end-of-options", f"{ref}^{{commit}}").strip()

    base, tip = resolve(base), resolve(tip)
    git("merge-base", "--is-ancestor", base, tip)
    present = set(git("ls-tree", "-r", "--name-only", "-z", base).split("\0"))
    # Git terminates each filename with NUL. An extra NUL before each header
    # separates commits without confusing paths containing spaces or newlines.
    log = git(
        "log", "--ancestry-path", "--no-merges", "--reverse", "--format=%x00%H %s",
        "--name-only", "-z", "--diff-filter=M", f"{base}..{tip}",
    )
    tasks = []
    for entry in log.removeprefix("\0").split("\0\0"):
        header, _, paths = entry.partition("\0\n")
        commit, _, subject = header.partition(" ")
        if len(subject) < 25:
            continue
        changes = [p for p in paths.split("\0") if Path(p).suffix in suffixes]
        labels = [p for p in changes if p in present]
        if labels and len(changes) <= 4:
            tasks.append({"id": commit, "task": subject, "relevant_paths": labels})
    return {"base": base, "tip": tip, "tasks": tasks}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, required=True)
    parser.add_argument("--base", required=True, help="Revision to index and query")
    parser.add_argument("--tip", default="HEAD", help="Last revision used for labels")
    parser.add_argument("--extra-suffix", action="append", default=[], metavar=".EXT",
                        help="Include another source extension in labels and the four-file cap (repeatable)")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        fixture = history_tasks(args.repo, args.base, args.tip, extra_suffixes=args.extra_suffix)
    except ValueError as err:
        parser.error(str(err))
    args.output.write_text(json.dumps(fixture, indent=2) + "\n", encoding="utf-8")
    print(f"{len(fixture['tasks'])} tasks for base {fixture['base']} through {fixture['tip']}")

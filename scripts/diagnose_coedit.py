#!/usr/bin/env python3
"""Compare frozen retrieval arms and attribute every labeled partner to a retrieval stage."""

import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import subprocess


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def diagnose(repo, fixture, baseline, candidate, limit):
    env = dict(os.environ, LEIO_REUSE_INDEX="1", LEIO_DISABLE_EVENTS="1")
    artifacts = [repo / ".leio-code" / name for name in ("index.json", "playbook.json")]
    artifacts = [path for path in artifacts if path.exists()]
    frozen = {path.name: digest(path) for path in artifacts}
    indexed = {f["path"] for f in json.loads(artifacts[0].read_text())["files"]}
    inputs = json.loads(fixture.read_text())
    rows = []
    counts = Counter()
    baseline_hits = 0

    for task in inputs["tasks"]:
        paths_by_arm = {}
        for arm, binary in (("baseline", baseline), ("candidate", candidate)):
            data = subprocess.check_output(
                [
                    binary,
                    "--repo",
                    repo,
                    "--json",
                    "context",
                    task["task"],
                    "--limit",
                    str(limit),
                ],
                env={**env, "LEIO_CONTEXT_TRACE": str(int(arm == "candidate"))},
                timeout=120,
            )
            bundle = json.loads(data)["entities"][0]
            paths_by_arm[arm] = [f["path"] for f in bundle["files_to_read"]]
        trace = {row["path"]: row for row in bundle["candidate_trace"]}
        ranked = sorted(trace, key=lambda path: trace[path]["rank_before_cutoff"])
        if ranked[:limit] != paths_by_arm["candidate"]:
            raise ValueError("Pre-cutoff trace disagrees with the user-visible ranking")
        partners = []
        for path in task["relevant_paths"]:
            rank = trace.get(path, {}).get("rank_before_cutoff")
            if path in paths_by_arm["candidate"]:
                status = "retrieved"
            elif rank is not None:
                status = "ranked_below_cutoff"
            elif path in indexed:
                status = "indexed_not_proposed"
            else:
                status = "outside_index_not_proposed"
            baseline_hits += path in paths_by_arm["baseline"]
            counts[status] += 1
            partners.append(
                {
                    "path": path,
                    "indexed": path in indexed,
                    "status": status,
                    "trace": trace.get(path),
                }
            )
        rows.append({**task, **paths_by_arm, "partners": partners})
    if frozen != {path.name: digest(path) for path in artifacts}:
        raise RuntimeError("Index or playbook changed during replay")
    return {
        "repo": str(repo),
        "limit": limit,
        "fixture_sha256": digest(fixture),
        "frozen_artifacts": frozen,
        "binary_sha256": {"baseline": digest(baseline), "candidate": digest(candidate)},
        "baseline_hits": baseline_hits,
        "counts": dict(counts),
        "tasks": rows,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("repo", "fixture", "baseline", "candidate", "output"):
        parser.add_argument("--" + key, required=True, type=Path)
    parser.add_argument("--limit", type=int, choices=range(1, 41), default=6)
    args = parser.parse_args()
    report = diagnose(
        args.repo.resolve(), args.fixture, args.baseline, args.candidate, args.limit
    )
    args.output.write_text(json.dumps(report, indent=2) + "\n")
    print(args.output.name, report["baseline_hits"], report["counts"], flush=True)

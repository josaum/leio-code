#!/usr/bin/env python3
"""Compare the default encoder, the matched lexical control, and encoder-off.

Use disposable state directories and an immutable source tree. The optional
pre-change executable gets its own index. No task or label enters fitting.
"""
import argparse
from collections import Counter
import hashlib
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

if __package__:
    from . import evaluate_retrieval as ev
else:
    import evaluate_retrieval as ev


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def timed_call(binary, repo, index, *command):
    env = dict(os.environ, LEIO_DISABLE_EVENTS="1", LEIO_INDEX_PATH=str(index))
    for key in ("LEIO_CONTEXT_CODEC", "LEIO_REUSE_INDEX", "LEIO_CONTEXT_ABLATION",
                "LEIO_CONTEXT_TRACE"):
        env.pop(key, None)
    start = time.perf_counter_ns()
    result = subprocess.run([binary, "--json", "--repo", repo, *command], env=env,
                            check=True, timeout=600, capture_output=True)
    ms = (time.perf_counter_ns() - start) / 1e6
    return json.loads(result.stdout), ms


def prepare(binary, repo, index, with_encoder):
    index.parent.mkdir(parents=True, exist_ok=False)
    out, cold = timed_call(binary, repo, index, "index")
    record = dict(cold_index_ms=cold)
    if with_encoder:
        receipt = out["entities"][0]["encoder"]
        require(receipt["status"] == "trained", f"cold fit missing {receipt}")
        meta, _ = timed_call(binary, repo, index, "encoder", "inspect")
        path = index.parent / "exports/code-encoder-v1/model.bin"
        require(path.resolve() == Path(meta["path"]).resolve(), "unexpected encoder location")
        payload = path.read_bytes()
        model_id = hashlib.sha256(payload[:-32]).hexdigest()
        require(model_id == receipt["model_id"] == meta["model_id"] == payload[-32:].hex(),
                "model digest mismatch")
        require(meta["model"]["seed"] == 42 and meta["model"]["student"] == "b3",
                "unexpected default student")
        again, warm = timed_call(binary, repo, index, "index")
        second = again["entities"][0]["encoder"]
        require(second["status"] == "reused" and second["model_id"] == model_id,
                "identical index failed to reuse its model")
        record.update(model=meta["model"], model_id=model_id, bytes=len(payload),
                      repeat_index_ms=warm)
    _, record["graph_ms"] = timed_call(binary, repo, index, "export", "code-graph")
    files = json.loads(index.read_bytes())["files"]
    by_path = {item["path"]: item for item in files}
    require(len(files) == len(by_path) > 0, "empty index or duplicate paths")
    record.update(files=len(files), declarations=sum(len(r["symbols"]) for r in files),
                  records_sha256=hashlib.sha256(json.dumps(by_path, sort_keys=True).encode()).hexdigest())
    return record, set(by_path)


def order(arms, i, repeat):
    shift = (i + repeat // 2) % len(arms)
    rotated = arms[shift:] + arms[:shift]
    return list(reversed(rotated)) if repeat % 2 else rotated


def summarize(rows, arm, limit):
    scores = [ev.metrics(r[arm]["paths"], r["labels"], (1, limit)) for r in rows]
    times = sorted(t for r in rows for t in r[arm]["ms"])
    return {
        "queries": len(scores),
        "labels": sum(len(set(r["labels"])) for r in rows),
        "found": sum(len(set(r["labels"]).intersection(r[arm]["paths"])) for r in rows),
        "hit_at_1": sum(m["hit_at_1"] for m in scores),
        "hit_at_k": sum(m[f"hit_at_{limit}"] for m in scores),
        "complete_at_k": sum(m[f"complete_at_{limit}"] for m in scores),
        "recall_at_k": statistics.mean(m[f"recall_at_{limit}"] for m in scores),
        "mrr_at_k": statistics.mean(m["reciprocal_rank"] for m in scores),
        "p50_ms": statistics.median(times),
        "p95_ms": times[math.ceil(.95 * len(times)) - 1],
        "status": dict(Counter(r[arm].get("status", "off") for r in rows)),
    }


def measure(repo, tasks, work, binary, baseline=None, *, limit=5, repeats=2, audit_seeds=()):
    require(1 <= limit <= 40 and 1 <= repeats <= 100 and tasks, "invalid evaluation size")
    require(not work.resolve().is_relative_to(repo.resolve()), "use state outside the source tree")
    for task in tasks:
        require(task["task"].strip() and task["relevant_paths"], "empty query or label set")
        for label in task["relevant_paths"]:
            path = repo / label
            require(not Path(label).is_absolute() and ".." not in Path(label).parts and path.is_file()
                    and path.resolve().is_relative_to(repo.resolve()), "label outside repository")
    exes = {"candidate": binary}
    arms = ["candidate", "lexical", "lejepa"]
    if baseline:
        exes["baseline"] = baseline
        arms.insert(0, "baseline")
    hashes = {k: ev.digest(v) for k, v in exes.items()}
    indexes = {k: work / k / "index.json" for k in exes}
    inventory = {}
    for key in (("baseline", "candidate") if baseline else ("candidate",)):
        info, included = prepare(exes[key], repo, indexes[key], key == "candidate")
        info["unindexed"] = sorted({label for t in tasks for label in t["relevant_paths"]
                                    if label not in included})
        inventory[key] = info
    model_id = inventory["candidate"]["model_id"]

    def call(arm, text):
        key = "baseline" if arm == "baseline" else "candidate"
        # Validate the actual product default without supplying a flag or
        # inheriting the caller's choice. Off also works on legacy builds.
        codec = {"lejepa": "default", "lexical": "lexical"}.get(arm, "off")
        receipt = {}
        start = time.perf_counter_ns()
        paths, semantic = ev.run_context(exes[key], repo, text, limit=limit, timeout=240,
                                         ablation="full", codec=codec, codec_stats=receipt,
                                         index_path=indexes[key])
        elapsed = (time.perf_counter_ns() - start) / 1e6
        require(len(paths) == len(set(paths)), "duplicate results")
        row = dict(paths=paths, semantic=semantic)
        if codec != "off":
            require(receipt["cache"] == "reused" and receipt["model"]["model_id"] == model_id,
                    "warm evaluation fitted or switched models")
            row.update(status=receipt["status"], mode=receipt["mode"],
                       bonused=receipt["files_with_bonus"])
        return row, elapsed

    def state():
        return {k: ev.snapshot(repo, ix) for k, ix in indexes.items()}

    for arm in arms:
        call(arm, tasks[0]["task"])
    frozen = state()
    require(all({"graph", "index"} <= set(v) for v in frozen.values()), "missing index or graph")
    require("encoder" in frozen["candidate"], "model missing from snapshot")
    rows = []
    read_cost = {}
    for i, query in enumerate(tasks):
        row = dict(id=query.get("id", i), labels=query["relevant_paths"],
                   query_sha256=hashlib.sha256(query["task"].encode()).hexdigest())
        for repeat in range(repeats):
            for arm in order(arms, i, repeat):
                value, elapsed = call(arm, query["task"])
                if not repeat:
                    row[arm] = dict(**value, ms=[])
                else:
                    require(value == {k: v for k, v in row[arm].items() if k != "ms"},
                            "ranking or receipt changed between runs")
                row[arm]["ms"].append(elapsed)
        for arm in arms:
            for path in row[arm]["paths"]:
                if path not in read_cost:
                    file = (repo / path).resolve(strict=True)
                    require(file.is_relative_to(repo) and file.is_file(), "invalid returned path")
                    read_cost[path] = file.stat().st_size
        rows.append(row)
    audits = []
    for seed in audit_seeds:
        result, ms = timed_call(binary, repo, indexes["candidate"], "encoder", "audit",
                                "--seed", str(seed))
        require(result["retained_pairs"] + result["withheld_pairs"]
                == inventory["candidate"]["model"]["known_pairs"], "audit graph changed")
        audits.append(dict(result, ms=ms))
    require(frozen == state(), "artifacts changed")
    require(hashes == {k: ev.digest(v) for k, v in exes.items()}, "binaries changed")
    return dict(binaries=hashes, artifacts=frozen, inventory=inventory, audit=audits, limit=limit,
                repeats=repeats, file_bytes=read_cost, results=rows,
                summary={arm: summarize(rows, arm, limit) for arm in arms})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "repo", "tasks", "output"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--limit", type=int, default=5)
    parser.add_argument("--repeats", type=int, default=2)
    parser.add_argument("--audit-seed", type=int, action="append", default=[])
    args = parser.parse_args()
    spec = json.loads(args.tasks.read_bytes())
    with tempfile.TemporaryDirectory(prefix="leio-encoder-") as tmp:
        report = measure(args.repo.resolve(), spec["tasks"], Path(tmp).resolve(), args.binary.resolve(),
                         args.baseline.resolve() if args.baseline else None, limit=args.limit,
                         repeats=args.repeats, audit_seeds=args.audit_seed)
    report["fixture_sha256"] = ev.digest(args.tasks)
    args.output.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    print(json.dumps(report["summary"], indent=2))


if __name__ == "__main__":
    main()

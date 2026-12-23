#!/usr/bin/env python3
"""Measure file recall, first-relevant rank and CLI latency on labeled tasks."""
import argparse
from collections import Counter
import hashlib
import json
import math
import os
import statistics
import subprocess
import time
from pathlib import Path


DEFAULT_TIMEOUT_SECONDS = 120
DIAGNOSTIC_LIMIT = 1000
SEMANTIC_SOURCES = {"none", "precomputed", "on_demand"}
ABLATIONS = ("full", "path_only", "ast_symbol_only", "naive_rrf", "no_playbook", "no_olaya")
CODECS = ("default", "off", "b1", "b3", "lexical", "lejepa")


def metrics(paths, relevant, cutoffs=(1, 3)):
    relevant = set(relevant)
    if not relevant:
        raise ValueError("Each task needs at least one relevant path")
    rank = next((i for i, path in enumerate(paths, 1) if path in relevant), None)
    scores = {
        "first_relevant_rank": rank,
        "reciprocal_rank": 1 / rank if rank else 0,
    }
    for k in cutoffs:
        found = len(relevant.intersection(paths[:k]))
        scores[f"hit_at_{k}"] = found > 0
        scores[f"recall_at_{k}"] = found / len(relevant)
        scores[f"complete_at_{k}"] = found == len(relevant)
    return scores


def _clip(value, limit=DIAGNOSTIC_LIMIT):
    if isinstance(value, bytes):
        value = value.decode(errors="replace")
    rendered = (value or "").strip()
    return rendered if len(rendered) <= limit else rendered[:limit] + "…"


def _context_error(message, command, stdout="", stderr=""):
    return RuntimeError(
        f"{message}: {' '.join(command)}; "
        f"stdout={_clip(stdout)!r}; stderr={_clip(stderr)!r}"
    )


def _valid_receipt(receipt, expected, limit, ablation):
    if (not isinstance(receipt, dict) or receipt.get("requested") != expected
            or type(receipt.get("files_with_bonus")) is not int):
        return False
    count = receipt["files_with_bonus"]
    if expected not in ("lexical", "lejepa"):
        return 0 <= count <= 24
    if not 0 <= count <= limit:
        return False
    status = receipt.get("status")
    if status == "bypassed":
        return ablation in ("path_only", "ast_symbol_only", "naive_rrf") and count == 0
    model = receipt.get("model")
    if (status not in ("applied", "no_selective_terms")
            or (status == "no_selective_terms" and count != 0)
            or receipt.get("cache") not in ("trained", "reused")
            or receipt.get("mode") not in ("fusion", "ties")
            or not isinstance(model, dict)
            or model.get("version") != 1 or model.get("width") != 64
            or model.get("student") not in ("b1", "b3")
            or type(model.get("seed")) is not int or not 0 <= model["seed"] < 2**64):
        return False
    for key in ("model_id", "fingerprint"):
        value = model.get(key)
        if (not isinstance(value, str) or len(value) != 64
                or any(c not in "0123456789abcdef" for c in value)):
            return False
    return True


def run_context(binary, repo, task, *, limit=5, timeout=DEFAULT_TIMEOUT_SECONDS,
                ablation=None, index_path=None, codec="off", codec_stats=None):
    command = [
        str(binary), '--json', '--repo', str(repo), 'context',
        '--limit', str(limit),
    ]
    # Keep older baseline binaries usable. Only an explicit codec comparison
    # needs the new flag, and an ambient setting cannot leak into either arm.
    if codec not in ("default", "off"):
        command.extend(["--codec", codec])
    command.extend(["--", task])
    env = dict(os.environ, LEIO_DISABLE_EVENTS="1", LEIO_REUSE_INDEX="1", LEIO_CONTEXT_CODEC="off")
    if codec == "default":
        env.pop("LEIO_CONTEXT_CODEC", None)
    if ablation is not None:
        env["LEIO_CONTEXT_ABLATION"] = ablation
    if index_path is not None:
        env["LEIO_INDEX_PATH"] = str(index_path)
    try:
        completed = subprocess.run(
            command,
            capture_output=True,
            text=True,
            check=False,
            timeout=timeout,
            env=env,
        )
    except subprocess.TimeoutExpired as exc:
        raise _context_error(
            f"context query timed out after {timeout}s",
            command,
            exc.stdout if exc.stdout is not None else "",
            exc.stderr if exc.stderr is not None else "",
        ) from exc

    if completed.returncode != 0:
        raise _context_error(
            f"context query exited {completed.returncode}",
            command,
            completed.stdout,
            completed.stderr,
        )
    try:
        envelope = json.loads(completed.stdout)
    except json.JSONDecodeError as exc:
        raise _context_error(
            "context query returned invalid JSON",
            command,
            completed.stdout,
            completed.stderr,
        ) from exc

    entities = envelope.get('entities') if isinstance(envelope, dict) else None
    if not isinstance(entities, list) or not entities or not isinstance(entities[0], dict):
        raise _context_error(
            "context response is missing entities[0].files_to_read",
            command,
            completed.stdout,
            completed.stderr,
        )
    rows = entities[0].get('files_to_read')
    if not isinstance(rows, list):
        raise _context_error(
            "context response is missing entities[0].files_to_read",
            command,
            completed.stdout,
            completed.stderr,
        )
    if len(rows) > limit or any(
        not isinstance(row, dict) or not isinstance(row.get('path'), str) or not row['path']
        for row in rows
    ):
        raise _context_error(
            "context response has malformed files_to_read rows",
            command,
            completed.stdout,
            completed.stderr,
        )

    if codec != "off":
        policy = entities[0].get("selection_policy")
        receipt = policy.get("codec") if isinstance(policy, dict) else None
        expected = "lejepa" if codec == "default" else codec
        if not _valid_receipt(receipt, expected, limit, ablation):
            raise _context_error("context did not confirm the requested codec", command)
        if codec_stats is not None:
            codec_stats.update(receipt)
    meta = envelope.get('meta')
    source = meta.get('semantic_source') if isinstance(meta, dict) else None
    if source is None:
        source = 'unavailable'
    elif not isinstance(source, str) or source not in SEMANTIC_SOURCES:
        raise _context_error(
            f"context response has invalid semantic_source {source!r}",
            command,
            completed.stdout,
            completed.stderr,
        )
    return [row['path'] for row in rows], source


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def snapshot(repo, index_path=None):
    index = repo / (index_path or os.environ.get("LEIO_INDEX_PATH") or ".leio-code/index.json")
    graph = index.parent / "exports/code-graph-v1"
    arrow = index.parent / "exports/arrow-nodes-v1"
    artifacts = {
        "index": index,
        "encoder": index.parent / "exports/code-encoder-v1/model.bin",
        "config": repo / ".leio-code/config.toml",
        "search": index.parent / "search.arrow",
        "playbook": repo / ".leio-code/playbook.json",
        "graph": graph / "query-cache.json",
        "manifest": graph / "manifest.json",
        "nodes": arrow / "nodes.arrow",
        "node_search": arrow / "nodes.search",
    }
    return {name: digest(path) for name, path in artifacts.items() if path.is_file()}


def summarize(binary, repo, results, limit, cutoffs):
    samples = sorted(ms for row in results for ms in row["elapsed_ms"])
    labels = sum(len(set(row["relevant_paths"])) for row in results)
    found = sum(len(set(row["relevant_paths"]).intersection(row["paths"])) for row in results)
    return {
        "repository": str(repo),
        "binary": str(binary),
        "binary_sha256": digest(binary),
        "binary_version": subprocess.check_output([str(binary), "--version"], text=True).strip(),
        "task_count": len(results),
        "limit": limit,
        "mean_reciprocal_rank": statistics.mean(r["reciprocal_rank"] for r in results),
        **{
            key: statistics.mean(r[key] for r in results)
            for k in cutoffs
            for key in (f"hit_at_{k}", f"recall_at_{k}", f"complete_at_{k}")
        },
        "labels_found": found,
        "label_count": labels,
        "micro_recall": found / labels,
        "latency_ms": {
            "samples": len(samples),
            "p50": statistics.median(samples),
            "p95": samples[math.ceil(0.95 * len(samples)) - 1],
        },
        "semantic_source_counts": dict(Counter(r["semantic_source"] for r in results)),
        "limitations": "Labels are incomplete. Latency includes CLI startup and JSON decoding.",
        "results": results,
    }


def evaluate(binary, repo, tasks, *, limit=5, repeats=1, baseline=None, baseline_ablation=None,
             baseline_index_path=None, codec="off", baseline_codec=None):
    if not isinstance(tasks, list) or not tasks or not 1 <= limit <= 40 or not 1 <= repeats <= 100:
        raise ValueError("Expected tasks, limit 1..40 and repeats 1..100")
    if baseline_ablation is not None and (baseline is None or baseline_ablation not in ABLATIONS):
        raise ValueError("A baseline ablation requires a baseline binary and a supported mode")
    if codec not in CODECS or (baseline_codec is not None and
                              (baseline is None or baseline_codec not in CODECS)):
        raise ValueError("Use a supported codec and supply a baseline for a baseline codec")
    if baseline_index_path is not None:
        if baseline is None:
            raise ValueError("A separate baseline index requires a baseline binary")
        # Sidecars live next to the index. Two filenames in one directory
        # would silently share search.arrow, graph state and the write lock.
        baseline_index_path = (repo / baseline_index_path).resolve()
        primary = repo / (os.environ.get("LEIO_INDEX_PATH") or ".leio-code/index.json")
        if baseline_index_path.parent == primary.resolve().parent:
            raise ValueError("Store the baseline index in a separate directory")
    for task in tasks:
        if not isinstance(task, dict) or not isinstance(task.get("task"), str) or not task["task"].strip():
            raise ValueError("Each task needs nonempty query text")
        if not isinstance(task.get("relevant_paths"), list) or not task["relevant_paths"]:
            raise ValueError("Each task needs at least one relevant path")
        for candidate in task["relevant_paths"]:
            if (not isinstance(candidate, str) or Path(candidate).is_absolute()
                    or ".." in Path(candidate).parts or not (repo / candidate).is_file()
                    or not (repo / candidate).resolve().is_relative_to(repo.resolve())):
                raise ValueError(f"Missing labeled file: {candidate}")

    arms = [("candidate", binary)]
    if baseline is not None:
        arms.insert(0, ("baseline", baseline))
    cutoffs = sorted(k for k in {1, 3, 5, limit} if k <= limit)
    results = {name: [] for name, _ in arms}
    options = {name: {"limit": limit} for name, _ in arms}
    options["candidate"]["codec"] = codec
    if baseline is not None:
        options["baseline"]["codec"] = baseline_codec or "off"
    if baseline_ablation is not None:
        options["baseline"]["ablation"] = baseline_ablation
        options["candidate"]["ablation"] = "full"
    if baseline_index_path is not None:
        options["baseline"]["index_path"] = baseline_index_path
    # Warm each CLI once, allowing initial indexing and playbook sync before timing.
    for name, executable in arms:
        run_context(executable, repo, tasks[0]["task"], **options[name])
    before = snapshot(repo)
    baseline_before = snapshot(repo, baseline_index_path) if baseline_index_path else None
    binaries = {name: digest(executable) for name, executable in arms}
    for i, task in enumerate(tasks):
        for repeat in range(repeats):
            # Alternate first arm across both tasks and repetitions.
            for name, executable in (arms if (i + repeat) % 2 == 0 else reversed(arms)):
                query_options = options[name].copy()
                if query_options["codec"] != "off":
                    query_options["codec_stats"] = {}
                start = time.perf_counter_ns()
                paths, source = run_context(executable, repo, task["task"], **query_options)
                elapsed = (time.perf_counter_ns() - start) / 1_000_000
                receipt = query_options.get("codec_stats")
                if repeat == 0:
                    results[name].append({
                        **task, "paths": paths, "semantic_source": source, "elapsed_ms": [],
                        **metrics(paths, task["relevant_paths"], cutoffs),
                    })
                    if receipt is not None:
                        results[name][-1]["codec_stats"] = receipt
                row = results[name][-1]
                if ((paths, source) != (row["paths"], row["semantic_source"])
                        or receipt is not None and row["codec_stats"] != receipt):
                    raise RuntimeError(f"{name} retrieval changed on repeat of task {i + 1}")
                row["elapsed_ms"].append(elapsed)
    if snapshot(repo) != before:
        raise RuntimeError("Retrieval artifacts changed during evaluation")
    if baseline_before is not None and snapshot(repo, baseline_index_path) != baseline_before:
        raise RuntimeError("Baseline retrieval artifacts changed during evaluation")
    reports = {name: summarize(exe, repo, results[name], limit, cutoffs) for name, exe in arms}
    for name, report in reports.items():
        report["ablation"] = options[name].get("ablation", os.environ.get("LEIO_CONTEXT_ABLATION") or "full")
        report["codec"] = options[name]["codec"]
    if any(report["binary_sha256"] != binaries[name] for name, report in reports.items()):
        raise RuntimeError("Binary changed during evaluation")
    if baseline is None:
        return {**reports["candidate"], "artifacts_sha256": before}
    recall = f"recall_at_{limit}"
    deltas = [
        after[recall] - before_row[recall]
        for before_row, after in zip(results["baseline"], results["candidate"], strict=True)
    ]
    comparison = {
        "metric": recall,
        "mean_delta": statistics.mean(deltas),
        "improved": sum(d > 0 for d in deltas),
        "unchanged": deltas.count(0),
        "regressed": sum(d < 0 for d in deltas),
    }
    report = {**reports, "comparison": comparison, "artifacts_sha256": before}
    if baseline_before is not None:
        report["baseline_artifacts_sha256"] = baseline_before
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--baseline', type=Path, help="Alternate queries against this second binary")
    parser.add_argument('--baseline-index-path', type=Path,
                        help="Use a separate baseline index directory when file discovery differs")
    parser.add_argument('--baseline-ablation', choices=ABLATIONS,
                        help="Compare this baseline mode to the full candidate on the same tasks")
    parser.add_argument('--codec', choices=CODECS, default="default",
                        help="Verify the candidate default (LeJEPA), or select an explicit control")
    parser.add_argument('--baseline-codec', choices=CODECS,
                        help="Use this codec for the baseline (defaults to off)")
    parser.add_argument('--limit', type=int, default=5)
    parser.add_argument('--repeats', type=int, default=1)
    parser.add_argument('--repo', type=Path, required=True)
    parser.add_argument('--tasks', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    fixture = args.tasks.read_bytes()
    tasks = json.loads(fixture)
    report = evaluate(
        args.binary.expanduser().resolve(), args.repo.resolve(), tasks["tasks"],
        limit=args.limit, repeats=args.repeats,
        baseline=args.baseline.expanduser().resolve() if args.baseline else None,
        baseline_ablation=args.baseline_ablation,
        baseline_index_path=args.baseline_index_path,
        codec=args.codec, baseline_codec=args.baseline_codec,
    )
    report["fixture_sha256"] = hashlib.sha256(fixture).hexdigest()
    for key in ("base", "tip"):
        if key in tasks:
            report[key] = tasks[key]
    args.output.write_text(json.dumps(report, indent=2) + '\n')

    def summary(data):
        return {k: summary(v) if isinstance(v, dict) else v
                for k, v in data.items() if k != "results"}

    print(json.dumps(summary(report), indent=2))


if __name__ == '__main__':
    main()

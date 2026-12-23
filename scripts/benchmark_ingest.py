"""Measure a release CLI and independently verify its IPC with PyArrow.

Run with `uv run --with pyarrow python scripts/benchmark_ingest.py`.
Only the validator imports PyArrow. No benchmark data is sent anywhere.
"""

import argparse
import ast
from bisect import bisect_right
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import statistics
import subprocess
import tempfile
import time
import zipfile

import pyarrow as pa


def corpus(root, mib):
    files = {
        "docs/readme.md": "# Café\n\n漢字 🦀\r\n",
        "notes": "no extension\n",
        "src/code.pdf": 'fn rust_entry() { println!("hello"); }\n',
        "tasks/run": "#!/usr/bin/env python3\n\ndef cli(): pass\n",
        "lib/module.ts": "export function greet() {}\n",
        "a.data": "árvore🌳",
        "empty": "",
    }
    for name, value in files.items():
        path = root / name
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(value.encode("utf-16" if name == "a.data" else "utf-8"))
    expected = {name: sha256(value.encode()).digest() for name, value in files.items()}
    expected["doc.bin"] = sha256(b"Word text\n").digest()
    with zipfile.ZipFile(root / "doc.bin", "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr(
            "word/document.xml",
            '<w:document xmlns:w="w"><w:body><w:p><w:r>'
            "<w:t>Word text</w:t></w:r></w:p></w:body></w:document>",
        )
    (root / "opaque.rs").write_bytes(b"\0\xffbinary")
    block = b"a" * (65536 - 1) + "🦀".encode() + b"b" * (65536 - 3)
    digest = sha256()
    with (root / "docs" / "long.unknown").open("wb") as f:
        for _ in range(mib * 8):
            f.write(block)
            digest.update(block)
        f.write(b"END")
        digest.update(b"END")
    expected["docs/long.unknown"] = digest.digest()
    return expected


def verify(argv, expected):
    """Hash chunks in order. Reject incomplete sources, invalid offsets and extra symbols."""
    start = time.perf_counter()
    found, symbols = {}, set()
    batches = 0
    pending, digest, offset, index = None, sha256(), 0, 0
    with subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        for batch in pa.ipc.open_stream(proc.stdout):
            if not batches:
                first_ms = (time.perf_counter() - start) * 1000
            batches += 1
            assert 0 < batch.num_rows <= 1024
            for row in batch.to_pylist():
                name = row["path"]
                assert name not in found and pending in (None, name)
                pending = name
                assert row["folder"] == name.rpartition("/")[0]
                if row["status"] == "symbol":
                    symbols.add((name, row["symbol_name"]))
                    continue
                data = row["text"].encode()
                assert row["chunk_index"] == index and row["byte_start"] == offset
                digest.update(data)
                offset += len(data)
                index += 1
                assert row["byte_end"] == offset
                if row["status"] == "chunk":
                    continue
                if name == "opaque.rs":
                    assert row["status"] == "binary" and not offset
                else:
                    assert row["status"] == "ok"
                    found[name] = digest.digest()
                pending, digest, offset, index = None, sha256(), 0, 0
        stats = json.loads(proc.stderr.read())
        assert proc.wait() == 0 and batches == stats["batches"]
    assert pending is None and found == expected and stats["skipped"] == 1
    wanted = {
        ("src/code.pdf", "rust_entry"),
        ("tasks/run", "cli"),
        ("lib/module.ts", "greet"),
    }
    assert symbols == (wanted if "--symbols" in argv else set())
    return {
        "exact_texts": len(found),
        "expected_texts": len(expected),
        "symbols_verified": len(symbols),
        "batches": batches,
        "first_batch_ms": first_ms,
    }


def measure(argv, repeats):
    # Drain into the null device so Python decoding and digesting cannot slow
    # the timed producer. Use external wall time, including process startup.
    samples = []
    for _ in range(repeats + 1):
        start = time.perf_counter()
        result = subprocess.run(
            argv, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, check=True
        )
        samples.append(time.perf_counter() - start)
        stats = json.loads(result.stderr)
    median = statistics.median(samples[1:])
    return {
        "median_ms": median * 1000,
        "MiB_per_s": stats["text_bytes"] / 2**20 / median,
        "runs_ms": [x * 1000 for x in samples[1:]],
        "report": stats,
    }


def python_score(path, predicted):
    """Independent reference for declarations, counted by name and source line."""
    raw = path.read_bytes()
    try:
        tree = ast.parse(raw, filename=str(path))
    except (SyntaxError, ValueError, RecursionError):
        return Counter(unparseable=1)
    starts = [0]
    for line in raw.splitlines(keepends=True):
        starts.append(starts[-1] + len(line))
    kinds = (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)
    expected = Counter(
        (node.name, node.lineno) for node in ast.walk(tree) if isinstance(node, kinds)
    )
    actual = Counter((name, bisect_right(starts, start)) for name, start in predicted)
    return Counter(
        files=1,
        expected=expected.total(),
        predicted=actual.total(),
        matched=(expected & actual).total(),
    )


def check_checkout(binary, root):
    """Check emitted UTF-8 against disk with bounded buffers and no retained source text."""
    from hashlib import file_digest

    formats, suffixes = Counter(), Counter()
    python, declarations = Counter(), []
    verified = total = offset = 0
    current, digest = None, sha256()
    with subprocess.Popen(
        [binary, "--repo", root, "ingest", "--symbols"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    ) as proc:
        for batch in pa.ipc.open_stream(proc.stdout):
            for row in batch.to_pylist():
                key = (row["path"], row["member"])
                assert current in (None, key)
                current = key
                if row["status"] == "symbol":
                    if key[0].endswith(".py") and not key[1]:
                        declarations.append((row["symbol_name"], row["byte_start"]))
                    continue
                assert row["byte_start"] == offset
                chunk = row["text"].encode()
                digest.update(chunk)
                offset += len(chunk)
                assert row["byte_end"] == offset
                if row["status"] == "chunk":
                    continue
                if row["status"] == "ok":
                    formats[row["format"]] += 1
                    suffixes[Path(row["path"]).suffix] += 1
                    if row["format"] == "utf8" and not row["member"]:
                        path = root / row["path"] if root.is_dir() else root
                        assert path.resolve().is_relative_to(root) and path.is_file()
                        with path.open("rb") as reference:
                            assert (
                                file_digest(reference, "sha256").digest()
                                == digest.digest()
                            )
                        verified += 1
                        total += offset
                        if path.suffix == ".py":
                            if offset <= 8 * 2**20:
                                python.update(python_score(path, declarations))
                            else:
                                python["too_large"] += 1
                declarations.clear()
                current, digest, offset = None, sha256(), 0
        report = json.loads(proc.stderr.read())
        assert proc.wait() == 0 and current is None
    return {
        "verified_utf8": verified,
        "python_ast": {
            **python,
            "recall": python["matched"] / python["expected"]
            if python["expected"]
            else None,
            "precision": python["matched"] / python["predicted"]
            if python["predicted"]
            else None,
        },
        "checked_bytes": total,
        "formats": formats,
        "markdown": suffixes[".md"],
        "no_extension": suffixes[""],
        "report": report,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, default=Path("target/release/leio-code"))
    parser.add_argument("--repo", type=Path, help="Also time a real checkout")
    parser.add_argument("--mib", type=int, default=64)
    parser.add_argument("--repeats", type=int, default=5)
    args = parser.parse_args()
    if min(args.mib, args.repeats) < 1:
        parser.error("use positive sizes and repeat counts")
    output = {"pyarrow": pa.__version__, "synthetic_mib": args.mib}
    if args.repo:
        output["checkout"] = check_checkout(args.bin.resolve(), args.repo.resolve())
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        expected = corpus(root, args.mib)
        for mode, flags in (("text", []), ("symbols", ["--symbols"])):
            cmd = [args.bin.resolve(), "--repo", root, "ingest", *flags]
            output[mode] = {
                "validation": verify(cmd, expected),
                **measure(cmd, args.repeats),
            }
            if args.repo:
                output["repo_" + mode] = measure(
                    [
                        args.bin.resolve(),
                        "--repo",
                        args.repo.resolve(),
                        "ingest",
                        *flags,
                    ],
                    args.repeats,
                )
    print(json.dumps(output, indent=2))


if __name__ == "__main__":
    main()

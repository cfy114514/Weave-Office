#!/usr/bin/env python3
"""Time validated CLI batches, including startup and opening the document.

Run the same workloads with one or two release executables. No input files,
network, extra Python packages or running desktop session are needed.
"""

import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def run(binary, root, *args, stdin=None):
    start = time.perf_counter_ns()
    result = subprocess.run(
        [str(binary), *args, "--json"],
        cwd=root,
        input=stdin,
        capture_output=True,
        timeout=180,
        env=dict(os.environ, PDFCRAFT_SYSTEM_FONTS="0"),
    )
    elapsed = (time.perf_counter_ns() - start) / 1e6
    if result.returncode:
        raise RuntimeError((result.stdout + result.stderr)[:1000].decode(errors="replace"))
    data = json.loads(result.stdout)
    if not data["ok"]:
        raise RuntimeError(data["error"])
    return elapsed, data["data"]


def workloads(binary, root):
    # Use the same files for both executables. Keep conversions outside the timer.
    text = [f"Section {n} • 数据 and sample content." for n in range(1, 1801)]
    (root / "source.txt").write_text("\n".join(text), encoding="utf-8")
    run(binary, root, "export", "source.txt", "source.docx")
    run(binary, root, "create", "prices.xlsx")
    for cell, value in [("A1", 9), ("Z30000", 1234)]:
        run(binary, root, "run", "prices.xlsx", "cell.set", f"cell={cell}", f"input={value}")

    # The used rectangle has 780,000 cells, though only its corners are populated.
    edits = [{"set": "/Sheet1/A1", "props": {"value": i}} for i in range(1, 13)]
    edits += [{"get": "/sheet[1]/Z30000"}]
    rows = [1 + (i * 101) % len(text) for i in range(128)]
    queries = [{"get": f"/body/p[{n}]"} for n in rows]

    def check_cells(results):
        changed = [r["result"]["node"]["value"] for r in results[:-1]]
        return changed == list(range(1, 13)) and results[-1]["result"]["value"] == 1234

    def check_paragraphs(results):
        return [r["result"]["text"] for r in results] == [text[n - 1] for n in rows]

    return [
        ("xlsx_12_updates", "prices.xlsx", edits, check_cells),
        ("docx_128_gets", "source.docx", queries, check_paragraphs),
    ]


def read_workloads(binary, root):
    # The sparse corners from workloads() delimit 30,000 rows of width 26.
    blank = "\t" * 25
    tsv = "## Sheet1\n9" + (blank + "\n") * 29999 + blank + "1234"
    yield "xlsx_780000_tsv", "prices.xlsx", None, lambda data: data == tsv

    lines = [f"Part {n} • 段落" for n in range(1, 12001)]
    (root / "large.txt").write_text("\n".join(lines), encoding="utf-8")
    run(binary, root, "export", "large.txt", "large.docx")
    rows = [1 + (i * 997) % len(lines) for i in range(10000)]
    queries = [{"get": f"/body/p[{n}]"} for n in rows]

    def verify(results):
        return [r["result"]["text"] for r in results] == [lines[n - 1] for n in rows]

    yield "docx_10000_gets", "large.docx", queries, verify


def measure(binaries, repeats, extended=False):
    with tempfile.TemporaryDirectory(prefix="weave-bench-") as directory:
        root = Path(directory)
        scenarios = workloads(binaries[0], root)
        if extended:
            scenarios.extend(read_workloads(binaries[0], root))
        for name, filename, commands, validate in scenarios:
            payload = json.dumps(commands).encode() if commands is not None else None
            argv = ("batch", filename, "--dry-run") if payload else ("view", filename, "text")
            src = root / filename
            before = src.read_bytes()
            timings = [[] for _ in binaries]
            for trial in range(repeats + 1):
                # One warm-up per executable, then alternate who goes first.
                order = list(range(len(binaries)))
                if trial % 2 == 0:
                    order.reverse()
                for i in order:
                    elapsed, data = run(binaries[i], root, *argv, stdin=payload)
                    actual = data["results"] if payload else data
                    if not validate(actual) or src.read_bytes() != before:
                        raise RuntimeError(f"{name} verification failed with {binaries[i]}")
                    if trial:
                        timings[i].append(elapsed)
            medians = [statistics.median(t) for t in timings]
            result = dict(workload=name, samples_ms=timings, median_ms=medians)
            if len(medians) == 2:
                result["speedup"] = medians[0] / medians[1]
            print(json.dumps(result), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="first (baseline) executable")
    parser.add_argument("candidate", nargs="?", type=Path)
    parser.add_argument("--repeats", type=int, default=7)
    parser.add_argument("--extended", action="store_true", help="also check rectangular TSV and 10,000 paragraph lookups")
    args = parser.parse_args()
    if args.repeats < 1:
        parser.error("--repeats must be positive")
    measure([p.resolve(strict=True) for p in [args.binary, args.candidate] if p], args.repeats, args.extended)

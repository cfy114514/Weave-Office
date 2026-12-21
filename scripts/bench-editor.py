#!/usr/bin/env python3
"""Compare editor_perf or tab_bar_benchmark builds and verify their raw samples."""

import argparse
import json
import math
import os
from pathlib import Path
import re
import statistics
import subprocess


WORKLOADS = {
    "editor": [
        "find / ASCII source", "find / mixed languages", "find / repeated prefix",
        "clean tab / dirty check", "toggle word wrap / 24k lines", "append + undo / 24k lines",
        "edit + idle / 1500 distinct lines", "redraw / 3000 lines of code",
        "redraw / 2000 task boxes", "redraw / 1000 table rows", "redraw / 2000 headings + outline",
    ],
    "tabs": ["4", "36", "240"],
}


def run(binary, mode):
    command = [binary]
    pattern = r"^(.+?)\s+([\d.]+) us$"
    if mode == "tabs":
        # A comparison build may predate the ignored-by-default annotation.
        command += ["--include-ignored", "--test-threads=1", "--nocapture", "tab_bar_benchmark"]
        pattern = r"tabs (\d+) us ([\d.]+)$"
    result = subprocess.run(command, capture_output=True, text=True, timeout=300, check=True)
    rows = re.findall(pattern, result.stdout, re.MULTILINE)
    if [key for key, _ in rows] != WORKLOADS[mode]:
        raise ValueError(f"Missing, repeated or unexpected {mode} measurements from {binary}")
    if mode == "tabs" and "test result: ok. 1 passed" not in result.stdout:
        raise ValueError(f"Expected one successful tab_bar_benchmark from {binary}")
    return {key: float(value) for key, value in rows}


def report(mode, samples, rounds, cpu):
    if list(samples) != WORKLOADS[mode]:
        raise ValueError(f"Unexpected {mode} workloads")
    summary = {}
    for key, (before, after) in samples.items():
        if any(len(series) != rounds for series in (before, after)):
            raise ValueError(f"Expected {rounds} pairs for {key}")
        if any(type(t) not in (int, float) or not math.isfinite(t) or t <= 0
               for series in (before, after) for t in series):
            raise ValueError(f"Invalid time for {key}")
        a, b = statistics.median(before), statistics.median(after)
        summary[key] = dict(before_us=a, after_us=b, speedup=a / b,
                            faster_pairs=sum(x > y for x, y in zip(before, after)))
    if mode == "tabs":
        metadata = dict(unit="us/frame", profile="test", screen=[1280, 860],
                        warmup_frames=12, frames=100)
    else:
        metadata = dict(unit="us", example="editor_perf", inner_samples=9)
    return dict(mode=mode, cpu=cpu, **metadata, warmup_rounds=1, rounds=rounds,
                order=["before", "after"], summary=summary, samples=samples)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executables", type=Path, nargs="*", metavar="BINARY")
    parser.add_argument("--mode", choices=tuple(WORKLOADS), required=True)
    parser.add_argument("--cpu", type=int, help="Linux logical CPU for both processes")
    parser.add_argument("--rounds", type=int, default=8)
    parser.add_argument("--verify", type=Path, help="recalculate results from a saved JSON report")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("provide at least one paired round")
    if args.verify:
        if args.executables:
            parser.error("--verify takes a report without executables")
        try:
            saved = json.loads(args.verify.read_bytes())
            cpu = args.cpu if args.cpu is not None else saved["cpu"]
            if saved != report(args.mode, saved["samples"], args.rounds, cpu):
                parser.error("summary or measurement settings differ from the samples")
        except (OSError, KeyError, TypeError, ValueError, OverflowError) as exc:
            parser.error(f"{args.verify}: {exc}")
        print(f"Verified {args.mode}, {args.rounds} pairs per workload")
        return
    if len(args.executables) != 2:
        parser.error("provide baseline and candidate executables")
    if args.cpu is not None:
        if not hasattr(os, "sched_setaffinity"):
            parser.error("--cpu requires sched_setaffinity")
        os.sched_setaffinity(0, {args.cpu})
    binaries = [path.resolve(strict=True) for path in args.executables]
    samples = {name: [[], []] for name in WORKLOADS[args.mode]}
    for trial in range(args.rounds + 1):
        for index in ([0, 1] if trial % 2 else [1, 0]):
            result = run(binaries[index], args.mode)
            if trial:  # Discard a complete warmup pair.
                for key, value in result.items():
                    samples[key][index].append(value)
    print(json.dumps(report(args.mode, samples, args.rounds, args.cpu), indent=2))


if __name__ == "__main__":
    main()

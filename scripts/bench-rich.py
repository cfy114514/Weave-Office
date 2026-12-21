#!/usr/bin/env python3
"""Compare two rich-editor example builds or check saved measurements.

Supply two release builds of the same rich-editor example source.
Each sample uses a fresh process. Save stdout as JSON to retain the raw results.
"""

import argparse
import json
import math
import os
from pathlib import Path
import statistics
import subprocess


MEASUREMENTS = {
    "selection": {"copy_ms", "frames_ms", "replace_ms", "select_and_paint_ms"},
    "typing": {"insert_ms", "delete_ms"},
    "format": {"clear_ms", "set_ms"},
    "fragment": {"copy_ms"},
}


def measure(binary, args):
    result = subprocess.run([binary, *args], capture_output=True, timeout=300)
    if result.returncode:
        raise RuntimeError(result.stderr[:1000].decode(errors="replace"))
    return json.loads(result.stdout)


def summarize(mode, size, pairs, frames):
    """Use the actual sample dimensions and compare like-for-like work."""
    if mode not in MEASUREMENTS or size < 2 or not pairs:
        raise ValueError("Expected a known example, at least two items and paired samples")
    field = "links" if mode == "format" else "paragraphs"
    metadata = None
    timings = {key: ([], []) for key in sorted(MEASUREMENTS[mode])}
    for n, pair in enumerate(pairs, 1):
        if len(pair) != 2:
            raise ValueError(f"Round {n} needs exactly two samples")
        for index, sample in enumerate(pair):
            if sample.get(field) != size:
                raise ValueError(f"Round {n} expected {size} {field}, got {sample.get(field)}")
            if {key for key in sample if key.endswith("_ms")} != timings.keys():
                raise ValueError(f"Round {n} does not match the {mode} example")
            details = {k: v for k, v in sample.items() if k not in timings}
            if not {"html_bytes", "text_bytes"} <= details.keys() or (
                metadata is not None and details != metadata
            ):
                raise ValueError(f"Round {n} has missing or inconsistent output details")
            metadata = details
            for key, columns in timings.items():
                value = sample[key]
                count = frames if key == "frames_ms" else 3 if mode == "typing" else 1
                values = value if isinstance(value, list) else [value]
                if len(values) != count or not all(math.isfinite(v) and v > 0 for v in values):
                    raise ValueError(f"Round {n} expected {count} positive readings for {key}")
                columns[index].append(statistics.median(values))

    summary = {}
    for key, columns in timings.items():
        medians = [statistics.median(column) for column in columns]
        summary[key] = {"median_ms": medians, "speedup": medians[0] / medians[1]}
    return summary


def verify(path, args):
    data = json.loads(path.read_text(encoding="utf-8"))
    samples = data["samples"]
    for field in ("mode", "size", "cpu"):
        expected = getattr(args, field)
        if expected is not None and data[field] != expected:
            raise ValueError(f"Expected {field}={expected}, got {data[field]}")
    if args.rounds is not None and len(samples) != args.rounds:
        raise ValueError(f"Expected {args.rounds} pairs, got {len(samples)}")
    summary = summarize(data["mode"], data["size"], samples, args.frames)
    if data["summary"] != summary:
        raise ValueError("The saved medians or speedups differ from the samples")
    print(f"{path.name}  {len(samples)} pairs  {data['mode']}  {data['size']:,} items  OK")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path, nargs="?")
    parser.add_argument("after", type=Path, nargs="?")
    parser.add_argument("--verify", type=Path, nargs="+", metavar="REPORT",
                        help="check existing JSON reports without running any executable")
    parser.add_argument("--mode", choices=tuple(MEASUREMENTS))
    parser.add_argument("--size", type=int, help="items per example (default 1500 when measuring)")
    parser.add_argument("--frames", type=int, default=3)
    parser.add_argument("--rounds", type=int, help="paired samples (default 6 when measuring)")
    parser.add_argument("--cpu", type=int, help="Linux logical CPU for both processes")
    args = parser.parse_args()
    if args.verify:
        if args.before or args.after:
            parser.error("pass JSON files after --verify, without executables")
        for path in args.verify:
            try:
                verify(path, args)
            except (KeyError, OSError, TypeError, ValueError, AttributeError) as exc:
                parser.error(f"{path}: {exc}")
        return
    if not (args.before and args.after and args.mode):
        parser.error("supply two executables and --mode, or use --verify")
    if args.rounds is None:
        args.rounds = 6
    if args.size is None:
        args.size = 1500
    if args.cpu is not None:
        if not hasattr(os, "sched_setaffinity"):
            parser.error("--cpu requires sched_setaffinity")
        os.sched_setaffinity(0, {args.cpu})
    if args.rounds < 1 or args.size < 2 or args.frames < 1:
        parser.error("use at least one round, two items and one redraw")
    commands = [args.before.resolve(strict=True), args.after.resolve(strict=True)]
    params = [str(args.size)]
    if args.mode == "selection":
        params.append(str(args.frames))
    pairs = []
    for n in range(args.rounds):
        pair = [None, None]
        for i in ([0, 1] if n % 2 == 0 else [1, 0]):
            pair[i] = measure(commands[i], params)
        pairs.append(pair)
    summary = summarize(args.mode, args.size, pairs, args.frames)
    print(json.dumps({
        "mode": args.mode, "size": args.size, "cpu": args.cpu,
        "binaries": [p.name for p in commands], "summary": summary, "samples": pairs,
    }, indent=2))


if __name__ == "__main__":
    main()

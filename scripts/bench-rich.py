#!/usr/bin/env python3
"""Run two versions of a rich-editor example in alternating order.

Supply two release builds of the same rich-editor example source.
Each sample uses a fresh process. Save stdout as JSON to retain the raw results.
"""

import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess


def measure(binary, args):
    result = subprocess.run([binary, *args], capture_output=True, timeout=300)
    if result.returncode:
        raise RuntimeError(result.stderr[:1000].decode(errors="replace"))
    return json.loads(result.stdout)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--mode", choices=("selection", "format", "fragment", "typing"), required=True)
    parser.add_argument("--size", type=int, default=1500)
    parser.add_argument("--frames", type=int, default=3)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--cpu", type=int, help="Linux logical CPU for both processes")
    args = parser.parse_args()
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
        for key in ("html_bytes", "text_bytes"):
            if pair[0][key] != pair[1][key]:
                raise ValueError(f"Output mismatch: {key}")
        pairs.append(pair)

    def timings(sample):
        for key, value in sample.items():
            if key.endswith("_ms"):
                yield key, statistics.median(value) if isinstance(value, list) else value

    summary = {}
    for key, _ in timings(pairs[0][0]):
        medians = [
            statistics.median(dict(timings(pair[i]))[key] for pair in pairs)
            for i in (0, 1)
        ]
        summary[key] = {"median_ms": medians, "speedup": medians[0] / medians[1]}
    print(json.dumps({
        "mode": args.mode, "size": args.size, "cpu": args.cpu,
        "binaries": [p.name for p in commands], "summary": summary, "samples": pairs,
    }, indent=2))


if __name__ == "__main__":
    main()

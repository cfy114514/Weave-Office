#!/usr/bin/env python3
"""Measure Weave Office process CPU time on an isolated Linux Xvfb display."""

import argparse
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys
import tempfile
import time


CASES = ("home", "txt", "md", "html", "docx", "xlsx", "pptx", "pdf")
WARMUP, SECONDS = 3, 5


def profile(directory):
    home = Path(directory)
    env = dict(os.environ, HOME=directory, XDG_CONFIG_HOME=str(home / "config"),
               XDG_STATE_HOME=str(home / "state"), XDG_CACHE_HOME=str(home / "cache"),
               WEAVE_RECOVERY_DIR=str(home / "recovery"), LIBGL_ALWAYS_SOFTWARE="1",
               WINIT_UNIX_BACKEND="x11", LC_ALL="C.UTF-8")
    for variable in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DBUS_SESSION_BUS_ADDRESS"):
        env.pop(variable, None)
    return env


def mapped(title):
    env = dict(os.environ, LC_ALL="C.UTF-8")
    tree = subprocess.check_output(["xwininfo", "-root", "-tree"], encoding="utf-8", env=env, timeout=5)
    match = re.search(r'(?m)^\s*(0x[0-9a-f]+) "' + re.escape(title) + '"', tree)
    if not match:
        return False
    info = subprocess.check_output(["xwininfo", "-id", match[1]], env=env, timeout=5)
    return b"Map State: IsViewable" in info


def ticks(process):
    if process.poll() is not None:
        raise RuntimeError(f"Exited during measurement with code {process.returncode}")
    # Fields 14 and 15. The parenthesized process name can itself contain spaces.
    fields = Path(f"/proc/{process.pid}/stat").read_text().rsplit(")", 1)[1].split()
    return int(fields[11]) + int(fields[12])


def measure(binary, path):
    title = f"{path.name} — Weave Office" if path else "Weave Office"
    args = [binary, path] if path else [binary]
    if mapped(title):
        raise RuntimeError("Use a fresh display with xvfb-run -a")
    with tempfile.TemporaryDirectory() as directory:
        with subprocess.Popen(args, env=profile(directory), cwd=directory, stdout=sys.stderr) as process:
            try:
                deadline = time.monotonic() + 45
                while not mapped(title):
                    if process.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError(f"Window did not open: {title}")
                    time.sleep(0.1)
                time.sleep(WARMUP)
                start = time.monotonic_ns()
                cpu = ticks(process)
                time.sleep(SECONDS)
                delta = ticks(process) - cpu
                elapsed = time.monotonic_ns() - start
                if not mapped(title):
                    raise RuntimeError(f"Window did not stay visible: {title}")
                return [delta, elapsed]
            finally:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(10)
                    except subprocess.TimeoutExpired:
                        process.kill()


def report(samples, rounds, hz):
    if not isinstance(samples, dict) or samples.keys() != set(CASES) or type(hz) is not int or hz <= 0:
        raise ValueError("Expected all window types and the system clock frequency")
    summary = {}
    for case, pair in samples.items():
        if not isinstance(pair, list) or len(pair) != 2 or any(
            not isinstance(batch, list) or len(batch) != rounds for batch in pair
        ):
            raise ValueError(f"Missing samples for {case}")
        for batch in pair:
            for cpu, ns in batch:
                if type(cpu) is not int or cpu < 0 or type(ns) is not int or ns < SECONDS * 10**9:
                    raise ValueError(f"Invalid CPU ticks or elapsed time for {case}")
        summary[case] = [round(statistics.median(cpu * 10**9 / (hz * ns) for cpu, ns in batch), 4)
                         for batch in pair]
    return dict(clock_ticks_per_second=hz, warmup_seconds=WARMUP, sample_seconds=SECONDS,
                rounds=rounds, samples_ticks_ns=samples, median_cores=summary)


def benchmark(binaries, rounds):
    samples = {case: [[], []] for case in CASES}
    with tempfile.TemporaryDirectory() as directory:
        for case in CASES:
            path = Path(directory) / f"sample.{case}" if case != "home" else None
            if case in ("txt", "md", "html"):
                path.write_bytes(b"<p>Hello</p>\n" if case == "html" else b"Hello\n")
            elif path:
                subprocess.run([binaries[0], "create", path, "--json"], check=True, timeout=60,
                               env=profile(directory), stdout=subprocess.DEVNULL)
            original = path.read_bytes() if path else None
            for trial in range(rounds):
                for index in ([1, 0] if trial % 2 else [0, 1]):
                    result = measure(binaries[index], path)
                    if path and path.read_bytes() != original:
                        raise ValueError(f"Source changed for {case}")
                    samples[case][index].append(result)
                    print(case, trial + 1, index, result, file=sys.stderr, flush=True)
    return report(samples, rounds, os.sysconf("SC_CLK_TCK"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path, nargs="*")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--verify", type=Path)
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("Use at least one round")
    if args.verify:
        if args.binaries:
            parser.error("--verify takes only the saved report")
        try:
            data = json.loads(args.verify.read_text(encoding="utf-8"))
            if data != report(data["samples_ticks_ns"], args.rounds, data["clock_ticks_per_second"]):
                raise ValueError("Report does not match samples")
        except (KeyError, OSError, ValueError, TypeError, OverflowError) as error:
            parser.error(f"{args.verify}: {error}")
        print(f"Verified {len(CASES)} idle windows, {args.rounds} pairs each")
    else:
        if len(args.binaries) != 2 or sys.platform != "linux" or not os.environ.get("DISPLAY"):
            parser.error("Run with xvfb-run -a on Linux and supply two executable paths")
        binaries = [path.resolve(strict=True) for path in args.binaries]
        print(json.dumps(benchmark(binaries, args.rounds), indent=2))


if __name__ == "__main__":
    main()

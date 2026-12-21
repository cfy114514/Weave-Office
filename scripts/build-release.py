#!/usr/bin/env python3
"""Build one distribution on a fresh native runner using the repository's pinned inputs."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parent.parent
SCRIPTS = ROOT / "scripts"
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
# Native machine name and ELF e_machine value.
LINUX_TARGETS = {"x64": ("x86_64", 62), "arm64": ("aarch64", 183)}


def run(*args: str | Path, **kwargs) -> None:
    print("+", *args, flush=True)
    subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def script(name: str, *args: str | Path) -> None:
    run(sys.executable, SCRIPTS / name, *args)


def check_version(executable: Path) -> None:
    actual = subprocess.check_output([executable, "--version"], text=True).strip()
    if actual != f"Weave Office {VERSION}":
        raise ValueError(f"unexpected version: {actual!r}")


def prepare(inputs: Path) -> None:
    for name, folder, variable in (
        ("prepare-fonts.py", "craft-fonts", "CRAFT_FONTS"),
        ("prepare-document-fonts.py", "weave-document-fonts", "WEAVE_DOCUMENT_FONTS"),
        ("prepare-i18n.py", "craft-i18n", "CRAFT_I18N"),
    ):
        script(name, "--dir", inputs / folder)
        os.environ[f"{variable}_DIR"] = str(inputs / folder)
        os.environ[f"{variable}_REQUIRED"] = "1"


def linux_archive(executable: Path, inputs: Path, output: Path, arch: str) -> None:
    machine, elf_machine = LINUX_TARGETS[arch]
    with executable.open("rb") as stream:
        header = stream.read(20)
    if header[:6] != b"\x7fELF\x02\x01" or header[18:20] != elf_machine.to_bytes(2, "little"):
        raise ValueError(f"expected a Linux {machine} executable")
    check_version(executable)
    name = f"WeaveOffice-{VERSION}-linux-{arch}"
    bundle = runpy.run_path(str(SCRIPTS / "build-macos-app.py"))
    with tempfile.TemporaryDirectory(dir=output) as temporary:
        stage = Path(temporary) / name
        stage.mkdir()
        shutil.copy2(executable, stage / "weave-office")
        shutil.copy2(ROOT / "assets/app-icon/weave-office-256.png", stage / "weave-office.png")
        licenses = stage / "licenses"
        bundle["copy_licenses"](licenses)
        bundle["copy_font_notices"](licenses, inputs / "craft-fonts")
        bundle["copy_document_font_notice"](licenses, inputs / "weave-document-fonts")
        bundle["copy_i18n_notices"](licenses, inputs / "craft-i18n")
        (stage / "README.txt").write_text(
            f"Weave Office {VERSION} for Linux {machine}\n\n"
            "Extract the entire archive. From the extracted directory, run ./weave-office\n"
            "in a desktop session with OpenGL and X11 or Wayland support.\n"
            "Run ./weave-office help for the command line. See licenses/ for attribution.\n\n"
            "解压整个压缩包，在解压目录运行 ./weave-office。图形界面需要支持 OpenGL 的\n"
            "X11 或 Wayland 桌面环境。运行 ./weave-office help 查看命令行用法。\n",
            encoding="utf-8",
        )
        # Normalize a restrictive builder umask and omit build account metadata.
        def permissions(info: tarfile.TarInfo) -> tarfile.TarInfo:
            info.uid = info.gid = 0
            info.uname = info.gname = "root"
            info.mode = 0o755 if info.isdir() or info.name == f"{name}/weave-office" else 0o644
            return info

        archive = Path(temporary) / f"{name}.tar.gz"
        with tarfile.open(archive, "w:gz", compresslevel=6) as tar:
            tar.add(stage, arcname=name, filter=permissions)
        archive.rename(output / archive.name)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=["x64", "arm64", "x86"], required=True)
    parser.add_argument("--work", type=Path, required=True, help="external inputs and build directory")
    parser.add_argument("--output", type=Path, required=True, help="empty artifact directory")
    args = parser.parse_args()
    work, output = args.work.resolve(), args.output.resolve()
    if work.is_relative_to(ROOT) or output.is_relative_to(ROOT):
        parser.error("use directories outside the source checkout")
    if output.exists() and any(output.iterdir()):
        parser.error("use an empty output directory")
    if sys.platform == "darwin":
        # external_cargo.py looks for this exact layout on a mounted volume.
        volume = Path(os.environ["WEAVE_DEV_VOLUME"]).resolve(strict=True)
        if work != volume / "DevCache/WeaveOffice" or args.arch == "x86":
            parser.error("macOS requires WEAVE_DEV_VOLUME/DevCache/WeaveOffice and a 64-bit target")
    elif sys.platform == "linux":
        if args.arch not in LINUX_TARGETS or os.uname().machine != LINUX_TARGETS[args.arch][0]:
            parser.error("Linux packages require an x64 or ARM64 host of the requested architecture")
    elif os.name != "nt":
        parser.error("unsupported platform or architecture")
    work.mkdir(parents=True, exist_ok=True)
    output.mkdir(parents=True, exist_ok=True)
    os.environ.setdefault("WEAVE_DEV_VOLUME", work.anchor)
    os.environ["CARGO_TARGET_DIR"] = str(work / "target")
    prepare(work / "inputs")
    run("cargo", "fetch", "--locked")
    # Exercise the native exchange and rollback implementation on Linux and
    # macOS. Windows runs the MSVC file tests alongside the x64 host tests.
    if os.name == "posix":
        run("cargo", "test", "--locked", "--offline", "--release", "--lib",
            "--package", "weave-workspace", "--package", "weave-text-format")
    if os.name == "nt":
        script("build-windows-app.py", "--inputs", work / "inputs", "--target-dir",
               work / "target", "--output", output, "--arch", args.arch, "--offline",
               *(["--test-host"] if args.arch == "x64" else []))
    elif sys.platform == "darwin":
        cpu = "arm64" if args.arch == "arm64" else "x86_64"
        target = "aarch64-apple-darwin" if args.arch == "arm64" else "x86_64-apple-darwin"
        app = work / "Weave Office.app"
        script("build-macos-app.py", "--target", target, "--output", app)
        exe = app / "Contents/MacOS/weave-office"
        # Apple lipo consumes every argument after -verify_arch as a CPU name.
        run("lipo", exe, "-verify_arch", cpu)
        if os.uname().machine == cpu:
            check_version(exe)
        script("package-macos-dmg.py", "--app", app, "--output",
               output / f"WeaveOffice-{VERSION}-macos-{args.arch}.dmg")
    else:
        run("cargo", "build", "--locked", "--offline", "--release", "--bin", "weave-office")
        linux_archive(work / "target/release/weave-office", work / "inputs", output, args.arch)


if __name__ == "__main__":
    main()

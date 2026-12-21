#!/usr/bin/env python3
"""Build Windows MSVC releases on Windows or Linux and package per-user NSIS installers."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import runpy
import shutil
import shlex
import struct
import subprocess
import tempfile
import tomllib
import zipfile


ROOT = Path(__file__).resolve().parent.parent
TARGETS = {
    "x64": ("x86_64-pc-windows-msvc", 0x8664),
    "arm64": ("aarch64-pc-windows-msvc", 0xAA64),
    "x86": ("i686-pc-windows-msvc", 0x014C),
}


def verify_pe(executable: Path, machine: int) -> None:
    with executable.open("rb") as stream:
        if stream.read(2) != b"MZ":
            raise ValueError(f"not a Windows executable: {executable}")
        stream.seek(0x3C)
        header = struct.unpack("<I", stream.read(4))[0]
        stream.seek(header)
        if stream.read(4) != b"PE\0\0" or struct.unpack("<H", stream.read(2))[0] != machine:
            raise ValueError(f"incorrect Windows architecture: {executable}")
        # The GUI subsystem prevents a console window from opening on double-click.
        stream.seek(header + 24 + 68)
        if stream.read(2) != b"\x02\x00":
            raise ValueError(f"expected a Windows GUI executable: {executable}")
        # PE32/PE32+ entries 2 and 13 hold resources and delayed imports.
        # Losing the latter would make the optional PDF renderer mandatory.
        directories = header + 24 + (96 if machine == 0x014C else 112)
        for index, label in ((2, "Windows resources"), (13, "delay imports")):
            stream.seek(directories + index * 8)
            if not all(struct.unpack("<II", stream.read(8))):
                raise ValueError(f"missing {label}: {executable}")


def write_license_removal(stage: Path) -> None:
    """Embed an allowlist in the uninstaller, independent of the installed files."""
    root = stage / "licenses"
    files = []
    folders = [root]
    for path in sorted(root.rglob("*")):
        if path.is_symlink() or not (path.is_dir() or path.is_file()):
            raise ValueError(f"unexpected license entry: {path}")
        # Only literal names may become NSIS commands, never glob patterns,
        # variable expansions, or additional instructions.
        if any(ch in path.name for ch in '$"*?<>:|\\\r\n'):
            raise ValueError(f"unsupported license name: {path.name!r}")
        (folders if path.is_dir() else files).append(path)
    if not files:
        raise ValueError("no license notices staged")
    with (stage / "uninstall-licenses.nsh").open("w", encoding="utf-8-sig") as script:
        for action, entries in [("Delete", files), ("RMDir", reversed(folders))]:
            for entry in entries:
                relative = "\\".join(entry.relative_to(stage).parts)
                print(f'{action} "$INSTDIR\\{relative}"', file=script)


def write_x64_archive(stage: Path, output: Path, version: str) -> Path:
    """Package exactly the installed program and notices, without the installer."""
    name = f"WeaveOffice-{version}-windows-x64"
    archive = stage / (name + ".zip")
    files = [stage / "weave-office.exe"]
    files.extend(sorted(p for p in (stage / "licenses").rglob("*") if p.is_file()))
    with zipfile.ZipFile(archive, "x", zipfile.ZIP_DEFLATED, compresslevel=6) as bundle:
        for source in files:
            bundle.write(source, name + "/" + source.relative_to(stage).as_posix())
    return archive.replace(output / archive.name)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inputs", type=Path, required=True, help="verified external font and translation inputs")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--arch", choices=TARGETS, nargs="+", default=list(TARGETS))
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--test-host", action="store_true",
                        help="test the Windows x64 desktop editors before packaging")
    parser.add_argument("--jobs", type=int, default=3)
    parser.add_argument("--sign-command", default=os.environ.get("WEAVE_WINDOWS_SIGN_COMMAND"),
                        help='JSON signing command: {"cmd": "...", "args": ["...", "%%1"]}')
    args = parser.parse_args()
    if args.test_host and (os.name != "nt" or "x64" not in args.arch):
        parser.error("--test-host needs a native Windows build including x64")
    signing = json.loads(args.sign_command) if args.sign_command else None
    if signing is not None and not (
        isinstance(signing, dict) and isinstance(signing.get("cmd"), str)
        and isinstance(signing.get("args"), list)
        and all(isinstance(arg, str) for arg in signing["args"])
        and any("%1" in arg for arg in signing["args"])
    ):
        parser.error("--sign-command must be a structured command with a %1 file argument")
    inputs = args.inputs.resolve(strict=True)
    output = args.output.resolve()
    target_dir = args.target_dir.resolve()
    if inputs.is_relative_to(ROOT) or target_dir.is_relative_to(ROOT):
        parser.error("inputs and Cargo output must stay outside the source checkout")
    # These modules use WEAVE_DEV_VOLUME to calculate their default paths. Verification below
    # receives explicit external paths, so a Linux builder can use its mounted root volume.
    os.environ.setdefault("WEAVE_DEV_VOLUME", inputs.anchor)
    for script, name in (
        ("prepare-fonts.py", "craft-fonts"),
        ("prepare-document-fonts.py", "weave-document-fonts"),
        ("prepare-i18n.py", "craft-i18n"),
    ):
        runpy.run_path(str(ROOT / "scripts" / script))["verify"](inputs / name)

    # Reuse the macOS bundler's attribution logic for the exact same embedded inputs.
    bundle = runpy.run_path(str(ROOT / "scripts" / "build-macos-app.py"))
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    env = os.environ.copy()
    env.update({
        "CARGO_TARGET_DIR": str(target_dir),
        "CRAFT_FONTS_DIR": str(inputs / "craft-fonts"),
        "CRAFT_FONTS_REQUIRED": "1",
        "WEAVE_DOCUMENT_FONTS_DIR": str(inputs / "weave-document-fonts"),
        "WEAVE_DOCUMENT_FONTS_REQUIRED": "1",
        "CRAFT_I18N_DIR": str(inputs / "craft-i18n"),
        "CRAFT_I18N_REQUIRED": "1",
        # The app icon and version info must be in the executable (build.rs, via llvm-rc).
        "WEAVE_REQUIRE_WINRES": "1",
        "XWIN_ARCH": ",".join({"x64": "x86_64", "arm64": "aarch64", "x86": "x86"}[arch]
                              for arch in args.arch),
        "RUSTFLAGS": (env.get("RUSTFLAGS", "") + " -C target-feature=+crt-static").strip(),
    })
    output.mkdir(parents=True, exist_ok=True)
    for arch in args.arch:
        triple, machine = TARGETS[arch]
        build_env = env.copy()
        if arch == "x86" and os.name != "nt":
            # Clang 19 ignores cc-rs' -arch:SSE2 spelling; AWS-LC requires SSE2 on x86.
            # cc-rs merges hyphenated target flags with cargo-xwin's underscore SDK flags.
            # This leaves Linux host build dependencies on their own compiler flags.
            for name in ("CFLAGS_i686-pc-windows-msvc", "CXXFLAGS_i686-pc-windows-msvc"):
                build_env[name] = (build_env.get(name, "") + " /clang:-msse2").strip()
        cargo = ["cargo"] if os.name == "nt" else ["cargo", "xwin"]
        options = ["--locked", "--release", "--package", "weave-office",
                   "--target", triple, "--jobs", str(args.jobs)]
        if args.offline:
            options.append("--offline")
        subprocess.run([*cargo, "build", *options, "--bin", "weave-office"],
                       cwd=ROOT, env=build_env, check=True)
        executable = target_dir / triple / "release" / "weave-office.exe"
        verify_pe(executable, machine)
        if args.test_host and arch == "x64":
            test_env = dict(build_env, PDFCRAFT_SYSTEM_FONTS="0", RUST_TEST_THREADS="2")
            for tests in (["--package", "weave-text-editor", "--package", "weave-text-format",
                           "--package", "weave-workspace", "--package", "weave-cli",
                           "--lib", "--", "host::save::tests::", "app::storage::tests::",
                           "disk::", "save::tests::a_second_publisher_",
                           "app::restore::tests::", "app::tab_search::tests::",
                           "app::tests::crowded_", "app::tests::recovery_", "recovery::tests::",
                           "app::editing_tests::closing_after_typing_",
                           "app::editing_tests::dismissing_a_save_dialog_",
                           "ui::tests::coalesced_", "lines::tests::", "tests::mixed_",
                           "tests::legacy_aliases_", "tests::encoding_switch_",
                           "engines::tests::unformatted_", "tests::text_edits_reject_object_",
                           "printing::windows_pdf_renderer_loads_without_printing",
                           "tests::inserting_and_removing_rows_", "tests::deleting_repeated_lines_",
                           "tests::explicit_conversion_only_"],
                          ["--test", "host_integration", "--test", "hosted_views"]):
                subprocess.run([*cargo, "test", *options, *tests],
                               cwd=ROOT, env=test_env, check=True)
        if signing:
            subprocess.run([signing["cmd"], *[arg.replace("%1", str(executable))
                                             for arg in signing["args"]]], check=True)
        with tempfile.TemporaryDirectory(prefix=f"stage-{arch}-", dir=output) as temporary:
            stage = Path(temporary)
            shutil.copy2(executable, stage / executable.name)
            licenses = stage / "licenses"
            bundle["copy_licenses"](licenses)
            bundle["copy_font_notices"](licenses, inputs / "craft-fonts")
            bundle["copy_document_font_notice"](licenses, inputs / "weave-document-fonts")
            bundle["copy_i18n_notices"](licenses, inputs / "craft-i18n")
            write_license_removal(stage)
            installer = output / f"WeaveOffice-{version}-windows-{arch}-setup.exe"
            definitions = {
                "VERSION": version, "ARCH": arch, "STAGE": stage, "OUTPUT": installer,
                "ICON": ROOT / "assets/app-icon/weave-office.ico",
            }
            if signing:
                args_to_quote = [signing["cmd"], *signing["args"]]
                quote = subprocess.list2cmdline if os.name == "nt" else shlex.join
                definitions["SIGN_COMMAND"] = quote(args_to_quote)
            prefix = "/D" if os.name == "nt" else "-D"
            package_command = ["makensis", *(f"{prefix}{key}={value}" for key, value in definitions.items())]
            subprocess.run([*package_command, str(ROOT / "packaging/windows/installer.nsi")], check=True)
            print(installer, flush=True)
            if arch == "x64":
                print(write_x64_archive(stage, output, version), flush=True)


if __name__ == "__main__":
    main()

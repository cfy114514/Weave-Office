#!/usr/bin/env python3
"""Exercise the installed binary, its JSON pipes, and the actual files it writes.

Run with python scripts/smoke-release.py PATH_TO_WEAVE_OFFICE.
No source tree, fonts from the build, display, or third-party packages needed.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import xml.etree.ElementTree as ET
import zipfile


def check(binary, folder):
    def run(*args, steps=None, expect=0):
        result = subprocess.run(
            [str(binary), *args, "--json"],
            input=json.dumps(steps, ensure_ascii=False).encode("utf-8") if steps else b"",
            capture_output=True,
            timeout=90,
            cwd=folder,
        )
        if result.returncode != expect:
            raise RuntimeError((args, result.returncode, result.stdout[:500], result.stderr[:500]))
        reply = json.loads(result.stdout.decode("utf-8"))
        if reply["ok"] != (expect == 0):
            raise ValueError((args, reply))
        return reply["data" if expect == 0 else "error"]

    book = folder / "预算 2026.xlsx"
    run("create", book.name)
    run("set", book.name, "/Sheet1/A1", "values:=[[1,2,3],[4,5,6],[7,8,9]]")
    run("batch", book.name, steps=[
        {"set": "/sheet[1]/B2:A1", "props": {"values": [[11, 12], [21, 22]]}},
        {"get": "/Sheet1/A1:B2"},
    ])
    expected = [[11, 12, 3], [21, 22, 6], [7, 8, 9]]
    actual = run("get", book.name, "/Sheet1/A1:C3")["values"]
    if actual != expected:
        raise ValueError(f"Cell values on reopen: {actual}")
    with zipfile.ZipFile(book) as archive:
        sheet = ET.fromstring(archive.read("xl/worksheets/sheet1.xml"))
        cells = {c.attrib["r"]: float(c.findtext("{*}v")) for c in sheet.iterfind(".//{*}c")}
        for row, values in enumerate(expected, 1):
            for col, value in zip("ABC", values):
                if cells[f"{col}{row}"] != value:
                    raise ValueError(f"Incorrect XLSX data in {col}{row}")

    ids = ["6222000000001234567", "=1+1", "'keep", 3.25, True]
    run("set", book.name, "/Sheet1/A4", "text=000123")
    run("batch", book.name, steps=[
        {"set": "/Sheet1/F4:B4", "props": {"values": [ids], "literal": True}},
    ])
    if run("get", book.name, "/Sheet1/A4:F4")["values"] != [["000123", *ids]]:
        raise ValueError("Literal XLSX data changed on reopen")
    with zipfile.ZipFile(book) as archive:
        sheet = ET.fromstring(archive.read("xl/worksheets/sheet1.xml"))
        for ref in ["A4", "B4", "C4", "D4"]:
            cell = sheet.find(f".//{{*}}c[@r='{ref}']")
            if (cell is None or cell.get("t") not in {"s", "inlineStr"}
                    or cell.find("{*}f") is not None):
                raise ValueError(f"Expected literal text in {ref}")

    before = book.read_bytes()
    run("set", book.name, "/Sheet1/A1", "value=1", "--dry-run")
    run("set", book.name, "/Sheet1/B1", "value=1", "--password", "--dry-run", expect=2)
    run("batch", book.name, steps=[
        {"remove": "/Sheet1/A1"},
        {"set": "/Sheet1/A1:B1", "props": {"values": [[1, 2, 3]]}},
    ], expect=1)
    run("batch", book.name, steps=[{"remove": "/Sheet1/A1", "if": False}], expect=1)
    if book.read_bytes() != before:
        raise ValueError("A failed edit or dry run changed the workbook")

    sparse = "Sparse.xlsx"
    run("create", sparse)
    run("batch", sparse, steps=[
        {"set": "/Sheet1/A1", "props": {"value": 9}},
        {"set": "/Sheet1/C1", "props": {"value": "=A1+2"}},
        {"set": "/Sheet1/B3", "props": {"value": True}},
        {"set": "/Sheet1/XFD1048576", "props": {"value": "最后"}},
    ])
    data = run("view", sparse, "cells")
    cells = data["sheets"][0]["cells"]
    if (data["count"] != 4
            or [(c["cell"], c["value"]) for c in cells]
            != [("A1", 9), ("C1", 11), ("B3", True), ("XFD1048576", "最后")]
            or cells[1]["formula"] != "=A1+2" or cells[2]["value"] is not True):
        raise ValueError(f"Unexpected sparse sheet result: {data}")

    note = folder / "用户笔记.txt"
    note.write_bytes("开头\r\n保留🐦\r\n".encode("utf-8"))
    run("set", note.name, "/body/p[1]", "text=已编辑")
    saved = "已编辑\r\n保留🐦\r\n".encode("utf-8")
    if note.read_bytes() != saved:
        raise ValueError("The UTF-8 edit changed the line endings or the unselected text")
    marker = run("set", note.name, "/body/p[1]", "text=\ufeffABC", expect=1)
    if marker["code"] != "encoding" or note.read_bytes() != saved:
        raise ValueError("Saving a character that would become a BOM changed the original file")

    marked = "one\r\ntwo\ufffc三\r\n".encode("utf-8")
    note.write_bytes(marked)
    error = run("set", note.name, "/body/p[1]", "text=edited", expect=1)
    if error["code"] != "encoding" or note.read_bytes() != marked:
        raise ValueError("Editing the first paragraph dropped an object marker from another line")

    note.write_bytes(b"\xff\xfe" + "开头\n保留\n".encode("utf-16-le"))
    run("set", note.name, "/body/p[1]", "text=已编辑")
    if note.read_bytes() != b"\xff\xfe" + "已编辑\n保留\n".encode("utf-16-le"):
        raise ValueError("The edit changed the encoding, line endings or trailing newline")

    note.write_bytes(b"\xfe\xff" + "甲\r\nB\nC\rD\r\n".encode("utf-16-be"))
    run("remove", note.name, "/body/p[2]")
    if note.read_bytes() != b"\xfe\xff" + "甲\r\nC\rD\r\n".encode("utf-16-be"):
        raise ValueError("Deleting a line changed the suffix or the UTF-16 byte order")

    # A second application may be publishing the file. POSIX locks are
    # advisory. Windows can reject the read itself before the staged save.
    busy = folder / "busy.txt"
    busy.write_bytes(b"old")
    with busy.open("r+b") as writer:
        if os.name == "nt":
            import msvcrt
            msvcrt.locking(writer.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(writer, fcntl.LOCK_EX | fcntl.LOCK_NB)
        error = run("set", busy.name, "/body/p[1]", "text=new", expect=1)
        if error["code"] != "file_busy":
            raise ValueError(f"Unexpected writer conflict: {error}")
    if busy.read_bytes() != b"old" or list(folder.glob(".weave-*")):
        raise ValueError("Saving over a busy file changed it or leaked staging files")
    run("set", busy.name, "/body/p[1]", "text=new")
    if busy.read_bytes() != b"new":
        raise ValueError("Saving did not recover after releasing the file lock")

    if os.name == "posix":
        other = folder / "draft-\ufffd.txt"
        other.write_bytes(b"unrelated")
        run("set", b"draft-\xff.txt", "/body/p[1]", "text=update", expect=2)
        if other.read_bytes() != b"unrelated":
            raise ValueError("A non-Unicode argument redirected the write")

    doc = "Example.docx"
    run("create", doc)
    run("batch", doc, steps=[
        {"add": "/body", "type": "heading", "props": {"text": "Chapter"}},
        {"add": "/body", "type": "paragraph", "props": {"text": "示例正文"}},
        {"remove": "/body/p[1]"},
    ])
    body = run("get", doc, "/body/p[1]")
    if (body["style"], body["text"]) != ("Normal", "示例正文"):
        raise ValueError("Deleting a heading damaged the next paragraph")
    run("create", "Slides.pptx")
    with zipfile.ZipFile(folder / "Slides.pptx") as slides:
        ET.fromstring(slides.read("ppt/presentation.xml"))
    run("create", "Example.pdf")
    if not (folder / "Example.pdf").read_bytes().startswith(b"%PDF-"):
        raise ValueError("Invalid PDF")
    run("export", "Example.pdf", book.name, expect=1)
    if book.read_bytes() != before:
        raise ValueError("Failed export changed an existing workbook")
    print("Passed XLSX, DOCX, UTF-16, PPTX, PDF, JSON pipe, writer lock and rollback checks.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="weave-smoke-") as root:
        check(args.executable.resolve(strict=True), Path(root))

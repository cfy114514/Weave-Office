"""Check files written by the actual app using independent readers.

Install python-docx, openpyxl, python-pptx, pypdf and reportlab in a virtual
environment. Run python scripts/check-interop.py PATH_TO_WEAVE_OFFICE.
Add --soffice PATH_TO_SOFFICE to render the edits with LibreOffice and
round-trip them via OpenDocument, using a private LibreOffice profile.
The release smoke test stays dependency-free. This suite uses synthetic data
in a temporary directory, including for old binaries that may overwrite files.
"""

import argparse
import json
import os
import subprocess
import tempfile
import unittest
from datetime import datetime
from pathlib import Path
from zipfile import ZipFile

from docx import Document
from docx.enum.text import WD_ALIGN_PARAGRAPH
from docx.shared import Pt
from openpyxl import Workbook, load_workbook
from openpyxl.comments import Comment
from openpyxl.styles import Font, PatternFill
from openpyxl.worksheet.datavalidation import DataValidation
from openpyxl.worksheet.table import Table
from pptx import Presentation
from pptx.util import Inches
from pypdf import PdfReader
from reportlab.pdfgen import canvas


class Documents(unittest.TestCase):
    binary: Path
    soffice: Path | None = None

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.folder = Path(directory.name)

    def cli(self, *args, stdin=b"", success=True):
        result = subprocess.run(
            [self.binary, *args, "--json"],
            cwd=self.folder,
            check=False,
            input=stdin,
            capture_output=True,
            timeout=120,
            env=dict(os.environ, PDFCRAFT_SYSTEM_FONTS="0"),
        )
        self.assertEqual(
            result.returncode == 0,
            success,
            (args, result.returncode, result.stdout[:500], result.stderr[:500]),
        )
        reply = json.loads(result.stdout)
        self.assertIs(reply["ok"], success)
        return reply["data" if success else "error"]

    def edited_copy(self, source, verb, *args, steps=None):
        before = source.read_bytes(), source.stat().st_mtime_ns
        target = self.folder / ("副本 " + source.name)
        stdin = b"" if steps is None else json.dumps(steps).encode()
        self.cli(verb, source, *args, "--out", target, stdin=stdin)
        self.assertEqual((source.read_bytes(), source.stat().st_mtime_ns), before)
        if source.suffix != ".pdf":
            with ZipFile(target) as package:
                self.assertIsNone(package.testzip())
        return target

    def office_round_trip(self, source):
        """Exercise an independent rendering engine and import/export filters."""
        before = source.read_bytes(), source.stat().st_mtime_ns
        profile = (self.folder / "profile").as_uri()

        def convert(path, extension):
            # Separate destinations prevent overwriting the input or accepting stale output.
            destination = self.folder / extension
            destination.mkdir()
            result = subprocess.run(
                [
                    self.soffice,
                    "-env:UserInstallation=" + profile,
                    "--headless", "--nologo", "--nodefault", "--norestore",
                    "--convert-to", extension, "--outdir", destination, path,
                ],
                cwd=self.folder,
                capture_output=True,
                timeout=120,
            )
            output = destination / path.with_suffix("." + extension).name
            # A filter failure can still give exit code zero.
            self.assertTrue(
                result.returncode == 0 and output.is_file() and output.stat().st_size > 0,
                (output, result.returncode, result.stdout[-500:], result.stderr[-500:]),
            )
            return output

        pdf = PdfReader(convert(source, "pdf"))
        pages = [" ".join(p.extract_text().split()) for p in pdf.pages]
        self.assertTrue(any(pages))
        intermediate = {".docx": "odt", ".xlsx": "ods", ".pptx": "odp"}[source.suffix]
        restored = convert(convert(source, intermediate), source.suffix[1:])
        with ZipFile(restored) as package:
            self.assertIsNone(package.testzip())
        self.cli("view", restored, "text")
        self.assertEqual((source.read_bytes(), source.stat().st_mtime_ns), before)
        return restored, pages

    def test_word_delete_heading(self):
        path = self.folder / "报告 中文.docx"
        doc = Document()
        doc.add_heading("Remove this", 2)
        para = doc.add_paragraph()
        para.alignment = WD_ALIGN_PARAGRAPH.RIGHT
        para.paragraph_format.space_after = Pt(17)
        para.add_run("保留段落").bold = True
        para.add_run(" Important").italic = True
        doc.add_table(2, 2).cell(1, 1).text = "表格"
        doc.add_heading("第三节", 1)
        doc.add_paragraph("正文二")
        doc.sections[0].footer.paragraphs[0].text = "保留页脚"
        doc.save(path)
        result = self.edited_copy(path, "remove", "/body/p[1]")
        read = Document(result)
        self.assertEqual([p.text for p in read.paragraphs], ["保留段落 Important", "第三节", "正文二"])
        first = read.paragraphs[0]
        self.assertEqual(first.style.name, "Normal")
        self.assertEqual(first.alignment, WD_ALIGN_PARAGRAPH.RIGHT)
        self.assertEqual(first.paragraph_format.space_after, Pt(17))
        left, right = [r for r in first.runs if r.text]
        self.assertTrue(left.bold and right.italic)
        self.assertEqual(read.tables[0].cell(1, 1).text, "表格")
        self.assertEqual(read.sections[0].footer.paragraphs[0].text, "保留页脚")
        self.assertEqual(read.paragraphs[1].style.name, "Heading 1")
        if self.soffice:
            restored, pages = self.office_round_trip(result)
            self.assertIn("Important", " ".join(pages))
            self.assertNotIn("Remove this", " ".join(pages))
            doc = Document(restored)
            self.assertEqual([p.text for p in doc.paragraphs], [p.text for p in read.paragraphs])
            self.assertEqual(doc.tables[0].cell(1, 1).text, "表格")

    def test_workbook_formula_and_formatting(self):
        path = self.folder / "财务 中文.xlsx"
        book = Workbook()
        sheet = book.active
        sheet.title = "预算 2026"
        sheet.append(["类别", "预算", "执行", "差额"])
        sheet.append(["A", 1, 4, "=B2-C2"])
        sheet.append(["B", 2, 7, "=B3-C3"])
        sheet.merge_cells("B6:D6")
        sheet["B6"] = "不变"
        sheet["A10"] = datetime(2025, 3, 17)
        sheet["A10"].number_format = "yyyy-mm-dd"
        sheet.freeze_panes = "B2"
        sheet["A2"].comment = Comment("备注内容", "Team")
        sheet["B2"].number_format = "#,##0.00"
        sheet["B2"].font = Font(bold=True)
        sheet["C2"].fill = PatternFill("solid", fgColor="FF00DD11")
        sheet["F11"].hyperlink = "https://example.org/document?id=2"
        validation = DataValidation(type="whole", operator="between", formula1=0, formula2=99999)
        sheet.add_data_validation(validation)
        validation.add("B2:C3")
        sheet.add_table(Table(displayName="Budget_2026", ref="A1:D3"))
        book.create_sheet("留档")["A1"] = "隐藏"
        book["留档"].sheet_state = "hidden"
        book.save(path)
        result = self.edited_copy(
            path,
            "batch",
            steps=[
                {"set": "/sheet[1]/C3:B2", "props": {"values": [[760, 688], [825, 701]]}},
                {"get": "/sheet[1]/B2:D3"},
            ],
        )
        saved = load_workbook(result)
        s = saved.worksheets[0]
        values = load_workbook(result, data_only=True).worksheets[0]
        self.assertEqual(
            [[c.value for c in row] for row in s["B2:D3"]], [[760, 688, "=B2-C2"], [825, 701, "=B3-C3"]]
        )
        self.assertEqual([values["D2"].value, values["D3"].value], [72, 124])
        self.assertIn("B6:D6", s.merged_cells)
        self.assertEqual(s["B6"].value, "不变")
        self.assertEqual(s["A10"].value, datetime(2025, 3, 17))
        self.assertEqual(saved["留档"].sheet_state, "hidden")
        self.assertEqual(saved["留档"]["A1"].value, "隐藏")
        self.assertTrue(s["B2"].font.bold)
        self.assertEqual(s["B2"].number_format, "#,##0.00")
        self.assertEqual(s["C2"].fill.fgColor.rgb, "FF00DD11")
        self.assertEqual(s["F11"].hyperlink.target, "https://example.org/document?id=2")
        self.assertIn("备注内容", s["A2"].comment.text)
        self.assertEqual(s.freeze_panes, "B2")
        self.assertEqual(len(s.data_validations.dataValidation), 1)
        self.assertEqual(s.tables["Budget_2026"].ref, "A1:D3")
        if self.soffice:
            restored, pages = self.office_round_trip(result)
            sheet = load_workbook(restored, data_only=True).worksheets[0]
            self.assertEqual(
                [[c.value for c in row] for row in sheet["B2:D3"]],
                [[760, 688, 72], [825, 701, 124]],
            )
            self.assertEqual(load_workbook(restored).worksheets[0]["D3"].value, "=B3-C3")
            for value in ("72", "124"):
                self.assertIn(value, " ".join(pages))

    def test_slide_local_shape_id(self):
        path = self.folder / "发布 说明.pptx"
        doc = Presentation()
        first = doc.slides.add_slide(doc.slide_layouts[0])
        first.shapes.title.text = "Before"
        first.placeholders[1].text = "Subtitle 子标题"
        first.notes_slide.notes_text_frame.text = "自己的备注"
        second = doc.slides.add_slide(doc.slide_layouts[6])
        box = second.shapes.add_textbox(Inches(1), Inches(1), Inches(4), Inches(0.5))
        box.text_frame.text = "第二页"
        self.assertEqual(box.shape_id, first.shapes.title.shape_id)
        doc.save(path)
        address = "/slide[2]/shape[1]"
        detail = self.cli("get", path, address)["detail"]
        self.assertEqual(detail["text"]["paragraphs"][0]["runs"][0]["text"], "第二页")
        result = self.edited_copy(path, "set", address, "text=After 修改")
        read = Presentation(result)
        self.assertEqual(
            [[shape.text for shape in s.shapes if shape.has_text_frame] for s in read.slides],
            [["Before", "Subtitle 子标题"], ["After 修改"]],
        )
        self.assertIn("自己的备注", read.slides[0].notes_slide.notes_text_frame.text)
        if self.soffice:
            restored, pages = self.office_round_trip(result)
            self.assertEqual(len(pages), 2)
            self.assertIn("Before", pages[0])
            self.assertIn("After", pages[1])
            slides = Presentation(restored).slides
            self.assertEqual(len(slides), 2)
            for slide, expected in zip(slides, ("Before", "After 修改")):
                self.assertIn(expected, [s.text for s in slide.shapes if s.has_text_frame])

    def test_pdf_single_page_rotation(self):
        path = self.folder / "多页 合同.pdf"
        doc = canvas.Canvas(str(path), pagesize=(612, 792))
        for i in range(1, 4):
            doc.drawString(45, 640, f"Weave sample {i}")
            doc.showPage()
        doc.save()
        read = PdfReader(self.edited_copy(path, "set", "/page[2]", "rotate=90"))
        self.assertEqual([p.rotation for p in read.pages], [0, 90, 0])
        for i, page in enumerate(read.pages, 1):
            self.assertIn(f"Weave sample {i}", page.extract_text())

    def test_literal_import(self):
        path = self.folder / "orders.xlsx"
        self.cli("create", path)
        row = ["00123", "6222000000001234567", "2.500", "05.04.2026", "=1+1",
               "+A1", "-A1", "TRUE", "'keep", True, 123.75, None, "单\n号"]
        self.cli("set", path, "/Sheet1/M1:A1", "values:=" + json.dumps([row]), "literal=true")
        self.cli("set", path, "/Sheet1/A2", "text=0000042", "bold=true")
        self.cli("set", path, "/Sheet1/B2", "value==K1*2")
        sheet = load_workbook(path).active
        self.assertEqual([c.value for c in sheet[1]], row)
        for cell, source in zip(sheet[1], row):
            if isinstance(source, str):
                self.assertEqual(cell.data_type, "s", cell.coordinate)
        self.assertTrue(sheet["M1"].alignment.wrap_text)
        self.assertEqual(sheet["A2"].value, "0000042")
        self.assertTrue(sheet["A2"].font.bold)
        self.assertEqual(sheet["B2"].value, "=K1*2")
        self.assertEqual(load_workbook(path, data_only=True).active["B2"].value, 247.5)
        if self.soffice:
            restored, _ = self.office_round_trip(path)
            # Calc may store a boolean as =TRUE(). Its cached value must still be a boolean.
            values = load_workbook(restored, data_only=True).active
            self.assertEqual([c.value for c in values[1]], row)
            self.assertIs(values["J1"].value, True)
            self.assertEqual(values["B2"].value, 247.5)
            for cell, source in zip(load_workbook(restored).active[1], row):
                if isinstance(source, str):
                    self.assertEqual(cell.data_type, "s", cell.coordinate)

    def test_cli_boundaries(self):
        path = self.folder / "budget.xlsx"
        self.cli("create", path)
        self.cli("set", path, "/Sheet1/A1", "values:=[[1,2,3],[4,5,6],[7,8,9]]")
        original = path.read_bytes()
        with self.subTest("reverse"):
            self.cli("set", path, "/Sheet1/B2:A1", "values:=[[11,12],[21,22]]")
            sheet = load_workbook(path).active
            self.assertEqual(
                [[c.value for c in row] for row in sheet["A1:C3"]],
                [[11, 12, 3], [21, 22, 6], [7, 8, 9]],
            )
        for args in [
            ("A1:B1", "values:=[[100,200,300]]"),
            ("XFD1048576", "values:=[[1,2]]"),
            ("XFD1048576", "values:=[[1],[2]]"),
            ("A1", "value=dry", "--password", "--dry-run"),
            ("A1", "value=first", "value=second"),
            ("B1", "values:=[[],[1]]"),
            ("B1", "values:=[[{}]]"),
        ]:
            with self.subTest(args=args):
                path.write_bytes(original)
                self.cli("set", path, "/Sheet1/" + args[0], *args[1:], success=False)
                self.assertEqual(path.read_bytes(), original)
        for steps in [
            b'[{"remove":"/Sheet1/A1","if":false}]',
            rb'[{"set":"/Sheet1/A1","props":{"value":11,"val\u0075e":22}}]',
        ]:
            with self.subTest(steps=steps):
                path.write_bytes(original)
                self.cli("batch", path, stdin=steps, success=False)
                self.assertEqual(path.read_bytes(), original)
        if os.name == "posix":
            with self.subTest("copy alias"):
                path.write_bytes(original)
                alias = self.folder / "alias.xlsx"
                target = self.folder / "other.txt"
                target.write_bytes(b"private")
                alias.symlink_to(target)
                self.cli("set", path, "/Sheet1/A1", "value=other", "--out", alias, success=False)
                self.assertEqual(target.read_bytes(), b"private")
                self.assertEqual(path.read_bytes(), original)

    def test_cli_text_encodings(self):
        path = self.folder / "note.txt"
        for encoding, bom, text in [
            ("utf-16-le", b"\xff\xfe", "第一行\n第二行\n"),
            ("utf-16-be", b"\xfe\xff", "第一行\r\n第二行\r\n"),
            ("gbk", b"", "第一行\n下一行"),
            ("utf-8-sig", b"", "Alpha\nBeta\r\nLast\rEnd"),
        ]:
            with self.subTest(encoding=encoding):
                path.write_bytes(bom + text.encode(encoding))
                self.cli("set", path, "/body/p[1]", "text=更新")
                expected = text.replace("第一行", "更新", 1).replace("Alpha", "更新", 1)
                self.assertEqual(path.read_bytes(), bom + expected.encode(encoding))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    parser.add_argument("--soffice", type=Path, help="also render and convert using LibreOffice")
    args = parser.parse_args()
    Documents.binary = args.executable.resolve(strict=True)
    if args.soffice:
        Documents.soffice = args.soffice.resolve(strict=True)
    unittest.main(argv=["check-interop"], verbosity=2)

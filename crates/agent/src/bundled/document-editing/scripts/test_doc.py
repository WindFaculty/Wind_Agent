"""python test_doc.py — sample files are built here; python-docx/pptx/pypdf tests skip if missing."""
import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import doc  # noqa: E402

CT = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/calcChain.xml" ContentType="x"/></Types>"""
BOOK = f"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="{doc.S}" xmlns:r="{doc.R}"><sheets><sheet name="Bảng" sheetId="1" r:id="rId1"/></sheets></workbook>"""
RELS = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="w" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="c" Target="calcChain.xml"/></Relationships>"""
SHEET = f"""<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="{doc.S}"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="C1" s="3"><v>5</v></c></row><row r="3"><c r="A3"><f>C1*2</f><v>10</v></c></row></sheetData></worksheet>"""
SHARED = f'<sst xmlns="{doc.S}"><si><t>Tên</t></si></sst>'


class Base(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)

    def xlsx(self):
        path = self.dir / "a.xlsx"
        with zipfile.ZipFile(path, "w") as z:
            for name, data in (("[Content_Types].xml", CT), ("xl/workbook.xml", BOOK),
                               ("xl/_rels/workbook.xml.rels", RELS), ("xl/worksheets/sheet1.xml", SHEET),
                               ("xl/sharedStrings.xml", SHARED), ("xl/calcChain.xml", "<calcChain/>"),
                               ("xl/media/x.bin", "\0\1\2")):
                z.writestr(name, data)
        return path


class Xlsx(Base):
    def test_set_cells_keeps_style_order_and_other_parts(self):
        source, out = self.xlsx(), self.dir / "b.xlsx"
        original = source.read_bytes()
        doc.edit(source, [{"op": "set_cell", "cell": "C1", "value": 7},
                          {"op": "set_cell", "cell": "B1", "value": " Giá "},
                          {"op": "set_cell", "cell": "B2", "formula": "=C1+1"}], out)
        self.assertEqual(source.read_bytes(), original)
        units = doc.units_of(out)
        self.assertEqual((units["Bảng!C1"], units["Bảng!B1"], units["Bảng!B2"], units["Bảng!A1"]),
                         ("7", " Giá ", "=C1+1", "Tên"))
        with zipfile.ZipFile(out) as z:
            sheet = z.read("xl/worksheets/sheet1.xml").decode()
            self.assertIn('s="3"', sheet)
            self.assertLess(sheet.index('r="A1"'), sheet.index('r="B1"'))
            self.assertLess(sheet.index('r="B1"'), sheet.index('r="C1"'))
            self.assertLess(sheet.index('r="2"'), sheet.index('r="3"'))
            self.assertIn('fullCalcOnLoad="1"', z.read("xl/workbook.xml").decode())
            self.assertNotIn("xl/calcChain.xml", z.namelist())
            self.assertNotIn("calcChain", z.read("[Content_Types].xml").decode())
            self.assertEqual(z.read("xl/media/x.bin"), b"\0\1\2")

    def test_refusals_leave_no_output(self):
        source, out = self.xlsx(), self.dir / "b.xlsx"
        for ops in ([{"op": "set_cell", "cell": "1A", "value": 1}],
                    [{"op": "set_cell", "sheet": "x", "cell": "A1", "value": 1}],
                    [{"op": "set_cell", "cell": "A1"}], []):
            with self.assertRaises(doc.DocError):
                doc.edit(source, ops, out)
        self.assertEqual(sorted(p.name for p in self.dir.iterdir()), ["a.xlsx"])
        with self.assertRaises(doc.DocError):
            doc.edit(source, [{"op": "set_cell", "cell": "A1", "value": 1}], source)

    def test_cli_reports_errors_as_json(self):
        out = io.StringIO()
        out.reconfigure = lambda **_: None
        with contextlib.redirect_stdout(out):
            code = doc.main(["inspect", str(self.dir / "missing.docx")])
        self.assertEqual(code, 1)
        self.assertFalse(json.loads(out.getvalue())["ok"])

    def test_root_confines_every_path_through_links(self):
        root, outside = self.dir / "ws", self.dir / "outside"
        root.mkdir()
        outside.mkdir()
        book = self.xlsx()
        (root / "in.xlsx").write_bytes(book.read_bytes())
        (outside / "o.xlsx").write_bytes(book.read_bytes())
        link = root / "link"
        if os.name == "nt":
            import _winapi
            _winapi.CreateJunction(str(outside), str(link))
        else:
            link.symlink_to(outside)
        ops = root / "ops.json"
        ops.write_text(json.dumps([{"op": "set_cell", "sheet": "Bảng", "cell": "B1", "value": 1}]), encoding="utf-8")

        def run(*args):
            out = io.StringIO()
            out.reconfigure = lambda **_: None
            with contextlib.redirect_stdout(out):
                code = doc.main(["--root", str(root), *map(str, args)])
            return code, out.getvalue()

        self.addCleanup(doc.set_root, None)
        for args in (("inspect", link / "o.xlsx"), ("inspect", book), ("edit", link / "o.xlsx", ops, root / "r.xlsx"),
                     ("edit", root / "in.xlsx", ops, link / "r.xlsx"), ("edit", root / "in.xlsx", ops, book.with_name("r.xlsx"))):
            code, out = run(*args)
            self.assertEqual(code, 1, args)
            self.assertIn("ngoài workspace", out)
        with self.assertRaisesRegex(doc.DocError, "ngoài workspace"):
            doc.appended(str(link / "o.pdf"))
        self.assertEqual([p.name for p in outside.iterdir()], ["o.xlsx"])
        self.assertEqual(run("edit", root / "in.xlsx", ops, root / "ok.xlsx")[0], 0)


WORD = (f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\r\n<w:document xmlns:w="{doc.W}" '
        'xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" '
        'xmlns:w14="urn:w14" mc:Ignorable="w14">'
        "<w:body><w:p w14:paraId='1A'><w:r><w:rPr><w:b/></w:rPr><w:t>Xin ch</w:t></w:r><w:proofErr w:type=\"x\"/>"
        '<w:r><w:t>ào bạn</w:t></w:r></w:p><w:p><w:r><w:t/></w:r><w:r><w:t>aaa &amp; &#7879;</w:t></w:r></w:p>'
        "</w:body></w:document>")


class Bytes(Base):
    """Everything an edit does not touch stays byte for byte."""

    def docx(self, xml=WORD, extra=()):
        path = self.dir / "w.docx"
        with zipfile.ZipFile(path, "w") as z:
            z.writestr("word/document.xml", xml)
            for name, data in extra:
                z.writestr(name, data)
        return path

    def part(self, path):
        with zipfile.ZipFile(path) as z:
            return z.read("word/document.xml").decode()

    def test_split_runs_prefixes_and_ignorable_survive(self):
        out = self.dir / "o.docx"
        doc.edit(self.docx(), [{"op": "replace_text", "paragraph": 0, "find": "chào", "replace": "tạm <biệt>"}], out)
        expected = WORD.replace("<w:t>Xin ch</w:t>", "<w:t>Xin tạm &lt;biệt&gt;</w:t>")
        expected = expected.replace("<w:t>ào bạn</w:t>", '<w:t xml:space="preserve"> bạn</w:t>')
        self.assertEqual(self.part(out), expected)

    def test_self_closing_run_gets_text(self):
        out = self.dir / "o.docx"
        doc.edit(self.docx(), [{"op": "set_paragraph", "paragraph": 1, "text": " mới "}], out)
        expected = WORD.replace("<w:t/>", '<w:t xml:space="preserve"> mới </w:t>')
        expected = expected.replace("<w:t>aaa &amp; &#7879;</w:t>", "<w:t></w:t>")
        self.assertEqual(self.part(out), expected)

    def test_missing_or_ambiguous_match_is_refused(self):
        for find in ("không có", "aa", ""):
            with self.assertRaises(doc.DocError):
                doc.edit(self.docx(), [{"op": "replace_text", "paragraph": 1, "find": find, "replace": "x"}],
                         self.dir / "o.docx")
        self.assertFalse((self.dir / "o.docx").exists())

    def test_untrusted_input_is_refused(self):
        bomb = '<?xml version="1.0"?>' + " " * 5000 + '<!DOCTYPE a [<!ENTITY x "y">]><a>&x;</a>'
        for xml in (bomb, "<w:document>", WORD.encode("utf-16")):
            with self.assertRaises(doc.DocError):
                doc.units_of(self.docx(xml))
        with mock.patch.object(doc, "MAX_TOTAL_BYTES", 1000), self.assertRaises(doc.DocError):
            doc.units_of(self.docx(extra=[("word/media/a.bin", "0" * 2000)]))


class Docx(Base):
    def setUp(self):
        super().setUp()
        try:
            import docx
        except ImportError:
            self.skipTest("python-docx not installed")
        d = docx.Document()
        p = d.add_paragraph("Kính gửi ")
        p.add_run("anh ").bold = True
        p.add_run("Nam, hẹn thứ Hai.")
        d.add_table(rows=1, cols=1).cell(0, 0).text = "Ô giữ nguyên"
        d.sections[0].header.paragraphs[0].text = "Đầu trang"
        self.source = self.dir / "a.docx"
        d.save(self.source)

    def test_replace_across_runs(self):
        import docx
        out = self.dir / "b.docx"
        doc.edit(self.source, [{"op": "replace_text", "paragraph": 0, "find": "anh Nam", "replace": "chị Lan"}], out)
        result = docx.Document(out)
        p = result.paragraphs[0]
        self.assertEqual(p.text, "Kính gửi chị Lan, hẹn thứ Hai.")
        self.assertEqual([(r.text, bool(r.bold)) for r in p.runs],
                         [("Kính gửi ", False), ("chị Lan", True), (", hẹn thứ Hai.", False)])
        self.assertEqual(result.tables[0].cell(0, 0).text, "Ô giữ nguyên")
        self.assertEqual(result.sections[0].header.paragraphs[0].text, "Đầu trang")

    def test_ambiguous_find_is_refused(self):
        with self.assertRaises(doc.DocError):
            doc.edit(self.source, [{"op": "replace_text", "paragraph": 0, "find": "h", "replace": "x"}],
                     self.dir / "b.docx")


class Pptx(Base):
    def test_set_paragraph(self):
        try:
            import pptx
        except ImportError:
            self.skipTest("python-pptx not installed")
        deck = pptx.Presentation()
        for title in ("Quý 3", "Quý 4"):
            deck.slides.add_slide(deck.slide_layouts[0]).shapes.title.text = title
        source, out = self.dir / "a.pptx", self.dir / "b.pptx"
        deck.save(source)
        doc.edit(source, [{"op": "set_paragraph", "part": "ppt/slides/slide2.xml", "paragraph": 0,
                           "text": "Quý 4 (dự báo)"}], out)
        self.assertEqual([s.shapes.title.text for s in pptx.Presentation(out).slides], ["Quý 3", "Quý 4 (dự báo)"])


class Pdf(Base):
    def test_split_rotate_join(self):
        try:
            import pypdf
            from reportlab.pdfgen import canvas
        except ImportError:
            self.skipTest("pypdf/reportlab not installed")
        source, out = self.dir / "a.pdf", self.dir / "b.pdf"
        c = canvas.Canvas(str(source))
        for text in ("one", "two", "three"):
            c.drawString(72, 720, text)
            c.showPage()
        c.save()
        doc.edit(source, [{"op": "delete_pages", "pages": [2]}, {"op": "rotate_page", "page": 1, "degrees": 90},
                          {"op": "append", "file": str(source)}], out)
        with self.assertRaises(doc.DocError):
            doc.edit(source, [{"op": "replace_text", "find": "one", "replace": "1"}], self.dir / "c.pdf")
        doc.edit(source, [{"op": "keep_pages", "pages": [3]}], self.dir / "d.pdf")
        self.assertEqual(len(pypdf.PdfReader(self.dir / "d.pdf").pages), 1)
        reader = pypdf.PdfReader(out)
        self.assertEqual([p.extract_text().strip() for p in reader.pages], ["one", "three", "one", "two", "three"])
        self.assertEqual(reader.pages[0].rotation, 90)


if __name__ == "__main__":
    unittest.main()

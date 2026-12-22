"""Inspect and edit docx, xlsx, pptx and pdf files without disturbing what was not asked for.

  python doc.py inspect FILE [--match TEXT] [--limit N]
  python doc.py edit FILE OPS.json OUT

OOXML files need only the standard library. Edits are spliced into the XML bytes, so everything an
operation does not touch (namespace prefixes, mc:Ignorable, other zip entries) is copied byte for
byte. PDF needs pypdf. Input is treated as untrusted. The source is never modified, OUT must not
exist, and it is created only after the result has been re-read and checked.
"""
from __future__ import annotations

import argparse
import contextlib
import json
import os
import posixpath
import re
import shutil
import sys
import zipfile
from pathlib import Path
from xml.parsers import expat
from xml.sax.saxutils import escape, quoteattr

MAX_PART_BYTES = 100 * 1024 * 1024
MAX_TOTAL_BYTES = 300 * 1024 * 1024  # all entries, unpacked
MAX_ENTRIES = 5000
MAX_PDF_BYTES = 200 * 1024 * 1024
W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
A = "http://schemas.openxmlformats.org/drawingml/2006/main"
S = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
R = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
TEXT_PARTS = {".docx": r"word/(document|header\d*|footer\d*|footnotes|endnotes)\.xml",
              ".pptx": r"ppt/(slides/slide|notesSlides/notesSlide)\d+\.xml"}
CELL = re.compile(r"^([A-Z]{1,3})([1-9]\d{0,6})$")


class DocError(Exception):
    pass


ROOT: str | None = None  # set by --root: nothing outside it is read or written


def confine(path) -> None:
    """Refuse a path that leaves ROOT once symlinks and junctions are followed."""
    if ROOT is None:
        return
    real = os.path.normcase(os.path.realpath(path))
    if real != ROOT and not real.startswith(ROOT.rstrip(os.sep) + os.sep):
        raise DocError(f"Đường dẫn nằm ngoài workspace: {path}")


def set_root(root) -> None:
    global ROOT
    ROOT = None if root is None else os.path.normcase(os.path.realpath(root))


# ---------------------------------------------------------------- package and XML

def read_package(path: Path) -> dict[str, tuple[zipfile.ZipInfo, bytes]]:
    try:
        with zipfile.ZipFile(path) as z:
            infos = z.infolist()
            if (len(infos) > MAX_ENTRIES or any(i.file_size > MAX_PART_BYTES for i in infos)
                    or sum(i.file_size for i in infos) > MAX_TOTAL_BYTES):
                raise DocError("Tệp giải nén quá lớn, không xử lý.")
            if len({i.filename for i in infos}) != len(infos):
                raise DocError("Tệp có mục trùng tên, không xử lý.")
            return {i.filename: (i, z.read(i)) for i in infos}
    except zipfile.BadZipFile:
        raise DocError("Không đọc được: không phải tệp docx/xlsx/pptx hợp lệ.") from None


class Node:
    """An element and where it sits in the bytes: <start ... open_end> ... <close_start ... end>."""

    def __init__(self, qname, attrs, parent, start):
        self.qname, self.attrs, self.parent, self.start = qname, attrs, parent, start
        self.children: list[Node] = []
        self.text = ""
        self.scope = dict(parent.scope) if parent else {}
        for key, value in attrs.items():
            if key == "xmlns":
                self.scope[""] = value
            elif key.startswith("xmlns:"):
                self.scope[key[6:]] = value
        prefix, _, local = qname.rpartition(":")
        self.prefix, self.local, self.ns = prefix, local, self.scope.get(prefix, "")

    def name(self, local: str) -> str:
        """A tag name in the same prefix as this element."""
        return f"{self.prefix}:{local}" if self.prefix else local

    def iter(self, ns: str, local: str):
        for c in self.children:
            if c.ns == ns and c.local == local:
                yield c
            yield from c.iter(ns, local)

    def all(self, local: str) -> list:
        return [c for c in self.children if c.local == local]

    def first(self, local: str):
        return next((c for c in self.children if c.local == local), None)


def _start_tag_end(data: bytes, start: int) -> int:
    quote = None
    for i in range(start, len(data)):
        c = data[i:i + 1]
        if quote:
            quote = None if c == quote else quote
        elif c in (b'"', b"'"):
            quote = c
        elif c == b">":
            return i + 1
    raise DocError("XML bị cắt cụt.")


def parse(data: bytes) -> Node:
    if data[:2] in (b"\xff\xfe", b"\xfe\xff") or re.match(rb"(\xef\xbb\xbf)?<\?xml[^>]*encoding=[\"'](?!utf-8)",
                                                           data, re.I):
        raise DocError("Chỉ xử lý XML mã hóa UTF-8.")
    parser = expat.ParserCreate()
    stack: list[Node] = []
    root: list[Node] = []

    def refuse(*_):
        raise DocError("XML có DTD hoặc entity, không xử lý.")

    def start(qname, attrs):
        node = Node(qname, attrs, stack[-1] if stack else None, parser.CurrentByteIndex)
        node.open_end = _start_tag_end(data, node.start)
        (stack[-1].children if stack else root).append(node)
        stack.append(node)

    def end(_):
        node = stack.pop()
        if data[node.open_end - 2:node.open_end] == b"/>":
            node.close_start = node.end = node.open_end
        else:
            node.close_start = parser.CurrentByteIndex
            node.end = data.index(b">", node.close_start) + 1

    def characters(text):
        stack[-1].text += text

    parser.StartDoctypeDeclHandler = parser.EntityDeclHandler = refuse
    parser.StartElementHandler, parser.EndElementHandler = start, end
    parser.CharacterDataHandler = characters
    try:
        parser.Parse(data, True)
    except expat.ExpatError as e:
        raise DocError(f"XML hỏng: {e}") from None
    return root[0]


def splice(data: bytes, edits: list[tuple[int, int, bytes]]) -> bytes:
    for start, end, new in sorted(edits, reverse=True):
        data = data[:start] + new + data[end:]
    return data


def inner(data: bytes, node: Node, content: str) -> tuple[int, int, bytes]:
    """An edit that puts `content` (already XML) inside `node`, opening a self-closing tag if needed."""
    if node.open_end == node.end and data[node.end - 2:node.end] == b"/>":
        opened = data[node.start:node.end - 2].rstrip() + b">"
        return node.start, node.end, opened + content.encode() + f"</{node.qname}>".encode()
    return node.open_end, node.close_start, content.encode()


def xml_text(text: str) -> str:
    if re.search("[\x00-\x08\x0b\x0c\x0e-\x1f\ud800-\udfff\ufffe\uffff]", text):
        raise DocError("Chuỗi mới có ký tự điều khiển không ghi được vào XML.")
    return escape(text).replace("\r", "&#13;")


def set_attribute(data: bytes, node: Node, name: str, value: str) -> tuple[int, int, bytes]:
    """An edit that sets one attribute in the start tag, leaving the others as written."""
    tag = data[node.start:node.open_end]
    new = f"{name}={quoteattr(value)}".encode()
    pattern = rb"(?<=\s)" + re.escape(name.encode()) + rb"\s*=\s*(\"[^\"]*\"|'[^']*')"
    if re.search(pattern, tag):
        return node.start, node.open_end, re.sub(pattern, lambda _: new, tag, count=1)
    cut = node.open_end - (2 if tag.endswith(b"/>") else 1)
    return cut, cut, b" " + new


def natural(name: str):
    return [int(x) if x.isdigit() else x for x in re.split(r"(\d+)", name)]


# ---------------------------------------------------------------- docx / pptx

def text_nodes(paragraph: Node) -> list[Node]:
    """The w:t / a:t elements that belong to this paragraph, not to one nested inside it."""
    out = []
    for t in paragraph.iter(paragraph.ns, "t"):
        parent = t.parent
        while not (parent.ns == paragraph.ns and parent.local == "p"):
            parent = parent.parent
        if parent is paragraph:
            out.append(t)
    return out


def replaced(texts: list[str], find: str, replace: str) -> list[str]:
    """Replaces one occurrence across runs; the new text takes the formatting of the first run of the match."""
    joined = "".join(texts)
    found = len(re.findall(f"(?={re.escape(find)})", joined)) if find else 0
    if found != 1:
        raise DocError(f"Chuỗi cần thay xuất hiện {found} lần trong đoạn (cần đúng 1): {find!r}")
    start = joined.index(find)
    end, offset, out = start + len(find), 0, []
    for text in texts:
        lo, hi = offset, offset + len(text)
        offset = hi
        if hi <= start or lo >= end:
            out.append(text)
            continue
        head = text[:start - lo] + replace if lo <= start else ""
        out.append(head + (text[end - lo:] if hi > end else ""))
    return out


class TextDocument:
    def __init__(self, parts: dict, suffix: str):
        self.parts, self.ns = parts, W if suffix == ".docx" else A
        self.names = sorted((n for n in parts if re.fullmatch(TEXT_PARTS[suffix], n)), key=natural)
        if not self.names:
            raise DocError("Tệp không có phần văn bản.")
        self.changed: dict[str, bytes] = {}

    def data(self, name: str) -> bytes:
        return self.changed.get(name, self.parts[name][1])

    def paragraphs(self, name: str) -> list[Node]:
        if name not in self.names:
            raise DocError(f"Không có phần {name!r}. Các phần: {self.names}")
        return list(parse(self.data(name)).iter(self.ns, "p"))

    def units(self) -> dict[str, str]:
        return {f"{name}#{i}": "".join(t.text for t in text_nodes(p))
                for name in self.names for i, p in enumerate(self.paragraphs(name))}

    def apply(self, op: dict) -> tuple[str, str]:
        name = op.get("part") or ("word/document.xml" if self.ns == W else self.names[0])
        all_p = self.paragraphs(name)
        index = op.get("paragraph")
        if not isinstance(index, int) or not 0 <= index < len(all_p):
            raise DocError(f"paragraph phải trong khoảng 0..{len(all_p) - 1} của {name}")
        nodes = text_nodes(all_p[index])
        if not nodes:
            raise DocError(f"Đoạn {index} không có chữ để sửa.")
        texts = [n.text for n in nodes]
        if op["op"] == "replace_text":
            new = replaced(texts, op["find"], op["replace"])
        elif op["op"] == "set_paragraph":
            new = [op["text"]] + [""] * (len(nodes) - 1)
        else:
            raise DocError(f"Thao tác không hỗ trợ: {op['op']}")
        data, edits = self.data(name), []
        for node, old, text in zip(nodes, texts, new):
            if old == text:
                continue
            keep_space = self.ns == W and text != text.strip() and node.attrs.get("xml:space") != "preserve"
            edit = inner(data, node, xml_text(text))
            if keep_space and edit[0] == node.start:  # was self-closing: add the attribute to the new tag
                edit = (edit[0], edit[1], edit[2].replace(b">", b' xml:space="preserve">', 1))
            elif keep_space:
                edits.append(set_attribute(data, node, "xml:space", "preserve"))
            edits.append(edit)
        self.changed[name] = splice(data, edits)
        return f"{name}#{index}", "".join(new)

    def changed_parts(self) -> dict[str, bytes]:
        return self.changed


# ---------------------------------------------------------------- xlsx

def column_number(letters: str) -> int:
    n = 0
    for c in letters:
        n = n * 26 + ord(c) - 64
    return n


def split_ref(ref: str) -> tuple[int, int]:
    match = CELL.match(ref)
    if not match:
        raise DocError(f"Địa chỉ ô không hợp lệ: {ref!r}")
    return column_number(match.group(1)), int(match.group(2))


class Workbook:
    def __init__(self, parts: dict):
        self.parts = parts
        self.changed: dict[str, bytes] = {}
        self.removed: set[str] = set()
        for required in ("xl/workbook.xml", "xl/_rels/workbook.xml.rels"):
            if required not in parts:
                raise DocError("Tệp xlsx thiếu workbook.")
        rels = {n.attrs.get("Id"): n.attrs.get("Target")
                for n in parse(self.data("xl/_rels/workbook.xml.rels")).children}
        book = parse(self.data("xl/workbook.xml"))
        self.sheets = {}
        for sheet in book.iter(S, "sheet"):
            rid = next(v for k, v in sheet.attrs.items() if k.endswith(":id") and sheet.scope.get(k[:-3]) == R)
            target = rels[rid]
            self.sheets[sheet.attrs["name"]] = (
                target.lstrip("/") if target.startswith("/") else posixpath.normpath("xl/" + target))
        self.shared = []
        if "xl/sharedStrings.xml" in parts:
            for si in parse(self.data("xl/sharedStrings.xml")).iter(S, "si"):
                self.shared.append("".join(t.text for t in si.iter(S, "t")))
        self.formulas_touched = self.values_touched = False

    def data(self, name: str) -> bytes:
        return self.changed.get(name, self.parts[name][1])

    def value(self, c: Node) -> str:
        if (f := c.first("f")) is not None:
            return "=" + f.text
        kind = c.attrs.get("t")
        if kind == "inlineStr":
            return "".join(t.text for t in c.iter(S, "t"))
        v = c.first("v")
        if v is None:
            return ""
        if kind == "s":
            return self.shared[int(v.text)]
        if kind == "b":
            return "TRUE" if v.text == "1" else "FALSE"
        return v.text

    def units(self) -> dict[str, str]:
        out = {}
        for sheet, part in self.sheets.items():
            for c in parse(self.data(part)).iter(S, "c"):
                if text := self.value(c):
                    out[f"{sheet}!{c.attrs.get('r')}"] = text
        return out

    def apply(self, op: dict) -> tuple[str, str]:
        if op["op"] != "set_cell":
            raise DocError(f"Thao tác không hỗ trợ: {op['op']}")
        sheet = op.get("sheet") or next(iter(self.sheets))
        if sheet not in self.sheets:
            raise DocError(f"Không có sheet {sheet!r}. Các sheet: {list(self.sheets)}")
        part, ref = self.sheets[sheet], op["cell"]
        col, row_number = split_ref(ref)
        formula, value = op.get("formula"), op.get("value")
        if (formula is None) == ("value" not in op):
            raise DocError("set_cell cần đúng một trong value hoặc formula.")
        data = self.data(part)
        sheet_data = next(parse(data).iter(S, "sheetData"))
        rows = sheet_data.all("row")
        if any("r" not in r.attrs or any("r" not in c.attrs for c in r.all("c")) for r in rows):
            raise DocError("Sheet thiếu địa chỉ hàng/ô, không sửa được.")
        row = next((r for r in rows if int(r.attrs["r"]) == row_number), None)
        cell = next((c for c in row.all("c") if c.attrs["r"] == ref), None) if row else None
        old = cell.first("f") if cell else None
        if old is not None and ("ref" in old.attrs):
            raise DocError(f"Ô {ref} là gốc của công thức dùng chung hoặc mảng, không sửa được.")

        tag = sheet_data.name
        kind, body = None, ""
        if formula is not None:
            formula = formula.removeprefix("=")
            body, expected = f"<{tag('f')}>{xml_text(formula)}</{tag('f')}>", "=" + formula
        elif value is None:
            expected = ""
        elif isinstance(value, bool):
            kind, body = "b", f"<{tag('v')}>{int(value)}</{tag('v')}>"
            expected = "TRUE" if value else "FALSE"
        elif isinstance(value, (int, float)):
            if value != value or value in (float("inf"), float("-inf")):
                raise DocError("Số không hữu hạn.")
            body, expected = f"<{tag('v')}>{value!r}</{tag('v')}>", repr(value)
        else:
            kind, expected = "inlineStr", str(value)
            space = ' xml:space="preserve"' if expected != expected.strip() else ""
            body = f"<{tag('is')}><{tag('t')}{space}>{xml_text(expected)}</{tag('t')}></{tag('is')}>"

        attrs = dict(cell.attrs) if cell else {"r": ref}
        attrs.pop("t", None)
        if kind:
            attrs["t"] = kind
        rendered = "".join(f" {k}={quoteattr(v)}" for k, v in attrs.items())
        new_cell = f"<{tag('c')}{rendered}>{body}</{tag('c')}>"

        if cell:
            edit = (cell.start, cell.end, new_cell.encode())
        elif row:
            after = next((c for c in row.all("c") if split_ref(c.attrs["r"])[0] > col), None)
            if after:
                edit = (after.start, after.start, new_cell.encode())
            elif row.all("c"):
                edit = (row.all("c")[-1].end,) * 2 + (new_cell.encode(),)
            else:
                edit = inner(data, row, new_cell)
        else:
            new_row = f'<{tag("row")} r="{row_number}">{new_cell}</{tag("row")}>'
            after = next((r for r in rows if int(r.attrs["r"]) > row_number), None)
            if after:
                edit = (after.start, after.start, new_row.encode())
            elif rows:
                edit = (rows[-1].end, rows[-1].end, new_row.encode())
            else:
                edit = inner(data, sheet_data, new_row)
        self.changed[part] = splice(data, [edit])
        self.formulas_touched |= old is not None or formula is not None
        self.values_touched = True
        return f"{sheet}!{ref}", expected

    def changed_parts(self) -> dict[str, bytes]:
        if self.values_touched:
            self.recalculate_on_open()
        if self.formulas_touched and "xl/calcChain.xml" in self.parts:
            self.drop_calc_chain()
        return self.changed

    def recalculate_on_open(self) -> None:
        """Cached results of formulas that depend on edited cells are stale."""
        if not any(next(parse(self.data(p)).iter(S, "f"), None) is not None for p in self.sheets.values()):
            return
        data = self.data("xl/workbook.xml")
        root = parse(data)
        calc = root.first("calcPr")
        if calc is not None:
            edit = set_attribute(data, calc, "fullCalcOnLoad", "1")
        else:
            later = ("oleSize", "customWorkbookViews", "pivotCaches", "extLst")
            after = next((c for c in root.children if c.local in later), None)
            at = after.start if after else root.close_start
            edit = (at, at, f'<{root.name("calcPr")} fullCalcOnLoad="1"/>'.encode())
        self.changed["xl/workbook.xml"] = splice(data, [edit])

    def drop_calc_chain(self) -> None:
        self.removed.add("xl/calcChain.xml")
        for part, attribute, value in (("xl/_rels/workbook.xml.rels", "Target", "calcChain.xml"),
                                       ("[Content_Types].xml", "PartName", "/xl/calcChain.xml")):
            data = self.data(part)
            edits = [(n.start, n.end, b"") for n in parse(data).children if n.attrs.get(attribute, "").endswith(value)]
            if edits:
                self.changed[part] = splice(data, edits)


def open_ooxml(parts: dict, suffix: str):
    return Workbook(parts) if suffix == ".xlsx" else TextDocument(parts, suffix)


def edit_ooxml(source: Path, ops: list, target: Path) -> list[str]:
    suffix = source.suffix.lower()
    parts = read_package(source)
    before = open_ooxml(parts, suffix).units()
    document = open_ooxml(parts, suffix)
    expected = dict(document.apply(op) for op in ops)
    changed = document.changed_parts()
    removed = getattr(document, "removed", set())
    with zipfile.ZipFile(target, "w") as z:
        for name, (info, data) in parts.items():
            if name not in removed:
                z.writestr(info, changed.get(name, data))
    written = read_package(target)
    for name, (_, data) in parts.items():
        if name not in changed and name not in removed and written[name][1] != data:
            raise DocError(f"Kiểm lại thất bại: phần {name} bị đổi ngoài ý muốn.")
    after = open_ooxml(written, suffix).units()
    for key in set(before) | set(after) | set(expected):
        want = expected[key] if key in expected else before.get(key, "")
        if after.get(key, "") != want:
            raise DocError(f"Kiểm lại thất bại tại {key}: {after.get(key, '')!r} khác {want!r}")
    return sorted(expected)


# ---------------------------------------------------------------- pdf

def pdf_reader(path: Path):
    try:
        import pypdf
    except ImportError:
        raise DocError("Thiếu pypdf. Không tự cài: hỏi người dùng, rồi cài vào một venv riêng.") from None
    if path.stat().st_size > MAX_PDF_BYTES:
        raise DocError("PDF quá lớn, không xử lý.")
    try:
        reader = pypdf.PdfReader(path)
        if reader.is_encrypted:
            raise DocError("PDF có mật khẩu, không xử lý.")
        len(reader.pages)
    except pypdf.errors.PyPdfError as e:
        raise DocError(f"PDF hỏng: {e}") from None
    return pypdf, reader


def pdf_units(path: Path) -> dict[str, str]:
    _, reader = pdf_reader(path)
    return {f"page#{i + 1}": page.extract_text() or "" for i, page in enumerate(reader.pages)}


def appended(name: str) -> Path:
    confine(name)
    return Path(name)


def edit_pdf(source: Path, ops: list, target: Path) -> list[str]:
    """Join, split, rotate. Text inside a page is never rewritten."""
    pypdf, reader = pdf_reader(source)
    writer = pypdf.PdfWriter()
    writer.append(reader)
    pages = [page.extract_text() or "" for page in reader.pages]
    done = []
    for op in ops:
        kind = op["op"]
        if kind == "rotate_page":
            if not 1 <= op["page"] <= len(pages) or op["degrees"] % 90:
                raise DocError("rotate_page: số trang ngoài phạm vi hoặc góc không chia hết cho 90.")
            writer.pages[op["page"] - 1].rotate(op["degrees"])
        elif kind in ("delete_pages", "keep_pages"):
            wanted = set(op["pages"])
            if not wanted or not wanted <= set(range(1, len(pages) + 1)):
                raise DocError(f"{kind}: số trang ngoài phạm vi 1..{len(pages)}.")
            drop = wanted if kind == "delete_pages" else set(range(1, len(pages) + 1)) - wanted
            if len(drop) == len(pages):
                raise DocError("Không thể xóa hết trang.")
            for n in sorted(drop, reverse=True):
                del writer.pages[n - 1]
                del pages[n - 1]
        elif kind == "append":
            _, other = pdf_reader(appended(op["file"]))
            writer.append(other)
            pages += [p.extract_text() or "" for p in other.pages]
        else:
            raise DocError(f"Thao tác không hỗ trợ: {kind} (PDF chỉ ghép, tách, xoay; không sửa chữ).")
        done.append(kind)
    with open(target, "wb") as f:
        writer.write(f)
    _, result = pdf_reader(target)
    if [p.extract_text() or "" for p in result.pages] != pages:
        raise DocError("Kiểm lại thất bại: số trang hoặc chữ trên trang không đúng.")
    return done


# ---------------------------------------------------------------- commands

@contextlib.contextmanager
def work_dir(parent):
    """A scratch directory that inherits the parent's permissions. tempfile's 0o700 directories
    (Python 3.12.4+ on Windows) cannot be written from WindAgent's restricted sandbox."""
    path = Path(parent) / f".work-{os.urandom(6).hex()}"
    path.mkdir()
    try:
        yield path
    finally:
        shutil.rmtree(path, ignore_errors=True)


def units_of(path: Path) -> dict[str, str]:
    suffix = path.suffix.lower()
    if suffix == ".pdf":
        return pdf_units(path)
    if suffix in (".docx", ".pptx", ".xlsx"):
        return open_ooxml(read_package(path), suffix).units()
    raise DocError("Chỉ hỗ trợ .docx, .xlsx, .pptx và .pdf.")


def edit(source: Path, ops: list, target: Path) -> list[str]:
    if target.exists():
        raise DocError(f"Tệp đích đã tồn tại, chọn tên khác: {target}")
    if source.suffix.lower() != target.suffix.lower():
        raise DocError("Tệp đích phải cùng đuôi với tệp nguồn.")
    if not ops:
        raise DocError("Không có thao tác nào.")
    units_of(source)  # rejects unsupported or broken input before anything is written
    with work_dir(target.parent) as tmp:
        staged = Path(tmp) / ("out" + target.suffix)
        done = (edit_pdf if source.suffix.lower() == ".pdf" else edit_ooxml)(source, ops, staged)
        os.rename(staged, target)  # fails rather than overwrites if the target appeared meanwhile
    return done


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(allow_abbrev=False)
    ap.add_argument("--root", help="refuse any path outside this directory")
    sub = ap.add_subparsers(dest="command", required=True)
    p = sub.add_parser("inspect")
    p.add_argument("file", type=Path)
    p.add_argument("--match", help="only units whose address or text contains this")
    p.add_argument("--limit", type=int, default=200)
    p = sub.add_parser("edit")
    p.add_argument("file", type=Path)
    p.add_argument("ops", type=Path)
    p.add_argument("out", type=Path)
    a = ap.parse_args(argv)
    sys.stdout.reconfigure(encoding="utf-8")
    try:
        set_root(a.root)
        confine(a.file)
        if a.command == "inspect":
            units = [(k, v) for k, v in units_of(a.file).items()
                     if v and (not a.match or a.match in k or a.match in v)]
            for key, text in units[:a.limit]:
                print(json.dumps({"at": key, "text": text[:300]}, ensure_ascii=False))
            if len(units) > a.limit:
                print(json.dumps({"truncated": len(units) - a.limit}))
        else:
            confine(a.ops)
            confine(a.out)
            ops = json.loads(a.ops.read_text(encoding="utf-8-sig"))
            done = edit(a.file, ops, a.out)
            print(json.dumps({"ok": True, "out": str(a.out), "changed": done}, ensure_ascii=False))
    except (DocError, OSError, ValueError, KeyError, TypeError) as e:
        print(json.dumps({"ok": False, "error": f"{type(e).__name__}: {e}"}, ensure_ascii=False))
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

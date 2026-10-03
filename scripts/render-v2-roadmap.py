#!/usr/bin/env python3
"""Render the WindAgent V2 roadmap from Markdown into the HTML deck.

The Markdown at ``docs/roadmap/WIND_AGENT_V2.md`` is the single source of truth.
This script produces ``wind_agent_v2_roadmap.html`` as a derived presentation
artifact: it is never edited by hand, and any change made only to the HTML is
lost on the next render.

The HTML is deliberately standalone -- no CDN, no fonts, no scripts. The deck is
opened offline from a repo path, and a presentation artifact that needs the
network to render is a presentation artifact that does not render.

Usage::

    python scripts/render-v2-roadmap.py            # write the HTML
    python scripts/render-v2-roadmap.py --check    # fail if stale (CI gate)
    python scripts/render-v2-roadmap.py --verify   # fail if the renderer loses content
    python scripts/render-v2-roadmap.py --output PATH   # write elsewhere

Design rules:

* deterministic: no timestamp, no randomness, stable ordering, so re-rendering
  an unchanged Markdown produces identical bytes;
* self-contained: inline CSS only, so the deck renders with no network;
* ``--check`` compares against the committed file instead of writing it.

``--check`` and ``--verify`` answer different questions and both are needed.
``--check`` asks "does the committed HTML match a fresh render?" -- which a
*broken* renderer passes trivially, because both sides carry the same defect.
An earlier version of this script silently dropped the first body row of every
table (``rows[2:]`` on a list whose separator was already filtered out); the
deck lost 12 rows and ``--check`` reported it up to date. ``--verify`` asks the
question ``--check`` is structurally blind to: does the rendered HTML still
contain every cell the Markdown has?
"""

from __future__ import annotations

import argparse
import html
import re
import sys
from pathlib import Path

SOURCE_RELATIVE = Path("docs/roadmap/WIND_AGENT_V2.md")
# The deck sits at the repo root, next to the tooling that produces it: it is a
# presentation artifact meant to be opened and read, not source. The Markdown
# is the source of truth and stays under `docs/` with the rest of the roadmap.
#
# This used to be `docs/roadmap/WIND_AGENT_V2.html`, because `.gitignore` then
# carried a blanket `/*.html` ban on root files. That ban is gone; the deck no
# longer needs to be hidden from version control to be regenerated from here.
OUTPUT_RELATIVE = Path("wind_agent_v2_roadmap.html")

# Presentation metadata, pinned here rather than in the Markdown so the body
# stays a pure document and the deck header stays stable across edits.
DECK_TITLE = "WindAgent V2 — Lộ trình brownfield"
DECK_SUBTITLE = "Nguồn sự thật: docs/roadmap/WIND_AGENT_V2.md · HTML là sản phẩm sinh ra"


class RenderError(Exception):
    """The Markdown source could not be rendered."""


def repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


# --- Markdown parsing -------------------------------------------------------
#
# A full Markdown parser is not worth a dependency for one document, and the
# subset below covers exactly what this roadmap uses. Anything unexpected is
# emitted as literal text rather than silently dropped, so an authoring mistake
# shows up in the deck instead of vanishing.

INLINE_CODE = re.compile(r"`([^`]+)`")
BOLD = re.compile(r"\*\*([^*]+)\*\*")
LINK = re.compile(r"\[([^\]]+)\]\(([^)]+)\)")


def render_inline(text: str, _depth: int = 0) -> str:
    """Escape, then apply the inline spans, using placeholders for the URLs.

    Escaping first and then un-escaping inside tags is the failure mode that
    produces `&lt;a href=...` in the output. Placeholders avoid it entirely.

    Links are resolved first, and a link label is rendered by recursion, so a
    label keeps its own code spans and bold. Placeholders are then unwound in a
    loop: `re.sub` does not rescan its own replacement text, so a single pass
    leaves the placeholders inside an already-stored anchor unresolved.
    """
    if _depth > 6:
        raise RenderError("inline nesting too deep: %s" % text[:60])
    stash: list[str] = []

    def hold(rendered: str) -> str:
        stash.append(rendered)
        return "\x00%d\x00" % (len(stash) - 1)

    def link(match: re.Match[str]) -> str:
        label, target = match.group(1), match.group(2)
        # A deck that fetches anything remote is no longer self-contained, so
        # an off-repo target degrades to plain text instead of a live link.
        inner = render_inline(label, _depth + 1)
        if "://" in target:
            return hold("<span class='ext'>%s</span>" % inner)
        return hold("<a href='%s'>%s</a>" % (html.escape(target, quote=True), inner))

    text = LINK.sub(link, text)
    text = INLINE_CODE.sub(lambda m: hold("<code>%s</code>" % html.escape(m.group(1))), text)
    text = BOLD.sub(lambda m: hold("<strong>%s</strong>" % html.escape(m.group(1))), text)
    text = html.escape(text)

    while "\x00" in text:
        text = re.sub(r"\x00(\d+)\x00", lambda m: stash[int(m.group(1))], text)
    return text


def split_table_row(line: str) -> list[str]:
    """Split a table row on unescaped pipes only.

    A cell may contain a literal `|`, written `\\|`. Splitting on every pipe
    cuts such a cell in two and leaves the trailing backtick unpaired, which
    shows up in the deck as a stray backtick and a truncated cell.
    """
    cells: list[str] = []
    current: list[str] = []
    index = 0
    while index < len(line):
        char = line[index]
        if char == "\\" and index + 1 < len(line) and line[index + 1] == "|":
            current.append("|")
            index += 2
            continue
        if char == "|":
            cells.append("".join(current))
            current = []
            index += 1
            continue
        current.append(char)
        index += 1
    cells.append("".join(current))
    return [cell.strip() for cell in cells]


def is_separator(line: str) -> bool:
    stripped = line.strip()
    if not stripped.startswith("|"):
        return False
    return all(re.fullmatch(r":?-{2,}:?", cell.strip())
               for cell in split_table_row(stripped.strip("|")))


def render_table(rows: list[list[str]], indent: str = "") -> list[str]:
    """Render an already separator-filtered table.

    `rows` holds the header followed by every body row. The separator was
    dropped by the caller, so there is nothing to skip here: indexing `rows[2:]`
    silently deleted the first body row of every table in the deck.
    """
    if not rows:
        return []
    header, body = rows[0], rows[1:]
    out = ["%s<table>" % indent, "%s<thead><tr>" % indent]
    out.extend("%s<th>%s</th>" % (indent, render_inline(cell)) for cell in header)
    out.append("%s</tr></thead>" % indent)
    out.append("%s<tbody>" % indent)
    for row in body:
        # Pad short rows: a table cell left empty in the source is a real gap,
        # not a rendering bug, and silently dropping the cell would hide it.
        cells = row + [""] * (len(header) - len(row))
        cells = cells[: len(header)]
        out.append("%s<tr>" % indent)
        for cell in cells:
            out.append("%s<td>%s</td>" % (indent, render_inline(cell)))
        out.append("%s</tr>" % indent)
    out.append("%s</tbody></table>" % indent)
    return out


def render_markdown(lines: list[str]) -> list[str]:
    out: list[str] = []
    index = 0
    in_list = False

    def close_list() -> None:
        nonlocal in_list
        if in_list:
            out.append("</ul>")
            in_list = False

    while index < len(lines):
        raw = lines[index].rstrip()
        stripped = raw.strip()

        if not stripped:
            close_list()
            index += 1
            continue

        # Fenced code: preserved verbatim, never rendered as Markdown.
        if stripped.startswith("```"):
            close_list()
            index += 1
            while index < len(lines) and not lines[index].strip().startswith("```"):
                out.append("<pre><code>%s</code></pre>" % html.escape(lines[index].rstrip()))
                index += 1
            index += 1
            continue

        if stripped.startswith("#"):
            close_list()
            level = len(stripped) - len(stripped.lstrip("#"))
            if level > 6:
                raise RenderError("heading deeper than h6 at line %d: %s" % (index + 1, stripped))
            out.append("<h%d>%s</h%d>" % (level, render_inline(stripped[level:].strip()), level))
            index += 1
            continue

        if is_separator(raw):
            # A separator with nothing above it means the source table is
            # malformed, not merely unusual. Rendering it as a header row would
            # put a row of dashes into the deck and hide the authoring mistake.
            raise RenderError("table separator with no header at line %d" % (index + 1))

        if stripped.startswith("|"):
            close_list()
            rows: list[list[str]] = []
            saw_separator = False
            while index < len(lines) and lines[index].strip().startswith("|"):
                if is_separator(lines[index]):
                    saw_separator = True
                else:
                    rows.append(split_table_row(lines[index]))
                index += 1
            if not saw_separator:
                # Without a separator row there is no way to tell the header
                # from the body, so the first data row would be promoted into
                # a heading. That invents structure the source does not have;
                # fail instead and let the author add the separator.
                raise RenderError("table without a separator row at line %d" % (index + 1))
            out.extend(render_table(rows))
            continue

        if stripped.startswith("- [ ] ") or stripped.startswith("- [x] ") or stripped.startswith("- "):
            if not in_list:
                out.append("<ul>")
                in_list = True
            if stripped.startswith("- [ ] "):
                body = stripped[6:]
                out.append("<li class='todo'>%s</li>" % render_inline(body))
            elif stripped.startswith("- [x] "):
                out.append("<li class='done'>%s</li>" % render_inline(stripped[6:]))
            else:
                out.append("<li>%s</li>" % render_inline(stripped[2:]))
            index += 1
            continue

        if stripped == "---":
            close_list()
            out.append("<hr>")
            index += 1
            continue

        if stripped.startswith(">"):
            # Consecutive `>` lines are one quote. Emitting one blockquote per
            # line turned a wrapped North Star into two side-by-side quotes.
            close_list()
            quoted: list[str] = []
            while index < len(lines) and lines[index].strip().startswith(">"):
                quoted.append(lines[index].strip().lstrip("> ").strip())
                index += 1
            out.append("<blockquote>%s</blockquote>"
                       % render_inline(" ".join(q for q in quoted if q)))
            continue

        # A paragraph is every consecutive non-blank, non-structural line.
        # Rendering one <p> per source line split hard-wrapped prose into
        # fragments and broke bold spans that straddle a line break.
        close_list()
        para: list[str] = []
        while index < len(lines):
            nxt = lines[index].strip()
            if not nxt:
                break
            if (nxt.startswith(("|", "#", ">", "- ", "```"))
                    or re.fullmatch(r'\|[\s:\-|]+\|', nxt)
                    or re.fullmatch(r'- \[[ x]\] .*', nxt)):
                break
            para.append(nxt)
            index += 1
        out.append("<p>%s</p>" % render_inline(" ".join(para)))

    close_list()
    return out


# --- Deck assembly ----------------------------------------------------------

CSS = """
:root {
  --bg: #12141a;
  --panel: #1a1d26;
  --panel-2: #21252f;
  --line: #2c313d;
  --text: #dfe3ec;
  --muted: #9aa3b5;
  --accent: #6ea8fe;
  --warn: #f0a35e;
  --todo: #7f8798;
  --done: #63c68a;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 0 0 64px;
  background: var(--bg);
  color: var(--text);
  font: 15px/1.65 "Segoe UI", system-ui, -apple-system, sans-serif;
}
.wrap { max-width: 1180px; margin: 0 auto; padding: 0 20px; }
header.masthead {
  border-bottom: 1px solid var(--line);
  background: linear-gradient(180deg, #171a22, #12141a);
  padding: 34px 0 26px;
  margin-bottom: 28px;
}
header.masthead h1 { margin: 0 0 6px; font-size: 27px; letter-spacing: .2px; }
header.masthead p { margin: 0; color: var(--muted); font-size: 13px; }
h1 { font-size: 24px; margin: 34px 0 12px; padding-bottom: 7px; border-bottom: 1px solid var(--line); }
h2 { font-size: 19px; margin: 30px 0 10px; color: var(--accent); }
h3 { font-size: 16px; margin: 22px 0 8px; color: var(--text); }
p { margin: 9px 0; }
ul { margin: 9px 0; padding-left: 22px; }
li { margin: 4px 0; }
li.todo::marker { color: var(--todo); }
li.done { color: var(--done); }
hr { border: 0; border-top: 1px solid var(--line); margin: 26px 0; }
blockquote {
  margin: 14px 0;
  padding: 11px 15px;
  border-left: 3px solid var(--warn);
  background: var(--panel);
  color: #f2e3d2;
  border-radius: 0 5px 5px 0;
}
code {
  background: var(--panel-2);
  color: #ffd9a8;
  padding: 1px 5px;
  border-radius: 4px;
  font-family: Consolas, "SF Mono", monospace;
  font-size: 13px;
}
pre {
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: 7px;
  padding: 12px 14px;
  overflow-x: auto;
}
pre code { background: none; color: var(--text); padding: 0; font-size: 12.5px; }
a { color: var(--accent); text-decoration: none; }
a:hover { text-decoration: underline; }
.ext { color: var(--muted); }
table {
  width: 100%;
  border-collapse: collapse;
  margin: 14px 0;
  background: var(--panel);
  border: 1px solid var(--line);
  border-radius: 7px;
  overflow: hidden;
  font-size: 13.5px;
}
th {
  text-align: left;
  padding: 9px 11px;
  background: var(--panel-2);
  color: var(--accent);
  font-weight: 600;
  border-bottom: 1px solid var(--line);
  white-space: nowrap;
}
td { padding: 8px 11px; border-bottom: 1px solid var(--line); vertical-align: top; }
tr:last-child td { border-bottom: 0; }
tr:nth-child(even) td { background: rgba(255,255,255,.018); }
footer {
  margin-top: 40px;
  padding-top: 16px;
  border-top: 1px solid var(--line);
  color: var(--muted);
  font-size: 12.5px;
}
"""

TEMPLATE = """<!DOCTYPE html>
<html lang="vi">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<style>{css}</style>
</head>
<body>
<header class="masthead"><div class="wrap">
<h1>{title}</h1>
<p>{subtitle}</p>
</div></header>
<main class="wrap">
{body}
</main>
<div class="wrap"><footer>
Sinh tự động bởi <code>scripts/render-v2-roadmap.py</code> từ
<code>docs/roadmap/WIND_AGENT_V2.md</code>. Sửa file Markdown, không sửa file này.
</footer></div>
</body>
</html>
"""


def render(source: Path) -> str:
    if not source.exists():
        raise RenderError("Markdown source not found: %s" % source)
    body = "\n".join(render_markdown(source.read_text(encoding="utf-8").splitlines()))
    return TEMPLATE.format(
        title=html.escape(DECK_TITLE),
        subtitle=html.escape(DECK_SUBTITLE),
        css=CSS,
        body=body,
    )


# --- Content verification ----------------------------------------------------
#
# Every count below is taken with the renderer's own functions, never with a
# regex over the Markdown. Regexes give false readings here: `[^*]` matches a
# newline, so a pattern applied to the whole file pairs a `**` at the end of
# one line with a `**` at the start of the next and invents emphasis that the
# author never wrote.

ENTITIES = (("&quot;", '"'), ("&#x27;", "'"), ("&lt;", "<"),
            ("&gt;", ">"), ("&amp;", "&"))


def _decode_entities(text: str) -> str:
    for entity, char in ENTITIES:
        text = text.replace(entity, char)
    return text


def _source_lines(markdown: str) -> tuple[list[str], int]:
    """Return prose lines (fences stripped) and the count of fenced body lines."""
    prose: list[str] = []
    fenced = 0
    in_fence = False
    for line in markdown.splitlines():
        if line.strip().startswith("```"):
            in_fence = not in_fence
            continue
        if in_fence:
            fenced += 1
        else:
            prose.append(line)
    return prose, fenced


def _table_rows(prose: list[str]) -> list[tuple[int, str]]:
    """Every table line that is not a separator, with its 1-based line number."""
    rows = []
    for index, line in enumerate(prose):
        stripped = line.strip()
        if not stripped.startswith("|") or is_separator(stripped):
            continue
        rows.append((index + 1, stripped))
    return rows


def verify(markdown: str, rendered: str) -> list[str]:
    """Return a list of content defects; empty means the deck lost nothing.

    Counts structural elements on both sides and then checks every table cell
    individually, because the counts agree while individual cells still go
    missing -- a renderer that drops one row from every table keeps the table
    count correct and only the cell sweep notices.
    """
    prose, fenced_lines = _source_lines(markdown)
    inline = render_inline("\n".join(prose))
    blocks = "\n".join(render_markdown(prose))

    # The deck template adds its own <h1> and the footer adds its own <code>
    # spans. Both are subtracted here so the numbers describe the Markdown.
    without_fences = re.sub(r"<pre><code>.*?</code></pre>", "", rendered, flags=re.S)
    footer = rendered[rendered.find("<footer>"):] if "<footer>" in rendered else ""

    rows = _table_rows(prose)
    checks = [
        ("link", len(re.findall(r"<a href='|class='ext'", inline)),
         len(re.findall(r"<a href='|class='ext'", without_fences))),
        ("code span", inline.count("<code>"), without_fences.count("<code>") - footer.count("<code>")),
        ("code block", fenced_lines, rendered.count("<pre><code>")),
        ("strong", inline.count("<strong>"), without_fences.count("<strong>")),
        ("h1", sum(1 for line in prose if line.startswith("# ")), rendered.count("<h1>") - 1),
        ("h2", sum(1 for line in prose if line.startswith("## ")), rendered.count("<h2>")),
        ("h3", sum(1 for line in prose if line.startswith("### ")), rendered.count("<h3>")),
        ("blockquote", blocks.count("<blockquote>"), rendered.count("<blockquote>")),
        ("hr", blocks.count("<hr>"), rendered.count("<hr>")),
        ("table row", len(rows), rendered.count("<tr>")),
    ]

    problems = ["%s: source %d, html %d" % (name, want, got)
                for name, want, got in checks if want != got]

    # Cell-level sweep: render each cell the way the deck does, then look for
    # its text in the tag-stripped HTML. Comparing the raw Markdown instead
    # would report losses that never happened, because the renderer breaks code
    # and bold spans into tags and leaves different whitespace behind.
    flat = re.sub(r"\s+", " ", _decode_entities(re.sub(r"<[^>]+>", "", rendered)))
    missing = 0
    for lineno, row in rows:
        for cell in split_table_row(row):
            want = re.sub(r"<[^>]+>", "", render_inline(cell))
            want = re.sub(r"\s+", " ", _decode_entities(want)).strip()
            if len(want) < 6:
                continue
            if want not in flat:
                missing += 1
                problems.append("table cell missing (line %d): %s" % (lineno, want[:70]))

    for label, token in (("NUL byte", "\x00"), ("<script>", "<script")):
        if token in rendered:
            problems.append("%s present in output" % label)
    if "http://" in rendered or "https://" in rendered:
        problems.append("remote reference present in output (deck must be standalone)")
    return problems


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true",
                        help="fail if the committed HTML differs from a fresh render")
    parser.add_argument("--verify", action="store_true",
                        help="fail if the rendered deck is missing content from the Markdown "
                             "(ignores --output: checks the renderer, not a file)")
    parser.add_argument("--output", default=None,
                        help="write to this path instead of %s (relative to repo root)"
                             % OUTPUT_RELATIVE.as_posix())
    args = parser.parse_args(argv)

    root = repo_root()
    source = root / SOURCE_RELATIVE
    if args.output:
        output = Path(args.output)
        if not output.is_absolute():
            output = root / output
    else:
        output = root / OUTPUT_RELATIVE

    try:
        rendered = render(source)
    except RenderError as error:
        print("render-v2-roadmap: %s" % error, file=sys.stderr)
        return 2

    # `--verify` on its own checks the renderer against the Markdown in memory;
    # it deliberately does NOT read the output file, because the question it
    # asks is "does rendering lose content?", which no committed artifact can
    # answer. That makes `--output` a no-op next to `--verify`, which is a trap
    # worth naming: passing it looks like the file is being checked and it is
    # not. With `--check` the committed file is verified instead, so the two
    # flags together cover staleness AND content loss.
    subject = rendered
    if args.check:
        if not output.exists():
            print("render-v2-roadmap: %s is missing; run without --check" % OUTPUT_RELATIVE,
                  file=sys.stderr)
            return 1
        subject = output.read_text(encoding="utf-8")
        if subject != rendered:
            print("render-v2-roadmap: %s is stale; re-run the generator" % OUTPUT_RELATIVE,
                  file=sys.stderr)
            return 1

    if args.verify:
        problems = verify(source.read_text(encoding="utf-8"), subject)
        if problems:
            print("render-v2-roadmap: deck is missing content (%d problems):" % len(problems),
                  file=sys.stderr)
            for problem in problems:
                print("    %s" % problem, file=sys.stderr)
            return 1
        print("render-v2-roadmap: content verified")
        return 0

    if args.check:
        print("render-v2-roadmap: up to date")
        return 0

    output.write_text(rendered, encoding="utf-8")
    try:
        shown = output.relative_to(root).as_posix()
    except ValueError:
        shown = str(output)
    print("render-v2-roadmap: wrote %s (%d bytes)" % (shown, len(rendered.encode("utf-8"))))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
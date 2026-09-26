#!/usr/bin/env python3
"""Splice a rendered audit payload into the report template.

Usage:
    python docs/audit/build-report.py docs/audit/.report-data.json \
        docs/audit/2026-09-26/07-features-audit.html

The template is the single source of truth for markup and styling; this script
only replaces the `audit-data` JSON block and the two document-level strings
that a browser reads before any script runs (`<html lang>` and `<title>`).
Nothing else is touched, so a rendered report and the template always render
through the same code path.
"""

import io
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
TEMPLATE = os.path.join(HERE, "report-template.html")

DATA_RE = re.compile(
    r'(<script type="application/json" id="audit-data">)(.*?)(</script>)',
    re.DOTALL,
)


def main(argv):
    if len(argv) != 3:
        sys.stderr.write(__doc__)
        return 2
    data_path, out_path = argv[1], argv[2]

    with io.open(data_path, encoding="utf-8") as fh:
        data = json.load(fh)
    with io.open(TEMPLATE, encoding="utf-8", newline="") as fh:
        html = fh.read()

    # `json.dumps` escapes nothing it need not, but it also leaves `/` alone --
    # a payload containing "</script>" would close the tag early. Escape `<` so
    # the block can never terminate its own element.
    payload = json.dumps(data, ensure_ascii=False, indent=1).replace("<", "\\u003c")

    html, n = DATA_RE.subn(lambda m: m.group(1) + "\n" + payload + "\n" + m.group(3), html)
    if n != 1:
        sys.stderr.write("khong tim thay khoi audit-data trong template (khop %d lan)\n" % n)
        return 1

    # `<html lang="vi">` is already correct -- every report this repo produces is
    # Vietnamese -- so it is left alone deliberately rather than rewritten.
    html, n = re.subn(r"<title>.*?</title>",
                      "<title>%s — %s</title>" % (data["title"], data["date"]),
                      html, count=1, flags=re.DOTALL)
    if n != 1:
        sys.stderr.write("khong tim thay <title> trong template\n")
        return 1

    out_dir = os.path.dirname(out_path)
    if out_dir and not os.path.isdir(out_dir):
        os.makedirs(out_dir)
    with io.open(out_path, "w", encoding="utf-8", newline="\n") as fh:
        fh.write(html)

    print("wrote %s (%d bytes, %d crates, %d dong rui ro)"
          % (out_path, os.path.getsize(out_path), len(data["crates"]), len(data["risks"])))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

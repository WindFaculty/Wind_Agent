#!/usr/bin/env python3
"""Kiem duong dan tach tu doc co that tren dia khong.

Doc lap danh sach duong dan nhu cam ket ("invariant X duoc enforce tai Y"), nhung
mot duong dan ghi trong tai lieu ma khong ton tai la cam ket khong kiem chung duoc -
va la loai sai lech nguy hiem nhat, vi no dua nguoi doc tin vao mot file ma ho
se khong bao gio tim thay.

Khong sua gi. Chi doc va in.
"""
import io
import os
import re
import sys

# Windows console mac dinh cp1252, nen in ra duong dan co dau se UnicodeEncodeError
# (da gap: chet ngay khi chay tren chinh cac doc tieng Viet cua repo nay).
# Bat buoc UTF-8 truoc khi in gi.
if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

# Duong dan: co dau gach ngang/gach duoi, phan mo rong .rs/.toml/.json/.md/.py...
PATH_RE = re.compile(r"(?<![\w/\\.-])((?:[\w.-]+/)+[\w.-]+\.[A-Za-z0-9]+)")

# Thu muc trong README-style danh sach: khong co phan mo rong nen bo qua o day,
# xu ly rieng bang DIR_RE.
DIR_RE = re.compile(r"(?<![\w/\\.-])((?:[\w.-]+/){1,4}[\w.-]+/)")

SKIP_PREFIX = ("http://", "https://", "mailto:")

# Khong phai duong dan. Danh sach nay la file .wind/ (du lieu runtime, gitignore),
# placeholder mau, va ten model provider.
SKIP_EXACT = {
    ".wind/router.json",
    ".wind/state/provider_health.db",
    "config/router.json",
    "config/integrations.toml",
    "state/wind.db",
    "docs/audit/YYYY-MM-DD/NN-slug.html",
    "ngày/50.000",
}
SKIP_SUBSTR = ("YYYY-MM-DD", "SP-01..SP", "openai/", "kira/", "z-ai/",
               "inclusionai/", "anthropic/", "..", "50.000")


def build_index(root):
    """Moi duong dan file trong repo, bo 'toi thuong' de khop duoi.

    `artifacts/` va `benchmark_runs/` phai bi loai: chung la ket qua chay (gitignore
    o .gitignore:24-38) va chua BAN SAO cua chinh cay repo. Neu khong loai,
    `tests/acceptance/README.md` hieu duoc hai ket qua — mot cai trong nguon, mot
    cai trong snapshot — va phep khop duoi "phai la duy nhat" se bao loi sai cho
    mot duong dan hoàn toàn ton tai.
    """
    index = set()
    skip_dirs = {".git", "target", "node_modules", ".venv", "__pycache__",
                 "artifacts", "benchmark_runs", ".wind", ".tasks", ".worker"}
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = [d for d in dirnames if d not in skip_dirs]
        for fn in filenames:
            full = os.path.join(dirpath, fn)
            index.add(os.path.relpath(full, root).replace(os.sep, "/"))
    return index


def resolves(rel, root, doc_dir, index):
    """Ba cach goc, theo thu tu tu chat chon den rong nhat.

    1. Repo-root tuong doi: `services/router/wind-router/src/x.rs`.
    2. Tuong doi so voi thu muc chua file doc: `architecture/x.md` trong
       `docs/foo.md` tro toi `docs/architecture/x.md`. Tai lieu trong repo nay
       tro kieu nay rat nhieu, va quy uoc la chuan Markdown.
    3. Khop duoi: `src/lib.rs` trong README cua mot capability tro toi
       `<crate>/src/lib.rs` nao do. Khong do lai noi nao — chi can bang chung
       rang con mot file dung ten duoi, va ghi ro noi do khi bao cao.
    """
    if rel.startswith("../") or rel.startswith("./"):
        return os.path.normpath(os.path.join(doc_dir, rel.replace("/", os.sep)))
    direct = os.path.join(root, rel.replace("/", os.sep))
    if os.path.exists(direct):
        return direct
    # Duong dan khong co `../`: thu moi thu muc to len cua thu muc chua file doc.
    # `docs/README.md` tro bang `contracts/events.md` -> docs/contracts/events.md.
    ancestor = doc_dir
    while len(ancestor) >= len(root):
        cand = os.path.join(ancestor, rel.replace("/", os.sep))
        if os.path.exists(cand):
            return cand
        if ancestor == root:
            break
        ancestor = os.path.dirname(ancestor)
    if rel in index:
        return os.path.join(root, rel.replace("/", os.sep))
    tail = "/" + rel
    hits = [p for p in index if p.endswith(tail)]
    if len(hits) == 1:
        return os.path.join(root, hits[0].replace("/", os.sep))
    return None


def repo_root():
    return os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))


def main():
    root = repo_root()
    targets = sys.argv[1:]
    if not targets:
        print("dung: doc-paths.py <file-doc> [...]")
        return 1

    total_missing = 0
    index = build_index(root)
    for target in targets:
        path = os.path.join(root, target) if not os.path.isabs(target) else target
        if not os.path.isfile(path):
            print("[skip] khong doc duoc %s" % target)
            continue
        with io.open(path, "r", encoding="utf-8") as fh:
            lines = fh.read().splitlines()

        missing = []
        doc_dir = os.path.dirname(path)
        for lineno, line in enumerate(lines, 1):
            if "http" in line or line.lstrip().startswith(">"):
                continue
            for m in PATH_RE.finditer(line):
                rel = m.group(1).rstrip(".,;:`")
                if rel.startswith(SKIP_PREFIX) or rel in SKIP_EXACT:
                    continue
                if any(s in rel for s in SKIP_SUBSTR):
                    continue
                if resolves(rel, root, doc_dir, index) is None:
                    missing.append((lineno, rel, "file"))

        print("== %s" % target)
        if not missing:
            print("   moi duong dan co that")
        for lineno, rel, kind in missing:
            total_missing += 1
            print("   THIEU  L%-4d %s" % (lineno, rel))
        print("")

    print("tong duong dan khong ton tai: %d" % total_missing)
    return 0


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""Bảng đồ ai ghi bảng nào, so với CAPABILITY.toml khai gì.

Gate `generate-capability-catalog.py:213-219` cấm một bảng có hai chủ sở hữu ghi,
nên `owned_tables` có nghĩa là "bảng code của capability này ghi vào" — không phải
"bảng nằm trong miền nghiệp vụ của capability này". Bản đồ này suy ra từ SQL thật:
mọi `INSERT|UPDATE|DELETE` trên một tên bảng trong .rs, quy về capability sở hữu
crate chứa file đó.
"""
import io
import json
import os
import re
import sys
from collections import defaultdict

# docs/audit/table-owners.py -> docs/audit -> docs -> <repo root>
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

WRITE_RE = re.compile(
    r"\b(?:INSERT\s+INTO|UPDATE|DELETE\s+FROM|REPLACE\s+INTO)\s+[\"`\[]?(\w+)",
    re.IGNORECASE,
)
CREATE_RE = re.compile(r"CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?[\"`\[]?(\w+)", re.IGNORECASE)
# `INSERT OR REPLACE INTO` khớp INSERT ... INTO? Không — "OR REPLACE" chen giữa.
WRITE_RE = re.compile(
    r"\b(?:INSERT(?:\s+OR\s+\w+)?\s+INTO|UPDATE|DELETE\s+FROM)\s+[\"`\[]?(\w+)",
    re.IGNORECASE,
)

SQLITE_INTERNAL = {"sqlite_sequence", "sqlite_master", "sqlite_stat1", "temp"}


def load_manifests():
    """id -> (root, owned_tables) cho mọi CAPABILITY.toml ngoài target/."""
    out = {}
    for dirpath, dirnames, filenames in os.walk(ROOT):
        dirnames[:] = [d for d in dirnames if d not in (".git", "target", "node_modules")]
        if "CAPABILITY.toml" not in filenames:
            continue
        path = os.path.join(dirpath, "CAPABILITY.toml")
        text = io.open(path, encoding="utf-8").read()
        rel = os.path.relpath(dirpath, ROOT)
        if rel.startswith("target" + os.sep):
            continue

        def list_field(name):
            m = re.search(r'^%s\s*=\s*\[(.*?)\]' % name, text, re.M | re.S)
            return re.findall(r'"([^"]+)"', m.group(1)) if m else []

        def str_field(name):
            m = re.search(r'^%s\s*=\s*"([^"]+)"' % name, text, re.M)
            return m.group(1) if m else None

        out[path] = {"id": str_field("id") or rel,
                     "root": str_field("root") or rel,
                     "owned_tables": list_field("owned_tables")}
    return out


def capability_of(rel_path, manifests):
    """crate chao cap -> capability; uu tien root dai nhat chua no."""
    best = None
    for m in manifests.values():
        root = m["root"].replace("/", os.sep)
        if rel_path == root or rel_path.startswith(root + os.sep):
            if best is None or len(root) > len(best[0]):
                best = (root, m["id"])
    return best[1] if best else None


def strip_test_regions(lines):
    """Loai boi vung test, theo quy uoc cua repo: `#[cfg(test)]` nam o cuoi file.

    Rust inline unit test trong `src/` ghi SQL fixture y het SQL production —
    `migration.rs:300` chen `INSERT INTO sessions` nam trong
    `#[test] fn waiting_approval_migration_preserves_existing_rows()` (module
    test bat dau o dong 247). Dem nhung dong do vao se ket luan "hai capability
    ghi cung mot bang" khi thuc te chi co mot.

    HAN CH: bo qua moi thu sau dong `#[cfg(test)]` dau tien. Mot file nao co
    `#[test]` inline truoc `#[cfg(test)]` se bi cat nhieu hon can — sai theo
    huong an toan, vi bo mot writer that hon la bao cao mot writer that lam
    sai. Hai file duoc kiem nhan co tuan: `migration.rs` het bang `#[cfg(test)]`
    dong 247, `persistence/model/request.rs` khong co marker nao.
    """
    cut = None
    for i, line in enumerate(lines):
        if "#[cfg(test)]" in line:
            cut = i
            break
    return lines if cut is None else lines[:cut]


def main():
    # Ghi thang ra file chu khong redirect qua shell: PowerShell 5.1 ma hoa `>`
    # ra UTF-16LE, khong doc duoc bang json.load.
    out_path = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
        ROOT, "docs", "audit", ".table-owners.json")
    manifests = load_manifests()

    # 1. Bang duoc tao boi migration nao, hoac boi CREATE TABLE trong .rs
    #    (wind-router tu tao schema cua no trong router.db, khong qua migration).
    created_in = {}
    mig_dir = os.path.join(ROOT, "migrations", "sqlite")
    for name in sorted(os.listdir(mig_dir)):
        if not name.endswith(".sql"):
            continue
        text = io.open(os.path.join(mig_dir, name), encoding="utf-8", errors="replace").read()
        for t in CREATE_RE.findall(text):
            created_in.setdefault(t, []).append(name)

    real_tables = set(created_in)

    # 2. Capability nao that su co cau lenh SQL ghi bang do.
    writes = defaultdict(set)   # table -> {capability}
    file_of = {}                 # table -> first file:line
    for dirpath, dirnames, filenames in os.walk(ROOT):
        dirnames[:] = [d for d in dirnames if d not in (".git", "target", "node_modules")]
        for fn in filenames:
            if not fn.endswith(".rs"):
                continue
            full = os.path.join(dirpath, fn)
            rel = os.path.relpath(full, ROOT)
            cap = capability_of(rel, manifests)
            if not cap:
                continue
            text = io.open(full, encoding="utf-8", errors="replace").read()
            for lineno, line in enumerate(strip_test_regions(text.splitlines()), 1):
                if line is None:
                    continue
                for t in CREATE_RE.findall(line):
                    real_tables.add(t.lower())
                for t in WRITE_RE.findall(line):
                    t = t.lower()
                    if t in SQLITE_INTERNAL or t in ("values", "set", "where"):
                        continue
                    writes[t].add(cap)
                    file_of.setdefault(t, "%s:%d" % (rel.replace(os.sep, "/"), lineno))

    # Chi giu bang co that: mot bang duoc tao boi migration hoac CREATE TABLE.
    # Khong co bo loc nay, regex bat ca tu tieng Anh trong comment ("INSERT
    # ... the ...", "imports") va bao cao day la bang ma khong ton tai.
    writes = {t: caps for t, caps in writes.items() if t in real_tables}

    declared = defaultdict(set)
    for m in manifests.values():
        for t in m["owned_tables"]:
            declared[t].add(m["id"])

    report = {
        "declared_but_nobody_writes": sorted(
            t for t in declared if not writes.get(t)),
        "written_but_nobody_declares": sorted(
            t for t in writes if not declared.get(t)),
        "written_by_capability": {
            t: sorted(caps) for t, caps in sorted(writes.items()) if len(caps) > 1
        },
        "detail": {
            t: {"declared": sorted(declared.get(t, [])), "written_by": sorted(writes.get(t, [])),
                "created_by": created_in.get(t, []), "first_write": file_of.get(t)}
            for t in sorted(set(declared) | set(writes))
        },
    }
    with io.open(out_path, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(report, fh, ensure_ascii=False, indent=1)
    print("wrote %s" % out_path, file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())

#!/usr/bin/env python3
"""Crate nao that su duoc binary ship di qua: do duoi bang do phu thuoc.

Cau hoi "code co duoc dung khong" khong tra loi bang grep tung symbol — mot crate
co the chi duoc goi qua mot facade, mot registry, hay mot re-export. Cau hoi
dung la: **tu main.rs cua mot binary, co duong nao di den crate nay khong**.

Phuong phap: do do thi `use <crate>` giua cac file .rs trong `src/`, bo qua
`tests/` va `#[cfg(test)]`, roi BFS tu moi `[[bin]]`.

HAN CH — de doc nguoi doc phai tu tinh:
  * Chi dem `use <crate>` o dang `crate::` hoac `crate_alias::`. Mot crate goi
    qua `[dependencies] doi ten` (package khac, `lib.name` khac) se bi bo qua.
  * Mot crate goi qua `build.rs` hoac macro `include!` se bi bo qua.
  * `#[cfg(feature)]` khong duoc phan giai: mot `use` sau feature gate van duoc
    tinh la mot duong — tinh nho hon that, dung huong an toan cho muc tieu
    "co duong khong", nho hon cho muc tieu "duong nao that su chay".
  * Ket qua la "co the", khong phai "chac chan". Xem `detail` de biet duong di.
"""
import io
import json
import os
import re
import sys
from collections import deque

# docs/audit/crate-reach.py -> docs/audit -> docs -> <repo root>
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

# `use wind_runtime::...` — the crate name as written in code, with UNDERSCORES.
USE_RE = re.compile(r"\buse\s+([a-z][a-z0-9_]*)::")

# Cargo package names use DASHES (`wind-runtime`); the identifier a Rust file
# writes is the underscored one (`use wind_runtime::`). Comparing the two raw
# gives zero edges and a report that says `wind-runtime` is unreachable — which
# is the exact opposite of the truth. Normalise both sides to underscores once.
def norm(name):
    return name.replace("-", "_")


def read(path):
    return io.open(path, encoding="utf-8", errors="replace").read()


def strip_test_regions(text):
    """Bo `mod tests` va `#[cfg(test)]`, giu nguyen phan con lai.

    Test goi crate A khong lam A duoc dung trong production. Dem nham se bao
    "co duong" cho nhung crate chi duoc goi tu test — dung thu nguoc lai cua
    chinh report features 2026-09-26.
    """
    out = []
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("#[cfg(test)]") or re.match(r"^mod\s+tests\b", stripped):
            break
        out.append(line)
    return "\n".join(out)


def load_workspace():
    """package name -> (dir, [lib crate name], [bin crate names])."""
    members = {}
    for dirpath, dirnames, filenames in os.walk(ROOT):
        dirnames[:] = [d for d in dirnames if d not in (".git", "target", "node_modules", "artifacts")]
        if "Cargo.toml" not in filenames:
            continue
        rel = os.path.relpath(dirpath, ROOT).replace(os.sep, "/")
        if rel.startswith("target/") or rel.startswith("artifacts/"):
            continue
        text = read(os.path.join(dirpath, "Cargo.toml"))
        name = re.search(r'(?m)^name\s*=\s*"([^"]+)"', text)
        if not name:
            continue
        pkg = name.group(1)
        members[pkg] = {
            "dir": dirpath,
            "rel": rel,
            "has_bin": "[bin]" in text or os.path.exists(os.path.join(dirpath, "src", "main.rs")),
        }
    return members


def main():
    members = load_workspace()
    # underscored package name -> canonical (dashed) package name
    by_ident = {norm(p): p for p in members}
    self_ident = {norm(p): p for p in members}
    edges = {}   # pkg -> set(pkg) via `use`
    for pkg, info in members.items():
        src = os.path.join(info["dir"], "src")
        if not os.path.isdir(src):
            continue
        deps = set()
        for dirpath, dirnames, filenames in os.walk(src):
            dirnames[:] = [d for d in dirnames if d != "target"]
            for fn in filenames:
                if not fn.endswith(".rs"):
                    continue
                text = strip_test_regions(read(os.path.join(dirpath, fn)))
                for ident in set(USE_RE.findall(text)):
                    target = by_ident.get(ident)
                    if target and target != pkg:
                        deps.add(target)
        edges[pkg] = deps

    roots = sorted(p for p, i in members.items() if i["has_bin"])
    reached = {}      # pkg -> parent that reached it
    order = []
    queue = deque()
    for r in roots:
        if r not in reached:
            reached[r] = "(bin root)"
            order.append(r)
            queue.append(r)
    while queue:
        cur = queue.popleft()
        for dep in sorted(edges.get(cur, ())):
            if dep not in reached:
                reached[dep] = cur
                order.append(dep)
                queue.append(dep)

    unreachable = sorted(set(members) - set(reached))
    out = {
        "bin_roots": roots,
        "reachable_from_bin": {p: reached[p] for p in order},
        "unreachable_from_bin": unreachable,
        "detail_unreachable": {
            p: {"rel": members[p]["rel"], "uses": sorted(edges.get(p, ()))}
            for p in unreachable
        },
    }
    path = sys.argv[1] if len(sys.argv) > 1 else os.path.join(ROOT, "docs", "audit", ".crate-reach.json")
    with io.open(path, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(out, fh, ensure_ascii=False, indent=1)
    print("crates=%d  bin_roots=%d  reachable=%d  unreachable=%d"
          % (len(members), len(roots), len(order), len(unreachable)), file=sys.stderr)
    for p in unreachable:
        print("  UNREACHABLE %-38s (%s)" % (p, members[p]["rel"]), file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())

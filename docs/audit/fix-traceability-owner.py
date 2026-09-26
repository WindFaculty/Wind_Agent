#!/usr/bin/env python3
"""Sua cot Owner cua invariant-traceability.md ve crate co that.

Vấn đề: bảng traceability lập ở G00/G02/G04, khi workspace còn ~58 crate. Commit
85fb112 ("refactor: remove compatibility crates (P13)") đã gộp 21 crate vào crate
lớn hơn, nhưng cột Owner không được sửa theo. 89/100 dòng vẫn trỏ tới crate
không còn tồn tại — 21 tên trong đó `git log --diff-filter=D` xác nhận đã bị xoá,
số còn lại chưa bao giờ là crate.

Đây KHÔNG phải tài liệu mô tả chuyện chưa làm: tên cũ đã tồn tại rồi bị xoá. Tài
liệu cũ hơn code, và không gate nào đọc file này nên không ai bắt được.

Cách sửa: owner từng dòng lấy từ `docs/14-production-invariants.md` §3 ("Where each
cluster is enforced") — bảng đó đã được kiểm, mọi đường dẫn trong nó đều tồn tại.
Không suy từ tên crate cũ: `wind-storage` tách làm hai nơi và map máy sẽ ra sai
(ví dụ I33 "WAL mode bật" thuộc `wind-platform/src/database/connection.rs:51,64`
chứ không phải `wind-adapters`).

Không đụng ID, nội dung, phase, loại kiểm chứng, case, evidence, trạng thái.

Dùng:  python docs/audit/fix-traceability-owner.py          # dry-run
       python docs/audit/fix-traceability-owner.py --write  # ghi file
"""
import io
import json
import os
import subprocess
import sys

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
TARGET = os.path.join(REPO, "docs", "architecture", "invariant-traceability.md")

# ID -> crate(s) thuc su enforce, theo docs/14 §3. Moi ten deu phai la workspace
# member; script tu choi neu khong.
OWNER = {
    1: "wind-runtime",
    2: "wind-runtime + wind-platform",
    3: "wind-session + wind-adapters",
    4: "wind-session + wind-platform",
    5: "wind-agent",
    6: "wind-agent",
    7: "wind-agent + wind-workspace",
    8: "wind-agent + wind-workspace",
    9: "wind-workspace",
    10: "wind-workspace",
    11: "wind-workspace",
    12: "wind-workspace",
    13: "wind-workspace + wind-platform",
    14: "wind-security",
    15: "wind-security",
    16: "wind-security",
    17: "wind-security",
    18: "wind-tooling",
    19: "wind-security + wind-adapters",
    20: "wind-platform + wind-security",
    21: "wind-runtime + wind-model",
    22: "wind-security + wind-model",
    23: "wind-runtime",
    24: "wind-platform + wind-model",
    25: "wind-model",
    26: "wind-model + wind-adapters",
    27: "wind-model + wind-adapters",
    28: "wind-model + wind-adapters",
    29: "wind-model + wind-adapters",
    30: "wind-platform",
    31: "wind-adapters",
    32: "wind-adapters",
    33: "wind-platform",
    34: "wind-platform",
    35: "wind-platform",
    36: "wind-platform + wind-adapters",
    37: "wind-adapters + wind-runtime",
    38: "wind-adapters",
    39: "wind-adapters",
    40: "wind-session",
    41: "wind-session + wind-adapters",
    42: "wind-platform + wind-adapters",
    43: "wind-platform + wind-adapters",
    44: "wind-platform",
    45: "wind-platform",
    46: "wind-context",
    47: "wind-model",
    48: "wind-memory",
    49: "wind-agent",
    50: "wind-agent",
    51: "wind-agent",
    52: "wind-agent",
    53: "wind-tooling",
    54: "wind-model",
    55: "wind-platform",
    56: "wind-workspace",
    57: "wind-workspace",
    58: "wind-agent",
    59: "wind-agent",
    60: "wind-adapters",
    61: "wind-tooling",
    62: "wind-tooling",
    63: "wind-security + wind-tooling",
    64: "wind-security",
    65: "wind-platform",
    66: "wind-platform",
    67: "wind-integration-mcp",
    68: "wind-integration-host",
    69: "wind-integration-browser",
    70: "wind-integration-desktop",
    71: "wind-capture",
    72: "wind-agent",
    73: "wind-agent",
    74: "wind-agent + wind-session",
    75: "wind-workspace",
    76: "wind-workspace",
    77: "wind-tooling",
    78: "wind-tooling",
    79: "wind-context",
    80: "wind-memory",
    81: "wind-model",
    82: "wind-platform",
    83: "wind-skills",
    84: "wind-integration-host",
    85: "wind-integration-host",
    86: "wind-adapters + wind-model",
    87: "wind-model + wind-adapters",
    88: "wind-kernel",
    89: "wind-workspace",
    90: "wind-workspace",
    91: "wind-platform",
    92: "wind-platform",
    93: "wind-platform",
    94: "wind-platform",
    95: "wind-platform + wind-protocol",
    96: "wind-platform + wind-protocol",
    97: "wind-platform",
    98: "wind-platform",
    99: "wind-adapters",
    100: "wind-runtime",
}


def members():
    out = subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"],
        cwd=REPO,
    )
    data = json.loads(out.decode("utf-8"))
    return set(p["name"] for p in data["packages"] if p["name"].startswith("wind-"))


def main():
    write = "--write" in sys.argv
    real = members()

    bad = set()
    for num, spec in OWNER.items():
        for name in spec.split(" + "):
            if name not in real:
                bad.add((num, name))
    if bad:
        print("LOI: owner tro toi crate khong ton tai:")
        for num, name in sorted(bad):
            print("   I%d -> %s" % (num, name))
        return 1

    with io.open(TARGET, "r", encoding="utf-8") as fh:
        lines = fh.read().split("\n")

    out = []
    changed = 0
    seen = set()

    for line in lines:
        # 10 truong khi split: "" | ID | noi dung | OWNER | phase | loai | case |
        # evidence | trang thai | "". Da kiem: ca 100 dong deu 10, khong cell nao
        # chua dau '|' nen split khong the cat nhat.
        cells = line.split("|")
        if len(cells) != 10 or not cells[1].strip().isdigit():
            out.append(line)
            continue

        num = int(cells[1].strip())
        seen.add(num)
        new_owner = OWNER.get(num)
        if new_owner and new_owner != cells[3].strip():
            changed += 1
            cells[3] = " %s " % new_owner
        out.append("|".join(cells))

    missing = sorted(set(OWNER) - seen)
    if missing:
        print("LOI: ID khong tim thay trong bang: %s" % ", ".join(map(str, missing)))
        return 1

    print("doi %d/100 dong" % changed)
    if write:
        with io.open(TARGET, "w", encoding="utf-8", newline="\n") as fh:
            fh.write("\n".join(out))
        print("da ghi %s" % os.path.relpath(TARGET, REPO))
    else:
        print("(dry-run, them --write de ghi)")
        for line, orig in zip(out, lines):
            c = line.split("|")
            if line != orig and len(c) == 10 and c[1].strip().isdigit():
                old = orig.split("|")[3].strip()
                print("   I%-4s %-32s %s  ->  %s" % (c[1].strip(), c[2].strip()[:30], old, c[3].strip()))
    return 0


if __name__ == "__main__":
    sys.exit(main())

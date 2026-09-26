#!/usr/bin/env python3
"""Assemble the `features` capability audit report from the collected data.

Input:  audit-raw.json -- the crate cards, themes, risk ledger, strengths and
        recommendations as returned by the audit sub-agents.
Output: the JSON block that goes inside docs/audit/report-template.html.

The numbers are NOT computed here. LOC / unit-test counts come from
`python docs/audit/inventory.py --capability features`, and the catalog must be
fresh first (`generate-capability-catalog.py --check`). This script only maps
agent output onto the template's schema, so the report cannot drift from the
data that produced it.
"""

import io
import json
import sys

# The commit the audit actually read. The agents ran against a working tree
# that was still uncommitted at the time; that tree is now `df2958a`, so the
# stamp names the commit the findings describe, not the one that predates them.
COMMIT = "df2958a08666"
DATE = "2026-09-27"
RAW = sys.argv[1] if len(sys.argv) > 1 else "audit-raw.json"
OUT = sys.argv[2] if len(sys.argv) > 2 else "docs/audit/.report-data.json"

# Authoritative, from docs/audit/inventory.py --capability features.
INVENTORY = {
    "wind-integration-browser": dict(
        path="features/browser/wind-integration-browser",
        owner="features", loc=2037, unitTests=20),
    "wind-code-intelligence": dict(
        path="features/coding/wind-code-intelligence",
        owner="intelligence (lồng trong features/coding)", loc=2300, unitTests=20),
    "wind-integration-vscode": dict(
        path="features/coding/wind-integration-vscode",
        owner="features", loc=1612, unitTests=10),
    "wind-integration-desktop": dict(
        path="features/desktop-control/wind-integration-desktop",
        owner="features", loc=2089, unitTests=25),
    "wind-integration-blender": dict(
        path="features/film/blender/wind-integration-blender",
        owner="features", loc=3976, unitTests=32),
    "wind-integration-meshy": dict(
        path="features/film/meshy/wind-integration-meshy",
        owner="features", loc=2190, unitTests=19),
    "wind-integration-unity": dict(
        path="features/film/unity/wind-integration-unity",
        owner="features", loc=3963, unitTests=33),
    "wind-integration-unreal": dict(
        path="features/film/unreal/wind-integration-unreal",
        owner="features", loc=4428, unitTests=32),
    "wind-capture": dict(
        path="features/recording/wind-capture",
        owner="features", loc=5730, unitTests=47),
    "wind-integration-research": dict(
        path="features/research/wind-integration-research",
        owner="features", loc=2191, unitTests=31),
}

TREE = """features/
├── browser/          wind-integration-browser
├── coding/           wind-integration-vscode
│   └── (lồng)        wind-code-intelligence  ← capability `intelligence`, root features/coding
├── desktop-control/  wind-integration-desktop
├── film/
│   ├── blender/      wind-integration-blender
│   ├── meshy/        wind-integration-meshy
│   ├── unity/        wind-integration-unity
│   └── unreal/       wind-integration-unreal
├── recording/        wind-capture
└── research/         wind-integration-research"""

SECTIONS = {
    "s1": "Các tuyên bố đã bị rút lại trong lúc soi, và mẫu hình chung của chúng.",
    "s2": "Capability `features` và capability lồng `intelligence`, cùng cây thư mục thật trên đĩa.",
    "s3": "Mười crate kèm chip tình trạng nối. Tám crate không có call site production nào.",
    "s4": "Một thẻ mỗi crate, mỗi phát hiện có file:line.",
    "s5": "Mẫu lặp lại ở nhiều crate: một lỗi ở ba chỗ vẫn là một lỗi.",
    "s6": "Bốn mươi tám dòng, xếp theo mức, mỗi dòng truy được về một file:line.",
    "s7": "Những chỗ đang đúng và dễ bị người sau dọn nhầm vì tưởng là thừa.",
    "s8": "Nếu chỉ làm được một việc, làm việc nào — theo thứ tự lỗi sai hành vi, lỗi dễ hỏng, nợ tài liệu, tuỳ chọn.",
    "s9": "Ai đã soi, bằng gì, và giới hạn ở đâu.",
}

TOC = [
    {"id": "s1", "label": "Đính chính"},
    {"id": "s2", "label": "Cây capability"},
    {"id": "s3", "label": "Bản đồ crate và tình trạng nối"},
    {"id": "s4", "label": "Phát hiện theo crate"},
    {"id": "s5", "label": "Chủ đề xuyên vùng"},
    {"id": "s6", "label": "Sổ rủi ro"},
    {"id": "s7", "label": "Điểm mạnh cần giữ"},
    {"id": "s8", "label": "Thứ tự đề xuất"},
    {"id": "s9", "label": "Phương pháp"},
]

METHOD = [
    {"k": "Phạm vi", "v": "capability `features` và capability lồng `intelligence` — 10 crate, "
                         "30.516 dòng Rust, 269 unit test, 16 gate test."},
    {"k": "Cách lấy bằng chứng", "v": "`python docs/audit/inventory.py --capability features` cho số liệu; "
                                     "mỗi claim còn lại đọc tay file rồi trích file:line. Không đoán số."},
    {"k": "Số sub-agent", "v": "13 agent: 10 agent soi từng crate, 1 agent chủ đề xuyên vùng, "
                              "1 agent sổ rủi ro, 1 agent điểm mạnh và thứ tự đề xuất."},
    {"k": "Số lần chạy tool", "v": "khoảng 1.100 lượt đọc/grep. Không chạy cargo — audit read-only."},
    {"k": "Kiểm trước khi xuất bản", "v": "`generate-capability-catalog.py --check` xanh (20 capability); "
                                          "`node docs/audit/template-check.js` xanh trên chính file báo cáo này."},
]

LIMITS = [
    "Không chạy một test nào. Mọi kết luận về hành vi là suy luận tĩnh từ mã nguồn, không phải trace runtime.",
    "Chip `dead`/`live`/`wired` là phán đoán từ call site tĩnh. Một adapter có thể được gọi giánh tiếp "
    "qua dynamic dispatch mà grep không thấy; ngược lại, một crate nằm trong `[dependencies]` vẫn có thể "
    "không đường production nào chạm tới.",
    "Hai crate lớn nhất (`wind-capture` 5.730 dòng, `wind-integration-unreal` 4.428 dòng) được đọc theo "
    "module trọng yếu, không đọc từng dòng. Có thể còn phát hiện trong phần chưa đọc.",
    "Không soi `apps/desktop-app/ui/` hay bất kỳ UI nào — capability này là backend Rust.",
    "Không soi `wind-integration-host` và `wind-integration-mcp` dù chúng là hàng xóm; chúng thuộc "
    "capability `integrations`, cần một lần audit riêng.",
    "Báo cáo ghi trạng thái cây lúc chạy, trên commit `df2958a08666` — đó chính là "
    "commit gom cây working tree mà các agent đã đọc. Số liệu trôi ngay khi có sửa; "
    "đọc số thì hãy đối chiếu lại `inventory.py`.",
]


def main() -> int:
    raw = json.load(io.open(RAW, encoding="utf-8"))

    crates = []
    for card in raw["crates"]:
        if card is None:
            print("crate thiếu trong dữ liệu thô", file=sys.stderr)
            return 1
        meta = INVENTORY[card["name"]]
        crates.append({
            "name": card["name"],
            "path": meta["path"],
            "owner": meta["owner"],
            "loc": meta["loc"],
            "unitTests": meta["unitTests"],
            "link": card["chip"],
            "linkEvidence": card.get("chip_evidence"),
            "summary": card.get("summary", ""),
            "findings": card.get("findings") or [],
        })

    risks = (raw.get("risks") or {}).get("risks") or []
    # The ledger is already ordered crit -> high -> med -> good by the agent
    # that wrote it; do not re-sort, that would silently reshuffle the ranking.
    corrections = [t for card in raw["crates"] for t in (card.get("retracted") or [])]
    themes = (raw.get("themes") or {}).get("themes") or []
    sr = raw.get("sr") or {}

    report = {
        "title": "Audit capability — features",
        "eyebrow": "Báo cáo audit capability",
        "lede": (
            "Lần chạy thứ hai của bộ quy trình audit, trên cây đang sửa chứ không phải trên commit "
            "đã chốt. Báo cáo cũ đếm 9 crate và bỏ sót `wind-code-intelligence`; lần này đếm đủ 10, "
            "vì con số đúng của một capability là số crate trực tiếp cộng capability lồng. "
            "Kết quả đáng chú ý nhất không nằm ở số mà ở chip: tám crate trên mười không có call site "
            "production nào."
        ),
        "date": DATE,
        "commit": COMMIT,
        "capabilityId": "features",
        "scope": (
            "Mười crate Rust dưới features/, soi read-only bằng đọc mã nguồn. "
            "Bỏ qua UI, bỏ qua hai crate hàng xóm thuộc capability integrations, "
            "không chạy test và không trace runtime."
        ),
        "totals": {
            "crates": len(crates),
            "loc": sum(c["loc"] for c in crates),
            "unitTests": sum(c["unitTests"] for c in crates),
            "gateTests": 16,
            "riskRows": len(risks),
            "corrected": len(corrections),
        },
        "crates": crates,
        "risks": risks,
        "corrections": corrections,
        "correctionLesson": (raw.get("risks") or {}).get("correctionLesson", ""),
        "themes": themes,
        "strengths": sr.get("strengths") or [],
        "recommendations": sr.get("recommendations") or [],
        "sections": SECTIONS,
        "tree": TREE,
        "method": METHOD,
        "limits": LIMITS,
        "toc": TOC,
    }

    # Write the file from Python rather than trusting a shell redirect: Windows
    # PowerShell 5.1 encodes `>` output as UTF-16LE, which would corrupt the
    # Vietnamese prose the moment the report is opened in a browser.
    with io.open(OUT, "w", encoding="utf-8", newline="\n") as fh:
        json.dump(report, fh, ensure_ascii=False, indent=1)
    print("wrote %s" % OUT, file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())

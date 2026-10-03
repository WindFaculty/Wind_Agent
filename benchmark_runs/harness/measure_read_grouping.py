"""Tan suat thật cua P3.2: bao nhieu nhom read-only du dieu kien de gop.

Cau hoi ma T.15 nem ra va chua do duoc (:1163-1170): chi phi *khi da goi* da
do, nhung con so quyet dinh la model co phat ra nhieu read_file lien tiep hay
khong. Day do chinh xac con so do.

Dinh nghia "nhom gop duoc": mot dai toi dau, lien tiep, cac tool call co side
effect READ_ONLY, trong mot turn, khong bi cat boi bat ky call co tac dung nao.
Dai do la muc lat duoc nhom doc/chay song song; khong co read-only nao thi khong
co gi de gop.
"""

import collections
import glob
import os
import sqlite3
import sys

# Trần cứng cua `read_files`: batch.rs:25 (MAX_BATCH_FILES), cưỡng chế ở :104-108.
# Schema `files` là batch.rs:41-61 — additionalProperties false, chỉ {path, symbol?,
# start_line?, max_bytes?}, nên chỉ lệnh mang ĐƯỜNG DẪN file mới gộp được.
MAX_BATCH_FILES = 20

try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except (AttributeError, OSError):
    pass


def q(conn, sql, args=()):
    """Mot truy van, mot ranh loi. None = khong hoi duoc, KHONG bao gio = 0."""
    try:
        return conn.execute(sql, args).fetchall()
    except sqlite3.Error:
        return None


def main() -> int:
    root = sys.argv[1] if len(sys.argv) > 1 else "."
    paths = sorted({
        p for p in glob.glob(os.path.join(root, "**", "wind.db"), recursive=True)
        if os.path.getsize(p) > 10_000
    })

    group_sizes = collections.Counter()     # so read-only trong mot nhom
    readfile_sizes = collections.Counter()  # so read_file lien tiep
    per_turn = []                            # (read-only calls, nhom >= 2) theo turn
    tools = collections.Counter()
    read_only_total = 0
    read_file_total = 0
    all_total = 0

    for path in paths:
        try:
            conn = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
        except sqlite3.Error:
            continue
        try:
            rows = q(conn, """
                SELECT turn_id, side_effect_class, tool_id
                FROM tool_operations
                WHERE turn_id IS NOT NULL
                ORDER BY turn_id, created_at, operation_id
            """)
            if not rows:
                continue
            turns = collections.OrderedDict()
            for turn_id, klass, tool_id in rows:
                all_total += 1
                tools[tool_id] += 1
                turns.setdefault(turn_id, []).append((klass, tool_id))

            for calls in turns.values():
                run = 0                      # read-only lien tiep hien tai
                path_run = 0                 # read_file lien tiep hien tai
                n_read = 0
                n_collapsible = 0
                for klass, tool_id in calls:
                    if klass == "READ_ONLY":
                        run += 1
                        n_read += 1
                        read_only_total += 1
                        if tool_id == "read_file":
                            path_run += 1
                            read_file_total += 1
                        elif path_run:
                            readfile_sizes[path_run] += 1
                            path_run = 0
                    else:
                        if run:
                            group_sizes[run] += 1
                            if run >= 2:
                                n_collapsible += 1
                            run = 0
                        if path_run:
                            readfile_sizes[path_run] += 1
                            path_run = 0
                if run:
                    group_sizes[run] += 1
                    if run >= 2:
                        n_collapsible += 1
                if path_run:
                    readfile_sizes[path_run] += 1
                if n_read:
                    per_turn.append((n_read, n_collapsible))
        finally:
            conn.close()

    total_groups = sum(group_sizes.values())
    collapsible = sum(count for size, count in group_sizes.items() if size >= 2)
    in_collapsible = sum(size * count for size, count in group_sizes.items() if size >= 2)
    turns_with = len(per_turn)
    turns_collapsible = sum(1 for _, c in per_turn if c)

    rf_groups = sum(readfile_sizes.values())
    rf_collapsible = sum(count for size, count in readfile_sizes.items() if size >= 2)
    rf_in_collapsible = sum(size * count for size, count in readfile_sizes.items() if size >= 2)
    rf_over_cap = sum(count for size, count in readfile_sizes.items() if size > MAX_BATCH_FILES)

    print(f"corpus: {len(paths)} db, {all_total} tool call, {read_only_total} read-only "
          f"({100*read_only_total/all_total:.1f}%)\n")

    print("A) moi read-only lien tiep la mot ung vien cua mot nhom doc/chay song song")
    print("   phan bo kich thuoc nhom:")
    for size in sorted(group_sizes):
        mark = "  <-- gop duoc" if size >= 2 else ""
        print(f"  {size:>3} read-only: {group_sizes[size]:>5} nhom{mark}")
    print()
    print(f"nhom co >= 2 read-only : {collapsible}/{total_groups} "
          f"({100*collapsible/total_groups:.1f}%)")
    print(f"read-only nam trong nhom gop duoc: {in_collapsible}/{read_only_total} "
          f"({100*in_collapsible/read_only_total:.1f}%)")
    print(f"turn co it nhat mot nhom gop duoc: {turns_collapsible}/{turns_with} "
          f"({100*turns_collapsible/turns_with:.1f}%)")
    print(f"read-only / tat ca tool call: {100*read_only_total/all_total:.1f}%")
    print()

    print(f"B) cai `read_files` THAT SU gop duoc: chi nhom lien tiep deu la read_file")
    print(f"   (read_files nhan {{path, symbol?, start_line?, max_bytes?}} nen khong lay")
    print(f"    duoc grep_text/search_files/git_status/repository_tree; max {MAX_BATCH_FILES} file/call)")
    print("   phan bo kich thuoc nhom read_file:")
    for size in sorted(readfile_sizes):
        mark = "  <-- gop duoc" if 2 <= size <= MAX_BATCH_FILES else ""
        if size > MAX_BATCH_FILES:
            mark = f"  <-- vuot tran {MAX_BATCH_FILES}, phai tach nhieu call"
        print(f"  {size:>3} read_file: {readfile_sizes[size]:>5} nhom{mark}")
    print()
    print(f"nhom read_file co >= 2: {rf_collapsible}/{rf_groups} "
          f"({100*rf_collapsible/rf_groups:.1f}%)")
    print(f"read_file nam trong nhom gop duoc: {rf_in_collapsible}/{read_file_total} "
          f"({100*rf_in_collapsible/read_file_total:.1f}%)")
    print(f"read_file gop duoc / tat ca tool call: {100*rf_in_collapsible/all_total:.1f}%")
    if rf_over_cap:
        print(f"nhom vuot tran {MAX_BATCH_FILES}: {rf_over_cap} "
              f"(khong gop duoc trong MOT call)")
    print()
    print("top 8 tool id:")
    for tool_id, count in tools.most_common(8):
        print(f"  {count:>5}  {tool_id}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

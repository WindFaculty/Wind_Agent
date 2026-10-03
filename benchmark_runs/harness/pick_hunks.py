"""Stage selected hunks of one file, leaving the rest of it in the working tree.

`git add -p` is interactive and this workspace has no interactive git, so
splitting a file across two commits means building the patch by hand. That is
where hand-built patches go wrong: a hunk header carries line offsets, and
dropping a hunk silently invalidates the ones after it. This does it
mechanically instead.

    python pick_hunks.py <file> <keep> [<keep> ...]     # 1-based hunk numbers
    python pick_hunks.py --context 1 <file> <keep> ...  # split merged hunks

`keep` names the hunks to stage, as printed by `pick_hunks.py <file>`. Hunks
not named stay in the working tree, so a second call with the complement
stages the rest and the file is fully committed across two commits.

`--context N` narrows the diff context. One added line per concern is often
merged into a single hunk at the default 3, and then the two concerns cannot
be split -- a smaller context separates them. N is passed straight to
`git diff -U`, so the same holds for any N.

The patch is applied with `git apply --cached`, so it touches the index only
and never the working tree -- a mistake costs an `git reset`, not an edit.
"""
import re
import subprocess
import sys

HUNK = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")


def hunks(path, context=3):
    # Bytes, not `text=True`: universal-newline mode rewrites CRLF to LF, and
    # the rewritten context lines then match nothing in the index. The failure
    # is a bare "patch does not apply", which points at the wrong cause.
    raw = subprocess.run(
        ["git", "diff", f"-U{context}", "--", path],
        capture_output=True, check=True,
    ).stdout.decode("utf-8", "replace")
    lines = raw.splitlines(keepends=True)
    header, groups, current = [], [], None
    for line in lines:
        if line.startswith("@@"):
            current = [line]
            groups.append(current)
        elif current is None:
            header.append(line)
        else:
            current.append(line)
    return "".join(header), groups


def main(argv):
    context = 3
    if "--context" in argv:
        at = argv.index("--context")
        try:
            context = int(argv[at + 1])
        except (IndexError, ValueError):
            print("--context can n an so nguyen")
            return 2
        argv = argv[:at] + argv[at + 2:]
    if len(argv) < 3:
        print(__doc__)
        return 2
    path = argv[1]
    wanted = {int(n) for n in argv[2:] if n.isdigit()}
    header, groups = hunks(path, context)

    if not wanted:
        print(f"{path}: {len(groups)} hunk")
        for number, group in enumerate(groups, 1):
            body = "".join(group[1:])
            added = sum(1 for l in group[1:] if l.startswith("+"))
            removed = sum(1 for l in group[1:] if l.startswith("-"))
            head = next((l.strip() for l in body.splitlines() if l.strip()), "")
            print(f"  [{number:>2}] +{added:<3} -{removed:<3} {head[:88]}")
        return 0

    missing = sorted(n for n in wanted if n < 1 or n > len(groups))
    if missing:
        print(f"hunk khong ton tai: {missing} (file co {len(groups)})")
        return 1

    patch = header + "".join(
        l for n, g in enumerate(groups, 1) if n in wanted for l in g
    )
    if not patch:
        print("khong co hunk nao duoc chon")
        return 1
    result = subprocess.run(
        ["git", "apply", "--cached", "-"],
        input=patch.encode("utf-8", "replace"), capture_output=True,
    )
    if result.returncode != 0:
        print("git apply that bai:\n" + result.stderr.decode("utf-8", "replace"))
        return 1
    kept = len(wanted)
    print(f"da stage {kept}/{len(groups)} hunk cua {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

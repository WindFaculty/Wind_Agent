"""Creates the deterministic `e23-notes` fixture repository for E23.

Usage (from repo root):
  python -I tools/e23/prepare_repo.py --out <dir> [--force] [--run-tests]

The repository is a tiny offline Python project (stdlib unittest) with the
initial CLI (add/list) and a `.e23-fail-once` marker used by the controlled
retry task. It never calls the network or any model.
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import stat
import subprocess
import sys
from pathlib import Path
from typing import Any

VERSION = "e23-notes-v1"
MARKER = ".e23-fixture.json"
FAIL_ONCE = ".e23-fail-once"

NOTESLIB = '''"""Đọc và ghi ghi chú đơn giản cho kịch bản E23."""
from __future__ import annotations

import json
from pathlib import Path

DEFAULT_PATH = Path("notes.json")


def load_notes(path: Path = DEFAULT_PATH) -> list[dict]:
    if not path.exists():
        return []
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError:
        return []
    return data if isinstance(data, list) else []


def save_notes(notes: list[dict], path: Path = DEFAULT_PATH) -> None:
    path.write_text(json.dumps(notes, ensure_ascii=False, indent=2), encoding="utf-8")


def add_note(text: str, path: Path = DEFAULT_PATH) -> dict:
    note = {"text": text.strip()}
    notes = load_notes(path)
    notes.append(note)
    save_notes(notes, path)
    return note


def list_notes(path: Path = DEFAULT_PATH) -> list[dict]:
    return load_notes(path)
'''

NOTES_CLI = '''#!/usr/bin/env python3
"""CLI quản lý ghi chú cho kịch bản E23."""
from __future__ import annotations

import argparse
import json
from noteslib import add_note, list_notes


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Quản lý ghi chú đơn giản.")
    sub = parser.add_subparsers(dest="command", required=True)
    add = sub.add_parser("add", help="Thêm ghi chú")
    add.add_argument("text")
    sub.add_parser("list", help="Liệt kê ghi chú")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    if args.command == "add":
        note = add_note(args.text)
        print(json.dumps(note, ensure_ascii=False))
        return 0
    if args.command == "list":
        print(json.dumps(list_notes(), ensure_ascii=False))
        return 0
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
'''

TEST_NOTES = '''import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from noteslib import add_note, list_notes  # noqa: E402


class NotesTests(unittest.TestCase):
    def test_add_and_list_roundtrip(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "notes.json"
            add_note("Xin chào #Python", path)
            self.assertEqual([n["text"] for n in list_notes(path)], ["Xin chào #Python"])

    def test_missing_file_is_empty(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(list_notes(Path(tmp) / "missing.json"), [])


if __name__ == "__main__":
    unittest.main()
'''

README = '''# e23-notes

Repo thử nhỏ cho kịch bản nghiệm thu E23 (offline, Python stdlib).

## Lệnh hiện có

```powershell
python notes.py add "Nội dung #tag"
python notes.py list
python -m unittest discover -s tests -v
```

## Mục tiêu tính năng E23

Thêm `python notes.py stats` thống kê số ghi chú và số ghi chú theo tag
(token bắt đầu bằng `#`, không phân biệt hoa/thường), in JSON.

Tệp `.e23-fail-once` là marker dùng cho ca retry có kiểm soát của kịch bản.
'''


def _git(repo: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess[str]:
    env = {**os.environ, "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0"}
    result = subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=env,
    )
    if check and result.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed: {result.stderr.strip()}")
    return result


def prepare_repo(out_dir: str | os.PathLike[str], force: bool = False) -> dict[str, Any]:
    """Writes the fixture files and creates one initial commit."""
    repo = Path(out_dir).resolve()
    if repo.exists() and any(repo.iterdir()):
        if not force:
            raise FileExistsError(
                f"{repo} already exists and is not empty; pass --force to replace it"
            )
        def _force_remove(func: Any, path: str, _exc: Any) -> None:
            os.chmod(path, stat.S_IWRITE | stat.S_IREAD)
            func(path)

        if sys.version_info >= (3, 12):
            shutil.rmtree(repo, onexc=_force_remove)
        else:
            shutil.rmtree(repo, onerror=_force_remove)
    repo.mkdir(parents=True, exist_ok=True)
    (repo / "tests").mkdir(exist_ok=True)

    files = {
        "noteslib.py": NOTESLIB,
        "notes.py": NOTES_CLI,
        "tests/test_notes.py": TEST_NOTES,
        "README.md": README,
        FAIL_ONCE: "",
        MARKER: json.dumps({"fixture": "e23-notes", "version": VERSION}, indent=2) + "\n",
    }
    for relative, content in files.items():
        target = repo / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8", newline="\n")

    _git(repo, "init", "-q")
    _git(repo, "config", "core.autocrlf", "false")
    _git(repo, "config", "user.name", "E23 Fixture")
    _git(repo, "config", "user.email", "e23@example.invalid")
    _git(repo, "branch", "-M", "main")
    _git(repo, "add", "-A")
    _git(repo, "commit", "-q", "-m", "init e23 notes fixture")
    revision = _git(repo, "rev-parse", "HEAD").stdout.strip()
    return {"repo": str(repo), "revision": revision, "files": sorted(files)}


def run_tests(repo: str | os.PathLike[str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-m", "unittest", "discover", "-s", "tests", "-v"],
        cwd=str(repo),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--out",
        default=os.environ.get(
            "E23_REPO_DIR",
            r"D:\data\agent-research\orca\out\ph23-evidence\repo-e23",
        ),
        help="target directory for the fixture repo",
    )
    parser.add_argument("--force", action="store_true", help="replace an existing directory")
    parser.add_argument("--run-tests", action="store_true", help="run the fixture tests")
    args = parser.parse_args(argv)
    info = prepare_repo(args.out, force=args.force)
    if args.run_tests:
        result = run_tests(info["repo"])
        info["tests_ok"] = result.returncode == 0
        info["tests_output"] = (result.stdout + result.stderr).strip()
        if result.returncode != 0:
            print(json.dumps(info, ensure_ascii=False, indent=2))
            return 1
    print(json.dumps(info, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

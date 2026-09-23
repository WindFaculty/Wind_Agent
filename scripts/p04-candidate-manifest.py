"""Record the dirty source candidate without claiming HEAD contains it."""

import hashlib
import json
import pathlib
import subprocess
import sys


def git(*args: str) -> bytes:
    return subprocess.check_output(["rtk", "proxy", "git", *args])


root = pathlib.Path(__file__).resolve().parent.parent
output = pathlib.Path(sys.argv[1]).resolve()
tracked_patch = git("diff", "--binary", "--", ":(exclude)artifacts/product-completion/P04")
status = git("status", "--porcelain=v1", "-uall").decode("utf-8", "replace")
untracked = []
for line in status.splitlines():
    if not line.startswith("?? "):
        continue
    relative = line[3:]
    if relative.startswith("artifacts/product-completion/P04/"):
        continue
    path = root / relative
    if path.is_file():
        untracked.append({"path": relative, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()})

manifest = {
    "head_sha": git("rev-parse", "HEAD").decode().strip(),
    "candidate_sha": None,
    "tracked_diff_sha256": hashlib.sha256(tracked_patch).hexdigest(),
    "untracked_source_files": untracked,
    "status_porcelain": status,
    "note": "Run artifacts are excluded from source candidate hashes to avoid self-reference.",
}
output.parent.mkdir(parents=True, exist_ok=True)
output.write_text(json.dumps(manifest, indent=2), encoding="utf-8")

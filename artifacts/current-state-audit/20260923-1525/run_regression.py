"""Read-only audit runner: execute Cargo regression and preserve bounded text evidence."""

from pathlib import Path
import re
import subprocess
import time


root = Path(__file__).resolve().parents[3]
audit = Path(__file__).resolve().parent
raw = audit / "full-regression.raw.log"
summary = audit / "full-regression.counts.txt"
command = ["cargo", "test", "--workspace", "--locked", "--no-fail-fast"]
started = time.monotonic()

with raw.open("wb") as output:
    process = subprocess.Popen(command, cwd=root, stdout=output, stderr=subprocess.STDOUT)
    try:
        exit_code = process.wait(timeout=1800)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
        exit_code = "TIMEOUT"

text = raw.read_text(encoding="utf-8", errors="replace")
results = re.findall(
    r"test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;",
    text,
)
passed = sum(int(row[1]) for row in results)
failed = sum(int(row[2]) for row in results)
ignored = sum(int(row[3]) for row in results)
failure_blocks = re.findall(r"^---- (.+?) stdout ----$", text, flags=re.MULTILINE)
lines = [
    "command: " + " ".join(command),
    f"exit_code: {exit_code}",
    f"elapsed_seconds: {time.monotonic() - started:.1f}",
    f"test_targets_with_result: {len(results)}",
    f"passed: {passed}",
    f"failed: {failed}",
    f"ignored: {ignored}",
    "failure_blocks:",
    *[f"- {name}" for name in failure_blocks],
]
summary.write_text("\n".join(lines) + "\n", encoding="utf-8")
print("\n".join(lines[:7]))

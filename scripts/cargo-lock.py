#!/usr/bin/env python3
"""Run a command while holding an exclusive lock on the cargo target directory.

WHY THIS EXISTS

    `os error 216` during a test that spawns a process is a BUILD-LOCK flake,
    not a regression: several `cargo build` runs against the same `target/` copy
    `.exe` files into temp directories at once, and Windows refuses the copy. It
    has been mistaken for a real failure repeatedly enough to be worth removing
    mechanically instead of re-running and hoping.

    `--test-threads=1` does NOT prevent it. That controls test-level threads
    inside one cargo invocation; it says nothing about two cargo invocations in
    two processes. The suite `p21_*` families have hit exactly this.

    `CARGO_TARGET_DIR` per agent would work too, but a cold target directory
    means a full dependency rebuild each -- minutes per agent. Serialising
    behind one lock costs one build and no flake.

USAGE

    python scripts/cargo-lock.py cargo test -p wind-model --locked -- --test-threads=1
    python scripts/cargo-lock.py --lock-hold 900    # reserve for N seconds, run nothing

THE LOCK IS NOT REENTRANT AND HAS NO OWNER

    It is a bare exclusive-create lock file with a staleness timeout. If a
    process dies holding it, the next run steals it after STALE_SECONDS rather
    than wedging the repo forever -- a lock that can only be cleared by hand
    gets cleared by `rm`, and the next agent writes its own worse version of the
    same mistake.
"""

from __future__ import annotations

import os
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
LOCK = REPO / "target" / ".cargo-agent.lock"
STALE_SECONDS = 1800
POLL_SECONDS = 2.0


def _steal_if_stale() -> None:
    try:
        age = time.time() - LOCK.stat().st_mtime
    except OSError:
        return
    if age > STALE_SECONDS:
        print(f"[cargo-lock] stealing a lock {age:.0f}s old (stale after {STALE_SECONDS}s)")
        try:
            LOCK.unlink()
        except OSError:
            pass


def acquire() -> None:
    LOCK.parent.mkdir(parents=True, exist_ok=True)
    announced = False
    while True:
        try:
            fd = os.open(LOCK, os.O_CREAT | os.O_EXCL | os.O_WRONLY)
            os.write(fd, f"pid={os.getpid()} at={time.time():.0f}\n".encode())
            os.close(fd)
            if announced:
                print("[cargo-lock] acquired")
            return
        except FileExistsError:
            _steal_if_stale()
            if not announced:
                print("[cargo-lock] another cargo is running; waiting", flush=True)
                announced = True
            time.sleep(POLL_SECONDS)


def main() -> int:
    if len(sys.argv) > 1 and sys.argv[1] == "--lock-hold":
        seconds = int(sys.argv[2]) if len(sys.argv) > 2 else 900
        acquire()
        # Touch the lock repeatedly so it never looks stale while genuinely held.
        #
        # Sleep the remainder rather than a fixed 30s per round. An earlier draft
        # looped `seconds // 30` times, which is 0 for any hold under half a
        # minute, and `max(1, 0)` then turned `--lock-hold 8` into a 30 second
        # hold -- a lock whose own test helper cannot be asked to wait 8 seconds
        # is a lock whose tests lie.
        try:
            remaining = max(1, seconds)
            while remaining > 0:
                nap = min(30, remaining)
                time.sleep(nap)
                remaining -= nap
                LOCK.touch()
        except KeyboardInterrupt:
            pass
        finally:
            try:
                LOCK.unlink()
            except OSError:
                pass
        return 0

    argv = sys.argv[1:]
    if not argv:
        print(__doc__)
        return 2
    acquire()
    try:
        proc = subprocess.run(argv, cwd=REPO)
    finally:
        try:
            LOCK.unlink()
        except OSError:
            pass
    return proc.returncode


if __name__ == "__main__":
    raise SystemExit(main())
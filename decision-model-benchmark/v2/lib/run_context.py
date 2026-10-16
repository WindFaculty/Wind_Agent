"""Shared run-directory helpers for immutable benchmark-v2 executions."""
from __future__ import annotations

import os


def resolve_run_dir(root: str, value: str | None = None) -> str:
    """Resolve an explicit or environment-provided run directory.

    The legacy default remains available for compatibility. New runs should
    always pass --run-dir or set WINDAGENT_BENCHMARK_RUN_DIR to avoid replacing
    earlier evidence.
    """
    requested = value or os.environ.get("WINDAGENT_BENCHMARK_RUN_DIR")
    if requested:
        return os.path.abspath(requested)
    return os.path.join(root, "results", "benchmark-v2")

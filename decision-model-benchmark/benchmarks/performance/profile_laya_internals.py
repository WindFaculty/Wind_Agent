"""Where do the ~100 fixed milliseconds inside Laya.predict actually go?

The probe showed 1 question = 108 ms and 3 questions = 124 ms. Tripling the
question count adds only 16 ms, so ~100 ms is a per-CALL fixed cost independent
of the work. That is the number Phase 8 has to explain before anyone proposes
optimising it, so profile it instead of guessing.

Uses cProfile on the real predict path plus torch's own CUDA event timings.
"""
import cProfile
import io
import os
import pstats
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "laya"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from laya_adapter import LayaAdapter  # noqa: E402

STATE = "Hi, we were billed twice for March. Please refund the duplicate today."
Q1 = {"a": {"type": "choice", "instructions": "What next?",
            "criteria": {"x": "1", "y": "2", "z": "3", "w": "4"}}}


def main():
    import torch
    ad = LayaAdapter("english", device="cuda")
    ad.load()

    for _ in range(40):
        ad.agent.predict(STATE, Q1)

    # torch profiler-free decomposition: is the CUDA work even the bottleneck?
    torch.cuda.synchronize()
    t0 = time.perf_counter()
    N = 40
    for _ in range(N):
        ad.agent.predict(STATE, Q1)
    torch.cuda.synchronize()
    wall = (time.perf_counter() - t0) / N * 1000
    print(f"wall per call (sync'd): {wall:.2f} ms", flush=True)

    prof = cProfile.Profile()
    prof.enable()
    for _ in range(30):
        ad.agent.predict(STATE, Q1)
    prof.disable()
    s = io.StringIO()
    pstats.Stats(prof, stream=s).sort_stats("cumulative").print_stats(28)
    print(s.getvalue(), flush=True)

    s2 = io.StringIO()
    pstats.Stats(prof, stream=s2).sort_stats("tottime").print_stats(18)
    print(s2.getvalue(), flush=True)


if __name__ == "__main__":
    main()
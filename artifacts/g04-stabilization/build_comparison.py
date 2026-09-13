import json, pathlib, datetime

RESULTS = pathlib.Path(r"D:\code_ca_nhan\WindAgent\artifacts\g04-stabilization\results")
OUT = pathlib.Path(r"D:\code_ca_nhan\WindAgent\artifacts\g04-stabilization\09-opencode-comparison.json")

def load(phase):
    return json.loads((RESULTS / phase / "summary.json").read_text(encoding="utf-8"))

base, after, af = load("baseline"), load("after"), load("after_flash")

KEEP = ("runs", "successes", "success_rate", "grader_passes", "protected_violations",
        "timeouts", "wall_seconds", "model_calls", "tool_calls",
        "input_tokens", "output_tokens", "reasoning_tokens", "cost_usd", "duplicate_calls")

def stats(phase_sum, agent):
    d = phase_sum["agents"][agent]
    return {k: d.get(k) for k in KEEP}

def delta(before, aft):
    out = {}
    for k in ("success_rate",):
        if before.get(k) is not None and aft.get(k) is not None:
            out[k] = {"before": before[k], "after": aft[k], "delta": round(aft[k] - before[k], 4)}
    for k in ("wall_seconds", "model_calls", "tool_calls", "input_tokens",
              "output_tokens", "reasoning_tokens", "cost_usd", "duplicate_calls"):
        b, a = before.get(k), aft.get(k)
        if b and a and b.get("median") is not None and a.get("median") is not None:
            bm, am = b["median"], a["median"]
            pct = None if bm == 0 else round(100.0 * (am - bm) / bm, 1)
            out[k] = {"before_median": bm, "after_median": am, "delta_pct": pct}
    return out

comparison = {
    "generated_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
    "model_arms": {
        "baseline": "wind=kira/glm-5.3-flash | opencode=openrouter/z-ai/glm-5.3-flash",
        "after": "wind=kira/glm-5.3-flash | opencode=kira/glm-5.3-free",
        "after_flash": "wind=kira/glm-5.3-flash | opencode=kira/glm-5.3-flash",
    },
    "arms": {
        "baseline": {"wind": stats(base, "wind"), "opencode": stats(base, "opencode")},
        "after": {"wind": stats(after, "wind"), "opencode": stats(after, "opencode")},
        "after_flash": {"wind": "see arms.after.wind (same frozen binary and model)", "opencode": stats(af, "opencode")},
    },
    "wind_before_after": delta(stats(base, "wind"), stats(after, "wind")),
    "fair_comparison_glm_5_3_flash": {
        "wind": stats(after, "wind"),
        "opencode": stats(af, "opencode"),
        "note": "Primary like-for-like comparison: same model (GLM-5.3-Flash) through the KiraAI gateway for both agents.",
    },
    "reference_opencode_glm_5_3_free": stats(after, "opencode"),
    "per_task_fair": {
        "wind": after["agents"]["wind"]["per_task"],
        "opencode": af["agents"]["opencode"]["per_task"],
    },
    "limitations": [
        "Baseline phase used n=1 run/task (cost/time budget) and OpenCode baseline ran on OpenRouter z-ai/glm-5.3-flash; after/after_flash use n=3 runs/task.",
        "KiraAI's OpenAI-compatible endpoint does not report token usage to OpenCode, so OpenCode token/cost metrics are unavailable (recorded as 0 = UNKNOWN, not zero).",
        "Wind usage is KiraAI-billed and reported via the model gateway; cost is provider-reported (openrouter-usage source) where available.",
        "The user-requested 'after' arm ran OpenCode on glm-5.3-free (KiraAI free tier of GLM-5.3), which is a different model than Wind's glm-5.3-flash; that arm is not a like-for-like comparison.",
        "Wind benchmark runs used the frozen binary artifacts/g04-stabilization/bin/wind-after.exe built from the working tree (fix2 regression, 390 tests pass).",
        "One Wind timeout remains (A-FEAT-04 run-1, 900 s cap, grader still passed); OpenCode had no timeouts.",
        "n=3 runs/task per arm; 6 tasks; results are indicative, not statistically conclusive.",
    ],
    "evidence_paths": {
        "baseline": "artifacts/g04-stabilization/results/baseline/",
        "after": "artifacts/g04-stabilization/results/after/",
        "after_flash": "artifacts/g04-stabilization/results/after_flash/",
        "frozen_wind_binary": "artifacts/g04-stabilization/bin/wind-after.exe",
        "harness": "artifacts/g04-stabilization/harness.py",
    },
}

OUT.write_text(json.dumps(comparison, indent=2, ensure_ascii=True), encoding="utf-8")

# quick console summary
for name, arm in (("fair/wind", stats(after, "wind")), ("fair/opencode", stats(af, "opencode"))):
    print(name, "success", arm["successes"], "/", arm["runs"],
          "protected", arm["protected_violations"], "timeouts", arm["timeouts"],
          "wall_med", arm["wall_seconds"]["median"], "models_med", arm["model_calls"]["median"],
          "tools_med", arm["tool_calls"]["median"])
print("wind before->after:", json.dumps(comparison["wind_before_after"], indent=1))
print("wrote", OUT)

# Pipeline status review

{
  "schema": "pipeline-status-review-v1",
  "run_id": "20261015T1556Z-deem9b-q4km-full-audit",
  "reviewed_at_utc": "2026-10-15T18:29:55.023913+00:00",
  "recorded_pipeline_status": "PARTIAL",
  "original_pipeline_status_preserved": true,
  "recorded_errors_review": [
    {
      "phase": "dataset",
      "classification": "FALSE_POSITIVE",
      "reason": "The repair manifest is PASS, has zero unresolved strings, reports 100 changed strings, and confirms unchanged ground truth. Original and repaired synthetic quality predictions and all parity arms were produced.",
      "evidence": [
        "inputs/cases-v2-utf8-repair.json",
        "predictions/deem-llamacpp-q4km__new_synthetic.jsonl",
        "parity/arm-bf16.json",
        "parity/arm-q4cuda.json",
        "parity/arm-q4cpu.json"
      ]
    },
    {
      "phase": "verify",
      "classification": "REPAIRED_AND_RERUN",
      "reason": "The initial validator could not find the repaired synthetic dataset audit. That audit has now been generated from the exact repaired input and its hash matches the repair manifest. The Windows UTF-8 BOM reader issue and dataset-limited parity classification were fixed in the validator. The first parity merge also treated a non-empty map of null inference errors as a runtime error; the classifier now checks actual error values and the reviewed merge was regenerated.",
      "evidence": [
        "dataset/dataset-audit-new_synthetic.json",
        "inputs/cases-v2-utf8-repair.json",
        "parity/parity-bf16-vs-q4km-reviewed.json",
        "verification/verification-final.json"
      ]
    },
    {
      "phase": "memory-pressure-followup",
      "classification": "EXECUTED_WITH_FAILURE",
      "reason": "A controlled 4 GiB pressure run completed 100/100 requests, the 30 s hold, and 10/10 recovery requests with zero OOM, but in-server available RAM did not recover to the configured tolerance. Two earlier larger allocations stopped at the configured reserve without OOM. A separate observation 116.202 s after completion found RAM recovered after server shutdown.",
      "evidence": [
        "stress/memory-pressure-review.json",
        "stress/memory-pressure-review-moderate.json",
        "stress/memory-pressure-review-low.json",
        "stress/memory-pressure-post-shutdown-observation.json",
        "verification/verification-memory-pressure.json"
      ]
    }
  ],
  "authoritative_parity_merge": "parity/parity-bf16-vs-q4km-reviewed.json",
  "authoritative_verification": "verification/verification-memory-pressure.json",
  "verification_status": "VERIFICATION_FAILED",
  "benchmark_status": "BENCHMARK_INVALID",
  "verification_counts": {
    "checks": 590,
    "pass": 585,
    "fail": 1,
    "not_run": 4
  },
  "not_run_reasons": [
    "Parity minimum 200 was not met: all 142 available independent template groups were evaluated in each arm."
  ],
  "note": "This review supplements pipeline-status.json and preserves the original pipeline status and original verification artifacts. The authoritative verification now records the executed in-server memory-pressure recovery failure.",
  "memory_pressure_followup": {
    "classification": "EXECUTED_WITH_IN_SERVER_MEMORY_RECOVERY_FAILURE",
    "selected_artifact": "stress/memory-pressure-review-low.json",
    "post_shutdown_observation": "stress/memory-pressure-post-shutdown-observation.json",
    "pressure_requests": "100/100",
    "hold_seconds": "30/30",
    "recovery_requests": "10/10",
    "oom_count": 0,
    "available_ram_recovered_while_server_running": false,
    "available_ram_recovered_after_server_shutdown": true,
    "post_shutdown_observation_delay_s": 116.202,
    "reason": "The Q4 server remained responsive under 4 GiB memory pressure and recovered all requests, but available host RAM stayed outside the configured tolerance until the server exited. The separate post-shutdown observation recorded recovery; this does not turn the in-server pressure result into PASS."
  }
}

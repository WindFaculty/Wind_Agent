# Pipeline status review

{
  "schema": "pipeline-status-review-v1",
  "run_id": "20261015T1556Z-deem9b-q4km-full-audit",
  "reviewed_at_utc": "2026-10-15T18:12:00Z",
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
    }
  ],
  "authoritative_parity_merge": "parity/parity-bf16-vs-q4km-reviewed.json",
  "authoritative_verification": "verification/verification-final.json",
  "verification_status": "PARTIALLY_VERIFIED",
  "benchmark_status": "BENCHMARK_PARTIALLY_VALID",
  "verification_counts": {
    "checks": 590,
    "pass": 585,
    "fail": 0,
    "not_run": 5
  },
  "not_run_reasons": [
    "Parity minimum 200 was not met: all 142 available independent template groups were evaluated in each arm.",
    "Synthetic allocation memory-pressure injection was not run."
  ],
  "note": "This review supplements pipeline-status.json and does not overwrite it or the original verification.json."
}

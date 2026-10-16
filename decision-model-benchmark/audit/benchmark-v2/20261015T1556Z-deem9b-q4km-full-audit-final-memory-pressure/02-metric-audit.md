# Audit metric

- Validator status: `VERIFICATION_FAILED`.
- Quality: `{"deem-llamacpp-q4km__new_synthetic": {"n": 108, "correct": 79, "errors": 29, "accuracy": 0.731481, "ci95_low": 0.64101, "ci95_high": 0.806051, "error_rate": 0.268519, "error_ci95_low": 0.193949, "error_ci95_high": 0.35899, "ci_method": "Wilson score interval, z=1.959963985"}, "deem-llamacpp-q4km__original_623": {"n": 623, "correct": 430, "errors": 193, "accuracy": 0.690209, "ci95_low": 0.652825, "ci95_high": 0.725261, "error_rate": 0.309791, "error_ci95_low": 0.274739, "error_ci95_high": 0.347175, "ci_method": "Wilson score interval, z=1.959963985"}}`.
- Independent validator tính lại accuracy/Wilson CI, confusion matrix, per-class P/R/F1, Macro F1, balanced accuracy, critical taxonomy, probability metrics và raw latency samples.
- Invalid output không bị loại khỏi accuracy denominator.

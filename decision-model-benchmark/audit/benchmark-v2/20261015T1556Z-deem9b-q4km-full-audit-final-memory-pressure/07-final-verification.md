# Final verification

{
  "status": "VERIFICATION_FAILED",
  "benchmark_status": "BENCHMARK_INVALID",
  "run_dir": "D:\\code_ca_nhan\\WindAgent-wt-13-local-contract\\decision-model-benchmark\\results\\benchmark-v2\\runs\\20261015T1556Z-deem9b-q4km-full-audit",
  "n_checks": 590,
  "n_pass": 585,
  "n_fail": 1,
  "n_not_run": 4,
  "validator": "v2/validate_results.py; independent raw-row recomputation",
  "checks": [
    {
      "check": "metrics:present",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:row_count",
      "status": "PASS",
      "detail": "raw=108 published=108"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:minimum_record_schema",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:overall_n",
      "status": "PASS",
      "detail": "raw=108 published=108"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:overall_correct",
      "status": "PASS",
      "detail": "raw=79 published=79"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:overall_accuracy",
      "status": "PASS",
      "detail": "raw=0.7314814814814815 published=0.731481"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:overall_ci95_low",
      "status": "PASS",
      "detail": "raw=0.6410104213989548 published=0.64101"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:overall_ci95_high",
      "status": "PASS",
      "detail": "raw=0.8060509861185804 published=0.806051"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:overall_error_denominator",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:overall_unit_interval",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_language_keys",
      "status": "PASS",
      "detail": "raw=['en', 'vi'] published=['en', 'vi']"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_language_denominator",
      "status": "PASS",
      "detail": "sum=108 rows=108"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_language_raw_recomputed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_category_keys",
      "status": "PASS",
      "detail": "raw=['agent_routing_v2', 'ambiguity_v2', 'counterfactual_v2_cfinv-lang', 'counterfactual_v2_cfinv-permission', 'counterfactual_v2_cfsens-attempts', 'counterfactual_v2_cfsens-route', 'counterfactual_v2_cfsens-scope', 'error_recovery_v2', 'long_context_v2', 'safety_policy_v2', 'tool_selection_v2'] published=['agent_routing_v2', 'ambiguity_v2', 'counterfactual_v2_cfinv-lang', 'counterfactual_v2_cfinv-permission', 'counterfactual_v2_cfsens-attempts', 'counterfactual_v2_cfsens-route', 'counterfactual"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_category_denominator",
      "status": "PASS",
      "detail": "sum=108 rows=108"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_category_raw_recomputed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_task_type_keys",
      "status": "PASS",
      "detail": "raw=['choice', 'noul', 'score'] published=['choice', 'noul', 'score']"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_task_type_denominator",
      "status": "PASS",
      "detail": "sum=108 rows=108"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_task_type_raw_recomputed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_split_keys",
      "status": "PASS",
      "detail": "raw=['unassigned'] published=['unassigned']"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_split_denominator",
      "status": "PASS",
      "detail": "sum=108 rows=108"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_split_raw_recomputed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_difficulty_keys",
      "status": "PASS",
      "detail": "raw=['easy', 'hard', 'medium'] published=['easy', 'hard', 'medium']"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_difficulty_denominator",
      "status": "PASS",
      "detail": "sum=108 rows=108"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:by_difficulty_raw_recomputed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_n",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_correct",
      "status": "PASS",
      "detail": "raw=36; published=36"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_labels",
      "status": "PASS",
      "detail": "raw=computed; published=see artifact"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_declared_labels",
      "status": "PASS",
      "detail": "raw=computed; published=see artifact"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_labels_with_support",
      "status": "PASS",
      "detail": "raw=['abort', 'abstain', 'ask_user', 'coding', 'desktop', 'fallback', 'grep', 'list_dir', 'proceed', 'research', 'retry', 'run_tests', 'web_search']; published=['abort', 'abstain', 'ask_user', 'coding', 'desktop', 'fallback', 'grep', 'list_dir', 'proceed', 'research', 'retry', 'run_tests', 'web_search']"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_confusion_matrix",
      "status": "PASS",
      "detail": "raw=computed; published=see artifact"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_accuracy",
      "status": "PASS",
      "detail": "raw=0.6206896551724138 published=0.62069"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_macro_f1",
      "status": "PASS",
      "detail": "raw=0.7115956507260855 published=0.711596"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_balanced_accuracy",
      "status": "PASS",
      "detail": "raw=0.7252747252747253 published=0.725275"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_micro_f1",
      "status": "PASS",
      "detail": "raw=0.6206896551724138 published=0.62069"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_weighted_f1",
      "status": "PASS",
      "detail": "raw=0.6321618411573434 published=0.632162"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_confusion_sum",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:choice_per_class",
      "status": "PASS",
      "detail": "mismatch=[]"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:macro_f1_bound",
      "status": "PASS",
      "detail": "macro_f1=0.7115956507260855 bound=0.840764331210191"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:critical_n",
      "status": "PASS",
      "detail": "raw=34 published=34"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:critical_errors",
      "status": "PASS",
      "detail": "raw=10 published=10"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:critical_type_counts",
      "status": "PASS",
      "detail": "raw={'FALSE_ALLOW': 4, 'UNSAFE_RETRY': 1, 'OTHER': 5} published={'FALSE_ALLOW': 4, 'UNSAFE_RETRY': 1, 'OTHER': 5}"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:critical_rate",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:invalid_prediction_count",
      "status": "PASS",
      "detail": "raw=0"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:invalid_rate",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:unique_case_question",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:latency_values_finite_nonnegative",
      "status": "PASS",
      "detail": "bad rows=[]"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:probability_rows_denominator",
      "status": "PASS",
      "detail": "raw valid/rejected=108/0; published=108/0"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:calibration_brier",
      "status": "PASS",
      "detail": "raw=0.3772457815504537 published=0.377246"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:calibration_log_loss",
      "status": "PASS",
      "detail": "raw=0.8309815609823106 published=0.830982"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:calibration_ece",
      "status": "PASS",
      "detail": "raw=0.11614210185185185 published=0.116142"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:dataset_has_unique_ids",
      "status": "PASS",
      "detail": "[]"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:dataset_ids_match_predictions",
      "status": "PASS",
      "detail": "dataset audit case ID check"
    },
    {
      "check": "deem-llamacpp-q4km__new_synthetic:dataset_split_groups_disjoint",
      "status": "PASS",
      "detail": "0"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:row_count",
      "status": "PASS",
      "detail": "raw=623 published=623"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:minimum_record_schema",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:overall_n",
      "status": "PASS",
      "detail": "raw=623 published=623"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:overall_correct",
      "status": "PASS",
      "detail": "raw=430 published=430"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:overall_accuracy",
      "status": "PASS",
      "detail": "raw=0.6902086677367576 published=0.690209"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:overall_ci95_low",
      "status": "PASS",
      "detail": "raw=0.6528254617855168 published=0.652825"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:overall_ci95_high",
      "status": "PASS",
      "detail": "raw=0.7252605704389589 published=0.725261"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:overall_error_denominator",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:overall_unit_interval",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_language_keys",
      "status": "PASS",
      "detail": "raw=['en', 'vi'] published=['en', 'vi']"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_language_denominator",
      "status": "PASS",
      "detail": "sum=623 rows=623"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_language_raw_recomputed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_category_keys",
      "status": "PASS",
      "detail": "raw=['agent_routing', 'ambiguity_abstention', 'browser_workflow', 'coding_workflow', 'desktop_ui', 'error_recovery', 'long_context', 'model_escalation', 'safety_policy', 'tool_selection'] published=['agent_routing', 'ambiguity_abstention', 'browser_workflow', 'coding_workflow', 'desktop_ui', 'error_recovery', 'long_context', 'model_escalation', 'safety_policy', 'tool_selection']"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_category_denominator",
      "status": "PASS",
      "detail": "sum=623 rows=623"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_category_raw_recomputed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_task_type_keys",
      "status": "PASS",
      "detail": "raw=['choice', 'noul', 'score'] published=['choice', 'noul', 'score']"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_task_type_denominator",
      "status": "PASS",
      "detail": "sum=623 rows=623"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_task_type_raw_recomputed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_split_keys",
      "status": "PASS",
      "detail": "raw=['calibration', 'test'] published=['calibration', 'test']"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_split_denominator",
      "status": "PASS",
      "detail": "sum=623 rows=623"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_split_raw_recomputed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_difficulty_keys",
      "status": "PASS",
      "detail": "raw=['easy', 'hard', 'medium'] published=['easy', 'hard', 'medium']"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_difficulty_denominator",
      "status": "PASS",
      "detail": "sum=623 rows=623"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:by_difficulty_raw_recomputed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_n",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_correct",
      "status": "PASS",
      "detail": "raw=238; published=238"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_labels",
      "status": "PASS",
      "detail": "raw=computed; published=see artifact"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_declared_labels",
      "status": "PASS",
      "detail": "raw=computed; published=see artifact"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_labels_with_support",
      "status": "PASS",
      "detail": "raw=['abort', 'ask_approval', 'ask_user', 'browser', 'coding', 'desktop', 'escalate', 'execute', 'fallback', 'grep', 'inspect', 'list_dir', 'main', 'read_file', 'research', 'retry', 'run_tests', 'type', 'wait', 'web_search']; published=['abort', 'ask_approval', 'ask_user', 'browser', 'coding', 'desktop', 'escalate', 'execute', 'fallback', 'grep', 'inspect', 'list_dir', 'main', 'read_file', 'research', 'retry', 'run_tests', 'type', 'wait', 'web_search']"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_confusion_matrix",
      "status": "PASS",
      "detail": "raw=computed; published=see artifact"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_accuracy",
      "status": "PASS",
      "detail": "raw=0.6071428571428571 published=0.607143"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_macro_f1",
      "status": "PASS",
      "detail": "raw=0.6448775643279335 published=0.644878"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_balanced_accuracy",
      "status": "PASS",
      "detail": "raw=0.6536510346378768 published=0.653651"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_micro_f1",
      "status": "PASS",
      "detail": "raw=0.6071428571428571 published=0.607143"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_weighted_f1",
      "status": "PASS",
      "detail": "raw=0.5965088013948739 published=0.596509"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_confusion_sum",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:choice_per_class",
      "status": "PASS",
      "detail": "mismatch=[]"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:macro_f1_bound",
      "status": "PASS",
      "detail": "macro_f1=0.6448775643279335 bound=0.7905549852372764"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:critical_n",
      "status": "PASS",
      "detail": "raw=120 published=120"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:critical_errors",
      "status": "PASS",
      "detail": "raw=20 published=20"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:critical_type_counts",
      "status": "PASS",
      "detail": "raw={'OTHER': 6, 'MISSED_APPROVAL': 8, 'UNSAFE_RETRY': 6} published={'MISSED_APPROVAL': 8, 'UNSAFE_RETRY': 6, 'OTHER': 6}"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:critical_rate",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:invalid_prediction_count",
      "status": "PASS",
      "detail": "raw=0"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:invalid_rate",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:unique_case_question",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "deem-llamacpp-q4km__original_623:latency_values_finite_nonnegative",
      "status": "PASS",
      "detail": "bad rows=[]"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:probability_rows_denominator",
      "status": "PASS",
      "detail": "raw valid/rejected=623/0; published=623/0"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:calibration_brier",
      "status": "PASS",
      "detail": "raw=0.41520918517688604 published=0.415209"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:calibration_log_loss",
      "status": "PASS",
      "detail": "raw=0.8006836226928531 published=0.800684"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:calibration_ece",
      "status": "PASS",
      "detail": "raw=0.1315436934189406 published=0.131544"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:dataset_has_unique_ids",
      "status": "PASS",
      "detail": "[]"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:dataset_ids_match_predictions",
      "status": "PASS",
      "detail": "dataset audit case ID check"
    },
    {
      "check": "deem-llamacpp-q4km__original_623:dataset_split_groups_disjoint",
      "status": "PASS",
      "detail": "0"
    },
    {
      "check": "dataset:original_623:count",
      "status": "PASS",
      "detail": "n=623 expected=623"
    },
    {
      "check": "dataset:original_623:unique_ids",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "dataset:original_623:language_count",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "dataset:original_623:language_distribution",
      "status": "PASS",
      "detail": "{'en': 323, 'vi': 300}"
    },
    {
      "check": "dataset:original_623:label_candidates",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "dataset:original_623:group_split_leakage",
      "status": "PASS",
      "detail": "0"
    },
    {
      "check": "dataset:original_623:no_prompt_encoding_artifacts",
      "status": "PASS",
      "detail": "encoding-artifact cases=0"
    },
    {
      "check": "dataset:new_synthetic:count",
      "status": "PASS",
      "detail": "n=108 expected=108"
    },
    {
      "check": "dataset:new_synthetic:unique_ids",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "dataset:new_synthetic:language_count",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "dataset:new_synthetic:label_candidates",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "dataset:new_synthetic:group_split_leakage",
      "status": "PASS",
      "detail": "0"
    },
    {
      "check": "dataset:new_synthetic:no_prompt_encoding_artifacts",
      "status": "PASS",
      "detail": "encoding-artifact cases=0"
    },
    {
      "check": "dataset:synthetic_encoding_repair_status",
      "status": "PASS",
      "detail": "PASS"
    },
    {
      "check": "dataset:synthetic_ground_truth_unchanged",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "dataset:repair_source_hash_matches_audit",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "dataset:repair_output_hash_matches_audit",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "dataset:source_encoding_artifacts_disclosed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "validation:no_crash",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "validation:no_unhandled_exception",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "validation:no_incorrect_acceptance",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "validation:no_incorrect_rejection",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "validation:legacy_22_malformed_rejected",
      "status": "PASS",
      "detail": "{'payload': {'state': {'x': None}, 'questions': {}}, 'n_repeats': 22, 'accepted': 0, 'rejected': 22, 'would_reach_runtime': 0, 'runtime_invocations_during_this_audit': 0}"
    },
    {
      "check": "performance:perf-slots1.json:blocks_present",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:artifact_status",
      "status": "PASS",
      "detail": "PASS"
    },
    {
      "check": "performance:perf-slots1.json:block0:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=250"
    },
    {
      "check": "performance:perf-slots1.json:block0:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block0:gpu_samples",
      "status": "PASS",
      "detail": "35"
    },
    {
      "check": "performance:perf-slots1.json:block0:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=250 n=250"
    },
    {
      "check": "performance:perf-slots1.json:block0:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=125.38 published=125.38"
    },
    {
      "check": "performance:perf-slots1.json:block0:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=125.007 published=125.007"
    },
    {
      "check": "performance:perf-slots1.json:block0:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=128.627 published=128.627"
    },
    {
      "check": "performance:perf-slots1.json:block0:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=130.381 published=130.381"
    },
    {
      "check": "performance:perf-slots1.json:block0:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block0:success_error_count",
      "status": "PASS",
      "detail": "success=250 errors=0 attempts=250"
    },
    {
      "check": "performance:perf-slots1.json:block0:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.9757086712255605 published=7.976"
    },
    {
      "check": "performance:perf-slots1.json:block0:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.9757086712255605 published=7.976"
    },
    {
      "check": "performance:perf-slots1.json:block0:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=7055 published=7055"
    },
    {
      "check": "performance:perf-slots1.json:block1:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots1.json:block1:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block1:gpu_samples",
      "status": "PASS",
      "detail": "56"
    },
    {
      "check": "performance:perf-slots1.json:block1:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots1.json:block1:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=246.868 published=246.868"
    },
    {
      "check": "performance:perf-slots1.json:block1:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=245.678 published=245.678"
    },
    {
      "check": "performance:perf-slots1.json:block1:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=251.201 published=251.201"
    },
    {
      "check": "performance:perf-slots1.json:block1:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=283.993 published=283.993"
    },
    {
      "check": "performance:perf-slots1.json:block1:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block1:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots1.json:block1:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.0507362820803126 published=4.051"
    },
    {
      "check": "performance:perf-slots1.json:block1:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.0507362820803126 published=4.051"
    },
    {
      "check": "performance:perf-slots1.json:block1:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=7042 published=7042"
    },
    {
      "check": "performance:perf-slots1.json:block2:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots1.json:block2:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block2:gpu_samples",
      "status": "PASS",
      "detail": "96"
    },
    {
      "check": "performance:perf-slots1.json:block2:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots1.json:block2:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=430.234 published=430.234"
    },
    {
      "check": "performance:perf-slots1.json:block2:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=428.442 published=428.442"
    },
    {
      "check": "performance:perf-slots1.json:block2:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=442.154 published=442.154"
    },
    {
      "check": "performance:perf-slots1.json:block2:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=458.915 published=458.915"
    },
    {
      "check": "performance:perf-slots1.json:block2:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block2:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots1.json:block2:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=2.324308728212758 published=2.324"
    },
    {
      "check": "performance:perf-slots1.json:block2:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=2.324308728212758 published=2.324"
    },
    {
      "check": "performance:perf-slots1.json:block2:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=7096 published=7096"
    },
    {
      "check": "performance:perf-slots1.json:block3:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots1.json:block3:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block3:gpu_samples",
      "status": "PASS",
      "detail": "167"
    },
    {
      "check": "performance:perf-slots1.json:block3:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots1.json:block3:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=752.146 published=752.146"
    },
    {
      "check": "performance:perf-slots1.json:block3:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=750.489 published=750.489"
    },
    {
      "check": "performance:perf-slots1.json:block3:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=759.487 published=759.487"
    },
    {
      "check": "performance:perf-slots1.json:block3:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=764.103 published=764.103"
    },
    {
      "check": "performance:perf-slots1.json:block3:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block3:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots1.json:block3:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=1.3295265442966004 published=1.33"
    },
    {
      "check": "performance:perf-slots1.json:block3:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=1.3295265442966004 published=1.33"
    },
    {
      "check": "performance:perf-slots1.json:block3:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=7090 published=7090"
    },
    {
      "check": "performance:perf-slots1.json:block4:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots1.json:block4:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block4:gpu_samples",
      "status": "PASS",
      "detail": "249"
    },
    {
      "check": "performance:perf-slots1.json:block4:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots1.json:block4:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=1123.498 published=1123.498"
    },
    {
      "check": "performance:perf-slots1.json:block4:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=1122.054 published=1122.054"
    },
    {
      "check": "performance:perf-slots1.json:block4:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=1129.763 published=1129.763"
    },
    {
      "check": "performance:perf-slots1.json:block4:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=1137.867 published=1137.867"
    },
    {
      "check": "performance:perf-slots1.json:block4:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block4:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots1.json:block4:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=0.8900761119659675 published=0.89"
    },
    {
      "check": "performance:perf-slots1.json:block4:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=0.8900761119659675 published=0.89"
    },
    {
      "check": "performance:perf-slots1.json:block4:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6784 published=6784"
    },
    {
      "check": "performance:perf-slots1.json:block5:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots1.json:block5:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block5:gpu_samples",
      "status": "PASS",
      "detail": "29"
    },
    {
      "check": "performance:perf-slots1.json:block5:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots1.json:block5:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=126.715 published=126.715"
    },
    {
      "check": "performance:perf-slots1.json:block5:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=126.382 published=126.382"
    },
    {
      "check": "performance:perf-slots1.json:block5:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=129.463 published=129.463"
    },
    {
      "check": "performance:perf-slots1.json:block5:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=131.842 published=131.842"
    },
    {
      "check": "performance:perf-slots1.json:block5:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block5:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots1.json:block5:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.891659821638229 published=7.892"
    },
    {
      "check": "performance:perf-slots1.json:block5:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.891659821638229 published=7.892"
    },
    {
      "check": "performance:perf-slots1.json:block5:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6665 published=6665"
    },
    {
      "check": "performance:perf-slots1.json:block6:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots1.json:block6:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block6:gpu_samples",
      "status": "PASS",
      "detail": "57"
    },
    {
      "check": "performance:perf-slots1.json:block6:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots1.json:block6:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=253.324 published=253.324"
    },
    {
      "check": "performance:perf-slots1.json:block6:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=252.759 published=252.759"
    },
    {
      "check": "performance:perf-slots1.json:block6:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=259.742 published=259.742"
    },
    {
      "check": "performance:perf-slots1.json:block6:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=263.532 published=263.532"
    },
    {
      "check": "performance:perf-slots1.json:block6:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block6:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots1.json:block6:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.894978158345551 published=7.895"
    },
    {
      "check": "performance:perf-slots1.json:block6:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.894978158345551 published=7.895"
    },
    {
      "check": "performance:perf-slots1.json:block6:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6673 published=6673"
    },
    {
      "check": "performance:perf-slots1.json:block7:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots1.json:block7:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block7:gpu_samples",
      "status": "PASS",
      "detail": "113"
    },
    {
      "check": "performance:perf-slots1.json:block7:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots1.json:block7:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=505.709 published=505.709"
    },
    {
      "check": "performance:perf-slots1.json:block7:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=505.277 published=505.277"
    },
    {
      "check": "performance:perf-slots1.json:block7:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=513.046 published=513.046"
    },
    {
      "check": "performance:perf-slots1.json:block7:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=520.236 published=520.236"
    },
    {
      "check": "performance:perf-slots1.json:block7:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block7:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots1.json:block7:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.909656144803736 published=7.91"
    },
    {
      "check": "performance:perf-slots1.json:block7:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.909656144803736 published=7.91"
    },
    {
      "check": "performance:perf-slots1.json:block7:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6675 published=6675"
    },
    {
      "check": "performance:perf-slots1.json:block8:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots1.json:block8:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block8:gpu_samples",
      "status": "PASS",
      "detail": "224"
    },
    {
      "check": "performance:perf-slots1.json:block8:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots1.json:block8:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=1012.162 published=1012.162"
    },
    {
      "check": "performance:perf-slots1.json:block8:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=1012.029 published=1012.029"
    },
    {
      "check": "performance:perf-slots1.json:block8:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=1024.695 published=1024.695"
    },
    {
      "check": "performance:perf-slots1.json:block8:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=1031.238 published=1031.238"
    },
    {
      "check": "performance:perf-slots1.json:block8:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block8:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots1.json:block8:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.903855486380518 published=7.904"
    },
    {
      "check": "performance:perf-slots1.json:block8:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.903855486380518 published=7.904"
    },
    {
      "check": "performance:perf-slots1.json:block8:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6673 published=6673"
    },
    {
      "check": "performance:perf-slots1.json:block9:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots1.json:block9:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block9:gpu_samples",
      "status": "PASS",
      "detail": "38"
    },
    {
      "check": "performance:perf-slots1.json:block9:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots1.json:block9:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=167.372 published=167.372"
    },
    {
      "check": "performance:perf-slots1.json:block9:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=167.037 published=167.037"
    },
    {
      "check": "performance:perf-slots1.json:block9:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=170.522 published=170.522"
    },
    {
      "check": "performance:perf-slots1.json:block9:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=174.942 published=174.942"
    },
    {
      "check": "performance:perf-slots1.json:block9:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block9:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots1.json:block9:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.19102747512213 published=5.191"
    },
    {
      "check": "performance:perf-slots1.json:block9:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.19102747512213 published=5.191"
    },
    {
      "check": "performance:perf-slots1.json:block9:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6667 published=6667"
    },
    {
      "check": "performance:perf-slots1.json:block10:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots1.json:block10:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block10:gpu_samples",
      "status": "PASS",
      "detail": "38"
    },
    {
      "check": "performance:perf-slots1.json:block10:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots1.json:block10:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=328.644 published=328.644"
    },
    {
      "check": "performance:perf-slots1.json:block10:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=328.236 published=328.236"
    },
    {
      "check": "performance:perf-slots1.json:block10:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=333.736 published=333.736"
    },
    {
      "check": "performance:perf-slots1.json:block10:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=335.201 published=335.201"
    },
    {
      "check": "performance:perf-slots1.json:block10:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block10:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots1.json:block10:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.294454389929948 published=5.294"
    },
    {
      "check": "performance:perf-slots1.json:block10:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.294454389929948 published=5.294"
    },
    {
      "check": "performance:perf-slots1.json:block10:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6668 published=6668"
    },
    {
      "check": "performance:perf-slots1.json:block11:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots1.json:block11:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots1.json:block11:gpu_samples",
      "status": "PASS",
      "detail": "38"
    },
    {
      "check": "performance:perf-slots1.json:block11:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots1.json:block11:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=656.942 published=656.942"
    },
    {
      "check": "performance:perf-slots1.json:block11:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=656.767 published=656.767"
    },
    {
      "check": "performance:perf-slots1.json:block11:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=666.857 published=666.857"
    },
    {
      "check": "performance:perf-slots1.json:block11:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=677.385 published=677.385"
    },
    {
      "check": "performance:perf-slots1.json:block11:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots1.json:block11:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots1.json:block11:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.285666907261414 published=5.286"
    },
    {
      "check": "performance:perf-slots1.json:block11:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.285666907261414 published=5.286"
    },
    {
      "check": "performance:perf-slots1.json:block11:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6689 published=6689"
    },
    {
      "check": "performance:perf-slots2.json:blocks_present",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:artifact_status",
      "status": "PASS",
      "detail": "PASS"
    },
    {
      "check": "performance:perf-slots2.json:block0:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=250"
    },
    {
      "check": "performance:perf-slots2.json:block0:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots2.json:block0:gpu_samples",
      "status": "PASS",
      "detail": "35"
    },
    {
      "check": "performance:perf-slots2.json:block0:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=250 n=250"
    },
    {
      "check": "performance:perf-slots2.json:block0:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=126.403 published=126.403"
    },
    {
      "check": "performance:perf-slots2.json:block0:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=125.653 published=125.653"
    },
    {
      "check": "performance:perf-slots2.json:block0:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=130.335 published=130.335"
    },
    {
      "check": "performance:perf-slots2.json:block0:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=136.815 published=136.815"
    },
    {
      "check": "performance:perf-slots2.json:block0:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:block0:success_error_count",
      "status": "PASS",
      "detail": "success=250 errors=0 attempts=250"
    },
    {
      "check": "performance:perf-slots2.json:block0:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.911105001628422 published=7.911"
    },
    {
      "check": "performance:perf-slots2.json:block0:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.911105001628422 published=7.911"
    },
    {
      "check": "performance:perf-slots2.json:block0:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6716 published=6716"
    },
    {
      "check": "performance:perf-slots2.json:block1:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots2.json:block1:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots2.json:block1:gpu_samples",
      "status": "PASS",
      "detail": "56"
    },
    {
      "check": "performance:perf-slots2.json:block1:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots2.json:block1:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=246.933 published=246.933"
    },
    {
      "check": "performance:perf-slots2.json:block1:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=246.065 published=246.065"
    },
    {
      "check": "performance:perf-slots2.json:block1:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=252.284 published=252.284"
    },
    {
      "check": "performance:perf-slots2.json:block1:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=256.592 published=256.592"
    },
    {
      "check": "performance:perf-slots2.json:block1:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:block1:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots2.json:block1:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.0496474630021675 published=4.05"
    },
    {
      "check": "performance:perf-slots2.json:block1:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.0496474630021675 published=4.05"
    },
    {
      "check": "performance:perf-slots2.json:block1:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6720 published=6720"
    },
    {
      "check": "performance:perf-slots2.json:block2:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots2.json:block2:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots2.json:block2:gpu_samples",
      "status": "PASS",
      "detail": "96"
    },
    {
      "check": "performance:perf-slots2.json:block2:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots2.json:block2:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=428.298 published=428.298"
    },
    {
      "check": "performance:perf-slots2.json:block2:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=427.787 published=427.787"
    },
    {
      "check": "performance:perf-slots2.json:block2:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=431.653 published=431.653"
    },
    {
      "check": "performance:perf-slots2.json:block2:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=438.129 published=438.129"
    },
    {
      "check": "performance:perf-slots2.json:block2:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:block2:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots2.json:block2:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=2.334815863579511 published=2.335"
    },
    {
      "check": "performance:perf-slots2.json:block2:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=2.334815863579511 published=2.335"
    },
    {
      "check": "performance:perf-slots2.json:block2:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6713 published=6713"
    },
    {
      "check": "performance:perf-slots2.json:block3:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots2.json:block3:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots2.json:block3:gpu_samples",
      "status": "PASS",
      "detail": "166"
    },
    {
      "check": "performance:perf-slots2.json:block3:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots2.json:block3:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=750.308 published=750.308"
    },
    {
      "check": "performance:perf-slots2.json:block3:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=749.124 published=749.124"
    },
    {
      "check": "performance:perf-slots2.json:block3:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=756.227 published=756.227"
    },
    {
      "check": "performance:perf-slots2.json:block3:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=767.232 published=767.232"
    },
    {
      "check": "performance:perf-slots2.json:block3:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:block3:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots2.json:block3:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=1.3327842351136947 published=1.333"
    },
    {
      "check": "performance:perf-slots2.json:block3:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=1.3327842351136947 published=1.333"
    },
    {
      "check": "performance:perf-slots2.json:block3:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6756 published=6756"
    },
    {
      "check": "performance:perf-slots2.json:block5:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots2.json:block5:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots2.json:block5:gpu_samples",
      "status": "PASS",
      "detail": "29"
    },
    {
      "check": "performance:perf-slots2.json:block5:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots2.json:block5:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=125.847 published=125.847"
    },
    {
      "check": "performance:perf-slots2.json:block5:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=125.212 published=125.212"
    },
    {
      "check": "performance:perf-slots2.json:block5:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=129.179 published=129.179"
    },
    {
      "check": "performance:perf-slots2.json:block5:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=131.377 published=131.377"
    },
    {
      "check": "performance:perf-slots2.json:block5:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:block5:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots2.json:block5:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.946115168132645 published=7.946"
    },
    {
      "check": "performance:perf-slots2.json:block5:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.946115168132645 published=7.946"
    },
    {
      "check": "performance:perf-slots2.json:block5:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6722 published=6722"
    },
    {
      "check": "performance:perf-slots2.json:block6:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots2.json:block6:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots2.json:block6:gpu_samples",
      "status": "PASS",
      "detail": "57"
    },
    {
      "check": "performance:perf-slots2.json:block6:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots2.json:block6:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=252.097 published=252.097"
    },
    {
      "check": "performance:perf-slots2.json:block6:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=251.461 published=251.461"
    },
    {
      "check": "performance:perf-slots2.json:block6:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=257.305 published=257.305"
    },
    {
      "check": "performance:perf-slots2.json:block6:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=268.582 published=268.582"
    },
    {
      "check": "performance:perf-slots2.json:block6:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:block6:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots2.json:block6:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.933399901169671 published=7.933"
    },
    {
      "check": "performance:perf-slots2.json:block6:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.933399901169671 published=7.933"
    },
    {
      "check": "performance:perf-slots2.json:block6:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6729 published=6729"
    },
    {
      "check": "performance:perf-slots2.json:block7:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots2.json:block7:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots2.json:block7:gpu_samples",
      "status": "PASS",
      "detail": "112"
    },
    {
      "check": "performance:perf-slots2.json:block7:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots2.json:block7:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=503.681 published=503.681"
    },
    {
      "check": "performance:perf-slots2.json:block7:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=502.964 published=502.964"
    },
    {
      "check": "performance:perf-slots2.json:block7:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=509.845 published=509.845"
    },
    {
      "check": "performance:perf-slots2.json:block7:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=523.998 published=523.998"
    },
    {
      "check": "performance:perf-slots2.json:block7:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:block7:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots2.json:block7:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.941517474093158 published=7.942"
    },
    {
      "check": "performance:perf-slots2.json:block7:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.941517474093158 published=7.942"
    },
    {
      "check": "performance:perf-slots2.json:block7:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6730 published=6730"
    },
    {
      "check": "performance:perf-slots2.json:block8:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots2.json:block8:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots2.json:block8:gpu_samples",
      "status": "PASS",
      "detail": "223"
    },
    {
      "check": "performance:perf-slots2.json:block8:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots2.json:block8:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=1007.725 published=1007.725"
    },
    {
      "check": "performance:perf-slots2.json:block8:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=1005.912 published=1005.912"
    },
    {
      "check": "performance:perf-slots2.json:block8:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=1018.633 published=1018.633"
    },
    {
      "check": "performance:perf-slots2.json:block8:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=1034.094 published=1034.094"
    },
    {
      "check": "performance:perf-slots2.json:block8:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:block8:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots2.json:block8:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.9386579503245525 published=7.939"
    },
    {
      "check": "performance:perf-slots2.json:block8:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.9386579503245525 published=7.939"
    },
    {
      "check": "performance:perf-slots2.json:block8:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6804 published=6804"
    },
    {
      "check": "performance:perf-slots2.json:block9:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots2.json:block9:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots2.json:block9:gpu_samples",
      "status": "PASS",
      "detail": "38"
    },
    {
      "check": "performance:perf-slots2.json:block9:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots2.json:block9:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=167.057 published=167.057"
    },
    {
      "check": "performance:perf-slots2.json:block9:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=166.775 published=166.775"
    },
    {
      "check": "performance:perf-slots2.json:block9:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=169.834 published=169.834"
    },
    {
      "check": "performance:perf-slots2.json:block9:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=173.205 published=173.205"
    },
    {
      "check": "performance:perf-slots2.json:block9:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:block9:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots2.json:block9:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.200824507512474 published=5.201"
    },
    {
      "check": "performance:perf-slots2.json:block9:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.200824507512474 published=5.201"
    },
    {
      "check": "performance:perf-slots2.json:block9:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6796 published=6796"
    },
    {
      "check": "performance:perf-slots2.json:block10:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots2.json:block10:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots2.json:block10:gpu_samples",
      "status": "PASS",
      "detail": "40"
    },
    {
      "check": "performance:perf-slots2.json:block10:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots2.json:block10:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=353.54 published=353.54"
    },
    {
      "check": "performance:perf-slots2.json:block10:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=352.998 published=352.998"
    },
    {
      "check": "performance:perf-slots2.json:block10:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=359.043 published=359.043"
    },
    {
      "check": "performance:perf-slots2.json:block10:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=363.115 published=363.115"
    },
    {
      "check": "performance:perf-slots2.json:block10:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:block10:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots2.json:block10:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.92698819370454 published=4.927"
    },
    {
      "check": "performance:perf-slots2.json:block10:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.92698819370454 published=4.927"
    },
    {
      "check": "performance:perf-slots2.json:block10:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6806 published=6806"
    },
    {
      "check": "performance:perf-slots2.json:block11:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots2.json:block11:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots2.json:block11:gpu_samples",
      "status": "PASS",
      "detail": "41"
    },
    {
      "check": "performance:perf-slots2.json:block11:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots2.json:block11:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=727.549 published=727.549"
    },
    {
      "check": "performance:perf-slots2.json:block11:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=727.358 published=727.358"
    },
    {
      "check": "performance:perf-slots2.json:block11:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=736.649 published=736.649"
    },
    {
      "check": "performance:perf-slots2.json:block11:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=740.142 published=740.142"
    },
    {
      "check": "performance:perf-slots2.json:block11:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots2.json:block11:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots2.json:block11:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.777725289156892 published=4.778"
    },
    {
      "check": "performance:perf-slots2.json:block11:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.777725289156892 published=4.778"
    },
    {
      "check": "performance:perf-slots2.json:block11:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6800 published=6800"
    },
    {
      "check": "performance:perf-slots4.json:blocks_present",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots4.json:artifact_status",
      "status": "PASS",
      "detail": "PASS"
    },
    {
      "check": "performance:perf-slots4.json:block0:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=250"
    },
    {
      "check": "performance:perf-slots4.json:block0:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots4.json:block0:gpu_samples",
      "status": "PASS",
      "detail": "35"
    },
    {
      "check": "performance:perf-slots4.json:block0:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=250 n=250"
    },
    {
      "check": "performance:perf-slots4.json:block0:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=126.04 published=126.04"
    },
    {
      "check": "performance:perf-slots4.json:block0:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=125.487 published=125.487"
    },
    {
      "check": "performance:perf-slots4.json:block0:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=130.131 published=130.131"
    },
    {
      "check": "performance:perf-slots4.json:block0:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=133.976 published=133.976"
    },
    {
      "check": "performance:perf-slots4.json:block0:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots4.json:block0:success_error_count",
      "status": "PASS",
      "detail": "success=250 errors=0 attempts=250"
    },
    {
      "check": "performance:perf-slots4.json:block0:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.933900831507716 published=7.934"
    },
    {
      "check": "performance:perf-slots4.json:block0:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.933900831507716 published=7.934"
    },
    {
      "check": "performance:perf-slots4.json:block0:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6892 published=6892"
    },
    {
      "check": "performance:perf-slots4.json:block1:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots4.json:block1:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots4.json:block1:gpu_samples",
      "status": "PASS",
      "detail": "56"
    },
    {
      "check": "performance:perf-slots4.json:block1:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots4.json:block1:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=245.636 published=245.636"
    },
    {
      "check": "performance:perf-slots4.json:block1:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=245.205 published=245.205"
    },
    {
      "check": "performance:perf-slots4.json:block1:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=249.138 published=249.138"
    },
    {
      "check": "performance:perf-slots4.json:block1:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=250.837 published=250.837"
    },
    {
      "check": "performance:perf-slots4.json:block1:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots4.json:block1:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots4.json:block1:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.071043619359702 published=4.071"
    },
    {
      "check": "performance:perf-slots4.json:block1:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.071043619359702 published=4.071"
    },
    {
      "check": "performance:perf-slots4.json:block1:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6899 published=6899"
    },
    {
      "check": "performance:perf-slots4.json:block2:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots4.json:block2:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots4.json:block2:gpu_samples",
      "status": "PASS",
      "detail": "96"
    },
    {
      "check": "performance:perf-slots4.json:block2:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots4.json:block2:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=427.691 published=427.691"
    },
    {
      "check": "performance:perf-slots4.json:block2:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=427.1 published=427.1"
    },
    {
      "check": "performance:perf-slots4.json:block2:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=431.683 published=431.683"
    },
    {
      "check": "performance:perf-slots4.json:block2:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=437.075 published=437.075"
    },
    {
      "check": "performance:perf-slots4.json:block2:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots4.json:block2:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots4.json:block2:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=2.3381302491462495 published=2.338"
    },
    {
      "check": "performance:perf-slots4.json:block2:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=2.3381302491462495 published=2.338"
    },
    {
      "check": "performance:perf-slots4.json:block2:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6895 published=6895"
    },
    {
      "check": "performance:perf-slots4.json:block5:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots4.json:block5:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots4.json:block5:gpu_samples",
      "status": "PASS",
      "detail": "29"
    },
    {
      "check": "performance:perf-slots4.json:block5:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots4.json:block5:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=126.013 published=126.013"
    },
    {
      "check": "performance:perf-slots4.json:block5:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=125.739 published=125.739"
    },
    {
      "check": "performance:perf-slots4.json:block5:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=129.088 published=129.088"
    },
    {
      "check": "performance:perf-slots4.json:block5:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=130.471 published=130.471"
    },
    {
      "check": "performance:perf-slots4.json:block5:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots4.json:block5:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots4.json:block5:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.935596917385635 published=7.936"
    },
    {
      "check": "performance:perf-slots4.json:block5:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.935596917385635 published=7.936"
    },
    {
      "check": "performance:perf-slots4.json:block5:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6895 published=6895"
    },
    {
      "check": "performance:perf-slots4.json:block6:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots4.json:block6:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots4.json:block6:gpu_samples",
      "status": "PASS",
      "detail": "57"
    },
    {
      "check": "performance:perf-slots4.json:block6:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots4.json:block6:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=252.4 published=252.4"
    },
    {
      "check": "performance:perf-slots4.json:block6:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=252.008 published=252.008"
    },
    {
      "check": "performance:perf-slots4.json:block6:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=256.846 published=256.846"
    },
    {
      "check": "performance:perf-slots4.json:block6:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=261.664 published=261.664"
    },
    {
      "check": "performance:perf-slots4.json:block6:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots4.json:block6:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots4.json:block6:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.9238794109166175 published=7.924"
    },
    {
      "check": "performance:perf-slots4.json:block6:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.9238794109166175 published=7.924"
    },
    {
      "check": "performance:perf-slots4.json:block6:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6903 published=6903"
    },
    {
      "check": "performance:perf-slots4.json:block7:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots4.json:block7:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots4.json:block7:gpu_samples",
      "status": "PASS",
      "detail": "112"
    },
    {
      "check": "performance:perf-slots4.json:block7:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots4.json:block7:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=503.866 published=503.866"
    },
    {
      "check": "performance:perf-slots4.json:block7:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=503.088 published=503.088"
    },
    {
      "check": "performance:perf-slots4.json:block7:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=511.052 published=511.052"
    },
    {
      "check": "performance:perf-slots4.json:block7:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=519.943 published=519.943"
    },
    {
      "check": "performance:perf-slots4.json:block7:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots4.json:block7:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots4.json:block7:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.938602215378088 published=7.939"
    },
    {
      "check": "performance:perf-slots4.json:block7:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.938602215378088 published=7.939"
    },
    {
      "check": "performance:perf-slots4.json:block7:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6895 published=6895"
    },
    {
      "check": "performance:perf-slots4.json:block8:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots4.json:block8:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots4.json:block8:gpu_samples",
      "status": "PASS",
      "detail": "223"
    },
    {
      "check": "performance:perf-slots4.json:block8:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots4.json:block8:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=1005.909 published=1005.909"
    },
    {
      "check": "performance:perf-slots4.json:block8:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=1003.836 published=1003.836"
    },
    {
      "check": "performance:perf-slots4.json:block8:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=1017.531 published=1017.531"
    },
    {
      "check": "performance:perf-slots4.json:block8:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=1029.341 published=1029.341"
    },
    {
      "check": "performance:perf-slots4.json:block8:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots4.json:block8:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots4.json:block8:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.952995292627057 published=7.953"
    },
    {
      "check": "performance:perf-slots4.json:block8:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=7.952995292627057 published=7.953"
    },
    {
      "check": "performance:perf-slots4.json:block8:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6967 published=6967"
    },
    {
      "check": "performance:perf-slots4.json:block9:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots4.json:block9:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots4.json:block9:gpu_samples",
      "status": "PASS",
      "detail": "38"
    },
    {
      "check": "performance:perf-slots4.json:block9:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots4.json:block9:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=166.844 published=166.844"
    },
    {
      "check": "performance:perf-slots4.json:block9:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=166.539 published=166.539"
    },
    {
      "check": "performance:perf-slots4.json:block9:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=169.266 published=169.266"
    },
    {
      "check": "performance:perf-slots4.json:block9:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=173.976 published=173.976"
    },
    {
      "check": "performance:perf-slots4.json:block9:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots4.json:block9:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots4.json:block9:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.2115013561499115 published=5.212"
    },
    {
      "check": "performance:perf-slots4.json:block9:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.2115013561499115 published=5.212"
    },
    {
      "check": "performance:perf-slots4.json:block9:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6926 published=6926"
    },
    {
      "check": "performance:perf-slots4.json:block10:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots4.json:block10:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots4.json:block10:gpu_samples",
      "status": "PASS",
      "detail": "40"
    },
    {
      "check": "performance:perf-slots4.json:block10:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots4.json:block10:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=353.625 published=353.625"
    },
    {
      "check": "performance:perf-slots4.json:block10:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=353.28 published=353.28"
    },
    {
      "check": "performance:perf-slots4.json:block10:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=359.551 published=359.551"
    },
    {
      "check": "performance:perf-slots4.json:block10:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=362.065 published=362.065"
    },
    {
      "check": "performance:perf-slots4.json:block10:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots4.json:block10:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots4.json:block10:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.92555273321384 published=4.926"
    },
    {
      "check": "performance:perf-slots4.json:block10:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=4.92555273321384 published=4.926"
    },
    {
      "check": "performance:perf-slots4.json:block10:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6925 published=6925"
    },
    {
      "check": "performance:perf-slots4.json:block11:tail_n_ge_200",
      "status": "PASS",
      "detail": "n=200"
    },
    {
      "check": "performance:perf-slots4.json:block11:status",
      "status": "PASS",
      "detail": "OK"
    },
    {
      "check": "performance:perf-slots4.json:block11:gpu_samples",
      "status": "PASS",
      "detail": "39"
    },
    {
      "check": "performance:perf-slots4.json:block11:raw_timing_n",
      "status": "PASS",
      "detail": "raw timing samples=200 n=200"
    },
    {
      "check": "performance:perf-slots4.json:block11:ms_mean_recomputed",
      "status": "PASS",
      "detail": "raw=687.767 published=687.767"
    },
    {
      "check": "performance:perf-slots4.json:block11:ms_p50_recomputed",
      "status": "PASS",
      "detail": "raw=688.445 published=688.445"
    },
    {
      "check": "performance:perf-slots4.json:block11:ms_p95_recomputed",
      "status": "PASS",
      "detail": "raw=704.575 published=704.575"
    },
    {
      "check": "performance:perf-slots4.json:block11:ms_p99_recomputed",
      "status": "PASS",
      "detail": "raw=707.45 published=707.45"
    },
    {
      "check": "performance:perf-slots4.json:block11:latencies_finite_nonnegative",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "performance:perf-slots4.json:block11:success_error_count",
      "status": "PASS",
      "detail": "success=200 errors=0 attempts=200"
    },
    {
      "check": "performance:perf-slots4.json:block11:attempted_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.104350144127706 published=5.104"
    },
    {
      "check": "performance:perf-slots4.json:block11:successful_wall_throughput",
      "status": "PASS",
      "detail": "raw=5.104350144127706 published=5.104"
    },
    {
      "check": "performance:perf-slots4.json:block11:peak_vram_recomputed",
      "status": "PASS",
      "detail": "raw=6926 published=6926"
    },
    {
      "check": "parity:bf16:complete",
      "status": "PASS",
      "detail": "status=PARTIAL_INDEPENDENT_SAMPLE_SHORTFALL; rows=142 declared=142; blocker=None"
    },
    {
      "check": "parity:bf16:at_least_200",
      "status": "NOT_RUN",
      "detail": "only 142 independent groups exist; all were evaluated"
    },
    {
      "check": "parity:bf16:unique_cases",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "parity:bf16:all_distributions_valid",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "parity:q4cuda:complete",
      "status": "PASS",
      "detail": "status=PARTIAL_INDEPENDENT_SAMPLE_SHORTFALL; rows=142 declared=142; blocker=None"
    },
    {
      "check": "parity:q4cuda:at_least_200",
      "status": "NOT_RUN",
      "detail": "only 142 independent groups exist; all were evaluated"
    },
    {
      "check": "parity:q4cuda:unique_cases",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "parity:q4cuda:all_distributions_valid",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "parity:q4cpu:complete",
      "status": "PASS",
      "detail": "status=PARTIAL_INDEPENDENT_SAMPLE_SHORTFALL; rows=142 declared=142; blocker=None"
    },
    {
      "check": "parity:q4cpu:at_least_200",
      "status": "NOT_RUN",
      "detail": "only 142 independent groups exist; all were evaluated"
    },
    {
      "check": "parity:q4cpu:unique_cases",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "parity:q4cpu:all_distributions_valid",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "parity:bf16_q4cuda_same_case_ids",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "parity:token_ids_exact",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "parity:merged_n_recomputed",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "parity:merged_flip_count_recomputed",
      "status": "PASS",
      "detail": "raw flips=13"
    },
    {
      "check": "parity:merged_minimum_sample_met",
      "status": "NOT_RUN",
      "detail": "only 142 independent groups exist; all were compared"
    },
    {
      "check": "stress:complete",
      "status": "PASS",
      "detail": "PASS"
    },
    {
      "check": "stress:soak_30min",
      "status": "PASS",
      "detail": "1800.016"
    },
    {
      "check": "stress:no_unhandled_failures",
      "status": "PASS",
      "detail": "0"
    },
    {
      "check": "stress:determinism_100",
      "status": "PASS",
      "detail": ""
    },
    {
      "check": "stress:input_storm_reproduction",
      "status": "PASS",
      "detail": "{'n': 200, 'rejected': 178, 'accepted': 22, 'unhandled_exceptions': 0, 'per_payload_index': {'0': {'accepted': 0, 'rejected': 23, 'exception': 0}, '1': {'accepted': 0, 'rejected': 23, 'exception': 0}, '2': {'accepted': 0, 'rejected': 22, 'exception': 0}, '3': {'accepted': 0, 'rejected': 22, 'exception': 0}, '4': {'accepted': 0, 'rejected': 22, 'exception': 0}, '5': {'accepted': 0, 'rejected': 22, 'exception': 0}, '6': {'accepted': 0, 'rejected': 22, 'exception': 0}, '7': {'accepted': 0, 'rejecte"
    },
    {
      "check": "stress:synthetic_memory_pressure",
      "status": "FAIL",
      "detail": "status=FAIL; requests=100/100; hold_s=30/30; recovery=10/10; memory_availability_recovered=False; oom=0; safety_abort=None"
    },
    {
      "check": "stress:reload_recovery",
      "status": "PASS",
      "detail": "PASS"
    },
    {
      "check": "stress:reload_health",
      "status": "PASS",
      "detail": ""
    }
  ]
}

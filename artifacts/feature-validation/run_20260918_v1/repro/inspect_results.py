import glob
import json

result_files = sorted(glob.glob('artifacts/feature-validation/run_20260918_v1/results_*.json'))
for rf in result_files:
    with open(rf, 'r', encoding='utf-8') as f:
        data = json.load(f)
        for item in data:
            if item.get('status') == 'BLOCKED':
                cid = item.get('case_id')
                fid = item.get('feature_id')
                exp = item.get('expected')
                act = item.get('actual')
                print(f"=== [{cid}] Feature {fid} ===")
                print(f"Expected: {exp}")
                print(f"Actual:   {act}\n")

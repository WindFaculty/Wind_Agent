"""Create a reversible UTF-8 repair copy without changing ground-truth labels."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.stdout.reconfigure(encoding="utf-8", errors="replace")
MARKERS = ("Ã", "Â", "á»", "áº", "â€", "ðŸ", "\ufffd")
TEXT_FIELDS = ("state", "questions", "rationale", "tags")


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def marker_count(value):
    return sum(value.count(marker) for marker in MARKERS)


def recover_cp1252_utf8_bytes(value):
    """Recover bytes decoded as CP1252, preserving its undefined C1 slots.

    Some Windows decoders leave bytes such as 0x9D as U+009D rather than
    mapping them to a CP1252 character. Re-encoding the whole string with the
    strict codec then fails even though the original UTF-8 byte sequence is
    still present. Preserve those C1 code points as their original byte values.
    """
    recovered = bytearray()
    for character in value:
        try:
            recovered.extend(character.encode("cp1252"))
        except UnicodeEncodeError:
            if 0x80 <= ord(character) <= 0x9F:
                recovered.append(ord(character))
            else:
                raise
    return bytes(recovered)


def repair_string(value):
    if not any(marker in value for marker in MARKERS):
        return value, False, None
    try:
        candidate = recover_cp1252_utf8_bytes(value).decode("utf-8")
    except (UnicodeEncodeError, UnicodeDecodeError):
        return value, False, "not_losslessly_reversible_as_cp1252_utf8"
    if marker_count(candidate) >= marker_count(value):
        return value, False, "roundtrip_did_not_reduce_mojibake_markers"
    return candidate, True, None


def repair_tree(value, case_id, path, changes, unresolved):
    if isinstance(value, str):
        repaired, changed, reason = repair_string(value)
        if changed:
            changes.append({"case_id": case_id, "field_path": path,
                            "before": value, "after": repaired})
        elif reason:
            unresolved.append({"case_id": case_id, "field_path": path,
                               "value": value, "reason": reason})
        return repaired
    if isinstance(value, list):
        return [repair_tree(item, case_id, f"{path}[{index}]", changes, unresolved)
                for index, item in enumerate(value)]
    if isinstance(value, dict):
        for key in value:
            if isinstance(key, str) and marker_count(key):
                unresolved.append({"case_id": case_id,
                                   "field_path": f"{path}.{key}" if path else key,
                                   "value": key, "reason": "dictionary_key_preserved"})
        return {key: repair_tree(item, case_id, f"{path}.{key}" if path else str(key),
                                  changes, unresolved)
                for key, item in value.items()}
    return value


def repair_case(case, changes, unresolved):
    fixed = dict(case)
    cid = case["id"]
    for field in TEXT_FIELDS:
        if field in fixed:
            fixed[field] = repair_tree(fixed[field], cid, field, changes, unresolved)
    return fixed


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--dataset", default=os.path.join(ROOT, "benchmarks", "datasets", "cases-v2.jsonl"))
    ap.add_argument("--run-dir", required=True)
    args = ap.parse_args()
    source = os.path.abspath(args.dataset)
    run_dir = os.path.abspath(args.run_dir)
    out_dir = os.path.join(run_dir, "inputs")
    os.makedirs(out_dir, exist_ok=True)
    target = os.path.join(out_dir, "cases-v2-utf8-repaired.jsonl")
    manifest_path = os.path.join(out_dir, "cases-v2-utf8-repair.json")
    if os.path.exists(target) or os.path.exists(manifest_path):
        raise SystemExit(f"refusing to overwrite repaired dataset evidence under {out_dir}")
    with open(source, encoding="utf-8") as f:
        original = [json.loads(line) for line in f if line.strip()]
    changes, unresolved = [], []
    repaired = [repair_case(case, changes, unresolved) for case in original]
    expected_unchanged = all(a.get("expected") == b.get("expected")
                             for a, b in zip(original, repaired))
    with open(target, "w", encoding="utf-8", newline="\n") as f:
        for case in repaired:
            f.write(json.dumps(case, ensure_ascii=False) + "\n")
    manifest = {
        "status": "PASS" if not unresolved and expected_unchanged and len(original) == len(repaired) else "FAIL",
        "created_at_utc": datetime.now(timezone.utc).isoformat(),
        "source_path": source, "source_sha256": sha256_file(source),
        "repaired_path": target, "repaired_sha256": sha256_file(target),
        "n_source_cases": len(original), "n_repaired_cases": len(repaired),
        "n_changed_strings": len(changes),
        "changed_case_ids": sorted({x["case_id"] for x in changes}),
        "ground_truth_unchanged": expected_unchanged,
        "unresolved": unresolved, "changes": changes,
        "method": "only prompt/annotation text fields are transformed by cp1252 encode + UTF-8 decode when the round-trip is valid and reduces the known mojibake marker count; IDs, labels, candidates, metadata are preserved",
    }
    with open(manifest_path, "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=2, ensure_ascii=False)
    print(json.dumps({k: v for k, v in manifest.items() if k != "changes"},
                     indent=2, ensure_ascii=False))
    print("wrote", target)
    return 0 if manifest["status"] == "PASS" else 2


if __name__ == "__main__":
    sys.exit(main())

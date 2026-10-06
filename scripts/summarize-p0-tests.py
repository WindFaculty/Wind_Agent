#!/usr/bin/env python3
"""Derive test counts from a completed cargo transcript and compiler artifacts."""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import tomllib


HEADER = re.compile(r"^\s*Running (.+) \((.+)\)$")
DOC = re.compile(r"^\s*Doc-tests ([\w-]+)$")
RESULT = re.compile(r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out;")
FAILED = re.compile(r"^test (.+?) \.\.\. FAILED$")
PANIC_HEADER = re.compile(r"^---- (.+) stdout ----$")


def executable_key(value: str) -> str:
    return value.replace("\\", "/").rsplit("/", 1)[-1].lower()


def artifact_map(raw: str) -> dict:
    artifacts = {}
    for line in raw.splitlines():
        try:
            item = json.loads(line)
        except (ValueError, TypeError):
            continue
        if (item.get("reason") == "compiler-artifact" and item.get("executable")
                and item.get("profile", {}).get("test")
                and "custom-build" not in item.get("target", {}).get("kind", [])):
            package = item["package_id"].rsplit("#", 1)[-1].split("@", 1)[0]
            if package[:1].isdigit():
                # Cargo may abbreviate path package IDs to path#version.
                package = None
                for parent in Path(item["target"]["src_path"]).parents:
                    manifest = parent / "Cargo.toml"
                    if manifest.is_file():
                        name = tomllib.loads(manifest.read_text(encoding="utf-8")).get("package", {}).get("name")
                        if name:
                            package = name
                            break
                if package is None:
                    raise ValueError(f"Cannot resolve package identity: {item['package_id']}")
            artifacts[executable_key(item["executable"])] = {
                "package": package, "source": item["target"]["src_path"],
                "target": item["target"]["name"], "package_id": item["package_id"],
            }
    return artifacts


def summarize(raw: str, artifacts: dict, run: dict, expected_docs: dict | None = None) -> dict:
    targets, problems = [], []
    active = None
    for number, line in enumerate(raw.splitlines(), 1):
        head, doc, result = HEADER.match(line), DOC.match(line), RESULT.match(line)
        if head or doc:
            if active and "counts" not in active:
                problems.append(f"missing result for header at line {active['line']}")
            if head:
                binary = executable_key(head[2])
                mapping = artifacts.get(binary)
                if not mapping:
                    problems.append(f"unmapped binary {binary}")
                active = {"label": head[1], "binary": binary, "line": number,
                          "kind": "binary", **(mapping or {})}
            else:
                active = {"label": doc[1], "package": (expected_docs or {}).get(doc[1], doc[1].replace("_", "-")),
                          "line": number, "kind": "doctest"}
            active["failures"] = []
            targets.append(active)
        if result:
            if not active or "counts" in active:
                problems.append(f"orphan or duplicate result at line {number}")
                continue
            active["result_line"] = number
            active["counts"] = dict(zip(("passed", "failed", "ignored", "measured", "filtered_out"),
                                         map(int, result.groups()[1:])))
            active["outcome"] = result[1]
        failed = FAILED.match(line) or PANIC_HEADER.match(line)
        if failed and active:
            if not any(f["test"] == failed[1] for f in active["failures"]):
                active["failures"].append({"test": failed[1], "line": number,
                                           "primary": "UNKNOWN", "secondary": [],
                                           "reason": "Root cause requires source and failure-body review."})
    if active and "counts" not in active:
        problems.append(f"missing result for header at line {active['line']}")
    observed = [t["binary"] for t in targets if t["kind"] == "binary"]
    missing = sorted(set(artifacts) - set(observed))
    duplicate = sorted({name for name in observed if observed.count(name) > 1})
    if missing:
        problems.append(f"{len(missing)} expected binaries were not run")
    if duplicate:
        problems.append("duplicate binary executions")
    doc_names = [t["label"] for t in targets if t["kind"] == "doctest"]
    if expected_docs is not None and (set(doc_names) != set(expected_docs) or len(doc_names) != len(set(doc_names))):
        problems.append("doctest headers do not match workspace metadata")
    if not artifacts or not targets:
        problems.append("empty artifacts or transcript")
    if run.get("status") != "FINISHED" or run.get("exit_code") not in (0, 101):
        problems.append("runner did not record a normal cargo completion")
    for target in targets:
        count = target.get("counts", {}).get("failed", 0)
        if count != len(target["failures"]):
            problems.append(f"failure identities do not match count at line {target['line']}")
    def totals(selected):
        return {key: sum(t.get("counts", {}).get(key, 0) for t in selected)
                for key in ("passed", "failed", "ignored", "measured", "filtered_out")}
    adapters = [t for t in targets if t.get("package") == "wind-adapters"]
    return {"schema_version": 1, "run": run, "complete": not problems,
            "problems": problems, "expected_binary_count": len(artifacts),
            "observed_binary_count": len(observed), "missing_binaries": missing,
            "duplicate_binaries": duplicate, "target_count": len(targets),
            "expected_doctests": expected_docs, "observed_doctests": doc_names,
            "totals": totals(targets), "wind_adapters": {"target_count": len(adapters),
            "complete": bool(adapters) and not problems, "totals": totals(adapters)},
            "targets": targets,
            "classification_note": "UNKNOWN is explicit; never inferred as environment, WIP or code from a test name."}


def apply_classifications(result: dict, review: dict) -> None:
    available = {(t.get("package"), t["label"], f["test"]): f
                 for t in result["targets"] for f in t["failures"]}
    seen = set()
    for row in review["classifications"]:
        key = (row["package"], row["target"], row["test"])
        if key not in available or key in seen:
            raise ValueError(f"Unknown or duplicate reviewed failure: {key}")
        if row["primary"] not in ("ENVIRONMENT", "CODE", "WIP", "UNKNOWN"):
            raise ValueError(f"Invalid primary class: {row['primary']}")
        if row["primary"] != "UNKNOWN" and not row.get("source_refs"):
            raise ValueError(f"Missing reviewed source evidence: {key}")
        seen.add(key)
        available[key].update({k: row[k] for k in ("primary", "reason", "secondary", "source_refs")})


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--run", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--classifications", type=Path)
    parser.add_argument("--metadata", type=Path, required=True)
    args = parser.parse_args()
    metadata = next(json.loads(line) for line in args.metadata.read_text(encoding="utf-8").splitlines()
                    if line.startswith('{"packages":'))
    expected_docs = {t["name"]: p["name"] for p in metadata["packages"]
                     if p["id"] in metadata["workspace_members"] for t in p["targets"]
                     if t.get("doctest") and any(k in t["kind"] for k in ("lib", "rlib", "proc-macro"))}
    result = summarize(args.log.read_text(encoding="utf-8", errors="replace"),
                       artifact_map(args.artifacts.read_text(encoding="utf-8", errors="replace")),
                       json.loads(args.run.read_text(encoding="utf-8")), expected_docs)
    if args.classifications:
        apply_classifications(result, json.loads(args.classifications.read_text(encoding="utf-8")))
    result["inputs"] = {str(p): hashlib.sha256(p.read_bytes()).hexdigest()
                        for p in (args.log, args.artifacts, args.run, args.metadata, args.classifications) if p is not None}
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({k: result[k] for k in ("complete", "problems", "totals", "wind_adapters")}, indent=2))
    return 0 if result["complete"] else 1


if __name__ == "__main__":
    raise SystemExit(main())

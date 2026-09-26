import json
import sys
import time
from pathlib import Path

import pytest
from jsonschema import Draft202012Validator
from referencing import Registry, Resource

ROOT = Path(__file__).resolve().parents[2]
SCHEMA_DIR = ROOT / "schemas"
SCHEMA_FILES = [
    "command-envelope.schema.json",
    "event-envelope.schema.json",
    "errors.schema.json",
    "ids.schema.json",
    "ipc-v1.schema.json",
]
EVIDENCE_PATH = ROOT / "evidence" / "g00" / "contracts" / "run.json"

RESULTS = []


def load_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def record(test_id, name, passed, detail=""):
    RESULTS.append(
        {
            "id": test_id,
            "name": name,
            "passed": bool(passed),
            "detail": str(detail),
        }
    )


@pytest.fixture(scope="session")
def schemas():
    docs = {}
    registry = Registry()
    for name in SCHEMA_FILES:
        doc = load_json(SCHEMA_DIR / name)
        docs[name] = doc
        registry = registry.with_resource(doc["$id"], Resource.from_contents(doc))
    return docs, registry


@pytest.fixture(scope="session")
def validator_factory(schemas):
    docs, registry = schemas

    def make(name):
        return Draft202012Validator(docs[name], registry=registry)

    return make


@pytest.fixture(scope="session")
def ref_validator(schemas):
    docs, registry = schemas

    def make(ref):
        return Draft202012Validator({"$ref": ref}, registry=registry)

    return make


@pytest.fixture(scope="session")
def recorder():
    return record


def pytest_sessionfinish(session, exitstatus):
    EVIDENCE_PATH.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "spike": "G00-CONTRACTS",
        "timestamp_unix": int(time.time()),
        "python": sys.version.split()[0],
        "test_framework": "pytest",
        "cases": RESULTS,
        "passed": sum(1 for r in RESULTS if r["passed"]),
        "total": len(RESULTS),
        "exitstatus": int(exitstatus),
    }
    EVIDENCE_PATH.write_text(
        json.dumps(payload, indent=2, ensure_ascii=False), encoding="utf-8"
    )

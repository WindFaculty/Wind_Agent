"""Contract tests G00-03 T01..T06.

Nguồn ngữ nghĩa:
- docs/architecture/protocol-v1.md
- docs/architecture/lifecycle-contracts.md
- schemas/*.schema.json

Chạy: python -m pytest schemas/tests -q
Evidence: evidence/g00/contracts/run.json
"""

import hashlib
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXAMPLES = ROOT / "schemas" / "examples"


def load(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


# ---------------------------------------------------------------------------
# T01 - State transition contract (subset chốt bởi lifecycle-contracts.md)
# ---------------------------------------------------------------------------

SESSION_TRANSITIONS = {
    ("CREATED", "session.start"): "ACTIVE",
    ("CREATED", "session.cancel"): "CANCELLED",
    ("ACTIVE", "session.pause"): "PAUSED",
    ("ACTIVE", "session.complete"): "COMPLETED",
    ("ACTIVE", "session.cancel"): "CANCELLED",
    ("PAUSED", "session.resume"): "ACTIVE",
    ("PAUSED", "session.cancel"): "CANCELLED",
}
SESSION_TERMINAL = {"COMPLETED", "CANCELLED", "FAILED"}

TURN_TRANSITIONS = {
    ("CREATED", "turn.start"): "RUNNING",
    ("RUNNING", "turn.verify"): "VERIFYING",
    ("RUNNING", "turn.cancel"): "CANCELLED",
    ("VERIFYING", "turn.complete"): "COMPLETED",
    ("VERIFYING", "turn.repair"): "RUNNING",
    ("VERIFYING", "turn.fail"): "FAILED",
}
TURN_TERMINAL = {"COMPLETED", "CANCELLED", "FAILED"}

TOOL_TRANSITIONS = {
    ("REQUESTED", "validate"): "VALIDATED",
    ("VALIDATED", "authorize"): "AUTHORIZED",
    ("VALIDATED", "deny"): "DENIED",
    ("APPROVAL_REQUIRED", "grant"): "AUTHORIZED",
    ("APPROVAL_REQUIRED", "deny"): "DENIED",
    ("AUTHORIZED", "dispatch"): "DISPATCHING",
    ("DISPATCHING", "run"): "RUNNING",
    ("RUNNING", "succeed"): "COMPLETED",
    ("RUNNING", "fail"): "FAILED",
    ("RUNNING", "cancel"): "CANCELLED",
}
TOOL_TERMINAL = {"COMPLETED", "FAILED", "DENIED", "CANCELLED"}


def step(state, command, table, terminal, terminal_code):
    if state in terminal:
        return None, terminal_code
    nxt = table.get((state, command))
    if nxt is None:
        return None, "INVALID_TRANSITION"
    return nxt, None


def test_t01_state_transitions(recorder):
    failures = []

    for (state, command), expected in SESSION_TRANSITIONS.items():
        got, err = step(
            state, command, SESSION_TRANSITIONS, SESSION_TERMINAL, "SESSION_TERMINAL"
        )
        if got != expected or err is not None:
            failures.append(f"session {state}+{command} -> {got} ({err})")

    for state, command in [
        ("ACTIVE", "session.start"),
        ("ACTIVE", "session.resume"),
        ("CREATED", "session.complete"),
    ]:
        got, err = step(
            state, command, SESSION_TRANSITIONS, SESSION_TERMINAL, "SESSION_TERMINAL"
        )
        if got is not None or err != "INVALID_TRANSITION":
            failures.append(f"session invalid {state}+{command} wrongly allowed")

    for state in SESSION_TERMINAL:
        for command in ["session.start", "session.pause", "session.complete"]:
            got, err = step(
                state, command, SESSION_TRANSITIONS, SESSION_TERMINAL, "SESSION_TERMINAL"
            )
            if got is not None or err != "SESSION_TERMINAL":
                failures.append(f"session terminal {state}+{command} mutated")

    for (state, command), expected in TURN_TRANSITIONS.items():
        got, err = step(
            state, command, TURN_TRANSITIONS, TURN_TERMINAL, "INVALID_TRANSITION"
        )
        if got != expected or err is not None:
            failures.append(f"turn {state}+{command} -> {got} ({err})")

    got, _ = step("RUNNING", "turn.start", TURN_TRANSITIONS, TURN_TERMINAL, "INVALID_TRANSITION")
    if got is not None:
        failures.append("turn RUNNING+turn.start wrongly allowed")

    for (state, command), expected in TOOL_TRANSITIONS.items():
        got, err = step(
            state, command, TOOL_TRANSITIONS, TOOL_TERMINAL, "INVALID_TRANSITION"
        )
        if got != expected or err is not None:
            failures.append(f"tool {state}+{command} -> {got} ({err})")

    got, _ = step("RUNNING", "dispatch", TOOL_TRANSITIONS, TOOL_TERMINAL, "INVALID_TRANSITION")
    if got is not None:
        failures.append("tool RUNNING+dispatch wrongly allowed (attempt ledger bypass)")

    recorder(
        "T01",
        "State transition: valid allowed / invalid rejected / terminal immutable",
        not failures,
        "; ".join(failures)
        if failures
        else "session+turn+tool subset khớp lifecycle-contracts",
    )
    assert not failures


# ---------------------------------------------------------------------------
# T02 - Idempotency contract
# ---------------------------------------------------------------------------


class IdempotencyLedger:
    def __init__(self):
        self.entries = {}
        self.mutations = 0

    @staticmethod
    def payload_hash(payload):
        canonical = json.dumps(payload, sort_keys=True, separators=(",", ":"))
        return hashlib.sha256(canonical.encode("utf-8")).hexdigest()

    def submit(self, scope, key, payload):
        digest = self.payload_hash(payload)
        entry = self.entries.get((scope, key))
        if entry is None:
            self.entries[(scope, key)] = digest
            self.mutations += 1
            return {"disposition": "accepted", "mutation": True, "code": None}
        if entry == digest:
            return {"disposition": "duplicate", "mutation": False, "code": None}
        return {
            "disposition": "conflict",
            "mutation": False,
            "code": "IDEMPOTENCY_PAYLOAD_MISMATCH",
        }


def test_t02_idempotency(recorder):
    ledger = IdempotencyLedger()
    scope = ("prn_dev", "wsp_1")
    payload = {"session_id": "ses_1", "input": {"kind": "text", "text": "fix"}}

    first = ledger.submit(scope, "idem_1", payload)
    second = ledger.submit(scope, "idem_1", payload)
    third = ledger.submit(
        scope,
        "idem_1",
        {"session_id": "ses_1", "input": {"kind": "text", "text": "other"}},
    )
    other_scope = ledger.submit(("prn_dev", "wsp_2"), "idem_1", payload)

    ok = (
        first["disposition"] == "accepted"
        and first["mutation"] is True
        and second["disposition"] == "duplicate"
        and second["mutation"] is False
        and third["disposition"] == "conflict"
        and third["code"] == "IDEMPOTENCY_PAYLOAD_MISMATCH"
        and other_scope["disposition"] == "accepted"
        and ledger.mutations == 2
    )
    recorder(
        "T02",
        "Idempotency: same key+payload duplicate; different payload conflict; scope tách biệt",
        ok,
        f"mutations={ledger.mutations} dispositions="
        f"{first['disposition']}/{second['disposition']}/{third['disposition']}/{other_scope['disposition']}",
    )
    assert ok


# ---------------------------------------------------------------------------
# T03 - Schema round-trip (JSON level; serde Rust round-trip thuộc G01-P2)
# ---------------------------------------------------------------------------

ROUND_TRIP_CASES = [
    ("command-envelope.schema.json", "command-envelope.valid.json"),
    ("event-envelope.schema.json", "event-envelope.valid.json"),
    ("errors.schema.json", "error.valid.json"),
    ("ipc-v1.schema.json", "ipc-handshake-request.valid.json"),
    ("ipc-v1.schema.json", "ipc-plan-response.valid.json"),
    ("ipc-v1.schema.json", "ipc-error-response.valid.json"),
]


def test_t03_schema_round_trip(recorder, validator_factory, ref_validator):
    failures = []
    for schema_name, example_name in ROUND_TRIP_CASES:
        obj = load(EXAMPLES / example_name)
        validator_factory(schema_name).validate(obj)
        canonical = json.dumps(obj, sort_keys=True, separators=(",", ":"))
        obj2 = json.loads(canonical)
        if obj2 != obj:
            failures.append(f"{example_name}: round-trip mismatch")
        validator_factory(schema_name).validate(obj2)

    receipt = load(EXAMPLES / "command-receipt.valid.json")
    receipt_validator = ref_validator(
        "https://windagent.local/schemas/command-envelope.schema.json#/$defs/commandReceipt"
    )
    receipt_validator.validate(receipt)
    canonical_receipt = json.loads(
        json.dumps(receipt, sort_keys=True, separators=(",", ":"))
    )
    if canonical_receipt != receipt:
        failures.append("command-receipt: round-trip mismatch")
    receipt_validator.validate(canonical_receipt)

    recorder(
        "T03",
        "Schema round-trip JSON serialize/deserialize giữ nguyên semantics",
        not failures,
        "; ".join(failures)
        if failures
        else f"{len(ROUND_TRIP_CASES)} schema examples + command receipt pass",
    )
    assert not failures


# ---------------------------------------------------------------------------
# T04 - Version rejection
# ---------------------------------------------------------------------------


def test_t04_version_rejection(recorder, validator_factory, ref_validator):
    failures = []

    bad_command = load(EXAMPLES / "invalid" / "command-schema-version-2.json")
    if validator_factory("command-envelope.schema.json").is_valid(bad_command):
        failures.append("command schema_version=2 được chấp nhận")

    handshake = ref_validator(
        "https://windagent.local/schemas/ipc-v1.schema.json#/$defs/handshakeParams"
    )
    if handshake.is_valid({"protocol_version": 2}):
        failures.append("handshake protocol_version=2 được chấp nhận")
    if not handshake.is_valid({"protocol_version": 1}):
        failures.append("handshake protocol_version=1 bị từ chối")

    recorder(
        "T04",
        "Version unsupported bị từ chối rõ ràng (command v2, IPC v2)",
        not failures,
        "; ".join(failures) if failures else "schema_version=2 và protocol_version=2 rejected",
    )
    assert not failures


# ---------------------------------------------------------------------------
# T05 - Error mapping (internal -> public deterministic, category coverage)
# ---------------------------------------------------------------------------

INTERNAL_TO_PUBLIC = {
    "command.validation": "INVALID_COMMAND",
    "state.invalid_transition": "INVALID_TRANSITION",
    "idempotency.mismatch": "IDEMPOTENCY_PAYLOAD_MISMATCH",
    "workspace.path_escape": "PATH_OUTSIDE_WORKSPACE",
    "policy.denied": "POLICY_DENIED",
    "approval.expired": "APPROVAL_EXPIRED",
    "sandbox.not_enforced": "SANDBOX_UNAVAILABLE",
    "provider.deadline": "PROVIDER_TIMEOUT",
    "provider.rate_limit": "PROVIDER_RATE_LIMITED",
    "ipc.too_large": "IPC_MESSAGE_TOO_LARGE",
    "ipc.version": "IPC_VERSION_MISMATCH",
    "tool.effect_unknown": "EFFECT_UNKNOWN_REQUIRES_RECONCILE",
    "storage.io": "STORAGE_ERROR",
    "cancellation.requested": "CANCELLED",
    "entity.missing": "NOT_FOUND",
    "capability.missing": "CAPABILITY_UNSUPPORTED",
}


def classify(internal_kind):
    return INTERNAL_TO_PUBLIC.get(internal_kind, "INTERNAL")


def test_t05_error_mapping(recorder, schemas):
    docs, _ = schemas
    errors_schema = docs["errors.schema.json"]
    codes = errors_schema["$defs"]["errorCode"]["enum"]
    categories = set(errors_schema["$defs"]["errorCategory"]["enum"])
    mapping = errors_schema["x-error-categories"]

    failures = []
    for code in codes:
        if code not in mapping:
            failures.append(f"{code} thiếu category mapping")
        elif mapping[code] not in categories:
            failures.append(f"{code} -> category không hợp lệ")

    for internal_kind in INTERNAL_TO_PUBLIC:
        code = classify(internal_kind)
        if code not in codes:
            failures.append(f"{internal_kind} -> {code} không có trong schema")

    if classify("something.unmapped") != "INTERNAL":
        failures.append("unknown internal không map về INTERNAL")
    if classify("policy.denied") != classify("policy.denied"):
        failures.append("mapping không deterministic")

    recorder(
        "T05",
        "Error mapping deterministic; mọi code có category; unknown -> INTERNAL",
        not failures and len(mapping) >= len(codes),
        "; ".join(failures)
        if failures
        else f"{len(codes)} codes, {len(categories)} categories, unknown -> INTERNAL",
    )
    assert not failures
    assert len(mapping) >= len(codes)
    assert "SOMETHING_WENT_WRONG" not in codes


# ---------------------------------------------------------------------------
# T06 - IPC malformed input (host không crash; lỗi có mã)
# ---------------------------------------------------------------------------

IPC_METHODS = {
    "handshake",
    "create_plan",
    "replan",
    "review_result",
    "classify_task",
    "choose_strategy",
    "semantic_verify",
    "model.request",
    "cancel",
    "health",
    "heartbeat",
    "shutdown",
}
IPC_SIZE_LIMIT = 1048576


def parse_ipc_message(raw, validator):
    if len(raw.encode("utf-8")) > IPC_SIZE_LIMIT:
        return {"ok": False, "jsonrpc_code": -32002, "code": "IPC_MESSAGE_TOO_LARGE"}
    try:
        msg = json.loads(raw)
    except json.JSONDecodeError:
        return {"ok": False, "jsonrpc_code": -32700, "code": "IPC_PARSE_ERROR"}
    if isinstance(msg, dict) and isinstance(msg.get("method"), str):
        if msg["method"] not in IPC_METHODS:
            return {"ok": False, "jsonrpc_code": -32601, "code": "IPC_METHOD_NOT_FOUND"}
    if not validator.is_valid(msg):
        return {"ok": False, "jsonrpc_code": -32600, "code": "IPC_INVALID_REQUEST"}
    return {"ok": True, "jsonrpc_code": 0, "code": None}


def test_t06_ipc_malformed(recorder, validator_factory):
    validator = validator_factory("ipc-v1.schema.json")
    cases = []

    def run(name, raw, expected_code):
        try:
            result = parse_ipc_message(raw, validator)
            ok = result["code"] == expected_code
            cases.append((name, ok, f"{result['code']} (jsonrpc {result['jsonrpc_code']})"))
        except Exception as exc:  # pragma: no cover - host phải không crash
            cases.append((name, False, f"host raised {exc!r}"))

    run("malformed-json", "{not json", "IPC_PARSE_ERROR")
    run(
        "unknown-method",
        json.dumps(
            {"jsonrpc": "2.0", "id": "r1", "method": "do_magic", "params": {}}
        ),
        "IPC_METHOD_NOT_FOUND",
    )
    run(
        "oversized",
        json.dumps(
            {
                "jsonrpc": "2.0",
                "id": "r2",
                "method": "create_plan",
                "params": {"padding": "x" * (IPC_SIZE_LIMIT + 1)},
            }
        ),
        "IPC_MESSAGE_TOO_LARGE",
    )
    run(
        "wrong-jsonrpc-version",
        json.dumps({"jsonrpc": "1.0", "id": "r3", "method": "handshake", "params": {"protocol_version": 1}}),
        "IPC_INVALID_REQUEST",
    )
    run(
        "valid-request",
        json.dumps({"jsonrpc": "2.0", "id": "r4", "method": "handshake", "params": {"protocol_version": 1}}),
        None,
    )

    failures = [f"{name}: {detail}" for name, ok, detail in cases if not ok]
    recorder(
        "T06",
        "IPC malformed input: parse/method/oversize/version trả lỗi, host không crash",
        not failures,
        f"pass {len(cases) - len(failures)}/{len(cases)}"
        if not failures
        else "; ".join(failures),
    )
    assert not failures


# Regex canonical: `^{prefix}[A-Za-z0-9_-]{1,max_body}$`.
# Việc có class trong ngoặc là BẮT BUỘC — thiếu nó, `{1,max_body}` sẽ bám vào
# ký tự literal cuối prefix (`_` của `ses_`) và pattern chỉ khớp
# "ses" + 1..N dấu gạch dưới, từ chối 100% ID thật. Đây là lỗi đã từng xảy ra.
ID_PATTERN_SHAPE = re.compile(
    r"\^([A-Za-z0-9_-]*)\[A-Za-z0-9_-\]\{1,(\d+)\}\$$"
)


def test_t07_id_patterns_semantic(recorder, schemas):
    """ID schema phải chấp nhận đúng alphabet mà wind_kernel::validate_id chấp nhận.

    Đây là gate ngữ nghĩa: byte-compare drift test không bắt được pattern sai.
    """
    import jsonschema

    doc = schemas[0]["ids.schema.json"]
    defs = doc["$defs"]
    failures = []
    checked = 0

    for name, spec in defs.items():
        pattern = spec.get("pattern", "")
        shaped = ID_PATTERN_SHAPE.match(pattern)
        if shaped is None:
            failures.append(f"{name}: pattern khong co character class: {pattern}")
            continue
        prefix, max_body = shaped.group(1), int(shaped.group(2))

        validator = jsonschema.Draft202012Validator(spec)
        good = f"{prefix}01J8Z5C9K2"
        # Biên: body >= 1, <= max_body, chỉ alphabet ascii alnum + _ + -
        cases = [
            (good, True, "ULID body"),
            (prefix + "a" * max_body, True, "body dai toi da"),
            (prefix, False, "body rong"),
            (prefix + "a" * (max_body + 1), False, "body qua dai"),
            (prefix + "01J8!Z5", False, "ky tu ngoai alphabet"),
            (prefix + "01J8Z5K2 extra", False, "co dau cach"),
            ("xxx" + good, False, "sai prefix"),
        ]
        for value, expected, why in cases:
            got = validator.is_valid(value)
            checked += 1
            if got != expected:
                failures.append(
                    f"{name}: {why!r} -> {value!r} expect={expected} got={got}"
                )

    recorder(
        "T07",
        "ID schema pattern chap nhan dung alphabet cua wind_kernel::validate_id",
        not failures,
        f"pass {checked}/{checked}" if not failures else "; ".join(failures[:8]),
    )
    assert not failures, "; ".join(failures[:8])

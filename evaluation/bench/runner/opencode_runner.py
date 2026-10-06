#!/usr/bin/env python3
"""Read-only OpenCode CLI arm for source QA. Live execution requires --execute.

WHAT THIS IS, AND WHAT IT IS NOT
---------------------------------
It is the OpenCode competitor arm of the Phase 7 parity protocol, built on the
same harness contract as ``claude_runner.py``: the same JSON payload on stdin,
the same host-side ``runtime_runner.grade`` against the host-owned ``source_qa``
contract, the same ``verdict`` vocabulary, the same exit convention. It is NOT a
second scorer and NOT a second harness -- grading happens in ``runtime_runner``,
the one that holds the answer key, so the model never marks its own homework.

It is also NOT a coding-parity measurement. The corpus is source identifier
recall (``evaluation/datasets/parity-protocol.json`` pins
``corpus.parity_claim_allowed: false``), and this file adds no evidence that
could change that.

WHAT IT REFUSES TO DO, AND WHY EACH REFUSAL IS A SCORE IN ITS OWN RIGHT
----------------------------------------------------------------------
1. **No live call without ``--execute``.** Without the flag the process prints a
   ``PLAN_ONLY`` receipt and exits. A plan is not a measurement, and a plan that
   silently became a measurement would spend a provider quota nobody authorised.

2. **No OpenRouter credential, in or out.** ``claude_runner.py`` reads
   ``OPENROUTER_API_KEY`` and passes it to its CLI. This arm must not: it runs
   OpenCode's Free/Zen path, and shipping an OpenRouter key to that path would
   publish a paid credential to a service that does not need one. So this file
   never requires the variable, never reads its value, and
   ``child_environment()`` strips every credential-shaped variable by NAME
   before spawning (only ``scripts/run-opencode-worker.py:58-61`` does the same,
   for the same reason).

3. **The child reads one sanitized workspace, never the repository.** The CLI is
   started with ``--dir <workspace>`` (the same flag
   ``scripts/run-opencode-worker.py:66`` uses, pointed at a scratch tree rather
   than at the repo). The workspace is built by ``runtime_runner`` from
   ``git ls-files '*.rs'`` for the task's crates only, and ``workspace_problems()``
   REFUSES the run unless every file in it is a tracked ``.rs`` file, no symlink
   is present, and the tree lives under the runner's own scratch root. That is
   what makes the answer key unreachable in principle rather than by prompt.

4. **No edits, no shell, no subagents, no network.** The scoped primary agent is
   defined entirely through ``OPENCODE_CONFIG_CONTENT``: a permission map at the
   top level AND the same map repeated on the agent entry, with every mutating
   or outbound tool denied. ``--pure`` is **not** what enforces any of this -- it
   disables external plugin loading, and it is not a switch that silences every
   other configuration source on the machine. An earlier version of this file
   credited ``--pure`` with stopping a user config from widening the permissions
   above; that claim was wrong, so nothing here rests on it. The inline denies
   are what hold.

5. **A structured error event is a refusal, whatever the exit code.** OpenCode
   reports failures as DATA in the same stream as the answer, and a turn that hit
   a provider error can still print prose, an ``ANSWER:`` line and exit 0.
   ``decode_events`` collects those events and ``parse_events`` refuses before it
   grades anything, so a correct-looking span cannot outvote the error that ended
   the run.

6. **An unfinished turn is never graded.** Only a stream whose last completion
   event carries ``reason = "stop"`` carries a final answer. A stream that stops
   after a ``step_start`` and some text is an in-flight or truncated transcript,
   and its text is an intermediate step's output rather than a decision.

7. **The payload's ``task_id`` is bound to the fixture before the CLI is
   spawned.** ``canonical_task_id()`` reads the domain's own ``task.toml`` and
   refuses a payload naming another task (or a fixture filed under a domain it
   does not declare). Without it, one task's answer can be graded and filed under
   another task's id, and no reader of the artifact could detect it.

8. **Unknown stays UNKNOWN.** ``model_actual``, ``provider_actual`` and
   ``physical_model_attempts`` are ``None`` even on a solved task. The CLI's
   ``--model`` string is what the operator REQUESTED; a request is not a routed
   identity, and OpenCode Zen is free to route a request elsewhere. Likewise any
   cost the CLI prints is recorded as ``cli_estimated_cost_usd`` and never as
   ``cost.total_usd``; ``parity.summarise_arm`` requires
   ``verified is True`` and ``source in (provider_billing, provider_generation)``
   for a cost to count, so an estimate cannot leak into mode C.

9. **Nothing that did not measure becomes a score.** A missing task, a mismatched
   ``task_id``, an unsafe workspace, an unprovisionable source, a missing
   executable, a non-zero exit, a timeout, a structured provider error, a
   truncated or unfinished stream, malformed output and output with no text event
   all REFUSE: exit non-zero with an explicit ``secondary`` tag, and ``verdict:
   unknown``. The harness books a non-zero exit as ERROR and refuses to emit a
   rate, so a dead run cannot be read as a zero (``evaluation/bench/RUNNER.md``
   §3.2, §3.5).

Stdlib only, like every other module under ``evaluation/bench``.
"""

from __future__ import annotations

import argparse
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib

import runtime_runner as host

# The model the USER selected for this arm. It is recorded as the REQUEST, never
# as the actual routed model -- see `parse_events`.
MODEL = "opencode/space-bunny-free"
ARM = "opencode-cli"
AGENT_NAME = "bench-source-qa"
SCORE_KIND = "opencode_cli_path_pass_rate"

# Under the repository's `target/`, never beside the answer key.
WORKSPACE_PARENT = "parity-workspaces"
WORKSPACE_PREFIX = "opencode-"

# Mirrors the Claude arm's `--max-turns 12` so both competitor CLIs are bounded
# by the same turn count; a larger budget would make the arms incomparable on a
# field the protocol treats as LIMITING.
MAX_STEPS = 12

# Any non-zero exit is booked by the harness as ERROR and no score is emitted.
# It is NOT a zero. Same sentinel as runtime_runner.NON_MEASUREMENT_EXIT.
NON_MEASUREMENT_EXIT = 3

# Only these names cross into the child. An allowlist, not a denylist: a variable
# nobody thought of cannot be leaked by omission.
INHERITED_ENV = frozenset({
    "PATH", "SYSTEMROOT", "WINDIR", "TEMP", "TMP", "PATHEXT", "COMSPEC",
    "USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA", "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE", "LANG", "LC_ALL", "TZ",
})

# Second, independent guard: a name that mentions a credential is dropped even if
# the allowlist above is later widened. Matched on the NAME only -- this file
# never reads a value, so there is nothing here to leak.
CREDENTIAL_SUBSTRINGS = (
    "API_KEY", "AUTH_TOKEN", "ANTHROPIC", "OPENROUTER", "SECRET", "CREDENTIAL",
    "OPENAI", "GEMINI", "GROQ", "BEARER",
)

# Named explicitly so the refusal survives a renamed allowlist.
CREDENTIAL_NAMES = (
    "OPENROUTER_API_KEY", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL", "OPENAI_API_KEY",
)

# `HOME`/`USERPROFILE` are deliberately retained: OpenCode resolves its own auth
# store there and drops to a signed-out run without it. This file does not read,
# copy or log that store; it can only guarantee what it puts in the environment.

SECRET_SHAPES = (
    re.compile(r"sk-or-[A-Za-z0-9_\-]{8,}"),
    re.compile(r"sk-[A-Za-z0-9_\-]{16,}"),
    re.compile(r"Bearer\s+[A-Za-z0-9._\-]{16,}"),
)

ANSWER_MARKER = re.compile(r"(?im)^[ \t]*ANSWER:[ \t]*(?P<answer>\S.*?)[ \t]*$")

# The ONLY completion this runner will grade. A step that closed with any other
# reason (an error, an aborted run, a budget ceiling) did not deliver a final
# answer, and treating its text as one would turn an unfinished turn into a score.
COMPLETION_REASON = "stop"

# Where the completion event can hide. Both spellings are accepted because this
# repository has no second observation of the stream's envelopes to choose
# between them -- what it HAS observed is only `type == "text"` with `part.text`
# (`scripts/run-opencode-worker.py:96-101`). A stream that matches neither is
# refused as unfinished, never read leniently.
FINISH_EVENT_TYPES = frozenset({"step_finish", "step-finish", "stepFinish", "finish"})
FINISH_PART_TYPES = frozenset({"step-finish", "step_finish"})

# A structured failure in the same stream as the answer. `error` counts wherever
# it appears: an event may carry the payload itself (`{"type": "error", "error":
# {...}}`) or put it on the part (`{"type": "part", "part": {"type": "error",
# "error": "..."}}`), and this runner cannot verify which envelope a given
# OpenCode build emits. Over-reading an error here costs one refused run;
# under-reading it would grade the prose of a run that failed.
ERROR_EVENT_TYPES = frozenset({"error", "Error"})
ERROR_PART_TYPES = frozenset({"error", "Error"})

SYSTEM_PROMPT = (
    "You are answering a question about a Rust workspace that is already scoped to you. "
    "Read files inside this workspace only; do not read home files, environment variables, "
    "credentials or any answer key. You cannot edit, run shell commands or use subagents. "
    "Find the identifiers the question asks about in the actual source, and do not guess a "
    "spelling. Cite the file path you read. Then finish with exactly one final line of the "
    "form 'ANSWER: <identifier>[, <identifier>...]' listing the identifiers you are asserting."
)

# Substrings that mean the failure came from the other side of the wire. Booked as
# `external` by parity.classify_failure, never as a model result.
PROVIDER_ERROR_MARKERS = (
    "api error", "no endpoints", "provider", "429", "rate limit", "quota",
    "insufficient", "overloaded", "503", "502", "401", "unauthorized",
)

# Carried on every record so a reader cannot mistake this arm's number for the
# Claude arm's, or either for a coding-parity result.
LIMITATIONS = [
    "the provider-routed model identity is UNKNOWN; the --model string is a request, not a routing fact",
    "physical model attempts are UNKNOWN; this runner counts CLI invocations, not requests sent to a backend",
    "CLI usage/cost are unverified estimates and are excluded from every cost-normalised score",
    "source QA measures identifier recall; it is NOT code repair and earns no parity claim",
    "grading requires the CLI's own step_finish(reason=stop); this proves CLI turn completion, "
    "not backend identity, physical request coverage or verified billing",
]


def log(message: str) -> None:
    print(f"[opencode_runner] {message}", file=sys.stderr, flush=True)


def scrub(text: str) -> str:
    """Remove anything shaped like a key from text this file will publish.

    The child environment carries no credential by construction, but the child's
    OWN stderr could echo one, and a stderr tail travels into the artifact. A
    scrub is not a substitute for not sending the key; it is the second layer
    for the case where something upstream of this file sent one anyway.
    """
    for pattern in SECRET_SHAPES:
        text = pattern.sub("[REDACTED]", text)
    return text


# --------------------------------------------------------------------------
# the child invocation
# --------------------------------------------------------------------------


def build_permissions() -> dict:
    """The scoped agent's capability map.

    `read` is granted for the workspace root and nowhere else: the scope IS the
    directory named by `--dir`, and `external_directory` denies leaving it. A
    narrower `*.rs` glob would read better, but this file cannot verify in-repo
    how OpenCode matches a nested path against a single-segment glob
    (`scripts/run-opencode-worker.py:30-33` pairs `area/*` with `area\\*`, which
    is consistent with either reading). Depending on unverifiable glob
    semantics to keep the answer key out would be worse than depending on the
    workspace check, which is verifiable here in `workspace_problems()`.
    """
    permissions = {
        "*": "deny",
        "read": {"*": "allow"},
        "glob": "allow",
        "edit": {"*": "deny"},
        "bash": "deny",
        "task": "deny",
        "webfetch": "deny",
        "external_directory": "deny",
    }
    return permissions


def build_config(model: str = MODEL) -> dict:
    """The whole OpenCode configuration for the measured agent.

    Passed through `OPENCODE_CONFIG_CONTENT`, which is how the scoped primary
    agent reaches the CLI without touching any file. The shape is the one
    `scripts/run-opencode-worker.py:53-56` already exercises: a top-level
    permission map, and the same map repeated on the agent entry so the agent
    cannot be more privileged than the default.
    """
    permissions = build_permissions()
    return {
        "$schema": "https://opencode.ai/config.json",
        "share": "disabled",
        "permission": permissions,
        "agent": {
            AGENT_NAME: {
                "mode": "primary",
                "description": "WindAgent source-QA competitor arm, read-only",
                "model": model,
                "prompt": SYSTEM_PROMPT,
                "steps": MAX_STEPS,
                "permission": permissions,
            }
        },
    }


def cli_command(executable: str, workspace: Path, prompt: str, model: str = MODEL) -> list[str]:
    """The argv for one measurement.

    `--format json` for the line-delimited event stream `decode_events` reads;
    `--agent` so the scoped primary agent from `build_config` is the one that
    runs; `--dir` so the CLI's own root is the sanitized workspace rather than the
    repository; the prompt as the trailing positional, matching
    `scripts/run-opencode-worker.py:65-66` rather than a stdin convention this
    repository has no evidence for.

    `--pure` is passed because it disables external plugin loading, and a machine
    running a benchmark should not have third-party code in the measured path. It
    is NOT the permission boundary and NOT a general "ignore all configuration"
    switch: `build_config`'s inline permission map, repeated on the agent entry,
    is what denies edit/bash/task/webfetch/external_directory. A previous version
    of this docstring claimed `--pure` kept a user config from widening the
    permissions, which is not what it does.
    """
    return [executable, "run", "--pure", "--format", "json", "--model", model,
            "--agent", AGENT_NAME, "--dir", str(workspace), prompt]


def child_environment(base: dict | None = None) -> dict:
    """The environment the CLI child may see.

    Built from an allowlist, then filtered again by credential-shaped NAME, then
    the known credential names removed by name. OPENCODE_CONFIG_CONTENT is added
    by the caller because it depends on the measured model.
    """
    source = dict(os.environ if base is None else base)
    env = {name: value for name, value in source.items() if name.upper() in INHERITED_ENV}
    for name in list(env):
        if any(part in name.upper() for part in CREDENTIAL_SUBSTRINGS):
            env.pop(name, None)
    for name in CREDENTIAL_NAMES:
        env.pop(name, None)
    env["PYTHONIOENCODING"] = "utf-8"
    return env


def workspace_problems(workspace: Path, allowed_root: Path) -> list[str]:
    """Every reason this workspace may not be handed to the CLI. Empty is safe.

    Three independent checks, all of them refusals rather than warnings:
    the tree must live under the runner's own scratch root (so `--dir` can never
    be pointed at the repository), it must contain only `.rs` files (so
    `oracle.json`, `task.toml`, `config/`, `.env` and every other non-source
    file is unreachable), and it must contain no symlink (a link is a path out of
    a tree whose contents this file just verified).
    """
    problems: list[str] = []
    try:
        resolved = workspace.resolve()
        root = allowed_root.resolve()
    except OSError as exc:  # pragma: no cover - resolve() on a real path
        return [f"workspace cannot be resolved: {exc}"]
    if resolved == root or root not in resolved.parents:
        problems.append(
            "workspace is not inside the runner's sanitized scratch root; a CLI "
            "pointed at the repository could read the answer key"
        )
    for current, directories, files in os.walk(resolved, followlinks=False):
        here = Path(current)
        for name in list(directories):
            entry = here / name
            if entry.is_symlink():
                directories.remove(name)
                problems.append(f"symlinked directory in workspace: {entry.relative_to(resolved).as_posix()}")
        for name in files:
            entry = here / name
            relative = entry.relative_to(resolved).as_posix()
            if entry.is_symlink():
                problems.append(f"symlink in workspace: {relative}")
            elif entry.suffix != ".rs":
                problems.append(f"non-source file in workspace: {relative}")
    return problems


# --------------------------------------------------------------------------
# the fixture the payload is allowed to name
# --------------------------------------------------------------------------


def canonical_task_id(repo: Path, domain: str) -> str:
    """The task id the domain's own fixture declares.

    Read from `evaluation/tasks/<domain>/task.toml` rather than taken from the
    harness payload, because the payload is the thing under test: an id that
    disagrees with the fixture it is filed next to is the id a measurement would
    be PUBLISHED under, and `parity.compare_arms` pairs arms and checks manifest
    `task_ids` by that string. Two tasks swapping ids would still pair, still
    aggregate and still produce a rate -- just about the wrong questions.

    The declared domain is checked when the fixture carries one. A fixture filed
    under a directory that names another domain is a corpus bug, and grading
    through it would put the answer key one step from the wrong prompt.

    Raises rather than defaulting: an absent or unreadable fixture has no
    canonical id, and inventing one is the failure this function exists to stop.
    """
    task_file = repo / "evaluation" / "tasks" / domain / "task.toml"
    with open(task_file, "rb") as handle:
        fixture = tomllib.load(handle)
    task_id = fixture.get("task_id")
    if not isinstance(task_id, str) or not task_id.strip():
        raise ValueError(f"{task_file} declares no usable task_id")
    declared = fixture.get("domain")
    if declared is not None and not isinstance(declared, str):
        raise ValueError(f"{task_file} declares a non-string domain")
    if isinstance(declared, str) and declared.strip() and declared.strip() != domain:
        raise ValueError(f"{task_file} declares domain {declared!r} but is filed under {domain!r}")
    return task_id.strip()


# --------------------------------------------------------------------------
# decoding what the CLI printed
# --------------------------------------------------------------------------


def _describe(payload) -> str:
    """One readable line for an error payload of unknown shape."""
    if isinstance(payload, str):
        return payload.strip() or "(empty error message)"
    if isinstance(payload, dict):
        name = payload.get("name")
        data = payload.get("data")
        if isinstance(data, dict):
            message = data.get("message")
            if isinstance(message, str) and message.strip():
                return f"{name}: {message.strip()}" if isinstance(name, str) else message.strip()
        if isinstance(name, str) and name.strip():
            return name.strip()
        return json.dumps(payload, ensure_ascii=True, sort_keys=True)[:300]
    return str(payload)


def _tagged(event: dict, part: dict, wanted_events: frozenset, wanted_parts: frozenset) -> bool:
    """Is this event/part one of `wanted`? Type-checked on the way.

    `{"type": ["step_finish"]}` is valid JSON and would raise `TypeError: unhashable`
    from a bare `in frozenset`. A crash on adversarial stdout is a crash, not a
    refusal, and this file must produce a record for every run it starts.
    """
    for value, wanted in ((event.get("type"), wanted_events), (part.get("type"), wanted_parts)):
        if isinstance(value, str) and value in wanted:
            return True
    return False


def error_message(event: dict) -> str | None:
    """The failure this event reports, or None if it reports no failure.

    Structured, not textual: the decision is made from the event's own envelope,
    so it does not depend on a message happening to contain a word like "error".
    """
    part = event.get("part")
    part = part if isinstance(part, dict) else {}
    payload = event.get("error")
    if payload is None:
        payload = part.get("error")
    if not (_tagged(event, part, ERROR_EVENT_TYPES, ERROR_PART_TYPES)
            or isinstance(payload, (str, dict))):
        return None
    if isinstance(payload, (str, dict)):
        return _describe(payload)
    return str(event.get("type") or part.get("type") or "structured error event")


def finish_reason(event: dict) -> str | None:
    """The reason this event closes a step, or None if it closes nothing.

    "" -- rather than None -- for a finish event that carries no reason at all:
    the step closed, and the CLI did not say whether it was done.
    """
    part = event.get("part")
    part = part if isinstance(part, dict) else {}
    if not _tagged(event, part, FINISH_EVENT_TYPES, FINISH_PART_TYPES):
        return None
    reason = part.get("reason", event.get("reason"))
    return reason if isinstance(reason, str) else ""


def decode_events(raw: str) -> dict:
    """Decode the CLI's JSON event stream. Never guesses.

    Line-delimited only, because that is the shape this repository has actually
    observed (`scripts/run-opencode-worker.py:96-101` reads one JSON object per
    line and keys on `type == "text"` with `part.text`). A pretty-printed object
    or a truncated stream therefore decodes as malformed rather than being
    rescued by a lenient fallback -- a partially written last line is exactly
    what a crashed run looks like, and reading it leniently would invent an
    answer.

    Returns:
        text        the concatenated `type == "text"` parts, in emission order
        text_events how many text parts that was
        events      every decoded object, kept for identity/usage extraction
        malformed   1-based line numbers that were not JSON objects
        errors      one message per structured error event, in emission order
        finish      the reason on the LAST completion event, or None when the
                    stream never closed a step at all
        identity    what the CLI CLAIMED about model/provider (reported, never
                    promoted to `model_actual`)
        usage       the CLI's usage block, if it emitted one
        cost_usd    the CLI's cost number, if it emitted a finite one
    """
    events: list[dict] = []
    malformed: list[int] = []
    for number, line in enumerate(raw.splitlines(), start=1):
        stripped = line.strip()
        if not stripped:
            continue
        try:
            event = json.loads(stripped)
        except ValueError:
            malformed.append(number)
            continue
        if isinstance(event, dict):
            events.append(event)
        else:
            malformed.append(number)

    texts: list[str] = []
    errors: list[str] = []
    identity: dict = {}
    usage = None
    cost_usd = None
    finish = None
    for event in events:
        part = event.get("part")
        part = part if isinstance(part, dict) else {}
        if event.get("type") == "step_start" or part.get("type") == "step-start":
            # A later step invalidates an earlier completion certificate.
            finish = None
        text = part.get("text")
        if not isinstance(text, str):
            text = event.get("text") if isinstance(event.get("text"), str) else None
        if event.get("type") == "text" and text is not None:
            texts.append(text)
        reported = error_message(event)
        if reported is not None:
            errors.append(reported)
        reason = finish_reason(event)
        if reason is not None:
            # The LAST completion event wins: a stream that finished and then
            # kept going has not finished, and reading the earlier "stop" would
            # grade text the CLI went on to supersede.
            finish = reason
        for key in ("model", "modelID", "providerID", "agent"):
            value = event.get(key, part.get(key))
            if isinstance(value, str) and value:
                identity[key] = value
        for key in ("usage", "tokens"):
            value = event.get(key, part.get(key))
            if value is not None:
                usage = value
        for key in ("cost", "total_cost_usd"):
            value = event.get(key, part.get(key))
            if isinstance(value, bool):
                continue
            if isinstance(value, (int, float)) and math.isfinite(value):
                cost_usd = float(value)
    return {
        "text": "".join(texts),
        "text_events": len(texts),
        "events": events,
        "malformed": malformed,
        "errors": errors,
        "finish": finish,
        "identity": identity,
        "usage": usage,
        "cost_usd": cost_usd,
    }


def parse_answer(text: str) -> tuple:
    """The declared answer span and whether the CLI honoured the format.

    The prompt declares a final `ANSWER:` line, so when it is present it is the
    answer and the prose around it is reasoning. When it is absent the whole text
    is graded and the record is FLAGGED, rather than refusing: the answer is
    still evidence, and throwing it away would trade a measurement for a
    formatting complaint. The flag is what lets a reader distrust it.
    """
    matches = ANSWER_MARKER.findall(text)
    if matches:
        return matches[-1].strip(), True
    return text.strip(), False


def _provider_tag(reason: str) -> str:
    lowered = reason.lower()
    return ("provider_error"
            if any(marker in lowered for marker in PROVIDER_ERROR_MARKERS)
            else "harness_crash")


def parse_events(decoded: dict, rc: int, task: dict, task_id: str, stderr: str = "") -> dict:
    """Grade only a finished, decodable, error-free final answer.

    The order of the refusals is the order of what can mislead most. A stream
    that cannot be decoded is not evidence of anything; a stream that carries a
    structured error is a failed run whatever its exit code, and the prose it
    printed on the way out is not an answer; a non-zero exit is the same refusal
    seen from the other side; a stream with no text has nothing to grade; and a
    stream whose step never closed has produced an intermediate step's output
    rather than a decision.

    Every one of them returns `verdict: "unknown"` with a `secondary` tag from
    `parity.SECONDARY_TAGS`, so the run lands in the UNKNOWN ledger instead of
    the failed population.
    """
    record = {
        "task_id": task_id,
        "arm": ARM,
        "repeat_index": 0,
        "score_kind": SCORE_KIND,
        "is_windagent_runtime": False,
        # A routed identity this process cannot observe. Requested string in,
        # UNKNOWN out.
        "is_model_measurement": None,
        "physical_model_attempts": None,
        "verdict": "unknown",
        "cost": {
            "total_usd": None,
            "verified": False,
            "source": "UNKNOWN",
            "impact": "the CLI's own cost figure is an unverified estimate, not provider billing",
        },
        "model_actual": None,
        "provider_actual": None,
    }
    if decoded.get("malformed"):
        record["failure"] = {
            "secondary": ["malformed_report"],
            "reason": f"{len(decoded['malformed'])} output line(s) were not JSON objects",
        }
        return record
    errors = decoded.get("errors") or []
    if errors:
        detail = "; ".join(errors[:3])[:400]
        record["failure"] = {
            "secondary": [_provider_tag(detail)],
            "reason": (f"the CLI reported {len(errors)} structured error event(s) in a run that "
                       f"exited {rc}; text printed before an error is not a final answer: {detail}"),
        }
        return record
    if rc != 0:
        record["failure"] = {
            "secondary": [_provider_tag(stderr or "")],
            "reason": (stderr.strip().splitlines()[-1][:500] if stderr.strip()
                       else f"OpenCode CLI exited {rc} without a usable final answer"),
        }
        return record
    if not decoded.get("text", "").strip():
        record["failure"] = {
            "secondary": ["empty_output"],
            "reason": "the CLI emitted no text event to grade",
        }
        return record
    finish = decoded.get("finish")
    if finish != COMPLETION_REASON:
        record["failure"] = {
            "secondary": ["malformed_report"],
            "reason": (f"the event stream ends with finish reason {finish!r} rather than "
                       f"{COMPLETION_REASON!r}, so the CLI never declared the turn complete; "
                       "an intermediate step's text is not a final answer"),
        }
        return record

    # Recorded as what the CLI CLAIMED. Never copied into model_actual.
    record["cli_reported_identity"] = decoded.get("identity") or None
    record["cli_reported_usage"] = decoded.get("usage")
    record["cli_estimated_cost_usd"] = decoded.get("cost_usd")
    record["completion_reason"] = finish
    answer, declared = parse_answer(decoded["text"])
    record["answer_format"] = "declared" if declared else "undeclared"
    passed, reason = host.grade(answer, task["asked"])
    record.update(verdict="solved" if passed else "failed", passed=passed,
                  reason=reason, answer=scrub(answer))
    if not passed:
        record["failure"] = {"secondary": ["wrong_answer"], "reason": reason}
    return record


def _kill_tree(pid: int) -> int:
    """Kill the CLI and everything it spawned. Returns the cleanup exit code."""
    if os.name == "nt":
        stopped = subprocess.run(["taskkill", "/PID", str(pid), "/T", "/F"],
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                 check=False)
        return stopped.returncode
    try:
        os.kill(pid, 9)
    except OSError:
        return 1
    return 0


# --------------------------------------------------------------------------
# entry point
# --------------------------------------------------------------------------


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--execute", action="store_true",
                        help="make the live CLI call; without it this prints a plan receipt")
    parser.add_argument("--opencode", default="opencode")
    parser.add_argument("--model", default=MODEL)
    parser.add_argument("--timeout", type=int, default=540)
    args = parser.parse_args()
    if not 1 <= args.timeout <= 900:
        parser.error("timeout must be between 1 and 900 seconds")

    try:
        payload = json.loads(sys.stdin.read() or "{}")
    except ValueError:
        parser.error("the harness payload on stdin is not JSON; no measurement was attempted")
    if not isinstance(payload, dict):
        parser.error("the harness payload must be a JSON object")
    domain = payload.get("domain", "")
    if not isinstance(domain, str) or not re.fullmatch(r"[a-zA-Z0-9_-]+", domain):
        parser.error("domain must be a fixture identifier")
    if not isinstance(payload.get("task_id"), str) or not payload["task_id"]:
        parser.error("task_id is required")

    if not args.execute:
        print(json.dumps({"status": "PLAN_ONLY", "arm": ARM,
                          "model_requested": args.model,
                          "provider_requested": "opencode-zen",
                          "scope": "source QA only",
                          "credential_required": None,
                          "physical_model_attempts": 0,
                          "is_model_measurement": False}))
        return 0

    executable = shutil.which(args.opencode)
    if not executable:
        parser.error("OpenCode CLI executable not found")
    try:
        repo = host.find_repo_root()
    except (FileNotFoundError, OSError) as exc:
        parser.error(str(exc))

    # The host's own contract switch: without it `load_task` grades against the
    # scenario expectations instead of the source-QA identifiers.
    os.environ["WIND_BENCH_SOURCE_QA"] = "1"
    try:
        task = host.load_task(repo, domain)
    except (FileNotFoundError, ValueError, OSError, KeyError) as exc:
        parser.error(f"refusing domain {domain!r}: {exc}")
    if task["ungradeable"]:
        parser.error("fixture has no host-owned expected identifiers")
    # Bound to the fixture BEFORE anything can reach a provider: a measurement
    # filed under another task's id is a rate computed over the wrong questions,
    # and every downstream reader -- including `parity.compare_arms`'s manifest
    # check -- pairs arms by that string.
    try:
        expected_id = canonical_task_id(repo, domain)
    except (FileNotFoundError, OSError, KeyError, ValueError, tomllib.TOMLDecodeError) as exc:
        parser.error(f"refusing domain {domain!r}: {exc}")
    if payload["task_id"] != expected_id:
        parser.error(
            f"task_id {payload['task_id']!r} does not match the fixture for domain {domain!r} "
            f"({expected_id!r}); refusing to grade one task's answer under another task's name"
        )
    prompt = payload.get("prompt") or task["prompt"]
    if not isinstance(prompt, str) or not prompt.strip():
        parser.error("prompt must be a nonempty string")

    parent = repo / "target" / WORKSPACE_PARENT
    parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=WORKSPACE_PREFIX, dir=parent) as temporary:
        workspace = Path(temporary)
        try:
            index = host.crate_dirs(repo)
            copied = sum(host.copy_crate_source(repo, workspace, crate, index)
                         for crate in task["source_crates"])
        except (FileNotFoundError, OSError) as exc:
            parser.error(f"could not provision a source-only workspace: {exc}")
        if not copied:
            parser.error("no source files were provisioned; refusing to measure with an empty workspace")
        problems = workspace_problems(workspace, parent)
        if problems:
            log("NOT A MEASUREMENT -- refusing an unsafe workspace: " + "; ".join(problems[:5]))
            parser.error("refusing an unsafe workspace: " + "; ".join(problems[:5]))
        log(f"{domain}: workspace={workspace} ({copied} tracked .rs files), "
            f"model_requested={args.model}")

        env = child_environment()
        env["OPENCODE_CONFIG_CONTENT"] = json.dumps(build_config(args.model))
        start = time.monotonic()
        command = cli_command(executable, workspace, prompt, args.model)
        log(f"invoking: opencode run --pure --format json --agent {AGENT_NAME} "
            f"--dir <workspace> (timeout {args.timeout}s)")
        try:
            proc = subprocess.Popen(command, cwd=workspace, env=env,
                                    stdin=subprocess.DEVNULL,
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        except (OSError, subprocess.SubprocessError) as exc:
            record = parse_events({"malformed": [0]}, 1, task, payload["task_id"])
            record["failure"] = {"secondary": ["harness_crash"], "reason": scrub(str(exc))[:500]}
            record.update(model_requested=args.model, provider_requested="opencode-zen",
                          duration_ms=round((time.monotonic() - start) * 1000),
                          source_files=copied, cli_invocations=0,
                          limitations=LIMITATIONS)
            return emit(record)
        try:
            stdout, stderr = proc.communicate(timeout=args.timeout)
        except subprocess.TimeoutExpired:
            cleanup = _kill_tree(proc.pid)
            try:
                proc.communicate(timeout=10)
            except subprocess.TimeoutExpired:  # pragma: no cover - survives a kill
                pass
            record = parse_events({"malformed": [0]}, 124, task, payload["task_id"])
            record["failure"] = {"secondary": ["timeout"],
                                 "reason": "harness timeout; not a model capability failure"}
            record["timeout_cleanup_exit"] = cleanup
            log("NOT A MEASUREMENT -- harness timeout")
        else:
            raw = stdout.decode("utf-8", errors="replace")
            tail = scrub(stderr.decode("utf-8", errors="replace")).strip()
            record = parse_events(decode_events(raw), proc.returncode, task,
                                  payload["task_id"], tail)
            if record["verdict"] != "solved":
                log(f"{'NOT A MEASUREMENT' if record['verdict'] == 'unknown' else 'FAIL'}"
                    f" -- {record.get('reason', '')}")
            if tail and record["verdict"] == "unknown":
                record["stderr_tail"] = tail[-500:]
        record.update(model_requested=args.model, provider_requested="opencode-zen",
                      duration_ms=round((time.monotonic() - start) * 1000),
                      source_files=copied, cli_invocations=1, limitations=LIMITATIONS)
        return emit(record)


def emit(record: dict) -> int:
    """The ONLY write to stdout, and the only place an exit code is chosen."""
    sys.stdout.write(json.dumps(record, ensure_ascii=True, allow_nan=False))
    sys.stdout.flush()
    return 0 if record["verdict"] in {"solved", "failed"} else NON_MEASUREMENT_EXIT


if __name__ == "__main__":
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    raise SystemExit(main())

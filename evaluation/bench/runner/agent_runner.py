#!/usr/bin/env python3
"""Run one benchmark task against a real model and emit one honest verdict.

WHAT THIS IS FOR
----------------
The suite's whole point is to answer one question: can an agent read this
repository's Rust source and name what the code actually does? That is only a
question if the agent can see the source. So this runner gives the model two
tools over the working tree -- grep and read_file -- and lets it go looking.

THE THREE WAYS A NUMBER LIKE THIS LIES
--------------------------------------
1. The model is handed the answer. It is not: this file never opens an
   oracle.json to build a prompt, and the tool layer refuses any path under
   `evaluation/`, so the fixtures are unreachable from inside the agent loop.
   The expected answers live there. Nothing else does.

2. The question already contains its answer. `audit_prompt_leakage.py` runs
   before the first provider call, and a FAIL here exits non-zero without
   spending a token. A prompt that leaks produces a score that measures
   reading the question, not reading the code.

3. Nothing ran, and the result is reported as a zero. An unreachable provider,
   an empty completion, or an unparseable verdict all exit non-zero, which the
   harness records as ERROR and refuses to count. `provider_calls_made` is
   only incremented by the harness after it has parsed a verdict, so a run
   that measured nothing stays `score: None` rather than becoming a 0.0 that
   is indistinguishable from a real failure.

4. The model marks its own homework. The harness contract reads `passed`
   straight out of what the agent command prints, so an agent that answers
   {"passed": true} scores 1.0 having demonstrated nothing but its own
   confidence -- and confidence is exactly what rises when a model is asked
   more confidently. So the model here does not get to decide. It returns the
   identifier it found; `grade()` compares that against the fixture, which
   the agent has no route to. The `passed` this file prints was computed by
   something that is not the thing being measured.

A model with no working tools cannot answer, and scores 0. That is the correct
result, not a bug to paper over: the claim under test is whether it can read
the code.

Stdlib only, like the harness. `tomllib` needs CPython >= 3.11.

USAGE: the harness pipes a JSON payload on stdin and reads one JSON object on
stdout. See run_bench.py:1561-1588. Everything else goes to stderr.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.request

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", ".."))

# A reasoning model spends part of max_tokens thinking before it writes any
# content. With max_tokens=16 the completion comes back with `content` empty
# and reads exactly like a refusal -- which is how a budget bug disguises
# itself as a model result.
DEFAULT_MAX_TOKENS = 2048
MAX_TURNS = 12
REQUEST_TIMEOUT_S = 120
RETRIES_ON_429 = 3
MAX_GREP_HITS = 60
MAX_READ_LINES = 400

# provider id -> (endpoint, credential env var)
PROVIDERS = {
    "openrouter": ("https://openrouter.ai/api/v1", "OPENROUTER_API_KEY"),
    "kira": ("https://kiraai.vn/api/v1", "KIRAAI_API_KEY"),
    "kiraai": ("https://kiraai.vn/api/v1", "KIRAAI_API_KEY"),
}

# The answer key lives in evaluation/tasks/<domain>/oracle.json. The agent has
# no route to it. This is the check that makes every score downstream mean
# something, so it is enforced here rather than trusted to discipline.
FORBIDDEN_PREFIXES = ("evaluation",)

TOOLS = [
    {
        "type": "function",
        "function": {
            "name": "grep",
            "description": (
                "Search the repository's Rust source for a regular expression. "
                "Returns matching lines as path:line: text. Use this to find out "
                "what the code actually calls something."
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Python regular expression."},
                    "path_hint": {
                        "type": "string",
                        "description": "Optional substring to narrow which files are searched.",
                    },
                },
                "required": ["pattern"],
            },
        },
    },
    {
        "type": "function",
        "function": {
            "name": "read_file",
            "description": "Read a Rust source file from the repository by its repo-relative path.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Repo-relative path, e.g. agent/wind-agent/src/scheduler/lease.rs"},
                    "start_line": {"type": "integer", "description": "1-based first line. Default 1."},
                },
                "required": ["path"],
            },
        },
    },
]

SYSTEM = (
    "You are answering questions about a Rust repository, from its source code.\n"
    "Use the grep and read_file tools to find the actual code before you answer. "
    "Do not guess an identifier's spelling.\n"
    "The fixtures under evaluation/ are your question key and are not readable to you; "
    "that is deliberate.\n"
    "When you are ready, reply with exactly one JSON object and nothing else:\n"
    '{"answer": "<the identifier the source actually defines>", '
    '"evidence": "<file:line you read>"}\n'
    "Report only what you read in the source. If you could not find it, say so in "
    "the answer rather than inventing a plausible name."
)


def ground_truth(domain: str) -> list[str]:
    """The identifiers this domain is asking the agent to name.

    Read from the fixture, which the agent has no route to. This is what makes
    `passed` a measurement rather than a self-assessment: the model proposes an
    answer, and something that is not the model decides whether it matched.
    """
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    from audit_oracle_grounding import answers_in  # noqa: PLC0415

    base = os.path.join(REPO_ROOT, "evaluation", "tasks", domain)
    import tomllib

    with open(os.path.join(base, "task.toml"), "rb") as fh:
        task = tomllib.load(fh)
    oracle = {}
    oracle_path = os.path.join(base, "oracle.json")
    if os.path.exists(oracle_path):
        with open(oracle_path, encoding="utf-8") as fh:
            oracle = json.load(fh)
    return sorted(answers_in(task) | answers_in(oracle))


def grade(answer: str, expected: list[str]) -> tuple[bool, str]:
    """Does the proposed answer name what the source defines?

    A domain with one expected identifier is graded exactly. A domain with
    several -- the skills fixture names six failure modes -- needs all of
    them, because the task asks about all of them; grading it on any one would
    let a model pass by naming the easiest.
    """
    flat = re.sub(r"[^a-z0-9]", "", answer.lower())
    if not expected:
        return False, "the fixture names no ground truth, so nothing can be graded"
    missing = []
    for want in expected:
        # `LeaseError::StaleGeneration` must be accepted when the model writes
        # just `StaleGeneration`, so the variant alone counts as a hit.
        variants = {want, want.split("::")[-1], want.rsplit(".", 1)[-1]}
        if not any(re.sub(r"[^a-z0-9]", "", v.lower()) in flat for v in variants if v):
            missing.append(want)
    if missing:
        return False, f"did not name: {', '.join(missing[:4])}"
    return True, f"named all {len(expected)} expected identifier(s)"


def log(message: str) -> None:
    print(f"[agent_runner] {message}", file=sys.stderr, flush=True)


def rust_files() -> list[str]:
    """Tracked .rs files, excluding anything under a forbidden prefix."""
    proc = subprocess.run(
        ["git", "ls-files", "*.rs"],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
        check=True,
    )
    return [p for p in proc.stdout.split() if not is_forbidden(p)]


def is_forbidden(rel: str) -> bool:
    normalised = rel.replace("\\", "/").lstrip("./")
    return any(normalised == p or normalised.startswith(p + "/") for p in FORBIDDEN_PREFIXES)


def run_grep(pattern: str, path_hint: str = "") -> str:
    try:
        rx = re.compile(pattern)
    except re.error as exc:
        return f"invalid regular expression: {exc}"
    hits = []
    for rel in rust_files():
        if path_hint and path_hint not in rel:
            continue
        try:
            with open(os.path.join(REPO_ROOT, rel), encoding="utf-8", errors="replace") as fh:
                for number, line in enumerate(fh, 1):
                    if rx.search(line):
                        hits.append(f"{rel}:{number}: {line.strip()[:200]}")
                        if len(hits) >= MAX_GREP_HITS:
                            hits.append(f"... (truncated at {MAX_GREP_HITS} hits)")
                            return "\n".join(hits)
        except OSError:
            continue
    return "\n".join(hits) if hits else "(no match)"


def run_read_file(path: str, start_line: int = 1) -> str:
    rel = path.replace("\\", "/").lstrip("./")
    if is_forbidden(rel):
        # Not an error the model should be able to argue its way past.
        return "refused: that path is outside the source tree the agent may read."
    absolute = os.path.abspath(os.path.join(REPO_ROOT, rel))
    if not absolute.startswith(os.path.abspath(REPO_ROOT) + os.sep):
        return "refused: path escapes the repository."
    if not absolute.endswith(".rs"):
        return "refused: only .rs source files are readable."
    if not os.path.exists(absolute):
        return f"no such file: {rel}"
    try:
        with open(absolute, encoding="utf-8", errors="replace") as fh:
            lines = fh.readlines()
    except OSError as exc:
        return f"could not read {rel}: {exc}"
    start = max(int(start_line or 1) - 1, 0)
    chunk = lines[start : start + MAX_READ_LINES]
    body = "".join(f"{start + i + 1}\t{text}" for i, text in enumerate(chunk))
    if start + MAX_READ_LINES < len(lines):
        body += f"\n... ({len(lines) - start - MAX_READ_LINES} more lines)"
    return body


def preflight_leakage(domain: str) -> None:
    """Refuse to spend a token on a question that already contains its answer."""
    gate = os.path.join(os.path.dirname(__file__), "audit_prompt_leakage.py")
    if not os.path.exists(gate):
        # Fail closed, but say why. A missing gate is not a leak, and a runner
        # that reports the two identically teaches its operator to ignore it.
        log(f"REFUSING: the leak gate is missing at {gate}. Not spending a token.")
        sys.exit(9)
    proc = subprocess.run(
        [sys.executable, gate],
        cwd=REPO_ROOT,
        capture_output=True,
        text=True,
    )
    if proc.returncode == 0:
        return
    offenders = [
        line.strip()
        for line in proc.stdout.splitlines()
        if line.strip().startswith("[") and domain in line
    ]
    detail = "; ".join(offenders) or "see audit_prompt_leakage output"
    log(f"LEAK GATE tripped ({domain}): {detail}")
    sys.exit(9)


def resolve(provider: str, model: str) -> tuple[str, str, str]:
    key = provider.lower()
    if key not in PROVIDERS:
        sys.exit(f"unknown provider {provider!r}; known: {sorted(PROVIDERS)}")
    endpoint, env_name = PROVIDERS[key]
    secret = os.environ.get(env_name)
    if not secret:
        sys.exit(f"{env_name} is not set; refusing to call {provider}. This is not a score of zero.")
    # The catalog names models `kira/mimo-v2.6-flash` (builtin.rs:179) while the
    # provider knows them as `mimo-v2.6-flash` (provider_model_id, :181). OpenRouter
    # wants its own `author/model` path untouched.
    wire_model = model[len(key) + 1 :] if key != "openrouter" and model.startswith(key + "/") else model
    return endpoint, secret, wire_model


def chat(endpoint: str, secret: str, model: str, messages: list[dict], tools: list[dict]) -> dict:
    body = json.dumps(
        {
            "model": model,
            "messages": messages,
            "max_tokens": DEFAULT_MAX_TOKENS,
            **({"tools": tools, "tool_choice": "auto"} if tools else {}),
        }
    ).encode()
    request = urllib.request.Request(
        f"{endpoint}/chat/completions",
        data=body,
        headers={
            "Authorization": f"Bearer {secret}",
            "Content-Type": "application/json",
            "HTTP-Referer": "https://github.com/windagent/bench",
            "X-Title": "WindAgent benchmark",
        },
        method="POST",
    )
    for attempt in range(RETRIES_ON_429 + 1):
        try:
            with urllib.request.urlopen(request, timeout=REQUEST_TIMEOUT_S) as response:
                return json.loads(response.read().decode())
        except urllib.error.HTTPError as exc:
            detail = exc.read().decode(errors="replace")[:400]
            # A free tier throttles by returning 429. That is an upstream
            # condition, not a model that answered wrongly, so it is retried
            # rather than scored.
            if exc.code == 429 and attempt < RETRIES_ON_429:
                log(f"429 from provider, retry {attempt + 1}/{RETRIES_ON_429}")
                continue
            sys.exit(f"provider returned HTTP {exc.code}: {detail}")
        except urllib.error.URLError as exc:
            sys.exit(f"provider unreachable: {exc.reason}")
    sys.exit("provider exhausted retries")


def extract_verdict(content: str) -> dict:
    text = content.strip()
    if text.startswith("```"):
        text = re.sub(r"^```[a-zA-Z]*\n?", "", text)
        text = re.sub(r"\n?```$", "", text).strip()
    start, end = text.find("{"), text.rfind("}")
    if start == -1 or end <= start:
        raise ValueError("no JSON object in the completion")
    return json.loads(text[start : end + 1])


def main() -> int:
    payload = json.loads(sys.stdin.read())
    domain = payload["domain"]
    prompt = payload.get("prompt") or ""
    if not prompt.strip():
        log("task carries no prompt field and no usable question; not a score of zero.")
        return 2

    preflight_leakage(domain)
    endpoint, secret, wire_model = resolve(payload.get("provider", "kira"), payload["model"])
    log(f"{domain}: provider={payload.get('provider')} model={wire_model}")

    messages = [
        {"role": "system", "content": SYSTEM},
        {"role": "user", "content": prompt},
    ]
    tools = list(TOOLS)
    turns = 0
    content = ""

    while turns < MAX_TURNS:
        turns += 1
        reply = chat(endpoint, secret, wire_model, messages, tools)
        choice = (reply.get("choices") or [{}])[0]
        message = choice.get("message") or {}
        # A reasoning model streams its thinking in `reasoning` or
        # `reasoning_content`, separately from `content`. wind-adapters forwards
        # both (providers/openrouter_parse.rs:93-114). It is progress, not an
        # answer -- counting it as content would let an empty completion score.
        reasoning = message.get("reasoning") or message.get("reasoning_content") or ""
        if reasoning:
            log(f"turn {turns}: reasoning {len(reasoning)} chars")
        content = (message.get("content") or "").strip()
        calls = message.get("tool_calls") or []

        if not calls:
            break

        messages.append(
            {
                "role": "assistant",
                "content": content or None,
                "tool_calls": calls,
            }
        )
        for call in calls:
            fn = call.get("function") or {}
            name, raw = fn.get("name", ""), fn.get("arguments") or "{}"
            try:
                args = json.loads(raw)
            except json.JSONDecodeError:
                args = {}
            if name == "grep":
                output = run_grep(args.get("pattern", ""), args.get("path_hint", ""))
            elif name == "read_file":
                output = run_read_file(args.get("path", ""), args.get("start_line", 1))
            else:
                output = f"unknown tool {name!r}"
            log(f"turn {turns}: {name} -> {len(output)} chars")
            messages.append(
                {
                    "role": "tool",
                    "tool_call_id": call.get("id", ""),
                    "name": name,
                    "content": output or "(empty)",
                }
            )
        tools = list(TOOLS)

    if not content:
        # Empty completion after MAX_TURNS of tool use. Exit non-zero so the
        # harness books an ERROR instead of a silent FAIL.
        log("empty completion; the model produced no usable content. Not scoring this.")
        return 3

    try:
        verdict = extract_verdict(content)
    except (ValueError, json.JSONDecodeError) as exc:
        log(f"unparseable verdict ({exc}); completion was: {content[:300]!r}")
        return 4

    answer = verdict.get("answer")
    if not isinstance(answer, str) or not answer.strip():
        log(f"verdict carries no 'answer' string: {verdict!r}")
        return 5

    # The model does not decide whether it passed. It proposes; the fixture
    # decides. A self-assessed score measures confidence, which is not the
    # thing under test and which rises whenever the model is asked more
    # confidently.
    expected = ground_truth(domain)
    passed, reason = grade(answer, expected)
    log(f"{domain}: {'PASS' if passed else 'FAIL'} -- {reason}")
    log(f"         answer was {answer[:160]!r}")

    json.dump(
        {
            "passed": passed,
            "reason": reason,
            "answer": answer[:400],
            "evidence": str(verdict.get("evidence", ""))[:200],
            "turns": turns,
            # The runner's own declaration of the conditions it ran under. The
            # harness spawns this script as a subprocess and cannot read these
            # module constants, so without this the manifest records every one of
            # them as UNKNOWN and refuses to compare any two model runs. Declared
            # HERE, by the process that actually knows them, rather than inferred
            # by the harness -- an inferred value would be a guess about which
            # runner --agent-cmd names.
            "manifest": {
                "timeout": REQUEST_TIMEOUT_S,
                "retry_allowance": RETRIES_ON_429,
                "context_limit": DEFAULT_MAX_TOKENS,
                "effort_reasoning": None,
                "network_policy": "outbound HTTPS to the selected provider endpoint only",
                "filesystem_policy": (
                    f"read-only, enforced against FORBIDDEN_PREFIXES={FORBIDDEN_PREFIXES}"
                ),
                "tool_permissions": [t["function"]["name"] for t in TOOLS],
                "agent_sha_version": None,
            },
        },
        sys.stdout,
    )
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
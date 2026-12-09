"""Minimal direct harness: an OpenAI-compatible tool loop with no agent product around it.

Tools: read_file, list_dir, search, edit_file, write_file, run_command. The model gets the
same task prompt as the WindAgent harness. The loop ends when the model answers without a
tool call, after --max-steps model calls, or after --timeout seconds.

Usage: python -I direct_agent.py <repo_dir> <prompt_file> <provider/model> <out_dir>
Keys come from Windows Credential Manager (WindAgentV2.Dev/<provider>) and are never printed.
"""
from __future__ import annotations

import argparse
import ctypes
import ctypes.wintypes as w
import json
import os
import re
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path

BASES = {"nvidia": "https://integrate.api.nvidia.com/v1", "openrouter": "https://openrouter.ai/api/v1",
         # OpenCode Go through the loopback proxy (ocgo_proxy.py adds key, user agent, session id).
         "ocgo": os.environ.get("SWE_OCGO_BASE", "http://127.0.0.1:8765/v1"),
         "meta": "https://api.meta.ai/v1"}

SYSTEM = """You are a coding agent working in a local git repository on Windows.
Use the tools to inspect the code, make the change, and verify it. Paths are relative to the
repository root. Shell commands run with cmd.exe in the repository root. When the task is
complete, reply with a short summary and no tool call."""


def fn(name, desc, props, req):
    return {"type": "function", "function": {"name": name, "description": desc,
            "parameters": {"type": "object", "properties": props, "required": req}}}


S = {"type": "string"}
I = {"type": "integer"}
TOOLS = [
    fn("read_file", "Read a text file with line numbers (optionally a 1-based line range).",
       {"path": S, "start": I, "end": I}, ["path"]),
    fn("list_dir", "List files under a directory (recursive up to depth 2).", {"path": S}, ["path"]),
    fn("search", "Regex search over tracked files (git grep -n -E). Optional path glob.",
       {"pattern": S, "glob": S}, ["pattern"]),
    fn("edit_file", "Replace old_string with new_string in a file; old_string must occur exactly once.",
       {"path": S, "old_string": S, "new_string": S}, ["path", "old_string", "new_string"]),
    fn("write_file", "Create or overwrite a file with the given content.", {"path": S, "content": S},
       ["path", "content"]),
    fn("run_command", "Run a shell command (cmd.exe) in the repository root; returns exit code and the last 200 lines of output. Timeout 600 s.",
       {"command": S}, ["command"]),
]


class CRED(ctypes.Structure):
    _fields_ = [("Flags", w.DWORD), ("Type", w.DWORD), ("TargetName", w.LPWSTR), ("Comment", w.LPWSTR),
                ("LastWritten", w.FILETIME), ("CredentialBlobSize", w.DWORD),
                ("CredentialBlob", ctypes.POINTER(ctypes.c_ubyte)), ("Persist", w.DWORD),
                ("AttributeCount", w.DWORD), ("Attributes", ctypes.c_void_p), ("TargetAlias", w.LPWSTR),
                ("UserName", w.LPWSTR)]


def key_for(provider: str) -> str:
    if provider == "ocgo":
        return "proxy"  # the proxy adds the real key
    p = ctypes.POINTER(CRED)()
    if not ctypes.windll.advapi32.CredReadW(f"WindAgentV2.Dev/{provider}", 1, 0, ctypes.byref(p)):
        raise SystemExit(f"no credential for {provider}")
    blob = bytes(p.contents.CredentialBlob[: p.contents.CredentialBlobSize])
    ctypes.windll.advapi32.CredFree(p)
    return (blob.decode("utf-16-le") if b"\x00" in blob else blob.decode()).strip()


def inside(repo: Path, rel: str) -> Path:
    p = (repo / rel).resolve()
    if repo not in p.parents and p != repo:
        raise ValueError("path escapes the repository")
    return p


def t_read(repo, a):
    p = inside(repo, a["path"])
    lines = p.read_text(encoding="utf-8", errors="replace").splitlines()
    s, e = max(1, int(a.get("start") or 1)), min(len(lines), int(a.get("end") or len(lines)))
    out = "\n".join(f"{i}\t{lines[i - 1]}" for i in range(s, e + 1))
    return out[:40000] + ("\n[truncated]" if len(out) > 40000 else "")


def t_list(repo, a):
    base = inside(repo, a.get("path") or ".")
    items = []
    for p in sorted(base.rglob("*")):
        rel = p.relative_to(base)
        if len(rel.parts) <= 2 and ".git" not in rel.parts and "__pycache__" not in rel.parts:
            items.append(str(rel).replace("\\", "/") + ("/" if p.is_dir() else ""))
    return "\n".join(items[:500])


def t_search(repo, a):
    cmd = ["git", "grep", "-n", "-E", a["pattern"], "--", a.get("glob") or "."]
    r = subprocess.run(cmd, cwd=repo, capture_output=True, text=True, encoding="utf-8", errors="replace")
    return (r.stdout or "no matches")[:12000]


def t_edit(repo, a):
    p = inside(repo, a["path"])
    text = p.read_text(encoding="utf-8")
    n = text.count(a["old_string"])
    if n != 1:
        return f"ERROR: old_string occurs {n} times"
    p.write_text(text.replace(a["old_string"], a["new_string"]), encoding="utf-8", newline="")
    return "ok"


def t_write(repo, a):
    p = inside(repo, a["path"])
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(a["content"], encoding="utf-8", newline="")
    return "ok"


def t_run(repo, a):
    try:
        r = subprocess.run(a["command"], cwd=repo, shell=True, capture_output=True, text=True,
                           encoding="utf-8", errors="replace", timeout=600, env=OFFLINE_ENV)
    except subprocess.TimeoutExpired:
        return "ERROR: timed out after 600 s"
    out = (r.stdout + r.stderr).splitlines()
    return f"exit {r.returncode}\n" + "\n".join(out[-200:])[-20000:]


import os
# No internet for commands: every proxy-aware client (curl, git, pip, Python) hits a dead port.
OFFLINE_ENV = {**os.environ, "HTTP_PROXY": "http://127.0.0.1:9", "HTTPS_PROXY": "http://127.0.0.1:9",
               "ALL_PROXY": "http://127.0.0.1:9", "NO_PROXY": "", "PIP_NO_INDEX": "1",
               "GIT_TERMINAL_PROMPT": "0"}

HANDLERS = {"read_file": t_read, "list_dir": t_list, "search": t_search, "edit_file": t_edit,
            "write_file": t_write, "run_command": t_run}


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("repo", type=Path)
    ap.add_argument("prompt", type=Path)
    ap.add_argument("model")
    ap.add_argument("out", type=Path)
    ap.add_argument("--max-steps", type=int, default=200)
    ap.add_argument("--timeout", type=int, default=1800)
    a = ap.parse_args()
    repo = a.repo.resolve()
    provider, model = a.model.split("/", 1)
    key = key_for(provider)
    messages = [{"role": "system", "content": SYSTEM},
                {"role": "user", "content": a.prompt.read_text(encoding="utf-8")}]
    log, calls, tokens_in, tokens_out, end = [], 0, 0, 0, "max_steps"
    nudges = 0
    t0 = time.time()
    while calls < a.max_steps:
        if time.time() - t0 > a.timeout:
            end = "timeout"
            break
        body = json.dumps({"model": model, "messages": messages, "tools": TOOLS, "max_tokens": 32768,
                           "temperature": 0.2}).encode()
        req = urllib.request.Request(f"{BASES[provider]}/chat/completions", data=body,
                                     headers={"Authorization": "Bearer " + key, "Content-Type": "application/json"})
        data = None
        for attempt in range(5):
            try:
                with urllib.request.urlopen(req, timeout=600) as r:
                    data = json.load(r)
                if "choices" in data:
                    break
                err = data.get("error")
                log.append({"provider_error": str(err)[:300]})
            except urllib.error.HTTPError as e:
                log.append({"http": e.code, "body": e.read()[:300].decode(errors="replace")})
                if e.code not in (408, 429, 500, 502, 503, 504):
                    break
            except Exception as e:  # network hiccup
                log.append({"exception": str(e)[:300]})
            time.sleep(15 * (attempt + 1))
        calls += 1
        if not data or "choices" not in data:
            end = "provider_error"
            break
        u = data.get("usage") or {}
        tokens_in += u.get("prompt_tokens") or 0
        tokens_out += u.get("completion_tokens") or 0
        choice = data["choices"][0]
        msg = choice["message"]
        tcs = msg.get("tool_calls") or []
        if not tcs and not (msg.get("content") or "").strip() and nudges < 3:
            # Empty turn (no text, no tool call): nudge instead of treating it as the answer.
            nudges += 1
            log.append({"empty_response": choice.get("finish_reason"), "nudge": nudges})
            messages.append({"role": "user", "content": "Continue working on the task with the tools. "
                             "If the change is complete, reply with a short summary."})
            continue
        entry = {"role": "assistant", "content": msg.get("content") or ""}
        if tcs:
            entry["tool_calls"] = tcs
        messages.append(entry)
        if not tcs:
            end = "answered"
            log.append({"final": (msg.get("content") or "")[:2000]})
            break
        for tc in tcs:
            name = tc["function"]["name"]
            try:
                args = json.loads(tc["function"].get("arguments") or "{}")
            except json.JSONDecodeError as exc:
                # Truncated/malformed arguments: keep history valid for the provider.
                tc["function"]["arguments"] = "{}"
                out = f"ERROR: tool arguments were not valid JSON ({exc}); call the tool again."
                messages.append({"role": "tool", "tool_call_id": tc["id"], "content": out})
                log.append({"step": calls, "tool": name, "bad_args": str(exc)})
                continue
            try:
                out = HANDLERS[name](repo, args) if name in HANDLERS else f"ERROR: unknown tool {name}"
            except Exception as exc:
                args, out = {}, f"ERROR: {exc}"
            messages.append({"role": "tool", "tool_call_id": tc["id"], "content": out})
            log.append({"step": calls, "tool": name, "args": json.dumps(args)[:300], "out": out[:300]})
    a.out.mkdir(parents=True, exist_ok=True)
    result = {"end": end, "model_calls": calls, "nudges": nudges, "max_steps": a.max_steps, "tokens_in": tokens_in, "tokens_out": tokens_out,
              "elapsed_secs": round(time.time() - t0, 1)}
    (a.out / "direct.json").write_text(json.dumps({**result, "log": log}, indent=1), encoding="utf-8")
    print(json.dumps(result))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

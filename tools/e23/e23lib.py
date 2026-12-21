"""Shared helpers for PH23 E23/E14/E15/E18 drivers.

- `HostRpc`: framed JSON-RPC client over the runtime-host stdio transport.
- profile writers for the deterministic loopback mock provider.
- redacted `rpc.jsonl` evidence logging and small polling helpers.
"""
from __future__ import annotations

import json
import os
import queue
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any, Callable

sys.path.insert(0, str(Path(__file__).resolve().parent))
from redact import redact_value  # noqa: E402

MOCK_PROVIDER_ID = "e23-mock"
MOCK_MODEL_ID = "e23-mock"

# Exact OpenRouter id from crates/gateway/src/models.json (Flint V1.1 free).
OPENROUTER_FLINT_MODEL = "openrouter/recursive/flint-v1.1:free"
# The repository catalog/gateway has no `opencode/...` model id for Flint;
# owners must pass the exact id OpenCode reports (example only, not a default).
OPENCODE_FLINT_EXAMPLE = "opencode/flint-v1.1-free"
DEFAULT_E23_COORDINATOR_MODEL = OPENROUTER_FLINT_MODEL
DEFAULT_E23_INTERNAL_MODEL = OPENROUTER_FLINT_MODEL

CAPABILITIES = [
    "workspace",
    "fs",
    "session",
    "permission",
    "changeset",
    "models",
    "credentials",
    "usage",
    "settings",
    "agents",
    "blob",
    "memory",
    "hooks",
    "schedules",
    "runs",
    "orch",
    "vm",
]


def default_evidence_dir() -> Path:
    return Path(
        os.environ.get(
            "E23_EVIDENCE_DIR",
            r"D:\data\agent-research\orca\out\ph23-evidence",
        )
    )


def repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


def find_host_bin(explicit: str | os.PathLike[str] | None = None) -> Path:
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit))
    env = os.environ.get("WINDAGENT_HOST_BIN")
    if env:
        candidates.append(Path(env))
    root = repo_root()
    candidates.extend(
        [
            root / "target" / "debug" / "windagent-runtime-host.exe",
            root / "target" / "debug" / "windagent-runtime-host",
            root / "target" / "x86_64-pc-windows-msvc" / "release" / "windagent-runtime-host.exe",
        ]
    )
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    raise FileNotFoundError(
        "runtime-host binary not found; build it (cargo build -p windagent-runtime-host) "
        "or pass --host-bin / set WINDAGENT_HOST_BIN"
    )


def error_code(error: Any) -> str | None:
    """Extracts a protocol error code string from an RPC error object."""
    if not isinstance(error, dict):
        return None
    data = error.get("data")
    if isinstance(data, dict):
        code = data.get("code")
        if isinstance(code, str):
            return code
    if isinstance(data, str):
        return data
    message = str(error.get("message") or "")
    if ":" in message:
        head = message.split(":", 1)[0].strip()
        if head and head.replace("_", "").isalnum():
            return head
    return None


def error_text(error: Any) -> str:
    if isinstance(error, dict):
        return str(error.get("message") or error)
    return str(error)


class HostRpc:
    """One runtime-host child process with framed JSON-RPC over stdio."""

    def __init__(
        self,
        host_bin: str | os.PathLike[str],
        profile_root: str | os.PathLike[str],
        out_dir: str | os.PathLike[str] | None = None,
        env: dict[str, str] | None = None,
        log_name: str = "rpc.jsonl",
    ) -> None:
        self.host_bin = Path(host_bin)
        self.profile_root = Path(profile_root)
        self.out_dir = Path(out_dir) if out_dir else None
        self.step = ""
        self.notifications: list[dict[str, Any]] = []
        self._queue: "queue.Queue[dict[str, Any] | None]" = queue.Queue()
        self._log_lock = threading.Lock()
        self._log_path: Path | None = None
        self._stderr_file = None
        child_env = {
            **os.environ,
            "WINDAGENT_TEST_DISABLE_GPU_PROBE": "1",
            "WINDAGENT_TEST_OLLAMA_BASE": "http://127.0.0.1:1",
        }
        if env:
            child_env.update(env)
        if self.out_dir is not None:
            self.out_dir.mkdir(parents=True, exist_ok=True)
            self._log_path = self.out_dir / log_name
            stderr_path = self.out_dir / "host-stderr.log"
            self._stderr_file = stderr_path.open("w", encoding="utf-8")
        self.proc = subprocess.Popen(
            [
                str(self.host_bin),
                "--profile",
                "dev",
                "--profile-root",
                str(self.profile_root),
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self._stderr_file if self._stderr_file is not None else subprocess.DEVNULL,
            env=child_env,
            cwd=str(repo_root()),
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        self._next_id = 1
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()

    def _read_loop(self) -> None:
        stream = self.proc.stdout
        if stream is None:
            self._queue.put(None)
            return
        try:
            while True:
                header = stream.read(4)
                if not header or len(header) < 4:
                    break
                (size,) = struct.unpack("<I", header)
                if size == 0 or size > 64 * 1024 * 1024:
                    break
                body = stream.read(size)
                if body is None or len(body) < size:
                    break
                try:
                    message = json.loads(body.decode("utf-8"))
                except (UnicodeDecodeError, json.JSONDecodeError):
                    continue
                self._queue.put(message)
        finally:
            self._queue.put(None)

    def _log(self, record: dict[str, Any]) -> None:
        if self._log_path is None:
            return
        with self._log_lock:
            with self._log_path.open("a", encoding="utf-8") as handle:
                handle.write(json.dumps(redact_value(record), ensure_ascii=False) + "\n")

    def _send(self, payload: dict[str, Any]) -> None:
        if self.proc.stdin is None:
            raise RuntimeError("host stdin is closed")
        raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        self.proc.stdin.write(struct.pack("<I", len(raw)))
        self.proc.stdin.write(raw)
        self.proc.stdin.flush()

    def request(self, method: str, params: Any = None, timeout: float = 60.0) -> tuple[Any, Any]:
        """Returns (result, error); exactly one is non-None."""
        request_id = self._next_id
        self._next_id += 1
        payload = {
            "jsonrpc": "2.0",
            "id": request_id,
            "method": method,
            "params": {} if params is None else params,
        }
        started = time.time()
        self._send(payload)
        deadline = started + timeout
        while True:
            remaining = deadline - time.time()
            if remaining <= 0:
                error = {"code": -32000, "message": f"timeout waiting for {method} ({timeout}s)"}
                self._log(
                    {
                        "ts": started,
                        "step": self.step,
                        "method": method,
                        "params": params,
                        "ok": False,
                        "error": error,
                        "duration_ms": round((time.time() - started) * 1000),
                    }
                )
                return None, error
            try:
                message = self._queue.get(timeout=remaining)
            except queue.Empty:
                continue
            if message is None:
                error = {"code": -32000, "message": f"host exited while waiting for {method}"}
                self._log(
                    {
                        "ts": started,
                        "step": self.step,
                        "method": method,
                        "params": params,
                        "ok": False,
                        "error": error,
                        "duration_ms": round((time.time() - started) * 1000),
                    }
                )
                return None, error
            if message.get("id") == request_id:
                result = message.get("result")
                error = message.get("error")
                self._log(
                    {
                        "ts": started,
                        "step": self.step,
                        "method": method,
                        "params": params,
                        "ok": error is None,
                        "result": result,
                        "error": error,
                        "duration_ms": round((time.time() - started) * 1000),
                    }
                )
                return result, error
            self.notifications.append(message)

    def call(self, method: str, params: Any = None, timeout: float = 60.0) -> Any:
        result, error = self.request(method, params, timeout=timeout)
        if error is not None:
            raise RpcError(method, error)
        return result

    def try_call(self, method: str, params: Any = None, timeout: float = 60.0) -> tuple[Any, Any]:
        return self.request(method, params, timeout=timeout)

    def close(self) -> None:
        try:
            self.request("shutdown", {}, timeout=5.0)
        except Exception:  # noqa: BLE001
            pass
        try:
            self.proc.wait(timeout=5)
        except Exception:  # noqa: BLE001
            try:
                self.proc.terminate()
                self.proc.wait(timeout=3)
            except Exception:  # noqa: BLE001
                try:
                    self.proc.kill()
                except Exception:  # noqa: BLE001
                    pass
        try:
            if self.proc.stdin is not None:
                self.proc.stdin.close()
        except Exception:  # noqa: BLE001
            pass
        try:
            self._reader.join(timeout=2)
        except Exception:  # noqa: BLE001
            pass
        try:
            if self.proc.stdout is not None:
                self.proc.stdout.close()
        except Exception:  # noqa: BLE001
            pass
        if self._stderr_file is not None:
            try:
                self._stderr_file.close()
            except Exception:  # noqa: BLE001
                pass

    def __enter__(self) -> "HostRpc":
        return self

    def __exit__(self, *_exc: Any) -> None:
        self.close()


class RpcError(RuntimeError):
    def __init__(self, method: str, error: Any) -> None:
        self.method = method
        self.error = error
        super().__init__(f"{method} failed: {error_text(error)}")


def initialize(host: HostRpc) -> Any:
    return host.call(
        "initialize",
        {
            "protocol_versions": [3],
            "client_info": {"name": "e23-driver", "version": "1.0"},
            "requested_capabilities": CAPABILITIES,
        },
    )


def write_mock_profile(
    profile_root: str | os.PathLike[str],
    provider_url: str,
    model_id: str = MOCK_MODEL_ID,
) -> dict[str, Any]:
    """Writes catalog + settings for a profile backed by the mock provider."""
    root = Path(profile_root)
    for directory in ("config", "catalog", "logs", "data"):
        (root / directory).mkdir(parents=True, exist_ok=True)
    provider = {
        "id": MOCK_PROVIDER_ID,
        "name": "E23 Mock Provider",
        "protocol": "openai_chat",
        "base_url": provider_url,
        "auth": "none",
        "include_usage": False,
    }
    model = {
        "provider_id": MOCK_PROVIDER_ID,
        "model_id": model_id,
        "display_name": "E23 Mock",
        "context_window": 128000,
        "max_output_tokens": 8192,
        "supports_tools": True,
        "supports_reasoning": False,
    }
    catalog = {"providers": [provider], "models": [model]}
    (root / "catalog" / "models.user.json").write_text(
        json.dumps(catalog, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    model_ref = {"provider_id": MOCK_PROVIDER_ID, "model_id": model_id}
    settings = {
        "default_model": model_ref,
        "default_execution": "host",
        "host_permission_mode": "ask",
        "max_steps": 80,
        "command_timeout_s": 120,
        "external_agents": [],
        "acp_agents": [],
        "enabled_paid_models": [model_ref],
        "memory": {"enabled": False},
        "look_around": {"enabled": False},
        "orchestration": {"enabled": True, "min_free_disk_gb": 0},
        "background": {"enabled": True},
    }
    (root / "config" / "settings.json").write_text(
        json.dumps(settings, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    return model_ref


def write_real_profile_settings(
    profile_root: str | os.PathLike[str],
    coordinator_model: dict[str, str],
    internal_model: dict[str, str],
) -> None:
    """Updates an existing profile's settings for a real-model E23 run.

    Keeps existing catalog/credentials untouched (owner logs in OpenCode and
    prepares model keys); disables Look around and memory upkeep for the run,
    enables orchestration with the disk gate off.
    """
    root = Path(profile_root)
    settings_path = root / "config" / "settings.json"
    settings: dict[str, Any] = {}
    if settings_path.exists():
        try:
            settings = json.loads(settings_path.read_text(encoding="utf-8"))
        except json.JSONDecodeError:
            settings = {}
    settings["default_model"] = coordinator_model
    settings["default_execution"] = "host"
    settings["host_permission_mode"] = "ask"
    settings.setdefault("external_agents", [])
    settings.setdefault("acp_agents", [])
    enabled = list(settings.get("enabled_paid_models") or [])
    for model in (coordinator_model, internal_model):
        if model not in enabled:
            enabled.append(model)
    settings["enabled_paid_models"] = enabled
    settings["look_around"] = {"enabled": False}
    memory = dict(settings.get("memory") or {})
    memory["enabled"] = True
    memory["upkeep"] = {"enabled": False}
    settings["memory"] = memory
    orchestration = dict(settings.get("orchestration") or {})
    orchestration.update({"enabled": True, "min_free_disk_gb": 0})
    settings["orchestration"] = orchestration
    (root / "config").mkdir(parents=True, exist_ok=True)
    settings_path.write_text(json.dumps(settings, ensure_ascii=False, indent=2), encoding="utf-8")


def git_revision(path: str | os.PathLike[str]) -> str | None:
    try:
        result = subprocess.run(
            ["git", "-C", str(path), "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=10,
        )
    except Exception:  # noqa: BLE001
        return None
    if result.returncode != 0:
        return None
    return result.stdout.strip() or None


def wait_until(
    predicate: Callable[[], Any],
    timeout: float,
    interval: float = 0.15,
    description: str = "condition",
) -> Any:
    deadline = time.time() + timeout
    last_error: Exception | None = None
    while True:
        try:
            value = predicate()
            if value:
                return value
        except Exception as error:  # noqa: BLE001
            last_error = error
        if time.time() >= deadline:
            suffix = f" (last error: {last_error})" if last_error else ""
            raise TimeoutError(f"timed out after {timeout}s waiting for {description}{suffix}")
        time.sleep(interval)


def write_json(path: str | os.PathLike[str], payload: Any) -> None:
    target = Path(path)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(
        json.dumps(redact_value(payload), ensure_ascii=False, indent=2),
        encoding="utf-8",
    )


def read_json(path: str | os.PathLike[str]) -> Any:
    return json.loads(Path(path).read_text(encoding="utf-8"))

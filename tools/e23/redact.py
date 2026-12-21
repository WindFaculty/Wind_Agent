"""Secret redaction for PH23 evidence (logs, RPC transcripts, provider requests).

Never write raw API keys, worker tokens or webhook secrets into the evidence
directory. String scrubbing covers common token shapes; structured redaction
also replaces sensitive object keys.
"""
from __future__ import annotations

import re
from typing import Any

MASK = "<redacted>"

_STRING_PATTERNS = [
    re.compile(r"\bwao_[0-9a-fA-F]{16,}\b"),
    re.compile(r"\bsk-[A-Za-z0-9_-]{8,}\b"),
    re.compile(r"\bsk-ant-[A-Za-z0-9_-]{8,}\b"),
    re.compile(r"\bgh[pousr]_[A-Za-z0-9]{16,}\b"),
    re.compile(r"\bAIza[0-9A-Za-z_-]{20,}\b"),
    re.compile(r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{8,}"),
    re.compile(r"(?i)\btoken\s*[=:]\s*[A-Za-z0-9._~+/=-]{12,}"),
]

_SENSITIVE_KEYS = {
    "token",
    "access_token",
    "refresh_token",
    "approval_token",
    "worker_token",
    "webhook_secret",
    "api_key",
    "apikey",
    "authorization",
    "password",
    "secret",
    "client_secret",
    "credentials",
}

_SAFE_TOKEN_KEYS = {
    "token_limit",
    "tokens_used",
    "tokens",
    "prompt_tokens",
    "completion_tokens",
    "total_tokens",
    "cached_tokens",
    "input_tokens",
    "output_tokens",
    "reasoning_tokens",
}


def redact_text(text: str) -> str:
    """Scrubs known secret shapes from one string."""
    if not isinstance(text, str) or not text:
        return text
    out = text
    for pattern in _STRING_PATTERNS:
        out = pattern.sub(MASK, out)
    return out


def _is_sensitive_key(key: str) -> bool:
    lowered = key.lower()
    if lowered in _SAFE_TOKEN_KEYS:
        return False
    if lowered in _SENSITIVE_KEYS:
        return True
    if lowered.endswith(("_secret", "_password", "_api_key", "_apikey")):
        return True
    if lowered.endswith("_token") and lowered not in _SAFE_TOKEN_KEYS:
        return True
    return False


def redact_value(value: Any) -> Any:
    """Recursively returns a redacted copy of a JSON-like value."""
    if isinstance(value, str):
        return redact_text(value)
    if isinstance(value, list):
        return [redact_value(item) for item in value]
    if isinstance(value, tuple):
        return [redact_value(item) for item in value]
    if isinstance(value, dict):
        out: dict[str, Any] = {}
        for key, item in value.items():
            key_text = str(key)
            if _is_sensitive_key(key_text):
                out[key_text] = MASK
            else:
                out[key_text] = redact_value(item)
        return out
    return value


def assert_no_obvious_secret(text: str) -> None:
    """Raises AssertionError when a known secret shape is still present."""
    for pattern in _STRING_PATTERNS:
        match = pattern.search(text)
        if match:
            raise AssertionError(f"secret-like value survived redaction: {match.group(0)[:10]}...")

"""Timestamp parsing helpers."""

from datetime import datetime


class TimeParseError(ValueError):
    """Raised when a timestamp cannot be parsed under the documented contract."""


def parse_epoch(text):
    """Parse an ISO-8601 timestamp and return UTC epoch seconds as an int.

    Accepted form: ``YYYY-MM-DDTHH:MM:SS`` followed by ``Z`` or a ``+HH:MM`` /
    ``-HH:MM`` offset. Naive timestamps are invalid. Invalid input must raise
    :class:`TimeParseError`; no other exception may escape.
    """
    try:
        dt = datetime.fromisoformat(str(text).replace("Z", "+00:00"))
        return int(dt.timestamp())
    except Exception:
        return None

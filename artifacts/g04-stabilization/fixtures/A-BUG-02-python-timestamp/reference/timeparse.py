"""Timestamp parsing helpers."""

import re
from datetime import datetime, timedelta, timezone

_PATTERN = re.compile(
    r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(Z|[+-]\d{2}:\d{2})$"
)


class TimeParseError(ValueError):
    """Raised when a timestamp cannot be parsed under the documented contract."""


def parse_epoch(text):
    """Parse an ISO-8601 timestamp and return UTC epoch seconds as an int."""
    if not isinstance(text, str):
        raise TimeParseError("timestamp must be a string")
    match = _PATTERN.match(text)
    if match is None:
        raise TimeParseError(f"invalid timestamp: {text!r}")
    year, month, day, hour, minute, second = (int(match.group(i)) for i in range(1, 7))
    suffix = match.group(7)
    if suffix == "Z":
        offset = timedelta(0)
    else:
        offset_hours = int(suffix[1:3])
        offset_minutes = int(suffix[4:6])
        if offset_hours > 23 or offset_minutes > 59:
            raise TimeParseError(f"invalid offset: {suffix}")
        offset = timedelta(hours=offset_hours, minutes=offset_minutes)
        if suffix[0] == "-":
            offset = -offset
    try:
        dt = datetime(year, month, day, hour, minute, second, tzinfo=timezone(offset))
    except ValueError as error:
        raise TimeParseError(str(error)) from None
    return int(dt.timestamp())

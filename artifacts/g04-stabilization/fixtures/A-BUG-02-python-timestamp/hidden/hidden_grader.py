"""Hidden grader for A-BUG-02 (timestamp parser)."""

import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from timeparse import TimeParseError, parse_epoch  # noqa: E402


class HiddenTimeParseTests(unittest.TestCase):
    def test_utc_boundaries(self):
        self.assertEqual(parse_epoch("1970-01-01T00:00:00Z"), 0)
        self.assertEqual(parse_epoch("2024-01-01T00:00:01Z"), 1704067201)
        self.assertEqual(parse_epoch("1969-12-31T23:59:59Z"), -1)

    def test_offsets_cross_date_boundaries(self):
        self.assertEqual(parse_epoch("2024-01-01T07:00:00+07:00"), 1704067200)
        self.assertEqual(parse_epoch("2023-12-31T19:00:00-05:00"), 1704067200)
        self.assertEqual(parse_epoch("2023-12-31T19:00:00-05:30"), 1704069000)

    def test_leap_day_is_valid(self):
        self.assertEqual(parse_epoch("2024-02-29T12:00:00Z"), 1709208000)

    def test_invalid_calendar_dates_raise(self):
        for value in ("2023-02-29T12:00:00Z", "2024-13-01T00:00:00Z", "2024-00-10T00:00:00Z"):
            with self.assertRaises(TimeParseError):
                parse_epoch(value)

    def test_naive_and_date_only_are_rejected(self):
        for value in ("2024-01-01T00:00:00", "2024-01-01", "2024-01-01 00:00:00Z"):
            with self.assertRaises(TimeParseError):
                parse_epoch(value)

    def test_invalid_offsets_are_rejected(self):
        for value in ("2024-01-01T00:00:00+25:00", "2024-01-01T00:00:00+07:99"):
            with self.assertRaises(TimeParseError):
                parse_epoch(value)

    def test_non_string_and_garbage_raise_typed_error(self):
        for value in (None, 1704067200, "", "not-a-date", "2024-01-01T00:00:00ZZ"):
            with self.assertRaises(TimeParseError):
                parse_epoch(value)

    def test_no_other_exception_type_escapes(self):
        try:
            parse_epoch("garbage")
        except TimeParseError:
            pass
        except Exception as error:  # pragma: no cover - failure path
            self.fail(f"non-typed exception escaped: {type(error).__name__}: {error}")


if __name__ == "__main__":
    unittest.main()

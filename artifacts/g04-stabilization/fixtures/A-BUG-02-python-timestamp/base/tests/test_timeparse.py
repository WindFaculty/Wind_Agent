import unittest

from timeparse import TimeParseError, parse_epoch


class VisibleTimeParseTests(unittest.TestCase):
    def test_utc_z_suffix(self):
        self.assertEqual(parse_epoch("2024-01-01T00:00:00Z"), 1704067200)

    def test_offset_is_normalized_to_utc(self):
        self.assertEqual(parse_epoch("2024-01-01T07:00:00+07:00"), 1704067200)
        self.assertEqual(parse_epoch("2023-12-31T19:00:00-05:00"), 1704067200)

    def test_epoch_zero(self):
        self.assertEqual(parse_epoch("1970-01-01T00:00:00Z"), 0)

    def test_naive_timestamp_is_rejected(self):
        with self.assertRaises(TimeParseError):
            parse_epoch("2024-01-01T00:00:00")

    def test_garbage_input_raises_typed_error(self):
        with self.assertRaises(TimeParseError):
            parse_epoch("not-a-date")

    def test_date_only_is_rejected(self):
        with self.assertRaises(TimeParseError):
            parse_epoch("2024-01-01")


if __name__ == "__main__":
    unittest.main()

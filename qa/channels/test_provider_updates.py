import copy
import hashlib
import unittest

from measure_provider_updates import expected_versions, validate_cursor
from webhook_provider_lifecycle import CHANNEL_SERVICE, validate_instances


class ListCheck(unittest.IsolatedAsyncioTestCase):
    async def test_list_duplicate(self):
        from unittest.mock import AsyncMock

        from webhook_provider_lifecycle import channel_ids

        rpc = AsyncMock()
        rpc.result.return_value = {"channels": [{"id": "one"}, {"id": "one"}]}
        with self.assertRaises(ValueError):
            await channel_ids(rpc)


class Updates(unittest.TestCase):
    def test_disjoint_intervals(self):
        from measure_provider_updates import interval

        self.assertNotEqual(interval("single", 100), interval("all", 0))

    def test_cursor(self):
        validate_cursor(0)
        for value in (None, -1, True, "0"):
            with self.subTest(value=value), self.assertRaises(ValueError):
                validate_cursor(value)

    def test_revision_jump(self):
        expected_versions([10, 10], [12, 10], "single", 0)
        expected_versions([10, 9], [12, 12], "all", 0)
        expected_versions([10, 9], [10, 9], "route", 0)
        for mode, new in [
            ("single", [10, 12]),
            ("all", [12, 11]),
            ("all", [10, 10]),
            ("noop", [10, 11]),
            ("route", [11, 10]),
            ("single", [10, 10]),
            ("all", [11]),
        ]:
            with self.subTest(mode=mode, new=new), self.assertRaises(ValueError):
                expected_versions([10, 10], new, mode, 0)

    def test_channel_set(self):
        fingerprint = hashlib.sha256(f"{CHANNEL_SERVICE}\0webhook".encode()).hexdigest()
        row = {
            "descriptor": {
                "id": f"{CHANNEL_SERVICE}/{fingerprint}",
                "provider_status": {"channel_id": "webhook"},
                "kind": "Resource",
                "revision": 1,
            },
            "schema": {"contract": "ChannelInstance"},
        }
        validate_instances([row], {"webhook"})
        for rows in ([], [row, row]):
            with self.assertRaises(ValueError):
                validate_instances(rows, {"webhook"})
        for group, k, v in [
            ("descriptor", "id", "webhook"),
            ("descriptor", "kind", "Service"),
            ("descriptor", "revision", 0),
            ("descriptor", "revision", True),
            ("descriptor", "revision", 1.5),
            ("schema", "contract", "Other"),
        ]:
            bad = copy.deepcopy(row)
            bad[group][k] = v
            with self.subTest(key=k), self.assertRaises(ValueError):
                validate_instances([bad], {"webhook"})


if __name__ == "__main__":
    unittest.main()

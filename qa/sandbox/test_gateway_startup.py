"""Check Gateway cold discovery against controlled process snapshots."""

import unittest
from unittest.mock import call, patch

import gateway_startup


CORE = {10: (1, "aleph-server.exe", 100, "started")}
PROVIDER = (10, "Aleph-Sandbox-Provider.EXE", 20, "started")


class ColdDiscoveryTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.status = {"state": "Cold", "active_revision": None}
        self.discover = self.enterContext(patch.object(gateway_startup, "discover", return_value=self.status))
        self.table = self.enterContext(patch.object(gateway_startup, "process_table"))
        self.processes = self.enterContext(patch.object(gateway_startup, "processes", return_value={}))
        self.platform = self.enterContext(patch.object(gateway_startup, "os"))
        self.platform.name = "nt"

    async def test_each_discovery_checks_a_fresh_snapshot_for_its_own_provider(self):
        first = {**CORE, 11: (10, "other.exe", 20, "started"),
                 12: (99, "aleph-sandbox-provider.exe", 20, "started")}
        snapshots = iter([first, {**first, 13: PROVIDER}])

        discoveries_at_sample = []

        def sample():
            discoveries_at_sample.append(self.discover.await_count)
            return next(snapshots)

        self.table.side_effect = sample
        self.assertEqual(await gateway_startup.assert_cold(None, 10, "Cold"), self.status)
        with self.assertRaises(AssertionError):
            await gateway_startup.assert_cold(None, 10, "Cold")
        self.assertEqual(discoveries_at_sample, [1, 2])
        self.assertEqual(self.table.call_args_list, [call(), call()])
        self.processes.assert_not_called()

    async def test_missing_core_fails_even_without_a_matching_provider(self):
        for table in ({}, {12: (99, "other.exe", 20, "started")}):
            with self.subTest(table=table), self.assertRaises(AssertionError):
                self.table.return_value = table
                await gateway_startup.assert_cold(None, 10, "Cold")

    async def test_sampling_failure_propagates_without_retry(self):
        self.table.side_effect = TimeoutError("sampling failed")
        with self.assertRaisesRegex(TimeoutError, "sampling failed"):
            await gateway_startup.assert_cold(None, 10, "Cold")
        self.table.assert_called_once_with()

    async def test_other_platforms_keep_provider_details_check(self):
        self.platform.name = "posix"
        self.processes.return_value = {13: {"parent": 10}}
        with self.assertRaises(AssertionError):
            await gateway_startup.assert_cold(None, 10, "Cold")
        self.table.assert_not_called()

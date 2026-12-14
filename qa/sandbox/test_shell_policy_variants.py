import os
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

from shell_policy_variants import SCENARIOS, VARIANTS, exercise


class ShellPolicyVariantsTests(unittest.TestCase):
    def test_variants_record_observed_effects(self):
        results = {variant: {scenario: exercise(variant, scenario) for scenario in SCENARIOS}
                   for variant in VARIANTS}
        self.assertEqual(len(results), 5)
        self.assertEqual(results["core"]["revoked"]["effects"], 0)
        self.assertEqual(results["core"]["human"]["closed"], 0)
        for variant, cases in results.items():
            for scenario, result in cases.items():
                with self.subTest(variant=variant, scenario=scenario):
                    self.assertEqual(len(result["exits"]), 2 if scenario == "human" else 1)
                    for job in result["exits"]:
                        self.assertGreater(job["pid"], 0)
                        self.assertEqual(job["code"], 0)
                        self.assertEqual(job["lines"][0], "prompt boolean")
                        self.assertTrue(job["lines"][-1].startswith("eof "))
                        if job["job"] == "human":
                            self.assertEqual(job["lines"], ["prompt boolean", "eof boolean"])
                    ai = next(job for job in result["exits"] if job["job"] == "ai")
                    self.assertEqual(ai["owner_pid"] != os.getpid(), variant == "service")
                    if variant == "service":
                        self.assertEqual(ai["owner_exit"], 0)
                    self.assertEqual(result["effects"], ai["lines"].count("answer boolean yes"))
                    blocked = scenario in ("revoked", "disconnect", "cleanup") or (
                        scenario == "retired" and variant == "message")
                    self.assertEqual(result["effects"], 0 if blocked else 1)
            self.assertEqual(cases["human"]["closed"], int(variant == "terminal"))
            self.assertEqual(cases["local"]["key"] == cases["remote"]["key"], variant == "shared")
            self.assertEqual(cases["local"]["approvals"], ["input"])
            self.assertEqual(cases["remote"]["approvals"],
                             ["input"] if variant == "shared" else ["launch", "input"])
            self.assertEqual(cases["local"]["prompts"], 1)
            self.assertEqual(cases["remote"]["prompts"], 1 if variant == "shared" else 2)
            self.assertEqual(cases["revoked"]["prompts"], cases["remote"]["prompts"])
            self.assertEqual(cases["disconnect"]["prompts"], cases["local"]["prompts"])
            self.assertEqual(cases["cleanup"]["prompts"], 0)
            self.assertEqual(cases["cleanup"]["exits"][0]["reason"], "cleanup")
        self.assertEqual(results["core"]["human"]["owners"], ["core", "terminal"])
        self.assertEqual(results["terminal"]["human"]["owners"], ["terminal"])
        self.assertEqual(results["service"]["human"]["owners"], ["service", "terminal"])

    def test_unknown_inputs_are_rejected(self):
        with self.assertRaises(ValueError):
            exercise("missing", "local")
        with self.assertRaises(ValueError):
            exercise("core", "missing")

import unittest
from mode_round2 import live_report


def trial(label, selected, reason):
    return f"""network route m stop 32 1 2111 5100 4
raw_mode {label}
network execution m stop 20 12 300 500 37
first_ms 5500 {selected} {reason} answer_ok True []
route_ms 5003 exit 0
client_exit 0
client_exit 0
"""


class LiveReport(unittest.TestCase):
    def test_timeout_can_be_correct_without_a_correct_label(self):
        rows = live_report.parse(
            "sha256 s\n" + trial("work", "chat", "timeout"), "s", "m"
        )
        result = live_report.counts(rows)
        self.assertEqual(
            result,
            dict(
                scheduled=3,
                eligible=1,
                usable=1,
                valid=1,
                correct=0,
                final=1,
                invalid=0,
                bridge_failure=0,
                timeout=1,
            ),
        )
        self.assertTrue(rows[1]["missing"])

    def test_unfinished_response_is_not_a_completed_trial(self):
        rows = live_report.parse(
            "sha256 s\n" + trial("chat", "chat", "model").rsplit("client_exit", 1)[0],
            "s",
            "m",
        )
        self.assertTrue(rows[0]["incomplete"])
        self.assertEqual(live_report.counts(rows)["usable"], 0)

    def test_network_evidence_is_mandatory_for_intervals(self):
        for missing in ("network route", "network execution", "raw_mode"):
            text = "".join(trial(m, m, "model") for m in live_report.EXPECTED)
            text = "\n".join(
                line for line in text.splitlines() if not line.startswith(missing)
            )
            rows = [
                dict(pair=0, side=s, **r)
                for s in "AB"
                for r in live_report.parse("sha256 s\n" + text, "s", "m")
            ]
            self.assertEqual(live_report.counts(rows)["usable"], 0, missing)
            self.assertNotIn("final_ci", live_report.report(rows)["all"])

    def test_late_conflict_and_execution_failure_are_distinct(self):
        for kind, invalid in [("route", 1), ("execution", 0)]:
            text = trial("work", "chat", "timeout").replace(
                "first_ms", f"invalid_reply {kind} ValueError\nfirst_ms"
            )
            result = live_report.counts(
                live_report.parse("sha256 s\n" + text, "s", "m")
            )
            self.assertEqual(
                (result["invalid"], result["timeout"], result["usable"]),
                (invalid, 1, 0),
            )

    def test_observed_invalid_label_preserves_eligible_denominator(self):
        rows = []
        for pair in range(16):
            for side in "AB":
                text = "".join(trial(m, m, "model") for m in live_report.EXPECTED)
                if side == "B" and pair == 0:
                    text = text.replace("raw_mode code", "invalid_reply route InvalidLabel").replace(
                        "code model", "chat invalid_output"
                    )
                for row in live_report.parse("sha256 s\n" + text, "s", "m"):
                    rows.append(dict(pair=pair, side=side, **row))
        result = live_report.report(rows)["all"]
        self.assertEqual(result["B"]["invalid"], 1)
        self.assertEqual(result["B"]["valid"], 47)
        self.assertEqual(result["B"]["usable"], 48)
        self.assertGreater(result["invalid_ci"][1], 0)

    def test_bridge_error_is_not_a_model_response(self):
        text = trial("error", "chat", "invalid_output").split("\n", 2)[2]
        rows = live_report.parse("sha256 s\ninvalid_reply failure OSError\n" + text, "s", "m")
        result = live_report.counts(rows)
        self.assertEqual(result["invalid"], 0)
        self.assertEqual(result["bridge_failure"], 1)
        self.assertEqual(result["usable"], 0)

    def test_rejects_duplicate_and_wrong_model(self):
        text = "sha256 s\n" + trial("work", "work", "model")
        with self.assertRaises(ValueError):
            live_report.parse(text, "s", "x")
        with self.assertRaises(ValueError):
            live_report.parse(
                text.replace("raw_mode", "raw_mode chat\nraw_mode"), "s", "m"
            )

    def test_exposes_failed_process_and_never_bootstraps_missing_case(self):
        rows = [
            dict(pair=0, side=side, exit=1, **row)
            for side in "AB"
            for row in live_report.parse(
                "sha256 s\n" + trial("chat", "chat", "model"), "s", "m"
            )
        ]
        summary = live_report.report(rows)
        self.assertNotIn("final_ci", summary["all"])
        self.assertNotIn("final_ci", summary["chat"])

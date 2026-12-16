import base64
import json
import subprocess
import unittest
from unittest.mock import patch

import windows_rdp_preflight as preflight


def session_response(*rows, query_exit=0, protocols=None):
    return json.dumps({
        "remote_utc": "2026-12-14T08:00:00.0000000Z",
        "observer_session": 0,
        "system_drive_free_bytes": 5_122_412_544,
        "query_exit": query_exit,
        "target_rows": list(rows),
        "protocols": {} if protocols is None else protocols,
    }).encode("utf-8")


class WindowsRdpPreflightTests(unittest.TestCase):
    def test_console_and_disconnected_rdp_do_not_make_a_candidate(self):
        result = preflight.classify_query(session_response(
            ">console           zou                       1  Active",
            "                  zou                       3  Disc",
        ))
        self.assertEqual(result["outcome"], "console_active")
        self.assertEqual(result["zou_sessions"], [
            {"id": 1, "transport": "console", "state": "active"},
            {"id": 3, "transport": "unknown", "state": "disc"},
        ])

    def test_station_name_requires_matching_wts_protocol_for_the_same_session(self):
        for protocols in ({}, {"4": 0}, {"5": 2}, {"4": -1}, {"4": "2"}, {"4": 2.0}, None):
            with self.subTest(protocols=protocols):
                payload = session_response(" rdp-tcp#7   zou    4 Active", protocols=protocols)
                self.assertEqual(preflight.classify_query(payload)["outcome"], "rdp_protocol_unverified")
        payload = session_response(" console   zou    4 Active", protocols={"4": 2})
        self.assertEqual(preflight.classify_query(payload)["outcome"], "console_active")

    def test_absent_disconnected_and_unknown_active_sessions(self):
        for rows, expected in (
            ((), "no_active_zou_session"),
            ((" rdp-tcp#3        zou                       4  Disc",), "no_active_zou_session"),
            ((" custom-station   zou                       4  Active",), "unknown_active_transport"),
        ):
            with self.subTest(rows=rows):
                self.assertEqual(preflight.classify_query(session_response(*rows))["outcome"], expected)

    def test_multiple_active_zou_sessions_are_ambiguous(self):
        result = preflight.classify_query(session_response(
            " console          zou                       1  Active",
            " rdp-tcp#7        zou                       4  Active",
        ))
        self.assertEqual(result["outcome"], "ambiguous_active_zou_sessions")

    def test_invalid_target_rows_fail_closed(self):
        for rows in (
            (" rdp-tcp#7       zou                       0  Active",),
            (" rdp-tcp#7       another-user              4  Active",),
            (" rdp-tcp#7       zou                       4  Aktiv",),
            (" rdp-tcp#7       zou                       4  Active",
             " rdp-tcp#8       zou                       4  Active"),
        ):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                preflight.classify_query(session_response(*rows))

    def test_failed_query_produces_no_session_evidence(self):
        result = preflight.classify_query(session_response(
            " rdp-tcp#7        zou                       4  Active", query_exit=1
        ))
        self.assertEqual(result["outcome"], "session_query_failed")
        self.assertEqual(result["query_exit"], 1)
        self.assertNotIn("zou_sessions", result)

    @patch("windows_rdp_preflight.subprocess.run")
    def test_active_rdp_is_only_a_candidate_and_ssh_is_pinned(self, run):
        run.return_value = subprocess.CompletedProcess([], 0, session_response(
            " RDP-Tcp#7        ZOU                       4  Active", protocols={"4": 2}
        ), b"")
        receipt = preflight.collect()
        self.assertEqual(receipt["outcome"], "rdp_candidate")
        self.assertEqual(receipt["zou_sessions"], [{"id": 4, "transport": "rdp", "state": "active"}])
        self.assertIs(receipt["verified_interactive_context"], False)
        run.assert_called_once()
        command = run.call_args.args[0]
        self.assertEqual(command[:-1], [
            "ssh", "-T", "-v",
            "-o", "UserKnownHostsFile=/Volumes/TBU4/Workspace/Aleph/.superpowers/sdd/"
                  "2026-11-30-nsh-panel-s6-cutover/Windows-test.known_hosts",
            "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes",
            "-o", "BatchMode=yes", "-o", "ConnectTimeout=12",
            "Windows-test", "powershell.exe", "-NoProfile", "-NonInteractive", "-EncodedCommand",
        ])
        self.assertEqual(base64.b64decode(command[-1]).decode("utf-16le"), preflight.POWERSHELL)
        self.assertEqual(run.call_args.kwargs["timeout"], preflight.SSH_TIMEOUT)
        self.assertEqual(run.call_args.kwargs["stdin"], subprocess.DEVNULL)

    @patch("windows_rdp_preflight.subprocess.run")
    def test_transport_receipt_keeps_only_local_ssh_progress_markers(self, run):
        tcp = b"debug1: Connection established.\ndebug1: identity file /private/hidden\n"
        banner = b"debug1: Remote protocol version 2.0, remote software version hidden\n"
        for error, expected in (
            (tcp + b"Connection reset by peer", "connected"),
            (tcp + banner, "protocol_version"),
            (b"hidden: Connection established.", "unknown"),
            (tcp + banner + b"Authenticated to hidden using publickey.\n", "authenticated"),
        ):
            for timeout in (True, False):
                with self.subTest(timeout=timeout, expected=expected):
                    run.side_effect = subprocess.TimeoutExpired("ssh", 30, stderr=error) if timeout else None
                    run.return_value = subprocess.CompletedProcess([], 255, b"", error)
                    receipt = preflight.collect()
                    self.assertEqual(receipt["ssh_last_observed"], expected)
                    self.assertNotIn("hidden", json.dumps(receipt))
                    self.assertIs(receipt["verified_interactive_context"], False)

    @patch("windows_rdp_preflight.subprocess.run")
    def test_transport_failure_is_distinct_from_query_failure(self, run):
        run.side_effect = subprocess.TimeoutExpired("ssh", 30)
        self.assertEqual(preflight.collect()["outcome"], "ssh_timeout")
        run.side_effect = None
        run.return_value = subprocess.CompletedProcess([], 255, b"", b"Connection reset by peer")
        reset = preflight.collect()
        self.assertEqual(reset["outcome"], "ssh_failed")
        self.assertEqual(reset["ssh_failure"], "connection_reset")
        for exit_code, payload, expected in (
            (255, b"", "ssh_failed"),
            (1, b"", "remote_command_failed"),
            (0, b"not JSON", "invalid_session_response"),
            (0, session_response(query_exit=1), "session_query_failed"),
        ):
            with self.subTest(exit_code=exit_code, expected=expected):
                run.return_value = subprocess.CompletedProcess([], exit_code, payload, b"")
                receipt = preflight.collect()
                self.assertEqual(receipt["outcome"], expected)
                self.assertNotIn("zou_sessions", receipt)
                self.assertIs(receipt["verified_interactive_context"], False)


if __name__ == "__main__":
    unittest.main()

import builtins
import json
import unittest
from capture10 import authority, check_samples
from service import dispatch, schedule
from test_service import Fake
from records9 import parse


class Capture(unittest.IsolatedAsyncioTestCase):
    def run_data(self):
        roles = [
            dict(
                socket=i,
                raw=json.dumps(dict(result=dict(authorized=True, role="operator"))),
                start=1,
                end=2,
            )
            for i in range(4)
        ]
        return dict(
            inventory=dict(
                roles=roles, after=[dict(socket=i, end=9) for i in range(4)]
            ),
            launch=dict(args=["server", "--port", "8001", "start"]),
            manifest=dict(identity=dict(pid=1, started="now")),
        )

    def test_no_fabricated_principal(self):
        run = self.run_data()
        self.assertEqual(len(authority(run)), 4)
        self.assertIsNone(authority(run)[0]["principal_id"])
        self.assertEqual(authority(run)[0]["role"], "operator")
        run["inventory"]["roles"][1]["socket"] = 0
        with self.assertRaises(ValueError):
            authority(run)

    def test_revoked(self):
        r = self.run_data()
        r["inventory"]["roles"][0]["raw"] = (
            '{"result":{"authorized":false,"role":"operator"}}'
        )
        self.assertRaises(ValueError, authority, r)
        self.assertRaises(ValueError, parse, '{"id":1,"id":1}')

    def test_priority(self):
        r = self.run_data()
        r["resources"] = [dict(priority=1, started="now", raw="now server")] * 4
        self.assertRaises(ValueError, check_samples, r)

    def test_service_priority_incident(self):
        r = self.run_data()
        r["resources"] = [
            dict(priority=1, started="now", raw="now 1 12 0:00.01 server")
            for _ in range(4)
        ]
        r["manifest"]["spec"] = {"stage": "aa"}
        self.assertEqual(check_samples(r), ["priority"])
        r["resources"][0]["priority"] = 0
        self.assertRaises(ValueError, check_samples, r)

    def test_control_sequence(self):
        from capture10 import check_controls
        from service import message

        frames = []
        for i in range(2):
            f = dict(
                id=30001 + i,
                method="connect",
                params=dict(client="z9", version="1"),
                start=3 * i,
                returned=3 * i + 1,
                end=3 * i + 2,
            )
            f["request"] = message(f)
            f["raw"] = json.dumps(dict(jsonrpc="2.0", id=f["id"], result={}))
            frames.append(f)
        check_controls(frames, 0, 5)
        for key, value in [
            ("start", 1),
            ("returned", 6),
            ("raw", frames[0]["raw"]),
            ("request", frames[0]["request"]),
        ]:
            self.assertRaises(
                ValueError,
                check_controls,
                [frames[0], dict(frames[1], **{key: value})],
                0,
                5,
            )

    async def test_invalid_send(self):
        for mode in ("send", "swap", "timeout"):

            class Broken(Fake):
                async def send(self, s):
                    if mode == "send":
                        raise OSError()
                    self.q.put_nowait(
                        json.dumps(dict(id=0 if mode == "swap" else 10000))
                    )

            ticks = iter([1, 2, 3, 21000000005, 21000000006])
            ws = Broken()
            with self.assertRaises(builtins.ExceptionGroup) as exc:
                await dispatch(
                    [ws],
                    schedule(0, 1, 1, "estimate"),
                    {},
                    [],
                    clock=lambda: next(ticks, 22000000000),
                )
            self.assertIsInstance(
                exc.exception.exceptions[0], OSError if mode == "send" else ValueError
            )

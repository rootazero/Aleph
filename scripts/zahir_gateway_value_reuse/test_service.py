import asyncio
import unittest
import json
from collections import Counter
from service import schedule, dispatch, check_view


class Fake:
    def __init__(self):
        self.q = asyncio.Queue()
        self.count = 0
        self.done = asyncio.Event()

    async def send(self, s):
        self.count += 1
        await self.q.put(
            json.dumps(dict(id=json.loads(s)["id"], result={}, jsonrpc="2.0"))
        )
        await self.done.wait()

    async def recv(self):
        return await self.q.get()


class Service(unittest.IsolatedAsyncioTestCase):
    async def test_independent_arrivals(self):
        s = schedule(10**9, 40_000_000, 405, "natural")
        self.assertEqual(len(s), 1620)
        for i, delta in enumerate([-4000000, 34000000, 40800000], 1):
            offsets = [
                x["plan"] - 10**9 - x["round"] * 120000000
                for x in s
                if x["socket"] == i
            ]
            self.assertEqual(offsets[0], delta)
            self.assertEqual(list(Counter(offsets[5:]).values()), [40] * 10)
        await self.drive()

    async def drive(self):
        sockets = [Fake() for i in range(4)]
        frames = {}
        events = []
        task = asyncio.create_task(
            dispatch(
                sockets,
                schedule(10**9, 1, 2, "sync"),
                frames,
                events,
                clock=lambda: 2 * 10**9,
            )
        )
        for _ in range(20):
            await asyncio.sleep(0)
        self.assertEqual(len(frames), 8)
        self.assertEqual(sockets[0].count, 1)
        self.assertTrue(
            any("received" in f and "returned" not in f for f in frames.values())
        )
        for ws in sockets:
            ws.done.set()
        await task

    async def test_readonly_events(self):
        sockets = [Fake() for _ in range(4)]
        for ws in sockets:
            ws.done.set()
        for i in range(40):
            sockets[0].q.put_nowait(json.dumps(dict(method="event", params=i)))
        events, frames = [], {}
        await dispatch(
            sockets,
            schedule(10**9, 1, 2, "readonly"),
            frames,
            events,
            clock=lambda: 2 * 10**9,
        )
        self.assertEqual(len(frames), 6)
        self.assertEqual(sockets[0].count, 0)
        self.assertEqual(
            [json.loads(e["raw"])["params"] for e in events], list(range(40))
        )
        sockets[0].q.put_nowait("next inventory response")
        await asyncio.sleep(0)
        self.assertEqual(sockets[0].q.get_nowait(), "next inventory response")

    async def test_reply_before_send_return(self):
        await self.drive()

    def test_inventory_mismatch(self):
        for role, expected in [("member", "role"), ("operator", "inventory")]:
            with self.assertRaisesRegex(ValueError, expected):
                check_view(dict(role=role, authorized=True), [], [], [], [], 128)

"""Negative controls for the Provider authorization QA checker."""

import asyncio
import copy
import io
import json
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

from PIL import Image

from provider_authorization import (
    CheckError, MARKERS, Viewer, check_overlap, correlate_epochs, decode_frame, require_missing_tab,
)


RESOURCE = {"resource_id": "resource", "binding": {"viewer": {"target": "target"}}}
STATE = {
    "resource_id": "resource", "binding": RESOURCE["binding"]["viewer"],
    "connection_epoch": 1, "stream_epoch": 2, "control_epoch": 0,
    "controller": {"controller_type": "agent"}, "viewport_css_px": {"width": 20, "height": 20},
}
SNAPSHOT = {**STATE, "resource": RESOURCE}


def jpeg_frame(seq, marker="new", *, epoch=STATE["stream_epoch"]):
    header = json.dumps({**STATE, "stream_epoch": epoch, "version": 1, "content_type": "image/jpeg",
                         "seq": seq}).encode()
    image = Image.new("RGB", (20, 20), MARKERS[marker])
    image.paste((20, 25 * seq, 50), (0, 10, 20, 20))
    payload = io.BytesIO()
    image.save(payload, "JPEG", quality=90)
    return struct.pack(">II", len(header), len(payload.getvalue())) + header + payload.getvalue()


class OverlapTest(unittest.TestCase):
    def setUp(self):
        self.frames = [decode_frame(jpeg_frame(i), i) for i in range(1, 4)]
        self.readback = (SNAPSHOT, STATE)

    def check(self, *, before=None, after=None, frames=None, binary_count=0):
        return check_overlap(RESOURCE, before or self.readback, after or self.readback,
                             self.frames if frames is None else frames, binary_count, 1, 3, "new")

    def test_changing_jpegs_in_the_overlap_pass(self):
        self.assertEqual(self.check(), [1, 2, 3])

    def test_missing_state_before_or_after_fails(self):
        for bracket in ("before", "after"):
            with self.subTest(bracket=bracket), self.assertRaisesRegex(CheckError, "lacked Snapshot or State"):
                self.check(**{bracket: (SNAPSHOT, None)})

    def test_mismatched_resource_or_state_fails(self):
        modified = copy.deepcopy(STATE)
        modified["binding"]["target"] = "other"
        with self.assertRaisesRegex(CheckError, "another resource or binding"):
            self.check(after=(SNAPSHOT, modified))

    def test_stopped_source_fails_even_when_control_readbacks_succeed(self):
        prior = [decode_frame(jpeg_frame(i), 0) for i in range(1, 4)]
        with self.assertRaisesRegex(CheckError, "lacked three changing decoded frames"):
            self.check(frames=prior)

    def test_any_binary_on_a_control_only_socket_fails(self):
        with self.assertRaisesRegex(CheckError, "received binary data"):
            self.check(binary_count=1)


class FrameReaderTest(unittest.IsolatedAsyncioTestCase):
    async def test_stale_first_frame_fails_even_when_three_fresh_frames_follow(self):
        for stale in (jpeg_frame(1, "old"), jpeg_frame(1, epoch=1)):
            with self.subTest(header=json.loads(stale[8:8 + struct.unpack_from(">I", stale)[0]])["stream_epoch"]):
                async def wire():
                    yield stale
                    for i in range(2, 5):
                        yield jpeg_frame(i)

                viewer = Viewer(wire(), RESOURCE, "new", ("frames",))
                viewer.frame_state = STATE
                await asyncio.wait_for(viewer.read(), 1)
                self.assertEqual(viewer.binary_count, 1)
                self.assertFalse(viewer.frames)
                with self.assertRaisesRegex(CheckError, "another document|disagrees with active viewer state"):
                    await viewer.ended()

    async def test_binary_before_attach_counts_even_when_it_cannot_decode(self):
        async def wire():
            yield b"unexpected binary"

        viewer = Viewer(wire(), RESOURCE, "new", ("navigate",))
        await asyncio.wait_for(viewer.read(), 1)
        self.assertEqual(viewer.binary_count, 1)
        with self.assertRaisesRegex(CheckError, "control-only viewer received binary data"):
            await viewer.ended()


class TargetTest(unittest.TestCase):
    def test_only_a_missing_target_proves_destruction(self):
        missing = {"success": False, "message": "Switch tab failed: Tab not found: T1"}
        require_missing_tab(True, missing, "T1")
        for ok, body in ((False, missing), (True, {**missing, "success": True}),
                         (True, {**missing, "message": "Permission denied"}),
                         (True, {**missing, "message": "Tab not found: T11"})):
            with self.assertRaises(CheckError):
                require_missing_tab(ok, body, "T1")


class ProbeTest(unittest.TestCase):
    def test_only_an_exact_browser_refusal_counts(self):
        from evaluate_probe import missing_target
        error = {"kind": "browser", "browser_class": "selector_miss", "detail": "Tab not found: gone"}
        reply = {"type": "failed", "disposition": "completed", "error": error}
        self.assertTrue(missing_target(reply, "gone"))
        self.assertFalse(missing_target(reply, "go"))
        for change in [{"type": "executed"}, {"disposition": "outcome_unknown"},
                       {"error": {**error, "kind": "transport"}}, {"error": {**error, "browser_class": "stale_ref"}}]:
            self.assertFalse(missing_target({**reply, **change}, "gone"))


class RevokeTest(unittest.IsolatedAsyncioTestCase):
    async def test_attach_waits_for_provider_release_even_if_gateway_already_acknowledged(self):
        from provider_authorization import after_releases
        from unittest.mock import AsyncMock
        human = AsyncMock()
        controls = asyncio.Queue()
        async def message(kind, matches):
            while True:
                value = await controls.get()
                if matches(value):
                    return value
        human.message.side_effect = message
        human.attach.return_value = ({}, {"control_epoch": 7})
        waiting = asyncio.create_task(after_releases(human, 4, 3))
        controls.put_nowait({"state": {"control_epoch": 6}})
        await asyncio.sleep(0)
        human.attach.assert_not_called()
        controls.put_nowait({"state": {"control_epoch": 7}})
        self.assertEqual((await waiting)["control_epoch"], 7)
        human.attach.assert_awaited_once()


class NavigationTest(unittest.TestCase):
    def test_early_disconnect_or_unrelated_boundary_fails(self):
        from provider_authorization import check_transition
        old = {**RESOURCE, "revision": 2}
        pending = {**old, "revision": 3, "redaction": "pending"}
        check_transition(old, pending, 10, 11, 12)
        for boundary, start, demotion, end in [
            (pending, 10, 12, 11), (pending, 10, 11, 9), (pending, 10, 9, 11),
            ({**pending, "resource_id": "another"}, 10, 11, 12),
            ({**pending, "binding": {}}, 10, 11, 12),
            ({**pending, "revision": 2}, 10, 11, 12),
            ({**pending, "redaction": "safe"}, 10, 11, 12),
        ]:
            with self.assertRaises(CheckError):
                check_transition(old, boundary, start, demotion, end)


class EpochTest(unittest.TestCase):
    def test_attachment_requires_a_matching_operation_receipt(self):
        old = {"revision": 1, "resource_id": "old", "binding": {"viewer": {"target": {"target_id": "tab"}}}}
        interval = ({**old, "revision": 2, "redaction": "pending"}, 10, 12)
        new = {**old, "resource_id": "new"}
        receipt = {"event": "receipt", "target": "tab", "generation": 1, "epoch": 1}
        attach = {**receipt, "event": "attach", "resource": "old"}
        records = [receipt, *({**attach, "id": i} for i in range(1, 6)), {**receipt, "epoch": 2},
                   {**attach, "id": 5, "event": "boundary", "at_us": 11},
                   {**attach, "id": 6, "resource": "new", "epoch": 2},
                   {**receipt, "epoch": 2, "event": "destroyed"}]
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "gateway.log"

            def write(rows):
                log.write_text("".join(f"QA_BROWSER {json.dumps(row)}\n" for row in rows))

            write(records)
            with patch("provider_authorization.evidence") as evidence:
                correlate_epochs(log, old, new, 1, True, interval)
                self.assertEqual([call.kwargs["document_epoch"] for call in evidence.call_args_list if "document_epoch" in call.kwargs], [1, 2])
            for rows in [records[:1] + records[6:] + records[1:6], records[:7] + records[8:],
                         records[:7] + [{**records[7], "id": 2}] + records[8:],
                         *[records[:-1] + [{**records[-1], field: 99}] for field in ("generation", "epoch")]]:
                write(rows)
                with self.assertRaises(CheckError):
                    correlate_epochs(log, old, new, 1, True, interval)
            write([receipt, *([records[1]] * 5), *records[6:]])
            with self.assertRaises(CheckError):
                correlate_epochs(log, old, new, 1, True, interval)
            write(records[:6] + records[7:])
            with self.assertRaisesRegex(CheckError, "did not match a prior BrowserReceipt"):
                correlate_epochs(log, old, new, 1, True, interval)


if __name__ == "__main__":
    unittest.main()

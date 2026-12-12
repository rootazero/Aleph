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


class EpochTest(unittest.TestCase):
    def test_attachment_requires_a_matching_operation_receipt(self):
        old = {"resource_id": "old", "binding": {"viewer": {"target": {"target_id": "tab"}}}}
        new = {**old, "resource_id": "new"}
        receipt = {"event": "receipt", "target": "tab", "generation": 1, "epoch": 1}
        attach = {**receipt, "event": "attach", "resource": "old"}
        records = [receipt, *([attach] * 5), {**receipt, "epoch": 2},
                   {**attach, "resource": "new", "epoch": 2}, {"event": "destroyed", "target": "tab"}]
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "gateway.log"

            def write(rows):
                log.write_text("".join(f"QA_BROWSER {json.dumps(row)}\n" for row in rows))

            write(records)
            with patch("provider_authorization.evidence") as evidence:
                correlate_epochs(log, old, new, 1, True)
                self.assertEqual([call.kwargs["document_epoch"] for call in evidence.call_args_list], [1, 2])
            write(records[:6] + records[7:])
            with self.assertRaisesRegex(CheckError, "did not match a prior BrowserReceipt"):
                correlate_epochs(log, old, new, 1, True)


if __name__ == "__main__":
    unittest.main()

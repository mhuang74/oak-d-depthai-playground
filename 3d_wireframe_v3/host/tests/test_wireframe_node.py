"""HostNode tests: clock, sequence gaps, timestamp skew, and W3D2 emission."""

import datetime
import struct
import time
import unittest

import numpy as np

from wireframe_node import (
    NodeDiagnostics,
    PacketClock,
    WireframeNode,
    sequence_gap,
    timestamp_skew_us,
)


class PacketClockTest(unittest.TestCase):
    def test_advances_seq_and_counts_trailing_second(self):
        clock = PacketClock()
        base = 100.0
        self.assertEqual(clock.emit(base), (0, 1.0))
        self.assertEqual(clock.emit(base + 0.5), (1, 2.0))
        self.assertEqual(clock.emit(base + 1.0), (2, 3.0))
        # At 1001 ms, the timestamp at 0 ms is older than one second.
        self.assertEqual(clock.emit(base + 1.001), (3, 3.0))


class SequenceAndSkewTest(unittest.TestCase):
    def test_sequence_gap_cases(self):
        self.assertEqual(sequence_gap(None, 5), 0)
        self.assertEqual(sequence_gap(5, 6), 0)
        self.assertEqual(sequence_gap(5, 8), 2)
        self.assertEqual(sequence_gap(8, 2), 0)
        self.assertEqual(sequence_gap(5, 5), 0)
        self.assertEqual(sequence_gap(5, None), 0)

    def test_timestamp_skew_is_absolute_microseconds(self):
        self.assertEqual(timestamp_skew_us(5_000_000, 5_125_000), 125)
        self.assertEqual(timestamp_skew_us(5_125_000, 5_000_000), 125)
        self.assertEqual(timestamp_skew_us(5_000_000, 5_000_000), 0)
        self.assertEqual(timestamp_skew_us(5_000_000, 5_000_999), 0)
        self.assertEqual(timestamp_skew_us(5_000_000, 5_001_000), 1)


class HostNodePipelineTest(unittest.TestCase):
    def test_pipeline_emits_w3d2_with_sync_skew_and_sequence_gaps(self):
        import depthai as dai

        from packets import GRID_H, GRID_W, SRC_H, SRC_W

        base = datetime.timedelta(seconds=1)

        class Source(dai.node.ThreadedHostNode):
            def __init__(self):
                super().__init__()
                self.depth_out = self.createOutput()
                self.rgb_out = self.createOutput()

            def run(self):
                depth = np.zeros((SRC_H, SRC_W), dtype=np.uint16)
                depth[:4, :4] = 2000
                depth_bytes = depth.tobytes()
                rgb = np.zeros((GRID_H, GRID_W, 3), dtype=np.uint8)
                rgb[:, :, 0] = 7
                rgb_bytes = rgb.tobytes()
                for i, depth_seq in enumerate((0, 2)):
                    if not self.mainLoop():
                        return
                    d = dai.ImgFrame()
                    d.setData(depth_bytes)
                    d.setWidth(SRC_W)
                    d.setHeight(SRC_H)
                    d.setType(dai.ImgFrame.Type.RAW16)
                    d.setSequenceNum(depth_seq)
                    d.setTimestamp(base + datetime.timedelta(milliseconds=i * 66))
                    r = dai.ImgFrame()
                    r.setData(rgb_bytes)
                    r.setWidth(GRID_W)
                    r.setHeight(GRID_H)
                    r.setType(dai.ImgFrame.Type.RGB888i)
                    r.setSequenceNum(i)
                    r.setTimestamp(
                        base
                        + datetime.timedelta(milliseconds=i * 66)
                        + datetime.timedelta(microseconds=125)
                    )
                    self.depth_out.send(d)
                    self.rgb_out.send(r)
                    time.sleep(0.05)

        clock = PacketClock()
        diagnostics = NodeDiagnostics()
        enabled = [True]
        hold = [2]
        pipeline = dai.Pipeline(False)
        source = pipeline.create(Source)
        node = pipeline.create(
            WireframeNode,
            clock,
            lambda: enabled[0],
            lambda: hold[0],
            diagnostics,
        )
        # The synthetic no-device pipeline cannot host the device-side Sync node.
        node.build(source.depth_out, source.rgb_out, sync_on_device=False)
        queue = node.out.createOutputQueue(4, False)
        pipeline.start()
        packets_out = []
        deadline = time.time() + 3.0
        try:
            while time.time() < deadline and len(packets_out) < 2:
                message = queue.tryGet()
                if message is None:
                    time.sleep(0.01)
                    continue
                packets_out.append(bytes(message.getData()))
        finally:
            pipeline.stop()

        self.assertEqual(len(packets_out), 2, "host node did not emit two packets")
        self.assertIsNone(diagnostics.last_error)
        packet = packets_out[0]
        self.assertEqual(packet[0:4], b"W3D2")
        (header_len,) = struct.unpack("<I", packet[4:8])
        self.assertEqual(header_len % 4, 0)
        import json

        header = json.loads(packet[8 : 8 + header_len].decode("utf-8"))
        self.assertEqual(header["seq"], 0)
        self.assertEqual(header["sync_skew_us"], 125)
        self.assertEqual(header["fresh_cells"], 1)
        depth_start = 8 + header_len
        self.assertEqual(
            struct.unpack_from("<H", packet, depth_start)[0], 2000
        )

        second = packets_out[1]
        (second_len,) = struct.unpack("<I", second[4:8])
        second_header = json.loads(second[8 : 8 + second_len].decode("utf-8"))
        self.assertEqual(second_header["seq"], 1)
        # Source depth sequence jumped from 0 to 2 (one dropped frame).
        self.assertEqual(second_header["dropped"], 1)


if __name__ == "__main__":
    unittest.main()

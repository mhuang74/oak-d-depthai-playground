"""W3D2 packet tests: 4x4 reduction, validity hold, headers, and validation."""

import json
import struct
import unittest

import numpy as np

import packets
from packets import FrameView, PacketError, PacketMeta, WireframeProcessor

SRC_W = packets.SRC_W
SRC_H = packets.SRC_H
GRID_W = packets.GRID_W
GRID_H = packets.GRID_H
DEPTH_STRIDE = SRC_W * 2
RGB_STRIDE = GRID_W * 3


def zero_depth():
    return bytearray(DEPTH_STRIDE * SRC_H)


def set_pixel(data, x, y, value, stride=DEPTH_STRIDE):
    struct.pack_into("<H", data, y * stride + x * 2, value)


def set_cell(data, gx, gy, values):
    for dy in range(4):
        for dx in range(4):
            set_pixel(data, gx * 4 + dx, gy * 4 + dy, 0)
    for i, value in enumerate(values):
        set_pixel(data, gx * 4 + (i % 4), gy * 4 + (i // 4), value)


def synthetic_rgb():
    rgb = np.empty((GRID_H, GRID_W, 3), dtype=np.uint8)
    for y in range(GRID_H):
        for x in range(GRID_W):
            rgb[y, x] = (x % 256, y % 256, (x + y) % 256)
    return rgb


def depth_view(data, stride=DEPTH_STRIDE, height=SRC_H, width=SRC_W):
    return FrameView(data=data, width=width, height=height, stride_bytes=stride)


def rgb_view(data, stride=RGB_STRIDE, height=GRID_H, width=GRID_W):
    return FrameView(data=data, width=width, height=height, stride_bytes=stride)


def meta(**overrides):
    values = {
        "seq": 7,
        "t_ms": 1234,
        "fps": 14.26,
        "dropped": 3,
        "sync_skew_us": 125,
    }
    values.update(overrides)
    return PacketMeta(**values)


def parse(packet):
    assert packet[0:4] == b"W3D2"
    (header_len,) = struct.unpack("<I", packet[4:8])
    assert header_len % 4 == 0
    header_raw = packet[8 : 8 + header_len]
    header = json.loads(header_raw.decode("utf-8"))
    depth_start = 8 + header_len
    rgb_start = depth_start + packets.DEPTH_LEN
    return header, packet[depth_start:rgb_start], packet[rgb_start:]


def cell_depth(depth, gx, gy):
    off = (gy * GRID_W + gx) * 2
    return struct.unpack_from("<H", depth, off)[0]


class WireframeProcessorTest(unittest.TestCase):
    def test_aggregates_4x4_cell_excluding_zeros_with_round_half_up_median(self):
        depth = zero_depth()
        set_cell(depth, 5, 7, [1000, 1000, 1001, 1002])
        set_cell(depth, 6, 7, [50, 10, 30, 20, 40])
        rgb = synthetic_rgb()
        processor = WireframeProcessor()
        packet = processor.process(
            meta(), 2, depth_view(depth), rgb_view(rgb)
        )
        header, depth_out, _ = parse(packet)

        self.assertEqual(cell_depth(depth_out, 5, 7), 1001)
        self.assertEqual(cell_depth(depth_out, 6, 7), 30)
        self.assertEqual(cell_depth(depth_out, 0, 0), 0)
        self.assertEqual(header["fresh_cells"], 2)
        self.assertEqual(header["edge_rejected_cells"], 0)
        self.assertEqual(header["sparse_cells"], 0)
        self.assertEqual(header["held_cells"], 0)

    def test_classifies_counts_and_spread_thresholds(self):
        depth = zero_depth()
        set_cell(depth, 0, 0, [1500, 1500, 1500, 1500])
        set_cell(depth, 1, 0, [1500, 1500, 1500])
        set_cell(depth, 2, 0, [1000, 1000, 1050, 1100])
        set_cell(depth, 3, 0, [1000, 1000, 1050, 1101])
        rgb = synthetic_rgb()
        processor = WireframeProcessor()
        packet = processor.process(
            meta(), 2, depth_view(depth), rgb_view(rgb)
        )
        header, depth_out, _ = parse(packet)

        self.assertEqual(cell_depth(depth_out, 0, 0), 1500)
        self.assertEqual(cell_depth(depth_out, 1, 0), 0)
        self.assertEqual(cell_depth(depth_out, 2, 0), 1025)
        self.assertEqual(cell_depth(depth_out, 3, 0), 0)
        self.assertEqual(header["fresh_cells"], 2)
        self.assertEqual(header["sparse_cells"], 1)
        self.assertEqual(header["edge_rejected_cells"], 1)
        self.assertEqual(header["held_cells"], 0)

    def test_hold_sequence_holds_sparse_and_empty_then_drops(self):
        depth = zero_depth()
        set_cell(depth, 2, 3, [2000] * 16)
        set_cell(depth, 4, 3, [3000] * 16)
        rgb = synthetic_rgb()
        processor = WireframeProcessor()

        def frame():
            packet = processor.process(
                meta(), 2, depth_view(depth), rgb_view(rgb)
            )
            header, depth_out, _ = parse(packet)
            return (
                header,
                cell_depth(depth_out, 2, 3),
                cell_depth(depth_out, 4, 3),
            )

        h0, a0, b0 = frame()
        self.assertEqual((a0, b0), (2000, 3000))
        self.assertEqual(h0["fresh_cells"], 2)

        set_cell(depth, 2, 3, [1, 2, 3])
        set_cell(depth, 4, 3, [])
        h1, a1, b1 = frame()
        self.assertEqual((a1, b1), (2000, 3000))
        self.assertEqual(h1["held_cells"], 2)
        self.assertEqual(h1["sparse_cells"], 1)
        self.assertEqual(h1["fresh_cells"], 0)

        h2, a2, b2 = frame()
        self.assertEqual((a2, b2), (2000, 3000))
        self.assertEqual(h2["held_cells"], 2)
        self.assertEqual(h2["sparse_cells"], 1)

        set_cell(depth, 2, 3, [])
        set_cell(depth, 4, 3, [1, 2, 3])
        h3, a3, b3 = frame()
        self.assertEqual((a3, b3), (0, 0))
        self.assertEqual(h3["held_cells"], 0)
        self.assertEqual(h3["sparse_cells"], 1)
        self.assertEqual(h3["fresh_cells"], 0)

    def test_edge_rejection_clears_held_state_and_hold_zero_drops(self):
        depth = zero_depth()
        set_cell(depth, 0, 0, [2000] * 16)
        rgb = synthetic_rgb()
        processor = WireframeProcessor()

        def run(hold):
            packet = processor.process(
                meta(), hold, depth_view(depth), rgb_view(rgb)
            )
            header, depth_out, _ = parse(packet)
            return header, cell_depth(depth_out, 0, 0)

        self.assertEqual(run(2)[1], 2000)
        set_cell(depth, 0, 0, [1, 2, 3])
        held, z = run(2)
        self.assertEqual(z, 2000)
        self.assertEqual(held["held_cells"], 1)

        set_cell(depth, 0, 0, [1000, 1000, 1101, 1101])
        edge, z = run(2)
        self.assertEqual(z, 0)
        self.assertEqual(edge["edge_rejected_cells"], 1)
        self.assertEqual(edge["held_cells"], 0)

        set_cell(depth, 0, 0, [1, 2, 3])
        after, z = run(2)
        self.assertEqual(z, 0)
        self.assertEqual(after["held_cells"], 0)
        self.assertEqual(after["sparse_cells"], 1)

        set_cell(depth, 0, 0, [2000] * 16)
        self.assertEqual(run(0)[1], 2000)
        set_cell(depth, 0, 0, [1, 2, 3])
        zero_hold, z = run(0)
        self.assertEqual(z, 0)
        self.assertEqual(zero_hold["held_cells"], 0)

    def test_hold_change_clears_state_before_processing(self):
        depth = zero_depth()
        set_cell(depth, 0, 0, [2000] * 16)
        rgb = synthetic_rgb()
        processor = WireframeProcessor()

        def run(hold):
            packet = processor.process(
                meta(), hold, depth_view(depth), rgb_view(rgb)
            )
            header, depth_out, _ = parse(packet)
            return header, cell_depth(depth_out, 0, 0)

        self.assertEqual(run(2)[1], 2000)
        set_cell(depth, 0, 0, [1, 2, 3])
        held, z = run(2)
        self.assertEqual(z, 2000)
        self.assertEqual(held["held_cells"], 1)

        changed, z = run(3)
        self.assertEqual(z, 0)
        self.assertEqual(changed["held_cells"], 0)
        self.assertEqual(changed["sparse_cells"], 1)

    def test_samples_padded_depth_and_copies_padded_rgb_rows_without_padding(self):
        depth_stride = DEPTH_STRIDE + 48
        depth = bytearray([0xEE] * (depth_stride * SRC_H))
        for y in range(SRC_H):
            row = y * depth_stride
            depth[row : row + DEPTH_STRIDE] = bytes(DEPTH_STRIDE)
        gx, gy = 5, 7
        for i, value in enumerate([1000, 1000, 1002, 1004]):
            x = gx * 4 + (i % 4)
            y = gy * 4 + (i // 4)
            set_pixel(depth, x, y, value, depth_stride)

        rgb_stride = RGB_STRIDE + 12
        rgb = bytearray([0xDD] * (rgb_stride * GRID_H))
        for y in range(GRID_H):
            for x in range(GRID_W):
                off = y * rgb_stride + x * 3
                rgb[off] = x % 256
                rgb[off + 1] = y % 256
                rgb[off + 2] = (x + y) % 256

        processor = WireframeProcessor()
        packet = processor.process(
            meta(),
            2,
            depth_view(depth, stride=depth_stride),
            rgb_view(rgb, stride=rgb_stride),
        )
        _, depth_out, rgb_out = parse(packet)

        self.assertEqual(cell_depth(depth_out, gx, gy), 1001)
        self.assertEqual(cell_depth(depth_out, 0, 0), 0)
        self.assertEqual(len(rgb_out), packets.RGB_LEN)
        for y in (0, 1, 42, GRID_H - 1):
            for x in (0, 1, 159):
                off = (y * GRID_W + x) * 3
                self.assertEqual(rgb_out[off], x % 256)
                self.assertEqual(rgb_out[off + 1], y % 256)
                self.assertEqual(rgb_out[off + 2], (x + y) % 256)

    def test_rejects_wrong_dimensions_bad_stride_and_truncated_storage(self):
        depth = zero_depth()
        rgb = synthetic_rgb()
        processor = WireframeProcessor()

        with self.assertRaises(PacketError) as ctx:
            processor.process(
                meta(), 2, depth_view(depth, height=358), rgb_view(rgb)
            )
        self.assertIn("depth", str(ctx.exception))
        self.assertIn("expected 640x360", str(ctx.exception))

        with self.assertRaises(PacketError) as ctx:
            processor.process(
                meta(), 2, depth_view(depth), rgb_view(rgb, width=159)
            )
        self.assertIn("rgb", str(ctx.exception))
        self.assertIn("expected 160x90", str(ctx.exception))

        with self.assertRaises(PacketError) as ctx:
            processor.process(
                meta(),
                2,
                depth_view(depth, stride=DEPTH_STRIDE - 2),
                rgb_view(rgb),
            )
        self.assertIn("depth", str(ctx.exception))
        self.assertIn("stride", str(ctx.exception))

        with self.assertRaises(PacketError) as ctx:
            processor.process(
                meta(),
                2,
                depth_view(depth),
                rgb_view(rgb, stride=RGB_STRIDE - 1),
            )
        self.assertIn("rgb", str(ctx.exception))
        self.assertIn("stride", str(ctx.exception))

        depth_needed = DEPTH_STRIDE * (SRC_H - 1) + SRC_W * 2
        with self.assertRaises(PacketError) as ctx:
            processor.process(
                meta(),
                2,
                depth_view(depth[: depth_needed - 1]),
                rgb_view(rgb),
            )
        self.assertIn("depth", str(ctx.exception))
        self.assertIn("storage", str(ctx.exception))

        rgb_needed = RGB_STRIDE * (GRID_H - 1) + GRID_W * 3
        with self.assertRaises(PacketError) as ctx:
            processor.process(
                meta(),
                2,
                depth_view(depth),
                rgb_view(rgb.tobytes()[: rgb_needed - 1]),
            )
        self.assertIn("rgb", str(ctx.exception))
        self.assertIn("storage", str(ctx.exception))

    def test_header_order_fps_alignment_counts_and_payload_lengths(self):
        depth = zero_depth()
        set_cell(depth, 0, 0, [1000] * 16)
        set_cell(depth, 1, 0, [1000, 1000, 1101, 1101])
        set_cell(depth, 2, 0, [1000, 1000, 1000])
        rgb = synthetic_rgb()
        processor = WireframeProcessor()
        packet = processor.process(
            PacketMeta(
                seq=9,
                t_ms=1000,
                fps=14.26,
                dropped=2,
                sync_skew_us=125,
            ),
            2,
            depth_view(depth),
            rgb_view(rgb),
        )

        (header_len,) = struct.unpack("<I", packet[4:8])
        self.assertEqual(
            len(packet), 8 + header_len + packets.DEPTH_LEN + packets.RGB_LEN
        )
        self.assertEqual(packets.DEPTH_LEN, 28_800)
        self.assertEqual(packets.RGB_LEN, 43_200)
        self.assertEqual(packet[0:4], b"W3D2")

        raw = packet[8 : 8 + header_len].decode("utf-8")
        trimmed_len = len(raw.rstrip(" "))
        padding = header_len - trimmed_len
        self.assertLess(padding, 4)
        self.assertTrue(raw[:trimmed_len].endswith("}"))
        self.assertTrue(all(byte == " " for byte in raw[trimmed_len:]))
        self.assertEqual(header_len % 4, 0)

        keys = [
            '"seq":9',
            '"t_ms":1000',
            '"fps":14.3',
            '"dropped":2',
            '"cols":160',
            '"rows":90',
            '"depth_len":28800',
            '"rgb_len":43200',
            '"sync_skew_us":125',
            '"fresh_cells":1',
            '"held_cells":0',
            '"edge_rejected_cells":1',
            '"sparse_cells":1',
        ]
        last = 0
        for key in keys:
            at = raw.find(key)
            self.assertGreaterEqual(at, last, f"{key} out of order in {raw}")
            last = at + len(key)

        header, depth_out, rgb_out = parse(packet)
        self.assertEqual(header["fps"], 14.3)
        self.assertEqual(header["sync_skew_us"], 125)
        self.assertEqual(header["fresh_cells"], 1)
        self.assertEqual(header["held_cells"], 0)
        self.assertEqual(header["edge_rejected_cells"], 1)
        self.assertEqual(header["sparse_cells"], 1)
        self.assertEqual(len(depth_out), packets.DEPTH_LEN)
        self.assertEqual(len(rgb_out), packets.RGB_LEN)
        self.assertEqual(cell_depth(depth_out, 0, 0), 1000)
        self.assertEqual(cell_depth(depth_out, 1, 0), 0)
        self.assertEqual(cell_depth(depth_out, 2, 0), 0)
        self.assertEqual(rgb_out[0:3], bytes([0, 0, 0]))
        edge_cell_rgb = 1 * 3
        self.assertEqual(rgb_out[edge_cell_rgb : edge_cell_rgb + 3], bytes([1, 0, 1]))
        bottom_left = (GRID_H - 1) * GRID_W * 3
        self.assertEqual(
            rgb_out[bottom_left : bottom_left + 3], bytes([0, GRID_H - 1, GRID_H - 1])
        )


if __name__ == "__main__":
    unittest.main()

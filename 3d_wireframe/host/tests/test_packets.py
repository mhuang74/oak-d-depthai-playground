"""Packet format tests: sampling, RGB layout, and the binary wire format."""

import json
import struct
import unittest

import numpy as np

import packets


def synthetic_depth():
    return (
        np.arange(packets.SRC_H * packets.SRC_W, dtype=np.uint32).reshape(
            packets.SRC_H, packets.SRC_W
        )
        % 60000
    ).astype(np.uint16)


def synthetic_rgb():
    grid = np.arange(packets.GRID_H * packets.GRID_W, dtype=np.uint32).reshape(
        packets.GRID_H, packets.GRID_W
    )
    return np.stack(
        [grid % 256, (grid * 3) % 256, (grid * 7) % 256], axis=-1
    ).astype(np.uint8)


class SampleDepthTest(unittest.TestCase):
    def test_samples_every_fourth_pixel(self):
        depth = synthetic_depth()
        sampled = packets.sample_depth(depth)
        self.assertEqual(sampled.shape, (packets.GRID_H, packets.GRID_W))
        self.assertEqual(sampled.dtype, np.dtype(np.uint16))
        self.assertTrue(sampled.flags["C_CONTIGUOUS"])
        self.assertEqual(int(sampled[0, 0]), int(depth[0, 0]))
        self.assertEqual(int(sampled[89, 159]), int(depth[356, 636]))
        self.assertEqual(int(sampled[1, 1]), int(depth[4, 4]))

    def test_rejects_wrong_shape(self):
        with self.assertRaises(ValueError) as caught:
            packets.sample_depth(np.zeros((360, 641), dtype=np.uint16))
        self.assertIn("(360, 641)", str(caught.exception))
        self.assertIn("(360, 640)", str(caught.exception))

    def test_rejects_wrong_dtype(self):
        with self.assertRaises(ValueError) as caught:
            packets.sample_depth(np.zeros((360, 640), dtype=np.int16))
        self.assertIn("int16", str(caught.exception))
        self.assertIn("uint16", str(caught.exception))

    def test_rejects_non_array(self):
        with self.assertRaises(ValueError):
            packets.sample_depth([[0] * 640] * 360)


class AsRgbTest(unittest.TestCase):
    def test_keeps_layout(self):
        rgb = synthetic_rgb()
        out = packets.as_rgb(rgb)
        self.assertEqual(out.shape, (packets.GRID_H, packets.GRID_W, 3))
        self.assertEqual(out.dtype, np.dtype(np.uint8))
        self.assertTrue(out.flags["C_CONTIGUOUS"])
        self.assertTupleEqual(tuple(int(x) for x in out[5, 7]), tuple(int(x) for x in rgb[5, 7]))

    def test_accepts_non_contiguous_input(self):
        rgb = synthetic_rgb()[:, ::-1]
        self.assertFalse(rgb.flags["C_CONTIGUOUS"])
        out = packets.as_rgb(rgb)
        self.assertTrue(out.flags["C_CONTIGUOUS"])
        self.assertTupleEqual(tuple(int(x) for x in out[5, 7]), tuple(int(x) for x in rgb[5, 7]))

    def test_rejects_wrong_shape(self):
        with self.assertRaises(ValueError) as caught:
            packets.as_rgb(np.zeros((90, 160), dtype=np.uint8))
        self.assertIn("(90, 160, 3)", str(caught.exception))

    def test_rejects_wrong_dtype(self):
        with self.assertRaises(ValueError):
            packets.as_rgb(np.zeros((90, 160, 3), dtype=np.int32))


class EncodePacketTest(unittest.TestCase):
    def setUp(self):
        self.depth = packets.sample_depth(synthetic_depth())
        self.rgb = packets.as_rgb(synthetic_rgb())

    def test_layout_and_round_trip(self):
        data = packets.encode_packet(
            seq=7, t_ms=1234, fps=14.76, dropped=3, depth=self.depth, rgb=self.rgb
        )
        self.assertTrue(data.startswith(b"W3D1"))
        (header_len,) = struct.unpack("<I", data[4:8])
        self.assertEqual(header_len % 4, 0)
        header = json.loads(data[8 : 8 + header_len])
        self.assertEqual(
            list(header),
            ["seq", "t_ms", "fps", "dropped", "cols", "rows", "depth_len", "rgb_len"],
        )
        self.assertEqual(header["seq"], 7)
        self.assertEqual(header["t_ms"], 1234)
        self.assertEqual(header["fps"], 14.8)
        self.assertEqual(header["dropped"], 3)
        self.assertEqual((header["cols"], header["rows"]), (160, 90))
        self.assertEqual(header["depth_len"], 160 * 90 * 2)
        self.assertEqual(header["rgb_len"], 160 * 90 * 3)
        payload = data[8 + header_len :]
        self.assertEqual(len(payload), header["depth_len"] + header["rgb_len"])
        depth = np.frombuffer(payload[: header["depth_len"]], dtype="<u2").reshape(90, 160)
        rgb = np.frombuffer(payload[header["depth_len"] :], dtype=np.uint8).reshape(90, 160, 3)
        np.testing.assert_array_equal(depth, self.depth)
        np.testing.assert_array_equal(rgb, self.rgb)

    def test_header_padding_is_spaces(self):
        data = packets.encode_packet(
            seq=1, t_ms=0, fps=15.0, dropped=0, depth=self.depth, rgb=self.rgb
        )
        (header_len,) = struct.unpack("<I", data[4:8])
        raw = data[8 : 8 + header_len]
        self.assertEqual(raw.rstrip(b" ").count(b" "), 0)
        self.assertEqual(header_len - len(raw.rstrip(b" ")), (-header_len) % 4)
        self.assertTrue(raw.rstrip(b" ").endswith(b"}"))

    def test_depth_offset_is_aligned(self):
        data = packets.encode_packet(
            seq=0, t_ms=0, fps=0.0, dropped=0, depth=self.depth, rgb=self.rgb
        )
        (header_len,) = struct.unpack("<I", data[4:8])
        self.assertEqual((8 + header_len) % 4, 0)

    def test_validates_arrays(self):
        with self.assertRaises(ValueError):
            packets.encode_packet(
                seq=0,
                t_ms=0,
                fps=0.0,
                dropped=0,
                depth=np.zeros((90, 160), dtype=np.float32),
                rgb=self.rgb,
            )
        with self.assertRaises(ValueError):
            packets.encode_packet(
                seq=0,
                t_ms=0,
                fps=0.0,
                dropped=0,
                depth=self.depth,
                rgb=np.zeros((90, 160, 4), dtype=np.uint8),
            )


if __name__ == "__main__":
    unittest.main()

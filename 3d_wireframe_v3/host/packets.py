"""W3D2 wireframe packet format and host-side cell processor.

Layout: ``b"W3D2" | <uint32 LE header length> | JSON header | depth | rgb``.
The JSON header is space-padded to a 4-byte multiple, so the depth payload is
uint16-aligned. Depth is row-major little-endian millimetres, 160x90; RGB is
row-major 160x90x3 bytes.

The processor reduces each 4x4 source cell to one median depth (excluding
zeros), rejects cells whose nonzero spread exceeds 100 mm, holds missing cells
for configured frames, and reports per-frame aggregate counts in the header.
"""

from dataclasses import dataclass
import json
import math
import struct

import numpy as np

SRC_W = 640
SRC_H = 360
GRID_W = 160
GRID_H = 90
SAMPLE_STRIDE = 4

MAGIC = b"W3D2"
PROTOCOL = 2

DEPTH_BPP = 2
RGB_BPP = 3
DEPTH_LEN = GRID_W * GRID_H * DEPTH_BPP
RGB_LEN = GRID_W * GRID_H * RGB_BPP
CELL_SAMPLES = SAMPLE_STRIDE * SAMPLE_STRIDE
FRESH_MIN_SAMPLES = 4
SPREAD_LIMIT_MM = 100


@dataclass(frozen=True)
class FrameView:
    """Raw frame bytes plus width, height, and row stride."""

    data: object
    width: int
    height: int
    stride_bytes: int


@dataclass(frozen=True)
class PacketMeta:
    seq: int
    t_ms: int
    fps: float
    dropped: int
    sync_skew_us: int


@dataclass(frozen=True)
class CellCounts:
    fresh_cells: int = 0
    held_cells: int = 0
    edge_rejected_cells: int = 0
    sparse_cells: int = 0


class PacketError(ValueError):
    """Invalid frame dimensions, row stride, or storage length."""


def _byte_view(value, name):
    try:
        view = memoryview(value)
        if view.ndim != 1 or view.format != "B":
            view = view.cast("B")
        return view
    except (TypeError, ValueError):
        try:
            array = np.ascontiguousarray(value, dtype=np.uint8)
        except Exception as exc:
            raise PacketError(f"{name}: data is not a byte buffer") from exc
        return memoryview(array).cast("B")


def _validate_view(stream, view, expected_width, expected_height, bpp):
    width = int(view.width)
    height = int(view.height)
    stride = int(view.stride_bytes)
    if width != expected_width or height != expected_height:
        raise PacketError(
            f"{stream}: observed {width}x{height}; "
            f"expected {expected_width}x{expected_height}"
        )
    row_bytes = expected_width * bpp
    if stride < row_bytes:
        raise PacketError(
            f"{stream}: stride {stride} bytes is smaller than the minimum "
            f"{row_bytes}"
        )
    needed = stride * (expected_height - 1) + row_bytes
    raw = _byte_view(view.data, stream)
    if raw.nbytes < needed:
        raise PacketError(
            f"{stream}: storage has {raw.nbytes} bytes; needs at least {needed}"
        )
    return raw, needed


def _round_fps(fps):
    value = float(fps)
    if value >= 0:
        return math.floor(value * 10.0 + 0.5) / 10.0
    return -math.floor(-value * 10.0 + 0.5) / 10.0


class WireframeProcessor:
    """Stateful 4x4 cell reduction with validity hold and W3D2 encoding."""

    def __init__(self):
        cells = GRID_W * GRID_H
        self._present = np.zeros(cells, dtype=bool)
        self._streak = np.zeros(cells, dtype=np.uint8)
        self._stored_depth = np.zeros(cells, dtype=np.uint16)
        self._hold = None

    def reset(self):
        self._present.fill(False)
        self._streak.fill(0)
        self._stored_depth.fill(0)
        self._hold = None

    def process(self, meta, hold, depth, rgb):
        hold = int(hold)
        if not 0 <= hold <= 255:
            raise PacketError(f"hold {hold} outside 0..255")
        depth_raw, depth_needed = _validate_view(
            "depth", depth, SRC_W, SRC_H, DEPTH_BPP
        )
        rgb_raw, rgb_needed = _validate_view(
            "rgb", rgb, GRID_W, GRID_H, RGB_BPP
        )

        if self._hold != hold:
            self.reset()
            self._hold = hold

        depth_bytes = np.frombuffer(depth_raw, dtype=np.uint8, count=depth_needed)
        # Read 4x4 cells directly from the strided source buffer. The last axis
        # holds the two little-endian bytes of each raw uint16 sample.
        sample_bytes = np.lib.stride_tricks.as_strided(
            depth_bytes,
            shape=(GRID_H, GRID_W, SAMPLE_STRIDE, SAMPLE_STRIDE, 2),
            strides=(
                SAMPLE_STRIDE * depth.stride_bytes,
                SAMPLE_STRIDE * DEPTH_BPP,
                depth.stride_bytes,
                DEPTH_BPP,
                1,
            ),
            writeable=False,
        )
        samples = (
            sample_bytes[..., 0].astype(np.uint16)
            | (sample_bytes[..., 1].astype(np.uint16) << 8)
        ).reshape(GRID_W * GRID_H, CELL_SAMPLES)

        counts = (samples != 0).sum(axis=-1, dtype=np.int16)
        sorted_samples = np.sort(samples, axis=-1)
        safe_counts = np.maximum(counts, 1)
        offsets = CELL_SAMPLES - safe_counts
        hi_index = offsets + safe_counts // 2
        lo_index = offsets + (safe_counts - 1) // 2
        hi = np.take_along_axis(sorted_samples, hi_index[:, None], axis=-1)[:, 0]
        lo = np.take_along_axis(sorted_samples, lo_index[:, None], axis=-1)[:, 0]
        medians = (
            (lo.astype(np.uint32) + hi.astype(np.uint32) + 1) // 2
        ).astype(np.uint16)
        min_sample = np.take_along_axis(
            sorted_samples, offsets[:, None], axis=-1
        )[:, 0]
        spread = sorted_samples[:, -1].astype(np.int32) - min_sample.astype(np.int32)

        fresh = (counts >= FRESH_MIN_SAMPLES) & (spread <= SPREAD_LIMIT_MM)
        edge_rejected = (counts >= FRESH_MIN_SAMPLES) & ~fresh
        sparse = (counts > 0) & (counts < FRESH_MIN_SAMPLES)

        emitted = np.zeros(GRID_W * GRID_H, dtype=np.uint16)
        self._present[fresh] = True
        self._streak[fresh] = 0
        self._stored_depth[fresh] = medians[fresh]
        emitted[fresh] = medians[fresh]

        self._present[edge_rejected] = False
        self._streak[edge_rejected] = 0
        self._stored_depth[edge_rejected] = 0

        nonfresh = ~(fresh | edge_rejected)
        can_hold = (
            nonfresh
            & self._present
            & (self._streak < hold)
        )
        emitted[can_hold] = self._stored_depth[can_hold]
        self._streak[can_hold] += 1
        dropped = nonfresh & ~can_hold
        self._present[dropped] = False
        self._streak[dropped] = 0
        self._stored_depth[dropped] = 0

        counts_summary = CellCounts(
            fresh_cells=int(fresh.sum()),
            held_cells=int(can_hold.sum()),
            edge_rejected_cells=int(edge_rejected.sum()),
            sparse_cells=int(sparse.sum()),
        )

        rgb_bytes = np.frombuffer(rgb_raw, dtype=np.uint8, count=rgb_needed)
        rgb_row_bytes = GRID_W * RGB_BPP
        rgb_rows = np.lib.stride_tricks.as_strided(
            rgb_bytes,
            shape=(GRID_H, rgb_row_bytes),
            strides=(rgb.stride_bytes, 1),
            writeable=False,
        )
        rgb_packed = np.ascontiguousarray(rgb_rows).tobytes()

        header = json.dumps(
            {
                "seq": int(meta.seq),
                "t_ms": int(meta.t_ms),
                "fps": _round_fps(meta.fps),
                "dropped": int(meta.dropped),
                "cols": GRID_W,
                "rows": GRID_H,
                "depth_len": DEPTH_LEN,
                "rgb_len": RGB_LEN,
                "sync_skew_us": int(meta.sync_skew_us),
                "fresh_cells": counts_summary.fresh_cells,
                "held_cells": counts_summary.held_cells,
                "edge_rejected_cells": counts_summary.edge_rejected_cells,
                "sparse_cells": counts_summary.sparse_cells,
            },
            separators=(",", ":"),
        ).encode("utf-8")
        header += b" " * (-len(header) % 4)
        depth_flat = np.ascontiguousarray(emitted).astype("<u2", copy=False)
        return (
            MAGIC
            + struct.pack("<I", len(header))
            + header
            + depth_flat.tobytes(order="C")
            + rgb_packed
        )

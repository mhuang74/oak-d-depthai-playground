"""Binary wireframe packet format shared with the browser page.

Layout: ``b"W3D1" | <uint32 LE header length> | JSON header | depth | rgb``.
The JSON header is space-padded to a 4-byte multiple, so the depth payload is
uint16-aligned. Depth is row-major little-endian millimetres, 160x90; RGB is
row-major 160x90x3 bytes.
"""

import json
import struct

import numpy as np

SRC_W = 640
SRC_H = 360
STRIDE = 4
GRID_W = 160
GRID_H = 90
MAGIC = b"W3D1"
PROTOCOL = 1

_DEPTH_SHAPE = (SRC_H, SRC_W)
_GRID_SHAPE = (GRID_H, GRID_W, 3)


def _require(what, value, shape, dtype):
    if not isinstance(value, np.ndarray):
        raise ValueError(
            f"{what}: observed type {type(value).__name__}; expected ndarray "
            f"shape {shape} dtype {np.dtype(dtype)}"
        )
    if value.shape != shape or value.dtype != np.dtype(dtype):
        raise ValueError(
            f"{what}: observed shape {value.shape} dtype {value.dtype}; "
            f"expected shape {shape} dtype {np.dtype(dtype)}"
        )


def sample_depth(depth):
    """Return the 4x4-subsampled depth grid, contiguous little-endian uint16."""
    _require("depth", depth, _DEPTH_SHAPE, np.uint16)
    return np.ascontiguousarray(depth[::STRIDE, ::STRIDE], dtype="<u2")


def as_rgb(rgb):
    """Return the RGB frame as a contiguous 160x90x3 uint8 array."""
    _require("rgb", rgb, _GRID_SHAPE, np.uint8)
    return np.ascontiguousarray(rgb)


def encode_packet(*, seq, t_ms, fps, dropped, depth, rgb):
    """Encode one wireframe packet from already-sampled depth and RGB arrays."""
    _require("depth", depth, (GRID_H, GRID_W), np.uint16)
    _require("rgb", rgb, _GRID_SHAPE, np.uint8)
    header = json.dumps(
        {
            "seq": int(seq),
            "t_ms": int(t_ms),
            "fps": round(float(fps), 1),
            "dropped": int(dropped),
            "cols": GRID_W,
            "rows": GRID_H,
            "depth_len": int(depth.nbytes),
            "rgb_len": int(rgb.nbytes),
        },
        separators=(",", ":"),
    ).encode("utf-8")
    header += b" " * (-len(header) % 4)
    return MAGIC + struct.pack("<I", len(header)) + header + depth.tobytes() + rgb.tobytes()

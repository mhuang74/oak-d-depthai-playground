"""DepthAI host node: synchronized depth/RGB pairing, cell reduction, W3D2 emission."""

import datetime
import threading
import time
from collections import deque

import depthai as dai

from packets import (
    GRID_H,
    GRID_W,
    SRC_H,
    SRC_W,
    FrameView,
    PacketMeta,
    WireframeProcessor,
)


class NodeDiagnostics:
    """Thread-safe last error reported by the host node."""

    def __init__(self):
        self._lock = threading.Lock()
        self._last_error = None

    @property
    def last_error(self):
        with self._lock:
            return self._last_error

    def set_error(self, message):
        with self._lock:
            self._last_error = message

    def clear(self):
        with self._lock:
            self._last_error = None


class PacketClock:
    """Trailing-one-second packet clock retained across device reconnects."""

    def __init__(self):
        self._lock = threading.Lock()
        self._seq = 0
        self._timestamps = deque()

    def emit(self, now=None):
        if now is None:
            now = time.monotonic()
        with self._lock:
            cutoff = now - 1.0
            while self._timestamps and self._timestamps[0] < cutoff:
                self._timestamps.popleft()
            self._timestamps.append(now)
            fps = float(len(self._timestamps))
            seq = self._seq
            self._seq += 1
            return seq, fps


def sequence_gap(previous, current):
    """Sequence-number gap contributed by one stream."""
    if current is None:
        return 0
    if previous is not None and current > previous:
        return current - previous - 1
    return 0


def timestamp_skew_us(depth_timestamp_ns, rgb_timestamp_ns):
    """Absolute host-timestamp skew in microseconds."""
    return abs(int(depth_timestamp_ns) - int(rgb_timestamp_ns)) // 1000


def _frame_timestamp_ns(frame):
    timestamp = frame.getTimestamp()
    if isinstance(timestamp, datetime.timedelta):
        return (
            (timestamp.days * 86400 + timestamp.seconds) * 1_000_000
            + timestamp.microseconds
        ) * 1000
    return int(round(float(timestamp) * 1_000_000_000))


def _frame_sequence(frame):
    try:
        return int(frame.getSequenceNum())
    except Exception:
        return None


def _frame_view(msg, name, width, height, frame_type):
    obs_w = int(msg.getWidth())
    obs_h = int(msg.getHeight())
    obs_type = msg.getType()
    if obs_w != width or obs_h != height or obs_type != frame_type:
        type_name = getattr(obs_type, "name", str(obs_type))
        expected_name = getattr(frame_type, "name", str(frame_type))
        raise ValueError(
            f"{name}: observed {obs_w}x{obs_h} {type_name}; "
            f"expected {width}x{height} {expected_name}"
        )
    data = msg.getData()
    return FrameView(
        data=data,
        width=obs_w,
        height=obs_h,
        stride_bytes=int(msg.getStride()),
    )


class WireframeNode(dai.node.HostNode):
    """HostNode pairing depth and RGB frames and emitting W3D2 packets."""

    def __init__(
        self,
        clock=None,
        enabled=None,
        stabilization_hold=None,
        diagnostics=None,
    ):
        super().__init__()
        self._clock = clock if clock is not None else PacketClock()
        self._enabled = enabled if enabled is not None else (lambda: True)
        self._stabilization_hold = (
            stabilization_hold
            if stabilization_hold is not None
            else (lambda: 2)
        )
        self._diagnostics = (
            diagnostics if diagnostics is not None else NodeDiagnostics()
        )
        self._processor = WireframeProcessor()
        self._started = time.monotonic()
        self._last_depth_seq = None
        self._last_rgb_seq = None

    def build(self, depth_output, rgb_output, *, sync_on_device=True):
        self.link_args(depth_output, rgb_output)
        if sync_on_device:
            self.runSyncingOnDevice()
        else:
            self.runSyncingOnHost()
        for _, input_socket in self.inputs.items():
            input_socket.setBlocking(False)
            input_socket.setMaxSize(1)
        return self

    def _update_baseline(self, attr, current):
        previous = getattr(self, attr)
        gap = sequence_gap(previous, current)
        setattr(self, attr, current)
        return gap

    def _reset_baselines(self):
        self._last_depth_seq = None
        self._last_rgb_seq = None

    def _process_enabled(self, depth, rgb):
        depth_view = _frame_view(
            depth, "depth", SRC_W, SRC_H, dai.ImgFrame.Type.RAW16
        )
        rgb_view = _frame_view(
            rgb, "rgb", GRID_W, GRID_H, dai.ImgFrame.Type.RGB888i
        )

        depth_ns = _frame_timestamp_ns(depth)
        rgb_ns = _frame_timestamp_ns(rgb)
        sync_skew_us = timestamp_skew_us(depth_ns, rgb_ns)

        depth_dropped = self._update_baseline(
            "_last_depth_seq", _frame_sequence(depth)
        )
        rgb_dropped = self._update_baseline(
            "_last_rgb_seq", _frame_sequence(rgb)
        )

        hold = int(self._stabilization_hold())
        now = time.monotonic()
        seq, fps = self._clock.emit(now)
        meta = PacketMeta(
            seq=seq,
            t_ms=int((now - self._started) * 1000),
            fps=fps,
            dropped=depth_dropped + rgb_dropped,
            sync_skew_us=sync_skew_us,
        )
        packet = self._processor.process(meta, hold, depth_view, rgb_view)
        buffer = dai.Buffer()
        buffer.setData(packet)
        return buffer

    def process(self, depth, rgb):
        if not self._enabled():
            self._processor.reset()
            self._reset_baselines()
            return None
        try:
            buffer = self._process_enabled(depth, rgb)
        except Exception as exc:
            message = str(exc) or type(exc).__name__
            if not isinstance(exc, ValueError):
                message = f"{type(exc).__name__}: {message}"
            self._diagnostics.set_error(message)
            return None
        self._diagnostics.clear()
        return buffer

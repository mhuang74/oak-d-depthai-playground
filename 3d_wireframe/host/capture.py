"""Capture service: own the RVC2, sample depth/RGB, publish wireframe packets."""

import asyncio
import queue
import threading
import time
from collections import deque
from dataclasses import asdict, dataclass, field

import depthai as dai

from packets import GRID_H, GRID_W, as_rgb, encode_packet, sample_depth
from pipeline import (
    PERSISTENCY_MAP,
    SRC_H,
    SRC_W,
    apply_stereo_filter_config,
    build_pipeline,
)

GRID = {"cols": GRID_W, "rows": GRID_H, "stride": 4, "src_w": SRC_W, "src_h": SRC_H}

MEDIAN_MAP = {
    "MEDIAN_OFF": dai.MedianFilter.MEDIAN_OFF,
    "KERNEL_3x3": dai.MedianFilter.KERNEL_3x3,
    "KERNEL_5x5": dai.MedianFilter.KERNEL_5x5,
    "KERNEL_7x7": dai.MedianFilter.KERNEL_7x7,
}

@dataclass(frozen=True)
class TemporalConfig:
    enabled: bool = True
    persistency: str = "VALID_2_IN_LAST_4"
    alpha: float = 0.4
    delta: int = 0


@dataclass(frozen=True)
class SpatialConfig:
    enabled: bool = False
    hole_filling_radius: int = 2
    alpha: float = 0.5
    delta: int = 0
    num_iterations: int = 1


@dataclass(frozen=True)
class DepthConfig:
    confidence: int = 200
    median: str = "KERNEL_7x7"
    speckle: bool = True
    temporal: TemporalConfig = field(default_factory=TemporalConfig)
    spatial: SpatialConfig = field(default_factory=SpatialConfig)


@dataclass(frozen=True)
class DeviceInfo:
    name: str
    mxid: str
    usb: str
    depthai: str
    cameras: tuple
    intrinsics: dict


def _finite_float(value, default):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return default
    value = float(value)
    if value != value or value in (float("inf"), float("-inf")):
        return default
    return value


def _clamp_number(value, lo, hi, default, *, truncate=False):
    number = _finite_float(value, None)
    if number is None:
        return default
    if truncate:
        number = float(int(number))
    return min(hi, max(lo, number))


def _clamp_int(value, lo, hi, default):
    number = _clamp_number(value, lo, hi, default, truncate=True)
    return int(number)


def _normalize_bool(value, default):
    return value if isinstance(value, bool) else default


def normalize_temporal(value) -> TemporalConfig:
    if not isinstance(value, dict):
        return TemporalConfig()
    enabled = _normalize_bool(value.get("enabled", True), True)
    persistency = value.get("persistency", "VALID_2_IN_LAST_4")
    if not isinstance(persistency, str) or persistency not in PERSISTENCY_MAP:
        persistency = "VALID_2_IN_LAST_4"
    alpha = _clamp_number(value.get("alpha", 0.4), 0.1, 1.0, 0.4)
    delta = _clamp_int(value.get("delta", 0), 0, 100, 0)
    return TemporalConfig(
        enabled=enabled,
        persistency=persistency,
        alpha=alpha,
        delta=delta,
    )


def normalize_spatial(value) -> SpatialConfig:
    if not isinstance(value, dict):
        return SpatialConfig()
    enabled = _normalize_bool(value.get("enabled", False), False)
    radius = _clamp_int(value.get("hole_filling_radius", 2), 0, 5, 2)
    alpha = _clamp_number(value.get("alpha", 0.5), 0.1, 1.0, 0.5)
    delta = _clamp_int(value.get("delta", 0), 0, 100, 0)
    iterations = _clamp_int(value.get("num_iterations", 1), 1, 5, 1)
    return SpatialConfig(
        enabled=enabled,
        hole_filling_radius=radius,
        alpha=alpha,
        delta=delta,
        num_iterations=iterations,
    )


def normalize_depth_config(
    confidence=200,
    median="KERNEL_7x7",
    speckle=True,
    temporal=None,
    spatial=None,
) -> DepthConfig:
    value = _clamp_int(confidence, 0, 255, 200)
    if not isinstance(median, str) or median not in MEDIAN_MAP:
        median = "KERNEL_7x7"
    speckle = _normalize_bool(speckle, True)
    return DepthConfig(
        confidence=value,
        median=median,
        speckle=speckle,
        temporal=normalize_temporal(temporal),
        spatial=normalize_spatial(spatial),
    )


def merge_depth_config(
    current: DepthConfig,
    *,
    confidence=None,
    median=None,
    speckle=None,
    temporal=None,
    spatial=None,
) -> DepthConfig:
    return DepthConfig(
        confidence=(
            current.confidence
            if confidence is None
            else _clamp_int(confidence, 0, 255, 200)
        ),
        median=(
            current.median
            if median is None
            else (median if isinstance(median, str) and median in MEDIAN_MAP else "KERNEL_7x7")
        ),
        speckle=(
            current.speckle if speckle is None else _normalize_bool(speckle, True)
        ),
        temporal=(
            current.temporal
            if temporal is None
            else _merge_temporal(current.temporal, temporal)
        ),
        spatial=(
            current.spatial
            if spatial is None
            else _merge_spatial(current.spatial, spatial)
        ),
    )


def _merge_field(obj, key, current):
    if key not in obj or obj[key] is None:
        return current
    return obj[key]


def _merge_temporal(current: TemporalConfig, value) -> TemporalConfig:
    if not isinstance(value, dict):
        return TemporalConfig()
    enabled = _normalize_bool(_merge_field(value, "enabled", current.enabled), True)
    persistency = _merge_field(value, "persistency", current.persistency)
    if not isinstance(persistency, str) or persistency not in PERSISTENCY_MAP:
        persistency = "VALID_2_IN_LAST_4"
    alpha = _clamp_number(
        _merge_field(value, "alpha", current.alpha), 0.1, 1.0, 0.4
    )
    delta = _clamp_int(_merge_field(value, "delta", current.delta), 0, 100, 0)
    return TemporalConfig(
        enabled=enabled,
        persistency=persistency,
        alpha=alpha,
        delta=delta,
    )


def _merge_spatial(current: SpatialConfig, value) -> SpatialConfig:
    if not isinstance(value, dict):
        return SpatialConfig()
    enabled = _normalize_bool(_merge_field(value, "enabled", current.enabled), False)
    radius = _clamp_int(
        _merge_field(value, "hole_filling_radius", current.hole_filling_radius),
        0,
        5,
        2,
    )
    alpha = _clamp_number(
        _merge_field(value, "alpha", current.alpha), 0.1, 1.0, 0.5
    )
    delta = _clamp_int(_merge_field(value, "delta", current.delta), 0, 100, 0)
    iterations = _clamp_int(
        _merge_field(value, "num_iterations", current.num_iterations), 1, 5, 1
    )
    return SpatialConfig(
        enabled=enabled,
        hole_filling_radius=radius,
        alpha=alpha,
        delta=delta,
        num_iterations=iterations,
    )


class LatestHub:
    """Fan-out of the newest item to every subscriber; slow subscribers drop."""

    def __init__(self, loop, maxsize=1):
        self._loop = loop
        self._maxsize = maxsize
        self._queues = set()
        self._subscribers = 0

    def subscribe(self) -> asyncio.Queue:
        q = asyncio.Queue(maxsize=self._maxsize)
        self._queues.add(q)
        self._subscribers += 1
        return q

    def unsubscribe(self, q) -> None:
        if q in self._queues:
            self._queues.discard(q)
            self._subscribers -= 1

    @property
    def subscriber_count(self) -> int:
        return self._subscribers

    def publish(self, data: bytes) -> None:
        if self._subscribers == 0:
            return
        try:
            self._loop.call_soon_threadsafe(self._put, data)
        except RuntimeError:
            pass

    def _put(self, data: bytes) -> None:
        for q in tuple(self._queues):
            if q.full():
                try:
                    q.get_nowait()
                except asyncio.QueueEmpty:
                    pass
            try:
                q.put_nowait(data)
            except asyncio.QueueFull:
                pass


class _Reconnect(Exception):
    pass


class CaptureService:
    def __init__(self, fps=15):
        self.fps = fps
        self.frames = None
        self.preview = None
        self._stop = threading.Event()
        self._reconnect = threading.Event()
        self._thread = None
        self._loop = None
        self._lock = threading.Lock()
        self._state = "starting"
        self._error = None
        self._frame_error = None
        self._device = None
        self._depth_config = DepthConfig()
        self._frames_sent = 0
        self._timestamps = deque()
        self._commands = queue.Queue(maxsize=16)
        self._seq = 0

    def start(self, loop):
        self._loop = loop
        self.frames = LatestHub(loop, maxsize=1)
        self.preview = LatestHub(loop, maxsize=1)
        self._thread = threading.Thread(target=self._run, name="oak-capture", daemon=True)
        self._thread.start()

    def status(self):
        with self._lock:
            self._prune_timestamps()
            return {
                "state": self._state,
                "error": self._error,
                "frame_error": self._frame_error,
                "device": asdict(self._device) if self._device else None,
                "intrinsics": self._device.intrinsics if self._device else None,
                "grid": dict(GRID),
                "depth_config": asdict(self._depth_config),
                "frames_sent": self._frames_sent,
                "fps": float(len(self._timestamps)),
                "subscribers": self.frames.subscriber_count if self.frames else 0,
                "preview_subscribers": self.preview.subscriber_count if self.preview else 0,
            }

    def hello(self):
        return {"type": "hello", "protocol": 1, **self.status()}

    def health(self):
        return self.status()

    def set_depth_config(
        self,
        *,
        confidence=None,
        median=None,
        speckle=None,
        temporal=None,
        spatial=None,
    ):
        with self._lock:
            current = self._depth_config
        cfg = merge_depth_config(
            current,
            confidence=confidence,
            median=median,
            speckle=speckle,
            temporal=temporal,
            spatial=spatial,
        )
        with self._lock:
            self._depth_config = cfg
        try:
            self._commands.put_nowait(cfg)
        except queue.Full:
            try:
                self._commands.get_nowait()
            except queue.Empty:
                pass
            try:
                self._commands.put_nowait(cfg)
            except queue.Full:
                pass
        return cfg

    def request_reconnect(self):
        self._reconnect.set()
        with self._lock:
            self._state = "reconnecting"
            self._error = None
            self._frame_error = None
            self._device = None

    def stop(self):
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout=5)

    # -- capture thread -------------------------------------------------

    @staticmethod
    def _log(message):
        print(message, flush=True)

    def _run(self):
        while not self._stop.is_set():
            device = None
            with self._lock:
                cfg = self._depth_config
            try:
                bundle = build_pipeline(self.fps, cfg)
                device = dai.Device(bundle.pipeline)
                info = self._device_info(device)
                with self._lock:
                    self._state = "running"
                    self._error = None
                    self._frame_error = None
                    self._device = info
                self._log(f"Connected: {info.name} | USB {info.usb}")
                self._log(f"grid {GRID_W}x{GRID_H} stride {GRID['stride']}")
                self._device_loop(device, bundle)
            except _Reconnect:
                with self._lock:
                    self._state = "reconnecting"
                    self._device = None
                self._log("reconnect requested")
            except Exception as exc:
                with self._lock:
                    self._state = "error"
                    self._error = f"{type(exc).__name__}: {exc}"
                    self._frame_error = None
                    self._device = None
                self._log(f"device error: {type(exc).__name__}: {exc}")
                self._stop.wait(2.0)
            finally:
                if device is not None:
                    try:
                        device.close()
                    except Exception:
                        pass

    def _device_info(self, device):
        k = device.readCalibration().getCameraIntrinsics(
            dai.CameraBoardSocket.CAM_A, SRC_W, SRC_H, keepAspectRatio=True
        )
        return DeviceInfo(
            name=str(device.getDeviceName()),
            mxid=str(device.getMxId()),
            usb=device.getUsbSpeed().name,
            depthai=dai.__version__,
            cameras=tuple(c.name for c in device.getConnectedCameras()),
            intrinsics={
                "fx": float(k[0][0]),
                "fy": float(k[1][1]),
                "cx": float(k[0][2]),
                "cy": float(k[1][2]),
            },
        )

    def _device_loop(self, device, bundle):
        depth_q = device.getOutputQueue("depth", 4, False)
        rgb_q = device.getOutputQueue("rgb", 4, False)
        preview_q = device.getOutputQueue("preview", 4, False)
        cfg_q = device.getInputQueue("stereo_cfg", 4, False)
        with self._lock:
            cfg = self._depth_config
        self._apply_depth_config(cfg_q, bundle.stereo, cfg)

        started = time.monotonic()
        last_frame_error_log = 0.0

        while not self._stop.is_set():
            if self._reconnect.is_set():
                self._reconnect.clear()
                raise _Reconnect()

            newest = None
            while True:
                try:
                    newest = self._commands.get_nowait()
                except queue.Empty:
                    break
            if newest is not None:
                with self._lock:
                    self._depth_config = newest
                self._apply_depth_config(cfg_q, bundle.stereo, newest)

            depth_msg, depth_dropped = self._drain(depth_q)
            rgb_msg, rgb_dropped = self._drain(rgb_q)
            preview_msg, _ = self._drain(preview_q)

            if (
                self.frames is not None
                and self.frames.subscriber_count > 0
                and depth_msg is not None
                and rgb_msg is not None
            ):
                seq = self._seq
                t_ms = int((time.monotonic() - started) * 1000)
                fps = self._sent_fps()
                try:
                    depth_grid = sample_depth(depth_msg.getFrame())
                    rgb_grid = as_rgb(rgb_msg.getFrame())
                    packet = encode_packet(
                        seq=seq,
                        t_ms=t_ms,
                        fps=fps,
                        dropped=depth_dropped + rgb_dropped,
                        depth=depth_grid,
                        rgb=rgb_grid,
                    )
                except ValueError as exc:
                    with self._lock:
                        self._frame_error = str(exc)
                    now = time.monotonic()
                    if now - last_frame_error_log >= 1.0:
                        last_frame_error_log = now
                        self._log(f"frame error: {exc}")
                else:
                    self.frames.publish(packet)
                    with self._lock:
                        self._frames_sent += 1
                        self._timestamps.append(time.monotonic())
                        self._seq = seq + 1
                        self._frame_error = None

            if (
                self.preview is not None
                and self.preview.subscriber_count > 0
                and preview_msg is not None
            ):
                self.preview.publish(bytes(preview_msg.getData()))

            time.sleep(0.001)

    @staticmethod
    def _drain(q):
        last = None
        count = 0
        while True:
            msg = q.tryGet()
            if msg is None:
                break
            last = msg
            count += 1
        return last, max(0, count - 1)

    def _apply_depth_config(self, cfg_q, stereo, cfg):
        raw = stereo.initialConfig.get()
        apply_stereo_filter_config(raw, cfg)
        stereo.initialConfig.set(raw)
        msg = dai.StereoDepthConfig()
        msg.set(raw)
        msg.setConfidenceThreshold(cfg.confidence)
        msg.setMedianFilter(MEDIAN_MAP[cfg.median])
        try:
            cfg_q.send(msg)
        except Exception as exc:
            self._log(f"depth config send error: {type(exc).__name__}: {exc}")
            return
        self._log(
            "depth config: "
            f"confidence={cfg.confidence} median={cfg.median} speckle={cfg.speckle} "
            f"temporal_enabled={cfg.temporal.enabled} "
            f"persistency={cfg.temporal.persistency} "
            f"temporal_alpha={cfg.temporal.alpha} temporal_delta={cfg.temporal.delta} "
            f"spatial_enabled={cfg.spatial.enabled} "
            f"hole_filling_radius={cfg.spatial.hole_filling_radius} "
            f"spatial_alpha={cfg.spatial.alpha} spatial_delta={cfg.spatial.delta} "
            f"spatial_iterations={cfg.spatial.num_iterations}"
        )

    def _prune_timestamps(self):
        cutoff = time.monotonic() - 1.0
        while self._timestamps and self._timestamps[0] < cutoff:
            self._timestamps.popleft()

    def _sent_fps(self):
        with self._lock:
            self._prune_timestamps()
            return float(len(self._timestamps))

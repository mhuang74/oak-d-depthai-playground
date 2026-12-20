"""Capture service: own the RVC2, sample depth/RGB, publish wireframe packets."""

import asyncio
import math
import queue
import threading
import time
from collections import deque
from dataclasses import asdict, dataclass, field

import depthai as dai
import numpy as np

from packets import GRID_H, GRID_W, SRC_H, SRC_W
from pipeline import (
    PERSISTENCY_MAP,
    apply_stereo_filter_config,
    build_pipeline,
    clone_stereo_config,
)
from wireframe_node import NodeDiagnostics, PacketClock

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


@dataclass(frozen=True)
class StabilizationConfig:
    validity_hold: int = 2


def _frame_bytes(msg):
    data = msg.getData()
    if isinstance(data, np.ndarray):
        return data.tobytes()
    return bytes(data)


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


def normalize_validity_hold(value, default=2) -> int:
    number = _finite_float(value, None)
    if number is None:
        return default
    if number >= 0:
        rounded = math.floor(number + 0.5)
    else:
        rounded = math.ceil(number - 0.5)
    return min(5, max(0, int(rounded)))


def merge_stabilization(
    current: StabilizationConfig, validity_hold=None
) -> StabilizationConfig:
    if validity_hold is None:
        return current
    return StabilizationConfig(
        validity_hold=normalize_validity_hold(validity_hold, 2)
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


class _PipelineSession:
    def __init__(
        self,
        *,
        bundle,
        device,
        device_info,
        host_q,
        preview_q,
        config_q,
        diagnostics,
    ):
        self.bundle = bundle
        self.pipeline = bundle.pipeline
        self.stereo = bundle.stereo
        self.align_mode = bundle.align_mode
        self.device = device
        self.device_info = device_info
        self.host_q = host_q
        self.preview_q = preview_q
        self.config_q = config_q
        self.diagnostics = diagnostics

    def teardown(self):
        pipeline = self.pipeline
        if pipeline is not None:
            try:
                pipeline.stop()
            except Exception as exc:
                CaptureService._log(
                    f"pipeline stop error: {type(exc).__name__}: {exc}"
                )
        # Drop queue/node references before discarding the pipeline.
        self.config_q = None
        self.preview_q = None
        self.host_q = None
        self.diagnostics = None
        self.stereo = None
        self.bundle = None
        self.pipeline = None
        pipeline = None
        device = self.device
        self.device = None
        _close_device_if_open(device)


def _discard_bundle(bundle):
    """Stop and discard a bundle that was not turned into a session."""
    pipeline = bundle.pipeline
    device = None
    try:
        device = pipeline.getDefaultDevice()
    except Exception:
        pass
    try:
        pipeline.stop()
    except Exception as exc:
        CaptureService._log(f"pipeline stop error: {type(exc).__name__}: {exc}")
    bundle = None
    pipeline = None
    _close_device_if_open(device)


def _close_device_if_open(device):
    """Close the device only if pipeline.stop() left it open.

    RVC2 reports a false crash when device.close() follows a pipeline.stop()
    that already closed the device.
    """
    if device is None:
        return
    try:
        if device.isClosed():
            return
    except Exception as exc:
        CaptureService._log(
            f"device close check error: {type(exc).__name__}: {exc}"
        )
        return
    try:
        device.close()
    except Exception as exc:
        CaptureService._log(
            f"device close error: {type(exc).__name__}: {exc}"
        )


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
        self._stabilization = StabilizationConfig()
        self._clock = PacketClock()
        self._frames_sent = 0
        self._timestamps = deque()
        self._commands = queue.Queue(maxsize=16)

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
                "stabilization": asdict(self._stabilization),
                "frames_sent": self._frames_sent,
                "fps": float(len(self._timestamps)),
                "subscribers": self.frames.subscriber_count if self.frames else 0,
                "preview_subscribers": self.preview.subscriber_count if self.preview else 0,
            }

    def hello(self):
        return {"type": "hello", "protocol": 2, **self.status()}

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

    def set_stabilization_config(self, *, validity_hold=None):
        with self._lock:
            current = self._stabilization
        cfg = merge_stabilization(current, validity_hold)
        with self._lock:
            self._stabilization = cfg
        self._log(f"stabilization config: validity_hold={cfg.validity_hold}")
        return cfg

    def _stabilization_hold(self):
        with self._lock:
            return self._stabilization.validity_hold

    def _frames_enabled(self):
        return self.frames is not None and self.frames.subscriber_count > 0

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
            session = None
            with self._lock:
                cfg = self._depth_config
            try:
                session = self._open_session(cfg)
                if self._stop.is_set():
                    return
                if self._reconnect.is_set():
                    self._reconnect.clear()
                    raise _Reconnect()
                info = session.device_info
                with self._lock:
                    self._state = "running"
                    self._error = None
                    self._frame_error = None
                    self._device = info
                self._log(
                    f"Connected: {info.name} | USB {info.usb} | "
                    f"align {session.align_mode}"
                )
                self._log(f"grid {GRID_W}x{GRID_H} stride {GRID['stride']}")
                self._device_loop(session)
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
                if session is not None:
                    session.teardown()

    def _open_session(self, cfg):
        diagnostics = NodeDiagnostics()
        try:
            bundle = build_pipeline(
                self.fps,
                cfg,
                align_mode="input_align",
                clock=self._clock,
                enabled=self._frames_enabled,
                stabilization_hold=self._stabilization_hold,
                diagnostics=diagnostics,
            )
            return self._start_bundle(bundle, diagnostics)
        except Exception as exc:
            self._log(
                "inputAlignTo pipeline failed "
                f"({type(exc).__name__}: {exc}); retrying once with "
                "stereo.setDepthAlign(CAM_A)"
            )
        diagnostics = NodeDiagnostics()
        bundle = build_pipeline(
            self.fps,
            cfg,
            align_mode="depth_align",
            clock=self._clock,
            enabled=self._frames_enabled,
            stabilization_hold=self._stabilization_hold,
            diagnostics=diagnostics,
        )
        return self._start_bundle(bundle, diagnostics)

    def _start_bundle(self, bundle, diagnostics):
        host_q = preview_q = config_q = None
        try:
            # v3 wires host queue bridges during build(); create every queue
            # on the node outputs/inputs before build() and start().
            host_q = bundle.wireframe.out.createOutputQueue(4, False)
            preview_q = bundle.encoder.bitstream.createOutputQueue(4, False)
            config_q = bundle.stereo.inputConfig.createInputQueue(4, False)
            bundle.pipeline.build()
            bundle.pipeline.start()
            device = bundle.pipeline.getDefaultDevice()
            info = self._device_info(device)
        except Exception:
            host_q = preview_q = config_q = None
            _discard_bundle(bundle)
            raise
        return _PipelineSession(
            bundle=bundle,
            device=device,
            device_info=info,
            host_q=host_q,
            preview_q=preview_q,
            config_q=config_q,
            diagnostics=diagnostics,
        )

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

    def _device_loop(self, session):
        host_q = session.host_q
        preview_q = session.preview_q
        cfg_q = session.config_q
        stereo = session.stereo
        diagnostics = session.diagnostics
        with self._lock:
            cfg = self._depth_config
        self._apply_depth_config(cfg_q, stereo, session.align_mode, cfg)

        last_frame_error_log = 0.0
        reported_frame_error = None
        watchdog_anchor = None

        def report_error(message, now):
            nonlocal last_frame_error_log, reported_frame_error
            if now - last_frame_error_log >= 1.0:
                last_frame_error_log = now
                self._log(f"frame error: {message}")
            if reported_frame_error != message:
                with self._lock:
                    self._frame_error = message
                    self._prune_timestamps()
                reported_frame_error = message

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
                self._apply_depth_config(
                    cfg_q, stereo, session.align_mode, newest
                )

            host_msg, _ = self._drain(host_q)
            preview_msg, _ = self._drain(preview_q)

            if (
                self.preview is not None
                and self.preview.subscriber_count > 0
                and preview_msg is not None
            ):
                self.preview.publish(_frame_bytes(preview_msg))

            enabled = self._frames_enabled()
            now = time.monotonic()
            if enabled:
                if watchdog_anchor is None:
                    watchdog_anchor = now
            else:
                watchdog_anchor = None

            if enabled and host_msg is not None:
                try:
                    data = host_msg.getData()
                    packet = (
                        data.tobytes()
                        if isinstance(data, np.ndarray)
                        else bytes(data)
                    )
                except Exception as exc:
                    report_error(
                        f"host buffer copy: {type(exc).__name__}: {exc}", now
                    )
                    watchdog_anchor = now
                else:
                    self.frames.publish(packet)
                    with self._lock:
                        self._frames_sent += 1
                        self._timestamps.append(now)
                        self._prune_timestamps()
                        self._frame_error = None
                    reported_frame_error = None
                    watchdog_anchor = now

            diagnostics_error = (
                diagnostics.last_error if diagnostics is not None else None
            )
            diagnostics_present = diagnostics_error is not None
            if diagnostics_error is not None:
                report_error(diagnostics_error, now)

            if (
                enabled
                and not diagnostics_present
                and watchdog_anchor is not None
                and now - watchdog_anchor >= 2.0
            ):
                report_error(
                    "no synchronized depth/RGB frames from host node for 2s",
                    now,
                )

            with self._lock:
                self._prune_timestamps()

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

    def _apply_depth_config(self, cfg_q, stereo, align_mode, cfg):
        msg = clone_stereo_config(stereo.initialConfig)
        apply_stereo_filter_config(msg, cfg)
        msg.setConfidenceThreshold(cfg.confidence)
        msg.setMedianFilter(MEDIAN_MAP[cfg.median])
        if align_mode == "input_align":
            # Effective depthAlign for inputAlignTo is CENTER; a runtime config
            # carrying AUTO is rejected and leaves the filters unapplied.
            msg.setDepthAlign(
                dai.StereoDepthConfig.AlgorithmControl.DepthAlign.CENTER
            )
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

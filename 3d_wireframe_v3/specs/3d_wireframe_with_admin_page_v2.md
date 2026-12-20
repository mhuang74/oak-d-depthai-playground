# OAK-D-IoT 3D wireframe — implementation plan (v2)

## Context

Build a host-side DepthAI program that turns the OAK-D-IoT-40 stereo depth map into an
interactive 3D wireframe, and a self-contained HTML page that enables/disables the
wireframe, tunes depth and rendering parameters, and exposes admin controls. The RVC2 is
owned over USB by the host; the ESP32/SPI firmware is not used. End state: `cd 3d_wireframe`,
run one Docker command, open `http://<tailscale-ip>:8081/`, and see a live orbitable
wireframe with color/depth previews.

The service is **published on `0.0.0.0:8081`** so it is reachable over Tailscale from
other tailnet devices. This is an explicit deployment requirement: `main.py` binds
`0.0.0.0` and the Docker runner publishes `0.0.0.0:8081:8081`. No authentication is
added; the page warns on startup and the WebSocket rejects cross-origin browser origins.
Do not expose 8081 on a public interface; Tailscale is the trust boundary.

Repo root is the directory containing `AGENTS.md`; all project paths below are relative to
it. New code goes in the empty `3d_wireframe/` directory.

## Approach

### 1. Project skeleton and runtime

Create:

```
3d_wireframe/
  README.md
  docs/adr/0001-host-side-ui.md
  host/
    main.py
    pipeline.py
    capture.py
    packets.py
    server.py
    requirements.txt
    static/index.html
    static/app.js
    static/style.css
    tests/test_packets.py
    tests/test_server.py
```

`host/requirements.txt` exactly:

```
depthai==2.30.0
numpy==1.26.4
aiohttp==3.12.15
```

`host/main.py`:

- `argparse` with:
  - `--host` default `0.0.0.0`.
  - `--port` default `8081`, type `int`, reject outside `1..65535`.
  - `--fps` default `15`, type `int`, clamp to `1..60`.
- Build `CaptureService(fps)`.
- `app = create_app(capture)`.
- `app.on_startup.append(lambda _: capture.start(asyncio.get_running_loop()))`.
- `app.on_cleanup.append(lambda _: capture.stop())`.
- Print `HTTP: http://<host>:<port>` with `flush=True` before serving.
- If `host` is not `127.0.0.1` or `::1`, print
  `WARNING: listening on all interfaces; the page has no authentication; expose only on a trusted network (Tailscale)` with
  `flush=True`.
- `web.run_app(app, host=host, port=port)`.
- Every log print in the project uses `print(..., flush=True)` or `python -u`; the runner
  also passes `-u`.

No Dockerfile. `README.md` uses the existing one-liner runner with
`-p 0.0.0.0:8081:8081` and `python -u main.py --host 0.0.0.0 --port 8081` (the container
process and the host publish both bind all interfaces so Tailscale peers can reach
`http://<tailscale-ip>:8081/`).

### 2. DepthAI pipeline (`host/pipeline.py`)

Constants: `SRC_W=640`, `SRC_H=360`, `GRID_W=160`, `GRID_H=90`, `STRIDE=4`,
`PREVIEW_QUALITY=70`.

`build_pipeline(fps: int = 15) -> PipelineBundle` returns a dataclass
`PipelineBundle(pipeline: dai.Pipeline, stereo: dai.node.StereoDepth)`. Create a fresh
pipeline per device open (reconnect-safe). Exact graph:

```python
p = dai.Pipeline()

cam = p.create(dai.node.ColorCamera)
cam.setBoardSocket(dai.CameraBoardSocket.CAM_A)
cam.setResolution(dai.ColorCameraProperties.SensorResolution.THE_1080_P)
cam.setVideoSize(SRC_W, SRC_H)
cam.setFps(fps)

left = p.create(dai.node.MonoCamera)
right = p.create(dai.node.MonoCamera)
left.setBoardSocket(dai.CameraBoardSocket.CAM_B)
right.setBoardSocket(dai.CameraBoardSocket.CAM_C)
for m in (left, right):
    m.setResolution(dai.MonoCameraProperties.SensorResolution.THE_400_P)
    m.setFps(fps)

stereo = p.create(dai.node.StereoDepth)
# The 2.30.0 constructor already applies PresetMode.HIGH_DENSITY (confidence 245,
# LR-check on). Do not call setDefaultProfilePreset(); that overload is deprecated.
stereo.setLeftRightCheck(True)          # required for RGB depth alignment
stereo.setSubpixel(True)
stereo.initialConfig.setSubpixelFractionalBits(3)   # median 7x7 is supported at 3 bits
stereo.initialConfig.setMedianFilter(dai.MedianFilter.KERNEL_7x7)
stereo.initialConfig.setConfidenceThreshold(200)
stereo.setDepthAlign(dai.CameraBoardSocket.CAM_A)
stereo.setOutputSize(SRC_W, SRC_H)      # valid only when aligning to RGB
stereo.setOutputKeepAspectRatio(True)
raw = stereo.initialConfig.get()        # RawStereoDepthConfig; must set() back
raw.postProcessing.decimationFilter.decimationFactor = 1
raw.postProcessing.speckleFilter.enable = False
raw.postProcessing.spatialFilter.enable = False
raw.postProcessing.temporalFilter.enable = False
raw.postProcessing.thresholdFilter.minRange = 200
raw.postProcessing.thresholdFilter.maxRange = 10000
stereo.initialConfig.set(raw)

enc = p.create(dai.node.VideoEncoder)
enc.setDefaultProfilePreset(fps, dai.VideoEncoderProperties.Profile.MJPEG)
enc.setQuality(PREVIEW_QUALITY)
enc.input.setBlocking(False)
enc.input.setQueueSize(1)

manip = p.create(dai.node.ImageManip)
manip.initialConfig.setResize(GRID_W, GRID_H)       # not the deprecated node setResize
manip.initialConfig.setFrameType(dai.ImgFrame.Type.RGB888i)
manip.setMaxOutputFrameSize(GRID_W * GRID_H * 3)
manip.inputImage.setBlocking(False)
manip.inputImage.setQueueSize(1)

cfg_in = p.create(dai.node.XLinkIn)
cfg_in.setStreamName("stereo_cfg")
cfg_in.out.link(stereo.inputConfig)

xout_depth = p.create(dai.node.XLinkOut)
xout_depth.setStreamName("depth")
xout_depth.input.setBlocking(False)
xout_depth.input.setQueueSize(1)

xout_rgb = p.create(dai.node.XLinkOut)
xout_rgb.setStreamName("rgb")
xout_rgb.input.setBlocking(False)
xout_rgb.input.setQueueSize(1)

xout_preview = p.create(dai.node.XLinkOut)
xout_preview.setStreamName("preview")
xout_preview.input.setBlocking(False)
xout_preview.input.setQueueSize(1)

stereo.depth.link(xout_depth.input)
manip.out.link(xout_rgb.input)
enc.bitstream.link(xout_preview.input)
left.out.link(stereo.left)
right.out.link(stereo.right)
cam.video.link(enc.input)
cam.video.link(manip.inputImage)
```

`dai.Device(pipeline)` starts the pipeline; never call `device.startPipeline()`.

Verified v2.30.0 facts this graph relies on:

- `ColorCamera.video` is NV12. `VideoEncoder` accepts only NV12/GRAY8 input; the graph
  above is valid. `ColorCamera.setInterleaved`/`setColorOrder` affect the preview output
  only and are intentionally not called.
- `ImageManip` accepts NV12 input and converts it to `RGB888i`; `getFrame()` then returns
  shape `(90, 160, 3)`.
- `StereoDepth.setOutputSize(w, h)` is applicable only when aligning to RGB; with
  `setDepthAlign(CAM_A)` the aligned depth is first 1920x1080 (16:9), then scaled to
  640x360. The scaling is uniform (1/3); there is **no padding and no side-margin
  fill**. Invalid depth pixels occur only where stereo had no valid match. Do not add
  margin compensation.
- `StereoDepthConfig.get()` returns `RawStereoDepthConfig`; `StereoDepthConfig.set(raw)`
  accepts it. `initialConfig.setSubpixelFractionalBits(3)` exists.
- `setLeftRightCheck(True)` is required for RGB depth alignment.
- `setSubpixelFractionalBits(3)` is the only subpixel precision compatible with the
  7x7 median filter; other precisions are not used.
- The depth output is RAW16 millimetres by default; `getFrame()` returns shape
  `(360, 640)`.

### 3. Capture service (`host/capture.py`)

Types:

```python
@dataclass(frozen=True)
class DepthConfig:
    confidence: int = 200
    median: str = "KERNEL_7x7"   # MEDIAN_OFF | KERNEL_3x3 | KERNEL_5x5 | KERNEL_7x7
    speckle: bool = False

@dataclass(frozen=True)
class DeviceInfo:
    name: str
    mxid: str
    usb: str
    depthai: str
    cameras: tuple[str, ...]
    intrinsics: dict[str, float]      # fx, fy, cx, cy for 640x360

GRID = {"cols": 160, "rows": 90, "stride": 4, "src_w": 640, "src_h": 360}
MEDIAN_MAP = {
    "MEDIAN_OFF": dai.MedianFilter.MEDIAN_OFF,
    "KERNEL_3x3": dai.MedianFilter.KERNEL_3x3,
    "KERNEL_5x5": dai.MedianFilter.KERNEL_5x5,
    "KERNEL_7x7": dai.MedianFilter.KERNEL_7x7,
}
```

`normalize_depth_config(confidence=200, median="KERNEL_7x7", speckle=False) -> DepthConfig`:

- `confidence`: accept int/float; on `TypeError`/`ValueError`, use `200`; clamp to
  `0..255`.
- `median`: if not a key of `MEDIAN_MAP`, use `"KERNEL_7x7"`.
- `speckle`: only a JSON `bool` is accepted; otherwise use `False`.

`LatestHub` (one instance for frames, one for preview):

```python
class LatestHub:
    def __init__(self, loop, maxsize=1):
        self._loop = loop
        self._maxsize = maxsize
        self._queues = set()
        self._subscribers = 0

    def subscribe(self) -> asyncio.Queue[bytes]:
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
```

`subscribe()` is called on the event loop. `unsubscribe()` is called on the event loop.
`subscriber_count` is an integer read from the capture thread. `publish()` is called from
the capture thread and never raises when the loop is closed. The queue bound is exactly
`1`; the publisher always drops the oldest queued item, so a slow WebSocket or MJPEG
client cannot grow memory.

`CaptureService(fps=15)`:

- Fields: `fps`, `frames` (`LatestHub | None`), `preview` (`LatestHub | None`), a
  `threading.Event` stop flag, the capture thread, the event loop, a
  `threading.Lock`, state string, `error` string or `None`, `frame_error` string or
  `None`, `DeviceInfo` or `None`, current `DepthConfig`, `frames_sent` int, a
  `collections.deque` of monotonic send timestamps, a bounded `queue.Queue` of
  `DepthConfig` (maxsize 16), a reconnect `threading.Event`, and a packet sequence int.
- Initial state is `"starting"`; initial config is `DepthConfig()`.
- `start(loop)`: store loop; create both hubs with `maxsize=1`; start a daemon
  `threading.Thread(target=self._run, name="oak-capture")`.
- `status()`: under the lock, prune the send-timestamp deque to the last 1.0 s, then
  return this exact JSON-safe dict:
  ```python
  {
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
  ```
- `hello()`: `{"type": "hello", "protocol": 1, **self.status()}`.
- `health()`: `self.status()`.
- `set_depth_config(*, confidence=None, median=None, speckle=None)`:
  - Under the lock, read the current config.
  - Merge: `None` means keep the current value.
  - `normalize_depth_config(...)`.
  - Under the lock, store and return the new config.
  - Enqueue it on the command queue; if full, drop the oldest and enqueue.
  - This is called from the event loop; the capture thread applies it.
- `request_reconnect()`: set the reconnect event; under the lock set
  `state="reconnecting"`, `error=None`, `frame_error=None`, `device=None`.
- `stop()`: set the stop event; join the thread with `timeout=5`.
- `_run()`:
  - Loop until stop.
  - Build a fresh pipeline; `bundle = build_pipeline(self.fps)`; `device = dai.Device(bundle.pipeline)`.
  - On success, under one lock acquisition set `state="running"`, `error=None`,
    `frame_error=None`, `device=<DeviceInfo>`; log `Connected: <name> | USB <speed>`
    and `grid 160x90 stride 4`.
  - Create the output queues `depth`, `rgb`, `preview` with
    `device.getOutputQueue(name, 4, False)` and the input queue `stereo_cfg` with
    `device.getInputQueue("stereo_cfg", 4, False)`.
  - Apply the current `DepthConfig` once, then call `_device_loop`.
  - Catch `_Reconnect` **before** the generic exception handler: set
    `state="reconnecting"`, clear device, log `reconnect requested`, close the device,
    and immediately retry (no 2 s error delay).
  - Catch any other `Exception`: set `state="error"` with
    `f"{type(exc).__name__}: {exc}"`, `frame_error=None`, `device=None`; log
    `device error: ...`; wait 2.0 s or until stop.
  - In `finally`, close the device if it exists.
  - Do **not** set `state="starting"` on every retry; `starting` is the initial state
    only. The no-device page therefore settles on `error`.
- `_device_info(device)`:
  - `k = device.readCalibration().getCameraIntrinsics(dai.CameraBoardSocket.CAM_A,
    SRC_W, SRC_H, keepAspectRatio=True)`.
  - `intrinsics = {"fx": float(k[0][0]), "fy": float(k[1][1]),
    "cx": float(k[0][2]), "cy": float(k[1][2])}`.
  - `name=str(device.getDeviceName())`, `mxid=str(device.getMxId())`,
    `usb=device.getUsbSpeed().name`, `depthai=dai.__version__`,
    `cameras=tuple(c.name for c in device.getConnectedCameras())`.
- `_device_loop(device, bundle)`:
  - Obtain the queues once.
  - Apply the current config once.
  - Each iteration, until stop:
    - If the reconnect event is set, clear it and raise `_Reconnect`.
    - Drain the command queue; keep only the newest config; apply it if present.
    - Drain each output queue with `tryGet()` until `None`, keeping the last message;
      count `n-1` dropped messages per queue.
    - If `self.frames.subscriber_count > 0` and both depth and RGB messages exist:
      - `depth_grid = sample_depth(depth.getFrame())`;
      - `rgb_grid = as_rgb(rgb.getFrame())`;
      - `packet = encode_packet(seq=..., t_ms=..., fps=..., dropped=...,
        depth=depth_grid, rgb=rgb_grid)`;
      - on success publish the packet, increment `frames_sent`, append the monotonic
        send time, clear `frame_error`;
      - on `ValueError` from shape/type validation set `frame_error` to the message and
        **skip this frame**; log at most once per second; do not close the device.
    - If `self.preview.subscriber_count > 0` and a preview message exists:
      `self.preview.publish(bytes(preview.getData()))`.
    - `time.sleep(0.001)`.
  - `dropped` in the packet is the sum of depth-queue and RGB-queue drops from this drain.
  - `fps` in the packet is the service's sliding 1 s sent-packet rate.
  - `seq` increments only when a packet is published.
  - `t_ms` is milliseconds since the device loop started.
- `_apply_depth_config(cfg_q, stereo, cfg)`:
  ```python
  raw = stereo.initialConfig.get()
  raw.postProcessing.speckleFilter.enable = cfg.speckle
  msg = dai.StereoDepthConfig()
  msg.set(raw)
  msg.setConfidenceThreshold(cfg.confidence)
  msg.setMedianFilter(MEDIAN_MAP[cfg.median])
  try:
      cfg_q.send(msg)
  except Exception as exc:
      self._log(f"depth config send error: {type(exc).__name__}: {exc}")
  self._log(f"depth config: confidence={cfg.confidence} median={cfg.median} speckle={cfg.speckle}")
  ```
  Apply once on open and only when the config changes.
- Log lines (all flushed): `Connected: <name> | USB <speed>`, `grid 160x90 stride 4`,
  `depth config: ...`, `reconnect requested`, `device error: ...`,
  `frame error: ...` (rate-limited), `retrying in 2s` optional.

The snapshot lock makes `hello()`/`health()` consistent: a page never sees
`state="running"` with `device=null` because both are updated in one lock block.

### 4. Packet format and sampling (`host/packets.py`)

Exact constants: `SRC_W=640`, `SRC_H=360`, `STRIDE=4`, `GRID_W=160`, `GRID_H=90`,
`MAGIC=b"W3D1"`, `PROTOCOL=1`.

- `sample_depth(depth: np.ndarray) -> np.ndarray`: require shape `(360, 640)` and a
  `uint16` dtype; return
  `np.ascontiguousarray(depth[::4, ::4], dtype="<u2")`, shape `(90, 160)`,
  millimetres. On any other shape/dtype raise `ValueError` with both the observed and
  expected shape/dtype.
- `as_rgb(rgb: np.ndarray) -> np.ndarray`: require shape `(90, 160, 3)` and dtype
  `uint8`; return `np.ascontiguousarray(rgb)`. Raise `ValueError` otherwise.
- `encode_packet(*, seq: int, t_ms: int, fps: float, dropped: int, depth: np.ndarray,
  rgb: np.ndarray) -> bytes`:
  - Validate the two arrays with `sample_depth`/`as_rgb` contracts (the caller already
    passed them, so revalidate only shape/dtype cheaply).
  - Header JSON with compact separators:
    `{"seq":n,"t_ms":ms,"fps":14.8,"dropped":d,"cols":160,"rows":90,
      "depth_len":28800,"rgb_len":43200}`.
  - UTF-8 encode; pad with spaces (`b" "`) to a 4-byte multiple.
  - Return `MAGIC + struct.pack("<I", len(hdr)) + hdr + depth.tobytes() +
    rgb.tobytes()`. Depth starts at `8 + len(hdr)`, a 4-byte boundary.
- The page parses: magic, uint32 LE header length, JSON header, `cols*rows` uint16 LE
  depth values, then `rgb_len` RGB bytes. Row-major; depth value `0` is invalid.

### 5. HTTP and WebSocket server (`host/server.py`)

`create_app(capture) -> web.Application` with these exact routes, in this order:

| Route | Behavior |
| --- | --- |
| `GET /ws` | WebSocket; 403 for a cross-origin browser `Origin`; hello on connect; binary packets after `enable`; JSON commands |
| `GET /preview.mjpg` | `multipart/x-mixed-replace; boundary=frame`, `Cache-Control: no-store`; latest preview JPEG only |
| `GET /healthz` | `capture.health()` JSON, `Cache-Control: no-store` |
| `GET /` | `host/static/index.html` |
| `GET /app.js` | `host/static/app.js` |
| `GET /style.css` | `host/static/style.css` |

Static files are served with `web.FileResponse(STATIC / name,
headers={"Cache-Control": "no-cache"})`; `STATIC = Path(__file__).parent / "static"`.
The three explicit routes are required; do not rely on a single `/` handler.

`_origin_ok(origin, host)`:

- `origin is None` → allow (non-browser clients; the service is on a trusted Tailscale
  network).
- Parse with `urllib.parse.urlsplit`; require scheme `http` or `https` and
  `parts.netloc.lower() == host.lower()`. Otherwise reject.
- This blocks a browser page on another origin from opening the camera WebSocket.
  `request.host` includes the port; `Origin` netloc includes it too.

WebSocket handler:

1. Check `_origin_ok` **before** `prepare`; on failure return
   `web.Response(status=403, text="forbidden origin\n")`.
2. `ws = web.WebSocketResponse(heartbeat=30)`; `await ws.prepare(request)`.
3. Send `json.dumps(capture.hello())` as a text message.
4. `frame_q = None`, `sender = None`; the server starts **unsubscribed**.
5. Sender task:
   ```python
   async def send_frames(q):
       try:
           while True:
               packet = await q.get()
               await ws.send_bytes(packet)
       except asyncio.CancelledError:
           raise
       except Exception:
           await ws.close()
   ```
6. Read text commands:
   - `{"type":"enable","value":true|false}`:
     - `true` and not subscribed: `frame_q = capture.frames.subscribe()`;
       `sender = asyncio.create_task(send_frames(frame_q))`.
     - `false` and subscribed: unsubscribe; cancel and await the sender with
       `contextlib.suppress(asyncio.CancelledError)`; set both to `None`.
     - Any non-bool `value`: ignore.
   - `{"type":"depth_config","confidence":...,"median":...,"speckle":...}`:
     `capture.set_depth_config(confidence=..., median=..., speckle=...)`.
     Missing fields are `None` and mean "keep current"; the capture service merges.
   - `{"type":"reconnect"}`: `capture.request_reconnect()`.
   - Invalid JSON, a non-object, or an unknown type: log and ignore; never close.
7. On exit (close/error), unsubscribe and cancel/await the sender.
8. No concurrent WebSocket writes: hello is sent before the sender starts; only the
   sender writes binary frames; config sync uses HTTP `/healthz`, not WS pushes.

MJPEG handler:

- `resp = web.StreamResponse(headers={"Content-Type":
  "multipart/x-mixed-replace; boundary=frame", "Cache-Control": "no-store"})`;
  `await resp.prepare(request)`.
- `q = capture.preview.subscribe()`; loop:
  - `jpg = await q.get()`;
  - write `--frame\r\nContent-Type: image/jpeg\r\nContent-Length: N\r\n\r\n`;
  - write the JPEG bytes; write `\r\n`; `await resp.drain()`.
- `except (ConnectionResetError, asyncio.CancelledError): pass`.
- `finally`: unsubscribe; `await resp.write_eof()` with `contextlib.suppress(Exception)`.
- The preview queue is bounded to 1; a slow client drops frames instead of growing
  memory.
- The page closes the `<img>` stream when `Show previews` is off, so
  `preview_subscribers` returns to 0 and the capture loop stops publishing previews.

`/healthz`: `web.json_response(capture.health(), headers={"Cache-Control": "no-store"})`.

One global depth config and one global frame stream; `enabled` is per page. A page
adopts the server's depth config from `hello` and `/healthz`; it does not overwrite it on
connect. A user change is sent once; all pages observe the new config through the 1 s
health poll and update their controls. Last change wins.

No authentication. The service is published on `0.0.0.0:8081`; the page is reachable at
`http://<tailscale-ip>:8081/`. Tailscale is the trust boundary; do not expose the port on
a public interface.

### 6. Page layout and controls (`host/static/`)

Self-contained dark page, no external fonts, libraries, or CDN. Structure:

- Header: title `OAK-D-IoT 3D wireframe`, a wireframe on/off switch, state badge
  (`starting|running|error|reconnecting|offline`), `Fullscreen` button, `Controls`
  button.
- Main: `<canvas id="view">` fills the area; HUD overlay top-left
  (`state`, receive fps, render fps, vertices, links, depth coverage, dropped); inset
  previews bottom-left (color `<img id="color-preview">` and a 160x90 depth thumbnail
  canvas); drag/wheel/pinch orbit-zoom; `R` reset view, `Space` toggle, `F` fullscreen.
- Right panel (collapsible on narrow screens), with these controls and exact defaults:

| Control | Default | Range / values |
| --- | --- | --- |
| Enabled | `true` | on/off |
| Color mode | `depth` | `depth`, `rgb` |
| Colormap | `turbo` | `turbo`, `viridis`, `gray` |
| Line width | `1.0` | 0.25–4, step 0.25 |
| Line alpha | `0.85` | 0.1–1, step 0.05 |
| Show points | `false` | on/off |
| Point size | `1.5` | 1–4, step 0.5 |
| Background | `#0b0d10` | color input |
| Min depth | `300` mm | 0–10000, step 10 |
| Max depth | `5000` mm | 100–15000, step 10 |
| Grid columns | `96` | 32–160, step 1; rows = `max(2, round(cols*90/160))` |
| Discontinuity | `100` mm | 0–2000, step 5 |
| Max link length | `600` mm | 0–5000, step 10 |
| Smoothing | `0` | 0–0.9, step 0.05 |
| FOV | `55`° | 20–90 |
| Auto-rotate | `false` | on/off |
| Auto-rotate speed | `0.35` rad/s | 0.05–1.5 |
| Render FPS cap | `15` | 1–30 (limits packet-driven geometry rebuilds; interactive draws use rAF) |
| Show previews | `true` | on/off |
| Depth confidence | `200` | 0–255 (0 strict, 255 permissive) |
| Depth median | `KERNEL_7x7` | `MEDIAN_OFF`, `KERNEL_3x3`, `KERNEL_5x5`, `KERNEL_7x7`; labels Off/3x3/5x5/7x7 |
| Depth speckle | `false` | on/off |

Behavior:

- All controls show their numeric value next to the label; color shows its hex value.
- Changes apply live. Render-only parameters are client-side. Depth
  confidence/median/speckle changes are debounced 150 ms and sent as `depth_config`.
- Enforce `minDepth < maxDepth`: if the user moves min above max, set max = min; if max
  below min, set min = max; update both controls.
- Persist all parameters under `localStorage["oak3d.params"]`; merge with defaults and
  clamp on load; validate enum values. Wrap storage access in `try/catch`.
- Persist presets under `localStorage["oak3d.presets"]` as `{name: params}`. Preset UI:
  select, name text input, `Save`, `Load`, `Delete`, and `Reset all` (defaults, enabled
  true, send depth config).
- The page **does not send** the persisted depth config on connect. On `hello` and on
  each `/healthz` response it adopts `depth_config` from the server and updates the
  three depth controls (unless a depth control was edited within the last 500 ms), and
  stores it locally. A user edit sends once; health polling syncs all tabs.
- Snapshot group: `Save PNG` (`canvas.toBlob`, filename
  `wireframe-<ISO with ':' and '.' replaced by '-'>.png`; the canvas is filled with the
  background color first, so the PNG is not transparent) and `Export PLY` (ASCII PLY of
  the current valid vertices in camera coordinates, metres, `x` right, `y` down, `z`
  forward, with source RGB; filename `pointcloud-<ISO>.ply`). If no vertex is valid,
  show a status message and do not download.
- Device group: name, MXID, USB speed, DepthAI version, connected cameras, grid; a
  `Reconnect` button sends `{"type":"reconnect"}`.
- `Show previews` off: remove `src` from the color `<img>` (closing the MJPEG request),
  hide both previews, and freeze the depth thumbnail; on: restore
  `/preview.mjpg?t=<Date.now()>` and show both.
- Keyboard shortcuts are ignored when the event target is an `input`, `select`,
  `textarea`, `button`, or `[contenteditable]`, and when a modifier key is held.
- No recording or log panel.

### 7. Page geometry and renderer (`host/static/app.js`)

- Connect to `ws://<location.host>/ws` (or `wss://` when the page is https); reconnect
  with 500 ms→5 s backoff. On **every** socket open send
  `{"type":"enable","value":params.enabled}`. Do not send `depth_config` on open.
- Poll `/healthz` every 1 s for state/error/device/depth config; if the fetch fails,
  show the UI-only badge `offline` with `server unreachable`. When health transitions to
  `running` and the current `hello` lacks intrinsics, close and reopen the WS exactly
  once per transition to refresh `hello`/intrinsics.
- On `hello`, check `protocol === 1`; apply state/device/grid/intrinsics/depth_config.
- Parse the binary packet exactly as in §4; reject a short/invalid packet (bad magic,
  header length, JSON, dimensions, depth/RGB lengths, total length). Keep the last
  valid packet.
- The page's vertex grid is the 160x90 source grid subsampled to `cols` and
  `rows = max(2, round(cols*90/160))` using index maps
  `round(i*(src-1)/(dst-1))`. Source pixel for grid cell `(i,j)` is
  `u = colIdx[i]*4`, `v = rowIdx[j]*4`.
- Depth validity: `z != 0` and `minDepthMm <= z <= maxDepthMm`. Optional EMA smoothing:
  `z = alpha*prev + (1-alpha)*z` for cells valid in both frames; reset the buffer when
  grid dimensions change or `smoothing == 0`.
- Deproject with the hello intrinsics:
  `x = (u-cx)*z/fx/1000`, `y = -(v-cy)*z/fy/1000` (renderer Y up), `z_m = z/1000`
  (metres). The **camera-coordinate** point is `(x, -y, z_m)` with Y down; use that for
  PLY.
- Links: keep right/down neighbour pairs when both endpoints are valid,
  `abs(z1-z2) <= discontinuityMm`, and `dist3d*1000 <= maxLinkMm`.
- View:
  - Orbit target is the mean of valid vertices (camera coordinates).
  - Initial and `Reset view`: target = mean; distance =
    `clamp(2.2 * median(z_m), 0.5, 20)`; yaw = 0; pitch = 0.35 rad.
  - Eye: `target + distance * [sin(yaw)*cos(pitch), -sin(pitch),
    -cos(yaw)*cos(pitch)]`.
  - `forward = normalize(target - eye)`;
    `right = normalize(cross(forward, [0,-1,0]))` (fallback `[1,0,0]` if degenerate);
    `up = cross(right, forward)`.
  - Drag adjusts yaw/pitch; pitch clamped to `±1.45` rad. Wheel/pinch multiplies
    distance, clamped to `0.3..50`. Auto-rotate adds `speed*dt` to yaw (dt clamped to
    0.1 s).
- Projection:
  - For each vertex, `v = p - eye`; `xCam = dot(v, right)`, `yCam = dot(v, up)`,
    `zCam = dot(v, forward)`.
  - Skip vertices/links with `zCam <= 0.05` (near).
  - `f = 0.5 * cssWidth / tan(fovH/2)`; `sx = cssWidth/2 + f*xCam/zCam`;
    `sy = cssHeight/2 - f*yCam/zCam`. Use CSS pixels; set the canvas backing size to
    `clientWidth*devicePixelRatio` and scale the 2D context by the DPR.
- Draw:
  - Fill the canvas with `params.background` before geometry; this makes `Save PNG`
    non-transparent.
  - Depth mode: bucket links by average camera Z into 32 buckets; draw far-to-near
    (bucket 31 to 0), one `Path2D`/`beginPath` per bucket; color from a 256-entry
    colormap at the bucket centre. `t = 1 - clamp((z-min)/(max-min), 0, 1)` (near warm,
    far cool).
  - RGB mode: bucket links by average camera Z into 16 depth buckets (far-to-near);
    within each depth bucket, quantize the averaged endpoint RGB to 4 levels per
    channel and draw one path per non-empty color bucket. This preserves depth order
    and bounds draw calls; do not create 4096 global color buckets.
  - Points: same depth/color bucketing; draw batched 1–4 px squares.
  - Line width/alpha apply to all links. HUD updates at 4 Hz.
- Render loop: `requestAnimationFrame` always runs. A new packet marks `geometryDirty`;
  geometry is rebuilt at most `renderFpsCap` times per second. Parameter changes mark
  `geometryDirty` (grid, min/max, discontinuity, max link, smoothing) or `drawDirty`
  (colormap, color mode, line width/alpha, points, background, FOV, auto-rotate);
  pointer/resize/auto-rotate mark `drawDirty`. Draw whenever `drawDirty` or a rebuild
  occurred. This keeps orbit/zoom/auto-rotate responsive when packets stall and avoids
  freezing on a static scene.
- Colormaps: `turbo(t)` and `viridis(t)` are 256-entry LUTs built once; `gray` is
  linear. Use the standard Turbo polynomial and the standard viridis anchor table
  interpolated to 256 entries; no external assets.
- Depth thumbnail: on each new packet while `Show previews` is on, draw the raw 160x90
  depth grid into a 192x108 canvas normalized by `minDepth`/`maxDepth` with the turbo
  LUT. When disabled, freeze at the last grid.
- Enabled off: send `enable:false`, clear the wireframe, draw `Wireframe off` on the
  canvas, keep the color preview, freeze the depth thumbnail. Enabled on: send
  `enable:true` and rebuild from the last packet.
- Status badge from `/healthz`; show `error`/`frame_error` text in the panel.
  `Reconnect` is available in every state.
- Guard all numeric inputs; never send NaN/Inf. HUD definitions:
  - receive fps: packets received in the last 1 s;
  - render fps: draws in the last 1 s;
  - vertices: valid sampled vertices in the last built geometry;
  - links: links after all filters;
  - depth coverage: valid sampled cells / `(cols*rows)`;
  - dropped: the last packet's `dropped` field.

### 8. Documentation

- `3d_wireframe/README.md`: what it is; hardware/USB and single-`dai.Device` constraint;
  the Docker run command with `-p 0.0.0.0:8081:8081` and
  `python -u main.py --host 0.0.0.0 --port 8081`; page usage at
  `http://<tailscale-ip>:8081/`; parameter table; endpoints (`/`, `/app.js`,
  `/style.css`, `/preview.mjpg`, `/ws`, `/healthz`); **Tailscale access**, no
  authentication, and the trusted-Tailscale warning; teardown
  (`docker rm -f oak-3d`); native venv fallback (`/usr/bin/python3 -m venv .venv`,
  `pip install -r host/requirements.txt`, `python host/main.py`) including the udev
  rule step from `jpeg_webserver/README.md`; note that the ESP32/SPI firmware is
  untouched and that the host must stay running for the pipeline to run.
- Append a `## 3D wireframe` section to root `CONTEXT.md` with these terms:
  **Depth map** (640x360 mm distances aligned to `CAM_A`; 0 invalid), **Capture** (one
  latest depth + RGB pairing), **Vertex grid** (the 160x90 lattice; the page subsamples
  it), **Wireframe** (valid vertices plus links pruned by the discontinuity threshold),
  **Wireframe packet** (one binary WebSocket message), **Color preview** (the host MJPEG
  feed, independent of the wireframe), **Enabled** (a page's subscription to wireframe
  packets), **Depth config** (runtime `StereoDepthConfig`; confidence, median, speckle).
  Each entry follows the existing `Term` / description / `_Avoid_` style and lists
  `Avoid: mesh, point cloud, feed, stream` where applicable. Do not reuse the existing
  **Frame** term for depth or wireframe data.
- `3d_wireframe/docs/adr/0001-host-side-ui.md` (accepted): the program runs on the host
  and the browser renders the wireframe; the ESP32 one-way SPI link and lack of a
  control channel make an ESP32-served page require firmware changes. Consequence: the
  page is available only while the host container and USB device are live; tuning is a
  WebSocket message; the ESP32 firmware is unchanged. The service is published on
  `0.0.0.0:8081` for Tailscale access; it has no authentication; Tailscale is the trust
  boundary; the WebSocket rejects cross-origin browser origins.

## Critical files & anchors

- `jpeg_webserver/host/main.py` — the working 2.30 ColorCamera → VideoEncoder(MJPEG)
  pipeline, `flush=True` logging, and `dai.Device` idiom to copy; keep the same
  container/device constraints. `ColorCamera.video` is NV12, which is what VideoEncoder
  requires.
- `jpeg_webserver/README.md` — verified Docker runner, udev/native fallback, teardown,
  and the no-auth precedent.
- `jpeg_webserver/main/http_server.cpp` — MJPEG boundary framing and latest-frame-wins
  policy to mirror in aiohttp.
- `AGENTS.md` — single-`dai.Device` rule, privileged `/dev/bus/usb` runner, stale
  pipeline warning, and the only-one-host constraint.
- `ARCHITECTURE.md` — depthai 2.30.0 version constraint, RVC2 peripheral-only
  deployment, stale-pipeline behavior, and the 4 cm baseline.

DepthAI v2.30.0 anchors verified against the installed wheel and the v2.30.0 source:
`StereoDepth.hpp` (`setOutputSize` only for RGB align; `setOutputKeepAspectRatio` crops
only when aspect ratios differ), `StereoDepthConfig.hpp` (`get()` returns
`RawStereoDepthConfig`; `set(raw)` accepts it; subpixel fractional bits), `ImageManip`
docs (NV12 input, RGB888i conversion), and
`CalibrationHandler.getCameraIntrinsics` (`keepAspectRatio=True` by default). The exact
graph in §2 was constructed successfully under `depthai==2.30.0.0` with no device.

## Verification

Run from the repo root.

1. **Syntax:** `python3 -m py_compile 3d_wireframe/host/*.py` succeeds.
2. **Unit tests** (no device):
   ```sh
   cd 3d_wireframe
   docker run --rm -v "$PWD/host":/app -w /app python:3.12-slim \
     bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
               && pip install --no-cache-dir -r requirements.txt \
               && python -m unittest discover -s tests -v'
   ```
   `tests/test_packets.py` covers:
   - `sample_depth` shape/value on a **uint16-safe** synthetic map, e.g.
     `depth = (np.arange(360*640, dtype=np.uint32).reshape(360,640) % 60000).astype(np.uint16)`;
     assert shape `(90,160)`, contiguous, dtype `uint16`, and
     `sampled[89,159] == depth[356,636]`. Do **not** use raw `np.arange` values
     (228476 wraps to 31868 under uint16).
   - rejection of wrong shapes/dtypes.
   - `as_rgb` shape/order/contiguity.
   - packet magic, 4-byte header alignment, parsed header lengths, depth/RGB payload
     round-trip.
   `tests/test_server.py` uses `aiohttp.test_utils` and a fake capture (hubs, status,
   set_depth_config, request_reconnect) to cover:
   - `LatestHub` with maxsize 1: publish a then b; get returns b; subscriber_count
     increments/decrements.
   - WS hello; no packets before `enable:true`; binary packet after enable;
     `enable:false` stops packets; invalid JSON does not close; partial
     `depth_config` merges and clamps; `reconnect` increments.
   - WS with `Origin: http://evil.example` returns 403; with the matching
     `http://<test-host>:<port>` succeeds.
   - `GET /healthz` shape; `GET /`, `/app.js`, `/style.css` return 200.
3. **No-device page:**
   ```sh
   cd 3d_wireframe
   docker run --rm --name oak-3d-nohw -p 0.0.0.0:8082:8082 \
     -v "$PWD/host":/app -w /app python:3.12-slim \
     bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
               && pip install --no-cache-dir -r requirements.txt \
               && python -u main.py --host 0.0.0.0 --port 8082' \
     > /tmp/oak-3d-nohw.log 2>&1 &
   ```
   Wait for `HTTP:`. Open `http://localhost:8082/` (or
   `http://<tailscale-ip>:8082/` from another tailnet device); the page must load,
   show state `error` with the DepthAI message, keep `/healthz` at `state:"error"`,
   and offer `Reconnect`. Check `/app.js` and `/style.css` are served. Tear down with
   `docker rm -f oak-3d-nohw`.
4. **Hardware run** (device must be free: `docker ps --filter name=oak` prints nothing;
   host port must be free: `ss -ltnp 'sport = :8081'` prints nothing):
   ```sh
   cd 3d_wireframe
   docker run --rm --name oak-3d --privileged -p 0.0.0.0:8081:8081 \
     -v /dev/bus/usb:/dev/bus/usb -v "$PWD/host":/app -w /app \
     python:3.12-slim \
     bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
               && pip install --no-cache-dir -r requirements.txt \
               && python -u main.py --host 0.0.0.0 --port 8081' \
     > /tmp/oak-3d.log 2>&1 &
   ```
   Wait for `/tmp/oak-3d.log` to contain `Connected:` and `HTTP:`. Confirm
   `curl -sS http://127.0.0.1:8081/healthz` reports `state:"running"`, non-null
   `device`/`intrinsics`, and numeric `fps`. Then open
   `http://<tailscale-ip>:8081/` (or `http://localhost:8081/`) and
   verify each literal request:
   - State badge `running`; color preview is a live, non-blank image; canvas draws a 3D
     wireframe; HUD reports vertices > 0, links > 0, coverage > 0.
   - `Show previews` off: the color `<img>` stops requesting `/preview.mjpg`,
     `preview_subscribers` drops to 0, and turning it on resumes.
   - Toggle off: canvas shows `Wireframe off`, no new packets, `/healthz`
     `subscribers` drops to 0; toggle on resumes.
   - Grid columns 32 vs 160 changes vertex/link counts; min depth 1000 hides near
     geometry; max depth below min is prevented; discontinuity 0 drops links; line
     width/alpha/colormap visibly change.
   - Color mode `rgb` uses scene colors; `depth` uses the colormap.
   - Depth confidence 100 and median `MEDIAN_OFF` produce a visible coverage/depth
     change; the server log records `depth config`. In a second tab, the depth controls
     update within 1.5 s and the second tab does not revert the first tab's change.
   - `Save PNG` downloads a non-empty, non-transparent PNG; `Export PLY` downloads a PLY
     whose header says `element vertex N` with N > 0 and whose Y coordinate is positive
     downward for points below the camera (camera Y down).
   - Preset save, load, delete, and reset restore the controls and persist across reload.
   - Fullscreen fills the viewport; `R` resets the view; `Space` toggles; `F` fullscreen;
     shortcuts do nothing while a text input is focused.
   - `Reconnect` shows `reconnecting`, returns to `running`, and frames resume.
   - A second tab receives frames independently; toggling one tab's `Enabled` does not
     toggle the other.
   - Browser console has no errors.
   - No UART/ESP32 interaction is performed; no firmware build or flash.
5. **Security checks** (no device needed):
   - The WS origin test in `test_server.py` passes (403 for a foreign `Origin`).
   - `ss -ltnp 'sport = :8081'` on the host shows `0.0.0.0:8081` (or `*:8081`), and
     `curl http://<tailscale-ip>:8081/healthz` succeeds from another tailnet device.
   - Confirm no public firewall rule exposes 8081; Tailscale is the only intended path.
6. **Teardown:** `docker rm -f oak-3d`; `docker ps --filter name=oak-3d` prints nothing.

## Assumptions & contingencies

- The stereo pair on this unit is `CAM_B`/`CAM_C` and RGB is `CAM_A` (standard
  OAK-D-IoT-40). If `getConnectedCameras()` reports a different pair on the first run,
  change the two `setBoardSocket` constants in `pipeline.py`; `hello` already reports the
  connected list. Do not guess silently.
- Published on `0.0.0.0:8081` for Tailscale access; no authentication. This is the
  user's explicit deployment requirement. Tailscale is the trust boundary; do not expose
  the port on a public interface. The WebSocket origin check is not a substitute for
  authentication against non-browser Tailscale clients.
- Docker is the primary runner because the host USB node is `root:root 0664`; the native
  venv path requires the udev rule from `jpeg_webserver/README.md` and is a fallback.
- Device buffers are latest-wins. Depth and RGB are paired by the latest available frame,
  not a sync node; a fast-moving scene can show one frame of color offset. This is
  acceptable for a wireframe and avoids an on-device `Sync` node.
- The depth-aligned output at 640x360 is a uniform 1/3 scale of the 16:9 CAM_A-aligned
  depth. If the first hardware run reports a different `getFrame().shape`, the capture
  service logs `frame error` and skips frames instead of reconnecting; inspect the
  actual shape and fix `setOutputSize`/intrinsics before changing the packet grid.
- `ImageManip` supports NV12 → `RGB888i` on RVC2 per the 2.30 docs. If the device
  rejects `RGB888i`, change `manip.initialConfig.setFrameType(...)` to
  `dai.ImgFrame.Type.BGR888i` and reverse the channel order in `as_rgb`; no other change.
- `getCameraIntrinsics(CAM_A, 640, 360, keepAspectRatio=True)` is the intrinsics for the
  16:9 color view; use it as returned. Do not apply a separate crop offset.
- The repo checkout may move; all paths are repo-relative. Run commands from the repo
  root containing `AGENTS.md`.

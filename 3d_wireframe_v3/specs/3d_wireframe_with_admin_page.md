# OAK-D-IoT 3D wireframe — implementation plan

## Context

Build a host-side DepthAI program that turns the OAK-D-IoT-40 stereo depth map into an
interactive 3D wireframe, and a self-contained HTML page that enables/disables the
wireframe, tunes depth and rendering parameters, and exposes admin controls. The RVC2 is
owned over USB by the host; the ESP32/SPI firmware is not used. End state: `cd 3d_wireframe`,
run one Docker command, open `http://localhost:8000/`, and see a live orbitable wireframe
with color/depth previews.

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
```

`host/requirements.txt` exactly:

```
depthai==2.30.0
numpy==1.26.4
aiohttp==3.12.15
```

`host/main.py`: `argparse` with `--host` (default `0.0.0.0`), `--port` (default `8000`),
`--fps` (default `15`). Build `CaptureService(fps)`, `app = create_app(capture)`, register
`app.on_startup` to call `capture.start(asyncio.get_running_loop())`, `app.on_cleanup` to
call `capture.stop()`, then `web.run_app(app, host=..., port=...)`. Print
`HTTP: http://<host>:<port>` before serving. No Dockerfile; the README reuses the existing
one-liner runner with `-p 8000:8000` and `pip install -r requirements.txt`.

### 2. DepthAI pipeline (`host/pipeline.py`)

Constants: `SRC_W=640`, `SRC_H=360`, `GRID_W=160`, `GRID_H=90`, `STRIDE=4`,
`PREVIEW_QUALITY=70`.

`build_pipeline(fps: int = 15) -> PipelineBundle` returns a dataclass
`PipelineBundle(pipeline: dai.Pipeline, stereo: dai.node.StereoDepth)`. Create a fresh
pipeline per device open (reconnect-safe). Exact graph:

```python
cam = p.create(dai.node.ColorCamera)
cam.setBoardSocket(dai.CameraBoardSocket.CAM_A)
cam.setResolution(dai.ColorCameraProperties.SensorResolution.THE_1080_P)
cam.setVideoSize(SRC_W, SRC_H)
cam.setInterleaved(True)
cam.setColorOrder(dai.ColorCameraProperties.ColorOrder.BGR)
cam.setFps(fps)

left = p.create(dai.node.MonoCamera)
right = p.create(dai.node.MonoCamera)
left.setBoardSocket(dai.CameraBoardSocket.CAM_B)
right.setBoardSocket(dai.CameraBoardSocket.CAM_C)
for m in (left, right):
    m.setResolution(dai.MonoCameraProperties.SensorResolution.THE_400_P)
    m.setFps(fps)

stereo = p.create(dai.node.StereoDepth)
# Do NOT call setDefaultProfilePreset(): the 2.30 constructor already applies
# PresetMode.HIGH_DENSITY, and that overload emits a DeprecationWarning.
stereo.setLeftRightCheck(True)
stereo.setSubpixel(True)
stereo.initialConfig.setSubpixelFractionalBits(3)
stereo.initialConfig.setMedianFilter(dai.MedianFilter.KERNEL_7x7)
stereo.initialConfig.setConfidenceThreshold(200)
stereo.setDepthAlign(dai.CameraBoardSocket.CAM_A)
stereo.setOutputSize(SRC_W, SRC_H)
stereo.setOutputKeepAspectRatio(True)
raw = stereo.initialConfig.get()            # copy; must set() back
raw.postProcessing.decimationFilter.decimationFactor = 1
raw.postProcessing.speckleFilter.enable = False
raw.postProcessing.spatialFilter.enable = False
raw.postProcessing.temporalFilter.enable = False
raw.postProcessing.thresholdFilter.minRange = 200
raw.postProcessing.thresholdFilter.maxRange = 10000
stereo.initialConfig.set(raw)
```

Preview and color-grid branches:

```python
enc = p.create(dai.node.VideoEncoder)
enc.setDefaultProfilePreset(fps, dai.VideoEncoderProperties.Profile.MJPEG)
enc.setQuality(PREVIEW_QUALITY)
enc.input.setBlocking(False)
enc.input.setQueueSize(1)

manip = p.create(dai.node.ImageManip)
manip.initialConfig.setResize(GRID_W, GRID_H)          # not the deprecated node setResize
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
`setOutputSize` is honored because depth is aligned to `CAM_A`. The mono 4:3 input aligned
to 16:9 output leaves invalid side margins; that is expected. The `ImageManip` output is
exactly the wireframe grid (`160x90`) at 15 fps, so the raw RGB stream never crosses USB.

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
    cameras: list[str]
    intrinsics: dict[str, float]      # fx, fy, cx, cy for 640x360
    grid: dict[str, int]              # cols, rows, stride, src_w, src_h
    state: str                        # starting | running | error | reconnecting
    error: str | None
```

`LatestHub` (one instance for frames, one for preview):

```python
class LatestHub:
    def __init__(self, loop): self._loop = loop; self._queues = set(); self._count = 0
    def subscribe(self) -> asyncio.Queue[bytes]      # event-loop thread
    def unsubscribe(self, q) -> None
    def publish(self, data: bytes) -> None           # any thread; call_soon_threadsafe
    @property
    def count(self) -> int                           # plain int read
```

`publish` schedules `_put` on the loop; `_put` drops the oldest item (`get_nowait`) when a
queue is full, then `put_nowait`. `count` drives whether the capture thread does grid work.

`CaptureService(fps=15)`:

- `start(loop)` spawns a daemon `threading.Thread` running `_run`.
- `_run` loops until `_stop`: set state `starting`; `bundle = build_pipeline(self.fps)`;
  `device = dai.Device(bundle.pipeline)`; on success publish `DeviceInfo` (name, MXID, USB
  speed `.name`, `dai.__version__`, `[c.name for c in device.getConnectedCameras()]`,
  intrinsics from `device.readCalibration().getCameraIntrinsics(dai.CameraBoardSocket.CAM_A,
  SRC_W, SRC_H)` as a 3x3 nested list, grid constant); set state `running`; call
  `_device_loop(device, bundle)`. On any exception set state `error` with
  `f"{type(exc).__name__}: {exc}"`, log it, close the device, wait 2 s, retry. The web server
  must stay up when no device is present.
- `_device_loop` obtains queues `depth`, `rgb`, `preview` (size 4, non-blocking) and input
  queue `stereo_cfg` (size 4, non-blocking). Apply the stored `DepthConfig` once on open.
  Each iteration:
  - Drain `self._commands` (a `queue.Queue`) and send the newest `DepthConfig` through
    `_apply_depth_config`.
  - Drain each output queue with `tryGet()` until `None`, keeping the last message and
    counting `n-1` dropped frames.
  - Check `self._reconnect_requested`; if set, raise `_Reconnect` (`_run` closes and
    reopens).
  - If `self.frames.count > 0` and both depth and RGB frames exist:
    `depth_grid = sample_depth(depth.getFrame())`, `rgb_grid = as_rgb(rgb.getFrame())`,
    `packet = encode_packet(...)`, `self.frames.publish(packet)`, increment `frames_sent`.
  - If `self.preview.count > 0` and a preview frame exists:
    `self.preview.publish(bytes(preview.getData()))`.
  - `time.sleep(0.001)`.
- `_apply_depth_config(cfg_q, stereo, cfg)`:
  ```python
  raw = stereo.initialConfig.get()
  raw.postProcessing.speckleFilter.enable = cfg.speckle
  msg = dai.StereoDepthConfig()
  msg.set(raw)
  msg.setConfidenceThreshold(max(0, min(255, cfg.confidence)))
  msg.setMedianFilter(MEDIAN_MAP[cfg.median])
  cfg_q.send(msg)
  ```
  `MEDIAN_MAP` is the four exact `dai.MedianFilter` members. Unknown median strings fall
  back to `KERNEL_7x7`. Send only on change and once on open.
- `set_depth_config(cfg)` clamps/normalizes and puts it on the command queue; this is
  called from the event loop, the capture thread applies it.
- `request_reconnect()` sets state `reconnecting` and a flag; the capture thread closes and
  reopens the device.
- `hello()` returns the JSON-safe dict used by the page:
  ```json
  {"type":"hello","protocol":1,"state":"running","error":null,
   "device":{"name":...,"mxid":...,"usb":...,"depthai":...,"cameras":[...]},
   "grid":{"cols":160,"rows":90,"stride":4,"src_w":640,"src_h":360},
   "intrinsics":{"fx":...,"fy":...,"cx":...,"cy":...},
   "depth_config":{"confidence":200,"median":"KERNEL_7x7","speckle":false}}
  ```
  If the device is not open, `state` is `starting`/`error`, `device` and `intrinsics` are
  null.
- `health()` returns `{"state","error","device","frames_sent","fps","subscribers",
  "preview_subscribers"}`. `fps` is the packet rate over the last 1 s.
- `stop()` sets the stop event and joins the thread for up to 5 s.

Log lines: `Connected: <name> | USB <speed>`, `grid 160x90 stride 4`,
`depth config: confidence=... median=... speckle=...`, `reconnect requested`,
`device error: ...`.

### 4. Packet format and sampling (`host/packets.py`)

Exact constants: `SRC_W=640`, `SRC_H=360`, `STRIDE=4`, `GRID_W=160`, `GRID_H=90`,
`MAGIC=b"W3D1"`, `PROTOCOL=1`.

- `sample_depth(depth: np.ndarray) -> np.ndarray`: require shape `(360, 640)`; return
  `np.ascontiguousarray(depth[::4, ::4], dtype="<u2")`, shape `(90, 160)`, millimetres.
- `as_rgb(rgb: np.ndarray) -> np.ndarray`: require shape `(90, 160, 3)` and dtype `uint8`;
  return contiguous RGB bytes-ready array.
- `encode_packet(*, seq, t_ms, fps, dropped, depth, rgb) -> bytes`:
  - Header JSON (compact separators):
    `{"seq":n,"t_ms":ms,"fps":14.8,"dropped":d,"cols":160,"rows":90,
      "depth_len":28800,"rgb_len":43200}`.
  - UTF-8 encode, pad with spaces to a 4-byte multiple.
  - Return `MAGIC + struct.pack("<I", len(hdr)) + hdr + depth.tobytes() + rgb.tobytes()`.
    The depth block starts at a 4-byte boundary, so the page can construct a
    `Uint16Array` directly.
- The page parses `magic`, uint32 LE header length, JSON header, `cols*rows` uint16 LE
  depth values, then `rgb_len` RGB bytes. Row-major order; depth value `0` is invalid.

### 5. HTTP and WebSocket server (`host/server.py`)

`create_app(capture) -> web.Application` with these routes in this order:

| Route | Behavior |
| --- | --- |
| `GET /ws` | WebSocket: hello on connect; binary wireframe packets; JSON commands |
| `GET /preview.mjpg` | `multipart/x-mixed-replace; boundary=frame`, `Cache-Control: no-store`; latest preview JPEG only |
| `GET /healthz` | `capture.health()` JSON, `Cache-Control: no-store` |
| `GET /` | static `index.html`, then `app.js`, `style.css` |

- WS handler: `WebSocketResponse(heartbeat=30)`, prepare, send `json.dumps(capture.hello())`.
  Subscribe the client to `capture.frames` immediately (default enabled) and start a sender
  task that loops `packet = await q.get(); await ws.send_bytes(packet)`; on send error,
  return. Read text commands:
  - `{"type":"enable","value":true|false}` — subscribe/unsubscribe the frame queue; cancel
    the sender task when off, create a new one when on.
  - `{"type":"depth_config","confidence":200,"median":"KERNEL_7x7","speckle":false}` —
    validate/clamp and `capture.set_depth_config(DepthConfig(...))`.
  - `{"type":"reconnect"}` — `capture.request_reconnect()`.
  - Invalid JSON or unknown type: log and ignore; do not crash the connection.
  On close, unsubscribe and cancel the sender.
- MJPEG handler: subscribe to `capture.preview`; write each JPEG as
  `--frame\r\nContent-Type: image/jpeg\r\nContent-Length: N\r\n\r\n<bytes>\r\n`, then
  `await resp.drain()`. Catch `ConnectionResetError`/`CancelledError`, unsubscribe in
  `finally`.
- `hello` is sent only on connect. If it has no intrinsics (device still starting), the
  page reconnects the WebSocket after `/healthz` reports `running`.
- One global depth config and one global frame stream: all connected pages see the same
  depth tuning; `enabled` is per page. Last preset change wins.
- No authentication; bind `0.0.0.0`. Same trust model as the existing JPEG page.

### 6. Page layout and controls (`host/static/`)

Self-contained dark page, no external fonts, libraries, or CDN. Structure:

- Header: title `OAK-D-IoT 3D wireframe`, a wireframe on/off switch, state badge
  (`starting|running|error|reconnecting`), `Fullscreen` button, `Controls` button.
- Main: `<canvas id="view">` fills the area; HUD overlay top-left
  (`state`, receive fps, render fps, vertices, links, depth coverage, dropped); inset
  previews bottom-left (color `<img src="/preview.mjpg">` and a 160x90 depth thumbnail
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
| Grid columns | `96` | 32–160, step 1; rows = `round(cols*90/160)` |
| Discontinuity | `100` mm | 0–2000, step 5 |
| Max link length | `600` mm | 0–5000, step 10 |
| Smoothing | `0` | 0–0.9, step 0.05 |
| FOV | `55`° | 20–90 |
| Auto-rotate | `false` | on/off |
| Auto-rotate speed | `0.35` rad/s | 0.05–1.5 |
| Render FPS cap | `15` | 1–30 |
| Show previews | `true` | on/off |
| Depth confidence | `200` | 0–255 (0 strict, 255 permissive) |
| Depth median | `KERNEL_7x7` | values `MEDIAN_OFF`, `KERNEL_3x3`, `KERNEL_5x5`, `KERNEL_7x7`; labels Off/3x3/5x5/7x7 |
| Depth speckle | `false` | on/off |

- All controls show their numeric value next to the label. Changes apply live; render-only
  parameters are client-side. Depth confidence/median/speckle changes are debounced 150 ms
  and sent as `depth_config`.
- Persist all parameters under `localStorage["oak3d.params"]`; merge with defaults and
  clamp on load. Persist presets under `localStorage["oak3d.presets"]` as
  `{name: params}`. Preset UI: select, name text input, `Save`, `Load`, `Delete`, and
  `Reset all` (defaults + send depth config).
- Snapshot group: `Save PNG` (`canvas.toBlob`, filename `wireframe-<ISO>.png`) and
  `Export PLY` (ASCII PLY of the current valid vertices in camera coordinates, metres,
  `x` right, `y` down, `z` forward, with RGB; filename `pointcloud-<ISO>.ply`).
- Device group: name, MXID, USB speed, DepthAI version, connected cameras, grid; a
  `Reconnect` button sends `{"type":"reconnect"}`.
- No recording or log panel.

### 7. Page geometry and renderer (`host/static/app.js`)

- Connect to `ws://<location.host>/ws`; reconnect with 500 ms→5 s backoff. Poll
  `/healthz` every 1 s for state/error. When health transitions to `running` after an
  error/reconnect, close and reopen the WS to refresh `hello`/intrinsics.
- On load, send `{"type":"enable","value":params.enabled}` after the socket opens, and
  send the persisted `depth_config` so the device matches the page.
- Parse the binary packet exactly as in §4; ignore a short/invalid packet. Keep the last
  packet; rebuild geometry only when a new packet arrives and the render FPS cap allows.
- Subsample the 160x90 source grid to `cols`, `rows = max(2, round(cols*90/160))` using
  index maps `round(i*(src-1)/(dst-1))`. Source pixel for grid cell `(i,j)` is
  `u = colIdx[i]*4`, `v = rowIdx[j]*4`.
- Depth validity: `z != 0`, `minDepthMm <= z <= maxDepthMm`. Optional EMA smoothing:
  `z = alpha*prev + (1-alpha)*z` for cells valid in both frames; reset the buffer when grid
  dimensions change or `smoothing == 0`.
- Deproject with the hello intrinsics:
  `x = (u-cx)*z/fx/1000`, `y = -(v-cy)*z/fy/1000` (scene Y up), `z_m = z/1000` (metres).
- Links: keep right/down neighbour pairs when both endpoints are valid,
  `abs(z1-z2) <= discontinuityMm`, and `dist3d*1000 <= maxLinkMm`.
- View: orbit target `[x,y,z]`, yaw/pitch, distance. On the first valid frame and on
  `Reset view`, set target to the mean of valid vertices and distance to
  `clamp(2.2 * median(z_m), 0.5, 20)`. Pointer drag adjusts yaw/pitch (pitch
  ±1.45 rad), wheel/pinch multiplies distance, auto-rotate adds `speed*dt` to yaw.
- Draw: compute eye from target + spherical offset, basis `forward/right/up`, project each
  vertex; skip `z_cam <= near`. Sort links far-to-near by average camera Z, then batch
  strokes by color key (32 depth buckets for `depth`; 4-bit-per-channel quantization for
  `rgb`), one `Path2D`/`beginPath` per bucket. Draw optional points as batched 1–4 px
  squares. HUD updates at 4 Hz; canvas uses `devicePixelRatio`.
- Colormaps: implement `turbo(t)` and `viridis(t)` as 256-entry LUTs built once; `gray` is
  linear. Depth mode uses `t = 1 - clamp((z-min)/(max-min), 0, 1)` (near warm, far cool).
  RGB mode uses the sampled color of each endpoint, averaged for the link.
- Depth thumbnail: draw the raw 160x90 depth grid into a 192x108 canvas with the turbo
  LUT; update on each new packet while enabled.
- Enabled off: send `enable:false`, clear the wireframe, draw `Wireframe off` on the
  canvas, keep the color preview; depth thumbnail freezes at the last grid. Enabled on:
  send `enable:true` and resume.
- Status badge: `starting/running/error/reconnecting` from `/healthz`; show the error
  text in the panel. `Reconnect` is available in every state.
- Guard all numeric inputs with the ranges above; never send NaN/Inf.

### 8. Documentation

- `3d_wireframe/README.md`: what it is; hardware/USB and single-`dai.Device` constraint;
  the Docker run command with `-p 8000:8000`; page usage; parameter table; endpoints
  (`/`, `/preview.mjpg`, `/ws`, `/healthz`); no-auth LAN warning; teardown
  (`docker rm -f oak-3d`); native venv fallback (`/usr/bin/python3 -m venv .venv`,
  `pip install -r host/requirements.txt`, `python host/main.py`); note that the ESP32/SPI
  firmware is untouched and that the host must stay running for the pipeline to run.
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
  and the browser renders the wireframe; the ESP32 one-way SPI link and lack of a control
  channel make an ESP32-served page require firmware changes. Consequence: the page is
  available only while the host container and USB device are live; tuning is a WebSocket
  message; the ESP32 firmware is unchanged.

## Critical files & anchors

- `jpeg_webserver/host/main.py` — the working 2.30 ColorCamera → VideoEncoder(MJPEG)
  pipeline and `dai.Device` idiom to copy; keep the same container/device constraints.
- `jpeg_webserver/main/http_server.cpp` — MJPEG boundary framing and latest-frame-wins
  policy to mirror in aiohttp.
- `jpeg_webserver/README.md` — verified Docker runner, teardown, and no-auth precedent.
- `AGENTS.md` — single-`dai.Device` rule, privileged `/dev/bus/usb` runner, and the
  stale-pipeline warning.
- DepthAI API anchors: `depthai-core` v2.30.0 `StereoDepth.hpp`/`ImageManip.hpp` and
  `depthai-python` v2.30.0.0 bindings. Use `initialConfig` for ImageManip resize/frame
  type; the node-level `setResize`/`setFrameType` are deprecated. Do not call
  `setDefaultProfilePreset` on StereoDepth in 2.30.

## Verification

Run from the repo root.

1. **Syntax:** `python3 -m py_compile 3d_wireframe/host/*.py` succeeds.
2. **Unit tests** (no device; installs deps in a throwaway container):
   ```sh
   cd 3d_wireframe
   docker run --rm -v "$PWD/host":/app -w /app python:3.12-slim \
     bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
               && pip install --no-cache-dir -r requirements.txt \
               && python -m unittest discover -s tests -v'
   ```
   `tests/test_packets.py` covers: `sample_depth` shape/value on a synthetic
   `np.arange(360*640).reshape(360,640)` map (160x90, value at `[89,159]` is source
   `[356,636]`); `as_rgb` shape/order; packet magic, 4-byte header alignment, header
   lengths, and depth/RGB payload round-trip; rejection of wrong shapes.
3. **No-device page:** run without USB access to verify graceful failure:
   ```sh
   cd 3d_wireframe
   docker run --rm --name oak-3d-nohw -p 8001:8000 \
     -v "$PWD/host":/app -w /app python:3.12-slim \
     bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
               && pip install --no-cache-dir -r requirements.txt && python main.py' \
     > /tmp/oak-3d-nohw.log 2>&1 &
   ```
   Open `http://localhost:8001/`; the page must load, show state `error` with the DepthAI
   message, keep serving `/healthz`, and offer `Reconnect`. Tear down with
   `docker rm -f oak-3d-nohw`.
4. **Hardware run** (device must be free: `docker ps --filter name=oak` prints nothing):
   ```sh
   cd 3d_wireframe
   docker run --rm --name oak-3d --privileged -p 8000:8000 \
     -v /dev/bus/usb:/dev/bus/usb -v "$PWD/host":/app -w /app \
     python:3.12-slim \
     bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
               && pip install --no-cache-dir -r requirements.txt && python main.py' \
     > /tmp/oak-3d.log 2>&1 &
   ```
   Wait for `/tmp/oak-3d.log` to contain `Connected:` and `HTTP:`; then open
   `http://localhost:8000/` in a browser and verify each literal request:
   - State badge `running`; color preview is a live, non-blank image; canvas draws a 3D
     wireframe; HUD reports vertices > 0, links > 0, coverage > 0.
   - Toggle off: canvas shows `Wireframe off`, no new packets, `/healthz` subscriber count
     drops to 0; toggle on resumes immediately.
   - Grid columns 32 vs 160 changes vertex/link counts; min depth 1000 hides near
     geometry; discontinuity 0 drops links; line width/alpha/colormap visibly change.
   - Color mode `rgb` uses scene colors; `depth` uses the colormap.
   - Depth confidence 100 and median `MEDIAN_OFF` produce a visible coverage/depth change;
     the server log records `depth config`.
   - `Save PNG` downloads a non-empty PNG of the canvas; `Export PLY` downloads a PLY whose
     header says `element vertex N` with N > 0.
   - Preset save, load, delete, and reset restore the controls and persist across reload.
   - Fullscreen fills the viewport; `R` resets the view; `Space` toggles; `F` fullscreen.
   - `Reconnect` shows `reconnecting`, returns to `running`, and frames resume.
   - Browser console has no errors. A second tab receives frames; changing depth config in
     one applies to both.
   - No UART/ESP32 interaction is performed; no firmware build or flash.
5. **Teardown:** `docker rm -f oak-3d`; `docker ps --filter name=oak-3d` prints nothing.

## Assumptions & contingencies

- The stereo pair on this unit is `CAM_B`/`CAM_C` and RGB is `CAM_A` (standard
  OAK-D-IoT-40). If `getConnectedCameras()` reports a different pair on the first run,
  change the two `setBoardSocket` constants in `pipeline.py`; `hello` already reports the
  connected list. Do not guess silently.
- No authentication, bound to `0.0.0.0:8000`, same LAN trust as the existing JPEG page.
  If the user later needs auth, add a shared token check in `server.py`; not now.
- Docker is the primary runner because the host USB node is `root:root 0664`; the native
  venv path is documented as a fallback.
- Device buffers are latest-wins. Depth and RGB are paired by the latest available frame,
  not a sync node; a fast-moving scene can show one frame of color offset. This is
  acceptable for a wireframe and avoids an on-device `Sync` node.
- If the device rejects `ImageManip` output type `RGB888i`, change
  `manip.initialConfig.setFrameType(...)` to `dai.ImgFrame.Type.BGR888i` and reverse the
  channel order in `as_rgb`; no other change.
- If the first hardware run shows the depth-aligned output with unexpected margins or
  size, keep `setOutputSize(640, 360)`/`setOutputKeepAspectRatio(True)` and inspect the
  actual `getFrame().shape`; the host validates the shape and reports a clear error rather
  than crashing.
- The repo checkout may move; all paths are repo-relative. Run commands from the repo root
  containing `AGENTS.md`.

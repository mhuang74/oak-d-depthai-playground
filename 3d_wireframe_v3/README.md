# OAK-D-IoT 3D wireframe

Host-side DepthAI 3.13.0 program that turns the OAK-D-IoT-40 stereo depth map into an
interactive 3D wireframe served as a self-contained web page. The RVC2 is owned over USB:
the host uploads a stereo-depth + RGB pipeline with a Python `HostNode` that pairs
device-synchronized depth and RGB frames, reduces each 4x4 depth cell to a median sample with
host-side validity hold, and emits `W3D2` wireframe packets plus an MJPEG color preview
over one aiohttp server. The browser page renders the wireframe, offers admin controls,
presets, and PNG/PLY export.

This project does **not** use the ESP32 or the SPI firmware. `jpeg_webserver/` and
`hello_world/` are untouched; nothing is built, flashed, or read on `/dev/ttyUSB0`.

## Hardware constraints

- Board: OAK-D-IoT-40 (RVC2, USB `03e7:f63d`, serial `14442C1021A85BD700`).
- One `dai.Device` at a time: a second host process while the first holds the device fails.
  Stop any other `oak` container before starting this one.
- The host USB node is `root:root 0664` with no Luxonis udev rule, so Docker is the primary
  runner. The native fallback needs the udev rule below.
- The pipeline is uploaded at runtime; without a live host process there are no depth
  frames, so the page shows an error state and the wireframe stops. The host must stay up.
- Stereo is `CAM_B`/`CAM_C`, RGB is `CAM_A`; depth is aligned to `CAM_A` and scaled to
  640x360. The color camera runs at 1080p with an ISP 1/3 scale, so the 640x360 video,
  MJPEG preview, and RGB grid all cover the full `CAM_A` field of view. If
  `getConnectedCameras()` reports another pair, change the sockets in `host/pipeline.py` —
  `hello`/`/healthz` already report the connected list.

## Pipeline nodes

Source: `host/pipeline.py` `build_pipeline()`.

| Node | Instance | Config | Links |
| --- | --- | --- | --- |
| `dai.node.Camera` | `cam_a` | `CAM_A`, 640x360 `NV12` at pipeline fps; also requests a 640x360 `RGB888i` alignment carrier in `input_align` mode | `NV12` → `enc.input` and `manip.inputImage`; `RGB888i` → `stereo.inputAlignTo` |
| `dai.node.Camera` | `cam_b`, `cam_c` | `CAM_B`/`CAM_C`, 640x400 `GRAY8` crop at pipeline fps | outputs → `stereo.left`, `stereo.right` |
| `dai.node.StereoDepth` | `stereo` | LR check + subpixel, median 7x7, confidence 200, depth aligned `CAM_A`, 640x360 keep-aspect, decimation 1, speckle on, temporal filter on (VALID_2_IN_LAST_4, alpha 0.4, delta 0), spatial filter off, range 200–10000 mm (filter defaults from DepthConfig, runtime overridable) | `depth` → `wireframe.depth`; `inputConfig` ← host config queue |
| `dai.node.VideoEncoder` | `enc` | MJPEG q70, preset at pipeline fps, queue 1 non-blocking | `bitstream` → host preview queue |
| `dai.node.ImageManip` | `manip` | resize to 160x90 `RGB888i`, 160x90x3 max output, queue 1 non-blocking | `out` → `wireframe.rgb` |
| `dai.node.HostNode` (`WireframeNode`) | `wireframe` | device-side input sync (`runSyncingOnDevice()`); queues 1 non-blocking on both inputs; synchronous depth/RGB pairing, 4x4 cell median reduction, validity hold from `StabilizationConfig` | `out` → host packet queue; emits `W3D2` only while a page is enabled |
| `dai.node.HostNode` output | `host_q` | latest-wins drain in `CaptureService` | binary WebSocket packets |

The pipeline prefers `input_align`; if the device rejects that alignment at build/start,
`CaptureService` retries once with `stereo.setDepthAlign(CAM_A)` (`depth_align`).

## Run with Docker

From `3d_wireframe_v3/`:

```sh
docker run --rm --name oak-3d --privileged -p 0.0.0.0:8081:8081 \
  -e OAK3D_COMMIT="$(git rev-parse --short=12 HEAD)" \
  -v /dev/bus/usb:/dev/bus/usb -v "$PWD/host":/app -w /app \
  python:3.12-slim \
  bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
            && pip install --no-cache-dir -r requirements.txt \
            && python -u main.py --host 0.0.0.0 --port 8081'
```

The page banner shows the project name (`3d_wireframe_v3`) and the running commit from
`OAK3D_COMMIT`; without that environment variable it shows `unknown`.

Expected host log:

```
HTTP: http://0.0.0.0:8081
WARNING: listening on all interfaces; the page has no authentication; expose only on a trusted network (Tailscale)
Connected: <device name> | USB <speed> | align input_align
grid 160x90 stride 4
depth config: confidence=200 median=KERNEL_7x7 speckle=True temporal_enabled=True persistency=VALID_2_IN_LAST_4 temporal_alpha=0.4 temporal_delta=0 spatial_enabled=False hole_filling_radius=2 spatial_alpha=0.5 spatial_delta=0 spatial_iterations=1
```

Open `http://<tailscale-ip>:8081/` (or `http://localhost:8081/` on this machine). The
server binds `0.0.0.0` and the container publishes `0.0.0.0:8081:8081` so other tailnet
devices can reach it.

Teardown:

```sh
docker rm -f oak-3d
```

The container uses Python 3.12, which the `depthai==3.13.0` wheel supports.

## Page usage

- Drag to orbit, wheel/pinch to zoom. `R` resets the view, `Space` toggles the wireframe,
  `F` toggles fullscreen. Shortcuts do nothing while a text field, select, button, or
  editable element has focus.
- The banner under the header shows the running project and server commit hash from
  `build.project` / `build.commit` in the WebSocket `hello` and `/healthz`. Fullscreen
  shows only the stage, so the header and banner are hidden while fullscreen is active.
- The header switch enables/disables wireframe packets for **this** page only. A second
  tab keeps its own enabled state.
- `Controls` collapses the right panel; `Fullscreen` fills the viewport.
- Wireframe links are always colored by metric depth, using the same `Min depth`/`Max
  depth` mapping as the depth thumbnail (cold = far, warm = near). View depth only decides
  painter order. The link color comes from the depth stream, never from the color camera.
- Color preview is the live MJPEG color preview from the host at the full `CAM_A` field of
  view, independent of the wireframe. `Show previews` off stops the `/preview.mjpg` request
  and freezes the depth thumbnail.
- `Save PNG` downloads the current canvas; `Export PLY` downloads the current valid
  wireframe vertices as an ASCII PLY in camera coordinates (metres, X right, Y down,
  Z forward) with source RGB.
- Presets are stored in `localStorage["oak3d.presets"]`; parameters persist under
  `localStorage["oak3d.params"]`.

### Parameters

| Control | Default | Range / values |
| --- | --- | --- |
| Enabled | `true` | on/off |
| Colormap | `turbo` | `turbo`, `viridis`, `gray` |
| Line width | `1.0` | 0.25–4, step 0.25 |
| Line alpha | `0.85` | 0.1–1, step 0.05 |
| Show points | `false` | on/off |
| Point size | `1.5` | 1–4, step 0.5 |
| Show invalid | `true` | on/off; magenta × per invalid cell, placed at its nearest valid neighbour's depth |
| Background | `#0b0d10` | color input |
| Min depth | `300` mm | 0–10000, step 10 |
| Max depth | `5000` mm | 100–15000, step 10 |
| Grid columns | `96` | 32–160, step 1; rows = `max(2, round(cols*90/160))` |
| Validity hold | `2` frames | 0–5, step 1; held invalid frames on the 160x90 source grid before a cell clears |
| Discontinuity | `100` mm | 0–2000, step 5 |
| Max link length | `600` mm | 0–5000, step 10 |
| Smoothing | `0` | 0–0.9, step 0.05; smooths valid depth only and never clears or masks invalid cells |
| FOV | `55`° | 20–90 |
| Auto-rotate | `false` | on/off |
| Auto-rotate speed | `0.35` rad/s | 0.05–1.5 |
| Render FPS cap | `15` | 1–30 |
| Show previews | `true` | on/off |
| Depth confidence | `200` | 0–255 (0 strict, 255 permissive) |
| Depth median | `KERNEL_7x7` | `MEDIAN_OFF`, `KERNEL_3x3`, `KERNEL_5x5`, `KERNEL_7x7` |
| Depth speckle | `true` | on/off |
| Temporal filter | `true` | on/off |
| Temporal persistency | `VALID_2_IN_LAST_4` | `PERSISTENCY_OFF`, `VALID_8_OUT_OF_8`, `VALID_2_IN_LAST_3`, `VALID_2_IN_LAST_4`, `VALID_2_OUT_OF_8`, `VALID_1_IN_LAST_2`, `VALID_1_IN_LAST_5`, `VALID_1_IN_LAST_8` |
| Temporal alpha | `0.4` | 0.1–1, step 0.05 |
| Temporal delta | `0` | 0–100, step 1 |
| Spatial filter | `false` | on/off |
| Spatial hole-filling radius | `2` | 0–5, step 1 |
| Spatial alpha | `0.5` | 0.1–1, step 0.05 |
| Spatial delta | `0` | 0–100, step 1 |
| Spatial iterations | `1` | 1–5, step 1 |

Depth confidence/median/speckle and the temporal/spatial stereo filters are debounced
150 ms and sent to the host as one `depth_config` WebSocket message with top-level
confidence/median/speckle plus nested `temporal` (`enabled`, `persistency`, `alpha`,
`delta`) and `spatial` (`enabled`, `hole_filling_radius`, `alpha`, `delta`,
`num_iterations`) objects. The config is global: every page adopts it from `hello`
and the 1 s `/healthz` poll (unless a depth control was edited in the last 500 ms).
Existing `localStorage` settings are kept; fresh storage or `Reset all` uses the new
defaults.

Validity hold is a host-side stabilization setting, not a device filter. Changing it
sends `{"type":"stabilization_config","validity_hold":n}` immediately; it is global and
adopted from `hello` and `/healthz` unless a stabilization control was edited in the last
500 ms. A hold change resets the host node's stored cell history before the next frame.

## Endpoints

| Endpoint | Response |
| --- | --- |
| `/` | the page (`index.html`, `Cache-Control: no-cache`) |
| `/app.js` | page behavior |
| `/style.css` | page styling |
| `/preview.mjpg` | `multipart/x-mixed-replace` MJPEG color preview, latest frame wins |
| `/ws` | WebSocket: JSON `hello`, binary wireframe packets after `enable`, JSON commands |
| `/healthz` | JSON status: state, error, frame error, build (`project`, `commit`), device, intrinsics, grid, depth config, stabilization config, frames sent, fps, subscriber counts |

WebSocket commands:

| Command | Effect |
| --- | --- |
| `{"type":"enable","value":true\|false}` | subscribe/unsubscribe this socket to wireframe packets |
| `{"type":"depth_config","confidence":n,"median":"KERNEL_7x7","speckle":true,"temporal":{"enabled":true,"persistency":"VALID_2_IN_LAST_4","alpha":0.4,"delta":0},"spatial":{"enabled":false,"hole_filling_radius":2,"alpha":0.5,"delta":0,"num_iterations":1}}` | update the global depth config; missing or null fields keep the current value, malformed values normalize to defaults, and invalid nested objects reset that subsection to its defaults |
| `{"type":"stabilization_config","validity_hold":2}` | update global host-side validity hold (0–5; malformed values reset to 2) |
| `{"type":"reconnect"}` | rebuild and reopen the DepthAI device |

The `hello` message carries `protocol: 2`, `build` (`project`, `commit`), and the
current `depth_config` and `stabilization` objects.

Wireframe packets are `b"W3D2"` + `<uint32 LE header length>` + a space-padded JSON
header (`seq`, `t_ms`, `fps`, `dropped`, `sync_skew_us`, `cols`, `rows`, `depth_len`,
`rgb_len`, `fresh_cells`, `held_cells`, `edge_rejected_cells`, `sparse_cells`) + 160x90
little-endian uint16 depth millimetres (0 invalid) + 160x90x3 RGB bytes. Each depth cell
is the round-half-up median of its nonzero 4x4 source samples; a cell needs at least 4
nonzero samples and a sample spread of at most 100 mm to be fresh, cells over that spread
are rejected as discontinuity edges, and cells with fewer than 4 samples are sparse and
never update history. `held_cells` counts cells that reused a previous valid value under
the stabilization hold.

## Tailscale access and security

The page has **no authentication**. The service is published on `0.0.0.0:8081`
deliberately so tailnet devices can open `http://<tailscale-ip>:8081/`. Tailscale is the
trust boundary: do not expose port 8081 on a public interface, and do not add a public
firewall/NAT rule. Cross-origin browser WebSocket handshakes are rejected (403) based on
the `Origin` header, but that is not authentication against non-browser tailnet clients.

`main.py` prints the trusted-network warning whenever it binds an address other than
loopback.

## Native fallback

One-time udev rule, as root (from `jpeg_webserver/README.md`):

```sh
sudo install -m 0644 ../jpeg_webserver/tools/99-oak.rules /etc/udev/rules.d/99-oak.rules
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=usb --attr-match=idVendor=03e7
```

Unplug/replug the Type-C cable, then:

```sh
/usr/bin/python3 -m venv .venv
.venv/bin/pip install -r host/requirements.txt
.venv/bin/python host/main.py
```

Use `/usr/bin/python3` (3.12): DepthAI 3.13.0 publishes wheels for Python 3.12. The
default bind is `0.0.0.0:8081`; pass `--host 127.0.0.1 --port 9000` for a local-only run.

## Tests

From `3d_wireframe_v3/host/` inside the Python 3.12 container (no device needed):

```sh
docker run --rm --network none -v "$PWD":/app -w /app oak3d-v3-py312 \
  python -m unittest discover -s tests -v
```

or run the same command in a native Python 3.12 environment with
`host/requirements.txt` installed.

## Verification evidence

On the physical OAK-D-IoT-40 (`14442C1021A85BD700`), a 600 s pre-HostNode baseline
reported 9,001 `W3D1` packets and a 600 s HostNode soak reported 9,002 `W3D2` packets:
both had zero malformed packets, zero gaps over 2 s, zero sequence regressions, and
`running` on every `/healthz` sample (~15.0 FPS). Protocol 2 hello, validity-hold
updates (`4`, clamped `9→5`, clamped `-1→0`, malformed reset to `2`), and 30 `W3D2`
packets were checked on live hardware. After pinning device-side `HostNode` sync, a live
reconnect/teardown check received 30 `W3D2` packets before and 30 after reconnect
(`seq 75→105`, monotonic), verified enable/disable delivery and subscriber counts,
preview bytes before/after reconnect, a second-client validity-hold change, and zero
`has crashed` lines. A headless Chromium session rendered the page (HUD, canvas, MJPEG
preview, depth thumbnail), changed validity hold through the UI, and exported valid PNG
and ASCII PLY files. A refreshed pass against the final device-sync graph verified no
console errors, live HUD updates, depth-confidence application, and preset
save/load/delete.

Full results, raw soak summaries, protocol-check JSON, and browser artifacts:
[`reports/implementation-summary.md`](reports/implementation-summary.md).

## Layout

- `host/main.py` — argparse entry point, aiohttp app, capture lifecycle.
- `host/pipeline.py` — the DepthAI 3.13.0 graph and `WireframeNode` registration (see
  [Pipeline nodes](#pipeline-nodes)).
- `host/wireframe_node.py` — Python `HostNode`: synchronized depth/RGB pairing, packet
  clock, and `W3D2` emission through `WireframeProcessor`.
- `host/capture.py` — capture thread: device open/reconnect, safe pipeline teardown,
  depth/stabilization config application, host-node output queue drain, subscriber hubs.
- `host/packets.py` — `W3D2` `WireframeProcessor`: 4x4 cell median reduction, validity
  hold, header/packet encoding, and input validation.
- `host/server.py` — WebSocket protocol 2/MJPEG/health/static routes and the WebSocket
  origin check.
- `host/static/` — the self-contained page, no external assets.
- `host/tests/` — processor, host-node, and server protocol tests (no device needed).
- `docs/adr/0001-host-side-ui.md` — why the UI runs on the host, not the ESP32, and why
  stabilization/processing runs in the host node.
- `specs/3d_wireframe_with_admin_page_v2.md` — baseline behavior specification from
  before the DepthAI 3.13 `HostNode`/`W3D2` migration; this README describes current
  behavior.

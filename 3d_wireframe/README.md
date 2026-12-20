# OAK-D-IoT 3D wireframe

Host-side DepthAI 2.30.0 program that turns the OAK-D-IoT-40 stereo depth map into an
interactive 3D wireframe served as a self-contained web page. The RVC2 is owned over USB:
the host uploads a stereo-depth + RGB pipeline, samples the aligned depth map into a
160x90 vertex grid, and publishes binary wireframe packets plus an MJPEG color preview over
one aiohttp server. The browser page renders the wireframe, offers admin controls, presets,
and PNG/PLY export.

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
| `dai.node.ColorCamera` | `cam` | `CAM_A`, `THE_1080_P`, video 640x360, ISP 1/3, default 15 fps | `video` → `enc.input` and `manip.inputImage` |
| `dai.node.MonoCamera` | `left` | `CAM_B`, `THE_400_P`, default 15 fps | `out` → `stereo.left` |
| `dai.node.MonoCamera` | `right` | `CAM_C`, `THE_400_P`, default 15 fps | `out` → `stereo.right` |
| `dai.node.StereoDepth` | `stereo` | LR check + subpixel, median 7x7, confidence 200, depth aligned `CAM_A`, 640x360 keep-aspect, decimation 1, speckle on, temporal filter on (VALID_2_IN_LAST_4, alpha 0.4, delta 0), spatial filter off, range 200–10000 mm (filter defaults from DepthConfig, runtime overridable via stereo_cfg) | `depth` → `xout_depth.input`; `inputConfig` ← `cfg_in.out` |
| `dai.node.VideoEncoder` | `enc` | MJPEG q70, preset at pipeline fps, queue 1 non-blocking | `bitstream` → `xout_preview.input` |
| `dai.node.ImageManip` | `manip` | resize 160x90 `RGB888i`, 160x90x3 max output, queue 1 non-blocking | `out` → `xout_rgb.input` |
| `dai.node.XLinkIn` | `cfg_in` | stream `stereo_cfg` | `out` → `stereo.inputConfig` |
| `dai.node.XLinkOut` | `xout_depth` | stream `depth`, queue 1 non-blocking | host output queue |
| `dai.node.XLinkOut` | `xout_rgb` | stream `rgb`, queue 1 non-blocking | host output queue |
| `dai.node.XLinkOut` | `xout_preview` | stream `preview`, queue 1 non-blocking | host output queue |

## Run with Docker

From `3d_wireframe/`:

```sh
docker run --rm --name oak-3d --privileged -p 0.0.0.0:8081:8081 \
  -v /dev/bus/usb:/dev/bus/usb -v "$PWD/host":/app -w /app \
  python:3.12-slim \
  bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
            && pip install --no-cache-dir -r requirements.txt \
            && python -u main.py --host 0.0.0.0 --port 8081'
```

Expected host log:

```
HTTP: http://0.0.0.0:8081
WARNING: listening on all interfaces; the page has no authentication; expose only on a trusted network (Tailscale)
Connected: <device name> | USB <speed>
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

`depthai==2.30.0` has no wheel for the IDF shell's Python 3.14; the container uses
Python 3.12, which the wheel supports.

## Page usage

- Drag to orbit, wheel/pinch to zoom. `R` resets the view, `Space` toggles the wireframe,
  `F` toggles fullscreen. Shortcuts do nothing while a text field, select, button, or
  editable element has focus.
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

## Endpoints

| Endpoint | Response |
| --- | --- |
| `/` | the page (`index.html`, `Cache-Control: no-cache`) |
| `/app.js` | page behavior |
| `/style.css` | page styling |
| `/preview.mjpg` | `multipart/x-mixed-replace` MJPEG color preview, latest frame wins |
| `/ws` | WebSocket: JSON `hello`, binary wireframe packets after `enable`, JSON commands |
| `/healthz` | JSON status: state, error, frame error, device, intrinsics, grid, depth config, frames sent, fps, subscriber counts |

WebSocket commands:

| Command | Effect |
| --- | --- |
| `{"type":"enable","value":true\|false}` | subscribe/unsubscribe this socket to wireframe packets |
| `{"type":"depth_config","confidence":n,"median":"KERNEL_7x7","speckle":true,"temporal":{"enabled":true,"persistency":"VALID_2_IN_LAST_4","alpha":0.4,"delta":0},"spatial":{"enabled":false,"hole_filling_radius":2,"alpha":0.5,"delta":0,"num_iterations":1}}` | update the global depth config; missing or null fields keep the current value, malformed values normalize to defaults, and invalid nested objects reset that subsection to its defaults |
| `{"type":"reconnect"}` | rebuild and reopen the DepthAI device |

Wireframe packets are `b"W3D1"` + `<uint32 LE header length>` + a space-padded JSON header
(`seq`, `t_ms`, `fps`, `dropped`, `cols`, `rows`, `depth_len`, `rgb_len`) + 160x90
little-endian uint16 depth millimetres (0 invalid) + 160x90x3 RGB bytes.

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

Use `/usr/bin/python3` (3.12): DepthAI 2.30.0 publishes no wheel for Python 3.14. The
default bind is `0.0.0.0:8081`; pass `--host 127.0.0.1 --port 9000` for a local-only run.

## Layout

- `host/main.py` — argparse entry point, aiohttp app, capture lifecycle.
- `host/pipeline.py` — the exact DepthAI 2.30.0 graph (see [Pipeline nodes](#pipeline-nodes)).
- `host/capture.py` — capture thread: device open/reconnect, queue drains, depth-config
  application, packet assembly, subscriber hubs.
- `host/packets.py` — grid sampling and the binary packet format.
- `host/server.py` — WebSocket/MJPEG/health/static routes and the WebSocket origin check.
- `host/static/` — the self-contained page, no external assets.
- `host/tests/` — packet format and server protocol tests (no device needed).
- `docs/adr/0001-host-side-ui.md` — why the UI runs on the host, not the ESP32.
- `specs/3d_wireframe_with_admin_page_v2.md` — behavior specification.

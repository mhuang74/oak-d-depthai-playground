# 3D wireframe viewer — implementation summary

Status: implemented and verified on the physical OAK-D-IoT-40. Committed as
`6a6148c` (`feat: add host-side 3D wireframe viewer`); updated 2026-12-12 by the
metric-depth / full-FOV follow-up in the last section, committed as `91e64fd`
(`feat(3d_wireframe): full-FOV color and depth-colored links`). Sections above the
follow-up describe the `6a6148c` session and its evidence.

Run from `3d_wireframe/`:

```sh
docker run --rm --name oak-3d --privileged -p 0.0.0.0:8081:8081 \
  -v /dev/bus/usb:/dev/bus/usb -v "$PWD/host":/app -w /app \
  python:3.12-slim \
  bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
            && pip install --no-cache-dir -r requirements.txt \
            && python -u main.py --host 0.0.0.0 --port 8081'
```

Open `http://<tailscale-ip>:8081/` (or `http://localhost:8081/`). The ESP32 and SPI
firmware are not used; `/dev/ttyUSB0` is never opened.

## Data flow

```mermaid
flowchart LR
  cam["ColorCamera CAM_A<br/>1080p → ISP 1/3 → 640x360 @15"]
  mono["Mono CAM_B / CAM_C<br/>400P @15"]
  stereo["StereoDepth<br/>aligned to CAM_A<br/>640x360"]
  manip["ImageManip<br/>160x90 RGB888i"]
  enc["VideoEncoder<br/>MJPEG q70"]
  cap["capture thread<br/>latest-wins queues"]
  hub["LatestHub<br/>wireframe packets"]
  phub["LatestHub<br/>JPEG preview"]
  ws["/ws"]
  mjpeg["/preview.mjpg"]
  page["browser page<br/>canvas 2D"]

  mono --> stereo
  stereo -- depth --> cap
  cam -- rgb --> manip -- rgb --> cap
  cam -- video --> enc -- preview --> cap
  cap -->|"W3D1 binary"| hub --> ws --> page
  cap -- JPEG --> phub --> mjpeg --> page
  page -->|"enable / depth_config / reconnect"| ws
```

One `dai.Device` is owned by the host. Depth and RGB are paired latest-wins rather than
hardware-synchronized, so a fast-moving scene can show one frame of color lag. All three
color outputs — MJPEG preview, 160×90 RGB grid, and `video` — are the post-ISP-scale
640×360 full `CAM_A` field of view, the same FOV the depth is aligned to.

## Files

| Path | Contents |
| --- | --- |
| `host/main.py` | argparse (`--host 0.0.0.0`, `--port 8081`, `--fps` clamped 1–60), aiohttp lifecycle, trusted-network warning |
| `host/pipeline.py` | exact DepthAI 2.30.0 graph: CAM_A 1080p color with `setIspScale(1,3)` (full-FOV 640×360), CAM_B/C mono, StereoDepth aligned to CAM_A at 640×360, MJPEG preview, 160×90 RGB manip, `XLinkIn("stereo_cfg")`, `XLinkOut` `depth`/`rgb`/`preview` |
| `host/capture.py` | capture thread, device open/reconnect, queue drain and drop counts, per-frame sampling, depth-config application, packet assembly, subscriber hubs, status snapshot |
| `host/packets.py` | grid sampling, RGB validation, `W3D1` encoder |
| `host/server.py` | routes, WebSocket protocol and Origin check, MJPEG framing, health |
| `host/static/` | self-contained page: renderer (metric-depth link coloring, view-depth painter order), controls, presets, previews, export |
| `host/tests/` | 25 unit tests (packet format, hub, WS protocol, Origin, routes, MJPEG) |
| `README.md` | operator guide, parameter/endpoint tables, Docker and native runners |
| `docs/adr/0001-host-side-ui.md` | why capture and UI live on the host |
| `CONTEXT.md` | wireframe glossary: nine terms (eight from `6a6148c`, **Depth preview** added by the follow-up) |

## Protocol

Wireframe packet: `b"W3D1"` + `<uint32 LE header length>` + JSON header padded with spaces
to a 4-byte boundary + depth + RGB. Header keys in order: `seq`, `t_ms`, `fps`, `dropped`,
`cols`, `rows`, `depth_len`, `rgb_len`. Depth is 160×90 little-endian `uint16`
millimetres (0 invalid); RGB is 160×90×3 bytes.

WebSocket commands:

| Command | Effect |
| --- | --- |
| `{"type":"enable","value":true\|false}` | subscribe/unsubscribe this socket |
| `{"type":"depth_config","confidence":n,"median":"KERNEL_7x7","speckle":false}` | merge and apply globally; missing fields keep current values |
| `{"type":"reconnect"}` | close and rebuild the DepthAI device |

`hello` carries protocol version 1 plus the full status; `/healthz` returns that status
every second (`state`, `error`, `frame_error`, `device`, `intrinsics`, `grid`,
`depth_config`, `frames_sent`, `fps`, `subscribers`, `preview_subscribers`).

## Design decisions

- **Camera coordinates are X right, Y down, Z forward.** Deprojection is
  `x=(u-cx)z/fx`, `y=(v-cy)z/fy`, rounded to metres only at export. This matches the
  orbit eye/basis math and gives points below the camera positive PLY `y`.
- **Queues and config are owned in one place.** `_device_loop` creates the four DepthAI
  queues once and applies the current config once on open; `_run` only opens the device,
  publishes `DeviceInfo`, and enters the loop.
- **Reconnect requests survive startup.** Only `_device_loop` consumes the reconnect
  event, so a request made while `dai.Device()` is blocking is still honored. A reconnect
  raises `_Reconnect`, closes, and reopens without the 2 s error backoff.
- **Depth config never re-uploads the pipeline.** Each send starts from
  `stereo.initialConfig.get()`, overrides confidence/median/speckle, and goes through
  `stereo_cfg`; invalid config sends are logged, not fatal.
- **Rendering after packets stop.** `requestAnimationFrame` always runs; geometry is
  rebuilt at most `renderFpsCap` times/s, while orbit/zoom/auto-rotate only mark a redraw.
- **EMA smoothing is applied once per packet**, not once per rebuild, so parameter changes
  on a static frame do not compound depth values.
- **Enable is per page.** `false` unsubscribes that socket, clears geometry, draws
  `Wireframe off`, and freezes the depth thumbnail while keeping the color preview.
- **Origin check, not authentication.** The page binds `0.0.0.0:8081` for Tailscale;
  browser WebSocket handshakes with a foreign `Origin` are rejected with 403.

## Verification

Two hardware sessions were used. The **final session** (19:21–19:27) ran the committed
code end to end; the **earlier session** (19:18) produced the PNG/PLY downloads before the
last renderer-only edits (smoothing, view reset, thumbnail gate, depth-order helper). None
of those edits touched deprojection or export. Checks are labelled by provenance.

| Check | Provenance | Result |
| --- | --- | --- |
| `py_compile`, `node --check app.js` | Static | pass |
| Unit tests in `python:3.12-slim` | Unit | 25/25 pass |
| Graph construction | Static import | `Pipeline StereoDepth` |
| Device open + intrinsics | Device, final session | `Connected: DM1098OAKD_WIFI \| USB HIGH`, `fx=492.276 fy=491.654 cx=323.659 cy=186.524` |
| Live wireframe + HUD | Device + browser, final session | badge `running`, 1134–1258 vertices, 1419 links, 21.9–24.3% coverage, ~13 fps, console errors empty |
| Color preview | Device + browser, final session | 640×360 MJPEG, non-blank |
| Previews off/on | Browser + host, final session | `/healthz` `preview_subscribers` 1→0→1; stream resumes |
| Enabled off/on | Browser + host, final session | `subscribers` 1→0→1; `Wireframe off`; thumbnail checksum unchanged over 1.6 s, then changes on re-enable |
| Reconnect | Browser + host, final session | badge `running → reconnecting → running`; `frames_sent` 154→169 within 1.5 s; one `reconnect requested` log per request |
| Fullscreen / `R` / `Space` / `F` | Browser, hardware session | `#stage` fills 1400×900; button enters, `F` exits; `R` restores view after orbit; `Space` toggles enabled; shortcuts inert in text inputs |
| PNG export | Browser download + file inspection, earlier session | `snap.png`: 1750×1064 RGBA, alpha extrema `(255,255)`, non-uniform RGB — non-empty and non-transparent |
| PLY export | Browser download + file inspection, earlier session | `cloud.ply`: 1144 vertices, correct ASCII header, 678 positive / 466 negative Y; download metadata reported `pointcloud-<sanitized ISO>.ply` |
| Bind + port exposure | Host, final session | `ss` shows `0.0.0.0:8081` |
| Tailscale reachability | Host, earlier session | `/healthz` answered over `100.121.214.94:8081` |
| Foreign Origin rejection | Unit test | 403 |
| Teardown | Host, final session | `docker rm -f oak-3d`; no `oak` containers or adopted services remain |

The PLY/file checks are browser-generated artifacts, not static reads. The saved filenames
were assigned by the download capture (`cloud.ply`, `snap.png`); the PLY's suggested
download name was checked at download time.

Not recorded in this report's evidence: second-tab independent enable and depth-config
adoption, preset persistence across reload, and a fresh PLY download in the final session.
Unit tests cover subscriber and depth-config semantics; no final-session browser capture
exists for those interaction paths.

## Known limitations

- StereoDepth logs one `Switching depthAlign mode at runtime is not supported` line per
  depth-config send. The alignment itself is preserved: depth frames stay 640×360 and
  intrinsics match CAM_A; output remains aligned.
- Depth and RGB are not hardware-synchronized (latest-wins per queue).
- The page and stream exist only while the host process holds the device; there is no
  authentication, and Tailscale is the trust boundary.
- Rendering is canvas 2D per bucket; very large grids are bounded by the 160-column cap.

## Review outcome

A two-axis review (repo standards and spec) ran against the working tree. Actionable
findings fixed before commit: reconnect-during-open loss, udev-rule path in the README,
thumbnail freeze on disable, deferred initial view reset, preset double depth-config send,
EMA compounding on rebuild, duplicated depth-order logic, and a genuinely non-contiguous
RGB test input. Judgement-only suggestions (single parameter schema, rendering bucket
helper) were not adopted to avoid churn after hardware verification.

## Follow-up 2026-12-12: metric-depth coloring, full-FOV color, no `Color mode`

Three behavior changes on top of `6a6148c`:

1. **The wireframe colors links by metric depth.** `draw()` and `drawPoints()` now use two
   independent keys: view depth `zc` orders the paint (bucket 31 → 0, farthest first),
   metric depth `links.z` (links) or `geo.zmm` (points) selects the colormap bucket.
   Before, both used `zc`, so the near face/body was bucketed on a 2.5–8 m view range
   against a 0.3–5 m metric scale and rendered dark green/grey while the depth thumbnail
   showed the same surface warm.
2. **`Color mode` removed.** The `rgb` paint (a second colormap over the 160×90 CAM_A grid)
   conflicted with (1) and is gone from `DEFAULTS`/`ENUMS`, the Render panel, and both draw
   paths. Packet RGB is still sampled into `geo.colors` and still feeds `Export PLY`.
3. **Full-FOV color preview.** `build_pipeline` now calls `cam.setIspScale(1, 3)` after
   `setVideoSize(640, 360)`: on RVC2 `setVideoSize` is a crop window, so 1080p → 640×360
   without an ISP scale was a ~3× telephoto crop. `video`, the MJPEG preview, and the RGB
   grid are now a 640×360 downscale of the full `CAM_A` FOV, consistent with the aligned
   depth and its `fx≈492` intrinsics.

Coloring rule: `colormapCss(params.colormap, 1 - (cb + 0.5) / 32)` with
`cb = clamp(floor((z_m - minDepth/1000) / zspan) * 32, 0, 31)` — the bucket-center form of
`drawDepthThumb()`'s metric mapping. Painter order is unchanged: links are grouped as
`Array(32) of Map(colorBucket -> links)` iterated `vb` 31 → 0. The near face is not
special-cased; it is near depth data and now colors as near (red), and hiding it stays the
`Min depth` control. A stale `localStorage["oak3d.params"].colorMode` is still merged by
`clampParams` but never read, so no migration code exists.

Packet format, protocol version 1, `hello`, and `/healthz` are unchanged, so a cached page
survives a host restart.

### Follow-up verification

Checks ran after the last edit; live runs used the README Docker command, one container
holding the device at a time.

| Check | Provenance | Result |
| --- | --- | --- |
| Python syntax (`compile()` loop over `host/*.py`) | Static | pass |
| `node --check host/static/app.js` | Static | pass |
| Unit suite (`python -m unittest discover -s tests -v`) | Unit, container | 25/25 OK, 1.2 s |
| Device open with the ISP scale | Live log | `Connected: DM1098OAKD_WIFI \| USB HIGH`, `depth config: confidence=200 median=KERNEL_7x7 speckle=False`, no new device error |
| `/healthz` | Live | `state=running`, `fx=492.276`, `frames_sent` climbing, `error`/`frame_error` null |
| Link color equals the metric mapping | Live, in-page | Recorded every `beginPath`/`moveTo`/`lineTo`/`stroke` of one synchronous `draw()` at fixed geometry, matched all segments by endpoint pair: **5493/5493**, repeated **5771/5771** (after reload) and **5612/5612** (restarted host) equal `turbo(1-(cb+0.5)/32)` for their `links.z`; 0 mismatches, 0 unmatched |
| Metric vs view-depth discrimination | Live, in-page | Near link `z=0.480 m` painted `#9a0e00` (turbo near → red) where the old view-depth mapping gave `#73fe64` (green); far link `z=4.937 m` → `#33204a`. 11 of 5493 links coincide with their own view-depth color (same bucket under both keys); the other 5482 differ |
| Color preview FOV | Live, in-page | Gradient correlation of the 640×360 MJPEG preview against the inverse-depth grid peaks at **scale 1.00** (corr 0.251) with `tx=ty=0`; 0.101 at scale 1/3. Same composition, no crop, no shift. Screenshot shows no `Color mode` control, face red/orange, mid walls yellow, far wall green/cyan |
| PLY export | Live, in-page capture of `URL.createObjectURL` | ASCII header with `property uchar red/green/blue`, 3437 vertices × 6 fields, all non-black RGB from the grid |
| Stale `colorMode` in localStorage | Live | Seeded `{"colorMode":"rgb"}`, reloaded: key merged, unread; no control in the DOM; 5771/5771 links metric-colored; no console error |
| Reconnect across host restart | Live | Badge `running → server unreachable → running`, packets resume at 15 fps with the unchanged parser (`links` keys `a,b,z`) |
| Probe cleanup | Host | `/tmp` depth/RGB comparison scripts and their `.npy`/`.png`/`.svg`/`.jpg` artifacts deleted; ESP32/UART scripts and logs left in place |

### Follow-up limitations

- The MJPEG `<img>` does not self-heal across a host restart: `applyPreviews()` sets `src`
  only when absent, so a stream killed mid-connection leaves the preview blank until
  reload. Pre-existing, not touched by this change.
- `docs/adr/0001-host-side-ui.md` and `specs/3d_wireframe_with_admin_page{,_v2}.md` still
  describe `Color mode`/RGB painting. They are the historical specs for `6a6148c` and were
  left as records.
- `host/__pycache__` is owned by `root` from container runs, so a non-root
  `python3 -m py_compile host/*.py` fails with `Permission denied` on the `.pyc`; use a
  `compile()` loop, `PYTHONPYCACHEPREFIX`, or the container.
- Starting the host from a foreground shell call under a command deadline kills the
  `docker run` client but leaves the container `Up` with `python` alive and aiohttp
  resetting every connection (`/healthz` fails). Run it backgrounded or as a supervised
  service.

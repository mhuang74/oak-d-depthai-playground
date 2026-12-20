# 3D wireframe v3 — DepthAI 3.13 HostNode and W3D2 migration

Status: implemented and verified on the physical OAK-D-IoT-40 (RVC2, serial
`14442C1021A85BD700`, USB HIGH) on 2026-12-21. The project lives in
`3d_wireframe_v3/`; the DepthAI 2.30.0 implementation in `3d_wireframe/` is untouched.

Run from `3d_wireframe_v3/`:

```sh
docker run --rm --name oak-3d --privileged -p 0.0.0.0:8081:8081 \
  -e OAK3D_COMMIT="$(git rev-parse --short=12 HEAD)" \
  -v /dev/bus/usb:/dev/bus/usb -v "$PWD/host":/app -w /app \
  oak3d-v3-py312 python -u main.py --host 0.0.0.0 --port 8081
```

(`oak3d-v3-py312` is the Python 3.12 container image with `depthai==3.13.0`,
`numpy==1.26.4`, and `aiohttp==3.12.15`. The README's `python:3.12-slim` command
installs the same `requirements.txt`.)

## Data flow

```mermaid
flowchart LR
  camA["Camera CAM_A<br/>NV12 640x360"]
  camB["Camera CAM_B / CAM_C<br/>GRAY8 640x400"]
  stereo["StereoDepth<br/>inputAlignTo CAM_A<br/>640x360"]
  manip["ImageManip<br/>160x90 RGB888i"]
  enc["VideoEncoder<br/>MJPEG q70"]
  host["WireframeNode HostNode<br/>device Sync depth/RGB, 4x4 median<br/>validity hold, W3D2"]
  cap["CaptureService<br/>host output queue"]
  ws["WebSocket protocol 2"]
  mjpeg["/preview.mjpg"]
  page["Browser page<br/>canvas 2D wireframe"]

  camA -->|NV12| enc --> mjpeg
  camA -->|NV12| manip -->|RGB| host
  camA -->|RGB888i align| stereo
  camB --> stereo
  camC --> stereo
  stereo -->|depth RAW16| host
  host -->|W3D2| cap --> ws --> page
```

## What changed from the `3d_wireframe` baseline

| Area | v2 baseline | v3 HostNode migration |
| --- | --- | --- |
| DepthAI API | 2.30.0 `ColorCamera`/`MonoCamera`/`XLinkOut` | 3.13.0 `Camera`, `StereoDepth`, `VideoEncoder`, `ImageManip`, Python `HostNode` |
| Depth/RGB pairing | independent latest-wins queues | device-synchronized `HostNode` inputs (`link_args(depth, rgb)` + `runSyncingOnDevice()`) |
| Depth cell reduction | every 4th pixel (160x90 sample) | 4x4 cell median excluding zeros, round half up |
| Validity hold | browser-side per-page arrays | host node `WireframeProcessor`, global `StabilizationConfig`, reset on hold change |
| Wire packet | `W3D1` with `seq,t_ms,fps,dropped,cols,rows,depth_len,rgb_len` | `W3D2` adds `sync_skew_us,fresh_cells,held_cells,edge_rejected_cells,sparse_cells` |
| WebSocket protocol | protocol 1, depth config only | protocol 2, `hello`/`/healthz` expose `stabilization`; `stabilization_config` command |
| Stereo filter config | confidence/median/speckle | confidence/median/speckle plus temporal/spatial filters (from the Rust stabilization work) |
| Page | client-side validity hysteresis | renders host-stabilized `W3D2` depth, HUD seq/sync/held, sends `stabilization_config` |

Key modules:

- `host/pipeline.py` — DepthAI 3.13 graph, `input_align` with one fallback to
  `stereo.setDepthAlign(CAM_A)` if the device rejects `inputAlignTo`.
- `host/wireframe_node.py` — `WireframeNode(dai.node.HostNode)`, device-side input sync
  (`runSyncingOnDevice()`), synchronized pairing, `PacketClock`, `sync_skew_us`,
  sequence-gap accounting, diagnostics, and `W3D2` emission while enabled.
- `host/packets.py` — `WireframeProcessor`: stride-aware 4x4 reduction, 4-sample freshness
  gate, 100 mm discontinuity rejection, validity-hold history, and `W3D2` validation.
- `host/capture.py` — host output queue drain, safe pipeline teardown
  (`_close_device_if_open()`), protocol 2 `hello`/`status`, depth and stabilization
  config application, latest-wins preview and packet hubs.
- `host/server.py` — protocol 2 WebSocket command handling including
  `stabilization_config`.
- `host/static/app.js`, `index.html`, `style.css` — `W3D2` parser, host-side validity
  hold control, `stabilization` adoption from `hello`/`/healthz`, HUD seq/sync/held,
  and the running project/commit banner.
- `host/tests/` — 41 no-device tests covering processing, `HostNode`/clock, filters,
  protocol 2, stabilization config, build metadata, safe teardown, and HTTP/WS routes.

## Verification evidence

### No-device tests and static checks

- `python -m unittest discover -s tests -v` in `oak3d-v3-py312`: **41 tests passed**.
- `node --check host/static/app.js`: clean.
- Synthetic processor benchmark: **5.91 ms/frame** for 640x360 depth (20% zero) + 160x90
  RGB, 72,200-byte packet (well below the 66 ms frame budget at 15 fps).

### Baseline (DepthAI 3.13, pre-HostNode) hardware soak

Server container:
`docker run --rm --name oak-3d-v3-baseline --privileged -p 0.0.0.0:8081:8081 -v /dev/bus/usb:/dev/bus/usb -v "$PWD/3d_wireframe_v3/host":/app -w /app oak3d-v3-py312 python -u main.py --host 0.0.0.0 --port 8081`.
Command: `soak_client.py --duration 600`, one WebSocket subscriber enabled, `/healthz`
sampled at 1 Hz. Raw summary: [baseline-soak-summary.json](baseline-soak-summary.json);
server log: [baseline-server.log](baseline-server.log).

| Metric | Result |
| --- | --- |
| Server / pod | `oak-3d-v3-baseline`, align `input_align`, device `DM1098OAKD_WIFI` |
| Soak elapsed | 600.0008 s |
| Hello protocol | 1 (`W3D1`) |
| Packets received (total / during soak) | 9,001 / 9,000 |
| Malformed packets | 0 |
| Packet gaps > 2 s / max gap | 0 / 84.6 ms |
| Sequence regressions | 0 (`540` → `9540`) |
| Health window / `running` states | 600 / 600 |
| `frames_sent` | `540` → `9532` (0 non-monotonic) |
| Average sent FPS / min reported FPS | 14.998 / 14.0 |
| Health error states | none |
| Last header | `seq=9540`, `fps=15`, `dropped=0`, `depth_len=28800`, `rgb_len=43200` |

### HostNode protocol and stabilization check

Short pre-soak sample (not part of the 10-minute soak below), recorded with HostNode's
default host-side input sync before final device-side sync pinning. Raw JSON:
[hostnode-protocol-check.json](hostnode-protocol-check.json).

- `/healthz`: state `running`, `error=null`, `frame_error=null`, device
  `DM1098OAKD_WIFI`, USB `HIGH`, DepthAI `3.13.0`, cameras `CAM_A/CAM_B/CAM_C`.
- `hello`: `protocol=2`, grid `160x90@4`, `depth_config` present, default
  `stabilization={"validity_hold":2}`.
- `stabilization_config` updates applied and visible in both `/healthz` and a new
  connection's `hello`: `4→4`, `9→5` (clamp), `-1→0` (clamp), `"bad"→2` (reset),
  `2→2`.
- 30 consecutive `W3D2` packets checked for magic, header length alignment, exact header
  keys, payload lengths (`8 + header_len + 28800 + 43200`), monotonic unique `seq`, and
  non-negative `sync_skew_us`; `seq 66..95`, last `sync_skew_us=141 µs` (max `148 µs`),
  last cell counts `fresh=609`, `held=180`, `edge_rejected=0`, `sparse=64`.

### HostNode hardware soak (10 minutes)

Server container:
`docker run --rm --name oak-3d-v3-hostnode --privileged -p 0.0.0.0:8081:8081 -v /dev/bus/usb:/dev/bus/usb -v "$PWD/3d_wireframe_v3/host":/app -w /app oak3d-v3-py312 python -u main.py --host 0.0.0.0 --port 8081`.
Command: `soak_client.py --duration 600`, one WebSocket subscriber enabled, `/healthz`
sampled at 1 Hz. Raw summary: [hostnode-soak-summary.json](hostnode-soak-summary.json);
server log: [hostnode-server.log](hostnode-server.log) (includes
`Connected: DM1098OAKD_WIFI | USB HIGH | align input_align` and the stabilization
updates above).

| Metric | Result |
| --- | --- |
| Server / pod | `oak-3d-v3-hostnode`, align `input_align`, device `DM1098OAKD_WIFI` |
| Soak elapsed | 600.0005 s |
| Hello protocol | 2 |
| Packets received (total / during soak) | 9,002 / 9,000 |
| Packet magic | `W3D2`: 9,002 |
| Malformed packets | 0 |
| Packet gaps > 2 s / max gap | 0 / 109.0 ms |
| Sequence regressions | 0 (`205` → `9206`) |
| Health window / `running` states | 600 / 600 |
| `frames_sent` | `205` → `9198` (0 non-monotonic) |
| Average sent FPS / min reported FPS | 15.0001 / 14.0 |
| Health error states | none |
| Last header | `seq=9206`, `t_ms=615026`, `fps=15.0`, `dropped=0`, `sync_skew_us=126`, `fresh_cells=827`, `held_cells=188`, `edge_rejected_cells=0`, `sparse_cells=100` |

Sequence numbers are absolute for the server lifetime; the HostNode soak started after the
protocol check. This soak also ran with HostNode's default host-side input sync; after
pinning device-side sync, the check below verified the final graph on hardware. A
pre-existing page subscriber was already present during both soaks (`subscribers=2`,
`preview_subscribers=1` in `/healthz`); the browser proof below used a fresh, separately
controlled Chromium tab.

### Device-side sync, teardown, and reconnect check

Raw JSON: [hostnode-device-sync-check.json](hostnode-device-sync-check.json); server log:
[hostnode-device-sync-server.log](hostnode-device-sync-server.log).

During live reconnect testing, `_PipelineSession.teardown()` called `device.close()` after
`pipeline.stop()`. DepthAI 3.13's `pipeline.stop()` already closes the device
(`device.isClosed() == True`); the redundant close logged `Device with id
14442C1021A85BD700 has crashed` and wrote a crash dump. `_close_device_if_open()` now skips
`close()` when `isClosed()` is true in both session teardown and `_discard_bundle()`;
`TeardownTest` in `host/tests/test_pipeline.py` pins both paths. After the fix, against the
live server with device-side `runSyncingOnDevice()` sync:

| Check | Result |
| --- | --- |
| Device / model | `DM1098OAKD_WIFI`, `align input_align`, `hello protocol=2`, default `validity_hold=2` |
| Device-synced packets | 30 `W3D2` packets, `seq 75..104`, last `sync_skew_us=126`, `fresh=773`, `held=150` |
| Enable / preview | Subscribers `1→2`; `/preview.mjpg` returned 4096 bytes |
| Second-client stabilization | Set `validity_hold=4`; new connection's `hello` and `/healthz` read `4`; restored `2` |
| Reconnect | Observed `reconnecting`; resumed `running`, `error=null`, 30 packets starting `seq=105` (previous last `104`), all strictly increasing; `/preview.mjpg` returned 4096 bytes after |
| Disable / cleanup | Subscribers returned `2→1`; 0 packets drained after disable and no packet for 1 s; closing returned subscribers to `1` |
| Server log | `Connected: DM1098OAKD_WIFI` twice, `reconnect requested`; zero `has crashed` or crash-dump lines |
| Post-check health | `state=running`, `error=null`, `frame_error=null`, `frames_sent=183`, `fps=15.0` |

### Browser proof

Headless Chromium (`wireframe-proof` tab) against the live HostNode server:

- Page loaded with device `DM1098OAKD_WIFI` / `14442C1021A85BD700`; HUD state `running`,
  receive FPS `15.0`, render FPS `13.0`, `seq=9488`, vertices `227`, links `347`,
  coverage `4.4%`, sync `117 µs`, held `102`; status error/frame-error/message all empty.
- Wireframe canvas (`1600x939`) had non-background pixels; color preview loaded at
  `640x360`; depth thumbnail (`192x108`) drew non-background pixels.
- `Save PNG` downloaded a valid `1600x939` RGBA PNG (`315,824` bytes); retained at
  [browser-export.png](browser-export.png).
- `Export PLY` downloaded a valid ASCII PLY (`9,014` bytes) declaring and containing
  `237` vertices; retained at [browser-export.ply](browser-export.ply). Vertex bounds:
  `x ∈ [-0.796, 0.071] m`, `y ∈ [-0.194, 0.189] m`, `z ∈ [0.545, 2.529] m`.
- Validity hold control wired end to end: pressing `ArrowRight` twice moved the range
  input `2→4` and `/healthz` reported `validity_hold=4`; pressing `ArrowLeft` twice
  restored `4→2` and `/healthz` reported `2`.
- Screenshot: [browser-wireframe.png](browser-wireframe.png).
- Refreshed after the final device-sync/teardown change against the live server: zero
  console/page errors; HUD `running`, receive `15.0`, render `14.0`, `seq=607`,
  vertices `590`, links `954`, coverage `11.4%`, sync `140 µs`, held `352`; preview
  `640x360`; depth confidence `200→180` reflected in `/healthz`; preset save/load
  restored `180` and delete returned the option list to `no presets`; restored `200` in
  `/healthz`; both PNG/PLY export buttons remain present (artifacts above are from the
  earlier proof run).
- The page banner was verified live in Chromium against the restarted server: it showed
  `project 3d_wireframe_v3` and the `build.commit` supplied in `OAK3D_COMMIT` via
  `hello`/`/healthz`. Fullscreen targets the stage only, so the banner is hidden in
  fullscreen.

## Notes and limits

- The `StereoDepth` log still prints the pre-existing warning that the `inputAlignTo`
  input is distorted and suggests `enableUndistortion=true`; this was present on the
  baseline soak too and does not stop frames.
- `device.getMxId()` emits a DepthAI 3.13 `FutureWarning` suggesting `getDeviceId()`;
  the reported MXID matches the board serial in both soaks.
- The 10-minute HostNode soak predates explicit device-side `runSyncingOnDevice()` pinning
  and the teardown double-close guard; the final graph is covered by the device-side
  sync/reconnect check above (30 packets before and after reconnect, zero crash lines).
- The baseline and HostNode soak raw logs show the same non-fatal `inputAlignTo` warning;
  `/dev/ttyUSB0` and the ESP32 were never opened.
- Historical `specs/3d_wireframe_with_admin_page*.md` describe the 2.30.0 baseline
  (`W3D1`/browser-side hold); the current behavior is this report and the README.

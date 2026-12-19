# Rust wireframe POC with passive ESP32 monitor — implementation summary

Status: implemented; deterministic tests, Xtensa build, container image/`ldd`,
no-device checks, and a partial live host/RVC2/browser path with `--no-esp32`
are verified as recorded in [poc-verification.md](poc-verification.md). The
ESP32 gate is blocked (board revision v1.0, below the no_std `esp-hal` 1.3.0
monitor's ≥3.0 requirement): the Rust monitor was not flashed, and
ESP32/SPI/UART-safety proof is unverified. On the live RVC2 path, W3D1 packets,
MJPEG, previews, dual-tab disable semantics, reconnect, and host restart
recovery were observed, but the RVC2 repeatedly crashed (`X_LINK_ERROR`) and the
camera scene produced zero valid vertices, so wireframe geometry/drag-wheel
rendering and continuous 15 fps capture are failed/unverified.

Scope: create an isolated `3d_wireframe_rust/` compatible-core POC for the
existing `3d_wireframe/` path. This work does not modify `3d_wireframe/` or any
existing ESP-IDF project.

## Data flow

```mermaid
flowchart LR
  camA["CAM_A color 640x360"]
  camBC["CAM_B / CAM_C mono 640x400"]
  stereo["StereoDepth HighDetail<br/>aligned to CAM_A 640x360"]
  manip["ImageManip<br/>160x90 RGB888i"]
  enc["VideoEncoder<br/>MJPEG q70"]
  spi["SPIOut spipreview bus 0"]
  esp["ESP32 no_std monitor<br/>GET_SIZE/GET_MESSAGE/POP"]
  uart["UART0 115200<br/>W3S1 summaries"]
  queues["oak-capture thread<br/>latest-wins queues"]
  ws["/ws W3D1 packets"]
  mjpeg["/preview.mjpg"]
  page["browser page<br/>fixed-parameter canvas"]
  host["host UART reader<br/>read-only"]
  health["/healthz"]

  camBC --> stereo --> queues
  camA -- "RGB888i" --> stereo
  camA -- "NV12" --> manip --> queues
  camA -- "NV12" --> enc
  enc -- "MJPEG" --> queues
  enc -- "bitstream" --> spi --> esp --> uart --> host --> health
  queues -- "W3D1 binary" --> ws --> page
  queues -- "JPEG" --> mjpeg --> page
  page -->|"enable / reconnect"| ws
```

The host owns the single DepthAI `Device`; the ESP32 is a passive observer with
no control authority over Enable or Reconnect.

## Files

| Path | Contents |
| --- | --- |
| `src/packet.rs` | Stride-safe depth sampling, RGB copy, `W3D1` header/JSON encoding, validation errors |
| `src/capture.rs` | DepthAI v3.12 graph, queues, fallback alignment path, latest-wins broadcast, reconnect/teardown, health status, mock API |
| `src/monitor.rs` | Read-only UART lifecycle, DTR/RTS clearing, bounded line parser, strict `W3S1` validation, stale-offline transition, `esp32` health projection |
| `src/server.rs` | Embedded static assets, `/healthz`, `/preview.mjpg`, `/ws`, Origin middleware, RAII subscriber guards, WS/MJPEG loops, network tests |
| `src/main.rs` | CLI parsing, host/monitor startup order, trusted-network warning, graceful SIGINT/SIGTERM shutdown |
| `static/index.html`, `app.js`, `style.css` | Self-contained fixed-parameter page, canvas renderer, MJPEG/depth previews, health polling, reconnect logic |
| `esp32/src/protocol.rs` | 256-byte SPI frames, CRC-16/Modbus, command encoding, fixture-compatible decoder, bounded resync parser |
| `esp32/src/receiver.rs` | Host-testable `SpiXfer` state machine, handshake timeout, chunked `GET_MESSAGE` receive, POP handling, abort counters |
| `esp32/src/stats.rs` | Five-second window FPS, state transitions, cumulative counters, `W3S1`/`W3F1` formatting |
| `esp32/src/main.rs` | `no_std` ESP32 entry point, SPI2 mode 1 at 16 MHz, GPIO wiring, UART0 logging, five-second summary loop |
| `esp32/tests/fixtures/*.bin` | Full 256-byte `get_size`, `get_message`, and `pop_message` reference packets |
| `vendor/depthai-rs/`, `vendor/depthai-rs.patch` | Pinned DepthAI binding revision with only the SPIOut setter additions |
| `docs/adr/0001-depthai-v3-poc.md`, `0002-esp32-spi-monitor.md` | Binding pin rationale and passive-monitor/read-only-UART boundary |
| `Dockerfile`, `.dockerignore` | Ubuntu 24.04 multi-stage native build, bundled runtime libraries, runtime image |
| `README.md` | Operator guide, fixed parameters, wiring, build/flash/run/teardown, measurement commands |
| `reports/poc-verification.md` | Test/build/footprint evidence and hardware-gate proof |

Extended `CONTEXT.md` with the **Monitor** and **Summary** vocabulary terms.

## Implementation notes

### Dependency and vendoring

- Package `oak3d` uses edition 2024, `rust-version = "1.85"`, pinned direct
  dependencies, release `opt-level = "z"`, thin LTO, one codegen unit, abort
  panics, and stripped symbols. `build.rs` adds only the `$ORIGIN` rpath.
- Vendored `depthai-rs` at upstream revision
  `80b84d470fb3abd72e6520fc453aef4d1c44f73d` without nested `.git` metadata,
  license preserved, and feature `v3-12-0`.
- The only binding change is the two SPIOut C wrapper functions
  `dai_spi_out_set_stream_name` and `dai_spi_out_set_bus_id`, their
  `generate!` entries, and the safe `SPIOutNode` wrapper (`new`,
  `set_stream_name`, `set_bus_id`, `input`) that rejects embedded NULs.
  DepthAI-Core and all other bindings remain upstream defaults.
- ADR 0001 records why published `depthai 0.1.3` is insufficient (no CAM_A
  alignment/calibration API) and that `HighDetail` is not claimed to match the
  old v2 filter configuration. ADR 0002 records the passive ESP32 boundary and
  read-only host UART lifetime.

### `W3D1` packet

- `encode_packet` validates exact 640×360 depth and 160×90 RGB dimensions,
  per-pixel byte sizes, minimum row stride, and buffer length before indexing.
  Malformed inputs return descriptive `PacketError` values; malformed strides
  cannot panic.
- Depth is sampled at source `(x*4, y*4)` with per-row striding and converted
  from native `u16` to little-endian bytes; zero depth remains zero. RGB is
  copied row by row without filtering or interpolation.
- Layout is `W3D1 | u32_le(header_len) | space-padded compact JSON header |
  depth | rgb`; header keys are `seq`, `t_ms`, `fps` (one decimal), `dropped`,
  `cols`, `rows`, `depth_len`, `rgb_len`. Payload sizes are 28,800 and 43,200
  bytes.

### Capture and graph

- Opens `Device::new()`, requires `DevicePlatform::Rvc2`, checks connected
  `CAM_A`/`CAM_B`/`CAM_C`, extracts `device.info()` and CAM_A intrinsics at
  640×360, and maps platform/camera names explicitly to `"RVC2"` and
  `"CAM_A"`/`"CAM_B"`/`"CAM_C"`.
- Builds the exact graph: CAM_A NV12 + RGB888i at 640×360; CAM_B/C GRAY8 at
  640×400 with crop; `StereoDepth` `HighDetail` with left-right check,
  subpixel, 640×360 output, and `inputAlignTo` from CAM_A RGB888i; MJPEG
  `VideoEncoder` at quality 70; `SPIOut("spipreview", bus 0)` receiving only
  `enc.bitstream()`; `ImageManip` producing 160×90 RGB888i.
- On RVC2 alignment rejection, tears down the complete session and builds one
  fresh fallback pipeline with `set_depth_align(CamA)`, omitting the alignment
  output/link. No retry loop and no publication of unaligned depth.
- The dedicated `oak-capture` thread owns Device, Pipeline, nodes, and native
  queues. Depth/RGB are paired latest-wins; preview frames are copied only when
  a preview subscriber exists. Broadcasts use capacity-1 channels so slow
  clients lag and skip to the newest item.
- Status has no runtime depth-config field and reports
  `"stereo_preset":"HIGH_DETAIL"`. Reconnect clears device/error fields,
  preserves `seq`, `frames_sent`, and timestamp history, and restarts per-open
  `t_ms`. Teardown explicitly stops the pipeline, drops pipeline-owned handles,
  closes the device best-effort, and clears session-local frame state.

### ESP32 `no_std` monitor

- Implements the existing C reference wire contract: `0xAA`, 252-byte payload,
  CRC-16/Modbus little-endian, `0x00`; explicit zero-filled encoding for
  `GET_SIZE` (0), `GET_MESSAGE` (2), and `POP_MESSAGE` (6) with `spipreview`
  NUL-terminated at bytes 16–26. Fixtures match the spec CRCs and SHA-256
  values.
- Two-buffer parser checks start/CRC/end, resynchronizes after malformed
  packets, and cannot index outside either buffer. Receiver sends each command
  immediately, waits for active-low handshake with a 250 ms timeout before
  receive/chunk reads, accepts short final chunks, aborts current messages on
  CRC/protocol/timeout errors, and best-effort POPs without resets.
- Statistics emit the exact `W3S1` schema every five seconds with actual
  elapsed-time FPS rounding, IDLE/STREAMING/STALLED state transitions, cumulative
  counters, byte min/max, magic, and first-completion `W3F1` evidence.
- Main configures SPI2 master at 16 MHz mode 1 on MOSI GPIO13, MISO GPIO12,
  SCLK GPIO14, CS GPIO15, with active-low GPIO2 input pull-up; GPIO12 is never
  driven as output. UART0 uses 115200 8N1. The crate has no allocator,
  FreeRTOS, radio, async executor, HTTP server, or JPEG store.
- ESP32 release build uses `esp-bootloader-esp-idf` linker scripts via
  `-Tlinkall.x` and no flash/reset runner. The merged image is generated only
  with `--min-chip-rev 3.0`; it was not flashed because the attached board is
  revision v1.0.

### UART bridge

- Opens the UART read-only before any DepthAI opening with
  `O_NOCTTY | O_NONBLOCK`, raw 115200 8N1, no flow control, `VMIN=0`,
  `VTIME=0`, HUPCL cleared, and `TIOCEXCL` best-effort. Immediately clears only
  `TIOCM_DTR | TIOCM_RTS`; fails closed if the ioctl fails and never writes to
  the UART.
- Uses `AsyncFd` (not `serialport`/`tokio-serial`) and a bounded 4 KiB line
  parser. Overflow discards through the next newline and increments
  `parse_errors`. Recognizes `W3S1 `/`W3F1 ` after ESP log prefixes, ignores
  unrelated lines, validates every summary before replacing last state, and
  logs recognized records as `ESP32 <payload>`.
- Health exposes the additive `esp32` object: before contact only
  `{"state":"offline","last_summary_ms":null,"parse_errors":0}`; after 12 s
  without a valid summary it projects `offline` while retaining counters.
  The ignored `esp32_uart_preflight` test checks two open/close cycles, rising
  uptime, and absence of reset lines; it was not run under the hardware gate.

### Server, CLI, and browser

- Routes: `/`, `/app.js`, `/style.css` (embedded, `no-cache`);
  `/healthz` (`no-store`, HTTP 200 even on device error); `/preview.mjpg`
  (`multipart/x-mixed-replace; boundary=frame`, `no-store`, three-chunk
  framing with shared `Bytes` and RAII preview guard); `/ws`.
- `/ws` origin middleware allows missing Origin and requires HTTP/HTTPS
  authority equality with `Host`; mismatch returns `403` with exactly
  `forbidden origin\n` before upgrade. After upgrade it sends hello protocol
  1, starts disabled, handles `enable` boolean idempotently through RAII
  guards, handles `reconnect`, ignores malformed commands without closing,
  and pings every 30 seconds.
- CLI accepts only `--host`, `--port` (1..65535), `--fps` (1..60),
  `--esp32-uart`, and `--no-esp32`, rejecting conflicts/unknown/missing
  values. Startup order is monitor, capture, then HTTP serve; shutdown stops
  accepting HTTP, performs bounded capture/pipeline stop, then stops the UART
  reader.
- The page uses only local assets: one canvas, state/error text, Enable,
  Reconnect, counters, read-only ESP32 summary, 640×360 MJPEG preview, and
  192×108 depth thumbnail. Renderer parameters are fixed: Turbo colormap,
  width 1.0, alpha 0.85, background `#0b0d10`, depth 300–5000 mm, 96×54 grid,
  100 mm discontinuity, 600 mm max link, smoothing 0, FOV 55°, 15 FPS cap.
  It ports the selected rounded sampling, deprojection, orbit/zoom, depth
  bucket ordering, metric-depth Turbo coloring, and thumbnail rules. No
  sliders, depth presets/localStorage, points, invalid marks, auto-rotate,
  fullscreen, export, or admin surface.

### Container and docs

- `Dockerfile` has build, bundle, and runtime stages on Ubuntu 24.04. Build
  runs `cargo test --release --locked` then `cargo build --release --locked`
  with Rust 1.98.0 and upstream DepthAI native defaults; bundle copies
  `oak3d` and top-level `*.so*`; runtime installs USB/udev/OpenSSL/dw/elf/
  stdc++/gcc libs and sets `LD_LIBRARY_PATH=/app`.
- `.dockerignore` excludes target directories, `.git`, reports/screenshots,
  and the generated `esp32/oak3d-esp32.bin`.
- `README.md` documents only the POC's behavior, wiring, fixed parameters,
  build/run/teardown/flash gates, UART schema, no-auth Tailscale trust
  boundary, and measurement commands.

## Verification summary

| Check | Result |
| --- | --- |
| ESP32 host tests (`cargo +esp test --release --lib ... --target x86_64-unknown-linux-gnu --locked`) | 19 passed |
| Host release tests (`cargo +1.90.0 test --release --locked`) | 23 passed, 1 ignored (`esp32_uart_preflight`) |
| SPI fixture SHA-256s | All 3 match spec |
| Xtensa release build | ELF text/data/bss `52,349 / 1,840 / 195,024` bytes |
| Merged ESP32 image | 167,088-byte existing artifact, unflashed (not regenerated under the blocked gate) |
| Docker image `oak-3d-rust:local` | present; `ldd /app/oak3d` has 0 `not found` |
| Container binary / bundled libs / image | `54,113,232` / `114,924,008` / `251,179,003` bytes |
| Crate counts (normal edges, excluding root) | Host 7 direct / 233 total; firmware 5 direct / 136 total |
| ESP32 chip/flash gate | revision v1.0 (<3.0), MAC `98:cd:ac:88:57:a4`; flash `20/4016` 4 MB, strapping 3.3 V; `ESP32_GATE=blocked` |
| Live host (`--no-esp32`) | `/healthz` HTTP 200 `state="running"`, mxid `14442C1021A85BD700`, RVC2, cameras CAM_A/B/C, intrinsics present, `HIGH_DETAIL`, grid `{160,90,4,640,360}`, errors null, esp32 exact offline object |
| Live MJPEG (before browsers) | 318,532-byte capture with multipart `--frame` and `FF D8` markers (retried across RVC2 crash windows); afterwards `subscribers=0`, `preview_subscribers=0`, `frames_sent=0` |
| Browser page A packets/previews | 3 packets validated `seq 0,1,2`, `byteLength 72,108`, grid 160×90, `depth_len 28,800`, `rgb_len 43,200`; color preview `complete=true` 640×360; depth thumbnail 12,586 non-background pixels |
| Browser geometry and drag/wheel | **failed/unverified**: zero valid vertices; depth 8,558–12,836 mm vs fixed 300–5000 mm; canvas hash unchanged for initial/drag/wheel (`70f8a59a…`) |
| Dual-tab disable semantics | passed: subscribers 2→1→2→1, `preview_subscribers=2`; controls exactly `#enable`/`#reconnect`; B disabled canvas 709 light pixels over `#0b0d10`; A advanced while B disabled (`frames 5→6`, seq `4→5`); B advanced while A disabled (`frames 2→3`, seq 6) |
| Reconnect (page B) | passed with transient `error` observed: states `reconnecting → error → running`; pre `seq=7, t_ms=175899, frames_sent=8`; post `seq=8, t_ms=25357, frames_sent 9→10`; sentinel intact; WS conns `2→2`; preview hash `cae993c9→d6e0bfb5`; HUD seq 9 |
| Graceful stop/restart (page B open) | host-side passed: `docker stop` rc 0, lsof empty, relaunch fresh `Connected:`, new WS conn first host `seq=0`, subscribers=1, preview hash changed, HUD resumed; ESP32 continuity **unverified** |
| Live idle / active RSS | `461,772` / `424,016` KiB (`docker top oak-3d-rust -o pid,rss,comm`, 30 s each) |
| No-device container run | `/healthz` HTTP 200 `state="error"`, `device=null`, exact offline `esp32`; page title/controls/error text/`ESP32 offline` verified; stopped and removed |
| Teardown | live/no-device containers stopped with `docker stop -t 10` (exit 0) and removed; no `oak` containers; `/dev/ttyUSB0` unowned; ESP32 not flashed or reset |

### Hardware-blocked and observed live limitations

- The attached ESP32 reports `ESP32-D0WD (revision v1.0)`, below the `esp-hal`
  1.3.0 requirement of ≥3.0. The existing merged image was not regenerated or
  flashed; no Rust boot banner, `W3S1`, ignored `esp32_uart_preflight`,
  `W3F1`/`W3S1` streaming, monitor reconnect continuity, or ESP32-side
  `STALLED` capture was observed. All are **unverified**.
- The 4 s DTR/RTS-safe UART capture while `oak-idle` held the RVC2 captured 67
  bytes of esptool-style text (`Timeout: no response from remote device...` /
  `failed to recv packet`), with no `frame` lines; a repeat capture produced the
  same bytes with no other `lsof /dev/ttyUSB0` owner. The revision gate prevents
  flashing the Rust monitor, and no fallback firmware was substituted.
- The live host path with `--no-esp32` was exercised on the real RVC2:
  `Connected:` logs, `/healthz`, W3D1 packets, MJPEG, previews, dual-tab disable
  semantics, reconnect, graceful host restart, no-device behavior, and
  idle/active RSS were observed. The RVC2 repeatedly crashed (`X_LINK_ERROR`,
  crash dump `RTEMS_FATAL_SOURCE_EXCEPTION` / bad trap 9) roughly every 12 s
  cycle, so continuous 15 fps capture is **unverified**.
- The camera scene produced zero valid geometry (nonzero depth 8,558–12,836 mm
  vs the fixed 300–5000 mm renderer range), so valid vertices/links/coverage and
  drag/wheel canvas changes are **failed/unverified**; the saved screenshot
  contains no wireframe geometry.
- No ESP32/SPI/UART-safety success is claimed. The `/healthz.esp32` object
  remained exactly `{"state":"offline","last_summary_ms":null,"parse_errors":0}`
  throughout the live runs, and no synthetic frames or old reports were used as
  current hardware evidence.

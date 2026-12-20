# 3d_wireframe_rust — compatible-core Rust POC

POC-only rebuild of the core path in `3d_wireframe/`: one Rust host owns the
RVC2 over USB, runs a DepthAI host node that pairs synchronized depth + RGB
into `W3D2` packets, serves MJPEG, and serves the reference wireframe page with
runtime depth configuration and presets. A passive `no_std` Rust ESP32-WROOM
monitor observes the RVC2's SPI
`spipreview` stream and reports independent transport summaries over UART0.

The ESP32 monitors only SPI preview activity. Its counters are not proof of
full pipeline health and it has no control authority: Enable and Reconnect stay
host-local.

## Behaviour and parameters

- DepthAI v3.12.0 via the vendored `depthai-rs` revision
  `80b84d470fb3abd72e6520fc453aef4d1c44f73d` with SPIOut setters, stereo
  initial/runtime config helpers, and the USB speed getter added
  (`vendor/depthai-rs.patch`). Published `depthai 0.1.3` lacks `CAM_A`
  alignment/calibration support. v3 supports this board in USB peripheral
  mode, not standalone `.dap` applications.
- Stereo uses the v3 `Default` preset (the reference density preset equivalent:
  extended disparity off, 3 subpixel bits) and runs the reference filter
  contract at runtime: confidence 0..255, median `MEDIAN_OFF`/`KERNEL_3x3`/`KERNEL_5x5`/
  `KERNEL_7x7`, speckle on/off, temporal filtering enabled (`VALID_2_IN_LAST_4`,
  alpha 0.4, delta 0), and spatial filtering disabled (hole-filling radius 2,
  alpha 0.5, delta 0, 1 iteration). WebSocket `depth_config` commands accept
  nested `temporal` and `spatial` objects, update status, and send
  `StereoDepthConfig` to the live stereo `inputConfig` queue; missing or null
  fields keep their current value, malformed values normalize to reference
  defaults.
- Packet: `W3D2 | u32_le header_len | JSON header | depth 160x90 u16_le mm |
  RGB 160x90x3`; a host node consumes synchronized depth + RGB, reduces 4x4
  depth blocks to grid cells with a global validity hold, emits header
  aggregates, and the JSON is space-padded to a 4-byte multiple.
- Browser defaults: enabled, Turbo colormap, line width 1.0, alpha 0.85,
  background `#0b0d10`, depth 300/5000 mm, grid 96x54, discontinuity 100 mm,
  max link 600 mm, smoothing 0, FOV 55°, render cap 15 FPS, depth speckle on,
  temporal filter on, spatial filter off. Validity hold is a global host
  stabilization setting (default 2 frames) edited by the page and shared
  through `hello`/`/healthz`; smoothing only smooths valid depth. Render and
  depth controls, presets, snapshots (PNG/PLY), fullscreen, auto-rotate, and
  localStorage match `3d_wireframe/host/static/`.
- Browser renderer: WebGL2 instanced lines by default, with an automatic
  Canvas2D fallback when WebGL2 initialization fails (`?renderer=canvas2d`
  forces the fallback). Geometry rebuilds use the embedded raw WASM kernel
  `static/geom.wasm` with an equivalent JS fallback when WASM is unavailable.
  Both paths use DPR-aware backing stores and share the HUD, controls, presets,
  depth config, and PNG/PLY exports.
- Unsupported in this POC: admin pages, Wi-Fi/HTTP/JPEG storage on the ESP32,
  and compatibility stubs for any omitted feature.

## Host build

Requirements: Linux with Clang 18 (`LIBCLANG_PATH=/usr/lib/llvm-18/lib`),
CMake, Ninja, pkg-config, Python 3, autotools, libudev, OpenSSL, NASM, libdw,
libelf, zip/unzip, and Rust 1.98.0. DepthAI's native build uses its upstream
defaults and downloads/builds DepthAI-Core and OpenCV into `~/.depthai-rs`.

```sh
cd 3d_wireframe_rust
cargo test --release --locked
cargo build --release --locked
cd ..
```

The server embeds `static/geom.wasm` and serves it at `/geom.wasm`. Rebuild it
from `wasm/geometry.rs` after geometry changes (`wasm32-unknown-unknown` target
required; no bindgen or allocator):

```sh
rustc --edition 2021 --target wasm32-unknown-unknown -C opt-level=3 \
  --crate-type cdylib -o static/geom.wasm wasm/geometry.rs
```

Container build and runtime-library check (from the repository root):

```sh
docker build -t oak-3d-rust:local ./3d_wireframe_rust
docker run --rm --entrypoint ldd oak-3d-rust:local /app/oak3d
```

`ldd` must show no `not found`. The image bundles `oak3d` plus any top-level
`target/release/*.so*` into `/app` with `LD_LIBRARY_PATH=/app`.

## UART monitor and ESP32 firmware

### Wiring

| Signal | ESP32 GPIO | OAK-D-IoT-40 / link |
| --- | --- | --- |
| SPI MOSI | GPIO13 | RVC2 SPI MISO |
| SPI MISO | GPIO12 | RVC2 SPI MOSI |
| SPI SCLK | GPIO14 | RVC2 SPI SCLK |
| SPI CS | GPIO15 | RVC2 SPI CS |
| Handshake (active low) | GPIO2 (input, pull-up) | RVC2 SPI handshake |
| UART0 TX | GPIO1 (115200 8N1) | CP2102N USB serial |
| UART0 RX | GPIO3 | CP2102N USB serial |

SPI2 is a 16 MHz master in mode 1 with manual CS and 1 µs pre/post transfer
waits. GPIO12 is a strapping pin and is configured only as MISO input; the
firmware never drives it as an output and never resets the board.

### Firmware build

From the repository root:

```sh
cargo install espup --locked && espup install
source "$HOME/export-esp.sh"
cargo install espflash --locked

cargo +esp test --release --lib \
  --manifest-path 3d_wireframe_rust/esp32/Cargo.toml \
  --target x86_64-unknown-linux-gnu --locked

cd 3d_wireframe_rust/esp32
cargo +esp build --release --locked
xtensa-esp32-elf-size target/xtensa-esp32-none-elf/release/oak3d-esp32
cd ../..
```

The ESP32 must report chip revision 3.0 or newer for esp-hal 1.3.0. Revisions
below 3.0 block this `no_std` firmware; do not flash or substitute C/C++.

### Five-second summary schema

The firmware logs one `W3S1` line every five seconds via `log::info!`:

```text
W3S1 uptime_ms=<u64> state=<IDLE|STREAMING|STALLED> frames=<u64> fps_x10=<u32> last_ms=<u64|NA> bytes=<u64> last_bytes=<u32> min_bytes=<u32> max_bytes=<u32> timeouts=<u64> crc_errors=<u64> protocol_errors=<u64> incomplete=<u64> size_errors=<u64> bad_magic=<u64> magic=<four uppercase hex digits|---->
```

- `frames` counts messages completely received and successfully popped;
  `bytes` excludes SPI framing overhead.
- `fps_x10 = round(completed_frames_in_window * 10000 / actual_elapsed_ms)`
  and the window resets after each summary. All other counters persist until
  firmware reboot.
- `state` is `IDLE` before the first frame, `STREAMING` when the latest
  completion is at most 2000 ms old, otherwise `STALLED`. `last_ms` is that
  age or `NA`.
- `bad_magic` counts complete messages not starting `FFD8`; `magic` is the
  latest two message bytes (`----` when unavailable).
- On the first completed frame after firmware boot the firmware also logs
  `W3F1 seq=1 bytes=<size> magic=<FFD8|---->`.

The host opens `/dev/ttyUSB0` read-only with `O_NOCTTY | O_NONBLOCK`, raw
115200 8N1, clears DTR/RTS immediately, and keeps that single descriptor for
the whole process lifetime. It never writes to the UART, relays recognized
records as `ESP32 <payload>`, and projects an additive `esp32` object into
`/healthz`. Before first contact that object is only
`{"state":"offline","last_summary_ms":null,"parse_errors":0}`; no summary for
12 seconds marks the monitor `offline` while retaining counters.

**One process owns `/dev/ttyUSB0`.** Do not flash, run esptool, or open another
UART reader while the Rust host runs. A privileged process can bypass
`TIOCEXCL`, so check `lsof /dev/ttyUSB0` too.

### Flash gate

Reset or flash the ESP32 only after the OAK host has stopped gracefully and
observed SPI inactivity is proven (timeout-only UART output or two valid
`W3S1` IDLE/STALLED summaries spanning a summary interval with unchanged frame
counters). Silence or unrecognized output is unknown, not idle. If traffic
continues or output is unknown, use the empty-pipeline `oak-idle` procedure in
`jpeg_webserver/README.md` instead of resetting.

With no OAK host running and no UART owner:

```sh
lsof /dev/ttyUSB0
set +u && source ../set_env.sh
python -m esptool --chip esp32 -p /dev/ttyUSB0 chip-id
python -m esptool --chip esp32 -p /dev/ttyUSB0 flash-id
```

Require ESP32 revision >= 3.0, flash voltage 3.3V, manufacturer `20`, device
`4016`, and 4 MB. Generate the merged image without opening the UART:

```sh
cd 3d_wireframe_rust/esp32
espflash save-image --chip esp32 --merge --skip-padding --min-chip-rev 3.0 \
  target/xtensa-esp32-none-elf/release/oak3d-esp32 oak3d-esp32.bin
cd ../..
```

Flash only after the idle checks above:

```sh
python -m esptool --chip esp32 -p /dev/ttyUSB0 --baud 460800 \
  write-flash 0x0 3d_wireframe_rust/esp32/oak3d-esp32.bin
python -m esptool --chip esp32 -p /dev/ttyUSB0 run
```

Require `Hash of data verified`, then read UART with DTR/RTS deasserted before
open and capture the Rust boot banner plus a `W3S1` summary (IDLE after an idle
flash and before any pipeline).

Host UART-safety preflight (no RVC2 pipeline active):

```sh
docker build --target build -t oak-3d-rust-build ./3d_wireframe_rust
docker run --rm --device /dev/ttyUSB0:/dev/ttyUSB0 \
  --entrypoint cargo oak-3d-rust-build \
  test --release --locked esp32_uart_preflight -- --ignored --nocapture
```

The ignored test drains the pre-open backlog, opens/closes the real UART twice,
waits for two summaries per open, and requires uptime to increase across opens
with no newly arriving boot/reset line. Stop on a reset or missing summaries.

## Host run

Prerequisites: firmware flashed and UART preflight passed, `lsusb -d 03e7:`
sees the OAK, no other OAK owner exists, `lsof /dev/ttyUSB0` is empty, and any
old `oak-3d-rust` container has been stopped.

```sh
docker run --rm --name oak-3d-rust --privileged \
  -p 0.0.0.0:8081:8081 -v /dev/bus/usb:/dev/bus/usb \
  --device /dev/ttyUSB0:/dev/ttyUSB0 \
  oak-3d-rust:local --host 0.0.0.0 --port 8081 --fps 15
```

`oak3d` accepts only `--host` (default `0.0.0.0`), `--port` (default 8081,
1..65535), `--fps` (default 15, clamped 1..60), `--esp32-uart` (default
`/dev/ttyUSB0`), and `--no-esp32`. Conflicting `--no-esp32` with
`--esp32-uart`, unknown flags, and missing values are rejected.

On start the host logs:

```text
HTTP: http://0.0.0.0:8081
WARNING: listening on all interfaces; the page has no authentication; expose only on a trusted network (Tailscale)
Connected: <name> | RVC2 | <mxid>
grid 160x90 stride 4
SPIOut: spipreview bus 0
depth config: confidence=200 median=KERNEL_7x7 speckle=true temporal_enabled=true persistency=VALID_2_IN_LAST_4 temporal_alpha=0.4 temporal_delta=0 spatial_enabled=false hole_filling_radius=2 spatial_alpha=0.5 spatial_delta=0 spatial_iterations=1
```

The page and `/healthz` have **no authentication**. Bind localhost or expose
only on a trusted network such as a Tailscale tailnet.

Open `http://127.0.0.1:8081/`. Routes:

- `/` — reference wireframe page (Enable, Reconnect, render/depth controls,
  presets, PNG/PLY export, HUD with sequence, ESP32 summary, 640x360 MJPEG
  preview, 192x108 depth thumbnail).
- `/ws` — WebSocket hello protocol 2 (including `depth_config` and
  `stabilization`) + binary `W3D2` packets and
  `enable`/`reconnect`/`depth_config`/`stabilization_config` commands; Origin,
  when present, must be HTTP/HTTPS with authority matching `Host` (otherwise
  403).
- `/preview.mjpg` — multipart MJPEG snapshot stream (`boundary=frame`).
- `/healthz` — host status (device includes `usb` and `depthai`) plus additive
  `esp32` summary (`Cache-Control: no-store`).

Inspect:

```sh
curl -fsS http://127.0.0.1:8081/healthz | jq .
timeout 3 curl -sN http://127.0.0.1:8081/preview.mjpg > /tmp/oak3d-rust-preview.mjpg || true
grep -aob $'\xff\xd8' /tmp/oak3d-rust-preview.mjpg | head
```

No-device check (no USB mount or device access):

```sh
docker run --rm --name oak-3d-rust-no-device -p 8082:8081 \
  oak-3d-rust:local --host 0.0.0.0 --port 8081 --no-esp32
```

`/healthz` remains HTTP 200 with `state="error"` and `esp32.state="offline"`;
the page shows the device error and keeps Reconnect available.

## Teardown

```sh
docker stop -t 10 oak-3d-rust
docker stop -t 10 oak-3d-rust-no-device
```

On Ctrl-C/SIGTERM the host stops accepting connections, stops the capture
thread/pipeline (bounded 5 s), then stops the UART reader. Confirm the OAK
pipeline stops before the UART closes; after a five-second interval the ESP32
summaries become `STALLED`. Check `/dev/ttyUSB0` has no owner before flashing
or resetting the ESP32 again.

## Measurement commands

```sh
docker top oak-3d-rust -o pid,rss,comm
cd 3d_wireframe_rust
cargo tree --locked --edges normal --depth 1 --prefix none --format '{p}' | tail -n +2 | sort -u | wc -l
cargo tree --locked --edges normal --prefix none --format '{p}' | tail -n +2 | sort -u | wc -l
docker run --rm --entrypoint stat oak-3d-rust:local -c '%s' /app/oak3d
docker run --rm --entrypoint sh oak-3d-rust:local -lc 'du -cbL /app/*.so* | tail -1'
docker image inspect oak-3d-rust:local --format '{{.Size}}'
cd esp32 && xtensa-esp32-elf-size target/xtensa-esp32-none-elf/release/oak3d-esp32
cd .. && cargo +esp tree --locked --manifest-path esp32/Cargo.toml --target xtensa-esp32-none-elf --edges normal --depth 1 --prefix none | tail -n +2 | wc -l
cargo +esp tree --locked --manifest-path esp32/Cargo.toml --target xtensa-esp32-none-elf --edges normal --prefix none | tail -n +2 | sort -u | wc -l
```

Verification evidence (test totals, live log/summary evidence, footprint, and
screenshot reference) is recorded in `reports/poc-verification.md`.

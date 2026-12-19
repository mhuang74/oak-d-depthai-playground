# Rust wireframe compatible-core POC

## Context

Create `3d_wireframe_rust/` as a from-scratch, POC-only rebuild of the core path in `3d_wireframe/`: one Rust host owns the RVC2 over USB, publishes aligned depth + RGB in the existing `W3D1` wireframe packet, serves MJPEG, and serves a newly authored JavaScript canvas page with fixed render settings, orbit/zoom, per-tab Enable, health, and Reconnect. Use DepthAI v3.12.0 through a vendored, minimally extended `depthai-rs` revision, a `std` Rust host, Axum/Tokio, and upstream native build defaults.

Add a passive ESP32-WROOM monitor written in pure `no_std` Rust. The RVC2 sends the same MJPEG encoder output to `SPIOut("spipreview", bus 0)`; the ESP32 validates the existing SPI protocol and prints independent frame/transport summaries every five seconds over UART0. The host reads those summaries on `/dev/ttyUSB0`, relays them to its log, and exposes them in `/healthz` and the page. The ESP32 has no control authority: Enable and Reconnect remain host-local, and SPI statistics describe only the preview stream, not full pipeline health. The deliverable ends after firmware, live hardware, browser, protocol, UART-safety, and footprint verification; it is not a full admin-page parity port.

## Approach

### 1. Create the pinned Rust package and record the architecture boundary

Create this layout; no equivalent Rust implementation exists in the repository:

```text
3d_wireframe_rust/
├── Cargo.toml
├── Cargo.lock
├── build.rs
├── Dockerfile
├── .dockerignore
├── README.md
├── docs/adr/
│   ├── 0001-depthai-v3-poc.md
│   └── 0002-esp32-spi-monitor.md
├── vendor/
│   ├── depthai-rs/                 # source at the pinned revision, plus the SPIOut patch
│   └── depthai-rs.patch            # exact local binding diff and upstream revision
├── esp32/
│   ├── Cargo.toml
│   ├── Cargo.lock
│   ├── .cargo/config.toml
│   ├── espflash.toml
│   ├── tests/fixtures/
│   │   ├── get_size.bin
│   │   ├── get_message.bin
│   │   └── pop_message.bin
│   └── src/
│       ├── lib.rs
│       ├── main.rs
│       ├── protocol.rs
│       ├── receiver.rs
│       └── stats.rs
├── reports/poc-verification.md
├── src/
│   ├── lib.rs
│   ├── main.rs
│   ├── packet.rs
│   ├── capture.rs
│   ├── monitor.rs
│   └── server.rs
└── static/
    ├── index.html
    ├── app.js
    └── style.css
```

Use edition 2024, `rust-version = "1.85"`, binary name `oak3d`, and these exact direct dependencies:

```toml
[dependencies]
axum = { version = "=0.8.9", default-features = false, features = ["http1", "json", "tokio", "ws"] }
tokio = { version = "=1.54.2", features = ["macros", "rt-multi-thread", "net", "signal", "sync", "time", "io-util"] }
serde = { version = "=1.0.230", features = ["derive"] }
serde_json = "=1.0.157"
async-stream = "=0.3.6"
libc = "=0.2.191"
# Vendored upstream revision: 80b84d470fb3abd72e6520fc453aef4d1c44f73d
depthai = { path = "vendor/depthai-rs", features = ["v3-12-0"] }

[dev-dependencies]
tokio-tungstenite = "=0.29.0"
futures-util = "=0.3.34"

[profile.release]
opt-level = "z"
lto = "thin"
codegen-units = 1
panic = "abort"
strip = "symbols"
```

Keep DepthAI default features enabled (`native`, `opencv-download`); the POC accepts and measures upstream OpenCV/RVC4 build overhead rather than forking the native build. Exclude `esp32/` from the host package; it is an independent crate with its own lockfile and Xtensa toolchain. `build.rs` has `fn main()` whose sole statement is `println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");`, so bundled shared libraries resolve beside `oak3d`. Generate and commit `Cargo.lock`; all later builds use `--locked`. `src/lib.rs` declares `pub mod capture;`, `pub mod monitor;`, `pub mod packet;`, and `pub mod server;` for use by `src/main.rs` and tests.

Vendor the `depthai-rs` source archive at revision `80b84d470fb3abd72e6520fc453aef4d1c44f73d` without nested `.git` metadata. Preserve its license and add only:
- `depthai-sys/wrapper/wrapper.h/.cpp`: `dai_spi_out_set_stream_name(DaiNode,const char*)` and `dai_spi_out_set_bus_id(DaiNode,c_int)`, following existing null/error/exception conventions and casting to `dai::node::SPIOut`.
- `depthai-sys/src/lib.rs`: the matching `generate!` bindings.
- `src/spi_out.rs` and `src/lib.rs`: a safe `SPIOutNode::new(Node)` wrapper with `set_stream_name(&str)`, `set_bus_id(i32)`, and `input()`; reject embedded NULs and propagate wrapper errors. The host may construct the registered node with `pipeline.create_node("dai::node::SPIOut")` before wrapping it.

Record the exact diff in `vendor/depthai-rs.patch`; do not change DepthAI-Core, its build options, or any other binding. In ADR 0001, record that the pinned revision is required because published `depthai 0.1.3` lacks CAM_A alignment/calibration; v3 supports this board in USB peripheral mode but not standalone `.dap` applications; the POC uses `HighDetail` rather than claiming equivalence to the old v2 filter configuration. In ADR 0002, record why the ESP32 is a passive monitor, why the two SPIOut setters are vendored, and why UART is read-only on the host.

Extend the root `CONTEXT.md` glossary under `Language` with only these domain terms:
- **Monitor**: The ESP32-WROOM role that observes the RVC2’s SPI preview and reports its transport activity; it does not control the pipeline. _Avoid_: controller.
- **Summary**: A periodic report of SPI preview activity and integrity counters. It is evidence for that stream only, not proof of full pipeline health. _Avoid_: device health, pipeline proof.

### 2. Implement stride-aware `W3D1` sampling and encoding

In `src/packet.rs`, define `SRC_W=640`, `SRC_H=360`, `GRID_W=160`, `GRID_H=90`, `SAMPLE_STRIDE=4`, `DEPTH_LEN=28_800`, `RGB_LEN=43_200`, and `MAGIC=b"W3D1"`. Expose:

```rust
pub struct FrameView<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub stride_bytes: usize,
}

pub struct PacketMeta {
    pub seq: u64,
    pub t_ms: u64,
    pub fps: f64,
    pub dropped: u64,
}

pub fn encode_packet(
    meta: PacketMeta,
    depth: FrameView<'_>,
    rgb: FrameView<'_>,
) -> Result<Vec<u8>, PacketError>;
```

Require depth dimensions 640×360 and RGB dimensions 160×90. For each view require `stride_bytes >= width * bytes_per_pixel` and `data.len() >= stride_bytes * (height - 1) + width * bytes_per_pixel`; use 2 bytes per depth pixel and 3 per RGB pixel. Return a descriptive `PacketError` for wrong dimensions, undersized stride, or truncated storage instead of indexing past the buffer.

Sample depth at source `(x*4,y*4)` for `x=0..159`, `y=0..89`, indexing each row by `stride_bytes`. Convert native `u16` millimetres to little-endian with `u16::from_ne_bytes(...).to_le_bytes()`. Copy each RGB row from its strided source into the packet; preserve zero depth as invalid and do no filtering or interpolation.

Serialize a header struct in exact field order `seq,t_ms,fps,dropped,cols,rows,depth_len,rgb_len`; round `fps` to one decimal, use compact `serde_json::to_vec`, pad with spaces to a four-byte multiple, and emit `W3D1 + uint32_le(header_len) + header + depth + rgb`. Preallocate one output Vec and write sampled depth directly into it—do not create intermediate depth/RGB grids. The capture thread wraps the Vec with `axum::body::Bytes::from` once, making subscriber clones cheap.

Add deterministic unit tests with synthetic padded-stride buffers: prove `(0,0)`, `(4,4)`, `(636,356)` land at the expected grid positions; prove RGB row layout; reject wrong dimensions, short strides, and truncated data; verify exact header order, one-decimal FPS, four-byte alignment, 28,800/43,200 payload lengths, and round-trip payload bytes.

### 3. Build the DepthAI v3.12 pipeline and latest-wins capture service

In `src/capture.rs`, reuse the reference lifecycle concepts from `3d_wireframe/host/capture.py`, but construct the v3 graph from the pinned wrapper’s `examples/rgbd_rerun.rs`, `examples/image_manip.rs`, and `examples/video_encoder.rs`.

For each open, call `Device::new()`, require `DevicePlatform::Rvc2` and connected sockets CAM_A/CAM_B/CAM_C, read `device.info()`, and obtain `device.read_calibration()?.intrinsics(CamA,640,360)`. Use `device.info()?.name()` for the name and `device.info()?.device_id()` for MXID; map platform/sockets explicitly to `"RVC2"`, `"CAM_A"`, `"CAM_B"`, and `"CAM_C"`, not wrapper Debug spellings. Serialize only `{fx,fy,cx,cy}` from the `Intrinsics` getters. Fail with an explicit error if the expected cameras are absent; do not remap sockets. Build `Pipeline::new().with_device(&device).build()?` with this exact graph:

- Three `CameraNode`s: CAM_A color, CAM_B left mono, CAM_C right mono, all at the CLI FPS. Link every requested camera output before start; an unused requested output is a graph-validation error.
- Request two CAM_A outputs at 640×360, `ResizeMode::Stretch` for full FOV: NV12 for encoding/ImageManip and RGB888i for stereo alignment.
- Request CAM_B/CAM_C outputs at 640×400 GRAY8, `ResizeMode::Crop`.
- Create `StereoDepthNode`; call `set_default_profile_preset(StereoPresetMode::HighDetail)`, `set_left_right_check(true)`, `set_subpixel(true)`, `set_output_size(640,360)`, and `set_output_keep_aspect_ratio(true)`. Link left/right to `left`/`right`; link CAM_A RGB888i to `inputAlignTo`, the wrapper’s documented non-RVC4 alignment path. Use `stereo.depth()?` directly as the aligned depth output.
- Create `VideoEncoderNode`; validate 640×360 NV12, call `set_default_profile_preset(fps,VideoEncoderProfile::Mjpeg)` and `set_quality(70)`, then link NV12 to `enc.input()?`. Call `set_blocking(false)?` and `set_max_size(1)?` on that input.
- Create the vendored `SPIOutNode`; set stream name `spipreview` and bus ID 0. Set its `in` input nonblocking with maximum size 1. Use only `enc.bitstream()?`: DepthAI declares `bitstream` and `out` mutually exclusive. Link `enc.bitstream()?` both to SPIOut and to the host MJPEG queue. SPI backpressure must not stall depth, RGB, or browser MJPEG.
- Create `ImageManipNode`; set four frame buffers and max output size `160*90*3`. In its initial config clear operations, set output 160×90 with `ImageManipResizeMode::Stretch`, and set RGB888i. Link NV12 to `manip.inputImage()?`; call `set_blocking(false)?` and `set_max_size(1)?` on that input.
- Before `pipeline.start()`, call `create_queue(4,false)` for aligned depth, ImageManip RGB, and `enc.bitstream()?` host MJPEG. Do not call `create_encoded_frame_queue()` or link `enc.out()`. SPIOut has no host queue.

Keep the exact runtime-filter deviations visible: there is no `depth_config` command or status field, no confidence/median/speckle control, and status reports `"stereo_preset":"HIGH_DETAIL"`. Beyond the accepted SPIOut binding addition, do not add wrapper patches for controls outside the POC.

Implement `CaptureHandle` with `start(fps)`, `health()`, `hello()`, `request_reconnect()`, and bounded `stop()`. Under `#[cfg(test)]`, provide a cloneable `mock()` plus `publish_frame`, `publish_preview`, `reconnect_count`, and `set_mock_status`; these start no thread and touch no device. Keep the tests inside the library’s `#[cfg(test)]` targets so this constructor is compiled. A dedicated `std::thread` named `oak-capture` owns Device, Pipeline, nodes, and queues. Share only status behind `RwLock`, stop/reconnect `AtomicBool`s, enabled/preview subscriber `AtomicUsize`s, and `tokio::sync::broadcast::Sender<Bytes>` channels of capacity 1. Receiver lag skips to the newest item; it never grows a queue.

Each 1 ms capture iteration drains all three native queues through `try_next()`, retaining only the newest `ImageFrame` and counting replaced depth/RGB messages. Read host MJPEG as `ImageFrame::as_bytes()?`; copy to `Bytes` only when preview subscribers exist, before dropping the frame. Preview drops do not enter the packet’s `dropped` field. If at least one socket is enabled and both newest depth/RGB frames exist:

- Require `frame.format() == Some(ImageFrameType::RAW16)` at 640×360 for depth and `Some(ImageFrameType::RGB888i)` at 160×90 for RGB.
- Build `FrameView`s from `ImageFrame::as_bytes()?`, `width()`, `height()`, and `stride()? as usize`.
- Encode with `dropped = depth_dropped + rgb_dropped`, `t_ms` since this device loop started, and trailing-one-second send FPS.
- On success broadcast the packet, increment `frames_sent`, append the send timestamp, increment `seq`, and clear `frame_error`.
- On validation/encoding failure set `frame_error`, log at most once per second, and do not publish or advance `seq`.

Drain preview always, but copy/broadcast JPEG only while preview subscribers exist. Pair depth and RGB latest-wins without claiming hardware synchronization.

Use one teardown path for explicit reconnect, capture/open/start failure, and stop: (1) if a pipeline exists, call `pipeline.stop()` and retain any error for logging; (2) drop frame/queue handles, outputs, nodes, and pipeline ownership; (3) call `device.close()` best-effort and drop Device even when start failed; (4) clear session-local newest-frame state. Do not rely on struct-field drop order. Explicit reconnect then sets state `reconnecting`, clears device/error fields, and reopens immediately without resetting `seq`, `frames_sent`, or timestamp history. Other failures set `error`, clear device/frame error, and retry after 2 seconds. After a blocking open returns, consume any pending reconnect/stop before starting another capture loop. `t_ms` restarts per device open. On successful start print `Connected: <name> | RVC2 | <mxid>`, `grid 160x90 stride 4`, `depth preset: HIGH_DETAIL`, and `SPIOut: spipreview bus 0`; do not print unavailable USB speed. Stop signals the thread and waits at most 5 seconds using a completion mutex/condvar; detach and log on timeout rather than hanging shutdown.

### 4. Implement the pure `no_std` ESP32 SPI monitor

Use an independent `esp32/` crate, `#![no_std]` in `lib.rs`, and `#![no_std] #![no_main]` in `main.rs`. Host-testable protocol/receiver/statistics code has no HAL dependency; Xtensa-only dependencies are target-specific, and the binary target sets `test = false` and `bench = false` so host tests select only the library instead of linking a `no_main` binary. Pin:

```toml
[[bin]]
name = "oak3d-esp32"
path = "src/main.rs"
test = false
bench = false

esp-hal = { version = "=1.3.0", features = ["esp32", "unstable"] }
esp-bootloader-esp-idf = { version = "=0.7.0", features = ["esp32"] }
esp-backtrace = { version = "=0.21.0", features = ["esp32", "panic-handler", "log-04"] }
esp-log = { version = "=0.1.0", features = ["esp32", "log-04"] }
log = { version = "=0.4.35", default-features = false }
```

Keep esp-hal default runtime/exception/float features; `unstable` is required by `esp_log::init_uart!`, not by the blocking SPI/GPIO operations. Use `esp_bootloader_esp_idf::esp_app_desc!()`, `esp_hal::main`, and `esp_hal::init(Config::default())`. `.cargo/config.toml` selects `xtensa-esp32-none-elf`, builds only `core`, passes `-nostartfiles` for Xtensa, sets `ESP_LOG=info`, and uses no runner that can reset the board. `espflash.toml` sets DIO, 4 MB, and 40 MHz. Release uses `opt-level="s"`, fat LTO, one codegen unit, and abort-on-panic. There is no allocator, FreeRTOS, radio, async executor, HTTP server, or JPEG frame store.

In `protocol.rs`, port the existing wire contract rather than importing C/C++:
- 256-byte packets: `0xAA`, 252 payload bytes, CRC-16/Modbus (`0xA001`) little-endian over all payload bytes including zero padding, then `0x00`.
- Explicit command encoding for `GET_SIZE`, `GET_MESSAGE`, and `POP_MESSAGE` matching the C wire layout: 252-byte payload, `total_size=26` at bytes 0–1 little-endian, command byte 0/2/6 at byte 2, length 11 at byte 3, zero extra offset/size at bytes 4–11, zero metadata at bytes 12–15, `spipreview` plus NUL at bytes 16–26, remaining payload zero. Do not reproduce the C structure’s uninitialized bytes. Record the full 256-byte reference-derived packets as `esp32/tests/fixtures/{get_size,get_message,pop_message}.bin`: start `AA`, payload above, CRC-16/Modbus little-endian at bytes 253–254 (`5F7D`, `EA2E`, `C08B` respectively), end `00`. Fixture SHA-256 values are `a4aca1a9289e1a7b88051da662bf4d8fffef94f3573f43a94e0262ac7b3931ec`, `751cb987cb7a21a5dec3f7131e6f0f9bbc78099037127d3df7263b154d39917a`, and `dddfece64492ba0da30cc7ccffcd8a84b821f5c660a9d767c7358a19af869663`.
- A bounded parser that validates start/CRC/end, resynchronizes after malformed packets, and never indexes outside its two 256-byte packet buffers.

In `receiver.rs`, define a small `SpiXfer` trait around 256-byte full-duplex transfer and active-low handshake polling so the state machine is host-testable. Send each command transfer (`GET_SIZE`, `GET_MESSAGE`, `POP_MESSAGE`) immediately without waiting for handshake; wait for active-low handshake with the 250 ms timeout only before each response/data-chunk receive, matching `esp32_send_spi`/`esp32_recv_spi`. Implement `GET_SIZE → GET_MESSAGE → all chunks → POP_MESSAGE`; `GET_SIZE=0xFFFFFFFF` means no message. Stream each chunk directly into statistics: inspect only the first two message bytes for `FFD8` and count declared/received bytes; never allocate or retain a JPEG. A short final chunk is valid. A CRC/protocol failure or timeout aborts the current message, increments its own counter, and performs best-effort POP/consumption without resetting either device. If an aborted message had received payload bytes and its received count differs from the declared size, also increment `incomplete` and `size_errors`. A failed POP rejects an otherwise complete message as `protocol_errors`, not as a completed frame or a size mismatch.

In `main.rs`, configure SPI2 as master at 16 MHz, mode 1: MOSI GPIO13, MISO GPIO12, SCLK GPIO14, CS GPIO15, handshake GPIO2 input with pull-up. Use stable blocking `spi::master::Spi::transfer`; no DMA. Drive CS manually with a stable `Output`, waiting 1 µs before and after each transfer to exceed the reference four-cycle setup/hold interval. Poll handshake with a 250 ms timeout; do not use unstable GPIO interrupts. Initialize UART0 logging with `esp_log::init_uart!(peripherals)` at 115200 on its default pins. Never configure GPIO12 as an output and never issue a reset.

In `stats.rs`, keep cumulative `u64` counters and a five-second window. Emit one line every five seconds through `log::info!` with this exact machine-parseable payload:

```text
W3S1 uptime_ms=<u64> state=<IDLE|STREAMING|STALLED> frames=<u64> fps_x10=<u32> last_ms=<u64|NA> bytes=<u64> last_bytes=<u32> min_bytes=<u32> max_bytes=<u32> timeouts=<u64> crc_errors=<u64> protocol_errors=<u64> incomplete=<u64> size_errors=<u64> bad_magic=<u64> magic=<four uppercase hex digits|---->
```

`frames` counts messages whose declared payload was completely received and whose POP succeeded; `bytes`, last/min/max size, and magic update only for those completed messages, and `bytes` excludes SPI overhead. Aborted partial payloads count only as incomplete, not as frame bytes. Compute `fps_x10 = round(completed_frames_in_window * 10000 / actual_elapsed_ms)` from the monotonic interval since the previous summary, then reset that window; do not assume the blocking loop ran for exactly 5000 ms. Min/max/last size are zero until the first frame. State is IDLE before the first frame, STREAMING when the latest completion is at most 2000 ms old, then STALLED. `last_ms` is the latest completion age. `incomplete` counts aborted partial messages, `size_errors` counts declared/received mismatches, and `bad_magic` counts complete messages not beginning `FFD8`. On the first completed frame after firmware boot only, also emit `W3F1 seq=1 bytes=<size> magic=<four uppercase hex digits, or ---->`; this supplies reset/numbering/magic evidence without per-frame log spam. Reset only the FPS window after printing; all other counters persist until firmware reboot. Do not claim RVC2-side queue drops or full pipeline health.

Unit tests load `include_bytes!("../tests/fixtures/*.bin")`, compare the complete 256-byte encoder output to each fixture, and cover the CRC known vector, packet padding/endianness, malformed start/CRC/end and resync, partial reads, no-message size, final short chunks, bad JPEG magic, timeout/CRC/POP failures, size mismatch, FPS-window rounding, and IDLE→STREAMING→STALLED transitions.

### 5. Bridge UART summaries into host health without controlling the ESP32

In `src/monitor.rs`, implement `Esp32Monitor` as a cloneable status handle plus one Tokio reader task. Open the UART **before any DepthAI device/pipeline is opened**, keep that single file descriptor for the entire process lifetime, and never reopen it while capture is running. On shutdown, stop capture/pipeline first and the UART reader second. If open/read fails, report `offline` and continue the wireframe POC without monitor data; after capture starts, recovery requires a full clean process restart, not a UART reconnect loop.

Use `std::fs::OpenOptions` with read-only access and `libc::O_NOCTTY | libc::O_NONBLOCK`, then a small `libc::termios` wrapper for raw 115200 8N1, `CLOCAL|CREAD`, no flow control, `VMIN=0`, `VTIME=0`, with HUPCL cleared. Linux raises DTR/RTS during open, so immediately clear only `TIOCM_DTR | TIOCM_RTS` using `libc::ioctl(fd, libc::TIOCMBIC, &bits)` before starting the reader; never assert or toggle them, and fail closed/close the descriptor if that ioctl fails. Do not use `serialport`/`tokio-serial`. Register the file with `tokio::io::unix::AsyncFd` for nonblocking reads. The host never writes to UART. Use `TIOCEXCL` as best-effort exclusion for unprivileged openers; privileged processes can bypass it, so retain the `lsof` check and prohibit flashing or opening another monitor while the host runs.

Parse text incrementally through newline with a bounded 4 KiB buffer; on overflow discard through the next newline and increment `parse_errors`, never grow without limit. Tolerate `esp-log` prefixes by locating the `W3S1 ` or first-frame `W3F1 ` token, and ignore unrelated boot/panic/log lines. Relay both recognized records as `ESP32 <payload>` so the host log contains captured UART numbering/magic/summary evidence. Validate every W3S1 field and numeric conversion before replacing the last status; W3F1 is proof text only and does not update health. Malformed summaries increment `parse_errors` and leave the last valid status intact. Mark the monitor offline when no valid summary has arrived for 12 seconds; retain the last counters for diagnosis.

Expose an additive `esp32` health object containing `state` (`offline`, `idle`, `streaming`, or `stalled`), `uptime_ms`, `last_summary_ms`, all summary counters/sizes, `magic`, `fps` derived as `fps_x10/10.0`, and host-side `parse_errors`. Before first contact return only `{state:"offline",last_summary_ms:null,parse_errors:0}`. A stale monitor becomes `offline` rather than presenting old SPI data as live. Do not change `W3D1`, capture state, Enable, Reconnect, or subscriber accounting.

Under `#[cfg(test)]`, provide a mock monitor handle and test parser fragmentation/coalescing, prefixed lines, malformed numbers, stale timeout, and health serialization without hardware. Add one `#[ignore]` hardware preflight test that drains pre-existing UART backlog, then opens/closes the real UART twice before any RVC2 pipeline starts, waits for two summaries per open, and requires uptime to increase across opens with no newly arrived boot/reset line. This test is never run by the default suite.

### 6. Author the fixed-parameter browser core

Create a small responsive dark page titled `OAK-D-IoT 3D wireframe — Rust POC`: one canvas, state/error text, Enable checkbox, Reconnect button, receive-FPS/seq/valid-vertex/link/coverage/dropped counters, a read-only ESP32 monitor summary, 640×360 MJPEG image, and 192×108 depth canvas. Keep all assets local and embedded; no admin panel or external assets.

In `static/app.js`, implement the existing packet parser contract: require at least 8 bytes, `W3D1`, valid compact/padded JSON header, `protocol`-compatible dimensions 160×90, `depth_len=28800`, `rgb_len=43200`, even depth offset, and exact total length. Reject malformed packets while retaining the last valid packet.

Use these fixed values from the reference: enabled true, turbo colormap, line width 1.0, alpha 0.85, background `#0b0d10`, min/max depth 300/5000 mm, grid columns 96, rows `max(2,round(cols*90/160))` = 54, discontinuity 100 mm, max link 600 mm, smoothing 0, FOV 55°, and render cap 15 FPS. Port only the required algorithms from `3d_wireframe/host/static/app.js`:

- Subsample with rounded index mapping, source pixel `(colIdx*4,rowIdx*4)`, and valid depth `z != 0 && 300 <= z <= 5000`.
- Deproject in camera coordinates: `x=(u-cx)*z/fx/1000`, `y=(v-cy)*z/fy/1000` (Y down), `z=z/1000`.
- Join right/down valid neighbours only when absolute depth delta ≤100 mm and 3D link length ≤600 mm.
- Initialize/reset orbit target to the valid-vertex mean, distance `clamp(2.2*medianZ,0.5,20)`, yaw 0, pitch 0.35. Drag uses `yaw -= dx*0.005` and `pitch=clamp(pitch+dy*0.005,-1.45,1.45)`; wheel uses `distance=clamp(distance*exp(deltaY*0.001),0.3,50)`.
- Reuse `cameraBasis`, DPR-aware canvas sizing, near-plane `zCam<=0.05` culling, and projection `f=0.5*cssW/tan(fov/2)`.
- Use 32 view-depth buckets painted 31→0 and independent metric-depth color buckets; color `t=1-(cb+0.5)/32` with the reference Turbo LUT. View depth orders paint only.
- Render the depth thumbnail from the full 160×90 grid using the same min/max Turbo mapping and black for zero. Freeze it while disabled; the color preview continues. Disabled wireframe displays `Wireframe off`.

Open `/ws` with `ws:`/`wss:` based on location, send `{"type":"enable","value":true|false}` on open/toggle, and never send depth configuration. Reset backoff to 500 ms on every successful open; on close, wait the current delay then double it to a 5-second maximum. Poll `/healthz` every second; adopt state/errors/device/intrinsics, render `ESP32 <state> · <fps> fps · <frames> frames · crc <crc_errors>` (or `ESP32 offline`), and perform the reference one-time WS resync when health becomes running but the initial hello lacked intrinsics. Send `{"type":"reconnect"}` from the button. Refresh `/preview.mjpg?t=<Date.now()>` on every WS open and after an image error with a 1 Hz retry so host restart does not require page reload.

Do not add sliders, runtime depth config, presets/localStorage, points, invalid marks, auto-rotate, fullscreen, PNG/PLY export, or compatibility stubs for those omitted features.

### 7. Serve health, static assets, WebSocket, and MJPEG through Axum

In `src/server.rs`, expose `router(capture: CaptureHandle, monitor: Esp32Monitor) -> Router` and serve embedded `include_bytes!` assets. Routes and headers:

- `GET /`, `/app.js`, `/style.css`: correct content type and `Cache-Control: no-cache`.
- `GET /healthz`: current status JSON and `Cache-Control: no-store`, including while device state is `error`.
- `GET /preview.mjpg`: `multipart/x-mixed-replace; boundary=frame` and `Cache-Control: no-store`.
- `GET /ws`: WebSocket upgrade after the origin check below.

Use these serializable status fields: `state`, `error`, `frame_error`, nullable `device`, nullable `intrinsics`, `grid`, `stereo_preset`, `frames_sent`, `fps`, `subscribers`, `preview_subscribers`, and the additive `esp32` monitor object defined above. Device contains `name`, `mxid`, `platform`, `cameras`, and `intrinsics`; grid is `{cols:160,rows:90,stride:4,src_w:640,src_h:360}`. Omit unavailable USB speed and DepthAI version rather than inventing values. WS hello is `{type:"hello",protocol:1,...status}`.

For `/ws`, allow a missing `Origin`; otherwise parse it and require HTTP/HTTPS plus case-insensitive authority equality with `Host`. Return status 403 and exactly `forbidden origin\n` before upgrade on mismatch. On connection send hello first, start disabled, and subscribe to the capacity-1 frame broadcast. In one `tokio::select!` task (single writer), handle socket receives, conditional packet receives while enabled, and a 30-second Ping interval:

- `enable` requires an actual JSON boolean. Enable/disable idempotently increment/decrement an RAII subscriber guard; dropping the socket always decrements once if enabled.
- `reconnect` calls `request_reconnect()`.
- Ignore/log invalid JSON, non-object JSON, binary input, non-boolean enable, and unknown commands without closing the socket.
- On broadcast `Lagged`, continue and take the newest packet; on send failure, close and clean up.

For MJPEG, create an RAII preview-subscriber guard and capacity-1 receiver. For each newest JPEG yield three body chunks without copying the JPEG: `--frame\r\nContent-Type: image/jpeg\r\nContent-Length: <len>\r\n\r\n`, the shared JPEG `Bytes`, then `\r\n`. Ignore lag and drop the guard when the client disconnects.

In `src/main.rs`, parse only `--host` (default `0.0.0.0`), `--port` (default 8081, reject outside 1..65535), `--fps` (default 15, clamp 1..60), `--esp32-uart` (default `/dev/ttyUSB0`), and `--no-esp32` with `std::env::args`; reject unknown/missing-value arguments and conflicting UART flags. Print `HTTP: http://<host>:<port>` and the reference trusted-network warning for non-loopback binds. Open the UART monitor first, start capture second, then Axum. On Ctrl-C or SIGTERM, signal Axum to stop accepting new connections, perform bounded capture/pipeline stop, then stop the monitor and exit without waiting for endless MJPEG connections to close; graceful HTTP shutdown must not delay pipeline teardown.

Add integration-style network tests in `src/server.rs` under `#[cfg(test)] mod tests` so both mock constructors are available; do not create an external `tests/` target. Use an ephemeral loopback Axum server, mock capture/monitor, raw Tokio HTTP for static/health/MJPEG, and `tokio-tungstenite` for WS. Cover: same/missing/foreign Origin; hello protocol; no packet before enable; two sockets with independent enable states; idempotent enable/disable and cleanup; malformed commands leaving the socket usable; reconnect reaching mock capture without changing monitor state; latest-wins lag; static cache headers; host and ESP32 health schemas; MJPEG headers/framing and preview subscriber cleanup.

### 8. Add reproducible container build and operator instructions

Use an Ubuntu 24.04 multi-stage Dockerfile. In the build stage install Rust 1.98.0 plus the wrapper’s observed prerequisites: `git curl build-essential clang-18 libclang-18-dev cmake ninja-build pkg-config python3 autoconf automake autoconf-archive libtool libudev-dev libssl-dev nasm libdw-dev libelf-dev zip unzip ca-certificates`. Set `LIBCLANG_PATH=/usr/lib/llvm-18/lib`, copy the package, and run:

```sh
cargo test --release --locked
cargo build --release --locked
```

In a bundle stage copy `target/release/oak3d` and every top-level `target/release/*.so*` file/symlink into `/bundle`. In the runtime stage install `libusb-1.0-0 libudev1 libssl3 libdw1 libelf1 libstdc++6 libgcc-s1 ca-certificates`, copy `/bundle` to `/app`, set `LD_LIBRARY_PATH=/app`, and use `ENTRYPOINT ["/app/oak3d"]`. Add `**/target`, `.git`, reports/screenshots, and `esp32/oak3d-esp32.bin` to `.dockerignore` so native build artifacts do not enter the context.

README documents only this POC’s behavior, host/firmware build/run/teardown commands, the exact SPI/UART wiring and 5-second summary schema, no-auth Tailscale trust boundary, fixed `HighDetail` deviation, unsupported features, and measurement commands. It must state that the ESP32 monitors only SPI preview activity, that one process owns `/dev/ttyUSB0`, and that reset/flash is permitted only after graceful pipeline shutdown and observed SPI inactivity. Do not modify `3d_wireframe/` or the existing ESP-IDF projects.

## Critical files & anchors

- `3d_wireframe_rust/Cargo.toml` and `vendor/depthai-rs.patch` — pinned vendored revision, feature `v3-12-0`, and only the two SPIOut setter bindings; published 0.1.3 is not a substitute.
- `3d_wireframe_rust/src/capture.rs` — RVC2 `inputAlignTo` graph, nonblocking SPIOut branch, native queue ownership, reconnect/drop order, and latest-wins pairing.
- `3d_wireframe_rust/src/monitor.rs` — pre-DepthAI read-only UART lifetime, no-reopen rule, strict summary parser, stale handling, and health projection.
- `3d_wireframe_rust/esp32/src/protocol.rs` and `receiver.rs` — host-testable CRC/framing and GET_SIZE/GET_MESSAGE/POP state machine ported from `jpeg_webserver/components/depthai-spi-api/`.
- `3d_wireframe_rust/esp32/src/main.rs` and `stats.rs` — SPI2/GPIO assignments, 16 MHz mode-1 transfers, manual CS timing, five-second counters, and UART summary.
- `3d_wireframe_rust/src/packet.rs` — stride-safe sampling and the exact 72,000-byte-payload `W3D1` contract.
- `3d_wireframe_rust/src/server.rs` — enabled-subscriber RAII, single-writer WS loop, Origin check, zero-copy JPEG body chunks, and additive ESP32 health.
- `jpeg_webserver/host/main.py` and `jpeg_webserver/main/app_main.cpp` — proven SPIOut stream/bus, queue policy, frame-byte/magic observations, and receive lifecycle.
- `3d_wireframe/host/static/app.js` — source for the selected Turbo/geometry/orbit/painter-order algorithms; do not port omitted controls.

## Verification

### Build and deterministic behavior

Install the Xtensa toolchain once with `cargo install espup --locked && espup install`, then source `$HOME/export-esp.sh`; install image generation with `cargo install espflash --locked`. From the repository root:

```sh
cargo +esp test --release --lib --manifest-path 3d_wireframe_rust/esp32/Cargo.toml \
  --target x86_64-unknown-linux-gnu --locked
cd 3d_wireframe_rust/esp32
cargo +esp build --release --locked
xtensa-esp32-elf-size target/xtensa-esp32-none-elf/release/oak3d-esp32
cd ../..
cargo +esp tree --locked --manifest-path 3d_wireframe_rust/esp32/Cargo.toml --target xtensa-esp32-none-elf --edges normal --depth 1 --prefix none | tail -n +2 | wc -l
cargo +esp tree --manifest-path 3d_wireframe_rust/esp32/Cargo.toml --target xtensa-esp32-none-elf --edges normal --prefix none | tail -n +2 | sort -u | wc -l
docker build -t oak-3d-rust:local ./3d_wireframe_rust
docker run --rm --entrypoint ldd oak-3d-rust:local /app/oak3d
```

The builds succeed only after all non-ignored release tests pass and the vendored SPIOut patch compiles. `ldd` must print no `not found`. In particular, the tests must demonstrate: padded depth source `(4,4)` becomes grid `(1,1)` with correct LE bytes; malformed strides cannot panic; an enabled socket receives the exact encoded binary while a second disabled socket receives none within 100 ms; foreign Origin gets 403 while same Origin gets hello protocol 1; two queued broadcasts yield lag then the newest item; a synthetic JPEG `FF D8 FF E0` appears after the exact multipart header and preview subscriber count returns to zero after disconnect. Firmware tests must additionally prove CRC/command compatibility, a non-252-byte final chunk, malformed-packet recovery, declared-size mismatch handling, and correct five-second FPS/state summaries. Host monitor tests must prove partial/prefixed UART parsing, malformed-line rejection, stale-offline transition, and no capture-control side effects.

### ESP32 flash and UART-safety preflight

The ESP32 must report revision 3.0 or newer for esp-hal 1.3.0. First stop every OAK host gracefully and confirm `/dev/ttyUSB0` has no owner. Observe the existing UART with the repository’s DTR/RTS-safe reader for positive idle evidence: either timeout-only output from the old firmware, or two valid `W3S1` IDLE/STALLED summaries spanning more than one summary interval with unchanged frame counters. Silence or unrecognized output is unknown, not idle. If traffic continues or output is unknown, do not reset: start the empty-pipeline `oak-idle` procedure under “To stop a streaming or stale pipeline” in `jpeg_webserver/README.md`, wait for `Connected:`, resample UART quiet, and keep that device handle open throughout reset and flash.

From the repository root, source `./set_env.sh` with `set +u`, then run:

```sh
lsof /dev/ttyUSB0
python -m esptool --chip esp32 -p /dev/ttyUSB0 chip-id
python -m esptool --chip esp32 -p /dev/ttyUSB0 flash-id
```

Require ESP32 revision ≥3.0, `Flash voltage ... 3.3V`, manufacturer `20`, device `4016`, and 4 MB. A revision below 3.0 blocks this no_std HAL; do not flash it or silently substitute ESP-IDF/C++.

Generate the merged ESP-IDF-format image without opening the UART:

```sh
cd 3d_wireframe_rust/esp32
espflash save-image --chip esp32 --merge --skip-padding --min-chip-rev 3.0 \
  target/xtensa-esp32-none-elf/release/oak3d-esp32 oak3d-esp32.bin
cd ../..
```

Flash only after the idle checks above, using the repository-approved esptool path:

```sh
python -m esptool --chip esp32 -p /dev/ttyUSB0 --baud 460800 \
  write-flash 0x0 3d_wireframe_rust/esp32/oak3d-esp32.bin
python -m esptool --chip esp32 -p /dev/ttyUSB0 run
```

Require `Hash of data verified`. Read UART with DTR/RTS false before `open()` and capture the Rust boot banner plus a `W3S1` summary; after a confirmed idle flash and before a new pipeline, its state is IDLE, never fabricated STREAMING.

Build the host’s build stage and run the ignored preflight while no RVC2 pipeline is active:

```sh
docker build --target build -t oak-3d-rust-build ./3d_wireframe_rust
docker run --rm --device /dev/ttyUSB0:/dev/ttyUSB0 \
  --entrypoint cargo oak-3d-rust-build \
  test --release --locked esp32_uart_preflight -- --ignored --nocapture
```

After draining pre-open backlog and establishing an uptime baseline, the test must observe monotonically increasing ESP32 uptime across two actual Rust open/close cycles and no newly arriving reset/boot line. If it detects a reset or cannot obtain summaries, stop: do not start DepthAI, reopen UART, or claim the monitor is safe.

### Live RVC2 and browser proof

Prerequisites: firmware flash and UART-safety preflight passed, `lsusb -d 03e7:` sees the OAK, no other OAK host process/container owns it, `lsof /dev/ttyUSB0` is empty, and any old `oak-3d-rust` container has been gracefully stopped and removed. Do not reset the ESP32.

```sh
docker run --rm --name oak-3d-rust --privileged \
  -p 0.0.0.0:8081:8081 -v /dev/bus/usb:/dev/bus/usb \
  --device /dev/ttyUSB0:/dev/ttyUSB0 \
  oak-3d-rust:local --host 0.0.0.0 --port 8081 --fps 15
```

Require a fresh log containing `Connected:` with MXID `14442C1021A85BD700`, `grid 160x90 stride 4`, `depth preset: HIGH_DETAIL`, `SPIOut: spipreview bus 0`, one captured `ESP32 W3F1 seq=1 ... magic=FFD8` record after the deliberate firmware flash, and subsequent `ESP32 W3S1 ... state=STREAMING ... magic=FFD8` summaries with increasing `frames`. Host health must independently become running. Point the camera at a textured scene 0.3–5 m away. Verify:

```sh
curl -fsS http://127.0.0.1:8081/healthz | jq .
timeout 3 curl -sN http://127.0.0.1:8081/preview.mjpg > /tmp/oak3d-rust-preview.mjpg || true
grep -aob $'\xff\xd8' /tmp/oak3d-rust-preview.mjpg | head
```

Health must be `running`, contain CAM_A intrinsics and `HIGH_DETAIL`, have zero subscribers before opening a page, and show `esp32.state="streaming"` with increasing frames/bytes and zero CRC/protocol/size errors. The MJPEG file must contain `frame` multipart headers and at least one `FF D8` JPEG start marker. ESP32 FPS measures SPI completions independently of browser Enable; zero browser subscribers must not stop its summaries.

Open `http://127.0.0.1:8081/` in Chromium and capture `reports/oak3d-rust-poc.png`. Exercise and observe:

1. Before opening the page, health has `frames_sent=0`. Enable produces first packet `seq=0`, then advances sequence/receive FPS and shows nonzero valid vertices/links/coverage; DevTools Network → `/ws` shows binary `W3D1` messages, and health `subscribers=1`. The color preview and depth thumbnail advance.
2. Drag visibly orbits and wheel visibly zooms; fixed-depth colors still match the thumbnail while painter order changes with view.
3. Open a second tab and disable only that tab: health remains `subscribers=1`, tab B shows `Wireframe off` and a frozen depth thumbnail while tab A continues. Enable B → 2; disable A → 1 and B continues.
4. Disable previews is not present. Disable wireframe leaves color MJPEG and the page's ESP32 summary advancing but freezes that tab’s wireframe/depth thumbnail.
5. After the current device session has run for at least 5 seconds, record a pre-reconnect `W3D1` JSON header, `frames_sent`, and ESP32 summary. Click Reconnect and record the first post-reconnect header: state passes through `reconnecting` to `running`, frames resume, `seq`/`frames_sent` remain monotonic, post-reconnect `t_ms` is smaller than the recorded pre-reconnect value, and MJPEG recovers without reloading the page. The UART descriptor stays open, ESP32 uptime does not reset, its monitor remains STREAMING for a gap under two seconds or reports STALLED for a longer gap before returning to STREAMING, frame counters resume increasing, and no new UART owner appears.
6. Gracefully stop with `docker stop -t 10 oak-3d-rust`, confirm capture stops before UART closes and, after at least one five-second summary interval, ESP32 summaries become STALLED, then rerun the same `docker run` command while the page remains open. Observe WS backoff return to `running`; wireframe, MJPEG, and monitor resume without manual reload or ESP32 reset. The fresh host process starts its wireframe sequence at zero again; ESP32 cumulative frame counters do not reset.

Stop the live container, then run the no-device check with no USB mount or elevated device access:

```sh
docker run --rm --name oak-3d-rust-no-device -p 8082:8081 \
  oak-3d-rust:local --host 0.0.0.0 --port 8081 --no-esp32
```

Open `http://127.0.0.1:8082/`: health remains HTTP 200 with `state="error"` and `esp32.state="offline"`, the page shows the device error and offline monitor, and Reconnect remains available. Run `docker stop -t 10 oak-3d-rust-no-device`, then relaunch the normal live container as `oak-3d-rust` on 8081 before taking footprint measurements.

### Footprint evidence

With the normal live container running, measure **idle** after all pages have been closed and both subscriber counts have been zero for 30 seconds, then **active** after one enabled page with MJPEG has had subscriber counts one/one for 30 seconds. Record the instantaneous `docker top` RSS in KiB at the end of each interval:

```sh
docker top oak-3d-rust -o pid,rss,comm
cd 3d_wireframe_rust
cargo tree --locked --edges normal --depth 1 --prefix none --format '{p}' | tail -n +2 | sort -u | wc -l
cargo tree --locked --edges normal --prefix none --format '{p}' | tail -n +2 | sort -u | wc -l
docker run --rm --entrypoint stat oak-3d-rust:local -c '%s' /app/oak3d
docker run --rm --entrypoint sh oak-3d-rust:local -lc 'du -cbL /app/*.so* | tail -1'
docker image inspect oak-3d-rust:local --format '{{.Size}}'
cd esp32 && xtensa-esp32-elf-size target/xtensa-esp32-none-elf/release/oak3d-esp32
```

Write actual host binary bytes, bundled-native-library bytes, image bytes, direct/total normal host and firmware crate counts, idle/active KiB RSS, and ESP32 ELF text/data/bss sizes into `reports/poc-verification.md`, alongside test totals, hardware log/header/UART-summary evidence, and the screenshot. All crate counts use normal edges and exclude their root package; `cargo tree` commands require Cargo and the checked-out manifests and are not runtime-image commands. No numeric size/RSS target is imposed; do not compare against the Python application as if the POC had equivalent features.

Teardown with `docker stop -t 10 oak-3d-rust` after evidence is captured; confirm the pipeline stops before UART closes.

## Assumptions & contingencies

- The accepted dependency is the exact unreleased `depthai-rs` revision above, vendored with only the accepted SPIOut binding patch and default native features. If it cannot be fetched/built, report the failure; do not silently substitute published 0.1.3, change DepthAI versions, drop alignment/intrinsics, or replace the SPI monitor with host-generated statistics.
- If RVC2 rejects `inputAlignTo` at pipeline start, tear down the entire session and construct a fresh fallback pipeline. In fallback mode call `stereo.set_depth_align(CameraBoardSocket::CamA)` before queue creation/start, omit the CAM_A RGB888i alignment output and the `inputAlignTo` link entirely, and retain the NV12 preview/SPIOut/ImageManip paths, `HighDetail`, and 640×360 output. Run the same hardware checks once; do not retry in a loop. If both aligned paths fail, stop and report; never present unaligned depth as success.
- If the runtime image has unresolved libraries after the staged bundle, use the build stage as the runtime stage for this POC and record the larger image. Do not fork/patch the DepthAI native build to reduce size.
- `HighDetail` is a deliberate POC configuration, not a claim of confidence/median/filter parity with v2.30.0. Runtime depth controls remain excluded.
- ESP32 revision <3.0 blocks esp-hal 1.3.0. Do not bypass its chip-revision guard, use direct-boot (unsupported on ESP32), or silently fall back to C/C++.
- DepthAI v3.12 defines SPIOut and the binding/graph are supported at API level, but RVC2 firmware/wire compatibility still requires the live proof above. If valid `spipreview` packets never arrive, report that blocker and leave the monitor unverified; never run a second DepthAI owner or label host FPS as ESP32-observed FPS.
- A UART open/close reset, recurring CRC/protocol errors, or missed handshakes is a failed monitor preflight, not a reason to retry during a live pipeline. Stop and report; do not silently lower SPI speed, enable a reset loop, or relax the GPIO12 rule.
- If hardware is unavailable, complete deterministic tests and no-device checks but mark live capture/browser/SPI/UART/RSS proof unverified; do not use synthetic frames or an old report as hardware evidence.

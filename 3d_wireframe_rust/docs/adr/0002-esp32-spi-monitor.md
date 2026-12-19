# ADR 0002: Passive ESP32 SPI monitor and read-only host UART

## Status

Accepted for the wireframe POC.

## Context

The host already owns the RVC2 over USB, encodes the CAM_A preview once for browser
MJPEG, and needs independent evidence that the board's SPI preview path works. The
existing ESP32 firmware is an ESP-IDF app that stores and serves frames over WiFi; the
POC instead needs a small pure-`no_std` Rust observer that summarizes the SPI stream over
UART0 without controlling the pipeline.

The RVC2's SPIOut node is registered by the vendored `depthai-rs` revision, but its
C++ wrapper exposes no setters for the stream name or bus id. Without them the host
cannot address `SPIOut("spipreview", bus 0)`.

## Decisions

- **The ESP32 is a passive monitor.** Its `SPIOut` observation is read-only: it runs the
  existing `GET_SIZE -> GET_MESSAGE -> chunks -> POP_MESSAGE` receive state machine on
  `spipreview` bus 0 and prints a five-second `W3S1` summary over UART0. It has no
  control authority: Enable and Reconnect remain host-local, and its counters describe
  the SPI preview stream only, never RVC2 queue drops or full pipeline health.
- **Two vendored SPIOut setters.** `vendor/depthai-rs` adds
  `dai_spi_out_set_stream_name(DaiNode,const char*)` and
  `dai_spi_out_set_bus_id(DaiNode,c_int)` following the existing null/error/exception
  wrapper conventions, matching `generate!` bindings, and a safe `SPIOutNode` wrapper
  (`new`, `set_stream_name`, `set_bus_id`, `input`) that rejects embedded NULs and
  propagates wrapper errors. Nothing else in DepthAI-Core or its bindings changes.
- **Host UART is read-only for the process lifetime.** `src/monitor.rs` opens
  `/dev/ttyUSB0` read-only with `O_NOCTTY | O_NONBLOCK` before any DepthAI device or
  pipeline opens, configures raw 115200 8N1 with `CLOCAL|CREAD`, no flow control,
  `VMIN=0`, `VTIME=0`, clears `HUPCL`, and immediately clears only `TIOCM_DTR|TIOCM_RTS`
  with `ioctl(TIOCMBIC)`; if that ioctl fails the descriptor is closed and the monitor
  reports `offline`. It never writes to the UART, never asserts modem lines, and never
  reopens the port while capture runs: recovery after capture starts requires a clean
  process restart. `TIOCEXCL` is applied best-effort; privileged openers bypass it, so
  the operational `lsof /dev/ttyUSB0` rule and the prohibition on flashing or opening a
  second monitor while the host runs remain.
- **Shutdown order.** Capture/pipeline stops before the UART reader stops. The reader
  task relays recognized `W3S1`/`W3F1` records to the host log and projects them into
  additive `/healthz.esp32` state; summaries older than 12 seconds report `offline`
  while retaining the last counters for diagnosis.

## Consequences

- Firmware flashing or resetting is permitted only after graceful pipeline shutdown and
  observed SPI inactivity, because GPIO12 is both SPI MISO and the MTDI strapping pin.
- The ESP32 firmware is an independent crate with its own lockfile and Xtensa toolchain;
  it shares no code with the host binary.

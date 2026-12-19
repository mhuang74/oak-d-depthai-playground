# Rust wireframe POC verification

Date: 2026-12-19. Scope: the `W3D1` packet, DepthAI v3.12 capture graph, Axum
server/WebSocket/MJPEG/browser core, ESP32 `no_std` SPI monitor, UART bridge,
container image, and footprint measurements described in
`specs/rust_based_3d_wireframe.md`.

## Hardware gate and live-proof status

**ESP32_GATE=blocked: the attached ESP32 reports `ESP32-D0WD (revision v1.0)`,
below the `esp-hal` 1.3.0 requirement `>=3.0`. The Rust monitor image was not
regenerated or flashed; no fallback firmware was substituted. The host/RVC2
path was exercised with `--no-esp32` and is partially verified; the ESP32,
SPI-preview, UART-safety, and monitor-continuity items remain unverified.**

### Hardware preflight and gate evidence

- `lsof /dev/ttyUSB0`: empty (no UART owner). `docker ps -a --filter name=oak`:
  empty.
- `lsusb -d 03e7:`: `03e7:f63c` (`Luxonis Bootloader`), sysfs serial
  `14442C1021A85BD700` (matches the expected RVC2).
- Idle RVC2 holder (`oak-idle`, empty `dai.Pipeline()`, `depthai==2.30.0`)
  reached `Connected: DM1098OAKD_WIFI`.
- DTR/RTS-safe UART read (`dtr=False`, `rts=False` before `open()`, 115200 8N1,
  4 s) while `oak-idle` held the RVC2 captured **67 UART bytes**, verbatim:
  `Timeout: no response from remote device...\r\nfailed to recv packet\r\n`.
  No `frame`/`frame N` lines were present. A repeat 4 s capture after teardown
  produced the same 67 bytes with `lsof /dev/ttyUSB0` empty before and after;
  the esptool-style text had no concurrent observed UART owner, and its exact
  source was not conclusively identified.
- `python -m esptool --chip esp32 -p /dev/ttyUSB0 chip-id`:
  - `Chip type: ESP32-D0WD (revision v1.0)`
  - `MAC: 98:cd:ac:88:57:a4`, 40 MHz crystal, Wi-Fi/BT dual core + LP core.
- `python -m esptool --chip esp32 -p /dev/ttyUSB0 flash-id`:
  - `Manufacturer: 20`, `Device: 4016`, `Detected flash size: 4MB`,
    `Flash voltage set by a strapping pin: 3.3V`.
- `python -m esptool --chip esp32 -p /dev/ttyUSB0 run` was run once while
  `oak-idle` still held the RVC2 to leave the existing firmware booted.
  `oak-idle` was stopped and removed.
- The existing `esp32/oak3d-esp32.bin` artifact is **167,088 bytes** (unflashed,
  not regenerated under the blocked gate).

Consequences:

- No Rust boot banner, `W3S1 state=IDLE`, ignored `esp32_uart_preflight`,
  `W3F1`, or `W3S1 state=STREAMING` was observed. `/healthz.esp32` remained
  exactly `{"state":"offline","last_summary_ms":null,"parse_errors":0}`
  throughout all live runs.
- ESP32 flash/boot, UART preflight, SPI `W3F1`/`W3S1`, monitor reconnect
  continuity, and ESP32-side `STALLED` proof are **unverified**.
- The RVC2 itself repeatedly crashed during live sessions (see below), and the
  camera scene produced zero valid vertices, so wireframe geometry and
  drag/wheel rendering are **failed/unverified** as detailed below.

## Deterministic builds and tests

| Check | Result |
| --- | --- |
| Host release tests (`cargo +1.90.0 test --release --locked`) | **23 passed**, 0 failed, 1 ignored (`esp32_uart_preflight`) |
| Firmware host tests (`cargo +esp test --release --lib --manifest-path esp32/Cargo.toml --target x86_64-unknown-linux-gnu --locked`) | **19 passed**, 0 failed |
| SPI fixture hashes (`get_size.bin`, `get_message.bin`, `pop_message.bin`) | all three match the spec SHA-256 values (`a4aca1a9…`, `751cb987…`, `dddfece6…`) |
| Xtensa release build (`cargo +esp build --release --locked`) | success; ELF text/data/bss = **52,349 / 1,840 / 195,024** bytes (`dec 249,213`) |
| Image presence `oak-3d-rust:local` | present |
| `docker run --rm --entrypoint ldd oak-3d-rust:local /app/oak3d` | **0 `not found`**; all libraries resolve |

## Live host verification (`--no-esp32`)

Started without the UART device and without `/dev/ttyUSB0` access:

```sh
docker run -d --name oak-3d-rust --privileged \
  -p 0.0.0.0:8081:8081 -v /dev/bus/usb:/dev/bus/usb \
  oak-3d-rust:local --host 0.0.0.0 --port 8081 --fps 15 --no-esp32
```

Observed startup logs:

```text
HTTP: http://0.0.0.0:8081
WARNING: listening on all interfaces; the page has no authentication; expose only on a trusted network (Tailscale)
Connected: 1.2 | RVC2 | 14442C1021A85BD700
grid 160x90 stride 4
depth preset: HIGH_DETAIL
SPIOut: spipreview bus 0
```

One relaunch observed an initial transient
`device error: device open: dai_device_new: Couldn't boot device to bootloader - X_LINK_DEVICE_NOT_FOUND`
before the host opened the device and logged the same `Connected:` line.

`/healthz` returned HTTP 200 with:

```json
{
  "state": "running",
  "device": {
    "name": "1.2",
    "mxid": "14442C1021A85BD700",
    "platform": "RVC2",
    "cameras": ["CAM_A", "CAM_B", "CAM_C"],
    "intrinsics": {"fx": 492.2764892578125, "fy": 491.6536865234375, "cx": 323.65869140625, "cy": 186.52410888671875}
  },
  "intrinsics": {"fx": 492.2764892578125, "fy": 491.6536865234375, "cx": 323.65869140625, "cy": 186.52410888671875},
  "stereo_preset": "HIGH_DETAIL",
  "grid": {"cols": 160, "rows": 90, "stride": 4, "src_w": 640, "src_h": 360},
  "subscribers": 0,
  "preview_subscribers": 0,
  "frames_sent": 0,
  "fps": 0.0,
  "error": null,
  "frame_error": null,
  "esp32": {"state": "offline", "last_summary_ms": null, "parse_errors": 0}
}
```

### Observed RVC2 instability

Throughout the live runs the RVC2 repeatedly dropped its XLink streams and
crashed, roughly once per 12 s cycle:

```text
Communication exception ... "Couldn't read data from stream: '__x_3_depth' (X_LINK_ERROR)"
[host] [warning] Monitor thread ... Watchdog stopped, closing device connection
[host] [warning] Attempting to reconnect. Timeout is 10000ms
[depthai] [error] Device with id 14442C1021A85BD700 has crashed. Crash dump logs are stored in: ...
[host] [warning] Reconnection successful
```

One crash dump was inspected from the container: `depthaiVersion 3.12.0`,
bootloader `0.0.29`, `errorSource: RTEMS_FATAL_SOURCE_EXCEPTION`,
`trapContext.trapName: "Bad trap"`, trap 9 (`Unexpected trap ( 9) ... Bad trap,
0x9`). The host recovered via DepthAI reconnection, but live throughput was
roughly one frame per cycle rather than continuous 15 fps. No `W3F1`/`W3S1`
ESP32 monitor lines were observed because the ESP32 monitor is not flashed and
`--no-esp32` omits the UART reader.

### MJPEG before browsers

`/preview.mjpg` requests made during the RVC2 crash/reconnect windows returned
0 bytes; once the RVC2 session was delivering frames, the same command returned
**318,532 bytes** with multipart `--frame` headers at offsets `0, 15268, 30534,
…` and JPEG `FF D8` markers at offsets `60, 15328, 30594, …`. After the
exercise, `subscribers=0`, `preview_subscribers=0`, and `frames_sent` was still
`0`.

## Browser verification

Chromium (`/usr/bin/google-chrome`, headless, Playwright Python) opened
`http://127.0.0.1:8081/`; WebSocket binary frames were recorded and parsed as
`W3D1` headers.

### Page A packets, HUD, previews

- First three packets validated on page A: first `seq=0`, subsequent `seq`
  strictly increasing (`0, 1, 2`); header length `100`, total byte length
  `72,108` (`8 + 100 + 28800 + 43200`), `cols=160`, `rows=90`,
  `depth_len=28800`, `rgb_len=43200`, magic `W3D1`.
- First packet header: `{"seq":0,"t_ms":24932,"fps":0,"dropped":0,"cols":160,
  "rows":90,"depth_len":28800,"rgb_len":43200}`.
- Badge `running`, `#enable` checked, HUD at observation: `seq=3`,
  `vertices=0`, `links=0`, `coverage=0.0%`, `recv=1.0`, no errors,
  `ESP32 offline`.
- `#color-preview` reached `complete=true`, `naturalWidth=640`,
  `naturalHeight=360`. Depth thumbnail contained **12,586** non-background
  pixels.
- **Geometry failure (scene):** the depth frame had 8,730 nonzero values
  ranging **8,558–12,836 mm**, with **0** values in the renderer's fixed
  `300..5000 mm` range; the 96×54 wireframe therefore had `validCount=0`,
  `links=0`, `coverage=0.0%`. A retry after the next packet (latest header
  `seq=3`, `t_ms=87621`) showed the same `8558–12836 mm` range and `inRange=0`.
  The camera scene (ceiling view) could not be physically repositioned to
  0.3–5 m here; this is recorded as a scene failure, not fabricated coverage.

### Canvas drag/wheel

Drag (120 px right, 60 px down) and wheel (`deltaY=-300`), each followed by a
300 ms wait, produced **unchanged** canvas PNG/data-URL hashes:
`70f8a59ac9cbc40ade721ba4c67507207ef846dc4facf4e7116566cf61cca19d` for
initial, after-drag, and after-wheel. The interaction path fired, but with zero
valid geometry the canvas has only the background, so the required hash-change
check **failed/unverified**.

### Screenshot

Captured the active page as `reports/oak3d-rust-poc.png` (100,150 bytes) at
HUD `seq=3, vertices=0, links=0, coverage=0.0%`; because the scene produced zero
valid vertices, the wireframe canvas in the screenshot is empty (no vertices or
links drawn). Link: [reports/oak3d-rust-poc.png](oak3d-rust-poc.png).

### Dual tabs and disable semantics

- With page A and page B open: health `subscribers=2`,
  `preview_subscribers=2`, `frames_sent=4`.
- Page B exposed exactly two interactive controls: `#enable` (checkbox) and
  `#reconnect` (button); no preview-disable/admin control.
- Unchecking `#enable` on B: health `subscribers=1`, `preview_subscribers=2`;
  B depth-thumbnail data URL was identical across a 1.5 s interval; page A
  received additional packets (frame count `5 → 6`) and its HUD `seq` advanced
  (`4 → 5`). B's canvas had background `[11,13,16,255]` (`#0b0d10`) and
  **709** light pixels around the center from `Wireframe off`
  (`maxBright=168`); `/tmp/oak3d-disabled-b.png` was saved for visual
  confirmation.
- Re-enabling B returned `subscribers=2` and B received new frames. Disabling A
  returned `subscribers=1`; B continued receiving frames (`2 → 3`, HUD `seq=6`).
  A's disabled canvas matched B's: background `[11,13,16,255]`, 709 light
  center pixels. A was left open/disabled and B enabled.

### Reconnect from enabled page B

- Pre-click latest packet: `seq=7`, `t_ms=175899`; health `frames_sent=8`,
  `esp32={"state":"offline","last_summary_ms":null,"parse_errors":0}`;
  `lsof -t /dev/ttyUSB0` empty.
- A 20 ms `/healthz` poller observed post-click states in order:
  `reconnecting`, `error`, `running`. The transient `error` was observed while
  the device session was being reopened (no `reconnecting→running` contiguous
  sequence); the final state returned to `running`, and all post-reconnect
  assertions below held.
- First post-reconnect packet: `seq=8` (`> 7`), `t_ms=25357` (`< 175899`);
  health `frames_sent` `9 → 10` (increasing); sentinel set before the click
  survived (`sentinel-0.20987889390902914`); WebSocket connection count stayed
  `2 → 2` (no new `/ws` connection, no page reload). The two sockets were the
  initial early connection 0 (closed before hello, `frameCount=0`) and the
  active socket carrying page frames.
- `#color-preview` remained `640×360` and its sampled content hash changed
  `cae993c9 → d6e0bfb5`; HUD sequence resumed (`seq=9`); `lsof` remained empty
  (blocked path has no UART owner).
- ESP32-specific reconnect assertions (`uptime_ms`, frames increasing,
  `streaming`, zero error counters, unchanged UART owner PID) are **unverified**
  because `ESP32_GATE=blocked`; the observed ESP32 health stayed the exact
  offline object.

### Graceful stop/restart with page B open

- Pre-stop: latest packet `seq=9`, `t_ms=63132`; health `frames_sent=10`,
  `subscribers=1`, `preview_subscribers=2`; ESP32 offline object.
- `docker stop -t 10 oak-3d-rust` exited `0`; `lsof -t /dev/ttyUSB0` was empty
  after stop. Waited 6 s. The 11 s DTR/RTS-false UART capture to prove
  `W3S1 state=STALLED` was **skipped/unverified** under `ESP32_GATE=blocked`.
- Removed and relaunched the same `--no-esp32` host command (exit 0). Logs
  contained a fresh `Connected: 1.2 | RVC2 | 14442C1021A85BD700` (after an
  initial transient `Couldn't boot device to bootloader` open error).
- Page B recovered without reload: sentinel preserved, new WebSocket connection
  opened (`hello` received), first packet on the new host had `seq=0`
  (`t_ms=12473`), health `state=running`, `subscribers=1`,
  `preview_subscribers=2`, `frames_sent` `1` then increasing, badge `running`,
  preview `640×360` with sampled hash changing `33b6b825 → a651221f`, HUD
  `seq=9`. ESP32 cumulative-frame/uptime/streaming continuity is **unverified**.
- Closing both pages returned health `state=running`, `subscribers=0`,
  `preview_subscribers=0`.

## No-device check

Without USB or UART access, the no-device container
(`oak-3d-rust-no-device`, `--no-esp32`) returned HTTP 200:

```json
{"state":"error","device":null,"error":"device open: dai_device_new: No available devices",
 "esp32":{"state":"offline","last_summary_ms":null,"parse_errors":0},
 "frames_sent":0,"fps":0.0,"frame_error":null,"subscribers":0,"preview_subscribers":0,
 "intrinsics":null,"stereo_preset":"HIGH_DETAIL",
 "grid":{"cols":160,"rows":90,"stride":4,"src_w":640,"src_h":360}}
```

The page at `http://127.0.0.1:8082/` had title
`OAK-D-IoT 3D wireframe — Rust POC`, exactly two interactive controls
(`#enable`, `#reconnect`), badge `error`, error text
`device open: dai_device_new: No available devices`, device fields `-`, and
`ESP32 offline`. The container was stopped (exit 0) and removed.

## Footprint measurements

| Metric | Value |
| --- | --- |
| Host binary `/app/oak3d` | 54,113,232 bytes |
| Bundled native libraries (`du -cbL /app/*.so* \| tail -1`) | 114,924,008 bytes |
| Docker image bytes | 251,179,003 bytes |
| Direct / total normal host crates | 7 / 233 |
| Direct / total normal firmware crates | 5 / 136 |
| ESP32 ELF text / data / bss | 52,349 / 1,840 / 195,024 bytes |
| ESP32 merged image (unflashed artifact) | 167,088 bytes |
| Live idle RSS (`docker top oak-3d-rust`, 30 s no subscribers) | 461,772 KiB |
| Live active RSS (`docker top oak-3d-rust`, 30 s subscribers=1 preview=1) | 424,016 KiB |

No numeric size or RSS target exists; these are measurements, not comparisons
against the Python application.

## Teardown

The live container was stopped with `docker stop -t 10 oak-3d-rust` (exit 0)
and removed; the no-device container was stopped/removed; `docker ps -a
--filter name=oak` is empty and `lsof /dev/ttyUSB0` has no owner. `/tmp` helper
scripts were removed (`/tmp/oak_idle.py`, `/tmp/oak3d_browser_test.py`). The
ESP32 was not flashed or reset during teardown; the existing firmware was left
booted by the single `esptool run` performed before live testing.

## Unverified / failed items

- ESP32 Rust monitor flash and boot banner (`oak3d-esp32 passive SPI preview
  monitor`, `SPI2 master 16 MHz mode 1`, `W3S1 state=IDLE`): **unverified**
  (`ESP32_GATE=blocked`, revision v1.0 < 3.0).
- Ignored `esp32_uart_preflight`, `W3F1`, `W3S1 state=STREAMING`,
  `W3S1 state=STALLED`, ESP32 frame/byte continuity across reconnect/restart:
  **unverified**.
- Wireframe geometry (`vertices`, `links`, `coverage`) and drag/wheel canvas
  hash change: **failed/unverified** due to zero valid vertices; observed depth
  range 8,558–12,836 mm vs fixed 300–5000 mm range. Screenshot shows no
  wireframe geometry.
- Continuous 15 fps live capture: **failed/unverified** due to repeated RVC2
  `X_LINK_ERROR` device crashes (~one session per 12 s cycle); intermittent
  frames, packets, MJPEG, previews, and host/browser state transitions were
  observed and recorded above.

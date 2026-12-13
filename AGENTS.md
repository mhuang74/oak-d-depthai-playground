# AGENTS.md

ESP-IDF projects for one physical board: an ESP32-WROOM wired over SPI to an attached
OAK-D-IoT-40. Unless a project directory prefixes them, paths and commands are relative to
`jpeg_webserver/`, the reference project; `hello_world/` is a second project on the same
board. `posture_coach/` is a third project on the same board: a host-connected squat coach
whose runner holds the RVC2 USB link
(see [posture_coach/README.md](posture_coach/README.md)). Doc links resolve from this file.
The board is real hardware — every claim that frames arrive must come from a captured UART
log.

Device: ESP32-WROOM behind the CP2102N on `/dev/ttyUSB0`; OAK-D-IoT-40 RVC2. MAC, RVC2
serial, and USB IDs: [jpeg_webserver/README.md](jpeg_webserver/README.md).

Docs: [CONTEXT.md](CONTEXT.md) (vocabulary),
[jpeg_webserver/README.md](jpeg_webserver/README.md) (usage and runbook),
[HARDWARE.md](HARDWARE.md) (hazards and recovery),
[ARCHITECTURE.md](ARCHITECTURE.md) (DepthAI split).

Upstream docs: [docs.luxonis.com/llms.txt](https://docs.luxonis.com/llms.txt) — the Luxonis
documentation index; consult it for additional OAK-D-IoT / DepthAI API reference and
example apps not covered by the files above.

## Rules

- One process owns `/dev/ttyUSB0`; check `lsof /dev/ttyUSB0` before flashing.
- The RVC2 keeps the last uploaded pipeline until power loss, so UART frames are not proof.
  Proof needs `Connected:` in the host log, numbering restarting at 1 after a deliberate
  reset, and `magic=FFD8`:
  [run the host pipeline](jpeg_webserver/README.md#run-the-host-pipeline).
- Reset only through `esptool run` or `idf.py flash`, never while a pipeline streams: GPIO
  12 is SPI MISO *and* the MTDI strapping pin. Read UART with `dtr`/`rts` false before
  `open()`. See [HARDWARE.md](HARDWARE.md).
- DepthAI 2.30.0 has no wheel for the IDF venv's Python 3.14; use `/usr/bin/python3` or
  the `python:3.12-slim` container.
- One `dai.Device` at a time: a second fails while the first is alive. The runner is a
  privileged `python:3.12-slim` container with `/dev/bus/usb`; kill `oak-host` before
  rerunning: [run the host pipeline](jpeg_webserver/README.md#run-the-host-pipeline).

## Toolchain

`set +u; source ../set_env.sh` in every shell that runs `idf.py` (ESP-IDF 6.1.1).

## Build, flash, prove, teardown

[jpeg_webserver/README.md](jpeg_webserver/README.md):
[build](jpeg_webserver/README.md#build-the-firmware),
[flash](jpeg_webserver/README.md#flash),
[prove](jpeg_webserver/README.md#run-the-host-pipeline),
[teardown](jpeg_webserver/README.md#teardown).
[hello_world/README.md](hello_world/README.md#building-and-flashing) has the same steps.

# AGENTS.md

This repo holds ESP-IDF projects for one physical board: an ESP32-WROOM wired over SPI to
a physically attached OAK-D-IoT-40. Unless a path is prefixed with a project directory,
paths and commands below are relative to `jpeg_webserver/`, the reference project: its
firmware receives MJPEG frames and its `host/main.py` uploads the producing pipeline over
USB. `hello_world/` is a second ESP-IDF project on the same board and follows the same
device, toolchain, and build/flash steps. The board is real hardware on this machine —
every claim that frames arrive must come from a captured UART log.

Vocabulary: `CONTEXT.md`. Human-facing usage: `jpeg_webserver/README.md`.

## Device

- ESP32-WROOM behind the CP2102N on `/dev/ttyUSB0`, 4 MB flash, MAC `98:cd:ac:88:57:a4`.
  One process owns the port at a time; check `lsof /dev/ttyUSB0` before flashing.
- OAK-D-IoT-40 RVC2 at USB `03e7:f63d`, serial `14442C1021A85BD700`, device name
  `DM1098OAKD_WIFI`. The USB node is `root:root 0664` with no Luxonis udev rule and
  `sudo -n` fails, so Docker is the working host runner.
- Pin map is upstream wiring and fixed: MOSI 13, MISO 12, SCLK 14, CS 15, handshake 2.
- **Stale pipeline**: the RVC2 keeps running the last uploaded pipeline until it loses
  power. Frames on UART therefore are not proof your host script works — a pipeline from
  an earlier session produces them with no host attached. Proof needs `Connected:` in the
  host log, a reset that restarts frame numbering at 1, and `magic=FFD8` on the frames.

## Toolchain

- `source ../set_env.sh` in every shell that runs `idf.py` (ESP-IDF 6.1.1). The script
  needs an unset-`u` shell: run `set +u` first if a previous call left `set -u`.
- DepthAI 2.30.0 has no wheel for the IDF venv's Python 3.14. Host Python is
  `/usr/bin/python3` (3.12) or the `python:3.12-slim` container. The IDF venv does carry
  `pyserial`, so UART reads can use `python3` from the activated shell.

## Loop

1. **Build.** `idf.py set-target esp32` (applies `sdkconfig.defaults` — 4 MB, DIO, 40 MHz —
   and creates the gitignored `sdkconfig`/`build/`), then `idf.py build`, which ends with
   `Project build complete`; the app image stays well under the 1 MB partition
   (`build/jpeg_webserver.bin`, ~0x2d930).
2. **Flash.** `idf.py -p /dev/ttyUSB0 flash` ends with `Hash of data verified` and
   `Hard resetting via RTS pin`.
3. **Prove.** Start the host runner below until `/tmp/oak-host.log` shows `Connected:`;
   reset the ESP32 deliberately; read UART. Done when the log has `Connected:` *and* the
   capture shows the banner plus `frame N: … magic=FFD8` / `frame N: complete` pairs.
4. **Teardown.** `docker rm -f oak-host` and confirm `docker ps --filter name=oak-host`
   prints nothing. Leaving the container holding the device blocks the next run.

## Reading UART without disturbing the chip

Set `dtr = False` and `rts = False` on the pyserial instance **before** `open()`. Those
lines drive the auto-reset circuit: asserting DTR holds the ESP32 in reset/download mode,
which looks like a dead board. To reset on purpose for a boot banner, use
`python -m esptool --chip esp32 -p /dev/ttyUSB0 run`, then read for ~15 s.

Expected capture:

```
OAK-D-IoT ESP32 SPI JPEG receiver
SPI: MOSI=13 MISO=12 SCLK=14 CS=15 HANDSHAKE=2 @16MHz
Waiting for DepthAI JPEG frames on SPI stream 'spipreview'...
frame 1: 33308 bytes, magic=FFD8
frame 1: complete (33308 bytes)
```

`Timeout: no response from remote device...` before any host connects is normal: the
handshake line is idle.

GPIO 12 is MISO *and* the ESP32's MTDI strapping pin, which selects VDD_SDIO (3.3 V vs
1.8 V) at reset; the RVC2 drives that line while its pipeline streams. A hand-rolled reset —
pulling DTR straight through pyserial with the RVC2 live — latched 1.8 V: esptool then
reported `Flash voltage set by a strapping pin: 1.8V`, `flash-id` read `ff/ffff` with size
Unknown, and the ROM looped on `flash read err, 1000`. Power-cycling the ESP32 alone did not
clear it, because the RVC2 drove the pin again at every reset; once the RVC2 stopped driving
the bus — a host connection had replaced the stale SPI pipeline — the strap re-sampled at
`3.3V`, `flash-id` read `20/4016` (4 MB), and the same image flashed clean. So: reset only
through `esptool run` or `idf.py flash`, and when `flash-id` stops returning a manufacturer,
stop the RVC2's SPI traffic before the next reset — a reset alone reproduces the fault.
Prefer flashing and resetting the ESP32 while no pipeline is streaming.

## Host runner

```sh
docker run --rm --name oak-host --privileged \
  -v /dev/bus/usb:/dev/bus/usb -v "$PWD/host":/app -w /app \
  python:3.12-slim \
  bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
            && pip install --no-cache-dir depthai==2.30.0 && python main.py'
```

Run it backgrounded with `> /tmp/oak-host.log 2>&1`, wait for `Connected:` (the first run
pulls the image and a 14 MB wheel, ~90 s), and trap `docker rm -f oak-host` so a failed
step cannot leave the device claimed. Stream name (`spipreview`) and bus ID (0) are the
contract with `main/app_main.cpp`; change both sides together.

## Gotchas

- **Desynced frames.** A `magic` other than `FFD8`, with frame sizes pinned to round
  boundaries (e.g. 102400), means the ESP32 began reading mid-message — normal when it boots
  into an already-streaming RVC2. Upload a fresh pipeline, then reset the ESP32: numbering
  restarts at 1 and the magic returns to `FFD8`.
- **UART flood.** At 115200 baud, logging every 256-byte chunk stalls the SPI reader and
  drops frames. Keep `on_chunk` at one line per frame start and one per completion.
- **Stale `sdkconfig`.** `sdkconfig.defaults` applies only when the target is set. If flash
  size or mode is wrong, delete `sdkconfig` and rerun `idf.py set-target esp32`; never
  hand-edit the flash size.
- **Vendored component.** `components/depthai-spi-api` is upstream `depthai-spi-api` @
  `5b179bd` from the archived `luxonis/esp32-spi-message-demo` @ `7b9184c`. Local edits are
  the IDF-6 compatibility set only — `SPI2_HOST`, `GPIO_INTR_NEGEDGE`, `QueueHandle_t`,
  trimmed includes, `idf_component_register`, `-Wno-error=format` /
  `-Wno-error=deprecated-literal-operator`. Leave the pin map and the SPI protocol alone.
- **RVC2 bootloader.** Bootloader 0.0.15 warns as old; the pipeline runs. Flash NOR or the
  Myriad X bootloader only when the user asks explicitly.
- **Only one `Connected:`.** A second `dai.Device` while the first is alive fails. Kill the
  container before rerunning.

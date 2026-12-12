# Hardware hazards and recovery

Board-level facts shared by `jpeg_webserver/` and `hello_world/`. Commands run from a project
directory.

## GPIO 12 is the MTDI strapping pin

GPIO 12 is SPI MISO *and* the ESP32's MTDI strapping pin, which selects VDD_SDIO (3.3 V vs 1.8 V)
at reset; the RVC2 drives that line while its pipeline streams.

A hand-rolled reset — pulling DTR straight through pyserial with the RVC2 live — latched 1.8 V:
esptool then reported `Flash voltage set by a strapping pin: 1.8V`, `flash-id` read `ff/ffff` with
size Unknown, and the ROM looped on `flash read err, 1000`. Power-cycling the ESP32 alone did not
clear it, because the RVC2 drove the pin again at every reset; once the RVC2 stopped driving the
bus — a host connection had replaced the stale SPI pipeline — the strap re-sampled at `3.3V`,
`flash-id` read `20/4016` (4 MB), and the same image flashed clean.

Rules:

- Reset only through `esptool run` or `idf.py flash`; never assert DTR/RTS through pyserial.
- Flash and reset with no pipeline streaming. Prefer doing it before uploading a pipeline or after
  idling the RVC2.
- If `flash-id` stops returning a manufacturer, stop the RVC2's SPI traffic before the next reset —
  a reset alone reproduces the fault.
- Read UART with `dtr = False`, `rts = False` set before `open()`; reset for a boot banner with
  `python -m esptool --chip esp32 -p /dev/ttyUSB0 run`. Full procedure and sample capture:
  [jpeg_webserver/README.md](jpeg_webserver/README.md#before-resetting-or-flashing).

## RVC2 bootloader

Bootloader **0.0.29** (embedded in depthai 2.34.0.0). 0.0.15 was flashed to 0.0.29 on
2026-12-13 with explicit user approval; the full posture graph still panics
(`RTEMS_FATAL_SOURCE_ASSERT` + `INVALID_HEAP_FREE`), so the bootloader was not the cause.
Flash NOR or the Myriad X bootloader only when the user asks explicitly.

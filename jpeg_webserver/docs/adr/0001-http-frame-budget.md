# 0001: HTTP frame budget and latest-frame-wins delivery

Status: accepted

## Context

The firmware now serves the SPI-received MJPEG over WiFi: a single JPEG on request and a
live feed. The ESP32's usable DRAM is shared by the WiFi stack, lwIP, the HTTP server, and
the SPI receive buffers. Encoded 1920x1080 frames at high quality are several hundred KiB
and cannot be buffered alongside the network stack.

## Decision

- The host pipeline emits 640x360 MJPEG at 15 fps and quality 60.
- The firmware keeps two fixed 48 KiB frame slots, allocated once after WiFi is up: one is
  filled by the SPI reader, the other is held by a client.
- `/shot.jpg` serves the most recently published frame.
- `/live.mjpg` is latest-frame-wins: each client receives published frames as they arrive
  and skips any it cannot keep up with; frames are never queued per client.
- A frame larger than a slot, or a frame that completes while both slots are in use, is
  dropped and never partially served.

## Consequences

- The full 16:9 field of view is preserved; 1080p is not available through this path.
- Detailed scenes can produce frames above 48 KiB and be dropped.
- Changing the capture resolution requires editing the host pipeline and re-checking the
  firmware slot budget.
- Changing the slot size is a firmware-only change.

# Implementation summary — WiFi JPEG web server on the OAK-D-IoT ESP32

Commit `28c6bae` ("Serve OAK-D-IoT JPEG frames over WiFi HTTP"). Firmware image
`build/jpeg_webserver.bin` = 874736 B (43% free in the 1.5 MB `factory` partition).
Board: ESP32-WROOM, MAC `98:cd:ac:88:57:a4`, joined `Oaks-IOT` at `192.168.8.138`.

## What was added

| Area | Files | Behaviour |
|---|---|---|
| Frame buffer | `main/frame_store.{h,cpp}` | Two fixed 48 KiB slots; publish latest complete frame; bounded 96 KiB total |
| WiFi | `main/wifi_link.{h,cpp}` | Station join from Kconfig; SoftAP fallback after 30 s without IP |
| HTTP | `main/http_server.{h,cpp}` | `GET /`, `GET /shot.jpg`, `GET /live.mjpg` (MJPEG) |
| Wiring | `main/app_main.cpp` | SPI callback feeds the store; SPI loop moved to its own task; boot order fixed |
| Config | `main/Kconfig.projbuild`, `sdkconfig.defaults` | SSID/password/AP settings; 1.5 MB single-app partition |
| Host | `host/main.py` | Pipeline retuned to 640x360@15 MJPEG, quality 60 |
| Docs | `CONTEXT.md`, `README.md`, `docs/adr/0001-http-frame-budget.md` | Vocabulary, usage, frame-budget decision |

## Architecture

```mermaid
flowchart LR
  RVC2[OAK-D-IoT RVC2] -->|SPI spipreview| SPI[spi_rx task]
  SPI --> FS[(frame store\n2 x 48 KiB slots)]
  FS -->|wait/publish| H["httpd task\n/ and /shot.jpg"]
  FS -->|wait/publish| L["live task per client\n/live.mjpg"]
  H --> CL[HTTP clients]
  L --> CL
```

### Frame store (latest-frame-wins)

- Producer (`on_chunk`) never blocks on HTTP: it fills the slot that is neither
  `s_latest` nor referenced, then publishes under a mutex.
- A reader (`frame_store_wait`) takes a reference on `s_latest`; `after_id` makes
  `/live.mjpg` send only new frames. `frame_store_release` drops the reference after each
  send attempt, including the failing one, so a client cannot pin a slot permanently.
- If both slots are held (two slow clients, one in progress), the completed frame is
  dropped. Dropped frames are never served and never truncated.
- Drop reasons: `bad-magic`, `oversize`, `busy`, `unavailable`; logging is rate-limited
  (first, on reason change, then every 100th) to protect the 115200-baud UART.
- `frame_store_abort()` clears a partial frame when `chunk_message()` fails, so a failed
  SPI message cannot absorb the next frame's chunks.

### WiFi

- `CONFIG_JPEG_WIFI_SSID` empty → `WIFI_MODE_AP` immediately (`oak-jpeg` by default).
- Non-empty → `WIFI_MODE_STA`; a monitor task retries `esp_wifi_connect()` every 5 s
  starting at 1 s (never from the event handler). At 30 s without an IP it stops WiFi,
  switches to `WIFI_MODE_APSTA`, configures the AP and restarts; the AP stays up if the
  station later connects.
- `wifi_link_wait_ready(35000)` gates `frame_store_alloc()` and HTTP start so the two
  48 KiB slots are taken after the WiFi stack has finished its own allocations.

### HTTP

- `max_open_sockets = 7`, `lru_purge_enable = true`, `send_wait_timeout = 5` s.
- `/shot.jpg`: waits up to 2 s for any published frame; `503` + `no frame yet` otherwise;
  sends `image/jpeg` with `Cache-Control: no-store`; releases after send.
- `/live.mjpg`: `multipart/x-mixed-replace;boundary=frame`, latest-frame-wins. Runs on its
  own task via `httpd_req_async_handler_begin()` / `httpd_req_async_handler_complete()`;
  disconnects are detected with `recv(MSG_PEEK | MSG_DONTWAIT)` from that task.
- The async handover is load-bearing: `esp_http_server` in IDF 6 is a single `select()`
  task, and an endless handler starves every other endpoint (see below).

## Bug found and fixed during verification

On the first working build, a held browser Live client wedged the server: `/`, `/shot.jpg`
and `/shot.jpg?t=…` all timed out for 60 s. Cause: `live_get()` looped forever inside the
only `httpd` task (`components/esp_http_server/src/httpd_main.c`,
`httpd_process_session`), so no other session was ever processed. Fix: move the live loop
to a per-client task using the async request API; the handler returns immediately.

## Verified on the flashed image (2026-12-12)

| Check | Result |
|---|---|
| Boot on `Oaks-IOT` | `got IP 192.168.8.138`; `frame store: 2 x 49152 bytes`; `HTTP: server on port 80`; `Free heap after web server: 105580` |
| Frames | `frame 1: … magic=FFD8`, numbering restarts at 1, sizes vary, no drops on a normal scene |
| `/shot.jpg` | 200, `image/jpeg`, `FFD8`, valid 640x360 JPEG |
| `/` | 200, page with `Single shot` / `Live` / `Stop` |
| `/live.mjpg` | multipart stream, 46 parts in 3 s |
| Live held → `/`, `/shot.jpg`, `/shot.jpg?t=1` | 200 in 27 / 49 / 61 ms (old build: all hung) |
| Live held → `Single shot` | `<img>` loads `/shot.jpg?t=…`, 640x360, `complete=true` |
| Live screenshots 1.5 s apart | differ |
| Busy drop | two slow live clients → UART `frame drop: busy`; `/shot.jpg` recovers 200 |
| No reboot | frame numbering continued (788 → 951), no banner/`rst:` |
| SoftAP-only, 30 s fallback, fallback persistence | observed over UART |

Not recorded: per-part `FFD8…FFD9` scan of the live stream, and the explicit
`HTTP: live client disconnected` line (the slot release is proven by the fast
`/shot.jpg` that followed).

## Operational notes

- Station credentials live only in the gitignored `sdkconfig` (`idf.py menuconfig` →
  `JPEG webserver`); they are not in git.
- `sdkconfig.defaults` selects `CONFIG_PARTITION_TABLE_SINGLE_APP_LARGE=y`; flash size
  stays 4 MB/DIO/40 MHz.
- ESP32 radio is 2.4 GHz only.
- GPIO 12 is both SPI MISO and the MTDI strap: never reset the chip while the RVC2 drives
  the bus. Idle the RVC2 first, or reset only through `idf.py flash` / `esptool run` with
  the bus idle.
- Changing resolution or quality requires re-checking the 48 KiB slot budget
  (`oversize` drops are logged); changing slot size is firmware-only.

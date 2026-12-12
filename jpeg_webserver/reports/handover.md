# Handover — JPEG webserver over SPI, HTTP serving on ESP32

Date: 2026-12-12. Repo: `jpeg_webserver/` (working tree, not committed).

## Goal

ESP32 firmware receives MJPEG frames from the physically attached OAK-D-IoT-40 over
SPI and serves them over WiFi:

| Endpoint     | Response |
| ------------ | -------- |
| `/`          | HTML page: snapshot image + `Single shot` / `Live` / `Stop` buttons |
| `/shot.jpg`  | latest completed frame as one JPEG, `503` until a frame exists |
| `/live.mjpg` | `multipart/x-mixed-replace` MJPEG, latest-frame-wins |

Station SSID is configured in Kconfig; SoftAP `oak-jpeg` is the fallback and stays up
after a later station connection.

Read `AGENTS.md` (device, toolchain, strap hazard), `CONTEXT.md` (vocabulary),
`docs/adr/0001-http-frame-budget.md` (frame budget decision) before touching hardware.

## State right now

- Firmware source: **complete** and builds clean (`idf.py build` → `Project build
  complete`, `build/jpeg_webserver.bin` = `0xd58f0` / 874736 B, 43% free in the 1.5 MB
  `factory` partition).
- `sdkconfig` (gitignored) holds the real credentials: `CONFIG_JPEG_WIFI_SSID="Oaks-IOT"`
  and the station password (**not recorded in this file**; it exists only in the gitignored
  `sdkconfig`, set via `idf.py menuconfig` → `JPEG webserver`). AP `oak-jpeg` /
  `oakjpeg123`. **No credential restore step is pending.**
- That image, including the last firmware fix described below, has been **flashed**
  (`Hash`/`Hard resetting`, flash-id `20` = 4 MB, strap `3.3V`) and **booted** on
  `Oaks-IOT` at `192.168.8.138`.
- Docker: **no `oak` containers running** (both were torn down after the acceptance test;
  `docker ps --filter name=oak` is empty). The RVC2 is therefore idle *for now*, but with
  no host holding it a stale pipeline can resume streaming on its own. Check with
  `docker ps --filter name=oak` and idle it again (`/tmp/oak_idle.py`) before any reset.
- **Session-bound state:** the host runner, `oak-idle`, UART capture jobs, the omp browser
  tab, and the eval runtime all die with the session that created them. A successor
  session must re-check `docker ps` and restart `oak-idle` if the RVC2 is streaming; the
  ESP32 keeps its firmware and current DHCP lease regardless.

## What is verified

Evidence logs are in `/tmp/oak-host.log`, `/tmp/oak-uart.log`, `/tmp/oak-frames.log`,
`/tmp/oak-busy.log`. Helpers: `/tmp/uart_read.py <secs> [outfile]` (sets DTR/RTS false
before open), `/tmp/oak_idle.py`, `/tmp/oak_stop.py`.

Passed on the build **before** the async fix:

- Build/flash/boot on `Oaks-IOT`: `got IP 192.168.8.138`, `frame store: 2 x 49152 bytes,
  free heap 113416`, `HTTP: server on port 80`, `Free heap after web server: 105580`.
- Host pipeline `640x360@15 q60` (Docker depthai 2.30.0): `Connected: DM1098OAKD_WIFI |
  USB UsbSpeed.HIGH`, UART `frame 1: 5559 bytes, magic=FFD8` / `frame 1: complete`,
  increasing frame numbers, no drops.
- `GET /shot.jpg` → `200`, `Content-Type: image/jpeg`, magic `FFD8`, valid 640x360 JPEG.
- `GET /` → `200`, page contains the buttons.
- `GET /live.mjpg` (3 s, `curl --max-time`) → 46 boundaries, 46 JPEG parts, 283592 bytes.
- Busy/drop: two `--limit-rate 2k` live clients → UART `frame drop: busy (6251 bytes)`;
  after clients exit `/shot.jpg` → `200` valid JPEG, no reboot (frame numbering continued,
  last observed frame 788).
- SoftAP-only boot, SoftAP fallback after 30 s without station IP, and "fallback stays up
  after a later station connection" were each observed over UART in earlier sessions.

**Verified on the current flashed image (2026-12-12).** The async live-handler fix was
re-tested under a *held* browser Live client (`#view.src=/live.mjpg`,
`naturalWidth=640`): `/` → 200 in 27 ms, `/shot.jpg` → 200 in 49 ms,
`/shot.jpg?t=1` → 200 in 61 ms (the old single-threaded build hung all three), and
`Single shot` while Live was held loaded
`/shot.jpg?t=…` with `naturalWidth=640`, `naturalHeight=360`, `complete=true`.
`frame drop: busy` was observed on the new image when the shot request coincided with
the live client. Frames continued past 951 with no reboot (no banner/`rst:`), and both
containers were torn down (`docker ps --filter name=oak` empty). Browser screenshots
~1.5 s apart differed.

Still unrecorded (not required for the fix): per-part `FFD8…FFD9` check of `/live.mjpg`,
and the explicit `HTTP: live client disconnected` line (the disconnect log was missed by
the capture window; the following fast `/shot.jpg` shows the slot was released).

## The last fix (built, flashed, and verified under a held live client)

**Bug (reproduced):** `esp_http_server` in IDF 6 is a single task running a `select()`
loop (`components/esp_http_server/src/httpd_main.c`, `httpd_thread` at line 334;
sessions are processed serially by `httpd_process_session` at line 250). The old
`live_get()` looped forever inside the handler, so once the browser held `/live.mjpg`,
**every** request hung: `/`, `/shot.jpg`, `/shot.jpg?t=1`, `/live.mjpg` all timed out for
60 s until the tab was gone. `/shot.jpg?t=…` is unrelated to URL matching; it merely
arrived while the live handler owned the thread.

**Fix in `main/http_server.cpp`:** `live_get()` now calls
`httpd_req_async_handler_begin(req, &async)`, sets the multipart headers on the async
request, allocates `LiveStream{req, fd}`, and spawns `live_stream_task` (4096 B stack,
priority 5). The task runs the wait/send loop with the async req and finishes with
`httpd_resp_send_chunk(req, nullptr, 0)`, `httpd_req_async_handler_complete(req)`,
`vTaskDelete(nullptr)`. The httpd task returns immediately after the handover, so other
requests are served concurrently. API: `httpd_txrx.c:657` / `httpd_txrx.c:723`; header
docs `esp_http_server.h:875-900`.

Do not regress this: any handler that can outlive one frame interval must use the async
API. `/shot.jpg` waits at most 2 s (`frame_store_wait(..., 0, pdMS_TO_TICKS(2000))`) which
is fine on the httpd task. `/` is immediate.

## Exact next steps

1. Attribution / health (do not skip; UART is the only proof):
   ```sh
   cd jpeg_webserver && set +u && source ../set_env.sh
   python /tmp/uart_read.py 4            # expect "no response"/timeouts with RVC2 idle
   ```
   Read the board IP from the last boot capture (`grep -a "got IP" /tmp/oak-uart.log`);
   do not assume `192.168.8.138` — DHCP may move it. Host `wlp2s0` must be on
   `Oaks-IOT` and on the same subnet (currently `192.168.8.102`, gateway `192.168.8.1`):
   `docker exec nmcli nmcli connection show --active | grep wlp2s0`.

2. Start frames (release the RVC2, keep UART capture):
   ```sh
   docker rm -f oak-idle
   python -u /tmp/uart_read.py 35 /tmp/oak-frames.log &
   docker run --rm --name oak-host --privileged \
     -v /dev/bus/usb:/dev/bus/usb -v "$PWD/host":/app -w /app python:3.12-slim \
     bash -lc 'apt-get update >/dev/null && apt-get install -y --no-install-recommends libusb-1.0-0 >/dev/null \
               && pip install --no-cache-dir depthai==2.30.0 >/dev/null && python main.py' \
     > /tmp/oak-host.log 2>&1 &
   timeout 240 bash -c 'until grep -q "Connected:" /tmp/oak-host.log; do sleep 1; done'
   ```
   Expect `Connected:` and `frame N: … magic=FFD8` / `complete` pairs from frame 1.

3. Re-run the failing scenario (this is the acceptance test for the fix). In order:
   `docker rm -f oak-idle` (done in step 2) → start `oak-host` → wait for `Connected:` →
   reload the page (an open tab may still hold the old stream) → click `Live` → click
   `Single shot` **while Live is held** → `curl /` and `/shot.jpg` while Live is held.
   With the omp browser (tab `oak`, page `http://<board-ip>/`):
   - load the page, screenshot;
   - click `Live`, confirm two screenshots ~1.5 s apart differ;
   - **while Live is still held**, click `Single shot` and confirm the `<img>` loads:
     `document.querySelector("#view").currentSrc` contains `/shot.jpg`,
     `naturalWidth == 640`, `naturalHeight == 360`, `complete == true`. A probe taken too
     early shows `src:""`/`w:0`; re-probe until `complete`, and check `tab.errors()` /
     `console()` if it stays 0;
   - while Live is held, also `curl` `/` and `/shot.jpg` (with `--max-time 8`): both must
     answer promptly. On the old build these hung;
   - optionally split the captured multipart body on `--frame` and confirm each JPEG part
     starts `FFD8` and ends `FFD9`;
   - Expect UART `HTTP: live client connected` and, on leaving, `HTTP: live client
     disconnected`.

4. Busy-drop re-test: two `curl --limit-rate 2k --max-time 6` clients on `/live.mjpg`,
   capture UART 16 s, expect a rate-limited `frame drop: busy`; then `/shot.jpg` → `200`
   and no reboot.

5. Cleanup: close the browser tab, stop capture, `docker rm -f oak-host`,
   `docker ps --filter name=oak` must print nothing (`oak-idle` was removed in step 2).
   Leave the RVC2 with no pipeline (the
   host container exit does that) or relay whatever the user asks.

## Hardware hazards (learned this session, do not rediscover the hard way)

- GPIO12 is MISO **and** the ESP32 MTDI strap (VDD_SDIO 3.3 V vs 1.8 V). Resetting while
  the RVC2 drives MISO can latch 1.8 V → `flash-id` reads `ff`/`1.8V`, ROM loops
  `flash read err, 1000`. Recovery that worked: bring the RVC2 into runtime mode with a
  depthai host (`oak_idle.py`, prints `idle for …`), confirm 0 frames, then
  `idf.py -p /dev/ttyUSB0 flash`; flash-id then reads `20`/`3.3V`.
- One process owns `/dev/ttyUSB0`; check `lsof /dev/ttyUSB0`.
- Never reset via pyserial DTR/RTS. Use `python -m esptool --chip esp32 -p /dev/ttyUSB0 run`
  or `idf.py flash`. `uart_read.py` sets DTR/RTS false before `open()`, on purpose.
- Stale pipeline on the RVC2 produces frames without a host. Proof of a fresh run needs
  `Connected:` in `/tmp/oak-host.log`, frame numbering restarting at 1, and `magic=FFD8`.
- Bootloader 0.0.15 warning is expected; do not flash NOR/factory bootloader unless asked.
- The RVC2 may answer `Couldn't boot device to bootloader - X_LINK_ERROR` once; retrying
  the depthai container succeeded. Enumerate `03e7:f63d` = runtime, `03e7:f63b` = boot mode.

## Code map

- `main/app_main.cpp` — banner, `frame_store_init` → `init_esp32_spi` → `spi_task` →
  `wifi_link_start` → `wifi_link_wait_ready(35000)` → `frame_store_alloc` →
  `http_server_start`. `on_chunk` feeds `frame_store_feed` and logs one start/one complete
  line per frame. On `chunk_message` failure: `frame_store_abort`.
- `main/frame_store.{h,cpp}` — 2 × 48 KiB internal-DRAM slots (`FRAME_SLOT_BYTES`),
  mutex, refcounts, latest id; drops are whole-frame and rate-limited (first drop, reason
  change, every 100th): `magic`, `oversize`, `busy`, `unavailable`. `frame_store_wait`
  polls every 10 ms and honors the tick timeout; `after_id` 0 accepts any frame.
- `main/wifi_link.{h,cpp}` — NVS/netif/event loop, station join, monitor task
  (1 s ticks: reconnect at 1,6,11… s without IP; SoftAP fallback at 30 s), PS none,
  heap logs. `wifi_link_wait_ready` polls `sta_has_ip || ap_started`.
- `main/http_server.{h,cpp}` — page, snapshot, async MJPEG. `httpd` config:
  `max_open_sockets = 7`, `lru_purge_enable = true`, `send_wait_timeout = 5` s.
- `main/Kconfig.projbuild` — `JPEG_WIFI_SSID/PASSWORD`, `JPEG_AP_SSID/PASSWORD`.
- `main/CMakeLists.txt` — sources + `REQUIRES depthai-spi-api esp_wifi esp_http_server
  nvs_flash esp_event esp_netif esp_system heap`.
- `sdkconfig.defaults` — DIO/40 MHz/4 MB + `CONFIG_PARTITION_TABLE_SINGLE_APP_LARGE=y`.
- `host/main.py` — ColorCamera 1080P sensor, video 640x360@15 BGR → VideoEncoder MJPEG
  q60 → SPIOut `spipreview` bus 0, blocking off, queue 1.
- `docs/adr/0001-http-frame-budget.md`, `CONTEXT.md`, `README.md` — updated for the HTTP
  layer (48 KiB slots, latest-frame-wins, drop semantics, SoftAP). Keep 48 KiB in sync if
  `FRAME_SLOT_BYTES` changes.
- Untracked `.cache/` appeared during builds; not source.

## Uncommitted work

`git status`: modified `CONTEXT.md`, `README.md`, `host/main.py`, `main/CMakeLists.txt`,
`main/app_main.cpp`, `sdkconfig.defaults`; new `docs/`, `main/Kconfig.projbuild`,
`main/frame_store.*`, `main/wifi_link.*`, `main/http_server.*`. Nothing committed; do not
commit unless asked.

## Verification commands that must pass before calling this done

- `idf.py build` ends `Project build complete`.
- Fresh boot UART: banner, `WIFI: got IP …`, `frame store: 2 x 49152 bytes`, `HTTP: server
  on port 80`, `Free heap after web server: …`.
- `curl --max-time 8 http://<ip>/shot.jpg` → 200 image/jpeg, `FFD8`, 640x360.
- Browser Live-held → `/` and `/shot.jpg` still answer; `Single shot` loads while Live is
  held; two live screenshots differ.
- `frame drop: busy` under two slow clients; `/shot.jpg` recovers 200.
- Teardown: no `oak-host` container.

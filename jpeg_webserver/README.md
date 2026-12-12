# OAK-D-IoT ESP32 JPEG-over-SPI app

ESP32 firmware that receives MJPEG frames from an OAK-D-IoT-40 over SPI, plus the
host script that uploads the producing pipeline over USB.

Board: **OAK-D-IoT-40** (RVC2 `03e7:f63d`, serial `14442C1021A85BD700`) with an
ESP32-WROOM (4 MB flash) behind the CP2102N on `/dev/ttyUSB0`, MAC
`98:cd:ac:88:57:a4`.

## Pin map

SPI2 (HSPI) master on the ESP32, wired to the RVC2:

| Signal    | ESP32 GPIO |
| --------- | ---------- |
| MOSI      | 13         |
| MISO      | 12         |
| SCLK      | 14         |
| CS        | 15         |
| HANDSHAKE | 2          |

The OAK-D-IoT board currently enumerates in USB boot mode, so the pipeline is
host-uploaded at runtime; no `.dap` NOR-flash application is involved.

## Data flow

```mermaid
flowchart LR
  cam["ColorCamera<br/>640x360@15 BGR"] --> enc["VideoEncoder<br/>MJPEG q60"]
  enc --> spi["SPIOut<br/>stream 'spipreview'<br/>bus 0"]
  spi -- "SPI2 MOSI/MISO/SCLK/CS<br/>handshake GPIO2" --> esp["ESP32<br/>chunk_message('spipreview')"]
  host["host/main.py over USB"] -.uploads pipeline.-> cam
```

## Build the firmware

Requires ESP-IDF **6.1.1**.

```sh
source ../set_env.sh
idf.py set-target esp32
idf.py build
```

`sdkconfig.defaults` pins DIO / 40 MHz / 4 MB flash to match the board; verify
`CONFIG_ESPTOOLPY_FLASHSIZE_4MB=y` in `sdkconfig`. If a stale `sdkconfig` predates
the defaults file, delete it and rerun `idf.py set-target esp32`.

The `factory` partition is the 1.5 MB single-app variant
(`CONFIG_PARTITION_TABLE_SINGLE_APP_LARGE=y`): the WiFi and HTTP stack grows the image
well past the 1 MB default on a 4 MB flash.

## Flash

```sh
idf.py -p /dev/ttyUSB0 flash
```

Must end with `Hash of data verified` and `Hard resetting via RTS pin`. UART
output at 115200 baud then shows:

```
OAK-D-IoT ESP32 SPI JPEG receiver
SPI: MOSI=13 MISO=12 SCLK=14 CS=15 HANDSHAKE=2 @16MHz
Waiting for DepthAI JPEG frames on SPI stream 'spipreview'...
WIFI: station joining '<ssid>'
WIFI: got IP 192.168.1.42
WIFI: free heap after IP: 214320
frame store: 2 x 49152 bytes, free heap 109056
HTTP: server on port 80
Free heap after web server: 100328 bytes
frame 1: 22184 bytes, magic=FFD8
frame 1: complete (22184 bytes)
```

`Timeout: no response from remote device...` before the host starts is expected. So are
`frame drop: unavailable` lines before `HTTP: server on port 80`: the SPI task starts
first and its frames are dropped until the two frame slots are allocated after WiFi.

## WiFi and web endpoints

The firmware joins a WiFi network as a station, with its own SoftAP as a fallback. Both
are configured in `idf.py menuconfig` → **JPEG webserver**:

| Option            | Meaning                                                    |
| ----------------- | ---------------------------------------------------------- |
| `JPEG_WIFI_SSID`  | network to join; empty means "SoftAP only"                  |
| `JPEG_WIFI_PASSWORD` | password for that network                                |
| `JPEG_AP_SSID`    | SoftAP name, default `oak-jpeg`                             |
| `JPEG_AP_PASSWORD`| SoftAP password, default `oakjpeg123`; empty makes it open  |

With a non-empty `JPEG_WIFI_SSID` the ESP32 joins that network and starts the SoftAP only
if it has no IP after 30 s. The SoftAP stays up after a later station connection, so a
board that fell back is still reachable at `192.168.4.1`.

The ESP32 radio is 2.4 GHz only: a 5 GHz-only network never joins.

### Find the board's address

The station IP is DHCP-assigned and printed once per boot:

```
WIFI: got IP 192.168.1.42
```

Read it from the UART (115200 baud, `/dev/ttyUSB0`) or look for the board's MAC
`98:cd:ac:88:57:a4` in the router's client list. If no station IP arrived, the board is
on its own SoftAP: join `oak-jpeg` (password `oakjpeg123`) and use `192.168.4.1`.

### Open the page

Browse to `http://<board-ip>/` (or `http://192.168.4.1/` on the SoftAP):

- **Single shot** loads the most recent complete frame as a still JPEG.
- **Live** switches to the MJPEG feed; the image updates continuously.
- **Stop** clears the view and ends the stream.

The page has no external assets and needs no authentication, so any device on the same
network can open it. From a shell, the same endpoints:

```sh
IP=<board-ip>
curl -sS -o shot.jpg "http://$IP/shot.jpg"        # one JPEG (503 until a frame exists)
curl -sS "http://$IP/live.mjpg" -o live.mjpg      # MJPEG stream until interrupted
```

| Endpoint    | Response                                                              |
| ----------- | --------------------------------------------------------------------- |
| `/`         | HTML page with snapshot and live-feed buttons                         |
| `/shot.jpg` | latest frame as one JPEG; `503` until the first frame arrives         |
| `/live.mjpg`| `multipart/x-mixed-replace` MJPEG feed, latest-frame-wins             |

`/shot.jpg` and `/` answer while a live client is connected: the MJPEG loop runs on its
own task, not on the HTTP server's task. A paused or slow live client only causes frames to
be skipped (`frame drop: busy` on the UART), never a stall of the other endpoints.

No authentication: any client on the network can read the frames.

## Run the host pipeline

### Primary: Docker (privileged)

The host USB node is `root:root 0664` and no Luxonis udev rule is installed, so
the reference runner is a throwaway privileged container that mounts
`/dev/bus/usb`:

```sh
docker run --rm --name oak-host --privileged \
  -v /dev/bus/usb:/dev/bus/usb \
  -v "$PWD/host":/app -w /app \
  python:3.12-slim \
  bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
            && pip install --no-cache-dir depthai==2.30.0 && python main.py'
```

Expected: `Connected: ... | USB ...`, then the UART log emits one pair of lines
per frame:

```
frame 1: 44865 bytes, magic=FFD8
frame 1: complete (44865 bytes)
```

`magic=FFD8` is the JPEG SOI marker — that is the proof the ESP32 received real
MJPEG payloads. Frame sizes vary with scene content.

### Fallback: native udev + venv

One-time, as root:

```sh
sudo install -m 0644 tools/99-oak.rules /etc/udev/rules.d/99-oak.rules
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=usb --attr-match=idVendor=03e7
```

Unplug/replug the Type-C cable, then:

```sh
/usr/bin/python3 -m venv .venv
.venv/bin/pip install -r host/requirements.txt
.venv/bin/python host/main.py
```

Use `/usr/bin/python3` (3.12) rather than the IDF shell's `python3`: DepthAI
2.30.0 publishes no wheel for Python 3.14. On other hosts, Python 3.10–3.13
works.

## Layout

- `components/depthai-spi-api/` — vendored Luxonis SPI API component
  (`luxonis/depthai-spi-api` `5b179bd`), ported to IDF 6.
- `main/app_main.cpp` — chunked message loop on stream `spipreview`; logs one
  start/complete line per frame instead of one per 256-byte packet, so the
  115200-baud UART does not stall the SPI reader, and feeds each chunk to the
  frame store.
- `main/frame_store.*` — two fixed 48 KiB slots, one being filled from SPI and
  one held by an HTTP client; a frame that cannot get a slot is dropped whole.
- `main/wifi_link.*` — station join, 30 s SoftAP fallback, and the ready wait.
- `main/http_server.*` — `/`, `/shot.jpg`, `/live.mjpg`.
- `main/Kconfig.projbuild` — the `JPEG webserver` menuconfig options.
- `host/main.py` — ColorCamera(640x360@15) → VideoEncoder(MJPEG q60) → SPIOut
  pipeline.
- `tools/99-oak.rules` — udev rule for the native fallback.

## Notes

- Sources vendored from `luxonis/esp32-spi-message-demo` at `7b9184c`
  (submodule `depthai-spi-api` at `5b179bd`). That repo is
  **archived / community-supported**, not an officially maintained Luxonis
  product.
- IDF 6 port differences: modern `idf_component_register`, `HSPI_HOST` →
  `SPI2_HOST`, `GPIO_PIN_INTR_NEGEDGE` → `GPIO_INTR_NEGEDGE`, `xQueueHandle` →
  `QueueHandle_t`, `esp_spi_flash.h`/`esp_wifi.h` dropped from the SPI header,
  and legacy format-string / `deprecated-literal-operator` diagnostics demoted
  to warnings.

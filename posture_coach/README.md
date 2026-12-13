# Host-connected squat coach

The RVC2 runs BlazePose and sends pose landmarks over SPI; the ESP32 turns them
into squat state, rep count and faults, and serves a status page over WiFi. The
host uploads the pipeline and holds the RVC2's USB link for the session; the ESP32 is
the only consumer of the pose stream.

Board: **OAK-D-IoT-40** (RVC2 `03e7:f63d`, serial `14442C1021A85BD700`) with an
ESP32-WROOM (4 MB flash), MAC `98:cd:ac:88:57:a4`. Same pins as
[`jpeg_webserver`](../jpeg_webserver/README.md#pin-map): MOSI 13, MISO 12,
SCLK 14, CS 15, HANDSHAKE 2.

## Data flow

```mermaid
flowchart LR
  cam["ColorCamera<br/>1152x648 ISP 3/5"] --> pd["Pose detection NN<br/>+ custom post"]
  cam --> lm["ImageManip + DivideBy255"]
  lm --> lmn["Landmark NN<br/>full"]
  pd --> mgr["Script: manager<br/>packs Pose record"]
  lmn --> mgr
  mgr --> spi["SPIOut<br/>stream 'pose'<br/>bus 0"]
  spi -- "SPI2 MOSI/MISO/SCLK/CS<br/>handshake GPIO2" --> esp["ESP32<br/>pose_rx task<br/>SquatEngine"]
  esp --> page["GET / and /state<br/>WiFi + mDNS"]
  host["host/main.py<br/>holds USB link"] -.uploads pipeline.-> cam
```

The ESP32 is the event and status node: it does not decode JPEG and runs no
vision. All BlazePose inference happens on the RVC2's 4 TOPS; after upload the
graph has exactly one sink (`SPIOut` stream `pose`), so no host queue can stall
it.

## Build the firmware

Requires ESP-IDF **6.1.1**. The build fetches two managed components
(`espressif/cjson`, `espressif/mdns`) on first configure.

```sh
source ../set_env.sh
idf.py set-target esp32
idf.py build
```

Expected: `Project build complete`. `sdkconfig.defaults` pins DIO / 40 MHz / 4 MB
flash and the large single-app partition table.

## Flash

Read [Before resetting or flashing](../jpeg_webserver/README.md#before-resetting-or-flashing)
first: GPIO 12 is SPI MISO *and* the MTDI strapping pin, so the ESP32 must never
be reset or flashed while the RVC2 streams.

```sh
lsof /dev/ttyUSB0                      # must be empty
idf.py -p /dev/ttyUSB0 flash
```

Must end with `Hash of data verified` and `Hard resetting via RTS pin`. UART at
115200 baud then shows:

```
OAK-D-IoT posture coach
SPI: MOSI=13 MISO=12 SCLK=14 CS=15 HANDSHAKE=2 @16MHz
Waiting for DepthAI pose records on SPI stream 'pose'...
WIFI: got IP 192.168.1.42
HTTP: status page on port 80
MDNS: http://posture.local/
Free heap after web server: 1xxxxx bytes
```

The SPI task starts before WiFi, so it is already polling when the RVC2 begins
streaming.

## WiFi

`idf.py menuconfig` → **Posture coach**:

| Option | Meaning |
| --- | --- |
| `POSTURE_WIFI_SSID` | station network to join; empty means SoftAP only |
| `POSTURE_WIFI_PASSWORD` | password for that network |
| `POSTURE_AP_SSID` | SoftAP name, default `oak-posture` |
| `POSTURE_AP_PASSWORD` | SoftAP password, default `oakposture123`; empty makes it open |

With a non-empty SSID the board joins that network and starts the SoftAP only
after 30 s without an IP. The ESP32 radio is 2.4 GHz only; a 5 GHz-only SSID
never joins. The station IP is in `WIFI: got IP ...` on the UART and in the
`ip` field of `/state`.

## Run the pipeline

`host/` is the runner, not a firmware module. The OAK-D-IoT enumerates in USB boot
mode; the runner uploads the graph and keeps the device open for as long as it runs,
because the RVC2 stops its pipeline when the host link goes away. It reopens the
device by itself after a link loss.

One `dai.Device` at a time: stop `3d_wireframe`'s host or any `oak-host` /
`oak-idle` container first. Teardown is `docker stop oak-posture`, which closes the
device gracefully.

```sh
docker run --rm --name oak-posture --privileged \
  -v /dev/bus/usb:/dev/bus/usb \
  -v "$PWD/host":/app -w /app \
  python:3.12-slim \
  bash -lc 'apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 \
            && pip install --no-cache-dir -r requirements.txt \
            && exec python -u main.py'
```

Expected host log:

```
preview 1152x648 isp 3/5 pad_h 252
holding the device open; Ctrl-C or docker stop oak-posture to end
connecting...
Connected: <name> | USB UsbSpeed.HIGH | 14442C1021A85BD700
alive 5 s
alive 10 s
```

Then the ESP32 UART shows pose messages arriving:

```
pose 100: 816 bytes magic=314D4F50 count=33 lm=0.91
pose 200: 816 bytes magic=314D4F50 count=33 lm=0.90
```

A `Connected:` line followed by growing `msgs` proves the current upload is live:
the RVC2 loses the pipeline when the host exits, so a stale pipeline cannot
outlive the runner.

Native fallback (`/usr/bin/python3`, DepthAI 2.30.0 has no wheel for the IDF
venv's Python 3.14):

```sh
/usr/bin/python3 -m venv .venv
.venv/bin/pip install -r host/requirements.txt
.venv/bin/python host/main.py
```

## Status page

`http://posture.local/` (mDNS) or `http://<station-ip>/`; on SoftAP use
`http://192.168.4.1/`.

| Endpoint | Response |
| --- | --- |
| `GET /` | self-contained page: state, reps, angles, faults, confidence, message/error counters, last-message age, IP, RSSI, uptime, 2D skeleton, rep log |
| `GET /state` | the same snapshot as JSON |
| `GET /favicon.ico` | `204` |

The page polls `/state` every 250 ms. The skeleton is drawn on a 360x360 canvas
from the 33 image landmarks, skipping any with visibility below 0.3; after
1 s without a pose message the page shows `No pose data` and clears it.

```sh
curl -sS http://posture.local/state | jq '{msgs,errors,last_age_ms,state,reps}'
```

`msgs` must increase and `last_age_ms` stay below ~200 while the pipeline streams.
`errors` stays flat while records flow; it also counts SPI polls that found no
message, so it climbs while the RVC2 is idle or absent.

`/state` fields: `seq`, `uptime_ms`, `state` (`NO_POSE`, `STANDING`,
`DESCENDING`, `BOTTOM`, `ASCENDING`), `reps`, `knee`, `hip`, `torso`, `asym`,
`conf`, `faults` (`SHALLOW`, `TORSO_LEAN`, `ASYMMETRY` of the last completed
rep), `min_knee_rep`, `msgs`, `errors`, `last_age_ms`, `ip`, `rssi`, `lms`
(33 × `[x, y, visibility]`), `events` (last 10 reps).

## Squat rules

Angles are 3D, from the hip-centred world landmarks in metres; `knee` is
hip–knee–ankle, `hip` is shoulder–hip–knee, `torso` is mid-shoulder→mid-hip
against world up, `asym` is the left/right knee difference. A side is used only
when shoulder, hip, knee and ankle all have visibility ≥ 0.5; with both sides
usable the knee/hip angles are averaged. Angles are smoothed with an EMA
(α = 0.3), reset when no pose is visible.

| Threshold | Value |
| --- | --- |
| standing | knee ≥ 160° |
| rep starts (descending) | knee < 150° |
| bottom reached | knee ≤ 100° |
| rep completes | back to knee ≥ 160° |
| `SHALLOW` | rep minimum knee > 100° |
| `TORSO_LEAN` | rep maximum torso > 30° |
| `ASYMMETRY` | rep maximum left/right knee difference > 15° |

A shallow rep still counts. Losing the pose resets the in-flight rep without
counting it; the rep count and event ring survive.

## Link loss and recovery

Unplugging USB-C (or the RVC2 resetting) makes the runner log `link lost: ...`,
`reconnecting in 3 s` and then a new `Connected:` line; `msgs` resumes growing.
The page shows `No pose data` after 1 s without records and recovers on the next
record. The ESP32 keeps serving `/state` throughout as long as the 5 V barrel jack
is connected.

Repeated `link lost:` within seconds of each `alive` line, together with
`Device with id ... has crashed` and a dump under `host/.cache/depthai/crashdumps/`
whose `errorSource` is `RTEMS_FATAL_SOURCE_ASSERT`, means the RVC2 firmware
panicked rather than the cable failing: the runner keeps retrying, but the
pipeline only streams in the gaps.

## Re-flashing

Stop the runner first (`docker stop oak-posture`) so the RVC2 is not streaming, then
power-cycle the whole board and flash. Never reset the ESP32 alone while the RVC2
streams: GPIO 12 is driven by the RVC2 as MISO and a reset in that state can latch
the 1.8 V strapping fault ([HARDWARE.md](../HARDWARE.md)). A hung ESP32 is recovered
by power-cycling the whole board, never by an ESP32-only reset — which is why the
firmware adds no task-watchdog reset.

## Camera placement and power

Camera level at chest height, 2–3 m away, whole body including ankles inside the
square preview, one person. If ankles are cut off, move back or adjust the
camera height before changing thresholds.

Power: 5 V on the barrel jack is required while the NNs run; the USB-C data link
must stay attached for the whole session because the RVC2 stops its pipeline
without a host.

## Model attribution

`host/models/` and `host/custom_models/` are from
[geaxgx/depthai_blazepose](https://github.com/geaxgx/depthai_blazepose)
(MIT, see `host/LICENSE.depthai_blazepose.txt`): BlazePose pose-detection and
full landmark blobs, plus the `DetectionBestCandidate` and `DivideBy255` shave
blobs. `host/pipeline.py` and `host/manager_script.py` are derived from
`BlazeposeDepthaiEdge.py` and `template_manager_script.py` in the same
repository; the pipeline differs only in its sink (`SPIOut` `pose` instead of
`XLinkOut` `manager_out`) and the manager script packs the binary Pose record
instead of `marshal`.

If the message rate falls below ~10/s, swap in `pose_landmark_lite_sh4.blob`
(copy it to `host/models/` and point `LANDMARK_MODEL_FULL` at it); the wire
contract does not change.

## Tests

Host-side, no hardware:

```sh
g++ -std=c++17 -O2 -I main test/test_squat.cpp main/squat_engine.cpp -o /tmp/test_squat && /tmp/test_squat
g++ -std=c++17 -O2 -I main test/test_pose_record.cpp main/pose_record.cpp -o /tmp/test_pose_record && /tmp/test_pose_record
cd host && python3 -m unittest discover -s tests -v
```

Each `g++` line prints one `ok:` line. They cover the wire layout (816 bytes), chunked
reassembly, rejected magic/version/count/length, and the squat state machine with
clean, shallow, torso-lean and asymmetric reps, plus pose loss.

The unittest line runs `test_runner.py`'s three supervision checks (reopen after
`isClosed()`, retry after a failed open, stop before the first open); no device needed.

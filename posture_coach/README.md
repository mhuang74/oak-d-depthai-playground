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
  cam["ColorCamera<br/>1152x648 ISP 3/5"] --> lm["ImageManip<br/>crop ROI, 256x256"]
  lm --> div["DivideBy255 NN"]
  div --> lmn["Landmark NN<br/>full"]
  lmn --> mgr["Script: manager<br/>tracks ROI, packs Pose record"]
  mgr --> spi["SPIOut<br/>stream 'pose'<br/>bus 0"]
  spi -- "SPI2 MOSI/MISO/SCLK/CS<br/>handshake GPIO2" --> esp["ESP32<br/>pose_rx task<br/>SquatEngine"]
  esp --> page["GET / and /state<br/>WiFi + mDNS"]
  host["host/main.py<br/>holds USB link"] -.uploads pipeline.-> cam
```

The ESP32 is the event and status node: it does not decode JPEG and runs no
vision. All BlazePose inference happens on the RVC2's 4 TOPS; after upload the
graph has exactly six nodes — ColorCamera, ImageManip, two NeuralNetwork
(DivideBy255 and the landmark model), Script, SPIOut — and exactly one sink
(`SPIOut` stream `pose`), so no host queue can stall it.

## Pipeline nodes

Source: `host/pipeline.py` `build_pipeline()`.

| Node | Instance | Config | Links |
| --- | --- | --- | --- |
| `dai.node.ColorCamera` | `cam` | `CAM_A`, `THE_1080_P`, ISP `scale_nd` (default 3/5 → 1152x648), default 20 fps, preview `img_w x img_h` | `preview` → `pre_lm_manip.inputImage` |
| `dai.node.Script` | `manager_script` | rendered from `host/manager_script.py` | outputs `pre_lm_manip_cfg` → `pre_lm_manip.inputConfig`, `host` → `spi_out.input`; input `from_lm_nn` ← `lm_nn.out` |
| `dai.node.ImageManip` | `pre_lm_manip` | 256x256x3 max output, `setWaitForConfigInput(True)`, input queue 1 non-blocking | `out` → `divide_nn.input` |
| `dai.node.NeuralNetwork` | `divide_nn` | `host/custom_models/DivideBy255_sh1.blob` | `out` → `lm_nn.input` |
| `dai.node.NeuralNetwork` | `lm_nn` | `host/models/pose_landmark_{full,lite}_sh4.blob` | `out` → `manager_script` input `from_lm_nn` |
| `dai.node.SPIOut` | `spi_out` | stream `pose`, bus 0, queue 1 non-blocking | sole sink |

No XLinkIn/XLinkOut, detector NeuralNetwork, or StereoDepth.

No pose detector runs. The landmark model searches a fixed **acquisition ROI**:
the centered 648x648 square of the 1152x648 preview (`x` 252..900, full image
height), so the person stands centered. Once a body is visible the manager
script tracks it from the previous landmarks. The crop only moves on lower-body
evidence (both hips plus one knee visible), so a crop that scores high on a
shoulder-only cluster cannot drag it. A lost frame keeps the last good tracked
crop — the wider acquisition square is the harder crop to find the body in
again — while probing that square for a single frame every 10 lost frames; a
failed probe returns to the held crop, and after 40 lost frames (2 s at 20 fps)
the acquisition square becomes the crop again.

A subject outside the square is never acquired: the crop is fixed, so there is
no detector to re-box them. Move the subject first; if the body still will not fit,
`--roi-size 0.75` widens the search, but any value above `0.5625` asks for a crop
taller than the preview, which ImageManip clips to the image height and then
stretches to 256x256 — it is not a square crop any more, so prefer moving the
subject over changing this and never change squat thresholds to compensate.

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

Options go after `main.py`:

| Option | Meaning |
| --- | --- |
| `--model {full,lite}` | landmark model; default `full` |
| `--fps F` | camera preview frame rate; default `20` |
| `--frame-height H` | preview height in pixels, snapped to the nearest valid ISP scale; default `640` → `1152x648` |
| `--roi-size S` | acquisition ROI side as a fraction of the preview width; default the full preview height (`0.5625`) |

Expected host log:

```
preview 1152x648 isp 3/5 pad_h 252 model full fps 20 roi 0.5625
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

`knee` is hip–knee–ankle from the **x/y plane** of the hip-centred world
landmarks: the monocular depth term (`wz`) is dropped because that estimate is
the noisiest part of the angle. Dropping it is not sufficient on its own — the
measured stand and the left/right landmark disagreement it exposed are recorded
under "Follow-up change (knee projection)" in
[handover.md](reports/handover.md). `hip` is shoulder–hip–knee in 3D, `torso`
is mid-shoulder→mid-hip against world up, `asym` is the left/right knee
difference. A side is used only when shoulder, hip and knee have visibility
≥ 0.5 and the ankle ≥ 0.3 on that side; with both sides usable the knee/hip
angles are averaged. Angles are smoothed with an EMA (α = 0.3), reset when no
pose is visible.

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

Camera level at chest height, one person, whole body including ankles inside the
centered 648x648 acquisition ROI (`x` 252..900 of the 1152x648 preview,
full image height). Adjust distance so the whole body fills that square: too far and
BlazePose loses the ankles, too close and they fall outside the crop.

If `/state` stays `NO_POSE` while `lms` is non-empty, read the ankle entries
(`lms[27]`/`lms[28]`, third element): the ESP32 rejects a record whose ankle visibility
is below 0.3 (or shoulder, hip or knee below 0.5) even when the host accepted it. In the
2026-12-13 session a correctly tracked squat (image knee
93.9°–176.7°) was rejected this way with ankle visibility 0.2–0.3 under the then-0.5
gate, so this is the first thing to check before touching thresholds.

Power: 5 V on the barrel jack is required while the NNs run; the USB-C data link
must stay attached for the whole session because the RVC2 stops its pipeline
without a host.

## Model attribution

`host/models/` and `host/custom_models/` are from
[geaxgx/depthai_blazepose](https://github.com/geaxgx/depthai_blazepose)
(MIT, see `host/LICENSE.depthai_blazepose.txt`): the BlazePose **lite** and
**full** landmark blobs plus the `DivideBy255` shave blob. The pose-detection and
`DetectionBestCandidate` blobs are no longer shipped — no detector runs.
`host/pipeline.py` and `host/manager_script.py` are derived from
`BlazeposeDepthaiEdge.py` and `template_manager_script.py` in the same
repository; the pipeline differs in running the landmark branch alone (fixed
acquisition ROI, no detector), in its sink (`SPIOut` `pose` instead of
`XLinkOut` `manager_out`), and the manager script packs the binary Pose record
instead of `marshal`.

`full` is the default: on the 2026-12-13 hardware session the lite model counted
no reps at all in four minutes, while full counted 6 and produced
`TORSO_LEAN`/`ASYMMETRY` verdicts. Pose presence was low for both (lite ~30 %,
full 17–30 % of records, gaps concentrated at the bottom of the squat), so treat
`full` as the measured minimum and `lite` as an option for a faster device budget.
`--model lite` keeps the same 33-landmark wire contract. The acquisition ROI and
pacing can be tuned at run time with `--roi-size`, `--fps` and `--frame-height`
instead of editing the pipeline.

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

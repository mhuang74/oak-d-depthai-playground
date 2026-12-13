# Posture coach — handover

Status: **the production pose graph is landmark-only now
([ADR 0002](../docs/adr/0002-landmark-only-fixed-roi.md)) and streams without the RVC2 panic:
640 s on the lite model and 831 s on the full model, no `link lost:`, no `has crashed`, zero
new crash dumps, ~20.4 Pose records/s. Squat behaviour was partially verified in the
first session: reps count (6), and `TORSO_LEAN` and `ASYMMETRY` fire, but every counted
rep reports `SHALLOW` because the landmark stream is only 17–30 % continuous and the gaps
fall in `DESCENDING`/`BOTTOM`. A second hardware session on 2026-12-13, after the
`body_visible`/recovery change, re-passed the stability gate (`alive 300 s`, no new dump,
~19.3 records/s) but could not re-verify squat behaviour: the ESP32's ankle-visibility
gate (0.5 at the time; the ankle floor is 0.3 since the follow-up change recorded under
"Re-verification 2026-12-13") and its 3D world-landmark standing knee (140–156° measured
against a 160° threshold) rejected the records even though the image landmarks tracked a full squat
cleanly (knee 93.9°–176.7°), so `reps` stayed at 7. Neither limit is new: the first
session's rep ring already recorded minima of 130–150° while the stream carried 40°, and
the gate change touches only which crop the *host* tracks, not the ESP32's angle source. Details in "Re-verification
2026-12-13".** The panic history below — the combined camera + detector +
landmark + Script graph dumping `RTEMS_FATAL_SOURCE_ASSERT` +
`INVALID_HEAP_FREE` on the MSS CPU (19 dumps, depthai 2.30/2.32/2.33/2.34, bootloader
0.0.15 and 0.0.29), with camera-only, detector-only and landmark-only branches each
surviving 300 s — is what led to ADR 0002 and is kept intact as the diagnosis record.
Hostless operation was dropped by user decision on 2026-12-13: the coach runs with the
host connected. First written 2026-12-13 by the agents that executed the build plan and
the diagnosis; updated the same day by the agent that executed the landmark-only plan.

Read first: [`../README.md`](../README.md) (build/flash/run/runbook),
[`../docs/adr/0001-host-connected-squat-coach.md`](../docs/adr/0001-host-connected-squat-coach.md).

## What is done

| Area | State |
| --- | --- |
| `posture_coach/` project scaffold, Kconfig, CMake, sdkconfig.defaults | done |
| `components/depthai-spi-api/` copied verbatim from `jpeg_webserver` | done, unmodified |
| `main/wifi_link.{h,cpp}` (CONFIG_POSTURE_* rename only) | done |
| `main/pose_record.{h,cpp}` + `test/test_pose_record.cpp` | done, tests pass |
| `main/squat_engine.{h,cpp}` + `test/test_squat.cpp` | done, tests pass |
| `main/squat_state.{h,cpp}`, `main/http_status.{h,cpp}`, `main/app_main.cpp` | done, builds |
| `host/pipeline.py`, `host/manager_script.py`, blobs, MIT license | done, pipeline builds offline against depthai 2.30.0 |
| `host/runner.py` (supervision) + `host/tests/test_runner.py` | done, 3 tests pass |
| `host/main.py` (holds the link, reopens after loss) | done, verified on the board |
| Firmware build + flash | done, on the board now |
| Status page + `/state` over WiFi/mDNS | done, verified |
| Pose records over SPI to the ESP32 | done, verified — both `count=0` (24 B) and `count=33` (816 B) captured |
| Link-loss recovery (runner reopens after the RVC2 drops) | verified — 11 reopen cycles observed live |
| Squat behaviour with a person | **partially verified** — 6 reps counted with `TORSO_LEAN`/`ASYMMETRY` (first session); after the ankle gate dropped to 0.3 and the knee moved to the x/y projection, `state` reaches `DESCENDING`/`BOTTOM`/`ASCENDING` and one rep counted (`SHALLOW`+`ASYMMETRY`), but the stationary stand still reads 143–150° with `asym` 49–68°: one knee's landmarks are laterally displaced, not the thresholds — see "Follow-up change (knee projection)" |
| Hostless proof (host exits / USB-C removed) | dropped by user decision — see "The host must hold the link" |

## Files

```
posture_coach/
  CMakeLists.txt  sdkconfig.defaults  .gitignore
  docs/adr/0001-host-connected-squat-coach.md
  docs/adr/0002-landmark-only-fixed-roi.md
  main/  CMakeLists.txt Kconfig.projbuild idf_component.yml
         app_main.cpp pose_record.{h,cpp} squat_engine.{h,cpp}
         squat_state.{h,cpp} http_status.{h,cpp} wifi_link.{h,cpp}
  components/depthai-spi-api/        # verbatim copy
  host/  pipeline.py manager_script.py main.py runner.py requirements.txt
         tests/test_runner.py
         models/pose_landmark_full_sh4.blob models/pose_landmark_lite_sh4.blob
         custom_models/DivideBy255_sh1.blob
         LICENSE.depthai_blazepose.txt
  test/  test_squat.cpp  test_pose_record.cpp
  reports/handover.md                # this file
```

Root files touched: `CONTEXT.md` (new `## Squat coach` section: Runner, Pose record,
Pose stream, Squat state, Rep, Fault, Status page), `AGENTS.md` (one sentence naming
`posture_coach/` as the host-connected third project).

The `posture_coach/`-local files excluded by `.gitignore` are `build/`, `sdkconfig`,
`managed_components/`, `dependencies.lock`, and `host/.cache/` (DepthAI crash dumps
written there by the runner). All of `posture_coach/` except those paths is
committed with this report.

## Verified evidence

### Host tests (no hardware)

```sh
cd posture_coach
g++ -std=c++17 -O2 -Wall -Wextra -I main test/test_squat.cpp main/squat_engine.cpp -o /tmp/test_squat && /tmp/test_squat
g++ -std=c++17 -O2 -Wall -Wextra -I main test/test_pose_record.cpp main/pose_record.cpp -o /tmp/test_pose_record && /tmp/test_pose_record
cd host && python3 -m unittest discover -s tests -v
```

```
ok: 29 squat checks
ok: 26 pose record checks
test_open_failure_retries (test_runner.SuperviseTest.test_open_failure_retries) ... ok
test_reopens_after_link_loss (test_runner.SuperviseTest.test_reopens_after_link_loss) ... ok
test_stop_before_first_open (test_runner.SuperviseTest.test_stop_before_first_open) ... ok
Ran 3 tests in 0.001s
OK
```

Covers: 816-byte wire layout and field offsets, chunked reassembly, commit resetting
the assembly buffer, rejection of bad magic/version/count/length, clean/shallow/
torso-lean/asymmetric reps, pose loss, low visibility, event ring (10 of 12 reps kept,
chronological); and the supervision loop — reopen after `isClosed()`, retry after a
failed open with the retry delay honoured, stop before the first open.

### Host pipeline (no device)

Built offline in a throwaway venv (`/usr/bin/python3 -m venv /tmp/dai-venv`,
`pip install depthai==2.30.0`):

- `frame_geometry()` → `isp 3/5, 1152x648, pad_h 252`.
- `build_manager_script()` output compiles (`compile(code, ...)`), 101 lines.
- `struct.calcsize('<IHHiffI') == 24`, `struct.calcsize('<6f') == 24`.
- `build_pipeline()` creates exactly 9 nodes: ColorCamera, 2 ImageManip, 4
  NeuralNetwork, SPIOut, Script. **No XLinkOut.** SPIOut `streamName="pose"`,
  `busId=0`, input queue 1, non-blocking; `Script.outputs['host']` is connected
  to it.

### Firmware build

```sh
cd posture_coach && source ../set_env.sh && idf.py set-target esp32 && idf.py build
```

`Project build complete`; `posture_coach.bin` = `0xe1dd0` bytes, 40% of the
1.5 MB `factory` partition free. `sdkconfig` confirms DIO, 40 MHz, 4 MB,
`CONFIG_PARTITION_TABLE_SINGLE_APP_LARGE=y`. No warnings from `main/`.

### Flash and boot

UART was sampled with `dtr=False, rts=False` before flashing and showed only
`Timeout: no response from remote device...` (idle RVC2, safe to flash).

```sh
idf.py -p /dev/ttyUSB0 flash     # Hash of data verified / Hard resetting via RTS pin
```

Firmware is on the board and was serving throughout this session:

```
$ curl -sS http://posture.local/state
{"msgs":2003,"last_age_ms":27068,"state":"NO_POSE",...,"ip":"192.168.8.138","rssi":-27,"uptime_ms":600800}
```

- mDNS `posture.local` → 192.168.8.138 (station `Oaks-IOT`; the SSID/password were
  written into the local, gitignored `sdkconfig`, not into Kconfig defaults).
- `GET /` → 200, `text/html`; `GET /favicon.ico` → 204; `GET /state` →
  `application/json`, `no-store`, all fields present.
- ESP32 uptime tracked the power cycle (600800 ms at 05:36): the ESP32 never
  rebooted, including when its USB-UART disappeared.

### Pose records arrive over SPI

**Both** record shapes are now confirmed on hardware, read from the ESP32 UART with
DTR/RTS deasserted (no reset):

```
pose 500: 816 bytes magic=314D4F50 count=33 lm=1.00
pose 900: 816 bytes magic=314D4F50 count=33 lm=1.00
pose 1000: 24 bytes magic=314D4F50 count=0 lm=0.00
```

- `magic=314D4F50` = `POM1`, the wire contract holds; 816 bytes = 24-byte header +
  33 × 24-byte landmarks, exactly the layout the C++ tests pin.
- The earlier session's 4800-record run was `count=0` only (detection-only records,
  nobody in frame). This run produced `count=33` records, so the landmark branch —
  detector → landmark NN → manager → SPIOut → ESP32 reassembly — runs end to end.
- Open question for the squat work: those `count=33` records arrived with nobody in
  frame, and `/state` reported `lms` visibilities of all zeros (`conf` 0, `state`
  `NO_POSE`). Either the detector fired on a false positive and the landmark NN
  emitted unusable points, or visibilities are packed wrong for a real subject. A
  person in frame is required to tell those apart; the framing/visibility gate
  (`≥ 0.5` on shoulder, hip, knee, ankle at the time; the ankle floor is 0.3 since the
  follow-up change) is what rejected it.

### Runner holds and reopens the link (step 5c)

```sh
docker run --rm --name oak-posture --privileged \
  -v /dev/bus/usb:/dev/bus/usb -v "$PWD/host":/app -w /app python:3.12-slim \
  bash -lc 'apt-get update -qq && apt-get install -y -qq --no-install-recommends libusb-1.0-0 \
            >/dev/null && pip install --no-cache-dir -q -r requirements.txt \
            && exec python -u main.py --verbose'
```

Log (`/tmp/oak-posture.log`, 05:31:21–05:38):

```
preview 1152x648 isp 3/5 pad_h 252
holding the device open; Ctrl-C or docker stop oak-posture to end
connecting...
Connected: DM1098OAKD_WIFI | USB UsbSpeed.HIGH | 14442C1021A85BD700
alive 5 s
...
alive 30 s
link lost: device closed
reconnecting in 3 s
Connected: DM1098OAKD_WIFI | USB UsbSpeed.HIGH | 14442C1021A85BD700
```

Counts over the session (05:31:21–05:38:06): 36 `alive N s`, 12 `Connected:`, 11
`link lost: device closed`, 15 `reconnecting in 3 s`, 4 `open error:`. Every
supervision log literal in the plan appears verbatim, and each reopen produced a
working stream again — the supervision path is proven under real link loss, not just in
the unit tests. The `open error:` lines exercise the other branch on hardware too:

```
open error: RuntimeError: No available RVC2 devices found, but found 18446744073709551615 non RVC2 device[s]. To use RVC4 devices, please update DepthAI to version v3.x or newer.
reconnecting in 3 s
```

That is the `stage = "open"` path: DepthAI raised instead of returning a device, and the
loop retried (the garbled device count is DepthAI 2.30.0's own message for an empty USB
bus).

`/state` while the runner held the link (sampled every 5 s, `ip` 192.168.8.138 =
station `Oaks-IOT`):

| Time | `msgs` | `last_age_ms` | Note |
| --- | --- | --- | --- |
| 05:31:26 | 12 | 12 | pipeline up |
| 05:31:47 | 409 | 6 | ~20/s, records flowing |
| 05:31:52 | 451 | 2819 | frozen from here |
| 05:32:13 | 451 | 23297 | 21 s without a record |
| 05:32:18 | 508 | 29 | resumed after a reopen |
| 05:33:24 | 837 | 466 | burst |
| 05:34:26 | 943 | 32630 | frozen again |
| 05:36:02 | 2003 | — | ESP32 USB-UART dropped; WiFi `/state` kept answering |

`errors` stayed at 14 for the whole session. `msgs` only ever grew inside 20–40 s
windows between device crashes, so the plan's "≈100 msgs per 5 s for 3 minutes with no
`link lost:`" criterion was **not** met — not because of the runner, which kept
recovering, but because the RVC2 kept dying.

### Power cycle and enumeration (step 5a)

The user power-cycled both USB-C and the 5 V barrel jack at 05:29:56. Enumeration was
then sampled every 2 s for 60 s:

| Time | `lsusb -d 03e7:` |
| --- | --- |
| 05:29:57 | `Device 078` `f63d` |
| 05:30:01 | `Device 079` `f63c` |
| 05:30:11 | `Device 080` `f63d` |
| 05:30:15 | `Device 081` `f63c` |
| 05:30:27 | `Device 082` `f63d` |
| 05:30:30 | `Device 083` `f63c` |
| 05:30:42 | `Device 084` `f63d` |
| 05:30:46 | `Device 085` `f63c` |

`journalctl -k` shows a matching `USB disconnect` + `new high-speed USB device` pair
for each step. So the criterion "one device number for 60 s" failed even after a
whole-board power cycle with the barrel jack connected; the device cycles
`f63d`↔`f63c` every 10–15 s whenever no host owns it. `lsof /dev/ttyUSB0` was empty
and no `oak*` container existed at the start.

### Teardown (step 5f)

```sh
docker stop oak-posture      # SIGTERM -> SystemExit -> supervise()'s finally closes the device
```

- Runner log ends with `stopped`; container exits 0 and `--rm` removes it.
- `docker ps --filter name=oak` → empty.
- `/state` still answers (ESP32 on the barrel jack): `msgs` 2003, `last_age_ms` 27068,
  `state` `NO_POSE`.
- Status page in a real browser: `#state` renders `NO POSE DATA`, `#age` renders
  `no pose data` — the stale path after 1 s without records.

`docker rm -f` was not used: it cannot be caught, and the device would be left to its
watchdog instead of `device.close()`.

## The host must hold the link

The plan's hostless deliverable was dropped by user decision ("get it working with host
connected"). The evidence that forced it, from the previous session (2026-12-12):

- 22:30–22:33: the pose pipeline streamed for three minutes with the device held open —
  one `New USB device` at 22:30:23, no disconnect until 22:33:27, `msgs` 1277 → 4806 at
  ~20.5/s, `last_age_ms` < 50.
- Both long runs froze the exact second the uploading process exited (22:29 and
  22:33): the RVC2 does not keep a pipeline without a host.
- With no host at all, `journalctl -k` shows `03e7:f63d`↔`03e7:f63c` cycling every
  ~10 s (22:22–22:23, 22:34–22:44 that day; again 05:29–05:31 in this session).
- `jpeg_webserver`'s lighter pipeline also stopped when its host process exited, so this
  is board behaviour, not a pose-pipeline problem.

`host/main.py` therefore opens the device, uploads the pipeline and holds the USB link,
reopening it when DepthAI reports it closed. `isClosed()` is the liveness signal: the
watchdog stream plus monitor thread closes the connection on a missed ping
(`isClosed()` returns `closed || !watchdogRunning`). No EEPROM/RPC probe is used — a
blocking RPC on a dead link stalls the loop instead of detecting the loss.

## Blocker: the RVC2 firmware panics only when the full graph runs

Diagnosed on 2026-12-13 with a throwaway `host/diag.py` (deleted after use) that built
each bisect graph and ran it in one `dai.Device` for 300 s, recording stdout, the crash
dump delta and (for SPI runs) the ESP32 UART. The panic still dumps
`RTEMS_FATAL_SOURCE_ASSERT` on CPU 0 and `INVALID_HEAP_FREE` on CPU 1 (`PlgPpEnc`);
no run produced a host-side error from the NNs or the Script node.

| Rung | Graph | depthai | Result |
| --- | --- | --- | --- |
| 0 | `pose-spi` (production) | 2.30.0 | crashed ~70 s, 1 new dump |
| 1 | `pose-xlink` (SPIOut → XLinkOut) | 2.30.0 | crashed ~20 s |
| 2 | `pose-spi-novideo` (no `setVideoSize`) | 2.30.0 | crashed ~15 s |
| 3 | `pose-marshal-xlink` (upstream marshal packing) | 2.30.0 | crashed ~80 s |
| 4 | `camera` only (preview tap; dev. 13) | 2.30.0 | survived 300 s, 5437 frames at 297 s |
| 5 | `detect` branch only | 2.30.0 | survived 300 s, 5895 records at 296 s |
| 6 | `landmark-divide` branch only | 2.30.0 | survived 300 s, 5890 records at 296 s |
| 7 | `landmark-fp16` branch only | 2.30.0 | no panic, 0 records (FP16 config rejected) |
| — | `pose-spi --fps 10` | 2.30.0 | crashed ~30 s |
| 4.1 | `pose-spi` | 2.32.0 | crashed ~15 s |
| 4.2 | `pose-spi` | 2.33.0 | crashed ~20 s |
| 4.3 | `pose-spi` | 2.34.0 | crashed ~35 s |
| 4.4 | `pose-spi`, bootloader 0.0.29 | 2.30.0 | crashed ~25 s |

Counts and times are the last 5 s heartbeat, not end-of-run totals. Offline `--check` (exit 0,
`/tmp/diag-check.log`) built all eight graphs with the expected shapes (9/11, 9/11,
9/11, 9/11, 2/1, 5/4, 5/4, 4/3), and `pose-spi`'s built shape equaled
`P.build_pipeline()`.

- Every SPI run kept streaming before the crash: `/state` `msgs` grew and the UART
  printed `pose N: 816 bytes magic=314D4F50 count=33` with increasing `N`; the panic
  is not a link or ESP32 problem.
- The 2.30 dumps carry the CPU 0 ASSERT plus the CPU 1 heap-free; the 2.32/2.33/2.34
  dumps carry only the CPU 1 `INVALID_HEAP_FREE` (the newer fatal handler does not
  emit the CPU 0 report).
- Bootloader: with user approval, 0.0.15 was flashed from depthai 2.34 to **0.0.29**
  (`/tmp/flash-bootloader.log`: pre-flash `flashed 0.0.15 allowed True embedded
  0.0.29`, `flash ok: True`; `/tmp/bootloader-verify.log`: `flashed 0.0.29 allowed
  False embedded 0.0.29`). The full graph still panicked, so the bootloader is not the
  cause.
- Rung 7 (`landmark-fp16`) ran 300 s without panicking but produced zero NN outputs:
  `ImageManip` logged `Processing failed, potentially unsupported config` 6001 times
  and the landmark NN skipped every inference (`/tmp/diag-landmark-fp16.log`). The
  zero output may be the variant's frame type/size config rather than firmware
  support, so FP16 was not validated; the lite-model row was likewise not indicated
  because rung 6 survived.
- The RVC2 was absent from `lsusb -d 03e7:` right after the post-flash panic, then
  re-enumerated to `f63d` on its own; a whole-board power cycle is required only if it
  stops enumerating (never reset the ESP32 alone — GPIO 12 is MTDI).

Conclusion: every single-axis delta and the camera, detector and landmark-divide
branches alone are clean; the FP16 variant cannot run, and only the combined graph
(camera + two ImageManiPs + four NNs + Script) panics. No host-side production change
is supported by the ladder, so `pipeline.py` and the graph are unchanged. Squat
verification remains blocked; the next lever is an upstream firmware fix (19 dumps are
in `host/.cache/depthai/crashdumps/`).

## The landmark-only graph (second session, 2026-12-13)

The production graph is now the landmark branch alone (ADR 0002): ColorCamera →
ImageManip (+`DivideBy255`) → landmark NN → Script → SPIOut, exactly six nodes, no
detector, no XLinkOut, no host queue. The Script node crops a fixed centered acquisition
ROI, tracks the body from the previous landmarks, keeps the last good crop for 40 frames
across a loss, and only then widens back to the acquisition square. `host/models/pose_detection_sh4.blob`
and `host/custom_models/DetectionBestCandidate_sh1.blob` were deleted;
`host/models/pose_landmark_lite_sh4.blob` (7 551 424 B, blob hash
`5c4bd5ca93c099bc65f9a12b1317551496f0df0f`) was added. `host/main.py` gained
`--model`/`--fps`/`--frame-height`/`--roi-size`. The ESP32 firmware and the 816-byte Pose
record are unchanged.

### Offline checks

```
frame_geometry()      -> ((3, 5), 1152, 648, 252)
frame_geometry(360)   -> ((1, 3), 640, 360, 140)
build_pipeline() nodes -> ['ColorCamera', 'ImageManip', 'NeuralNetwork', 'NeuralNetwork', 'SPIOut', 'Script']
build_pipeline(model="full") nodes -> same six
build_manager_script(1152, 648, 252, 0.5625) -> 122 lines, compiles, no `${`, no detector symbols
```

`ok: 29 squat checks`, `ok: 26 pose record checks`, and 3 runner tests still pass.

### Stability: the panic is gone

Every run held one `dai.Device` and ended with `docker stop oak-posture` (`stopped`
logged, `Device closed`); the crash-dump directory stayed at **19** directories throughout,
and no run logged `link lost:`, `has crashed` or `[fatal]`.

| Run | Graph | Runtime | Records | Dumps |
| --- | --- | --- | --- | --- |
| 1 | `model lite fps 20 roi 0.5625` | 640 s alive | `msgs` +102 per 5 s (~20.4/s), `last_age_ms` < 50 | 19 → 19 |
| 2 | `model full fps 20 roi 0.75` | 831 s alive | same rate | 19 → 19 |
| 3+ | continued squat attempts, same graph | 265–867 s each | same rate | 19 → 19 |

First run log (`/tmp/posture-minimal.log`):

```
preview 1152x648 isp 3/5 pad_h 252 model lite fps 20 roi 0.5625
holding the device open; Ctrl-C or docker stop oak-posture to end
connecting...
Connected: DM1098OAKD_WIFI | USB UsbSpeed.HIGH | 14442C1021A85BD700
alive 5 s ... alive 300 s ... alive 640 s
stopped
```

UART during that run: `pose 500: 24 bytes magic=314D4F50 count=0 lm=0.01`,
`pose 700: 816 bytes magic=314D4F50 count=33 lm=0.95` — the wire contract is unchanged and
landmark records flow.

### Re-verification 2026-12-13 (after the gate/recovery change)

Production runner, committed tree (`model full fps 20 roi 0.5625`, the shipped default):

- `alive 300 s` with no `link lost:`, no `has crashed`, no `[fatal]`; crash-dump count
  **19 before and 19 after**; UART `pose N` advanced 4100 → 9900 in the 300 s window
  (≈19.3 records/s) with `magic=314D4F50`.
- `/state` 5 s apart: `msgs` 4141 → 4243 → 4344 → 4446 (20.4/s), `last_age_ms` 2–40 after
  streaming started (the first sample caught the pre-run stale value).
- `errors` crept 4 → 19 over roughly 16 000 records (≈0.1 %, one rejected record per
  ~700). A rejected commit is a parse failure (magic/version/count/length) or an
  interrupted reassembly, so this is the pre-existing SPI link, not the new graph.

Squat checks with a person, three sessions' worth of framing attempts:

- The landmark stream itself is correct. From `/state` `lms` sampled at ~8 Hz during three
  slow squats, the image-space knee angle (hip–knee–ankle from the wire landmarks) spans
  **93.9° at depth to 176.7° standing** — a full, well-tracked squat.
- The ESP32 accepted none of it. At the framing where the whole body fits the acquisition
  square (body ≈ 65 % of frame height) the minimum ankle visibility during the same trace
  was **0.27**, below the firmware's gate (0.5 at the time; ankle 0.3 since the follow-up
  change), so `state` stayed `NO_POSE`. At the closer framing reached earlier in the
  session (ankles 0.67–0.90, `conf` up to 0.87) the records were accepted but the **3D
  world-landmark** knee read 140–156° while standing, below the
  engine's 160° standing threshold, so no rep could complete; `reps` stayed at 7 and no
  new event appeared. This is the same signature as the first session (recorded minima
  130–150° while the stream carried 40°, resting `asym` 15–21° on a symmetric stance), so
  it is the known depth (`Identity_4`) bias, not a regression from the gate/recovery
  change, which only decides which crop the host tracks.
- ROI attempts: `0.5625` (default), `0.75`, `1.0` (feet lost at the frame bottom) and
  `0.45` (head clipped, every visibility zero). No configuration made ankles ≥ 0.5 (the
  gate at the time; 0.3 since) and a stable ≥ 160° standing angle coincide.
- No squat threshold or firmware file was changed, per plan. The next lever is on the
  board side: the ankle gate (firmware `min_visibility`) and/or a host-side angle source
  that does not depend on the monocular world landmarks (the image-plane angles are good);
  both need a decision before they are changed.

#### Follow-up change (ankle gate 0.3), re-verified on the board 2026-12-13

Decision taken: the ankle comparison alone moved to **0.3**
(`SquatConfig::min_ankle_visibility`); shoulder, hip and knee keep
`min_visibility` 0.5. `side_usable` now takes both thresholds, and `conf` still reports
the true minimum visibility of the used side(s), so an accepted record can report `conf`
0.30–0.49.

Offline proof (compiled host-side, no hardware): `ok: 33 squat checks` — including
`test_ankle_gate`, which accepts ankles at exactly 0.30 (`valid`, `STANDING`) and rejects
0.29 (`NO_POSE`); `ok: 26 pose record checks`; runner `Ran 3 tests … OK`.

Hardware, same session, production runner (`model full fps 20 roi 0.5625`):

- Flash: `idf.py -p /dev/ttyUSB0 flash` → `Hash of data verified`, `Hard resetting via RTS
  pin`; boot banner `posture_coach` compile time `Dec 13 2026 18:44:17`, `WIFI: got IP
  192.168.8.138`, `MDNS: http://posture.local/`, `Free heap after web server: 190696
  bytes`. `/state` restarted at `seq 0`, `uptime_ms` 21 s, `reps` 0 — a genuine reset, not
  the RVC2's retained pipeline.
- Runner: `Connected: DM1098OAKD_WIFI | USB UsbSpeed.HIGH | 14442C1021A85BD700`, ~22
  Pose records/s, `last_age_ms` ≤ 53. Crash dumps **19 before and 19 after**; no
  `has crashed`, no `[fatal]`. `Timeout: no response from remote device...` appears in
  UART until the host attaches, as expected with no host holding the link.
- Gate, `/state` sampled at 1 Hz: records the old 0.5 ankle floor would have rejected are
  now accepted. `vis_a` 0.47/0.48 with `conf` 0.48 → `state` `DESCENDING` (both ankles
  below 0.5, so both sides were unusable before); `vis_a` 0.19/0.43 with `conf` 0.43 →
  `BOTTOM`, the single-side path with the left ankle below 0.3 while the used right side's
  own minimum was 0.43, still under the old floor. The `vis_a` 0.24/0.56 → `BOTTOM` sample
  (`conf` 0.56) proves nothing about the change: its used side was already ≥ 0.5, so the
  old gate admitted it too. Closer framing (ankles 0.90–0.99, `conf` up to 0.99) cycled
  `DESCENDING → BOTTOM → ASCENDING`.
- Reps still do not count, and the blocker is the known world-landmark bias, not the gate.
  Over 150 samples at 5 Hz (~48 s) spanning three slow squats: `DESCENDING` 21, `BOTTOM`
  39, `ASCENDING` 33, `NO_POSE` 57 (landmark-stream gaps plus the subject leaving frame at
  the end); knee 35.8°–**144.6°**, `conf` up to 0.98, `reps` 0, `events` empty, no sample
  reached `STANDING`. Standing knee 144.6° is below `stand_knee` 160°, so no rep can
  complete. `stand_knee`/`descend_knee`/`bottom_knee` are unchanged, by plan — lowering the
  standing threshold (or taking knee angles from the image plane) needs a separate
  decision.

Status after this change: the visibility gate no longer rejects a well-tracked squat; the
**world-landmark standing knee is the only remaining blocker** to counting reps.

#### Follow-up change (knee projection), re-verified on the board 2026-12-13

Change: the knee angle now comes from the **x/y projection** of the hip-centred world
landmarks (`world_xy`, `wz` dropped); `hip` and `torso` stay 3D. Offline proof:
`ok: 36 squat checks`, including `test_knee_projection`, which builds a pose whose 3D knee
is 150° and whose x/y projection is 175° and asserts the engine reports 175° / `STANDING`.
Flashed (`Hash of data verified`), board reset, runner up (`Connected:`, crash dumps 19
before and 19 after, no `has crashed`).

Result: **the stationary stand did not move.** 28 samples at 2.5 Hz while standing still,
`conf` 0.86–0.97: knee **143.4–150.6°** (mean ≈ 146), `asym` **49–68°**. That two-sided
mean is indistinguishable from the 3D reading it replaced (144.6°), so depth error is not
what holds it down; the ceiling did move, see the squat run below.

Where the remaining loss is, measured on one stationary frame (per-side angles computed
from `/state` `lms` image coordinates, `x` scaled by 1152/648; the firmware's projected
world x/y is not exposed, so its per-side split is inferred from `knee` and `asym`):

| Side | image x of hip/knee/ankle | image y | image-plane knee | firmware split (inferred) |
| --- | --- | --- | --- | --- |
| right | 0.46 / 0.46 / 0.46 | 0.42 / 0.56 / 0.68 | 180.0° | ≈ 178° |
| left | 0.54 / 0.56 / 0.53 | 0.43 / 0.56 / 0.68 | 141.2° | ≈ 112° |

Both legs have identical y for hip, knee and ankle, so the stance is not staggered — the
left knee landmark sits ~23 px laterally outside the hip–ankle line while the right leg is
a perfectly straight vertical. The left/right disagreement is therefore a landmark defect,
not a pose, and it is what drags the two-side mean of 145° (and `asym` 49–68° against the
15° `ASYMMETRY` threshold). The projected world x/y is also not the same estimate as the
image landmarks: the same left knee reads 141° from the image coordinates and ≈ 112° from
the world x/y, so option "use the image-plane angle instead" would read 180/141 →
mean ≈ 160.5°, `asym` ≈ 39° at this framing — still at the boundary and still tripping
`ASYMMETRY`.

Squats (150 samples at 5 Hz, ~48 s): `STANDING` 1, `DESCENDING` 22, `BOTTOM` 2,
`ASCENDING` 11, `NO_POSE` 114; knee 90.9–**162.2°**; `reps` 0 → **1**; one event at
`t` 601204 ms with faults `SHALLOW` + `ASYMMETRY`, `min_knee` 134.2, torso 20.7, `asym`
70.7. The single completed rep crossed 160° only on a frame where `asym` reported 0 — the
single-side path, i.e. one side was below the visibility gate. Counting is therefore still
accidental, and every counted rep would carry `ASYMMETRY`.

Verdict: **partial, and the headline is the left/right disagreement, not the threshold.**
The projection works as an angle source — it removes the depth term and the knee ceiling
rose from 144.6° (3D) to 162.2°, above `stand_knee` 160° — so it is not a dead end. What
it did not do is make counting reliable: the stationary two-sided mean stays at 143–150°
while the per-side knees disagree by **55–75°**, which drags the mean under 160 for most
of the run (114 of 150 samples `NO_POSE`) and lets the one completed rep through only on a
single-side frame at `conf` 0.66, still stamped `ASYMMETRY` (70.7) and `SHALLOW`
(`min_knee_rep` 134.2). Threshold retuning stays premature at `asym` 49–68° while standing.
Next target is that asymmetry, not `stand_knee`: reject (rather than average) a side whose
per-side angle disagrees, fix the framing/view so the sagittal knee bend is visible in the
plane being measured, or take the angle from a source that is not the monocular world
landmarks.

### Squat behaviour: partial

With a person framed, `/state` reached `STANDING` (`conf` 0.51–0.79, non-zero `lms`),
`DESCENDING`, `BOTTOM` (knee 40–94°) and `ASCENDING`, and the rep ring recorded six reps:

| Rep | knee (min) | torso (max) | asym (max) | faults |
| --- | --- | --- | --- | --- |
| 1 | 133.1 | 14.2 | 77.1 | `SHALLOW`, `ASYMMETRY` |
| 2 | 149.7 | 30.8 | 0.0 | `SHALLOW`, `TORSO_LEAN` |
| 3 | 142.4 | 13.5 | 45.4 | `SHALLOW`, `ASYMMETRY` |
| 4 | 130.1 | 26.5 | 0.0 | `SHALLOW` |
| 5 | 132.9 | 32.4 | 58.8 | `SHALLOW`, `TORSO_LEAN`, `ASYMMETRY` |
| 6 | 149.0 | 31.6 | 0.0 | `SHALLOW`, `TORSO_LEAN` |

So rep counting, `TORSO_LEAN` (> 30°) and `ASYMMETRY` (> 15°) are verified on hardware.
The **deep-rep check is not**: every rep's recorded minimum knee is 130–150° although the
stream does contain knees down to 40°, and no rep was reported clean. Cause, measured from
4 Hz `/state` sampling:

- only **17–30 %** of records carried a pose; good stretches reached 60 s, gaps had a
  median of 1.7–2.2 s (all figures from the 4 Hz `/state` sampler log, one writer, no
  duplicate timestamps; the rep table above is read from the ESP32's own rep ring, not
  from the sampler);
- the old `body_visible` gate could be passed on shoulders alone: one observed record had
  shoulders and hips at visibility ~1.0 clustered at `(0.66, 0.44)` with knees 0.42–0.47
  and ankles 0.01–0.05, so a degenerate box still moved the ROI and `hold_last` then kept
  it for 2 s. The gate now demands both hips plus one knee, and the hold probes the
  acquisition square every 10 lost frames (see "Follow-up change" below); both were
  verified offline at commit time, and a later hardware session on the same build
  re-passed the stability gate but did not re-verify the squat path (see
  "Re-verification 2026-12-13");
- 46 of 48 gaps started in `DESCENDING` (32) or `BOTTOM` (14) — the landmark model drops
  the body at the bottom of the squat, and a rep whose bottom falls in a gap is credited
  with the shallowest knee that *was* seen.

Acquisition was also person-dependent in this room: the default 648x648 square returned
no pose for 45 s with the person standing where the wider crop had found them minutes
earlier, and the last 0.75 run returned no pose for 30 s as well — once the subject left,
neither ROI acquired anything. The 0.5625-versus-0.75 comparison is therefore confounded
and is not recorded as a framing verdict; the measured fact is the body position above.

Diagnostics run, in order: lite model (no rep in 4 min) → full model + `roi 0.75` (reps
count) → hold the last good ROI for 40 frames instead of resetting on every loss (no change
in continuity: 17 % vs 23–30 %) → pin the crop to the acquisition ROI with tracking
disabled (0 % pose in 100 s, so tracking is what makes acquisition work; the diagnostic was
removed). The default 648x648 acquisition square did **not** acquire this subject — its body
sat at `x` 0.63–0.86 of the frame, partly outside the square — while `--roi-size 0.75` did;
`roi` is the documented knob for that, and no squat threshold was touched.

### Follow-up change (after the hardware session)

`host/manager_script.py` was changed once more, verified offline only (no device run, the
person was no longer available):

- `body_visible` now requires **both hips plus one knee** instead of any one of eight
  joints, so the shoulder-only cluster recorded above can no longer move the ROI;
- loss recovery keeps the last good tracked crop and **probes the acquisition square for a
  single frame every 10 lost frames**, returning to the held crop when the probe fails, and
  hands the crop to the acquisition square after 40 lost frames.

Offline verification: the generated 126-line script compiles; a harness that executes the
generated prologue and the extracted gate expression confirms `shoulders only`, `both hips
without a knee` and `one hip plus one knee` are rejected while `both hips plus either knee`
passes; the same harness drives `lose_body()` through 40 losses and confirms the held crop
survives 1–9, the probe swaps in the square at 10 and restores the crop at 11, the crop
still holds at 39, and the square is adopted with the counter reset at 40. `ok: 29 squat
checks`, `ok: 26 pose record checks`, 3 runner tests, and the six-node graph check all pass
after the change.

### Deviations in this session

1. **Two runs were cut short by tool deadlines** (133 s and 135 s of device time). Each
   ended through `docker stop` → `stopped`, not through a crash; the runs were repeated
   without a deadline and reached 640 s and 831 s.
2. **`--roi-size 0.75` was needed for acquisition** in this room. The default square is
   correct per the documented placement, but the subject stood right of center; the wider
   crop also stretches the acquisition crop to 864x648 → 256x256 (1.33 aspect), which is
   why it is not the default.
3. **The UART capture reset the ESP32 again** (deviation 16 of the first session): the
   banner, `pose 1:` and `msgs 3` appear after a capture, so `msgs`/`reps` counters restart.
   All record-shape evidence above was read after that reset.
4. **Hold-last recovery and the `full` default were added after an explicit user decision**
   on 2026-12-13 (a two-question form: `hold_last` recovery, `full` default). The plan's
   literal behaviour was `reset_roi()` on every loss and a lite default; the measured
   result (lite: 0 reps in 4 min) is why the default changed.
5. **`oak-3d` (3d_wireframe's container) was stopped** to free the USB device and was not
   restarted; recreate it from
   [`../../3d_wireframe/README.md`](../../3d_wireframe/README.md).

### Environment state after this session

- Runner stopped (`docker stop oak-posture`), log ends `stopped`; `docker ps --filter
  name=oak` is empty.
- `/state` still answers from the ESP32 with the stale path: `msgs` 33 566,
  `last_age_ms` 2 688, `state` `NO_POSE`, `reps` 6.
- Crash dumps still 19 (`host/.cache/depthai/crashdumps/`, gitignored).
- Captured artifacts under `/tmp`: `posture-minimal.log`, `posture-full.log`,
  `posture-cont.log`, `posture-notrack.log`, `posture-final.log`, `posture-75b.log`,
  `uart-minimal.log`, `state-squat.jsonl`, `state-notrack.jsonl`,
  `state-before-teardown.json`. Delete freely.

## Deviations from the approved plan

1. **Managed components.** ESP-IDF 6.1.1 ships no `mdns` or `json`; both come
   from the component registry via `main/idf_component.yml`
   (`espressif/cjson ^1.7.19`, `espressif/mdns ^1.9.0` → 1.15.1), and `REQUIRES`
   names them `espressif__cjson` / `espressif__mdns` (the directory names).
   `managed_components/` and `dependencies.lock` are gitignored.
2. **`/state` 503 path.** `HTTPD_503_SERVICE_UNAVAILABLE` does not exist in this
   `esp_http_server`; the handler sends `httpd_resp_set_status(req, "503 Service
   Unavailable")` and a plain-text body, matching `jpeg_webserver`.
3. **URI handler init.** Positional `httpd_uri_t` initialisers
   (`{"/state", HTTP_GET, state_get, nullptr}`), as in `jpeg_webserver`; the
   C++20 designated form the plan sketched is not used in this tree.
4. **Visibility is sigmoid-transformed in the manager script, with a clamped
   exponent.** The landmark model emits a *logit* for visibility; the plan's
   snippet packed it raw. The script now packs `sigmoid(v)` with `v` clamped to
   ±60, because the Script node's `math.exp()` raises `OverflowError` on extreme
   logits and an exception there kills the whole script node (the graph then
   stops sending without any ESP32-side error). `is_visible()` in the script
   uses the same helper, and the generated code is compile-checked offline.
5. **`pos_score` plumbing.** `pd_score` was appended as the **last** keyword
   parameter of `send_result()` so the existing positional call sites keep
   working; both call sites pass `pd_score=pd_score`.
6. **`host/main.py` no longer exits.** The plan's `--sleep`/`os._exit(0)` uploader is
   gone: the runner holds the device for the whole session and closes it on Ctrl-C or
   `docker stop`, which is what makes the pipeline keep running. `supervise()` does not
   catch `KeyboardInterrupt`, so `finally: device.close()` still runs.
7. **`exec` in the docker command.** The run command is
   `bash -lc '... && exec python -u main.py --verbose'`. Without `exec`, PID 1 is bash,
   `docker stop`'s SIGTERM never reaches the runner, and the container's grace period
   ends in SIGKILL — no `stopped` line, no `device.close()`. With `exec`, 5f behaves as
   specified. `README.md` carries the same command.
8. **`main.py` prints the geometry** (`preview 1152x648 isp 3/5 pad_h 252`) before
   connecting, as the plan's expected output implied.
9. **`squat_engine` outputs the last completed rep's `faults`/`min_knee_rep` on every
   frame** (not only on the completion frame), so `/state` polled at 250 ms shows them.
10. **5a's check was recorded as failed but did not stop the run.** The plan's fallback
    said to stop hardware verification if the device still cycled after a power cycle.
    That condition held (10–15 s cycle, no host), but the same paragraph of the plan
    documents that exact cycle as the *no-host baseline*, so the host-held run (5c) was
    executed to test the real failure mode. It then showed the firmware panic, and
    hardware verification stopped there — no bootloader flash, no reflash, no
    threshold changes.
11. **`host/.cache/` is gitignored.** DepthAI writes crash dumps into the mounted
    `host/` directory (`/app/.cache/depthai/crashdumps/`), so the run left them in the
    working tree.
12. `main/CMakeLists.txt` gained `-Wno-error=deprecated-literal-operator` and
    `-Wno-error=format` for the copied `spi_api`/`nlohmann` code, same as
    `jpeg_webserver`.
13. **Camera rung tapped `preview`, not `video`.** The spec's `camera` graph linked
    `cam.video` with `setFpsLimit(5)` and produced zero frames in 300 s; rerun with
    `cam.preview` (production's output) produced 5437 frames at 297 s and survived. The
    zero-frame run is harness behavior, not device evidence.
14. **Rung 7 ran but could not infer.** `landmark-fp16` ran 300 s with zero records:
    the ImageManip logged `Processing failed, potentially unsupported config` and the
    NN skipped every input. The failure may be the variant's initialConfig frame
    type/size, so firmware FP16 support remains unproven.
15. **fps-10 and bootloader ordering.** `pose-spi --fps 10` was run after the ladder and
    crashed; the bootloader flash was approved by the user after that and did not fix it.
16. **UART capture and ESP32 resets.** Setting `dtr`/`rts` false before `open()` did not
    prevent `/state` uptime resets during/after several captures; pose counters restarted
    at 1. The wire records remained valid; the reset source is not isolated.

## Environment state at handoff

- ESP32: `posture_coach` firmware running, `http://posture.local/` (192.168.8.138)
  answers; last `/state` `msgs` 328, `errors` 0, `uptime_ms` 59189, `state` `NO_POSE`
  (the ESP32 reset during the diagnosis; the firmware is unchanged).
- RVC2: bootloader **0.0.29** (flashed 2026-12-13 with user approval); it was absent
  from `lsusb -d 03e7:` right after the post-flash panic, then re-enumerated to `f63d`
  on its own; no host holds it. 19 crash dumps in
  `posture_coach/host/.cache/depthai/crashdumps/` (gitignored, kept as evidence).
- `/dev/ttyUSB0` present (`cp210x`); `lsof /dev/ttyUSB0` empty.
- Containers: no `oak*`; `--rm` removed `oak-diag`/`oak-posture`.
- Captured artifacts under `/tmp`: `diag-*.log` (includes `diag-check.log`),
  `uart-*.log`, `flash-bootloader.log`, `bootloader-verify.log`; `/tmp/dai-venv`
  (depthai 2.30.0.0). Delete freely.

## Next steps, in order

1. **The combined graph's panic is bypassed, not fixed.** ADR 0002 removed the detector
   branch; the landmark-only graph has now run 640 s and 831 s with zero new dumps. The
   19 dumps still describe a real firmware bug in the combined graph and are worth
   reporting to Luxonis, but no production work depends on it — restoring the detector is
   a revert of ADR 0002.
2. **Pose continuity is the open squat problem.** Verified: `STANDING` with `conf`
   0.51–0.79, rep counting (6), `TORSO_LEAN` (torso 30.8–32.4°), `ASYMMETRY` (asym
   45–77°). Not verified: a clean deep rep — the stream carries a pose in only 17–30 % of
   records and the gaps sit in `DESCENDING`/`BOTTOM`, so reps are credited the shallowest
   knee that was seen and every rep was reported `SHALLOW` (recorded minima 130–150°).
   Levers, in the order they look cheapest: acquire with the documented centered square
   (the subject sat at `x` 0.63–0.86 here) before judging the model; then re-run with the
   tightened `body_visible` gate and the probe-based recovery now in `manager_script.py`,
   which are offline-verified but not yet exercised on the board; then a re-acquisition
   that does not depend on a detector (a tiny detector run only on loss); then
   model/pacing changes. Do not change squat thresholds — the thresholds are not what
   failed.
3. **Controlled link-loss test (5e)** if wanted beyond this session's 11 involuntary
   losses: with the barrel jack connected, unplug USB-C for ~4 s and replug; expect
   `link lost: ...`, `reconnecting in 3 s`, a new `Connected:` line, then growing `msgs`.
4. **Regression boundary**: the posture_coach diagnosis did not modify
   `3d_wireframe/` or `jpeg_webserver/`; `3d_wireframe/` already had uncommitted
   admin-page edits before this session. Recreate `oak-3d` from
   [`../../3d_wireframe/README.md`](../../3d_wireframe/README.md) if the user wants it
   back — only one `dai.Device` can exist, so it excludes the posture runner.

## Instrumentation that helped

- UART capture with `dtr`/`rts` false before `open()`: see
  `jpeg_webserver/README.md#before-resetting-or-flashing`; in this session `/state`
  uptime still reset around several captures (deviation 16), so reset-free capture is
  not proven. It prints `pose N: ...` every
  100th record (`lm` is `lm_score`, not visibility) and
  `Timeout: no response from remote device...` when the RVC2 is not answering.
- `curl http://posture.local/state` for `msgs`/`errors`/`last_age_ms` — the only view of
  the SPI link that survives the USB-C cable.
- `--verbose` on the runner: periodic `Memory Usage`/`Temperatures`/`Cpu Usage` lines
  plus any `[Script]`/`[fatal]`/`has crashed` messages. The `has crashed` line plus its
  crash dump is what separates a firmware panic from a link problem.
- `lsusb -d 03e7:` distinguishes `f63b` (USB boot), `f63d` (Device) and `f63c`
  (Bootloader, no app); `journalctl -k | grep 'usb 1-2'` gives the exact disconnect
  second, and `usb 1-1` covers the ESP32's `cp210x`.

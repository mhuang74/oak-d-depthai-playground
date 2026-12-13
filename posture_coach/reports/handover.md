# Posture coach — handover

Status: **runner and supervision are code complete and verified on the board; flashed
firmware serves `/state`; the pose pipeline still panics in the RVC2 firmware
(`RTEMS_FATAL_SOURCE_ASSERT` + `INVALID_HEAP_FREE` on the MSS CPU) when the full
camera + detector + landmark + Script graph runs, so squat behaviour with a person is
not verified.** The 2026-12-13 bisect ran every host-side variant and depthai
2.30/2.32/2.33/2.34; the camera, detector and landmark branches alone survive (the
FP16 variant cannot run), the combined graph crashes. Bootloader
0.0.15 was flashed to 0.0.29 with user approval and the panic persists. Hostless
operation was dropped by user decision on 2026-12-13: the coach runs with the host
connected. Written 2026-12-13 by the agents that executed the build plan and the
diagnosis; this report and `HARDWARE.md` are committed, while the rest of
`posture_coach/` remains untracked.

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
| Squat behaviour with a person | **not verified** — needs a stable pipeline, see blocker |
| Hostless proof (host exits / USB-C removed) | dropped by user decision — see "The host must hold the link" |

## Files

```
posture_coach/
  CMakeLists.txt  sdkconfig.defaults  .gitignore
  docs/adr/0001-host-connected-squat-coach.md
  main/  CMakeLists.txt Kconfig.projbuild idf_component.yml
         app_main.cpp pose_record.{h,cpp} squat_engine.{h,cpp}
         squat_state.{h,cpp} http_status.{h,cpp} wifi_link.{h,cpp}
  components/depthai-spi-api/        # verbatim copy
  host/  pipeline.py manager_script.py main.py runner.py requirements.txt
         tests/test_runner.py
         models/pose_detection_sh4.blob models/pose_landmark_full_sh4.blob
         custom_models/{DetectionBestCandidate,DivideBy255}_sh1.blob
         LICENSE.depthai_blazepose.txt
  test/  test_squat.cpp  test_pose_record.cpp
  reports/handover.md                # this file
```

Root files touched: `CONTEXT.md` (`## Squat coach`: `Runner` entry replaced the
`Hostless pipeline` entry, `Uploader` removed), `AGENTS.md` (one sentence naming
`posture_coach/` as the host-connected third project).

The `posture_coach/`-local files excluded by `.gitignore` are `build/`, `sdkconfig`,
`managed_components/`, `dependencies.lock`, and `host/.cache/` (DepthAI crash dumps
written there by the runner). This diagnosis committed only `reports/handover.md`
and `HARDWARE.md`; the rest of the project is still untracked.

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
  (`≥ 0.5` on shoulder, hip, knee, ankle) is what rejected it.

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

Counts are the last 5 s heartbeat, not end-of-run totals. Offline `--check` (exit 0,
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

1. **The RVC2 panic is still open.** The 2026-12-13 ladder exhausted host-side changes
   (sink, dangling video output, marshal packing, 10 fps) and depthai
   2.30/2.32/2.33/2.34; camera, detector and landmark branches alone each survive
   300 s, the combined graph panics. Bootloader 0.0.15 → 0.0.29 did not change it.
   Report the 19 dumps to Luxonis with the matrix above; a host-side graph change is
   not supported by the evidence. Squat verification stays blocked until a firmware
   fix exists.
2. **Squat behaviour** (needs a person, camera level at chest height, 2–3 m away, whole
   body including ankles in the square frame, one person), once the pipeline is stable:
   - stand in frame: `state` `STANDING`, `conf` > 0.5, non-zero `lms`; the UART keeps
     printing `pose N: 816 bytes magic=314D4F50 count=33 lm=0.9x`;
   - three full squats to knee ≤ 100°: `reps` 3, `faults: []`, `events` length 3;
   - one shallow rep (stop above 100°): `faults: ["SHALLOW"]`, `reps` +1;
   - one rep leaning > 30°: `["TORSO_LEAN"]`;
   - one rep with > 15° left/right knee difference: `["ASYMMETRY"]`.
   Save each `/state` snapshot. If `state` stays `NO_POSE` with a person in frame, check
   whether `lms` visibilities are non-zero: this session saw `count=33` records whose
   landmarks were all zero, so `lms` visibilities are the field to read first — `0.00`
   with a person in frame would mean the landmark branch is packing unusable points,
   not that the person is too far.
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

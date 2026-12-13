# RVC2 panic diagnosis

Slug: `rvc2-panic-diagnosis`

Superseded for the production graph by
[ADR 0002](../docs/adr/0002-landmark-only-fixed-roi.md); kept as the 2026-12-13 diagnosis
record.

## Context

The host-connected posture coach works end to end except that the RVC2 panics 20–35 s into
every pose-pipeline run. All ten dumps in `posture_coach/host/.cache/depthai/crashdumps/`
(depthai 2.30.0.0, firmware commit `a62b2ccb`) carry the identical pair: CPU 0
`RTEMS_FATAL_SOURCE_ASSERT` (`Fatal error on MSS CPU: trap: 00, address: 00000000`) and CPU 1
`RTEMS_FATAL_SOURCE_INVALID_HEAP_FREE` on device thread `PlgPpEnc`. The last temperature line
before each loss was 50.7–58.0 °C average (MSS peak 57.4 °C) and no temperature or
current-limit warning appeared in any run, so thermal shutdown is not the explanation; `INVALID_HEAP_FREE`
is firmware heap corruption caught at a free, which no host-side error handling can suppress.
Goal: find which part of *our* graph (or which firmware/bootloader version) triggers it, land
the minimal production change that survives a 15-minute run, and restore squat verification.

Facts established in this session, all from files/commands:

- `host/pipeline.py:107-167` builds 9 nodes: ColorCamera → 2 ImageManip (one per NN branch),
  4 NeuralNetwork, Script, SPIOut. It calls `cam.setVideoSize(img_w, img_h)` at
  `host/pipeline.py:119` but never links `cam.video` — the output is configured and dangling.
  Upstream `BlazeposeDepthaiEdge.create_pipeline()` links `cam.video` to an `XLinkOut`
  whenever it is not laconic, so this dangling output is our deviation.
- The other deviations from the upstream graph: sink is `SPIOut` (upstream `XLinkOut`), and
  `send_result` (`host/manager_script.py:77-101`) builds the record by `payload +=
  struct.pack(LM_FMT, ...)` 33 times per frame instead of upstream's single
  `marshal.dumps(...)`.
- The dump's device threads are the plugins this graph instantiates (PlgCPython, PlgColorIsp,
  PlgSrcMipi, PlgIspCtrl, PlgImageManip, four PlgNeuralNetwork) plus a `PlgPpEnc` thread; the
  crash is recorded on CPU 1 in `PlgPpEnc` (`READY`), while CPU 0's assert comes from an
  unnamed thread. No VideoEncoder node exists in the graph. What `PlgPpEnc` is remains
  unverified; that is why the ladder bisects by graph rather than by thread.
- `dai.__bootloader_version__` on the installed 2.30.0.0 is 0.0.28; the wheel bundles the
  firmware for OpenVINO 2020.3…2022.1. The board's flashed bootloader is 0.0.15 (boot
  warning). All four blobs report `OpenVINO 2022.1` and are byte-identical to the upstream
  `geaxgx/depthai_blazepose` files; `areVersionsBlobCompatible(2021_4, 2022_1)` is True and
  upstream pins 2021_4 too, so the OpenVINO pin is not a suspect.
- `lsusb -t` shows the RVC2 on root-hub port 2 (`usb 1-2`, 480M) and the CP2102N on port 1;
  there is no external hub, so the handover's "different port/hub" lever is already
  satisfied and drops out.
- Variant graphs for every rung below were constructed offline against 2.30.0.0 in this
  session and all build (node/connection counts and required OV version recorded in the
  Approach).
- Current environment: no `oak*` container; RVC2 enumerating `03e7:f63c` with no host; ESP32
  up (`http://posture.local/state` answers, `msgs 2003`, `errors 47`, `NO_POSE`); `/dev/ttyUSB0`
  present.

## Approach

Run one throwaway diagnostic harness, then apply exactly one production change selected by
the first rung that survives 300 s with zero new dumps. Every run is a single `dai.Device`
(the runner must not be up), and each run's evidence is: full stdout log, dump count delta,
`lsusb -d 03e7:` before/after, and (for SPI runs) the ESP32 UART capture.

### Step 1 — `host/diag.py` (new, throwaway)

Imports `pipeline as P` and builds each variant itself, so production code is untouched until
a winner is known. No use of `runner.supervise`: it reopens forever and cannot cap a run or
drain host queues; the ~20-line loop below replaces it.

CLI: `python diag.py --graph {pose-spi,pose-xlink,pose-spi-novideo,pose-marshal-xlink,camera,detect,landmark-divide,landmark-fp16} --seconds N [--fps F] [--verbose] [--check] [--dump-lm]`

`--dump-lm` (only with `landmark-fp16`) adds one `XLinkOut` named `lm` fed by the landmark
NN output and, each time the queue yields, prints
`lm_xyvis {identity[0:6]}` from `msg.getLayerFp16("Identity")` — 20 prints then stop printing
(keep running). Node count for that variant becomes 5, not 4.

Shared camera helper (must match `P.build_pipeline()` exactly):

```python
def camera(p, fps):
    scale_nd, w, h, _ = P.frame_geometry()
    c = p.create(dai.node.ColorCamera)
    c.setBoardSocket(dai.CameraBoardSocket.CAM_A)
    c.setResolution(dai.ColorCameraProperties.SensorResolution.THE_1080_P)
    c.setInterleaved(False)
    c.setIspScale(scale_nd[0], scale_nd[1]); c.setFps(fps)
    c.setVideoSize(w, h)          # omitted when --graph pose-spi-novideo
    c.setPreviewSize(w, h)
    return c
```

Variants:

| `--graph` | Nodes | Sink | Purpose |
| --- | --- | --- | --- |
| `pose-spi` | current production graph, verbatim | SPIOut `pose` | baseline shape (self-check, below) |
| `pose-xlink` | same graph | XLinkOut `pose` | isolates SPIOut/ESP32 from the graph |
| `pose-spi-novideo` | same graph minus `setVideoSize` | SPIOut `pose` | isolates the dangling `cam.video` output |
| `pose-marshal-xlink` | same graph, `send_result` marshals a list (upstream data path) | XLinkOut `pose` | isolates per-frame `struct.pack` churn |
| `camera` | ColorCamera only | XLinkOut `video` (`setFpsLimit(5)`) | hardware/firmware floor |
| `detect` | camera → ImageManip(224, resizeThumbnail) → pd NN → post NN | XLinkOut `pose` | detector branch alone |
| `landmark-divide` | camera → ImageManip(256) → DivideBy255 NN → lm NN | XLinkOut `pose` | landmark branch alone (current) |
| `landmark-fp16` | camera → ImageManip(256, `setFrameType(RGBF16F16F16p)`, `setMaxOutputFrameSize(256*256*3*2)`) → lm NN | XLinkOut `pose` | landmark branch without the extra NN |

Offline-verified sizes for these variants on 2.30.0.0: `pose-*` 9 nodes / 11 connections,
`camera` 2/1, `detect` 5/4, `landmark-divide` 5/4, `landmark-fp16` 4/3. Reuse
`P.build_manager_script(...)`, `P.POSE_DETECTION_MODEL`, `P.LANDMARK_MODEL_FULL`,
`P.DETECTION_POSTPROCESSING_MODEL`, `P.DIVIDE_BY_255_MODEL`.

For `pose-marshal-xlink`, take the `P.build_manager_script(...)` output (already substituted)
and swap the record body for one upstream-style send: build `values` as a flat list of
33×6 floats (`[x0, y0, v0, wx0, wy0, wz0, x1, ...]`), call
`marshal.dumps([type, lm_score, pd_score, *values])`, and send it through the same
`buffer_mgr`. Implement it as a module-level `str.replace` of the exact post-substitution
source block that starts at the line `    if lms and lm_score > 0.7:` and ends at
`    seq += 1`; assert the replaced text differs from the input and that
`compile(code, "<mgr>", "exec")` succeeds before the run. Also prefix the script with
`import marshal` (the template imports `struct` only). This variant is a diagnostic only and
is never ported.

`--check` (no device): build every graph, print `<graph> nodes=<n> conns=<c>`, and assert the
`pose-spi` graph is shape-identical to `P.build_pipeline()` — same sorted multiset of
`type(node).__name__` over `getAllNodes()` and the same `len(getConnections())`. Exit 2 on any
mismatch or build error. Host `python3` has no `depthai`, so run it with the offline venv
(`/usr/bin/python3 -m venv /tmp/dai-venv && /tmp/dai-venv/bin/pip install -q depthai==2.30.0`
if it is gone; the installed one already exists in this session).

Run loop (device path):

```python
SPI_GRAPHS = {"pose-spi", "pose-spi-novideo"}
dump_dir = Path.cwd()/".cache/depthai/crashdumps"
if not dump_dir.parent.exists(): dump_dir = Path.home()/".cache/depthai/crashdumps"
before = set(os.listdir(dump_dir)) if dump_dir.exists() else set()
graph = build(args.graph, args.fps)
drain_names = [] if args.graph in SPI_GRAPHS else ["video"] if args.graph == "camera" else ["pose"]
device = dai.Device(graph)
if args.verbose: device.setLogLevel(dai.LogLevel.DEBUG); device.setLogOutputLevel(dai.LogLevel.DEBUG)
print(f"Connected: {device.getDeviceName()} | USB {device.getUsbSpeed()} | {device.getMxId()}")
queues = [device.getOutputQueue(n, 1, False) for n in drain_names]
records, start, next_beat = 0, time.monotonic(), 0.0
crashed = False
while time.monotonic() - start < args.seconds:
    for q in queues:
        while q.has():
            q.get(); records += 1
    if device.isClosed():
        crashed = True; break
    now = time.monotonic() - start
    if now >= next_beat:
        print(f"alive {now:.0f} s records {records}", flush=True); next_beat = now + 5
    time.sleep(0.05)
if crashed: print("device closed early")
device.close()
new = sorted(set(os.listdir(dump_dir)) - before) if dump_dir.exists() else []
print(f"dumps new={len(new)} {new}")
sys.exit(1 if crashed or new else 0)
```

Only the two SPIOut graphs take no queue; every XLinkOut rung is drained by name. The ESP32
sees no data on any XLinkOut rung, so UART silence there is expected, not a failure signal.

### Step 2 — run the ladder, in this order

Run each command from `posture_coach/`; ~40 s container startup plus `--seconds`. Use
`--seconds 300` for every rung. Prefix each run with
`docker ps --filter name=oak --format '{{.Names}}'` (must be empty) and
`lsusb -d 03e7:` (expect `f63d` or `f63c`; `f63b`/absent means the board needs a whole-board
power cycle, not an ESP32-only reset).

```sh
docker run --rm --name oak-diag --privileged -v /dev/bus/usb:/dev/bus/usb \
  -v "$PWD/host":/app -w /app python:3.12-slim bash -lc \
  'apt-get update -qq && apt-get install -y -qq --no-install-recommends libusb-1.0-0 >/dev/null \
   && pip install --no-cache-dir -q -r requirements.txt \
   && exec python -u diag.py --graph pose-spi --seconds 300 --verbose' \
  2>&1 | tee /tmp/diag-pose-spi.log
```

0. `pose-spi` — reproduce the panic on the current graph. If it does **not** crash, rerun
   `--seconds 900`; if that also survives, the blocker no longer reproduces: record it, skip
   to `posture_coach/README.md`'s squat verification, and do not change the graph.
1. `pose-xlink`
2. `pose-spi-novideo`
3. `pose-marshal-xlink`
4. `camera`
5. `detect`
6. `landmark-divide`
7. `landmark-fp16`

Rung 1–3 are single-axis deltas from the crashing graph, so they come first; 4–7 are the
bisect used only when all of 1–3 crash. "Survived" = `--seconds` elapsed, no
`device closed early`, `dumps new=0`, and no `link lost`/`has crashed` in the log.

### Step 3 — pick the change (no judgment left to the implementer)

Rungs run strictly in ladder order and **the first rung that survives decides**; later rungs
are not run once one survives. If rung 0 survives, nothing changes. Within a row, "run X" is
a follow-up check, and the row's production change is applied only if that check passes.

| Observation | Production change |
| --- | --- |
| rung 0 (`pose-spi`) survived 900 s | The graph is not the trigger any more. Change nothing; go to the squat verification in `posture_coach/README.md` and record the surviving log. |
| rung 1 (`pose-xlink`) survived | SPIOut/ESP32 is implicated. Run `pose-spi --fps 10 --seconds 300`; if stable, set `INTERNAL_FPS = 10` in `host/pipeline.py:23`, then run the 900 s confirmation. If `pose-spi` still crashes at 10 fps, do not go lower (README's lite-blob note is about inference load, not this test): go to Step 4. |
| rung 2 (`pose-spi-novideo`) survived | Delete `cam.setVideoSize(img_w, img_h)` at `host/pipeline.py:119`; keep `setPreviewSize`. Then run the 900 s confirmation. |
| rung 3 (`pose-marshal-xlink`) survived | Script allocation churn. Replace the `for i in range(33): ... payload +=` loop in `send_result` (`host/manager_script.py:86-92`) with one pack: `payload = struct.pack(HEADER_FMT + '6f' * 33, MAGIC, 1, 33, seq, float(lm_score), float(pd_score), int(type), *flat)`, where `flat` is a list comprehension over `range(33)` yielding `(x, y, visibility, world_x, world_y, world_z)` in exactly today's order (`rr2img(...)`, `sigmoid(...)`), and `HEADER_FMT` stays `'<IHHiffI'` (note: concatenate the *body* format `'6f' * 33`, not `LM_FMT` — `'<IHHiffI' + '<6f' * 33` raises `struct.error`). The else-branch header stays as is. Add `host/tests/test_manager_script.py` asserting `struct.calcsize('<IHHiffI' + '6f' * 33) == 816` and that the generated script from `P.build_manager_script(...)` no longer contains `payload +=`. Then run the 900 s confirmation. |
| rung 4 (`camera`) survived but 1–3 crashed | Hardware/firmware floor is fine; continue the ladder with rungs 5–7 to locate the branch, then apply that row's change. |
| rung 4 (`camera`) crashed | Host-side graph changes cannot fix it: go to Step 4 immediately. |
| rung 6 (`landmark-divide`) crashed, rung 7 (`landmark-fp16`) survived | Replace the DivideBy255 NN with the ImageManip FP16 path: in `host/pipeline.py:144-159` set `pre_lm_manip.initialConfig.setFrameType(dai.RawImgFrame.Type.RGBF16F16F16p)`, `pre_lm_manip.setMaxOutputFrameSize(256*256*3*2)`, link `pre_lm_manip.out` straight to `lm_nn.input`, delete `divide_nn` and the `DIVIDE_BY_255_MODEL` constant use. Gate first: rerun `landmark-fp16 --dump-lm --seconds 60`; the printed landmark x/y must land in 0..1 and visibility values in about −10..10. If x/y come out near 0..256 (input was not divided by 255), the F16 path is unusable — do not port it, go to Step 4. If normalized, run the 900 s confirmation. |
| rung 5 (`detect`) crashed | Detector branch implicated. Run `pose-spi --fps 10 --seconds 300`; stable → set `INTERNAL_FPS = 10`, then run the 900 s confirmation; still crashing → Step 4. |
| rungs 6 and 7 both crashed | Landmark branch implicated independently of the DivideBy255 node. Copy `pose_landmark_lite_sh4.blob` from `https://raw.githubusercontent.com/geaxgx/depthai_blazepose/master/models/pose_landmark_lite_sh4.blob` into `host/models/`, point `LANDMARK_MODEL_FULL` at it, run the 900 s confirmation. |
| rung 7 crashed but 1–3 crashed too | Nothing host-side; Step 4. |

Every surviving candidate is confirmed on the real consumer before being called done. The
confirmation run is the production runner, not `diag.py`, so it exercises `main.py`'s
supervision path and the ESP32 consumer together:

```sh
cd posture_coach && docker run --rm --name oak-posture --privileged \
  -v /dev/bus/usb:/dev/bus/usb -v "$PWD/host":/app -w /app python:3.12-slim \
  bash -lc 'apt-get update -qq && apt-get install -y -qq --no-install-recommends libusb-1.0-0 \
            >/dev/null && pip install --no-cache-dir -q -r requirements.txt \
            && exec python -u main.py --verbose' 2>&1 | tee /tmp/confirm.log &
```

Let it run 900 s (`sleep 900` or watch `/tmp/confirm.log`), capture UART during it, sample
`/state` five times 5 s apart, then `docker stop oak-posture`. Pass requires (a) zero new
dumps and no `link lost`/`has crashed` in `/tmp/confirm.log`, (b) UART
`pose N: 816 bytes magic=314D4F50 ...` with increasing `N`, (c) `/state` `msgs` strictly
increasing across the five samples with `last_age_ms < 200`.

```sh
for i in 1 2 3 4 5; do curl -sS http://posture.local/state | jq -c '{msgs,last_age_ms,state,reps}'; sleep 5; done
```

UART capture (never resets the ESP32; `dtr`/`rts` set before `open()`), in a second
terminal while the SPIOut rung runs:

```sh
cd posture_coach && timeout 20 python3 - 15 /tmp/uart-RUNG.log <<'PY'
import sys, time, serial
s = serial.Serial(); s.port = "/dev/ttyUSB0"; s.baudrate = 115200
s.dtr = False; s.rts = False; s.timeout = 0.2; s.open()
seconds, path = float(sys.argv[1]), sys.argv[2]
end = time.time() + seconds
with open(path, "wb") as out:
    while time.time() < end:
        d = s.read(4096)
        if d: out.write(d); out.flush()
s.close()
PY
```

`pyserial` 3.5 is already importable from `/usr/bin/python3` (`python3 -c "import serial"`) — no
install step is needed.

Contingency: depthai 2.30 can hang in `device.close()` after a firmware crash. If the diag
container is still up ~30 s after `device closed early` (or after `dumps new=…` has printed
and the process has not exited), run `docker stop -t 20 oak-diag`, then
`docker rm -f oak-diag` if it remains — a throwaway diag container is not the production
runner, and leaving the RVC2 to its watchdog is acceptable here. Record one such hang per
rung in the log; it is evidence, not a failure of the rung.

### Step 4 — firmware/bootloader escalation (only if no host-side variant survives)

1. Re-run the smallest crashing graph with `depthai==2.32.0.0`: the Step 2 docker command with
   `pip install --no-cache-dir -q depthai==2.32.0.0` replacing `-r requirements.txt`, and
   `--graph camera` if rung 4 crashed, otherwise `--graph pose-spi`; 300 s, same log path.
   2.32 adds `Device.getState()` and richer dump context; every graph here builds unchanged
   offline against 2.32.
2. If still crashing, repeat with `depthai==2.33.0.0` (bootloader 0.0.29 embedded), then
   `depthai==2.34.0.0`.
3. If a version survives: pin it in `host/requirements.txt`, update the `DepthAI 2.30.0`
   sentence in `posture_coach/README.md:133-134` (native fallback note; the
   `jpeg_webserver/README.md` pins are a different project — do not touch), then run the
   Step 3 confirmation run (production runner, 900 s), then stop.
4. If no version survives: stop and report, unless the user explicitly approves flashing the
   RVC2 bootloader (see Assumptions). The flash command, verbatim, run only after that
   approval, with no `oak*` container up:

```sh
docker run --rm --privileged -v /dev/bus/usb:/dev/bus/usb python:3.12-slim bash -lc \
 'apt-get update -qq && apt-get install -y -qq --no-install-recommends libusb-1.0-0 >/dev/null \
  && pip install -q depthai==2.34.0.0 && exec python -u - <<PY
import depthai as dai
infos = dai.Device.getAllAvailableDevices()
print("devices", [(i.getMxId(), str(i.state)) for i in infos])
bl = dai.DeviceBootloader(infos[0], allowFlashingBootloader=True)
print("flashed", bl.getFlashedVersion(), "allowed", bl.isAllowedFlashingBootloader(),
      "embedded", dai.__bootloader_version__)
ok, msg = bl.flashBootloader(dai.DeviceBootloader.Memory.FLASH,
                             dai.DeviceBootloader.Type.USB,
                             lambda p: print(f"{p:.0%}", end="\r", flush=True))
print("\\nflash ok:", ok, msg)
PY'
```

   Record the printed `flashed`/`ok` lines in the handover and add the new version to
   `HARDWARE.md` under `## RVC2 bootloader`. Then rerun `pose-spi` 900 s.

### Step 5 — cleanup and record

Delete `host/diag.py` and any `--graph`-only test scaffolding; keep
`host/.cache/depthai/crashdumps/` (gitignored evidence) and `/tmp/diag-*.log`. Replace the
blocker section of `posture_coach/reports/handover.md` with the observed outcome and the
surviving graph's evidence. If the graph changed materially (video output, fps, an NN
removed, depthai pin), update the matching run/flow text in `posture_coach/README.md` in the
same edit as the code change.

## Critical files & anchors

- `posture_coach/host/pipeline.py:107-167` — `build_pipeline()`; camera at 113-120
  (`setVideoSize` is 119), lm branch 144-159, SPIOut sink 161-167.
- `posture_coach/host/manager_script.py:77-101` — `send_result`; the 33× `payload +=`
  loop is 86-92.
- `posture_coach/host/main.py:32-38` — `open_device()`; the only production `dai.Device`
  caller.
- `posture_coach/README.md:90-130` (run command), `:193-205` (crash interpretation).
  `host/requirements.txt` pins `depthai==2.30.0`.
- `posture_coach/host/tests/test_runner.py` — style for a host-only unittest (no device).

## Verification

1. `cd posture_coach/host && /tmp/dai-venv/bin/python diag.py --check` → every graph builds;
   `pose-spi` shape equals `build_pipeline()`. (Offline; no device.)
2. Offline wire check for the marshalling variant and for the Step-3 packing change, if
   applied: `cd posture_coach/host && python3 -c "import struct; print(struct.calcsize('<IHHiffI'), struct.calcsize('<IHHiffI' + '6f' * 33))"`
   → `24 816`.
3. Each rung: `dumps new=0`, no `device closed early`, no `link lost`/`has crashed` in
   `/tmp/diag-<graph>.log`, for the stated 300 s.
4. Surviving change: the Step 3 confirmation run (production `main.py`, 900 s, ESP32
   attached) → zero dumps, no `link lost`; UART prints `pose N: 816 bytes
   magic=314D4F50 ...` with `N` increasing; the five `/state` samples show strictly
   increasing `msgs` and `last_age_ms < 200`.
5. Existing tests unaffected: the three commands in `README.md` `## Tests` still pass
   (`ok: 29 squat checks`, `ok: 26 pose record checks`, 3 runner tests OK).
6. If the bootloader was flashed: `getFlashedVersion()` reports the new version and a fresh
   `lsusb -d 03e7:` reaches `f63d` with `Connected:` in the runner log.

## Assumptions & contingencies

- **Bootloader flash is user-gated.** `HARDWARE.md` requires explicit approval; USB devices
  have no user bootloader, so this writes the factory bootloader and an interrupted write can
  brick the board. Ask once at Step 4.4; if declined, stop after recording which host-side
  variants failed.
- **Physical power/USB is fixed.** The RVC2 is direct on the host root hub and the barrel jack
  was connected in the crashing session, so no cable/port change is attempted. If
  `lsusb -d 03e7:` stops enumerating between runs, power-cycle the whole board (never reset
  the ESP32 alone: GPIO 12 is MTDI).
- **No squat verification in this plan** — it needs a person in frame; once a graph survives
  900 s, hand back with the surviving graph and the UART `/state` evidence.
- **If `pose-marshal-xlink` cannot be made to run** (script patching fails `compile`), skip
  that rung and continue with `camera`/`detect`/`landmark-*`; the packing question then
  remains untested and is reported as such.

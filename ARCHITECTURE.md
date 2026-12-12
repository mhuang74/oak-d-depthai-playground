# Architecture: DepthAI on the OAK-D-IoT-40

How the DepthAI stack splits between the RVC2 on the OAK-D-IoT-40 and the host
Ubuntu box, and where a real-time posture-coaching Pipeline puts each stage.

Paths below are relative to this repository root. `jpeg_webserver/` pins
`depthai==2.30.0` in `jpeg_webserver/host/requirements.txt`; every
version-sensitive claim is marked, because v2 and v3 differ on keypoints (see
[Version constraint](#version-constraint-this-repo-pins-depthai-2300)).

**Status as of `depthai==2.30.0`, RVC2-only.** The version-specific facts
below are derived from `depthai-core` tag `v2.30.0` and the v2 documentation
set; re-check them against the tag actually pinned in
`jpeg_webserver/host/requirements.txt` before acting on them.

## What actually runs where

| Thing | Location | Notes |
| --- | --- | --- |
| `dai.Pipeline`, `dai.Device`, messages, XLink transport, host queues | Host process | The library is host code. Queues live in host RAM. |
| Device firmware | Uploaded per `dai.Device(pipeline)` | Closed image, bundled with the wheel. |
| The pipeline graph | Serialized to **JSON**, uploaded | Not compiled. Nodes, links and properties. |
| NN models | `.blob` assets uploaded with the graph | Compiled: ONNX → OpenVINO IR → `compile_tool -d MYRIAD`, FP16, N SHAVEs. |
| ISP, 3A, stereo matching, video encode | RVC2 fixed-function blocks | No host code possible. |
| Your own logic on the RVC2 | Script node (Python 3.9, LEON core) or a custom blob/OpenCL kernel | Script node is for flow control, "not for heavy computing". |

The accurate mental model is **firmware + JSON Pipeline + blobs** — not a
compiled program for the RVC2. Resource checks (SHAVEs, CMX slices) happen on
the device at instantiation time and surface as warnings in the host log.

In v2, custom code inside the Pipeline graph can only be a device-side Script
node; there is no host-node concept inside the graph. Host nodes (and
`pipeline.start()`) arrive in v3.

## Deployment mode: peripheral only

For this board the only supported mode is peripheral — a host uploads the
pipeline each session.

- RVC2 standalone mode (`.dap` flashed application) is deprecated, and the OAK
  IoT series is explicitly listed as a deprecated standalone target.
- DepthAI v3 removed `DeviceBootloader.flash`,
  `createDepthaiApplicationPackage` and `saveDepthaiApplicationPackage`;
  `oakctl rvc2 application` only removes old apps.
- OAK-D-IoT-40 itself is community-supported only, "provided as-is".

Consequence for a running session: the RVC2 keeps executing the uploaded
Pipeline (it survives host exit exactly as the stale-pipeline case in
`jpeg_webserver/README.md` describes), but the host's `XLinkOut` output queues
are gone with the process. Nothing consumes the keypoints, so the coaching
loop stops even though the RVC2 is still doing work. Only a new host upload
restores it.

## Recommended architecture for posture coaching

The expensive data is pixels; the useful data is a few hundred numbers per
frame. Keep every pixel and every tensor on the RVC2, ship keypoints, score on
the host.

```mermaid
flowchart LR
  subgraph RVC2["RVC2 — 4 TOPS, 1.4 TOPS AI, 4.0 cm baseline"]
    c["ColorCamera 1080P"] --> nn["pose NN<br/>224-512 px input"]
    m["Mono L/R 400P"] --> st["StereoDepth<br/>aligned to RGB"]
    nn --> post["decode + next-frame ROI<br/>(Script node on v2.30)"]
    st --> ref["SpatialLocationCalculator<br/>ROIs from keypoints, mm"]
  end
  post -- "keypoints + hip-centred landmarks<br/>~2.9 kB/frame Buffer" --> h
  ref -. "mid-hips XYZ" .-> h
  subgraph HOST["Ubuntu host"]
    h["smooth → joint angles →<br/>compare to reference → advice"]
    h --> ui["UI / logs"]
  end
  nn -. "optional preview 1-2 fps" .-> ui
```

| Stage | Where | Why |
| --- | --- | --- |
| ISP, exposure/3A, MJPEG encode | RVC2 hardware | Fixed-function; not implementable on the host. |
| Pose inference | RVC2 NCE + SHAVEs | 30+ inf/s on RVC2; a per-frame USB round trip buys nothing. |
| Stereo depth, depth→RGB alignment | RVC2 stereo block | Hardware matcher; shipping depth frames is expensive. |
| Keypoint decode, next-frame ROI crop | RVC2 (Script node in v2.30) | The 2-stage pose loop is control flow that depends on the previous landmarks. |
| Metric 3D of keypoints or of a reference point (mid-hips / mid-shoulders) | RVC2 `SpatialLocationCalculator` | Needs aligned depth next to it; v2.30 takes ROIs, so keypoints become ROIs first. |
| Per-keypoint 3D | RVC2, but you build the ROIs | v2.30 has no keypoint input; see below. |
| Normalization (hip origin, torso scale), joint angles, deviation vs reference, DTW, advice | Host | Arbitrary numpy; iterative and debuggable. |
| Overlay, UI, history | Host | GUI work. |
| ESP32 | Not in the coaching loop | See [ESP32 role](#esp32-role). |

Latency budget: the pose network dominates. With a 10–30 fps device-side
inference, host-side angle math is a few milliseconds, so end-to-end stays
inside the ~200–300 ms window where spoken/visual posture feedback still reads
as immediate.

## Version constraint: this repo pins depthai 2.30.0

Checked against `depthai-core` tag `v2.30.0`: there is **no keypoint type
anywhere** in that tree (`grep -ci keypoint` over the tag's file list returns
0), `DetectionParser` has no keypoint decoding, `ImgDetection` carries only
label/confidence/box, and `SpatialLocationCalculator` exposes only
`inputConfig`/`inputDepth`/`out`/`passthroughDepth`. The `dai.Keypoint`,
`SpatialImgDetections`-with-keypoints and
`SpatialLocationCalculator.inputDetections` workflow in the current docs is
v3-only.

| Capability | depthai 2.30.0 | depthai v3 |
| --- | --- | --- |
| Pose output | Raw NN tensors; you decode. | `DetectionParser` decodes keypoints (`setNumKeypoints`, `setKeypointEdges`). |
| Decode location | Device (Script node, BlazePose edge mode) or host | Device |
| Per-keypoint millimetres | Supported only via ROIs you synthesize yourself: `setROIs`/`addROI` take many ROIs per config, each result carries its `config` ROI, but there is no keypoint input | `SpatialLocationCalculator` keypoint mode: feed detections, get a circle of radius ~10 px and median per keypoint |
| Device→host payload | Marshal'd floats in a `Buffer`, 2863–2910 B | Keypoints inside detection messages |
| Host nodes, `pipeline.start()` | Absent | Present |
| Script node interpreter | Python 3.9 | Python 3.9 |

The Script node language is **not** a v2/v3 difference: `depthai-core` at
v2.30.0 embeds `import time` in `examples/Script/script_camera_control.cpp`,
and the on-device-programming doc says "Scripting – Using Python 3.9" for
both.

Reference implementation of the correct v2.30 split:
`geaxgx/depthai_blazepose` (requires depthai ≥ 2.10). Its edge mode puts two
NNs, `ImageManip`, and a Python manager Script node on the device — the script
decodes landmarks, computes the next frame's rotated ROI, and optionally
requests a depth measurement of mid-hips or mid-shoulders — and sends the host
~3 kB per frame. The host does smoothing (`LandmarksSmoothingFilter`),
rendering, and all coaching logic. Its README states the split directly: edge
mode is "much faster", with "the data exchanged between the host and the
device ... minimal: the landmarks of detected body (~3kB/frame)".

## Concrete v2.30.0 pipeline for this repo

Shape to copy, with `depthai==2.30.0`:

1. `ColorCamera` — 1080P sensor, `ispScale` or `videoSize` down to ~640 px,
   15–30 fps.
2. Pose detection NN (224×224 or 256×256 blob) behind an `ImageManip`
   letterbox.
3. Manager `Script` node:
   - decodes detection scores/regressors, picks the best body;
   - derives the landmark ROI from the previous frame's keypoints (or forces
     detection when the score drops);
   - emits `ImageManipConfig` for the landmark crop and, optionally,
     `SpatialLocationCalculatorConfig` for the reference ROI;
   - packs `{rect, rotation, lms, lms_world, lm_score, xyz}` into a `Buffer`
     (`marshal.dumps`), ~2.9 kB.
4. Landmark NN (256×256) behind a second `ImageManip`.
5. Optional mono pair + `StereoDepth` (`setDepthAlign(CameraBoardSocket.RGB)`,
   left-right check on) → `SpatialLocationCalculator` → Script node.
6. `XLinkOut("manager_out")` for the Buffer; optional `XLinkOut` for a
   preview.

Host loop: `q_manager_out.get().getData()` → `marshal.loads` → smooth → angles
→ advice. No image traffic unless a human is watching.

## Model choice, measured on RVC2

| Model | Input | RVC2 throughput | Fit |
| --- | --- | --- | --- |
| YOLOv8n-pose | 512×288 | 33.2 inf/s FP16 | 17 COCO keypoints, single stage, one blob. Luxonis' own RVC2 example pins 10 fps. |
| Lite-HRNet (2-stage, YOLOv6n + HRNet) | 192×256 | example default on RVC2: `fps_limit=5` | 17 keypoints, better per-joint accuracy. |
| BlazePose full / lite / heavy | 224 detector + 256 landmark | 20 / 26 / 8 fps (edge mode) | 33 landmarks plus **hip-centred world landmarks in metres**. |

For yoga or martial-arts correction, BlazePose's `world_landmarks` are the
better contract: metres with the origin between the hips, so a reference pose
compares without inventing a normalization. With a COCO-17 model you build
that normalization yourself from shoulder/hip distances — defensible, but it
is your model of the body rather than the network's.

On 2.30.0 there is no keypoint-driven depth. The documented v3 recipe — feed
`ImgDetections` to `SpatialLocationCalculator`, which reads a circle around each
keypoint and returns median depth — does not exist; `SpatialLocationCalculator`
takes a `SpatialLocationCalculatorConfig` of axis-aligned ROIs, so you convert
keypoints to ROIs yourself (device or host), in whatever subset you trust. Each
`SpatialLocations` result carries its own `config`, so match results to
keypoints by that ROI rather than by index. Hidden or occluded keypoints simply
get no valid depth; combine a measured reference ROI (mid-hips) with inferred 3D
landmarks as `depthai_blazepose` does.

## ESP32 role

The ESP32 is not in the coaching loop:

- ~100 kB free heap after WiFi + HTTP, and two 48 KiB frame slots (see
  `jpeg_webserver/README.md` logs) rule out any inference or 3D work.
- Its SPI link carries MJPEG frames at 115200-baud-debug cost; it is a display
  and telemetry bridge, not a compute node.
- Frames larger than 48 KiB are dropped whole, so any preview JPEG produced
  for this board must be sized accordingly.

If a local cue is wanted later (buzzer, LED, small LCD), have the host POST a
compact state to a new firmware endpoint. Keep images off that path.

## Operational constraints

- **Depth geometry**: 4.0 cm baseline. Ideal 40 cm – 4 m; MinZ ~20 cm
  (extended 400P/800P) or ~37 cm (800P); MaxZ ~6 m at 10 % variance. A mat 2–3
  m away is in the sweet spot; a 1 m stance is not.
- **Do not reset or flash while a pipeline streams**: GPIO 12 is SPI MISO
  *and* the MTDI strapping pin. A continuously running posture pipeline keeps
  the RVC2 driving MISO, so plan flashing windows with the RVC2 idle.
- **Stale pipelines**: the RVC2 keeps running the last uploaded Pipeline until
  power loss. Frames on UART are not proof the current host script works.
- **Device support**: the OAK-D-IoT-40 is community-supported only; ESP32-side
  firmware is ours, the RVC2 side is fixed upstream.
- **v3 on this board** `[INFERENCE]`: `SPIOut` and `Script` still exist in v3
  (`include/depthai/pipeline/node/{SPIOut,Script}.hpp` on `main`) and v3
  targets RVC2, so the SPI demo should survive a migration. Bootloader 0.0.15
  versus the bundled 0.0.29 is untested here; verify on hardware before
  relying on v3.

## Recommendation

- **Stay on 2.30.0**: copy the `depthai_blazepose` edge-mode shape — two NNs,
  `ImageManip`, a manager Script node, and a `SpatialLocationCalculator` fed
  with keypoint-derived ROIs — and put smoothing, angle extraction, reference
  alignment and advice text on the host.
- **Move to v3**: `Camera` → `DetectionNetwork`(yolov8n-pose 512×288) →
  `SpatialLocationCalculator`(keypoints) on RVC2; keypoints arrive parsed, and
  the host keeps only the coaching logic.

Either way the RVC2 owns every pixel and every tensor; the host owns the
domain model of a correct pose.

## Sources

- [RVC2](https://docs.luxonis.com/hardware/platform/rvc/rvc2.md) — 4 TOPS / 1.4 TOPS AI, SHAVEs, CMX, power
- [Device](https://docs.luxonis.com/software/depthai-components/device.md) — firmware + pipeline upload, host queues, clock sync
- [Pipeline](https://docs.luxonis.com/software/depthai-components/pipeline.md) — graph serialized to JSON
- [Script](https://docs.luxonis.com/software/depthai-components/nodes/script.md) — Python 3.9, "not for heavy computing"
- [On-device programming](https://docs.luxonis.com/software/depthai/on-device-programming.md) — scripting, blobs, OpenCL kernels
- [Conversion](https://docs.luxonis.com/software/ai-inference/conversion.md) — ONNX → IR → `.blob`
- [Keypoints (v3)](https://docs.luxonis.com/software-v3/depthai/depthai-components/messages/keypoints.md) — keypoint 3D via `SpatialLocationCalculator`
- [depthai-core v2.30.0](https://github.com/luxonis/depthai-core/tree/v2.30.0) — absence of keypoint types
- [v2.30 Script example](https://github.com/luxonis/depthai-core/blob/v2.30.0/examples/Script/script_camera_control.cpp) — Python in `setScript`
- [spatial_keypoints.py](https://github.com/luxonis/depthai-core/blob/main/examples/python/SpatialLocationCalculator/spatial_keypoints.py) — v3 RVC2 keypoint depth
- [YOLOv8n-pose](https://models.luxonis.com/luxonis/yolov8-nano-pose-estimation/aim_TeupBot2UVrhK7H8yh9Coz) — RVC2 33.2 inf/s
- [Lite-HRNet](https://models.luxonis.com/luxonis/lite-hrnet) — 2-stage pose
- [human-pose example](https://github.com/luxonis/oak-examples/tree/main/neural-networks/pose-estimation/human-pose) — RVC2 `fps_limit=5`
- [depthai_blazepose](https://github.com/geaxgx/depthai_blazepose) — host vs edge mode, 33 landmarks, ~3 kB/frame
- [Standalone mode](https://docs.luxonis.com/software/depthai/standalone.md) — RVC2 and OAK IoT standalone deprecated
- [Bootloader](https://docs.luxonis.com/software/depthai-components/bootloader.md) — `.dap`/flash APIs removed in v3
- [OAK-D-IoT-40 datasheet](https://files.luxonis.com/store-files/oak-d-iot-40.pdf) — baseline, MinZ/MaxZ, community support
- [v2→v3 porting](https://docs.luxonis.com/software-v3/depthai/tutorials/v2-vs-v3.md) — host nodes, `pipeline.start()`

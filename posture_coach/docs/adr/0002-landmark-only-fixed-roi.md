# ADR 0002: Landmark-only pose pipeline with a fixed acquisition ROI

Status: accepted

The production pose graph drops the pose-detection branch: ColorCamera → ImageManip
(+`DivideBy255`) → landmark NN (full by default, lite optional) → Script → SPIOut, six
nodes with no detector, no XLinkOut and no host queue. The Script node crops a fixed
centered *Acquisition ROI* (the centered square of the preview) whenever no body is
tracked and follows the previous landmarks while one is visible; a lost frame keeps the
last good tracked crop for up to 40 frames before the crop returns to that square. The
33-landmark Pose record and the ESP32 firmware are unchanged.

## Context

- The combined camera + detector + landmark + Script graph panicked inside the RVC2
  firmware: CPU 1 `RTEMS_FATAL_SOURCE_INVALID_HEAP_FREE` in thread `PlgPpEnc`, with a CPU 0
  assert; 19 dumps across depthai 2.30/2.32/2.33/2.34 and bootloader 0.0.15 and 0.0.29.
  The 2026-12-13 bisect (`specs/diagnose_rvc2_crash_v1.md`) showed the camera-only,
  detector-only and landmark-only branches each survived 300 s, so the panic is
  graph-shape dependent, not per-node.
- The detector is idle in steady state: it ran only to supply the first ROI, after which
  the landmark model tracked the body frame to frame from its own previous output.
- The SPI link is not the constraint: SPIOut carries an 816-byte Pose record at ~20/s
  (~16 KB/s, ~1% of the 16 MHz link), and the graph has no XLinkOut.

## Rejected

- **Keep the combined graph.** Every host-side single-axis delta (sink, dangling
  `cam.video`, upstream marshal packing, 10 fps) and every tested depthai version still
  panicked; no host-side change is supported by the bisect.
- **Host-side detection.** It would add a per-frame USB stream plus host latency, and put
  the ESP32's data path behind a host process that is already only holding the link.
- **Switch model family (MoveNet/RTMPose).** Unproven on this RVC2 firmware, and it would
  discard the working landmark wire contract and squat thresholds.

## Consequences

- Acquisition requires the subject inside the centered 648x648 square of the 1152x648
  preview (`x` 252..900, full image height); the camera-placement note states this, and a
  subject outside it is never acquired.
- A crop can score above `LM_SCORE_THRESH` with every landmark visibility at zero, so the
  Script node requires one visible body part before moving the ROI. That gate is loose by
  design, and the 2026-12-13 session showed its limit: a shoulder-only cluster
  (shoulders/hips ~1.0, knees 0.42–0.47, ankles ≤0.05) that passed it, so a stricter gate
  (both hips plus one knee) is a known improvement, not yet shipped.
- `full` is the default model: in the 2026-12-13 session lite counted no reps in four
  minutes (pose present in ~30 % of records) and full counted 6 (17–30 %); `--model lite`
  stays available, and `--roi-size`/`--fps`/`--frame-height` tune acquisition and pacing
  at run time. The ESP32 firmware needs no change for any of them.
- Without the detector, landmark loss is recovered only by the acquisition crop, so pose
  continuity is the weak point: 17–30 % of records carried a pose in that session, with the
  gaps concentrated in `DESCENDING`/`BOTTOM`. A rep whose bottom falls in a gap is still
  counted but can be reported `SHALLOW` from the frames that were seen.
- Restoring the combined graph is a revert of this ADR; the detector blobs remain in git
  history.

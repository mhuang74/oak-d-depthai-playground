# RVC2 Script-removal memory evaluation

## Summary

Phase 1 (DepthAI 2.30.0.0) ran three 1800 s arms on the OAK-D-IoT-40 (RVC2 serial
`14442C1021A85BD700`, bootloader `0.0.29`, landmark model `full`, SHA-256
`4126a0c2de605b9a6f22bd82deb7424dc2ab832c939379e84aaab23c9f18a03e`, 20 fps,
640 preview height). Each arm produced 1798 `SystemLogger` rows. Values below are
recomputed from the saved CSVs and metadata by `host/eval/summarize.py`.

| Arm | SDK | Graph | Steady DDR (MiB) | Steady CMX (MiB) | Steady LeonCSS (MiB) | Steady LeonMSS (MiB) | LeonMSS slope (MiB/min) | R² | DDR slope (MiB/min) | Samples | Leak |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| v2-script | v2 | script | 50.184 | 2.495 | 23.140 | 10.168 | 0.0000 | 0.0000 | 0.0000 | 1798 | no |
| v2-control | v2 | control | 50.175 | 2.494 | 22.495 | 7.308 | -0.0000 | 0.0001 | 0.0000 | 1798 | no |
| v2-host_manager | v2 | host_manager | 50.194 | 2.494 | 24.703 | 7.351 | -0.0000 | 0.0017 | 0.0000 | 1798 | no |

- `saving_ddr_v2` = -0.011 MiB (steady DDR v2 script minus v2 host_manager)
- `saving_ddr_v3` = n/a (Phase 2 not triggered)
- `trigger_phase2` = false
- `decision` = keep Script; no migration

## Gate outcome

`trigger_phase2` is false:

- `saving_ddr_v2` is -0.011 MiB, below the 4.0 MiB threshold.
- No arm meets the leak rule: `v2-script` LeonMSS slope is effectively zero
  (0.0000 MiB/min, R² 0.0000); `v2-control` and `v2-host_manager` slopes are also
  effectively zero with negligible R².

Phase 2 (DepthAI 3.7.1 `script` and `host_manager`, including smoke and 30-minute
arms): **skipped (gate not triggered)**. No 30-minute v3 arm CSVs exist; only v3
graph/bridge dry-runs were performed during setup. The v3 `host_manager`
bridge/queue overhead is excluded from the decision because that arm was not
triggered.

## Decision

Keep the production `Script` node; do not migrate to host-managed ImageManip
configuration for memory reasons.

The measurable DDR outcome is that removing the `Script` node and moving its work
to the host changes steady-state DDR by -0.011 MiB (the `host_manager` arm uses
slightly more DDR, 50.194 MiB vs 50.184 MiB for `script`), far below the 4.0 MiB
threshold. `v2-script` also shows no ongoing LeonMSS growth over 30 minutes; its
steady-state LeonMSS is higher than `host_manager` (10.168 MiB vs 7.351 MiB), but
that approximately 2.8 MiB reduction is not a DDR saving and does not satisfy the
gate. There is no evidence that Script removal reduces RVC2 DDR consumption
(host_manager uses slightly more DDR). Steady DDR is ~50.18 MiB in every arm
because the shared camera/ISP, ImageManip, two NNs, and device runtime dominate
it. The Script arm's extra footprint is small and bounded in LeonMSS (MicroPython
interpreter, tracker state, and config/pose buffers), while host_manager replaces
it with device-side cfg/pose/lm queue buffers; the ~2.8 MiB LeonMSS difference
therefore produces no net DDR saving.

## Measurement integrity and caveats

- Measurement validity: each arm ran for ~1801 s and wrote 1798 sysinfo rows. The
  `control` and `host_manager` arms received landmarks at ~20.0/s
  (`36003 / 1801 s`) and ~16.7/s (`30130 / 1801 s`; `492` in the first 30 s
  ≈ 16.4/s, consistent pace) respectively over the full run (host_manager final
  `lm=30130`, `cfg=30131`, `pose=30130`). Host_manager is inside the 10–30/s
  accepted cadence band but ~17% below control; its per-frame host
  config/pose round-trip is the likely throttle. That cadence difference does
  not affect the direct DDR measurement or the gate. The `script` arm packs SPI
  records inside the RVC2 and exposes no host landmark queue (`lm=0`).
- Warmup matters: in the 120 s smoke run, `v2-script` LeonMSS rose from ~7.26 to
  ~10.17 MiB during initial startup and then plateaued. Steady-state metrics use
  rows with `60 <= elapsed_s <= 300`; slope/R² use rows with
  `60 <= elapsed_s <= 1800`, so that startup allocation is excluded from leak
  detection.
- Camera content, whether the ESP32 is connected, lens/shutter state, and scene
  lighting affect landmark detections and image content but not the RVC2
  `SystemLogger` DDR/CMX/Leon memory counters; the memory counters are independent
  of those factors. The 30-minute comparison used the same model, FPS, preview
  geometry, and acquisition ROI across arms.
- Ambient/device temperature varied during the runs (reported in each CSV as
  `temp_avg`), but DDR/CMX/Leon usage stayed flat throughout each 30-minute arm.
- The `host_manager` DDR saving is measured directly from `SystemLogger` DDR
  counters; it is not inferred from LeonMSS.
- Container path mapping: model path `/app/models/pose_landmark_full_sh4.blob` is
  `host/models/pose_landmark_full_sh4.blob` on the host; `/results/<arm>.csv` is
  `posture_coach/reports/script-memory-eval/<arm>.csv`. Python 3.12.16 ran inside
  `python:3.12-slim` with `depthai==2.30.0`.
- Raw artifacts: `v2-script.csv`, `v2-control.csv`, `v2-host_manager.csv` and
  matching `.meta.json` files in this directory. Smoke logs/CSVs are under
  `smoke/`.

## Formulas

- Steady state: median of rows with `60 <= elapsed_s <= 300` for each memory
  metric.
- Slope: ordinary least-squares slope of `y` vs `elapsed_s / 60` over rows with
  `60 <= elapsed_s <= 1800`; `R² = 1 - SS_res / SS_tot` for the same fit.
- Leak: `slope_leon_mss_mib_per_min >= 0.05` and `r2_leon_mss >= 0.5`.
- Saving DDR: `steady_ddr(script) - steady_ddr(host_manager)`.
- Phase 2 trigger: `saving_ddr_v2 >= 4.0` or `leak(v2 script)`.
- Decision rules, in order:
  1. `saving_ddr_v2 >= 4.0` or `saving_ddr_v3 >= 4.0` → migrate for memory.
  2. `v2-script` leaks and `v3-script` does not → upgrade DepthAI to >=3.7.1;
     no host_manager migration for memory.
  3. `v2-script` and `v3-script` both leak, `v3-host_manager` does not →
     host_manager migration justified to remove leaking Script.
  4. `v3-host_manager` also leaks → Script removal does not fix leak.
  5. Otherwise keep Script; no migration.

# 3D wireframe depth stabilization plan

Status: proposed. This plan addresses stationary-subject flicker in the depth
thumbnail and wireframe. It does not change capture FPS, output grid resolution,
the `W3D1` packet layout, or the ESP32/SPI monitor.

## Context

The current depth path has no temporal stabilization:

- Python disables stereo temporal and spatial filtering in
  `3d_wireframe/host/pipeline.py` (`temporalFilter.enable = False`,
  `spatialFilter.enable = False`), and defaults `speckle = False`
  (`3d_wireframe/host/capture.py`).
- Rust disables the same filters in the vendored StereoDepth base/runtime
  config helpers (`3d_wireframe_rust/vendor/depthai-rs/depthai-sys/wrapper/wrapper.cpp`,
  `vendor/depthai-rs.patch`), and defaults `speckle = False`
  (`3d_wireframe_rust/src/capture.rs`).
- Both browser pages default `smoothing` to `0`, and their EMA smoothing does
  not mask validity flicker: a cell with `z == 0` is still marked invalid
  immediately (`3d_wireframe/host/static/app.js`,
  `3d_wireframe_rust/static/app.js`).
- The depth thumbnail is rendered directly from the current raw packet depth,
  bypassing geometry validity and smoothing.
- The only runtime depth controls are confidence, median, and speckle. The
  default confidence is `200`; lower is stricter and higher is more permissive
  (`3d_wireframe/README.md` and `RawStereoDepthConfig.hpp`).

The observed symptom is primarily **valid/invalid flicker** from noisy stereo
matches, not smooth frame-to-frame depth noise. The primary fix belongs on the
device in `StereoDepth`; browser hysteresis is a second layer for single-frame
dropouts that still reach the page.

## Approach

### 1. Extend the depth configuration with stereo temporal and spatial filters

Add temporal and optional spatial filter state to `DepthConfig` in both
implementations. Keep the existing `confidence`, `median`, and `speckle`
fields and preserve missing-field merge behavior.

Proposed configuration shape:

```text
DepthConfig {
  confidence: u8 = 200
  median: "KERNEL_7x7"
  speckle: bool = true
  temporal: {
    enabled: bool = true
    persistency: "VALID_2_IN_LAST_4"
    alpha: f32 = 0.4
    delta: i32 = 0
  }
  spatial: {
    enabled: bool = false
    hole_filling_radius: u8 = 2
    alpha: f32 = 0.5
    delta: i32 = 0
    num_iterations: i32 = 1
  }
}
```

Rules:

- `temporal.enabled` defaults to `true`; this is the main flicker fix.
- `temporal.persistency` accepts the DepthAI modes through
  `VALID_1_IN_LAST_8`. Reject `PERSISTENCY_INDEFINITELY` because it indefinitely
  retains stale depth and causes motion ghosting.
- `temporal.alpha` is clamped to `0.1..1.0` (default `0.4`). DepthAI treats
  `1.0` as no filtering and lower values as more history; do not expose `0.0`
  in the UI because it can freeze historical depth.
- `temporal.delta` is `0` (auto) by default; allow `0..100`.
- `spatial.enabled` defaults to `false`. It is an optional edge-preserving
  smoothing/hole-filling filter, not part of the initial flicker fix.
- `speckle` defaults change from `false` to `true`; isolated speckles otherwise
  appear and disappear frame to frame.
- Keep `confidence = 200` and `median = KERNEL_7x7` as defaults. Do not change
  confidence defaults without hardware measurements; lowering confidence below
  `200` is stricter and can remove low-confidence unstable pixels, while raising
  it is more permissive.
- Partial `depth_config` WebSocket commands preserve omitted/null fields.
  Existing clients that send only `confidence`, `median`, and `speckle` keep
  working. Malformed values normalize to the documented defaults without
  closing the socket.
- `hello`, `/healthz`, and every page's adopted depth state expose the full
  nested configuration. Existing persisted browser parameters remain user
  choices; new defaults apply to fresh storage or `Reset all`.

### 2. Apply the filters in both stereo pipelines

#### Python (`3d_wireframe`)

- Update `pipeline.py`'s initial `RawStereoDepthConfig` to set
  `raw.postProcessing.temporalFilter` and `spatialFilter` fields from the
  defaults instead of hardcoding them off.
- Update `capture.py::_apply_depth_config` to set all temporal/spatial fields
  on the copied raw config before sending the runtime `StereoDepthConfig`
  through `stereo_cfg`. It must update both initialConfig-derived fields and the
  runtime config, not only confidence/median/speckle.
- Extend `normalize_depth_config` and `CaptureService.set_depth_config` to
  accept and normalize `temporal` and `spatial` objects.
- Extend `server.py`'s `depth_config` command parser to pass the new fields.
- Verify the Python 2.30.0 enum names for `persistency` and the
  `RawStereoDepthConfig` field names before editing; use the numeric/raw value
  only if the named enum is unavailable in the installed binding.

#### Rust (`3d_wireframe_rust`)

- Extend `DepthConfig` and `DepthConfigUpdate` in `src/capture.rs`, plus the
  WebSocket parsing in `src/server.rs`, to merge and normalize `temporal` and
  `spatial` fields with the same defaults/ranges as Python.
- Extend the vendored wrapper (`wrapper.h`, `wrapper.cpp`,
  `depthai-sys/src/lib.rs`, `src/stereo_depth.rs`) so both initial config and
  runtime config set temporal and spatial fields. Keep the existing
  `setDepthAlign(CENTER)` behavior used by `inputAlignTo` alignment.
- Extend `dai_stereo_apply_base_config` and `dai_stereo_send_config` (or add a
  structured config ABI) rather than only setting confidence, median, and
  speckle. A runtime `depth_config` must update an already-running pipeline.
- Record the exact binding changes in `vendor/depthai-rs.patch`; do not change
  DepthAI-Core or unrelated wrapper APIs. Keep the existing preset and
  alignment fallback behavior intact.
- Update `apply_depth_config` logging to include temporal/spatial enabled
  state, persistency, alpha, and delta so live evidence identifies the active
  configuration.

### 3. Set defaults and add page controls

Apply the same UI changes to both pages:

- `3d_wireframe/host/static/index.html` and
  `3d_wireframe/host/static/app.js`
- `3d_wireframe_rust/static/index.html` and
  `3d_wireframe_rust/static/app.js`

Add a Temporal subsection under Depth:

- `Temporal filter` checkbox, default on.
- `Temporal persistence` select, default `VALID_2_IN_LAST_4`; include
  `VALID_2_IN_LAST_3`, `VALID_2_OUT_OF_8`, `VALID_1_IN_LAST_5`,
  `VALID_1_IN_LAST_8`, and `VALID_1_IN_LAST_2`; omit
  `PERSISTENCY_INDEFINITELY`.
- `Temporal alpha` range, default `0.4`, range `0.1..1.0`, step `0.05`.
- `Temporal delta` number or range, default `0`, range `0..100`, step `1`.

Add an optional Spatial subsection:

- `Spatial filter` checkbox, default off.
- `Hole filling radius` default `2`, `0..5`.
- `Spatial alpha` default `0.5`, `0.1..1.0`, step `0.05`.
- `Spatial delta` default `0`, `0..100`, step `1`.
- `Spatial iterations` default `1`, `1..5`.

Extend `sendDepthConfig()` to send the nested fields, extend
`adoptDepthConfig()` to import them from `hello`/`/healthz`, and include the
new keys in `DEPTH_KEYS`. Keep the existing 150 ms debounce and 500 ms
adoption guard. Update `DEFAULTS`, `ENUMS`, `NUMERIC`, and `BOOLS` in both
`app.js` files; update test expectations in
`3d_wireframe/host/tests/test_server.py` and
`3d_wireframe_rust/src/server.rs` for the expanded `depth_config` object.

Keep `smoothing` as a secondary depth-only EMA. Do not rely on it to suppress
validity flicker. Leave its default at `0` unless hardware testing shows a
nonzero value remains responsive enough. Do not change `discontinuity`,
`maxLink`, or `showInvalid` defaults in this plan.

### 4. Add source-grid validity hysteresis in the browser

Add a per-cell hold for depth presence on the full `160x90` source grid. This
prevents a single `z == 0` packet from removing a vertex, link, or depth
thumbnail pixel immediately.

Parameter and state:

- Add `validityHold` default `2` frames, range `0..5`, step `1`, to both page
  parameter schemas and the Geometry panel. At 15 FPS, two frames are about
  133 ms; at 20 FPS they are about 100 ms.
- Add source-grid state for `stableDepth` (`Uint16Array(160*90)`),
  `stablePresent` (`Uint8Array(160*90)`), and `invalidStreak`
  (`Uint8Array(160*90)`), plus the packet identity last processed.
- `validityHold == 0` disables the hold and preserves current immediate-drop
  behavior.

Processing rule, once per new packet and before geometry or thumbnail drawing:

1. For each source cell, read raw `z`.
2. Treat `z != 0` as raw presence. (Display range filtering by `minDepth` and
   `maxDepth` remains in geometry; this hold is for stereo dropouts `z == 0`.)
3. If raw present:
   - `stableDepth = z`, `stablePresent = 1`, `invalidStreak = 0`.
4. If raw absent:
   - If `stablePresent` is set and `invalidStreak < validityHold`, increment
     `invalidStreak` and keep the previous `stableDepth`/`stablePresent`.
   - Otherwise set `stablePresent = 0`, `stableDepth = 0`, and
     `invalidStreak = 0`.
5. Do not advance the streak more than once for the same packet, even when a
   parameter change triggers a geometry rebuild.

Use the stabilized grid as follows:

- `rebuildGeometry()` samples `stableDepth` instead of `state.packet.depth` and
  gates vertices with `stablePresent` and the existing display
  `minDepth`/`maxDepth` bounds. Existing smoothing can still run after that
  check.
- `drawDepthThumb()` draws `stableDepth`/`stablePresent` so the thumbnail and
  wireframe do not disagree about whether a cell is present.
- Remove the direct thumbnail redraw from `ws.onmessage` that currently reads
  raw packet depth; invoke the stabilized thumbnail update from one packet
  processing path.
- Reset `stablePresent`, `stableDepth`, and `invalidStreak` when the page is
  disabled/re-enabled, on reconnect, when `validityHold` changes, or when grid
  dimensions change. Keep the arrays unchanged for ordinary view/geometry
  parameter changes so a rebuild does not erase held cells.
- If `validityHold` is changed while the current packet exists, re-evaluate the
  current packet with a cleared streak so the new value takes effect without
  waiting for another frame.

Do not add per-link persistence in this phase. Links should derive from stable
vertices; if link flicker remains near the discontinuity/max-link thresholds,
evaluate a separate link-hold follow-up rather than changing those defaults.

### 5. Tuning guidance and constraints

- Temporal filtering is the required default change. Start with
  `VALID_2_IN_LAST_4`, `alpha = 0.4`, `delta = 0`. If stationary flicker
  remains, try stronger persistency only after checking motion ghosting.
- Speckle is enabled by default to remove isolated blobs. If it removes
  legitimate small features, allow it to be turned off in the existing Depth
  panel.
- Spatial filtering stays off by default. If enabled for holes/edges, its
  default values are `holeFillingRadius = 2`, `alpha = 0.5`, `delta = 0`, and
  `numIterations = 1`; inspect edges and moving objects before recommending it
  as a default.
- Confidence remains `200` by default. Test `160`, `180`, and `200` on a
  stationary textured scene. Lower values are stricter; do not raise toward
  `230–245` expecting less flicker. Record coverage and motion behavior before
  changing the default in either host.
- `showInvalid`, `discontinuity`, and `maxLink` remain display/link filters.
  They do not stabilize raw depth. No default changes are required.
- Do not combine this work with the separate FPS-20 or `160x90` output-grid
  changes. Stabilize first, then measure whether the higher rate/resolution
  amplifies remaining noise or frame drops.

## Tests and verification

### Deterministic tests

Python:

- `normalize_depth_config` defaults: temporal enabled, persistency
  `VALID_2_IN_LAST_4`, alpha `0.4`, delta `0`; spatial disabled; speckle
  `true`; confidence `200`; median `KERNEL_7x7`.
- Partial WebSocket `depth_config` merges preserve omitted/null fields, clamp
  invalid numbers, normalize invalid enum values, and reject/avoid indefinite
  persistence.
- `hello` and `/healthz` expose the full nested `depth_config`.
- Existing tests updated for the new defaults and nested object; no device
  required.

Rust:

- `DepthConfig` default serialization and `DepthConfigUpdate::apply` merge/
  normalization tests for nested temporal/spatial fields, including malformed
  and null values.
- Server WebSocket test covers partial nested updates, `pending_depth_config`,
  `/healthz`, and a fresh `hello` adopting the updated configuration.
- Compile-check the vendored wrapper and both `apply_base_config` and
  `send_config` call paths; no hardware required for the deterministic build.

Browser:

- Verify `node --check` for both `app.js` files.
- Add or run a small pure hysteresis check if a JS test harness is introduced:
  hold survives exactly `validityHold` absent frames and drops on the next;
  raw presence resets the streak; `validityHold = 0` drops immediately;
  stable depth updates on presence; thumbnail and geometry read the same
  stabilized grid.
- If no JS test runner exists, use a temporary browser/DevTools check with
  synthetic `W3D1` packets and remove the harness; do not add a new frontend
  build system as part of this change.

### Live hardware and browser verification

Run both changed hosts separately against the physical OAK-D-IoT-40 with a
stationary textured scene at 0.3–5 m:

1. Confirm the host log shows the active temporal/spatial configuration and
   `/healthz` reports the expected `depth_config`; verify `state = running`,
   no `frame_error`, and no increase in `dropped` versus the configured FPS.
2. Observe the depth thumbnail and wireframe at `gridCols = 96` and `160`. A
   stationary scene must not show rapid valid/invalid blinking or link
   churn. Record a short `W3D1`/HUD sequence or browser screen capture as
   evidence if possible.
3. Move a hand or object through the scene. Vertices and links must respond
   within the configured `validityHold` frames (default two) plus the stereo
   temporal-filter response; there must be no long ghost trails or stale links.
4. Toggle temporal filtering off/on, speckle off/on, and `validityHold` 0/2;
   confirm each change propagates through `depth_config`, `/healthz`, and a
   second page via `hello`/health adoption. Confirm a disabled/reconnected page
   clears stale held vertices.
5. Toggle `smoothing` between `0` and `0.2–0.3` to confirm it only smooths
   valid depth and does not mask invalid cells. Compare motion latency.
6. Verify the depth thumbnail uses the same stabilized presence as the
   wireframe. Verify `minDepth`/`maxDepth` changes still filter geometry
   correctly.
7. If the ESP32 monitor is attached, confirm the SPI preview and UART summaries
   remain unchanged; this plan does not alter the SPI path. Stop the host
   gracefully and leave the ESP32 in its existing state.

Acceptance:

- Temporal filtering is enabled by default in both implementations and
  actually applied to the live `StereoDepth` node, not only reported in status.
- On a stationary scene, valid/invalid vertex blinking is visibly reduced
  without an increase in `dropped` frames or device errors.
- Moving objects do not acquire stale vertices/links beyond the configured
  hold window and temporal filter latency.
- Existing `W3D1` packet dimensions and payload sizes are unchanged.
- Both Python and Rust hosts have deterministic tests passing and live
  hardware evidence recorded; if hardware is unavailable, mark that evidence
  unverified rather than claiming the flicker is fixed.

## Assumptions and contingencies

- The installed DepthAI 2.30.0 Python binding and the pinned Rust v3.12 wrapper
  expose temporal/spatial post-processing controls in `RawStereoDepthConfig`.
  Verify exact enum/field names before editing. If a binding cannot be set
  through the current API, add only the minimal wrapper access needed; do not
  replace the stereo node or silently leave filtering disabled while reporting
  it enabled.
- If the RVC2 rejects a runtime `StereoDepthConfig` containing temporal/spatial
  changes, keep the pipeline running with the last accepted config, log/surface
  the error, and do not claim the filter applied. The existing alignment
  fallback and `inputAlignTo` behavior must remain intact.
- If stronger temporal persistence produces visible ghosting, lower the
  persistency mode or raise alpha; do not default to
  `PERSISTENCY_INDEFINITELY`. If spatial filtering blurs or fills real edges,
  keep it off by default.
- If `speckle = true` removes important small features, allow user opt-out and
  record the tradeoff; do not silently change the default back without a
  hardware comparison.
- Existing browser localStorage settings may retain `speckle = false` and old
  parameter values. Do not overwrite user storage silently; new defaults apply
  to fresh storage or `Reset all`. If a migration is required later, version
  the stored parameter schema explicitly.
- Do not edit existing plan/spec files while implementing this plan. Update
  operator documentation such as `README.md`, and `CONTEXT.md` only if the
  depth-config vocabulary changes.
- This plan does not address FPS-20, grid `160x90` output, or ESP32/SPI
  changes; those remain separate work and should be validated after depth
  stabilization is measured.

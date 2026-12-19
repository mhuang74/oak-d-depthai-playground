# ADR 0001: DepthAI v3.12.0 via vendored depthai-rs revision

## Status

Accepted for the wireframe POC.

## Context

The Python reference in `3d_wireframe/` uses DepthAI 2.30.0 and asks the device for
CAM_A-aligned depth plus CAM_A intrinsics at 640x360. The POC keeps one Rust host that
owns the RVC2 over USB and must reproduce that contract without adding a second runtime.

The published `depthai 0.1.3` crate on crates.io cannot satisfy the contract:

- Its wrapper has no calibration intrinsics at a requested size (`CAM_A` intrinsics).
- Its graph surface does not expose the v3 `inputAlignTo` alignment path used here.

The accepted dependency is therefore the `depthai-rs` source at revision
`80b84d470fb3abd72e6520fc453aef4d1c44f73d` from
`https://github.com/groupe-carvi/depthai-rs`, vendored under `vendor/depthai-rs` with
its MIT license preserved and selected with the `v3-12-0` feature (DepthAI-Core
v3.12.0). The vendored change is limited to the two `SPIOut` setters recorded in
`vendor/depthai-rs.patch`; DepthAI-Core, its build options, and every other binding
remain upstream.

## Decisions

- **Pinned source revision, not crates.io release.** The POC needs the v3 API
  (`Device`, `Pipeline::with_device`, `Camera::request_output`, `StereoDepth`,
  `VideoEncoder`, `ImageManip`, `read_calibration().intrinsics(...)`, `inputAlignTo`).
  Published `0.1.3` lacks CAM_A alignment/calibration, so it is not a substitute.
- **Keep upstream default features (`native`, `opencv-download`).** The POC accepts
  and measures the upstream OpenCV/RVC4 build overhead instead of forking the native
  build to shrink it.
- **USB peripheral mode only.** The pinned revision supports this board with a
  host-uploaded pipeline over USB. Standalone `.dap` applications on the NOR flash are
  not supported by this revision and are out of scope; the RVC2 stays in USB boot mode.
- **`HighDetail` stereo preset, no v2 filter parity claim.** The graph calls
  `StereoDepthNode::set_default_profile_preset(StereoPresetMode::HighDetail)`,
  `set_left_right_check(true)`, and `set_subpixel(true)`. This is a deliberate POC
  configuration. It is not claimed equivalent to the Python reference's 2.30.0
  confidence/median/speckle filters, and runtime depth configuration is excluded.
- **Alignment fallback is single-shot.** The graph links CAM_A RGB888i to
  `StereoDepth::inputAlignTo`. If RVC2 rejects that link at pipeline start, the host
  tears down the session and builds one fresh fallback pipeline that calls
  `set_depth_align(CameraBoardSocket::CamA)` instead and omits the RGB888i output and
  `inputAlignTo` link. It never retries in a loop and never publishes unaligned depth.

## Consequences

- The vendored tree carries a full depthai-rs workspace; the host package depends on
  it by path and locks versions in `Cargo.lock`.
- Linux builds compile DepthAI-Core from source through the upstream `depthai-sys`
  build script (static `libdepthai-core.a` by default, with staged runtime `.so`
  dependencies copied next to `oak3d`).
- `build.rs` adds `-Wl,-rpath,$ORIGIN` so those staged shared libraries resolve beside
  the binary inside the container bundle.

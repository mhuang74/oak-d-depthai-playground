"""DepthAI 3.13 pipeline: stereo depth aligned to RGB, RGB grid, MJPEG preview."""

from dataclasses import dataclass

import depthai as dai

from wireframe_node import WireframeNode

SRC_W = 640
SRC_H = 360
MONO_W = 640
MONO_H = 400
GRID_W = 160
GRID_H = 90
STRIDE = 4
PREVIEW_QUALITY = 70

PERSISTENCY_MAP = {
    "PERSISTENCY_OFF": dai.StereoDepthConfig.PostProcessing.TemporalFilter.PersistencyMode.PERSISTENCY_OFF,
    "VALID_8_OUT_OF_8": dai.StereoDepthConfig.PostProcessing.TemporalFilter.PersistencyMode.VALID_8_OUT_OF_8,
    "VALID_2_IN_LAST_3": dai.StereoDepthConfig.PostProcessing.TemporalFilter.PersistencyMode.VALID_2_IN_LAST_3,
    "VALID_2_IN_LAST_4": dai.StereoDepthConfig.PostProcessing.TemporalFilter.PersistencyMode.VALID_2_IN_LAST_4,
    "VALID_2_OUT_OF_8": dai.StereoDepthConfig.PostProcessing.TemporalFilter.PersistencyMode.VALID_2_OUT_OF_8,
    "VALID_1_IN_LAST_2": dai.StereoDepthConfig.PostProcessing.TemporalFilter.PersistencyMode.VALID_1_IN_LAST_2,
    "VALID_1_IN_LAST_5": dai.StereoDepthConfig.PostProcessing.TemporalFilter.PersistencyMode.VALID_1_IN_LAST_5,
    "VALID_1_IN_LAST_8": dai.StereoDepthConfig.PostProcessing.TemporalFilter.PersistencyMode.VALID_1_IN_LAST_8,
}


def apply_stereo_filter_config(raw, cfg) -> None:
    """Set all post-processing filter fields on a StereoDepthConfig."""
    pp = raw.postProcessing
    pp.speckleFilter.enable = cfg.speckle
    pp.temporalFilter.enable = cfg.temporal.enabled
    pp.temporalFilter.persistencyMode = PERSISTENCY_MAP[cfg.temporal.persistency]
    pp.temporalFilter.alpha = cfg.temporal.alpha
    pp.temporalFilter.delta = cfg.temporal.delta
    pp.spatialFilter.enable = cfg.spatial.enabled
    pp.spatialFilter.holeFillingRadius = cfg.spatial.hole_filling_radius
    pp.spatialFilter.alpha = cfg.spatial.alpha
    pp.spatialFilter.delta = cfg.spatial.delta
    pp.spatialFilter.numIterations = cfg.spatial.num_iterations


def _is_struct(value) -> bool:
    """True for nested StereoDepthConfig structs, false for enums and scalars."""
    cls = type(value)
    if hasattr(cls, "__members__"):
        return False
    return any(isinstance(desc, property) for desc in cls.__dict__.values())


def _copy_config_fields(src, dst) -> None:
    for name, desc in type(src).__dict__.items():
        if not isinstance(desc, property) or name.startswith("__"):
            continue
        value = getattr(src, name)
        if _is_struct(value):
            _copy_config_fields(value, getattr(dst, name))
        elif desc.fset is None:
            continue
        elif isinstance(value, list):
            setattr(dst, name, list(value))
        else:
            setattr(dst, name, value)


def clone_stereo_config(src) -> dai.StereoDepthConfig:
    """Clone a StereoDepthConfig (binding exposes no copy constructor)."""
    dst = dai.StereoDepthConfig()
    _copy_config_fields(src, dst)
    return dst


@dataclass(frozen=True)
class PipelineBundle:
    pipeline: dai.Pipeline
    stereo: dai.node.StereoDepth
    manip: dai.node.ImageManip
    encoder: dai.node.VideoEncoder
    wireframe: dai.node.HostNode
    align_mode: str


def build_pipeline(
    fps: int = 15,
    depth_config=None,
    *,
    align_mode: str = "input_align",
    clock=None,
    enabled=None,
    stabilization_hold=None,
    diagnostics=None,
    sync_on_device=True,
) -> PipelineBundle:
    """Build a fresh v3 pipeline graph. ``pipeline.start()`` starts it."""
    if align_mode not in ("input_align", "depth_align"):
        raise ValueError(f"unknown align_mode: {align_mode!r}")
    if depth_config is None:
        from capture import DepthConfig

        depth_config = DepthConfig()

    p = dai.Pipeline()
    try:
        cam_a = p.create(dai.node.Camera).build(dai.CameraBoardSocket.CAM_A)
        nv12 = cam_a.requestOutput(
            (SRC_W, SRC_H),
            type=dai.ImgFrame.Type.NV12,
            resizeMode=dai.ImgResizeMode.STRETCH,
            fps=fps,
        )
        align_rgb = None
        if align_mode == "input_align":
            # RGB888i is the inputAlignTo carrier for stereo-to-CAM_A alignment.
            align_rgb = cam_a.requestOutput(
                (SRC_W, SRC_H),
                type=dai.ImgFrame.Type.RGB888i,
                resizeMode=dai.ImgResizeMode.STRETCH,
                fps=fps,
            )

        cam_b = p.create(dai.node.Camera).build(dai.CameraBoardSocket.CAM_B)
        cam_c = p.create(dai.node.Camera).build(dai.CameraBoardSocket.CAM_C)
        left = cam_b.requestOutput(
            (MONO_W, MONO_H),
            type=dai.ImgFrame.Type.GRAY8,
            resizeMode=dai.ImgResizeMode.CROP,
            fps=fps,
        )
        right = cam_c.requestOutput(
            (MONO_W, MONO_H),
            type=dai.ImgFrame.Type.GRAY8,
            resizeMode=dai.ImgResizeMode.CROP,
            fps=fps,
        )

        stereo = p.create(dai.node.StereoDepth)
        stereo.setDefaultProfilePreset(dai.node.StereoDepth.PresetMode.DEFAULT)
        stereo.setExtendedDisparity(False)
        stereo.setLeftRightCheck(True)
        stereo.setSubpixel(True)
        stereo.setOutputSize(SRC_W, SRC_H)
        stereo.setOutputKeepAspectRatio(True)

        initial = stereo.initialConfig
        initial.setLeftRightCheck(True)
        initial.setSubpixel(True)
        initial.setSubpixelFractionalBits(3)  # median 7x7 needs 3 bits
        initial.setMedianFilter(dai.MedianFilter.KERNEL_7x7)
        initial.setConfidenceThreshold(200)
        initial.postProcessing.decimationFilter.decimationFactor = 1
        initial.postProcessing.thresholdFilter.minRange = 200
        initial.postProcessing.thresholdFilter.maxRange = 10000
        apply_stereo_filter_config(initial, depth_config)

        if align_mode == "input_align":
            align_rgb.link(stereo.inputAlignTo)
        else:
            stereo.setDepthAlign(dai.CameraBoardSocket.CAM_A)

        left.link(stereo.left)
        right.link(stereo.right)

        enc = p.create(dai.node.VideoEncoder)
        enc.setDefaultProfilePreset(fps, dai.VideoEncoderProperties.Profile.MJPEG)
        enc.setQuality(PREVIEW_QUALITY)
        enc.input.setBlocking(False)
        enc.input.setMaxSize(1)
        nv12.link(enc.input)

        manip = p.create(dai.node.ImageManip)
        manip.initialConfig.setOutputSize(
            GRID_W, GRID_H, dai.ImageManipConfig.ResizeMode.STRETCH
        )
        manip.initialConfig.setFrameType(dai.ImgFrame.Type.RGB888i)
        manip.setMaxOutputFrameSize(GRID_W * GRID_H * 3)
        manip.inputImage.setBlocking(False)
        manip.inputImage.setMaxSize(1)
        nv12.link(manip.inputImage)

        wireframe = p.create(
            WireframeNode,
            clock,
            enabled,
            stabilization_hold,
            diagnostics,
        )
        wireframe.build(
            stereo.depth, manip.out, sync_on_device=sync_on_device
        )
    except Exception:
        try:
            p.stop()
        except Exception:
            pass
        raise

    return PipelineBundle(
        pipeline=p,
        stereo=stereo,
        manip=manip,
        encoder=enc,
        wireframe=wireframe,
        align_mode=align_mode,
    )

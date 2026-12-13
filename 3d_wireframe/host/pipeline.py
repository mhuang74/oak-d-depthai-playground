"""DepthAI 2.30.0 pipeline: stereo depth aligned to RGB, RGB grid, MJPEG preview."""

from dataclasses import dataclass

import depthai as dai

SRC_W = 640
SRC_H = 360
GRID_W = 160
GRID_H = 90
STRIDE = 4
PREVIEW_QUALITY = 70


@dataclass(frozen=True)
class PipelineBundle:
    pipeline: dai.Pipeline
    stereo: dai.node.StereoDepth


def build_pipeline(fps: int = 15) -> PipelineBundle:
    """Build a fresh pipeline graph. ``dai.Device(pipeline)`` starts it."""
    p = dai.Pipeline()

    cam = p.create(dai.node.ColorCamera)
    cam.setBoardSocket(dai.CameraBoardSocket.CAM_A)
    cam.setResolution(dai.ColorCameraProperties.SensorResolution.THE_1080_P)
    cam.setVideoSize(SRC_W, SRC_H)
    # setVideoSize is a crop window on RVC2; without an ISP scale a 640x360 video out of
    # 1080p is a 3x telephoto crop. 1/3 makes video/preview/RGB a full-CAM_A-FOV downscale.
    cam.setIspScale(1, 3)
    cam.setFps(fps)

    left = p.create(dai.node.MonoCamera)
    right = p.create(dai.node.MonoCamera)
    left.setBoardSocket(dai.CameraBoardSocket.CAM_B)
    right.setBoardSocket(dai.CameraBoardSocket.CAM_C)
    for mono in (left, right):
        mono.setResolution(dai.MonoCameraProperties.SensorResolution.THE_400_P)
        mono.setFps(fps)

    stereo = p.create(dai.node.StereoDepth)
    # The 2.30.0 constructor already applies PresetMode.HIGH_DENSITY (confidence 245,
    # LR-check on). Do not call setDefaultProfilePreset(); that overload is deprecated.
    stereo.setLeftRightCheck(True)  # required for RGB depth alignment
    stereo.setSubpixel(True)
    stereo.initialConfig.setSubpixelFractionalBits(3)  # median 7x7 needs 3 bits
    stereo.initialConfig.setMedianFilter(dai.MedianFilter.KERNEL_7x7)
    stereo.initialConfig.setConfidenceThreshold(200)
    stereo.setDepthAlign(dai.CameraBoardSocket.CAM_A)
    stereo.setOutputSize(SRC_W, SRC_H)  # valid only when aligning to RGB
    stereo.setOutputKeepAspectRatio(True)
    raw = stereo.initialConfig.get()  # RawStereoDepthConfig; must set() back
    raw.postProcessing.decimationFilter.decimationFactor = 1
    raw.postProcessing.speckleFilter.enable = False
    raw.postProcessing.spatialFilter.enable = False
    raw.postProcessing.temporalFilter.enable = False
    raw.postProcessing.thresholdFilter.minRange = 200
    raw.postProcessing.thresholdFilter.maxRange = 10000
    stereo.initialConfig.set(raw)

    enc = p.create(dai.node.VideoEncoder)
    enc.setDefaultProfilePreset(fps, dai.VideoEncoderProperties.Profile.MJPEG)
    enc.setQuality(PREVIEW_QUALITY)
    enc.input.setBlocking(False)
    enc.input.setQueueSize(1)

    manip = p.create(dai.node.ImageManip)
    manip.initialConfig.setResize(GRID_W, GRID_H)  # not the deprecated node setResize
    manip.initialConfig.setFrameType(dai.ImgFrame.Type.RGB888i)
    manip.setMaxOutputFrameSize(GRID_W * GRID_H * 3)
    manip.inputImage.setBlocking(False)
    manip.inputImage.setQueueSize(1)

    cfg_in = p.create(dai.node.XLinkIn)
    cfg_in.setStreamName("stereo_cfg")
    cfg_in.out.link(stereo.inputConfig)

    xout_depth = p.create(dai.node.XLinkOut)
    xout_depth.setStreamName("depth")
    xout_depth.input.setBlocking(False)
    xout_depth.input.setQueueSize(1)

    xout_rgb = p.create(dai.node.XLinkOut)
    xout_rgb.setStreamName("rgb")
    xout_rgb.input.setBlocking(False)
    xout_rgb.input.setQueueSize(1)

    xout_preview = p.create(dai.node.XLinkOut)
    xout_preview.setStreamName("preview")
    xout_preview.input.setBlocking(False)
    xout_preview.input.setQueueSize(1)

    stereo.depth.link(xout_depth.input)
    manip.out.link(xout_rgb.input)
    enc.bitstream.link(xout_preview.input)
    left.out.link(stereo.left)
    right.out.link(stereo.right)
    cam.video.link(enc.input)
    cam.video.link(manip.inputImage)

    return PipelineBundle(pipeline=p, stereo=stereo)

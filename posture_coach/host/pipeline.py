"""BlazePose edge pipeline with an SPI sink instead of the host queue.

Copied from geaxgx/depthai_blazepose (MIT, see LICENSE.depthai_blazepose.txt)
BlazeposeDepthaiEdge.create_pipeline(), with every XLinkOut removed: the
manager script output 'host' feeds SPIOut stream 'pose', which the ESP32 polls.
The host only uploads this pipeline; it is not part of the runtime.
"""
from math import gcd
from pathlib import Path
from string import Template
import re

import depthai as dai

SCRIPT_DIR = Path(__file__).resolve().parent
POSE_DETECTION_MODEL = str(SCRIPT_DIR / "models/pose_detection_sh4.blob")
LANDMARK_MODEL_FULL = str(SCRIPT_DIR / "models/pose_landmark_full_sh4.blob")
DETECTION_POSTPROCESSING_MODEL = str(SCRIPT_DIR / "custom_models/DetectionBestCandidate_sh1.blob")
DIVIDE_BY_255_MODEL = str(SCRIPT_DIR / "custom_models/DivideBy255_sh1.blob")
TEMPLATE_MANAGER_SCRIPT = str(SCRIPT_DIR / "manager_script.py")

INTERNAL_FRAME_HEIGHT = 640
INTERNAL_FPS = 20
PD_SCORE_THRESH = 0.5
LM_SCORE_THRESH = 0.7
VISIBILITY_THRESHOLD = 0.5
RECT_TRANSF_SCALE = 1.25
FORCE_DETECTION = False

CROP = False
XYZ = False

PD_INPUT_LENGTH = 224
LM_INPUT_LENGTH = 256


def find_isp_scale_params(size, is_height=True):
    """Closest valid ISP scale size (copied from mediapipe_utils.py)."""
    if size < 288:
        size = 288

    if is_height:
        reference = 1080
        other = 1920
    else:
        reference = 1920
        other = 1080

    size_candidates = {}
    for s in range(288, reference, 16):
        f = gcd(reference, s)
        n = s // f
        d = reference // f
        if n <= 16 and d <= 63 and int(round(other * n / d) % 2 == 0):
            size_candidates[s] = (n, d)

    min_dist = -1
    candidate = None
    for s in size_candidates:
        dist = abs(size - s)
        if min_dist == -1:
            min_dist = dist
            candidate = s
        else:
            if dist > min_dist:
                break
            candidate = s
            min_dist = dist
    return candidate, size_candidates[candidate]


def frame_geometry():
    """(img_w, img_h, pad_h) of the square preview the manager script assumes."""
    _, scale_nd = find_isp_scale_params(INTERNAL_FRAME_HEIGHT * 1920 / 1080, is_height=False)
    img_h = int(round(1080 * scale_nd[0] / scale_nd[1]))
    img_w = int(round(1920 * scale_nd[0] / scale_nd[1]))
    pad_h = (img_w - img_h) // 2
    return scale_nd, img_w, img_h, pad_h


def build_manager_script(scale_nd, img_w, img_h, pad_h):
    with open(TEMPLATE_MANAGER_SCRIPT, "r") as file:
        template = Template(file.read())

    code = template.substitute(
        _TRACE="#",
        _pd_score_thresh=PD_SCORE_THRESH,
        _lm_score_thresh=LM_SCORE_THRESH,
        _force_detection=FORCE_DETECTION,
        _pad_h=pad_h,
        _img_h=img_h,
        _img_w=img_w,
        _frame_size=img_w,
        _crop_w=0,
        _rect_transf_scale=RECT_TRANSF_SCALE,
        _IF_XYZ='"""',
        _visibility_threshold=VISIBILITY_THRESHOLD,
    )
    # Same clean-up as BlazeposeDepthaiEdge.build_manager_script: drop the
    # triple-quoted xyz blocks, comments and empty lines.
    code = re.sub(r'"{3}.*?"{3}', '', code, flags=re.DOTALL)
    code = re.sub(r'#.*', '', code)
    code = re.sub(r'\n\s*\n', '\n', code)
    return code


def build_pipeline():
    scale_nd, img_w, img_h, pad_h = frame_geometry()

    pipeline = dai.Pipeline()
    pipeline.setOpenVINOVersion(dai.OpenVINO.Version.VERSION_2021_4)

    cam = pipeline.create(dai.node.ColorCamera)
    cam.setBoardSocket(dai.CameraBoardSocket.CAM_A)
    cam.setResolution(dai.ColorCameraProperties.SensorResolution.THE_1080_P)
    cam.setInterleaved(False)
    cam.setIspScale(scale_nd[0], scale_nd[1])
    cam.setFps(INTERNAL_FPS)
    cam.setVideoSize(img_w, img_h)
    cam.setPreviewSize(img_w, img_h)

    manager_script = pipeline.create(dai.node.Script)
    manager_script.setScript(build_manager_script(scale_nd, img_w, img_h, pad_h))

    # Pose detection pre-processing and detection branch.
    pre_pd_manip = pipeline.create(dai.node.ImageManip)
    pre_pd_manip.setMaxOutputFrameSize(PD_INPUT_LENGTH * PD_INPUT_LENGTH * 3)
    pre_pd_manip.setWaitForConfigInput(True)
    pre_pd_manip.inputImage.setQueueSize(1)
    pre_pd_manip.inputImage.setBlocking(False)
    cam.preview.link(pre_pd_manip.inputImage)
    manager_script.outputs['pre_pd_manip_cfg'].link(pre_pd_manip.inputConfig)

    pd_nn = pipeline.create(dai.node.NeuralNetwork)
    pd_nn.setBlobPath(POSE_DETECTION_MODEL)
    pre_pd_manip.out.link(pd_nn.input)

    post_pd_nn = pipeline.create(dai.node.NeuralNetwork)
    post_pd_nn.setBlobPath(DETECTION_POSTPROCESSING_MODEL)
    pd_nn.out.link(post_pd_nn.input)
    post_pd_nn.out.link(manager_script.inputs['from_post_pd_nn'])

    # Landmark branch.
    pre_lm_manip = pipeline.create(dai.node.ImageManip)
    pre_lm_manip.setMaxOutputFrameSize(LM_INPUT_LENGTH * LM_INPUT_LENGTH * 3)
    pre_lm_manip.setWaitForConfigInput(True)
    pre_lm_manip.inputImage.setQueueSize(1)
    pre_lm_manip.inputImage.setBlocking(False)
    cam.preview.link(pre_lm_manip.inputImage)
    manager_script.outputs['pre_lm_manip_cfg'].link(pre_lm_manip.inputConfig)

    divide_nn = pipeline.create(dai.node.NeuralNetwork)
    divide_nn.setBlobPath(DIVIDE_BY_255_MODEL)
    pre_lm_manip.out.link(divide_nn.input)

    lm_nn = pipeline.create(dai.node.NeuralNetwork)
    lm_nn.setBlobPath(LANDMARK_MODEL_FULL)
    divide_nn.out.link(lm_nn.input)
    lm_nn.out.link(manager_script.inputs['from_lm_nn'])

    # The only sink: SPI stream 'pose' polled by the ESP32.
    spi_out = pipeline.create(dai.node.SPIOut)
    spi_out.setStreamName("pose")
    spi_out.setBusId(0)
    spi_out.input.setQueueSize(1)
    spi_out.input.setBlocking(False)
    manager_script.outputs['host'].link(spi_out.input)

    return pipeline

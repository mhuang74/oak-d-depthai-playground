"""
This file is the template of the scripting node source code in landmark-only mode.
Substitution is made in pipeline.py

In the following:
rrn_ : normalized [0:1] coordinates in rotated rectangle coordinate systems
sqn_ : normalized [0:1] coordinates in squared input image
"""

${_TRACE} ("Starting manager script node")

import struct
from math import sin, cos, atan2, pi, hypot, degrees, floor, exp

# Indexes of the keypoints the ROI gate and tracker use
left_hip = 23
right_hip = 24
left_knee = 25
right_knee = 26

# Wire contract with the ESP32 (main/pose_record.h). Little-endian:
#   PoseHeader   '<IHHiffI' -> 24 bytes
#   PoseLandmark '<6f'      -> 24 bytes
MAGIC = 0x314D4F50
HEADER_FMT = '<IHHiffI'
LM_FMT = '<6f'
seq = 0


def sigmoid(v):
    # The landmark model emits a logit. Clamp the exponent: math.exp() raises
    # OverflowError on extreme logits, which would kill this script node.
    if v < -60.0:
        v = -60.0
    elif v > 60.0:
        v = 60.0
    return 1.0 / (1.0 + exp(-v))


# Acquisition ROI: the fixed centered crop the landmark model searches when no body
# is tracked. Tracking replaces it while a body is visible; a run of frames without a
# usable pose returns the crop to it.
SQN_RR_CENTER_X = ${_roi_center_x}
SQN_RR_CENTER_Y = ${_roi_center_y}
SQN_RR_SIZE = ${_roi_size}
rotation = 0.0
# 40 frames is 2 s at 20 fps: long enough to ride out the landmark model dropping the
# body at the bottom of a squat, short enough to re-acquire after a subject leaves.
LOST_FRAMES_TO_RESET = 40
# While holding a lost crop, probe the acquisition square once every 10 frames (0.5 s
# at 20 fps) so one stale crop cannot pin the search for the whole hold.
LOST_FRAMES_BEFORE_PROBE = 10
lost_frames = 0
held_crop = None


def set_crop(center_x, center_y, size, rot):
    global sqn_rr_center_x, sqn_rr_center_y, sqn_rr_size, rotation
    sqn_rr_center_x = center_x
    sqn_rr_center_y = center_y
    sqn_rr_size = size
    rotation = rot


def acquisition_crop():
    set_crop(SQN_RR_CENTER_X, SQN_RR_CENTER_Y, SQN_RR_SIZE, 0.0)


def lose_body():
    # Keep the last good tracked crop for a while: it still contains the body, and the
    # widened acquisition square is the harder crop to find that body in again. One
    # frame of the acquisition square is probed periodically; a failed probe returns to
    # the held crop, and the hold ends after LOST_FRAMES_TO_RESET lost frames.
    global lost_frames, held_crop
    lost_frames += 1
    if held_crop is not None:
        set_crop(held_crop[0], held_crop[1], held_crop[2], held_crop[3])
        held_crop = None
    elif lost_frames >= LOST_FRAMES_TO_RESET:
        acquisition_crop()
        lost_frames = 0
    elif lost_frames % LOST_FRAMES_BEFORE_PROBE == 0:
        held_crop = (sqn_rr_center_x, sqn_rr_center_y, sqn_rr_size, rotation)
        acquisition_crop()


acquisition_crop()

# BufferMgr is used to statically allocate buffers once
# (replace dynamic allocation).
# These buffers are used for sending results to the ESP32 over SPI.
class BufferMgr:
    def __init__(self):
        self._bufs = {}
    def __call__(self, size):
        try:
            buf = self._bufs[size]
        except KeyError:
            buf = self._bufs[size] = Buffer(size)
            ${_TRACE} (f"New buffer allocated: {size}")
        return buf

buffer_mgr = BufferMgr()

def send_result(flags, lm_score=0, lms=0, lms_world=0, pd_score=0):
    global seq
    # flags : 2 only. The detector once sent 0 (no detection) or 1 (detection +
    # landmark); with the detector gone every record is a landmark-only record.
    # pd_score is retained only as wire padding: the ESP32 header keeps the field and
    # no detector exists to fill it, so it is always 0.
    if lms:
        payload = struct.pack(HEADER_FMT, MAGIC, 1, 33, seq,
                              float(lm_score), float(pd_score), int(flags))
        for i in range(33):
            x, y = rr2img(lms[i * 5] / 256, lms[i * 5 + 1] / 256)
            # The landmark model emits the visibility logit; the ESP32 expects
            # a probability.
            visibility = sigmoid(lms[i * 5 + 3])
            payload += struct.pack(LM_FMT, x, y, visibility,
                                   lms_world[i * 3], lms_world[i * 3 + 1], lms_world[i * 3 + 2])
    else:
        payload = struct.pack(HEADER_FMT, MAGIC, 1, 0, seq,
                              float(lm_score), float(pd_score), int(flags))
    buffer = buffer_mgr(len(payload))
    buffer.getData()[:] = payload
    ${_TRACE} ("len result:" + str(len(payload)))
    node.io['host'].send(buffer)
    ${_TRACE} ("Manager sent result to the ESP32")
    seq += 1


def rr2img(rrn_x, rrn_y):
    # Convert a point (rrn_x, rrn_y) expressed in normalized rotated rectangle (rrn)
    # into (X, Y) expressed in normalized image (sqn)
    X = sqn_rr_center_x + sqn_rr_size * ((rrn_x - 0.5) * cos_rot + (0.5 - rrn_y) * sin_rot)
    Y = sqn_rr_center_y + sqn_rr_size * ((rrn_y - 0.5) * cos_rot + (rrn_x - 0.5) * sin_rot)
    return X, Y

def is_visible(lm_id):
    # Is the landmark lm_id is visible ?
    # Here visibility means inferred visibility from the landmark model
    return sigmoid(lms[lm_id * 5 + 3]) > ${_visibility_threshold}

next_roi_lm_idx = 33*5

while True:
    sin_rot = sin(rotation) # We will often need these values later
    cos_rot = cos(rotation)
    # Tell pre_lm_manip how to crop body region
    rr = RotatedRect()
    rr.center.x    = sqn_rr_center_x
    rr.center.y    = (sqn_rr_center_y * ${_frame_size} - ${_pad_h}) / ${_img_h}
    rr.size.width  = sqn_rr_size
    rr.size.height = sqn_rr_size * ${_frame_size} / ${_img_h}
    rr.angle       = degrees(rotation)
    cfg = ImageManipConfig()
    cfg.clearOps()
    cfg.addCropRotatedRect(rr, True)
    try:
        cfg.setOutputSize(256, 256, ImageManipConfig.ResizeMode.STRETCH)
    except Exception:
        cfg.setOutputSize(256, 256)
    node.io['pre_lm_manip_cfg'].send(cfg)
    ${_TRACE} ("Manager sent config to pre_lm manip")

    # Wait for lm's result
    lm_result = node.io['from_lm_nn'].get()
    ${_TRACE} ("Manager received result from lm nn")
    lm_score = lm_result.getLayerFp16("Identity_1")[0]
    if lm_score > ${_lm_score_thresh}:
        lms = lm_result.getLayerFp16("Identity")
        lms_world = lm_result.getLayerFp16("Identity_4")[:99]

        # An empty static crop can score above the threshold with every visibility at
        # zero, and a shoulder-only cluster can pass a per-joint "any joint" test; the
        # crop only moves on lower-body evidence: both hips plus one knee.
        body_visible = (is_visible(left_hip) and is_visible(right_hip)
                        and (is_visible(left_knee) or is_visible(right_knee)))

        send_result(2, lm_score, lms, lms_world)

        if body_visible:
            lost_frames = 0
            held_crop = None
            # Calculate the ROI for next frame
            rrn_rr_center_x = lms[next_roi_lm_idx] / 256
            rrn_rr_center_y = lms[next_roi_lm_idx+1] / 256
            rrn_scale_x = lms[next_roi_lm_idx+5] / 256
            rrn_scale_y = lms[next_roi_lm_idx+6] / 256
            sqn_scale_x, sqn_scale_y = rr2img(rrn_scale_x, rrn_scale_y)
            sqn_rr_center_x, sqn_rr_center_y = rr2img(rrn_rr_center_x, rrn_rr_center_y)
            scale_center_x = sqn_scale_x - sqn_rr_center_x
            scale_center_y = sqn_scale_y - sqn_rr_center_y
            sqn_rr_size = 2 * ${_rect_transf_scale} * hypot(scale_center_x, scale_center_y)
            rotation = 0.5 * pi - atan2(-scale_center_y, scale_center_x)
            rotation = rotation - 2 * pi *floor((rotation + pi) / (2 * pi))
        else:
            lose_body()
    else:
        send_result(2, lm_score)
        lose_body()

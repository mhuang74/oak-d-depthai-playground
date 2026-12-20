"""Pure-Python mirror of host/manager_script.py for the host-manager eval arm.

This module is the host-side equivalent of the RVC2 Script node's crop tracker,
Pose-record wire packing, and per-frame update order. It has no depthai import.

Production source of truth: host/manager_script.py (rendered by host/pipeline.py).
Keep the constants, crop math, loss transitions, and record packing in lockstep
with that template.
"""
import math
import struct

MAGIC = 0x314D4F50
HEADER_FMT = "<IHHiffI"
LM_FMT = "<6f"

LEFT_HIP = 23
RIGHT_HIP = 24
LEFT_KNEE = 25
RIGHT_KNEE = 26

LOST_FRAMES_TO_RESET = 40
LOST_FRAMES_BEFORE_PROBE = 10
RECT_TRANSF_SCALE = 1.25
LM_SCORE_THRESH = 0.7
VISIBILITY_THRESHOLD = 0.5

NEXT_ROI_LM_IDX = 33 * 5


def sigmoid(v):
    """1 / (1 + exp(-v)) with the Script's [-60, 60] clamp."""
    if v < -60.0:
        v = -60.0
    elif v > 60.0:
        v = 60.0
    return 1.0 / (1.0 + math.exp(-v))


def is_visible(lms, lm_id):
    return sigmoid(lms[lm_id * 5 + 3]) > VISIBILITY_THRESHOLD


def body_visible(lms):
    return (is_visible(lms, LEFT_HIP) and is_visible(lms, RIGHT_HIP)
            and (is_visible(lms, LEFT_KNEE) or is_visible(lms, RIGHT_KNEE)))


def _rr2img(center_x, center_y, size, rotation, rrn_x, rrn_y):
    sin_rot = math.sin(rotation)
    cos_rot = math.cos(rotation)
    x = center_x + size * ((rrn_x - 0.5) * cos_rot + (0.5 - rrn_y) * sin_rot)
    y = center_y + size * ((rrn_y - 0.5) * cos_rot + (rrn_x - 0.5) * sin_rot)
    return x, y


class CropTracker:
    """Crop state and transitions matching the manager Script globals."""

    def __init__(self, img_w=1152, img_h=648, pad_h=252, roi_size=0.5625):
        self.img_w = img_w
        self.img_h = img_h
        self.pad_h = pad_h
        self.roi_size = roi_size
        self.center_x = 0.5
        self.center_y = 0.5
        self.size = roi_size
        self.rotation = 0.0
        self.lost_frames = 0
        self.held_crop = None
        self.acquisition_crop()

    def acquisition_crop(self):
        self.center_x = 0.5
        self.center_y = 0.5
        self.size = self.roi_size
        self.rotation = 0.0

    def lose_body(self):
        self.lost_frames += 1
        held_crop = self.held_crop
        if held_crop is not None:
            self.center_x, self.center_y, self.size, self.rotation = held_crop
            self.held_crop = None
        elif self.lost_frames >= LOST_FRAMES_TO_RESET:
            self.acquisition_crop()
            self.lost_frames = 0
        elif self.lost_frames % LOST_FRAMES_BEFORE_PROBE == 0:
            self.held_crop = (self.center_x, self.center_y, self.size, self.rotation)
            self.acquisition_crop()

    def rr2img(self, rrn_x, rrn_y):
        return _rr2img(self.center_x, self.center_y, self.size,
                       self.rotation, rrn_x, rrn_y)

    def update_from_lms(self, lms):
        if not body_visible(lms):
            self.lose_body()
            return

        old_center_x = self.center_x
        old_center_y = self.center_y
        old_size = self.size
        old_rotation = self.rotation

        rrn_center_x = lms[NEXT_ROI_LM_IDX] / 256
        rrn_center_y = lms[NEXT_ROI_LM_IDX + 1] / 256
        rrn_scale_x = lms[NEXT_ROI_LM_IDX + 5] / 256
        rrn_scale_y = lms[NEXT_ROI_LM_IDX + 6] / 256

        sqn_scale_x, sqn_scale_y = _rr2img(
            old_center_x, old_center_y, old_size, old_rotation,
            rrn_scale_x, rrn_scale_y)
        new_center_x, new_center_y = _rr2img(
            old_center_x, old_center_y, old_size, old_rotation,
            rrn_center_x, rrn_center_y)
        scale_center_x = sqn_scale_x - new_center_x
        scale_center_y = sqn_scale_y - new_center_y

        new_size = 2 * RECT_TRANSF_SCALE * math.hypot(scale_center_x, scale_center_y)
        new_rotation = 0.5 * math.pi - math.atan2(-scale_center_y, scale_center_x)
        new_rotation = new_rotation - 2 * math.pi * math.floor(
            (new_rotation + math.pi) / (2 * math.pi))

        self.center_x = new_center_x
        self.center_y = new_center_y
        self.size = new_size
        self.rotation = new_rotation
        self.lost_frames = 0
        self.held_crop = None


def rotated_rect(tracker):
    """Script's RotatedRect fields (center.x, center.y, size.width, size.height)."""
    center_y = (tracker.center_y * tracker.img_w - tracker.pad_h) / tracker.img_h
    size_width = tracker.size
    size_height = tracker.size * tracker.img_w / tracker.img_h
    return tracker.center_x, center_y, size_width, size_height


def pack_pose(tracker, seq, lm_score, lms=None, lms_world=None):
    if lms is not None and len(lms) > 0:
        if lms_world is None:
            raise ValueError("lms_world is required when lms is provided")
        payload = struct.pack(HEADER_FMT, MAGIC, 1, 33, seq,
                              float(lm_score), 0.0, 2)
        for i in range(33):
            x, y = tracker.rr2img(lms[i * 5] / 256, lms[i * 5 + 1] / 256)
            visibility = sigmoid(lms[i * 5 + 3])
            payload += struct.pack(
                LM_FMT, x, y, visibility,
                lms_world[i * 3], lms_world[i * 3 + 1], lms_world[i * 3 + 2])
        return payload
    return struct.pack(HEADER_FMT, MAGIC, 1, 0, seq,
                       float(lm_score), 0.0, 2)


def handle_result(tracker, seq, lm_score, lms=None, lms_world=None):
    """Pack the record for this result, then advance the tracker.

    The record is always packed from the crop that produced the config for this
    frame; the tracker update uses that same crop, and the caller sends the next
    config from the updated tracker.
    """
    if lm_score > LM_SCORE_THRESH:
        record = pack_pose(tracker, seq, lm_score, lms, lms_world)
        if body_visible(lms):
            tracker.update_from_lms(lms)
        else:
            tracker.lose_body()
    else:
        record = pack_pose(tracker, seq, lm_score)
        tracker.lose_body()
    return record

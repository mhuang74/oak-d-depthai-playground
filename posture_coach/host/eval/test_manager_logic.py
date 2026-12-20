"""Unit and golden tests for the pure-Python manager logic mirror.

Run from host/: python -m unittest eval.test_manager_logic -v
The golden tests render the production host/manager_script.py template through
host/pipeline.py and compare bytes/configs against this mirror.
"""
import math
import struct
import sys
import unittest
from pathlib import Path
from types import SimpleNamespace

EVAL_DIR = Path(__file__).resolve().parent
HOST_DIR = EVAL_DIR.parent
for _path in (str(HOST_DIR), str(EVAL_DIR)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

import manager_logic


def make_lms(visible_ids=(), roi=(128.0, 96.0, 96.0, 64.0)):
    lms = [0.0] * 195
    for i in range(33):
        lms[i * 5] = float((37 * i + 11) % 256)
        lms[i * 5 + 1] = float((53 * i + 29) % 256)
        lms[i * 5 + 2] = 0.0
        lms[i * 5 + 3] = -2.0  # sigmoid ~0.12, below threshold
        lms[i * 5 + 4] = 0.0
    for idx in visible_ids:
        lms[idx * 5 + 3] = 2.0
    lms[165] = roi[0]
    lms[166] = roi[1]
    lms[170] = roi[2]
    lms[171] = roi[3]
    return lms


def make_lms_world():
    return [float((17 * i) % 113 - 56) / 100.0 for i in range(99)]


def tracker_crop(tracker):
    return (tracker.center_x, tracker.center_y, tracker.size, tracker.rotation)


class StubBuffer:
    def __init__(self, size):
        self._data = bytearray(size)

    def getData(self):
        return self._data


class StubSink:
    def __init__(self):
        self.sent = []

    def send(self, item):
        if isinstance(item, StubBuffer):
            self.sent.append(bytes(item.getData()))
        else:
            self.sent.append(item)


class StubSource:
    def __init__(self, results):
        self._results = list(results)

    def get(self):
        return self._results.pop(0)


class StubResult:
    def __init__(self, score, lms, lms_world):
        self.score = score
        self.lms = lms
        self.lms_world = lms_world

    def getLayerFp16(self, name):
        if name == "Identity_1":
            return [self.score]
        if name == "Identity":
            return list(self.lms)
        if name == "Identity_4":
            return list(self.lms_world)
        raise KeyError(name)


class StubNode:
    def __init__(self, results=None):
        self.io = {
            "pre_lm_manip_cfg": StubSink(),
            "host": StubSink(),
            "from_lm_nn": StubSource(results or []),
        }


class StubRotatedRect:
    def __init__(self):
        self.center = SimpleNamespace(x=0.0, y=0.0)
        self.size = SimpleNamespace(width=0.0, height=0.0)
        self.angle = 0.0


class StubImageManipConfig:
    def __init__(self):
        self.crop = None
        self.resize = None

    def setCropRotatedRect(self, rr, normalized=True):
        self.crop = (rr.center.x, rr.center.y, rr.size.width, rr.size.height,
                     rr.angle, normalized)

    def setResize(self, w, h):
        self.resize = (w, h)


def render_production_script():
    import pipeline as production_pipeline
    return production_pipeline.build_manager_script(1152, 648, 252, 0.5625)


def production_namespace(results=None):
    code = render_production_script()
    definitions = code.split("while True:", 1)[0]
    stub = StubNode(results)
    namespace = {"node": stub, "Buffer": StubBuffer}
    exec(compile(definitions, "manager_script_defs", "exec"), namespace)
    return namespace, stub


def production_full_loop(results):
    code = render_production_script()
    code = code.replace("while True:", "for _frame in range(num_frames):", 1)
    stub = StubNode(results)
    namespace = {
        "node": stub,
        "Buffer": StubBuffer,
        "RotatedRect": StubRotatedRect,
        "ImageManipConfig": StubImageManipConfig,
        "num_frames": len(results),
    }
    exec(compile(code, "manager_script_loop", "exec"), namespace)
    return stub


class ManagerLogicTest(unittest.TestCase):
    def test_wire_layout(self):
        self.assertEqual(struct.calcsize(manager_logic.HEADER_FMT), 24)
        self.assertEqual(struct.calcsize(manager_logic.LM_FMT), 24)
        tracker = manager_logic.CropTracker()
        lms = make_lms(visible_ids=(23, 24, 25))
        lms_world = make_lms_world()

        payload = manager_logic.pack_pose(tracker, 7, 0.91, lms, lms_world)
        self.assertEqual(len(payload), 816)
        header = struct.unpack(manager_logic.HEADER_FMT, payload[:24])
        self.assertEqual(header[0], manager_logic.MAGIC)
        self.assertEqual(header[1], 1)
        self.assertEqual(header[2], 33)
        self.assertEqual(header[3], 7)
        self.assertAlmostEqual(header[4], 0.91, places=6)
        self.assertEqual(header[5], 0.0)
        self.assertEqual(header[6], 2)

        no_pose = manager_logic.pack_pose(tracker, 8, 0.25)
        self.assertEqual(len(no_pose), 24)
        header = struct.unpack(manager_logic.HEADER_FMT, no_pose[:24])
        self.assertEqual(header[0], manager_logic.MAGIC)
        self.assertEqual(header[1], 1)
        self.assertEqual(header[2], 0)
        self.assertEqual(header[3], 8)
        self.assertAlmostEqual(header[4], 0.25, places=6)
        self.assertEqual(header[5], 0.0)
        self.assertEqual(header[6], 2)

    def test_sigmoid_clamps(self):
        self.assertEqual(manager_logic.sigmoid(-100), manager_logic.sigmoid(-60))
        self.assertEqual(manager_logic.sigmoid(100), manager_logic.sigmoid(60))
        for value in (-100, -60, 0, 60, 100):
            self.assertTrue(math.isfinite(manager_logic.sigmoid(value)))

    def test_body_gate(self):
        cases = [
            ((23, 24, 25), True),
            ((23, 24, 26), True),
            ((23, 24, 25, 26), True),
            ((23, 24), False),
            ((23, 25), False),
            ((24, 26), False),
            ((25, 26), False),
            ((23, 24, 11), False),
            ((), False),
        ]
        for visible, expected in cases:
            with self.subTest(visible=visible):
                self.assertEqual(
                    manager_logic.body_visible(make_lms(visible_ids=visible)),
                    expected)

        tracker = manager_logic.CropTracker()
        tracker.center_x, tracker.center_y, tracker.size, tracker.rotation = (
            0.6, 0.4, 0.3, 0.5)
        before = tracker_crop(tracker)
        tracker.update_from_lms(make_lms(visible_ids=(23, 24)))
        self.assertEqual(tracker_crop(tracker), before)
        self.assertEqual(tracker.lost_frames, 1)

    def test_lose_body_transitions(self):
        tracker = manager_logic.CropTracker()
        tracked = (0.6, 0.4, 0.3, 0.5)
        tracker.center_x, tracker.center_y, tracker.size, tracker.rotation = tracked
        acquisition = (0.5, 0.5, 0.5625, 0.0)

        for expected_lost in range(1, 10):
            tracker.lose_body()
            self.assertEqual(tracker.lost_frames, expected_lost)
            self.assertEqual(tracker_crop(tracker), tracked)
            self.assertIsNone(tracker.held_crop)

        tracker.lose_body()  # 10: probe acquisition, hold tracked crop
        self.assertEqual(tracker.lost_frames, 10)
        self.assertEqual(tracker_crop(tracker), acquisition)
        self.assertEqual(tracker.held_crop, tracked)

        tracker.lose_body()  # 11: restore held crop
        self.assertEqual(tracker.lost_frames, 11)
        self.assertEqual(tracker_crop(tracker), tracked)
        self.assertIsNone(tracker.held_crop)

        for expected_lost in range(12, 40):
            tracker.lose_body()
            self.assertEqual(tracker.lost_frames, expected_lost)
            if expected_lost % manager_logic.LOST_FRAMES_BEFORE_PROBE == 0:
                self.assertEqual(tracker_crop(tracker), acquisition)
                self.assertEqual(tracker.held_crop, tracked)
            else:
                self.assertEqual(tracker_crop(tracker), tracked)
                self.assertIsNone(tracker.held_crop)
        self.assertIsNone(tracker.held_crop)

        tracker.lose_body()  # 40: adopt acquisition and reset counter
        self.assertEqual(tracker.lost_frames, 0)
        self.assertEqual(tracker_crop(tracker), acquisition)
        self.assertIsNone(tracker.held_crop)

    def test_matches_production_send_result(self):
        namespace, stub = production_namespace()
        tracker = manager_logic.CropTracker()
        lms_a = make_lms(visible_ids=(23, 24, 25),
                         roi=(120.0, 140.0, 150.0, 90.0))
        lms_b = make_lms(visible_ids=(23, 24, 26),
                         roi=(130.0, 110.0, 100.0, 120.0))
        tracker.update_from_lms(lms_a)
        tracker.update_from_lms(lms_b)
        lms_world = make_lms_world()

        namespace["sqn_rr_center_x"] = tracker.center_x
        namespace["sqn_rr_center_y"] = tracker.center_y
        namespace["sqn_rr_size"] = tracker.size
        namespace["rotation"] = tracker.rotation
        namespace["sin_rot"] = math.sin(tracker.rotation)
        namespace["cos_rot"] = math.cos(tracker.rotation)
        namespace["seq"] = 5

        result = StubResult(0.9, lms_a, lms_world)
        namespace["send_result"](2, result.score, result.lms, result.lms_world)
        expected_pose = manager_logic.pack_pose(tracker, 5, 0.9, lms_a, lms_world)
        self.assertEqual(stub.io["host"].sent[-1], expected_pose)
        self.assertEqual(namespace["seq"], 6)

        namespace["send_result"](2, 0.3)
        expected_no_pose = manager_logic.pack_pose(tracker, 6, 0.3)
        self.assertEqual(stub.io["host"].sent[-1], expected_no_pose)
        self.assertEqual(namespace["seq"], 7)

    def test_matches_production_full_loop(self):
        lms_world = make_lms_world()
        results = []
        rois = [
            (120.0, 140.0, 150.0, 90.0),
            (130.0, 110.0, 100.0, 120.0),
            (140.0, 100.0, 130.0, 100.0),
            (100.0, 150.0, 120.0, 130.0),
            (115.0, 125.0, 140.0, 95.0),
        ]
        for i in range(5):
            results.append(StubResult(
                0.92, make_lms((23, 24, 25), rois[i]), lms_world))
        results.append(StubResult(0.5, make_lms((23, 24, 25), rois[0]), lms_world))
        for i in range(40):
            results.append(StubResult(
                0.8, make_lms((23, 24), rois[i % len(rois)]), lms_world))
        for i in range(4):
            results.append(StubResult(
                0.9, make_lms((23, 24, 26), rois[(i + 2) % len(rois)]), lms_world))
        results.append(StubResult(0.2, None, lms_world))

        stub = production_full_loop(results)
        prod_configs = stub.io["pre_lm_manip_cfg"].sent
        prod_records = stub.io["host"].sent
        self.assertEqual(len(prod_configs), len(results))
        self.assertEqual(len(prod_records), len(results))

        tracker = manager_logic.CropTracker()
        seq = 0
        host_configs = [self._host_config(tracker)]
        host_records = []
        for result in results:
            lms = result.lms if result.score > manager_logic.LM_SCORE_THRESH else None
            lms_world_arg = lms_world if lms is not None else None
            record = manager_logic.handle_result(
                tracker, seq, result.score, lms, lms_world_arg)
            host_records.append(record)
            seq += 1
            host_configs.append(self._host_config(tracker))

        for i, record in enumerate(host_records):
            self.assertEqual(prod_records[i], record, f"record {i} mismatch")

        for i, config in enumerate(prod_configs):
            self.assertIsNotNone(config.crop)
            self.assertIsNotNone(config.resize)
            self.assertEqual(config.resize, (256, 256))
            self.assertTrue(config.crop[5])
            expected = host_configs[i]
            for a, b in zip(config.crop[:5], expected[:5]):
                self.assertAlmostEqual(a, b, places=12)
            self.assertEqual(host_configs[i][5:], (256, 256))

    @staticmethod
    def _host_config(tracker):
        cx, cy, sw, sh = manager_logic.rotated_rect(tracker)
        return (cx, cy, sw, sh, math.degrees(tracker.rotation), 256, 256)


if __name__ == "__main__":
    unittest.main()

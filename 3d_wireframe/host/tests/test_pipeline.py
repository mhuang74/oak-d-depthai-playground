"""Pipeline config tests: filter fields reach RawStereoDepthConfig without a device."""

import unittest

import depthai as dai

from capture import normalize_depth_config
from pipeline import PERSISTENCY_MAP, apply_stereo_filter_config


class ApplyStereoFilterConfigTest(unittest.TestCase):
    def test_defaults_set_temporal_and_spatial_fields(self):
        raw = dai.RawStereoDepthConfig()
        apply_stereo_filter_config(raw, normalize_depth_config())
        pp = raw.postProcessing
        self.assertTrue(pp.speckleFilter.enable)
        self.assertTrue(pp.temporalFilter.enable)
        self.assertEqual(
            pp.temporalFilter.persistencyMode,
            PERSISTENCY_MAP["VALID_2_IN_LAST_4"],
        )
        self.assertAlmostEqual(pp.temporalFilter.alpha, 0.4, places=5)
        self.assertEqual(pp.temporalFilter.delta, 0)
        self.assertFalse(pp.spatialFilter.enable)
        self.assertEqual(pp.spatialFilter.holeFillingRadius, 2)
        self.assertAlmostEqual(pp.spatialFilter.alpha, 0.5, places=5)
        self.assertEqual(pp.spatialFilter.delta, 0)
        self.assertEqual(pp.spatialFilter.numIterations, 1)

    def test_non_defaults_update_every_field(self):
        cfg = normalize_depth_config(
            speckle=False,
            temporal={
                "enabled": False,
                "persistency": "VALID_1_IN_LAST_8",
                "alpha": 0.25,
                "delta": 12,
            },
            spatial={
                "enabled": True,
                "hole_filling_radius": 4,
                "alpha": 0.7,
                "delta": 8,
                "num_iterations": 3,
            },
        )
        raw = dai.RawStereoDepthConfig()
        apply_stereo_filter_config(raw, cfg)
        pp = raw.postProcessing
        self.assertFalse(pp.speckleFilter.enable)
        self.assertFalse(pp.temporalFilter.enable)
        self.assertEqual(
            pp.temporalFilter.persistencyMode,
            PERSISTENCY_MAP["VALID_1_IN_LAST_8"],
        )
        self.assertAlmostEqual(pp.temporalFilter.alpha, 0.25, places=5)
        self.assertEqual(pp.temporalFilter.delta, 12)
        self.assertTrue(pp.spatialFilter.enable)
        self.assertEqual(pp.spatialFilter.holeFillingRadius, 4)
        self.assertAlmostEqual(pp.spatialFilter.alpha, 0.7, places=5)
        self.assertEqual(pp.spatialFilter.delta, 8)
        self.assertEqual(pp.spatialFilter.numIterations, 3)

        message = dai.StereoDepthConfig()
        message.set(raw)
        round_tripped = message.getRaw()
        self.assertEqual(
            round_tripped.postProcessing.temporalFilter.persistencyMode,
            PERSISTENCY_MAP["VALID_1_IN_LAST_8"],
        )
        self.assertEqual(round_tripped.postProcessing.spatialFilter.holeFillingRadius, 4)
        self.assertAlmostEqual(round_tripped.postProcessing.spatialFilter.alpha, 0.7, places=5)


if __name__ == "__main__":
    unittest.main()

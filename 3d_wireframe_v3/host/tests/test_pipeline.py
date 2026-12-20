"""Pipeline config tests: filter fields reach v3 StereoDepthConfig without a device."""

import unittest
from types import SimpleNamespace
from unittest.mock import patch

import depthai as dai

from capture import (
    CaptureService,
    DepthConfig,
    _PipelineSession,
    _discard_bundle,
    normalize_depth_config,
    normalize_temporal,
)
import capture as capture_module
from pipeline import (
    PERSISTENCY_MAP,
    apply_stereo_filter_config,
    clone_stereo_config,
)


class ApplyStereoFilterConfigTest(unittest.TestCase):
    def test_defaults_set_temporal_and_spatial_fields(self):
        raw = dai.StereoDepthConfig()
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
        raw = dai.StereoDepthConfig()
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

    def test_persistency_map_matches_v3_enum(self):
        enum = dai.StereoDepthConfig.PostProcessing.TemporalFilter.PersistencyMode
        self.assertEqual(
            set(PERSISTENCY_MAP),
            {
                "PERSISTENCY_OFF",
                "VALID_8_OUT_OF_8",
                "VALID_2_IN_LAST_3",
                "VALID_2_IN_LAST_4",
                "VALID_2_OUT_OF_8",
                "VALID_1_IN_LAST_2",
                "VALID_1_IN_LAST_5",
                "VALID_1_IN_LAST_8",
            },
        )
        for name, value in PERSISTENCY_MAP.items():
            self.assertEqual(value, getattr(enum, name))
        self.assertNotIn("PERSISTENCY_INDEFINITELY", PERSISTENCY_MAP)
        self.assertNotIn(enum.PERSISTENCY_INDEFINITELY, PERSISTENCY_MAP.values())
        self.assertEqual(
            normalize_temporal(
                {"persistency": "PERSISTENCY_INDEFINITELY"}
            ).persistency,
            "VALID_2_IN_LAST_4",
        )

    def test_clone_stereo_config_preserves_nested_fields(self):
        src = dai.StereoDepthConfig()
        src.setConfidenceThreshold(123)
        src.setSubpixelFractionalBits(3)
        src.setDepthAlign(
            dai.StereoDepthConfig.AlgorithmControl.DepthAlign.CENTER
        )
        src.postProcessing.spatialFilter.enable = True
        src.postProcessing.spatialFilter.alpha = 0.77
        src.postProcessing.temporalFilter.persistencyMode = PERSISTENCY_MAP[
            "VALID_1_IN_LAST_8"
        ]
        src.costAggregation.p1Config.edgeValue = 42

        clone = clone_stereo_config(src)
        self.assertEqual(clone.getConfidenceThreshold(), 123)
        self.assertEqual(clone.getSubpixelFractionalBits(), 3)
        self.assertEqual(
            clone.algorithmControl.depthAlign,
            dai.StereoDepthConfig.AlgorithmControl.DepthAlign.CENTER,
        )
        self.assertTrue(clone.postProcessing.spatialFilter.enable)
        self.assertAlmostEqual(
            clone.postProcessing.spatialFilter.alpha, 0.77, places=5
        )
        self.assertEqual(
            clone.postProcessing.temporalFilter.persistencyMode,
            PERSISTENCY_MAP["VALID_1_IN_LAST_8"],
        )
        self.assertEqual(clone.costAggregation.p1Config.edgeValue, 42)

        # Mutating the clone must not affect the source config.
        clone.setConfidenceThreshold(55)
        self.assertEqual(src.getConfidenceThreshold(), 123)


class CaptureSessionFallbackTest(unittest.TestCase):
    def test_build_failure_falls_back_to_depth_align(self):
        service = CaptureService()
        calls = []

        def fake_build(fps, cfg, *, align_mode, **kwargs):
            calls.append(("build", align_mode))
            if align_mode == "input_align":
                raise RuntimeError("inputAlignTo rejected during build")
            return ("bundle", align_mode)

        def fake_start(bundle, diagnostics):
            calls.append(("start", bundle[1]))
            return "session"

        with patch.object(
            capture_module, "build_pipeline", side_effect=fake_build
        ), patch.object(service, "_start_bundle", side_effect=fake_start):
            session = service._open_session(DepthConfig())

        self.assertEqual(session, "session")
        self.assertEqual(
            calls,
            [
                ("build", "input_align"),
                ("build", "depth_align"),
                ("start", "depth_align"),
            ],
        )


class TeardownTest(unittest.TestCase):
    class FakeDevice:
        def __init__(self, closed=False):
            self.closed = closed
            self.close_calls = 0

        def isClosed(self):
            return self.closed

        def close(self):
            self.close_calls += 1
            self.closed = True

    class FakePipeline:
        def __init__(self, device, close_on_stop):
            self.device = device
            self.close_on_stop = close_on_stop
            self.stop_calls = 0

        def stop(self):
            self.stop_calls += 1
            if self.close_on_stop:
                self.device.closed = True

        def getDefaultDevice(self):
            return self.device

    def _session(self, close_on_stop):
        device = self.FakeDevice()
        pipeline = self.FakePipeline(device, close_on_stop)
        bundle = SimpleNamespace(
            pipeline=pipeline, stereo=object(), align_mode="depth_align"
        )
        session = _PipelineSession(
            bundle=bundle,
            device=device,
            device_info=None,
            host_q=None,
            preview_q=None,
            config_q=None,
            diagnostics=None,
        )
        return session, pipeline, device

    def test_pipeline_stop_closes_device_without_redundant_close(self):
        session, pipeline, device = self._session(close_on_stop=True)
        session.teardown()
        self.assertEqual(pipeline.stop_calls, 1)
        self.assertEqual(device.close_calls, 0)

    def test_open_device_is_closed_after_pipeline_stop(self):
        session, pipeline, device = self._session(close_on_stop=False)
        session.teardown()
        self.assertEqual(pipeline.stop_calls, 1)
        self.assertEqual(device.close_calls, 1)

    def test_discard_bundle_does_not_double_close(self):
        device = self.FakeDevice()
        pipeline = self.FakePipeline(device, close_on_stop=True)
        _discard_bundle(SimpleNamespace(pipeline=pipeline))
        self.assertEqual(pipeline.stop_calls, 1)
        self.assertEqual(device.close_calls, 0)


if __name__ == "__main__":
    unittest.main()

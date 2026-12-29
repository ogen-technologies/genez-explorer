"""Regression tests for the short desktop presentation fixture."""
import base64
import io
import unittest

from benchmark_parallax import measurements, pixel_marker


def sample():
    return dict(phase="move", elapsed_ms=2000, size=[3440, 1440], refresh_hz=144,
                sandboxed=True, lost=0, failure=False, stages={
                    "AfterSwap": {"n": 288},
                    "Presented": {"n": 240},
                    "PresentationInterval": {"p95_us": 13_889},
                    "InputToNextSwap": {"p95_us": 25_000},
                })


class Presentation(unittest.TestCase):
    def test_marker_references_are_independent_of_the_gpu(self):
        from PIL import Image

        encoded = pixel_marker().split("base64,", 1)[1].split('"', 1)[0]
        with Image.open(io.BytesIO(base64.b64decode(encoded))) as image:
            result = Image.alpha_composite(Image.new("RGBA", image.size, "#204060"), image)
            self.assertEqual([result.getpixel((x, 8)) for x in (16, 48, 80)],
                             [(32, 64, 96, 255), (128, 64, 64, 255), (0, 192, 240, 255)])

    def test_feedback_is_distinct_from_swaps(self):
        row = sample()
        report = measurements([row])["move"]
        self.assertEqual(report["swaps_per_s"], 144)
        self.assertEqual(report["presented_per_s"], 120)
        self.assertEqual(report["interval_p95_ms"], 13.889)
        self.assertEqual(report["limits"], ["cadence"])
        self.assertEqual(report["target_hz"], 144)
        del row["stages"]["Presented"]
        report = measurements([row])["move"]
        self.assertIsNone(report["presented_per_s"])
        self.assertIn("missing_wayland_feedback", report["limits"])

    def test_lost_events_and_late_or_missing_input_cannot_pass(self):
        row = sample()
        row["lost"] = 1
        row["stages"]["InputToNextSwap"]["p95_us"] += 1
        row["stages"]["PresentationInterval"]["p95_us"] = 14_000
        self.assertEqual(measurements([row])["move"]["limits"],
                         ["lost_samples", "cadence", "input_to_swap"])
        del row["stages"]["InputToNextSwap"]
        self.assertIn("missing_input", measurements([row])["move"]["limits"])

    def test_native_refresh_checks_the_physical_monitor_with_chrome(self):
        row = dict(sample(), chrome=True, size=[3384, 1352],
                   monitor=dict(size=[3440, 1440], mode_millihertz=144_000))
        row["stages"]["Presented"]["n"] = 288
        row["stages"]["PresentationInterval"]["p95_us"] = 7000
        self.assertEqual(measurements([row])["move"]["limits"], [])
        row["monitor"]["mode_millihertz"] = 60_000
        self.assertEqual(measurements([row])["move"]["limits"], ["display"])
        row["monitor"]["mode_millihertz"] = 144_000
        row["chrome"] = False
        self.assertEqual(measurements([row])["move"]["limits"], ["display"])

    def test_feedback_roundoff_does_not_hide_slow_or_discarded_frames(self):
        row = sample()
        row["stages"]["Presented"]["n"] = 287
        row["stages"]["PresentationInterval"]["p95_us"] = 6990
        self.assertEqual(measurements([row])["move"]["presented_per_s"], 143.5)
        row["stages"]["Presented"]["n"] -= 1
        row["stages"]["CompositorDiscarded"] = dict(n=1)
        self.assertEqual(measurements([row])["move"]["limits"], ["cadence", "discarded"])

    def test_a_missed_vblank_breaks_a_run_even_if_the_average_is_on_target(self):
        row = sample()
        row["stages"]["Presented"]["n"] = 288
        row["stages"]["PresentationInterval"] = dict(
            n=288, p95_us=6980, refresh=dict(estimated_missed=1, single=287, longest_run=178))
        result = measurements([row])["move"]
        self.assertEqual(result["limits"], ["cadence"])
        self.assertEqual(result["single_refresh_percent"], 99.653)
        self.assertEqual(result["longest_single_refresh_run"], 178)

    def test_invalid_or_duplicate_intervals_are_rejected(self):
        with self.assertRaises(ValueError):
            measurements([sample(), sample()])
        with self.assertRaises(ValueError):
            measurements([dict(sample(), elapsed_ms=0)])
        self.assertEqual(measurements([dict(sample(), phase="warmup")]), {})


if __name__ == "__main__":
    unittest.main()

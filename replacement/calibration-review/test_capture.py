import json
import unittest

from inspect_capture import quantile, summarize_capture


def sample(time, stage, left, right, fresh=True):
    return {"elapsed_ns": time, "stage": stage, "left": left, "right": right,
            "fresh_left": fresh, "fresh_right": True}


def fixture():
    return {"version": 1, "fault": None, "stages": ["Still", "Walk"],
            "samples": [sample(1, 0, [0, 0], [0, 0]),
                        sample(2, 0, [0, 0], [0, 0]),
                        sample(3, 1, [3, 4], [0, 2]),
                        sample(4, 1, [6, 8], [0, 4])]}


class CaptureTests(unittest.TestCase):
    def test_time_partition_and_units(self):
        report = summarize_capture(json.dumps(fixture()).encode())
        walk = report["stages"][1]
        self.assertEqual(walk["first_half"]["left_median"], 5)
        self.assertEqual(walk["held_out_half"]["left_median"], 10)
        self.assertEqual(walk["held_out_half"]["right_median"], 4)
        self.assertEqual(report["samples"], 4)
        self.assertEqual(len(report["capture_sha256"]), 64)

    def test_bad_timestamp(self):
        data = fixture()
        data["samples"][1]["elapsed_ns"] = 1
        with self.assertRaises(ValueError):
            summarize_capture(json.dumps(data).encode())

    def test_out_of_range_shoe_counts(self):
        data = fixture()
        data["samples"][2]["left"] = [32768, 0]
        with self.assertRaises(ValueError):
            summarize_capture(json.dumps(data).encode())

    def test_fault_and_missing_fresh_samples(self):
        for key, value in (("fault", "failed"), ("version", 9)):
            data = fixture()
            data[key] = value
            with self.assertRaises(ValueError):
                summarize_capture(json.dumps(data).encode())
        data = fixture()
        data["samples"][2]["fresh_left"] = False
        with self.assertRaises(ValueError):
            summarize_capture(json.dumps(data).encode())

    def test_quantile(self):
        self.assertEqual(quantile([0, 10], 0.9), 9)


if __name__ == "__main__":
    unittest.main()

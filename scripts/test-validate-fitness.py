"""Synthetic tests of the recorder/comparator, not physical fitness evidence."""
import contextlib
import importlib.util
import io
import json
import pathlib
import tempfile
import types
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("fitness", pathlib.Path(__file__).with_name("validate-fitness.py"))
fitness = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(fitness)


def state(left=0, right=0, active=0, generation=1):
    return {
        "fitness_candidate_transitions": [left, right],
        "fitness_active_ms": active,
        "fitness_supported": True,
        "fitness_ready": [True, True],
        "fitness_grounded": [True, False],
        "fitness_static": [False, False],
        "fitness_generation": generation,
    }


def sample(t, payload, age=10_000_000, mtime=None):
    return {"event": "sample", "t_ns": t, "state": payload,
            "mtime_ns": 1_000_000_000 + t if mtime is None else mtime,
            "age_ns": age}


def recording(*rows, stop=True):
    return iter([
        {"event": "start", "schema": fitness.SCHEMA, "stale_ms": 250, "max_gap_ms": 250},
        *rows,
        *([{"event": "stop", "t_ns": rows[-1]["t_ns"] + 1,
            "samples": len(rows), "state_errors": sum("error" in r for r in rows)}] if stop else []),
    ])


class FitnessTests(unittest.TestCase):
    def test_delta_not_cadence_and_no_acceptance(self):
        rows = recording(sample(0, state(10, 20, 1000)),
                         sample(100_000_000, state(11, 22, 1080)))
        result = fitness.compare_rows(rows)
        self.assertEqual(result["candidate_delta_left_right"], [1, 2])
        self.assertEqual(result["candidate_active_ms_delta"], 80)
        self.assertEqual(result["assessment"], "comparison_only")
        self.assertEqual(result["physical_footfall_validation"], "not_established")

    def test_reset_even_if_new_count_exceeds_old_count(self):
        for final in [state(3, 22, 1080), state(11, 22, 1080, generation=2),
                      state(11, 22, 999)]:
            with self.subTest(final=final):
                result = fitness.compare_rows(recording(sample(0, state(10, 20, 1000)),
                                                        sample(100_000_000, final)))
                self.assertEqual(result["assessment"], "inconclusive")
                self.assertIsNone(result["candidate_delta_left_right"])

    def test_missing_generation_and_staleness_and_gap(self):
        old, new = state(), state(1, 1, 100)
        del old["fitness_generation"], new["fitness_generation"]
        result = fitness.compare_rows(recording(sample(0, old),
                                                sample(500_000_000, new, age=300_000_000)))
        self.assertTrue({"generation_unavailable", "stale_or_future_state", "poll_gap",
                         "publication_gap", "incomplete_sample_coverage"}
                        <= set(result["coverage_issues"]))
        self.assertEqual(result["assessment"], "inconclusive")

    def test_duplicate_snapshots_do_not_inflate_counts(self):
        original = state(2, 3, 100)
        result = fitness.compare_rows(recording(
            sample(0, original), sample(20_000_000, original, mtime=1_000_000_000),
            sample(40_000_000, state(3, 3, 120)),
        ))
        self.assertEqual(result["candidate_delta_left_right"], [1, 0])
        self.assertEqual(result["distinct_snapshot_timestamps"], 2)
        self.assertEqual(result["assessment"], "comparison_only")

    def test_read_failure_or_unready_or_no_stop(self):
        failed = {"event": "sample", "t_ns": 100_000_000, "error": "test"}
        result = fitness.compare_rows(recording(sample(0, state()), failed))
        self.assertIsNone(result["candidate_delta_left_right"])
        self.assertIn("state_read_or_schema_error", result["coverage_issues"])
        unready = state()
        unready["fitness_ready"] = [True, False]
        result = fitness.compare_rows(recording(sample(0, unready),
                                                sample(100_000_000, state()), stop=False))
        self.assertIn("sensor_not_ready", result["coverage_issues"])
        self.assertIn("missing_stop", result["coverage_issues"])
        self.assertEqual(result["assessment"], "inconclusive")

    def test_exact_schema_and_private_fields_excluded(self):
        with tempfile.TemporaryDirectory() as temp:
            path = pathlib.Path(temp) / "state.json"
            payload = state()
            payload["unrelated"] = "never copied"
            path.write_text(json.dumps(payload))
            values, mtime, age = fitness.read_snapshot(path)
            self.assertNotIn("unrelated", values)
            self.assertEqual(values, state())
            self.assertEqual(mtime, path.stat().st_mtime_ns)
            self.assertIsInstance(age, int)
            link = path.with_name("link")
            link.symlink_to(path)
            with self.assertRaises(OSError):
                fitness.read_snapshot(link)
            payload["fitness_active_ms"] = True
            path.write_text(json.dumps(payload))
            with self.assertRaises(ValueError):
                fitness.read_snapshot(path)
            path.write_text('{"fitness_active_ms":1,"fitness_active_ms":2}')
            with self.assertRaises(ValueError):
                fitness.read_snapshot(path)

    def test_comparator_user_supplied_delta_and_error(self):
        with tempfile.TemporaryDirectory() as temp:
            path = pathlib.Path(temp) / "capture.jsonl"
            rows = recording(sample(0, state(10, 20, 1000)),
                             sample(100_000_000, state(11, 22, 1080)))
            path.write_text("".join(json.dumps(row) + "\n" for row in rows))
            args = types.SimpleNamespace(recording=path, reference_source="manual",
                                         reference_total=4, reference_left=2, reference_right=2)
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(fitness.compare(args), 0)
            result = json.loads(out.getvalue())
            self.assertEqual(result["signed_difference"], -1)
            self.assertEqual(result["signed_difference_left_right"], [-1, 0])
            self.assertFalse(result["reference"]["independently_verified"])

    def test_recorder_only_reads_fixture_and_never_overwrites(self):
        with tempfile.TemporaryDirectory() as temp:
            path = pathlib.Path(temp) / "state.json"
            output = path.with_name("capture.jsonl")
            raw = json.dumps({**state(), "unrelated": "not copied"})
            path.write_text(raw)
            args = types.SimpleNamespace(state=path, output=output, poll_hz=50,
                                         stale_ms=250, max_gap_ms=250)
            handlers = {}
            def register(sig, handler):
                handlers[sig] = handler
            def end(_):
                handlers[fitness.signal.SIGINT]()
            with patch.object(fitness.signal, "signal", side_effect=register), \
                    patch.object(fitness.time, "sleep", side_effect=end), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(fitness.record(args), 0)
                with self.assertRaises(FileExistsError):
                    fitness.record(args)
                args.output = path
                with self.assertRaises(ValueError):
                    fitness.record(args)
            self.assertEqual(path.read_text(), raw)
            self.assertNotIn("unrelated", output.read_text())
            rows = list(fitness.read_rows(output))
            self.assertEqual(rows[-1]["event"], "stop")
            self.assertEqual(rows[-1]["samples"], 2)


if __name__ == "__main__":
    unittest.main()

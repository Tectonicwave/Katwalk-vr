"""Boundary probe diagnostics tests with fake procfs/sysfs. No hardware is
accessed."""

from pathlib import Path
import json
import runpy
from tempfile import TemporaryDirectory
import unittest


BoundaryProbe = runpy.run_path(str(Path(__file__).with_name("boundary-probe.py")))["BoundaryProbe"]


class BoundaryProbeTests(unittest.TestCase):
    def setUp(self):
        root = TemporaryDirectory()
        self.addCleanup(root.cleanup)
        base = Path(root.name)
        proc = base / "proc"
        hid = base / "hid"
        lock = base / "katwalk/ui.lock"
        lock.parent.mkdir()
        lock.touch()
        self.reader = proc / "47/task/48"
        self.reader.mkdir(parents=True)
        (self.reader / "comm").write_text("katwalk-reader\n")
        self.sched = self.reader / "schedstat"
        self.sched.write_text("100 400 3")
        (proc / "locks").write_text(
            f"9: FLOCK ADVISORY WRITE 47 00:01:{lock.stat().st_ino} 0 EOF\n"
        )
        self.fd = proc / "47/fd/11"
        self.fd.parent.mkdir()
        self.fd.symlink_to("/dev/hidraw8")
        self.usb = base / "usb"
        device = self.usb / "interface/hid"
        device.mkdir(parents=True)
        link = hid / "hidraw8/device"
        link.parent.mkdir(parents=True)
        link.symlink_to(device)
        for name, value in {"idVendor": "c4f4", "idProduct": "2f37",
                            "devnum": "2", "urbnum": "200"}.items():
            (self.usb / name).write_text(value)
        self.state = base / "state.json"
        self.state.write_text(json.dumps({
            "sensor_rate_hz": [88, 89, 89], "motion_rate_hz": 266,
            "status": "Streaming",
        }))
        self.probe = BoundaryProbe(proc, hid, base, self.state)

    def test_first_row_binds_and_later_rows_delta(self):
        self.assertEqual(self.probe.sample(0), {
            "available": True,
            "state": {"rates": [88, 89, 89], "motion": 266, "status": "Streaming"},
        })
        self.assertIsNone(self.probe.sample(0.99))
        (self.usb / "urbnum").write_text("465")
        self.sched.write_text("300 900 8")
        row = self.probe.sample(1.25)
        self.assertEqual(row["interval_s"], 1.25)
        self.assertEqual(row["usb_requests"], 265)
        self.assertEqual(row["reader_cpu_ns"], 200)
        self.assertEqual(row["reader_runqueue_ns"], 500)
        self.assertEqual(row["reader_timeslices"], 5)

    def test_rebinding_resyncs_without_delta(self):
        self.probe.sample(0)
        (self.usb / "devnum").write_text("3")
        row = self.probe.sample(1)
        self.assertTrue(row["available"])
        self.assertNotIn("usb_requests", row)
        # After the settle window the next row deltas against the new binding.
        (self.usb / "urbnum").write_text("700")
        row = self.probe.sample(6)
        self.assertEqual(row["usb_requests"], 500)

    def test_unbound_receiver_and_unreadable_state(self):
        self.fd.unlink()
        self.assertEqual(self.probe.sample(0), {"available": False})
        (self.usb / "idProduct").write_text("bf12")
        self.assertEqual(self.probe.sample(5), {"available": False})
        self.state.unlink()
        self.fd.symlink_to("/dev/hidraw8")
        (self.usb / "idProduct").write_text("3f12")
        row = self.probe.sample(10)
        self.assertEqual(row, {"available": True})


if __name__ == "__main__":
    unittest.main()
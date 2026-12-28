"""Recorder diagnostics tests with fake procfs/sysfs. No hardware is accessed."""

from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest


ReceiverProbe = runpy.run_path(str(Path(__file__).with_name("record-vr-movement.py")))["ReceiverProbe"]


class ReceiverProbeTests(unittest.TestCase):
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
        self.probe = ReceiverProbe(proc, hid, base)

    def test_interval_deltas_and_throttling(self):
        self.assertEqual(self.probe.sample(0), {"available": True})
        self.assertIsNone(self.probe.sample(0.99))
        (self.usb / "urbnum").write_text("501")
        self.sched.write_text("300 500 6")
        self.assertEqual(self.probe.sample(1.125), {
            "available": True, "interval_s": 1.125, "usb_requests": 301,
            "reader_cpu_ns": 200, "reader_runqueue_ns": 100,
        })

    def test_no_delta_across_hotplug_or_counter_reset(self):
        self.probe.sample(0)
        (self.usb / "devnum").write_text("3")
        self.assertEqual(self.probe.sample(1), {"available": True})
        (self.usb / "urbnum").write_text("20")
        self.assertEqual(self.probe.sample(2), {"available": True})
        self.fd.unlink()
        self.assertEqual(self.probe.sample(3), {"available": False})

    def test_unrelated_device_and_optional_kernel_statistics(self):
        (self.usb / "idProduct").write_text("bf12")
        self.assertEqual(self.probe.sample(0), {"available": False})
        (self.usb / "idProduct").write_text("3f12")
        self.sched.unlink()
        self.assertEqual(self.probe.sample(5), {"available": True})
        self.assertEqual(self.probe.sample(6), {
            "available": True, "interval_s": 1, "usb_requests": 0,
        })

    def test_tap_counts_motion_reports_per_channel(self):
        import os
        read_fd, write_fd = os.pipe()
        self.addCleanup(os.close, read_fd)
        self.addCleanup(os.close, write_fd)
        self.probe.tap_fd = read_fd
        # One motion report on channel 0, then channel 2, then a non-motion
        # report that must be ignored. Drained one at a time, mirroring how the
        # kernel hands the hidraw one report per read.
        os.write(write_fd, b"\x1f\x55\xaa\x00\x00\x30\x00" + b"\x00" * 8)
        self.probe.drain_tap()
        self.assertEqual(self.probe.tap_counts[0], 1)
        os.write(write_fd, b"\x1f\x55\xaa\x00\x00\x30\x02" + b"\x00" * 8)
        self.probe.drain_tap()
        self.assertEqual(self.probe.tap_counts[2], 1)
        os.write(write_fd, b"\x00" * 16)
        self.probe.drain_tap()
        self.assertEqual(self.probe.tap_counts, {0: 1, 1: 0, 2: 1})


if __name__ == "__main__":
    unittest.main()

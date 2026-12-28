#!/usr/bin/env python3
"""Read-only sensor delivery boundary probe. No device writes beyond the
optional read-only tap, and no serial numbers or raw reports logged.

Compares report counts and timing at each pipeline boundary once per second:

  usb     /sys/.../urbnum deltas: USB requests toward the receiver. Incoming
          interrupt reports and outgoing control/output requests share this
          counter, so treat deltas as an upper bound for sensor reports.
  tap     optional (--tap): an independent read-only hidraw reader counting
          kernel-delivered reports per channel. The kernel queues at most 63
          reports (~235 ms at 265 Hz) per open hidraw and silently drops the
          rest, so a stalled reader loses reports here with no error.
  reader  katwalk-reader thread schedstat: CPU, runqueue wait and timeslices.
  state   /tmp/katwalk/state.json sensor_rate_hz / motion_rate_hz: the rates
          the controller itself measured from decoded reports.

Healthy delivery satisfies usb ≈ 3 * sensor_rate ≈ motion + status overhead;
a boundary that falls behind the previous one localises the loss.
"""

import argparse
import json
import os
import pathlib
import select
import signal
import sys
import time

RECEIVER_PIDS = {"2f37", "3f37", "3f12"}
VENDOR = "c4f4"
MOTION_REPORT = 0x30
_STOP = False


def _request_stop(*_):
    global _STOP
    _STOP = True


def find_receiver(proc, hid, lock):
    """Return (reader_task, usb_device, hidraw_name) for the UI lock holder's
    receiver, or None. Mirrors ReceiverProbe's binding rules."""
    try:
        inode = str(lock.stat().st_ino)
    except OSError:
        return None
    for line in (proc / "locks").read_text().splitlines():
        fields = line.split()
        if (len(fields) < 6 or fields[1] != "FLOCK" or fields[3] != "WRITE"
                or fields[5].split(":")[-1] != inode or not fields[4].isdigit()):
            continue
        process = proc / fields[4]
        try:
            if process.stat().st_uid != os.getuid():
                continue
            reader = next((path.parent for path in (process / "task").glob("*/comm")
                           if path.read_text().strip() == "katwalk-reader"), None)
            if reader is None:
                continue
            for fd in (process / "fd").iterdir():
                try:
                    device = fd.readlink()
                except OSError:
                    continue
                if not device.match("/dev/hidraw[0-9]*"):
                    continue
                usb = (hid / device.name / "device").resolve(strict=True).parent.parent
                if ((usb / "idVendor").read_text().strip() != VENDOR
                        or (usb / "idProduct").read_text().strip() not in RECEIVER_PIDS):
                    continue
                return reader, usb, device.name
        except OSError:
            continue
    return None


class BoundaryProbe:
    """Per-interval boundary counters. All paths are injectable for tests."""

    def __init__(self, proc=pathlib.Path("/proc"), hid=pathlib.Path("/sys/class/hidraw"),
                 config=None, state=None):
        self.proc = proc
        self.hid = hid
        self.lock = (config or pathlib.Path(os.getenv("XDG_CONFIG_HOME") or
                                            pathlib.Path.home() / ".config")) / "katwalk/ui.lock"
        self.state = state or pathlib.Path("/tmp/katwalk/state.json")
        self.binding = None
        self.previous = None
        self.next_at = 0.0

    def _identity(self):
        found = find_receiver(self.proc, self.hid, self.lock)
        if found is None:
            return None
        reader, usb, name = found
        try:
            return (reader, usb, (usb / "devnum").read_text(), name)
        except OSError:
            return None

    def _counters(self, identity):
        reader, usb, _, _ = identity
        counters = {"usb_requests": int((usb / "urbnum").read_text())}
        try:
            cpu, wait, slices = map(int, (reader / "schedstat").read_text().split())
            counters.update(reader_cpu_ns=cpu, reader_runqueue_ns=wait,
                            reader_timeslices=slices)
        except (OSError, ValueError):
            pass  # Optional on kernels without scheduling statistics.
        return counters

    def _state_rates(self):
        try:
            snapshot = json.loads(self.state.read_bytes())
        except (OSError, ValueError):
            return None
        rates = snapshot.get("sensor_rate_hz")
        motion = snapshot.get("motion_rate_hz")
        if not isinstance(rates, list) or len(rates) != 3 or not isinstance(motion, int):
            return None
        return {"rates": rates, "motion": motion, "status": snapshot.get("status")}

    def sample(self, now):
        """Emit one row per call throttled to one second, or None when it is
        too early. Identity changes resync without a spurious delta."""
        if now < self.next_at:
            return None
        self.next_at = now + 1.0
        previous, self.previous = self.previous, None
        identity = self._identity()
        if identity is None:
            self.binding = None
            self.next_at = now + 5.0
            return {"available": False}
        self.binding = identity
        counters = self._counters(identity)
        row = {"available": True}
        if previous is not None and previous[1] == identity:
            row["interval_s"] = round(now - previous[0], 3)
            row["usb_requests"] = counters["usb_requests"] - previous[2]["usb_requests"]
            for key in ("reader_cpu_ns", "reader_runqueue_ns", "reader_timeslices"):
                if key in counters and key in previous[2]:
                    row[key] = counters[key] - previous[2][key]
        elif previous is not None:
            self.next_at = now + 5.0  # Rebinding just happened; settle first.
        self.previous = (now, identity, counters)
        states = self._state_rates()
        if states is not None:
            row["state"] = states
        return row


def drain_tap(fd, counts):
    """Move everything pending from a nonblocking hidraw fd into counts."""
    while True:
        ready, _, _ = select.select([fd], [], [], 0)
        if not ready:
            return
        try:
            report = os.read(fd, 4096)
        except BlockingIOError:
            return
        if not report:
            return
        if (len(report) >= 7 and report[:3] == b"\x1f\x55\xaa"
                and report[5] == MOTION_REPORT and report[6] in counts):
            counts[report[6]] += 1


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--duration", type=float, default=60.0)
    parser.add_argument("--tap", action="store_true",
                        help="also count reports through a read-only hidraw tap")
    parser.add_argument("--output", help="append JSONL here instead of stdout")
    args = parser.parse_args()

    probe = BoundaryProbe()
    signal.signal(signal.SIGTERM, _request_stop)
    signal.signal(signal.SIGINT, _request_stop)

    tap_fd = None
    tap_counts = {0: 0, 1: 0, 2: 0}
    out = open(args.output, "a", buffering=1) if args.output else sys.stdout
    try:
        deadline = time.monotonic() + args.duration
        while time.monotonic() < deadline and not _STOP:
            time.sleep(0.2)
            row = probe.sample(time.monotonic())
            if row is None:
                continue
            if args.tap:
                if tap_fd is None and probe.binding is not None:
                    try:
                        tap_fd = os.open(f"/dev/{probe.binding[3]}",
                                         os.O_RDONLY | os.O_NONBLOCK)
                    except OSError:
                        tap_fd = None
                if tap_fd is not None:
                    drain_tap(tap_fd, tap_counts)
                    row["tap"] = dict(tap_counts)
                    tap_counts = {0: 0, 1: 0, 2: 0}
            print(json.dumps(row), file=out, flush=True)
    finally:
        if tap_fd is not None:
            os.close(tap_fd)


if __name__ == "__main__":
    main()
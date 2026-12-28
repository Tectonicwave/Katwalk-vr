#!/usr/bin/env python3
"""Read-only VR movement recorder. No countdown, synthetic input or automatic stop."""

import argparse
import datetime
import fcntl
import json
import os
import pathlib
import select
import signal
import struct
import time


POLL_HZ = 100
POLL_INTERVAL_SECONDS = 1 / POLL_HZ
REPORT_INTERVAL_SECONDS = 15
MOTION_REPORT = 0x30
POSE_YAW_OFFSET_BYTES = 160  # KatPoses.hmd_yaw_deg, after the three pose slots
INPUT_FRAME_FORMAT = "<ffII"
POSE_HEADER_FORMAT = "<II"
POSE_YAW_FORMAT = "<f"
OUTPUT_ACK_FORMAT = "<IIIff"


class ReceiverProbe:
    """Read a kernel-side delivery proxy and reader scheduling once per second.

    urbnum includes control/status and output requests too. Compare its trend
    with sensor_rate_hz, never treat the difference as a packet loss count.
    No HID device is opened and no serial number or raw report is logged.
    """

    def __init__(self, proc=pathlib.Path("/proc"), hid=pathlib.Path("/sys/class/hidraw"),
                 config=None):
        self.proc = proc
        self.hid = hid
        self.lock = (config or pathlib.Path(os.getenv("XDG_CONFIG_HOME") or
                                            pathlib.Path.home() / ".config")) / "katwalk/ui.lock"
        self.binding = None
        self.previous = None
        self.next_at = 0.0
        self.tap_fd = None
        self.tap_counts = {0: 0, 1: 0, 2: 0}

    def _find_receiver(self):
        # Match the UI lock holder, then the receiver actually open in that
        # process. Cache the binding to avoid repeated process-wide scans.
        inode = str(self.lock.stat().st_ino)
        for line in (self.proc / "locks").read_text().splitlines():
            fields = line.split()
            if (len(fields) < 6 or fields[1] != "FLOCK" or fields[3] != "WRITE"
                    or fields[5].split(":")[-1] != inode or not fields[4].isdigit()):
                continue
            process = self.proc / fields[4]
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
                usb = (self.hid / device.name / "device").resolve(strict=True).parent.parent
                if ((usb / "idVendor").read_text().strip() != "c4f4"
                        or (usb / "idProduct").read_text().strip() not in {"2f37", "3f12"}):
                    continue
                return reader, fd, device, usb
        return None

    def _counters(self):
        if self.binding is None:
            self.binding = self._find_receiver()
            if self.binding is None:
                return None
        reader, fd, device, usb = self.binding
        if fd.readlink() != device or (reader / "comm").read_text().strip() != "katwalk-reader":
            return None
        identity = (reader, usb, (usb / "devnum").read_text())
        counters = {"usb_requests": int((usb / "urbnum").read_text())}
        try:
            cpu, wait, _ = map(int, (reader / "schedstat").read_text().split())
            counters.update(reader_cpu_ns=cpu, reader_runqueue_ns=wait)
        except (OSError, ValueError):
            pass  # Optional on kernels without scheduling statistics.
        return identity, counters

    def sample(self, now):
        if now < self.next_at:
            return None
        self.next_at = now + 1.0
        previous, self.previous = self.previous, None
        try:
            result = self._counters()
        except (OSError, ValueError):
            result = None
        if result is None:
            self.binding = None
            self.next_at = now + 5.0
            return {"available": False}
        identity, counters = result
        self.previous = (now, identity, counters)
        if previous is None or previous[1] != identity:
            return {"available": True}
        delta = {k: v - previous[2][k] for k, v in counters.items() if k in previous[2]}
        if min(delta.values()) < 0:
            return {"available": True}
        return {"available": True, "interval_s": now - previous[0], **delta}

    def open_tap(self):
        """Open a second read-only hidraw stream purely to count kernel-delivered
        motion reports per channel. Never writes to the device; the app's own
        reader keeps its independent queue, so this cannot steal its reports."""
        if self.tap_fd is not None or self.binding is None:
            return
        try:
            self.tap_fd = os.open(str(self.binding[2]), os.O_RDONLY | os.O_NONBLOCK)
        except OSError:
            self.tap_fd = None

    def drain_tap(self):
        """Move everything pending on the tap into per-channel counts. Called every
        poll so the kernel's ~63-report hidraw queue never silently overflows."""
        if self.tap_fd is None:
            return
        while True:
            ready, _, _ = select.select([self.tap_fd], [], [], 0)
            if not ready:
                return
            try:
                report = os.read(self.tap_fd, 4096)
            except OSError:
                return
            if not report:
                return
            if (len(report) >= 7 and report[:3] == b"\x1f\x55\xaa"
                    and report[5] == MOTION_REPORT and report[6] in self.tap_counts):
                self.tap_counts[report[6]] += 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--appid",
        default="any",
        help="Steam app ID to label as the target, or any for all games (default)",
    )
    parser.add_argument("--state-dir", type=pathlib.Path, default=pathlib.Path("/tmp/katwalk"))
    parser.add_argument(
        "--output-dir",
        type=pathlib.Path,
        default=pathlib.Path(__file__).resolve().parents[2] / "captures/live-game",
    )
    args = parser.parse_args()
    args.output_dir.mkdir(parents=True, exist_ok=True)
    state_directory = args.state_dir
    stopping = False

    def stop(*_):
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGINT, stop)
    signal.signal(signal.SIGTERM, stop)

    with (args.output_dir / ".record.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            parser.exit(1, "A movement recording is already running.\n")

        name = datetime.datetime.now().strftime("%Y%m%d-%H%M%S-%f")
        path = args.output_dir / f"vr-{name}.jsonl"
        receiver = ReceiverProbe()
        receiver.sample(time.monotonic())  # Discover outside the 100 Hz loop.
        start = time.monotonic()
        next_at = start
        last_report = start
        sample_count = moving_count = error_count = 0
        last_game = None
        state_keys = (
            "connected", "status", "speed", "heading", "direction", "footL", "footR",
            "groundedL", "groundedR", "sensor_rate_hz", "motion_rate_hz", "output_rate_hz",
            "movement_expiries", "receiver_restarts", "sprinting", "moving", "stick", "recenter_seq", "cal_offset", "cal_hmd_offset", "hmd_yaw",
            "game_appid", "game_name", "cadence_spm", "left_ready", "right_ready", "params",
            "battery", "left_battery", "right_battery", "battery_estimates",
        )
        print(f"Recording: {path}", flush=True)
        print(
            "No countdown or time limit. Launch your game and move naturally. Ctrl+C stops and saves.",
            flush=True,
        )

        with path.open("x", buffering=1) as recording:
            recording.write(
                json.dumps({
                    "event": "start",
                    "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
                    "appid_filter": args.appid,
                    "poll_hz": POLL_HZ,
                }) + "\n"
            )
            while not stopping:
                now = time.monotonic()
                row = {"t": round(now - start, 6)}
                try:
                    state = json.loads((state_directory / "state.json").read_bytes())
                    row["state"] = {key: state.get(key) for key in state_keys}
                    row["state_mtime_ns"] = (state_directory / "state.json").stat().st_mtime_ns
                    game = state.get("game_appid")
                    if game != last_game:
                        print(
                            f"Game: {state.get('game_name') or game or 'none detected'}",
                            flush=True,
                        )
                        last_game = game

                    row["target_game"] = bool(
                        game and (args.appid == "any" or str(game) == args.appid)
                    )
                    moving_count += bool(state.get("moving"))
                except (OSError, ValueError, TypeError) as exc:
                    row["state_error"] = str(exc)
                    error_count += 1

                for filename, frame_format in (("input", INPUT_FRAME_FORMAT),):
                    try:
                        row[filename] = struct.unpack(
                            frame_format, (state_directory / filename).read_bytes()
                        )
                        row[filename + "_mtime_ns"] = (
                            state_directory / filename
                        ).stat().st_mtime_ns
                    except (OSError, struct.error) as exc:
                        row[filename + "_error"] = str(exc)

                row["poses"] = {}
                for filename in ("poses_openvr", "poses"):
                    try:
                        pose_bytes = (state_directory / filename).read_bytes()
                        sequence, pose_valid = struct.unpack_from(POSE_HEADER_FORMAT, pose_bytes)
                        row["poses"][filename] = [
                            sequence,
                            pose_valid,
                            struct.unpack_from(POSE_YAW_FORMAT, pose_bytes, POSE_YAW_OFFSET_BYTES)[0],
                            (state_directory / filename).stat().st_mtime_ns,
                        ]
                    except (OSError, struct.error):
                        pass

                row["acks"] = []
                for ack_file in state_directory.glob("output-*"):
                    try:
                        row["acks"].append([
                            ack_file.name,
                            *struct.unpack(OUTPUT_ACK_FORMAT, ack_file.read_bytes()),
                            ack_file.stat().st_mtime_ns,
                        ])
                    except (OSError, struct.error):
                        pass

                diagnostic = receiver.sample(now)
                receiver.open_tap()
                receiver.drain_tap()
                if diagnostic is not None:
                    if receiver.tap_fd is not None:
                        diagnostic["tap"] = dict(receiver.tap_counts)
                        receiver.tap_counts = {0: 0, 1: 0, 2: 0}
                    row["receiver"] = diagnostic
                recording.write(json.dumps(row, separators=(",", ":")) + "\n")
                sample_count += 1
                if now - last_report >= REPORT_INTERVAL_SECONDS:
                    print(
                        f"Recording: {sample_count} samples, {moving_count} moving, {error_count} state errors",
                        flush=True,
                    )
                    last_report = now

                next_at += POLL_INTERVAL_SECONDS
                if next_at < time.monotonic():
                    next_at = time.monotonic()
                time.sleep(max(0, next_at - time.monotonic()))

            recording.write(
                json.dumps({
                    "event": "stop",
                    "t": time.monotonic() - start,
                    "samples": sample_count,
                    "moving": moving_count,
                    "state_errors": error_count,
                }) + "\n"
            )

        print(f"Saved {sample_count} samples: {path}", flush=True)


if __name__ == "__main__":
    main()

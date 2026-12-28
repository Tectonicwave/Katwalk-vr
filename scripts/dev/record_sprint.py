#!/usr/bin/env python3
"""Passive C2+ sprint recorder. See record_sprint.md for signal definitions."""

import argparse
import collections
import csv
import datetime
import json
import math
import os
from pathlib import Path
import select
import signal
import struct
import sys
import time
from contextlib import ExitStack

MAGIC = bytes.fromhex("1f55aa")
ROLES = {1: "body", 2: "left", 3: "right"}
FEET = ("left", "right")
NS = 1_000_000_000
# Four nominal C2 report periods, rounded up to the runtime's 50 ms fallback.
GAP_NS = 50_000_000
DEFAULT_ROOT = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config") / "katwalk" / "recordings" / "sprints"


def receiver():
    found = []
    for entry in Path("/sys/class/hidraw").glob("hidraw*"):
        try:
            info = (entry / "device/uevent").read_text()
        except FileNotFoundError:
            continue
        if any(line.startswith("HID_ID=") and line.lower().endswith(":0000c4f4:00002f37")
               for line in info.splitlines()):
            found.append(Path("/dev") / entry.name)
    if len(found) != 1:
        raise RuntimeError(f"Expected one C2+ 2F37 receiver, found {len(found)}.")
    return found[0]


def decode(packet, roles):
    """Preserve unknowns. Status packets, never channel order, establish identity."""
    start = packet.find(MAGIC)
    if start < 0 or len(packet) - start < 8:
        return {"kind": "invalid"}
    b = packet[start:]
    channel = b[6]
    row = {"channel": channel, "kind": "other"}
    if channel > 2:
        return row
    if b[5] == 0x32:
        role = ROLES.get(b[7]) if len(b) >= 12 else None
        before = roles.copy()
        roles.pop(channel, None)
        if role:
            for other, old in list(roles.items()):
                if old == role:
                    del roles[other]
            roles[channel] = role
            row.update(battery_byte=b[10], firmware=b[11], charge_bit=b[8] & 1)
        row.update(kind="status", role=role, mapping_changed=roles != before)
    elif b[5] == 0x30:
        role = roles.get(channel)
        row.update(kind="motion", role=role)
        if role == "body" and len(b) >= 15:
            row["q14_wxyz"] = struct.unpack_from("<4h", b, 7)
        elif role in FEET:
            row.update(mode=b[7], optical="unknown")
            if len(b) >= 25:
                dx, dy = struct.unpack_from("<hh", b, 21)
                metadata = struct.unpack_from("<h", b, 9)[0]
                idle = b[9:11] == b"\x4e\x20" or metadata == 0x4e20
                quality = b[26] if len(b) >= 27 else None
                row.update(dx=dx, dy=dy, metadata=metadata, idle_marker=idle, quality=quality)
                if b[7] == 1 and quality is not None:
                    row["optical"] = "absent" if idle else "low_quality" if quality < 25 else "present"
    return row


def ref(row):
    return {"id": row["id"], "t_ns": row["t_ns"]}


def interval(a, b):
    return {"start": ref(a), "end": ref(b), "duration_ns": b["t_ns"] - a["t_ns"]}


class Travel:
    def __init__(self):
        self.x = self.y = self.n = 0
        self.path = 0.0

    def add(self, row):
        self.x += row["dx"]
        self.y += row["dy"]
        self.path += math.hypot(row["dx"], row["dy"])
        self.n += 1

    def fields(self):
        return dict(dx_counts=self.x, dy_counts=self.y, path_counts=self.path,
                    net_counts=math.hypot(self.x, self.y), admitted_samples=self.n)


class Foot:
    def __init__(self):
        self.last = self.present = self.on = self.off = None
        self.phase = None
        self.velocity = None
        self.cycle = Travel()
        self.total = Travel()
        self.strides = 0


COLUMNS = "id t_ns dt_ns channel mode dx dy metadata idle_marker quality optical estimated_contact previous_id speed_counts_s vx_counts_s vy_counts_s acceleration_counts_s2 ax_counts_s2 ay_counts_s2 cumulative_dx cumulative_dy cumulative_path".split()


class Analysis:
    def __init__(self, event, writers):
        self.event = event
        self.writers = writers
        self.feet = {side: Foot() for side in FEET}
        self.both = self.step = self.previous_stride = None
        self.counts = collections.Counter()
        self.gaps = collections.Counter()

    def phase_end(self, side, end, incomplete):
        foot = self.feet[side]
        if foot.phase is not None:
            start_known = foot.on is not None if foot.present else foot.off is not None
            self.event("stance" if foot.present else "optical_absence", side=side,
                       **interval(foot.phase, end), truncated=incomplete or not start_known)
            foot.phase = None

    def interrupt(self, side, row, reason):
        foot = self.feet[side]
        self.event("break", side=side, reason=reason, at=ref(row),
                   previous=ref(foot.last) if foot.last else None)
        if self.both:
            self.end_both()
        self.phase_end(side, foot.last, True)
        if foot.on:
            self.event("partial_stride", side=side, **interval(foot.on, foot.last),
                       reason=reason, **foot.cycle.fields())
        foot.last = foot.velocity = foot.present = foot.on = foot.off = None
        self.both = self.step = self.previous_stride = None

    def onset(self, side, row):
        foot = self.feet[side]
        alternating = self.step and self.step["role"] != side
        if alternating and row["t_ns"] > self.step["t_ns"]:
            span = interval(self.step, row)
            self.event("step", from_side=self.step["role"], to_side=side, **span,
                       cadence_spm=60 * NS / span["duration_ns"])
        else:
            self.previous_stride = None
        self.step = row
        if foot.on and foot.off:
            span = interval(foot.on, row)
            stride = dict(side=side, **span, **foot.cycle.fields(),
                          stance_ns=foot.off["t_ns"] - foot.on["t_ns"],
                          optical_absence_ns=row["t_ns"] - foot.off["t_ns"],
                          off=ref(foot.off), stride_hz=NS / span["duration_ns"])
            foot.strides += 1
            self.event("stride", **stride)
            prev = self.previous_stride
            # Only overlapping, alternating cycles form a comparable pair.
            if prev and prev["side"] != side and prev["start"]["id"] < foot.on["id"] < prev["end"]["id"]:
                pair = {side: stride, prev["side"]: prev}
                delta = {k: pair["left"][k] - pair["right"][k] for k in
                         ("duration_ns", "stance_ns", "optical_absence_ns", "path_counts",
                          "net_counts", "dx_counts", "dy_counts", "stride_hz")}
                self.event("left_minus_right", at=ref(row), differences=delta,
                           cycles={s: [v["start"], v["end"]] for s, v in pair.items()})
            self.previous_stride = stride
        foot.on, foot.off, foot.cycle = row, None, Travel()

    def observe(self, row):
        if row.get("mapping_changed"):
            for side in FEET:
                self.interrupt(side, row, "receiver mapping changed")
        if row["kind"] != "motion" or not row.get("role"):
            return
        side = row["role"]
        self.counts[side] += 1
        if side not in FEET:
            return
        foot = self.feet[side]
        now = row["t_ns"]
        for name, state in self.feet.items():
            if state.last and now - state.last["t_ns"] > GAP_NS:
                self.gaps[name] += 1
                self.interrupt(name, row, "report gap")
        prev = foot.last
        record = row.copy()
        if row["optical"] == "unknown":
            self.interrupt(side, row, "unknown optical state")
            self.writers[side].writerow(record)
            return
        # A threshold crossing estimates contact. It cannot establish flight.
        present = row["optical"] == "present"
        record["estimated_contact"] = int(present)
        if prev:
            dt = now - prev["t_ns"]
            record.update(dt_ns=dt, previous_id=prev["id"])
            if dt <= 0:
                self.interrupt(side, row, "non-increasing timestamp")
                prev = None
        if foot.present != present:
            self.event("contact", side=side, at=ref(row), optical=row["optical"],
                       previous_contact=foot.present, estimated_contact=present,
                       previous=ref(prev) if prev else None)
            self.phase_end(side, row, False)
            if foot.present is not None:
                if present:
                    self.onset(side, row)
                else:
                    foot.off = row
            foot.phase = row
            foot.present = present
        both = all(x.present is False for x in self.feet.values())
        if both and not self.both:
            self.both = row
            self.both_partial = prev is None
        elif not both and self.both:
            self.event("both_optically_off", **interval(self.both, row), truncated=self.both_partial)
            self.both = None
        if present:
            foot.total.add(row)
            if foot.on:
                foot.cycle.add(row)
        # No speed across a tracking boundary. Differences of interval
        # velocities are timed at the midpoints of the two intervals.
        if present and prev and prev["optical"] == "present":
            vx, vy = row["dx"] * NS / dt, row["dy"] * NS / dt
            speed = math.hypot(vx, vy)
            record.update(speed_counts_s=speed, vx_counts_s=vx, vy_counts_s=vy)
            if foot.velocity:
                px, py, ps, old_dt = foot.velocity
                scale = 2 * NS / (dt + old_dt)
                record.update(ax_counts_s2=(vx-px)*scale, ay_counts_s2=(vy-py)*scale,
                              acceleration_counts_s2=(speed-ps)*scale)
            foot.velocity = vx, vy, speed, dt
        else:
            foot.velocity = None
        foot.last = row
        record.update(cumulative_dx=foot.total.x, cumulative_dy=foot.total.y,
                      cumulative_path=foot.total.path)
        self.writers[side].writerow(record)

    def finish(self):
        for side, foot in self.feet.items():
            self.phase_end(side, foot.last, True)
            if foot.on:
                self.event("partial_stride", side=side, **interval(foot.on, foot.last),
                           reason="recording ended", **foot.cycle.fields())
        if self.both:
            self.end_both()

    def end_both(self):
        end = min((f.last for f in self.feet.values()), key=lambda x: x["t_ns"])
        if end["t_ns"] < self.both["t_ns"]:
            end = self.both
        self.event("both_optically_off", **interval(self.both, end), truncated=True)
        self.both = None


def write_json(path, obj):
    path.write_text(json.dumps(obj, indent=2) + "\n")


def analyse(directory):
    session = json.loads((directory / "session.json").read_text())
    roles = {int(k): v for k, v in session["channels_at_start"].items()}
    n = 0
    with ExitStack() as stack:
        def create(name):
            return stack.enter_context((directory / name).open("w", newline=""))

        writers = {}
        for side in FEET:
            writers[side] = csv.DictWriter(create(side + ".csv"), COLUMNS, extrasaction="ignore")
            writers[side].writeheader()
        events = create("events.jsonl")
        decoded = create("samples.jsonl")

        def emit(kind, **details):
            events.write(json.dumps(dict(event=kind, **details)) + "\n")

        analysis = Analysis(emit, writers)
        with (directory / "raw.jsonl").open() as source:
            for line in source:
                raw = json.loads(line)
                packet = bytes.fromhex(raw.pop("hex"))
                raw.update(decode(packet, roles))
                decoded.write(json.dumps(raw) + "\n")
                analysis.observe(raw)
                n += 1
        analysis.finish()
    seconds = session["duration_ns"] / NS
    summary = dict(reports=n, duration_s=seconds, motion_reports=dict(analysis.counts),
                   delivered_hz={s: count / seconds for s, count in analysis.counts.items() if seconds},
                   gaps=dict(analysis.gaps), feet={side: dict(strides=f.strides, **f.total.fields())
                                                   for side, f in analysis.feet.items()})
    write_json(directory / "summary.json", summary)
    return summary


def read_report(fd):
    packet = os.read(fd, 4096)
    stamp = time.monotonic_ns()
    if not packet:
        raise OSError("Receiver disconnected")
    return stamp, packet


def arm(fd):
    roles = {}
    recent = {}
    last_notice = time.monotonic()
    print("Identifying body and both shoes. Keep the receiver streaming.", flush=True)
    while True:
        if select.select([fd], [], [], 1)[0]:
            stamp, packet = read_report(fd)
            row = decode(packet, roles)
            if row.get("mapping_changed"):
                recent.clear()
            if row["kind"] == "motion" and row.get("role"):
                recent[row["role"]] = stamp
            if len(recent) == 3 and stamp - min(recent.values()) <= GAP_NS:
                return roles
        if time.monotonic() - last_notice >= 10:
            print("Waiting for receiver status and live reports. Connect KatWalk and wake both shoes.",
                  flush=True)
            last_notice = time.monotonic()


def record(fd, control, root, device):
    roles = arm(fd)
    print("Ready. Press Enter to start your sprint recording.", flush=True)
    # Drain the tap while waiting so pre-start reports cannot accumulate.
    while True:
        ready = select.select([control, fd], [], [])[0]
        if control in ready:
            key = os.read(control, 1)
            if not key:
                return None
            if key == b"\n":
                break
            continue
        _, packet = read_report(fd)
        decode(packet, roles)
    if set(roles.values()) != set(ROLES.values()):
        raise RuntimeError("Channel assignment changed before start. Restart the recorder.")
    start_wall = datetime.datetime.now().astimezone()
    directory = root / start_wall.strftime("sprint-%Y%m%d-%H%M%S-%f")
    directory.mkdir(mode=0o700, parents=True)
    session = dict(start_local=start_wall.isoformat(), receiver=str(device), channels_at_start=roles,
                   clock="host monotonic read completion, nanoseconds since start",
                   gap_ns=GAP_NS, quality_min=25, format_version=1,
                   interpretation="Optical contact proxy only. Absence does not prove flight. "
                                  "Displacement is in sensor counts, not physical stride length.")
    print(f"Saving in {directory}", flush=True)
    reason = "Enter"
    count = 0
    with (directory / "raw.jsonl").open("x", buffering=65536) as output:
        start = session["start_monotonic_ns"] = time.monotonic_ns()
        session["start_unix_ns"] = time.time_ns()
        write_json(directory / "session.json", session)
        print("Recording sprint. Press Enter again to stop.", flush=True)
        try:
            while True:
                ready = select.select([control, fd], [], [])[0]
                if control in ready:
                    key = os.read(control, 1)
                    if not key:
                        reason = "input closed"
                        break
                    if key == b"\n":
                        break
                    continue
                stamp, packet = read_report(fd)
                count += 1
                output.write('{"id":%d,"t_ns":%d,"hex":"%s"}\n' %
                             (count, stamp-start, packet.hex()))
                if count % 256 == 0:
                    output.flush()
        except KeyboardInterrupt:
            reason = "interrupted"
        except OSError as exc:
            reason = str(exc)
        finally:
            session.update(duration_ns=time.monotonic_ns()-start, stop_reason=reason, reports=count)
            write_json(directory / "session.json", session)
    return directory


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output-dir", type=Path, default=DEFAULT_ROOT)
    args = parser.parse_args()
    os.umask(0o077)

    def stop(*_):
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, stop)
    try:
        node = receiver()
        fd = os.open(node, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        try:
            directory = record(fd, sys.stdin.fileno(), args.output_dir, node)
        finally:
            os.close(fd)
        if directory is None:
            return 0
        print("Stopped. Calculating measurements…", flush=True)
        summary = analyse(directory)
        print(f"Saved {summary['reports']} reports in {directory}")
        for side in FEET:
            print(f"{side}: {summary['motion_reports'].get(side, 0)} reports, "
                  f"{summary['feet'][side]['strides']} complete estimated stride cycles")
        reason = json.loads((directory / 'session.json').read_text())['stop_reason']
        if reason != "Enter":
            print(f"Capture ended early ({reason}).", file=sys.stderr)
            return 1
        if any(not summary["motion_reports"].get(s) for s in FEET):
            print("Incomplete capture. One or both shoes had no reports.", file=sys.stderr)
            return 1
        return 0
    except KeyboardInterrupt:
        return 130
    except (RuntimeError, OSError, ValueError) as exc:
        parser.exit(1, f"Recorder error: {exc}\n")


if __name__ == "__main__":
    sys.exit(main())

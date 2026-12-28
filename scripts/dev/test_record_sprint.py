import csv
import json
from pathlib import Path
import struct
import tempfile
import unittest

import record_sprint as rec


def shoe(channel, dx=0, dy=0, quality=50, idle=False):
    packet = bytearray(32)
    packet[:3] = rec.MAGIC
    packet[5:8] = bytes([0x30, channel, 1])
    if idle:
        packet[9:11] = bytes.fromhex("4e20")
    struct.pack_into("<hh", packet, 21, dx, dy)
    packet[26] = quality
    return bytes(packet)


def status(channel, role):
    return rec.MAGIC + bytes([0, 0, 0x32, channel, role]) + bytes(24)


class SprintRecorderTests(unittest.TestCase):
    def test_roles_follow_status_not_packet_order(self):
        roles = {}
        self.assertIsNone(rec.decode(shoe(0), roles)["role"])
        rec.decode(status(2, 2), roles)
        rec.decode(status(0, 3), roles)
        self.assertEqual(rec.decode(b"\0" + shoe(0), roles)["role"], "right")
        rec.decode(status(0, 2), roles)
        self.assertEqual(roles, {0: "left"})
        self.assertEqual(rec.decode(shoe(0, -13, -21), roles)["dx"], -13)
        self.assertEqual(rec.decode(shoe(0, quality=24), roles)["optical"], "low_quality")
        self.assertEqual(rec.decode(shoe(0, idle=True), roles)["optical"], "absent")
        self.assertEqual(rec.decode(shoe(0)[:25], roles)["optical"], "unknown")

    def replay(self, packets):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            rec.write_json(root / "session.json", dict(channels_at_start={1:"left", 2:"right"},
                                                      duration_ns=rec.NS))
            rows = [dict(id=i, t_ns=ms*1_000_000, hex=p.hex())
                    for i, (ms, p) in enumerate(packets, 1)]
            path = root / "raw.jsonl"
            path.write_text("".join(json.dumps(r)+"\n" for r in rows))
            self.summary = rec.analyse(root)
            self.assertEqual(rows, list(map(json.loads, path.read_text().splitlines())))
            self.assertEqual(len(rows), len((root / "samples.jsonl").read_text().splitlines()))
            self.events = list(map(json.loads, (root / "events.jsonl").read_text().splitlines()))
            self.feet = {s: list(csv.DictReader((root / (s+".csv")).read_text().splitlines()))
                         for s in rec.FEET}

    def events_of(self, kind):
        return [e for e in self.events if e["event"] == kind]

    def test_asymmetric_complete_strides_with_realistic_timing(self):
        packets = []
        for t in range(0, 1030, 10):
            left = 10 <= t < 260 or 710 <= t < 950
            right = 350 <= t < 670 or t >= 1010
            packets.extend([(t, shoe(1, 3, 4, idle=not left)),
                            (t+2, shoe(2, -2, 0, idle=not right))])
        self.replay(packets)
        left, right = self.events_of("stride")
        self.assertEqual((left["side"], right["side"]), ("left", "right"))
        self.assertEqual(left["duration_ns"], 700_000_000)
        self.assertEqual(right["duration_ns"], 660_000_000)
        self.assertEqual(left["stance_ns"], 250_000_000)
        self.assertEqual(left["optical_absence_ns"], 450_000_000)
        self.assertAlmostEqual(left["stride_hz"], 1/.70)
        self.assertEqual(left["path_counts"], 125)
        self.assertEqual(right["dx_counts"], -64)
        self.assertEqual(left["start"]["id"], 3)
        self.assertEqual(left["end"]["id"], 143)
        pair, = self.events_of("left_minus_right")
        self.assertEqual(pair["differences"]["duration_ns"], 40_000_000)
        self.assertEqual(pair["differences"]["path_counts"], 61)
        self.assertEqual(len(self.events_of("step")), 3)
        self.assertAlmostEqual(self.events_of("step")[0]["cadence_spm"], 60/.342)
        self.assertIn(92_000_000, [x["duration_ns"] for x in self.events_of("both_optically_off")])
        # Initial absences have no observed start. The final left absence
        # has no observed end. Only two complete swings are measurable.
        absences = self.events_of("optical_absence")
        self.assertEqual(len(absences), 5)
        self.assertEqual(sum(not x["truncated"] for x in absences), 2)
        self.assertEqual(len(self.events_of("partial_stride")), 2)

    def test_derivatives_use_same_foot_and_measured_intervals(self):
        self.replay([(0, shoe(1)), (2, shoe(2, 1000)), (10, shoe(1, 3, 4)),
                     (12, shoe(2, 999)), (30, shoe(1, 12, 16))])
        last = self.feet["left"][-1]
        self.assertEqual(float(last["speed_counts_s"]), 1000)
        self.assertAlmostEqual(float(last["acceleration_counts_s2"]), 500/.015)
        self.assertEqual(last["previous_id"], "3")
        self.assertEqual(self.summary["feet"]["left"]["path_counts"], 25)

    def test_gaps_and_remapping_never_bridge_strides(self):
        self.replay([(0, shoe(1, idle=True)), (10, shoe(1, 1)), (20, shoe(1, idle=True)),
                     (120, shoe(1, 3)), (130, shoe(1, idle=True)), (138, status(1, 3)),
                     (140, shoe(1, 5)), (141, b"bad"), (142, shoe(2))])
        self.assertFalse(self.events_of("stride"))
        self.assertFalse(self.events_of("step"))
        self.assertEqual(self.summary["gaps"]["left"], 1)
        self.assertEqual(self.feet["left"][3]["speed_counts_s"], "")
        self.assertEqual(self.feet["right"][0]["id"], "7")
        self.assertEqual(len(self.feet["right"]), 1)


if __name__ == "__main__":
    unittest.main()

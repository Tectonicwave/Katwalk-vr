from dataclasses import replace
import fcntl
import math
import os
from pathlib import Path
import stat
import struct
import tempfile
import unittest
from unittest.mock import patch

from hud import Action, Mode, State
import transport as t

PLACEMENT = t.Placement(True, t.Anchor.VIEW, 0.5)
PIXELS = bytes((7, 19, 42, 255)) * (512 * 304)


class Files(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.directory = Path(self.tmp.name)
        self.path = self.directory / "frame"

    def write_raw(self, path, data):
        path.write_bytes(data)
        path.chmod(0o600)

    def test_wire_offsets_round_trip_and_sequence(self):
        self.assertIsNone(t.read_frame(self.directory, "frame"))
        self.assertEqual(t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS), 1)
        raw = self.path.read_bytes()
        self.assertEqual(len(raw), 622668)
        self.assertEqual(struct.unpack_from("<5I", raw), (1, 512, 304, 1, 3))
        self.assertEqual(struct.unpack_from("<f", raw, 20)[0], 0.5)
        self.assertEqual(struct.unpack_from("<12f", raw, 24), t.IDENTITY)
        self.assertEqual(struct.unpack_from("<I", raw, 72)[0], 1)
        self.assertEqual(raw[76:], PIXELS)
        self.assertEqual(t.read_frame(self.directory, "frame"), t.Frame(1, PLACEMENT, PIXELS))
        self.assertEqual(stat.S_IMODE(self.path.stat().st_mode), 0o600)
        self.assertEqual(t.publish_frame(self.directory, "frame", replace(PLACEMENT, visible=False), PIXELS), 2)
        self.assertFalse(t.read_frame(self.directory, "frame").placement.visible)

    def test_start_first_end_last_and_interrupted_recovery(self):
        t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS)
        writes = []
        original = t._write_all

        def inspect(fd, payload, offset):
            writes.append(offset)
            original(fd, payload, offset)
            if offset != 72:
                self.assertEqual(struct.unpack("<I", os.pread(fd, 4, 0))[0], 2)
                self.assertEqual(struct.unpack("<I", os.pread(fd, 4, 72))[0], 1)

        with patch.object(t, "_write_all", side_effect=inspect):
            t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS)
        self.assertEqual(writes, [0, 4, 76, 72])

        def fail(fd, payload, offset):
            if offset == 76:
                raise OSError("simulated interruption")
            original(fd, payload, offset)

        with patch.object(t, "_write_all", side_effect=fail):
            with self.assertRaises(OSError):
                t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS)
        self.assertIsNone(t.read_frame(self.directory, "frame"))
        self.assertEqual(t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS), 4)
        self.assertEqual(t.read_frame(self.directory, "frame").seq, 4)

    def test_wrap_and_skip_old_end(self):
        raw = bytearray(t._header(0xFFFFFFFF, PLACEMENT) + PIXELS)
        self.write_raw(self.path, raw)
        self.assertEqual(t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS), 1)
        struct.pack_into("<I", raw, 72, 1)
        self.write_raw(self.path, raw)
        self.assertEqual(t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS), 2)

    def test_reader_rechecks_start_after_payload_and_respects_lock(self):
        t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS)
        original = t._read_exact

        def interrupt(fd, count, offset):
            result = original(fd, count, offset)
            if offset == 76:
                # Deliberately emulate a non-cooperating writer beginning an update.
                with self.path.open("r+b") as file:
                    file.write(struct.pack("<I", 2))
            return result

        with patch.object(t, "_read_exact", side_effect=interrupt):
            self.assertIsNone(t.read_frame(self.directory, "frame"))
        with self.path.open("r+b") as file:
            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
            with self.assertRaises(BlockingIOError):
                t.read_frame(self.directory, "frame")
            with self.assertRaises(BlockingIOError):
                t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS)

    def test_invalid_wire_metadata_and_size(self):
        raw = bytearray(t._header(1, PLACEMENT) + PIXELS)
        for offset, value in ((4, 511), (8, 305), (12, 2), (16, 4)):
            changed = raw.copy()
            struct.pack_into("<I", changed, offset, value)
            self.write_raw(self.path, changed)
            with self.assertRaises(ValueError):
                t.read_frame(self.directory, "frame")
        changed = raw.copy()
        struct.pack_into("<f", changed, 20, math.nan)
        self.write_raw(self.path, changed)
        with self.assertRaises(ValueError):
            t.read_frame(self.directory, "frame")
        self.write_raw(self.path, raw[:-1])
        with self.assertRaises(ValueError):
            t.read_frame(self.directory, "frame")
        self.write_raw(self.path, b"\x01\x00\x00\x00")
        self.assertIsNone(t.read_frame(self.directory, "frame"))

    def test_bad_placement_rejected_before_creating_file(self):
        reflection = (-1., *t.IDENTITY[1:])
        shear = (1., 0.2, *t.IDENTITY[2:])
        for invalid in (
            replace(PLACEMENT, width_m=0),
            replace(PLACEMENT, width_m=1e100),
            replace(PLACEMENT, width_m=1e-100),
            replace(PLACEMENT, transform=reflection),
            replace(PLACEMENT, transform=shear),
            replace(PLACEMENT, transform=(math.nan, *t.IDENTITY[1:])),
            replace(PLACEMENT, visible=2),
            replace(PLACEMENT, anchor=9),
        ):
            with self.assertRaises(ValueError):
                t.publish_frame(self.directory, "frame", invalid, PIXELS)
            self.assertFalse(self.path.exists())
        with self.assertRaises(ValueError):
            t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS[:-1])

    def test_unsafe_paths_and_files_do_not_change_targets(self):
        other = self.directory / "other"
        self.write_raw(other, b"untouched")
        self.path.symlink_to(other)
        for operation in (
            lambda: t.read_frame(self.directory, "frame"),
            lambda: t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS),
        ):
            with self.assertRaises((t.UnsafePath, OSError)):
                operation()
        self.path.unlink()
        os.link(other, self.path)
        with self.assertRaises(t.UnsafePath):
            t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS)
        self.path.unlink()
        self.assertEqual(other.read_bytes(), b"untouched")
        os.mkfifo(self.path, 0o600)
        with self.assertRaises(t.UnsafePath):
            t.read_frame(self.directory, "frame")
        self.path.unlink()
        self.write_raw(self.path, b"")
        self.path.chmod(0o644)
        with self.assertRaises(t.UnsafePath):
            t.publish_frame(self.directory, "frame", PLACEMENT, PIXELS)
        for name in ("../frame", "/frame", ".", ""):
            with self.assertRaises(t.UnsafePath):
                t.publish_frame(self.directory, name, PLACEMENT, PIXELS)
        self.directory.chmod(0o755)
        with self.assertRaises(t.UnsafePath):
            t.read_frame(self.directory, "frame")
        self.directory.chmod(0o700)
        sub = self.directory / "sub"
        sub.mkdir(mode=0o700)
        alias = self.directory / "alias"
        alias.symlink_to(sub, target_is_directory=True)
        with self.assertRaises((t.UnsafePath, OSError)):
            t.publish_frame(alias, "frame", PLACEMENT, PIXELS)
        self.assertFalse((sub / "frame").exists())

    def test_interaction_roundtrip_atomic_replacement_and_unsafe_target(self):
        record = t.Interaction(1, t.Event.DOWN, t.Button.TRIGGER, 20, 230, True)
        self.assertIsNone(t.read_interaction(self.directory, "input"))
        t.publish_interaction(self.directory, "input", record)
        path = self.directory / "input"
        self.assertEqual(path.read_bytes(), struct.pack("<IIIffI", 1, 1, 0, 20., 230., 1))
        self.assertEqual(t.read_interaction(self.directory, "input"), record)
        with self.assertRaises(ValueError):
            t.publish_interaction(self.directory, "input", record)
        with patch.object(t, "_write_all", side_effect=OSError("interruption")):
            with self.assertRaises(OSError):
                t.publish_interaction(self.directory, "input", replace(record, seq=2))
        self.assertEqual(t.read_interaction(self.directory, "input"), record)
        self.assertEqual(list(self.directory.iterdir()), [path])
        t.publish_interaction(self.directory, "input", replace(record, seq=2))
        self.assertEqual(t.read_interaction(self.directory, "input").seq, 2)
        path.unlink()
        path.symlink_to(self.directory / "missing")
        with self.assertRaises(t.UnsafePath):
            t.publish_interaction(self.directory, "input", replace(record, seq=3))
        with self.assertRaises(t.UnsafePath):
            t.read_interaction(self.directory, "input")


class Events(unittest.TestCase):
    def setUp(self):
        self.gate = t.InteractionGate()
        self.state = State(mode=Mode.READY)

    def consume(self, seq, event=t.Event.DOWN, button=t.Button.TRIGGER, on=True, x=20, y=230):
        return self.gate.consume(self.state, t.Interaction(seq, event, button, x, y, on))

    def test_fresh_down_only_per_button_and_release_off_panel(self):
        self.assertIs(self.consume(1), Action.SPEED_DOWN)
        self.assertIsNone(self.consume(1))
        self.assertIsNone(self.consume(2))
        self.assertIsNone(self.consume(3, t.Event.MOVE))
        self.assertIs(self.consume(4, button=t.Button.GRIP), Action.SPEED_DOWN)
        self.assertIsNone(self.consume(5, t.Event.UP, on=False))
        self.assertIsNone(self.consume(4, t.Event.UP, button=t.Button.GRIP))
        self.assertIs(self.consume(6), Action.SPEED_DOWN)
        self.assertIsNone(self.consume(7, button=t.Button.GRIP))

    def test_off_panel_and_disabled_down_are_latched(self):
        self.assertIsNone(self.consume(1, on=False))
        self.assertIsNone(self.consume(2))
        self.consume(3, t.Event.UP)
        self.state = replace(self.state, locked=True)
        self.assertIsNone(self.consume(4))
        self.state = replace(self.state, locked=False)
        self.assertIsNone(self.consume(5))
        self.consume(6, t.Event.UP)
        self.assertIs(self.consume(7), Action.SPEED_DOWN)

    def test_wrap_and_out_of_order_events(self):
        self.assertIs(self.consume(0xFFFFFFFE), Action.SPEED_DOWN)
        self.consume(0xFFFFFFFF, t.Event.UP)
        self.assertIs(self.consume(1), Action.SPEED_DOWN)
        self.assertIsNone(self.consume(0xFFFFFFFF, t.Event.UP))
        self.assertIsNone(self.consume(2))
        self.consume(3, t.Event.UP)
        self.assertIs(self.consume(4), Action.SPEED_DOWN)

    def test_existing_down_can_be_baselined_without_replaying(self):
        baseline = t.Interaction(10, t.Event.DOWN, t.Button.TRIGGER, 20, 230, True)
        self.gate = t.InteractionGate(baseline=baseline)
        self.assertIsNone(self.consume(10))
        self.assertIsNone(self.consume(11))
        self.assertIsNone(self.consume(12, t.Event.UP))
        self.assertIs(self.consume(13), Action.SPEED_DOWN)

    def test_decode_invalid_records(self):
        for fields in (
            (0, 1, 0, 20., 230., 1),
            (1, 3, 0, 20., 230., 1),
            (1, 1, 2, 20., 230., 1),
            (1, 1, 0, math.nan, 230., 1),
            (1, 1, 0, 20., math.inf, 1),
            (1, 1, 0, 20., 230., 2),
        ):
            with self.assertRaises(ValueError):
                t.decode_interaction(struct.pack("<IIIffI", *fields))
        with self.assertRaises(ValueError):
            t.decode_interaction(bytes(23))


if __name__ == "__main__":
    unittest.main()

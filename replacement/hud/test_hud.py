from dataclasses import replace
import math
import os
import unittest

from hud import (
    Action, HEIGHT, Mode, Page, Sensor, SensorStatus, State, WIDTH,
    buttons, hit_test, render,
)

FONT = os.environ.get("HUD_TEST_FONT", "Noto Sans")
READY = State(
    mode=Mode.READY,
    heading_deg=35,
    speed_mps=1.25,
    cadence_spm=110,
    left=Sensor(SensorStatus.ONLINE, 82, 60),
    right=Sensor(SensorStatus.ONLINE, 73, 59),
    direction=Sensor(SensorStatus.STALE, 91, 50),
    speed_gain=1.0,
    deadzone_percent=12,
    distance_m=3.5,
)


def frame(state):
    return render(state, font_family=FONT)


def pixel(image, x, y):
    offset = (y * WIDTH + x) * 4
    return tuple(image[offset:offset + 4])


class RenderTests(unittest.TestCase):
    def test_frame_contract_and_determinism(self):
        image = frame(READY)
        self.assertEqual((WIDTH, HEIGHT), (512, 304))
        self.assertEqual(len(image), 512 * 304 * 4)
        self.assertEqual(image[3::4], bytes([255]) * (512 * 304))
        self.assertEqual(image, frame(READY))
        # Distinguishes RGB byte order and row placement from native ARGB.
        r, g, b, a = pixel(image, 0, 0)
        self.assertLess(r, g)
        self.assertLess(g, b)
        self.assertEqual(a, 255)
        self.assertNotEqual(pixel(image, 16, 52), pixel(image, 0, 0))

    def test_modes_and_navigation_have_distinct_frames(self):
        images = {
            frame(READY),
            frame(replace(READY, mode=Mode.CALIBRATING)),
            frame(replace(READY, mode=Mode.DISCONNECTED)),
            frame(replace(READY, locked=True)),
            frame(replace(READY, page=Page.DEVICES)),
            frame(replace(READY, page=Page.SETTINGS)),
        }
        self.assertEqual(len(images), 6)

    def test_tabs_change_body_not_only_navigation(self):
        def body(state):
            return frame(state)[48 * WIDTH * 4:178 * WIDTH * 4]

        motion, devices, settings = (replace(READY, page=page) for page in Page)
        self.assertEqual(len({body(motion), body(devices), body(settings)}), 3)
        self.assertEqual(body(devices), body(replace(devices, heading_deg=180, speed_mps=2)))
        self.assertNotEqual(body(devices), body(replace(devices, left=Sensor())))
        self.assertEqual(body(settings), body(replace(settings, left=Sensor(), heading_deg=180)))
        self.assertNotEqual(body(settings), body(replace(settings, locked=True)))
        for page in Page:
            state = replace(READY, page=page)
            self.assertEqual([(b.action, b.bounds) for b in buttons(state)],
                             [(b.action, b.bounds) for b in buttons(READY)])
            for b in buttons(state):
                self.assertIs(hit_test(state, b.bounds.x, b.bounds.y), b.action)

    def test_disconnected_suppresses_retained_sensor_and_motion_data(self):
        disconnected = replace(READY, mode=Mode.DISCONNECTED)
        empty = replace(disconnected, heading_deg=None, speed_mps=None,
                        cadence_spm=None, left=Sensor(), right=Sensor(), direction=Sensor())
        self.assertEqual(frame(disconnected), frame(empty))

    def test_calibration_hides_speed_and_cadence_but_not_heading(self):
        state = replace(READY, mode=Mode.CALIBRATING)
        self.assertEqual(frame(state), frame(replace(state, speed_mps=None, cadence_spm=None)))
        self.assertNotEqual(frame(state), frame(replace(state, heading_deg=None)))

    def test_invalid_measurements_and_stale_sensor_payload_are_ignored(self):
        dirty = replace(READY, heading_deg=math.inf, speed_mps=-1, cadence_spm=math.nan,
                        left=Sensor(SensorStatus.ONLINE, 101, -2),
                        direction=Sensor(SensorStatus.STALE, 99, 80),
                        deadzone_percent=101, speed_gain=-1, distance_m=math.nan)
        clean = replace(dirty, heading_deg=None, speed_mps=None, cadence_spm=None,
                        left=Sensor(SensorStatus.ONLINE), direction=Sensor(SensorStatus.STALE),
                        deadzone_percent=None, speed_gain=None, distance_m=None)
        self.assertEqual(frame(dirty), frame(clean))

    def test_heading_wrap_and_telemetry_changes(self):
        self.assertEqual(frame(READY), frame(replace(READY, heading_deg=395)))
        self.assertEqual(frame(READY), frame(replace(READY, heading_deg=-325)))
        for changed in (
            replace(READY, heading_deg=125),
            replace(READY, speed_mps=2.75),
            replace(READY, cadence_spm=180),
            replace(READY, left=Sensor(SensorStatus.ONLINE, 20, 25)),
            replace(READY, direction=Sensor(SensorStatus.ONLINE, 91, 50)),
        ):
            self.assertNotEqual(frame(READY), frame(changed))

    def test_missing_font_argument_rejected(self):
        with self.assertRaises(ValueError):
            render(READY, font_family=" ")


class InteractionTests(unittest.TestCase):
    def test_explicit_centers_and_half_open_bounds(self):
        expected = {
            Action.SPEED_DOWN: (19, 220, 25, 25),
            Action.SPEED_UP: (96, 220, 25, 25),
            Action.DEADZONE_DOWN: (143, 220, 25, 25),
            Action.DEADZONE_UP: (220, 220, 25, 25),
            Action.DISTANCE_DOWN: (267, 220, 25, 25),
            Action.DISTANCE_UP: (344, 220, 25, 25),
            Action.TOGGLE_LOCK: (391, 220, 102, 25),
            Action.NAV_MOTION: (12, 264, 160, 28),
            Action.NAV_DEVICES: (176, 264, 160, 28),
            Action.NAV_SETTINGS: (340, 264, 160, 28),
        }
        self.assertEqual({b.action: (b.bounds.x, b.bounds.y, b.bounds.w, b.bounds.h)
                          for b in buttons(READY)}, expected)
        for action, (x, y, w, h) in expected.items():
            with self.subTest(action=action):
                self.assertEqual(hit_test(READY, x, y), action)
                self.assertEqual(hit_test(READY, x + w - 1, y + h - 1), action)
                self.assertEqual(hit_test(READY, x + w / 2, y + h / 2), action)
                for px, py in ((x - 1, y), (x, y - 1), (x + w, y), (x, y + h)):
                    self.assertIsNone(hit_test(READY, px, py))

    def test_no_overlapping_or_out_of_frame_buttons(self):
        controls = buttons(READY)
        occupied = set()
        for button in controls:
            box = button.bounds
            for y in range(box.y, box.y + box.h):
                for x in range(box.x, box.x + box.w):
                    self.assertTrue(0 <= x < WIDTH and 0 <= y < HEIGHT)
                    self.assertNotIn((x, y), occupied)
                    occupied.add((x, y))
        for x, y in ((0, 0), (511, 303), (512, 304), (-1, 220), (math.nan, 220)):
            self.assertIsNone(hit_test(READY, x, y))

    def test_locked_and_unavailable_actions(self):
        locked = replace(READY, locked=True)
        for b in buttons(READY):
            x, y = b.bounds.x, b.bounds.y
            if b.action.name.startswith("NAV_"):
                self.assertEqual(hit_test(locked, x, y), b.action)
                for mode in (Mode.CALIBRATING, Mode.DISCONNECTED):
                    self.assertEqual(hit_test(replace(READY, mode=mode), x, y), b.action)
            else:
                expected = Action.TOGGLE_LOCK if b.action is Action.TOGGLE_LOCK else None
                self.assertEqual(hit_test(locked, x, y), expected)
                for mode in (Mode.CALIBRATING, Mode.DISCONNECTED):
                    self.assertIsNone(hit_test(replace(READY, mode=mode), x, y))
        self.assertFalse(READY.locked)


if __name__ == "__main__":
    unittest.main()

"""Standalone 512 x 304 opaque RGBA8 dashboard. No IO or control side effects."""
from dataclasses import dataclass
from enum import Enum, auto
import math
import sys

import cairo

WIDTH, HEIGHT = 512, 304
BG = (0.055, 0.075, 0.10)
PANEL = (0.092, 0.12, 0.15)
EDGE = (0.18, 0.23, 0.27)
TEXT = (0.90, 0.93, 0.94)
MUTED = (0.59, 0.66, 0.70)
ACCENT = (0.39, 0.84, 0.75)
AMBER = (0.94, 0.72, 0.38)
ALERT = (0.96, 0.46, 0.44)
DISABLED = (0.37, 0.43, 0.47)


class Mode(Enum):
    READY = auto()
    CALIBRATING = auto()
    DISCONNECTED = auto()


class SensorStatus(Enum):
    ONLINE = auto()
    STALE = auto()
    OFFLINE = auto()


class Page(Enum):
    MOTION = auto()
    DEVICES = auto()
    SETTINGS = auto()


class Action(Enum):
    SPEED_DOWN = auto()
    SPEED_UP = auto()
    DEADZONE_DOWN = auto()
    DEADZONE_UP = auto()
    DISTANCE_DOWN = auto()
    DISTANCE_UP = auto()
    TOGGLE_LOCK = auto()
    NAV_MOTION = auto()
    NAV_DEVICES = auto()
    NAV_SETTINGS = auto()


@dataclass(frozen=True)
class Sensor:
    status: SensorStatus = SensorStatus.OFFLINE
    battery_percent: float | None = None
    rate_hz: float | None = None


@dataclass(frozen=True)
class State:
    mode: Mode = Mode.DISCONNECTED
    heading_deg: float | None = None
    speed_mps: float | None = None
    cadence_spm: float | None = None
    left: Sensor = Sensor()
    right: Sensor = Sensor()
    direction: Sensor = Sensor()
    speed_gain: float | None = None
    deadzone_percent: float | None = None
    distance_m: float | None = None
    locked: bool = False
    page: Page = Page.MOTION


@dataclass(frozen=True)
class Rect:
    x: int
    y: int
    w: int
    h: int

    def contains(self, x: float, y: float) -> bool:
        return self.x <= x < self.x + self.w and self.y <= y < self.y + self.h


@dataclass(frozen=True)
class Button:
    action: Action
    bounds: Rect
    label: str
    enabled: bool
    selected: bool = False


# Shared layout for visual buttons and interaction.
CONTROL_X = (12, 136, 260, 384)
NAV_X = (12, 176, 340)
ADJUSTMENTS = (
    (Action.SPEED_DOWN, Action.SPEED_UP),
    (Action.DEADZONE_DOWN, Action.DEADZONE_UP),
    (Action.DISTANCE_DOWN, Action.DISTANCE_UP),
)
NAVIGATION = (
    (Action.NAV_MOTION, Page.MOTION, "Motion"),
    (Action.NAV_DEVICES, Page.DEVICES, "Devices"),
    (Action.NAV_SETTINGS, Page.SETTINGS, "Settings"),
)


def buttons(state: State) -> tuple[Button, ...]:
    ready = state.mode is Mode.READY
    editable = ready and not state.locked
    result = []
    for x, (down, up) in zip(CONTROL_X, ADJUSTMENTS):
        result.extend((
            Button(down, Rect(x + 7, 220, 25, 25), "-", editable),
            Button(up, Rect(x + 84, 220, 25, 25), "+", editable),
        ))
    result.append(Button(Action.TOGGLE_LOCK, Rect(391, 220, 102, 25),
                         "Unlock" if state.locked else "Lock", ready, state.locked))
    for x, (action, page, label) in zip(NAV_X, NAVIGATION):
        result.append(Button(action, Rect(x, 264, 160, 28), label, True, state.page is page))
    return tuple(result)


def hit_test(state: State, x: float, y: float) -> Action | None:
    """Top-left frame pixel coordinates; half-open bounds; disabled buttons ignored."""
    return next((b.action for b in buttons(state) if b.enabled and b.bounds.contains(x, y)), None)


def _finite(value: float | None) -> bool:
    return value is not None and math.isfinite(value)


def _number(value: float | None, decimals: int, maximum: float | None = None) -> str:
    if not _finite(value) or value < 0 or (maximum is not None and value > maximum):
        return "--"
    if value >= 10000:
        return f"{value:.2g}"
    return f"{value:.{decimals}f}"


def _heading(value: float | None) -> float | None:
    return value % 360.0 if _finite(value) else None


class _Canvas:
    def __init__(self, context: cairo.Context, font_family: str):
        self.ctx = context
        self.font_family = font_family

    def color(self, color):
        self.ctx.set_source_rgb(*color)

    def fill(self, rect: Rect, color):
        self.color(color)
        self.ctx.rectangle(rect.x, rect.y, rect.w, rect.h)
        self.ctx.fill()

    def panel(self, rect: Rect):
        self.fill(rect, PANEL)
        self.color(EDGE)
        self.ctx.set_line_width(1)
        self.ctx.rectangle(rect.x + 0.5, rect.y + 0.5, rect.w - 1, rect.h - 1)
        self.ctx.stroke()

    def text(self, value: str, x: float, y: float, size: float, color=TEXT,
             *, bold=False, center=False, max_width=None):
        ctx = self.ctx
        ctx.select_font_face(self.font_family, cairo.FONT_SLANT_NORMAL,
                             cairo.FONT_WEIGHT_BOLD if bold else cairo.FONT_WEIGHT_NORMAL)
        ctx.set_font_size(size)
        extents = ctx.text_extents(value)
        if max_width is not None and extents.width > max_width:
            ctx.set_font_size(size * max_width / extents.width)
            extents = ctx.text_extents(value)
        if center:
            x -= extents.x_bearing + extents.width / 2
        self.color(color)
        ctx.move_to(x, y)
        ctx.show_text(value)

    def line(self, x1, y1, x2, y2, color, width=1):
        self.color(color)
        self.ctx.set_line_width(width)
        self.ctx.move_to(x1, y1)
        self.ctx.line_to(x2, y2)
        self.ctx.stroke()

    def circle(self, x, y, radius, color, *, fill=False):
        self.color(color)
        self.ctx.set_line_width(1.5)
        self.ctx.arc(x, y, radius, 0, math.tau)
        if fill:
            self.ctx.fill()
        else:
            self.ctx.stroke()

    def button(self, button: Button):
        rect = button.bounds
        fill = (0.12, 0.25, 0.25) if button.selected and button.enabled else PANEL
        self.fill(rect, fill)
        color = (ACCENT if button.selected else MUTED) if button.enabled else DISABLED
        self.color(ACCENT if button.selected and button.enabled else EDGE)
        self.ctx.set_line_width(1)
        self.ctx.rectangle(rect.x + 0.5, rect.y + 0.5, rect.w - 1, rect.h - 1)
        self.ctx.stroke()
        self.text(button.label, rect.x + rect.w / 2, rect.y + rect.h / 2 + 4,
                  12, color, center=True, bold=button.selected, max_width=rect.w - 6)


def _draw_header(c: _Canvas, state: State):
    c.text("MOTION STATION", 12, 24, 17, bold=True)
    c.text("LOCAL TRACKING", 13, 39, 9, MUTED)
    label, color = {
        Mode.READY: ("READY", ACCENT),
        Mode.CALIBRATING: ("CALIBRATING", AMBER),
        Mode.DISCONNECTED: ("DISCONNECTED", ALERT),
    }[state.mode]
    c.panel(Rect(344, 12, 156, 26))
    c.circle(357, 25, 3.5, color, fill=True)
    c.text(label, 426, 29, 11, color, center=True, bold=True, max_width=130)


def _draw_motion(c: _Canvas, state: State):
    c.panel(Rect(12, 48, 244, 130))
    c.text("BODY HEADING", 24, 65, 10, MUTED, bold=True)
    heading = _heading(state.heading_deg) if state.mode is not Mode.DISCONNECTED else None
    cx, cy, radius = 72, 112, 32
    c.circle(cx, cy, radius, EDGE)
    for index in range(8):
        theta = index * math.tau / 8
        dx, dy = math.sin(theta), -math.cos(theta)
        c.line(cx + dx * (radius - 5), cy + dy * (radius - 5),
               cx + dx * radius, cy + dy * radius, MUTED if index == 0 else EDGE)
    if heading is not None:
        theta = math.radians(heading)
        dx, dy = math.sin(theta), -math.cos(theta)
        c.line(cx - dx * 9, cy - dy * 9, cx + dx * 24, cy + dy * 24, ACCENT, 2)
        c.color(ACCENT)
        c.ctx.move_to(cx + dx * 26, cy + dy * 26)
        c.ctx.line_to(cx + dx * 15 - dy * 5, cy + dy * 15 + dx * 5)
        c.ctx.line_to(cx + dx * 15 + dy * 5, cy + dy * 15 - dx * 5)
        c.ctx.close_path()
        c.ctx.fill()
    c.circle(cx, cy, 2, ACCENT if heading is not None else DISABLED, fill=True)
    label = "--" if heading is None else f"{round(heading) % 360:03d}°"
    c.text(label, cx, 164, 15, center=True, bold=True)

    c.line(120, 74, 120, 166, EDGE)
    active = state.mode is Mode.READY
    c.text("SPEED", 132, 83, 10, MUTED, bold=True)
    c.text(_number(state.speed_mps if active else None, 2), 132, 108, 23,
           bold=True, max_width=83)
    c.text("m/s", 232, 108, 10, MUTED, center=True)
    c.text("CADENCE", 132, 134, 10, MUTED, bold=True)
    c.text(_number(state.cadence_spm if active else None, 0), 132, 160, 23,
           bold=True, max_width=83)
    c.text("spm", 232, 160, 10, MUTED, center=True)


def _sensor_rows(state: State):
    for name, sensor in zip(("Left shoe", "Right shoe", "Direction"),
                            (state.left, state.right, state.direction)):
        status = sensor.status if state.mode is not Mode.DISCONNECTED else SensorStatus.OFFLINE
        label, color = {
            SensorStatus.ONLINE: ("Online", ACCENT),
            SensorStatus.STALE: ("Stale", AMBER),
            SensorStatus.OFFLINE: ("Offline", DISABLED),
        }[status]
        online = status is SensorStatus.ONLINE
        battery = _number(sensor.battery_percent if online else None, 0, 100)
        rate = _number(sensor.rate_hz if online else None, 0)
        yield name, label, color, battery, rate


def _draw_sensors(c: _Canvas, state: State):
    c.panel(Rect(266, 48, 234, 130))
    c.text("SENSORS", 278, 65, 10, MUTED, bold=True)
    c.text("BATTERY", 420, 65, 9, MUTED, center=True)
    c.text("RATE", 475, 65, 9, MUTED, center=True)
    for y, (name, label, color, battery, rate) in zip((88, 124, 160), _sensor_rows(state)):
        c.circle(281, y - 4, 3, color, fill=True)
        c.text(name, 290, y, 12, bold=True, max_width=96)
        c.text(label, 290, y + 12, 9, color)
        c.text(battery + "%" if battery != "--" else battery, 420, y + 4, 12, center=True, max_width=47)
        c.text(rate + " Hz" if rate != "--" else rate, 475, y + 4, 11, center=True, max_width=45)
        if y != 160:
            c.line(278, y + 17, 488, y + 17, EDGE)


def _draw_devices(c: _Canvas, state: State):
    c.panel(Rect(12, 48, 488, 130))
    c.text("DEVICE STATUS", 24, 65, 10, MUTED, bold=True)
    c.text("LINK", 184, 65, 9, MUTED)
    c.text("BATTERY", 323, 65, 9, MUTED, center=True)
    c.text("REPORT RATE", 447, 65, 9, MUTED, center=True)
    for y, (name, label, color, battery, rate) in zip((90, 126, 162), _sensor_rows(state)):
        c.circle(29, y - 4, 4, color, fill=True)
        c.text(name, 42, y, 14, bold=True)
        c.text(label, 184, y, 12, color)
        c.text(battery + "%" if battery != "--" else battery, 323, y - 3,
               12, center=True)
        c.fill(Rect(277, y + 4, 92, 4), EDGE)
        if battery != "--":
            c.fill(Rect(277, y + 4, round(92 * float(battery) / 100), 4), color)
        c.text(rate + " Hz" if rate != "--" else rate, 447, y, 13,
               center=True, max_width=88)
        if y != 162:
            c.line(24, y + 15, 488, y + 15, EDGE)


def _draw_settings(c: _Canvas, state: State):
    c.panel(Rect(12, 48, 488, 130))
    c.text("CONTROL SETTINGS", 24, 65, 10, MUTED, bold=True)
    for y, label, detail in (
        (88, "Speed gain", "Scale movement intent"),
        (112, "Deadzone", "Suppress small input"),
        (136, "Distance", "Distance setting in metres"),
    ):
        c.text(label, 24, y, 13, bold=True)
        c.text(detail, 184, y, 12, MUTED)
    c.line(24, 145, 488, 145, EDGE)
    if state.mode is not Mode.READY:
        label, color = "Adjustments unavailable while tracking is not ready", AMBER
    elif state.locked:
        label, color = "Input locked - unlock below to adjust", AMBER
    else:
        label, color = "Adjust using the controls below", ACCENT
    c.text(label, 24, 165, 12, color, max_width=464)


def _draw_controls(c: _Canvas, state: State):
    values = (
        ("SPEED GAIN", _number(state.speed_gain, 2)),
        ("DEADZONE %", _number(state.deadzone_percent, 0, 100)),
        ("DISTANCE m", _number(state.distance_m, 1)),
        ("INPUT LOCK", ""),
    )
    for x, (label, value) in zip(CONTROL_X, values):
        c.panel(Rect(x, 186, 116, 68))
        c.text(label, x + 58, 205, 10, MUTED, center=True, bold=True, max_width=104)
        c.text(value, x + 58, 237, 12, center=True, bold=True, max_width=46)
    for button in buttons(state):
        c.button(button)


def render(state: State, *, font_family: str) -> bytes:
    """Return tightly packed, top-down, straight RGBA8 bytes; alpha always 255.

    font_family is supplied by the caller and resolved by the installed Cairo
    font backend. The caller owns font selection and availability.
    """
    if not font_family.strip():
        raise ValueError("font_family must be supplied")
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, WIDTH, HEIGHT)
    canvas = _Canvas(cairo.Context(surface), font_family)
    canvas.color(BG)
    canvas.ctx.paint()
    _draw_header(canvas, state)
    if state.page is Page.MOTION:
        _draw_motion(canvas, state)
        _draw_sensors(canvas, state)
    elif state.page is Page.DEVICES:
        _draw_devices(canvas, state)
    elif state.page is Page.SETTINGS:
        _draw_settings(canvas, state)
    _draw_controls(canvas, state)
    surface.flush()
    data = memoryview(surface.get_data()).cast("B")
    rgba = bytearray(WIDTH * HEIGHT * 4)
    # Cairo ARGB32 uses native-endian premultiplied channels. All drawing is
    # over an opaque base, so premultiplied and straight RGB are identical.
    channels = (2, 1, 0, 3) if sys.byteorder == "little" else (1, 2, 3, 0)
    stride = surface.get_stride()
    for row in range(HEIGHT):
        src = data[row * stride:row * stride + WIDTH * 4]
        offset = row * WIDTH * 4
        for dst_channel, src_channel in enumerate(channels):
            rgba[offset + dst_channel:offset + WIDTH * 4:4] = src[src_channel::4].tobytes()
    return bytes(rgba)

"""Linux file transport for the supplied HUD wire contract; no live paths."""
from contextlib import contextmanager
from dataclasses import dataclass
from enum import IntEnum
import errno
import fcntl
import math
import os
import secrets
import stat
import struct

from hud import Action, State, WIDTH, HEIGHT, hit_test

HEADER = struct.Struct("<5If12fI")
INPUT = struct.Struct("<IIIffI")
U32 = struct.Struct("<I")
PIXEL_BYTES = WIDTH * HEIGHT * 4
FRAME_BYTES = HEADER.size + PIXEL_BYTES
END_OFFSET = HEADER.size - U32.size
MASK = 0xFFFFFFFF
ROTATION_TOLERANCE = 1e-4
IDENTITY = (1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.)


class UnsafePath(ValueError):
    """Path is not a private directory or safe regular file."""


class Anchor(IntEnum):
    OFF = 0
    LEFT_GRIP = 1
    RIGHT_GRIP = 2
    VIEW = 3


class Event(IntEnum):
    MOVE = 0
    DOWN = 1
    UP = 2


class Button(IntEnum):
    TRIGGER = 0
    GRIP = 1


@dataclass(frozen=True)
class Placement:
    visible: bool
    anchor: Anchor
    width_m: float
    transform: tuple[float, ...] = IDENTITY


@dataclass(frozen=True)
class Frame:
    seq: int
    placement: Placement
    pixels: bytes


@dataclass(frozen=True)
class Interaction:
    seq: int
    event: Event
    button: Button
    x: float
    y: float
    on_panel: bool


def _sequence(value: int) -> bool:
    return type(value) is int and 0 < value <= MASK


def _newer(value: int, previous: int) -> bool:
    return 0 < ((value - previous) & MASK) < 0x80000000


def _advance(start: int, end: int) -> int:
    value = (start + 1) & MASK
    while value == 0 or value == end:
        value = (value + 1) & MASK
    return value


def _validate_placement(p: Placement):
    if type(p.visible) is not bool or not isinstance(p.anchor, Anchor):
        raise ValueError("invalid visibility or anchor")
    if not math.isfinite(p.width_m) or p.width_m <= 0:
        raise ValueError("width must be finite and positive")
    if len(p.transform) != 12 or not all(math.isfinite(v) for v in p.transform):
        raise ValueError("invalid transform")
    rows = [p.transform[i:i + 3] for i in (0, 4, 8)]
    for i, a in enumerate(rows):
        for j, b in enumerate(rows):
            expected = 1.0 if i == j else 0.0
            if abs(sum(x * y for x, y in zip(a, b)) - expected) > ROTATION_TOLERANCE:
                raise ValueError("rotation is not orthonormal")
    a, b, c = rows
    det = (a[0] * (b[1] * c[2] - b[2] * c[1])
           - a[1] * (b[0] * c[2] - b[2] * c[0])
           + a[2] * (b[0] * c[1] - b[1] * c[0]))
    if abs(det - 1.0) > ROTATION_TOLERANCE:
        raise ValueError("rotation must be proper")


def _header(seq: int, placement: Placement) -> bytes:
    _validate_placement(placement)
    try:
        raw = HEADER.pack(seq, WIDTH, HEIGHT, int(placement.visible), int(placement.anchor),
                          placement.width_m, *placement.transform, seq)
    except (OverflowError, struct.error) as exc:
        raise ValueError("placement cannot be represented as float32") from exc
    # Validate the actual transmitted float32 values, not only the input doubles.
    _decode_header(raw)
    return raw


def _decode_header(raw: bytes) -> tuple[int, Placement]:
    start, width, height, visible, anchor, width_m, *tail = HEADER.unpack(raw)
    if not _sequence(start) or start != tail[-1]:
        raise ValueError("incomplete frame")
    if (width, height) != (WIDTH, HEIGHT) or visible not in (0, 1):
        raise ValueError("invalid frame dimensions or visibility")
    placement = Placement(bool(visible), Anchor(anchor), width_m, tuple(tail[:-1]))
    _validate_placement(placement)
    return start, placement


def _read_exact(fd: int, count: int, offset: int) -> bytes:
    result = bytearray()
    while len(result) < count:
        chunk = os.pread(fd, count - len(result), offset + len(result))
        if not chunk:
            break
        result.extend(chunk)
    return bytes(result)


def _write_all(fd: int, data: bytes, offset: int):
    remaining = memoryview(data)
    while remaining:
        written = os.pwrite(fd, remaining, offset)
        if written <= 0:
            raise OSError("short positional write")
        remaining = remaining[written:]
        offset += written


def _marker(fd: int, offset: int) -> int:
    raw = _read_exact(fd, U32.size, offset)
    return U32.unpack(raw)[0] if len(raw) == U32.size else 0


def _safe_file(info):
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
            or stat.S_IMODE(info.st_mode) != 0o600 or info.st_nlink != 1):
        raise UnsafePath("expected a single-link owner-only (0600) regular file")


@contextmanager
def _private_directory(path):
    # Resolve each component relative to an already-open descriptor; do not
    # canonicalize through symlinks or accept relative paths/traversal.
    path = os.fspath(path)
    if not isinstance(path, str) or not path.startswith("/"):
        raise UnsafePath("directory must be an absolute path")
    parts = path[1:].split("/")
    if any(part in ("", ".", "..") for part in parts):
        raise UnsafePath("directory must not contain empty or traversal components")
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
    fd = os.open("/", flags)
    try:
        for part in parts:
            next_fd = os.open(part, flags, dir_fd=fd)
            os.close(fd)
            fd = next_fd
        info = os.fstat(fd)
        if info.st_uid != os.geteuid() or stat.S_IMODE(info.st_mode) != 0o700:
            raise UnsafePath("directory must be owned by caller with mode 0700")
        yield fd
    finally:
        os.close(fd)


def _validate_name(name):
    if not isinstance(name, str) or name in ("", ".", "..") or "/" in name or "\x00" in name:
        raise UnsafePath("file name must be one path component")


@contextmanager
def _open_file(directory, name, *, write=False, atomic_read=False):
    _validate_name(name)
    with _private_directory(directory) as dfd:
        flags = os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC
        flags |= os.O_RDWR if write else os.O_RDONLY
        try:
            before = os.stat(name, dir_fd=dfd, follow_symlinks=False)
        except FileNotFoundError:
            if not write:
                raise
            # No truncation or following a newly inserted link.
            fd = os.open(name, flags | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=dfd)
        else:
            _safe_file(before)
            fd = os.open(name, flags, dir_fd=dfd)
        try:
            info = os.fstat(fd)
            if atomic_read and info.st_nlink == 0:
                raise BlockingIOError(errno.EAGAIN, "interaction replaced during open")
            _safe_file(info)
            named = os.stat(name, dir_fd=dfd, follow_symlinks=False)
            _safe_file(named)
            if (info.st_dev, info.st_ino) != (named.st_dev, named.st_ino):
                if atomic_read:
                    raise BlockingIOError(errno.EAGAIN, "interaction replaced during open")
                raise UnsafePath("file changed during open")
            # Nonblocking locks: no hidden waiting. Other cooperative users can retry.
            fcntl.flock(fd, (fcntl.LOCK_EX if write else fcntl.LOCK_SH) | fcntl.LOCK_NB)
            yield fd
        finally:
            os.close(fd)


def publish_frame(directory, name: str, placement: Placement, pixels: bytes) -> int:
    """Publish to a private file, start marker first and end marker last."""
    if not isinstance(pixels, bytes) or len(pixels) != PIXEL_BYTES:
        raise ValueError("expected exact immutable RGBA8 payload")
    _header(1, placement)  # Reject bad metadata before touching the filesystem.
    with _open_file(directory, name, write=True) as fd:
        size = os.fstat(fd).st_size
        if size not in (0, U32.size, FRAME_BYTES):
            raise ValueError("unexpected existing frame size")
        start = _marker(fd, 0)
        end = _marker(fd, END_OFFSET)
        seq = _advance(start or end, end)
        header = _header(seq, placement)
        _write_all(fd, header[:4], 0)
        # Preallocate only after the new start invalidates the previous frame.
        os.ftruncate(fd, FRAME_BYTES)
        _write_all(fd, header[4:END_OFFSET], 4)
        _write_all(fd, pixels, HEADER.size)
        _write_all(fd, header[END_OFFSET:], END_OFFSET)
        return seq


def read_frame(directory, name: str) -> Frame | None:
    """Return a complete validated frame, or None for incomplete/missing publication."""
    try:
        with _open_file(directory, name) as fd:
            size = os.fstat(fd).st_size
            if size in (0, U32.size):
                return None
            if size != FRAME_BYTES:
                raise ValueError("unexpected frame size")
            start = _marker(fd, 0)
            raw = _read_exact(fd, HEADER.size, 0)
            if len(raw) != HEADER.size or not start:
                return None
            if U32.unpack_from(raw, 0)[0] != start or U32.unpack_from(raw, END_OFFSET)[0] != start:
                return None
            pixels = _read_exact(fd, PIXEL_BYTES, HEADER.size)
            # Read end before start: a writer must change start before payload.
            if (len(pixels) != PIXEL_BYTES or _marker(fd, END_OFFSET) != start
                    or _marker(fd, 0) != start or os.fstat(fd).st_size != FRAME_BYTES):
                return None
            seq, placement = _decode_header(raw)
            return Frame(seq, placement, pixels)
    except FileNotFoundError:
        return None


def _validate_interaction(record: Interaction):
    if not _sequence(record.seq) or not isinstance(record.event, Event) or not isinstance(record.button, Button):
        raise ValueError("invalid interaction sequence, event or button")
    if type(record.on_panel) is not bool or not all(math.isfinite(v) for v in (record.x, record.y)):
        raise ValueError("invalid interaction coordinates or on_panel")


def encode_interaction(record: Interaction) -> bytes:
    _validate_interaction(record)
    try:
        raw = INPUT.pack(record.seq, int(record.event), int(record.button),
                         record.x, record.y, int(record.on_panel))
    except (OverflowError, struct.error) as exc:
        raise ValueError("coordinates cannot be represented as float32") from exc
    decode_interaction(raw)
    return raw


def decode_interaction(raw: bytes) -> Interaction:
    if len(raw) != INPUT.size:
        raise ValueError("interaction must be exactly 24 bytes")
    seq, event, button, x, y, on_panel = INPUT.unpack(raw)
    if on_panel not in (0, 1):
        raise ValueError("invalid on_panel")
    record = Interaction(seq, Event(event), Button(button), x, y, bool(on_panel))
    _validate_interaction(record)
    return record


def publish_interaction(directory, name: str, record: Interaction):
    """Single-producer publication by atomic rename of a complete private file."""
    raw = encode_interaction(record)
    _validate_name(name)
    with _private_directory(directory) as dfd:
        try:
            info = os.stat(name, dir_fd=dfd, follow_symlinks=False)
        except FileNotFoundError:
            pass
        else:
            _safe_file(info)
            fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC,
                         dir_fd=dfd)
            try:
                opened = os.fstat(fd)
                _safe_file(opened)
                if (opened.st_dev, opened.st_ino) != (info.st_dev, info.st_ino):
                    raise UnsafePath("interaction file changed during open")
                if opened.st_size != INPUT.size:
                    raise ValueError("unexpected interaction file size")
                seq = decode_interaction(_read_exact(fd, INPUT.size, 0)).seq
                if not _newer(record.seq, seq):
                    raise ValueError("interaction sequence must advance")
            finally:
                os.close(fd)
        temporary = ".interaction-" + secrets.token_hex(16)
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW |
                     os.O_CLOEXEC, 0o600, dir_fd=dfd)
        try:
            _safe_file(os.fstat(fd))
            _write_all(fd, raw, 0)
            os.replace(temporary, name, src_dir_fd=dfd, dst_dir_fd=dfd)
        finally:
            os.close(fd)
            try:
                os.unlink(temporary, dir_fd=dfd)
            except FileNotFoundError:
                pass


def read_interaction(directory, name: str) -> Interaction | None:
    """Read a stable record; producers must publish complete records atomically."""
    try:
        with _open_file(directory, name, atomic_read=True) as fd:
            size = os.fstat(fd).st_size
            if size == 0:
                return None
            if size != INPUT.size:
                raise ValueError("unexpected interaction file size")
            raw = _read_exact(fd, INPUT.size, 0)
            if raw != _read_exact(fd, INPUT.size, 0):
                return None
            return decode_interaction(raw)
    except FileNotFoundError:
        return None


class InteractionGate:
    """One proposed action per fresh button press, no direct settings changes."""

    def __init__(self, *, baseline: Interaction | None = None):
        self._last = None
        self._held = set()
        if baseline is not None:
            _validate_interaction(baseline)
            self._last = baseline.seq
            if baseline.event is Event.DOWN:
                self._held.add(baseline.button)

    def consume(self, state: State, record: Interaction) -> Action | None:
        _validate_interaction(record)
        if self._last is not None and not _newer(record.seq, self._last):
            return None
        self._last = record.seq
        if record.event is Event.UP:
            self._held.discard(record.button)
        elif record.event is Event.DOWN:
            if record.button in self._held:
                return None
            self._held.add(record.button)
            if record.on_panel:
                return hit_test(state, record.x, record.y)
        return None

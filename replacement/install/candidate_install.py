#!/usr/bin/env python3
"""User-scoped installer for the standalone replacement candidates."""
import argparse
import contextlib
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile

VR_FILES = (
    "driver.vrdrivermanifest",
    "bin/linux64/driver_stridebridge.so",
    "resources/input/treadmill_profile.json",
)
STATE = "stridebridge-candidate/install"
VR_ROOT = "stridebridge-candidate/openvr/stridebridge"
XR_ROOT = "openxr/1/api_layers"
XR_MANIFEST = XR_ROOT + "/implicit.d/stridebridge_candidate.json"
XR_LIBRARY = XR_ROOT + "/stridebridge-candidate/libopenxr_candidate.so"
VR_TARGETS = tuple(VR_ROOT + "/" + name for name in VR_FILES)
XR_TARGETS = (XR_LIBRARY, XR_MANIFEST)


class InstallError(Exception):
    pass


def fail(message):
    raise InstallError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def json_bytes(value):
    return (json.dumps(value, indent=2, sort_keys=True) + "\n").encode()


def parse_json(data, label):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                fail(f"{label}: duplicate JSON key {key}")
            result[key] = value
        return result
    try:
        result = json.loads(data, object_pairs_hook=unique)
    except (ValueError, UnicodeError) as error:
        fail(f"{label}: invalid JSON: {error}")
    if not isinstance(result, dict):
        fail(f"{label}: expected a JSON object")
    return result


def present(path):
    return os.path.lexists(path)


def safe_directory(path, *, create=False, user_leaf=True):
    """Require trusted directories; never traverse destination symlinks."""
    path = Path(path)
    if not path.is_absolute() or ".." in path.parts:
        fail(f"unsafe directory: {path}")
    current = Path("/")
    for part in path.parts[1:]:
        current /= part
        if create:
            try:
                current.mkdir(mode=0o700)
            except FileExistsError:
                pass
        info = current.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid not in (0, os.geteuid()):
            fail(f"unsafe directory: {current}")
        if info.st_mode & 0o022:
            if not (info.st_uid == 0 and info.st_mode & stat.S_ISVTX and current != path):
                fail(f"writable directory: {current}")
        if user_leaf and current == path and info.st_uid != os.geteuid():
            fail(f"directory is not user-owned: {current}")
    return path


def data_home():
    home = Path.home().resolve(strict=True)
    value = os.environ.get("XDG_DATA_HOME")
    if not value:
        return home / ".local/share"
    path = Path(value)
    if not path.is_absolute() or ".." in path.parts:
        fail("XDG_DATA_HOME must be an absolute normalized path")
    # Fedora Atomic and similar systems may expose HOME through /home.
    try:
        suffix = path.relative_to(Path.home())
    except ValueError:
        return path
    return home / suffix


def read_regular(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            fail(f"not a single-link regular file: {path}")
        if info.st_uid != os.geteuid() or info.st_mode & 0o022:
            fail(f"not a protected user-owned file: {path}")
        data = stream.read()
        after = os.fstat(stream.fileno())
        if (info.st_size, info.st_mtime_ns, info.st_ctime_ns) != (
            after.st_size, after.st_mtime_ns, after.st_ctime_ns
        ) or len(data) != info.st_size:
            fail(f"file changed during read: {path}")
        return data


def read_source(path):
    path = Path(path)
    if not path.is_absolute():
        path = Path.cwd() / path
    # Resolve only the explicitly supplied parent, then reject a symlink leaf.
    parent = path.parent.resolve(strict=True)
    safe_directory(parent)
    return read_regular(parent / path.name)


def require_elf(data, label, exported_symbol):
    # ELF64 little-endian x86-64 shared object, not an executable or text file.
    if (len(data) < 64 or data[:7] != b"\x7fELF\x02\x01\x01"
            or int.from_bytes(data[16:18], "little") != 3
            or int.from_bytes(data[18:20], "little") != 62
            or int.from_bytes(data[20:24], "little") != 1):
        fail(f"{label}: expected an x86-64 ELF shared object")
    # Inspect exported symbols without loading or executing the shared object.
    with tempfile.TemporaryFile() as binary:
        binary.write(data)
        binary.flush()
        fd = binary.fileno()
        result = subprocess.run(["nm", "-D", "--defined-only", f"/proc/self/fd/{fd}"],
                                pass_fds=(fd,), capture_output=True, text=True, check=True)
    symbols = {line.split()[-1].split("@")[0] for line in result.stdout.splitlines() if line.split()}
    if exported_symbol not in symbols:
        fail(f"{label}: missing exported symbol {exported_symbol}")


def openvr_payload(bundle):
    bundle = Path(bundle).resolve(strict=True)
    safe_directory(bundle)
    payload = {}
    for relative, target in zip(VR_FILES, VR_TARGETS):
        source = bundle / relative
        safe_directory(source.parent)
        payload[target] = read_regular(source)
    manifest = parse_json(payload[VR_TARGETS[0]], "OpenVR manifest")
    if manifest.get("name") != "stridebridge" or manifest.get("resourceOnly") is not False:
        fail("OpenVR manifest is not the stridebridge driver candidate")
    require_elf(payload[VR_TARGETS[1]], "OpenVR library", "HmdDriverFactory")
    profile = parse_json(payload[VR_TARGETS[2]], "OpenVR input profile")
    if profile.get("controller_type") != "stridebridge_treadmill" or profile.get("jsonid") != "input_profile":
        fail("OpenVR profile does not identify the candidate")
    return payload


def openxr_payload(manifest_path, library_path, layer_name):
    manifest = parse_json(read_source(manifest_path), "OpenXR manifest")
    layer = manifest.get("api_layer")
    if not isinstance(layer, dict) or layer.get("name") != layer_name:
        fail("OpenXR manifest layer name differs from explicit candidate name")
    if not re.fullmatch(r"XR_APILAYER_[A-Za-z0-9_]+", layer_name):
        fail("invalid OpenXR layer name")
    if manifest.get("file_format_version") != "1.0.0":
        fail("unsupported OpenXR manifest format")
    if not isinstance(layer.get("api_version"), str) or not re.fullmatch(r"1\.\d+", layer["api_version"]):
        fail("invalid OpenXR API version")
    implementation = layer.get("implementation_version")
    if type(implementation) is not str or not implementation.isdecimal():
        fail("invalid OpenXR implementation version")
    for field in ("description", "library_path", "disable_environment"):
        if not isinstance(layer.get(field), str) or not layer[field]:
            fail(f"OpenXR implicit layer missing {field}")
    if "enable_environment" in layer and (
        not isinstance(layer["enable_environment"], str) or not layer["enable_environment"]
    ):
        fail("invalid OpenXR enable_environment")
    if "functions" in layer and (
        not isinstance(layer["functions"], dict)
        or not all(isinstance(k, str) and isinstance(v, str) and v
                   for k, v in layer["functions"].items())
    ):
        fail("invalid OpenXR functions map")
    library = read_source(library_path)
    negotiation = layer.get("functions", {}).get("xrNegotiateLoaderApiLayerInterface",
                                                  "xrNegotiateLoaderApiLayerInterface")
    require_elf(library, "OpenXR library", negotiation)
    layer["library_path"] = "../stridebridge-candidate/libopenxr_candidate.so"
    return {XR_LIBRARY: library, XR_MANIFEST: json_bytes(manifest)}


def publish(path, data, mode):
    """Publish complete data without overwriting an existing directory entry."""
    safe_directory(path.parent, create=True)
    fd, temporary = tempfile.mkstemp(prefix=".candidate-", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(data)
            stream.flush()
            os.fchmod(stream.fileno(), mode)
            os.fsync(stream.fileno())
        os.link(temporary, path, follow_symlinks=False)
    finally:
        os.unlink(temporary)


def verify_exact(path, expected):
    if not present(path):
        return False
    safe_directory(path.parent)
    if digest(read_regular(path)) != expected:
        fail(f"installed file changed; refusing removal: {path}")
    return True


@contextlib.contextmanager
def install_lock(root):
    directory = safe_directory(root / STATE, create=True)
    fd = os.open(directory / "lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW |
                 os.O_NONBLOCK | os.O_CLOEXEC, 0o600)
    try:
        info = os.fstat(fd)
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
                or info.st_nlink != 1 or info.st_mode & 0o077):
            fail("unsafe installer lock")
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        os.close(fd)


def receipt_path(root, kind):
    return root / STATE / (kind + ".json")


def marker_path(root):
    return root / STATE / "openvr-registration-attempted"


def register(command, operation, directory):
    if not command:
        fail("--vrpathreg is required for OpenVR registration or removal")
    command = Path(command)
    if not command.is_absolute() or not command.is_file() or not os.access(command, os.X_OK):
        fail("--vrpathreg must identify an executable by absolute path")
    subprocess.run([str(command), operation, str(directory)], check=True)


def install(root, kind, payload, vrpathreg=None):
    receipt = receipt_path(root, kind)
    files = {name: digest(data) for name, data in payload.items()}
    record = json_bytes({"version": 1, "kind": kind, "files": files})
    for path in [receipt, *(root / name for name in payload)]:
        if present(path):
            fail(f"destination already exists: {path}")
    if kind == "openvr" and present(marker_path(root)):
        fail("registration attempt already recorded; uninstall first")
    # Validate all destination parents before publishing the ownership receipt.
    for name in payload:
        safe_directory((root / name).parent, create=True)
    if kind == "openvr":
        command = Path(vrpathreg or "")
        if not command.is_absolute() or not command.is_file() or not os.access(command, os.X_OK):
            fail("--vrpathreg must identify an executable by absolute path")
    publish(receipt, record, 0o600)
    try:
        # XR manifest appears last; SteamVR registration happens after all files.
        for name, data in payload.items():
            publish(root / name, data, 0o644)
        if kind == "openvr":
            publish(marker_path(root), digest(record).encode(), 0o600)
            register(vrpathreg, "adddriver", root / VR_ROOT)
    except (OSError, InstallError, subprocess.CalledProcessError) as error:
        fail(f"installation incomplete: {error}; receipt retained for explicit uninstall")
    print(f"Installed {kind} candidate under {root}")


def uninstall(root, kind, vrpathreg=None):
    receipt = receipt_path(root, kind)
    if not present(receipt):
        fail(f"no {kind} ownership receipt; nothing removed")
    record = read_regular(receipt)
    state = parse_json(record, "ownership receipt")
    expected = VR_TARGETS if kind == "openvr" else XR_TARGETS
    files = state.get("files")
    if (state.get("version") != 1 or state.get("kind") != kind
            or not isinstance(files, dict) or set(files) != set(expected)
            or any(not isinstance(v, str) or not re.fullmatch(r"[0-9a-f]{64}", v) for v in files.values())):
        fail("invalid ownership receipt")
    # Check all existing files before touching registry or any file.
    existing = {name for name in expected if verify_exact(root / name, files[name])}
    if kind == "openvr" and verify_exact(marker_path(root), digest(digest(record).encode())):
        register(vrpathreg, "removedriver", root / VR_ROOT)
        marker_path(root).unlink()
    # Manifest removed before the shared object. Never recurse or delete directories.
    for name in reversed(expected):
        if name in existing and verify_exact(root / name, files[name]):
            (root / name).unlink()
    if verify_exact(receipt, digest(record)):
        receipt.unlink()
    print(f"Removed {kind} candidate files from {root}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="operation", required=True)
    vr = commands.add_parser("install-openvr")
    vr.add_argument("--bundle", type=Path, required=True)
    vr.add_argument("--vrpathreg", required=True)
    vr_remove = commands.add_parser("uninstall-openvr")
    vr_remove.add_argument("--vrpathreg", required=True)
    xr = commands.add_parser("install-openxr")
    xr.add_argument("--manifest", type=Path, required=True)
    xr.add_argument("--library", type=Path, required=True)
    xr.add_argument("--layer-name", required=True)
    commands.add_parser("uninstall-openxr")
    args = parser.parse_args(argv)
    try:
        if os.geteuid() == 0:
            fail("run as the unprivileged user, never with sudo")
        root = data_home()
        action, kind = args.operation.split("-")
        if action == "install":
            payload = (openvr_payload(args.bundle) if kind == "openvr" else
                       openxr_payload(args.manifest, args.library, args.layer_name))
        with install_lock(root):
            if action == "install":
                install(root, kind, payload, getattr(args, "vrpathreg", None))
            else:
                uninstall(root, kind, getattr(args, "vrpathreg", None))
    except (OSError, InstallError, subprocess.CalledProcessError) as error:
        print(f"candidate installer: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())

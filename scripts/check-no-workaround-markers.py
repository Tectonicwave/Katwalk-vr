#!/usr/bin/env python3
"""Reject unfinished-work markers in backend product source.

Vendored third-party headers and test fixtures are out of scope.
"""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
SCOPES = ("native-ui/src", "cpp-native/src", "cpp-native/include",
          "openxr-driver/src", "openvr-driver/src")
SKIP = ("nlohmann/", "/tests/", "tests.rs", "_tests.rs", "perf_tests.rs",
        "vendor/", "openxr/headers/", "openvr/headers/")
PATTERN = re.compile(r"\b(TODO|FIXME|HACK|XXX|workaround)\b", re.IGNORECASE)
findings = []
for scope in SCOPES:
    for path in sorted((ROOT / scope).rglob("*")):
        if not path.is_file() or path.suffix not in (".rs", ".cpp", ".hpp", ".h"):
            continue
        rel = path.relative_to(ROOT).as_posix()
        if any(token in rel for token in SKIP):
            continue
        for number, line in enumerate(path.read_text(errors="replace").splitlines(), 1):
            if PATTERN.search(line):
                findings.append(f"{rel}:{number}: {line.strip()}")
if findings:
    print("\n".join(findings), file=sys.stderr)
    raise SystemExit(1)
print("Backend workaround marker check: PASS")

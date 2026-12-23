#!/usr/bin/env python3
"""Reject narrating/excusing comments and new lint suppressions in product source."""
from pathlib import Path
import re, sys

ROOT = Path(__file__).resolve().parents[1]
SCOPES = ("native-ui/src", "cpp-native/src", "cpp-native/include", "openxr-driver/src", "openvr-driver/src")
SKIP = ("/tests/", "tests.rs", "_tests.rs", "perf_tests.rs", "vendor/", "openxr/headers/", "openvr/headers/")
COMMENT = re.compile(r"(//|/\*|\*)\s*(.*)")
NARRATING = re.compile(r"(?i)\b(for now|temporarily|temporary workaround|should be fine|not ideal|we assume|just in case|this is fine|hack around)\b")
SUPPRESSION = re.compile(r"#\s*\[\s*allow\s*\(")
BASELINE_SUPPRESSIONS = {
    "native-ui/src/session/mod.rs": 2,
    "native-ui/src/ui_profile/ui_account.rs": 1,
}
def scan_comment(line):
    m = COMMENT.search(line)
    if not m:
        return False
    body = m.group(2)
    if any(x in body for x in ("SAFETY", "SPDX", "Copyright", "License", "licence")):
        return False
    return bool(NARRATING.search(body))
def scan(text, label):
    findings = []
    sup = 0
    for n, line in enumerate(text.splitlines(), 1):
        if scan_comment(line):
            findings.append(f"{label}:{n}: narrating comment: {line.strip()}")
        sup += len(SUPPRESSION.findall(line))
    return findings, sup
if "--self-test" in sys.argv:
    f, s = scan("// for now just retry\n#[allow(dead_code)]\nfn f() {}\n", "bad.rs")
    if len(f) != 1 or s != 1:
        sys.exit("self-test failed: bad comment/suppression not rejected")
    print("Backend comment/suppression self-test: PASS")
findings = []
for scope in SCOPES:
    for p in sorted((ROOT / scope).rglob("*")):
        if not p.is_file() or p.suffix not in (".rs", ".cpp", ".hpp", ".h"):
            continue
        rel = p.relative_to(ROOT).as_posix()
        if any(t in rel for t in SKIP):
            continue
        f, s = scan(p.read_text(errors="replace"), rel)
        findings += f
        allowed = BASELINE_SUPPRESSIONS.get(rel, 0)
        if s > allowed:
            findings.append(f"{rel}: {s} lint suppressions exceeds baseline {allowed}")
if findings:
    print("\n".join(findings), file=sys.stderr)
    raise SystemExit(1)
print("Backend comment/suppression check: PASS")

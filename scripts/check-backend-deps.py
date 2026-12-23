#!/usr/bin/env python3
"""Enforce one-way backend/UI dependency boundaries (with a break-on-bad-sample self-test)."""
from pathlib import Path
import re, sys

root = Path(__file__).resolve().parents[1] / "native-ui" / "src"
backend = ["activity.rs", "battery.rs", "calibration.rs", "haptics.rs", "output_status.rs", "secure_fs.rs", "sensors.rs", "steam.rs", "store.rs", "vr_config.rs", "runtime.rs"]
files = [root / f for f in backend] + list((root / "runtime").glob("*.rs")) + list((root / "session").glob("*.rs"))
RULES = [
    (re.compile(r"\b(eframe|egui)\b"), "backend must not depend on UI toolkits"),
    (re.compile(r"\bcrate::(ui|ui_profile|ui_device|ui_widgets|ui_dashboard)\b|\bsuper::(ui|ui_profile|ui_device|ui_widgets|ui_dashboard)\b"), "backend must not import UI modules"),
]
def scan(text, label):
    bad = []
    for n, line in enumerate(text.splitlines(), 1):
        for pat, why in RULES:
            if pat.search(line):
                bad.append(f"{label}:{n}: {why}: {line.strip()}")
    return bad
if "--self-test" in sys.argv:
    sample = scan("use crate::ui::Button;\nlet x = egui::Context::default();\n", "bad-sample")
    if len(sample) < 2:
        sys.exit("self-test failed: bad sample was not rejected")
    print("Backend dependency boundary self-test: PASS")
bad = []
for p in files:
    if p.name == "replay.rs" or "tests" in p.name:
        continue
    bad += scan(p.read_text(errors="replace"), str(p.relative_to(root)))
if bad:
    print("\n".join(bad), file=sys.stderr)
    sys.exit(1)
print("Backend dependency boundary check: PASS")

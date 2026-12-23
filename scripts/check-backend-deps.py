#!/usr/bin/env python3
"""Enforce one-way backend/UI dependency boundaries (with a break-on-bad-sample self-test)."""
from pathlib import Path
import re, sys

root = Path(__file__).resolve().parents[1] / "native-ui" / "src"
backend = set()
for declared in re.findall(r"^pub mod (\w+);", (root / "lib.rs").read_text(), re.M):
    file = root / f"{declared}.rs"
    if file.exists():
        backend.add(file)
    directory = root / declared
    if directory.is_dir():
        backend.update(directory.rglob("*.rs"))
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
    if not backend:
        sys.exit("self-test failed: backend module list is empty")
    print("Backend dependency boundary self-test: PASS")
bad = []
for p in sorted(backend):
    bad += scan(p.read_text(errors="replace"), str(p.relative_to(root)))
if bad:
    print("\n".join(bad), file=sys.stderr)
    sys.exit(1)
print(f"Backend dependency boundary check: PASS ({len(backend)} files)")

#!/usr/bin/env python3
"""Backend library must not depend on UI toolkits."""
from pathlib import Path
import re, sys
root=Path(__file__).resolve().parents[1]/"native-ui"/"src"
backend=["activity.rs","battery.rs","calibration.rs","haptics.rs","output_status.rs","sensors.rs","steam.rs","store.rs","vr_config.rs","runtime.rs"]
files=[root/f for f in backend]+list((root/"runtime").glob("*.rs"))+list((root/"session").glob("*.rs"))
pat=re.compile(r'\b(eframe|egui)\b')
bad=[]
for p in files:
    if p.name=="replay.rs" or "tests" in p.name: continue
    for n,line in enumerate(p.read_text(errors="replace").splitlines(),1):
        if pat.search(line): bad.append(f"{p.relative_to(root)}:{n}: {line.strip()}")
if bad:
    print("\n".join(bad),file=sys.stderr); sys.exit(1)
print("Backend dependency boundary check: PASS")

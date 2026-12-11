# Calibration evidence, not a physical calibration

This reviewer-authored utility reads an existing decoded capture without
changing the capture or production settings. It records raw-count magnitude
statistics for the chronological first and held-out second halves of each
prompted stage. It rejects malformed data and does not fit or recommend a
movement model.

Run:

    python3 replacement/calibration-review/inspect_capture.py /path/to/capture.json

The input is a compatibility format examined by the provenance reviewer.
This utility is not a clean-room replacement for the capture producer.
No personal raw capture is bundled. The report does not measure actual
speed, verify direction, validate the original decoder, or independently
measure contact. An independent session and headset observations are still
required before the motion candidate can replace production.

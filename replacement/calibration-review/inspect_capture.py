"""Summarize saved calibration observations without treating labels as ground truth."""
import argparse
import hashlib
import json
import math
from pathlib import Path
from statistics import median


def quantile(values, fraction):
    if not values:
        raise ValueError("empty measurement set")
    values = sorted(values)
    position = fraction * (len(values) - 1)
    low = math.floor(position)
    high = math.ceil(position)
    return values[low] + (values[high] - values[low]) * (position - low)


def summarize_capture(raw):
    capture = json.loads(raw)
    if capture.get("version") != 1 or capture.get("fault") is not None:
        raise ValueError("unsupported or faulted capture")

    labels = capture["stages"]
    by_stage = [[] for _ in labels]
    previous = -1
    for sample in capture["samples"]:
        timestamp = sample["elapsed_ns"]
        stage = sample["stage"]
        if not isinstance(timestamp, int) or timestamp <= previous:
            raise ValueError("non-increasing sample timestamp")
        if not isinstance(stage, int) or not 0 <= stage < len(labels):
            raise ValueError("unknown stage")
        previous = timestamp
        if not (sample["fresh_left"] is True and sample["fresh_right"] is True):
            continue
        pairs = [sample[name] for name in ("left", "right")]
        if any(len(pair) != 2 or any(type(v) is not int or not -32768 <= v <= 32767
                                      for v in pair) for pair in pairs):
            raise ValueError("invalid signed shoe counts")
        by_stage[stage].append((timestamp, *(math.hypot(*pair) for pair in pairs)))

    stages = []
    for label, rows in zip(labels, by_stage):
        if len(rows) < 2:
            raise ValueError(f"insufficient valid observations: {label}")
        midpoint = (rows[0][0] + rows[-1][0]) // 2
        halves = [[], []]
        for timestamp, left, right in rows:
            halves[timestamp > midpoint].append((left, right))
        summaries = []
        for half in halves:
            if not half:
                raise ValueError(f"empty time split: {label}")
            summaries.append({
                "samples": len(half),
                "left_median": median(pair[0] for pair in half),
                "right_median": median(pair[1] for pair in half),
                "left_p90": quantile([pair[0] for pair in half], 0.9),
                "right_p90": quantile([pair[1] for pair in half], 0.9),
            })
        stages.append({"label": label, "first_half": summaries[0], "held_out_half": summaries[1]})

    return {
        "capture_sha256": hashlib.sha256(raw).hexdigest(),
        "samples": len(capture["samples"]),
        "units": "raw signed shoe-count magnitude",
        "stages": stages,
        "limitations": [
            "Prompt labels do not establish physical speed or direction.",
            "No independent headset orientation or contact ground truth is present.",
            "Both halves belong to one capture; this is not independent-session validation.",
            "Captured samples were decoded by the existing application; wire provenance is unverified."
        ]
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    args = parser.parse_args()
    print(json.dumps(summarize_capture(args.capture.read_bytes()), indent=2))


if __name__ == "__main__":
    main()

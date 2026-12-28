# C2+ sprint recorder

Run in a terminal with the 2F37 receiver streaming and both shoes and the body sensor awake. The usual KatWalk connection can stay open. The recorder opens a separate read-only Linux hidraw queue and never sends receiver commands. It waits for current status packets to identify the three channels. It cannot wake or start a sleeping receiver by itself.

```bash
python3 /home/Kiwi/Projects/katwalk-linux/scripts/dev/record_sprint.py
```

When ready, press **Enter** to begin. Press **Enter** again to stop and calculate the results. The exact interval is yours to label as a sprint. No prompts, classifier, speed cutoff or automatic trimming decide which reports to keep. The script does not start a game or change settings.

Each run creates a private `sprint-YYYYMMDD-HHMMSS-microseconds` directory under `~/.config/katwalk/recordings/sprints/` (or the corresponding XDG config directory). Use `--output-dir PATH` to change the parent. The terminal prints the full path.

| File | Contents |
|---|---|
| session.json | Start time and clock references, initial channel map, capture duration and stop reason |
| raw.jsonl | Every HID report read during the interval including status, body, unknown and malformed packets. Hex includes any report ID |
| samples.jsonl | One decoded record per raw report with the same ID and timestamp. Includes signed body quaternion components in Q14, shoe fields and status-driven channel assignments |
| left.csv and right.csv | Separate shoe samples, quality, signed X/Y displacement, timing, per-sample speed and acceleration estimates, and cumulative admitted counts |
| events.jsonl | Contact estimates, stance, optical absence, simultaneous optical loss, alternating steps, individual strides, left-minus-right comparisons, partial cycles and discontinuities |
| summary.json | Delivered rates, gap counts, complete strides and separate displacement totals |

## Interpreting a recording

* Every ID is local to the recording. Times are host monotonic nanoseconds since start, measured immediately after a read. These are delivery times. USB buffering and scheduling can change the intervals. The tap has no polling-rate cap, interpolation or deduplication. It cannot recover reports lost before the read. The raw file is written during capture. Analysis runs after stop.
* Raw signed X/Y counts, quality, position mode and idle marker come from the receiver. The C2 optical tracking proxy requires mode 1, no idle marker and quality at least 25. Low quality is labelled separately in the samples and counts as tracking unavailable in the timing estimates. A zero vector with good tracking is valid. Unknown reports and gaps over 50 ms in a shoe stream break continuity. Mapping changes reset both streams.
* **Optical absence does not prove a shoe is airborne.** Stance and swing are estimates from tracking availability. Both-off events describe overlap of the latest observed unavailable states. Single-report changes are preserved, so a short dropout can create an extra apparent step. The first contact record after a break has no previous state. Boundary intervals are marked truncated.
* An estimated stride spans successive unavailable-to-present edges of the same shoe. Its counts include the opening report and exclude the closing one. The off edge separates stance from optical absence. Step cadence is 60 divided by the interval in seconds between alternating onsets. Stride frequency is the reciprocal of the same-foot cycle in seconds. Overlapping consecutive opposite-foot strides give signed left-minus-right differences. Each comparison links both cycles. If tracking never drops out there may be no complete cycles even though displacement is recorded.
* Signed totals use admitted displacement reports. Path sums the magnitudes of those reports. Net is the magnitude of their vector sum. Counts describe optical motion and **do not measure physical stride length in centimetres**. Estimated velocity divides each displacement by the interval since the previous report of that shoe. Acceleration uses the change in velocity or speed over the interval between sample midpoints. Missing derivatives are blank. Timing jitter can amplify acceleration noise.
* Session files contain raw device data. Keep them private when sharing results.

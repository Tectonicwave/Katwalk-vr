#!/usr/bin/env python3
"""Read-only fitness snapshot recorder and independent reference comparison."""

import argparse
import datetime
import json
import math
import os
import pathlib
import signal
import stat
import time

MAX_STATE_BYTES = 1024 * 1024
MAX_ROW_BYTES = 16384
SCHEMA = "kat-fitness-validation-v1"
FIELDS = (
    "fitness_candidate_transitions", "fitness_active_ms", "fitness_supported",
    "fitness_ready", "fitness_grounded", "fitness_static",
)
IDENTITY = ("fitness_epoch", "fitness_generation")


def uint(value):
    return type(value) is int and 0 <= value < 2**64


def bool_pair(value):
    return isinstance(value, list) and len(value) == 2 and all(type(x) is bool for x in value)


def count_pair(value):
    return isinstance(value, list) and len(value) == 2 and all(uint(x) for x in value)


def state_fields(state):
    """Validate only the fitness schema; never copy unrelated state fields."""
    if not isinstance(state, dict):
        raise ValueError("state is not an object")
    values = {key: state[key] for key in FIELDS if key in state}
    if len(values) != len(FIELDS):
        raise ValueError("required fitness fields missing")
    if not count_pair(values[FIELDS[0]]) or not uint(values[FIELDS[1]]):
        raise ValueError("invalid fitness counters")
    if type(values[FIELDS[2]]) is not bool:
        raise ValueError("invalid fitness support flag")
    ready = values[FIELDS[3]]
    if type(ready) is not bool and not bool_pair(ready):
        raise ValueError("invalid fitness readiness")
    for key in FIELDS[4:]:
        if not bool_pair(values[key]):
            raise ValueError("invalid fitness state pair")
    for key in IDENTITY:
        if key in state and state[key] is not None:
            value = state[key]
            if not uint(value) and not (
                isinstance(value, str) and 0 < len(value) <= 128
                and all(c.isascii() and (c.isalnum() or c in "-_") for c in value)
            ):
                raise ValueError("invalid fitness generation")
            values[key] = value
    return values


def unique_object(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError("duplicate JSON key")
        obj[key] = value
    return obj


def parse_json(data):
    def reject_constant(_):
        raise ValueError("nonfinite JSON")
    return json.loads(data, object_pairs_hook=unique_object, parse_constant=reject_constant)


def read_snapshot(path):
    # The mtime belongs to the same opened inode as the bytes; publisher
    # replacement of the pathname cannot pair old data with new metadata.
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
    with os.fdopen(fd, "rb") as source:
        before = os.fstat(source.fileno())
        if not stat.S_ISREG(before.st_mode) or before.st_size > MAX_STATE_BYTES:
            raise ValueError("invalid state file")
        data = source.read(MAX_STATE_BYTES + 1)
        after = os.fstat(source.fileno())
    if (len(data) > MAX_STATE_BYTES or before.st_size != after.st_size
            or before.st_mtime_ns != after.st_mtime_ns or len(data) != after.st_size):
        raise ValueError("state changed during read")
    age_ns = time.time_ns() - after.st_mtime_ns
    return state_fields(parse_json(data)), after.st_mtime_ns, age_ns


def record(args):
    if args.output.resolve() == args.state.resolve():
        raise ValueError("output must not be the state file")
    stopping = False

    def stop(*_):
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGINT, stop)
    signal.signal(signal.SIGTERM, stop)
    # Exclusive output creation. Never touch the live state file for writing.
    fd = os.open(args.output, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_CLOEXEC, 0o600)
    with os.fdopen(fd, "w", buffering=1) as out:
        def emit(row):
            out.write(json.dumps(row, separators=(",", ":"), allow_nan=False) + "\n")

        start = time.monotonic_ns()
        emit({"event": "start", "schema": SCHEMA,
              "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
              "poll_hz": args.poll_hz, "stale_ms": args.stale_ms,
              "max_gap_ms": args.max_gap_ms})
        count = errors = 0
        print("Stand still until the first baseline is printed. Ctrl+C ends the recording.", flush=True)
        while True:
            t_ns = time.monotonic_ns() - start
            row = {"event": "sample", "t_ns": t_ns}
            try:
                state, mtime, age = read_snapshot(args.state)
                row.update(state=state, mtime_ns=mtime, age_ns=age)
            except (OSError, ValueError, TypeError, RecursionError):
                # Do not record error text, paths, or unexpected file contents.
                row["error"] = "unreadable_or_invalid_fitness_state"
                errors += 1
            emit(row)
            count += 1
            if count == 1:
                if "state" in row:
                    state = row["state"]
                    print("Baseline:", state["fitness_candidate_transitions"],
                          "supported:", state["fitness_supported"],
                          "ready:", state["fitness_ready"], flush=True)
                else:
                    print("Invalid baseline; stop and restart after valid telemetry is available.", flush=True)
            # Capture a final snapshot after the signal, rather than only
            # retaining the last pre-signal poll.
            if stopping:
                break
            time.sleep(1 / args.poll_hz)
        emit({"event": "stop", "t_ns": time.monotonic_ns() - start,
              "samples": count, "state_errors": errors})
        out.flush()
        os.fsync(out.fileno())
    print(f"Saved {count} samples, {errors} read/schema errors: {args.output}")
    return 0


def ready(state):
    value = state["fitness_ready"]
    return value if type(value) is bool else all(value)


def compare_rows(rows):
    """Summarize recorded evidence, never certify physical step accuracy."""
    issues = set()
    start = next(rows, None)
    if not isinstance(start, dict) or start.get("event") != "start" or start.get("schema") != SCHEMA:
        raise ValueError("invalid recording header")
    stale_ms, gap_ms = start.get("stale_ms"), start.get("max_gap_ms")
    if not all(type(x) is int and 0 < x <= 1000 for x in (stale_ms, gap_ms)):
        raise ValueError("invalid coverage limits")
    count = errors = fresh_count = valid_count = distinct = 0
    first = last = previous = None
    prev_time = prev_mtime = None
    first_time = last_time = None
    stopped = reset = False
    for row in rows:
        if not isinstance(row, dict) or stopped:
            raise ValueError("unexpected recording row")
        event = row.get("event")
        t = row.get("t_ns")
        if not uint(t) or (prev_time is not None and t < prev_time):
            raise ValueError("invalid monotonic sample time")
        if event == "stop":
            if row.get("samples") != count or row.get("state_errors") != errors:
                raise ValueError("stop counts disagree")
            if prev_time is None or t - prev_time > gap_ms * 1_000_000:
                issues.add("uncovered_stop")
            stopped = True
            continue
        if event != "sample":
            raise ValueError("unexpected recording event")
        if prev_time is not None and t - prev_time > gap_ms * 1_000_000:
            issues.add("poll_gap")
        if first_time is None:
            first_time = t
            if t > gap_ms * 1_000_000:
                issues.add("uncovered_start")
        last_time = t
        prev_time = t
        count += 1
        if "error" in row:
            if "state" in row:
                raise ValueError("ambiguous error sample")
            errors += 1
            issues.add("state_read_or_schema_error")
            last = None
            continue
        state = state_fields(row.get("state"))
        mtime, age = row.get("mtime_ns"), row.get("age_ns")
        if not uint(mtime) or type(age) is not int:
            raise ValueError("invalid snapshot timestamp")
        if age < 0 or age > stale_ms * 1_000_000:
            issues.add("stale_or_future_state")
        else:
            fresh_count += 1
        if prev_mtime is not None and mtime < prev_mtime:
            issues.add("state_timestamp_regressed")
        if prev_mtime is not None and mtime - prev_mtime > stale_ms * 1_000_000:
            issues.add("publication_gap")
        if mtime != prev_mtime:
            distinct += 1
        elif previous is not None and state != previous:
            issues.add("changed_state_without_new_timestamp")
        prev_mtime = mtime
        if not state["fitness_supported"]:
            issues.add("unsupported_sensor_state")
        if not ready(state):
            issues.add("sensor_not_ready")
        if (state["fitness_supported"] and ready(state)
                and 0 <= age <= stale_ms * 1_000_000):
            valid_count += 1
        identity = tuple(state.get(key) for key in IDENTITY)
        if all(value is None for value in identity):
            issues.add("generation_unavailable")
        if previous is not None:
            if identity != tuple(previous.get(key) for key in IDENTITY):
                issues.add("generation_changed")
                reset = True
            if (any(b < a for a, b in zip(previous[FIELDS[0]], state[FIELDS[0]]))
                    or state[FIELDS[1]] < previous[FIELDS[1]]):
                issues.add("counter_reset")
                reset = True
        if count == 1:
            first = state
        last = previous = state
    if not stopped:
        issues.add("missing_stop")
    if count < 2 or distinct < 2 or first_time == last_time:
        issues.add("insufficient_samples")
    if first is None or count != valid_count:
        issues.add("incomplete_sample_coverage")
    deltas = active_ms = None
    if first is not None and last is not None and not reset:
        deltas = [b - a for a, b in zip(first[FIELDS[0]], last[FIELDS[0]])]
        active_ms = last[FIELDS[1]] - first[FIELDS[1]]
        if active_ms > (last_time - first_time) / 1_000_000 + 2 * stale_ms:
            issues.add("active_time_exceeds_observation")
    return {
        "assessment": "inconclusive" if issues else "comparison_only",
        "coverage_issues": sorted(issues),
        "samples": count, "fresh_samples": fresh_count,
        "supported_ready_fresh_samples": valid_count,
        "distinct_snapshot_timestamps": distinct,
        "observation_seconds": ((last_time - first_time) / 1e9
                                if first_time is not None else None),
        "candidate_delta_left_right": deltas,
        "candidate_active_ms_delta": active_ms,
        "physical_footfall_validation": "not_established",
    }


def read_rows(path):
    with path.open("rb") as source:
        while True:
            line = source.readline(MAX_ROW_BYTES + 1)
            if not line:
                return
            if len(line) > MAX_ROW_BYTES or not line.endswith(b"\n"):
                raise ValueError("oversized or truncated recording row")
            yield parse_json(line)


def compare(args):
    result = compare_rows(iter(read_rows(args.recording)))
    result["reference"] = {"source": args.reference_source, "total": args.reference_total,
                           "user_supplied": True, "independently_verified": False}
    if args.reference_left is not None:
        result["reference"]["left_right"] = [args.reference_left, args.reference_right]
    deltas = result["candidate_delta_left_right"]
    if deltas is not None:
        total = sum(deltas)
        result["candidate_total"] = total
        result["signed_difference"] = total - args.reference_total
        result["absolute_difference"] = abs(total - args.reference_total)
        if args.reference_left is not None:
            result["signed_difference_left_right"] = [
                deltas[0] - args.reference_left, deltas[1] - args.reference_right,
            ]
    print(json.dumps(result, indent=2, allow_nan=False))
    return 2 if result["assessment"] == "inconclusive" else 0


def positive_range(low, high):
    def parse(text):
        value = int(text)
        if not low <= value <= high:
            raise argparse.ArgumentTypeError(f"expected integer in {low}..{high}")
        return value
    return parse


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    rec = sub.add_parser("record", help="record local fitness snapshots until Ctrl+C")
    rec.add_argument("--state", type=pathlib.Path, default=pathlib.Path("/tmp/katwalk/state.json"))
    rec.add_argument("--output", type=pathlib.Path, required=True, help="new JSONL file, never overwritten")
    rec.add_argument("--poll-hz", type=positive_range(1, 100), default=50)
    rec.add_argument("--stale-ms", type=positive_range(1, 1000), default=250)
    rec.add_argument("--max-gap-ms", type=positive_range(1, 1000), default=250)
    comp = sub.add_parser("compare", help="compare to a real reference delta supplied by the operator")
    comp.add_argument("recording", type=pathlib.Path)
    comp.add_argument("--reference-source", choices=("manual", "gateway"), required=True)
    comp.add_argument("--reference-total", type=positive_range(0, 2**64 - 1), required=True)
    comp.add_argument("--reference-left", type=positive_range(0, 2**64 - 1))
    comp.add_argument("--reference-right", type=positive_range(0, 2**64 - 1))
    args = parser.parse_args()
    if args.command == "compare":
        pair = (args.reference_left, args.reference_right)
        if (pair[0] is None) != (pair[1] is None) or (
            pair[0] is not None and sum(pair) != args.reference_total
        ):
            parser.error("supply both per-foot reference deltas summing to reference-total, or neither")
    try:
        return record(args) if args.command == "record" else compare(args)
    except (OSError, ValueError, TypeError, RecursionError):
        parser.exit(2, "Recording or comparison failed: invalid/unavailable input or output.\n")


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Read-only VR movement recorder. No countdown, synthetic input or automatic stop."""

import argparse
import datetime
import fcntl
import json
import pathlib
import signal
import struct
import time


POLL_HZ = 100
POLL_INTERVAL_SECONDS = 1 / POLL_HZ
REPORT_INTERVAL_SECONDS = 15
POSE_YAW_OFFSET_BYTES = 160  # KatPoses.hmd_yaw_deg, after the three pose slots
INPUT_FRAME_FORMAT = "<ffII"
POSE_HEADER_FORMAT = "<II"
POSE_YAW_FORMAT = "<f"
OUTPUT_ACK_FORMAT = "<IIIff"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--appid",
        default="any",
        help="Steam app ID to label as the target, or any for all games (default)",
    )
    parser.add_argument("--state-dir", type=pathlib.Path, default=pathlib.Path("/tmp/katwalk"))
    parser.add_argument(
        "--output-dir",
        type=pathlib.Path,
        default=pathlib.Path(__file__).resolve().parents[2] / "captures/live-game",
    )
    args = parser.parse_args()
    args.output_dir.mkdir(parents=True, exist_ok=True)
    state_directory = args.state_dir
    stopping = False

    def stop(*_):
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGINT, stop)
    signal.signal(signal.SIGTERM, stop)

    with (args.output_dir / ".record.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            parser.exit(1, "A movement recording is already running.\n")

        name = datetime.datetime.now().strftime("%Y%m%d-%H%M%S-%f")
        path = args.output_dir / f"vr-{name}.jsonl"
        start = time.monotonic()
        next_at = start
        last_report = start
        sample_count = moving_count = error_count = 0
        last_game = None
        state_keys = (
            "connected", "status", "speed", "heading", "direction", "footL", "footR",
            "groundedL", "groundedR", "sensor_rate_hz", "motion_rate_hz", "output_rate_hz",
            "moving", "stick", "recenter_seq", "cal_offset", "cal_hmd_offset", "hmd_yaw",
            "game_appid", "game_name", "cadence_spm", "left_ready", "right_ready", "params",
            "battery", "left_battery", "right_battery", "battery_estimates",
        )
        print(f"Recording: {path}", flush=True)
        print(
            "No countdown or time limit. Launch your game and move naturally. Ctrl+C stops and saves.",
            flush=True,
        )

        with path.open("x", buffering=1) as recording:
            recording.write(
                json.dumps({
                    "event": "start",
                    "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
                    "appid_filter": args.appid,
                    "poll_hz": POLL_HZ,
                }) + "\n"
            )
            while not stopping:
                now = time.monotonic()
                row = {"t": round(now - start, 6)}
                try:
                    state = json.loads((state_directory / "state.json").read_bytes())
                    row["state"] = {key: state.get(key) for key in state_keys}
                    row["state_mtime_ns"] = (state_directory / "state.json").stat().st_mtime_ns
                    game = state.get("game_appid")
                    if game != last_game:
                        print(
                            f"Game: {state.get('game_name') or game or 'none detected'}",
                            flush=True,
                        )
                        last_game = game

                    row["target_game"] = bool(
                        game and (args.appid == "any" or str(game) == args.appid)
                    )
                    moving_count += bool(state.get("moving"))
                except (OSError, ValueError, TypeError) as exc:
                    row["state_error"] = str(exc)
                    error_count += 1

                for filename, frame_format in (("input", INPUT_FRAME_FORMAT),):
                    try:
                        row[filename] = struct.unpack(
                            frame_format, (state_directory / filename).read_bytes()
                        )
                        row[filename + "_mtime_ns"] = (
                            state_directory / filename
                        ).stat().st_mtime_ns
                    except (OSError, struct.error) as exc:
                        row[filename + "_error"] = str(exc)

                row["poses"] = {}
                for filename in ("poses_openvr", "poses"):
                    try:
                        pose_bytes = (state_directory / filename).read_bytes()
                        sequence, pose_valid = struct.unpack_from(POSE_HEADER_FORMAT, pose_bytes)
                        row["poses"][filename] = [
                            sequence,
                            pose_valid,
                            struct.unpack_from(POSE_YAW_FORMAT, pose_bytes, POSE_YAW_OFFSET_BYTES)[0],
                            (state_directory / filename).stat().st_mtime_ns,
                        ]
                    except (OSError, struct.error):
                        pass

                row["acks"] = []
                for ack_file in state_directory.glob("output-*"):
                    try:
                        row["acks"].append([
                            ack_file.name,
                            *struct.unpack(OUTPUT_ACK_FORMAT, ack_file.read_bytes()),
                            ack_file.stat().st_mtime_ns,
                        ])
                    except (OSError, struct.error):
                        pass

                recording.write(json.dumps(row, separators=(",", ":")) + "\n")
                sample_count += 1
                if now - last_report >= REPORT_INTERVAL_SECONDS:
                    print(
                        f"Recording: {sample_count} samples, {moving_count} moving, {error_count} state errors",
                        flush=True,
                    )
                    last_report = now

                next_at += POLL_INTERVAL_SECONDS
                if next_at < time.monotonic():
                    next_at = time.monotonic()
                time.sleep(max(0, next_at - time.monotonic()))

            recording.write(
                json.dumps({
                    "event": "stop",
                    "t": time.monotonic() - start,
                    "samples": sample_count,
                    "moving": moving_count,
                    "state_errors": error_count,
                }) + "\n"
            )

        print(f"Saved {sample_count} samples: {path}", flush=True)


if __name__ == "__main__":
    main()

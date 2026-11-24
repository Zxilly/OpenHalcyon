#!/usr/bin/env python3
"""Verify an operator's normal original-client replay observation."""
import argparse
from datetime import datetime
import json
from pathlib import Path
import sys
from uuid import UUID

GAME_PACKAGE = "com.superevilmegacorp.game"
MAX_FRAME_GAP_SECONDS = 15
MAX_CONTEXT_GAP_SECONDS = 20
CRASH_REASONS = {"native_crash", "application_crash"}
EXIT_REASONS = CRASH_REASONS | {
    "exit_signal", "anr", "normal_exit", "user_requested", "low_memory", "other_confirmed_exit",
}


def time_of(row):
    value = datetime.fromisoformat(row["time"])
    if value.utcoffset() is None:
        raise ValueError("evidence timestamps need a UTC offset")
    return value


def read_rows(path):
    with path.open(encoding="utf-8-sig") as source:
        rows = [json.loads(line) for line in source if line.strip()]
    ticks = [time_of(row) for row in rows]
    if any(b < a for a, b in zip(ticks, ticks[1:])):
        raise ValueError(f"timestamps go backwards in {path.name}")
    return rows


def matching_exit(receipt, context, start, end):
    baseline = next((row for row in reversed(context) if time_of(row) <= start), None)
    if (baseline is None or not baseline.get("game_activity_visible")
            or not baseline.get("game_pid")
            or (start - time_of(baseline)).total_seconds() > MAX_CONTEXT_GAP_SECONDS):
        return None
    pid = str(baseline["game_pid"])
    for row in sorted(receipt.get("process_exits", []), key=time_of):
        when = time_of(row)
        if (row["package"] != GAME_PACKAGE or str(row["pid"]) != pid
                or not start <= when <= end
                or any(str(sample.get("game_pid")) not in ("None", pid)
                       for sample in context if start < time_of(sample) <= when)):
            continue
        reason = row.get("reason")
        if reason in CRASH_REASONS:
            return "matching_process_crash", when
        if reason in EXIT_REASONS:
            return "matching_process_exit", when
        return "gap_or_unknown", when
    return None


def verify(receipt, path, expected_room, host):
    room = UUID(receipt["room"])
    if room != UUID(expected_room) or room != UUID(host["room"]):
        raise ValueError("room UUID differs between receipt, expected selection, or host witness")
    origin = receipt["origin"]
    if origin not in ("native_self_recorded", "generated_host"):
        raise ValueError("unknown replay origin")
    if origin == "generated_host":
        return dict(room=str(room), origin=origin, outcome="unknown",
                    scoreboard="not_checked", physical_coverage=False)

    directory = path.parent / receipt["frames_dir"]
    frames = read_rows(directory / "frames.jsonl")
    context = read_rows(directory / "context.jsonl")
    explicit_window = ("playback_selected_at" in receipt, "observation_ended_at" in receipt)
    if any(explicit_window):
        if not all(explicit_window):
            raise ValueError("an explicit observation requires selection and ending timestamps")
        start = time_of({"time": receipt["playback_selected_at"]})
        end = time_of({"time": receipt["observation_ended_at"]})
        if end < start or any(not start <= time_of(row) <= end for row in frames):
            raise ValueError("playback frame outside the selected observation window")
    observed = next((i for i, row in enumerate(frames) if row["scene"] == "hud"), None)
    outcome, scoreboard = "gap_or_unknown", "not_checked"
    screenshot_observed = False
    if observed is not None:
        outcome, screenshot_observed = verify_observations(
            receipt, directory, frames[observed:], context,
        )
        if screenshot_observed and receipt.get("scoreboard") is not None:
            expected = {
                "team_points": host["team_points"],
                "seconds": int(host["terminal_seconds"]),
                "actors": {row["hero"]: [row["points"], len(row["equipment"])]
                           for row in host["actors"]},
            }
            scoreboard = "matched" if receipt["scoreboard"] == expected else "mismatch"

    exit_phase = None
    if all(explicit_window) and receipt.get("operator_confirmed_replay") is True:
        boundary = next((row for index, row in enumerate(frames)
                         if row["scene"] in ("settled", "reconnect")
                         or (row["scene"] == "loading" and observed is not None and index > observed)), None)
        exit_result = matching_exit(receipt, context, start, time_of(boundary) if boundary else end)
        if exit_result is not None:
            outcome, exit_time = exit_result
            if outcome.startswith("matching_process_"):
                hud_time = time_of(frames[observed]) if observed is not None else None
                exit_phase = "loading" if hud_time is None or exit_time < hud_time else "playback"
        elif boundary is not None and boundary["scene"] in ("loading", "reconnect"):
            outcome = "connection_reload"

    return dict(room=str(room), origin=origin, outcome=outcome, scoreboard=scoreboard,
                end_screenshot_observed=screenshot_observed,
                physical_coverage=outcome == "observed_completion",
                frames=len(frames), context_samples=len(context),
                exit_phase=exit_phase,
                identity_basis="operator-selected same-room replay",
                scoreboard_basis="operator transcription" if scoreboard != "not_checked" else None)


def verify_observations(receipt, directory, frames, context):
    start = time_of(frames[0])
    settled_index = next((i for i, row in enumerate(frames) if row["scene"] == "settled"), None)
    after = frames if settled_index is None else frames[:settled_index + 1]
    end = time_of(after[-1])
    screenshot_observed = settled_index is not None and (directory / "settlement.png").is_file()
    before = [row for row in context if time_of(row) <= start]
    recent = [row for row in context if start < time_of(row) <= end]
    baseline = before[-1] if before else None
    if not baseline or receipt.get("operator_confirmed_replay") is not True:
        return "gap_or_unknown", screenshot_observed

    pid = baseline.get("game_pid")
    if not pid or not baseline.get("game_activity_visible"):
        return "gap_or_unknown", screenshot_observed
    if (start - time_of(baseline)).total_seconds() > MAX_CONTEXT_GAP_SECONDS:
        return "gap_or_unknown", screenshot_observed

    reload = next((row for row in after[1:] if row["scene"] in ("loading", "reconnect")), None)
    first_boundary = time_of(reload) if reload is not None else end
    exit_result = matching_exit(receipt, context, start, first_boundary)
    if exit_result is not None:
        return exit_result[0], screenshot_observed

    if reload is not None:
        return "connection_reload", screenshot_observed
    times = [start, *(time_of(row) for row in recent), end]
    if (not recent or any(not row.get("game_activity_visible") or str(row.get("game_pid")) != str(pid)
                          for row in recent)
            or any((b - a).total_seconds() > MAX_CONTEXT_GAP_SECONDS for a, b in zip(times, times[1:]))
            or any((time_of(b) - time_of(a)).total_seconds() > MAX_FRAME_GAP_SECONDS
                   for a, b in zip(after, after[1:]))):
        return "gap_or_unknown", screenshot_observed

    hud_indices = {row["index"] for row in after if row["scene"] == "hud"}
    checkpoints = sorted((row["index"], row["seconds"]) for row in receipt.get("clock_samples", [])
                         if row["index"] in hud_indices and (
                             directory / f"{row['index']:04d}.jpg"
                         ).is_file())
    if (not screenshot_observed or not any(i < j and a < b
                                           for (i, a), (j, b) in zip(checkpoints, checkpoints[1:]))):
        return "gap_or_unknown", screenshot_observed
    return "observed_completion", screenshot_observed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--room", required=True, help="expected match UUID")
    parser.add_argument("--host", required=True, type=Path, help="same-room host witness JSON")
    parser.add_argument("receipt", type=Path, help="operator receipt JSON")
    args = parser.parse_args()
    try:
        host = json.loads(args.host.read_text(encoding="utf-8-sig"))
        receipt = json.loads(args.receipt.read_text(encoding="utf-8-sig"))
        result = verify(receipt, args.receipt, args.room, host)
    except (ValueError, TypeError, KeyError, OSError) as error:
        parser.exit(2, f"invalid playback evidence: {error}\n")
    print(json.dumps(result, indent=2))
    return int(result["outcome"] != "observed_completion" or result["scoreboard"] == "mismatch")


if __name__ == "__main__":
    sys.exit(main())

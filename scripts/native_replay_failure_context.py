"""Bound the native process evidence handed off with a stopped ordinary job."""

from datetime import datetime

GAME_PACKAGE = "com.superevilmegacorp.game"
PHASES = {"prepare", "carrier", "mount", "playback", "restore"}


def pid(value):
    if str(value).isdecimal() and int(value) > 0:
        return int(value)
    return None


def exit_window(records, start, stop):
    lower = datetime.fromisoformat(start)
    upper = datetime.fromisoformat(stop)
    result = []
    for row in records:
        if not isinstance(row, dict) or row.get("package", GAME_PACKAGE) != GAME_PACKAGE:
            continue
        try:
            timestamp = datetime.fromisoformat(row["time"])
            if timestamp.tzinfo is None:
                timestamp = timestamp.replace(tzinfo=upper.tzinfo)
            if not lower <= timestamp <= upper or pid(row.get("pid")) is None:
                continue
            result.append({"pid": pid(row["pid"]), "timestamp": timestamp.isoformat(),
                           "reason": int(row["reason"]), "status": int(row["status"])})
        except (KeyError, TypeError, ValueError):
            continue
    return result


def guarded_ui_snapshot(check_process, read_snapshot):
    """Preserve a process change as the primary failure during a UI read."""
    check_process()
    try:
        return read_snapshot()
    finally:
        check_process()


def failure_context(phase, expected_pid, start, stop, phase_marker=None, watchdog=None,
                    status_snapshot=None, last_passive=None):
    marker = phase_marker if isinstance(phase_marker, dict) else {}
    watchdog = watchdog if isinstance(watchdog, dict) else {}
    status_snapshot = status_snapshot if isinstance(status_snapshot, dict) else {}
    result_phase = marker.get("phase", phase) if phase == "observing" else phase
    if result_phase not in PHASES:
        result_phase = "unknown"
    observed = None
    observation_time = None
    identity = "unknown"
    if "observed_pid" in watchdog:
        raw_pid = watchdog["observed_pid"]
        observed = pid(raw_pid)
        identity = "present" if observed else "absent" if raw_pid is None or raw_pid == "" else "unknown"
        observation_time = watchdog.get("time")
    elif "pid" in status_snapshot:
        raw_pid = status_snapshot["pid"]
        observed = pid(raw_pid)
        identity = "present" if observed else "absent" if raw_pid is None or raw_pid == "" else "unknown"
        observation_time = status_snapshot.get("time")
    exits = status_snapshot.get("exit_info")
    if exits is None:
        exits = watchdog.get("exit_info")
    context = {"version": 1, "package": GAME_PACKAGE, "phase": result_phase,
               "expected_pid": pid(expected_pid), "observed_pid": observed, "observation": identity,
               "observed_at": observation_time, "window_start": start, "window_end": stop,
               "exit_census_available": isinstance(exits, list),
               "exits": exit_window(exits, start, stop) if isinstance(exits, list) else []}
    if result_phase == "mount" and marker.get("step") in ("chooser", "confirm", "result"):
        context["step"] = marker["step"]
    if isinstance(last_passive, dict) and last_passive:
        context["last_passive"] = {"time": last_passive.get("time"),
                                   "pid": pid(last_passive.get("game_pid")),
                                   "activity_visible": last_passive.get("game_activity_visible"),
                                   "lan_port_established": last_passive.get("lan_game_port_established")}
    return context

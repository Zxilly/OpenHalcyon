#!/usr/bin/env python3
"""Gate replay alignment using independently observed positions and a free simulation."""
from __future__ import annotations

import argparse
from bisect import bisect_left
from collections import Counter, defaultdict
import json
import math
from pathlib import Path
import sys
import struct

from replay_alignment_inputs import json_lines, read_stream

TIME_EPSILON = 1e-9
DEFAULT_TICK_SECONDS = 1 / 20


def finite(value, label):
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value):
        raise ValueError(f"{label} must be numeric and finite")
    return value


def positive_threshold(value, label, integer=False):
    value = finite(value, label)
    if value < 0 or integer and not isinstance(value, int):
        raise ValueError(f"{label} must be nonnegative{' integer' if integer else ''}")
    return value


def role_table(config):
    roles = {}
    labels = {}
    for identifier, identity in config["actors"].items():
        role, template, team = (identity[k] for k in ("role", "template", "team"))
        if not isinstance(role, str) or not role or not isinstance(team, str) or not team:
            raise ValueError(f"invalid role or team for actor {identifier}")
        if not isinstance(template, int) or isinstance(template, bool) or template <= 0:
            raise ValueError(f"invalid template for actor {identifier}")
        if role in labels:
            raise ValueError(f"ambiguous actor role {role}")
        labels[role] = template, team
        roles[identifier] = role
    return roles, labels


def validate_bindings(reference, candidate):
    reference_roles, reference_labels = role_table(reference)
    candidate_roles, candidate_labels = role_table(candidate)
    shared = reference_labels.keys() & candidate_labels.keys()
    conflicts = [role for role in sorted(shared) if reference_labels[role] != candidate_labels[role]]
    if conflicts:
        raise ValueError("actor role has inconsistent template or team: " + ", ".join(conflicts))
    return tuple({identifier: role for identifier, role in roles.items() if role in shared}
                 for roles in (reference_roles, candidate_roles))


def collect(rows, roles, window):
    positions = defaultdict(list)
    events = defaultdict(list)
    unknown = []
    start, end = window
    for row in rows:
        seconds = finite(row["seconds"], "observation seconds")
        sequence = row["sequence"]
        if not isinstance(sequence, int) or isinstance(sequence, bool) or sequence < 0:
            raise ValueError("sequence must be a nonnegative integer")
        details = {"seconds": seconds, "sequence": sequence}
        if "input_provenance" in row:
            details["input_provenance"] = row["input_provenance"]
        within = start <= seconds <= end
        source = row.get("actor")
        target = row.get("target")
        role = roles.get(str(source)) if source is not None else None
        target_role = roles.get(str(target)) if target is not None else None
        issue = row.get("unknown_reason")
        if role is None:
            issue = issue or "actor has no shared role binding"
        if target is not None and target_role is None:
            issue = issue or "target has no shared role binding"
        if issue:
            if within:
                unknown.append({**details, "reason": issue, "actor": source, "target": target,
                                "kind": row["kind"], "variant": row.get("variant"),
                                "role": role, "target_role": target_role})
            continue

        kind = row["kind"]
        if kind == "position":
            point = row["xz"]
            if not isinstance(point, list) or len(point) != 2:
                raise ValueError("position xz must contain two coordinates")
            segment = row.get("segment")
            if segment is not None and (not isinstance(segment, int) or isinstance(segment, bool) or segment < 0):
                raise ValueError("position segment must be a nonnegative integer when available")
            alive = row.get("alive")
            if alive is not None and not isinstance(alive, bool):
                raise ValueError("position alive status must be Boolean when available")
            positions[role].append({**details, "xz": [finite(value, "position") for value in point],
                                    "segment": segment, "alive": alive})
        elif within:
            variant = row.get("variant")
            if not isinstance(kind, str) or not kind or variant is not None and not isinstance(variant, str):
                raise ValueError("event kind and optional variant must be strings")
            events[kind, role, target_role, variant].append(details)
    for track in [*positions.values(), *events.values()]:
        track.sort(key=lambda record: (record["seconds"], record["sequence"]))
    return positions, events, unknown


def unique_track(track):
    """Identical packets are redundant. Conflicting same-time coordinates are unusable."""
    grouped = defaultdict(list)
    for record in track:
        grouped[record["seconds"]].append(record)
    point_at = {}
    for time, records in grouped.items():
        if all((record["xz"], record["segment"], record["alive"]) ==
               (records[0]["xz"], records[0]["segment"], records[0]["alive"]) for record in records):
            point_at[time] = records[0]
        else:
            point_at[time] = None
    return point_at


def position_at(time, track, times, max_gap, max_step):
    index = bisect_left(times, time)
    for nearby in (index, index - 1):
        if 0 <= nearby < len(times) and abs(time - times[nearby]) <= TIME_EPSILON:
            row = track[times[nearby]]
            if row is None:
                return None, [], "conflicting candidate samples"
            if row["alive"] is False:
                return None, [], "candidate actor is dead at the observation time"
            return row["xz"], [row], "exact"
    if index in (0, len(times)):
        return None, [], "outside candidate position coverage"
    start, end = times[index - 1], times[index]
    left, right = track[start], track[end]
    if left is None or right is None:
        return None, [], "conflicting candidate bracket"
    if left["alive"] is False or right["alive"] is False:
        return None, [], "candidate bracket includes a dead actor"
    if left["segment"] is None or left["segment"] != right["segment"]:
        return None, [], "candidate bracket crosses a discontinuity or lacks continuity proof"
    if end - start > max_gap + TIME_EPSILON:
        return None, [], "candidate position bracket exceeds max gap"
    if math.dist(left["xz"], right["xz"]) > max_step:
        return None, [], "candidate bracket exceeds maximum position step"
    ratio = (time - start) / (end - start)
    xz = [a + (b - a) * ratio for a, b in zip(left["xz"], right["xz"])]
    return xz, [left, right], "interpolated"


def compare_positions(reference, candidate, window, max_gap, limit, max_step):
    rows = []
    for role, expected in reference.items():
        actual = unique_track(candidate.get(role, ()))
        times = sorted(actual)
        for time, record in unique_track(expected).items():
            if not window[0] <= time <= window[1]:
                continue
            details = {"seconds": time, "role": role}
            if record is None:
                rows.append({**details, "status": "missing", "reason": "conflicting reference samples"})
                continue
            xz, witnesses, method = position_at(time, actual, times, max_gap, max_step)
            details["reference"] = record
            if record["alive"] is False:
                rows.append({**details, "status": "out_of_scope", "reason": "reference actor is dead"})
                continue
            if xz is None:
                rows.append({**details, "status": "missing", "reason": method})
                continue
            distance = math.dist(record["xz"], xz)
            rows.append({**details, "status": "excess" if distance > limit else "within",
                         "candidate_xz": xz, "witnesses": witnesses, "method": method, "error": distance})
    return sorted(rows, key=lambda row: (row["seconds"], row["role"]))


def nearest(time, track):
    if not track:
        return None
    index = bisect_left(track, time, key=lambda row: row["seconds"])
    options = track[max(index - 1, 0):index + 1]
    match = min(options, key=lambda row: abs(row["seconds"] - time))
    return {**match, "delta_seconds": match["seconds"] - time}


def event_rows(events, unknown):
    rows = [
        dict(zip(("kind", "role", "target_role", "variant"), key)) | witness
        for key, group in events.items() for witness in group
    ]
    rows.extend(row for row in unknown if row["kind"] != "unknown" and row["role"])
    return sorted(rows, key=lambda row: (row["seconds"], row["sequence"]))


def first_event_diagnostics(reference, candidate):
    by_kind = defaultdict(list)
    for event in candidate:
        by_kind[event["kind"], event["role"]].append(event)
    first = {}
    for witness in reference:
        key = witness["kind"], witness["role"]
        if key in first:
            continue
        closest = nearest(witness["seconds"], by_kind[key])
        exact_identity = closest is not None and not (closest.get("reason") or witness.get("reason")) and (
            closest["target_role"], closest["variant"]
        ) == (witness["target_role"], witness["variant"])
        first[key] = {"reference": witness, "nearest_candidate_by_kind_and_role": closest,
                      "same_target_and_variant": exact_identity}
    return list(first.values())


def compare_events(reference, candidate, tolerance):
    matches, missing, extra = [], [], []
    for key in sorted(reference.keys() | candidate.keys(), key=lambda item: tuple(s or "" for s in item)):
        fields = dict(zip(("kind", "role", "target_role", "variant"), key))
        left, right = reference.get(key, ()), candidate.get(key, ())
        i = j = 0
        while i < len(left) and j < len(right):
            first, second = left[i], right[j]
            delta = second["seconds"] - first["seconds"]
            if abs(delta) <= tolerance + TIME_EPSILON:
                matches.append({**fields, "reference": first, "candidate": second, "delta_seconds": delta})
                i += 1
                j += 1
            elif delta > 0:
                missing.append({**fields, **first, "nearest_same_key_candidate": nearest(first["seconds"], right)})
                i += 1
            else:
                extra.append({**fields, **second, "nearest_same_key_reference": nearest(second["seconds"], left)})
                j += 1
        missing.extend({**fields, **pending, "nearest_same_key_candidate": nearest(pending["seconds"], right)}
                       for pending in left[i:])
        extra.extend({**fields, **pending, "nearest_same_key_reference": nearest(pending["seconds"], left)}
                     for pending in right[j:])
    point = lambda row: (row["seconds"], row["sequence"])
    matches.sort(key=lambda row: point(row["reference"]))
    reordered = []
    latest = None
    for match in matches:
        candidate_order = point(match["candidate"])
        if latest is not None and candidate_order < point(latest["candidate"]):
            reordered.append({"seconds": match["reference"]["seconds"], "match": match,
                              "earlier_reference_match": latest})
        else:
            latest = match
    return {"matched": matches, "missing": sorted(missing, key=point),
            "extra": sorted(extra, key=point), "reordered": reordered}


def reference_input_receipts(candidate, directory):
    """Identify observations reused as source actions by the fixture author."""
    if "input_dispatch" not in candidate:
        return {}
    dispatch = {row["sequence"]: row for row in json_lines(directory, candidate["input_dispatch"])}
    earlier = {}
    if "source_plan" in candidate:
        with (directory / Path(candidate["source_plan"])).open(encoding="utf-8-sig") as file:
            for line in file:
                _, sequence, action, _, linked = line.rstrip("\r\n").split("\t")
                if action == "attempt_basic_attack" and linked:
                    earlier[int(sequence)] = int(linked)
    receipts = {}
    for sequence, row in dispatch.items():
        if row["action"] not in ("active_skill_candidate", "attempt_basic_attack"):
            continue
        selection_sequence = earlier.get(sequence)
        selection = dispatch.get(selection_sequence, {})
        selection_only = (selection.get("action") == "corroborated_attack_selection"
                          and selection.get("status") == "accepted"
                          and row.get("reason") == "already submitted through corroborated selection")
        kind = ("corroborated_target_selection_only" if selection_only else
                "reference_playback_submitted" if row["status"] == "accepted" else "reference_playback_candidate")
        receipts[sequence] = {"kind": kind, "action": row["action"], "dispatch_status": row["status"],
                              "dispatch_tick": row.get("tick"), "depends_on_reference_playback_time": not selection_only,
                              "independent_original_request_time": False}
        if selection_sequence is not None:
            receipts[sequence]["corroborating_selection_sequence"] = selection_sequence
            receipts[sequence]["corroborating_selection_status"] = selection.get("status")
    return receipts


def uses_reference_playback(row):
    return row.get("input_provenance", {}).get("depends_on_reference_playback_time", False)


def annotate_reference(rows, receipts):
    for row in rows:
        if row["kind"] != "position" and row["sequence"] in receipts:
            yield {**row, "input_provenance": receipts[row["sequence"]]}
        else:
            yield row


def classify_input_dependent_releases(reference, candidate, config):
    """Link actual output for verified fixed windups, without scoring it."""
    ticks_by_kind = config.get("input_to_release_ticks", {})
    if not ticks_by_kind:
        return []
    rate = positive_threshold(config["ticks_per_second"], "ticks_per_second")
    if rate == 0:
        raise ValueError("ticks_per_second must be positive")
    downstream = defaultdict(list)
    for key, witnesses in reference.items():
        kind = key[0]
        if kind not in ticks_by_kind:
            continue
        windup = positive_threshold(ticks_by_kind[kind], f"{kind} input_to_release_ticks", integer=True)
        for witness in witnesses:
            provenance = witness.get("input_provenance", {})
            tick = provenance.get("dispatch_tick")
            if provenance.get("dispatch_status") != "accepted" or tick is None:
                continue
            expected = (positive_threshold(tick, "dispatch_tick", integer=True) + windup) / rate
            outcomes = [row for row in candidate.get(key, ())
                        if abs(row["seconds"] - expected) <= TIME_EPSILON]
            if len(outcomes) == 1:
                outcome, = outcomes
                downstream[outcome["sequence"]].append({
                    "kind": kind, "role": key[1], "target_role": key[2], "variant": key[3],
                    "reference": witness, "candidate": outcome, "delta_seconds": outcome["seconds"] - witness["seconds"],
                    "verified_windup_ticks": windup, "verified_windup_seconds": windup / rate,
                    "dispatch_tick": tick, "dispatch_rounding_delta_seconds": tick / rate - witness["seconds"],
                    "classification": "reference_playback_reused_as_request_then_normal_cast_windup",
                    "credited_as_independent_prediction": False,
                })
    return [items[0] for items in downstream.values() if len(items) == 1]


def audit_match(case, directory):
    start, end = (finite(v, "window time") for v in case["window_seconds"])
    if start > end:
        raise ValueError("window starts after its end")
    policy = case["policy"]
    limit = positive_threshold(policy["position_limit"], "position_limit")
    max_gap = positive_threshold(policy.get("max_position_gap_seconds", DEFAULT_TICK_SECONDS * 1.5), "max_position_gap_seconds")
    tolerance = positive_threshold(policy.get("event_tolerance_seconds", DEFAULT_TICK_SECONDS), "event_tolerance_seconds")
    max_step = positive_threshold(policy["max_position_step_units"], "max_position_step_units")
    required_positions = policy["min_position_pairs_by_role"]
    required_events = policy["min_event_matches_by_kind"]
    if not required_positions and not required_events:
        raise ValueError("declare at least one required position or event coverage gate")
    for values in (required_positions, required_events):
        for name, value in values.items():
            if positive_threshold(value, name, integer=True) == 0:
                raise ValueError(f"required coverage for {name} must be at least one")
    ref, cand = (case[key] for key in ("reference", "candidate"))
    if ref["position_provenance"] != "observed" or cand["position_provenance"] != "free_prediction":
        raise ValueError("reference positions must be observed and candidate positions must be free predictions")
    ref_role, cand_role = validate_bindings(ref, cand)
    input_receipts = reference_input_receipts(cand, directory)
    bound_ref = collect(annotate_reference(read_stream(ref, directory), input_receipts), ref_role, (start, end))
    bound_cand = collect(read_stream(cand, directory), cand_role, (start, end))
    positions = compare_positions(bound_ref[0], bound_cand[0], (start, end), max_gap, limit, max_step)
    events = compare_events(bound_ref[1], bound_cand[1], tolerance)
    unknown = {"reference": bound_ref[2], "candidate": bound_cand[2]}
    input_dependent = classify_input_dependent_releases(bound_ref[1], bound_cand[1], cand)
    input_derived_outputs = {row["candidate"]["sequence"] for row in input_dependent}
    independent_missing = [row for row in events["missing"] if not uses_reference_playback(row)]
    independent_extra = [row for row in events["extra"] if row["sequence"] not in input_derived_outputs]
    def independent(pair):
        return (not uses_reference_playback(pair["reference"])
                and pair["candidate"]["sequence"] not in input_derived_outputs)

    independent_reordered = [row for row in events["reordered"]
                            if independent(row["match"]) and independent(row["earlier_reference_match"])]
    budgets = {
        "missing_positions": sum(row["status"] == "missing" for row in positions),
        "missing_events": len(independent_missing),
        "extra_events": len(independent_extra),
        "reordered_events": len(independent_reordered),
        "unknown": sum(map(len, unknown.values())),
    }
    reasons = []
    for name, total in budgets.items():
        maximum = positive_threshold(policy.get("max_" + name, 0), name, integer=True)
        if total > maximum:
            reasons.append({"reason": name, "actual": total, "limit": maximum})
    excessive = [row for row in positions if row["status"] == "excess"]
    if excessive:
        reasons.append({"reason": "position_limit", "count": len(excessive), "limit": limit})
    role_coverage = Counter(row["role"] for row in positions if "error" in row)
    independent_matches = [row for row in events["matched"] if independent(row)]
    event_coverage = Counter(row["kind"] for row in independent_matches)
    for kind, required, actual in (("position", required_positions, role_coverage),
                                    ("event", required_events, event_coverage)):
        for key, minimum in required.items():
            if actual[key] < minimum:
                reasons.append({"reason": f"insufficient_{kind}_coverage", "key": key,
                                "actual": actual[key], "minimum": minimum})
    differences = [("position", row) for row in positions if row["status"] in ("missing", "excess")]
    for kind in ("missing", "extra", "reordered"):
        differences.extend((kind + "_event", row) for row in events[kind])
    for side, unknown_rows in unknown.items():
        differences.extend((side + "_unknown", row) for row in unknown_rows)
    first = min(differences, key=lambda item: item[1]["seconds"], default=None)
    independent_differences = [item for item in differences if item[0] not in ("missing_event", "extra_event", "reordered_event")]
    for label, found in (("missing_event", independent_missing), ("extra_event", independent_extra),
                         ("reordered_event", independent_reordered)):
        independent_differences.extend((label, row) for row in found)
    first_independent = min(independent_differences, key=lambda item: item[1]["seconds"], default=None)
    return {
        "id": case["id"], "status": "failed" if reasons else "passed",
        "window_seconds": [start, end],
        "policy_applied": {**policy, "event_tolerance_seconds": tolerance, "max_position_gap_seconds": max_gap},
        "counts": {
            **budgets, "excluded_dead_reference_positions": sum(row["status"] == "out_of_scope" for row in positions),
            "position_pairs": sum(role_coverage.values()), "position_excesses": len(excessive),
            "event_matches": len(events["matched"]),
            "raw_missing_events": len(events["missing"]), "raw_extra_events": len(events["extra"]),
            "reference_playback_misses_excluded_from_independent_gate": len(events["missing"]) - len(independent_missing),
            "verified_input_dependent_extras_excluded_from_independent_gate": len(events["extra"]) - len(independent_extra),
            "event_matches_without_playback_input_dependency": len(independent_matches),
            "event_matches_with_playback_input_dependency": len(events["matched"]) - len(independent_matches),
        }, "position_pairs_by_role": role_coverage, "event_matches_by_kind": event_coverage,
        "peak_position_error": max((row["error"] for row in positions if "error" in row), default=None),
        "first_difference": {"type": first[0], **first[1]} if first else None,
        "first_independent_difference": {"type": first_independent[0], **first_independent[1]} if first_independent else None,
        "first_position_excess": next(iter(excessive), None),
        "event_input_provenance": {
            "reference_playback_as_source_candidate": sum(item["depends_on_reference_playback_time"] for item in input_receipts.values()),
            "source_events_timed_by_corroborated_selection": sum(not item["depends_on_reference_playback_time"] for item in input_receipts.values()),
            "independent_original_request_timestamps_established": False,
            "classified_input_dependent_releases": input_dependent,
        },
        "first_event_diagnostics": first_event_diagnostics(
            event_rows(bound_ref[1], bound_ref[2]), event_rows(bound_cand[1], bound_cand[2])),
        "gate_failures": reasons, "positions": positions,
        "events": {**events, "independent_missing": independent_missing, "independent_extra": independent_extra},
        "unknown": unknown,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        suite = json.loads(args.suite.read_text(encoding="utf-8-sig"))
        cases = suite["matches"]
        if not cases or len({case["id"] for case in cases}) != len(cases):
            raise ValueError("suite must contain uniquely identified matches")
        reports = []
        for case in cases:
            try:
                reports.append(audit_match(case, args.suite.resolve().parent))
            except (ValueError, OSError, KeyError, TypeError, struct.error) as error:
                reports.append({"id": case["id"], "status": "input_error", "error": str(error)})
        report = {"matches": reports, "passed": all(row["status"] == "passed" for row in reports)}
        with args.output.open("x", encoding="utf-8") as file:
            json.dump(report, file, indent=2, allow_nan=False)
            file.write("\n")
        if any(row["status"] == "input_error" for row in reports):
            return 2
        return 0 if report["passed"] else 1
    except (ValueError, OSError, KeyError, TypeError) as error:
        print(f"Replay alignment input error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())

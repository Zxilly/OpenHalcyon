#!/usr/bin/env python3
"""Audit ordered native Blitz scoreboards against local World objective output."""
from __future__ import annotations

import argparse
from collections import defaultdict
import json
import math
import re
from pathlib import Path
import struct
import sys

from audit_vgr_matrix import read_framed_records
from replay_alignment_inputs import json_lines

TEAM_SCORE_KEYS = {0x7C9DDF52: 1, 0xE674F03D: 2}
COUNTDOWN_KEYS = {0xF53CC2DD: "start", 0x4CCCCFE4: "duration", 0x4EB4DFC1: "paused"}
PLAYER_BLITZ_POINTS = 38
POINT_FLYOUTS = {21: 1, 22: 2, 23: 3}
TURRETS = {300, 301, 369, 370, 371, 372}
SENTRIES = {311, 312, 313}
LANE_TEMPLATES = {287, 288, 289}
OPENING_LANE_MEMBERS_PER_TEAM = 4
KNOWN_END_REASON_CODES = {0: "crystal_shattered", 2: "surrender", 3: "score_or_time_limit", 8: "draft_sync"}


def exact_prefix(body, size):
    if len(body) < size or any(body[size:]):
        return None
    return body[:size]


def classify_death(identity):
    if not identity:
        return None
    if identity.get("kind") == "hero":
        return "hero_kill"
    if identity.get("kind") == "tower" or identity.get("template") in TURRETS:
        return "turret_destroyed"
    if identity.get("template") in SENTRIES:
        return "sentry_killed"
    return None


def spawn_identity(opcode, body, sequence):
    widths = (746, 750) if opcode == "0x03F3" else (122, 126)
    if len(body) not in widths:
        return None
    template, _, actor = struct.unpack_from(">III", body)
    team = struct.unpack_from(">I", body, 12)[0] if opcode == "0x03F3" else body[121]
    result = {"actor": actor, "template": template, "team": team, "registration_sequence": sequence}
    if opcode == "0x03F3":
        result.update(kind="hero", slot=body[745], role=f"hero-team-{team}-slot-{body[745]}")
    elif template in TURRETS:
        result["kind"] = "tower"
    elif template in SENTRIES:
        result["kind"] = "sentry"
    else:
        result["kind"] = "other_entity"
    return result


def score_attribution(witness, next_sequence, sides, team, points, identities):
    sequence = witness["sequence"]
    player_points = []
    flyouts = []
    deaths = []
    for row, body in sides:
        n = row["sequence"]
        opcode = row["opcode"]
        if opcode == "0x0430" and n < sequence and len(body) >= 8:
            target, source = struct.unpack_from(">II", body)
            deaths.append((target, source, n))
        elif sequence < n < next_sequence and opcode == "0x041C":
            prefix = exact_prefix(body, 15)
            if prefix and prefix[12:15] == bytes((PLAYER_BLITZ_POINTS, 0, 0)):
                actor, _, value = struct.unpack_from(">IIf", prefix)
                if value == points and identities.get(actor, {}).get("team") == team:
                    player_points.append((actor, n))
        elif sequence < n < next_sequence and opcode == "0x0440":
            prefix = exact_prefix(body, 10)
            if prefix:
                target, selector, source = struct.unpack(">IHI", prefix)
                if POINT_FLYOUTS.get(selector) == points:
                    flyouts.append((target, source, n))
    chains = [
        (target, source, flyout_seq, credit_seq, death_seq)
        for target, source, flyout_seq in flyouts
        for actor, credit_seq in player_points if actor == source
        for victim, killer, death_seq in deaths if (victim, killer) == (target, source)
    ]
    if len(chains) == 1:
        target, source, flyout, credit, death = chains[0]
        target_identity = identities.get(target)
        reason = classify_death(target_identity)
        return {"source": identities.get(source), "target": target_identity, "cause": reason,
                "certainty": "score_credit_flyout_and_actor_death_agree",
                "attribution_sequences": {"player_credit": credit, "flyout": flyout, "actor_death": death}}
    return {
        "source": identities.get(player_points[0][0]) if len(player_points) == 1 else None,
        "target": None, "cause": None, "certainty": "unconfirmed_or_ambiguous",
        "possible_player_credit_sequences": [seq for _, seq in player_points],
        "possible_flyout_sequences": [seq for _, _, seq in flyouts],
    }


def numbered_vgr_chunks(directory):
    index_from_name = re.compile(r"(?:(?P<stem>.+)\.)?(?P<number>[0-9]+)\.vgr")
    files = {}
    stems = set()
    for item in directory.iterdir():
        if item.name.endswith(".vgr.partial"):
            raise ValueError(f"partial native chunk: {item.name}")
        if item.name == "header.vgr" or not item.is_file() or item.suffix != ".vgr":
            continue
        matched = index_from_name.fullmatch(item.name)
        if not matched:
            raise ValueError(f"expected a numbered native chunk: {item.name}")
        number = int(matched["number"])
        if number in files:
            raise ValueError(f"duplicate native chunk index: {number}")
        stems.add(matched["stem"])
        files[number] = item
    if len(stems) != 1 or sorted(files) != list(range(len(files))):
        raise ValueError("expected one nonempty consecutive native recording from chunk zero")
    return [files[number] for number in range(len(files))]


def raw_vgr_rows(directory):
    sequence = 0
    for chunk, path in enumerate(numbered_vgr_chunks(directory)):
        count = 0
        for offset, timestamp, seconds, opcode, body in read_framed_records(path, strict=True):
            count += 1
            yield {"sequence": sequence, "chunk": chunk, "offset": offset, "seconds": seconds,
                   "time_bits": timestamp.hex(), "opcode": f"0x{opcode:04X}", "body_hex": body.hex()}
            sequence += 1
        if not count:
            raise ValueError(f"empty native VGR chunk: {path.name}")


def read_reference(path):
    if path.is_file():
        return native_scoreboard(list(json_lines(path.parent, path.name)))
    if (path / "status.json").is_file() and (path / "ordered" / "events.jsonl").is_file():
        metadata = json.loads((path / "status.json").read_text(encoding="utf-8-sig"))
        if metadata.get("state") != "completed" or not metadata.get("ordered_roundtrip_verified"):
            raise ValueError("source must be a verified completed replay")
        return native_scoreboard(list(json_lines(path, "ordered/events.jsonl")))
    return native_scoreboard(list(raw_vgr_rows(path)))


def native_scoreboard(rows):
    starts = [row for row in rows if row["opcode"] == "0x03EF"]
    if len(starts) != 1:
        raise ValueError("native score timeline requires one StartMatch")
    start = starts[0]
    chunks, grouped, identities, roster = {}, defaultdict(list), {}, {}
    known_scores = [None, None]
    scored = []
    end = None
    end_markers, lane_births, countdown_changes = [], [], []
    countdown_state = {}
    last_time = -math.inf
    last_chunk = 0
    end_chunk = None
    for expected_sequence, row in enumerate(rows):
        if (row["sequence"] != expected_sequence or row["chunk"] not in (last_chunk, last_chunk + 1)
                or expected_sequence == 0 and row["chunk"] != 0):
            raise ValueError("ordered VGR sequence or chunk numbering is incomplete")
        if row["seconds"] < last_time:
            raise ValueError("ordered VGR time runs backwards")
        if struct.unpack(">f", bytes.fromhex(row["time_bits"]))[0] != row["seconds"]:
            raise ValueError("timestamp does not match original VGR bits")
        last_time, last_chunk = row["seconds"], row["chunk"]
        body = bytes.fromhex(row["body_hex"])
        opcode, sequence = row["opcode"], row["sequence"]
        time = row["seconds"] - start["seconds"]
        if not math.isfinite(time):
            raise ValueError("invalid source match time")
        bucket = row["chunk"], row["time_bits"]
        checkpoint = chunks.setdefault(row["chunk"], row["time_bits"]) == row["time_bits"]
        if opcode in ("0x03F2", "0x03F3"):
            identity = spawn_identity(opcode, body, sequence)
            if identity:
                if (opcode == "0x03F2" and time >= 0 and not checkpoint and identity["actor"] not in identities
                        and identity["team"] in (1, 2) and identity["template"] in LANE_TEMPLATES):
                    lane_births.append({**identity, "seconds": time, "recording_seconds": row["seconds"]})
                identities[identity["actor"]] = identity
                if identity["kind"] == "hero" and sequence < start["sequence"]:
                    roster[identity["actor"]] = identity
        elif opcode in ("0x041C", "0x0430", "0x0440"):
            grouped[bucket].append((row, body))
        if opcode == "0x041F" and (prefix := exact_prefix(body, 8)):
            key, value = struct.unpack(">II", prefix)
            if (name := COUNTDOWN_KEYS.get(key)) and countdown_state.get(name) != value:
                countdown_state[name] = value
                countdown_changes.append({"sequence": sequence, "seconds": time, "field": name, "value": value})
            if key not in TEAM_SCORE_KEYS:
                continue
            grouped[bucket].append((row, body))
            team = TEAM_SCORE_KEYS[key]
            previous = known_scores[team - 1]
            known_scores[team - 1] = value
            if time < 0 or previous == value:
                continue
            points = None if previous is None else value - previous
            scored.append((row, bucket, dict(identities), {
                "sequence": sequence, "seconds": time, "recording_seconds": row["seconds"],
                "team": team, "points": points, "total": value, "score": known_scores.copy(),
                "checkpoint": checkpoint, "previous_team_score": previous,
            }))
        elif opcode == "0x0452" and exact_prefix(body, 0) is not None:
            end_markers.append({"sequence": sequence, "seconds": time, "recording_seconds": row["seconds"],
                                "marker": "crystal_shattered"})
        elif opcode == "0x048D":
            end_markers.append({"sequence": sequence, "seconds": time, "recording_seconds": row["seconds"],
                                "marker": "post_match_stats"})
        elif opcode == "0x03F1":
            prefix = exact_prefix(body, 5)
            if prefix is None or end is not None:
                raise ValueError("invalid or repeated EndMatch")
            winner, reason = struct.unpack(">IB", prefix)
            end_chunk = row["chunk"]
            end = {"phase": "end_match_frame", "sequence": sequence, "seconds": time, "recording_seconds": row["seconds"],
                   "winner": winner if winner in (1, 2) else None,
                   "wire_winner_word": winner, "wire_reason": reason,
                   "wire_reason_name": KNOWN_END_REASON_CODES.get(reason),
                   "observed_score": known_scores.copy(),
                   "interpretation": "terminal frame with native reason byte; causal mechanism is unverified"}
    if end is None or end_chunk != last_chunk:
        raise ValueError("completed native capture requires one EndMatch in its final chunk")
    result = []
    for row, bucket, actor_state, score in scored:
        neighbours = grouped[bucket]
        next_sequence = next((item["sequence"] for item, raw in neighbours
                              if item["sequence"] > row["sequence"] and item["opcode"] == "0x041F"), math.inf)
        if score["checkpoint"] or score["points"] not in (1, 2, 3):
            fields = {"source": None, "target": None, "cause": None,
                      "certainty": "checkpoint_or_unknown_score_baseline"}
        else:
            fields = score_attribution(row, next_sequence, neighbours, score["team"], score["points"], actor_state)
        result.append(score | fields)
    return {
        "clock": {"recording_start_seconds": start["seconds"], "start_sequence": start["sequence"]},
        "hero_roster": sorted(roster.values(), key=lambda identity: (identity["team"], identity["slot"])),
        "score_updates": result, "end_match": end, "visible_end_markers": end_markers,
        "opening_lane_births": opening_lane_births(lane_births),
        "countdown_changes": countdown_changes,
        "last_observed_score": known_scores,
    }


def world_team(raw):
    return {0: 1, 1: 2, 2: 0}.get(raw)


def opening_lane_births(rows):
    by_team = {team: [row for row in rows if row["team"] == team] for team in (1, 2)}
    return [row for team in (1, 2) for row in by_team[team][:OPENING_LANE_MEMBERS_PER_TEAM]]


def opening_lane_comparison(reference, candidate, tolerance):
    a, b = reference["opening_lane_births"], candidate["opening_lane_births"]
    pairs = []
    first = None
    for team in (1, 2):
        expected = [item for item in a if item["team"] == team]
        actual = [item for item in b if item["team"] == team]
        for order, (left, right) in enumerate(zip(expected, actual), 1):
            delta = right["seconds"] - left["seconds"]
            pair = {"team": team, "birth_order": order, "reference": left, "candidate": right,
                    "delta_seconds": delta, "matches": left["template"] == right["template"]
                    and abs(delta) <= tolerance}
            pairs.append(pair)
            if not pair["matches"] and (first is None or left["seconds"] < first["reference"]["seconds"]):
                first = pair
    covered = len(pairs) == OPENING_LANE_MEMBERS_PER_TEAM * 2
    return {"tolerance_seconds": tolerance, "covered": covered, "pairs": pairs,
            "first_difference": first, "passed": covered and first is None}


def local_scoreboard(rows, reference):
    roster = reference["hero_roster"]
    actors = {}
    scores = []
    deaths, lane_births = [], []
    lane_actors = set()
    end, source_window = None, None
    for row in rows:
        kind = row["kind"]
        if kind == "actor":
            actor = row["actor"]
            info = {"actor": actor, "team": world_team(row["team"]), "template": row["template"],
                    "kind": row.get("actor_kind", row.get("entity_kind", "")).lower()}
            if info["kind"] == "hero" and 1 <= actor <= len(roster):
                binding = roster[actor - 1]
                if (info["team"], info["template"]) == (binding["team"], binding["template"]):
                    info["role"] = binding["role"]
            actors[actor] = info
        elif kind == "score":
            scores.append(row)
        elif kind == "death":
            deaths.append(row)
        elif kind == "lane_spawn":
            team = world_team(row["team"])
            if row["actor"] in lane_actors or team not in (1, 2):
                raise ValueError("duplicate or invalid local lane actor")
            lane_actors.add(row["actor"])
            lane_births.append({**row, "team": team, "seconds": row["tick"] / 20})
        elif kind == "source_window":
            if source_window is not None:
                raise ValueError("repeat local source-window checkpoint")
            source_window = {**row, "seconds": row["tick"] / 20, "world_seconds": row["world_tick"] / 20}
        elif kind == "end":
            if end is not None:
                raise ValueError("repeat local match end")
            end = row
    transitions = []
    for row in scores:
        source, target = (actors.get(row[key]) for key in ("source", "target"))
        transitions.append({
            "ordinal": row["ordinal"], "tick": row["tick"], "seconds": row["tick"] / 20,
            "team": world_team(row["team"]), "points": row["points"], "total": row["total"],
            "score": row["score"], "source": source, "target": target,
            "cause": classify_death(target), "certainty": "authoritative_local_objective_event",
        })
    transitions.sort(key=lambda row: (row["tick"], row["ordinal"]))
    score = [0, 0]
    for transition in transitions:
        team = transition["team"]
        if team not in (1, 2):
            raise ValueError("objective event has no valid Blitz team")
        score[team - 1] += transition["points"]
        if score != transition["score"] or transition["total"] != score[team - 1]:
            raise ValueError("local score events do not reconcile with their team totals")
    if end:
        if end["score"] != score:
            raise ValueError("local End does not reconcile with the objective ledger")
        end = {**end, "phase": "gameplay_verdict", "seconds": end["tick"] / 20,
               "wire_equivalent_winner": world_team(end["winner"])}
    lane_births.sort(key=lambda row: (row["tick"], row["ordinal"]))
    return {"score_updates": transitions, "deaths": deaths, "end_match": end, "last_score": score,
            "opening_lane_births": opening_lane_births(lane_births), "source_window": source_window}


def first_difference(reference, candidate, tolerance):
    previous = [0, 0]
    a, b = reference["score_updates"], candidate["score_updates"]
    for i in range(max(len(a), len(b))):
        expected = a[i] if i < len(a) else None
        actual = b[i] if i < len(b) else None
        if expected and actual:
            difference = actual["seconds"] - expected["seconds"]
            same_score = actual["score"] == expected["score"]
        else:
            difference = None
            same_score = False
        if not same_score or abs(difference) > tolerance:
            return {"previous_shared_score": previous, "reference": expected, "candidate": actual,
                    "delta_seconds": difference,
                    "kind": "score_or_order_difference" if not same_score else "score_time_difference",
                    "causal_status": "observational_difference; needs controlled intervention to establish causality"}
        previous = expected["score"]
    return None


def first_award_difference(reference, candidate):
    """Compare the first differing award independently of its timing."""
    reference_rows = reference["score_updates"]
    candidate_rows = candidate["score_updates"]
    for index, (expected, actual) in enumerate(zip(reference_rows, candidate_rows), 1):
        if all(expected[key] == actual[key] for key in ("team", "points")):
            continue
        reference_score = [0, 0]
        for row in reference_rows:
            if row["seconds"] > actual["seconds"]:
                break
            reference_score = row["score"]
        return {"award_index": index, "reference": expected, "candidate": actual,
                "reference_score_at_candidate_time": reference_score,
                "causal_status": "observational_difference"}
    return None


def attribution_difference(reference, candidate, tolerance):
    for expected, actual in zip(reference["score_updates"], candidate["score_updates"]):
        if expected["score"] != actual["score"] or abs(actual["seconds"] - expected["seconds"]) > tolerance:
            continue
        conflicts = []
        if expected["cause"] and actual["cause"] and expected["cause"] != actual["cause"]:
            conflicts.append("cause")
        for key in ("source", "target"):
            left, right = (row.get(key) or {} for row in (expected, actual))
            if left.get("role") and right.get("role") and left["role"] != right["role"]:
                conflicts.append(f"{key}_role")
        if conflicts:
            return {"conflicts": conflicts, "reference": expected, "candidate": actual}
    return None


def gameplay_terminal_bounds(reference, expected, actual):
    last_score = max((score for score in reference.get("score_updates", [])
                      if not score.get("checkpoint") and score.get("points") in POINT_FLYOUTS.values()
                      and score["sequence"] < expected["sequence"]),
                     default=None, key=lambda row: row["sequence"])
    first_presentation = min((marker for marker in reference.get("visible_end_markers", [])
                              if marker["sequence"] < expected["sequence"]),
                             default=None, key=lambda row: row["sequence"])
    lower = None if last_score is None else last_score["seconds"]
    upper = None if first_presentation is None else first_presentation["seconds"]
    status = "uncovered"
    if lower is not None and upper is not None and lower > upper:
        status = "conflicting_bounds"
    elif lower is not None and actual["seconds"] < lower or upper is not None and actual["seconds"] > upper:
        status = "outside_bounds"
    elif lower is not None and upper is not None:
        status = "inside_bounds_exact_time_unverified"
    return {"status": status, "basis": "cross_phase_bounds",
            "time_provenance": "observed_publication_times_relative_to_start_match",
            "lower_bound_seconds": lower, "upper_bound_seconds": upper,
            "last_score_sequence": None if last_score is None else last_score["sequence"],
            "first_presentation": first_presentation}


def terminal_comparison(reference, candidate, tolerance):
    expected, actual = reference["end_match"], candidate["end_match"]
    fields = {"tolerance_seconds": tolerance, "reference_visible_markers": reference.get("visible_end_markers", [])}
    if expected is None or actual is None:
        return {**fields, "covered": False, "reference_end": expected, "candidate_end": actual,
                "reason_comparison": {"status": "uncovered"},
                "failures": ["terminal_not_observed_on_both_sides"]}
    failures = []
    delta = actual["seconds"] - expected["seconds"]
    winner_equal = expected["winner"] is not None and expected["winner"] == actual["wire_equivalent_winner"]
    score_known = None not in expected["observed_score"]
    score_equal = score_known and expected["observed_score"] == actual["score"]
    if actual.get("phase") == "end_match_frame":
        timing = {"status": "different" if abs(delta) > tolerance else "matched",
                  "basis": "same_phase_end_match", "applicable_tolerance_seconds": tolerance}
        if timing["status"] == "different":
            failures.append("terminal_time")
    else:
        timing = gameplay_terminal_bounds(reference, expected, actual)
        # A bound can exclude a gameplay verdict. Inside it, the original
        # verdict tick remains unobserved and cannot pass a timing assertion.
        failures.append("terminal_time_outside_bounds" if timing["status"] == "outside_bounds"
                        else "terminal_time_uncovered")
    if not winner_equal:
        failures.append("terminal_winner")
    if not score_equal:
        failures.append("terminal_score" if score_known else "terminal_score_uncovered")

    # The native crystal marker and reason 0 describe the visible
    # presentation. They do not distinguish a gameplay crystal kill
    # from the same presentation used after the game-mode verdict.
    native_causes = {2: {"surrender"}, 3: {"points_target", "timer", "sudden_death_score"}}
    expected_causes = native_causes.get(expected["wire_reason"])
    if not expected_causes or not actual.get("reason") or actual["reason"] == "other":
        reason_status = "uncovered"
        failures.append("terminal_cause_uncovered")
    elif actual["reason"] not in expected_causes:
        reason_status = "different"
        failures.append("terminal_cause")
    else:
        reason_status = "compatible"
    return {**fields, "covered": True, "delta_seconds": delta, "timing_comparison": timing,
            "winner_equal": winner_equal,
            "score_equal": score_equal, "reason_comparison": {"status": reason_status,
                "native_wire_reason": expected["wire_reason"], "local_cause": actual.get("reason"),
                "native_independently_reported_causes": sorted(expected_causes) if expected_causes else None},
            "failures": failures}


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--pair", nargs=2, type=Path, action="append", default=[], metavar=("POSTPROCESS", "WORLD_RUN"))
    p.add_argument("--reference", type=Path, action="append", default=[],
                   help="extract a completed ordered JSONL or a directory of numbered native VGR chunks")
    p.add_argument("--event-tolerance", type=float, default=0.05)
    p.add_argument("--end-tolerance", type=float, default=0.05)
    p.add_argument("--opening-lane-tolerance", type=float, default=0.5)
    p.add_argument("--output", type=Path, required=True)
    args = p.parse_args(argv)
    if not args.pair and not args.reference:
        p.error("specify --pair or --reference")
    for value in (args.event_tolerance, args.end_tolerance, args.opening_lane_tolerance):
        if not math.isfinite(value) or value < 0:
            p.error("tolerances must be finite and nonnegative")
    reports = []
    for source in args.reference:
        try:
            reports.append({"source": str(source.resolve()), "status": "extracted",
                            "reference": read_reference(source)})
        except (OSError, TypeError, ValueError, KeyError, struct.error) as error:
            reports.append({"source": str(source), "status": "input_error", "error": str(error)})
    for source, candidate in args.pair:
        try:
            meta = json.loads((source / "status.json").read_text(encoding="utf-8-sig"))
            if not meta.get("ordered_roundtrip_verified") or meta.get("state") != "completed":
                raise ValueError("source must be a verified completed replay")
            reference = read_reference(source)
            trace = json.loads((candidate / "local-semantic-run.json").read_text(encoding="utf-8-sig"))
            if trace.get("match_uuid") != meta["match_uuid"]:
                raise ValueError("source and candidate match UUID differ")
            if trace["recording_start_match"]["seconds"] != reference["clock"]["recording_start_seconds"]:
                raise ValueError("candidate does not use the original StartMatch offset")
            local = local_scoreboard(list(json_lines(candidate, "match-objectives.jsonl")), reference)
            difference = first_difference(reference, local, args.event_tolerance)
            attribution = attribution_difference(reference, local, args.event_tolerance)
            terminal = terminal_comparison(reference, local, args.end_tolerance)
            lane = opening_lane_comparison(reference, local, args.opening_lane_tolerance)
            reports.append({"match_uuid": meta["match_uuid"], "source": str(source.resolve()),
                            "candidate_input": str(candidate.resolve()), "reference": reference,
                            "candidate": local, "candidate_horizon": trace["finish"],
                            "first_score_difference": difference, "first_attribution_difference": attribution,
                            "first_award_difference": first_award_difference(reference, local),
                            "terminal_comparison": terminal,
                            "opening_lane_comparison": lane,
                            "status": "passed" if lane["passed"] and not (
                                difference or attribution or terminal["failures"]) else "failed"})
        except (OSError, TypeError, ValueError, KeyError, struct.error) as error:
            reports.append({"reference_path": str(source), "candidate_path": str(candidate),
                            "status": "input_error", "error": str(error)})
    try:
        with args.output.open("x", encoding="utf-8") as file:
            json.dump({"event_tolerance_seconds": args.event_tolerance, "end_tolerance_seconds": args.end_tolerance,
                       "opening_lane_tolerance_seconds": args.opening_lane_tolerance,
                       "matches": reports},
                      file, ensure_ascii=False, indent=2, allow_nan=False)
            file.write("\n")
    except OSError as error:
        print(error, file=sys.stderr)
        return 2
    if any(report["status"] == "input_error" for report in reports):
        return 2
    return int(any(report["status"] == "failed" for report in reports))


if __name__ == "__main__":
    sys.exit(main())

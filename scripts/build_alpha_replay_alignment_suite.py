#!/usr/bin/env python3
"""Build a strict Alpha alignment suite from completed local export and World run directories."""
from __future__ import annotations

import argparse
import json
import math
import os
from pathlib import Path
import sys
import struct


FIRST_NEUTRAL_WAVE_TICK = 25 * 20
WEST_LARGE_NEUTRAL_ANCHOR = [-44.42, 31.91]
NEUTRAL_BIG_TEMPLATE = 303
BIRTH_POSITION_LIMIT = 0.02

def read_json(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def bind(left, right, reference_id, candidate_id, role, template, team):
    identity = {"role": role, "template": template, "team": team}
    if str(reference_id) in left or str(candidate_id) in right:
        raise ValueError(f"duplicate actor assignment for role {role}")
    left[str(reference_id)] = identity
    right[str(candidate_id)] = identity


def common_first_wave_birth(member, registrations, first_local_observation):
    if first_local_observation is None:
        return None
    tick, location = first_local_observation
    if tick != FIRST_NEUTRAL_WAVE_TICK or location["member_ordinal"] != member["member_ordinal"]:
        return None
    options = [
        row for row in registrations
        if row["generation"] == 1
        and row["camp_anchor_xz"] == WEST_LARGE_NEUTRAL_ANCHOR
        and row["member_ordinal"] == member["member_ordinal"]
        and row["template"] == NEUTRAL_BIG_TEMPLATE
        and math.dist(row["spawn_xz"], location["target_xz"]) <= BIRTH_POSITION_LIMIT
    ]
    return options[0] if len(options) == 1 else None


def source_first_wave(ordered_path, start):
    chunk_start = {}
    births = []
    with ordered_path.open(encoding="utf-8-sig") as stream:
        for event in map(json.loads, stream):
            checkpoint = chunk_start.setdefault(event["chunk"], event["time_bits"]) == event["time_bits"]
            if event["opcode"] != "0x03F2" or checkpoint or not 20 <= event["seconds"] - start <= 26:
                continue
            body = bytes.fromhex(event["body_hex"])
            if len(body) not in (122, 126) or any(body[122:]) or body[118] != 0 or body[121] != 0:
                continue
            template, _, actor, x, _, z = struct.unpack_from(">IIIfff", body)
            births.append({"actor": actor, "template": template, "spawn_xz": [x, z]})
    return births


def bind_reported_first_wave(left, right, local_bindings, registrations):
    for member in local_bindings:
        if member["generation"] != 1 or member["first_seen_tick"] != FIRST_NEUTRAL_WAVE_TICK:
            continue
        compatible = [row for row in registrations if row["template"] == member["template"]
                      and math.dist(row["spawn_xz"], member["spawn_xz"]) <= BIRTH_POSITION_LIMIT]
        if len(compatible) != 1:
            continue
        source = compatible[0]
        ax, az = member["camp_anchor_xz"]
        role = f"neutral-camp-{ax:g},{az:g}-first-wave-member-{member['member_ordinal']}"
        bind(left, right, source["actor"], member["local_actor"], role, member["template"], "neutral")
        left[str(source["actor"])] = {**left[str(source["actor"])], "wire_team": 0}


def bind_legacy_first_camp(left, right, candidate, world, positions_path):
    with (candidate / "fixture" / "neutral-spawn-evidence.jsonl").open(encoding="utf-8-sig") as stream:
        births = [json.loads(line) for line in stream]
    first_local = {}
    with positions_path.open(encoding="utf-8-sig") as stream:
        for tick in map(json.loads, stream):
            for member in tick.get("camp", ()):
                first_local.setdefault(member["local_actor"], (tick["tick"], member))
    for member in world["first_camp_members"]:
        registration = common_first_wave_birth(member, births, first_local.get(member["local_actor"]))
        if registration:
            ordinal = member["member_ordinal"]
            bind(left, right, registration["actor"], member["local_actor"],
                 f"west-large-camp-first-wave-member-{ordinal}", NEUTRAL_BIG_TEMPLATE, "neutral")
            source_id = str(registration["actor"])
            left[source_id] = {**left[source_id], "wire_team": 0}


def case_for(postprocess, candidate, directory, options):
    source = read_json(postprocess / "status.json")
    trace = candidate if (candidate / "local-semantic-run.json").is_file() else candidate / "run"
    candidate = trace.parent
    world = read_json(trace / "local-semantic-run.json")
    if source["state"] != "completed" or not source["ordered_roundtrip_verified"]:
        raise ValueError("source must be a completed verified ordered replay export")
    if source["match_uuid"] != world["match_uuid"]:
        raise ValueError("source and candidate describe different matches")
    if world.get("opening_schedule_from_historical_holdout"):
        raise ValueError("a first-path timing experiment is not the free source-time prediction")
    ordered_path = postprocess / "ordered" / "events.jsonl"
    with ordered_path.open(encoding="utf-8-sig") as handle:
        starts = [row["seconds"] for row in map(json.loads, handle) if row["opcode"] == "0x03EF"]
    if starts != [world["recording_start_match"]["seconds"]]:
        raise ValueError("candidate clock must use the unique source StartMatch marker")
    start, = starts
    if source["template"] != 268 or source["mode"] != "*GameMode_Blitz_SoloBots*":
        raise ValueError("this preset is for recorded Alpha in standard Blitz Solo Bots")
    roster = read_json(candidate / "roster.json")
    if len(roster) != 6 or roster[0]["actor"] != source["actor"] or roster[0]["template"] != source["template"]:
        raise ValueError("candidate roster is inconsistent with the recording subject")
    left, right = {}, {}
    for index, item in enumerate(roster, start=1):
        role = "self" if index == 1 else f"hero-seat-{item['slot']}"
        self_team = item["wire_team"] == roster[0]["wire_team"]
        bind(left, right, item["actor"], index, role, item["template"], "friendly" if self_team else "opposing")
        left[str(item["actor"])] = {**left[str(item["actor"])], "wire_team": item["wire_team"]}

    positions_path = trace / "all-motion-ticks.jsonl"
    if "neutral_bindings" in world:
        bind_reported_first_wave(left, right, world["neutral_bindings"], source_first_wave(ordered_path, start))
    else:
        bind_legacy_first_camp(left, right, candidate, world, positions_path)

    def relative(path):
        resolved = path.resolve()
        try:
            return Path(os.path.relpath(resolved, directory)).as_posix()
        except ValueError:
            return resolved.as_posix()

    return {
        "id": source["match_uuid"],
        "window_seconds": [0, source["terminal"]["seconds"] - start],
        "reference": {
            "format": "ordered_vgr", "file": relative(ordered_path),
            "subject": source["actor"], "position_provenance": "observed", "actors": left,
            "event_rules": {
                **{f"0x0415/{selector}": {"kind": "basic", "target_required": True} for selector in (9, 10, 11)},
                "0x0415/1": {"kind": "cast_B", "target_required": True},
                "0x0415/2": {"kind": "cast_C", "expected_target_ids": [0xFFFFFFFF]},
                "0x0416/0": {"kind": "cast_A"},
            },
        },
        "candidate": {
            "format": "world_trace", "positions": relative(positions_path),
            "events": relative(trace / "combat.jsonl"), "subject": 1,
            "input_dispatch": relative(trace / "dispatch.jsonl"),
            "input_to_release_ticks": {"cast_B": 6},
            **({"source_plan": relative(trace / "input-plan.tsv")} if (trace / "input-plan.tsv").is_file() else {}),
            "position_provenance": "free_prediction", "actors": right, "ticks_per_second": 20,
            "event_rules": {
                "attack": {"kind": "basic", "target_required": True,
                           "target_field": "local_target_actor", "fallback_target_field": "local_other_actor"},
                "cast_A": {"kind": "cast_A"},
                "cast_B": {"kind": "cast_B", "target_required": True, "target_field": "cast_target_actor"},
                "cast_C": {"kind": "cast_C"},
            },
        },
        "policy": {
            "position_limit": options.position_limit, "max_position_step_units": options.max_position_step,
            "event_tolerance_seconds": options.event_tolerance,
            "min_position_pairs_by_role": {"self": 1}, "min_event_matches_by_kind": {"basic": 1},
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pair", nargs=2, metavar=("POSTPROCESS", "CANDIDATE_RUN"), action="append", required=True, type=Path)
    parser.add_argument("--position-limit", required=True, type=float)
    parser.add_argument("--max-position-step", required=True, type=float)
    parser.add_argument("--event-tolerance", type=float, default=0.05)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    try:
        cases = [case_for(source, candidate, args.output.resolve().parent, args) for source, candidate in args.pair]
        with args.output.open("x", encoding="utf-8") as stream:
            json.dump({"matches": cases}, stream, indent=2, allow_nan=False)
            stream.write("\n")
    except (ValueError, OSError, KeyError, TypeError) as error:
        print(f"Cannot build Alpha alignment suite: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())

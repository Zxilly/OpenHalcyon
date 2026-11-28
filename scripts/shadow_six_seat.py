"""Replay one captured six-seat plan locally and compare both sets of observer sockets."""
import argparse
import hashlib
import json
import math
import struct
import subprocess
import sys
from collections import Counter, defaultdict
from bisect import bisect_right
from dataclasses import dataclass
from itertools import zip_longest
from pathlib import Path

from audit_six_seat_observers import Opcode, capture_path, plan_input, read_frames, read_up_timing
from compare_six_seat_health import ACTOR_DEATH, ENTITY_SPAWN, FIRE_HOMING
from compare_six_seat_lane import DESTROY_ENTITY, scan_views
from nonhero_visibility import compare_observers


@dataclass
class Capture:
    receipt: dict
    seats: list
    roles: dict
    streams: dict
    sends: list
    incomplete_birth_groups: list
    roster: dict
    unsent: dict


def load(root, plan, digest, *, allow_early_end=False):
    receipt = json.loads((root / "receipt.json").read_bytes())
    if receipt["plan_sha256"] != digest:
        raise ValueError(f"{root}: receipt and supplied plan differ")
    seats = sorted(receipt["seats"], key=lambda s: s["plan_seat"])
    actors = [s["actor"] for s in seats]
    if ([s["plan_seat"] for s in seats] != list(range(6)) or len(set(actors)) != 6
            or len({s["wire"] for s in seats}) != 6 or len({s["inputs"] for s in seats}) != 6):
        raise ValueError(f"{root}: incomplete six-seat capture")
    streams, sends = {}, []
    roster, unsent = {}, {}
    for index, (seat, seat_plan) in enumerate(zip(seats, plan, strict=True)):
        inputs = read_frames(root, seat["inputs"])
        intended = seat_plan["actions"]
        sent = intended[:len(inputs)] if allow_early_end else intended
        timed = read_up_timing(root, seat, inputs, {"actions": sent})
        expected = [plan_input(a, actors, seat["actor"]) for a in sent]
        if timed is None or [(f.opcode, f.body) for f in inputs] != expected:
            raise ValueError(f"{root}: seat {index} outbound gameplay differs from plan")
        sends.append([r["capture_ms"] - receipt["action_origin_capture_ms"] for r in timed])
        streams[index] = read_frames(root, seat["wire"], seat["game_down_ms"])
        # The native client independently writes the terminal wire export and its
        # per-socket drop trace from the same decoded frame buffer.
        socket_export = capture_path(root, seat["game_down_ms"]).with_suffix("").with_suffix(".down.tsv")
        with socket_export.open("rb") as original, capture_path(root, seat["wire"]).open("rb") as export:
            if hashlib.file_digest(original, "sha256").digest() != hashlib.file_digest(export, "sha256").digest():
                raise ValueError(f"{root}: seat {index} socket and terminal exports differ")
        if not streams[index] or streams[index][-1].opcode != Opcode.END_MATCH:
            raise ValueError(f"{root}: seat {index} has no final EndMatch")
        if len(sent) < len(intended):
            end = streams[index][-1].capture_ms - receipt["action_origin_capture_ms"]
            next_due = intended[len(sent)]["at_ms"] + (receipt.get("input_delay_ms") or 0)
            if end > next_due:
                raise ValueError(f"{root}: seat {index} missed gameplay before EndMatch")
            unsent[index] = {"count": len(intended) - len(sent), "first_index": len(sent),
                             "first_due_ms": next_due, "end_ms": end}
        own = {struct.unpack_from(">I", f.body)[0] for f in streams[index]
               if f.opcode == Opcode.HERO_SPAWN and struct.unpack_from(">I", f.body, 8)[0] == seat["actor"]}
        if len(own) != 1:
            raise ValueError(f"{root}: missing or inconsistent hero spawn for seat {index}")
        roster[index] = own.pop()
    roles = {actor: f"seat/{i}" for i, actor in enumerate(actors)}
    lanes = scan_views(streams, receipt["action_origin_capture_ms"], roles)
    roles.update({m["actor"]: m["role"] for m in lanes["minions"]})
    return Capture(receipt, seats, roles, streams, sends, lanes["incomplete_birth_groups"], roster, unsent)


def project(frames, roles, origin):
    groups, slots, gaps, ignored = defaultdict(list), {}, Counter(), Counter()
    homing = {}
    declared = set()
    for frame in frames:
        op, body = frame.opcode, frame.body
        if op in (ENTITY_SPAWN, Opcode.HERO_SPAWN):
            actor, = struct.unpack_from(">I", body, 8)
            declared.add(actor)
            slots[body[116 if op == ENTITY_SPAWN else 745]] = actor
            if op == Opcode.HERO_SPAWN and actor in roles:
                for kind, offset, fmt in (("spawn_position", 18, ">f4xf"),
                                          ("spawn_height", 22, ">f"),
                                          ("spawn_visibility", 713, ">24B"),
                                          ("spawn_hp", 42, ">ffff"),
                                          ("spawn_move_speed", 74, ">fff"),
                                          ("spawn_attack_speed", 98, ">fff")):
                    groups[(roles[actor], kind)].append({
                        "seq": frame.sequence, "ms": frame.capture_ms - origin,
                        "target": None, "values": struct.unpack_from(fmt, body, offset),
                    })
            continue
        target = None
        if op == DESTROY_ENTITY:
            actor, = struct.unpack_from(">I", body)
            declared.discard(actor)
            slots = {k: v for k, v in slots.items() if v != actor}
            source, kind, values = actor, "destroy", ()
        elif op == Opcode.MODIFY_VISIBILITY:
            source, row, state, mask, aux = struct.unpack_from(">IBBBB", body)
            kind, values = f"visibility/{row}", (state, mask, aux)
            if source not in declared:
                gaps["visibility_without_active_03f2_or_03f3"] += 1
        elif op == Opcode.MOVE_POSITION:
            source, x, z = struct.unpack_from(">Iff", body)
            kind, values = "position", (x, z)
        elif op == Opcode.MOVE_TO:
            slot, x, z = struct.unpack_from(">Bff", body)
            source = slots.get(slot)
            kind, values = "waypoint", (x, z)
        elif op == Opcode.PLAY_TARGET_ABILITY:
            source, target, selector = struct.unpack_from(">IIB", body)
            kind, values = "play", (selector,)
        elif op == Opcode.ITEM_GRANT:
            source, item, _instance = struct.unpack_from(">III", body)
            kind, values = "item_grant", (item,)
        elif op in (0x043E, 0x043F):
            target, source, duration, _instance, definition = struct.unpack_from(">IIHIH", body)
            kind, values = f"apply_buff/{definition}", (duration, op)
        elif op == 0x0416:  # PlayPointAbilityBody
            source, x, y, z, selector = struct.unpack_from(">IfffB", body)
            kind, values = "point_ability", (selector, x, y, z)
        elif op == 0x03FB:  # StopActorBody
            source, x, y, z, flag = struct.unpack_from(">IfffB", body)
            kind, values = "stop", (x, y, z, flag)
        elif op == 0x0403:  # ForcedMove
            source, speed, x, y, z, mode = struct.unpack_from(">IffffB", body)
            kind, values = "forced_move", (mode, speed, x, y, z)
        elif op == 0x041C:  # AttributeChange
            source, modifier, value, index, layer = struct.unpack_from(">IIfBB", body)
            if index != 18:
                ignored["0x041c/other_attribute"] += 1
                continue
            if modifier != 0xFFFFFFFF:
                target = modifier
            kind, values = "movement_speed_modifier", (value, layer, body[14] if len(body) > 14 else None)
        elif op == FIRE_HOMING:
            projectile, profile, scalar, definition, slot, repeated, dest = struct.unpack_from(">IIfHBBB", body)
            source, target = slots.get(slot) if slot == repeated else None, slots.get(dest)
            homing[projectile] = (source, target, definition)
            if target is None:
                gaps["fire"] += 1
                continue
            kind, values = "fire", (profile, scalar, definition)
        elif op == Opcode.DETONATE_PROJECTILE:
            projectile, = struct.unpack_from(">I", body)
            shot = homing.pop(projectile, None)
            if shot is None or shot[1] is None:
                gaps["detonate"] += 1
                continue
            source, target, definition = shot
            kind, values = "detonate", (definition,)
        elif op == Opcode.HEALTH_IMPACT:
            target, source, amount, word, school, flags = struct.unpack_from(">IIfHBB", body)
            kind, values = ("damage" if amount < 0 else "recovery" if amount > 0 else "zero_hp"), (amount, school, flags, word)
        elif op == ACTOR_DEATH:
            target, source = struct.unpack_from(">II", body)
            kind, values = "death", ()
        else:
            ignored[f"0x{op:04x}"] += 1
            continue
        if source not in roles or (target is not None and target not in roles):
            gaps[kind] += 1
            continue
        event = {
            "seq": frame.sequence, "ms": frame.capture_ms - origin,
            "target": roles.get(target), "values": values,
        }
        groups[(roles[source], kind)].append(event)
        if kind in ("play", "point_ability", "fire", "detonate", "damage", "recovery",
                    "zero_hp", "death", "apply_buff/61", "apply_buff/66"):
            groups[("observer", "ordered_combat")].append({
                **event, "values": (kind, roles[source], *values),
            })
    return groups, gaps, ignored


def compare_view(a, b, position_tolerance):
    differences = []
    timings = {}
    for actor, kind in sorted(a.keys() | b.keys()):
        key = actor, kind
        for ordinal, (x, y) in enumerate(zip_longest(a.get(key, ()), b.get(key, ())), 1):
            equal = x is not None and y is not None and x["target"] == y["target"]
            if equal:
                if kind in ("position", "spawn_position", "waypoint"):
                    equal = math.dist(x["values"], y["values"]) <= position_tolerance
                else:
                    equal = x["values"] == y["values"]
            if not equal:
                differences.append({"actor": actor, "kind": kind, "ordinal": ordinal,
                                    "reference": x, "candidate": y})
                break
            drift = y["ms"] - x["ms"]
            if kind not in timings or abs(drift) > abs(timings[kind]["delta_ms"]):
                timings[kind] = {"actor": actor, "ordinal": ordinal, "delta_ms": drift}
    differences.sort(key=lambda d: min(e["ms"] for e in (d["reference"], d["candidate"]) if e))
    return differences, timings


def preceding_inputs(event, cap, plan):
    if event is None:
        return []
    result = []
    for seat, times in enumerate(cap.sends):
        i = bisect_right(times, event["ms"]) - 1
        if i >= 0:
            result.append({"seat": seat, "send_ms": times[i], "action": plan[seat]["actions"][i]})
    return result


def damage_totals(events, until_ms):
    pairs = defaultdict(list)
    for (source, kind), rows in events.items():
        if kind == "damage":
            for row in rows:
                if 0 <= row["ms"] <= until_ms:
                    pairs[source, row["target"]].append(-row["values"][0])
    return {pair: {"hits": len(hits), "amount": math.fsum(hits)}
            for pair, hits in pairs.items()}


def opening_heroes(frames, roles):
    result = {}
    for frame in frames:
        if frame.opcode == Opcode.START_MATCH:
            return result
        if frame.opcode == Opcode.HERO_SPAWN:
            actor, = struct.unpack_from(">I", frame.body, 8)
            if actor in roles:
                result[roles[actor]] = {"sequence": frame.sequence, "mask": list(frame.body[721:729])}
    raise ValueError("missing StartMatch in observer capture")


def visibility_inventory(frames, seats):
    heroes = {s["actor"] for s in seats}
    counts, digest = Counter(), hashlib.sha256()
    for frame in frames:
        if frame.opcode == Opcode.MODIFY_VISIBILITY:
            actor, row = struct.unpack_from(">IB", frame.body)
            kind = "hero" if actor in heroes else "nonhero"
            viewer = "playable_team" if row in (1, 2) else "other_row"
            counts[f"{kind}/{viewer}"] += 1
            digest.update(len(frame.body).to_bytes(4, "big"))
            digest.update(frame.body)
    return {"counts": counts, "ordered_payload_sha256": digest.hexdigest()}


def verify_policy_journal(root, recorded, plan):
    actions = [[] for _ in plan]
    evaluations = [0 for _ in plan]
    withheld = Counter()
    with capture_path(root, recorded["journal"]).open(encoding="utf-8") as stream:
        for line in stream:
            row = json.loads(line)
            seat = row["seat"]
            if type(seat) is not int or not 0 <= seat < len(plan):
                raise ValueError("invalid journal seat")
            evaluations[seat] += 1
            for intent in row["intentions"]:
                if intent["disposition"] == "withheld":
                    withheld[intent["reason"]] += 1
                elif intent["disposition"] == "sent" and intent["plan_index"] == len(actions[seat]):
                    actions[seat].append(dict(intent["action"], at_ms=intent["at_ms"]))
                else:
                    raise ValueError("unknown or out-of-order journal disposition")
    if not all(evaluations) or actions != [s["actions"] for s in plan]:
        raise ValueError("journal sends do not reproduce all six seats' recorded plan")
    return {"evaluations_per_seat": evaluations, "sends_per_seat": list(map(len, actions)),
            "withheld_by_reason": withheld}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    source = p.add_mutually_exclusive_group(required=True)
    source.add_argument("--reference", type=Path, help="reference directory containing receipt.json")
    source.add_argument("--bootstrap", help="CE bootstrap for a new six-owned-seat reference capture")
    p.add_argument("--sessions", type=Path, help="private DPAPI session file; a new path creates six test seats")
    p.add_argument("--plan", required=True, type=Path, help="captured input plan, or roster plan for --ai")
    p.add_argument("--ai", action="store_true", help="record public policy decisions using an AI-capable client")
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument("--client", type=Path, help="six_seat_client executable to run with --self-host")
    mode.add_argument("--candidate", type=Path, help="compare an existing candidate capture")
    p.add_argument("--output", required=True, type=Path, help="new directory")
    p.add_argument("--first-wave-at-ms", type=int)
    p.add_argument("--input-delay-ms", type=int)
    p.add_argument("--position-tolerance", type=float, default=0.05)
    p.add_argument("--fail-on-difference", action="store_true",
                   help="write the report and exit with code 2 on a projected or terminal mismatch")
    args = p.parse_args()
    if not math.isfinite(args.position_tolerance) or args.position_tolerance < 0:
        p.error("position tolerance must be finite and nonnegative")
    if any(v is not None and (v < 0 or args.client is None)
           for v in (args.first_wave_at_ms, args.input_delay_ms)):
        p.error("timing overrides require --client and nonnegative values")
    if args.bootstrap and not (args.client and args.sessions):
        p.error("--bootstrap requires --client and --sessions")
    if args.sessions and not args.bootstrap:
        p.error("--sessions requires --bootstrap")
    if args.ai and not args.bootstrap:
        p.error("--ai generates a new reference; use its recorded plan for offline replay")
    args.plan = args.plan.resolve(strict=True)
    args.output.mkdir(parents=True, exist_ok=False)
    if args.ai:
        roster = json.loads(args.plan.read_bytes())["seats"]
        if len(roster) != 6:
            p.error("--ai requires a six-seat roster")
        roster = [{"hero": seat["hero"], "team": seat.get("team"), "actions": []} for seat in roster]
        args.plan = args.output.resolve() / "ai-roster.json"
        args.plan.write_text(json.dumps({"seats": roster}, indent=2), encoding="utf-8")
    if args.bootstrap:
        match = args.output / "private-match.json"
        match_receipt = args.output / "matchmaking.json"
        subprocess.run([sys.executable, Path(__file__).with_name("ce_exact_group.py"),
                        "--mode", "blitz_pvp_pure", "--bootstrap", args.bootstrap,
                        "--receipt", match_receipt, "--match-output", match,
                        "--session-file", args.sessions,
                        "--measure-sites", "--exit-post-match"], check=True)
        assignment = json.loads(match_receipt.read_bytes())
        if not (assignment["status"] == "six-seats-playing" and assignment["same_offer_uuid"]
                and assignment["exact_roster_responses"] == 6):
            raise ValueError("all six owned seats must witness the same private match")
        args.reference = args.output / "reference"
        command = [args.client.resolve(), "--transport", "native-control", "--match", match,
                   "--plan", args.plan, "--output", args.reference]
        if args.ai:
            args.plan = args.output.resolve() / "ai-plan.json"
            command.extend(["--ai-plan-out", args.plan])
        subprocess.run(command, check=True)
    raw = args.plan.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    document = json.loads(raw)
    plan = document["seats"]
    ref = load(args.reference.resolve(), plan, digest)
    recorded = document.get("recorded")
    if args.ai and not recorded:
        raise ValueError("AI capture did not export policy provenance")
    if recorded and (recorded["source"] != "built_in_hero_policy"
                     or recorded["reference_room"] != ref.receipt["room"]
                     or recorded["timing_origin"] != "action_origin"):
        raise ValueError("recorded policy plan provenance differs from the reference")
    policy = verify_policy_journal(args.reference.resolve(), recorded, plan) if recorded else None
    candidate = args.candidate
    if args.client:
        candidate = args.output / "candidate"
        cmd = [args.client.resolve(), "--self-host", "--transport", "native-control",
               "--reference-roster", args.reference.resolve() / "receipt.json",
               "--self-host-match-id", ref.receipt["room"], "--plan", args.plan.resolve(),
               "--output", candidate.resolve()]
        for flag, value in (("--first-wave-at-ms", args.first_wave_at_ms),
                            ("--input-delay-ms", args.input_delay_ms)):
            if value is not None:
                cmd.extend([flag, str(value)])
        subprocess.run(cmd, check=True)
    local = load(candidate.resolve(), plan, digest, allow_early_end=bool(recorded))
    if (ref.receipt["room"] != local.receipt["room"] or ref.receipt["mode"] != local.receipt["mode"] or ref.roster != local.roster
            or [s["team"] for s in ref.seats] != [s["team"] for s in local.seats]):
        raise ValueError("match UUID, mode, hero templates or seat teams differ")
    views = []
    for i in range(6):
        a, a_gaps, a_ignored = project(ref.streams[i], ref.roles, ref.receipt["action_origin_capture_ms"])
        b, b_gaps, b_ignored = project(local.streams[i], local.roles, local.receipt["action_origin_capture_ms"])
        diffs, timings = compare_view(a, b, args.position_tolerance)
        raw_counts = [Counter(f.opcode for f in cap.streams[i]) for cap in (ref, local)]
        coverage = {f"0x{op:04x}": [c[op] for c in raw_counts]
                    for op in sorted(raw_counts[0].keys() | raw_counts[1].keys())}
        one_sided = {}
        for cap, counts, other, side in ((ref, raw_counts[0], raw_counts[1], "reference"),
                                         (local, raw_counts[1], raw_counts[0], "candidate")):
            for op in sorted(counts.keys() - other.keys()):
                frame = next(f for f in cap.streams[i] if f.opcode == op)
                one_sided[f"0x{op:04x}"] = {"side": side, "count": counts[op], "seq": frame.sequence,
                                            "ms": frame.capture_ms - cap.receipt["action_origin_capture_ms"]}
        end_ms = min(cap.streams[i][-1].capture_ms - cap.receipt["action_origin_capture_ms"]
                     for cap in (ref, local))
        ref_damage, local_damage = (damage_totals(events, end_ms) for events in (a, b))
        damage = [{"source": pair[0], "target": pair[1], "reference": ref_damage.get(pair),
                   "candidate": local_damage.get(pair)} for pair in sorted(ref_damage.keys() | local_damage.keys())]
        if diffs:
            for side, cap in (("reference", ref), ("candidate", local)):
                diffs[0][f"{side}_preceding_inputs"] = preceding_inputs(diffs[0][side], cap, plan)
        views.append({"seat": i, "hero": plan[i]["hero"], "first_observed_difference": next(iter(diffs), None),
                      "opening_heroes": [opening_heroes(cap.streams[i], cap.roles) for cap in (ref, local)],
                      "nonhero_visibility": compare_observers(ref, local, i),
                      "visibility_inventory": [visibility_inventory(cap.streams[i], cap.seats)
                                               for cap in (ref, local)],
                      "received_opcode_counts_reference_candidate": coverage,
                      "one_sided_opcodes": one_sided,
                      "damage_window_ms": [0, end_ms], "observed_damage_by_pair": damage,
                      "first_difference_by_actor_and_kind": diffs, "max_time_drift_in_matching_prefix_ms": timings,
                      "reference_input_offsets_ms": ref.sends[i], "candidate_input_offsets_ms": local.sends[i],
                      "unresolved_events": [a_gaps, b_gaps], "uncompared_opcodes": [a_ignored, b_ignored]})
    report = {"plan_sha256": digest, "plan_file": str(args.plan), "room": ref.receipt["room"],
              "mode": ref.receipt["mode"], "policy_journal": policy, "reference": str(args.reference.resolve()),
              "candidate": str(candidate.resolve()), "position_tolerance": args.position_tolerance,
              "candidate_unsent_after_end": local.unsent,
              "candidate_clock": {k: local.receipt.get(k) for k in
                                  ("start_marker", "first_wave_at_ms", "input_delay_ms")},
              "finish": [[cap.receipt["finish_reason"], cap.receipt["winner_wire_team"]] for cap in (ref, local)],
              "incomplete_birth_groups": [ref.incomplete_birth_groups, local.incomplete_birth_groups], "views": views}
    if args.client:
        with args.client.open("rb") as binary:
            report["client_sha256"] = hashlib.file_digest(binary, "sha256").hexdigest()
    dest = args.output / "comparison.json"
    dest.write_text(json.dumps(report, indent=2, allow_nan=False), encoding="utf-8")
    print(dest.resolve())
    for view in views:
        first = view["first_observed_difference"]
        print(view["seat"], view["hero"], (first["actor"], first["kind"], first["ordinal"])
              if first else "no projected differences")
    if args.fail_on_difference and (local.unsent or report["finish"][0] != report["finish"][1]
                                    or any(v["first_observed_difference"] or v["nonhero_visibility"]["different_state_order"] for v in views)):
        sys.exit(2)


if __name__ == "__main__":
    main()

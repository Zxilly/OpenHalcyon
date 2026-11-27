"""Align Standard Blitz lane births and trace each minion across six TCP views."""
import argparse
from collections import defaultdict
import hashlib
from itertools import zip_longest
import json
from pathlib import Path
import struct

from audit_six_seat_observers import Opcode, read_frames, capture_path
from compare_six_seat_health import (
    ACTOR_DEAD, ACTOR_DEATH, ACTOR_RESPAWN, ACTOR_UNDEAD, DETONATE, ENTITY_SPAWN,
    FIRE_HOMING, LANE_MINION_SKIN,
)


LANE_TEMPLATES = (289, 289, 288, 287)
BIRTH_WAVE_GAP_MS = 12_000
WITNESS_WINDOW_MS = 40
MAX_SHOT_CANDIDATE_MS = 1_500
DESTROY_ENTITY = 0x040B
APPLY_BUFF_COMPACT = 0x043E
BUFF_REVEALED = 61
ITEM_GRANT = 0x043D
ITEM_ACTIVATION_REQUESTS = {0x0448, 0x0449, 0x044A}
ITEM_CONSUMED = 0x044B
LIFE_STATE = {ACTOR_UNDEAD: "undead", ACTOR_DEAD: "dead_state",
              ACTOR_RESPAWN: "respawn", DESTROY_ENTITY: "destroy"}


def lane_identity(births):
    """Bind only complete four-record groups; fog/redeclarations cannot invent births."""
    identities, incomplete = {}, []
    for team, rows in sorted(births.items()):
        groups = []
        for actor, row in sorted(rows.items(), key=lambda item: item[1]["at_ms"]):
            if not groups or row["at_ms"] - groups[-1][-1][1]["at_ms"] > BIRTH_WAVE_GAP_MS:
                groups.append([])
            groups[-1].append((actor, row))
        for wave, group in enumerate(groups, 1):
            if tuple(row["template"] for _, row in group) != LANE_TEMPLATES:
                incomplete.append({"observed_wave": wave, "team": team, "births": group})
                # A missing group can also make all later ordinals ambiguous.
                break
            for ordinal, (actor, row) in enumerate(group, 1):
                identities[actor] = {**row, "wave": wave, "team": team, "ordinal": ordinal,
                                     "role": f"w{wave}/t{team}/b{ordinal}"}
    return identities, incomplete


def release_reveal_instance(following, actor):
    """Recognize the contiguous native Play / caster Position / self-Revealed sequence."""
    if len(following) != 2:
        return None
    position, buff = following
    if (position.opcode != Opcode.MOVE_POSITION or buff.opcode != APPLY_BUFF_COMPACT
            or len(position.body) not in (12, 14) or len(buff.body) not in (16, 22)):
        return None
    caster, = struct.unpack_from(">I", position.body)
    target, source, _, instance, definition = struct.unpack_from(">IIHIH", buff.body)
    if caster == target == source == actor and definition == BUFF_REVEALED:
        return instance
    return None


def merge_witnesses(rows, observers=frozenset()):
    """Combine matching nearby receipts, retaining every socket sequence and time."""
    grouped = defaultdict(list)
    for kind, evidence in rows:
        grouped[kind].append(evidence)
    events = []
    for signature, observations in grouped.items():
        by_instance = defaultdict(list)
        for row in observations:
            if "reveal_instance" in row:
                by_instance[row["reveal_instance"]].append(row)
        complete = {instance for instance, group in by_instance.items()
                    if len(group) == len(observers) and {r["observer"] for r in group} == observers}
        for instance in sorted(complete):
            events.append((signature, sorted(by_instance[instance], key=lambda r: r["at_ms"])))
        clusters = []
        for row in sorted(observations, key=lambda witness: witness["at_ms"]):
            if row.get("reveal_instance") in complete:
                continue
            candidates = [c for c in clusters
                          if row["at_ms"] - c[0]["at_ms"] <= WITNESS_WINDOW_MS
                          and all(w["observer"] != row["observer"] for w in c)]
            if candidates:
                candidates[-1].append(row)
            else:
                clusters.append([row])
        events.extend((signature, cluster) for cluster in clusters)
    return sorted(events, key=lambda item: item[1][0]["at_ms"])


def scan_views(streams, origin, heroes):
    births = defaultdict(dict)
    declarations = {}
    raw = []
    for observer, frames in streams.items():
        slots, shots = {}, {}
        frames = list(frames)
        for index, frame in enumerate(frames):
            op, body = frame.opcode, frame.body
            stamp = {"observer": observer, "sequence": frame.sequence,
                     "at_ms": frame.capture_ms - origin}
            if op == ENTITY_SPAWN:
                template, skin, actor = frame.unpack(">III", (122, 126))
                slots[body[116]] = actor
                team, pristine = body[121], body[117]
                declarations.setdefault(actor, (template, team))
                if template in LANE_TEMPLATES and skin == LANE_MINION_SKIN and team in (1, 2) and pristine == 1:
                    x, _, z = struct.unpack_from(">fff", body, 12)
                    if abs(x - (-71.28 if team == 1 else 71.28)) < 0.05 and abs(z - 12.93) < 0.05:
                        previous = births[team].get(actor)
                        if previous is None or stamp["at_ms"] < previous["at_ms"]:
                            births[team][actor] = {**stamp, "template": template, "level": body[119]}
            elif op == Opcode.HERO_SPAWN:
                _, _, actor, _ = frame.unpack(">IIII", (746, 750))
                slots[body[745]] = actor
            elif op in LIFE_STATE:
                actor, = struct.unpack_from(">I", body)
                raw.append(((LIFE_STATE[op], None, actor), stamp))
                if op == DESTROY_ENTITY:
                    slots = {slot: occupant for slot, occupant in slots.items() if occupant != actor}
            elif op == Opcode.PLAY_TARGET_ABILITY:
                source, target, selector = frame.unpack(">IIB", (9, 14))
                instance = release_reveal_instance(frames[index + 1:index + 3], source)
                if instance is not None:
                    stamp["reveal_instance"] = instance
                raw.append((("release", source, target, selector), stamp))
            elif op == FIRE_HOMING:
                shot, profile, scalar, definition, source_slot, repeated, target_slot = frame.unpack(
                    ">IIfHBBB", (17, 22))
                source = slots.get(source_slot) if source_slot == repeated else None
                target = slots.get(target_slot)
                shots[shot] = source, target
                raw.append((("fire", source, target, shot, profile, scalar, definition),
                            {**stamp, "slots": [source_slot, repeated, target_slot]}))
            elif op == DETONATE:
                shot, = struct.unpack_from(">I", body)
                source, target = shots.get(shot, (None, None))
                raw.append((("detonate", source, target, shot), stamp))
            elif op == Opcode.HEALTH_IMPACT:
                target, source, amount, word, damage_class, flags = frame.unpack(
                    ">IIfHBB", (16, 22))
                if amount < 0:
                    raw.append((("impact", source, target, amount, word, damage_class, flags), stamp))
            elif op == ACTOR_DEATH:
                target, source = frame.unpack(">II", (8, 14))
                raw.append((("death", source, target), stamp))
    identities, incomplete = lane_identity(births)

    def role(actor):
        if actor in identities:
            return identities[actor]["role"]
        if actor in heroes:
            return f"hero/{heroes[actor]}"
        if actor is None:
            return "unresolved_slot"
        if actor in declarations:
            template, team = declarations[actor]
            return f"unbound/{team}/{template}/{actor}"
        return f"undeclared/{actor}"

    events = []
    unresolved_shots = []
    for signature, witnesses in merge_witnesses(raw, set(streams)):
        kind, source, target, *payload = signature
        event = {"kind": kind, "source": role(source), "target": role(target),
                 "source_actor": source, "target_actor": target, "payload": payload,
                 "at_ms": witnesses[0]["at_ms"], "witnesses": witnesses}
        if kind in ("fire", "detonate") and (source is None or target is None):
            unresolved_shots.append(event)
        if source in identities or target in identities:
            events.append(event)
    # A shot may also have an unbound view after the slot was hidden. Carry the
    # actual projectile ID to expose it, without merging that view's identities.
    resolved_ids = {e["payload"][0] for e in events if e["kind"] in ("fire", "detonate")}
    unresolved_shots = [e for e in unresolved_shots if e["payload"][0] in resolved_ids]

    histories = []
    for actor, identity in identities.items():
        outgoing = [e for e in events if e["source_actor"] == actor]
        incoming = [e for e in events if e["target_actor"] == actor]
        commits, totals = [], {}
        for e in outgoing:
            if e["kind"] in ("release", "fire") and e["target_actor"] is not None:
                if not commits or commits[-1]["target"] != e["target"]:
                    commits.append(e)
            if e["kind"] == "impact":
                record = totals.setdefault(e["target"], {"hits": 0, "damage": 0.0, "first": e})
                record["hits"] += 1
                record["damage"] -= e["payload"][0]
        histories.append({**identity, "actor": actor, "target_commitments": commits,
                          "damage_by_target": totals, "events": outgoing,
                          "deaths": [e for e in incoming if e["kind"] == "death"],
                          "other_life_frames": [e for e in incoming if e["kind"] in LIFE_STATE.values()]})

    fires_by_pair = defaultdict(list)
    for event in events:
        key = event["source_actor"], event["target_actor"]
        if event["kind"] == "fire":
            fires_by_pair[key].append(event)
        elif event["kind"] == "impact":
            event["possible_projectile_ids"] = [
                prior["payload"][0] for prior in fires_by_pair[key]
                if 0 <= event["at_ms"] - prior["at_ms"] <= MAX_SHOT_CANDIDATE_MS
            ]
    def first(kinds, target_prefix):
        return next((e for e in events if e["kind"] in kinds
                     and e["source_actor"] in identities and e["target"].startswith(target_prefix)), None)

    return {"minions": sorted(histories, key=lambda h: (h["wave"], h["team"], h["ordinal"])),
            "events": events, "incomplete_birth_groups": incomplete,
            "unresolved_related_shots": unresolved_shots,
            "firsts": {
                "lane_vs_lane_commitment": first(("release", "fire"), "w"),
                "lane_vs_lane_impact": first(("impact",), "w"),
                "lane_to_hero_commitment": first(("release", "fire"), "hero/"),
                "lane_to_hero_impact": first(("impact",), "hero/"),
                "lane_to_gwen_commitment": first(("release", "fire"), "hero/Gwen"),
                "lane_to_gwen_impact": first(("impact",), "hero/Gwen"),
            }}


def read_capture(root, plan, plan_hash):
    root = root.resolve()
    receipt = json.loads((root / "receipt.json").read_text(encoding="utf-8-sig"))
    seats = receipt["seats"]
    if receipt["plan_sha256"] != plan_hash:
        raise ValueError(f"{root.name}: plan hash mismatch")
    if len(seats) != 6 or {s["plan_seat"] for s in seats} != set(range(6)):
        raise ValueError(f"{root.name}: incomplete observer set")
    streams, roles, commands, baseline = {}, {}, {}, {}
    for seat in seats:
        observer = seat["plan_seat"]
        streams[observer] = read_frames(root, seat["wire"], seat["game_down_ms"])
        actor = seat["actor"]
        roles[actor] = plan[observer]["hero"]
        upstream = json.loads(capture_path(root, seat["game_up"]).read_text(encoding="utf-8-sig"))
        spawn = next((f for f in streams[observer] if f.opcode == Opcode.HERO_SPAWN
                      and struct.unpack_from(">I", f.body, 8)[0] == actor), None)
        if spawn:
            baseline[observer] = {
                "hero": roles[actor], "spawn_sequence": spawn.sequence,
                "initial_hp_and_max_layers": struct.unpack_from(">ffff", spawn.body, 42),
                "level": struct.unpack_from(">f", spawn.body, 294)[0],
                "armor_layers": struct.unpack_from(">fff", spawn.body, 190),
                "shield_layers": struct.unpack_from(">fff", spawn.body, 202),
                "weapon_layers": struct.unpack_from(">fff", spawn.body, 214),
                "own_item_grants": [
                    {"at_ms": f.capture_ms - receipt["action_origin_capture_ms"],
                     "sequence": f.sequence, "item": struct.unpack_from(">I", f.body, 4)[0]}
                    for f in streams[observer] if f.opcode == ITEM_GRANT
                    and len(f.body) in (12, 14) and struct.unpack_from(">I", f.body)[0] == actor
                ],
                "own_item_activation_requests": [
                    row for row in upstream if row["opcode"] in ITEM_ACTIVATION_REQUESTS
                ],
                "own_consumed_items": [
                    {"at_ms": f.capture_ms - receipt["action_origin_capture_ms"],
                     "sequence": f.sequence, "item": struct.unpack_from(">I", f.body, 4)[0]}
                    for f in streams[observer] if f.opcode == ITEM_CONSUMED
                    and len(f.body) in (10, 14) and struct.unpack_from(">I", f.body)[0] == actor
                ],
            }
        commands[observer] = [row for row in upstream if row.get("scheduled_ms") is not None]
    return {"capture": root.name, "path": str(root), "room": receipt["room"],
            "finish": receipt["finish_reason"],
            "plan_sha256": plan_hash, "initial_hero_baselines": baseline,
            "action_origin_capture_ms": receipt["action_origin_capture_ms"],
            "scheduled_inputs": commands, "hero_roles": roles,
            **scan_views(streams, receipt["action_origin_capture_ms"], roles)}


def hero_hit_differences(reference, candidate, cutoff_ms):
    """Compare the hits each seat actually received, preserving lane identity."""
    def ledger(capture):
        hits = defaultdict(list)
        for event in capture["events"]:
            if event["kind"] != "impact" or not event["target"].startswith("hero/"):
                continue
            amount = -event["payload"][0]
            if amount <= 0:
                continue
            for witness in event["witnesses"]:
                if witness["at_ms"] <= cutoff_ms:
                    key = witness["observer"], event["source"], event["target"]
                    hits[key].append((witness["sequence"], witness["at_ms"], amount))
        return hits

    expected, observed = ledger(reference), ledger(candidate)
    differences = []
    for key in sorted(expected.keys() | observed.keys()):
        before, after = sorted(expected[key]), sorted(observed[key])
        if [row[2] for row in before] == [row[2] for row in after]:
            continue
        seat, source, target = key
        differences.append({"observer": seat, "source": source, "target": target,
                            "reference_hits": [(ms, amount) for _, ms, amount in before],
                            "candidate_hits": [(ms, amount) for _, ms, amount in after],
                            "damage_delta": sum(row[2] for row in after) - sum(row[2] for row in before)})
    return differences


def lane_phase_comparison(reference, candidate, actors):
    """Compare each observer's Play, muzzle and HP sequences independently."""
    def ledger(capture):
        groups = defaultdict(list)
        for event in capture["events"]:
            phase = event["kind"]
            if event["source"] not in actors or phase not in ("release", "fire", "impact"):
                continue
            for witness in event["witnesses"]:
                record = {"sequence": witness["sequence"], "at_ms": witness["at_ms"],
                          "target": event["target"]}
                if phase == "impact":
                    record["damage"] = -event["payload"][0]
                elif phase == "fire":
                    record["scalar"] = event["payload"][2]
                groups[witness["observer"], event["source"], phase].append(record)
        for records in groups.values():
            target_counts = defaultdict(int)
            records.sort(key=lambda row: row["sequence"])
            for record in records:
                target_counts[record["target"]] += 1
                record["target_ordinal"] = target_counts[record["target"]]
        return groups

    expected, actual = ledger(reference), ledger(candidate)
    result = []
    for seat, source, phase in sorted(expected.keys() | actual.keys()):
        key = seat, source, phase
        rows = []
        for ordinal, (left, right) in enumerate(zip_longest(expected[key], actual[key]), 1):
            rows.append({"ordinal": ordinal, "reference": left, "candidate": right,
                         "delta_ms": right["at_ms"] - left["at_ms"] if left and right else None})
        result.append({"observer": seat, "source": source, "phase": phase, "observations": rows})
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--capture-plan", action="append", default=[], metavar="CAPTURE_PATH=PLAN_FILE")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--hero-hit-cutoff-ms", type=int,
                        help="compare per-seat lane damage to heroes through this action-relative time, inclusive")
    parser.add_argument("--compare-lane-actor", action="append", default=[], metavar="ROLE",
                        help="compare each observed play, projectile launch and hit by ordinal for a lane role")
    parser.add_argument("captures", type=Path, nargs="+")
    args = parser.parse_args()
    if args.compare_lane_actor and len(args.captures) < 2:
        parser.error("--compare-lane-actor requires at least two captures")
    if args.hero_hit_cutoff_ms is not None and (args.hero_hit_cutoff_ms < 0 or len(args.captures) < 2):
        parser.error("--hero-hit-cutoff-ms requires a nonnegative cutoff and at least two captures")
    overrides = {}
    for value in args.capture_plan:
        name, separator, path = value.partition("=")
        capture = Path(name).resolve()
        if not separator or capture in overrides or capture not in {root.resolve() for root in args.captures}:
            parser.error("provide one plan override per capture path")
        overrides[capture] = Path(path)
    captures = []
    for root in args.captures:
        plan_bytes = overrides.get(root.resolve(), args.plan).read_bytes()
        plan = json.loads(plan_bytes)["seats"]
        captures.append(read_capture(root, plan, hashlib.sha256(plan_bytes).hexdigest()))
    result = {
        "version": 1,
        "same_plan_bytes": len({capture["plan_sha256"] for capture in captures}) == 1,
        "clock": "Host receipt offsets from the scheduled-action origin; simultaneous cross-socket order is uncertain.",
        "witnesses": "Releases with one matching self-Revealed instance on every socket share an event. Other receipts use a bounded same-payload merge. Absence is a coverage gap.",
        "pairing": "An impact does not carry a projectile ID. Candidate shots use witnessed actor pair and time.",
        "captures": captures,
    }
    if args.compare_lane_actor:
        roles = set(args.compare_lane_actor)
        known = {actor["role"] for capture in captures for actor in capture["minions"]}
        if missing := sorted(roles - known):
            parser.error(f"lane roles absent from every capture: {', '.join(missing)}")
        result["lane_phase_comparison"] = {
            "reference": captures[0]["path"],
            "candidates": [{"path": candidate["path"],
                            "groups": lane_phase_comparison(captures[0], candidate, roles)}
                           for candidate in captures[1:]],
        }
    if args.hero_hit_cutoff_ms is not None:
        result["hero_hit_comparison"] = {
            "cutoff_ms": args.hero_hit_cutoff_ms, "reference": captures[0]["path"],
            "candidates": [{"path": candidate["path"],
                            "differences": hero_hit_differences(captures[0], candidate, args.hero_hit_cutoff_ms)}
                           for candidate in captures[1:]],
        }
    with args.output.open("x", encoding="utf-8") as stream:
        json.dump(result, stream, indent=2, allow_nan=False)
        stream.write("\n")


if __name__ == "__main__":
    main()

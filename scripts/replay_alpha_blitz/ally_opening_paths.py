"""Bounded friendly movement from live stock route and combat evidence."""
import argparse
import json
from pathlib import Path
import struct


def collect(ordered, roster, include_opposing_first_seat=False, handoff_basic=False):
    selected = (1, 2, 3) if include_opposing_first_seat else (1, 2)
    allies = {roster[seat]["actor"]: (seat, roster[seat]["slot"]) for seat in selected}
    by_slot = {slot: actor for actor, (_, slot) in allies.items()}
    timestamps = {}
    routes = {actor: [] for actor in allies}
    handoffs = {}
    minions = {}
    birth_counts = {}
    with ordered.open(encoding="utf-8") as stream:
        for line in stream:
            row = json.loads(line)
            seconds, chunk = row["seconds"], row["chunk"]
            if seconds > 45:
                break
            if timestamps.setdefault(chunk, row["time_bits"]) == row["time_bits"]:
                continue
            body = bytes.fromhex(row["body_hex"])
            evidence = {key: row[key] for key in ("sequence", "seconds", "opcode")}
            kind = row["name"]
            if kind == "EntitySpawn" and len(body) in (122, 126) and len(minions) < 8:
                template, _, actor, x, _, z = struct.unpack_from(">IIIfff", body)
                team = body[121]
                if template in (287, 288, 289) and team in (1, 2) and (
                    abs(abs(x) - 71.28) < .01 and abs(z - 12.93) < .01
                ) and actor not in minions:
                    key = team - 1, template
                    ordinal = birth_counts.get(key, 0)
                    birth_counts[key] = ordinal + 1
                    minions[actor] = (*key, ordinal)
            if kind in ("MoveTo", "MoveToServerAuthoritative") and body[0] in by_slot:
                actor = by_slot[body[0]]
                if actor in handoffs:
                    continue
                x, z = struct.unpack_from(">ff", body, 1)
                if kind == "MoveToServerAuthoritative":
                    z = struct.unpack_from(">f", body, 9)[0]
                routes[actor].append(dict(action="move_ally", evidence=evidence,
                                          source_actor=actor, local_seat=allies[actor][0],
                                          destination_xz=[x, z]))
            if kind not in ("PlayTargetAbility", "PlayPointAbility", "PlayAbility") or len(body) < 4:
                continue
            actor, = struct.unpack_from(">I", body)
            if actor in allies and actor not in handoffs:
                seat = allies[actor][0]
                handoffs[actor] = dict(action="release_ally", local_seat=seat,
                                       source_actor=actor, evidence=evidence)
                expected_basic = {281: (15, 16, 17), 267: (7, 8, 9)}.get(roster[seat]["template"], ())
                if handoff_basic and kind == "PlayTargetAbility" and len(body) >= 9 and body[8] in expected_basic:
                    target, = struct.unpack_from(">I", body, 4)
                    if target in minions:
                        handoffs[actor]["first_wave_attack"] = minions[target]
    candidates = []
    for actor, witnessed in routes.items():
        if witnessed and witnessed[0]["evidence"]["seconds"] < 20.0 and actor in handoffs:
            candidates.extend(witnessed + [handoffs[actor]])
    return sorted(candidates, key=lambda row: row["evidence"]["sequence"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("ordered", "roster", "output"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--opposing-first-seat", action="store_true")
    parser.add_argument("--handoff-basic", action="store_true")
    args = parser.parse_args()
    roster = json.loads(args.roster.read_text(encoding="utf-8"))
    with args.output.open("x", encoding="utf-8") as out:
        for row in collect(args.ordered, roster, args.opposing_first_seat, args.handoff_basic):
            out.write(json.dumps(row, allow_nan=False) + "\n")


if __name__ == "__main__":
    main()

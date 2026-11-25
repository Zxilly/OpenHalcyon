"""Bounded friendly movement from live stock route and combat evidence."""
import argparse
import json
from pathlib import Path
import struct


def collect(ordered, roster):
    allies = {row["actor"]: (seat, row["slot"]) for seat, row in enumerate(roster[1:3], 1)}
    by_slot = {slot: actor for actor, (_, slot) in allies.items()}
    timestamps = {}
    routes = {actor: [] for actor in allies}
    handoffs = {}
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
                handoffs[actor] = dict(action="release_ally", local_seat=allies[actor][0],
                                       source_actor=actor, evidence=evidence)
    candidates = []
    for actor, witnessed in routes.items():
        if witnessed and witnessed[0]["evidence"]["seconds"] < 20.0 and actor in handoffs:
            candidates.extend(witnessed + [handoffs[actor]])
    return sorted(candidates, key=lambda row: row["evidence"]["sequence"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("ordered", "roster", "output"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    roster = json.loads(args.roster.read_text(encoding="utf-8"))
    with args.output.open("x", encoding="utf-8") as out:
        for row in collect(args.ordered, roster):
            out.write(json.dumps(row, allow_nan=False) + "\n")


if __name__ == "__main__":
    main()

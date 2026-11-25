"""Extract the six authenticated-scene roster slots from verified stock Blitz evidence."""
import argparse
import json
from pathlib import Path
import struct


def extract_roster(ordered, status):
    if status.get("mode") != "*GameMode_Blitz_SoloBots*" or status.get("template") != 268:
        raise ValueError("paired replay requires self-Alpha Blitz Solo Bots")
    if status.get("state") != "completed" or not status.get("ordered_roundtrip_verified"):
        raise ValueError("paired replay requires verified completed ordered evidence")
    owner = status["actor"]
    heroes = {}
    with ordered.open(encoding="utf-8") as stream:
        for line in stream:
            row = json.loads(line)
            if row["chunk"] != 0 or row["seconds"] != 0:
                break
            if row["opcode"] != "0x03F3":
                continue
            body = bytes.fromhex(row["body_hex"])
            if len(body) < 746:
                raise ValueError("short initial HeroSpawn")
            template, _, actor, team = struct.unpack_from(">IIII", body)
            slot = body[745]
            if actor in heroes or template == 0 or team not in (1, 2):
                raise ValueError("conflicting initial hero registration")
            heroes[actor] = dict(actor=actor, template=template, wire_team=team,
                                 slot=slot, sequence=row["sequence"])
    if len(heroes) != 6 or len({hero["slot"] for hero in heroes.values()}) != 6:
        raise ValueError("expected six distinct initial scene slots")
    ordered_heroes = sorted(heroes.values(), key=lambda hero: (hero["wire_team"], hero["slot"]))
    if len({(hero["wire_team"], hero["template"]) for hero in ordered_heroes}) != 6:
        raise ValueError("mirrored templates within a team are ambiguous for this adapter")
    if (ordered_heroes[0]["actor"], ordered_heroes[0]["template"]) != (owner, 268):
        raise ValueError("adapter expects Alpha in the first blue slot")
    if [hero["wire_team"] for hero in ordered_heroes] != [1, 1, 1, 2, 2, 2]:
        raise ValueError("expected three hero slots on both teams")
    return ordered_heroes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ordered", type=Path)
    parser.add_argument("status", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    status = json.loads(args.status.read_text(encoding="utf-8"))
    roster = extract_roster(args.ordered, status)
    args.output.mkdir(exist_ok=True)
    with (args.output / "roster.json").open("x", encoding="utf-8") as output:
        json.dump(roster, output, indent=2)
        output.write("\n")
    with (args.output / "roster.tsv").open("x", encoding="ascii") as output:
        for hero in roster:
            output.write(f'{hero["template"]}\t{hero["wire_team"] - 1}\n')


if __name__ == "__main__":
    main()

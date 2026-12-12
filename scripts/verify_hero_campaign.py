#!/usr/bin/env python3
"""Independently check a completed seeded gameplay campaign and its host VGRs."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
from uuid import UUID

SEATS = 6
HEROES = 57


def load(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def verify_archive(room_dir, entry):
    outcome = entry["outcome"]
    manifest = load(room_dir / "replay_manifest.json")
    segments = list(room_dir.glob("seat-0-*"))
    if len(segments) != 1:
        raise ValueError(f"{room_dir.name}: expected exactly one recorded generation")
    digest = hashlib.sha256()
    for chunk in manifest["chunks"]:
        name = chunk["file_name"]
        if name not in (f"{chunk['index']:08}.vgr", f"{chunk['index']:08}.vgr.partial"):
            raise ValueError(f"{room_dir.name}: invalid manifest chunk name")
        with (segments[0] / name).open("rb") as file:
            for block in iter(lambda: file.read(1024 * 1024), b""):
                digest.update(block)
    if digest.hexdigest() != entry["replay_payload_digest"]:
        raise ValueError(f"{room_dir.name}: replay payload SHA-256 mismatch")
    if [p["hero"] for p in manifest["participants"]] != [h["hero"] for h in outcome["heroes"]]:
        raise ValueError(f"{room_dir.name}: recorded roster differs from authoritative roster")
    if any(not p["bot"] for p in manifest["participants"]):
        raise ValueError(f"{room_dir.name}: expected all seats to use AI")
    return dict(room=room_dir.name, payload_sha256=digest.hexdigest(), segment=segments[0].name)


def verify(root, toolchain, *, executable=None):
    campaign = load(root / "campaign.json")
    matches = campaign["matches"]
    if (campaign.get("complete") is not True or not campaign["repeat_verified"]
            or campaign["mode"] != "blitz_bots_solo"
            or campaign["distinct_heroes"] != HEROES or len(matches) != 10
            or campaign["ability_order"] != ["A", "B", "C"]):
        raise ValueError("expected the completed deterministic 57-hero Blitz campaign")
    rooms, names, payloads = [], set(), []
    layers = {
        name: set() for name in ("attempts", "accepted", "executed",
                                "releases_with_active_cooldown", "typed_effects")
    }
    for index, entry in enumerate(matches):
        outcome = entry["outcome"]
        room = str(UUID(outcome["room"]))
        if (outcome["seed_offset"] != (campaign["seed"] + index) % (1 << 64)
                or outcome["world_seed"] != UUID(room).int % (1 << 64)):
            raise ValueError(f"{room}: invalid match seed")
        roster = outcome["heroes"]
        if len(roster) != SEATS or any(len(hero["abilities"]) != 3 for hero in roster):
            raise ValueError(f"{room}: incomplete hero ability counters")
        for hero in roster:
            name = hero["hero"]
            names.add(name)
            for slot, counts in zip(campaign["ability_order"], hero["abilities"], strict=True):
                if (counts["attempts"] != counts["accepted"] + counts["rejected"]
                        or not 0 <= counts["typed_effects"] <= counts["executed"] <= counts["accepted"]
                        or not 0 <= counts["releases_with_active_cooldown"] <= counts["executed"]):
                    raise ValueError(f"{room}: inconsistent {name}/{slot} counters")
                for layer, seen in layers.items():
                    if counts[layer] > 0:
                        seen.add((name, slot))
        directory = root / room
        rooms.append(directory)
        payloads.append(verify_archive(directory, entry))
    if len(names) != HEROES or len(set(rooms)) != len(rooms):
        raise ValueError("invalid distinct room or hero coverage")

    source_root = Path(__file__).resolve().parents[1]
    command = [executable] if executable else [
        "cargo", "+" + toolchain, "run", "--locked", "--quiet", "-p", "halcyon-protocol",
        "--example", "campaign_replay_check", "--",
    ]
    command.extend(str(p.resolve()) for p in rooms)
    typed = json.loads(subprocess.check_output(command, cwd=source_root, text=True))
    for row, entry in zip(typed, matches, strict=True):
        outcome = entry["outcome"]
        expected = (outcome["room"], entry["replay_chunks"], entry["replay_records"],
                    outcome["final_tick"], outcome["winner"] + 1)
        actual = (row["room"], row["chunks"], row["records"], row["terminal_tick"],
                  row["winning_wire_team"])
        if actual != expected:
            raise ValueError(f"{row['room']}: typed terminal differs from authoritative outcome")
    cover = {name: {"covered": len(seen), "possible": HEROES * 3,
                    "missing": sorted((hero, slot) for hero in names
                                      for slot in campaign["ability_order"] if (hero, slot) not in seen)}
             for name, seen in layers.items()}
    return campaign, dict(seed=campaign["seed"], distinct_heroes=len(names), rooms=len(rooms),
                          natural_ability_coverage=cover,
                          verified_payloads=payloads, typed_terminal=typed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="completed campaign directory")
    parser.add_argument("--compare", type=Path, help="separate output from a second run of the same seed")
    parser.add_argument("--toolchain", default="1.100.0")
    args = parser.parse_args()
    try:
        campaign, report = verify(args.root, args.toolchain)
        if args.compare is not None:
            repeated, _ = verify(args.compare, args.toolchain)
            if campaign != repeated:
                raise ValueError("repeat run differs in campaign outcomes or VGR payload digests")
            report["separate_run_matches"] = True
    except (OSError, KeyError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"campaign verification failed: {error}\n")
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())

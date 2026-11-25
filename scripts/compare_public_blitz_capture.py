from pathlib import Path
import argparse
import hashlib
import json
import math
import re
import struct
from audit_six_seat_observers import read_frames, BASIC_SELECTORS


def typed(fmt, frames, op):
    size = struct.calcsize(fmt)
    return [
        (f, *struct.unpack_from(fmt, f.body))
        for f in frames
        if f.opcode == op and len(f.body) >= size
    ]


def load(root, plan, plan_hash):
    r = json.loads((root / "receipt.json").read_text())
    if r["plan_sha256"] != plan_hash:
        raise ValueError("receipt plan hash differs from the supplied plan")
    if len(r["seats"]) != 6:
        raise ValueError("receipt does not contain six observer streams")
    origin = r["action_origin_capture_ms"]
    entries = {}
    for s in r["seats"]:
        index = s.get("plan_seat")
        if index is None:
            index = int(re.fullmatch(r"seat-(\d+)-wire\.tsv", s["wire"])[1])
        assert index not in entries
        entries[index] = s
    actors = {idx: s["actor"] for idx, s in entries.items()}
    viewers = []
    for idx, s in sorted(entries.items()):
        actor = actors[idx]
        timing = s["game_up"].replace(".up.json", ".down-ms.json")
        frames = read_frames(root.resolve(), s["wire"], timing)
        upstream = json.loads((root / s["game_up"]).read_text())
        spawns = [
            (f, tt, eid, team)
            for f, tt, _, eid, team in typed(">IIII", frames, 0x3F3)
            if len(f.body) >= 746
        ]
        own_spawn = next(
            ((f, tpl, team) for f, tpl, eid, team in spawns if eid == actor), None
        )
        assert own_spawn and own_spawn[2] == s["team"] + 1
        own_selector = own_spawn[0].body[745]
        end = [
            {
                "sequence": f.sequence,
                "at_ms": f.capture_ms - origin,
                "winner_wire_team": team,
                "reason": reason,
            }
            for f, team, reason in typed(">IB", frames, 0x3F1)
            if reason != 8
        ]
        score = {}
        for f, key, value in typed(">II", frames, 0x041F):
            if key in (0x7C9DDF52, 0xE674F03D):
                score[str(key)] = value
        moves = [
            v
            for v in upstream
            if v["opcode"] == 0x3F5 and v.get("scheduled_ms") is not None
        ]
        assert len(moves) == 1
        move = moves[0]
        dest = struct.unpack_from(">ff", bytes.fromhex(move["body_hex"]))
        destination_frames = [
            {
                "sequence": f.sequence,
                "at_ms": f.capture_ms - origin,
                "destination": [x, z],
            }
            for f, sel, x, z in typed(">Bff", frames, 0x3F8)
            if f.capture_ms >= move["capture_ms"]
            and sel == own_selector
            and math.dist((x, z), dest) < 0.05
        ]
        corrections = [
            {"sequence": f.sequence, "at_ms": f.capture_ms - origin, "position": [x, z]}
            for f, en, x, z in typed(">Iff", frames, 0x42E)
            if en == actor and f.capture_ms >= move["capture_ms"]
        ]
        releases = typed(">IIB", frames, 0x415)
        impacts = typed(">IIfHBB", frames, 0x41E)
        interactions = []
        for src, p in enumerate(plan):
            for action in p["actions"]:
                kind = action["kind"]
                if kind not in {"attack", "cast_target"}:
                    continue
                target = action["target_seat"]
                a, b = actors[src], actors[target]
                sels = (
                    BASIC_SELECTORS[p["hero"]]
                    if kind == "attack"
                    else [action["selector"]]
                )
                first = next(
                    (
                        f
                        for f, source, receiver, sel in releases
                        if (source, receiver) == (a, b)
                        and sel in sels
                        and f.capture_ms - origin >= action["at_ms"] - 50
                    ),
                    None,
                )
                damage = [
                    {
                        "sequence": f.sequence,
                        "at_ms": f.capture_ms - origin,
                        "operand": v,
                        "school": school,
                    }
                    for f, receiver, source, v, word, school, flags in impacts
                    if first
                    and (source, receiver) == (a, b)
                    and v < 0
                    and 0 <= f.capture_ms - first.capture_ms <= 1500
                ]
                interactions.append(
                    {
                        "source": p["hero"],
                        "target": plan[target]["hero"],
                        "kind": kind,
                        "participant": idx in (src, target),
                        "first_release": None
                        if not first
                        else {
                            "sequence": first.sequence,
                            "at_ms": first.capture_ms - origin,
                        },
                        "damage_first_1500ms": damage[:6],
                    }
                )
        viewers.append(
            dict(
                plan_index=idx,
                hero=plan[idx]["hero"],
                native_seat=s["seat"],
                actor=actor,
                team=s["team"],
                frames=len(frames),
                stage={
                    f"{op:04x}": [
                        {"sequence": f.sequence, "at_ms": f.capture_ms - origin}
                        for f in frames
                        if f.opcode == op
                    ][:3]
                    for op in (0x46C, 0x46F, 0x470, 0x471, 0x46D, 0x3EF)
                },
                move_input_at_ms=move["capture_ms"] - origin,
                destination=dest,
                first_move_confirmation=destination_frames[:1],
                first_position_corrections=corrections[:3],
                interactions=interactions,
                terminal_packets=end,
                visible_score=[score.get(str(k)) for k in (0x7C9DDF52, 0xE674F03D)],
                surrender_boards=sum(f.opcode == 0x473 for f in frames),
                post_stats=sum(f.opcode == 0x48D for f in frames),
            )
        )
    return dict(
        room=r["room"],
        mode=r["mode"],
        plan_sha256=r["plan_sha256"],
        finish=r["finish_reason"],
        viewers=viewers,
    )


def main():
    parser = argparse.ArgumentParser(
        description="Compare the same six-seat plan across two wire captures."
    )
    parser.add_argument("--public", required=True, type=Path)
    parser.add_argument("--local", required=True, type=Path)
    parser.add_argument("--plan", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    plan_bytes = args.plan.read_bytes()
    plan_hash = hashlib.sha256(plan_bytes).hexdigest()
    plan = json.loads(plan_bytes)["seats"]
    if len(plan) != 6:
        raise ValueError("expected a six-seat plan")
    result = {
        "version": 1,
        "clock_note": "Host receive times relative to each match's scheduled-action epoch.",
        "source_note": "Public and local CLI TCP traces. Rendering is not observed.",
        "public": load(args.public, plan, plan_hash),
        "local": load(args.local, plan, plan_hash),
    }
    if result["public"]["plan_sha256"] != result["local"]["plan_sha256"]:
        raise ValueError("the two receipts do not bind the same action plan")
    with args.output.open("x", encoding="utf-8") as stream:
        json.dump(result, stream, indent=2, allow_nan=False)
        stream.write("\n")


if __name__ == "__main__":
    main()

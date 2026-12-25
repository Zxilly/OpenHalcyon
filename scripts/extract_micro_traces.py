#!/usr/bin/env python3
"""Derive the micro-trace fixtures from official captures, or verify them.

Each slice names a capture, the rows holding one short cause-and-effect chain
and the acting hero. The expected sequence is always decoded from those rows,
so a fixture cannot drift from the capture by hand edits.

Row numbers are 0-based and ranges include both ends.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import struct
import sys
from typing import Iterator, NamedTuple, Optional

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = Path("crates/game/tests/fixtures/micro_traces")
OPCODES = Path("crates/protocol/src/opcode.rs")
ARAL = "20260403_150848_ff8a37e1.jsonl"
RISE = "vgr_decoded.jsonl"

STOP_ACTOR = 0x03FB
PLAY_POINT_ABILITY = 0x0416
MODIFY_ATTRIBUTE = 0x041C
MODIFY_RESOURCE = 0x041D
HEALTH_IMPACT = 0x041E
ACTOR_DEATH = 0x0430
ACTOR_RESPAWN = 0x0432
RESPAWN_TIMER = 0x0433
LEVEL_UP = 0x0434
BUY_ITEM = 0x0439
ITEM_GRANT = 0x043D
APPLY_BUFF_COMPACT = 0x043E
APPLY_BUFF_EXTENDED = 0x043F
CANCEL_BUFF = 0x0445
ITEM_ACTIVATED = 0x044C

GOLD = 6


class CaptureError(ValueError):
    """The capture does not hold what a slice describes."""


class Slice(NamedTuple):
    id: str
    capture: str
    rows: tuple[int, int]
    actor: int
    opcodes: tuple[int, ...]
    mode: str
    subject_hero: str
    level: int
    pre_state: dict
    action: dict
    step_ticks: int
    # Buff definitions kept when the slice also holds unrelated grants.
    buffs: Optional[frozenset[int]] = None
    # (opcode, definition or None) pairs that must not appear.
    forbidden: tuple[tuple[int, Optional[int]], ...] = ()
    # Client that recorded the rows, relative to the actor: "subject" or "teammate".
    viewer: str = "subject"


def state(**changes) -> dict:
    """Setup applied before the action; `None` keeps the room's own value."""
    base = {"hp": None, "energy": None, "gold": None, "position": None, "items": [], "active_buffs": [],
            "target_hero": None, "target_position": None, "target_hp": None}
    return {**base, **changes}


SLICES = (
    Slice("aral_item_buy_weapon_blade", ARAL, (4014, 4017), 0x05DC,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE), "aral", "Idris", 1,
          state(gold=1000), {"kind": "buy_item", "item_id": 459}, 1),
    Slice("aral_item_buy_flat_hp", ARAL, (4032, 4035), 0x05E1,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE), "aral", "Lance", 1,
          state(gold=2500), {"kind": "buy_item", "item_id": 534}, 1),
    Slice("aral_cast_point_ability", ARAL, (5508, 5512), 0x05DC,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT), "aral", "Idris", 1,
          state(position=[-11.35, 4.26]), {"kind": "cast_point_ability", "slot": 1, "x": 3.0, "z": 0.0}, 12,
          viewer="teammate"),
    Slice("aral_level_up", ARAL, (11846, 11848), 0x05E1,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE), "aral", "Lance", 1,
          state(), {"kind": "grant_xp", "amount": 1000.0}, 1),
    Slice("aral_hero_death_clear", ARAL, (9707, 9724), 0x05DC,
          (HEALTH_IMPACT, ACTOR_DEATH, RESPAWN_TIMER, MODIFY_ATTRIBUTE), "aral", "Idris", 1,
          state(active_buffs=[259]), {"kind": "deal_lethal_damage", "damage": 100000.0}, 1,
          forbidden=((CANCEL_BUFF, 259),)),
    Slice("aral_hero_respawn", ARAL, (12568, 12571), 0x05DC,
          (ACTOR_RESPAWN, APPLY_BUFF_EXTENDED, APPLY_BUFF_COMPACT), "aral", "Idris", 1,
          state(), {"kind": "advance_to_respawn"}, 1),
    Slice("aral_item_activate_flask", ARAL, (8118, 8120), 0x05DC,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE), "aral", "Idris", 1,
          state(), {"kind": "activate_item", "item_id": 2000}, 1, viewer="teammate"),
    Slice("rise_solo_level_up_and_cast", RISE, (36614, 36616), 0x05F3,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT), "rise5v5_solo", "Baron", 2,
          state(), {"kind": "cast_point_ability", "slot": 0, "x": 3.0, "z": 0.0}, 5),
)


def opcode_names(root: Path = ROOT) -> dict[int, str]:
    source = (root / OPCODES).read_text(encoding="utf-8")
    return {int(raw, 16): name for raw, name in re.findall(r'=\s*(0x[0-9a-fA-F]+)\s*=>\s*"(\w+)"', source)}


def read_rows(path: Path, first: int, last: int) -> Iterator[tuple[int, bytes]]:
    """Yield (row, packet) for both capture layouts; the opcode leads the packet."""
    seen = first - 1
    with path.open(encoding="utf-8") as source:
        for row, line in enumerate(source):
            if row > last:
                break
            if row < first:
                continue
            seen = row
            record = json.loads(line)
            text = record.get("payload", record.get("dec"))
            if record.get("dir", "S->C") == "S->C" and text:
                yield row, bytes.fromhex(text.replace(" ", ""))
    if seen < last:
        raise CaptureError(f"{path.name} ends before row {last}")


def number(value: float) -> float:
    """Shortest decimal that still identifies the captured binary32 value."""
    return float(f"{value:.7g}")


def constraint(opcode: int, body: bytes) -> dict:
    if opcode == MODIFY_RESOURCE:
        value, index = struct.unpack_from(">fB", body, 4)
        exact = number(value) if index == GOLD else None
        return {"kind": "resource", "resource": index, "sign": -1 if value < 0 else 1, "exact_delta": exact}
    if opcode == MODIFY_ATTRIBUTE:
        value, index, layer = struct.unpack_from(">fBB", body, 8)
        return {"kind": "attribute", "attr": index, "layer": layer, "exact_delta": number(value)}
    if opcode in (APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED):
        return {"kind": "buff", "definition": struct.unpack_from(">H", body, 14)[0]}
    if opcode in (BUY_ITEM, ITEM_GRANT):
        return {"kind": "item", "item_id": struct.unpack_from(">I", body, 4)[0]}
    if opcode == LEVEL_UP:
        return {"kind": "level_delta", "delta": struct.unpack_from(">I", body, 4)[0]}
    return {"kind": "any"}


def expected_sequence(path: Path, spec: Slice, names: dict[int, str]) -> list[dict]:
    packets = []
    found = set()
    for _, packet in read_rows(path, *spec.rows):
        if len(packet) < 6:
            continue
        opcode, actor = struct.unpack_from(">HI", packet)
        if actor != spec.actor or opcode not in spec.opcodes:
            continue
        matcher = constraint(opcode, packet[2:])
        if matcher["kind"] == "buff" and spec.buffs is not None and matcher["definition"] not in spec.buffs:
            continue
        found.add(opcode)
        packets.append({"opcode": names[opcode], "actor": "subject", "matcher": matcher})
    missing = sorted(set(spec.opcodes) - found)
    if missing:
        raise CaptureError(f"{spec.id}: rows {spec.rows} lack " + ", ".join(f"0x{code:04X}" for code in missing))
    return packets


def build(path: Path, spec: Slice, names: dict[int, str]) -> dict:
    return {
        "id": spec.id,
        "source_capture": spec.capture,
        "source_lines": list(spec.rows),
        "mode": spec.mode,
        "subject_hero": spec.subject_hero,
        "viewer": spec.viewer,
        "level": spec.level,
        "pre_state": spec.pre_state,
        "action": spec.action,
        "step_ticks": spec.step_ticks,
        "expected_sequence": expected_sequence(path, spec, names),
        "forbidden_opcodes": [{"opcode": names[code], "definition": buff} for code, buff in spec.forbidden],
    }


def render(fixture: dict) -> str:
    return json.dumps(fixture, indent=2) + "\n"


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("captures", type=Path, nargs="+", help="capture files; matched to slices by file name")
    parser.add_argument("--repo-root", type=Path, default=ROOT)
    parser.add_argument("--slice", action="append", dest="slices", help="limit to these slice IDs")
    parser.add_argument("--write", action="store_true", help="write the fixtures instead of verifying them")
    args = parser.parse_args(argv)
    captures = {path.name: path for path in args.captures}
    selected = [spec for spec in SLICES if spec.capture in captures and spec.id in (args.slices or [spec.id])]
    if not selected:
        parser.error("no slice uses these captures")
    names = opcode_names(args.repo_root)
    stale = 0
    for spec in selected:
        path = args.repo_root / FIXTURES / f"{spec.id}.json"
        try:
            text = render(build(captures[spec.capture], spec, names))
        except (CaptureError, OSError) as error:
            print(f"extract_micro_traces: {error}", file=sys.stderr)
            return 2
        if args.write:
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("w", encoding="utf-8", newline="") as output:
                output.write(text)
            print(f"wrote {path.name}")
        elif not path.is_file() or path.read_text(encoding="utf-8") != text:
            stale += 1
            print(f"STALE {path.name}")
        else:
            print(f"ok {path.name}")
    return int(stale > 0)


if __name__ == "__main__":
    raise SystemExit(main())

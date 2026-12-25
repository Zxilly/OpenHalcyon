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
ARAL_8033 = "20260403_192414_8033dd36.jsonl"
ARAL_B98D = "20260403_213752_b98d3255.jsonl"
RISE = "vgr_decoded.jsonl"

STOP_ACTOR = 0x03FB
TELEPORT_TO = 0x0409
FIRE_PROJECTILE = 0x040D
PLAY_TARGET_ABILITY = 0x0415
PLAY_POINT_ABILITY = 0x0416
OVERRIDE_ABILITY = 0x041A
MODIFY_ATTRIBUTE = 0x041C
MODIFY_RESOURCE = 0x041D
HEALTH_IMPACT = 0x041E
MODIFY_VISIBILITY = 0x042B
ACTOR_DEATH = 0x0430
ACTOR_RESPAWN = 0x0432
RESPAWN_TIMER = 0x0433
LEVEL_UP = 0x0434
BUY_ITEM = 0x0439
ITEM_GRANT = 0x043D
APPLY_BUFF_COMPACT = 0x043E
APPLY_BUFF_EXTENDED = 0x043F
CANCEL_BUFF = 0x0445
TIMEOUT_BUFF = 0x0446
CONSUME_ITEM = 0x044B
ITEM_ACTIVATED = 0x044C
SELL_ITEM = 0x044D

BUFF_GRANTS = (APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED)
BUFF_REMOVALS = (CANCEL_BUFF, TIMEOUT_BUFF)

# Body offsets, counted after the opcode.
BUFF_INSTANCE_OFFSET = 10
BUFF_DEFINITION_OFFSET = 14
REMOVED_INSTANCE_OFFSET = 4
IMPACT_SOURCE_OFFSET = 4
VISIBILITY_STATE_OFFSET = 6
OVERRIDE_SELECTOR_OFFSET = 4

STAMINA = 3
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
    # Client that recorded the rows, relative to the actor: "subject", "teammate" or "enemy".
    viewer: str = "subject"
    # Capture actor the subject attacks. Its impacts and the projectile are then kept too.
    target: Optional[int] = None
    # Further victim of the same action, reported as "target2".
    second_target: Optional[int] = None
    # Opcodes also kept when they name a target. Impacts always are.
    target_opcodes: tuple[int, ...] = ()
    # (resource, sign) pairs kept when the slice also holds regeneration.
    resources: Optional[frozenset[tuple[int, int]]] = None
    # Attributes kept when an unrelated passive reacts inside the slice.
    attributes: Optional[frozenset[int]] = None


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
    Slice("aral_item_sell_hourglass", ARAL, (83264, 83268), 0x05DE,
          (SELL_ITEM, MODIFY_ATTRIBUTE, CONSUME_ITEM, MODIFY_RESOURCE), "aral", "Lyra", 1,
          state(items=[473], gold=1661.25), {"kind": "sell_item", "item_id": 473}, 1, viewer="teammate"),
    Slice("aral_item_activate_sprint_boots", ARAL, (17048, 17049), 0x05DC,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT), "aral", "Idris", 1,
          state(items=[477]), {"kind": "activate_item", "item_id": 477}, 1, viewer="teammate"),
    Slice("aral_basic_attack_ringo", ARAL_B98D, (5591, 5614), 0x05E1,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, HEALTH_IMPACT), "aral", "Ringo", 1,
          state(position=[0.0, 0.0], target_hero="Hero016", target_position=[4.0, 0.0]),
          {"kind": "basic_attack"}, 15, target=0x05DE),
    Slice("aral_cast_ringo_b_twirling_silver", ARAL_B98D, (4494, 4497), 0x05E1,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE), "aral", "Ringo", 4,
          state(), {"kind": "cast_self_ability", "slot": 1, "rank": 3}, 2,
          forbidden=((APPLY_BUFF_COMPACT, 21),)),
    Slice("aral_cast_lance_a_impale", ARAL, (6322, 6329), 0x05E1,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT), "aral", "Lance", 1,
          state(position=[-5.0, 2.0]), {"kind": "cast_point_ability", "slot": 0, "x": 3.0, "z": 0.0}, 12,
          viewer="teammate"),
    Slice("aral_cast_celeste_a_heliogenesis", ARAL_8033, (3645, 3649), 0x05DE,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT), "aral", "Celeste", 1,
          state(position=[0.0, 10.0]), {"kind": "cast_point_ability", "slot": 0, "x": 3.0, "z": 0.0}, 6,
          viewer="teammate"),
    Slice("rise_solo_recall_start", RISE, (36194, 36197), 0x05EE,
          (STOP_ACTOR, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT), "rise5v5_solo", "Varya", 1,
          state(position=[0.0, 0.0]), {"kind": "start_recall"}, 1),
    Slice("rise_solo_recall_complete", RISE, (37919, 37929), 0x05EE,
          (TIMEOUT_BUFF, TELEPORT_TO, HEALTH_IMPACT, MODIFY_RESOURCE, CANCEL_BUFF), "rise5v5_solo", "Varya", 1,
          state(hp=400.0, energy=100.0, position=[0.0, 0.0]), {"kind": "complete_recall"}, 1),
    # Slot 1 and Buff_Lance_B_Impact (749) identify Gythian Wall on both targets.
    Slice("aral_aoe_lance_b_gythian_wall_two_heroes", ARAL, (6132, 6182), 0x05E1,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT), "aral", "Lance", 1,
          state(position=[-5.0, 2.0], target_hero="Alpha", target_position=[-2.0, 2.0],
                target2_hero="Idris", target2_position=[-0.5, 2.0]),
          {"kind": "cast_point_ability", "slot": 1, "x": 3.0, "z": 0.0}, 30, buffs=frozenset({61, 749}),
          viewer="enemy", target=0x05DD, second_target=0x05DC, target_opcodes=(APPLY_BUFF_COMPACT,),
          resources=frozenset({(STAMINA, -1)})),
    Slice("aral_item_activate_reflex_block", ARAL_8033, (45408, 45412), 0x05E1,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE), "aral", "Reim", 1,
          state(items=[485]), {"kind": "activate_item", "item_id": 485}, 1, viewer="teammate"),
    # The two crystal power rows are 4 and 10 times 30/11, which only a level 5 hero receives.
    # Buff 823 and attribute 16 are Idris' crystal path, unlocked by the items this hero already held.
    Slice("aral_item_activate_crystal_infusion", ARAL, (13811, 13820), 0x05DC,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE), "aral", "Idris", 5,
          state(items=[494]), {"kind": "activate_item", "item_id": 494}, 1, viewer="teammate",
          buffs=frozenset({284}), attributes=frozenset({5, 7, 8, 25})),
    # A turret is the actor; `subject_hero` only fills the seat on its side.
    Slice("aral_turret_shot_hero_ramp", ARAL, (9635, 9640), 0x07D7,
          (FIRE_PROJECTILE, HEALTH_IMPACT, APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE), "aral", "Lorelai", 1,
          state(target_hero="Lance"), {"kind": "turret_attack"}, 1, viewer="teammate", target=0x05E1),
    Slice("aral_fog_visibility_reveal_hide", ARAL, (5301, 5322), 0x05DF,
          (MODIFY_VISIBILITY,), "aral", "Lorelai", 1,
          state(target_hero="Varya"), {"kind": "cross_fog"}, 1, target=0x05E0, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_hero_kill_bounty_gold", ARAL_B98D, (10004, 10016), 0x05E1,
          (HEALTH_IMPACT, ACTOR_DEATH, RESPAWN_TIMER, MODIFY_ATTRIBUTE, MODIFY_RESOURCE), "aral", "Ringo", 1,
          state(position=[0.0, 0.0], target_hero="Amael", target_position=[4.0, 0.0], target_hp=1.0,
                first_blood_taken=True),
          {"kind": "basic_attack"}, 15, viewer="enemy", target=0x05DC,
          target_opcodes=(ACTOR_DEATH, RESPAWN_TIMER, MODIFY_ATTRIBUTE, MODIFY_RESOURCE)),
    Slice("aral_minion_kill_gold", ARAL_B98D, (4613, 4617), 0x05DD,
          (ACTOR_DEATH, MODIFY_RESOURCE), "aral", "Lance", 1,
          state(), {"kind": "kill_lane_minion"}, 1, viewer="enemy", target=0x0FD3, target_opcodes=(ACTOR_DEATH,)),
    Slice("rise_solo_tony_a_jawbreaker_override", RISE, (11338, 11348), 0x05ED,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, OVERRIDE_ABILITY, MODIFY_ATTRIBUTE),
          "rise5v5_solo", "Tony", 1, state(), {"kind": "cast_self_ability", "slot": 0, "rank": 1}, 2),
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


def granted_buffs(path: Path, spec: Slice) -> dict[int, int]:
    """Definition of every buff instance the actor received up to the end of the slice."""
    granted = {}
    for _, packet in read_rows(path, 0, spec.rows[1]):
        if len(packet) < 2 + BUFF_DEFINITION_OFFSET + 2:
            continue
        opcode, actor = struct.unpack_from(">HI", packet)
        if opcode in BUFF_GRANTS and actor == spec.actor:
            instance, definition = struct.unpack_from(">IH", packet, 2 + BUFF_INSTANCE_OFFSET)
            granted[instance] = definition
    return granted


def actor_role(spec: Slice, opcode: int, actor: int, body: bytes) -> Optional[str]:
    """Role of a packet in the slice, or `None` when it belongs to something else."""
    if spec.target is not None:
        # A projectile packet names the projectile, not its owner.
        if opcode == FIRE_PROJECTILE:
            return "any"
        targets = {spec.target: "target", spec.second_target: "target2"}
        if opcode == HEALTH_IMPACT:
            source = struct.unpack_from(">I", body, IMPACT_SOURCE_OFFSET)[0]
            return targets.get(actor) if source == spec.actor else None
        if opcode in spec.target_opcodes and actor in targets:
            return targets[actor]
    return "subject" if actor == spec.actor else None


def constraint(opcode: int, body: bytes, granted: dict[int, int]) -> dict:
    if opcode == MODIFY_RESOURCE:
        value, index = struct.unpack_from(">fB", body, 4)
        exact = number(value) if index == GOLD else None
        return {"kind": "resource", "resource": index, "sign": -1 if value < 0 else 1, "exact_delta": exact}
    if opcode == MODIFY_ATTRIBUTE:
        value, index, layer = struct.unpack_from(">fBB", body, 8)
        return {"kind": "attribute", "attr": index, "layer": layer, "exact_delta": number(value)}
    if opcode == MODIFY_VISIBILITY:
        return {"kind": "visibility", "state": body[VISIBILITY_STATE_OFFSET]}
    if opcode == OVERRIDE_ABILITY:
        selector, ability = struct.unpack_from(">II", body, OVERRIDE_SELECTOR_OFFSET)
        return {"kind": "override", "selector": selector, "ability": ability}
    if opcode in BUFF_GRANTS:
        return {"kind": "buff", "definition": struct.unpack_from(">H", body, BUFF_DEFINITION_OFFSET)[0]}
    if opcode in BUFF_REMOVALS:
        instance = struct.unpack_from(">I", body, REMOVED_INSTANCE_OFFSET)[0]
        if instance not in granted:
            raise CaptureError(f"0x{opcode:04X} removes buff instance {instance}, which was never granted")
        return {"kind": "buff", "definition": granted[instance]}
    if opcode in (BUY_ITEM, ITEM_GRANT):
        return {"kind": "item", "item_id": struct.unpack_from(">I", body, 4)[0]}
    if opcode == LEVEL_UP:
        return {"kind": "level_delta", "delta": struct.unpack_from(">I", body, 4)[0]}
    return {"kind": "any"}


def expected_sequence(path: Path, spec: Slice, names: dict[int, str]) -> list[dict]:
    packets = []
    found = set()
    granted = granted_buffs(path, spec) if set(BUFF_REMOVALS) & set(spec.opcodes) else {}
    for _, packet in read_rows(path, *spec.rows):
        if len(packet) < 6:
            continue
        opcode, actor = struct.unpack_from(">HI", packet)
        if opcode not in spec.opcodes:
            continue
        role = actor_role(spec, opcode, actor, packet[2:])
        if role is None:
            continue
        matcher = constraint(opcode, packet[2:], granted)
        if matcher["kind"] == "buff" and spec.buffs is not None and matcher["definition"] not in spec.buffs:
            continue
        if (matcher["kind"] == "resource" and spec.resources is not None
                and (matcher["resource"], matcher["sign"]) not in spec.resources):
            continue
        if matcher["kind"] == "attribute" and spec.attributes is not None and matcher["attr"] not in spec.attributes:
            continue
        found.add(opcode)
        packets.append({"opcode": names[opcode], "actor": role, "matcher": matcher})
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

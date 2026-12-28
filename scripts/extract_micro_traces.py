#!/usr/bin/env python3
"""Derive the micro-trace fixtures from official captures, or verify them.

Each line of tests/fixtures/micro_traces/slices.jsonl names a capture, the rows holding one short cause-and-effect chain
and the acting hero. The expected sequence is always decoded from those rows,
so a fixture cannot drift from the capture by hand edits.

Row numbers are 0-based and ranges include both ends. For packets.bin,
count server frames only, including the plaintext acknowledgement at row
zero. Reading these archives requires PyCryptodome.
"""
from __future__ import annotations

import argparse
from array import array
from functools import lru_cache
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import sys
from typing import Iterator, NamedTuple, Optional

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = Path("tests/fixtures/micro_traces")
OPCODES = Path("crates/protocol/src/opcode.rs")
ARAL = "20260403_150848_ff8a37e1.jsonl"
ARAL_8033 = "20260403_192414_8033dd36.jsonl"
ARAL_B98D = "20260403_213752_b98d3255.jsonl"
ARAL_8454 = "20260404_192117_8454884c/packets.bin"
ARAL_36D9 = "20260404_195042_36d93919/packets.bin"
ARAL_2BEC = "20260404_195459_2becf48d/packets.bin"
ARAL_2F70 = "20260404_200352_2f7085e8/packets.bin"
RISE = "vgr_decoded.jsonl"

MATCH_SETTINGS = 0x03E9
ENTITY_SPAWN = 0x03F2
HERO_SPAWN = 0x03F3
MOVE_TO = 0x03F8
STOP_ACTOR = 0x03FB
AUTO_ACTOR_BOUNCE = 0x0402
AUTO_MOVE_TO = 0x0403
AUTO_MOVE_SPEED_OFFSET = 4
DASH_MODE = 0
AUTO_ORBIT = 0x0406
CANCEL_AUTO_ORBIT = 0x0407
FIRE_PROJECTILE = 0x040D
FIRE_POINT_PROJECTILE = 0x040E
FIRE_DIRECTED_PROJECTILE = 0x040F
DETONATE_PROJECTILE = 0x0410
REQUEST_POINT_ABILITY = 0x0412
PLAY_TARGET_ABILITY = 0x0415
PLAY_POINT_ABILITY = 0x0416
OVERRIDE_ABILITY = 0x041A
MODIFY_ATTRIBUTE = 0x041C
MODIFY_RESOURCE = 0x041D
HEALTH_IMPACT = 0x041E
CREATE_ZONE_OF_CONTROL = 0x0421
DESTROY_ZONE_OF_CONTROL = 0x0423
MODIFY_COOLDOWN = 0x0428
MODIFY_VISIBILITY = 0x042B
MOVE_TO_CORRECTION = 0x042E
ACTOR_DEATH = 0x0430
ACTOR_RESPAWN = 0x0432
LEVEL_UP = 0x0434
BUY_ITEM = 0x0439
GRANT_ABILITY = 0x043A
CANCEL_ABILITY = 0x043C
ITEM_GRANT = 0x043D
APPLY_BUFF_COMPACT = 0x043E
APPLY_BUFF_EXTENDED = 0x043F
MODIFY_BUFF_DURATION = 0x0441
MODIFY_BUFF_STACK = 0x0443
CANCEL_BUFF = 0x0445
TIMEOUT_BUFF = 0x0446
DECREMENT_BUFF_STACK = 0x0447
CONSUME_ITEM = 0x044B
ITEM_ACTIVATED = 0x044C
SELL_ITEM = 0x044D

BUFF_GRANTS = (APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED)
BUFF_REMOVALS = (CANCEL_BUFF, TIMEOUT_BUFF)

# Body offsets, counted after the opcode.
BUFF_INSTANCE_OFFSET = 10
SPAWN_ACTOR_OFFSET = 8
BUFF_DEFINITION_OFFSET = 14
REMOVED_INSTANCE_OFFSET = 4
DEATH_SOURCE_OFFSET = 4
CANCEL_REFERENCE_OFFSET = 4
IMPACT_SOURCE_OFFSET = 4
IMPACT_AMOUNT_OFFSET = 8
RESOURCE_DELTA_OFFSET = 4
RESOURCE_MODE_OFFSET = 9
RESOURCE_SET = 1
ATTRIBUTE_DELTA_OFFSET = 8
GRANTED_ITEM_INSTANCE_OFFSET = 8
HELD_ITEM_INSTANCE_OFFSET = 4
IMPACT_PRESENTATION_OFFSET = 12
IMPACT_FLAGS_OFFSET = 14
# 8454884c #7300..06. The middle impact is On Point. The other
# two use the same basic and perk presentations as the next swing.
VISIBILITY_STATE_OFFSET = 6
OVERRIDE_SELECTOR_OFFSET = 4
COOLDOWN_KEY_OFFSET = 4
BUFF_STACK_COUNT_OFFSET = 8
BUFF_DURATION_OFFSET = 8
EXTENDED_STACKS_OFFSET = 16
EXTENDED_WORDS_OFFSET = 18
ABILITY_GRANT_OFFSET = 4
ORBIT_CENTER_OFFSET = 12
ZONE_SOURCE_OFFSET = 4
ZONE_RADIUS_OFFSET = 12
ZONE_FLAG_OFFSET = 24
PROJECTILE_OPERAND_OFFSET = 12
POINT_PROJECTILE_OPERAND_OFFSET = 24
DIRECTED_PROJECTILE_OPERAND_OFFSET = 40
POINT_PROJECTILE_Y_OFFSET = 12
POINT_PLAY_COORDINATES_OFFSET = 4
CORRECTION_COORDINATES_OFFSET = 4
RESPAWN_POSITION_OFFSET = 4
ACTIVATION_TARGET_OFFSET = 8
POSITION_ACTIVATION = 1
UNTARGETED_ACTIVATION = 2
SPAWN_POSITION_OFFSET = 12
MOVE_DESTINATION_OFFSET = 1
KARAS_RETREAT_SLOT = 0x14  # 8454884c, row 23917
POINT_PLAY_Y_OFFSET = 8
POINT_PLAY_SELECTOR_OFFSET = 16
TARGET_PLAY_SELECTOR_OFFSET = 8
OPCODE_WIDTH = 2
REVEALED = 61
MORTAL_WOUNDS = 29
GLOBALLY_VISIBLE = 66
STRUCTURE_TEMPLATES = frozenset({293, 300, 301, 340})  # ARAL structures and Rise outer turret

HEALTH = 0
ENERGY = 2
STAMINA = 3
GOLD = 6
XP = 8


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
    # Allies on the subject's team kept for team-wide rewards or buffs.
    ally: Optional[int] = None
    second_ally: Optional[int] = None
    ally_opcodes: tuple[int, ...] = ()
    # Secondary target affected by the primary target's fall (e.g. inner turret).
    next_target: Optional[int] = None
    next_target_opcodes: tuple[int, ...] = ()
    # Sources kept for HealthImpact targeting the subject when unrelated hits occur.
    self_impact_sources: Optional[frozenset[int]] = None
    # Projectile operands kept for tracked or point launches when unrelated shots occur.
    projectile_operands: Optional[frozenset[int]] = None
    # Separate shop transactions and bounties from periodic income of the same sign.
    gold_values: Optional[frozenset[float]] = None
    # For windows containing unrelated basic attacks, associate each
    # self-reveal with its triggering action on the same actor.
    reveal_after: Optional[int] = None
    # Guard-link traces also verify the size of each decrement.
    check_decrements: bool = False
    check_killer: bool = False
    check_origins: bool = False
    check_activation: bool = False
    # Only the position and reveal immediately attached to the point cast.
    point_cast_anchor: bool = False
    # Keep child reveals while excluding later walk corrections.
    cast_corrections_only: bool = False
    exact_resources: tuple[int, ...] = ()
    # Associate a gain with a hit on the tracked victim, excluding other attacks.
    impact_resource: Optional[int] = None
    # A victim can attack independently during a cast. Its self-reveal
    # belongs to that attack, not the incoming spell.
    exclude_target_reveals: bool = False
    bind_instances: frozenset[int] = frozenset()
    # Restrict a stat pair to the two rows attached to a grant, excluding
    # independent travel-speed changes caused by incoming attacks.
    attribute_grant: int | None = None
    impact_presentation: int | None = None
    check_grant_durations: bool = False
    check_impact_words: bool = False
    exact_impacts: bool = False
    check_item_instances: bool = False
    check_delta_bits: bool = False
    contact_gains: bool = False
    check_grant_stacks: bool = False
    check_impact_flags: bool = False
    check_cast_fields: bool = False
    stack_definition: int | None = None
    respawn_pulses: bool = False
    check_resource_mode: bool = False
    check_resource_flags: bool = False
    # Resolve the observer's delivery reservation when comparing handles.
    # Older fixtures bind logical slots before the transport rewrites them.
    wire_instances: bool = False
    attack_distance: float = 1.
    attack_in_sight: bool = False
    follow_up: bool = False
    self_play: bool = False
    reused_controllers: tuple[int, ...] = ()


def state(**changes) -> dict:
    """Setup applied before the action; `None` keeps the room's own value."""
    base = {"hp": None, "energy": None, "gold": None, "position": None, "items": [], "active_buffs": [],
            "target_hero": None, "target_position": None, "target_hp": None}
    return {**base, **changes}


def prepare_opposing_income(path: Path, spec: Slice, setup: dict) -> None:
    # A full bar suppresses the corresponding grant. Choose deficits large enough
    # to admit one whole pulse. The deltas themselves always come from the wire.
    payments = []
    for row, packet in read_rows(path, *spec.rows):
        if len(packet) < OPCODE_WIDTH + RESOURCE_MODE_OFFSET + 3:
            raise CaptureError(f"{spec.id}: truncated settlement at {row}")
        opcode, actor, delta, resource = struct.unpack_from(">HIfB", packet)
        if opcode != MODIFY_RESOURCE or not delta > 0:
            raise CaptureError(f"{spec.id}: interrupted settlement at {row}")
        if actor in (spec.target, spec.actor):
            payments.append((actor, resource))
    if (spec.actor, HEALTH) in payments:
        setup["hp"] = 500.
    if (spec.actor, ENERGY) in payments:
        setup["energy"] = 50.
    if (spec.target, HEALTH) in payments:
        setup["target_hp"] = 500.
    if (spec.target, ENERGY) in payments:
        setup["target_energy"] = 50.
    order = [(actor, resource) for actor in (spec.target, spec.actor)
             for resource in (HEALTH, GOLD, XP, ENERGY)
             if resource in (GOLD, XP) or (actor, resource) in payments]
    if payments != order:
        raise CaptureError(f"{spec.id}: wrong settlement order {payments}")


def prepare_opposing_series(path: Path, spec: Slice, setup: dict) -> None:
    # Keep both seats' complete receipts. Intervening combat can involve other
    # actors, but a spend, level change or truncated bar invalidates this pair.
    receipts = []
    for row, packet in read_rows(path, *spec.rows):
        if len(packet) < OPCODE_WIDTH + RESOURCE_DELTA_OFFSET:
            continue
        opcode, actor = struct.unpack_from(">HI", packet)
        if actor not in (spec.actor, spec.target):
            continue
        if opcode in (LEVEL_UP, BUY_ITEM, SELL_ITEM, ACTOR_DEATH, ACTOR_RESPAWN):
            raise CaptureError(f"{spec.id}: state changed at {row}")
        if opcode != MODIFY_RESOURCE:
            continue
        if len(packet) < OPCODE_WIDTH + RESOURCE_MODE_OFFSET + 3:
            raise CaptureError(f"{spec.id}: truncated payment at {row}")
        delta, resource, mode = struct.unpack_from(">fBB", packet, OPCODE_WIDTH + RESOURCE_DELTA_OFFSET)
        if not delta > 0 or mode != 0:
            raise CaptureError(f"{spec.id}: unrelated resource change at {row}")
        receipts.append((row, actor, resource))
    order = [(actor, resource) for _, actor, resource in receipts]
    expected = [(actor, resource) for actor in (spec.target, spec.actor)
                for resource in (HEALTH, GOLD, XP, ENERGY)
                if resource in (GOLD, XP) or (actor, resource) in order]
    if order != expected * 2 or (receipts[0][0], receipts[-1][0]) != spec.rows:
        raise CaptureError(f"{spec.id}: incomplete opposing series {order}")
    for actor, prefix in ((spec.target, "target_"), (spec.actor, "")):
        if (actor, HEALTH) in order:
            # Leave room for both pulses without triggering low-health recovery.
            setup[prefix + "missing_hp"] = 40.
        if (actor, ENERGY) in order:
            setup[prefix + "energy"] = 50.


def opcode_names(root: Path = ROOT) -> dict[int, str]:
    source = (root / OPCODES).read_text(encoding="utf-8")
    return {int(raw, 16): name for raw, name in re.findall(r'=\s*(0x[0-9a-fA-F]+)\s*=>\s*"(\w+)"', source)}



def read_slices(path: Path) -> Iterator[Slice]:
    """Read inputs, never expected packets. The Rust runner uses the optional invariant."""
    opcodes = {name: raw for raw, name in opcode_names().items()}
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        try:
            spec = json.loads(line)
            spec.pop("invariant", None)
            if not re.fullmatch(r"[a-z0-9_]+", spec["id"]):
                raise ValueError("invalid fixture name")
            spec["pre_state"] = state(**spec["pre_state"])
            for key in ("opcodes", "target_opcodes", "ally_opcodes", "next_target_opcodes"):
                if key in spec:
                    spec[key] = tuple(opcodes[name] for name in spec[key])
            if "reveal_after" in spec:
                spec["reveal_after"] = opcodes[spec["reveal_after"]]
            spec["forbidden"] = tuple((opcodes[name], buff) for name, buff in spec.get("forbidden", ()))
            for key in ("rows", "exact_resources", "reused_controllers"):
                if key in spec:
                    spec[key] = tuple(spec[key])
            if "resources" in spec:
                spec["resources"] = frozenset(map(tuple, spec["resources"]))
            for key in ("buffs", "attributes", "self_impact_sources", "projectile_operands",
                        "gold_values", "bind_instances"):
                if key in spec:
                    spec[key] = frozenset(spec[key])
            yield Slice(**spec)
        except (ValueError, TypeError, KeyError) as error:
            raise CaptureError(f"{path}:{number}: {error}") from error


SLICES = tuple(read_slices(ROOT / FIXTURES / "slices.jsonl"))



# HackedGlory stores TCP segments as timestamp, direction, byte count.
SEGMENT_HEADER = struct.Struct(">dBI")
SERVER_TO_CLIENT = 1
FRAME_LENGTH = struct.Struct(">H")
SERVER_ACK = bytes.fromhex("0003 0006 00")
# MatchCipher::new in crates/protocol/src/codec/cipher.rs, in network order.
MATCH_SALT = bytes.fromhex(
    "467c46341a2f5f1ea778c8d74b1ca88b459d33ab9685e0e3f378e7b493322ceb"
    "4036be8b31396d3330ddaa6d7031415efe903f60be8834c53299e3e8877c3a26"
)


@lru_cache(maxsize=4)
def server_frames(path: Path) -> list[bytes]:
    """Reassemble before framing, including prefixes split across segments."""
    try:
        from Crypto.Cipher import Blowfish
    except ImportError as error:
        raise CaptureError("packets.bin requires pycryptodome") from error
    metadata = json.loads(path.with_name("match_meta.json").read_text(encoding="utf-8"))
    match_id = metadata["match_id"]
    if not path.parent.name.endswith("_" + match_id.split("-")[0]):
        raise CaptureError(f"{path}: archive and match ID disagree")
    stream = bytearray()
    with path.open("rb") as source:
        while header := source.read(SEGMENT_HEADER.size):
            if len(header) != SEGMENT_HEADER.size:
                raise CaptureError(f"{path}: truncated segment header")
            _, direction, length = SEGMENT_HEADER.unpack(header)
            data = source.read(length)
            if len(data) != length or direction not in (0, SERVER_TO_CLIENT):
                raise CaptureError(f"{path}: invalid TCP segment")
            if direction == SERVER_TO_CLIENT:
                stream.extend(data)
    if not stream.startswith(SERVER_ACK):
        raise CaptureError(f"{path}: missing server acknowledgement")
    offset = len(SERVER_ACK)
    frames = [SERVER_ACK[FRAME_LENGTH.size:]]
    key = hashlib.md5(MATCH_SALT + match_id.encode("ascii")).digest()
    cipher = Blowfish.new(key, Blowfish.MODE_ECB)
    while offset < len(stream):
        if len(stream) - offset < FRAME_LENGTH.size:
            raise CaptureError(f"{path}: truncated length at frame {len(frames)}")
        length, = FRAME_LENGTH.unpack_from(stream, offset)
        offset += FRAME_LENGTH.size
        if not length or length % cipher.block_size or offset + length > len(stream):
            raise CaptureError(f"{path}: invalid length at frame {len(frames)}")
        # MatchCipher uses little-endian 32-bit halves of the standard block.
        words = array("I", stream[offset:offset + length])
        words.byteswap()
        block = memoryview(words).cast("B")
        cipher.decrypt(block, output=block)
        words.byteswap()
        frames.append(words.tobytes())
        offset += length
    return frames


@lru_cache(maxsize=4)
def jsonl_frames(path: Path, modified_ns: int) -> list[bytes | None]:
    """Keep the original row index, including requests and empty records, across slice scans."""
    frames = []
    with path.open(encoding="utf-8") as source:
        for line in source:
            record = json.loads(line)
            text = record.get("payload", record.get("dec"))
            frames.append(bytes.fromhex(text.replace(" ", "")) if record.get("dir", "S->C") == "S->C" and text else None)
    return frames


def read_rows(path: Path, first: int, last: int) -> Iterator[tuple[int, bytes]]:
    """Yield (row, packet) for both capture layouts; the opcode leads the packet."""
    if path.name == "packets.bin":
        frames = server_frames(path)
        if last >= len(frames):
            raise CaptureError(f"{path} ends before frame {last}")
        for row in range(first, last + 1):
            yield row, frames[row]
        return
    frames = jsonl_frames(path, path.stat().st_mtime_ns)
    if last >= len(frames):
        raise CaptureError(f"{path.name} ends before row {last}")
    for row in range(first, last + 1):
        if (packet := frames[row]) is not None:
            yield row, packet


def number(value: float) -> float:
    """Shortest decimal that still identifies the captured binary32 value."""
    return float(f"{value:.7g}")


def granted_buffs(path: Path, spec: Slice) -> dict[tuple[int, int], int]:
    """Definition of every buff instance granted to slice actors up to the end of the slice."""
    tracked = {actor for actor in (spec.actor, spec.ally, spec.second_ally, spec.target, spec.second_target)
               if actor is not None}
    granted = {}
    for _, packet in read_rows(path, 0, spec.rows[1]):
        if len(packet) < 2 + BUFF_DEFINITION_OFFSET + 2:
            continue
        opcode, actor = struct.unpack_from(">HI", packet)
        if opcode in BUFF_GRANTS and actor in tracked:
            instance, definition = struct.unpack_from(">IH", packet, 2 + BUFF_INSTANCE_OFFSET)
            granted[(actor, instance)] = definition
    return granted


def actor_role(
    spec: Slice,
    opcode: int,
    actor: int,
    body: bytes,
    directed_projectiles: set[int],
    orbit_children: set[int],
    zones: set[int],
    children: set[int],
) -> Optional[str]:
    """Role of a packet in the slice, or `None` when it belongs to something else."""
    if opcode == ENTITY_SPAWN and (template := spec.pre_state.get("child_template")) is not None:
        if actor not in (template, spec.pre_state.get("second_child_template")):
            return None
        children.add(struct.unpack_from(">I", body, SPAWN_ACTOR_OFFSET)[0])
        return "child"
    if actor in children and opcode in BUFF_GRANTS:
        return "child"
    if opcode == ENTITY_SPAWN:
        return "any"
    if opcode in (FIRE_PROJECTILE, FIRE_POINT_PROJECTILE) and (
        spec.target is not None
        or spec.ally is not None
        or spec.projectile_operands is not None
        or (opcode == FIRE_POINT_PROJECTILE and ITEM_ACTIVATED in spec.opcodes)
    ):
        if opcode == FIRE_POINT_PROJECTILE:
            if spec.projectile_operands is not None:
                operand = struct.unpack_from(">H", body, POINT_PROJECTILE_OPERAND_OFFSET)[0]
                if operand not in spec.projectile_operands:
                    return None  # Its later detonation belongs to the other shot too.
            if spec.target is not None:
                directed_projectiles.add(actor)
        # A projectile packet names the projectile, not its owner.
        return "any"
    if opcode == FIRE_DIRECTED_PROJECTILE and (spec.target is not None or spec.projectile_operands is not None):
        if spec.projectile_operands is not None:
            operand = struct.unpack_from(">H", body, DIRECTED_PROJECTILE_OPERAND_OFFSET)[0]
            if operand not in spec.projectile_operands:
                return None
        directed_projectiles.add(actor)
        return "any"
    if opcode == DETONATE_PROJECTILE:
        return "any" if actor in directed_projectiles else None
    if opcode == AUTO_ORBIT:
        if actor == spec.actor:
            return "subject"
        if len(body) >= ORBIT_CENTER_OFFSET + 4:
            center = struct.unpack_from(">I", body, ORBIT_CENTER_OFFSET)[0]
            if center == spec.actor:
                orbit_children.add(actor)
                return "any"
        return None
    if opcode == CANCEL_AUTO_ORBIT:
        if actor == spec.actor:
            return "subject"
        return "any" if actor in orbit_children else None
    if opcode == CREATE_ZONE_OF_CONTROL:
        if len(body) >= ZONE_FLAG_OFFSET + 1:
            source = struct.unpack_from(">I", body, ZONE_SOURCE_OFFSET)[0]
            if source == spec.actor:
                zones.add(actor)
                return "any"
        return None
    if opcode == DESTROY_ZONE_OF_CONTROL:
        return "any" if actor in zones else None
    if spec.next_target is not None and opcode in spec.next_target_opcodes and actor == spec.next_target:
        return "next_target"
    if spec.ally is not None:
        allies = {spec.ally: "ally", spec.second_ally: "ally2"}
        if opcode in spec.ally_opcodes and actor in allies:
            if opcode == HEALTH_IMPACT:
                source = struct.unpack_from(">I", body, IMPACT_SOURCE_OFFSET)[0]
                return allies[actor] if source == spec.actor else None
            return allies[actor]
    if spec.target is not None:
        targets = {spec.target: "target", spec.second_target: "target2"}
        if opcode == HEALTH_IMPACT:
            source = struct.unpack_from(">I", body, IMPACT_SOURCE_OFFSET)[0]
            if actor in targets and source == spec.actor:
                return targets[actor]
            if actor == spec.actor and spec.self_impact_sources is not None:
                return "subject" if source in spec.self_impact_sources else None
            return None
        if opcode in spec.target_opcodes and actor in targets:
            return targets[actor]
    if actor == spec.actor:
        if opcode == HEALTH_IMPACT and spec.self_impact_sources is not None:
            source = struct.unpack_from(">I", body, IMPACT_SOURCE_OFFSET)[0]
            return "subject" if source in spec.self_impact_sources else None
        return "subject"
    return None


def constraint(
    opcode: int,
    actor: int,
    body: bytes,
    granted: dict[tuple[int, int], int],
    projectile_operands: Optional[frozenset[int]] = None,
    *,
    check_decrements: bool = False,
    check_point_play: bool = False,
    check_target_play: bool = False,
    check_impact_words: bool = False,
    exact_resources: tuple[int, ...] = (),
) -> dict:
    if opcode == HEALTH_IMPACT and check_impact_words:
        return {"kind": "impact", "presentation": struct.unpack_from(">H", body, IMPACT_PRESENTATION_OFFSET)[0]}
    if opcode == PLAY_TARGET_ABILITY and check_target_play:
        return {"kind": "target_play", "selector": body[TARGET_PLAY_SELECTOR_OFFSET]}
    if opcode == PLAY_POINT_ABILITY and check_point_play:
        return {"kind": "point_play", "selector": body[POINT_PLAY_SELECTOR_OFFSET],
                "y_bits": struct.unpack_from(">I", body, POINT_PLAY_Y_OFFSET)[0]}
    if opcode == FIRE_POINT_PROJECTILE and projectile_operands is not None:
        operand = struct.unpack_from(">H", body, POINT_PROJECTILE_OPERAND_OFFSET)[0]
        return {"kind": "point_launch", "operand": operand,
                "y_bits": struct.unpack_from(">I", body, POINT_PROJECTILE_Y_OFFSET)[0]}
    if opcode == FIRE_PROJECTILE and projectile_operands is not None:
        return {"kind": "projectile", "operand": struct.unpack_from(">H", body, PROJECTILE_OPERAND_OFFSET)[0]}
    if opcode == FIRE_DIRECTED_PROJECTILE and projectile_operands is not None:
        return {"kind": "projectile", "operand": struct.unpack_from(">H", body, DIRECTED_PROJECTILE_OPERAND_OFFSET)[0]}
    if opcode == MODIFY_RESOURCE:
        value, index = struct.unpack_from(">fB", body, 4)
        exact = number(value) if index == GOLD or index in exact_resources else None
        return {"kind": "resource", "resource": index, "sign": -1 if value < 0 else 1, "exact_delta": exact}
    if opcode == MODIFY_ATTRIBUTE:
        value, index, layer = struct.unpack_from(">fBB", body, 8)
        return {"kind": "attribute", "attr": index, "layer": layer, "exact_delta": number(value)}
    if opcode == MODIFY_VISIBILITY:
        return {"kind": "visibility", "state": body[VISIBILITY_STATE_OFFSET]}
    if opcode == OVERRIDE_ABILITY:
        selector, ability = struct.unpack_from(">II", body, OVERRIDE_SELECTOR_OFFSET)
        return {"kind": "override", "selector": selector, "ability": ability}
    if opcode == MODIFY_COOLDOWN:
        key, value, mode = struct.unpack_from(">IfB", body, COOLDOWN_KEY_OFFSET)
        return {"kind": "cooldown", "key": key, "value": number(value), "mode": mode}
    if opcode == MODIFY_BUFF_STACK or (opcode == DECREMENT_BUFF_STACK and check_decrements):
        count = struct.unpack_from(">I", body, BUFF_STACK_COUNT_OFFSET)[0]
        return {"kind": "buff_stack", "count": count}
    if opcode == ENTITY_SPAWN:
        template = struct.unpack_from(">I", body, 0)[0]
        return {"kind": "entity_spawn", "template": template}
    if opcode == AUTO_ACTOR_BOUNCE:
        height, duration, enabled = struct.unpack_from(">ffI", body, 4)
        return {
            "kind": "bounce",
            "height": number(height),
            "duration": number(duration),
            "enabled": enabled,
        }
    if opcode == CREATE_ZONE_OF_CONTROL:
        radius = struct.unpack_from(">f", body, ZONE_RADIUS_OFFSET)[0]
        flag = body[ZONE_FLAG_OFFSET]
        return {"kind": "zone", "radius": number(radius), "flag": flag}
    if opcode in BUFF_GRANTS:
        return {"kind": "buff", "definition": struct.unpack_from(">H", body, BUFF_DEFINITION_OFFSET)[0]}
    if opcode in BUFF_REMOVALS:
        instance = struct.unpack_from(">I", body, REMOVED_INSTANCE_OFFSET)[0]
        if (actor, instance) not in granted:
            raise CaptureError(f"0x{opcode:04X} removes buff instance {instance}, which was never granted")
        return {"kind": "buff", "definition": granted[(actor, instance)]}
    if opcode in (BUY_ITEM, ITEM_GRANT):
        return {"kind": "item", "item_id": struct.unpack_from(">I", body, 4)[0]}
    if opcode == LEVEL_UP:
        return {"kind": "level_delta", "delta": struct.unpack_from(">I", body, 4)[0]}
    if opcode == GRANT_ABILITY:
        return {"kind": "ability_grant", "slot": struct.unpack_from(">I", body, ABILITY_GRANT_OFFSET)[0]}
    return {"kind": "any"}


def expected_sequence(path: Path, spec: Slice, names: dict[int, str]) -> list[dict]:
    packets = []
    found = set()
    directed_projectiles: set[int] = set()
    orbit_children: set[int] = set()
    zones: set[int] = set()
    children: set[int] = set()
    # A release carries its own definition. Only references need an archive scan.
    needs_grants = (spec.stack_definition is not None or set(BUFF_REMOVALS).intersection(spec.opcodes)
                    or spec.bind_instances and {MODIFY_BUFF_DURATION, MODIFY_BUFF_STACK}.intersection(spec.opcodes))
    granted = granted_buffs(path, spec) if needs_grants else {}
    previous = None
    anchor = None
    grant_row = None
    contact = False
    for row, packet in read_rows(path, *spec.rows):
        if len(packet) < 6:
            continue
        opcode, actor = struct.unpack_from(">HI", packet)
        prior, previous = previous, (opcode, actor)
        # The infusion stack and an independent scaling
        # passive can update in the same window. Match the granting instance.
        if opcode == MODIFY_BUFF_STACK and actor == spec.actor and spec.stack_definition is not None:
            instance = struct.unpack_from(">I", packet, 2 + REMOVED_INSTANCE_OFFSET)[0]
            if granted[(actor, instance)] != spec.stack_definition:
                continue
        if (spec.point_cast_anchor or spec.cast_corrections_only) and actor == spec.actor and opcode == MOVE_TO_CORRECTION:
            if prior != (PLAY_POINT_ABILITY, actor):
                continue
            anchor = row
        if spec.pre_state.get("rose_chain") and row in (17622, 17624):
            # The unmarked second minion (5026) is outside the lead duel.
            continue
        if opcode not in spec.opcodes:
            continue
        body = packet[OPCODE_WIDTH:]
        if (opcode == HEALTH_IMPACT and spec.impact_presentation is not None
                and struct.unpack_from(">H", body, IMPACT_PRESENTATION_OFFSET)[0] != spec.impact_presentation):
            continue
        if opcode == MOVE_TO:
            # This packet identifies its actor by the receiving seat's slot.
            if body[0] != KARAS_RETREAT_SLOT:
                continue
            actor = spec.target
        role = actor_role(spec, opcode, actor, body, directed_projectiles, orbit_children, zones, children)
        if role is None:
            continue
        matcher = constraint(
            opcode, actor, body, granted, spec.projectile_operands, check_decrements=spec.check_decrements,
            exact_resources=spec.exact_resources,
            check_point_play=spec.check_cast_fields or (spec.capture == RISE and FIRE_POINT_PROJECTILE in spec.opcodes),
            check_target_play=spec.check_cast_fields,
            check_impact_words=spec.check_impact_words or spec.exact_impacts,
        )
        if opcode == AUTO_MOVE_TO and spec.action.get("absolute"):
            speed, x, y, z, mode = struct.unpack_from(">4IB", body, AUTO_MOVE_SPEED_OFFSET)
            if mode != DASH_MODE:
                raise CaptureError(f"{spec.id}: expected dash at {row}")
            matcher = {"kind": "dash", "speed": speed, "destination": [x, y, z]}
        if opcode == PLAY_POINT_ABILITY and (spec.action.get("absolute") or spec.pre_state.get("rose_chain")):
            x, _, z = struct.unpack_from(">III", body, POINT_PLAY_COORDINATES_OFFSET)
            matcher["xz_bits"] = [x, z]
        if opcode in (MOVE_TO, MOVE_TO_CORRECTION) and (
                spec.check_origins or spec.action["kind"] == "fish_food_interrupt"):
            offset = MOVE_DESTINATION_OFFSET if opcode == MOVE_TO else CORRECTION_COORDINATES_OFFSET
            matcher = {"kind": "coordinates", "bits": list(struct.unpack_from(">II", body, offset))}
        if opcode == ACTOR_RESPAWN and "subject_seat" in spec.pre_state:
            matcher = {"kind": "respawn", "bits": list(struct.unpack_from(">III", body, RESPAWN_POSITION_OFFSET))}
        if opcode == ITEM_ACTIVATED and spec.action["kind"] == "activate_point_item" and spec.check_item_instances:
            target, x, z, mode = struct.unpack_from(">IIIB", body, ACTIVATION_TARGET_OFFSET)
            if (target, mode) != (0xffffffff, POSITION_ACTIVATION):
                raise CaptureError(f"{spec.id}: expected a point activation")
            matcher = {"kind": "coordinates", "bits": [x, z]}
        if opcode == ITEM_ACTIVATED and spec.check_activation:
            fields = struct.unpack_from(">IIIB", body, ACTIVATION_TARGET_OFFSET)
            if fields != (0xffffffff, 0, 0, UNTARGETED_ACTIVATION):
                raise CaptureError(f"{spec.id}: row {row} is not an untargeted activation")
            matcher = {"kind": "untargeted_activation"}
        if opcode == CANCEL_ABILITY and spec.check_cast_fields:
            reference, shared, item = struct.unpack_from(">IBB", body, CANCEL_REFERENCE_OFFSET)
            matcher = {"kind": "cancel_ability", "reference": reference, "cancel_shared": shared, "is_item": item}
        if opcode == ACTOR_DEATH and spec.check_killer:
            if struct.unpack_from(">I", body, DEATH_SOURCE_OFFSET)[0] != spec.actor:
                raise CaptureError(f"{spec.id}: row {row} credits another killer")
            matcher = {"kind": "subject_kill"}
        if spec.contact_gains:
            # Ignore ambient Focus regeneration and rage from other casters before contact.
            if opcode == HEALTH_IMPACT and role == "target":
                contact = True
            if opcode == MODIFY_RESOURCE and matcher["sign"] == 1 and not contact:
                continue
        if opcode == HEALTH_IMPACT and spec.exact_impacts:
            matcher["amount"] = struct.unpack_from(">f", body, IMPACT_AMOUNT_OFFSET)[0]
            if spec.check_impact_flags:
                matcher["flags"] = list(struct.unpack_from(">BB", body, IMPACT_FLAGS_OFFSET))
        # Later passive pulses during a skill selection do not pay for this level.
        if (opcode == MODIFY_RESOURCE and matcher["resource"] == XP and LEVEL_UP in found
                and spec.action.get("learn") is not None):
            continue
        if matcher["kind"] == "projectile" and matcher["operand"] not in spec.projectile_operands:
            continue
        if (spec.exclude_target_reveals and role in ("target", "target2")
                and matcher.get("definition") == REVEALED):
            continue
        if spec.point_cast_anchor and matcher.get("definition") == REVEALED and anchor != row - 1:
            continue
        if (spec.reveal_after is not None and opcode in BUFF_GRANTS and matcher["definition"] == REVEALED
                and prior != (spec.reveal_after, actor)):
            continue
        # After the three opening grants, base-shop range (174) is
        # re-evaluated independently of the seven public speed pulses.
        if (spec.respawn_pulses and row > spec.rows[0] + 3
                and matcher.get("definition") == 174):
            continue
        if matcher["kind"] == "buff" and spec.buffs is not None and matcher["definition"] not in spec.buffs:
            continue
        if (matcher["kind"] == "resource" and spec.resources is not None
                and (matcher["resource"], matcher["sign"]) not in spec.resources):
            continue
        if (matcher["kind"] == "resource" and matcher["resource"] == spec.impact_resource
                and prior not in ((HEALTH_IMPACT, spec.target), (HEALTH_IMPACT, spec.second_target))):
            continue
        if (matcher["kind"] == "resource" and matcher["resource"] == GOLD
                and spec.gold_values is not None and matcher["exact_delta"] not in spec.gold_values):
            continue
        if matcher["kind"] == "attribute" and spec.attributes is not None and matcher["attr"] not in spec.attributes:
            continue
        if spec.attribute_grant is not None:
            if opcode in BUFF_GRANTS and matcher["definition"] == spec.attribute_grant:
                grant_row = row
            if opcode == MODIFY_ATTRIBUTE and (grant_row is None or row - grant_row > 2):
                continue
        found.add(opcode)
        entry = {"opcode": names[opcode], "actor": role, "matcher": matcher}
        if spec.check_delta_bits and opcode in (MODIFY_RESOURCE, MODIFY_ATTRIBUTE):
            offset = RESOURCE_DELTA_OFFSET if opcode == MODIFY_RESOURCE else ATTRIBUTE_DELTA_OFFSET
            entry["delta_bits"] = struct.unpack_from(">I", body, offset)[0]
        if opcode == MODIFY_RESOURCE and (spec.check_resource_mode or spec.check_resource_flags
                                          or spec.pre_state.get("prior_victim")
                                          or spec.pre_state.get("target_deaths")
                                          or (SELL_ITEM in spec.opcodes and spec.check_item_instances)):
            entry["resource_mode"] = body[RESOURCE_MODE_OFFSET]
            if (spec.check_resource_flags or spec.action["kind"] in ("income_tick", "chain_wave", "triple_tap_wave")
                    or (spec.action.get("absolute") and STOP_ACTOR in spec.opcodes)):
                entry["resource_flags"] = list(struct.unpack_from(">BB", body, RESOURCE_MODE_OFFSET + 1))
            if entry["resource_mode"] == RESOURCE_SET and matcher["exact_delta"] == 0:
                entry["matcher"] = {"kind": "resource_reset", "resource": matcher["resource"]}
        if spec.check_item_instances and opcode in (ITEM_ACTIVATED, CONSUME_ITEM, ITEM_GRANT, SELL_ITEM):
            offset = GRANTED_ITEM_INSTANCE_OFFSET if opcode == ITEM_GRANT else HELD_ITEM_INSTANCE_OFFSET
            entry["item_instance"] = struct.unpack_from(">I", body, offset)[0]
        if spec.check_grant_durations and opcode in BUFF_GRANTS:
            entry["duration_bits"] = struct.unpack_from(">H", body, BUFF_DURATION_OFFSET)[0]
            if opcode == APPLY_BUFF_EXTENDED and spec.check_grant_stacks:
                entry["grant_stacks"] = struct.unpack_from(">H", body, EXTENDED_STACKS_OFFSET)[0]
                if spec.pre_state.get("lane_allies") or (
                        spec.capture == RISE and ACTOR_RESPAWN in spec.opcodes and "subject_seat" in spec.pre_state):
                    entry["grant_words"] = list(struct.unpack_from(">4I", body, EXTENDED_WORDS_OFFSET))
        if spec.bind_instances and opcode in (MODIFY_BUFF_DURATION, MODIFY_BUFF_STACK):
            instance = struct.unpack_from(">I", body, REMOVED_INSTANCE_OFFSET)[0]
            if granted.get((actor, instance)) in spec.bind_instances:
                entry["capture_instance"] = instance
                if opcode == MODIFY_BUFF_DURATION:
                    seconds = struct.unpack_from(">f", body, BUFF_DURATION_OFFSET)[0]
                    entry["matcher"] = {"kind": "buff_duration", "seconds": number(seconds)}
        if matcher.get("definition") in spec.bind_instances:
            offset = BUFF_INSTANCE_OFFSET if opcode in BUFF_GRANTS else REMOVED_INSTANCE_OFFSET
            entry["capture_instance"] = struct.unpack_from(">I", body, offset)[0]
        packets.append(entry)
    missing = sorted(set(spec.opcodes) - found)
    if missing:
        raise CaptureError(f"{spec.id}: rows {spec.rows} lack " + ", ".join(f"0x{code:04X}" for code in missing))
    return packets


def verify_aral_viewer(path: Path, spec: Slice) -> None:
    """The recipient is in MatchSettings. Actor IDs alone do not encode teams."""
    viewer = None
    teams = {}
    for _, packet in read_rows(path, 0, spec.rows[0]):
        if len(packet) < OPCODE_WIDTH:
            continue
        opcode, = struct.unpack_from(">H", packet)
        if opcode == MATCH_SETTINGS:
            viewer, = struct.unpack_from(">I", packet, OPCODE_WIDTH)
        elif opcode == HERO_SPAWN:
            actor, team = struct.unpack_from(">II", packet, OPCODE_WIDTH + SPAWN_ACTOR_OFFSET)
            teams[actor] = team
        paired = spec.action["kind"] in ("income_tick", "opposing_series") and spec.target is not None
        if viewer in teams and spec.actor in teams and (not paired or spec.target in teams):
            if paired and (teams[spec.actor] == teams[spec.target] or viewer == spec.target):
                raise CaptureError(f"{spec.id}: wrong opposing seats")
            role = "subject" if viewer == spec.actor else (
                "teammate" if teams[viewer] == teams[spec.actor] else "enemy")
            if spec.viewer != role:
                raise CaptureError(f"{spec.id}: actor {viewer} is a {role} viewer")
            return
    raise CaptureError(f"{spec.id}: incomplete opening roster")


def rose_inputs(path: Path, spec: Slice, names: dict[int, str]) -> tuple[dict, list[dict]]:
    """Replay third-party damage in binary32 order, independently of Blackfeather's damage."""
    rows = dict(read_rows(path, *spec.rows))
    for row in (17383, 17544, 17695):
        if struct.unpack_from(">HII", rows[row]) != (PLAY_TARGET_ABILITY, spec.actor, spec.target):
            raise CaptureError(f"{spec.id}: unexpected swing target at {row}")
    for row in (17620, 17623):
        if struct.unpack_from(">HII", rows[row]) != (HEALTH_IMPACT, 5026, spec.actor):
            raise CaptureError(f"{spec.id}: expected second minion at {row}")
    if (struct.unpack_from(">HI", rows[17491]) != (MOVE_TO_CORRECTION, spec.target)
            or struct.unpack_from(">HI", rows[17559]) != (PLAY_POINT_ABILITY, spec.actor)):
        raise CaptureError(f"{spec.id}: missing lead position or Rose cast")
    external = {}
    for row, packet in rows.items():
        if packet.startswith(struct.pack(">HI", HEALTH_IMPACT, spec.target)):
            source, bits = struct.unpack_from(">II", packet, OPCODE_WIDTH + IMPACT_SOURCE_OFFSET)
            if source != spec.actor:
                external[row] = bits
    if list(external) != [17483, 17509, 17580, 17631, 17632, 17639, 17642, 17683]:
        raise CaptureError(f"{spec.id}: return fire changed")
    grants = []
    for row in (17598, 17599):
        opcode, target, source, duration, instance, definition = struct.unpack_from(">HIIHIH", rows[row])
        if (opcode, target, source) != (APPLY_BUFF_COMPACT, spec.target, spec.actor):
            raise CaptureError(f"{spec.id}: expected a compact lead grant at {row}")
        grants.append(dict(opcode=names[opcode], duration_bits=duration, instance=instance, definition=definition))
    setup = dict(lead_position=struct.unpack_from(">ff", rows[17491], OPCODE_WIDTH + CORRECTION_COORDINATES_OFFSET),
                 aim=struct.unpack_from(">fff", rows[17559], OPCODE_WIDTH + POINT_PLAY_COORDINATES_OFFSET),
                 return_fire=list(external.values()))
    return setup, grants


def verify_controller_reuse(path: Path, spec: Slice) -> None:
    """Resolve cancellations against live pre-purchase grants, never a future regrant."""
    active = {}
    cancelled = []
    regranted = []
    for row, packet in read_rows(path, 0, spec.rows[1]):
        if len(packet) < 6:
            continue
        op, actor = struct.unpack_from(">HI", packet)
        if actor != spec.actor:
            continue
        if op in BUFF_GRANTS:
            handle, definition = struct.unpack_from(">IH", packet, OPCODE_WIDTH + BUFF_INSTANCE_OFFSET)
            active[handle] = definition
            if row >= spec.rows[0] and definition in spec.reused_controllers:
                regranted.append((definition, handle))
        elif op in BUFF_REMOVALS:
            handle, = struct.unpack_from(">I", packet, OPCODE_WIDTH + REMOVED_INSTANCE_OFFSET)
            definition = active.pop(handle, None)
            if row >= spec.rows[0] and op == CANCEL_BUFF:
                if regranted:
                    raise CaptureError(f"{spec.id}: late controller cancellation at {row}")
                cancelled.append((definition, handle))
    if (tuple(d for d, _ in cancelled) != spec.reused_controllers or cancelled != regranted
            or len({h for _, h in cancelled if h}) != len(cancelled)):
        raise CaptureError(f"{spec.id}: controller reuse mismatch {cancelled} -> {regranted}")


def build(path: Path, spec: Slice, names: dict[int, str]) -> dict:
    if spec.mode == "aral" and (spec.action["kind"] == "activate_point_item" and spec.check_item_instances
                                or spec.check_activation or spec.check_origins or spec.pre_state.get("lane_allies")
                                or spec.action["kind"] in ("opening_ranks", "income_tick", "opposing_series",
                                                           "destroy_enemy_scout_cam")
                                or spec.pre_state.get("prior_ranks") is not None
                                or spec.respawn_pulses and ("subject_seat" in spec.pre_state or spec.viewer == "enemy")):
        verify_aral_viewer(path, spec)
    pre_state = spec.pre_state.copy()
    if spec.action["kind"] == "income_tick" and spec.target is not None:
        prepare_opposing_income(path, spec, pre_state)
    if spec.action["kind"] == "opposing_series":
        prepare_opposing_series(path, spec, pre_state)
    if pre_state.get("rose_chain"):
        pre_state["rose_chain"], contact_grants = rose_inputs(path, spec, names)
    if row := pre_state.pop("shroudstep_contact_row", None):
        impact, lockout = (packet for _, packet in read_rows(path, row, row + 1))
        if (struct.unpack_from(">HI", impact) != (HEALTH_IMPACT, spec.actor)
                or struct.unpack_from(">HIIH", lockout) != (APPLY_BUFF_COMPACT, spec.actor, spec.actor, 0x4700)
                or struct.unpack_from(">H", lockout, OPCODE_WIDTH + BUFF_DEFINITION_OFFSET)[0] != 826):
            raise CaptureError(f"{spec.id}: missing pre-cast barrier lockout")
        damage, = struct.unpack_from(">f", impact, OPCODE_WIDTH + IMPACT_AMOUNT_OFFSET)
        pre_state["shroudstep_contact"] = -damage
    if spec.pre_state.get("spent_foot"):
        grant = next(read_rows(path, 2720, 2720))[1]
        spent, crit = (packet for _, packet in read_rows(path, 5525, 5526))
        if (struct.unpack_from(">HIIHIH", grant) != (APPLY_BUFF_COMPACT, spec.actor, spec.actor, 0xbc00, 3928, 304)
                or struct.unpack_from(">HII", spent) != (CANCEL_BUFF, spec.actor, 3928)
                or struct.unpack_from(">HIIIHBB", crit) != (HEALTH_IMPACT, 1502, spec.actor, 0xc2ef72c3, 5, 0, 1)):
            raise CaptureError(f"{spec.id}: missing Minion's Foot grant or consumption")
    action = spec.action.copy()
    if action["kind"] == "activate_point_item" and spec.check_item_instances:
        activation, spawn, aura = (packet for _, packet in read_rows(path, *spec.rows))
        aim = struct.unpack_from(">ff", activation, OPCODE_WIDTH + ACTIVATION_TARGET_OFFSET + 4)
        x, _, z = struct.unpack_from(">fff", spawn, OPCODE_WIDTH + SPAWN_POSITION_OFFSET)
        if (struct.unpack_from(">I", spawn, OPCODE_WIDTH + SPAWN_ACTOR_OFFSET)[0] != spec.target
                or (x, z) != aim or struct.unpack_from(">HII", aura) != (APPLY_BUFF_COMPACT, spec.target, spec.actor)):
            raise CaptureError(f"{spec.id}: expected an unclipped deployment and its owner's aura")
        pre_state.update(position=[x, z])
        action.update(x=0., z=0.)
    if (row := action.pop("wound_row", None)) is not None:
        grant = next(read_rows(path, row, row))[1]
        if (struct.unpack_from(">HI", grant) != (APPLY_BUFF_COMPACT, spec.actor)
                or struct.unpack_from(">H", grant, OPCODE_WIDTH + BUFF_DEFINITION_OFFSET)[0] != MORTAL_WOUNDS):
            raise CaptureError(f"{spec.id}: missing Mortal Wounds before flask")
    if action["kind"] == "solo_contact" and action["learn_target_a"]:
        # Row 8479 is the visibility update. The earlier grant establishes Shroudstep.
        _, grant = next(read_rows(path, 5902, 5902))
        if struct.unpack_from(">HII", grant) != (GRANT_ABILITY, spec.target, 0):
            raise CaptureError(f"{spec.id}: missing Idris A grant")
    if spec.reused_controllers:
        verify_controller_reuse(path, spec)
    if spec.self_play:
        if spec.mode == "aral":
            verify_aral_viewer(path, spec)
        rows = [packet for _, packet in read_rows(path, *spec.rows)]
        if (len(rows) != spec.rows[1] - spec.rows[0] + 1
                or len(rows) != len(spec.opcodes)
                or any(struct.unpack_from(">HI", p) != (op, spec.actor) for p, op in zip(rows, spec.opcodes))
                or struct.unpack_from(">HII", rows[1]) != (PLAY_TARGET_ABILITY, spec.actor, 0xffffffff)):
            raise CaptureError(f"{spec.id}: missing payment or self play")
        grants = [p for p in rows if struct.unpack_from(">H", p)[0] == APPLY_BUFF_COMPACT]
        if ({struct.unpack_from(">H", p, OPCODE_WIDTH + BUFF_DEFINITION_OFFSET)[0] for p in grants}
                != spec.bind_instances or any(struct.unpack_from(">II", p, OPCODE_WIDTH)
                                               != (spec.actor, spec.actor) for p in grants)):
            raise CaptureError(f"{spec.id}: unexpected self grant")
    if action["kind"] == "attack_from_rest":
        first, last = spec.rows
        packets = [packet for _, packet in read_rows(path, first, last)]
        if STOP_ACTOR in spec.opcodes:
            if not packets or struct.unpack_from(">HI", packets.pop(0)) != (STOP_ACTOR, spec.actor):
                raise CaptureError(f"{spec.id}: missing attacker stop")
            first += 1
        if (len(packets) != last - first + 1
                or struct.unpack_from(">HII", packets[0]) != (PLAY_TARGET_ABILITY, spec.actor, spec.target)):
            raise CaptureError(f"{spec.id}: wrong swing or target")
        if template := pre_state.get("world_template"):
            spawns = (packet for _, packet in read_rows(path, 0, first - 1)
                      if packet.startswith(ENTITY_SPAWN.to_bytes(2, "big"))
                      and struct.unpack_from(">I", packet, OPCODE_WIDTH + SPAWN_ACTOR_OFFSET)[0] == spec.target)
            latest = next(reversed(list(spawns)), None)
            if latest is None or struct.unpack_from(">I", latest, OPCODE_WIDTH)[0] != template:
                raise CaptureError(f"{spec.id}: missing target declaration")
        local_only = template is not None and template not in STRUCTURE_TEMPLATES
        sight = (REVEALED,) if local_only else (REVEALED, GLOBALLY_VISIBLE)
        if spec.exact_impacts:
            hit = struct.pack(">HII", HEALTH_IMPACT, spec.target, spec.actor)
            release_end = 1 + int(spec.check_origins) + len(sight)
            # A lifesteal receipt may close the window after the weapon hit.
            if (struct.unpack_from(">H", packets[-1])[0] != HEALTH_IMPACT
                    or not any(p.startswith(hit) for p in packets[release_end:])):
                raise CaptureError(f"{spec.id}: missing final impact")
            packets = packets[:release_end]
        elif spec.follow_up:
            play = struct.pack(">HI", PLAY_TARGET_ABILITY, spec.actor)
            releases = [i for i, p in enumerate(packets) if p.startswith(play)]
            width = 1 + int(spec.check_origins) + len(sight)
            if releases != [0, len(packets) - width]:
                raise CaptureError(f"{spec.id}: expected two releases")
            second = packets[-width:]
            if (struct.unpack_from(">HII", second[0]) != (PLAY_TARGET_ABILITY, spec.actor, spec.target)
                    or second[0][OPCODE_WIDTH + TARGET_PLAY_SELECTOR_OFFSET]
                    == packets[0][OPCODE_WIDTH + TARGET_PLAY_SELECTOR_OFFSET]
                    or second[1] != packets[1]):
                raise CaptureError(f"{spec.id}: follow-up hand, anchor or victim mismatch")
            for grant, definition in zip(packets[2:width], sight):
                if (struct.unpack_from(">HII", grant) != (APPLY_BUFF_COMPACT, spec.actor, spec.actor)
                        or struct.unpack_from(">H", grant, OPCODE_WIDTH + BUFF_DEFINITION_OFFSET)[0] != definition):
                    raise CaptureError(f"{spec.id}: wrong first sight grant")
        sight_handles = set()
        for packet, definition in zip(packets[-len(sight):], sight):
            if (struct.unpack_from(">HII", packet) != (APPLY_BUFF_COMPACT, spec.actor, spec.actor)
                    or struct.unpack_from(">H", packet, OPCODE_WIDTH + BUFF_DEFINITION_OFFSET)[0] != definition):
                raise CaptureError(f"{spec.id}: wrong sight grant or source")
            handle, = struct.unpack_from(">I", packet, OPCODE_WIDTH + BUFF_INSTANCE_OFFSET)
            if not handle or handle in sight_handles:
                raise CaptureError(f"{spec.id}: missing or reused sight handle")
            sight_handles.add(handle)
        x, z = 0., 0.
        if spec.check_origins:
            if struct.unpack_from(">HI", packets[1]) != (MOVE_TO_CORRECTION, spec.actor):
                raise CaptureError(f"{spec.id}: missing release position")
            x, z = struct.unpack_from(">ff", packets[1], OPCODE_WIDTH + CORRECTION_COORDINATES_OFFSET)
        pre_state.update(position=[x, z], target_position=[x + spec.attack_distance, z])
        if spec.attack_in_sight:
            # Establish team sight before a release inside brush.
            pre_state["target2_position"] = [x, z]
    if action.get("absolute"):
        first = spec.rows[0] + int(STOP_ACTOR in spec.opcodes)
        play, correction = (packet for _, packet in read_rows(path, first + 1, first + 2))
        if (struct.unpack_from(">HI", play) != (PLAY_POINT_ABILITY, spec.actor)
                or struct.unpack_from(">HI", correction) != (MOVE_TO_CORRECTION, spec.actor)):
            raise CaptureError(f"{spec.id}: expected point play followed by its origin")
        x, height, z = struct.unpack_from(">fIf", play, OPCODE_WIDTH + POINT_PLAY_COORDINATES_OFFSET)
        # Project the raw request once. The independent 0416 remains the expected output.
        if (row := action.pop("request_row", None)) is not None:
            request = next(read_rows(path, row, row), (None, b""))[1]
            if len(request) != struct.calcsize(">HfIfBx"):
                raise CaptureError(f"{spec.id}: missing padded point request at {row}")
            opcode, x, height, z, selector = struct.unpack(">HfIfBx", request)
            if opcode != REQUEST_POINT_ABILITY or selector != action["slot"]:
                raise CaptureError(f"{spec.id}: unexpected point request at {row}")
        action.update(x=x, y_bits=height, z=z)
        origin = struct.unpack_from(">ff", correction, OPCODE_WIDTH + CORRECTION_COORDINATES_OFFSET)
        if STOP_ACTOR in spec.opcodes:
            stop = next(read_rows(path, first, first))[1]
            opcode, actor, sx, sy, sz, flag = struct.unpack_from(">HIfffB", stop)
            if (opcode, actor, sx, sz, flag) != (STOP_ACTOR, spec.actor, *origin, 0):
                raise CaptureError(f"{spec.id}: stop and correction disagree")
            pre_state["stop_height"] = sy
        pre_state = dict(pre_state, position=list(origin))
        if spec.viewer == "enemy" and pre_state["target_position"] is None:
            # Keep the stationary caster inside the recording team's sight.
            pre_state["target_position"] = [origin[0] + 2., origin[1]]
    if action["kind"] == "fish_food_interrupt":
        row = action.pop("move_row")
        _, move = next(read_rows(path, row, row))
        opcode, seat, x, z = struct.unpack_from(">HBff", move)
        if (opcode, seat) != (MOVE_TO, KARAS_RETREAT_SLOT):
            raise CaptureError(f"{spec.id}: expected Karas MoveTo at {row}")
        action["destination"] = [x, z]
        _, play = next(read_rows(path, spec.rows[0] + 1, spec.rows[0] + 1))
        if struct.unpack_from(">HI", play) != (PLAY_POINT_ABILITY, spec.actor):
            raise CaptureError(f"{spec.id}: missing Fish Food cast")
        action["coordinates"] = list(struct.unpack_from(">fff", play, OPCODE_WIDTH + POINT_PLAY_COORDINATES_OFFSET))
    return {
        "id": spec.id,
        **({"wire_instances": True} if spec.wire_instances else {}),
        "source_capture": spec.capture,
        "source_lines": list(spec.rows),
        "mode": spec.mode,
        "subject_hero": spec.subject_hero,
        "viewer": spec.viewer,
        "level": spec.level,
        "pre_state": pre_state,
        "action": action,
        "step_ticks": spec.step_ticks,
        "expected_sequence": expected_sequence(path, spec, names),
        **({"retail_contact_grants": contact_grants} if pre_state.get("rose_chain") else {}),
        "forbidden_opcodes": [{"opcode": names[code], "definition": buff} for code, buff in spec.forbidden],
    }


def render(fixture: dict) -> str:
    return json.dumps(fixture, indent=2) + "\n"


def default_analysis_dir(root: Path) -> Path:
    """Find the sibling vg checkout even when running in a linked worktree."""
    try:
        common = subprocess.check_output(
            ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
            cwd=root, text=True, stderr=subprocess.DEVNULL,
        )
    except (OSError, subprocess.CalledProcessError):
        pass
    else:
        root = Path(common.strip()).parent
    return root.parent / "vg" / "_ana"


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("captures", type=Path, nargs="*", help="JSONL or packets.bin files; defaults to all captures")
    parser.add_argument("--analysis-dir", type=Path, help="capture root (default: ../vg/_ana beside the main checkout)")
    parser.add_argument("--repo-root", type=Path, default=ROOT)
    parser.add_argument("--slice", action="append", dest="slices", help="limit to these slice IDs")
    parser.add_argument("--write", action="store_true", help="write the fixtures instead of verifying them")
    args = parser.parse_args(argv)
    if not args.captures:
        analysis = args.analysis_dir or default_analysis_dir(args.repo_root)
        aral = analysis / "HackedGlory" / "reports" / "decoded_matches"
        matches = analysis / "HackedGlory" / "mitm" / "matches"
        args.captures = [analysis / RISE, aral / ARAL, aral / ARAL_8033, aral / ARAL_B98D,
                         matches / ARAL_8454, matches / ARAL_36D9, matches / ARAL_2BEC, matches / ARAL_2F70]
    captures = {f"{path.parent.name}/{path.name}" if path.name == "packets.bin" else path.name: path
                for path in args.captures}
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
        elif not path.is_file() or path.read_bytes() != text.encode("utf-8"):
            stale += 1
            print(f"STALE {path.name}")
        else:
            print(f"ok {path.name}")
    return int(stale > 0)


if __name__ == "__main__":
    raise SystemExit(main())

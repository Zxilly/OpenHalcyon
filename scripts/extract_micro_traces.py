#!/usr/bin/env python3
"""Derive the micro-trace fixtures from official captures, or verify them.

Each slice names a capture, the rows holding one short cause-and-effect chain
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
FIXTURES = Path("crates/game/tests/fixtures/micro_traces")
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
TELEPORT_TO = 0x0409
FIRE_PROJECTILE = 0x040D
FIRE_POINT_PROJECTILE = 0x040E
FIRE_DIRECTED_PROJECTILE = 0x040F
DETONATE_PROJECTILE = 0x0410
REQUEST_POINT_ABILITY = 0x0412
PLAY_TARGET_ABILITY = 0x0415
PLAY_POINT_ABILITY = 0x0416
OVERRIDE_ABILITY = 0x041A
CLEAR_ABILITY_OVERRIDE = 0x041B
MODIFY_ATTRIBUTE = 0x041C
MODIFY_RESOURCE = 0x041D
HEALTH_IMPACT = 0x041E
CREATE_ZONE_OF_CONTROL = 0x0421
DESTROY_ZONE_OF_CONTROL = 0x0423
MODIFY_COOLDOWN = 0x0428
MODIFY_VISIBILITY = 0x042B
MOVE_TO_CORRECTION = 0x042E
ACTOR_UNDEAD = 0x042F
ACTOR_DEATH = 0x0430
ACTOR_RESPAWN = 0x0432
RESPAWN_TIMER = 0x0433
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
ON_POINT_IMPACT = 0x004A
CRYSTAL_ABILITY_IMPACT = 10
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
UNTARGETED_ACTIVATION = 2
MOVE_DESTINATION_OFFSET = 1
KARAS_RETREAT_SLOT = 0x14  # 8454884c, row 23917
POINT_PLAY_Y_OFFSET = 8
POINT_PLAY_SELECTOR_OFFSET = 16
TARGET_PLAY_SELECTOR_OFFSET = 8
OPCODE_WIDTH = 2
REVEALED = 61

HEALTH = 0
ALTERNATE_HP = 1
ENERGY = 2
STAMINA = 3
BARRIER = 4
FORTIFIED_HEALTH = 5
GOLD = 6
XP = 8
KILLS = 9
DEATHS = 10
ASSISTS = 11
ASSIST_STREAK = 12
ASSISTED_CS = 13
JUNGLE_CS = 14
TOTAL_CS = 15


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
    # Resolve the observer's delivery reservation when comparing handles.
    # Older fixtures bind logical slots before the transport rewrites them.
    wire_instances: bool = False


def state(**changes) -> dict:
    """Setup applied before the action; `None` keeps the room's own value."""
    base = {"hp": None, "energy": None, "gold": None, "position": None, "items": [], "active_buffs": [],
            "target_hero": None, "target_position": None, "target_hp": None}
    return {**base, **changes}


def aral_unlock(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str,
                slot: int, viewer: str, *, level: int = 5) -> Slice:
    """Keep the payment, threshold change and the hero-specific learn operand together."""
    return Slice(name, capture, rows, actor, (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY),
                 "aral", hero, level, state(xp=89. if level == 4 else 129.),
                 {"kind": "grant_xp", "amount": 1.8, "learn": slot}, 1, viewer=viewer,
                 check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,))


def structure_bounty(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str,
                     level: int, seat: int, allies: tuple[int, int], tower: int, behind: int,
                     stacks: int, *, twin: int | None = None, last_guard: bool = False) -> Slice:
    """All three seat-ordered payments and the protection decrements behind a destroyed turret."""
    if tower in (2007, 2015):
        action = "destroy_outer_turret"
    elif twin is not None:
        action = "destroy_last_lane_turret"
    elif tower in (2006, 2014):
        action = "destroy_middle_turret"
    elif last_guard:
        action = "destroy_last_vain_turret"
    else:
        action = "destroy_vain_turret"
    # Only a ramped tower has a pair of additive damage modifiers to reverse.
    ops = (ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, DECREMENT_BUFF_STACK)
    if stacks:
        ops += (MODIFY_ATTRIBUTE,)
    return Slice(name, capture, rows, actor, ops,
                 "aral", hero, level, state(subject_seat=seat, turret_stacks=stacks or None), {"kind": action}, 24,
                 viewer="enemy", target=tower, second_target=twin, next_target=behind,
                 target_opcodes=(ACTOR_DEATH, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT, DECREMENT_BUFF_STACK),
                 next_target_opcodes=(DECREMENT_BUFF_STACK,), check_decrements=True, check_killer=True,
                 ally=allies[0], second_ally=allies[1], ally_opcodes=(MODIFY_RESOURCE,),
                 resources=frozenset({(GOLD, 1)}), check_delta_bits=True,
                 buffs=frozenset({61}), bind_instances=frozenset({61}), check_grant_durations=True)


def assisted_kill(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str,
                  level: int, target: int, victim: str, ally: int, second: int | None = None,
                  *, first_blood: bool = False, last_hits: int = 0,
                  prior_victim: str | None = None, prior_deaths: int = 0,
                  double_kill: bool = False, subject_died: bool = False,
                  rebooting: bool = False) -> Slice:
    counters = (GOLD, KILLS, DEATHS, ASSISTS, ASSIST_STREAK)
    if prior_victim or prior_deaths or rebooting:
        counters += (TOTAL_CS,)
    return Slice(name, capture, rows, actor,
                 (ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE, MODIFY_RESOURCE),
                 "aral", hero, level, state(position=[0., 0.], target_hero=victim, target_position=[1.5, 0.],
                                            first_blood_taken=not first_blood and not prior_deaths,
                                            **({"target_rebooting": True} if rebooting else {}),
                                            **({"prior_double_kill": True} if double_kill else {}),
                                            **({"subject_died": True} if subject_died else {}),
                                            **({"target_deaths": prior_deaths} if prior_deaths else {}),
                                            **({"prior_victim": prior_victim} if prior_victim else {}),
                                            **({"target_last_hits": last_hits} if last_hits else {})),
                 {"kind": "kill_hero_with_two_assists" if second else "kill_hero_with_one_assist"}, 24,
                 viewer="enemy", target=target, check_killer=True,
                 target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE, MODIFY_RESOURCE),
                 ally=ally, second_ally=second, ally_opcodes=(MODIFY_RESOURCE,),
                 buffs=frozenset({61}), bind_instances=frozenset({61}), check_grant_durations=True,
                 attributes=frozenset({41, 42}), resources=frozenset((r, 1) for r in counters),
                 exact_resources=counters, check_delta_bits=True, check_resource_mode=rebooting)


def flask_pulses(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str,
                 level: int, viewer: str, items: list[int], *, check_activation: bool = False) -> Slice:
    return Slice(name, capture, rows, actor, (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, HEALTH_IMPACT),
                 "rise5v5_solo" if capture == RISE else "aral", hero, level,
                 state(position=[0., 0.], hp=300., energy=100., items=items,
                       subject_seat=2 if capture == RISE else 0),
                 {"kind": "activate_item", "item_id": 2000}, 24, viewer=viewer,
                 check_item_instances=True, check_activation=check_activation,
                 buffs=frozenset({259}), bind_instances=frozenset({259}),
                 check_grant_durations=True, resources=frozenset({(BARRIER, 1)}), exact_resources=(BARRIER,),
                 check_delta_bits=True, self_impact_sources=frozenset({actor}), exact_impacts=True,
                 check_impact_flags=True)


def respawn(name: str, capture: str, row: int, actor: int, hero: str, level: int, viewer: str) -> Slice:
    return Slice(name, capture, (row, row + 3), actor, (ACTOR_RESPAWN, APPLY_BUFF_EXTENDED, APPLY_BUFF_COMPACT),
                 "rise5v5_solo" if capture == RISE else "aral", hero, level, state(),
                 {"kind": "advance_to_respawn"}, 1, viewer=viewer, buffs=frozenset({251, 174, 173}),
                 bind_instances=frozenset({251, 174, 173}), check_grant_durations=True, check_grant_stacks=True)


def rise_return(name: str, row: int, actor: int, hero: str, level: int, seat: int) -> Slice:
    spec = respawn(name, RISE, row, actor, hero, level, "subject")
    return spec._replace(pre_state=state(subject_seat=seat))


def respawn_run(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str, level: int,
                viewer: str, *, seat: int | None = None) -> Slice:
    """The opening recharge carries seven stacks. Each speed pulse allocates a fresh handle."""
    spec = respawn(name, capture, rows[0], actor, hero, level, viewer)
    if seat is not None:
        spec = spec._replace(pre_state=state(subject_seat=seat))
    definitions = frozenset({251, 174, 173, 253})
    return spec._replace(rows=rows, step_ticks=41, buffs=definitions, bind_instances=definitions, respawn_pulses=True)


def stun_sweep(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str, level: int,
               target: int, victim: str, items: list[int], target_items: list[int], action: dict,
               viewer: str, *, origin: tuple[float, float] | None = None,
               caster: tuple[float, float] | None = None, **setup) -> Slice:
    """The impact interrupts every ability and each held active item in native order."""
    ops = (APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY)
    x, z = origin or (4., 0.)
    return Slice(name, capture, rows, actor, ops, "aral", hero, level,
                 state(position=list(caster or (x - 4., z)), target_hero=victim, target_position=[x, z],
                       items=items, target_items=target_items, **setup),
                 action, 50, viewer=viewer, target=target, target_opcodes=ops, buffs=frozenset({22}),
                 check_origins=origin is not None,
                 bind_instances=frozenset({22}), check_grant_durations=True, check_cast_fields=True)


def shop_pair(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str, level: int,
              viewer: str, items: list[int], purchases: tuple[int, int], grants: tuple[int, ...] = (),
              *, upgrade: bool = False, balance: int = 5000) -> Slice:
    ops = (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, ITEM_GRANT)
    if upgrade:
        ops += (CONSUME_ITEM,)
    if grants:
        ops += (APPLY_BUFF_COMPACT,)
    return Slice(name, capture, rows, actor, ops, "aral", hero, level, state(gold=balance, items=items),
                 {"kind": "buy_pair", "first": purchases[0], "second": purchases[1]}, 8, viewer=viewer,
                 buffs=frozenset(grants), bind_instances=frozenset(grants), check_grant_durations=True,
                 resources=frozenset({(GOLD, -1)}), check_delta_bits=True, check_item_instances=True)


def moving_gust(name: str, rows: tuple[int, int], level: int, rank: int, height: int,
                victims: tuple[int, int], items: list[int], *, distance: float = 7.9) -> Slice:
    """A moving cast through two minions. Preserve the recorded aim height and both contacts."""
    return Slice(name, ARAL_8454, rows, 1504,
                 (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
                  FIRE_DIRECTED_PROJECTILE, HEALTH_IMPACT), "aral", "Karas", level,
                 state(position=[-4.25, 4.33], items=items, talent_slot=2,
                       lane_pair=[[2.5, 4.5], [3.5, 4.5]], walk_before_cast=True),
                 {"kind": "cast_point_ability", "slot": 0, "rank": rank, "x": distance, "z": 0.2, "y_bits": height},
                 36, viewer="enemy", target=victims[0], second_target=victims[1], point_cast_anchor=True,
                 buffs=frozenset({61, 1346}), bind_instances=frozenset({61, 1346}), projectile_operands=frozenset({226}),
                 resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), check_delta_bits=True,
                 exact_impacts=True, check_cast_fields=True, check_grant_durations=True, check_impact_flags=True)


def lane_bounty(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str, level: int,
                viewer: str, minion: int) -> Slice:
    """Unshared last hit, including the corpse reveal, both CS counters and the full XP award."""
    counters = (GOLD, JUNGLE_CS, TOTAL_CS, XP)
    return Slice(name, capture, rows, actor, (ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE),
                 "rise5v5_solo" if capture == RISE else "aral", hero, level, state(),
                 {"kind": "kill_lane_minion"}, 10, viewer=viewer, target=minion,
                 target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT), check_killer=True,
                 buffs=frozenset({61}), bind_instances=frozenset({61}), check_grant_durations=True,
                 resources=frozenset((r, 1) for r in counters), exact_resources=counters, check_delta_bits=True)


def wave_credit(name: str, capture: str, row: int, actor: int, hero: str, level: int,
                viewer: str, minion: int, kind: str) -> Slice:
    spec = lane_bounty(name, capture, (row, row + 5), actor, hero, level, viewer, minion)
    return spec._replace(action={"kind": kind}, check_resource_mode=True)


def shared_wave(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str,
                level: int, viewer: str, minion: int, kind: str, allies: tuple[tuple[int, str], ...],
                contributors: tuple[int, ...], *, hp: float = 1., prior_last_hit: bool = False) -> Slice:
    """The poorest ally gets 44/45. Assisted CS follows first damage, XP follows descending seats."""
    spec = lane_bounty(name, capture, rows, actor, hero, level, viewer, minion)
    if not 1 <= len(allies) <= 2:
        raise ValueError(f"{name}: expected one or two nearby allies")
    roles = {actor_id: role for (actor_id, _), role in zip(allies, ("ally", "ally2"))}
    counters = (*spec.exact_resources, ASSISTED_CS)
    return spec._replace(
        pre_state=state(target_hp=hp, lane_allies=[who for _, who in allies],
                        lane_contributors=[roles[seat] for seat in contributors],
                        **({"prior_last_hit": True} if prior_last_hit else {})),
        action={"kind": kind}, opcodes=(*spec.opcodes, APPLY_BUFF_EXTENDED),
        ally=allies[0][0], second_ally=allies[1][0] if len(allies) == 2 else None,
        ally_opcodes=(APPLY_BUFF_EXTENDED, MODIFY_RESOURCE),
        buffs=frozenset({44, 45, 61}), bind_instances=frozenset({44, 45, 61}),
        resources=frozenset((r, 1) for r in counters), exact_resources=counters,
        check_grant_stacks=True, check_resource_mode=True,
    )


def component_upgrade(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str, level: int,
                      viewer: str, items: list[int], purchase: int, buffs: tuple[int, ...] = (),
                      *, cancel: bool = False, **setup) -> Slice:
    ops = (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT)
    if buffs:
        ops += (APPLY_BUFF_COMPACT,)
    if cancel:
        ops += (CANCEL_BUFF,)
    return Slice(name, capture, rows, actor, ops, "aral", hero, level, state(gold=5000, items=items, **setup),
                 {"kind": "buy_item", "item_id": purchase}, 1, viewer=viewer,
                 bind_instances=frozenset(buffs), wire_instances=True, check_grant_durations=True, check_item_instances=True,
                 resources=frozenset({(GOLD, -1)}), check_resource_mode=True, check_delta_bits=True)


def anchored_cast(name: str, capture: str, row: int, actor: int, hero: str, level: int, viewer: str,
                  slot: int, rank: int, *, resource: int = ENERGY, grants: tuple[int, ...] = (),
                  launch: int | None = None, double: bool = False, request_row: int | None = None, **setup) -> Slice:
    """Stationary casts carry an absolute aim and a separate correction for the caster."""
    ops = (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT)
    if launch is not None:
        ops += (FIRE_POINT_PROJECTILE,)
    definitions = frozenset((REVEALED, *grants))
    if hero == "Idris" and slot == 0:
        ops += (AUTO_MOVE_TO,)
    last = row + 3 * double + len(grants) + len(ops) - 1
    return Slice(name, capture, (row, last), actor, ops, "aral", hero, level, state(**setup),
                 {"kind": "cast_point_ability", "slot": slot, "rank": rank, "absolute": True, "request_row": request_row},
                 20, viewer=viewer, buffs=definitions, bind_instances=definitions,
                 check_grant_durations=True, check_origins=True, check_cast_fields=True,
                 resources=frozenset({(resource, -1)}), exact_resources=(resource,),
                 check_delta_bits=True, check_resource_mode=True,
                 projectile_operands=None if launch is None else frozenset({launch}))


def alpha_level(row: int, level: int) -> Slice:
    """Level growth changes the reboot pool before publishing the new XP threshold."""
    return Slice(f"aral_alpha_reboot_pool_level_{level + 1}", ARAL, (row, row + 4), 1501,
                 (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE), "aral", "Alpha", level,
                 state(xp=89. if level == 4 else 129. + 10. * (level - 5)),
                 {"kind": "grant_xp", "amount": 1.8}, 1, viewer="teammate",
                 exact_resources=(XP, ALTERNATE_HP), check_delta_bits=True, check_resource_mode=True)


def level_threshold(name: str, capture: str, row: int, actor: int, hero: str, level: int, viewer: str) -> Slice:
    """The ambient XP pulse crosses a level before the player spends the point."""
    xp = 89. if level == 4 else 129. + 10. * (level - 5)
    return Slice(name, capture, (row, row + 2), actor, (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE),
                 "aral", hero, level, state(xp=xp), {"kind": "grant_xp", "amount": 1.8}, 1,
                 viewer=viewer, exact_resources=(XP,), check_delta_bits=True, check_resource_mode=True)


def rank_up(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str, level: int,
            viewer: str, ranks: list[int], slot: int) -> Slice:
    """Recreate the learned ranks before the XP pulse, including overdrives."""
    xp = 89. if level == 4 else 129. + 10. * (level - 5)
    spec = aral_unlock(name, capture, rows, actor, hero, slot, viewer, level=level)
    return spec._replace(pre_state=state(xp=xp, prior_ranks=ranks), check_resource_mode=True)


def shop_receipt(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str, level: int,
                 viewer: str, items: list[int], purchase: int, buffs: tuple[int, ...], **setup) -> Slice:
    spec = component_upgrade(name, capture, rows, actor, hero, level, viewer, items, purchase, buffs, **setup)
    ops = (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, ITEM_GRANT)
    if buffs:
        ops += (APPLY_BUFF_COMPACT,)
    return spec._replace(opcodes=ops, forbidden=((CONSUME_ITEM, None),))


def flask_barrier(name: str, capture: str, row: int, actor: int, hero: str, level: int,
                  viewer: str, items: list[int]) -> Slice:
    """Resolve the flask before subsequent incoming damage or independent healing."""
    return Slice(name, capture, (row, row + 2), actor, (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE),
                 "aral", hero, level, state(hp=300., items=items), {"kind": "activate_item", "item_id": 2000},
                 1, viewer=viewer, check_item_instances=True, check_activation=True,
                 bind_instances=frozenset({259}), check_grant_durations=True, exact_resources=(BARRIER,),
                 check_delta_bits=True, check_resource_mode=True)


def opening_ranks(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str,
                  viewer: str, slots: list[int]) -> Slice:
    """ARAL grants four points before the first wave. Slots are inputs, not wire operands."""
    return Slice(name, capture, rows, actor, (GRANT_ABILITY,), "aral", hero, 4, state(),
                 {"kind": "opening_ranks", "slots": slots}, 4, viewer=viewer)


def spend_point(name: str, capture: str, row: int, actor: int, hero: str, level: int,
                viewer: str, ranks: list[int], slot: int) -> Slice:
    """Replay a delayed skill purchase with all previous points already spent in the room."""
    # Arcane Passage immediately publishes the passive range increment.
    passive = hero == "Lyra" and slot == 2
    ops = (GRANT_ABILITY, MODIFY_ATTRIBUTE) if passive else (GRANT_ABILITY,)
    return Slice(name, capture, (row, row + int(passive)), actor, ops,
                 "rise5v5_solo" if capture == RISE else "aral", hero, level,
                 state(prior_ranks=ranks), {"kind": "learn_ability", "slot": slot}, 1, viewer=viewer)


def income_tick(name: str, capture: str, rows: tuple[int, int], actor: int, hero: str, level: int,
                viewer: str, items: list[int], *, hp: bool, energy: bool, growth: bool) -> Slice:
    """One passive payment with regeneration and, on threshold ticks, the new XP limit."""
    ops = (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE) if growth else (MODIFY_RESOURCE,)
    threshold = 90. if level == 4 else 130. + 10. * (level - 5)
    setup = state(hp=300. if hp else None, energy=50. if energy else None, position=[0., 0.],
                  items=items, gold=1000, xp=threshold if growth else 0.)
    return Slice(name, capture, rows, actor, ops, "aral",
                 hero, level, setup, {"kind": "income_tick"}, 1, viewer=viewer,
                 exact_resources=(HEALTH, GOLD, XP, ENERGY), check_delta_bits=True, check_resource_mode=True)


def rise_payments(name: str, rows: tuple[int, int], actor: int, hero: str, level: int) -> Slice:
    """Two consecutive full-wallet-rate pairs, including Varya's tenth-second split."""
    period = 2 if hero == "Varya" else 20
    return Slice(name, RISE, rows, actor, (MODIFY_RESOURCE,), "rise5v5_solo", hero, level,
                 state(position=[0., 0.], gold=1000), {"kind": "income_tick"}, period + 1,
                 exact_resources=(GOLD, XP), check_delta_bits=True, check_resource_mode=True)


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
    # Fountain of Renewal self-activation, twin ally healing orbs and immediate self-heal pulse.
    Slice("aral_item_activate_fountain", ARAL, (74295, 74321), 0x05DE,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, HEALTH_IMPACT), "aral", "Lyra", 1,
          state(hp=500.0, position=[0.0, 0.0], items=[487]), {"kind": "activate_item", "item_id": 487}, 20,
          buffs=frozenset({61, 270}), viewer="enemy", ally=0x05E0, second_ally=0x05E1,
          self_impact_sources=frozenset({0x05DE})),
    # Glaive B (Twisted Stroke) rank 1 grants slot operand 2 and +10% passive crit chance.
    Slice("aral_ability_learn_glaive_b", ARAL_B98D, (4331, 4332), 0x05E0,
          (GRANT_ABILITY, MODIFY_ATTRIBUTE), "aral", "Glaive", 1,
          state(), {"kind": "learn_ability", "slot": 1}, 1, viewer="teammate"),
    # Healing Flask (+220 barrier) absorbs two hits (-65.724, -113.32) and reconciles -40.957 on expiry.
    Slice("aral_flask_barrier_absorb_and_expire", ARAL, (8118, 9098), 0x05DC,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, HEALTH_IMPACT), "aral", "Idris", 4,
          state(hp=500.0, position=[0.0, 0.0]), {"kind": "flask_absorb_hits", "hits": [65.724, 113.32]}, 110,
          buffs=frozenset({259}), viewer="teammate",
          resources=frozenset({(BARRIER, 1), (BARRIER, -1)})),
    # Celeste B (Core Collapse) delayed stun applies Stunned (22) and cancels the target's windup.
    Slice("aral_stun_celeste_b_core_collapse", ARAL_8033, (3839, 3980), 0x05DE,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, HEALTH_IMPACT, APPLY_BUFF_COMPACT, CANCEL_ABILITY),
          "aral", "Celeste", 1,
          state(position=[0.0, 0.0], target_hero="Reim", target_position=[3.0, 0.0]),
          {"kind": "cast_stun_on_attacking_target", "slot": 1, "x": 3.0, "z": 0.0}, 45,
          buffs=frozenset({22}), viewer="enemy", target=0x05E1,
          target_opcodes=(APPLY_BUFF_COMPACT, CANCEL_ABILITY), resources=frozenset({(ENERGY, -1)})),
    # Healing Treant kill awards jungle CS and launches the delayed recovery/barrier orb.
    Slice("rise_solo_healing_treant_kill_orb", RISE, (28636, 29262), 0x05ED,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, HEALTH_IMPACT),
          "rise5v5_solo", "Tony", 1, state(hp=500.0, energy=100.0), {"kind": "kill_healing_treant"}, 45,
          buffs=frozenset({220, 221}), target=0x23F8,
          target_opcodes=(ACTOR_DEATH,),
          resources=frozenset({(JUNGLE_CS, 1), (TOTAL_CS, 1), (BARRIER, 1)}),
          self_impact_sources=frozenset({0x23F8})),
    # Reim A (Winter Spire) hits twice (initial spire + delayed shatter) and grants fortified health on each.
    Slice("aral_aoe_reim_a_winter_spire_double_hit", ARAL_8033, (43746, 43817), 0x05E1,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, FIRE_POINT_PROJECTILE, HEALTH_IMPACT),
          "aral", "Reim", 1,
          state(position=[0.0, 0.0], target_hero="Caine", target_position=[3.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 0, "x": 3.0, "z": 0.0}, 30,
          viewer="teammate", target=0x05DC,
          resources=frozenset({(ENERGY, -1), (FORTIFIED_HEALTH, 1)})),
    # Outer turret destruction pays +300 gold to all three allies and decrements the inner turret's shield stack.
    Slice("aral_turret_destroy_team_gold", ARAL, (43947, 43952), 0x05DC,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, DECREMENT_BUFF_STACK),
          "aral", "Idris", 1, state(), {"kind": "destroy_outer_turret"}, 1,
          viewer="teammate", ally=0x05DD, second_ally=0x05DF, ally_opcodes=(MODIFY_RESOURCE,),
          target=0x07DF, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT),
          next_target=0x07DE, next_target_opcodes=(DECREMENT_BUFF_STACK,), check_decrements=True),
    # Idris A (Shroudstep) pays stamina, plays both selectors, applies dash buffs, and emits 0x0403 AutoMoveTo.
    Slice("aral_dash_idris_a_shroudstep", ARAL, (9548, 9559), 0x05DC,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, AUTO_MOVE_TO),
          "aral", "Idris", 1, state(position=[-10.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 0, "x": 4.0, "z": 0.0}, 10,
          viewer="teammate", resources=frozenset({(STAMINA, -1)})),
    # Weapon Infusion at level 7 sets 0x0443 stack=7, applies 12 split stat deltas, and consumes the item.
    Slice("aral_item_activate_weapon_infusion", ARAL_B98D, (25927, 25942), 0x05DD,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_BUFF_STACK, MODIFY_ATTRIBUTE, CONSUME_ITEM),
          "aral", "Lance", 7, state(items=[493]), {"kind": "activate_item", "item_id": 493}, 1,
          viewer="enemy"),
    # War Treads applies Buff_Item_WarTreads_Speed (282) to the caster and nearby allies.
    Slice("aral_item_activate_war_treads", ARAL, (78622, 78630), 0x05E1,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT), "aral", "Lance", 1,
          state(position=[0.0, 0.0], items=[497], subject_seat=4), {"kind": "activate_item", "item_id": 497}, 1,
          buffs=frozenset({282}), viewer="enemy", ally=0x05E0, ally_opcodes=(APPLY_BUFF_COMPACT,)),
    # Atlas Pauldron detonates after delay, applying slow buff (295) and attack-speed/WP debuffs to targets.
    Slice("aral_item_activate_atlas_pauldron", ARAL, (74756, 74932), 0x05E1,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE), "aral", "Lance", 1,
          state(position=[0.0, 0.0], items=[498], target_hero="Alpha", target_position=[2.0, 0.0]),
          {"kind": "activate_item", "item_id": 498}, 25, buffs=frozenset({295}), viewer="enemy",
          target=0x05DD, target_opcodes=(APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE),
          attributes=frozenset({13, 15})),
    # Glaive A (Afterburn) dashes via self-projectile + 0x0403, damages target, empowers range and overrides attacks.
    Slice("aral_dash_glaive_a_afterburn", ARAL_B98D, (15251, 15306), 0x05E0,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED,
           FIRE_PROJECTILE, AUTO_MOVE_TO, HEALTH_IMPACT, MODIFY_ATTRIBUTE, OVERRIDE_ABILITY),
          "aral", "Glaive", 1,
          state(position=[-6.0, 0.0], target_hero="Inara", target_position=[-2.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 0, "x": 8.0, "z": 0.0}, 20,
          buffs=frozenset({52, 61, 408}), viewer="teammate", target=0x05DF,
          resources=frozenset({(ENERGY, -1)})),
    # Caine B (Once More) with Double Bullets talent refills ammo (+inf), cancels OutOfAmmo (1208),
    # clears all 3 NoAmmo basic-attack overrides, resets A and C cooldowns, and grants FastCast (1210).
    Slice("aral_cast_caine_b_once_more", ARAL_8033, (11679, 11686), 0x05DC,
          (APPLY_BUFF_EXTENDED, CANCEL_BUFF, CLEAR_ABILITY_OVERRIDE, MODIFY_COOLDOWN, APPLY_BUFF_COMPACT),
          "aral", "Caine", 1, state(position=[0.0, 0.0], talent_slot=2),
          {"kind": "cast_point_ability", "slot": 1, "x": 4.0, "z": 0.0}, 2,
          buffs=frozenset({1204, 1208, 1210}), viewer="enemy"),
    # Amael A (Super Punch) pays energy, enters ChargeControl (1363) + Charging (1364), and transitions to Charged (1365).
    Slice("aral_cast_amael_a_charge", ARAL_8033, (4001, 4113), 0x05E0,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT),
          "aral", "Amael", 1, state(position=[0.0, 0.0]),
          {"kind": "cast_self_ability", "slot": 0, "rank": 1}, 35,
          buffs=frozenset({61, 1363, 1364, 1365}), viewer="enemy",
          resources=frozenset({(ENERGY, -1)})),
    # Varya A (Stormforged Spear) pays energy, channels WatchForStun (965), fires point projectile, and lands Impact (966) + damage.
    Slice("aral_cast_varya_a_stormforged_spear", ARAL, (5568, 5780), 0x05E0,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, FIRE_POINT_PROJECTILE, HEALTH_IMPACT),
          "aral", "Varya", 1,
          state(position=[-6.0, 0.0], target_hero="Idris", target_position=[0.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 0, "x": 6.0, "z": 0.0}, 35,
          buffs=frozenset({965, 966}), viewer="enemy", target=0x05DC,
          target_opcodes=(APPLY_BUFF_COMPACT,), resources=frozenset({(ENERGY, -1)})),
    # Alpha B (Core Charge) pays health, applies ThrusterPfx (693) + 0x0403 lunge, and stacks Overload buff/debuff (689/690).
    Slice("rise_solo_alpha_b_core_charge", RISE, (9952, 9968), 0x05F0,
          (STOP_ACTOR, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, AUTO_MOVE_TO),
          "rise5v5_solo", "Alpha", 1,
          state(position=[0.0, 0.0], target_hero="Tony", target_position=[4.0, 0.0]),
          {"kind": "cast_target_ability", "slot": 1}, 15,
          buffs=frozenset({61, 689, 690, 693}), resources=frozenset({(HEALTH, -1)})),
    # Alpha lethal damage triggers 0x042F ActorUndead + Rebooting (683) instead of immediate 0x0430 ActorDeath.
    Slice("aral_alpha_reboot_undead", ARAL, (12080, 12081), 0x05DD,
          (ACTOR_UNDEAD, APPLY_BUFF_COMPACT), "aral", "Alpha", 1,
          state(), {"kind": "deal_lethal_damage", "damage": 100000.0}, 1,
          buffs=frozenset({683}), forbidden=((ACTOR_DEATH, None),), viewer="teammate"),
    # Idris C (Shimmer Strike) attaches to an ally via 0x0406 AutoOrbit and detaches via leap-off + 0x0407 CancelAutoOrbit.
    Slice("aral_idris_c_shimmer_strike_orbit", ARAL, (25616, 25850), 0x05DC,
          (APPLY_BUFF_COMPACT, AUTO_ORBIT, PLAY_POINT_ABILITY, CANCEL_BUFF, CANCEL_AUTO_ORBIT),
          "aral", "Idris", 6,
          state(position=[0.0, 0.0]),
          {"kind": "cast_idris_shimmer_on_ally_and_leap", "x": 3.0, "z": 0.0}, 20,
          buffs=frozenset({27, 818, 820, 831, 833, 834, 835}), viewer="teammate",
          ally=0x05DD, ally_opcodes=(APPLY_BUFF_COMPACT, CANCEL_BUFF)),
    # Lyra B (Bright Bulwark) with Mobile Bulwark talent spawns an orbiting anchor (0x0406) + zone (0x0421) and despawns both (0x0407 + 0x0423).
    Slice("aral_lyra_b_bright_bulwark_zone", ARAL, (6844, 8773), 0x05DE,
          (AUTO_ORBIT, CREATE_ZONE_OF_CONTROL, CANCEL_AUTO_ORBIT, DESTROY_ZONE_OF_CONTROL),
          "aral", "Lyra", 1,
          state(position=[0.0, 0.0], talent_slot=1),
          {"kind": "cast_self_ability", "slot": 1, "rank": 1}, 190, viewer="enemy"),
    # Celeste C (Solar Storm) fires 3 directed stars (0x040F); all 3 hit Reim and the two trailing stars detonate (0x0410).
    Slice("aral_celeste_c_solar_storm_directed", ARAL_8033, (17481, 17681), 0x05DE,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, FIRE_DIRECTED_PROJECTILE,
           HEALTH_IMPACT, DETONATE_PROJECTILE),
          "aral", "Celeste", 6,
          state(position=[-6.0, 0.0], target_hero="Reim", target_position=[0.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 2, "x": 6.0, "z": 0.0}, 45,
          viewer="enemy", target=0x05E1, resources=frozenset({(ENERGY, -1)})),
    # Reim B (Chill Winds) grants FortifiedHealth (0x041D res=5 > 0) and absorbs 50% of an incoming 0x041E hit during the burst.
    Slice("aral_reim_fortified_health_gain_and_hit", ARAL_8033, (12417, 12448), 0x05E1,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          "aral", "Reim", 1,
          state(position=[0.0, 0.0], target_hero="Amael", target_position=[2.0, 0.0]),
          {"kind": "reim_fortify_and_take_hit", "incoming_damage": 12.0}, 10,
          buffs=frozenset({61, 654}),
          viewer="teammate", target=0x05E0, target_opcodes=(APPLY_BUFF_COMPACT,),
          resources=frozenset({(ENERGY, -1), (FORTIFIED_HEALTH, 1)}),
          self_impact_sources=frozenset({0x05DE})),
    # Upgrading Lifespring (518, +300 HP) -> Pulseweave (516, +450 HP) removes component HP (-300) + 0x044B before 0x043D + (+450).
    Slice("aral_item_upgrade_proportional_hp", ARAL_8033, (38211, 38219), 0x05E0,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT),
          "aral", "Amael", 1,
          state(hp=500.0, gold=2000, items=[518]),
          {"kind": "buy_item", "item_id": 516}, 1, viewer="enemy"),
    # Lyra A (Imperial Sigil) pays energy, grants recast buff (716), and heals two allies while applying speed boost (715).
    Slice("aral_lyra_a_imperial_sigil_heal", ARAL, (9953, 10030), 0x05DE,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT, APPLY_BUFF_EXTENDED),
          "aral", "Lyra", 1,
          state(position=[0.0, 0.0]),
          {"kind": "cast_lyra_sigil_on_allies", "x": 2.0, "z": 0.0}, 30,
          buffs=frozenset({715, 716}), viewer="enemy",
          ally=0x05E0, second_ally=0x05E1, ally_opcodes=(HEALTH_IMPACT, APPLY_BUFF_EXTENDED),
          resources=frozenset({(ENERGY, -1)})),
    # Tony A (Jawbreaker) punch 1 hits target, cancels stage 1 (860), clears 6 overrides (0x041B), equips stage 2 (861 + 5x 0x041A), and updates duration (0x0441).
    Slice("rise_solo_tony_a_jawbreaker_punch", RISE, (16178, 16197), 0x05ED,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT,
           CANCEL_BUFF, CLEAR_ABILITY_OVERRIDE, MODIFY_ATTRIBUTE, OVERRIDE_ABILITY, MODIFY_BUFF_DURATION),
          "rise5v5_solo", "Tony", 1,
          state(position=[0.0, 0.0], target_hero="Ringo", target_position=[1.5, 0.0]),
          {"kind": "tony_jawbreaker_punch"}, 6,
          buffs=frozenset({61, 860, 861}), target=0x23F2),
    # Lance C (Combat Roll) pays stamina, plays point selector 2, applies Combat Roll buff (752), and dashes via 0x0403 AutoMoveTo.
    Slice("aral_cast_lance_c_combat_roll", ARAL, (31179, 31182), 0x05E1,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, AUTO_MOVE_TO),
          "aral", "Lance", 6,
          state(position=[0.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 2, "x": 3.0, "z": 0.0}, 10,
          buffs=frozenset({752}), viewer="enemy", resources=frozenset({(STAMINA, -1)})),
    # Caine A (Quick Draw) stops walk, plays point cast + Reveal (61), fires 3 bullets (0x040E) with Double Bullets magazine decrements (11->10->9), slows target (1207), reduces Once More CD (-1.0s), and detonates hits (0x0410).
    Slice("aral_cast_caine_a_quick_draw", ARAL_8033, (4050, 4111), 0x05DC,
          (STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, FIRE_POINT_PROJECTILE,
           MODIFY_BUFF_STACK, HEALTH_IMPACT, MODIFY_COOLDOWN, DETONATE_PROJECTILE),
          "aral", "Caine", 1,
          state(position=[0.0, 0.0], target_hero="Reim", target_position=[4.8, 0.0], talent_slot=2),
          {"kind": "cast_caine_quick_draw", "x": 6.0, "z": 0.0}, 30,
          buffs=frozenset({61, 1205, 1207}), viewer="enemy", target=0x05E1,
          target_opcodes=(APPLY_BUFF_COMPACT,)),
    # Ringo A (Achilles Shot) pays energy, fires homing shot (0x040D), damages target (0x041E), and applies Achilles Shot slow (380).
    Slice("aral_cast_ringo_a_achilles_shot", ARAL_B98D, (22448, 22473), 0x05E1,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, HEALTH_IMPACT),
          "aral", "Ringo", 1,
          state(position=[0.0, 0.0], target_hero="Amael", target_position=[4.0, 0.0]),
          {"kind": "cast_target_ability", "slot": 0}, 15,
          buffs=frozenset({61, 380}), viewer="enemy", target=0x05DC,
          target_opcodes=(APPLY_BUFF_COMPACT,), resources=frozenset({(ENERGY, -1)})),
    # Glaive B (Twisted Stroke) pays energy, winds up target swing, and lands both the crit weapon strike and crystal bonus impact.
    Slice("aral_cast_glaive_b_twisted_stroke", ARAL_B98D, (5751, 5787), 0x05E0,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          "aral", "Glaive", 1,
          state(position=[0.0, 0.0], target_hero="Inara", target_position=[2.0, 0.0]),
          {"kind": "cast_target_ability", "slot": 1}, 10,
          buffs=frozenset({61}), viewer="teammate", target=0x05DF,
          resources=frozenset({(ENERGY, -1)})),
    # Amael C (Elbow Drop) pays energy, lunges via 0x0403, launches the target via 0x0402 AutoActorBounce (h=6, v=5), deals impact damage, and applies follow-up buff (1371).
    Slice("aral_cast_amael_c_elbow_drop_bounce", ARAL_8033, (35427, 35457), 0x05E0,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT,
           AUTO_MOVE_TO, AUTO_ACTOR_BOUNCE, HEALTH_IMPACT),
          "aral", "Amael", 6,
          state(position=[0.0, 0.0], target_hero="Reim", target_position=[4.0, 0.0]),
          {"kind": "cast_target_ability", "slot": 2}, 25,
          buffs=frozenset({61, 1371}), viewer="enemy", target=0x05E1,
          target_opcodes=(AUTO_ACTOR_BOUNCE,), resources=frozenset({(ENERGY, -1)})),
    # Alpha C (Termination Protocol) activates self-destruct buffs (686/687), grants barrier (0x041D res=4), and applies speed modifier (0x041C attr=1 layer=2 -1.0).
    Slice("aral_cast_alpha_c_termination_protocol", ARAL, (88577, 88583), 0x05DD,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, MODIFY_ATTRIBUTE),
          "aral", "Alpha", 6,
          state(position=[0.0, 0.0]),
          {"kind": "cast_self_ability", "slot": 2, "rank": 1}, 4,
          buffs=frozenset({61, 686, 687}), viewer="teammate",
          resources=frozenset({(BARRIER, 1)}), attributes=frozenset({1})),
    # Ylva C (Binding Mine) pays energy, plays point selector 3, and spawns a Binding Mine entity (0x03F2 template=437).
    Slice("aral_cast_ylva_c_binding_mine", ARAL_8033, (30691, 30694), 0x05DF,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, ENTITY_SPAWN),
          "aral", "Ylva", 6,
          state(position=[0.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 2, "x": 3.0, "z": 0.0}, 10,
          viewer="teammate", resources=frozenset({(ENERGY, -1)})),
    # Inara A (Dance of Leaves) in Solo Rise pays energy, plays target selector 0, lands bonus-weapon + crystal double impact, and applies slow buff (1161).
    Slice("rise_solo_inara_a_dance_of_leaves", RISE, (9585, 9596), 0x05EB,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          "rise5v5_solo", "Inara", 1,
          state(position=[0.0, 0.0], items=[458], target_hero="Idris", target_position=[2.0, 0.0]),
          {"kind": "cast_self_ability", "slot": 0, "rank": 1}, 6,
          buffs=frozenset({61, 1161}), target=0x05F2, target_opcodes=(APPLY_BUFF_COMPACT,),
          resources=frozenset({(ENERGY, -1)})),
    # Varya B (Arc Recursion) pays energy, plays self selector 4, and stacks Reveal (61) plus the arc buffs 969/970/973/977.
    Slice("aral_cast_varya_b_arc_recursion", ARAL, (26807, 26814), 0x05E0,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED),
          "aral", "Varya", 1, state(position=[0.0, 0.0]),
          {"kind": "cast_self_ability", "slot": 1, "rank": 1}, 2,
          viewer="enemy", resources=frozenset({(ENERGY, -1)})),
    # Varya C (Anvil's Hammer) pays energy, stops an active walk, plays selector 8, applies 61/980/979, and warns enemies (982).
    Slice("aral_cast_varya_c_anvils_hammer", ARAL, (34553, 34562), 0x05E0,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED),
          "aral", "Varya", 6,
          state(position=[0.0, 0.0], target_hero="Idris", target_position=[4.0, 0.0],
                target2_hero="Alpha", target2_position=[6.0, 0.0]),
          {"kind": "cast_self_ability", "slot": 2, "rank": 1}, 4,
          buffs=frozenset({61, 979, 980, 982}), viewer="enemy",
          target=0x05DC, second_target=0x05DD, target_opcodes=(APPLY_BUFF_COMPACT,),
          resources=frozenset({(ENERGY, -1)})),
    # Lyra C (Arcane Passage) pays energy, stops an active walk, plays point selector 3, spawns both portals (270), teleports (0x0409), and grants 704/706/707.
    Slice("aral_cast_lyra_c_arcane_passage", ARAL, (38577, 38655), 0x05DE,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, ENTITY_SPAWN, TELEPORT_TO, APPLY_BUFF_COMPACT),
          "aral", "Lyra", 6, state(position=[0.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 2, "x": 6.0, "z": 0.0}, 15,
          buffs=frozenset({704, 706, 707}), viewer="enemy", resources=frozenset({(ENERGY, -1)})),
    # Alpha A (Prime Directive) stops walk, scans with directed projectile + 692, locks target (sel=3, 61/66), cancels 692, detonates scan, and lunges via 693 + 0x0403.
    Slice("aral_cast_alpha_a_prime_directive", ARAL, (10653, 10794), 0x05DD,
          (STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, FIRE_DIRECTED_PROJECTILE,
           PLAY_TARGET_ABILITY, CANCEL_BUFF, DETONATE_PROJECTILE, AUTO_MOVE_TO),
          "aral", "Alpha", 1,
          state(position=[-6.0, 0.0], target_hero="Lance", target_position=[0.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 0, "x": 6.0, "z": 0.0}, 35,
          buffs=frozenset({61, 66, 692, 693}), viewer="teammate", target=0x05E1),
    # Reim C (Valkyrie) pays energy, stops an active walk, plays point selector 2 + Reveal (61), and spawns the Valkyrie warning entity (383).
    Slice("aral_cast_reim_c_valkyrie", ARAL_8033, (33535, 33588), 0x05E1,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, ENTITY_SPAWN),
          "aral", "Reim", 6, state(position=[0.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 2, "x": 4.0, "z": 0.0}, 20,
          buffs=frozenset({61}), viewer="teammate", resources=frozenset({(ENERGY, -1)})),
    # Caine C (Lock and Load) stops walk, plays point selector 2 + Reveal (61), fires bullet (0x040E), decrements Double Bullets magazine (11) + 1205, and hits Reim.
    Slice("aral_cast_caine_c_lock_and_load", ARAL_8033, (26778, 26832), 0x05DC,
          (STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, FIRE_POINT_PROJECTILE,
           MODIFY_BUFF_STACK, HEALTH_IMPACT),
          "aral", "Caine", 6,
          state(position=[0.0, 0.0], target_hero="Reim", target_position=[4.8, 0.0], talent_slot=2),
          {"kind": "cast_caine_lock_and_load", "x": 6.0, "z": 0.0}, 25,
          buffs=frozenset({61, 1205}), viewer="enemy", target=0x05E1),
    # Amael B (Thump) pays energy, stops an active walk, plays point selector 1 + Reveal (61), and dashes via 0x0403 AutoMoveTo.
    Slice("aral_dash_amael_b_point_dash", ARAL_8033, (4421, 4426), 0x05E0,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, AUTO_MOVE_TO),
          "aral", "Amael", 1, state(position=[0.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 1, "x": 4.0, "z": 0.0}, 6,
          buffs=frozenset({61}), viewer="enemy", resources=frozenset({(ENERGY, -1)})),
    # Ringo C (Hellfire Brew) pays energy, stops walk, plays target selector 2, channels 1.8s, launches fireball (operand 94), and reveals Ringo (61).
    Slice("aral_cast_ringo_c_hellfire_brew", ARAL_B98D, (18992, 19234), 0x05E1,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_TARGET_ABILITY, FIRE_PROJECTILE, APPLY_BUFF_COMPACT),
          "aral", "Ringo", 6,
          state(position=[0.0, 0.0], target_hero="Glaive", target_position=[6.0, 0.0]),
          {"kind": "cast_target_ability", "slot": 2}, 45,
          buffs=frozenset({61}), viewer="enemy", target=0x05E0,
          resources=frozenset({(ENERGY, -1)}), projectile_operands=frozenset({94})),
    # Idris B (Chakram) stops walk, pays stamina, launches directed chakram (0x040F) with post-ability speed (825, +0.6 MS),
    # and lands both outgoing and returning boomerang hits with ChakramHit mark (830) and +10 stamina refunds.
    Slice("aral_cast_idris_b_chakram_boomerang", ARAL, (48092, 48291), 0x05DC,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT,
           FIRE_DIRECTED_PROJECTILE, MODIFY_ATTRIBUTE, HEALTH_IMPACT),
          "aral", "Idris", 1,
          state(position=[-10.0, 0.0], target_hero="Varya", target_position=[-2.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 1, "x": 10.0, "z": 0.0}, 50,
          buffs=frozenset({61, 820, 825, 830}), viewer="teammate",
          target=0x05E0, target_opcodes=(APPLY_BUFF_COMPACT,),
          resources=frozenset({(STAMINA, -1), (STAMINA, 1)}), attributes=frozenset({16})),
    # Ylva A (Tether Mine) pays energy, plays self selector 0, and grants ChargeControl (1047) + Charging (1048).
    Slice("aral_cast_ylva_a_tether_mine", ARAL_8033, (6192, 6195), 0x05DF,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT),
          "aral", "Ylva", 1, state(position=[0.0, 0.0]),
          {"kind": "cast_self_ability", "slot": 0, "rank": 1}, 4,
          buffs=frozenset({1047, 1048}), viewer="teammate",
          resources=frozenset({(ENERGY, -1)})),
    # Ylva B (Crimson Fang) pays energy, plays target selector 2, applies Reveal (61) + lock (66), lunges (0x0403), and lands damage.
    Slice("aral_cast_ylva_b_crimson_fang", ARAL_8033, (42493, 42506), 0x05DF,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, AUTO_MOVE_TO, HEALTH_IMPACT),
          "aral", "Ylva", 1,
          state(position=[0.0, 0.0], target_hero="Celeste", target_position=[4.0, 0.0]),
          {"kind": "cast_target_ability", "slot": 1}, 15,
          buffs=frozenset({61, 66}), viewer="teammate", target=0x05DE,
          resources=frozenset({(ENERGY, -1)})),
    # Inara B (Banishing Kick) pays energy, damages target, knocks back via 0x0403 + 0x0402 bounce + buffs 34/67/1162, and backsteps via 0x0403.
    Slice("aral_cast_inara_b_banishing_kick", ARAL_B98D, (27600, 27632), 0x05DF,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT,
           AUTO_MOVE_TO, AUTO_ACTOR_BOUNCE),
          "aral", "Inara", 1,
          state(position=[0.0, 0.0], target_hero="Amael", target_position=[1.09, 0.0]),
          {"kind": "cast_point_ability", "slot": 1, "x": 4.0, "z": 0.0}, 15,
          buffs=frozenset({61, 34, 67, 1162}), viewer="enemy", target=0x05DC,
          target_opcodes=(APPLY_BUFF_COMPACT, AUTO_MOVE_TO, AUTO_ACTOR_BOUNCE),
          resources=frozenset({(ENERGY, -1)})),
    # Inara C (Spirit Walk) pays energy, plays self selector 2, and grants Reveal (61) + Rally aura/recast buffs (1167, 1165).
    Slice("aral_cast_inara_c_spirit_walk", ARAL_B98D, (17523, 17528), 0x05DF,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT),
          "aral", "Inara", 6, state(position=[0.0, 0.0]),
          {"kind": "cast_self_ability", "slot": 2, "rank": 1}, 4,
          buffs=frozenset({61, 1165, 1167}), viewer="enemy",
          resources=frozenset({(ENERGY, -1)})),
    # Scout Trap (495) emits ItemActivated (0x044C), spawns the trap entity (0x03F2 template=388), and consumes the item (0x044B).
    Slice("aral_item_activate_scout_trap", ARAL_8033, (4680, 4683), 0x05E0,
          (ITEM_ACTIVATED, ENTITY_SPAWN, CONSUME_ITEM),
          "aral", "Amael", 1, state(position=[0.0, 0.0], items=[495]),
          {"kind": "activate_item", "item_id": 495}, 4, viewer="enemy"),
    # Flare (481) emits ItemActivated (0x044C), fires a point projectile (0x040E), and consumes the item (0x044B).
    Slice("aral_item_activate_flare", ARAL_B98D, (5143, 5145), 0x05DD,
          (ITEM_ACTIVATED, FIRE_POINT_PROJECTILE, CONSUME_ITEM),
          "aral", "Lance", 1, state(position=[0.0, 0.0], items=[481]),
          {"kind": "activate_point_item", "item_id": 481, "x": 6.0, "z": 0.0}, 4, viewer="enemy"),
    # Ardan A (Vanguard) in Solo Rise dashes via 0x0403 to an ally and grants speed (519), barrier buff (518), and BARRIER (+0x041D).
    Slice("rise_solo_ardan_a_vanguard", RISE, (38013, 38141), 0x05EC,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, AUTO_MOVE_TO, MODIFY_RESOURCE),
          "rise5v5_solo", "Ardan", 1, state(position=[0.0, 0.0]),
          {"kind": "cast_ally_ability", "slot": 0}, 20,
          buffs=frozenset({61, 518, 519}), ally=0x05EE,
          ally_opcodes=(APPLY_BUFF_COMPACT, MODIFY_RESOURCE),
          resources=frozenset({(BARRIER, 1)})),
    # Glaive C (Bloodsong) pays energy, plays target selector 3 + Reveal (61), cleaves two heroes across all 3 swings,
    # resets Bloodsong stacks to 0 (0x0443), and removes the 1-stack weapon/crystal vamp attributes (-0.012 each).
    Slice("aral_cast_glaive_c_bloodsong", ARAL_B98D, (14743, 14867), 0x05E0,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT,
           MODIFY_BUFF_STACK, MODIFY_ATTRIBUTE),
          "aral", "Glaive", 6,
          state(position=[0.0, 0.0], target_hero="Ringo", target_position=[2.0, 0.0],
                target2_hero="Lance", target2_position=[-2.0, 0.0]),
          {"kind": "cast_glaive_bloodsong_with_stack"}, 25,
          buffs=frozenset({61}), viewer="teammate",
          target=0x05E1, second_target=0x05DD,
          resources=frozenset({(ENERGY, -1)}), attributes=frozenset({23, 24})),
    # Varya B (Arc Recursion) dash recast plays selectors 5 & 7, cancels move-available (977) + double-dash (974),
    # grants quick-spear (968) + redash control (969), and dashes via 0x0403 AutoMoveTo.
    Slice("aral_cast_varya_b_arc_dash", ARAL, (27240, 27250), 0x05E0,
          (PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, CANCEL_BUFF, AUTO_MOVE_TO),
          "aral", "Varya", 1, state(position=[0.0, 0.0]),
          {"kind": "cast_varya_arc_dash", "x": 4.0, "z": 0.0}, 10,
          buffs=frozenset({61, 968, 969, 974, 977}), viewer="enemy"),
    # Amael A (Super Punch) rank 3 charged release cancels 1363/1365, sets 12s CD, applies 52 + self-proj (214) + 0x0403 lunge
    # + follow-up (1371), and knocks the victim back with damage, 0x0403, 0x0402 bounce (h=10, d=2.65), and buff 34.
    Slice("aral_cast_amael_a_super_punch_release", ARAL_8033, (4251, 4283), 0x05E0,
          (PLAY_POINT_ABILITY, CANCEL_BUFF, MODIFY_COOLDOWN, APPLY_BUFF_EXTENDED,
           FIRE_PROJECTILE, AUTO_MOVE_TO, APPLY_BUFF_COMPACT, HEALTH_IMPACT, AUTO_ACTOR_BOUNCE),
          "aral", "Amael", 5,
          state(position=[0.0, 0.0], target_hero="Ylva", target_position=[4.97, 0.0]),
          {"kind": "cast_amael_super_punch_release", "rank": 3, "x": 5.0, "z": 0.0}, 25,
          buffs=frozenset({34, 52, 1363, 1365, 1371}), viewer="enemy",
          target=0x05DF, target_opcodes=(APPLY_BUFF_COMPACT, AUTO_MOVE_TO, AUTO_ACTOR_BOUNCE),
          projectile_operands=frozenset({214})),
    # Inara C (Spirit Walk) dash recast cancels rally buff (1165), sets 81s CD (with Halcyon Chargers 10% CDR),
    # applies dash buff (52), launches dash projectile (187), and dashes via 0x0403 AutoMoveTo.
    Slice("aral_cast_inara_c_spirit_walk_dash", ARAL_B98D, (17755, 17762), 0x05DF,
          (PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, CANCEL_BUFF, MODIFY_COOLDOWN,
           APPLY_BUFF_EXTENDED, FIRE_PROJECTILE, AUTO_MOVE_TO),
          "aral", "Inara", 6, state(position=[0.0, 0.0], items=[490]),
          {"kind": "cast_inara_spirit_walk_dash", "x": 5.0, "z": 0.0}, 10,
          buffs=frozenset({52, 61, 1165}), viewer="enemy",
          projectile_operands=frozenset({187})),
    # Starter Scout Cam (526, instance 2001) emits ItemActivated (0x044C) and spawns VisionTotem (template 392).
    Slice("aral_item_activate_scout_cam", ARAL, (19240, 19241), 0x05DC,
          (ITEM_ACTIVATED, ENTITY_SPAWN),
          "aral", "Idris", 1, state(position=[0.0, 0.0]),
          {"kind": "activate_point_item", "item_id": 2001, "x": 3.0, "z": 0.0}, 4, viewer="teammate"),
    # Halcyon Chargers (490) emits ItemActivated (0x044C) and applies ItemHalcyonChargersSprint (281).
    Slice("aral_item_activate_halcyon_chargers", ARAL_8033, (16099, 16100), 0x05E1,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT),
          "aral", "Reim", 1, state(items=[490]),
          {"kind": "activate_item", "item_id": 490}, 2, viewer="teammate",
          buffs=frozenset({281})),
    # Solo Rise Gold Treant (324) kill reveals the corpse (61), launches recovery orb (oper 46), awards +220 gold,
    # jungle/total CS +1, and XP, then grants recovery buff (220), heals HP, and restores energy when the orb lands.
    Slice("rise_solo_gold_treant_kill", RISE, (42067, 42338), 0x05ED,
          (ACTOR_DEATH, FIRE_PROJECTILE, MODIFY_RESOURCE, APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          "rise5v5_solo", "Tony", 1, state(hp=500.0, energy=100.0),
          {"kind": "kill_gold_treant"}, 45,
          buffs=frozenset({61, 220}), target=0x23ED, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT),
          resources=frozenset({(GOLD, 1), (JUNGLE_CS, 1), (TOTAL_CS, 1), (XP, 1), (ENERGY, 1)}),
          self_impact_sources=frozenset({0x23ED}), projectile_operands=frozenset({46})),
    # Solo Rise First Blood kill records victim death (attr 42 + res 10) and pays killer +375 gold, kill (attr 41 + res 9), and XP.
    Slice("rise_solo_hero_kill_first_blood", RISE, (9790, 9797), 0x05EB,
          (ACTOR_DEATH, MODIFY_ATTRIBUTE, MODIFY_RESOURCE),
          "rise5v5_solo", "Inara", 1,
          state(position=[0.0, 0.0], target_hero="Idris", target_position=[1.5, 0.0], target_hp=1.0),
          {"kind": "basic_attack"}, 15, target=0x05F2,
          target_opcodes=(ACTOR_DEATH, MODIFY_ATTRIBUTE, MODIFY_RESOURCE),
          resources=frozenset({(GOLD, 1), (XP, 1), (KILLS, 1), (DEATHS, 1)})),
    # Solo Rise Sprint Boots (477) purchase deducts 300 gold, grants item 477, and applies bucket-0 buff 274 with no 0x041C move-speed delta.
    Slice("rise_solo_item_buy_sprint_boots", RISE, (38034, 38036), 0x05EE,
          (MODIFY_RESOURCE, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "rise5v5_solo", "Varya", 1, state(gold=1000),
          {"kind": "buy_item", "item_id": 477}, 1,
          buffs=frozenset({274}), forbidden=((MODIFY_ATTRIBUTE, None),)),
    # Solo Rise turret shot on Alpha plays target selector, reveals turret (61), fires shot (oper 113), damages target, and ramps turret (193 + 0.625 WP/CP).
    Slice("rise_solo_turret_shot_hero_ramp", RISE, (12486, 12581), 0x07D9,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, HEALTH_IMPACT, MODIFY_ATTRIBUTE),
          "rise5v5_solo", "Varya", 1, state(target_hero="Alpha"),
          {"kind": "turret_attack"}, 1,
          buffs=frozenset({61, 193}), target=0x05F0,
          projectile_operands=frozenset({113})),
    # Upgrading Sprint Boots (477) -> Travel Boots (478) in ARAL cancels buff 274, consumes 477, grants 478 + 100 HP, and applies 275 + travel buff 273.
    Slice("aral_item_upgrade_travel_boots", ARAL, (30803, 30810), 0x05DC,
          (BUY_ITEM, MODIFY_RESOURCE, CANCEL_BUFF, CONSUME_ITEM, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "aral", "Idris", 1, state(gold=1000, items=[477]),
          {"kind": "buy_item", "item_id": 478}, 1,
          buffs=frozenset({273, 274, 275})),
    # Varya A (Quick Spear) after Arc Recursion dash pays energy, stops walk, plays selectors 0 & 2, cancels QuickSpearAvailable (968),
    # watches for stun (965), launches the spear (0x040E), and lands Impact (966) + damage on Idris.
    Slice("aral_cast_varya_a_quick_spear", ARAL, (27786, 27942), 0x05E0,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT,
           CANCEL_BUFF, FIRE_POINT_PROJECTILE, HEALTH_IMPACT),
          "aral", "Varya", 1,
          state(position=[-6.0, 0.0], target_hero="Idris", target_position=[0.0, 0.0]),
          {"kind": "cast_varya_quick_spear", "x": 6.0, "z": 0.0}, 30,
          buffs=frozenset({61, 965, 966, 968}), viewer="enemy",
          target=0x05DC, target_opcodes=(APPLY_BUFF_COMPACT,),
          resources=frozenset({(ENERGY, -1)})),
    # Lyra A (Imperial Sigil) recast detonation cancels recast buff (716), sets 12.95s CD (with Hourglass 7.5% CDR),
    # heals the ally with burst buff (713), and deals burst crystal damage to the enemy.
    Slice("aral_cast_lyra_a_sigil_detonate", ARAL, (10137, 10145), 0x05DE,
          (PLAY_TARGET_ABILITY, CANCEL_BUFF, MODIFY_COOLDOWN, HEALTH_IMPACT, APPLY_BUFF_COMPACT),
          "aral", "Lyra", 1,
          state(position=[0.0, 0.0], items=[473], target_hero="Alpha", target_position=[2.0, 0.0]),
          {"kind": "cast_lyra_sigil_detonate", "x": 2.0, "z": 0.0}, 4,
          buffs=frozenset({713, 716}), viewer="enemy",
          ally=0x05E1, ally_opcodes=(HEALTH_IMPACT, APPLY_BUFF_COMPACT),
          target=0x05DD),
    # Ylva B (Crimson Fang) with Legendary Shattered Fang talent spawns two ShatteredFangTrap entities (438) around its
    # dual damage impacts, then grants Adrenaline (1050), +45% attack speed (attr 15), and sets attack recovery cooldown.
    Slice("aral_cast_ylva_b_shattered_fang", ARAL_8033, (4466, 4484), 0x05DF,
          (PLAY_TARGET_ABILITY, ENTITY_SPAWN, HEALTH_IMPACT, APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE, MODIFY_COOLDOWN),
          "aral", "Ylva", 4,
          state(position=[0.0, 0.0], items=[505, 500], talent_slot=2,
                target_hero="Amael", target_position=[4.0, 0.0]),
          {"kind": "cast_ylva_shattered_fang"}, 20,
          buffs=frozenset({1050}), viewer="teammate", target=0x05E0),
    # Glaive A (Afterburn) empowered punt stuns (22) and knocks back (0x0403 + 34) the victim with damage,
    # builds Bloodsong stack 1 (411 + attr 23/24), cancels Afterburn windup (408), removes +1.0 range (attr 16), and clears 4 overrides.
    Slice("aral_cast_glaive_a_afterburn_punt", ARAL_B98D, (15491, 15547), 0x05E0,
          (STOP_ACTOR, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, AUTO_MOVE_TO,
           HEALTH_IMPACT, MODIFY_ATTRIBUTE, CANCEL_BUFF, CLEAR_ABILITY_OVERRIDE),
          "aral", "Glaive", 6,
          state(position=[0.0, 0.0], target_hero="Inara", target_position=[1.5, 0.0]),
          {"kind": "cast_glaive_afterburn_punt"}, 15,
          buffs=frozenset({22, 34, 61, 66, 408, 411}), viewer="teammate",
          target=0x05DF, target_opcodes=(APPLY_BUFF_COMPACT, AUTO_MOVE_TO)),
    # Ringo Heroic Perk (Double Down) with Twirling Silver (381) active stops walk, plays target selector 3 + 61/66,
    # cancels Double Down (379), clears all 4 basic-attack overrides, fires the empowered crit shot (oper 92), and damages Amael.
    Slice("aral_perk_ringo_double_down", ARAL_B98D, (6623, 6689), 0x05E1,
          (STOP_ACTOR, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, CANCEL_BUFF,
           CLEAR_ABILITY_OVERRIDE, FIRE_PROJECTILE, HEALTH_IMPACT),
          "aral", "Ringo", 1,
          state(position=[0.0, 0.0], target_hero="Amael", target_position=[4.0, 0.0],
                target2_hero="Lyra"),
          {"kind": "ringo_double_down_attack"}, 15,
          buffs=frozenset({61, 66, 379}), viewer="enemy",
          target=0x05DC, projectile_operands=frozenset({92})),
    # Solo Rise Crystal Treant (326) kill orders ActorDeath before DeathReveal (61), Crystal Orb (1066),
    # and recovery projectile (oper 46), awards +80 gold, jungle/total CS +1, and XP, then heals HP and restores energy (220).
    Slice("rise_solo_crystal_treant_kill", RISE, (23484, 23711), 0x05ED,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, MODIFY_RESOURCE, HEALTH_IMPACT),
          "rise5v5_solo", "Tony", 1, state(hp=500.0, energy=100.0),
          {"kind": "kill_crystal_treant"}, 45,
          buffs=frozenset({61, 220, 1066}), target=0x23F5, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT),
          resources=frozenset({(GOLD, 1), (JUNGLE_CS, 1), (TOTAL_CS, 1), (XP, 1), (ENERGY, 1)}),
          self_impact_sources=frozenset({0x23F5}), projectile_operands=frozenset({46})),
    # Solo Rise Big Bear (327) kill emits ActorDeath + DeathReveal (61) on the corpse and pays +90 gold, jungle/total CS +1, and +24 XP.
    Slice("rise_solo_big_bear_kill", RISE, (14173, 14178), 0x05ED,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE),
          "rise5v5_solo", "Tony", 1, state(),
          {"kind": "kill_big_bear"}, 10,
          buffs=frozenset({61}), target=0x23F3, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT),
          resources=frozenset({(GOLD, 1), (JUNGLE_CS, 1), (TOTAL_CS, 1), (XP, 1)})),
    # Tony A (Jawbreaker) punch 3 lands damage, cancels stage 3 (862), clears 6 overrides,
    # removes +1.8 range (attr 16), and cancels the master Jawbreaker buff (863).
    # (Stunned 22 shares the same tick and is verified in the Rust replay test.)
    Slice("rise_solo_tony_a_jawbreaker_punch3_stun", RISE, (12423, 12440), 0x05ED,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT,
           CANCEL_BUFF, CLEAR_ABILITY_OVERRIDE, MODIFY_ATTRIBUTE),
          "rise5v5_solo", "Tony", 1,
          state(position=[0.0, 0.0], target_hero="Ringo", target_position=[1.5, 0.0]),
          {"kind": "tony_jawbreaker_punch3"}, 6,
          buffs=frozenset({61, 862, 863}), target=0x23F3),
    # Solo Rise base shop upgrade from Swift Shooter (460, +10% AS) -> Blazing Salvo (463, +20% AS)
    # deducts 400 gold, removes -0.1 AS, consumes 460, grants 463, and applies +0.2 AS.
    Slice("rise_solo_item_upgrade_blazing_salvo", RISE, (38470, 38474), 0x05EE,
          (MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT),
          "rise5v5_solo", "Varya", 1, state(gold=1000, items=[460]),
          {"kind": "buy_item", "item_id": 463}, 1),
    # Travel Boots (478) active emits ItemActivated (0x044C) and applies ItemTravelBootsSprint (279).
    Slice("aral_item_activate_travel_boots", ARAL, (49398, 49399), 0x05DC,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT),
          "aral", "Idris", 1, state(items=[478]),
          {"kind": "activate_item", "item_id": 478}, 2,
          buffs=frozenset({279}), viewer="teammate"),
    # Lance A (Impale) pays stamina, stops walk, dashes via 752 + AutoMoveTo,
    # damages Alpha, and applies Impale root (748).
    Slice("aral_cast_lance_a_impale_root", ARAL, (6322, 6478), 0x05E1,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT,
           AUTO_MOVE_TO, HEALTH_IMPACT),
          "aral", "Lance", 1,
          state(position=[-6.0, 0.0], target_hero="Alpha", target_position=[-1.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 0, "x": 6.0, "z": 0.0}, 35,
          buffs=frozenset({61, 748, 752}), viewer="enemy",
          target=0x05DD, target_opcodes=(APPLY_BUFF_COMPACT,),
          resources=frozenset({(STAMINA, -1)})),
    # Varya Heroic Perk (Chain Lightning) basic attack marks target (961), damages it, primes chain (962),
    # grants self-buff 55, and detonates Chain Lightning (963) with follow-up crystal damage.
    Slice("aral_perk_varya_chain_lightning", ARAL, (9893, 9978), 0x05E0,
          (STOP_ACTOR, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED, HEALTH_IMPACT),
          "aral", "Varya", 1,
          state(position=[0.0, 0.0], target_hero="Alpha", target_position=[4.0, 0.0]),
          {"kind": "basic_attack"}, 35,
          buffs=frozenset({55, 961, 962, 963}), viewer="enemy",
          target=0x05DD, target_opcodes=(APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED)),
    # Caine Heroic Perk (Out of Ammo) on the final bullet (oper 193) drops magazine stack to 0,
    # applies OutOfAmmo (1208), overrides basic attacks (8/9/10 -> 3), and begins Reloading (1209).
    Slice("aral_perk_caine_out_of_ammo", ARAL_8033, (11434, 11440), 0x05DC,
          (FIRE_PROJECTILE, MODIFY_BUFF_STACK, APPLY_BUFF_COMPACT, OVERRIDE_ABILITY),
          "aral", "Caine", 1,
          state(position=[0.0, 0.0], target_hero="Reim", target_position=[4.0, 0.0], talent_slot=2),
          {"kind": "caine_fire_last_round"}, 15,
          buffs=frozenset({1208, 1209}), viewer="enemy",
          projectile_operands=frozenset({193})),
    # Ylva A (Tether Mine) charged release fires projectile (oper 192), cancels ChargeControl (1047) and Charged (1049),
    # sets 7s cooldown (key 0x649508D4), lands dual damage impacts, and applies Stunned (22) to Caine.
    Slice("aral_cast_ylva_a_tether_release", ARAL_8033, (13546, 13566), 0x05DF,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, CANCEL_BUFF,
           MODIFY_COOLDOWN, HEALTH_IMPACT),
          "aral", "Ylva", 5,
          state(position=[0.0, 0.0], target_hero="Caine", target_position=[3.0, 0.0]),
          {"kind": "cast_ylva_tether_release", "rank": 3}, 15,
          buffs=frozenset({22, 61, 66, 1047, 1049}), viewer="teammate",
          target=0x05DC, target_opcodes=(APPLY_BUFF_COMPACT,),
          projectile_operands=frozenset({192})),
    # Reim Heroic Perk (Frostguard) basic attack grants FortifiedHealth (+res 5), deals damage,
    # and applies Frostguard DoT (657) + Chill (656) to Celeste.
    Slice("aral_perk_reim_frostguard_chill", ARAL_8033, (3793, 3815), 0x05E1,
          (STOP_ACTOR, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, HEALTH_IMPACT),
          "aral", "Reim", 1,
          state(position=[0.0, 0.0], target_hero="Celeste", target_position=[1.5, 0.0]),
          {"kind": "basic_attack"}, 15,
          buffs=frozenset({61, 66, 656, 657}), viewer="teammate",
          target=0x05DE, target_opcodes=(APPLY_BUFF_COMPACT,),
          resources=frozenset({(FORTIFIED_HEALTH, 1)})),
    # Multi-component upgrade Travel Boots (478) + Void Battery (474) -> Halcyon Chargers (490)
    # deducts 50 gold, tears down 478 (HP, buffs 275/273, -0.5 MS) and 474 (energy/regen), grants 490 + stats + travel buff 273.
    Slice("aral_item_upgrade_halcyon_chargers", ARAL_B98D, (26007, 26022), 0x05E1,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CANCEL_BUFF, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Ringo", 1, state(gold=1000, items=[478, 474]),
          {"kind": "buy_item", "item_id": 490}, 1,
          buffs=frozenset({273, 275}), viewer="enemy"),
    # Glaive Heroic Perk (Bloodsong) basic attack onto Lance deals impact damage, grants Bloodsong (411),
    # and adds +1.2% weapon and crystal lifesteal (attrs 23 & 24).
    Slice("aral_perk_glaive_bloodsong_stack", ARAL_B98D, (15002, 15036), 0x05E0,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT, MODIFY_ATTRIBUTE),
          "aral", "Glaive", 6,
          state(position=[0.0, 0.0], target_hero="Lance", target_position=[1.5, 0.0]),
          {"kind": "glaive_bloodsong_attack"}, 15,
          buffs=frozenset({61, 66, 411}), viewer="teammate",
          target=0x05DD, attributes=frozenset({23, 24})),
    # Solo Rise living return to base shop emits extended 174 then compact 173 from base keeper 6530.
    Slice("rise_solo_base_shop_enter", RISE, (37972, 37973), 0x05EE,
          (APPLY_BUFF_EXTENDED, APPLY_BUFF_COMPACT),
          "rise5v5_solo", "Varya", 1, state(),
          {"kind": "enter_base_shop"}, 4,
          buffs=frozenset({173, 174})),
    # Solo Rise base shop exit cancels only icon 173 after the 1.5s store grace and never cancels 174.
    Slice("rise_solo_base_shop_exit", RISE, (39290, 39290), 0x05EE,
          (CANCEL_BUFF,),
          "rise5v5_solo", "Varya", 1, state(),
          {"kind": "exit_base_shop"}, 40,
          buffs=frozenset({173}), forbidden=((CANCEL_BUFF, 174),)),
    # Solo Rise lane melee minion kill emits ActorDeath + DeathReveal (61) on the corpse and pays +35 gold, CS, and XP.
    Slice("rise_solo_minion_kill_gold", RISE, (14559, 14564), 0x05EE,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE),
          "rise5v5_solo", "Varya", 1, state(),
          {"kind": "kill_lane_minion"}, 10,
          buffs=frozenset({61}), target=0x20FC, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT),
          resources=frozenset({(GOLD, 1), (JUNGLE_CS, 1), (TOTAL_CS, 1), (XP, 1)})),
    # Solo Rise Small Bear (328) kill emits ActorDeath + DeathReveal (61) on the corpse and pays +25 gold, CS, and +6 XP.
    Slice("rise_solo_small_bear_kill", RISE, (31389, 31396), 0x05ED,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE),
          "rise5v5_solo", "Tony", 1, state(),
          {"kind": "kill_small_bear"}, 10,
          buffs=frozenset({61}), target=0x23F9, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT),
          resources=frozenset({(GOLD, 1), (JUNGLE_CS, 1), (TOTAL_CS, 1), (XP, 1)})),
    # Varya B (Arc Recursion) second dash plays point selector 6 + Reveal (61), cancels 978,
    # refreshes QuickSpearAvailable (968) + RedashControl (969), and dashes via 0x0403 AutoMoveTo.
    Slice("aral_cast_varya_b_second_dash", ARAL, (36804, 36810), 0x05E0,
          (PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, CANCEL_BUFF, AUTO_MOVE_TO),
          "aral", "Varya", 1, state(position=[0.0, 0.0]),
          {"kind": "cast_varya_arc_second_dash", "x": 4.0, "z": 0.0}, 10,
          buffs=frozenset({61, 968, 969, 978}), viewer="enemy"),
    # Lance C (Combat Roll) empowered basic attack onto Idris plays selector 3 + 61/66/747,
    # lands weapon impact + 746 + bonus crystal impact, and cancels Combat Roll empower (739).
    Slice("aral_cast_lance_c_combat_roll_strike", ARAL, (52064, 52094), 0x05E1,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED, HEALTH_IMPACT, CANCEL_BUFF),
          "aral", "Lance", 6,
          state(position=[0.0, 0.0], target_hero="Idris", target_position=[1.5, 0.0]),
          {"kind": "lance_combat_roll_strike"}, 15,
          buffs=frozenset({61, 66, 739, 746, 747}), viewer="enemy",
          target=0x05DC, target_opcodes=(APPLY_BUFF_COMPACT,)),
    # Alpha surviving Rebooting (683) restores HP, resets A/B cooldowns, sets 85s Reboot CD, and applies Reboot Cooldown (684).
    Slice("aral_alpha_reboot_complete", ARAL, (56845, 56850), 0x05DD,
          (MODIFY_RESOURCE, MODIFY_COOLDOWN, APPLY_BUFF_COMPACT),
          "aral", "Alpha", 6, state(position=[0.0, 0.0]),
          {"kind": "alpha_complete_reboot"}, 85,
          buffs=frozenset({684}), viewer="teammate",
          resources=frozenset({(HEALTH, 1)})),
    # Reim C (Valkyrie) center detonation grants FortifiedHealth, damages Caine, applies ReimCSlow (658),
    # then applies Stunned (22) and cancels Caine's active attack windup.
    Slice("aral_cast_reim_c_valkyrie_detonate", ARAL_8033, (33682, 33690), 0x05E1,
          (MODIFY_RESOURCE, HEALTH_IMPACT, APPLY_BUFF_COMPACT, CANCEL_ABILITY),
          "aral", "Reim", 6,
          state(position=[0.0, 0.0], target_hero="Caine", target_position=[4.0, 0.0]),
          {"kind": "cast_reim_valkyrie_detonate", "x": 4.0, "z": 0.0}, 45,
          buffs=frozenset({22, 658}), viewer="teammate",
          target=0x05DC, target_opcodes=(APPLY_BUFF_COMPACT, CANCEL_ABILITY),
          resources=frozenset({(FORTIFIED_HEALTH, 1)})),
    # Multi-component upgrade Heavy Prism (512) + Crystal Bit (459) -> Frostburn (486) deducts 1350 gold,
    # removes -45 and -15 CP, consumes both components, grants 486 + 90 CP, and applies Frostburn passive (321).
    Slice("aral_item_upgrade_frostburn", ARAL_8033, (43999, 44009), 0x05DE,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Celeste", 1, state(gold=2000, items=[512, 459]),
          {"kind": "buy_item", "item_id": 486}, 1,
          buffs=frozenset({321}), viewer="enemy"),
    # Multi-component upgrade Heavy Steel (505) + Book of Eulogies (499) -> Serpent Mask (479) deducts 1350 gold,
    # removes -45/-5 WP and cancels 326/325/329, consumes both, grants 479 + 70 WP, and applies 328/325/306/305/329.
    Slice("aral_item_upgrade_serpent_mask", ARAL_8033, (44774, 44792), 0x05DC,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CANCEL_BUFF, CONSUME_ITEM, ITEM_GRANT,
           APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED),
          "aral", "Caine", 1, state(gold=2000, items=[505, 499]),
          {"kind": "buy_item", "item_id": 479}, 1,
          buffs=frozenset({305, 306, 325, 326, 328, 329}), viewer="enemy"),
    # Multi-component upgrade Six Sins (461) + Lucky Strike (508) -> Tyrant's Monocle (491) deducts 1350 gold,
    # removes -25 WP and -0.20 crit/-0.05 crit dmg, consumes both, grants 491, and applies +60 WP/+0.35 crit/+0.15 crit dmg.
    Slice("aral_item_upgrade_tyrants_monocle", ARAL_B98D, (24870, 24880), 0x05E0,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT),
          "aral", "Glaive", 1, state(gold=2000, items=[461, 508]),
          {"kind": "buy_item", "item_id": 491}, 1, viewer="teammate"),
    # Ringo B (Twirling Silver) empowered basic attack onto Lyra plays selector 9 + 61/66,
    # fires the empowered Twirling Silver shot (oper 91), and lands both bonus crystal and weapon impacts.
    Slice("aral_perk_ringo_twirling_silver_attack", ARAL_B98D, (5642, 5689), 0x05E1,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, HEALTH_IMPACT),
          "aral", "Ringo", 4,
          state(position=[0.0, 0.0], target_hero="Lyra", target_position=[4.0, 0.0]),
          {"kind": "ringo_twirling_silver_attack"}, 15,
          buffs=frozenset({61, 66}), viewer="enemy",
          target=0x05DE, projectile_operands=frozenset({91})),
    # Alpha with Breaking Point (507) deals weapon damage to Lyra, builds stack 1 (0x0443 cnt=1), and adds +5 WP.
    Slice("aral_item_breaking_point_stack", ARAL, (74305, 74309), 0x05DD,
          (HEALTH_IMPACT, MODIFY_BUFF_STACK, MODIFY_ATTRIBUTE),
          "aral", "Alpha", 12,
          state(position=[0.0, 0.0], items=[507, 505, 505], target_hero="Lyra", target_position=[1.5, 0.0]),
          {"kind": "basic_attack"}, 25, viewer="teammate",
          target=0x05DE, attributes=frozenset({4})),
    # Lyra with Dragon's Eye (523) damages Idris in combat, builds stack 1 (0x0443 cnt=1), and adds +10 CP.
    Slice("aral_item_dragons_eye_stack", ARAL, (51200, 51207), 0x05DE,
          (HEALTH_IMPACT, MODIFY_BUFF_STACK, MODIFY_ATTRIBUTE),
          "aral", "Lyra", 6,
          state(position=[0.0, 0.0], items=[523], target_hero="Idris", target_position=[4.0, 0.0]),
          {"kind": "basic_attack"}, 35, viewer="enemy",
          target=0x05DC, attributes=frozenset({5})),
    # Multi-component active-item upgrade Warmail (538) + Lifespring (504) -> Fountain of Renewal (487) deducts 500 gold,
    # strips armor/shield/HP, cancels Lifespring (300), consumes both components, grants 487 + stats, and reapplies 300.
    Slice("aral_item_upgrade_fountain", ARAL, (63580, 63594), 0x05DE,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CANCEL_BUFF, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Lyra", 1, state(gold=1000, items=[538, 504]),
          {"kind": "buy_item", "item_id": 487}, 1,
          buffs=frozenset({300}), viewer="enemy"),
    # Alpha destroys an enemy Scout Cam (VisionTotem 392), emitting ActorDeath + DeathReveal (61) and +5 gold bounty.
    Slice("aral_scout_cam_destroy_gold", ARAL, (20171, 20174), 0x05DD,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE),
          "aral", "Alpha", 1, state(position=[0.0, 0.0], target_hero="Lance", target_position=[6.0, 0.0]),
          {"kind": "destroy_enemy_scout_cam"}, 15,
          buffs=frozenset({61}), viewer="teammate",
          target=0x1379, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT),
          resources=frozenset({(GOLD, 1)})),
    # Reim B (Chill Winds) on a chilled Celeste pays energy, plays selector, reveals (61), grants FortifiedHealth,
    # deals crystal damage, and applies ReimImmobilize (654) root.
    Slice("aral_cast_reim_b_chill_winds_root", ARAL_8033, (3739, 3749), 0x05E1,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          "aral", "Reim", 1,
          state(position=[0.0, 0.0], target_hero="Celeste", target_position=[1.8, 0.0]),
          {"kind": "cast_reim_chill_winds_root"}, 10,
          buffs=frozenset({61, 654}), viewer="teammate",
          target=0x05DE, target_opcodes=(APPLY_BUFF_COMPACT,),
          resources=frozenset({(ENERGY, -1), (FORTIFIED_HEALTH, 1)})),
    # Twin Vain Turret (301) destruction reveals the wreck (61), pays +100 gold to all three allies,
    # and decrements the Vain Crystal's guard shield stack (0x0447).
    Slice("aral_vain_turret_destroy_team_gold", ARAL_8033, (36622, 36629), 0x05DE,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, DECREMENT_BUFF_STACK),
          "aral", "Celeste", 6, state(subject_seat=2),
          {"kind": "destroy_vain_turret"}, 1,
          buffs=frozenset({61}), viewer="enemy",
          ally=0x05DC, second_ally=0x05E0, ally_opcodes=(MODIFY_RESOURCE,),
          target=0x07DC, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT),
          next_target=0x07D9, next_target_opcodes=(DECREMENT_BUFF_STACK,), check_decrements=True),
    # Upgrading Sprint Boots (477) -> War Treads (497) deducts 1300 gold, cancels 274, consumes 477,
    # grants 497 + 400 HP, and applies Travel Boots (275) + Travel passive (273).
    Slice("aral_item_upgrade_war_treads", ARAL_8033, (45330, 45338), 0x05DC,
          (BUY_ITEM, MODIFY_RESOURCE, CANCEL_BUFF, CONSUME_ITEM, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "aral", "Caine", 1, state(gold=2000, items=[477]),
          {"kind": "buy_item", "item_id": 497}, 1,
          buffs=frozenset({273, 274, 275}), viewer="enemy"),
    # Lance B (Gythian Wall) knocks Glaive into terrain wall, landing impact + 749/34/750 + AutoMoveTo,
    # then applying wall-collision Stunned (22) and cancelling Glaive's active windup.
    Slice("aral_cc_lance_b_gythian_wall_stun", ARAL_B98D, (18180, 18190), 0x05DD,
          (HEALTH_IMPACT, APPLY_BUFF_COMPACT, AUTO_MOVE_TO, CANCEL_ABILITY),
          "aral", "Lance", 6,
          state(position=[-44.61, 6.46], target_hero="Glaive", target_position=[-47.73, 6.59]),
          {"kind": "cast_lance_gythian_wall_stun", "x": -1.37, "z": 4.29}, 25,
          buffs=frozenset({22, 34, 749, 750}), viewer="enemy",
          target=0x05E0, target_opcodes=(APPLY_BUFF_COMPACT, AUTO_MOVE_TO, CANCEL_ABILITY)),
    # Solo Rise starter Healing Flask (2000) emits ItemActivated (0x044C), applies 259, and grants barrier (+res 4).
    Slice("rise_solo_item_activate_flask", RISE, (23984, 23986), 0x05EE,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE),
          "rise5v5_solo", "Varya", 1, state(hp=500.0, subject_seat=2),
          {"kind": "activate_item", "item_id": 2000}, 2,
          buffs=frozenset({259}), resources=frozenset({(BARRIER, 1)})),
    # Solo Rise Stormguard Banner (513) purchase deducts 600 gold, grants 513 + 150 HP, and applies passive buff 333.
    Slice("rise_solo_item_buy_stormguard_banner", RISE, (5916, 5919), 0x05ED,
          (MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "rise5v5_solo", "Tony", 1, state(gold=1000),
          {"kind": "buy_item", "item_id": 513}, 1,
          buffs=frozenset({333})),
    # Solo Rise Stormguard Banner (513) proc on Big Bear (327) lands basic attack + bonus true-damage impact and buff 334.
    Slice("rise_solo_stormguard_banner_proc", RISE, (11393, 11395), 0x05ED,
          (HEALTH_IMPACT, APPLY_BUFF_COMPACT),
          "rise5v5_solo", "Tony", 1, state(items=[513]),
          {"kind": "stormguard_hit_big_bear"}, 10,
          buffs=frozenset({334}), target=0x23F3, target_opcodes=(APPLY_BUFF_COMPACT,)),
    # Solo Rise Baron A (Porcupine Mortar) pays energy, plays point cast + Reveal (61),
    # damages Varya, and applies extended slow buff BaronASlow (589).
    Slice("rise_solo_baron_a_mortar_slow", RISE, (9380, 9453), 0x05F3,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT, APPLY_BUFF_EXTENDED),
          "rise5v5_solo", "Baron", 1,
          state(position=[0.0, 0.0], target_hero="Varya", target_position=[4.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 0, "x": 4.0, "z": 0.0}, 45,
          buffs=frozenset({61, 589}), target=0x05EE, target_opcodes=(APPLY_BUFF_EXTENDED,),
          resources=frozenset({(ENERGY, -1)})),
    # Varya C (Anvil's Hammer) rank 1 grants slot operand 8, passive buff 960, and +10% attack speed (attr 15).
    Slice("aral_ability_learn_varya_c", ARAL, (22216, 22218), 0x05E0,
          (GRANT_ABILITY, APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE),
          "aral", "Varya", 6, state(),
          {"kind": "learn_ability", "slot": 2}, 1,
          buffs=frozenset({960}), viewer="enemy", attributes=frozenset({15})),
    # Lyra C (Arcane Passage) rank 1 grants slot operand 3 and +0.5 passive attack range (attr 16).
    Slice("aral_ability_learn_lyra_c", ARAL, (22114, 22115), 0x05DE,
          (GRANT_ABILITY, MODIFY_ATTRIBUTE),
          "aral", "Lyra", 6, state(),
          {"kind": "learn_ability", "slot": 2}, 1,
          viewer="enemy", attributes=frozenset({16})),
    # Solo Rise Tony level-up from 1 -> 2 emits XP gain, ActionLevelUp (delta=1), and +84 base HP (attr 39).
    Slice("rise_solo_level_up", RISE, (22277, 22280), 0x05ED,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE),
          "rise5v5_solo", "Tony", 1, state(),
          {"kind": "grant_xp", "amount": 80.0}, 1,
          resources=frozenset({(XP, 1)})),
    # ARAL First Blood hero kill with two assists: victim death + DeathReveal (61) + respawn timer + death counter,
    # killer +375g + kill counter, both allies +93.75g + assist + 0.5 assist streak, and shared kill XP.
    Slice("aral_hero_kill_first_blood_assists", ARAL_B98D, (6037, 6060), 0x05E1,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, RESPAWN_TIMER, MODIFY_ATTRIBUTE, MODIFY_RESOURCE),
          "aral", "Ringo", 1,
          state(position=[0.0, 0.0], target_hero="Lyra", target_position=[4.0, 0.0], target_hp=50.0, subject_seat=4),
          {"kind": "kill_hero_with_two_assists"}, 15,
          buffs=frozenset({61}), viewer="enemy",
          target=0x05DE, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT, RESPAWN_TIMER, MODIFY_ATTRIBUTE, MODIFY_RESOURCE),
          ally=0x05DF, second_ally=0x05DD, ally_opcodes=(MODIFY_RESOURCE,),
          resources=frozenset({(GOLD, 1), (XP, 1), (KILLS, 1), (DEATHS, 1), (ASSISTS, 1), (ASSIST_STREAK, 1)})),
    # Solo Rise Baron respawn emits ActorRespawn (0x0432) followed by Sanctuary (251), ShopAccess (174), and CanShopIcon (173).
    Slice("rise_solo_hero_respawn", RISE, (12855, 12858), 0x05F3,
          (ACTOR_RESPAWN, APPLY_BUFF_EXTENDED, APPLY_BUFF_COMPACT),
          "rise5v5_solo", "Baron", 1, state(),
          {"kind": "advance_to_respawn"}, 1,
          buffs=frozenset({173, 174, 251})),
    # Flaregun (518) active emits ItemActivated (0x044C), fires point projectile (0x040E), spawns FlareGun (389),
    # and is NOT consumed (unlike single-use Flare 481).
    Slice("aral_item_activate_flaregun", ARAL_8033, (25553, 25607), 0x05E0,
          (ITEM_ACTIVATED, FIRE_POINT_PROJECTILE, ENTITY_SPAWN),
          "aral", "Amael", 1, state(position=[0.0, 0.0], items=[518]),
          {"kind": "activate_point_item", "item_id": 518, "x": 6.0, "z": 0.0}, 15,
          forbidden=((CONSUME_ITEM, None),), viewer="enemy"),
    # Outer turret targeting a lane minion immediately switches aggro to Lance after he damages an ally hero,
    # firing projectile (oper 112), dealing damage, and applying TurretRamp (193 + 0.625 WP/CP).
    Slice("aral_turret_aggro_switch_hero", ARAL, (72083, 72240), 0x07D5,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, HEALTH_IMPACT, MODIFY_ATTRIBUTE),
          "aral", "Idris", 1, state(target_hero="Lance"),
          {"kind": "turret_aggro_switch_to_hero"}, 1,
          buffs=frozenset({61, 193}), viewer="teammate", target=0x05E1,
          projectile_operands=frozenset({112})),
    # Upgrading Void Battery (474) -> Eve of Harvest (511) at level 9 deducts 1900g, strips energy/regen, consumes 474,
    # grants 511 + stats, applies buffs 308/307/328/329, and initializes vamp capacity stack (0x0443 cnt=690).
    Slice("aral_item_upgrade_eve_of_harvest", ARAL, (62548, 62564), 0x05E0,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT,
           APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED, MODIFY_BUFF_STACK),
          "aral", "Varya", 9, state(gold=2500, items=[474]),
          {"kind": "buy_item", "item_id": 511}, 1,
          buffs=frozenset({307, 308, 328, 329}), viewer="enemy"),
    # Multi-component defensive upgrade Kinetic Shield (502) + Light Armor (469) -> Slumbering Husk (525) deducts 1050g,
    # removes -55 shield / -25 armor, consumes both components, grants 525 + 55 armor + 55 shield, and applies passive 314.
    Slice("aral_item_upgrade_slumbering_husk", ARAL, (91397, 91407), 0x05DD,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Alpha", 1, state(gold=2000, items=[502, 469]),
          {"kind": "buy_item", "item_id": 525}, 1,
          buffs=frozenset({314}), viewer="teammate"),
    # Multi-component upgrade Crystal Bit (459) + Eclipse Prism (462) -> Broken Myth (496) deducts 1950g,
    # removes -15/-30 CP, consumes both components, grants 496 + 50 CP, and applies pierce buffs 319 (+10%) & 320 (+35%).
    Slice("aral_item_upgrade_broken_myth", ARAL, (91612, 91624), 0x05DC,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Idris", 1, state(gold=2500, items=[462, 459]),
          {"kind": "buy_item", "item_id": 496}, 1,
          buffs=frozenset({319, 320}), viewer="teammate"),
    # Bonesaw (482) basic attack deals weapon impact, applies BonesawShred (265), and shreds target armor (-10% layer 2).
    Slice("aral_item_bonesaw_shred", ARAL, (74305, 74307), 0x05DD,
          (HEALTH_IMPACT, APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE),
          "aral", "Alpha", 6,
          state(position=[0.0, 0.0], items=[482], target_hero="Lyra", target_position=[1.5, 0.0]),
          {"kind": "basic_attack"}, 15,
          buffs=frozenset({265}), viewer="teammate",
          target=0x05DE, target_opcodes=(APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE),
          attributes=frozenset({7})),
    # Spellfire (522) crystal ability hit applies SpellfireBurn (324), MortalWounds (29), and -33% heal/regen debuffs
    # (attrs 35 & 33) immediately before the ability HealthImpact.
    Slice("aral_item_spellfire_mortal_wounds", ARAL_8033, (43330, 43334), 0x05E1,
          (APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE, HEALTH_IMPACT),
          "aral", "Reim", 1,
          state(position=[0.0, 0.0], items=[522], target_hero="Caine", target_position=[3.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 0, "x": 3.0, "z": 0.0}, 15,
          buffs=frozenset({29, 324}), viewer="teammate",
          target=0x05DC, target_opcodes=(APPLY_BUFF_COMPACT, MODIFY_ATTRIBUTE),
          attributes=frozenset({33, 35})),
    # These windows span 1-3 seconds on the capture clocks (ARAL receive
    # timestamps, Rise VGR times). Retain the consequences after the opener.
    Slice("aral_item_fountain_ally_pulses", ARAL, (99951, 100419), 0x05DE,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, HEALTH_IMPACT),
          "aral", "Lyra", 1, state(hp=400.0, position=[0.0, 0.0], items=[487]),
          {"kind": "activate_item", "item_id": 487}, 23, buffs=frozenset({270}), viewer="enemy",
          ally=0x05E0, second_ally=0x05E1, ally_opcodes=(APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          self_impact_sources=frozenset({0x05DE}), projectile_operands=frozenset({36})),
    # The third Atlas cast reveals Lance but no enemy is in the detonation radius.
    Slice("aral_item_atlas_out_of_range", ARAL, (99396, 99739), 0x05E1,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT), "aral", "Lance", 1,
          state(position=[0.0, 0.0], items=[498], target_hero="Idris", target_position=[8.0, 0.0]),
          {"kind": "activate_item", "item_id": 498}, 22, buffs=frozenset({61}),
          forbidden=((APPLY_BUFF_COMPACT, 295),), viewer="teammate"),
    Slice("aral_item_chargers_then_chill_winds", ARAL_8033, (27306, 27449), 0x05E1,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, PLAY_TARGET_ABILITY),
          "aral", "Reim", 1, state(items=[490]),
          {"kind": "activate_then_cast", "item_id": 490, "slot": 1, "delay_ticks": 16}, 6,
          buffs=frozenset({281, 61}), viewer="teammate", resources=frozenset({(ENERGY, -1)})),
    Slice("aral_item_reflex_then_chill_winds", ARAL_8033, (45364, 45486), 0x05E1,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, PLAY_TARGET_ABILITY),
          "aral", "Reim", 1, state(items=[485]),
          {"kind": "activate_then_cast", "item_id": 485, "slot": 1, "delay_ticks": 8}, 14,
          buffs=frozenset({61, 268, 18}), viewer="teammate", resources=frozenset({(BARRIER, 1), (ENERGY, -1)})),
    Slice("aral_item_sell_then_piercing_shard", ARAL, (83264, 83423), 0x05DE,
          (SELL_ITEM, MODIFY_ATTRIBUTE, CONSUME_ITEM, MODIFY_RESOURCE, BUY_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Lyra", 1, state(items=[473], gold=1661.25),
          {"kind": "sell_then_buy", "sold": 473, "bought": 510}, 2, viewer="teammate",
          resources=frozenset({(GOLD, 1), (GOLD, -1)}), gold_values=frozenset({1786.25, -900})),
    Slice("aral_item_frostburn_then_clockwork", ARAL_8033, (43999, 44145), 0x05DE,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Celeste", 1, state(gold=4000, items=[512, 459, 472]),
          {"kind": "buy_pair", "first": 486, "second": 476}, 3, viewer="enemy",
          buffs=frozenset({321, 338}), resources=frozenset({(GOLD, -1)})),
    Slice("aral_item_buy_reflex_block", ARAL_8033, (40876, 41009), 0x05E1,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE), "aral", "Reim", 1,
          state(gold=1000), {"kind": "buy_item", "item_id": 485}, 22,
          viewer="teammate", resources=frozenset({(GOLD, -1)})),
    Slice("rise_solo_ardan_flask_pulses", RISE, (6011, 6199), 0x05EC,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, HEALTH_IMPACT),
          "rise5v5_solo", "Ardan", 1, state(hp=300.0, position=[0.0, 0.0], subject_seat=2),
          {"kind": "activate_item", "item_id": 2000}, 24, buffs=frozenset({259}),
          resources=frozenset({(BARRIER, 1)}), self_impact_sources=frozenset({0x05EC})),
    Slice("rise_solo_recall_shop_recharge", RISE, (37919, 38208), 0x05EE,
          (TIMEOUT_BUFF, TELEPORT_TO, HEALTH_IMPACT, CANCEL_BUFF, APPLY_BUFF_COMPACT),
          "rise5v5_solo", "Varya", 1, state(hp=200.0, energy=50.0, position=[0.0, 0.0]),
          {"kind": "complete_recall"}, 26, buffs=frozenset({173, 253, 25}),
          self_impact_sources=frozenset({0x05EE})),
    Slice("aral_fog_second_reveal", ARAL_B98D, (6833, 7018), 0x05E1,
          (MODIFY_VISIBILITY,), "aral", "Ringo", 1, state(target_hero="Glaive"),
          {"kind": "reenter_sight"}, 1, target=0x05E0, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_inara_dance_slow", ARAL_B98D, (9489, 9706), 0x05DF,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          "aral", "Inara", 1, state(position=[0.0, 0.0], target_hero="Amael", target_position=[1.5, 0.0]),
          {"kind": "cast_self_ability", "slot": 0}, 22, buffs=frozenset({61, 1161}),
          target=0x05DC, target_opcodes=(APPLY_BUFF_COMPACT,), viewer="enemy",
          resources=frozenset({(ENERGY, -1)})),
    # The second meter credit arms Power Pose before the dash hits both heroes.
    Slice("aral_amael_lawn_mower_return", ARAL_8033, (4421, 4618), 0x05E0,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, AUTO_MOVE_TO,
           FIRE_PROJECTILE, MODIFY_ATTRIBUTE, HEALTH_IMPACT),
          "aral", "Amael", 5, state(position=[0.0, 4.0], target_hero="Ylva", target_position=[1.0, 4.0],
                                    target2_hero="Reim", target2_position=[3.0, 4.0]),
          {"kind": "amael_return_after_punch", "x": 4.0, "z": 0.0}, 24,
          buffs=frozenset({61, 1371, 1366, 1372}), viewer="enemy", resources=frozenset({(ENERGY, -1)}),
          attributes=frozenset({4}), projectile_operands=frozenset({213}), target=0x05DF, second_target=0x05E1),
    Slice("aral_ringo_minion_double_down", ARAL_B98D, (11892, 12000), 0x05E1,
          (ACTOR_DEATH, MODIFY_RESOURCE, APPLY_BUFF_COMPACT, OVERRIDE_ABILITY),
          "aral", "Ringo", 1, state(), {"kind": "kill_lane_minion"}, 21, viewer="enemy",
          target=5023, target_opcodes=(ACTOR_DEATH,), buffs=frozenset({379}),
          resources=frozenset({(GOLD, 1), (JUNGLE_CS, 1), (TOTAL_CS, 1)}), gold_values=frozenset({70})),
    Slice("aral_ringo_turret_double_down", ARAL_B98D, (14986, 15106), 0x05E1,
          (ACTOR_DEATH, MODIFY_RESOURCE, APPLY_BUFF_COMPACT, OVERRIDE_ABILITY, DECREMENT_BUFF_STACK),
          "aral", "Ringo", 1, state(subject_seat=4), {"kind": "destroy_outer_turret"}, 21,
          viewer="teammate", target=2006, target_opcodes=(ACTOR_DEATH,), next_target=2005,
          next_target_opcodes=(DECREMENT_BUFF_STACK,), check_decrements=True, ally=0x05DF, second_ally=0x05DD,
          ally_opcodes=(MODIFY_RESOURCE,), buffs=frozenset({379}), resources=frozenset({(GOLD, 1)})),
    # Rise c65272bb. The bot's original input is absent. Start from its
    # resolved mortar aim. The next basic lands before the mortar slow.
    Slice("rise_solo_baron_projected_mortar", RISE, (23264, 23748), 1523,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED,
           FIRE_POINT_PROJECTILE, HEALTH_IMPACT), "rise5v5_solo", "Baron", 1,
          state(position=[16.499998, -54.5], target_hero="Varya", target_position=[10.85, -57.0]),
          {"kind": "baron_mortar_then_attack", "coordinates": [9.142204, 0.001899682, -57.63998], "delay_ticks": 6}, 36,
          buffs=frozenset({61, 586, 589}), target=1518, target_opcodes=(APPLY_BUFF_EXTENDED,),
          resources=frozenset({(ENERGY, -1)}), projectile_operands=frozenset({13})),
    # A normal bot aim produces two plays and one launch on the zero plane.
    Slice("rise_solo_varya_spear_launch", RISE, (30660, 31106), 1518,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, FIRE_POINT_PROJECTILE),
          "rise5v5_solo", "Varya", 1, state(position=[15.3, -57.5], energy=475.0),
          {"kind": "cast_point_ability", "slot": 0, "x": 6.0, "z": 0.0}, 32,
          buffs=frozenset({61, 965}), resources=frozenset({(ENERGY, -1)}), projectile_operands=frozenset({132})),
    # Both impacts of the killing swing precede the Stormguard marker and CS.
    Slice("rise_solo_stormguard_bear_last_hit", RISE, (14154, 14565), 1517,
          (HEALTH_IMPACT, APPLY_BUFF_COMPACT, ACTOR_DEATH, MODIFY_RESOURCE),
          "rise5v5_solo", "Tony", 1, state(items=[513], target_hp=100.0), {"kind": "kill_big_bear"}, 25, reveal_after=ACTOR_DEATH,
          buffs=frozenset({334, 61}), target=9203, target_opcodes=(APPLY_BUFF_COMPACT, ACTOR_DEATH),
          resources=frozenset({(GOLD, 1), (JUNGLE_CS, 1), (TOTAL_CS, 1), (XP, 1)}), gold_values=frozenset({90})),
    Slice("rise_solo_tony_crystal_treant_finisher", RISE, (35317, 35554), 1521,
          (PLAY_TARGET_ABILITY, HEALTH_IMPACT, APPLY_BUFF_COMPACT, CANCEL_BUFF, CLEAR_ABILITY_OVERRIDE,
           MODIFY_ATTRIBUTE, ACTOR_DEATH, FIRE_PROJECTILE, MODIFY_RESOURCE, CANCEL_ABILITY),
          "rise5v5_solo", "Tony", 1, state(), {"kind": "tony_finish_crystal_treant"}, 28,
          buffs=frozenset({61, 62, 22, 862, 863, 1066, 220}), target=9204,
          target_opcodes=(APPLY_BUFF_COMPACT, ACTOR_DEATH, CANCEL_ABILITY), self_impact_sources=frozenset({9204}),
          resources=frozenset({(GOLD, 1), (JUNGLE_CS, 1), (TOTAL_CS, 1), (XP, 1)}),
          projectile_operands=frozenset({46})),
    # The wave takes a lethal shot without the hero-only ramp.
    Slice("aral_turret_wave_last_hit", ARAL_B98D, (6292, 6466), 2007,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, HEALTH_IMPACT, ACTOR_DEATH),
          "aral", "Ringo", 1, state(), {"kind": "turret_kill_minion"}, 10,
          viewer="teammate", buffs=frozenset({61}), target=4052,
          target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT), projectile_operands=frozenset({112}),
          forbidden=((APPLY_BUFF_COMPACT, 193),)),
    # Losing the last lane turret releases both Vain turrets, one stack each.
    Slice("aral_twin_turret_unlock", ARAL_8033, (27883, 28014), 1502,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, DECREMENT_BUFF_STACK),
          "aral", "Celeste", 6, state(subject_seat=2), {"kind": "destroy_last_lane_turret"}, 23,
          buffs=frozenset({61}), viewer="enemy", ally=1500, second_ally=1504, ally_opcodes=(MODIFY_RESOURCE,),
          target=2013, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT, DECREMENT_BUFF_STACK),
          next_target=2011, next_target_opcodes=(DECREMENT_BUFF_STACK,), check_decrements=True, second_target=2012,
          resources=frozenset({(GOLD, 1)}), gold_values=frozenset({300})),
    # After first blood the split changes to 250 / 62.5 / 62.5. Double Down
    # arms after both assists have been reported.
    Slice("aral_ringo_assists_double_down", ARAL_B98D, (10009, 10200), 1505,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, RESPAWN_TIMER, MODIFY_ATTRIBUTE, MODIFY_RESOURCE, OVERRIDE_ABILITY),
          "aral", "Ringo", 1, state(position=[0.0, 0.0], target_hero="Amael", target_position=[4.0, 0.0],
                                    subject_seat=4, first_blood_taken=True),
          {"kind": "kill_hero_with_two_assists"}, 24, buffs=frozenset({61, 379}), viewer="enemy",
          target=1500, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT, RESPAWN_TIMER, MODIFY_ATTRIBUTE, MODIFY_RESOURCE),
          ally=1503, second_ally=1501, ally_opcodes=(MODIFY_RESOURCE,), attributes=frozenset({41, 42}),
          resources=frozenset({(GOLD, 1), (KILLS, 1), (DEATHS, 1), (ASSISTS, 1), (ASSIST_STREAK, 1)}),
          gold_values=frozenset({250, 62.5})),
    Slice("aral_chargers_then_fountain", ARAL, (74224, 74578), 1502,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, HEALTH_IMPACT),
          "aral", "Lyra", 1, state(hp=400.0, position=[0.0, 0.0], items=[490, 487]),
          {"kind": "chargers_then_fountain", "delay_ticks": 6}, 20, buffs=frozenset({281, 61, 270}), reveal_after=ITEM_ACTIVATED,
          viewer="enemy", ally=1504, second_ally=1505, ally_opcodes=(APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          self_impact_sources=frozenset({1502}), projectile_operands=frozenset({36})),
    Slice("aral_scout_cam_aura", ARAL, (5062, 5169), 1504,
          (ITEM_ACTIVATED, ENTITY_SPAWN, APPLY_BUFF_COMPACT), "aral", "Varya", 1,
          state(position=[0.0, 0.0]), {"kind": "activate_point_item", "item_id": 2001, "x": 3.0, "z": 0.0},
          24, viewer="teammate", buffs=frozenset({287}), target=4701, target_opcodes=(APPLY_BUFF_COMPACT,)),
    # Double Bullets spends all three rounds even when the volley misses.
    Slice("aral_caine_missed_volley", ARAL_8033, (4597, 4787), 1500,
          (PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, FIRE_POINT_PROJECTILE, MODIFY_BUFF_STACK),
          "aral", "Caine", 1, state(position=[0.0, 0.0], talent_slot=2),
          {"kind": "cast_caine_quick_draw", "x": 6.0, "z": 0.0}, 24, viewer="enemy",
          buffs=frozenset({61, 1205}), projectile_operands=frozenset({194}),
          forbidden=((DETONATE_PROJECTILE, None), (APPLY_BUFF_COMPACT, 1207))),
    Slice("aral_varya_talent_stun", ARAL, (49182, 49559), 1504,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, FIRE_POINT_PROJECTILE,
           HEALTH_IMPACT, DETONATE_PROJECTILE), "aral", "Varya", 1,
          state(position=[-6.0, 0.0], talent_slot=0, target_hero="Idris", target_position=[2.0, 0.0]),
          {"kind": "cast_point_ability", "slot": 0, "x": 10.0, "z": 0.0}, 35,
          viewer="enemy", buffs=frozenset({965, 966, 22}), target=1500, target_opcodes=(APPLY_BUFF_COMPACT,),
          resources=frozenset({(ENERGY, -1)}), projectile_operands=frozenset({132})),
    Slice("aral_heavy_steel_then_barbed_needle", ARAL_B98D, (19188, 19437), 1500,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, CANCEL_BUFF, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Amael", 1, state(gold=2000, items=[458, 499]),
          {"kind": "buy_pair", "first": 505, "second": 500}, 4, viewer="enemy",
          buffs=frozenset({325, 326, 327, 329}), resources=frozenset({(GOLD, -1)})),
    Slice("aral_item_upgrade_spellfire", ARAL_8033, (39651, 39888), 1505,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Reim", 1, state(gold=3000, items=[459, 459]),
          {"kind": "buy_item", "item_id": 522}, 25, viewer="teammate",
          buffs=frozenset({323}), resources=frozenset({(GOLD, -1)})),
    Slice("aral_piercing_shard_then_eclipse_prism", ARAL_8033, (41104, 41273), 1505,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "aral", "Reim", 1, state(gold=2000), {"kind": "buy_pair", "first": 510, "second": 462}, 9,
          viewer="teammate", buffs=frozenset({319}), resources=frozenset({(GOLD, -1)})),
    Slice("aral_item_upgrade_contraption", ARAL_8033, (38211, 38410), 1504,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT),
          "aral", "Amael", 1, state(gold=2000, items=[518]),
          {"kind": "buy_item", "item_id": 516}, 27, viewer="enemy", resources=frozenset({(GOLD, -1)})),
    # Server frame indexes include the ACK. The ground effect has its own actor.
    Slice("aral_rona_ruptured_ground", ARAL_8454, (3180, 3358), 1501,
          (PLAY_POINT_ABILITY, HEALTH_IMPACT, ENTITY_SPAWN, APPLY_BUFF_COMPACT, MODIFY_RESOURCE),
          "aral", "Hero016", 4, state(position=[0.0, 0.0], target_hero="Ardan", talent_slot=2,
                                     target_position=[6.0, 0.0], child_template=381),
          {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 6.0, "z": 0.0}, 34, viewer="teammate",
          target=1500, buffs=frozenset({574, 575, 576}), resources=frozenset({(STAMINA, 1), (FORTIFIED_HEALTH, 1)}),
          exact_resources=(STAMINA, FORTIFIED_HEALTH), impact_resource=STAMINA),
    Slice("aral_rona_foesplitter_overrides", ARAL_8454, (6702, 6880), 1501,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT, OVERRIDE_ABILITY, MODIFY_COOLDOWN),
          "aral", "Hero016", 4, state(position=[0.0, 0.0], target_hero="Karas", target_position=[2.0, 0.0]),
          {"kind": "cast_target_ability", "slot": 1}, 24, viewer="teammate", target=1504,
          buffs=frozenset({61, 578})),
    Slice("aral_rona_journey_boots_then_salvo", ARAL_8454, (62245, 62400), 1501,
          (BUY_ITEM, MODIFY_RESOURCE, CANCEL_BUFF, CONSUME_ITEM, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "aral", "Hero016", 1, state(gold=2000, items=[477]),
          {"kind": "buy_pair", "first": 489, "second": 463}, 12, viewer="teammate",
          buffs=frozenset({274, 276, 273}), resources=frozenset({(GOLD, -1)})),
    Slice("aral_ardan_reflex_then_travel", ARAL_8454, (72273, 72486), 1500,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, TIMEOUT_BUFF),
          "aral", "Ardan", 12, state(position=[0.0, 0.0], items=[485, 478]),
          {"kind": "activate_pair", "first": 485, "second": 478, "delay_ticks": 14}, 20,
          viewer="enemy", buffs=frozenset({61, 268, 18, 279}), resources=frozenset({(BARRIER, 1)}),
          forbidden=((CANCEL_BUFF, 268),)),
    Slice("aral_ardan_crucible_then_seraphic_shell", ARAL_8454, (81478, 81948), 1500,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Ardan", 1, state(gold=3000, items=[485, 501]),
          {"kind": "buy_pair", "first": 488, "second": 539}, 12, viewer="enemy",
          buffs=frozenset({341}), resources=frozenset({(GOLD, -1)})),
    # Ardan receives the first block. Karas's timeout precedes Ardan's.
    Slice("aral_crucible_ally_timeout", ARAL_8454, (96600, 96872), 1500,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, TIMEOUT_BUFF),
          "aral", "Ardan", 12, state(position=[0.0, 0.0], items=[488]),
          {"kind": "activate_item", "item_id": 488}, 34, viewer="enemy", ally=1504,
          ally_opcodes=(APPLY_BUFF_COMPACT, MODIFY_RESOURCE, TIMEOUT_BUFF), buffs=frozenset({61, 268, 18}),
          resources=frozenset({(BARRIER, 1)}), exact_resources=(BARRIER,), forbidden=((CANCEL_BUFF, 268),)),
    # The two corrections at 5417..18 begin the following basic attack.
    Slice("aral_vox_sonic_zoom_double_shot", ARAL_36D9, (5156, 5416), 1503,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, AUTO_MOVE_TO, PLAY_TARGET_ABILITY, FIRE_PROJECTILE),
          "aral", "Vox", 4, state(position=[0.0, 0.0], target_hero="SAW", target_position=[4.0, 0.0],
                                 talent_slot=2, pulse_before_zoom=True),
          {"kind": "cast_point_ability", "slot": 0, "x": 2.0, "z": 0.0}, 30, viewer="enemy",
          resources=frozenset({(ENERGY, -1)}), projectile_operands=frozenset({119})),
    Slice("aral_vox_pulse_resonance", ARAL_36D9, (6195, 6371), 1503,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, ENTITY_SPAWN, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED),
          "aral", "Vox", 4, state(position=[0.0, 0.0], target_hero="SAW", talent_slot=2,
                                 target_position=[5.0, 0.0], child_template=343),
          {"kind": "cast_self_ability", "slot": 1, "rank": 3}, 26, viewer="enemy", target=1505,
          target_opcodes=BUFF_GRANTS, buffs=frozenset({543, 545, 544, 548}), resources=frozenset({(ENERGY, -1)})),
    Slice("aral_vox_wait_for_it", ARAL_36D9, (17781, 17920), 1503,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_DIRECTED_PROJECTILE, ENTITY_SPAWN, APPLY_BUFF_EXTENDED),
          "aral", "Vox", 6, state(position=[0.0, 0.0], child_template=343, talent_slot=2),
          {"kind": "cast_point_ability", "slot": 2, "x": 8.0, "z": 0.0}, 24, viewer="enemy",
          buffs=frozenset({61, 547}), point_cast_anchor=True, projectile_operands=frozenset({120}),
          resources=frozenset({(ENERGY, -1)})),
    Slice("aral_skaarf_spitfire_pool", ARAL_2BEC, (3173, 3375), 1501,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, FIRE_DIRECTED_PROJECTILE, ENTITY_SPAWN),
          "aral", "Hero010", 4, state(position=[0.0, 0.0], child_template=375, talent_slot=2),
          {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 7.0, "z": 0.0}, 30, viewer="enemy",
          buffs=frozenset({61, 491, 492, 39}), projectile_operands=frozenset({107}),
          resources=frozenset({(ENERGY, -1)}), forbidden=((DETONATE_PROJECTILE, None),)),
    Slice("aral_gwen_buckshot_skye", ARAL_2F70, (7908, 8230), 1503,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          "aral", "Gwen", 4, state(position=[0.0, 0.0], target_hero="Skye", target_position=[4.0, 0.0],
                                  talent_slot=0, items=[512, 462, 472], attack_lead_ticks=15),
          {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 5.0, "z": 0.0}, 32, viewer="enemy",
          target=1502, target_opcodes=(APPLY_BUFF_COMPACT,), buffs=frozenset({61, 810, 67, 69, 809}),
          resources=frozenset({(ENERGY, -1)})),
    Slice("aral_alpha_bonesaw_then_breaking_point", ARAL, (69473, 69664), 1501,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Alpha", 1, state(gold=4000, items=[460, 505, 460]),
          {"kind": "buy_pair", "first": 482, "second": 507}, 4, viewer="teammate",
          buffs=frozenset({264, 330, 332, 257, 258}), resources=frozenset({(GOLD, -1)})),
    Slice("aral_reim_crystal_infusion_stacks", ARAL_8033, (43649, 43875), 1505,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_BUFF_STACK, MODIFY_ATTRIBUTE, CONSUME_ITEM),
          "aral", "Reim", 9, state(items=[494]), {"kind": "activate_item", "item_id": 494}, 25,
          viewer="teammate", buffs=frozenset({284}), attributes=frozenset({5, 25, 7, 8})),
    Slice("aral_lance_serpent_mask_then_chargers", ARAL_B98D, (20021, 20165), 1501,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CANCEL_BUFF, CONSUME_ITEM, ITEM_GRANT,
           APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED),
          "aral", "Lance", 1, state(gold=3000, items=[505, 500]),
          {"kind": "buy_pair", "first": 479, "second": 490}, 8, viewer="enemy",
          buffs=frozenset({327, 325, 329, 328, 306, 305, 273, 275, 277}),
          resources=frozenset({(GOLD, -1)}), attributes=frozenset({4, 0, 25, 2, 43, 3})),
    Slice("rise_solo_varya_swift_shooter_then_salvo", RISE, (38124, 38474), 1518,
          (MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE, CONSUME_ITEM),
          "rise5v5_solo", "Varya", 1, state(gold=1000),
          {"kind": "buy_pair", "first": 460, "second": 463}, 6, resources=frozenset({(GOLD, -1)})),
    # Rona's first channel runs out of Bloodrage. The later rank-two cast
    # ends on the cancel button instead, before the next half-second debit.
    Slice("aral_rona_red_mist_drained", ARAL_8454, (25358, 25930), 1501,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, MODIFY_COOLDOWN, MODIFY_RESOURCE,
           MODIFY_BUFF_STACK, CANCEL_BUFF, MODIFY_BUFF_DURATION),
          "aral", "Hero016", 7, state(position=[0., 0.], target_hero="Ardan", target_position=[1.5, 0.],
                                    items=[475]),
          {"kind": "red_mist", "rank": 1}, 56, viewer="teammate", bind_instances=frozenset({579, 580}), buffs=frozenset({61, 579, 580}),
          resources=frozenset({(FORTIFIED_HEALTH, 1), (STAMINA, -1)}), exact_resources=(FORTIFIED_HEALTH, STAMINA),
          forbidden=((TIMEOUT_BUFF, 579), (CANCEL_BUFF, 580))),
    Slice("aral_rona_red_mist_cancel", ARAL_8454, (50770, 51091), 1501,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, MODIFY_COOLDOWN, MODIFY_RESOURCE,
           MODIFY_BUFF_STACK, CANCEL_BUFF, MODIFY_BUFF_DURATION),
          "aral", "Hero016", 10, state(position=[0., 0.], target_hero="Ardan", target_position=[1.5, 0.],
                                     items=[475]),
          {"kind": "red_mist", "rank": 2, "cancel_ticks": 38}, 6, viewer="teammate",
          bind_instances=frozenset({579, 580}), buffs=frozenset({61, 579, 580}), resources=frozenset({(FORTIFIED_HEALTH, 1), (STAMINA, -1)}),
          exact_resources=(FORTIFIED_HEALTH, STAMINA), forbidden=((TIMEOUT_BUFF, 579), (CANCEL_BUFF, 580))),
    Slice("aral_ardan_vanguard_slow", ARAL_8454, (3710, 3894), 1500,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, HEALTH_IMPACT),
          "aral", "Ardan", 4, state(position=[0., 0.], target_hero="Hero016", target_position=[1.5, 0.], items=[504]),
          {"kind": "cast_self_ability", "slot": 0}, 20, viewer="enemy", target=1501, exclude_target_reveals=True,
          target_opcodes=BUFF_GRANTS, buffs=frozenset({61, 518, 519, 520}),
          resources=frozenset({(BARRIER, 1)}), exact_resources=(BARRIER,)),
    Slice("aral_ardan_gauntlet", ARAL_8454, (22517, 22713), 1500,
          (PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, ENTITY_SPAWN, AUTO_MOVE_TO, MODIFY_COOLDOWN,
           CREATE_ZONE_OF_CONTROL), "aral", "Ardan", 6, state(position=[0., 0.], child_template=378),
          {"kind": "cast_point_ability", "slot": 2, "x": 7., "z": 0.}, 30, viewer="enemy",
          buffs=frozenset({61, 522})),
    Slice("aral_saw_spin_up", ARAL_36D9, (4497, 4772), 1505,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED, MODIFY_ATTRIBUTE,
           FIRE_PROJECTILE, HEALTH_IMPACT), "aral", "SAW", 4,
          state(position=[0., 0.], target_hero="Magnus", target_position=[3., 0.], items=[505, 500]),
          {"kind": "basic_attack"}, 36, viewer="teammate", target=1502,
          buffs=frozenset({61, 66, 445, 450}), attribute_grant=445, attributes=frozenset({15, 18}), projectile_operands=frozenset({101})),
    # Three releases refresh Strafe at the Spin Up cap. Both cancels
    # reference the first instance (9507), not the last refresh (9547).
    Slice("aral_saw_strafe_cancel", ARAL_36D9, (22182, 22406), 1505,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED, FIRE_PROJECTILE, CANCEL_BUFF, HEALTH_IMPACT),
          "aral", "SAW", 6, state(position=[0., 0.], target_hero="Baptiste", target_position=[1.5, 0.],
                                 items=[479, 461, 458], target_hp=5000., spin_up=True),
          {"kind": "attack_then_retreat", "delay_ticks": 18}, 6, viewer="teammate", target=1500,
          buffs=frozenset({61, 66, 445, 450}), projectile_operands=frozenset({101}), bind_instances=frozenset({450}), forbidden=((TIMEOUT_BUFF, 450),)),
    Slice("aral_saw_serpent_mask", ARAL_36D9, (20341, 20480), 1505,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, CANCEL_BUFF, ITEM_GRANT,
           APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED, MODIFY_BUFF_STACK), "aral", "SAW", 6,
          state(gold=2000, items=[505, 500]), {"kind": "buy_item", "item_id": 479}, 25,
          viewer="teammate", bind_instances=frozenset({305}), buffs=frozenset({327, 325, 329, 328, 306, 305}), resources=frozenset({(GOLD, -1)})),
    # The preceding Pulse has already reached SAW (#22131). Follow
    # the first Resonance proc through the next launch.
    Slice("aral_vox_resonant_attack", ARAL_36D9, (22220, 22491), 1503,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, HEALTH_IMPACT), "aral", "Vox", 6,
          state(position=[0., 0.], target_hero="SAW", target_position=[4., 0.], talent_slot=2,
                pulse_before_zoom=True, items=[490, 499, 459]),
          {"kind": "basic_attack"}, 40, viewer="enemy", target=1505,
          target_opcodes=BUFF_GRANTS, buffs=frozenset({545, 546}), projectile_operands=frozenset({115})),
    Slice("aral_skaarf_goop_slow", ARAL_2BEC, (9537, 9774), 1501,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, ENTITY_SPAWN),
          "aral", "Hero010", 5, state(position=[0., 0.], target_hero="Caine", target_position=[7., 0.],
                                     items=[472, 462], talent_slot=2, child_template=375, energy_pulse_before_cast=True),
          {"kind": "cast_point_ability", "slot": 1, "rank": 2, "x": 7., "z": 0.}, 34, viewer="enemy",
          target=1503, target_opcodes=BUFF_GRANTS, buffs=frozenset({61, 491, 488}), point_cast_anchor=True,
          resources=frozenset({(ENERGY, 1), (ENERGY, -1)}), exact_resources=(ENERGY,)),
    # Spitfire and the ignited pool each interrupt the first grant of
    # Caine's respawn speed (instance 8437), in the same server update.
    Slice("aral_skaarf_spawn_interrupt", ARAL_2BEC, (31960, 32219), 1501,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, FIRE_DIRECTED_PROJECTILE, HEALTH_IMPACT, ENTITY_SPAWN, CANCEL_BUFF),
          "aral", "Hero010", 8, state(position=[0., 0.], target_hero="Caine", target_position=[7., 0.],
                                     target_respawned=True, talent_slot=2, child_template=375),
          {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 8., "z": 0.}, 28, viewer="enemy",
          target=1503, exclude_target_reveals=True, target_opcodes=(*BUFF_GRANTS, CANCEL_BUFF), buffs=frozenset({61, 493, 491, 492, 39, 253}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), projectile_operands=frozenset({107}),
          bind_instances=frozenset({253}), forbidden=((TIMEOUT_BUFF, 253),)),
    Slice("aral_skye_piercing_barrage", ARAL_2F70, (7243, 7570), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED, HEALTH_IMPACT),
          "aral", "Skye", 4, state(position=[0., 0.], target_hero="Gwen", target_position=[4., 0.],
                                  target2_hero="Blackfeather", target2_position=[5., 0.], talent_slot=2),
          {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 8., "z": 0.}, 26, viewer="teammate",
          target=1503, second_target=1501, exclude_target_reveals=True, target_opcodes=BUFF_GRANTS, buffs=frozenset({61, 607, 623, 608}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), forbidden=((CANCEL_BUFF, 607),)),
    Slice("aral_skye_lock_retreat", ARAL_2F70, (13338, 13505), 1502,
          (PLAY_TARGET_ABILITY, FIRE_PROJECTILE, HEALTH_IMPACT, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED, CANCEL_BUFF),
          "aral", "Skye", 5, state(position=[0., 0.], target_hero="Blackfeather", target_position=[5., 0.]),
          {"kind": "attack_then_retreat", "delay_ticks": 10}, 29, viewer="teammate", target=1501,
          exclude_target_reveals=True, target_opcodes=(*BUFF_GRANTS, CANCEL_BUFF), buffs=frozenset({61, 601, 602, 603, 604, 605, 606}),
          projectile_operands=frozenset({108}), bind_instances=frozenset({601, 602, 603, 604, 605, 606}), forbidden=((TIMEOUT_BUFF, 605), (TIMEOUT_BUFF, 601))),
    Slice("aral_skye_suri_salvo", ARAL_2F70, (8540, 8777), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, CANCEL_BUFF,
           APPLY_BUFF_EXTENDED, FIRE_POINT_PROJECTILE, AUTO_MOVE_TO, MODIFY_COOLDOWN),
          "aral", "Skye", 4, state(position=[0., 0.], target_hero="Ylva", target_position=[5., 0.],
                                  items=[475], barrage_lead_ticks=94, attack_lead_ticks=18, talent_slot=2, walk_before_cast=True),
          {"kind": "cast_point_ability", "slot": 1, "x": 6.5, "z": 0.}, 22, viewer="teammate", target=1504,
          target_opcodes=BUFF_GRANTS, buffs=frozenset({61, 602, 604, 609, 610}), point_cast_anchor=True, bind_instances=frozenset({604, 609}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), projectile_operands=frozenset({111})),
    Slice("aral_skye_cluster_stun", ARAL_2F70, (18802, 19089), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, ENTITY_SPAWN, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED,
           FIRE_POINT_PROJECTILE, AUTO_MOVE_TO, HEALTH_IMPACT),
          "aral", "Skye", 6, state(position=[0., 0.], target_hero="Blackfeather", target_position=[4., 0.],
                                  target2_hero="Ylva", target2_position=[4.5, 0.], attack_lead_ticks=16,
                                  talent_slot=2, child_template=384, walk_before_cast=True),
          {"kind": "skye_volley_then_strike", "delay_ticks": 23}, 12, viewer="teammate",
          target=1501, second_target=1504, exclude_target_reveals=True, target_opcodes=BUFF_GRANTS, buffs=frozenset({61, 612, 616, 617, 613,
                                                                                     22, 618, 602, 610, 609}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), projectile_operands=frozenset({111})),
    Slice("aral_skye_locked_barrage", ARAL_2F70, (39560, 39979), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED, HEALTH_IMPACT, CANCEL_BUFF),
          "aral", "Skye", 8, state(position=[0., 0.], target_hero="Ylva", target_position=[2., 0.],
                                  attack_lead_ticks=14, talent_slot=2, target_hp=5000., walk_during_cast=[1, 3, 9, 15, 19]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 6., "z": 0.}, 22, viewer="teammate",
          target=1504, exclude_target_reveals=True, target_opcodes=BUFF_GRANTS, buffs=frozenset({61, 607, 602, 605, 606, 623, 608}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), bind_instances=frozenset({602, 605, 606}), forbidden=((TIMEOUT_BUFF, 605),)),
    Slice("aral_gwen_skedaddle", ARAL_2F70, (6529, 6756), 1503,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, MODIFY_COOLDOWN),
          "aral", "Gwen", 4, state(position=[0., 0.], talent_slot=0, target_hero="Idris", target_position=[4., 0.], attack_lead_ticks=16),
          {"kind": "skedaddle"}, 20, viewer="enemy", buffs=frozenset({806, 813}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,)),
    Slice("aral_gwen_aces_high", ARAL_2F70, (21161, 21338), 1503,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, OVERRIDE_ABILITY,
           FIRE_DIRECTED_PROJECTILE, HEALTH_IMPACT),
          "aral", "Gwen", 6, state(position=[0., 0.], target_hero="Idris", target_position=[7., 0.],
                                  talent_slot=0, items=[512, 462, 472], attack_lead_ticks=35),
          {"kind": "cast_point_ability", "slot": 2, "x": 10., "z": 0.}, 34, viewer="enemy", target=1505,
          target_opcodes=BUFF_GRANTS, buffs=frozenset({61, 809, 22}), point_cast_anchor=True,
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), projectile_operands=frozenset({28})),
    Slice("aral_gwen_boomstick_cycle", ARAL_2F70, (21442, 21693), 1503,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, CANCEL_BUFF, CLEAR_ABILITY_OVERRIDE,
           HEALTH_IMPACT, OVERRIDE_ABILITY), "aral", "Gwen", 6,
          state(position=[0., 0.], target_hero="Idris", target_position=[4., 0.], items=[512, 462, 472], talent_slot=0),
          {"kind": "attack_then_retreat", "delay_ticks": 7}, 40, viewer="enemy", target=1505,
          buffs=frozenset({61, 809, 808}), projectile_operands=frozenset({27}), bind_instances=frozenset({809}), forbidden=((TIMEOUT_BUFF, 809),)),
    Slice("aral_ylva_turret_unlock", ARAL_2F70, (12480, 12680), 1504,
          (HEALTH_IMPACT, ACTOR_DEATH, MODIFY_RESOURCE, DECREMENT_BUFF_STACK),
          "aral", "Ylva", 5, state(subject_seat=4), {"kind": "destroy_outer_turret"}, 22,
          viewer="teammate", target=2007, target_opcodes=(ACTOR_DEATH,), next_target=2006,
          next_target_opcodes=(DECREMENT_BUFF_STACK,), check_decrements=True, ally=1503, second_ally=1501,
          ally_opcodes=(MODIFY_RESOURCE,), resources=frozenset({(GOLD, 1)}), gold_values=frozenset({300})),
    Slice("aral_alpha_overload_dash", ARAL, (5810, 6078), 1501,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, AUTO_MOVE_TO, HEALTH_IMPACT, MODIFY_ATTRIBUTE),
          "aral", "Alpha", 4, state(position=[0., 0.], target_hero="Lance", target_position=[3., 0.], talent_slot=0),
          {"kind": "cast_target_ability", "slot": 1}, 22, viewer="teammate", target=1505,
          buffs=frozenset({61, 693, 689, 690}), attributes=frozenset({15}), resources=frozenset({(HEALTH, -1)})),
    # Ardan's first two purchases precede the flask activation at #6011.
    Slice("rise_solo_ardan_double_buy", RISE, (5921, 6130), 1516,
          (MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "rise5v5_solo", "Ardan", 1, state(gold=600),
          {"kind": "buy_pair", "first": 467, "second": 477}, 9,
          buffs=frozenset({274}), resources=frozenset({(GOLD, -1)})),
    Slice("aral_alpha_weapon_infusion", ARAL, (100016, 100454), 1501,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, ITEM_ACTIVATED, APPLY_BUFF_COMPACT,
           MODIFY_BUFF_STACK, MODIFY_ATTRIBUTE), "aral", "Alpha", 12, state(gold=500),
          {"kind": "buy_and_activate", "item_id": 493}, 24, viewer="teammate",
          buffs=frozenset({283}), bind_instances=frozenset({283}), stack_definition=283,
          resources=frozenset({(GOLD, -1)})),
    Slice("aral_celeste_clockwork_shatterglass", ARAL_8033, (44124, 44415), 1502,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Celeste", 9, state(gold=5200, items=[486, 472, 477]),
          {"kind": "buy_pair", "first": 476, "second": 465}, 10, viewer="enemy",
          buffs=frozenset({338}), resources=frozenset({(GOLD, -1)})),
    Slice("aral_glaive_double_buy", ARAL_B98D, (22412, 22690), 1504,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE),
          "aral", "Glaive", 7, state(gold=1800, items=[505, 500]),
          {"kind": "buy_pair", "first": 461, "second": 508}, 8, viewer="teammate",
          resources=frozenset({(GOLD, -1)})),
    # #7168..7175 includes Rona's rage between Focus and weapon vamp.
    Slice("aral_blackfeather_moving_feint", ARAL_8454, (7094, 7175), 1505,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_TARGET_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           AUTO_MOVE_TO, HEALTH_IMPACT, APPLY_BUFF_EXTENDED, MODIFY_COOLDOWN),
          "aral", "Blackfeather", 4, state(position=[0., 4.], hp=500., items=[505, 500], walk_before_cast=True,
                                         target_hero="Hero016", target_position=[4., 4.], target_items=[513, 477, 475]),
          {"kind": "cast_target_ability", "slot": 0, "rank": 3}, 9, viewer="enemy", target=1501,
          target_opcodes=(*BUFF_GRANTS, MODIFY_RESOURCE), buffs=frozenset({61, 66, 640, 641, 647}),
          bind_instances=frozenset({61, 66, 640, 641, 647}), check_grant_durations=True,
          self_impact_sources=frozenset({0xFFFFFFFF}), exact_impacts=True, check_cast_fields=True,
          resources=frozenset({(STAMINA, -1), (STAMINA, 1)}), exact_resources=(STAMINA,), check_delta_bits=True,
          contact_gains=True, check_grant_stacks=True, check_impact_flags=True),
    # On Point spends focus, applies Heartthrob and grants the barrier before
    # the next basic attack. Do not include the latter's +10 focus return.
    Slice("aral_blackfeather_on_point", ARAL_8454, (7232, 7401), 1505,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          "aral", "Blackfeather", 4, state(position=[0., 0.], target_hero="Hero016",
                                         target_position=[4., 0.], items=[505, 500], walk_before_cast=True),
          {"kind": "cast_point_ability", "slot": 1, "x": 6., "z": 0., "automated": True}, 24,
          viewer="enemy", target=1501, target_opcodes=BUFF_GRANTS, point_cast_anchor=True,
          buffs=frozenset({61, 641, 642}), resources=frozenset({(STAMINA, -1), (BARRIER, 1)}),
          exact_resources=(STAMINA, BARRIER), impact_presentation=ON_POINT_IMPACT),
    Slice("aral_rona_stormcrown_mask", ARAL_8454, (61985, 62157), 1501,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CANCEL_BUFF, CONSUME_ITEM, ITEM_GRANT,
           APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED, MODIFY_BUFF_STACK), "aral", "Hero016", 12,
          state(gold=4000, items=[513, 477, 475]), {"kind": "buy_pair", "first": 519, "second": 479},
          8, viewer="teammate", buffs=frozenset({333, 335, 328, 325, 306, 305, 329}),
          bind_instances=frozenset({305}), resources=frozenset({(GOLD, -1)})),
    Slice("aral_magnus_mystic_missile", ARAL_36D9, (5034, 5244), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_DIRECTED_PROJECTILE, HEALTH_IMPACT), "aral", "Magnus", 4,
          state(position=[0., 0.], target_hero="SAW", target_position=[5., 0.], items=[462, 512, 472]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 8., "z": 0.}, 26,
          viewer="enemy", target=1505, target_opcodes=BUFF_GRANTS, point_cast_anchor=True,
          buffs=frozenset({61, 1015, 1013}), projectile_operands=frozenset({138}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,)),
    # The binding projectile pierces the first two units in the wave.
    Slice("aral_magnus_binding", ARAL_36D9, (7200, 7484), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_DIRECTED_PROJECTILE, HEALTH_IMPACT), "aral", "Magnus", 4,
          state(position=[0., 0.], lane_pair=[[3., 0.],[5., 0.]], items=[462, 512, 472]),
          {"kind": "cast_point_ability", "slot": 1, "rank": 2, "x": 8., "z": 0.}, 26,
          viewer="enemy", target=4600, second_target=4633, target_opcodes=BUFF_GRANTS,
          point_cast_anchor=True, buffs=frozenset({61, 1016, 1013}), projectile_operands=frozenset({140}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,)),
    Slice("aral_magnus_seraphic_flare", ARAL_36D9, (14861, 15048), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, HEALTH_IMPACT, APPLY_BUFF_COMPACT),
          "aral", "Magnus", 6, state(position=[0., 0.], target_hero="Petal",
                                     target_position=[5., 0.], items=[462, 512, 472]),
          {"kind": "cast_point_ability", "slot": 2, "x": 9., "z": 0.}, 28,
          viewer="enemy", target=1501, target_opcodes=BUFF_GRANTS, buffs=frozenset({1013, 1017, 1018}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,)),
    Slice("aral_baptiste_bad_mojo", ARAL_36D9, (8479, 8880), 1500,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_POINT_PROJECTILE, HEALTH_IMPACT), "aral", "Baptiste", 4,
          state(position=[0., 0.], target_hero="SAW", target_position=[6., 0.]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 2, "y_bits": 0x3AF9E420, "x": 6., "z": 0.}, 32,
          viewer="enemy", target=1505, target_opcodes=BUFF_GRANTS, point_cast_anchor=True,
          buffs=frozenset({61, 938, 937}), projectile_operands=frozenset({6}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,)),
    # Both outer shades launch before the four independently marked zombies.
    Slice("aral_baptiste_fearsome_shade", ARAL_36D9, (19614, 19806), 1500,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, FIRE_DIRECTED_PROJECTILE,
           ENTITY_SPAWN, APPLY_BUFF_EXTENDED), "aral", "Baptiste", 6,
          state(position=[0., 0.], child_template=400),
          {"kind": "cast_point_ability", "slot": 2, "x": 9., "z": 0.}, 26,
          viewer="enemy", buffs=frozenset({61, 943, 34}), projectile_operands=frozenset({8}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), bind_instances=frozenset({943})),
    Slice("aral_skaarf_turret_unlock", ARAL_2BEC, (20019, 20260), 1501,
          (HEALTH_IMPACT, ACTOR_DEATH, MODIFY_RESOURCE, DECREMENT_BUFF_STACK),
          "aral", "Hero010", 6, state(), {"kind": "destroy_outer_turret"}, 24,
          viewer="enemy", target=2007, target_opcodes=(ACTOR_DEATH,), next_target=2006,
          next_target_opcodes=(DECREMENT_BUFF_STACK,), check_decrements=True, ally=1502, second_ally=1505,
          ally_opcodes=(MODIFY_RESOURCE,), resources=frozenset({(GOLD, 1)}), gold_values=frozenset({300})),
    Slice("aral_skaarf_dragon_breath", ARAL_2BEC, (48245, 48600), 1501,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT), "aral", "Hero010", 9,
          state(position=[0., 0.], talent_slot=2), {"kind": "cast_point_ability", "slot": 2, "x": 8., "z": 0.},
          66, viewer="enemy", buffs=frozenset({61, 495, 482, 485, 486}), check_grant_durations=True,
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,)),
    Slice("aral_blackfeather_rose_offensive", ARAL_2F70, (22250, 22420), 1501,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED, AUTO_MOVE_TO),
          "aral", "Blackfeather", 6, state(position=[0., 0.]),
          {"kind": "cast_point_ability", "slot": 2, "x": 5., "z": 0., "automated": True}, 25,
          viewer="enemy", buffs=frozenset({646, 18, 52, 648}),
          resources=frozenset({(STAMINA, -1), (FORTIFIED_HEALTH, 1), (FORTIFIED_HEALTH, -1)}),
          exact_resources=(STAMINA, FORTIFIED_HEALTH)),
    Slice("aral_gwen_double_buy", ARAL_2F70, (34280, 34530), 1503,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, ITEM_GRANT, CONSUME_ITEM, APPLY_BUFF_COMPACT),
          "aral", "Gwen", 7, state(gold=2500), {"kind": "buy_pair", "first": 475, "second": 476},
          11, viewer="enemy", buffs=frozenset({338}), resources=frozenset({(GOLD, -1)})),
    # First blood pays Lance 375 gold and both assists 93.75 in seat order.
    Slice("aral_lance_first_blood_split", ARAL, (9700, 9940), 1505,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, RESPAWN_TIMER, MODIFY_ATTRIBUTE, MODIFY_RESOURCE),
          "aral", "Lance", 4, state(position=[0., 0.], target_hero="Idris", target_position=[2., 0.],
                                    target_hp=50., subject_seat=4),
          {"kind": "kill_hero_with_two_assists"}, 24, viewer="enemy", target=1500, buffs=frozenset({61}),
          target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT, RESPAWN_TIMER,
                          MODIFY_ATTRIBUTE, MODIFY_RESOURCE),
          ally=1504, second_ally=1502, ally_opcodes=(MODIFY_RESOURCE,), attributes=frozenset({41, 42}),
          resources=frozenset({(GOLD, 1), (KILLS, 1), (DEATHS, 1), (ASSISTS, 1), (ASSIST_STREAK, 1)}),
          exact_resources=(KILLS, DEATHS, ASSISTS, ASSIST_STREAK), gold_values=frozenset({375, 93.75})),
    Slice("rise_solo_tony_second_big_bear", RISE, (17355, 17700), 1517,
          (HEALTH_IMPACT, ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE),
          "rise5v5_solo", "Tony", 1, state(items=[513]), {"kind": "kill_big_bear"}, 24,
          target=9202, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT), buffs=frozenset({61}),
          reveal_after=ACTOR_DEATH, resources=frozenset({(GOLD, 1), (JUNGLE_CS, 1), (TOTAL_CS, 1), (XP, 1)}),
          gold_values=frozenset({90}), exact_resources=(JUNGLE_CS, TOTAL_CS, XP),
          check_impact_words=True),
    Slice("aral_inara_outer_turret", ARAL_B98D, (11322, 11600), 1503,
          (HEALTH_IMPACT, ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, DECREMENT_BUFF_STACK),
          "aral", "Inara", 5, state(subject_seat=2), {"kind": "destroy_outer_turret"}, 24,
          viewer="enemy", target=2007, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT), next_target=2006,
          next_target_opcodes=(DECREMENT_BUFF_STACK,), check_decrements=True, ally=1501, second_ally=1505,
          buffs=frozenset({61}), reveal_after=ACTOR_DEATH, ally_opcodes=(MODIFY_RESOURCE,),
          resources=frozenset({(GOLD, 1)}), gold_values=frozenset({300}),
          check_impact_words=True),
    # Only the first device is consumed. The second activation launches a Flaregun projectile.
    Slice("aral_amael_trap_then_flaregun", ARAL_8033, (4680, 5010), 1504,
          (ITEM_ACTIVATED, ENTITY_SPAWN, APPLY_BUFF_COMPACT, CONSUME_ITEM, FIRE_POINT_PROJECTILE),
          "aral", "Amael", 4, state(position=[0., 0.], items=[518, 495], child_template=388, second_child_template=389),
          {"kind": "deploy_then_flare", "first": 495, "second": 518, "y_bits": 0x3D192E1F, "delay_ticks": 28}, 20,
          viewer="enemy", buffs=frozenset({285, 301, 61}), projectile_operands=frozenset({37})),
    # Rotate the #59706 aim onto +X, preserving range and Rona's lateral offset.
    # The first Dragon's Eye stack follows Gust, loss of Travel and the hit.
    Slice("aral_karas_gust_dragons_eye", ARAL_8454, (59704, 59890), 1504,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_DIRECTED_PROJECTILE, HEALTH_IMPACT, MODIFY_BUFF_STACK, MODIFY_ATTRIBUTE),
          "aral", "Karas", 11, state(position=[0., 0.], items=[523],
                                      target_hero="Hero016", target_position=[8.9062004, -0.1327456]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 4, "x": 7.8275524, "z": 0., "y_bits": 0xB3268480}, 32,
          viewer="enemy", target=1501, target_opcodes=(*BUFF_GRANTS, MODIFY_ATTRIBUTE), point_cast_anchor=True,
          buffs=frozenset({61, 1346, 1352}), projectile_operands=frozenset({226}), attributes=frozenset({5, 18}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), check_grant_durations=True,
          check_impact_words=True, check_cast_fields=True),
    # The basic at #6399 precedes the dash. The dash lands with word 10 at #6485.
    Slice("aral_karas_dash", ARAL_8454, (6360, 6558), 1504,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           APPLY_BUFF_EXTENDED, FIRE_PROJECTILE, AUTO_MOVE_TO, HEALTH_IMPACT),
          "aral", "Karas", 4, state(position=[0., 0.], target_hero="Hero016", target_position=[3., 0.]),
          {"kind": "cast_point_ability", "slot": 1, "rank": 2, "x": 4., "z": 0., "y_bits": 0xB340A000}, 24,
          viewer="enemy", target=1501, point_cast_anchor=True, buffs=frozenset({61, 1346, 52}),
          impact_presentation=CRYSTAL_ABILITY_IMPACT, projectile_operands=frozenset({229}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,),
          check_impact_words=True, check_cast_fields=True),
    # Typhoon makes all ten releases bursts. The eighth extends the channel by half a second.
    Slice("aral_karas_typhoon_extension", ARAL_8454, (44832, 45100), 1504,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_DIRECTED_PROJECTILE), "aral", "Karas", 9, state(position=[0., 0.], talent_slot=2),
          {"kind": "cast_point_ability", "slot": 2, "rank": 2, "x": 9., "z": 0., "y_bits": 0x354528A0}, 54,
          viewer="enemy", point_cast_anchor=True, buffs=frozenset({61, 1351, 1346}), check_grant_durations=True,
          projectile_operands=frozenset({228}), resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,),
          check_cast_fields=True),
    Slice("aral_lorelai_splashdown", ARAL_8454, (10340, 10540), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_POINT_PROJECTILE, ENTITY_SPAWN), "aral", "Lorelai", 4, state(position=[0., 0.], child_template=411),
          {"kind": "cast_point_ability", "slot": 1, "rank": 2, "x": 6., "z": 0., "y_bits": 0xB4776F98}, 32,
          viewer="teammate", point_cast_anchor=True, buffs=frozenset({61, 951}), projectile_operands=frozenset({130}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,),
          check_cast_fields=True),
    Slice("aral_lorelai_fish_food", ARAL_8454, (12270, 12600), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, ENTITY_SPAWN),
          "aral", "Lorelai", 5, state(position=[0., 0.], child_template=410),
          {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 6., "z": 0., "y_bits": 0xB2D5F300}, 40, viewer="teammate",
          point_cast_anchor=True, buffs=frozenset({61, 949, 950}), resources=frozenset({(ENERGY, -1)}),
          exact_resources=(ENERGY,), check_grant_durations=True,
          check_cast_fields=True),
    Slice("aral_lorelai_water_shield", ARAL_8454, (22189, 22400), 1502,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT), "aral", "Lorelai", 6,
          state(position=[0., 0.]), {"kind": "cast_ally_ability", "slot": 2}, 26, viewer="subject",
          ally=1501, ally_opcodes=(APPLY_BUFF_COMPACT, MODIFY_RESOURCE), buffs=frozenset({61, 954}),
          reveal_after=MOVE_TO_CORRECTION, resources=frozenset({(ENERGY, -1), (BARRIER, 1)}),
          exact_resources=(ENERGY, BARRIER), check_grant_durations=True,
          check_cast_fields=True),
    Slice("aral_baptiste_ordained", ARAL_36D9, (9103, 9373), 1500,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED,
           HEALTH_IMPACT, FIRE_PROJECTILE), "aral", "Baptiste", 5,
          state(position=[0., 0.], target_hero="SAW", target_position=[4., 0.]),
          {"kind": "cast_target_ability", "slot": 1, "rank": 2}, 26, viewer="enemy", target=1505,
          target_opcodes=(APPLY_BUFF_EXTENDED,), buffs=frozenset({61, 66, 939}),
          projectile_operands=frozenset({5}), resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,),
          check_impact_words=True, check_cast_fields=True),
    # Collect a soul while empowered. The empowerment expires before the persistent controller resets.
    Slice("aral_baptiste_reap_expiry", ARAL_36D9, (6818, 6970), 1500,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT, TIMEOUT_BUFF, MODIFY_BUFF_STACK),
          "aral", "Baptiste", 4, state(position=[0., 0.], hp=500., talent_slot=1,
                                        target_hero="SAW", target_position=[1., 0.], items=[505, 499, 460, 477]),
          {"kind": "reap_until_expiry"}, 30, viewer="enemy", target=2015, self_impact_sources=frozenset({1500}),
          buffs=frozenset({61, 66, 935, 936}), stack_definition=935, bind_instances=frozenset({936}),
          check_impact_words=True),
    Slice("aral_caine_cam_then_flare", ARAL_2BEC, (4174, 4400), 1503,
          (ITEM_ACTIVATED, ENTITY_SPAWN, APPLY_BUFF_COMPACT, FIRE_POINT_PROJECTILE, CONSUME_ITEM),
          "aral", "Caine", 4, state(position=[0., 0.], items=[481], child_template=392, second_child_template=389),
          {"kind": "deploy_then_flare", "first": 2001, "second": 481, "y_bits": 0xB4E598B8, "delay_ticks": 24}, 20,
          viewer="teammate", buffs=frozenset({287, 301, 61}), projectile_operands=frozenset({37})),
    Slice("aral_skaarf_exposes_twins", ARAL_2BEC, (44665, 44950), 1501,
          (HEALTH_IMPACT, ACTOR_DEATH, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, DECREMENT_BUFF_STACK),
          "aral", "Hero010", 9, state(), {"kind": "destroy_last_lane_turret"}, 26,
          viewer="enemy", target=2005, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT, DECREMENT_BUFF_STACK),
          next_target=2003, second_target=2004, next_target_opcodes=(DECREMENT_BUFF_STACK,), check_decrements=True,
          ally=1502, second_ally=1505, ally_opcodes=(MODIFY_RESOURCE,), buffs=frozenset({61}),
          resources=frozenset({(GOLD, 1)}), gold_values=frozenset({300}),
          check_impact_words=True),
    # Ylva releases a charged shot, then dashes into stunned Skye and drops both mines.
    Slice("aral_ylva_tether_then_fang", ARAL_2F70, (8050, 8374), 1504,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, CANCEL_BUFF, HEALTH_IMPACT,
           MODIFY_RESOURCE, AUTO_MOVE_TO, ENTITY_SPAWN, MODIFY_ATTRIBUTE, MODIFY_COOLDOWN),
          "aral", "Ylva", 4, state(position=[0., 0.], target_hero="Skye", target_position=[4., 0.],
                                   items=[461, 458, 518, 469], talent_slot=2, child_template=438),
          {"kind": "ylva_tether_then_fang", "delay_ticks": 16}, 20,
          viewer="teammate", target=1502, target_opcodes=(APPLY_BUFF_COMPACT,),
          buffs=frozenset({61, 66, 22, 1047, 1049, 1050, 1051, 1052}), attributes=frozenset({15}),
          projectile_operands=frozenset({192}), resources=frozenset({(ENERGY, -1)}),
          exact_resources=(ENERGY,), exclude_target_reveals=True, check_grant_durations=True,
          check_impact_words=True, check_cast_fields=True),
    # Two consecutive punches on the same camp. Stage two is both equipped and consumed.
    Slice("rise_solo_tony_jawbreaker_handoff", RISE, (20102, 20430), 1517,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT, CANCEL_BUFF,
           CLEAR_ABILITY_OVERRIDE, MODIFY_ATTRIBUTE, OVERRIDE_ABILITY, MODIFY_BUFF_DURATION),
          "rise5v5_solo", "Tony", 1, state(position=[0., 0.], target_hero="Ringo", target_position=[1.5, 0.]),
          {"kind": "tony_jawbreaker_punch"}, 32, target=9205, buffs=frozenset({61, 860, 861, 862}),
          check_grant_durations=True, check_cast_fields=True, check_impact_words=True),
    # The first normal attack after Core Charge refreshes both Overload handles.
    Slice("rise_solo_alpha_overload_refresh", RISE, (9900, 10650), 1520,
          (PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, AUTO_MOVE_TO, HEALTH_IMPACT,
           MODIFY_COOLDOWN, MODIFY_BUFF_DURATION), "rise5v5_solo", "Alpha", 1,
          state(position=[0., 0.], lane_pair=[[3., 0.], [12., 0.]], attack_after_ticks=34),
          {"kind": "cast_target_ability", "slot": 1}, 48, target=8412, self_impact_sources=frozenset({1520}),
          buffs=frozenset({61, 689, 690, 693}), resources=frozenset({(HEALTH, -1)}),
          bind_instances=frozenset({689, 690}), check_impact_words=True, check_cast_fields=True),
    # One ally and one enemy inside Imperial Sigil. Each healing pulse precedes its damage pulse.
    Slice("aral_lyra_contested_sigil", ARAL, (6307, 6566), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, ENTITY_SPAWN, APPLY_BUFF_COMPACT,
           APPLY_BUFF_EXTENDED, HEALTH_IMPACT), "aral", "Lyra", 4,
          state(position=[0., 0.], target_hero="Alpha", target_position=[4., 0.], child_template=271),
          {"kind": "cast_lyra_sigil_on_allies", "x": 4., "z": 0.}, 40, viewer="enemy",
          ally=1505, ally_opcodes=(HEALTH_IMPACT, APPLY_BUFF_COMPACT), target=1501,
          target_opcodes=BUFF_GRANTS, buffs=frozenset({712, 714, 715, 716}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), check_impact_words=True),
    Slice("aral_skaarf_single_assist", ARAL_2BEC, (21923, 22170), 1501,
          (ACTOR_DEATH, APPLY_BUFF_COMPACT, RESPAWN_TIMER, MODIFY_ATTRIBUTE, MODIFY_RESOURCE),
          "aral", "Hero010", 6, state(position=[0., 0.], target_hero="Ardan", target_position=[3., 0.],
                                      first_blood_taken=True, subject_seat=4),
          {"kind": "kill_hero_with_one_assist"}, 24, viewer="enemy", target=1504,
          target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT, RESPAWN_TIMER, MODIFY_ATTRIBUTE, MODIFY_RESOURCE),
          ally=1505, ally_opcodes=(MODIFY_RESOURCE,), buffs=frozenset({61}),
          attributes=frozenset({41, 42}), gold_values=frozenset({250, 125}),
          resources=frozenset({(GOLD, 1), (KILLS, 1), (DEATHS, 1), (ASSISTS, 1), (ASSIST_STREAK, 1)}),
          exact_resources=(KILLS, DEATHS, ASSISTS, ASSIST_STREAK)),
    # Rank two Shattered Fang releases one mine on an unstunned victim.
    Slice("aral_ylva_single_mine", ARAL_2BEC, (9843, 10100), 1505,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, AUTO_MOVE_TO, ENTITY_SPAWN,
           HEALTH_IMPACT, MODIFY_ATTRIBUTE, MODIFY_COOLDOWN), "aral", "Ylva", 5,
          state(position=[0., 0.], items=[512, 462, 472], talent_slot=2, child_template=438,
                target_hero="Caine", target_position=[4., 0.]),
          {"kind": "cast_target_ability", "slot": 1, "rank": 2}, 24, viewer="enemy", target=1503,
          buffs=frozenset({61, 66, 1050, 1051, 1052}), attributes=frozenset({15}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), check_impact_words=True,
          check_grant_durations=True, check_cast_fields=True),
    # Ardan is inside both radii. Karas only enters the delayed rupture.
    Slice("aral_rona_double_fortification", ARAL_8454, (6248, 6470), 1501,
          (PLAY_POINT_ABILITY, AUTO_MOVE_TO, HEALTH_IMPACT, ENTITY_SPAWN, APPLY_BUFF_COMPACT, MODIFY_RESOURCE),
          "aral", "Hero016", 4, state(position=[0., 0.], target_hero="Karas", target_position=[8.5, 0.],
                                      target2_hero="Ardan", target2_position=[6., 0.], target2_hp=500., talent_slot=2, child_template=381),
          {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 6., "z": 0., "y_bits": 0x3532C0A2},
          34, viewer="teammate", target=1504, second_target=1500, buffs=frozenset({61, 574, 575, 576}),
          resources=frozenset({(STAMINA, 1), (FORTIFIED_HEALTH, 1)}), impact_resource=STAMINA,
          exact_resources=(STAMINA, FORTIFIED_HEALTH), check_impact_words=True, check_cast_fields=True),
    Slice("aral_ardan_blood_for_blood", ARAL_8454, (6858, 7035), 1500,
          (PLAY_TARGET_ABILITY, AUTO_MOVE_TO, HEALTH_IMPACT, MODIFY_COOLDOWN), "aral", "Ardan", 4,
          state(position=[0., 0.], target_hero="Hero016", target_position=[3., 0.], items=[504, 501, 469]),
          {"kind": "cast_target_ability", "slot": 1, "rank": 3}, 22, viewer="enemy", target=1501,
          check_cast_fields=True, check_impact_words=True),
    Slice("aral_gwen_buckshot_wave", ARAL_2F70, (9340, 9479), 1503,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          "aral", "Gwen", 4, state(position=[0., 0.], lane_pair=[[3., 0.], [4., 0.]], talent_slot=0,
                                    items=[512, 462, 472]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 5., "z": 0., "y_bits": 0xB58CB668},
          22, viewer="enemy", target=5022, second_target=4983, point_cast_anchor=True,
          buffs=frozenset({61}), resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,),
          check_cast_fields=True, check_impact_words=True),
    Slice("aral_caine_sprint_quick_draw", ARAL_8033, (15934, 16120), 1500,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION,
           FIRE_POINT_PROJECTILE, MODIFY_BUFF_STACK), "aral", "Caine", 5,
          state(position=[0., 0.], items=[477, 505, 499, 473], talent_slot=2),
          {"kind": "sprint_quick_draw", "delay_ticks": 18}, 26, viewer="enemy", point_cast_anchor=True,
          buffs=frozenset({278, 61, 1205}), projectile_operands=frozenset({194}), stack_definition=1204,
          bind_instances=frozenset({1204}), check_grant_durations=True, check_cast_fields=True,
          forbidden=((DETONATE_PROJECTILE, None), (APPLY_BUFF_COMPACT, 1207))),
    Slice("aral_ylva_sorrowblade_bonesaw", ARAL_2F70, (31524, 31720), 1504,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT,
           APPLY_BUFF_COMPACT), "aral", "Ylva", 7,
          state(gold=5500, items=[461, 458, 518, 469]), {"kind": "buy_pair", "first": 464, "second": 482},
          20, viewer="teammate", buffs=frozenset({264, 330, 332}), resources=frozenset({(GOLD, -1)})),
    Slice("aral_ylva_vain_guard", ARAL_2BEC, (47430, 47618), 1505,
          (HEALTH_IMPACT, ACTOR_DEATH, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, DECREMENT_BUFF_STACK),
          "aral", "Ylva", 9, state(subject_seat=4, turret_stacks=2), {"kind": "destroy_vain_turret"}, 22,
          viewer="enemy", target=2004, target_opcodes=(ACTOR_DEATH, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          next_target=2001, next_target_opcodes=(DECREMENT_BUFF_STACK,), check_decrements=True,
          ally=1502, second_ally=1501, ally_opcodes=(MODIFY_RESOURCE,), attributes=frozenset({13, 14}),
          buffs=frozenset({61, 197}), resources=frozenset({(GOLD, 1)}), gold_values=frozenset({100}),
          check_impact_words=True),
    # Pulse reaches the front minion first, then slows both on the next ring.
    Slice("aral_vox_expanding_pulse", ARAL_36D9, (4430, 4620), 1503,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, ENTITY_SPAWN, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED),
          "aral", "Vox", 4, state(position=[0., 0.], lane_pair=[[4., 0.], [5., 0.]],
                                   talent_slot=2, child_template=343, attack_after_ticks=5, alternate_swing=True),
          {"kind": "cast_self_ability", "slot": 1, "rank": 3}, 26, viewer="enemy", target=3891,
          second_target=3949, target_opcodes=BUFF_GRANTS, buffs=frozenset({543, 545, 544, 548}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), check_cast_fields=True),
    Slice("aral_ringo_achilles_followup", ARAL_B98D, (15166, 15345), 1505,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, FIRE_PROJECTILE, HEALTH_IMPACT),
          "aral", "Ringo", 5, state(position=[0., 0.], target_hero="Glaive", target_position=[5., 0.],
                                     attack_after_ticks=2),
          {"kind": "cast_target_ability", "slot": 0, "rank": 2}, 24, viewer="enemy", target=1504,
          target_opcodes=BUFF_GRANTS, exclude_target_reveals=True, buffs=frozenset({61, 66, 380}),
          projectile_operands=frozenset({93, 89}), resources=frozenset({(ENERGY, -1)}),
          exact_resources=(ENERGY,), check_impact_words=True, check_grant_durations=True),
    Slice("aral_celeste_star_wave", ARAL_8033, (5530, 6030), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, ENTITY_SPAWN,
           APPLY_BUFF_EXTENDED, HEALTH_IMPACT), "aral", "Celeste", 4, state(position=[0., 0.], lane_pair=[[4., 0.], [5., 0.]],
                                                      items=[512, 459, 472, 477], child_template=379, formed_star=[4.5, 0.]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 4.5, "z": 0., "y_bits": 0x3BCA73BD},
          24, viewer="teammate", target=4312, second_target=4290, target_opcodes=BUFF_GRANTS,
          cast_corrections_only=True, exclude_target_reveals=True, buffs=frozenset({61, 526, 528, 532}), resources=frozenset({(ENERGY, -1)}),
          exact_resources=(ENERGY,), check_cast_fields=True, check_impact_words=True, check_grant_durations=True),
    Slice("aral_karas_gust_pierces_wave", ARAL_8454, (5468, 5660), 1504,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_DIRECTED_PROJECTILE, HEALTH_IMPACT), "aral", "Karas", 4,
          state(position=[0., 0.], items=[459, 460, 477, 463], lane_pair=[[3., 0.], [5., 0.]]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 6.7, "z": 0., "y_bits": 0x35553424},
          28, viewer="enemy", target=3508, second_target=3559, point_cast_anchor=True,
          buffs=frozenset({61, 1346}), projectile_operands=frozenset({226}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), check_impact_words=True,
          check_cast_fields=True, check_grant_durations=True),
    # Twisted Stroke's weapon and crystal components land before the wave bounty.
    Slice("aral_glaive_twisted_last_hit", ARAL_B98D, (13744, 13950), 1504,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, APPLY_BUFF_COMPACT, HEALTH_IMPACT, ACTOR_DEATH),
          "aral", "Glaive", 5, state(position=[0., 0.], hp=500., items=[505, 500],
                                     lane_pair=[[1.5, 0.], [10., 0.]], target_hp=240.),
          {"kind": "cast_target_ability", "slot": 1, "rank": 2}, 22, viewer="teammate",
          target=4963, target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT), buffs=frozenset({61, 406}),
          resources=frozenset({(ENERGY, -1), (GOLD, 1), (JUNGLE_CS, 1), (TOTAL_CS, 1)}),
          exact_resources=(ENERGY, JUNGLE_CS, TOTAL_CS), gold_values=frozenset({70}),
          check_impact_words=True, check_cast_fields=True),
    # Sprint Boots followed by a Scout Cam. Neither activation consumes an item.
    Slice("aral_caine_sprint_scout", ARAL_2BEC, (34744, 34940), 1503,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, ENTITY_SPAWN), "aral", "Caine", 8,
          state(position=[0., 0.], items=[477], child_template=392),
          {"kind": "sprint_then_scout", "delay_ticks": 14}, 20, viewer="teammate",
          buffs=frozenset({278, 287}), check_grant_durations=True, forbidden=((CONSUME_ITEM, None),)),
    # Heavy Steel is already equipped. Book of Eulogies installs the vamp
    # controllers before Swift Shooter increases attack speed.
    Slice("aral_baptiste_vamp_speed", ARAL_36D9, (3230, 3400), 1500,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "aral", "Baptiste", 4, state(gold=900, items=[505]),
          {"kind": "buy_pair", "first": 499, "second": 460}, 20, viewer="enemy",
          buffs=frozenset({326, 325, 329}), attributes=frozenset({4, 15}),
          resources=frozenset({(GOLD, -1)}), exact_resources=(GOLD,), check_grant_durations=True),
    # The sprint begins between the second and third flask heal.
    Slice("aral_rona_flask_then_sprint", ARAL_8454, (7209, 7500), 1501,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, HEALTH_IMPACT),
          "aral", "Hero016", 4, state(position=[0., 0.], hp=500., items=[513, 477, 475]),
          {"kind": "activate_pair", "first": 2000, "second": 477, "delay_ticks": 16}, 22,
          viewer="enemy", buffs=frozenset({259, 278}), resources=frozenset({(BARRIER, 1)}),
          exact_resources=(BARRIER,), self_impact_sources=frozenset({1501}),
          check_grant_durations=True, check_impact_words=True),
    # Stormforged Spear passes through a minion wave without a hit or detonation.
    Slice("aral_varya_spear_through_wave", ARAL_2BEC, (6648, 6945), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_POINT_PROJECTILE, APPLY_BUFF_EXTENDED), "aral", "Varya", 4,
          state(position=[0., 0.], items=[512, 475, 460], lane_pair=[[3., 0.], [5., 0.]]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 12., "z": 0., "y_bits": 0x3D192E1F},
          39, viewer="subject", point_cast_anchor=True, buffs=frozenset({61, 965, 55}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), projectile_operands=frozenset({132}),
          check_grant_durations=True, check_cast_fields=True,
          forbidden=((DETONATE_PROJECTILE, None), (APPLY_BUFF_COMPACT, 966))),
    Slice("aral_amael_vamp_upgrade", ARAL_B98D, (19060, 19300), 1500,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, CANCEL_BUFF, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Amael", 6, state(gold=2000, items=[458, 499]),
          {"kind": "buy_pair", "first": 505, "second": 500}, 20, viewer="teammate",
          buffs=frozenset({326, 325, 327, 329}), bind_instances=frozenset({325, 329}),
          resources=frozenset({(GOLD, -1)})),
    # The XP payment, new cap and first use of the earned point share a window.
    Slice("rise_solo_skye_level_suri", RISE, (25480, 25555), 1519,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY), "rise5v5_solo", "Skye", 1,
          state(xp=67.5), {"kind": "grant_xp", "amount": 0.6, "learn": 1}, 1,
          check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,)),
    Slice("rise_solo_tony_level_taunt", RISE, (42391, 42475), 1517,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY), "rise5v5_solo", "Tony", 2,
          state(xp=83.5), {"kind": "grant_xp", "amount": 0.6, "learn": 1}, 1,
          check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,)),
    Slice("aral_glaive_level_bloodsong", ARAL_B98D, (14340, 14432), 1504,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY, APPLY_BUFF_COMPACT),
          "aral", "Glaive", 5, state(xp=129.), {"kind": "grant_xp", "amount": 1.8, "learn": 2}, 1,
          viewer="enemy", check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,),
          buffs=frozenset({410}), check_grant_durations=True, bind_instances=frozenset({410})),
    Slice("aral_skaarf_level_dragon_breath", ARAL_2BEC, (16694, 16702), 1501,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY), "aral", "Hero010", 5,
          state(xp=129.), {"kind": "grant_xp", "amount": 1.8, "learn": 2}, 1,
          viewer="enemy", check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,)),
    Slice("aral_reim_level_valkyrie", ARAL_8033, (15535, 15605), 1505,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY), "aral", "Reim", 5,
          state(xp=129.), {"kind": "grant_xp", "amount": 1.8, "learn": 2}, 1,
          viewer="teammate", check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,)),
    # #17976 carries the single-precision XP pulse one ULP below 0.18.
    Slice("aral_varya_level_hammer_passive", ARAL_2BEC, (17976, 18123), 1502,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY, APPLY_BUFF_COMPACT),
          "aral", "Varya", 5, state(xp=129.9), {"kind": "grant_xp", "amount": 0.17999999225139618, "learn": 2}, 1,
          check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,),
          attributes=frozenset({39, 15}), buffs=frozenset({960}), bind_instances=frozenset({960}),
          check_grant_durations=True),
    Slice("aral_kinetic_fog_return", ARAL_8033, (27501, 27737), 1504,
          (MODIFY_VISIBILITY,), "aral", "Amael", 6, state(target_hero="Kinetic"),
          {"kind": "reenter_sight"}, 1, target=1501, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_yates_fog_return", ARAL_2BEC, (15725, 15818), 1502,
          (MODIFY_VISIBILITY,), "aral", "Varya", 5, state(target_hero="Yates"),
          {"kind": "reenter_sight"}, 1, target=1504, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_shin_fog_return", ARAL_2F70, (40660, 41809), 1502,
          (MODIFY_VISIBILITY,), "aral", "Skye", 8, state(target_hero="Shin"),
          {"kind": "reenter_sight"}, 1, target=1500, target_opcodes=(MODIFY_VISIBILITY,)),
    # Bind the two sight markers separately from the slow. Travel loses its speed between them.
    Slice("aral_karas_gust_travel", ARAL_8454, (5468, 5556), 1504,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_DIRECTED_PROJECTILE, MODIFY_ATTRIBUTE, HEALTH_IMPACT), "aral", "Karas", 4,
          state(position=[0., 0.], walk_before_cast=True, items=[459, 460, 477, 463],
                target_hero="Hero016", target_position=[4., 0.]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 6.7, "z": 0., "y_bits": 0x35553424},
          28, viewer="enemy", target=1501, target_opcodes=(*BUFF_GRANTS, MODIFY_ATTRIBUTE),
          point_cast_anchor=True, buffs=frozenset({61, 1346, 1352, 62}), projectile_operands=frozenset({226}),
          check_delta_bits=True, resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,),
          exact_impacts=True, check_cast_fields=True, check_grant_durations=True, bind_instances=frozenset({61, 1346, 1352, 62}),
          forbidden=((DETONATE_PROJECTILE, None), (APPLY_BUFF_COMPACT, 35))),
    Slice("aral_karas_running_typhoon", ARAL_8454, (18211, 18380), 1504,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_DIRECTED_PROJECTILE), "aral", "Karas", 6,
          state(position=[0., 0.], talent_slot=2, walk_before_cast=True),
          {"kind": "cast_point_ability", "slot": 2, "rank": 1, "x": 9., "z": 0., "y_bits": 0x35640FF4},
          54, viewer="enemy", point_cast_anchor=True, buffs=frozenset({61, 1351, 1346}),
          bind_instances=frozenset({61, 1351, 1346}), check_grant_durations=True,
          projectile_operands=frozenset({228}), check_delta_bits=True, resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,),
          check_cast_fields=True),
    Slice("aral_reim_flask_pulses", ARAL_8033, (12539, 12659), 1505,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, HEALTH_IMPACT), "aral", "Reim", 5,
          state(position=[0., 0.], items=[490, 459, 459], hp=500., energy=100.),
          {"kind": "activate_item", "item_id": 2000}, 23, viewer="teammate", check_item_instances=True,
          buffs=frozenset({259}), check_delta_bits=True, resources=frozenset({(BARRIER, 1)}), exact_resources=(BARRIER,),
          self_impact_sources=frozenset({1505}), check_grant_durations=True, bind_instances=frozenset({259}),
          exact_impacts=True),
    Slice("aral_magnus_flask_recharge", ARAL_36D9, (8231, 8368), 1502,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, HEALTH_IMPACT), "aral", "Magnus", 4,
          state(position=[0., 0.], items=[462, 512, 472], hp=500., energy=100.),
          {"kind": "activate_item", "item_id": 2000}, 16, viewer="enemy", check_item_instances=True,
          buffs=frozenset({259}), check_delta_bits=True, resources=frozenset({(BARRIER, 1), (ENERGY, 1)}), exact_resources=(BARRIER, ENERGY),
          self_impact_sources=frozenset({1502}), check_grant_durations=True, bind_instances=frozenset({259}),
          exact_impacts=True),
    # Five traps stack on handle 2002. The sixth starts stack 2003 and is used first.
    Slice("aral_petal_scout_trap", ARAL_36D9, (2517, 2520), 1504,
          (ITEM_ACTIVATED, ENTITY_SPAWN, APPLY_BUFF_COMPACT, CONSUME_ITEM), "aral", "Petal", 4,
          state(position=[0., 0.], items=[495] * 6, child_template=388),
          {"kind": "activate_item", "item_id": 495, "instance": 2003}, 4, viewer="teammate", check_item_instances=True,
          buffs=frozenset({285}), check_grant_durations=True, bind_instances=frozenset({285})),
    Slice("aral_petal_banner_refresh", ARAL_36D9, (7102, 7153), 1504,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "aral", "Petal", 4, state(gold=1200, items=[495] * 6), {"kind": "buy_pair", "first": 513, "second": 513}, 4,
          viewer="teammate", check_item_instances=True, buffs=frozenset({333}), bind_instances=frozenset({333}),
          check_delta_bits=True, resources=frozenset({(GOLD, -1)}), check_grant_durations=True),
    Slice("aral_krul_banner_boots", ARAL_36D9, (5863, 5887), 1501,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "aral", "Hero009", 4, state(gold=900), {"kind": "buy_pair", "first": 513, "second": 477}, 4,
          viewer="teammate", check_item_instances=True, buffs=frozenset({333, 274}), bind_instances=frozenset({333, 274}),
          check_delta_bits=True, resources=frozenset({(GOLD, -1)}), check_grant_durations=True),
    Slice("aral_idris_alternating_travel", ARAL_2F70, (24281, 24406), 1505,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, CANCEL_BUFF, APPLY_BUFF_COMPACT),
          "aral", "Idris", 6, state(gold=2150, items=[459, 460, 477, 463]),
          {"kind": "buy_pair", "first": 509, "second": 478}, 8, viewer="teammate", check_item_instances=True,
          buffs=frozenset({296, 274, 275, 273}), bind_instances=frozenset({296, 274, 275, 273}),
          check_delta_bits=True, resources=frozenset({(GOLD, -1)}), check_grant_durations=True),
    Slice("aral_blackfeather_crystal_cooldown", ARAL_2F70, (25368, 25594), 1501,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Blackfeather", 6, state(gold=3900, items=[459, 459, 477, 462, 512]),
          {"kind": "buy_pair", "first": 465, "second": 492}, 8, viewer="enemy", check_item_instances=True,
          attributes=frozenset({5, 3, 25}),
          buffs=frozenset({271}), bind_instances=frozenset({271}), check_grant_durations=True,
          check_delta_bits=True, resources=frozenset({(GOLD, -1)})),
    Slice("aral_skaarf_shatterglass_frostburn", ARAL_2BEC, (34397, 34632), 1501,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Hero010", 8, state(gold=4000, items=[512, 472, 462]),
          {"kind": "buy_pair", "first": 465, "second": 486}, 8, viewer="enemy", check_item_instances=True,
          attributes=frozenset({5}),
          buffs=frozenset({321}), bind_instances=frozenset({321}), check_grant_durations=True,
          check_delta_bits=True, resources=frozenset({(GOLD, -1)})),
    Slice("aral_yates_steel_hourglass", ARAL_2BEC, (2223, 2238), 1504,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT),
          "aral", "Yates", 4, state(gold=1100, items=[458, 458, 477]),
          {"kind": "buy_pair", "first": 505, "second": 473}, 4, viewer="teammate", check_item_instances=True,
          check_delta_bits=True, resources=frozenset({(GOLD, -1)})),
    Slice("aral_lyra_defense_prism", ARAL, (4806, 4892), 1502,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE), "aral", "Lyra", 4,
          state(gold=1450), {"kind": "buy_pair", "first": 538, "second": 462}, 4,
          viewer="teammate", check_item_instances=True, check_delta_bits=True, resources=frozenset({(GOLD, -1)})),
    # The first two victims of Spitfire each receive their own four-second burn.
    Slice("aral_skaarf_pierce_burn", ARAL_2BEC, (23702, 23911), 1501,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, FIRE_DIRECTED_PROJECTILE, HEALTH_IMPACT),
          "aral", "Hero010", 6, state(position=[0., 0.], items=[512, 472, 462], talent_slot=2, talent_level=1,
                                      lane_pair=[[3., 0.], [5., 0.]]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 10., "z": 0., "y_bits": 0x3AD8AA74},
          30, viewer="enemy", target=6499, second_target=6576, target_opcodes=BUFF_GRANTS,
          buffs=frozenset({61, 493}), reveal_after=PLAY_POINT_ABILITY, bind_instances=frozenset({61, 493}),
          check_grant_durations=True, check_cast_fields=True, exact_impacts=True,
          check_delta_bits=True, resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), projectile_operands=frozenset({107})),
    # The last lane turret drops both ramp bonuses before the three gold
    # credits, then releases one protection stack from each Vain turret.
    Slice("aral_baptiste_twin_unlock", ARAL_36D9, (15082, 15090), 1500,
          (ACTOR_DEATH, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, DECREMENT_BUFF_STACK),
          "aral", "Baptiste", 6, state(turret_stacks=1), {"kind": "destroy_last_lane_turret"}, 24,
          viewer="enemy", target=2013, second_target=2012, next_target=2011,
          target_opcodes=(ACTOR_DEATH, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT, DECREMENT_BUFF_STACK),
          next_target_opcodes=(DECREMENT_BUFF_STACK,), check_decrements=True,
          ally=1502, second_ally=1503, ally_opcodes=(MODIFY_RESOURCE,),
          resources=frozenset({(GOLD, 1)}), gold_values=frozenset({300}), check_delta_bits=True,
          buffs=frozenset({61}), bind_instances=frozenset({61}), check_grant_durations=True),
    Slice("aral_baptiste_mojo_flask", ARAL_36D9, (9527, 9743), 1500,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           ITEM_ACTIVATED, FIRE_POINT_PROJECTILE, HEALTH_IMPACT, FIRE_PROJECTILE), "aral", "Baptiste", 5,
          state(position=[0., 0.], hp=500., target_hero="SAW", target_position=[4., 0.], talent_slot=1,
                items=[505, 499, 460, 477], flask_during_cast=True),
          {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 4., "z": 0., "y_bits": 0xB49569CC},
          26, viewer="enemy", target=1505, target_opcodes=BUFF_GRANTS, point_cast_anchor=True,
          buffs=frozenset({61, 259, 935, 937, 938}), projectile_operands=frozenset({5, 6}),
          resources=frozenset({(ENERGY, -1), (BARRIER, 1)}), exact_resources=(ENERGY, BARRIER),
          self_impact_sources=frozenset({1500}), check_cast_fields=True, check_impact_words=True),
    Slice("aral_varya_early_arc_wave", ARAL_2BEC, (16330, 16666), 1502,
          (MODIFY_RESOURCE, PLAY_TARGET_ABILITY, PLAY_POINT_ABILITY, APPLY_BUFF_COMPACT, APPLY_BUFF_EXTENDED,
           AUTO_MOVE_TO, CANCEL_BUFF, MODIFY_COOLDOWN, HEALTH_IMPACT), "aral", "Varya", 5,
          state(position=[0., 0.], items=[512, 475, 460], lane_pair=[[3., 0.], [4., 0.]]),
          {"kind": "early_arc_recursion", "delay_ticks": 6, "y_bits": 0x3D192E1F},
          20, viewer="subject", target=5097, second_target=5064, buffs=frozenset({61, 55, 968, 969, 970, 971, 973, 975, 977}),
          resources=frozenset({(ENERGY, -1), (BARRIER, 1)}), exact_resources=(ENERGY, BARRIER),
          bind_instances=frozenset({969, 970, 971, 973, 977}), check_impact_words=True, check_cast_fields=True),
    Slice("rise_solo_inara_level_dance", RISE, (24516, 24555), 1515,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY), "rise5v5_solo", "Inara", 1,
          state(xp=67.5), {"kind": "grant_xp", "amount": 0.6, "learn": 0}, 1,
          check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,)),
    Slice("rise_solo_alpha_level_reboot", RISE, (30846, 30850), 1520,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE), "rise5v5_solo", "Alpha", 1,
          state(xp=67.5), {"kind": "grant_xp", "amount": 0.6}, 1,
          check_delta_bits=True, exact_resources=(XP, ALTERNATE_HP)),
    aral_unlock("aral_idris_level_shimmer", ARAL, (18553, 18639), 1500, "Idris", 2, "subject"),
    aral_unlock("aral_caine_level_lock_and_load", ARAL_8033, (17896, 18028), 1500, "Caine", 2, "enemy"),
    aral_unlock("aral_inara_level_spirit_walk", ARAL_B98D, (15786, 15876), 1503, "Inara", 2, "enemy"),
    aral_unlock("aral_rona_level_red_mist", ARAL_8454, (15426, 15601), 1501, "Hero016", 2, "enemy"),
    aral_unlock("aral_magnus_level_seraphic_flare", ARAL_36D9, (14592, 14688), 1502, "Magnus", 2, "enemy"),
    aral_unlock("aral_ylva_level_binding_mine", ARAL_2BEC, (15956, 16116), 1505, "Ylva", 2, "enemy"),
    aral_unlock("aral_skye_level_death_from_above", ARAL_2F70, (17181, 17372), 1502, "Skye", 2, "subject"),
    aral_unlock("aral_saw_level_suppressing_fire", ARAL_36D9, (8941, 9064), 1505, "SAW", 0, "teammate", level=4),
    structure_bounty("aral_varya_twin_unlock", ARAL, (73225, 73235), 1504, "Varya", 10,
                     2, (1502, 1505), 2005, 2003, 2, twin=2004),
    structure_bounty("aral_lyra_crystal_guard", ARAL, (94873, 94882), 1502, "Lyra", 12,
                     0, (1504, 1505), 2004, 2001, 2),
    structure_bounty("aral_celeste_last_guard", ARAL_8033, (41720, 41728), 1502, "Celeste", 9,
                     2, (1500, 1504), 2011, 2009, 1, last_guard=True),
    structure_bounty("aral_rona_middle_turret", ARAL_8454, (78645, 78653), 1501, "Hero016", 12,
                     0, (1502, 1503), 2006, 2005, 2),
    structure_bounty("aral_baptiste_middle_turret", ARAL_36D9, (12841, 12849), 1500, "Baptiste", 5,
                     0, (1502, 1503), 2014, 2013, 2),
    structure_bounty("aral_vox_last_guard", ARAL_36D9, (18686, 18693), 1503, "Vox", 6,
                     4, (1502, 1500), 2012, 2009, 2, last_guard=True),
    structure_bounty("aral_gwen_crystal_guard", ARAL_2F70, (40031, 40038), 1503, "Gwen", 7,
                     2, (1501, 1504), 2004, 2001, 1),
    assisted_kill("aral_rona_first_blood", ARAL_8454, (9517, 9536), 1501, "Hero016", 5,
                  1505, "Blackfeather", 1503, first_blood=True),
    assisted_kill("aral_baptiste_split_bounty", ARAL_36D9, (10712, 10725), 1500, "Baptiste", 5,
                  1501, "Hero009", 1502, 1503),
    assisted_kill("aral_gwen_shared_bounty", ARAL_2F70, (21574, 21584), 1503, "Gwen", 6,
                  1505, "Idris", 1504),
    Slice("aral_krul_fog_return", ARAL_36D9, (15868, 18828), 1504,
          (MODIFY_VISIBILITY,), "aral", "Petal", 5, state(target_hero="Hero009"),
          {"kind": "reenter_sight"}, 1, target=1501, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_ardan_fog_return", ARAL_8454, (16452, 16830), 1502,
          (MODIFY_VISIBILITY,), "aral", "Lorelai", 5, state(target_hero="Ardan"),
          {"kind": "reenter_sight"}, 1, target=1500, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_karas_running_gust_wave", ARAL_8454, (21098, 21246), 1504,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_DIRECTED_PROJECTILE, HEALTH_IMPACT), "aral", "Karas", 6,
          state(position=[-4.25, 4.33], items=[459, 460, 477, 463, 509, 467], talent_slot=2,
                lane_pair=[[2.5, 4.5], [3.5, 3.5]], walk_before_cast=True),
          {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 7.49, "z": 0.08, "y_bits": 0x3B9132CD},
          36, viewer="enemy", target=5547, second_target=5538, point_cast_anchor=True,
          buffs=frozenset({61, 1346}), bind_instances=frozenset({61, 1346}), projectile_operands=frozenset({226}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), check_delta_bits=True,
          exact_impacts=True, check_cast_fields=True, check_grant_durations=True),
    # Speed Loader is equipped at level one (#3710). Both damage components precede both slows.
    Slice("aral_gwen_talent_double_pellets", ARAL_2F70, (10808, 10855), 1503,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          "aral", "Gwen", 5, state(position=[0., 0.], lane_pair=[[3., 0.], [4., 0.]], talent_slot=0, talent_level=1,
                                    items=[512, 462, 472]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 5., "z": 0., "y_bits": 0x34A625A0},
          22, viewer="enemy", target=5076, second_target=5044, point_cast_anchor=True,
          target_opcodes=BUFF_GRANTS, buffs=frozenset({61, 810}), bind_instances=frozenset({61, 810}),
          resources=frozenset({(ENERGY, -1)}),
          exact_resources=(ENERGY,), check_cast_fields=True, exact_impacts=True,
          check_delta_bits=True, check_grant_durations=True),
    Slice("aral_karas_reflex_timeout", ARAL_8454, (65574, 65902), 1504,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_RESOURCE, TIMEOUT_BUFF), "aral", "Karas", 12,
          state(position=[0., 0.], items=[459, 460, 477, 463, 509, 467, 485]),
          {"kind": "activate_item", "item_id": 485}, 34, viewer="enemy", check_item_instances=True,
          buffs=frozenset({61, 268, 18}), bind_instances=frozenset({61, 268, 18}), reveal_after=ITEM_ACTIVATED,
          check_grant_durations=True, check_delta_bits=True, resources=frozenset({(BARRIER, 1)}),
          exact_resources=(BARRIER,), forbidden=((CANCEL_BUFF, 268),)),
    Slice("aral_ylva_weapon_infusion", ARAL_2F70, (37376, 37391), 1504,
          (ITEM_ACTIVATED, APPLY_BUFF_COMPACT, MODIFY_BUFF_STACK, MODIFY_ATTRIBUTE, CONSUME_ITEM),
          "aral", "Ylva", 8, state(items=[461, 458, 518, 469, 464, 482, 493]),
          {"kind": "activate_item", "item_id": 493}, 4, viewer="teammate",
          buffs=frozenset({283}), bind_instances=frozenset({283}), stack_definition=283,
          check_delta_bits=True, check_grant_durations=True, check_item_instances=True),
    Slice("aral_lance_war_treads_pair", ARAL, (64003, 64307), 1505,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "aral", "Lance", 10, state(gold=4000, items=[534, 471, 498]),
          {"kind": "buy_pair", "first": 533, "second": 497}, 8, viewer="enemy",
          buffs=frozenset({351, 300, 275, 273}), bind_instances=frozenset({351, 300, 275, 273}),
          resources=frozenset({(GOLD, -1)}), check_delta_bits=True, check_grant_durations=True,
          check_item_instances=True),
    Slice("aral_ardan_fountain_travel", ARAL_8454, (47992, 48268), 1500,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, CANCEL_BUFF, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Ardan", 10, state(gold=1500, items=[458, 458, 504, 501, 469, 464, 482]),
          {"kind": "buy_pair", "first": 487, "second": 478}, 8, viewer="enemy",
          buffs=frozenset({300, 275, 273}), bind_instances=frozenset({300, 275, 273}),
          resources=frozenset({(GOLD, -1)}), check_delta_bits=True, check_grant_durations=True,
          check_item_instances=True),
    Slice("aral_reim_chargers_crystal", ARAL_8033, (2380, 2424), 1505,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "aral", "Reim", 4, state(gold=2000), {"kind": "buy_pair", "first": 490, "second": 459}, 4,
          viewer="teammate", buffs=frozenset({273, 275, 277}), bind_instances=frozenset({273, 275, 277}),
          resources=frozenset({(GOLD, -1)}), check_delta_bits=True, check_grant_durations=True,
          check_item_instances=True),
    Slice("aral_caine_stack_flares", ARAL_2BEC, (1657, 1682), 1503,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT), "aral", "Caine", 4,
          state(gold=50, items=[505, 461]), {"kind": "buy_pair", "first": 481, "second": 481}, 4,
          viewer="teammate", resources=frozenset({(GOLD, -1)}), check_delta_bits=True, check_item_instances=True),
    Slice("aral_saw_steel_vamp", ARAL_36D9, (2120, 2152), 1505,
          (BUY_ITEM, MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT),
          "aral", "SAW", 4, state(gold=2000), {"kind": "buy_pair", "first": 505, "second": 500}, 4,
          viewer="teammate", buffs=frozenset({327, 325, 329}), bind_instances=frozenset({327, 325, 329}),
          resources=frozenset({(GOLD, -1)}), check_delta_bits=True, check_grant_durations=True,
          check_item_instances=True),
    # The victims bank one, one and two lane last hits before first blood
    # (#5971, #4264 and #7434/#7996). Each adds five coins to the pool.
    assisted_kill("aral_caine_first_blood_ylva", ARAL_8033, (7034, 7053), 1500, "Caine", 4,
                  1503, "Ylva", 1504, first_blood=True, last_hits=1),
    assisted_kill("aral_baptiste_first_blood_saw", ARAL_36D9, (9750, 9773), 1500, "Baptiste", 5,
                  1505, "SAW", 1502, 1503, first_blood=True, last_hits=1),
    assisted_kill("aral_ylva_first_blood_skye", ARAL_2F70, (8899, 8920), 1504, "Ylva", 4,
                  1502, "Skye", 1503, first_blood=True, last_hits=2),
    structure_bounty("aral_varya_last_guard", ARAL, (96351, 96360), 1504, "Varya", 12,
                     2, (1502, 1505), 2003, 2001, 2, last_guard=True),
    structure_bounty("aral_varya_crystal_exposed", ARAL_2BEC, (48778, 48786), 1502, "Varya", 8,
                     2, (1501, 1505), 2003, 2001, 2, last_guard=True),
    structure_bounty("aral_baptiste_crystal_guard", ARAL_36D9, (18124, 18132), 1500, "Baptiste", 6,
                     0, (1502, 1503), 2011, 2009, 2),
    Slice("rise_solo_baron_level_mortar", RISE, (33510, 33742), 1523,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY), "rise5v5_solo", "Baron", 1,
          state(xp=67.5), {"kind": "grant_xp", "amount": 0.6, "learn": 0}, 1,
          check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,)),
    aral_unlock("aral_lyra_level_passage", ARAL, (21910, 22115), 1502, "Lyra", 2, "enemy"),
    aral_unlock("aral_ylva_level_tether", ARAL_8033, (11666, 11724), 1503, "Ylva", 0, "teammate", level=4),
    aral_unlock("aral_lance_level_combat_roll", ARAL_B98D, (15331, 15484), 1501, "Lance", 2, "enemy"),
    aral_unlock("aral_ardan_level_gauntlet", ARAL_8454, (17118, 17239), 1500, "Ardan", 2, "enemy"),
    aral_unlock("aral_vox_level_wait_for_it", ARAL_36D9, (13921, 14164), 1503, "Vox", 2, "enemy"),
    aral_unlock("aral_blackfeather_level_rose", ARAL_2F70, (18878, 18887), 1501, "Blackfeather", 2, "enemy"),
    aral_unlock("aral_caine_level_once_more", ARAL_2BEC, (6340, 6456), 1503, "Caine", 1, "teammate", level=4),
    flask_pulses("rise_solo_varya_flask_pulses", RISE, (23984, 24177), 1518, "Varya", 1, "subject", []),
    flask_pulses("aral_glaive_flask_pulses", ARAL_B98D, (18099, 18305), 1504, "Glaive", 6, "enemy", [505, 500]),
    flask_pulses("aral_karas_flask_pulses", ARAL_8454, (6847, 6924), 1504, "Karas", 4, "enemy", [459, 460, 477, 463]),
    flask_pulses("aral_saw_flask_pulses", ARAL_36D9, (7918, 8120), 1505, "SAW", 4, "teammate", [505, 500]),
    flask_pulses("aral_caine_flask_pulses", ARAL_2BEC, (8884, 9057), 1503, "Caine", 5, "teammate", [505, 461]),
    flask_pulses("aral_skye_flask_pulses", ARAL_2F70, (8514, 8640), 1502, "Skye", 4, "teammate", [512, 475]),
    respawn("rise_solo_baron_respawn", RISE, 12855, 1523, "Baron", 1, "subject"),
    respawn("aral_ylva_respawn", ARAL_8033, 9105, 1503, "Ylva", 4, "teammate"),
    respawn("aral_blackfeather_respawn", ARAL_8454, 11591, 1505, "Blackfeather", 5, "enemy"),
    respawn("aral_skye_respawn", ARAL_2F70, 11165, 1502, "Skye", 5, "subject"),
    Slice("aral_blackfeather_fog_return", ARAL_8454, (25697, 25754), 1502,
          (MODIFY_VISIBILITY,), "aral", "Lorelai", 6, state(target_hero="Blackfeather"),
          {"kind": "reenter_sight"}, 1, target=1505, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_inara_fog_return", ARAL_B98D, (15798, 16608), 1502,
          (MODIFY_VISIBILITY,), "aral", "Hero016", 5, state(target_hero="Inara"),
          {"kind": "reenter_sight"}, 1, target=1503, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_lorelai_fish_food_wave", ARAL_8454, (70516, 70731), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, ENTITY_SPAWN, HEALTH_IMPACT),
          "aral", "Lorelai", 10, state(position=[0., 0.], child_template=410, items=[505, 461],
                                      lane_pair=[[5., 0.], [5.5, 0.]]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 4., "z": 0., "y_bits": 0x3B3E8080},
          40, viewer="teammate", target=9573, second_target=10431, point_cast_anchor=True,
          target_opcodes=BUFF_GRANTS, buffs=frozenset({61, 949, 950, 22}), bind_instances=frozenset({61, 949, 950, 22}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), check_delta_bits=True,
          exact_impacts=True, check_cast_fields=True, check_grant_durations=True, check_impact_flags=True),
    Slice("aral_karas_rank_three_wave", ARAL_8454, (48724, 48866), 1504,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT,
           FIRE_DIRECTED_PROJECTILE, HEALTH_IMPACT), "aral", "Karas", 10,
          state(position=[-4.25, 4.33], items=[459, 460, 477, 463, 509, 467], talent_slot=2,
                lane_pair=[[2.5, 4.5], [3.5, 4.5]], walk_before_cast=True),
          {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 7.9, "z": 0.2, "y_bits": 0x3B21F920},
          36, viewer="enemy", target=8261, second_target=8288, point_cast_anchor=True,
          buffs=frozenset({61, 1346}), bind_instances=frozenset({61, 1346}), projectile_operands=frozenset({226}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), check_delta_bits=True,
          exact_impacts=True, check_cast_fields=True, check_grant_durations=True, check_impact_flags=True),
    Slice("aral_gwen_running_talent_wave", ARAL_2F70, (40174, 40245), 1503,
          (MODIFY_RESOURCE, STOP_ACTOR, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, HEALTH_IMPACT),
          "aral", "Gwen", 7, state(position=[0., 0.], lane_pair=[[3., 0.], [4., 0.]], talent_slot=0, talent_level=1,
                                    items=[512, 462, 472, 465, 490, 475, 476, 462], walk_before_cast=True),
          {"kind": "cast_point_ability", "slot": 0, "rank": 4, "x": 5., "z": 0., "y_bits": 0xB5635A3C},
          22, viewer="enemy", target=11332, second_target=11223, point_cast_anchor=True,
          target_opcodes=BUFF_GRANTS, buffs=frozenset({61, 810}), bind_instances=frozenset({61, 810}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), check_delta_bits=True,
          check_cast_fields=True, exact_impacts=True, check_grant_durations=True, check_impact_flags=True),
    # The first three outer towers lose a single 0.625 ramp. The later
    # unamplified kills go straight from death to corpse sight and payment.
    structure_bounty("aral_varya_outer_ramp", ARAL, (17543, 17550), 1504, "Varya", 5,
                     2, (1502, 1505), 2007, 2006, 1),
    structure_bounty("aral_caine_outer_ramp", ARAL_8033, (12741, 12748), 1500, "Caine", 5,
                     0, (1502, 1504), 2015, 2014, 1),
    structure_bounty("aral_rona_outer_ramp", ARAL_8454, (51667, 51675), 1501, "Hero016", 10,
                     0, (1502, 1503), 2007, 2006, 1),
    structure_bounty("aral_lyra_middle_unlock", ARAL, (34342, 34347), 1502, "Lyra", 7,
                     0, (1504, 1505), 2006, 2005, 0),
    structure_bounty("aral_celeste_middle_unlock", ARAL_8033, (22818, 22823), 1502, "Celeste", 6,
                     2, (1500, 1504), 2014, 2013, 0),
    structure_bounty("aral_varya_middle_unlock", ARAL_2BEC, (29538, 29544), 1502, "Varya", 6,
                     2, (1501, 1505), 2006, 2005, 0),
    structure_bounty("aral_blackfeather_middle_unlock", ARAL_2F70, (17608, 17613), 1501, "Blackfeather", 5,
                     0, (1503, 1504), 2006, 2005, 0),
    structure_bounty("aral_ylva_twin_guards", ARAL_2F70, (22711, 22718), 1504, "Ylva", 6,
                     4, (1503, 1501), 2005, 2003, 0, twin=2004),
    structure_bounty("aral_blackfeather_final_guard", ARAL_2F70, (41335, 41341), 1501, "Blackfeather", 9,
                     0, (1503, 1504), 2003, 2001, 0, last_guard=True),
    # Glaive banks six lane kills (#7865..18589), Idris and Amael seven each.
    assisted_kill("aral_lance_ringo_split_glaive", ARAL_B98D, (19373, 19389), 1501, "Lance", 6,
                  1504, "Glaive", 1505, last_hits=6),
    assisted_kill("aral_varya_split_idris", ARAL, (28068, 28083), 1504, "Varya", 6,
                  1500, "Idris", 1505, 1502, last_hits=7, prior_victim="ally"),
    assisted_kill("aral_lance_inara_split_amael", ARAL_B98D, (27778, 27791), 1501, "Lance", 7,
                  1500, "Amael", 1503, last_hits=7, prior_victim="subject"),
    assisted_kill("aral_varya_lyra_split_lorelai", ARAL, (70540, 70550), 1504, "Varya", 10,
                  1503, "Lorelai", 1502),
    moving_gust("aral_karas_flask_wave", (28328, 28446), 7, 2, 0x35369800,
                (6161, 6186), [459, 460, 477, 463, 509, 467], distance=7.2),
    moving_gust("aral_karas_rank_three_backline", (50632, 50843), 10, 3, 0xB3389920,
                (8312, 8325), [459, 460, 477, 463, 509, 467]),
    moving_gust("aral_karas_rank_four_wave", (58382, 58462), 11, 4, 0x3BAC04D7,
                (8970, 8987), [459, 460, 477, 463, 509, 467, 485, 523, 512, 462]),
    Slice("aral_lorelai_fish_food_six_pulses", ARAL_8454, (38052, 38337), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, ENTITY_SPAWN, HEALTH_IMPACT),
          "aral", "Lorelai", 7, state(position=[0., 0.], child_template=410, items=[505, 461],
                                     lane_pair=[[5., 0.], [12., 0.]]),
          {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 4., "z": 0., "y_bits": 0x3BA14FB0},
          40, viewer="teammate", target=6860, point_cast_anchor=True, target_opcodes=BUFF_GRANTS,
          buffs=frozenset({61, 949, 950, 22}), bind_instances=frozenset({61, 949, 950, 22}),
          resources=frozenset({(ENERGY, -1)}), exact_resources=(ENERGY,), check_delta_bits=True,
          exact_impacts=True, check_cast_fields=True, check_grant_durations=True, check_impact_flags=True),
    # Sales echo the held instance on both 044D and 044B. The gold row is
    # the new absolute balance, including the half-price refund.
    Slice("aral_rona_sell_stormcrown", ARAL_8454, (89418, 89425), 1501,
          (SELL_ITEM, MODIFY_ATTRIBUTE, CANCEL_BUFF, CONSUME_ITEM, MODIFY_RESOURCE), "aral", "Hero016", 12,
          state(gold=3695, items=[513, 477, 475, 519]), {"kind": "sell_item", "item_id": 519}, 1,
          viewer="teammate", buffs=frozenset({333, 335}), bind_instances=frozenset({333, 335}),
          resources=frozenset({(GOLD, 1)}), check_delta_bits=True, check_item_instances=True),
    Slice("aral_ringo_sell_salvo", ARAL_8454, (68203, 68206), 1503,
          (SELL_ITEM, MODIFY_ATTRIBUTE, CONSUME_ITEM, MODIFY_RESOURCE), "aral", "Ringo", 12,
          state(gold=1275, items=[490, 459, 459, 465, 465, 463]), {"kind": "sell_item", "item_id": 463}, 1,
          viewer="teammate", resources=frozenset({(GOLD, 1)}), check_delta_bits=True, check_item_instances=True),
    Slice("aral_shin_sell_last_trap", ARAL_2F70, (43258, 43260), 1500,
          (SELL_ITEM, CONSUME_ITEM, MODIFY_RESOURCE), "aral", "Shin", 7,
          state(gold=2210, items=[495]), {"kind": "sell_item", "item_id": 495}, 1, viewer="teammate",
          resources=frozenset({(GOLD, 1)}), check_delta_bits=True, check_item_instances=True),
    flask_pulses("aral_varya_flask_pulses", ARAL, (26628, 26926), 1504, "Varya", 6, "enemy", [512, 459, 472, 477]),
    flask_pulses("aral_celeste_flask_pulses", ARAL_8033, (15482, 15637), 1502, "Celeste", 5, "enemy",
                 [512, 459, 472, 477, 481, 481]),
    flask_pulses("aral_ringo_flask_pulses", ARAL_B98D, (21146, 21319), 1505, "Ringo", 6, "enemy",
                 [472, 500, 458, 460, 517]),
    flask_pulses("aral_vox_flask_pulses", ARAL_36D9, (20649, 20790), 1503, "Vox", 7, "enemy", [490, 499, 459]),
    flask_pulses("aral_skaarf_flask_pulses", ARAL_2BEC, (10614, 10823), 1501, "Hero010", 5, "enemy", [512, 472, 462]),
    respawn("rise_solo_idris_respawn", RISE, 11492, 1522, "Idris", 1, "subject"),
    respawn("rise_solo_alpha_respawn", RISE, 32954, 1520, "Alpha", 2, "subject"),
    respawn("aral_ringo_respawn", ARAL_B98D, 25400, 1505, "Ringo", 7, "enemy"),
    respawn("aral_reim_respawn", ARAL_8033, 42938, 1505, "Reim", 9, "teammate"),
    respawn("aral_saw_respawn", ARAL_36D9, 11678, 1505, "SAW", 5, "teammate"),
    respawn("aral_skaarf_respawn", ARAL_2BEC, 36883, 1501, "Hero010", 8, "enemy"),
    Slice("aral_varya_fog_return", ARAL, (96914, 96998), 1500,
          (MODIFY_VISIBILITY,), "aral", "Idris", 12, state(target_hero="Varya"),
          {"kind": "reenter_sight"}, 1, target=1504, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_saw_fog_return", ARAL_36D9, (15470, 17239), 1504,
          (MODIFY_VISIBILITY,), "aral", "Petal", 5, state(target_hero="SAW"),
          {"kind": "reenter_sight"}, 1, target=1505, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_varya_shatterglass_current", ARAL, (40342, 40615), 1504,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Varya", 7, state(gold=5000, items=[512, 459, 472, 477]),
          {"kind": "buy_pair", "first": 465, "second": 509}, 8, viewer="enemy",
          buffs=frozenset({296}), bind_instances=frozenset({296}), check_grant_durations=True,
          resources=frozenset({(GOLD, -1)}), check_delta_bits=True, check_item_instances=True),
    Slice("aral_karas_reflex_dragons_eye", ARAL_8454, (51887, 52494), 1504,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Karas", 10, state(gold=4000, items=[459, 460, 477, 463, 509, 467]),
          {"kind": "buy_pair", "first": 485, "second": 523}, 8, viewer="enemy",
          buffs=frozenset({336, 337}), bind_instances=frozenset({336, 337}), check_grant_durations=True,
          resources=frozenset({(GOLD, -1)}), check_delta_bits=True, check_item_instances=True),
    Slice("aral_skaarf_travel_shield", ARAL_2BEC, (34758, 35179), 1501,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Hero010", 8, state(gold=2000, items=[512, 472, 462, 465, 486]),
          {"kind": "buy_pair", "first": 478, "second": 470}, 8, viewer="enemy",
          buffs=frozenset({275, 273}), bind_instances=frozenset({275, 273}), check_grant_durations=True,
          resources=frozenset({(GOLD, -1)}), check_delta_bits=True, check_item_instances=True),
    Slice("aral_ylva_stuns_skye", ARAL_2F70, (16467, 16486), 1504,
          (APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY), "aral", "Ylva", 5,
          state(position=[0., 0.], target_hero="Skye", target_position=[4., 0.], target_items=[512, 475, 538],
                items=[461, 458, 518, 469], talent_slot=2),
          {"kind": "cast_ylva_tether_release", "rank": 2}, 20, viewer="teammate", target=1502,
          target_opcodes=(APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY),
          buffs=frozenset({22}), bind_instances=frozenset({22}), check_grant_durations=True, check_cast_fields=True),
    Slice("aral_ylva_stuns_celeste", ARAL_8033, (42186, 42201), 1503,
          (APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY), "aral", "Ylva", 8,
          state(position=[0., 0.], target_hero="Celeste", target_position=[4., 0.],
                target_items=[512, 459, 472, 477, 481, 481], items=[505, 500, 460, 463]),
          {"kind": "cast_ylva_tether_release", "rank": 5}, 20, viewer="teammate", target=1502,
          target_opcodes=(APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY),
          buffs=frozenset({22}), bind_instances=frozenset({22}), check_grant_durations=True, check_cast_fields=True),
    # 8033dd36: successive deaths pay 180, 115, 50 and finally the 25 minimum.
    # The lane counter resets each time, including the last single credit at #30787.
    assisted_kill("aral_amael_second_ylva", ARAL_8033, (14831, 14845), 1504, "Amael", 5,
                  1503, "Ylva", 1500, 1502, prior_deaths=1, last_hits=1),
    assisted_kill("aral_celeste_third_ylva", ARAL_8033, (18943, 18958), 1502, "Celeste", 6,
                  1503, "Ylva", 1504, 1500, prior_deaths=2, last_hits=3),
    assisted_kill("aral_celeste_fourth_ylva", ARAL_8033, (26007, 26018), 1502, "Celeste", 7,
                  1503, "Ylva", 1500, prior_deaths=3, last_hits=5),
    assisted_kill("aral_caine_minimum_ylva", ARAL_8033, (31456, 31471), 1500, "Caine", 7,
                  1503, "Ylva", 1504, 1502, prior_deaths=4, last_hits=1),
    assisted_kill("aral_gwen_blackfeather_split_skye", ARAL_2F70, (19351, 19365), 1503, "Gwen", 6,
                  1502, "Skye", 1501, prior_deaths=1, last_hits=1),
    assisted_kill("aral_baptiste_second_krul", ARAL_36D9, (15918, 15938), 1500, "Baptiste", 6,
                  1501, "Hero009", 1502, 1503, prior_deaths=1),
    assisted_kill("aral_ylva_second_yates", ARAL_2BEC, (50061, 50076), 1505, "Ylva", 9,
                  1504, "Yates", 1502, 1501, prior_deaths=1),
    assisted_kill("aral_ylva_varya_first_blood_caine", ARAL_2BEC, (19230, 19248), 1505, "Ylva", 6,
                  1503, "Caine", 1502, first_blood=True, last_hits=9),
    structure_bounty("aral_ringo_twin_guards", ARAL_8454, (80399, 80411), 1503, "Ringo", 12,
                     4, (1502, 1501), 2005, 2003, 0, twin=2004),
    structure_bounty("aral_ringo_crystal_guard", ARAL_8454, (83061, 83072), 1503, "Ringo", 12,
                     4, (1502, 1501), 2004, 2001, 0),
    structure_bounty("aral_ringo_final_guard", ARAL_8454, (83270, 83281), 1503, "Ringo", 12,
                     4, (1502, 1501), 2003, 2001, 0, last_guard=True),
    stun_sweep("aral_ylva_interrupts_caine", ARAL_8033, (13566, 13581), 1503, "Ylva", 5,
               1500, "Caine", [505, 500, 460, 463], [477, 505, 499, 473],
               {"kind": "cast_ylva_tether_release", "rank": 3}, "teammate"),
    stun_sweep("aral_reim_interrupts_caine", ARAL_8033, (33688, 33703), 1505, "Reim", 7,
               1500, "Caine", [490, 459, 459, 522], [477, 505, 499, 473],
               {"kind": "cast_reim_valkyrie_detonate", "x": 4., "z": 0.}, "teammate"),
    stun_sweep("aral_celeste_interrupts_reim", ARAL_8033, (3978, 3992), 1502, "Celeste", 4,
               1505, "Reim", [512, 459, 472, 477, 481, 481], [490, 459, 459],
               {"kind": "cast_stun_on_attacking_target", "slot": 1, "x": 4., "z": 0.}, "enemy"),
    stun_sweep("aral_gwen_interrupts_idris", ARAL_2F70, (21338, 21359), 1503, "Gwen", 6,
               1505, "Idris", [512, 462, 472], [459, 460, 477, 463, 509],
               {"kind": "cast_point_ability", "slot": 2, "x": 10., "z": 0.}, "enemy", talent_slot=0),
    # Both interrupt sweeps of the same Death from Above, including item references.
    Slice("aral_skye_double_interrupt", ARAL_2F70, (19027, 19060), 1502,
          (APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY), "aral", "Skye", 6,
          state(position=[0., 0.], target_hero="Blackfeather", target_position=[4., 0.],
                target2_hero="Ylva", target2_position=[4.5, 0.], attack_lead_ticks=16,
                target_items=[459, 459, 477, 462, 512], target2_items=[461, 458, 518, 469],
                items=[512, 475, 538], talent_slot=2, child_template=384, walk_before_cast=True),
          {"kind": "skye_volley_then_strike", "delay_ticks": 23}, 12, viewer="teammate",
          target=1501, second_target=1504, target_opcodes=(APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY),
          buffs=frozenset({22}), bind_instances=frozenset({22}), check_grant_durations=True, check_cast_fields=True),
    shop_pair("aral_lyra_battery_hourglass", ARAL, (4929, 4976), 1502, "Lyra", 4,
              "enemy", [538, 462], (472, 473)),
    Slice("aral_lyra_sell_hourglass_quarter", ARAL, (83264, 83268), 1502,
          (SELL_ITEM, MODIFY_ATTRIBUTE, CONSUME_ITEM, MODIFY_RESOURCE), "aral", "Lyra", 11,
          state(gold=1661.25, items=[538, 462, 472, 473, 523, 509, 477, 490, 504, 487, 525]),
          {"kind": "sell_item", "item_id": 473}, 1, viewer="enemy",
          resources=frozenset({(GOLD, 1)}), check_delta_bits=True, check_item_instances=True),
    shop_pair("aral_caine_mask_hourglass", ARAL_8033, (2962, 3047), 1500, "Caine", 4,
              "enemy", [477, 505], (499, 473), (326, 325, 329)),
    shop_pair("aral_ringo_double_upgrade", ARAL_B98D, (24133, 24711), 1505, "Ringo", 7,
              "enemy", [472, 500, 458, 460, 517], (464, 463), upgrade=True),
    shop_pair("aral_vox_halcyon_mask", ARAL_36D9, (3216, 3298), 1503, "Vox", 4,
              "enemy", [], (490, 499), (273, 275, 277, 326, 325, 329)),
    shop_pair("aral_magnus_double_crystal", ARAL_36D9, (3089, 3130), 1502, "Magnus", 4,
              "enemy", [], (462, 512)),
    shop_pair("aral_skye_crystal_armor", ARAL_2F70, (5135, 5293), 1502, "Skye", 4,
              "subject", [], (512, 475)),
    shop_pair("aral_ylva_crystal_pair", ARAL_2BEC, (1422, 1461), 1505, "Ylva", 4,
              "enemy", [], (512, 462)),
    Slice("rise_solo_idris_level_shroud", RISE, (26919, 27191), 1522,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY), "rise5v5_solo", "Idris", 1,
          state(xp=67.5), {"kind": "grant_xp", "amount": 0.6, "learn": 0}, 1,
          check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,)),
    Slice("rise_solo_varya_level_spear", RISE, (25359, 25637), 1518,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY), "rise5v5_solo", "Varya", 1,
          state(xp=67.99), {"kind": "grant_xp", "amount": 0.06000000238418579, "learn": 0}, 1,
          check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,)),
    respawn("aral_alpha_respawn", ARAL, 16626, 1501, "Alpha", 5, "teammate"),
    respawn("aral_lyra_respawn", ARAL, 43432, 1502, "Lyra", 8, "enemy"),
    respawn("aral_rona_respawn", ARAL_B98D, 8274, 1502, "Hero016", 4, "subject"),
    respawn("aral_glaive_respawn", ARAL_B98D, 22119, 1504, "Glaive", 7, "teammate"),
    respawn("aral_karas_respawn", ARAL_8454, 13777, 1504, "Karas", 5, "enemy"),
    respawn("aral_krul_respawn", ARAL_36D9, 12915, 1501, "Hero009", 5, "teammate"),
    respawn("aral_caine_respawn", ARAL_2BEC, 22800, 1503, "Caine", 7, "teammate"),
    respawn("aral_yates_respawn", ARAL_2BEC, 25637, 1504, "Yates", 6, "teammate"),
    respawn("aral_gwen_respawn", ARAL_2F70, 33208, 1503, "Gwen", 7, "enemy"),
    # Karas starts a basic on 1501, then orders a retreat on the arming tick.
    Slice("aral_fish_food_karas", ARAL_8454, (23760, 23938), 1502,
          (MODIFY_RESOURCE, PLAY_POINT_ABILITY, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, ENTITY_SPAWN,
           PLAY_TARGET_ABILITY, MOVE_TO, CANCEL_ABILITY), "aral", "Lorelai", 6,
          state(position=[8.756533, -0.6884417], child_template=410, items=[505, 461], target_hero="Karas",
                target_position=[2.118542, -0.60309416], target_items=[459, 460, 477, 463, 509, 467]),
          {"kind": "fish_food_interrupt", "move_row": 23917}, 17, viewer="teammate", target=1504,
          target_opcodes=(PLAY_TARGET_ABILITY, MOVE_TO, MOVE_TO_CORRECTION, APPLY_BUFF_COMPACT, CANCEL_ABILITY),
          bind_instances=frozenset({61, 66, 949, 22}), resources=frozenset({(ENERGY, -1)}),
          exact_resources=(ENERGY,), check_delta_bits=True, check_cast_fields=True, check_grant_durations=True),
    # Native interrupt groups include every learned, passive and item selector.
    stun_sweep("aral_varya_interrupts_idris", ARAL, (5757, 5779), 1504, "Varya", 4,
               1500, "Idris", [512, 459, 472, 477], [477, 459, 459, 459, 459, 494],
               {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 10., "z": 0.}, "enemy", talent_slot=0, talent_level=20),
    stun_sweep("aral_varya_interrupts_alpha", ARAL, (12468, 12483), 1504, "Varya", 5,
               1501, "Alpha", [512, 459, 472, 477], [505, 500],
               {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 10., "z": 0.}, "enemy", talent_slot=0, talent_level=20),
    Slice("aral_bloodsong_interrupts_ringo_lance", ARAL_B98D, (14759, 14788), 1504,
          (APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY), "aral", "Glaive", 6,
          state(position=[0., 0.], items=[505, 500], talent_slot=1, target_hero="Ringo", target_position=[2., 0.],
                target2_hero="Lance", target2_position=[-2., 0.], target_items=[472, 500, 458, 460, 517],
                target2_items=[505, 500]),
          {"kind": "cast_glaive_bloodsong_with_stack"}, 25, viewer="teammate", target=1505, second_target=1501,
          target_opcodes=(APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY),
          buffs=frozenset({22}), bind_instances=frozenset({22}), check_grant_durations=True, check_cast_fields=True),
    stun_sweep("aral_glaive_interrupts_inara", ARAL_B98D, (15516, 15532), 1504, "Glaive", 6,
               1503, "Inara", [505, 500], [490, 459, 459], {"kind": "cast_glaive_afterburn_punt"}, "teammate"),
    stun_sweep("aral_ylva_first_tether_skye", ARAL_2F70, (8144, 8163), 1504, "Ylva", 4,
               1502, "Skye", [461, 458, 518, 469], [512, 475],
               {"kind": "cast_ylva_tether_release", "rank": 1}, "teammate", talent_slot=2),
    stun_sweep("aral_lorelai_interrupts_ardan", ARAL_8454, (64888, 64904), 1502, "Lorelai", 9,
               1500, "Ardan", [505, 461], [458, 458, 504, 501, 469, 464, 482, 487, 478, 485, 501],
               {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 4., "z": 0.}, "teammate"),
    structure_bounty("aral_ardan_outer_unlock", ARAL_8454, (64394, 64401), 1500, "Ardan", 11,
                     0, (1504, 1505), 2015, 2014, 0),
    assisted_kill("aral_idris_second_lyra", ARAL, (55471, 55483), 1500, "Idris", 9,
                  1502, "Lyra", 1501, prior_deaths=1, last_hits=4),
    assisted_kill("aral_celeste_revenge_ylva", ARAL_8033, (42636, 42649), 1502, "Celeste", 9,
                  1503, "Ylva", 1500, double_kill=True, prior_victim="subject"),
    assisted_kill("aral_rona_second_blackfeather", ARAL_8454, (81184, 81198), 1501, "Hero016", 12,
                  1505, "Blackfeather", 1503, subject_died=True, prior_deaths=1, last_hits=4),
    assisted_kill("aral_ringo_revenge_ardan", ARAL_8454, (98025, 98041), 1503, "Ringo", 12,
                  1500, "Ardan", 1501, double_kill=True, prior_victim="subject", last_hits=6),
    assisted_kill("aral_skaarf_ylva_split_caine", ARAL_2BEC, (27323, 27335), 1501, "Hero010", 7,
                  1503, "Caine", 1505, double_kill=True, prior_victim="ally", last_hits=1),
    assisted_kill("aral_ylva_revenge_caine", ARAL_2BEC, (45336, 45358), 1505, "Ylva", 8,
                  1503, "Caine", 1501, 1502, double_kill=True, prior_victim="subject", last_hits=10),
    shop_pair("aral_lyra_eye_current", ARAL, (43877, 44229), 1502, "Lyra", 8,
              "enemy", [538, 462, 472, 473], (523, 509), (336, 337, 296), upgrade=True, balance=6000),
    shop_pair("aral_alpha_opening_lifesteal", ARAL, (3847, 3872), 1501, "Alpha", 4,
              "teammate", [], (505, 500), (327, 325, 329)),
    shop_pair("aral_celeste_battery_boots", ARAL_8033, (2310, 2353), 1502, "Celeste", 4,
              "enemy", [512, 459], (472, 477), (274,)),
    shop_pair("aral_caine_boots_weapon", ARAL_8033, (2682, 2764), 1500, "Caine", 4,
              "enemy", [], (477, 505), (274,)),
    shop_pair("aral_ringo_travel_void_battery", ARAL_B98D, (25096, 25501), 1505, "Ringo", 7,
              "enemy", [472, 500, 458, 460, 517, 464, 463], (478, 474), (275, 273), upgrade=True),
    shop_pair("aral_ringo_shooter_minions_foot", ARAL_B98D, (2623, 2720), 1505, "Ringo", 4,
              "enemy", [472, 500, 458], (460, 517), (304,)),
    shop_pair("aral_amael_boots_oakheart", ARAL_B98D, (4181, 4263), 1500, "Amael", 4,
              "teammate", [458, 499, 460], (477, 467), (274,)),
    shop_pair("aral_karas_boots_salvo", ARAL_8454, (3831, 3860), 1504, "Karas", 4,
              "enemy", [459, 460], (477, 463), (274,), upgrade=True),
    shop_pair("aral_blackfeather_shooter_salvo", ARAL_8454, (9557, 9861), 1505, "Blackfeather", 4,
              "enemy", [505, 500], (460, 463), upgrade=True),
    shop_pair("aral_ardan_double_component", ARAL_8454, (47500, 47663), 1500, "Ardan", 10,
              "enemy", [458, 458, 504, 501, 469], (464, 482), (264, 330, 332), upgrade=True, balance=6000),
    shop_pair("aral_rona_late_defense", ARAL_8454, (62158, 62198), 1501, "Hero016", 12,
              "teammate", [513, 477, 475, 519, 479], (507, 533), (257, 258, 351, 300)),
    shop_pair("aral_saw_sins_blade", ARAL_36D9, (20626, 20723), 1505, "SAW", 6,
              "teammate", [505, 500, 479], (461, 458)),
    shop_pair("aral_blackfeather_double_upgrade", ARAL_2F70, (4213, 4264), 1501, "Blackfeather", 4,
              "enemy", [459, 459, 477], (462, 512), upgrade=True),
    shop_pair("aral_idris_boots_salvo", ARAL_2F70, (3012, 3028), 1505, "Idris", 4,
              "teammate", [459, 460], (477, 463), (274,), upgrade=True),
    Slice("rise_solo_tony_second_jawbreaker", RISE, (24495, 24693), 1521,
          (MODIFY_RESOURCE, LEVEL_UP, MODIFY_ATTRIBUTE, GRANT_ABILITY), "rise5v5_solo", "Tony", 1,
          state(xp=67.5), {"kind": "grant_xp", "amount": 0.6, "learn": 0}, 1,
          check_delta_bits=True, resources=frozenset({(XP, 1)}), exact_resources=(XP,)),
    respawn_run("aral_idris_return", ARAL, (32118, 32522), 1500, "Idris", 7, "subject"),
    respawn_run("aral_lorelai_return", ARAL, (78991, 79429), 1503, "Lorelai", 9, "teammate"),
    respawn_run("aral_ringo_return", ARAL_8454, (47644, 47880), 1503, "Ringo", 10, "teammate"),
    respawn_run("aral_krul_return", ARAL_36D9, (18473, 18815), 1501, "Hero009", 5, "teammate"),
    respawn_run("aral_caine_return", ARAL_2BEC, (31213, 31698), 1503, "Caine", 8, "teammate"),
    respawn_run("aral_skye_return", ARAL_2F70, (22227, 22518), 1502, "Skye", 6, "subject"),
    flask_pulses("aral_caine_mask_flask", ARAL_8033, (14258, 14367), 1500, "Caine", 5, "enemy",
                 [477, 505, 499, 473]),
    flask_pulses("aral_amael_lifespring_flask", ARAL_B98D, (9708, 9795), 1500, "Amael", 4, "teammate",
                 [458, 499, 460, 477, 467, 504]),
    flask_pulses("aral_ringo_chargers_flask", ARAL_8454, (14397, 14479), 1503, "Ringo", 6, "teammate",
                 [490, 459, 459]),
    flask_pulses("aral_varya_chronograph_flask", ARAL_2BEC, (16758, 16887), 1502, "Varya", 5, "enemy",
                 [512, 475, 460]),
    flask_pulses("aral_blackfeather_prism_flask", ARAL_2F70, (9755, 9908), 1501, "Blackfeather", 4, "enemy",
                 [459, 459, 477, 462, 512]),
    flask_pulses("aral_gwen_battery_flask", ARAL_2F70, (27296, 27373), 1503, "Gwen", 7, "enemy", [512, 462, 472]),
    Slice("aral_lance_opening_reveal", ARAL, (5201, 5347), 1500,
          (MODIFY_VISIBILITY,), "aral", "Idris", 4, state(target_hero="Lance"),
          {"kind": "reenter_sight"}, 1, target=1505, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_celeste_reveal_after_kill", ARAL_8033, (19389, 19496), 1503,
          (MODIFY_VISIBILITY,), "aral", "Ylva", 6, state(target_hero="Celeste"),
          {"kind": "reenter_sight"}, 1, target=1502, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_ylva_opening_reveal", ARAL_2F70, (5777, 5890), 1502,
          (MODIFY_VISIBILITY,), "aral", "Skye", 4, state(target_hero="Ylva"),
          {"kind": "reenter_sight"}, 1, target=1504, target_opcodes=(MODIFY_VISIBILITY,)),
    aral_unlock("aral_rank_lyra_sigil", ARAL, (11857, 12266), 1502, "Lyra", 0, "enemy", level=4),
    aral_unlock("aral_rank_lance_wall", ARAL, (21671, 22132), 1505, "Lance", 1, "enemy"),
    aral_unlock("aral_rank_celeste_solar_storm", ARAL_8033, (16731, 17015), 1502, "Celeste", 2, "enemy"),
    aral_unlock("aral_rank_amael_elbow_drop", ARAL_8033, (17054, 17278), 1504, "Amael", 2, "enemy"),
    aral_unlock("aral_rank_reim_chill_winds", ARAL_8033, (9060, 9172), 1505, "Reim", 1, "teammate", level=4),
    aral_unlock("aral_rank_ardan_vanguard", ARAL_8454, (8624, 8845), 1500, "Ardan", 0, "enemy", level=4),
    aral_unlock("aral_rank_ringo_crystal_hellfire", ARAL_8454, (13505, 13625), 1503, "Ringo", 2, "teammate"),
    aral_unlock("aral_rank_karas_typhoon", ARAL_8454, (17765, 17885), 1504, "Karas", 2, "enemy"),
    aral_unlock("aral_rank_baptiste_shade", ARAL_36D9, (13933, 14129), 1500, "Baptiste", 2, "enemy"),
    aral_unlock("aral_rank_magnus_missile", ARAL_36D9, (8621, 9083), 1502, "Magnus", 0, "enemy", level=4),
    aral_unlock("aral_rank_skaarf_goop", ARAL_2BEC, (7342, 7357), 1501, "Hero010", 1, "enemy", level=4),
    aral_unlock("aral_rank_caine_draw", ARAL_2BEC, (13677, 13916), 1503, "Caine", 0, "teammate"),
    aral_unlock("aral_rank_blackfeather_feint", ARAL_2F70, (10738, 10759), 1501, "Blackfeather", 0, "enemy", level=4),
    aral_unlock("aral_rank_ylva_rearm", ARAL_2F70, (10527, 10693), 1504, "Ylva", 0, "enemy", level=4),
    flask_pulses("aral_lyra_hourglass_pulses", ARAL, (38128, 38468), 1502, "Lyra", 7, "enemy",
                 [538, 462, 472, 473], check_activation=True),
    flask_pulses("aral_lance_treads_pulses", ARAL, (13350, 13621), 1505, "Lance", 5, "enemy",
                 [534], check_activation=True),
    flask_pulses("aral_reim_twin_bit_pulses", ARAL_8033, (35350, 35522), 1505, "Reim", 8, "teammate",
                 [490, 459, 459], check_activation=True),
    flask_pulses("aral_rona_defense_pulses", ARAL_8454, (84888, 85120), 1501, "Hero016", 12, "teammate",
                 [513, 477, 475, 519, 479, 507, 533, 489, 463], check_activation=True),
    flask_pulses("aral_karas_oakheart_pulses", ARAL_8454, (27860, 28049), 1504, "Karas", 7, "enemy",
                 [459, 460, 477, 463, 509, 467], check_activation=True),
    flask_pulses("aral_ylva_battery_pulses", ARAL_2BEC, (26276, 26538), 1505, "Ylva", 7, "enemy",
                 [512, 462, 472], check_activation=True),
    flask_pulses("aral_skye_salvo_pulses", ARAL_2F70, (38571, 38725), 1502, "Skye", 8, "teammate",
                 [512, 475, 538, 463, 477, 465], check_activation=True),
    respawn_run("aral_alpha_departure_ff8a", ARAL, (34211, 34688), 1501, "Alpha", 6, "teammate", seat=2),
    respawn_run("aral_ylva_departure_8033", ARAL_8033, (17332, 17563), 1503, "Ylva", 5, "teammate", seat=3),
    respawn_run("aral_amael_departure_b98d", ARAL_B98D, (12012, 12337), 1500, "Amael", 5, "teammate", seat=0),
    respawn_run("aral_rona_departure_8454", ARAL_8454, (67267, 67461), 1501, "Hero016", 12, "teammate", seat=1),
    respawn_run("aral_idris_departure_2f70", ARAL_2F70, (25403, 25784), 1505, "Idris", 6, "subject", seat=4),
    respawn_run("aral_ringo_departure_8454", ARAL_8454, (62088, 62311), 1503, "Ringo", 11, "teammate", seat=5),
    Slice("aral_karas_leaves_sight", ARAL_8454, (82584, 85335), 1502,
          (MODIFY_VISIBILITY,), "aral", "Lorelai", 11, state(target_hero="Karas"),
          {"kind": "reenter_sight"}, 1, viewer="subject", target=1504, target_opcodes=(MODIFY_VISIBILITY,)),
    lane_bounty("rise_solo_baron_wave_credit", RISE, (38427, 38432), 1523, "Baron", 2, "subject", 11584),
    lane_bounty("rise_solo_inara_wave_credit", RISE, (24393, 24398), 1515, "Inara", 1, "subject", 9613),
    lane_bounty("rise_solo_idris_wave_credit", RISE, (20073, 20078), 1522, "Idris", 1, "subject", 8445),
    lane_bounty("aral_idris_wave_credit", ARAL, (17623, 17628), 1500, "Idris", 5, "teammate", 5341),
    lane_bounty("aral_amael_wave_credit", ARAL_B98D, (23304, 23309), 1500, "Amael", 6, "teammate", 6414),
    lane_bounty("aral_saw_wave_credit", ARAL_36D9, (4260, 4265), 1505, "SAW", 4, "teammate", 3890),
    lane_bounty("aral_caine_wave_credit", ARAL_2BEC, (3693, 3698), 1503, "Caine", 4, "teammate", 3364),
    lane_bounty("aral_skye_wave_credit", ARAL_2F70, (7430, 7435), 1502, "Skye", 4, "teammate", 4444),
    shop_pair("aral_lorelai_blade", ARAL, (3901, 3954), 1503, "Lorelai", 4,
              "subject", [], (505, 461), (121, 254)),
    shop_pair("aral_varya_opening_crystal", ARAL, (3532, 3592), 1504, "Varya", 4,
              "enemy", [], (512, 459), (121, 254)),
    shop_pair("aral_celeste_opening_crystal", ARAL_8033, (2226, 2274), 1502, "Celeste", 4,
              "enemy", [], (512, 459), (121, 254)),
    shop_pair("aral_ardan_twin_blades", ARAL_8454, (1501, 1546), 1500, "Ardan", 4,
              "enemy", [], (458, 458), (121, 254)),
    shop_pair("aral_karas_twin_crystals", ARAL_8454, (53124, 53239), 1504, "Karas", 10,
              "enemy", [459, 460, 477, 463, 509, 467, 485, 523], (512, 462)),
    shop_pair("aral_varya_crystal_defense", ARAL_2BEC, (4080, 4261), 1502, "Varya", 4,
              "enemy", [], (512, 475), (121, 254)),
    shop_pair("aral_ylva_opening_weapon", ARAL_2F70, (3396, 3430), 1504, "Ylva", 4,
              "enemy", [], (461, 458), (121, 254)),
    Slice("rise_solo_inara_opening_banner", RISE, (5925, 5928), 1515,
          (MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE, APPLY_BUFF_COMPACT), "rise5v5_solo", "Inara", 1,
          state(gold=600), {"kind": "buy_item", "item_id": 513}, 1, resources=frozenset({(GOLD, -1)}),
          buffs=frozenset({333}), bind_instances=frozenset({333}), check_grant_durations=True,
          check_delta_bits=True, check_item_instances=True),
    Slice("rise_solo_varya_double_bit", RISE, (5912, 5973), 1518,
          (MODIFY_RESOURCE, ITEM_GRANT, MODIFY_ATTRIBUTE), "rise5v5_solo", "Varya", 1,
          state(gold=600), {"kind": "buy_pair", "first": 459, "second": 459}, 6,
          resources=frozenset({(GOLD, -1)}), check_delta_bits=True, check_item_instances=True),
    Slice("aral_bloodsong_interrupts_inara_lance", ARAL_B98D, (27913, 27945), 1504,
          (APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY), "aral", "Glaive", 7,
          state(position=[-42.5, 6.], items=[505, 500, 461, 508, 491], talent_slot=1, target_hero="Inara",
                target_position=[-42.91170883178711, 4.615787982940674],
                target2_hero="Lance", target2_position=[-42.02900695800781, 7.666513919830322],
                target_items=[490, 459, 459], target2_items=[505, 500, 481, 479, 490, 506, 458, 458, 493]),
          {"kind": "cast_glaive_bloodsong_with_stack"}, 25, viewer="teammate", target=1503, second_target=1501,
          target_opcodes=(APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY),
          buffs=frozenset({22}), bind_instances=frozenset({22}), check_grant_durations=True, check_cast_fields=True,
          check_origins=True),
    stun_sweep("aral_varya_caine_flares", ARAL_2BEC, (8268, 8283), 1502, "Varya", 4,
               1503, "Caine", [512, 475, 460], [505, 461, 481, 481, 481, 481],
               {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 10., "z": 0.}, "enemy",
               origin=(-13.263879776000977, 10.162748336791992),
               talent_slot=0, talent_level=1),
    stun_sweep("aral_varya_caine_boots", ARAL_2BEC, (44066, 44082), 1502, "Varya", 8,
               1503, "Caine", [512, 475, 460, 465, 463, 469, 477, 538, 478, 474],
               [505, 461, 481, 481, 481, 481, 464, 463, 499, 477, 463, 481, 481, 481, 481],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(-56.206111907958984, 6.755648136138916),
               talent_slot=0, talent_level=1),
    stun_sweep("aral_amael_interrupts_inara", ARAL_B98D, (9096, 9112), 1500, "Amael", 4,
               1503, "Inara", [458, 499, 460, 477, 467, 504], [490, 459, 459],
               {"kind": "cast_amael_super_punch_release", "rank": 3, "x": 5., "z": 0., "empowered": True},
               "teammate", origin=(-6.411514759063721, 5.197512149810791),
               talent_slot=0, talent_level=20),
    # Keep Ringo alive under the base turret during the reconstructed charge.
    # The capture covers the interrupt sweep, not turret damage.
    stun_sweep("aral_amael_interrupts_ringo", ARAL_B98D, (22854, 22868), 1500, "Amael", 6,
               1505, "Ringo", [458, 499, 460, 477, 467, 504, 505, 500], [472, 500, 458, 460, 517],
               {"kind": "cast_amael_super_punch_release", "rank": 3, "empowered": True,
                "x": -2.8978424072265625, "z": 1.4883432388305664},
               "teammate", origin=(-41.56257247924805, 6.2196221351623535),
               caster=(-39.21681213378906, 4.503449440002441), target_hp=5000., talent_slot=0, talent_level=20),
    assisted_kill("aral_lance_second_alpha", ARAL, (30467, 30483), 1505, "Lance", 6,
                  1501, "Alpha", 1502, 1504, prior_deaths=1, last_hits=1, subject_died=True),
    assisted_kill("aral_lyra_ends_idris_double", ARAL, (55551, 55567), 1502, "Lyra", 9,
                  1500, "Idris", 1504, 1505, prior_victim="subject", double_kill=True, last_hits=5),
    assisted_kill("aral_ardan_avenges_karas", ARAL_8454, (66720, 66734), 1500, "Ardan", 11,
                  1503, "Ringo", 1504, prior_victim="ally", subject_died=True, last_hits=1),
    respawn_run("aral_lance_public_shop_ff8a", ARAL, (19063, 19411), 1505, "Lance", 5, "enemy"),
    respawn_run("aral_varya_public_shop_ff8a", ARAL, (42267, 42708), 1504, "Varya", 7, "enemy"),
    respawn_run("aral_amael_public_shop_8033", ARAL_8033, (39925, 40221), 1504, "Amael", 8, "enemy"),
    respawn_run("aral_lance_public_shop_b98d", ARAL_B98D, (22200, 22599), 1501, "Lance", 7, "enemy"),
    respawn_run("aral_ardan_public_shop_8454", ARAL_8454, (49403, 49715), 1500, "Ardan", 10, "enemy"),
    respawn_run("aral_ylva_public_shop_2bec", ARAL_2BEC, (30857, 31428), 1505, "Ylva", 7, "enemy"),
    respawn_run("aral_blackfeather_public_shop_2f70", ARAL_2F70, (28381, 28915), 1501, "Blackfeather", 7, "enemy"),
    lane_bounty("rise_solo_varya_lane_payout", RISE, (14874, 14879), 1518, "Varya", 1, "subject", 8410),
    lane_bounty("rise_solo_inara_lane_payout", RISE, (25248, 25253), 1515, "Inara", 2, "subject", 9532),
    lane_bounty("aral_alpha_lane_payout", ARAL, (12010, 12015), 1501, "Alpha", 5, "teammate", 4891),
    lane_bounty("aral_lance_lane_payout", ARAL, (44000, 44005), 1505, "Lance", 8, "enemy", 8809),
    lane_bounty("aral_lyra_lane_payout", ARAL, (66664, 66669), 1502, "Lyra", 9, "enemy", 11678),
    lane_bounty("aral_varya_lane_payout", ARAL, (89710, 89715), 1504, "Varya", 11, "enemy", 14243),
    lane_bounty("aral_ylva_lane_payout", ARAL_8033, (15352, 15357), 1503, "Ylva", 5, "teammate", 5276),
    lane_bounty("aral_reim_lane_payout", ARAL_8033, (28521, 28526), 1505, "Reim", 7, "teammate", 6687),
    lane_bounty("aral_celeste_lane_payout", ARAL_8033, (33084, 33089), 1502, "Celeste", 8, "enemy", 8179),
    lane_bounty("aral_caine_lane_payout", ARAL_8033, (43081, 43086), 1500, "Caine", 9, "enemy", 9706),
    lane_bounty("aral_glaive_lane_payout", ARAL_B98D, (12310, 12315), 1504, "Glaive", 5, "teammate", 4573),
    lane_bounty("aral_ringo_lane_payout", ARAL_B98D, (21793, 21798), 1505, "Ringo", 6, "enemy", 7191),
    lane_bounty("aral_rona_lane_payout", ARAL_8454, (19091, 19096), 1501, "Hero016", 6, "teammate", 4974),
    lane_bounty("aral_karas_lane_payout", ARAL_8454, (21594, 21599), 1504, "Karas", 6, "enemy", 5547),
    lane_bounty("aral_ardan_lane_payout", ARAL_8454, (45508, 45513), 1500, "Ardan", 9, "enemy", 7956),
    lane_bounty("aral_skaarf_lane_payout", ARAL_2BEC, (27781, 27786), 1501, "Hero010", 7, "enemy", 6644),
    lane_bounty("aral_blackfeather_lane_payout", ARAL_2F70, (33790, 33795), 1501, "Blackfeather", 7, "enemy", 8919),
    flask_pulses("aral_lance_flask_ff8a_level_8", ARAL, (44779, 44950), 1505, "Lance", 8, "enemy",
                 [534, 471], check_activation=True),
    flask_pulses("aral_varya_flask_ff8a_level_9", ARAL, (59025, 59248), 1504, "Varya", 9, "enemy",
                 [512, 459, 472, 477, 465, 509, 474], check_activation=True),
    flask_pulses("aral_lyra_flask_ff8a_level_10", ARAL, (75419, 75648), 1502, "Lyra", 10, "enemy",
                 [538, 462, 472, 473, 523, 509, 477, 490, 504, 487], check_activation=True),
    flask_pulses("aral_lance_flask_ff8a_level_11", ARAL, (77745, 78008), 1505, "Lance", 11, "enemy",
                 [534, 471, 498, 533, 497, 494], check_activation=True),
    flask_pulses("aral_idris_flask_ff8a_level_11", ARAL, (78217, 78396), 1500, "Idris", 11, "teammate",
                 [477, 459, 459, 459, 459, 494, 512, 509, 478, 501, 539, 511, 462], check_activation=True),
    flask_pulses("aral_varya_flask_ff8a_level_11", ARAL, (89473, 89841), 1504, "Varya", 11, "enemy",
                 [512, 459, 472, 477, 465, 509, 474, 511, 459, 459], check_activation=True),
    flask_pulses("aral_celeste_flask_8033_level_8", ARAL_8033, (34036, 34144), 1502, "Celeste", 8, "enemy",
                 [512, 459, 472, 477, 481, 481], check_activation=True),
    flask_pulses("aral_caine_flask_8033_level_8", ARAL_8033, (34609, 34752), 1500, "Caine", 8, "enemy",
                 [477, 505, 499, 473], check_activation=True),
    flask_pulses("aral_ardan_flask_8454_level_8", ARAL_8454, (36684, 36819), 1500, "Ardan", 8, "enemy",
                 [458, 458, 504, 501, 469], check_activation=True),
    flask_pulses("aral_ringo_flask_8454_level_8", ARAL_8454, (37210, 37445), 1503, "Ringo", 8, "teammate",
                 [490, 459, 459], check_activation=True),
    flask_pulses("aral_karas_flask_8454_level_10", ARAL_8454, (49192, 49352), 1504, "Karas", 10, "enemy",
                 [459, 460, 477, 463, 509, 467], check_activation=True),
    flask_pulses("aral_ardan_flask_8454_level_10", ARAL_8454, (55075, 55204), 1500, "Ardan", 10, "enemy",
                 [458, 458, 504, 501, 469, 464, 482, 487, 478], check_activation=True),
    flask_pulses("aral_ringo_flask_8454_level_10", ARAL_8454, (55533, 55748), 1503, "Ringo", 10, "teammate",
                 [490, 459, 459, 465, 465, 463, 494, 499], check_activation=True),
    flask_pulses("aral_ardan_flask_8454_level_12", ARAL_8454, (73832, 73995), 1500, "Ardan", 12, "enemy",
                 [458, 458, 504, 501, 469, 464, 482, 487, 478, 485, 501], check_activation=True),
    flask_pulses("aral_ringo_flask_8454_level_12", ARAL_8454, (78832, 79011), 1503, "Ringo", 12, "teammate",
                 [490, 459, 459, 465, 465, 463, 494, 499, 522, 494, 485, 500, 493], check_activation=True),
    flask_pulses("aral_skaarf_flask_2bec_level_9", ARAL_2BEC, (48696, 48879), 1501, "Hero010", 9, "enemy",
                 [512, 472, 462, 465, 486, 478, 470], check_activation=True),
    flask_pulses("aral_ylva_flask_2bec_level_9", ARAL_2BEC, (51466, 51658), 1505, "Ylva", 9, "enemy",
                 [512, 462, 472, 522, 478, 486], check_activation=True),
    flask_pulses("aral_varya_flask_2bec_level_8", ARAL_2BEC, (52585, 52795), 1502, "Varya", 8, "enemy",
                 [512, 475, 460, 465, 463, 469, 477, 538, 478, 474], check_activation=True),
    flask_pulses("aral_blackfeather_flask_2f70_level_9", ARAL_2F70, (41096, 41256), 1501, "Blackfeather", 9, "enemy",
                 [459, 459, 477, 462, 512, 465, 492, 467], check_activation=True),
    shop_pair("aral_varya_battery_boots", ARAL, (3629, 3729), 1504, "Varya", 4,
              "enemy", [512, 459], (472, 477), (274,)),
    shop_pair("aral_varya_twin_bits", ARAL, (63165, 63261), 1504, "Varya", 9,
              "enemy", [512, 459, 472, 477, 465, 509, 474, 511], (459, 459)),
    shop_pair("aral_ylva_lifesteal", ARAL_8033, (2350, 2398), 1503, "Ylva", 4,
              "teammate", [], (505, 500), (327, 325, 329)),
    shop_pair("aral_amael_opening_pair", ARAL_8033, (2349, 2434), 1504, "Amael", 4,
              "enemy", [], (502, 518)),
    shop_pair("aral_ringo_battery_mask", ARAL_B98D, (2289, 2498), 1505, "Ringo", 4,
              "enemy", [], (472, 500), (327, 325, 329)),
    shop_pair("aral_glaive_lifesteal", ARAL_B98D, (4002, 4062), 1504, "Glaive", 4,
              "teammate", [], (505, 500), (327, 325, 329)),
    shop_pair("aral_inara_opening_pair", ARAL_B98D, (3704, 3888), 1503, "Inara", 4,
              "enemy", [], (490, 459), (273, 275, 277)),
    shop_pair("aral_rona_banner_boots", ARAL_8454, (1973, 1987), 1501, "Hero016", 4,
              "teammate", [], (513, 477), (333, 274)),
    shop_pair("aral_karas_opening_pair", ARAL_8454, (3760, 3818), 1504, "Karas", 4,
              "enemy", [], (459, 460)),
    shop_pair("aral_ardan_opening_upgrades", ARAL_8454, (1684, 1740), 1500, "Ardan", 4,
              "enemy", [458, 458], (504, 501), (300,)),
    shop_pair("aral_caine_opening_pair", ARAL_2BEC, (1498, 1608), 1503, "Caine", 4,
              "teammate", [], (505, 461)),
    shop_pair("aral_yates_twin_blades", ARAL_2BEC, (2145, 2204), 1504, "Yates", 4,
              "subject", [], (458, 458)),
    shop_pair("aral_skaarf_battery", ARAL_2BEC, (1953, 2119), 1501, "Hero010", 4,
              "enemy", [], (512, 472)),
    shop_pair("aral_varya_boots_battery", ARAL_2BEC, (36359, 36800), 1502, "Varya", 7,
              "enemy", [512, 475, 460, 465, 463, 469, 477, 538], (478, 474), (275, 273), upgrade=True),
    shop_pair("aral_idris_opening_pair", ARAL_2F70, (2966, 2990), 1505, "Idris", 4,
              "subject", [], (459, 460)),
    shop_pair("aral_ylva_opening_defense", ARAL_2F70, (3669, 3807), 1504, "Ylva", 4,
              "enemy", [461, 458], (518, 469)),
    shop_pair("aral_gwen_opening_pair", ARAL_2F70, (4206, 4253), 1503, "Gwen", 4,
              "enemy", [], (512, 462)),
    shop_pair("aral_blackfeather_twin_bits", ARAL_2F70, (4105, 4145), 1501, "Blackfeather", 4,
              "enemy", [], (459, 459)),
    # Idris activates the infusion at #13811 and consumes 2007 at #13828.
    # Keep the allocation gap before his boots are upgraded to 2010.
    stun_sweep("aral_varya_stuns_idris_bit", ARAL, (18452, 18473), 1504, "Varya", 5,
               1500, "Idris", [512, 459, 472, 477], [477, 459, 459, 459, 459, 494, 512],
               {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 10., "z": 0.}, "enemy",
               origin=(-16.89011573791504, -0.6139944791793823), talent_slot=0, talent_level=20, target_consumed_infusion=2007),
    stun_sweep("aral_varya_stuns_alpha_mask", ARAL, (25322, 25337), 1504, "Varya", 6,
               1501, "Alpha", [512, 459, 472, 477], [505, 500, 502, 460, 460],
               {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 10., "z": 0.}, "enemy",
               origin=(-19.406620025634766, 4.003251075744629), talent_slot=0, talent_level=20),
    stun_sweep("aral_varya_stuns_idris_salvo", ARAL, (50829, 50850), 1504, "Varya", 8,
               1500, "Idris", [512, 459, 472, 477, 465, 509, 474], [477, 459, 459, 459, 459, 494, 512, 509, 478, 501],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(-6.172111988067627, 10.641728401184082), talent_slot=0, talent_level=20, target_consumed_infusion=2007),
    stun_sweep("aral_amael_stuns_reim", ARAL_8033, (12561, 12575), 1504, "Amael", 5,
               1505, "Reim", [502, 518, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495], [490, 459, 459],
               {"kind": "cast_amael_super_punch_release", "rank": 3, "x": 5., "z": 0., "empowered": True}, "enemy",
               origin=(15.570722579956055, 6.249444961547852), talent_slot=0, talent_level=20),
    stun_sweep("aral_glaive_stuns_inara", ARAL_B98D, (28170, 28186), 1504, "Glaive", 7,
               1503, "Inara", [505, 500, 461, 508, 491], [490, 459, 459],
               {"kind": "cast_glaive_afterburn_punt"}, "teammate",
               origin=(-42.91170883178711, 4.615787982940674)),
    stun_sweep("aral_magnus_stuns_saw", ARAL_36D9, (4845, 4860), 1502, "Magnus", 4,
               1505, "SAW", [462, 512, 472], [505, 500],
               {"kind": "cast_point_ability", "slot": 1, "rank": 2, "x": 8., "z": 0.}, "enemy",
               origin=(9.679829597473145, 4.93989896774292)),
    stun_sweep("aral_varya_stuns_caine", ARAL_2BEC, (45232, 45248), 1502, "Varya", 8,
               1503, "Caine", [512, 475, 460, 465, 463, 469, 477, 538, 478, 474], [505, 461, 481, 481, 481, 481, 464, 463, 499, 477, 463, 481, 481, 481, 481],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(-64.88716125488281, 6.795399188995361), talent_slot=0, talent_level=1),
    stun_sweep("aral_varya_stuns_caine_infusion", ARAL_2BEC, (53176, 53192), 1502, "Varya", 8,
               1503, "Caine", [512, 475, 460, 465, 463, 469, 477, 538, 478, 474], [505, 461, 481, 481, 481, 481, 464, 463, 499, 477, 463, 481, 481, 481, 481, 482, 500, 493],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(-81.5817642211914, 26.265153884887695), talent_slot=0, talent_level=1),
    Slice("aral_bloodsong_second_ringo_lance", ARAL_B98D, (17570, 17599), 1504,
          (APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY), "aral", "Glaive", 6,
          state(position=[-40., 5.], items=[505, 500], talent_slot=1, target_hero="Ringo",
                target_position=[-40.67695999145508, 4.203131675720215], target_items=[472, 500, 458, 460, 517],
                target2_hero="Lance", target2_position=[-40.1453857421875, 5.894820213317871],
                target2_items=[505, 500, 481]),
          {"kind": "cast_glaive_bloodsong_with_stack"}, 25, viewer="teammate", target=1505, second_target=1501,
          target_opcodes=(APPLY_BUFF_COMPACT, MOVE_TO_CORRECTION, CANCEL_ABILITY),
          buffs=frozenset({22}), bind_instances=frozenset({22}), check_grant_durations=True,
          check_cast_fields=True, check_origins=True),
    assisted_kill("aral_lyra_lance_varya_finish_alpha", ARAL, (91067, 91082), 1502, "Lyra", 11,
                  1501, "Alpha", 1505, 1504, prior_deaths=1, last_hits=10, subject_died=True),
    assisted_kill("aral_lance_ends_idris_run", ARAL, (88172, 88188), 1505, "Lance", 11,
                  1500, "Idris", 1504, 1502, prior_victim="ally", last_hits=11, subject_died=True),
    Slice("aral_lyra_reappears", ARAL, (6014, 6111), 1503,
          (MODIFY_VISIBILITY,), "aral", "Lorelai", 4, state(target_hero="Lyra"),
          {"kind": "reenter_sight"}, 1, target=1502, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_ylva_reappears", ARAL_2BEC, (2790, 3092), 1504,
          (MODIFY_VISIBILITY,), "aral", "Yates", 4, state(target_hero="Ylva"),
          {"kind": "reenter_sight"}, 1, target=1505, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_blackfeather_reappears", ARAL_2F70, (35527, 35752), 1505,
          (MODIFY_VISIBILITY,), "aral", "Idris", 7, state(target_hero="Blackfeather"),
          {"kind": "reenter_sight"}, 1, target=1501, target_opcodes=(MODIFY_VISIBILITY,)),
    wave_credit("rise_solo_varya_siege_credit", RISE, 16473, 1518, "Varya", 1,
                "subject", 8470, "kill_siege_minion"),
    wave_credit("rise_solo_varya_ranged_credit", RISE, 16804, 1518, "Varya", 1,
                "subject", 8506, "kill_ranged_minion"),
    wave_credit("rise_solo_baron_ranged_credit", RISE, 40872, 1523, "Baron", 2,
                "subject", 11855, "kill_ranged_minion"),
    wave_credit("rise_solo_baron_siege_credit", RISE, 41840, 1523, "Baron", 2,
                "subject", 11777, "kill_siege_minion"),
    wave_credit("rise_solo_idris_ranged_credit", RISE, 42728, 1522, "Idris", 2,
                "subject", 9808, "kill_ranged_minion"),
    stun_sweep("aral_varya_breaks_idris_opening", ARAL, (7799, 7821), 1504, "Varya", 4,
               1500, "Idris", [512, 459, 472, 477], [477, 459, 459, 459, 459, 494],
               {"kind": "cast_point_ability", "slot": 0, "rank": 2, "x": 10.0, "z": 0.0}, "enemy",
               origin=(-8.949708938598633, 0.5452708601951599), talent_slot=0, talent_level=20),
    wave_credit("aral_idris_lead_credit", ARAL, 16376, 1500, "Idris", 5,
                "teammate", 4916, "kill_lead_minion"),
    wave_credit("aral_lance_lead_credit", ARAL, 43994, 1505, "Lance", 8,
                "enemy", 8773, "kill_lead_minion"),
    respawn_run("aral_lyra_level_9_departure", ARAL, (61764, 62191), 1502, "Lyra", 9, "enemy"),
    shop_pair("aral_lyra_chargers_lifespring", ARAL, (62322, 63404), 1502, "Lyra", 9,
              "enemy", [538, 462, 472, 473, 523, 509, 477], (490, 504), (273, 275, 277, 300), upgrade=True),
    respawn_run("aral_varya_level_9_departure", ARAL, (64992, 65367), 1504, "Varya", 9, "enemy"),
    respawn_run("aral_lance_level_10_departure", ARAL, (67585, 67889), 1505, "Lance", 10, "enemy"),
    respawn_run("aral_alpha_level_10_departure", ARAL, (73435, 73924), 1501, "Alpha", 10, "teammate"),
    respawn_run("aral_idris_level_12_departure", ARAL, (96811, 97179), 1500, "Idris", 12, "teammate"),
    # The level-five infusion (#13811..13828) established 823/5647. The
    # component debit briefly takes Idris below the crystal threshold.
    Slice("aral_idris_infused_current", ARAL, (29589, 29601), 1500,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CANCEL_BUFF, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Idris", 7, state(gold=2000, hp=0., items=[477, 459, 459, 459, 459, 494, 512],
                                   infusion_before_upgrade=(5, 2007)),
          {"kind": "buy_item", "item_id": 509}, 2, viewer="teammate",
          resources=frozenset({(GOLD, -1)}), check_resource_mode=True, check_delta_bits=True,
          check_item_instances=True, check_grant_durations=True, bind_instances=frozenset({823, 296}), wire_instances=True),
    stun_sweep("aral_varya_interrupts_idris_final_build", ARAL, (100964, 100985), 1504, "Varya", 12,
               1500, "Idris", [512, 459, 472, 477, 465, 509, 474, 511, 459, 459], [477, 459, 459, 459, 459, 494, 512, 509, 478, 501, 539, 511, 462, 496, 509],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10.0, "z": 0.0}, "enemy",
               origin=(-65.91912841796875, 19.05315399169922), talent_slot=0, talent_level=20, target_consumed_infusion=2007),
    stun_sweep("aral_amael_interrupts_ylva", ARAL_8033, (6464, 6484), 1504, "Amael", 4,
               1503, "Ylva", [502, 518, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495], [505, 500],
               {"kind": "cast_amael_super_punch_release", "rank": 2, "x": 5.0, "z": 0.0, "empowered": True}, "enemy",
               origin=(-0.10081449151039124, 3.061352491378784), talent_slot=0, talent_level=20),
    wave_credit("aral_reim_lead_credit", ARAL_8033, 12483, 1505, "Reim", 5,
                "teammate", 4708, "kill_lead_minion"),
    Slice("aral_amael_reappears", ARAL_8033, (17807, 18150), 1501,
          (MODIFY_VISIBILITY,), "aral", "Kinetic", 5, state(target_hero="Amael"),
          {"kind": "reenter_sight"}, 1, target=1504, target_opcodes=(MODIFY_VISIBILITY,)),
    stun_sweep("aral_amael_second_reim_punch", ARAL_8033, (19787, 19801), 1504, "Amael", 6,
               1505, "Reim", [502, 518, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495], [490, 459, 459],
               {"kind": "cast_amael_super_punch_release", "rank": 3, "x": 5.0, "z": 0.0, "empowered": True}, "enemy",
               origin=(43.130462646484375, 5.7118940353393555), talent_slot=0, talent_level=20),
    respawn_run("aral_ylva_level_6_departure", ARAL_8033, (21381, 21683), 1503, "Ylva", 6, "teammate"),
    respawn_run("aral_reim_level_9_departure", ARAL_8033, (42938, 43240), 1505, "Reim", 9, "teammate"),
    shop_pair("aral_lance_opening_upgrades", ARAL_B98D, (2821, 2860), 1501, "Lance", 4,
              "enemy", [], (505, 500), (327, 325, 329)),
    respawn_run("aral_rona_level_4_departure", ARAL_B98D, (8274, 8602), 1502, "Hero016", 4, "subject"),
    respawn_run("aral_glaive_level_7_departure", ARAL_B98D, (22119, 22512), 1504, "Glaive", 7, "teammate"),
    wave_credit("aral_amael_lead_credit", ARAL_B98D, 23750, 1500, "Amael", 6,
                "teammate", 6439, "kill_lead_minion"),
    respawn_run("aral_ringo_level_7_departure", ARAL_B98D, (25400, 25661), 1505, "Ringo", 7, "enemy"),
    shop_pair("aral_lorelai_steel_sins", ARAL_8454, (1746, 1799), 1502, "Lorelai", 4,
              "subject", [], (505, 461)),
    shop_pair("aral_ringo_twin_bits", ARAL_8454, (1840, 1878), 1503, "Ringo", 4,
              "teammate", [490], (459, 459)),
    shop_pair("aral_blackfeather_opening_upgrades", ARAL_8454, (2680, 2721), 1505, "Blackfeather", 4,
              "enemy", [], (505, 500), (327, 325, 329)),
    shop_pair("aral_ringo_salvo_infusion", ARAL_8454, (45844, 46036), 1503, "Ringo", 9,
              "teammate", [490, 459, 459, 465, 465], (463, 494)),
    wave_credit("aral_karas_lead_credit", ARAL_8454, 47021, 1504, "Karas", 9,
                "enemy", 7993, "kill_lead_minion"),
    wave_credit("aral_rona_lead_credit", ARAL_8454, 54437, 1501, "Hero016", 11,
                "teammate", 8518, "kill_lead_minion"),
    respawn_run("aral_karas_level_10_departure", ARAL_8454, (56412, 56727), 1504, "Karas", 10, "enemy"),
    respawn_run("aral_blackfeather_level_11_departure", ARAL_8454, (88285, 88625), 1505, "Blackfeather", 11, "enemy"),
    respawn_run("aral_lorelai_level_12_departure", ARAL_8454, (97643, 98017), 1502, "Lorelai", 12, "subject"),
    shop_pair("aral_baptiste_opening_pair", ARAL_36D9, (3038, 3288), 1500, "Baptiste", 4,
              "enemy", [], (505, 499), (326, 325, 329)),
    stun_sweep("aral_magnus_second_saw_stun", ARAL_36D9, (7594, 7609), 1502, "Magnus", 4,
               1505, "SAW", [462, 512, 472], [505, 500],
               {"kind": "cast_point_ability", "slot": 1, "rank": 2, "x": 8.0, "z": 0.0}, "enemy",
               origin=(20.36033058166504, 3.6608502864837646)),
    respawn_run("aral_saw_level_5_departure", ARAL_36D9, (11678, 12050), 1505, "SAW", 5, "teammate"),
    shop_pair("aral_caine_salvo_eulogies", ARAL_2BEC, (20659, 20701), 1503, "Caine", 7,
              "teammate", [505, 461, 481, 481, 481, 481, 464], (463, 499), (326, 325, 329)),
    respawn_run("aral_varya_level_6_departure", ARAL_2BEC, (23255, 23532), 1502, "Varya", 6, "enemy"),
    respawn_run("aral_yates_level_6_departure", ARAL_2BEC, (25637, 26034), 1504, "Yates", 6, "subject"),
    Slice("aral_skaarf_reappears", ARAL_2BEC, (25744, 26122), 1504,
          (MODIFY_VISIBILITY,), "aral", "Yates", 6, state(target_hero="Hero010"),
          {"kind": "reenter_sight"}, 1, target=1501, target_opcodes=(MODIFY_VISIBILITY,)),
    wave_credit("aral_skaarf_lead_credit", ARAL_2BEC, 27706, 1501, "Hero010", 7,
                "enemy", 6619, "kill_lead_minion"),
    wave_credit("aral_caine_lead_credit", ARAL_2BEC, 36180, 1503, "Caine", 8,
                "teammate", 7410, "kill_lead_minion"),
    respawn_run("aral_skaarf_level_8_departure", ARAL_2BEC, (36883, 37218), 1501, "Hero010", 8, "enemy"),
    respawn_run("aral_caine_level_10_departure", ARAL_2BEC, (51204, 51655), 1503, "Caine", 10, "teammate"),
    shop_pair("aral_skye_salvo_boots", ARAL_2F70, (20688, 21988), 1502, "Skye", 6,
              "teammate", [512, 475, 538], (463, 477), (274,)),
    respawn_run("aral_ylva_level_7_departure", ARAL_2F70, (31043, 31259), 1504, "Ylva", 7, "enemy"),
    respawn_run("aral_gwen_level_7_departure", ARAL_2F70, (33208, 33513), 1503, "Gwen", 7, "enemy"),
    shop_pair("aral_gwen_shatterglass_chargers", ARAL_2F70, (33458, 34080), 1503, "Gwen", 7,
              "enemy", [512, 462, 472], (465, 490), (273,), upgrade=True),
    respawn_run("aral_skye_level_7_departure", ARAL_2F70, (34200, 34534), 1502, "Skye", 7, "teammate"),
    wave_credit("aral_blackfeather_lead_credit", ARAL_2F70, 34780, 1501, "Blackfeather", 8,
                "enemy", 8987, "kill_lead_minion"),
    wave_credit("aral_skye_lead_credit", ARAL_2F70, 36933, 1502, "Skye", 8,
                "teammate", 8988, "kill_lead_minion"),
    # Alpha banks five last hits, then opens her alternate pool at row 12080.
    assisted_kill("aral_lance_lyra_varya_first_alpha", ARAL, (13483, 13498), 1505, "Lance", 5,
                  1501, "Alpha", 1502, 1504, last_hits=5, rebooting=True),
    shared_wave("aral_varya_lance_shared_tank", ARAL, (7134, 7146), 1504, "Varya", 4, "enemy",
                4536, "kill_tank_minion", ((1502, "Lyra"), (1505, "Lance")), (1505, 1502)),
    shared_wave("aral_alpha_idris_shared_lead", ARAL, (9301, 9311), 1501, "Alpha", 4, "teammate",
                4622, "kill_lead_minion", ((1500, "Idris"),), (1500,)),
    shared_wave("aral_varya_lance_shared_lead", ARAL, (21515, 21527), 1504, "Varya", 5, "enemy",
                5403, "kill_lead_minion", ((1502, "Lyra"), (1505, "Lance")), (1502, 1505)),
    shared_wave("aral_idris_lorelai_shared_ranged", ARAL, (39850, 39861), 1500, "Idris", 7, "teammate",
                7432, "kill_ranged_minion", ((1501, "Alpha"), (1503, "Lorelai")), (1501,)),
    # Leave enough HP for Reim’s first ten-point Frostguard tick before Ylva lands.
    shared_wave("aral_ylva_reim_shared_tank", ARAL_8033, (5967, 5977), 1503, "Ylva", 4, "teammate",
                4204, "kill_tank_minion", ((1505, "Reim"),), (1505,), hp=20.),
    shared_wave("aral_celeste_amael_shared_lead", ARAL_8033, (7622, 7631), 1502, "Celeste", 4, "enemy",
                4290, "kill_lead_minion", ((1504, "Amael"),), ()),
    shared_wave("aral_caine_amael_shared_lead", ARAL_8033, (11063, 11075), 1500, "Caine", 4, "enemy",
                4709, "kill_lead_minion", ((1502, "Celeste"), (1504, "Amael")), (1504, 1502)),
    shared_wave("aral_celeste_amael_shared_tank", ARAL_8033, (14063, 14074), 1502, "Celeste", 5, "enemy",
                5184, "kill_tank_minion", ((1500, "Caine"), (1504, "Amael")), (1500,)),
    shared_wave("aral_inara_ringo_shared_ranged", ARAL_B98D, (5414, 5425), 1503, "Inara", 4, "enemy",
                4185, "kill_ranged_minion", ((1501, "Lance"), (1505, "Ringo")), (1505,)),
    shared_wave("aral_ringo_inara_shared_lead", ARAL_B98D, (11699, 11711), 1505, "Ringo", 5, "enemy",
                4992, "kill_lead_minion", ((1501, "Lance"), (1503, "Inara")), (1501, 1503)),
    shared_wave("aral_inara_lance_shared_lead", ARAL_B98D, (28644, 28654), 1503, "Inara", 7, "enemy",
                8570, "kill_lead_minion", ((1501, "Lance"),), (1501,)),
    shared_wave("aral_rona_ringo_shared_tank", ARAL_8454, (4445, 4455), 1501, "Hero016", 4, "teammate",
                3507, "kill_tank_minion", ((1503, "Ringo"),), (1503,)),
    shared_wave("aral_karas_blackfeather_shared_tank", ARAL_8454, (8513, 8525), 1504, "Karas", 4, "enemy",
                4084, "kill_tank_minion", ((1500, "Ardan"), (1505, "Blackfeather")), (1505, 1500)),
    shared_wave("aral_ringo_lorelai_shared_lead", ARAL_8454, (12098, 12109), 1503, "Ringo", 5, "teammate",
                4126, "kill_lead_minion", ((1501, "Hero016"), (1502, "Lorelai")), (1501,)),
    shared_wave("aral_ardan_blackfeather_shared_ranged", ARAL_8454, (17698, 17709), 1500, "Ardan", 6, "enemy",
                5026, "kill_ranged_minion", ((1504, "Karas"), (1505, "Blackfeather")), (1505,)),
    shared_wave("aral_vox_magnus_shared_tank", ARAL_36D9, (4903, 4913), 1503, "Vox", 4, "enemy",
                3891, "kill_tank_minion", ((1502, "Magnus"),), (1502,)),
    shared_wave("aral_magnus_vox_shared_lead", ARAL_36D9, (11271, 11283), 1502, "Magnus", 5, "enemy",
                5706, "kill_lead_minion", ((1500, "Baptiste"), (1503, "Vox")), (1503, 1500)),
    shared_wave("aral_vox_baptiste_assisted_shared_tank", ARAL_36D9, (13552, 13563), 1503, "Vox", 5, "enemy",
                6410, "kill_tank_minion", ((1500, "Baptiste"), (1502, "Magnus")), (1500,)),
    shared_wave("aral_vox_magnus_shared_ranged", ARAL_36D9, (16808, 16820), 1503, "Vox", 6, "enemy",
                7553, "kill_ranged_minion", ((1500, "Baptiste"), (1502, "Magnus")), (1502, 1500)),
    shared_wave("aral_skaarf_ylva_shared_lead", ARAL_2BEC, (5086, 5096), 1501, "Hero010", 4, "enemy",
                3445, "kill_lead_minion", ((1505, "Ylva"),), (1505,)),
    shared_wave("aral_varya_ylva_shared_ranged", ARAL_2BEC, (8554, 8565), 1502, "Varya", 4, "enemy",
                3856, "kill_ranged_minion", ((1501, "Hero010"), (1505, "Ylva")), (1501,)),
    shared_wave("aral_caine_yates_shared_tank", ARAL_2BEC, (9309, 9318), 1503, "Caine", 5, "teammate",
                3813, "kill_tank_minion", ((1504, "Yates"),), ()),
    shared_wave("aral_varya_ylva_shared_lead", ARAL_2BEC, (13038, 13050), 1502, "Varya", 5, "enemy",
                4498, "kill_lead_minion", ((1501, "Hero010"), (1505, "Ylva")), (1501, 1505)),
    shared_wave("aral_blackfeather_ylva_shared_tank", ARAL_2F70, (5989, 6000), 1501, "Blackfeather", 4, "enemy",
                4385, "kill_tank_minion", ((1503, "Gwen"), (1504, "Ylva")), (1503,)),
    shared_wave("aral_gwen_ylva_shared_lead", ARAL_2F70, (6634, 6646), 1503, "Gwen", 4, "enemy",
                4493, "kill_lead_minion", ((1501, "Blackfeather"), (1504, "Ylva")), (1504, 1501)),
    shared_wave("aral_blackfeather_ylva_shared_ranged", ARAL_2F70, (21147, 21159), 1501, "Blackfeather", 6, "enemy",
                7485, "kill_ranged_minion", ((1503, "Gwen"), (1504, "Ylva")), (1503, 1504)),
    shared_wave("aral_idris_skye_shared_tank", ARAL_2F70, (28220, 28229), 1505, "Idris", 6, "subject",
                7334, "kill_tank_minion", ((1502, "Skye"),), ()),
    shared_wave("rise_solo_alpha_skye_shared_lane", RISE, (11004, 11015), 1520, "Alpha", 1, "subject",
                8412, "kill_lane_minion", ((1519, "Skye"),), (1519,)),
    shared_wave("rise_solo_alpha_skye_shared_ranged", RISE, (13265, 13274), 1520, "Alpha", 1, "subject",
                8539, "kill_ranged_minion", ((1519, "Skye"),), ()),
    shared_wave("rise_solo_skye_alpha_shared_siege", RISE, (25080, 25090), 1519, "Skye", 1, "subject",
                9706, "kill_siege_minion", ((1520, "Alpha"),), ()),
    stun_sweep("aral_varya_interrupts_idris_flask", ARAL, (9187, 9209), 1504, "Varya", 4,
               1500, "Idris", [512, 459, 472, 477], [477, 459, 459, 459, 459, 494],
               {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 10., "z": 0.}, "enemy",
               origin=(-16.700088500976562, -0.7015740275382996), talent_slot=0, talent_level=20),
    stun_sweep("aral_varya_interrupts_idris_spent_infusion", ARAL, (21208, 21229), 1504, "Varya", 5,
               1500, "Idris", [512, 459, 472, 477], [477, 459, 459, 459, 459, 494, 512],
               {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 10., "z": 0.}, "enemy",
               origin=(-4.7288007736206055, 8.082257270812988), talent_slot=0, talent_level=20, target_consumed_infusion=2007),
    stun_sweep("aral_varya_interrupts_alpha_shroud", ARAL, (55599, 55614), 1504, "Varya", 8,
               1501, "Alpha", [512, 459, 472, 477, 465, 509, 474], [505, 500, 502, 460, 460, 539],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(-38.13536071777344, 5.225339412689209), talent_slot=0, target_shroud_spent=True, talent_level=20),
    stun_sweep("aral_varya_interrupts_alpha_after_harvest", ARAL, (66937, 66952), 1504, "Varya", 9,
               1501, "Alpha", [512, 459, 472, 477, 465, 509, 474, 511, 459, 459], [505, 500, 502, 460, 460, 539],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(29.598331451416016, 5.558043956756592), talent_slot=0, target_shroud_spent=True, talent_level=20),
    stun_sweep("aral_varya_interrupts_alpha_lifesteal", ARAL, (80584, 80599), 1504, "Varya", 10,
               1501, "Alpha", [512, 459, 472, 477, 465, 509, 474, 511, 459, 459], [505, 500, 502, 460, 460, 539, 482, 507, 479, 502, 469],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(-23.268583297729492, 6.256896495819092), talent_slot=0, target_shroud_spent=True, talent_level=20),
    respawn_run("aral_idris_level_9_return", ARAL, (61850, 62252), 1500, "Idris", 9, "teammate"),
    respawn_run("aral_lyra_level_11_return", ARAL, (84846, 85388), 1502, "Lyra", 11, "enemy"),
    respawn_run("aral_alpha_level_12_return", ARAL, (99613, 100438), 1501, "Alpha", 12, "teammate", seat=2),
    respawn_run("aral_ylva_level_7_return", ARAL_8033, (35320, 35632), 1503, "Ylva", 7, "teammate", seat=3),
    respawn_run("aral_ardan_level_11_return", ARAL_8454, (60496, 60781), 1500, "Ardan", 11, "enemy"),
    respawn_run("aral_karas_level_12_return", ARAL_8454, (72057, 72374), 1504, "Karas", 12, "enemy"),
    respawn_run("aral_ringo_level_12_return", ARAL_8454, (72584, 72987), 1503, "Ringo", 12, "teammate", seat=5),
    respawn_run("aral_ardan_level_12_return", ARAL_8454, (83001, 83367), 1500, "Ardan", 12, "enemy"),
    respawn_run("aral_varya_level_7_return", ARAL_2BEC, (38152, 38483), 1502, "Varya", 7, "enemy"),
    respawn_run("aral_idris_level_7_return", ARAL_2F70, (37985, 38297), 1505, "Idris", 7, "subject", seat=4),
    aral_unlock("aral_glaive_level_twisted_stroke", ARAL_B98D, (10443, 10577), 1504,
                "Glaive", 1, "teammate", level=4)._replace(check_resource_mode=True),
    aral_unlock("aral_blackfeather_level_rose_8454", ARAL_8454, (17102, 17291), 1505,
                "Blackfeather", 2, "enemy")._replace(check_resource_mode=True),
    aral_unlock("aral_ylva_level_fang", ARAL_2BEC, (7329, 7483), 1505,
                "Ylva", 1, "enemy", level=4)._replace(check_resource_mode=True),
    shop_pair("aral_lance_pierce_blade", ARAL_B98D, (20968, 21124), 1501, "Lance", 6,
              "enemy", [505, 500, 481, 479, 490], (506, 458), (330,))._replace(check_resource_mode=True),
    shop_pair("aral_amael_book_shooter", ARAL_B98D, (3890, 4017), 1500, "Amael", 4,
              "teammate", [458], (499, 460), (326, 325, 329))._replace(check_resource_mode=True),
    Slice("aral_ringo_twin_bit_shatterglass", ARAL_8454, (44863, 44870), 1503,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT),
          "aral", "Ringo", 9, state(gold=2400, items=[490, 459, 459]),
          {"kind": "buy_item", "item_id": 465}, 1, viewer="teammate",
          resources=frozenset({(GOLD, -1)}), exact_resources=(GOLD,), check_resource_mode=True,
          check_delta_bits=True, check_item_instances=True),
    Slice("aral_caine_first_salvo_bonesaw", ARAL_2BEC, (46322, 46336), 1503,
          (BUY_ITEM, MODIFY_RESOURCE, MODIFY_ATTRIBUTE, CONSUME_ITEM, ITEM_GRANT, APPLY_BUFF_COMPACT),
          "aral", "Caine", 10, state(gold=2200, items=[505, 461, 481, 481, 481, 481, 464, 463, 499, 477, 463]),
          {"kind": "buy_item", "item_id": 482}, 1, viewer="teammate",
          resources=frozenset({(GOLD, -1)}), exact_resources=(GOLD,), check_resource_mode=True,
          check_delta_bits=True, check_item_instances=True, check_grant_durations=True,
          bind_instances=frozenset({264, 330, 332})),
    # The gold recipient and the damage contributors need not coincide.
    shared_wave("aral_lyra_lance_tank_payout", ARAL, (7608, 7619), 1502, "Lyra", 4, "enemy",
                4589, "kill_tank_minion", ((1504, "Varya"), (1505, "Lance")), (1505,)),
    shared_wave("aral_idris_alpha_lead_payout", ARAL, (26860, 26870), 1500, "Idris", 6, "teammate",
                6167, "kill_lead_minion", ((1501, "Alpha"),), (1501,)),
    shared_wave("aral_lance_varya_tank_payout", ARAL, (47121, 47131), 1505, "Lance", 8, "enemy",
                9216, "kill_tank_minion", ((1504, "Varya"),), (1504,)),
    shared_wave("aral_lance_varya_lead_payout", ARAL, (92812, 92823), 1505, "Lance", 12, "enemy",
                15199, "kill_lead_minion", ((1502, "Lyra"), (1504, "Varya")), (1502,)),
    shared_wave("aral_caine_amael_tank_payout", ARAL_8033, (10716, 10727), 1500, "Caine", 4, "enemy",
                4679, "kill_tank_minion", ((1502, "Celeste"), (1504, "Amael")), (1504,)),
    shared_wave("aral_reim_ylva_tank_payout", ARAL_8033, (14748, 14758), 1505, "Reim", 5, "teammate",
                5183, "kill_tank_minion", ((1503, "Ylva"),), (1503,)),
    shared_wave("aral_celeste_amael_ranged_payout", ARAL_8033, (15464, 15475), 1502, "Celeste", 5, "enemy",
                5277, "kill_ranged_minion", ((1500, "Caine"), (1504, "Amael")), (1504,)),
    shared_wave("aral_caine_celeste_ranged_payout", ARAL_8033, (24683, 24693), 1500, "Caine", 6, "enemy",
                6719, "kill_ranged_minion", ((1502, "Celeste"),), (1502,)),
    shared_wave("aral_lance_ringo_tank_payout", ARAL_B98D, (4922, 4932), 1501, "Lance", 4, "enemy",
                4104, "kill_tank_minion", ((1505, "Ringo"),), (1505,)),
    shared_wave("aral_ringo_inara_lead_payout", ARAL_B98D, (8853, 8864), 1505, "Ringo", 5, "enemy",
                4601, "kill_lead_minion", ((1501, "Lance"), (1503, "Inara")), (1503,)),
    shared_wave("aral_lance_ringo_ranged_payout", ARAL_B98D, (18046, 18056), 1501, "Lance", 6, "enemy",
                6465, "kill_ranged_minion", ((1505, "Ringo"),), (1505,)),
    shared_wave("aral_ardan_karas_tank_payout", ARAL_8454, (5924, 5934), 1500, "Ardan", 4, "enemy",
                3559, "kill_tank_minion", ((1504, "Karas"),), (1504,)),
    shared_wave("aral_ringo_lorelai_tank_payout", ARAL_8454, (9987, 9998), 1503, "Ringo", 5, "teammate",
                4083, "kill_tank_minion", ((1501, "Hero016"), (1502, "Lorelai")), (1501,)),
    shared_wave("aral_blackfeather_karas_lead_payout", ARAL_8454, (17741, 17752), 1505, "Blackfeather", 6, "enemy",
                5002, "kill_lead_minion", ((1500, "Ardan"), (1504, "Karas")), (1504,)),
    shared_wave("aral_karas_ardan_lead_payout", ARAL_8454, (27115, 27125), 1504, "Karas", 7, "enemy",
                5876, "kill_lead_minion", ((1500, "Ardan"),), (1500,)),
    shared_wave("aral_lorelai_ringo_lead_payout", ARAL_8454, (65819, 65828), 1502, "Lorelai", 10, "subject",
                9564, "kill_lead_minion", ((1503, "Ringo"),), ()),
    shared_wave("aral_vox_magnus_ranged_payout", ARAL_36D9, (5430, 5441), 1503, "Vox", 4, "enemy",
                4047, "kill_ranged_minion", ((1500, "Baptiste"), (1502, "Magnus")), (1502,)),
    shared_wave("aral_vox_magnus_lead_payout", ARAL_36D9, (8733, 8744), 1503, "Vox", 5, "enemy",
                4667, "kill_lead_minion", ((1500, "Baptiste"), (1502, "Magnus")), (1502,)),
    shared_wave("aral_magnus_vox_tank_payout", ARAL_36D9, (10896, 10908), 1502, "Magnus", 5, "enemy",
                5625, "kill_tank_minion", ((1500, "Baptiste"), (1503, "Vox")), (1503, 1500)),
    shared_wave("aral_ylva_skaarf_ranged_payout", ARAL_2BEC, (5165, 5175), 1505, "Ylva", 4, "enemy",
                3473, "kill_ranged_minion", ((1501, "Hero010"),), (1501,)),
    shared_wave("aral_varya_ylva_tank_payout", ARAL_2BEC, (12127, 12138), 1502, "Varya", 5, "enemy",
                4446, "kill_tank_minion", ((1501, "Hero010"), (1505, "Ylva")), (1505,)),
    shared_wave("aral_ylva_skaarf_lead_payout", ARAL_2BEC, (39757, 39767), 1505, "Ylva", 8, "enemy",
                8304, "kill_lead_minion", ((1501, "Hero010"),), (1501,)),
    shared_wave("aral_gwen_ylva_tank_payout", ARAL_2F70, (20786, 20797), 1503, "Gwen", 6, "enemy",
                7333, "kill_tank_minion", ((1501, "Blackfeather"), (1504, "Ylva")), (1501,)),
    shared_wave("aral_ylva_gwen_ranged_payout", ARAL_2F70, (25813, 25824), 1504, "Ylva", 7, "enemy",
                8138, "kill_ranged_minion", ((1501, "Blackfeather"), (1503, "Gwen")), (1503,)),
    shared_wave("aral_skye_idris_tank_payout", ARAL_2F70, (30846, 30855), 1502, "Skye", 7, "teammate",
                7961, "kill_tank_minion", ((1505, "Idris"),), ()),
    # Component receipts include every stat change, debit and passive.
    component_upgrade("aral_idris_infusion_prism", ARAL, (12295, 12300), 1500, "Idris", 5,
                      "teammate", [477, 459, 459, 459, 459, 494], 512),
    component_upgrade("aral_alpha_shroud", ARAL, (32100, 32108), 1501, "Alpha", 6,
                      "teammate", [505, 500, 502, 460, 460], 539, (341,)),
    component_upgrade("aral_varya_battery_upgrade", ARAL, (40993, 41000), 1504, "Varya", 7,
                      "enemy", [512, 459, 472, 477, 465, 509], 474),
    component_upgrade("aral_ylva_salvo", ARAL_8033, (10643, 10649), 1503, "Ylva", 4,
                      "teammate", [505, 500, 460], 463),
    component_upgrade("aral_amael_shroud", ARAL_8033, (36690, 36698), 1504, "Amael", 8,
                      "enemy", [502, 518, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495], 539, (341,)),
    component_upgrade("aral_amael_lifespring", ARAL_B98D, (4789, 4795), 1500, "Amael", 4,
                      "teammate", [458, 499, 460, 477, 467], 504, (300,)),
    component_upgrade("aral_karas_current", ARAL_8454, (11420, 11429), 1504, "Karas", 5,
                      "enemy", [459, 460, 477, 463], 509, (296,)),
    component_upgrade("aral_karas_shatterglass", ARAL_8454, (66899, 66906), 1504, "Karas", 12,
                      "enemy", [459, 460, 477, 463, 509, 467, 485, 523, 512, 462], 465),
    component_upgrade("aral_karas_chargers", ARAL_8454, (70674, 70686), 1504, "Karas", 12,
                      "enemy", [459, 460, 477, 463, 509, 467, 485, 523, 512, 462, 465, 496], 490, (273, 274, 275, 277), cancel=True),
    component_upgrade("aral_blackfeather_six_sins", ARAL_8454, (81294, 81299), 1505, "Blackfeather", 10,
                      "enemy", [505, 500, 460, 463, 458], 461),
    component_upgrade("aral_karas_shroud", ARAL_8454, (82930, 82937), 1504, "Karas", 12,
                      "enemy", [459, 460, 477, 463, 509, 467, 485, 523, 512, 462, 465, 496, 490], 539, (341,)),
    component_upgrade("aral_rona_bonesaw", ARAL_8454, (86977, 86989), 1501, "Hero016", 12,
                      "teammate", [513, 477, 475, 519, 479, 507, 533, 489, 463], 482, (264, 330, 332)),
    component_upgrade("aral_caine_sorrowblade", ARAL_2BEC, (20409, 20416), 1503, "Caine", 7,
                      "teammate", [505, 461, 481, 481, 481, 481], 464),
    component_upgrade("aral_varya_prism_shatterglass", ARAL_2BEC, (20677, 20682), 1502, "Varya", 6,
                      "enemy", [512, 475, 460], 465),
    component_upgrade("aral_varya_shooter_salvo", ARAL_2BEC, (21063, 21068), 1502, "Varya", 6,
                      "enemy", [512, 475, 460, 465], 463),
    component_upgrade("aral_ylva_spellfire", ARAL_2BEC, (27575, 27586), 1505, "Ylva", 7,
                      "enemy", [512, 462, 472], 522, (323,)),
    component_upgrade("aral_varya_warmail", ARAL_2BEC, (36044, 36050), 1502, "Varya", 7,
                      "enemy", [512, 475, 460, 465, 463, 469, 477], 538),
    component_upgrade("aral_skye_shatterglass", ARAL_2F70, (32941, 32946), 1502, "Skye", 7,
                      "teammate", [512, 475, 538, 463, 477], 465),
    stun_sweep("aral_varya_stops_level_six_idris", ARAL, (23626, 23647), 1504, "Varya", 6,
               1500, "Idris", [512, 459, 472, 477], [477, 459, 459, 459, 459, 494, 512],
               {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 10., "z": 0.}, "enemy",
               origin=(-29.404804229736328, 8.1884126663208), talent_slot=0, talent_level=20, target_consumed_infusion=2007),
    stun_sweep("aral_varya_stops_alpha_twin_shooters", ARAL, (29771, 29786), 1504, "Varya", 6,
               1501, "Alpha", [512, 459, 472, 477], [505, 500, 502, 460, 460],
               {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 10., "z": 0.}, "enemy",
               origin=(-3.7215726375579834, 5.86883544921875), talent_slot=0, talent_level=20),
    stun_sweep("aral_varya_stops_alpha_after_battery", ARAL, (57029, 57044), 1504, "Varya", 9,
               1501, "Alpha", [512, 459, 472, 477, 465, 509, 474], [505, 500, 502, 460, 460, 539],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(-31.005537033081055, 5.049690246582031), talent_slot=0, talent_level=20, target_shroud_spent=True),
    stun_sweep("aral_varya_stops_alpha_full_mask", ARAL, (84295, 84310), 1504, "Varya", 11,
               1501, "Alpha", [512, 459, 472, 477, 465, 509, 474, 511, 459, 459], [505, 500, 502, 460, 460, 539, 482, 507, 479, 502, 469],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(33.506988525390625, 2.3612990379333496), talent_slot=0, talent_level=20, target_shroud_spent=True),
    respawn_run("aral_ylva_late_recharge", ARAL_8033, (29429, 29691), 1503, "Ylva", 7, "teammate"),
    respawn_run("aral_karas_late_recharge", ARAL_8454, (86718, 86941), 1504, "Karas", 12, "enemy"),
    respawn_run("aral_ringo_late_recharge", ARAL_8454, (90033, 90376), 1503, "Ringo", 12, "teammate"),
    respawn_run("aral_rona_late_recharge", ARAL_8454, (91469, 91950), 1501, "Hero016", 12, "teammate"),
    wave_credit("rise_solo_varya_level_two_lane_payout", RISE, 25436, 1518, "Varya", 2,
                "subject", 9615, "kill_lane_minion"),
    wave_credit("rise_solo_idris_siege_payout", RISE, 29155, 1522, "Idris", 2,
                "subject", 9705, "kill_siege_minion"),
    wave_credit("rise_solo_tony_ranged_payout", RISE, 42653, 1521, "Tony", 2,
                "subject", 9207, "kill_ranged_minion"),
    Slice("aral_lorelai_rediscovers_lance", ARAL, (80622, 80828), 1503,
          (MODIFY_VISIBILITY,), "aral", "Lorelai", 9, state(target_hero="Lance"),
          {"kind": "reenter_sight"}, 1, target=1505, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_lorelai_rediscovers_blackfeather", ARAL_8454, (31077, 32213), 1502,
          (MODIFY_VISIBILITY,), "aral", "Lorelai", 7, state(target_hero="Blackfeather"),
          {"kind": "reenter_sight"}, 1, target=1505, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_yates_rediscovers_ylva", ARAL_2BEC, (9042, 9193), 1504,
          (MODIFY_VISIBILITY,), "aral", "Yates", 4, state(target_hero="Ylva"),
          {"kind": "reenter_sight"}, 1, target=1505, target_opcodes=(MODIFY_VISIBILITY,)),
    anchored_cast("aral_varya_opening_arc_origin", ARAL, 10542, 1504, "Varya", 4, "enemy", 0, 3,
                  grants=(965,), double=True, talent_slot=0, talent_level=20),
    anchored_cast("aral_varya_overdrive_arc_origin", ARAL, 56836, 1504, "Varya", 9, "enemy", 0, 5,
                  grants=(965,), double=True, talent_slot=0, talent_level=20),
    anchored_cast("aral_reim_spire_origin", ARAL_8033, 3820, 1505, "Reim", 4, "teammate", 0, 3,
                  launch=86),
    anchored_cast("aral_celeste_star_origin", ARAL_8033, 4194, 1502, "Celeste", 4, "enemy", 0, 3),
    anchored_cast("aral_amael_kick_origin", ARAL_8033, 12490, 1504, "Amael", 5, "enemy", 1, 2),
    anchored_cast("aral_celeste_fourth_star_origin", ARAL_8033, 27756, 1502, "Celeste", 7, "enemy", 0, 4),
    anchored_cast("aral_celeste_collapse_origin", ARAL_8033, 33905, 1502, "Celeste", 8, "enemy", 1, 2),
    anchored_cast("aral_celeste_overdrive_star_origin", ARAL_8033, 39653, 1502, "Celeste", 9, "enemy", 0, 5),
    anchored_cast("aral_amael_first_kick_origin", ARAL_B98D, 7050, 1500, "Amael", 4, "teammate", 1, 1),
    anchored_cast("aral_inara_kick_origin", ARAL_B98D, 16706, 1503, "Inara", 6, "enemy", 1, 1),
    anchored_cast("aral_blackfeather_on_point_origin", ARAL_8454, 8628, 1505, "Blackfeather", 4, "enemy", 1, 1,
                  resource=STAMINA),
    anchored_cast("aral_karas_zephyr_origin", ARAL_8454, 9109, 1504, "Karas", 5, "enemy", 1, 3,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_lorelai_splash_origin", ARAL_8454, 12888, 1502, "Lorelai", 5, "subject", 1, 3),
    anchored_cast("aral_lorelai_fish_food_origin", ARAL_8454, 33339, 1502, "Lorelai", 7, "subject", 0, 2),
    anchored_cast("aral_karas_overdrive_zephyr_origin", ARAL_8454, 34052, 1504, "Karas", 8, "enemy", 1, 5,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_lorelai_fourth_splash_origin", ARAL_8454, 34429, 1502, "Lorelai", 7, "subject", 1, 4),
    anchored_cast("aral_karas_gust_origin", ARAL_8454, 42823, 1504, "Karas", 9, "enemy", 0, 2,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_karas_fourth_gust_origin", ARAL_8454, 64707, 1504, "Karas", 12, "enemy", 0, 4,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_magnus_missile_origin", ARAL_36D9, 8132, 1502, "Magnus", 4, "enemy", 0, 2),
    anchored_cast("aral_baptiste_third_mojo_origin", ARAL_36D9, 10616, 1500, "Baptiste", 5, "enemy", 0, 3),
    anchored_cast("aral_magnus_third_missile_origin", ARAL_36D9, 10680, 1502, "Magnus", 5, "enemy", 0, 3),
    anchored_cast("aral_magnus_pulse_origin", ARAL_36D9, 12175, 1502, "Magnus", 5, "enemy", 1, 2),
    anchored_cast("aral_varya_mid_arc_origin", ARAL_2BEC, 13948, 1502, "Varya", 5, "enemy", 0, 3,
                  grants=(965,), double=True, talent_slot=0, talent_level=1),
    anchored_cast("aral_skaarf_goop_origin", ARAL_2BEC, 21189, 1501, "Hero010", 6, "enemy", 1, 2),
    anchored_cast("aral_varya_late_arc_origin", ARAL_2BEC, 44921, 1502, "Varya", 8, "enemy", 0, 5,
                  grants=(965,), double=True, talent_slot=0, talent_level=1),
    anchored_cast("aral_gwen_buckshot_origin", ARAL_2F70, 5928, 1503, "Gwen", 4, "enemy", 0, 3,
                  talent_slot=0, talent_level=1),
    anchored_cast("aral_gwen_overdrive_buckshot_origin", ARAL_2F70, 41170, 1503, "Gwen", 8, "enemy", 0, 5,
                  talent_slot=0, talent_level=1),
    alpha_level(11863, 4),
    alpha_level(24861, 5),
    alpha_level(37454, 6),
    alpha_level(42921, 7),
    alpha_level(56256, 8),
    alpha_level(63377, 9),
    alpha_level(75672, 10),
    alpha_level(83244, 11),
    wave_credit("rise_solo_varya_level_two_lane_credit", RISE, 25959, 1518, "Varya", 2,
                "subject", 9534, "kill_lane_minion"),
    wave_credit("rise_solo_varya_level_two_ranged_credit", RISE, 27013, 1518, "Varya", 2,
                "subject", 9807, "kill_ranged_minion"),
    wave_credit("rise_solo_varya_level_two_siege_credit", RISE, 28511, 1518, "Varya", 2,
                "subject", 9704, "kill_siege_minion"),
    wave_credit("rise_solo_inara_level_two_lane_credit", RISE, 32397, 1515, "Inara", 2,
                "subject", 11670, "kill_lane_minion"),
    wave_credit("rise_solo_baron_level_two_lane_credit", RISE, 39249, 1523, "Baron", 2,
                "subject", 11675, "kill_lane_minion"),
    shared_wave("aral_lyra_lance_tank_split", ARAL, (92562, 92574), 1502, "Lyra", 12, "enemy",
                15111, "kill_tank_minion", ((1504, "Varya"), (1505, "Lance")), (1505, 1504)),
    shared_wave("aral_alpha_idris_tank_split", ARAL, (8723, 8733), 1501, "Alpha", 4, "teammate",
                4590, "kill_tank_minion", ((1500, "Idris"),), (1500,)),
    shared_wave("aral_alpha_idris_ranged_split", ARAL, (9535, 9545), 1501, "Alpha", 4, "teammate",
                4638, "kill_ranged_minion", ((1500, "Idris"),), (1500,)),
    shared_wave("aral_varya_lance_tank_split", ARAL, (22309, 22320), 1504, "Varya", 6, "enemy",
                6139, "kill_tank_minion", ((1502, "Lyra"), (1505, "Lance")), (1505,)),
    Slice("aral_kinetic_tracks_amael", ARAL_8033, (36227, 39346), 1501,
          (MODIFY_VISIBILITY,), "aral", "Kinetic", 6, state(target_hero="Amael"),
          {"kind": "reenter_sight"}, 1, target=1504, target_opcodes=(MODIFY_VISIBILITY,)),
    shared_wave("aral_caine_amael_tank_split", ARAL_8033, (26521, 26533), 1500, "Caine", 7, "enemy",
                7187, "kill_tank_minion", ((1502, "Celeste"), (1504, "Amael")), (1502, 1504)),
    shared_wave("aral_ylva_reim_ranged_split", ARAL_8033, (8778, 8788), 1503, "Ylva", 4, "teammate",
                4311, "kill_ranged_minion", ((1505, "Reim"),), (1505,), hp=20.),
    shared_wave("aral_celeste_amael_lead_split", ARAL_8033, (17217, 17228), 1502, "Celeste", 6, "enemy",
                5821, "kill_lead_minion", ((1500, "Caine"), (1504, "Amael")), (1500,)),
    shared_wave("aral_caine_amael_lead_split", ARAL_8033, (20887, 20898), 1500, "Caine", 6, "enemy",
                6260, "kill_lead_minion", ((1502, "Celeste"), (1504, "Amael")), (1504,)),
    shared_wave("aral_celeste_amael_tank_split", ARAL_8033, (20962, 20973), 1502, "Celeste", 6, "enemy",
                6247, "kill_tank_minion", ((1500, "Caine"), (1504, "Amael")), (1504,)),
    shared_wave("aral_ringo_lance_tank_split", ARAL_B98D, (17141, 17151), 1505, "Ringo", 6, "enemy",
                6413, "kill_tank_minion", ((1501, "Lance"),), (1501,)),
    shared_wave("aral_inara_lance_tank_split", ARAL_B98D, (27381, 27391), 1503, "Inara", 7, "enemy",
                7765, "kill_tank_minion", ((1501, "Lance"),), (1501,)),
    Slice("aral_lorelai_tracks_ardan", ARAL_8454, (80716, 82962), 1502,
          (MODIFY_VISIBILITY,), "aral", "Lorelai", 11, state(target_hero="Ardan"),
          {"kind": "reenter_sight"}, 1, target=1500, target_opcodes=(MODIFY_VISIBILITY,)),
    shared_wave("aral_ringo_lorelai_tank_split", ARAL_8454, (38738, 38750), 1503, "Ringo", 8, "teammate",
                6860, "kill_tank_minion", ((1501, "Hero016"), (1502, "Lorelai")), (1501, 1502)),
    shared_wave("aral_ardan_karas_lead_split", ARAL_8454, (6142, 6152), 1500, "Ardan", 4, "enemy",
                3592, "kill_lead_minion", ((1504, "Karas"),), (1504,)),
    shared_wave("aral_ringo_hero016_tank_split", ARAL_8454, (12393, 12403), 1503, "Ringo", 5, "teammate",
                4438, "kill_tank_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_ringo_hero016_lead_split", ARAL_8454, (13177, 13187), 1503, "Ringo", 5, "teammate",
                4488, "kill_lead_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_blackfeather_ardan_tank_split", ARAL_8454, (16041, 16051), 1505, "Blackfeather", 5, "enemy",
                4439, "kill_tank_minion", ((1500, "Ardan"),), (1500,)),
    shared_wave("aral_vox_magnus_tank_split", ARAL_36D9, (16365, 16377), 1503, "Vox", 6, "enemy",
                7454, "kill_tank_minion", ((1500, "Baptiste"), (1502, "Magnus")), (1502, 1500)),
    shared_wave("aral_vox_magnus_lead_split", ARAL_36D9, (16694, 16706), 1503, "Vox", 6, "enemy",
                7500, "kill_lead_minion", ((1500, "Baptiste"), (1502, "Magnus")), (1500, 1502)),
    shared_wave("aral_vox_magnus_ranged_split", ARAL_36D9, (19879, 19890), 1503, "Vox", 6, "enemy",
                8538, "kill_ranged_minion", ((1500, "Baptiste"), (1502, "Magnus")), (1500,)),
    shared_wave("aral_vox_baptiste_tank_split", ARAL_36D9, (13339, 13348), 1503, "Vox", 5, "enemy",
                6361, "kill_tank_minion", ((1500, "Baptiste"),), ()),
    Slice("aral_yates_tracks_ylva", ARAL_2BEC, (38620, 39368), 1504,
          (MODIFY_VISIBILITY,), "aral", "Yates", 7, state(target_hero="Ylva"),
          {"kind": "reenter_sight"}, 1, target=1505, target_opcodes=(MODIFY_VISIBILITY,)),
    shared_wave("aral_varya_ylva_tank_split", ARAL_2BEC, (42485, 42497), 1502, "Varya", 7, "enemy",
                10074, "kill_tank_minion", ((1501, "Hero010"), (1505, "Ylva")), (1501, 1505)),
    shared_wave("aral_ylva_varya_lead_split", ARAL_2BEC, (46015, 46027), 1505, "Ylva", 8, "enemy",
                10991, "kill_lead_minion", ((1501, "Hero010"), (1502, "Varya")), (1502, 1501)),
    shared_wave("aral_ylva_hero010_tank_split", ARAL_2BEC, (3817, 3827), 1505, "Ylva", 4, "enemy",
                3363, "kill_tank_minion", ((1501, "Hero010"),), (1501,)),
    shared_wave("aral_ylva_varya_tank_split", ARAL_2BEC, (11782, 11792), 1505, "Ylva", 5, "enemy",
                4398, "kill_tank_minion", ((1502, "Varya"),), (1502,)),
    shared_wave("aral_varya_hero010_tank_split", ARAL_2BEC, (28780, 28790), 1502, "Varya", 6, "enemy",
                7329, "kill_tank_minion", ((1501, "Hero010"),), (1501,)),
    shared_wave("aral_gwen_ylva_tank_split", ARAL_2F70, (10399, 10409), 1503, "Gwen", 4, "enemy",
                5022, "kill_tank_minion", ((1504, "Ylva"),), (1504,)),
    shared_wave("aral_blackfeather_ylva_ranged_split", ARAL_2F70, (14174, 14185), 1501, "Blackfeather", 5, "enemy",
                5792, "kill_ranged_minion", ((1503, "Gwen"), (1504, "Ylva")), (1504,)),
    shared_wave("aral_ylva_gwen_lead_split", ARAL_2F70, (25534, 25545), 1504, "Ylva", 6, "enemy",
                8052, "kill_lead_minion", ((1501, "Blackfeather"), (1503, "Gwen")), (1503,)),
    shared_wave("aral_ylva_blackfeather_lead_split", ARAL_2F70, (35186, 35196), 1504, "Ylva", 7, "enemy",
                9908, "kill_lead_minion", ((1501, "Blackfeather"),), (1501,)),
    shared_wave("aral_gwen_blackfeather_tank_split", ARAL_2F70, (40582, 40592), 1503, "Gwen", 7, "enemy",
                11332, "kill_tank_minion", ((1501, "Blackfeather"),), (1501,)),
    stun_sweep("aral_varya_stuns_idris_27920", ARAL, (27920, 27941), 1504, "Varya", 6,
               1500, "Idris", [512, 459, 472, 477], [477, 459, 459, 459, 459, 494, 512],
               {"kind": "cast_point_ability", "slot": 0, "rank": 3, "x": 10., "z": 0.}, "enemy",
               origin=(0.27366819977760315, 2.8668508529663086), talent_slot=0, talent_level=20, target_consumed_infusion=2007),
    stun_sweep("aral_varya_stuns_idris_49534", ARAL, (49534, 49555), 1504, "Varya", 8,
               1500, "Idris", [512, 459, 472, 477, 465, 509, 474], [477, 459, 459, 459, 459, 494, 512, 509, 478, 501],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(15.971471786499023, 7.334879398345947), talent_slot=0, talent_level=20, target_consumed_infusion=2007),
    component_upgrade("aral_idris_shroud", ARAL, (56319, 56326), 1500, "Idris", 9,
                      "teammate", [477, 459, 459, 459, 459, 494, 512], 539, (341,),
                      infusion_before_upgrade=(5, 2007), purchases_after_infusion=[509, 478, 501]),
    stun_sweep("aral_varya_stuns_alpha_58110", ARAL, (58110, 58125), 1504, "Varya", 9,
               1501, "Alpha", [512, 459, 472, 477, 465, 509, 474], [505, 500, 502, 460, 460, 539],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(-22.115041732788086, 4.467182636260986), talent_slot=0, talent_level=20, target_shroud_spent=True),
    component_upgrade("aral_idris_eclipse_prism", ARAL, (62101, 62106), 1500, "Idris", 10,
                      "teammate", [477, 459, 459, 459, 459, 494, 512], 462,
                      infusion_before_upgrade=(5, 2007), purchases_after_infusion=[509, 478, 501, 539, 511]),
    stun_sweep("aral_varya_stuns_alpha_89381", ARAL, (89381, 89396), 1504, "Varya", 11,
               1501, "Alpha", [512, 459, 472, 477, 465, 509, 474, 511, 459, 459], [505, 500, 502, 460, 460, 539, 482, 507, 479, 502, 469],
               {"kind": "cast_point_ability", "slot": 0, "rank": 5, "x": 10., "z": 0.}, "enemy",
               origin=(7.693758964538574, 0.7993526458740234), talent_slot=0, talent_level=20, target_shroud_spent=True),
    flask_pulses("aral_amael_flask_at_7", ARAL_8033, (31673, 31821), 1504, "Amael", 7, "enemy",
                 [502, 518, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495, 495], check_activation=True)._replace(check_resource_mode=True),
    flask_pulses("aral_ringo_flask_at_12", ARAL_8454, (100148, 100345), 1503, "Ringo", 12, "teammate",
                 [490, 459, 459, 465, 465, 463, 494, 499, 522, 494, 485, 500, 493, 539, 520, 493], check_activation=True)._replace(check_resource_mode=True),
    wave_credit("rise_solo_inara_siege_17639", RISE, 17639, 1515, "Inara", 1,
                "subject", 8468, "kill_siege_minion"),
    wave_credit("rise_solo_inara_lane_33292", RISE, 33292, 1515, "Inara", 2,
                "subject", 11579, "kill_lane_minion"),
    wave_credit("rise_solo_varya_lane_33658", RISE, 33658, 1518, "Varya", 2,
                "subject", 11672, "kill_lane_minion"),
    wave_credit("rise_solo_inara_lane_42169", RISE, 42169, 1515, "Inara", 2,
                "subject", 13885, "kill_lane_minion"),
    rank_up("aral_caine_8033_level_7_a", ARAL_8033, (24749, 25120), 1500, "Caine",
            6, "enemy", [3, 2, 1], 0),
    rank_up("aral_caine_8033_level_8_a", ARAL_8033, (31623, 31882), 1500, "Caine",
            7, "enemy", [4, 2, 1], 0),
    rank_up("aral_ylva_8033_level_7_a", ARAL_8033, (25498, 25514), 1503, "Ylva",
            6, "teammate", [3, 2, 1], 0),
    rank_up("aral_amael_8033_level_9_c", ARAL_8033, (45038, 45241), 1504, "Amael",
            8, "enemy", [5, 2, 1], 2),
    rank_up("aral_ardan_8454_level_10_a", ARAL_8454, (45580, 45692), 1500, "Ardan",
            9, "enemy", [2, 5, 2], 0),
    rank_up("aral_ardan_8454_level_11_a", ARAL_8454, (57907, 58328), 1500, "Ardan",
            10, "enemy", [3, 5, 2], 0),
    rank_up("aral_hero016_8454_level_8_b", ARAL_8454, (30053, 30196), 1501, "Hero016",
            7, "teammate", [2, 4, 1], 1),
    rank_up("aral_hero016_8454_level_9_c", ARAL_8454, (39177, 39486), 1501, "Hero016",
            8, "teammate", [2, 5, 1], 2),
    rank_up("aral_hero016_8454_level_12_c", ARAL_8454, (59447, 59558), 1501, "Hero016",
            11, "teammate", [4, 5, 2], 2),
    rank_up("aral_lorelai_8454_level_7_b", ARAL_8454, (30881, 31198), 1502, "Lorelai",
            6, "subject", [2, 3, 1], 1),
    rank_up("aral_ringo_8454_level_12_c", ARAL_8454, (64314, 64537), 1503, "Ringo",
            11, "teammate", [5, 4, 2], 2),
    rank_up("aral_caine_2bec_level_9_b", ARAL_2BEC, (36316, 36513), 1503, "Caine",
            8, "teammate", [5, 3, 0], 1),
    rank_up("aral_ylva_2bec_level_8_b", ARAL_2BEC, (38997, 39295), 1505, "Ylva",
            7, "enemy", [4, 2, 1], 1),
    anchored_cast("aral_celeste_a_rank_3_at_20215", ARAL_8033, 20215, 1502, "Celeste", 6, "enemy", 0, 3),
    anchored_cast("aral_amael_b_rank_2_at_15036", ARAL_8033, 15036, 1504, "Amael", 5, "enemy", 1, 2),
    anchored_cast("aral_reim_a_rank_3_at_12201", ARAL_8033, 12201, 1505, "Reim", 5, "teammate", 0, 3,
                  launch=86),
    anchored_cast("aral_amael_b_rank_1_at_20919", ARAL_B98D, 20919, 1500, "Amael", 6, "teammate", 1, 1),
    anchored_cast("aral_lorelai_b_rank_3_at_24589", ARAL_8454, 24589, 1502, "Lorelai", 6, "subject", 1, 3),
    anchored_cast("aral_blackfeather_b_rank_2_at_16356", ARAL_8454, 16356, 1505, "Blackfeather", 5, "enemy", 1, 2,
                  resource=STAMINA),
    anchored_cast("aral_karas_a_rank_4_at_87276", ARAL_8454, 87276, 1504, "Karas", 12, "enemy", 0, 4,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_baptiste_a_rank_2_at_6592", ARAL_36D9, 6592, 1500, "Baptiste", 4, "enemy", 0, 2),
    anchored_cast("aral_baptiste_a_rank_4_at_21288", ARAL_36D9, 21288, 1500, "Baptiste", 7, "enemy", 0, 4),
    anchored_cast("aral_magnus_b_rank_2_at_14660", ARAL_36D9, 14660, 1502, "Magnus", 6, "enemy", 1, 2),
    anchored_cast("aral_magnus_a_rank_3_at_15111", ARAL_36D9, 15111, 1502, "Magnus", 6, "enemy", 0, 3),
    anchored_cast("aral_hero010_b_rank_2_at_39200", ARAL_2BEC, 39200, 1501, "Hero010", 8, "enemy", 1, 2),
    anchored_cast("aral_hero010_b_rank_4_at_53834", ARAL_2BEC, 53834, 1501, "Hero010", 10, "enemy", 1, 4),
    anchored_cast("aral_varya_a_rank_3_at_29291", ARAL_2BEC, 29291, 1502, "Varya", 6, "enemy", 0, 3,
                  grants=(965,), double=True, talent_slot=0, talent_level=1),
    anchored_cast("aral_gwen_c_rank_1_at_42236", ARAL_2F70, 42236, 1503, "Gwen", 8, "enemy", 2, 1),
    anchored_cast("aral_gwen_a_rank_3_at_11483", ARAL_2F70, 11483, 1503, "Gwen", 5, "enemy", 0, 3,
                  talent_slot=0, talent_level=1),
    shared_wave("aral_lyra_tank_assist_24724", ARAL, (24724, 24734), 1502, "Lyra", 6, "enemy",
                6489, "kill_tank_minion", ((1504, "Varya"), (1505, "Lance")), ()),
    shared_wave("aral_lyra_tank_assist_70766", ARAL, (70766, 70777), 1502, "Lyra", 10, "enemy",
                12434, "kill_tank_minion", ((1504, "Varya"), (1505, "Lance")), (1505,)),
    shared_wave("aral_lyra_lead_assist_71194", ARAL, (71194, 71205), 1502, "Lyra", 10, "enemy",
                12442, "kill_lead_minion", ((1504, "Varya"), (1505, "Lance")), (1505,)),
    shared_wave("aral_lyra_ranged_assist_71536", ARAL, (71536, 71546), 1502, "Lyra", 10, "enemy",
                12449, "kill_ranged_minion", ((1504, "Varya"), (1505, "Lance")), ()),
    shared_wave("aral_varya_tank_assist_94969", ARAL, (94969, 94980), 1504, "Varya", 12, "enemy",
                15790, "kill_tank_minion", ((1502, "Lyra"), (1505, "Lance")), (1502,)),
    shared_wave("aral_celeste_ranged_assist_16982", ARAL_8033, (16982, 16992), 1502, "Celeste", 6, "enemy",
                5870, "kill_ranged_minion", ((1500, "Caine"), (1504, "Amael")), ()),
    shared_wave("aral_celeste_tank_assist_20353", ARAL_8033, (20353, 20364), 1502, "Celeste", 6, "enemy",
                6237, "kill_tank_minion", ((1500, "Caine"), (1504, "Amael")), (1500,)),
    shared_wave("aral_caine_tank_assist_24304", ARAL_8033, (24304, 24315), 1500, "Caine", 6, "enemy",
                6688, "kill_tank_minion", ((1502, "Celeste"), (1504, "Amael")), (1502,)),
    shared_wave("aral_caine_lead_assist_24593", ARAL_8033, (24593, 24604), 1500, "Caine", 6, "enemy",
                6698, "kill_lead_minion", ((1502, "Celeste"), (1504, "Amael")), (1502,)),
    shared_wave("aral_celeste_lead_assist_26602", ARAL_8033, (26602, 26612), 1502, "Celeste", 7, "enemy",
                7198, "kill_lead_minion", ((1500, "Caine"), (1504, "Amael")), ()),
    shared_wave("aral_lance_tank_assist_17039", ARAL_B98D, (17039, 17049), 1501, "Lance", 6, "enemy",
                6373, "kill_tank_minion", ((1505, "Ringo"),), (1505,)),
    shared_wave("aral_inara_tank_assist_27371", ARAL_B98D, (27371, 27380), 1503, "Inara", 7, "enemy",
                7814, "kill_tank_minion", ((1501, "Lance"),), ()),
    shared_wave("aral_lance_ranged_assist_28903", ARAL_B98D, (28903, 28913), 1501, "Lance", 7, "enemy",
                8610, "kill_ranged_minion", ((1503, "Inara"),), (1503,)),
    shared_wave("aral_lance_tank_assist_29247", ARAL_B98D, (29247, 29257), 1501, "Lance", 7, "enemy",
                8493, "kill_tank_minion", ((1503, "Inara"),), (1503,)),
    shared_wave("aral_karas_tank_assist_8870", ARAL_8454, (8870, 8882), 1504, "Karas", 5, "enemy",
                4107, "kill_tank_minion", ((1500, "Ardan"), (1505, "Blackfeather")), (1505, 1500)),
    shared_wave("aral_ringo_tank_assist_10198", ARAL_8454, (10198, 10209), 1503, "Ringo", 5, "teammate",
                4106, "kill_tank_minion", ((1501, "Hero016"), (1502, "Lorelai")), (1501,)),
    shared_wave("aral_blackfeather_tank_assist_17277", ARAL_8454, (17277, 17288), 1505, "Blackfeather", 6, "enemy",
                4975, "kill_tank_minion", ((1500, "Ardan"), (1504, "Karas")), (1500,)),
    shared_wave("aral_ringo_ranged_assist_21469", ARAL_8454, (21469, 21479), 1503, "Ringo", 7, "teammate",
                5577, "kill_ranged_minion", ((1501, "Hero016"), (1502, "Lorelai")), ()),
    shared_wave("aral_karas_ranged_assist_41845", ARAL_8454, (41845, 41855), 1504, "Karas", 9, "enemy",
                7320, "kill_ranged_minion", ((1500, "Ardan"),), (1500,)),
    shared_wave("aral_vox_tank_assist_8000", ARAL_36D9, (8000, 8011), 1503, "Vox", 4, "enemy",
                4633, "kill_tank_minion", ((1500, "Baptiste"), (1502, "Magnus")), (1502,)),
    shared_wave("aral_vox_lead_assist_20275", ARAL_36D9, (20275, 20285), 1503, "Vox", 6, "enemy",
                8495, "kill_lead_minion", ((1500, "Baptiste"), (1502, "Magnus")), ()),
    shared_wave("aral_varya_ranged_assist_12833", ARAL_2BEC, (12833, 12843), 1502, "Varya", 5, "enemy",
                4531, "kill_ranged_minion", ((1501, "Hero010"), (1505, "Ylva")), ()),
    shared_wave("aral_ylva_ranged_assist_22445", ARAL_2BEC, (22445, 22455), 1505, "Ylva", 6, "enemy",
                5728, "kill_ranged_minion", ((1501, "Hero010"),), (1501,)),
    shared_wave("aral_hero010_lead_assist_22927", ARAL_2BEC, (22927, 22937), 1501, "Hero010", 6, "enemy",
                5699, "kill_lead_minion", ((1505, "Ylva"),), (1505,)),
    shared_wave("aral_varya_ranged_assist_30240", ARAL_2BEC, (30240, 30250), 1502, "Varya", 7, "enemy",
                7464, "kill_ranged_minion", ((1501, "Hero010"),), (1501,)),
    shared_wave("aral_ylva_tank_assist_42272", ARAL_2BEC, (42272, 42282), 1505, "Ylva", 8, "enemy",
                9985, "kill_tank_minion", ((1501, "Hero010"), (1502, "Varya")), ()),
    shared_wave("aral_ylva_tank_assist_45865", ARAL_2BEC, (45865, 45876), 1505, "Ylva", 8, "enemy",
                10947, "kill_tank_minion", ((1501, "Hero010"), (1502, "Varya")), (1502,)),
    shared_wave("aral_ylva_lead_assist_13827", ARAL_2F70, (13827, 13836), 1504, "Ylva", 5, "enemy",
                5772, "kill_lead_minion", ((1501, "Blackfeather"),), ()),
    shared_wave("aral_blackfeather_ranged_assist_35083", ARAL_2F70, (35083, 35092), 1501, "Blackfeather", 8, "enemy",
                9936, "kill_ranged_minion", ((1504, "Ylva"),), ()),
    shared_wave("aral_blackfeather_tank_assist_36787", ARAL_2F70, (36787, 36796), 1501, "Blackfeather", 8, "enemy",
                10453, "kill_tank_minion", ((1504, "Ylva"),), ()),
    shared_wave("aral_gwen_tank_assist_40981", ARAL_2F70, (40981, 40990), 1503, "Gwen", 8, "enemy",
                11223, "kill_tank_minion", ((1501, "Blackfeather"),), ()),
    shop_receipt("aral_karas_receipt_496", ARAL_8454, (70244, 70252), 1504, "Karas", 12,
                 "enemy", [459, 460, 477, 463, 509, 467, 485, 523, 512, 462, 465], 496, (319, 320)),
    shop_receipt("aral_caine_receipt_491", ARAL_8033, (45125, 45131), 1500, "Caine", 9,
                 "enemy", [477, 505, 499, 473, 479], 491, ()),
    shop_receipt("aral_skye_receipt_538", ARAL_2F70, (11407, 11411), 1502, "Skye", 5,
                 "teammate", [512, 475], 538, ()),
    shop_receipt("aral_ylva_receipt_486", ARAL_2BEC, (30170, 30176), 1505, "Ylva", 7,
                 "enemy", [512, 462, 472, 522, 478], 486, (321,)),
    shop_receipt("aral_idris_receipt_501", ARAL, (35176, 35181), 1500, "Idris", 7,
                 "teammate", [477, 459, 459, 459, 459, 494, 512], 501, (),
                 infusion_before_upgrade=(5, 2007), purchases_after_infusion=[509, 478]),
    Slice("aral_lorelai_reacquires_lyra_17135", ARAL, (17135, 19778), 1503,
          (MODIFY_VISIBILITY,), "aral", "Lorelai", 5, state(target_hero="Lyra"),
          {"kind": "reenter_sight"}, 1, target=1502, target_opcodes=(MODIFY_VISIBILITY,)),
    Slice("aral_yates_reacquires_ylva_10909", ARAL_2BEC, (10909, 11503), 1504,
          (MODIFY_VISIBILITY,), "aral", "Yates", 5, state(target_hero="Ylva"),
          {"kind": "reenter_sight"}, 1, target=1505, target_opcodes=(MODIFY_VISIBILITY,)),
    flask_barrier("aral_alpha_flask_barrier_10368", ARAL, 10368, 1501, "Alpha", 4,
                  "teammate", [505, 500]),
    flask_barrier("aral_alpha_flask_barrier_44666", ARAL, 44666, 1501, "Alpha", 8,
                  "teammate", [505, 500, 502, 460, 460, 539]),
    flask_barrier("aral_alpha_flask_barrier_78505", ARAL, 78505, 1501, "Alpha", 11,
                  "teammate", [505, 500, 502, 460, 460, 539, 482, 507, 479, 502, 469]),
    flask_barrier("aral_ylva_flask_barrier_31418", ARAL_8033, 31418, 1503, "Ylva", 7,
                  "teammate", [505, 500, 460, 463]),
    flask_barrier("aral_inara_flask_barrier_28513", ARAL_B98D, 28513, 1503, "Inara", 7,
                  "enemy", [490, 459, 459]),
    component_upgrade("aral_amael_vamp_controllers", ARAL_B98D, (19280, 19292), 1500, "Amael", 6,
                      "teammate", [458, 499, 460, 477, 467, 504, 505], 500, (326, 325, 327, 329), cancel=True),
    component_upgrade("aral_ardan_fountain_controller", ARAL_8454, (47992, 48006), 1500, "Ardan", 10,
                      "enemy", [458, 458, 504, 501, 469, 464, 482], 487, (300,), cancel=True),
    component_upgrade("aral_ardan_war_treads_controllers", ARAL_8454, (82223, 82233), 1500, "Ardan", 12,
                      "enemy", [458, 458, 504, 501, 469, 464, 482, 487, 478, 485, 501, 488, 539],
                      497, (275, 273), cancel=True),
    anchored_cast("aral_lance_wall_9517", ARAL, 9517, 1505, "Lance", 4, "enemy", 1, 3, resource=STAMINA),
    anchored_cast("aral_lance_impale_14866", ARAL, 14866, 1505, "Lance", 5, "enemy", 0, 2, resource=STAMINA),
    anchored_cast("aral_lance_wall_9455", ARAL_B98D, 9455, 1501, "Lance", 5, "enemy", 1, 2, resource=STAMINA),
    anchored_cast("aral_lance_impale_11138", ARAL_B98D, 11138, 1501, "Lance", 5, "enemy", 0, 3, resource=STAMINA),
    anchored_cast("aral_blackfeather_miss_9218", ARAL_2F70, 9218, 1501, "Blackfeather", 4, "enemy", 1, 3,
                  resource=STAMINA),
    anchored_cast("aral_blackfeather_miss_39298", ARAL_2F70, 39298, 1501, "Blackfeather", 8, "enemy", 1, 5,
                  resource=STAMINA),
    wave_credit("rise_solo_tony_bear_payout_17871", RISE, 17871, 1521, "Tony", 1, "subject", 9201, "kill_big_bear"),
    shared_wave("rise_solo_skye_alpha_ranged_25679", RISE, (25679, 25689), 1519, "Skye", 2, "subject",
                9910, "kill_ranged_minion", ((1520, "Alpha"),), ()),
    shared_wave("rise_solo_skye_alpha_ranged_27114", RISE, (27114, 27124), 1519, "Skye", 2, "subject",
                9809, "kill_ranged_minion", ((1520, "Alpha"),), ()),
    anchored_cast("aral_varya_a_origin_12227", ARAL, 12227, 1504, "Varya", 4, "enemy", 0, 3,
                  grants=(965,), double=True, talent_slot=0, talent_level=20),
    anchored_cast("aral_varya_a_origin_25045", ARAL, 25045, 1504, "Varya", 6, "enemy", 0, 3,
                  grants=(965,), double=True, talent_slot=0, talent_level=20),
    anchored_cast("aral_varya_a_origin_33838", ARAL, 33838, 1504, "Varya", 7, "enemy", 0, 4,
                  grants=(965,), double=True, talent_slot=0, talent_level=20),
    anchored_cast("aral_varya_a_origin_95039", ARAL, 95039, 1504, "Varya", 12, "enemy", 0, 5,
                  grants=(965,), double=True, talent_slot=0, talent_level=20),
    anchored_cast("aral_lance_b_origin_11293", ARAL, 11293, 1505, "Lance", 4, "enemy", 1, 3,
                  resource=STAMINA),
    anchored_cast("aral_lance_a_origin_29204", ARAL, 29204, 1505, "Lance", 6, "enemy", 0, 2,
                  resource=STAMINA),
    anchored_cast("aral_lance_b_origin_53712", ARAL, 53712, 1505, "Lance", 9, "enemy", 1, 5,
                  resource=STAMINA),
    anchored_cast("aral_lance_a_origin_70419", ARAL, 70419, 1505, "Lance", 10, "enemy", 0, 3,
                  resource=STAMINA),
    anchored_cast("aral_lance_a_origin_86863", ARAL, 86863, 1505, "Lance", 11, "enemy", 0, 4,
                  resource=STAMINA),
    anchored_cast("aral_lance_a_origin_90185", ARAL, 90185, 1505, "Lance", 11, "enemy", 0, 4,
                  resource=STAMINA),
    anchored_cast("aral_lance_b_origin_92871", ARAL, 92871, 1505, "Lance", 12, "enemy", 1, 5,
                  resource=STAMINA),
    anchored_cast("aral_lance_b_origin_94210", ARAL, 94210, 1505, "Lance", 12, "enemy", 1, 5,
                  resource=STAMINA),
    anchored_cast("aral_lance_b_origin_98309", ARAL, 98309, 1505, "Lance", 12, "enemy", 1, 5,
                  resource=STAMINA),
    rank_up("aral_caine_level_5_at_11167", ARAL_8033, (11167, 12234), 1500, "Caine",
            4, "enemy", [3, 1, 0], 1),
    anchored_cast("aral_celeste_b_origin_3839", ARAL_8033, 3839, 1502, "Celeste", 4, "enemy", 1, 1),
    anchored_cast("aral_celeste_a_origin_22889", ARAL_8033, 22889, 1502, "Celeste", 6, "enemy", 0, 3),
    anchored_cast("aral_celeste_a_origin_24371", ARAL_8033, 24371, 1502, "Celeste", 7, "enemy", 0, 3),
    anchored_cast("aral_celeste_a_origin_30540", ARAL_8033, 30540, 1502, "Celeste", 7, "enemy", 0, 4),
    anchored_cast("aral_celeste_a_origin_31211", ARAL_8033, 31211, 1502, "Celeste", 8, "enemy", 0, 4),
    anchored_cast("aral_amael_b_origin_22528", ARAL_8033, 22528, 1504, "Amael", 6, "enemy", 1, 2),
    anchored_cast("aral_lance_b_origin_11500", ARAL_B98D, 11500, 1501, "Lance", 5, "enemy", 1, 2,
                  resource=STAMINA),
    anchored_cast("aral_lance_a_origin_13000", ARAL_B98D, 13000, 1501, "Lance", 5, "enemy", 0, 3,
                  resource=STAMINA),
    anchored_cast("aral_lance_b_origin_14190", ARAL_B98D, 14190, 1501, "Lance", 5, "enemy", 1, 2,
                  resource=STAMINA),
    anchored_cast("aral_lance_a_origin_17887", ARAL_B98D, 17887, 1501, "Lance", 6, "enemy", 0, 3,
                  resource=STAMINA),
    anchored_cast("aral_lance_b_origin_18169", ARAL_B98D, 18169, 1501, "Lance", 6, "enemy", 1, 2,
                  resource=STAMINA),
    anchored_cast("aral_lance_a_origin_26862", ARAL_B98D, 26862, 1501, "Lance", 7, "enemy", 0, 4,
                  resource=STAMINA),
    anchored_cast("aral_lance_b_origin_27456", ARAL_B98D, 27456, 1501, "Lance", 7, "enemy", 1, 2,
                  resource=STAMINA),
    rank_up("aral_lorelai_level_6_at_20836", ARAL_8454, (20836, 21677), 1502, "Lorelai",
            5, "subject", [2, 3, 0], 2),
    anchored_cast("aral_lorelai_a_origin_23760", ARAL_8454, 23760, 1502, "Lorelai", 6, "subject", 0, 2),
    anchored_cast("aral_lorelai_a_origin_64758", ARAL_8454, 64758, 1502, "Lorelai", 9, "subject", 0, 2),
    anchored_cast("aral_lorelai_b_origin_70944", ARAL_8454, 70944, 1502, "Lorelai", 10, "subject", 1, 4),
    anchored_cast("aral_karas_b_origin_11152", ARAL_8454, 11152, 1504, "Karas", 5, "enemy", 1, 3,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_karas_b_origin_45859", ARAL_8454, 45859, 1504, "Karas", 9, "enemy", 1, 5,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_karas_b_origin_61648", ARAL_8454, 61648, 1504, "Karas", 12, "enemy", 1, 5,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_karas_a_origin_88410", ARAL_8454, 88410, 1504, "Karas", 12, "enemy", 0, 4,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_karas_a_origin_89428", ARAL_8454, 89428, 1504, "Karas", 12, "enemy", 0, 4,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_karas_a_origin_90832", ARAL_8454, 90832, 1504, "Karas", 12, "enemy", 0, 4,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_karas_b_origin_98920", ARAL_8454, 98920, 1504, "Karas", 12, "enemy", 1, 5,
                  grants=(1346,), talent_slot=2),
    anchored_cast("aral_baptiste_a_origin_7316", ARAL_36D9, 7316, 1500, "Baptiste", 4, "enemy", 0, 2),
    anchored_cast("aral_baptiste_a_origin_12190", ARAL_36D9, 12190, 1500, "Baptiste", 5, "enemy", 0, 3),
    anchored_cast("aral_baptiste_a_origin_12774", ARAL_36D9, 12774, 1500, "Baptiste", 5, "enemy", 0, 3),
    anchored_cast("aral_baptiste_a_origin_15535", ARAL_36D9, 15535, 1500, "Baptiste", 6, "enemy", 0, 3),
    anchored_cast("aral_baptiste_a_origin_17907", ARAL_36D9, 17907, 1500, "Baptiste", 6, "enemy", 0, 3),
    anchored_cast("aral_baptiste_a_origin_20019", ARAL_36D9, 20019, 1500, "Baptiste", 6, "enemy", 0, 3),
    anchored_cast("aral_baptiste_a_origin_20652", ARAL_36D9, 20652, 1500, "Baptiste", 6, "enemy", 0, 3),
    anchored_cast("aral_baptiste_a_origin_22098", ARAL_36D9, 22098, 1500, "Baptiste", 7, "enemy", 0, 4),
    anchored_cast("aral_magnus_a_origin_17249", ARAL_36D9, 17249, 1502, "Magnus", 6, "enemy", 0, 3),
    anchored_cast("aral_magnus_b_origin_17631", ARAL_36D9, 17631, 1502, "Magnus", 6, "enemy", 1, 2),
    anchored_cast("aral_magnus_a_origin_18222", ARAL_36D9, 18222, 1502, "Magnus", 6, "enemy", 0, 3),
    anchored_cast("aral_magnus_a_origin_19531", ARAL_36D9, 19531, 1502, "Magnus", 6, "enemy", 0, 3),
    anchored_cast("aral_magnus_b_origin_19909", ARAL_36D9, 19909, 1502, "Magnus", 6, "enemy", 1, 2),
    anchored_cast("aral_magnus_a_origin_21252", ARAL_36D9, 21252, 1502, "Magnus", 6, "enemy", 0, 3),
    rank_up("aral_saw_level_6_at_19133", ARAL_36D9, (19133, 20252), 1505, "SAW",
            5, "teammate", [3, 2, 0], 2),
    anchored_cast("aral_varya_a_origin_51083", ARAL_2BEC, 51083, 1502, "Varya", 8, "enemy", 0, 5,
                  grants=(965,), double=True, talent_slot=0, talent_level=1),
    rank_up("aral_caine_level_8_at_29478", ARAL_2BEC, (29478, 30062), 1503, "Caine",
            7, "teammate", [4, 3, 0], 0),
    anchored_cast("aral_blackfeather_b_origin_15945", ARAL_2F70, 15945, 1501, "Blackfeather", 5, "enemy", 1, 3,
                  resource=STAMINA),
    anchored_cast("aral_blackfeather_b_origin_17216", ARAL_2F70, 17216, 1501, "Blackfeather", 5, "enemy", 1, 3,
                  resource=STAMINA),
    anchored_cast("aral_blackfeather_b_origin_18692", ARAL_2F70, 18692, 1501, "Blackfeather", 5, "enemy", 1, 3,
                  resource=STAMINA),
    anchored_cast("aral_blackfeather_b_origin_21982", ARAL_2F70, 21982, 1501, "Blackfeather", 6, "enemy", 1, 3,
                  resource=STAMINA),
    anchored_cast("aral_blackfeather_b_origin_33675", ARAL_2F70, 33675, 1501, "Blackfeather", 7, "enemy", 1, 4,
                  resource=STAMINA),
    anchored_cast("aral_blackfeather_c_origin_34006", ARAL_2F70, 34006, 1501, "Blackfeather", 7, "enemy", 2, 1,
                  resource=STAMINA),
    anchored_cast("aral_blackfeather_b_origin_34596", ARAL_2F70, 34596, 1501, "Blackfeather", 7, "enemy", 1, 4,
                  resource=STAMINA),
    anchored_cast("aral_blackfeather_c_origin_40904", ARAL_2F70, 40904, 1501, "Blackfeather", 8, "enemy", 2, 1,
                  resource=STAMINA),
    anchored_cast("aral_blackfeather_c_origin_41274", ARAL_2F70, 41274, 1501, "Blackfeather", 9, "enemy", 2, 2,
                  resource=STAMINA),
    anchored_cast("aral_blackfeather_b_origin_42071", ARAL_2F70, 42071, 1501, "Blackfeather", 9, "enemy", 1, 5,
                  resource=STAMINA),
    anchored_cast("aral_blackfeather_b_origin_42724", ARAL_2F70, 42724, 1501, "Blackfeather", 9, "enemy", 1, 5,
                  resource=STAMINA),
    anchored_cast("aral_gwen_a_origin_13571", ARAL_2F70, 13571, 1503, "Gwen", 5, "enemy", 0, 3,
                  talent_slot=0, talent_level=1),
    anchored_cast("aral_gwen_a_origin_17542", ARAL_2F70, 17542, 1503, "Gwen", 5, "enemy", 0, 3,
                  talent_slot=0, talent_level=1),
    anchored_cast("aral_gwen_a_origin_20329", ARAL_2F70, 20329, 1503, "Gwen", 6, "enemy", 0, 3,
                  talent_slot=0, talent_level=1),
    anchored_cast("aral_gwen_a_origin_20717", ARAL_2F70, 20717, 1503, "Gwen", 6, "enemy", 0, 3,
                  talent_slot=0, talent_level=1),
    anchored_cast("aral_gwen_a_origin_22034", ARAL_2F70, 22034, 1503, "Gwen", 6, "enemy", 0, 3,
                  talent_slot=0, talent_level=1),
    anchored_cast("aral_gwen_a_origin_41517", ARAL_2F70, 41517, 1503, "Gwen", 8, "enemy", 0, 5,
                  talent_slot=0, talent_level=1),
    anchored_cast("aral_gwen_a_origin_42045", ARAL_2F70, 42045, 1503, "Gwen", 8, "enemy", 0, 5,
                  talent_slot=0, talent_level=1),
    anchored_cast("aral_gwen_a_origin_42458", ARAL_2F70, 42458, 1503, "Gwen", 8, "enemy", 0, 5,
                  talent_slot=0, talent_level=1),
    level_threshold("aral_idris_threshold_11869", ARAL, 11869, 1500, "Idris", 4, "teammate"),
    level_threshold("aral_idris_threshold_26914", ARAL, 26914, 1500, "Idris", 6, "teammate"),
    level_threshold("aral_lorelai_threshold_16232", ARAL, 16232, 1503, "Lorelai", 4, "subject"),
    level_threshold("aral_lorelai_threshold_32291", ARAL, 32291, 1503, "Lorelai", 5, "subject"),
    level_threshold("aral_lance_threshold_47724", ARAL, 47724, 1505, "Lance", 8, "enemy"),
    level_threshold("aral_lance_threshold_61784", ARAL, 61784, 1505, "Lance", 9, "enemy"),
    level_threshold("aral_caine_threshold_40159", ARAL_8033, 40159, 1500, "Caine", 8, "enemy"),
    level_threshold("aral_kinetic_threshold_13394", ARAL_8033, 13394, 1501, "Kinetic", 4, "subject"),
    level_threshold("aral_kinetic_threshold_25009", ARAL_8033, 25009, 1501, "Kinetic", 5, "subject"),
    level_threshold("aral_amael_threshold_17644", ARAL_B98D, 17644, 1500, "Amael", 5, "teammate"),
    level_threshold("aral_lance_threshold_8253", ARAL_B98D, 8253, 1501, "Lance", 4, "enemy"),
    level_threshold("aral_lance_threshold_29692", ARAL_B98D, 29692, 1501, "Lance", 7, "enemy"),
    level_threshold("aral_hero016_threshold_10568", ARAL_B98D, 10568, 1502, "Hero016", 4, "subject"),
    level_threshold("aral_hero016_threshold_21196", ARAL_B98D, 21196, 1502, "Hero016", 5, "subject"),
    level_threshold("aral_inara_threshold_8947", ARAL_B98D, 8947, 1503, "Inara", 4, "enemy"),
    level_threshold("aral_inara_threshold_26945", ARAL_B98D, 26945, 1503, "Inara", 6, "enemy"),
    level_threshold("aral_ardan_threshold_24770", ARAL_8454, 24770, 1500, "Ardan", 6, "enemy"),
    level_threshold("aral_ardan_threshold_32265", ARAL_8454, 32265, 1500, "Ardan", 7, "enemy"),
    level_threshold("aral_hero016_threshold_8412", ARAL_8454, 8412, 1501, "Hero016", 4, "teammate"),
    level_threshold("aral_hero016_threshold_21779", ARAL_8454, 21779, 1501, "Hero016", 6, "teammate"),
    level_threshold("aral_lorelai_threshold_42931", ARAL_8454, 42931, 1502, "Lorelai", 7, "subject"),
    level_threshold("aral_lorelai_threshold_53262", ARAL_8454, 53262, 1502, "Lorelai", 8, "subject"),
    level_threshold("aral_blackfeather_threshold_10418", ARAL_8454, 10418, 1505, "Blackfeather", 4, "enemy"),
    level_threshold("aral_blackfeather_threshold_27952", ARAL_8454, 27952, 1505, "Blackfeather", 6, "enemy"),
    level_threshold("aral_hero009_threshold_10319", ARAL_36D9, 10319, 1501, "Hero009", 4, "subject"),
    level_threshold("aral_hero009_threshold_21024", ARAL_36D9, 21024, 1501, "Hero009", 5, "subject"),
    level_threshold("aral_petal_threshold_11333", ARAL_36D9, 11333, 1504, "Petal", 4, "teammate"),
    level_threshold("aral_petal_threshold_22294", ARAL_36D9, 22294, 1504, "Petal", 5, "teammate"),
    level_threshold("aral_caine_threshold_20293", ARAL_2BEC, 20293, 1503, "Caine", 6, "teammate"),
    level_threshold("aral_caine_threshold_44384", ARAL_2BEC, 44384, 1503, "Caine", 9, "teammate"),
    level_threshold("aral_yates_threshold_10266", ARAL_2BEC, 10266, 1504, "Yates", 4, "subject"),
    level_threshold("aral_yates_threshold_20741", ARAL_2BEC, 20741, 1504, "Yates", 5, "subject"),
    level_threshold("aral_shin_threshold_13626", ARAL_2F70, 13626, 1500, "Shin", 4, "teammate"),
    level_threshold("aral_shin_threshold_27558", ARAL_2F70, 27558, 1500, "Shin", 5, "teammate"),
    level_threshold("aral_idris_threshold_13607", ARAL_2F70, 13607, 1505, "Idris", 4, "subject"),
    level_threshold("aral_idris_threshold_22809", ARAL_2F70, 22809, 1505, "Idris", 5, "subject"),
    shop_receipt("aral_amael_receipt_38888", ARAL_8033, (38888, 38895), 1504, "Amael", 8,
                 "enemy", [502, 518] + [495] * 13 + [539, 516], 524, (316,)),
    shop_receipt("aral_ringo_receipt_46836", ARAL_8454, (46836, 46842), 1503, "Ringo", 9,
                 "teammate", [490, 459, 459, 465, 465, 463, 494], 499, (326, 325, 329)),
    shop_receipt("aral_ylva_receipt_28431", ARAL_2BEC, (28431, 28444), 1505, "Ylva", 7,
                 "enemy", [512, 462, 472, 522], 478, (275, 273)),
    component_upgrade("aral_caine_receipt_46577", ARAL_2BEC, (46577, 46589), 1503, "Caine", 10,
                 "teammate", [505, 461] + [481] * 4 + [464, 463, 499, 477, 463] + [481] * 4 + [482], 500, (325, 326, 327, 329), cancel=True),
    # b98d3255 #2720 grants 304, #5525 spends it. Item 2006 remains until the upgrade.
    component_upgrade("aral_ringo_spent_foot_26513", ARAL_B98D, (26513, 26520), 1505, "Ringo", 7,
                      "enemy", [472, 500, 458, 460, 517, 464, 463, 478, 474, 490], 508,
                      spent_foot=True)._replace(forbidden=((CANCEL_BUFF, 304),)),
    anchored_cast("aral_idris_shroudstep_27551", ARAL, 27551, 1500, "Idris", 7, "teammate", 0, 2,
                  resource=STAMINA, grants=(828, 829, 818, 820), double=True,
                  items=[477, 459, 459, 459, 459, 494, 512], infusion_before_upgrade=(5, 2007),
                  shroudstep_contact_row=27326),
    anchored_cast("aral_saw_suppressing_fire_20951", ARAL_36D9, 20951, 1505, "SAW", 6, "teammate", 1, 2,
                  grants=(448,), items=[505, 500, 479, 461, 458]),
    shared_wave("aral_lyra_ranged_distribution_7681", ARAL, (7681, 7690), 1502, "Lyra", 4, "enemy",
                4637, "kill_ranged_minion", ((1505, "Lance"),), ()),
    shared_wave("aral_alpha_tank_distribution_9071", ARAL, (9071, 9081), 1501, "Alpha", 4, "teammate",
                4537, "kill_tank_minion", ((1500, "Idris"),), (1500,)),
    wave_credit("aral_idris_tank_credit_18380", ARAL, 18380, 1500, "Idris", 5,
                "teammate", 5373, "kill_tank_minion"),
    wave_credit("aral_idris_ranged_credit_18969", ARAL, 18969, 1500, "Idris", 6,
                "teammate", 5448, "kill_ranged_minion"),
    shared_wave("aral_varya_ranged_distribution_20531", ARAL, (20531, 20540), 1504, "Varya", 5, "enemy",
                5447, "kill_ranged_minion", ((1502, "Lyra"),), ()),
    shared_wave("aral_idris_tank_distribution_22896", ARAL, (22896, 22905), 1500, "Idris", 6, "teammate",
                6140, "kill_tank_minion", ((1501, "Alpha"),), ()),
    shared_wave("aral_alpha_tank_distribution_26606", ARAL, (26606, 26616), 1501, "Alpha", 6, "teammate",
                6102, "kill_tank_minion", ((1500, "Idris"),), (1500,)),
    level_threshold("aral_lance_threshold_30613", ARAL, 30613, 1505, "Lance", 6, "enemy"),
    shared_wave("aral_lyra_tank_distribution_34633", ARAL, (34633, 34643), 1502, "Lyra", 7, "enemy",
                7922, "kill_tank_minion", ((1505, "Lance"),), (1505,)),
    level_threshold("aral_idris_threshold_40050", ARAL, 40050, 1500, "Idris", 7, "teammate"),
    shared_wave("aral_idris_lead_distribution_40123", ARAL, (40123, 40132), 1500, "Idris", 8, "teammate",
                7405, "kill_lead_minion", ((1503, "Lorelai"),), ()),
    shared_wave("aral_alpha_lead_distribution_40291", ARAL, (40291, 40300), 1501, "Alpha", 7, "teammate",
                7946, "kill_lead_minion", ((1500, "Idris"),), ()),
    shared_wave("aral_alpha_ranged_distribution_40521", ARAL, (40521, 40531), 1501, "Alpha", 7, "teammate",
                7972, "kill_ranged_minion", ((1500, "Idris"),), (1500,)),
    level_threshold("aral_lance_threshold_41117", ARAL, 41117, 1505, "Lance", 7, "enemy"),
    shared_wave("aral_idris_tank_distribution_41507", ARAL, (41507, 41517), 1500, "Idris", 8, "teammate",
                8748, "kill_tank_minion", ((1501, "Alpha"),), (1501,)),
    shared_wave("aral_alpha_lead_distribution_41713", ARAL, (41713, 41723), 1501, "Alpha", 7, "teammate",
                8774, "kill_lead_minion", ((1500, "Idris"),), (1500,)),
    shared_wave("aral_idris_ranged_distribution_41897", ARAL, (41897, 41907), 1500, "Idris", 8, "teammate",
                8810, "kill_ranged_minion", ((1501, "Alpha"),), (1501,)),
    level_threshold("aral_lorelai_threshold_44056", ARAL, 44056, 1503, "Lorelai", 6, "subject"),
    level_threshold("aral_idris_threshold_46160", ARAL, 46160, 1500, "Idris", 8, "teammate"),
    shared_wave("aral_alpha_ranged_distribution_46489", ARAL, (46489, 46498), 1501, "Alpha", 8, "teammate",
                9234, "kill_ranged_minion", ((1500, "Idris"),), ()),
    shared_wave("aral_lance_tank_distribution_47132", ARAL, (47132, 47142), 1505, "Lance", 8, "enemy",
                9201, "kill_tank_minion", ((1504, "Varya"),), (1504,)),
    shared_wave("aral_varya_lead_distribution_47421", ARAL, (47421, 47431), 1504, "Varya", 8, "enemy",
                9229, "kill_lead_minion", ((1505, "Lance"),), (1505,)),
    shared_wave("aral_lance_ranged_distribution_47620", ARAL, (47620, 47630), 1505, "Lance", 8, "enemy",
                9233, "kill_ranged_minion", ((1504, "Varya"),), (1504,)),
    shared_wave("aral_lyra_ranged_distribution_50537", ARAL, (50537, 50546), 1502, "Lyra", 8, "enemy",
                9850, "kill_ranged_minion", ((1505, "Lance"),), ()),
    level_threshold("aral_lorelai_threshold_60688", ARAL, 60688, 1503, "Lorelai", 7, "subject"),
    level_threshold("aral_idris_threshold_62025", ARAL, 62025, 1500, "Idris", 9, "teammate"),
    wave_credit("aral_alpha_ranged_credit_62675", ARAL, 62675, 1501, "Alpha", 9,
                "teammate", 10328, "kill_ranged_minion"),
    wave_credit("aral_alpha_tank_credit_63105", ARAL, 63105, 1501, "Alpha", 9,
                "teammate", 11049, "kill_tank_minion"),
    shared_wave("aral_idris_lead_distribution_63234", ARAL, (63234, 63244), 1500, "Idris", 10, "teammate",
                9825, "kill_lead_minion", ((1501, "Alpha"),), (1501,)),
    shared_wave("aral_idris_ranged_distribution_63685", ARAL, (63685, 63694), 1500, "Idris", 10, "teammate",
                11172, "kill_ranged_minion", ((1501, "Alpha"),), ()),
    shared_wave("aral_varya_tank_distribution_66979", ARAL, (66979, 66989), 1504, "Varya", 9, "enemy",
                11648, "kill_tank_minion", ((1502, "Lyra"),), (1502,)),
    shared_wave("aral_varya_tank_distribution_66990", ARAL, (66990, 67000), 1504, "Varya", 9, "enemy",
                11636, "kill_tank_minion", ((1502, "Lyra"),), (1502,)),
    shared_wave("aral_varya_lead_distribution_67139", ARAL, (67139, 67149), 1504, "Varya", 9, "enemy",
                11665, "kill_lead_minion", ((1502, "Lyra"),), (1502,)),
    shared_wave("aral_varya_ranged_distribution_68689", ARAL, (68689, 68698), 1504, "Varya", 10, "enemy",
                12085, "kill_ranged_minion", ((1502, "Lyra"),), ()),
    level_threshold("aral_lorelai_threshold_71489", ARAL, 71489, 1503, "Lorelai", 8, "subject"),
    level_threshold("aral_lance_threshold_76529", ARAL, 76529, 1505, "Lance", 10, "enemy"),
    shared_wave("aral_lance_tank_distribution_85667", ARAL, (85667, 85677), 1505, "Lance", 11, "enemy",
                13895, "kill_tank_minion", ((1504, "Varya"),), (1504,)),
    shared_wave("aral_lyra_tank_distribution_92575", ARAL, (92575, 92586), 1502, "Lyra", 12, "enemy",
                15152, "kill_tank_minion", ((1504, "Varya"), (1505, "Lance")), (1505,)),
    shared_wave("aral_lyra_lead_distribution_95500", ARAL, (95500, 95511), 1502, "Lyra", 12, "enemy",
                15864, "kill_lead_minion", ((1504, "Varya"), (1505, "Lance")), (1504,)),
    shared_wave("aral_celeste_tank_distribution_5698", ARAL_8033, (5698, 5707), 1502, "Celeste", 4, "enemy",
                4256, "kill_tank_minion", ((1500, "Caine"),), ()),
    shared_wave("aral_celeste_ranged_distribution_7139", ARAL_8033, (7139, 7148), 1502, "Celeste", 4, "enemy",
                4312, "kill_ranged_minion", ((1504, "Amael"),), ()),
    shared_wave("aral_celeste_tank_distribution_14430", ARAL_8033, (14430, 14439), 1502, "Celeste", 5, "enemy",
                5213, "kill_tank_minion", ((1504, "Amael"),), ()),
    shared_wave("aral_ylva_tank_distribution_15358", ARAL_8033, (15358, 15368), 1503, "Ylva", 5, "teammate",
                5212, "kill_tank_minion", ((1505, "Reim"),), (1505,), hp=20.),
    shared_wave("aral_ylva_tank_distribution_18741", ARAL_8033, (18741, 18750), 1503, "Ylva", 5, "teammate",
                5756, "kill_tank_minion", ((1505, "Reim"),), ()),
    wave_credit("aral_ylva_ranged_credit_19110", ARAL_8033, 19110, 1503, "Ylva", 5,
                "teammate", 5869, "kill_ranged_minion"),
    wave_credit("aral_ylva_tank_credit_19116", ARAL_8033, 19116, 1503, "Ylva", 5,
                "teammate", 5781, "kill_tank_minion"),
    shared_wave("aral_reim_tank_distribution_23195", ARAL_8033, (23195, 23205), 1505, "Reim", 7, "teammate",
                6246, "kill_tank_minion", ((1503, "Ylva"),), (1503,)),
    shared_wave("aral_ylva_lead_distribution_23655", ARAL_8033, (23655, 23665), 1503, "Ylva", 6, "teammate",
                6259, "kill_lead_minion", ((1505, "Reim"),), (1505,), hp=20.),
    shared_wave("aral_caine_tank_distribution_26326", ARAL_8033, (26326, 26337), 1500, "Caine", 7, "enemy",
                7177, "kill_tank_minion", ((1502, "Celeste"), (1504, "Amael")), (1502,)),
    shared_wave("aral_celeste_ranged_distribution_26499", ARAL_8033, (26499, 26509), 1502, "Celeste", 7, "enemy",
                7209, "kill_ranged_minion", ((1500, "Caine"), (1504, "Amael")), ()),
    wave_credit("aral_reim_ranged_credit_29325", ARAL_8033, 29325, 1505, "Reim", 7,
                "teammate", 6718, "kill_ranged_minion"),
    wave_credit("aral_reim_lead_credit_29331", ARAL_8033, 29331, 1505, "Reim", 7,
                "teammate", 6697, "kill_lead_minion"),
    shared_wave("aral_caine_tank_distribution_29395", ARAL_8033, (29395, 29406), 1500, "Caine", 7, "enemy",
                7636, "kill_tank_minion", ((1502, "Celeste"), (1504, "Amael")), (1502,)),
    wave_credit("aral_celeste_tank_credit_33090", ARAL_8033, 33090, 1502, "Celeste", 8,
                "enemy", 8145, "kill_tank_minion"),
    wave_credit("aral_celeste_ranged_credit_33317", ARAL_8033, 33317, 1502, "Celeste", 8,
                "enemy", 8246, "kill_ranged_minion"),
    shared_wave("aral_caine_lead_distribution_33451", ARAL_8033, (33451, 33462), 1500, "Caine", 8, "enemy",
                8221, "kill_lead_minion", ((1502, "Celeste"), (1504, "Amael")), (1502,)),
    level_threshold("aral_kinetic_threshold_37210", ARAL_8033, 37210, 1501, "Kinetic", 6, "subject"),
    # #37919..29 is the preceding tank kill, four ticks before the lead falls.
    shared_wave("aral_caine_celeste_overlap_37968", ARAL_8033, (37968, 37978), 1500, "Caine", 8, "enemy",
                8746, "triple_tap_wave", ((1502, "Celeste"),), (1502,)),
    wave_credit("rise_solo_tony_bear_payout_24358", RISE, 24358, 1521, "Tony", 1,
                "subject", 9200, "kill_big_bear")._replace(rows=(24358, 24365)),
    wave_credit("aral_glaive_tank_credit_13474", ARAL_B98D, 13474, 1504, "Glaive", 5,
                "teammate", 4930, "kill_tank_minion"),
    wave_credit("aral_glaive_ranged_credit_16528", ARAL_B98D, 16528, 1504, "Glaive", 6,
                "teammate", 5024, "kill_ranged_minion"),
    wave_credit("aral_ringo_ranged_credit_22653", ARAL_B98D, 22653, 1505, "Ringo", 7,
                "enemy", 7251, "kill_ranged_minion"),
    wave_credit("aral_ringo_tank_credit_22816", ARAL_B98D, 22816, 1505, "Ringo", 7,
                "enemy", 7147, "kill_tank_minion"),
    wave_credit("aral_amael_tank_credit_24361", ARAL_B98D, 24361, 1500, "Amael", 7,
                "teammate", 7148, "kill_tank_minion"),
    wave_credit("aral_amael_ranged_credit_24927", ARAL_B98D, 24927, 1500, "Amael", 7,
                "teammate", 7252, "kill_ranged_minion"),
    shared_wave("rise_solo_skye_lane_distribution_11717", RISE, (11717, 11728), 1519, "Skye", 1, "subject",
                8446, "kill_lane_minion", ((1520, "Alpha"),), (1520,)),
    shared_wave("aral_hero016_tank_distribution_4781", ARAL_8454, (4781, 4791), 1501, "Hero016", 4, "teammate",
                3558, "kill_tank_minion", ((1503, "Ringo"),), (1503,)),
    shared_wave("aral_hero016_ranged_distribution_6473", ARAL_8454, (6473, 6482), 1501, "Hero016", 4, "teammate",
                3618, "kill_ranged_minion", ((1503, "Ringo"),), ()),
    shared_wave("aral_ringo_tank_distribution_12669", ARAL_8454, (12669, 12679), 1503, "Ringo", 5, "teammate",
                4459, "kill_tank_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_blackfeather_ranged_distribution_16453", ARAL_8454, (16453, 16462), 1505, "Blackfeather", 5, "enemy",
                4547, "kill_ranged_minion", ((1500, "Ardan"),), ()),
    shared_wave("aral_ringo_lead_distribution_19915", ARAL_8454, (19915, 19925), 1503, "Ringo", 6, "teammate",
                5001, "kill_lead_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_ringo_tank_distribution_20763", ARAL_8454, (20763, 20774), 1503, "Ringo", 6, "teammate",
                5546, "kill_tank_minion", ((1501, "Hero016"), (1502, "Lorelai")), (1501,)),
    shared_wave("aral_ringo_lead_distribution_21117", ARAL_8454, (21117, 21127), 1503, "Ringo", 6, "teammate",
                5561, "kill_lead_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_karas_tank_distribution_21861", ARAL_8454, (21861, 21870), 1504, "Karas", 6, "enemy",
                5538, "kill_tank_minion", ((1500, "Ardan"),), ()),
    shared_wave("aral_karas_tank_distribution_24737", ARAL_8454, (24737, 24747), 1504, "Karas", 6, "enemy",
                5847, "kill_tank_minion", ((1500, "Ardan"),), (1500,)),
    shared_wave("aral_ardan_tank_distribution_24961", ARAL_8454, (24961, 24971), 1500, "Ardan", 7, "enemy",
                5863, "kill_tank_minion", ((1504, "Karas"),), (1504,)),
    shared_wave("aral_hero016_tank_distribution_26120", ARAL_8454, (26120, 26130), 1501, "Hero016", 7, "teammate",
                5846, "kill_tank_minion", ((1503, "Ringo"),), (1503,)),
    shared_wave("aral_hero016_ranged_distribution_26522", ARAL_8454, (26522, 26532), 1501, "Hero016", 7, "teammate",
                5891, "kill_ranged_minion", ((1503, "Ringo"),), (1503,)),
    shared_wave("aral_ardan_ranged_distribution_27681", ARAL_8454, (27681, 27690), 1500, "Ardan", 7, "enemy",
                5892, "kill_ranged_minion", ((1504, "Karas"),), ()),
    shared_wave("aral_ardan_tank_distribution_29698", ARAL_8454, (29698, 29708), 1500, "Ardan", 7, "enemy",
                6186, "kill_tank_minion", ((1504, "Karas"),), (1504,)),
    shared_wave("aral_ardan_ranged_distribution_31038", ARAL_8454, (31038, 31047), 1500, "Ardan", 7, "enemy",
                6213, "kill_ranged_minion", ((1504, "Karas"),), ()),
    shared_wave("aral_hero016_lead_distribution_32303", ARAL_8454, (32303, 32313), 1501, "Hero016", 8, "teammate",
                6660, "kill_lead_minion", ((1503, "Ringo"),), (1503,)),
    shared_wave("aral_karas_ranged_distribution_33198", ARAL_8454, (33198, 33207), 1504, "Karas", 7, "enemy",
                6673, "kill_ranged_minion", ((1500, "Ardan"),), ()),
    level_threshold("aral_ardan_threshold_41026", ARAL_8454, 41026, 1500, "Ardan", 8, "enemy"),
    shared_wave("aral_ardan_lead_distribution_41047", ARAL_8454, (41047, 41056), 1500, "Ardan", 9, "enemy",
                6922, "kill_lead_minion", ((1504, "Karas"),), ()),
    level_threshold("aral_blackfeather_threshold_41523", ARAL_8454, 41523, 1505, "Blackfeather", 7, "enemy"),
    shared_wave("aral_karas_lead_distribution_41722", ARAL_8454, (41722, 41732), 1504, "Karas", 8, "enemy",
                7274, "kill_lead_minion", ((1500, "Ardan"),), (1500,)),
    shared_wave("aral_karas_ranged_distribution_44917", ARAL_8454, (44917, 44926), 1504, "Karas", 9, "enemy",
                7736, "kill_ranged_minion", ((1500, "Ardan"),), ()),
    shared_wave("aral_ardan_lead_distribution_44960", ARAL_8454, (44960, 44970), 1500, "Ardan", 9, "enemy",
                7717, "kill_lead_minion", ((1504, "Karas"),), (1504,)),
    level_threshold("aral_hero016_threshold_45837", ARAL_8454, 45837, 1501, "Hero016", 9, "teammate"),
    wave_credit("aral_karas_tank_credit_47226", ARAL_8454, 47226, 1504, "Karas", 9,
                "enemy", 7976, "kill_tank_minion"),
    wave_credit("aral_hero016_ranged_credit_48024", ARAL_8454, 48024, 1501, "Hero016", 10,
                "teammate", 8016, "kill_ranged_minion"),
    shared_wave("aral_ringo_ranged_distribution_50246", ARAL_8454, (50246, 50255), 1503, "Ringo", 10, "teammate",
                8324, "kill_ranged_minion", ((1501, "Hero016"),), ()),
    wave_credit("aral_karas_ranged_credit_50851", ARAL_8454, 50851, 1504, "Karas", 10,
                "enemy", 8325, "kill_ranged_minion"),
    level_threshold("aral_hero016_threshold_52861", ARAL_8454, 52861, 1501, "Hero016", 10, "teammate"),
    wave_credit("aral_hero016_tank_credit_53642", ARAL_8454, 53642, 1501, "Hero016", 11,
                "teammate", 8503, "kill_tank_minion"),
    level_threshold("aral_blackfeather_threshold_54166", ARAL_8454, 54166, 1505, "Blackfeather", 8, "enemy"),
    shared_wave("aral_ringo_ranged_distribution_56897", ARAL_8454, (56897, 56906), 1503, "Ringo", 11, "teammate",
                8986, "kill_ranged_minion", ((1501, "Hero016"),), ()),
    wave_credit("aral_karas_lead_credit_58456", ARAL_8454, 58456, 1504, "Karas", 11,
                "enemy", 8970, "kill_lead_minion"),
    shared_wave("aral_karas_lead_distribution_61167", ARAL_8454, (61167, 61176), 1504, "Karas", 11, "enemy",
                9365, "kill_lead_minion", ((1500, "Ardan"),), ()),
    level_threshold("aral_ardan_threshold_64693", ARAL_8454, 64693, 1500, "Ardan", 11, "enemy"),
    level_threshold("aral_blackfeather_threshold_67430", ARAL_8454, 67430, 1505, "Blackfeather", 9, "enemy"),
    wave_credit("aral_hero016_lead_credit_75972", ARAL_8454, 75972, 1501, "Hero016", 12,
                "teammate", 10764, "kill_lead_minion"),
    level_threshold("aral_lorelai_threshold_76420", ARAL_8454, 76420, 1502, "Lorelai", 10, "subject"),
    wave_credit("aral_ringo_ranged_credit_77263", ARAL_8454, 77263, 1503, "Ringo", 12,
                "teammate", 11189, "kill_ranged_minion"),
    wave_credit("aral_ringo_tank_credit_77449", ARAL_8454, 77449, 1503, "Ringo", 12,
                "teammate", 11167, "kill_tank_minion"),
    level_threshold("aral_lorelai_threshold_92311", ARAL_8454, 92311, 1502, "Lorelai", 11, "subject"),
    shared_wave("aral_ylva_tank_distribution_4442", ARAL_2BEC, (4442, 4452), 1505, "Ylva", 4, "enemy",
                3414, "kill_tank_minion", ((1501, "Hero010"),), (1501,)),
    wave_credit("aral_caine_tank_credit_4919", ARAL_2BEC, 4919, 1503, "Caine", 4,
                "teammate", 3415, "kill_tank_minion"),
    wave_credit("aral_caine_ranged_credit_5999", ARAL_2BEC, 5999, 1503, "Caine", 4,
                "teammate", 3474, "kill_ranged_minion"),
    shared_wave("aral_caine_tank_distribution_13615", ARAL_2BEC, (13615, 13624), 1503, "Caine", 5, "teammate",
                4399, "kill_tank_minion", ((1504, "Yates"),), ()),
    shared_wave("aral_caine_tank_distribution_14922", ARAL_2BEC, (14922, 14931), 1503, "Caine", 6, "teammate",
                4447, "kill_tank_minion", ((1504, "Yates"),), ()),
    shared_wave("aral_varya_tank_distribution_29014", ARAL_2BEC, (29014, 29023), 1502, "Varya", 6, "enemy",
                7374, "kill_tank_minion", ((1501, "Hero010"),), ()),
    shared_wave("aral_varya_lead_distribution_29947", ARAL_2BEC, (29947, 29957), 1502, "Varya", 6, "enemy",
                7409, "kill_lead_minion", ((1501, "Hero010"),), (1501,)),
    level_threshold("aral_yates_threshold_31926", ARAL_2BEC, 31926, 1504, "Yates", 6, "subject"),
    wave_credit("aral_caine_lead_credit_38100", ARAL_2BEC, 38100, 1503, "Caine", 9,
                "teammate", 8305, "kill_lead_minion"),
    shared_wave("aral_hero010_ranged_distribution_40275", ARAL_2BEC, (40275, 40284), 1501, "Hero010", 8, "enemy",
                9395, "kill_ranged_minion", ((1505, "Ylva"),), ()),
    shared_wave("aral_hero010_tank_distribution_40369", ARAL_2BEC, (40369, 40379), 1501, "Hero010", 8, "enemy",
                9295, "kill_tank_minion", ((1505, "Ylva"),), (1505,)),
    shared_wave("aral_hero010_ranged_distribution_40514", ARAL_2BEC, (40514, 40523), 1501, "Hero010", 8, "enemy",
                8388, "kill_ranged_minion", ((1505, "Ylva"),), ()),
    shared_wave("aral_ylva_tank_distribution_40894", ARAL_2BEC, (40894, 40904), 1505, "Ylva", 8, "enemy",
                9333, "kill_tank_minion", ((1501, "Hero010"),), (1501,)),
    shared_wave("aral_varya_ranged_distribution_46197", ARAL_2BEC, (46197, 46207), 1502, "Varya", 8, "enemy",
                11036, "kill_ranged_minion", ((1501, "Hero010"), (1505, "Ylva")), ()),
    level_threshold("aral_yates_threshold_49129", ARAL_2BEC, 49129, 1504, "Yates", 7, "subject"),
    shared_wave("aral_varya_ranged_distribution_50777", ARAL_2BEC, (50777, 50787), 1502, "Varya", 8, "enemy",
                12098, "kill_ranged_minion", ((1501, "Hero010"), (1505, "Ylva")), ()),
    wave_credit("aral_skye_tank_credit_7992", ARAL_2F70, 7992, 1502, "Skye", 4,
                "teammate", 4386, "kill_tank_minion"),
    wave_credit("aral_skye_ranged_credit_13214", ARAL_2F70, 13214, 1502, "Skye", 5,
                "teammate", 5077, "kill_ranged_minion"),
    level_threshold("aral_blackfeather_threshold_26041", ARAL_2F70, 26041, 1501, "Blackfeather", 6, "enemy"),
    level_threshold("aral_idris_threshold_30962", ARAL_2F70, 30962, 1505, "Idris", 6, "subject"),
    wave_credit("aral_idris_tank_credit_33613", ARAL_2F70, 33613, 1505, "Idris", 7,
                "subject", 8920, "kill_tank_minion"),
    wave_credit("aral_blackfeather_ranged_credit_34449", ARAL_2F70, 34449, 1501, "Blackfeather", 7,
                "enemy", 9117, "kill_ranged_minion"),
    wave_credit("aral_blackfeather_tank_credit_34649", ARAL_2F70, 34649, 1501, "Blackfeather", 7,
                "enemy", 9873, "kill_tank_minion"),
    level_threshold("aral_blackfeather_threshold_34733", ARAL_2F70, 34733, 1501, "Blackfeather", 7, "enemy"),
    shared_wave("aral_blackfeather_tank_distribution_37857", ARAL_2F70, (37857, 37866), 1501, "Blackfeather", 8, "enemy",
                10463, "kill_tank_minion", ((1504, "Ylva"),), ()),
    level_threshold("aral_blackfeather_threshold_40953", ARAL_2F70, 40953, 1501, "Blackfeather", 8, "enemy"),
    level_threshold("aral_idris_threshold_41107", ARAL_2F70, 41107, 1505, "Idris", 7, "subject"),
    level_threshold("aral_shin_threshold_41463", ARAL_2F70, 41463, 1500, "Shin", 6, "teammate"),
    anchored_cast("aral_baptiste_a_origin_9640", ARAL_36D9, 9640, 1500, "Baptiste", 5, "enemy", 0, 3),
    anchored_cast("aral_baptiste_c_origin_19656", ARAL_36D9, 19656, 1500, "Baptiste", 6, "enemy", 2, 1),
    anchored_cast("aral_magnus_b_origin_7312", ARAL_36D9, 7312, 1502, "Magnus", 4, "enemy", 1, 2),
    anchored_cast("aral_vox_c_origin_17781", ARAL_36D9, 17781, 1503, "Vox", 6, "enemy", 2, 1),
    anchored_cast("aral_celeste_heliogenesis_23739", ARAL_8033, 23739, 1502, "Celeste", 6, "enemy", 0, 3,
                  talent_slot=0, talent_level=20, request_row=23737),
    anchored_cast("aral_lance_impale_97911", ARAL, 97911, 1505, "Lance", 12, "enemy", 0, 5,
                  resource=STAMINA, talent_slot=0, talent_level=20, request_row=97910),
    # Keep the witness on the visible side of the brush through both spear plays.
    anchored_cast("aral_varya_spear_87495", ARAL, 87495, 1504, "Varya", 11, "enemy", 0, 5,
                  double=True, grants=(965,), talent_slot=0, talent_level=20,
                  target_position=[21.0193157, -3.3024180]),
    anchored_cast("aral_varya_spear_98981", ARAL, 98981, 1504, "Varya", 12, "enemy", 0, 5,
                  double=True, grants=(965,), talent_slot=0, talent_level=20),
    anchored_cast("aral_blackfeather_elusiveness_17558", ARAL_8454, 17558, 1505, "Blackfeather", 6, "enemy", 2, 1,
                  resource=STAMINA, talent_slot=2, talent_level=1),
    rise_return("rise_solo_alpha_return_16813", 16813, 1520, "Alpha", 1, 3),
    rise_return("rise_solo_baron_return_27929", 27929, 1523, "Baron", 1, 9),
    rise_return("rise_solo_idris_return_32877", 32877, 1522, "Idris", 2, 7),
    shared_wave("aral_varya_tank_split_11644", ARAL, (11644, 11656), 1504, "Varya", 4, "enemy",
                4843, "kill_tank_minion", ((1502, "Lyra"), (1505, "Lance")), (1502, 1505), prior_last_hit=True),
    shared_wave("aral_lyra_tank_split_11728", ARAL, (11728, 11739), 1502, "Lyra", 4, "enemy",
                4890, "kill_tank_minion", ((1504, "Varya"), (1505, "Lance")), (1504,), prior_last_hit=True),
    shared_wave("aral_lyra_lead_split_12400", ARAL, (12400, 12412), 1502, "Lyra", 5, "enemy",
                4915, "kill_lead_minion", ((1504, "Varya"), (1505, "Lance")), (1504, 1505), prior_last_hit=True),
    shared_wave("aral_lyra_ranged_split_13913", ARAL, (13913, 13925), 1502, "Lyra", 5, "enemy",
                4948, "kill_ranged_minion", ((1504, "Varya"), (1505, "Lance")), (1504, 1505), prior_last_hit=True),
    shared_wave("aral_lyra_tank_split_16244", ARAL, (16244, 16254), 1502, "Lyra", 5, "enemy",
                5340, "kill_tank_minion", ((1504, "Varya"), (1505, "Lance")), (), prior_last_hit=True),
    shared_wave("aral_varya_ranged_split_22427", ARAL, (22427, 22438), 1504, "Varya", 6, "enemy",
                6190, "kill_ranged_minion", ((1502, "Lyra"), (1505, "Lance")), (1505,), prior_last_hit=True),
    shared_wave("aral_lance_lead_split_22508", ARAL, (22508, 22520), 1505, "Lance", 6, "enemy",
                6166, "kill_lead_minion", ((1502, "Lyra"), (1504, "Varya")), (1504, 1502), prior_last_hit=True),
    shared_wave("aral_varya_tank_split_31410", ARAL, (31410, 31422), 1504, "Varya", 6, "enemy",
                7310, "kill_tank_minion", ((1502, "Lyra"), (1505, "Lance")), (1505, 1502), prior_last_hit=True),
    shared_wave("aral_lyra_tank_split_31616", ARAL, (31616, 31628), 1502, "Lyra", 7, "enemy",
                7364, "kill_tank_minion", ((1504, "Varya"), (1505, "Lance")), (1505, 1504), prior_last_hit=True),
    shared_wave("aral_varya_lead_split_31908", ARAL, (31908, 31919), 1504, "Varya", 6, "enemy",
                7404, "kill_lead_minion", ((1502, "Lyra"), (1505, "Lance")), (1505,), prior_last_hit=True),
    shared_wave("aral_lyra_tank_split_35064", ARAL, (35064, 35074), 1502, "Lyra", 7, "enemy",
                7903, "kill_tank_minion", ((1504, "Varya"), (1505, "Lance")), (), prior_last_hit=True),
    shared_wave("aral_lance_lead_split_35409", ARAL, (35409, 35420), 1505, "Lance", 7, "enemy",
                7945, "kill_lead_minion", ((1502, "Lyra"), (1504, "Varya")), (1502,), prior_last_hit=True),
    shared_wave("aral_lyra_ranged_split_35456", ARAL, (35456, 35467), 1502, "Lyra", 7, "enemy",
                7971, "kill_ranged_minion", ((1504, "Varya"), (1505, "Lance")), (1505,), prior_last_hit=True),
    shared_wave("aral_alpha_tank_split_39862", ARAL, (39862, 39871), 1501, "Alpha", 7, "teammate",
                7904, "kill_tank_minion", ((1500, "Idris"),), ()),
    shared_wave("aral_idris_tank_split_46003", ARAL, (46003, 46012), 1500, "Idris", 8, "teammate",
                9217, "kill_tank_minion", ((1501, "Alpha"),), ()),
    shared_wave("aral_alpha_lead_split_46074", ARAL, (46074, 46083), 1501, "Alpha", 8, "teammate",
                9230, "kill_lead_minion", ((1500, "Idris"),), ()),
    shared_wave("aral_alpha_tank_split_46270", ARAL, (46270, 46280), 1501, "Alpha", 8, "teammate",
                9202, "kill_tank_minion", ((1500, "Idris"),), (1500,)),
    shared_wave("aral_lyra_ranged_split_53431", ARAL, (53431, 53441), 1502, "Lyra", 8, "enemy",
                10327, "kill_ranged_minion", ((1504, "Varya"), (1505, "Lance")), (), prior_last_hit=True),
    shared_wave("aral_lyra_tank_split_54157", ARAL, (54157, 54167), 1502, "Lyra", 8, "enemy",
                10206, "kill_tank_minion", ((1504, "Varya"), (1505, "Lance")), (), prior_last_hit=True),
    shared_wave("aral_varya_lead_split_54983", ARAL, (54983, 54994), 1504, "Varya", 8, "enemy",
                10287, "kill_lead_minion", ((1502, "Lyra"), (1505, "Lance")), (1502,), prior_last_hit=True),
    shared_wave("aral_alpha_tank_split_62273", ARAL, (62273, 62282), 1501, "Alpha", 9, "teammate",
                10194, "kill_tank_minion", ((1503, "Lorelai"),), ()),
    shared_wave("aral_idris_tank_split_64602", ARAL, (64602, 64611), 1500, "Idris", 10, "teammate",
                11649, "kill_tank_minion", ((1501, "Alpha"),), ()),
    shared_wave("aral_idris_ranged_split_64890", ARAL, (64890, 64899), 1500, "Idris", 10, "teammate",
                11679, "kill_ranged_minion", ((1501, "Alpha"),), ()),
    shared_wave("aral_varya_tank_split_68521", ARAL, (68521, 68530), 1504, "Varya", 9, "enemy",
                12035, "kill_tank_minion", ((1502, "Lyra"),), ()),
    shared_wave("aral_varya_tank_split_68699", ARAL, (68699, 68708), 1504, "Varya", 10, "enemy",
                12059, "kill_tank_minion", ((1502, "Lyra"),), ()),
    shared_wave("aral_varya_lead_split_68862", ARAL, (68862, 68871), 1504, "Varya", 10, "enemy",
                12074, "kill_lead_minion", ((1502, "Lyra"),), ()),
    shared_wave("aral_varya_tank_split_70920", ARAL, (70920, 70931), 1504, "Varya", 10, "enemy",
                12438, "kill_tank_minion", ((1502, "Lyra"), (1505, "Lance")), (1505,)),
    shared_wave("aral_idris_tank_split_78893", ARAL, (78893, 78904), 1500, "Idris", 11, "teammate",
                12060, "kill_tank_minion", ((1501, "Alpha"), (1503, "Lorelai")), (1501,), prior_last_hit=True),
    shared_wave("aral_idris_ranged_split_83087", ARAL, (83087, 83096), 1500, "Idris", 12, "teammate",
                13915, "kill_ranged_minion", ((1501, "Alpha"),), ()),
    # Varya chains through lead, ranged and tank in one tick. Lyra shares only the last XP.
    shared_wave("aral_varya_lance_overlap_86489", ARAL, (86489, 86522), 1504, "Varya", 11, "enemy",
                13907, "chain_wave", ((1502, "Lyra"), (1505, "Lance")), (1505,))._replace(
                    step_ticks=24, second_target=13914, next_target=13879, next_target_opcodes=(ACTOR_DEATH, APPLY_BUFF_COMPACT)),
    shared_wave("aral_varya_lead_split_86489", ARAL, (86489, 86499), 1504, "Varya", 11, "enemy",
                13907, "kill_lead_minion", ((1505, "Lance"),), (1505,)),
    shared_wave("aral_varya_tank_split_90052", ARAL, (90052, 90062), 1504, "Varya", 11, "enemy",
                14198, "kill_tank_minion", ((1502, "Lyra"), (1505, "Lance")), ()),
    shared_wave("aral_varya_lead_split_91127", ARAL, (91127, 91136), 1504, "Varya", 11, "enemy",
                14211, "kill_lead_minion", ((1502, "Lyra"),), ()),
    shared_wave("aral_lyra_ranged_split_92772", ARAL, (92772, 92782), 1502, "Lyra", 12, "enemy",
                15265, "kill_ranged_minion", ((1504, "Varya"), (1505, "Lance")), ()),
    shared_wave("aral_lyra_tank_split_94551", ARAL, (94551, 94562), 1502, "Lyra", 12, "enemy",
                15743, "kill_tank_minion", ((1504, "Varya"), (1505, "Lance")), (1505,)),
    shared_wave("aral_lyra_ranged_split_95684", ARAL, (95684, 95696), 1502, "Lyra", 12, "enemy",
                15950, "kill_ranged_minion", ((1504, "Varya"), (1505, "Lance")), (1504, 1505)),
    shared_wave("aral_caine_tank_split_10303", ARAL_8033, (10303, 10314), 1500, "Caine", 4, "enemy",
                4625, "kill_tank_minion", ((1502, "Celeste"), (1504, "Amael")), (1502,), prior_last_hit=True),
    shared_wave("aral_caine_lead_split_15076", ARAL_8033, (15076, 15087), 1500, "Caine", 5, "enemy",
                5249, "kill_lead_minion", ((1502, "Celeste"), (1504, "Amael")), (1502,), prior_last_hit=True),
    shared_wave("aral_ylva_tank_split_22378", ARAL_8033, (22378, 22387), 1503, "Ylva", 6, "teammate",
                6236, "kill_tank_minion", ((1505, "Reim"),), ()),
    shared_wave("aral_celeste_ranged_split_29177", ARAL_8033, (29177, 29186), 1502, "Celeste", 7, "enemy",
                7679, "kill_ranged_minion", ((1500, "Caine"),), ()),
    shared_wave("aral_ylva_tank_split_30783", ARAL_8033, (30783, 30792), 1503, "Ylva", 7, "teammate",
                7176, "kill_tank_minion", ((1505, "Reim"),), ()),
    shared_wave("aral_caine_tank_split_40536", ARAL_8033, (40536, 40545), 1500, "Caine", 9, "enemy",
                9150, "kill_tank_minion", ((1502, "Celeste"),), ()),
    shared_wave("aral_caine_lead_split_40766", ARAL_8033, (40766, 40776), 1500, "Caine", 9, "enemy",
                9166, "kill_lead_minion", ((1502, "Celeste"),), (1502,)),
    shared_wave("aral_glaive_ranged_split_7861", ARAL_B98D, (7861, 7872), 1504, "Glaive", 4, "teammate",
                4186, "kill_ranged_minion", ((1500, "Amael"), (1502, "Hero016")), (1500,), prior_last_hit=True),
    shared_wave("aral_inara_tank_split_7969", ARAL_B98D, (7969, 7981), 1503, "Inara", 4, "enemy",
                4546, "kill_tank_minion", ((1501, "Lance"), (1505, "Ringo")), (1505, 1501), prior_last_hit=True),
    shared_wave("aral_ringo_ranged_split_14695", ARAL_B98D, (14695, 14705), 1505, "Ringo", 5, "enemy",
                5688, "kill_ranged_minion", ((1501, "Lance"), (1503, "Inara")), (), prior_last_hit=True),
    shared_wave("aral_inara_tank_split_15153", ARAL_B98D, (15153, 15165), 1503, "Inara", 5, "enemy",
                5605, "kill_tank_minion", ((1501, "Lance"), (1505, "Ringo")), (1505, 1501), prior_last_hit=True),
    shared_wave("aral_lance_tank_split_15668", ARAL_B98D, (15668, 15679), 1501, "Lance", 6, "enemy",
                5630, "kill_tank_minion", ((1503, "Inara"), (1505, "Ringo")), (1503,), prior_last_hit=True),
    shared_wave("aral_karas_lead_split_10142", ARAL_8454, (10142, 10153), 1504, "Karas", 5, "enemy",
                4127, "kill_lead_minion", ((1500, "Ardan"), (1505, "Blackfeather")), (1505,), prior_last_hit=True),
    shared_wave("aral_ardan_ranged_split_10690", ARAL_8454, (10690, 10702), 1500, "Ardan", 5, "enemy",
                4148, "kill_ranged_minion", ((1504, "Karas"), (1505, "Blackfeather")), (1505, 1504), prior_last_hit=True),
    shared_wave("aral_hero016_tank_split_20369", ARAL_8454, (20369, 20380), 1501, "Hero016", 6, "teammate",
                5537, "kill_tank_minion", ((1502, "Lorelai"), (1503, "Ringo")), (1503,), prior_last_hit=True),
    shared_wave("aral_hero016_tank_split_29241", ARAL_8454, (29241, 29251), 1501, "Hero016", 7, "teammate",
                6185, "kill_tank_minion", ((1502, "Lorelai"), (1503, "Ringo")), (), prior_last_hit=True),
    shared_wave("aral_hero016_ranged_split_29911", ARAL_8454, (29911, 29922), 1501, "Hero016", 7, "teammate",
                6212, "kill_ranged_minion", ((1502, "Lorelai"), (1503, "Ringo")), (1503,), prior_last_hit=True),
    shared_wave("aral_karas_tank_split_33143", ARAL_8454, (33143, 33153), 1504, "Karas", 7, "enemy",
                6628, "kill_tank_minion", ((1500, "Ardan"),), (1500,)),
    shared_wave("aral_karas_tank_split_33243", ARAL_8454, (33243, 33252), 1504, "Karas", 7, "enemy",
                6647, "kill_tank_minion", ((1500, "Ardan"),), ()),
    shared_wave("aral_hero016_ranged_split_37992", ARAL_8454, (37992, 38001), 1501, "Hero016", 8, "teammate",
                6950, "kill_ranged_minion", ((1503, "Ringo"),), ()),
    shared_wave("aral_ringo_lead_split_39005", ARAL_8454, (39005, 39015), 1503, "Ringo", 8, "teammate",
                6921, "kill_lead_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_hero016_ranged_split_40246", ARAL_8454, (40246, 40256), 1501, "Hero016", 9, "teammate",
                7319, "kill_ranged_minion", ((1503, "Ringo"),), (1503,)),
    shared_wave("aral_ardan_ranged_split_41319", ARAL_8454, (41319, 41328), 1500, "Ardan", 9, "enemy",
                6951, "kill_ranged_minion", ((1504, "Karas"),), ()),
    shared_wave("aral_karas_tank_split_41601", ARAL_8454, (41601, 41611), 1504, "Karas", 8, "enemy",
                7208, "kill_tank_minion", ((1500, "Ardan"),), (1500,)),
    shared_wave("aral_ringo_tank_split_42768", ARAL_8454, (42768, 42778), 1503, "Ringo", 9, "teammate",
                7673, "kill_tank_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_ardan_tank_split_44477", ARAL_8454, (44477, 44487), 1500, "Ardan", 9, "enemy",
                7674, "kill_tank_minion", ((1504, "Karas"),), (1504,)),
    shared_wave("aral_hero016_tank_split_49373", ARAL_8454, (49373, 49382), 1501, "Hero016", 10, "teammate",
                8260, "kill_tank_minion", ((1503, "Ringo"),), ()),
    shared_wave("aral_ringo_lead_split_50328", ARAL_8454, (50328, 50338), 1503, "Ringo", 10, "teammate",
                8311, "kill_lead_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_hero016_tank_split_54055", ARAL_8454, (54055, 54064), 1501, "Hero016", 11, "teammate",
                8489, "kill_tank_minion", ((1503, "Ringo"),), ()),
    shared_wave("aral_ringo_tank_split_56372", ARAL_8454, (56372, 56382), 1503, "Ringo", 10, "teammate",
                8937, "kill_tank_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_ringo_lead_split_56815", ARAL_8454, (56815, 56825), 1503, "Ringo", 11, "teammate",
                8969, "kill_lead_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_hero016_ranged_split_69972", ARAL_8454, (69972, 69981), 1501, "Hero016", 12, "teammate",
                9997, "kill_ranged_minion", ((1502, "Lorelai"),), ()),
    shared_wave("aral_lorelai_lead_split_71100", ARAL_8454, (71100, 71111), 1502, "Lorelai", 10, "subject",
                9971, "kill_lead_minion", ((1501, "Hero016"), (1503, "Ringo")), (1501,), prior_last_hit=True),
    shared_wave("aral_hero016_tank_split_74594", ARAL_8454, (74594, 74605), 1501, "Hero016", 12, "teammate",
                10409, "kill_tank_minion", ((1502, "Lorelai"), (1503, "Ringo")), (1502,), prior_last_hit=True),
    shared_wave("aral_hero016_ranged_split_75318", ARAL_8454, (75318, 75327), 1501, "Hero016", 12, "teammate",
                10779, "kill_ranged_minion", ((1503, "Ringo"),), ()),
    shared_wave("aral_hero016_tank_split_76247", ARAL_8454, (76247, 76256), 1501, "Hero016", 12, "teammate",
                10745, "kill_tank_minion", ((1502, "Lorelai"),), ()),
    shared_wave("aral_ringo_tank_split_79142", ARAL_8454, (79142, 79152), 1503, "Ringo", 12, "teammate",
                11484, "kill_tank_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_hero016_tank_split_79260", ARAL_8454, (79260, 79269), 1501, "Hero016", 12, "teammate",
                11503, "kill_tank_minion", ((1503, "Ringo"),), ()),
    shared_wave("aral_ringo_lead_split_79508", ARAL_8454, (79508, 79518), 1503, "Ringo", 12, "teammate",
                11522, "kill_lead_minion", ((1501, "Hero016"),), (1501,)),
    shared_wave("aral_karas_lead_split_87564", ARAL_8454, (87564, 87573), 1504, "Karas", 12, "enemy",
                11947, "kill_lead_minion", ((1500, "Ardan"),), ()),
    shared_wave("aral_vox_lead_split_5673", ARAL_36D9, (5673, 5685), 1503, "Vox", 4, "enemy",
                4001, "kill_lead_minion", ((1500, "Baptiste"), (1502, "Magnus")), (1502, 1500), prior_last_hit=True),
    shared_wave("aral_magnus_tank_split_11056", ARAL_36D9, (11056, 11068), 1502, "Magnus", 5, "enemy",
                5667, "kill_tank_minion", ((1500, "Baptiste"), (1503, "Vox")), (1503, 1500), prior_last_hit=True),
    shared_wave("aral_magnus_ranged_split_11438", ARAL_36D9, (11438, 11450), 1502, "Magnus", 5, "enemy",
                5764, "kill_ranged_minion", ((1500, "Baptiste"), (1503, "Vox")), (1503, 1500), prior_last_hit=True),
    shared_wave("aral_magnus_lead_split_13815", ARAL_36D9, (13815, 13827), 1502, "Magnus", 5, "enemy",
                6455, "kill_lead_minion", ((1500, "Baptiste"), (1503, "Vox")), (1503, 1500), prior_last_hit=True),
    shared_wave("aral_hero010_tank_split_7239", ARAL_2BEC, (7239, 7251), 1501, "Hero010", 4, "enemy",
                3772, "kill_tank_minion", ((1502, "Varya"), (1505, "Ylva")), (1502, 1505), prior_last_hit=True),
    shared_wave("aral_hero010_tank_split_7719", ARAL_2BEC, (7719, 7730), 1501, "Hero010", 5, "enemy",
                3812, "kill_tank_minion", ((1502, "Varya"), (1505, "Ylva")), (1502,), prior_last_hit=True),
    shared_wave("aral_hero010_lead_split_8835", ARAL_2BEC, (8835, 8846), 1501, "Hero010", 5, "enemy",
                3833, "kill_lead_minion", ((1502, "Varya"), (1505, "Ylva")), (1502,), prior_last_hit=True),
    shared_wave("aral_ylva_tank_split_15877", ARAL_2BEC, (15877, 15888), 1505, "Ylva", 5, "enemy",
                5000, "kill_tank_minion", ((1501, "Hero010"), (1502, "Varya")), (1502,), prior_last_hit=True),
    shared_wave("aral_hero010_ranged_split_17004", ARAL_2BEC, (17004, 17015), 1501, "Hero010", 6, "enemy",
                5097, "kill_ranged_minion", ((1502, "Varya"), (1505, "Ylva")), (1502,), prior_last_hit=True),
    shared_wave("aral_hero010_lead_split_17447", ARAL_2BEC, (17447, 17458), 1501, "Hero010", 6, "enemy",
                5064, "kill_lead_minion", ((1502, "Varya"), (1505, "Ylva")), (1502,), prior_last_hit=True),
    shared_wave("aral_caine_tank_split_18195", ARAL_2BEC, (18195, 18204), 1503, "Caine", 6, "teammate",
                5001, "kill_tank_minion", ((1504, "Yates"),), ()),
    shared_wave("aral_hero010_lead_split_41138", ARAL_2BEC, (41138, 41149), 1501, "Hero010", 8, "enemy",
                9363, "kill_lead_minion", ((1502, "Varya"), (1505, "Ylva")), (1505,), prior_last_hit=True),
    shared_wave("aral_hero010_lead_split_42728", ARAL_2BEC, (42728, 42740), 1501, "Hero010", 9, "enemy",
                10148, "kill_lead_minion", ((1502, "Varya"), (1505, "Ylva")), (1502, 1505), prior_last_hit=True),
    shared_wave("aral_ylva_tank_split_50213", ARAL_2BEC, (50213, 50223), 1505, "Ylva", 9, "enemy",
                11996, "kill_tank_minion", ((1501, "Hero010"), (1502, "Varya")), ()),
    shared_wave("aral_varya_lead_split_50515", ARAL_2BEC, (50515, 50526), 1502, "Varya", 8, "enemy",
                12053, "kill_lead_minion", ((1501, "Hero010"), (1505, "Ylva")), (1505,), prior_last_hit=True),
    shared_wave("aral_blackfeather_tank_split_6411", ARAL_2F70, (6411, 6422), 1501, "Blackfeather", 4, "enemy",
                4443, "kill_tank_minion", ((1503, "Gwen"), (1504, "Ylva")), (1503,), prior_last_hit=True),
    shared_wave("aral_gwen_ranged_split_6942", ARAL_2F70, (6942, 6953), 1503, "Gwen", 4, "enemy",
                4543, "kill_ranged_minion", ((1501, "Blackfeather"), (1504, "Ylva")), (1501,), prior_last_hit=True),
    shared_wave("aral_gwen_lead_split_11538", ARAL_2F70, (11538, 11548), 1503, "Gwen", 5, "enemy",
                5044, "kill_lead_minion", ((1501, "Blackfeather"), (1504, "Ylva")), (), prior_last_hit=True),
    shared_wave("aral_gwen_ranged_split_11679", ARAL_2F70, (11679, 11689), 1503, "Gwen", 5, "enemy",
                5076, "kill_ranged_minion", ((1501, "Blackfeather"), (1504, "Ylva")), (), prior_last_hit=True),
    shared_wave("aral_gwen_tank_split_13646", ARAL_2F70, (13646, 13657), 1503, "Gwen", 5, "enemy",
                5735, "kill_tank_minion", ((1501, "Blackfeather"), (1504, "Ylva")), (1501,), prior_last_hit=True),
    shared_wave("aral_gwen_tank_split_17913", ARAL_2F70, (17913, 17924), 1503, "Gwen", 5, "enemy",
                6354, "kill_tank_minion", ((1501, "Blackfeather"), (1504, "Ylva")), (1504,), prior_last_hit=True),
    shared_wave("aral_ylva_tank_split_18728", ARAL_2F70, (18728, 18739), 1504, "Ylva", 6, "enemy",
                6393, "kill_tank_minion", ((1501, "Blackfeather"), (1503, "Gwen")), (1503,), prior_last_hit=True),
    shared_wave("aral_gwen_ranged_split_19340", ARAL_2F70, (19340, 19350), 1503, "Gwen", 6, "enemy",
                6424, "kill_ranged_minion", ((1501, "Blackfeather"), (1504, "Ylva")), (), prior_last_hit=True),
    shared_wave("aral_ylva_lead_split_19757", ARAL_2F70, (19757, 19769), 1504, "Ylva", 6, "enemy",
                6413, "kill_lead_minion", ((1501, "Blackfeather"), (1503, "Gwen")), (1503, 1501), prior_last_hit=True),
    shared_wave("aral_gwen_tank_split_20498", ARAL_2F70, (20498, 20510), 1503, "Gwen", 6, "enemy",
                7299, "kill_tank_minion", ((1501, "Blackfeather"), (1504, "Ylva")), (1504, 1501), prior_last_hit=True),
    # Public skill purchases. Preserve spent points even when the player held a level.
    spend_point("rise_solo_inara_learn_a1_5924", RISE, 5924, 1515, "Inara", 1, "subject", [0, 0, 0], 0),
    spend_point("rise_solo_ardan_learn_a1_5920", RISE, 5920, 1516, "Ardan", 1, "subject", [0, 0, 0], 0),
    spend_point("rise_solo_tony_learn_a1_5915", RISE, 5915, 1517, "Tony", 1, "subject", [0, 0, 0], 0),
    spend_point("rise_solo_tony_learn_a2_22344", RISE, 22344, 1517, "Tony", 2, "subject", [1, 0, 0], 0),
    spend_point("rise_solo_varya_learn_a1_5911", RISE, 5911, 1518, "Varya", 1, "subject", [0, 0, 0], 0),
    spend_point("rise_solo_skye_learn_b1_5908", RISE, 5908, 1519, "Skye", 1, "subject", [0, 0, 0], 1),
    spend_point("rise_solo_alpha_learn_b1_5907", RISE, 5907, 1520, "Alpha", 1, "subject", [0, 0, 0], 1),
    spend_point("rise_solo_alpha_learn_b2_33016", RISE, 33016, 1520, "Alpha", 2, "subject", [0, 1, 0], 1),
    spend_point("rise_solo_idris_learn_a1_5902", RISE, 5902, 1522, "Idris", 1, "subject", [0, 0, 0], 0),
    spend_point("rise_solo_baron_learn_a1_5899", RISE, 5899, 1523, "Baron", 1, "subject", [0, 0, 0], 0),
    opening_ranks("aral_idris_opening_ranks_4836", ARAL, (4836, 4915), 1500, "Idris", "teammate", [0, 1, 1, 1]),
    spend_point("aral_idris_learn_a2_12722", ARAL, 12722, 1500, "Idris", 5, "teammate", [1, 3, 0], 0),
    spend_point("aral_idris_learn_b4_28313", ARAL, 28313, 1500, "Idris", 7, "teammate", [2, 3, 1], 1),
    spend_point("aral_idris_learn_b5_40196", ARAL, 40196, 1500, "Idris", 8, "teammate", [2, 4, 1], 1),
    spend_point("aral_idris_learn_c2_46282", ARAL, 46282, 1500, "Idris", 9, "teammate", [2, 5, 1], 2),
    spend_point("aral_idris_learn_a3_62190", ARAL, 62190, 1500, "Idris", 10, "teammate", [2, 5, 2], 0),
    spend_point("aral_idris_learn_a4_78488", ARAL, 78488, 1500, "Idris", 11, "teammate", [3, 5, 2], 0),
    spend_point("aral_idris_learn_c3_81397", ARAL, 81397, 1500, "Idris", 12, "teammate", [4, 5, 2], 2),
    opening_ranks("aral_alpha_opening_ranks_4285", ARAL, (4285, 4466), 1501, "Alpha", "teammate", [1, 1, 1, 0]),
    spend_point("aral_alpha_learn_a2_12087", ARAL, 12087, 1501, "Alpha", 5, "teammate", [1, 3, 0], 0),
    spend_point("aral_alpha_learn_c1_25122", ARAL, 25122, 1501, "Alpha", 6, "teammate", [2, 3, 0], 2),
    spend_point("aral_alpha_learn_b4_37585", ARAL, 37585, 1501, "Alpha", 7, "teammate", [2, 3, 1], 1),
    spend_point("aral_alpha_learn_a3_43068", ARAL, 43068, 1501, "Alpha", 8, "teammate", [2, 4, 1], 0),
    spend_point("aral_alpha_learn_b5_56506", ARAL, 56506, 1501, "Alpha", 9, "teammate", [3, 4, 1], 1),
    spend_point("aral_alpha_learn_c2_63582", ARAL, 63582, 1501, "Alpha", 10, "teammate", [3, 5, 1], 2),
    spend_point("aral_alpha_learn_a4_75856", ARAL, 75856, 1501, "Alpha", 11, "teammate", [3, 5, 2], 0),
    spend_point("aral_alpha_learn_a5_83498", ARAL, 83498, 1501, "Alpha", 12, "teammate", [4, 5, 2], 0),
    opening_ranks("aral_lyra_opening_ranks_4452", ARAL, (4452, 4511), 1502, "Lyra", "enemy", [1, 1, 1, 0]),
    spend_point("aral_lyra_learn_b4_31536", ARAL, 31536, 1502, "Lyra", 7, "enemy", [2, 3, 1], 1),
    spend_point("aral_lyra_learn_b5_44931", ARAL, 44931, 1502, "Lyra", 8, "enemy", [2, 4, 1], 1),
    spend_point("aral_lyra_learn_c2_56504", ARAL, 56504, 1502, "Lyra", 9, "enemy", [2, 5, 1], 2),
    spend_point("aral_lyra_learn_a3_67554", ARAL, 67554, 1502, "Lyra", 10, "enemy", [2, 5, 2], 0),
    spend_point("aral_lyra_learn_a4_77390", ARAL, 77390, 1502, "Lyra", 11, "enemy", [3, 5, 2], 0),
    spend_point("aral_lyra_learn_c3_91696", ARAL, 91696, 1502, "Lyra", 12, "enemy", [4, 5, 2], 2),
    opening_ranks("aral_varya_opening_ranks_3813", ARAL, (3813, 3908), 1504, "Varya", "enemy", [0, 0, 0, 1]),
    spend_point("aral_varya_learn_b2_18710", ARAL, 18710, 1504, "Varya", 5, "enemy", [3, 1, 0], 1),
    spend_point("aral_varya_learn_a4_32458", ARAL, 32458, 1504, "Varya", 7, "enemy", [3, 2, 1], 0),
    spend_point("aral_varya_learn_a5_48851", ARAL, 48851, 1504, "Varya", 8, "enemy", [4, 2, 1], 0),
    spend_point("aral_varya_learn_c2_63991", ARAL, 63991, 1504, "Varya", 9, "enemy", [5, 2, 1], 2),
    spend_point("aral_varya_learn_b3_69020", ARAL, 69020, 1504, "Varya", 10, "enemy", [5, 2, 2], 1),
    spend_point("aral_varya_learn_b4_83544", ARAL, 83544, 1504, "Varya", 11, "enemy", [5, 3, 2], 1),
    spend_point("aral_varya_learn_c3_93032", ARAL, 93032, 1504, "Varya", 12, "enemy", [5, 4, 2], 2),
    opening_ranks("aral_lance_opening_ranks_4594", ARAL, (4594, 4646), 1505, "Lance", "enemy", [0, 1, 1, 1]),
    spend_point("aral_lance_learn_a2_13150", ARAL, 13150, 1505, "Lance", 5, "enemy", [1, 3, 0], 0),
    spend_point("aral_lance_learn_c1_30918", ARAL, 30918, 1505, "Lance", 7, "enemy", [2, 4, 0], 2),
    spend_point("aral_lance_learn_b5_41376", ARAL, 41376, 1505, "Lance", 8, "enemy", [2, 4, 1], 1),
    spend_point("aral_lance_learn_a3_49400", ARAL, 49400, 1505, "Lance", 9, "enemy", [2, 5, 1], 0),
    spend_point("aral_lance_learn_c2_62176", ARAL, 62176, 1505, "Lance", 10, "enemy", [3, 5, 1], 2),
    spend_point("aral_lance_learn_a4_77146", ARAL, 77146, 1505, "Lance", 11, "enemy", [3, 5, 2], 0),
    spend_point("aral_lance_learn_a5_91480", ARAL, 91480, 1505, "Lance", 12, "enemy", [4, 5, 2], 0),
    opening_ranks("aral_caine_opening_ranks_3224", ARAL_8033, (3224, 3367), 1500, "Caine", "enemy", [0, 1, 0, 0]),
    opening_ranks("aral_celeste_opening_ranks_2592", ARAL_8033, (2592, 2625), 1502, "Celeste", "enemy", [0, 0, 0, 1]),
    spend_point("aral_celeste_learn_b2_11130", ARAL_8033, 11130, 1502, "Celeste", 5, "enemy", [3, 1, 0], 1),
    spend_point("aral_celeste_learn_a4_24878", ARAL_8033, 24878, 1502, "Celeste", 7, "enemy", [3, 2, 1], 0),
    spend_point("aral_celeste_learn_a5_31786", ARAL_8033, 31786, 1502, "Celeste", 8, "enemy", [4, 2, 1], 0),
    spend_point("aral_celeste_learn_c2_38509", ARAL_8033, 38509, 1502, "Celeste", 9, "enemy", [5, 2, 1], 2),
    opening_ranks("aral_ylva_opening_ranks_2530", ARAL_8033, (2530, 2565), 1503, "Ylva", "teammate", [0, 1, 0, 1]),
    spend_point("aral_ylva_learn_c1_21388", ARAL_8033, 21388, 1503, "Ylva", 6, "teammate", [3, 2, 0], 2),
    spend_point("aral_ylva_learn_a5_36282", ARAL_8033, 36282, 1503, "Ylva", 8, "teammate", [4, 2, 1], 0),
    opening_ranks("aral_amael_opening_ranks_3268", ARAL_8033, (3268, 3346), 1504, "Amael", "enemy", [0, 0, 0, 1]),
    spend_point("aral_amael_learn_b2_10595", ARAL_8033, 10595, 1504, "Amael", 5, "enemy", [3, 1, 0], 1),
    spend_point("aral_amael_learn_a4_25109", ARAL_8033, 25109, 1504, "Amael", 7, "enemy", [3, 2, 1], 0),
    spend_point("aral_amael_learn_a5_32880", ARAL_8033, 32880, 1504, "Amael", 8, "enemy", [4, 2, 1], 0),
    opening_ranks("aral_reim_opening_ranks_2867", ARAL_8033, (2867, 2938), 1505, "Reim", "teammate", [0, 1, 0, 0]),
    spend_point("aral_reim_learn_a4_22671", ARAL_8033, 22671, 1505, "Reim", 7, "teammate", [3, 2, 1], 0),
    spend_point("aral_reim_learn_a5_29559", ARAL_8033, 29559, 1505, "Reim", 8, "teammate", [4, 2, 1], 0),
    spend_point("aral_reim_learn_c2_36369", ARAL_8033, 36369, 1505, "Reim", 9, "teammate", [5, 2, 1], 2),
    spend_point("aral_reim_learn_b3_44339", ARAL_8033, 44339, 1505, "Reim", 10, "teammate", [5, 2, 2], 1),
    opening_ranks("aral_amael_opening_ranks_5129", ARAL_B98D, (5129, 5628), 1500, "Amael", "teammate", [1, 0, 0, 0]),
    spend_point("aral_amael_learn_c1_18892", ARAL_B98D, 18892, 1500, "Amael", 6, "teammate", [3, 1, 0], 2),
    spend_point("aral_amael_learn_a4_19063", ARAL_B98D, 19063, 1500, "Amael", 6, "teammate", [3, 1, 1], 0),
    spend_point("aral_amael_learn_b2_23977", ARAL_B98D, 23977, 1500, "Amael", 7, "teammate", [4, 1, 1], 1),
    opening_ranks("aral_lance_opening_ranks_2914", ARAL_B98D, (2914, 3048), 1501, "Lance", "enemy", [0, 0, 1, 0]),
    spend_point("aral_lance_learn_b2_8442", ARAL_B98D, 8442, 1501, "Lance", 5, "enemy", [3, 1, 0], 1),
    spend_point("aral_lance_learn_a4_21381", ARAL_B98D, 21381, 1501, "Lance", 7, "enemy", [3, 2, 1], 0),
    opening_ranks("aral_inara_opening_ranks_4071", ARAL_B98D, (4071, 4119), 1503, "Inara", "enemy", [0, 0, 0, 1]),
    spend_point("aral_inara_learn_a4_16252", ARAL_B98D, 16252, 1503, "Inara", 6, "enemy", [3, 1, 1], 0),
    spend_point("aral_glaive_learn_a4_23494", ARAL_B98D, 23494, 1504, "Glaive", 7, "teammate", [3, 2, 1], 0),
    opening_ranks("aral_ringo_opening_ranks_2783", ARAL_B98D, (2783, 2854), 1505, "Ringo", "enemy", [0, 1, 1, 1]),
    spend_point("aral_ringo_learn_a2_8532", ARAL_B98D, 8532, 1505, "Ringo", 5, "enemy", [1, 3, 0], 0),
    spend_point("aral_ringo_learn_c1_15436", ARAL_B98D, 15436, 1505, "Ringo", 6, "enemy", [2, 3, 0], 2),
    spend_point("aral_ringo_learn_b4_22167", ARAL_B98D, 22167, 1505, "Ringo", 7, "enemy", [2, 3, 1], 1),
    opening_ranks("aral_ardan_opening_ranks_1836", ARAL_8454, (1836, 1907), 1500, "Ardan", "enemy", [1, 1, 1, 0]),
    spend_point("aral_ardan_learn_b4_24949", ARAL_8454, 24949, 1500, "Ardan", 7, "enemy", [2, 3, 1], 1),
    spend_point("aral_ardan_learn_b5_32496", ARAL_8454, 32496, 1500, "Ardan", 8, "enemy", [2, 4, 1], 1),
    spend_point("aral_ardan_learn_c2_42546", ARAL_8454, 42546, 1500, "Ardan", 9, "enemy", [2, 5, 1], 2),
    spend_point("aral_ardan_learn_c3_65631", ARAL_8454, 65631, 1500, "Ardan", 12, "enemy", [4, 5, 2], 2),
    opening_ranks("aral_hero016_opening_ranks_2090", ARAL_8454, (2090, 2180), 1501, "Hero016", "teammate", [1, 0, 1, 0]),
    spend_point("aral_hero016_learn_b3_8716", ARAL_8454, 8716, 1501, "Hero016", 5, "teammate", [2, 2, 0], 1),
    spend_point("aral_hero016_learn_b4_22399", ARAL_8454, 22399, 1501, "Hero016", 7, "teammate", [2, 3, 1], 1),
    spend_point("aral_hero016_learn_a3_46100", ARAL_8454, 46100, 1501, "Hero016", 10, "teammate", [2, 5, 2], 0),
    spend_point("aral_hero016_learn_a4_53008", ARAL_8454, 53008, 1501, "Hero016", 11, "teammate", [3, 5, 2], 0),
    opening_ranks("aral_lorelai_opening_ranks_4984", ARAL_8454, (4984, 5320), 1502, "Lorelai", "subject", [0, 0, 1, 1]),
    spend_point("aral_lorelai_learn_b3_12058", ARAL_8454, 12058, 1502, "Lorelai", 5, "subject", [2, 2, 0], 1),
    opening_ranks("aral_ringo_opening_ranks_1969", ARAL_8454, (1969, 2028), 1503, "Ringo", "teammate", [0, 0, 0, 1]),
    spend_point("aral_ringo_learn_b2_8596", ARAL_8454, 8596, 1503, "Ringo", 5, "teammate", [3, 1, 0], 1),
    spend_point("aral_ringo_learn_a4_21524", ARAL_8454, 21524, 1503, "Ringo", 7, "teammate", [3, 2, 1], 0),
    spend_point("aral_ringo_learn_b3_31147", ARAL_8454, 31147, 1503, "Ringo", 8, "teammate", [4, 2, 1], 1),
    spend_point("aral_ringo_learn_c2_39544", ARAL_8454, 39544, 1503, "Ringo", 9, "teammate", [4, 3, 1], 2),
    spend_point("aral_ringo_learn_a5_47123", ARAL_8454, 47123, 1503, "Ringo", 10, "teammate", [4, 3, 2], 0),
    spend_point("aral_ringo_learn_b4_56673", ARAL_8454, 56673, 1503, "Ringo", 11, "teammate", [5, 3, 2], 1),
    opening_ranks("aral_karas_opening_ranks_4347", ARAL_8454, (4347, 4457), 1504, "Karas", "enemy", [0, 1, 0, 1]),
    spend_point("aral_karas_learn_b3_8795", ARAL_8454, 8795, 1504, "Karas", 5, "enemy", [2, 2, 0], 1),
    spend_point("aral_karas_learn_b4_25382", ARAL_8454, 25382, 1504, "Karas", 7, "enemy", [2, 3, 1], 1),
    spend_point("aral_karas_learn_b5_33514", ARAL_8454, 33514, 1504, "Karas", 8, "enemy", [2, 4, 1], 1),
    spend_point("aral_karas_learn_c2_41978", ARAL_8454, 41978, 1504, "Karas", 9, "enemy", [2, 5, 1], 2),
    spend_point("aral_karas_learn_a3_47767", ARAL_8454, 47767, 1504, "Karas", 10, "enemy", [2, 5, 2], 0),
    spend_point("aral_karas_learn_a4_58302", ARAL_8454, 58302, 1504, "Karas", 11, "enemy", [3, 5, 2], 0),
    spend_point("aral_karas_learn_c3_61332", ARAL_8454, 61332, 1504, "Karas", 12, "enemy", [4, 5, 2], 2),
    opening_ranks("aral_blackfeather_opening_ranks_2850", ARAL_8454, (2850, 2921), 1505, "Blackfeather", "enemy", [0, 0, 0, 1]),
    spend_point("aral_blackfeather_learn_b2_13608", ARAL_8454, 13608, 1505, "Blackfeather", 5, "enemy", [3, 1, 0], 1),
    spend_point("aral_blackfeather_learn_a4_30993", ARAL_8454, 30993, 1505, "Blackfeather", 7, "enemy", [3, 2, 1], 0),
    spend_point("aral_blackfeather_learn_a5_41885", ARAL_8454, 41885, 1505, "Blackfeather", 8, "enemy", [4, 2, 1], 0),
    spend_point("aral_blackfeather_learn_c2_58293", ARAL_8454, 58293, 1505, "Blackfeather", 9, "enemy", [5, 2, 1], 2),
    spend_point("aral_blackfeather_learn_b3_82729", ARAL_8454, 82729, 1505, "Blackfeather", 10, "enemy", [5, 2, 2], 1),
    opening_ranks("aral_baptiste_opening_ranks_3661", ARAL_36D9, (3661, 3746), 1500, "Baptiste", "enemy", [0, 0, 1, 1]),
    spend_point("aral_baptiste_learn_a3_9287", ARAL_36D9, 9287, 1500, "Baptiste", 5, "enemy", [2, 2, 0], 0),
    spend_point("aral_baptiste_learn_a4_21200", ARAL_36D9, 21200, 1500, "Baptiste", 7, "enemy", [3, 2, 1], 0),
    opening_ranks("aral_hero009_opening_ranks_6457", ARAL_36D9, (6457, 6636), 1501, "Hero009", "subject", [1, 0, 1, 0]),
    spend_point("aral_hero009_learn_a3_13984", ARAL_36D9, 13984, 1501, "Hero009", 5, "subject", [2, 2, 0], 0),
    opening_ranks("aral_magnus_opening_ranks_3236", ARAL_36D9, (3236, 3339), 1502, "Magnus", "enemy", [1, 0, 1, 0]),
    opening_ranks("aral_vox_opening_ranks_3463", ARAL_36D9, (3463, 3544), 1503, "Vox", "enemy", [1, 1, 1, 0]),
    spend_point("aral_vox_learn_a2_9939", ARAL_36D9, 9939, 1503, "Vox", 5, "enemy", [1, 3, 0], 0),
    spend_point("aral_vox_learn_b4_20555", ARAL_36D9, 20555, 1503, "Vox", 7, "enemy", [2, 3, 1], 1),
    opening_ranks("aral_saw_opening_ranks_2423", ARAL_36D9, (2423, 2491), 1505, "SAW", "teammate", [0, 0, 1, 1]),
    opening_ranks("aral_hero010_opening_ranks_1721", ARAL_2BEC, (1721, 1724), 1501, "Hero010", "enemy", [0, 0, 0, 1]),
    spend_point("aral_hero010_learn_a4_25274", ARAL_2BEC, 25274, 1501, "Hero010", 7, "enemy", [3, 2, 1], 0),
    spend_point("aral_hero010_learn_a5_31753", ARAL_2BEC, 31753, 1501, "Hero010", 8, "enemy", [4, 2, 1], 0),
    spend_point("aral_hero010_learn_b3_42156", ARAL_2BEC, 42156, 1501, "Hero010", 9, "enemy", [5, 2, 1], 1),
    spend_point("aral_hero010_learn_b4_51896", ARAL_2BEC, 51896, 1501, "Hero010", 10, "enemy", [5, 3, 1], 1),
    opening_ranks("aral_varya_opening_ranks_4899", ARAL_2BEC, (4899, 5031), 1502, "Varya", "enemy", [0, 0, 0, 1]),
    spend_point("aral_varya_learn_b2_9229", ARAL_2BEC, 9229, 1502, "Varya", 5, "enemy", [3, 1, 0], 1),
    spend_point("aral_varya_learn_a4_30172", ARAL_2BEC, 30172, 1502, "Varya", 7, "enemy", [3, 2, 1], 0),
    spend_point("aral_varya_learn_a5_42745", ARAL_2BEC, 42745, 1502, "Varya", 8, "enemy", [4, 2, 1], 0),
    spend_point("aral_varya_learn_b3_53376", ARAL_2BEC, 53376, 1502, "Varya", 9, "enemy", [5, 2, 1], 1),
    opening_ranks("aral_caine_opening_ranks_2266", ARAL_2BEC, (2266, 2298), 1503, "Caine", "teammate", [0, 0, 0, 1]),
    spend_point("aral_caine_learn_b3_21460", ARAL_2BEC, 21460, 1503, "Caine", 7, "teammate", [4, 2, 0], 1),
    spend_point("aral_caine_learn_b5_51595", ARAL_2BEC, 51595, 1503, "Caine", 10, "teammate", [5, 4, 0], 1),
    opening_ranks("aral_yates_opening_ranks_2317", ARAL_2BEC, (2317, 2370), 1504, "Yates", "subject", [0, 0, 1, 1]),
    spend_point("aral_yates_learn_c1_23096", ARAL_2BEC, 23096, 1504, "Yates", 6, "subject", [2, 2, 0], 2),
    opening_ranks("aral_ylva_opening_ranks_1545", ARAL_2BEC, (1545, 1580), 1505, "Ylva", "enemy", [0, 1, 0, 0]),
    spend_point("aral_ylva_learn_a4_24641", ARAL_2BEC, 24641, 1505, "Ylva", 7, "enemy", [3, 2, 1], 0),
    spend_point("aral_ylva_learn_b4_46232", ARAL_2BEC, 46232, 1505, "Ylva", 9, "enemy", [4, 3, 1], 1),
    opening_ranks("aral_blackfeather_opening_ranks_3838", ARAL_2F70, (3838, 3841), 1501, "Blackfeather", "enemy", [0, 1, 1, 1]),
    spend_point("aral_blackfeather_learn_b4_26056", ARAL_2F70, 26056, 1501, "Blackfeather", 7, "enemy", [2, 3, 1], 1),
    spend_point("aral_blackfeather_learn_b5_34750", ARAL_2F70, 34750, 1501, "Blackfeather", 8, "enemy", [2, 4, 1], 1),
    spend_point("aral_blackfeather_learn_c2_40973", ARAL_2F70, 40973, 1501, "Blackfeather", 9, "enemy", [2, 5, 1], 2),
    opening_ranks("aral_skye_opening_ranks_5700", ARAL_2F70, (5700, 5859), 1502, "Skye", "teammate", [0, 0, 0, 1]),
    spend_point("aral_skye_learn_b2_9542", ARAL_2F70, 9542, 1502, "Skye", 5, "teammate", [3, 1, 0], 1),
    spend_point("aral_skye_learn_a4_27251", ARAL_2F70, 27251, 1502, "Skye", 7, "teammate", [3, 2, 1], 0),
    spend_point("aral_skye_learn_a5_35604", ARAL_2F70, 35604, 1502, "Skye", 8, "teammate", [4, 2, 1], 0),
    opening_ranks("aral_gwen_opening_ranks_4666", ARAL_2F70, (4666, 4741), 1503, "Gwen", "enemy", [0, 1, 0, 0]),
    spend_point("aral_gwen_learn_b2_10691", ARAL_2F70, 10691, 1503, "Gwen", 5, "enemy", [3, 1, 0], 1),
    spend_point("aral_gwen_learn_c1_19441", ARAL_2F70, 19441, 1503, "Gwen", 6, "enemy", [3, 2, 0], 2),
    spend_point("aral_gwen_learn_a4_27143", ARAL_2F70, 27143, 1503, "Gwen", 7, "enemy", [3, 2, 1], 0),
    spend_point("aral_gwen_learn_a5_40972", ARAL_2F70, 40972, 1503, "Gwen", 8, "enemy", [4, 2, 1], 0),
    opening_ranks("aral_ylva_opening_ranks_4266", ARAL_2F70, (4266, 4399), 1504, "Ylva", "enemy", [1, 0, 1, 1]),
    spend_point("aral_ylva_learn_c1_18355", ARAL_2F70, 18355, 1504, "Ylva", 6, "enemy", [2, 3, 0], 2),
    spend_point("aral_ylva_learn_b4_25954", ARAL_2F70, 25954, 1504, "Ylva", 7, "enemy", [2, 3, 1], 1),
    spend_point("aral_ylva_learn_b5_37295", ARAL_2F70, 37295, 1504, "Ylva", 8, "enemy", [2, 4, 1], 1),
    opening_ranks("aral_idris_opening_ranks_3207", ARAL_2F70, (3207, 3287), 1505, "Idris", "subject", [1, 1, 1, 0]),
    spend_point("aral_idris_learn_a2_23481", ARAL_2F70, 23481, 1505, "Idris", 6, "subject", [1, 3, 0], 0),
    spend_point("aral_idris_learn_c1_23801", ARAL_2F70, 23801, 1505, "Idris", 6, "subject", [2, 3, 0], 2),
    spend_point("aral_idris_learn_b4_31201", ARAL_2F70, 31201, 1505, "Idris", 7, "subject", [2, 3, 1], 1),
    income_tick("aral_varya_recovery_7384", ARAL, (7384, 7387), 1504, "Varya", 4, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=False),
    income_tick("aral_lyra_recovery_7767", ARAL, (7767, 7770), 1502, "Lyra", 4, "enemy",
                [538, 462, 472, 473], hp=True, energy=True, growth=False),
    income_tick("aral_lyra_growth_11855", ARAL, (11855, 11860), 1502, "Lyra", 4, "enemy",
                [538, 462, 472, 473], hp=True, energy=True, growth=True),
    income_tick("aral_lyra_recovery_12315", ARAL, (12315, 12318), 1502, "Lyra", 5, "enemy",
                [538, 462, 472, 473], hp=True, energy=True, growth=False),
    income_tick("aral_varya_growth_12422", ARAL, (12422, 12427), 1504, "Varya", 4, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=True),
    income_tick("aral_varya_recovery_12455", ARAL, (12455, 12458), 1504, "Varya", 5, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=False),
    income_tick("aral_lyra_growth_21908", ARAL, (21908, 21913), 1502, "Lyra", 5, "enemy",
                [538, 462, 472, 473], hp=True, energy=True, growth=True),
    income_tick("aral_varya_growth_21974", ARAL, (21974, 21979), 1504, "Varya", 5, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=True),
    income_tick("aral_varya_recovery_22003", ARAL, (22003, 22006), 1504, "Varya", 6, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=False),
    income_tick("aral_lyra_recovery_22161", ARAL, (22161, 22164), 1502, "Lyra", 6, "enemy",
                [538, 462, 472, 473], hp=True, energy=True, growth=False),
    income_tick("aral_lyra_growth_31437", ARAL, (31437, 31442), 1502, "Lyra", 6, "enemy",
                [538, 462, 472, 473], hp=True, energy=True, growth=True),
    income_tick("aral_lyra_recovery_31596", ARAL, (31596, 31599), 1502, "Lyra", 7, "enemy",
                [538, 462, 472, 473], hp=True, energy=True, growth=False),
    income_tick("aral_varya_growth_32141", ARAL, (32141, 32146), 1504, "Varya", 6, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=True),
    income_tick("aral_varya_recovery_32158", ARAL, (32158, 32161), 1504, "Varya", 7, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=False),
    income_tick("aral_lyra_growth_43278", ARAL, (43278, 43282), 1502, "Lyra", 7, "enemy",
                [538, 462, 472, 473], hp=False, energy=True, growth=True),
    income_tick("aral_lorelai_growth_44054", ARAL, (44054, 44058), 1503, "Lorelai", 6, "subject",
                [505, 461], hp=True, energy=False, growth=True),
    income_tick("aral_varya_growth_46540", ARAL, (46540, 46544), 1504, "Varya", 7, "enemy",
                [477, 465, 509, 474], hp=False, energy=True, growth=True),
    income_tick("aral_varya_recovery_48270", ARAL, (48270, 48273), 1504, "Varya", 8, "enemy",
                [477, 465, 509, 474], hp=True, energy=True, growth=False),
    income_tick("aral_lyra_recovery_53252", ARAL, (53252, 53255), 1502, "Lyra", 8, "enemy",
                [538, 472, 473, 523, 509, 477], hp=True, energy=True, growth=False),
    income_tick("aral_lyra_growth_56249", ARAL, (56249, 56253), 1502, "Lyra", 8, "enemy",
                [538, 472, 473, 523, 509, 477], hp=False, energy=True, growth=True),
    income_tick("aral_varya_growth_56548", ARAL, (56548, 56553), 1504, "Varya", 8, "enemy",
                [477, 465, 509, 474], hp=True, energy=True, growth=True),
    income_tick("aral_varya_recovery_56567", ARAL, (56567, 56570), 1504, "Varya", 9, "enemy",
                [477, 465, 509, 474], hp=True, energy=True, growth=False),
    income_tick("aral_lorelai_growth_60686", ARAL, (60686, 60690), 1503, "Lorelai", 7, "subject",
                [505, 461], hp=True, energy=False, growth=True),
    income_tick("aral_lyra_recovery_66012", ARAL, (66012, 66015), 1502, "Lyra", 9, "enemy",
                [473, 523, 509, 490, 487], hp=True, energy=True, growth=False),
    income_tick("aral_lyra_growth_67201", ARAL, (67201, 67206), 1502, "Lyra", 9, "enemy",
                [473, 523, 509, 490, 487], hp=True, energy=True, growth=True),
    income_tick("aral_lyra_recovery_67406", ARAL, (67406, 67409), 1502, "Lyra", 10, "enemy",
                [473, 523, 509, 490, 487], hp=True, energy=True, growth=False),
    income_tick("aral_varya_growth_68536", ARAL, (68536, 68540), 1504, "Varya", 9, "enemy",
                [477, 465, 509, 511, 459, 459], hp=False, energy=True, growth=True),
    income_tick("aral_varya_recovery_71364", ARAL, (71364, 71367), 1504, "Varya", 10, "enemy",
                [477, 465, 509, 511, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_lyra_growth_76324", ARAL, (76324, 76329), 1502, "Lyra", 10, "enemy",
                [473, 523, 509, 490, 487], hp=True, energy=True, growth=True),
    income_tick("aral_lyra_recovery_76538", ARAL, (76538, 76541), 1502, "Lyra", 11, "enemy",
                [473, 523, 509, 490, 487], hp=True, energy=True, growth=False),
    income_tick("aral_varya_recovery_85227", ARAL, (85227, 85230), 1504, "Varya", 11, "enemy",
                [477, 465, 509, 511, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_lyra_growth_91190", ARAL, (91190, 91194), 1502, "Lyra", 11, "enemy",
                [523, 509, 490, 487, 525, 510], hp=False, energy=True, growth=True),
    income_tick("aral_varya_growth_92832", ARAL, (92832, 92836), 1504, "Varya", 11, "enemy",
                [477, 465, 509, 511, 459, 459], hp=True, energy=False, growth=True),
    income_tick("aral_reim_recovery_4441", ARAL_8033, (4441, 4444), 1505, "Reim", 4, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_ylva_recovery_4448", ARAL_8033, (4448, 4451), 1503, "Ylva", 4, "teammate",
                [505, 500], hp=True, energy=True, growth=False),
    income_tick("aral_celeste_recovery_4452", ARAL_8033, (4452, 4455), 1502, "Celeste", 4, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=False),
    income_tick("aral_amael_recovery_4635", ARAL_8033, (4635, 4638), 1504, "Amael", 4, "enemy",
                [502, 518], hp=True, energy=True, growth=False),
    income_tick("aral_reim_growth_9058", ARAL_8033, (9058, 9063), 1505, "Reim", 4, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=True),
    income_tick("aral_reim_recovery_9208", ARAL_8033, (9208, 9211), 1505, "Reim", 5, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_celeste_growth_9916", ARAL_8033, (9916, 9921), 1502, "Celeste", 4, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=True),
    income_tick("aral_celeste_recovery_10121", ARAL_8033, (10121, 10124), 1502, "Celeste", 5, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=False),
    income_tick("aral_amael_growth_10400", ARAL_8033, (10400, 10405), 1504, "Amael", 4, "enemy",
                [502, 518], hp=True, energy=True, growth=True),
    income_tick("aral_amael_recovery_10620", ARAL_8033, (10620, 10623), 1504, "Amael", 5, "enemy",
                [502, 518], hp=True, energy=True, growth=False),
    income_tick("aral_caine_growth_11165", ARAL_8033, (11165, 11169), 1500, "Caine", 4, "enemy",
                [477, 505, 499, 473], hp=True, energy=False, growth=True),
    income_tick("aral_ylva_recovery_13371", ARAL_8033, (13371, 13374), 1503, "Ylva", 5, "teammate",
                [505, 500, 463], hp=True, energy=True, growth=False),
    income_tick("aral_reim_growth_15533", ARAL_8033, (15533, 15538), 1505, "Reim", 5, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=True),
    income_tick("aral_reim_recovery_15642", ARAL_8033, (15642, 15645), 1505, "Reim", 6, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_celeste_growth_16729", ARAL_8033, (16729, 16734), 1502, "Celeste", 5, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=True),
    income_tick("aral_amael_growth_17052", ARAL_8033, (17052, 17057), 1504, "Amael", 5, "enemy",
                [502, 518], hp=True, energy=True, growth=True),
    income_tick("aral_celeste_recovery_17058", ARAL_8033, (17058, 17061), 1502, "Celeste", 6, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=False),
    income_tick("aral_amael_recovery_17286", ARAL_8033, (17286, 17289), 1504, "Amael", 6, "enemy",
                [502, 518], hp=True, energy=True, growth=False),
    income_tick("aral_caine_growth_17894", ARAL_8033, (17894, 17898), 1500, "Caine", 5, "enemy",
                [477, 505, 499, 473], hp=True, energy=False, growth=True),
    income_tick("aral_ylva_growth_19184", ARAL_8033, (19184, 19188), 1503, "Ylva", 5, "teammate",
                [505, 500, 463], hp=False, energy=True, growth=True),
    income_tick("aral_reim_growth_22493", ARAL_8033, (22493, 22498), 1505, "Reim", 6, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=True),
    income_tick("aral_ylva_recovery_22726", ARAL_8033, (22726, 22729), 1503, "Ylva", 6, "teammate",
                [505, 500, 463], hp=True, energy=True, growth=False),
    income_tick("aral_reim_recovery_22750", ARAL_8033, (22750, 22753), 1505, "Reim", 7, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_celeste_growth_23972", ARAL_8033, (23972, 23977), 1502, "Celeste", 6, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=True),
    income_tick("aral_celeste_recovery_24083", ARAL_8033, (24083, 24086), 1502, "Celeste", 7, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=False),
    income_tick("aral_caine_growth_24747", ARAL_8033, (24747, 24751), 1500, "Caine", 6, "enemy",
                [477, 505, 499, 473], hp=True, energy=False, growth=True),
    income_tick("aral_amael_growth_24998", ARAL_8033, (24998, 25003), 1504, "Amael", 6, "enemy",
                [502, 518], hp=True, energy=True, growth=True),
    income_tick("aral_amael_recovery_25130", ARAL_8033, (25130, 25133), 1504, "Amael", 7, "enemy",
                [502, 518], hp=True, energy=True, growth=False),
    income_tick("aral_ylva_growth_25496", ARAL_8033, (25496, 25500), 1503, "Ylva", 6, "teammate",
                [505, 500, 463], hp=True, energy=False, growth=True),
    income_tick("aral_reim_growth_29473", ARAL_8033, (29473, 29478), 1505, "Reim", 7, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=True),
    income_tick("aral_reim_recovery_29604", ARAL_8033, (29604, 29607), 1505, "Reim", 8, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_ylva_recovery_30617", ARAL_8033, (30617, 30620), 1503, "Ylva", 7, "teammate",
                [505, 500, 463], hp=True, energy=True, growth=False),
    income_tick("aral_celeste_growth_30621", ARAL_8033, (30621, 30626), 1502, "Celeste", 7, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=True),
    income_tick("aral_celeste_recovery_30826", ARAL_8033, (30826, 30829), 1502, "Celeste", 8, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=False),
    income_tick("aral_caine_growth_31621", ARAL_8033, (31621, 31625), 1500, "Caine", 7, "enemy",
                [477, 505, 499, 473], hp=True, energy=False, growth=True),
    income_tick("aral_amael_growth_32669", ARAL_8033, (32669, 32674), 1504, "Amael", 7, "enemy",
                [502, 518], hp=True, energy=True, growth=True),
    income_tick("aral_amael_recovery_32905", ARAL_8033, (32905, 32908), 1504, "Amael", 8, "enemy",
                [502, 518], hp=True, energy=True, growth=False),
    income_tick("aral_ylva_growth_36202", ARAL_8033, (36202, 36206), 1503, "Ylva", 7, "teammate",
                [505, 500, 463], hp=False, energy=True, growth=True),
    income_tick("aral_reim_growth_36236", ARAL_8033, (36236, 36241), 1505, "Reim", 8, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=True),
    income_tick("aral_ylva_recovery_36423", ARAL_8033, (36423, 36426), 1503, "Ylva", 8, "teammate",
                [505, 500, 463], hp=True, energy=True, growth=False),
    income_tick("aral_reim_recovery_36454", ARAL_8033, (36454, 36457), 1505, "Reim", 9, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_celeste_growth_38191", ARAL_8033, (38191, 38196), 1502, "Celeste", 8, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=True),
    income_tick("aral_celeste_recovery_38299", ARAL_8033, (38299, 38302), 1502, "Celeste", 9, "enemy",
                [512, 459, 472, 477], hp=True, energy=True, growth=False),
    income_tick("aral_caine_growth_40157", ARAL_8033, (40157, 40161), 1500, "Caine", 8, "enemy",
                [477, 505, 499, 473], hp=True, energy=False, growth=True),
    income_tick("aral_reim_growth_44264", ARAL_8033, (44264, 44269), 1505, "Reim", 9, "teammate",
                [490, 522, 485, 510, 462], hp=True, energy=True, growth=True),
    income_tick("aral_reim_recovery_44425", ARAL_8033, (44425, 44428), 1505, "Reim", 10, "teammate",
                [490, 522, 485, 510, 462], hp=True, energy=True, growth=False),
    income_tick("aral_ylva_growth_45006", ARAL_8033, (45006, 45010), 1503, "Ylva", 8, "teammate",
                [505, 500, 463], hp=False, energy=True, growth=True),
    income_tick("aral_glaive_recovery_5920", ARAL_B98D, (5920, 5923), 1504, "Glaive", 4, "teammate",
                [505, 500], hp=True, energy=True, growth=False),
    income_tick("aral_amael_recovery_6644", ARAL_B98D, (6644, 6647), 1500, "Amael", 4, "teammate",
                [458, 499, 460, 477, 504], hp=True, energy=True, growth=False),
    income_tick("aral_ringo_recovery_6793", ARAL_B98D, (6793, 6796), 1505, "Ringo", 4, "enemy",
                [472, 500, 458, 460], hp=True, energy=True, growth=False),
    income_tick("aral_inara_recovery_7002", ARAL_B98D, (7002, 7005), 1503, "Inara", 4, "enemy",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_ringo_growth_8235", ARAL_B98D, (8235, 8239), 1505, "Ringo", 4, "enemy",
                [472, 500, 458, 460], hp=False, energy=True, growth=True),
    income_tick("aral_inara_growth_8945", ARAL_B98D, (8945, 8949), 1503, "Inara", 4, "enemy",
                [490, 459, 459], hp=True, energy=False, growth=True),
    income_tick("aral_inara_recovery_9983", ARAL_B98D, (9983, 9986), 1503, "Inara", 5, "enemy",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_amael_growth_10156", ARAL_B98D, (10156, 10160), 1500, "Amael", 4, "teammate",
                [458, 499, 460, 477, 504], hp=False, energy=True, growth=True),
    income_tick("aral_glaive_growth_10441", ARAL_B98D, (10441, 10445), 1504, "Glaive", 4, "teammate",
                [505, 500], hp=True, energy=False, growth=True),
    income_tick("aral_ringo_recovery_11943", ARAL_B98D, (11943, 11946), 1505, "Ringo", 5, "enemy",
                [472, 500, 458, 460], hp=True, energy=True, growth=False),
    income_tick("aral_glaive_recovery_12365", ARAL_B98D, (12365, 12368), 1504, "Glaive", 5, "teammate",
                [505, 500], hp=True, energy=True, growth=False),
    income_tick("aral_glaive_growth_14338", ARAL_B98D, (14338, 14343), 1504, "Glaive", 5, "teammate",
                [505, 500], hp=True, energy=True, growth=True),
    income_tick("aral_glaive_recovery_14455", ARAL_B98D, (14455, 14458), 1504, "Glaive", 6, "teammate",
                [505, 500], hp=True, energy=True, growth=False),
    income_tick("aral_ringo_growth_15314", ARAL_B98D, (15314, 15318), 1505, "Ringo", 5, "enemy",
                [472, 500, 458, 460], hp=False, energy=True, growth=True),
    income_tick("aral_ringo_recovery_15414", ARAL_B98D, (15414, 15417), 1505, "Ringo", 6, "enemy",
                [472, 500, 458, 460], hp=True, energy=True, growth=False),
    income_tick("aral_inara_growth_15784", ARAL_B98D, (15784, 15789), 1503, "Inara", 5, "enemy",
                [490, 459, 459], hp=True, energy=True, growth=True),
    income_tick("aral_inara_recovery_16737", ARAL_B98D, (16737, 16740), 1503, "Inara", 6, "enemy",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_amael_recovery_20667", ARAL_B98D, (20667, 20670), 1500, "Amael", 6, "teammate",
                [460, 477, 504, 505, 500], hp=True, energy=True, growth=False),
    income_tick("aral_ringo_growth_21882", ARAL_B98D, (21882, 21887), 1505, "Ringo", 6, "enemy",
                [472, 500, 458, 460], hp=True, energy=True, growth=True),
    income_tick("aral_glaive_growth_21888", ARAL_B98D, (21888, 21892), 1504, "Glaive", 6, "teammate",
                [505, 500], hp=False, energy=True, growth=True),
    income_tick("aral_ringo_recovery_22027", ARAL_B98D, (22027, 22030), 1505, "Ringo", 7, "enemy",
                [472, 500, 458, 460], hp=True, energy=True, growth=False),
    income_tick("aral_amael_growth_23877", ARAL_B98D, (23877, 23882), 1500, "Amael", 6, "teammate",
                [460, 477, 504, 505, 500], hp=True, energy=True, growth=True),
    income_tick("aral_amael_recovery_24012", ARAL_B98D, (24012, 24015), 1500, "Amael", 7, "teammate",
                [460, 477, 504, 505, 500], hp=True, energy=True, growth=False),
    income_tick("aral_inara_recovery_27770", ARAL_B98D, (27770, 27773), 1503, "Inara", 7, "enemy",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_glaive_recovery_28545", ARAL_B98D, (28545, 28548), 1504, "Glaive", 7, "teammate",
                [505, 500, 491], hp=True, energy=True, growth=False),
    income_tick("aral_ringo_recovery_4213", ARAL_8454, (4213, 4216), 1503, "Ringo", 4, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_karas_recovery_5942", ARAL_8454, (5942, 5945), 1504, "Karas", 4, "enemy",
                [459, 477, 463], hp=True, energy=True, growth=False),
    income_tick("aral_ringo_growth_8402", ARAL_8454, (8402, 8407), 1503, "Ringo", 4, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=True),
    income_tick("aral_hero016_growth_8410", ARAL_8454, (8410, 8414), 1501, "Hero016", 4, "teammate",
                [513, 477, 475], hp=True, energy=False, growth=True),
    income_tick("aral_karas_growth_8607", ARAL_8454, (8607, 8612), 1504, "Karas", 4, "enemy",
                [459, 477, 463], hp=True, energy=True, growth=True),
    income_tick("aral_ringo_recovery_8613", ARAL_8454, (8613, 8616), 1503, "Ringo", 5, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_ardan_growth_8622", ARAL_8454, (8622, 8626), 1500, "Ardan", 4, "enemy",
                [458, 458, 504, 501, 469], hp=True, energy=False, growth=True),
    income_tick("aral_karas_recovery_8827", ARAL_8454, (8827, 8830), 1504, "Karas", 5, "enemy",
                [459, 477, 463], hp=True, energy=True, growth=False),
    income_tick("aral_lorelai_growth_11091", ARAL_8454, (11091, 11095), 1502, "Lorelai", 4, "subject",
                [505, 461], hp=False, energy=True, growth=True),
    income_tick("aral_ringo_growth_13503", ARAL_8454, (13503, 13508), 1503, "Ringo", 5, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=True),
    income_tick("aral_ringo_recovery_13647", ARAL_8454, (13647, 13650), 1503, "Ringo", 6, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_hero016_growth_15424", ARAL_8454, (15424, 15428), 1501, "Hero016", 5, "teammate",
                [513, 477, 475], hp=True, energy=False, growth=True),
    income_tick("aral_ardan_growth_17116", ARAL_8454, (17116, 17120), 1500, "Ardan", 5, "enemy",
                [458, 458, 504, 501, 469], hp=True, energy=False, growth=True),
    income_tick("aral_karas_recovery_18633", ARAL_8454, (18633, 18636), 1504, "Karas", 6, "enemy",
                [477, 509, 467], hp=True, energy=True, growth=False),
    income_tick("aral_lorelai_growth_20834", ARAL_8454, (20834, 20838), 1502, "Lorelai", 5, "subject",
                [505, 461], hp=True, energy=False, growth=True),
    income_tick("aral_ringo_growth_21369", ARAL_8454, (21369, 21374), 1503, "Ringo", 6, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=True),
    income_tick("aral_ringo_recovery_21538", ARAL_8454, (21538, 21541), 1503, "Ringo", 7, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_hero016_growth_21777", ARAL_8454, (21777, 21781), 1501, "Hero016", 6, "teammate",
                [513, 477, 475], hp=True, energy=False, growth=True),
    income_tick("aral_lorelai_recovery_22210", ARAL_8454, (22210, 22213), 1502, "Lorelai", 6, "subject",
                [505, 461], hp=True, energy=True, growth=False),
    income_tick("aral_ardan_growth_24768", ARAL_8454, (24768, 24772), 1500, "Ardan", 6, "enemy",
                [458, 458, 504, 501, 469], hp=True, energy=False, growth=True),
    income_tick("aral_karas_growth_25135", ARAL_8454, (25135, 25140), 1504, "Karas", 6, "enemy",
                [477, 509, 467], hp=True, energy=True, growth=True),
    income_tick("aral_karas_recovery_25399", ARAL_8454, (25399, 25402), 1504, "Karas", 7, "enemy",
                [477, 509, 467], hp=True, energy=True, growth=False),
    income_tick("aral_hero016_growth_30051", ARAL_8454, (30051, 30055), 1501, "Hero016", 7, "teammate",
                [513, 477, 475], hp=True, energy=False, growth=True),
    income_tick("aral_ringo_growth_31005", ARAL_8454, (31005, 31010), 1503, "Ringo", 7, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=True),
    income_tick("aral_ringo_recovery_31170", ARAL_8454, (31170, 31173), 1503, "Ringo", 8, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_ardan_growth_32263", ARAL_8454, (32263, 32267), 1500, "Ardan", 7, "enemy",
                [458, 458, 504, 501, 469], hp=True, energy=False, growth=True),
    income_tick("aral_karas_growth_33289", ARAL_8454, (33289, 33293), 1504, "Karas", 7, "enemy",
                [477, 509, 467], hp=False, energy=True, growth=True),
    income_tick("aral_karas_recovery_34393", ARAL_8454, (34393, 34396), 1504, "Karas", 8, "enemy",
                [477, 509, 467], hp=True, energy=True, growth=False),
    income_tick("aral_lorelai_recovery_34401", ARAL_8454, (34401, 34404), 1502, "Lorelai", 7, "subject",
                [505, 461], hp=True, energy=True, growth=False),
    income_tick("aral_hero016_growth_39175", ARAL_8454, (39175, 39179), 1501, "Hero016", 8, "teammate",
                [513, 477, 475], hp=True, energy=False, growth=True),
    income_tick("aral_ringo_growth_39333", ARAL_8454, (39333, 39338), 1503, "Ringo", 8, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=True),
    income_tick("aral_ringo_recovery_39594", ARAL_8454, (39594, 39597), 1503, "Ringo", 9, "teammate",
                [490, 459, 459], hp=True, energy=True, growth=False),
    income_tick("aral_ardan_growth_41024", ARAL_8454, (41024, 41028), 1500, "Ardan", 8, "enemy",
                [458, 458, 504, 501, 469], hp=True, energy=False, growth=True),
    income_tick("aral_karas_growth_41813", ARAL_8454, (41813, 41818), 1504, "Karas", 8, "enemy",
                [477, 509, 467], hp=True, energy=True, growth=True),
    income_tick("aral_karas_recovery_41961", ARAL_8454, (41961, 41964), 1504, "Karas", 9, "enemy",
                [477, 509, 467], hp=True, energy=True, growth=False),
    income_tick("aral_ardan_growth_45578", ARAL_8454, (45578, 45582), 1500, "Ardan", 9, "enemy",
                [458, 458, 504, 501, 469], hp=True, energy=False, growth=True),
    income_tick("aral_hero016_growth_45835", ARAL_8454, (45835, 45839), 1501, "Hero016", 9, "teammate",
                [513, 477, 475], hp=True, energy=False, growth=True),
    income_tick("aral_ringo_growth_46997", ARAL_8454, (46997, 47001), 1503, "Ringo", 9, "teammate",
                [490, 465, 465, 463, 499], hp=False, energy=True, growth=True),
    income_tick("aral_karas_growth_47668", ARAL_8454, (47668, 47673), 1504, "Karas", 9, "enemy",
                [477, 509, 467], hp=True, energy=True, growth=True),
    income_tick("aral_karas_recovery_47774", ARAL_8454, (47774, 47777), 1504, "Karas", 10, "enemy",
                [477, 509, 467], hp=True, energy=True, growth=False),
    income_tick("aral_ringo_recovery_49538", ARAL_8454, (49538, 49541), 1503, "Ringo", 10, "teammate",
                [490, 465, 465, 463, 499], hp=True, energy=True, growth=False),
    income_tick("aral_hero016_growth_52859", ARAL_8454, (52859, 52863), 1501, "Hero016", 10, "teammate",
                [513, 477, 475], hp=True, energy=False, growth=True),
    income_tick("aral_ringo_growth_56469", ARAL_8454, (56469, 56474), 1503, "Ringo", 10, "teammate",
                [490, 465, 465, 463, 499], hp=True, energy=True, growth=True),
    income_tick("aral_ringo_recovery_56619", ARAL_8454, (56619, 56622), 1503, "Ringo", 11, "teammate",
                [490, 465, 465, 463, 499], hp=True, energy=True, growth=False),
    income_tick("aral_karas_growth_57432", ARAL_8454, (57432, 57436), 1504, "Karas", 10, "enemy",
                [477, 509, 485, 523, 512, 462], hp=False, energy=True, growth=True),
    income_tick("aral_karas_recovery_57742", ARAL_8454, (57742, 57745), 1504, "Karas", 11, "enemy",
                [477, 509, 485, 523, 512, 462], hp=True, energy=True, growth=False),
    income_tick("aral_hero016_growth_59445", ARAL_8454, (59445, 59449), 1501, "Hero016", 11, "teammate",
                [513, 477, 475], hp=True, energy=False, growth=True),
    income_tick("aral_karas_growth_61185", ARAL_8454, (61185, 61190), 1504, "Karas", 11, "enemy",
                [477, 509, 485, 523, 512, 462], hp=True, energy=True, growth=True),
    income_tick("aral_lorelai_recovery_65404", ARAL_8454, (65404, 65407), 1502, "Lorelai", 9, "subject",
                [505, 461], hp=True, energy=True, growth=False),
    income_tick("aral_lorelai_growth_65670", ARAL_8454, (65670, 65675), 1502, "Lorelai", 9, "subject",
                [505, 461], hp=True, energy=True, growth=True),
    income_tick("aral_lorelai_recovery_65918", ARAL_8454, (65918, 65921), 1502, "Lorelai", 10, "subject",
                [505, 461], hp=True, energy=True, growth=False),
    income_tick("aral_lorelai_growth_76418", ARAL_8454, (76418, 76422), 1502, "Lorelai", 10, "subject",
                [505, 461], hp=True, energy=False, growth=True),
    income_tick("aral_magnus_recovery_4705", ARAL_36D9, (4705, 4708), 1502, "Magnus", 4, "enemy",
                [462, 512, 472], hp=True, energy=True, growth=False),
    income_tick("aral_vox_recovery_5716", ARAL_36D9, (5716, 5719), 1503, "Vox", 4, "enemy",
                [490, 499, 459], hp=True, energy=True, growth=False),
    income_tick("aral_baptiste_recovery_7736", ARAL_36D9, (7736, 7739), 1500, "Baptiste", 4, "enemy",
                [505, 499, 460, 477], hp=True, energy=True, growth=False),
    income_tick("aral_vox_growth_8614", ARAL_36D9, (8614, 8618), 1503, "Vox", 4, "enemy",
                [490, 499, 459], hp=False, energy=True, growth=True),
    income_tick("aral_magnus_growth_8619", ARAL_36D9, (8619, 8624), 1502, "Magnus", 4, "enemy",
                [462, 512, 472], hp=True, energy=True, growth=True),
    income_tick("aral_saw_growth_8939", ARAL_36D9, (8939, 8943), 1505, "SAW", 4, "teammate",
                [505, 500], hp=True, energy=False, growth=True),
    income_tick("aral_vox_recovery_8946", ARAL_36D9, (8946, 8949), 1503, "Vox", 5, "enemy",
                [490, 499, 459], hp=True, energy=True, growth=False),
    income_tick("aral_baptiste_growth_8957", ARAL_36D9, (8957, 8962), 1500, "Baptiste", 4, "enemy",
                [505, 499, 460, 477], hp=True, energy=True, growth=True),
    income_tick("aral_baptiste_recovery_9123", ARAL_36D9, (9123, 9126), 1500, "Baptiste", 5, "enemy",
                [505, 499, 460, 477], hp=True, energy=True, growth=False),
    income_tick("aral_magnus_recovery_9704", ARAL_36D9, (9704, 9707), 1502, "Magnus", 5, "enemy",
                [462, 512, 472], hp=True, energy=True, growth=False),
    income_tick("aral_hero009_growth_10317", ARAL_36D9, (10317, 10321), 1501, "Hero009", 4, "subject",
                [513, 477, 475], hp=True, energy=False, growth=True),
    income_tick("aral_vox_growth_13919", ARAL_36D9, (13919, 13924), 1503, "Vox", 5, "enemy",
                [490, 499, 459], hp=True, energy=True, growth=True),
    income_tick("aral_baptiste_growth_13931", ARAL_36D9, (13931, 13936), 1500, "Baptiste", 5, "enemy",
                [505, 499, 460, 477], hp=True, energy=True, growth=True),
    income_tick("aral_vox_recovery_14242", ARAL_36D9, (14242, 14245), 1503, "Vox", 6, "enemy",
                [490, 499, 459], hp=True, energy=True, growth=False),
    income_tick("aral_baptiste_recovery_14254", ARAL_36D9, (14254, 14257), 1500, "Baptiste", 6, "enemy",
                [505, 499, 460, 477], hp=True, energy=True, growth=False),
    income_tick("aral_magnus_growth_14590", ARAL_36D9, (14590, 14595), 1502, "Magnus", 5, "enemy",
                [462, 512, 472], hp=True, energy=True, growth=True),
    income_tick("aral_magnus_recovery_14698", ARAL_36D9, (14698, 14701), 1502, "Magnus", 6, "enemy",
                [462, 512, 472], hp=True, energy=True, growth=False),
    income_tick("aral_vox_growth_20418", ARAL_36D9, (20418, 20423), 1503, "Vox", 6, "enemy",
                [490, 499, 459], hp=True, energy=True, growth=True),
    income_tick("aral_vox_recovery_20562", ARAL_36D9, (20562, 20565), 1503, "Vox", 7, "enemy",
                [490, 499, 459], hp=True, energy=True, growth=False),
    income_tick("aral_baptiste_growth_20919", ARAL_36D9, (20919, 20924), 1500, "Baptiste", 6, "enemy",
                [505, 499, 460, 477], hp=True, energy=True, growth=True),
    income_tick("aral_baptiste_recovery_21027", ARAL_36D9, (21027, 21030), 1500, "Baptiste", 7, "enemy",
                [505, 499, 460, 477], hp=True, energy=True, growth=False),
    income_tick("aral_saw_recovery_21706", ARAL_36D9, (21706, 21709), 1505, "SAW", 6, "teammate",
                [479, 461, 458], hp=True, energy=True, growth=False),
    income_tick("aral_magnus_growth_22057", ARAL_36D9, (22057, 22062), 1502, "Magnus", 6, "enemy",
                [462, 512, 472], hp=True, energy=True, growth=True),
    income_tick("aral_magnus_recovery_22301", ARAL_36D9, (22301, 22304), 1502, "Magnus", 7, "enemy",
                [462, 512, 472], hp=True, energy=True, growth=False),
    income_tick("aral_hero010_recovery_5847", ARAL_2BEC, (5847, 5850), 1501, "Hero010", 4, "enemy",
                [512, 472, 462], hp=True, energy=True, growth=False),
    income_tick("aral_caine_growth_6338", ARAL_2BEC, (6338, 6342), 1503, "Caine", 4, "teammate",
                [505, 461], hp=True, energy=False, growth=True),
    income_tick("aral_hero010_growth_7340", ARAL_2BEC, (7340, 7345), 1501, "Hero010", 4, "enemy",
                [512, 472, 462], hp=True, energy=True, growth=True),
    income_tick("aral_hero010_recovery_7530", ARAL_2BEC, (7530, 7533), 1501, "Hero010", 5, "enemy",
                [512, 472, 462], hp=True, energy=True, growth=False),
    income_tick("aral_varya_recovery_7607", ARAL_2BEC, (7607, 7610), 1502, "Varya", 4, "enemy",
                [512, 475, 460], hp=True, energy=True, growth=False),
    income_tick("aral_varya_growth_9062", ARAL_2BEC, (9062, 9067), 1502, "Varya", 4, "enemy",
                [512, 475, 460], hp=True, energy=True, growth=True),
    income_tick("aral_varya_recovery_9090", ARAL_2BEC, (9090, 9093), 1502, "Varya", 5, "enemy",
                [512, 475, 460], hp=True, energy=True, growth=False),
    income_tick("aral_ylva_recovery_10110", ARAL_2BEC, (10110, 10113), 1505, "Ylva", 5, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=False),
    income_tick("aral_caine_growth_13675", ARAL_2BEC, (13675, 13679), 1503, "Caine", 5, "teammate",
                [505, 461], hp=True, energy=False, growth=True),
    income_tick("aral_ylva_growth_15954", ARAL_2BEC, (15954, 15959), 1505, "Ylva", 5, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=True),
    income_tick("aral_ylva_recovery_16142", ARAL_2BEC, (16142, 16145), 1505, "Ylva", 6, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=False),
    income_tick("aral_hero010_growth_16692", ARAL_2BEC, (16692, 16697), 1501, "Hero010", 5, "enemy",
                [512, 472, 462], hp=True, energy=True, growth=True),
    income_tick("aral_hero010_recovery_16905", ARAL_2BEC, (16905, 16908), 1501, "Hero010", 6, "enemy",
                [512, 472, 462], hp=True, energy=True, growth=False),
    income_tick("aral_varya_growth_17974", ARAL_2BEC, (17974, 17979), 1502, "Varya", 5, "enemy",
                [512, 475, 460], hp=True, energy=True, growth=True),
    income_tick("aral_varya_recovery_18135", ARAL_2BEC, (18135, 18138), 1502, "Varya", 6, "enemy",
                [512, 475, 460], hp=True, energy=True, growth=False),
    income_tick("aral_yates_growth_20739", ARAL_2BEC, (20739, 20743), 1504, "Yates", 5, "subject",
                [458, 477, 505, 473], hp=True, energy=False, growth=True),
    income_tick("aral_ylva_growth_24386", ARAL_2BEC, (24386, 24391), 1505, "Ylva", 6, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=True),
    income_tick("aral_ylva_recovery_24602", ARAL_2BEC, (24602, 24605), 1505, "Ylva", 7, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=False),
    income_tick("aral_hero010_growth_25255", ARAL_2BEC, (25255, 25260), 1501, "Hero010", 6, "enemy",
                [512, 472, 462], hp=True, energy=True, growth=True),
    income_tick("aral_hero010_recovery_25475", ARAL_2BEC, (25475, 25478), 1501, "Hero010", 7, "enemy",
                [512, 472, 462], hp=True, energy=True, growth=False),
    income_tick("aral_varya_growth_29981", ARAL_2BEC, (29981, 29986), 1502, "Varya", 6, "enemy",
                [475, 465, 463, 469, 477], hp=True, energy=True, growth=True),
    income_tick("aral_varya_recovery_30004", ARAL_2BEC, (30004, 30007), 1502, "Varya", 7, "enemy",
                [475, 465, 463, 469, 477], hp=True, energy=True, growth=False),
    income_tick("aral_hero010_growth_31737", ARAL_2BEC, (31737, 31742), 1501, "Hero010", 7, "enemy",
                [512, 472, 462], hp=True, energy=True, growth=True),
    income_tick("aral_hero010_recovery_31935", ARAL_2BEC, (31935, 31938), 1501, "Hero010", 8, "enemy",
                [512, 472, 462], hp=True, energy=True, growth=False),
    income_tick("aral_caine_growth_36314", ARAL_2BEC, (36314, 36318), 1503, "Caine", 8, "teammate",
                [464, 463, 499, 477, 463], hp=True, energy=False, growth=True),
    income_tick("aral_ylva_growth_38995", ARAL_2BEC, (38995, 38999), 1505, "Ylva", 7, "enemy",
                [472, 522, 478, 486], hp=True, energy=False, growth=True),
    income_tick("aral_ylva_recovery_39784", ARAL_2BEC, (39784, 39787), 1505, "Ylva", 8, "enemy",
                [472, 522, 478, 486], hp=True, energy=True, growth=False),
    income_tick("aral_hero010_growth_42144", ARAL_2BEC, (42144, 42149), 1501, "Hero010", 8, "enemy",
                [472, 465, 486, 478, 470], hp=True, energy=True, growth=True),
    income_tick("aral_hero010_recovery_42471", ARAL_2BEC, (42471, 42474), 1501, "Hero010", 9, "enemy",
                [472, 465, 486, 478, 470], hp=True, energy=True, growth=False),
    income_tick("aral_caine_growth_44382", ARAL_2BEC, (44382, 44386), 1503, "Caine", 9, "teammate",
                [464, 463, 499, 477, 463], hp=True, energy=False, growth=True),
    income_tick("aral_varya_recovery_45264", ARAL_2BEC, (45264, 45267), 1502, "Varya", 8, "enemy",
                [475, 465, 463, 538, 478, 474], hp=True, energy=True, growth=False),
    income_tick("aral_ylva_growth_46065", ARAL_2BEC, (46065, 46070), 1505, "Ylva", 8, "enemy",
                [472, 522, 478, 486], hp=True, energy=True, growth=True),
    income_tick("aral_ylva_recovery_46234", ARAL_2BEC, (46234, 46237), 1505, "Ylva", 9, "enemy",
                [472, 522, 478, 486], hp=True, energy=True, growth=False),
    income_tick("aral_yates_growth_49127", ARAL_2BEC, (49127, 49131), 1504, "Yates", 7, "subject",
                [458, 477, 505, 473], hp=True, energy=False, growth=True),
    income_tick("aral_hero010_growth_51872", ARAL_2BEC, (51872, 51877), 1501, "Hero010", 9, "enemy",
                [472, 465, 486, 478, 470], hp=True, energy=True, growth=True),
    income_tick("aral_hero010_recovery_52077", ARAL_2BEC, (52077, 52080), 1501, "Hero010", 10, "enemy",
                [472, 465, 486, 478, 470], hp=True, energy=True, growth=False),
    income_tick("aral_varya_growth_53218", ARAL_2BEC, (53218, 53223), 1502, "Varya", 8, "enemy",
                [475, 465, 463, 538, 478, 474], hp=True, energy=True, growth=True),
    income_tick("aral_varya_recovery_53237", ARAL_2BEC, (53237, 53240), 1502, "Varya", 9, "enemy",
                [475, 465, 463, 538, 478, 474], hp=True, energy=True, growth=False),
    income_tick("aral_gwen_recovery_7787", ARAL_2F70, (7787, 7790), 1503, "Gwen", 4, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=False),
    income_tick("aral_skye_recovery_8038", ARAL_2F70, (8038, 8041), 1502, "Skye", 4, "teammate",
                [512, 475], hp=True, energy=True, growth=False),
    income_tick("aral_ylva_recovery_8491", ARAL_2F70, (8491, 8494), 1504, "Ylva", 4, "enemy",
                [461, 458, 518, 469], hp=True, energy=True, growth=False),
    income_tick("aral_skye_growth_9369", ARAL_2F70, (9369, 9373), 1502, "Skye", 4, "teammate",
                [512, 475], hp=False, energy=True, growth=True),
    income_tick("aral_ylva_growth_10525", ARAL_2F70, (10525, 10530), 1504, "Ylva", 4, "enemy",
                [461, 458, 518, 469], hp=True, energy=True, growth=True),
    income_tick("aral_gwen_growth_10531", ARAL_2F70, (10531, 10536), 1503, "Gwen", 4, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=True),
    income_tick("aral_ylva_recovery_10725", ARAL_2F70, (10725, 10728), 1504, "Ylva", 5, "enemy",
                [461, 458, 518, 469], hp=True, energy=True, growth=False),
    income_tick("aral_gwen_recovery_10729", ARAL_2F70, (10729, 10732), 1503, "Gwen", 5, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=False),
    income_tick("aral_skye_recovery_13063", ARAL_2F70, (13063, 13066), 1502, "Skye", 5, "teammate",
                [512, 475, 538], hp=True, energy=True, growth=False),
    income_tick("aral_skye_growth_17179", ARAL_2F70, (17179, 17184), 1502, "Skye", 5, "teammate",
                [512, 475, 538], hp=True, energy=True, growth=True),
    income_tick("aral_skye_recovery_17869", ARAL_2F70, (17869, 17872), 1502, "Skye", 6, "teammate",
                [512, 475, 538], hp=True, energy=True, growth=False),
    income_tick("aral_ylva_growth_18135", ARAL_2F70, (18135, 18140), 1504, "Ylva", 5, "enemy",
                [461, 458, 518, 469], hp=True, energy=True, growth=True),
    income_tick("aral_ylva_recovery_18365", ARAL_2F70, (18365, 18368), 1504, "Ylva", 6, "enemy",
                [461, 458, 518, 469], hp=True, energy=True, growth=False),
    income_tick("aral_gwen_growth_19096", ARAL_2F70, (19096, 19101), 1503, "Gwen", 5, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=True),
    income_tick("aral_gwen_recovery_19460", ARAL_2F70, (19460, 19463), 1503, "Gwen", 6, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=False),
    income_tick("aral_ylva_growth_25692", ARAL_2F70, (25692, 25697), 1504, "Ylva", 6, "enemy",
                [461, 458, 518, 469], hp=True, energy=True, growth=True),
    income_tick("aral_ylva_recovery_25845", ARAL_2F70, (25845, 25848), 1504, "Ylva", 7, "enemy",
                [461, 458, 518, 469], hp=True, energy=True, growth=False),
    income_tick("aral_skye_growth_26248", ARAL_2F70, (26248, 26253), 1502, "Skye", 6, "teammate",
                [512, 475, 538, 463, 477], hp=True, energy=True, growth=True),
    income_tick("aral_skye_recovery_26459", ARAL_2F70, (26459, 26462), 1502, "Skye", 7, "teammate",
                [512, 475, 538, 463, 477], hp=True, energy=True, growth=False),
    income_tick("aral_gwen_growth_26865", ARAL_2F70, (26865, 26870), 1503, "Gwen", 6, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=True),
    income_tick("aral_gwen_recovery_27102", ARAL_2F70, (27102, 27105), 1503, "Gwen", 7, "enemy",
                [512, 462, 472], hp=True, energy=True, growth=False),
    income_tick("aral_skye_growth_35438", ARAL_2F70, (35438, 35442), 1502, "Skye", 7, "teammate",
                [475, 538, 463, 477, 465], hp=False, energy=True, growth=True),
    income_tick("aral_ylva_growth_37059", ARAL_2F70, (37059, 37063), 1504, "Ylva", 7, "enemy",
                [518, 469, 464, 482], hp=False, energy=True, growth=True),
    income_tick("aral_skye_recovery_38415", ARAL_2F70, (38415, 38418), 1502, "Skye", 8, "teammate",
                [475, 538, 463, 477, 465], hp=True, energy=True, growth=False),
    income_tick("aral_ylva_recovery_39386", ARAL_2F70, (39386, 39389), 1504, "Ylva", 8, "enemy",
                [518, 469, 464, 482], hp=True, energy=True, growth=False),
    income_tick("aral_gwen_growth_40784", ARAL_2F70, (40784, 40789), 1503, "Gwen", 7, "enemy",
                [465, 490, 476, 462], hp=True, energy=True, growth=True),
    income_tick("aral_gwen_recovery_41298", ARAL_2F70, (41298, 41301), 1503, "Gwen", 8, "enemy",
                [465, 490, 476, 462], hp=True, energy=True, growth=False),
    # Wave 39 CX1 repros, c65272bb. Seat 0 at (0,0), L1, HP 300,
    # energy 50, gold 1000. Step 799 and 800. No equipment on Baron
    # #10579..82: retail HP/gold/XP/energy (408947ae,40400000,3f19999a,
    # 40f570a4), local gold/XP/HP/energy (40400000,3f19999a,408947c0,
    # 40f570a0). Varya with two 459s #10342..45: retail HP 0.281
    # and energy 3.6000001 flank 0.3/0.060000002; local 2.8099976
    # and 36 follow that pair. Check split regen cadence separately.
    # Inara with 513, XP 68 #24514..19: correct order including growth,
    # energy 4021eb85 vs local 4021eb80 (post-addition subtraction).
    rise_payments("rise_solo_varya_split_40268", (40268, 40295), 1518, "Varya", 2),
    rise_payments("rise_solo_baron_payments_13995", (13995, 14302), 1523, "Baron", 1),
    rise_payments("rise_solo_skye_payments_14912", (14912, 15192), 1519, "Skye", 1),
    rise_payments("rise_solo_tony_payments_10597", (10597, 10806), 1517, "Tony", 1),
    rise_payments("rise_solo_ardan_payments_10599", (10599, 10808), 1516, "Ardan", 1),
)


def opcode_names(root: Path = ROOT) -> dict[int, str]:
    source = (root / OPCODES).read_text(encoding="utf-8")
    return {int(raw, 16): name for raw, name in re.findall(r'=\s*(0x[0-9a-fA-F]+)\s*=>\s*"(\w+)"', source)}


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


@lru_cache(maxsize=1)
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


def read_rows(path: Path, first: int, last: int) -> Iterator[tuple[int, bytes]]:
    """Yield (row, packet) for both capture layouts; the opcode leads the packet."""
    if path.name == "packets.bin":
        frames = server_frames(path)
        if last >= len(frames):
            raise CaptureError(f"{path} ends before frame {last}")
        for row in range(first, last + 1):
            yield row, frames[row]
        return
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
    needs_grants = spec.bind_instances or spec.stack_definition is not None or set(BUFF_REMOVALS) & set(spec.opcodes)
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
        if opcode == PLAY_POINT_ABILITY and spec.action.get("absolute"):
            x, _, z = struct.unpack_from(">III", body, POINT_PLAY_COORDINATES_OFFSET)
            matcher["xz_bits"] = [x, z]
        if opcode in (MOVE_TO, MOVE_TO_CORRECTION) and (
                spec.check_origins or spec.action["kind"] == "fish_food_interrupt"):
            offset = MOVE_DESTINATION_OFFSET if opcode == MOVE_TO else CORRECTION_COORDINATES_OFFSET
            matcher = {"kind": "coordinates", "bits": list(struct.unpack_from(">II", body, offset))}
        if opcode == ACTOR_RESPAWN and "subject_seat" in spec.pre_state:
            matcher = {"kind": "respawn", "bits": list(struct.unpack_from(">III", body, RESPAWN_POSITION_OFFSET))}
        if opcode == ITEM_ACTIVATED and spec.check_activation:
            fields = struct.unpack_from(">IIIB", body, ACTIVATION_TARGET_OFFSET)
            if fields != (0xffffffff, 0, 0, UNTARGETED_ACTIVATION):
                raise CaptureError(f"{spec.id}: row {row} is not an untargeted Flask activation")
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
        if opcode == MODIFY_RESOURCE and (spec.check_resource_mode or spec.pre_state.get("prior_victim")
                                          or spec.pre_state.get("target_deaths")
                                          or (SELL_ITEM in spec.opcodes and spec.check_item_instances)):
            entry["resource_mode"] = body[RESOURCE_MODE_OFFSET]
            if spec.action["kind"] in ("income_tick", "chain_wave", "triple_tap_wave"):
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
        if viewer in teams and spec.actor in teams:
            role = "subject" if viewer == spec.actor else (
                "teammate" if teams[viewer] == teams[spec.actor] else "enemy")
            if spec.viewer != role:
                raise CaptureError(f"{spec.id}: actor {viewer} is a {role} viewer")
            return
    raise CaptureError(f"{spec.id}: incomplete opening roster")


def build(path: Path, spec: Slice, names: dict[int, str]) -> dict:
    if spec.mode == "aral" and (spec.check_activation or spec.check_origins or spec.pre_state.get("lane_allies")
                                or spec.action["kind"] in ("opening_ranks", "income_tick") or spec.pre_state.get("prior_ranks") is not None
                                or spec.respawn_pulses and ("subject_seat" in spec.pre_state or spec.viewer == "enemy")):
        verify_aral_viewer(path, spec)
    pre_state = spec.pre_state.copy()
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
    if action.get("absolute"):
        first = spec.rows[0]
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
        elif not path.is_file() or path.read_text(encoding="utf-8") != text:
            stale += 1
            print(f"STALE {path.name}")
        else:
            print(f"ok {path.name}")
    return int(stale > 0)


if __name__ == "__main__":
    raise SystemExit(main())

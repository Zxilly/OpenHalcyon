#!/usr/bin/env python3
"""Read-only VGR wire-contract verifier for OpenHalcyon & official Vainglory replays.

Validates seven protocol contract pillars against a host manifest, a single
connection directory, an official chunk directory or an individual VGR file.
Directory scans include short opening and terminal chunks with `--include-partial`.

Only the wire can identify a launch, impact or balance update. Combat
attribution and per-ability payment amounts belong to the simulation.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict, deque
from functools import cache
import hashlib
import json
import math
from pathlib import Path
import re
import struct
from typing import Dict, Iterable, List, NamedTuple, Optional, Sequence, Tuple

from rise_entities import (
    NEUTRAL_DRAGON_SPAWN_S,
    RISE_BASE_SHOPS, RISE_RIVER_OPEN_S, RISE_RIVER_SHOPS, RISE_STATIC_ACTORS, spawn_problem,
)
from wire_piercing import PiercingEvidence


OP_MATCH_SETTINGS = 0x03E9
OP_PLAYER_INFO = 0x03EE
OP_ENTITY_SPAWN = 0x03F2
OP_HERO_SPAWN = 0x03F3
OP_MOVE_TO = 0x03F8
OP_SRV_MOVE = 0x03F9
OP_MOVE_AND_FACE = 0x03FA
OP_STOP_ACTOR = 0x03FB
OP_FACE_DIR = 0x0401
OP_AUTO_MOVE = 0x0403
DEAD_HERO_HIT_WINDOW = 4.0
TICK_SLACK = 0.05
OP_ORBIT_START = 0x0406
OP_ORBIT_END = 0x0407
OP_TELEPORT_TO = 0x0409
OP_DESTROY_ENTITY = 0x040B
OP_FIRE_PROJ = 0x040D
OP_FIRE_PT_PROJ = 0x040E
OP_FIRE_DIR_PROJ = 0x040F
OP_DETONATE_PROJ = 0x0410
OP_PLAY_TGT_ABILITY = 0x0415
OP_PLAY_PT_ABILITY = 0x0416
CAST_SELECTORS = {OP_PLAY_TGT_ABILITY: 8, OP_PLAY_PT_ABILITY: 16}
# Minimum body size and offset of the operand followed by the source slot.
PROJECTILE_LAYOUT = {OP_FIRE_PROJ: (17, 12), OP_FIRE_PT_PROJ: (28, 24), OP_FIRE_DIR_PROJ: (44, 40)}
OP_PLAY_PFX = 0x0419
OP_MOD_ATTR = 0x041C
OP_MOD_RES = 0x041D
OP_HEALTH_IMPACT = 0x041E
OP_CREATE_ZONE = 0x0421
OP_MOD_COOLDOWN = 0x0428
OP_MOD_CHARGES = 0x0429
CHARGE_BODY = struct.Struct(">IIIB")
CHARGE_SET_MODE = 1
OP_MOD_VIS = 0x042B
OP_MOVE_CORR = 0x042E
OP_ACTOR_DEATH = 0x0430
OP_ACTOR_DEAD = 0x0431
DEATH_PREFIXES = {
    OP_ACTOR_DEATH: struct.Struct(">II"),  # victim, source
    OP_ACTOR_DEAD: struct.Struct(">I"),  # actor
}
OP_ACTOR_RESPAWN = 0x0432
OP_RESPAWN_TIMER = 0x0433
OP_LEVEL_UP = 0x0434
OP_GRANT_ABILITY = 0x043A
OP_CANCEL_ABILITY = 0x043C
OP_ITEM_GRANT = 0x043D
OP_CONSUME_ITEM = 0x044B
OP_MODIFY_BUFF_STACK = 0x0443
OP_APPLY_BUFF_COMPACT = 0x043E
OP_APPLY_BUFF_EXTENDED = 0x043F
OP_SHOW_FLYOUT = 0x0440
OP_MOD_BUFF_DURATION = 0x0441
OP_CANCEL_BUFF = 0x0445
OP_TIMEOUT_BUFF = 0x0446
OP_ITEM_ACTIVATED = 0x044C
OP_SCENE_SETTINGS = 0x046F
OP_SCENE_LOADED_DISMISS = 0x0470
OP_SET_MINIMAP_SPAWN_PHASE = 0x0478
OP_INIT_COOLDOWN = 0x048A
HEAL_PFX_HASH = 0x4FD88F29
PLACEHOLDER_PROJ_OPD = 14
BASIC_ATTACK_IMPACT_WORD = 0x0005
CRYSTAL_IMPACT_WORD = 0x000A
PERSISTENT_DAMAGE = 0x0010  # replication/impact.rs
BURN_GRANT = 493
REPLAY_TICK_HZ = 20
REPLAY_CHUNK_SECONDS = 10  # transport::recording::CHUNK_TICKS / TICK_HZ
FLAT_RAMP_MAX_DRIFT = 0.1  # mirror.rs::projected_flat_bonus, in world units
PRIOR_PROJECTILE_MIN_TICKS = 3  # 150 ms
VISIBILITY_BUFF_DEFS = {61, 62, 65, 66, 67, 68, 69, 70}
ATTACK_REVEAL_DEFS = {61, 66}
ATTACK_REVEAL_DURATION_BITS = 0x4066
BUFF_PREFIX = struct.Struct(">IIHIH")
NATIVE_BUFF_FLAGS_SOURCE = (
    Path(__file__).resolve().parent.parent / "crates/protocol/src/packets/combat/buff_flags.rs"
)
NATIVE_FLAG_SURVIVES_DEATH = 0x02


def native_buffs_cleared_by_death(path=NATIVE_BUFF_FLAGS_SOURCE):
    """Native f2c=0 definitions from the table compiled into the server."""
    try:
        source = path.read_text(encoding="utf-8")
    except OSError:
        # A standalone copy of this script has no Rust tree beside it.
        return None
    match = re.search(r"\bNATIVE_BUFF_FLAGS\s*:[^=]*=\s*\[([^\]]*)\]", source)
    if not match:
        raise ValueError(f"no NATIVE_BUFF_FLAGS in {path}")
    flags = [int(value, 0) for value in re.findall(r"0x[\da-fA-F]+", match[1])]
    return frozenset(raw for raw, flag in enumerate(flags) if not flag & NATIVE_FLAG_SURVIVES_DEATH)


# Without the table only the generic crowd-control definitions are known to clear.
STANDALONE_CLEARED_BY_DEATH = frozenset({21, 22, 28, 35, 46})
_NATIVE_CLEARED_BY_DEATH = native_buffs_cleared_by_death()
BUFF_DEFS_CLEARED_BY_DEATH = (
    STANDALONE_CLEARED_BY_DEATH if _NATIVE_CLEARED_BY_DEATH is None else _NATIVE_CLEARED_BY_DEATH
)
# Sprint Boots, Stormguard Banner and Stormcrown also have inventory controllers.
DEATH_CLEAR_INVENTORY_DEFS = frozenset({274, 333, 335})
# f2c=0 describes the definition, not the lifetime of its equipment slot.
# Keep only controllers with post-death handle evidence in the seven ARAL captures:
# 8454884c #48000, #82227 and b98d3255 #19284..86 cancel them, ff8a37e1
# #55677, #88401, #91217, #91520 mutate stacks and #95194 reuses 296.
ITEM_TRAVEL = 273
ARAL_CONTROLLER_DEFS = DEATH_CLEAR_INVENTORY_DEFS | {
    258, ITEM_TRAVEL, 296, 300, 305, 307, 325, 326, 327, 329, 337,
}
ARAL_TRAVEL_EXTRAS = struct.pack(">H4f", 1, 1., 0., 0., 0.)
# Self grants the captures keep across death although native f2c=0 (mirrors wire_buffs.rs::outlives_native_clear).
OUTLIVES_NATIVE_SELF_DEFS = frozenset({275, 411, 684, 822, 823, 824})
INFINITE_DURATION_BITS = 0xBC00
ARAL_MODE_PREFIX = b"*GameMode_Aral_"
SINGLE_STACK_EXTRAS = struct.pack(">H4I", 1, 0, 0, 0, 0)
RISE_TURRET_TEMPLATES = {339, 340, 341}
TURRET_TEMPLATES = RISE_TURRET_TEMPLATES | {299, 300, 301, 369, 370, 371, 372}
TURRET_DAMAGE_AMP = 193
TURRET_AMP_SECONDS = 4.0
TURRET_DAMAGE_MODIFIERS = {13, 14}
TURRET_PROJECTILE_PROFILE = 0x1813FA9A
TURRET_PROJECTILE_OPERANDS = {112, 113}  # Fold and Rise towers, excluding crystals.
LANE_PROJECTILE_PROFILE = 0x005DD10C
LANE_PROJECTILE_OPERAND = 79
RISE_RANGED_MINIONS = {335, 337, 338}
HERO_SHIELD_OFFSET = 202
MELEE_MINION_DEFENSE = 33.0
MELEE_RANGE_LIMIT = 4.0
HERO_ARMOR_OFFSET = 190
HERO_LEVEL_OFFSET = 294
HERO_DEATH_STATE_OFFSET = 330
HERO_VISIBILITY_REQUIRED = 713
HERO_VISIBILITY_MASK = 721
HERO_VISIBILITY_AUX = 729
ARAL_MODE = b"*GameMode_Aral_Casual*".ljust(64, b"\0")
FOLD_SOLO_MODE = b"*GameMode_HF_SoloBots*".ljust(64, b"\0")
MATCH_VIEWER = struct.Struct(">I28x64s4xB")
NORMAL_SIGHT = 1
TEAM_SIGHT = 15
# Exact 03F3 position words for each of the six registration pads, each
# observed in all seven original ARAL rosters. Teams can swap actor slots.
ARAL_PADS = {
    1: {
        bytes.fromhex("c29a0f5c3fa6111ebff851ec"),
        bytes.fromhex("c2a39eb83fa6111e3ffc28f6"),
        bytes.fromhex("c29c5c293fa6111e3f6147ae"),
    },
    2: {
        bytes.fromhex("42a670a43fe381c23f3851ec"),
        bytes.fromhex("429d33333fe381c2c0a1eb85"),
        bytes.fromhex("429f51ec3fe381c2bf68f5c3"),
    },
}
ARAL_PAD_INVALIDATIONS = {
    OP_MOVE_TO, OP_SRV_MOVE, OP_MOVE_AND_FACE, OP_STOP_ACTOR, OP_FACE_DIR, OP_AUTO_MOVE,
    OP_TELEPORT_TO, OP_DESTROY_ENTITY, OP_MOD_VIS, OP_MOVE_CORR,
    OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_ACTOR_RESPAWN,
}
GRACE_TEMPLATE = 406
GRACE_GUARD_OMNI = 923
GRACE_PASSIVE_REDUCTION = 0.08
GRACE_GUARD_REDUCTION = 0.4
HERO_ARMOR_PIERCE_OFFSET = 238
HERO_BASE_HP_OFFSET = 46
HERO_ITEM_COUNT_OFFSET = 350
HERO_ITEM_TABLE = struct.Struct(">11I")  # count, ten item templates
TONY_TEMPLATE = 397
HERO_BARRIER_OFFSET = 338
TONY_PERK_BARRIER = 858
HERO_BARRIER = 347
MINION_TEMPLATES = {286, 287, 288, 289, 290, 318, 335, 336, 337, 338, 364, 365, 366, 367, 368}
# All hero CombatChildTemplate IDs, plus Healing Treant's neutral root
# field. Both use the child slot pool and need nonempty skins and cleanup.
COMBAT_CHILD_AND_PET_TEMPLATES = {
    247, 248, 262, 263, 264, 270, 271, 272, 277, 278, 283, 284, 307, 343,
    374, 375, 377, 378, 379, 380, 381, 382, 383, 384, 385, 386, 387, 394, 398,
    400, 402, 405, 407, 410, 411, 414, 415, 416, 417, 431, 433, 437, 438,
    448, 918, 920, 921, 923,
}
# Child-entity-only controller buffs (e.g. `712` Buff_Lyra_SpiritFlame dereferencing target->owner
# at `0xd30668`) that must never be applied to hero actors.
CHILD_ONLY_CRASH_BUFF_DEFS = {
    587, 588, 594, 595, 653, 655, 670, 671, 672, 673, 712, 753, 767, 867, 949,
}
CHURNWALKER_CHAIN_BUFF_DEFS = {775, 777}
# Persistent visual/form/channel/shield/untargetable buffs whose infinite-duration instances
# must be cancelled via 0x0445 when ended rather than leaking duplicate uncancelled instances.
PERSISTENT_VISUAL_BUFF_DEFS = {28, 43, 576, 579, 580, 827, 874, 880, 881, 996}
SPAWN_SPEED_BUFF_DEFS = {253, 254, 256}
# Permanent boot passive controllers execute `ActionSpeedBoost(bucket=0)` client-side
# (`Vainglory.exe 0x8f25e0`/`0x8f3480`/`0x8f0040`/`0x8efcd0`, ARM64 `0xc473cc` -> `0xc772c8`
# -> `0xc9ee8c`), taking MAX across active boot controllers outside `StatBlock[18]`.
BOOT_PASSIVE_SPEED_BUFF_DEFS = {274: 0.3, 275: 0.3, 276: 0.5, 277: 0.5}
BOOT_SPRINT_BUFF_DEFS = {278, 279, 280, 281, 282}
# Client-local generic speed and Skye target lock. In Solo, 187 is a
# five-second lockout. Only a signed 188 can contribute river speed.
LOCAL_ACTION_SPEED_BUFF_DEFS = {55, 606, 706, 713, 813}
ARDAN_TEMPLATE = 257
IDRIS_TEMPLATE = 273
AMAEL_TEMPLATE = 925
VANGUARD_BARRIER = 518
VANGUARD_SPEED = 519
MAX_HEALTH = 0
WEAPON_POWER = 4
TURRET_WINDUP_TICKS = 4
BLITZ_TURRET_WINDUP_TICKS = 6
TURRET_IMPACT_TYPE = 3
SPEED_BUFF_DEFS = {21, 55, 188, 253, 254, 256, 278, 279, 280, 281, 282, 606}
NON_HERO_HIGH_BUFF_DEFS = {1062}
# Official server uses 0x0441 for stack-refresh passives (Alpha 689/690, Krul 373/474,
# SAW 445, Fortress 557, Blackfeather 641, Kestrel 665, Miho 1240) and 0x0446 strictly for
# timeout-callback buffs (Withdraw 25, Reflex/Crucible 268, Kestrel Stealth 676,
# Baptiste Perk Empowered 936).
OFFICIAL_STACK_REFRESH_BUFF_DEFS = {373, 445, 474, 557, 641, 665, 689, 690, 1240}
OFFICIAL_TIMEOUT_CALLBACK_BUFF_DEFS = {25, 268, 676, 936}


def hero_template_names() -> dict[int, str]:
    """Keep standalone replay checks usable without a data checkout."""
    catalog = Path(__file__).resolve().parents[1] / "crates/data/assets/extra/heroes_and_skins.json"
    if not catalog.is_file():
        return {}
    return {
        hero["entity_type_id"]: hero["name_en"]
        for hero in json.loads(catalog.read_text(encoding="utf-8"))["heroes"]
        if hero["entity_type_id"] is not None
    }


HERO_TEMPLATE_NAMES = hero_template_names()


# Only use movement effects with an identifiable wire operand or a known
# ability formula. In particular 21 is already included in the flat layer,
# and generic 35 alone does not identify a slow strength.
HERO_ACTOR_OFFSET = 8
HERO_MOVE_SPEED_OFFSET = 74
HERO_BONUS_HP_OFFSET = 50
CRYSTAL_ATTACK_SELECTOR = 0
CRYSTAL_SLOW_SECONDS = 1.
CRYSTAL_SLOW_STRENGTH = 0.6
TIMED_BUFF = struct.Struct(">IIeIH")
HERO_WEAPON_OFFSET = 214
HERO_RANKS_OFFSET = 566
VAIN_CRYSTALS = {292, 293, 295, 296}
CATHERINE_TEMPLATE = 242
RINGO_TEMPLATE = 243
RINGO_ACHILLES = 380
GRUMPJAW_EATING, GRUMPJAW_EATEN = 847, 848
BARON_MORTAR = 589
SKYE_BARRAGE = 608
ALPHA_SCAN = 691
LYRA_HEAVY = 701
LYRA_BULWARK = 710
GENERIC_SLOW = 35
LORELAI_TEMPLATE = 409
POOL_CONTACT_SECONDS = 3 / REPLAY_TICK_HZ
GWEN_BUCKSHOT = 810
KINETIC_PLASMA = 1072
INARA_DANCE = 1161
LEO_B = 1193
CAINE_BULLET = 1207
CAINE_TEMPLATE, CAINE_RELOAD, CAINE_SPEED, CAINE_CONTROL = 915, 1208, 1209, 1205
OP_OVERRIDE_ABILITY = 0x041A
SHIN_TEMPLATE = 927
SHIN_B_SLOW = 1357
SHIN_B_PENALTIES = (.3, .325, .35, .375, .4)
PHINN_TEMPLATE = 279
GRUMPJAW_TEMPLATE = 396
SLOW_OPERAND_OFFSET = BUFF_PREFIX.size + 2  # extended application's stack count


class WalkSlows:
    """Integrate the strongest observed penalty over each walk interval."""

    def __init__(self):
        self.active = {}
        self.crystal_until = 0.

    def apply(self, instance, now, duration, strength):
        if not (math.isfinite(duration) and duration > 0 and 0 < strength < 1):
            self.active.pop(instance, None)
            return
        self.active = {k: v for k, v in self.active.items() if v[0] > now}
        self.active[instance] = now + duration, strength

    def intervals(self, start, end, pct):
        # Older Rise streams have no buff or layer delta for crystal fire.
        # The one-second penalty starts on 0415, not the later 041E hit.
        # A compensated layer already includes this penalty.
        windows = [(t, s) for t, s in self.active.values() if t > start]
        if self.crystal_until > start and pct >= 0:
            windows.append((self.crystal_until, CRYSTAL_SLOW_STRENGTH))
        for stop in sorted({end, *(t for t, _ in windows if t < end)}):
            yield start, stop, 1 - max((s for t, s in windows if t > start), default=0.)
            start = stop

    def seconds(self, start, end, pct):
        return sum((b - a) * factor for a, b, factor in self.intervals(start, end, pct))


class SlowStats:
    """Caster stats from 03F3 and subsequent 041C deltas."""

    def __init__(self, body):
        self.bonus_hp = struct.unpack_from(">f", body, HERO_BONUS_HP_OFFSET)[0]
        self.weapon = list(struct.unpack_from(">3f", body, HERO_WEAPON_OFFSET))
        self.a, self.b, _ = struct.unpack_from(">3I", body, HERO_RANKS_OFFSET)

    def update(self, body):
        attribute, layer, mode = body[12:15]
        value = struct.unpack_from(">f", body, 8)[0]
        if attribute == WEAPON_POWER and layer < 3:
            self.weapon[layer] = value if mode else self.weapon[layer] + value
        elif attribute == MAX_HEALTH and layer == 1 and not mode:
            # The checkpoint folds total HP into layer 0 and sets 1/2 to
            # zero. Equipment HP survives that normalization. Purchases
            # and sales are deltas against the last unmasked 03F3.
            self.bonus_hp += value

    def strength(self, definition, body, template, duration):
        base, bonus, amp = self.weapon
        wp = (base + bonus) * (1 + amp)
        # Splashdown renews a three-tick generic slow. A basic hit
        # from the same hero (Treant or Shiversteel) has another duration.
        if (definition == GENERIC_SLOW and template == LORELAI_TEMPLATE
                and abs(duration - POOL_CONTACT_SECONDS) < 0.0001 and math.isfinite(self.bonus_hp)):
            return min(0.2 + self.bonus_hp * 0.0002, 0.5)
        if definition == LYRA_BULWARK and 1 <= self.b <= 5:
            return 0.5 if self.b == 5 else 0.3
        if definition == LYRA_HEAVY and math.isfinite(self.bonus_hp):
            return min(self.bonus_hp * 0.0005, 0.85)
        if definition == GWEN_BUCKSHOT and math.isfinite(wp):
            return min(wp * 0.002, 0.65)
        if definition == LEO_B and math.isfinite(wp):
            return min(0.1 + wp * 0.003, 0.75)
        if definition == BARON_MORTAR and len(body) >= SLOW_OPERAND_OFFSET + 4:
            return struct.unpack_from(">f", body, SLOW_OPERAND_OFFSET)[0]
        if definition == SKYE_BARRAGE and math.isfinite(bonus):
            return min(bonus * 0.003, 0.6)
        if definition == KINETIC_PLASMA and 1 <= self.b <= 5:
            return 0.3 + 0.05 * (self.b - 1)
        if (definition == SHIN_B_SLOW and template == SHIN_TEMPLATE
                and 1 <= self.b <= len(SHIN_B_PENALTIES)
                and duration == (3.5 if self.b == len(SHIN_B_PENALTIES) else 3.)):
            return SHIN_B_PENALTIES[self.b - 1]
        if 1 <= self.a <= 5:
            if definition == RINGO_ACHILLES and template == RINGO_TEMPLATE:
                return 0.30 + 0.05 * (self.a - 1)
            if definition == ALPHA_SCAN:
                return 0.4 + 0.1 * (self.a - 1)
            if definition == INARA_DANCE:
                return 0.3 + 0.05 * (self.a - 1)
            if definition == CAINE_BULLET:
                return (0.3, 0.35, 0.4, 0.45, 0.6)[self.a - 1]
        return None


# Queue spellings from KnownQueue (crates/types/src/ce/queue.rs).
FOLD_MANIFESTS = {
    "manifest:ranked", "manifest:3v3_pvp_ranked", "manifest:3v3_ranked", "manifest:ranked_3v3",
    "manifest:casual", "manifest:3v3_pvp_casual", "manifest:3v3_casual", "manifest:casual_3v3",
    "manifest:solo_bots", "manifest:standard_bots_solo",
}


class ActionBoosts:
    """Client-local action speeds omitted from StatBlock[18] in Blitz and Fold."""

    HOMEGUARD = 253
    MATCH_START = 254
    # Fold emits the armed attack (371) for the Pursuit window, without
    # a separate speed grant (372). Only a self-grant on Catherine qualifies.
    PURSUIT = 371
    PURSUIT_ATTACK = 0
    # Initial speed and full duration, independent of remaining time on seek.
    # ff8a37e1 #38368 and #6309 match Lyra's portal and sigil respectively.
    DECAY = {HOMEGUARD: (2.05, 5.0), MATCH_START: (2.45, 20.0), 706: (2.4, 1.0), 713: (1.5, 2.0)}
    SPRINT = {PURSUIT: 2.75, 278: 2.0, 279: 2.0, 280: 2.0, 281: 3.0, 282: 3.0, 813: 2.5}

    def __init__(self):
        self.active = {}
        self.released = set()

    def release_pursuit(self, now):
        # Fold d17beff4 at 430.50s. The empowered hit consumes 371 at 430.65, but
        # PursuitAttack::speed_until is independent of armed_until.
        self.released = {i for i, (d, end) in self.active.items() if d == self.PURSUIT and now < end}

    def apply(self, instance, definition, now, duration):
        self.released.discard(instance)
        if not math.isfinite(duration) or duration <= 0:
            self.active.pop(instance, None)
            return
        end = now + duration
        if definition in self.DECAY:
            end = min(end, now + self.DECAY[definition][1])
            # A repeated declaration at a chunk boundary cannot restart decay.
            if (instance in self.active and self.active[instance][0] == definition
                    and now < self.active[instance][1]):
                end = min(end, self.active[instance][1])
        elif definition not in self.SPRINT:
            return
        self.active[instance] = definition, end

    def distance(self, start, end):
        """Integrate the strongest local boost until each deadline or crossover."""
        windows = [(d, t) for d, t in self.active.values() if t > start]
        if not windows or end <= start:
            return 0.0
        result = 0.0
        for stop in sorted({min(t, end) for _, t in windows}):
            # Equal slopes never cross. Keep just the fastest of each kind.
            curves = {}
            for definition, until in windows:
                if until <= start:
                    continue
                if definition in self.DECAY:
                    speed, duration = self.DECAY[definition]
                    loss = speed / duration
                    initial = loss * (until - start)
                else:
                    loss, initial = 0.0, self.SPRINT[definition]
                curves[loss] = max(curves.get(loss, 0.0), initial)
            cuts = {stop - start}
            for loss, initial in curves.items():
                for slower, other in curves.items():
                    if loss > slower:
                        cross = (initial - other) / (loss - slower)
                        if 0 < cross < stop - start:
                            cuts.add(cross)
            left = 0.0
            for right in sorted(cuts):
                # Midpoint integration is exact between crossings.
                mid = (left + right) / 2
                result += (right - left) * max(v - s * mid for s, v in curves.items())
                left = right
            start = stop
        return result


def _ordered_vgr_chunks(paths: Iterable[Path], include_partial: bool) -> List[Path]:
    """Select one numbered stream or a standalone recording in one directory."""
    chunks: Dict[int, Path] = {}
    stream = None
    skipped = None
    for path in paths:
        name = path.name.removesuffix(".partial")
        if name == "header.vgr" or not name.endswith(".vgr") or not path.is_file():
            continue
        partial = name != path.name
        if partial and not include_partial:
            skipped = path.parent
            continue

        # Host files are NNNNNNNN.vgr. Native files may prefix the index
        # with a session and match identifier. Never combine such streams.
        stem = name.removesuffix(".vgr")
        prefix, _, number = stem.rpartition(".")
        if number.isascii() and number.isdecimal():
            source, index = (prefix, True), int(number)
        else:
            source, index = (stem, False), 0
        if stream is not None and source != stream:
            raise ValueError(f"Multiple VGR streams in {path.parent}")
        stream = source
        previous = chunks.get(index)
        if previous is not None:
            if previous.name.endswith(".partial") == partial:
                raise ValueError(f"Duplicate VGR chunk {index} in {path.parent}")
            if partial:
                continue
        chunks[index] = path
    if not chunks and skipped is not None:
        # Falling back here could silently select an older connection.
        raise FileNotFoundError(f"Only partial VGR chunks in {skipped}, use --include-partial")
    return [chunks[index] for index in sorted(chunks)]


def resolve_vgr_files(target: Path, include_partial: bool = False) -> Tuple[str, List[Path]]:
    """Resolve one stream. An explicitly selected partial file is always readable."""
    if target.is_file():
        if target.name.removesuffix(".partial") == "header.vgr":
            raise ValueError(f"VGR header contains no gameplay records: {target}")
        return ("single-file", [target])
    if not target.is_dir():
        raise FileNotFoundError(f"Replay path not found: {target}")

    manifest_path = target / "replay_manifest.json"
    if manifest_path.is_file():
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        names = {
            entry["file_name"] for entry in manifest.get("chunks", [])
            if include_partial or entry.get("complete", False)
        }
        if any(Path(name).name != name for name in names):
            raise ValueError(f"Expected chunk filenames in {manifest_path}")
        seat_dirs = sorted(p for p in target.glob("seat-0-*") if p.is_dir())
        if not seat_dirs:
            seat_dirs = sorted(p for p in target.glob("seat-*") if p.is_dir())
        # A room and a seat may both have manifests. Use only listed names
        # from a single connection, keeping the existing tie break.
        candidates = (
            _ordered_vgr_chunks((seat / name for name in names), include_partial)
            for seat in reversed(seat_dirs or [target])
        )
        chunks = max(candidates, key=len)
        if not chunks:
            raise FileNotFoundError(f"No matching chunk files found via {manifest_path}")
        return (f"manifest:{manifest.get('queue', 'unknown')}", chunks)

    chunks = _ordered_vgr_chunks(target.iterdir(), include_partial)
    if chunks:
        return ("raw-vgr", chunks)
    # Prefer candidate/ to sibling directories. A reconnect starts its
    # own stream, even when it shares a chunk index with the previous one.
    children = sorted(
        (path for path in target.iterdir() if path.is_dir()),
        key=lambda path: (path.name != "candidate", path),
    )
    for sub in children:
        if (sub / "replay_manifest.json").is_file():
            return resolve_vgr_files(sub, include_partial)
        chunks = _ordered_vgr_chunks(sub.iterdir(), include_partial)
        if chunks:
            return ("raw-vgr", chunks)
    raise FileNotFoundError(f"No `.vgr` chunk files found under {target}")


VGR_HEADER = struct.Struct(">fIH")


def vgr_records(raw: bytes):
    pos = 0
    while pos + 8 <= len(raw):
        t_sec, length = struct.unpack_from(">fI", raw, pos)
        pos += 8
        if length < 2 or pos + length > len(raw):
            break
        opcode = struct.unpack_from(">H", raw, pos)[0]
        yield t_sec, opcode, raw[pos + 2:pos + length]
        pos += length


def live_vgr_records(raw: bytes, label: str, previous: float = 0.0):
    """Validate one complete host chunk before filtering any events.

    Native captures can have a different clock or a partial tail. Only a
    continuous local recording promises exact nondecreasing simulation ticks.
    Multiple events per tick and ticks without any events are both normal.
    """
    rows = list(vgr_records(raw))
    if not rows or sum(VGR_HEADER.size + len(b) for _, _, b in rows) != len(raw):
        raise ValueError(f"incomplete reference chunk {label}")
    for i, (time, _, _) in enumerate(rows):
        if time < previous or simulation_tick(time) is None:
            raise ValueError(f"invalid frame time in {label} at record {i}")
        previous = time
    return rows


def read_all_records(files: Sequence[Path]) -> List[Tuple[int, float, int, bytes]]:
    return [
        (ci, t, opcode, body)
        for ci, path in enumerate(files)
        for t, opcode, body in vgr_records(path.read_bytes())
    ]


def turret_already_at_cap(first_hit, projectiles, resets, barriers):
    """Require three distinct releases and a falling shield before the first HP hit."""
    # Tower stacks advance on launch. A selector-1 rotation, selector-0
    # attack and its projectile must never count as three separate shots.
    shots = [(t, pid) for t, pid in projectiles if first_hit - 5.0 <= t <= first_hit]
    if len(shots) < 3:
        return False
    (start, a), (second, b), (last, c) = shots[-3:]
    if not (start < second < last and len({a, b, c}) == 3 and first_hit - last <= 1.0):
        return False
    if any(start <= t <= last for t in resets):
        return False
    before = next((value for t, value in reversed(barriers) if t <= start), 0.0)
    return before > 0 and any(
        second < t < first_hit and 0 <= value < before for t, value in barriers
    )


@cache
def lane_base_defense(template):
    catalog = Path(__file__).resolve().parents[1] / "crates/data/assets/extra/units_full.json"
    if not catalog.is_file():
        return None
    for unit in json.loads(catalog.read_text(encoding="utf-8")):
        if unit["is_hero"] and unit["entity_type_id"] == template:
            return MELEE_MINION_DEFENSE if unit["range"] < MELEE_RANGE_LIMIT else 0.0
    return None


def release_reset(shots, left, right):
    """Match two HP impacts to consecutive, distinct launches more than 5s apart."""
    if right - left <= 4.0:
        return False
    releases = [shot for shot in shots if left - 1.0 <= shot[0] < right]
    if len(releases) != 2:
        return False
    (a, pid, src), (b, other, dst) = releases
    return (src == dst and pid != other and a < left < b and 0 < right - b <= 1
            and b - a > 5.0)


class TurretRamp:
    """Each confirmed hero contact refreshes the turret's whole stack."""

    def __init__(self):
        self.instance = None
        self.expiries = []
        self.starts = []
        self.layers = 0

    def apply(self, t, instance, duration):
        until = t + duration
        if self.expiries and t < self.expiries[-1]:
            # A checkpoint can restore several instances with different
            # remaining times. Only the latest expiry controls the stack.
            if until <= self.expiries[-1]:
                return
            self.expiries[-1] = until
            self.layers += 1
        else:
            self.starts.append(t)
            self.expiries.append(until)
            self.layers = 1
        self.instance = instance

    def end(self, t, instance=None):
        if instance is None or instance == self.instance:
            self.expiries[-1] = min(t, self.expiries[-1])


def aral_turret_amp(rows, i, heroes, ramp):
    # A minion launch between two hero contacts cannot discharge an
    # observed timed 193. Require both damage modifiers on the same hit.
    ci, t, op, body = rows[i]
    grant = aral_grant(body)
    if (not i or i+2 >= len(rows) or op != OP_APPLY_BUFF_COMPACT or not grant
            or grant[0] != grant[1] or grant[2] != 0x4400 or not grant[3]
            or grant[4] != TURRET_DAMAGE_AMP or rows[i-1][:3] != (ci, t, OP_HEALTH_IMPACT)
            or not zero_padded(rows[i-1][3], ARAL_IMPACT.size)):
        return False
    target, source, amount, *tags = ARAL_IMPACT.unpack_from(rows[i-1][3])
    if source != grant[0] or target not in heroes or not -math.inf < amount < 0 or tags != [0, 3, 0]:
        return False
    if ramp and t < ramp.expiries[-1]:
        if grant[3] == ramp.instance:
            return False
        # After two +62.5% layers, another hero contact refreshes 193
        # without any further change to the capped damage modifiers.
        if ramp.layers >= 2:
            return True
    for row, stat in zip(rows[i+1:i+3], sorted(TURRET_DAMAGE_MODIFIERS)):
        if (row[:3] != (ci, t, OP_MOD_ATTR) or not zero_padded(row[3], 16)
                or row[3][:16] != struct.pack(">IIfBBH", source, 0xffffffff, .625, stat, 1, 0)):
            return False
    return True


class TurretEvidence:
    """Check consecutive launches independently from the gaps between HP impacts."""

    def __init__(self):
        self.armor = defaultdict(list)
        self.grace = set()
        self.guards = defaultdict(list)
        self.guard_instances = {}
        self.barrier_at_impact = {}
        self.weapon_impacts = set()
        self.vanguard_barriers = defaultdict(list)
        self.windups = defaultdict(dict)
        self.weapon_changes = defaultdict(list)
        self.levels = defaultdict(list)
        self.invalidated = defaultdict(list)
        self.shield_losses = defaultdict(list)
        self.lane_shots = defaultdict(list)
        self.lane_defenses = defaultdict(list)
        self.lane_hits = defaultdict(list)

    def armor_at(self, hero, t):
        # A level between checkpoints can change base armor. Only use the
        # following declaration if its level and item layers confirm the change.
        rows = self.armor[hero]
        before = next((r for r in reversed(rows) if r[0] <= t), None)
        if not before:
            return None
        left, level, base, bonus, pct = before
        levels = [v for v in self.levels[hero] if left < v <= t]
        if (not 0 <= t - left <= REPLAY_CHUNK_SECONDS or not 1 <= level <= 12
                or not (base > 0 and bonus >= 0 and pct == 0)
                or not math.isfinite(base + bonus)
                or any(left < v <= t for v in self.invalidated[hero])):
            return None
        if levels:
            after = next((r for r in rows if r[0] > t), None)
            if not after:
                return None
            right, new_level, new_base, new_bonus, new_pct = after
            if (right - left > REPLAY_CHUNK_SECONDS or new_level != level + len(levels)
                    or new_level > 12 or not base < new_base or new_bonus != bonus or new_pct != pct
                    or any(t < v <= right for v in self.invalidated[hero] + self.levels[hero])):
                return None
            base = new_base
        return base + bonus

    def started_before_upgrade(self, tower, hero, fired, following, impact, loss):
        # The shot uses weapon power at 0415, not 040D. A 041C in that
        # windup can raise the next two shots' common base (Rise, 784s).
        tick = simulation_tick(fired)
        next_tick = simulation_tick(following)
        if tick is None or next_tick is None:
            return None
        windups = self.windups[tower]
        if any(windups.get(t - TURRET_WINDUP_TICKS) != hero for t in (tick, next_tick)):
            return None
        changes = [v for t, v in self.weapon_changes[tower]
                   if tick - TURRET_WINDUP_TICKS < t <= next_tick - TURRET_WINDUP_TICKS]
        if len(changes) != 1 or changes[0] <= 0:
            return None
        armor = self.armor_at(hero, impact)
        if armor is None or armor != self.armor_at(hero, following):
            return None
        return loss + changes[0] * 100 / (100 + armor)


    def reduction(self, hero, when):
        guarded = any(left <= when < right for left, right in self.guards[hero])
        passive = GRACE_PASSIVE_REDUCTION if hero in self.grace else 0.
        return passive + (GRACE_GUARD_REDUCTION if guarded else 0.0)

    def guarded_peak(self, tower, hero, burst, shots, hits, resets, barriers):
        """Undo Guard only after predicting every tower contact across hero switches."""
        start, first = burst[0]
        end = burst[-1][0]
        opening = self.reduction(hero, start)
        armor = self.armor_at(hero, start)
        if (hero not in self.grace or opening != GRACE_PASSIVE_REDUCTION or armor is None
                or not any(self.reduction(hero, t) > opening for t, _ in burst[1:])):
            return None

        if any(self.armor_at(hero, t) != armor for t, _ in burst[1:]):
            return None
        chain = [s for s in shots if start - 1.0 <= s[0] < end]

        if (not chain or chain[0][2] != hero or chain[-1][2] != hero
                or not 0 < start - chain[0][0] <= 1.0
                or len({pid for _, pid, _ in chain}) != len(chain)
                or any(not 0 < b[0] - a[0] <= 5.0 for a, b in zip(chain, chain[1:]))
                or any(chain[0][0] <= t <= end for t in resets)):
            return None
        raw = first * (100 + armor) / (100 * (1 - opening))
        return self.ramp_peak(tower, hero, burst, chain, hits, barriers, raw, opening)


    def ramp_peak(self, tower, hero, burst, chain, hits, barriers, raw, opening):
        """Require one windup and exactly one measured contact for every launch."""
        end = burst[-1][0]
        windups = {}
        for fired, _, target in chain:
            tick = simulation_tick(fired)
            if tick is None:
                return None
            windups[tick - BLITZ_TURRET_WINDUP_TICKS] = target
        left, right = min(windups), max(windups)
        if (windups != {t: a for t, a in self.windups[tower].items() if left <= t <= right}
                or any(left <= t <= right for t, _ in self.weapon_changes[tower])):
            return None
        impacts = [(t, target, value) for t, target, value in hits if chain[0][0] <= t <= end]
        if [(t, d) for t, a, d in impacts if a == hero] != burst:
            return None
        peak = burst[0][1]
        for i, (fired, _, target) in enumerate(chain):
            following = chain[i + 1][0] if i + 1 < len(chain) else math.inf
            incoming = raw * (1.0, 1.625, 2.25)[min(i, 2)]
            contacts = [(t, a, d) for t, a, d in impacts if fired <= t < following]
            if not contacts:
                # A fully absorbed shot has no 041E. Require a single
                # numerical match between adjacent positive balances.
                rows = barriers.get(target, ())

                matches = [
                    t for (prev, before), (t, after) in zip(rows, rows[1:])
                    if fired < t < following and t <= end and t - fired <= 1.0
                    and 0 < t - prev <= 1.0 and 0 < after < before
                    and simulation_tick(t) is not None
                    and (defense := self.armor_at(target, t)) is not None

                    and math.isclose(before - after, incoming * 100 / (100 + defense), abs_tol=0.001)
                ]
                if len(matches) != 1:
                    return None
                continue
            when, actor, damage = contacts[0]
            defense = self.armor_at(target, when)
            if (len(contacts) != 1 or actor != target or not 0 < when - fired <= 1.0
                    or simulation_tick(when) is None or defense is None
                    or (tower, actor, when) not in self.weapon_impacts
                    or (tower, actor, when) in self.barrier_at_impact):
                return None
            fraction = 1 - self.reduction(target, when)

            expected = incoming * 100 / (100 + defense) * fraction
            if not math.isclose(damage, expected, abs_tol=0.001):
                return None
            if target == hero:
                peak = max(peak, damage * (1 - opening) / fraction)
        return peak


    def shielded_opener(self, tower, target, t, loss, hero, burst):
        """Use the first shield loss to predict each later impact independently."""
        start = burst[0][0]
        armor = self.armor_at(target, t)
        if armor is None or len(burst) < 3:
            return None
        same = target == hero
        if same:
            # A partially shielded Grace impact contains both the complete
            # shield loss and the reduced HP loss. Require a positive
            # remainder at contact as well as the earlier fully blocked hit.
            if hero not in self.grace or not self.barrier_at_impact.get((tower, hero, start)):
                return None
        elif target in self.grace:
            return None
        raw = loss * (100 + armor) / 100
        first = None
        for when, damage in burst:
            defense = self.armor_at(hero, when)
            if defense is None:
                return None
            reduction = self.reduction(hero, when)
            baseline = raw * 100 / (100 + defense)
            incoming = baseline * (1.625 if when == start else 2.25)
            absorbed = self.barrier_at_impact.get((tower, hero, when), 0.0)
            expected = absorbed + (incoming - absorbed) * (1 - reduction)
            if not 0 <= absorbed < incoming or not math.isclose(damage, expected, abs_tol=0.001):
                return None
            if when == start:
                first = loss if same else baseline * (1 - reduction)
        return first

    def at_start_armor(self, hero, start, end, damage):
        # Only undo witnessed level growth bracketed by full declarations.
        # Item changes and unverified armor layers cannot supply a multiplier.
        levels = [t for t in self.levels[hero] if start < t <= end]
        if not levels:
            return damage
        before = next((r for r in reversed(self.armor[hero]) if r[0] <= start), None)
        after = next((r for r in self.armor[hero] if start < r[0] <= end), None)
        if not before or not after:
            return damage
        left, level, base, bonus, pct = before
        right, new_level, new_base, new_bonus, new_pct = after
        if (right - left > REPLAY_CHUNK_SECONDS or levels[-1] > right
                or not 1 <= level < new_level <= 12 or new_level - level != len(levels)
                or not 0 <= base < new_base or not 0 <= bonus == new_bonus
                or pct != 0 or new_pct != 0
                or any(left < t <= end for t in self.invalidated[hero])):
            return damage
        return damage * (100 + new_base + bonus) / (100 + base + bonus)

    def lane_component(self, hero, start, loss_t, end):
        # One shield delta can combine multiple impacts. Prefer an identical
        # measured hit by the same minion on both sides of the shield loss.
        releases = [(src, raw) for t, src, raw in self.lane_shots[hero] if 0 < loss_t - t <= 1.0]
        sources = {src for src, _ in releases}
        hits = self.lane_hits[hero]
        before = {(src, value) for t, src, value in hits
                  if start - 1.0 <= t < loss_t and src in sources}
        after = {(src, value) for t, src, value in hits if loss_t < t <= end}
        matches = before & after
        if matches:
            return next(iter(matches))[1] if len(matches) == 1 else None

        # Rise 040D carries the unmodified weapon value. Only use a single
        # release, a subsequent live stat sample and unchanged defenses.
        # The resulting residual must predict both later tower impacts.
        if len(releases) != 1 or releases[0][1] is None:
            return None
        source, raw = releases[0]
        if any(src == source and start <= t <= end for t, src, _ in hits):
            return None
        for sampled, template, armor, shield in self.lane_defenses[hero]:
            if sampled < loss_t:
                continue
            if (sampled - loss_t > REPLAY_CHUNK_SECONDS or not 0 < raw < math.inf
                    or any(loss_t <= t <= sampled for t in self.invalidated[hero] + self.levels[hero])):
                return None
            defense = lane_base_defense(template)
            if defense is None or not (0 < armor < math.inf and 0 < shield < math.inf):
                return None
            return raw * 100 / (100 + defense + (armor + shield) * 0.5)
        return None

    def bridges(self, hero, previous, current, shots, hits, resets):
        """Require an unbroken sequence of releases with measured shield losses."""
        left, first = previous
        right, last = current
        chain = [(t, pid) for t, pid, _ in shots if left - 1.0 <= t < right]
        if (len(chain) < 3 or len({pid for _, pid in chain}) != len(chain)
                or not chain[0][0] < left < chain[1][0] or right - chain[-1][0] > 1.0
                or any(left - 1.0 <= t < right and target != hero for t, _, target in shots)
                or any(chain[0][0] <= t <= chain[-1][0] for t in resets)
                or any(left - 5.0 <= t < left or left < t < right for t, _, _ in hits)
                or not math.isclose(self.at_start_armor(hero, left, right, last), first * 2.25, abs_tol=0.001)):
            return False
        for i, ((start, _), (end, _)) in enumerate(zip(chain, chain[1:])):
            if not 0 < end - start <= 5.0:
                return False
            if i == 0:
                continue
            expected = first * (1.625 if i == 1 else 2.25)
            matches = [t for t, loss in self.shield_losses[hero]
                       if start < t < end and t - start <= 1.0
                       and math.isclose(self.at_start_armor(hero, left, t, loss), expected, abs_tol=0.001)]
            if len(matches) != 1:
                return False
        return True


class AbsorbedTurretShot(NamedTuple):
    target: int
    damage: float
    already_capped: bool
    equivalent_opener: Optional[float] = None


class TonyBarrier(NamedTuple):
    instance: int
    granted: float
    amount: float
    first_balance: Optional[Tuple[float, float]] = None


class TonyBarrierPair(NamedTuple):
    granted: float
    first_t: float
    first_loss: float
    second_t: float
    second_loss: float


def confirmed_tony_opener(hero, first_hit, shots, hits, resets, pairs) -> Optional[AbsorbedTurretShot]:
    """A two-second Tony barrier can absorb both shots before the first HP loss."""
    if not pairs:
        return None
    t, damage = first_hit
    recent = [shot for shot in shots if t - 5.0 <= shot[0] <= t][-3:]
    if (len(recent) != 3 or len({pid for _, pid, _ in recent}) != 3
            or any(target != hero for _, _, target in recent)):
        return None
    start, second, third = (fired for fired, _, _ in recent)
    if (not 0 < t - third <= 1.0 or any(start <= reset <= third for reset in resets)
            or any(start <= when < t for when, _, _ in hits)):
        return None
    # Match consecutive positive residuals to separate releases. In particular,
    # the zero balance at expiry is never evidence of a projectile landing.
    for pair in pairs:
        if (pair.granted <= start < pair.first_t < second < pair.second_t < third
                and pair.first_t - start <= 1.0 and pair.second_t - second <= 1.0
                and math.isclose(pair.second_loss, pair.first_loss * 1.625, abs_tol=0.001)
                and math.isclose(damage, pair.first_loss * 2.25, abs_tol=0.001)):
            return AbsorbedTurretShot(hero, pair.first_loss, already_capped=False)
    return None


OP_REQUEST_ACTIVATE_SELF = 0x0448


def confirmed_turret_barrier(
    tower, hero, burst, shots, hits, resets, barriers, verified_losses, previous_cap, barrage, evidence
) -> Optional[AbsorbedTurretShot]:
    """Recover one fully absorbed tower shot using releases and measured shield loss.

    Towers stack per launch, across hero targets. A shield can be present
    at launch or arrive in flight. Require recent samples or a verified
    grant that is still active when the damage lands.
    Require a distinct tracked projectile, a positive residual shield (not an
    expiry), no HP impact and numeric agreement with two actual HP hits.
    """
    (first_t, first), (second_t, second) = burst[:2]
    second = evidence.at_start_armor(hero, first_t, second_t, second)
    prefix = [shot for shot in shots if shot[0] <= first_t]
    if len(prefix) < 2:
        return None
    (start, pid, target), (current, current_pid, victim) = prefix[-2:]
    if not (victim == hero and 0 < first_t - current <= 1.0
            and 0 < current - start <= 5.0 and pid != current_pid):
        return None
    if any(start <= t <= current for t in resets) or any(
        start < t <= current and actor == target for t, actor, _ in hits
    ):
        return None
    values = barriers.get(target, ())
    drops = []
    adjusted = {}
    for i, ((raised, before), (t, after)) in enumerate(zip(values, values[1:]), 1):
        if not (raised < t and start < t < current and t - start <= 1.0 and 0 < after < before):
            continue
        if t - raised > 1.0 and not any(
                granted == raised and t < until for granted, until in evidence.vanguard_barriers[target]):
            continue
        loss = before - after
        if target != hero or hero in evidence.grace:
            # On a switch the two following cap shots confirm normalization
            # to the new victim. For a partly shielded opener require every
            # later shot, including changes to Grace's guard.
            sample = burst if target == hero else burst[:3]
            equivalent = evidence.shielded_opener(tower, target, t, loss, hero, sample)
            if equivalent is not None:
                releases = [shot for shot in shots if first_t < shot[0] <= sample[-1][0]]
                if (len(releases) == len(sample) - 1
                        and len({pid, current_pid, *(r[1] for r in releases)}) == len(sample) + 1
                        and all(r[2] == hero and prev < r[0] and 0 < when - r[0] <= 1.0
                                for r, (prev, _), (when, _) in zip(releases, sample, sample[1:]))
                        and not any(current <= reset <= releases[-1][0] for reset in resets)
                        and sum(math.isclose(a - b, loss, abs_tol=0.001)
                                for (ra, a), (rb, b) in zip(values, values[1:])
                                if start < rb < current and 0 < rb - ra <= 1 and 0 < b < a) == 1):
                    return AbsorbedTurretShot(target, loss, False, equivalent)
        drops.append(loss)
        if target == hero:
            base = evidence.started_before_upgrade(tower, hero, start, current, t, loss)
            if (base and math.isclose(first, base * 1.625, abs_tol=0.001)
                    and math.isclose(second, base * 2.25, abs_tol=0.001)):
                drops.append(base)
                adjusted[base] = loss
        lane = evidence.lane_component(hero, start, t, current) if target == hero else None
        if (lane is not None and math.isclose(first, (loss - lane) * 1.625, abs_tol=0.001)
                and math.isclose(second, (loss - lane) * 2.25, abs_tol=0.001)):
            drops.append(loss - lane)
        # The host sends one final shield balance per tick. A simultaneous
        # barrage hit can mask a tower opener. Both later multipliers must
        # independently agree with the isolated excess, even after a cap.
        extra = barrage.shield_excess(target, values, i)
        if (extra is not None and math.isclose(first, extra * 1.625, abs_tol=0.001)
                and math.isclose(second, extra * 2.25, abs_tol=0.001)):
            drops.append(extra)
    # A known grant or checkpoint barrier can establish the previous value.
    if target == hero:
        drops.extend(
            loss for granted, t, loss in verified_losses.get(target, ())
            if granted <= start < t < current and t - start <= 1.0
        )

    # Other damage (e.g. a lane minion) can land in the same flight window.
    # Require exactly one drop matching the measured tower damage.
    matches = [
        loss for loss in drops if math.isclose(loss, first, abs_tol=0.001) or (
            math.isclose(first, loss * 1.625, abs_tol=0.001)
            and math.isclose(second, loss * 2.25, abs_tol=0.001)
        )
    ]
    if len(matches) != 1:
        return None
    loss = matches[0]

    # A previous HP hit, a shielded release and this HP hit all at cap.
    # The preceding launch may be exactly five seconds before the shielded
    # one, even when the two visible HP hits are more than five seconds apart.
    if (previous_cap and len(prefix) >= 3 and target == hero
            and math.isclose(loss, first, abs_tol=0.001)):
        earlier, prior_pid, prior_target = prefix[-3]
        cap_t, cap_damage = previous_cap
        if (prior_target == hero and prior_pid not in (pid, current_pid)
                and 0 < start - earlier <= 5.0
                and not any(earlier <= t <= start for t in resets)
                and earlier < cap_t < start and cap_t - earlier <= 1.0
                and math.isclose(cap_damage, loss, abs_tol=0.001)):
            return AbsorbedTurretShot(target, loss, already_capped=True)

    # Only use the shield delta as a first-hit baseline when it independently
    # predicts both later HP hits, including after a switch between heroes.
    following = [shot for shot in shots if first_t < shot[0] <= second_t]
    if following:
        end, _, last_target = following[-1]
        pids = {pid, current_pid, *(shot[1] for shot in following)}
        if (last_target == hero and len(pids) == len(following) + 2
                and end - current <= 5.0 and 0 < second_t - end <= 1.0
                and not any(current <= t <= end for t in resets)
                and math.isclose(first, loss * 1.625, abs_tol=0.001)):
            if loss in adjusted:
                return AbsorbedTurretShot(target, adjusted[loss], False, loss)
            return AbsorbedTurretShot(target, loss, already_capped=False)
    return None


def is_prior_projectile(fired: float, detonated: float) -> bool:
    """Check the 150 ms flight minimum without rounding arbitrary VGR times to ticks."""
    elapsed = detonated - fired
    if elapsed >= PRIOR_PROJECTILE_MIN_TICKS / REPLAY_TICK_HZ:
        return True
    if not math.isfinite(elapsed) or elapsed <= 0:
        return False
    # recording.rs writes tick / 20 as f32. A three-tick flight can decode
    # as 149.994 ms. Only recover it if both timestamps match the wire bytes.
    tick = round(fired * REPLAY_TICK_HZ)
    return struct.pack(">ff", fired, detonated) == struct.pack(
        ">ff", tick / REPLAY_TICK_HZ, (tick + PRIOR_PROJECTILE_MIN_TICKS) / REPLAY_TICK_HZ
    )


def tick_start(t: float) -> float:
    """Return the pre-step sample time only for exact local f32 tick labels."""
    if not math.isfinite(t):
        return t
    tick = round(t * REPLAY_TICK_HZ)
    if tick <= 0 or struct.pack(">f", t) != struct.pack(">f", tick / REPLAY_TICK_HZ):
        return t
    return struct.unpack(">f", struct.pack(">f", (tick - 1) / REPLAY_TICK_HZ))[0]


@cache
def rise_spawn_triangles(team):
    """Use the same triangle lists as NativeNavigation::in_spawn_stage."""
    path = Path(__file__).resolve().parents[1] / "crates/data/assets/extra/maps/level_layouts.json"
    if team not in (1, 2) or not path.is_file():
        return ()
    return tuple(
        points[i:i + 3]
        for level in json.loads(path.read_text(encoding="utf-8"))
        if level["level_id"] == "SovereignsRiseLevel_Base"
        for stage in level["spawn_stages"] if stage["team"] == team
        for points in [stage["polygon_xz"]]
        for i in range(0, len(points) - 2, 3)
    )


def inside_rise_spawn(team, x, z):
    def cross(a, b):
        return (b[0] - a[0]) * (z - a[1]) - (b[1] - a[1]) * (x - a[0])

    for a, b, c in rise_spawn_triangles(team):
        sides = cross(a, b), cross(b, c), cross(c, a)
        if abs(sum(sides)) > 1e-7 and (min(sides) >= 0 or max(sides) <= 0):
            return True
    return False


RISE_HOMEGUARD_SECONDS = 5
RISE_HOMEGUARD_BONUS = 2.05
WITHDRAW = 25


def rise_spawn_segment(team, origin, checkpoint, order, departure, speed):
    """Require a single outgoing ray whose boosted steps reproduce the seek position."""
    t, sx, sz = origin
    pt, px, pz = checkpoint
    if not (t < departure[0] < pt == order[0] and order[1] == OP_MOVE_TO
            and departure[1:] == order[1:] and inside_rise_spawn(team, sx, sz)):
        return False
    start, end = simulation_tick(departure[0]), simulation_tick(pt)
    if start is None or end is None or speed <= 0:
        return False
    # The checkpoint precedes its labelled tick. Check only the observed
    # straight segment, without predicting a route outside the spawn stage.
    dx, dz = order[2] - sx, order[3] - sz
    length = math.hypot(dx, dz)
    walked = (end - start) * (speed + RISE_HOMEGUARD_BONUS) / REPLAY_TICK_HZ
    return (0 < walked < length and
            math.hypot(px - sx - dx * walked / length, pz - sz - dz * walked / length) < 1e-4)


def rise_spawn_walk(team, stop, checkpoint, order, moves, speed):
    """Confirm a fountain stop and the boosted walk already in progress at the seek."""
    t, sx, sz = stop
    pt = checkpoint[0]
    prior = [m for m in moves if pt - REPLAY_CHUNK_SECONDS <= m[0] < pt]
    if len(prior) < 2:
        return False
    arrival, departure = prior[-2:]
    return (arrival[0] < t and arrival[1:] == (OP_MOVE_TO, sx, sz)
            and rise_spawn_segment(team, stop, checkpoint, order, departure, speed))


def rise_outbound_orders(team, checkpoint, orders, speed):
    """Allow ordinary redirects only after the single credited window ends, or collinear leg continuations."""
    pt, px, pz = checkpoint
    start, _, x, z = orders[0]
    first = simulation_tick(start)
    if first is None or start != pt:
        return False
    dx, dz = x - px, z - pz
    length = math.hypot(dx, dz)
    if length <= 0.0:
        return False
    span = RISE_HOMEGUARD_SECONDS * REPLAY_TICK_HZ
    previous = first
    for t, op, tx, tz in orders[1:]:
        tick = simulation_tick(t)
        if (tick is None or tick <= previous
                or op != OP_MOVE_TO or not math.isfinite(tx + tz) or inside_rise_spawn(team, tx, tz)):
            return False
        vx, vz = tx - px, tz - pz
        dot = vx * dx + vz * dz
        if tick - first < span:
            # Before the 5s window ends, only accept advancing straight past the initial waypoint
            # along the same outbound ray once the hero could have reached that waypoint.
            vlen = math.hypot(vx, vz)
            max_reach = (tick - first) * (speed + RISE_HOMEGUARD_BONUS) / REPLAY_TICK_HZ
            if not (max_reach >= length and dot > length * length and dot >= 0.99 * vlen * length):
                return False
        else:
            # A destination outside the spawn can still turn the walker back.
            # Its projection along the original ray must be ahead of the farthest
            # point reachable with the single decaying homeguard window.
            steps = min(span, tick - first)
            hg = RISE_HOMEGUARD_BONUS / REPLAY_TICK_HZ * steps * (1 - (steps - 1) / (2 * span))
            farthest = (tick - first) * speed / REPLAY_TICK_HZ + hg
            if dot <= farthest * length:
                return False
        previous = tick
    return True


def rise_homeguard_distance(records, index, actor, team, checkpoint, recall, moves, definitions,
                             speed, speed_timeline, boot_speed_at=None):
    """Bound one hidden enemy departure from a confirmed local Rise fountain visit."""
    _, end, _, _ = records[index]
    pt, px, pz = checkpoint
    if not inside_rise_spawn(team, px, pz):
        return 0.0
    orders = [move for move in moves if pt <= move[0] < end]
    if not orders:
        return 0.0
    start, op, x, z = orders[0]
    if (op != OP_MOVE_TO or inside_rise_spawn(team, x, z)
            or start - pt >= RISE_HOMEGUARD_SECONDS or not math.isfinite(x + z)):
        return 0.0
    boot_at_seek = boot_speed_at(pt) if boot_speed_at is not None else 0.0
    walk_speed = speed + boot_at_seek
    if len(orders) > 1 and not rise_outbound_orders(team, checkpoint, orders, walk_speed):
        return 0.0

    # An in-flight departure after a respawn or Withdraw can be reissued at
    # the seek. Its speed at launch must agree with the new declaration.
    recent = pt - RISE_HOMEGUARD_SECONDS <= recall < pt
    departures = [m for m in moves if recall <= m[0] < pt] if recent else []

    def resumed_departure(tx, tz):
        if len(departures) != 1 or simulation_tick(recall) is None:
            return False
        departure = departures[0]
        sample = tick_start(pt)
        previous = next((v for at, v in reversed(speed_timeline)
                         if at <= departure[0] and at < sample), None)
        boot_at_launch = boot_speed_at(departure[0]) if boot_speed_at is not None else 0.0
        return (previous is not None
                and math.isclose(previous + boot_at_launch, walk_speed, abs_tol=1e-5)
                and rise_spawn_segment(team, (recall, tx, tz), checkpoint, orders[0], departure, walk_speed))

    # A fountain heal alone cannot distinguish a recall, a walk and a respawn.
    cancelled = None
    healed = teleported = walk_heal = confirmed = False
    for j in range(index - 1, -1, -1):
        _, t, op, body = records[j]
        if t < max(recall, pt - RISE_HOMEGUARD_SECONDS):
            break
        if op == OP_HEALTH_IMPACT and len(body) >= 16:
            target, source, amount = struct.unpack_from(">IIf", body)
            if actor in (source, target) and amount < 0:
                return 0.0
            if target == source == actor and amount > 0 and t < pt:
                walk_heal = True
                if t == recall and cancelled is not None:
                    healed = True
        if len(body) < 8 or struct.unpack_from(">I", body)[0] != actor:
            continue
        if op in (OP_AUTO_MOVE, OP_MOVE_AND_FACE, OP_MOVE_CORR):
            return 0.0
        if op == OP_MOD_ATTR and len(body) >= 15 and body[12] == 18:
            # A flat speed change at the fountain (including boot upgrades that
            # remove the old boot before granting the new one) precedes the
            # measured walk. A change at or after launch would invalidate speed.
            if not (len(departures) == 1 and recall < t < departures[0][0]
                    and body[13:15] == b"\x01\x00"):
                return 0.0
        if (t < pt and op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED)
                and len(body) >= BUFF_PREFIX.size):
            bdef = struct.unpack_from(">H", body, 14)[0]
            if bdef in BOOT_PASSIVE_SPEED_BUFF_DEFS and not (
                len(departures) == 1 and recall < t < departures[0][0]
            ):
                return 0.0
        if t < pt and op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and len(body) >= 8:
            inst = struct.unpack_from(">I", body, 4)[0]
            if definitions.get((actor, inst)) in BOOT_PASSIVE_SPEED_BUFF_DEFS and not (
                len(departures) == 1 and recall < t < departures[0][0]
            ):
                return 0.0
        if op == OP_STOP_ACTOR and recall < t < pt:
            if walk_heal and len(body) >= 17 and body[16] == 0:
                sx, _, sz = struct.unpack_from(">3f", body, 4)
                confirmed = rise_spawn_walk(team, (t, sx, sz), checkpoint, orders[0], moves, walk_speed)
            break
        if t != recall or t >= pt:
            continue
        if op == OP_ACTOR_RESPAWN and len(body) in (16, 22) and not any(body[16:]):
            tx, _, tz = struct.unpack_from(">3f", body, 4)
            # A respawn may still be stationary when the checkpoint is
            # taken. Only the very first order at that boundary counts.
            confirmed = resumed_departure(tx, tz) or (
                recent and simulation_tick(recall) is not None and not departures
                and (tx, tz) == (px, pz) and len(orders) == 1 and start == pt
            )
            break
        if op == OP_CANCEL_BUFF:
            instance = struct.unpack_from(">I", body, 4)[0]
            if definitions.get((actor, instance)) == WITHDRAW:
                cancelled = instance
        elif op == OP_TELEPORT_TO and healed and len(body) >= 17:
            tx, _, tz = struct.unpack_from(">3f", body, 4)
            # Without a measured pre-seek departure retain the single-order rule.
            teleported = (resumed_departure(tx, tz) if departures
                          else len(orders) == 1 and inside_rise_spawn(team, tx, tz))
        elif op == OP_TIMEOUT_BUFF and teleported and struct.unpack_from(">I", body, 4)[0] == cancelled:
            confirmed = True
            break
    if not confirmed:
        return 0.0
    # The host refreshes the five-second decay each tick inside the
    # spawn stage. Count only one window, assuming immediate exit.
    span = RISE_HOMEGUARD_SECONDS * REPLAY_TICK_HZ
    steps = min(span, round((end - start) * REPLAY_TICK_HZ))
    return RISE_HOMEGUARD_BONUS / REPLAY_TICK_HZ * steps * (1 - (steps - 1) / (2 * span))


SKYE_TEMPLATE = 265
FORTRESS_TEMPLATE = 259
SKYE_TARGET_LOCK = 605
FORWARD_BARRAGE_PROJECTILE = 110
FORWARD_BARRAGE_DURATION_S = 3.0
FORWARD_BARRAGE_HIT = 608
FORWARD_BARRAGE_HIT_DURATION = 0x3266  # truncated binary16 0.2 s, ARAL 08 #7414
FORWARD_BARRAGE_MAX_FLIGHT_TICKS = math.ceil(12 / 16 * REPLAY_TICK_HZ)
FORWARD_BARRAGE_SHOT_TICKS = REPLAY_TICK_HZ // 10
FORWARD_BARRAGE_TICKS = round(FORWARD_BARRAGE_DURATION_S * REPLAY_TICK_HZ)
BARRAGE_DAMAGE = struct.Struct(">IIfHBB")


class BarrageEvidence:
    """Resolve the two-tick shots of Forward Barrage independently of a new basic attack."""

    def __init__(self):
        self.active = {}
        self.shots = {}
        self.arrivals = {}
        self.impacts = defaultdict(list)
        self.hits = set()
        self.launches = {}
        self.contacts = defaultdict(list)
        self.volleys = defaultdict(list)
        self.marked_hits = set()

    def fire(self, actor, pid, t):
        start = self.active.get(actor)
        if start is not None and 0 <= t - start <= FORWARD_BARRAGE_DURATION_S:
            self.shots[pid] = (actor, start, t)
            tick = simulation_tick(t)
            self.volleys[actor, start].append((tick, pid))
            if tick is not None:
                self.launches[actor, tick] = (start, pid)

    def contact(self, actor, target, t, instance, previous, chunk):
        tick = simulation_tick(t)
        if actor in self.active and instance and tick is not None:
            start = self.active[actor]
            self.contacts[target, tick].append((actor, start, instance))
            if (previous and previous[:3] == (chunk, t, OP_HEALTH_IMPACT)
                    and zero_padded(previous[3], BARRAGE_DAMAGE.size)):
                victim, shooter, value, word, school, flag = BARRAGE_DAMAGE.unpack_from(previous[3])
                if (math.isfinite(value) and value < 0 and (shooter, victim) == (actor, target)
                        and (word, school, flag) == (CRYSTAL_IMPACT_WORD, 1, 0)):
                    self.marked_hits.add((actor, target, tick, start))

    def after_channel(self, actor, target, t):
        # One of the last projectiles can reach a new target after the
        # channel ends. With no previous hit on that target require the
        # whole shot train and a fresh 608 immediately after this hit.
        tick = simulation_tick(t)
        rows = self.contacts.get((target, tick), ())
        if len(rows) != 1:
            return False
        source, start, _ = rows[0]
        first = simulation_tick(start)
        if source != actor or first is None or (actor, target, tick, start) not in self.marked_hits:
            return False
        end = first + FORWARD_BARRAGE_TICKS
        last = end - FORWARD_BARRAGE_SHOT_TICKS
        if not end <= tick <= last + FORWARD_BARRAGE_MAX_FLIGHT_TICKS:
            return False
        shots = self.volleys[actor, start]
        return ([at for at, _ in shots] == list(range(first, end, FORWARD_BARRAGE_SHOT_TICKS))
                and len({pid for _, pid in shots if pid}) == len(shots))

    def native_run(self, target, times, shooter=None):
        # Directed shots in ARAL 08 have no 0410. Require distinct short
        # hit markers on this target and an equally spaced train of earlier
        # launches from a single cast. A restored keyframe is not a hit.
        ticks = [simulation_tick(t) for t in times]
        if None in ticks or any(
            b - a != FORWARD_BARRAGE_SHOT_TICKS for a, b in zip(ticks, ticks[1:])
        ):
            return False
        rows = [self.contacts.get((target, tick), ()) for tick in ticks]
        if any(len(row) != 1 for row in rows):
            return False
        actor, start, _ = rows[0][0]
        if shooter is not None and shooter != actor:
            return False
        if (any(row[0][:2] != (actor, start) for row in rows)
                or len({row[0][2] for row in rows}) != len(rows)):
            return False
        for lag in range(1, FORWARD_BARRAGE_MAX_FLIGHT_TICKS + 1):
            fires = [self.launches.get((actor, tick - lag)) for tick in ticks]
            if all(f and f[0] == start for f in fires) and len(set(fires)) == len(rows):
                return True
        return False

    def detonate(self, pid, t, contact):
        shot = self.shots.pop(pid, None)
        if shot is None:
            return
        actor, start, fired = shot
        if fired < t and contact[-1] == 1:
            self.impacts[t].append((actor, start, contact, pid, fired))
        # Only exact 20 Hz wire labels count. A 100 ms gap on its own
        # is insufficient evidence to ignore a zero-flight damage burst.
        before = t
        for _ in range(FORWARD_BARRAGE_SHOT_TICKS):
            before = tick_start(before)
        if fired < t and before == fired:
            self.arrivals[actor, t] = (pid, start, fired)

    def shield_excess(self, target, balances, middle):
        """Isolate one extra loss inside five matching Forward Barrage hits."""
        if middle < 3 or middle + 2 >= len(balances):
            return None
        samples = balances[middle - 3:middle + 3]
        native = self.native_run(target, [t for t, _ in samples[1:]])
        drops = []
        shots = []
        for (prev, before), (t, after) in zip(samples, samples[1:]):
            impacts = self.impacts.get(t, ())
            if not (0 < t - prev <= 1 and 0 < after < before):
                return None
            if not native:
                if len(impacts) != 1:
                    return None
                shots.append(impacts[0])
            drops.append(before - after)
        if not native and not self.same_stationary_burst(shots, samples):
            return None
        return self.middle_drop(drops)

    @staticmethod
    def same_stationary_burst(shots, samples):
        # Require a single cast, identical impact coordinates and distinct
        # projectiles at 100 ms intervals in both launch and impact order.
        if len({shot[:3] for shot in shots}) != 1 or len({shot[3] for shot in shots}) != 5:
            return None
        for times in ([shot[4] for shot in shots], [t for t, _ in samples[1:]]):
            for earlier, later in zip(times, times[1:]):
                for _ in range(FORWARD_BARRAGE_SHOT_TICKS):
                    later = tick_start(later)
                if earlier != later:
                    return None
        return True

    @staticmethod
    def middle_drop(drops):
        if not all(math.isclose(drops[i], drops[0], abs_tol=0.001) for i in (1, 3, 4)):
            return None
        return drops[2] - drops[0] if drops[2] > drops[0] else None

    def confirms(self, actor, target, t):
        if self.after_channel(actor, target, t):
            return True
        before = t
        for _ in range(FORWARD_BARRAGE_SHOT_TICKS):
            before = tick_start(before)
        if ((actor, target, before) in self.hits and (actor, target, t) in self.hits
                and self.native_run(target, [before, t], actor)):
            return True
        current = self.arrivals.get((actor, t))
        if current is None:
            return False
        pid, start, fired = current
        previous = self.arrivals.get((actor, fired))
        return (
            previous is not None and previous[0] != pid and previous[1] == start
            and (actor, target, fired) in self.hits and (actor, target, t) in self.hits
        )


WARHAWK_TEMPLATE = 916
WARHAWK_BARRAGE_PROJECTILE = 201
WARHAWK_BARRAGE_PROFILE = 0x11A1FF52
WARHAWK_FLIGHT_TICKS = (16, 18, 20, 22, 24)
WARHAWK_BURN_STEP = REPLAY_TICK_HZ // 2
WARHAWK_BURN_DURATION = 8 * REPLAY_TICK_HZ
CHANNEL_VISUAL_TICKS = 9  # 450 ms on the simulation clock


def simulation_tick(t):
    """Only exact f32 tick labels may be compared as integer steps."""
    if not math.isfinite(t) or t < 0:
        return None
    tick = round(t * REPLAY_TICK_HZ)
    return tick if struct.unpack(">f", struct.pack(">f", tick / REPLAY_TICK_HZ))[0] == t else None


def zero_padded(body, size):
    """Accept native bodies and their 8-byte aligned VGR record forms."""
    return len(body) in (size, (size + 9) // 8 * 8 - 2) and not any(body[size:])


BLITZ_LANE_TEMPLATES = {287, 288, 289}
ENTITY_SPEED_OFFSET = 52
ENTITY_OWNER_OFFSET = 112
ENTITY_SLOT_OFFSET = 116
HERO_SLOT_OFFSET = 745
MOVEMENT_ATTRIBUTE = 18


def blitz_lane_arrival(records, start, index):
    """Require a declared lane walk to finish on its first reachable tick.

    Standard Blitz sends 03F8(slot, destination) then 042E(actor, origin).
    Extrapolating the previous walk across that order can misclassify a
    short turn back into a combat cell as an unexplained position jump.
    """
    chunk, arrival, _, end = records[index]
    ci, departure, _, origin = records[start]
    first, last = simulation_tick(departure), simulation_tick(arrival)
    if start == 0 or ci != chunk or first is None or last is None or first >= last:
        return False
    if not zero_padded(origin, 12) or not zero_padded(end, 12) or origin[:4] != end[:4]:
        return False
    order_chunk, when, action, route = records[start - 1]
    if ((order_chunk, when, action) != (chunk, departure, OP_MOVE_TO)
            or not zero_padded(route, 9) or route[1:9] != end[4:12]):
        return False
    actor, slot = origin[:4], route[0]
    # A candidate back-jump is rare. Walk only this chunk, back to the
    # last declaration. Never infer a speed through a stat or slot change.
    for j in range(index - 1, -1, -1):
        ci, _, op, row = records[j]
        if ci != chunk:
            return False
        if op == OP_ENTITY_SPAWN and len(row) > ENTITY_SLOT_OFFSET:
            if row[8:12] == actor:
                if (j >= start or row[ENTITY_SLOT_OFFSET] != slot
                        or struct.unpack_from(">I", row)[0] not in BLITZ_LANE_TEMPLATES
                        or struct.unpack_from(">I", row, ENTITY_OWNER_OFFSET)[0] not in (0, 0xFFFFFFFF)):
                    return False
                base, flat, pct = struct.unpack_from(">fff", row, ENTITY_SPEED_OFFSET)
                speed = (base + flat) * (1 + pct)
                distance = math.dist(struct.unpack_from(">ff", origin, 4), struct.unpack_from(">ff", end, 4))
                return (math.isfinite(speed) and speed > 0 and math.isfinite(distance)
                        and math.ceil(distance * REPLAY_TICK_HZ / speed) == last - first)
            if row[ENTITY_SLOT_OFFSET] == slot:
                return False
        if op == OP_HERO_SPAWN and len(row) > HERO_SLOT_OFFSET and row[HERO_SLOT_OFFSET] == slot:
            return False
        if row[:4] == actor:
            if op == OP_MOD_ATTR and (len(row) < 15 or row[12] == MOVEMENT_ATTRIBUTE):
                return False
            if op in (OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_DESTROY_ENTITY):
                return False
            if j > start and op in (OP_STOP_ACTOR, OP_MOVE_AND_FACE, OP_AUTO_MOVE, OP_TELEPORT_TO):
                return False
        if j > start and op in (OP_MOVE_TO, OP_SRV_MOVE) and row and row[0] == slot:
            return False
    return False


class GauntletWarnings:
    """ARAL 04 #22520..22709 and four more casts end 378 by forming 377."""

    WARNING, ARENA = 378, 377
    MARKERS = {WARNING: 522, ARENA: 514}
    FORM_TICKS = 22

    def __init__(self, local):
        self.local = local
        self.pending = {}
        self.confirmed = set()
        self.stale = set()

    def spawn(self, records, index, actor, template, owner, owner_template):
        ci, t, _, _ = records[index]
        if template == self.WARNING and actor in self.confirmed:
            self.stale.add(actor)
            return
        if (owner_template != ARDAN_TEMPLATE or template not in self.MARKERS
                or index + 1 >= len(records)):
            return
        chunk, at, op, body = records[index + 1]
        if (chunk != ci or at != t or op != OP_APPLY_BUFF_COMPACT
                or not zero_padded(body, BUFF_PREFIX.size)):
            return
        target, source, duration, instance, definition = BUFF_PREFIX.unpack_from(body)
        if (not instance or (target, source, duration, definition)
                != (actor, owner, 0xBC00, self.MARKERS[template])):
            return
        if template == self.WARNING:
            # An intervening checkpoint may repeat the same declaration.
            if self.pending.get(owner, (None,))[0] != actor:
                self.pending[owner] = (actor, t)
        elif owner in self.pending:
            warning, birth = self.pending.pop(owner)
            # Local records have exact tick labels. The five original
            # timestamps are 1.117 through 1.208 seconds apart.
            start, end = simulation_tick(birth), simulation_tick(t)
            formed = (start is not None and end == start + self.FORM_TICKS
                      if self.local else 1.1 <= t - birth <= 1.21)
            if actor != warning and formed:
                self.confirmed.add(warning)


class WeaponAbilityEvidence:
    """Identify weapon components that share word 10 with crystal hits."""

    # ARAL 01 #4359..4362 and ARAL 02 #6556..6559.
    DASH_DURATION_BITS = {213: 0x38CC, 214: 0x3800}
    TRACKED_PROFILE = 0x3E3270A0
    SELF_PROJECTILE = 52
    DASH_HIT_TICKS = 6
    SWEEP_HIT_TICKS = 4
    SHIMMER_STRIKE = 0x5DB5E8D7
    SHIMMER_CONTACT_WORD = 0x004A

    def __init__(self):
        self.orbits = {}
        self.windows = {}
        self.hits = Counter()
        self.exit_corrections = 0

    def reset(self, actor):
        self.orbits.pop(actor, None)
        self.windows.pop(actor, None)

    def dash(self, records, index, actor, slots):
        """Require the same hero, projectile definition, slots and launch tick."""
        self.windows.pop(actor, None)
        if index < 2 or index + 1 >= len(records):
            return
        ci, t, _, motion = records[index]
        marker, fire, _, anchor = records[index - 2:index + 2]
        if (marker[:3] != (ci, t, OP_APPLY_BUFF_EXTENDED)
                or fire[:3] != (ci, t, OP_FIRE_PROJ) or anchor[:3] != (ci, t, OP_MOVE_CORR)
                or not zero_padded(marker[3], 34) or not zero_padded(fire[3], 17)
                or not zero_padded(motion, 21) or motion[20] != 0
                or not zero_padded(anchor[3], 12) or anchor[3][:4] != motion[:4]):
            return
        target, owner, duration, instance, definition = BUFF_PREFIX.unpack_from(marker[3])
        stacks, x1, x2, operand, x4 = struct.unpack_from(">H4I", marker[3], BUFF_PREFIX.size)
        projectile, profile, param, shot, a, b, c = struct.unpack_from(">IIIHBBB", fire[3])
        speed, x, y, z = struct.unpack_from(">4f", motion, 4)
        ax, az = struct.unpack_from(">2f", anchor[3], 4)
        if (target == owner == actor and instance and definition == self.SELF_PROJECTILE
                and (stacks, x1, x2, x4) == (1, 0, 0, 0)
                and self.DASH_DURATION_BITS.get(operand) == duration
                and projectile and profile == self.TRACKED_PROFILE and shot == operand and not param
                and a == b == c and slots.get(a) == actor
                and speed > 0 and math.isfinite(speed + x + y + z + ax + az)):
            self.windows[actor] = (t, self.DASH_HIT_TICKS, set())

    def attached(self, actor, t, body, heroes):
        self.reset(actor)
        if (len(body) in (32, 38) and not any(body[4:12]) and not any(body[16:20])
                and not any(body[32:])):
            host = struct.unpack_from(">I", body, 12)[0]
            if host in heroes and host != actor:
                self.orbits[actor] = t

    def detached(self, actor):
        self.orbits.pop(actor, None)

    @classmethod
    def fallen_host_anchor(cls, rows, index, actor, previous, heroes):
        """The first correction after the host dies repeats the orbit end exactly."""
        # ff8a37e1 #38480..87, #38569..77: 0407 carries the orbit centre,
        # including X/Z from 042E. Match Kindred 831, 834, 27 and 818
        # by handle. This does not establish a voluntary leap or sweep hit.
        ci, t, _, fix = rows[index]
        if not zero_padded(fix, 12) or not 0 < t - previous <= .6:
            return False
        attached = ended = None
        for j in range(index-1, -1, -1):
            chunk, when, op, b = rows[j]
            if chunk != ci or when < previous:
                break
            if b[:4] != fix[:4]:
                continue
            if op == OP_ORBIT_END:
                if ended is not None or not zero_padded(b, 16) or b[4:8]+b[12:16] != fix[4:12]:
                    return False
                ended = j
            elif op == OP_ORBIT_START:
                if when != previous or not zero_padded(b, 32) or any(b[4:12]+b[16:20]):
                    return False
                attached, host = j, aral_actor(b[12:])
                break
            elif op in (OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_TELEPORT_TO, OP_PLAY_PT_ABILITY):
                return False
        if (attached is None or attached < 4 or host == actor or host not in heroes
                or ended is None or attached+3 >= ended-3 or ended+8 >= index
                or rows[attached+1][:3] != (ci, previous, OP_MOVE_CORR)
                or rows[attached+1][3][:4] != fix[:4]):
            return False
        at = rows[ended][1]
        timer = rows[ended-2]
        death = rows[ended+8]
        payment = rows[ended+6]
        if (not previous < at < t or timer[:3] != (ci, at, OP_MOD_COOLDOWN)
                or not zero_padded(timer[3], 13) or timer[3][:8] != struct.pack(">II", actor, cls.SHIMMER_STRIKE)
                or timer[3][12] != 1 or not 0 < struct.unpack_from(">f", timer[3], 8)[0] <= 110.
                or payment[:3] != (ci, at, OP_HEALTH_IMPACT) or not zero_padded(payment[3], ARAL_IMPACT.size)
                or payment[3][:8] != struct.pack(">II", host, actor)
                or ARAL_IMPACT.unpack_from(payment[3])[3:] != (cls.SHIMMER_CONTACT_WORD, 1, 0)
                or not -math.inf < struct.unpack_from(">f", payment[3], 8)[0] < 0
                or death[:3] != (ci, at, OP_ACTOR_DEATH) or not zero_padded(death[3], 8)
                or death[3][:8] != struct.pack(">II", host, actor)):
            return False
        handles = set()
        for offset, cancel, kind, bits in ((-4, -3, 831, 0x3d99), (-2, -1, 834, 0xbc00),
                                           (2, 1, 27, 0xbc00), (3, 2, 818, 0xbc00)):
            grant, removal = rows[attached+offset], rows[ended+cancel]
            g = aral_grant(grant[3])
            if (grant[:3] != (ci, previous, OP_APPLY_BUFF_COMPACT) or not g
                    or g[:3] != (actor, actor, bits) or g[4] != kind or not g[3] or g[3] in handles
                    or removal[:3] != (ci, at, OP_CANCEL_BUFF) or not zero_padded(removal[3], 8)
                    or removal[3][:8] != struct.pack(">II", actor, g[3])):
                return False
            handles.add(g[3])
        return True

    def exit_anchor(self, records, index, actor):
        # All eight ARAL 00 releases (#25553..25560 etc.) show the
        # corrected X/Z again at 0407 before the delayed leap starts.
        ci, t, _, correction = records[index]
        if actor not in self.orbits or not 0 < t - self.orbits[actor] <= 2.2 or index < 1:
            return False
        sequence = (OP_PLAY_PT_ABILITY, OP_MOVE_CORR, OP_APPLY_BUFF_COMPACT,
                    OP_APPLY_BUFF_COMPACT, OP_CANCEL_BUFF, OP_MOD_COOLDOWN,
                    OP_CANCEL_BUFF, OP_ORBIT_END)
        rows = records[index - 1:index - 1 + len(sequence)]
        if len(rows) != len(sequence) or any(
            row[:3] != (ci, t, op) or row[3][:4] != correction[:4]
            for row, op in zip(rows, sequence)
        ):
            return False
        play, cooldown, stop = rows[0][3], rows[5][3], rows[-1][3]
        if (not zero_padded(play, 17) or play[16] != 5 or not zero_padded(correction, 12)
                or not zero_padded(stop, 16) or stop[4:8] + stop[12:16] != correction[4:12]
                or not zero_padded(cooldown, 13) or cooldown[12] != 1
                or struct.unpack_from(">I", cooldown, 4)[0] != self.SHIMMER_STRIKE):
            return False
        for row, definition, duration in zip(rows[2:4], (61, 818), (0x4066, 0x3A66)):
            marker = row[3]
            if not zero_padded(marker, BUFF_PREFIX.size):
                return False
            target, source, bits, instance, kind = BUFF_PREFIX.unpack_from(marker)
            if target != source or not instance or (kind, bits) != (definition, duration):
                return False
        if any(not zero_padded(rows[i][3], 8) for i in (4, 6)):
            return False
        self.exit_corrections += 1
        self.windows[actor] = (t, self.SWEEP_HIT_TICKS, set())
        return True

    def hit(self, source, target, t, template):
        if source == target or source not in self.windows:
            return
        start, limit, victims = self.windows[source]
        first, now = simulation_tick(start), simulation_tick(t)
        elapsed = now - first if None not in (first, now) else (t - start) * REPLAY_TICK_HZ
        if 0 <= elapsed <= limit and target not in victims:
            victims.add(target)
            self.hits[template] += 1


# Viola has independent two-charge notes. At overdrive, the 3 s recharge
# can take 39 ticks with 35% CDR. Both tracks together can exceed 30
# updates/min without a single redundant set.
VIOLA_TEMPLATE = 924
VIOLA_NOTE_HASHES = (0x16FA5609, 0x13FA5150)
VIOLA_CAPACITY = 2
VIOLA_RECHARGE_TICKS = round(3 * (1 - 0.35) * REPLAY_TICK_HZ)
VIOLA_COOLDOWN_TICKS = round(0.3 * REPLAY_TICK_HZ)
VIOLA_COOLDOWN_BITS = 0x3E99999A
NOTE_COOLDOWN = struct.Struct(">IIIB")


def verified_note_charges(records, heroes):
    """Prove every set in a high-rate stream, including the first spend."""
    casts, cooldowns, last_cast, balances, recharging = {}, {}, {}, {}, {}
    for _, t, op, body in records:
        if op == OP_PLAY_PT_ABILITY and len(body) >= 17:
            actor = struct.unpack_from(">I", body)[0]
            if heroes.get(actor, {}).get("template") == VIOLA_TEMPLATE:
                casts[actor, body[16]] = t
        elif op == OP_MOD_COOLDOWN and len(body) >= NOTE_COOLDOWN.size:
            actor, ability, duration, mode = NOTE_COOLDOWN.unpack_from(body)
            if duration == VIOLA_COOLDOWN_BITS and mode == CHARGE_SET_MODE:
                cooldowns[actor, ability] = t
        elif op == OP_MOD_CHARGES:
            if len(body) < CHARGE_BODY.size:
                return False
            actor, slot, new, mode = CHARGE_BODY.unpack_from(body)
            tick = simulation_tick(t)
            if (heroes.get(actor, {}).get("template") != VIOLA_TEMPLATE
                    or slot >= len(VIOLA_NOTE_HASHES) or tick is None
                    or mode != CHARGE_SET_MODE or new > VIOLA_CAPACITY):
                return False
            key = actor, slot
            old = balances.get(key, VIOLA_CAPACITY)
            if new == old - 1:
                if (casts.get(key) != t or cooldowns.get((actor, VIOLA_NOTE_HASHES[slot])) != t
                        or key in last_cast and tick - last_cast[key] < VIOLA_COOLDOWN_TICKS):
                    return False
                last_cast[key] = tick
                recharging.setdefault(key, tick)
            elif new == old + 1 and key in recharging:
                if tick - recharging[key] < VIOLA_RECHARGE_TICKS:
                    return False
                if new == VIOLA_CAPACITY:
                    del recharging[key]
                else:
                    recharging[key] = tick
            else:
                return False
            balances[key] = new
    return bool(balances) and not recharging


def verified_mixed_charges(records, heroes):
    """Separate independently paid ammunition from a complete Viola cycle."""
    # abilities.json: Petal C +4992/+5064, Silvernail A +3000/+3216.
    # Action selectors are wire slots (both 2). Petal commands a munion
    # three ticks before payment. Silvernail plants the stake immediately.
    petal = 246
    profiles = {
        petal: (3, OP_PLAY_TGT_ABILITY, 3, 0xBA69E7AC, 0.4, 20),
        SILVERNAIL_TEMPLATE: (2, OP_PLAY_PT_ABILITY, 0, 0x5F70E4BF, 0.5, 7),
    }
    casts, balances, started, spent, deaths, respawns = {}, {}, {}, {}, {}, {}
    restored = set()
    for i, (_, t, op, body) in enumerate(records):
        if op not in (OP_PLAY_PT_ABILITY, OP_PLAY_TGT_ABILITY, OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_MOD_CHARGES):
            continue
        if len(body) < 4:
            return False
        actor = aral_actor(body)
        template = heroes.get(actor, {}).get("template")
        if template == VIOLA_TEMPLATE:
            continue
        if template not in profiles:
            if op == OP_MOD_CHARGES:
                return False
            continue
        capacity, play, delay, key, lock, recharge = profiles[template]
        tick = simulation_tick(t)
        if tick is None:
            return False
        if op == OP_ACTOR_DEATH:
            deaths[actor] = tick
        elif op == OP_ACTOR_RESPAWN:
            deaths.pop(actor, None)
            respawns[actor] = tick
        elif op == play:
            offset = 8 if template == petal else 16
            if zero_padded(body, offset + 1) and body[offset] == 2:
                if template == petal and body[4:8] != b"\xff" * 4:
                    return False
                casts[actor] = tick
        elif op == OP_MOD_CHARGES:
            if not i or not zero_padded(body, CHARGE_BODY.size):
                return False
            _, slot, new, mode = CHARGE_BODY.unpack_from(body)
            old = balances.get(actor, capacity)
            if slot != 2 or mode != CHARGE_SET_MODE or new > capacity or actor in deaths:
                return False
            if new == old - 1:
                _, at, opcode, debit = records[i-1]
                if (casts.pop(actor, None) != tick - delay or at != t or opcode != OP_MOD_COOLDOWN
                        or not zero_padded(debit, NOTE_COOLDOWN.size)
                        or debit[:13] != struct.pack(">IIfB", actor, key, lock, CHARGE_SET_MODE)
                        or actor in spent and tick - spent[actor] < round(lock * REPLAY_TICK_HZ)):
                    return False
                started.setdefault(actor, tick)
                spent[actor] = tick
            elif new == old + 1 and actor in started:
                # A death can postpone a refill, never advance one.
                elapsed = tick - started[actor]
                minimum = recharge * (1 - .35) if template == petal else recharge
                maximum = 30 if template == petal else recharge
                if (elapsed < round(minimum * REPLAY_TICK_HZ)
                        or elapsed > maximum * REPLAY_TICK_HZ and respawns.get(actor) != tick-1):
                    return False
                if new == capacity:
                    del started[actor]
                    restored.add(template)
                else:
                    started[actor] = tick
            else:
                return False
            balances[actor] = new
    # Do not accept truncated streams or an unobserved first refill.
    if restored != profiles.keys() or records[-1][2] != 0x03F1:
        return False
    end = simulation_tick(records[-1][1])
    for actor, start in started.items():
        recharge = profiles[heroes[actor]["template"]][-1]
        if end is None or deaths.get(actor, end+1) - start > recharge * REPLAY_TICK_HZ:
            return False
    return verified_note_charges(
        (r for r in records if r[2] != OP_MOD_CHARGES or aral_actor(r[3]) not in balances), heroes)


def outside_channel_window(previous, now):
    start, end = simulation_tick(previous), simulation_tick(now)
    if start is not None and end is not None:
        return end - start > CHANNEL_VISUAL_TICKS
    return now - previous > 0.45


class JouleBeam:
    """One point cast and one facing PFX sustain the entire Big Red Button."""

    TEMPLATE = 253
    SELECTOR = 2
    PROTON_CANNON = 0x3851EF78
    WINDUP_TICKS = 12
    # CHANNEL_TIME 1.5, TICKS_PER_SECOND 6. Quantize cumulative offsets,
    # not each period separately. Each offset can explain at most one hit.
    PULSES = frozenset((0, 3, 6, 10, 13, 16, 20, 23, 26))

    def __init__(self):
        self.aim = {}
        self.started = {}
        self.confirmed_hits = 0

    def cancel(self, actor):
        self.aim.pop(actor, None)
        self.started.pop(actor, None)

    @staticmethod
    def paid_release(rows, i):
        # aral_handled_separately defers 0416 until release. Require the
        # adjacent rank-specific energy debit, including the resource flags.
        ci, t, _, body = rows[i]
        if not i or not zero_padded(body, 17) or rows[i-1][:3] != (ci, t, OP_MOD_RES):
            return False
        cost = rows[i-1][3]
        return (zero_padded(cost, 11) and cost[:4] == body[:4]
                and struct.unpack_from(">f", cost, 4)[0] in (-100., -125., -150.)
                and cost[8:11] == bytes((2, 0, 1)))

    def point(self, actor, t, body, *, paid_release=False):
        self.cancel(actor)
        tick = simulation_tick(t)
        if tick is not None and body[16] == self.SELECTOR:
            x, _, z = struct.unpack_from(">3f", body, 4)
            self.aim[actor] = (tick, x, z, paid_release)

    def play(self, actor, t, body, *, reveal=None):
        pending = self.aim.pop(actor, None)
        tick = simulation_tick(t)
        if pending is None or tick is None:
            return
        cast, x, z, paid_release = pending
        ox, _, oz, heading = struct.unpack_from(">4f", body, 8)
        if paid_release:
            if (tick != cast + 1 or not zero_padded(body, 24) or not reveal
                    or reveal[:3] != (actor, actor, 0x4066) or not reveal[3] or reveal[4] != 61):
                return
        elif tick - cast not in (self.WINDUP_TICKS, self.WINDUP_TICKS + 1):
            return
        if (math.isfinite(x + z + ox + oz + heading)
                and math.hypot(z - oz, x - ox) > 0.001
                and math.cos(heading - math.atan2(z - oz, x - ox)) > 0.999):
            self.started[actor] = (tick, set())

    def hit(self, actor, t):
        if actor not in self.started:
            return False
        start, seen = self.started[actor]
        tick = simulation_tick(t)
        if tick is None or tick - start not in self.PULSES or tick in seen:
            return False
        seen.add(tick)
        self.confirmed_hits += 1
        return True


class WarhawkEvidence:
    """Connect a player's crystal damage to missile impacts and recurring burns."""

    def __init__(self):
        self.pending = {}
        self.impacts = Counter()
        self.hits = defaultdict(list)

    def fire(self, actor, t, body):
        pid, profile = struct.unpack_from(">II", body)
        tick = simulation_tick(t)
        if (profile == WARHAWK_BARRAGE_PROFILE and body[26] == body[27]
                and tick is not None and struct.unpack_from(">H", body, 24)[0] == WARHAWK_BARRAGE_PROJECTILE):
            self.pending[pid] = actor, tick, body[8:12], body[16:20]

    def detonate(self, t, body):
        shot = self.pending.pop(struct.unpack_from(">I", body)[0], None)
        if not shot:
            return
        actor, fired, x, z = shot
        tick = simulation_tick(t)
        # Three missiles (five with the talent) arrive 0.8s after release,
        # staggered at 0.1s. The vertical offset changes at impact.
        if (tick is not None and tick - fired in WARHAWK_FLIGHT_TICKS
                and body[16] == 1 and body[4:8] == x and body[12:16] == z):
            self.impacts[actor, tick] += 1

    def hit(self, actor, t, value, index):
        tick = simulation_tick(t)
        if tick is not None:
            self.hits[actor, tick].append((value, index))

    def confirmed(self):
        # Impacts can precede 0410 within their tick. Match after reading
        # the recording, requiring a unique same-target hit on each tick.
        result = set()
        for (actor, start), count in self.impacts.items():
            initial = self.hits.get((actor, start), ())
            if count != 1 or len(initial) != 1:
                continue
            damage, index = initial[0]
            result.add(index)
            burns = []
            for elapsed in range(WARHAWK_BURN_STEP, WARHAWK_BURN_DURATION + 1, WARHAWK_BURN_STEP):
                hits = self.hits.get((actor, start + elapsed), ())
                if len(hits) != 1 or hits[0][0] >= damage or (burns and hits[0][0] != burns[0][0]):
                    break
                burns.append(hits[0])
            if len(burns) >= 2:
                result.update(index for _, index in burns)
        return result


RISE_SOLO_MODE = b"*GameMode_5v5_SoloBots*"
VARYA_TEMPLATE = 413
RISE_VARYA_GOLD = bytes.fromhex("3e99999a060000000000")
RISE_VARYA_XP = bytes.fromhex("3d75c290080001000000")
VARYA_INCOME_HZ = 10


def rise_walk_clocks(records, scene_chunks, heroes):
    """Lower bounds on walks that resume in a batched native checkpoint."""
    # c65272bb #11705, #11843..57, #12291..12301 and #12587..97.
    # Two Varya gold/XP pairs arrive with the snapshot. Twelve pairs
    # span the resumed walk through the stop's payment. Each adjacent
    # pair of payments spans two movement ticks. Count just one step
    # between the pre-step checkpoint and its first live payment.
    slots = {h["slot"]: a for a, h in heroes.items() if h["template"] == VARYA_TEMPLATE}
    if not slots:
        return {}
    routes = {}
    spawned = {}
    resumes = set()
    live = set()
    pulses = defaultdict(list)
    stops = {}
    for i, (ci, t, op, body) in enumerate(records):
        if ci not in scene_chunks:
            continue
        start = scene_chunks[ci]
        if op == OP_SCENE_LOADED_DISMISS:
            live.add(ci)
        elif op == OP_HERO_SPAWN and len(body) >= 746 and t == start:
            actor = slots.get(body[745])
            if (actor and struct.unpack_from(">I", body, 8)[0] == actor
                    and struct.unpack_from(">I", body)[0] & 0xFFFF == VARYA_TEMPLATE):
                spawned[ci, actor] = t
        elif op == OP_MOVE_TO and len(body) >= 9 and body[0] in slots:
            actor = slots[body[0]]
            if ci in live and len(body) == 14 and not any(body[9:]):
                routes[actor] = (ci, body[:9])
            elif (t == start and (ci, actor) in spawned and len(body) == 9
                  and ci not in live and routes.get(actor) == (ci - 1, body)):
                resumes.add((ci, actor))
            else:
                routes.pop(actor, None)
        elif op in (OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_AUTO_MOVE, OP_TELEPORT_TO) and len(body) >= 4:
            actor = struct.unpack_from(">I", body)[0]
            routes.pop(actor, None)
            if (ci, actor) not in stops:
                resumes.discard((ci, actor))
        elif op == OP_STOP_ACTOR and len(body) >= 16:
            actor = struct.unpack_from(">I", body)[0]
            routes.pop(actor, None)
            if (ci, actor) in resumes:
                stops.setdefault((ci, actor), (t, i))
        elif op == OP_MOD_RES and body[4:] == RISE_VARYA_GOLD and i + 1 < len(records):
            actor = struct.unpack_from(">I", body)[0]
            if ((ci, actor) in resumes and ci in live
                    and records[i + 1] == (ci, t, OP_MOD_RES, body[:4] + RISE_VARYA_XP)):
                pulses[ci, actor].append((t, i))
    clocks = {}
    for key, (end, stop) in stops.items():
        start = spawned[key]
        payments = [(t, i) for t, i in pulses[key] if start <= t <= end]
        if (sum(t == start for t, _ in payments) != 2
                or sum(t == end for t, _ in payments) != 1 or payments[-1][1] <= stop):
            continue
        # Reject a duplicated or missing pulse train. Arrival jitter can
        # cover a second pulse plus one movement step, never a free clock
        # derived from arbitrary numbers of repeated 041D pairs.
        phases = [t - i / VARYA_INCOME_HZ for i, (t, _) in enumerate(payments)]
        if max(phases) - min(phases) > 1 / VARYA_INCOME_HZ + 1 / REPLAY_TICK_HZ:
            continue
        elapsed = (len(payments) - 1) / VARYA_INCOME_HZ + 1 / REPLAY_TICK_HZ
        if elapsed > end - start:
            clocks[key[1], start, end] = elapsed
    return clocks


class RiverBoosts:
    """c65272bb #3448..57, #8189..8411. Renewals share the first handle."""

    MAX_SPEED = 1.5

    def __init__(self):
        self.checkers = set()
        self.active = {}
        self.lockout = {}
        self.windows = defaultdict(list)

    def end(self, actor, t, instance=None):
        old = self.active.get(actor)
        if old and (instance is None or instance == old[2]):
            old[1] = min(old[1], t)
            del self.active[actor]

    def apply(self, t, op, body):
        actor, source, duration, instance, definition = TIMED_BUFF.unpack_from(body)
        if source != 0xFFFFFFFF or not instance:
            return
        if definition == 186:
            # Original Solo uses 1500 then 1515..1523. Hosted seats use
            # 1500..1509. The checker order is reversed in both streams.
            seat = actor - (1514 if 1515 <= actor <= 1523 else 1500)
            if (duration == -1 and 0 <= seat < 10 and instance == 6541 - seat
                    and ((op == OP_APPLY_BUFF_COMPACT and body[16:] in (b"", bytes(6)))
                         or (op == OP_APPLY_BUFF_EXTENDED and body[16:] == SINGLE_STACK_EXTRAS))):
                self.checkers.add(actor)
        elif definition == 187 and 0 < duration <= 5:
            self.end(actor, t)
            self.lockout[actor] = t + duration
        elif (definition == 188 and actor in self.checkers and op == OP_APPLY_BUFF_EXTENDED
              and t >= self.lockout.get(actor, 0.) and 0 < duration <= 0.5 and len(body) in (34, 38)
              and body[16:18] == b"\x00\x01" and not any(body[22:])):
            side = struct.unpack_from(">f", body, 18)[0]
            if abs(side) != 1:
                return
            old = self.active.get(actor)
            if old and old[1] > t and old[3] == side:
                old[1] = max(old[1], t + duration)
            else:
                self.end(actor, t)
                window = [t, t + duration, instance, side]
                self.active[actor] = window
                self.windows[actor].append(window)

    def distance(self, actor, start, end, z0, z1):
        # A walk may straddle a checkpoint or leave the river. Count only
        # time under a witnessed boost on the corresponding side of the map.
        return self.MAX_SPEED * sum(
            max(0., min(end, hi) - max(start, lo))
            for lo, hi, _, side in self.windows.get(actor, ())
            if max(z0 * side, z1 * side) > 0.
        )

    def outward_distance(self, actor, start, end, z0, z1):
        # c65272bb #8189..8411. The 188 action is applied after the
        # ARM64 0xc9ef0c..30 walk cap. Require uninterrupted coverage
        # and an outward path entirely on the side named by the pulses.
        if any(lo <= start < end <= hi and 0 < z0 * side < z1 * side
               for lo, hi, _, side in self.windows.get(actor, ())):
            return self.MAX_SPEED * (end - start)
        return 0.


def rise_scene_check(records, scene_chunks, *, simulation_clock=False):
    """Check the actual stream, including moves that never redeclare a reused id."""
    seen = defaultdict(set)
    births = set()
    last = {}
    slots = {}
    errors = 0
    samples = []

    def reject(chunk, when, actor, reason):
        nonlocal errors
        errors += 1
        if len(samples) < 6:
            samples.append(f"chunk {chunk} t={when:.3f} actor {actor} {reason}")

    for ci, t, op, body in records:
        if ci not in scene_chunks:
            continue
        last[ci] = t
        if op == OP_ENTITY_SPAWN and len(body) >= 117:
            tpl, skin, actor = struct.unpack_from(">III", body)
            template = tpl & 0xFFFF
            if NEUTRAL_DRAGON_SPAWN_S.get(template) == t:
                births.add((ci, template))
            slots[ci, body[116]] = actor
            if actor in RISE_STATIC_ACTORS:
                seen[ci].add(actor)
            if issue := spawn_problem(actor, template, skin):
                reject(ci, t, actor, issue)
        elif op == OP_HERO_SPAWN and len(body) >= 746:
            slots[ci, body[745]] = struct.unpack_from(">I", body, 8)[0]
        elif op == OP_MOVE_CORR and len(body) >= 12:
            actor = struct.unpack_from(">I", body)[0]
            if actor in RISE_STATIC_ACTORS:
                reject(ci, t, actor, "0x042E")
        elif op in (OP_MOVE_TO, OP_SRV_MOVE) and len(body) >= 9:
            actor = slots.get((ci, body[0]))
            if actor in RISE_STATIC_ACTORS:
                reject(ci, t, actor, f"{op:#06x} slot {body[0]}")

    # A partial opening may contain settings but no static declarations yet.
    for ci, actors in seen.items():
        start = scene_chunks[ci]
        expected = RISE_BASE_SHOPS
        if start >= RISE_RIVER_OPEN_S or actors & RISE_RIVER_SHOPS:
            expected = expected | RISE_RIVER_SHOPS
        for actor in sorted(expected - actors):
            reject(ci, start, actor, "missing shop")
        # Only manifested local replays have exact simulation tick labels.
        # A later checkpoint might legitimately follow a dragon kill.
        if simulation_clock:
            for template, birth in NEUTRAL_DRAGON_SPAWN_S.items():
                if start <= birth < last[ci] and (ci, template) not in births:
                    reject(ci, birth, "?", f"missing dragon {template} at first spawn")
    return {
        "pass": errors == 0,
        "value": f"{errors} conflicts in {len(seen)} scenes" + (" — " + ", ".join(samples) if samples else ""),
        "threshold": "Both shops per active pair, scheduled local dragon spawns, matching templates and skins, no moves for fixed Rise actors",
    }


def attack_reveal_checkpoint_check(records):
    """Count only checkpoint rows traced to the same live attack reveal shape."""
    origins = defaultdict(dict)
    checked = duplicates = 0
    samples = []
    chunk = None
    for ci, t, op, body in records:
        if ci != chunk:
            chunk, start = ci, t
            snapshot = None
        if ci and t == start and op == OP_SCENE_SETTINGS:
            snapshot = Counter()
            continue
        if snapshot is not None:
            # Same-tick live applications after 0470 are separate refreshes.
            # A partial scene without that closing marker is inconclusive.
            if t != start:
                snapshot = None
            elif op == OP_SCENE_LOADED_DISMISS:
                for (actor, definition), count in snapshot.items():
                    checked += count
                    duplicates += count - 1
                    if count > 1 and len(samples) < 3:
                        samples.append(
                            f"chunk {ci} actor {actor} def {definition} x{count}"
                        )
                snapshot = None
                continue
        if op in (OP_ACTOR_DEATH, OP_DESTROY_ENTITY) and len(body) >= 4:
            origins.pop(struct.unpack_from(">I", body)[0], None)
        if (
            op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION)
            and len(body) >= 8
        ):
            actor, instance = struct.unpack_from(">II", body)
            origins.get(actor, {}).pop(instance, None)
        if (
            op not in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED)
            or len(body) < BUFF_PREFIX.size
        ):
            continue
        target, source, duration, instance, definition = BUFF_PREFIX.unpack_from(body)
        tail = body[BUFF_PREFIX.size :]
        compact = op == OP_APPLY_BUFF_COMPACT and tail in (b"", bytes(6))
        reveal = target == source and definition in ATTACK_REVEAL_DEFS
        if snapshot is None:
            if reveal and compact and duration == ATTACK_REVEAL_DURATION_BITS:
                origins[target][instance] = definition
            else:
                origins.get(target, {}).pop(instance, None)
            continue
        # A short remaining duration alone cannot distinguish these pulses
        # from other grants, including permanent GloballyVisible.
        if (
            reveal
            and 0 < duration <= ATTACK_REVEAL_DURATION_BITS
            and (
                compact
                or (op == OP_APPLY_BUFF_EXTENDED and tail == SINGLE_STACK_EXTRAS)
            )
            and origins.get(target, {}).get(instance) == definition
        ):
            snapshot[target, definition] += 1
    return {
        "pass": duplicates == 0,
        "value": f"{duplicates}/{checked} duplicate attack reveal rows"
        + (" — " + ", ".join(samples) if samples else ""),
        "threshold": "0 duplicate self attack reveals per checkpoint actor and definition (61 or 66)",
    }


# Retail Casual ARAL groups. A packet is evidence only for its own actor,
# instance and tick. Transport padding and the impact's fourth tag byte matter.
STUN, SILENCE, SILVERNAIL_TEMPLATE = 22, 32, 432
STUN, SILENCE, SILVERNAIL_TEMPLATE = 22, 32, 432
OP_BOUNCE = 0x0402
ARAL_LANCE, ARAL_YLVA, ARAL_LYRA, ARAL_RONA, ARAL_VOX = 275, 436, 269, 260, 258


WAR_TREADS, WAR_TREADS_SPEED = 497, 282
JOURNEY_BOOTS, JOURNEY_SPEED = 489, 280
HALCYON_CHARGERS, CHARGERS_SPEED = 490, 281
CHARGERS_SECONDS = 3
SPRINT_GRANTS = (WAR_TREADS_SPEED, JOURNEY_SPEED, CHARGERS_SPEED)
WAR_TREADS_SECONDS = 3.

ARAL_KESTREL, ARAL_INARA = 267, 440
ARAL_ALPHA, ARAL_TAKA, ARAL_REZA, ARAL_PHINN = 268, 256, 403, 279
ARAL_TONY, TONY_WARNING, TONY_INDICATOR = 397, 867, 398
ARAL_ALPHA_SLOW, ARAL_POLITE_COMPANY = 691, 632
ARAL_ALPHA_CHARGE = 693
ARAL_DISPLACEMENT_LOCK, ARAL_DELAYED_STUN = 34, 23


ARAL_RED_MIST, ARAL_RED_MIST_TAIL = 579, 580
ARAL_RALLY_SPEED = 1164
ARAL_PLATFORM_SECONDS = 20.
ARAL_PLATFORM_SPEED = 4.
ARAL_PLATFORM_CONTROLLER = struct.pack(">H16x", 1)
ARAL_PAD_REGEN = 174
ARAL_PAD_REGEN_FLAGS = struct.pack(">H10xH4x", 1, 452)
ARAL_ON_PLATFORM, ARAL_RECHARGE = 121, 251
ARAL_RECHARGE_FLAGS = struct.pack(">H16x", 7)
ARAL_FLAT_SPEED_REWARD, ARAL_BARRIER_REWARD = 21, 347
ARAL_ALPHA_REFRESH = 689

ARAL_MINE, ARAL_WAVE = 438, 343


MAX_TIMER_ROUNDING = 2**-9  # Half a binary16 ULP for timers below eight seconds.
ARAL_DISPLACEMENT_INTERRUPTION = 19
HERO_CONTACT_RADIUS = .7
ARAL_RED_MIST_COOLDOWN = 0xF3AD2EDC
ARAL_IMPACT = struct.Struct(">IIfHBB")
ARAL_GRANT = struct.Struct(">IIHIH")


class AralDeparture(ActionBoosts):
    # b98d3255 #3050, #3453..3496: the platform refreshes the 20 s
    # controller. The ARAL curve starts at 4 u/s (maps/aral.rs).
    DECAY = {ActionBoosts.MATCH_START: (ARAL_PLATFORM_SPEED, ARAL_PLATFORM_SECONDS),
             ActionBoosts.HOMEGUARD: ActionBoosts.DECAY[ActionBoosts.HOMEGUARD]}
    SPRINT = {WAR_TREADS_SPEED: ActionBoosts.SPRINT[WAR_TREADS_SPEED]}


def aral_actor(body):
    return struct.unpack_from(">I", body)[0] if len(body) >= 4 else None


def aral_grant(body):
    if zero_padded(body, ARAL_GRANT.size):
        return ARAL_GRANT.unpack_from(body)
    return None


REIM_TEMPLATE = 266
WINTER_SPIRE_COOLDOWN = 0x59E6B9C5


def spire_resume(rows, i, actor, stop_index):
    """8033dd36 #8050..63: stop, anchored point play, debit, pursuit.

    Fold places the correction immediately before the point play. Require
    Winter Spire's own release on the intervening tick. A second pursuit
    or another order by the caster invalidates this sequence.
    """
    if stop_index is None or i < stop_index + 4:
        return False
    chunk, t, command, order = rows[i]
    ci, at, op, stop = rows[stop_index]
    tick = simulation_tick(at)
    if (ci != chunk or op != OP_STOP_ACTOR or command != OP_SRV_MOVE
            or tick is None or simulation_tick(t) != tick + 2
            or not zero_padded(stop, 17) or stop[16] or aral_actor(stop) != actor
            or not zero_padded(order, 14) or order[13] != 1):
        return False
    events = []
    for part, when, code, body in rows[stop_index+1:i]:
        if part != ci or (code in (OP_MOVE_TO, OP_SRV_MOVE) and body[:1] == order[:1]):
            return False
        if aral_actor(body) == actor and code in (
                OP_MOVE_CORR, OP_PLAY_PT_ABILITY, OP_MOD_COOLDOWN, OP_PLAY_TGT_ABILITY,
                OP_STOP_ACTOR, OP_AUTO_MOVE, OP_TELEPORT_TO, OP_CANCEL_ABILITY, OP_MOVE_AND_FACE):
            events.append((simulation_tick(when), code, body))
    if [(step, code) for step, code, _ in events] != [
            (tick, OP_MOVE_CORR), (tick, OP_PLAY_PT_ABILITY), (tick + 1, OP_MOD_COOLDOWN)]:
        return False
    fix, play, debit = (event[2] for event in events)
    if not (zero_padded(fix, 12) and fix[:12] == stop[:8] + stop[12:16]
            and zero_padded(play, 17) and play[16] == 0 and zero_padded(debit, 13)):
        return False
    _, key, seconds, mode = struct.unpack_from(">IIfB", debit)
    return (key == WINTER_SPIRE_COOLDOWN and mode == 1 and 0 < seconds < math.inf
            and all(map(math.isfinite, struct.unpack_from(">3f", play, 4))))


def caine_reload(rows, i, actor):
    """8033dd36 #1941..1946: empty clip, three overrides and the reload speed grant."""
    if i < 4 or i + 1 >= len(rows):
        return False
    ci, t, _, _ = rows[i]
    instances = set()
    for idx, definition in ((i-4, CAINE_RELOAD), (i, CAINE_SPEED), (i+1, CAINE_CONTROL)):
        row = rows[idx]
        grant = aral_grant(row[3])
        if (row[:3] != (ci, t, OP_APPLY_BUFF_COMPACT) or not grant
                or grant[:3] != (actor, actor, 0x4000) or grant[4] != definition):
            return False
        instances.add(grant[3])
    return len(instances) == 3 and 0 not in instances and all(
        row[:3] == (ci, t, OP_OVERRIDE_ABILITY) and zero_padded(row[3], 13)
        and struct.unpack_from(">IIIB", row[3]) == (actor, slot, 3, 0)
        for slot, row in enumerate(rows[i-3:i], 8))

def binary32(value):
    return struct.unpack(">f", struct.pack(">f", value))[0]


class AralEvidence:
    def __init__(self, records, templates):
        self.enabled = any(op == OP_SCENE_SETTINGS and len(b) >= 69 and b[:64] == ARAL_MODE
                           and b[69:] in (b"", b"\0") for _, _, op, b in records)
        self.templates = templates
        self.children = {}
        self.checkpoint = None
        self.points = {}
        self.weapon = {}
        self.victims = set()

        self.grants = {}
        self.tails = set()
        self.channel_end = None
        self.last_damage = {}
        self.vox_attacks = {}
        self.vox_awards = {}
        self.refreshes = Counter()
        self.slides = {}

        self.rallies = defaultdict(list)
        self.rally_pairs = defaultdict(list)
        self.platform = defaultdict(list)
        self.pad_pairs = defaultdict(list)
        self.respawn_pulses = set()
        self.action_ends = defaultdict(list)
        self.platform_controller = {}
        self.platform_pulse = {}
        self.pending_platform_seeks = {}
        self.platform_seeks = {}
        self.anchors = {}
        self.paired_at = {}
        self.viewer_team = None
        self.viewer = None
        self.sides = {}
        self.hidden = set()
        self.origins = {}
        self.charges = set()
        self.speed_delta = {}
        self.fortified = {}
        self.sprints = defaultdict(list)
        self.equipment = defaultdict(dict)
        self.hidden_sprints = defaultdict(list)
        self.owner_sprints = {}
        self.split_sprints = defaultdict(list)
        self.sprint_intervals = defaultdict(set)
        self.lost_sight = {}
        self.pending_fog = {}

    def masked_spawn(self, body):
        # An enemy outside the recording seat's sight carries the last
        # witnessed coordinates, sometimes the pad, not a new observation.
        team = self.viewer_team
        if not self.enabled or team not in ARAL_PADS or len(body) not in (746, 750):
            return False
        side = struct.unpack_from(">I", body, 12)[0]
        return (side == 3 - team and body[HERO_VISIBILITY_REQUIRED + team] == NORMAL_SIGHT
                and body[HERO_VISIBILITY_MASK + team] == body[HERO_VISIBILITY_AUX + team] == 0
                and body[HERO_VISIBILITY_MASK + side] == TEAM_SIGHT)

    def restored_walk(self, records, index, moves):
        """A visible waypoint restore provides a new pre-step position.

        c65272bb actor 1517 repeats the live 03F8 from chunk 1 #1353
        in chunk 2 #57. ARAL delivers the sight rows separately. Require
        both teams' 042B evidence before measuring either half of the walk.
        """
        ci, t, _, body = records[index]
        if self.checkpoint != (ci, t) or not moves or not self.masked_spawn(body):
            return False
        actor, side = struct.unpack_from(">II", body, HERO_ACTOR_OFFSET)
        at, op, x, z = moves[-1]
        if (op != OP_MOVE_TO or not at < t or not all(map(math.isfinite, (x, z)))
                or struct.unpack_from(">I", body, HERO_DEATH_STATE_OFFSET)[0]):
            return False
        for j in range(index + 1, len(records) - 2):
            chunk, when, code, row = records[j]
            if (chunk, when) != (ci, t) or code in (OP_HERO_SPAWN, OP_SCENE_LOADED_DISMISS):
                return False
            if code != OP_MOVE_TO:
                continue
            if not zero_padded(row, 9) or row[:9] != struct.pack(">Bff", body[HERO_SLOT_OFFSET], x, z):
                return False
            viewer, ally = records[j+1:j+3]
            if any(r[:3] != (ci, t, OP_MOD_VIS) or not zero_padded(r[3], 8) for r in (viewer, ally)):
                return False
            target, team, state, mask, aux = struct.unpack_from(">I4B", viewer[3])
            return ((target, team, state) == (actor, self.viewer_team, NORMAL_SIGHT)
                    and (mask | aux) & state == state
                    and ally[3][:8] == struct.pack(">I4B", actor, side, NORMAL_SIGHT, TEAM_SIGHT, 0))
        return False

    def observe(self, records, i):
        ci, t, op, b = records[i]
        if op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION) and len(b) >= 8:
            key = struct.unpack_from(">II", b)
            prior = self.grants.get(key)
            if prior and prior[0] in (ActionBoosts.MATCH_START, ARAL_RALLY_SPEED):
                self.action_ends[key].append(t)
        if op == OP_ITEM_GRANT and zero_padded(b, 12):
            actor, template, instance = struct.unpack_from(">III", b)
            if instance and template in (WAR_TREADS, JOURNEY_BOOTS, HALCYON_CHARGERS):
                self.equipment[actor][instance] = template
        elif op == OP_CONSUME_ITEM and len(b) >= 8:
            actor, instance = struct.unpack_from(">II", b)
            self.equipment[actor].pop(instance, None)

        if op == OP_SCENE_SETTINGS and ci and b[:64] == ARAL_MODE:
            self.checkpoint = ci, t
            self.pending_platform_seeks.clear()
        elif op == OP_SCENE_LOADED_DISMISS:
            if self.checkpoint == (ci, t):
                self.platform_seeks.update(self.pending_platform_seeks)
            self.checkpoint = None
            self.pending_fog.clear()
        if op == OP_MATCH_SETTINGS:
            previous_view = self.viewer, self.viewer_team
            self.viewer_team = None
            self.viewer = None
            self.hidden.clear()
            self.pending_fog.clear()
            if len(b) >= MATCH_VIEWER.size and b[MATCH_VIEWER.size:] in (b"", b"\0"):
                viewer, mode, team = MATCH_VIEWER.unpack_from(b)
                if viewer and mode == ARAL_MODE and team in ARAL_PADS:
                    self.viewer = viewer
                    self.viewer_team = team
                    # A seek header is not a sight gain. Carry a witnessed
                    # loss only over adjacent chunks for the same seat and
                    # only if the new declaration independently confirms fog.
                    tick = simulation_tick(t)
                    if (previous_view == (viewer, team) and i >= 7 and records[i-7][0] == ci-1
                            and tick is not None and simulation_tick(records[i-7][1]) == tick-1
                            and all(row[:3] == (ci, t, OP_PLAYER_INFO) for row in records[i-6:i])
                            and i+1 < len(records) and records[i+1][:3] == (ci, t, OP_SCENE_SETTINGS)
                            and records[i+1][3][:64] == ARAL_MODE):
                        self.pending_fog.update(self.lost_sight)
            self.lost_sight.clear()
        elif op == OP_HERO_SPAWN and len(b) in (746, 750):
            actor, side = struct.unpack_from(">II", b, 8)
            self.sides[actor] = side
            if self.checkpoint == (ci, t) and self.masked_spawn(b):
                self.hidden.add(actor)
                if actor in self.pending_fog:
                    self.lost_sight[actor] = self.pending_fog.pop(actor)
            else:
                self.hidden.discard(actor)
                self.lost_sight.pop(actor, None)
        elif op == OP_MOD_VIS and zero_padded(b, 8):
            actor, team, state, mask, aux = struct.unpack_from(">I4B", b)
            if team == self.viewer_team and self.sides.get(actor) == 3 - team:
                if state and (mask | aux) & state == state:
                    self.hidden.discard(actor)
                    self.lost_sight.pop(actor, None)
                else:
                    self.hidden.add(actor)
                    self.lost_sight.setdefault(actor, t)

        elif op == OP_MOD_ATTR and zero_padded(b, 16) and b[12:16] == bytes((MOVEMENT_ATTRIBUTE, 1, 0, 0)):
            actor, source, speed = struct.unpack_from(">IIf", b)
            if source == 0xffffffff and math.isfinite(speed):
                self.speed_delta[actor] = ci, t, speed
        elif op == OP_HEALTH_IMPACT and zero_padded(b, ARAL_IMPACT.size):
            target, source, amount, word, school, flags = ARAL_IMPACT.unpack_from(b)
            if target != source and math.isfinite(amount) and amount < 0:
                self.last_damage[source] = (ci, t, i)
                if (self.templates.get(source) == ARAL_VOX
                        and (word, school, flags) == (BASIC_ATTACK_IMPACT_WORD, 0, 0)):
                    self.vox_attacks[source] = ci, t, i

        elif op == OP_AUTO_MOVE and zero_padded(b, 21):
            charge = self.alpha_charge(records, i)
            self.charges.discard(aral_actor(b))
            if b[20] != 1 and not charge:
                self.slides.pop(aral_actor(b), None)
                return
            speed, x, _, z = struct.unpack_from(">4f", b, 4)
            tick = simulation_tick(t)
            if tick is not None and 0 < speed < math.inf:
                actor = aral_actor(b)
                self.slides[actor] = tick, speed, x, z
                if charge:
                    self.charges.add(actor)
                self.origins.pop(actor, None)
                if charge or self.bounce_origin(records, i):
                    self.origins[actor] = struct.unpack_from(">ff", records[i+1][3], 4)
        elif op in (OP_STOP_ACTOR, OP_TELEPORT_TO, OP_MOVE_AND_FACE):
            self.slides.pop(aral_actor(b), None)

        elif op == OP_ENTITY_SPAWN and len(b) >= 117:
            child = aral_actor(b[8:])
            identity = aral_actor(b[ENTITY_OWNER_OFFSET:]), aral_actor(b) & 0xffff
            # Seeking redeclares surviving mines. Only an uninterrupted
            # child with the same owner and template retains its birth time.
            if self.checkpoint != (ci, t) or self.children.get(child, ())[:2] != identity:
                self.children[child] = (*identity, t)
        elif op == OP_DESTROY_ENTITY:

            self.children.pop(aral_actor(b), None)
        elif op in (OP_ACTOR_DEAD, OP_ACTOR_DEATH, OP_ACTOR_RESPAWN):
            self.points.pop(aral_actor(b), None)
            self.weapon.pop(aral_actor(b), None)
            self.platform_controller.pop(aral_actor(b), None)
            self.platform_pulse.pop(aral_actor(b), None)
        elif op == OP_PLAY_PT_ABILITY and zero_padded(b, 17):
            self.points[aral_actor(b)] = (t, b[16])

        elif op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and len(b) >= 8:
            key = struct.unpack_from(">II", b)
            previous = self.grants.pop(key, None)
            if previous and previous[0] == ActionBoosts.MATCH_START:
                self.platform_pulse.pop(key[0], None)
                if self.platform_controller.get(key[0]) == key[1]:
                    self.platform_controller.pop(key[0])
            if (op == OP_CANCEL_BUFF and previous and previous[:2] == (ARAL_RED_MIST, key[0])
                    and zero_padded(b, 8)):
                self.channel_end = (ci, t, i, *key)
        elif (op == OP_MOD_RES and zero_padded(b, 12) and b[8:12] == bytes((4, 0, 1, 0))
              and self.templates.get(aral_actor(b)) == ARAL_VOX):
            actor = aral_actor(b)
            # Vox's resonance impact can intervene after the basic attack.
            hit = self.vox_attacks.pop(actor, None)
            if (hit and hit[:2] == (ci, t) and 0 < i - hit[2] <= 16
                    and 0 < struct.unpack_from(">f", b, 4)[0] < math.inf):
                self.vox_awards[actor] = ci, t
        elif op == OP_MOD_BUFF_DURATION and zero_padded(b, 12):
            self.duration(records, i)
        elif op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED) and len(b) >= ARAL_GRANT.size:
            target, source, bits, instance, definition = ARAL_GRANT.unpack_from(b)
            duration = struct.unpack_from(">e", b, 8)[0]
            previous = self.grants.get((target, instance))
            # A checkpoint serializes the remaining timer as binary16. Keep
            # the original refresh period only for the same live deadline.
            if not (self.checkpoint == (ci, t) and previous and previous[:2] == (definition, source)
                    and 0 < duration <= previous[2] <= 8 and 0 < previous[4] <= previous[2]
                    and (last := simulation_tick(previous[3])) is not None
                    and (now := simulation_tick(t)) is not None and last < now
                    and abs(previous[4] - (now-last)/REPLAY_TICK_HZ - duration) <= MAX_TIMER_ROUNDING):
                self.grants[target, instance] = (definition, source, duration, t, duration)
            cast, selector = self.points.get(source, (-1, None))
            template = self.templates.get(source)

            if (definition == WAR_TREADS_SPEED and source in self.hidden and source != target
                    and op == OP_APPLY_BUFF_COMPACT and aral_grant(b) and instance
                    and duration == WAR_TREADS_SECONDS and not self.checkpoint
                    and self.sides.get(target) == self.sides.get(source) in ARAL_PADS
                    and WAR_TREADS in self.equipment[source].values()):
                # ARAL item_team_fixtures: the caster is always in their own
                # radius. Fog filters the self-grant but not a visible ally's.
                self.hidden_sprints[source].append((t, t + duration))

            # Polite Company grants fortified health and a separate timed
            # speed reward on the same tick as the movement stat increase.
            if op == OP_APPLY_BUFF_COMPACT and aral_grant(b) and instance and duration == 2.:
                if template == ARAL_PHINN and definition == ARAL_POLITE_COMPANY:
                    self.fortified[target] = ci, t, source
                if target == source and definition == ARAL_FLAT_SPEED_REWARD:
                    dc, dt, speed = self.speed_delta.get(target, (None, None, 0))
                    fc, ft, caster = self.fortified.get(target, (None, None, None))
                    if ((dc, dt) == (fc, ft) == (ci, t) and 0 < speed <= 3.1
                            and self.sides.get(target) == self.sides.get(caster) in ARAL_PADS):
                        self.sprints[target].append((t, t + duration))
            # All three captures repeatedly grant 20s def 254. The first
            # 15s are already excluded by the spawn gate. The remaining
            # 5s still decay outside StatBlock[18] (maps/aral.rs).
            if (source == target and definition == ActionBoosts.MATCH_START
                    and 0 < duration <= ARAL_PLATFORM_SECONDS and instance):
                self.platform[target].append((t, duration))
                # A seek retains the original controller handle but its
                # deadline belongs to the latest full live platform pulse.
                if (op == OP_APPLY_BUFF_EXTENDED and t == 0 and not ci
                        and duration == ARAL_PLATFORM_SECONDS
                        and b[ARAL_GRANT.size:] == ARAL_PLATFORM_CONTROLLER):
                    self.platform_controller[target] = instance
                elif op == OP_APPLY_BUFF_COMPACT and aral_grant(b):
                    if self.checkpoint == (ci, t):
                        pulse = self.platform_pulse.get(target)
                        if (self.platform_controller.get(target) == instance
                                and previous and previous[:2] == (definition, source)
                                and pulse is not None and 0 < t - pulse < ARAL_PLATFORM_SECONDS
                                and struct.pack(">e", ARAL_PLATFORM_SECONDS - (t - pulse)) == b[8:10]):
                            self.pending_platform_seeks[target, tick_start(t)] = pulse
                    elif duration == ARAL_PLATFORM_SECONDS and simulation_tick(t) is not None:
                        self.platform_pulse[target] = t
                        # b98d3255 #762..63, #766..67: the platform pairs
                        # its full speed pulse with a 1.5 s regen controller.
                        if i+1 < len(records) and records[i+1][:3] == (ci, t, OP_APPLY_BUFF_EXTENDED):
                            regen = records[i+1][3]
                            if zero_padded(regen, 34) and regen[ARAL_GRANT.size:34] == ARAL_PAD_REGEN_FLAGS:
                                a, s, d, h, df = ARAL_GRANT.unpack_from(regen)
                                if (a, s, d, df) == (target, target, 0x3e00, ARAL_PAD_REGEN) and h and h != instance:
                                    self.pad_pairs[target].append((t, instance))
                                    if self.respawn_pulse(records, i, target, instance, h):
                                        self.respawn_pulses.add((target, t, instance))
            # b98d3255 #17472..18701. Each pulse refreshes a decaying
            # 2.5 u/s client-local boost, even after the dash is consumed.
            if (template == ARAL_INARA and definition == ARAL_RALLY_SPEED and duration in (7., 8., 9.)
                    and op == OP_APPLY_BUFF_COMPACT and aral_grant(b)):
                self.rallies[target].append((t, duration))
                # b98d3255 #17472..74 and #17508..10. The ally and Inara
                # get distinct handles on the same pulse, in wire order.
                if (instance and source != target and not self.checkpoint
                        and self.sides.get(target) == self.sides.get(source) in ARAL_PADS
                        and i + 1 < len(records) and records[i+1][:3] == (ci, t, op)
                        and aral_grant(records[i+1][3]) == (source, source, bits, instance+1, definition)):
                    self.rally_pairs[target].append((t, duration, source, instance))
            # ff8a37e1 #5869 and b98d3255 #9313. Def 757 is talent dependent.
            if (template == ARAL_LANCE and target == source and definition == 741
                    and bits == 0x4000 and selector == 1 and 0 <= t - cast <= .201
                    and op == OP_APPLY_BUFF_COMPACT and aral_grant(b)):
                self.weapon[source] = (ci, t)
            # 8033dd36 #4308..4315, placement emits its own weapon component.
            if (template == ARAL_YLVA and definition == 1052 and bits == 0x4000
                    and op == OP_APPLY_BUFF_COMPACT and aral_grant(b)
                    and self.children.get(target) == (source, ARAL_MINE, t)
                    and i >= 3 and records[i-1][:3] == (ci, t, OP_APPLY_BUFF_COMPACT)
                    and (grant := aral_grant(records[i-1][3]))
                    and grant[:3] == (target, source, INFINITE_DURATION_BITS) and grant[4] == 1051
                    and records[i-3][:3] == (ci, t, OP_PLAY_TGT_ABILITY)
                    and records[i-3][3][:9] == struct.pack(">IIB", source, 0xffffffff, 4)):
                self.weapon[source] = (ci, t)

    def duration(self, records, i):
        ci, t, _, b = records[i]
        a, instance, duration = struct.unpack_from(">IIf", b)
        previous = self.grants.get((a, instance))
        if not previous:
            return
        # Retain the full grant across partial countdowns, but measure
        # liveness from the latest advertised deadline.
        df, source, initial, start, remaining = previous
        self.grants[a, instance] = (df, source, initial, t, duration)
        # Talent_Vox_SoundBarrier +328: four seconds. A capped barrier
        # can publish its new deadline later, when the older layer ends.
        # Match the exact remaining ticks to a distinct hit and HP award.
        if (df == ARAL_BARRIER_REWARD and source == a and instance and initial == 4
                and 0 < duration < initial and a in self.vox_awards):
            chunk, at = self.vox_awards.pop(a)
            now, then = simulation_tick(t), simulation_tick(at)
            if (chunk == ci and start < at < t and at - start < remaining
                    and now is not None and then is not None
                    and duration == binary32(initial - (now - then) / REPLAY_TICK_HZ)):
                self.refreshes[df] += 1
        # ff8a37e1 #5709 and #5812..5816. A hit renews an existing
        # timed self grant at full duration. The award can intervene
        # between the hit and its refresh. Neither the definition nor
        # an arbitrary 0441 on the same tick suffices by itself.
        damage = self.last_damage.get(a)
        if (instance and damage and damage[:2] == (ci, t) and 1 <= i - damage[2] <= 8
                and source == a and initial == duration and .15 <= t-start < min(remaining, duration)
                and records[i-1][:2] == (ci, t)):
            op, prev = records[i-1][2:]
            barrier = (df == ARAL_BARRIER_REWARD and duration == 4
                       and op == OP_MOD_RES and zero_padded(prev, 12)
                       and aral_actor(prev) == a and prev[8:11] == bytes((4, 0, 1))
                       and 0 < struct.unpack_from(">f", prev, 4)[0] < math.inf)
            impact = (df == ARAL_FLAT_SPEED_REWARD and duration == 2 and damage[2] == i-1)
            heal = (df == ARAL_ALPHA_REFRESH and duration == 8
                    and op == OP_HEALTH_IMPACT and zero_padded(prev, ARAL_IMPACT.size)
                    and prev[:8] == struct.pack(">II", a, a)
                    and 0 < struct.unpack_from(">f", prev, 8)[0] < math.inf)
            if barrier or impact or heal:
                self.refreshes[df] += 1
        # 8454884c #25928..25930. Red Mist ends with a finite one-second
        # tail, immediately after the channel cancel and its cooldown.
        if (df == ARAL_RED_MIST_TAIL and a == source and self.templates.get(a) == ARAL_RONA
                and initial == remaining == -1 and duration == 1 and i >= 2
                and self.channel_end == (ci, t, i-2, a, instance-1)
                and records[i-1][:3] == (ci, t, OP_MOD_COOLDOWN)):
            cd = records[i-1][3]
            if (zero_padded(cd, 13) and cd[:8] == struct.pack(">II", a, ARAL_RED_MIST_COOLDOWN)
                    and cd[12] == 1 and 0 < struct.unpack_from(">f", cd, 8)[0] < math.inf):
                self.tails.add(i)

    def weapon_hit(self, ci, t, source, target, body):
        key = ci, t, source, target
        if (self.weapon.get(source) == (ci, t) and key not in self.victims
                and target != source and zero_padded(body, ARAL_IMPACT.size)
                and body[:8] == struct.pack(">II", target, source)
                and body[12:16] == struct.pack(">HBB", CRYSTAL_IMPACT_WORD, 0, 0)
                and -math.inf < struct.unpack_from(">f", body, 8)[0] < 0):
            self.victims.add(key)
            return True
        return False


    def action_distance(self, actor, start, end):
        # Both use the same local speed bucket. The larger integral
        # is a conservative lower bound when the curves cross.
        return max(self.pulse_distance(self.rallies.get(actor, ()), start, end, 2.5),
                   self.pulse_distance(self.platform.get(actor, ()), start, end,
                                       ARAL_PLATFORM_SPEED, ARAL_PLATFORM_SECONDS))

    def respawn_pulse(self, rows, i, actor, speed_handle, regen_handle):
        """Prove the first platform pulse even if the hero leaves before the next.

        Retail 8454884c #11591..93: respawn, seven-stack recharge and
        self regen. #11675..77: platform marker, full speed and regen.
        The host starts its half-second platform clock at respawn.
        """
        ci, t = rows[i][:2]
        if not i or rows[i-1][:3] != (ci, t, OP_APPLY_BUFF_COMPACT):
            return False
        marker = aral_grant(rows[i-1][3])
        if (not marker or marker[:3] != (actor, actor, 0x3e00)
                or marker[4] != ARAL_ON_PLATFORM):
            return False
        handles = {marker[3], speed_handle, regen_handle}
        birth = simulation_tick(t) - REPLAY_TICK_HZ // 2
        for j in range(i-2, -1, -1):
            chunk, at, op, b = rows[j]
            tick = simulation_tick(at)
            if chunk != ci or tick is None or tick < birth:
                break
            if aral_actor(b) != actor:
                continue
            if op in DEATH_PREFIXES or op == OP_DESTROY_ENTITY:
                return False
            if op != OP_ACTOR_RESPAWN:
                continue
            pads = ARAL_PADS.get(self.sides.get(actor), ())
            if (tick != birth or not zero_padded(b, 16)
                    or not any(b[4:8] + b[12:16] == pad[:4] + pad[8:] for pad in pads)):
                return False
            for offset, duration_bits, definition, flags in (
                (1, 0x4000, ARAL_RECHARGE, ARAL_RECHARGE_FLAGS),
                (2, 0x3e00, ARAL_PAD_REGEN, ARAL_PAD_REGEN_FLAGS),
            ):
                grant = rows[j+offset]
                if (grant[:3] != (ci, at, OP_APPLY_BUFF_EXTENDED)
                        or not zero_padded(grant[3], 34) or grant[3][ARAL_GRANT.size:34] != flags):
                    return False
                a, s, d, h, df = ARAL_GRANT.unpack_from(grant[3])
                if (a, s, d, df) != (actor, actor, duration_bits, definition):
                    return False
                handles.add(h)
            return len(handles) == 5 and 0 not in handles
        return False

    def witnessed_pad_distance(self, actor, start, end):
        # The first 15 s already have a separate spawn gate. The last
        # pulse needs a preceding pulse or the full respawn sequence.
        pairs = self.pad_pairs.get(actor, ())
        j = next((j for j in reversed(range(len(pairs))) if pairs[j][0] <= start), None)
        if j is None:
            return 0.
        pulse, handle = pairs[j]
        repeated = j and pairs[j-1][0] == pulse - .5 and pairs[j-1][1] != handle
        if not repeated and (actor, pulse, handle) not in self.respawn_pulses:
            return 0.
        if (not pulse + 15 < start < end <= pulse + ARAL_PLATFORM_SECONDS
                or any(pulse <= t <= end for t in self.action_ends.get((actor, handle), ()))):
            return 0.
        return self.pulse_distance([(pulse, ARAL_PLATFORM_SECONDS)], start, end, ARAL_PLATFORM_SPEED)

    def witnessed_rally_distance(self, actor, start, end):
        # ARM64 0xc9ef0c..30 applies the normal cap before action speed.
        # Ability__Inara__C DECAYING_MSPD_STRENGTH = 2.5. To separate
        # this component from normal walking require uninterrupted paired
        # grants bracketing the entire segment, including the last step.
        if not self.enabled or actor not in self.rally_pairs:
            return 0.
        pairs = self.rally_pairs[actor]
        left = next((j for j in reversed(range(len(pairs))) if pairs[j][0] <= start), None)
        right = next((j for j, p in enumerate(pairs) if p[0] >= end), None)
        if left is None or right is None or left >= right:
            return 0.
        span = pairs[left:right+1]
        pulses = [(t, d) for t, d, _, _ in span]
        if pulses != [(t, d) for t, d in self.rallies[actor] if span[0][0] <= t <= span[-1][0]]:
            return 0.
        for a, b in zip(span, span[1:]):
            tick = simulation_tick(a[0])
            if (tick is None or simulation_tick(b[0]) != tick + 4
                    or a[1:3] != b[1:3] or b[3] <= a[3]+1
                    or any(a[0] <= t < b[0] for t in self.action_ends.get((actor, a[3]), ()))):
                return 0.
        return self.pulse_distance(pulses, start, end, 2.5)

    def extends_pursuit(self, moves, anchor, fix, pursuit):
        # 8454884c #7388..89, #7421, #7472. A 042E on the outstanding
        # 03F9 path corrects position without stopping the walk. The next
        # 03F9 extends that path before the hero can reach its old end.
        start, x, z, origin, _ = anchor
        at, cx, cz, _, _ = fix
        if not self.enabled or origin != "042E" or start >= at:
            return False
        orders = [(t, op, (dx, dz)) for t, op, dx, dz in moves if start <= t <= pursuit]
        if len(orders) != 2 or orders[0][:2] != (start, OP_SRV_MOVE) or orders[1][:2] != (pursuit, OP_SRV_MOVE):
            return False
        dest, extension = orders[0][2], orders[1][2]
        travelled = math.dist((x, z), (cx, cz))
        remaining = math.dist((cx, cz), dest)
        # Require the fix to divide the original segment at wire precision.
        # Even at the normal cap the old destination is still ahead.
        return (0 < travelled <= 7.5 * (at - start)
                and remaining > 7.5 * (pursuit - at)
                and binary32(travelled + remaining) == binary32(math.dist((x, z), dest))
                and (dest[0] - cx) * (extension[0] - dest[0]) + (dest[1] - cz) * (extension[1] - dest[1]) > 0)

    def turning_pursuit(self, path, actor, slot, moves, anchor, fix, last):
        """Confirm an uninterrupted pursuit through a turn in the owner's delivery."""
        # 8454884c #7388..89, #7421, #7472: a 042E corrects a running
        # 03F9. For a turn, require both fixes inside the two aim rays,
        # then a matching face, correction and basic at the end of the walk.
        start, x, z, origin, _ = anchor
        at, cx, cz, _, _ = fix
        end, ex, ez, _, _ = last
        if not self.enabled or origin != "042E" or not start < at < end:
            return False
        orders = [(t, op, (u, v)) for t, op, u, v in moves if start <= t <= end]
        if (len(orders) != 2 or orders[0][:2] != (start, OP_SRV_MOVE)
                or orders[1][1] != OP_SRV_MOVE or not at < orders[1][0] < end):
            return False
        a, b, c = (x, z), (cx, cz), (ex, ez)
        old, new = orders[0][2], orders[1][2]
        if (not all(math.isfinite(v) for p in (a, b, c, old, new) for v in p)
                or not 0 < math.dist(a, b) <= 7.5 * (at-start)
                or math.dist(b, old) <= 7.5 * (orders[1][0]-at)
                or not math.dist(a, new) > math.dist(b, new) > math.dist(c, new) > 0
                or not math.dist(a, old) < math.dist(a, new)):
            return False

        def side(u, v, p):
            return (v[0]-u[0])*(p[1]-u[1]) - (v[1]-u[1])*(p[0]-u[0])

        orientation = side(a, old, new)
        if any(side(u, v, p) * orientation <= 0 for p in (b, c)
               for u, v in ((a, old), (old, new), (new, a))):
            return False
        data = self.owner_stream(path, actor)
        if not data:
            return False
        owner = False
        walk = []
        for t, op, body in vgr_records(data):
            if t > end:
                break
            if op == OP_MATCH_SETTINGS and len(body) >= MATCH_VIEWER.size:
                owner = MATCH_VIEWER.unpack_from(body) == (actor, ARAL_MODE, self.sides[actor])
            if t < start:
                continue
            if op in (OP_SRV_MOVE, OP_MOVE_TO) and body[:1] == bytes([slot]):
                if op != OP_SRV_MOVE or len(body) != 14 or body[13] != 1:
                    return False
                walk.append((t, op, struct.unpack_from(">f4xf", body, 1)))
            elif aral_actor(body) == actor:
                if op == OP_MOVE_CORR and zero_padded(body, 12):
                    walk.append((t, op, struct.unpack_from(">ff", body, 4)))
                elif op in (OP_MOVE_AND_FACE, OP_PLAY_TGT_ABILITY):
                    walk.append((t, op, body))
                elif op in (OP_STOP_ACTOR, OP_AUTO_MOVE, OP_TELEPORT_TO, OP_ACTOR_DEATH,
                            OP_ACTOR_RESPAWN, OP_PLAY_PT_ABILITY, OP_MOVE_CORR):
                    return False
        if not owner or len(walk) != 7:
            return False
        face, attack = walk[4][2], walk[6][2]
        return (walk == [orders[0], (start, OP_MOVE_CORR, a), (at, OP_MOVE_CORR, b), orders[1],
                         (end, OP_MOVE_AND_FACE, face), (end, OP_MOVE_CORR, c),
                         (end, OP_PLAY_TGT_ABILITY, attack)]
                and zero_padded(face, 20) and zero_padded(attack, 9)
                and face[:8] == attack[:8] and aral_actor(face[4:]) in self.templates
                and attack[8] in (8, 9, 10) and struct.unpack_from(">f4xf", face, 8) == c)

    def rally_pursuit(self, actor, moves, at, pursuit):
        # b98d3255 #17472..18701. The ongoing Spirit Walk path crosses
        # the correction. The pursuit records its first step after moving.
        if not self.enabled or tick_start(pursuit) != at:
            return False
        previous = next((row for row in reversed(moves) if row[0] < at), None)
        if not previous or previous[1] != OP_MOVE_TO or at - previous[0] > .25:
            return False
        pulses = self.rallies.get(actor, ())
        tick = simulation_tick(at)
        return tick is not None and any(
            simulation_tick(a) == tick-2 and simulation_tick(b) == tick+2 and first == second
            for (a, first), (b, second) in zip(pulses, pulses[1:]))

    def waypoint_turn(self, moves, first, last, boots):
        # 8454884c #7388..89, #7421, #7472. A 03F9 can carry the
        # post-step position. Prove every step through a waypoint turn
        # before counting the first one, including the final 042E.
        start, x, z, _, speed = first
        end, ex, ez, _, final = last
        if not self.enabled or not 0 < speed == final < math.inf or end <= start:
            return False
        orders = [(t, op, p) for t, op, *p in moves if start < t <= end]
        if (len(orders) != 2 or any(op != OP_SRV_MOVE for _, op, _ in orders)
                or tick_start(orders[0][0]) != start or orders[1][0] != end):
            return False
        ticks = simulation_tick(start), simulation_tick(end)
        if None in ticks:
            return False
        via, goal = orders[0][2], orders[1][2]
        step = (speed + boots) / REPLAY_TICK_HZ
        if not 0 < step < math.inf or not all(map(math.isfinite, (x, z, *via, *goal))):
            return False
        remaining = math.dist(via, goal)
        if remaining <= step or math.ceil(math.dist((x, z), via) / step) != ticks[1] - ticks[0] - 1:
            return False
        predicted = tuple(binary32(p + (q-p)*step/remaining) for p, q in zip(via, goal))
        return predicted == (ex, ez)

    def owner_stream(self, path, actor):
        if (actor not in range(1500, 1506) or self.viewer not in range(1500, 1506)
                or self.sides.get(actor) not in ARAL_PADS or actor == self.viewer):
            return None
        root = path if path.is_dir() else path.parent
        live = root / "live.vgr"
        seats = root / "outcome-seats"
        if path not in (root, live) or not (seats / "index.json").is_file():
            return None
        try:
            index = json.loads((seats / "index.json").read_text(encoding="utf-8"))
            hashes = index["seat_sha256"]
            if (index["viewer"] != self.viewer or not isinstance(hashes, list) or len(hashes) != 6
                    or hashlib.sha256(live.read_bytes()).hexdigest() != hashes[self.viewer-1500]):
                return None
            data = (seats / f"{actor}.vgr").read_bytes()
            if hashlib.sha256(data).hexdigest() != hashes[actor-1500]:
                return None
        except (OSError, ValueError, KeyError, TypeError):
            return None
        return data

    def hidden_uppercut(self, path, rows, i, actor, start, prior, walk):
        # Ability__Tony__C: rank one KNOCKAWAY_DISTANCE 8 and
        # KNOCKAWAY_STUN_DURATION .3. The victim sees the 0403 and
        # its origin even when the viewer gets only the warning and hit.
        ci, end, code, fix = rows[i]
        lost = self.lost_sight.get(actor)
        if (code != OP_MOVE_CORR or aral_actor(fix) != actor or not lost
                or not start < lost < end or not self.sight_anchor(rows, i)):
            return False
        for j in range(i-1, -1, -1):
            chunk, t, op, b = rows[j]
            # lost_sight survives only an adjacent masked checkpoint.
            if chunk not in (ci, ci-1) or t < lost:
                return False
            if op != OP_HEALTH_IMPACT or aral_actor(b) != actor or not zero_padded(b, ARAL_IMPACT.size):
                continue
            _, source, amount, *tags = ARAL_IMPACT.unpack_from(b)
            if (t != lost or self.templates.get(source) != ARAL_TONY or not -math.inf < amount < 0
                    or tags != [BASIC_ATTACK_IMPACT_WORD, 0, 0]):
                continue
            warning = next((grant for c, ts, code, g in rows[max(0, j-16):j]
                            if (c, ts, code) == (chunk, t, OP_APPLY_BUFF_COMPACT)
                            and (grant := aral_grant(g)) and grant[1] == source and grant[4] == TONY_WARNING), None)
            if (not warning or not warning[3] or warning[2] != 0x3a66
                    or self.children.get(warning[0]) != (source, TONY_INDICATOR, t)):
                return False
            data = self.owner_stream(path, actor)
            if not data:
                return False
            owner, batch = False, []
            for when, code, body in vgr_records(data):
                if when > t:
                    break
                if code == OP_MATCH_SETTINGS and len(body) >= MATCH_VIEWER.size:
                    owner = MATCH_VIEWER.unpack_from(body) == (actor, ARAL_MODE, self.sides[actor])
                if when == t and aral_actor(body) == actor:
                    batch.append((code, body))
            if not owner or (op, b) not in batch:
                return False
            for k, (code, slide) in enumerate(batch):
                if code != OP_AUTO_MOVE or not zero_padded(slide, 21) or slide[20] != 1:
                    continue
                if (k < 3 or batch[k-1][0] != OP_CANCEL_ABILITY
                        or k+1 >= len(batch) or batch[k+1][0] != OP_MOVE_CORR):
                    return False
                anchor = batch[k+1]
                while k and batch[k-1][0] == OP_CANCEL_ABILITY:
                    k -= 1
                if (k < 2 or batch[k-1] != anchor or not zero_padded(anchor[1], 12)
                        or batch[k-2][0] != OP_APPLY_BUFF_COMPACT):
                    return False
                stun = aral_grant(batch[k-2][1])
                rate, x, _, z = struct.unpack_from(">4f", slide, 4)
                origin = struct.unpack_from(">ff", anchor[1], 4)
                dest = struct.unpack_from(">ff", fix, 4)
                ticks = tuple(map(simulation_tick, (start, t, end)))
                return (stun and stun[:3] == (actor, source, 0x34cc) and stun[3]
                        and stun[4] == STUN and rate == 32.
                        and abs(math.dist(origin, (x, z)) - 8.) < .001 and None not in ticks
                        and ticks[2] >= ticks[1]+5
                        and math.dist(prior, origin) <= walk(start, t) + .001
                        and math.dist((x, z), dest) <= walk(binary32((ticks[1]+5)/REPLAY_TICK_HZ), end) + .001)
        return False

    def seat_sprint(self, path, actor, start, end):
        """Both recipients can be in fog. Require the original owner's
        activation and both speed grants in the same recording bundle."""
        if WAR_TREADS not in self.equipment[actor].values():
            return 0.
        data = self.owner_stream(path, actor)
        if not data:
            return 0.
        owner = False
        recent = []
        for t, op, body in vgr_records(data):
            if t >= end:
                break
            if op == OP_MATCH_SETTINGS and len(body) >= MATCH_VIEWER.size:
                owner = MATCH_VIEWER.unpack_from(body) == (actor, ARAL_MODE, self.sides.get(actor))
            if t <= start or not owner:
                continue
            if recent and recent[0][0] != t:
                recent.clear()
            recent.append((t, op, body))
            if (op != OP_APPLY_BUFF_COMPACT or len(recent) < 4
                    or t + WAR_TREADS_SECONDS > end or simulation_tick(t) is None):
                continue
            action, *grants = recent[-4:]
            if (action[1] != OP_ITEM_ACTIVATED or len(action[2]) != 22
                    or action[2][:4] != struct.pack(">I", actor)
                    or self.equipment[actor].get(aral_actor(action[2][4:])) != WAR_TREADS
                    or action[2][8:] != struct.pack(">I8xH", 0xffffffff, 0x0200)
                    or any(g[1] != OP_APPLY_BUFF_COMPACT for g in grants)):
                continue
            reveal, ally, caster = (aral_grant(g[2]) for g in grants)
            if (reveal and ally and caster and reveal[:3] == (actor, actor, 0x4066) and reveal[4] == 61
                    and ally[0] != actor and self.sides.get(ally[0]) == self.sides[actor]
                    and ally[1:3] == caster[1:3] == (actor, 0x4200) and caster[0] == actor
                    and ally[4] == caster[4] == WAR_TREADS_SPEED
                    and len({reveal[3], ally[3], caster[3]} - {0}) == 3):
                return ActionBoosts.SPRINT[WAR_TREADS_SPEED] * WAR_TREADS_SECONDS
        return 0.

    def sprint_sight_update(self, actor, slot, rows):
        """Check the seven sight masks and walk in ff8a37e1 #6165..72
        and 8033dd36 #4502..09. The sprinting hero must be uninvolved.
        """
        ally = aral_actor(rows[0][1])
        team = self.sides[actor]
        if team not in (1, 2) or ally == actor or self.sides.get(ally) != team:
            return False
        channels = (i for i in range(8) if i != team)
        for (op, body), channel in zip(rows[:-1], channels, strict=True):
            if (op != OP_MOD_VIS or not zero_padded(body, 8)
                    or body[:8] != struct.pack(">I4B", ally, channel, 1, int(channel == self.viewer_team), 0)):
                return False
        op, order = rows[-1]
        return (op == OP_MOVE_TO and zero_padded(order, 9) and slot is not None and order[0] != slot
                and all(map(math.isfinite, struct.unpack_from(">ff", order, 1))))

    def witnessed_lane_orders(self, path, actor, start, handle, orders, grant):
        """Prove the intervening second move belongs to a live lane unit.

        Kindred 280 (Item_JourneyBootsSprint, +50672) is a self grant.
        As in retail ff8a37e1 #73938..39, bind 044C to the equipped
        handle and the grant to the caster. For distinct destinations
        require the exact intervening orders on all three connections.
        """
        team = [a for a, side in self.sides.items() if side == self.sides[actor]]
        if len(team) != 3:
            return False
        activation = struct.pack(">III8xH", actor, handle, 0xffffffff, 0x200)
        lane_slot = orders[1][0]
        for ally in team:
            stream = self.owner_stream(path, ally)
            if not stream:
                return False
            lane = None
            batch = []
            for t, op, b in vgr_records(stream):
                if t > start:
                    break
                if op == OP_ENTITY_SPAWN and len(b) > ENTITY_SLOT_OFFSET and b[ENTITY_SLOT_OFFSET] == lane_slot:
                    lane = (aral_actor(b[8:]) if aral_actor(b) in BLITZ_LANE_TEMPLATES
                            and aral_actor(b[ENTITY_OWNER_OFFSET:]) in (0, 0xffffffff) else None)
                elif op in (OP_DESTROY_ENTITY, OP_ACTOR_DEATH) and aral_actor(b) == lane:
                    lane = None
                if t == start:
                    batch.append((op, b))
            if not lane or batch.count((OP_ITEM_ACTIVATED, activation)) != 1:
                return False
            j = batch.index((OP_ITEM_ACTIVATED, activation))
            if (j+3 >= len(batch) or batch[j+1:j+3] != [(OP_MOVE_TO, order) for order in orders]
                    or batch[j+3][0] != OP_APPLY_BUFF_COMPACT or aral_grant(batch[j+3][1]) != grant):
                return False
        return True

    def sprint_history(self, path, actor):
        """Match self activations to their actual grants, including team casts.

        ff8a37e1 #17048..49 and #49398..99 show the self sprint pair.
        8454884c #94356..64 includes allied units before the caster.
        """
        if actor in self.owner_sprints:
            return self.owner_sprints[actor]
        history = []
        self.owner_sprints[actor] = history
        data = self.owner_stream(path, actor)
        if not data:
            return history
        owner = False
        action = None
        grants = {}
        slot = None
        ended = defaultdict(list)
        pending_self = None
        interleaved = []
        sight = []
        orders = []
        for t, op, b in vgr_records(data):
            if op == OP_MATCH_SETTINGS and len(b) >= MATCH_VIEWER.size:
                owner = MATCH_VIEWER.unpack_from(b) == (actor, ARAL_MODE, self.sides[actor])
            if not owner:
                continue
            if op == OP_HERO_SPAWN and len(b) > HERO_SLOT_OFFSET and aral_actor(b[8:]) == actor:
                slot = b[HERO_SLOT_OFFSET]
            if op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION) and len(b) >= 8:
                ended[struct.unpack_from(">II", b)].append(t)
            # ff8a37e1 #17048..49: 044C and the self grant share a tick.
            # A lane declaration or another actor's reveal may separate
            # them on the host. Keep this evidence apart from the contiguous
            # sequence. It needs independent confirmation from both allies.
            if pending_self and pending_self[0] == t:
                grant = aral_grant(b) if op == OP_APPLY_BUFF_COMPACT else None
                if orders or (not interleaved and not sight and op == OP_MOVE_TO):
                    # A distinct second waypoint requires independent
                    # lane and delivery evidence in addition to the pair.
                    if (op == OP_MOVE_TO and zero_padded(b, 9)
                            and all(map(math.isfinite, struct.unpack_from(">ff", b, 1)))
                            and (not orders and b[0] == slot or len(orders) == 1
                                 and b[0] != slot)):
                        orders.append(b)
                    else:
                        if (len(orders) == 2 and grant and grant[:2] == (actor, actor)
                                and grant[3] and grant[4] == JOURNEY_SPEED
                                and (orders[0][1:9] == orders[1][1:9]
                                     or self.witnessed_lane_orders(path, actor, *pending_self, orders, grant))):
                            self.split_sprints[actor].append((*pending_self, grant))
                        pending_self = None
                elif sight or (not interleaved and op == OP_MOD_VIS):
                    # 1102a102 +787: all three allied streams put a sight
                    # update between the same 044C and 281 (retail pair
                    # ff8a37e1 #73938..39). No sprint row reaches the enemy.
                    if len(sight) < 8:
                        sight.append((op, b))
                    else:
                        if (grant and grant[:2] == (actor, actor) and grant[3]
                                and grant[4] == CHARGERS_SPEED and self.sprint_sight_update(actor, slot, sight)):
                            self.split_sprints[actor].append((*pending_self, grant))
                        pending_self = None
                elif grant and grant[:2] == (actor, actor) and grant[3]:
                    if interleaved and grant[4] in (JOURNEY_SPEED, CHARGERS_SPEED):
                        self.split_sprints[actor].append((*pending_self, grant))
                    pending_self = None
                elif (op == OP_ENTITY_SPAWN and len(b) >= 117 and aral_actor(b) in BLITZ_LANE_TEMPLATES
                      and not interleaved):
                    interleaved.append(aral_actor(b[8:]))
                elif (grant and grant[0] == grant[1] != actor and grant[3]
                      and ((not interleaved and grant[2] == 0x4066 and grant[4] == 61)
                           or (interleaved == [grant[0]] and grant[2] == 0xbc00 and grant[4] == 124))):
                    interleaved.append(grant[0])
                elif not (interleaved and (
                        op in (OP_MOVE_CORR, OP_MOD_ATTR) and aral_actor(b) == interleaved[0]
                        or op == OP_MOD_VIS and aral_actor(b) != actor and zero_padded(b, 8)
                        or op == OP_MOVE_TO and zero_padded(b, 9) and b[0] == slot)):
                    pending_self = None
            if (op == OP_ITEM_ACTIVATED and aral_actor(b) == actor
                    and b[8:] == struct.pack(">I8xH", 0xffffffff, 0x0200)
                    and simulation_tick(t) is not None):
                action = t, aral_actor(b[4:])
                pending_self = action
                interleaved = []
                sight = []
                orders = []
                grants = {}
            elif action and action[0] == t and op == OP_APPLY_BUFF_COMPACT:
                g = aral_grant(b)
                if not g or g[1] != actor or not g[3] or g[3] in grants:
                    action = None
                    continue
                grants[g[3]] = g
                if g[0] == actor and g[4] in SPRINT_GRANTS:
                    history.append((*action, list(grants.values())))
                    if g[4] != WAR_TREADS_SPEED:
                        action = None
                elif (history and history[-1][:2] == action and g[4] == WAR_TREADS_SPEED
                      and g[2] == 0x4200):
                    # The caster can precede the other two heroes in a team
                    # activation. Keep the handles in the owner's wire order.
                    history[-1][2].append(g)
            elif not (action and action[0] == t and op == OP_MOVE_TO
                      and zero_padded(b, 9) and b[0] == slot
                      and (not grants or len(grants) == 1 and next(iter(grants.values()))[4] == 61)):
                action = None
        history[:] = [
            (t, handle, group) for t, handle, group in history
            if not any(t <= when < t + struct.unpack(">e", struct.pack(">H", bits))[0]
                       for target, _, bits, instance, definition in group
                       if definition in SPRINT_GRANTS
                       for when in ended[target, instance])
        ]
        self.split_sprints[actor] = [
            (t, handle, grant) for t, handle, grant in self.split_sprints[actor]
            if not any(t <= when < t + ActionBoosts.SPRINT[grant[4]]
                       for when in ended[actor, grant[3]])
        ]
        return history

    def owner_war_treads(self, rows, i):
        # ff8a37e1 #78343, item 497 and Kindred 282. Owner's 044C,
        # 61 and sprint can be separated by grants to nearby units.
        ci, t, op, body = rows[i]
        grant = aral_grant(body)
        if (op != OP_APPLY_BUFF_COMPACT or not grant or not grant[3]
                or grant[0] != grant[1] or grant[2] != 0x4200 or grant[4] != WAR_TREADS_SPEED
                or simulation_tick(t) is None):
            return False
        actor = grant[0]
        targets, handles = {actor}, {grant[3]}
        while i >= 2:
            i -= 1
            # Movement orders are a separate phase between activation
            # and grants. They cannot change the equipped item or owner.
            if rows[i][:3] == (ci, t, OP_MOVE_TO) and zero_padded(rows[i][3], 9):
                continue
            if rows[i][:3] != (ci, t, op):
                return False
            g = aral_grant(rows[i][3])
            if not g or g[1] != actor or not g[3] or g[3] in handles:
                return False
            if g[:3] == (actor, actor, 0x4066) and g[4] == 61:
                activation = rows[i-1][3]
                return (rows[i-1][:3] == (ci, t, OP_ITEM_ACTIVATED)
                        and aral_actor(activation) == actor
                        and zero_padded(activation, 21)
                        and activation[8:21] == struct.pack(">I8xB", 0xffffffff, 2)
                        and self.equipment[actor].get(aral_actor(activation[4:])) == WAR_TREADS)
            if not g[0] or g[0] in targets or g[2] != grant[2] or g[4] != grant[4]:
                return False
            handles.add(g[3])
            targets.add(g[0])
        return False

    def expired_team_sprint(self, path, recipient, at):
        # 8454884c #94356..64. The first hero back in sight need not
        # own the boots. Require the entire group on every allied seat.
        team = {a for a, side in self.sides.items() if side == self.sides[recipient]}
        if len(team) != 3 or not team <= self.lost_sight.keys():
            return
        hidden = max(self.lost_sight[a] for a in team)
        for actor in team:
            if WAR_TREADS not in self.equipment[actor].values():
                continue
            for start, handle, group in self.sprint_history(path, actor):
                recipients = {g[0] for g in group[1:] if g[0] in self.sides}
                # 8454884c #94356..64 includes non-heroes. The caster
                # can precede a second hero and a trailing lane unit.
                # A third witness does not by itself receive the sprint.
                full = recipients == team and group[-1][0] == actor
                pair = (actor != recipient and recipients == {actor, recipient}
                        and len(group) > 4 and group[-1][0] not in self.sides
                        and [g[0] for g in group[1:] if g[0] in self.sides] == [actor, recipient])
                if (hidden <= start and start + WAR_TREADS_SECONDS <= at
                        and self.equipment[actor].get(handle) == WAR_TREADS and len(group) > 4
                        and group[0][:3] == (actor, actor, 0x4066) and group[0][4] == 61
                        and (full or pair)
                        and all(g[1:3] == (actor, 0x4200) and g[4] == WAR_TREADS_SPEED for g in group[1:])
                        and len({g[0] for g in group[1:]}) == len(group)-1
                        and self.team_witnessed_sprint(path, actor, start, handle, group)):
                    for ally in recipients:
                        self.sprint_intervals[ally].add((start, start + WAR_TREADS_SECONDS, WAR_TREADS_SPEED))

    def recover_sprint(self, path, rows, i):
        ci, at, code, b = rows[i]
        actor = aral_actor(b)
        if (code != OP_MOVE_CORR or simulation_tick(at) is None
                or actor not in self.hidden or actor not in self.lost_sight or self.checkpoint
                or not zero_padded(b, 12) or self.sides.get(actor) == self.viewer_team):
            return
        if actor in self.sides and self.sight_anchor(rows, i):
            self.expired_team_sprint(path, actor, at)
            self.witnessed_ally_sprint(path, rows, i, actor)
        if not {WAR_TREADS, JOURNEY_BOOTS, HALCYON_CHARGERS}.intersection(self.equipment[actor].values()):
            return
        history = self.sprint_history(path, actor)
        for start, handle, grant in self.split_sprints[actor]:
            # ItemJourneyBootsSprint (280) and Halcyon Chargers (281).
            # ff8a37e1 #62051, #73938..39 and b98d3255 #29166..67.
            item = self.equipment[actor].get(handle)
            seconds = ActionBoosts.SPRINT[grant[4]]
            if ((item, grant[4]) in ((JOURNEY_BOOTS, JOURNEY_SPEED), (HALCYON_CHARGERS, CHARGERS_SPEED))
                    and grant[2] == int.from_bytes(struct.pack(">e", seconds), "big")
                    and self.lost_sight[actor] <= start and start + seconds <= at
                    and self.sight_anchor(rows, i)
                    and self.team_witnessed_sprint(path, actor, start, handle, [grant])):
                self.sprint_intervals[actor].add((start, start + seconds, grant[4]))
        for start, handle, group in history:
            if not self.lost_sight[actor] <= start < at:
                continue
            item = self.equipment[actor].get(handle)
            # ff8a37e1 #62051, #73938..39 and b98d3255 #3559, #29166..67:
            # item 490 activates a three-second self grant. Only count the
            # hidden part if the identical handle resumes at sight gain.
            if (item == HALCYON_CHARGERS and len(group) == 1
                    and group[0] == (actor, actor, 0x4200, group[0][3], CHARGERS_SPEED)
                    and i + 2 < len(rows) and rows[i+1][:3] == (ci, at, OP_APPLY_BUFF_COMPACT)
                    and rows[i+2][:3] == (ci, at, OP_MOD_VIS) and self.sight_anchor(rows, i)):
                remaining = CHARGERS_SECONDS * REPLAY_TICK_HZ - (simulation_tick(at) - simulation_tick(start))
                if remaining > 0:
                    bits = int.from_bytes(struct.pack(">e", remaining / REPLAY_TICK_HZ), "big")
                    if aral_grant(rows[i+1][3]) == (actor, actor, bits, group[0][3], CHARGERS_SPEED):
                        self.sprint_intervals[actor].add((start, at, CHARGERS_SPEED))
            if (item == JOURNEY_BOOTS and len(group) == 1 and group[0][2] == 0x4000
                    and group[0][4] == JOURNEY_SPEED and start + 2 <= at
                    and self.sight_anchor(rows, i)):
                self.sprint_intervals[actor].add((start, start + 2., JOURNEY_SPEED))
            # ff8a37e1 #78343: War Treads also gives its owner 282.
            # When only the owner was affected and it ran out in fog,
            # require the same activation and both grants on all three seats.
            if (item == WAR_TREADS and len(group) == 2 and start + WAR_TREADS_SECONDS <= at
                    and group[0][:3] == (actor, actor, 0x4066) and group[0][4] == 61
                    and group[1][:3] == (actor, actor, 0x4200) and group[1][4] == WAR_TREADS_SPEED
                    and self.sight_anchor(rows, i)
                    and self.team_witnessed_sprint(path, actor, start, handle, group)):
                self.sprint_intervals[actor].add((start, start + WAR_TREADS_SECONDS, WAR_TREADS_SPEED))
            if (item != WAR_TREADS or len(group) < 3 or start + WAR_TREADS_SECONDS <= at
                    or group[0][:3] != (actor, actor, 0x4066) or group[0][4] != 61
                    or len({g[0] for g in group[1:]}) != len(group)-1
                    or not any(self.sides.get(g[0]) == self.sides[actor] for g in group[1:-1])
                    or any(g[2] != 0x4200 or g[4] != WAR_TREADS_SPEED for g in group[1:])):
                continue
            if group[-1][0] != actor:
                self.recover_staggered_sprint(path, rows, i, actor, start, handle, group)
                self.recover_team_sprint(path, rows, i, actor, start, group[1:])
                continue
            # A partial sprint must reappear with the original handles and
            # the exact remaining duration before the visibility change.
            restored = {}
            visible = False
            for chunk, t, op, row in rows[i+1:i+len(group)+1]:
                if (chunk, t) != (ci, at):
                    break
                if op == OP_MOD_VIS and zero_padded(row, 8) and aral_actor(row) == actor:
                    team, state, mask, aux = row[4:8]
                    if team == self.viewer_team and state and (mask | aux) & state == state:
                        visible = True
                        break
                g = aral_grant(row) if op == OP_APPLY_BUFF_COMPACT else None
                if not g or g[3] in restored:
                    restored.clear()
                    break
                restored[g[3]] = g
            else:
                continue
            remaining = struct.pack(">e", start + WAR_TREADS_SECONDS - at)
            if not visible or len(restored) != len(group)-1 or any(
                    restored.get(g[3]) != (*g[:2], int.from_bytes(remaining, "big"), *g[3:])
                    for g in group[1:]):
                continue
            for recipient, *_ in group[1:]:
                if self.sides.get(recipient) == self.sides[actor]:
                    self.sprint_intervals[recipient].add((start, at, WAR_TREADS_SPEED))

    def witnessed_ally_sprint(self, path, rows, i, recipient):
        """8454884c #94356..64: 044C, self 61, then three-second 282
        grants to lane units, an ally and the wearer. A visible wearer
        can sprint while the recipient is hidden, then leave sight before
        the recipient returns. Require all three friendly streams and
        the same recipient handle when the viewer sees both heroes.
        """
        ci, at = rows[i][:2]
        team = self.sides[recipient]
        lost = self.lost_sight[recipient]
        for j in range(i+1, len(rows)):
            chunk, when, op, body = rows[j]
            if chunk != ci or when >= at + WAR_TREADS_SECONDS:
                return
            if op != OP_APPLY_BUFF_COMPACT or aral_actor(body) != recipient:
                continue
            restored = aral_grant(body)
            if not restored or restored[4] != WAR_TREADS_SPEED:
                continue
            _, source, _, instance, _ = restored
            tick = simulation_tick(when)
            if (tick is None or source == recipient or self.sides.get(source) != team
                    or source not in self.hidden or not instance
                    or rows[j-1][:3] != (ci, when, OP_MOVE_CORR)
                    or aral_actor(rows[j-1][3]) != source
                    or not zero_padded(rows[j-1][3], 12)):
                return
            for start, handle, group in self.sprint_history(path, source):
                if (not lost <= start < at or not start < self.lost_sight.get(source, 0.) < at
                        or self.equipment[source].get(handle) != WAR_TREADS
                        or not group or group[0][:3] != (source, source, 0x4066) or group[0][4] != 61
                        or any(g[1:3] != (source, 0x4200) or g[4] != WAR_TREADS_SPEED for g in group[1:])
                        or len({g[0] for g in group[1:]}) != len(group)-1
                        or (recipient, source, 0x4200, instance, WAR_TREADS_SPEED) not in group):
                    continue
                remaining = WAR_TREADS_SECONDS - (tick - simulation_tick(start)) / REPLAY_TICK_HZ
                if remaining <= 0 or body[8:10] != struct.pack(">e", remaining):
                    continue
                # Re-entry restores the recipients before revealing the wearer.
                for chunk, t, code, b in rows[j+1:j+len(group)+1]:
                    if (chunk, t) != (ci, when):
                        return
                    if code == OP_MOD_VIS and zero_padded(b, 8) and aral_actor(b) == source:
                        side, state, mask, aux = b[4:8]
                        if side != self.viewer_team or not state or (mask | aux) & state != state:
                            return
                        break
                    g = aral_grant(b) if code == OP_APPLY_BUFF_COMPACT else None
                    if (not g or g[0] == recipient or g[2] != restored[2]
                            or (*g[:2], 0x4200, *g[3:]) not in group[1:]):
                        return
                else:
                    return
                k = i - 1
                while k >= 0 and rows[k][0] == ci and rows[k][1] >= start:
                    k -= 1
                activation = struct.pack(">III8xH", source, handle, 0xffffffff, 0x0200)
                delivered = []
                witnessed = False
                for n in range(k+1, i):
                    _, t, code, b = rows[n]
                    if t != start:
                        break
                    if code == OP_ITEM_ACTIVATED and aral_actor(b) == source:
                        delivered.append(b)
                    elif code == OP_APPLY_BUFF_COMPACT and aral_actor(b[4:]) == source:
                        delivered.append(aral_grant(b))
                        if len(delivered) == 3:
                            witnessed = self.owner_war_treads(rows, n)
                wearer = next((g for g in group[1:] if g[0] == source), None)
                if (witnessed and wearer and delivered[:3] == [activation, group[0], wearer]
                        and len(set(delivered)) == len(delivered)
                        and all(g in group[1:] and g[0] not in self.sides for g in delivered[3:])
                        and self.team_witnessed_sprint(path, source, start, handle, group)):
                    self.sprint_intervals[recipient].add((start, at, WAR_TREADS_SPEED))
                    return
            return

    def team_witnessed_sprint(self, path, actor, start, handle, group):
        team = self.sides[actor]
        allies = [a for a, side in self.sides.items() if side == team and a != actor]
        if len(allies) != 2:
            return False
        activation = struct.pack(">III8xH", actor, handle, 0xffffffff, 0x200)
        for ally in allies:
            data = self.owner_stream(path, ally)
            if not data:
                return False
            viewer = None
            sequence = []
            for t, op, b in vgr_records(data):
                if t > start:
                    break
                if op == OP_MATCH_SETTINGS and len(b) >= MATCH_VIEWER.size:
                    viewer = MATCH_VIEWER.unpack_from(b)
                if t == start:
                    if op == OP_ITEM_ACTIVATED and aral_actor(b) == actor:
                        sequence.append(b)
                    elif op == OP_APPLY_BUFF_COMPACT and aral_actor(b[4:]) == actor:
                        sequence.append(aral_grant(b))
            if viewer != (ally, ARAL_MODE, team) or sequence != [activation, *group]:
                return False
        return True

    def recover_staggered_sprint(self, path, rows, i, actor, start, handle, group):
        """8454884c #94356..64: War Treads includes lane units. When only
        two heroes receive it, they can regain sight on consecutive ticks.
        Require the complete activation on all three friendly connections
        and bind each visible remainder to its original recipient.
        """
        ci, at = rows[i][:2]
        grants = {g[0]: g for g in group[1:]}
        heroes = {target for target in grants if target in self.sides}
        if (len(heroes) != 2 or actor not in heroes or len(grants) <= 2
                or any(self.sides[h] != self.sides[actor] or h not in self.hidden
                       or self.lost_sight.get(h, math.inf) > start for h in heroes)):
            return
        ally, = heroes - {actor}
        if not self.team_witnessed_sprint(path, actor, start, handle, group):
            return
        # The host computes the half-float duration from ticks. Subtracting
        # two f32 replay times can round a two-tick remainder up by one ULP.
        def remainder(when):
            elapsed = simulation_tick(when) - simulation_tick(start)
            return struct.pack(">e", WAR_TREADS_SECONDS - elapsed / REPLAY_TICK_HZ)

        seen = set()
        for j in range(i + 1, min(len(rows), i + len(grants) + 2)):
            chunk, when, op, b = rows[j]
            if (chunk, when) != (ci, at):
                return
            if op == OP_MOD_VIS and zero_padded(b, 8) and aral_actor(b) == actor:
                team, state, mask, aux = b[4:8]
                if team != self.viewer_team or not state or (mask | aux) & state != state:
                    return
                break
            g = aral_grant(b) if op == OP_APPLY_BUFF_COMPACT else None
            if (not g or g[0] in seen or g[0] == ally
                    or grants.get(g[0]) != (*g[:2], 0x4200, *g[3:])
                    or b[8:10] != remainder(at)):
                return
            seen.add(g[0])
        else:
            return
        if actor not in seen or len(seen) < 2:
            return
        for k in range(j + 1, len(rows) - 2):
            chunk, when, op, b = rows[k]
            if chunk != ci or simulation_tick(when) != simulation_tick(at) + 1:
                if chunk == ci and when == at:
                    continue
                return
            if op != OP_MOVE_CORR or aral_actor(b) != ally:
                continue
            grant = rows[k + 1]
            if (when >= start + WAR_TREADS_SECONDS or not self.sight_anchor(rows, k)
                    or grant[:3] != (ci, when, OP_APPLY_BUFF_COMPACT)
                    or rows[k + 2][:3] != (ci, when, OP_MOD_VIS)):
                return
            bits = int.from_bytes(remainder(when), "big")
            if aral_grant(grant[3]) == (ally, actor, bits, grants[ally][3], WAR_TREADS_SPEED):
                self.sprint_intervals[actor].add((start, at, WAR_TREADS_SPEED))
                self.sprint_intervals[ally].add((start, when, WAR_TREADS_SPEED))
            return

    def recover_team_sprint(self, path, rows, i, actor, start, group):
        # 8454884c #94356..64 includes creeps. Some are dead by re-entry.
        # Require all three heroes, each ally's independent seat grant,
        # and the identical surviving handles on the viewer's connection.
        ci, at = rows[i][:2]
        grants = {g[3]: g for g in group}
        heroes = {g[0] for g in group if self.sides.get(g[0]) == self.sides[actor]}
        if len(heroes) != 3 or actor not in heroes:
            return
        remaining = int.from_bytes(struct.pack(">e", start + WAR_TREADS_SECONDS - at), "big")
        seen = set()
        for chunk, t, op, b in rows[i+1:i+len(group)+3]:
            if (chunk, t) != (ci, at):
                return
            if op == OP_MOD_VIS and zero_padded(b, 8) and aral_actor(b) == actor:
                team, state, mask, aux = b[4:8]
                if team != self.viewer_team or not state or (mask | aux) & state != state:
                    return
                break
            if op == OP_SRV_MOVE and zero_padded(b, 14) and heroes <= seen:
                continue
            g = aral_grant(b) if op == OP_APPLY_BUFF_COMPACT else None
            if (not g or g[0] in seen or g[2] != remaining
                    or grants.get(g[3]) != (*g[:2], 0x4200, *g[3:])):
                return
            seen.add(g[0])
        else:
            return
        if not heroes <= seen:
            return
        for target in heroes - {actor}:
            data = self.owner_stream(path, target)
            grant = next(g for g in group if g[0] == target)
            if not data or not any(t == start and op == OP_APPLY_BUFF_COMPACT and aral_grant(b) == grant
                                   for t, op, b in vgr_records(data)):
                return
        for target in heroes:
            self.sprint_intervals[target].add((start, at, WAR_TREADS_SPEED))

    def sprint_distance(self, actor, start, end):
        return max((max(0., min(end, b) - max(start, a)) * ActionBoosts.SPRINT[df]
                    for a, b, df in self.sprint_intervals.get(actor, ())), default=0.)

    def hidden_distance(self, rows, i, start):
        # Team sprint is an action speed. A hidden caster's own 282 and
        # movement are filtered. Only charge elapsed time on sight gain,
        # once even when multiple allies received the same application.
        if not self.enabled or not self.sight_anchor(rows, i):
            return 0.
        _, end, _, body = rows[i]
        actor = aral_actor(body)
        overlap = max((min(end, b) - max(start, a)
                       for a, b in self.hidden_sprints.get(actor, ())), default=0.)
        return max(ActionBoosts.SPRINT[WAR_TREADS_SPEED] * overlap,
                   self.pulse_distance(self.rallies.get(actor, ()), start, end, 2.5))

    def platform_distance_at_seek(self, actor, start, end):
        # ARM64 0xc9ef0c..30 clamps stat 18 before adding action speed.
        # ARAL b98d3255 #3050, #3453..3496 and #3669: the 254 pulse
        # decays outside that stat. Packmates is already in the flat layer.
        pulse = self.platform_seeks.get((actor, end))
        if pulse is None or pulse > start:
            return 0.
        return self.pulse_distance([(pulse, ARAL_PLATFORM_SECONDS)], start, end, ARAL_PLATFORM_SPEED)

    @staticmethod
    def pulse_distance(pulses, start, end, speed, full_duration=None):
        distance = 0.
        for t, duration in reversed(pulses):
            if t >= end:
                continue
            left, right = max(start, t), min(end, t + duration)
            if left < right:
                remaining = duration - ((left + right) / 2 - t)
                distance += speed * (right - left) * remaining / (full_duration or duration)
            if t <= start:
                break
            end = t
        return distance

    def cast_anchor(self, records, i):
        # 241 / 164 / 23 point plays in the three captures carry a planar
        # origin and an immediate self Reveal. This is a cast origin, not a
        # free-running walk sample (e.g. 8033dd36 #3683).
        if not self.enabled or not i or i+1 >= len(records):
            return False
        ci, t, _, b = records[i]
        play = records[i-1][3]
        grant = aral_grant(records[i+1][3])
        a = aral_actor(b)
        return (records[i-1][:3] == (ci, t, OP_PLAY_PT_ABILITY)
                and records[i+1][:3] == (ci, t, OP_APPLY_BUFF_COMPACT)
                and zero_padded(play, 17) and zero_padded(b, 12)
                and play[:4] == b[:4] and grant is not None
                and grant[:3] == (a, a, 0x4066) and grant[4] == 61
                and all(map(math.isfinite, struct.unpack_from(">3f", play, 4))))

    def devour_arrival(self, rows, i, positions):
        """The first carried stop must coincide with Grumpjaw's own anchor."""
        ci, t, _, stop = rows[i]
        tick = simulation_tick(t)
        if not i or tick is None or not zero_padded(stop, 17) or stop[16]:
            return False
        target, x, _, z = struct.unpack_from(">Ifff", stop)
        play = rows[i-1][3]
        if rows[i-1][:3] != (ci, t, OP_PLAY_TGT_ABILITY) or not zero_padded(play, 9):
            return False
        source = aral_actor(play)
        if (self.templates.get(source) != GRUMPJAW_TEMPLATE or source == target
                or self.sides.get(source) not in ARAL_PADS or self.sides.get(target) != 3 - self.sides[source]
                or play[4:9] != struct.pack(">IB", target, 2) or source not in positions):
            return False
        anchor, cx, cz, _ = positions[source]
        if not 0 < t - anchor <= 1. or (cx, cz) != (x, z):
            return False
        return self.devour_pair(rows, i-1, source, target, tick)

    def devour_pair(self, rows, play_index, source, target, tick):
        ci, t, _, play = rows[play_index]
        # Kindred 847/848 are the paired eating/eaten timers. Require
        # the targeted Devour and both halves on the preceding tick.
        paired = False
        ended = set()
        for j in range(play_index-1, -1, -1):
            chunk, at, op, body = rows[j]
            if (chunk, at, op) == (ci, t, OP_MOD_RES) and aral_actor(body) == source:
                continue
            if chunk != ci or simulation_tick(at) != tick - 1:
                return False
            if op in (OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_ACTOR_RESPAWN) and aral_actor(body) in (source, target):
                return False
            if op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION) and len(body) >= 8:
                ended.add(struct.unpack_from(">II", body))
            if op == OP_PLAY_TGT_ABILITY and zero_padded(body, 9) and body[:8] == play[:8]:
                return paired and body[8] == 3
            if op == OP_APPLY_BUFF_COMPACT and j and (g := aral_grant(body)) and g[4] == GRUMPJAW_EATEN:
                own = aral_grant(rows[j-1][3])
                if (rows[j-1][:3] != (ci, at, op) or not own or own[4] != GRUMPJAW_EATING
                        or own[:3] != (source, source, 0x4200) or g[:3] != (target, source, 0x4200)
                        or not 0 < own[3] != g[3] > 0 or paired
                        or (source, own[3]) in ended or (target, g[3]) in ended):
                    return False
                paired = True
        return False

    def devour_stun_anchor(self, rows, i, heroes):
        # Ability__Grumpjaw__C +5232. The first silence/stun can place
        # a stationary victim at the carrier's previous 0403 destination.
        ci, t, code, body = rows[i]
        tick = simulation_tick(t)
        if code != OP_MOVE_CORR or i < 3 or tick is None or not zero_padded(body, 12):
            return False
        target = aral_actor(body)
        source = aral_actor(rows[i-1][3][4:])
        if (source not in heroes or target not in heroes or self.templates.get(source) != GRUMPJAW_TEMPLATE
                or self.sides.get(source) not in ARAL_PADS
                or self.sides.get(target) != 3 - self.sides[source]):
            return False
        instances = set()
        for j, definition in ((i-2, SILENCE), (i-1, STUN)):
            g = aral_grant(rows[j][3])
            if (rows[j][:3] != (ci, t, OP_APPLY_BUFF_COMPACT) or not g
                    or g[:3] != (target, source, 0x2e66) or not g[3] or g[4] != definition):
                return False
            instances.add(g[3])
        if len(instances) != 2:
            return False
        play = None
        for j in range(i-3, -1, -1):
            chunk, when, op, b = rows[j]
            step = simulation_tick(when)
            if chunk != ci or step is None or not 0 <= tick - step <= REPLAY_TICK_HZ + 1:
                return False
            if op in (OP_MOVE_TO, OP_SRV_MOVE) and b and b[0] in (heroes[source]["slot"], heroes[target]["slot"]):
                return False
            if op in (OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_ACTOR_RESPAWN) and aral_actor(b) in (source, target):
                return False
            if when == t and op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION) and aral_actor(b) in (source, target):
                return False
            if aral_actor(b) != source:
                continue
            if op == OP_PLAY_TGT_ABILITY and when == t:
                if play is not None or not zero_padded(b, 9) or b[4:9] != struct.pack(">IB", target, 2):
                    return False
                play = j
            if op in (OP_MOVE_CORR, OP_STOP_ACTOR, OP_TELEPORT_TO, OP_MOVE_AND_FACE):
                return False
            if op == OP_AUTO_MOVE:
                return (play is not None and step < tick - 1 and zero_padded(b, 20)
                        and struct.unpack_from(">f", b, 4)[0] == 16.
                        and all(map(math.isfinite, struct.unpack_from(">3f", b, 8)))
                        and b[8:12] + b[16:20] == body[4:12] and self.devour_pair(rows, play, source, target, tick))
        return False

    def sight_anchor(self, records, i):
        # Re-entry corrects a hidden path before applying the visibility
        # rows. Never waive the separate jump/distance check for this.
        ci, t, _, b = records[i]
        actor = aral_actor(b)
        if actor not in self.hidden or not zero_padded(b, 12):
            return False
        j = i + 1
        while j < len(records) and records[j][:2] == (ci, t):
            op, row = records[j][2:]
            if aral_actor(row) != actor:
                return False
            if op == OP_MOD_VIS and zero_padded(row, 8):
                team, state, mask, aux = row[4:8]
                if team == self.viewer_team:
                    return bool(state and (mask | aux) & state == state)
            elif not (op == OP_APPLY_BUFF_COMPACT and aral_grant(row)
                      or op == OP_APPLY_BUFF_EXTENDED and zero_padded(row, 34)):
                return False
            j += 1
        return False

    @staticmethod
    def self_reveals(records, i, actor, ci, t):
        if i+2 > len(records):
            return False
        for row, definition in zip(records[i:i+2], (61, 66)):
            grant = aral_grant(row[3])
            if (row[:3] != (ci, t, OP_APPLY_BUFF_COMPACT) or not grant
                    or grant[:3] != (actor, actor, 0x4066) or grant[4] != definition):
                return False
        return True

    def attack_stop(self, records, i, *, blitz=False, rise=False):
        # A stop, face at the same coordinates and a matching swing
        # terminate a chase. Other actors' plays can be interleaved.
        if i+3 >= len(records):
            return False
        ci, t, _, b = records[i]
        actor = aral_actor(b)
        template = self.templates.get(actor)
        selectors = None
        face_index = i+1
        if self.enabled:
            selectors = {ARAL_TAKA: (11, 12), ARAL_REZA: (8, 9),
                         CATHERINE_TEMPLATE: (9, 10)}.get(template)
        elif blitz and template == SKYE_TEMPLATE:
            selectors = (13, 14)
        elif rise and template == FORTRESS_TEMPLATE and i:
            # Fortress faces the victim before braking for the swing.
            face_index, selectors = i-1, (7, 8)
        face = records[face_index][3]
        if (not selectors or not zero_padded(b, 17) or b[16]
                or records[face_index][:3] != (ci, t, OP_MOVE_AND_FACE)
                or not zero_padded(face, 20) or b[:16] != face[:4] + face[8:20]
                or aral_actor(face[4:]) not in self.templates or face[:4] == face[4:8]
                or not all(map(math.isfinite, struct.unpack_from(">3f", b, 4)))):
            return False
        for j in range(max(i, face_index)+1, len(records)-2):
            if records[j][:2] != (ci, t):
                break
            op, play = records[j][2:]
            if play[:4] == b[:4]:
                if not (op == OP_PLAY_TGT_ABILITY and zero_padded(play, 9)
                        and play[:8] == face[:8] and play[8] in selectors
                        and self.self_reveals(records, j+1, actor, ci, t)):
                    return False
                if template != SKYE_TEMPLATE:
                    return True
                for k in range(j+3, len(records)):
                    if records[k][:2] != (ci, t):
                        break
                    if aral_actor(records[k][3]) == actor:
                        lock = aral_grant(records[k][3])
                        return bool(records[k][2] == OP_APPLY_BUFF_COMPACT and lock
                                    and lock[:3] == (actor, actor, 0x3ecc) and lock[3]
                                    and lock[4] == SKYE_TARGET_LOCK)
                return False
        return False

    def attack_anchor(self, records, i):
        # b98d3255 carries 161 complete attack/reveal pairs (8..10,
        # origin, self 61, self 66). Keep a lone 042E in the drift audit.
        if not self.enabled or not i or i+2 >= len(records):
            return False
        ci, t, _, b = records[i]
        attack = records[i-1][3]
        actor = aral_actor(b)
        if (records[i-1][:3] != (ci, t, OP_PLAY_TGT_ABILITY)
                or not zero_padded(attack, 9) or not zero_padded(b, 12) or attack[:4] != b[:4]
                or aral_actor(attack[4:]) not in self.templates or attack[:4] == attack[4:8]
                or not self.self_reveals(records, i+1, actor, ci, t)):
            return False
        if attack[8] in (8, 9, 10):
            return True
        # Alpha's Prime Directive follow-up consumes the caster's mark
        # and applies its own slow to the exact target of selector 3.
        if (self.templates.get(actor) != ARAL_ALPHA or attack[8] != 3 or i+4 >= len(records)
                or records[i+3][:3] != (ci, t, OP_CANCEL_BUFF)
                or not zero_padded(records[i+3][3], 8) or records[i+3][3][:4] != b[:4]
                or records[i+4][:3] != (ci, t, OP_APPLY_BUFF_COMPACT)):
            return False
        slow = aral_grant(records[i+4][3])
        return (slow is not None and slow[:3] == (aral_actor(attack[4:]), actor, 0x3e00)
                and slow[4] == ARAL_ALPHA_SLOW)

    def alpha_charge(self, rows, i):
        # ff8a37e1 #10507..09, #23605..07: timed self grant, mode-zero
        # slide, launch fix. A subsequent stun can sample it mid-flight.
        if not i or i+1 >= len(rows):
            return False
        ci, t, _, slide = rows[i]
        actor = aral_actor(slide)
        before, after = rows[i-1], rows[i+1]
        if (self.templates.get(actor) != ARAL_ALPHA or slide[20] != 0
                or before[:3] != (ci, t, OP_APPLY_BUFF_COMPACT)
                or not (grant := aral_grant(before[3])) or not grant[3]
                or grant[:3] != (actor, actor, 0x3266) or grant[4] != ARAL_ALPHA_CHARGE
                or after[:3] != (ci, t, OP_MOVE_CORR) or not zero_padded(after[3], 12)
                or aral_actor(after[3]) != actor):
            return False
        speed, x, _, z = struct.unpack_from(">4f", slide, 4)
        distance = math.dist((x, z), struct.unpack_from(">ff", after[3], 4))
        return (0 < speed < math.inf and math.isfinite(distance)
                and 0 < distance / speed < 1. and struct.pack(">e", distance / speed) == before[3][8:10])

    def charge_recovery(self, rows, i, actor, start, prior):
        # ff8a37e1 #10507..09: the 693 slide continues through an
        # interruption. A stun samples the first step, then the next
        # correction can already be on the way back from the endpoint.
        if actor not in self.charges or actor not in self.slides or actor not in self.origins:
            return False
        ci, end, code, body = rows[i]
        launch, _, x, z = self.slides[actor]
        if (code != OP_MOVE_CORR or not zero_padded(body, 12) or aral_actor(body) != actor
                or simulation_tick(start) != launch + 1 or simulation_tick(end) != launch + 11
                or not self.landing(actor, start, end, x, z, math.dist(prior, (x, z)), prior)):
            return False
        point = struct.unpack_from(">ff", body, 4)
        length = math.dist(prior, (x, z))
        back = math.dist(point, (x, z))
        if not (0 < back < length and back <= 2 * 7.5 / REPLAY_TICK_HZ
                and abs(length - math.dist(prior, point) - back) < 1e-5):
            return False
        for j in range(i-1, 0, -1):
            chunk, when, op, b = rows[j]
            if chunk != ci or when < start:
                return False
            if op == OP_MOVE_CORR and aral_actor(b) == actor:
                grant = aral_grant(rows[j-1][3]) if rows[j-1][:3] == (ci, start, OP_APPLY_BUFF_COMPACT) else None
                if (when != start or not zero_padded(b, 12) or struct.unpack_from(">ff", b, 4) != prior
                        or not grant or not grant[3] or grant[0] != actor
                        or grant[1] == actor or grant[2] != 0x3800 or grant[4] != STUN):
                    return False
                break
        else:
            return False
        for chunk, when, op, b in rows[i+1:i+33]:
            if chunk != ci:
                return False
            if op == OP_STOP_ACTOR and aral_actor(b) == actor and zero_padded(b, 17):
                stop = struct.unpack_from(">f4xf", b, 4)
                return (simulation_tick(when) == launch + 13
                        and abs(back - math.dist(point, stop)) < .001
                        and abs(math.dist((x, z), stop) - back - math.dist(point, stop)) < 1e-5)
        return False

    def kick_replaces_dash(self, rows, i):
        # b98d3255 #27476..80. The paired bounce anchors and timed
        # displacement lock describe the new route. A self interruption
        # here belongs to the dash being replaced, unlike Bright Bulwark.
        if i < 5 or not self.bounce_origin(rows, i-5):
            return False
        ci, t, _, slide = rows[i-5]
        lock = rows[i-1]
        interrupt = aral_grant(rows[i][3])
        if (rows[i][:3] != (ci, t, OP_APPLY_BUFF_COMPACT)
                or not interrupt or interrupt[:3] != (aral_actor(slide), aral_actor(slide), 0x3800)
                or not interrupt[3] or interrupt[4] != ARAL_DISPLACEMENT_INTERRUPTION
                or lock[:3] != (ci, t, OP_APPLY_BUFF_COMPACT)
                or not (grant := aral_grant(lock[3])) or not grant[3]
                or grant[0] != aral_actor(slide) or grant[3] == interrupt[3]
                or grant[4] != ARAL_DISPLACEMENT_LOCK or self.templates.get(grant[1]) != ARAL_INARA):
            return False
        speed, x, _, z = struct.unpack_from(">4f", slide, 4)
        length = math.dist((x, z), struct.unpack_from(">ff", rows[i-4][3], 4))
        return speed == 30. and 0 < length <= 6. and struct.pack(">e", length/speed) == lock[3][8:10]

    @staticmethod
    def bounce_origin(records, i):
        if i < 0 or i+3 >= len(records):
            return False
        ci, t, op, slide = records[i]
        fix, bounce, again = records[i+1:i+4]
        return (op == OP_AUTO_MOVE and zero_padded(slide, 21) and slide[20] == 1
                and fix == again and fix[:3] == (ci, t, OP_MOVE_CORR) and zero_padded(fix[3], 12)
                and bounce[:3] == (ci, t, OP_BOUNCE) and zero_padded(bounce[3], 16)
                and bounce[3][:4] == fix[3][:4] == slide[:4] and aral_actor(bounce[3][12:]) == 1
                and all(0 < v < math.inf for v in struct.unpack_from(">ff", bounce[3], 4)))

    def landing(self, actor, start, end, x, z, distance, prior=None):
        # A play can anchor an in-flight 0403 one tick after launch.
        # Compare integer steps rather than subtracting 0.05 from f32 time.
        slide = self.slides.get(actor)
        if not slide:
            return False
        launch, speed, dx, dz = slide
        first, last = simulation_tick(start), simulation_tick(end)
        if (actor in self.origins and prior and first is not None and last is not None
                and launch < first < last and (x, z) == (dx, dz)):
            ox, oz = self.origins[actor]
            length = math.hypot(x-ox, z-oz)
            progress = speed * (first-launch) / REPLAY_TICK_HZ
            if progress < length <= speed * (last-launch) / REPLAY_TICK_HZ:
                f = progress / length
                if math.hypot(ox + f*(x-ox) - prior[0], oz + f*(z-oz) - prior[1]) < .001:
                    return True
        return (actor not in self.charges and first is not None and last is not None and first == launch + 1
                and first < last and (dx, dz) == (x, z)
                and speed * (last-first-1) / REPLAY_TICK_HZ < distance
                <= speed * (last-first) / REPLAY_TICK_HZ)


    def face_anchor(self, records, i):
        # ff8a37e1 / 8033dd36 / b98d3255: all 767 MoveAndFace commands
        # transmit the exact same planar fix twice. Still test walk budget.
        if not self.enabled or not i:
            return False
        ci, t, _, b = records[i]
        prev = records[i-1][3]
        return (records[i-1][:3] == (ci, t, OP_MOVE_AND_FACE) and zero_padded(prev, 20)
                and zero_padded(b, 12) and b[:12] == prev[:4] + prev[8:12] + prev[16:20]
                and aral_actor(prev[4:]) in self.templates and prev[:4] != prev[4:8]
                and all(map(math.isfinite, struct.unpack_from(">fff", prev, 8))))

    def delayed_origin(self, records, i):
        # ARAL 02 #27464..80. The delayed stun has its own third origin,
        # only after the launch, bounce and matching displacement lock.
        if not self.enabled or i < 6 or not self.bounce_origin(records, i-6):
            return False
        ci, t, _, b = records[i]
        if (records[i] != records[i-3] or records[i-2][:3] != (ci, t, OP_APPLY_BUFF_COMPACT)
                or records[i-1][:3] != (ci, t, OP_APPLY_BUFF_EXTENDED)):
            return False
        lock, stun = aral_grant(records[i-2][3]), records[i-1][3]
        if not lock or not zero_padded(stun, 34):
            return False
        delayed = ARAL_GRANT.unpack_from(stun)
        stacks, hold = struct.unpack_from(">Hf", stun, ARAL_GRANT.size)
        return (lock[0] == aral_actor(b) and self.templates.get(lock[1]) == ARAL_INARA
                and lock[:3] == delayed[:3] and lock[4] == ARAL_DISPLACEMENT_LOCK
                and delayed[4] == ARAL_DELAYED_STUN and 0 < lock[3] != delayed[3] > 0
                and stacks == 1 and hold == .5 and not any(stun[22:34]))

    def paired_minion(self, records, i):
        if not self.enabled or i < 2:
            return False
        ci, t, _, b = records[i]
        a = aral_actor(b)
        prev = self.anchors.get(a)
        self.anchors[a] = i
        if (prev is None or self.paired_at.get(a) == (ci, t)
                or records[prev] != records[i] or not zero_padded(b, 12)
                or prev < 1 or records[prev-1][:2] != (ci, t) or records[i-1][:2] != (ci, t)):
            return False
        # A pair alone never authorizes a third correction.
        self.paired_at[a] = ci, t
        op, first = records[prev-1][2:]
        op2, second = records[i-1][2:]
        if first[:4] != b[:4] or second[:4] != b[:4]:
            return False
        # b98d3255 #27465..27467, ff8a37e1 #60040..60059.
        if op == OP_AUTO_MOVE and op2 == OP_BOUNCE:
            return (i == prev+2 and zero_padded(first, 21) and first[20] == 1
                    and zero_padded(second, 16) and aral_actor(second[12:]) == 1)
        if {op, op2} == {OP_AUTO_MOVE, OP_APPLY_BUFF_COMPACT}:
            slide, stun = (first, second) if op == OP_AUTO_MOVE else (second, first)
            grant = aral_grant(stun)
            return (zero_padded(slide, 21) and slide[20] == 1 and grant is not None
                    and grant[4] == 22 and grant[1] in self.templates)
        # 8033dd36 #15068..15083: attack and Ylva tether, separate anchors.
        if op == OP_PLAY_TGT_ABILITY and op2 == OP_APPLY_BUFF_COMPACT:
            grant = aral_grant(second)
            return (zero_padded(first, 9) and first[8] == 1 and grant is not None
                    and grant[4] == 1055 and grant[1] == aral_actor(first[4:])
                    and self.templates.get(grant[1]) == ARAL_YLVA)
        return False


def aral_pad_reveals(records):
    """Identify a viewer's first fix for an opponent registered under fog."""
    reveals = set()
    hidden = set()
    slots = {}
    viewer_chunk = viewer = team = None
    scene = declared = False
    for i, (ci, t, op, body) in enumerate(records):
        if op == OP_MATCH_SETTINGS:
            viewer_chunk = None
            scene = declared = False
            hidden.clear()
            slots.clear()
            if len(body) >= MATCH_VIEWER.size and body[MATCH_VIEWER.size:] in (b"", b"\0"):
                viewer, mode, team = MATCH_VIEWER.unpack_from(body)
                if viewer and mode == ARAL_MODE and team in ARAL_PADS:
                    viewer_chunk = ci
            continue
        if ci != viewer_chunk:
            continue
        if op == OP_SCENE_SETTINGS:
            scene = len(body) >= 69 and body[69:] in (b"", b"\0") and body[:64] == ARAL_MODE
            declared = False
            hidden.clear()
            slots.clear()
        elif scene and op == OP_HERO_SPAWN:
            if len(body) not in (746, 750):
                hidden.clear()
                continue
            actor, side = struct.unpack_from(">II", body, 8)
            slots[body[745]] = actor
            hidden.discard(actor)
            if actor == viewer:
                declared = side == team
            elif (
                side == 3 - team and body[18:30] in ARAL_PADS[side]
                and struct.unpack_from(">I", body, HERO_DEATH_STATE_OFFSET)[0] == 0
                and body[HERO_VISIBILITY_REQUIRED + team] == NORMAL_SIGHT
                and body[HERO_VISIBILITY_MASK + team] == 0
                and body[HERO_VISIBILITY_AUX + team] == 0
                and body[HERO_VISIBILITY_MASK + side] == TEAM_SIGHT
            ):
                hidden.add(actor)
        elif hidden and op in ARAL_PAD_INVALIDATIONS and len(body) >= 4:
            if op in (OP_MOVE_TO, OP_SRV_MOVE):
                actor = slots.get(body[0])
            else:
                actor = struct.unpack_from(">I", body)[0]
            if actor not in hidden:
                continue
            hidden.remove(actor)
            if (
                not declared or op != OP_MOVE_CORR or i + 1 >= len(records)
                or len(body) < 12 or body[12:] not in (b"", bytes(2))
            ):
                continue
            # Original ARAL 07 #12312-12313: an adjacent correction and
            # normal sight gain for this actor and viewer, at the same time.
            next_ci, when, kind, row = records[i + 1]
            if (
                (next_ci, when, kind) == (ci, t, OP_MOD_VIS)
                and row[:8] == struct.pack(">I4B", actor, team, NORMAL_SIGHT, NORMAL_SIGHT, 0)
                and row[8:] in (b"", bytes(6))
            ):
                reveals.add(i)
    return reveals


RESOURCE_BARRIER = 4
RESOURCE_FORTIFIED = 5
# 0x03F3 body offsets: 338=barrier, 342=max_barrier, 346=fortified_health.
HERO_FORTIFIED_OFFSET = 346
HERO_ELEVATION_OFFSET = 22
SHIELD_TOLERANCE = 1.0
BUFF_INSTANCE_ADVISORY = 1 << 16
UNBOUNDED_GRANT = float("inf")
ORPHAN_GRACE_SECONDS = 15.0
RESPAWN_APPROACH_FLAG = 1
ELEVATED_MODES = (b"GameMode_Aral_", b"GameMode_5v5_")
FLYOUT = struct.Struct(">IHI")
FLYOUT_PADDED_SIZE = 14
FLYOUT_NO_PARAMETER = 0xFFFFFFFF
FLYOUT_LAST_STATUS = 19
FLYOUT_LAST_SELECTOR = 24


def snapshot_rows(records):
    """Yield records with a flag for rows that belong to a chunk checkpoint.

    A checkpoint is every row at the first timestamp of a chunk, up to 0470.
    Rows after 0470 in the same tick are live again.
    """
    chunk = start = None
    snapshot = False
    for ci, t, op, body in records:
        if ci != chunk:
            chunk, start, snapshot = ci, t, True
        snapshot = snapshot and t == start
        yield ci, t, op, body, snapshot
        if op == OP_SCENE_LOADED_DISMISS:
            snapshot = False


def fold_platform_return(rows, index, actor):
    """A masked checkpoint precedes the first stop back at this hero's pad.

    The seven ARAL openings establish the horizontal pad words. Fold has
    different elevation, so require the full position from its own opening.
    Kindred 251/253 are SpawnStage recharge and mid-match speed respectively.
    """
    ci, t, _, fix = rows[index]
    if (not ci or not index or not zero_padded(fix, 12)
            or rows[index-1][:3] != (ci, t, OP_STOP_ACTOR)):
        return False
    stop = rows[index-1][3]
    if (not zero_padded(stop, 17) or stop[16] or stop[:8]+stop[12:16] != fix[:12]
            or aral_actor(stop) != actor):
        return False
    initial = next((b for chunk, when, op, b in rows if not chunk and not when
                    and op == OP_HERO_SPAWN and aral_actor(b[8:]) == actor), None)
    if not initial or not zero_padded(initial, HERO_SLOT_OFFSET+1) or initial[18:30] != stop[4:16]:
        return False
    side = aral_actor(initial[12:])
    if side not in ARAL_PADS or not any(p[:4]+p[8:] == fix[4:12] for p in ARAL_PADS[side]):
        return False
    slot = initial[HERO_SLOT_OFFSET]
    pulses, handles = [], set()
    dismissed = masked = ordered_home = False
    for j in range(index-2, -1, -1):
        chunk, when, op, b = rows[j]
        if chunk != ci:
            return False
        if op == OP_SCENE_LOADED_DISMISS:
            dismissed = True
        elif op == OP_HERO_SPAWN and aral_actor(b[8:]) == actor:
            masked = (dismissed and zero_padded(b, HERO_SLOT_OFFSET+1)
                      and b[:16] == initial[:16] and b[HERO_SLOT_OFFSET] == slot
                      and aral_actor(b[HERO_DEATH_STATE_OFFSET:]) == 0
                      and b[HERO_VISIBILITY_REQUIRED:HERO_VISIBILITY_MASK] == bytes([NORMAL_SIGHT])*8
                      and b[HERO_VISIBILITY_MASK:HERO_VISIBILITY_AUX] == bytes(side)+bytes([TEAM_SIGHT])+bytes(7-side)
                      and b[HERO_VISIBILITY_AUX:HERO_VISIBILITY_AUX+8] == bytes(8))
            if not masked:
                return False
        elif op == OP_MATCH_SETTINGS:
            if not masked or len(pulses) < 2 or not zero_padded(b, MATCH_VIEWER.size):
                return False
            viewer, mode, team = MATCH_VIEWER.unpack_from(b)
            return (viewer != 0 and viewer != actor and mode == FOLD_SOLO_MODE and team == 3-side
                    and 0 < t-pulses[0] <= .5)
        elif not dismissed:
            if op in (OP_MOVE_TO, OP_SRV_MOVE) and b and b[0] == slot:
                # Only the last order determines the arrival. Earlier
                # waypoints can lead up to an explicit return to the pad.
                if not ordered_home and (op != OP_MOVE_TO or not zero_padded(b, 9)
                                         or b[1:9] != fix[4:12] or not pulses or when >= pulses[-1]):
                    return False
                ordered_home = True
            elif op in ARAL_PAD_INVALIDATIONS and aral_actor(b) == actor:
                return False
            if op != OP_APPLY_BUFF_COMPACT or aral_actor(b) != actor:
                continue
            speed = aral_grant(b)
            if not speed or speed[4] != ActionBoosts.HOMEGUARD:
                continue
            recharge = aral_grant(rows[j-1][3])
            if (rows[j-1][:3] != (ci, when, op) or not recharge
                    or recharge[:3] != (actor, actor, 0x3e00) or recharge[4] != ARAL_RECHARGE
                    or speed[:3] != (actor, actor, 0x4500)
                    or simulation_tick(when) is None or (pulses and pulses[-1]-when != .5)):
                return False
            pulses.append(when)
            handles.update((recharge[3], speed[3]))
            if 0 in handles or len(handles) != 2*len(pulses):
                return False
    return False


def fold_restored_positions(records):
    """Find exact copies of an enemy's last published position in a seek prefix.

    c65272bb chunk 1 record 67 (1519) repeats the opening pad with all
    eight required bytes set to 1, team-only sight and no auxiliary masks.
    The same mask can accompany a moving hero. Require the actual position
    words from the live connection as well as the original registration.
    """
    registrations, positions = {}, {}
    landing = {}
    launch_fix = None
    restored = set()
    owner = settings = scene = None
    for i, (ci, t, op, body, prefix) in enumerate(snapshot_rows(records)):
        if op == OP_MATCH_SETTINGS:
            settings = scene = None
            if not prefix or not zero_padded(body, MATCH_VIEWER.size):
                owner = None
                continue
            viewer, mode, team = MATCH_VIEWER.unpack_from(body)
            if mode != FOLD_SOLO_MODE or not viewer or team not in (1, 2):
                owner = None
                continue
            if not ci:
                owner = viewer, team
            if owner == (viewer, team):
                settings = ci, t
        elif op == OP_SCENE_SETTINGS:
            scene = settings if zero_padded(body, 69) and body[:64] == FOLD_SOLO_MODE else None
        elif op == OP_HERO_SPAWN and zero_padded(body, HERO_SLOT_OFFSET + 1):
            actor, side = struct.unpack_from(">II", body, HERO_ACTOR_OFFSET)
            identity = body[:16], body[HERO_SLOT_OFFSET]
            point = body[18:22] + body[26:30]
            if not ci or not prefix:
                registrations[actor] = identity
                positions[actor] = point
                landing.pop(actor, None)
            elif (scene == (ci, t) and owner and actor != owner[0] and side == 3 - owner[1]
                  and registrations.get(actor) == identity and positions.get(actor) == point
                  and t >= landing.get(actor, 0.)
                  and body[HERO_VISIBILITY_REQUIRED:HERO_VISIBILITY_MASK] == bytes([NORMAL_SIGHT]) * 8
                  and body[HERO_VISIBILITY_MASK:HERO_VISIBILITY_AUX] == bytes(side) + bytes([TEAM_SIGHT]) + bytes(7-side)
                  and body[HERO_VISIBILITY_AUX:HERO_VISIBILITY_AUX+8] == bytes(8)):
                restored.add(i)
        elif not prefix and len(body) >= 4:
            actor = aral_actor(body)
            if actor not in registrations:
                continue
            if op == OP_DESTROY_ENTITY:
                registrations.pop(actor)
            elif op == OP_MOVE_CORR and zero_padded(body, 12):
                if launch_fix == (i, ci, t, actor, body[4:12]):
                    continue
                positions[actor] = body[4:12]
                landing.pop(actor, None)
            elif op in (OP_STOP_ACTOR, OP_ACTOR_RESPAWN, OP_TELEPORT_TO) and len(body) >= 16:
                positions[actor] = body[4:8] + body[12:16]
                landing.pop(actor, None)
            elif op == OP_AUTO_MOVE and len(body) >= 20:
                # 8033dd36 #4099..4100, #4268..4269. The immediate
                # correction anchors the launch. Keep the destination
                # only when the fix repeats the prior published origin
                # exactly and the slide has finished by the checkpoint.
                origin = positions[actor]
                positions[actor] = body[8:12] + body[16:20]
                landing.pop(actor, None)
                if zero_padded(body, 21) and body[20] == 0:
                    speed, x, y, z = struct.unpack_from(">4f", body, 4)
                    distance = math.dist(struct.unpack(">ff", origin), (x, z))
                    if 0 < speed < math.inf and 0 < distance < math.inf and math.isfinite(y):
                        launch_fix = i+1, ci, t, actor, origin
                        landing[actor] = t + distance / speed
    return restored


def absorb_damage(pools, damage):
    """Spend the barrier first, then fortify at most half the remaining hit. Return HP loss."""
    blocked = min(pools[RESOURCE_BARRIER], damage)
    pools[RESOURCE_BARRIER] -= blocked
    remaining = damage - blocked
    fortified = min(pools[RESOURCE_FORTIFIED], remaining * 0.5)
    pools[RESOURCE_FORTIFIED] -= fortified
    return remaining - fortified


def shield_balance_check(records):
    """Follow both shield pools through grants, absorbed damage and checkpoints.

    The client absorbs 041E damage itself. In official Rise c65272bb actor 1517
    holds 90 barrier at 49.21 s and 70.8 at the 50.04 s checkpoint, without a
    041D between them.
    """
    pools = {}
    barrier_sets, underflows, changes = [], [], 0
    for ci, t, op, body, snapshot in snapshot_rows(records):
        if op == OP_HERO_SPAWN and len(body) >= HERO_FORTIFIED_OFFSET + 4:
            actor = struct.unpack_from(">I", body, HERO_ACTOR_OFFSET)[0]
            barrier = struct.unpack_from(">f", body, HERO_BARRIER_OFFSET)[0]
            fortified = struct.unpack_from(">f", body, HERO_FORTIFIED_OFFSET)[0]
            pools[actor] = {RESOURCE_BARRIER: barrier, RESOURCE_FORTIFIED: fortified}
        elif op == OP_ACTOR_DEATH and len(body) >= 4:
            actor = struct.unpack_from(">I", body)[0]
            if actor in pools:
                pools[actor] = {RESOURCE_BARRIER: 0.0, RESOURCE_FORTIFIED: 0.0}
        elif op == OP_HEALTH_IMPACT and len(body) >= 12:
            actor, _, operand = struct.unpack_from(">IIf", body)
            if actor in pools:
                absorb_damage(pools[actor], max(0.0, -operand))
        elif op == OP_MOD_RES and len(body) >= 10:
            actor, value, index, mode = struct.unpack_from(">IfBB", body)
            # Only a hero declaration supplies a complete opening balance.
            if actor not in pools or index not in (RESOURCE_BARRIER, RESOURCE_FORTIFIED):
                continue
            changes += 1
            if mode == 1:
                if index == RESOURCE_BARRIER and not snapshot and not (ci == 0 and t < 1.0):
                    barrier_sets.append(f"t={t:.2f} actor {actor} = {value:.1f}")
                pools[actor][index] = value
                continue
            balance = pools[actor][index] + value
            if balance < -SHIELD_TOLERANCE:
                name = "barrier" if index == RESOURCE_BARRIER else "fortified"
                underflows.append(f"t={t:.2f} actor {actor} {name} {balance:.1f}")
            pools[actor][index] = max(0.0, balance)
    return {
        "pass": not barrier_sets and not underflows,
        "value": (f"{changes} changes, live_set_mode_1={len(barrier_sets)}, underflows={len(underflows)}"
                  + (f" {(barrier_sets + underflows)[:3]}" if barrier_sets or underflows else "")),
        "samples": (barrier_sets + underflows)[:6],
    }


def buff_lifecycle_check(records):
    """Check that a buff instance names one live grant on one actor.

    The wire field is 32 bits wide. The official counter also grows with the
    match: c65272bb reaches 17396 in 134 s. IDs past 16 bits are therefore
    counted, not rejected.

    c65272bb never grants a live instance again and never cancels an unknown one.
    Every r24 recording does both, so these known defects are advisories. Use
    `--strict-advisories` to reject them.
    """
    live, owners, seen = {}, {}, set()
    last_definition, orphan_definitions = {}, Counter()
    withdraw_callbacks = {}
    pending_deaths = {}
    aral = None
    controllers = {}

    def end(key):
        pending_deaths.pop(key, None)
        grant = live.pop(key, None)
        if grant is not None:
            del owners[key[1]]
            controller = key[0], grant[0]
            if controllers.get(controller) == key[1]:
                del controllers[controller]
        return grant

    def flush_deaths(now):
        # The death tick can still contain explicit cancels for these grants.
        for key in [k for k, death in pending_deaths.items() if now > death]:
            end(key)

    invalid, renewed, orphans = [], [], []
    highest = wide = 0
    first_time = records[0][1] if records else 0.0
    for ci, t, op, body, snapshot in snapshot_rows(records):
        if pending_deaths:
            flush_deaths(t)
        if op == OP_MATCH_SETTINGS and len(body) >= MATCH_VIEWER.size:
            aral = MATCH_VIEWER.unpack_from(body)[1].startswith(ARAL_MODE_PREFIX)
        elif op == OP_SCENE_SETTINGS:
            aral = body.startswith(ARAL_MODE_PREFIX)
        elif op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED) and len(body) >= BUFF_PREFIX.size:
            actor, source, bits, instance, definition = BUFF_PREFIX.unpack_from(body)
            if instance == 0:
                invalid.append(f"t={t:.2f} actor {actor} def {definition}")
            highest = max(highest, instance)
            wide += instance >= BUFF_INSTANCE_ADVISORY
            seconds = struct.unpack(">e", struct.pack(">H", bits))[0]
            # The client drops a finite grant itself. Allow the final ticks.
            expires = t + seconds + 0.5 if 0 <= seconds < UNBOUNDED_GRANT else UNBOUNDED_GRANT
            key = actor, instance
            owner = owners.get(instance)
            if owner is not None:
                previous, deadline, _ = live[owner, instance]
                if t > deadline:
                    end((owner, instance))
                elif owner != actor:
                    invalid.append(f"t={t:.2f} instance {instance} has actors {owner} and {actor}")
                    continue
                elif previous != definition or not snapshot:
                    row = f"t={t:.2f} actor {actor} instance {instance} def {previous}->{definition}"
                    (renewed if previous == definition else invalid).append(row)
            # One permanent self controller per ARAL hero and definition.
            # Other handles, including Rise simulation grants, still clear.
            clears = (
                definition in BUFF_DEFS_CLEARED_BY_DEATH
                and not (actor == source and definition in OUTLIVES_NATIVE_SELF_DEFS)
            )
            if (
                definition in ARAL_CONTROLLER_DEFS
                and actor == source and bits == INFINITE_DURATION_BITS
            ):
                # Headerless checkpoints use compact inventory grants, but
                # Travel starts in the scene with a 1.0 speed word (8454884c
                # #736) and upgrades in compact form under the same handle.
                travel_scene = (
                    definition == ITEM_TRAVEL and op == OP_APPLY_BUFF_EXTENDED
                    and body.startswith(ARAL_TRAVEL_EXTRAS, BUFF_PREFIX.size)
                )
                if aral or (aral is None and snapshot and (op == OP_APPLY_BUFF_COMPACT or travel_scene)):
                    clears = controllers.setdefault((actor, definition), instance) != instance
            pending_deaths.pop(key, None)
            live[key] = definition, expires, clears
            last_definition[key] = definition
            owners[instance] = actor
            seen.add(key)
            withdraw_callbacks.pop(key, None)
        elif op == OP_MOD_BUFF_DURATION and len(body) >= 12:
            actor, instance, seconds = struct.unpack_from(">IIf", body)
            if (actor, instance) in live:
                expires = t + seconds + 0.5 if seconds >= 0 else UNBOUNDED_GRANT
                definition, _, clears = live[actor, instance]
                live[actor, instance] = definition, expires, clears
        elif op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and len(body) >= 8:
            key = struct.unpack_from(">II", body)
            grant = end(key)
            # c65272bb at 120.872s sends TimeoutBuff before CancelBuff.
            # Accept one complementary Withdraw callback in either order.
            callback = withdraw_callbacks.pop(key, None)
            if grant is None:
                if callback == (ci, t, op):
                    continue
                # Only a previously unknown grant can predate the recording.
                if key in seen or t >= first_time + ORPHAN_GRACE_SECONDS:
                    orphans.append(f"t={t:.2f} actor {key[0]} instance {key[1]}")
                    orphan_definitions[str(last_definition.get(key, "unseen"))] += 1
                seen.add(key)
            elif grant[0] == WITHDRAW:
                expected = OP_CANCEL_BUFF if op == OP_TIMEOUT_BUFF else OP_TIMEOUT_BUFF
                withdraw_callbacks[key] = ci, t, expected
        elif op in DEATH_PREFIXES:
            prefix = DEATH_PREFIXES[op]
            if len(body) < prefix.size:
                continue
            actor = prefix.unpack_from(body)[0]
            for key, (_, _, clears) in live.items():
                if key[0] == actor and clears:
                    pending_deaths[key] = t
        elif op == OP_DESTROY_ENTITY and len(body) >= 4:
            actor = struct.unpack_from(">I", body)[0]
            for key in [key for key in live if key[0] == actor]:
                end(key)
    known = renewed + orphans
    return {
        "pass": not invalid,
        "value": (f"{len(seen)} instances, invalid={len(invalid)}, renewed_live={len(renewed)}, "
                  f"orphan_cancels={len(orphans)}, max_id={highest}, wide_ids={wide}"
                  + (f" {invalid[:3]}" if invalid else "")),
        "advisory": (f"{len(renewed)} grants reuse a live instance, {len(orphans)} cancels name an unknown or ended grant: "
                     f"{(renewed[:2] + orphans[:2])}") if known else None,
        "samples": (invalid + known)[:6],
        "orphan_cancels_by_last_definition": dict(orphan_definitions),
    }


def elevation_check(records):
    """Reject a zero ground height for heroes on raised ARAL and 5v5 maps.

    Official 5v5 respawn approaches are 0409 rows with flag 1 and y=0 (6 of 6 in
    c65272bb), so only other relocations must carry the terrain height.
    """
    elevated = False
    heights, collapses, checked = {}, [], 0
    # In ARAL the lane is at 0.037. A declaration that still has the fountain
    # height after a stop at the same place restored an old elevation.
    stops, stale = {}, []
    for ci, t, op, body, _ in snapshot_rows(records):
        if op == OP_MATCH_SETTINGS:
            elevated = any(mode in body for mode in ELEVATED_MODES)
            continue
        flag = None
        if op == OP_HERO_SPAWN and len(body) >= 30:
            actor = struct.unpack_from(">I", body, HERO_ACTOR_OFFSET)[0]
            x, y, z = struct.unpack_from(">fff", body, HERO_ELEVATION_OFFSET - 4)
            heights.setdefault(actor, y)
            stop = stops.get(actor)
            if stop and max(abs(stop[0] - x), abs(stop[2] - z)) < 0.05 and abs(stop[1] - y) > 0.2:
                stale.append(f"t={t:.2f} actor {actor} y={y:.3f}, stopped at y={stop[1]:.3f}")
        elif op == OP_STOP_ACTOR and len(body) >= 16:
            actor, x, y, z = struct.unpack_from(">Ifff", body)
            stops[actor] = x, y, z
        elif op in (OP_AUTO_MOVE, OP_TELEPORT_TO, OP_DETONATE_PROJ, OP_MOVE_CORR) and len(body) >= 12:
            actor = struct.unpack_from(">I", body)[0]
            stops.pop(actor, None)
            if op == OP_MOVE_CORR:
                continue
            offset = 12 if op == OP_AUTO_MOVE else 8
            if len(body) < offset + 4:
                continue
            y = struct.unpack_from(">f", body, offset)[0]
            flag = body[16] if op == OP_TELEPORT_TO and len(body) > 16 else None
        else:
            continue
        if actor not in heights or not elevated:
            continue
        checked += 1
        if y == 0.0 and not (op == OP_TELEPORT_TO and flag == RESPAWN_APPROACH_FLAG):
            collapses.append(f"t={t:.2f} actor {actor} {op:04X}")
    return {
        "pass": not collapses,
        "value": (f"{checked} hero heights on raised ground, {len(collapses)} at y=0"
                  + (f" {collapses[:3]}" if collapses else "")) if elevated else "flat map",
        "advisory": f"{len(stale)} hero declarations keep an old elevation: {stale[:3]}" if stale else None,
        "samples": collapses[:6],
    }


def status_flyout_check(records):
    """0440 status text has no parameter. Score and end-of-game text can have one."""
    total, invalid = 0, []
    for _, t, op, body in records:
        if op != OP_SHOW_FLYOUT:
            continue
        total += 1
        if len(body) not in (FLYOUT.size, FLYOUT_PADDED_SIZE):
            invalid.append(f"t={t:.2f} flyout body length {len(body)}")
            continue
        actor, selector, parameter = FLYOUT.unpack_from(body)
        if selector > FLYOUT_LAST_SELECTOR or selector <= FLYOUT_LAST_STATUS and parameter != FLYOUT_NO_PARAMETER:
            invalid.append(f"t={t:.2f} actor {actor} selector {selector} parameter {parameter:#x}")
    return {
        "pass": not invalid,
        "value": f"{total} flyouts, {len(invalid)} invalid" + (f" {invalid[:3]}" if invalid else ""),
        "samples": invalid[:6],
    }


def verify_replay(target: Path, include_partial: bool = False, strict_advisories: bool = False) -> dict:
    source_kind, files = resolve_vgr_files(target, include_partial=include_partial)
    records = read_all_records(files)
    if not records:
        raise RuntimeError(f"No valid VGR records decoded from {target}")

    t_min = min(r[1] for r in records)
    t_max = max(r[1] for r in records)
    duration_s = max(t_max - t_min, 1e-6)
    duration_min = duration_s / 60.0

    # Pass 1: Discover hero actors, templates, teams, and slot->actor mappings
    slot_to_actor: Dict[int, int] = {}
    hero_meta: Dict[int, dict] = {}
    hero_max_energy: Dict[int, float] = {}
    entity_tpl: Dict[int, int] = {}
    entity_owner: Dict[int, int] = {}
    hero_spawn_count = 0
    hero_spawn_with_items = 0
    chunk_start_t: Dict[int, float] = {}
    rise_scene_chunks = {}
    max_ci = 0
    p1_stop_ticks: Dict[int, set] = defaultdict(set)
    p1_first_spawn_t: Dict[int, float] = {}
    p1_vis_gain_times: Dict[int, List[float]] = defaultdict(list)
    p1_cast_times: Dict[int, List[float]] = defaultdict(list)
    p1_respawn_times: Dict[int, List[float]] = defaultdict(list)
    p1_recall_times: Dict[int, List[float]] = defaultdict(list)

    for ci, t, op, body in records:
        if ci not in chunk_start_t:
            chunk_start_t[ci] = t
        if ci > max_ci:
            max_ci = ci
        if op == OP_SCENE_SETTINGS and body[:64].rstrip(b"\0") == RISE_SOLO_MODE:
            rise_scene_chunks[ci] = t
        if op == OP_HERO_SPAWN and len(body) >= 746:
            hero_spawn_count += 1
            tpl = struct.unpack_from(">I", body, 0)[0] & 0xFFFF
            actor = struct.unpack_from(">I", body, 8)[0]
            team = struct.unpack_from(">I", body, 12)[0]
            max_en = struct.unpack_from(">f", body, 126)[0]
            if max_en > hero_max_energy.get(actor, 0.0):
                hero_max_energy[actor] = max_en
            item_cnt = struct.unpack_from(">I", body, 350)[0]
            slot = body[745]
            if item_cnt > 0:
                hero_spawn_with_items += 1
            slot_to_actor[slot] = actor
            entity_tpl[actor] = tpl
            if actor not in p1_first_spawn_t:
                p1_first_spawn_t[actor] = t
            if actor not in hero_meta:
                hero_meta[actor] = {
                    "actor": actor,
                    "template": tpl,
                    "name": HERO_TEMPLATE_NAMES.get(tpl, f"Tpl{tpl}"),
                    "team": team,
                    "slot": slot,
                }
        elif op == OP_ENTITY_SPAWN and len(body) >= 117:
            tpl = struct.unpack_from(">I", body, 0)[0] & 0xFFFF
            actor = struct.unpack_from(">I", body, 8)[0]
            owner_p1 = struct.unpack_from(">I", body, 112)[0]
            slot = body[116]
            slot_to_actor[slot] = actor
            entity_tpl[actor] = tpl
            entity_owner[actor] = owner_p1
        elif op == OP_STOP_ACTOR and len(body) >= 4:
            p1_stop_ticks[struct.unpack_from(">I", body, 0)[0]].add((ci, round(t, 4)))
        elif op == OP_MOD_VIS and len(body) >= 6:
            if body[5] != 0:
                p1_vis_gain_times[struct.unpack_from(">I", body, 0)[0]].append(t)
        elif op in CAST_SELECTORS and len(body) > CAST_SELECTORS[op]:
            if body[CAST_SELECTORS[op]] <= 5:
                p1_cast_times[aral_actor(body)].append(t)
        elif op == OP_ACTOR_RESPAWN and len(body) >= 4:
            p1_respawn_times[struct.unpack_from(">I", body, 0)[0]].append(t)
        elif op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED) and len(body) >= 16:
            tgt_p1, _src_p1, _db_p1, _inst_p1, df_p1 = struct.unpack_from(">IIHIH", body, 0)
            if df_p1 == 25:
                p1_recall_times[tgt_p1].append(t)

    hero_actors = sorted(hero_meta.keys())
    hero_set = set(hero_actors)

    # Pass 2: Movement consistency, 0x03FB audit, 0x042E jump audit, respawn/speed/minion/effect redlines
    stop_total = 0
    stop_nonzero_flag = 0
    stop_per_tick_actor: Counter = Counter()
    stop_hero_per_tick_actor: Counter = Counter()
    corr_total = 0
    corr_hero = 0
    corr_nonhero = 0
    corr_large_jumps: List[dict] = []
    aral_reveals = aral_pad_reveals(records)
    aral_reveal_jumps: List[dict] = []
    minion_corr_per_tick: Counter = Counter()
    minion_corr_hist = defaultdict(lambda: deque(maxlen=2))
    minion_forced_t = {}
    minion_corr_backjumps = 0

    hero_ms18_total = 0
    hero_ms18_set1 = 0
    minion_ms18_set1_zero = 0
    max_stat18_eff = 0.0
    max_stat18_actor: Optional[int] = None

    # Respawn & dead-action tracking
    hero_dead_since: Dict[int, float] = {}
    hero_death_times: Dict[int, List[float]] = defaultdict(list)
    hero_respawn_times_map: Dict[int, List[float]] = defaultdict(list)
    hero_respawn_timers: Dict[int, List[Tuple[float, float]]] = defaultdict(list)
    # A periodic impact can outlive the hero. Follow the same target's
    # original clock through refreshes, without inferring damage from stats.
    burn_handles = {}
    burn_deadlines = {}
    pulse_ticks = {}
    dead_hero_casts: List[dict] = []
    dead_hero_impacts: List[dict] = []

    dead_hero_acted_after_death: set = set()

    # Rapid ability recast & per-team real effects tracking
    hero_abc_cast_times: Dict[Tuple[int, int], List[float]] = defaultdict(list)
    team_abc_casts_total: Counter = Counter()
    team_abc_casts_alive: Counter = Counter()
    team_proj_real: Counter = Counter()
    team_proj_opd14: Counter = Counter()
    team_hero_spec_buffs: Counter = Counter()
    team_non_heal_pfx: Counter = Counter()
    team_zone_count: Counter = Counter()

    # Dynamic slot->actor map for projectiles (heroes keep fixed slots, minions recycle)
    dyn_slot_to_actor: Dict[int, int] = {meta["slot"]: a for a, meta in hero_meta.items()}

    # Track per-hero movement state
    ms_base: Dict[int, float] = {}
    ms_flat: Dict[int, float] = {}
    ms_pct: Dict[int, float] = {}
    ms_timeline: Dict[int, List[Tuple[float, float]]] = defaultdict(list)
    last_known_pos: Dict[int, Tuple[float, float, float, str]] = {}  # actor -> (t, x, z, src)
    prev_tick_pos: Dict[int, Tuple[float, float, float, str]] = {}  # pos strictly before current timestamp
    auth_pts: Dict[int, List[Tuple[float, float, float, str, float]]] = defaultdict(list)
    checkpoint_samples = set()
    specials: Dict[int, List[Tuple[float, int]]] = defaultdict(list)
    hidden_knockaways = set()
    ability_casts: Dict[int, List[float]] = defaultdict(list)
    moves: Dict[int, List[Tuple[float, int, float, float]]] = defaultdict(list)
    spawn_boost_times: Dict[int, List[float]] = defaultdict(list)
    boot_sprint_times: Dict[int, List[float]] = defaultdict(list)
    local_speed_buff_windows: Dict[int, List[Tuple[float, float]]] = defaultdict(list)
    action_speed_windows = defaultdict(list)
    allied_vanguard = defaultdict(list)
    action_speed_active = {}
    boot_passive_windows = defaultdict(list)
    boot_passive_active = {}
    river = RiverBoosts()
    walk_clocks = (
        rise_walk_clocks(records, rise_scene_chunks, hero_meta)
        if rise_scene_chunks and not source_kind.startswith("manifest:") else {}
    )

    def boot_passive_speed(actor, ts):
        # Active MAX `bucket 0` speed at timestamp `ts`.
        return max(
            (speed for lo, hi, speed in boot_passive_windows.get(actor, ()) if lo <= ts < hi),
            default=0.0,
        )

    def boost_distance(windows, start, end):
        # Both buckets take the strongest active speed, including when
        # a seek repeats an active grant. Integrate them independently.
        spans = [(max(start, lo), min(end, hi), speed)
                 for lo, hi, speed in windows if lo < end and hi > start and lo < hi]
        boundaries = sorted({t for lo, hi, _ in spans for t in (lo, hi)})
        return sum((b - a) * max((speed for lo, hi, speed in spans if lo <= a < hi), default=0.)
                   for a, b in zip(boundaries, boundaries[1:]))

    respawn_times: Dict[int, List[float]] = defaultdict(list)

    def update_known_pos(actor: int, t_now: float, x: float, z: float, src: str) -> None:
        cur = last_known_pos.get(actor)
        if cur is not None and abs(t_now - cur[0]) > 1e-5:
            prev_tick_pos[actor] = cur
        last_known_pos[actor] = (t_now, x, z, src)

    def eff_ms(actor: int) -> float:
        return (ms_base.get(actor, 0.0) + ms_flat.get(actor, 0.0)) * (1.0 + ms_pct.get(actor, 0.0))

    def integrate_walk_budget(actor: int, t0: float, t1: float, boost_extra: float) -> float:
        if t1 <= t0:
            return 0.0
        tl = ms_timeline.get(actor)
        if not tl:
            return (max(eff_ms(actor), 4.0) + boost_extra) * (t1 - t0)
        cur_spd = tl[0][1]
        idx = 0
        n_tl = len(tl)
        while idx < n_tl and tl[idx][0] <= t0 + 1e-5:
            cur_spd = tl[idx][1]
            idx += 1
        budget = 0.0
        seg_t = t0
        while idx < n_tl and tl[idx][0] < t1:
            ts_ev, next_spd = tl[idx]
            if ts_ev > seg_t:
                budget += (max(cur_spd, 4.0) + boost_extra) * (ts_ev - seg_t)
                seg_t = ts_ev
            cur_spd = next_spd
            idx += 1
        if t1 > seg_t:
            budget += (max(cur_spd, 4.0) + boost_extra) * (t1 - seg_t)
        return budget

    def avg_decl_ms(actor: int, t0: float, t1: float, fallback: float) -> float:
        if t1 <= t0:
            return fallback
        tl = ms_timeline.get(actor)
        if not tl:
            return fallback
        cur_spd = tl[0][1]
        idx = 0
        n_tl = len(tl)
        while idx < n_tl and tl[idx][0] <= t0 + 1e-5:
            cur_spd = tl[idx][1]
            idx += 1
        area = 0.0
        seg_t = t0
        while idx < n_tl and tl[idx][0] < t1:
            ts_ev, next_spd = tl[idx]
            if ts_ev > seg_t:
                area += cur_spd * (ts_ev - seg_t)
                seg_t = ts_ev
            cur_spd = next_spd
            idx += 1
        if t1 > seg_t:
            area += cur_spd * (t1 - seg_t)
        return max(area / (t1 - t0), fallback)

    # Pass 3 accumulators (combat & VFX)
    pfx_total = 0
    pfx_keys: Counter = Counter()
    pfx_by_actor: Counter = Counter()
    zone_total = 0
    init_cd_total = 0
    cancel_ab_total = 0

    proj_total = 0
    proj_opd14 = 0
    proj_opd_hist: Counter = Counter()
    proj_fire_t: Dict[int, float] = {}
    det_total = 0
    det_per_pid: Counter = Counter()
    det_same_tick_0ms = 0

    impact_word_hist: Counter = Counter()
    impact_pos_total = 0
    impact_microheal_total = 0
    impact_microheal_self = 0
    impact_self_small_heal = 0
    impact_000a_total = 0
    impact_000a_ty0 = 0

    # premature 0ms ranged bonus & player orphan damage tracking
    player_actor: Optional[int] = (
        1500 if 1500 in hero_set else (hero_actors[0] if hero_actors else None)
    )
    aa_0415_ticks: set = set()
    hero_040d_fires: List[Tuple[int, float, int, int, int]] = []
    hero_040d_times: Dict[Tuple[int, int], List[float]] = defaultdict(list)
    hero_040d_by_shooter: Dict[int, List[Tuple[float, int]]] = defaultdict(list)
    hero_tgt_abc_casts: Dict[int, List[float]] = defaultdict(list)
    hero_all_abc_casts: Dict[int, List[float]] = defaultdict(list)
    hero_pt_ab_casts: Dict[int, List[float]] = defaultdict(list)
    hero_child_or_zone_t: Dict[int, List[float]] = defaultdict(list)
    summon_debuff_windows: Dict[Tuple[int, int], List[Tuple[float, float]]] = defaultdict(list)
    proj_owner_fire_t: Dict[int, Tuple[int, float]] = {}

    det_prior_proj_ticks: set = set()
    barrage = BarrageEvidence()
    piercing = PiercingEvidence(hero_meta, simulation_tick, REPLAY_TICK_HZ)

    warhawk = WarhawkEvidence()

    joule = JouleBeam()
    impact_000a_by_tick: Dict[Tuple[int, float, int, int], List[Tuple[float, int]]] = defaultdict(list)

    impact_000a_tgts_by_tick: Dict[Tuple[int, float, int], set] = defaultdict(set)
    impact_000a_all_hits: Dict[Tuple[int, int], List[Tuple[int, float, float]]] = defaultdict(list)
    impact_0005_times: Dict[Tuple[int, int], List[float]] = defaultdict(list)

    last_src_visual: Dict[int, float] = {}
    src_hits_since_vis: Dict[int, int] = defaultdict(int)
    last_player_hit_t: Dict[int, float] = {}
    src_debuff_on_player_until: Dict[int, float] = defaultdict(float)
    player_dmg_total = 0
    orphan_player_hits: List[dict] = []

    def mark_src_visual(actor_id: Optional[int], ts: float) -> None:
        if actor_id is not None:
            last_src_visual[actor_id] = ts
            src_hits_since_vis[actor_id] = 0

    buff_inst_to_def: Dict[Tuple[int, int], int] = {}
    buff_0441_total = 0
    buff_0441_by_def: Counter = Counter()
    buff_0446_total = 0
    buff_0446_by_def: Counter = Counter()
    charges_0429_total = 0
    charge_updates = defaultdict(Counter)
    charge_balances = {}

    # numeric fidelity tracking (mana res[2], HP res[0] micro-spam, turret ramp)
    mana_hero_abc_casts = 0
    hero_res2_total = 0
    hero_res0_micro_total = 0
    turret_hero_hits_all: Dict[int, List[Tuple[float, int, float]]] = defaultdict(list)
    turret_hero_hits_pair: Dict[Tuple[int, int], List[Tuple[float, float]]] = defaultdict(list)
    turret_projectiles: Dict[int, List[Tuple[float, int, int]]] = defaultdict(list)
    turret_unverified_shots = defaultdict(list)
    turret_ramps = defaultdict(TurretRamp)
    turret_evidence = TurretEvidence()
    turret_evidence.grace.update(a for a in hero_set if hero_meta[a]["template"] == GRACE_TEMPLATE)
    hero_barriers = defaultdict(list)
    barrier_balance = {}
    tony_stats = {}
    pending_tony_grants = {}
    tony_barrier_pairs = defaultdict(list)
    living_checkpoint = {}
    checkpoint_barriers = {}
    verified_barrier_losses = defaultdict(list)
    turret_nonhero_hits: Dict[int, List[float]] = defaultdict(list)
    turret_nonhero_shots: Dict[int, List[float]] = defaultdict(list)
    turret_nonhero_windups: Dict[int, List[Tuple[float, int]]] = defaultdict(list)
    turret_nonhero_releases: Dict[int, List[Tuple[float, int]]] = defaultdict(list)
    nonhero_death_times: Dict[int, List[float]] = defaultdict(list)

    # embedded items, child/pet skin_hash, and crash-buff invariants
    item_grants_total = 0
    hero_spawn_gt60_total = 0
    hero_spawn_gt60_with_items = 0
    hero_spawn_bad_items: List[dict] = []
    child_pet_spawn_total = 0
    child_pet_zero_skin: List[dict] = []
    child_only_buff_on_hero: List[dict] = []
    churn_chain_total = 0
    churn_chain_invalid_src: List[dict] = []

    # cross-match MinimapIcon leak guard (0x0432 must be preceded by 0x0430)
    hero_seen_03f3: set = set()
    hero_dead_via_0430: Dict[int, bool] = {}
    orphan_respawns_0432: List[dict] = []

    # turret rotation (0x0415 sel=0/1/2/3) & hero rapid 0x042E glide-spam tracking
    turret_0415_by_sel: Counter = Counter()
    hero_corr_last_t: Dict[int, float] = {}
    hero_rapid_042e_by_actor: Counter = Counter()

    # minion locomotion (03F9/0409/03FB), hero 0x0401 FaceDir, & jungle 0x0478 spam tracking
    minion_03f9_total = 0
    minion_0409_total = 0
    minion_03fb_total = 0
    hero_0401_total = 0
    hero_0401_by_actor: Counter = Counter()
    jungle_0478_total = 0
    jungle_0478_dup_total = 0
    jungle_0478_static_dup_total = 0
    jungle_0478_last: Dict[int, Tuple[float, int]] = {}

    def is_unowned_lane_minion(actor_id: Optional[int]) -> bool:
        return (
            actor_id is not None
            and entity_tpl.get(actor_id) in MINION_TEMPLATES
            and entity_owner.get(actor_id, 0xFFFFFFFF) in (0, 0xFFFFFFFF)
        )

    aral = AralEvidence(records, entity_tpl)


    # client dead-reckoning drift, 180° oscillation, & 0x03F9<->0x03FB stutter tracking
    # hero_sim[a] = [x, z, t_sim, dest_x, dest_z, moving, spd, last_ev_t]
    hero_sim: Dict[int, list] = {}
    hero_last_move_dir: Dict[int, Tuple[float, float, float]] = {}
    hero_last_tp_death_t: Dict[int, float] = defaultdict(lambda: -999.0)
    hero_last_dash_t: Dict[int, float] = defaultdict(lambda: -999.0)
    hero_last_03f9_t: Dict[int, float] = defaultdict(lambda: -999.0)
    hero_last_03fb_t: Dict[int, float] = defaultdict(lambda: -999.0)
    hero_last_stop_index = {}
    hero_rev_180_by_actor: Counter = Counter()
    hero_042e_err1_by_actor: Counter = Counter()
    hero_f9fb_stutter_by_actor: Counter = Counter()
    hero_042e_err1_samples: List[dict] = []

    # spurious stop-0x0409 blink & combat-child/infinite-buff cleanup tracking
    spurious_stop_0409_total = 0
    spurious_stop_0409_sub5u = 0
    spurious_stop_0409_samples: List[dict] = []
    combat_child_first_ci: Dict[int, int] = {}
    combat_child_last_ci: Dict[int, int] = {}
    combat_child_tpl: Dict[int, int] = {}
    gauntlets = GauntletWarnings(source_kind.startswith("manifest:"))
    weapon_actions = WeaponAbilityEvidence()
    destroyed_or_dead_entities: set = set()
    pv_inf_active: Dict[Tuple[int, int], set] = defaultdict(set)
    pv_inf_inst_map: Dict[Tuple[int, int], int] = {}
    inf_hero_buff_applied: Dict[Tuple[int, int], Tuple[int, float]] = {}
    inf_hero_buff_mutated: set = set()
    inf_hero_buff_cancelled: set = set()

    # 0x043C cast-cancel loop tracking (paired cast -> 0x043C within <=0.65s)
    hero_last_slot_cast_t: Dict[Tuple[int, int], float] = {}
    hero_paired_043c_times: Dict[Tuple[int, int], List[float]] = defaultdict(list)

    # Infer local actions only in queues with a known replay contract.
    standard_blitz = source_kind in {"manifest:blitz_bots_solo", "manifest:blitz_pvp_pure"}
    fold = source_kind in FOLD_MANIFESTS
    restored_positions = fold_restored_positions(records) if fold else set()
    model_pace = standard_blitz or fold or source_kind == "manifest:5v5_bots_solo"
    slow_stats = {}
    slows = defaultdict(WalkSlows)
    carried = {}
    boosts = defaultdict(AralDeparture if aral.enabled else ActionBoosts)
    forced = set()
    dash_from_walk = set()

    def on_forced_path(actor: int, ts: float, x: float, z: float, *, checkpoint: bool) -> bool:
        # A continuing 0403 must account for the checkpoint position and
        # reach its exact wire destination on the observed correction tick.
        if actor not in forced or actor not in hero_sim or not source_kind.startswith("manifest:"):
            return False
        sx, sz, start, dx, dz, moving, speed, _ = hero_sim[actor]
        if not moving or speed <= 0 or not all(map(math.isfinite, (sx, sz, dx, dz, speed, ts, start))):
            return False
        start_tick, tick = round(start * REPLAY_TICK_HZ), round(ts * REPLAY_TICK_HZ)
        if struct.pack(">ff", start, ts) != struct.pack(
            ">ff", start_tick / REPLAY_TICK_HZ, tick / REPLAY_TICK_HZ
        ):
            return False
        ticks = tick - start_tick
        distance = math.hypot(dx - sx, dz - sz)
        if not checkpoint:
            return (x, z) == (dx, dz) and abs(distance - speed * ticks / REPLAY_TICK_HZ) < 1e-4
        step = speed * ticks / REPLAY_TICK_HZ
        if not 0 <= step < distance:
            return False
        px = sx + (dx - sx) * step / distance
        pz = sz + (dz - sz) * step / distance
        if math.hypot(x - px, z - pz) < 1e-4:
            return True
        if actor not in dash_from_walk:
            return False
        # 0403 carries no origin. A preceding walk can be partway through
        # a linear speed ramp represented by its mean in 041C. Use the
        # predicted launch to identify the ray and whole-tick duration,
        # then check the exact remaining steps backwards from the wire goal.
        total_ticks = round(distance * REPLAY_TICK_HZ / speed)
        if not 0 < ticks < total_ticks:
            return False
        if abs(distance - speed * total_ticks / REPLAY_TICK_HZ) > FLAT_RAMP_MAX_DRIFT:
            return False
        remaining = speed * (total_ticks - ticks) / REPLAY_TICK_HZ
        px = dx + (sx - dx) * remaining / distance
        pz = dz + (sz - dz) * remaining / distance
        return math.hypot(x - px, z - pz) < 1e-4

    def advance_hero_sim(actor_id: int, ts: float) -> Optional[Tuple[float, float]]:
        st = hero_sim.get(actor_id)
        if st is None:
            return None
        sx, sz, t_s, dx_s, dz_s, mv_s, spd_s, _le = st
        dt_s = ts - t_s
        if dt_s > 0.0 and mv_s:
            raw_dt = dt_s
            dist_s = math.hypot(dx_s - sx, dz_s - sz)
            if actor_id in slows and actor_id not in forced:
                dt_s = slows[actor_id].seconds(t_s, ts, ms_pct.get(actor_id, 0.))
            step_s = spd_s * dt_s
            if actor_id not in forced:
                boot_dist = boost_distance(boot_passive_windows[actor_id], t_s, ts)
                if boot_dist:
                    step_s += boot_dist * (dt_s / raw_dt)
            if actor_id in boosts and actor_id not in forced:
                # libGameKindred.so ARM64 0xc774fc selects the maximum in
                # each bucket. 0xc9ef24..44 adds them before applying slows.
                boost = boosts[actor_id]
                if fold and actor_id in slows:
                    step_s += sum(
                        factor * boost.distance(start, end)
                        for start, end, factor in slows[actor_id].intervals(t_s, ts, ms_pct.get(actor_id, 0.))
                    )
                else:
                    step_s += boost.distance(t_s, ts)
            if dist_s <= step_s or dist_s < 1e-4:
                sx, sz, mv_s = dx_s, dz_s, False
            else:
                sx += (dx_s - sx) * (step_s / dist_s)
                sz += (dz_s - sz) * (step_s / dist_s)
        st[0], st[1], st[2], st[5] = sx, sz, ts, mv_s
        return (sx, sz)

    def walking_position(actor_id: int, ts: float) -> Optional[Tuple[float, float]]:
        """Where an unforced hero has walked to, without advancing the audit."""
        if actor_id not in hero_sim or actor_id in forced:
            return None
        saved = list(hero_sim[actor_id])
        try:
            return advance_hero_sim(actor_id, ts)
        finally:
            hero_sim[actor_id][:] = saved

    dismissed_chunk = None
    for record_index, (ci, t, op, body) in enumerate(records):
        if op == OP_SCENE_LOADED_DISMISS and t == chunk_start_t[ci]:
            dismissed_chunk = ci

        if aral.enabled:
            aral.observe(records, record_index)
            if op == OP_MOVE_CORR:
                aral.recover_sprint(target, records, record_index)
        if op in (OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_ACTOR_RESPAWN) and len(body) >= 4:
            barrier_balance.pop(struct.unpack_from(">I", body)[0], None)
            joule.cancel(struct.unpack_from(">I", body)[0])
            weapon_actions.reset(struct.unpack_from(">I", body)[0])
        if op in (OP_ORBIT_START, OP_ORBIT_END) and len(body) >= 4:
            actor = struct.unpack_from(">I", body)[0]
            if op == OP_ORBIT_START and entity_tpl.get(actor) == IDRIS_TEMPLATE:
                weapon_actions.attached(actor, t, body, hero_set)
            elif op == OP_ORBIT_END:
                weapon_actions.detached(actor)
        if op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION) and len(body) >= 8:
            handle = struct.unpack_from(">II", body)
            if pair := burn_handles.pop(handle, None):
                if burn_deadlines.get(pair, (None,))[0] == handle:
                    burn_deadlines.pop(pair)
        if checkpoint_barriers:
            if op == OP_ACTOR_DEATH and len(body) >= 4:
                checkpoint_barriers.pop(struct.unpack_from(">I", body)[0], None)
            elif op in (OP_MOD_BUFF_DURATION, OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and len(body) >= 8:
                actor, instance = struct.unpack_from(">II", body)
                if actor in checkpoint_barriers and checkpoint_barriers[actor][0] == instance:
                    del checkpoint_barriers[actor]
        if op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and len(body) >= 8:
            actor, instance = struct.unpack_from(">II", body)
            if actor in turret_ramps:
                turret_ramps[actor].end(t, instance)
        if river.active and op == OP_ACTOR_DEATH and len(body) >= 4:
            river.end(struct.unpack_from(">I", body)[0], t)
        if river.active and op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and len(body) >= 8:
            actor, instance = struct.unpack_from(">II", body)
            river.end(actor, t, instance)
        if action_speed_active and op == OP_ACTOR_DEATH and len(body) >= 4:
            victim = struct.unpack_from(">I", body)[0]
            for key in [key for key in action_speed_active if key[0] == victim]:
                window = action_speed_active.pop(key)
                window[1] = min(window[1], t)
        if action_speed_active and op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and len(body) >= 8:
            key = struct.unpack_from(">II", body)
            window = action_speed_active.pop(key, None)
            if window is not None:
                window[1] = min(window[1], t)
        if boot_passive_active and rise_scene_chunks and op == OP_ACTOR_DEATH and len(body) >= 4:
            victim = struct.unpack_from(">I", body)[0]
            for key in [
                key for key in boot_passive_active
                if key[0] == victim and buff_inst_to_def.get(key) in DEATH_CLEAR_INVENTORY_DEFS
            ]:
                window = boot_passive_active.pop(key)
                window[1] = min(window[1], t)
        if boot_passive_active and op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and len(body) >= 8:
            key = struct.unpack_from(">II", body)
            window = boot_passive_active.pop(key, None)
            if window is not None:
                window[1] = min(window[1], t)
        if pending_tony_grants and op in (OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_ACTOR_RESPAWN) and len(body) >= 4:
            pending_tony_grants.pop(struct.unpack_from(">I", body)[0], None)
        if op == OP_LEVEL_UP and len(body) >= 8 and struct.unpack_from(">I", body, 4)[0] == 1:
            turret_evidence.levels[struct.unpack_from(">I", body)[0]].append(t)
        if op in (OP_ACTOR_DEATH, OP_ACTOR_RESPAWN) and len(body) >= 4:
            turret_evidence.invalidated[struct.unpack_from(">I", body)[0]].append(t)

        if (turret_evidence.guard_instances and len(body) >= 8
                and op in (OP_MOD_BUFF_DURATION, OP_CANCEL_BUFF, OP_TIMEOUT_BUFF)):
            guard = turret_evidence.guard_instances.pop(struct.unpack_from(">II", body), None)
            if guard is not None:
                guard[1] = min(guard[1], t)
        if (pending_tony_grants and op in (OP_MOD_BUFF_DURATION, OP_CANCEL_BUFF, OP_TIMEOUT_BUFF)
                and len(body) >= 8):
            actor, instance = struct.unpack_from(">II", body)
            if actor in pending_tony_grants and pending_tony_grants[actor].instance == instance:
                del pending_tony_grants[actor]
        if model_pace:
            if op == OP_HERO_SPAWN and len(body) > HERO_SLOT_OFFSET:
                actor = struct.unpack_from(">I", body, HERO_ACTOR_OFFSET)[0]
                stats = SlowStats(body)
                # Masked roster declarations omit ranks and equipment.
                if stats.a or stats.b or actor not in slow_stats:
                    slow_stats[actor] = stats
            elif op == OP_MOD_ATTR and len(body) >= 15 and body[12] in (MAX_HEALTH, WEAPON_POWER):
                actor = struct.unpack_from(">I", body)[0]
                if actor in slow_stats:
                    slow_stats[actor].update(body)
            elif op == OP_PLAY_TGT_ABILITY and len(body) >= 9:
                source, actor, selector = struct.unpack_from(">IIB", body)
                if (selector == CRYSTAL_ATTACK_SELECTOR and actor in hero_set
                        and entity_tpl.get(source) in VAIN_CRYSTALS):
                    if actor not in forced:
                        advance_hero_sim(actor, t)
                    slows[actor].crystal_until = t + CRYSTAL_SLOW_SECONDS
            elif op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED) and len(body) >= BUFF_PREFIX.size:
                actor, source, duration, instance, definition = TIMED_BUFF.unpack_from(body)
                if actor in hero_set and source in slow_stats and instance:
                    strength = slow_stats[source].strength(definition, body, entity_tpl[source], duration)
                    if strength is not None and 0 < strength < 1:
                        # Mortar's extended operand already includes resistance.
                        if definition != BARON_MORTAR:
                            if entity_tpl.get(actor) == PHINN_TEMPLATE:
                                strength = min(0.4, strength / 2)
                            else:
                                strength = max(0.05, min(strength, 0.85))
                        if actor not in forced:
                            advance_hero_sim(actor, t)
                        slows[actor].apply(instance, t, duration, strength)
                    elif (definition == GRUMPJAW_EATEN and entity_tpl.get(source) == GRUMPJAW_TEMPLATE
                          and 0 < duration <= 3):
                        carried[actor] = source, instance, t + duration
            elif op in (OP_MOD_BUFF_DURATION, OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and len(body) >= 8:
                actor, instance = struct.unpack_from(">II", body)
                if actor in slows and instance in slows[actor].active:
                    if actor not in forced:
                        advance_hero_sim(actor, t)
                    _, strength = slows[actor].active.pop(instance)
                    if op == OP_MOD_BUFF_DURATION and len(body) >= 12:
                        slows[actor].apply(instance, t, struct.unpack_from(">f", body, 8)[0], strength)
                if actor in carried and carried[actor][1] == instance:
                    carrier, _, _ = carried.pop(actor)
                    if op == OP_MOD_BUFF_DURATION and len(body) >= 12:
                        remaining = struct.unpack_from(">f", body, 8)[0]
                        if 0 < remaining <= 3:
                            carried[actor] = carrier, instance, t + remaining
            elif op in (OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_ACTOR_RESPAWN) and len(body) >= 4:
                actor = struct.unpack_from(">I", body)[0]
                if actor in slows and actor not in forced:
                    advance_hero_sim(actor, t)
                slows.pop(actor, None)
                carried = {a: row for a, row in carried.items() if a != actor and row[0] != actor}
        if standard_blitz or fold or aral.enabled:
            if op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED) and len(body) >= TIMED_BUFF.size:
                actor, source, duration, instance, definition = TIMED_BUFF.unpack_from(body)
                known_boost = definition in ActionBoosts.DECAY or definition in ActionBoosts.SPRINT
                if aral.enabled:
                    known_boost = (definition in AralDeparture.DECAY and source == actor and instance
                                   and 0 < duration <= AralDeparture.DECAY[definition][1]
                                   and ((op == OP_APPLY_BUFF_COMPACT and aral_grant(body) is not None)
                                        or (op == OP_APPLY_BUFF_EXTENDED and t == 0 and not ci
                                            and definition == ActionBoosts.MATCH_START
                                            and duration == ARAL_PLATFORM_SECONDS
                                            and body[ARAL_GRANT.size:] == ARAL_PLATFORM_CONTROLLER)))
                    if definition == WAR_TREADS_SPEED:
                        known_boost = aral.owner_war_treads(records, record_index)
                if definition == ActionBoosts.PURSUIT:
                    known_boost = fold and source == actor and entity_tpl.get(actor) == CATHERINE_TEMPLATE
                if known_boost and actor in hero_set:
                    if actor not in forced:
                        advance_hero_sim(actor, t)
                    boosts[actor].apply(instance, definition, t, duration)
            elif (
                op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION)
                and len(body) >= 8
            ):
                actor, instance = struct.unpack_from(">II", body)
                if actor in boosts and instance in boosts[actor].active:
                    if actor not in forced:
                        advance_hero_sim(actor, t)
                    if op == OP_MOD_BUFF_DURATION and len(body) >= 12:
                        definition = boosts[actor].active[instance][0]
                        boosts[actor].apply(
                            instance,
                            definition,
                            t,
                            struct.unpack_from(">f", body, 8)[0],
                        )
                    elif op != OP_MOD_BUFF_DURATION:
                        if op != OP_CANCEL_BUFF or instance not in boosts[actor].released:
                            boosts[actor].active.pop(instance)
                        boosts[actor].released.discard(instance)
            elif op == OP_ACTOR_DEATH and len(body) >= 4:
                actor = struct.unpack_from(">I", body)[0]
                advance_hero_sim(actor, t)
                boosts.pop(actor, None)
                forced.discard(actor)
        if op == OP_HERO_SPAWN and len(body) >= 746:
            a = struct.unpack_from(">I", body, 8)[0]
            x, _y, z = struct.unpack_from(">3f", body, 18)
            mb, mf, mp = struct.unpack_from(">3f", body, HERO_MOVE_SPEED_OFFSET)
            dyn_slot_to_actor[body[745]] = a
            level = struct.unpack_from(">f", body, HERO_LEVEL_OFFSET)[0]
            restored = struct.unpack_from(">f", body, HERO_BARRIER_OFFSET)[0]
            barrier_balance[a] = restored
            if restored > 0:
                hero_barriers[a].append((t, restored))
            checkpoint_barriers.pop(a, None)
            pending_tony_grants.pop(a, None)
            if entity_tpl.get(a) == TONY_TEMPLATE:
                bonus_hp = struct.unpack_from(">f", body, HERO_BONUS_HP_OFFSET)[0]
                tony_stats[a] = (t, level, bonus_hp)
            death_state_03f3 = struct.unpack_from(">I", body, HERO_DEATH_STATE_OFFSET)[0]

            # Both Room::tick_inner and offline recording capture the local
            # keyframe before stepping its labelled tick. Timestamp the sample
            # on that previous f32 tick at either end of a walk segment.
            checkpoint = (
                source_kind.startswith("manifest:") and ci > 0 and a in hero_seen_03f3
                and t == chunk_start_t[ci] and t > 0 and t % REPLAY_CHUNK_SECONDS == 0
            )
            sample_t = tick_start(t) if checkpoint else t
            armor = struct.unpack_from(">3f", body, HERO_ARMOR_OFFSET)
            shield = struct.unpack_from(">3f", body, HERO_SHIELD_OFFSET)
            turret_evidence.armor[a].append((sample_t, level, *armor))

            if armor[2] == shield[2] == 0 and min(armor[:2] + shield[:2]) >= 0:
                turret_evidence.lane_defenses[a].append(
                    (sample_t, entity_tpl[a], sum(armor[:2]), sum(shield[:2]))
                )
            if checkpoint:
                checkpoint_samples.add((a, sample_t))
            if checkpoint and death_state_03f3 == 0:
                living_checkpoint[a] = (ci, t)
            else:
                living_checkpoint.pop(a, None)
            continuing_dash = (
                checkpoint and death_state_03f3 == 0
                and on_forced_path(a, sample_t, x, z, checkpoint=True)
            )
            masked = checkpoint and (
                record_index in restored_positions
                or (aral.masked_spawn(body) and not aral.restored_walk(records, record_index, moves[a]))
            )
            if not continuing_dash and not masked:
                forced.discard(a)
            ms_base[a], ms_flat[a], ms_pct[a] = mb, mf, mp
            cur_eff = eff_ms(a)
            ms_timeline[a].append((sample_t, cur_eff))
            if cur_eff > max_stat18_eff:
                max_stat18_eff = cur_eff
                max_stat18_actor = a
            if not masked:
                update_known_pos(a, t, x, z, "03F3")
                auth_pts[a].append((sample_t, x, z, "03F3", cur_eff))
                if a not in hero_sim:
                    hero_sim[a] = [x, z, t, x, z, False, cur_eff, t]
                else:
                    hero_sim[a][0], hero_sim[a][1], hero_sim[a][2] = x, z, sample_t
                    if not continuing_dash:
                        hero_sim[a][6], hero_sim[a][7] = cur_eff, t
            if a not in hero_seen_03f3:
                hero_seen_03f3.add(a)
                hero_dead_via_0430[a] = False
            elif death_state_03f3 == 0:
                hero_dead_via_0430[a] = False
            # Validate 0x03F3 embedded item table (+350 item_count, +354 ids, +394 handles, +434 stacks)
            icnt = struct.unpack_from(">I", body, 350)[0]
            if t > 60.0:
                hero_spawn_gt60_total += 1
                if icnt > 0:
                    hero_spawn_gt60_with_items += 1
            if icnt > 10:
                hero_spawn_bad_items.append({
                    "t": round(t, 2),
                    "actor": a,
                    "reason": f"item_count={icnt}>10",
                })
            elif icnt > 0:
                iids = struct.unpack_from(">10I", body, 354)[:icnt]
                ihs = struct.unpack_from(">10I", body, 394)[:icnt]
                ists = struct.unpack_from(">10I", body, 434)[:icnt]
                if len(set(ihs)) != icnt:
                    hero_spawn_bad_items.append({
                        "t": round(t, 2),
                        "actor": a,
                        "reason": f"duplicate_handles={list(ihs)}",
                    })
                for k_slot in range(icnt):
                    if iids[k_slot] == 0 or ihs[k_slot] == 0 or ists[k_slot] < 1:
                        hero_spawn_bad_items.append({
                            "t": round(t, 2),
                            "actor": a,
                            "reason": f"slot={k_slot} id={iids[k_slot]} h={ihs[k_slot]} stacks={ists[k_slot]}",
                        })
        elif op == OP_ENTITY_SPAWN and len(body) >= 117:
            tpl_e = struct.unpack_from(">I", body, 0)[0] & 0xFFFF
            skin_e = struct.unpack_from(">I", body, 4)[0]
            a = struct.unpack_from(">I", body, 8)[0]
            dyn_slot_to_actor[body[116]] = a
            owner = struct.unpack_from(">I", body, 112)[0]

            if tpl_e in COMBAT_CHILD_AND_PET_TEMPLATES:
                child_pet_spawn_total += 1
                gauntlets.spawn(records, record_index, a, tpl_e, owner, entity_tpl.get(owner))
                if a not in combat_child_first_ci:
                    combat_child_first_ci[a] = ci
                    combat_child_tpl[a] = tpl_e
                combat_child_last_ci[a] = ci
                if skin_e == 0:
                    child_pet_zero_skin.append({
                        "t": round(t, 2),
                        "actor": a,
                        "template": tpl_e,
                        "owner": owner,
                    })
            if owner in hero_set:
                mark_src_visual(owner, t)
                hero_child_or_zone_t[owner].append(t)
        elif op == OP_ITEM_GRANT and len(body) >= 12:
            item_grants_total += 1
        elif op == OP_MOD_ATTR and len(body) >= 15:
            a = struct.unpack_from(">I", body, 0)[0]
            if (a in turret_ramps and body[12] in TURRET_DAMAGE_MODIFIERS
                    and body[4:8] == bytes.fromhex("ffffffff") and body[13:15] == bytes((1, 0))
                    and struct.unpack_from(">f", body, 8)[0] < 0):
                turret_ramps[a].end(t)
            if entity_tpl.get(a) in TURRET_TEMPLATES and body[12] == WEAPON_POWER:
                tick = simulation_tick(t)
                if tick is not None and body[4:8] == bytes.fromhex("ffffffff") and body[13:15] == bytes((1, 0)):
                    turret_evidence.weapon_changes[a].append((tick, struct.unpack_from(">f", body, 8)[0]))
            if body[12] in (7, 40):
                turret_evidence.invalidated[a].append(t)
            if a in tony_stats and body[12] in (0, 40) and t > tony_stats[a][0]:
                del tony_stats[a]  # HP or level changed since the last declaration.
                pending_tony_grants.pop(a, None)
            if body[12] == 18:
                val = struct.unpack_from(">f", body, 8)[0]
                lyr, sm = body[13], body[14]
                if a in hero_set:
                    # Do not move the start of a forced segment to an intervening
                    # stat update. The landing check uses whole ticks from the
                    # checkpoint. Subtracting rounded f32 timestamps loses them.
                    if a not in forced:

                        advance_hero_sim(a, t)
                    hero_ms18_total += 1
                    if sm != 0:
                        hero_ms18_set1 += 1
                    if lyr == 0:
                        ms_base[a] = val if sm else ms_base.get(a, 0.0) + val
                    elif lyr == 1:
                        ms_flat[a] = val if sm else ms_flat.get(a, 0.0) + val
                    elif lyr == 2:
                        ms_pct[a] = val if sm else ms_pct.get(a, 0.0) + val
                    cur_eff = eff_ms(a)
                    # A StatBlock update changes future walking speed. An
                    # active 0x0403 still has its own explicit speed.
                    if a in hero_sim and a not in forced:
                        hero_sim[a][6] = cur_eff
                    ms_timeline[a].append((t, cur_eff))
                    if cur_eff > max_stat18_eff:
                        max_stat18_eff = cur_eff
                        max_stat18_actor = a
                else:
                    if sm != 0 and abs(val) < 1e-4:
                        minion_ms18_set1_zero += 1
        elif op in CAST_SELECTORS and len(body) > CAST_SELECTORS[op]:
            a = aral_actor(body)
            sel = body[CAST_SELECTORS[op]]
            mark_src_visual(a, t)
            targeted = op == OP_PLAY_TGT_ABILITY
            if targeted:
                tgt_ab = struct.unpack_from(">I", body, 4)[0]
                if (fold and a in boosts and entity_tpl.get(a) == CATHERINE_TEMPLATE
                        and sel == ActionBoosts.PURSUIT_ATTACK and tgt_ab in entity_tpl and tgt_ab != a):
                    boosts[a].release_pursuit(t)
                if entity_tpl.get(a) in TURRET_TEMPLATES:
                    turret_0415_by_sel[sel] += 1
                    if sel == 0 and tgt_ab in hero_set and (tick := simulation_tick(t)) is not None:
                        turret_evidence.windups[a][tick] = tgt_ab
                    if sel == 0 and tgt_ab not in hero_set:
                        turret_nonhero_windups[a].append((t, tgt_ab))
            if a in hero_set:
                if targeted:
                    if sel >= 3:
                        aa_0415_ticks.add((ci, round(t, 4), a, tgt_ab))
                    if sel <= 2:
                        hero_tgt_abc_casts[a].append(t)
                else:
                    if entity_tpl[a] == JouleBeam.TEMPLATE:
                        joule.point(a, t, body, paid_release=aral.enabled and joule.paid_release(records, record_index))
                    if entity_tpl[a] == SKYE_TEMPLATE and sel == 0:
                        barrage.active[a] = t
                    piercing.cast(a, t, sel)
                    if sel <= 1:
                        hero_pt_ab_casts[a].append(t)
                if not targeted or sel <= 5:
                    ability_casts[a].append(t)
                if sel <= 5:
                    hero_last_slot_cast_t[a, sel] = t
                if sel <= 3:
                    hero_abc_cast_times[a, sel].append(t)
                if sel <= 2:
                    hero_all_abc_casts[a].append(t)
                    if hero_max_energy.get(a, 0.0) > 1.0:
                        mana_hero_abc_casts += 1
                    tm = hero_meta[a]["team"]
                    team_abc_casts_total[tm] += 1
                    if a not in hero_dead_since or (t - hero_dead_since[a]) <= 0.2:
                        team_abc_casts_alive[tm] += 1
                if a in hero_dead_since and (t - hero_dead_since[a]) > 0.2:
                    dead_hero_casts.append({
                        "actor": a,
                        "hero": hero_meta[a]["name"],
                        "t": round(t, 3),
                        "dt_since_death": round(t - hero_dead_since[a], 2),
                        "op": f"0x{op:04X}",
                        "sel": sel,
                    })
                    dead_hero_acted_after_death.add((a, hero_dead_since[a]))
        elif op == OP_MOVE_TO and len(body) >= 9:
            a = dyn_slot_to_actor.get(body[0], slot_to_actor.get(body[0]))
            if a in hero_set:
                x, z = struct.unpack_from(">2f", body, 1)
                moves[a].append((t, op, x, z))
                pos_s = advance_hero_sim(a, t)
                forced.discard(a)
                if pos_s is not None:
                    vx_s, vz_s = x - pos_s[0], z - pos_s[1]
                    dlen_s = math.hypot(vx_s, vz_s)
                    if dlen_s >= 0.25:
                        ux_s, uz_s = vx_s / dlen_s, vz_s / dlen_s
                        prev_d = hero_last_move_dir.get(a)
                        if (
                            prev_d is not None
                            and 0.0 < (t - prev_d[0]) <= 0.60
                            and (ux_s * prev_d[1] + uz_s * prev_d[2]) < -0.5
                            and (t - hero_last_tp_death_t[a]) > 0.60
                            and (t - hero_last_dash_t[a]) > 0.60
                        ):
                            hero_rev_180_by_actor[a] += 1
                        hero_last_move_dir[a] = (t, ux_s, uz_s)
                    hero_sim[a][3], hero_sim[a][4], hero_sim[a][5] = x, z, True
                    hero_sim[a][6], hero_sim[a][7] = eff_ms(a), t
        elif op == OP_SRV_MOVE and len(body) >= 14:
            a = dyn_slot_to_actor.get(body[0], slot_to_actor.get(body[0]))
            if a in hero_set:
                x, _y, z = struct.unpack_from(">3f", body, 1)
                moves[a].append((t, op, x, z))
                pos_s = advance_hero_sim(a, t)
                forced.discard(a)
                if pos_s is not None:
                    vx_s, vz_s = x - pos_s[0], z - pos_s[1]
                    dlen_s = math.hypot(vx_s, vz_s)
                    if dlen_s >= 0.25:
                        ux_s, uz_s = vx_s / dlen_s, vz_s / dlen_s
                        prev_d = hero_last_move_dir.get(a)
                        if (
                            prev_d is not None
                            and 0.0 < (t - prev_d[0]) <= 0.60
                            and (ux_s * prev_d[1] + uz_s * prev_d[2]) < -0.5
                            and (t - hero_last_tp_death_t[a]) > 0.60
                            and (t - hero_last_dash_t[a]) > 0.60
                        ):
                            hero_rev_180_by_actor[a] += 1
                        hero_last_move_dir[a] = (t, ux_s, uz_s)
                    hero_sim[a][3], hero_sim[a][4], hero_sim[a][5] = x, z, True
                    hero_sim[a][6], hero_sim[a][7] = eff_ms(a), t
                if (0.0 < (t - hero_last_03fb_t[a]) <= 0.20
                        and not (fold and entity_tpl.get(a) == REIM_TEMPLATE
                                 and spire_resume(records, record_index, a, hero_last_stop_index.get(a)))):
                    hero_f9fb_stutter_by_actor[a] += 1
                hero_last_03f9_t[a] = t
            elif is_unowned_lane_minion(a):
                minion_03f9_total += 1
        elif op == OP_MOVE_AND_FACE and len(body) >= 20:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set:
                x, _y, z = struct.unpack_from(">3f", body, 8)
                advance_hero_sim(a, t)
                forced.discard(a)
                if a in hero_sim:
                    hero_sim[a][3], hero_sim[a][4], hero_sim[a][5] = x, z, True
                    hero_sim[a][6], hero_sim[a][7] = eff_ms(a), t
        elif op == OP_STOP_ACTOR and len(body) >= 17:
            stop_total += 1
            a = struct.unpack_from(">I", body, 0)[0]
            x, _y, z = struct.unpack_from(">3f", body, 4)
            flg = body[16]
            if flg != 0:
                stop_nonzero_flag += 1
            stop_per_tick_actor[(ci, round(t, 4), a)] += 1
            if a in hero_set:
                stop_hero_per_tick_actor[(ci, round(t, 4), a)] += 1
                forced.discard(a)
                update_known_pos(a, t, x, z, "03FB")
                carried_stop = aral.enabled and aral.devour_arrival(records, record_index, last_known_pos)
                auth_pts[a].append((t, x, z, "03FB carried" if carried_stop else "03FB", eff_ms(a)))
                hero_sim[a] = [x, z, t, x, z, False, eff_ms(a), t]
                if 0.0 < (t - hero_last_03f9_t[a]) <= 0.20 and not aral.attack_stop(
                        records, record_index, blitz=standard_blitz, rise=ci in rise_scene_chunks):
                    hero_f9fb_stutter_by_actor[a] += 1
                hero_last_03fb_t[a] = t
                hero_last_stop_index[a] = record_index
            elif is_unowned_lane_minion(a):
                minion_03fb_total += 1
        elif op == OP_FACE_DIR and len(body) >= 4:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set:
                hero_0401_total += 1
                hero_0401_by_actor[a] += 1
        elif op == OP_TELEPORT_TO and len(body) >= 17:
            a = struct.unpack_from(">I", body, 0)[0]
            x, _y, z = struct.unpack_from(">3f", body, 4)
            if a in hero_set:
                pred_tp = advance_hero_sim(a, t)
                pred_tp_err = (
                    math.hypot(x - pred_tp[0], z - pred_tp[1]) if pred_tp is not None else 999.0
                )
                has_same_tick_stop = (ci, round(t, 4)) in p1_stop_ticks[a]
                near_aoi = (t - p1_first_spawn_t.get(a, -999.0)) <= 0.5 or any(
                    0.0 <= t - vt <= 0.5 for vt in p1_vis_gain_times[a]
                )
                near_respawn = any(abs(t - rt) <= 1.0 for rt in p1_respawn_times[a])
                near_cast = any(-0.05 <= t - ct <= 0.55 for ct in p1_cast_times[a])
                is_recall = abs(x) > 60.0 and any(
                    0.0 <= t - wt <= 10.0 for wt in p1_recall_times[a]
                )
                if has_same_tick_stop and not (near_aoi or near_respawn or near_cast or is_recall):
                    spurious_stop_0409_total += 1
                    if pred_tp_err <= 5.0 or a == player_actor:
                        spurious_stop_0409_sub5u += 1
                    if len(spurious_stop_0409_samples) < 8:
                        spurious_stop_0409_samples.append({
                            "t": round(t, 2),
                            "actor": a,
                            "hero": hero_meta[a]["name"],
                            "pred_err": round(pred_tp_err, 2),
                            "pos": [round(x, 2), round(z, 2)],
                        })
                specials[a].append((t, op))
                forced.discard(a)
                update_known_pos(a, t, x, z, "0409")
                hero_sim[a] = [x, z, t, x, z, False, eff_ms(a), t]
                hero_last_tp_death_t[a] = t
            else:
                minion_corr_hist.pop(a, None)
                if is_unowned_lane_minion(a):
                    minion_0409_total += 1
        elif op in (OP_DESTROY_ENTITY, OP_ACTOR_DEAD) and len(body) >= 4:
            dead_id = struct.unpack_from(">I", body, 0)[0]
            destroyed_or_dead_entities.add(dead_id)

            if op == OP_DESTROY_ENTITY and dead_id not in hero_set:
                nonhero_death_times[dead_id].append(t)
        elif op in (OP_AUTO_MOVE, OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_ITEM_ACTIVATED) and len(body) >= 4:
            a = struct.unpack_from(">I", body, 0)[0]
            if op == OP_ACTOR_DEATH:
                destroyed_or_dead_entities.add(a)

                if a not in hero_set:
                    nonhero_death_times[a].append(t)
            if a in hero_set:
                specials[a].append((t, op))
                if op == OP_AUTO_MOVE and len(body) >= 20:
                    if entity_tpl.get(a) == AMAEL_TEMPLATE:
                        weapon_actions.dash(records, record_index, a, dyn_slot_to_actor)
                    advance_hero_sim(a, t)
                    if a in hero_sim and hero_sim[a][5] and a not in forced:
                        dash_from_walk.add(a)
                    else:
                        dash_from_walk.discard(a)
                    forced.add(a)
                    dspd, dx_m, _dy_m, dz_m = struct.unpack_from(">4f", body, 4)
                    if a in hero_sim:
                        hero_sim[a][3], hero_sim[a][4], hero_sim[a][5] = dx_m, dz_m, True
                        hero_sim[a][6], hero_sim[a][7] = max(dspd, 1.0), t
                    hero_last_dash_t[a] = t
                elif op == OP_ACTOR_DEATH:
                    forced.discard(a)
                    hero_dead_since[a] = t
                    hero_death_times[a].append(t)
                    hero_dead_via_0430[a] = True
                    hero_last_tp_death_t[a] = t
                elif op == OP_ACTOR_RESPAWN:
                    forced.discard(a)
                    if not hero_dead_via_0430.get(a, False):
                        orphan_respawns_0432.append({
                            "chunk": ci,
                            "t": round(t, 2),
                            "actor": a,
                            "hero": hero_meta[a]["name"],
                            "team": hero_meta[a]["team"],
                        })
                    for pair in [key for key in pulse_ticks if a in key]:
                        del pulse_ticks[pair]
                    hero_dead_via_0430[a] = False
                    hero_dead_since.pop(a, None)
                    hero_respawn_times_map[a].append(t)
                    respawn_times[a].append(t)
                    hero_last_tp_death_t[a] = t
                    if len(body) >= 16:
                        rx, _ry, rz = struct.unpack_from(">3f", body, 4)
                        hero_sim[a] = [rx, rz, t, rx, rz, False, eff_ms(a), t]
            elif op == OP_AUTO_MOVE:
                minion_corr_hist.pop(a, None)
                minion_forced_t[a] = t
        elif op == OP_RESPAWN_TIMER and len(body) >= 8:
            a, sec = struct.unpack_from(">If", body, 0)
            if a in hero_set and math.isfinite(sec) and sec > 0.0:
                hero_respawn_timers[a].append((t, sec))
        elif op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED) and len(body) >= 16:
            tgt, src, dur_b, inst, df = struct.unpack_from(">IIHIH", body, 0)

            if df == BURN_GRANT and inst and src in hero_set and tgt != src:
                duration = struct.unpack_from(">e", body, 8)[0]
                # A seek repeats the remaining duration. Only a live contact
                # directly followed by its timed grant can extend the clock.
                if duration == DEAD_HERO_HIT_WINDOW and record_index:
                    chunk, at, code, hit = records[record_index - 1]
                    death = hero_dead_since.get(src)
                    if ((chunk, at, code) == (ci, t, OP_HEALTH_IMPACT)
                            and len(hit) >= 16 and hit[:8] == body[:8]
                            and hit[12:16] == b"\x00\x0a\x01\x00"
                            and -math.inf < struct.unpack_from(">f", hit, 8)[0] < 0
                            and (death is None or t - death <= DEAD_HERO_HIT_WINDOW)
                            and (tick := simulation_tick(t)) is not None):
                        burn_handles[tgt, inst] = src, tgt
                        burn_deadlines[src, tgt] = (tgt, inst), tick + round(duration * REPLAY_TICK_HZ)
            # Bright Bulwark tests the next step before moving the hero.
            # Its half-second interruption leaves the prior step in place.
            if (aral.enabled and op == OP_APPLY_BUFF_COMPACT and tgt == src and inst
                    and df == ARAL_DISPLACEMENT_INTERRUPTION and dur_b == 0x3800
                    and tgt in forced and tgt in hero_sim and aral_grant(body)
                    and not aral.kick_replaces_dash(records, record_index)
                    and aral.checkpoint != (ci, t) and simulation_tick(t) is not None):
                advance_hero_sim(tgt, max(hero_sim[tgt][2], tick_start(t)))
                forced.discard(tgt)
                aral.slides.pop(tgt, None)
                hero_sim[tgt][2] = t
                hero_sim[tgt][5] = False
                hero_sim[tgt][6] = eff_ms(tgt)

            if df == TURRET_DAMAGE_AMP and src == tgt and (
                    entity_tpl.get(tgt) in RISE_TURRET_TEMPLATES or (
                        aral.enabled and entity_tpl.get(tgt) in TURRET_TEMPLATES and not aral.checkpoint
                        and aral_turret_amp(records, record_index, hero_set, turret_ramps.get(tgt)))):
                duration = struct.unpack_from(">e", body, 8)[0]
                if 0 < duration <= TURRET_AMP_SECONDS:
                    turret_ramps[tgt].apply(t, inst, duration)
            if ci in rise_scene_chunks and tgt in hero_set and df in (186, 187, 188):
                river.apply(t, op, body)
            buff_inst_to_def[(tgt, inst)] = df
            is_chunk_kf_buff = ci > 0 and (t - chunk_start_t[ci]) <= 0.25

            if not is_chunk_kf_buff and op == OP_APPLY_BUFF_COMPACT:
                piercing.marker(src, tgt, t, df)
            if (not is_chunk_kf_buff and op == OP_APPLY_BUFF_COMPACT
                    and df == FORWARD_BARRAGE_HIT and dur_b == FORWARD_BARRAGE_HIT_DURATION
                    and body[16:] in (b"", bytes(6))):
                previous = records[record_index - 1] if record_index else None
                barrage.contact(src, tgt, t, inst, previous, ci)
            if df == GRACE_GUARD_OMNI and src in turret_evidence.grace and not is_chunk_kf_buff:
                duration = struct.unpack_from(">e", body, 8)[0]
                if src == tgt and duration == 3.:
                    guard = [t, t + duration]
                    turret_evidence.guards[tgt].append(guard)
                    turret_evidence.guard_instances[(tgt, inst)] = guard

            if df == HERO_BARRIER:
                if tgt in pending_tony_grants and (src != tgt or pending_tony_grants[tgt].granted != t):
                    del pending_tony_grants[tgt]
                checkpoint_barriers.pop(tgt, None)
                # Long-lived barriers can go many seconds without a change.
                # Only accept an explicit balance, living hero declaration
                # and remaining lifetime from the very same seek checkpoint.
                if (op == OP_APPLY_BUFF_EXTENDED and src == tgt
                        and living_checkpoint.get(tgt) == (ci, t)
                        and hero_barriers.get(tgt) and hero_barriers[tgt][-1][0] == t):
                    duration = struct.unpack_from(">e", body, 8)[0]
                    amount = hero_barriers[tgt][-1][1]
                    if math.isfinite(duration) and duration > 0 and amount > 0:
                        checkpoint_barriers[tgt] = (inst, t, t + duration, amount)
            if tgt in hero_set and not is_chunk_kf_buff:
                dur_h = struct.unpack(">e", struct.pack(">H", dur_b))[0]
                if df == TONY_PERK_BARRIER and tgt == src and dur_h == 2.0 and tgt in tony_stats:
                    declared, level, bonus_hp = tony_stats[tgt]
                    if (0 <= t - declared <= REPLAY_CHUNK_SECONDS and level.is_integer()
                            and 1 <= level <= 12 and math.isfinite(bonus_hp) and bonus_hp >= 0):
                        # Tony's passive grants a 2s barrier. Sometimes the first
                        # resource sync already reflects a hit absorbed in full.
                        amount = 60.0 + 22.0 * (level - 1) + 0.2 * bonus_hp
                        pending_tony_grants[tgt] = TonyBarrier(inst, t, amount)
                if not math.isfinite(dur_h) or dur_h <= 0.0:
                    inf_hero_buff_applied[(tgt, inst)] = (df, t)
                    if df in PERSISTENT_VISUAL_BUFF_DEFS and t < t_max - 10.0:
                        pv_inf_active[(tgt, df)].add(inst)
                        pv_inf_inst_map[(tgt, inst)] = df
            if player_actor is not None and tgt == player_actor and df not in VISIBILITY_BUFF_DEFS:
                debuff_dur = struct.unpack(">e", struct.pack(">H", dur_b))[0]
                if not math.isfinite(debuff_dur) or debuff_dur <= 0.0:
                    debuff_dur = 10.0
                else:
                    debuff_dur = min(debuff_dur, 60.0)
                src_debuff_on_player_until[src] = max(
                    src_debuff_on_player_until[src], t + debuff_dur
                )
            if df == 422 and src in hero_set:
                debuff_dur = struct.unpack(">e", struct.pack(">H", dur_b))[0]
                if not math.isfinite(debuff_dur) or debuff_dur <= 0.0:
                    debuff_dur = 3.0
                summon_debuff_windows[(src, tgt)].append((t - 0.10, t + min(debuff_dur, 10.0)))
            if df in CHILD_ONLY_CRASH_BUFF_DEFS and tgt in hero_set:
                child_only_buff_on_hero.append({
                    "t": round(t, 2),
                    "target": tgt,
                    "hero": hero_meta[tgt]["name"],
                    "source": src,
                    "def": df,
                })
            if df in CHURNWALKER_CHAIN_BUFF_DEFS:
                churn_chain_total += 1
                if src == 0 or src not in hero_set:
                    churn_chain_invalid_src.append({
                        "t": round(t, 2),
                        "target": tgt,
                        "source": src,
                        "def": df,
                    })
            if tgt in hero_set and df in SPAWN_SPEED_BUFF_DEFS:
                spawn_boost_times[tgt].append(t)
            if tgt in hero_set and df in BOOT_PASSIVE_SPEED_BUFF_DEFS:
                speed = BOOT_PASSIVE_SPEED_BUFF_DEFS[df]
                previous = boot_passive_active.get((tgt, inst))
                if previous is not None:
                    previous[1] = min(previous[1], t)
                window = [t, float("inf"), speed]
                boot_passive_windows[tgt].append(window)
                boot_passive_active[tgt, inst] = window
            if tgt in hero_set and df in BOOT_SPRINT_BUFF_DEFS:
                boot_sprint_times[tgt].append(t)
            if tgt in hero_set and df in LOCAL_ACTION_SPEED_BUFF_DEFS:
                dur_s = struct.unpack(">e", struct.pack(">H", dur_b))[0]
                dur_s = max(dur_s if math.isfinite(dur_s) and dur_s > 0.0 else 2.5, 1.5)
                local_speed_buff_windows[tgt].append((t, t + dur_s))
            if (df == VANGUARD_BARRIER and not is_chunk_kf_buff and op == OP_APPLY_BUFF_COMPACT
                    and tgt in hero_set and src in hero_set and entity_tpl.get(src) == ARDAN_TEMPLATE
                    and hero_meta[tgt]["team"] == hero_meta[src]["team"]):
                duration = struct.unpack_from(">e", body, 8)[0]
                if 0.0 < duration <= 2.0:
                    barrier = [t, t + duration]
                    turret_evidence.vanguard_barriers[tgt].append(barrier)
                    turret_evidence.guard_instances[tgt, inst] = barrier
            if (df == CAINE_SPEED and (standard_blitz or source_kind in {
                    "manifest:5v5_bots_solo", "manifest:standard_bots_solo"})
                    and entity_tpl.get(tgt) == CAINE_TEMPLATE and not is_chunk_kf_buff
                    and caine_reload(records, record_index, tgt)):
                window = [t, t + 2., .5]
                action_speed_windows[tgt].append(window)
                action_speed_active[tgt, inst] = window
            if (df == VANGUARD_SPEED and tgt in hero_set and src in hero_set
                    and entity_tpl.get(src) == ARDAN_TEMPLATE
                    and hero_meta[tgt]["team"] == hero_meta[src]["team"]):
                duration = struct.unpack_from(">e", body, 8)[0]
                if 0.0 < duration <= 2.0:
                    previous = action_speed_active.get((tgt, inst))
                    if previous is not None:
                        previous[1] = min(previous[1], t)
                    window = [t, t + duration, 1.0 if src == tgt else 2.0]
                    action_speed_windows[tgt].append(window)
                    action_speed_active[tgt, inst] = window
                    # Ability__Ardan__A: SpeedBoostOnAlly=2, both durations
                    # 2 s. Require the paired Kindred 519/518 on this ally.
                    if (fold and src != tgt and (not is_chunk_kf_buff or dismissed_chunk == ci)
                            and inst and duration == 2.
                            and op == OP_APPLY_BUFF_COMPACT and aral_grant(body)
                            and record_index + 1 < len(records)
                            and records[record_index+1][:3] == (ci, t, op)):
                        other = aral_grant(records[record_index+1][3])
                        if (other and other[:3] == (tgt, src, dur_b) and other[3]
                                and other[3] != inst and other[4] == VANGUARD_BARRIER):
                            allied_vanguard[tgt].append(window)

            if src in hero_set and df >= 301 and df not in NON_HERO_HIGH_BUFF_DEFS:
                team_hero_spec_buffs[hero_meta[src]["team"]] += 1
        elif op == OP_MOD_BUFF_DURATION:
            buff_0441_total += 1
            if len(body) >= 8:
                a, inst = struct.unpack_from(">II", body, 0)
                buff_0441_by_def[buff_inst_to_def.get((a, inst), -1)] += 1
                if record_index in aral.tails:
                    pv_inf_active[a, ARAL_RED_MIST_TAIL].discard(inst)
                elif (a, inst) in inf_hero_buff_applied:
                    inf_hero_buff_mutated.add((a, inst))
        elif op == OP_CANCEL_BUFF:
            if len(body) >= 8:
                a, inst = struct.unpack_from(">II", body, 0)
                if (a, inst) in inf_hero_buff_applied:
                    inf_hero_buff_cancelled.add((a, inst))
                df_c = pv_inf_inst_map.get((a, inst))
                if df_c is not None:
                    pv_inf_active[(a, df_c)].discard(inst)
        elif op == OP_TIMEOUT_BUFF:
            buff_0446_total += 1
            if len(body) >= 8:
                a, inst = struct.unpack_from(">II", body, 0)
                buff_0446_by_def[buff_inst_to_def.get((a, inst), -1)] += 1
                if (a, inst) in inf_hero_buff_applied:
                    inf_hero_buff_cancelled.add((a, inst))
                df_t = pv_inf_inst_map.get((a, inst))
                if df_t is not None:
                    pv_inf_active[(a, df_t)].discard(inst)
        elif op == OP_MOD_CHARGES:
            charges_0429_total += 1
            # Keep the match-wide rate check. Per-owner counts distinguish
            # a busy multi-charge roster from repeated identical writes.
            if len(body) >= CHARGE_BODY.size:
                actor, slot, operand, mode = CHARGE_BODY.unpack_from(body)
                key = actor, slot
                counts = charge_updates[key]
                counts["total"] += 1
                if mode != CHARGE_SET_MODE:
                    charge_balances.pop(key, None)
                    counts["other_modes"] += 1
                else:
                    prior = charge_balances.get(key)
                    if prior is not None:
                        if operand == prior:
                            counts["repeated"] += 1
                        elif operand < prior:
                            counts["decreases"] += 1
                        else:
                            counts["increases"] += 1
                    charge_balances[key] = operand
        elif op == OP_MOD_RES and len(body) >= 10:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set:
                ridx, sm = body[8], body[9]
                if ridx == 2:
                    hero_res2_total += 1
                elif ridx == 4 and sm in (0, 1):
                    value = struct.unpack_from(">f", body, 4)[0]
                    if sm == 0:
                        delta = value
                        value = max(0.0, barrier_balance.get(a, 0.0) + delta)
                        if delta < 0 and value > 0:
                            turret_evidence.shield_losses[a].append((t, -delta))
                    barrier_balance[a] = value
                    hero_barriers[a].append((t, value))
                    # Consume the checkpoint balance on the very next change.
                    # Pairs up to one second apart are already counted above.
                    if a in checkpoint_barriers:
                        _, sampled, until, amount = checkpoint_barriers.pop(a)
                        if sampled + 1.0 < t < until and 0 < value < amount:
                            verified_barrier_losses[a].append((sampled, t, amount - value))
                    if a in pending_tony_grants:
                        grant = pending_tony_grants.pop(a)
                        if 0 < t - grant.granted < 2.0 and 0 < value < grant.amount:
                            if grant.first_balance is None:
                                verified_barrier_losses[a].append((grant.granted, t, grant.amount - value))
                                pending_tony_grants[a] = grant._replace(first_balance=(t, value))
                            else:
                                sampled, before = grant.first_balance
                                if sampled < t and value < before:
                                    tony_barrier_pairs[a].append(TonyBarrierPair(
                                        grant.granted, sampled, grant.amount - before, t, before - value
                                    ))
                elif ridx == 4:
                    barrier_balance.pop(a, None)
                    checkpoint_barriers.pop(a, None)
                    pending_tony_grants.pop(a, None)
                elif ridx == 0 and sm == 0:
                    val_r = struct.unpack_from(">f", body, 4)[0]
                    if 0.0 < abs(val_r) < 0.2:
                        hero_res0_micro_total += 1
        elif op == OP_MOVE_CORR and len(body) >= 12:
            corr_total += 1
            a = struct.unpack_from(">I", body, 0)[0]
            x, z = struct.unpack_from(">2f", body, 4)
            if a in hero_set:
                corr_hero += 1
                reveal = record_index in aral_reveals
                orbit_exit = weapon_actions.exit_anchor(records, record_index, a)
                dash_landing = on_forced_path(a, t, x, z, checkpoint=False)
                prev_ev_t = hero_sim[a][7] if a in hero_sim else -999.0
                sim_pos = advance_hero_sim(a, t)
                if a in carried and t < carried[a][2]:
                    # Devour attaches the victim to the caster. Still measure
                    # the correction against the caster's independent walk.
                    sim_pos = walking_position(carried[a][0], t) or sim_pos
                if (
                    not reveal and not orbit_exit and sim_pos is not None
                    and not aral.sight_anchor(records, record_index)
                    and not aral.face_anchor(records, record_index)
                    and not aral.cast_anchor(records, record_index)
                    and not aral.attack_anchor(records, record_index)
                    and (t - prev_ev_t) <= 2.5
                    and (t - hero_last_tp_death_t[a]) > 0.80
                ):
                    corr_err = math.hypot(x - sim_pos[0], z - sim_pos[1])
                    if corr_err > 1.0:
                        hero_042e_err1_by_actor[a] += 1
                        if len(hero_042e_err1_samples) < 8:
                            hero_042e_err1_samples.append({
                                "t": round(t, 2),
                                "actor": a,
                                "hero": hero_meta[a]["name"],
                                "err": round(corr_err, 2),
                                "pred": [round(sim_pos[0], 2), round(sim_pos[1], 2)],
                                "corr": [round(x, 2), round(z, 2)],
                            })
                if a in hero_sim:
                    hero_sim[a][0], hero_sim[a][1], hero_sim[a][2], hero_sim[a][7] = x, z, t, t
                else:
                    hero_sim[a] = [x, z, t, x, z, False, eff_ms(a), t]
                prev_corr_t = hero_corr_last_t.get(a)
                if prev_corr_t is not None and 0.0 < (t - prev_corr_t) <= 0.35:
                    hero_rapid_042e_by_actor[a] += 1
                hero_corr_last_t[a] = t
                # Use strictly prior-tick known position if a same-tick 0x03FB just preceded this 0x042E
                prev = last_known_pos.get(a)
                if prev is not None and abs(t - prev[0]) < 1e-5 and prev[3] == "03FB":
                    prev = prev_tick_pos.get(a, prev)
                if prev is not None:
                    pt, px, pz, psrc = prev
                    dt = t - pt
                    dist = math.hypot(x - px, z - pz)
                    if (aral.enabled and dt > 0 and dist > 7.5 * dt
                            and aral.hidden_uppercut(target, records, record_index, a, pt, (px, pz),
                                                     lambda lo, hi: avg_decl_ms(a, lo, hi, eff_ms(a)) * (hi-lo)
                                                     + boost_distance(boot_passive_windows[a], lo, hi))):
                        hidden_knockaways.add((a, pt, t))
                    had_sp = (orbit_exit or (a, pt, t) in hidden_knockaways
                              or any(pt - 0.05 <= st <= t + 0.05 for st, _ in specials[a]))
                    if a in forced and aral.landing(a, pt, t, x, z, dist, (px, pz)):
                        had_sp = True
                    if aral.charge_recovery(records, record_index, a, pt, (px, pz)):
                        had_sp = True
                    if psrc == "03F3" and hero_last_dash_t[a] < pt and dash_landing:
                        had_sp = True
                    # Account for client-local ActionSpeedBoost buffs (def=253/254/256 +4.0u/s max,
                    # def=278..282 +3.0u/s max) which intentionally do not mutate StatBlock[18].
                    boost_extra = 0.0
                    if any(bt <= t and pt <= bt + 20.0 for bt in spawn_boost_times[a]):
                        boost_extra = max(boost_extra, 4.0)
                    if any(bs <= t and pt <= bs + 3.5 for bs in boot_sprint_times[a]):
                        boost_extra = max(boost_extra, 3.0)
                    if any(b0 - 0.2 <= t and b1 + 0.2 >= pt for b0, b1 in local_speed_buff_windows[a]):
                        boost_extra = max(boost_extra, 3.0)
                    # A local checkpoint samples the end of the previous tick.
                    # Count that first walking step without moving the record
                    # boundary that pairs teleports, dashes and same-tick stops.
                    walk_start = pt
                    if psrc == "03F3" and (a, tick_start(pt)) in checkpoint_samples:
                        walk_start = tick_start(pt)
                    walk_budget = integrate_walk_budget(a, walk_start, t, boost_extra)
                    walk_budget += boost_distance(boot_passive_windows[a], walk_start, t)
                    if not boost_extra:
                        extra = max(boost_distance(action_speed_windows[a], walk_start, t),
                                    aral.sprint_distance(a, walk_start, t),
                                    aral.hidden_distance(records, record_index, walk_start))
                        # Never stack inferred homeguard with a visible 253,
                        # boots, another action speed buff or Vanguard. Only
                        # adjust this correction budget, not the walk predictor.
                        if (not extra and not had_sp and dist > walk_budget
                                and source_kind == "manifest:5v5_bots_solo"
                                and psrc == "03F3" and living_checkpoint.get(a) == (ci, pt)
                                and player_actor is not None
                                and hero_meta[a]["team"] != hero_meta[player_actor]["team"]):
                            extra = rise_homeguard_distance(
                                records, record_index, a, hero_meta[a]["team"], (pt, px, pz),
                                hero_last_tp_death_t[a], moves[a], buff_inst_to_def, eff_ms(a),
                                ms_timeline[a],
                                boot_speed_at=lambda ts, actor_id=a: boot_passive_speed(actor_id, ts),
                            )
                        if (not extra and not had_sp and dist > walk_budget + 5.
                                and aral.enabled and aral.sight_anchor(records, record_index)):
                            extra = aral.seat_sprint(target, a, walk_start, t)
                        walk_budget += extra
                    # Unexplained snap > 5u: immediate jump (>5u and >walk_budget+1.5u in <=0.6s without dash/tp),
                    # distance exceeding client walk budget + 5u (when dt <= 10s),
                    # or Fog-of-War silent jump (>20u after >3s with no intervening 03F3/0409 and <=1s visible).
                    unexplained = (not had_sp) and (
                        (dt <= 0.6 and dist > max(5.0, walk_budget + 1.5))
                        or (dt <= 10.0 and dist > walk_budget + 5.0)
                        or (dt > 10.0 and dist > 20.0 and psrc == "03F3" and not any(pt <= mt < t - 2.0 for mt, _, _, _ in moves[a]))
                    )
                    if (unexplained and aral.enabled and psrc == "042E" and entity_tpl[a] == IDRIS_TEMPLATE
                            and weapon_actions.fallen_host_anchor(records, record_index, a, pt, hero_set)):
                        weapon_actions.exit_corrections += 1
                        unexplained = False
                    if unexplained and not (fold and psrc == "03F3"
                                            and fold_platform_return(records, record_index, a)):
                        jumps = aral_reveal_jumps if reveal else corr_large_jumps
                        jumps.append({
                            "actor": a,
                            "hero": hero_meta[a]["name"],
                            "t": round(t, 3),
                            "dt": round(dt, 3),
                            "prev_src": psrc,
                            "from": [round(px, 2), round(pz, 2)],
                            "to": [round(x, 2), round(z, 2)],
                            "dist": round(dist, 2),
                            "walk_budget": round(walk_budget, 2),
                        })
                update_known_pos(a, t, x, z, "042E")
                carried_fix = aral.enabled and aral.devour_stun_anchor(records, record_index, hero_meta)
                origin = "042E carried" if carried_fix else "042E reveal" if reveal else "042E"
                auth_pts[a].append((t, x, z, origin, eff_ms(a)))
            else:
                corr_nonhero += 1
                key = (ci, round(t, 4), a)
                if not (is_unowned_lane_minion(a) and entity_tpl[a] in BLITZ_LANE_TEMPLATES
                        and (aral.paired_minion(records, record_index) or aral.delayed_origin(records, record_index))
                        and minion_corr_per_tick[key] == 1):
                    minion_corr_per_tick[key] += 1
                hist = minion_corr_hist[a]
                if len(hist) >= 2:
                    t1, x1, z1, start = hist[-1]
                    t0, x0, z0, _ = hist[-2]
                    if 0.0 < (t1 - t0) <= 0.5 and 0.0 <= (t - t1) <= 0.15:
                        vx, vz = x1 - x0, z1 - z0
                        step_len = math.hypot(vx, vz)
                        dx, dz = x - x1, z - z1
                        jump_len = math.hypot(dx, dz)
                        if step_len > 0.1 and jump_len > 0.3 and (vx * dx + vz * dz) < -0.3 * step_len:
                            if not (standard_blitz and is_unowned_lane_minion(a)
                                    and blitz_lane_arrival(records, start, record_index)):
                                minion_corr_backjumps += 1
                # The 042E beside a 0403 anchors the start of the slide. The next
                # one reports its far end, so the pair is not a walking step.
                if minion_forced_t.get(a) != t:
                    hist.append((t, x, z, record_index))
        elif op == OP_PLAY_PFX and len(body) >= 24:
            pfx_total += 1
            ek, a = struct.unpack_from(">II", body, 0)
            if ek == JouleBeam.PROTON_CANNON:
                previous = records[record_index-1] if record_index else None
                reveal = (aral_grant(previous[3]) if previous and
                          previous[:3] == (ci, t, OP_APPLY_BUFF_COMPACT) else None)
                joule.play(a, t, body, reveal=reveal)
            pfx_keys[ek] += 1
            pfx_by_actor[a] += 1
            if ek != HEAL_PFX_HASH:
                mark_src_visual(a, t)
            if a in hero_set and ek != HEAL_PFX_HASH:
                team_non_heal_pfx[hero_meta[a]["team"]] += 1
        elif op == OP_CREATE_ZONE:
            zone_total += 1
            if len(body) >= 4:
                a = struct.unpack_from(">I", body, 0)[0]
                mark_src_visual(a, t)
                if a in hero_set:
                    team_zone_count[hero_meta[a]["team"]] += 1
                    hero_child_or_zone_t[a].append(t)
        elif op == OP_INIT_COOLDOWN:
            init_cd_total += 1
        elif op == OP_SET_MINIMAP_SPAWN_PHASE and len(body) >= 9:
            a = struct.unpack_from(">I", body, 0)[0]
            ph = body[8]
            jungle_0478_total += 1
            prev_478 = jungle_0478_last.get(a)
            if prev_478 is not None and prev_478[1] == ph and (t - prev_478[0]) > 0.5:
                jungle_0478_dup_total += 1
                if ph != 2:
                    jungle_0478_static_dup_total += 1
            jungle_0478_last[a] = (t, ph)
        elif op == OP_CANCEL_ABILITY:
            cancel_ab_total += 1
            if len(body) >= 8:
                a_c, slot_c = struct.unpack_from(">II", body, 0)
                # Wire byte 8 = cancel_shared, byte 9 = is_item (`libGameKindred.so` 0xc5a0ac).
                if slot_c == JouleBeam.SELECTOR and len(body) >= 10 and not body[9]:
                    joule.cancel(a_c)
                if a_c in hero_set and slot_c <= 5:
                    lc_t = hero_last_slot_cast_t.get((a_c, slot_c))
                    if lc_t is not None and 0.0 <= (t - lc_t) <= 0.65:
                        pl_c = hero_paired_043c_times[(a_c, slot_c)]
                        if not pl_c or abs(t - pl_c[-1]) > 1e-4:
                            pl_c.append(t)
        elif op in PROJECTILE_LAYOUT and len(body) >= PROJECTILE_LAYOUT[op][0]:
            proj_total += 1
            pid = struct.unpack_from(">I", body)[0]
            opd, slot = struct.unpack_from(">HB", body, PROJECTILE_LAYOUT[op][1])
            shooter = dyn_slot_to_actor.get(slot)
            mark_src_visual(shooter, t)
            proj_fire_t[pid] = t
            proj_opd_hist[opd] += 1
            if opd == PLACEHOLDER_PROJ_OPD:
                proj_opd14 += 1
            if shooter in hero_set:
                proj_owner_fire_t[pid] = (shooter, t)
                team_counts = team_proj_opd14 if opd == PLACEHOLDER_PROJ_OPD else team_proj_real
                team_counts[hero_meta[shooter]["team"]] += 1
            if op == OP_FIRE_DIR_PROJ:
                piercing.fire(shooter, t, body)
                if opd == FORWARD_BARRAGE_PROJECTILE:
                    barrage.fire(shooter, pid, t)
                continue
            if op == OP_FIRE_PT_PROJ:
                if entity_tpl.get(shooter) == WARHAWK_TEMPLATE:
                    warhawk.fire(shooter, t, body)
                continue
            proj_target = dyn_slot_to_actor.get(body[16])
            if shooter in hero_set:
                hero_040d_by_shooter[shooter].append((t, opd))
                if proj_target is not None:
                    hero_040d_fires.append((ci, t, shooter, proj_target, opd))
                    hero_040d_times[shooter, proj_target].append(t)
            elif (is_unowned_lane_minion(shooter) and proj_target in hero_set
                  and opd == LANE_PROJECTILE_OPERAND and body[14] == body[15]
                  and struct.unpack_from(">I", body, 4)[0] == LANE_PROJECTILE_PROFILE):
                raw = (struct.unpack_from(">f", body, 8)[0]
                       if entity_tpl.get(shooter) in RISE_RANGED_MINIONS else None)
                turret_evidence.lane_shots[proj_target].append((t, shooter, raw))
            elif entity_tpl.get(shooter) in TURRET_TEMPLATES:
                if (proj_target in hero_set and body[14] == body[15]
                        and opd in TURRET_PROJECTILE_OPERANDS
                        and struct.unpack_from(">I", body, 4)[0] == TURRET_PROJECTILE_PROFILE):
                    turret_projectiles[shooter].append((t, pid, proj_target))
                elif proj_target is not None and proj_target not in hero_set:
                    turret_nonhero_shots[shooter].append(t)
                    turret_nonhero_releases[shooter].append((t, proj_target))
                else:
                    turret_unverified_shots[shooter].append(t)
        elif op == OP_DETONATE_PROJ and len(body) >= 17:
            det_total += 1
            pid = struct.unpack_from(">I", body, 0)[0]
            barrage.detonate(pid, t, body[4:17])
            piercing.detonate(pid, t, body)

            warhawk.detonate(t, body)
            det_per_pid[pid] += 1
            ft = proj_fire_t.get(pid)
            if ft is not None and abs(t - ft) < 0.001:
                det_same_tick_0ms += 1
            if pid in proj_owner_fire_t:
                sh_det, ft_det = proj_owner_fire_t[pid]
                if is_prior_projectile(ft_det, t):
                    det_prior_proj_ticks.add((ci, round(t, 4), sh_det))
        elif op == OP_HEALTH_IMPACT and len(body) >= 16:
            tgt, src, val = struct.unpack_from(">IIf", body, 0)
            word = struct.unpack_from(">H", body, 12)[0]
            ty = body[14]
            impact_word_hist[word] += 1
            if val > 0.0:
                impact_pos_total += 1
                if val < 1.0:
                    impact_microheal_total += 1
                    if tgt == src:
                        impact_microheal_self += 1
                if tgt == src and val < 10.0:
                    impact_self_small_heal += 1
            elif val < 0.0:

                if tgt in barrier_balance:
                    # 041E already consumes a barrier. Keep the balance for
                    # later deltas, without manufacturing a second loss record.
                    if entity_tpl.get(src) in TURRET_TEMPLATES and barrier_balance[tgt] > 0:
                        turret_evidence.barrier_at_impact[src, tgt, t] = barrier_balance[tgt]
                    barrier_balance[tgt] = max(0.0, barrier_balance[tgt] + val)
                if word == CRYSTAL_IMPACT_WORD:
                    impact_000a_total += 1
                    if ty == 0:
                        impact_000a_ty0 += 1
                        if aral.weapon_hit(ci, t, src, tgt, body):
                            weapon_actions.hits[entity_tpl[src]] += 1
                        else:
                            weapon_actions.hit(src, tgt, t, entity_tpl.get(src))
                    if src in hero_set:
                        impact_000a_tgts_by_tick[(ci, round(t, 4), src)].add(tgt)
                        if ty == 1 and src in barrage.active:
                            barrage.hits.add((src, tgt, t))
                        if ty == 1 and body[15] == 0:
                            piercing.hit(src, tgt, t, val, walking_position(tgt, t))
                        if abs(val) >= 50.0:
                            impact_000a_by_tick[(ci, round(t, 4), src, tgt)].append((val, ty))
                            impact_000a_all_hits[(src, tgt)].append((ci, t, val))
                elif word == BASIC_ATTACK_IMPACT_WORD and src in hero_set:
                    impact_0005_times[(src, tgt)].append(t)
                elif (word == BASIC_ATTACK_IMPACT_WORD and ty == 4 and tgt in hero_set
                      and is_unowned_lane_minion(src)):
                    turret_evidence.lane_hits[tgt].append((t, src, -val))
                if entity_tpl.get(src) in TURRET_TEMPLATES:
                    if tgt in hero_set:
                        if word == BASIC_ATTACK_IMPACT_WORD and ty == TURRET_IMPACT_TYPE:
                            turret_evidence.weapon_impacts.add((src, tgt, t))
                        turret_hero_hits_all[src].append((t, tgt, -val))
                        turret_hero_hits_pair[(src, tgt)].append((t, -val))
                    else:
                        turret_nonhero_hits[src].append(t)

                if player_actor is not None and tgt == player_actor and src != player_actor:
                    player_dmg_total += 1
                    if (word == CRYSTAL_IMPACT_WORD and ty == 1 and body[15] == 0
                            and hero_meta.get(src, {}).get("template") == WARHAWK_TEMPLATE):
                        warhawk.hit(src, t, -val, record_index)
                    if t - last_player_hit_t.get(src, -999.0) > 0.08:
                        src_hits_since_vis[src] += 1
                    last_player_hit_t[src] = t
                    last_visual = last_src_visual.get(src, -999.0)
                    dt_vis = t - last_visual
                    has_debuff = t <= src_debuff_on_player_until.get(src, -999.0)
                    no_vis_2s = dt_vis > 2.0 and not has_debuff
                    unbacked_channel = (
                        src_hits_since_vis[src] >= 2 and outside_channel_window(last_visual, t) and not has_debuff
                    )
                    beam_hit = (word == CRYSTAL_IMPACT_WORD and ty == 1 and body[15] == 0
                                and joule.hit(src, t))
                    if no_vis_2s or (unbacked_channel and not beam_hit):
                        orphan_player_hits.append({
                            "record": record_index,
                            "t": round(t, 3),
                            "src": src,
                            "hero": hero_meta[src]["name"] if src in hero_meta else str(src),
                            "val": round(val, 1),
                            "word": f"0x{word:04X}",
                            "dt_vis": round(dt_vis, 2),
                            "hits_since_vis": src_hits_since_vis[src],
                            "reason": "no_vis_2s" if no_vis_2s else "unbacked_channel",
                        })

            continuing = False
            if (word == PERSISTENT_DAMAGE and ty == 1 and not body[15]
                    and -math.inf < val < 0 and (tick := simulation_tick(t)) is not None):
                pair = src, tgt
                if src not in hero_dead_since:
                    pulse_ticks[pair] = tick
                elif pair in pulse_ticks:
                    prior = pulse_ticks.pop(pair)
                    deadline = burn_deadlines.get(pair, (None, -1))[1]
                    # A final fractional pulse can occur exactly at expiry.
                    if 0 < tick - prior <= REPLAY_TICK_HZ // 2 and tick <= deadline:
                        continuing = tick == deadline or tick - prior == REPLAY_TICK_HZ // 2
                        if continuing and tick < deadline:
                            pulse_ticks[pair] = tick
            if src in hero_dead_since and val < 0.0 and tgt != src and not continuing:
                dt_d = t - hero_dead_since[src]
                if dt_d > DEAD_HERO_HIT_WINDOW:
                    dead_hero_impacts.append({
                        "actor": src,
                        "hero": hero_meta[src]["name"],
                        "t": round(t, 3),
                        "dt_since_death": round(dt_d, 2),
                        "target": tgt,
                    })
                    dead_hero_acted_after_death.add((src, hero_dead_since[src]))

    # Evaluate continuous normal-walk speed segments & opening-period speed segments per hero
    walk_segments: List[dict] = []
    opening_segments: List[dict] = []
    for a in hero_actors:
        pts = auth_pts[a]
        sp_list = specials[a]
        ab_list = ability_casts[a]
        mv_list = moves[a]
        boost_list = spawn_boost_times[a]
        sprint_list = boot_sprint_times[a]
        local_spd_list = local_speed_buff_windows[a]
        resp_list = respawn_times[a]
        for i in range(len(pts) - 1):
            t0, x0, z0, op0, ms0 = pts[i]
            t1, x1, z1, op1, ms1 = pts[i + 1]
            # The pad is public registration data. The first visible fix
            # starts the next ordinary walk at its actual coordinates.
            if op1 in ("042E reveal", "03FB carried", "042E carried") or (a, t0, t1) in hidden_knockaways:
                continue
            seg_ms = max(ms0, ms1)
            dt = t1 - t0
            dist = math.hypot(x1 - x0, z1 - z0)
            if dt < 0.45 or dist < 2.0 or seg_ms <= 0.1:
                continue
            # Exclude dashes, teleports, deaths, respawns, item actives in [t0-0.5, t1+0.1]
            if any(t0 - 0.5 <= st <= t1 + 0.1 for st, _ in sp_list):
                continue
            if any(t0 - 3.5 <= bs <= t1 + 0.1 for bs in sprint_list):
                continue
            if any(b0 - 0.2 <= t1 and b1 + 0.2 >= t0 for b0, b1 in local_spd_list):
                continue
            walk_t0 = t0
            if op0 in ("03FB", "03FB carried", "042E", "042E reveal", "042E carried"):
                first_move, command = next(((mt, action) for mt, action, *_ in mv_list
                                            if t0 <= mt <= t1), (None, None))
                if first_move is not None and first_move > t0:
                    # ReplayLocomotion::append records movement_step(tick)
                    # after the walk has advanced. Count that first step
                    # for a pre-step checkpoint or a post-walk ARAL fix.
                    if (op1 == "03F3" and (a, t1) in checkpoint_samples
                            or aral.enabled and op1 == "042E" and command == OP_MOVE_TO):
                        first_move = tick_start(first_move)
                    elif (op0 == op1 == "042E" and command == OP_SRV_MOVE
                          and (aral.rally_pursuit(a, mv_list, t0, first_move)
                               or aral.waypoint_turn(mv_list, pts[i], pts[i+1], boot_passive_speed(a, t0))
                               or (i and aral.extends_pursuit(mv_list, pts[i-1], pts[i], first_move))
                               or (i and aral.turning_pursuit(target, a, hero_meta[a]["slot"],
                                                              mv_list, pts[i-1], pts[i], pts[i+1])))):
                        first_move = t0
                    walk_t0 = max(t0, first_move)
            walk_dt = t1 - walk_t0
            # Opening-period walk speed check (t0 < 35s, non-dash, non-sprint, dt <= 10.5s)
            if t0 < 35.0 and dt <= 10.5 and walk_dt >= 0.45:
                local = 0.
                if op1 == "03F3" and (a, t1) in checkpoint_samples:
                    platform = aral.platform_distance_at_seek(a, walk_t0, t1)
                    # Keep testing the entire segment. Only separate a
                    # proven local contribution within the advertised walk
                    # budget. Any unexplained excess faces the raw cap.
                    if (platform and ms0 == ms1 and
                            dist <= avg_decl_ms(a, walk_t0, t1, seg_ms) * walk_dt + platform):
                        local = platform
                opening_segments.append({
                    "actor": a,
                    "hero": hero_meta[a]["name"],
                    "t0": round(walk_t0, 3),
                    "t1": round(t1, 3),
                    "dt": round(walk_dt, 3),
                    "dist": round(dist, 2),
                    "obs_speed": round(dist / walk_dt, 3),
                    "walk_speed": round(max(0., dist - local) / walk_dt, 3),
                    "decl_ms": round(seg_ms, 3),
                })
            # Exclude opening match-start spawn-stage boost (<32s) and spawn-platform departures (|x|>52)
            if t0 < 32.0 or dt > 7.0:
                continue
            if abs(x0) > 52.0 or abs(x1) > 52.0:
                continue
            # Exclude active ability casts (which may apply hero speed buffs like Skedaddle/Afterburn)
            if any(t0 - 3.5 <= at <= t1 + 0.1 for at in ab_list):
                continue
            # Exclude recent respawn (<15s) or recent spawn-stage speed boost (<15s)
            if any(0.0 <= t0 - rt <= 15.0 for rt in resp_list):
                continue
            if any(0.0 <= t0 - bt <= 15.0 for bt in boost_list):
                continue
            if walk_dt < 0.4:
                continue
            seg_ms_eff = avg_decl_ms(a, walk_t0, t1, seg_ms)
            seg_ms_eff += boost_distance(boot_passive_windows[a], walk_t0, t1) / walk_dt
            sprint = aral.sprint_distance(a, walk_t0, t1)
            seg_ms_eff += max(sprint, aral.action_distance(a, walk_t0, t1)) / walk_dt
            seg_ms_eff += boost_distance(action_speed_windows[a], walk_t0, t1) / walk_dt
            seg_ms_eff += river.distance(a, walk_t0, t1, z0, z1) / walk_dt
            if op0 == "03F3" and op1 == "03FB":
                walk_dt = walk_clocks.get((a, t0, t1), walk_dt)
            obs_spd = dist / walk_dt
            # Only separate proven client-local movement from the normal
            # cap. Keep the full displacement in every distance/ratio test.
            local_distance = 0.
            if aral.enabled and obs_spd <= seg_ms_eff:
                local_distance = max(aral.witnessed_rally_distance(a, walk_t0, t1),
                                     aral.witnessed_pad_distance(a, walk_t0, t1))
            elif (source_kind == "manifest:5v5_bots_solo" and obs_spd <= seg_ms_eff
                  and op0 == "042E" and op1 == "03F3" and (a, t1) in checkpoint_samples):
                local_distance = river.outward_distance(a, walk_t0, t1, z0, z1)
            elif fold and round(obs_spd, 3) <= round(seg_ms_eff, 3):
                # ARM64 0xc9ef0c..30 caps normal movement before adding
                # ActionSpeedBoost. The same window is closed by 0445/0446.
                # A paired 519/518 can arrive after the seek sample. Count
                # only its overlap, never the whole segment or stacked grants.
                local_distance = max((speed * (min(t1, right) - max(walk_t0, left))
                                      for left, right, speed in allied_vanguard[a]
                                      if left < t1 and right > walk_t0 and left < right), default=0.)
            ratio = obs_spd / seg_ms_eff
            excess_pct = (ratio - 1.0) * 100.0
            walk_segments.append({
                "actor": a,
                "hero": hero_meta[a]["name"],
                "team": hero_meta[a]["team"],
                "t0": round(walk_t0, 3),
                "t1": round(t1, 3),
                "dt": round(walk_dt, 3),
                "ops": f"{op0}->{op1}",
                "from": [round(x0, 2), round(z0, 2)],
                "to": [round(x1, 2), round(z1, 2)],
                "dist": round(dist, 2),
                "obs_speed": round(obs_spd, 3),
                "normal_speed": round(max(0., dist - local_distance) / walk_dt, 3),
                "allied_sprint": obs_spd <= seg_ms_eff and (any(
                    left <= walk_t0 and t1 <= right for left, right in aral.sprints.get(a, ()))
                    or any(df == WAR_TREADS_SPEED and left <= walk_t0 and t1 <= right
                           for left, right, df in aral.sprint_intervals.get(a, ()))),
                "decl_ms": round(seg_ms_eff, 3),
                "ratio": round(ratio, 3),
                "excess_pct": round(excess_pct, 1),
            })

    fast_segments_gt10 = [s for s in walk_segments if s["excess_pct"] > 10.0]
    fast_segments_gt10.sort(key=lambda s: -s["excess_pct"])
    max_excess_pct = max((s["excess_pct"] for s in walk_segments), default=0.0)
    max_normal_obs_speed = max((s["normal_speed"] for s in walk_segments if not s["allied_sprint"]), default=0.0)
    max_opening_obs_speed = max((s["walk_speed"] for s in opening_segments), default=0.0)
    median_ratio = (
        sorted(s["ratio"] for s in walk_segments)[len(walk_segments) // 2]
        if walk_segments else 0.0
    )

    # Evaluate respawn completeness (deaths with > 0x0433 timer + 5.0s grace remaining,
    # or 50.0s late-game fallback when no 0x0433 was emitted, or followed by dead actions,
    # must have a subsequent 0x0432 respawn).
    total_hero_deaths = sum(len(v) for v in hero_death_times.values())
    total_hero_respawns = sum(len(v) for v in hero_respawn_times_map.values())
    unmatched_deaths: List[dict] = []
    for a in hero_actors:
        rts = hero_respawn_times_map[a]
        timers = hero_respawn_timers.get(a, ())
        for dt_death in hero_death_times[a]:
            has_respawn = any(rt > dt_death for rt in rts)
            acted_dead = (a, dt_death) in dead_hero_acted_after_death
            matched_timers = [
                sec for tt, sec in timers if dt_death - 0.5 <= tt <= dt_death + 2.0
            ]
            grace_cutoff = (max(matched_timers) + 5.0) if matched_timers else 50.0
            if not has_respawn and (dt_death < t_max - grace_cutoff or acted_dead):
                unmatched_deaths.append({
                    "actor": a,
                    "hero": hero_meta[a]["name"],
                    "team": hero_meta[a]["team"],
                    "t_death": round(dt_death, 2),
                    "acted_while_dead": acted_dead,
                    "grace_cutoff_s": round(grace_cutoff, 1),
                })

    # Evaluate rapid ability recast loops (sel <= 3)
    rapid_recast_loops: List[dict] = []
    max_3s_cast_burst = 0
    for (a, sel), ts_list in hero_abc_cast_times.items():
        ts_list.sort()
        left = 0
        best_3s = 0
        for right, ti in enumerate(ts_list):
            while ts_list[left] < ti - 3.0:
                left += 1
            best_3s = max(best_3s, right - left + 1)
        max_3s_cast_burst = max(max_3s_cast_burst, best_3s)
        run = 1
        best_run = 1
        for k in range(1, len(ts_list)):
            if ts_list[k] - ts_list[k - 1] <= 0.25:
                run += 1
                best_run = max(best_run, run)
            else:
                run = 1
        if best_run >= 6 or best_3s >= 12:
            rapid_recast_loops.append({
                "actor": a,
                "hero": hero_meta[a]["name"],
                "selector": sel,
                "max_consecutive_250ms": best_run,
                "max_in_3s": best_3s,
                "total_casts": len(ts_list),
            })

    # Evaluate per-team effect completeness
    teams_present = sorted({meta["team"] for meta in hero_meta.values()})
    team_effect_summary: List[dict] = []
    teams_missing_effects: List[dict] = []
    for tm in teams_present:
        tot_casts = team_abc_casts_total[tm]
        alive_casts = team_abc_casts_alive[tm]
        alive_pct = (alive_casts / tot_casts * 100.0) if tot_casts else 100.0
        real_eff = (
            team_proj_real[tm]
            + team_hero_spec_buffs[tm]
            + team_non_heal_pfx[tm]
            + team_zone_count[tm]
        )
        entry = {
            "team": tm,
            "abc_casts": tot_casts,
            "alive_casts": alive_casts,
            "alive_cast_pct": round(alive_pct, 1),
            "proj_real": team_proj_real[tm],
            "proj_opd14": team_proj_opd14[tm],
            "hero_spec_buffs": team_hero_spec_buffs[tm],
            "non_heal_pfx": team_non_heal_pfx[tm],
            "zones": team_zone_count[tm],
            "real_effects_total": real_eff,
        }
        team_effect_summary.append(entry)
        if tot_casts >= 10 and (real_eff == 0 or alive_pct < 80.0):
            teams_missing_effects.append(entry)

    # Pass 4: Combat causal ordering (Hero 0x041E damage vs 0x0415/0x0416)
    last_cast: Dict[int, Tuple[float, int]] = {}
    impact_before_cast = 0
    impact_same_tick_after = 0
    impact_delayed_ms: List[int] = []
    impact_hero_dmg_total = 0

    for idx, (_ci, t, op, body) in enumerate(records):
        if op in (OP_PLAY_TGT_ABILITY, OP_PLAY_PT_ABILITY) and len(body) >= 9:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set:
                last_cast[a] = (t, op)
        elif op == OP_HEALTH_IMPACT and len(body) >= 16:
            tgt, src, val = struct.unpack_from(">IIf", body, 0)
            if src in hero_set and val < 0.0 and tgt != src:
                impact_hero_dmg_total += 1
                found_cast_after_same_tick = False
                for j in range(idx + 1, min(len(records), idx + 25)):
                    if abs(records[j][1] - t) > 1e-5:
                        break
                    if (
                        records[j][2] in (OP_PLAY_TGT_ABILITY, OP_PLAY_PT_ABILITY)
                        and len(records[j][3]) >= 4
                        and struct.unpack_from(">I", records[j][3], 0)[0] == src
                    ):
                        found_cast_after_same_tick = True
                        break
                if found_cast_after_same_tick:
                    impact_before_cast += 1
                elif src in last_cast:
                    dt = t - last_cast[src][0]
                    if dt < 1e-5:
                        impact_same_tick_after += 1
                    elif dt <= 1.5:
                        impact_delayed_ms.append(round(dt * 1000))

    impact_delayed_ms.sort()
    same_tick_total = impact_before_cast + impact_same_tick_after
    causal_denom = max(same_tick_total + len(impact_delayed_ms), 1)
    before_cast_pct = (impact_before_cast / causal_denom) * 100.0
    same_tick_or_before_pct = (same_tick_total / causal_denom) * 100.0
    delayed_median_ms = (
        impact_delayed_ms[len(impact_delayed_ms) // 2] if impact_delayed_ms else 0
    )

    stop_same_tick_dups = sum(1 for v in stop_per_tick_actor.values() if v > 1)
    stop_hero_same_tick_dups = sum(1 for v in stop_hero_per_tick_actor.values() if v > 1)
    minion_corr_same_tick_dups = sum(1 for v in minion_corr_per_tick.values() if v > 1)
    det_multi_pids = sum(1 for v in det_per_pid.values() if v > 1)
    det_same_tick_pct = (det_same_tick_0ms / det_total * 100.0) if det_total else 0.0
    heal_pfx_count = pfx_keys.get(HEAL_PFX_HASH, 0)
    proj_opd14_pct = (proj_opd14 / proj_total * 100.0) if proj_total else 0.0
    corr_hz = corr_total / duration_s
    hero_ms18_per_min = hero_ms18_total / duration_min
    pfx_per_min = pfx_total / duration_min
    zone_per_min = zone_total / duration_min
    buff_0441_def61 = buff_0441_by_def.get(61, 0)
    buff_0441_non_stack = sum(
        cnt - aral.refreshes[df] for df, cnt in buff_0441_by_def.items()
        if df not in OFFICIAL_STACK_REFRESH_BUFF_DEFS
    )
    buff_0441_non_stack_per_min = buff_0441_non_stack / duration_min
    buff_0441_per_min = buff_0441_total / duration_min
    buff_0446_generic = sum(
        cnt for df, cnt in buff_0446_by_def.items() if df not in OFFICIAL_TIMEOUT_CALLBACK_BUFF_DEFS
    )
    impact_microheal_per_min = impact_microheal_total / duration_min
    impact_self_small_heal_per_min = impact_self_small_heal / duration_min
    charges_0429_per_min = charges_0429_total / duration_min
    verified_notes = charges_0429_per_min > 30.0 and (
        verified_note_charges(records, hero_meta)
        or standard_blitz and verified_mixed_charges(records, hero_meta))
    word_0005_pct = (
        impact_word_hist.get(0x0005, 0) / sum(impact_word_hist.values()) * 100.0
        if impact_word_hist else 0.0
    )
    impact_000a_ty0_pct = (
        impact_000a_ty0 / impact_000a_total * 100.0 if impact_000a_total else 0.0
    )
    weapon_components = sum(weapon_actions.hits.values())
    crystal_candidates = impact_000a_total - weapon_components
    unexplained_ty0 = impact_000a_ty0 - weapon_components
    unexplained_ty0_pct = (100.0 * unexplained_ty0 / crystal_candidates
                           if crystal_candidates else 0.0)
    warhawk_backed = warhawk.confirmed()
    orphan_player_hits = [hit for hit in orphan_player_hits if hit["record"] not in warhawk_backed]
    orphan_player_dmg_pct = (
        len(orphan_player_hits) / player_dmg_total * 100.0 if player_dmg_total else 0.0
    )
    hero_res0_micro_per_min = hero_res0_micro_total / duration_min
    turret_0415_sel0 = turret_0415_by_sel.get(0, 0)
    turret_0415_sel1 = turret_0415_by_sel.get(1, 0)
    turret_0415_sel2 = turret_0415_by_sel.get(2, 0)
    turret_0415_sel3 = turret_0415_by_sel.get(3, 0)
    hero_rapid_042e_total = sum(hero_rapid_042e_by_actor.values())
    hero_rapid_042e_per_min = hero_rapid_042e_total / duration_min
    hero_rapid_042e_avg_hero_pm = (
        hero_rapid_042e_per_min / max(len(hero_actors), 1)
    )
    def peak_rate(counts, actors):
        actor = max(actors, key=counts.__getitem__, default=None)
        count = counts[actor]
        return (actor if count else None), count / duration_min

    hero_rapid_042e_max_hero_actor, hero_rapid_042e_max_hero_pm = peak_rate(
        hero_rapid_042e_by_actor, hero_rapid_042e_by_actor)
    hero_rev_180_max_actor, hero_rev_180_max_pm = peak_rate(hero_rev_180_by_actor, hero_actors)
    hero_042e_err1_max_actor, hero_042e_err1_max_pm = peak_rate(hero_042e_err1_by_actor, hero_actors)
    hero_f9fb_stutter_max_actor, hero_f9fb_stutter_max_pm = peak_rate(hero_f9fb_stutter_by_actor, hero_actors)

    minion_03f9_per_min = minion_03f9_total / duration_min
    minion_0409_per_min = minion_0409_total / duration_min
    minion_03fb_per_min = minion_03fb_total / duration_min
    hero_0401_per_min = hero_0401_total / duration_min
    jungle_0478_per_min = jungle_0478_total / duration_min
    jungle_0478_dup_per_min = jungle_0478_dup_total / duration_min

    spurious_stop_0409_per_min = spurious_stop_0409_total / duration_min
    missing_destroy = {
        actor for actor, last in combat_child_last_ci.items()
        if actor not in destroyed_or_dead_entities and last < max_ci - 1
    }
    leaked_combat_children = [
        {
            "actor": a_c,
            "template": combat_child_tpl[a_c],
            "first_ci": combat_child_first_ci[a_c],
            "last_ci": last_ci_c,
        }
        for a_c, last_ci_c in sorted(combat_child_last_ci.items())
        if a_c in gauntlets.stale or (a_c in missing_destroy and a_c not in gauntlets.confirmed)
    ]
    leaked_pv_inf_buffs = [
        {
            "actor": tgt_b,
            "hero": hero_meta[tgt_b]["name"],
            "def": df_b,
            "uncancelled_count": len(insts_b),
        }
        for (tgt_b, df_b), insts_b in sorted(pv_inf_active.items())
        if len(insts_b) >= 2
    ]
    leaked_mutated_inf_buffs = [
        {
            "actor": tgt_m,
            "hero": hero_meta[tgt_m]["name"],
            "inst": inst_m,
            "def": inf_hero_buff_applied[(tgt_m, inst_m)][0],
            "t": round(inf_hero_buff_applied[(tgt_m, inst_m)][1], 2),
        }
        for tgt_m, inst_m in sorted(inf_hero_buff_mutated)
        if (tgt_m, inst_m) not in inf_hero_buff_cancelled
        and inf_hero_buff_applied[(tgt_m, inst_m)][1] < t_max - 10.0
    ]

    cancel_043c_loops: List[dict] = []
    cancel_043c_max_3s = 0
    cancel_043c_max_pm = 0.0
    cancel_043c_max_actor: Optional[int] = None
    cancel_043c_max_slot: Optional[int] = None
    for (a_cl, sl_cl), ts_cl in sorted(hero_paired_043c_times.items()):
        ts_cl.sort()
        pm_cl = len(ts_cl) / duration_min
        if pm_cl > cancel_043c_max_pm:
            cancel_043c_max_pm = pm_cl
            cancel_043c_max_actor = a_cl
            cancel_043c_max_slot = sl_cl
        left_cl = 0
        best_3s_cl = 0
        for right_cl, ti_cl in enumerate(ts_cl):
            while ts_cl[left_cl] < ti_cl - 3.0:
                left_cl += 1
            best_3s_cl = max(best_3s_cl, right_cl - left_cl + 1)
        if best_3s_cl > cancel_043c_max_3s:
            cancel_043c_max_3s = best_3s_cl
        if best_3s_cl >= 4:
            cancel_043c_loops.append({
                "actor": a_cl,
                "hero": hero_meta[a_cl]["name"],
                "slot": sl_cl,
                "max_in_3s": best_3s_cl,
                "total_paired_cancels": len(ts_cl),
                "per_min": round(pm_cl, 1),
            })

    # Rise #14789/#15218: a minion shot retains the active 193 stacks.
    # Keep launch-based resets for towers without this wire evidence.
    # A long HP gap can still contain an uninterrupted chain of shield impacts.
    # Official turrets ramp 1.00x -> 1.625x -> 2.250x, so max >= 1.4 * first.
    turret_fresh_bursts: List[dict] = []
    turret_unramped_bursts: List[dict] = []
    turret_shielded_bursts: List[dict] = []
    windup_s = (
        BLITZ_TURRET_WINDUP_TICKS if standard_blitz else TURRET_WINDUP_TICKS
    ) / REPLAY_TICK_HZ
    for (turret_a, hero_a), pair_hits in turret_hero_hits_pair.items():
        all_t_hits = turret_hero_hits_all.get(turret_a, ())
        nonhero_t_list = turret_nonhero_hits.get(turret_a, ())
        nonhero_releases = turret_nonhero_releases.get(turret_a, ())
        nonhero_shot_list = list(turret_nonhero_shots.get(turret_a, ()))
        for t_w, tgt_w in turret_nonhero_windups.get(turret_a, ()):
            # A non-hero dying during turret windup before any 0x040D projectile leaves the barrel
            # aborts the shot without resetting the turret's hero ramp.
            died_before_release = any(
                t_w <= t_d < t_w + windup_s - 1e-5 for t_d in nonhero_death_times.get(tgt_w, ())
            )
            released_shot = any(
                rt_tgt == tgt_w and t_w <= rt <= t_w + windup_s + 0.05
                for rt, rt_tgt in nonhero_releases
            )
            if not (died_before_release and not released_shot):
                nonhero_shot_list.append(t_w)
        shots = turret_projectiles.get(turret_a, ())
        ramp = turret_ramps.get(turret_a)
        def witnessed_amp(when):
            return ramp and any(lo <= when < hi for lo, hi in zip(ramp.starts, ramp.expiries))

        reset_times = list(ramp.expiries) if ramp else []
        if not ramp or aral.enabled:
            reset_times.extend(t for t in (*nonhero_shot_list, *nonhero_t_list) if not witnessed_amp(t))
        resets = [*reset_times, *turret_unverified_shots[turret_a]]
        cur_burst: List[Tuple[float, float]] = []
        previous_cap = None

        def turret_reset_between(t_prev: float, t_next: float) -> bool:
            if release_reset(shots, t_prev, t_next):
                return True
            if ramp and (not aral.enabled or witnessed_amp(t_prev)):
                return any(t_prev < expiry <= t_next for expiry in ramp.expiries)
            if any(t_prev < t_nh < t_next for t_nh in nonhero_t_list):
                return True
            # Turret fired at a non-hero (0x0415 sel=0) before the next hero shot's launch
            # (~0.70s flight), resetting ramp even if the minion died before projectile impact.
            return any(t_prev - 0.15 < t_ns < t_next - 0.70 for t_ns in nonhero_shot_list)

        def flush_burst(b: List[Tuple[float, float]]) -> None:
            nonlocal previous_cap
            if len(b) < 3:
                return
            t0_b = b[0][0]
            # The stack follows the turret across hero targets.
            if any(
                t0_b - 5.0 <= th < t0_b - 1e-4
                and not turret_reset_between(th, t0_b)
                for th, _, _ in all_t_hits
            ):
                return
            first_d = b[0][1]
            if first_d <= 1.0:
                return
            max_d = max(d for _, d in b)
            absorbed = confirmed_turret_barrier(
                turret_a, hero_a, b, shots, all_t_hits, resets, hero_barriers, verified_barrier_losses,
                previous_cap, barrage, turret_evidence,
            )
            if absorbed is None:
                absorbed = confirmed_tony_opener(
                    hero_a, b[0], shots, all_t_hits, resets, tony_barrier_pairs.get(hero_a)
                )

            if absorbed and not absorbed.already_capped:
                first_d = absorbed.equivalent_opener or absorbed.damage

            ratio_b = max_d / first_d
            entry = {
                "turret": turret_a,
                "turret_tpl": entity_tpl.get(turret_a, 0),
                "hero": hero_a,
                "hero_name": hero_meta[hero_a]["name"],
                "t0": round(t0_b, 2),
                "hits": len(b),
                "first_dmg": round(first_d, 1),
                "max_dmg": round(max_d, 1),
                "ratio": round(ratio_b, 3),
            }
            if absorbed:
                entry.update(shielded_target=absorbed.target, shielded_damage=round(absorbed.damage, 3))

            elif ratio_b < 1.4:

                peak = turret_evidence.guarded_peak(
                    turret_a, hero_a, b, shots, all_t_hits, resets, hero_barriers
                )

                if peak is not None:
                    ratio_b = peak / first_d
                    entry.update(observed_ratio=entry["ratio"], unguarded_peak=round(peak, 3),
                                 ratio=round(ratio_b, 3))
            if (absorbed and absorbed.already_capped) or turret_already_at_cap(
                t0_b, [(t, pid) for t, pid, target in shots if target == hero_a], resets,
                hero_barriers[hero_a],
            ):
                turret_shielded_bursts.append(entry)
                return
            turret_fresh_bursts.append(entry)
            if ratio_b < 1.4:
                turret_unramped_bursts.append(entry)
            elif math.isclose(b[-1][1], first_d * 2.25, abs_tol=0.001):
                previous_cap = b[-1]

        for t_h, d_h in pair_hits:
            gap = bool(cur_burst) and t_h - cur_burst[-1][0] > 5.0
            # Extend only an isolated opener. Never merge two testable groups.
            if gap and len(cur_burst) == 1:
                gap = not turret_evidence.bridges(
                    hero_a, cur_burst[0], (t_h, d_h), shots, all_t_hits, resets
                )
            if cur_burst and (gap or turret_reset_between(cur_burst[-1][0], t_h)):
                flush_burst(cur_burst)
                cur_burst = []
            cur_burst.append((t_h, d_h))
        flush_burst(cur_burst)

    # Evaluate premature 0ms ranged bonus damage bursts (e.g. SAW C / Silvernail / Karas firing
    # >=50 crystal word=0x000A damage at the exact launch tick of 0x0415+0x040D, before the AA's
    # follow-up word=0x0005 bullet lands 100..650ms later with no intervening 0x040D).
    # Exclude coincidental delayed ability landings (e.g. Ringo C Hellfire Brew landing 1.75s
    # after targeted cast / homing projectile / detonation / >=3-target AoE explosion).
    premature_0ms_ranged_bonus: List[dict] = []
    seen_premature_keys: set = set()
    for ci_p, tp, sh, tg, cur_opd in hero_040d_fires:
        tkey = round(tp, 4)
        key = (ci_p, tkey, sh, tg)
        if key in seen_premature_keys or key not in aa_0415_ticks:
            continue
        bonuses = impact_000a_by_tick.get(key)
        if not bonuses:
            continue
        if (ci_p, tkey, sh) in det_prior_proj_ticks:
            continue

        if barrage.confirms(sh, tg, tp):
            continue
        if any(0.30 <= tp - ct <= 3.5 for ct in hero_tgt_abc_casts.get(sh, ())):
            continue
        if any(
            0.15 <= tp - th <= 3.5 and opd_prev != cur_opd
            for th, opd_prev in hero_040d_by_shooter.get(sh, ())
        ):
            continue
        if (
            len(impact_000a_tgts_by_tick.get((ci_p, tkey, sh), ())) >= 3
            and any(0.30 <= tp - ct <= 4.0 for ct in hero_all_abc_casts.get(sh, ()))
        ):
            continue
        # Exclude summon/trap hits (e.g. Petal Munions/Brambleboom seeds carrying def=422
        # PetalYummy, multi-bite >=2 same-tick hits, or delayed ground trap 0x0416 sel<=1 with
        # spawned child/zone) and periodic summon/DoT ticks hitting on non-AA ticks within +-2.0s.
        if any(w0 <= tp <= w1 for w0, w1 in summon_debuff_windows.get((sh, tg), ())):
            continue
        if len(bonuses) >= 2:
            continue
        if (
            any(0.30 <= tp - ct <= 4.0 for ct in hero_pt_ab_casts.get(sh, ()))
            and any(0.25 <= tp - zt <= 5.0 for zt in hero_child_or_zone_t.get(sh, ()))
        ):
            continue
        bonus_v0 = bonuses[0][0]
        if any(
            0.05 < abs(t2 - tp) <= 2.0
            and abs(v2 - bonus_v0) <= max(5.0, abs(bonus_v0) * 0.15)
            and (ci2, round(t2, 4), sh, tg) not in aa_0415_ticks
            for ci2, t2, v2 in impact_000a_all_hits.get((sh, tg), ())
        ):
            continue
        followups = [
            tf for tf in impact_0005_times.get((sh, tg), ())
            if 0.10 <= tf - tp <= 0.65
        ]
        if not followups:
            continue
        tf_first = min(followups)
        has_intervening_fire = any(
            tp + 0.01 < t2 <= tf_first for t2 in hero_040d_times.get((sh, tg), ())
        )
        if not has_intervening_fire and not piercing.confirms(sh, tg, tp, *bonuses[0]):
            seen_premature_keys.add(key)
            premature_0ms_ranged_bonus.append({
                "t": round(tp, 3),
                "shooter": sh,
                "hero": hero_meta[sh]["name"],
                "target": tg,
                "bonus_val": round(bonuses[0][0], 1),
                "bonus_ty": bonuses[0][1],
                "followup_dt_ms": round((tf_first - tp) * 1000),
            })

    # Contract Checks (PASS/FAIL)
    checks = {
        "walk_speed_excess_lt_10pct": {
            "pass": len(fast_segments_gt10) == 0,
            "value": f"{len(fast_segments_gt10)}/{len(walk_segments)} segs >+10% (max {max_excess_pct:+.1f}%)",
            "threshold": "0 normal mid-map segments exceeding +10% of StatBlock[18]",
        },
        "abs_walk_speed_within_cap": {
            "pass": (
                max_normal_obs_speed <= 7.5
                and max_opening_obs_speed <= 8.1
                and max_stat18_eff <= 7.5
            ),
            "value": (
                f"normal_max={max_normal_obs_speed:.2f}u/s (<=7.5), "
                f"opening_max={max_opening_obs_speed:.2f}u/s (<=8.1), "
                f"stat18_max={max_stat18_eff:.2f}u/s (<=7.5)"
            ),
            "threshold": "normal <= 7.5 u/s, opening <= 8.1 u/s, StatBlock[18] <= 7.5 u/s",
        },
        "ms18_rate_and_set_mode_clean": {
            "pass": hero_ms18_per_min <= 120.0 and hero_ms18_set1 <= 10,
            "value": f"{hero_ms18_total} hero 0x041C[18] ({hero_ms18_per_min:.1f}/min, {hero_ms18_set1} set_mode!=0)",
            "threshold": "<= 120.0/min hero 0x041C[18] and <= 10 set_mode!=0",
        },
        "stop_03fb_flag_zero": {
            "pass": stop_nonzero_flag == 0,
            "value": f"{stop_nonzero_flag}/{stop_total} nonzero flag",
            "threshold": "0 records with flag != 0",
        },
        "stop_03fb_no_same_tick_dup": {
            "pass": stop_hero_same_tick_dups == 0 and stop_same_tick_dups <= 1,
            "value": f"{stop_same_tick_dups} duplicate (tick,actor) stops ({stop_hero_same_tick_dups} hero)",
            "threshold": "0 hero same-tick duplicate 0x03FB (<=1 non-hero)",
        },
        "corr_042e_no_gt5u_snaps": {
            "pass": len(corr_large_jumps) == 0,
            "value": f"{len(corr_large_jumps)} jumps >5u (total={corr_total}, {corr_hz:.2f} Hz)",
            "threshold": "0 unexplained >5u 0x042E jumps",
        },
        "minion_corr_042e_no_backjump": {
            "pass": minion_corr_same_tick_dups == 0 and minion_corr_backjumps == 0,
            "value": f"{minion_corr_same_tick_dups} same-tick dups, {minion_corr_backjumps} back-jumps",
            "threshold": "0 non-hero same-tick duplicate or backwards 0x042E",
        },
        "minion_ms18_no_zero_overwrite": {
            "pass": minion_ms18_set1_zero == 0,
            "value": f"{minion_ms18_set1_zero} non-hero 0x041C[18] set_mode!=0 val==0.0",
            "threshold": "0 non-hero 0x041C[18] zero-overwrite frames",
        },
        "respawn_all_deaths_matched": {
            "pass": len(unmatched_deaths) == 0,
            "value": f"{len(unmatched_deaths)} unmatched deaths (deaths={total_hero_deaths}, respawns={total_hero_respawns})",
            "threshold": "0 hero 0x0430 deaths missing 0x0432 respawn",
        },
        "no_dead_hero_actions": {
            "pass": len(dead_hero_casts) == 0 and len(dead_hero_impacts) == 0,
            "value": f"{len(dead_hero_casts)} dead casts (0415/0416), {len(dead_hero_impacts)} dead dmg (>4s 041E)",
            "threshold": "0 casts (>0.2s) or damage (>4.0s) emitted by dead un-respawned heroes",
        },
        "impact_before_cast_lt_6pct": {
            "pass": before_cast_pct < 6.0,
            "value": f"{impact_before_cast}/{causal_denom} ({before_cast_pct:.1f}%)",
            "threshold": "< 6.0% of hero damage preceding cast in same tick",
        },
        "impact_0ms_or_before_lt_35pct": {
            "pass": same_tick_or_before_pct < 35.0,
            "value": f"{same_tick_total}/{causal_denom} ({same_tick_or_before_pct:.1f}%, delayed median={delayed_median_ms}ms)",
            "threshold": "< 35.0% same-tick/inverted hero damage",
        },
        "detonate_no_multi_pid": {
            "pass": det_multi_pids == 0,
            "value": f"{det_multi_pids} multi-detonated pids (of {len(det_per_pid)} unique)",
            "threshold": "0 projectiles detonated >1 time",
        },
        "detonate_0ms_lt_25pct": {
            "pass": det_same_tick_pct < 25.0 or det_total <= 6,
            "value": f"{det_same_tick_0ms}/{det_total} ({det_same_tick_pct:.1f}%)",
            "threshold": "< 25.0% 0ms fire-and-detonate",
        },
        "ability_no_rapid_recast_loop": {
            "pass": len(rapid_recast_loops) == 0,
            "value": f"{len(rapid_recast_loops)} looping skills (max 3s burst={max_3s_cast_burst})",
            "threshold": "0 skills with >=6 consecutive <=250ms casts or >=12 casts in 3s",
        },
        "enemy_casts_have_effects": {
            "pass": len(teams_missing_effects) == 0,
            "value": ", ".join(
                f"t{e['team']}:casts={e['abc_casts']}(alive={e['alive_cast_pct']}%),eff={e['real_effects_total']}(p={e['proj_real']},b={e['hero_spec_buffs']},fx={e['non_heal_pfx']})"
                for e in team_effect_summary
            ) or "no teams",
            "threshold": "every team with >=10 A/B/C casts has >=80% alive casts and >0 real hero effects",
        },
        "pfx_0419_no_heal_spam": {
            "pass": heal_pfx_count == 0,
            "value": f"{heal_pfx_count}x 0x4FD88F29 (total 0x0419={pfx_total}, {pfx_per_min:.1f}/min)",
            "threshold": "0x 0x4FD88F29 heal-PFX emissions",
        },
        "pfx_0419_rate_clean": {
            "pass": pfx_per_min <= 25.0,
            "value": f"{pfx_total} total ({pfx_per_min:.1f}/min)",
            "threshold": "<= 25.0 / min",
        },
        "zone_0421_rate_clean": {
            "pass": zone_per_min <= 5.0,
            "value": f"{zone_total} total ({zone_per_min:.1f}/min)",
            "threshold": "<= 5.0 / min",
        },
        "projectile_opd14_lt_5pct": {
            "pass": proj_opd14_pct <= 5.0,
            "value": f"{proj_opd14}/{proj_total} ({proj_opd14_pct:.1f}%)",
            "threshold": "<= 5.0% placeholder operand==14",
        },
        "checkpoint_attack_reveals_unique": attack_reveal_checkpoint_check(records),
        "barrier_fortified_delta_conservation": shield_balance_check(records),
        "buff_instance_lifecycle_valid": buff_lifecycle_check(records),
        "terrain_elevation_preserved": elevation_check(records),
        "flyout_0440_status_parameter_valid": status_flyout_check(records),
        "buff_0441_no_flood": {
            "pass": buff_0441_non_stack_per_min <= 15.0 and buff_0441_def61 == 0,
            "value": f"{buff_0441_non_stack} non-stack ({buff_0441_non_stack_per_min:.1f}/min, def61={buff_0441_def61}, raw={buff_0441_total})",
            "threshold": "<= 15.0/min non-stack 0x0441 and 0 def=61 duration floods",
        },
        "buff_0446_never_sent": {
            "pass": buff_0446_generic == 0,
            "value": f"{buff_0446_generic} generic 0x0446 (raw={buff_0446_total})",
            "threshold": "0 generic 0x0446 TimeoutBuff (excluding official callback defs 25/268/676/936)",
        },
        "impact_041e_no_microheal_flood": {
            "pass": (
                impact_microheal_self == 0
                and impact_microheal_per_min <= 5.0
                and impact_self_small_heal_per_min <= 20.0
            ),
            "value": (
                f"{impact_microheal_self} self <1.0, {impact_self_small_heal} self <10 "
                f"({impact_self_small_heal_per_min:.1f}/min <=20), "
                f"{impact_microheal_total}/{impact_pos_total} micro ({impact_microheal_per_min:.1f}/min)"
            ),
            "threshold": "0 self <1.0, <=20.0/min self <10 HP (no passive/fountain 0x041E flood), <=5.0/min micro",
        },
        "charges_0429_no_spam": {
            "pass": charges_0429_per_min <= 30.0 or verified_notes,
            "value": f"{charges_0429_total} total ({charges_0429_per_min:.1f}/min)",
            "threshold": "<= 30.0/min or verified Viola cycles with every other ammunition change accounted for",
            "verified_note_cycles": verified_notes,
        },
        "impact_crystal_ty_official": {
            "pass": unexplained_ty0_pct <= 5.0,
            "value": (f"{impact_000a_ty0}/{impact_000a_total} ty=0 ({impact_000a_ty0_pct:.1f}%), "
                      f"{weapon_components} weapon components, "
                      f"{unexplained_ty0}/{crystal_candidates} unexplained ({unexplained_ty0_pct:.1f}%)"),
            "threshold": "<= 5.0% ty=0 among negative word=0x000A hits outside verified weapon components",
        },
        "no_premature_0ms_ranged_bonus": {
            "pass": len(premature_0ms_ranged_bonus) == 0,
            "value": f"{len(premature_0ms_ranged_bonus)} premature 0ms ranged bonus bursts",
            "threshold": "0 premature 0ms word=0x000A (>=50 dmg) bursts on ranged 0x040D launch before 0x0005 lands",
        },
        "no_orphan_player_damage": {
            "pass": orphan_player_dmg_pct < 15.0,
            "value": f"{len(orphan_player_hits)}/{player_dmg_total} ({orphan_player_dmg_pct:.1f}%) orphan hits on player {player_actor}",
            "threshold": "< 15.0% player negative 0x041E lacking recent source visuals or active non-vis debuff",
        },
        "mana_res2_synced": {
            "pass": mana_hero_abc_casts < 3 or hero_res2_total > 0,
            "value": f"{hero_res2_total} hero 0x041D res[2] updates (mana_hero_casts={mana_hero_abc_casts})",
            "threshold": "> 0 hero 0x041D res[2] Energy updates when mana-using heroes cast (>=3 A/B/C casts)",
        },
        "hp_res0_no_micro_spam": {
            "pass": hero_res0_micro_per_min <= 10.0,
            "value": f"{hero_res0_micro_total} hero 0x041D res[0] <0.2 ({hero_res0_micro_per_min:.1f}/min)",
            "threshold": "<= 10.0/min hero 0x041D res[0] delta updates with 0 < |val| < 0.2",
        },
        "turret_damage_ramps_on_heroes": {
            "pass": len(turret_unramped_bursts) == 0,
            "value": (
                f"{len(turret_fresh_bursts) - len(turret_unramped_bursts)}/{len(turret_fresh_bursts)} fresh >=3-hit bursts ramped "
                f"(min_ratio={min((b['ratio'] for b in turret_fresh_bursts), default=0.0):.2f}x)"
                if turret_fresh_bursts
                else "0 fresh >=3-hit hero turret bursts (N/A)"
            ),
            "threshold": "all fresh >=3-hit turret bursts on a hero ramp max >= 1.4x first (official 1.00/1.625/2.25x)",
        },
        "hero_spawn_embedded_items_valid": {
            "pass": (
                len(hero_spawn_bad_items) == 0
                and (
                    item_grants_total == 0
                    or hero_spawn_gt60_total == 0
                    or hero_spawn_gt60_with_items > 0
                )
            ),
            "value": (
                f"{len(hero_spawn_bad_items)} bad slots, "
                f"t>60s 0x03F3 w/items={hero_spawn_gt60_with_items}/{hero_spawn_gt60_total} "
                f"(0x043D={item_grants_total})"
            ),
            "threshold": "0 malformed 0x03F3 item slots (count<=10, non-zero id/handle/stacks, unique handles) and t>60s keyframes carry items when 0x043D occurred",
        },
        "combat_child_and_pet_skin_nonzero": {
            "pass": len(child_pet_zero_skin) == 0,
            "value": f"{len(child_pet_zero_skin)}/{child_pet_spawn_total} combat-child/pet 0x03F2 with skin_hash==0",
            "threshold": "0 CombatChildTemplate / pet 0x03F2 spawns with EMPTY_SKIN (skin_hash==0)",
        },
        "no_child_only_buff_on_hero": {
            "pass": len(child_only_buff_on_hero) == 0,
            "value": f"{len(child_only_buff_on_hero)} child-only crash buffs on heroes",
            "threshold": "0 child-only controller buffs (e.g. def=712) applied to hero actors",
        },
        "churnwalker_chain_source_valid": {
            "pass": len(churn_chain_invalid_src) == 0,
            "value": f"{len(churn_chain_invalid_src)}/{churn_chain_total} invalid Churnwalker chain (775/777) sources",
            "threshold": "all 0x043E/0x043F def=775/777 buffs reference a valid non-zero hero source",
        },
        "hero_respawn_0432_paired_with_0430": {
            "pass": len(orphan_respawns_0432) == 0,
            "value": f"{len(orphan_respawns_0432)}/{total_hero_respawns} unpaired hero 0x0432 respawns (missing prior 0x0430)",
            "threshold": "0 hero 0x0432 respawns without a preceding 0x0430 death (prevents client MinimapIcon slot leak / next-match SIGSEGV)",
        },
        "turret_rotates_via_0415_selectors": {
            "pass": turret_0415_sel0 == 0 or turret_0415_sel1 > 0,
            "value": f"sel0={turret_0415_sel0}, sel1={turret_0415_sel1}, sel2={turret_0415_sel2}, sel3={turret_0415_sel3}",
            "threshold": "turrets emitting 0x0415(sel=0) attacks must also emit 0x0415(sel=1 RotateTowardsTarget)",
        },
        "hero_no_rapid_042e_glide_spam": {
            "pass": hero_rapid_042e_max_hero_pm <= 15.0 and hero_rapid_042e_avg_hero_pm <= 8.0,
            "value": (
                f"{hero_rapid_042e_total} rapid(<=0.35s) hero 0x042E "
                f"({hero_rapid_042e_per_min:.1f}/min total, avg={hero_rapid_042e_avg_hero_pm:.1f}/hero/min, "
                f"max={hero_rapid_042e_max_hero_pm:.1f}/min"
                + (
                    f" on {hero_rapid_042e_max_hero_actor}:{hero_meta[hero_rapid_042e_max_hero_actor]['name']})"
                    if hero_rapid_042e_max_hero_actor is not None
                    else ")"
                )
            ),
            "threshold": "max_hero <= 15.0/min and avg_hero <= 8.0/min rapid (<=0.35s) hero 0x042E glide pulls",
        },
        "minion_no_pursue_or_teleport_spam": {
            "pass": (
                minion_03f9_total == 0
                and minion_0409_per_min <= 5.0
                and minion_03fb_per_min <= 5.0
            ),
            "value": (
                f"03F9={minion_03f9_total} ({minion_03f9_per_min:.1f}/m ==0), "
                f"0409={minion_0409_total} ({minion_0409_per_min:.1f}/m <=5), "
                f"03FB={minion_03fb_total} ({minion_03fb_per_min:.1f}/m <=5)"
            ),
            "threshold": "unowned lane minions: 0 0x03F9, <= 5.0/min 0x0409, <= 5.0/min 0x03FB",
        },
        "hero_no_spurious_0401_facedir": {
            "pass": hero_0401_total == 0,
            "value": f"{hero_0401_total} hero 0x0401 ActionFaceDir ({hero_0401_per_min:.1f}/min)",
            "threshold": "0 hero 0x0401 ActionFaceDir emissions (official sends 0x0401 only on Jungle/Sentry)",
        },
        "jungle_no_0478_spam": {
            "pass": jungle_0478_per_min <= 10.0 and jungle_0478_dup_per_min <= 2.0,
            "value": (
                f"{jungle_0478_total} total ({jungle_0478_per_min:.1f}/min <=10), "
                f"dup={jungle_0478_dup_total} ({jungle_0478_dup_per_min:.1f}/min <=2, "
                f"static_dup={jungle_0478_static_dup_total})"
            ),
            "threshold": "<= 10.0/min total 0x0478 and <= 2.0/min consecutive same-phase repeats (dt>0.5s)",
        },
        "hero_no_oscillation_or_large_042e_drift": {
            "pass": (
                hero_rev_180_max_pm <= 12.0
                and hero_042e_err1_max_pm <= 1.0
                and hero_f9fb_stutter_max_pm <= 5.0
            ),
            "value": (
                f"rev180_max={hero_rev_180_max_pm:.1f}/m (<=12"
                + (
                    f" on {hero_rev_180_max_actor}:{hero_meta[hero_rev_180_max_actor]['name']}), "
                    if hero_rev_180_max_actor is not None
                    else "), "
                )
                + f"042e_err>1u_max={hero_042e_err1_max_pm:.1f}/m (<=1.0"
                + (
                    f" on {hero_042e_err1_max_actor}:{hero_meta[hero_042e_err1_max_actor]['name']}), "
                    if hero_042e_err1_max_actor is not None
                    else "), "
                )
                + f"f9fb_stut_max={hero_f9fb_stutter_max_pm:.1f}/m (<=5.0"
                + (
                    f" on {hero_f9fb_stutter_max_actor}:{hero_meta[hero_f9fb_stutter_max_actor]['name']})"
                    if hero_f9fb_stutter_max_actor is not None
                    else ")"
                )
            ),
            "threshold": "per-hero <= 12.0/min 180-deg reversals (<=0.6s), <= 1.0/min 0x042E err>1.0u, <= 5.0/min 0x03F9<->0x03FB (<=0.20s)",
        },
        "hero_no_spurious_stop_0409_blink": {
            "pass": spurious_stop_0409_sub5u == 0 and spurious_stop_0409_per_min <= 0.5,
            "value": (
                f"{spurious_stop_0409_total} spurious stop-0x0409 "
                f"({spurious_stop_0409_per_min:.1f}/min <=0.5, sub5u_or_player={spurious_stop_0409_sub5u} ==0)"
            ),
            "threshold": "0 <=5u/player spurious same-tick 0x0409+0x03FB blinks and <=0.5/min total outside AoI/respawn/cast/recall",
        },
        "combat_children_and_infinite_buffs_cleaned": {
            "pass": (
                len(leaked_combat_children) == 0
                and len(leaked_pv_inf_buffs) == 0
                and len(leaked_mutated_inf_buffs) == 0
            ),
            "value": (
                f"dropped_children={len(leaked_combat_children)}, "
                f"leaked_pv_inf={len(leaked_pv_inf_buffs)}, "
                f"mutated_inf_no_0445={len(leaked_mutated_inf_buffs)}"
            ),
            "threshold": "0 combat children without a witnessed end or restored after expiry, 0 accumulated (>=2) uncancelled persistent visual infinite buffs, 0 0x0441-mutated infinite buffs missing 0x0445",
        },
        "hero_no_043c_cast_cancel_loop": {
            "pass": len(cancel_043c_loops) == 0 and cancel_043c_max_pm <= 5.0,
            "value": (
                f"{len(cancel_043c_loops)} looping skills (max_3s={cancel_043c_max_3s} <4, "
                f"max_rate={cancel_043c_max_pm:.1f}/m <=5.0"
                + (
                    f" on {cancel_043c_max_actor}:{hero_meta[cancel_043c_max_actor]['name']}[sel={cancel_043c_max_slot}])"
                    if cancel_043c_max_actor is not None
                    else ")"
                )
            ),
            "threshold": "0 hero skills (slot<=5) with >=4 paired cast->0x043C (<=0.65s) cancels in 3s and max paired rate <= 5.0/min",
        },
    }

    if rise_scene_chunks:
        checks["rise_scene_actors"] = rise_scene_check(
            records, rise_scene_chunks, simulation_clock=source_kind == "manifest:5v5_bots_solo",
        )
    if strict_advisories:
        for check in checks.values():
            check["pass"] = check["pass"] and not check.get("advisory")
    overall_pass = all(c["pass"] for c in checks.values())
    passed_count = sum(1 for c in checks.values() if c["pass"])

    return {
        "target": str(target),
        "source_kind": source_kind,
        "chunks": len(files),
        "records": len(records),
        "duration_s": round(duration_s, 3),
        "heroes": [hero_meta[a] for a in hero_actors],
        "overall_pass": overall_pass,
        "passed_checks": passed_count,
        "total_checks": len(checks),
        "checks": checks,
        "metrics": {
            "movement": {
                "walk_segments_evaluated": len(walk_segments),
                "walk_segments_over_10pct_fast": len(fast_segments_gt10),
                "walk_median_ratio": round(median_ratio, 3),
                "walk_max_excess_pct": round(max_excess_pct, 1),
                "walk_max_normal_obs_speed": round(max_normal_obs_speed, 3),
                "walk_max_opening_obs_speed": round(max_opening_obs_speed, 3),
                "opening_max_including_action_speed": max((s["obs_speed"] for s in opening_segments), default=0.),
                "stat18_max_eff_speed": round(max_stat18_eff, 3),
                "stat18_max_eff_actor": max_stat18_actor,
                "hero_ms18_041c_total": hero_ms18_total,
                "hero_ms18_041c_set1": hero_ms18_set1,
                "minion_ms18_041c_set1_zero": minion_ms18_set1_zero,
                "minion_corr_042e_same_tick_dups": minion_corr_same_tick_dups,
                "minion_corr_042e_backjumps": minion_corr_backjumps,
                "top_fast_segments": fast_segments_gt10[:8],
                "stop_03fb_total": stop_total,
                "stop_03fb_nonzero_flag": stop_nonzero_flag,
                "stop_03fb_same_tick_dups": stop_same_tick_dups,
                "stop_03fb_hero_same_tick_dups": stop_hero_same_tick_dups,
                "corr_042e_total": corr_total,
                "corr_042e_hero": corr_hero,
                "corr_042e_nonhero": corr_nonhero,
                "corr_042e_hz": round(corr_hz, 2),
                "corr_042e_gt5u_jumps": len(corr_large_jumps),
                "corr_042e_idris_exits": weapon_actions.exit_corrections,
                "corr_042e_aral_reveals": len(aral_reveals),
                "corr_042e_aral_reveal_jumps": len(aral_reveal_jumps),
                "sample_aral_reveal_jumps": aral_reveal_jumps[:8],
                "hero_rapid_042e_total": hero_rapid_042e_total,
                "hero_rapid_042e_per_min": round(hero_rapid_042e_per_min, 2),
                "hero_rapid_042e_avg_hero_per_min": round(hero_rapid_042e_avg_hero_pm, 2),
                "hero_rapid_042e_max_hero_per_min": round(hero_rapid_042e_max_hero_pm, 2),
                "hero_rapid_042e_max_hero_actor": hero_rapid_042e_max_hero_actor,
                "minion_03f9_total": minion_03f9_total,
                "minion_03f9_per_min": round(minion_03f9_per_min, 2),
                "minion_0409_total": minion_0409_total,
                "minion_0409_per_min": round(minion_0409_per_min, 2),
                "minion_03fb_total": minion_03fb_total,
                "minion_03fb_per_min": round(minion_03fb_per_min, 2),
                "hero_0401_total": hero_0401_total,
                "hero_0401_per_min": round(hero_0401_per_min, 2),
                "jungle_0478_total": jungle_0478_total,
                "jungle_0478_per_min": round(jungle_0478_per_min, 2),
                "jungle_0478_dup_total": jungle_0478_dup_total,
                "jungle_0478_dup_per_min": round(jungle_0478_dup_per_min, 2),
                "jungle_0478_static_dup_total": jungle_0478_static_dup_total,
                "hero_rev_180_max_per_min": round(hero_rev_180_max_pm, 2),
                "hero_rev_180_max_actor": hero_rev_180_max_actor,
                "hero_042e_err1_max_per_min": round(hero_042e_err1_max_pm, 2),
                "hero_042e_err1_max_actor": hero_042e_err1_max_actor,
                "hero_f9fb_stutter_max_per_min": round(hero_f9fb_stutter_max_pm, 2),
                "hero_f9fb_stutter_max_actor": hero_f9fb_stutter_max_actor,
                "sample_hero_042e_err1": hero_042e_err1_samples[:6],
                "spurious_stop_0409_total": spurious_stop_0409_total,
                "spurious_stop_0409_sub5u": spurious_stop_0409_sub5u,
                "spurious_stop_0409_per_min": round(spurious_stop_0409_per_min, 2),
                "sample_spurious_stop_0409": spurious_stop_0409_samples[:6],
                "top_corr_jumps": sorted(corr_large_jumps, key=lambda x: -x["dist"])[:8],
            },
            "respawn": {
                "hero_deaths": total_hero_deaths,
                "hero_respawns": total_hero_respawns,
                "unmatched_deaths": unmatched_deaths,
                "orphan_respawns_0432": orphan_respawns_0432,
                "dead_hero_casts": len(dead_hero_casts),
                "dead_hero_impacts_gt4s": len(dead_hero_impacts),
                "sample_dead_casts": dead_hero_casts[:6],
                "sample_dead_impacts": dead_hero_impacts[:6],
            },
            "combat": {
                "hero_damage_total": impact_hero_dmg_total,
                "impact_before_cast_same_tick": impact_before_cast,
                "impact_before_cast_pct": round(before_cast_pct, 1),
                "impact_same_tick_after": impact_same_tick_after,
                "impact_0ms_or_before_pct": round(same_tick_or_before_pct, 1),
                "impact_delayed_count": len(impact_delayed_ms),
                "impact_delayed_median_ms": delayed_median_ms,
                "impact_word_0005_pct": round(word_0005_pct, 1),
                "impact_word_distinct": len(impact_word_hist),
                "detonate_total": det_total,
                "detonate_unique_pids": len(det_per_pid),
                "detonate_multi_pids": det_multi_pids,
                "detonate_same_tick_0ms": det_same_tick_0ms,
                "detonate_same_tick_pct": round(det_same_tick_pct, 1),
                "rapid_recast_loops": rapid_recast_loops,
                "max_3s_cast_burst": max_3s_cast_burst,
                "team_effect_summary": team_effect_summary,
                "init_cooldown_048a": init_cd_total,
                "cancel_ability_043c": cancel_ab_total,
                "cancel_043c_loops": cancel_043c_loops[:8],
                "cancel_043c_max_3s": cancel_043c_max_3s,
                "cancel_043c_max_per_min": round(cancel_043c_max_pm, 2),
                "charges_0429_total": charges_0429_total,
                "charges_0429_per_min": round(charges_0429_per_min, 2),
                "charges_0429_by_owner": [
                    {
                        "actor": actor, "slot": slot, "total": counts["total"],
                        "repeated": counts["repeated"], "decreases": counts["decreases"],
                        "increases": counts["increases"], "other_modes": counts["other_modes"],
                    }
                    for (actor, slot), counts in sorted(charge_updates.items())
                ],
                "buff_0441_total": buff_0441_total,
                "buff_0441_earned_refreshes": sum(aral.refreshes.values()),
                "buff_0441_per_min": round(buff_0441_per_min, 2),
                "buff_0441_non_stack": buff_0441_non_stack,
                "buff_0441_non_stack_per_min": round(buff_0441_non_stack_per_min, 2),
                "buff_0441_def61": buff_0441_def61,
                "buff_0441_top_defs": [
                    {"def": k, "count": v} for k, v in buff_0441_by_def.most_common(6)
                ],
                "buff_0446_total": buff_0446_total,
                "buff_0446_generic": buff_0446_generic,
                "buff_0446_top_defs": [
                    {"def": k, "count": v} for k, v in buff_0446_by_def.most_common(6)
                ],
                "impact_pos_total": impact_pos_total,
                "impact_microheal_total": impact_microheal_total,
                "impact_microheal_self": impact_microheal_self,
                "impact_microheal_per_min": round(impact_microheal_per_min, 2),
                "impact_self_small_heal": impact_self_small_heal,
                "impact_self_small_heal_per_min": round(impact_self_small_heal_per_min, 2),
                "impact_000a_total": impact_000a_total,
                "impact_000a_ty0": impact_000a_ty0,
                "impact_000a_ty0_pct": round(impact_000a_ty0_pct, 2),
                "impact_000a_amael_dash": weapon_actions.hits[AMAEL_TEMPLATE],
                "impact_000a_idris_sweep": weapon_actions.hits[IDRIS_TEMPLATE],
                "impact_000a_unexplained_ty0": unexplained_ty0,
                "impact_000a_unexplained_ty0_pct": round(unexplained_ty0_pct, 2),
                "premature_0ms_ranged_bonus_count": len(premature_0ms_ranged_bonus),
                "sample_premature_0ms_ranged_bonus": premature_0ms_ranged_bonus[:6],
                "player_actor": player_actor,
                "player_dmg_total": player_dmg_total,
                "joule_confirmed_player_hits": joule.confirmed_hits,
                "orphan_player_dmg_count": len(orphan_player_hits),
                "warhawk_confirmed_player_hits": len(warhawk_backed),
                "orphan_player_dmg_pct": round(orphan_player_dmg_pct, 2),
                "sample_orphan_player_hits": orphan_player_hits[:6],
                "mana_hero_abc_casts": mana_hero_abc_casts,
                "hero_res2_total": hero_res2_total,
                "hero_res0_micro_total": hero_res0_micro_total,
                "hero_res0_micro_per_min": round(hero_res0_micro_per_min, 2),
                "turret_fresh_bursts": turret_fresh_bursts[:8],
                "turret_shielded_bursts": turret_shielded_bursts[:8],
                "turret_unramped_bursts": turret_unramped_bursts[:8],
                "turret_0415_by_sel": {str(k): v for k, v in sorted(turret_0415_by_sel.items())},
                "item_grants_total": item_grants_total,
                "hero_spawn_gt60_total": hero_spawn_gt60_total,
                "hero_spawn_gt60_with_items": hero_spawn_gt60_with_items,
                "hero_spawn_bad_items": hero_spawn_bad_items[:6],
                "child_pet_spawn_total": child_pet_spawn_total,
                "combat_children_without_destroy": len(missing_destroy),
                "gauntlet_warnings_formed": len(gauntlets.confirmed),
                "gauntlet_warnings_restored_late": len(gauntlets.stale),
                "child_pet_zero_skin": child_pet_zero_skin[:6],
                "child_only_buff_on_hero": child_only_buff_on_hero[:6],
                "churn_chain_total": churn_chain_total,
                "churn_chain_invalid_src": churn_chain_invalid_src[:6],
                "leaked_combat_children": leaked_combat_children[:6],
                "leaked_pv_inf_buffs": leaked_pv_inf_buffs[:6],
                "leaked_mutated_inf_buffs": leaked_mutated_inf_buffs[:6],
                "hero_spawn_total": hero_spawn_count,
                "hero_spawn_with_items": hero_spawn_with_items,
            },
            "vfx": {
                "pfx_0419_total": pfx_total,
                "pfx_0419_per_min": round(pfx_per_min, 2),
                "heal_pfx_4fd88f29": heal_pfx_count,
                "pfx_0419_top_hashes": [
                    {"hash": f"0x{k:08X}", "count": v} for k, v in pfx_keys.most_common(10)
                ],
                "zone_0421_total": zone_total,
                "zone_0421_per_min": round(zone_per_min, 2),
                "projectile_total": proj_total,
                "projectile_opd14": proj_opd14,
                "projectile_opd14_pct": round(proj_opd14_pct, 2),
                "projectile_top_operands": [
                    {"operand": k, "count": v} for k, v in proj_opd_hist.most_common(10)
                ],
            },
        },
    }


def print_report(result: dict) -> None:
    status = "PASS" if result["overall_pass"] else "FAIL"
    print(
        f"=== [{status}] {result['target']} "
        f"({result['source_kind']}, {result['chunks']} chunks, {result['records']} recs, "
        f"{result['duration_s']:.1f}s) — {result['passed_checks']}/{result['total_checks']} checks passed ==="
    )
    heroes_str = ", ".join(
        f"{h['actor']}:{h['name']}(t{h['team']},s{h['slot']})" for h in result["heroes"]
    )
    print(f"Heroes: {heroes_str}")
    for name, info in result["checks"].items():
        tag = "PASS" if info["pass"] else "FAIL"
        print(f"  [{tag}] {name:<32} {info['value']}")
        if info.get("advisory"):
            print(f"  [NOTE] {name:<32} {info['advisory']}")

    for group in result["metrics"].values():
        for name, values in group.items():
            if isinstance(values, list) and values:
                print(f"  {name}")
                for row in values:
                    print("    ", json.dumps(row, ensure_ascii=False))


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Verify VGR wire-protocol contract (movement, combat causality, VFX cleanliness)."
    )
    parser.add_argument("targets", nargs="+", type=Path, help="One or more replay directories or `.vgr` files")
    parser.add_argument("--include-partial", action="store_true", help="Include .vgr.partial chunks when scanning directories")
    parser.add_argument("--json", type=str, default=None, help="Write JSON report to file path (or '-' for stdout)")
    parser.add_argument("--strict-advisories", action="store_true",
                        help="Treat known protocol defects reported as advisories as failed checks")
    parser.add_argument("--strict", action="store_true", help="Exit non-zero if any target fails any check")
    args = parser.parse_args()

    results = [
        verify_replay(t, include_partial=args.include_partial, strict_advisories=args.strict_advisories)
        for t in args.targets
    ]

    if args.json == "-":
        print(json.dumps(results if len(results) > 1 else results[0], indent=2))
    else:
        for i, res in enumerate(results):
            if i:
                print()
            print_report(res)
        if args.json:
            Path(args.json).write_text(
                json.dumps(results if len(results) > 1 else results[0], indent=2),
                encoding="utf-8",
            )

    if args.strict and any(not r["overall_pass"] for r in results):
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

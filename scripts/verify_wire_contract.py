#!/usr/bin/env python3
"""Read-only VGR wire-contract verifier for OpenHalcyon & official Vainglory replays.

Validates seven protocol contract pillars against a host manifest, a single
connection directory, an official chunk directory or an individual VGR file.
Directory scans include short opening and terminal chunks with `--include-partial`.

1. Movement Consistency & Absolute Speed Caps:
   - Per-hero continuous normal-walk segments (excluding dashes 0x0403, teleports 0x0409,
     deaths/respawns 0x0430/0x0432, item actives 0x044C, and spawn-stage boost windows):
     measured speed vs client-known `StatBlock.stat[18]` (`< 10%` excess target),
     absolute normal walk cap (`<= 7.5 u/s`, aligned with `StatBlock[18]`), opening walk cap
     (`<= 8.1 u/s`), and `StatBlock[18]` effective speed cap (`<= 7.5 u/s`).
   - Hero `0x041C[18]` emission rate cap (`<= 120/min`, `set_mode != 0` `<= 10`).
   - Hero `0x0401 ActionFaceDir`: `0` emissions (official sends `0x0401` only for Jungle/Sentry).
   - `0x03FB StopActor`: non-zero `flag` count and same-tick duplicate count.
   - `0x042E MoveToCorrection`: total count, emission rate (Hz), abnormal >5u
     unexplained snaps/pulls, rapid `<= 0.35s` hero glide-pull spam
     (`max_hero <= 15.0/min` and `avg_hero <= 8.0/min`), and hero oscillation /
     interpolated drift (`<= 12.0/min` 180° reversals `<=0.6s`, `<= 1.0/min` `0x042E`
     client-interpolated `err > 1.0u`, `<= 5.0/min` `0x03F9<->0x03FB <=0.20s` stutters).
   - `0x0409 TeleportTo`: zero spurious mid-walk stop teleports (`0x0409` same-tick with
     `0x03FB` on an already-visible hero outside recall/respawn/blink-cast windows).
   - Turret rotation (`0x0415`): whenever turrets fire (`sel=0`), they also emit
     `sel=1 (RotateTowardsTarget)`.

2. Minion Movement Cleanliness:
   - Non-hero same-tick duplicate / backwards `0x042E` jumps == 0.
   - Non-hero `0x041C[18] set_mode!=0 val==0.0` overwrite == 0.
   - Unowned lane minions (`MINION_TEMPLATES`): `0` `0x03F9` (`MoveToTarget`/pursue),
     `0x0409` (`TeleportTo`) `<= 5.0/min`, and `0x03FB` (`StopActor`) `<= 5.0/min`.

3. Respawn Completeness & Dead-Hero Action Gate:
   - Every hero `0x0430` death (with more than its `0x0433` respawn timer `+ 5s` grace
     remaining, or `50s` fallback when no `0x0433` is present, or followed by actions)
     has a subsequent `0x0432` respawn.
   - Every hero `0x0432` respawn is strictly paired with a preceding `0x0430` death
     (`0x0431` never substitutes for `0x0430`; prevents client global `MinimapIcon`
     pool leak causing next-match frame-1 `SIGSEGV`).
   - Zero `0x0415`/`0x0416` casts (>0.2s) or unexplained `0x041E` damage (>4.0s) from dead heroes.

4. Combat Causal Ordering & Damage Visibility:
   - Hero `0x041E HealthImpact` (damage) timing relative to caster's `0x0415`/`0x0416`:
     same-tick-before-cast count, same-tick 0ms ratio, delayed hit median (ms).
   - `0x0410 DetonateProjectile`: same-tick 0ms fire-and-detonate count and
     multi-detonated projectile IDs.
   - Track all `word=0x000A` hits and retain the `ty=0` cap of 5.0% after
     excluding verified Amael dash and Idris sweep weapon components.
   - Zero premature 0ms `word=0x000A` (`>=50 dmg`) bonus bursts on ranged `0x040D` launch
     before the follow-up `word=0x0005` hit arrives (`100..650ms` later).
   - Player damage visual backing: `< 15.0%` orphan negative `0x041E` hits on player `1500`
     lacking recent source visuals (`>2.0s` or unbacked multi-tick channel `>0.45s`) and
     lacking an active non-visibility debuff from `src` on player.

5. Ability Recast Anti-Loop & Team Effect Presence:
   - Zero rapid recast loops on hero skills (`sel <= 3`: `>= 6` casts at `<= 0.25s` or
     `>= 12` casts in `3.0s`).
   - Zero `0x043C CancelAbility` cast-cancel loops (0 hero `(actor, slot <= 5)` skills with
     `>= 4` paired `cast -> 0x043C (<= 0.65s)` cancels in `3.0s`, and max paired rate `<= 5.0/min`).
   - Every active team (`>= 10` A/B/C casts) emits real hero effects (non-opd14
     projectiles, hero-specific buffs `def >= 301`, or non-heal `0x0419`) while alive.

6. VFX & Projectile Cleanliness:
   - `0x0419 PlayPfxAtLocation`: total count, rate/min, top effect keys, and explicit
     `0x4FD88F29` heal-PFX spam detector.
   - `0x0421 CreateZoneOfControl`: total count and rate/min.
   - `0x040D`/`0x040E`/`0x040F`: placeholder `operand == 14` count and percentage.

7. Buff, Charge, Regen & Numeric Fidelity Cleanliness:
   - `0x0441 ModifyBuffDuration`: non-stack-refresh rate `<= 15.0/min` and `0` `def=61` floods.
   - Each seek checkpoint keeps at most one self attack reveal per actor and definition
     (`61` or `66`), traced to a compact live application with duration `0x4066`.
   - `0x0446 TimeoutBuff`: `0` generic buff timeout emissions (excluding official callback defs).
   - `0x041E HealthImpact`: `0` self-regen micro-heals (`src==tgt`, `0 < val < 1.0`) and total
     micro-heal rate `<= 5.0/min`.
   - `0x0429 ModifyAbilityCharges`: rate `<= 30.0/min` or a complete spend/recharge trace for both Viola notes.
   - `0x041D res[2]` Energy sync: `> 0` hero energy updates whenever mana-using heroes cast.
   - `0x041D res[0]` HP micro-spam: `0 < |val| < 0.2` delta updates `<= 10.0/min`.
   - Fresh turret bursts of at least three hero hits reach `max >= 1.4 * first`.
     Rise buff 193 persists across minion shots until expiry. Other turrets reset
     on a non-hero target switch or more than five seconds of inactivity.
   - Jungle minimap spawn phase (`0x0478`): `<= 10.0/min` total and `<= 2.0/min` consecutive
     same-phase repeats (`dt > 0.5s`; official emits only on real phase changes, `0` keyframe repeats).
   - `0x03F3` embedded items: valid `item_count <= 10`, non-zero ids/handles/stacks, unique
     handles per packet, and mid/late (`t > 60s`) keyframes carry items when `0x043D` occurred.
   - `0x03F2` combat-child/pet skins: zero `skin_hash == 0` (`EMPTY_SKIN`) on `CombatChildTemplate`s.
   - Crash-buff & cleanup safety: zero child-only buffs (e.g. `def=712`) on heroes,
     Churnwalker chains (`def=775/777`) always reference a valid non-zero hero `source`,
     combat children have a witnessed end (including Gauntlet formation),
     expired warnings never reappear, and infinite-duration
     persistent visual/form/shield buffs do not accumulate uncancelled instances.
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
from wire_landings import (
    GUST, ISHTAR, KARAS, KARAS_BASICS, KESTREL_BASIC, GLIMMER_MUZZLE, MAGNUS, SAMUEL, SAMUEL_BASIC, SAMUEL_BOLT,
    END, LAUNCH, SAMUEL_MUZZLE, SAMUEL_SPEED, GUST_MUZZLE, GUST_SPEED, GUST_REACH,
    LandingEvidence, first_gust_contact, ground_gust, moving_tendril, paired_bolts,
    samuel_rays, second_wand_contact, twin_bolt_contacts,
)
from wire_piercing import PiercingEvidence, TENDRILS, TENDRIL_REACH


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
BENEDICTION_COOLDOWN = 0x2985E68E
GRACE_GUARD_OMNI = 923
GRACE_INTERVENTION = 931
TALENT_BONUS_DEFENSE = 2
INTERVENTION_GUARD_BITS = 0x3F33  # binary16 1.8 s
INTERVENTION_RELEASE_TICKS = 35
GRACE_PASSIVE_REDUCTION = 0.08
GRACE_PASSIVE_CP, GRACE_PASSIVE_CAP = .0005, .2  # Ability__Grace__A PASSIVE_DR
GRACE_GUARD_REDUCTION = 0.4
BENEDICTION_ALLY_REDUCTION = GRACE_GUARD_REDUCTION * .65
KINETIC_TEMPLATE = 420
KINETIC_TRACER_PROFILE, KINETIC_TRACER = 0x52913ACF, 143
TRACER_MAX_STACKS, TRACER_DAMAGE_PER_STACK = 4, 18.
JOULE_REAR_SIDE = .75
HERO_ARMOR_PIERCE_OFFSET = 238
CRYSTAL_POWER, ARMOR_PIERCE = 5, 9
CATHERINE_STORMGUARD = 373
STORMGUARD_THRESHOLD = .075  # Ability__Catherine__B Base_Health_Threshold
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
METAL_JACKET = 471
FOLD_BASE_TURRET, FOLD_BASE_WEAPON = 369, 300.
FOLD_MIDDLE_TURRET, FOLD_MIDDLE_WEAPON = 370, 250.
FOLD_OUTER_TURRET, FOLD_OUTER_WEAPON = 371, 200.
FOLD_VAIN_TURRET, FOLD_VAIN_WEAPON = 372, 300.
BLITZ_TURRET, BLITZ_TURRET_WEAPON = 300, 300.
LIVING_ARMOR_FULL = .70
JACKET_REDUCTION = .15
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


class SkaarfBurns:
    """Follow the burn a dead Skaarf leaves on a target.

    A caster's death does not cancel effects it already released. In official
    ARAL 8033dd36, actor 1503 dies at record 6876 and its ability still hits five
    targets at records 8567-8585, before the respawn at 8947. Retail
    2becf48d #4565..66 and #4621..22 pair Skaarf's four-second 493
    with a 0.4 s 489 on the same victim, followed by 00100100 damage
    (#4670, #4762, #4832). Fold serializes the slow first.
    """

    TEMPLATE = 255
    POOL_TEMPLATE = 375
    CONTACT = struct.pack(">HBB", CRYSTAL_IMPACT_WORD, 1, 0)
    WEAPON = struct.pack(">HB", BASIC_ATTACK_IMPACT_WORD, 0)
    BURN = bytes.fromhex("00100100")
    SECONDS = 4.0
    POOL_MAX_SECONDS = 5.0
    GOOP_SLOW, GOOP_IGNITED, FAN_THE_FLAMES, POOL_LIFETIME = 489, 492, 493, 39
    OIL, OIL_SLOW, BASIC = 491, 488, 104
    GOOP_COOLDOWN_KEY = 0x50996529
    GOOP_RANK_FOUR_DEBIT = 0x40D80000  # 6.75 s

    @classmethod
    def blitz_ignition(cls, rows, i, actor, target, damage, followup):
        """Separate the first Goop explosion from an overlapping ranged attack."""
        # Retail 2becf48d #5659..61, #5706..08, #5805..07 establish the
        # oil -> ignition -> burning contact vocabulary. Require the witnessed
        # pre-existing burn, the exact pool transition and both damage amounts.
        ci, t, _, basic = rows[i]
        tick = simulation_tick(t)
        caster = recent_declaration(rows, i, actor)
        if (not caster or tick is None or not zero_padded(basic, 17) or not aral_actor(basic)
                or struct.unpack_from(">H", basic, 12)[0] != cls.BASIC
                or struct.unpack_from(">I", caster, HERO_RANKS_OFFSET + 4)[0] != 4):
            return False
        power = struct.unpack_from(">f", caster, HERO_CRYSTAL_OFFSET)[0]
        level = struct.unpack_from(">f", caster, HERO_LEVEL_OFFSET)[0]
        if not (0 < power < math.inf and 1 <= level <= 12 and level.is_integer()):
            return False
        left = i
        while left and rows[left-1][0] == ci and rows[left-1][1] > t - .5:
            left -= 1
        casts, pools, hits, slows, debits = [], [], [], [], []
        for j in range(left, len(rows)):
            chunk, when, op, b = rows[j]
            if chunk != ci or when > followup:
                break
            step = simulation_tick(when)
            if op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor:
                if step != tick - 9 or not zero_padded(b, 17) or b[16] != 1:
                    return False
                casts.append(b[4:16])
            elif op == OP_MOD_COOLDOWN and aral_actor(b) == actor and zero_padded(b, NOTE_COOLDOWN.size):
                # Ability__Skaarf__B, first debit two steps after the cast.
                if NOTE_COOLDOWN.unpack_from(b) == (actor, cls.GOOP_COOLDOWN_KEY, cls.GOOP_RANK_FOUR_DEBIT, 1):
                    debits.append(step)
            elif op == OP_ENTITY_SPAWN and aral_actor(b) == cls.POOL_TEMPLATE and step == tick - 2:
                pools.append((j, aral_actor(b[8:]), b[12:24]))
            elif op == OP_HEALTH_IMPACT and b[:8] == struct.pack(">II", target, actor):
                if not zero_padded(b, ARAL_IMPACT.size):
                    return False
                hits.append((j, step, *ARAL_IMPACT.unpack_from(b)[2:]))
                if when == followup and hits[-1][3] == BASIC_ATTACK_IMPACT_WORD:
                    break
            elif op == OP_APPLY_BUFF_COMPACT and (g := aral_grant(b)):
                if g[:3] == (target, actor, 0x3666) and g[4] in (cls.OIL_SLOW, cls.GOOP_SLOW):
                    slows.append((j, step, g[3], g[4]))
        if len(pools) != 1 or len(hits) not in (4, 5) or len(slows) != 2:
            return False
        spawn, pool, point = pools[0]
        if len(hits) == 5:
            # A fresh Spitfire can establish the burn before the oil
            # lands. Its first half-second payment then follows ignition.
            # Ability__Skaarf__A +1888 and +2096, B +3000/+3064.
            spit, blast, burn, pulse, weapon = hits
            if (spit[1] != tick-7 or spit[3:] != (CRYSTAL_IMPACT_WORD, 1, 0)
                    or not spit[0] + 2 < spawn < i or burn[1] != spit[1] + REPLAY_TICK_HZ//2
                    or burn[0] <= blast[0] or burn[0] >= pulse[0]
                    or aral_actor(caster) != cls.TEMPLATE or aral_actor(caster[HERO_RANKS_OFFSET:]) != 5
                    or basic[14:16] != bytes([caster[HERO_SLOT_OFFSET]]) * 2):
                return False
            mark, meter, terminal = rows[spit[0]+1:spit[0]+4]
            g = aral_grant(mark[3])
            if (mark[:3] != (*rows[spit[0]][:2], OP_APPLY_BUFF_COMPACT)
                    or not g or g[:3] != (target, actor, 0x4400) or not g[3] or g[4] != cls.FAN_THE_FLAMES
                    or meter[:3] != (*mark[:2], OP_MOD_RES) or not zero_padded(meter[3], 11)
                    or aral_actor(meter[3]) in (target, actor) or meter[3][4:11] != struct.pack(">fBBB", 100., 3, 1, 1)
                    or terminal[:3] != (*mark[:2], OP_DETONATE_PROJ)
                    or not zero_padded(terminal[3], END.size) or terminal[3][16] != 1):
                return False
            start = left
            while start and rows[start-1][0] == ci and rows[start-1][1] > t-1:
                start -= 1
            launches = [(simulation_tick(at), b) for chunk, at, code, b in rows[start:spit[0]]
                        if chunk == ci and code == OP_FIRE_DIR_PROJ and b[:4] == terminal[3][:4]]
            if (len(launches) != 1 or launches[0][0] != spit[1] - REPLAY_TICK_HZ//2
                    or not zero_padded(launches[0][1], LAUNCH.size)):
                return False
            pid, muzzle, x, _, z, _, _, ax, az, speed, definition, owner, source = LAUNCH.unpack_from(launches[0][1])
            slot = caster[HERO_SLOT_OFFSET]
            # The projectile uses its definition's 14.5 speed (zero override).
            endpoint = struct.unpack_from(">f4xf", terminal[3], 4)
            if (not pid or pid == aral_actor(basic) or muzzle != SAMUEL_MUZZLE
                    or (speed, definition, owner, source) != (0., cls.BASIC, slot, slot)
                    or not math.dist(endpoint, (x + ax * 7.25, z + az * 7.25)) < 1e-5
                    or not math.isclose(math.hypot(ax, az), 1., abs_tol=1e-5)
                    or not math.isclose(-spit[2], -damage * (275 + 1.1 * power) / (195 + .7 * power),
                                        abs_tol=.001)):
                return False
        else:
            burn, blast, pulse, weapon = hits
        transition = blast[0] - 3
        if len(hits) == 4 and burn[0] < spawn:
            # D3A0BC installs a half-second timer per victim. Refreshing
            # Fan the Flames does not reset it (2becf48d #5637..5951).
            # Prove the prior period and the intervening refresh before
            # using an earlier payment to measure this target's mitigation.
            if not cls.prior_burn_period(rows, burn[0], blast[0], actor, target):
                return False
            # A positive self-heal can settle between the oil cancellation
            # and the blast. It cannot be damage from the attacking hero.
            chunk, when, op, body = rows[blast[0] - 1]
            if ((chunk, when, op) != (ci, t, OP_HEALTH_IMPACT)
                    or not zero_padded(body, ARAL_IMPACT.size)):
                return False
            victim, healer, amount, word, school, flags = ARAL_IMPACT.unpack_from(body)
            if ((victim, healer, word, school, flags) != (target, target, BASIC_ATTACK_IMPACT_WORD, 0, 0)
                    or not 0 < amount < math.inf):
                return False
            transition -= 1
        elif len(hits) == 4 and burn[1] != tick - 2:
            return False
        if (not pool or casts != [point] or debits != [tick - 7] or not spawn < i < transition
                or (len(hits) == 4 and burn[0] >= i)
                or rows[burn[0]][3][12:16] != cls.BURN
                or blast[1:] != (tick, damage, CRYSTAL_IMPACT_WORD, 1, 0)
                or pulse[1] != tick + 4 or pulse[3:] != (CRYSTAL_IMPACT_WORD, 1, 0)
                or weapon[1] != simulation_tick(followup) or not weapon[2] < 0
                or weapon[3:] != (BASIC_ATTACK_IMPACT_WORD, 0, 0)
                or not blast[0] < slows[0][0] < pulse[0] < slows[1][0] < weapon[0]
                or [(s, d) for _, s, _, d in slows] != [(tick, cls.OIL_SLOW), (tick + 4, cls.GOOP_SLOW)]):
            return False
        handles = {definition: handle for _, _, handle, definition in slows}
        for index, step, op, bits, definition, owner in (
            (spawn + 1, tick - 2, OP_APPLY_BUFF_COMPACT, INFINITE_DURATION_BITS, cls.OIL, pool),
            (transition, tick, OP_APPLY_BUFF_COMPACT, INFINITE_DURATION_BITS, cls.GOOP_IGNITED, pool),
            (transition + 1, tick, OP_APPLY_BUFF_COMPACT, 0x4500, cls.POOL_LIFETIME, pool),
            (pulse[0] + 1, tick + 4, OP_APPLY_BUFF_EXTENDED, 0x4400, cls.FAN_THE_FLAMES, target),
        ):
            chunk, when, opcode, body = rows[index]
            if op == OP_APPLY_BUFF_EXTENDED:
                if not zero_padded(body, 34) or any(body[ARAL_GRANT.size:]):
                    return False
                body = body[:ARAL_GRANT.size]
            grant = aral_grant(body)
            if ((chunk, simulation_tick(when), opcode) != (ci, step, op) or not grant
                    or grant[:3] != (owner, actor, bits) or grant[4] != definition):
                return False
            handles[definition] = grant[3]
        cancel = rows[transition + 2]
        if (len(set(handles.values()) - {0}) != len(handles) or cancel[:3] != (ci, t, OP_CANCEL_BUFF)
                or not zero_padded(cancel[3], 8)
                or cancel[3][:8] != struct.pack(">II", pool, handles[cls.OIL])):
            return False
        # Ability__Skaarf__B +3000 and +3064. Use the preceding half-second
        # Fan the Flames payment on this victim to measure crystal mitigation.
        factor = -burn[2] / ((12 + 2 * (level - 1) + .15 * power) * .5)
        return (0 < factor <= 1 and math.isclose(-damage, (195 + .7 * power) * factor, abs_tol=.001)
                and math.isclose(-pulse[2], (130 + .5 * power) * .2 * factor, abs_tol=.001))

    @classmethod
    def prior_burn_period(cls, rows, index, blast, actor, target):
        ci, when, _, payment = rows[index]
        tick = simulation_tick(when)
        if tick is None:
            return False
        prior = tick - REPLAY_TICK_HZ // 2
        refresh = None
        for j in range(index - 1, -1, -1):
            chunk, at, op, body = rows[j]
            step = simulation_tick(at)
            if chunk != ci or step is None or step < prior:
                break
            if op == OP_HEALTH_IMPACT and body[:8] == payment[:8] and body[12:16] == cls.BURN:
                return step == prior and body == payment and refresh is not None
            if op == OP_APPLY_BUFF_EXTENDED and body[:8] == payment[:8]:
                if (not zero_padded(body, 34) or any(body[ARAL_GRANT.size:])
                        or not prior < step < tick or refresh is not None):
                    return False
                victim, source, bits, refresh, definition = ARAL_GRANT.unpack_from(body)
                if not refresh or (victim, source, bits, definition) != (target, actor, 0x4400, cls.FAN_THE_FLAMES):
                    return False
                handle = struct.pack(">II", target, refresh)
                if any(opcode in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION)
                       and payload[:8] == handle for _, _, opcode, payload in rows[j+1:blast]):
                    return False
        return False

    def __init__(self, heroes):
        self.heroes = heroes
        self.contacts = {}
        self.ignited_pools = {}
        self.pool_expires = {}
        self.goop_ticks = {}

    def observe_pool_buff(self, target, source, target_template, buff_def, duration, t, died):
        if (self.heroes.get(source, {}).get("template") != self.TEMPLATE
                or target_template != self.POOL_TEMPLATE
                or died is not None):
            return
        if buff_def == self.GOOP_IGNITED:
            self.ignited_pools[target] = (source, t)
        elif (buff_def == self.POOL_LIFETIME
              and math.isfinite(duration)
              and 0.0 < duration <= self.POOL_MAX_SECONDS
              and self.ignited_pools.get(target) == (source, t)):
            self.pool_expires[target] = (source, t + duration)

    def fold_release(self, rows, i, died):
        """Prove a Goop already in flight when death precedes landing in the same tick."""
        # 2becf48d #5659..61, #5805..07: ignition and timed lifetime
        # replace oil. Bind both grants to the pool at the paid point.
        ci, t, _, lifetime = rows[i]
        if died != t or i < 7 or not (end := aral_grant(lifetime)):
            return
        pool, actor, bits, handle, definition = end
        if (not pool or not handle or bits != 0x4500 or definition != self.POOL_LIFETIME
                or self.heroes.get(actor, {}).get("template") != self.TEMPLATE):
            return
        spawn, oil, sight, ignition = rows[i-4:i]
        if (spawn[:3] != (ci, t, OP_ENTITY_SPAWN) or len(spawn[3]) <= ENTITY_SLOT_OFFSET
                or aral_actor(spawn[3][ENTITY_OWNER_OFFSET:]) != actor
                or aral_actor(spawn[3]) != self.POOL_TEMPLATE or aral_actor(spawn[3][8:]) != pool):
            return
        handles = {handle}
        for row, owner, duration, kind in ((oil, actor, 0xbc00, self.OIL),
                                           (sight, pool, 0x4066, 61),
                                           (ignition, actor, 0xbc00, self.GOOP_IGNITED)):
            if (row[:3] != (ci, t, OP_APPLY_BUFF_COMPACT) or not (g := aral_grant(row[3]))
                    or g[:3] != (pool, owner, duration) or g[4] != kind
                    or not g[3] or g[3] in handles):
                return
            handles.add(g[3])
        tick = simulation_tick(t)
        if tick is None:
            return
        death = debit = False
        for j in range(i-5, -1, -1):
            chunk, when, op, b = rows[j]
            step = simulation_tick(when)
            if chunk != ci or step is None or step < tick - 7:
                return
            if aral_actor(b) != actor:
                continue
            if op == OP_ACTOR_DEATH:
                if death or when != t or not zero_padded(b, 8):
                    return
                death = True
            elif op == OP_MOD_COOLDOWN:
                if (not death or debit or step != tick - 5 or not zero_padded(b, 13)
                        or NOTE_COOLDOWN.unpack_from(b) != (actor, self.GOOP_COOLDOWN_KEY, 0x40d4cccd, 1)):
                    return
                debit = True
            elif op == OP_PLAY_PT_ABILITY:
                if (debit and step == tick - 7 and zero_padded(b, 17)
                        and b[16] == 1 and b[4:16] == spawn[3][12:24]):
                    self.pool_expires[pool] = (actor, t + self.POOL_MAX_SECONDS)
                return

    def retire_pool(self, actor):
        self.ignited_pools.pop(actor, None)
        self.pool_expires.pop(actor, None)

    def has_ignited_pool(self, source, t):
        return any(
            owner == source and t <= expires + TICK_SLACK
            for owner, expires in self.pool_expires.values()
        )

    def observe_goop(self, rows, i, died, *, fold=False):
        # An ignited pool can apply Fan the Flames without a direct
        # damage record. Require both grants on the same victim.
        ci, t, op, body = rows[i]
        if (not i or rows[i-1][:3] != (ci, t, OP_APPLY_BUFF_COMPACT)
                or not zero_padded(body, 34 if op == OP_APPLY_BUFF_EXTENDED else 16)):
            return
        slow = aral_grant(rows[i-1][3])
        target, source, bits, instance, definition = ARAL_GRANT.unpack_from(body)
        if (slow and target != source and self.heroes.get(source, {}).get("template") == self.TEMPLATE
                and slow[:3] == (target, source, 0x3666) and slow[4] == self.GOOP_SLOW
                and 0 < slow[3] != instance > 0 and definition == self.FAN_THE_FLAMES
                and bits == 0x4400
                and (died is None or 0 <= t-died <= DEAD_HERO_HIT_WINDOW
                     or self.has_ignited_pool(source, t))):
            if fold:
                # Without a direct hit, require a fresh pair followed by
                # a different pair on the next 0.2 s pool tick. A single
                # declaration at seek cannot establish a new burn.
                tick = simulation_tick(t)
                if tick is None or died is None or t < died:
                    return
                prev = self.goop_ticks.get((source, target))
                self.goop_ticks[source, target] = ci, tick, died, slow[3], instance
                if (not prev or prev[:3] != (ci, tick - REPLAY_TICK_HZ // 5, died)
                        or len({slow[3], instance, *prev[3:]}) != 4):
                    return
            self.contacts[source, target] = t

    def blitz_refresh(self, rows, i, died):
        # Retail 2becf48d #4565, #4621, #4670: compact 493, then a
        # distinct extended 493 on the next pool step, then burn damage.
        # A slow can be resisted. Require the original burn and a live
        # ignited pool (#5805..06) when the caster has already died.
        ci, t, code, b = rows[i]
        if code != OP_APPLY_BUFF_EXTENDED or not zero_padded(b, 34) or any(b[ARAL_GRANT.size:]):
            return
        target, source, bits, instance, definition = ARAL_GRANT.unpack_from(b)
        tick = simulation_tick(t)
        if (died is None or tick is None or not died < t <= died + DEAD_HERO_HIT_WINDOW
                or self.heroes.get(source, {}).get("template") != self.TEMPLATE
                or target not in self.heroes or source == target or not instance
                or bits != 0x4400 or definition != self.FAN_THE_FLAMES
                or not self.active(source, target, died) or not self.active(source, target, t)
                or not self.has_ignited_pool(source, t)):
            return
        for j in range(i-1, -1, -1):
            chunk, when, op, body = rows[j]
            step = simulation_tick(when)
            if chunk != ci or step is None or step < tick - REPLAY_TICK_HZ // 5 or when <= died:
                return
            if op in (OP_ACTOR_DEATH, OP_ACTOR_RESPAWN) and aral_actor(body) in (source, target):
                return
            if op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED) and body[:8] == b[:8]:
                first = aral_grant(body) if op == OP_APPLY_BUFF_COMPACT else None
                if (first and first[2] == bits and first[4] == definition and 0 < first[3] != instance
                        and step == tick - REPLAY_TICK_HZ // 5):
                    self.contacts[source, target] = t
                return

    def observe(self, source, target, t, body, died):
        if (self.heroes.get(source, {}).get("template") != self.TEMPLATE
                or not struct.unpack_from(">f", body, 8)[0] < 0.0):
            return
        within_window = died is None or t - died <= DEAD_HERO_HIT_WINDOW
        # Fan the Flames refreshes a burning target on a basic attack.
        # A weapon hit alone cannot ignite it, and a pulse never refreshes it.
        if body[12:16] == self.CONTACT and (within_window or self.has_ignited_pool(source, t)):
            self.contacts[source, target] = t
        elif within_window and body[12:15] == self.WEAPON and self.active(source, target, t):
            self.contacts[source, target] = t

    def active(self, source, target, t):
        contact = self.contacts.get((source, target))
        return contact is not None and 0 <= t - contact <= self.SECONDS + TICK_SLACK

    def lingers(self, source, target, t, body):
        return (
            (body[12:16] == self.BURN and self.active(source, target, t))
            or (body[12:16] == self.CONTACT and self.has_ignited_pool(source, t))
        )


class AdagioFires:
    """Follow pre-death Arcane Fire (def=387) DoT ticks after Adagio dies."""

    TEMPLATE = 244
    BUFF_DEF = 387
    BURN = struct.pack(">HBB", CRYSTAL_IMPACT_WORD, 1, 0)
    MAX_SECONDS = 8.0

    def __init__(self, heroes):
        self.heroes = heroes
        self.expires = {}

    def observe_buff(self, source, target, buff_def, duration, t, died):
        if (self.heroes.get(source, {}).get("template") != self.TEMPLATE
                or buff_def != self.BUFF_DEF
                or died is not None
                or not (0.0 < duration <= self.MAX_SECONDS)):
            return
        self.expires[source, target] = max(self.expires.get((source, target), 0.0), t + duration)

    def lingers(self, source, target, t, body):
        until = self.expires.get((source, target))
        return until is not None and body[12:16] == self.BURN and t <= until + TICK_SLACK

    @classmethod
    def lane_burn(cls, rows, i, source, target, death):
        """Prove the full seven payments when only heroes get the fire icon."""
        # Ability__Adagio__A rank five: 180 energy, 0.9 s self-cast
        # slow (389), seven seconds of Arcane Fire (387), damage each second.
        _, now, _, hit = rows[i]
        tick = simulation_tick(now)
        if (tick is None or not zero_padded(hit, ARAL_IMPACT.size)
                or hit[:8] != struct.pack(">II", target, source) or hit[12:16] != cls.BURN
                or not -math.inf < struct.unpack_from(">f", hit, 8)[0] < 0):
            return False
        left = i
        while left and rows[left-1][1] >= now - 8:
            left -= 1
        slows = [(j, simulation_tick(t)) for j, (_, t, op, b) in enumerate(rows[left:i], left)
                 if op == OP_APPLY_BUFF_COMPACT
                 and (g := aral_grant(b)) and g[:3] == (target, source, 0x3b33)
                 and g[3] and g[4] == 389]
        if len(slows) != 1:
            return False
        j, start = slows[0]
        if start is None or not start < death * REPLAY_TICK_HZ < tick <= start + 7 * REPLAY_TICK_HZ:
            return False
        batch = rows[j][:2]
        first = j
        while first and rows[first-1][:2] == batch:
            first -= 1
        cast = struct.pack(">IIB", source, 0xffffffff, 0)
        cost = struct.pack(">IfBBBB2x", source, -180., 2, 0, 1, 0)
        if not any(rows[k][2:] == (OP_MOD_RES, cost) and rows[k+1][2] == OP_PLAY_TGT_ABILITY
                   and zero_padded(rows[k+1][3], len(cast)) and rows[k+1][3].startswith(cast)
                   for k in range(first, j-1)):
            return False
        slowed, burning, payments = set(), set(), []
        expiry = binary32(start / REPLAY_TICK_HZ + 7)
        for k in range(first, len(rows)):
            _, when, code, body = rows[k]
            if when > expiry:
                break
            if when == batch[1] and code == OP_APPLY_BUFF_COMPACT and (grant := aral_grant(body)):
                actor, caster, bits, instance, definition = grant
                if caster == source and instance and actor in range(1500, 1506):
                    if (definition, bits) == (389, 0x3b33):
                        slowed.add(actor)
                    elif (definition, bits) == (cls.BUFF_DEF, 0x4700):
                        burning.add(actor)
            if code == OP_HEALTH_IMPACT and body[:8] == hit[:8]:
                payments.append((simulation_tick(when), body))
            if code in (OP_DESTROY_ENTITY, OP_ACTOR_DEATH) and aral_actor(body) == target:
                break
        return bool(slowed & burning) and payments == [
            (start + n * REPLAY_TICK_HZ, hit) for n in range(1, 8)
        ]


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
        self.jacket = defaultdict(dict)
        self.grace = set()
        self.living_grace = set()
        self.allied_guards = defaultdict(list)
        self.guards = defaultdict(list)
        self.guard_instances = {}
        self.interventions = {}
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

    def allied_guard(self, rows, i, target, source, instance, slots, templates):
        """Divine Intervention grants Guard to both heroes again on release."""
        ci, t, op, body = rows[i]
        tick = simulation_tick(t)
        grant = aral_grant(body)
        if (tick is None or not instance or op != OP_APPLY_BUFF_COMPACT or not grant
                or grant[2] != INTERVENTION_GUARD_BITS or i + 1 >= len(rows)):
            return False
        key = source, target
        j = i + 1
        # An independent Forward Barrage shot can land between the two
        # grant pairs. ARAL 08 #7250/7267/7278 identify its 040F layout.
        if rows[j][:3] == (ci, t, OP_FIRE_DIR_PROJ):
            shot = rows[j][3]
            if (not zero_padded(shot, 44) or not aral_actor(shot)
                    or shot[4:8] != bytes.fromhex("259fd523")
                    or struct.unpack_from(">H", shot, 40)[0] != FORWARD_BARRAGE_PROJECTILE
                    or shot[42] != shot[43] or templates.get(slots.get(shot[42])) != SKYE_TEMPLATE
                    or j + 1 >= len(rows)):
                return False
            j += 1
        after = rows[j]
        if after[:3] != (ci, t, op):
            return False
        other = aral_grant(after[3])
        if not other or not other[3] or other[3] == instance:
            return False
        if other[:3] == (source, source, grant[2]) and other[4] == GRACE_GUARD_OMNI:
            release, prior = self.interventions.pop(key, (None, None))
            return (j == i + 1 and tick == release and prior != instance
                    and (target, prior) in self.guard_instances)
        if (i < 2 or j+1 >= len(rows) or other[:2] != (target, target)
                or other[4] != TALENT_BONUS_DEFENSE
                or rows[j+1][:3] != (ci, t, op)
                or rows[i-2][:3] != (ci, t, OP_PLAY_TGT_ABILITY)
                or rows[i-1][:3] != (ci, t, op)):
            return False
        play = rows[i-2][3]
        cast = aral_grant(rows[i-1][3])
        own = aral_grant(rows[j+1][3])
        if (not zero_padded(play, 9) or play[:9] != struct.pack(">IIB", source, target, 2)
                or not cast or cast[:3] != (source, source, grant[2])
                or cast[4] != GRACE_INTERVENTION or not own or own[:2] != (source, source)
                or own[4] != GRACE_GUARD_OMNI or other[2] != own[2]
                or struct.unpack(">e", rows[j+1][3][8:10])[0] * REPLAY_TICK_HZ != INTERVENTION_RELEASE_TICKS
                or not cast[3] or not own[3] or len({instance, cast[3], own[3], other[3]}) != 4):
            return False
        self.interventions[key] = tick + INTERVENTION_RELEASE_TICKS, instance
        return True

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
        # ff8a37e1 #83706/84116/86328 and b98d3255 #18119/18670/18880
        # reach the cap on shot three. For a short allied burst require
        # one uninterrupted GuardOmni (Kindred 923) over both ramp steps.
        ally = hero not in self.grace
        if ((ally and (opening != 0. or len(burst) < 3))
                or (not ally and opening != GRACE_PASSIVE_REDUCTION) or armor is None
                or not any(self.reduction(hero, t) > opening for t, _ in burst[1:])):
            return None
        if ally and len(burst) == 3:
            if not any(start < left <= burst[1][0] and end < right
                       and not any(left <= t <= end for t in self.invalidated[source])
                       for source, (left, right) in self.allied_guards[hero]):
                return None
            if any(self.armor_at(hero, t) != armor for t, _ in burst[1:]):
                return None
        chain = [s for s in shots if start - 1.0 <= s[0] < end]
        if ally and (len(chain) != len(burst) or any(target != hero for _, _, target in chain)):
            return None
        if (not chain or chain[0][2] != hero or chain[-1][2] != hero
                or not 0 < start - chain[0][0] <= 1.0
                or len({pid for _, pid, _ in chain}) != len(chain)
                or any(not 0 < b[0] - a[0] <= 5.0 for a, b in zip(chain, chain[1:]))
                or any(chain[0][0] <= t <= end for t in resets)):
            return None
        raw = first * (100 + armor) / (100 * (1 - opening))
        return self.ramp_peak(tower, hero, burst, chain, hits, barriers, raw, opening)

    def shielded_switch(self, tower, hero, burst, shots, hits, resets, barriers):
        """Verify two fully absorbed releases on different heroes before the HP burst."""
        # ff8a37e1 #83706/84116/86328: the first three contacts scale
        # 1, 1.625, 2.25. Normalize each shield loss by its own victim's
        # armor. Both must independently predict the visible capped hits.
        start, first = burst[0]
        end = burst[-1][0]
        before = [s for s in shots if s[0] < start]
        if len(before) < 3:
            return None
        chain = before[-3:] + [s for s in shots if start <= s[0] < end]
        fired, _, other = chain[0]
        armor = self.armor_at(hero, start)
        if (len(chain) != len(burst) + 2 or other == hero or armor is None
                or any(target != hero for _, _, target in chain[1:])
                or any(self.reduction(hero, t) for t, _ in burst)
                or any(fired <= t < start for t, _, _ in hits)
                or any(fired <= t <= end for t in resets)
                or len({pid for _, pid, _ in chain if pid}) != len(chain)
                or any(not 0 < b[0] - a[0] <= 5. for a, b in zip(chain, chain[1:]))):
            return None
        raw = first * (100 + armor) / 225
        if self.ramp_peak(tower, hero, burst, chain, hits, barriers, raw, 0.) is None:
            return None
        return first / 2.25

    def blitz_return_fire(self, tower, hero, burst, shots, hits, resets, barriers):
        """Prove an absorbed shot and a return to each of two hero targets."""
        # units_full Turret (300), retail ff8a37e1 #83706/84116/86328.
        # A -> B -> A -> B -> B. The second shot on A is already capped.
        first, end = burst[0][0], burst[2][0]
        before = [s for s in shots if s[0] < first]
        if len(before) < 2:
            return None
        chain = before[-2:] + [s for s in shots if first <= s[0] < end]
        start, _, other = chain[0]
        contacts = [(t, a) for t, a, _ in hits if start <= t <= end]
        if (other == hero or [a for _, _, a in chain] != [other, hero, other, hero, hero]
                or len({pid for _, pid, _ in chain if pid}) != 5
                or any(not 0 < b[0] - a[0] <= 5. for a, b in zip(chain, chain[1:]))
                or any(start <= t <= end for t in resets)
                or [a for _, a in contacts] != [hero, other, hero, hero]
                or not chain[2][0] < contacts[1][0] < chain[3][0]
                or any(self.reduction(hero, t) for t, _ in burst[:3])
                or self.ramp_peak(tower, hero, burst[:3], chain, hits, barriers,
                                  BLITZ_TURRET_WEAPON, 0.) is None):
            return None
        # Compare both hits on B at B's opening armor. Keep the burst
        # in the regular >=1.4x check.
        return BLITZ_TURRET_WEAPON * 100 / (100 + self.armor_at(hero, first))

    def blitz_shield_switch(self, tower, hero, burst, shots, hits, resets):
        """A -> B -> B -> B. A's negative 041D measures the first shot."""
        # Turret (units_full 300) and ff8a37e1 #83706/84116/86328.
        # Use a signed shield delta leaving a positive balance, independent
        # of when the previous absolute balance was published.
        if len(burst) != 3:
            return None
        first, end = burst[0][0], burst[-1][0]
        before = [s for s in shots if s[0] < first]
        if len(before) < 2:
            return None
        chain = before[-2:] + [s for s in shots if first <= s[0] < end]
        start, _, other = chain[0]
        ticks = [simulation_tick(s[0]) for s in chain]
        if (other == hero or [a for _, _, a in chain] != [other, hero, hero, hero]
                or None in ticks or len({p for _, p, _ in chain if p}) != 4
                or any(not 0 < b - a <= 5 * REPLAY_TICK_HZ for a, b in zip(ticks, ticks[1:]))
                or any(start <= t <= end for t in resets)
                or [(t, a, d) for t, a, d in hits if start <= t <= end]
                != [(t, hero, d) for t, d in burst]):
            return None
        windups = {tick - BLITZ_TURRET_WINDUP_TICKS: s[2] for tick, s in zip(ticks, chain)}
        left, right = min(windups), max(windups)
        if (windups != {t: a for t, a in self.windups[tower].items() if left <= t <= right}
                or any(left <= t <= right for t, _ in self.weapon_changes[tower])):
            return None
        drops = [(t, loss) for t, loss in self.shield_losses[other] if start < t < chain[1][0]]
        # A second debit on the next tick need not belong to the tower.
        # Require the first debit to pay the exact opener below and the
        # second to exceed what that unstacked shot could have dealt.
        if len(drops) == 2:
            (at, _), (later, extra) = drops
            tick = simulation_tick(at)
            armor = self.armor_at(other, at)
            if (tick is None or simulation_tick(later) != tick + 1
                    or armor is None or self.armor_at(other, later) != armor
                    or not BLITZ_TURRET_WEAPON * 100 / (100 + armor) + .001 < extra < math.inf):
                return None
            drops = drops[:1]
        if len(drops) != 1:
            return None
        for i, ((fired, _, target), (when, value)) in enumerate(zip(chain, drops + burst)):
            armor = self.armor_at(target, when)
            if (armor is None or simulation_tick(when) is None or not 0 < when - fired <= 1.
                    or (i < 3 and when >= chain[i+1][0]) or self.reduction(target, when)
                    or (i and (tower, hero, when) not in self.weapon_impacts)
                    or (tower, target, when) in self.barrier_at_impact):
                return None
            expected = BLITZ_TURRET_WEAPON * 100 / (100 + armor) * (1., 1.625, 2.25, 2.25)[i]
            if not math.isclose(value, expected, abs_tol=.001):
                return None
        return BLITZ_TURRET_WEAPON * 100 / (100 + self.armor_at(hero, first))

    def plated_guard_switch(self, tower, hero, burst, shots, hits, resets, templates):
        """Account for every HF_VainTurret launch across Viola, Joule and Grace."""
        # units_full 372, ff8a37e1 #83706/84116/86328. The ramp follows
        # the tower. Two shots spend only barrier. The last two reach
        # plated HP under independently witnessed Divine Intervention.
        if len(burst) != 3:
            return None
        start, end = burst[0][0], burst[-1][0]
        chain = [s for s in shots if s[0] < start][-2:] + [s for s in shots if start <= s[0] < end]
        if len(chain) != 6 or len({pid for _, pid, _ in chain if pid}) != 6:
            return None
        viola, grace = chain[0][2], chain[2][2]
        if (templates.get(viola) != VIOLA_TEMPLATE or grace not in self.grace
                or [s[2] for s in chain] != [viola, hero, grace, hero, hero, hero]
                or any(chain[0][0] <= t <= end for t in resets)
                or any(chain[0][0] - 1 <= tick / REPLAY_TICK_HZ <= end
                       for tick, _ in self.weapon_changes[tower])):
            return None
        ticks = [simulation_tick(s[0]) for s in chain]
        if (None in ticks or any(not REPLAY_TICK_HZ <= b-a <= 2*REPLAY_TICK_HZ
                                 for a, b in zip(ticks, ticks[1:]))
                or any(self.windups[tower].get(tick - BLITZ_TURRET_WINDUP_TICKS) != s[2]
                       for tick, s in zip(ticks, chain))):
            return None
        paid = [(t, a, d) for t, a, d in hits if chain[0][0] <= t <= end]
        if (len(paid) != 4 or paid[1][1] != grace
                or [(t, d) for t, a, d in paid if a == hero] != burst):
            return None
        payments = iter(paid)
        for n, (fired, _, target) in enumerate(chain):
            limit = chain[n+1][0] if n+1 < len(chain) else end
            # The projectile carries launch armor. Fold d0f36fff has
            # 0434 one tick before the final impact, after the release.
            armor = self.armor_at(target, fired)
            if armor is None:
                return None
            full = FOLD_VAIN_WEAPON * (1., 1.625, 2.25)[min(n, 2)] * 100 / (100 + armor)
            if n in (0, 3):
                # Viola also takes a smaller loss before the next
                # launch. Exactly one debit must pay the whole shot.
                losses = [t for t, d in self.shield_losses[target] if fired < t < limit
                          and t <= fired + 1. and math.isclose(d, full, abs_tol=.001)]
                if len(losses) != 1:
                    return None
                continue
            when, recipient, amount = next(payments)
            if (recipient != target or not fired < when <= min(fired + 1., limit)
                    or (tower, target, when) not in self.weapon_impacts
                    or self.barrier_at_impact.get((tower, target, when), 0.)):
                return None
            guard = self.reduction(target, when)
            if n >= 4 and not any(source == grace and start < left <= when < right
                                  for source, (left, right) in self.allied_guards[hero]):
                return None
            if guard != (GRACE_PASSIVE_REDUCTION if n == 2 else GRACE_GUARD_REDUCTION if n >= 4 else 0.):
                return None
            retained = (1. - guard) * (JOULE_REAR_SIDE if target == hero else 1.)
            if not math.isclose(amount, full * retained, abs_tol=.001):
                return None
        return FOLD_VAIN_WEAPON * JOULE_REAR_SIDE * 100 / (100 + self.armor_at(hero, chain[1][0]))

    def plated_lethal_peak(self, rows, tower, hero, burst, shots, hits, resets):
        """Reconstruct a partially absorbed opener and an HP-limited last shot."""
        # units_full HF_MiddleTurret, ff8a37e1 #83706/84116/86328.
        # Heavy Plating acts on the HP remainder after the barrier. Only
        # normalize the second contact if both nonlethal payments match.
        if len(burst) != 3:
            return None
        (first, opening), (second, middle), (end, lethal) = burst
        armor = self.armor_at(hero, first)
        shield = self.barrier_at_impact.get((tower, hero, first), 0.)
        if armor is None or self.armor_at(hero, second) != armor:
            return None
        base = FOLD_MIDDLE_WEAPON * 100 / (100 + armor)
        if (not 0 < shield < base
                or not math.isclose(opening, shield + (base - shield) * JOULE_REAR_SIDE, abs_tol=.001)
                or not math.isclose(middle, base * 1.625 * JOULE_REAR_SIDE, abs_tol=.001)
                or not 0 < lethal < base * 2.25 * JOULE_REAR_SIDE):
            return None
        chain = [s for s in shots if first - 1. <= s[0] < end]
        if (len(chain) != 3 or len({pid for _, pid, _ in chain if pid}) != 3
                or any(chain[0][0] <= t <= end for t in resets)
                or [(t, a, d) for t, a, d in hits if chain[0][0] <= t <= end]
                != [(t, hero, d) for t, d in burst]):
            return None
        for n, ((fired, _, target), (when, _)) in enumerate(zip(chain, burst)):
            tick = simulation_tick(fired)
            if (target != hero or tick is None or not 0 < when - fired <= 1.
                    or (n and tick != simulation_tick(chain[n-1][0]) + REPLAY_TICK_HZ)
                    or self.windups[tower].get(tick - BLITZ_TURRET_WINDUP_TICKS) != hero
                    or (tower, hero, when) not in self.weapon_impacts or self.reduction(hero, when)
                    or (n and (tower, hero, when) in self.barrier_at_impact)):
                return None
        if any(chain[0][0] - 1 <= tick / REPLAY_TICK_HZ <= end for tick, _ in self.weapon_changes[tower]):
            return None
        # Independently balance HP since the scene's 041D set. A death
        # flag on its own cannot explain a short third payment.
        hp = None
        for j, (_, t, op, b) in enumerate(rows):
            if t < end - REPLAY_CHUNK_SECONDS:
                continue
            if t > end:
                break
            if len(b) < 4 or aral_actor(b) != hero:
                continue
            if op == OP_MOD_RES and zero_padded(b, 12) and b[8] == 0:
                delta = struct.unpack_from(">f", b, 4)[0]
                if b[9] == 1 and t < first:
                    hp = delta
                elif hp is None and t < first:
                    continue
                elif b[9] == 0 and hp is not None:
                    hp += delta
                else:
                    return None
            elif op == OP_HEALTH_IMPACT and hp is not None:
                if not zero_padded(b, ARAL_IMPACT.size):
                    return None
                _, source, value, *_ = ARAL_IMPACT.unpack_from(b)
                if source == tower and t == end:
                    if (value == -lethal and math.isclose(hp, lethal, abs_tol=.001)
                            and j+1 < len(rows) and rows[j+1][1:3] == (end, OP_ACTOR_DEATH)
                            and rows[j+1][3][:8] == b[:8]):
                        return middle / JOULE_REAR_SIDE
                    return None
                hp += value + (shield if source == tower and t == first else 0.)
            elif op in (OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_LEVEL_UP):
                hp = None
        return None

    @staticmethod
    def benediction_guard(rows, hero, first, end):
        """Prove Grace's two-ally Benediction on the first HP impact tick."""
        # Native Ability__Grace__A cooldown 0x2985e68e, Kindred 923/2.
        # The shielded launch predates the cast. The capped launch must
        # have the allied guard, not Divine Intervention's full reduction.
        grants, casts, debits = [], [], []
        for i, (_, t, op, b) in enumerate(rows):
            if t > first:
                break
            if t != first:
                continue
            if op == OP_APPLY_BUFF_COMPACT and (g := aral_grant(b)) and g[4] in (
                    GRACE_GUARD_OMNI, TALENT_BONUS_DEFENSE):
                grants.append((i, g))
            elif op == OP_PLAY_TGT_ABILITY and zero_padded(b, 9) and b[8] == 0:
                casts.append((i, aral_actor(b)))
            elif op == OP_MOD_COOLDOWN and zero_padded(b, 13) and b[4:13] == struct.pack(
                    ">IfB", BENEDICTION_COOLDOWN, 12., 1):
                debits.append((i, aral_actor(b)))
        if len(grants) != 6 or len(debits) != 1:
            return False
        debit, source = debits[0]
        caster = recent_declaration(rows, debit, source)
        victim = recent_declaration(rows, debit, hero)
        ally = grants[1][1][0]
        if (not caster or not victim or aral_actor(caster) != GRACE_TEMPLATE
                or aral_actor(caster[HERO_RANKS_OFFSET:]) not in range(1, 5)
                or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET))
                or caster[12:16] != victim[12:16] or len({source, ally, hero}) != 3
                or sum(j < debit and a == source for j, a in casts) != 1
                or debit >= grants[0][0] or not first < end < first + 2.):
            return False
        expected = [(source, source, 0x4200, GRACE_GUARD_OMNI),
                    (ally, source, 0x4000, GRACE_GUARD_OMNI),
                    (hero, source, 0x4000, GRACE_GUARD_OMNI),
                    (ally, ally, 0x4000, TALENT_BONUS_DEFENSE),
                    (hero, hero, 0x4000, TALENT_BONUS_DEFENSE),
                    (source, source, 0x4200, GRACE_GUARD_OMNI)]
        handles = {g[3] for _, g in grants}
        if (len(handles) != 6 or 0 in handles
                or [(*g[:3], g[4]) for _, g in grants] != expected):
            return False
        for j in range(grants[2][0]+1, len(rows)):
            _, t, op, b = rows[j]
            if t > end:
                break
            if (op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION)
                    and aral_actor(b) == hero and aral_actor(b[4:]) in handles):
                return False
        return True

    def plated_opener(self, rows, template, tower, hero, burst, shots, hits, resets, deaths):
        """Prove a Fold turret's absorbed first shot before two plated hits."""
        # units_full HF_OuterTurret (371), HF_BaseTurret (369),
        # ff8a37e1 #83706/84116/86328.
        # The negative 041D delta itself measures the opener, even when
        # the previous balance is old. Only use deltas leaving shield.
        if len(burst) != 3 or burst[-1][0] not in deaths:
            return None
        first, end = burst[0][0], burst[-1][0]
        chain = [s for s in shots if s[0] < first][-2:] + [s for s in shots if first <= s[0] < end]
        if (len(chain) != 4 or len({pid for _, pid, _ in chain if pid}) != 4
                or any(a != hero for _, _, a in chain)
                or any(not 0 < b[0] - a[0] <= 5 for a, b in zip(chain, chain[1:]))):
            return None
        start = chain[0][0]
        ticks = [simulation_tick(s[0]) for s in chain]
        if (None in ticks or any(start <= t <= end for t in resets)
                or any(start <= t < end for t in deaths)
                or [(t, a, d) for t, a, d in hits if start <= t <= end]
                != [(t, hero, d) for t, d in burst]):
            return None
        windups = {t - BLITZ_TURRET_WINDUP_TICKS: hero for t in ticks}
        left, right = min(windups), max(windups)
        if (windups != {t: a for t, a in self.windups[tower].items() if left <= t <= right}
                or any(left <= t <= right for t, _ in self.weapon_changes[tower])):
            return None
        drops = [(t, d) for t, d in self.shield_losses[hero] if start < t < chain[1][0]]
        if len(drops) != 1:
            return None
        when, loss = drops[0]
        armor = self.armor_at(hero, when)
        weapon = {FOLD_OUTER_TURRET: FOLD_OUTER_WEAPON, FOLD_BASE_TURRET: FOLD_BASE_WEAPON}.get(template)
        if (not weapon or armor is None or simulation_tick(when) is None or when - start > 1.
                or not math.isclose(loss, weapon * 100 / (100 + armor), abs_tol=.001)):
            return None
        guard = 1.
        if template == FOLD_BASE_TURRET:
            if (not self.benediction_guard(rows, hero, first, end)
                    or any(b - a != REPLAY_TICK_HZ for a, b in zip(ticks, ticks[1:]))):
                return None
            # grace_a_cast shares 65% of ACTIVE_DR. The first HP hit
            # resolves before the buff, the next projectile after it.
            guard -= BENEDICTION_ALLY_REDUCTION
        # Joule's directional Heavy Plating can change between shots. Require
        # the sim's exact rear-side multiplier on both nonlethal hits. Never
        # derive a multiplier from the suspect ratio or scale up the peak.
        plated = loss * JOULE_REAR_SIDE
        for i, ((fired, _, _), (t, damage)) in enumerate(zip(chain[1:], burst)):
            if (not 0 < t - fired <= 1. or (i < 2 and t >= chain[i + 2][0])
                    or (tower, hero, t) not in self.weapon_impacts
                    or (i < 2 and self.armor_at(hero, t) != armor)
                    or self.reduction(hero, t)):
                return None
            if i < 2 and not math.isclose(damage, plated * (1.625, 2.25 * guard)[i], abs_tol=.001):
                return None
        if not 0 < burst[-1][1] < burst[1][1]:
            return None
        equivalent = plated * guard if template == FOLD_BASE_TURRET else None
        return AbsorbedTurretShot(hero, loss, already_capped=False, equivalent_opener=equivalent)

    @staticmethod
    def base_switch_chain(hero, burst, shots, hits, resets):
        """Four consecutive one-second launches, switching after the first."""
        if len(burst) != 3:
            return None
        start, end = burst[0][0], burst[-1][0]
        before = [s for s in shots if s[0] < start]
        if len(before) < 2:
            return None
        chain = before[-2:] + [s for s in shots if start <= s[0] < end]
        fired, _, other = chain[0]
        if (len(chain) != 4 or other == hero or any(a != hero for _, _, a in chain[1:])
                or len({pid for _, pid, _ in chain if pid}) != 4
                or any(simulation_tick(t) is None for t, _, _ in chain)
                or any(simulation_tick(b[0]) - simulation_tick(a[0]) != REPLAY_TICK_HZ
                       for a, b in zip(chain, chain[1:]))
                or any(fired <= t <= end for t in resets)
                or any(fired <= t < start for t, _, _ in hits)):
            return None
        return chain

    def armored_switch(self, tower, hero, burst, shots, hits, resets, barriers):
        """Prove a blocked base-turret opener and all three hits on Grumpjaw."""
        # HF_BaseTurret weapon = 300 (units_full), Item_MetalJacket passive
        # at +808 = 15% (items_full), Kindred 841 Living Armor. Require
        # the full five-stack multiplier on every hit, never infer it from
        # the observed ratio. ff8a37e1 #83706/84116/86328 give the ramp.
        chain = self.base_switch_chain(hero, burst, shots, hits, resets)
        if not chain:
            return None
        start = burst[0][0]
        for when, _ in burst:
            stamp = next((s[0] for s in reversed(self.armor[hero]) if s[0] <= when), None)
            if (not self.jacket[hero].get(stamp) or self.reduction(hero, when)
                    or self.armor_at(hero, when) is None):
                return None
        retained = LIVING_ARMOR_FULL * (1 - JACKET_REDUCTION)
        if self.ramp_peak(tower, hero, burst, chain, hits, barriers, FOLD_BASE_WEAPON, 0.,
                          retained=retained) is None:
            return None
        return FOLD_BASE_WEAPON * retained * 100 / (100 + self.armor_at(hero, start))

    def tracer_opener(self, window, heroes, hero, chain):
        """Identify the extra projectile in a Fold base turret's first barrier debit."""
        fired, _, other = chain[0]
        if (other not in heroes or heroes[other]["template"] != JouleBeam.TEMPLATE
                or heroes[other]["team"] != heroes[hero]["team"]):
            return None
        # d0f36fff #87982/88017/88018. Require a targeted Aemit release
        # and its unique arrival immediately following a residual shield loss.
        spawns, launches, arrivals = {}, {}, {}
        for i, (_, t, op, body) in enumerate(window):
            if op == OP_HERO_SPAWN and len(body) > HERO_SLOT_OFFSET and t <= fired:
                spawns[aral_actor(body[HERO_ACTOR_OFFSET:])] = t, body
            elif op == OP_FIRE_PROJ and zero_padded(body, 17):
                pid, profile, value, operand, src, owner, dst = struct.unpack_from(">IIIH3B", body)
                if (profile, value, operand, src, dst) == (
                        KINETIC_TRACER_PROFILE, 0, KINETIC_TRACER, owner, heroes[other]["slot"]):
                    if not pid or pid in launches or any(pid == p for _, p, _ in chain):
                        return None
                    launches[pid] = t, src
            elif op == OP_DETONATE_PROJ and aral_actor(body) in launches:
                pid = aral_actor(body)
                if pid in arrivals or not zero_padded(body, 17) or body[16] != 1:
                    return None
                arrivals[pid] = i
        contacts = [pid for pid, i in arrivals.items() if fired < window[i][1] < chain[1][0]]
        if len(contacts) != 1 or hero not in spawns:
            return None
        pid, = contacts
        launch, slot = launches[pid]
        i = arrivals[pid]
        ci, when, _, _ = window[i]
        debit = window[i - 1][3]
        armor = self.armor_at(other, when)
        if (not 0 < when - launch <= 1. or simulation_tick(launch) is None or armor is None
                or window[i - 1][:3] != (ci, when, OP_MOD_RES) or not zero_padded(debit, 11)
                or aral_actor(debit) != other or debit[8:11] != bytes((RESOURCE_BARRIER, 0, 1))):
            return None
        sources = [a for a, h in heroes.items() if h["slot"] == slot and h["template"] == KINETIC_TEMPLATE
                   and h["team"] != heroes[hero]["team"] and a in spawns]
        if len(sources) != 1:
            return None
        source, = sources
        stamp, caster = spawns[source]
        start, grace = spawns[hero]
        if (stamp > launch or not 1 <= struct.unpack_from(">I", grace, HERO_RANKS_OFFSET)[0] <= 5
                or any(op == OP_MOD_ATTR and len(b) >= 13
                       and ((t > stamp and aral_actor(b) == source and b[12] == ARMOR_PIERCE)
                            or (t > start and aral_actor(b) == hero and b[12] == CRYSTAL_POWER))
                       for _, t, op, b in window)):
            return None
        base, pierce, pct = struct.unpack_from(">3f", caster, HERO_ARMOR_PIERCE_OFFSET)
        cp_base, cp, cp_pct = struct.unpack_from(">3f", grace, HERO_CRYSTAL_OFFSET - 4)
        if base or pct or not 0 <= pierce <= 1 or cp_base or cp_pct or not 0 < cp < math.inf:
            return None
        # Tracer Shots (kinetic_on_basic_attack) spends the barrier before
        # Heavy Plating. Predict the combined 041D independently of Grace.
        tracer = TRACER_MAX_STACKS * TRACER_DAMAGE_PER_STACK * (100 + pierce * armor) / (100 + armor)
        # Confirm full stacks independently on the preceding tracer:
        # #87925/87927 report the plated HP hit and the matching detonation.
        prior = [p for p, j in arrivals.items()
                 if launches[p][1] == slot and stamp <= launches[p][0] < launch
                 and 0 < window[j][1] - launches[p][0] <= 1. and window[j][1] < fired]
        if not prior:
            return None
        j = arrivals[max(prior, key=launches.get)]
        chunk, previous, _, _ = window[j]
        plated = [-struct.unpack_from(">f", b, 8)[0] for c, t, op, b in window[:j]
                  if (c, t, op) == (chunk, previous, OP_HEALTH_IMPACT) and zero_padded(b, 15)
                  and struct.unpack_from(">II", b) == (other, source) and b[12:15] == b"\x00\x05\x00"]
        if (self.armor_at(other, previous) != armor or len(plated) != 1
                or not math.isclose(plated[0], tracer * JOULE_REAR_SIDE, abs_tol=.001)):
            return None
        loss = -struct.unpack_from(">f", debit, 4)[0]
        if not math.isclose(loss, tracer + FOLD_BASE_WEAPON * 100 / (100 + armor), abs_tol=.001):
            return None
        return when, tracer, cp

    def tracer_switch(self, rows, heroes, tower, hero, burst, shots, hits, resets, barriers):
        """Prove the switch from a shared shield impact to three unshielded Grace hits."""
        chain = self.base_switch_chain(hero, burst, shots, hits, resets)
        if not chain or any(self.reduction(hero, t) != GRACE_PASSIVE_REDUCTION for t, _ in burst):
            return None
        window = [r for r in rows if chain[0][0] - REPLAY_CHUNK_SECONDS <= r[1] <= burst[-1][0]]
        opener = self.tracer_opener(window, heroes, hero, chain)
        if opener is None:
            return None
        when, tracer, cp = opener
        # units_full HF_BaseTurret, abilities.json PASSIVE_DR. Retail
        # ff8a37e1 #83706/84116/86328 fixes the multipliers before defenses.
        bonus = min(cp * GRACE_PASSIVE_CP, GRACE_PASSIVE_CAP - GRACE_PASSIVE_REDUCTION)
        if self.ramp_peak(tower, hero, burst, chain, hits, barriers, FOLD_BASE_WEAPON, 0.,
                          tracer=(when, tracer), extra_reduction=bonus) is None:
            return None
        return FOLD_BASE_WEAPON * (1 - GRACE_PASSIVE_REDUCTION - bonus) * 100 / (
            100 + self.armor_at(hero, burst[0][0]))

    def ramp_peak(self, tower, hero, burst, chain, hits, barriers, raw, opening, *,
                  retained=1., tracer=None, extra_reduction=0.):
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
                extra = tracer[1] if tracer is not None and i == 0 else 0.
                matches = [
                    t for (prev, before), (t, after) in zip(rows, rows[1:])
                    if fired < t < following and t <= end and t - fired <= 1.0
                    and 0 < t - prev <= 1.0 and 0 < after < before
                    and simulation_tick(t) is not None
                    and (defense := self.armor_at(target, t)) is not None
                    and (not extra or t == tracer[0])
                    and math.isclose(before - after, incoming * 100 / (100 + defense) + extra, abs_tol=0.001)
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
            if target == hero:
                fraction = (fraction - extra_reduction) * retained
            expected = incoming * 100 / (100 + defense) * fraction
            if not math.isclose(damage, expected, abs_tol=0.001):
                return None
            if target == hero:
                peak = max(peak, damage * (1 - opening) / fraction)
        return peak

    def stormguard_peak(self, rows, tower, hero, burst, shots, hits, resets):
        """Prove both +.625 tower layers even when Stormguard clips the HP losses."""
        if len(burst) != 3:
            return None
        (start, first), (middle, second), (end, third) = burst
        chain = [s for s in shots if start - 1 <= s[0] < end]
        if (len(chain) != 3 or len({pid for _, pid, _ in chain}) != 3
                or any(chain[0][0] <= t <= end for t in resets)
                or [(t, a, d) for t, a, d in hits if chain[0][0] <= t <= end]
                != [(t, hero, d) for t, d in burst]):
            return None
        armor = self.armor_at(hero, start)
        if armor is None:
            return None
        for (fired, _, target), (when, _) in zip(chain, burst):
            tick = simulation_tick(fired)
            if (tick is None or target != hero or not 0 < when - fired <= 1
                    or self.windups[tower].get(tick - TURRET_WINDUP_TICKS) != hero
                    or (tower, hero, when) in self.barrier_at_impact):
                return None
        ramp = TurretRamp()
        handles = set()
        base = guard = cast = None
        layers = []
        armor_bonus = 0.
        for i, (ci, t, op, b) in enumerate(rows):
            if t > end:
                break
            if t < start - REPLAY_CHUNK_SECONDS:
                continue
            if op == OP_HERO_SPAWN and len(b) > HERO_SLOT_OFFSET and aral_actor(b[HERO_ACTOR_OFFSET:]) == hero:
                if t > start:
                    return None
                base = struct.unpack_from(">f", b, HERO_BASE_HP_OFFSET)[0]
            elif (start <= t and op in (OP_LEVEL_UP, OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_ACTOR_RESPAWN)
                  and aral_actor(b) == hero):
                return None
            elif start <= t and op == OP_MOD_ATTR and len(b) >= 13 and aral_actor(b) == tower:
                if b[12] == WEAPON_POWER:
                    return None
                if b[12] in TURRET_DAMAGE_MODIFIERS:
                    layers.append((t, b[12]))
            elif start <= t and op == OP_MOD_ATTR and len(b) >= 13 and aral_actor(b) == hero and b[12] in (0, 7, 40):
                # Captain of the Guard can add a flat armor layer on the approach.
                if not zero_padded(b, 16) or b[:16] != struct.pack(">IIfBBH", hero, 0xffffffff, 2., 7, 1, 0):
                    return None
                armor_bonus += 2.
            elif op == OP_PLAY_TGT_ABILITY and zero_padded(b, 9) and b[:9] == struct.pack(">IIB", hero, 0xffffffff, 2):
                cast = ci, t
            elif op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION) and len(b) >= 8:
                if struct.unpack_from(">II", b) in handles:
                    return None
            elif op == OP_APPLY_BUFF_COMPACT and (g := aral_grant(b)) and g[0] == g[1]:
                if g[0] == hero and g[4] == CATHERINE_STORMGUARD:
                    if (guard or not g[3] or g[2] != 0x4400 or cast != (ci, t)
                            or not start < t <= middle or end >= t + 4):
                        return None
                    guard = t
                    handles.add((hero, g[3]))
                if g[0] == tower and g[4] == TURRET_DAMAGE_AMP and t >= start:
                    if ((tower, g[3]) in handles or t not in (start, middle, end)
                            or not aral_turret_amp(rows, i, {hero}, ramp if ramp.starts else None)):
                        return None
                    handles.add((tower, g[3]))
                    ramp.apply(t, g[3], 4.)
        if (not base or not guard or len(handles) != 4 or ramp.starts != [start]
                or ramp.layers != 3
                or layers != [(t, stat) for t in (start, middle) for stat in sorted(TURRET_DAMAGE_MODIFIERS)]):
            return None
        cap = binary32(base * binary32(STORMGUARD_THRESHOLD))
        lower_bound = first * 1.625 * (100 + armor) / (100 + armor + armor_bonus)
        if not 0 < cap < min(first, lower_bound) or not all(math.isclose(v, cap, abs_tol=.001) for v in (second, third)):
            return None
        # aral_turret_amp verified the two +.625 increments on both stats.
        return first * (1 + (ramp.layers - 1) * .625)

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


REFLEX_BLOCK, BLOCK_DEBUFFS = 268, 18
OP_REQUEST_ACTIVATE_SELF = 0x0448


def fold_reflex_loss(rows, i, hero):
    """Fold da793974. Kindred 268/18 last 1.5 s. A single shield
    debit plus the 0446 residual must account for the entire grant.
    The tower verifier still requires independent 1.625x and 2.25x hits.
    """
    ci, at, _, body = rows[i]
    tick = simulation_tick(at)
    grant = aral_grant(body)
    if (tick is None or i < 3 or i+2 >= len(rows) or not grant or not grant[3]
            or grant[:3] != (hero, hero, 0x3e00) or grant[4] != REFLEX_BLOCK):
        return None
    sequence = rows[i-3:i+3]
    if ([r[:3] for r in sequence] != [(ci, at, op) for op in (
            OP_REQUEST_ACTIVATE_SELF, OP_ITEM_ACTIVATED, OP_APPLY_BUFF_COMPACT,
            OP_APPLY_BUFF_COMPACT, OP_MOD_RES, OP_APPLY_BUFF_COMPACT)]):
        return None
    request, action, reveal, _, resource, immunity = [r[3] for r in sequence]
    item = aral_actor(request)
    if (not item or not zero_padded(request, 4) or not zero_padded(action, 21)
            or action[:21] != struct.pack(">III8xB", hero, item, 0xffffffff, 2)):
        return None
    seen = {0, grant[3]}
    for b, duration, definition in ((reveal, 0x4066, 61), (immunity, 0x3e00, BLOCK_DEBUFFS)):
        marker = aral_grant(b)
        if (not marker or marker[:3] != (hero, hero, duration)
                or marker[4] != definition or marker[3] in seen):
            return None
        seen.add(marker[3])
    if not zero_padded(resource, 11) or aral_actor(resource) != hero or resource[8:11] != bytes((4, 0, 1)):
        return None
    amount = struct.unpack_from(">f", resource, 4)[0]
    loss = timeout = None
    for j in range(i+3, len(rows)):
        chunk, t, op, b = rows[j]
        if chunk != ci or t > binary32((tick+29)/REPLAY_TICK_HZ):
            break
        if aral_actor(b) != hero:
            continue
        if op in (OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_HEALTH_IMPACT):
            return None
        if op in (OP_MOD_BUFF_DURATION, OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and aral_actor(b[4:]) == grant[3]:
            if (op != OP_TIMEOUT_BUFF or not zero_padded(b, 8) or timeout or simulation_tick(t) != tick+29):
                return None
            timeout = t
        if op == OP_MOD_RES and b[8:9] == bytes([RESOURCE_BARRIER]):
            if not zero_padded(b, 11) or b[9:11] != bytes((0, 1)):
                return None
            debit = -struct.unpack_from(">f", b, 4)[0]
            if timeout == t and loss and 0 < debit < amount and binary32(debit + loss[2]) == amount:
                return loss
            if loss or not 0 < debit < amount or simulation_tick(t) != tick+21:
                return None
            loss = at, t, debit
    return None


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


class SkyeVolleys:
    """Death From Above leaves a field that can activate after Skye dies.

    Round 10 medium and very_easy: selector 4 and the owned child precede
    death. The compact zone grant 1.2 s later gives the rank-specific duration.
    The stun tick deals no damage. The last 100 ms pulse includes the end tick.
    """

    SELECTOR = 4
    ZONES = {384: 613, 385: 615}  # cluster and line child -> active buff
    ACTIVATE_TICKS = 12 * REPLAY_TICK_HZ // 10
    PULSE_TICKS = REPLAY_TICK_HZ // 10
    IMPACT = struct.pack(">HBB", 394, 1, 0)
    SPELLFIRE = 522
    MORTAL_WOUND = 29
    VOLLEY_HIT = 618
    BURN_STEP = REPLAY_TICK_HZ // 2
    BURN_PULSES = 6

    def __init__(self):
        self.casts = {}
        self.children = {}
        self.windows = {}

    def cast(self, source, t):
        tick = simulation_tick(t)
        if tick is not None:
            self.casts[source] = tick

    def spawn(self, source, child, template, t):
        if template not in self.ZONES or source not in self.casts:
            return
        cast = self.casts[source]
        if simulation_tick(t) == cast:
            self.children[source] = (child, self.ZONES[template], cast + self.ACTIVATE_TICKS)

    def activate(self, source, child, definition, t, duration):
        start = simulation_tick(t)
        if (start is not None and self.children.get(source) == (child, definition, start)
                and duration in (2, 3, 4)):
            self.windows[source] = (start, start + int(duration) * REPLAY_TICK_HZ)
            del self.children[source]

    def lingers(self, source, t, body):
        if source not in self.windows or body[12:16] != self.IMPACT or not zero_padded(body, 16):
            return False
        start, end = self.windows[source]
        tick = simulation_tick(t)
        return tick is not None and start < tick <= end and (tick - start) % self.PULSE_TICKS == 0

    def blitz_barrage_wound(self, rows, j, start, death):
        # Kindred 29/608, ARAL 08 #7414. Blitz declares the wound on
        # Forward Barrage before the field activates. Require the same
        # victim, crystal impact and hit marker in that exact delivery.
        ci, t, _, body = rows[j]
        step = simulation_tick(t)
        if (step is None or not start - self.ACTIVATE_TICKS <= step < start
                or t >= death or j + 2 >= len(rows)):
            return False
        hit, marker = rows[j+1:j+3]
        if (hit[:3] != (ci, t, OP_HEALTH_IMPACT) or marker[:3] != (ci, t, OP_APPLY_BUFF_COMPACT)
                or not zero_padded(hit[3], BARRAGE_DAMAGE.size)):
            return False
        wound, barrage = aral_grant(body), aral_grant(marker[3])
        return (wound and barrage and body[:8] == hit[3][:8] == marker[3][:8]
                and wound[2] == 0x4200 and wound[4] == self.MORTAL_WOUND
                and 0 < wound[3] != barrage[3] > 0
                and barrage[2] == FORWARD_BARRAGE_HIT_DURATION and barrage[4] == FORWARD_BARRAGE_HIT
                and hit[3][12:16] == struct.pack(">HBB", CRYSTAL_IMPACT_WORD, 1, 0)
                and -math.inf < struct.unpack_from(">f", hit[3], 8)[0] < 0)

    def volley_contact(self, rows, j, source, target, death):
        ci, t, _, body = rows[j]
        if j < 2 or t <= death or not self.lingers(source, t, body):
            return False
        mark, slow = rows[j-2:j]
        if mark[:3] != slow[:3] or mark[:3] != (ci, t, OP_APPLY_BUFF_COMPACT):
            return False
        m, s = aral_grant(mark[3]), aral_grant(slow[3])
        return (-math.inf < struct.unpack_from(">f", body, 8)[0] < 0 and m and s
                and m[:3] == s[:3] == (target, source, 0x2e66)
                and 0 < m[3] != s[3] > 0 and (m[4], s[4]) == (self.VOLLEY_HIT, 35))

    def spellfire_tail(self, rows, i, source, target, death, *, blitz=False):
        # Mortal Wounds 07 #51114.. and 04 #74576..75352 establish six
        # half-second payments. Fold uses standard crystal item impacts,
        # not ARAL's word 16. Require the owned zone, its final 618/35
        # contact, the item's wound and the entire equal-damage prefix.
        ci, when, _, hit = rows[i]
        tick = simulation_tick(when)
        start, end = self.windows.get(source, (None, None))
        if (tick is None or start is None or not zero_padded(hit, 16)
                or hit[12:16] != struct.pack(">HBB", BASIC_ATTACK_IMPACT_WORD, 1, 0)
                or not -math.inf < struct.unpack_from(">f", hit, 8)[0] < 0
                or not 3 * self.BURN_STEP <= tick - end <= self.BURN_PULSES * self.BURN_STEP
                or (tick - end) % self.BURN_STEP):
            return False
        due = tick
        final_volley = None
        wound = False
        # Blitz can refresh an existing wound without redeclaring 29.
        # In addition to the entire tail, prove the same burn was already
        # ticking from an earlier post-death volley contact (Kindred 613,
        # 618). Require two identical payments before the final refresh.
        prior = []
        for j in range(i, -1, -1):
            chunk, t, op, b = rows[j]
            if chunk != ci:
                break
            if (op == OP_HERO_SPAWN and len(b) >= HERO_ITEM_COUNT_OFFSET + HERO_ITEM_TABLE.size
                    and aral_actor(b[HERO_ACTOR_OFFSET:]) == source):
                count, *items = HERO_ITEM_TABLE.unpack_from(b, HERO_ITEM_COUNT_OFFSET)
                return (final_volley is not None and wound and due == end and t < death
                        and (not blitz or len(prior) == 3)
                        and 0 < count <= len(items) and self.SPELLFIRE in items[:count])
            if op == OP_CONSUME_ITEM and aral_actor(b) == source:
                return False
            if b[:8] != hit[:8]:
                continue
            step = simulation_tick(t)
            if step is None:
                return False
            if op == OP_HEALTH_IMPACT and step > end:
                if step != due or b != hit:
                    return False
                due -= self.BURN_STEP
            elif op == OP_HEALTH_IMPACT and step == end:
                if final_volley is not None or not self.volley_contact(rows, j, source, target, death):
                    return False
                final_volley = b
            elif blitz and op == OP_HEALTH_IMPACT and death < t and step < end and len(prior) < 3:
                if final_volley is None or (prior and step != prior[-1] - self.BURN_STEP):
                    return False
                if len(prior) < 2:
                    if b != hit or (not prior and end - step >= self.BURN_STEP):
                        return False
                elif b != final_volley or not self.volley_contact(rows, j, source, target, death):
                    return False
                prior.append(step)
            elif blitz and op == OP_APPLY_BUFF_COMPACT:
                if self.blitz_barrage_wound(rows, j, start, death):
                    wound = True
            elif (not blitz and op == OP_APPLY_BUFF_COMPACT and start < step <= end and t > death
                  and end - step < self.BURN_PULSES * self.BURN_STEP
                  and (grant := aral_grant(b)) and grant[4] == self.MORTAL_WOUND
                  and grant[2] == 0x4200 and grant[3] and j >= 2):
                for _, at, code, impact in rows[j-2:j]:
                    if (at == t and code == OP_HEALTH_IMPACT and impact[:8] == hit[:8]
                            and self.lingers(source, at, impact)
                            and -math.inf < struct.unpack_from(">f", impact, 8)[0] < 0):
                        wound = True
        return False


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
        FieldContacts.SILVERNAIL: (2, OP_PLAY_PT_ABILITY, 0, 0x5F70E4BF, 0.5, 7),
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


class FieldContacts:
    """Correlate point casts with owned field actors, then prove individual contacts."""

    FLICKER, LIGHT, LIGHT_GRANT = 393, 394, 794
    SILVERNAIL, STAKE = 432, 433
    LORELAI, POOL = 409, 410
    LORELAI_BASIC = 127
    POOL_DELAY, POOL_ACTIVE, DELAYED_KILL = 949, 950, 38
    POOL_ARM_TICKS, POOL_LIFE_TICKS = 16, 8 * REPLAY_TICK_HZ
    FISH_FOOD, FISH_PERIOD = 458, REPLAY_TICK_HZ // 5
    STUN, ZONE_PERIOD = 22, REPLAY_TICK_HZ // 2
    LIGHT_COOLDOWN, STAKE_COOLDOWN = 0x2C5DD12E, 0x5F70E4BF
    ARM_TICKS, LIGHT_CAST_TICKS = 8, 5
    LIGHT_INTERVAL = REPLAY_TICK_HZ // 2
    LIGHT_PULSES = (1, 11, 21, 31)
    SLOW, SILENCE = 35, 32
    STAKE_PFX = 0xF5AD877E
    SCOUT_CAMERA = 392
    BLOCKED_TEXT = 7

    def __init__(self, templates):
        self.templates = templates
        self.aim = {}
        self.fields = {}
        self.pulses = {}
        self.stakes = set()
        self.charged_stakes = {}
        self.pools = {}
        self.pool_hits = set()
        self.fish_ticks = {}
        self.pool_arms = {}

    def repeated_pool_hit(self, rows, i, *, blitz=False, death=None):
        """Prove a repeat on a victim of this pool's original stun and snap.

        ARAL 04 #70700..33 puts the wave's 458 snaps before 950 and
        equal periodic payments after it. #65614..16 shows that contact
        can start after activation. A returning minion needs its own
        original pulse and a second uninterrupted run of identical hits.
        Blitz uses the shared GroundZone half-second clock and crystal
        word, so require all three consecutive payments from activation.
        """
        _, t, _, body = rows[i]
        if not self.pools or not zero_padded(body, ARAL_IMPACT.size):
            return False
        victim, source, amount, word, school, flags = ARAL_IMPACT.unpack_from(body)
        tick = simulation_tick(t)
        expected = CRYSTAL_IMPACT_WORD if blitz else self.FISH_FOOD
        if (tick is None or not victim or victim == source or not -math.inf < amount < 0
                or (word, school, flags) != (expected, 1, 0)
                or not blitz and (death is None or self.templates.get(victim) not in BLITZ_LANE_TEMPLATES)):
            return False
        period = self.ZONE_PERIOD if blitz else self.FISH_PERIOD
        for child, (owner, due, instance) in self.pools.items():
            start = due - self.POOL_LIFE_TICKS
            if (owner != source or not instance or not start < tick < due or (tick-start) % period
                    or not blitz and start >= death * REPLAY_TICK_HZ):
                continue
            arm = self.pool_arms[child]
            first = arm
            while first and rows[first-1][:2] == rows[arm][:2]:
                first -= 1
            stun = snap = False
            hits = {}
            for j in range(first, len(rows)):
                _, when, op, b = rows[j]
                if when >= binary32(due / REPLAY_TICK_HZ) or when > binary32((tick + 2 * period) / REPLAY_TICK_HZ):
                    break
                if (op in (OP_DESTROY_ENTITY, OP_ACTOR_DEATH, OP_ACTOR_DEAD)
                        and aral_actor(b) in (child, victim)):
                    break
                if (op in (OP_TIMEOUT_BUFF, OP_CANCEL_BUFF)
                        and b[:8] == struct.pack(">II", child, instance)):
                    break
                if j < arm and op == OP_APPLY_BUFF_COMPACT and (grant := aral_grant(b)):
                    if grant[:2] == (victim, source) and grant[3] and grant[4] == self.STUN:
                        stun = True
                if op != OP_HEALTH_IMPACT or b[:8] != body[:8] or not zero_padded(b, ARAL_IMPACT.size):
                    continue
                step = simulation_tick(when)
                if step == start and stun and (j > arm) == blitz and b[12:16] == body[12:16]:
                    snap = -math.inf < ARAL_IMPACT.unpack_from(b)[2] < amount
                elif j > arm and b[:ARAL_IMPACT.size] == body[:ARAL_IMPACT.size]:
                    if step is None or step in hits or (step-start) % period:
                        return False
                    hits[step] = j
            if not snap or hits.get(tick) != i:
                continue
            if blitz:
                return tick >= start + 3 * period and all(
                    step in hits for step in range(start + period, tick + 1, period))
            if start in hits and start + period in hits:
                return any(all(step in hits for step in (a, a+period, a+2*period))
                           for a in (tick-2*period, tick-period, tick))
        return False

    def fold_pool_tick(self, rows, i):
        # ARAL 04 #70700..33 (owned 950 followed by periodic damage).
        # Fold uses GroundZone's half-second clock. Lorelai A +1664 DAMAGE_PER_SEC
        # at rank four without crystal power is 175. Require a separate
        # minion payment one second earlier on this same active clock.
        ci, t, _, b = rows[i]
        tick = simulation_tick(t)
        if tick is None or not zero_padded(b, ARAL_IMPACT.size):
            return False
        target, actor, *payment = ARAL_IMPACT.unpack_from(b)
        if (self.templates.get(target) != TANK_MINION or self.templates.get(actor) != self.LORELAI
                or payment != [-175 / 2, CRYSTAL_IMPACT_WORD, 1, 0]):
            return False
        caster = recent_declaration(rows, i, actor)
        if (not caster or aral_actor(caster[HERO_RANKS_OFFSET:]) != 4
                or any(caster[HERO_CRYSTAL_OFFSET:HERO_CRYSTAL_OFFSET+12])):
            return False
        if not i or rows[i-1][:3] != (ci, t, OP_FIRE_PROJ):
            return False
        basic = rows[i-1][3]
        slot = caster[HERO_SLOT_OFFSET]
        if (not zero_padded(basic, 17) or not aral_actor(basic)
                or basic[12:16] != struct.pack(">HBB", self.LORELAI_BASIC, slot, slot)):
            return False
        arms = [self.pool_arms[child] for child, (owner, due, instance) in self.pools.items()
                if instance and actor == owner and due-self.POOL_LIFE_TICKS < tick-REPLAY_TICK_HZ
                and tick < due and (due-tick) % self.ZONE_PERIOD == 0]
        if len(arms) != 1:
            return False
        for chunk, when, op, body in rows[arms[0]:i]:
            if (chunk == ci and op == OP_HEALTH_IMPACT and zero_padded(body, ARAL_IMPACT.size)
                    and body[4:16] == b[4:16] and simulation_tick(when) == tick-REPLAY_TICK_HZ
                    and aral_actor(body) != target and self.templates.get(aral_actor(body)) in BLITZ_LANE_TEMPLATES):
                return True
        return False

    def fish_pulse(self, body, t, death):
        # Fish Food keeps pulsing every 200 ms after Lorelai dies. Require
        # the original cast, owned child, arming and uninterrupted pulses
        # on this victim, including one inside the ordinary death window.
        if not self.pools or not zero_padded(body, ARAL_IMPACT.size):
            return False
        victim, source, value, word, school, flags = ARAL_IMPACT.unpack_from(body)
        tick = simulation_tick(t)
        if (tick is None or not victim or victim == source or not -math.inf < value < 0
                or (word, school, flags) != (self.FISH_FOOD, 1, 0)):
            return False
        for child, (owner, due, instance) in self.pools.items():
            start = due - self.POOL_LIFE_TICKS
            if (instance and owner == source and start < tick < due
                    and (tick-start) % self.FISH_PERIOD == 0
                    and death is not None and start < death * REPLAY_TICK_HZ):
                key = child, instance, victim
                previous, first = self.fish_ticks.get(key, (None, tick))
                if previous != tick - self.FISH_PERIOD:
                    first = tick
                self.fish_ticks[key] = tick, first
                return first < tick and first / REPLAY_TICK_HZ <= death + DEAD_HERO_HIT_WINDOW
        return False

    def charged_stake(self, rows, i, owner, point):
        # Ability__Silvernail__A: two charges, 30 + 5 per rank after
        # rank one, 0.4 s to arm. Spending the last charge while the
        # first is refilling publishes 0429 without another 0428.
        ci, t = rows[i][:2]
        fx = rows[i+1][3]
        if (rows[i+1][:3] != (ci, t, OP_PLAY_PFX) or not zero_padded(fx, 24)
                or fx[:8] != struct.pack(">II", self.STAKE_PFX, owner)
                or fx[8:12] + fx[16:20] != point):
            return False
        for j in range(i-1, 0, -1):
            chunk, when, op, b = rows[j]
            if (chunk, when) != (ci, t):
                return False
            if op == OP_PLAY_PT_ABILITY and aral_actor(b) == owner:
                debit = rows[j-1]
                if debit[:3] != (ci, t, OP_MOD_RES) or not zero_padded(debit[3], 11):
                    return False
                if debit[3][:11] == struct.pack(">IfBBB", owner, -40., 2, 0, 1):
                    # 1106a106 #9322..9344. Rank three (+3144) spends
                    # its last charge with two Scout Camera HP ticks
                    # before 0429. Neither tick pays A.
                    traps = set()
                    for chunk, at, code, hp in rows[i+2:i+4]:
                        trap = aral_actor(hp)
                        if ((chunk, at, code) != (ci, t, OP_MOD_RES) or not zero_padded(hp, 11)
                                or self.templates.get(trap) != self.SCOUT_CAMERA
                                or hp[4:11] != struct.pack(">fBBB", -1/30, 0, 0, 1)):
                            return False
                        traps.add(trap)
                    return (len(traps) == 2 and i+4 < len(rows)
                            and rows[i+4][:3] == (ci, t, OP_MOD_CHARGES)
                            and zero_padded(rows[i+4][3], CHARGE_BODY.size)
                            and CHARGE_BODY.unpack_from(rows[i+4][3]) == (owner, 2, 0, CHARGE_SET_MODE))
                if debit[3][:11] != struct.pack(">IfBBB", owner, -50., 2, 0, 1):
                    return False
                break
        else:
            return False
        for chunk, when, op, b in rows[i+2:i+4]:
            if (chunk, when) != (ci, t):
                return False
            if op == OP_MOD_CHARGES:
                return (zero_padded(b, CHARGE_BODY.size)
                        and CHARGE_BODY.unpack_from(b) == (owner, 2, 0, CHARGE_SET_MODE))
            if op != OP_MOD_RES or aral_actor(b) == owner:
                return False
        return False

    def observe(self, rows, i, *, aral=False):
        ci, t, op, b = rows[i]
        if op == OP_DESTROY_ENTITY:
            self.fields.pop(aral_actor(b), None)
            self.pools.pop(aral_actor(b), None)
        elif op == OP_APPLY_BUFF_COMPACT and aral_actor(b) in self.pools:
            self.pool_grant(rows, i)
        elif op == OP_PLAY_PT_ABILITY and zero_padded(b, 17):
            owner = aral_actor(b)
            if self.templates.get(owner) in (self.FLICKER, self.SILVERNAIL, self.LORELAI):
                self.aim[owner] = simulation_tick(t), b[16], b[4:8] + b[12:16]
        elif op == OP_ENTITY_SPAWN and len(b) > ENTITY_SLOT_OFFSET and i+2 < len(rows):
            template = aral_actor(b) & 0xffff
            if template not in (self.LIGHT, self.STAKE, self.POOL):
                return
            child, owner = aral_actor(b[8:]), aral_actor(b[ENTITY_OWNER_OFFSET:])
            point = b[12:16] + b[20:24]
            tick = simulation_tick(t)
            first, second = rows[i+1:i+3]
            if template == self.POOL:
                reveal, delay = aral_grant(first[3]), aral_grant(second[3])
                if (tick is not None and child and self.templates.get(owner) == self.LORELAI
                        and self.aim.get(owner) == (tick, 0, point)
                        and all(map(math.isfinite, struct.unpack(">ff", point)))
                        and first[:3] == second[:3] == (ci, t, OP_APPLY_BUFF_COMPACT)
                        and reveal and reveal[:3] == (child, child, 0x4066) and reveal[4] == 61
                        and delay and delay[:3] == (child, owner, 0x3a66) and delay[4] == self.POOL_DELAY
                        and reveal[3] and delay[3] and reveal[3] != delay[3]):
                    self.pools[child] = owner, tick + self.POOL_ARM_TICKS, None
                return
            cd = second[3]
            if (aral and template == self.STAKE and self.templates.get(owner) == self.SILVERNAIL
                    and tick is not None and child and self.aim.get(owner) == (tick, 2, point)
                    and all(map(math.isfinite, struct.unpack(">ff", point)))
                    and self.charged_stake(rows, i, owner, point)):
                self.fields[child] = owner, tick, template
                self.charged_stakes[child] = tick, point
                return
            if (tick is None or not child or not all(map(math.isfinite, struct.unpack(">ff", point)))
                    or first[:2] != (ci, t)
                    or second[:3] != (ci, t, OP_MOD_COOLDOWN) or not zero_padded(cd, 13)
                    or aral_actor(cd) != owner or cd[12] != 1):
                return
            if template == self.LIGHT and self.templates.get(owner) == self.FLICKER:
                grant = aral_grant(first[3]) if first[2] == OP_APPLY_BUFF_COMPACT else None
                if (grant and grant[:3] == (child, owner, 0x4000) and grant[3]
                        and grant[4] == self.LIGHT_GRANT and aral_actor(cd[4:]) == self.LIGHT_COOLDOWN
                        and self.aim.get(owner) == (tick-self.LIGHT_CAST_TICKS, 0, point)):
                    self.fields[child] = owner, tick, template
            elif (self.templates.get(owner) == self.SILVERNAIL and template == self.STAKE
                  and self.aim.get(owner) == (tick, 2, point)
                  and first[2] == OP_PLAY_PFX and first[3][4:8] == cd[:4]
                  and first[3][8:12] + first[3][16:20] == point
                  and aral_actor(cd[4:]) == self.STAKE_COOLDOWN):
                self.fields[child] = owner, tick, template
        elif op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF):
            if len(b) >= 8 and aral_actor(b) in self.pools:
                if self.pools[aral_actor(b)][2] == aral_actor(b[4:]):
                    del self.pools[aral_actor(b)]
            if len(b) >= 8 and aral_actor(b) in self.fields:
                self.fields.pop(aral_actor(b))

    def pool_grant(self, rows, i):
        # Lorelai's pool can expire on a basic attack launch tick. Only
        # attribute the crystal payment directly attached to DelayedKill.
        ci, t, _, b = rows[i]
        grant = aral_grant(b)
        owner, due, instance = self.pools[aral_actor(b)]
        if not grant or not grant[3] or grant[1] != owner or simulation_tick(t) != due:
            return
        if not instance and grant[2] == 0x4800 and grant[4] == self.POOL_ACTIVE:
            self.pools[grant[0]] = owner, due + self.POOL_LIFE_TICKS, grant[3]
            self.pool_arms[grant[0]] = i
        elif (instance and instance != grant[3] and grant[2] == 0x34cc and grant[4] == self.DELAYED_KILL
              and i+1 < len(rows) and rows[i+1][:3] == (ci, t, OP_HEALTH_IMPACT)
              and zero_padded(rows[i+1][3], ARAL_IMPACT.size)):
            del self.pools[grant[0]]
            target, source, value, *tags = ARAL_IMPACT.unpack_from(rows[i+1][3])
            if (source == owner and target and target != owner and -math.inf < value < 0
                    and tags == [CRYSTAL_IMPACT_WORD, 1, 0]):
                self.pool_hits.add((owner, target, t))

    def contact(self, rows, i):
        _, t, _, body = rows[i]
        if not self.fields or not zero_padded(body, ARAL_IMPACT.size):
            return False
        target, owner, value, word, school, flags = ARAL_IMPACT.unpack_from(body)
        if ((word, school, flags) != (CRYSTAL_IMPACT_WORD, 1, 0)
                or not -math.inf < value < 0 or target == owner):
            return False
        tick = simulation_tick(t)
        if tick is None:
            return False
        for child, (caster, start, template) in self.fields.items():
            if owner != caster:
                continue
            if template == self.LIGHT and tick-start in self.LIGHT_PULSES:
                # Require the same victim and damage on consecutive 0.5 s pulses.
                previous = self.pulses.get((child, target))
                self.pulses[child, target] = tick, value
                return previous == (tick-self.LIGHT_INTERVAL, value)
            if template == self.STAKE and tick-start == self.ARM_TICKS:
                grants = []
                for row in reversed(rows[max(0, i-8):i]):
                    if row[:2] != rows[i][:2]:
                        break
                    if row[2] == OP_APPLY_BUFF_COMPACT and (grant := aral_grant(row[3])):
                        if grant[:2] == (target, owner):
                            grants.append(grant[2:])
                if (len(grants) == 2 and grants[0][::2] == (0x3e00, self.SILENCE)
                        and grants[1][::2] == (0x3c00, self.SLOW)
                        and 0 < grants[1][1] != grants[0][1] > 0):
                    self.stakes.add((owner, target, t))
                elif (not grants and self.charged_stakes.get(child, (None,))[0] == start
                      and self.blocked_stake(rows, i, target, start, self.charged_stakes[child][1])):
                    self.stakes.add((owner, target, t))
        return False

    def blocked_stake(self, rows, i, target, start, point):
        # Both slow and silence were blocked. Require both retail ARAL
        # 0440/0007 flyouts and a victim fix on the actual stake.
        ci, t = rows[i][:2]
        blocked = FLYOUT.pack(target, self.BLOCKED_TEXT, FLYOUT_NO_PARAMETER)
        if i+2 >= len(rows) or not all(
                row[:3] == (ci, t, OP_SHOW_FLYOUT) and zero_padded(row[3], len(blocked))
                and row[3].startswith(blocked) for row in rows[i+1:i+3]):
            return False
        for j in range(i-1, -1, -1):
            chunk, when, op, b = rows[j]
            if chunk != ci or when <= start / REPLAY_TICK_HZ:
                break
            if aral_actor(b) == target:
                if op == OP_MOVE_CORR:
                    return (simulation_tick(when) == start+1 and zero_padded(b, 12)
                            and b[4:12] == point)
                if op in (OP_AUTO_MOVE, OP_TELEPORT_TO, OP_ACTOR_DEATH):
                    break
        return False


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
OP_BOUNCE = 0x0402
ARAL_LANCE, ARAL_YLVA, ARAL_LYRA, ARAL_RONA, ARAL_VOX = 275, 436, 269, 260, 258
GLAIVE, BLOODSONG_STACK = 249, 411
BLOODSONG_RATE, BLOODSONG_LIMIT = 0.012, 20
WEAPON_VAMP, CRYSTAL_VAMP = 23, 24
BOOK_OF_EULOGIES, BARBED_NEEDLE, SERPENT_MASK, POISONED_SHIV = 499, 500, 479, 520
WAR_TREADS, WAR_TREADS_SPEED = 497, 282
JOURNEY_BOOTS, JOURNEY_SPEED = 489, 280
HALCYON_CHARGERS, CHARGERS_SPEED = 490, 281
CHARGERS_SECONDS = 3
SPRINT_GRANTS = (WAR_TREADS_SPEED, JOURNEY_SPEED, CHARGERS_SPEED)
WAR_TREADS_SECONDS = 3.
VAMP_RATES = {BOOK_OF_EULOGIES: .05, BARBED_NEEDLE: .10, SERPENT_MASK: .15, POISONED_SHIV: .10}
ARAL_KESTREL, ARAL_INARA = 267, 440
ARAL_ALPHA, ARAL_TAKA, ARAL_REZA, ARAL_PHINN = 268, 256, 403, 279
ARAL_TONY, TONY_WARNING, TONY_INDICATOR = 397, 867, 398
ARAL_ALPHA_SLOW, ARAL_POLITE_COMPANY = 691, 632
ARAL_ALPHA_CHARGE = 693
ARAL_DISPLACEMENT_LOCK, ARAL_DELAYED_STUN = 34, 23
GLIMMERSHOT_PROJECTILE = 52
GLIMMERSHOT_RELOAD = 0x648CC878
GLIMMERSHOT_SPEED, SPLASH_REACH, SPLASH_RADIUS = 30., 3., 1.
ARAL_BARON, ION_WARNING_CHILD, ION_WARNING_GRANT = 261, 264, 594
ION_DELAY, ION_WARNING_SECONDS, ION_INNER_RADIUS = 3., 1.3, 2.8
GUST_SLOW = 1352
SPELL_REVEAL = 62
SPELL_REVEAL_DURATION = 0x3E00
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
LYRA_SIGIL_CHILD, LYRA_BULWARK_CHILD = 271, 272
ARAL_MINE, ARAL_WAVE = 438, 343
VOX_FIRST, VOX_SHOCK, VOX_BASIC, VOX_SILENCE = 120, 121, 115, 32
VOX_BEAM_TO_SHOCK_TICKS = 9 * REPLAY_TICK_HZ // 10
VOX_RANGE, VOX_SPEED = 12, 30
ARAL_BINDING_MINE = 437
MINE_ROOT, MINE_MARK, MINE_OWNER = 1055, 1056, 1057
SIGIL_AURA, SIGIL_SPEED, SIGIL_HEAL, SIGIL_RECAST = 712, 713, 715, 716
SIGIL_CAPACITY = 1000.
SIGIL_RISE_LAUNCH_TICKS, SIGIL_ARAL_LAUNCH_TICKS = 2, 5
SIGIL_DURATION, SIGIL_HZ = 12, 10
SIGIL_INTERVAL = REPLAY_TICK_HZ // SIGIL_HZ
SIGIL_FORMATTER = struct.Struct(">HIIII")
SIGIL_PROJECTILE, SIGIL_PROFILE = 67, 0x3E3270A0
SIGIL_SAMPLES = SIGIL_DURATION * SIGIL_HZ
SIGIL_ACTIVE_DECAY = 4
RISE_GHOSTWING, RISE_CAPTURED_BLACKCLAW = 331, 333
MAX_TIMER_ROUNDING = 2**-9  # Half a binary16 ULP for timers below eight seconds.
ARAL_DISPLACEMENT_INTERRUPTION = 19
ARAL_MALENE, RIBBON_ROOT = 281, 36
LEO_TEMPLATE = 913
MALENE_LIGHT_BASIC, LIGHT_RIBBON, RIBBON_MUZZLE = 68, 76, 0x3E3270A0
RIBBON_SPEED, RIBBON_RADIUS, ROOTED = 12., .9, 97
PROJECTILE_HIT_PADDING = .55  # heroes/engine/effects.rs
RIBBON_COOLDOWN = 0xB66B221B
ECLIPSE_PRISM, HEAVY_PRISM = 462, 512
HERO_CONTACT_RADIUS = .7
ARAL_RED_MIST_COOLDOWN = 0xF3AD2EDC
ARAL_LYRA_COOLDOWN = 0x589C2E36
ARAL_IMPACT = struct.Struct(">IIfHBB")
ARAL_GRANT = struct.Struct(">IIHIH")
MAGNUS_ARCANE_MARK = 1013
HF_CRYSTAL_MINER = 361


def ribbon_miner_contact(rows, i, templates, victim, caster):
    """Locate a moving crystal miner's root and terminal through independent lane traffic.

    Retail 8454884c #18319, #18408..10 and #18376, #18458..60 show
    041E, 041D, then the directional shot's own 0410. Keep the Fold
    case restricted to a second miner regenerating and a minion hitting
    a turret between the root and payment.
    """
    ci, t = rows[i][:2]
    if (i < 3 or i+2 >= len(rows) or templates.get(victim) != HF_CRYSTAL_MINER
            or rows[i-2][:3] != (ci, t, OP_APPLY_BUFF_COMPACT)
            or rows[i-1][:3] != (ci, t, OP_HEALTH_IMPACT)
            or rows[i+1][:3] != (ci, t, OP_MOD_RES)
            or rows[i+2][:3] != (ci, t, OP_DETONATE_PROJ)):
        return False
    other, resource = rows[i-1][3], rows[i+1][3]
    if not zero_padded(other, ARAL_IMPACT.size) or not zero_padded(resource, 11):
        return False
    tower, attacker, damage, word, kind, flags = ARAL_IMPACT.unpack_from(other)
    unit, amount, stat, layer, mode = struct.unpack_from(">IfBBB", resource)
    return (len({caster, victim, tower, attacker, unit}) == 5
            and templates.get(tower) in TURRET_TEMPLATES
            and templates.get(attacker) in BLITZ_LANE_TEMPLATES
            and templates.get(unit) == HF_CRYSTAL_MINER
            and (word, kind, flags) == (BASIC_ATTACK_IMPACT_WORD, 4, 0)
            and -math.inf < damage < 0 and 0 < amount < math.inf
            and (stat, layer, mode) == (0, 0, 1))


def ribbon_miner_exchange(rows, i, victim, caster, slot):
    """A stationary miner and its opponent trade basics between root and damage.

    Ability__Malene__A1 (Shot Speed, Root Duration, Cooldown). Require
    the stopped aim, rank-two cooldown and both opposing basic impacts
    before matching the directional launch and terminal in ribbon_landing.
    """
    ci, t = rows[i][:2]
    if i < 7 or simulation_tick(t) is None:
        return None
    basic, _, outgoing, incoming = rows[i-4:i]
    if ([row[:3] for row in rows[i-4:i]] != [
            (ci, t, op) for op in (OP_FIRE_PROJ, OP_APPLY_BUFF_COMPACT, OP_HEALTH_IMPACT, OP_HEALTH_IMPACT)]
            or not zero_padded(basic[3], 17) or not aral_actor(basic[3])
            or basic[3][12:16] != struct.pack(">HBB", MALENE_LIGHT_BASIC, slot, slot)
            or not all(zero_padded(row[3], ARAL_IMPACT.size) for row in (outgoing, incoming))):
        return None
    other, source, dealt, word, kind, flags = ARAL_IMPACT.unpack_from(outgoing[3])
    target, attacker, taken, reply, school, extra = ARAL_IMPACT.unpack_from(incoming[3])
    hero = recent_declaration(rows, i, caster)
    peer = recent_declaration(rows, i, other)
    if (not hero or not peer or aral_actor(hero) != ARAL_MALENE or hero[HERO_SLOT_OFFSET] != slot
            or aral_actor(hero[HERO_RANKS_OFFSET:]) != 2 or hero[12:16] != peer[12:16]
            or len({other, caster, victim}) != 3 or (source, target, attacker) != (victim, victim, other)
            or (word, kind, flags, reply, school, extra) != (BASIC_ATTACK_IMPACT_WORD, 3, 0, BASIC_ATTACK_IMPACT_WORD, 0, 0)
            or not (-math.inf < dealt < 0 and -math.inf < taken < 0)):
        return None
    # The two prisms supply 30 + 45 CP (items.json). Rank two deals
    # 105 + 1.1 CP, scaled to 70% against the miner's 100 shield.
    count, *items = HERO_ITEM_TABLE.unpack_from(hero, HERO_ITEM_COUNT_OFFSET)
    if (count != 2 or set(items[:count]) != {ECLIPSE_PRISM, HEAVY_PRISM}
            or not math.isclose(-ARAL_IMPACT.unpack_from(rows[i][3])[2],
                                (105 + 1.1 * (30 + 45)) * .7 / 2, abs_tol=.001)):
        return None
    paid = False
    for j in range(i-5, -1, -1):
        chunk, when, op, b = rows[j]
        if chunk != ci or t - when > 2.:
            break
        if op in (OP_MOVE_TO, OP_SRV_MOVE) and b[:1] == basic[3][16:17]:
            return None
        if op == OP_MOD_COOLDOWN and aral_actor(b) == caster and aral_actor(b[4:]) == RIBBON_COOLDOWN:
            if (paid or simulation_tick(when) != simulation_tick(t)-1 or not zero_padded(b, 13)
                    or struct.unpack_from(">IIfB", b) != (caster, RIBBON_COOLDOWN, 15., 1)):
                return None
            paid = True
        if aral_actor(b) != victim:
            continue
        if op in (OP_MOVE_CORR, OP_AUTO_MOVE, OP_TELEPORT_TO, OP_ACTOR_DEATH, OP_DESTROY_ENTITY):
            return None
        if op == OP_MOVE_AND_FACE:
            stop = rows[j-1] if j else None
            if (paid and stop and stop[:3] == (ci, when, OP_STOP_ACTOR) and zero_padded(stop[3], 17)
                    and not stop[3][16] and zero_padded(b, 20) and aral_actor(b[4:]) == other
                    and stop[3][:16] == b[:4] + b[8:20]):
                return struct.unpack_from(">f4xf", b, 8)
            break
    return None


def ribbon_across_seek(rows, i, victim, caster, slot, correction):
    """A miner stops on the first Light Ribbon step after a checkpoint."""
    # Ability__Malene__A1 +1496, +1808, +2016, +2080, +2152. Same
    # two-prism mitigation as ribbon_miner_exchange, with the aim in
    # the preceding chunk and the cooldown after 0470.
    ci, t, _, hit = rows[i]
    tick = simulation_tick(t)
    hero = recent_declaration(rows, i, caster)
    if (not ci or tick is None or tick != ci * REPLAY_CHUNK_SECONDS * REPLAY_TICK_HZ + 5
            or i < 10 or not hero or aral_actor(hero) != ARAL_MALENE
            or hero[HERO_SLOT_OFFSET] != slot or aral_actor(hero[HERO_RANKS_OFFSET:]) != 2
            or ARAL_IMPACT.unpack_from(hit)[2] != -(105 + 1.1 * (30 + 45)) * .7 / 2):
        return False
    count, *items = HERO_ITEM_TABLE.unpack_from(hero, HERO_ITEM_COUNT_OFFSET)
    if count != 2 or set(items[:count]) != {ECLIPSE_PRISM, HEAVY_PRISM}:
        return False
    stop, face, play, fix, basic = rows[i-6:i-1]
    if ([r[:3] for r in rows[i-6:i-1]] != [(ci, t, op) for op in (
            OP_STOP_ACTOR, OP_MOVE_AND_FACE, OP_PLAY_TGT_ABILITY, OP_MOVE_CORR, OP_FIRE_PROJ)]
            or not zero_padded(stop[3], 17) or stop[3][16] or aral_actor(stop[3]) != victim
            or not zero_padded(face[3], 20) or face[3][:4] != stop[3][:4] or face[3][8:20] != stop[3][4:16]
            or not zero_padded(play[3], 9) or play[3][:9] != struct.pack(">IIB", caster, victim, 6)
            or not zero_padded(fix[3], 12) or aral_actor(fix[3]) != caster
            or not zero_padded(basic[3], 17) or not aral_actor(basic[3])
            or basic[3][12:16] != struct.pack(">HBB", MALENE_LIGHT_BASIC, slot, slot)):
        return False
    casts, debits, checkpoint = [], [], []
    for j in range(i-7, -1, -1):
        chunk, at, op, b = rows[j]
        if t-at > .35:
            break
        if op == OP_PLAY_PT_ABILITY and aral_actor(b) == caster:
            if chunk != ci-1 or simulation_tick(at) != tick-6 or not zero_padded(b, 17) or b[16]:
                return False
            casts.append(struct.unpack_from(">f4xf", b, 4))
        elif op == OP_SCENE_LOADED_DISMISS and chunk == ci:
            checkpoint.append(simulation_tick(at))
        elif op == OP_MOD_COOLDOWN and aral_actor(b) == caster:
            if not zero_padded(b, 13) or struct.unpack_from(">IIfB", b) != (caster, RIBBON_COOLDOWN, 15., 1):
                return False
            debits.append(simulation_tick(at))
    if len(casts) != 1 or debits != [tick-1] or checkpoint != [tick-5]:
        return False
    origin = struct.unpack_from(">ff", fix[3], 4)
    position = struct.unpack_from(">f4xf", stop[3], 4)
    endpoint = rows[i+1][3]
    reach = RIBBON_RADIUS + PROJECTILE_HIT_PADDING
    if (basic[3][:4] == endpoint[:4] or not 0 < math.dist(position, casts[0]) <= 7.5 * .3
            or not math.dist(position, correction) <= 7.5 * .1
            or not math.dist(position, origin) > reach
            or not math.dist(position, struct.unpack_from(">f4xf", endpoint, 4)) <= reach):
        return False
    return origin, casts[0]


def ribbon_hero_contact(rows, i, victim, caster, slot, position, launch):
    """Bind a rank-three Light Ribbon to a stationary Leo on the edge of the ray."""
    # Ability__Malene__A1 +1496/1808/2080/2152. Require both the
    # correction preceding the cast and the victim's next weapon fix.
    ci, t = rows[i][:2]
    tick = simulation_tick(t)
    owner = recent_declaration(rows, i, caster)
    enemy = recent_declaration(rows, i, victim)
    if (not owner or not enemy or aral_actor(owner) != ARAL_MALENE or aral_actor(enemy) != LEO_TEMPLATE
            or aral_actor(owner[12:]) not in (1, 2) or aral_actor(enemy[12:]) != 3-aral_actor(owner[12:])
            or owner[HERO_SLOT_OFFSET] != slot or aral_actor(owner[HERO_RANKS_OFFSET:]) != 3
            or struct.unpack_from(">3f", owner, HERO_CRYSTAL_OFFSET) != (130., 0., 0.)
            or i < 9 or i+4 >= len(rows)):
        return False
    base, bonus, pct = struct.unpack_from(">3f", enemy, HERO_SHIELD_OFFSET)
    expected = (150 + 1.1 * 130) * 100 / (100 + base + bonus) if base > 0 and bonus >= 0 else None
    if not expected or pct or not math.isclose(-ARAL_IMPACT.unpack_from(rows[i][3])[2], expected, abs_tol=.001):
        return False
    debit, energy, shot, play, fix, reveal, basic = rows[i-8:i-1]
    if (any(r[:3] != (ci, shot[1], op) for r, op in zip((debit, energy, shot),
            (OP_MOD_COOLDOWN, OP_MOD_RES, OP_FIRE_DIR_PROJ)))
            or debit[3] != struct.pack(">IIfBx", caster, RIBBON_COOLDOWN, binary32(12.6), 1)
            or not zero_padded(energy[3], 12) or aral_actor(energy[3]) != caster
            or energy[3][8:12] != bytes((2, 1, 1, 0))
            or shot[3][:4] != rows[i+1][3][:4]
            or any(r[:3] != (ci, t, op) for r, op in zip((play, fix, reveal, basic),
                   (OP_PLAY_TGT_ABILITY, OP_MOVE_CORR, OP_APPLY_BUFF_COMPACT, OP_FIRE_PROJ)))
            or play[3] != struct.pack(">IIB", caster, victim, 16)
            or fix[3] != struct.pack(">Iff", caster, *launch[:2])
            or not zero_padded(basic[3], 17) or not aral_actor(basic[3]) or basic[3][:4] == shot[3][:4]
            or basic[3][12:17] != struct.pack(">HBBB", MALENE_LIGHT_BASIC, slot, slot, enemy[HERO_SLOT_OFFSET])):
        return False
    marker = aral_grant(reveal[3])
    if not marker or marker[:3] != (caster, caster, ATTACK_REVEAL_DURATION_BITS) or not marker[3] or marker[4] != 61:
        return False
    confirmed = False
    paid = False
    for j in range(i+2, len(rows)):
        chunk, when, op, body = rows[j]
        if chunk != ci or when > t + .2:
            break
        if op == OP_MOVE_CORR and aral_actor(body) == victim:
            confirmed = simulation_tick(when) == tick+2 and body == struct.pack(">Iff", victim, *position)
        if op == OP_FIRE_PROJ and (body[:4] == basic[3][:4] or body[14:15] == bytes([slot])):
            return False
        if op == OP_HEALTH_IMPACT and body[:8] == struct.pack(">II", victim, caster):
            if (paid or not confirmed or simulation_tick(when) != tick+3 or not zero_padded(body, ARAL_IMPACT.size)
                    or ARAL_IMPACT.unpack_from(body)[3:] != (BASIC_ATTACK_IMPACT_WORD, 1, 0)
                    or not -math.inf < ARAL_IMPACT.unpack_from(body)[2] < 0.):
                return False
            paid = True
    return paid and math.dist(position, END.unpack_from(rows[i+1][3])[1:4:2]) <= RIBBON_RADIUS + PROJECTILE_HIT_PADDING


def ribbon_landing(rows, i, slot, templates=None, *, hero=False):
    """Prove a first-step Light Ribbon contact independently of the new basic.

    Retail 8454884c #18244 and #18302..03 pair a directional launch
    with a crystal payment immediately before the same ID's terminal
    0410. Require Malene A1's own profile, windup, root and swept endpoint
    as well (ability_profiles.rs and malene_a1_cast in mages.rs).
    """
    if not i or i+1 >= len(rows):
        return False
    ci, t, op, hit = rows[i]
    tick = simulation_tick(t)
    if tick is None or op != OP_HEALTH_IMPACT or not zero_padded(hit, ARAL_IMPACT.size):
        return False
    victim, caster, value, word, kind, flags = ARAL_IMPACT.unpack_from(hit)
    miner = templates is not None and ribbon_miner_contact(rows, i, templates, victim, caster)
    exchange = None
    if templates and templates.get(victim) == HF_CRYSTAL_MINER and rows[i-1][2] == OP_HEALTH_IMPACT and not miner:
        exchange = ribbon_miner_exchange(rows, i, victim, caster, slot)
    before = 3 if exchange else 2 if miner else 1
    after = 2 if miner else 1
    if (rows[i-before][:3] != (ci, t, OP_APPLY_BUFF_COMPACT)
            or rows[i+after][:3] != (ci, t, OP_DETONATE_PROJ)):
        return False
    root, end = aral_grant(rows[i-before][3]), rows[i+after][3]
    if (not root or root[:3] != (victim, caster, 0x3c00) or not root[3] or root[4] != ROOTED
            or victim == caster or not -math.inf < value < 0.
            or (word, kind, flags) != (CRYSTAL_IMPACT_WORD, 1, 0)
            or not zero_padded(end, 17) or end[16] != 1 or not aral_actor(end)):
        return False
    step = RIBBON_SPEED / REPLAY_TICK_HZ
    launch = aim = stopped = None
    position = exchange
    for j in range(i-2, -1, -1):
        chunk, when, opcode, b = rows[j]
        if chunk != ci or t - when > 1.:
            break
        if miner and opcode == OP_STOP_ACTOR and aral_actor(b) == victim and stopped is None:
            if (when != t or not zero_padded(b, 17) or b[16]
                    or rows[j+1][:3] != (ci, t, OP_MOVE_AND_FACE)
                    or not zero_padded(rows[j+1][3], 20)
                    or rows[j+1][3][:4] != b[:4] or rows[j+1][3][8:20] != b[4:16]):
                return False
            stopped = struct.unpack_from(">f4xf", b, 4)
        elif opcode == OP_MOVE_CORR and aral_actor(b) == victim and position is None:
            if not zero_padded(b, 12) or (miner and simulation_tick(when) != tick-1):
                return False
            position = struct.unpack_from(">ff", b, 4)
        elif opcode == OP_PLAY_PT_ABILITY and aral_actor(b) == caster:
            if (aim or not zero_padded(b, 17) or b[16] != 0
                    or simulation_tick(when) != tick - 1 - REPLAY_TICK_HZ // 4):
                return False
            aim = struct.unpack_from(">f4xf", b, 4)
        elif opcode in (OP_FIRE_DIR_PROJ, OP_DETONATE_PROJ, OP_FIRE_PROJ) and b[:4] == end[:4]:
            if (launch or opcode != OP_FIRE_DIR_PROJ or simulation_tick(when) != tick-1
                    or not zero_padded(b, 44) or b[42] != slot or b[43] != slot
                    or aral_actor(b[4:]) != RIBBON_MUZZLE
                    or struct.unpack_from(">fH", b, 36) != (RIBBON_SPEED, LIGHT_RIBBON)
                    or b[20:28] != b[28:36]):
                return False
            launch = struct.unpack_from(">f4x3f", b, 8)
    crossing = None
    if (not aim and launch and position and templates and templates.get(victim) == HF_CRYSTAL_MINER
            and before == after == 1):
        crossing = ribbon_across_seek(rows, i, victim, caster, slot, position)
        if crossing and crossing[0] == launch[:2]:
            aim = crossing[1]
    if not launch or not aim or not position:
        return False
    x, z, dx, dz = launch
    distance = math.dist((x, z), aim)
    if miner:
        # The aim stays fixed during windup. Require the launch-tick
        # correction to match the stop and lie inside the first sweep.
        tip = (x + dx*step, z + dz*step)
        if (stopped != position or not 0 < math.dist(aim, position) <= 7.5 / 4
                or not math.dist((x, z), position) > RIBBON_RADIUS
                or not math.dist(tip, position) <= RIBBON_RADIUS):
            return False
    elif not crossing and aim != position:
        return False
    # A stopped miner's centre is known exactly. Prove first contact
    # across its edge using the projectile's 0.55 unit collision padding.
    if hero:
        if not ribbon_hero_contact(rows, i, victim, caster, slot, position, launch):
            return False
    elif exchange:
        reach = RIBBON_RADIUS + PROJECTILE_HIT_PADDING
        if not (reach < distance and math.dist(position, END.unpack_from(end)[1:4:2]) <= reach):
            return False
    elif not crossing and not step < distance <= step + RIBBON_RADIUS:
        return False
    return (step < distance <= 9.  # Ability__Malene__A1 RANGE
            and math.dist((dx, dz), ((aim[0]-x)/distance, (aim[1]-z)/distance)) < 1e-5
            and struct.pack(">ff", binary32(x + binary32(dx*step)), binary32(z + binary32(dz*step)))
            == end[4:8] + end[12:16])


def binding_payment(records, index):
    """A Binding impact can pay crystal leech before granting the victim's mark."""
    ci, t, op, body = records[index]
    if op != OP_HEALTH_IMPACT or not zero_padded(body, ARAL_IMPACT.size):
        return False
    target, source, damage, word, kind, flags = ARAL_IMPACT.unpack_from(body)
    if (word, kind, flags) != (CRYSTAL_IMPACT_WORD, 1, 0) or not -math.inf < damage < 0:
        return False
    for offset, (chunk, when, action, data) in enumerate(records[index+1:index+3]):
        if (chunk, when) != (ci, t):
            return False
        if action == OP_APPLY_BUFF_COMPACT and zero_padded(data, TIMED_BUFF.size):
            victim, owner, duration, instance, definition = TIMED_BUFF.unpack_from(data)
            return bool(instance and (victim, owner, duration, definition)
                        == (target, source, 4., MAGNUS_ARCANE_MARK))
        if offset or action != OP_HEALTH_IMPACT or not zero_padded(data, ARAL_IMPACT.size):
            return False
        receiver, payer, heal, word, kind, flags = ARAL_IMPACT.unpack_from(data)
        if ((receiver, payer, word, kind, flags) != (source, source, BASIC_ATTACK_IMPACT_WORD, 0, 0)
                or not 0 < heal < -damage):
            return False
    return False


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


# ARAL 04 (8454884c) #5468..5556: rank two spends 65, launches
# 226 and applies 1.75 s of slow. Fold uses the same A_Slow_Duration
# with generic slow 35 and publishes the cast cooldown on the caster.
GUST_COOLDOWN_KEY = 0x6CAED088
GUST_OVERDRIVE_COOLDOWN_BITS = 0x40E66666
GUST_RANK_FOUR_HASTED_BITS = 0x40DE6666  # 9 s / 1.30 rounded up to a 20 Hz tick
GUST_RANK_FOUR_SHARD_BITS = 0x40E1999A  # Fold +787 R7, 7.05 s
KENSEI_TEMPLATE = 412
KENSEI_SHIELD_GROWTH = 3.637  # units_full.json, shield_per_level
KENSEI_C_KEY = 0x75496095
FOLD_GUST_SLOW_BY_COOLDOWN_BITS = {0x41300000: 1.75, GUST_OVERDRIVE_COOLDOWN_BITS: 2.5}
HF_CAPTURED_KRAKEN, TANK_MINION = 364, 289
BROKEN_MYTH = 496
PIERCING_SHARD = 510
HERO_CRYSTAL_OFFSET = 158
SAMUEL_A_COOLDOWN = 0x81077EDD
SAMUEL_B_COOLDOWN = 0x7E077A24
SAMUEL_DARK_FIELD, SAMUEL_DARK_GRANT = 278, 767


def blitz_dark_pulse(rows, i):
    """Blitz f1fbeff7. An owned six-second Drifting Dark survives the
    caster's last visible attack. Require its own grant, moving field,
    rank-four damage and adjacent per-target healing on consecutive ticks
    of the half-second pulse clock (Samuel B +4488/+4768/+4856/+5016/+5168).
    """
    ci, at, _, body = rows[i]
    tick = simulation_tick(at)
    if tick is None or not zero_padded(body, ARAL_IMPACT.size):
        return False
    target, actor, amount, *tags = ARAL_IMPACT.unpack_from(body)
    caster = recent_declaration(rows, i, actor)
    victim = recent_declaration(rows, i, target)
    if (not caster or not victim or aral_actor(caster) != SAMUEL or caster[12:16] == victim[12:16]
            or aral_actor(caster[HERO_RANKS_OFFSET+4:]) != 4
            or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET))
            or tags != [CRYSTAL_IMPACT_WORD, 1, 0]):
        return False
    base, flat, pct = struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET)
    if (not base > 0 or flat or pct or not math.isclose(-amount, 25 * 100 / (100 + base), abs_tol=.001)):
        return False
    for j in range(i-1, -1, -1):
        chunk, start, op, child = rows[j]
        if chunk != ci or at-start > 6:
            return False
        if (op == OP_ENTITY_SPAWN and len(child) > ENTITY_SLOT_OFFSET and aral_actor(child) == SAMUEL_DARK_FIELD
                and aral_actor(child[ENTITY_OWNER_OFFSET:]) == actor):
            break
    else:
        return False
    born, field = simulation_tick(start), aral_actor(child[8:])
    grant = aral_grant(rows[j+1][3])
    if (not field or born is None or tick-born not in range(20, 121, 10)
            or rows[j+1][:3] != (ci, start, OP_APPLY_BUFF_COMPACT) or not grant
            or grant[:3] != (field, actor, 0x4600) or not grant[3] or grant[4] != SAMUEL_DARK_GRANT):
        return False
    # The 0.4 s formation follows the cooldown debit, after the point cast.
    debit = cast = None
    for k in range(j-1, -1, -1):
        c, t, op, b = rows[k]
        if c != ci or start-t > 1:
            break
        if aral_actor(b) != actor:
            continue
        if op == OP_MOD_COOLDOWN:
            if debit or simulation_tick(t) != born-8 or not zero_padded(b, 13):
                return False
            debit = struct.unpack_from(">IIfB", b)
        if op == OP_PLAY_PT_ABILITY and debit:
            if simulation_tick(t) != born-15 or not zero_padded(b, 17) or b[16] != 3:
                return False
            cast = b
            break
    if not cast or debit != (actor, SAMUEL_B_COOLDOWN, 26., 1):
        return False
    x, z = struct.unpack_from(">f4xf", child, 12)
    dx, dz = struct.unpack_from(">f4xf", child, 24)
    aim_x, aim_z = struct.unpack_from(">f4xf", cast, 4)
    length = math.hypot(aim_x-x, aim_z-z)
    if not (0 < length < math.inf and math.dist((dx, dz), ((aim_x-x)/length, (aim_z-z)/length)) < 1e-5):
        return False
    pulses, motion = [], []
    for k in range(j+2, len(rows)):
        chunk, t, op, b = rows[k]
        if chunk != ci or t > at:
            break
        if aral_actor(b) == field:
            if (op == OP_DESTROY_ENTITY or op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF)
                    and aral_actor(b[4:]) == grant[3]):
                return False
            if op == OP_TELEPORT_TO:
                if not zero_padded(b, 17) or b[16] or (step := simulation_tick(t)) is None:
                    return False
                drift = (step-born) * 2.8 / REPLAY_TICK_HZ
                if not math.dist(struct.unpack_from(">f4xf", b, 4), (x+dx*drift, z+dz*drift)) < .0001:
                    return False
                motion.append(step-born)
        if op == OP_HEALTH_IMPACT and b[:8] == body[:8] and t in (at, binary32((tick-10)/REPLAY_TICK_HZ)):
            if (b != body or k+1 >= len(rows) or rows[k+1][:3] != (ci, t, OP_MOD_RES)
                    or not zero_padded(rows[k+1][3], 11)
                    or rows[k+1][3][:11] != struct.pack(">IfBBB", actor, 4., 0, 0, 1)):
                return False
            pulses.append(simulation_tick(t))
    return pulses == [tick-10, tick] and motion == list(range(4, tick-born+1, 4))


def ghostwing_reward(rows, i, born, owner, victim, team, templates):
    # Rise 1511.90: 0430 Ghostwing, self 61, then five consecutive
    # 160-gold shares, including the field owner. Kindred 232 is the
    # team bonus. Verify the 5/4 ratio independently on each impact.
    for j in range(i-1, -1, -1):
        ci, when, op, b = rows[j]
        if rows[i][1] - when >= 90:
            return False
        if op == OP_ACTOR_DEATH and templates.get(aral_actor(b)) == RISE_GHOSTWING:
            break
    else:
        return False
    if not zero_padded(b, 8):
        return False
    dragon, killer = struct.unpack_from(">II", b)
    marker = aral_grant(rows[j+1][3])
    if (rows[j+1][:3] != (ci, when, OP_APPLY_BUFF_COMPACT) or not marker
            or marker[:2] != (dragon, dragon) or marker[4] != 61 or not marker[3]
            or when * REPLAY_TICK_HZ >= born):
        return False
    rewards = rows[j+2:j+7]
    recipients = {aral_actor(b) for c, t, op, b in rewards
                  if (c, t, op) == (ci, when, OP_MOD_RES) and zero_padded(b, 12)
                  and b[4:12] == struct.pack(">f4B", 160., 6, 0, 1, 0)}
    if (team not in (1, 2) or len(recipients) != 5 or owner not in recipients
            or killer not in recipients or victim in recipients):
        return False
    return True


def rise_glimmershot(rows, i, actor, target, damage, followup, templates):
    """A paid Glimmershot reaches Samuel as Kestrel fires a separate basic."""
    # Ability__Kestrel__A +1816/2104/2240/2472/2552. Rise spends
    # energy at cast, then starts the reload with the directional shot.
    ci, t, _, basic = rows[i]
    tick = simulation_tick(t)
    caster = recent_declaration(rows, i, actor)
    enemy = recent_declaration(rows, i, target)
    if (tick is None or rows[i][2] != OP_FIRE_PROJ or not caster or not enemy or aral_actor(caster) != ARAL_KESTREL
            or aral_actor(enemy) != SAMUEL or simulation_tick(followup) != tick + 3
            or aral_actor(caster[HERO_RANKS_OFFSET:]) != 5
            or aral_actor(enemy[12:]) != 3-aral_actor(caster[12:])
            or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET))):
        return False
    slot = caster[HERO_SLOT_OFFSET]
    if (not zero_padded(basic, 17) or not aral_actor(basic)
            or basic[12:17] != struct.pack(">HBBB", KESTREL_BASIC, slot, slot, enemy[HERO_SLOT_OFFSET])):
        return False
    left = i
    while left and rows[left-1][0] == ci and rows[left-1][1] >= t-1:
        left -= 1
    casts, launches, hits, ends, attacks = [], [], [], [], []
    for j in range(left, len(rows)):
        chunk, when, op, body = rows[j]
        if chunk != ci or when > followup:
            break
        if op == OP_PLAY_PT_ABILITY and aral_actor(body) == actor:
            casts.append(j)
        elif op == OP_PLAY_TGT_ABILITY and aral_actor(body) == actor and when == t:
            if not zero_padded(body, 9) or body[:9] != struct.pack(">IIB", actor, target, 8):
                return False
            attacks.append(j)
        elif op == OP_FIRE_PROJ and j != i and body[:4] == basic[:4]:
            return False
        elif op == OP_FIRE_DIR_PROJ and body[42:43] == bytes([slot]):
            launches.append(j)
        elif op == OP_HEALTH_IMPACT and body[:8] == struct.pack(">II", target, actor) and when >= t:
            if not zero_padded(body, ARAL_IMPACT.size):
                return False
            hits.append(j)
        elif op == OP_DETONATE_PROJ and launches and body[:4] == rows[launches[0]][3][:4]:
            ends.append(j)
    if (len(casts) != 1 or len(launches) != 1 or len(ends) != 1 or len(hits) != 3 or len(attacks) != 1
            or not 0 < casts[0] < launches[0] < attacks[0] < i < hits[0] < hits[1] < ends[0] < hits[2]):
        return False
    cost, (_, at, _, play) = rows[casts[0]-1:casts[0]+1]
    debit, (_, fired, _, shot) = rows[launches[0]-1:launches[0]+1]
    _, end_time, _, end = rows[ends[0]]
    if (simulation_tick(at) != tick-10 or simulation_tick(fired) != tick-1 or end_time != t
            or cost != (ci, at, OP_MOD_RES, struct.pack(">If4B2x", actor, -50., 2, 0, 1, 0))
            or not zero_padded(play, 17) or play[16]
            or debit != (ci, fired, OP_MOD_COOLDOWN, struct.pack(">IIfBx", actor, GLIMMERSHOT_RELOAD, 2.4, 1))
            or not zero_padded(shot, LAUNCH.size) or not zero_padded(end, END.size) or end[16] != 1
            or not ghostwing_reward(rows, i, tick-10, actor, target, aral_actor(caster[12:]), templates)):
        return False
    pid, muzzle, x, _, z, dx, dz, ax, az, speed, definition, owner, source = LAUNCH.unpack_from(shot)
    aim = struct.unpack_from(">f4xf", play, 4)
    length = math.dist((x, z), aim)
    hx, hz = END.unpack_from(end)[1:4:2]
    along = (hx-x)*dx + (hz-z)*dz
    front = min(along, GLIMMERSHOT_SPEED / REPLAY_TICK_HZ)
    if (not pid or pid == aral_actor(basic) or (muzzle, definition, owner, source) != (
            GLIMMER_MUZZLE, GLIMMERSHOT_PROJECTILE, slot, slot)
            or speed or (dx, dz) != (ax, az) or not 0 < length <= 10.
            or not math.dist((dx, dz), ((aim[0]-x)/length, (aim[1]-z)/length)) < 1e-5
            or not (along > 0 and math.dist((x, z), (hx, hz)) > HERO_CONTACT_RADIUS
                    and math.dist((x+dx*front, z+dz*front), (hx, hz)) <= HERO_CONTACT_RADIUS)):
        return False
    weapon, bonus, amp = struct.unpack_from(">3f", caster, HERO_WEAPON_OFFSET)
    armor, flat, pct = struct.unpack_from(">3f", enemy, HERO_ARMOR_OFFSET)
    shield, extra, scale = struct.unpack_from(">3f", enemy, HERO_SHIELD_OFFSET)
    if not (weapon > 0 and bonus >= 0 and armor > 0 and shield > 0 and amp == flat == pct == extra == scale == 0):
        return False
    # Only the basic and crystal component carry Ghostwing's 25% bonus.
    base = (weapon + bonus) * 100 / (100 + armor)
    for j, stamp, word, school, expected in zip(hits, (t, t, followup),
            (BASIC_ATTACK_IMPACT_WORD, CRYSTAL_IMPACT_WORD, BASIC_ATTACK_IMPACT_WORD),
            (0, 1, 0), (base * 1.3, 200 * 1.25 * 100 / (100 + shield), base * 1.25)):
        _, _, value, kind, ty, flags = ARAL_IMPACT.unpack_from(rows[j][3])
        if (rows[j][1] != stamp or (kind, ty, flags) != (word, school, 0)
                or not math.isclose(-value, expected, abs_tol=.001)):
            return False
    return damage == ARAL_IMPACT.unpack_from(rows[hits[1]][3])[2]


def recent_declaration(rows, i, actor):
    ci, t = rows[i][:2]
    for j in range(i-1, -1, -1):
        chunk, when, op, b = rows[j]
        if chunk != ci or t - when > REPLAY_CHUNK_SECONDS:
            break
        if op == OP_HERO_SPAWN and len(b) >= 746 and aral_actor(b[8:]) == actor:
            return b
        if op in (OP_ITEM_GRANT, OP_LEVEL_UP, OP_ACTOR_DEATH) and aral_actor(b) == actor:
            break
    return None


WARMAIL, CAPACITOR_PLATE = 538, 534


def blitz_retaliation(rows, i):
    """Item_Warmail +848/904/960/1008: 12% HP capped at 300, 50% vamp.

    Require the incoming attack, reverse crystal payment and matching heal,
    all on the same tick. Capacitor Plate +1000 increases healing by 15%.
    """
    if not 0 < i < len(rows)-1:
        return False
    ci, t = rows[i][:2]
    tick = simulation_tick(t)
    if tick is None:
        return False
    triple = rows[i-1:i+2]
    if not all(row[:3] == (ci, t, OP_HEALTH_IMPACT) and zero_padded(row[3], ARAL_IMPACT.size)
               for row in triple):
        return False
    hit, reverse, heal = [ARAL_IMPACT.unpack_from(row[3]) for row in triple]
    holder, attacker, loss, *tags = hit
    if (holder == attacker or not -math.inf < loss < 0 or tags != [BASIC_ATTACK_IMPACT_WORD, 0, 0]
            or reverse[:2] != (attacker, holder) or reverse[3:] != (BASIC_ATTACK_IMPACT_WORD, 1, 0)
            or heal[:2] != (holder, holder) or heal[3:] != (BASIC_ATTACK_IMPACT_WORD, 0, 0)):
        return False
    # Item_Warmail +1056 has a 1.5 second internal cooldown. Reject
    # repeated reverse payments by the same holder within that interval.
    for j in range(i-2, 0, -1):
        chunk, when, op, b = rows[j]
        if chunk != ci or when <= binary32((tick-3*REPLAY_TICK_HZ//2)/REPLAY_TICK_HZ):
            break
        if (op == OP_HEALTH_IMPACT and zero_padded(b, ARAL_IMPACT.size)
                and b[4:8] == triple[1][3][4:8] and b[12:16] == triple[1][3][12:16]
                and rows[j-1][:3] == (ci, when, OP_HEALTH_IMPACT)
                and rows[j-1][3][:8] == b[4:8]+b[:4]):
            return False
    owner = recent_declaration(rows, i, holder)
    victim = recent_declaration(rows, i, attacker)
    if not owner or not victim:
        return False
    count, *items = HERO_ITEM_TABLE.unpack_from(owner, HERO_ITEM_COUNT_OFFSET)
    hp, bonus_hp, amp = struct.unpack_from(">3f", victim, HERO_BASE_HP_OFFSET)
    base, bonus, pct = struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET)
    if not (count <= len(items) and WARMAIL in items[:count] and 0 < hp < math.inf
            and 0 < base < math.inf and 0 <= bonus_hp < math.inf and 0 <= bonus < math.inf
            and amp == pct == 0):
        return False
    expected = min(300., .12 * (hp + bonus_hp)) * 100 / (100 + base + bonus)
    vamp = .5 * (1.15 if CAPACITOR_PLATE in items[:count] else 1.)
    return (math.isclose(-reverse[2], expected, abs_tol=.001)
            and math.isclose(heal[2], expected * vamp, abs_tol=.001))


OBLIVION_CHILD, OBLIVION_TIMER, OBLIVION_SLEEP = 277, 770, 771


def oblivion_release(rows, i, actor, target, damage, followup):
    # Ability__Samuel__C: warning 1 s, sleep 3 s, +5952 rank 3
    # damage 450. Kindred 770 belongs to the zone, 771 to the victim.
    ci, t, op, basic = rows[i]
    tick = simulation_tick(t)
    caster = recent_declaration(rows, i, actor)
    victim = recent_declaration(rows, i, target)
    if (tick is None or not caster or not victim or op != OP_FIRE_PROJ
            or aral_actor(caster) != SAMUEL or caster[12:16] == victim[12:16]
            or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET))
            or not zero_padded(basic, 17) or not aral_actor(basic)
            or basic[12:17] != struct.pack(">HBBB", SAMUEL_BASIC, caster[HERO_SLOT_OFFSET],
                                           caster[HERO_SLOT_OFFSET], victim[HERO_SLOT_OFFSET])):
        return False
    base, bonus, pct = struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET)
    if (not (base > 0 and bonus >= 0 and pct == 0)
            or not math.isclose(-damage, 450. * 100 / (100 + base + bonus), abs_tol=.001)):
        return False
    # The marker can cross a checkpoint. Only its original full second
    # counts, never a keyframe's remaining duration.
    casts, timers = [], []
    for j in range(i-1, 0, -1):
        _, when, opcode, body = rows[j]
        if t - when > 1.5:
            break
        if opcode == OP_PLAY_PT_ABILITY and aral_actor(body) == actor and zero_padded(body, 17) and body[16] == 4:
            casts.append((j, body))
        if opcode == OP_APPLY_BUFF_COMPACT and (g := aral_grant(body)) and g[1] == actor and g[4] == OBLIVION_TIMER:
            timers.append((j, g))
    if len(timers) != 1 or len(casts) != 1:
        return False
    cast, point = casts[0]
    timer, (child, _, bits, instance, _) = timers[0]
    spawn = rows[timer-1][3]
    # +6184 rank-three debit, +6256 half-second cast (inclusive
    # first tick) and +6328 one full second of warning.
    if (not child or not instance or bits != 0x3c00 or cast >= timer-1 or cast < 2
            or simulation_tick(rows[cast][1]) != tick - (REPLAY_TICK_HZ * 3 // 2 - 1)
            or rows[cast-2][:3] != (*rows[cast][:2], OP_MOD_RES)
            or not zero_padded(rows[cast-2][3], 11)
            or rows[cast-2][3][:11] != struct.pack(">IfBBB", actor, -160., 2, 0, 1)
            or simulation_tick(rows[timer][1]) != tick - REPLAY_TICK_HZ
            or rows[timer-1][:3] != (*rows[timer][:2], OP_ENTITY_SPAWN)
            or len(spawn) <= ENTITY_SLOT_OFFSET or aral_actor(spawn) != OBLIVION_CHILD
            or aral_actor(spawn[8:]) != child or aral_actor(spawn[ENTITY_OWNER_OFFSET:]) != actor
            or spawn[12:16] != point[4:8] or spawn[20:24] != point[12:16]):
        return False
    sleeps, hits, ends, shots = [], [], [], []
    restored = False
    for j in range(timer+1, len(rows)):
        chunk, when, opcode, body = rows[j]
        if when > followup:
            break
        if opcode == OP_APPLY_BUFF_EXTENDED and aral_actor(body) == child:
            # A seek must preserve the same owner and handle with just
            # the remaining warning time, rounded to the binary16 field.
            start = simulation_tick(when)
            if (restored or chunk != ci or start is None or not start < tick
                    or not zero_padded(body, 34) or body[16:18] != b"\x00\x01"
                    or any(body[18:]) or body[:16] != struct.pack(
                        ">IIeIH", child, actor, (tick - start) / REPLAY_TICK_HZ, instance, OBLIVION_TIMER)):
                return False
            restored = True
        if (opcode in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION, OP_DESTROY_ENTITY)
                and aral_actor(body) == child):
            ends.append(j)
        if (chunk, when, opcode) == (ci, t, OP_APPLY_BUFF_COMPACT):
            g = aral_grant(body)
            if g and g[:2] == (target, actor) and g[4] == OBLIVION_SLEEP and g[3] and g[2] == 0x4200:
                sleeps.append(j)
        if opcode == OP_HEALTH_IMPACT and body[:8] == struct.pack(">II", target, actor):
            if when == t:
                hits.append(j)
            if (when == followup and zero_padded(body, ARAL_IMPACT.size)
                    and struct.unpack_from(">f", body, 8)[0] < 0 and body[12:16] == b"\x00\x05\x00\x00"):
                shots.append(j)
    if (restored != (rows[timer][0] != ci)
            or len(sleeps) != 1 or len(hits) != 1 or len(ends) != 2 or len(shots) != 1):
        return False
    hit, end = hits[0], ends[0]
    return (i < sleeps[0] < hit < end and ends[1] == end+1
            and zero_padded(rows[hit][3], ARAL_IMPACT.size)
            and ARAL_IMPACT.unpack_from(rows[hit][3]) == (target, actor, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            and rows[end][:3] == (ci, t, OP_CANCEL_BUFF) and zero_padded(rows[end][3], 8)
            and rows[end][3][:8] == struct.pack(">II", child, instance)
            and rows[end+1][:3] == (ci, t, OP_DESTROY_ENTITY) and zero_padded(rows[end+1][3], 4))


def samuel_first_bolt(rows, i, actor, target, slot, damage, template, position):
    # Ability__Samuel__A binary variables +2424/+2496: the last two
    # ranks spend 55/60 and debit 4/3 seconds. +2720/+2800 give 100 ms
    # to contact and one second between bolts. No splash on definition 98.
    ci, t, _, basic = rows[i]
    tick = simulation_tick(t)
    caster = recent_declaration(rows, i, actor)
    victim = recent_declaration(rows, i, target)
    if (tick is None or not caster or not victim or not zero_padded(basic, 17)
            or basic[14:17] != bytes([slot, slot, victim[745]])
            or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET))):
        return False
    base, bonus, pct = struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET)
    if not (base > 0 and bonus >= 0 and pct == 0):
        return False
    casts, bolts, ends, hits = [], [], [], []
    left = i
    while left and rows[left-1][0] == ci and t - rows[left-1][1] < .2:
        left -= 1
    for j in range(left, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk != ci or when - t > 1.:
            break
        if op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor and when <= t:
            casts.append(j)
        elif (op == OP_FIRE_DIR_PROJ and len(b) >= 44 and b[42] == slot
              and struct.unpack_from(">H", b, 40)[0] == SAMUEL_BOLT):
            bolts.append(j)
        elif op == OP_DETONATE_PROJ:
            ends.append(j)
        elif (when == t and op == OP_HEALTH_IMPACT and zero_padded(b, ARAL_IMPACT.size)
              and aral_actor(b[4:]) == actor and struct.unpack_from(">f", b, 8)[0] < 0):
            hits.append(j)
    if len(casts) != 1 or len(bolts) != 2 or len(hits) != 1:
        return False
    cast = casts[0]
    first, second = bolts
    if (not cast or not cast < first < i < hits[0] < second
            or [simulation_tick(rows[j][1]) for j in (cast, first, second)]
            != [tick-2, tick-1, tick-1+REPLAY_TICK_HZ]):
        return False
    play, launch = rows[cast][3], rows[first][3]
    fee, debit = rows[cast-1], rows[first-1]
    if (not zero_padded(play, 17) or play[16] != 1
            or fee[:3] != (ci, rows[cast][1], OP_MOD_RES) or not zero_padded(fee[3], 12)
            or fee[3][:4] != play[:4] or fee[3][8:12] != bytes([2, 0, 1, 0])
            or debit[:3] != (ci, rows[first][1], OP_MOD_COOLDOWN) or not zero_padded(debit[3], 13)
            or launch[:4] == basic[:4] or rows[second][3][:4] == basic[:4]):
        return False
    cost = -struct.unpack_from(">f", fee[3], 4)[0]
    if cost not in (55., 60.):
        return False
    cooldown, raw = (4., 150.) if cost == 55. else (3., 210.)
    if struct.unpack_from(">IIfB", debit[3]) != (actor, SAMUEL_A_COOLDOWN, cooldown, 1):
        return False
    expected = raw * 100 / (100 + base + bonus)
    if template == GRUMPJAW_TEMPLATE:
        expected *= LIVING_ARMOR_FULL
    if (not math.isclose(-damage, expected, abs_tol=.001)
            or ARAL_IMPACT.unpack_from(rows[hits[0]][3]) != (target, actor, damage, CRYSTAL_IMPACT_WORD, 1, 0)):
        return False
    aim = struct.unpack_from(">f4xf", play, 4)
    if position is None:
        # During forced movement the target's 0403 destination replaces
        # the walking estimate. Require the same exact XZ as Samuel's aim.
        for j in range(cast-1, -1, -1):
            chunk, when, op, b = rows[j]
            if chunk != ci or t - when > .25:
                break
            if op == OP_AUTO_MOVE and aral_actor(b) == target:
                if zero_padded(b, 20):
                    position = struct.unpack_from(">f4xf", b, 8)
                break
    if position != aim:
        return False
    ends = [j for j in ends if rows[j][3][:4] == launch[:4]]
    return (len(ends) == 1 and ends[0] > hits[0] and rows[ends[0]][1] == t
            and zero_padded(rows[ends[0]][3], 17)
            and paired_bolts(launch, rows[second][3], rows[ends[0]][3], aim, slot, REPLAY_TICK_HZ))


def fold_ion_impact(rows, i, actor, target, damage, followup):
    """Bind an Ion Cannon edge hit to its warning, then balance the lethal basic."""
    # Ability__Baron__C +5840/+6048/+6256/+6336/+6416/+6488, Kindred
    # 594. The blast and the basic have independent clocks and payments.
    ci, at, _, shot = rows[i]
    tick = simulation_tick(at)
    caster = recent_declaration(rows, i, actor)
    if (tick is None or not caster or aral_actor(caster) != ARAL_BARON
            or aral_actor(caster[HERO_RANKS_OFFSET+8:]) != 2
            or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET-4))
            or not zero_padded(shot, 17) or not aral_actor(shot)
            or shot[12:16] != struct.pack(">HBB", 10, caster[HERO_SLOT_OFFSET], caster[HERO_SLOT_OFFSET])):
        return False
    _, bonus, amp = struct.unpack_from(">3f", caster, HERO_WEAPON_OFFSET)
    expected = (750. + 1.2 * bonus) * .65 * .5
    if amp or not 0 <= bonus < math.inf or not math.isclose(-damage, expected, abs_tol=.001):
        return False
    start = tick - round(ION_DELAY * REPLAY_TICK_HZ)
    casts, fixes, payments, deaths = [], [], [], []
    lane = None
    left = i
    while left and rows[left-1][0] == ci:
        left -= 1
    for j in range(left, len(rows)):
        chunk, t, op, b = rows[j]
        if chunk != ci or t > followup:
            break
        if op == OP_ENTITY_SPAWN and aral_actor(b[8:]) == target:
            if (lane or len(b) < 117 or aral_actor(b) != TANK_MINION or b[116] != shot[16]
                    or aral_actor(b[ENTITY_OWNER_OFFSET:]) != 0xffffffff):
                return False
            lane = b
        elif op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor and b[16:17] == b"\x03":
            casts.append(j)
        elif op == OP_MOVE_CORR and aral_actor(b) == target:
            if t <= at:
                fixes.append((simulation_tick(t), b))
        elif op == OP_HEALTH_IMPACT and aral_actor(b) == target:
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            payments.append((j, t, ARAL_IMPACT.unpack_from(b)))
        elif op == OP_ACTOR_DEATH and aral_actor(b) == target:
            deaths.append((j, t, aral_actor(b[4:])))
    if not lane or len(casts) != 1 or not fixes or len(payments) != 2 or len(deaths) != 1:
        return False
    cast = casts[0]
    _, when, _, play = rows[cast]
    if (cast + 3 >= i or simulation_tick(when) != start or not zero_padded(play, 17)
            or [r[:3] for r in rows[cast+1:cast+4]] != [
                (ci, when, op) for op in (OP_ENTITY_SPAWN, OP_APPLY_BUFF_COMPACT, OP_MOD_COOLDOWN)]):
        return False
    spawn, grant, cooldown = (r[3] for r in rows[cast+1:cast+4])
    if (len(spawn) < 117 or aral_actor(spawn) != ION_WARNING_CHILD
            or aral_actor(spawn[ENTITY_OWNER_OFFSET:]) != actor
            or spawn[12:16] + spawn[20:24] != play[4:8] + play[12:16]
            or not zero_padded(cooldown, 13)
            or struct.unpack_from(">IIfB", cooldown) != (actor, 0x845EBD9C, 70., 1)):
        return False
    child = aral_actor(spawn[8:])
    g = aral_grant(grant)
    if (not child or not g or not g[3] or g != (child, actor, 0x3d33, g[3], ION_WARNING_GRANT)):
        return False
    ends = [(j, t, op, b) for j, (_, t, op, b) in enumerate(rows[cast+3:i], cast+3)
            if op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION, OP_DESTROY_ENTITY)
            and aral_actor(b) == child]
    if len(ends) != 2:
        return False
    (j, t, op, cancel), (k, t2, op2, destroy) = ends
    if (k != j+1 or t != t2 or simulation_tick(t) != start + round(ION_WARNING_SECONDS * REPLAY_TICK_HZ)
            or (op, op2) != (OP_CANCEL_BUFF, OP_DESTROY_ENTITY)
            or not zero_padded(cancel, 8) or aral_actor(cancel[4:]) != g[3] or not zero_padded(destroy, 4)):
        return False
    step, fix = fixes[-1]
    if not zero_padded(fix, 12) or step is None or not 0 <= tick - step <= 6:
        return False
    distance = math.dist(struct.unpack_from(">ff", fix, 4), struct.unpack_from(">f4xf", play, 4))
    (first, time, hit), (last, paid, basic) = payments
    death, died, killer = deaths[0]
    return (ION_INNER_RADIUS < distance <= 5. and i < first < last < death
            and time == at and hit == (target, actor, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            and paid == followup == died and killer == actor and basic[2] < 0
            and basic == (target, actor, basic[2], 5, 0, 0)
            and math.isclose(struct.unpack_from(">f", lane, 36)[0], -damage-basic[2], abs_tol=.001))


MIHO_TEMPLATE = 919
MIHO_SHIELD_GROWTH = 3.182  # delivery/units.json
BONUS_DEFENSE = 2
MIHO_B_DAMAGE_REDUCTION = .25
SAMUEL_A_RANK_THREE_DAMAGE = 120.


SAMUEL_EMPOWERED_BOLT = 99


def blitz_second_wand(rows, i, actor, target, damage, followup):
    """Ability__Samuel__A +2072/+2424/+2720/+2800. Both definition 98
    shots keep the original heading, even if Samuel walks between them.
    Require the second origin, both terminals and the tank minion's own
    slot, position and separate weapon payment.
    """
    ci, at, _, basic = rows[i]
    tick = simulation_tick(at)
    caster = recent_declaration(rows, i, actor)
    raw = 60 + 4*30 + 30
    if (tick is None or not caster or aral_actor(caster) != SAMUEL
            or aral_actor(caster[HERO_RANKS_OFFSET:]) != 5
            or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET))
            or not zero_padded(basic, 17) or not aral_actor(basic)
            or damage != -raw * .7):
        return False
    slot = caster[HERO_SLOT_OFFSET]
    if basic[12:16] != struct.pack(">HBB", SAMUEL_BASIC, slot, slot):
        return False
    first = tick - REPLAY_TICK_HZ - REPLAY_TICK_HZ // 10
    second = first + REPLAY_TICK_HZ
    bolts, casts, debits, hits = [], [], [], []
    ends, positions = defaultdict(list), {}
    declared = False
    left = i
    while left and rows[left-1][0] == ci:
        left -= 1
    for j in range(left, len(rows)):
        chunk, t, op, b = rows[j]
        if chunk != ci or t > followup:
            break
        if op == OP_ENTITY_SPAWN and len(b) > ENTITY_SLOT_OFFSET and b[ENTITY_SLOT_OFFSET] == basic[16]:
            declared = (aral_actor(b) == TANK_MINION and aral_actor(b[8:]) == target
                        and aral_actor(b[ENTITY_OWNER_OFFSET:]) == 0xffffffff)
        if op in (OP_DESTROY_ENTITY, OP_ACTOR_DEATH) and aral_actor(b) == target and t < followup:
            return False
        step = simulation_tick(t)
        if step is None:
            return False
        if step < first-1:
            continue
        if op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor:
            casts.append((step, b))
        elif op == OP_MOD_COOLDOWN and aral_actor(b) == actor:
            debits.append((step, b))
        elif op == OP_FIRE_DIR_PROJ and b[42:43] == bytes([slot]):
            bolts.append((step, b))
        elif op == OP_DETONATE_PROJ:
            ends[b[:4]].append((step, j, b))
        elif op == OP_MOVE_CORR and second-1 <= step <= tick and aral_actor(b) in (actor, target):
            if not zero_padded(b, 12) or step != second-1:
                return False
            positions[aral_actor(b)] = struct.unpack_from(">ff", b, 4)
        elif (op == OP_HEALTH_IMPACT and aral_actor(b[4:]) == actor
              and (b[12:14] == b"\x00\x0a" or aral_actor(b) == target)):
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            hits.append((step, j, ARAL_IMPACT.unpack_from(b)))
    if (not declared or positions.keys() != {actor, target} or len(casts) != 1
            or casts[0][0] != first-1 or not zero_padded(casts[0][1], 17) or casts[0][1][16] != 1
            or len(debits) != 1 or debits[0][0] != first or not zero_padded(debits[0][1], 13)
            or struct.unpack_from(">IIfB", debits[0][1]) != (actor, SAMUEL_A_COOLDOWN, 3., 1)
            or [s for s, _ in bolts] != [first, second]
            or [s for s, _, _ in hits] != [first+1, tick, simulation_tick(followup)]
            or hits[0][2][0] in (actor, target)
            or hits[0][2][3:] != (CRYSTAL_IMPACT_WORD, 1, 0)
            or hits[1][1] != i+1 or hits[1][2] != (target, actor, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or hits[2][2][0] != target or not -math.inf < hits[2][2][2] < 0
            or hits[2][2][3:] != (BASIC_ATTACK_IMPACT_WORD, 0, 0)):
        return False
    # The first wand hit an opposing hero. Its own payment must match
    # that hero's shield before the unshielded lane hit can be attributed.
    _, index, hit = hits[0]
    enemy = recent_declaration(rows, index, hit[0])
    if not enemy or {aral_actor(enemy[12:]), aral_actor(caster[12:])} != {1, 2}:
        return False
    base, flat, pct = struct.unpack_from(">3f", enemy, HERO_SHIELD_OFFSET)
    if not (base > 0 and flat >= 0 and pct == 0
            and math.isclose(-hit[2], raw * 100 / (100 + base + flat), abs_tol=.001)):
        return False
    aim = struct.unpack_from(">f4xf", casts[0][1], 4)
    rays = samuel_rays(bolts[0][1], bolts[1][1], aim, slot)
    if not rays or rays[1][1] != positions[actor]:
        return False
    for (pid, origin, direction), (start, bolt), (step, index, _) in zip(rays, bolts, hits):
        if pid == aral_actor(basic) or len(ends[bolt[:4]]) != 1:
            return False
        when, terminal, body = ends[bolt[:4]][0]
        if when != step or terminal != index+1 or len(body) != END.size:
            return False
        _, x, y, z, flag = END.unpack(body)
        point = tuple(o + d * SAMUEL_SPEED * (step-start) / REPLAY_TICK_HZ for o, d in zip(origin, direction))
        if y != .5 or flag != 1 or not math.dist(point, (x, z)) < 1e-5:
            return False
    return math.dist(point, positions[target]) <= .85 + PROJECTILE_HIT_PADDING


def fold_empowered_bolt(rows, i, actor, target, damage, followup):
    """Ability__Samuel__A_Empowered +3784 gives 75 + 4*30 + 30 at rank five.

    Reconstruct both rays and detonation endpoints, including the common
    bystander, the first splash and the later, separate basic payment.
    """
    ci, t, _, basic = rows[i]
    tick = simulation_tick(t)
    caster = recent_declaration(rows, i, actor)
    if (tick is None or simulation_tick(followup) != tick+4 or damage != -225
            or not caster or aral_actor(caster) != SAMUEL or aral_actor(caster[HERO_RANKS_OFFSET:]) != 5
            or any(caster[HERO_CRYSTAL_OFFSET:HERO_CRYSTAL_OFFSET+12]) or not zero_padded(basic, 17)):
        return False
    slot = caster[HERO_SLOT_OFFSET]
    if basic[12:16] != struct.pack(">HBB", SAMUEL_BASIC, slot, slot) or not aral_actor(basic):
        return False
    first = i
    while first and rows[first-1][0] == ci and t-rows[first-1][1] < 1.1:
        first -= 1
    launches, ends, hits, debits, basics = [], {}, {}, [], []
    for j in range(first, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk != ci or when > followup:
            break
        step = simulation_tick(when)
        if (op == OP_MOD_COOLDOWN and zero_padded(b, 13)
                and NOTE_COOLDOWN.unpack_from(b) == (actor, SAMUEL_A_COOLDOWN, 0x3fc00000, 1)):
            debits.append(j)
        elif op == OP_FIRE_DIR_PROJ and zero_padded(b, LAUNCH.size) and b[42] == slot:
            pid, muzzle, x, y, z, dx, dz, ax, az, speed, definition, _, source = LAUNCH.unpack_from(b)
            if (not pid or pid in ends or pid == aral_actor(basic) or source != slot or muzzle != SAMUEL_MUZZLE
                    or definition != SAMUEL_EMPOWERED_BOLT or speed != SAMUEL_SPEED or (dx, dz) != (ax, az)
                    or not math.isclose(math.hypot(dx, dz), 1., abs_tol=1e-5)):
                return False
            launches.append((j, step, pid, (x, y, z), (dx, dz)))
        elif op == OP_DETONATE_PROJ and any(aral_actor(b) == ray[2] for ray in launches):
            if not zero_padded(b, END.size) or aral_actor(b) in ends:
                return False
            ends[aral_actor(b)] = j, step, END.unpack_from(b)[1:]
        elif op == OP_HEALTH_IMPACT and aral_actor(b[4:]) == actor and zero_padded(b, ARAL_IMPACT.size):
            victim, _, amount, *tags = ARAL_IMPACT.unpack_from(b)
            if amount < 0 and victim == target and tags == [BASIC_ATTACK_IMPACT_WORD, 0, 0]:
                basics.append(when)
            if step in (tick-REPLAY_TICK_HZ, tick) and tags == [CRYSTAL_IMPACT_WORD, 1, 0] and amount < 0:
                hits.setdefault(step, []).append((j, victim, amount))
    if len(launches) != 2 or len(ends) != 2 or basics != [followup]:
        return False
    a, b = launches
    resource = rows[a[0]-1]
    if (debits != [a[0]-2] or resource[:3] != (ci, rows[a[0]][1], OP_MOD_RES)
            or not zero_padded(resource[3], 11) or aral_actor(resource[3]) != actor
            or resource[3][8:11] != bytes((2, 1, 1)) or a[3] != b[3] or not math.dist(a[4], b[4]) < 1e-5
            or not b[0] < i or a[1] != tick-REPLAY_TICK_HZ-1 or b[1] != tick-1):
        return False
    for launch, step, pid, (x, _, z), (dx, dz) in launches:
        end, at, (ex, ey, ez, flag) = ends[pid]
        payments = hits.get(step+1, [])
        travel = SAMUEL_SPEED / REPLAY_TICK_HZ
        if (at != step+1 or (ey, flag) != (.5, 1)
                or not math.dist((ex, ez), (x+travel*dx, z+travel*dz)) < 1e-5
                or not payments or not all(launch < j < end for j, _, _ in payments)
                or payments[-1][0] != end-1):
            return False
    left, right = hits[tick-REPLAY_TICK_HZ], hits[tick]
    return (len(left) == 3 and len(right) == 2 and i < right[0][0]
            and left[0][1:] == (target, damage*.7) and right[1][1:] == (target, damage)
            and left[1][1:] == right[0][1:] and left[2][2] == damage
            and len({actor, target, left[1][1], left[2][1]}) == 4)


def second_wand_lane_hit(rows, i, actor, target, damage, followup, lane):
    """A second Malice & Verdict bolt reaches a minion as a new basic leaves."""
    # Ability__Samuel__A +2424/+2568/+2720/+2800, A_Empowered
    # +3728/+3792. At rank five without CP the two minion payments
    # are 70% of 210 and 225. A full-range miss and a first-step hit
    # have different 0410 positions even though the headings agree.
    ci, t, _, basic = rows[i]
    tick = simulation_tick(t)
    caster = recent_declaration(rows, i, actor)
    empowered = lane == 288
    bolt, selector, cooldown, raw = (
        (SAMUEL_EMPOWERED_BOLT, 2, 1.5, 225.) if empowered else (SAMUEL_BOLT, 1, 3., 210.))
    if (tick is None or lane not in (288, 336) or not caster or aral_actor(caster) != SAMUEL
            or aral_actor(caster[HERO_RANKS_OFFSET:]) != 5
            or any(caster[HERO_CRYSTAL_OFFSET:HERO_CRYSTAL_OFFSET+12])
            or not zero_padded(basic, 17) or not aral_actor(basic) or damage != binary32(-raw * .7)):
        return False
    slot = caster[HERO_SLOT_OFFSET]
    if basic[12:16] != struct.pack(">HBB", SAMUEL_BASIC, slot, slot):
        return False
    first = tick - REPLAY_TICK_HZ - 1
    casts, debits, rays, ends, hits = [], [], [], defaultdict(list), []
    left = i
    while left and rows[left-1][0] == ci:
        left -= 1
    declared = False
    for j in range(left, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk != ci or when > followup:
            break
        if op == OP_ENTITY_SPAWN and len(b) > ENTITY_SLOT_OFFSET and aral_actor(b[8:]) == target:
            declared = aral_actor(b) == lane and b[ENTITY_SLOT_OFFSET] == basic[16]
        if (op in (OP_ACTOR_DEATH, OP_DESTROY_ENTITY) and aral_actor(b) == target
                and not (when == followup and hits and hits[-1][0] == followup)):
            declared = False
        if t - when > 1.15:
            continue
        step = simulation_tick(when)
        if op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor:
            casts.append((step, b))
        elif op == OP_MOD_COOLDOWN and aral_actor(b) == actor:
            if not zero_padded(b, 13):
                return False
            debits.append((step, *struct.unpack_from(">IIfB", b)))
        elif op == OP_FIRE_DIR_PROJ and b[42:43] == bytes([slot]):
            if not zero_padded(b, LAUNCH.size):
                return False
            rays.append((step, LAUNCH.unpack_from(b)))
        elif op == OP_DETONATE_PROJ:
            ends[aral_actor(b)].append((step, j, b))
        elif op == OP_HEALTH_IMPACT and b[:8] == struct.pack(">II", target, actor):
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            payment = ARAL_IMPACT.unpack_from(b)[2:]
            if when in (t, followup):
                hits.append((when, j, *payment))
            elif t < when < followup:
                # Drifting Dark pulses every half second. Only an exact
                # continuation of both preceding payments is independent.
                if not empowered or payment != (-12.5, CRYSTAL_IMPACT_WORD, 1, 0) or step is None:
                    return False
                if [simulation_tick(at) for _, at, code, prior in rows[left:j]
                        if code == op and prior == b and when-at < 1.1] != [
                            step-REPLAY_TICK_HZ, step-REPLAY_TICK_HZ//2]:
                    return False
    if (not declared or len(casts) != 1 or casts[0][0] != first-1 or not zero_padded(casts[0][1], 17)
            or casts[0][1][16] != selector or debits != [(first, actor, SAMUEL_A_COOLDOWN, cooldown, 1)]
            or [step for step, _ in rays] != [first, tick-1]
            or len(hits) != 2 or hits[0][1] <= i or hits[0][0] != t
            or hits[0][2:] != (damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or hits[1][0] != followup or not -math.inf < hits[1][2] < 0
            or hits[1][3:] != (BASIC_ATTACK_IMPACT_WORD, 0, 0)):
        return False
    aim = struct.unpack_from(">f4xf", casts[0][1], 4)
    ids = {aral_actor(basic)}
    heading = None
    for step, (pid, muzzle, x, _, z, dx, dz, ax, az, speed, definition, owner, source) in rays:
        if (not pid or pid in ids or len(ends[pid]) != 1 or muzzle != SAMUEL_MUZZLE
                or (speed, definition, owner, source) != (SAMUEL_SPEED, bolt, slot, slot)
                or (dx, dz) != (ax, az)):
            return False
        ids.add(pid)
        if heading is None:
            distance = math.dist((x, z), aim)
            # A point command can aim beyond range. The normal bolt
            # must stop at the range limit, before reaching that aim.
            if not 0 < distance < math.inf or (distance <= 10.) != empowered:
                return False
            heading = ((aim[0]-x)/distance, (aim[1]-z)/distance)
        at, terminal, body = ends[pid][0]
        travel = 10. if step == first and not empowered else SAMUEL_SPEED / REPLAY_TICK_HZ
        if (not math.dist(heading, (dx, dz)) < 1e-5 or not zero_padded(body, END.size)
                or at != step + math.ceil(travel * REPLAY_TICK_HZ / speed)
                or step == tick-1 and terminal <= hits[0][1]):
            return False
        _, ex, ey, ez, flag = END.unpack_from(body)
        if (ey, flag) != (.5, 1) or not math.dist((ex, ez), (x+travel*dx, z+travel*dz)) < 1e-5:
            return False
    return True


def fold_overdrive_wands(rows, i, actor, target, damage, followup):
    """A rank-five wand hits a tank minion, the other a newly visible hero."""
    # Ability__Samuel__A +2072/+2424/+2720/+2800. Both definition 98
    # rays terminate on their first step. The 95 basic has its own ID.
    ci, at, opcode, basic = rows[i]
    tick = simulation_tick(at)
    caster = recent_declaration(rows, i, actor)
    victim = recent_declaration(rows, i, target)
    if (tick is None or opcode != OP_FIRE_PROJ or not caster or not victim or aral_actor(caster) != SAMUEL
            or aral_actor(caster[HERO_RANKS_OFFSET:]) != 5
            or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET))
            or struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET) != (20., 0., 0.)
            or {aral_actor(b[12:]) for b in (caster, victim)} != {1, 2}
            or not zero_padded(basic, 17) or not aral_actor(basic)):
        return False
    slot = caster[HERO_SLOT_OFFSET]
    if basic[12:17] != struct.pack(">HBBB", SAMUEL_BASIC, slot, slot, victim[HERO_SLOT_OFFSET]):
        return False
    first = tick - REPLAY_TICK_HZ - 1
    casts, debits, bolts, hits, ends = [], [], [], [], defaultdict(list)
    left = i
    while left and rows[left-1][0] == ci and at - rows[left-1][1] < 1.2:
        left -= 1
    for j in range(left, len(rows)):
        chunk, t, op, b = rows[j]
        if chunk != ci or t > followup:
            break
        step = simulation_tick(t)
        if step is None:
            return False
        if op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor:
            casts.append((step, b))
        elif op == OP_MOD_COOLDOWN and aral_actor(b) == actor:
            debits.append((step, b))
        elif op == OP_FIRE_DIR_PROJ and b[42:43] == bytes([slot]):
            bolts.append((step, b))
        elif op == OP_DETONATE_PROJ:
            ends[b[:4]].append((step, j, b))
        elif (op == OP_HEALTH_IMPACT and aral_actor(b[4:]) == actor
              and (step == first+1 or aral_actor(b) == target)):
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            hits.append((step, j, ARAL_IMPACT.unpack_from(b)))
    if (len(casts) != 1 or casts[0][0] != first-1 or not zero_padded(casts[0][1], 17)
            or casts[0][1][16] != 1 or len(debits) != 1 or debits[0][0] != first
            or not zero_padded(debits[0][1], 13)
            or struct.unpack_from(">IIfB", debits[0][1]) != (actor, SAMUEL_A_COOLDOWN, 3., 1)
            or [s for s, _ in bolts] != [first, tick-1]
            or [s for s, _, _ in hits] != [first+1, tick, simulation_tick(followup)]
            or hits[1][1] != i+1 or hits[1][2] != (target, actor, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or hits[2][2][3:] != (BASIC_ATTACK_IMPACT_WORD, 0, 0) or not -math.inf < hits[2][2][2] < 0):
        return False
    aim = struct.unpack_from(">f4xf", casts[0][1], 4)
    rays = samuel_rays(bolts[0][1], bolts[1][1], aim, slot)
    if not rays or rays[0][1] != rays[1][1]:
        return False
    for (pid, origin, direction), (_, bolt), (step, index, _) in zip(rays, bolts, hits):
        if pid == aral_actor(basic) or len(ends[bolt[:4]]) != 1:
            return False
        when, terminal, body = ends[bolt[:4]][0]
        if when != step or terminal <= index or len(body) != END.size:
            return False
        _, x, y, z, flag = END.unpack(body)
        point = tuple(o + d * SAMUEL_SPEED / REPLAY_TICK_HZ for o, d in zip(origin, direction))
        if y != .5 or flag != 1 or not math.dist(point, (x, z)) < 1e-5:
            return False
    raw = 60 + 4*30 + 30
    _, index, hit = hits[0]
    if hit[0] in (actor, target) or hit[2:] != (-raw * .7, CRYSTAL_IMPACT_WORD, 1, 0):
        return False
    for j in range(index-1, -1, -1):
        _, _, op, b = rows[j]
        if op in (OP_DESTROY_ENTITY, OP_ACTOR_DEATH) and aral_actor(b) == hit[0]:
            return False
        if op == OP_ENTITY_SPAWN and aral_actor(b[8:]) == hit[0]:
            if (len(b) <= ENTITY_SLOT_OFFSET or aral_actor(b) != TANK_MINION
                    or aral_actor(b[ENTITY_OWNER_OFFSET:]) != 0xffffffff):
                return False
            break
    else:
        return False
    # A masked Fold checkpoint carries level-one shield. Require the
    # next full declaration with no intervening defense or level change.
    for j in range(i+1, len(rows)):
        chunk, _, op, b = rows[j]
        if chunk > ci+1:
            break
        if op == OP_HERO_SPAWN and aral_actor(b[8:]) == target:
            if (chunk != ci+1 or len(b) <= HERO_SLOT_OFFSET or b[:16] != victim[:16]
                    or b[HERO_SLOT_OFFSET] != victim[HERO_SLOT_OFFSET]
                    or b[HERO_LEVEL_OFFSET:HERO_LEVEL_OFFSET+4] != victim[HERO_LEVEL_OFFSET:HERO_LEVEL_OFFSET+4]):
                return False
            base, flat, pct = struct.unpack_from(">3f", b, HERO_SHIELD_OFFSET)
            return (base > 20 and flat >= 0 and pct == 0
                    and math.isclose(-damage, raw * 100 / (100 + base + flat), abs_tol=.001))
        if aral_actor(b) == target and (op in (OP_LEVEL_UP, OP_ITEM_GRANT, OP_ACTOR_DEATH)
                                        or (op == OP_MOD_ATTR and b[12:13] == bytes([8]))):
            return False
    return False


def fold_split_wands(rows, i, actor, target, damage, followup):
    """Malice & Verdict hit different victims. Only wand two hit the basic target."""
    # Ability__Samuel__A +2072/+2424/+2720/+2800. Rank four deals
    # 150 before shield and launches two independent definition 98s.
    ci, t, _, basic = rows[i]
    tick = simulation_tick(t)
    caster = recent_declaration(rows, i, actor)
    victim = recent_declaration(rows, i, target)
    if (tick is None or not caster or not victim or aral_actor(caster) != SAMUEL
            or aral_actor(caster[HERO_RANKS_OFFSET:]) != 4
            or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET))
            or not zero_padded(basic, 17) or not aral_actor(basic)):
        return False
    slot = caster[HERO_SLOT_OFFSET]
    if basic[12:17] != struct.pack(">HBBB", SAMUEL_BASIC, slot, slot, victim[HERO_SLOT_OFFSET]):
        return False
    second = tick - REPLAY_TICK_HZ // 10
    first = second - REPLAY_TICK_HZ
    casts, debits, bolts, hits, stops = [], [], [], [], []
    ends = defaultdict(list)
    left = i
    while left and rows[left-1][0] == ci and t - rows[left-1][1] < 1.2:
        left -= 1
    for j in range(left, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk != ci or when > followup:
            break
        step = simulation_tick(when)
        if step is None:
            return False
        if op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor:
            casts.append((step, b))
        elif op == OP_MOD_COOLDOWN and aral_actor(b) == actor:
            debits.append((step, b))
        elif op == OP_FIRE_DIR_PROJ and b[42:43] == bytes([slot]):
            bolts.append((step, b))
        elif op == OP_DETONATE_PROJ:
            ends[b[:4]].append((step, j, b))
        elif op == OP_STOP_ACTOR and aral_actor(b) == target:
            stops.append((step, b))
        elif stops and step <= tick and (
                (op in (OP_MOVE_TO, OP_SRV_MOVE) and b[:1] == basic[16:17])
                or (op in (OP_AUTO_MOVE, OP_TELEPORT_TO, OP_MOVE_AND_FACE) and aral_actor(b) == target)
                or (op == OP_MOVE_CORR and aral_actor(b) == target
                    and b[4:12] != stops[0][1][4:8] + stops[0][1][12:16])):
            return False
        elif op == OP_HEALTH_IMPACT and aral_actor(b[4:]) == actor and (
                b[12:14] == b"\x00\x0a" or (step >= tick and aral_actor(b) == target)):
            hits.append((step, j, b))
    if (len(casts) != 1 or casts[0][0] != first-1 or not zero_padded(casts[0][1], 17)
            or casts[0][1][16] != 1 or len(debits) != 1 or debits[0][0] != first
            or not zero_padded(debits[0][1], 13)
            or struct.unpack_from(">IIfB", debits[0][1]) != (actor, SAMUEL_A_COOLDOWN, 4., 1)
            or [s for s, _ in bolts] != [first, second] or len(stops) != 1
            or not first < stops[0][0] <= second or not zero_padded(stops[0][1], 17)
            or [s for s, _, _ in hits] != [first+1, tick, simulation_tick(followup)]
            or hits[1][1] <= i or aral_actor(hits[0][2]) in (actor, target)):
        return False
    terminals = []
    for (start, bolt), (step, index, hit) in zip(bolts, hits):
        end = ends[bolt[:4]]
        recipient = recent_declaration(rows, index, aral_actor(hit))
        if (not recipient or len(end) != 1 or end[0][0] != step or end[0][1] <= index
                or bolt[:4] == basic[:4] or not zero_padded(hit, ARAL_IMPACT.size)
                or hit[12:16] != bytes.fromhex("000a0100")):
            return False
        base, flat, pct = struct.unpack_from(">3f", recipient, HERO_SHIELD_OFFSET)
        amount = -struct.unpack_from(">f", hit, 8)[0]
        if not (base > 0 and flat >= 0 and pct == 0
                and math.isclose(amount, 150 * 100 / (100 + base + flat), abs_tol=.001)):
            return False
        terminals.append((step-start, end[0][2]))
    paid = hits[2][2]
    return (aral_actor(hits[1][2]) == target and struct.unpack_from(">f", hits[1][2], 8)[0] == damage
            and zero_padded(paid, ARAL_IMPACT.size) and paid[12:16] == bytes.fromhex("00050000")
            and struct.unpack_from(">f", paid, 8)[0] < 0
            and second_wand_contact(bolts[0][1], bolts[1][1], terminals,
                                    struct.unpack_from(">f4xf", casts[0][1], 4),
                                    struct.unpack_from(">f4xf", stops[0][1], 4), slot, REPLAY_TICK_HZ))


def rise_tendril_crossing(rows, i, actor, target, damage, followup, fan):
    """A Rona leap crosses one tendril as Malene launches a separate basic."""
    ci, at, _, basic = rows[i]
    tick = simulation_tick(at)
    if (tick is None or fan.profiles.get(actor) != TENDRILS or not zero_padded(basic, 17)
            or not aral_actor(basic) or struct.unpack_from(">H", basic, 12)[0] != MALENE_LIGHT_BASIC):
        return False
    caster, victim = (recent_declaration(rows, i, a) for a in (actor, target))
    if (not caster or not victim or aral_actor(caster) != ARAL_MALENE or aral_actor(victim) != ARAL_RONA
            or basic[14:17] != bytes([caster[HERO_SLOT_OFFSET]]*2 + [victim[HERO_SLOT_OFFSET]])
            or aral_actor(caster[12:]) == aral_actor(victim[12:])):
        return False
    # Ability__Malene__A2 +2928, rank four. Broken Myth pierces 45%.
    count, *items = HERO_ITEM_TABLE.unpack_from(caster, HERO_ITEM_COUNT_OFFSET)
    power, flat, pct = struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET)
    base, bonus, scale = struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET)
    shield = (base + bonus) * (1 + scale)
    if (count > len(items) or BROKEN_MYTH not in items[:count] or not 0 < power < math.inf
            or flat or pct or not 0 <= shield < math.inf or aral_actor(caster[HERO_RANKS_OFFSET:]) != 4):
        return False
    raw = binary32(120 + binary32(binary32(.65) * power))
    pierced = binary32(binary32(.45) * shield)
    if -damage != binary32(binary32(raw * binary32(100 + pierced)) / binary32(100 + shield)):
        return False
    # The full fan ends one tick later. The independent shots and their
    # per-ray contacts are decoded by wire_piercing (ARM64 0xCD6D28).
    step = TENDRILS.speed / REPLAY_TICK_HZ
    start = tick + 1 - math.ceil(TENDRILS.distance / step)
    rays = fan.flights.get((actor, start))
    if (not rays or not fan.complete(TENDRILS, rays, tick+1)
            or [(s, v) for s, v, _ in fan.hits[actor, target] if start <= s <= tick+1] != [(tick, damage)]
            or any(start <= t*REPLAY_TICK_HZ <= tick+1 for t in fan.off_tick_hits[actor, target])):
        return False
    left = i
    while left and rows[left-1][0] == ci and at-rows[left-1][1] < 1.:
        left -= 1
    path, hits = [], []
    for j in range(left, len(rows)):
        chunk, t, op, b = rows[j]
        if chunk != ci or t > at + 1.:
            break
        if op in (OP_MOVE_TO, OP_SRV_MOVE) and b[:1] == basic[16:17] and path:
            return False
        if aral_actor(b) == target and op in (OP_STOP_ACTOR, OP_PLAY_PT_ABILITY, OP_AUTO_MOVE,
                                             OP_MOVE_CORR, OP_TELEPORT_TO, OP_ACTOR_DEATH):
            path.append((simulation_tick(t), op, b))
            if op == OP_MOVE_CORR and t > at:
                break
        if op == OP_HEALTH_IMPACT and b[:8] == struct.pack(">II", target, actor):
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            hits.append((j, t, *ARAL_IMPACT.unpack_from(b)[2:]))
    if (len(hits) != 2 or hits[0][0] <= i or hits[0][1:] != (at, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or hits[1][1] != followup or not -math.inf < hits[1][2] < 0
            or hits[1][3:] != (BASIC_ATTACK_IMPACT_WORD, 1, 0)
            or [op for _, op, _ in path] != [OP_STOP_ACTOR, OP_PLAY_PT_ABILITY, OP_AUTO_MOVE, OP_MOVE_CORR]):
        return False
    (stop, _, anchor), (cast, _, play), (launch, _, slide), (end, _, fix) = path
    # Ability__Rona__A: 8 u, 0.5 s. Bind the landing to the cast,
    # 0403 destination and final correction before interpolating.
    if (None in (stop, cast, launch, end) or not stop < start < cast < launch < tick < end
            or end-launch != REPLAY_TICK_HZ//2 or not zero_padded(anchor, 17) or anchor[16]
            or not zero_padded(play, 17) or play[16] or not zero_padded(slide, 21) or slide[20]
            or not zero_padded(fix, 12) or play[4:8]+play[12:16] != fix[4:12]
            or slide[8:12]+slide[16:20] != fix[4:12]):
        return False
    origin = struct.unpack(">ff", anchor[4:8]+anchor[12:16])
    goal = struct.unpack_from(">ff", fix, 4)
    distance = math.dist(origin, goal)
    speed = struct.unpack_from(">f", slide, 4)[0]
    if not (0 < distance <= 8 and 0 < speed < math.inf and math.ceil(distance*REPLAY_TICK_HZ/speed) == end-launch):
        return False
    # Test each swept segment against the pre-step dash position.
    contacts = []
    for s in range(start+1, tick+1):
        fraction = max(0, s-1-launch)/(end-launch)
        point = tuple(x + (y-x)*fraction for x, y in zip(origin, goal))
        for ray in rays:
            delta = tuple(x-y for x, y in zip(point, ray.origin))
            along = sum(d*v for d, v in zip(delta, ray.direction))
            front = (s-start)*step
            nearest = min(front, max(front-step, along))
            if math.dist(delta, [nearest*d for d in ray.direction]) <= TENDRIL_REACH:
                contacts.append(s)
    return contacts == [tick]


def kraken_tendril(rows, i, actor, target, damage, followup, fan):
    """Recover the walking Kraken from its two public waypoints."""
    # Ability__Malene__A2 (0xCD6D28, 0xC8BBF0): three independent
    # projectiles, one damage action per victim per ray. HF_Kraken_Captured
    # has speed 2.5 and shield 100. Broken Myth +912 pierces 45%.
    ci, at, _, basic = rows[i]
    tick = simulation_tick(at)
    if (tick is None or fan.profiles.get(actor) != TENDRILS or not zero_padded(basic, 17)
            or not aral_actor(basic) or struct.unpack_from(">H", basic, 12)[0] != MALENE_LIGHT_BASIC):
        return False
    start = tick - 7
    rays = fan.flights.get((actor, start))
    end = start + math.ceil(TENDRILS.distance * REPLAY_TICK_HZ / TENDRILS.speed)
    if (not rays or not fan.complete(TENDRILS, rays, end)
            or [(s, v) for s, v, _ in fan.hits[actor, target] if start <= s <= end] != [(tick, damage)]
            or any(start <= t * REPLAY_TICK_HZ <= end for t in fan.off_tick_hits[actor, target])):
        return False
    moves, hits, builds = [], [], []
    left = i
    while left and rows[left-1][0] == ci and at - rows[left-1][1] < 1.:
        left -= 1
    for j in range(left, len(rows)):
        chunk, t, op, b = rows[j]
        if chunk > ci + 1 or t > (ci+1) * REPLAY_CHUNK_SECONDS:
            break
        if op == OP_HERO_SPAWN and chunk == ci+1 and aral_actor(b[8:]) == actor:
            builds.append(b)
        if op in (OP_ITEM_GRANT, OP_CONSUME_ITEM, OP_LEVEL_UP) and aral_actor(b) == actor:
            return False
        if t <= at and op == OP_MOVE_TO and b[:1] == basic[16:17]:
            if not zero_padded(b, 9):
                return False
            moves.append((simulation_tick(t), struct.unpack_from(">ff", b, 1)))
        if moves and t <= at and op in (OP_MOVE_CORR, OP_STOP_ACTOR, OP_TELEPORT_TO, OP_AUTO_MOVE,
                                        OP_ACTOR_DEATH) and aral_actor(b) == target:
            return False
        if op == OP_HEALTH_IMPACT and b[:8] == struct.pack(">II", target, actor) and t <= followup:
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            hits.append((t, j, *ARAL_IMPACT.unpack_from(b)[2:]))
    if (len(builds) != 1 or len(builds[0]) <= HERO_SLOT_OFFSET or len(hits) != 2
            or hits[0][1] <= i or hits[0][0] != at or hits[0][2:] != (damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or hits[1][0] != followup or hits[1][2] >= 0 or hits[1][3:] != (BASIC_ATTACK_IMPACT_WORD, 1, 0)
            or [s for s, _ in moves] != [start-3, start]):
        return False
    caster = builds[0]
    count, *items = HERO_ITEM_TABLE.unpack_from(caster, HERO_ITEM_COUNT_OFFSET)
    power, flat, pct = struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET)
    if (aral_actor(caster) != ARAL_MALENE or aral_actor(caster[HERO_RANKS_OFFSET:]) != 5
            or basic[14:16] != bytes([caster[HERO_SLOT_OFFSET]]) * 2
            or count > len(items) or BROKEN_MYTH not in items[:count] or not (power > 0 and flat == pct == 0)
            or not math.isclose(-damage, (150 + .65 * power) * .7 * .725, abs_tol=.001)):
        return False
    origin, goal = (p for _, p in moves)
    length = math.dist(origin, goal)
    travel = (tick - start) * 2.5 / REPLAY_TICK_HZ
    if not travel < length < math.inf:
        return False
    point = tuple(a + (b-a) * travel / length for a, b in zip(origin, goal))
    return fan.tendril_contacts(rays, start, [(tick, damage, point)])


def solar_lead(casts, launches, slot, death, contact, count):
    """ARAL 01 #17510..17523, #17623. Only the lead continues through victims."""
    if len(casts) != 1 or len(launches) != count:
        return None
    start, cast = casts[0]
    launch, lead = launches[0]
    if (None in (start, launch, contact) or not zero_padded(cast, 17)
            or launch != start + 4 * REPLAY_TICK_HZ // 5 or launch >= death * REPLAY_TICK_HZ
            or not 0 < contact - launch <= 150 * REPLAY_TICK_HZ // 20
            or not lead[0] or len({shot[0] for _, shot in launches}) != count):
        return None
    aim = struct.unpack_from(">f4xf", cast, 4)
    delta = (aim[0]-lead[2], aim[1]-lead[4])
    length = math.hypot(*delta)
    if not length or not math.dist(lead[5:7], [v/length for v in delta]) < 1e-5:
        return None
    for n, (step, shot) in enumerate(launches):
        definition = 18 if n == 0 else 19
        if (step != launch or not shot[0] or shot[2:7] != lead[2:7] or shot[5:7] != shot[7:9]
                or shot[9:] != (0., definition, slot, slot)):
            return None
    return lead


def solar_recall_hit(rows, i, actor, target, death):
    """A recalled hero steps into a piercing lead star already in flight."""
    ci, now, _, hit = rows[i]
    contact = simulation_tick(now)
    if (contact is None or not zero_padded(hit, ARAL_IMPACT.size)
            or hit[:8] != struct.pack(">II", target, actor) or hit[12:16] != bytes.fromhex("008a0100")
            or not -math.inf < struct.unpack_from(">f", hit, 8)[0] < 0):
        return False
    left = i
    while left and rows[left-1][0] == ci:
        left -= 1
    slot = victim = pad = origin = None
    casts, launches, deaths, upgrades, cooldowns = [], [], [], [], []
    for j in range(left, i):
        _, t, op, b = rows[j]
        who = aral_actor(b)
        if op == OP_HERO_SPAWN and len(b) > HERO_SLOT_OFFSET:
            if aral_actor(b[8:]) == actor:
                if slot is not None or who != CELESTE or aral_actor(b[HERO_RANKS_OFFSET+8:]) != 0:
                    return False
                slot = b[HERO_SLOT_OFFSET]
            elif aral_actor(b[8:]) == target:
                victim = b[HERO_SLOT_OFFSET]
        elif op == OP_GRANT_ABILITY and who == actor and aral_actor(b[4:]) == 2:
            if not zero_padded(b, 8):
                return False
            upgrades.append(t)
        elif op == OP_PLAY_PT_ABILITY and who == actor and b[16:17] == b"\x02":
            cost = struct.pack(">IfBBBB2x", actor, -150., 2, 0, 1, 0)
            if (j == left or rows[j-1] != (ci, t, OP_MOD_RES, cost)
                    or rows[j+1][:3] != (ci, t, OP_MOVE_CORR)
                    or not zero_padded(rows[j+1][3], 12) or aral_actor(rows[j+1][3]) != actor):
                return False
            origin = struct.unpack_from(">ff", rows[j+1][3], 4)
            casts.append((simulation_tick(t), b))
        elif op == OP_MOD_COOLDOWN and b == struct.pack(">IIfBB", actor, 0x5dfac1d5, 70., 1, 0):
            cooldowns.append(t)
        elif op == OP_FIRE_DIR_PROJ and slot is not None and b[42:43] == bytes([slot]):
            if not zero_padded(b, LAUNCH.size):
                return False
            launches.append((simulation_tick(t), LAUNCH.unpack_from(b)))
        elif op == OP_ACTOR_DEATH and who == actor:
            deaths.append(t)
        elif op == OP_ACTOR_RESPAWN and who == actor:
            return False
        elif op == OP_TELEPORT_TO and who == target:
            if (pad or victim is None or not death < t < now or simulation_tick(t) is None
                    or not zero_padded(b, 17) or b[16]):
                return False
            pad = struct.unpack_from(">f4xf", b, 4)
        elif pad and ((who == target and op in (OP_STOP_ACTOR, OP_MOVE_CORR, OP_MOVE_AND_FACE,
                                                OP_AUTO_MOVE, OP_ACTOR_DEATH, OP_ACTOR_RESPAWN))
                      or (op in (OP_SRV_MOVE, OP_MOVE_TO) and b[:1] == bytes([victim]))):
            return False
        elif op == OP_HEALTH_IMPACT and b[:8] == hit[:8] and t > death:
            return False
    # Ability__Celeste__C rank one has three stars and a 70 s cooldown.
    lead = solar_lead(casts, launches, slot, death, contact, 3)
    if (not lead or origin != (lead[2], lead[4]) or pad is None or deaths != [death]
            or len(upgrades) != 1 or upgrades != cooldowns or simulation_tick(upgrades[0]) != casts[0][0]):
        return False
    # ARAL 01 lead speed 20 units/s. Require first contact at this exact
    # tick, with the preceding step outside the 1.35-unit hit radius.
    def separation(tick):
        distance = (tick - launches[0][0]) * 20 / REPLAY_TICK_HZ
        return math.dist(pad, (lead[2] + lead[5]*distance, lead[4] + lead[6]*distance))

    return separation(contact) <= 1.35 < separation(contact-1)


def solar_spellfire(rows, i, actor, target, death):
    """Prove a complete Spellfire train from a pre-death Solar Storm."""
    # ARAL 01 #17510..17523, #17623: the lead pierces, trails terminate.
    # Celeste C's rank-two table has five stars. Spellfire (522) and the
    # six wound payments are independently observed in 07 #51114 and 04 #74576.
    ci, now, _, pulse = rows[i]
    tick = simulation_tick(now)
    if (tick is None or pulse[:8] != struct.pack(">II", target, actor) or not zero_padded(pulse, ARAL_IMPACT.size)
            or pulse[12:16] != bytes.fromhex("00050100")
            or not -math.inf < struct.unpack_from(">f", pulse, 8)[0] < 0):
        return False
    left = i
    while left and rows[left-1][0] == ci:
        left -= 1
    casts, launches, deaths, wounds, payments = [], [], [], [], []
    slot = None
    for j in range(left, len(rows)):
        chunk, t, op, b = rows[j]
        if chunk != ci:
            break
        if op == OP_HERO_SPAWN and aral_actor(b[8:]) == actor:
            if (slot is not None or len(b) <= HERO_SLOT_OFFSET or aral_actor(b) != CELESTE
                    or aral_actor(b[HERO_RANKS_OFFSET+8:]) != 2):
                return False
            count, *items = HERO_ITEM_TABLE.unpack_from(b, HERO_ITEM_COUNT_OFFSET)
            if not 0 < count <= len(items) or SkyeVolleys.SPELLFIRE not in items[:count]:
                return False
            slot = b[HERO_SLOT_OFFSET]
        elif op in (OP_CONSUME_ITEM, OP_ITEM_GRANT, OP_ACTOR_RESPAWN) and aral_actor(b) == actor:
            return False
        elif op == OP_ACTOR_DEATH and aral_actor(b) == actor:
            deaths.append(t)
        elif op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor and b[16:17] == b"\x02":
            casts.append((simulation_tick(t), b))
        elif op == OP_FIRE_DIR_PROJ and slot is not None and b[42:43] == bytes([slot]):
            if not zero_padded(b, LAUNCH.size):
                return False
            launches.append((simulation_tick(t), LAUNCH.unpack_from(b)))
        elif t > death and b[:8] == pulse[:8]:
            if op == OP_APPLY_BUFF_COMPACT and (grant := aral_grant(b)) and grant[4] == SkyeVolleys.MORTAL_WOUND:
                if not grant[3] or grant[2] != 0x4200:
                    return False
                wounds.append((simulation_tick(t), j))
            elif op == OP_HEALTH_IMPACT:
                payments.append((simulation_tick(t), j, b))
    if (deaths != [death] or len(casts) != 1 or len(launches) != 5 or len(wounds) != 1
            or len(payments) != 1 + SkyeVolleys.BURN_PULSES):
        return False
    contact, index = wounds[0]
    if solar_lead(casts, launches, slot, death, contact, 5) is None:
        return False
    step, j, hit = payments[0]
    return (step == contact and index < j < i and zero_padded(hit, ARAL_IMPACT.size)
            and hit[12:16] == bytes.fromhex("008a0100") and struct.unpack_from(">f", hit, 8)[0] < 0
            and all(s == contact + n * SkyeVolleys.BURN_STEP and b == pulse
                    for n, (s, _, b) in enumerate(payments[1:], 1)))


def fold_miho_volley(rows, i, actor, target, damage, followup):
    """A rank-four second wand reaching Miho during Shingetsu."""
    # Ability__Samuel__A +2072/+2424/+2720/+2800 and Miho B +2712/+2848.
    # The first wand may have gone to full range while Miho was dashing.
    ci, at, _, basic = rows[i]
    tick = simulation_tick(at)
    caster = recent_declaration(rows, i, actor)
    left = i
    while left and rows[left-1][0] == ci:
        left -= 1
    victim = next((b for _, _, op, b in rows[left:i]
                   if op == OP_HERO_SPAWN and aral_actor(b[8:]) == target), None)
    if (tick is None or not caster or aral_actor(caster) != SAMUEL
            or aral_actor(caster[HERO_RANKS_OFFSET:]) != 4
            or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET-4))
            or not victim or len(victim) <= HERO_SLOT_OFFSET or aral_actor(victim) != MIHO_TEMPLATE
            or not zero_padded(basic, 17) or not aral_actor(basic)):
        return False
    slot = caster[HERO_SLOT_OFFSET]
    if basic[12:17] != struct.pack(">HBBB", SAMUEL_BASIC, slot, slot, victim[HERO_SLOT_OFFSET]):
        return False
    base, bonus, pct = struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET)
    if not (base > 0 and bonus >= 0 and pct == 0):
        return False
    shield = base + bonus
    # A masked declaration carries level but only level-one stats. In
    # that case require a full next checkpoint at the same level.
    masked = base == 20. and not bonus
    casts, debits, bolts, guards, fixes, hits, basics = [], [], [], [], [], [], []
    stances = []
    ends = defaultdict(list)
    pulse = REPLAY_TICK_HZ // 10
    first = tick - REPLAY_TICK_HZ - pulse
    for j in range(left, len(rows)):
        chunk, t, op, b = rows[j]
        if chunk != ci:
            if masked and chunk == ci+1 and op == OP_HERO_SPAWN and aral_actor(b[8:]) == target:
                if (len(b) <= HERO_SLOT_OFFSET or b[:16] != victim[:16]
                        or b[HERO_LEVEL_OFFSET:HERO_LEVEL_OFFSET+4] != victim[HERO_LEVEL_OFFSET:HERO_LEVEL_OFFSET+4]):
                    return False
                base, bonus, pct = struct.unpack_from(">3f", b, HERO_SHIELD_OFFSET)
                if not (base > 20 and bonus >= 0 and pct == 0):
                    return False
                shield = base + bonus
                masked = False
            if not masked or chunk > ci+1:
                break
            continue
        if t > followup and not masked:
            break
        who = aral_actor(b)
        if who == target:
            if op == OP_LEVEL_UP:
                if masked or not zero_padded(b, 8) or aral_actor(b[4:]) != 1 or t > at:
                    return False
                shield += MIHO_SHIELD_GROWTH
            elif op == OP_MOD_ATTR and b[12:13] == b"\x08":
                if masked or b[13:14] != b"\x01" or t > at:
                    return False
                shield += struct.unpack_from(">f", b, 8)[0]
            elif op in (OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_ITEM_GRANT, OP_CONSUME_ITEM):
                return False
        if t < at - 1.2 or t > followup:
            continue
        step = simulation_tick(t)
        if step is None:
            return False
        if op == OP_PLAY_PT_ABILITY and who == actor:
            casts.append((step, b))
        elif op == OP_PLAY_PT_ABILITY and who == target and zero_padded(b, 17) and b[16] == 1:
            stances.append(step)
        elif op == OP_MOD_COOLDOWN and who == actor:
            debits.append((step, b))
        elif op == OP_FIRE_DIR_PROJ and b[42:43] == bytes([slot]):
            bolts.append((step, j, b))
        elif op == OP_DETONATE_PROJ:
            ends[who].append((step, j, b))
        elif op == OP_APPLY_BUFF_COMPACT and (g := aral_grant(b)) and g[0] == target and g[4] == BONUS_DEFENSE:
            guards.append((step, g))
        elif (guards and op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION)
              and b[:8] == struct.pack(">II", target, guards[0][1][3])):
            return False
        elif op == OP_MOVE_CORR and who == target and t <= at:
            fixes.append((step, b))
        elif fixes and t <= at and ((op in (OP_AUTO_MOVE, OP_TELEPORT_TO, OP_STOP_ACTOR) and who == target)
                                   or (op in (OP_MOVE_TO, OP_SRV_MOVE) and b[:1] == basic[16:17])):
            fixes.clear()
        elif op == OP_HEALTH_IMPACT and aral_actor(b[4:]) == actor and t in (at, followup):
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            impact = ARAL_IMPACT.unpack_from(b)
            if t == followup and who == actor and impact[2] > 0 and impact[3:] == (BASIC_ATTACK_IMPACT_WORD, 0, 0):
                continue
            (hits if t == at else basics).append((j, impact))
    if (masked or len(bolts) != 2 or not fixes
            or any(len(group) != 1 for group in (casts, debits, guards, hits, basics))):
        return False
    cast, play = casts[0]
    debit, cooldown = debits[0]
    start, guard = guards[0]
    stamp, fix = fixes[-1]
    hit, impact = hits[0]
    paid, weapon = basics[0]
    if (cast != first - 1 or not zero_padded(play, 17) or play[16] != 1
            or debit != first or not zero_padded(cooldown, 13)
            or struct.unpack_from(">IIfB", cooldown) != (actor, SAMUEL_A_COOLDOWN, 4., 1)
            or stances != [start-pulse] or not first < start < tick < start + 3 * REPLAY_TICK_HZ // 2
            or guard[1:3] != (target, 0x3e00) or not guard[3]
            or stamp != tick - pulse or not zero_padded(fix, 12)
            or [s for s, _, _ in bolts] != [first, tick-pulse]
            or not bolts[1][1] < i < hit < paid or not shield > 0
            or not math.isclose(-damage, 150. * (1 - MIHO_B_DAMAGE_REDUCTION) * 100 / (100 + shield), abs_tol=.001)
            or impact != (target, actor, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or weapon != (target, actor, weapon[2], BASIC_ATTACK_IMPACT_WORD, 0, 0) or not weapon[2] < 0):
        return False
    terminals = []
    for step, index, bolt in bolts:
        matches = ends[aral_actor(bolt)]
        if len(matches) != 1 or bolt[:4] == basic[:4]:
            return False
        end, j, body = matches[0]
        if not index < j or (index == bolts[1][1] and not (end == tick and j > hit)):
            return False
        terminals.append((end-step, body))
    return second_wand_contact(bolts[0][2], bolts[1][2], terminals, struct.unpack_from(">f4xf", play, 4),
                               struct.unpack_from(">ff", fix, 4), slot, REPLAY_TICK_HZ)


def fold_second_bolt(rows, i, actor, target, damage, followup):
    """Samuel A +2072/+2424/+2720/+2800: 120 at rank three, 4 s cooldown,
    100 ms contact, 1 s between wands. Miho enters Shingetsu (+2712)
    between contacts. Require both payments, both ends and the live defense.
    """
    ci, at, opcode, basic = rows[i]
    tick = simulation_tick(at)
    caster = recent_declaration(rows, i, actor)
    if (tick is None or opcode != OP_FIRE_PROJ or not caster or aral_actor(caster) != SAMUEL
            or aral_actor(caster[HERO_RANKS_OFFSET:]) != 3
            or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET))
            or not zero_padded(basic, 17) or not aral_actor(basic)):
        return False
    slot = caster[HERO_SLOT_OFFSET]
    # Hidden opponents can be absent from a Fold checkpoint. Replay the
    # flat shield and level changes since the last public declaration.
    shield = 0.
    for j in range(i-1, -1, -1):
        _, _, op, b = rows[j]
        if op == OP_HERO_SPAWN and aral_actor(b[8:]) == target:
            if len(b) <= HERO_SLOT_OFFSET or aral_actor(b) != MIHO_TEMPLATE:
                return False
            base, flat, pct = struct.unpack_from(">3f", b, HERO_SHIELD_OFFSET)
            if not (base > 0 and flat >= 0 and pct == 0):
                return False
            shield += base + flat
            victim_slot = b[HERO_SLOT_OFFSET]
            break
        if aral_actor(b) == target:
            if op == OP_LEVEL_UP and zero_padded(b, 8):
                shield += MIHO_SHIELD_GROWTH * aral_actor(b[4:])
            elif op == OP_MOD_ATTR and len(b) >= 14 and b[12] == 8:
                if b[13] != 1:
                    return False
                shield += struct.unpack_from(">f", b, 8)[0]
            elif op == OP_ACTOR_DEATH:
                return False
    else:
        return False
    if not (math.isfinite(shield) and shield > 0 and basic[14:17] == bytes([slot, slot, victim_slot])
            and struct.unpack_from(">H", basic, 12)[0] == SAMUEL_BASIC):
        return False
    full = SAMUEL_A_RANK_THREE_DAMAGE * 100 / (100 + shield)
    if not math.isclose(-damage, full * (1 - MIHO_B_DAMAGE_REDUCTION), abs_tol=.001):
        return False
    pulse = REPLAY_TICK_HZ // 10
    previous = tick - REPLAY_TICK_HZ
    casts, bolts, ends, hits, slides, guards, basics = [], [], defaultdict(list), [], [], [], []
    victim_casts = []
    left = i
    while left and rows[left-1][0] == ci and at - rows[left-1][1] < 1.2:
        left -= 1
    for j in range(left, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk != ci or when > followup:
            break
        step = simulation_tick(when)
        if step is None:
            return False
        if op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor:
            casts.append((step, b))
        elif op == OP_PLAY_PT_ABILITY and aral_actor(b) == target:
            victim_casts.append((step, b))
        elif op == OP_FIRE_DIR_PROJ and b[42:43] == bytes([slot]):
            bolts.append((step, j, b))
        elif op == OP_DETONATE_PROJ:
            ends[b[:4]].append((step, j, b))
        elif op == OP_AUTO_MOVE and aral_actor(b) == target:
            slides.append((step, b))
        elif slides and ((op in (OP_MOVE_TO, OP_SRV_MOVE) and b[:1] == bytes([victim_slot]))
                         or (op in (OP_MOVE_CORR, OP_TELEPORT_TO, OP_STOP_ACTOR, OP_MOVE_AND_FACE)
                             and aral_actor(b) == target)):
            return False
        elif op == OP_APPLY_BUFF_COMPACT and (g := aral_grant(b)) and g[0] == target and g[4] == BONUS_DEFENSE:
            guards.append((step, g))
        elif (guards and op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF, OP_MOD_BUFF_DURATION)
              and b[:8] == struct.pack(">II", target, guards[0][1][3])):
            return False
        elif op in (OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_ACTOR_RESPAWN) and aral_actor(b) in (actor, target):
            return False
        elif op == OP_HEALTH_IMPACT and aral_actor(b[4:]) == actor:
            if step in (previous, tick):
                hits.append((step, j, b))
            elif when == followup and aral_actor(b) == target:
                basics.append(b)
    if not all(len(group) == 1 for group in (casts, slides, guards, basics)):
        return False
    cast, play = casts[0]
    dash, move = slides[0]
    start, guard = guards[0]
    if (cast != previous - pulse - 1 or not zero_padded(play, 17) or play[16] != 1
            or dash != previous - 1 or not zero_padded(move, 20) or struct.unpack_from(">f", move, 4)[0] != 16.
            or len(victim_casts) != 3
            or any(s != expected or not zero_padded(b, 17) or b[4:16] != move[8:20] or b[16] != selector
                   for (s, b), (expected, selector) in zip(victim_casts, ((dash-1, 0), (start-pulse, 1), (tick-pulse, 3))))
            or not previous < start < tick < start + 3 * REPLAY_TICK_HZ // 2
            or guard[1:3] != (target, 0x3e00) or not guard[3]
            or not zero_padded(basics[0], ARAL_IMPACT.size) or basics[0][12:16] != bytes.fromhex("00050000")
            or not struct.unpack_from(">f", basics[0], 8)[0] < 0
            or [s for s, _, _ in bolts] != [previous-pulse, tick-pulse]
            or [s for s, _, _ in hits] != [previous, tick] or hits[1][1] <= i):
        return False
    debit = [b for _, t, op, b in rows[left:bolts[0][1]]
             if op == OP_MOD_COOLDOWN and aral_actor(b) == actor and simulation_tick(t) == previous-pulse]
    if (len(debit) != 1 or not zero_padded(debit[0], 13)
            or struct.unpack_from(">IIfB", debit[0]) != (actor, SAMUEL_A_COOLDOWN, 4., 1)):
        return False
    terminals = []
    for (_, _, bolt), (step, index, hit), expected in zip(bolts, hits, (-full, damage)):
        finish = ends[bolt[:4]]
        if (bolt[:4] == basic[:4] or len(finish) != 1 or finish[0][0] != step or finish[0][1] <= index
                or not zero_padded(hit, ARAL_IMPACT.size) or aral_actor(hit) != target
                or hit[12:16] != struct.pack(">HBB", CRYSTAL_IMPACT_WORD, 1, 0)
                or not math.isclose(struct.unpack_from(">f", hit, 8)[0], expected, abs_tol=.001)):
            return False
        terminals.append(finish[0][2])
    return twin_bolt_contacts(bolts[0][2], bolts[1][2], terminals, struct.unpack_from(">f4xf", play, 4),
                              struct.unpack_from(">f4xf", move, 8), slot, REPLAY_TICK_HZ)


KARAS_BLADE_SHOT = 0xEC4DE3F1
KARAS_ALT_SHOT = 0x33A4CE95
KARAS_FAN_SHOT = 0x34F984C2
KARAS_DUST_COOLDOWN = 0x6EAED3AE
KARAS_DUST_BLADE, KARAS_DUST_BURST = 227, 228
KARAS_DUST_FOURTH_CONTACT = 13  # Three four-tick intervals plus one flight tick.


def blitz_dust_burst(rows, i, actor, target, followup):
    """Blitz fb7a7ff4, chunk 22. Devil's Dust +3728/+3840 shares the
    0.5 CP ratio, not the fourth blade's base. Require the first five
    FanShot contacts and the separate tracked basic between hits 4 and 5.
    """
    ci, at, _, basic = rows[i]
    tick = simulation_tick(at)
    caster = recent_declaration(rows, i, actor)
    victim = recent_declaration(rows, i, target)
    if (tick is None or simulation_tick(followup) != tick + 4 or not caster or not victim
            or aral_actor(caster) != KARAS or caster[12:16] == victim[12:16]
            or aral_actor(caster[HERO_RANKS_OFFSET+8:]) != 3
            or not zero_padded(basic, 17) or not aral_actor(basic)):
        return False
    slot = caster[HERO_SLOT_OFFSET]
    if struct.unpack_from(">IfHBBB", basic, 4) != (
            KARAS_ALT_SHOT, 0., KARAS_BASICS[0], slot, slot, victim[HERO_SLOT_OFFSET]):
        return False
    count, *items = HERO_ITEM_TABLE.unpack_from(caster, HERO_ITEM_COUNT_OFFSET)
    power, flat, pct = struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET)
    base, bonus, amp = struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET)
    if (count > len(items) or BROKEN_MYTH not in items[:count] or flat or pct or amp
            or not (0 < power < math.inf and base > 0 and bonus >= 0 and math.isfinite(base+bonus))):
        return False
    # Item_BrokenMyth +912. Rank three deals 225 or 325 before scaling.
    shield = base + bonus
    scale = (100 + .45 * shield) / (100 + shield)
    start = tick - KARAS_DUST_FOURTH_CONTACT
    left = i
    while left and rows[left-1][0] == ci and rows[left-1][1] >= binary32(start / REPLAY_TICK_HZ):
        left -= 1
    casts, debits, attacks, shots, hits = [], [], [], [], []
    ends = defaultdict(list)
    for j in range(left, len(rows)):
        chunk, t, op, b = rows[j]
        if chunk != ci or t > binary32((tick + 5) / REPLAY_TICK_HZ):
            break
        step = simulation_tick(t)
        if step is None:
            return False
        step -= start
        if op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor:
            casts.append((step, j, b))
        elif op == OP_MOD_COOLDOWN and aral_actor(b) == actor:
            debits.append((step, j, b))
        elif op == OP_PLAY_TGT_ABILITY and aral_actor(b) == actor:
            attacks.append((step, j, b))
        elif op == OP_FIRE_DIR_PROJ and b[42:43] == bytes([slot]):
            shots.append((step, j, b))
        elif op == OP_DETONATE_PROJ:
            ends[aral_actor(b)].append((step, j, b))
        elif op == OP_HEALTH_IMPACT and aral_actor(b[4:]) == actor and aral_actor(b) == target:
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            hits.append((step, j, ARAL_IMPACT.unpack_from(b)[2:]))
    if (len(casts) != 1 or casts[0][0] or not zero_padded(casts[0][2], 17) or casts[0][2][16] != 2
            or len(debits) != 1 or debits[0][:2] != (0, casts[0][1]+1) or not zero_padded(debits[0][2], 13)
            or struct.unpack_from(">IIfB", debits[0][2]) != (actor, KARAS_DUST_COOLDOWN, 45., 1)
            or len(attacks) != 1 or attacks[0][0] != KARAS_DUST_FOURTH_CONTACT or attacks[0][1] >= i
            or not zero_padded(attacks[0][2], 9) or struct.unpack_from(">IIB", attacks[0][2]) != (actor, target, 9)
            or [s for s, _, _ in shots] != [1, 4, 8, 12, 16]
            or [s for s, _, _ in hits] != [2, 5, 9, 13, 17, 18] or hits[3][1] <= i):
        return False
    _, _, (amount, word, school, flags) = hits.pop(4)
    if not (-math.inf < amount < 0 and (word, school, flags) == (BASIC_ATTACK_IMPACT_WORD, 1, 0)):
        return False
    aim_x, aim_z = struct.unpack_from(">f4xf", casts[0][2], 4)
    ids = {0, aral_actor(basic)}
    for n, ((release, _, shot), (contact, hit_index, hit)) in enumerate(zip(shots, hits)):
        if len(shot) != LAUNCH.size or shot[4:40] != shots[0][2][4:40]:
            return False
        pid, muzzle, x, y, z, dx, dz, ax, az, speed, definition, owner, source = LAUNCH.unpack(shot)
        expected = KARAS_DUST_BURST if n == 3 else KARAS_DUST_BLADE
        distance = math.hypot(aim_x-x, aim_z-z)
        if (pid in ids or len(ends[pid]) != 1 or not 0 < distance < math.inf
                or (muzzle, y, ax, az, speed, definition, owner, source)
                != (KARAS_FAN_SHOT, 0., dx, dz, 32., expected, slot, slot)
                or not math.dist((dx, dz), ((aim_x-x)/distance, (aim_z-z)/distance)) < 1e-5):
            return False
        ids.add(pid)
        end_step, end_index, end = ends[pid][0]
        if end_step != contact or end_index <= hit_index or not zero_padded(end, END.size):
            return False
        _, ex, ey, ez, flag = END.unpack_from(end)
        travel = (contact-release) * speed / REPLAY_TICK_HZ
        raw = (325 if n == 3 else 225) + .5 * power
        if ((ey, flag) != (.5, 1) or not math.dist((ex, ez), (x+travel*dx, z+travel*dz)) < 1e-5
                or hit[1:] != (CRYSTAL_IMPACT_WORD, 1, 0)
                or not math.isclose(-hit[0], raw * scale, abs_tol=.001)):
            return False
    return True


def blitz_gust_crossing(rows, i, actor, target, damage, followup, templates):
    """Karas A +1504/+1808 and Broken Myth +912. A dash crosses Gust
    between two lane contacts. Blitz publishes speed 22 and a terminal
    at range 10. Require both minion payments and the separate basic.
    """
    ci, at, _, basic = rows[i]
    tick = simulation_tick(at)
    caster = recent_declaration(rows, i, actor)
    if (tick is None or not caster or aral_actor(caster) != KARAS
            or aral_actor(caster[HERO_RANKS_OFFSET:]) != 5
            or not zero_padded(basic, 17) or not aral_actor(basic)
            or aral_actor(basic[4:]) != KARAS_BLADE_SHOT
            or struct.unpack_from(">H", basic, 12)[0] != KARAS_BASICS[0]):
        return False
    slot = caster[HERO_SLOT_OFFSET]
    count, *items = HERO_ITEM_TABLE.unpack_from(caster, HERO_ITEM_COUNT_OFFSET)
    power, flat, pct = struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET)
    if (count > len(items) or BROKEN_MYTH not in items[:count] or not power > 0
            or flat or pct or basic[14:16] != bytes([slot, slot])):
        return False
    # A hidden opponent's earlier declaration can predate its level
    # and infusion. Use the first subsequent visible shield layers only
    # across uninterrupted life, equipment and shield state.
    victim = None
    for j in range(i+1, len(rows)):
        chunk, t, op, b = rows[j]
        if chunk > ci+1:
            break
        if op == OP_HERO_SPAWN and aral_actor(b[8:]) == target:
            if chunk == ci+1 and t == (ci+1)*REPLAY_CHUNK_SECONDS and len(b) > HERO_SLOT_OFFSET:
                victim = b
            break
        if aral_actor(b) == target and (op in (OP_LEVEL_UP, OP_ITEM_GRANT, OP_CONSUME_ITEM, OP_ACTOR_DEATH)
                                      or op == OP_MOD_ATTR and b[12:13] == b"\x08"):
            return False
    if (not victim or aral_actor(victim) != templates.get(target)
            or basic[16] != victim[HERO_SLOT_OFFSET] or caster[12:16] == victim[12:16]):
        return False
    base, bonus, amp = struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET)
    shield = base + bonus
    raw = 290 + 1.2 * power
    if (not (base > 0 and bonus >= 0 and amp == 0)
            or not math.isclose(-damage, raw * (100 + .45*shield) / (100+shield), abs_tol=.001)):
        return False
    casts, launches, debits, dashes, hits, slows = [], [], [], [], [], []
    ends, origins, landings = defaultdict(list), {}, []
    left = i
    while left and rows[left-1][0] == ci and at - rows[left-1][1] < .4:
        left -= 1
    for j in range(left, len(rows)):
        chunk, t, op, b = rows[j]
        if chunk != ci or t > followup:
            break
        step = simulation_tick(t)
        if step is None:
            return False
        if op == OP_MOVE_CORR and aral_actor(b) in (actor, target) and step == tick-6 and zero_padded(b, 12):
            origins[aral_actor(b)] = struct.unpack_from(">ff", b, 4)
        elif op == OP_MOVE_CORR and aral_actor(b) == target and dashes:
            if not zero_padded(b, 12):
                return False
            landings.append((step, struct.unpack_from(">ff", b, 4)))
        elif op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor and t <= at:
            casts.append((step, b))
        elif op == OP_MOD_COOLDOWN and aral_actor(b) == actor and t <= at:
            debits.append((step, b))
        elif op == OP_FIRE_DIR_PROJ and b[42:43] == bytes([slot]):
            launches.append((step, b))
        elif op == OP_DETONATE_PROJ:
            ends[b[:4]].append((step, b))
        elif op == OP_AUTO_MOVE and aral_actor(b) == target:
            dashes.append((step, b))
        elif op == OP_APPLY_BUFF_COMPACT and aral_actor(b[4:]) == actor and t <= at:
            grant = aral_grant(b)
            if grant and grant[4] == GENERIC_SLOW:
                slows.append((step, grant))
        elif op == OP_HEALTH_IMPACT and aral_actor(b[4:]) == actor:
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            hits.append((step, j, ARAL_IMPACT.unpack_from(b)))
    if (origins.keys() != {actor, target} or len(casts) != 1 or casts[0][0] != tick-6
            or not zero_padded(casts[0][1], 17) or casts[0][1][16] != 0
            or struct.unpack_from(">f4xf", casts[0][1], 4) != origins[target]
            or len(debits) != 1 or debits[0][0] != tick-6 or not zero_padded(debits[0][1], 13)
            or struct.unpack_from(">IIfB", debits[0][1]) != (actor, GUST_COOLDOWN_KEY, 6., 1)
            or len(launches) != 1 or launches[0][0] != tick-6 or len(launches[0][1]) != LAUNCH.size
            or len(dashes) != 1 or dashes[0][0] != tick-4 or not zero_padded(dashes[0][1], 20)
            or [s for s, _, _ in hits] != [tick-3, tick, tick, simulation_tick(followup)]
            or hits[1][1] <= i or hits[1][2] != (target, actor, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or hits[3][2][0] != target or not -math.inf < hits[3][2][2] < 0
            or hits[3][2][3:] != (BASIC_ATTACK_IMPACT_WORD, 1, 0)
            or len(slows) != 3 or len({g[3] for _, g in slows} - {0}) != 3):
        return False
    for (s, grant), (when, _, hit) in zip(slows, hits):
        if s != when or grant[:3] != (hit[0], actor, 0x4100):
            return False
        if hit[0] != target and (templates.get(hit[0]) not in BLITZ_LANE_TEMPLATES
                                 or hit[3:] != (CRYSTAL_IMPACT_WORD, 1, 0)
                                 or not math.isclose(-hit[2], .7 * raw, abs_tol=.001)):
            return False
    shot = launches[0][1]
    pid, muzzle, x, _, z, dx, dz, ax, az, speed, definition, owner, source = LAUNCH.unpack(shot)
    distance = math.dist(origins[actor], origins[target])
    if (len({hit[0] for _, _, hit in hits[:3]}) != 3 or not pid or pid == aral_actor(basic)
            or (muzzle, speed, definition, owner, source) != (GUST_MUZZLE, GUST_SPEED, GUST, slot, slot)
            or (x, z) != origins[actor] or (dx, dz) != (ax, az) or not 0 < distance <= 10.
            or not math.dist((dx, dz), [(p-o)/distance for p, o in zip(origins[target], (x, z))]) < 1e-5
            or len(ends[shot[:4]]) != 1):
        return False
    end_tick, end = ends[shot[:4]][0]
    if end_tick != tick+4 or len(end) != END.size:
        return False
    _, ex, ey, ez, flag = END.unpack(end)
    rate, tx, _, tz = struct.unpack_from(">4f", dashes[0][1], 4)
    length = math.dist(origins[target], (tx, tz))
    if not (landings == [(tick+6, (tx, tz))] and 0 < length < math.inf
            and math.isclose(rate * .5, length, abs_tol=1e-5) and ey == .5 and flag == 1
            and math.dist((ex, ez), (x + 10*dx, z + 10*dz)) < 1e-5):
        return False
    # The target was outside the previous three-tick sweep.
    for elapsed in (1, 4):
        travel = elapsed * rate / REPLAY_TICK_HZ
        point = [p + (q-p)*travel/length for p, q in zip(origins[target], (tx, tz))]
        front = (elapsed+2)*speed/REPLAY_TICK_HZ
        if (math.dist(point, (x+dx*front, z+dz*front)) <= GUST_REACH) != (elapsed == 4):
            return False
    return True


def kraken_gust_hit(rows, i, actor, target, damage, templates, landings, followup):
    # 8454884c #5468..5660: Gust pierces on 100 ms pulses. The retail
    # Ability__Karas__A table (+1504/+1808) gives 290 + 1.2 CP at 22 u/s.
    # Only heroes receive the slow. Check a full tank-minion payment two
    # pulses earlier, then Broken Myth (+912) against HF Kraken's 100 shield.
    ci, t, _, basic = rows[i]
    tick = simulation_tick(t)
    caster = recent_declaration(rows, i, actor)
    if (tick is None or not caster or not zero_padded(basic, 17)
            or basic[14:16] != bytes([caster[745]]) * 2):
        return False
    count, *items = HERO_ITEM_TABLE.unpack_from(caster, HERO_ITEM_COUNT_OFFSET)
    power, flat, pct = struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET)
    if not (count <= len(items) and BROKEN_MYTH in items[:count] and power > 0 and flat == pct == 0):
        return False
    full = (290 + 1.2 * power) * .7
    if not math.isclose(-damage, full * (100 + .45 * 100) / 200, abs_tol=.001):
        return False
    payments = []
    for j in range(i-1, -1, -1):
        chunk, when, op, b = rows[j]
        if chunk != ci or t - when > .4:
            break
        if (op == OP_HEALTH_IMPACT and aral_actor(b[4:]) == actor and zero_padded(b, ARAL_IMPACT.size)
                and ARAL_IMPACT.unpack_from(b)[2] < 0):
            victim, _, value, word, school, flags = ARAL_IMPACT.unpack_from(b)
            if victim == target:
                return False
            if (templates.get(victim) == TANK_MINION and simulation_tick(when) == tick-4
                    and (word, school, flags) == (CRYSTAL_IMPACT_WORD, 1, 0)
                    and math.isclose(-value, full, abs_tol=.001)):
                payments.append(victim)
    if len(payments) != 1:
        return False
    hits, fixes = [], []
    for j in range(i+1, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk != ci or when > followup:
            break
        if aral_actor(b) != target:
            continue
        if op == OP_MOVE_CORR and zero_padded(b, 12) and t < when < followup:
            if simulation_tick(when) is None or simulation_tick(followup) != simulation_tick(when) + 1:
                return False
            fixes.append(struct.unpack_from(">ff", b, 4))
        elif op == OP_HEALTH_IMPACT and aral_actor(b[4:]) == actor and zero_padded(b, ARAL_IMPACT.size):
            hits.append((when, *ARAL_IMPACT.unpack_from(b)[2:]))
    return (len(hits) == 2 and hits[0] == (t, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            and hits[1][0] == followup and hits[1][2:] == (BASIC_ATTACK_IMPACT_WORD, 1, 0)
            and len(fixes) == 1 and landings.kraken_gust(actor, tick, fixes[0]))


def kensei_dash_endpoint(rows, i, actor, target, followup):
    """Require Kensei's rank-two C debit and displacement one step before
    contact, then a single Twister aimed at the same endpoint.
    """
    ci, t = rows[i][:2]
    tick = simulation_tick(t)
    dash = debit = None
    for j in range(i - 1, -1, -1):
        chunk, when, op, b = rows[j]
        if chunk != ci or (when != t and simulation_tick(when) != tick - 1):
            break
        if aral_actor(b) != target:
            continue
        if op in (OP_STOP_ACTOR, OP_MOVE_CORR, OP_MOVE_AND_FACE, OP_TELEPORT_TO, OP_ACTOR_DEATH):
            return None
        if op == OP_AUTO_MOVE:
            if (when == t or dash or not debit or not zero_padded(b, 21) or b[20]
                    or struct.unpack_from(">f", b, 4)[0] != 16.):
                return None
            dash = b[8:20]
        if op == OP_MOD_COOLDOWN:
            # Ability__Kensei__C, rank two, COOLDOWN = 70 - 15.
            if (when == t or debit or not zero_padded(b, 13)
                    or b[:13] != struct.pack(">IIfB", target, KENSEI_C_KEY, 55., 1)):
                return None
            debit = j
    if not dash:
        return None
    aim = False
    for j in range(i + 1, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk != ci or when > followup:
            break
        if op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor:
            if aim or not zero_padded(b, 17) or b[16] != 1 or b[4:16] != dash:
                return None
            aim = True
    return struct.unpack(">f4xf", dash) if aim else None


def fold_gust_dash_contact(rows, i, actor, target, followup):
    """Kensei crosses the blade on its first pulse. Require the same
    endpoint targeted by Twister and both next checkpoint builds.
    The caster can be absent from the previous checkpoint while in fog.
    """
    ci, t = rows[i][:2]
    dash = kensei_dash_endpoint(rows, i, actor, target, followup)
    if not dash:
        return None
    builds = {}
    for j in range(i + 1, len(rows)):
        chunk, when, op, b = rows[j]
        if when - t > REPLAY_CHUNK_SECONDS:
            break
        if chunk == ci:
            if op in (OP_ITEM_GRANT, OP_CONSUME_ITEM, OP_LEVEL_UP, OP_ACTOR_DEATH) and aral_actor(b) in (actor, target):
                return None
        elif (chunk != ci + 1 or op == OP_SCENE_LOADED_DISMISS
              or when != (int(t // REPLAY_CHUNK_SECONDS) + 1) * REPLAY_CHUNK_SECONDS):
            break
        elif op == OP_HERO_SPAWN and len(b) > HERO_SLOT_OFFSET:
            builds[aral_actor(b[HERO_ACTOR_OFFSET:])] = b
    caster, victim = builds.get(actor), builds.get(target)
    if (not caster or not victim or aral_actor(caster) != KARAS
            or aral_actor(victim) != KENSEI_TEMPLATE
            or aral_actor(victim[HERO_RANKS_OFFSET + 8:]) != 2):
        return None
    return caster, victim, dash


def levelled_kensei_contact(rows, i, actor, target, followup):
    """A level-up invalidates the previous shield value, but the victim
    can die before the next declaration. Replay the single level delta.
    """
    ci, t = rows[i][:2]
    dash = kensei_dash_endpoint(rows, i, actor, target, followup)
    if not dash or i + 4 >= len(rows):
        return None
    # Another actor's targeted cast and debit intervene between the
    # basic launch and Gust's slow. Bind both to the same victim.
    play, debit, slow, hit = rows[i+1:i+5]
    if (play[:3] != (ci, t, OP_PLAY_TGT_ABILITY) or not zero_padded(play[3], 9)
            or aral_actor(play[3]) in (0, actor, target) or aral_actor(play[3][4:]) != target
            or debit[:3] != (ci, t, OP_MOD_COOLDOWN) or not zero_padded(debit[3], 13)
            or debit[3][:4] != play[3][:4] or debit[3][12] != 1
            or slow[:3] != (ci, t, OP_APPLY_BUFF_COMPACT)
            or hit[:3] != (ci, t, OP_HEALTH_IMPACT) or hit[3][:8] != struct.pack(">II", target, actor)):
        return None
    levelled = False
    for j in range(i-1, -1, -1):
        chunk, _, op, b = rows[j]
        if chunk != ci:
            break
        if op == OP_HERO_SPAWN and aral_actor(b[8:]) == target:
            if (levelled and len(b) > HERO_SLOT_OFFSET and aral_actor(b) == KENSEI_TEMPLATE
                    and aral_actor(b[HERO_RANKS_OFFSET + 8:]) == 2
                    and struct.unpack_from(">f", b, HERO_LEVEL_OFFSET)[0] == 9.):
                return b, dash
            break
        if aral_actor(b) != target:
            continue
        if op == OP_LEVEL_UP:
            if levelled or not zero_padded(b, 8) or aral_actor(b[4:]) != 1:
                return None
            levelled = True
        if (op in (OP_ITEM_GRANT, OP_CONSUME_ITEM, OP_ACTOR_DEATH, OP_ACTOR_RESPAWN)
                or op == OP_MOD_ATTR and (len(b) < 14 or b[12] == 8)):
            return None
    return None


HF_JUNGLE_KRAKEN, SAW_TEMPLATE = 363, 250
CELESTE, CELESTE_BASIC, CELESTE_STAR = 285, 16, 379
STAR_SPAWN, STAR_LIFE, STAR_FORMING, SUPERNOVA, STAR_HIT = 526, 528, 530, 531, 532
DELAYED_KILL = 38
# Ability__Celeste__A, Star AOE Range (2.1 at every rank).
STAR_TRIGGER_RADIUS = 2.1
NOVA_DELAY_TICKS = 6


def fold_supernova(rows, i, caster, victim, damage, followup):
    """8033dd36 #4885..88, #5733..40, #5868..75.

    A second star consumes a formed star. Its 531 clock runs for six
    steps before the crystal hit and extended 532 on that victim. The
    basic still needs its own, later payment.
    """
    ci, t, op, shot = rows[i]
    tick = simulation_tick(t)
    if (tick is None or op != OP_FIRE_PROJ or not zero_padded(shot, 17)
            or not aral_actor(shot) or shot[14] != shot[15] or shot[15] == shot[16]
            or struct.unpack_from(">H", shot, 12)[0] != CELESTE_BASIC
            or not -math.inf < damage < 0 or followup <= t or simulation_tick(followup) is None):
        return False
    pair = struct.pack(">II", victim, caster)
    hits, marks, casts, stars = [], [], [], []
    start = i
    while start and rows[start-1][0] == ci:
        if t - rows[start-1][1] > 10. + NOVA_DELAY_TICKS / REPLAY_TICK_HZ:
            break
        start -= 1
    for j in range(start, len(rows)):
        chunk, when, code, b = rows[j]
        if chunk != ci or when > followup:
            break
        if code == OP_ENTITY_SPAWN and len(b) >= 24 and aral_actor(b) == CELESTE_STAR:
            stars.append(j)
        if code == OP_PLAY_PT_ABILITY and aral_actor(b) == caster:
            if simulation_tick(when) == tick - NOVA_DELAY_TICKS:
                casts.append(j)
        elif when < t:
            continue
        elif code == OP_HEALTH_IMPACT and b[:8] == pair:
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            hits.append((j, when, *ARAL_IMPACT.unpack_from(b)[2:]))
        elif code == OP_APPLY_BUFF_EXTENDED and b[:8] == pair and b[14:16] == struct.pack(">H", STAR_HIT):
            marks.append(j)
    if len(casts) != 1 or len(hits) != 2 or len(marks) != 1:
        return False
    hit, paid = hits
    mark = rows[marks[0]][3]
    if (not i < hit[0] < marks[0] < paid[0] or hit[1:] != (t, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or paid[1] != followup or not -math.inf < paid[2] < 0 or paid[3:] != (5, 1, 0)
            or rows[marks[0]][1] != t or not zero_padded(mark, 34)
            or not any(mark[10:14]) or mark[8:10] != b"\x3c\x00"
            or mark[16:18] != b"\x00\x01" or not math.isfinite(struct.unpack_from(">f", mark, 18)[0])
            or any(mark[22:])):
        return False
    cast = rows[casts[0]]
    if not zero_padded(cast[3], 17) or cast[3][16] or len(stars) < 2:
        return False

    def grant(index, at, target, bits, definition):
        if index >= i:
            return False
        row = rows[index]
        g = aral_grant(row[3])
        return (row[:3] == (ci, at, OP_APPLY_BUFF_COMPACT) and g is not None
                and g[:3] == (target, caster, bits) and g[3] != 0 and g[4] == definition)

    spawn = stars[-1]
    star = rows[spawn][3]
    transient = aral_actor(star[8:])
    if (not casts[0] < spawn < i or rows[spawn][1] != cast[1] or not transient
            or star[12:16]+star[20:24] != cast[3][4:8]+cast[3][12:16]
            or not grant(spawn+1, cast[1], transient, 0xbc00, STAR_SPAWN)
            or not grant(spawn+2, cast[1], transient, 0x4900, STAR_LIFE)
            or spawn+4 >= i):
        return False
    old = aral_actor(rows[spawn+3][3])
    if (not old or old == transient or not grant(spawn+3, cast[1], old, 0x3666, SUPERNOVA)
            or not grant(spawn+4, cast[1], old, 0x38cc, DELAYED_KILL)):
        return False
    prior = [j for j in stars[:-1] if aral_actor(rows[j][3][8:]) == old]
    if len(prior) != 1:
        return False
    first = prior[0]
    formed = rows[first][1]
    point = struct.Struct(">f4xf")
    return (.6 <= cast[1] - formed < 10.
            and math.dist(point.unpack_from(rows[first][3], 12),
                          point.unpack_from(star, 12)) <= STAR_TRIGGER_RADIUS
            and grant(first+1, formed, old, 0xbc00, STAR_SPAWN)
            and grant(first+2, formed, old, 0x4900, STAR_LIFE)
            and grant(first+3, formed, old, 0x38cc, STAR_FORMING)
            and not any(op in (OP_DESTROY_ENTITY, OP_ACTOR_DEATH) and aral_actor(b) == old
                        for _, _, op, b in rows[first+4:hit[0]]))


def crossing_gust(rows, i, actor, target, template, damage, followup, landings):
    """Resolve Gust against a fresh movement anchor or a stationary jungle Kraken.

    Retail 8454884c #5470..5521, #5552..56, #5618..22. Require a single
    live blade, first contact and two separate payments. A dash can cross
    the blade between pulses. A reciprocal face command gives a new position
    independent of the extrapolated walk used by the ordinary contact test.
    """
    ci, t, _, basic = rows[i]
    tick, end = simulation_tick(t), simulation_tick(followup)
    pulse = REPLAY_TICK_HZ // 10
    if (tick is None or end is None or not zero_padded(basic, 17) or not aral_actor(basic)
            or basic[14] != basic[15] or basic[14] == basic[16] or not -math.inf < damage < 0
            or struct.unpack_from(">H", basic, 12)[0] not in KARAS_BASICS):
        return False
    slot, victim_slot = basic[15:17]
    left = i
    while left and rows[left-1][0] == ci and t-rows[left-1][1] < 1.1:
        left -= 1
    casts, launches, hits, moves, shots = [], [], [], [], []
    for j in range(left, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk != ci or when > followup:
            break
        if op == OP_PLAY_PT_ABILITY and when < t and aral_actor(b) == actor:
            casts.append(j)
        elif op == OP_FIRE_DIR_PROJ and when < t and len(b) >= LAUNCH.size and b[42] == slot:
            launches.append(j)
        elif op == OP_FIRE_PROJ and b[14:17] == basic[14:17]:
            shots.append(j)
        elif op == OP_HEALTH_IMPACT and b[:8] == struct.pack(">II", target, actor):
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            hits.append((j, when, *ARAL_IMPACT.unpack_from(b)[2:]))
        elif op in (OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_DESTROY_ENTITY) and aral_actor(b) in (target, actor):
            return False
        elif ((op in (OP_AUTO_MOVE, OP_MOVE_AND_FACE, OP_MOVE_CORR, OP_TELEPORT_TO, OP_STOP_ACTOR)
               and aral_actor(b) == target) or (op in (OP_MOVE_TO, OP_SRV_MOVE) and b and b[0] == victim_slot)):
            moves.append(j)
    if len(casts) != 1 or len(launches) != 1:
        return False
    cast, launch = casts[0], launches[0]
    start = simulation_tick(rows[launch][1])
    hits = [h for h in hits if h[0] > launch]
    if (not cast < launch < i or start is None or simulation_tick(rows[cast][1]) != start-3*pulse
            or len(hits) != 2 or hits[0][0] <= i or hits[0][1:] != (t, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or hits[1][1] != followup or not -math.inf < hits[1][2] < 0
            or hits[1][3:] != (BASIC_ATTACK_IMPACT_WORD, 1, 0)):
        return False
    body = rows[cast][3]
    if not zero_padded(body, 17) or body[16] != 0:
        return False
    aim = struct.unpack_from(">f4xf", body, 4)
    pid = aral_actor(rows[launch][3])
    if (not pid or pid == aral_actor(basic) or pid in landings.ends
            or rows[launch][3][42:44] != basic[14:16]):
        return False
    if template == HF_JUNGLE_KRAKEN:
        # Two stationary attacks bracket the cast. Both must pay the
        # same weapon amount after an identical flight time.
        if (len(shots) != 2 or shots[-1] != i or shots[0] >= cast or i < 2
                or end-tick != 3*pulse or any(j >= cast for j in moves)
                or rows[i-1][:3] != (ci, t, OP_MOVE_CORR) or not zero_padded(rows[i-1][3], 12)
                or aral_actor(rows[i-1][3]) != actor or hits[0][0] != i+1):
            return False
        fix = rows[i-1][3]
        previous = shots[0]
        prior = rows[previous]
        earlier = simulation_tick(prior[1])
        if (earlier is None or not aral_actor(prior[3]) or aral_actor(prior[3]) in (pid, aral_actor(basic))
                or prior[3][12:17] != basic[12:17] or not zero_padded(prior[3], 17)):
            return False
        for j in (previous, i):
            if not any(rows[k][:3] == (ci, rows[j][1], OP_PLAY_TGT_ABILITY)
                       and zero_padded(rows[k][3], 9) and rows[k][3][8] >= 3
                       and rows[k][3][:8] == struct.pack(">II", actor, target)
                       and rows[k+1] == (ci, rows[j][1], OP_MOVE_CORR, fix)
                       for k in range(max(left, j-8), j-1)):
                return False
        debit = rows[cast+1]
        if (debit[:3] != (ci, rows[cast][1], OP_MOD_COOLDOWN) or not zero_padded(debit[3], 13)
                or NOTE_COOLDOWN.unpack_from(debit[3]) != (actor, GUST_COOLDOWN_KEY, GUST_OVERDRIVE_COOLDOWN_BITS, 1)
                or not any(op == OP_HEALTH_IMPACT and simulation_tick(when) == earlier+3*pulse
                           and b == rows[hits[1][0]][3] for _, when, op, b in rows[previous+1:launch])):
            return False
        blade = ground_gust(rows[launch][3], start, struct.unpack_from(">ff", fix, 4), aim, 2.5)
        return bool(blade and first_gust_contact(blade, tick, aim, 2.5, REPLAY_TICK_HZ))

    blades = [s for s in landings.sweeps[actor] if s.tick == start and s.pid == pid]
    if len(blades) != 1:
        return False
    blade = blades[0]
    if template == SAW_TEMPLATE and tick == start+2*pulse and end == tick+3:
        anchor = [j for j in moves if launch < j < i]
        if len(anchor) != 2 or blade.expected_slow != 2.5 or not all(map(math.isfinite, aim)):
            return False
        at, dash = anchor
        point, run = rows[at], rows[dash]
        slow = aral_grant(rows[i+1][3])
        if (point[2] != OP_MOVE_CORR or not zero_padded(point[3], 12)
                or simulation_tick(point[1]) != start+1 or struct.unpack_from(">ff", point[3], 4) != aim
                or run[:3] != (ci, t, OP_AUTO_MOVE) or not zero_padded(run[3], 21)
                or struct.unpack_from(">f", run[3], 4)[0] != 18. or run[3][20] != 1
                or rows[i+1][:3] != (ci, t, OP_APPLY_BUFF_COMPACT) or not slow
                or slow[:3] != (target, actor, 0x4100) or not slow[3] or slow[4] != GENERIC_SLOW):
            return False
        dest = struct.unpack_from(">f4xf", run[3], 8)
        step = GUST_SPEED * pulse / REPLAY_TICK_HZ
        front = tuple(o+2*step*d for o, d in zip(blade.origin, blade.direction))
        return (not first_gust_contact(blade, tick-pulse, aim, 2.5, REPLAY_TICK_HZ)
                and math.dist(dest, front) <= GUST_REACH
                and step < sum((v-o)*d for v, o, d in zip(dest, blade.origin, blade.direction)) <= 2*step)
    if template == VIOLA_TEMPLATE and end == tick+8:
        contact = landings.gust_contacts.get((actor, target, tick))
        after = [j for j in moves if j > i]
        if not contact or contact[1] != 2.5 or not after or after[0]+5 >= len(rows):
            return False
        j = after[0]
        face, fix, play, reveal, combat, reply = rows[j:j+6]
        for grant, definition in ((reveal, 61), (combat, 66)):
            mark = aral_grant(grant[3])
            if (grant[:3] != (ci, face[1], OP_APPLY_BUFF_COMPACT) or not mark or not mark[3]
                    or mark[:3] != (target, target, 0x4066) or mark[4] != definition):
                return False
        return (face[2] == OP_MOVE_AND_FACE and simulation_tick(face[1]) == tick+1
                and zero_padded(face[3], 20) and face[3][:8] == struct.pack(">II", target, actor)
                and fix[:3] == (ci, face[1], OP_MOVE_CORR) and zero_padded(fix[3], 12)
                and fix[3][:12] == face[3][:4]+face[3][8:12]+face[3][16:20]
                and play[:3] == (ci, face[1], OP_PLAY_TGT_ABILITY) and zero_padded(play[3], 9)
                and play[3][:8] == face[3][:8] and play[3][8] >= 3
                and reply[:3] == (ci, face[1], OP_FIRE_PROJ) and zero_padded(reply[3], 17)
                and aral_actor(reply[3]) not in (0, pid, aral_actor(basic))
                and reply[3][14:17] == bytes((victim_slot, victim_slot, slot))
                and first_gust_contact(blade, tick, struct.unpack_from(">ff", fix[3], 4), 2.5, REPLAY_TICK_HZ))
    return False


def fold_gust_across_seek(rows, i, actor):
    """Recover the fogged caster's unmodified build at the next seek."""
    ci, t = rows[i][:2]
    boundary = int(t // REPLAY_CHUNK_SECONDS) * REPLAY_CHUNK_SECONDS
    if not ci or t - boundary >= 1.:
        return None
    # Reject a changed build on either side of the projectile release.
    j = i
    while j and rows[j-1][0] == ci:
        j -= 1
    return next_karas_build(rows, j, actor, ci, boundary + REPLAY_CHUNK_SECONDS)


def next_karas_build(rows, j, actor, ci, checkpoint):
    for j in range(j, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk != ci:
            if chunk != ci+1 or when != checkpoint or op == OP_SCENE_LOADED_DISMISS:
                return None
            if op == OP_HERO_SPAWN and len(b) >= 746 and aral_actor(b[8:]) == actor:
                return b if aral_actor(b) == KARAS else None
        elif (op in (OP_ITEM_GRANT, OP_CONSUME_ITEM, OP_LEVEL_UP, OP_GRANT_ABILITY,
                     OP_ACTOR_DEATH, OP_ACTOR_RESPAWN) and aral_actor(b) == actor):
            return None
    return None


def phinn_gust(rows, i, actor, target, damage, followup):
    """Resolve a first-step Gust against Phinn without relying on a slow."""
    # 8454884c #5470..5521 and Ability__Karas__A +1504/+1672/+1808.
    # Trading before the cast invalidates the opening CP. Read back the
    # build at the next seek, rejecting any intervening change.
    ci, t, _, basic = rows[i]
    tick = simulation_tick(t)
    victim = recent_declaration(rows, i, target)
    if (tick is None or simulation_tick(followup) != tick + 2 or not victim
            or aral_actor(victim) != PHINN_TEMPLATE or not zero_padded(basic, 17)
            or not aral_actor(basic) or struct.unpack_from(">H", basic, 12)[0] not in KARAS_BASICS):
        return False
    left = i
    while left and rows[left-1][0] == ci and rows[left-1][1] > t-.5:
        left -= 1
    caster = next_karas_build(rows, left, actor, ci, (ci+1)*REPLAY_CHUNK_SECONDS)
    if not caster or aral_actor(caster[HERO_RANKS_OFFSET:]) != 5:
        return False
    slot = caster[HERO_SLOT_OFFSET]
    count, *items = HERO_ITEM_TABLE.unpack_from(caster, HERO_ITEM_COUNT_OFFSET)
    base, bonus, amp = struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET)
    if (basic[14:17] != bytes([slot, slot, victim[HERO_SLOT_OFFSET]])
            or count != 5 or set(items[:count]) != {465, 490, BROKEN_MYTH, 511, 470}
            or struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET) != (240., 0., 0.)
            or not (base > 0 and bonus >= 0 and amp == 0)):
        return False
    shield = base + bonus
    expected = (290 + 1.2 * 240) * (100 + .45 * shield) / (100 + shield)
    if not math.isclose(-damage, expected, abs_tol=.001):
        return False
    casts, shots, hits, stops, attacks = [], [], [], [], []
    for j in range(left, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk != ci or when > t+.18:
            break
        if op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor:
            casts.append(j)
        elif op == OP_FIRE_DIR_PROJ and b[42:43] == bytes([slot]):
            shots.append(j)
        elif op == OP_PLAY_TGT_ABILITY and aral_actor(b) == actor:
            attacks.append(j)
        elif op == OP_STOP_ACTOR and aral_actor(b) == target:
            stops.append(j)
        elif op == OP_HEALTH_IMPACT and b[:8] == struct.pack(">II", target, actor):
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            hits.append((j, when, *ARAL_IMPACT.unpack_from(b)[2:]))
    if (any(len(group) != 1 for group in (casts, shots, attacks, stops)) or len(hits) != 2
            or not casts[0] < shots[0] < attacks[0] < i < hits[0][0] < hits[1][0] < stops[0]
            or hits[0][1:] != (t, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or hits[1][1] != followup or not -math.inf < hits[1][2] < 0
            or hits[1][3:] != (BASIC_ATTACK_IMPACT_WORD, 1, 0)):
        return False
    _, at, _, play = rows[casts[0]]
    debit = rows[casts[0]+1]
    attack, fix = rows[attacks[0]:attacks[0]+2]
    stop, face, corr = rows[stops[0]:stops[0]+3]
    if (simulation_tick(at) != tick-8 or not zero_padded(play, 17) or play[16]
            or debit[:3] != (ci, at, OP_MOD_COOLDOWN) or not zero_padded(debit[3], 13)
            or NOTE_COOLDOWN.unpack_from(debit[3]) != (actor, GUST_COOLDOWN_KEY, GUST_OVERDRIVE_COOLDOWN_BITS, 1)
            or attack[1] != t or not zero_padded(attack[3], 9)
            or attack[3][:9] != struct.pack(">IIB", actor, target, 8)
            or fix[:3] != (ci, t, OP_MOVE_CORR) or not zero_padded(fix[3], 12) or aral_actor(fix[3]) != actor
            or simulation_tick(stop[1]) != tick+3 or not zero_padded(stop[3], 17) or stop[3][16]
            or face[:3] != (ci, stop[1], OP_MOVE_AND_FACE) or not zero_padded(face[3], 20)
            or face[3][:4] != stop[3][:4] or face[3][8:20] != stop[3][4:16]
            or corr[:3] != (ci, stop[1], OP_MOVE_CORR) or not zero_padded(corr[3], 12)
            or corr[3][:12] != stop[3][:8]+stop[3][12:16]):
        return False
    start = simulation_tick(rows[shots[0]][1])
    if start != tick-2:
        return False
    shot = ground_gust(rows[shots[0]][3], start, struct.unpack_from(">ff", fix[3], 4),
                       struct.unpack_from(">f4xf", play, 4), 2.5)
    return (shot is not None and shot.pid != aral_actor(basic)
            and first_gust_contact(shot, tick, struct.unpack_from(">f4xf", stop[3], 4),
                                   2.5, REPLAY_TICK_HZ, victim_template=PHINN_TEMPLATE))


def fold_hero_gust_hit(rows, i, actor, target, damage, landings, followup):
    """Resolve interleaved Fold releases by reconstructing both payments.

    Retail 8454884c #5470..5521, #5552..56 and #5618..22 link the
    directional blade to a slow and a crystal impact per hero. Fold can
    interleave other actors' attacks between the stop and cast, or between
    the slow and hit. Require the exact rank damage from Karas A +1504
    and the equipped Shieldbreaker as well as the first reachable pulse.
    """
    ci, t, _, basic = rows[i]
    tick = simulation_tick(t)
    caster = recent_declaration(rows, i, actor)
    victim = recent_declaration(rows, i, target)
    contact = landings.gust_contacts.get((actor, target, tick))
    if tick is None or not contact:
        return False
    position, _ = contact
    rank, base_damage, cooldown = 5, 290, GUST_OVERDRIVE_COOLDOWN_BITS
    breaker, pierce = BROKEN_MYTH, .45
    growth = 0.
    across_seek = (not caster and victim is not None and aral_actor(victim) == PHINN_TEMPLATE
                   and position is not None and contact[1] == 2.5)
    if across_seek:
        caster = fold_gust_across_seek(rows, i, actor)
    elif contact == (None, None) and landings.templates.get(target) == KENSEI_TEMPLATE:
        crossing = levelled_kensei_contact(rows, i, actor, target, followup)
        if not crossing:
            return False
        victim, position = crossing
        growth = KENSEI_SHIELD_GROWTH
    elif contact == (None, 2.25) and landings.templates.get(target) == KENSEI_TEMPLATE:
        # 8454884c #58382..58462 and Karas A's Karas_A_Damage,
        # A_Slow_Duration: 110 + 30/rank and 1.5 + .25/rank from rank one.
        crossing = fold_gust_dash_contact(rows, i, actor, target, followup)
        if not crossing:
            return False
        caster, victim, position = crossing
        rank, base_damage, cooldown = 4, 200, GUST_RANK_FOUR_HASTED_BITS
    elif (position is not None and caster and (contact[1] is None
          or (contact[1] == 2.25 and landings.templates.get(target) == PHINN_TEMPLATE
              and simulation_tick(followup) == tick + 6))
          and aral_actor(caster[HERO_RANKS_OFFSET:]) == 4):
        # Fold R7 488.95. Kensei's own minion kill separates the slow
        # from the payment. Item_PiercingShard +840 is a non-stacking
        # 10% Shieldbreaker (items_full), not Broken Myth's 45% (+912).
        rank, base_damage, cooldown = 4, 200, GUST_RANK_FOUR_SHARD_BITS
        breaker, pierce = PIERCING_SHARD, .10
    if (not caster or not victim or position is None
            or not zero_padded(basic, 17) or not aral_actor(basic)
            or basic[14:17] != bytes([caster[HERO_SLOT_OFFSET]] * 2 + [victim[HERO_SLOT_OFFSET]])
            or aral_actor(caster[HERO_RANKS_OFFSET:]) != rank):
        return False
    count, *items = HERO_ITEM_TABLE.unpack_from(caster, HERO_ITEM_COUNT_OFFSET)
    power, flat, pct = struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET)
    base, bonus, amp = struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET)
    if not (count <= len(items) and breaker in items[:count] and power > 0
            and (breaker != PIERCING_SHARD or BROKEN_MYTH not in items[:count])
            and base > 0 and bonus >= 0 and flat == pct == amp == 0):
        return False
    shield = base + bonus + growth
    expected = (base_damage + 1.2 * power) * (100 + pierce * shield) / (100 + shield)
    if not math.isfinite(expected) or not math.isclose(-damage, expected, abs_tol=.001):
        return False

    # Three 100 ms steps to launch, then at most five through rank-five range.
    pulse = REPLAY_TICK_HZ // 10
    left = i
    first_chunk = ci-1 if across_seek else ci
    while left and rows[left-1][0] >= first_chunk:
        previous = simulation_tick(rows[left-1][1])
        if previous is None or previous < tick - 8 * pulse:
            break
        left -= 1
    casts, shots, slows, hits = [], [], [], []
    for j in range(left, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk < first_chunk or chunk > ci or when > followup:
            break
        if op == OP_PLAY_PT_ABILITY and aral_actor(b) == actor and when < t:
            casts.append(j)
        elif (op == OP_FIRE_DIR_PROJ and len(b) >= 44 and b[42] == caster[HERO_SLOT_OFFSET]
              and struct.unpack_from(">H", b, 40)[0] == GUST):
            shots.append(j)
        elif op == OP_APPLY_BUFF_COMPACT and when == t and (grant := aral_grant(b)):
            if grant[:2] == (target, actor) and grant[4] == GENERIC_SLOW:
                slows.append((j, grant))
        elif (op == OP_HEALTH_IMPACT and aral_actor(b) == target and aral_actor(b[4:]) == actor):
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            hits.append((j, when, *ARAL_IMPACT.unpack_from(b)[2:]))
    if len(casts) != 1 or len(shots) != 1 or len(slows) != 1:
        return False
    cast, launch = casts[0], shots[0]
    slow_at, grant = slows[0]
    hits = [h for h in hits if h[0] > launch and h[2] < 0]
    if (not cast < launch < i < slow_at or not grant[3] or len(hits) != 2
            or hits[0][0] <= slow_at or hits[0][1:] != (t, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or hits[1][1] != followup or hits[1][3:] != (BASIC_ATTACK_IMPACT_WORD, 1, 0)):
        return False
    _, at, _, play = rows[cast]
    debit = rows[cast+1]
    if across_seek and (rows[cast][0] != first_chunk or rows[launch][0] != ci
                        or at != tick_start(int(t // REPLAY_CHUNK_SECONDS) * REPLAY_CHUNK_SECONDS)):
        return False
    start = simulation_tick(rows[launch][1])
    slow = 2.25 if rank == 4 else FOLD_GUST_SLOW_BY_COOLDOWN_BITS[cooldown]
    if (start is None or simulation_tick(at) != start - 3 * pulse
            or (contact[0] is None and tick != start + pulse)
            or not zero_padded(play, 17) or play[16] != 0
            or debit[:3] != (first_chunk, at, OP_MOD_COOLDOWN) or not zero_padded(debit[3], 13)
            or NOTE_COOLDOWN.unpack_from(debit[3]) != (actor, GUST_COOLDOWN_KEY, cooldown, 1)
            or struct.unpack_from(">e", rows[slow_at][3], 8)[0] != slow):
        return False
    phinn_pulse = rank == 4 and contact[1] == 2.25 and aral_actor(victim) == PHINN_TEMPLATE
    if phinn_pulse:
        # Phinn's 0.95 unit radius (units_full) meets the second pulse.
        # The basic's own 042E confirms the launch origin independently.
        if (i < 3 or tick != start + 2*pulse or not zero_padded(rows[i-2][3], 12)
                or rows[i-2][:3] != (ci, t, OP_MOVE_CORR) or aral_actor(rows[i-2][3]) != actor
                or rows[i-3][:3] != (ci, t, OP_PLAY_TGT_ABILITY)
                or rows[i-3][3] != struct.pack(">IIB", actor, target, 9)
                or position != struct.unpack_from(">f4xf", play, 4)):
            return False
        origin = struct.unpack_from(">ff", rows[i-2][3], 4)
    else:
        origin = fold_gust_origin(rows, cast, actor, target, basic)
    if origin is None:
        return False
    shot = ground_gust(rows[launch][3], start, origin, struct.unpack_from(">f4xf", play, 4), slow)
    return (shot is not None and shot.pid not in landings.ends and shot.pid != aral_actor(basic)
            and first_gust_contact(shot, tick, position, slow, REPLAY_TICK_HZ,
                                   victim_template=PHINN_TEMPLATE if across_seek or phinn_pulse else None))


def fold_gust_origin(rows, cast, actor, target, basic):
    ci, at = rows[cast][:2]
    for j in range(cast-1, -1, -1):
        chunk, when, op, b = rows[j]
        if chunk != ci or at - when > .25:
            break
        if op in (OP_MOVE_TO, OP_SRV_MOVE) and b and b[0] == basic[14]:
            return None
        if aral_actor(b) != actor or op == OP_MOD_ATTR:
            continue
        if op == OP_STOP_ACTOR and when == at and zero_padded(b, 17) and b[16] == 0:
            return struct.unpack_from(">f4xf", b, 4)
        if op == OP_MOVE_CORR and when == at and zero_padded(b, 12):
            return struct.unpack_from(">ff", b, 4)
        if op == OP_APPLY_BUFF_COMPACT and j >= 2:
            # A stationary weapon release can supply the preceding fix.
            # Bind it to the same shooter, target and witnessed reveal.
            play_target, fix, _, fire = rows[j-2:j+2]
            prior = aral_grant(b)
            if (not prior or prior[:2] != (actor, actor) or prior[4] not in ATTACK_REVEAL_DEFS
                    or play_target[:3] != (ci, when, OP_PLAY_TGT_ABILITY)
                    or not zero_padded(play_target[3], 9) or play_target[3][8] < 3
                    or play_target[3][:8] != struct.pack(">II", actor, target)
                    or fix[:3] != (ci, when, OP_MOVE_CORR) or not zero_padded(fix[3], 12)
                    or aral_actor(fix[3]) != actor or fire[:3] != (ci, when, OP_FIRE_PROJ)
                    or not zero_padded(fire[3], 17) or fire[3][12:17] != basic[12:17]):
                return None
            return struct.unpack_from(">ff", fix[3], 4)
        break
    return None


def fold_gust_cast(rows, i, actor, stationary=None, *, minion=None):
    # Fold anchors before PlayPointAbility and immediately debits Gust.
    ci, t, _, body = rows[i]
    if not i or i+1 >= len(rows) or not zero_padded(body, 17):
        return None
    anchor, cooldown = rows[i-1], rows[i+1]
    # The caster may still be standing at the preceding weapon release.
    # Require the same facing point, correction and target, then check the
    # launch against that origin and the cast aim in LandingEvidence.
    origin = None
    if (anchor[:3] == (ci, t, OP_MOVE_CORR) and zero_padded(anchor[3], 12)
            and aral_actor(anchor[3]) == actor):
        origin = struct.unpack_from(">ff", anchor[3], 4)
    elif stationary is not None:
        for j in range(i-1, 0, -1):
            chunk, at, op, fix = rows[j]
            if chunk != ci or t - at > .25:
                break
            if op != OP_MOVE_CORR or aral_actor(fix) != actor:
                continue
            face, play = rows[j-1], rows[j+1]
            # A lane attack can interleave the face/fix and the basic.
            # Prove both plays, both independent reveals and the matching
            # projectile slots before using this earlier stationary origin.
            # 8454884c #5470..5556 still requires a separate Gust blade,
            # first swept contact and slow (Karas A +1808/+2016).
            if (minion and j+5 < i and face[:3] == (ci, at, OP_MOVE_AND_FACE)
                    and zero_padded(face[3], 20) and play[:3] == (ci, at, OP_PLAY_TGT_ABILITY)
                    and zero_padded(play[3], 9) and play[3][8] == 0):
                own, reveal, other, shot = rows[j+2:j+6]
                lane = aral_actor(play[3])
                target = aral_actor(face[3][4:])
                g = aral_grant(reveal[3])
                h = aral_grant(other[3])
                caster = recent_declaration(rows, i, actor)
                victim = recent_declaration(rows, i, target)
                other_target = aral_actor(play[3][4:])
                if (caster and victim and minion(lane) and minion(other_target) and other_target != lane
                        and own[:3] == (ci, at, OP_PLAY_TGT_ABILITY)
                        and reveal[:3] == other[:3] == (ci, at, OP_APPLY_BUFF_COMPACT)
                        and g and h and g[:3] == (actor, actor, 0x4066)
                        and h[:3] == (lane, lane, 0x4066) and g[4] == h[4] == 61
                        and g[3] and h[3] and g[3] != h[3] and shot[:3] == (ci, at, OP_FIRE_PROJ)
                        and zero_padded(shot[3], 17) and aral_actor(shot[3])
                        and struct.unpack_from(">H", shot[3], 12)[0] in KARAS_BASICS
                        and shot[3][14:17] == bytes([caster[HERO_SLOT_OFFSET]] * 2 + [victim[HERO_SLOT_OFFSET]])):
                    play = own
            # Movement for other actors can separate the two-packet stop
            # from the cast. The caster must still be at that exact stop.
            if (at == t and face[:3] == (ci, t, OP_STOP_ACTOR)
                    and zero_padded(face[3], 17) and zero_padded(fix, 12)
                    and face[3][:8] + face[3][12:16] == fix
                    and struct.unpack_from(">ff", fix, 4) == stationary
                    and all(aral_actor(row[3]) != actor for row in rows[j+1:i])):
                origin = stationary
                break
            if (face[:3] == (ci, at, OP_MOVE_AND_FACE) and zero_padded(face[3], 20)
                    and play[:3] == (ci, at, OP_PLAY_TGT_ABILITY) and zero_padded(play[3], 9)
                    and play[3][8] >= 3 and face[3][:8] == play[3][:8]
                    and zero_padded(fix, 12) and face[3][:4] == fix[:4]
                    and face[3][8:12] + face[3][16:20] == fix[4:12]
                    and struct.unpack_from(">ff", fix, 4) == stationary):
                origin = stationary
            break
    if (origin is not None and cooldown[:3] == (ci, t, OP_MOD_COOLDOWN)
            and zero_padded(cooldown[3], 13)):
        caster, key, bits, mode = NOTE_COOLDOWN.unpack_from(cooldown[3])
        slow = FOLD_GUST_SLOW_BY_COOLDOWN_BITS.get(bits)
        if (caster, key, mode) == (actor, GUST_COOLDOWN_KEY, 1) and slow is not None:
            return origin, slow
    return None


def fold_gust_slow(rows, i):
    # Fold attaches the generic slow directly to the swept crystal hit.
    ci, t, _, body = rows[i]
    if i < 2 or not zero_padded(body, ARAL_IMPACT.size):
        return None
    target, source, value, word, school, flag = ARAL_IMPACT.unpack_from(body)
    fire, slow = rows[i-2], rows[i-1]
    # 8454884c #5468..5660: one Gust can pierce multiple victims.
    # Fold batches the slows before damage. Require both contacts and
    # their distinct handles when the second grant separates the first hit.
    if (fire[:3] == slow[:3] == (ci, t, OP_APPLY_BUFF_COMPACT)
            and i >= 3 and i + 2 < len(rows)):
        first, second = aral_grant(fire[3]), aral_grant(slow[3])
        heal, other = rows[i+1:i+3]
        if not (first and second and second[0] not in (target, source)
                and second[1:3] == first[1:3] and second[3] and second[3] != first[3]
                and second[4] == GENERIC_SLOW
                and heal[:3] == other[:3] == (ci, t, OP_HEALTH_IMPACT)
                and zero_padded(heal[3], ARAL_IMPACT.size) and zero_padded(other[3], ARAL_IMPACT.size)):
            return None
        receiver, payer, amount, kind, ty, flags = ARAL_IMPACT.unpack_from(heal[3])
        victim, caster, damage, tag, element, pad = ARAL_IMPACT.unpack_from(other[3])
        if ((receiver, payer, kind, ty, flags) != (source, source, BASIC_ATTACK_IMPACT_WORD, 0, 0)
                or not 0 < amount < -value or not -math.inf < damage < 0
                or (victim, caster, tag, element, pad) != (second[0], source, CRYSTAL_IMPACT_WORD, 1, 0)):
            return None
        slow, fire = fire, rows[i-3]
        if fire[:3] != (ci, t, OP_FIRE_PROJ):
            # A different caster can spend a targeted ability between
            # weapon release and the two grants. Never skip a contact.
            if i < 5:
                return None
            fire, play, debit = rows[i-5:i-2]
            if (play[:3] != (ci, t, OP_PLAY_TGT_ABILITY) or not zero_padded(play[3], 9)
                    or debit[:3] != (ci, t, OP_MOD_COOLDOWN) or not zero_padded(debit[3], 13)
                    or play[3][:4] != debit[3][:4] or aral_actor(play[3]) in (source, target, second[0])
                    or debit[3][12] != 1):
                return None
    grant = aral_grant(slow[3])
    if (fire[:3] == (ci, t, OP_FIRE_PROJ) and slow[:3] == (ci, t, OP_APPLY_BUFF_COMPACT)
            and grant and grant[:2] == (target, source) and grant[3] and grant[4] == GENERIC_SLOW
            and source != target and -math.inf < value < 0
            and (word, school, flag) == (CRYSTAL_IMPACT_WORD, 1, 0)):
        return struct.unpack_from(">e", slow[3], 8)[0]
    return None


def binary32(value):
    return struct.unpack(">f", struct.pack(">f", value))[0]


def rise_mad_cannon(rows, i, actor, target, damage, followup):
    """Verify a short Mad Cannon flight overlapping the next basic release."""
    # Ability__SAW__C +4512, +4800, +4872: rank two, 275 + WP
    # with no crystal power, 20 s cooldown and 40 energy. Require the
    # preceding basic's own impact, its weapon gain and the distinct
    # shell's 0410, without changing the general 150 ms flight minimum.
    ci, t, _, basic = rows[i]
    tick = simulation_tick(t)
    caster = recent_declaration(rows, i, actor)
    victim = recent_declaration(rows, i, target)
    if (not caster or not victim or tick is None or simulation_tick(followup) != tick + 4
            or aral_actor(caster[HERO_RANKS_OFFSET+8:]) != 2
            or struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET) != (0., 0., 0.)
            or not zero_padded(basic, 17) or not aral_actor(basic)):
        return False
    slots = bytes([caster[HERO_SLOT_OFFSET]] * 2 + [victim[HERO_SLOT_OFFSET]])
    weapon, bonus, scale = struct.unpack_from(">3f", caster, HERO_WEAPON_OFFSET)
    shield, defense, amp = struct.unpack_from(">3f", victim, HERO_SHIELD_OFFSET)
    if (basic[12:17] != b"\x00\x65" + slots or not (weapon > 0 and bonus >= 0
            and shield > 0 and defense >= 0 and scale == amp == 0)):
        return False
    first = i
    while first and rows[first-1][0] == ci and rows[first-1][1] >= t - .45:
        first -= 1
    fires, hits, gains, casts, ends = [], [], [], [], []
    for j in range(first, len(rows)):
        chunk, when, op, b = rows[j]
        if chunk != ci or when > followup:
            break
        at = simulation_tick(when)
        if op == OP_FIRE_PROJ and len(b) >= 17 and b[14] == slots[0]:
            if not zero_padded(b, 17) or b[14:17] != slots or not aral_actor(b):
                return False
            fires.append((j, at, aral_actor(b), struct.unpack_from(">H", b, 12)[0]))
        elif op == OP_DETONATE_PROJ:
            ends.append((j, at, b))
        elif op == OP_HEALTH_IMPACT and b[:8] == struct.pack(">II", target, actor):
            if not zero_padded(b, ARAL_IMPACT.size):
                return False
            hits.append((j, at, *ARAL_IMPACT.unpack_from(b)[2:]))
            if when == followup and hits[-1][3] == BASIC_ATTACK_IMPACT_WORD:
                break  # Later payments belong to subsequent attacks.
        elif op == OP_MOD_ATTR and aral_actor(b) == actor and b[4:8] == bytes.fromhex("ffffffff") and b[12:13] == b"\x04":
            if not zero_padded(b, 15) or b[13:15] != b"\x01\0":
                return False
            gains.append((j, at, struct.unpack_from(">f", b, 8)[0]))
        elif op == OP_PLAY_TGT_ABILITY and aral_actor(b) == actor and zero_padded(b, 9) and b[8] == 3:
            if j == 0 or j+2 >= i or b[4:8] != bytes.fromhex("ffffffff"):
                return False
            debit, buff, cooldown = rows[j-1], rows[j+1], rows[j+2]
            if (debit[:3] != (ci, when, OP_MOD_RES) or not zero_padded(debit[3], 12)
                    or debit[3][:12] != struct.pack(">If4B", actor, -40., 2, 0, 1, 0)
                    or buff[:3] != (ci, when, OP_MOD_ATTR) or not zero_padded(buff[3], 15)
                    or buff[3][:15] != struct.pack(">IIf3B", actor, actor, 40., 4, 1, 0)
                    or cooldown[:3] != (ci, when, OP_MOD_COOLDOWN) or not zero_padded(cooldown[3], 13)
                    or NOTE_COOLDOWN.unpack_from(cooldown[3]) != (actor, 0xc3bc8107, 0x41a00000, 1)):
                return False
            casts.append(at)
    if (casts != [tick-8] or len(fires) != 3 or len(hits) != 3
            or len({f[2] for f in fires}) != 3 or rows[fires[1][0]][3][4:12] != basic[4:12]
            or [(f[1], f[3]) for f in fires] != [(tick-6, 101), (tick-2, 103), (tick, 101)]):
        return False
    shell = fires[1]
    det = [(j, at, b) for j, at, b in ends if aral_actor(b) == shell[2]]
    before, blast, after = hits
    gains = [g for g in gains if g[0] < i]
    if (len(det) != 1 or det[0][1] != tick or not zero_padded(det[0][2], 17)
            or det[0][2][16] != 1 or len(gains) != 1 or gains[0][1:] != (tick-2, 5.)
            or not shell[0] < before[0] < gains[0][0] < i < blast[0] < det[0][0] < after[0]
            or before[1] != tick-2 or before[2] >= 0 or before[3:] != (BASIC_ATTACK_IMPACT_WORD, 0, 0)
            or blast[1:] != (tick, damage, CRYSTAL_IMPACT_WORD, 1, 0)
            or after[1] != tick+4 or after[2] >= 0 or after[3:] != before[3:]):
        return False
    expected = (275 + weapon + bonus + gains[0][2]) * 100 / (100 + shield + defense)
    return -damage == binary32(expected)


class SigilEvidence:
    """Follow a single Imperial Sigil from the point play through its last debit."""

    def __init__(self, owner, child, point, born, aura, recast, rank):
        self.owner, self.child, self.point = owner, child, point
        self.born, self.aura, self.recast, self.rank = born, aura, recast, rank
        self.next_tick = born + SIGIL_INTERVAL
        self.units = SIGIL_CAPACITY
        self.cost = 0
        self.pulses = {}
        self.heal = None
        self.heal_at = None
        self.hits = set()
        self.residue = None
        self.closed = None
        self.overdrive_granted = False
        self.detached_pulses = []

    @classmethod
    def placed(cls, rows, i, owner, rank, slot, cast_ticks):
        # lyra_sigil.tsv #6022,6046,6137..40. The projectile carries the
        # caster slot twice. Elevation can change at the landing point.
        ci, t, _, b = rows[i]
        born = simulation_tick(t)
        child = aral_actor(b[8:])
        point = b[12:16] + b[20:24]
        if (not child or not born or not all(map(math.isfinite, struct.unpack(">ff", point)))
                or i+3 >= len(rows)):
            return None
        handles = []
        for row, target, definition in zip(rows[i+1:i+4], (child, child, owner),
                                           (61, SIGIL_AURA, SIGIL_RECAST)):
            if (row[:3] != (ci, t, OP_APPLY_BUFF_COMPACT) or not (grant := aral_grant(row[3]))
                    or grant[:3] != (target, owner, 0xbc00) or grant[4] != definition
                    or not grant[3] or grant[3] in handles):
                return None
            handles.append(grant[3])
        launch = None
        for j in range(i-1, -1, -1):
            _, when, op, data = rows[j]
            if when < t-1.:
                break
            if (op == OP_FIRE_PT_PROJ and zero_padded(data, 28)
                    and aral_actor(data[4:]) == SIGIL_PROFILE
                    and data[8:12]+data[16:20] == point and data[26] == data[27] == slot
                    and struct.unpack_from(">H", data, 24)[0] == SIGIL_PROJECTILE):
                launch = simulation_tick(when)
            if (op == OP_PLAY_PT_ABILITY and zero_padded(data, 17)
                    and aral_actor(data) == owner and data[16] == 0):
                cast = simulation_tick(when)
                if (launch is not None and cast is not None and launch-cast == cast_ticks
                        and 0 < born-launch <= 12 and (born-launch) % SIGIL_INTERVAL == 0
                        and data[4:8]+data[12:16] == point):
                    field = cls(owner, child, point, born, *handles[1:], rank)
                    if rank == 4 and cast_ticks == SIGIL_RISE_LAUNCH_TICKS:
                        field.overdrive_granted = field.upgraded_before_cast(rows, j)
                    return field
                break
        return None

    def upgraded_before_cast(self, rows, i):
        # A checkpoint can precede the rank-four -> five upgrade.
        # Bind the first-slot grant to its level. A later declaration
        # must independently confirm rank five at detonation.
        ci = rows[i][0]
        granted = False
        for j in range(i-1, -1, -1):
            chunk, _, op, body = rows[j]
            if chunk != ci or (op == OP_HERO_SPAWN and aral_actor(body[8:]) == self.owner):
                break
            if aral_actor(body) != self.owner:
                continue
            if op == OP_GRANT_ABILITY:
                if granted or not zero_padded(body, 8) or aral_actor(body[4:]) != 0:
                    return False
                granted = True
            elif op == OP_LEVEL_UP:
                return granted and zero_padded(body, 8) and aral_actor(body[4:]) == 1
            elif op in (OP_ACTOR_DEATH, OP_ACTOR_RESPAWN):
                break
        return False

    def debit(self, rows, i, death, shields, minion, prior_heal=None, *, rise_templates=None):
        ci, t, _, b = rows[i]
        if (not zero_padded(b, 12) or b[8:12] != bytes((0, 0, 1, 0))
                or simulation_tick(t) != self.next_tick):
            return False
        amount = -struct.unpack_from(">f", b, 4)[0]
        if not 0 < amount <= SIGIL_CAPACITY:
            return False
        cost = round(amount * SIGIL_SAMPLES / SIGIL_CAPACITY)
        if (cost not in (1, 4, 8, 12, 16, 20, 24)
                or amount != binary32(SIGIL_CAPACITY * cost / SIGIL_SAMPLES)):
            return False
        self.next_tick += SIGIL_INTERVAL
        self.cost += cost
        if self.closed and (self.closed != (ci, t) or self.cost < SIGIL_SAMPLES):
            return False
        start = i
        while start and rows[start-1][:2] == (ci, t):
            start -= 1
        payments = []
        for j in range(start, i):
            op, data = rows[j][2:]
            if op != OP_HEALTH_IMPACT or not zero_padded(data, ARAL_IMPACT.size):
                continue
            target, source, value, word, school, flags = ARAL_IMPACT.unpack_from(data)
            if source != self.owner:
                continue
            if (word, school, flags) == (CRYSTAL_IMPACT_WORD, 1, 0) and -math.inf < value < 0:
                payments.append((j, target, value))
            # lyra_pulses.tsv #77815..16: third formatter word is the field.
            if (value > 0 and (word, school, flags) == (BASIC_ATTACK_IMPACT_WORD, 0, 0)
                    and rows[j+1][2] == OP_APPLY_BUFF_EXTENDED):
                marker = rows[j+1][3]
                if (zero_padded(marker, ARAL_GRANT.size + SIGIL_FORMATTER.size)
                        and (grant := ARAL_GRANT.unpack_from(marker))[:3] == (target, source, 0x3266)
                        and grant[3] and grant[4] == SIGIL_HEAL
                        and SIGIL_FORMATTER.unpack_from(marker, ARAL_GRANT.size) == (1, 0, 0, self.child, 0)):
                    self.heal = value
                    self.heal_at = i
        if death is None and cost == SIGIL_ACTIVE_DECAY and len(payments) == 1:
            _, target, value = payments[0]
            if target != self.owner and target in shields:
                self.pulses[target] = value
        if (death is not None and self.born < death * REPLAY_TICK_HZ and cost == SIGIL_ACTIVE_DECAY
                and self.cost-cost < SIGIL_SAMPLES and payments):
            # Non-metered fields use integer exposure ticks. A single charged
            # hero must have taken this same pulse while the caster was alive.
            j, target, value = payments[0]
            if self.pulses.get(target) == value:
                if self.cost < SIGIL_SAMPLES and len(payments) == 1 and j == i-1:
                    self.hits.add(j)
                elif self.cost >= SIGIL_SAMPLES and self.terminal(rows, i, payments, shields, minion):
                    self.hits.update(p[0] for p in payments)
            elif (rise_templates and self.rank == 5 and not self.pulses
                  and (self.cost >= SIGIL_SAMPLES or (len(payments) == 1 and j == i-1))):
                # A stationary field can acquire its first enemy after
                # death. Hold these rows until the terminal charge proves
                # the entire sequence, including the damage multiplier.
                self.detached_pulses.append((self.cost, j, target, value))
                if (self.cost >= SIGIL_SAMPLES and self.closed == (ci, t)
                        and self.ghostwing_burst(rows, i, payments, shields, minion, rise_templates)):
                    self.hits.update(p[1] for p in self.detached_pulses)
                    self.hits.update(p[0] for p in payments)
        # ff8a37e1 #56388..89: the final charge can be an idle debit.
        # DetonateDamageHeroes includes +50 overdrive at rank five.
        # Only certify the half-strength minion burst, never a hero hit.
        if (death is not None and self.born < death * REPLAY_TICK_HZ and cost == 1
                and self.cost == SIGIL_SAMPLES and binary32(self.units - amount) < .001
                and self.units >= amount
                and self.closed == (ci, t)
                # A completely idle field has no prior hero pulse. Prove
                # all 120 consecutive idle debits and the full 12 s life
                # (Ability__Lyra__A) instead of inferring a missing payment.
                and ((self.rank == 5 and self.pulses)
                     or (self.overdrive_granted and not self.heal and len(payments) == 1
                         and simulation_tick(t) == self.born + SIGIL_SAMPLES * SIGIL_INTERVAL))
                and payments and len({p[1] for p in payments}) == len(payments)
                and all(minion(a) and value == -(80 + 4*50 + 50) * .5 for _, a, value in payments)
                and [p[0] for p in payments] == list(range(i-1-len(payments), i-1))
                and self.closed_at_debit(rows, i)):
            owner = recent_declaration(rows, i, self.owner)
            if (owner and aral_actor(owner[HERO_RANKS_OFFSET:]) == 5
                    and struct.unpack_from(">3f", owner, HERO_CRYSTAL_OFFSET) == (0., 0., 0.)):
                self.hits.update(p[0] for p in payments)
        if self.units <= amount:
            # A field occupied only by enemies can still detonate on its
            # caster. Use a previously witnessed pulse only for the final
            # idle debit, after a complete meter of hostile contacts.
            if (not self.heal and cost == 1 and self.cost == SIGIL_SAMPLES + 1
                    and self.pulses and self.closed == (ci, t)):
                self.heal = prior_heal
            if 0 < self.units < .001 and self.heal:
                self.residue = self.burst_heal(rows, start, i)
            return False
        self.units = binary32(self.units - amount)
        return True

    def ghostwing_burst(self, rows, i, payments, shields, minion, templates):
        # Ability__Lyra__A rank 5: 290/s, 330 detonation, half against
        # minions. Require the same gain on all three, and the additional
        # half on captured Blackclaw. No inference from elapsed time alone.
        if (len(self.detached_pulses) < 2 or len(payments) < 4
                or not self.closed_at_debit(rows, i)):
            return False
        _, victim, pulse = payments[0]
        shield = shields.get(victim)
        if shield is None or not 0 <= shield < math.inf or victim == self.owner:
            return False
        # Every prior debit must have been idle. The last active sample
        # straddles zero, with no room for a further payment.
        samples = (simulation_tick(rows[i][1]) - self.born) // SIGIL_INTERVAL
        if samples + (SIGIL_ACTIVE_DECAY-1)*len(self.detached_pulses) != self.cost:
            return False
        for offset, (spent, j, actor, value) in enumerate(reversed(self.detached_pulses)):
            if spent != self.cost - offset*SIGIL_ACTIVE_DECAY or (actor, value) != (victim, pulse):
                return False
        if payments[1][1] != victim or len({p[1] for p in payments[1:]}) != len(payments)-1:
            return False
        builds = {}
        for j in range(i-1, -1, -1):
            ci, _, op, b = rows[j]
            if ci != rows[i][0]:
                break
            if op == OP_HERO_SPAWN and len(b) >= 746:
                builds.setdefault(aral_actor(b[8:]), b)
        caster, target = builds.get(self.owner), builds.get(victim)
        if (not caster or not target or aral_actor(caster[HERO_RANKS_OFFSET:]) != 5
                or aral_actor(target[12:]) != 3-aral_actor(caster[12:])
                or any(struct.unpack_from(">3f", caster, HERO_CRYSTAL_OFFSET))):
            return False
        team = aral_actor(caster[12:])
        if not ghostwing_reward(rows, i, self.born, self.owner, victim, team, templates):
            return False
        # The wire adds the health loss to the difference of two f32
        # fortified balances. Preserve that subtraction for each pulse.
        barrier, _, fortified = struct.unpack_from(">3f", target, HERO_BARRIER_OFFSET)
        if barrier or not 0 < fortified < math.inf:
            return False
        half = binary32(binary32(290 / SIGIL_HZ * 100 / (100 + shield)) * 1.25) / 2
        for _ in self.detached_pulses:
            after = binary32(fortified - half)
            if after < 0 or -pulse != binary32(half + (fortified - after)):
                return False
            fortified = after
        if -payments[1][2] != binary32(binary32(330 * 100 / (100 + shield)) * 1.25):
            return False
        lane = 330 * .5 * 1.25
        return (templates.get(payments[-1][1]) == RISE_CAPTURED_BLACKCLAW
                and payments[-1][2] == -lane * .5
                and all(minion(a) and amount == -lane for _, a, amount in payments[2:-1]))

    def closed_at_debit(self, rows, i):
        # 00 #56388..89: the detached field revokes its own aura, then
        # spends the last sample. Verify the unamplified rank's full burst.
        ci, t = rows[i][:2]
        if (i+1 >= len(rows) or rows[i-1][:3] != (ci, t, OP_CANCEL_BUFF)
                or not zero_padded(rows[i-1][3], 8)
                or rows[i-1][3][:8] != struct.pack(">II", self.child, self.aura)):
            return False
        for row in rows[i+1:i+33]:
            if row[:2] != (ci, t):
                return False
            if row[2] == OP_DESTROY_ENTITY and aral_actor(row[3]) == self.child:
                return True
        return False

    def terminal(self, rows, i, payments, shields, minion):
        if not 1 <= self.rank <= 5 or not self.closed_at_debit(rows, i):
            return False
        _, hero, pulse = payments[0]
        shield = shields.get(hero)
        if shield is None or not 0 <= shield < math.inf:
            return False
        factor = 100 / (100 + shield)
        burst = 80 + 50 * (self.rank-1)
        expected = (65 + 45 * (self.rank-1)) * .1 * factor
        if (len(payments) < 2 or payments[1][1] != hero
                or not math.isclose(-pulse, expected, rel_tol=2e-7)
                or not math.isclose(-payments[1][2], burst * factor, rel_tol=2e-7)):
            return False
        seen = set()
        for _, actor, value in payments[2:]:
            if actor in seen or not minion(actor) or value != -burst * .5:
                return False
            seen.add(actor)
        return True

    def burst_heal(self, rows, start, i):
        # lyra_pulses.tsv #77817..22. One recipient, no split. Reconstruct the
        # single-precision meter rather than rounding the balance to ticks.
        for j in range(start+3, i-1):
            if rows[j][2] != OP_HEALTH_IMPACT:
                continue
            field, caster, cooldown, hit, speed = rows[j-3:j+2]
            if (field[2] != OP_CANCEL_BUFF or caster[2] != OP_CANCEL_BUFF
                    or not zero_padded(field[3], 8) or not zero_padded(caster[3], 8)
                    or field[3][:8] != struct.pack(">II", self.child, self.aura)
                    or caster[3][:8] != struct.pack(">II", self.owner, self.recast)
                    or cooldown[2] != OP_MOD_COOLDOWN or not zero_padded(cooldown[3], 13)
                    or cooldown[3][:8] != struct.pack(">II", self.owner, ARAL_LYRA_COOLDOWN)
                    or cooldown[3][12] != 1 or not 0 < struct.unpack_from(">f", cooldown[3], 8)[0] < math.inf
                    or speed[2] != OP_APPLY_BUFF_COMPACT or not (grant := aral_grant(speed[3]))
                    or grant[:3] != (self.owner, self.owner, 0x4000) or not grant[3]
                    or grant[4] != SIGIL_SPEED or not zero_padded(hit[3], ARAL_IMPACT.size)):
                continue
            a, s, value, *tags = ARAL_IMPACT.unpack_from(hit[3])
            hps = binary32(self.heal * SIGIL_HZ)
            budget = binary32(binary32(hps * (SIGIL_DURATION / SIGIL_ACTIVE_DECAY))
                              * binary32(self.units / SIGIL_CAPACITY))
            # HPS was recovered from an already rounded pulse. Allow at
            # most one adjacent f32 in the positive, unsplit result.
            expected = binary32(budget * binary32(.3))
            actual_bits, expected_bits = struct.unpack(">II", struct.pack(">ff", value, expected))
            if (a == s == self.owner and tags == [BASIC_ATTACK_IMPACT_WORD, 0, 0]
                    and 0 < value < 1 and 0 < expected < 1 and abs(actual_bits - expected_bits) <= 1):
                return j
        return None


class SigilRate(NamedTuple):
    child: int
    heal: float
    next_tick: int
    repeated: bool


def sigil_payments(rows, templates, minion, rise_chunks, *, aral=False):
    """Only certify a payment after its own same-tick debit has been seen."""
    owners = {a for a, tpl in templates.items() if tpl == ARAL_LYRA}
    hits, heals = set(), set()
    if not owners:
        return hits, heals
    fields, death, ranks, shields, slots = {}, {}, {}, {}, {}
    # ff8a37e1 #77815..22: the formatted payment measures HPS before
    # the f32 residue is spent. Rank and bonus HP determine that rate.
    rates = {}
    for i, (ci, t, op, b, checkpoint) in enumerate(snapshot_rows(rows)):
        if not checkpoint and (op in (OP_LEVEL_UP, OP_GRANT_ABILITY)
                               or (op == OP_MOD_ATTR and len(b) >= 13 and b[12] == MAX_HEALTH)):
            rates.pop(aral_actor(b), None)
        if op == OP_HERO_SPAWN and len(b) >= 746:
            actor = aral_actor(b[HERO_ACTOR_OFFSET:])
            slots[actor] = b[HERO_SLOT_OFFSET]
            rank = aral_actor(b[HERO_RANKS_OFFSET:])
            if ranks.get(actor) != rank:
                rates.pop(actor, None)
            ranks[actor] = rank
            for field in fields.values():
                if field.owner == actor and rank != 5:
                    field.overdrive_granted = False
            base, flat, pct = struct.unpack_from(">3f", b, HERO_SHIELD_OFFSET)
            shields[actor] = (base + flat) * (1 + pct)
        elif op == OP_ACTOR_DEATH:
            actor = aral_actor(b)
            if actor in owners and i+1 < len(rows) and rows[i+1][:3] == (ci, t, OP_MOD_COOLDOWN):
                cd = rows[i+1][3]
                if (zero_padded(cd, 13) and cd[:8] == struct.pack(">II", actor, ARAL_LYRA_COOLDOWN)
                        and cd[12] == 1 and 0 < struct.unpack_from(">f", cd, 8)[0] < math.inf):
                    death[actor] = t
        elif op == OP_ACTOR_RESPAWN:
            death.pop(aral_actor(b), None)
        elif op == OP_DESTROY_ENTITY:
            fields.pop(aral_actor(b), None)
        elif op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and (field := fields.get(aral_actor(b))):
            if aral_actor(b[4:]) == field.aura:
                field.closed = ci, t
        elif op == OP_ENTITY_SPAWN and len(b) > ENTITY_SLOT_OFFSET:
            child, owner = aral_actor(b[8:]), aral_actor(b[ENTITY_OWNER_OFFSET:])
            delay = SIGIL_RISE_LAUNCH_TICKS if ci in rise_chunks else SIGIL_ARAL_LAUNCH_TICKS
            if child in fields:
                old = fields[child]
                if (not checkpoint or owner != old.owner or aral_actor(b) != LYRA_SIGIL_CHILD
                        or b[12:16]+b[20:24] != old.point):
                    del fields[child]
            elif (owner in owners and owner not in death and not checkpoint
                  and aral_actor(b) == LYRA_SIGIL_CHILD
                  and (field := SigilEvidence.placed(rows, i, owner, ranks.get(owner, 0),
                                                     slots.get(owner), delay))):
                fields[child] = field
        elif fields and op == OP_MOD_RES and (field := fields.get(aral_actor(b))):
            rate = rates.get(field.owner)
            prior = None
            if rate and rate.child != field.child and rate.repeated and field.owner not in death:
                prior = rate.heal
            if not field.debit(rows, i, death.get(field.owner), shields, minion, prior,
                               rise_templates=templates if ci in rise_chunks else None):
                fields.pop(field.child)
            elif aral and field.heal_at == i and field.heal < math.inf:
                repeated = (rate is not None and rate.child == field.child and rate.heal == field.heal
                            and rate.next_tick == field.next_tick - SIGIL_INTERVAL)
                rates[field.owner] = SigilRate(field.child, field.heal, field.next_tick, repeated)
            hits.update(field.hits)
            if field.residue is not None:
                heals.add(field.residue)
    return hits, heals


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
        self.waves = {}
        self.shockwaves = {}
        self.shock_hits = set()
        self.resonance = set()
        self.grants = {}
        self.tails = set()
        self.channel_end = None
        self.last_damage = {}
        self.vox_attacks = {}
        self.vox_awards = {}
        self.refreshes = Counter()
        self.slides = {}
        self.arrows = {}
        self.arrow_hits = set()
        self.contact_positions = {}
        self.ion_aim = {}
        self.ion_warnings = {}
        self.ion_blasts = {}
        self.ion_hits = set()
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
        self.ribbons = {}
        self.ribbon_hits = set()
        self.equipment = defaultdict(dict)
        self.bloodsong = defaultdict(list)
        self.bloodsong_controller = {}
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
            if instance and template in (*VAMP_RATES, WAR_TREADS, JOURNEY_BOOTS, HALCYON_CHARGERS):
                self.equipment[actor][instance] = template
        elif op == OP_CONSUME_ITEM and len(b) >= 8:
            actor, instance = struct.unpack_from(">II", b)
            self.equipment[actor].pop(instance, None)
        elif op == OP_MODIFY_BUFF_STACK and zero_padded(b, 12):
            actor, instance, stacks = struct.unpack_from(">III", b)
            if instance == self.bloodsong_controller.get(actor) and not stacks and not self.checkpoint:
                self.bloodsong[actor].clear()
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
        elif op == OP_FIRE_PT_PROJ and zero_padded(b, 28) and i + 1 < len(records):
            self.shockwave_launch(records, i)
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
                if source in self.ribbons and (word, school, flags) == (CRYSTAL_IMPACT_WORD, 1, 0):
                    self.ribbon_contact(records, i, source, target, amount)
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
        elif op == OP_DETONATE_PROJ:
            self.short_shot(records, i)
        elif op == OP_ENTITY_SPAWN and len(b) >= 117:
            child = aral_actor(b[8:])
            identity = aral_actor(b[ENTITY_OWNER_OFFSET:]), aral_actor(b) & 0xffff
            # Seeking redeclares surviving mines. Only an uninterrupted
            # child with the same owner and template retains its birth time.
            if self.checkpoint != (ci, t) or self.children.get(child, ())[:2] != identity:
                self.children[child] = (*identity, t)
        elif op == OP_DESTROY_ENTITY:
            self.close_warning(records, i)
            self.children.pop(aral_actor(b), None)
        elif op in (OP_ACTOR_DEAD, OP_ACTOR_DEATH, OP_ACTOR_RESPAWN):
            self.points.pop(aral_actor(b), None)
            self.weapon.pop(aral_actor(b), None)
            self.platform_controller.pop(aral_actor(b), None)
            self.platform_pulse.pop(aral_actor(b), None)
        elif op == OP_PLAY_PT_ABILITY and zero_padded(b, 17):
            self.points[aral_actor(b)] = (t, b[16])
            if self.templates.get(aral_actor(b)) == ARAL_MALENE:
                self.ribbons.pop(aral_actor(b), None)
                if b[16] == 1 and (tick := simulation_tick(t)) is not None:
                    self.ribbons[aral_actor(b)] = tick, struct.unpack_from(">f4xf", b, 4), {}
            if b[16] == 3 and self.templates.get(aral_actor(b)) == ARAL_BARON:
                self.ion_aim[aral_actor(b)] = ci, t, b[4:8] + b[12:16]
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
            if (definition == BLOODSONG_STACK and template == GLAIVE and target == source
                    and op == OP_APPLY_BUFF_COMPACT and not self.checkpoint):
                self.bloodsong_grant(records, i, source, instance, bits)
            if (definition == WAR_TREADS_SPEED and source in self.hidden and source != target
                    and op == OP_APPLY_BUFF_COMPACT and aral_grant(b) and instance
                    and duration == WAR_TREADS_SECONDS and not self.checkpoint
                    and self.sides.get(target) == self.sides.get(source) in ARAL_PADS
                    and WAR_TREADS in self.equipment[source].values()):
                # ARAL item_team_fixtures: the caster is always in their own
                # radius. Fog filters the self-grant but not a visible ally's.
                self.hidden_sprints[source].append((t, t + duration))
            if (definition == ION_WARNING_GRANT and template == ARAL_BARON and instance
                    and bits == 0x3d33 and op == OP_APPLY_BUFF_COMPACT and aral_grant(b)
                    and self.children.get(target) == (source, ION_WARNING_CHILD, t)
                    and i and records[i-1][:3] == (ci, t, OP_ENTITY_SPAWN)):
                child = records[i-1][3]
                point = child[12:16] + child[20:24]
                if (aral_actor(child[8:]) == target and self.ion_aim.get(source) == (ci, t, point)):
                    self.ion_warnings[target] = source, instance, simulation_tick(t), point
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
            # 36d93919 #17782..17834. Pulse travels independently of the AA.
            if (template == ARAL_VOX and definition == 547 and bits == INFINITE_DURATION_BITS
                    and op == OP_APPLY_BUFF_EXTENDED and selector == 2 and 0 < t-cast <= .15
                    and self.children.get(target) == (source, ARAL_WAVE, t)):
                self.waves[source] = (target, t)

    def shockwave_launch(self, rows, i):
        # Wait for It releases its second shot towards the original locator
        # 900 ms after the initial beam. The locator dies at release.
        ci, t, _, shot = rows[i]
        if not aral_actor(shot) or struct.unpack_from(">H", shot, 24)[0] != VOX_SHOCK:
            return
        tick = simulation_tick(t)
        if tick is None:
            return
        for source, (child, born) in self.waves.items():
            start = simulation_tick(born)
            if (self.children.get(child) != (source, ARAL_WAVE, born)
                    or start is None or tick - start != VOX_BEAM_TO_SHOCK_TICKS):
                continue
            for j in range(i-1, 1, -1):
                _, when, op, body = rows[j]
                if when < born:
                    break
                if when != born or op != OP_APPLY_BUFF_EXTENDED or aral_actor(body) != child:
                    continue
                beam, locator = rows[j-2:j]
                if (beam[:3] == (ci, born, OP_FIRE_DIR_PROJ) and zero_padded(beam[3], 44)
                        and beam[3][40:44] == struct.pack(">HBB", VOX_FIRST, shot[26], shot[26])
                        and locator[:3] == (ci, born, OP_ENTITY_SPAWN)
                        and len(locator[3]) > ENTITY_SLOT_OFFSET and aral_actor(locator[3][8:]) == child
                        and aral_actor(locator[3][ENTITY_OWNER_OFFSET:]) == source
                        and locator[3][ENTITY_SLOT_OFFSET] == shot[27]
                        and body[18:26] == shot[8:12] + shot[16:20]
                        and any(row[:3] == (ci, t, OP_ACTOR_DEATH) and aral_actor(row[3]) == child
                                for row in rows[i+1:i+9])):
                    self.shockwaves[source] = tick, shot[26]
                return

    def shockwave_hit(self, rows, i):
        ci, t, _, body = rows[i]
        if i < 4 or not zero_padded(body, ARAL_IMPACT.size):
            return
        target, source, value, word, school, flag = ARAL_IMPACT.unpack_from(body)
        tick = simulation_tick(t)
        launch, slot = self.shockwaves.get(source, (None, None))
        if (tick is None or launch is None or not 0 < tick-launch <= VOX_RANGE * REPLAY_TICK_HZ // VOX_SPEED
                or (word, school, flag) != (CRYSTAL_IMPACT_WORD, 1, 0)
                or not -math.inf < value < 0):
            return
        silence, basic, caster, victim = rows[i-4:i]
        grants = [aral_grant(row[3]) for row in (silence, caster, victim)
                  if row[:3] == (ci, t, OP_APPLY_BUFF_COMPACT)]
        if (len(grants) == 3 and all(grants) and len({g[3] for g in grants} - {0}) == 3
                and grants[0][:2] == (target, source) and grants[0][4] == VOX_SILENCE
                and grants[0][2] in (0x38cc, 0x3a66, 0x3c00)
                and grants[1][:3] == (source, target, SPELL_REVEAL_DURATION)
                and grants[2][:3] == (target, source, SPELL_REVEAL_DURATION)
                and grants[1][4] == grants[2][4] == SPELL_REVEAL
                and basic[:3] == (ci, t, OP_FIRE_PROJ) and zero_padded(basic[3], 17)
                and basic[3][12:16] == struct.pack(">HBB", VOX_BASIC, slot, slot)):
            self.shock_hits.add((source, target, t))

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

    def binding_mine_wave(self, rows, i, source, death):
        # ARAL 01 #15082..15121, 07 #50142..50157: root all
        # contacts first, then deal damage in the same target order.
        # Ability__Ylva__C RootDuration is 1.6 + .2 per rank.
        ci, t = rows[i][:2]
        if simulation_tick(t) is None:
            return False

        def grant(j):
            if 0 <= j < len(rows) and rows[j][:3] == (ci, t, OP_APPLY_BUFF_COMPACT):
                return aral_grant(rows[j][3])

        for first in range(i - 1, -1, -1):
            if rows[first][:2] != (ci, t):
                break
            initial = grant(first)
            if not initial or initial[4] != MINE_ROOT or initial[2] not in (0x3e66, 0x3f33, 0x4000):
                continue
            if (prior := grant(first-1)) and prior[4] == MINE_OWNER:
                continue
            targets, handles = [], set()
            j = first
            while (root := grant(j)) and root[4] == MINE_ROOT:
                owner = grant(j+2)
                if (root[1:3] != (source, initial[2]) or root[0] in targets
                        or not owner or owner[:3] != (source, source, 0x4200) or owner[4] != MINE_OWNER
                        or rows[j+1][:3] != (ci, t, OP_MOVE_CORR) or not zero_padded(rows[j+1][3], 12)
                        or aral_actor(rows[j+1][3]) != root[0]):
                    return False
                targets.append(root[0])
                handles.update((root[3], owner[3]))
                j += 3
            # 8033dd36 #8557..8559 and #15091..15093 show the rank-one
            # 1055/042E/1057 triplet per contact. A lone victim needs the
            # same complete wave, including 1054 on the original trap.
            witnessed = False
            sight_handles = []
            for target in targets:
                mark = grant(j)
                if not mark or mark[:3] != (target, source, 0x2e66) or mark[4] != MINE_MARK:
                    return False
                handles.add(mark[3])
                j += 1
                sight = grant(j)
                if sight and sight[:3] == (target, source, 0x3e00) and sight[4] == 62:
                    sight_handles.append(sight[3])
                    j += 1
                if (j >= len(rows) or rows[j][:3] != (ci, t, OP_HEALTH_IMPACT)
                        or not zero_padded(rows[j][3], ARAL_IMPACT.size)):
                    return False
                a, s, loss, word, school, flags = ARAL_IMPACT.unpack_from(rows[j][3])
                if (a, s, word, school, flags) != (target, source, 0x040A, 1, 0) or not -math.inf < loss < 0:
                    return False
                witnessed |= j == i
                j += 1
            aftermath = grant(j)
            if len(targets) == 1 and (initial[2] != 0x3e66 or not sight_handles):
                continue
            handles.update(sight_handles)
            if (witnessed and len(handles) == 3 * len(targets) + len(sight_handles) and 0 not in handles
                    and aftermath and aftermath[0] == aftermath[1] and aftermath[2] == 0x4500
                    and aftermath[4] == 1054 and aftermath[3] and aftermath[3] not in handles):
                owner, template, born = self.children.get(aftermath[0], (None, None, None))
                return (owner, template) == (source, ARAL_BINDING_MINE) and born < death
        return False

    def marked_hit(self, records, i, death):
        ci, t, _, b = records[i]
        if not zero_padded(b, 16):
            return False
        target, source, value, word, kind, flags = ARAL_IMPACT.unpack_from(b)
        if not (math.isfinite(value) and value < 0 and kind == 1 and flags == 0):
            return False
        # Compact hit markers may be separated by reciprocal sight grants.
        for j in range(i-1, max(-1, i-5), -1):
            if records[j][:3] == (ci, t, OP_MOD_ATTR):
                delta = records[j][3]
                if (zero_padded(delta, 16) and delta[:8] == struct.pack(">II", target, 0xffffffff)
                        and delta[12:15] == bytes((MOVEMENT_ATTRIBUTE, 1, 0))
                        and struct.unpack_from(">f", delta, 8)[0] == -.5):
                    continue
            if records[j][:3] != (ci, t, OP_APPLY_BUFF_COMPACT):
                return False
            grant = aral_grant(records[j][3])
            if not grant:
                return False
            a, s, bits, _, df = grant
            if df == 62 and {a, s} == {source, target}:
                continue
            if (a, s) != (target, source):
                return False
            tpl = self.templates.get(source)
            if (tpl, df, bits, word) == (ARAL_VOX, 545, 0x4200, CRYSTAL_IMPACT_WORD):
                wave, start = self.waves.get(source, (None, -1))
                if wave in self.children and 0 < t-start <= 1:
                    self.resonance.add((source, target, t))
                return False
            # ff8a37e1 #6539 and 8033dd36 #8566. Require the owner's
            # pre-death child to still exist at the exact impact.
            child = {
                (ARAL_LYRA, 711, 0x4100, CRYSTAL_IMPACT_WORD): LYRA_BULWARK_CHILD,
                (ARAL_YLVA, MINE_MARK, 0x2e66, 0x040A): ARAL_MINE,
            }.get((tpl, df, bits, word))
            # Binding Mine and Shattered Fang share the contact marker.
            # The base mine also applies its root and owner grant at contact.
            if child == ARAL_MINE and death is not None and self.binding_mine_wave(records, i, source, death):
                return True
            binding = (child == ARAL_MINE and j >= 3
                       and records[j-1][:3] == (ci, t, OP_APPLY_BUFF_COMPACT)
                       and records[j-2][:3] == (ci, t, OP_MOVE_CORR)
                       and records[j-3][:3] == (ci, t, OP_APPLY_BUFF_COMPACT)
                       and aral_actor(records[j-2][3]) == target
                       and (root := aral_grant(records[j-3][3]))
                       and root[:3] == (target, source, 0x3f33) and root[4] == MINE_ROOT
                       and (owner_grant := aral_grant(records[j-1][3]))
                       and owner_grant[:3] == (source, source, 0x4200) and owner_grant[4] == MINE_OWNER)
            return death is not None and child is not None and any(
                owner == source and created < death and (template == child or
                    (binding and template == ARAL_BINDING_MINE))
                for owner, template, created in self.children.values())
        return False

    def bloodsong_grant(self, rows, i, actor, instance, bits):
        # ARAL 02 #14389..93, #14718..20. The first handle remains the
        # controller after spending. Check both stat deltas, including the
        # rounding residue of the previous total (hero_wire/bloodsong.rs).
        stacks = self.bloodsong[actor]
        if (not instance or instance in stacks or len(stacks) >= BLOODSONG_LIMIT
                or bits != 0xbc00 or not aral_grant(rows[i][3]) or i+2 >= len(rows)):
            return
        rate = binary32(BLOODSONG_RATE)
        delta = binary32((len(stacks)+1) * rate - binary32(len(stacks) * rate))
        for row, stat in zip(rows[i+1:i+3], (WEAPON_VAMP, CRYSTAL_VAMP)):
            if (row[:3] != (*rows[i][:2], OP_MOD_ATTR) or not zero_padded(row[3], 16)
                    or row[3][:16] != struct.pack(">IIfBBH", actor, 0xffffffff, delta, stat, 1, 0)):
                return
        self.bloodsong_controller.setdefault(actor, instance)
        stacks.append(instance)

    def vamp_payment(self, actor, damage, amount, tags):
        if tags not in ((3, 1, 0), (CRYSTAL_IMPACT_WORD, 1, 0), (0x43, 1, 0)):
            return False
        rate = max((VAMP_RATES.get(item, 0.) for item in self.equipment[actor].values()), default=0.)
        stacks = len(self.bloodsong.get(actor, ()))
        if not stacks:
            # The Book pays five percent on crystal damage too. Require
            # an actual grant still held by the attacker.
            return (rate == VAMP_RATES[BOOK_OF_EULOGIES] and tags == (CRYSTAL_IMPACT_WORD, 1, 0)
                    and math.isclose(amount, damage * rate, rel_tol=1e-5))
        if self.templates.get(actor) != GLAIVE or not 0 < damage < math.inf:
            return False
        total = binary32(binary32(rate) + binary32(stacks * binary32(BLOODSONG_RATE)))
        paid = binary32(damage * total)
        if rate:
            return amount == paid
        # Without equipment 041E carries the actual change in f32 HP.
        # Require an exact quantized payment, not an approximate percentage.
        return any(binary32(hp + paid) - hp == amount for hp in (2.**e for e in range(13)))

    def paired_heal(self, records, i):
        ci, t, _, b = records[i]
        if not i or not zero_padded(b, 16) or records[i-1][:3] != (ci, t, OP_HEALTH_IMPACT):
            return False
        prev = records[i-1][3]
        if not zero_padded(prev, 16):
            return False
        target, source, amount, word, kind, flags = ARAL_IMPACT.unpack_from(b)
        victim, attacker, value, *_ = ARAL_IMPACT.unpack_from(prev)
        if (word, kind, flags) != (BASIC_ATTACK_IMPACT_WORD, 0, 0) or not 0 < amount < 1:
            return False
        # b98d3255 #4408..4411, the attacking hero receives a fraction of
        # the immediately preceding hit via the world-source lifesteal path.
        if source == 0xffffffff and target == attacker and victim != attacker:
            if victim and math.isfinite(value) and value < 0 and self.vamp_payment(
                    attacker, -value, amount, ARAL_IMPACT.unpack_from(prev)[3:]):
                return True
            # Crystal item hits can also return the five-percent share.
            rates = (.05, .1, .15) if prev[12:16] == struct.pack(">HBB", 1, 1, 0) else (.1, .15)
            return math.isfinite(value) and any(math.isclose(amount, -value * rate, rel_tol=1e-5)
                                                for rate in rates)
        if (target == source and self.templates.get(source) == ARAL_LYRA
                and i >= 3 and i+3 < len(records)
                and records[i-3][:3] == (ci, t, OP_MOD_COOLDOWN)
                and zero_padded(cd := records[i-3][3], 13)
                and cd[:8] == struct.pack(">II", source, ARAL_LYRA_COOLDOWN) and cd[12] == 1):
            # A three-way detonation has a matching speed grant for every
            # heal, in the same order, including the caster.
            recipients = set()
            instances = set()
            for hit, effect in zip(records[i-2:i+1], records[i+1:i+4]):
                actor = aral_actor(hit[3])
                if (hit[:3] != (ci, t, OP_HEALTH_IMPACT) or hit[3][4:] != b[4:]
                        or effect[:3] != (ci, t, OP_APPLY_BUFF_COMPACT)
                        or not (grant := aral_grant(effect[3]))
                        or grant[:3] != (actor, source, 0x4000) or not grant[3] or grant[4] != SIGIL_SPEED):
                    return False
                recipients.add(actor)
                instances.add(grant[3])
            return len(recipients) == len(instances) == 3
        # ff8a37e1 #33131..33134, Lyra splits a heal into two equal amounts.
        if (i < 2 or i+1 >= len(records) or self.templates.get(source) != ARAL_LYRA
                or target != source or victim == target or prev[4:] != b[4:]
                or records[i-2][:3] != (ci, t, OP_MOD_COOLDOWN)
                or records[i+1][:3] != (ci, t, OP_APPLY_BUFF_COMPACT)):
            return False
        cd = records[i-2][3]
        grant = aral_grant(records[i+1][3])
        return (zero_padded(cd, 13) and cd[:8] == struct.pack(">II", source, ARAL_LYRA_COOLDOWN)
                and cd[12] == 1 and grant is not None and grant[:3] == (victim, source, 0x4000)
                and grant[4] == 713)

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
                        and stun[4] == FieldContacts.STUN and rate == 32.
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
        for j, definition in ((i-2, FieldContacts.SILENCE), (i-1, FieldContacts.STUN)):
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
                        or grant[1] == actor or grant[2] != 0x3800 or grant[4] != FieldContacts.STUN):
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

    def gust_slow(self, records, i):
        # ARAL 04 #5552, #5554..5556. The simulation delivers all three
        # compact grants immediately before this specific HealthImpact.
        ci, t, _, body = records[i]
        if not self.enabled or i < 3 or not zero_padded(body, ARAL_IMPACT.size):
            return None
        target, source, value, word, school, flag = ARAL_IMPACT.unpack_from(body)
        if ((word, school, flag) != (CRYSTAL_IMPACT_WORD, 1, 0)
                or not math.isfinite(value) or value >= 0 or source == target):
            return None
        grants = []
        for row in records[i-3:i]:
            if row[:3] != (ci, t, OP_APPLY_BUFF_COMPACT) or not (grant := aral_grant(row[3])):
                return None
            grants.append(grant)
        slow, caster, victim = grants
        instances = {g[3] for g in grants}
        if (len(instances) == 3 and 0 not in instances
                and slow[:2] == (target, source) and slow[4] == GUST_SLOW
                and caster[:3] == (source, target, SPELL_REVEAL_DURATION)
                and victim[:3] == (target, source, SPELL_REVEAL_DURATION)
                and caster[4] == victim[4] == SPELL_REVEAL):
            return struct.unpack_from(">e", records[i-3][3], 8)[0]
        return None

    def close_warning(self, records, i):
        ci, t, _, body = records[i]
        child = aral_actor(body)
        warning = self.ion_warnings.pop(child, None)
        if not warning or not i or not zero_padded(body, 4):
            return
        source, instance, start, point = warning
        cancel = records[i-1][3]
        if (start is not None and simulation_tick(t) == start + round(ION_WARNING_SECONDS * REPLAY_TICK_HZ)
                and records[i-1][:3] == (ci, t, OP_CANCEL_BUFF) and zero_padded(cancel, 8)
                and cancel[:8] == struct.pack(">II", child, instance)):
            self.ion_blasts[source] = start + round(ION_DELAY * REPLAY_TICK_HZ), struct.unpack(">ff", point)

    def spell_contact(self, records, i, position):
        _, t, _, body = records[i]
        if not position or not zero_padded(body, ARAL_IMPACT.size):
            return
        target, source, value, word, school, flag = ARAL_IMPACT.unpack_from(body)
        if (word, school, flag) != (CRYSTAL_IMPACT_WORD, 1, 0) or not -math.inf < value < 0:
            return
        if self.templates.get(source) == ARAL_KESTREL:
            self.contact_positions[i] = position
        if source in self.ion_blasts:
            tick, point = self.ion_blasts[source]
            if simulation_tick(t) == tick and math.dist(point, position) <= ION_INNER_RADIUS:
                self.ion_hits.add((source, target, t))

    def glimmer_splash(self, records, i, shot, hx, hz):
        # Glimmer Arrow can pierce a minion. Each component, including
        # the primary weapon/crystal pair, can trigger its own lifesteal.
        ci, t, _, _ = records[i]
        owner, fired, x, z, dx, dz = shot
        start, end = simulation_tick(fired), simulation_tick(t)
        impact = (hx-x)*dx + (hz-z)*dz
        if (start is None or end is None or not 0 < end-start < PRIOR_PROJECTILE_MIN_TICKS
                or not 0 < impact <= GLIMMERSHOT_SPEED*(end-start)/REPLAY_TICK_HZ + .55
                or not abs((hx-x)*dz - (hz-z)*dx) <= .55):
            return
        hits = []
        for j in range(i-2, -1, -2):
            damage, heal = records[j:j+2]
            if any(row[:3] != (ci, t, OP_HEALTH_IMPACT) or not zero_padded(row[3], ARAL_IMPACT.size)
                   for row in (damage, heal)):
                return
            target, src, value, word, kind, flag = ARAL_IMPACT.unpack_from(damage[3])
            who, origin, amount, hw, hs, hf = ARAL_IMPACT.unpack_from(heal[3])
            if (src != owner or target == owner or not -math.inf < value < 0 or flag
                    or (who, origin, hw, hs, hf) != (owner, 0xffffffff, BASIC_ATTACK_IMPACT_WORD, 0, 0)
                    or not math.isclose(amount, -value * .15, rel_tol=1e-5)):
                return
            if (word, kind) == (BASIC_ATTACK_IMPACT_WORD, 0):
                if (len(hits) < 2 or hits[-1][0] != target or self.templates.get(target) not in BLITZ_LANE_TEMPLATES
                        or len({a for a, _ in hits}) != len(hits)):
                    return
                for victim, index in hits[:-1]:
                    if index in self.contact_positions:
                        px, pz = self.contact_positions[index]
                        along = (px-x)*dx + (pz-z)*dz
                        lateral = abs((px-x)*dz - (pz-z)*dx)
                        if impact < along <= impact + SPLASH_REACH and lateral <= SPLASH_RADIUS:
                            self.arrow_hits.add((owner, victim, t))
                return
            if (word, kind) != (CRYSTAL_IMPACT_WORD, 1):
                return
            hits.append((target, j))

    def ribbon_contact(self, records, i, source, target, amount):
        # Light Ribbon can cross multiple lane units before rooting a hero.
        # Require matching lane contacts on consecutive steps, then the
        # root and a measured position within the ribbon at the aim point.
        ci, t, _, _ = records[i]
        start, aim, lane = self.ribbons[source]
        tick = simulation_tick(t)
        if tick is None or not 0 < tick-start <= 15:  # 9 m at 12 m/s
            return
        if self.templates.get(target) in BLITZ_LANE_TEMPLATES:
            lane[target] = tick, amount
            return
        if not any((tick-1, value) in lane.values() for step, value in lane.values() if step == tick-2):
            return
        root = False
        for j in range(i-1, -1, -1):
            row = records[j]
            if row[0] != ci or simulation_tick(row[1]) not in (tick, tick-1):
                return
            if row[2] == OP_APPLY_BUFF_COMPACT and row[1] == t:
                grant = aral_grant(row[3])
                if grant and grant[:2] == (target, source):
                    if grant[4] != RIBBON_ROOT or grant[2] != 0x3e00 or not grant[3]:
                        return
                    root = True
            if row[2] == OP_MOVE_CORR and aral_actor(row[3]) == target:
                if root and zero_padded(row[3], 12) and math.dist(aim, struct.unpack_from(">ff", row[3], 4)) <= .9:
                    self.ribbon_hits.add((source, target, t))
                return

    def glimmer_stack_contact(self, records, i, shot, hx, hz):
        # A weapon stack increment and its +5 power update split the
        # primary pair. Both components also pay world-source lifesteal.
        ci, t, _, _ = records[i]
        owner, fired, x, z, dx, dz = shot
        start, end = simulation_tick(fired), simulation_tick(t)
        along = (hx-x)*dx + (hz-z)*dz
        lateral = abs((hx-x)*dz - (hz-z)*dx)
        # Glimmer detonates at the victim centre when the ray enters
        # its collision disc (KestrelGlimmerArrow in engine/effects.rs).
        step = GLIMMERSHOT_SPEED / REPLAY_TICK_HZ
        entry = along - math.sqrt(max(0., HERO_CONTACT_RADIUS**2 - lateral**2))
        if (i < 6 or start is None or end is None or not 0 < end-start < PRIOR_PROJECTILE_MIN_TICKS
                or not 0 < along or not lateral <= .55 or not 0 <= max(0., entry) <= step*(end-start)
                or along + HERO_CONTACT_RADIUS < step*(end-start-1)):
            return
        j = i-4
        if records[j][:3] == (ci, t, OP_MODIFY_BUFF_STACK):
            reset = records[j][3]
            if (not zero_padded(reset, 12) or aral_actor(reset) != owner
                    or not aral_actor(reset[4:]) or aral_actor(reset[8:]) != 0):
                return
            j -= 1
        if j < 2 or records[j][:3] != (ci, t, OP_MOD_ATTR) or records[j-1][:3] != (ci, t, OP_MODIFY_BUFF_STACK):
            return
        stack, power = records[j-1][3], records[j][3]
        if (not zero_padded(stack, 12) or not zero_padded(power, 16)
                or aral_actor(stack) != owner or not aral_actor(stack[4:]) or not aral_actor(stack[8:])
                or power[:8] != stack[:8] or power[8:16] != struct.pack(">f4B", 5., 4, 1, 0, 0)):
            return
        hits = [records[k] for k in (j-2, i-3, i-2, i-1)]
        if any(row[:3] != (ci, t, OP_HEALTH_IMPACT) or not zero_padded(row[3], ARAL_IMPACT.size)
               for row in hits):
            return
        weapon, first, crystal, second = (ARAL_IMPACT.unpack_from(row[3]) for row in hits)
        heal = (owner, 0xffffffff, BASIC_ATTACK_IMPACT_WORD, 0, 0)
        if (weapon[:2] == crystal[:2] and weapon[0] != owner and weapon[1] == owner
                and weapon[3:] == (BASIC_ATTACK_IMPACT_WORD, 0, 0)
                and crystal[3:] == (CRYSTAL_IMPACT_WORD, 1, 0)
                and first[:2]+first[3:] == second[:2]+second[3:] == heal
                and -math.inf < weapon[2] < 0 and -math.inf < crystal[2] < 0 and 0 < first[2] < math.inf
                and any(math.isclose(second[2], -crystal[2]*rate, rel_tol=1e-5) for rate in (.1, .15))):
            self.arrow_hits.add((owner, weapon[0], t))

    def short_shot(self, records, i):
        # 8454884c #18376..18460 and 36d93919 #8157..8204 show ID-matched
        # directional impacts below 150 ms. Require both components of the
        # Glimmershot pair before that exact projectile's terminal detonation.
        ci, t, _, end = records[i]
        shot = self.arrows.pop(aral_actor(end), None)
        if not shot or i < 2 or not zero_padded(end, 17) or end[16] != 1:
            return
        owner, fired, x, z, dx, dz = shot
        if not (fired < t and t-fired < PRIOR_PROJECTILE_MIN_TICKS / REPLAY_TICK_HZ):
            return
        for row in records[i-2:i]:
            if row[:3] != (ci, t, OP_HEALTH_IMPACT) or not zero_padded(row[3], 16):
                return
        first, second = records[i-2][3], records[i-1][3]
        target, src, val, word, kind, flags = ARAL_IMPACT.unpack_from(second)
        hx, _, hz = struct.unpack_from(">3f", end, 4)
        if val > 0:
            self.glimmer_splash(records, i, shot, hx, hz)
            self.glimmer_stack_contact(records, i, shot, hx, hz)
        if (first[:8] == second[:8] and src == owner and target != owner
                and first[12:16] == struct.pack(">HBB", BASIC_ATTACK_IMPACT_WORD, 0, 0)
                and struct.unpack_from(">f", first, 8)[0] < 0 and val < 0
                and (word, kind, flags) == (CRYSTAL_IMPACT_WORD, 1, 0)
                and (hx-x)*dx + (hz-z)*dz > 0 and abs((hx-x)*dz - (hz-z)*dx) <= .55):
            self.arrow_hits.add((src, target, t))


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
        elif op == OP_PLAY_TGT_ABILITY and len(body) >= 9:
            if body[8] <= 5:
                p1_cast_times[struct.unpack_from(">I", body, 0)[0]].append(t)
        elif op == OP_PLAY_PT_ABILITY and len(body) >= 17:
            if body[16] <= 5:
                p1_cast_times[struct.unpack_from(">I", body, 0)[0]].append(t)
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
    dead_hero_casts: List[dict] = []
    dead_hero_impacts: List[dict] = []
    burns = SkaarfBurns(hero_meta)
    adagio_fires = AdagioFires(hero_meta)
    volleys = SkyeVolleys()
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

    def boot_passive_distance(actor, start, end):
        # MovementComponent `bucket 0` (`0xc772c8`) takes MAX across active
        # permanent boot controllers (`274..277`), stacking additively with
        # `StatBlock[18]` and `bucket 1` (`0xc9ee8c`).
        spans = [(max(start, lo), min(end, hi), speed)
                 for lo, hi, speed in boot_passive_windows.get(actor, ())
                 if lo < end and hi > start and lo < hi]
        if not spans:
            return 0.0
        boundaries = sorted({t for lo, hi, _ in spans for t in (lo, hi)})
        return sum((b - a) * max((speed for lo, hi, speed in spans if lo <= a < hi), default=0.)
                   for a, b in zip(boundaries, boundaries[1:]))

    def action_speed_distance(actor, start, end):
        # ActionSpeedBoost takes the maximum, including when a seek
        # checkpoint repeats a still-active buff. Never stack applications.
        spans = [(max(start, lo), min(end, hi), speed)
                 for lo, hi, speed in action_speed_windows.get(actor, ())
                 if lo < end and hi > start and lo < hi]
        if not spans:
            return 0.0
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

    # Sprint 4 premature 0ms ranged bonus & player orphan damage tracking
    player_actor: Optional[int] = (
        1500 if 1500 in hero_set else (hero_actors[0] if hero_actors else None)
    )
    aa_0415_ticks: set = set()
    hero_040d_fires: List[Tuple[int, float, int, int, int, int]] = []
    hero_040d_times: Dict[Tuple[int, int], List[float]] = defaultdict(list)
    hero_040d_by_shooter: Dict[int, List[Tuple[float, int]]] = defaultdict(list)
    hero_tgt_abc_casts: Dict[int, List[float]] = defaultdict(list)
    hero_all_abc_casts: Dict[int, List[float]] = defaultdict(list)
    hero_pt_ab_casts: Dict[int, List[float]] = defaultdict(list)
    hero_child_or_zone_t: Dict[int, List[float]] = defaultdict(list)
    summon_debuff_windows: Dict[Tuple[int, int], List[Tuple[float, float]]] = defaultdict(list)
    proj_owner_fire_t: Dict[int, Tuple[int, float]] = {}
    gust_ids = set()
    dust_contacts = set()
    det_prior_proj_ticks: set = set()
    barrage = BarrageEvidence()
    piercing = PiercingEvidence(hero_meta, simulation_tick, REPLAY_TICK_HZ)
    landings = LandingEvidence(hero_meta, simulation_tick, REPLAY_TICK_HZ)
    warhawk = WarhawkEvidence()
    fields = FieldContacts(entity_tpl)
    joule = JouleBeam()
    impact_000a_by_tick: Dict[Tuple[int, float, int, int], List[Tuple[float, int]]] = defaultdict(list)
    ribbon_landings = set()
    travel_steps = {}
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

    # Sprint 5 numeric fidelity tracking (mana res[2], HP res[0] micro-spam, turret ramp)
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

    # Sprint 6 embedded items, child/pet skin_hash, and crash-buff invariants
    item_grants_total = 0
    hero_spawn_gt60_total = 0
    hero_spawn_gt60_with_items = 0
    hero_spawn_bad_items: List[dict] = []
    child_pet_spawn_total = 0
    child_pet_zero_skin: List[dict] = []
    child_only_buff_on_hero: List[dict] = []
    churn_chain_total = 0
    churn_chain_invalid_src: List[dict] = []

    # Sprint 6.2 cross-match MinimapIcon leak guard (0x0432 must be preceded by 0x0430)
    hero_seen_03f3: set = set()
    hero_dead_via_0430: Dict[int, bool] = {}
    orphan_respawns_0432: List[dict] = []

    # Sprint 7 turret rotation (0x0415 sel=0/1/2/3) & hero rapid 0x042E glide-spam tracking
    turret_0415_by_sel: Counter = Counter()
    hero_corr_last_t: Dict[int, float] = {}
    hero_rapid_042e_by_actor: Counter = Counter()

    # Sprint 8 minion locomotion (03F9/0409/03FB), hero 0x0401 FaceDir, & jungle 0x0478 spam tracking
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
    sigil_hits, sigil_heals = sigil_payments(
        records, entity_tpl, is_unowned_lane_minion, rise_scene_chunks, aral=aral.enabled)

    # Sprint 9 client dead-reckoning drift, 180° oscillation, & 0x03F9<->0x03FB stutter tracking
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

    # Sprint 10 spurious stop-0x0409 blink & combat-child/infinite-buff cleanup tracking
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

    # Sprint 10.1 0x043C cast-cancel loop tracking (paired cast -> 0x043C within <=0.65s)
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
                boot_dist = boot_passive_distance(actor_id, t_s, ts)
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
        if op in (OP_PLAY_PT_ABILITY, OP_ENTITY_SPAWN, OP_DESTROY_ENTITY, OP_CANCEL_BUFF,
                  OP_TIMEOUT_BUFF, OP_APPLY_BUFF_COMPACT):
            fields.observe(records, record_index, aral=aral.enabled)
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
        if op in (OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_ACTOR_RESPAWN) and len(body) >= 4:
            actor = struct.unpack_from(">I", body)[0]
            if actor in turret_evidence.grace:
                if op == OP_ACTOR_RESPAWN:
                    turret_evidence.living_grace.add(actor)
                else:
                    turret_evidence.living_grace.discard(actor)
                    if op == OP_ACTOR_DEAD:
                        turret_evidence.invalidated[actor].append(t)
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
            if a in turret_evidence.grace:
                if death_state_03f3:
                    turret_evidence.living_grace.discard(a)
                    turret_evidence.invalidated[a].append(t)
                else:
                    turret_evidence.living_grace.add(a)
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
            if entity_tpl[a] == GRUMPJAW_TEMPLATE:
                count, *items = HERO_ITEM_TABLE.unpack_from(body, HERO_ITEM_COUNT_OFFSET)
                turret_evidence.jacket[a][sample_t] = count <= len(items) and METAL_JACKET in items[:count]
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
            if owner not in hero_dead_since:
                volleys.spawn(owner, a, tpl_e, t)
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
                        # A Travel debit advances the walk clock before the
                        # crystal hit. Retain the previous step for a moving
                        # victim of Malene's piercing fan.
                        if (fold and val == -.5 and (lyr, sm) == (1, 0) and a in hero_sim
                                and body[4:8] == b"\xff"*4 and zero_padded(body, 16)
                                and hero_sim[a][2] <= tick_start(t)):
                            travel_steps[ci, a, t] = walking_position(a, tick_start(t))
                        # Item Travel is debited immediately before a hit.
                        # Sample both pre-walk positions while the prior
                        # velocity is still available to the predictor.
                        if (val == -.5 and (lyr, sm) == (1, 0) and a in hero_sim
                                and body[4:8] == b"\xff"*4 and zero_padded(body, 16)
                                and record_index+1 < len(records)
                                and records[record_index+1][:3] == (ci, t, OP_HEALTH_IMPACT)
                                and (tick := simulation_tick(t)) is not None
                                and hero_sim[a][2] <= tick_start(tick_start(t))):
                            impact = records[record_index+1][3]
                            if zero_padded(impact, ARAL_IMPACT.size):
                                victim, owner, damage, word, kind, flags = ARAL_IMPACT.unpack_from(impact)
                                if (victim == a and entity_tpl.get(owner) == ISHTAR
                                        and (word, kind, flags) == (CRYSTAL_IMPACT_WORD, 1, 0)
                                        and -math.inf < damage < 0):
                                    landings.blade_steps[owner, a, tick] = (
                                        walking_position(a, tick_start(tick_start(t))),
                                        walking_position(a, tick_start(t)))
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
        elif op == OP_PLAY_TGT_ABILITY and len(body) >= 9:
            a, tgt_ab = struct.unpack_from(">II", body, 0)
            sel = body[8]
            mark_src_visual(a, t)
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
                if sel >= 3:
                    aa_0415_ticks.add((ci, round(t, 4), a, tgt_ab))
                if sel <= 5:
                    ability_casts[a].append(t)
                    hero_last_slot_cast_t[(a, sel)] = t
                if sel <= 3:
                    hero_abc_cast_times[(a, sel)].append(t)
                if sel <= 2:
                    hero_tgt_abc_casts[a].append(t)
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
                        "op": "0x0415",
                        "sel": sel,
                    })
                    dead_hero_acted_after_death.add((a, hero_dead_since[a]))
        elif op == OP_PLAY_PT_ABILITY and len(body) >= 17:
            a = struct.unpack_from(">I", body, 0)[0]
            sel = body[16]
            mark_src_visual(a, t)
            if a in hero_set:
                if hero_meta[a]["template"] == JouleBeam.TEMPLATE:
                    joule.point(a, t, body, paid_release=aral.enabled and
                                joule.paid_release(records, record_index))
                if hero_meta[a]["template"] == SKYE_TEMPLATE:
                    if sel == 0:
                        barrage.active[a] = t
                    elif sel == SkyeVolleys.SELECTOR and a not in hero_dead_since and zero_padded(body, 17):
                        volleys.cast(a, t)
                piercing.cast(a, t, sel)
                landings.cast(a, t, sel)
                if standard_blitz and entity_tpl.get(a) == KARAS and sel == 2:
                    if (cast_tick := simulation_tick(t)) is not None:
                        dust_contacts.add((ci, a, cast_tick + KARAS_DUST_FOURTH_CONTACT))
                if fold and entity_tpl.get(a) == MAGNUS and zero_padded(body, 17):
                    x, _, z = struct.unpack_from(">3f", body, 4)
                    landings.binding_cast(a, t, sel, (x, z))
                if (aral.enabled and entity_tpl.get(a) == KARAS
                        and record_index + 1 < len(records)
                        and records[record_index+1][2] == OP_MOVE_CORR
                        and aral.cast_anchor(records, record_index+1)):
                    origin = struct.unpack_from(">ff", records[record_index+1][3], 4)
                    landings.gust_cast(a, t, sel, origin, struct.unpack_from(">3f", body, 4))
                elif fold and entity_tpl.get(a) == KARAS:
                    gust = fold_gust_cast(records, record_index, a, walking_position(a, t),
                                          minion=is_unowned_lane_minion)
                    if gust is not None:
                        origin, slow = gust
                        landings.gust_cast(a, t, sel, origin, struct.unpack_from(">3f", body, 4),
                                           expected_slow=slow)
                ability_casts[a].append(t)
                if sel <= 5:
                    hero_last_slot_cast_t[(a, sel)] = t
                if sel <= 3:
                    hero_abc_cast_times[(a, sel)].append(t)
                if sel <= 2:
                    hero_all_abc_casts[a].append(t)
                    if sel <= 1:
                        hero_pt_ab_casts[a].append(t)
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
                        "op": "0x0416",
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
            burns.retire_pool(dead_id)
            if op == OP_DESTROY_ENTITY and dead_id not in hero_set:
                nonhero_death_times[dead_id].append(t)
        elif op in (OP_AUTO_MOVE, OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_ITEM_ACTIVATED) and len(body) >= 4:
            a = struct.unpack_from(">I", body, 0)[0]
            if op == OP_ACTOR_DEATH:
                destroyed_or_dead_entities.add(a)
                burns.retire_pool(a)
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
            if aral.enabled and df == SkaarfBurns.FAN_THE_FLAMES and aral.checkpoint != (ci, t):
                burns.observe_goop(records, record_index, hero_dead_since.get(src))
            if standard_blitz and op == OP_APPLY_BUFF_EXTENDED and df == SkaarfBurns.FAN_THE_FLAMES:
                burns.blitz_refresh(records, record_index, hero_dead_since.get(src))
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
            if op == OP_APPLY_BUFF_COMPACT and df in SkyeVolleys.ZONES.values() and zero_padded(body, 16):
                volleys.activate(src, tgt, df, t, struct.unpack_from(">e", body, 8)[0])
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
            if fold and not is_chunk_kf_buff and df == SkaarfBurns.FAN_THE_FLAMES:
                burns.observe_goop(records, record_index, hero_dead_since.get(src), fold=True)
            if not is_chunk_kf_buff and op == OP_APPLY_BUFF_COMPACT:
                piercing.marker(src, tgt, t, df)
            if (not is_chunk_kf_buff and op == OP_APPLY_BUFF_COMPACT
                    and df == FORWARD_BARRAGE_HIT and dur_b == FORWARD_BARRAGE_HIT_DURATION
                    and body[16:] in (b"", bytes(6))):
                previous = records[record_index - 1] if record_index else None
                barrage.contact(src, tgt, t, inst, previous, ci)
            if df == GRACE_GUARD_OMNI and src in turret_evidence.grace and not is_chunk_kf_buff:
                duration = struct.unpack_from(">e", body, 8)[0]
                if ((src == tgt and duration == 3.) or
                        (fold and src in turret_evidence.living_grace and src not in hero_dead_since
                         and src != tgt and tgt in hero_set and tgt not in turret_evidence.grace
                         and hero_meta[src]["team"] == hero_meta[tgt]["team"]
                         and turret_evidence.allied_guard(records, record_index, tgt, src, inst,
                                                          dyn_slot_to_actor, entity_tpl))):
                    guard = [t, t + duration]
                    turret_evidence.guards[tgt].append(guard)
                    turret_evidence.guard_instances[(tgt, inst)] = guard
                    if src != tgt:
                        turret_evidence.allied_guards[tgt].append((src, guard))
            if df == TONY_PERK_BARRIER:
                pending_tony_grants.pop(tgt, None)
            if fold and df == REFLEX_BLOCK and op == OP_APPLY_BUFF_COMPACT and tgt in hero_set:
                if loss := fold_reflex_loss(records, record_index, tgt):
                    verified_barrier_losses[tgt].append(loss)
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
            if src in hero_set and df == AdagioFires.BUFF_DEF and len(body) >= 10:
                adagio_fires.observe_buff(
                    src, tgt, df, struct.unpack_from(">e", body, 8)[0], t, hero_dead_since.get(src)
                )
            if (src in hero_set
                    and df in (SkaarfBurns.GOOP_IGNITED, SkaarfBurns.POOL_LIFETIME)
                    and len(body) >= 10):
                burns.observe_pool_buff(
                    tgt, src, entity_tpl.get(tgt), df,
                    struct.unpack_from(">e", body, 8)[0], t, hero_dead_since.get(src)
                )
                if fold and df == SkaarfBurns.POOL_LIFETIME and op == OP_APPLY_BUFF_COMPACT:
                    burns.fold_release(records, record_index, hero_dead_since.get(src))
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
                                                     + boot_passive_distance(a, lo, hi))):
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
                    walk_budget += boot_passive_distance(a, walk_start, t)
                    if not boost_extra:
                        extra = max(action_speed_distance(a, walk_start, t),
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
        elif op == OP_FIRE_PROJ and len(body) >= 17:
            proj_total += 1
            pid = struct.unpack_from(">I", body, 0)[0]
            opd = struct.unpack_from(">H", body, 12)[0]
            shooter = dyn_slot_to_actor.get(body[14])
            proj_target = dyn_slot_to_actor.get(body[16])
            mark_src_visual(shooter, t)
            proj_fire_t[pid] = t
            proj_opd_hist[opd] += 1
            if opd == PLACEHOLDER_PROJ_OPD:
                proj_opd14 += 1
            if shooter in hero_set:
                proj_owner_fire_t[pid] = (shooter, t)
                hero_040d_by_shooter[shooter].append((t, opd))
                if proj_target is not None:
                    hero_040d_fires.append((ci, t, shooter, proj_target, opd, record_index))
                    landings.home(pid, shooter, proj_target, t, opd)
                    hero_040d_times[(shooter, proj_target)].append(t)
                tm = hero_meta[shooter]["team"]
                if opd == PLACEHOLDER_PROJ_OPD:
                    team_proj_opd14[tm] += 1
                else:
                    team_proj_real[tm] += 1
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
        elif op == OP_FIRE_PT_PROJ and len(body) >= 28:
            proj_total += 1
            pid = struct.unpack_from(">I", body, 0)[0]
            opd = struct.unpack_from(">H", body, 24)[0]
            shooter = dyn_slot_to_actor.get(body[26])
            if hero_meta.get(shooter, {}).get("template") == WARHAWK_TEMPLATE:
                warhawk.fire(shooter, t, body)
            mark_src_visual(shooter, t)
            proj_fire_t[pid] = t
            proj_opd_hist[opd] += 1
            if opd == PLACEHOLDER_PROJ_OPD:
                proj_opd14 += 1
            if shooter in hero_set:
                proj_owner_fire_t[pid] = (shooter, t)
                tm = hero_meta[shooter]["team"]
                if opd == PLACEHOLDER_PROJ_OPD:
                    team_proj_opd14[tm] += 1
                else:
                    team_proj_real[tm] += 1
        elif op == OP_FIRE_DIR_PROJ and len(body) >= 44:
            proj_total += 1
            pid = struct.unpack_from(">I", body, 0)[0]
            opd = struct.unpack_from(">H", body, 40)[0]
            shooter = dyn_slot_to_actor.get(body[42])
            if (aral.enabled and entity_tpl.get(shooter) == ARAL_KESTREL and opd == GLIMMERSHOT_PROJECTILE
                    and aral.points.get(shooter) == (t, 0) and body[42] == body[43]
                    and zero_padded(body, 44)):
                x, _, z, dx, dz = struct.unpack_from(">5f", body, 8)
                if math.isclose(math.hypot(dx, dz), 1., abs_tol=1e-5):
                    aral.arrows[pid] = shooter, t, x, z, dx, dz
            piercing.fire(shooter, t, body)
            landings.sweep(shooter, t, body)
            if (aral.enabled or fold) and entity_tpl.get(shooter) == KARAS and opd == GUST:
                gust_ids.add(pid)
            if opd == FORWARD_BARRAGE_PROJECTILE:
                barrage.fire(shooter, pid, t)
            mark_src_visual(shooter, t)
            proj_fire_t[pid] = t
            proj_opd_hist[opd] += 1
            if opd == PLACEHOLDER_PROJ_OPD:
                proj_opd14 += 1
            if shooter in hero_set:
                proj_owner_fire_t[pid] = (shooter, t)
                tm = hero_meta[shooter]["team"]
                if opd == PLACEHOLDER_PROJ_OPD:
                    team_proj_opd14[tm] += 1
                else:
                    team_proj_real[tm] += 1
        elif op == OP_DETONATE_PROJ and len(body) >= 17:
            det_total += 1
            pid = struct.unpack_from(">I", body, 0)[0]
            barrage.detonate(pid, t, body[4:17])
            piercing.detonate(pid, t, body)
            landings.detonate(pid, t, body)
            warhawk.detonate(t, body)
            det_per_pid[pid] += 1
            ft = proj_fire_t.get(pid)
            if ft is not None and abs(t - ft) < 0.001:
                det_same_tick_0ms += 1
            if pid in proj_owner_fire_t:
                sh_det, ft_det = proj_owner_fire_t[pid]
                if pid not in gust_ids and is_prior_projectile(ft_det, t):
                    det_prior_proj_ticks.add((ci, round(t, 4), sh_det))
        elif op == OP_HEALTH_IMPACT and len(body) >= 16:
            tgt, src, val = struct.unpack_from(">IIf", body, 0)
            word = struct.unpack_from(">H", body, 12)[0]
            ty = body[14]
            impact_word_hist[word] += 1
            if val > 0.0:
                impact_pos_total += 1
                if val < 1.0 and not (aral.enabled and tgt in hero_set and (
                        record_index in sigil_heals or aral.paired_heal(records, record_index))):
                    impact_microheal_total += 1
                    if tgt == src:
                        impact_microheal_self += 1
                if tgt == src and val < 10.0:
                    impact_self_small_heal += 1
            elif val < 0.0:
                position = walking_position(tgt, t) if word == CRYSTAL_IMPACT_WORD and src in hero_set else None
                if (fold and entity_tpl.get(src) == ARAL_MALENE and src in hero_meta
                        and val <= -50.0 and (tgt not in hero_set or entity_tpl.get(tgt) == LEO_TEMPLATE)
                        and ribbon_landing(records, record_index, hero_meta[src]["slot"], entity_tpl,
                                           hero=tgt in hero_set)):
                    ribbon_landings.add((ci, round(t, 4), src, tgt))
                if (fold and entity_tpl.get(src) == MAGNUS and tgt in hero_sim
                        and hero_sim[tgt][2] <= tick_start(t) and binding_payment(records, record_index)):
                    landings.binding_mark(src, tgt, t, walking_position(tgt, tick_start(t)))
                if aral.enabled and entity_tpl.get(src) in (ARAL_KESTREL, ARAL_BARON):
                    aral.spell_contact(records, record_index, position)
                landings.hit(
                    src, tgt, t, word, ty, position,
                    (fold_gust_slow if fold else aral.gust_slow)(records, record_index)
                    if entity_tpl.get(src) == KARAS else None,
                )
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
                if fold and entity_tpl.get(src) == LORELAI_TEMPLATE and fields.fold_pool_tick(records, record_index):
                    fields.pool_hits.add((src, tgt, t))
                field_pulse = fields.contact(records, record_index)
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
                    if (standard_blitz and unbacked_channel and entity_tpl.get(src) == LORELAI_TEMPLATE):
                        field_pulse |= fields.repeated_pool_hit(records, record_index, blitz=True)
                    if ((no_vis_2s or (unbacked_channel and not (beam_hit or field_pulse)))
                            and not (standard_blitz and entity_tpl.get(src) == SAMUEL
                                     and blitz_dark_pulse(records, record_index))
                            and not (standard_blitz and word == BASIC_ATTACK_IMPACT_WORD and ty == 1
                                     and blitz_retaliation(records, record_index))):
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
            child_hit = (aral.enabled and val < 0 and (src in hero_dead_since or entity_tpl.get(src) == ARAL_VOX)
                         and aral.marked_hit(records, record_index, hero_dead_since.get(src)))
            if aral.enabled and entity_tpl.get(src) == ARAL_VOX:
                aral.shockwave_hit(records, record_index)
            if aral.enabled and src in hero_dead_since and entity_tpl.get(src) == LORELAI_TEMPLATE:
                child_hit |= fields.fish_pulse(body, t, hero_dead_since[src])
                if not child_hit and t - hero_dead_since[src] > DEAD_HERO_HIT_WINDOW:
                    child_hit = fields.repeated_pool_hit(records, record_index, death=hero_dead_since[src])
            burns.observe(src, tgt, t, body, hero_dead_since.get(src))
            if src in hero_dead_since and val < 0.0 and tgt != src:
                dt_d = t - hero_dead_since[src]
                if (dt_d > DEAD_HERO_HIT_WINDOW and not (ci in rise_scene_chunks and record_index in sigil_hits)
                        and not (ci in rise_scene_chunks and entity_tpl.get(src) == CELESTE and tgt in hero_set
                                 and (solar_spellfire(records, record_index, src, tgt, hero_dead_since[src])
                                      or solar_recall_hit(records, record_index, src, tgt, hero_dead_since[src])))
                        and not child_hit and not burns.lingers(src, tgt, t, body)
                        and not adagio_fires.lingers(src, tgt, t, body)
                        and not (aral.enabled and entity_tpl.get(src) == AdagioFires.TEMPLATE
                                 and entity_tpl.get(tgt) in BLITZ_LANE_TEMPLATES
                                 and adagio_fires.lane_burn(records, record_index, src, tgt, hero_dead_since[src]))
                        and not volleys.lingers(src, t, body)
                        and not ((fold or standard_blitz) and volleys.spellfire_tail(
                            records, record_index, src, tgt, hero_dead_since[src], blitz=standard_blitz))):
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
            seg_ms_eff += boot_passive_distance(a, walk_t0, t1) / walk_dt
            sprint = aral.sprint_distance(a, walk_t0, t1)
            seg_ms_eff += max(sprint, aral.action_distance(a, walk_t0, t1)) / walk_dt
            seg_ms_eff += action_speed_distance(a, walk_t0, t1) / walk_dt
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
    hero_rapid_042e_max_hero_actor: Optional[int] = None
    hero_rapid_042e_max_hero_pm = 0.0
    for a_r, cnt_r in hero_rapid_042e_by_actor.items():
        pm_r = cnt_r / duration_min
        if pm_r > hero_rapid_042e_max_hero_pm:
            hero_rapid_042e_max_hero_pm = pm_r
            hero_rapid_042e_max_hero_actor = a_r

    minion_03f9_per_min = minion_03f9_total / duration_min
    minion_0409_per_min = minion_0409_total / duration_min
    minion_03fb_per_min = minion_03fb_total / duration_min
    hero_0401_per_min = hero_0401_total / duration_min
    jungle_0478_per_min = jungle_0478_total / duration_min
    jungle_0478_dup_per_min = jungle_0478_dup_total / duration_min

    hero_rev_180_max_actor: Optional[int] = None
    hero_rev_180_max_pm = 0.0
    for a_r in hero_actors:
        pm_r = hero_rev_180_by_actor.get(a_r, 0) / duration_min
        if pm_r > hero_rev_180_max_pm:
            hero_rev_180_max_pm = pm_r
            hero_rev_180_max_actor = a_r

    hero_042e_err1_max_actor: Optional[int] = None
    hero_042e_err1_max_pm = 0.0
    for a_e in hero_actors:
        pm_e = hero_042e_err1_by_actor.get(a_e, 0) / duration_min
        if pm_e > hero_042e_err1_max_pm:
            hero_042e_err1_max_pm = pm_e
            hero_042e_err1_max_actor = a_e

    hero_f9fb_stutter_max_actor: Optional[int] = None
    hero_f9fb_stutter_max_pm = 0.0
    for a_s in hero_actors:
        pm_s = hero_f9fb_stutter_by_actor.get(a_s, 0) / duration_min
        if pm_s > hero_f9fb_stutter_max_pm:
            hero_f9fb_stutter_max_pm = pm_s
            hero_f9fb_stutter_max_actor = a_s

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
            if (absorbed is None and source_kind == "manifest:standard_bots_solo"
                    and entity_tpl.get(turret_a) in (FOLD_OUTER_TURRET, FOLD_BASE_TURRET)
                    and entity_tpl.get(hero_a) == JouleBeam.TEMPLATE):
                absorbed = turret_evidence.plated_opener(
                    records, entity_tpl[turret_a], turret_a, hero_a, b, shots, all_t_hits, resets,
                    hero_death_times[hero_a]
                )
            if absorbed and not absorbed.already_capped:
                first_d = absorbed.equivalent_opener or absorbed.damage
            armored_opener = None
            if (absorbed is None and fold and entity_tpl.get(turret_a) == FOLD_VAIN_TURRET
                    and entity_tpl.get(hero_a) == JouleBeam.TEMPLATE):
                armored_opener = turret_evidence.plated_guard_switch(
                    turret_a, hero_a, b, shots, all_t_hits, resets, entity_tpl
                )
                if armored_opener is not None:
                    first_d = armored_opener
            if (absorbed is None and standard_blitz and entity_tpl.get(turret_a) == BLITZ_TURRET):
                armored_opener = turret_evidence.blitz_return_fire(
                    turret_a, hero_a, b, shots, all_t_hits, resets, hero_barriers
                )
                if armored_opener is None:
                    armored_opener = turret_evidence.blitz_shield_switch(
                        turret_a, hero_a, b, shots, all_t_hits, resets
                    )
                if armored_opener is not None:
                    first_d = armored_opener
            if (absorbed is None and source_kind == "manifest:standard_bots_solo"
                    and entity_tpl.get(turret_a) == FOLD_BASE_TURRET
                    and entity_tpl.get(hero_a) in (GRUMPJAW_TEMPLATE, GRACE_TEMPLATE)):
                args = turret_a, hero_a, b, shots, all_t_hits, resets, hero_barriers
                if entity_tpl[hero_a] == GRACE_TEMPLATE:
                    armored_opener = turret_evidence.tracer_switch(records, hero_meta, *args)
                else:
                    armored_opener = turret_evidence.armored_switch(*args)
                if armored_opener is not None:
                    # Compare the capped shot to the shielded opener at
                    # the new target's defenses, keeping the burst in scope.
                    first_d = armored_opener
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
            elif armored_opener is not None:
                entry.update(shielded_opener=round(armored_opener, 3))
            elif ratio_b < 1.4:
                if source_kind == "manifest:standard_bots_solo":
                    opener = turret_evidence.shielded_switch(
                        turret_a, hero_a, b, shots, all_t_hits, resets, hero_barriers
                    )
                    if opener is not None:
                        entry.update(shielded_opener=round(opener, 3))
                        turret_shielded_bursts.append(entry)
                        return
                peak = turret_evidence.guarded_peak(
                    turret_a, hero_a, b, shots, all_t_hits, resets, hero_barriers
                )
                if (peak is None and fold and entity_tpl.get(turret_a) == FOLD_MIDDLE_TURRET
                        and entity_tpl.get(hero_a) == JouleBeam.TEMPLATE):
                    peak = turret_evidence.plated_lethal_peak(
                        records, turret_a, hero_a, b, shots, all_t_hits, resets
                    )
                if (peak is None and source_kind == "manifest:5v5_bots_solo"
                        and hero_meta[hero_a]["template"] == CATHERINE_TEMPLATE):
                    peak = turret_evidence.stormguard_peak(
                        records, turret_a, hero_a, b, shots, all_t_hits, resets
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
    for ci_p, tp, sh, tg, cur_opd, fire_index in hero_040d_fires:
        tkey = round(tp, 4)
        key = (ci_p, tkey, sh, tg)
        if key in seen_premature_keys or key not in aa_0415_ticks:
            continue
        bonuses = impact_000a_by_tick.get(key)
        if not bonuses:
            continue
        if (ci_p, tkey, sh) in det_prior_proj_ticks:
            continue
        if (sh, tg, tp) in aral.resonance:
            continue
        if len(bonuses) == 1 and cur_opd == MALENE_LIGHT_BASIC and key in ribbon_landings:
            continue
        if (len(bonuses) == 1 and cur_opd == MALENE_LIGHT_BASIC and bonuses[0][1] == 1
                and moving_tendril(piercing, sh, tg, tp, bonuses[0][0], travel_steps.get((ci_p, tg, tp)))):
            continue
        if len(bonuses) == 1 and ((sh, tg, tp) in aral.ion_hits or (sh, tg, tp) in aral.arrow_hits
                                  or (sh, tg, tp) in aral.shock_hits
                                  or (sh, tg, tp) in fields.stakes or (sh, tg, tp) in fields.pool_hits
                                  or (sh, tg, tp) in aral.ribbon_hits):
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
        # A single non-empowered Samuel bolt cannot account for a second
        # crystal payment on the same victim.
        single_bolt = ((source_kind == "manifest:5v5_bots_solo" or fold)
                       and entity_tpl[sh] == SAMUEL and cur_opd == SAMUEL_BASIC)
        # One fourth blade cannot explain a second payment or be substituted
        # with a repeated ordinary pulse from the same channel.
        dust = (tg in hero_set and cur_opd in KARAS_BASICS
                and (ci_p, sh, simulation_tick(tp)) in dust_contacts)
        if len(bonuses) >= 2 and not (dust or single_bolt
                                     or ((aral.enabled or fold) and hero_meta[sh]["template"] == KARAS)):
            continue
        if (
            any(0.30 <= tp - ct <= 4.0 for ct in hero_pt_ab_casts.get(sh, ()))
            and any(0.25 <= tp - zt <= 5.0 for zt in hero_child_or_zone_t.get(sh, ()))
        ):
            continue
        bonus_v0 = bonuses[0][0]
        if not dust and any(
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
        if (not has_intervening_fire and not piercing.confirms(sh, tg, tp, *bonuses[0])
                and not (len(bonuses) == 1 and landings.confirms(sh, tg, tp, cur_opd, bonuses[0][1]))):
            if len(bonuses) == 1 and bonuses[0][1] == 1:
                if dust and blitz_dust_burst(records, fire_index, sh, tg, tf_first):
                    continue
                if (source_kind == "manifest:5v5_bots_solo" and entity_tpl[sh] == ARAL_KESTREL
                        and cur_opd == KESTREL_BASIC and entity_tpl.get(tg) == SAMUEL
                        and rise_glimmershot(records, fire_index, sh, tg, bonuses[0][0], tf_first, entity_tpl)):
                    continue
                if (source_kind == "manifest:5v5_bots_solo" and entity_tpl[sh] == SAW_TEMPLATE
                        and tg in hero_set and cur_opd == 101
                        and rise_mad_cannon(records, fire_index, sh, tg, bonuses[0][0], tf_first)):
                    continue
                if (fold and entity_tpl[sh] == ARAL_BARON and entity_tpl.get(tg) == TANK_MINION
                        and fold_ion_impact(records, fire_index, sh, tg, bonuses[0][0], tf_first)):
                    continue
                if (fold and entity_tpl[sh] == CELESTE and tg in hero_set
                        and fold_supernova(records, fire_index, sh, tg, bonuses[0][0], tf_first)):
                    continue
                if (standard_blitz and entity_tpl[sh] == SkaarfBurns.TEMPLATE and tg in hero_set
                        and SkaarfBurns.blitz_ignition(records, fire_index, sh, tg, bonuses[0][0], tf_first)):
                    continue
                if (standard_blitz and entity_tpl[sh] == SAMUEL and cur_opd == SAMUEL_BASIC
                        and entity_tpl.get(tg) == TANK_MINION
                        and blitz_second_wand(records, fire_index, sh, tg, bonuses[0][0], tf_first)):
                    continue
                if (single_bolt and fold and entity_tpl.get(tg) == TANK_MINION
                        and fold_empowered_bolt(records, fire_index, sh, tg, bonuses[0][0], tf_first)):
                    continue
                if (single_bolt and entity_tpl.get(tg) == (288 if fold else 336)
                        and second_wand_lane_hit(records, fire_index, sh, tg, bonuses[0][0], tf_first, entity_tpl[tg])):
                    continue
                if (single_bolt and fold and tg in hero_set
                        and (fold_split_wands(records, fire_index, sh, tg, bonuses[0][0], tf_first)
                             or fold_overdrive_wands(records, fire_index, sh, tg, bonuses[0][0], tf_first))):
                    continue
                if (fold and entity_tpl.get(tg) == HF_CAPTURED_KRAKEN and entity_tpl[sh] == ARAL_MALENE
                        and cur_opd == MALENE_LIGHT_BASIC
                        and kraken_tendril(records, fire_index, sh, tg, bonuses[0][0], tf_first, piercing)):
                    continue
                if (source_kind == "manifest:5v5_bots_solo" and entity_tpl[sh] == ARAL_MALENE
                        and entity_tpl.get(tg) == ARAL_RONA and cur_opd == MALENE_LIGHT_BASIC
                        and rise_tendril_crossing(records, fire_index, sh, tg, bonuses[0][0], tf_first, piercing)):
                    continue
                if (single_bolt and fold and entity_tpl.get(tg) == MIHO_TEMPLATE
                        and (fold_second_bolt(records, fire_index, sh, tg, bonuses[0][0], tf_first)
                             or fold_miho_volley(records, fire_index, sh, tg, bonuses[0][0], tf_first))):
                    continue
                if (single_bolt and not fold and tg in hero_set
                        and oblivion_release(records, fire_index, sh, tg, bonuses[0][0], tf_first)):
                    continue
                if (single_bolt and not fold and tg in hero_set
                        and samuel_first_bolt(records, fire_index, sh, tg, hero_meta[sh]["slot"],
                                              bonuses[0][0], entity_tpl[tg],
                                              landings.positions.get((tg, simulation_tick(tp))))):
                    continue
                if (standard_blitz and entity_tpl[sh] == KARAS and tg in hero_set and cur_opd in KARAS_BASICS
                        and blitz_gust_crossing(records, fire_index, sh, tg, bonuses[0][0], tf_first, entity_tpl)):
                    continue
                if (entity_tpl[sh] == KARAS and cur_opd in KARAS_BASICS
                        and ((fold and entity_tpl.get(tg) in (SAW_TEMPLATE, HF_JUNGLE_KRAKEN))
                             or (aral.enabled and entity_tpl.get(tg) == VIOLA_TEMPLATE))
                        and crossing_gust(records, fire_index, sh, tg, entity_tpl[tg], bonuses[0][0],
                                          tf_first, landings)):
                    continue
                if (fold and entity_tpl[sh] == KARAS and tg in hero_set and cur_opd in KARAS_BASICS
                        and (fold_hero_gust_hit(records, fire_index, sh, tg, bonuses[0][0], landings, tf_first)
                             or entity_tpl.get(tg) == PHINN_TEMPLATE and len(bonuses) == 1
                             and phinn_gust(records, fire_index, sh, tg, bonuses[0][0], tf_first))):
                    continue
                if (fold and entity_tpl[sh] == KARAS and entity_tpl.get(tg) == HF_CAPTURED_KRAKEN
                        and cur_opd in KARAS_BASICS and kraken_gust_hit(
                            records, fire_index, sh, tg, bonuses[0][0], entity_tpl, landings, tf_first)):
                    continue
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

    mv = result["metrics"]["movement"]
    if mv["top_fast_segments"]:
        print("  Top fast normal-walk segments (>+10%):")
        for s in mv["top_fast_segments"][:4]:
            print(
                f"    a={s['actor']}({s['hero']}) t={s['t0']}->{s['t1']} ({s['dt']}s) "
                f"d={s['dist']}u obs={s['obs_speed']} vs decl={s['decl_ms']} ({s['ratio']}x, {s['excess_pct']:+.1f}%)"
            )
    if mv["corr_042e_aral_reveals"]:
        print(
            f"  ARAL first visible positions after hidden pads {mv['corr_042e_aral_reveals']}, "
            f"including {mv['corr_042e_aral_reveal_jumps']} apparent jumps"
        )
        for j in mv["sample_aral_reveal_jumps"][:4]:
            print(f"    a={j['actor']}({j['hero']}) t={j['t']} {j['from']}->{j['to']} d={j['dist']}u")
    if mv["top_corr_jumps"]:
        print("  Top unexplained >5u 0x042E jumps:")
        for j in mv["top_corr_jumps"][:4]:
            print(
                f"    a={j['actor']}({j['hero']}) t={j['t']} dt={j['dt']}s {j['prev_src']}->042E "
                f"{j['from']}->{j['to']} d={j['dist']}u (budget={j['walk_budget']}u)"
            )
    if (
        mv["sample_hero_042e_err1"]
        and not result["checks"]["hero_no_oscillation_or_large_042e_drift"]["pass"]
    ):
        print("  Sample hero 0x042E client-interpolated drift (err > 1.0u):")
        for e in mv["sample_hero_042e_err1"][:5]:
            print(
                f"    t={e['t']}s a={e['actor']}({e['hero']}) pred={e['pred']} -> corr={e['corr']} err={e['err']}u"
            )
    if (
        mv["sample_spurious_stop_0409"]
        and not result["checks"]["hero_no_spurious_stop_0409_blink"]["pass"]
    ):
        print("  Sample spurious stop-0x0409 blinks:")
        for sp in mv["sample_spurious_stop_0409"][:5]:
            print(
                f"    t={sp['t']}s a={sp['actor']}({sp['hero']}) pos={sp['pos']} pred_err={sp['pred_err']}u"
            )
    rs = result["metrics"]["respawn"]
    if rs["unmatched_deaths"]:
        print("  Unmatched hero deaths (missing 0x0432):")
        for u in rs["unmatched_deaths"][:6]:
            print(
                f"    a={u['actor']}({u['hero']},t{u['team']}) died@{u['t_death']}s acted_while_dead={u['acted_while_dead']}"
            )
    if rs["orphan_respawns_0432"]:
        print("  Unpaired hero 0x0432 respawns (missing prior 0x0430):")
        for o in rs["orphan_respawns_0432"][:6]:
            print(
                f"    chunk={o['chunk']} t={o['t']}s a={o['actor']}({o['hero']},t{o['team']})"
            )
    cb = result["metrics"]["combat"]
    if cb["rapid_recast_loops"]:
        print("  Rapid ability recast loops:")
        for lp in cb["rapid_recast_loops"][:6]:
            print(
                f"    a={lp['actor']}({lp['hero']}) sel={lp['selector']} "
                f"consec_250ms={lp['max_consecutive_250ms']} max_in_3s={lp['max_in_3s']} total={lp['total_casts']}"
            )
    if cb["cancel_043c_loops"]:
        print("  Hero 0x043C cast-cancel loops:")
        for cl in cb["cancel_043c_loops"][:6]:
            print(
                f"    a={cl['actor']}({cl['hero']}) slot={cl['slot']} "
                f"max_in_3s={cl['max_in_3s']} paired_cancels={cl['total_paired_cancels']} ({cl['per_min']}/min)"
            )
    if cb["sample_premature_0ms_ranged_bonus"]:
        print("  Sample premature 0ms ranged bonus bursts:")
        for p in cb["sample_premature_0ms_ranged_bonus"][:6]:
            print(
                f"    t={p['t']}s {p['shooter']}({p['hero']})->tgt={p['target']} "
                f"bonus={p['bonus_val']} (ty={p['bonus_ty']}) followup_0005=+{p['followup_dt_ms']}ms"
            )
    if cb["sample_orphan_player_hits"] and not result["checks"]["no_orphan_player_damage"]["pass"]:
        print(f"  Sample orphan hits on player {cb['player_actor']}:")
        for o in cb["sample_orphan_player_hits"][:6]:
            print(
                f"    t={o['t']}s src={o['src']}({o['hero']}) val={o['val']} ({o['word']}) "
                f"dt_vis={o['dt_vis']}s hits_since_vis={o['hits_since_vis']} reason={o['reason']}"
            )
    if cb["turret_unramped_bursts"]:
        print("  Unramped >=3-hit turret bursts on heroes (ratio < 1.4x):")
        for tb in cb["turret_unramped_bursts"][:6]:
            print(
                f"    t={tb['t0']}s turret={tb['turret']}(tpl={tb['turret_tpl']})->hero={tb['hero']}({tb['hero_name']}) "
                f"hits={tb['hits']} first={tb['first_dmg']} max={tb['max_dmg']} ({tb['ratio']}x)"
            )
    if cb["hero_spawn_bad_items"]:
        print("  Malformed 0x03F3 embedded item slots:")
        for bi in cb["hero_spawn_bad_items"][:6]:
            print(f"    t={bi['t']}s actor={bi['actor']} {bi['reason']}")
    if cb["child_pet_zero_skin"]:
        print("  Combat-child/pet 0x03F2 with EMPTY_SKIN (skin_hash==0):")
        for zs in cb["child_pet_zero_skin"][:6]:
            print(f"    t={zs['t']}s actor={zs['actor']} tpl={zs['template']} owner={zs['owner']}")
    if cb["child_only_buff_on_hero"]:
        print("  Child-only crash buffs applied to heroes:")
        for bo in cb["child_only_buff_on_hero"][:6]:
            print(f"    t={bo['t']}s tgt={bo['target']}({bo['hero']}) src={bo['source']} def={bo['def']}")
    if cb["churn_chain_invalid_src"]:
        print("  Invalid Churnwalker chain (775/777) sources:")
        for cs in cb["churn_chain_invalid_src"][:6]:
            print(f"    t={cs['t']}s tgt={cs['target']} src={cs['source']} def={cs['def']}")
    if cb["leaked_combat_children"]:
        print("  Combat children with no witnessed end or restored after expiry:")
        for lc in cb["leaked_combat_children"][:6]:
            print(f"    a={lc['actor']} tpl={lc['template']} chunks={lc['first_ci']}..{lc['last_ci']}")
    if cb["leaked_pv_inf_buffs"]:
        print("  Accumulated uncancelled persistent visual infinite buffs:")
        for lb in cb["leaked_pv_inf_buffs"][:6]:
            print(f"    a={lb['actor']}({lb['hero']}) def={lb['def']} uncancelled={lb['uncancelled_count']}")
    vfx = result["metrics"]["vfx"]
    if vfx["pfx_0419_top_hashes"]:
        top_pfx = ", ".join(f"{h['hash']}:{h['count']}" for h in vfx["pfx_0419_top_hashes"][:6])
        print(f"  Top 0x0419 hashes: {top_pfx}")
    print(
        f"  Aux diagnostics: 0x041E word=0x0005 {cb['impact_word_0005_pct']}% ({cb['impact_word_distinct']} distinct) | "
        f"0x048A={cb['init_cooldown_048a']} | 0x043C={cb['cancel_ability_043c']} | "
        f"0x03F3 w/items={cb['hero_spawn_with_items']}/{cb['hero_spawn_total']}"
    )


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

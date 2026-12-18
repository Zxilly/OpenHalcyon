#!/usr/bin/env python3
"""Read-only VGR wire-contract verifier for OpenHalcyon & official Vainglory replays.

Validates seven protocol contract pillars against any replay directory (self-hosted
`replay_manifest.json` + `seat-0-*` complete chunks, official `.vgr` chunk directory,
or a single `.vgr` file):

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
   - Zero `0x0415`/`0x0416` casts (>0.2s) or `0x041E` damage (>4.0s) from dead heroes.

4. Combat Causal Ordering & Damage Visibility:
   - Hero `0x041E HealthImpact` (damage) timing relative to caster's `0x0415`/`0x0416`:
     same-tick-before-cast count, same-tick 0ms ratio, delayed hit median (ms).
   - `0x0410 DetonateProjectile`: same-tick 0ms fire-and-detonate count and
     multi-detonated projectile IDs.
   - Crystal damage `word=0x000A` uses official `ty=1` (`ty=0` share `<= 5.0%`).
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
   - Turret damage ramping: fresh `>= 3`-hit turret bursts on a hero (`<= 5.0s` gap, reset on
     non-hero target switch) ramp to `max >= 1.4 * first` (official `1.00x -> 1.625x -> 2.250x`).
   - Jungle minimap spawn phase (`0x0478`): `<= 10.0/min` total and `<= 2.0/min` consecutive
     same-phase repeats (`dt > 0.5s`; official emits only on real phase changes, `0` keyframe repeats).
   - `0x03F3` embedded items: valid `item_count <= 10`, non-zero ids/handles/stacks, unique
     handles per packet, and mid/late (`t > 60s`) keyframes carry items when `0x043D` occurred.
   - `0x03F2` combat-child/pet skins: zero `skin_hash == 0` (`EMPTY_SKIN`) on `CombatChildTemplate`s.
   - Crash-buff & cleanup safety: zero child-only buffs (e.g. `def=712`) on heroes,
     Churnwalker chains (`def=775/777`) always reference a valid non-zero hero `source`,
     expired `0x03F2` combat children emit `0x040B DestroyEntity` cleanup, and infinite-duration
     persistent visual/form/shield buffs do not accumulate uncancelled instances.
"""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from functools import cache
import json
import math
from pathlib import Path
import struct
from typing import Dict, List, NamedTuple, Optional, Sequence, Tuple

from rise_entities import (
    NEUTRAL_DRAGON_SPAWN_S,
    RISE_BASE_SHOPS, RISE_RIVER_OPEN_S, RISE_RIVER_SHOPS, RISE_STATIC_ACTORS, spawn_problem,
)


OP_ENTITY_SPAWN = 0x03F2
OP_HERO_SPAWN = 0x03F3
OP_MOVE_TO = 0x03F8
OP_SRV_MOVE = 0x03F9
OP_MOVE_AND_FACE = 0x03FA
OP_STOP_ACTOR = 0x03FB
OP_FACE_DIR = 0x0401
OP_AUTO_MOVE = 0x0403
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
OP_ACTOR_RESPAWN = 0x0432
OP_RESPAWN_TIMER = 0x0433
OP_LEVEL_UP = 0x0434
OP_CANCEL_ABILITY = 0x043C
OP_ITEM_GRANT = 0x043D
OP_APPLY_BUFF_COMPACT = 0x043E
OP_APPLY_BUFF_EXTENDED = 0x043F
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
SINGLE_STACK_EXTRAS = struct.pack(">H4I", 1, 0, 0, 0, 0)
TURRET_TEMPLATES = {299, 300, 301, 339, 340, 341, 369, 370, 371, 372}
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
GRACE_TEMPLATE = 406
GRACE_GUARD_OMNI = 923
GRACE_PASSIVE_REDUCTION = 0.08
GRACE_GUARD_REDUCTION = 0.4
TONY_TEMPLATE = 397
HERO_BARRIER_OFFSET = 338
TONY_PERK_BARRIER = 858
HERO_BARRIER = 347
MINION_TEMPLATES = {286, 287, 288, 289, 290, 318, 335, 336, 337, 338, 364, 365, 366, 367, 368}
# All `CombatChildTemplate` IDs (including Petal 247/248, Fortress 284, Ishtar 923)
# that must never spawn with `skin_hash == 0` (Android `0xc567f0` EMPTY_SKIN crash).
COMBAT_CHILD_AND_PET_TEMPLATES = {
    247, 248, 262, 263, 264, 270, 271, 272, 277, 278, 283, 284,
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
BOOT_SPRINT_BUFF_DEFS = {278, 279, 280, 281, 282}
# Client-local ActionSpeedBoost buffs that do not mutate StatBlock[18] (generic speed 55,
# 5v5 river/lane boost 187, Skye target-lock 606).
LOCAL_ACTION_SPEED_BUFF_DEFS = {55, 187, 606}
ARDAN_TEMPLATE = 257
VANGUARD_BARRIER = 518
VANGUARD_SPEED = 519
WEAPON_POWER = 4
TURRET_WINDUP_TICKS = 4
SPEED_BUFF_DEFS = {21, 55, 187, 253, 254, 256, 278, 279, 280, 281, 282, 606}
NON_HERO_HIGH_BUFF_DEFS = {1062}
# Official server uses 0x0441 for stack-refresh passives (Alpha 689/690, Krul 373/474,
# SAW 445, Fortress 557, Blackfeather 641, Miho 1240) and 0x0446 strictly for
# timeout-callback buffs (Withdraw 25, Reflex/Crucible 268, Kestrel Stealth 676,
# Baptiste Perk Empowered 936).
OFFICIAL_STACK_REFRESH_BUFF_DEFS = {373, 445, 474, 557, 641, 689, 690, 1240}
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


class BlitzBoosts:
    """Local action speeds omitted from StatBlock[18] in Standard Blitz."""

    MATCH_START = 254
    DURATION = 20.0
    INITIAL_SPEED = 2.45
    SPRINT = {278: 2.0, 279: 2.0, 280: 2.0, 281: 3.0, 282: 3.0}

    def __init__(self):
        self.active = {}

    def apply(self, instance, definition, now, duration):
        if not math.isfinite(duration) or duration <= 0:
            self.active.pop(instance, None)
            return
        end = now + duration
        if definition == self.MATCH_START:
            end = min(end, now + self.DURATION)
            # A repeated declaration at a chunk boundary cannot restart decay.
            if instance in self.active and self.active[instance][0] == definition:
                end = min(end, self.active[instance][1])
        elif definition not in self.SPRINT:
            return
        self.active[instance] = definition, end

    def distance(self, start, end):
        """Integrate the strongest local boost until each deadline or crossover."""
        windows = [(d, t) for d, t in self.active.values() if t > start]
        if not windows or end <= start:
            return 0.0
        stage_end = max((t for d, t in windows if d == self.MATCH_START), default=start)
        slope = self.INITIAL_SPEED / self.DURATION
        result = 0.0
        for stop in sorted({min(t, end) for _, t in windows}):
            sprint = max(
                (self.SPRINT.get(d, 0.0) for d, t in windows if t > start), default=0.0
            )
            switch = max(start, min(stop, stage_end - sprint / slope))
            result += slope * (stage_end - (switch + start) / 2) * (switch - start)
            result += sprint * (stop - switch)
            start = stop
        return result


def resolve_vgr_files(target: Path, include_partial: bool = False) -> Tuple[str, List[Path]]:
    """Resolve ordered `.vgr` chunk paths from a self-hosted replay dir, official dir, or file."""
    if target.is_file():
        return ("single-file", [target])
    if not target.is_dir():
        raise FileNotFoundError(f"Replay path not found: {target}")

    manifest_path = target / "replay_manifest.json"
    if manifest_path.is_file():
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        entries = [
            entry for entry in manifest.get("chunks", [])
            if include_partial or entry.get("complete", False)
        ]
        seat_dirs = sorted(p for p in target.glob("seat-0-*") if p.is_dir())
        if not seat_dirs:
            seat_dirs = sorted(p for p in target.glob("seat-*") if p.is_dir())
        # Support passing a single `seat-0-k-*` directory directly (it may also contain its own manifest).
        candidate_dirs = seat_dirs if seat_dirs else [target]
        best_dir = candidate_dirs[0]
        best_hits = -1
        for sd in candidate_dirs:
            hits = sum(1 for e in entries if (sd / e["file_name"]).is_file())
            if hits > best_hits or (hits == best_hits and sd > best_dir):
                best_hits = hits
                best_dir = sd
        chunks = [
            best_dir / entry["file_name"]
            for entry in entries
            if (best_dir / entry["file_name"]).is_file()
        ]
        if not chunks and len(candidate_dirs) > 1:
            for entry in entries:
                for sd in reversed(candidate_dirs):
                    p = sd / entry["file_name"]
                    if p.is_file():
                        chunks.append(p)
                        break
        if not chunks:
            raise FileNotFoundError(f"No matching chunk files found via {manifest_path}")
        return (f"manifest:{manifest.get('queue', 'unknown')}", chunks)

    # Check direct `.vgr` files or `candidate/` subdirectory
    search_dir = target
    direct_vgr = [
        p for p in search_dir.iterdir()
        if p.is_file() and p.name.endswith(".vgr") and p.name != "header.vgr"
    ]
    if not direct_vgr and (target / "candidate").is_dir():
        search_dir = target / "candidate"
        direct_vgr = [
            p for p in search_dir.iterdir()
            if p.is_file() and p.name.endswith(".vgr") and p.name != "header.vgr"
        ]
    if not direct_vgr:
        for sub in sorted(p for p in target.iterdir() if p.is_dir()):
            sub_vgr = [
                p for p in sub.iterdir()
                if p.is_file() and p.name.endswith(".vgr") and p.name != "header.vgr"
            ]
            if sub_vgr:
                direct_vgr = sub_vgr
                break

    if not direct_vgr:
        raise FileNotFoundError(f"No `.vgr` chunk files found under {target}")

    def sort_key(p: Path) -> Tuple[int, int, str]:
        parts = p.name.split(".")
        if len(parts) >= 3 and parts[-2].isdigit():
            return (0, int(parts[-2]), p.name)
        if p.stem.isdigit():
            return (0, int(p.stem), p.name)
        return (1, 0, p.name)

    direct_vgr.sort(key=sort_key)
    return ("raw-vgr", direct_vgr)


def read_all_records(files: Sequence[Path]) -> List[Tuple[int, float, int, bytes]]:
    records: List[Tuple[int, float, int, bytes]] = []
    for ci, path in enumerate(files):
        raw = path.read_bytes()
        pos = 0
        end = len(raw)
        while pos + 8 <= end:
            t_sec, length = struct.unpack_from(">fI", raw, pos)
            pos += 8
            if length < 2 or pos + length > end:
                break
            opcode = struct.unpack_from(">H", raw, pos)[0]
            body = raw[pos + 2:pos + length]
            pos += length
            records.append((ci, t_sec, opcode, body))
    return records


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


class TurretEvidence:
    """Check consecutive launches independently from the gaps between HP impacts."""

    def __init__(self):
        self.armor = defaultdict(list)
        self.grace = set()
        self.guards = defaultdict(list)
        self.guard_instances = {}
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

    def switched_opener(self, target, t, loss, hero, burst):
        # Convert a fully absorbed shot to the *next* victim's defenses.
        # A first HP hit at stack 1 and two later HP hits at the cap must
        # independently reproduce the observed shield loss.
        start = burst[0][0]
        armor = self.armor_at(target, t)
        if armor is None or target in self.grace or len(burst) < 3:
            return None
        raw = loss * (100 + armor) / 100
        first = None
        for (when, damage), scale in zip(burst, (1.625, 2.25, 2.25)):
            defense = self.armor_at(hero, when)
            if defense is None:
                return None
            reduction = 0.0
            if hero in self.grace:
                reduction = GRACE_PASSIVE_REDUCTION
                if any(left <= when < right for left, right in self.guards[hero]):
                    reduction += GRACE_GUARD_REDUCTION
            baseline = raw * (1 - reduction) * 100 / (100 + defense)
            if not math.isclose(damage, baseline * scale, abs_tol=0.001):
                return None
            if when == start:
                first = baseline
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
        if target != hero:
            equivalent = evidence.switched_opener(target, t, loss, hero, burst)
            if equivalent is not None:
                releases = [shot for shot in shots if first_t < shot[0] <= burst[2][0]]
                if (len(releases) == 2 and len({pid, current_pid, *(r[1] for r in releases)}) == 4
                        and all(r[2] == hero and 0 < when - r[0] <= 1.0
                                for r, (when, _) in zip(releases, burst[1:]))
                        and first_t < releases[0][0] < second_t < releases[1][0]
                        and not any(current <= reset <= releases[1][0] for reset in resets)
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
    """Allow ordinary redirects only after the single credited window ends."""
    pt, px, pz = checkpoint
    start, _, x, z = orders[0]
    first = simulation_tick(start)
    if first is None or start != pt:
        return False
    dx, dz = x - px, z - pz
    length = math.hypot(dx, dz)
    previous = first
    for t, op, tx, tz in orders[1:]:
        tick = simulation_tick(t)
        if (tick is None or tick <= previous or tick - first < RISE_HOMEGUARD_SECONDS * REPLAY_TICK_HZ
                or op != OP_MOVE_TO or not math.isfinite(tx + tz) or inside_rise_spawn(team, tx, tz)):
            return False
        # A destination outside the spawn can still turn the walker back.
        # Its projection along the original ray must be ahead even if the
        # hero kept the full bonus for every step up to this command.
        farthest = (tick - first) * (speed + RISE_HOMEGUARD_BONUS) / REPLAY_TICK_HZ
        if (tx - px) * dx + (tz - pz) * dz <= farthest * length:
            return False
        previous = tick
    return True


def rise_homeguard_distance(records, index, actor, team, checkpoint, recall, moves, definitions,
                             speed, speed_timeline):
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
    if len(orders) > 1 and not rise_outbound_orders(team, checkpoint, orders, speed):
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
        return (previous is not None and math.isclose(previous, speed, abs_tol=1e-5)
                and rise_spawn_segment(team, (recall, tx, tz), checkpoint, orders[0], departure, speed))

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
            # A flat speed gain at the fountain precedes the measured walk.
            # A change at or after launch would invalidate the constant speed.
            if not (len(departures) == 1 and recall < t < departures[0][0]
                    and body[13:15] == b"\x01\x00" and struct.unpack_from(">f", body, 8)[0] > 0):
                return 0.0
        if op == OP_STOP_ACTOR and recall < t < pt:
            if walk_heal and len(body) >= 17 and body[16] == 0:
                sx, _, sz = struct.unpack_from(">3f", body, 4)
                confirmed = rise_spawn_walk(team, (t, sx, sz), checkpoint, orders[0], moves, speed)
            break
        if t != recall or t >= pt:
            continue
        if op == OP_ACTOR_RESPAWN and len(body) in (16, 22) and not any(body[16:]):
            tx, _, tz = struct.unpack_from(">3f", body, 4)
            confirmed = resumed_departure(tx, tz)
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
FORWARD_BARRAGE_PROJECTILE = 110
FORWARD_BARRAGE_DURATION_S = 3.0
FORWARD_BARRAGE_HIT = 608
FORWARD_BARRAGE_HIT_DURATION = 0x3266  # truncated binary16 0.2 s, ARAL 08 #7414
FORWARD_BARRAGE_MAX_FLIGHT_TICKS = math.ceil(12 / 16 * REPLAY_TICK_HZ)
FORWARD_BARRAGE_SHOT_TICKS = REPLAY_TICK_HZ // 10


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

    def fire(self, actor, pid, t):
        start = self.active.get(actor)
        if start is not None and 0 <= t - start <= FORWARD_BARRAGE_DURATION_S:
            self.shots[pid] = (actor, start, t)
            tick = simulation_tick(t)
            if tick is not None:
                self.launches[actor, tick] = (start, pid)

    def contact(self, actor, target, t, instance):
        tick = simulation_tick(t)
        if actor in self.active and instance and tick is not None:
            self.contacts[target, tick].append((actor, self.active[actor], instance))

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

    def point(self, actor, t, body):
        self.cancel(actor)
        tick = simulation_tick(t)
        if tick is not None and body[16] == self.SELECTOR:
            x, _, z = struct.unpack_from(">3f", body, 4)
            self.aim[actor] = (tick, x, z)

    def play(self, actor, t, body):
        pending = self.aim.pop(actor, None)
        tick = simulation_tick(t)
        if pending is None or tick is None:
            return
        cast, x, z = pending
        ox, _, oz, heading = struct.unpack_from(">4f", body, 8)
        if (tick - cast in (self.WINDUP_TICKS, self.WINDUP_TICKS + 1)
                and math.isfinite(x + z + ox + oz + heading)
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


def verify_replay(target: Path, include_partial: bool = False) -> dict:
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
    minion_corr_per_tick: Counter = Counter()
    minion_corr_hist: Dict[int, List[Tuple[float, float, float]]] = defaultdict(list)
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
    ability_casts: Dict[int, List[float]] = defaultdict(list)
    moves: Dict[int, List[Tuple[float, int, float, float]]] = defaultdict(list)
    spawn_boost_times: Dict[int, List[float]] = defaultdict(list)
    boot_sprint_times: Dict[int, List[float]] = defaultdict(list)
    local_speed_buff_windows: Dict[int, List[Tuple[float, float]]] = defaultdict(list)
    vanguard_windows = defaultdict(list)
    vanguard_active = {}

    def vanguard_distance(actor, start, end):
        # ActionSpeedBoost takes the maximum, including when a seek
        # checkpoint repeats a still-active buff. Never stack applications.
        spans = [(max(start, lo), min(end, hi), speed)
                 for lo, hi, speed in vanguard_windows.get(actor, ())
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

    # Sprint 5 numeric fidelity tracking (mana res[2], HP res[0] micro-spam, turret ramp)
    mana_hero_abc_casts = 0
    hero_res2_total = 0
    hero_res0_micro_total = 0
    turret_hero_hits_all: Dict[int, List[Tuple[float, int, float]]] = defaultdict(list)
    turret_hero_hits_pair: Dict[Tuple[int, int], List[Tuple[float, float]]] = defaultdict(list)
    turret_projectiles: Dict[int, List[Tuple[float, int, int]]] = defaultdict(list)
    turret_unverified_shots = defaultdict(list)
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

    # Sprint 9 client dead-reckoning drift, 180° oscillation, & 0x03F9<->0x03FB stutter tracking
    # hero_sim[a] = [x, z, t_sim, dest_x, dest_z, moving, spd, last_ev_t]
    hero_sim: Dict[int, list] = {}
    hero_last_move_dir: Dict[int, Tuple[float, float, float]] = {}
    hero_last_tp_death_t: Dict[int, float] = defaultdict(lambda: -999.0)
    hero_last_dash_t: Dict[int, float] = defaultdict(lambda: -999.0)
    hero_last_03f9_t: Dict[int, float] = defaultdict(lambda: -999.0)
    hero_last_03fb_t: Dict[int, float] = defaultdict(lambda: -999.0)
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
    destroyed_or_dead_entities: set = set()
    pv_inf_active: Dict[Tuple[int, int], set] = defaultdict(set)
    pv_inf_inst_map: Dict[Tuple[int, int], int] = {}
    inf_hero_buff_applied: Dict[Tuple[int, int], Tuple[int, float]] = {}
    inf_hero_buff_mutated: set = set()
    inf_hero_buff_cancelled: set = set()

    # Sprint 10.1 0x043C cast-cancel loop tracking (paired cast -> 0x043C within <=0.65s)
    hero_last_slot_cast_t: Dict[Tuple[int, int], float] = {}
    hero_paired_043c_times: Dict[Tuple[int, int], List[float]] = defaultdict(list)

    # Only a known Standard Blitz manifest establishes this movement model.
    # Leave raw captures and other queues on their original prediction path.
    standard_blitz = source_kind in {"manifest:blitz_bots_solo", "manifest:blitz_pvp_pure"}
    boosts = defaultdict(BlitzBoosts)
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
            dist_s = math.hypot(dx_s - sx, dz_s - sz)
            step_s = spd_s * dt_s
            if actor_id in boosts and actor_id not in forced:
                step_s += boosts[actor_id].distance(t_s, ts)
            if dist_s <= step_s or dist_s < 1e-4:
                sx, sz, mv_s = dx_s, dz_s, False
            else:
                sx += (dx_s - sx) * (step_s / dist_s)
                sz += (dz_s - sz) * (step_s / dist_s)
        st[0], st[1], st[2], st[5] = sx, sz, ts, mv_s
        return (sx, sz)

    for record_index, (ci, t, op, body) in enumerate(records):
        if op in (OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_ACTOR_RESPAWN) and len(body) >= 4:
            barrier_balance.pop(struct.unpack_from(">I", body)[0], None)
            joule.cancel(struct.unpack_from(">I", body)[0])
        if checkpoint_barriers:
            if op == OP_ACTOR_DEATH and len(body) >= 4:
                checkpoint_barriers.pop(struct.unpack_from(">I", body)[0], None)
            elif op in (OP_MOD_BUFF_DURATION, OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and len(body) >= 8:
                actor, instance = struct.unpack_from(">II", body)
                if actor in checkpoint_barriers and checkpoint_barriers[actor][0] == instance:
                    del checkpoint_barriers[actor]
        if vanguard_active and op == OP_ACTOR_DEATH and len(body) >= 4:
            victim = struct.unpack_from(">I", body)[0]
            for key in [key for key in vanguard_active if key[0] == victim]:
                window = vanguard_active.pop(key)
                window[1] = min(window[1], t)
        if vanguard_active and op in (OP_CANCEL_BUFF, OP_TIMEOUT_BUFF) and len(body) >= 8:
            key = struct.unpack_from(">II", body)
            window = vanguard_active.pop(key, None)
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
        if standard_blitz:
            if (
                op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED)
                and len(body) >= 16
            ):
                actor, _, duration, instance, definition = struct.unpack_from(
                    ">IIeIH", body
                )
                if actor in hero_set and (
                    definition == BlitzBoosts.MATCH_START
                    or definition in BlitzBoosts.SPRINT
                ):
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
                        boosts[actor].active.pop(instance)
            elif op == OP_ACTOR_DEATH and len(body) >= 4:
                actor = struct.unpack_from(">I", body)[0]
                advance_hero_sim(actor, t)
                boosts.pop(actor, None)
                forced.discard(actor)
        if op == OP_HERO_SPAWN and len(body) >= 746:
            a = struct.unpack_from(">I", body, 8)[0]
            x, _y, z = struct.unpack_from(">3f", body, 18)
            mb, mf, mp = struct.unpack_from(">3f", body, 74)
            dyn_slot_to_actor[body[745]] = a
            level = struct.unpack_from(">f", body, HERO_LEVEL_OFFSET)[0]
            restored = struct.unpack_from(">f", body, HERO_BARRIER_OFFSET)[0]
            barrier_balance[a] = restored
            if restored > 0:
                hero_barriers[a].append((t, restored))
            checkpoint_barriers.pop(a, None)
            pending_tony_grants.pop(a, None)
            if entity_tpl.get(a) == TONY_TEMPLATE:
                bonus_hp = struct.unpack_from(">f", body, 50)[0]
                tony_stats[a] = (t, level, bonus_hp)
            death_state_03f3 = struct.unpack_from(">I", body, 330)[0]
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
            if not continuing_dash:
                forced.discard(a)
            ms_base[a], ms_flat[a], ms_pct[a] = mb, mf, mp
            cur_eff = eff_ms(a)
            ms_timeline[a].append((sample_t, cur_eff))
            if cur_eff > max_stat18_eff:
                max_stat18_eff = cur_eff
                max_stat18_actor = a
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
        elif op == OP_PLAY_TGT_ABILITY and len(body) >= 9:
            a, tgt_ab = struct.unpack_from(">II", body, 0)
            sel = body[8]
            mark_src_visual(a, t)
            if entity_tpl.get(a) in TURRET_TEMPLATES:
                turret_0415_by_sel[sel] += 1
                if sel == 0 and tgt_ab in hero_set and (tick := simulation_tick(t)) is not None:
                    turret_evidence.windups[a][tick] = tgt_ab
                if sel == 0 and tgt_ab not in hero_set:
                    turret_nonhero_shots[a].append(t)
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
                    joule.point(a, t, body)
                if sel == 0 and hero_meta[a]["template"] == SKYE_TEMPLATE:
                    barrage.active[a] = t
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
                if 0.0 < (t - hero_last_03fb_t[a]) <= 0.20:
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
                auth_pts[a].append((t, x, z, "03FB", eff_ms(a)))
                hero_sim[a] = [x, z, t, x, z, False, eff_ms(a), t]
                if 0.0 < (t - hero_last_03f9_t[a]) <= 0.20:
                    hero_f9fb_stutter_by_actor[a] += 1
                hero_last_03fb_t[a] = t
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
            destroyed_or_dead_entities.add(struct.unpack_from(">I", body, 0)[0])
        elif op in (OP_AUTO_MOVE, OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_ITEM_ACTIVATED) and len(body) >= 4:
            a = struct.unpack_from(">I", body, 0)[0]
            if op == OP_ACTOR_DEATH:
                destroyed_or_dead_entities.add(a)
            if a in hero_set:
                specials[a].append((t, op))
                if op == OP_AUTO_MOVE and len(body) >= 20:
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
        elif op == OP_RESPAWN_TIMER and len(body) >= 8:
            a, sec = struct.unpack_from(">If", body, 0)
            if a in hero_set and math.isfinite(sec) and sec > 0.0:
                hero_respawn_timers[a].append((t, sec))
        elif op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED) and len(body) >= 16:
            tgt, src, dur_b, inst, df = struct.unpack_from(">IIHIH", body, 0)
            buff_inst_to_def[(tgt, inst)] = df
            is_chunk_kf_buff = ci > 0 and (t - chunk_start_t[ci]) <= 0.25
            if (not is_chunk_kf_buff and op == OP_APPLY_BUFF_COMPACT
                    and df == FORWARD_BARRAGE_HIT and dur_b == FORWARD_BARRAGE_HIT_DURATION
                    and body[16:] in (b"", bytes(6))):
                barrage.contact(src, tgt, t, inst)
            if (df == GRACE_GUARD_OMNI and src == tgt and tgt in turret_evidence.grace
                    and not is_chunk_kf_buff and struct.unpack_from(">e", body, 8)[0] == 3.0):
                guard = [t, t + 3.0]
                turret_evidence.guards[tgt].append(guard)
                turret_evidence.guard_instances[(tgt, inst)] = guard
            if df == TONY_PERK_BARRIER:
                pending_tony_grants.pop(tgt, None)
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
            if (df == VANGUARD_SPEED and tgt in hero_set and src in hero_set
                    and entity_tpl.get(src) == ARDAN_TEMPLATE
                    and hero_meta[tgt]["team"] == hero_meta[src]["team"]):
                duration = struct.unpack_from(">e", body, 8)[0]
                if 0.0 < duration <= 2.0:
                    previous = vanguard_active.get((tgt, inst))
                    if previous is not None:
                        previous[1] = min(previous[1], t)
                    window = [t, t + duration, 1.0 if src == tgt else 2.0]
                    vanguard_windows[tgt].append(window)
                    vanguard_active[tgt, inst] = window
            if src in hero_set and df >= 301 and df not in NON_HERO_HIGH_BUFF_DEFS:
                team_hero_spec_buffs[hero_meta[src]["team"]] += 1
        elif op == OP_MOD_BUFF_DURATION:
            buff_0441_total += 1
            if len(body) >= 8:
                a, inst = struct.unpack_from(">II", body, 0)
                buff_0441_by_def[buff_inst_to_def.get((a, inst), -1)] += 1
                if (a, inst) in inf_hero_buff_applied:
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
                dash_landing = on_forced_path(a, t, x, z, checkpoint=False)
                prev_ev_t = hero_sim[a][7] if a in hero_sim else -999.0
                sim_pos = advance_hero_sim(a, t)
                if (
                    sim_pos is not None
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
                    had_sp = any(pt - 0.05 <= st <= t + 0.05 for st, _ in specials[a])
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
                    if not boost_extra:
                        extra = vanguard_distance(a, walk_start, t)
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
                            )
                        walk_budget += extra
                    # Unexplained snap > 5u: immediate jump (>5u and >walk_budget+1.5u in <=0.6s without dash/tp),
                    # distance exceeding client walk budget + 5u (when dt <= 10s),
                    # or Fog-of-War silent jump (>20u after >3s with no intervening 03F3/0409 and <=1s visible).
                    unexplained = (not had_sp) and (
                        (dt <= 0.6 and dist > max(5.0, walk_budget + 1.5))
                        or (dt <= 10.0 and dist > walk_budget + 5.0)
                        or (dt > 10.0 and dist > 20.0 and psrc == "03F3" and not any(pt <= mt < t - 2.0 for mt, _, _, _ in moves[a]))
                    )
                    if unexplained:
                        corr_large_jumps.append({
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
                auth_pts[a].append((t, x, z, "042E", eff_ms(a)))
            else:
                corr_nonhero += 1
                minion_corr_per_tick[(ci, round(t, 4), a)] += 1
                hist = minion_corr_hist[a]
                if len(hist) >= 2:
                    t1, x1, z1 = hist[-1]
                    t0, x0, z0 = hist[-2]
                    if 0.0 < (t1 - t0) <= 0.5 and 0.0 <= (t - t1) <= 0.15:
                        vx, vz = x1 - x0, z1 - z0
                        step_len = math.hypot(vx, vz)
                        dx, dz = x - x1, z - z1
                        jump_len = math.hypot(dx, dz)
                        if step_len > 0.1 and jump_len > 0.3 and (vx * dx + vz * dz) < -0.3 * step_len:
                            minion_corr_backjumps += 1
                hist.append((t, x, z))
        elif op == OP_PLAY_PFX and len(body) >= 24:
            pfx_total += 1
            ek, a = struct.unpack_from(">II", body, 0)
            if ek == JouleBeam.PROTON_CANNON:
                joule.play(a, t, body)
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
                if slot_c == JouleBeam.SELECTOR and len(body) >= 10 and not body[8]:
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
                    hero_040d_fires.append((ci, t, shooter, proj_target, opd))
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
                    barrier_balance[tgt] = max(0.0, barrier_balance[tgt] + val)
                if word == CRYSTAL_IMPACT_WORD:
                    impact_000a_total += 1
                    if ty == 0:
                        impact_000a_ty0 += 1
                    if src in hero_set:
                        impact_000a_tgts_by_tick[(ci, round(t, 4), src)].add(tgt)
                        if ty == 1 and src in barrage.active:
                            barrage.hits.add((src, tgt, t))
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
            if src in hero_dead_since and val < 0.0 and tgt != src:
                dt_d = t - hero_dead_since[src]
                if dt_d > 4.0:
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
            if op0 in ("03FB", "042E"):
                first_move = next((mt for mt, *_ in mv_list if t0 <= mt <= t1), None)
                if first_move is not None and first_move > t0:
                    # ReplayLocomotion::append records movement_step(tick)
                    # after the walk has advanced. Count that first step
                    # when measuring up to the pre-step checkpoint.
                    if op1 == "03F3" and (a, t1) in checkpoint_samples:
                        first_move = tick_start(first_move)
                    walk_t0 = max(t0, first_move)
            walk_dt = t1 - walk_t0
            # Opening-period walk speed check (t0 < 35s, non-dash, non-sprint, dt <= 10.5s)
            if t0 < 35.0 and dt <= 10.5 and walk_dt >= 0.45:
                opening_segments.append({
                    "actor": a,
                    "hero": hero_meta[a]["name"],
                    "t0": round(walk_t0, 3),
                    "t1": round(t1, 3),
                    "dt": round(walk_dt, 3),
                    "dist": round(dist, 2),
                    "obs_speed": round(dist / walk_dt, 3),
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
            seg_ms_eff += vanguard_distance(a, walk_t0, t1) / walk_dt
            obs_spd = dist / walk_dt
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
                "decl_ms": round(seg_ms_eff, 3),
                "ratio": round(ratio, 3),
                "excess_pct": round(excess_pct, 1),
            })

    fast_segments_gt10 = [s for s in walk_segments if s["excess_pct"] > 10.0]
    fast_segments_gt10.sort(key=lambda s: -s["excess_pct"])
    max_excess_pct = max((s["excess_pct"] for s in walk_segments), default=0.0)
    max_normal_obs_speed = max((s["obs_speed"] for s in walk_segments), default=0.0)
    max_opening_obs_speed = max((s["obs_speed"] for s in opening_segments), default=0.0)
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
        cnt for df, cnt in buff_0441_by_def.items() if df not in OFFICIAL_STACK_REFRESH_BUFF_DEFS
    )
    buff_0441_non_stack_per_min = buff_0441_non_stack / duration_min
    buff_0441_per_min = buff_0441_total / duration_min
    buff_0446_generic = sum(
        cnt for df, cnt in buff_0446_by_def.items() if df not in OFFICIAL_TIMEOUT_CALLBACK_BUFF_DEFS
    )
    impact_microheal_per_min = impact_microheal_total / duration_min
    impact_self_small_heal_per_min = impact_self_small_heal / duration_min
    charges_0429_per_min = charges_0429_total / duration_min
    verified_notes = charges_0429_per_min > 30.0 and verified_note_charges(records, hero_meta)
    word_0005_pct = (
        impact_word_hist.get(0x0005, 0) / sum(impact_word_hist.values()) * 100.0
        if impact_word_hist else 0.0
    )
    impact_000a_ty0_pct = (
        impact_000a_ty0 / impact_000a_total * 100.0 if impact_000a_total else 0.0
    )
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
    leaked_combat_children = [
        {
            "actor": a_c,
            "template": combat_child_tpl[a_c],
            "first_ci": combat_child_first_ci[a_c],
            "last_ci": last_ci_c,
        }
        for a_c, last_ci_c in sorted(combat_child_last_ci.items())
        if a_c not in destroyed_or_dead_entities and last_ci_c < max_ci - 1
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

    # Evaluate fresh >=3-hit turret bursts on heroes (consecutive gap <= 5.0s, reset when the
    # turret switches to hit a non-hero between hero shots, and turret had no uninterrupted prior
    # hero hit in the preceding 5.0s before the first shot of the burst).
    # A long HP gap can still contain an uninterrupted chain of shield impacts.
    # Official turrets ramp 1.00x -> 1.625x -> 2.250x, so max >= 1.4 * first.
    turret_fresh_bursts: List[dict] = []
    turret_unramped_bursts: List[dict] = []
    turret_shielded_bursts: List[dict] = []
    for (turret_a, hero_a), pair_hits in turret_hero_hits_pair.items():
        all_t_hits = turret_hero_hits_all.get(turret_a, ())
        nonhero_t_list = turret_nonhero_hits.get(turret_a, ())
        nonhero_shot_list = turret_nonhero_shots.get(turret_a, ())
        shots = turret_projectiles.get(turret_a, ())
        resets = [*nonhero_shot_list, *nonhero_t_list, *turret_unverified_shots[turret_a]]
        cur_burst: List[Tuple[float, float]] = []
        previous_cap = None

        def turret_reset_between(t_prev: float, t_next: float) -> bool:
            if release_reset(shots, t_prev, t_next):
                return True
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
            # Exclude bursts that started while turret was already ramped on another hero
            # (unless an intervening non-hero hit or idle reset ramp stacks back to 1.0x).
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
        if not has_intervening_fire:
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
            "threshold": "<= 30.0/min or all Viola spends and recharges verified",
            "verified_note_cycles": verified_notes,
        },
        "impact_crystal_ty_official": {
            "pass": impact_000a_total == 0 or impact_000a_ty0_pct <= 5.0,
            "value": f"{impact_000a_ty0}/{impact_000a_total} ty=0 ({impact_000a_ty0_pct:.1f}%)",
            "threshold": "<= 5.0% negative word=0x000A crystal damage with ty=0 (official uses ty=1)",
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
            "threshold": "all fresh >=3-hit turret bursts on a hero (<=5.0s gap) ramp max >= 1.4x first (official 1.00/1.625/2.25x)",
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
            "threshold": "0 expired 0x03F2 combat children missing 0x040B, 0 accumulated (>=2) uncancelled persistent visual infinite buffs, 0 0x0441-mutated infinite buffs missing 0x0445",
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

    mv = result["metrics"]["movement"]
    if mv["top_fast_segments"]:
        print("  Top fast normal-walk segments (>+10%):")
        for s in mv["top_fast_segments"][:4]:
            print(
                f"    a={s['actor']}({s['hero']}) t={s['t0']}->{s['t1']} ({s['dt']}s) "
                f"d={s['dist']}u obs={s['obs_speed']} vs decl={s['decl_ms']} ({s['ratio']}x, {s['excess_pct']:+.1f}%)"
            )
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
        print("  Expired 0x03F2 combat children missing 0x040B cleanup:")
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
    parser.add_argument("--include-partial", action="store_true", help="Include incomplete `.vgr.partial` chunks")
    parser.add_argument("--json", type=str, default=None, help="Write JSON report to file path (or '-' for stdout)")
    parser.add_argument("--strict", action="store_true", help="Exit non-zero if any target fails any check")
    args = parser.parse_args()

    results = [verify_replay(t, include_partial=args.include_partial) for t in args.targets]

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

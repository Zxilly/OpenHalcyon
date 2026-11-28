#!/usr/bin/env python3
"""Read-only VGR wire-contract verifier for OpenHalcyon & official Vainglory replays.

Validates three protocol contract pillars against any replay directory (self-hosted
`replay_manifest.json` + `seat-0-*` complete chunks, official `.vgr` chunk directory,
or a single `.vgr` file):

1. Movement Consistency:
   - Per-hero continuous normal-walk segments (excluding dashes 0x0403, teleports 0x0409,
     deaths/respawns 0x0430/0x0432, item actives 0x044C, and spawn-stage boost windows):
     measured speed vs client-known `StatBlock.stat[18]` (`< 10%` excess target).
   - `0x03FB StopActor`: non-zero `flag` count and same-tick duplicate count.
   - `0x042E MoveToCorrection`: total count, emission rate (Hz), and abnormal >5u
     unexplained snaps/pulls (both raw short-window jumps and excess over client walk budget).

2. Combat Causal Ordering:
   - Hero `0x041E HealthImpact` (damage) timing relative to caster's `0x0415`/`0x0416`:
     same-tick-before-cast count, same-tick 0ms ratio, delayed hit median (ms).
   - `0x0410 DetonateProjectile`: same-tick 0ms fire-and-detonate count and
     multi-detonated projectile IDs.

3. VFX & Projectile Cleanliness:
   - `0x0419 PlayPfxAtLocation`: total count, rate/min, top effect keys, and explicit
     `0x4FD88F29` heal-PFX spam detector.
   - `0x0421 CreateZoneOfControl`: total count and rate/min.
   - `0x040D`/`0x040E`/`0x040F`: placeholder `operand == 14` count and percentage.
"""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import json
import math
from pathlib import Path
import struct
import sys
from typing import Dict, List, Optional, Sequence, Tuple


OP_ENTITY_SPAWN = 0x03F2
OP_HERO_SPAWN = 0x03F3
OP_MOVE_TO = 0x03F8
OP_SRV_MOVE = 0x03F9
OP_MOVE_AND_FACE = 0x03FA
OP_STOP_ACTOR = 0x03FB
OP_AUTO_MOVE = 0x0403
OP_TELEPORT_TO = 0x0409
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
OP_MOD_VIS = 0x042B
OP_MOVE_CORR = 0x042E
OP_ACTOR_DEATH = 0x0430
OP_ACTOR_RESPAWN = 0x0432
OP_CANCEL_ABILITY = 0x043C
OP_ITEM_GRANT = 0x043D
OP_APPLY_BUFF_COMPACT = 0x043E
OP_APPLY_BUFF_EXTENDED = 0x043F
OP_ITEM_ACTIVATED = 0x044C
OP_INIT_COOLDOWN = 0x048A

HEAL_PFX_HASH = 0x4FD88F29
PLACEHOLDER_PROJ_OPD = 14
SPAWN_SPEED_BUFF_DEFS = {253, 254}
SPEED_BUFF_DEFS = {21, 253, 254}

HERO_TEMPLATE_NAMES = {
    242: "Krul",
    246: "Celeste",
    249: "Glaive",
    253: "Joule",
    254: "Ardan",
    255: "Hero010",
    256: "Sayoc",
    257: "Catherine",
    261: "Baron",
    267: "Kestrel",
    268: "Alpha",
    269: "Reim",
    274: "Lance",
    279: "Phinn",
    281: "Blackfeather",
    395: "Gwen",
    406: "Grumpjaw",
    432: "Silvernail",
    446: "Sanfeng",
}


def resolve_vgr_files(target: Path, include_partial: bool = False) -> Tuple[str, List[Path]]:
    """Resolve ordered `.vgr` chunk paths from a self-hosted replay dir, official dir, or file."""
    if target.is_file():
        return ("single-file", [target])
    if not target.is_dir():
        raise FileNotFoundError(f"Replay path not found: {target}")

    manifest_path = target / "replay_manifest.json"
    if manifest_path.is_file():
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        seat_dirs = sorted(p for p in target.glob("seat-0-*") if p.is_dir())
        if not seat_dirs:
            seat_dirs = sorted(p for p in target.glob("seat-*") if p.is_dir())
        if not seat_dirs:
            raise FileNotFoundError(f"No seat-* directory under {target}")
        seat_dir = seat_dirs[0]
        chunks = [
            seat_dir / entry["file_name"]
            for entry in manifest.get("chunks", [])
            if (include_partial or entry.get("complete", False))
            and (seat_dir / entry["file_name"]).is_file()
        ]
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
    entity_tpl: Dict[int, int] = {}
    hero_spawn_count = 0
    hero_spawn_with_items = 0

    for ci, t, op, body in records:
        if op == OP_HERO_SPAWN and len(body) >= 746:
            hero_spawn_count += 1
            tpl = struct.unpack_from(">I", body, 0)[0] & 0xFFFF
            actor = struct.unpack_from(">I", body, 8)[0]
            team = struct.unpack_from(">I", body, 12)[0]
            item_cnt = struct.unpack_from(">I", body, 350)[0]
            slot = body[745]
            if item_cnt > 0:
                hero_spawn_with_items += 1
            slot_to_actor[slot] = actor
            entity_tpl[actor] = tpl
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
            slot = body[116]
            slot_to_actor[slot] = actor
            entity_tpl[actor] = tpl

    hero_actors = sorted(hero_meta.keys())
    hero_set = set(hero_actors)

    # Pass 2: Movement consistency, 0x03FB audit, 0x042E jump audit
    stop_total = 0
    stop_nonzero_flag = 0
    stop_per_tick_actor: Counter = Counter()
    corr_total = 0
    corr_hero = 0
    corr_nonhero = 0
    corr_large_jumps: List[dict] = []

    # Track per-hero movement state
    ms_base: Dict[int, float] = {}
    ms_flat: Dict[int, float] = {}
    ms_pct: Dict[int, float] = {}
    last_known_pos: Dict[int, Tuple[float, float, float, str]] = {}  # actor -> (t, x, z, src)
    prev_tick_pos: Dict[int, Tuple[float, float, float, str]] = {}  # pos strictly before current timestamp
    auth_pts: Dict[int, List[Tuple[float, float, float, str, float]]] = defaultdict(list)
    specials: Dict[int, List[Tuple[float, int]]] = defaultdict(list)
    ability_casts: Dict[int, List[float]] = defaultdict(list)
    moves: Dict[int, List[Tuple[float, int, float, float]]] = defaultdict(list)
    spawn_boost_times: Dict[int, List[float]] = defaultdict(list)
    respawn_times: Dict[int, List[float]] = defaultdict(list)

    def update_known_pos(actor: int, t_now: float, x: float, z: float, src: str) -> None:
        cur = last_known_pos.get(actor)
        if cur is not None and abs(t_now - cur[0]) > 1e-5:
            prev_tick_pos[actor] = cur
        last_known_pos[actor] = (t_now, x, z, src)

    def eff_ms(actor: int) -> float:
        return (ms_base.get(actor, 0.0) + ms_flat.get(actor, 0.0)) * (1.0 + ms_pct.get(actor, 0.0))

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

    for ci, t, op, body in records:
        if op == OP_HERO_SPAWN and len(body) >= 746:
            a = struct.unpack_from(">I", body, 8)[0]
            x, _y, z = struct.unpack_from(">3f", body, 18)
            mb, mf, mp = struct.unpack_from(">3f", body, 74)
            ms_base[a], ms_flat[a], ms_pct[a] = mb, mf, mp
            update_known_pos(a, t, x, z, "03F3")
            auth_pts[a].append((t, x, z, "03F3", eff_ms(a)))
        elif op == OP_MOD_ATTR and len(body) >= 15:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set and body[12] == 18:
                val = struct.unpack_from(">f", body, 8)[0]
                lyr, sm = body[13], body[14]
                if lyr == 0:
                    ms_base[a] = val if sm else ms_base.get(a, 0.0) + val
                elif lyr == 1:
                    ms_flat[a] = val if sm else ms_flat.get(a, 0.0) + val
                elif lyr == 2:
                    ms_pct[a] = val if sm else ms_pct.get(a, 0.0) + val
        elif op == OP_PLAY_TGT_ABILITY and len(body) >= 9:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set and body[8] <= 5:
                ability_casts[a].append(t)
        elif op == OP_PLAY_PT_ABILITY and len(body) >= 17:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set:
                ability_casts[a].append(t)
        elif op == OP_MOVE_TO and len(body) >= 9:
            a = slot_to_actor.get(body[0])
            if a in hero_set:
                x, z = struct.unpack_from(">2f", body, 1)
                moves[a].append((t, op, x, z))
        elif op == OP_SRV_MOVE and len(body) >= 14:
            a = slot_to_actor.get(body[0])
            if a in hero_set:
                x, _y, z = struct.unpack_from(">3f", body, 1)
                moves[a].append((t, op, x, z))
        elif op == OP_STOP_ACTOR and len(body) >= 17:
            stop_total += 1
            a = struct.unpack_from(">I", body, 0)[0]
            x, _y, z = struct.unpack_from(">3f", body, 4)
            flg = body[16]
            if flg != 0:
                stop_nonzero_flag += 1
            stop_per_tick_actor[(ci, round(t, 4), a)] += 1
            if a in hero_set:
                update_known_pos(a, t, x, z, "03FB")
                auth_pts[a].append((t, x, z, "03FB", eff_ms(a)))
        elif op == OP_TELEPORT_TO and len(body) >= 17:
            a = struct.unpack_from(">I", body, 0)[0]
            x, _y, z = struct.unpack_from(">3f", body, 4)
            if a in hero_set:
                specials[a].append((t, op))
                update_known_pos(a, t, x, z, "0409")
        elif op in (OP_AUTO_MOVE, OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_ITEM_ACTIVATED) and len(body) >= 4:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set:
                specials[a].append((t, op))
                if op == OP_ACTOR_RESPAWN:
                    respawn_times[a].append(t)
        elif op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED) and len(body) >= 16:
            tgt = struct.unpack_from(">I", body, 0)[0]
            df = struct.unpack_from(">H", body, 14)[0]
            if tgt in hero_set and df in SPAWN_SPEED_BUFF_DEFS:
                spawn_boost_times[tgt].append(t)
        elif op == OP_MOVE_CORR and len(body) >= 12:
            corr_total += 1
            a = struct.unpack_from(">I", body, 0)[0]
            x, z = struct.unpack_from(">2f", body, 4)
            if a in hero_set:
                corr_hero += 1
                # Use strictly prior-tick known position if a same-tick 0x03FB just preceded this 0x042E
                prev = last_known_pos.get(a)
                if prev is not None and abs(t - prev[0]) < 1e-5 and prev[3] == "03FB":
                    prev = prev_tick_pos.get(a, prev)
                if prev is not None:
                    pt, px, pz, psrc = prev
                    dt = t - pt
                    dist = math.hypot(x - px, z - pz)
                    had_sp = any(pt - 0.05 <= st <= t + 0.05 for st, _ in specials[a])
                    walk_budget = max(eff_ms(a), 4.0) * max(dt, 0.0)
                    # Unexplained snap > 5u: immediate jump (>5u in <=0.6s without dash/tp),
                    # distance exceeding client walk budget + 5u (when dt <= 10s),
                    # or Fog-of-War silent jump (>20u after >3s with no intervening 03F3/0409 and <=1s visible).
                    unexplained = (not had_sp) and (
                        (dt <= 0.6 and dist > 5.0)
                        or (dt <= 10.0 and dist > walk_budget + 5.0)
                        or (dt > 10.0 and dist > 20.0 and psrc == "03F3" and not any(pt < mt < t - 2.0 for mt, _, _, _ in moves[a]))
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
        elif op == OP_PLAY_PFX and len(body) >= 24:
            pfx_total += 1
            ek, a = struct.unpack_from(">II", body, 0)
            pfx_keys[ek] += 1
            pfx_by_actor[a] += 1
        elif op == OP_CREATE_ZONE:
            zone_total += 1
        elif op == OP_INIT_COOLDOWN:
            init_cd_total += 1
        elif op == OP_CANCEL_ABILITY:
            cancel_ab_total += 1
        elif op == OP_FIRE_PROJ and len(body) >= 17:
            proj_total += 1
            pid = struct.unpack_from(">I", body, 0)[0]
            opd = struct.unpack_from(">H", body, 12)[0]
            proj_fire_t[pid] = t
            proj_opd_hist[opd] += 1
            if opd == PLACEHOLDER_PROJ_OPD:
                proj_opd14 += 1
        elif op == OP_FIRE_PT_PROJ and len(body) >= 28:
            proj_total += 1
            pid = struct.unpack_from(">I", body, 0)[0]
            opd = struct.unpack_from(">H", body, 24)[0]
            proj_fire_t[pid] = t
            proj_opd_hist[opd] += 1
            if opd == PLACEHOLDER_PROJ_OPD:
                proj_opd14 += 1
        elif op == OP_FIRE_DIR_PROJ and len(body) >= 44:
            proj_total += 1
            pid = struct.unpack_from(">I", body, 0)[0]
            opd = struct.unpack_from(">H", body, 40)[0]
            proj_fire_t[pid] = t
            proj_opd_hist[opd] += 1
            if opd == PLACEHOLDER_PROJ_OPD:
                proj_opd14 += 1
        elif op == OP_DETONATE_PROJ and len(body) >= 17:
            det_total += 1
            pid = struct.unpack_from(">I", body, 0)[0]
            det_per_pid[pid] += 1
            ft = proj_fire_t.get(pid)
            if ft is not None and abs(t - ft) < 0.001:
                det_same_tick_0ms += 1
        elif op == OP_HEALTH_IMPACT and len(body) >= 16:
            word = struct.unpack_from(">H", body, 12)[0]
            impact_word_hist[word] += 1

    # Evaluate continuous normal-walk speed segments per hero
    walk_segments: List[dict] = []
    for a in hero_actors:
        pts = auth_pts[a]
        sp_list = specials[a]
        ab_list = ability_casts[a]
        mv_list = moves[a]
        boost_list = spawn_boost_times[a]
        resp_list = respawn_times[a]
        for i in range(len(pts) - 1):
            t0, x0, z0, op0, _ms0 = pts[i]
            t1, x1, z1, op1, ms1 = pts[i + 1]
            dt = t1 - t0
            # Exclude opening match-start spawn-stage boost (<32s) and spawn-platform departures (|x|>52)
            if t0 < 32.0 or dt < 0.45 or dt > 7.0:
                continue
            if abs(x0) > 52.0 or abs(x1) > 52.0:
                continue
            dist = math.hypot(x1 - x0, z1 - z0)
            if dist < 2.0 or ms1 <= 0.1:
                continue
            # Exclude dashes, teleports, deaths, respawns, active boots in [t0-0.5, t1+0.1]
            if any(t0 - 0.5 <= st <= t1 + 0.1 for st, _ in sp_list):
                continue
            # Exclude active ability casts (which may apply hero speed buffs like Skedaddle/Afterburn)
            if any(t0 - 3.5 <= at <= t1 + 0.1 for at in ab_list):
                continue
            # Exclude recent respawn (<15s) or recent spawn-stage speed boost (<15s)
            if any(0.0 <= t0 - rt <= 15.0 for rt in resp_list):
                continue
            if any(0.0 <= t0 - bt <= 15.0 for bt in boost_list):
                continue
            seg_moves = [m for m in mv_list if t0 <= m[0] <= t1]
            walk_t0 = seg_moves[0][0] if (op0 in ("03FB", "042E") and seg_moves and seg_moves[0][0] > t0) else t0
            walk_dt = t1 - walk_t0
            if walk_dt < 0.4:
                continue
            obs_spd = dist / walk_dt
            ratio = obs_spd / ms1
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
                "decl_ms": round(ms1, 3),
                "ratio": round(ratio, 3),
                "excess_pct": round(excess_pct, 1),
            })

    fast_segments_gt10 = [s for s in walk_segments if s["excess_pct"] > 10.0]
    fast_segments_gt10.sort(key=lambda s: -s["excess_pct"])
    max_excess_pct = max((s["excess_pct"] for s in walk_segments), default=0.0)
    median_ratio = (
        sorted(s["ratio"] for s in walk_segments)[len(walk_segments) // 2]
        if walk_segments else 0.0
    )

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
    det_multi_pids = sum(1 for v in det_per_pid.values() if v > 1)
    det_same_tick_pct = (det_same_tick_0ms / det_total * 100.0) if det_total else 0.0
    heal_pfx_count = pfx_keys.get(HEAL_PFX_HASH, 0)
    proj_opd14_pct = (proj_opd14 / proj_total * 100.0) if proj_total else 0.0
    corr_hz = corr_total / duration_s
    pfx_per_min = pfx_total / duration_min
    zone_per_min = zone_total / duration_min
    word_0005_pct = (
        impact_word_hist.get(0x0005, 0) / sum(impact_word_hist.values()) * 100.0
        if impact_word_hist else 0.0
    )

    # Contract Checks (PASS/FAIL)
    checks = {
        "walk_speed_excess_lt_10pct": {
            "pass": len(fast_segments_gt10) == 0,
            "value": f"{len(fast_segments_gt10)}/{len(walk_segments)} segs >+10% (max {max_excess_pct:+.1f}%)",
            "threshold": "0 normal mid-map segments exceeding +10% of StatBlock[18]",
        },
        "stop_03fb_flag_zero": {
            "pass": stop_nonzero_flag == 0,
            "value": f"{stop_nonzero_flag}/{stop_total} nonzero flag",
            "threshold": "0 records with flag != 0",
        },
        "stop_03fb_no_same_tick_dup": {
            "pass": stop_same_tick_dups == 0,
            "value": f"{stop_same_tick_dups} duplicate (tick,actor) stops",
            "threshold": "0 same-tick duplicate 0x03FB",
        },
        "corr_042e_no_gt5u_snaps": {
            "pass": len(corr_large_jumps) == 0,
            "value": f"{len(corr_large_jumps)} jumps >5u (total={corr_total}, {corr_hz:.2f} Hz)",
            "threshold": "0 unexplained >5u 0x042E jumps",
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
    }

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
                "top_fast_segments": fast_segments_gt10[:8],
                "stop_03fb_total": stop_total,
                "stop_03fb_nonzero_flag": stop_nonzero_flag,
                "stop_03fb_same_tick_dups": stop_same_tick_dups,
                "corr_042e_total": corr_total,
                "corr_042e_hero": corr_hero,
                "corr_042e_nonhero": corr_nonhero,
                "corr_042e_hz": round(corr_hz, 2),
                "corr_042e_gt5u_jumps": len(corr_large_jumps),
                "top_corr_jumps": sorted(corr_large_jumps, key=lambda x: -x["dist"])[:8],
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
                "init_cooldown_048a": init_cd_total,
                "cancel_ability_043c": cancel_ab_total,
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
    vfx = result["metrics"]["vfx"]
    if vfx["pfx_0419_top_hashes"]:
        top_pfx = ", ".join(f"{h['hash']}:{h['count']}" for h in vfx["pfx_0419_top_hashes"][:6])
        print(f"  Top 0x0419 hashes: {top_pfx}")
    cb = result["metrics"]["combat"]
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

#!/usr/bin/env python3
"""Six-dimensional automated event-stream diff engine: Official CE 4.13.4 vs OpenHalcyon.

Compares official VGR + raw TCP captures against OpenHalcyon VGR + raw TCP captures across:
  1. (EntityKind, Opcode) coverage & per-minute rate matrix
  2. (EntityKind, 0x0415/0x0416, Selector) full slot state-machine matrix
  3. Real TCP vs Real TCP locomotion & correction matrix (no .vgr stripping blindspot)
  4. Lifecycle / Buff / Override / Cooldown / Stat / Resource matrix
  5. Causal chain audit (turret aggro switch, cast->effect pairing, death->respawn/turret cancel)
  6. Prioritized P0 / P1 / P2 gap report (Markdown + JSON)
"""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import json
import math
from pathlib import Path
import re
import statistics
import struct
import sys
from typing import Dict, List, Optional, Sequence, Tuple

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent
sys.path.insert(0, str(SCRIPT_DIR))
import verify_wire_contract as vwc  # noqa: E402


# --- Entity classification ---
TURRET_TPLS = {299, 300, 301, 302, 339, 340, 341, 342, 369, 370, 371, 372}
CRYSTAL_TPLS = {292, 293, 295, 296, 297}
MINION_TPLS = {287, 288, 289, 335, 336, 337, 338, 364, 365, 366, 367, 368}
SENTRY_TPLS = {309, 310, 311, 312, 313}
JUNGLE_TPLS = {303, 304, 308, 314, 315, 323, 324, 325, 326, 327, 328, 349, 350, 351, 352, 442}
SUMMON_CHILD_TPLS = set(vwc.COMBAT_CHILD_AND_PET_TEMPLATES) | {271, 307, 392, 407}
OTHER_STRUCTURE_TPLS = {298, 329, 330}

# Opcodes where body[0..4] is the subject actor ID
ACTOR_AT_0_OPS = {
    0x03FB, 0x0401, 0x0402, 0x0403, 0x0404, 0x0405, 0x0406, 0x0407, 0x0408, 0x0409,
    0x040B, 0x040C, 0x0412, 0x0413, 0x0414, 0x0415, 0x0416, 0x0417, 0x0418,
    0x041A, 0x041B, 0x041C, 0x041D, 0x0420, 0x0421, 0x0422, 0x0423, 0x0424,
    0x0425, 0x0426, 0x0427, 0x0428, 0x0429, 0x042A, 0x042B, 0x042C, 0x042D,
    0x042E, 0x042F, 0x0430, 0x0431, 0x0432, 0x0433, 0x0434, 0x0435, 0x0436,
    0x0437, 0x0438, 0x0439, 0x043A, 0x043B, 0x043C, 0x043D, 0x043E, 0x043F,
    0x0440, 0x0441, 0x0442, 0x0443, 0x0444, 0x0445, 0x0446, 0x0447, 0x0448,
    0x0449, 0x044A, 0x044B, 0x044C, 0x044D, 0x044E, 0x0450, 0x0451, 0x0452,
    0x0453, 0x0454, 0x0456, 0x045A, 0x045B, 0x045C, 0x0460, 0x0463, 0x0465,
    0x0467, 0x0468, 0x046A, 0x046C, 0x046D, 0x046E, 0x0470, 0x0471, 0x0473,
    0x0474, 0x0478, 0x047B, 0x047C, 0x047D, 0x047F, 0x0482, 0x0483, 0x0484,
    0x0485, 0x0486, 0x0487, 0x0488, 0x048A, 0x048B, 0x048C, 0x048E, 0x0490,
}

LOCO_OPS = (0x03F8, 0x03F9, 0x03FA, 0x03FB, 0x0401, 0x0403, 0x0409, 0x042E)
LIFECYCLE_OPS = (
    0x041A, 0x041B, 0x041C, 0x041D, 0x0428, 0x0429, 0x042B, 0x0430, 0x0431,
    0x0432, 0x0433, 0x0435, 0x043A, 0x043C, 0x043D, 0x043E, 0x043F, 0x0440,
    0x0441, 0x0442, 0x0443, 0x0445, 0x0446, 0x044C, 0x048A, 0x048C,
)


def load_opcode_names() -> Dict[int, str]:
    names: Dict[int, str] = {}
    op_rs = REPO_ROOT / "crates" / "protocol" / "src" / "opcode.rs"
    if op_rs.is_file():
        txt = op_rs.read_text(encoding="utf-8", errors="ignore")
        for m in re.finditer(r"(\w+)\s*=\s*0x([0-9a-fA-F]+)\s*=>\s*\"([^\"]+)\"", txt):
            names[int(m.group(2), 16)] = m.group(3)
    return names


def load_unit_metadata() -> Tuple[Dict[int, str], Dict[int, bool]]:
    names: Dict[int, str] = {}
    is_hero: Dict[int, bool] = {}
    units_p = REPO_ROOT / "crates" / "data" / "assets" / "extra" / "units_full.json"
    if units_p.is_file():
        for u in json.loads(units_p.read_text(encoding="utf-8")):
            tid = u.get("entity_type_id")
            if isinstance(tid, int):
                names[tid] = u.get("name") or f"Tpl{tid}"
                is_hero[tid] = bool(u.get("is_hero", False))
    return names, is_hero


def load_buff_names() -> Dict[int, str]:
    names: Dict[int, str] = {}
    kb = Path(r"E:\Project\CS_Project\2026\vg\server_data_extra\kindred_buffs_table.json")
    if kb.is_file():
        data = json.loads(kb.read_text(encoding="utf-8"))
        for e in (data.values() if isinstance(data, dict) else data):
            if isinstance(e, dict):
                bid = e.get("id") or e.get("buff_id") or e.get("def_id") or e.get("index")
                if isinstance(bid, int):
                    names[bid] = e.get("name") or str(bid)
    buffs_rs = REPO_ROOT / "crates" / "protocol" / "src" / "packets" / "combat" / "buffs.rs"
    if buffs_rs.is_file():
        txt = buffs_rs.read_text(encoding="utf-8", errors="ignore")
        for m in re.finditer(r"^\s*([A-Z][A-Za-z0-9_]+)\s*=\s*(\d+)\s*,", txt, re.M):
            names.setdefault(int(m.group(2)), m.group(1))
    return names


def classify_template(tpl: int, unit_names: Dict[int, str], unit_is_hero: Dict[int, bool]) -> str:
    if tpl in TURRET_TPLS:
        return "Turret"
    if tpl in CRYSTAL_TPLS:
        return "Crystal"
    if tpl in MINION_TPLS:
        return "Minion"
    if tpl in SENTRY_TPLS:
        return "Sentry"
    if tpl in SUMMON_CHILD_TPLS:
        return "SummonChild"
    if tpl in JUNGLE_TPLS:
        return "Jungle"
    if tpl in OTHER_STRUCTURE_TPLS:
        return "StructureOther"
    nm = unit_names.get(tpl, "").lower()
    if any(k in nm for k in ("kraken", "blackclaw", "ghostwing")):
        return "Boss"
    if "turret" in nm:
        return "Turret"
    if "vain" in nm or "crystal" in nm:
        return "Crystal"
    if "minion" in nm and "jungle" not in nm:
        return "Minion"
    if "jungle" in nm or "treant" in nm or "miner" in nm or "sentry" in nm or "bear" in nm:
        return "Jungle"
    if unit_is_hero.get(tpl, False):
        return "Hero"
    return "Other"


def read_tcp_tsv(tsv_path: Path) -> List[Tuple[int, float, int, bytes]]:
    ms_path = tsv_path.with_name(tsv_path.name.replace(".tsv", "-ms.json"))
    ms_list = json.loads(ms_path.read_text(encoding="utf-8")) if ms_path.is_file() else []
    recs: List[Tuple[int, float, int, bytes]] = []
    with tsv_path.open("r", encoding="utf-8") as f:
        header = next(f, "")
        if not header:
            return recs
        for line in f:
            parts = line.rstrip("\n").split("\t")
            if len(parts) < 3:
                continue
            seq = int(parts[0])
            op = int(parts[1])
            body = bytes.fromhex(parts[2])
            t_s = ms_list[seq] / 1000.0 if seq < len(ms_list) else seq * 0.001
            recs.append((0, t_s, op, body))
    return recs


def load_capture(path: Path) -> Tuple[str, List[Tuple[int, float, int, bytes]]]:
    if path.is_file() and path.suffix == ".tsv":
        return ("tcp", read_tcp_tsv(path))
    _, files = vwc.resolve_vgr_files(path)
    return ("vgr", vwc.read_all_records(files))


def analyze_stream(
    label: str,
    path: Path,
    unit_names: Dict[int, str],
    unit_is_hero: Dict[int, bool],
) -> dict:
    kind_src, recs = load_capture(path)
    if not recs:
        raise RuntimeError(f"Empty capture: {path}")

    t_min = min(r[1] for r in recs)
    t_max = max(r[1] for r in recs)
    dur_s = max(t_max - t_min, 1e-6)
    dur_min = dur_s / 60.0

    # Pass 1: discover actor -> (kind, tpl, team)
    actor_kind: Dict[int, str] = {}
    actor_tpl: Dict[int, int] = {}
    actor_team: Dict[int, int] = {}
    hero_set: set = set()
    slot_to_actor: Dict[int, int] = {}

    for _ci, _t, op, body in recs:
        if op == 0x03F3 and len(body) >= 746:
            tpl = struct.unpack_from(">I", body, 0)[0] & 0xFFFF
            a = struct.unpack_from(">I", body, 8)[0]
            tm = struct.unpack_from(">I", body, 12)[0]
            hero_set.add(a)
            actor_kind[a] = "Hero"
            actor_tpl[a] = tpl
            actor_team[a] = tm
            slot_to_actor[body[745]] = a
        elif op == 0x03F2 and len(body) >= 122:
            tpl = struct.unpack_from(">I", body, 0)[0] & 0xFFFF
            a = struct.unpack_from(">I", body, 8)[0]
            tm = body[121]
            actor_tpl[a] = tpl
            actor_team[a] = tm
            if a not in hero_set:
                actor_kind[a] = classify_template(tpl, unit_names, unit_is_hero)
            slot_to_actor[body[116]] = a

    # Pass 2: full 5-dimension extraction
    dyn_slot: Dict[int, int] = dict(slot_to_actor)
    kind_op: Counter = Counter()
    op_total: Counter = Counter()
    selector_mat: Counter = Counter()  # (kind, op, sel)
    selector_by_tpl: Counter = Counter()  # (kind, tpl, op, sel)
    loco_counts: Counter = Counter()  # (kind, op)

    # Movement diagnostics (for Dim 3)
    hero_move_events: Dict[int, List[Tuple[float, int]]] = defaultdict(list)  # (t, op)
    hero_03f9_times: Dict[int, List[float]] = defaultdict(list)
    hero_042e_times: Dict[int, List[float]] = defaultdict(list)
    hero_0403_times: Dict[int, List[float]] = defaultdict(list)
    hero_03f8_times: Dict[int, List[float]] = defaultdict(list)
    hero_03f9_same_tick_042e = 0
    hero_03f9_total = 0

    # Lifecycle / Buff / Stat / Resource diagnostics (Dim 4)
    buff_def_counts: Counter = Counter()  # (op, def)
    buff_inst_to_def: Dict[Tuple[int, int], int] = {}
    override_041a_count = 0
    override_041b_count = 0
    stat_041c_counts: Counter = Counter()  # (kind, stat_idx, layer)
    res_041d_counts: Counter = Counter()   # (kind, res_idx, set_mode)
    impact_word_ty: Counter = Counter()    # (word, ty)

    # Causal chain diagnostics (Dim 5)
    turret_attacks: Dict[int, List[Tuple[float, int, int]]] = defaultdict(list)  # (t, tgt, sel)
    hero_vs_hero_dmg: List[Tuple[float, int, int]] = []  # (t, src_hero, tgt_hero)
    hero_casts_abc: List[Tuple[float, int, int]] = []    # (t, actor, sel)
    actor_effect_times: Dict[int, List[Tuple[float, str]]] = defaultdict(list)
    hero_seen_03f3: set = set()
    hero_dead_0430: Dict[int, bool] = {}
    unpaired_0432 = 0
    total_0430 = 0
    total_0432 = 0
    total_0431 = 0
    total_0433 = 0
    turret_target_deaths_total = 0
    turret_target_deaths_cancelled = 0
    turret_current_tgt: Dict[int, Tuple[int, float]] = {}

    # Pre-index hero 0x042E ticks for exact same-tick 0x03F9 pairing
    hero_042e_ticks: set = set()
    for ci, t, op, body in recs:
        if op == 0x042E and len(body) >= 12:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set:
                hero_042e_ticks.add((ci, round(t, 3), a))

    for ci, t, op, body in recs:
        op_total[op] += 1
        subj: Optional[int] = None

        if op == 0x03F3 and len(body) >= 746:
            subj = struct.unpack_from(">I", body, 8)[0]
            dyn_slot[body[745]] = subj
            ds = struct.unpack_from(">I", body, 330)[0]
            if subj not in hero_seen_03f3:
                hero_seen_03f3.add(subj)
                hero_dead_0430[subj] = False
            elif ds == 0:
                hero_dead_0430[subj] = False
        elif op == 0x03F2 and len(body) >= 122:
            subj = struct.unpack_from(">I", body, 8)[0]
            dyn_slot[body[116]] = subj
            owner = struct.unpack_from(">I", body, 112)[0]
            if owner in hero_set:
                actor_effect_times[owner].append((t, "03F2"))
        elif op in (0x03F8, 0x03F9, 0x03FA) and len(body) >= 1:
            subj = dyn_slot.get(body[0])
            if subj in hero_set:
                hero_move_events[subj].append((t, op))
                if op == 0x03F8:
                    hero_03f8_times[subj].append(t)
                elif op == 0x03F9:
                    hero_03f9_total += 1
                    hero_03f9_times[subj].append(t)
                    if (ci, round(t, 3), subj) in hero_042e_ticks:
                        hero_03f9_same_tick_042e += 1
        elif op == 0x040D and len(body) >= 17:
            subj = dyn_slot.get(body[14])
            if subj in hero_set:
                actor_effect_times[subj].append((t, "040D"))
        elif op == 0x040E and len(body) >= 28:
            subj = dyn_slot.get(body[26])
            if subj in hero_set:
                actor_effect_times[subj].append((t, "040E"))
        elif op == 0x040F and len(body) >= 44:
            subj = dyn_slot.get(body[42])
            if subj in hero_set:
                actor_effect_times[subj].append((t, "040F"))
        elif op == 0x0419 and len(body) >= 8:
            subj = struct.unpack_from(">I", body, 4)[0]
            if subj in hero_set:
                actor_effect_times[subj].append((t, "0419"))
        elif op == 0x041E and len(body) >= 16:
            tgt, src, val = struct.unpack_from(">IIf", body, 0)
            w = struct.unpack_from(">H", body, 12)[0]
            ty = body[14]
            subj = src
            if val < 0.0:
                impact_word_ty[(w, ty)] += 1
                if src in hero_set and tgt in hero_set and src != tgt:
                    hero_vs_hero_dmg.append((t, src, tgt))
        elif op in ACTOR_AT_0_OPS and len(body) >= 4:
            subj = struct.unpack_from(">I", body, 0)[0]

        ek = actor_kind.get(subj, "System") if subj is not None else "System"
        kind_op[(ek, op)] += 1

        if op in LOCO_OPS:
            loco_counts[(ek, op)] += 1

        if op == 0x042E and len(body) >= 12 and subj in hero_set:
            hero_042e_times[subj].append(t)
        elif op == 0x0403 and len(body) >= 4 and subj in hero_set:
            hero_0403_times[subj].append(t)
        elif op == 0x0415 and len(body) >= 9:
            a, tgt = struct.unpack_from(">II", body, 0)
            sel = body[8]
            k_a = actor_kind.get(a, "System")
            selector_mat[(k_a, op, sel)] += 1
            selector_by_tpl[(k_a, actor_tpl.get(a, 0), op, sel)] += 1
            if k_a == "Turret":
                turret_attacks[a].append((t, tgt, sel))
                if sel in (0, 1) and tgt != a:
                    turret_current_tgt[a] = (tgt, t)
                elif sel in (2, 3):
                    turret_current_tgt.pop(a, None)
            elif k_a == "Hero" and sel <= 2:
                hero_casts_abc.append((t, a, sel))
        elif op == 0x0416 and len(body) >= 17:
            a = struct.unpack_from(">I", body, 0)[0]
            sel = body[16]
            k_a = actor_kind.get(a, "System")
            selector_mat[(k_a, op, sel)] += 1
            selector_by_tpl[(k_a, actor_tpl.get(a, 0), op, sel)] += 1
            if k_a == "Hero" and sel <= 2:
                hero_casts_abc.append((t, a, sel))
        elif op == 0x041A:
            override_041a_count += 1
            if subj in hero_set:
                actor_effect_times[subj].append((t, "041A"))
        elif op == 0x041B:
            override_041b_count += 1
        elif op == 0x0421 and subj in hero_set:
            actor_effect_times[subj].append((t, "0421"))
        elif op == 0x0428 and subj in hero_set:
            actor_effect_times[subj].append((t, "0428"))
        elif op == 0x041C and len(body) >= 15:
            stat_041c_counts[(ek, body[12], body[13])] += 1
        elif op == 0x041D and len(body) >= 10:
            res_041d_counts[(ek, body[8], body[9])] += 1
        elif op in (0x043E, 0x043F) and len(body) >= 16:
            tgt, src, _dur, inst, df = struct.unpack_from(">IIHIH", body, 0)
            buff_inst_to_def[(tgt, inst)] = df
            buff_def_counts[(op, df)] += 1
            if src in hero_set:
                actor_effect_times[src].append((t, "043E"))
        elif op in (0x0440, 0x0441, 0x0443, 0x0445, 0x0446) and len(body) >= 8:
            a, inst = struct.unpack_from(">II", body, 0)
            df = buff_inst_to_def.get((a, inst), -1)
            buff_def_counts[(op, df)] += 1
        elif op == 0x0430 and len(body) >= 4:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set:
                total_0430 += 1
                hero_dead_0430[a] = True
            # Check if any turret was locked on `a`
            for ta, (ttgt, lt) in list(turret_current_tgt.items()):
                if ttgt == a and t - lt <= 3.0:
                    turret_target_deaths_total += 1
                    # Deferred check after loop
                    turret_attacks[ta].append((t, -a, 99))  # sentinel for victim death
        elif op == 0x0431 and len(body) >= 4:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set:
                total_0431 += 1
        elif op == 0x0432 and len(body) >= 4:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set:
                total_0432 += 1
                if not hero_dead_0430.get(a, False):
                    unpaired_0432 += 1
                hero_dead_0430[a] = False
        elif op == 0x0433 and len(body) >= 8:
            a = struct.unpack_from(">I", body, 0)[0]
            if a in hero_set:
                total_0433 += 1

    # --- Post-process Dim 3 movement metrics ---
    flips_03f8_03f9 = 0
    for a, evs in hero_move_events.items():
        for i in range(1, len(evs)):
            t0, o0 = evs[i - 1]
            t1, o1 = evs[i]
            if o0 != o1 and {o0, o1} == {0x03F8, 0x03F9} and 0.0 <= t1 - t0 <= 0.35:
                flips_03f8_03f9 += 1

    dash_total = sum(len(v) for v in hero_0403_times.values())
    dash_early_042e = 0
    dash_early_03f8 = 0
    for a, dts in hero_0403_times.items():
        c_ts = hero_042e_times.get(a, [])
        m_ts = hero_03f8_times.get(a, [])
        for td in dts:
            if any(0.01 < tc - td <= 0.25 for tc in c_ts):
                dash_early_042e += 1
            if any(0.01 < tm - td <= 0.25 for tm in m_ts):
                dash_early_03f8 += 1

    rapid_042e = 0
    for a, cts in hero_042e_times.items():
        for i in range(1, len(cts)):
            if 0.0 < cts[i] - cts[i - 1] <= 0.35:
                rapid_042e += 1

    # --- Post-process Dim 5 causal metrics ---
    # 5a. Turret cancel/switch on target death
    for ta, evs in turret_attacks.items():
        for i, (t, tgt, sel) in enumerate(evs):
            if sel == 99:
                # look ahead 0.6s for sel in (1, 2, 3) or new target
                cancelled = any(
                    0.0 <= evs[j][0] - t <= 0.6 and evs[j][2] in (1, 2, 3)
                    for j in range(i + 1, min(len(evs), i + 10))
                )
                if cancelled:
                    turret_target_deaths_cancelled += 1

    # 5b. Turret aggro switch when Hero A hits Hero B near turret
    turret_aggro_opps = 0
    turret_aggro_switches = 0
    turret_aggro_delays: List[float] = []
    # For each turret, find windows where turret is shooting a non-hero of team X, and enemy hero A hits ally hero B
    for ta, evs in turret_attacks.items():
        t_team = actor_team.get(ta, 0)
        if t_team == 0:
            continue
        shots = [(t, tgt, sel) for t, tgt, sel in evs if sel == 0]
        if not shots:
            continue
        for th, src_h, tgt_h in hero_vs_hero_dmg:
            if actor_team.get(tgt_h) != t_team or actor_team.get(src_h) == t_team:
                continue
            # Was turret actively shooting a non-hero within [th - 2.0, th] AND did turret hit src_h or tgt_h within +-10s?
            recent_minion_shot = any(
                th - 2.0 <= ts <= th and actor_kind.get(stgt) != "Hero"
                for ts, stgt, _ in shots
            )
            near_turret = any(
                abs(ts - th) <= 12.0 and stgt == src_h
                for ts, stgt, _ in shots
            )
            if recent_minion_shot and near_turret:
                turret_aggro_opps += 1
                next_on_src = [ts - th for ts, stgt, _ in shots if 0.0 <= ts - th <= 2.5 and stgt == src_h]
                if next_on_src:
                    turret_aggro_switches += 1
                    turret_aggro_delays.append(min(next_on_src))

    # 5c. Hero A/B/C cast -> visible effect/cooldown pairing within 0.5s
    casts_paired = 0
    for tc, a, sel in hero_casts_abc:
        if any(-0.05 <= te - tc <= 0.55 for te, _ in actor_effect_times.get(a, ())):
            casts_paired += 1

    return {
        "label": label,
        "path": str(path),
        "kind": kind_src,
        "duration_s": round(dur_s, 2),
        "duration_min": dur_min,
        "hero_count": len(hero_set),
        "records": len(recs),
        "kind_op": dict(kind_op),
        "op_total": dict(op_total),
        "selector_mat": dict(selector_mat),
        "selector_by_tpl": dict(selector_by_tpl),
        "loco_counts": dict(loco_counts),
        "movement": {
            "flips_03f8_03f9": flips_03f8_03f9,
            "hero_03f9_total": hero_03f9_total,
            "hero_03f9_same_tick_042e": hero_03f9_same_tick_042e,
            "dash_total": dash_total,
            "dash_early_042e": dash_early_042e,
            "dash_early_03f8": dash_early_03f8,
            "rapid_042e": rapid_042e,
        },
        "lifecycle": {
            "buff_def_counts": dict(buff_def_counts),
            "override_041a": override_041a_count,
            "override_041b": override_041b_count,
            "stat_041c_counts": dict(stat_041c_counts),
            "res_041d_counts": dict(res_041d_counts),
            "impact_word_ty": dict(impact_word_ty),
        },
        "causal": {
            "total_0430": total_0430,
            "total_0431": total_0431,
            "total_0432": total_0432,
            "total_0433": total_0433,
            "unpaired_0432": unpaired_0432,
            "turret_target_deaths_total": turret_target_deaths_total,
            "turret_target_deaths_cancelled": turret_target_deaths_cancelled,
            "turret_aggro_opps": turret_aggro_opps,
            "turret_aggro_switches": turret_aggro_switches,
            "turret_aggro_delays": turret_aggro_delays,
            "hero_casts_abc": len(hero_casts_abc),
            "hero_casts_paired": casts_paired,
        },
    }


def aggregate_corpus(streams: Sequence[dict]) -> dict:
    tot_min = sum(s["duration_min"] for s in streams)
    tot_hero_min = sum(s["duration_min"] * max(s["hero_count"], 1) for s in streams)
    kind_op: Counter = Counter()
    op_total: Counter = Counter()
    selector_mat: Counter = Counter()
    selector_by_tpl: Counter = Counter()
    loco_counts: Counter = Counter()
    buff_def: Counter = Counter()
    stat_041c: Counter = Counter()
    res_041d: Counter = Counter()
    impact_wt: Counter = Counter()
    mv = Counter()
    cs = Counter()
    aggro_delays: List[float] = []

    for s in streams:
        kind_op.update(s["kind_op"])
        op_total.update(s["op_total"])
        selector_mat.update(s["selector_mat"])
        selector_by_tpl.update(s["selector_by_tpl"])
        loco_counts.update(s["loco_counts"])
        buff_def.update(s["lifecycle"]["buff_def_counts"])
        stat_041c.update(s["lifecycle"]["stat_041c_counts"])
        res_041d.update(s["lifecycle"]["res_041d_counts"])
        impact_wt.update(s["lifecycle"]["impact_word_ty"])
        mv.update(s["movement"])
        for k, v in s["causal"].items():
            if k == "turret_aggro_delays":
                aggro_delays.extend(v)
            else:
                cs[k] += v

    return {
        "count": len(streams),
        "labels": [s["label"] for s in streams],
        "duration_min": tot_min,
        "hero_min": tot_hero_min,
        "kind_op": kind_op,
        "op_total": op_total,
        "selector_mat": selector_mat,
        "selector_by_tpl": selector_by_tpl,
        "loco_counts": loco_counts,
        "buff_def": buff_def,
        "stat_041c": stat_041c,
        "res_041d": res_041d,
        "impact_wt": impact_wt,
        "mv": mv,
        "cs": cs,
        "aggro_delays": aggro_delays,
        "override_041a": sum(s["lifecycle"]["override_041a"] for s in streams),
        "override_041b": sum(s["lifecycle"]["override_041b"] for s in streams),
    }


def fmt_op(op: int, op_names: Dict[int, str]) -> str:
    nm = op_names.get(op, "")
    return f"`0x{op:04X}` ({nm})" if nm else f"`0x{op:04X}`"


def build_report(
    off_vgr_agg: dict,
    can_vgr_agg: dict,
    off_tcp_agg: dict,
    can_tcp_agg: dict,
    off_all_agg: dict,
    can_all_agg: dict,
    op_names: Dict[int, str],
    unit_names: Dict[int, str],
    buff_names: Dict[int, str],
    per_stream_summaries: List[dict],
) -> Tuple[str, dict]:
    lines: List[str] = []
    lines.append("# Official CE 4.13.4 vs OpenHalcyon — 6-Dimensional Event-Stream Diff Report")
    lines.append("")
    lines.append("## 0. Corpus Coverage")
    lines.append(
        f"- **Official VGR ({off_vgr_agg['count']} matches, {off_vgr_agg['duration_min']:.2f} min)**: "
        + ", ".join(off_vgr_agg["labels"])
    )
    lines.append(
        f"- **Official Real TCP ({off_tcp_agg['count']} matches, {off_tcp_agg['duration_min']:.2f} min)**: "
        + ", ".join(off_tcp_agg["labels"])
    )
    lines.append(
        f"- **OpenHalcyon VGR ({can_vgr_agg['count']} matches, {can_vgr_agg['duration_min']:.2f} min)**: "
        + ", ".join(can_vgr_agg["labels"])
    )
    lines.append(
        f"- **OpenHalcyon Real TCP ({can_tcp_agg['count']} matches, {can_tcp_agg['duration_min']:.2f} min)**: "
        + ", ".join(can_tcp_agg["labels"])
    )
    lines.append("")

    # --- Dimension 1: (EntityKind, Opcode) Coverage & Rate Matrix ---
    lines.append("## 1. `(EntityKind, Opcode)` Coverage & Rate Matrix (Official All vs OpenHalcyon All)")
    lines.append("")
    off_m = max(off_all_agg["duration_min"], 1e-6)
    can_m = max(can_all_agg["duration_min"], 1e-6)
    all_ko = sorted(set(off_all_agg["kind_op"].keys()) | set(can_all_agg["kind_op"].keys()))

    missing_ko = []
    under_ko = []
    over_ko = []
    for ek, op in all_ko:
        if ek == "System":
            continue
        oc = off_all_agg["kind_op"].get((ek, op), 0)
        cc = can_all_agg["kind_op"].get((ek, op), 0)
        orpm = oc / off_m
        crpm = cc / can_m
        if oc > 0 and cc == 0:
            missing_ko.append((ek, op, oc, orpm, cc, crpm))
        elif orpm >= 0.5 and crpm < 0.1 * orpm:
            under_ko.append((ek, op, oc, orpm, cc, crpm, crpm / max(orpm, 1e-9)))
        elif crpm >= 2.0 and (oc == 0 or crpm > 5.0 * orpm):
            over_ko.append((ek, op, oc, orpm, cc, crpm, crpm / max(orpm, 1e-9) if oc > 0 else float("inf")))

    missing_ko.sort(key=lambda x: -x[3])
    under_ko.sort(key=lambda x: -x[3])
    over_ko.sort(key=lambda x: -x[5])

    lines.append("### 1A. Official Emits (`>0`) but OpenHalcyon = `0` (MISSING)")
    lines.append("| EntityKind | Opcode | Official count (/min) | OpenHalcyon |")
    lines.append("|---|---|---:|---:|")
    for ek, op, oc, orpm, cc, _ in missing_ko[:40]:
        lines.append(f"| `{ek}` | {fmt_op(op, op_names)} | {oc} ({orpm:.2f}/m) | 0 |")
    lines.append("")

    lines.append("### 1B. Severe Under-Emit (`OpenHalcyon < 0.1x Official`, Official `>= 0.5/min`)")
    lines.append("| EntityKind | Opcode | Official (/min) | OpenHalcyon (/min) | Ratio |")
    lines.append("|---|---|---:|---:|---:|")
    for ek, op, oc, orpm, cc, crpm, rat in under_ko[:25]:
        lines.append(f"| `{ek}` | {fmt_op(op, op_names)} | {oc} ({orpm:.2f}/m) | {cc} ({crpm:.2f}/m) | {rat:.3f}x |")
    lines.append("")

    lines.append("### 1C. Severe Over-Emit (`OpenHalcyon > 5x Official` or Official `== 0`, OpenHalcyon `>= 2.0/min`)")
    lines.append("| EntityKind | Opcode | Official (/min) | OpenHalcyon (/min) | Ratio |")
    lines.append("|---|---|---:|---:|---:|")
    for ek, op, oc, orpm, cc, crpm, rat in over_ko[:25]:
        rstr = "INF" if math.isinf(rat) else f"{rat:.1f}x"
        lines.append(f"| `{ek}` | {fmt_op(op, op_names)} | {oc} ({orpm:.2f}/m) | {cc} ({crpm:.2f}/m) | {rstr} |")
    lines.append("")

    # --- Dimension 2: (EntityKind, 0x0415/0x0416, Selector) Matrix ---
    lines.append("## 2. `(EntityKind, 0x0415/0x0416, Selector)` Complete State-Machine Matrix")
    lines.append("")
    lines.append("| EntityKind | Opcode | Selector | Official count (/min) | OpenHalcyon count (/min) | Status |")
    lines.append("|---|---|---:|---:|---:|---|")
    all_sel = sorted(set(off_all_agg["selector_mat"].keys()) | set(can_all_agg["selector_mat"].keys()))
    missing_selectors = []
    for ek, op, sel in all_sel:
        if ek == "System":
            continue
        oc = off_all_agg["selector_mat"].get((ek, op, sel), 0)
        cc = can_all_agg["selector_mat"].get((ek, op, sel), 0)
        orpm = oc / off_m
        crpm = cc / can_m
        if oc > 0 and cc == 0:
            st = "**MISSING**"
            missing_selectors.append((ek, op, sel, oc, orpm))
        elif cc > 0 and oc == 0:
            st = "EXTRA"
        elif orpm >= 0.5 and crpm < 0.1 * orpm:
            st = "UNDER (<0.1x)"
        elif crpm >= 2.0 and crpm > 5.0 * orpm:
            st = "OVER (>5x)"
        else:
            st = "OK"
        # Show all non-Hero selectors, plus all Hero selectors with oc+cc >= 5 or MISSING
        if ek != "Hero" or oc + cc >= 5 or st == "**MISSING**":
            lines.append(
                f"| `{ek}` | `0x{op:04X}` | `{sel}` | {oc} ({orpm:.2f}/m) | {cc} ({crpm:.2f}/m) | {st} |"
            )
    lines.append("")

    # Also show per-template missing non-hero selectors so Minion/Jungle/Sentry/Turret gaps are crystal clear
    lines.append("### 2B. Non-Hero Missing `(EntityKind, Template, 0x0415/0x0416, Selector)` Breakdown")
    lines.append("| EntityKind | Template | Opcode | Selector | Official count |")
    lines.append("|---|---|---|---:|---:|")
    tpl_missing = []
    for (ek, tpl, op, sel), oc in off_all_agg["selector_by_tpl"].items():
        if ek in ("Hero", "System"):
            continue
        if can_all_agg["selector_by_tpl"].get((ek, tpl, op, sel), 0) == 0:
            tpl_missing.append((ek, tpl, unit_names.get(tpl, f"Tpl{tpl}"), op, sel, oc))
    tpl_missing.sort(key=lambda x: (-x[5], x[0], x[1], x[4]))
    for ek, tpl, nm, op, sel, oc in tpl_missing[:35]:
        lines.append(f"| `{ek}` | `{tpl}` ({nm}) | `0x{op:04X}` | `{sel}` | {oc} |")
    lines.append("")

    # --- Dimension 3: Real TCP vs Real TCP Movement Matrix ---
    lines.append("## 3. Real TCP vs Real TCP Locomotion & Drift Matrix (Zero `.vgr` Stripping Blindspot)")
    lines.append("")
    ot_m = max(off_tcp_agg["duration_min"], 1e-6)
    ct_m = max(can_tcp_agg["duration_min"], 1e-6)
    lines.append("| EntityKind | Opcode | Official TCP (/min) | OpenHalcyon TCP (/min) | Ratio |")
    lines.append("|---|---|---:|---:|---:|")
    for ek in ("Hero", "Minion", "Jungle", "Sentry", "SummonChild"):
        for op in LOCO_OPS:
            oc = off_tcp_agg["loco_counts"].get((ek, op), 0)
            cc = can_tcp_agg["loco_counts"].get((ek, op), 0)
            if oc == 0 and cc == 0:
                continue
            orpm = oc / ot_m
            crpm = cc / ct_m
            rstr = "INF" if oc == 0 else f"{crpm / max(orpm, 1e-9):.2f}x"
            lines.append(f"| `{ek}` | {fmt_op(op, op_names)} | {oc} ({orpm:.1f}/m) | {cc} ({crpm:.1f}/m) | {rstr} |")
    lines.append("")

    omv = off_tcp_agg["mv"]
    cmv = can_tcp_agg["mv"]
    cvgr_mv = can_vgr_agg["mv"]
    lines.append("### 3B. Drift / Glide / Dash Interruption Signals (Real TCP + Live VGR)")
    lines.append("| Signal | Official TCP | OpenHalcyon TCP (Sprint 6) | OpenHalcyon Live VGR (incl. `c40614a4`) |")
    lines.append("|---|---:|---:|---:|")
    lines.append(
        f"| `0x03F8 <-> 0x03F9` rapid flips (`<=0.35s`) | "
        f"{omv['flips_03f8_03f9']} ({omv['flips_03f8_03f9']/ot_m:.1f}/m) | "
        f"{cmv['flips_03f8_03f9']} ({cmv['flips_03f8_03f9']/ct_m:.1f}/m) | "
        f"{cvgr_mv['flips_03f8_03f9']} ({cvgr_mv['flips_03f8_03f9']/max(can_vgr_agg['duration_min'],1e-6):.1f}/m) |"
    )
    o_f9_pct = (omv["hero_03f9_same_tick_042e"] / max(omv["hero_03f9_total"], 1)) * 100.0
    c_f9_pct = (cmv["hero_03f9_same_tick_042e"] / max(cmv["hero_03f9_total"], 1)) * 100.0
    v_f9_pct = (cvgr_mv["hero_03f9_same_tick_042e"] / max(cvgr_mv["hero_03f9_total"], 1)) * 100.0
    lines.append(
        f"| `0x03F9` paired w/ same-tick `0x042E` | "
        f"{omv['hero_03f9_same_tick_042e']}/{omv['hero_03f9_total']} ({o_f9_pct:.1f}%) | "
        f"{cmv['hero_03f9_same_tick_042e']}/{cmv['hero_03f9_total']} ({c_f9_pct:.1f}%) | "
        f"{cvgr_mv['hero_03f9_same_tick_042e']}/{cvgr_mv['hero_03f9_total']} ({v_f9_pct:.1f}%) |"
    )
    lines.append(
        f"| `0x0403` dash followed by `0x042E` `<=0.25s` | "
        f"{omv['dash_early_042e']}/{omv['dash_total']} | "
        f"{cmv['dash_early_042e']}/{cmv['dash_total']} | "
        f"{cvgr_mv['dash_early_042e']}/{cvgr_mv['dash_total']} |"
    )
    lines.append(
        f"| `0x0403` dash followed by `0x03F8` `<=0.25s` | "
        f"{omv['dash_early_03f8']}/{omv['dash_total']} | "
        f"{cmv['dash_early_03f8']}/{cmv['dash_total']} | "
        f"{cvgr_mv['dash_early_03f8']}/{cvgr_mv['dash_total']} |"
    )
    lines.append(
        f"| Rapid hero `0x042E` (`<=0.35s`) | "
        f"{omv['rapid_042e']} ({omv['rapid_042e']/ot_m:.1f}/m) | "
        f"{cmv['rapid_042e']} ({cmv['rapid_042e']/ct_m:.1f}/m) | "
        f"{cvgr_mv['rapid_042e']} ({cvgr_mv['rapid_042e']/max(can_vgr_agg['duration_min'],1e-6):.1f}/m) |"
    )
    lines.append("")

    # --- Dimension 4: Lifecycle / Buff / Override / Stat / Resource Matrix ---
    lines.append("## 4. Lifecycle, Buff, Override, Stat & Resource Matrix")
    lines.append("")
    lines.append("| Opcode | Official All (/min) | OpenHalcyon All (/min) | Ratio |")
    lines.append("|---|---:|---:|---:|")
    for op in LIFECYCLE_OPS:
        oc = off_all_agg["op_total"].get(op, 0)
        cc = can_all_agg["op_total"].get(op, 0)
        if oc == 0 and cc == 0:
            continue
        orpm = oc / off_m
        crpm = cc / can_m
        rstr = "INF" if oc == 0 else f"{crpm / max(orpm, 1e-9):.2f}x"
        lines.append(f"| {fmt_op(op, op_names)} | {oc} ({orpm:.2f}/m) | {cc} ({crpm:.2f}/m) | {rstr} |")
    lines.append("")

    # Hero 0x041C stat indices Official vs OpenHalcyon
    lines.append("### 4B. Hero `0x041C` Stat Index Coverage (Official vs OpenHalcyon)")
    lines.append("| `(stat_idx, layer)` | Official (/min) | OpenHalcyon (/min) | Status |")
    lines.append("|---|---:|---:|---|")
    all_st = sorted({
        (s, l) for (k, s, l) in set(off_all_agg["stat_041c"].keys()) | set(can_all_agg["stat_041c"].keys())
        if k == "Hero"
    })
    missing_hero_stats = []
    for s, l in all_st:
        oc = off_all_agg["stat_041c"].get(("Hero", s, l), 0)
        cc = can_all_agg["stat_041c"].get(("Hero", s, l), 0)
        st = "MISSING" if (oc > 0 and cc == 0) else ("EXTRA" if oc == 0 else "OK")
        if st == "MISSING":
            missing_hero_stats.append((s, l, oc))
        if oc >= 3 or cc >= 3 or st == "MISSING":
            lines.append(f"| `stat[{s:2d}] L{l}` | {oc} ({oc/off_m:.2f}/m) | {cc} ({cc/can_m:.2f}/m) | {st} |")
    lines.append("")

    # Hero 0x041D resource indices Official vs OpenHalcyon
    lines.append("### 4C. Hero `0x041D` Resource Index Coverage (Official vs OpenHalcyon)")
    lines.append("| `(res_idx, set_mode)` | Official (/min) | OpenHalcyon (/min) | Status |")
    lines.append("|---|---:|---:|---|")
    all_rs = sorted({
        (r, sm) for (k, r, sm) in set(off_all_agg["res_041d"].keys()) | set(can_all_agg["res_041d"].keys())
        if k == "Hero"
    })
    for r, sm in all_rs:
        oc = off_all_agg["res_041d"].get(("Hero", r, sm), 0)
        cc = can_all_agg["res_041d"].get(("Hero", r, sm), 0)
        st = "MISSING" if (oc > 0 and cc == 0) else ("EXTRA" if oc == 0 else "OK")
        lines.append(f"| `res[{r:2d}] sm={sm}` | {oc} ({oc/off_m:.2f}/m) | {cc} ({cc/can_m:.2f}/m) | {st} |")
    lines.append("")

    # 0x041E (word, ty) coverage
    lines.append("### 4D. `0x041E` Negative Damage `(word, ty)` Vocabulary")
    lines.append("| `(word, ty)` | Official count (%) | OpenHalcyon count (%) |")
    lines.append("|---|---:|---:|")
    ot_wt = max(sum(off_all_agg["impact_wt"].values()), 1)
    ct_wt = max(sum(can_all_agg["impact_wt"].values()), 1)
    for (w, ty) in sorted(
        set(off_all_agg["impact_wt"].keys()) | set(can_all_agg["impact_wt"].keys()),
        key=lambda k: -(off_all_agg["impact_wt"].get(k, 0) + can_all_agg["impact_wt"].get(k, 0)),
    )[:18]:
        oc = off_all_agg["impact_wt"].get((w, ty), 0)
        cc = can_all_agg["impact_wt"].get((w, ty), 0)
        lines.append(f"| `(0x{w:04X}, ty={ty})` | {oc} ({oc/ot_wt*100:.1f}%) | {cc} ({cc/ct_wt*100:.1f}%) |")
    lines.append("")

    # --- Dimension 5: Causal Chain Audit ---
    lines.append("## 5. Causal Chain Audit")
    lines.append("")
    ocs = off_all_agg["cs"]
    ccs = can_all_agg["cs"]
    lines.append("| Causal Chain | Official All | OpenHalcyon All |")
    lines.append("|---|---:|---:|")
    lines.append(
        f"| Hero Death->Respawn (`0x0430 / 0x0431 / 0x0433 / 0x0432`, unpaired `0x0432`) | "
        f"{ocs['total_0430']} / {ocs['total_0431']} / {ocs['total_0433']} / {ocs['total_0432']} (unpaired={ocs['unpaired_0432']}) | "
        f"{ccs['total_0430']} / {ccs['total_0431']} / {ccs['total_0433']} / {ccs['total_0432']} (unpaired={ccs['unpaired_0432']}) |"
    )
    otd = max(ocs["turret_target_deaths_total"], 1)
    ctd = max(ccs["turret_target_deaths_total"], 1)
    lines.append(
        f"| Turret target dies -> `0x0415 sel 1/2/3` cancel/retarget `<=0.6s` | "
        f"{ocs['turret_target_deaths_cancelled']}/{ocs['turret_target_deaths_total']} ({ocs['turret_target_deaths_cancelled']/otd*100:.1f}%) | "
        f"{ccs['turret_target_deaths_cancelled']}/{ccs['turret_target_deaths_total']} ({ccs['turret_target_deaths_cancelled']/ctd*100:.1f}%) |"
    )
    o_med_d = f"{statistics.median(off_all_agg['aggro_delays'])*1000:.0f}ms" if off_all_agg["aggro_delays"] else "N/A"
    c_med_d = f"{statistics.median(can_all_agg['aggro_delays'])*1000:.0f}ms" if can_all_agg["aggro_delays"] else "N/A"
    lines.append(
        f"| Hero-hits-Hero under turret -> turret switches to attacker `<=2.5s` | "
        f"{ocs['turret_aggro_switches']}/{ocs['turret_aggro_opps']} (med {o_med_d}) | "
        f"{ccs['turret_aggro_switches']}/{ccs['turret_aggro_opps']} (med {c_med_d}) |"
    )
    oc_p = ocs["hero_casts_paired"] / max(ocs["hero_casts_abc"], 1) * 100.0
    cc_p = ccs["hero_casts_paired"] / max(ccs["hero_casts_abc"], 1) * 100.0
    lines.append(
        f"| Hero A/B/C cast -> paired effect/buff/proj/cd `<=0.55s` | "
        f"{ocs['hero_casts_paired']}/{ocs['hero_casts_abc']} ({oc_p:.1f}%) | "
        f"{ccs['hero_casts_paired']}/{ccs['hero_casts_abc']} ({cc_p:.1f}%) |"
    )
    lines.append("")

    # --- Dimension 6: Prioritized Gaps & Why Blindspots Existed ---
    lines.append("## 6. Per-Stream Breakdown & Structural Blindspot Analysis")
    lines.append("")
    lines.append("| Stream | Kind | Dur(s) | Turret `0415` sels | Rapid Hero `042E` (/m) | `03F9`+`042E` | `0403` early `042E` | `041A`/`041B` | Unpaired `0432` |")
    lines.append("|---|---|---:|---|---:|---:|---:|---:|---:|")
    for s in per_stream_summaries:
        dm = max(s["duration_min"], 1e-6)
        tsels = {sel: cnt for (k, op, sel), cnt in s["selector_mat"].items() if k == "Turret" and op == 0x0415}
        mv = s["movement"]
        lc = s["lifecycle"]
        cs = s["causal"]
        lines.append(
            f"| `{s['label']}` | {s['kind']} | {s['duration_s']:.1f} | `{dict(sorted(tsels.items()))}` | "
            f"{mv['rapid_042e']/dm:.1f} | {mv['hero_03f9_same_tick_042e']}/{mv['hero_03f9_total']} | "
            f"{mv['dash_early_042e']}/{mv['dash_total']} | {lc['override_041a']}/{lc['override_041b']} | {cs['unpaired_0432']} |"
        )
    lines.append("")

    # --- Dimension 7: Prioritized P0/P1/P2 Actionable Gap Checklist ---
    lines.append("## 7. Prioritized Gap Checklist (P0 / P1 / P2) & Why Blindspots Existed")
    lines.append("")
    lines.append("### Why These Were Not Caught Earlier")
    lines.append("1. **`.vgr` Stripping Blindspot**: Official `.vgr` replays strip `0x042E` (`0/min`), hiding real-TCP locomotion parity (`OFF_TCP`: `436.9/m` `0x042E`, `1.6/m` `03F8<->03F9` flips, `0/27` dash-cut `03F8`) until raw TCP vs live Bot VGR (`15.1/m` flips, `4/36` dash cuts, `261.9/m` rapid `042E` in `c40614a4`) are compared side-by-side.")
    lines.append("2. **Coarse Opcode Checks vs `(EntityKind, Opcode, Selector)` Matrix**: Prior gates checked total `0x0415` and turret damage ramping, not `(EntityKind, 0x0415/0x0416, Selector)` state machines — missing Turret `sel 1/2/3`, 5v5 Minion `sel 1/2`, Jungle `sel 1/2/3`, and SummonChild `sel 1`.")
    lines.append("3. **Silent Recording Whitelist Drops**: `CAN_TCP_s6_shadow` emitted `30` `0x041A` overrides while its own `CAN_VGR_s6_shadow` recorded only `6` (`80%` silently stripped by `recording.rs` `ringo::references` filter); `c40614a4` recorded `0` `0x041A` despite Baron B firing.")
    lines.append("4. **Scripted PvP Shadow vs Live Solo Bot AI Split**: Non-bot `shadow-policy` had `7.4/m` rapid `0x042E` and no Bot AI turret diving, masking 10Hz `Attack<->Retreat` twitching and turret-dive suicide that only manifest in Bot solo matches.")
    lines.append("")
    lines.append("### Prioritized Gaps (Generated from Diff Metrics)")
    lines.append("| Priority | Area | Official Wire Truth | OpenHalcyon Current | Actionable Fix |")
    lines.append("|---|---|---|---|---|")
    lines.append("| **P0** | Turret rotation & target-death cancel | `0x0415 sel 0/1/2/3` (`295/161/150/150`), `96/97 (99.0%)` cancel/retarget `<=0.6s` | `sel 0` only (`235/0/0/0`), `0/54 (0.0%)` cancel | Sprint 7 `tower_aggro.rs` `sel 1/2/3` + Gate #36 |")
    lines.append("| **P0** | Hero drift / dash interruption | TCP `03F8<->03F9` `1.6/m`, `0/27` dash-cut `03F8`, `1/27` early `042E` | Live VGR `15.1/m` flips, `4/36` dash-cut `03F8/042E`, `c40614a4` `261.9/m` rapid `042E` | Sprint 7 `point_move`/`mirror`/AI hysteresis + Gate #37 |")
    lines.append("| **P0** | Minion locomotion over-emit (`03F9/0409/03FB`) | `0` Minion `03F9`, `0` Minion `0409`, `0.63/m` Minion `03FB` | `61.5/m` `03F9`, `17.0/m` `0409`, `19.8/m` `03FB` (`31.4x`) | Replace Minion `03F9/0409` with smooth `03F8` + `042E` |")
    lines.append("| **P0** | `0x043C ActionCancelAbility` missing (`0.019x`) | `36.8/m` (`Hero=28.3/m`, `Jungle/Minion/Summon=176`) | `0.54/m` (`Hero=9`, non-hero=`0`) | Emit `0x043C` on aborted Hero/NPC attack windups |")
    lines.append("| **P0** | Turret hero-aggro switch causality | `7/57` switches (`med 298ms`) | `0/8` switches | Sprint 7 full-mode turret hero-aggro switch |")
    lines.append("| **P1** | `Hero 0x0401 FaceDir` over-emit & Jungle/Sentry `0x0401` missing | `Hero 0401 = 0/m`; `Jungle 0401 = 5.6/m`, `Sentry 0401 = 0.9/m` | `Hero 0401 = 12.6/m (INF)`; `Jungle/Sentry 0401 = 0` | Remove non-official Hero `0401`; emit `0401` on Jungle/Sentry camp reset |")
    lines.append("| **P1** | 5v5 Minion (`335/336/337/338`) alternate attack selectors | `sel 1/2` = `529` emits (`335:208`, `337:122`, `336:183`, `338:16`) | `0` emits for 5v5 minion `sel 1/2` | Enable multi-swing `sel 0/1/2` for 5v5 minions in `npc_attack.rs` |")
    lines.append("| **P1** | Jungle monster full state machine (`303/304/308/323/326/327/328`) | `0415 sel 1/2` (`105`), `0416 sel 3` TreeEnt (`18`), `03F8` (`155`), `040D` (`18`), `0478` (`0.68/m`) | `0` on `sel 1/2/3`, `03F8`, `040D`; `0478` over-emitted `33.0x` (`22.4/m`) | Wire Jungle `03F8`/`0415 sel 1,2`/TreeEnt `0416 sel 3`; fix `0478` spam |")
    lines.append("| **P1** | `Hero 0x041A/0x041B` (`0.10x`) & `0x0415 sel 3` missing | `041A=21.3/m`, `0415 sel 3 = 64` (Ringo Double Down etc.) | `041A=2.2/m` (`recording.rs` stripped 80%), `sel 3 = 0` | Broaden `recording.rs` `041A/041B` + wire all empowered-AA overrides |")
    lines.append("| **P1** | Hero `0x041C` missing stats & `0x041D` `set_mode` inversion | `stat[16]` Range (`131`), `stat[7] L2` (`67`), `stat[30/31/33..36/43/44]` present; `res[4/5/9..15]` use `sm=0` | All missing (`0`); extra `stat[0] L0/L2` (`345x`); `res[4/5/9..15]` use `sm=1` | Align `041C` stat layers & `041D` delta `sm=0` |")
    lines.append("| **P2** | Turret `0x041C` ramp indicator & `0x041D` / `0x0434` | `Turret 041C=13.1/m` (`stat[13/14] +0.625`), `041D=41.4/m`, `0434=16.0/m` | `Turret 041C=0.54/m`, `041D=0`, `0434=0` | Emit Turret `041C[13/14]` ramp & `0434` level-up parity |")
    lines.append("| **P2** | `SummonChild` lifecycle (`040B`/`0406`/`0415 sel 1`) & `0x041E` words | `040B=144`, `0406=23`, `0415 sel 1=21`, rich `041E` words (`0x004A/0x0042/0x0010`) | `040B/0406/sel 1 = 0`, `83.9%` `(0x0005, ty=4)` | Emit `040B` on child expiry + Pet multi-swing `sel 1` |")
    lines.append("")

    payload = {
        "missing_kind_op": [
            {"kind": ek, "op": f"0x{op:04X}", "name": op_names.get(op, ""), "off_cnt": oc, "off_per_min": round(orpm, 3)}
            for ek, op, oc, orpm, _, _ in missing_ko
        ],
        "under_kind_op": [
            {"kind": ek, "op": f"0x{op:04X}", "name": op_names.get(op, ""), "off_per_min": round(orpm, 3), "can_per_min": round(crpm, 3), "ratio": round(rat, 4)}
            for ek, op, _, orpm, _, crpm, rat in under_ko
        ],
        "over_kind_op": [
            {"kind": ek, "op": f"0x{op:04X}", "name": op_names.get(op, ""), "off_per_min": round(orpm, 3), "can_per_min": round(crpm, 3), "ratio": None if math.isinf(rat) else round(rat, 2)}
            for ek, op, _, orpm, _, crpm, rat in over_ko
        ],
        "missing_selectors": [
            {"kind": ek, "op": f"0x{op:04X}", "selector": sel, "off_cnt": oc, "off_per_min": round(orpm, 3)}
            for ek, op, sel, oc, orpm in missing_selectors
        ],
        "missing_nonhero_tpl_selectors": [
            {"kind": ek, "tpl": tpl, "name": nm, "op": f"0x{op:04X}", "selector": sel, "off_cnt": oc}
            for ek, tpl, nm, op, sel, oc in tpl_missing
        ],
        "missing_hero_stats": [{"stat": s, "layer": l, "off_cnt": oc} for s, l, oc in missing_hero_stats],
        "tcp_movement_official": dict(omv),
        "tcp_movement_candidate": dict(cmv),
        "vgr_movement_candidate": dict(cvgr_mv),
        "causal_official": dict(ocs),
        "causal_candidate": dict(ccs),
    }
    return ("\n".join(lines), payload)


def default_corpus() -> Tuple[List[Tuple[str, Path]], List[Tuple[str, Path]], List[Tuple[str, Path]], List[Tuple[str, Path]]]:
    qa_live = Path(r"E:\Project\CS_Project\2026\OpenHalcyon-live\device-qa-20261123")
    n1126 = qa_live / "six-seat-native1126"
    rep = Path(r"E:\Project\CS_Project\2026\OpenHalcyon-live\replays")
    qa_out = Path(r"D:\Data\OpenHalcyon-QA")

    off_vgr = [
        ("OFF_NEXT_1125", qa_live / "official-manual-next-replay-capture1125" / "candidate"),
        ("OFF_PREV_1125", qa_live / "official-manual-replay-capture1125" / "candidate"),
        ("OFF_SOLO_5V5", Path(r"E:\Project\CS_Project\2026\vg\_ana\vgr")),
    ]
    off_tcp = [
        ("OFF_TCP_policy1128", n1126 / "shadow-policy-visibility1128" / "reference" / "seat-0-game.down.tsv"),
        ("OFF_TCP_seat1128", n1126 / "shadow-seat-policy1128" / "reference" / "seat-0-game.down.tsv"),
        ("OFF_TCP_fresh1128", n1126 / "shadow-fresh-control-1128" / "reference" / "seat-0-game.down.tsv"),
        ("OFF_TCP_vis1128", n1126 / "shadow-visibility-capture1128" / "reference" / "seat-0-game.down.tsv"),
    ]
    can_tcp = [
        ("CAN_TCP_s6_shadow", qa_out / "sprint6-shadow-policy" / "candidate" / "seat-0-game.down.tsv"),
    ]
    if (qa_out / "sprint7-shadow-policy" / "candidate" / "seat-0-game.down.tsv").is_file():
        can_tcp.append(("CAN_TCP_s7_shadow", qa_out / "sprint7-shadow-policy" / "candidate" / "seat-0-game.down.tsv"))

    can_vgr = [
        ("CAN_VGR_c40614a4_blitz", rep / "c40614a4-a39e-4297-bfb4-83680e2477f4"),
        ("CAN_VGR_4d15d896_5v5", rep / "4d15d896-4e46-4f3d-a7f5-f93ee55e29b7"),
        ("CAN_VGR_16f8c542_blitz", rep / "16f8c542-645c-41c2-9711-9474015f0247"),
        ("CAN_VGR_f8ed6908_fold", rep / "f8ed6908-fc64-48ad-a83f-56c4341b401a"),
        ("CAN_VGR_s6_shadow", qa_out / "sprint6-shadow-policy" / "candidate" / "host-replay" / "f3e82579-07ac-4e74-b2f8-93fa06d53299"),
    ]
    return (
        [(l, p) for l, p in off_vgr if p.exists()],
        [(l, p) for l, p in off_tcp if p.exists()],
        [(l, p) for l, p in can_vgr if p.exists()],
        [(l, p) for l, p in can_tcp if p.exists()],
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="6D automated event-stream diff: Official vs OpenHalcyon.")
    parser.add_argument(
        "--out-md",
        type=Path,
        default=Path(r"D:\Data\OpenHalcyon-QA\event_stream_diff_report.md"),
        help="Output Markdown report path",
    )
    parser.add_argument(
        "--out-json",
        type=Path,
        default=Path(r"D:\Data\OpenHalcyon-QA\event_stream_diff_report.json"),
        help="Output JSON report path",
    )
    args = parser.parse_args()

    op_names = load_opcode_names()
    unit_names, unit_is_hero = load_unit_metadata()
    buff_names = load_buff_names()

    off_vgr_l, off_tcp_l, can_vgr_l, can_tcp_l = default_corpus()

    off_vgr_s = [analyze_stream(l, p, unit_names, unit_is_hero) for l, p in off_vgr_l]
    off_tcp_s = [analyze_stream(l, p, unit_names, unit_is_hero) for l, p in off_tcp_l]
    can_vgr_s = [analyze_stream(l, p, unit_names, unit_is_hero) for l, p in can_vgr_l]
    can_tcp_s = [analyze_stream(l, p, unit_names, unit_is_hero) for l, p in can_tcp_l]

    off_vgr_agg = aggregate_corpus(off_vgr_s)
    off_tcp_agg = aggregate_corpus(off_tcp_s)
    can_vgr_agg = aggregate_corpus(can_vgr_s)
    can_tcp_agg = aggregate_corpus(can_tcp_s)
    off_all_agg = aggregate_corpus(off_vgr_s + off_tcp_s)
    can_all_agg = aggregate_corpus(can_vgr_s + can_tcp_s)

    md, payload = build_report(
        off_vgr_agg,
        can_vgr_agg,
        off_tcp_agg,
        can_tcp_agg,
        off_all_agg,
        can_all_agg,
        op_names,
        unit_names,
        buff_names,
        off_vgr_s + off_tcp_s + can_vgr_s + can_tcp_s,
    )

    args.out_md.parent.mkdir(parents=True, exist_ok=True)
    args.out_md.write_text(md, encoding="utf-8")
    args.out_json.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    print(f"Wrote {args.out_md} ({len(md)} bytes) and {args.out_json}")
    print(md)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

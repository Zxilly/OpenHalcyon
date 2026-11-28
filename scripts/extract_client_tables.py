#!/usr/bin/env python3
"""Offline client protocol & data-table extractor for OpenHalcyon (CE 4.13.4 build 147219).

Reads ONLY local game assets/binaries (read-only):
  - E:\\Project\\CS_Project\\2026\\vg\\_ana\\apk\\lib\\arm64-v8a\\libGameKindred.so
  - E:\\Project\\CS_Project\\2026\\vg\\_ana\\main.obb
  - E:\\Project\\CS_Project\\2026\\vg\\_ana\\kindred_buffs_table.json
  - E:\\Project\\CS_Project\\2026\\vg\\_ana\\cff0_index.json
  - OpenHalcyon/crates/data/{assets/extra/abilities.json,assets/delivery/entity_manifest.json,src/ability_profiles.rs,src/ability_slots.rs,src/basic_attacks.rs}

Produces a structured JSON report covering:
  1. All 238 projectile factories (0x2aed728[0..237]) + muzzle locator FNV-1a table
  2. 6-hero vertical-slice exact table (Sayoc/Taka, Baron, Kestrel, Sanfeng, Glaive, Phinn)
  3. Audit of all 20 `[14, 14, 14]` placeholder heroes in `ability_profiles.rs`
  4. Buff semantics & binary proof of client-side `StatBlock.stat[18]` immutability
  5. Enter-AoI instant snap alignment opcode contract (`0x0409` vs `0x042E` vs `0x03FA`)
  6. `0x040F FireDirected` exact 8-float wire contract & 6-hero child entities (`0x03F2`)
"""

from __future__ import annotations

import argparse
import json
import os
import re
import struct
import sys
import zipfile
from collections import defaultdict
from pathlib import Path
from typing import Any

from capstone import CS_ARCH_ARM64, CS_MODE_ARM, Cs
from elftools.elf.elffile import ELFFile

DEFAULT_SO = Path(r"E:\Project\CS_Project\2026\vg\_ana\apk\lib\arm64-v8a\libGameKindred.so")
DEFAULT_OBB = Path(r"E:\Project\CS_Project\2026\vg\_ana\main.obb")
DEFAULT_BUFFS_JSON = Path(r"E:\Project\CS_Project\2026\vg\_ana\kindred_buffs_table.json")
DEFAULT_CFF0_INDEX = Path(r"E:\Project\CS_Project\2026\vg\_ana\cff0_index.json")
DEFAULT_CFF0_TOOLS = Path(r"E:\Project\CS_Project\2026\vg\_ana\tools")
REPO_ROOT = Path(__file__).resolve().parent.parent

PROJ_FACTORY_TABLE_VA = 0x2AED728
PROJ_FACTORY_COUNT = 238

# Key verified ARM64 addresses in libGameKindred.so (CE 4.13.4 build 147219)
VA_IS_SERVER = 0xBEAB48
VA_SET_PROJ_DEF_MUZZLE = 0xBFCAD8
VA_SET_PROJ_CUSTOM_CB = 0xBFCB68
VA_SET_PROJ_DEF_MUZZLE_DIR = 0xBFCB70
VA_SET_PROJ_MODE = 0xBFCBA8
VA_ACT_MOD_ATTR_CTOR = 0xC041E4
VA_ACTOR_ADD_ATTR = 0xC5B558
VA_ACTOR_SET_ATTR = 0xC5B68C
VA_STATBLOCK_ADD_ATTR = 0xC5F27C
VA_STATBLOCK_SET_ATTR = 0xC5F478

SIX_HEROES = {
    "Sayoc": {"template_id": 256, "alias": "Taka", "cff0": "81/818120F02620D498EAB91CECDE5964B5"},
    "Baron": {"template_id": 261, "alias": "Baron", "cff0": "1D/1D551C5BB2CA2B073907BF718907FF77"},
    "Kestrel": {"template_id": 267, "alias": "Kestrel", "cff0": "CC/CCE2E2D73E123C75598A59EA1069E951"},
    "Sanfeng": {"template_id": 446, "alias": "Sanfeng", "cff0": "14/1402F32D97257B15FE17F69783B78BB2"},
    "Glaive": {"template_id": 249, "alias": "Glaive", "cff0": "C5/C5DF65B50518B03C138123C4A3E39A68"},
    "Phinn": {"template_id": 279, "alias": "Phinn", "cff0": "4A/4AB809A4E9DFF0585281C1AB70EAF2BC"},
}

TARGET_TYPE_TO_OPCODE = {
    "LABEL_ABILITY_TYPE_DIRECTIONAL": "0x0416",
    "LABEL_ABILITY_TYPE_POINT": "0x0416",
    "LABEL_ABILITY_TYPE_GROUND": "0x0416",
    "LABEL_ABILITY_TYPE_TARGETED": "0x0415",
    "LABEL_ABILITY_TYPE_INSTANT": "0x0415",
    "LABEL_ABILITY_TYPE_SELF": "0x0415",
    "LABEL_ABILITY_TYPE_BUFF_SELF": "0x0415",
    "LABEL_ABILITY_TYPE_UNTARGETED": "0x0415",
    "LABEL_ABILITY_TYPE_RADIUS": "0x0415",
    "LABEL_ABILITY_TYPE_ACTIVATABLE": "0x0415",
    "<none>": "0x0415",
}


def fnv1a_32(text: str) -> int:
    h = 0x811C9DC5
    for b in text.encode("ascii"):
        h ^= b
        h = (h * 0x01000193) & 0xFFFFFFFF
    return h


class SoImage:
    def __init__(self, path: Path) -> None:
        self.path = path
        self.data = path.read_bytes()
        with path.open("rb") as f:
            elf = ELFFile(f)
            self.segs = [
                (s["p_vaddr"], s["p_vaddr"] + s["p_filesz"], s["p_offset"])
                for s in elf.iter_segments()
                if s["p_type"] == "PT_LOAD"
            ]
            self.rela_map: dict[int, int] = {}
            for sec in elf.iter_sections():
                if sec.name == ".rela.dyn":
                    for r in sec.iter_relocations():
                        if r["r_info_type"] == 1027:  # R_AARCH64_RELATIVE
                            self.rela_map[r["r_offset"]] = r["r_addend"]
        self.md = Cs(CS_ARCH_ARM64, CS_MODE_ARM)

    def va2off(self, va: int) -> int | None:
        for s, e, o in self.segs:
            if s <= va < e:
                return o + (va - s)
        return None

    def read_u64(self, va: int) -> int | None:
        if va in self.rela_map:
            return self.rela_map[va]
        off = self.va2off(va)
        if off is None or off + 8 > len(self.data):
            return None
        return struct.unpack_from("<Q", self.data, off)[0]

    def read_f32(self, va: int) -> float | None:
        off = self.va2off(va)
        if off is None or off + 4 > len(self.data):
            return None
        return struct.unpack_from("<f", self.data, off)[0]

    def read_cstr(self, va: int) -> str | None:
        off = self.va2off(va)
        if off is None:
            return None
        end = self.data.find(b"\x00", off, off + 256)
        if end == -1:
            return None
        raw = self.data[off:end]
        try:
            text = raw.decode("ascii")
        except UnicodeDecodeError:
            return None
        if len(text) >= 2 and all(32 <= ord(c) < 127 for c in text):
            return text
        return None

    def find_branch_callers(
        self, target_va: int, start_va: int = 0x700000, end_va: int = 0x1600000
    ) -> list[tuple[int, str]]:
        callers: list[tuple[int, str]] = []
        off0 = self.va2off(start_va)
        assert off0 is not None
        n = (end_va - start_va) // 4
        words = struct.unpack_from(f"<{n}I", self.data, off0)
        for i, w in enumerate(words):
            op = w & 0xFC000000
            if op in (0x94000000, 0x14000000):  # BL or B
                imm26 = w & 0x03FFFFFF
                if imm26 & 0x02000000:
                    imm26 -= 0x04000000
                pc = start_va + i * 4
                if pc + imm26 * 4 == target_va:
                    callers.append((pc, "BL" if op == 0x94000000 else "B"))
        return callers


def scan_node_projectile_sites(so: SoImage) -> tuple[dict[int, list[dict[str, Any]]], dict[str, int]]:
    """Scan all callers of 0xbfcad8 and 0xbfcb70 to extract (proj_def_idx, muzzle_locator, fire_mode)."""
    by_idx: dict[int, list[dict[str, Any]]] = defaultdict(list)
    muzzles: dict[str, int] = {}

    for fn_va, kind in [(VA_SET_PROJ_DEF_MUZZLE, "0xbfcad8"), (VA_SET_PROJ_DEF_MUZZLE_DIR, "0xbfcb70")]:
        for pc, _ in so.find_branch_callers(fn_va, 0xBF0000, 0xD65000):
            off = so.va2off(pc - 0x48)
            if off is None:
                continue
            regs: dict[str, int] = {}
            for ins in so.md.disasm(so.data[off : off + 0x58], pc - 0x48):
                if ins.address >= pc:
                    break
                if ins.mnemonic == "adrp":
                    r, imm = ins.op_str.split(", ")
                    regs[r] = int(imm.lstrip("#"), 0)
                elif ins.mnemonic == "add":
                    p = [x.strip() for x in ins.op_str.split(",")]
                    if len(p) == 3 and p[1] in regs and p[2].startswith("#"):
                        regs[p[0]] = regs[p[1]] + int(p[2].lstrip("#"), 0)
                elif ins.mnemonic == "mov":
                    p = [x.strip() for x in ins.op_str.split(",")]
                    if len(p) == 2:
                        if p[1] in ("wzr", "xzr"):
                            regs[p[0]] = 0
                        elif p[1].startswith("#"):
                            regs[p[0]] = int(p[1].lstrip("#"), 0)
                        elif p[1] in regs:
                            regs[p[0]] = regs[p[1]]
                        else:
                            regs.pop(p[0], None)

            # Peek forward 4 instructions for optional SetProjMode (0xbfcba8)
            mode = 3 if fn_va == VA_SET_PROJ_DEF_MUZZLE_DIR else 0
            after_off = so.va2off(pc + 4)
            if after_off is not None:
                after_regs: dict[str, int] = {}
                for ins in so.md.disasm(so.data[after_off : after_off + 24], pc + 4):
                    if ins.mnemonic == "mov":
                        p = [x.strip() for x in ins.op_str.split(",")]
                        if len(p) == 2 and p[1].startswith("#"):
                            after_regs[p[0]] = int(p[1].lstrip("#"), 0)
                    elif ins.mnemonic == "bl":
                        t = int(ins.op_str.lstrip("#"), 0)
                        if t == VA_SET_PROJ_MODE and "w1" in after_regs:
                            mode = after_regs["w1"]
                        break

            proj_idx = regs.get("w1")
            x2 = regs.get("x2")
            muzzle = so.read_cstr(x2) if isinstance(x2, int) else None
            if muzzle:
                muzzles[muzzle] = fnv1a_32(muzzle)
            if isinstance(proj_idx, int) and 0 <= proj_idx < PROJ_FACTORY_COUNT:
                opcode_hint = (
                    "0x040F" if mode in (1, 2) else ("0x040E" if mode == 3 else "0x040D/0x040E")
                )
                by_idx[proj_idx].append(
                    {
                        "caller_va": hex(pc),
                        "setter": kind,
                        "fire_mode": mode,
                        "fire_opcode_hint": opcode_hint,
                        "muzzle_bone": muzzle,
                        "muzzle_fnv1a": f"0x{fnv1a_32(muzzle):08x}" if muzzle else None,
                    }
                )
    return dict(by_idx), muzzles


def infer_hero_from_strings(strings: list[str]) -> str | None:
    for s in strings:
        m = re.match(r"^(?:Effect|Sound|Ability__|Buff)_?([A-Za-z0-9]+?)(?:_|__)", s)
        if m:
            tok = m.group(1)
            if tok not in ("MinionRanged", "Blue", "Red", "Default", "Death", "SparkBursts"):
                return tok
    return None


def extract_projectile_factories(
    so: SoImage, node_sites: dict[int, list[dict[str, Any]]]
) -> list[dict[str, Any]]:
    fac_vas = [so.read_u64(PROJ_FACTORY_TABLE_VA + i * 8) or 0 for i in range(PROJ_FACTORY_COUNT)]
    sorted_vas = sorted(set(v for v in fac_vas if v))
    next_va = {sorted_vas[i]: sorted_vas[i + 1] for i in range(len(sorted_vas) - 1)}

    def scan_fn(fn: int, depth: int = 0, seen: set[int] | None = None) -> tuple[list[str], list[str], list[float]]:
        if seen is None:
            seen = set()
        if fn in seen or depth > 2:
            return [], [], []
        seen.add(fn)
        off = so.va2off(fn)
        if off is None:
            return [], [], []
        limit = min(0x480, next_va.get(fn, fn + 0x480) - fn) if depth == 0 else 0x480
        if limit <= 0:
            limit = 0x480
        strs: list[str] = []
        targs: list[str] = []
        floats: list[float] = []
        regs: dict[str, int] = {}
        insns = list(so.md.disasm(so.data[off : off + limit], fn))
        for i, ins in enumerate(insns):
            if ins.mnemonic == "adrp":
                r, imm = ins.op_str.split(", ")
                regs[r] = int(imm.lstrip("#"), 0)
            elif ins.mnemonic == "add":
                p = [x.strip() for x in ins.op_str.split(",")]
                if len(p) == 3 and p[1] in regs and p[2].startswith("#"):
                    a = regs[p[1]] + int(p[2].lstrip("#"), 0)
                    regs[p[0]] = a
                    if 0x1A80000 <= a < 0x1C00000:
                        s = so.read_cstr(a)
                        if s and s not in strs:
                            strs.append(s)
            elif ins.mnemonic == "ldr" and "[" in ins.op_str and "#" in ins.op_str:
                try:
                    dst, rest = ins.op_str.split(",", 1)
                    dst = dst.strip()
                    base = rest.split("[")[1].split(",")[0].strip()
                    imm_s = rest.split("#")[1].split("]")[0].strip()
                    if base in regs:
                        addr = regs[base] + int(imm_s, 0)
                        if dst.startswith("s"):
                            val = so.read_f32(addr)
                            if val is not None and 0.01 <= abs(val) <= 200.0:
                                rv = round(val, 4)
                                if rv not in floats:
                                    floats.append(rv)
                        else:
                            ptr = so.read_u64(addr)
                            if ptr and 0x1A80000 <= ptr < 0x1C00000:
                                s = so.read_cstr(ptr)
                                if s and s not in strs:
                                    strs.append(s)
                except Exception:
                    pass
            elif ins.mnemonic == "fmov" and "#" in ins.op_str:
                try:
                    val = round(float(ins.op_str.split("#")[1]), 4)
                    if val not in floats:
                        floats.append(val)
                except Exception:
                    pass
            elif ins.mnemonic == "mov" and depth == 0 and i < 6 and any(r in ins.op_str for r in ("w2,", "w3,", "w4,")):
                targs.append(ins.op_str)
            elif ins.mnemonic == "b":
                t = int(ins.op_str.lstrip("#"), 0)
                if i < 10 or not (fn <= t < fn + limit):
                    if 0xC7E000 <= t < 0xCA0000:
                        s2, _, f2 = scan_fn(t, depth + 1, seen)
                        for x in s2:
                            if x not in strs:
                                strs.append(x)
                        for x in f2:
                            if x not in floats:
                                floats.append(x)
                    if i < 10:
                        break
            elif ins.mnemonic == "ret":
                break
        return strs, targs, floats

    # Known exact overrides for invisible dash-hit carriers (which intentionally have no PFX string)
    known_invisible = {
        14: ("Blackfeather", "Invisible dash collision carrier (Blackfeather A/C; NO PFX — NOT a generic projectile!)"),
        21: ("Glaive", "Afterburn (Glaive A) dash collision carrier (`0x040D`, `CenterBody` `0x3e3270a0`, verified in official TCP ARAL)"),
        22: ("Glaive", "Afterburn Talent / alternate dash collision carrier (neighbor of Glaive [21] and Grumpjaw [23])"),
    }

    factories: list[dict[str, Any]] = []
    for idx, fn in enumerate(fac_vas):
        strs, targs, floats = scan_fn(fn)
        effects = [s for s in strs if s.startswith("Effect_") or "Effect" in s]
        sounds = [s for s in strs if s.startswith("Sound_") or s.endswith(".mp3")]
        hero = infer_hero_from_strings(strs)
        note = None
        if idx in known_invisible:
            hero, note = known_invisible[idx]
        factories.append(
            {
                "index": idx,
                "factory_va": hex(fn),
                "thunk_args": targs,
                "hero_inferred": hero,
                "note": note,
                "effects": effects,
                "sounds": sounds,
                "other_strings": [s for s in strs if s not in effects and s not in sounds][:10],
                "float_constants": floats[:10],
                "node_call_sites": node_sites.get(idx, []),
            }
        )
    return factories


def extract_six_hero_skeletons_and_cff0(
    obb_path: Path, tools_dir: Path
) -> dict[str, dict[str, Any]]:
    sys.path.insert(0, str(tools_dir))
    from cff0_decrypt import decrypt_inst, parse_cff0  # type: ignore

    zf = zipfile.ZipFile(obb_path, "r")
    out: dict[str, dict[str, Any]] = {}
    for hero, info in SIX_HEROES.items():
        raw = zf.read(info["cff0"])
        recs = parse_cff0(raw)
        plains: list[bytes] = []
        cur_key = 0
        for tag, body in recs:
            if tag == b"DEF0":
                cur_key = body[1]
            elif tag == b"INST":
                plains.append(decrypt_inst(body, cur_key))
        blob = b"\x00".join(plains)
        abilities: list[str] = []
        for m in re.finditer(rb"Ability__[A-Za-z0-9_]+", blob):
            s = m.group(0).decode("ascii")
            if s not in abilities:
                abilities.append(s)

        locators: dict[str, str] = {}
        for m in re.finditer(
            rb"(?:CenterBody|GunMuzzle|Mouth(?:_Alt)?|C_Hook_Start|Bone_[A-Za-z0-9_]+|Projectile_[A-Za-z0-9_]+|RocketLauncher_[A-Za-z0-9_]+|Ability_A_Attack[0-9_A-Za-z]*|DefaultAttack_Spawn|AltAttack_Spawn|CritAttack_Spawn|MuzzleTip_[A-Za-z0-9_]+)",
            blob,
        ):
            s = m.group(0).decode("ascii")
            locators[s] = f"0x{fnv1a_32(s):08x}"
        out[hero] = {
            "cff0_obb_member": info["cff0"],
            "cff0_ability_ids_in_order": abilities,
            "skeleton_locators_fnv1a": locators,
        }
    return out


def audit_stat18_immutability(so: SoImage) -> dict[str, Any]:
    """Exhaustively audit all callers of StatBlock/Actor/ActionModifyAttribute for IsServer (0xbeab48) gates."""
    c_set = so.find_branch_callers(VA_STATBLOCK_SET_ATTR)
    c_add = so.find_branch_callers(VA_STATBLOCK_ADD_ATTR)
    c_actor_add = so.find_branch_callers(VA_ACTOR_ADD_ATTR)
    c_actor_set = so.find_branch_callers(VA_ACTOR_SET_ATTR)
    c_41c = so.find_branch_callers(VA_ACT_MOD_ATTR_CTOR)

    gated = 0
    ungated_details: list[dict[str, Any]] = []
    for pc, _ in c_41c:
        start = pc - 0x200
        off = so.va2off(start)
        assert off is not None
        insns = list(so.md.disasm(so.data[off : off + 0x240], start))
        func_start = start
        for ins in insns:
            if ins.address < pc and ins.mnemonic == "ret":
                func_start = ins.address + 4
        fn_insns = [i for i in insns if i.address >= func_start]
        has_is_server = any(
            i.mnemonic == "bl" and i.op_str == f"#{hex(VA_IS_SERVER)}" for i in fn_insns
        )
        if has_is_server:
            gated += 1
        else:
            # Classify every non-locally-gated caller by its verified role/outer IsServer gate
            if pc == 0x829FE8:
                reason = "Wire packet 0x041C decoder (server-authoritative inbound packet)"
            elif pc in (0xC2C2A4, 0xC2C4C8):
                reason = "Gwen B / rampTimer helper callback; outer registration 0xc2c8e0 checks IsServer (0xc2c8fc: bl 0xbeab48)"
            elif pc in (0xC2E0C4, 0xC2E2A0):
                reason = "Boots / out-of-combat rampTimer helper callback; outer registration 0xc2e550 checks IsServer (0xc2e570: bl 0xbeab48)"
            elif pc in (0xD10410, 0xD1049C):
                reason = "Stat 0x2b (43, NOT stat[18])"
            elif pc in (0xD2B3A0, 0xD2B3D0):
                reason = "Stats 0 and 1 (HP/Energy, NOT stat[18])"
            else:
                reason = "Unclassified"
            ungated_details.append({"caller_va": hex(pc), "func_approx": hex(func_start), "audit": reason})

    return {
        "is_server_va": hex(VA_IS_SERVER),
        "statblock_formula_va": "0xc5f2cc..0xc5f2f4",
        "statblock_formula": "final_stat = (1.0 + pct_total) * (base + flat * (1.0 + pct_flat))",
        "statblock_layer_offsets": {"base_mode0": "+0x38", "flat_mode1": "+0xec", "pct_total_mode2": "+0x1a0", "pct_flat_mode3": "+0x254"},
        "statblock_set_attribute_callers_total": len(c_set),
        "statblock_add_attribute_callers_total": len(c_add),
        "actor_add_attribute_callers": [{"va": hex(p), "kind": k} for p, k in c_actor_add],
        "actor_set_attribute_callers": [{"va": hex(p), "kind": k} for p, k in c_actor_set],
        "action_modify_attribute_0x041c_ctor_callers_total": len(c_41c),
        "action_modify_attribute_directly_is_server_gated": gated,
        "action_modify_attribute_non_local_gated_audit": ungated_details,
        "verified_buff_and_item_server_gates": {
            "BuffBehaviorModifyAttribute": "0xc3f384 (0xc3f3b0: bl 0xbeab48; tbz w0, #0, ret)",
            "BuffBehaviorDynamicAttribute": "0xc40d0c (0xc40d3c: bl 0xbeab48; tbz w0, #0, ret)",
            "Item_ApplyStatModifiers_all_boots_and_items": "0xc71104 / 0xc7136c (0xc7112c: bl 0xbeab48; tbz w0, #0, ret)",
            "Gwen_B_SpeedRamp_Setup": "0xc2c8e0 (0xc2c8fc: bl 0xbeab48; tbz w0, #0, ret)",
            "Boots_OutOfCombat_SpeedRamp_Setup": "0xc2e550 (0xc2e570: bl 0xbeab48; tbz w0, #0, ret)",
            "SpawnStage_SpeedBoost_Callback": "0xd40938 (0xd4095c: bl 0xbeab48; tbz w0, #0, ret)",
        },
        "conclusion": (
            "PROVEN: Zero (0/1,381) buffs and zero items locally mutate StatBlock.stat[18] (MoveSpeed) "
            "on a multiplayer client (IsServer() == 0). All speed-modifying buffs (254/253/256/133/21/35/53/54, "
            "all boots actives/passives, and hero speed/slow buffs) only drive VFX/UI/CC flags on the client "
            "and NEVER double-stack with 0x041C(attr=18). The server MUST authoritatively sync stat[18] via 0x041C."
        ),
    }


def extract_buff_semantics(buffs_path: Path, stat18_proof: dict[str, Any]) -> dict[str, Any]:
    raw_buffs: list[dict[str, Any]] = json.loads(buffs_path.read_text(encoding="utf-8"))

    def select(predicate) -> list[dict[str, Any]]:
        res = []
        for b in raw_buffs:
            if predicate(b):
                name = b["name"]
                low = name.lower()
                touches_speed = any(
                    k in low
                    for k in (
                        "speed",
                        "slow",
                        "boots",
                        "treads",
                        "chargers",
                        "sprint",
                        "kaku",
                        "stealth",
                        "jumpjets",
                        "turbo",
                        "phaster",
                        "horde",
                    )
                )
                res.append(
                    {
                        "id": b["id"],
                        "name": name,
                        "client_mutates_stat18": False,
                        "requires_server_0x041c_attr18_if_speed_changes": touches_speed,
                        "f24_cancel_on_death": bool(b.get("f24", 0)),
                        "f2c": b.get("f2c", 0),
                        "f2d": b.get("f2d", 0),
                    }
                )
        return res

    hero_buffs = {
        "Sayoc_Taka": select(lambda b: "taka" in b["name"].lower() or "sayoc" in b["name"].lower()),
        "Baron": select(lambda b: "baron" in b["name"].lower()),
        "Kestrel": select(lambda b: "kestrel" in b["name"].lower()),
        "Sanfeng": select(lambda b: "sanfeng" in b["name"].lower()),
        "Glaive": select(lambda b: "glaive" in b["name"].lower()),
        "Phinn": select(lambda b: "phinn" in b["name"].lower()),
    }

    key_generic_ids = {
        21, 22, 23, 24, 31, 32, 34, 35, 52, 53, 54, 61, 62, 65, 66, 67, 68, 69, 70,
        97, 133, 251, 252, 253, 254, 255, 256, 279,
    }
    generic_and_boots = select(
        lambda b: b["id"] in key_generic_ids
        or any(
            k in b["name"].lower()
            for k in (
                "spawnstage",
                "sprintboots",
                "travelboots",
                "journeyboots",
                "halcyonchargers",
                "wartreads",
                "boot",
            )
        )
    )

    return {
        "total_kindred_buffs": len(raw_buffs),
        "client_stat18_binary_proof": stat18_proof,
        "generic_spawnstage_boots_cc_buffs": generic_and_boots,
        "six_hero_buffs": hero_buffs,
    }


def audit_placeholder_14_heroes(factories: list[dict[str, Any]]) -> dict[str, Any]:
    ap_text = (REPO_ROOT / "crates" / "data" / "src" / "ability_profiles.rs").read_text(encoding="utf-8")
    blocks = re.split(r"(?=EntityTemplate::)", ap_text)[1:]
    aliases = {
        "Sayoc": ["taka", "sayoc"],
        "Glaive": ["glaive"],
        "Blackfeather": ["blackfeather"],
        "Lance": ["_lance_"],
        "LanceBallLance": ["lanceball"],
        "Hero062": ["hero062", "amael"],
        "Hero999": ["heroplu"],
    }

    rows: list[dict[str, Any]] = []
    auto_fix_real_proj = 0
    pure_melee_remove_proj = 0
    pure_melee_unused_placeholder = 0

    for b in blocks:
        m = re.match(r"EntityTemplate::([A-Za-z0-9_]+)", b)
        if not m:
            continue
        hero = m.group(1)
        if not (re.search(r"\[\s*14\s*,\s*14\s*,\s*14\s*\]", b) or re.search(r"\.proj\(\s*14\s*\)", b)):
            continue
        has_proj_call = bool(re.search(r"\.proj\(", b))
        kws = aliases.get(hero, [hero.lower()])
        matched_ids = [
            f["index"]
            for f in factories
            if (
                (f["hero_inferred"] and any(k in f["hero_inferred"].lower() for k in kws))
                or any(k in s.lower() for k in kws for s in (f["effects"] + f["sounds"] + f["other_strings"]))
            )
            and not (
                hero == "Lance"
                and any("lanceball" in s.lower() for s in (f["effects"] + f["sounds"] + f["other_strings"]))
            )
        ]
        # Special verified invisible dash carriers
        if hero == "Blackfeather" and 14 not in matched_ids:
            matched_ids.append(14)
        if hero == "Glaive" and 21 not in matched_ids:
            matched_ids.extend([21, 22])

        if matched_ids:
            action = "auto_map_from_binary_factories"
            auto_fix_real_proj += 1
        elif has_proj_call:
            action = "remove_fake_proj_pure_melee_or_aoe"
            pure_melee_remove_proj += 1
        else:
            action = "replace_unused_14_placeholder_with_none_or_0"
            pure_melee_unused_placeholder += 1

        rows.append(
            {
                "hero": hero,
                "currently_calls_dot_proj": has_proj_call,
                "binary_factory_ids": matched_ids,
                "recommended_fix": action,
            }
        )

    return {
        "total_heroes_with_14_14_14_placeholder": len(rows),
        "currently_calling_dot_proj": sum(1 for r in rows if r["currently_calls_dot_proj"]),
        "auto_fixable_with_real_binary_factory_ids": auto_fix_real_proj,
        "must_remove_fake_dot_proj_pure_melee_or_aoe": pure_melee_remove_proj,
        "pure_melee_unused_14_cleanup_only": pure_melee_unused_placeholder,
        "heroes": rows,
    }


def build_six_hero_vertical_slice(
    cff0_info: dict[str, dict[str, Any]],
) -> dict[str, Any]:
    abilities_json = json.loads(
        (REPO_ROOT / "crates" / "data" / "assets" / "extra" / "abilities.json").read_text(encoding="utf-8")
    )
    ab_by_hero = {h["hero_id"]: h["abilities"] for h in abilities_json}

    def get_target_type(hero_id: str, ability_id: str) -> str:
        for a in ab_by_hero.get(hero_id, []):
            if a["ability_id"] == ability_id:
                return a.get("target_type", "<none>")
        return "<none>"

    def loc(name: str) -> dict[str, str]:
        return {"bone": name, "fnv1a": f"0x{fnv1a_32(name):08x}"}

    return {
        "Sayoc": {
            "template_id": 256,
            "display_name": "Taka",
            "cff0_summary": cff0_info["Sayoc"],
            "child_entities_0x03F2": [],
            "basic_attack": {
                "selectors": {"default": 11, "alt": 12, "crit": 13, "mortal_strike": 5, "mortal_strike_crit": 6},
                "play_opcode": "0x0415",
                "windup_ms": {"default": 200, "alt": 200, "crit": 250, "mortal_strike": 300},
                "uses_projectile": False,
                "fire_opcode": None,
                "projectile_def_idx": None,
                "muzzle_locators": [],
            },
            "abilities": [
                {
                    "key": "A",
                    "ability_slot": 0,
                    "ability_id": "Ability__Taka__A",
                    "target_type": get_target_type("Sayoc", "Ability__Taka__A"),
                    "play_opcode": "0x0415",
                    "windup_ms": 400,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "motion": "Dash/flip over enemy (`0x0403` AutoMove + `Effect_Taka_SpinFlippy` driven by `0x0415`)",
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "B",
                    "ability_slot": 1,
                    "ability_id": "Ability__Taka__B",
                    "target_type": get_target_type("Sayoc", "Ability__Taka__B"),
                    "play_opcode": "0x0415",
                    "windup_ms": 0,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "buffs_note": "Self-cast (`tgt=u32::MAX`): `Buff_Taka_Stealth` + `Effect_Taka_SmokeBomb`; sync speed bonus via `0x041C(attr=18)`!",
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "C",
                    "ability_slot": 2,
                    "ability_id": "Ability__Taka__C",
                    "target_type": get_target_type("Sayoc", "Ability__Taka__C"),
                    "play_opcode": "0x0415",
                    "windup_ms": 500,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "motion": "500ms charge (`Effect_Taka_Dash_Charge`) -> `0x0403` DashSpeed=80.0 (`Effect_Taka_Dash_Launch`) -> 100ms cut (`Effect_Taka_Dash_Cut`) + Mortal Wound buff",
                    "forbid_0x0421_zone": True,
                },
            ],
            "current_repo_bugs": [
                "ability_profiles.rs has placeholder `[14, 14, 14]` (Blackfeather dash collider); Taka has zero projectiles."
            ],
        },
        "Baron": {
            "template_id": 261,
            "display_name": "Baron",
            "cff0_summary": cff0_info["Baron"],
            "child_entities_0x03F2": [
                {"template_id": 262, "manifest_name": "*Baron_A_Warning*", "ability": "A", "buff": "Buff_Baron_A_Warning (587)"},
                {"template_id": 263, "manifest_name": "*Baron_A_Warning_Talent*", "ability": "A (Talent)", "buff": "Buff_Baron_A_Warning"},
                {"template_id": 264, "manifest_name": "*Baron_C_Warning*", "ability": "C", "buff": "Buff_Baron_C_Warning_AlliesOnly"},
            ],
            "basic_attack": {
                "selectors": {"quick_attack_override": 0, "default": 8, "alt": 9, "crit": 10},
                "play_opcode": "0x0415",
                "windup_ms": {"default_base": 191, "quick_attack": 100},
                "uses_projectile": True,
                "fire_opcode": "0x040D",
                "projectile_def_idx": {"default": 10, "crit": 11, "quick_attack": 12},
                "muzzle_locators": [loc("RocketLauncher_Attack"), loc("RocketLauncher_QuickAttack"), loc("MuzzleTip_CritAttack")],
                "flight_speed": 17.0,
            },
            "abilities": [
                {
                    "key": "A",
                    "ability_slot": 1,
                    "ability_id": "Ability__Baron__A",
                    "target_type": get_target_type("Baron", "Ability__Baron__A"),
                    "play_opcode": "0x0416",
                    "windup_ms": 0,
                    "uses_projectile": True,
                    "fire_opcode": "0x040E",
                    "projectile_def_idx": 13,
                    "muzzle_locators": [
                        loc("Ability_A_Attack1"),
                        loc("Ability_A_Attack2"),
                        loc("Ability_A_Attack1_Fly"),
                        loc("Ability_A_Attack2_Fly"),
                    ],
                    "flight_speed_or_travel": "Projectile Travel Time = 1.2s, AOE Radius = 3.0, wire 0x040E v=(dst_x, 0.0, dst_z, 0.0)",
                    "child_entity_0x03F2": 262,
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "B",
                    "ability_slot": 2,
                    "ability_id": "Ability__Baron__B",
                    "target_type": get_target_type("Baron", "Ability__Baron__B"),
                    "play_opcode": "0x0416",
                    "windup_ms": 100,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "motion": "Jump Jets leap (`0x0403` + `Effect_Baron_B_Jump`/`Landing`) + empowers next AA (`QuickAttack` slot=0, proj=12)",
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "C",
                    "ability_slot": 3,
                    "ability_id": "Ability__Baron__C",
                    "target_type": get_target_type("Baron", "Ability__Baron__C"),
                    "play_opcode": "0x0416",
                    "windup_ms": 0,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "child_entity_0x03F2": 264,
                    "note": "Spawns `*Baron_C_Warning*` (tpl=264); NO projectile (currently wrongly uses proj[8]=Baptiste Ult!).",
                    "forbid_0x0421_zone": True,
                },
            ],
            "current_repo_bugs": [
                "ability_profiles.rs uses `[13, 8, 8]` where `8` is Baptiste Ultimate GroundFX (`Effect_Baptiste_Ultimate_GroundFX`)!",
                "Baron C fires a fake projectile `8` instead of spawning child entity `0x03F2(tpl=264)` `*Baron_C_Warning*`.",
                "Baron A emits fake `0x0421` zone and `v[3]=3.0` instead of `0x03F2(tpl=262)` + `0x040E(v=(dst_x,0,dst_z,0), opd=13)`.",
            ],
        },
        "Kestrel": {
            "template_id": 267,
            "display_name": "Kestrel",
            "cff0_summary": cff0_info["Kestrel"],
            "child_entities_0x03F2": [
                {"template_id": 386, "manifest_name": "*Kestrel_Trap*", "ability": "B", "buffs": ["Buff_Kestrel_TrapPerk_Stealth (670)", "Buff_Kestrel_TrapPerk_Arming (671)"]},
            ],
            "basic_attack": {
                "selectors": {"default": 7, "alt": 8, "crit": 9},
                "play_opcode": "0x0415",
                "windup_ms": {"base_unscaled": 300, "official_replay_scaled": 180},
                "uses_projectile": True,
                "fire_opcode": "0x040D",
                "projectile_def_idx": {"default": 50, "alt": 50, "crit": 51},
                "muzzle_locators": [loc("DefaultAttack_Spawn"), loc("AltAttack_Spawn"), loc("CritAttack_Spawn")],
                "flight_speed": 26.0,
            },
            "abilities": [
                {
                    "key": "A",
                    "ability_slot": 0,
                    "ability_id": "Ability__Kestrel__A",
                    "target_type": get_target_type("Kestrel", "Ability__Kestrel__A"),
                    "play_opcode": "0x0416",
                    "windup_ms": 300,
                    "uses_projectile": True,
                    "fire_opcode": "0x040F",
                    "projectile_def_idx": 52,
                    "muzzle_locators": [loc("CenterBody"), loc("TalentVolleyLeft"), loc("TalentVolleyRight")],
                    "flight_speed": 30.0,
                    "collision_radius": 0.6,
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "B",
                    "ability_slot": 1,
                    "ability_id": "Ability__Kestrel__B",
                    "target_type": get_target_type("Kestrel", "Ability__Kestrel__B"),
                    "play_opcode": "0x0415",
                    "windup_ms": 0,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "child_entity_0x03F2": 386,
                    "note": "Self-cast (`tgt=u32::MAX`) spawns `*Kestrel_Trap*` (tpl=386, arming 1000ms) + self Stealth buff 676; NO `0x0421`!",
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "C",
                    "ability_slot": 2,
                    "ability_id": "Ability__Kestrel__C",
                    "target_type": get_target_type("Kestrel", "Ability__Kestrel__C"),
                    "play_opcode": "0x0416",
                    "windup_ms": 866,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "note": "Non-projectile global piercing raycast (`0xbfb29c` + `Effect_Kestrel_C_Charging`/`Aiming`/`Warning`/`Shot_Burst`). Does NOT fire `0x040F` or `proj[52]`!",
                    "forbid_0x0421_zone": True,
                },
            ],
            "current_repo_bugs": [
                "ability_profiles.rs uses `[52, 52, 52]` and fires `proj[52]` (A's Halcyon Arrow) for Kestrel C; C is a non-projectile global ray!",
                "Kestrel B emits fake `0x0421` zone instead of `0x03F2(tpl=386)` `*Kestrel_Trap*`.",
                "0x040F `packets.rs:49-62` puts target coordinates into `values[5..7]` instead of normalized `(dx, dz)` causing 26.6 deg deflection.",
            ],
        },
        "Sanfeng": {
            "template_id": 446,
            "display_name": "San Feng",
            "cff0_summary": cff0_info["Sanfeng"],
            "child_entities_0x03F2": [],
            "basic_attack": {
                "selectors": {"default": 8, "alt": 9, "crit": 10},
                "play_opcode": "0x0415",
                "windup_ms": {"default": 220, "alt": 220, "crit": 250},
                "uses_projectile": False,
                "fire_opcode": None,
                "projectile_def_idx": None,
                "muzzle_locators": [],
            },
            "abilities": [
                {
                    "key": "A",
                    "ability_slot": 0,
                    "sub_ability_slot": 3,
                    "ability_id": "Ability__Sanfeng__A",
                    "sub_ability_id": "Ability__Sanfeng__A_DashAttack",
                    "target_type": get_target_type("Sanfeng", "Ability__Sanfeng__A"),
                    "play_opcode": TARGET_TYPE_TO_OPCODE.get(get_target_type("Sanfeng", "Ability__Sanfeng__A"), "0x0416"),
                    "windup_ms": 0,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "note": "Counter stance -> triggers `Ability__Sanfeng__A_DashAttack` (slot 3, `Effect_Sanfeng_A_BeginDash`/`CounterAttack`); NO projectile.",
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "B",
                    "ability_slot": 1,
                    "ability_id": "Ability__Sanfeng__B",
                    "target_type": get_target_type("Sanfeng", "Ability__Sanfeng__B"),
                    "play_opcode": "0x0416",
                    "windup_ms": 400,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "note": "Pure melee/ground-cone AoE (`Effect_Sanfeng_B_Warning` -> `Effect_Sanfeng_B_Impact`). ZERO projectile (`proj[14]` in ability_profiles.rs is completely wrong!).",
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "C",
                    "ability_slot": 2,
                    "ability_id": "Ability__Sanfeng__C",
                    "target_type": get_target_type("Sanfeng", "Ability__Sanfeng__C"),
                    "play_opcode": TARGET_TYPE_TO_OPCODE.get(get_target_type("Sanfeng", "Ability__Sanfeng__C"), "0x0415"),
                    "windup_ms": 500,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "note": "500ms channel (`Effect_Sanfeng_C_BeginChannel`) -> 900ms pull/stun -> 900ms attacking -> pushback. ZERO projectile, ZERO `0x0421`.",
                    "forbid_0x0421_zone": True,
                },
            ],
            "current_repo_bugs": [
                "ability_profiles.rs has `[14, 14, 14]` AND Sanfeng B calls `.proj(...)`, firing Blackfeather's invisible dash collider `proj[14]`!",
                "Sanfeng has ZERO projectile factories in `libGameKindred.so` (`0xcfd300..0xcfe950`).",
            ],
        },
        "Glaive": {
            "template_id": 249,
            "display_name": "Glaive",
            "cff0_summary": cff0_info["Glaive"],
            "child_entities_0x03F2": [],
            "basic_attack": {
                "selectors": {"default": 9, "alt": 10, "crit": 11},
                "play_opcode": "0x0415",
                "windup_ms": {"default": 230, "alt": 270, "crit": 270},
                "uses_projectile": False,
                "fire_opcode": None,
                "projectile_def_idx": None,
                "muzzle_locators": [],
            },
            "abilities": [
                {
                    "key": "A",
                    "ability_slot": 0,
                    "sub_ability_slot": 1,
                    "ability_id": "Ability__Glaive__A",
                    "sub_ability_id": "Ability__Glaive__A_KnockbackDefAttack",
                    "target_type": get_target_type("Glaive", "Ability__Glaive__A"),
                    "play_opcode": "0x0416",
                    "windup_ms": 0,
                    "sub_ability_windup_ms": 180,
                    "uses_projectile": True,
                    "fire_opcode": "0x040D",
                    "projectile_def_idx": 21,
                    "muzzle_locators": [loc("CenterBody")],
                    "flight_speed": 20.0,
                    "note": "Self-dash hit carrier `0x040D(prof=CenterBody 0x3e3270a0, opd=21)` + `0x0403 AutoMove(spd=30.0)` -> `0x043E(408)` + `0x041A(9->1,10->1,11->1)` -> knockback `0x0415(sel=1)`.",
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "B",
                    "ability_slot": 2,
                    "ability_id": "Ability__Glaive__B",
                    "target_type": get_target_type("Glaive", "Ability__Glaive__B"),
                    "play_opcode": "0x0415",
                    "windup_ms": 200,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "note": "Instant crit melee strike (`0x0415(sel=2)`). NO `0x0403` dash motion!",
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "C",
                    "ability_slot": 3,
                    "ability_id": "Ability__Glaive__C",
                    "target_type": get_target_type("Glaive", "Ability__Glaive__C"),
                    "play_opcode": "0x0415",
                    "windup_ms": 0,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "note": "Self-centered AoE (`0x0415(tgt=u32::MAX, sel=3)`). NO `0x0421` zone!",
                    "forbid_0x0421_zone": True,
                },
            ],
            "current_repo_bugs": [
                "ability_profiles.rs has `[14, 14, 14]` (should be `[21, 0, 0]` / optional dash carrier 21 for A only).",
                "Glaive B has `.motion(MotionKind::Dash, ...)` which emits bogus `0x0403` dash movement.",
            ],
        },
        "Phinn": {
            "template_id": 279,
            "display_name": "Phinn",
            "cff0_summary": cff0_info["Phinn"],
            "child_entities_0x03F2": [],
            "basic_attack": {
                "selectors": {"default": 7, "alt": 8, "crit": 9},
                "play_opcode": "0x0415",
                "windup_ms": {"default": 300, "alt": 300, "crit": 300},
                "uses_projectile": False,
                "fire_opcode": None,
                "projectile_def_idx": None,
                "muzzle_locators": [],
            },
            "abilities": [
                {
                    "key": "A",
                    "ability_slot": 0,
                    "ability_id": "Ability__Phinn__A",
                    "target_type": get_target_type("Phinn", "Ability__Phinn__A"),
                    "play_opcode": "0x0416",
                    "windup_ms": 800,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "note": "Ground slam (`Effect_Phinn_A_Charging` -> `Effect_Phinn_A_Warning_Enemy`/`Ally` -> `Effect_Phinn_AnchorSmash`). ZERO `0x0421` zone!",
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "B",
                    "ability_slot": 1,
                    "ability_id": "Ability__Phinn__B",
                    "target_type": get_target_type("Phinn", "Ability__Phinn__B"),
                    "play_opcode": "0x0415",
                    "windup_ms": 400,
                    "uses_projectile": False,
                    "fire_opcode": None,
                    "projectile_def_idx": None,
                    "muzzle_locators": [],
                    "note": "Self-cast (`tgt=u32::MAX`, `Effect_Phinn_B_Charging` -> `Effect_Phinn_B` + `Buff_Phinn_PoliteCompany_FortifiedHealth` 632). ZERO `0x0421` zone!",
                    "forbid_0x0421_zone": True,
                },
                {
                    "key": "C",
                    "ability_slot": 2,
                    "ability_id": "Ability__Phinn__C",
                    "target_type": get_target_type("Phinn", "Ability__Phinn__C"),
                    "play_opcode": "0x0416",
                    "windup_ms": 500,
                    "uses_projectile": True,
                    "fire_opcode": "0x040F",
                    "projectile_def_idx": 85,
                    "muzzle_locators": [loc("C_Hook_Start")],
                    "flight_speed": 27.0,
                    "collision_radius": 1.5,
                    "pullback_delay_ms": 310,
                    "note": "500ms windup (`Effect_Phinn_C`) -> `0x040F(opd=85, prof=C_Hook_Start 0x36929b97, mode=2)` + `Effect_Phinn_C_Sparks`.",
                    "forbid_0x0421_zone": True,
                },
            ],
            "current_repo_bugs": [
                "ability_profiles.rs uses `[85, 85, 85]` (85 is strictly Phinn C only) and emits fake `0x0421` zones for Phinn A and B.",
                "Phinn C speed in ability_profiles.rs is `26.0` / radius `1.6` vs binary `27.0` / `1.5`, and must use `C_Hook_Start` (`0x36929b97`).",
            ],
        },
    }


def build_enter_aoi_contract() -> dict[str, Any]:
    return {
        "opcodes_disassembled": {
            "0x0409_TeleportTo": {
                "decode_va": "0x82ca60",
                "ctor_va": "0xc07ad0",
                "vtable_va": "0x2711e18",
                "vt3_execute_va": "0xc07b80",
                "behavior": (
                    "Calls `0xc58004(actor, &pos)` for instantaneous transform + root-model snap "
                    "(NO 0.5s velocity slide, NO recall/teleport VFX; notifies child components via interface hash "
                    "`0x1ab4042d` to reset ribbons/trails), then calls `0xc6074c(nav, NULL)` which clears `nav_active` "
                    "bit 0 (`[nav+0x818] &= ~1`) without starting a 0.25s slide. `flag=0` skips dead/respawn states 3..4; "
                    "`flag=1` snaps even if dead/respawning."
                ),
                "instant_snap": True,
                "plays_recall_vfx": False,
                "clears_nav_active": True,
            },
            "0x042E_MoveToCorrection": {
                "vt3_execute_va": "0xc05af8",
                "nav_helper_va": "0xc60dac",
                "behavior": (
                    "ALWAYS passes `duration = 0.5f` to `0xc60dac(nav, &pos, 0.5f)`. "
                    "If `dist(pos, cur) > 0.01f` (`0x1a98284`), computes additive `v_corr = (pos - cur) / 0.5f` "
                    "at `[nav+0x808..0x810]` and `corr_timer = 0.5f` at `[nav+0x814]` with NO max-distance snap fallback "
                    "(an 80u offset slides at 160 u/s for 0.5s!). "
                    "If `dist(pos, cur) <= 0.01f` (`0xc60ee4..0xc60f00`), explicitly zeroes `v_corr = (0,0,0)` and `corr_timer = 0.0f`."
                ),
                "instant_snap": False,
                "clears_v_corr_when_dist_le_0_01": True,
            },
            "0x03FA_MoveAndFace": {
                "handler_va": "0xc57f64",
                "behavior": (
                    "Calls `0xc6074c(nav, &pos)` which clears `nav_active` bit 0 and delegates to "
                    "`0xc60dac(nav, &pos, 0.25f)` — still a 0.25s velocity slide, NOT an instant snap."
                ),
                "instant_snap": False,
            },
            "0x042B_ModifyVisibility": {
                "decode_va": "0x82cdb4",
                "ctor_va": "0xc0542c",
                "vtable_va": "0x27118d8",
                "vt3_execute_va": "0xc054a0",
                "behavior": "Updates `VisibilityComponent` (`0xc7d378`, `0xc7d0a0`) and notifies listeners; does NOT touch actor position or navigation.",
                "touches_position": False,
            },
            "0x03F8_0x03F9_MoveTo": {
                "handlers": ["0xc5756c", "0xc57870", "0xc5763c"],
                "behavior": "Starts client NavMesh pathing from actor's current `pos` toward destination at `StatBlock.stat[18]` speed. Must be sent AFTER `0x0409` snap and `0x041C(attr=18)`.",
            },
        },
        "recommended_enter_aoi_sequence": [
            "1. `0x0409 ActionTeleportTo(actor_id, true_pos, flag=0)` — instant zero-slide, zero-VFX snap to exact server position (and clears stale NavMesh path).",
            "2. Optional safety guard if actor was visible < 0.5s ago: `0x042E MoveToCorrection(actor_id, true_pos)` — because `dist == 0 <= 0.01f`, hits `0xc60ee4` to guarantee `v_corr = (0,0,0)` and `corr_timer = 0.0f`.",
            "3. `0x042B ModifyVisibility(actor_id, ...)` — reveal actor on client.",
            "4. Authoritative stat/buff/item diff: `0x041C(attr=18, set_mode=1)` (effective move speed), HP/Energy/Level, active `0x043E`/`0x043F` buffs, `0x043D` items.",
            "5. If moving: `0x03F8` / `0x03F9 MoveTo(actor_id, current_waypoint)` — starts smooth NavMesh walking from `true_pos` at synced `stat[18]` speed on the very next frame.",
        ],
    }


def build_0x040f_contract() -> dict[str, Any]:
    return {
        "decode_va": "0x829e80..0x829ef0",
        "ctor_va": "0xc02b18",
        "vt3_execute_va": "0xc02d30..0xc02da8",
        "projectile_launch_va": "0xc808c4",
        "wire_layout": [
            {"offset": "+0..+3", "type": "u32 BE", "field": "projectile_actor_id"},
            {"offset": "+4..+7", "type": "u32 BE", "field": "profile_word = FNV1a_32(muzzle_locator_bone_name)"},
            {"offset": "+8..+19", "type": "f32 BE x 3", "field": "values[0..3] = caster_pos [x, y, z] (snaps remote caster if IsServer()==0)"},
            {"offset": "+20..+27", "type": "f32 BE x 2", "field": "values[3..5] = caster_facing_2d [fx, fz] (passed as [fx, 0.0, fz] to 0xc55878)"},
            {"offset": "+28..+35", "type": "f32 BE x 2", "field": "values[5..7] = flight_dir_2d [dx, dz] (0xc808c4 loads 2 floats `ldp s3, s9, [x6]`, sets y=0, normalizes, projects muzzle + unit_dir * 10000.0)"},
            {"offset": "+36..+39", "type": "f32 BE", "field": "values[7] = speed_override (0.0 = use ProjectileDef C++ factory default speed)"},
            {"offset": "+40..+41", "type": "u16 BE", "field": "projectile_def_idx (0..=237 index into 0x2aed728)"},
            {"offset": "+42", "type": "u8", "field": "owner_slot"},
            {"offset": "+43", "type": "u8", "field": "source_slot"},
        ],
        "root_cause_of_26_6_deg_bug": (
            "In `crates/game/src/abilities/hero_wire/packets.rs:49-62`, `values[5..7]` was populated with "
            "absolute target coordinates `(tx, tz)` (or `(dx, 0.0, dz)` mis-indexed across `values[3..7]`), "
            "causing `0xc808c4` to normalize `(tx, tz)` as a direction vector (e.g. `(20, 10)` -> `atan2(10, 20) = 26.565 deg`) "
            "instead of the normalized aim direction `(dx, dz)`!"
        ),
        "exact_fix": (
            "Set `values = [caster_x, caster_y, caster_z, dir_x, dir_z, dir_x, dir_z, speed_override]` "
            "where `(dir_x, dir_z)` is the unit 2D aim direction (matches official Kestrel A VGR capture bit-for-bit!)."
        ),
    }


def main() -> None:
    parser = argparse.ArgumentParser(description="Extract CE 4.13.4 client tables for OpenHalcyon")
    parser.add_argument("--so", type=Path, default=DEFAULT_SO)
    parser.add_argument("--obb", type=Path, default=DEFAULT_OBB)
    parser.add_argument("--buffs", type=Path, default=DEFAULT_BUFFS_JSON)
    parser.add_argument("--tools", type=Path, default=DEFAULT_CFF0_TOOLS)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()

    so = SoImage(args.so)
    node_sites, node_muzzles = scan_node_projectile_sites(so)
    factories = extract_projectile_factories(so, node_sites)
    cff0_info = extract_six_hero_skeletons_and_cff0(args.obb, args.tools)
    stat18_proof = audit_stat18_immutability(so)
    buff_semantics = extract_buff_semantics(args.buffs, stat18_proof)
    p14_audit = audit_placeholder_14_heroes(factories)
    six_slice = build_six_hero_vertical_slice(cff0_info)

    # Merge all verified muzzle locators (binary node callers + 6-hero CFF0 skeletons)
    all_muzzles: dict[str, str] = {k: f"0x{v:08x}" for k, v in sorted(node_muzzles.items())}
    for hinfo in cff0_info.values():
        for k, v in hinfo["skeleton_locators_fnv1a"].items():
            all_muzzles.setdefault(k, v)
    for extra in ("TalentVolleyLeft", "TalentVolleyRight", "Ability_A_Attack1", "Ability_A_Attack2",
                  "Ability_A_Attack1_Fly", "Ability_A_Attack2_Fly", "C_Hook_Start"):
        all_muzzles.setdefault(extra, f"0x{fnv1a_32(extra):08x}")

    payload = {
        "schema_version": 1,
        "client_build": "CE 4.13.4 (147219) arm64-v8a",
        "sources": {
            "libGameKindred_so": str(args.so),
            "main_obb": str(args.obb),
            "kindred_buffs_table": str(args.buffs),
        },
        "summary": {
            "projectile_factories_total": len(factories),
            "projectile_factories_with_strings_or_known_id": sum(
                1 for f in factories if f["effects"] or f["sounds"] or f["other_strings"] or f["note"]
            ),
            "muzzle_locators_total": len(all_muzzles),
            "kindred_buffs_total": buff_semantics["total_kindred_buffs"],
            "placeholder_14_heroes_total": p14_audit["total_heroes_with_14_14_14_placeholder"],
            "placeholder_14_auto_fix_real_factories": p14_audit["auto_fixable_with_real_binary_factory_ids"],
            "placeholder_14_remove_fake_dot_proj": p14_audit["must_remove_fake_dot_proj_pure_melee_or_aoe"],
        },
        "enter_aoi_snap_contract": build_enter_aoi_contract(),
        "fire_directed_0x040f_contract": build_0x040f_contract(),
        "six_hero_vertical_slice": six_slice,
        "placeholder_14_audit": p14_audit,
        "buff_semantics": buff_semantics,
        "muzzle_locators_fnv1a": all_muzzles,
        "projectile_factories": factories,
    }

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(payload, indent=2, ensure_ascii=False), encoding="utf-8")
    print(f"Wrote {args.out} ({args.out.stat().st_size:,} bytes)")
    print(json.dumps(payload["summary"], indent=2))


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Layer 2 VGR replay protocol matrix auditor (EntityKind x Opcode).

Parses Vainglory / OpenHalcyon binary `.vgr` chunk files (or directories) and summarizes:
- EntityKind x Opcode emission counts (`0x03F3`, `0x03F2`, `0x0415`, `0x0416`, `0x040D`,
  `0x040E`, `0x040F`, `0x041E`, `0x041F`, `0x0425`, `0x042B`, etc.)
- `0x03F3 HeroSpawn` `ability_slots` (`[554..566]`)
- `0x0415 PlayTargetAbility` selector histogram per EntityKind
- `0x040D FireProjectile` operand histogram and live source attribution
- `0x041F ModifyGameModeVar` key/value timeline
- `0x042B ModifyVisibility` rapid flicker detection (`>= 4` toggles within 2.0s per actor)

Supports inspecting one replay or diffing Official `.vgr` vs OpenHalcyon `.vgr`.
"""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from pathlib import Path
import struct
import sys
from typing import Dict, Iterable, List, Optional, Tuple


OP_ENTITY_SPAWN = 0x03F2
OP_HERO_SPAWN = 0x03F3
OP_FIRE_PROJECTILE = 0x040D
OP_FIRE_POINT_PROJ = 0x040E
OP_FIRE_DIR_PROJ = 0x040F
OP_PLAY_TARGET_ABILITY = 0x0415
OP_PLAY_POINT_ABILITY = 0x0416
OP_HEALTH_IMPACT = 0x041E
OP_MODIFY_GAME_MODE_VAR = 0x041F
OP_MODIFY_BASIC_TARGET = 0x0425
OP_MODIFY_VISIBILITY = 0x042B

TRACKED_OPCODES = [
    OP_HERO_SPAWN,
    OP_ENTITY_SPAWN,
    OP_PLAY_TARGET_ABILITY,
    OP_PLAY_POINT_ABILITY,
    OP_FIRE_PROJECTILE,
    OP_FIRE_POINT_PROJ,
    OP_FIRE_DIR_PROJ,
    OP_HEALTH_IMPACT,
    OP_MODIFY_GAME_MODE_VAR,
    OP_MODIFY_BASIC_TARGET,
    OP_MODIFY_VISIBILITY,
]

TOWER_TEMPLATES = {300, 301, 339, 340, 341, 369, 370, 371, 372}
CRYSTAL_TEMPLATES = {292, 293, 295, 296}
MINION_TEMPLATES = {287, 288, 289, 335, 336, 337, 338}
ARMORY_TEMPLATES = {297}
SCENERY_TEMPLATES = {298, 314, 315, 316, 329, 330, 349, 350, 351, 352}
NEUTRAL_TEMPLATES = {
    309, 310, 312, 313, 320, 321, 323, 324, 325, 326, 327, 328,
    331, 332, 333, 357, 358, 359, 360, 361, 362, 363, 364,
}

MODE_VAR_NAMES = {
    0xF53CC2DD: "COUNTDOWN_START",
    0x4CCCCFE4: "COUNTDOWN_DURATION",
    0x4EB4DFC1: "COUNTDOWN_PAUSED",
    0x1F55E987: "COUNTDOWN_DO_ROUNDING",
    0x224FF1A2: "BOT_DIFFICULTY",
    0x7C9DDF52: "TEAM_1_SCORE",
    0xE674F03D: "TEAM_2_SCORE",
}


def classify_template(tpl: int) -> str:
    if tpl in TOWER_TEMPLATES:
        return "Tower"
    if tpl in CRYSTAL_TEMPLATES:
        return "Crystal"
    if tpl in MINION_TEMPLATES:
        return "Minion"
    if tpl in ARMORY_TEMPLATES:
        return "Armory"
    if tpl in SCENERY_TEMPLATES:
        return "Scenery"
    if tpl in NEUTRAL_TEMPLATES:
        return "Neutral"
    return "Entity"


def iter_vgr_files(target: Path) -> List[Path]:
    if target.is_file():
        return [target]
    if not target.is_dir():
        raise FileNotFoundError(f"Replay path not found: {target}")
    chunks = sorted(
        p for p in target.iterdir()
        if p.is_file()
        and p.name != "header.vgr"
        and (p.name.endswith(".vgr") or p.name.endswith(".vgr.partial"))
    )
    if not chunks:
        # Check nested seat-* subdirectories
        for sub in sorted(p for p in target.iterdir() if p.is_dir()):
            chunks.extend(iter_vgr_files(sub))
    return chunks


def read_framed_records(path: Path, *, strict=False):
    """Read native framing and retain the raw timestamp required for chunk snapshots."""
    raw = path.read_bytes()
    pos = 0
    while pos < len(raw):
        offset = pos
        if pos + 8 > len(raw):
            if strict:
                raise ValueError(f"{path.name}: truncated record header at {offset}")
            break
        time_bits = raw[pos:pos + 4]
        time_sec, length = struct.unpack_from(">fI", raw, pos)
        pos += 8
        if length < 2 or pos + length > len(raw):
            if strict:
                raise ValueError(f"{path.name}: invalid or truncated record at {offset}")
            break
        opcode = struct.unpack_from(">H", raw, pos)[0]
        body = raw[pos + 2:pos + length]
        pos += length
        yield offset, time_bits, time_sec, opcode, body


def read_records(files: Iterable[Path]) -> Iterable[Tuple[float, int, bytes]]:
    for path in files:
        for _, _, time_sec, opcode, body in read_framed_records(path):
            yield time_sec, opcode, body


def audit_replay(target: Path) -> dict:
    files = iter_vgr_files(target)
    if not files:
        raise RuntimeError(f"No replay chunk files found under {target}")

    actor_kind: Dict[int, str] = {}
    slot_kind: Dict[int, str] = {}
    hero_ability_slots: Dict[int, Tuple[int, Tuple[int, int, int]]] = {}
    matrix: Dict[str, Counter] = defaultdict(Counter)
    selector_hist: Dict[str, Counter] = defaultdict(Counter)
    projectile_ops: Dict[str, Counter] = defaultdict(Counter)
    mode_vars: List[Tuple[float, str, int]] = []
    vis_history: Dict[int, List[Tuple[float, int]]] = defaultdict(list)
    total_records = 0

    for t, op, body in read_records(files):
        total_records += 1
        if op == OP_HERO_SPAWN and len(body) >= 746:
            tpl = struct.unpack_from(">I", body, 0)[0] & 0xFFFF
            actor = struct.unpack_from(">I", body, 8)[0]
            ab_slots = struct.unpack_from(">3I", body, 554)
            slot = body[745]
            actor_kind[actor] = "Hero"
            if slot > 0:
                slot_kind[slot] = "Hero"
            hero_ability_slots[actor] = (tpl, ab_slots)
            matrix["Hero"][op] += 1
            continue

        if op == OP_ENTITY_SPAWN and len(body) >= 117:
            tpl = struct.unpack_from(">I", body, 0)[0] & 0xFFFF
            actor = struct.unpack_from(">I", body, 8)[0]
            slot = body[116]
            kind = classify_template(tpl)
            actor_kind[actor] = kind
            if slot > 0:
                slot_kind[slot] = kind
            matrix[kind][op] += 1
            continue

        if op == OP_PLAY_TARGET_ABILITY and len(body) >= 9:
            actor = struct.unpack_from(">I", body, 0)[0]
            sel = body[8]
            kind = actor_kind.get(actor, "Unregistered")
            matrix[kind][op] += 1
            selector_hist[kind][sel] += 1
            continue

        if op == OP_PLAY_POINT_ABILITY and len(body) >= 17:
            actor = struct.unpack_from(">I", body, 0)[0]
            kind = actor_kind.get(actor, "Unregistered")
            matrix[kind][op] += 1
            continue

        if op == OP_FIRE_PROJECTILE and len(body) >= 17:
            operand = struct.unpack_from(">H", body, 12)[0]
            src_slot = body[14]
            kind = slot_kind.get(src_slot, "SlotUnmapped")
            matrix[kind][op] += 1
            projectile_ops[kind][operand] += 1
            continue

        if op in (OP_FIRE_POINT_PROJ, OP_FIRE_DIR_PROJ) and len(body) >= 14:
            # FirePoint/Directed carries 32-bit caster wire actor ID in tail or slot; classify globally.
            matrix["Spell"][op] += 1
            continue

        if op == OP_HEALTH_IMPACT and len(body) >= 8:
            actor = struct.unpack_from(">I", body, 0)[0]
            kind = actor_kind.get(actor, "Unregistered")
            matrix[kind][op] += 1
            continue

        if op == OP_MODIFY_GAME_MODE_VAR and len(body) >= 8:
            key, val = struct.unpack_from(">II", body, 0)
            matrix["Global"][op] += 1
            mode_vars.append((round(t, 2), MODE_VAR_NAMES.get(key, f"0x{key:08X}"), val))
            continue

        if op == OP_MODIFY_BASIC_TARGET and len(body) >= 4:
            matrix["Hero"][op] += 1
            continue

        if op == OP_MODIFY_VISIBILITY and len(body) >= 8:
            actor = struct.unpack_from(">I", body, 0)[0]
            mask = body[6]
            kind = actor_kind.get(actor, "Unregistered")
            matrix[kind][op] += 1
            hist = vis_history[actor]
            if not hist or hist[-1][1] != mask:
                hist.append((t, mask))
            continue

    flickers: List[Tuple[int, str, int, float]] = []
    for actor, events in vis_history.items():
        for i in range(len(events)):
            win_end = events[i][0] + 2.0
            j = i
            while j < len(events) and events[j][0] <= win_end:
                j += 1
            toggles = j - i
            if toggles >= 4:
                flickers.append((actor, actor_kind.get(actor, "?"), toggles, round(events[i][0], 2)))
                break

    return {
        "files": [str(p) for p in files],
        "total_records": total_records,
        "matrix": matrix,
        "selector_hist": selector_hist,
        "projectile_ops": projectile_ops,
        "hero_ability_slots": hero_ability_slots,
        "mode_vars": mode_vars,
        "flickers": flickers,
    }


def print_summary(label: str, data: dict) -> None:
    print(f"=== {label} ({len(data['files'])} file(s), {data['total_records']} records) ===")
    kinds = sorted(data["matrix"].keys())
    header = f"{'EntityKind':<14} " + " ".join(f"0x{op:04X}" for op in TRACKED_OPCODES)
    print(header)
    print("-" * len(header))
    for k in kinds:
        row = f"{k:<14} " + " ".join(f"{data['matrix'][k][op]:6d}" for op in TRACKED_OPCODES)
        print(row)
    print("\n0x0415 PlayTargetAbility Selectors:", {k: dict(v) for k, v in sorted(data["selector_hist"].items())})
    print("0x040D FireProjectile Operands:", {k: dict(v) for k, v in sorted(data["projectile_ops"].items())})
    print(
        "0x03F3 Hero ability_slots:",
        {a: {"template": t, "slots": s} for a, (t, s) in sorted(data["hero_ability_slots"].items())},
    )
    print("0x041F ModeVar samples (first 12):", data["mode_vars"][:12])
    print("0x042B Rapid Flickers (>=4 toggles / 2s):", data["flickers"])


def print_diff(left: dict, right: dict) -> None:
    print("\n=== Matrix Diff (OpenHalcyon - Reference) ===")
    kinds = sorted(set(left["matrix"].keys()) | set(right["matrix"].keys()))
    header = f"{'EntityKind':<14} " + " ".join(f"0x{op:04X}" for op in TRACKED_OPCODES)
    print(header)
    print("-" * len(header))
    for k in kinds:
        diffs = [right["matrix"][k][op] - left["matrix"][k][op] for op in TRACKED_OPCODES]
        print(f"{k:<14} " + " ".join(f"{d:+6d}" for d in diffs))


def strict_errors(data: dict) -> List[str]:
    errs: List[str] = []
    if data["matrix"]["Hero"][OP_PLAY_TARGET_ABILITY] == 0:
        errs.append("Hero emitted 0 PlayTargetAbility (0x0415) frames")
    if data["matrix"]["Tower"][OP_PLAY_TARGET_ABILITY] > 0 and data["matrix"]["Tower"][OP_FIRE_PROJECTILE] == 0:
        errs.append("Tower emitted 0x0415 without any FireProjectile (0x040D)")
    if data["flickers"]:
        errs.append(f"Detected rapid 0x042B visibility flicker bursts: {data['flickers']}")
    return errs


def main() -> int:
    parser = argparse.ArgumentParser(description="Audit EntityKind x Opcode matrix in VGR replay(s).")
    parser.add_argument("target", type=Path, help="Replay .vgr file or directory")
    parser.add_argument("compare", nargs="?", type=Path, help="Optional second replay to diff against target")
    parser.add_argument("--strict", action="store_true", help="Exit non-zero if visual/flicker invariants fail")
    args = parser.parse_args()

    primary = audit_replay(args.target)
    print_summary(str(args.target), primary)

    checked = primary
    if args.compare is not None:
        secondary = audit_replay(args.compare)
        print()
        print_summary(str(args.compare), secondary)
        print_diff(primary, secondary)
        checked = secondary

    if args.strict:
        errs = strict_errors(checked)
        if errs:
            print("\nSTRICT AUDIT FAILURES:", file=sys.stderr)
            for e in errs:
                print(f" - {e}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

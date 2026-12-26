#!/usr/bin/env python3
"""Cross-check the native buff and ability tables against OpenHalcyon's Rust rules.

The audit is read-only and static. It never evaluates Rust: it strips comments,
matches balanced delimiters and reads the literal definitions, so a finding is a
candidate to confirm in the source rather than proof of a wire bug.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path
from typing import Iterable, Iterator, Optional, Sequence

SCHEMA_VERSION = 1
SEVERITIES = ("error", "warn", "info")

BUFF_ENUM = Path("crates/protocol/src/packets/combat/buffs.rs")
BUFF_FLAGS = BUFF_ENUM.with_name("buff_flags.rs")
NATIVE_BUFF_COUNT = 1381
ABILITY_TABLE = Path("crates/data/src/ability_table.rs")
NATIVE_ABILITY_COUNT = 277
ABILITY_ARRAY = re.compile(
    r"\bNATIVE_ABILITIES\s*:\s*\[NativeAbilityMeta;\s*(\d+)\]\s*=\s*\[(.*?)\];", re.S
)
# Native columns packed into each NATIVE_BUFF_FLAGS byte, lowest bit first.
FLAG_CLIENT_EXPIRES_ON_TIMEOUT = 0x01
FLAG_SURVIVES_DEATH = 0x02
FLAG_HITS_UNTARGETABLE = 0x04
FLAG_ENDS_ON_ZERO_STACKS = 0x08
FLAG_COLUMNS = (
    ("f24", FLAG_CLIENT_EXPIRES_ON_TIMEOUT),
    ("f2c", FLAG_SURVIVES_DEATH),
    ("f2d", FLAG_HITS_UNTARGETABLE),
    ("f2e", FLAG_ENDS_ON_ZERO_STACKS),
)
CORE_FLAG_COLUMNS = FLAG_COLUMNS[:3]
GAME_SOURCE = Path("crates/game/src")
ORACLE_RS = GAME_SOURCE / "transport/recording/offline_ai_replay/oracle.rs"
FRIDA_ORACLE_PY = Path("scripts/frida_client_oracle.py")
HERO_WIRE = GAME_SOURCE / "abilities/hero_wire"
PACKETS = HERO_WIRE / "packets.rs"
HERO_WIRE_MOD = HERO_WIRE / "mod.rs"
PROFILES = Path("crates/data/src/ability_profiles.rs")
SIM_SOURCE = Path("crates/sim/src")
ENGINE_MOD = SIM_SOURCE / "heroes/engine/mod.rs"
ENGINE_EFFECTS = ENGINE_MOD.with_name("effects.rs")
KITS = SIM_SOURCE / "heroes/kits"
HEROES = SIM_SOURCE / "heroes"

BUFFS_FALLBACK = Path("assets/kindred_buffs_table.json")
ABILITIES_FALLBACK = Path("crates/data/assets/extra/abilities.json")

COOLDOWN_TOLERANCE = 0.05
ENERGY_TOLERANCE = 0.5
STARTUP_TOLERANCE = 0.02
COOLDOWN_LABEL = 44
ENERGY_LABEL = 54
RANGE_LABEL = 56

# These grants last for the match, an equipped item or an actor's lifetime.
PASSIVE_NAME = re.compile(
    r"^Buff_(?:Talent_|ARAL_|Blitz_|Shop_|Turret_|Minion_|Nexus_|RiverHero|"
    r"AmbientGold_|AttachCamera|Item_\w*Control)",
    re.IGNORECASE,
)
# Finite grants with neither cancel nor timeout in official captures:
# 334 (c65272bb, 12/12), 406 (b98d3255, 22/22), 684 (c65272bb + ff8a37e1),
# 808 (ARAL respawn_pulses.tsv, 2/2).
OFFICIAL_UNCANCELLED = frozenset({334, 406, 684, 808})
# BuffMutation names an instance, not a definition. Pair each verified grant
# helper with its expiry handler and the instance that receives Timeout.
TIMEOUT_PATHS = {
    "BaptistePerkEmpowered": (GAME_SOURCE / "replication/baptiste.rs", "empower", "append", "handle(instance)"),
    "Withdraw": (GAME_SOURCE / "replication/mirror.rs", "encode_recall_started_cast_and_buffs",
                 "encode_recall_complete", "recall_buff_instances(actor_id)[0]"),
}
STARTUP_NAME = re.compile(r"start_?\s*up|(?:pre)?[ _]?cast[ _]?delay", re.IGNORECASE)
NOT_A_DELAY = re.compile(r"slow|amount", re.IGNORECASE)
STRUCTURE_NAME = re.compile(r"structure|turret", re.IGNORECASE)
STRUCTURE_CODE = re.compile(
    r"\bKind::(?:Tower|Crystal|Armory)|Coverage::Attackable|STRUCTURE_DAMAGE|"
    r"is_structure|structure_|turret_|TURRET_|Turret|\.with_beam_opts\s*\("
)
UNTARGETABLE_CODE = re.compile(r"\buntargetable\b|\binvulnerable\b", re.IGNORECASE)

# Function name -> index of the BuffDefinition argument. Duration follows it.
GRANT_CALLS = {
    "apply_buff": 3, "grant_effect": 3, "buff_prefix": 3, "timed_self": 2,
    "apply_buff_raw": 3, "raw_prefix": 3,
}
MARK_CALLS = {
    "add_mark": (1, 4),
    "add_mark_ticks": (1, 4),
    "add_mark_with_duration": (1, 5),
}
INFINITE = re.compile(r"-\s*1(?:\.0*)?\b|INFINIT|f32::MAX|u64::MAX|PERMANENT|^\s*0?\.0*\s*$|^\s*0\.?\s*$")


class AuditInputError(Exception):
    """A required file is missing or does not have the audited shape."""


@dataclass(frozen=True)
class Finding:
    rule: str
    severity: str
    entity: str
    file: str
    line: int
    expected: str
    actual: str
    metadata: dict = field(default_factory=dict)


@dataclass(frozen=True)
class Site:
    file: str
    line: int
    duration: str
    finite: bool
    explicit_timeout: bool = False


@dataclass
class Grants:
    direct: dict = field(default_factory=lambda: defaultdict(list))
    # A SimBuffKind arm selects the definition, but no duration was resolved.
    mapped: dict = field(default_factory=dict)
    untargetable: dict = field(default_factory=dict)


@dataclass
class AbilitySpec:
    ability_id: str
    file: str
    line: int
    calls: dict
    opener: str = "slot"


# ---------------------------------------------------------------- Rust scanning


def strip_comments(source: str) -> str:
    """Blank comments without moving offsets, so line numbers stay correct."""
    pattern = re.compile(r'"(?:\\.|[^"\\])*"|//[^\n]*|/\*.*?\*/', re.DOTALL)

    def blank(match: re.Match) -> str:
        text = match[0]
        return text if text[0] == '"' else re.sub(r"[^\n]", " ", text)

    return pattern.sub(blank, source)


def strip_tests(source: str) -> str:
    """Blank test modules and standalone test functions, preserving line numbers."""
    item = (r"#\[(?:cfg\(test\)|(?:tokio::)?test)\]\s*(?:#\[[^\n]*\]\s*)*"
            r"(?:pub\S*\s+)?(?:async\s+)?(?:mod\s+\w+|fn\s+\w+[^{;]*)\s*\{")
    end = 0
    for match in re.finditer(item, source):
        if match.start() < end:
            continue
        end = closing(source, match.end() - 1)
        source = source[: match.start()] + re.sub(r"[^\n]", " ", source[match.start() : end]) + source[end:]
    return source


def closing(source: str, start: int) -> int:
    """Return the offset after the delimiter that closes `source[start]`."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    stack = []
    i = start
    while i < len(source):
        char = source[i]
        if char == '"':
            i += 1
            while i < len(source) and source[i] != '"':
                i += 2 if source[i] == "\\" else 1
        elif char in pairs:
            stack.append(pairs[char])
        elif stack and char == stack[-1]:
            stack.pop()
            if not stack:
                return i + 1
        i += 1
    raise AuditInputError(f"unbalanced delimiter at offset {start}")


def arguments(source: str, start: int) -> tuple[list[str], int]:
    """Split the call opened at `start` on its top-level commas."""
    end = closing(source, start)
    out, last, i = [], start + 1, start + 1
    while i < end - 1:
        char = source[i]
        if char in '([{':
            i = closing(source, i)
            continue
        if char == '"':
            i = source.index('"', i + 1)
        elif char == ",":
            out.append(source[last:i].strip())
            last = i + 1
        i += 1
    tail = source[last : end - 1].strip()
    return out + [tail] * bool(tail), end


def line_at(source: str, offset: int) -> int:
    return source.count("\n", 0, offset) + 1


class Tree:
    """Comment-free Rust sources below one repository root."""

    def __init__(self, root: Path):
        self.root = root
        self.cache: dict[Path, str] = {}

    def read(self, relative: Path) -> str:
        if relative not in self.cache:
            path = self.root / relative
            if not path.is_file():
                raise AuditInputError(f"missing Rust source: {path}")
            self.cache[relative] = strip_tests(strip_comments(path.read_text(encoding="utf-8")))
        return self.cache[relative]

    def below(self, relative: Path) -> Iterator[tuple[str, str]]:
        sources = {}
        excluded = set()
        for path in sorted((self.root / relative).rglob("*.rs")):
            name = path.relative_to(self.root)
            if any(re.search(r"(?:^|_)tests?(?:_|$)", part) for part in name.with_suffix("").parts):
                continue
            source = self.read(name)
            sources[name] = source
            # External test modules can have ordinary names such as recording/wire_instances.rs.
            base = name.parent if name.stem in ("lib", "main", "mod") else name.with_suffix("")
            for module in re.findall(r"#\[cfg\(test\)\]\s*(?:pub\S*\s+)?mod\s+(\w+)\s*;", source):
                excluded.add(base / module)
        for name, source in sources.items():
            if name.with_suffix("") not in excluded and excluded.isdisjoint(name.parents):
                yield name.as_posix(), source


def numbers(expression: str) -> Optional[list[float]]:
    """Evaluate the array forms used by the ability and kit tables."""
    text = expression.strip().replace("_f32", "").replace("f32", "")
    number = r"-?\d[\d_]*\.?\d*"
    if match := re.fullmatch(rf"cd1\(\s*({number})\s*\)", text):
        return [float(match[1])] * 5
    if match := re.fullmatch(rf"cd3\(\s*({number})\s*,\s*({number})\s*,\s*({number})\s*,?\s*\)", text):
        values = [float(match[i]) for i in (1, 2, 3)]
        return values + [values[2]] * 2
    if match := re.fullmatch(rf"\[\s*({number})\s*;\s*(\d+)\s*\]", text):
        return [float(match[1])] * int(match[2])
    if match := re.fullmatch(rf"\[\s*((?:{number}\s*,?\s*)+)\]", text):
        return [float(item) for item in match[1].split(",") if item.strip()]
    if re.fullmatch(number, text):
        return [float(text)]
    return None


def value_spec(
    expression: str, native_table: Optional[dict[str, dict]] = None
) -> tuple[Optional[str], Optional[list[float]]]:
    """Read `ValueSpec::constant/var/var3/var_scaled(...)` or `native_*(...)` as `(variable, ranks)`."""
    if native_table:
        native = re.match(r"(?:\w+::)*native_(cd|cost|range|startup)(?:_\w+)?\s*\(", expression)
        if native:
            args, _ = arguments(expression, native.end() - 1)
            if args and args[0].startswith('"'):
                meta = native_table.get(args[0].strip('"'))
                if meta:
                    field_map = {
                        "cd": ("cooldown_var", "cooldowns"),
                        "cost": ("energy_cost_var", "energy_costs"),
                        "range": ("range_var", "range"),
                        "startup": ("startup_var", "startup"),
                    }
                    var_key, val_key = field_map[native[1]]
                    return meta.get(var_key), meta.get(val_key)
    match = re.match(r"ValueSpec::(\w+)\s*\(", expression)
    if not match:
        return None, None
    args, _ = arguments(expression, match.end() - 1)
    if match[1] == "constant":
        values = numbers(args[0]) if args else None
        return None, values * 5 if values else None
    if match[1].startswith("var") and len(args) > 1 and args[0].startswith('"'):
        return args[0].strip('"'), numbers(args[1])
    return None, None


# -------------------------------------------------------------- Rust extraction


def parse_buff_enum(tree: Tree) -> list[tuple[str, int, int]]:
    source = tree.read(BUFF_ENUM)
    match = re.search(r"\benum\s+BuffDefinition\s*\{", source)
    if not match:
        raise AuditInputError(f"no `enum BuffDefinition` in {BUFF_ENUM.as_posix()}")
    end = closing(source, match.end() - 1)
    entry = re.compile(r"\b([A-Z]\w*)\s*=\s*(0x[\da-fA-F_]+|\d[\d_]*)")
    return [
        (item[1], int(item[2].replace("_", ""), 0), line_at(source, item.start()))
        for item in entry.finditer(source, match.end(), end)
    ]


def variants_in(source: str, anchor: str, opener: str, path: Path) -> tuple[dict[str, int], str]:
    """Return variant line numbers and the balanced body that contains them."""
    match = re.search(anchor, source)
    if not match:
        raise AuditInputError(f"cannot find /{anchor}/ in {path.as_posix()}")
    start = source.index(opener, match.end())
    end = closing(source, start)
    return {
        item[1]: line_at(source, item.start())
        for item in re.compile(r"BuffDefinition::(\w+)").finditer(source, start, end)
    }, source[start:end]


def active_flag_columns(rows: Iterable[dict]) -> tuple[tuple[str, int], ...]:
    """Select the native flag columns supplied by the table (optional ``f2e``)."""
    rows_list = list(rows)
    has_f2e = [row for row in rows_list if "f2e" in row]
    if not has_f2e:
        return CORE_FLAG_COLUMNS
    if len(has_f2e) != len(rows_list):
        raise AuditInputError("native buff table has inconsistent `f2e` coverage across rows")
    return FLAG_COLUMNS


def pack_flags(row: dict, columns: Sequence[tuple[str, int]] = FLAG_COLUMNS) -> int:
    for column, _ in columns:
        if row.get(column) not in (0, 1):
            raise AuditInputError(f"buff {row['id']} has a non-boolean {column}: {row.get(column)!r}")
    return sum(bit for column, bit in columns if row[column])


def packed_table(
    rows: Iterable[dict],
    columns: Optional[Sequence[tuple[str, int]]] = None,
) -> list[int]:
    """Pack the native table, which must cover every ID exactly once."""
    rows = sorted(rows, key=lambda row: row["id"])
    if [row["id"] for row in rows] != list(range(NATIVE_BUFF_COUNT)):
        raise AuditInputError(f"the native buff table must hold IDs 0..{NATIVE_BUFF_COUNT - 1} exactly once")
    active = active_flag_columns(rows) if columns is None else tuple(columns)
    return [pack_flags(row, active) for row in rows]


def parse_buff_flags(tree: Tree) -> list[int]:
    source = tree.read(BUFF_FLAGS)
    match = re.search(r"\bNATIVE_BUFF_FLAGS\s*:[^=]*=\s*\[", source)
    if not match:
        raise AuditInputError(f"no `NATIVE_BUFF_FLAGS` in {BUFF_FLAGS.as_posix()}")
    body = source[match.end():closing(source, match.end() - 1)]
    return [int(item, 0) for item in re.findall(r"0x[\da-fA-F]+|\d+", body)]


def render_buff_flags(source: str, flags: list[int]) -> str:
    """Replace the array body, leaving the handwritten accessors alone."""
    rows = "".join(
        "    " + " ".join(f"0x{flag:02x}," for flag in flags[start:start + 16]) + "\n"
        for start in range(0, len(flags), 16)
    )
    pattern = r"(\bNATIVE_BUFF_FLAGS\s*:[^=]*=\s*\[)[^\]]*(\];)"
    rendered, count = re.subn(pattern, lambda match: f"{match[1]}\n{rows}{match[2]}", source)
    if count != 1:
        raise AuditInputError(f"expected one `NATIVE_BUFF_FLAGS` array in {BUFF_FLAGS.as_posix()}")
    return rendered


def audit_buff_flags(tree: Tree, table: dict[int, dict]) -> tuple[list[Finding], dict]:
    columns = active_flag_columns(table.values())
    mask = sum(bit for _, bit in columns)
    expected = packed_table(table.values(), columns)
    actual = parse_buff_flags(tree)
    where = (BUFF_FLAGS.as_posix(), line_at(tree.read(BUFF_FLAGS), tree.read(BUFF_FLAGS).index("NATIVE_BUFF_FLAGS")))
    findings = []
    if len(actual) != len(expected):
        findings.append(Finding("native_buff_flags_length", "error", "NATIVE_BUFF_FLAGS", *where,
                                f"{len(expected)} entries", f"{len(actual)} entries"))
    matched = 0
    for raw, (want, raw_got) in enumerate(zip(expected, actual)):
        got = raw_got & mask
        if want == got:
            matched += 1
            continue
        findings.append(Finding("native_buff_flags_drift", "error", f"{table[raw]['name']} ({raw})", *where,
                                f"0x{want:02x}", f"0x{got:02x}", {"id": raw, "mask": mask}))
    return findings, {
        "native_buff_flags_matched": matched,
        "native_buff_flags_total": len(expected),
        "native_buff_flags_mask": mask,
    }


def audit_oracle_buff_rules(tree: Tree) -> list[Finding]:
    """Ensure replay and client oracles query NATIVE_BUFF_FLAGS directly without stance whitelists."""
    findings: list[Finding] = []
    if (tree.root / ORACLE_RS).is_file():
        source = tree.read(ORACLE_RS)
        path = ORACLE_RS.as_posix()
        if match := re.search(r"\bDEATH_CLEAR_SELF_STANCE_DEFS\b", source):
            findings.append(Finding(
                "oracle_hardcoded_buff_whitelist", "error", "DEATH_CLEAR_SELF_STANCE_DEFS",
                path, line_at(source, match.start()),
                "table-driven NativeBuffFlags f24/f2c lookup",
                "hardcoded self-stance buff ID whitelist",
            ))
        for method in ("client_expires_on_timeout", "survives_death", "ends_on_zero_stacks"):
            if f"NativeBuffFlags::{method}" not in source:
                findings.append(Finding(
                    "oracle_missing_native_flag_lookup", "error", f"NativeBuffFlags::{method}",
                    path, 1,
                    f"oracle.rs queries NativeBuffFlags::{method}",
                    "predicate missing from oracle.rs",
                ))
    py_path = tree.root / FRIDA_ORACLE_PY
    if py_path.is_file():
        py_source = py_path.read_text(encoding="utf-8")
        if match := re.search(r"^\s*DEATH_CLEAR_SELF_STANCE_DEFS\s*=", py_source, re.M):
            findings.append(Finding(
                "oracle_hardcoded_buff_whitelist", "error", "DEATH_CLEAR_SELF_STANCE_DEFS",
                FRIDA_ORACLE_PY.as_posix(), line_at(py_source, match.start()),
                "table-driven NATIVE_BUFF_FLAGS f24/f2c lookup",
                "hardcoded self-stance buff ID whitelist",
            ))
    return findings


def table_driven(tree: Tree, path: Path, function: str) -> bool:
    """Whether a Rust predicate falls back to the packed native table."""
    source = tree.read(path)
    match = re.search(rf"fn\s+{function}\s*\([^)]*\)[^{{]*", source)
    if not match:
        return False
    start = source.index("{", match.end())
    return "native_flags()" in source[start:closing(source, start)]


def override_arms(tree: Tree, path: Path, function: str) -> dict[str, tuple[bool, int]]:
    """Read explicit `BuffDefinition::X | ... => true|false` arms of a predicate."""
    source = tree.read(path)
    match = re.search(rf"fn\s+{function}\s*\([^)]*\)[^{{]*", source)
    start = source.index("{", match.end())
    arms = {}
    arm = re.compile(r"((?:\|?\s*BuffDefinition::\w+\s*)+)=>\s*(true|false)")
    for item in arm.finditer(source, start, closing(source, start)):
        for variant in re.finditer(r"BuffDefinition::(\w+)", item[1]):
            arms[variant[1]] = (item[2] == "true", line_at(source, item.start(1) + variant.start()))
    return arms


def table_predicate(tree: Tree, path: Path, function: str, bit: int) -> dict[str, int]:
    """Variants for which `!flag`, after explicit overrides, is true."""
    flags = parse_buff_flags(tree)
    arms = override_arms(tree, path, function)
    source = tree.read(path)
    line = line_at(source, re.search(rf"fn\s+{function}\b", source).start())
    return {
        variant: arms.get(variant, (True, line))[1]
        for variant, raw, _ in parse_buff_enum(tree)
        if arms.get(variant, (raw < len(flags) and not flags[raw] & bit, line))[0]
    }


def parse_cancel_sets(tree: Tree) -> tuple[dict[str, int], dict[str, int], bool]:
    source = tree.read(PACKETS)
    cancels, body = variants_in(source, r"fn\s+requires_cancel_on_timeout\s*\([^)]*\)[^{]*", "{", PACKETS)
    if table_driven(tree, PACKETS, "requires_cancel_on_timeout"):
        cancels = table_predicate(tree, PACKETS, "requires_cancel_on_timeout", FLAG_CLIENT_EXPIRES_ON_TIMEOUT)
    marks, _ = variants_in(source, r"fn\s+is_kit_mark\s*\([^)]*\)[^{]*", "{", PACKETS)
    return cancels, marks, bool(re.search(r"\bis_kit_mark\s*\(", body))


def parse_cleared_by_death(tree: Tree) -> dict[str, int]:
    if table_driven(tree, HERO_WIRE_MOD, "cleared_by_death"):
        return table_predicate(tree, HERO_WIRE_MOD, "cleared_by_death", FLAG_SURVIVES_DEATH)
    source = tree.read(HERO_WIRE_MOD)
    helper = r"fn\s+cleared_by_death\s*\([^)]*\)[^{]*"
    if re.search(helper, source):
        return variants_in(source, helper, "{", HERO_WIRE_MOD)[0]
    inline = r"let\s+cleared_by_death\s*=\s*dead\s*&&\s*matches!\s*"
    return variants_in(source, inline, "(", HERO_WIRE_MOD)[0]


def is_finite(duration: str) -> bool:
    return not INFINITE.search(duration)


def function_spans(source: str) -> list[tuple[int, int]]:
    spans = []
    for match in re.finditer(r"\bfn\s+\w+", source):
        brace = re.compile(r"[{;]").search(source, match.end())
        if brace and brace[0] == "{":
            spans.append((match.start(), closing(source, brace.start())))
    return spans


def enclosing(spans: list[tuple[int, int]], offset: int) -> Optional[tuple[int, int]]:
    around = (span for span in spans if span[0] <= offset < span[1])
    return min(around, key=lambda span: span[1] - span[0], default=None)


def calls_in(source: str, names: Iterable[str]) -> Iterator[tuple[re.Match, list[str]]]:
    for match in re.finditer(r"\b(" + "|".join(names) + r")\s*\(", source):
        if not source[: match.start()].rstrip().endswith("fn"):
            yield match, arguments(source, match.end() - 1)[0]


def persistent_prefixes(tree: Tree) -> set[str]:
    """Read the -1.0 override from the encoder, independently of simulation deadlines."""
    if not (tree.root / PACKETS).is_file():
        return set()
    source = tree.read(PACKETS)
    function = re.search(r"fn\s+buff_prefix\s*\([^)]*\)[^{]*\{", source)
    if not function:
        return set()
    body = source[function.end():closing(source, function.end() - 1)]
    override = re.search(r"if\s+matches!\s*\(\s*definition\s*,([^)]*)\)\s*\{\s*-1(?:\.0*)?\s*\}", body)
    return set(re.findall(r"BuffDefinition::(\w+)", override[1])) if override else set()


def direct_grants(source: str, persistent: set[str]) -> Iterator[tuple[int, str, str]]:
    """Yield literal grants, including local aliases and explicit BuffPrefix initializers."""
    aliases = ["BuffDefinition", *re.findall(r"\bBuffDefinition\s+as\s+(\w+)", source)]
    definition = re.compile(r"(?:\b\w+::)*(?:" + "|".join(aliases) + r")::(\w+)(?:\.as_raw\(\)|\s+as\s+u16)?")
    spans = None
    for match, args in calls_in(source, GRANT_CALLS):
        index = GRANT_CALLS[match[1]]
        if len(args) <= index + 1 or (match[1] == "timed_self" and args[:2] == ["0", "0"]):
            continue
        argument, duration = args[index:index + 2]
        overrides = persistent if match[1] in ("apply_buff", "buff_prefix") else ()
        if variant := definition.fullmatch(argument):
            yield match.start(), variant[1], "-1.0" if variant[1] in overrides else duration
            continue

        # Follow a local packet helper that forwards definition and seconds,
        # e.g. replication/baptiste.rs grant(actor, instance, def, seconds).
        if not argument.isidentifier():
            continue
        if spans is None:
            spans = function_spans(source)
        span = enclosing(spans, match.start())
        if not span:
            continue
        helper = re.match(r"fn\s+(\w+)\s*\(", source[slice(*span)])
        if not helper or helper[1] in GRANT_CALLS:
            continue
        params, _ = arguments(source, span[0] + helper.end() - 1)
        names = [param.partition(":")[0].strip() for param in params]
        if argument not in names or (duration not in names and not numbers(duration)):
            continue
        for call, values in calls_in(source, [helper[1]]):
            if len(values) != len(names):
                continue
            bound = dict(zip(names, values))
            if variant := definition.fullmatch(bound[argument]):
                yield call.start(), variant[1], "-1.0" if variant[1] in overrides else bound.get(duration, duration)

    for match in re.finditer(r"(?<!-> )\bBuffPrefix\s*\{", source):
        fields, _ = arguments(source, match.end() - 1)
        values = {key.strip(): value.strip() for key, sep, value in
                  (field.partition(":") for field in fields) if sep}
        if variant := definition.fullmatch(values.get("definition", "")):
            yield match.start(), variant[1], values.get("duration_bits", "duration_bits")


def explicit_timeout_buffs(tree: Tree) -> dict[str, tuple[str, tuple[int, int]]]:
    """Limit each verified timeout to the corresponding grant function's span."""
    managed = {}
    for variant, (path, grant, expiry, instance) in TIMEOUT_PATHS.items():
        if not (tree.root / path).is_file():
            continue
        source = tree.read(path)
        functions = {re.match(r"fn\s+(\w+)", source[start:end])[1]: (start, end)
                     for start, end in function_spans(source)}
        if grant not in functions or expiry not in functions:
            continue
        body = source[slice(*functions[expiry])]
        for mutation in re.finditer(r"\bBuffMutation\s*\{", body):
            fields, _ = arguments(body, mutation.end() - 1)
            fields = ["".join(field.split()) for field in fields]
            if (f"instance:{instance}" in fields
                    and any(re.fullmatch(r"change:(?:\w+::)*BuffChange::Timeout", field) for field in fields)):
                managed[variant] = (path.as_posix(), functions[grant])
                break
    return managed


def parse_grants(tree: Tree) -> Grants:
    grants = Grants()
    persistent = persistent_prefixes(tree)
    timeout_managed = explicit_timeout_buffs(tree)
    kinds: dict[str, set[str]] = defaultdict(set)
    for name, source in tree.below(GAME_SOURCE):
        spans = None
        for offset, variant, expression in direct_grants(source, persistent):
            line = line_at(source, offset)
            duration = " ".join(expression.split())
            if spans is None:
                spans = function_spans(source)
            span = enclosing(spans, offset)
            managed = timeout_managed.get(variant) == (name, span)
            grants.direct[variant].append(Site(name, line, duration, is_finite(duration), managed))
            body = re.sub(r"\b\w+::\w+", "", source[slice(*span)]) if span else ""
            if UNTARGETABLE_CODE.search(body):
                grants.untargetable.setdefault(variant, (name, line))
        # The scene emits every entry in PASSIVES through declaration() with
        # an infinite duration, including controllers with no individual call.
        if name == (GAME_SOURCE / "modes/scene/hero_passives.rs").as_posix():
            table = re.search(r"const PASSIVES:[^=]+=\s*&\[", source)
            if table and "duration_bits: BuffApplication::INFINITE_DURATION_BITS" in source:
                end = closing(source, table.end() - 1)
                for entry in re.compile(r"Buff::(\w+)").finditer(source, table.end(), end):
                    grants.direct[entry[1]].append(Site(name, line_at(source, entry.start()), "-1.0", False))

        arms = r"((?:SimBuffKind::\w+\s*\|?\s*)+)=>\s*(?:Some\()?\s*BuffDefinition::(\w+)"
        for arm in re.finditer(arms, source):
            for kind in re.findall(r"SimBuffKind::(\w+)", arm[1]):
                kinds[kind].add(arm[2])
            grants.mapped.setdefault(arm[2], (name, line_at(source, arm.start())))

    # Even a mapped kind without a traceable add_mark call has a known
    # advertised lifetime when buff_prefix unconditionally overrides it.
    for variant in persistent & grants.mapped.keys():
        name, line = grants.mapped[variant]
        grants.direct[variant].append(Site(name, line, "-1.0", False))

    if not (tree.root / ENGINE_MOD).is_file():
        return grants
    marks: dict[str, set[str]] = defaultdict(set)
    arms = r"((?:marks::\w+\s*\|?\s*)+)=>\s*SimBuffKind::(\w+)"
    for arm in re.finditer(arms, tree.read(ENGINE_MOD)):
        for mark in re.findall(r"marks::(\w+)", arm[1]):
            marks[mark] |= kinds[arm[2]]
    for name, source in tree.below(SIM_SOURCE):
        for match, args in calls_in(source, MARK_CALLS):
            mark_at, duration_at = MARK_CALLS[match[1]]
            if len(args) <= duration_at:
                continue
            mark = re.fullmatch(r"(?:\w+::)*marks::(\w+)", args[mark_at])
            duration = " ".join(args[duration_at].split())
            for variant in marks.get(mark[1], ()) if mark else ():
                advertised = "-1.0" if variant in persistent else duration
                site = Site(name, line_at(source, match.start()), advertised, is_finite(advertised))
                grants.direct[variant].append(site)
    return grants


def parse_ability_table(tree: Tree) -> dict[str, dict]:
    """Read compiled `NATIVE_ABILITIES` metadata keyed by ability ID."""
    if not (tree.root / ABILITY_TABLE).is_file():
        return {}
    match = ABILITY_ARRAY.search(tree.read(ABILITY_TABLE))
    if not match:
        return {}
    table = {}
    for row in match[2].splitlines():
        aid = re.search(r'ability_id:\s*"([^"]+)"', row)
        if not aid:
            continue
        entry = {}
        for key in ("cooldown_var", "energy_cost_var", "range_var", "startup_var"):
            m = re.search(rf'{key}:\s*Some\("([^"]+)"\)', row)
            entry[key] = m[1] if m else None
        for key in ("cooldowns", "energy_costs", "range", "startup"):
            m = re.search(rf"{key}:\s*Some\((\[[^\]]+\])\)", row)
            entry[key] = numbers(m[1]) if m else None
        table[aid[1]] = entry
    return table


def kits_use_native_energy(tree: Tree) -> bool:
    """Whether `kits/mod.rs` populates `slot`/`alt_slot` energy costs from `native_ability`."""
    kits_mod = KITS / "mod.rs"
    if not (tree.root / kits_mod).is_file():
        return False
    source = tree.read(kits_mod)
    return "native_ability(" in source and "energy_costs" in source


def parse_slot_specs(
    tree: Tree, native_table: Optional[dict[str, dict]] = None
) -> list[tuple[str, str, Optional[list[float]], int]]:
    """Return `(ability_id, cooldown variable, cooldowns, line)` per wire slot."""
    source = tree.read(PROFILES)
    out = []
    for match in re.finditer(r"SlotWireSpec::(new|with_cd_var|native)\s*\(", source):
        args, _ = arguments(source, match.end() - 1)
        if not args or not args[0].startswith('"'):
            continue
        ability = args[0].strip('"')
        line = line_at(source, match.start())
        if match[1] == "native":
            meta = (native_table or {}).get(ability, {})
            variable = meta.get("cooldown_var") or "Cooldown"
            curve = meta.get("cooldowns")
            out.append((ability, variable, curve, line))
            continue
        if len(args) < 2:
            continue
        named = args[1].startswith('"') and len(args) > 2
        variable = args[1].strip('"') if named else "Cooldown"
        curve = numbers(args[2 if named else 1])
        out.append((ability, variable, curve, line))
    return out


def parse_profile_slots(tree: Tree) -> dict[tuple[str, str, int], str]:
    """Map `(template, slot, form)` to the ability ID in its profile."""
    source = tree.read(PROFILES)
    spec = re.compile(r'SlotWireSpec::\w+\s*\(\s*"([^"]+)"')
    out = {}
    starts = list(re.finditer(r"HeroAbilityProfile::new\s*\(\s*EntityTemplate::(\w+)", source))
    for start, following in zip(starts, starts[1:] + [None]):
        body = source[start.start() : following.start() if following else len(source)]
        for i, ability in enumerate(spec.findall(body)[:6]):
            out[start[1], "ABC"[i % 3], i // 3] = ability
    return out


def parse_kits(tree: Tree, slots: dict) -> list[AbilitySpec]:
    out = []
    opener = re.compile(r"(?<![\w.])(slot|alt_slot|sub)\s*\(")
    method = re.compile(r"\s*\.(\w+)\s*\(")
    for name, source in tree.below(KITS):
        for match in opener.finditer(source):
            if source[: match.start()].rstrip().endswith("fn"):
                continue
            args, end = arguments(source, match.end() - 1)
            if match[1] == "sub":
                ability = args[0].strip('"') if args and args[0].startswith('"') else None
            else:
                key = [re.fullmatch(rf"{kind}::(\w+)", arg) for kind, arg in zip("TS", args)]
                if len(key) < 2 or not all(key):
                    continue
                ability = slots.get((key[0][1], key[1][1], int(match[1] == "alt_slot")))
            if not ability:
                continue
            calls = {}
            while link := method.match(source, end):
                link_args, end = arguments(source, link.end() - 1)
                calls[link[1]] = (link_args[0] if link_args else "", line_at(source, link.start(1)))
            out.append(AbilitySpec(ability, name, line_at(source, match.start()), calls, match[1]))
    return out


# ----------------------------------------------------------------------- Checks


def audit_buffs(tree: Tree, table: dict[int, dict]) -> tuple[list[Finding], dict]:
    enum = parse_buff_enum(tree)
    cancels, kit_marks, includes_marks = parse_cancel_sets(tree)
    forced = {**kit_marks, **cancels} if includes_marks else cancels
    cleared = parse_cleared_by_death(tree)
    grants = parse_grants(tree)
    enum_file, packets_file, mod_file = (p.as_posix() for p in (BUFF_ENUM, PACKETS, HERO_WIRE_MOD))
    findings: list[Finding] = []
    seen: dict[int, str] = {}
    death_rows = []

    for variant, raw, line in enum:
        entity = f"BuffDefinition::{variant} ({raw})"
        if raw in seen:
            findings.append(Finding("duplicate_raw_id", "error", entity, enum_file, line,
                                    "one variant per native ID", f"also BuffDefinition::{seen[raw]}", {"id": raw}))
        seen.setdefault(raw, variant)
        row = table.get(raw)
        if row is None:
            findings.append(Finding("out_of_range_id", "error", entity, enum_file, line,
                                    "ID present in the native buff table", "no such row", {"id": raw}))
            continue
        sites = grants.direct.get(variant, [])
        finite = [site for site in sites if site.finite]
        infinite = [site for site in sites if not site.finite]
        mapped = grants.mapped.get(variant)
        metadata = {
            "id": raw, "table_name": row["name"], "f24": row["f24"], "f2c": row["f2c"], "f2d": row["f2d"],
            "finite_grants": [f"{s.file}:{s.line} ({s.duration})" for s in finite],
            "infinite_grants": [f"{s.file}:{s.line} ({s.duration})" for s in infinite],
        }

        if row["f24"] == 0 and variant not in forced:
            if PASSIVE_NAME.match(row["name"]):
                severity, bucket, where = "info", "passive_permanent", (enum_file, line)
            elif raw in OFFICIAL_UNCANCELLED:
                severity, bucket, where = "info", "official_uncancelled", (enum_file, line)
            elif uncovered := next((site for site in finite if not site.explicit_timeout), None):
                severity, bucket, where = "error", "finite_grant", (uncovered.file, uncovered.line)
            elif finite:
                severity, bucket, where = "info", "explicit_timeout", (finite[0].file, finite[0].line)
            elif infinite:
                # `end_buff_for_def` always cancels a grant with no duration.
                severity, bucket = "info", "infinite_grant"
                where = (infinite[0].file, infinite[0].line)
            elif mapped:
                severity, bucket, where = "warn", "unresolved_duration", mapped
            else:
                severity, bucket, where = "info", "not_granted", (enum_file, line)
            findings.append(Finding("f24_zero_missing_cancel", severity, entity, *where,
                                    "requires_cancel_on_timeout == true (f24=0)",
                                    f"no forced cancel on timeout; {bucket}",
                                    {**metadata, "bucket": bucket}))
        if row["f24"] == 1 and variant in forced:
            only_infinite = bool(infinite) and not finite
            actual = ("only granted with an infinite duration" if only_infinite else
                      "granted with a finite duration" if finite else "grant duration not resolved")
            findings.append(Finding("f24_one_redundant_cancel", "info" if only_infinite else "warn", entity,
                                    packets_file, forced[variant],
                                    "client expires a finite grant itself (f24=1)",
                                    f"0x0445 is forced on timeout; {actual}", metadata))
        if variant in cleared:
            death_rows.append({"variant": variant, **{k: metadata[k] for k in ("id", "table_name", "f24", "f2c", "f2d")}})
            if row["f2c"] == 1:
                findings.append(Finding("cleared_by_death_flag_mismatch", "warn", entity, mod_file, cleared[variant],
                                        "f2c=0 for a buff whose death cancel is suppressed",
                                        "f2c=1, so the client keeps it across respawn", metadata))
        elif row["f2c"] == 0 and (sites or mapped):
            where = (sites[0].file, sites[0].line) if sites else mapped
            findings.append(Finding("cleared_by_death_flag_mismatch", "info", entity, *where,
                                    "client clears it on death (f2c=0)",
                                    "not in cleared_by_death; may send 0x0445 for a dead actor", metadata))
        if row["f2d"] == 0 and variant in grants.untargetable:
            findings.append(Finding("untargetable_filter_mismatch", "info", entity, *grants.untargetable[variant],
                                    "f2d=1 to reach an untargetable actor",
                                    "f2d=0 and the granting function handles untargetable actors", metadata))

    stats = {
        "buff_definitions_checked": len(enum),
        "requires_cancel_on_timeout": len(cancels),
        "is_kit_mark": len(kit_marks),
        "force_cancel_union": len(forced),
        "cleared_by_death": death_rows,
    }
    return findings, stats


def select_variables(ability: dict) -> dict[str, dict]:
    """Resolve duplicate names like the runtime: a named stat beats a placeholder."""
    out: dict[str, dict] = {}
    for variable in ability["variables"]:
        if variable.get("stat_label") is None and variable["name"] in out:
            continue
        out[variable["name"]] = variable
    return out


def ranks_of(variable: dict, max_rank: int) -> list[float]:
    ranks = variable.get("ranks") or [variable["base"]] * max_rank
    return [float(value) for value in ranks[:max_rank]]


def ability_row(ability: dict) -> str:
    """Canonical one-line Rust initializer, including rank padding and the wire FNV-1a key."""
    ability_id = ability["ability_id"]
    key = 0x811c9dc5
    for byte in ability_id.encode():
        key = ((key ^ byte) * 0x01000193) & 0xffffffff
    rank = min(max(ability.get("max_rank_guess", 5), 1), 5)
    variables = select_variables(ability).values()

    def stat(label: int, name: str, positive: bool = False) -> Optional[dict]:
        # Cooldown2 can have label 44 while Cooldown is the actual charge refill.
        by_label = None
        for v in variables:
            named = v["name"].casefold().replace("_", " ") == name
            if not named and v.get("stat_label_id") != label:
                continue
            if positive and not any(x > 0 for x in ranks_of(v, rank)):
                continue
            if named:
                return v
            if by_label is None:
                by_label = v
        return by_label

    def curve(v: Optional[dict]) -> str:
        if v is None:
            return "None"
        values = ranks_of(v, rank)
        values += [values[-1]] * (5 - len(values))
        return f"Some({values})"

    def var(v: Optional[dict]) -> str:
        return f"Some({json.dumps(v['name'])})" if v else "None"

    cd = stat(COOLDOWN_LABEL, "cooldown")
    energy = stat(ENERGY_LABEL, "energy cost", positive=True)
    reach = stat(RANGE_LABEL, "range")
    startup = next((v for v in variables if STARTUP_NAME.search(v["name"])
                    and not NOT_A_DELAY.search(v["name"]) and any(x > 0 for x in ranks_of(v, rank))), None)
    return (f"    NativeAbilityMeta {{ ability_id: {json.dumps(ability_id)}, cooldown_key: 0x{key:08x}, "
            f"max_rank: {rank}, cooldown_var: {var(cd)}, cooldowns: {curve(cd)}, "
            f"energy_cost_var: {var(energy)}, energy_costs: {curve(energy)}, "
            f"range_var: {var(reach)}, range: {curve(reach)}, "
            f"startup_var: {var(startup)}, startup: {curve(startup)} }},")


def native_abilities(heroes: list[dict]) -> list[dict]:
    abilities = sorted((a for h in heroes for a in h["abilities"]), key=lambda a: a["ability_id"])
    if len({a["ability_id"] for a in abilities}) != len(abilities):
        raise AuditInputError("duplicate ability_id in abilities.json")
    return abilities


def render_ability_table(source: str, heroes: list[dict]) -> str:
    abilities = native_abilities(heroes)
    if len(abilities) != NATIVE_ABILITY_COUNT:
        raise AuditInputError(f"expected {NATIVE_ABILITY_COUNT} native abilities, found {len(abilities)}")
    rows = "\n".join(map(ability_row, abilities))
    array = f"NATIVE_ABILITIES: [NativeAbilityMeta; {len(abilities)}] = [\n{rows}\n];"
    rendered, count = ABILITY_ARRAY.subn(lambda _: array, source)
    if count != 1:
        raise AuditInputError(f"expected one NATIVE_ABILITIES array in {ABILITY_TABLE.as_posix()}")
    return rendered


def audit_ability_table(tree: Tree, heroes: list[dict]) -> tuple[list[Finding], dict]:
    source = tree.read(ABILITY_TABLE)
    expected = native_abilities(heroes)
    match = ABILITY_ARRAY.search(source)
    actual = match[2].strip("\n").splitlines() if match else []
    declared = int(match[1]) if match else 0
    path = ABILITY_TABLE.as_posix()
    line = line_at(source, match.start()) if match else 1
    findings = []
    if not declared == len(actual) == len(expected) == NATIVE_ABILITY_COUNT:
        findings.append(Finding("native_ability_table_length", "error", "NATIVE_ABILITIES", path, line,
                                f"{NATIVE_ABILITY_COUNT} entries", f"{declared} declared, {len(actual)} rows, "
                                f"{len(expected)} source abilities"))
    matched = 0
    for i, (ability, row) in enumerate(zip(expected, actual), 1):
        want = ability_row(ability)
        if want == row:
            matched += 1
        else:
            findings.append(Finding("native_ability_table_drift", "error", ability["ability_id"],
                                    path, line + i, want, row))
    return findings, {"native_abilities_matched": matched, "native_abilities_total": len(expected)}


def differs(left: list[float], right: list[float], tolerance: float) -> bool:
    return any(abs(a - b) > tolerance for a, b in zip(left, right))


def audit_abilities(tree: Tree, heroes: list[dict]) -> tuple[list[Finding], dict]:
    abilities = {a["ability_id"]: (hero, a) for hero in heroes for a in hero["abilities"]}
    native_table = parse_ability_table(tree)
    native_kit_energy = kits_use_native_energy(tree)
    specs = parse_slot_specs(tree, native_table)
    kits = parse_kits(tree, parse_profile_slots(tree))
    by_ability = {spec.ability_id: spec for spec in reversed(kits)}
    profile_file, kits_dir = PROFILES.as_posix(), KITS.as_posix()
    findings: list[Finding] = []

    for ability, file, line in [(s[0], profile_file, s[3]) for s in specs] + [(k.ability_id, k.file, k.line) for k in kits]:
        if ability not in abilities:
            findings.append(Finding("unknown_ability_id", "error", ability, file, line,
                                    "ability ID present in abilities.json", "no such ability"))

    for ability, name, curve, line in specs:
        if ability not in abilities:
            continue
        _, native = abilities[ability]
        rank = min(max(native.get("max_rank_guess", 5), 1), 5)
        # `CombatAbility::variable` ignores ASCII case and rejects ambiguous names.
        matches = [v for v in native["variables"] if v["name"].casefold() == name.casefold()]
        if not matches:
            near = sorted({v["name"] for v in native["variables"] if "cool" in v["name"].casefold()})
            findings.append(Finding("cooldown_curve_mismatch", "error", ability, profile_file, line,
                                    f"variable {name!r} in abilities.json",
                                    f"missing; the literal {curve} is always used", {"available": near}))
            continue
        curves = [ranks_of(v, rank) for v in matches]
        if curve is None:
            findings.append(Finding("cooldown_curve_mismatch", "info", ability, profile_file, line,
                                    str(curves[0]), "cooldown expression is not a literal"))
        elif all(differs(curve, native_curve, COOLDOWN_TOLERANCE) for native_curve in curves):
            findings.append(Finding("cooldown_curve_mismatch", "error", ability, profile_file, line,
                                    f"{matches[0]['name']} {curves[0]}", str(curve[:rank]),
                                    {"ambiguous": len(matches) > 1}))

    kit_sources = list(tree.below(HEROES))
    handlers = hero_handlers(kit_sources)
    startup_variables = structure_variables = 0
    for ability, (hero, native) in abilities.items():
        spec = by_ability.get(ability)
        rank = min(max(native.get("max_rank_guess", 5), 1), 5)
        variables = select_variables(native)
        file, line = (spec.file, spec.line) if spec else (kits_dir, 0)

        costs = [v for v in variables.values()
                 if v.get("stat_label_id") == ENERGY_LABEL or v["name"].casefold().replace("_", " ") == "energy cost"]
        # Other resources (e.g. Miho's Focus) can coexist with an all-zero energy placeholder.
        if spec and any(any(ranks_of(v, rank)) for v in costs):
            expression, cost_line = spec.calls.get("with_cost", (None, line))
            if expression is None and native_kit_energy and spec.opener in ("slot", "alt_slot") and ability in native_table:
                meta = native_table[ability]
                name, curve = meta.get("energy_cost_var"), meta.get("energy_costs")
                expression = f'native_cost("{ability}")' if curve is not None else None
            else:
                name, curve = value_spec(expression, native_table) if expression is not None else (None, None)
            wanted = next((v for v in costs if v["name"] == name), None) if name is not None else costs[0]
            if expression is None:
                findings.append(Finding("energy_cost_mismatch", "warn", ability, file, line,
                                        f"{costs[0]['name']} {ranks_of(costs[0], rank)}", "no .with_cost(...)"))
            elif wanted is None:
                findings.append(Finding("energy_cost_mismatch", "warn", ability, file, cost_line,
                                        f"energy cost variable in {[v['name'] for v in costs]}", f"looks up {name!r}"))
            elif curve and differs(curve, ranks_of(wanted, rank), ENERGY_TOLERANCE):
                findings.append(Finding("energy_cost_mismatch", "warn", ability, file, cost_line,
                                        f"{wanted['name']} {ranks_of(wanted, rank)}", f"fallback {curve[:rank]}"))

        startups = [v for v in variables.values()
                    if STARTUP_NAME.search(v["name"]) and not NOT_A_DELAY.search(v["name"])]
        startup_variables += len(startups)
        startups = [v for v in startups if any(ranks_of(v, rank))]
        if startups:
            expected = "; ".join(f"{v['name']}={ranks_of(v, rank)[0]:g}s" for v in startups)
            findings.extend(audit_startup(ability, spec, startups, rank, expected, kit_sources, (file, line), native_table))

        for variable in variables.values():
            # Incoming turret mitigation (Lance B) does not scale outgoing hits.
            if not STRUCTURE_NAME.search(variable["name"]) or "mitigation" in variable["name"].casefold():
                continue
            structure_variables += 1
            reads_variable, handled = structure_handler(ability, spec, variable["name"], handlers)
            if reads_variable:
                continue
            findings.append(Finding(
                "structure_damage_rule_missing", "info" if handled else "warn", ability,
                *(handled or (file, line)), f"{variable['name']}={ranks_of(variable, rank)[0]:g}",
                "ability code branches on structures without this variable" if handled
                else "no structure scaling found in the ability code", {"hero": hero["hero_id"]}))

    stats = {
        "heroes_checked": len(heroes),
        "abilities_checked": len(abilities),
        "ability_variables_checked": sum(
            len(hero.get("extra_variables", ())) + sum(len(a["variables"]) for a in hero["abilities"])
            for hero in heroes
        ),
        "slot_specs_checked": len(specs),
        "kit_specs_checked": len(kits),
        "startup_variables_checked": startup_variables,
        "structure_variables_checked": structure_variables,
    }
    return findings, stats


def audit_startup(ability: str, spec: Optional[AbilitySpec], startups: list[dict], rank: int, expected: str,
                  sources: list[tuple[str, str]], where: tuple[str, int],
                  native_table: Optional[dict[str, dict]] = None) -> list[Finding]:
    rule = "startup_windup_mismatch"
    # Alpha's animation starts after the scan windup. Lance's roll grants a
    # subsequent empowered basic attack. Neither measures the cast windup.
    phase_delays = {
        ("Ability__Alpha__A", "Startup Animation Delay"): "animation delay after the scan windup",
        ("Ability__Lance__C", "Empowered Attack Startup Duration"): "attack startup after the roll",
    }
    if len(startups) == 1 and (phase := phase_delays.get((ability, startups[0]["name"]))):
        return [Finding(rule, "info", ability, *where, expected, phase)]
    if spec is None:
        return [Finding(rule, "info", ability, *where, expected, "no kit slot was matched to this ability")]
    if "with_startup" in spec.calls:
        expression, line = spec.calls["with_startup"]
        name, curve = value_spec(expression, native_table)
        native = [v for v in startups if v["name"] == name] or startups
        if curve is None:
            return [Finding(rule, "info", ability, spec.file, line, expected, f"non-literal startup {expression}")]
        # An ability can have several phases. One matching phase is sufficient.
        if all(differs(curve, ranks_of(v, rank), STARTUP_TOLERANCE) for v in native):
            return [Finding(rule, "warn", ability, spec.file, line, expected, f"with_startup {curve[0]:g}s")]
        return []
    if "with_distance_delay" in spec.calls:
        return []
    native_eval = re.compile(rf'\beval_native_startup\s*\([^,]+,\s*"{re.escape(ability)}"')
    const_alias = re.compile(rf'\bconst\s+(\w+)\s*:\s*&str\s*=\s*"{re.escape(ability)}"')
    for file, source in sources:
        if match := native_eval.search(source):
            return [Finding(rule, "info", ability, file, line_at(source, match.start()), expected,
                            "read by the ability code instead of with_startup")]
        for alias in const_alias.finditer(source):
            if match := re.search(rf'\beval_native_startup\s*\([^,]+,\s*{re.escape(alias[1])}\b', source):
                return [Finding(rule, "info", ability, file, line_at(source, match.start()), expected,
                                "read by the ability code instead of with_startup")]
        for variable in startups:
            offset = source.find(f'"{variable["name"]}"')
            # Generic names are shared by heroes; require the hero name nearby.
            hero = ability.split("__")[1].lower()
            span = enclosing(function_spans(source), offset) if offset >= 0 else None
            if span and hero in source[slice(*span)].lower():
                return [Finding(rule, "info", ability, file, line_at(source, offset), expected,
                                "read by the ability code instead of with_startup")]
    return [Finding(rule, "warn", ability, spec.file, spec.line, expected,
                    "no .with_startup(...) or .with_distance_delay(...)")]


def hero_handlers(sources: list[tuple[str, str]]) -> dict[str, list[tuple[str, int, str]]]:
    """Index function bodies and static effect arrays once, keeping ambiguous names distinct."""
    handlers = defaultdict(list)
    for file, source in sources:
        for start, end in function_spans(source):
            name = re.match(r"fn\s+(\w+)", source[start:end])[1]
            handlers[name].append((file, line_at(source, start), source[start:end]))
        for match in re.finditer(r"\b(?:static|const)\s+(\w+)\s*:[^=;]+=\s*&?\[", source):
            end = closing(source, match.end() - 1)
            handlers[match[1]].append((file, line_at(source, match.start()), source[match.start():end]))
    return handlers


def structure_handler(ability: str, spec: Optional[AbilitySpec], variable: str,
                      handlers: dict) -> tuple[bool, Optional[tuple[str, int]]]:
    """Look only in this slot's code, its helpers and explicit ability variable lookups."""
    _, hero, slot = (ability.split("__") + ["", ""])[:3]
    prefix = f"{hero}_{slot}".lower()
    literal = f'"{variable}"'
    pending = [(name, None) for name in handlers
               if name.lower() == prefix or name.lower().startswith(prefix + "_")]
    if spec:
        for method in ("with_exec", "with_effects"):
            if method in spec.calls:
                expression, _ = spec.calls[method]
                if literal in expression:
                    return True, None
                pending.append((expression.split("::")[-1], spec.file))

    # Shared engine handlers can select a specific ability before reading its
    # variable (e.g. Skaarf A). Bind the lookup to the same receiver.
    direct = re.compile(rf'\.var3?\(\s*"{re.escape(ability)}"\s*,[^,;]+,\s*{re.escape(literal)}\s*,')
    selected = re.compile(rf'let\s+(\w+)\s*=\s*\w+\.vars\(\s*"{re.escape(ability)}"[^;]*;')
    # Kestrel C enables piercing in the kit, but the shared projectile
    # handler applies the talent multiplier on tower hits.
    piercing_towers = None
    for entries in handlers.values():
        for file, line, body in entries:
            if file == ENGINE_EFFECTS.as_posix() and "TalentSpecial::KestrelUltPierces" in body:
                tower = re.search(r'Kind::Tower\s*\{[^{}]*\.talent_mod\(\s*"TURRET_DAMAGE"\s*\)', body)
                if tower:
                    piercing_towers = file, line + body.count("\n", 0, tower.start())
            if literal not in body:
                continue
            if direct.search(body):
                return True, None
            for lookup in selected.finditer(body):
                following = body[lookup.end():].lstrip()
                if re.match(rf'[^;{{}}]*\b{lookup[1]}\.var\(\s*{re.escape(literal)}\s*,', following):
                    return True, None

    branch = None
    visited = set()
    while pending:
        name, caller = pending.pop()
        entries = handlers.get(name, ())
        if len(entries) > 1:
            entries = [entry for entry in entries if entry[0] == caller]
        if len(entries) != 1:
            continue
        file, line, body = entries[0]
        if (file, line, name) in visited:
            continue
        visited.add((file, line, name))
        if literal in body:
            return True, None
        code = re.sub(r'"[^"]*"', '""', body)
        if STRUCTURE_CODE.search(code) and not branch:
            branch = file, line
        if "TalentSpecial::KestrelUltPierces" in code and not branch:
            branch = piercing_towers
        # Follow named helpers. Generic receiver methods can dispatch to an
        # unrelated implementation with the same name.
        for called in re.findall(r"(?<![.\w])(\w+)\s*\(", code):
            if called in handlers and called != name:
                pending.append((called, file))
        # Summon effects dispatch through a species-specific helper in engine/summon.rs.
        for species in re.findall(r"species:\s*Species::(\w+)", code):
            pending.append((f"for_{species.lower()}", file))
    return False, branch


# ---------------------------------------------------------------------- Reports


def build_report(root: Path, buffs: Path, abilities: Path, units: Optional[Path] = None) -> dict:
    tree = Tree(root)
    table = {row["id"]: row for row in load_rows(buffs, {"id", "name", "f24", "f2c", "f2d"})}
    heroes = load_rows(abilities, {"hero_id", "abilities"})
    buff_findings, buff_stats = audit_buffs(tree, table)
    # Small synthetic trees have no packed table. The real tree always does.
    if (root / BUFF_FLAGS).is_file():
        flag_findings, flag_stats = audit_buff_flags(tree, table)
        buff_findings += flag_findings
        buff_stats.update(flag_stats)
        buff_findings += audit_oracle_buff_rules(tree)
    ability_findings, ability_stats = audit_abilities(tree, heroes)
    if (root / ABILITY_TABLE).is_file():
        findings, stats = audit_ability_table(tree, heroes)
        ability_findings += findings
        ability_stats.update(stats)
    inputs = {"kindred_buffs": buffs.name, "abilities": abilities.name}
    stats = {**buff_stats, "native_buffs": len(table), **ability_stats}
    if units:
        inputs["units"] = units.name
        rows = load_rows(units, {"name"})
        hero_ids = {hero["hero_id"].casefold() for hero in heroes}
        stats["units_loaded"] = len(rows)
        stats["heroes_without_unit"] = sorted(hero_ids - {row["name"].casefold() for row in rows})
    order = {severity: i for i, severity in enumerate(SEVERITIES)}
    findings = sorted(buff_findings + ability_findings, key=lambda f: (order[f.severity], f.rule, f.entity, f.line))
    by_severity = Counter(f.severity for f in findings)
    return {
        "schema_version": SCHEMA_VERSION,
        "inputs": inputs,
        "summary": {
            **stats,
            "counts_by_severity": {severity: by_severity[severity] for severity in SEVERITIES},
            "counts_by_rule": dict(sorted(Counter(f.rule for f in findings).items())),
        },
        "findings": [vars(f) for f in findings],
    }


def load_rows(path: Path, required: set[str]) -> list[dict]:
    try:
        rows = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise AuditInputError(f"cannot read {path}: {error}") from error
    if not isinstance(rows, list) or not all(isinstance(r, dict) and required <= r.keys() for r in rows):
        raise AuditInputError(f"{path} must be a list of objects with {sorted(required)}")
    return rows


def markdown(report: dict) -> str:
    def cell(value) -> str:
        return str(value).replace("|", "\\|").replace("\n", " ")

    summary, findings = report["summary"], report["findings"]
    severities = summary["counts_by_severity"]
    lines = [
        "# Protocol table audit",
        "",
        "Static candidates from the native tables. Confirm each one in the source before changing it.",
        "",
        "| Input | Count |",
        "| --- | ---: |",
        *(f"| {cell(k)} | {v} |" for k, v in summary.items() if isinstance(v, int)),
        "",
        "| Rule | error | warn | info |",
        "| --- | ---: | ---: | ---: |",
    ]
    counts = Counter((f["rule"], f["severity"]) for f in findings)
    for rule in summary["counts_by_rule"]:
        lines.append(f"| {rule} | " + " | ".join(str(counts[rule, s]) for s in SEVERITIES) + " |")
    lines.append("| **total** | " + " | ".join(str(severities[s]) for s in SEVERITIES) + " |")

    header = ["", "| Severity | Entity | Source | Expected | Actual |", "| --- | --- | --- | --- | --- |"]

    def row(f: dict) -> str:
        source = f"{f['file']}:{f['line']}"
        return f"| {f['severity']} | {cell(f['entity'])} | `{source}` | {cell(f['expected'])} | {cell(f['actual'])} |"

    actionable = [f for f in findings if f["severity"] != "info"]
    lines += ["", "## Top actionable items", *header, *(row(f) for f in actionable[:40])]
    if len(actionable) > 40:
        lines += ["", f"{len(actionable) - 40} more in the rule sections."]
    lines += ["", "## cleared_by_death", "", "| Buff | ID | f24 | f2c | f2d |", "| --- | ---: | ---: | ---: | ---: |"]
    lines += [f"| {r['variant']} | {r['id']} | {r['f24']} | {r['f2c']} | {r['f2d']} |" for r in summary["cleared_by_death"]]
    for rule in summary["counts_by_rule"]:
        lines += ["", f"## {rule}", *header, *(row(f) for f in findings if f["rule"] == rule)]
    return "\n".join(lines) + "\n"


def resolve_input(flag: Optional[Path], variable: str, fallback: Optional[Path], label: str) -> Optional[Path]:
    path = flag or (Path(os.environ[variable]) if os.environ.get(variable) else None)
    if path is None and fallback is not None and fallback.is_file():
        path = fallback
    if path is None:
        if fallback is None:
            return None
        raise AuditInputError(f"no {label}: pass {'--buffs-table' if 'BUFFS' in variable else '--abilities-json'} or set {variable}")
    if not path.is_file():
        raise AuditInputError(f"{label} not found: {path}")
    return path


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--buffs-table", "--kindred-buffs", type=Path, help="kindred_buffs_table.json")
    parser.add_argument("--abilities-json", type=Path, help="abilities.json")
    parser.add_argument("--write-buff-flags", "--generate-buff-flags", action="store_true",
                        help=f"regenerate {BUFF_FLAGS.as_posix()} from the native buff table and exit")
    parser.add_argument("--write-ability-table", action="store_true",
                        help=f"regenerate {ABILITY_TABLE.as_posix()} from abilities.json and exit")
    parser.add_argument("--units-json", type=Path, help="optional units_full.json")
    parser.add_argument("--md-out", "--out-md", type=Path)
    parser.add_argument("--json-out", "--out-json", type=Path)
    parser.add_argument("--fail-on-severity", choices=("error", "warn", "none"), default="none")
    args = parser.parse_args(argv)
    try:
        root = args.repo_root
        if args.write_ability_table:
            abilities = resolve_input(args.abilities_json, "HALCYON_ABILITIES_JSON",
                                      root / ABILITIES_FALLBACK, "ability table")
            heroes = load_rows(abilities, {"hero_id", "abilities"})
            path = root / ABILITY_TABLE
            rendered = render_ability_table(path.read_text(encoding="utf-8"), heroes)
            with path.open("w", encoding="utf-8", newline="") as output:
                output.write(rendered)
            print(f"wrote {NATIVE_ABILITY_COUNT} abilities to {ABILITY_TABLE.as_posix()}")
            return 0
        buffs = resolve_input(args.buffs_table, "HALCYON_KINDRED_BUFFS_JSON", root / BUFFS_FALLBACK, "native buff table")
        if args.write_buff_flags:
            rows = load_rows(buffs, {"id", "name", "f24", "f2c", "f2d"})
            columns = active_flag_columns(rows)
            mask = sum(bit for _, bit in columns)
            flags = packed_table(rows, columns)
            path = root / BUFF_FLAGS
            source = path.read_text(encoding="utf-8")
            if mask != sum(bit for _, bit in FLAG_COLUMNS):
                existing = parse_buff_flags(Tree(root))
                if len(existing) == len(flags):
                    flags = [(old & ~mask) | new for old, new in zip(existing, flags)]
            rendered = render_buff_flags(source, flags)
            with path.open("w", encoding="utf-8", newline="") as output:
                output.write(rendered)
            print(f"wrote {len(flags)} buff flags to {BUFF_FLAGS.as_posix()}")
            return 0
        report = build_report(
            root,
            buffs,
            resolve_input(args.abilities_json, "HALCYON_ABILITIES_JSON", root / ABILITIES_FALLBACK, "ability table"),
            resolve_input(args.units_json, "HALCYON_UNITS_JSON", None, "unit table"),
        )
    except AuditInputError as error:
        print(f"audit_protocol_tables: {error}", file=sys.stderr)
        return 2
    if args.json_out:
        args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if args.md_out:
        args.md_out.write_text(markdown(report), encoding="utf-8")
    counts = report["summary"]["counts_by_severity"]
    print(" ".join(f"{severity}={counts[severity]}" for severity in SEVERITIES))
    for rule, count in report["summary"]["counts_by_rule"].items():
        print(f"  {rule}: {count}")
    failing = {"error": ("error",), "warn": ("error", "warn"), "none": ()}[args.fail_on_severity]
    return int(any(counts[severity] for severity in failing))


if __name__ == "__main__":
    raise SystemExit(main())

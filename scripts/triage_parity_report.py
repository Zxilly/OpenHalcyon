#!/usr/bin/env python3
"""Rank the differences in a protocol parity report by likely return on work.

Known gameplay variance is filtered by explicit rules. Every filtered row stays
in the counts, and a failed validation check or a disjoint encoding of the same
context is never filtered by an item, social or prelude rule.
"""

from __future__ import annotations

import argparse
import csv
import json
import re
import sys
from collections import Counter, defaultdict
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Iterable, Optional

SCHEMA_VERSION = 1
CONTRAST_COLUMNS = ("pair", "area", "context", "reference_count", "local_count", "reference_forms", "local_forms")
REVIEW_COLUMNS = ("queue", "area", "status", "feature", "evidence", "pairs")
DIFFERENCE_COLUMNS = ("pair", "area", "status", "feature", "reference_count", "local_count")
CROSS_PAIR = "one-sided across queue samples"
OFFSET_CANDIDATE = "offset candidate"
TIERS = ("P0", "P1", "P2", "P3")

LOW_SAMPLE = 5
CORE_BOOST = 500
CORE_OPCODES = frozenset(
    "03F2 03F3 0403 0409 040D 040E 040F 0410 041C 041D 041E 0428 0430 0432 043E 043F 0440 0445".split()
)
# Per-hero rows name the behavior instead of its opcode.
HERO_OPCODES = {
    "attribute": "041C", "resource": "041D", "impact_in": "041E", "impact_out": "041E", "cooldown": "0428",
    "death": "0430", "kill": "0430", "buff_in": "043E", "buff_out": "043E", "flyout": "0440",
    "buff_change_in": "0445", "buff_change_out": "0445", "detonate": "0410", "projectile": "040D",
    "projectile_in": "040D", "motion": "0403", "override": "041A", "visibility": "042B", "item": "043D",
    "play": "0415", "cancel": "043C", "pfx": "0419", "zone": "0421", "orbit": "0406",
}
SOURCE_HINTS = {
    "03F1": "crates/game/src/replication/result_frames",
    "03F2": "crates/protocol/src/packets/spawn/entity_spawn.rs",
    "03F3": "crates/protocol/src/packets/spawn/hero_spawn.rs",
    "0403": "crates/game/src/replication/motion.rs", "0409": "crates/game/src/replication/motion.rs",
    "040D": "crates/game/src/abilities/hero_wire", "040E": "crates/game/src/abilities/hero_wire",
    "040F": "crates/game/src/abilities/hero_wire", "0410": "crates/game/src/abilities/hero_wire",
    "041A": "crates/game/src/abilities/hero_wire",
    "041C": "crates/game/src/abilities/hero_wire/buff_stats.rs", "041D": "crates/game/src/replication/messages.rs",
    "041E": "crates/game/src/replication/messages.rs", "0428": "crates/game/src/abilities/cooldowns.rs",
    "042B": "crates/game/src/replication", "0430": "crates/game/src/modes/aral/death.rs",
    "043E": "crates/game/src/abilities/hero_wire/packets.rs", "043F": "crates/game/src/abilities/hero_wire/packets.rs",
    "0440": "crates/protocol/src/packets/match_ui/flyout.rs",
    "0445": "crates/game/src/abilities/hero_wire/mod.rs", "048D": "crates/game/src/replication/result_frames/statistics.rs",
}


class TriageError(Exception):
    """The report or the rules file cannot be read."""


@dataclass(frozen=True)
class NoiseRule:
    id: str
    category: str
    areas: tuple[str, ...]
    pattern: str
    reason: str
    # A contrast has both sides in one context, so it needs an explicit opt-in.
    contrasts: bool = False

    def matches(self, area: str, feature: str) -> bool:
        return (not self.areas or area in self.areas) and re.search(self.pattern, feature) is not None


ITEM_DEFINITIONS = r"def=(?:25[7-9]|2[6-9]\d|3[0-4]\d|35[0-6])\b"
ITEM_DEFINITION_FIELD = r"^04(?:3E|3F|45) / \S+ / (?:25[7-9]|2[6-9]\d|3[0-4]\d|35[0-6])(?:/|$)"

DEFAULT_RULES = (
    NoiseRule("human_ui_traffic", "human_ui_traffic", ("fields", "bytes", "shapes", "transitions"),
              r"(?:^|/ )(?:044E|044F|0472|0473)\b", "pings, quick messages and surrender votes come from people"),
    NoiseRule("human_emotes", "human_ui_traffic", ("heroes", "fields"),
              r"\bdef=4[12]\b|\bbuff/4[12]\b|^04(?:3E|3F|45) / \S+ / 4[12](?:/|$)", "emotes and taunts come from people"),
    NoiseRule("item_packets", "bot_build_and_item_variance", ("fields", "bytes", "shapes", "transitions"),
              r"(?:^|/ )(?:043D|0448|044C)\b", "the bots bought and used different items"),
    NoiseRule("item_buffs", "bot_build_and_item_variance", ("heroes",),
              ITEM_DEFINITIONS + r"|\bsource=buff:(?:25[7-9]|2[6-9]\d|3[0-4]\d|35[0-6])\b"
              r"|\bbuff/(?:25[7-9]|2[6-9]\d|3[0-4]\d|35[0-6])\b", "the bots bought and used different items"),
    NoiseRule("item_buff_fields", "bot_build_and_item_variance", ("fields",),
              ITEM_DEFINITION_FIELD, "the bots bought and used different items"),
    NoiseRule("item_actions", "bot_build_and_item_variance", ("heroes",),
              r"^\d+ / (?:item|build) /", "the bots bought and used different items"),
    NoiseRule("match_stats_048d", "match_stats_048d", ("fields", "bytes", "shapes"),
              r"048[dD]", "score totals differ between two different matches", contrasts=True),
    NoiseRule("prelude_and_session_ids", "prelude_and_session_ids", ("prelude",),
              r"^0480 / 88$", "ARAL draft reroll state has an 86-byte padded body plus opcode"),
)


@dataclass
class Finding:
    tier: str
    roi_score: int
    kind: str
    area: str
    context: str
    pairs: list[str]
    reference_count: int
    local_count: int
    reference_forms: str = ""
    local_forms: str = ""
    hint: str = ""


@dataclass
class Triage:
    raw_rows: Counter = field(default_factory=Counter)
    filtered: Counter = field(default_factory=Counter)
    low_sample: int = 0
    findings: list[Finding] = field(default_factory=list)


def opcode_of(area: str, context: str) -> Optional[str]:
    parts = context.split(" / ")
    if area == "heroes":
        return HERO_OPCODES.get(parts[1]) if len(parts) > 1 else None
    code = parts[0].upper()
    return code if re.fullmatch(r"[0-9A-F]{4}", code) else None


def load_rules(path: Optional[Path]) -> tuple[NoiseRule, ...]:
    """Merge custom rules over the defaults. A rule with a known ID replaces it."""
    if path is None:
        return DEFAULT_RULES
    try:
        rows = json.loads(path.read_text(encoding="utf-8"))
        rules = {rule.id: rule for rule in DEFAULT_RULES}
        for row in rows:
            rule = NoiseRule(**{**row, "areas": tuple(row["areas"])})
            re.compile(rule.pattern)
            rules[rule.id] = rule
    except (OSError, ValueError, KeyError, TypeError, re.error) as error:
        raise TriageError(f"invalid rules file {path}: {error}") from error
    return tuple(rules.values())


def read_table(directory: Path, name: str, columns: Iterable[str], required: bool = True) -> list[dict]:
    path = directory / name
    if not path.is_file():
        if required:
            raise TriageError(f"missing report file: {path}")
        return []
    with path.open(encoding="utf-8", newline="") as stream:
        reader = csv.DictReader(stream, delimiter="\t")
        if missing := set(columns) - set(reader.fieldnames or ()):
            raise TriageError(f"{path} has no column {sorted(missing)}")
        return list(reader)


def number(text: str) -> int:
    return int(text) if text and text.isdigit() else 0


def triage(directory: Path, rules: tuple[NoiseRule, ...]) -> Triage:
    result = Triage()
    try:
        checks = json.loads((directory / "checks.json").read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise TriageError(f"cannot read {directory / 'checks.json'}: {error}") from error
    contrasts = read_table(directory, "contrasts.tsv", CONTRAST_COLUMNS)
    reviews = read_table(directory, "review.tsv", REVIEW_COLUMNS)
    differences = read_table(directory, "differences.tsv", DIFFERENCE_COLUMNS)
    selectors = read_table(directory, "selectors.tsv", ("hero", "selector", "ability", "unseen_in_pair"), required=False)
    result.raw_rows.update(checks=len(checks), contrasts=len(contrasts), review=len(reviews),
                           differences=len(differences), selectors=len(selectors))

    def noise(area: str, feature: str, contrast: bool = False) -> bool:
        for rule in rules:
            if (rule.contrasts or not contrast) and rule.matches(area, feature):
                result.filtered[rule.category] += 1
                return True
        return False

    def add(tier: str, score: int, kind: str, area: str, context: str, pairs: Iterable[str],
            counts: tuple[int, int], forms: tuple[str, str] = ("", "")) -> None:
        hint = SOURCE_HINTS.get(opcode_of(area, context) or "", "")
        result.findings.append(Finding(tier, score, kind, area, context, sorted(pairs), *counts, *forms, hint))

    failures = [(name, status) for name, status in checks.items() if status != "ok"]
    for name, status in failures:
        add("P0", 10_000 + len(failures), "validation", "checks", name, [], (0, 0), ("ok", str(status)))

    grouped = defaultdict(list)
    for row in contrasts:
        if not noise(row["area"], row["context"], contrast=True):
            grouped[row["area"], row["context"]].append(row)
    contrast_opcodes = {opcode_of(*key) for key in grouped if key[0] != "bytes"}
    for (area, context), rows in grouped.items():
        counts = tuple(sum(number(row[key]) for row in rows) for key in ("reference_count", "local_count"))
        score = 1_000 + 10 * min(counts) * len(rows)
        score += CORE_BOOST * (opcode_of(area, context) in CORE_OPCODES)
        # The strongest pair supplies the example; the counts cover every pair.
        best = max(rows, key=lambda row: min(number(row["reference_count"]), number(row["local_count"])))
        add("P1", score, "disjoint encoding", area, context, [row["pair"] for row in rows], counts,
            (best["reference_forms"], best["local_forms"]))

    totals = {}
    for row in differences:
        totals[row["pair"], row["area"], row["status"], row["feature"]] = (
            number(row["reference_count"]), number(row["local_count"]))
    for row in reviews:
        area, feature = row["area"], row["feature"]
        if noise(area, feature):
            continue
        pairs = [pair.strip() for pair in row["pairs"].split(",") if pair.strip()]
        each = [totals.get((pair, area, row["status"], feature), (0, 0)) for pair in pairs]
        counts = tuple(sum(values) for values in zip(*each)) or (0, 0)
        if area == "bytes" and min(counts) < LOW_SAMPLE and opcode_of(area, feature) not in contrast_opcodes:
            result.filtered["low_sample_one_off_bytes"] += 1
            continue
        if len(pairs) >= 2 and row["evidence"] == CROSS_PAIR:
            tier, score = "P2", 200 + 2 * sum(counts) * len(pairs)
        else:
            tier, score = "P3", 50 + sum(counts)
        add(tier, score, row["status"], area, feature, pairs, counts)

    for row in selectors:
        if row["unseen_in_pair"]:
            context = f"{row['hero']} selector {row['selector']} ({row['ability']})"
            add("P3", 50, "unobserved selector", "selectors", context, row["unseen_in_pair"].split(", "), (0, 0))

    result.findings.sort(key=lambda f: (TIERS.index(f.tier), -f.roi_score, f.area, f.context))
    return result


def as_json(result: Triage, directory: Path, rules: tuple[NoiseRule, ...]) -> dict:
    tiers = Counter(f.tier for f in result.findings)
    return {
        "schema_version": SCHEMA_VERSION,
        "report": directory.name,
        "summary": {
            "raw_rows": dict(result.raw_rows),
            "filtered": dict(sorted(result.filtered.items())),
            "surviving": {tier: tiers[tier] for tier in TIERS},
        },
        "rules": [asdict(rule) for rule in rules],
        "findings": [asdict(finding) for finding in result.findings],
    }


def markdown(result: Triage, rules: tuple[NoiseRule, ...], top: int) -> str:
    def cell(text: str) -> str:
        text = text if len(text) <= 180 else text[:177] + "..."
        return text.replace("|", "&#124;").replace("\n", " ")

    tiers = Counter(f.tier for f in result.findings)
    lines = ["# Parity triage", "", "| Input | Rows |", "| --- | ---: |"]
    lines += [f"| {name} | {count} |" for name, count in result.raw_rows.items()]
    lines += ["", "| Tier | Findings |", "| --- | ---: |", *(f"| {tier} | {tiers[tier]} |" for tier in TIERS)]
    if not tiers["P0"]:
        lines += ["", "No validation check failed."]

    def table(title: str, findings: list[Finding]) -> None:
        lines.extend(["", f"## {title}", "",
                      "| # | Tier | ROI | Area | Context | Pairs | Ref / local | Reference | Local | Source |",
                      "| ---: | --- | ---: | --- | --- | --- | ---: | --- | --- | --- |"])
        for i, f in enumerate(findings, 1):
            lines.append(
                f"| {i} | {f.tier} | {f.roi_score} | {f.area} | {cell(f.context)} ({f.kind}) | {', '.join(f.pairs)} "
                f"| {f.reference_count} / {f.local_count} | {cell(f.reference_forms)} | {cell(f.local_forms)} "
                f"| {f'`{f.hint}`' if f.hint else ''} |")

    ranked = [f for f in result.findings if f.tier != "P3"][:top]
    table(f"Top {len(ranked)}", ranked)
    # A longer local match has many local-only rows. Absent reference behavior is
    # stronger evidence, so list it separately instead of changing the score.
    absent = [f for f in result.findings if f.tier == "P2" and not f.local_count][:top]
    table(f"Top {len(absent)} seen only in the reference", absent)
    reasons = defaultdict(set)
    for rule in rules:
        reasons[rule.category].add(rule.reason)
    reasons["low_sample_one_off_bytes"].add(f"a byte offset seen fewer than {LOW_SAMPLE} times on one side")
    lines += ["", "## Filtered rows", "", "| Category | Rows | Reason |", "| --- | ---: | --- |"]
    lines += [f"| {name} | {count} | {'; '.join(sorted(reasons[name]))} |" for name, count in result.filtered.most_common()]
    return "\n".join(lines) + "\n"


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--report-dir", type=Path, required=True)
    parser.add_argument("--rules", type=Path, help="JSON list of noise rules merged over the defaults by ID")
    parser.add_argument("--out-md", type=Path)
    parser.add_argument("--out-json", type=Path)
    parser.add_argument("--top", type=int, default=50)
    args = parser.parse_args(argv)
    try:
        rules = load_rules(args.rules)
        result = triage(args.report_dir, rules)
    except TriageError as error:
        print(f"triage_parity_report: {error}", file=sys.stderr)
        return 2
    report = as_json(result, args.report_dir, rules)
    if args.out_json:
        args.out_json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    text = markdown(result, rules, args.top)
    if args.out_md:
        args.out_md.write_text(text, encoding="utf-8")
    else:
        print(text)
    print(json.dumps(report["summary"]))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

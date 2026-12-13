"""Cross-check ordered ARAL grants against the 102405 PC hero panels."""

import csv
from dataclasses import dataclass
from pathlib import Path
import re

from verify_cast_energy import (
    CAST_COLUMNS,
    HERO_TEMPLATE_NAMES,
    REFERENCE,
    UNOBSERVED,
    cast_rows,
)

PANELS = Path(__file__).resolve().parents[1] / "docs/windows-102405-cast-costs.tsv"
COLUMNS = (
    "template",
    "hero",
    "slot",
    "rank1",
    "rank2",
    "rank3",
    "rank4",
    "rank5",
    "panel_sha256",
)
FEE_COLUMNS = (
    "recording",
    *CAST_COLUMNS,
    "same_rank_in_replay",
    "windows_cost",
    "windows_status",
)
RANKS = {"A": 5, "B": 5, "C": 3}


@dataclass(frozen=True)
class Panel:
    costs: tuple[int, ...]
    sha256: str


def read_panels(path=PANELS):
    panels = {}
    with path.open(encoding="utf-8", newline="") as stream:
        reader = csv.reader(stream, delimiter="\t")
        if tuple(next(reader, [])) != COLUMNS:
            raise ValueError("invalid Windows panel header")
        for template, hero, slot, *values, digest in reader:
            key = int(template), slot
            n = RANKS.get(slot)
            if not n or HERO_TEMPLATE_NAMES.get(key[0]) != hero or key in panels:
                raise ValueError(f"unexpected or duplicate Windows panel {key}")
            if (
                len(values) != 5
                or any(values[n:])
                or not all(re.fullmatch("[0-9]+", value) for value in values[:n])
                or not re.fullmatch("[a-f0-9]{64}", digest)
            ):
                raise ValueError(f"invalid ranks or digest for {key}")
            panels[key] = Panel(tuple(map(int, values[:n])), digest)
    expected = {
        (hero, slot) for hero in REFERENCE.keys() | UNOBSERVED for slot in RANKS
    }
    if panels.keys() != expected:
        raise ValueError(f"incomplete Windows panels {expected ^ panels.keys()}")
    return panels


def replay_key(cast):
    return (
        cast.template,
        cast.op,
        cast.selector,
        cast.rank,
        cast.talent,
        cast.talent_level,
        cast.cost,
    )


def panel_check(panels, cast):
    panel = panels.get((cast.template, cast.slot))
    if not panel or cast.evidence == "invalid":
        return "", "unverified"
    if cast.template in REFERENCE:
        op, selector, _ = REFERENCE[cast.template]["ABC".index(cast.slot)]
        if (cast.op, cast.selector) != (f"{op:04X}", selector):
            return "", "unverified"
    elif cast.selector != "ABC".index(cast.slot):
        return "", "unverified"
    if cast.rank is None:
        return "", "unknown_rank"
    if not 1 <= cast.rank <= len(panel.costs) or cast.total_grants > cast.hero_level:
        return "", "invalid_rank"
    expected = panel.costs[cast.rank - 1]
    return expected, "match" if cast.cost == expected else "mismatch"


def fee_rows(results, references, panels):
    seen = {
        replay_key(cast)
        for name in references
        for cast in results[name].casts
        if cast.rank and cast.evidence in ("observed", "novel", "free")
    }
    for name, audit in sorted(results.items()):
        for cast, fields in zip(audit.casts, cast_rows(audit), strict=True):
            matched = (
                ""
                if name in references or not cast.rank
                else int(replay_key(cast) in seen)
            )
            yield (name, *fields, matched, *panel_check(panels, cast))


def validate(panels, audit, *, require_rank=False):
    for cast in audit.casts:
        expected, status = panel_check(panels, cast)
        if status in ("mismatch", "invalid_rank") or (
            require_rank and status == "unknown_rank"
        ):
            raise ValueError(
                f"{status} at event {cast.ordinal}, actor {cast.actor} "
                f"{cast.template}/{cast.slot} rank {cast.rank}, "
                f"received {cast.cost}, panel {expected}"
            )

"""Compare playable hero definitions with a verified offline gameplay campaign."""

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path

from verify_hero_campaign import load, verify


@dataclass
class Observations:
    executions: Counter = field(default_factory=Counter)
    casts: Counter = field(default_factory=Counter)
    overrides: set = field(default_factory=set)
    events: Counter = field(default_factory=Counter)
    buffs: set = field(default_factory=set)

    def record(self, hero, slots):
        for slot, ability in zip(slots, hero["abilities"], strict=True):
            self.executions[slot] += ability["executed"]
        for row in hero["special"]["named"]:
            self.events.update(row["event"].keys())
        for row in hero["special"]["replay"]:
            event = row["event"]
            if isinstance(event, str):
                continue
            for kind, value in event.items():
                if kind in ("Target", "Point"):
                    self.casts[value] += row["count"]
                elif kind == "Override":
                    self.overrides.add((value["key"], value["replacement"]))
                elif kind == "Buff":
                    self.buffs.add(value)


def report(campaign, inventory):
    playable = {}
    for item in inventory:
        profile = item["profile"]
        if profile["is_playable"]:
            template = profile["template"]
            if template in playable:
                raise ValueError(f"duplicate playable template {template}")
            playable[template] = item

    by_template = defaultdict(Observations)
    slots = campaign["ability_order"]
    for match in campaign["matches"]:
        for hero in match["outcome"]["heroes"]:
            template = hero["template"]
            if (
                template not in playable
                or playable[template]["profile"]["hero_id"] != hero["hero"]
            ):
                raise ValueError(f"inventory mismatch for {hero['hero']} ({template})")
            by_template[template].record(hero, slots)
    if by_template.keys() != playable.keys():
        raise ValueError("campaign is missing a playable template")

    totals = Counter()
    seen = Counter()
    rows = []
    details = []
    for template, item in sorted(
        playable.items(), key=lambda pair: pair[1]["profile"]["hero_id"]
    ):
        name = item["profile"]["hero_id"]
        obs = by_template[template]
        indices = set()
        selectors = []
        for entry in item["selectors"]:
            kind = entry["kind"]
            if kind == "Auxiliary":
                continue
            ((category, slot),) = kind.items()
            index = entry["index"]
            if index in indices:
                raise ValueError(f"duplicate selector {index} for {name}")
            indices.add(index)
            totals[category] += 1
            count = obs.casts[index]
            seen[category] += int(count > 0)
            marker = {"Primary": "", "DualForm": "*", "SubAbility": "+"}[category]
            selectors.append(f"`{slot}{marker}{index}×{count}`")

        executions = " / ".join(str(obs.executions[s]) for s in slots)
        named = ", ".join(f"{k} ×{v}" for k, v in sorted(obs.events.items()))
        rows.append(
            f"| {name} | {template} | {executions} | {' '.join(selectors)} | {named or '—'} |"
        )
        overrides = ", ".join(f"{a}→{b}" for a, b in sorted(obs.overrides))
        buffs = ", ".join(map(str, sorted(obs.buffs)))
        details.append(f"| {name} | {overrides or '—'} | {buffs or '—'} |")

    return "\n".join(
        [
            f"# Hero events for seed {campaign['seed']}",
            "",
            f"{len(rows)} playable templates across {len(campaign['matches'])} local Blitz matches.",
            "Repeated seats are combined. Execution counts come from the simulation.",
            "Direct selector counts use target and point records visible to seat zero.",
            "A zero can reflect visibility, an override or a condition that never occurred.",
            "This report measures local coverage. It cannot establish official event parity.",
            "",
            "## Direct selector coverage",
            "",
            *(f"- {k} {seen[k]}/{v}" for k, v in sorted(totals.items())),
            "",
            "Each label gives the ability slot, selector index and record count.",
            "An asterisk denotes a second form and a plus denotes a sub-ability.",
            "Auxiliary actions are excluded. Named events come from hero-specific callbacks.",
            "",
            "| Hero key | Template | Executions A / B / C | Selectors | Named events |",
            "|---|---:|---|---|---|",
            *rows,
            "",
            "## Replay effects by source",
            "",
            "Overrides show replacements observed during the match. They do not prove a cast.",
            "Buff IDs include shared effects, items and visibility updates.",
            "",
            "| Hero key | Overrides | Buff IDs |",
            "|---|---|---|",
            *details,
            "",
        ]
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="completed campaign directory")
    parser.add_argument(
        "inventory", type=Path, help="hero_special_event_inventory export"
    )
    parser.add_argument("--toolchain", default="1.100.0")
    parser.add_argument("--output", required=True, type=Path, help="new Markdown file")
    args = parser.parse_args()
    campaign, _ = verify(args.root, args.toolchain)
    text = report(campaign, load(args.inventory))
    with args.output.open("x", encoding="utf-8") as output:
        output.write(text)


if __name__ == "__main__":
    main()

"""Compare playable hero definitions with a verified offline gameplay campaign."""

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path
import struct

from verify_hero_campaign import load, verify
from verify_wire_contract import (
    OP_APPLY_BUFF_COMPACT,
    OP_APPLY_BUFF_EXTENDED,
    OP_HERO_SPAWN,
    OP_PLAY_PT_ABILITY,
    OP_PLAY_TGT_ABILITY,
    read_all_records,
    resolve_vgr_files,
)


@dataclass
class Observations:
    executions: Counter = field(default_factory=Counter)
    casts: Counter = field(default_factory=Counter)
    forms: set = field(default_factory=set)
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
                    self.forms.add((kind, value))
                elif kind == "Override":
                    self.overrides.add((value["key"], value["replacement"]))
                elif kind == "Buff":
                    self.buffs.add(value)


def reference_observations(path):
    """Follow actor declarations across a single match's ordered VGR chunks."""
    _, chunks = resolve_vgr_files(path)
    actors = {}
    result = defaultdict(Observations)
    for chunk in chunks:
        records = read_all_records([chunk])
        if (
            not records
            or sum(10 + len(b) for _, _, _, b in records) != chunk.stat().st_size
        ):
            raise ValueError(f"incomplete reference chunk {chunk.name}")
        for _, _, op, body in records:
            if op == OP_HERO_SPAWN:
                template, _, actor = struct.unpack_from(">III", body)
                template &= 0xFFFF
                if actors.setdefault(actor, template) != template:
                    raise ValueError(f"reference changed template for actor {actor}")
                result.setdefault(template, Observations())
            elif op in (OP_PLAY_PT_ABILITY, OP_PLAY_TGT_ABILITY):
                actor = struct.unpack_from(">I", body)[0]
                if actor in actors:
                    form = (
                        ("Point", body[16])
                        if op == OP_PLAY_PT_ABILITY
                        else ("Target", body[8])
                    )
                    result[actors[actor]].forms.add(form)
            elif op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED):
                _, source, _, _, definition = struct.unpack_from(">IIeIH", body)
                if source in actors:
                    result[actors[source]].buffs.add(definition)
    if not actors:
        raise ValueError("reference contains no hero declarations")
    return result


def compare_reference(playable, by_template, reference):
    rows = []
    overlap = 0
    total = 0
    for template, observed in sorted(reference.items()):
        item = playable[template]
        local = by_template[template]
        indices = {s["index"] for s in item["selectors"] if s["kind"] != "Auxiliary"}
        casts = {form for form in observed.forms if form[1] in indices}
        overlap += len(casts & local.forms)
        total += len(casts)
        missing = sorted(casts - local.forms)
        forms = ", ".join(f"{kind} {index}" for kind, index in sorted(casts))
        gaps = ", ".join(f"{kind} {index}" for kind, index in missing)
        buffs = ", ".join(map(str, sorted(observed.buffs - local.buffs)))
        name = item["profile"]["hero_id"]
        rows.append(f"| {name} | {forms or '—'} | {gaps or '—'} | {buffs or '—'} |")
    return [
        "## Reference replay",
        "",
        f"{len(rows)} distinct hero templates. The local recording contains {overlap}/{total} "
        "observed combinations of hero, cast type and ability selector.",
        "This comparison does not check timing, frequency, targets or payload equality.",
        "Shared, item and mode buffs can differ between queues. A missing observation alone "
        "does not establish a server defect.",
        "",
        "| Hero key | Reference casts | Unseen casts locally | Source buff IDs only in reference |",
        "|---|---|---|---|",
        *rows,
        "",
    ]


def report(campaign, inventory, reference=None):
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
    executed_slots = 0
    recorded_slots = 0
    for template, item in sorted(
        playable.items(), key=lambda pair: pair[1]["profile"]["hero_id"]
    ):
        name = item["profile"]["hero_id"]
        obs = by_template[template]
        indices = set()
        selectors = []
        direct_slots = set()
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
            if count:
                direct_slots.add(slot)
            seen[category] += int(count > 0)
            marker = {"Primary": "", "DualForm": "*", "SubAbility": "+"}[category]
            selectors.append(f"`{slot}{marker}{index}×{count}`")

        executions = " / ".join(str(obs.executions[s]) for s in slots)
        executed_slots += sum(obs.executions[s] > 0 for s in slots)
        recorded_slots += sum(s in direct_slots for s in slots)
        named = ", ".join(f"{k} ×{v}" for k, v in sorted(obs.events.items()))
        rows.append(
            f"| {name} | {template} | {executions} | {' '.join(selectors)} | {named or '—'} |"
        )
        overrides = ", ".join(f"{a}→{b}" for a, b in sorted(obs.overrides))
        buffs = ", ".join(map(str, sorted(obs.buffs)))
        details.append(f"| {name} | {overrides or '—'} | {buffs or '—'} |")

    slot_count = len(rows) * len(slots)
    comparison = (
        compare_reference(playable, by_template, reference) if reference else []
    )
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
            f"Simulation executed {executed_slots}/{slot_count} hero slots. At least one selector "
            f"from {recorded_slots}/{slot_count} slots appeared in the recording, including variants.",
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
            *comparison,
        ]
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="completed campaign directory")
    parser.add_argument(
        "inventory", type=Path, help="hero_special_event_inventory export"
    )
    parser.add_argument("--toolchain", default="1.100.0")
    parser.add_argument(
        "--reference", type=Path, help="VGR chunks from one reference match"
    )
    parser.add_argument("--output", required=True, type=Path, help="new Markdown file")
    args = parser.parse_args()
    campaign, _ = verify(args.root, args.toolchain)
    reference = reference_observations(args.reference) if args.reference else None
    text = report(campaign, load(args.inventory), reference)
    with args.output.open("x", encoding="utf-8") as output:
        output.write(text)


if __name__ == "__main__":
    main()

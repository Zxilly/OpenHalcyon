"""Compare playable hero definitions with a verified offline gameplay campaign."""

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from enum import Enum
import json
from pathlib import Path
import struct

from verify_hero_campaign import load, verify
from verify_wire_contract import (
    OP_ACTOR_DEATH,
    OP_ACTOR_RESPAWN,
    OP_APPLY_BUFF_COMPACT,
    OP_APPLY_BUFF_EXTENDED,
    OP_FIRE_PROJ,
    OP_HERO_SPAWN,
    OP_MOD_ATTR,
    OP_MOD_RES,
    OP_PLAY_PT_ABILITY,
    OP_PLAY_TGT_ABILITY,
    read_all_records,
    resolve_vgr_files,
)


class Trigger(Enum):
    ACTIVE = "Active"
    CONDITIONAL = "Conditional"
    CANCEL = "Cancel"
    AUTOMATIC = "Automatic"
    TALENT = "Talent"
    INTERNAL = "Internal"


def selector_trigger(ability, category, actions):
    """Describe how an inventory entry is reached, never why a specific cast was absent."""
    match ability:
        case (
            "Ability__SAW__B_Cancel"
            | "Ability__Skye__A_Cancel"
            | "Ability__Ylva__A_Cancel"
            | "Ability__Karas__A_Cancel"
            | "Ability__Miho__B_CancelStance"
            | "Ability__Rona__CancelWhirlwind"
            | "Ability__Shin__C1"
        ):
            return Trigger.CANCEL, "Explicitly end an active ability"
        case "Ability__Glaive__A_Talent_AfterburnAnyDistance":
            return Trigger.TALENT, "Talent-specific Afterburn definition"
        case (
            "Ability__Churnwalker__SpideypersonTalentDash"
            | "Ability__Skaarf__Talent_FlashFire"
            | "Ability__Taka__C_TalentB"
            | "Ability__Taka__C_TalentC"
        ):
            return Trigger.TALENT, "Requires the corresponding talent"
        case "Ability__Alpha__Dash":
            return Trigger.CONDITIONAL, "Prime Directive connects and Alpha dashes"
        case "Ability__Alpha__SelfDestruct":
            return Trigger.AUTOMATIC, "Termination Protocol reaches detonation"
        case "Ability__Amael__A_Cancel":
            return Trigger.ACTIVE, "Directional second cast after the initial charge"
        case "Ability__Leo__C_Cyclone":
            return Trigger.AUTOMATIC, "A nearby enemy hero triggers Lion's Fury"
        case (
            "Ability__Vox__DashToLocation"
            | "Ability__Vox__DashAndFire_Dash"
            | "Ability__Vox__DashAndFire_AnimateAndFire"
        ):
            return Trigger.AUTOMATIC, "Sonic Zoom dash or attack phase"
        case "Ability__Warhawk__C_Fire":
            return Trigger.CONDITIONAL, "Release after aiming the ultimate"
        case "Ability__Catherine__B_ReflectDamage":
            return Trigger.AUTOMATIC, "Stormguard reflects incoming damage"
        case (
            "Ability__Glaive__A_KnockbackDefAttack"
            | "Ability__Grumpjaw__B_FrenzyAttack"
        ):
            return Trigger.AUTOMATIC, "Empowered basic attack"
        case "Ability__Tony__A1" | "Ability__Tony__A2" | "Ability__Tony__A3":
            return Trigger.AUTOMATIC, "Successive Jawbreaker basic attacks"
        case "Ability__Idris__A" | "Ability__Idris__A_Dash":
            return (
                Trigger.CONDITIONAL,
                "Base cast and dash before the weapon path unlock",
            )
        case "Ability__Idris__A_Blink":
            return Trigger.CONDITIONAL, "Weapon path replaces the base cast with blink"
        case "Ability__Ozo__A3":
            return Trigger.ACTIVE, "Third strike through the second A action"
        case (
            "Ability__Ozo__B_IntermediateBounce"
            | "Ability__Ozo__B_FinalBounce"
            | "Ability__Ozo__B_EndingAttack"
        ):
            return Trigger.AUTOMATIC, "Acrobounce landing after a queued hop"
        case "Ability__Ozo__C_Finisher":
            return Trigger.AUTOMATIC, "Bangarang arrival effect"
        case "Ability__Samuel__A_Empowered":
            return Trigger.CONDITIONAL, "Malice and Verdict inside Drifting Dark"
        case "Ability__Varya__A_Queue":
            return (
                Trigger.INTERNAL,
                "Spear queue definition also used by cooldown records",
            )
        case "Ability__Varya__A_Default" | "Ability__Varya__A_Quick":
            return Trigger.CONDITIONAL, "Spear speed depends on recent Arc Recursion"
        case "Ability__Varya__B_Move_Default" | "Ability__Varya__B_Move_Charged":
            return Trigger.CONDITIONAL, "Arc Recursion movement phase and charge"
        case "Ability__Viola__C0":
            return Trigger.INTERNAL, "Power Ballad placeholder before three notes"
        case (
            "Ability__Viola__C"
            | "Ability__Viola__C2"
            | "Ability__Viola__C3"
            | "Ability__Viola__C4"
        ):
            notes = {"C": "AAA", "C2": "AAB", "C3": "ABB", "C4": "BBB"}[
                actions[ability]
            ]
            return Trigger.CONDITIONAL, f"Three notes matching {notes} in any order"
        case "Ability__Yates__A_Recoil":
            return Trigger.AUTOMATIC, "Wolf's Maw return after a hook"
    if category == "DualForm":
        return Trigger.CONDITIONAL, "Alternate form"
    if ability in actions:
        return Trigger.ACTIVE, f"Registered cast {actions[ability]}"
    raise ValueError(f"unclassified selector {ability}")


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


def vgr_events(path, *, include_partial=False):
    """Follow actor declarations across a single match's ordered VGR chunks."""
    _, chunks = resolve_vgr_files(path, include_partial=include_partial)
    for chunk in chunks:
        records = read_all_records([chunk])
        if (
            not records
            or sum(10 + len(b) for _, _, _, b in records) != chunk.stat().st_size
        ):
            raise ValueError(f"incomplete reference chunk {chunk.name}")
        for _, _, op, body in records:
            yield op, body


SCENE_SETTINGS = 0x046F
OP_LEVEL_UP = 0x0434
OP_MODIFY_COOLDOWN = 0x0428
OP_CRYSTAL_SHATTERED = 0x0452
ARAL_SCENE = b"*GameMode_Aral_Casual*"
PREVIEW_BYTES = 48
ARAL_FRAME_BYTES = {
    SCENE_SETTINGS: 72,
    OP_HERO_SPAWN: 752,
    OP_LEVEL_UP: 16,
    OP_ACTOR_DEATH: 16,
    OP_ACTOR_RESPAWN: 24,
    OP_CRYSTAL_SHATTERED: 8,
    OP_MOD_ATTR: 24,
    OP_MOD_RES: 16,
    OP_FIRE_PROJ: 24,
    OP_MODIFY_COOLDOWN: 16,
    OP_PLAY_TGT_ABILITY: 16,
    OP_PLAY_PT_ABILITY: 24,
    OP_APPLY_BUFF_COMPACT: 24,
    OP_APPLY_BUFF_EXTENDED: 40,
}


def aral_events(path, *, preserve_gaps=False):
    """Read only public gameplay fields in an existing decoded iOS preview."""
    scene = False
    seats = set()
    expected = 0
    with path.open(encoding="utf-8") as source:
        next(source, None)  # Skip metadata. Do not load or report it.
        for line in source:
            row = json.loads(line)
            if row["dir"] != "S->C":
                continue
            if row["i"] != expected:
                raise ValueError("missing or reordered ARAL server record")
            expected += 1
            op = row["op"]
            if op not in ARAL_FRAME_BYTES:
                if preserve_gaps:
                    # Keep adjacency observable without reading unrelated payloads.
                    yield op, b""
                continue
            size = ARAL_FRAME_BYTES[op]
            frame = bytes.fromhex(row["dec"])
            if (
                row["sz"] != size
                or len(frame) != min(size, PREVIEW_BYTES)
                or int.from_bytes(frame[:2], "big") != op
            ):
                raise ValueError(f"invalid ARAL preview for opcode {op:04X}")
            body = frame[2:]
            # The scene name and actor declarations are the only two
            # truncated messages we use. All casts and buffs must be whole.
            if op == SCENE_SETTINGS:
                if scene or body != ARAL_SCENE.ljust(PREVIEW_BYTES - 2, b"\0"):
                    raise ValueError("invalid ARAL scene")
                scene = True
                continue
            if not scene:
                raise ValueError("ARAL event before scene")
            if op == OP_HERO_SPAWN:
                actor = struct.unpack_from(">I", body, 8)[0]
                if not actor or actor in seats:
                    raise ValueError("invalid ARAL actor declaration")
                seats.add(actor)
            yield op, body
    if len(seats) != 6:
        raise ValueError("expected six ARAL hero declarations")


def reference_observations(path, aral=()):
    """Merge observations by template. Actor IDs are private to one match."""
    result = defaultdict(Observations)
    matches = [vgr_events(path)] if path is not None else []
    matches.extend(aral_events(entry) for entry in aral)
    for records in matches:
        actors = {}
        for op, body in records:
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
    outside = []
    overlap = 0
    total = 0
    casting_templates = 0
    for template, observed in sorted(reference.items()):
        if template not in playable:
            raise ValueError(f"reference hero {template} is missing from the inventory")
        item = playable[template]
        local = by_template[template]
        indices = {s["index"] for s in item["selectors"] if s["kind"] != "Auxiliary"}
        casts = {form for form in observed.forms if form[1] in indices}
        casting_templates += bool(casts)
        overlap += len(casts & local.forms)
        total += len(casts)
        missing = sorted(casts - local.forms)
        forms = ", ".join(f"{kind} {index}" for kind, index in sorted(casts))
        gaps = ", ".join(f"{kind} {index}" for kind, index in missing)
        buffs = ", ".join(map(str, sorted(observed.buffs - local.buffs)))
        name = item["profile"]["hero_id"]
        rows.append(f"| {name} | {forms or '—'} | {gaps or '—'} | {buffs or '—'} |")
        for kind, index in sorted(observed.forms - casts):
            present = "yes" if (kind, index) in local.forms else "no"
            outside.append(f"| {name} | {kind} {index} | {present} |")
    return [
        "## Reference observations",
        "",
        f"{len(rows)} distinct hero templates. The local recording contains {overlap}/{total} "
        "observed combinations of hero, cast type and catalogued ability selector.",
        f"{casting_templates} templates have a catalogued cast in the reference. "
        "A declaration alone only identifies the hero.",
        "This comparison does not check timing, frequency, targets or payload equality.",
        "Shared, item and mode buffs can differ between queues. A missing observation alone "
        "does not establish a server defect.",
        "",
        "| Hero key | Reference casts | Unseen casts locally | Source buff IDs only in reference |",
        "|---|---|---|---|",
        *rows,
        "",
        *(
            [
                "### Other reference selectors",
                "",
                "These include auxiliary actions and indices outside the ability inventory. "
                "They do not contribute to the skill totals above.",
                "",
                "| Hero key | Reference selector | Also seen locally |",
                "|---|---|---|",
                *outside,
                "",
            ]
            if outside
            else []
        ),
    ]


def kit_inventory(inventory, reference):
    """Keep static registrations separate from recorded casts and callbacks."""
    rows = []
    for item in sorted(inventory, key=lambda entry: entry["profile"]["hero_id"]):
        profile = item["profile"]
        template = profile["template"]
        hooks = []
        for hook in item["hooks"]:
            if isinstance(hook, str):
                hooks.append(hook)
            else:
                ((name, params),) = hook.items()
                if isinstance(params, dict):
                    params = ", ".join(f"{k}={v}" for k, v in params.items())
                hooks.append(f"{name}({params})")
        if reference is None:
            evidence = "not supplied"
        elif template not in reference:
            evidence = "absent"
        else:
            indices = {
                s["index"] for s in item["selectors"] if s["kind"] != "Auxiliary"
            }
            count = sum(index in indices for _, index in reference[template].forms)
            evidence = f"{count} cast forms" if count else "no skill cast"
        local = "playable" if profile["is_playable"] else "inventory only"
        rows.append(
            f"| {profile['hero_id']} | {template} | {local} | {item['resource']} "
            f"| `{item['perk']}` | {', '.join(hooks) or '—'} | {evidence} |"
        )
    return [
        f"## Kit inventory ({len(rows)})",
        "",
        "Hooks are registered in the simulation. A dash means no registered perk hook.",
        "Other combat code can still implement special behavior. Inventory-only templates",
        "are excluded from playable totals. Reference forms count distinct cast types",
        "and skill selectors, excluding auxiliary actions.",
        "",
        "| Hero key | Template | Local | Resource | Perk | Hooks | Reference |",
        "|---|---:|---|---|---|---|---|",
        *rows,
        "",
    ]


def report(campaign, inventory, reference=None, sources=None):
    playable = {}
    templates = set()
    for item in inventory:
        profile = item["profile"]
        template = profile["template"]
        if template in templates:
            raise ValueError(f"duplicate inventory template {template}")
        templates.add(template)
        if profile["is_playable"]:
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
    unseen = []
    executed_slots = 0
    recorded_slots = 0
    for template, item in sorted(
        playable.items(), key=lambda pair: pair[1]["profile"]["hero_id"]
    ):
        name = item["profile"]["hero_id"]
        obs = by_template[template]
        actions = {action["ability_id"]: action["slot"] for action in item["actions"]}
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
            if not count:
                ability = entry["ability_id"]
                trigger, condition = selector_trigger(ability, category, actions)
                for source, replacement in sorted(obs.overrides):
                    if source == index:
                        condition += f". Observed override {source}→{replacement}"
                unseen.append(
                    f"| {name} | `{slot}{marker}{index}` | `{ability}` | {trigger.value} | {condition} |"
                )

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
            f"## Selectors without a direct record ({len(unseen)})",
            "",
            "Triggers describe the inventory. They do not prove a condition occurred, "
            "a callback ran or the client expects a separate cast.",
            "All entries below remain zero in direct coverage.",
            "",
            "| Hero key | Selector | Ability ID | Trigger | Condition or role |",
            "|---|---|---|---|---|",
            *unseen,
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
            *kit_inventory(inventory, reference),
            *([sources, ""] if sources else []),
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
    parser.add_argument(
        "--aral",
        type=Path,
        nargs="+",
        help="decoded iOS ARAL JSONL previews, one per match",
    )
    parser.add_argument("--output", required=True, type=Path, help="new Markdown file")
    args = parser.parse_args()
    campaign, _ = verify(args.root, args.toolchain)
    reference = (
        reference_observations(args.reference, args.aral or ())
        if args.reference or args.aral
        else None
    )
    sources = []
    if args.reference:
        sources.append("one VGR match")
    if args.aral:
        suffix = "" if len(args.aral) == 1 else "s"
        sources.append(f"{len(args.aral)} iOS ARAL preview{suffix}")
    text = report(
        campaign,
        load(args.inventory),
        reference,
        f"Reference inputs include {' and '.join(sources)}. Observations are combined by template."
        if sources
        else None,
    )
    with args.output.open("x", encoding="utf-8") as output:
        output.write(text)


if __name__ == "__main__":
    main()

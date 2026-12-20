#!/usr/bin/env python3
"""Check stun cancellation groups in ARAL gameplay previews and live VGRs."""

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, field
import json
import math
from pathlib import Path
import re
import struct

from hero_event_report import ARAL_FRAME_BYTES, ARAL_SCENE, aral_events
from protocol_inventory import Inventory
import verify_wire_contract as wire

STUN = 22
# 41 complete lane interruptions across seven captures, 30 in the previews.
LANE_CANCEL_COUNTS = {287: 4, 288: 4, 289: 5}
MODIFY_COOLDOWN = 0x0428
CONSUME_ITEM = 0x044B
FIRST_ITEM_INSTANCE = 2000
ACTOR_WORD = struct.Struct(">I")
REFERENCE = struct.Struct(">4xI")
BUFF_DEFINITION = struct.Struct(">14xH")
HERO_IDENTITY = struct.Struct(">I4xI")
CANCEL = struct.Struct(">IIBB4s")
# Sizes include the opcode and transport padding. Only the two original
# preview fields used by aral_events (scene and hero) may be truncated.
WIDTHS = {
    wire.OP_APPLY_BUFF_COMPACT: ARAL_FRAME_BYTES[wire.OP_APPLY_BUFF_COMPACT],
    wire.OP_MOVE_CORR: 16,
    wire.OP_CANCEL_BUFF: 16,
    MODIFY_COOLDOWN: 16,
    wire.OP_CANCEL_ABILITY: 16,
    wire.OP_ITEM_GRANT: 16,
    CONSUME_ITEM: 16,
    wire.OP_ITEM_ACTIVATED: 24,
}


LIVE_WIDTHS = {
    **WIDTHS,
    wire.OP_ACTOR_DEATH: ARAL_FRAME_BYTES[wire.OP_ACTOR_DEATH],
    wire.OP_ACTOR_DEAD: 8,
    wire.OP_ACTOR_RESPAWN: ARAL_FRAME_BYTES[wire.OP_ACTOR_RESPAWN],
    wire.OP_DESTROY_ENTITY: 8,
    wire.OP_MOD_BUFF_DURATION: 16,
    wire.OP_TIMEOUT_BUFF: 16,
}
STUN_GRANT = struct.Struct(">IIeIH6s")
CLOSE = struct.Struct(">II")
DURATION = struct.Struct(">8xf")
CORRECTION = struct.Struct(">Iff2s")


def _tick(time):
    tick = wire.simulation_tick(time)
    if tick is None:
        raise ValueError("invalid frame time for live stun clock")
    return tick


def _end(tick, seconds):
    # Duration::precise keeps the initial fractional seconds on the wire.
    # The control transition itself rounds to the nearest simulation step.
    return tick + max(1, math.floor(seconds * wire.REPLAY_TICK_HZ + 0.5))


class Locks:
    """Independent deadlines on one actor in one continuous seat stream."""

    def __init__(self):
        self.active = defaultdict(dict)

    def observe(self, tick, actor, op, body):
        if op in (wire.OP_ENTITY_SPAWN, wire.OP_HERO_SPAWN, wire.OP_DESTROY_ENTITY,
                  wire.OP_ACTOR_DEATH, wire.OP_ACTOR_DEAD, wire.OP_ACTOR_RESPAWN):
            self.active.pop(actor, None)
        elif actor in self.active:
            grants = self.active[actor]
            if op in (wire.OP_CANCEL_BUFF, wire.OP_TIMEOUT_BUFF):
                grants.pop(CLOSE.unpack_from(body)[1], None)
            elif op == wire.OP_MOD_BUFF_DURATION:
                instance = CLOSE.unpack_from(body)[1]
                if instance in grants:
                    (seconds,) = DURATION.unpack_from(body)
                    if not math.isfinite(seconds) or seconds < 0:
                        raise ValueError("invalid stun duration update")
                    if not seconds or tick >= grants[instance]:
                        del grants[instance]
                    else:
                        grants[instance] = _end(tick, seconds)

    def grant(self, tick, body):
        actor, source, seconds, instance, _, padding = STUN_GRANT.unpack(body)
        if (not source or not instance or any(padding)
                or not math.isfinite(seconds) or seconds <= 0):
            raise ValueError("invalid stun grant")
        if tick is None:
            return False
        grants = self.active[actor]
        for old in [key for key, end in grants.items() if end <= tick]:
            del grants[old]
        if instance in grants:
            raise ValueError("reused live stun instance")
        overlapping = bool(grants)
        grants[instance] = _end(tick, seconds)
        return overlapping


def _correction(body, target):
    actor, x, z, padding = CORRECTION.unpack(body)
    return actor == target and math.isfinite(x) and math.isfinite(z) and not any(padding)


def lane_groups(records):
    """Untimed previews supply no proof that a previous lock is still active."""
    return _lane_groups((None, op, size, body) for op, size, body in records)


def live_lane_groups(path):
    """Retain the 20 Hz clock and require a complete live stream."""
    rows = wire.live_vgr_records(path.read_bytes(), path.name)
    return _lane_groups(
        (_tick(t), op, len(b) + 2, b) for t, op, b in rows
    )


def _lane_groups(records):
    """Only the first grant in a continuous lock interrupts a controller.

    All 41 original lane grants start new locks. The overlap rule is
    derived from hero grants in 00 (#46742, #53679, #76231, #87680).
    A second application requires a witnessed, unexpired grant on this
    very actor. Record it separately with zero controller cancellations.
    """
    templates = {}
    locks = Locks()
    covered = None
    stream = iter(enumerate(records))
    for index, (tick, opcode, size, body) in stream:
        previous, covered = covered, None
        if len(body) < ACTOR_WORD.size:
            continue
        actor = ACTOR_WORD.unpack_from(body)[0]
        if previous and previous[:2] == (tick, actor) and (
            opcode == wire.OP_CANCEL_ABILITY or (previous[2] and opcode == wire.OP_MOVE_CORR)
        ):
            raise ValueError(f"repeated lane stun interruption at {index}")
        if opcode in (wire.OP_ENTITY_SPAWN, wire.OP_HERO_SPAWN):
            template, actor = HERO_IDENTITY.unpack_from(body)
            templates[actor] = template & 0xFFFF
        elif opcode == wire.OP_DESTROY_ENTITY:
            templates.pop(actor, None)
        locks.observe(tick, actor, opcode, body)
        if (
            opcode == wire.OP_APPLY_BUFF_COMPACT
            and BUFF_DEFINITION.unpack_from(body)[0] == STUN
            and templates.get(actor) in LANE_CANCEL_COUNTS
        ):
            template = templates[actor]
            if size != WIDTHS[opcode] or len(body) != STUN_GRANT.size:
                raise ValueError(f"invalid lane stun grant at {index}")
            target, source = CLOSE.unpack_from(body)
            try:
                overlapping = locks.grant(tick, body)
            except ValueError as exc:
                raise ValueError(f"invalid lane stun at {index}, {exc}") from exc
            if tick is not None:
                # A launch can correct the position after a complete sweep.
                # Neither it nor a marker alone can append another cancel.
                covered = tick, target, overlapping
            if overlapping:
                yield templates.get(source, 0), template, 0
                continue
            count = LANE_CANCEL_COUNTS[template]
            for offset in range(count + 1):
                expected = wire.OP_MOVE_CORR if offset == 0 else wire.OP_CANCEL_ABILITY
                _, (when, op, size, payload) = next(stream, (None, (None,) * 4))
                if (
                    when != tick
                    or op != expected
                    or size != WIDTHS[expected]
                    or len(payload) != size - 2
                    or ACTOR_WORD.unpack_from(payload)[0] != target
                    or (not offset and not _correction(payload, target))
                    or (
                        offset
                        and CANCEL.unpack(payload)[1:] != (offset - 1, 0, 0, bytes(4))
                    )
                ):
                    raise ValueError(
                        f"invalid lane stun sequence at {index}+{offset + 1} for {template}"
                    )
            yield templates.get(source, 0), template, count


def attack_limits():
    """Read the host's selector triples independently of the observed cancels."""
    root = Path(__file__).resolve().parents[1] / "crates/data/src"
    templates = (root / "entity_template.rs").read_text(encoding="utf-8")
    ids = dict(re.findall(r"(?m)^\s*(\w+)\s*=\s*(\d+),", templates))
    profiles = (root / "basic_attacks.rs").read_text(encoding="utf-8")
    # The attack table can refer to explicitly numbered selector variants.
    # Resolve only those casts whose enum is defined alongside the table.
    selectors = {
        f"{enum}::{variant}": value
        for enum, body in re.findall(r"pub enum (\w+)\s*\{([^}]+)\}", profiles)
        for variant, value in re.findall(r"\b(\w+)\s*=\s*(\d+)\s*,", body)
    }
    profiles = re.sub(
        r"\b(\w+::\w+)\s+as\s+u8\b",
        lambda match: selectors.get(match[1], match[0]),
        profiles,
    )
    triples = re.findall(
        r"EntityTemplate::(\w+),\s*(?:default_selector:\s*)?(\d+),\s*"
        r"(?:alt_selector:\s*)?(\d+),\s*(?:crit_selector:\s*)?(\d+)[,)]",
        profiles,
    )
    limits = {int(ids[name]): max(map(int, values)) for name, *values in triples}
    if len(limits) != len(triples) or limits.keys() != wire.HERO_TEMPLATE_NAMES.keys():
        raise ValueError("cannot resolve the complete basic-attack catalog")
    return limits


@dataclass(frozen=True, slots=True)
class Record:
    opcode: int
    actor: int
    body: bytes
    # Original previews have server indices only. Live VGRs also distinguish
    # an independent cancel emitted by the next simulation step.
    frame_time: float | None = None


def read_match(path):
    # Reuse scene, roster and server sequence checks. aral_events filters out
    # inventory and movement, so recover these by the original server index.
    heroes = {}
    for opcode, body in aral_events(path):
        if opcode == wire.OP_HERO_SPAWN:
            template, actor = HERO_IDENTITY.unpack_from(body)
            heroes[actor] = template & 0xFFFF
    records = {}
    declared = set()
    with path.open(encoding="utf-8") as source:
        next(source, None)
        for line in source:
            row = json.loads(line)
            if row["dir"] != "S->C":
                continue
            if row["op"] == wire.OP_HERO_SPAWN:
                _, actor = HERO_IDENTITY.unpack_from(bytes.fromhex(row["dec"])[2:])
                declared.add(actor)
                continue
            if row["op"] not in WIDTHS:
                continue
            opcode, index = row["op"], row["i"]
            frame = bytes.fromhex(row["dec"])
            if (
                row["sz"] != WIDTHS[opcode]
                or len(frame) != WIDTHS[opcode]
                or int.from_bytes(frame[:2], "big") != opcode
            ):
                raise ValueError(f"invalid {opcode:04X} frame at server record {index}")
            actor = ACTOR_WORD.unpack_from(frame, 2)[0]
            if actor in heroes:
                if actor not in declared:
                    raise ValueError(
                        f"gameplay before hero declaration at server record {index}"
                    )
                records[index] = Record(opcode, actor, frame[2:])
    return heroes, records


def read_live(path):
    """Read one continuous seat stream, preserving gaps from unrelated actions.

    Apply the same evidence rule as the preview audit: only 043D establishes
    an explicit grant. A local 03F3 inventory is outside the preview prefix.
    """
    heroes = {}
    declarations = {}
    records = {}
    scene = False
    # Keep the VGR timestamp and the original server indices for diagnostics.
    entries = wire.live_vgr_records(path.read_bytes(), path.name)
    for index, (frame_time, op, body) in enumerate(entries):
        if op == wire.OP_SCENE_SETTINGS:
            if (
                scene
                or len(body) + 2 != ARAL_FRAME_BYTES[op]
                or body[:64].rstrip(b"\0") != ARAL_SCENE
            ):
                raise ValueError("expected one live ARAL scene")
            scene = True
            continue
        if op not in LIVE_WIDTHS and op != wire.OP_HERO_SPAWN:
            continue
        if not scene:
            raise ValueError("ARAL event before scene")
        if op == wire.OP_HERO_SPAWN:
            if len(body) + 2 != ARAL_FRAME_BYTES[op]:
                raise ValueError(f"invalid 03F3 frame at server record {index}")
            template, actor = HERO_IDENTITY.unpack_from(body)
            if not actor or actor in heroes:
                raise ValueError("invalid or repeated live ARAL hero declaration")
            heroes[actor] = template & 0xFFFF
            declarations[actor] = index
            continue
        if len(body) + 2 != LIVE_WIDTHS[op]:
            raise ValueError(f"invalid {op:04X} frame at server record {index}")
        actor = ACTOR_WORD.unpack_from(body)[0]
        records[index] = Record(op, actor, body, frame_time)
    if len(heroes) != 6:
        raise ValueError("expected six ARAL hero declarations")
    # NPC messages still consume server indices and break adjacency.
    selected = {}
    for index, record in records.items():
        actor = record.actor
        if actor in heroes:
            if index < declarations[actor]:
                raise ValueError(
                    f"gameplay before hero declaration at server record {index}"
                )
            selected[index] = record
    return heroes, selected


@dataclass
class Block:
    where: str
    template: int
    held: dict[int, int]
    items: list[int]
    selectors: int
    cleanup: bool


@dataclass
class Audit:
    roster: set[int] = field(default_factory=set)
    activated: Counter = field(default_factory=Counter)
    unconfirmed_items: Counter = field(default_factory=Counter)
    unpaired: Counter = field(default_factory=Counter)
    blocks: list[Block] = field(default_factory=list)
    issues: list[str] = field(default_factory=list)

    def observe(self, path, number, limits, *, reader=read_match):
        heroes, records = reader(path)
        self.roster.update(heroes.values())
        inventories = defaultdict(Inventory)
        grouped = set()
        locks = Locks()

        def matches(index, opcode, origin):
            candidate = records.get(index)
            return (
                candidate is not None
                and candidate.opcode == opcode
                and candidate.actor == origin.actor
                and candidate.frame_time == origin.frame_time
            )

        for i, record in records.items():
            op, actor, body = record.opcode, record.actor, record.body
            template = heroes[actor]
            where = f"match {number} record {i} template {template}"
            tick = _tick(record.frame_time) if record.frame_time is not None else None
            locks.observe(tick, actor, op, body)
            if op == wire.OP_ITEM_GRANT:
                _, item, instance = struct.unpack_from(">III", body)
                if not inventories[actor].grant(item, instance):
                    self.issues.append(f"{where} invalid item grant for {instance}")
            elif op == CONSUME_ITEM:
                instance = REFERENCE.unpack_from(body)[0]
                if inventories[actor].consume(instance) is None:
                    self.issues.append(f"{where} removal without grant for {instance}")
            elif op == wire.OP_ITEM_ACTIVATED:
                instance = REFERENCE.unpack_from(body)[0]
                item = inventories[actor].activate(body)
                if item is not None:
                    self.activated[item] += 1
                else:
                    self.issues.append(
                        f"{where} activation without grant for {instance}"
                    )
            elif op == wire.OP_CANCEL_ABILITY and i not in grouped:
                if REFERENCE.unpack_from(body)[0] >= FIRST_ITEM_INSTANCE:
                    self.issues.append(
                        f"{where} item cancellation outside a stun group"
                    )
            elif (
                op == wire.OP_APPLY_BUFF_COMPACT
                and BUFF_DEFINITION.unpack_from(body)[0] == STUN
            ):
                try:
                    overlapping = locks.grant(tick, body)
                except ValueError as exc:
                    self.issues.append(f"{where} {exc}")
                    overlapping = False
                if not matches(i + 1, wire.OP_MOVE_CORR, record):
                    self.unpaired[template] += 1
                    if tick is not None and not overlapping:
                        self.issues.append(f"{where} missing initial stun correction")
                    elif overlapping and matches(i + 1, wire.OP_CANCEL_ABILITY, record):
                        self.issues.append(f"{where} repeated interruption during stun")
                    continue
                if overlapping:
                    self.issues.append(f"{where} repeated initial stun correction")
                if not _correction(records[i + 1].body, actor):
                    self.issues.append(f"{where} invalid stun correction")
                start = i + 2
                cleanup = (wire.OP_CANCEL_BUFF, wire.OP_CANCEL_BUFF, MODIFY_COOLDOWN)
                if all(
                    matches(start + n, opcode, record)
                    for n, opcode in enumerate(cleanup)
                ):
                    start += len(cleanup)
                end = limits[template] + 1
                refs = []
                while matches(start + len(refs), wire.OP_CANCEL_ABILITY, record):
                    index = start + len(refs)
                    grouped.add(index)
                    _, ref, first, second, pad = CANCEL.unpack(records[index].body)
                    if (first, second) != (0, int(len(refs) >= end)) or any(pad):
                        self.issues.append(
                            f"{where} invalid flags or padding at {index}"
                        )
                    refs.append(ref)
                if refs[:end] != list(range(end)):
                    self.issues.append(
                        f"{where} expected selectors 0..{end - 1}, got {refs[:end]}"
                    )
                self.blocks.append(
                    Block(
                        where,
                        template,
                        inventories[actor].held(),
                        refs[end:],
                        end,
                        start != i + 2,
                    )
                )

    def proven_items(self) -> frozenset[int]:
        """Only templates with both a granted activation and a held cancellation."""
        if self.issues or not self.blocks:
            raise ValueError("expected a successful stun audit for reference evidence")
        return frozenset(
            block.held[key]
            for block in self.blocks
            for key in block.items
            if key in block.held and block.held[key] in self.activated
        )

    def check_items(self, *, evidence=None):
        # Reverse check with independent 044C activations, including those
        # observed in another match. An optional original audit contributes
        # only proven template IDs, never grant handles or activation counts.
        reference = evidence.proven_items() if evidence is not None else frozenset()
        active = self.activated.keys() | reference
        for block in self.blocks:
            expected = {key for key, item in block.held.items() if item in active}
            actual = set(block.items)
            if evidence is not None:
                self.unconfirmed_items.update(
                    block.held[key]
                    for key in block.items
                    if key in block.held and block.held[key] not in reference
                )
            if (
                not block.items
                or block.items != sorted(actual)
                or block.items[0] < FIRST_ITEM_INSTANCE
            ):
                self.issues.append(
                    f"{block.where} expected increasing 2000+ item references"
                )
            if missing := expected - actual:
                self.issues.append(
                    f"{block.where} missing active instances {sorted(missing)}"
                )
            if absent := actual - block.held.keys():
                self.issues.append(
                    f"{block.where} ungranted or removed instances {sorted(absent)}"
                )
            if unknown := (actual & block.held.keys()) - expected:
                self.issues.append(
                    f"{block.where} no activation evidence for instances {sorted(unknown)}"
                )


def _verify(paths, reader, *, evidence=None):
    limits = attack_limits()
    audit = Audit()
    for number, path in enumerate(paths, 1):
        audit.observe(path, number, limits, reader=reader)
    audit.check_items(evidence=evidence)
    return audit


def verify(paths):
    return _verify(paths, read_match)


def verify_live(paths, *, evidence=None):
    """Accept live.vgr files or their room directories, never checkpoint chunks."""
    files = [path / "live.vgr" if path.is_dir() else path for path in paths]
    if len({path.resolve() for path in files}) != len(files):
        raise ValueError("duplicate live VGR path")
    return _verify(files, read_live, evidence=evidence)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "previews", type=Path, nargs="+", help="one decoded ARAL JSONL per match"
    )
    args = parser.parse_args()
    if len(set(p.resolve() for p in args.previews)) != len(args.previews):
        parser.error("duplicate preview path")
    try:
        audit = verify(args.previews)
    except (OSError, ValueError, KeyError, TypeError) as exc:
        parser.error(str(exc))
    groups = Counter(b.template for b in audit.blocks)
    unknown = wire.HERO_TEMPLATE_NAMES.keys() - groups.keys()
    print(
        f"{len(audit.blocks)} candidate groups, {sum(b.cleanup for b in audit.blocks)} with cleanup"
    )
    print(
        f"{sum(b.selectors for b in audit.blocks)} expected selectors, {sum(len(b.items) for b in audit.blocks)} item references"
    )
    print("Groups by template", dict(sorted(groups.items())))
    print(
        f"{sum(audit.activated.values())} activations across {len(audit.activated)} item templates"
    )
    items = Counter(b.held[h] for b in audit.blocks for h in b.items if h in b.held)
    print("Item references by granted template", dict(sorted(items.items())))
    print("Stuns without immediate correction", dict(sorted(audit.unpaired.items())))
    print(
        f"Unknown for {len(unknown)} templates, including roster templates {sorted(audit.roster & unknown)}"
    )
    for issue in audit.issues:
        print(issue)
    if audit.issues or not groups:
        raise SystemExit(1)
    print("All observed groups matched selectors, flags, grants and activations")


if __name__ == "__main__":
    main()

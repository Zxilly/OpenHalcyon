"""Compare two complete Solo Rise VGR streams by scene slot and recording phase."""

import argparse
from collections import Counter, defaultdict, deque
from dataclasses import dataclass, field
import math
from pathlib import Path
import struct

from verify_wire_contract import (
    HERO_TEMPLATE_NAMES,
    OP_ACTOR_DEAD,
    OP_ACTOR_DEATH,
    OP_ACTOR_RESPAWN,
    OP_APPLY_BUFF_COMPACT,
    OP_APPLY_BUFF_EXTENDED,
    OP_FIRE_PROJ,
    OP_HEALTH_IMPACT,
    OP_HERO_SPAWN,
    OP_INIT_COOLDOWN,
    OP_MOD_CHARGES,
    OP_MOD_RES,
    OP_MOD_VIS,
    OP_PLAY_PT_ABILITY,
    OP_PLAY_TGT_ABILITY,
    read_all_records,
    resolve_vgr_files,
)

PLAYER_INFO = 0x03EE
MATCH_SETTINGS = 0x03E9
SCENE_SETTINGS = 0x046F
DISMISS = 0x0470
MOD_COOLDOWN = 0x0428
SCENE_SLOT_OFFSET = 745
HERO_HP_OFFSET = 42
HERO_LIFE_OFFSET = 330
VISIBILITY = slice(713, 737)
VISIBILITY_ROWS = 8
SHOOTER_OFFSET = 14
SLOTS = range(14, 24)
PREAMBLE = [(PLAYER_INFO, 216)] * len(SLOTS) + [
    (MATCH_SETTINGS, 101),
    (SCENE_SETTINGS, 69),
]
READY = (0x046E, 0x0471, DISMISS, 0x046D, DISMISS, 0x03EF)
SOLO_MODE = b"*GameMode_5v5_SoloBots*".ljust(64, b"\0")
MATCH_LAYOUT = struct.Struct(">I28s64s4sB")
SCENE_LAYOUT = struct.Struct(">64sfB")
# In c65272bb a single actor gets fractional income about ten times per
# second. Its records can separate events within a single recorder flush.
FRACTIONAL_INCOME = struct.pack(">fBB", 0.3, 6, 0)
VARYA_TEMPLATE = 413
CHAIN_GRANTS = (961, 962, 962, 963)


@dataclass
class HeroCheckpoints:
    """Reconstruct each seat's roster from live records, never from seek data."""

    visibility: dict[int, bytearray] = field(default_factory=dict)
    death: dict[int, int] = field(default_factory=dict)
    chunks: int = 0
    present: int = 0
    dead: int = 0
    errors: Counter = field(default_factory=Counter)
    first_error: str = ""

    def observe(self, op, body):
        if op == OP_HERO_SPAWN:
            actor = struct.unpack_from(">I", body, 8)[0]
            self.visibility[actor] = bytearray(body[VISIBILITY])
            self.death[actor] = struct.unpack_from(">I", body, HERO_LIFE_OFFSET)[0]
        elif op in (OP_MOD_VIS, OP_ACTOR_DEATH, OP_ACTOR_DEAD, OP_ACTOR_RESPAWN):
            actor = struct.unpack_from(">I", body)[0]
            if actor not in self.death:
                return
            if op == OP_MOD_VIS:
                index, state, mask, aux = struct.unpack_from(">BBBB", body, 4)
                if index >= VISIBILITY_ROWS:
                    raise ValueError("invalid hero visibility index")
                self.visibility[actor][index::VISIBILITY_ROWS] = bytes(
                    (state, mask, aux)
                )
            elif op == OP_ACTOR_DEATH:
                self.death[actor] = 1
            elif op == OP_ACTOR_DEAD and self.death[actor] == 1:
                self.death[actor] = 2
            elif op == OP_ACTOR_RESPAWN:
                self.death[actor] = 0

    def check(self, declarations, overrides):
        self.chunks += 1

        def mismatch(actor, reason):
            self.errors[reason] += 1
            if not self.first_error:
                self.first_error = f"chunk {self.chunks}, actor {actor}, {reason}"

        seen = set()
        for body in declarations:
            actor = struct.unpack_from(">I", body, 8)[0]
            if actor not in self.death or actor in seen:
                mismatch(actor, "unexpected declaration")
                continue
            seen.add(actor)
            self.present += 1
            if body[VISIBILITY] != self.visibility[actor]:
                mismatch(actor, "visibility")
            state, remaining = struct.unpack_from(">If", body, HERO_LIFE_OFFSET)
            hp = struct.unpack_from(">f", body, HERO_HP_OFFSET)[0]
            expected = self.death[actor]
            self.dead += int(expected != 0)
            if state != expected:
                mismatch(actor, "death state")
            if not (
                math.isfinite(hp)
                and math.isfinite(remaining)
                and (
                    hp == 0 and remaining >= 0
                    if expected
                    else hp > 0 and remaining == -1
                )
            ):
                mismatch(actor, "HP or respawn time")
        for actor in self.death.keys() - seen:
            mismatch(actor, "missing declaration")
        for actor in overrides:
            if actor in self.death:
                mismatch(actor, "extra 042B")

    def valid(self):
        return self.chunks > 0 and not self.errors


@dataclass
class ChainTiming:
    pending: dict = field(default_factory=dict)
    intervals: Counter = field(default_factory=Counter)
    increments: Counter = field(default_factory=Counter)

    def grant(self, source, target, definition, timestamp, count):
        if definition not in CHAIN_GRANTS:
            return
        key = source, target
        if definition == CHAIN_GRANTS[0]:
            self.pending[key] = [(timestamp, count)]
            return
        group = self.pending.get(key)
        if not group or definition != CHAIN_GRANTS[len(group)]:
            self.pending.pop(key, None)
            return
        group.append((timestamp, count))
        if len(group) == len(CHAIN_GRANTS):
            del self.pending[key]
            start, baseline = group[0]
            self.intervals[tuple(round((t - start) * 1000) for t, _ in group[2:])] += 1
            self.increments[tuple(n - baseline for _, n in group[2:])] += 1


@dataclass
class Stream:
    heroes: HeroCheckpoints = field(default_factory=HeroCheckpoints)
    roster: dict = field(default_factory=dict)
    actors: dict = field(default_factory=dict)
    checkpoint: Counter = field(default_factory=Counter)
    live: Counter = field(default_factory=Counter)
    events: dict = field(default_factory=lambda: defaultdict(Counter))
    damage: dict = field(default_factory=lambda: defaultdict(list))
    income: Counter = field(default_factory=Counter)
    damage_income: dict = field(default_factory=dict)
    chains: ChainTiming = field(default_factory=ChainTiming)
    batch_gaps: dict = field(default_factory=dict)
    previous_time: float = 0.0
    last_time: float = 0.0
    viewer: tuple[int, int] | None = None
    elapsed: float = 0.0

    def declare(self, body):
        template, _, actor, team = struct.unpack_from(">IIII", body)
        template &= 0xFFFF
        slot = body[SCENE_SLOT_OFFSET]
        if slot not in SLOTS or team != (1 if slot < 19 else 2):
            raise ValueError(f"invalid Solo team {team} for slot {slot}")
        if self.roster.setdefault(slot, (template, actor)) != (template, actor):
            raise ValueError(f"hero identity changed at slot {slot}")
        if self.actors.setdefault(actor, slot) != slot:
            raise ValueError(f"actor {actor} changed slots")

    def event(self, op, body):
        if op == OP_MOD_RES:
            if body[4:10] == FRACTIONAL_INCOME:
                actor = struct.unpack_from(">I", body)[0]
                if actor in self.actors:
                    self.income[actor] += 1
            return
        if op in (OP_APPLY_BUFF_COMPACT, OP_APPLY_BUFF_EXTENDED):
            target, source, _, _, definition = struct.unpack_from(">IIeIH", body)
            slot = self.actors.get(source)
            if slot in self.roster and self.roster[slot][0] == VARYA_TEMPLATE:
                self.chains.grant(
                    source, target, definition, self.last_time, self.income[source]
                )
            role = "self" if target == source else "other"
            key = f"{op:04X}/{definition}/{role}"
        elif op in (OP_PLAY_PT_ABILITY, OP_PLAY_TGT_ABILITY):
            slot = self.actors.get(struct.unpack_from(">I", body)[0])
            selector = body[16 if op == OP_PLAY_PT_ABILITY else 8]
            key = f"{op:04X}/{selector}"
        elif op == OP_FIRE_PROJ:
            slot = body[SHOOTER_OFFSET]
            key = f"{op:04X}/{struct.unpack_from('>H', body, 12)[0]}"
        elif op == OP_INIT_COOLDOWN:
            actor, preset = struct.unpack_from(">II", body)
            slot = self.actors.get(actor)
            key = f"{op:04X}/{preset:08X}"
        elif op in (MOD_COOLDOWN, OP_MOD_CHARGES):
            actor, preset, mode = struct.unpack_from(">II4xB", body)
            slot = self.actors.get(actor)
            key = f"{op:04X}/{preset:08X}/{mode}"
        elif op == OP_HEALTH_IMPACT:
            target, source, value, word, school, flags = struct.unpack_from(
                ">IIfHBB", body
            )
            if not math.isfinite(value):
                raise ValueError("non-finite health impact")
            slot = self.actors.get(source)
            sign = "-" if value < 0 else "+" if value > 0 else "0"
            key = f"{op:04X}/{sign}/{word:04X}/{school}/{flags}"
            if value < 0 and slot in self.roster:
                group = slot, target, self.last_time
                self.damage[group].append((word, school, flags))
                if self.income:
                    self.damage_income.setdefault(group, []).append(self.income.total())
                self.batch_gaps[self.last_time] = self.last_time - self.previous_time
        else:
            return
        if slot in self.roster:
            self.events[slot][key] += 1

    def damage_sequences(self):
        # Group within a recording before discarding local target IDs.
        # A simultaneous heal or damage to a different unit may interleave.
        return Counter(
            (slot, tuple(hits))
            for (slot, _, _), hits in self.damage.items()
            if len(hits) > 1
        )

    def closest_spread(self, slot, sequence):
        """Find consecutive hits on one target, preserving order and multiplicity."""
        windows = defaultdict(lambda: deque(maxlen=len(sequence)))
        closest = None
        for (source, target, timestamp), hits in self.damage.items():
            if source != slot:
                continue
            window = windows[target]
            for hit in hits:
                window.append((timestamp, hit))
                if len(window) < len(sequence) or window[0][0] == timestamp:
                    continue
                if tuple(value for _, value in window) == sequence:
                    candidate = timestamp - window[0][0], window[0][0], target
                    if closest is None or candidate < closest:
                        closest = candidate
        return closest

    def chunk(self, records, first):
        if [(op, len(body)) for _, _, op, body in records[: len(PREAMBLE)]] != PREAMBLE:
            raise ValueError(
                "expected compact ten-player roster, match and scene settings"
            )
        # Check the complete compact settings, including the zero pick words.
        # Actor IDs are local and the world clock starts after scene loading.
        actor, fields, mode, level, team = MATCH_LAYOUT.unpack(records[len(SLOTS)][3])
        if (
            not actor
            or team not in (1, 2)
            or self.viewer not in (None, (actor, team))
            or fields != bytes(28)
            or mode != SOLO_MODE
            or level != bytes(4)
        ):
            raise ValueError("invalid compact Solo match settings")
        scene, elapsed, flag = SCENE_LAYOUT.unpack(records[len(SLOTS) + 1][3])
        if (
            scene != mode
            or flag != 1
            or not math.isfinite(elapsed)
            or elapsed < self.elapsed
            or (first and elapsed != 0)
        ):
            raise ValueError("invalid compact Solo scene settings")
        self.viewer = actor, team
        self.elapsed = elapsed
        header = True
        declarations = []
        overrides = []
        ready = []
        for i, (_, timestamp, op, body) in enumerate(records):
            if not math.isfinite(timestamp) or timestamp < self.last_time:
                raise ValueError("invalid recording time")
            if timestamp > self.last_time:
                self.previous_time = self.last_time
                self.last_time = timestamp
            if op == OP_HERO_SPAWN:
                if len(body) != (746 if header else 750):
                    raise ValueError("invalid hero declaration width")
                self.declare(body)
            if header:
                self.checkpoint[op, len(body)] += 1
                if op == OP_HERO_SPAWN:
                    declarations.append(body)
                elif op == OP_MOD_VIS:
                    overrides.append(struct.unpack_from(">I", body)[0])
                if op == DISMISS:
                    if body != bytes(1) or (first and i != len(PREAMBLE)):
                        raise ValueError("invalid compact scene boundary")
                    header = False
                    if not first:
                        self.heroes.check(declarations, overrides)
            else:
                if len(body) % 8 != 6:
                    raise ValueError(f"unaligned live opcode {op:04X}")
                self.live[op, len(body)] += 1
                if first and op in READY:
                    ready.append(op)
                self.heroes.observe(op, body)
                self.event(op, body)
        if header:
            raise ValueError("missing compact scene boundary")
        if first and (tuple(ready) != READY or self.roster.keys() != set(SLOTS)):
            raise ValueError(
                "incomplete Solo opening or out-of-order readiness messages"
            )


def read_stream(path):
    # A stopped recorder keeps its short terminal chunk as .vgr.partial.
    # Read it as well and check every record boundary before comparison.
    _, chunks = resolve_vgr_files(path, include_partial=True)
    stream = Stream()
    for i, chunk in enumerate(chunks):
        records = read_all_records([chunk])
        if (
            not records
            or sum(10 + len(b) for _, _, _, b in records) != chunk.stat().st_size
        ):
            raise ValueError(f"incomplete VGR chunk {chunk.name}")
        stream.chunk(records, i == 0)
    return stream


def describe(keys):
    return ", ".join(sorted(keys)) or "none"


def report(reference, candidate):
    lines = [
        "# Solo Rise recording comparison",
        "",
        f"Reference {reference.last_time:.2f}s. Candidate {candidate.last_time:.2f}s.",
        "Counts describe distinct observations. Match length, visibility and decisions can change coverage.",
        "",
        "## Hero checkpoints",
        "",
        "Each recording uses its own live 03F3 declarations, 042B rows and 0430–0432 lifecycle events.",
        "The opening chunk has no hero checkpoint. Dead rows include both death phases.",
        "",
        "| Recording | Chunks checked | Heroes present / expected | Dead rows | Mismatches | First mismatch |",
        "|---|---|---|---|---|---|",
    ]
    for label, stream in (("Reference", reference), ("Candidate", candidate)):
        heroes = stream.heroes
        issues = ", ".join(f"{k} × {n}" for k, n in sorted(heroes.errors.items()))
        lines.append(
            f"| {label} | {heroes.chunks} | {heroes.present} / {heroes.chunks * len(SLOTS)} "
            f"| {heroes.dead} | {issues or 'none'} | {heroes.first_error or '—'} |"
        )
    for phase in ("checkpoint", "live"):
        expected, actual = getattr(reference, phase), getattr(candidate, phase)

        def shapes(delta):
            return describe(f"{op:04X}/{width}" for op, width in delta)

        common = expected.keys() & actual.keys()
        lines.extend(
            [
                "",
                f"## {phase.title()} opcode and body length",
                "",
                f"Shared {len(common)} of {len(expected)} reference shapes.",
                f"- Reference only — {shapes(expected.keys() - actual.keys())}",
                f"- Candidate only — {shapes(actual.keys() - expected.keys())}",
            ]
        )
    lines.extend(
        [
            "",
            "## Live hero events",
            "",
            "Keys include cast selectors, projectile types, cooldown keys, update modes, buff definitions and target roles.",
            "041E distinguishes operand sign, presentation word (hex), damage class and flags. Amounts and counts depend on gameplay.",
            "Actor IDs are local to a recording. The same hero on opposing teams has separate rows.",
            "",
            "| Slot | Hero | Shared / reference | Reference only | Candidate only |",
            "|---|---|---|---|---|",
        ]
    )
    for slot in SLOTS:
        template = reference.roster[slot][0]
        if candidate.roster[slot][0] != template:
            raise ValueError(f"mismatched hero at slot {slot}")
        name = HERO_TEMPLATE_NAMES.get(template, str(template))
        left, right = reference.events[slot].keys(), candidate.events[slot].keys()
        lines.append(
            f"| {slot} | {name} | {len(left & right)} / {len(left)} | {describe(left - right)} | {describe(right - left)} |"
        )
    observed = reference.damage_sequences()
    actual = candidate.damage_sequences()
    lines.extend(
        [
            "",
            "## Same-target damage order",
            "",
            "Each row counts ordered negative 041E operands from one hero to one target at one timestamp.",
            "Separate attacks can coincide. A zero may mean the attacks never landed together.",
            f"Shared {len(observed.keys() & actual.keys())} of {len(observed)} reference sequences. Candidate-only sequences {len(actual.keys() - observed.keys())}.",
            "",
            "| Slot | Hero | Word / class / flags | Reference | Candidate |",
            "|---|---|---|---|---|",
        ]
    )
    for (slot, sequence), count in sorted(observed.items()):
        template = reference.roster[slot][0]
        name = HERO_TEMPLATE_NAMES.get(template, str(template))
        order = " → ".join(f"{w:04X}/{s}/{f}" for w, s, f in sequence)
        lines.append(
            f"| {slot} | {name} | {order} | {count} | {actual[slot, sequence]} |"
        )
    missing = observed.keys() - actual.keys()
    if missing:
        lines.extend(
            [
                "",
                "## Timing of unmatched sequences",
                "",
                "The reference gap measures time since the preceding distinct record timestamp.",
                "The candidate span is the shortest interval with those consecutive hits on one target across timestamps.",
                "This diagnostic can include unrelated attacks and adds no matches to the table above.",
                "",
                "Income steps count intervening +0.3 gold records (041D, index 6, delta) "
                "when the reference has one such actor. They are independent of timestamps.",
                "",
                "| Slot | Word / class / flags | First reference time | Preceding gap | Candidate span | Candidate start and target | Income steps |",
                "|---|---|---|---|---|---|---|",
            ]
        )
        for slot, sequence in sorted(missing):
            group = next(
                key
                for key, hits in reference.damage.items()
                if key[0] == slot and tuple(hits) == sequence
            )
            first = group[2]
            counts = reference.damage_income.get(group, [])
            steps = "—"
            if len(reference.income) == 1 and len(counts) == len(sequence):
                steps = str(counts[-1] - counts[0])
            order = " → ".join(f"{w:04X}/{s}/{f}" for w, s, f in sequence)
            match = candidate.closest_spread(slot, sequence)
            span, start = "none", "—"
            if match is not None:
                duration, ts, target = match
                span = f"{duration * 1000:.1f} ms"
                start = f"{ts:.3f} s, actor {target}"
            lines.append(
                f"| {slot} | {order} | {first:.3f} s | {reference.batch_gaps[first] * 1000:.1f} ms | {span} | {start} | {steps} |"
            )
    if reference.chains.intervals:
        lines.extend(
            [
                "",
                "## Varya beam timing",
                "",
                "Complete live 961 → 962 → 962 → 963 groups must share a caster and target. "
                "Offsets measure the second 962 and the 963 from the initial 961. "
                "Only the caster's own +0.3 gold updates contribute to the income counts.",
                "",
                "| Recording | Groups | Most common offsets (ms) | Groups at those offsets | Income steps (refresh, impact) × groups |",
                "|---|---|---|---|---|",
            ]
        )
        for label, stream in (("Reference", reference), ("Candidate", candidate)):
            timing = stream.chains
            leaders = timing.intervals.most_common(2)
            pair, count = leaders[0] if leaders else (None, 0)
            if len(leaders) > 1 and leaders[1][1] == count:
                pair = "tie"
            counts = ", ".join(
                f"{key} × {value}" for key, value in timing.increments.most_common()
            )
            lines.append(
                f"| {label} | {timing.intervals.total()} | {pair or '—'} | {count} | {counts or '—'} |"
            )
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument(
        "--strict-checkpoints",
        action="store_true",
        help="fail if either recording lacks intermediate checkpoints or disagrees with its live hero stream",
    )
    args = parser.parse_args()
    reference = read_stream(args.reference)
    candidate = read_stream(args.candidate)
    result = report(reference, candidate)
    if args.output:
        args.output.write_text(result, encoding="utf-8")
    else:
        print(result, end="")
    if args.strict_checkpoints and not (
        reference.heroes.valid() and candidate.heroes.valid()
    ):
        raise SystemExit("Solo hero checkpoint validation failed")


if __name__ == "__main__":
    main()

"""Compare observed wire features for a single queue and ordered lineup."""

from collections import Counter
from dataclasses import dataclass, field
import hashlib
import json
from pathlib import Path
import struct

from hero_event_report import ARAL_SCENE, PREVIEW_BYTES, vgr_events
from verify_wire_contract import OP_HERO_SPAWN, OP_SCENE_SETTINGS, RISE_SOLO_MODE

OPCODE_BYTES = 2
PREVIEW_BODY = PREVIEW_BYTES - OPCODE_BYTES
HERO_SCENE_SLOT = 745
MATCH_SETTINGS = 0x03E9
VIEWER = struct.Struct(">I")
HEADER = struct.Struct(">HI")
SPAWN = struct.Struct(">IIII")
SCENES = {
    RISE_SOLO_MODE: "Rise",
    ARAL_SCENE: "ARAL",
    b"*GameMode_Aral_SoloBots*": "ARAL bots",
}
MIN_STABILITY_SAMPLES = 3

# Do not infer protocol constants from identity fields or partially visible
# player rows. The named decoder still handles their non-identity fields.
IDENTITY_PREFIX = {0x03ED: 64, 0x03EE: 160, 0x0479: 64}
SKIP_BYTE_SCAN = {0x03E8, 0x0459, 0x045A}


def previews(path):
    """Keep original frame widths. Only game messages after scene setup expose bodies."""
    with path.open(encoding="utf-8") as source:
        next(source, None)
        expected = 0
        started = False
        for line in source:
            row = json.loads(line)
            if row["dir"] != "S->C":
                continue
            op, size = row["op"], row["sz"]
            if row["i"] != expected or not 0 <= op <= 65535 or size < OPCODE_BYTES:
                raise ValueError(f"invalid frame or sequence at {expected}")
            expected += 1
            started |= op == OP_SCENE_SETTINGS
            body = b""
            if started or op == MATCH_SETTINGS:
                frame = bytes.fromhex(row["dec"])
                if (
                    len(frame) != min(size, PREVIEW_BYTES)
                    or int.from_bytes(frame[:OPCODE_BYTES], "big") != op
                ):
                    raise ValueError(f"invalid frame preview at {row['i']}")
                body = frame[OPCODE_BYTES:]
                if not started:
                    body = body[: VIEWER.size]
            yield op, size, body


def replay(path):
    for op, body in vgr_events(path, include_partial=True):
        yield op, len(body) + OPCODE_BYTES, body


@dataclass
class Pattern:
    """Bits that changed across occurrences of one opcode and wire width."""

    example: int
    changes: int = 0
    count: int = 1

    def observe(self, value):
        self.changes |= self.example ^ value
        self.count += 1


@dataclass
class Profile:
    scene: str = ""
    viewer: int | None = None
    slots: dict = field(default_factory=dict)
    records: int = 0
    truncated: int = 0
    digest: str = ""
    patterns: dict = field(default_factory=dict)
    shapes: Counter = field(default_factory=Counter)
    transitions: Counter = field(default_factory=Counter)
    prelude: Counter = field(default_factory=Counter)
    fields: dict = field(default_factory=dict)
    heroes: dict = field(default_factory=dict)

    @property
    def roster(self):
        return tuple(self.slots[k] for k in sorted(self.slots))

    def inspect(
        self, records, *, preview, short, fields, heroes, codec=None, layout_only=False
    ):
        digest = hashlib.sha256()
        events = []
        previous = None
        viewer_actor = None
        for op, size, body in records:
            self.records += 1
            digest.update(HEADER.pack(op, size))
            if op == MATCH_SETTINGS:
                current = VIEWER.unpack_from(body)[0]
                if viewer_actor is not None and viewer_actor != current:
                    raise ValueError("receiving actor changed")
                viewer_actor = current
            if op == OP_SCENE_SETTINGS:
                name = SCENES.get(body[:64].rstrip(b"\0"))
                if not name or (self.scene and self.scene != name):
                    raise ValueError("unknown or mixed queue")
                self.scene = name
                previous = None
            if not self.scene:
                self.prelude[f"{op:04X}", str(size)] += 1
                continue
            if op == OP_HERO_SPAWN:
                template, _, actor, team = SPAWN.unpack_from(body)
                identity = (template & 0xFFFF, team)
                slot = actor - 1500 + 16 if preview else body[HERO_SCENE_SLOT]
                if viewer_actor == actor:
                    self.viewer = slot
                if (
                    team not in (1, 2)
                    or self.slots.setdefault(slot, identity) != identity
                ):
                    raise ValueError("scene slot changed team or template")
            digest.update(body)
            if codec is not None:
                codec.push(self.records - 1, op, size, body)
            if len(body) + OPCODE_BYTES < size:
                self.truncated += 1
            self.shapes[f"{op:04X}", str(size)] += 1
            if layout_only:
                continue
            events.append((op, body))
            if previous is not None:
                self.transitions[previous, op] += 1
            previous = op
            if op in SKIP_BYTE_SCAN:
                continue
            # Compare only bytes visible on both sides. Never zero-pad missing tails.
            value = int.from_bytes(body[:PREVIEW_BODY] if short else body, "little")
            key = op, size
            pattern = self.patterns.get(key)
            if pattern is None:
                self.patterns[key] = Pattern(value)
            else:
                pattern.observe(value)
        self.digest = digest.hexdigest()
        if not self.scene or not self.slots or self.viewer is None:
            raise ValueError("missing scene, roster or receiving seat")
        if layout_only:
            return self
        # Read the real local seat assignment above, then limit both decoders
        # to the same visible prefix. In particular, full VGR declarations
        # can otherwise leak extra item handles into the hero comparison.
        self.fields = fields(events, aral=short)
        visible = (
            ((op, body[:PREVIEW_BODY]) for op, body in events) if short else events
        )
        self.heroes = heroes(visible, aral=short)
        return self


def read_profile(
    path: Path, *, preview=False, short=False, codec=None, layout_only=False
):
    import protocol_parity_fields
    import protocol_parity_heroes

    return Profile().inspect(
        previews(path) if preview else replay(path),
        preview=preview,
        short=short or preview,
        fields=protocol_parity_fields.collect,
        heroes=protocol_parity_heroes.collect,
        codec=codec,
        layout_only=layout_only,
    )


def offsets(left, right, width):
    """Return body offsets only. Stable samples may still contain dynamic values."""
    if min(left.count, right.count) < MIN_STABILITY_SAMPLES:
        return
    different = left.example ^ right.example
    changes = {}
    for offset in range(width):
        mask = 0xFF << (offset * 8)
        a, b = bool(left.changes & mask), bool(right.changes & mask)
        if a != b:
            label = "variable only in reference" if a else "variable only locally"
        elif not a and different & mask:
            label = "different constants"
        else:
            continue
        changes.setdefault(label, []).append(offset)
    yield from changes.items()


def compare(left, right):
    """Support differences are observations, not an assertion of causal mismatches."""
    if (
        left.scene != right.scene
        or left.slots != right.slots
        or left.viewer != right.viewer
    ):
        raise ValueError("different queue, receiver or ordered roster")
    for family in ("prelude", "shapes", "fields", "heroes", "transitions"):
        ref, local = getattr(left, family), getattr(right, family)
        for key in sorted(ref.keys() | local.keys()):
            a, b = ref.get(key, 0), local.get(key, 0)
            if family == "transitions":
                key = tuple(f"{op:04X}" for op in key)
            status = "both" if a and b else "reference only" if a else "local only"
            yield family, status, key, a, b
    for op, size in sorted(left.patterns.keys() & right.patterns.keys()):
        ref, local = left.patterns[op, size], right.patterns[op, size]
        width = size - OPCODE_BYTES
        if left.truncated:
            width = min(width, PREVIEW_BODY)
        for label, positions in offsets(ref, local, width):
            for offset in positions:
                if offset < IDENTITY_PREFIX.get(op, 0):
                    continue
                yield (
                    "bytes",
                    label,
                    (f"{op:04X}", str(size), str(offset)),
                    ref.count,
                    local.count,
                )

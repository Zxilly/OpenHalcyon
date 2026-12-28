#!/usr/bin/env python3
"""Compare the actors held in the 4.13.0 client's memory with server authority.

The runner injects ``scripts/frida/vg_oracle_agent.js`` into Vainglory.exe,
records every message as JSONL and then compares the recorded actors with an
OpenHalcyon VGR recording or a JSONL state dump. ``--trace`` compares an
existing recording without a client. For offline replay runs set
HALCYON_ORACLE_STATE_JSONL (optionally include {room} for batches) and
HALCYON_ORACLE_STATE_STRIDE (default 4 ticks). Use --compare-snapshots
--server-state-jsonl SERVER --client-state-jsonl TRACE --strict to check
nearest samples. TRACE can also be a second replay state dump. Replace
--client-state-jsonl TRACE with --compare-vgr PATH to sample the VGR hero
model. Unknown buff definitions and moving VGR positions are unverified.
Strict mode fails on violations, unmatched server samples or missing actors.

Exit status: 0 passed, 1 a check failed, 2 the run could not be performed.
"""

from __future__ import annotations

import argparse
import bisect
import hashlib
import json
import math
import re
import struct
import sys
import time
from collections import Counter, defaultdict
from dataclasses import asdict, dataclass, field, replace
from enum import Enum, IntEnum
from pathlib import Path
from typing import Dict, FrozenSet, Iterable, List, NamedTuple, Optional, Sequence, TextIO, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))
import verify_wire_contract as wire  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parent.parent
AGENT_PATH = Path(__file__).resolve().parent / "frida" / "vg_oracle_agent.js"
UNITS_PATH = REPO_ROOT / "crates" / "data" / "assets" / "extra" / "units_full.json"
BUFF_FLAGS_PATH = REPO_ROOT / "crates" / "protocol" / "src" / "packets" / "combat" / "buff_flags.rs"
DEFAULT_CLIENT = Path(
    r"E:\Project\CS_Project\2026\vg\windows-4.13.0\localhost\Vainglory\Vainglory.exe"
)
DEFAULT_OUTPUT = Path("artifacts/frida_oracle_run.jsonl")
DEFAULT_INTERVAL_MS = 250

# --- Client build -----------------------------------------------------------

CLIENT_SHA256 = "659f9eed557a426db57554d2a768efe34ba9fe02ba1085d77db64390b0d92642"
CLIENT_SIZE = 29_545_984
CLIENT_IMAGE_BASE = 0x0040_0000
PE_MACHINE_I386 = 0x014C
PE32_MAGIC = 0x010B


class ClientRva(IntEnum):
    """Functions and globals the agent touches. Must match ``Rva`` in the agent."""

    DispatchWireMessage = 0x000CFEC0
    GameActionQueueDispatch = 0x0052C240
    FindActor = 0x00457970
    GetEntitiesByType = 0x00D2AC50
    ActorTypeId = 0x01A6EE20
    ActionHeroSpawnExecute = 0x0054E170
    ActionImpactHealthExecute = 0x0054E970
    ActionModifyActorResourceExecute = 0x0054F210
    ActionModifyActorAttributeExecute = 0x0054F1D0
    ActionActorRespawnExecute = 0x0054C950
    ActionLevelUpExecute = 0x0054F120
    ActionCancelBuffExecute = 0x0054CF40
    ActionTimeoutBuffExecute = 0x00550F80
    ActionActorDieExecute = 0x0054C8F0
    ActionActorDeadExecute = 0x0054C8B0
    ActionStopActorExecute = 0x00550CF0
    ActionMoveToCorrectionExecute = 0x0054FAD0


DATA_RVAS = frozenset({ClientRva.ActorTypeId})


class ClientBuildError(ValueError):
    """The executable is not the build the addresses were taken from."""


class PeSection(NamedTuple):
    name: str
    virtual_address: int
    virtual_size: int

    def contains(self, rva: int) -> bool:
        return self.virtual_address <= rva < self.virtual_address + self.virtual_size


@dataclass(frozen=True)
class PeImage:
    machine: int
    image_base: int
    sections: Tuple[PeSection, ...]


def parse_pe(raw: bytes) -> PeImage:
    try:
        if raw[:2] != b"MZ":
            raise ClientBuildError("not a PE file: missing MZ signature")
        pe_offset = struct.unpack_from("<I", raw, 0x3C)[0]
        if raw[pe_offset:pe_offset + 4] != b"PE\0\0":
            raise ClientBuildError("not a PE file: missing PE signature")
        machine, section_count = struct.unpack_from("<HH", raw, pe_offset + 4)
        optional_size = struct.unpack_from("<H", raw, pe_offset + 20)[0]
        optional = pe_offset + 24
        if struct.unpack_from("<H", raw, optional)[0] != PE32_MAGIC:
            raise ClientBuildError("expected a 32-bit PE32 image")
        image_base = struct.unpack_from("<I", raw, optional + 28)[0]
        sections = []
        for index in range(section_count):
            at = optional + optional_size + index * 40
            name, size, address = struct.unpack_from("<8sII", raw, at)
            sections.append(PeSection(name.rstrip(b"\0").decode("ascii", "replace"), address, size))
    except struct.error as error:
        raise ClientBuildError(f"truncated PE headers: {error}") from error
    return PeImage(machine, image_base, tuple(sections))


def validate_layout(image: PeImage) -> None:
    if image.machine != PE_MACHINE_I386:
        raise ClientBuildError(f"machine 0x{image.machine:04X}, expected 0x{PE_MACHINE_I386:04X}")
    if image.image_base != CLIENT_IMAGE_BASE:
        raise ClientBuildError(
            f"image base 0x{image.image_base:08X}, expected 0x{CLIENT_IMAGE_BASE:08X}"
        )
    for rva in ClientRva:
        expected = ".data" if rva in DATA_RVAS else ".text"
        if not any(s.name == expected and s.contains(rva) for s in image.sections):
            raise ClientBuildError(f"{rva.name} (0x{rva:08X}) is outside {expected}")


def verify_client(path: Path) -> str:
    """Return the SHA-256 of a supported client, or raise ``ClientBuildError``."""
    if not path.is_file():
        raise ClientBuildError(f"client not found: {path}")
    raw = path.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    if digest != CLIENT_SHA256:
        raise ClientBuildError(
            f"{path} has SHA-256 {digest} ({len(raw)} bytes), "
            f"expected {CLIENT_SHA256} ({CLIENT_SIZE} bytes)"
        )
    validate_layout(parse_pe(raw))
    return digest


# --- Agent messages ---------------------------------------------------------


class TraceKind(str, Enum):
    SNAPSHOT = "snapshot"
    RX_ERROR = "rx_error"
    ANCHOR = "anchor"
    COUNTERS = "counters"
    AGENT_ERROR = "agent_error"
    BUFF_DIAGNOSTIC = "buff_diagnostic"


class Position(NamedTuple):
    x: float
    y: float
    z: float


@dataclass(frozen=True)
class ClientActor:
    actor_id: Optional[int]
    pos: Position
    hp: Optional[float]
    max_hp: Optional[float]
    energy: Optional[float]
    max_energy: Optional[float]
    barrier: Optional[float]
    fortified: Optional[float]
    gold: Optional[float]
    level: Optional[int]
    active_buffs: FrozenSet[int]
    buffs_truncated: bool = False
    template_id: Optional[int | str] = None
    buff_defs: Optional[FrozenSet[int]] = None

    @classmethod
    def from_row(cls, row: dict, *, allow_template_only: bool = False) -> "ClientActor":
        def number(name: str) -> Optional[float]:
            value = row.get(name)
            return None if value is None else float(value)

        pos = row["pos"] if "pos" in row else (row["x"], 0, row["z"])
        actor_id = row.get("entity_id", row.get("actor_id"))
        if actor_id is None and not (allow_template_only and row.get("template_id") is not None):
            raise ValueError("missing actor ID")
        definitions = row.get("buff_defs")
        if definitions is None and row.get("active_buffs") == []:
            definitions = []
        return cls(
            actor_id=None if actor_id is None else int(actor_id),
            pos=Position(*(math.nan if v is None else float(v) for v in pos)),
            hp=number("hp"),
            max_hp=number("max_hp"),
            energy=number("energy"),
            max_energy=number("max_energy"),
            barrier=number("barrier"),
            fortified=number("fortified"),
            gold=number("gold"),
            level=row.get("level"),
            active_buffs=frozenset(int(v) for v in row.get("active_buffs", ())),
            buffs_truncated=bool(row.get("buffs_truncated", False)),
            template_id=row.get("template_id"),
            buff_defs=None if definitions is None else frozenset(int(v) for v in definitions),
        )


@dataclass(frozen=True)
class ClientSnapshot:
    trigger: str
    op: int
    ts_ms: float
    actors: Tuple[ClientActor, ...]


@dataclass(frozen=True)
class RxError:
    """A packet DispatchWireMessage rejected: undecodable, truncated or unhandled."""

    seq: int
    ts_ms: float
    opcode: Optional[int]
    length: int
    hex_head: str

    def describe(self) -> str:
        opcode = "none" if self.opcode is None else f"0x{self.opcode:04X}"
        return f"seq={self.seq} opcode={opcode} len={self.length} head={self.hex_head}"


class ClientAnchor(NamedTuple):
    opcode: int
    actor_id: int
    ts_ms: float


@dataclass
class ClientTrace:
    snapshots: List[ClientSnapshot] = field(default_factory=list)
    rx_errors: List[RxError] = field(default_factory=list)
    anchors: List[ClientAnchor] = field(default_factory=list)
    agent_errors: List[str] = field(default_factory=list)
    opcode_counts: Dict[int, int] = field(default_factory=dict)
    rx_total: Optional[int] = None

    def ingest(self, message: dict) -> TraceKind:
        """Add one agent message. Raises ValueError if it does not fit the schema."""
        try:
            kind = TraceKind(message["type"])
            if kind is TraceKind.SNAPSHOT:
                self.snapshots.append(ClientSnapshot(
                    trigger=str(message["trigger"]),
                    op=int(message["op"]),
                    ts_ms=float(message["ts"]),
                    actors=tuple(ClientActor.from_row(row) for row in message["actors"]),
                ))
            elif kind is TraceKind.RX_ERROR:
                opcode = message["opcode"]
                self.rx_errors.append(RxError(
                    seq=int(message["seq"]),
                    ts_ms=float(message["ts"]),
                    opcode=None if opcode is None else int(opcode),
                    length=int(message["len"]),
                    hex_head=str(message["hex_head"]),
                ))
            elif kind is TraceKind.ANCHOR:
                self.anchors.append(ClientAnchor(
                    int(message["op"]), int(message["actor_id"]), float(message["ts"])
                ))
            elif kind is TraceKind.COUNTERS:
                self.rx_total = int(message["rx_total"])
                self.opcode_counts = {
                    int(op): int(count) for op, count in message["opcode_counts"].items()
                }
            elif kind is TraceKind.AGENT_ERROR:
                self.agent_errors.append(f"{message['context']}: {message['message']}")
            return kind
        except (KeyError, TypeError, AttributeError) as error:
            raise ValueError(f"malformed agent message: {error!r}") from error


def load_trace(path: Path) -> ClientTrace:
    trace = ClientTrace()
    with path.open(encoding="utf-8") as lines:
        for number, line in enumerate(lines, 1):
            if not line.strip():
                continue
            try:
                trace.ingest(json.loads(line))
            except ValueError as error:
                raise ValueError(f"{path}:{number}: {error}") from error
    return trace


# --- Authoritative state ----------------------------------------------------


class LifeState(IntEnum):
    """Native actor lifecycle state machine ([actor + 0x88])."""

    ALIVE = 1
    DYING = 3
    DEAD = 4


class StatLayers(NamedTuple):
    """One stat as StatsBlock stores it. Field order is the wire layer index."""

    base: float
    flat: float = 0.0
    amp: float = 0.0
    pct: float = 0.0

    def total(self) -> float:
        return (self.amp + 1.0) * (self.base + self.flat * (self.pct + 1.0))

    def modify(
        self, current: Optional[float], value: float, layer: int, set_mode: int
    ) -> Tuple[Optional[float], Optional[float], Optional["StatLayers"]]:
        """Apply ``0x041C`` (``StatsBlock::AddAttribute`` / ``SetAttribute``).

        On ``set_mode == 0`` with ``value > 0``: scales ``current`` proportionally
        by ``delta_max / old_max`` when ``current > 0`` and ``old_max > 0``.
        On ``value <= 0`` or ``set_mode != 0``: never subtracts from ``current``,
        only clamps ``current`` into ``[0, new_max]``.
        """
        if layer >= len(self):
            return current, None, None
        before = self.total()
        values = list(self)
        if set_mode:
            values[layer] = value
            updated = StatLayers(*values)
            maximum = updated.total()
            if current is not None:
                current = min(max(current, 0.0), maximum)
            return current, maximum, updated
        values[layer] += value
        updated = StatLayers(*values)
        maximum = updated.total()
        if value > 0.0:
            gained = (self.base + self.flat) * value if layer == 2 else (1.0 + self.amp) * value
            if current is not None and current > 0.0 and before > 0.0:
                current = current + current * (gained / before)
        if current is not None:
            current = min(max(current, 0.0), maximum)
        return current, maximum, updated


class PersistentBuff(NamedTuple):
    instance: int
    definition: int
    source: int
    extended: bool = False


class TimedGrant(NamedTuple):
    instance: int
    definition: int
    expires: float
    source: int = 0
    refreshed_at: Optional[float] = None


class BuffStacks(NamedTuple):
    """Stacks of one held buff. ``None`` means not known."""

    count: Optional[int] = None
    # From 0x0442 ModifyBuffMaxStacks.
    limit: Optional[int] = None

    def write(self, count: Optional[int]) -> "BuffStacks":
        # The native setter (0xc67518) clamps every write to the stored limit.
        if count is not None and self.limit is not None:
            count = min(count, self.limit)
        return self._replace(count=count)


class Talent(NamedTuple):
    selection: int
    level: int
    # 0x0483 InvalidateTalent clears this and leaves the talent equipped.
    enabled: bool = True


@dataclass(frozen=True)
class ActorState:
    """One actor as the server's packets define it. ``None`` means not known."""

    actor_id: int
    position: Optional[Position]
    hp: Optional[float]
    max_hp: Optional[float]
    energy: Optional[float]
    max_energy: Optional[float]
    # What the two maximums are made of, when the source says so.
    hp_layers: Optional[StatLayers] = None
    energy_layers: Optional[StatLayers] = None
    barrier: Optional[float] = 0.0
    fortified: Optional[float] = 0.0
    gold: Optional[float] = None
    level: Optional[int] = None
    alive: bool = True
    # When the actor last came to rest; None while it is moving.
    settled_at: Optional[float] = None
    persistent_buffs: Tuple[PersistentBuff, ...] = ()
    # False when the source says nothing about buffs.
    buffs_known: bool = True
    template: Optional[int] = None
    timed_grants: Tuple[TimedGrant, ...] = ()
    life: LifeState = LifeState.ALIVE
    dashing: bool = False
    alt_hp_layers: Optional[StatLayers] = None
    alt_hp: Optional[float] = None
    max_alt_hp: Optional[float] = None
    rebooting: bool = False
    team: Optional[int] = None
    visible_to_viewer: bool = True
    # Last 0x0401 FaceDir the client applied. Movement also turns an actor.
    facing: Optional[Position] = None
    talent: Optional[Talent] = None


class LevelGrowth(NamedTuple):
    hp: float
    energy: float


def load_level_growth(path: Path = UNITS_PATH) -> Dict[int, LevelGrowth]:
    if not path.is_file():
        return {}
    document = json.loads(path.read_text(encoding="utf-8"))
    rows = document.values() if isinstance(document, dict) else document
    return {
        int(row["entity_type_id"]): LevelGrowth(
            float(row["hp_per_level"]), float(row.get("energy_per_level") or 0.0)
        )
        for row in rows
        if isinstance(row, dict) and row.get("is_hero") and row.get("hp_per_level") is not None
        and row.get("entity_type_id") is not None
    }


NATIVE_FLAG_CLIENT_EXPIRES_ON_TIMEOUT = 0x01
NATIVE_FLAG_SURVIVES_DEATH = 0x02
NATIVE_FLAG_HITS_UNTARGETABLE = 0x04
NATIVE_FLAG_ENDS_ON_ZERO_STACKS = 0x08


def load_native_buff_flags(path: Path = BUFF_FLAGS_PATH) -> Optional[Tuple[int, ...]]:
    """Load the packed ``NATIVE_BUFF_FLAGS`` table from ``buff_flags.rs``."""
    try:
        source = path.read_text(encoding="utf-8")
    except OSError:
        return None
    match = re.search(r"\bNATIVE_BUFF_FLAGS\s*:[^=]*=\s*\[([^\]]*)\]", source)
    if not match:
        raise ValueError(f"no NATIVE_BUFF_FLAGS in {path}")
    return tuple(int(value, 0) for value in re.findall(r"0x[\da-fA-F]+", match.group(1)))


NATIVE_BUFF_FLAGS = load_native_buff_flags()


def native_buff_flags(definition: int) -> Optional[int]:
    if NATIVE_BUFF_FLAGS is None or not 0 <= definition < len(NATIVE_BUFF_FLAGS):
        return None
    return NATIVE_BUFF_FLAGS[definition]


def buff_client_expires_on_timeout(definition: int) -> bool:
    """Whether ``0x0446`` removes this definition on timeout (``f24`` + Withdraw bit 9)."""
    if definition == WITHDRAW_BUFF_DEF:
        return False
    flags = native_buff_flags(definition)
    if flags is None:
        return True
    return bool(flags & NATIVE_FLAG_CLIENT_EXPIRES_ON_TIMEOUT)


def buff_native_survives_death(definition: int) -> bool:
    """Whether ``buff_flags.rs`` marks this definition as surviving death (``f2c``)."""
    flags = native_buff_flags(definition)
    if flags is None:
        # Unknown extensions outside the native table need an explicit end when the
        # table is available; standalone copies fall back to wire.BUFF_DEFS_CLEARED_BY_DEATH.
        return True if NATIVE_BUFF_FLAGS is not None else definition not in wire.BUFF_DEFS_CLEARED_BY_DEATH
    return bool(flags & NATIVE_FLAG_SURVIVES_DEATH)


def buff_ends_on_zero_stacks(definition: int) -> bool:
    """Whether ``0xc67218`` ends this definition when its stacks reach zero (``f2e``)."""
    flags = native_buff_flags(definition)
    if flags is None:
        # Unknown extensions outside the native table need an explicit end when the
        # table is available; standalone copies fall back to Caine's ammunition.
        return False if NATIVE_BUFF_FLAGS is not None else definition in CAINE_AMMO_DEFS
    return bool(flags & NATIVE_FLAG_ENDS_ON_ZERO_STACKS)


class ResourceIndex(IntEnum):
    HP = 0
    ALT_HP = 1
    ENERGY = 2
    ALT_ENERGY = 3
    BARRIER = 4
    FORTIFIED = 5
    GOLD = 6


class AttributeIndex(IntEnum):
    MAX_HP = 0
    MAX_ENERGY = 2
    MAX_ALT_HP = 44


class HeroSpawnOffset(IntEnum):
    """Body offsets, after the opcode."""

    TEMPLATE = 0
    ACTOR = 8
    TEAM = 12
    POSITION = 18
    HP = 42
    ALT_HP = 58
    ENERGY = 122
    GOLD = 286
    LEVEL = 294
    DEATH_STATE = 330
    BARRIER = 338
    FORTIFIED = 346
    SLOT = 745


HERO_SPAWN_MIN_BYTES = 350
MATCH_SETTINGS_MODE_OFFSET = 32
MATCH_SETTINGS_MODE_END = 100
ARAL_CASUAL_MODE = b"*GameMode_Aral_Casual*"
OP_ACTOR_UNDEAD = 0x042F
OP_MODIFY_BUFF_MAX_STACKS = 0x0442
OP_MODIFY_BUFF_STACK = 0x0443
OP_DECREMENT_BUFF_STACK = 0x0447
OP_EQUIP_TALENT = 0x0481
OP_UNEQUIP_TALENT = 0x0482
OP_INVALIDATE_TALENT = 0x0483
NO_TALENT = 0xFF
MAX_HERO_LEVEL = 12
TELEPORT_RESPAWN_APPROACH = 1
IMPACT_FORTIFIED_SHARE = 0.5
TIMEOUT_SLACK_SECONDS = 0.1
WITHDRAW_BUFF_DEF = 25
REBOOTING_BUFF_DEF = 683
REBOOT_COOLDOWN_DEF = 684
F32_ACTOR = struct.Struct(">I3f")
ACTOR_INSTANCE = struct.Struct(">II")
# actor, source, value, index, layer, set_mode
MODIFY_ATTRIBUTE = struct.Struct(">IIfBBB")
# actor, viewer_index, state, mask0, mask1
MODIFY_VISIBILITY = struct.Struct(">IBBBB")

# Persistent grants the client folds into an existing controller, as modelled by
# WireClientModel in crates/game/src/transport/sync_equivalence_tests.rs.
COMPACT_INCREMENT_DEFS = frozenset({1371, 935})
CAINE_AMMO_DEFS = frozenset({1203, 1204})
BARON_TUBES_DEF = 586
REAPPLY_REPLACE_DEFS = frozenset({1164, 857, 876, 877})
AMBIENT_GOLD_STACKS_DEF = 45
REAPPLY_REFRESH_DEFS = frozenset({
    AMBIENT_GOLD_STACKS_DEF, 55, 121, 253, 254, 255, 62, 826, 747, 601, 602, 604,
})
# River aura checker and river lockout, granted by the map.
MAP_DEFS_KEPT_BY_DEATH = frozenset({186, 187})
SKYE_TARGET_LOCK_DEF = 602
SKYE_HARD_LOCK_DEF = 603


class ActorTimeline:
    """The states one actor went through, ordered by time."""

    def __init__(self) -> None:
        self.times: List[float] = []
        self.states: List[ActorState] = []

    def append(self, at: float, state: ActorState) -> None:
        self.times.append(at)
        self.states.append(state)

    def in_effect(self, start: float, end: float) -> List[ActorState]:
        """The state holding at ``start`` and every later one up to ``end``."""
        first = max(bisect.bisect_right(self.times, start) - 1, 0)
        return self.states[first:bisect.bisect_right(self.times, end)]

    def sampled(self, start: float, end: float) -> List[ActorState]:
        """Only the states recorded between ``start`` and ``end``."""
        return self.states[bisect.bisect_left(self.times, start):bisect.bisect_right(self.times, end)]


class ServerAnchor(NamedTuple):
    opcode: int
    actor_id: int
    at: float


class Authority:
    """Server truth over time, whichever source it came from."""

    def __init__(self) -> None:
        self.timelines: Dict[int, ActorTimeline] = defaultdict(ActorTimeline)
        self.timed_buffs: Dict[int, set] = defaultdict(set)
        self.anchors: List[ServerAnchor] = []
        # A state dump holds samples. A packet stream defines every moment.
        self.is_sampled = False


class WireHeroModel(Authority):
    """Heroes as a faithful client would hold them after each server packet.

    A Python port of the hero part of ``WireClientModel``. Level-ups also grow
    the maximum pools from the client's unit table, because the packet carries
    only the number of levels.
    """

    def __init__(self, growth: Optional[Dict[int, LevelGrowth]] = None) -> None:
        super().__init__()
        self.growth = load_level_growth() if growth is None else growth
        self.heroes: Dict[int, ActorState] = {}
        self.last_record_time = 0.0
        self.slots: Dict[int, int] = {}
        self.local_actor: Optional[int] = None
        self.viewer_team: Optional[int] = None
        self.fog_masked: bool = False
        self._visibility_seen: set = set()
        # (actor, instance) -> stacks. Only entries of held buffs are meaningful.
        self.buff_stacks: Dict[Tuple[int, int], BuffStacks] = {}
        self._handlers = {
            wire.OP_MATCH_SETTINGS: self._match_settings,
            wire.OP_HERO_SPAWN: self._hero_spawn,
            wire.OP_MOVE_TO: self._move_by_slot,
            wire.OP_SRV_MOVE: self._move_by_slot,
            wire.OP_MOVE_AND_FACE: self._move_actor,
            wire.OP_AUTO_MOVE: self._auto_move,
            wire.OP_ORBIT_START: self._attach_to_actor,
            wire.OP_ORBIT_END: self._detach_from_actor,
            wire.OP_STOP_ACTOR: self._stop,
            wire.OP_TELEPORT_TO: self._teleport,
            wire.OP_MOVE_CORR: self._correct_position,
            wire.OP_MOD_VIS: self._modify_visibility,
            wire.OP_MOD_ATTR: self._modify_attribute,
            wire.OP_MOD_RES: self._modify_resource,
            wire.OP_HEALTH_IMPACT: self._health_impact,
            OP_ACTOR_UNDEAD: self._undead,
            wire.OP_ACTOR_DEATH: self._death,
            wire.OP_ACTOR_DEAD: self._dead,
            wire.OP_ACTOR_RESPAWN: self._respawn,
            wire.OP_LEVEL_UP: self._level_up,
            wire.OP_APPLY_BUFF_COMPACT: self._compact_buff,
            wire.OP_APPLY_BUFF_EXTENDED: self._extended_buff,
            wire.OP_MOD_BUFF_DURATION: self._modify_buff_duration,
            wire.OP_CANCEL_BUFF: self._cancel_buff,
            wire.OP_TIMEOUT_BUFF: self._timeout_buff,
            OP_MODIFY_BUFF_STACK: self._modify_buff_stack,
            OP_MODIFY_BUFF_MAX_STACKS: self._modify_buff_max_stacks,
            OP_DECREMENT_BUFF_STACK: self._decrement_buff_stack,
            wire.OP_FACE_DIR: self._face_direction,
            OP_EQUIP_TALENT: self._equip_talent,
            OP_UNEQUIP_TALENT: self._unequip_talent,
            OP_INVALIDATE_TALENT: self._invalidate_talent,
        }

    def apply(self, at: float, opcode: int, body: bytes) -> None:
        self.last_record_time = at
        handler = self._handlers.get(opcode)
        if handler is None:
            return
        try:
            handler(at, body)
        except (struct.error, IndexError) as error:
            raise ValueError(f"truncated 0x{opcode:04X} at {at:.3f}s: {error}") from error

    def is_keyframe_repeat(self, opcode: int, body: bytes) -> bool:
        """Whether a record at a chunk's opening tick only restates a known hero.

        Every chunk after the first repeats HeroSpawn. OpenHalcyon follows it with
        absolute attribute writes. A connected client receives neither.
        """
        if opcode == wire.OP_HERO_SPAWN:
            offset = HeroSpawnOffset.ACTOR
        elif opcode == wire.OP_MOD_ATTR and MODIFY_ATTRIBUTE.unpack_from(body)[-1]:
            offset = 0
        else:
            return False
        return struct.unpack_from(">I", body, offset)[0] in self.heroes

    def _commit(self, at: float, state: ActorState) -> None:
        if self.heroes.get(state.actor_id) != state:
            self.heroes[state.actor_id] = state
            self.timelines[state.actor_id].append(at, state)

    # Placement and movement

    def _match_settings(self, _at: float, body: bytes) -> None:
        if len(body) < 4:
            return
        self.local_actor = struct.unpack_from(">I", body, 0)[0]
        if len(body) >= MATCH_SETTINGS_MODE_OFFSET:
            mode = body[MATCH_SETTINGS_MODE_OFFSET:MATCH_SETTINGS_MODE_END].split(b"\0", 1)[0]
            if mode == ARAL_CASUAL_MODE:
                self.fog_masked = True
        local = self.heroes.get(self.local_actor)
        if local is not None and local.team is not None:
            self.viewer_team = local.team

    def _hero_spawn(self, at: float, body: bytes) -> None:
        if len(body) < HERO_SPAWN_MIN_BYTES:
            raise struct.error(f"{len(body)}-byte HeroSpawn")

        def number(offset: int) -> float:
            return struct.unpack_from(">f", body, offset)[0]

        def pool(offset: int) -> Tuple[float, StatLayers]:
            current, base, flat, amp = struct.unpack_from(">4f", body, offset)
            return current, StatLayers(base, flat, amp)

        actor = struct.unpack_from(">I", body, HeroSpawnOffset.ACTOR)[0]
        team = struct.unpack_from(">I", body, HeroSpawnOffset.TEAM)[0]
        hp, hp_layers = pool(HeroSpawnOffset.HP)
        alt_hp, alt_hp_layers = pool(HeroSpawnOffset.ALT_HP)
        max_alt_hp = alt_hp_layers.total()
        energy, energy_layers = pool(HeroSpawnOffset.ENERGY)
        known = self.heroes.get(actor)
        if known is None:
            self.anchors.append(ServerAnchor(wire.OP_HERO_SPAWN, actor, at))
        if len(body) > HeroSpawnOffset.SLOT:
            self.slots[body[HeroSpawnOffset.SLOT]] = actor
        if actor == self.local_actor and team:
            self.viewer_team = team
            if self.fog_masked:
                for other_id, other in list(self.heroes.items()):
                    if (
                        other.team is not None
                        and other.team != team
                        and other_id not in self._visibility_seen
                        and other.visible_to_viewer
                    ):
                        self._commit(at, replace(other, visible_to_viewer=False, settled_at=None))
        death_state = struct.unpack_from(">I", body, HeroSpawnOffset.DEATH_STATE)[0]
        life = LifeState.ALIVE if death_state == 0 else LifeState.DYING
        if known is not None:
            visible = known.visible_to_viewer
        elif self.fog_masked and self.viewer_team is not None and team != self.viewer_team:
            visible = False
        else:
            visible = True
        self._commit(at, ActorState(
            actor_id=actor,
            template=struct.unpack_from(">I", body, HeroSpawnOffset.TEMPLATE)[0],
            position=Position(*struct.unpack_from(">3f", body, HeroSpawnOffset.POSITION)),
            hp=hp,
            max_hp=hp_layers.total(),
            energy=energy,
            max_energy=energy_layers.total(),
            hp_layers=hp_layers,
            energy_layers=energy_layers,
            barrier=number(HeroSpawnOffset.BARRIER),
            fortified=number(HeroSpawnOffset.FORTIFIED),
            gold=number(HeroSpawnOffset.GOLD),
            level=round(number(HeroSpawnOffset.LEVEL)),
            alive=life is LifeState.ALIVE,
            life=life,
            dashing=False if known is None else known.dashing,
            alt_hp_layers=alt_hp_layers,
            alt_hp=alt_hp if alt_hp > 0.0 else max_alt_hp,
            max_alt_hp=max_alt_hp,
            rebooting=False if known is None else known.rebooting,
            team=team,
            visible_to_viewer=visible,
            # A repeated declaration does not end movement or remove buffs.
            settled_at=(at if visible else None) if known is None else known.settled_at,
            persistent_buffs=() if known is None else known.persistent_buffs,
            timed_grants=() if known is None else known.timed_grants,
            facing=None if known is None else known.facing,
            talent=None if known is None else known.talent,
        ))

    def _face_direction(self, at: float, body: bytes) -> None:
        actor, x, y, z = F32_ACTOR.unpack_from(body)
        hero = self.heroes.get(actor)
        # Native 0xc02954 returns early for LifeState 3 (dying) and 4 (dead).
        if hero is not None and hero.life is LifeState.ALIVE:
            self._commit(at, replace(hero, facing=Position(x, y, z)))

    # Talents

    def _equip_talent(self, at: float, body: bytes) -> None:
        actor, selection, level = struct.unpack_from(">IBB", body)
        hero = self.heroes.get(actor)
        if hero is not None:
            talent = None if selection == NO_TALENT else Talent(selection, level)
            self._commit(at, replace(hero, talent=talent))

    def _unequip_talent(self, at: float, body: bytes) -> None:
        # 0xc7b938 clears the handle, id and level. Removing the talent's buffs is
        # server-only, so they stay until their own cancellation arrives.
        hero = self.heroes.get(struct.unpack_from(">I", body)[0])
        if hero is not None:
            self._commit(at, replace(hero, talent=None))

    def _invalidate_talent(self, at: float, body: bytes) -> None:
        # 0xc7b9f0 only clears the effect's enabled byte.
        hero = self.heroes.get(struct.unpack_from(">I", body)[0])
        if hero is not None and hero.talent is not None:
            self._commit(at, replace(hero, talent=hero.talent._replace(enabled=False)))

    def _move_by_slot(self, at: float, body: bytes) -> None:
        self._start_moving(at, self.slots.get(body[0]), dashing=False)

    def _move_actor(self, at: float, body: bytes) -> None:
        self._start_moving(at, struct.unpack_from(">I", body)[0])

    def _auto_move(self, at: float, body: bytes) -> None:
        self._start_moving(at, struct.unpack_from(">I", body)[0], dashing=True)

    def _attach_to_actor(self, at: float, body: bytes) -> None:
        self._start_moving(at, struct.unpack_from(">I", body)[0], dashing=True)

    def _detach_from_actor(self, at: float, body: bytes) -> None:
        actor, x, y, z = F32_ACTOR.unpack_from(body)
        hero = self.heroes.get(actor)
        if hero is not None and hero.life is LifeState.ALIVE:
            self._commit(at, self._place(at, hero, Position(x, y, z)))

    def _modify_visibility(self, at: float, body: bytes) -> None:
        if not self.fog_masked or self.viewer_team is None or len(body) < MODIFY_VISIBILITY.size:
            return
        actor, viewer_index, state, mask0, mask1 = MODIFY_VISIBILITY.unpack_from(body)
        if viewer_index != self.viewer_team:
            return
        hero = self.heroes.get(actor)
        if hero is None or hero.team is None or hero.team == self.viewer_team:
            return
        self._visibility_seen.add(actor)
        visible = state != 0 and ((mask0 | mask1) & state) == state
        if visible == hero.visible_to_viewer:
            return
        settled_at = hero.settled_at if visible else None
        self._commit(at, replace(hero, visible_to_viewer=visible, settled_at=settled_at))

    def _start_moving(
        self, at: float, actor: Optional[int], *, dashing: Optional[bool] = None
    ) -> None:
        hero = self.heroes.get(actor)
        if hero is not None:
            next_dashing = hero.dashing if dashing is None else dashing
            self._commit(at, replace(hero, settled_at=None, dashing=next_dashing))

    def _place(self, at: float, hero: ActorState, position: Position) -> ActorState:
        resting = hero.settled_at is not None and hero.position == position
        return replace(
            hero, position=position, settled_at=hero.settled_at if resting else at, dashing=False
        )

    def _stop(self, at: float, body: bytes) -> None:
        actor, x, y, z = F32_ACTOR.unpack_from(body)
        hero = self.heroes.get(actor)
        # Binary state gate (0xc077ec..0xc07814): Dying/Dead actors ignore StopActor.
        if hero is not None and hero.life is LifeState.ALIVE:
            self._commit(at, self._place(at, hero, Position(x, y, z)))

    def _teleport(self, at: float, body: bytes) -> None:
        actor, x, y, z = F32_ACTOR.unpack_from(body)
        hero = self.heroes.get(actor)
        if hero is None:
            return
        if body[F32_ACTOR.size] == TELEPORT_RESPAWN_APPROACH and hero.position is not None:
            y = hero.position.y  # this form carries no elevation
        self._commit(at, self._place(at, hero, Position(x, y, z)))

    def _correct_position(self, at: float, body: bytes) -> None:
        actor, x, z = struct.unpack_from(">I2f", body)
        hero = self.heroes.get(actor)
        # Binary dash gate (0xc61090): MoveToCorrection is ignored during forced moves.
        if hero is not None and hero.position is not None and not hero.dashing:
            self._commit(at, replace(hero, position=Position(x, hero.position.y, z)))

    # Pools and life

    def _modify_attribute(self, at: float, body: bytes) -> None:
        actor, _source, value, index, layer, set_mode = MODIFY_ATTRIBUTE.unpack_from(body)
        hero = self.heroes.get(actor)
        if hero is None:
            return
        if index == AttributeIndex.MAX_HP:
            if hero.hp_layers is None:
                return
            hp, max_hp, layers = hero.hp_layers.modify(hero.hp, value, layer, set_mode)
            self._commit(at, replace(hero, hp=hp, max_hp=max_hp, hp_layers=layers))
        elif index == AttributeIndex.MAX_ENERGY:
            if hero.energy_layers is None:
                return
            energy, max_energy, layers = hero.energy_layers.modify(hero.energy, value, layer, set_mode)
            self._commit(at, replace(
                hero, energy=energy, max_energy=max_energy, energy_layers=layers
            ))
        elif index == AttributeIndex.MAX_ALT_HP and hero.alt_hp_layers is not None:
            _cur, max_alt_hp, layers = hero.alt_hp_layers.modify(None, value, layer, set_mode)
            self._commit(at, replace(
                hero, max_alt_hp=max_alt_hp, alt_hp_layers=layers,
                alt_hp=hero.alt_hp if hero.rebooting else max_alt_hp,
            ))

    def _modify_resource(self, at: float, body: bytes) -> None:
        actor, value, index, set_mode = struct.unpack_from(">IfBB", body)
        hero = self.heroes.get(actor)
        if hero is None:
            return
        if not set_mode:
            # 0-HP guard (0xc0457c..0xc0458c) and Dying/Dead pool gate (0xc5b838..0xc5b90c).
            if index == ResourceIndex.HP and hero.hp is not None and hero.hp <= 0.0:
                return
            if index in (ResourceIndex.HP, ResourceIndex.ENERGY) and hero.life is not LifeState.ALIVE:
                return

        def changed(current: Optional[float], maximum: Optional[float]) -> Optional[float]:
            if set_mode:
                total = max(value, 0.0)
                return total if maximum is None else min(total, maximum)
            if current is None or (maximum is None and value > 0.0):
                return None
            total = max(current + value, 0.0)
            return total if maximum is None else min(total, maximum)

        if index == ResourceIndex.HP:
            if set_mode:
                if hero.rebooting and value < 0.0:
                    return
                rebooting = False if value > 0.0 else hero.rebooting
                limit = hero.max_alt_hp if rebooting else hero.max_hp
                hero = replace(
                    hero, hp=changed(hero.hp, limit), rebooting=rebooting,
                    alt_hp=hero.max_alt_hp if hero.rebooting and not rebooting else hero.alt_hp,
                )
            else:
                limit = hero.max_alt_hp if hero.rebooting else hero.max_hp
                hero = replace(hero, hp=changed(hero.hp, limit))
        elif index == ResourceIndex.ENERGY:
            hero = replace(hero, energy=changed(hero.energy, hero.max_energy))
        elif index == ResourceIndex.BARRIER:
            hero = replace(hero, barrier=changed(hero.barrier, math.inf))
        elif index == ResourceIndex.FORTIFIED:
            # Binary RE (Vainglory.exe 0x841f00/0x858230/0x858a70, libGameKindred.so
            # 0xd34c48/0xc7fa78/0xc7f9ec): the native client has no local fortified decay;
            # decay/expiry arrives as signed negative 0x041D res=5 deltas. Lower-clamped at 0.
            hero = replace(hero, fortified=changed(hero.fortified, math.inf))
        elif index == ResourceIndex.GOLD:
            hero = replace(hero, gold=changed(hero.gold, math.inf))
        self._commit(at, hero)

    def _health_impact(self, at: float, body: bytes) -> None:
        target, _source, operand = struct.unpack_from(">IIf", body)
        hero = self.heroes.get(target)
        if hero is None:
            return
        # Binary 0-HP guard (0xc01660..0xc01688): ignore entire HealthImpact when current HP <= 0.
        if (hero.hp is not None and hero.hp <= 0.0) or (hero.hp is None and hero.life is not LifeState.ALIVE):
            return
        barrier, fortified = hero.barrier or 0.0, hero.fortified or 0.0
        if operand < 0.0:
            damage = -operand
            absorbed = min(barrier, damage)
            barrier -= absorbed
            damage -= absorbed
            # Binary fortified clamp (0xcaa5ec..0xcaa5f8): eff_fort = min(fortified, current_hp).
            eff_fortified = min(fortified, hero.hp) if hero.hp is not None else fortified
            absorbed = min(eff_fortified, damage * IMPACT_FORTIFIED_SHARE)
            fortified -= absorbed
            operand = absorbed - damage
        hp = hero.hp
        limit = hero.max_alt_hp if hero.rebooting else hero.max_hp
        if hp is not None:
            hp = max(hp + operand, 0.0)
            if limit is not None:
                hp = min(hp, limit)
            elif operand > 0.0:
                hp = None  # the heal may have been clamped
        self._commit(at, replace(hero, hp=hp, barrier=barrier, fortified=fortified))

    def _undead(self, at: float, body: bytes) -> None:
        hero = self.heroes.get(struct.unpack_from(">I", body)[0])
        # Binary state gate (0xbfe7a8..0xbfe7d0): Dying/Dead actors ignore ActorUndead.
        if hero is None or hero.life is not LifeState.ALIVE or hero.rebooting or not hero.max_alt_hp:
            return
        # A seek into Reboot declares the already damaged alternate pool.
        self._commit(at, replace(hero, hp=hero.alt_hp, rebooting=True))

    def _death(self, at: float, body: bytes) -> None:
        hero = self.heroes.get(struct.unpack_from(">I", body)[0])
        # Binary state gate (0xbfe528..0xbfe550): ignore if already Dying or Dead.
        if hero is None or hero.life is not LifeState.ALIVE:
            return
        self._commit(at, replace(
            hero,
            alive=False,
            life=LifeState.DYING,
            rebooting=False,
            alt_hp=hero.max_alt_hp,
            dashing=False,
            hp=0.0,
            barrier=0.0,
            fortified=0.0,
            timed_grants=tuple(
                grant for grant in hero.timed_grants if self._timed_survives_death(hero, grant)
            ),
            persistent_buffs=tuple(
                buff for buff in hero.persistent_buffs if self._survives_death(hero, buff)
            ),
        ))

    def _dead(self, at: float, body: bytes) -> None:
        hero = self.heroes.get(struct.unpack_from(">I", body)[0])
        # Binary strict state gate (0xbfe3bc..0xbfe3e0): only Dying -> Dead.
        if hero is None or hero.life is not LifeState.DYING:
            return
        self._commit(at, replace(hero, alive=False, life=LifeState.DEAD))

    @staticmethod
    def _survives_death(hero: ActorState, buff: PersistentBuff) -> bool:
        if buff.definition in wire.DEATH_CLEAR_INVENTORY_DEFS:
            return False
        if buff_native_survives_death(buff.definition) or buff.definition in MAP_DEFS_KEPT_BY_DEATH:
            return True
        # Self-applied persistent buffs with native f2c=0:
        # Extended hero passive declarations (0x043F) and permanent controllers with
        # native f24=0 (passives, equipment, meters, forms) survive death in retail
        # checkpoints (c65272bb / ARAL); compact self-applied combat stances with
        # native f24=1 & f2c=0 clear on death directly from NATIVE_BUFF_FLAGS without
        # a hardcoded stance whitelist.
        return buff.source == hero.actor_id and (
            buff.extended or not buff_client_expires_on_timeout(buff.definition)
        )

    @staticmethod
    def _timed_survives_death(hero: ActorState, grant: TimedGrant) -> bool:
        return (
            buff_native_survives_death(grant.definition)
            or grant.definition in MAP_DEFS_KEPT_BY_DEATH
            or (grant.source == hero.actor_id and grant.definition == REBOOT_COOLDOWN_DEF)
        )

    def _respawn(self, at: float, body: bytes) -> None:
        actor, x, y, z = F32_ACTOR.unpack_from(body)
        self.anchors.append(ServerAnchor(wire.OP_ACTOR_RESPAWN, actor, at))
        hero = self.heroes.get(actor)
        if hero is not None:
            enemy_fog = (
                self.fog_masked
                and self.viewer_team is not None
                and hero.team is not None
                and hero.team != self.viewer_team
            )
            hero = replace(
                hero,
                alive=True,
                life=LifeState.ALIVE,
                rebooting=False,
                alt_hp=hero.max_alt_hp,
                hp=hero.max_hp,
                energy=hero.max_energy,
                visible_to_viewer=False if enemy_fog else hero.visible_to_viewer,
            )
            placed = self._place(at, hero, Position(x, y, z))
            if enemy_fog:
                placed = replace(placed, settled_at=None)
            self._commit(at, placed)

    def _level_up(self, at: float, body: bytes) -> None:
        actor, levels = struct.unpack_from(">II", body)
        self.anchors.append(ServerAnchor(wire.OP_LEVEL_UP, actor, at))
        hero = self.heroes.get(actor)
        if hero is None:
            return
        if hero.level is not None:
            gained = max(0, min(levels, MAX_HERO_LEVEL - hero.level))
            level = hero.level + gained
        else:
            gained = levels
            level = None
        if gained == 0:
            return
        growth = self.growth.get(hero.template)
        if growth is None or hero.hp_layers is None or hero.energy_layers is None:
            self._commit(at, replace(
                hero, level=level, hp=None if hero.alive else 0.0, max_hp=None, hp_layers=None,
                energy=None, max_energy=None, energy_layers=None,
            ))
            return

        # Binary Actor::LevelUp (0xc56aa4): raise base by per_level * gained and scale
        # current pool by per_level * (1 + amp) * (cur / old_max) * gained.
        def grown(current: Optional[float], layers: StatLayers, per_level: float):
            before = layers.total()
            updated = layers._replace(base=layers.base + per_level * gained)
            maximum = updated.total()
            if current is not None and per_level != 0.0:
                share = (current / before) if before > 0.0 else 1.0
                current = min(
                    max(current + per_level * (1.0 + layers.amp) * share * gained, 0.0),
                    maximum,
                )
            return current, maximum, updated

        if hero.rebooting:
            # During Alpha's Reboot (`0x042F`), `hero.hp` holds the alternate reboot pool,
            # so normal `0x0434 LevelUp` grows `max_hp` base without scaling `hero.hp`.
            hp_layers = hero.hp_layers._replace(base=hero.hp_layers.base + growth.hp * gained)
            hp, max_hp = hero.hp, hp_layers.total()
        else:
            hp, max_hp, hp_layers = grown(hero.hp, hero.hp_layers, growth.hp)
        energy, max_energy, energy_layers = grown(hero.energy, hero.energy_layers, growth.energy)
        self._commit(at, replace(
            hero, level=level, hp=hp, max_hp=max_hp, hp_layers=hp_layers,
            energy=energy, max_energy=max_energy, energy_layers=energy_layers,
        ))

    # Buffs

    def _compact_buff(self, at: float, body: bytes) -> None:
        self._apply_buff(at, body, extended=False)
        self._record_stacks(body, 1)

    def _extended_buff(self, at: float, body: bytes) -> None:
        self._apply_buff(at, body, extended=True)
        # Some captures hold only the prefix of an extended grant.
        extras = body[wire.BUFF_PREFIX.size:]
        self._record_stacks(body, struct.unpack_from(">H", extras)[0] if len(extras) >= 2 else None)

    def _held_buff(self, target: int, instance: int):
        hero = self.heroes.get(target)
        held = () if hero is None else hero.persistent_buffs + hero.timed_grants
        return next((buff for buff in held if buff.instance == instance), None)

    def _record_stacks(self, body: bytes, count: Optional[int]) -> None:
        target, source, _duration, instance, definition = wire.BUFF_PREFIX.unpack_from(body)
        hero = self.heroes.get(target)
        if hero is None:
            return
        held = hero.persistent_buffs + hero.timed_grants
        if any(buff.instance == instance for buff in held):
            self.buff_stacks[target, instance] = BuffStacks(count)
            return
        # The grant went into an older handle. Its count then depends on the
        # definition's reapply rule, which this model does not have.
        for buff in held:
            if (buff.definition, buff.source) == (definition, source):
                key = (target, buff.instance)
                stacks = self.buff_stacks.get(key)
                if stacks is not None:
                    self.buff_stacks[key] = stacks.write(None)

    def _apply_buff(self, at: float, body: bytes, extended: bool) -> None:
        target, source, duration_bits, instance, definition = wire.BUFF_PREFIX.unpack_from(body)
        hero = self.heroes.get(target)
        if hero is None:
            return
        duration = struct.unpack(">e", struct.pack(">H", duration_bits))[0]
        if math.isfinite(duration) and duration >= 0.0:
            self._timed_grant(at, hero, instance, definition, duration, source=source)
            return
        held = hero.persistent_buffs
        if any(buff.instance == instance for buff in held):
            return
        own = [b for b in held if b.definition == definition and b.source == source]
        if source == target:
            if not extended and definition in COMPACT_INCREMENT_DEFS:
                return
            if definition == BARON_TUBES_DEF and (own or not extended):
                return
            if definition in CAINE_AMMO_DEFS and own:
                return
        if definition in REAPPLY_REFRESH_DEFS and own:
            return  # the first handle stays live
        if definition in REAPPLY_REPLACE_DEFS:
            held = tuple(buff for buff in held if buff not in own)
        self._commit(at, replace(
            hero, persistent_buffs=held + (PersistentBuff(instance, definition, source, extended),)
        ))

    def _timed_grant(
        self,
        at: float,
        hero: ActorState,
        instance: int,
        definition: int,
        duration: float,
        *,
        source: int = 0,
        refreshed_at: Optional[float] = None,
    ) -> None:
        # The legacy instance comparison excludes timed handles. For replay
        # samples retain their definitions only over the observed lifetime.
        self.timed_buffs[hero.actor_id].add(instance)
        active = tuple(
            b for b in hero.timed_grants
            if b.instance != instance and (b.expires > at or b.definition == WITHDRAW_BUFF_DEF)
        )
        self._commit(at, replace(
            hero,
            timed_grants=active + (TimedGrant(instance, definition, at + duration, source, refreshed_at),),
            persistent_buffs=tuple(b for b in hero.persistent_buffs if b.instance != instance),
        ))

    def _drop_buffs(self, at: float, hero: ActorState, instances: Iterable[int]) -> None:
        gone = frozenset(instances)
        ended_reboot = any(
            b.instance in gone and b.definition == REBOOTING_BUFF_DEF
            for b in hero.persistent_buffs + hero.timed_grants
        )
        self._commit(at, replace(
            hero,
            rebooting=False if ended_reboot else hero.rebooting,
            alt_hp=hero.max_alt_hp if ended_reboot else hero.alt_hp,
            persistent_buffs=tuple(b for b in hero.persistent_buffs if b.instance not in gone),
            timed_grants=tuple(b for b in hero.timed_grants if b.instance not in gone),
        ))

    def _modify_buff_duration(self, at: float, body: bytes) -> None:
        target, instance, duration = struct.unpack_from(">IIf", body)
        hero = self.heroes.get(target)
        if hero is None:
            return
        if math.isfinite(duration) and duration >= 0.0:
            self.timed_buffs[target].add(instance)
            for buff in hero.persistent_buffs + hero.timed_grants:
                if buff.instance == instance:
                    self._timed_grant(
                        at, hero, instance, buff.definition, duration,
                        source=buff.source, refreshed_at=at,
                    )
                    break
        else:
            for grant in hero.timed_grants:
                if grant.instance == instance:
                    self._commit(at, replace(
                        hero,
                        timed_grants=tuple(b for b in hero.timed_grants if b.instance != instance),
                        persistent_buffs=hero.persistent_buffs + (
                            PersistentBuff(grant.instance, grant.definition, grant.source),
                        ),
                    ))
                    break

    def _cancel_buff(self, at: float, body: bytes) -> None:
        target, instance = ACTOR_INSTANCE.unpack_from(body)
        hero = self.heroes.get(target)
        if hero is None:
            return
        gone = {instance}
        parent = next((b for b in hero.persistent_buffs if b.instance == instance), None)
        if parent is not None and parent.definition == SKYE_HARD_LOCK_DEF and not hero.alive:
            gone.update(
                buff.instance for buff in hero.persistent_buffs
                if buff.definition == SKYE_TARGET_LOCK_DEF and buff.source == parent.source
            )
        self._drop_buffs(at, hero, gone)

    def _timeout_buff(self, at: float, body: bytes) -> None:
        target, instance = ACTOR_INSTANCE.unpack_from(body)
        hero = self.heroes.get(target)
        if hero is None:
            return
        # Binary Buff::Timeout (0xc66d3c): refreshed timers, Withdraw (bit 9), and
        # definitions with f24=0 survive timeout until an explicit 0x0445 CancelBuff.
        for buff in hero.persistent_buffs + hero.timed_grants:
            if buff.instance == instance:
                if isinstance(buff, TimedGrant) and buff.refreshed_at is not None and buff.expires > at + TIMEOUT_SLACK_SECONDS:
                    return
                if not buff_client_expires_on_timeout(buff.definition):
                    return
                break
        self._drop_buffs(at, hero, (instance,))

    def _modify_buff_stack(self, at: float, body: bytes) -> None:
        # Native 0x82d760 -> 0xc048bc passes hardcoded w4=1 (set_mode=1, absolute set)
        # and never reads body[12..14] (2-byte zero transport padding on 16B wire frames).
        # 0xc049cc -> 0xc6b0e0 -> 0xc67218 checks definition byte +0x2e when count is zero.
        target, instance, count = struct.unpack_from(">III", body)
        hero = self.heroes.get(target)
        buff = self._held_buff(target, instance)
        if buff is None:
            return
        stacks = self.buff_stacks.get((target, instance), BuffStacks())
        self.buff_stacks[target, instance] = stacks.write(count)
        if hero is not None and count == 0 and buff_ends_on_zero_stacks(buff.definition):
            self._drop_buffs(at, hero, (instance,))

    def _modify_buff_max_stacks(self, at: float, body: bytes) -> None:
        # Native 0xc047cc -> 0xc67c30 stores the low 16 bits of the limit and lowers
        # the current stacks to it through 0xc67218. It never raises them.
        target, instance, max_stacks = struct.unpack_from(">III", body)
        buff = self._held_buff(target, instance)
        if buff is None:
            return
        limit = max_stacks & 0xFFFF
        before = self.buff_stacks.get((target, instance), BuffStacks())
        self.buff_stacks[target, instance] = before._replace(limit=limit).write(before.count)
        # Native 0xc67218 checks definition byte +0x2e when stacks drop to zero.
        if limit == 0 and before.count and buff_ends_on_zero_stacks(buff.definition):
            self._drop_buffs(at, self.heroes[target], (instance,))

    def _decrement_buff_stack(self, at: float, body: bytes) -> None:
        # Native 0xc01108 -> 0xc6b080 -> 0xc671f8 -> 0xc67218 subtracts clamped at zero,
        # then checks definition byte +0x2e when the resulting count is zero.
        target, instance, count = struct.unpack_from(">III", body)
        buff = self._held_buff(target, instance)
        if buff is None:
            return
        before = self.buff_stacks.get((target, instance), BuffStacks())
        written = None if before.count is None else max(before.count - count, 0)
        self.buff_stacks[target, instance] = before.write(written)
        if written == 0 and buff_ends_on_zero_stacks(buff.definition):
            self._drop_buffs(at, self.heroes[target], (instance,))


def load_vgr(path: Path) -> WireHeroModel:
    model = WireHeroModel()
    _kind, chunks = wire.resolve_vgr_files(path, include_partial=True)
    for index, chunk in enumerate(chunks):
        records = list(wire.vgr_records(Path(chunk).read_bytes()))
        if not records:
            continue
        start = records[0][0]
        first_live = 0
        if index > 0:
            # Chunks after the first open with a seekable checkpoint preamble ending
            # at OP_SCENE_LOADED_DISMISS (0x0470) that a connected client never receives.
            for pos, (at, opcode, _body) in enumerate(records):
                if at != start:
                    break
                if opcode == wire.OP_SCENE_LOADED_DISMISS:
                    first_live = pos + 1
        for at, opcode, body in records[first_live:]:
            if index > 0 and at == start and model.is_keyframe_repeat(opcode, body):
                continue
            model.apply(at, opcode, body)
    if not model.timelines:
        raise ValueError(f"{path} declares no heroes")
    return model


def load_server_log(path: Path) -> Authority:
    """Read a state dump: one ``{"ts": unix_ms, "actors": [...]}`` object per line.

    Actors use the snapshot field names. ``alive`` defaults to ``hp > 0``.
    ``settled`` and ``persistent_buffs`` are optional; without them position and
    buffs are reported as unverified.
    """
    authority = Authority()
    authority.is_sampled = True
    with path.open(encoding="utf-8") as lines:
        for number, line in enumerate(lines, 1):
            if not line.strip():
                continue
            try:
                row = json.loads(line)
                at = float(row["ts"]) / 1000.0
                for entry in row["actors"]:
                    actor = ClientActor.from_row(entry)
                    buffs = entry.get("persistent_buffs")
                    authority.timed_buffs[actor.actor_id].update(entry.get("timed_buffs", ()))
                    authority.timelines[actor.actor_id].append(at, ActorState(
                        actor_id=actor.actor_id,
                        position=actor.pos,
                        hp=actor.hp,
                        max_hp=actor.max_hp,
                        energy=actor.energy,
                        max_energy=actor.max_energy,
                        barrier=actor.barrier,
                        fortified=actor.fortified,
                        gold=actor.gold,
                        level=actor.level,
                        alive=bool(entry.get("alive", actor.hp is None or actor.hp > 0.0)),
                        settled_at=at - SETTLE_SECONDS if entry.get("settled") else None,
                        persistent_buffs=tuple(PersistentBuff(i, 0, 0) for i in buffs or ()),
                        buffs_known=buffs is not None,
                    ))
            except (KeyError, TypeError, AttributeError, ValueError) as error:
                raise ValueError(f"{path}:{number}: malformed state row: {error!r}") from error
    if not authority.timelines:
        raise ValueError(f"{path} contains no actors")
    return authority


# --- Clock alignment --------------------------------------------------------

ANCHOR_TOLERANCE_SECONDS = 0.25


@dataclass(frozen=True)
class ClockAlignment:
    """``server_seconds = client_ms / 1000 + offset``."""

    offset: float
    matched_anchors: int
    client_anchors: int

    def to_server(self, ts_ms: float) -> float:
        return ts_ms / 1000.0 + self.offset


def align_clocks(
    client: Sequence[ClientAnchor], server: Sequence[ServerAnchor]
) -> Optional[ClockAlignment]:
    """Find the offset under which most client anchors land on a server anchor.

    Opening ``HeroSpawn`` packets arrive before synchronous scene loading finishes
    (often 3-4 seconds ahead of the live simulation clock on Windows 4.13.0), so
    post-load runtime anchors (``ActorRespawn``, ``LevelUp``) take precedence when
    available.
    """
    runtime_client = [a for a in client if a.opcode != wire.OP_HERO_SPAWN]
    runtime_server = [a for a in server if a.opcode != wire.OP_HERO_SPAWN]
    for min_matches, c_anchors, s_anchors in (
        (2, runtime_client, runtime_server),
        (1, client, server),
    ):
        if not c_anchors or not s_anchors:
            continue
        by_key: Dict[Tuple[int, int], List[float]] = defaultdict(list)
        for anchor in s_anchors:
            by_key[anchor.opcode, anchor.actor_id].append(anchor.at)
        pairs = [
            (index, at - anchor.ts_ms / 1000.0)
            for index, anchor in enumerate(c_anchors)
            for at in by_key.get((anchor.opcode, anchor.actor_id), ())
        ]
        best: Optional[Tuple[int, float, float]] = None
        for _index, candidate in pairs:
            residuals: Dict[int, float] = {}
            for index, offset in pairs:
                error = offset - candidate
                if abs(error) <= ANCHOR_TOLERANCE_SECONDS and (
                    index not in residuals or abs(error) < abs(residuals[index])
                ):
                    residuals[index] = error
            ordered = sorted(residuals.values())
            centre = candidate + ordered[len(ordered) // 2]
            rank = (len(residuals), -sum(map(abs, ordered)), -centre)
            if best is None or rank > best:
                best = rank
        if best is not None and best[0] >= min_matches:
            return ClockAlignment(-best[2], best[0], len(c_anchors))
    return None


# --- Differential comparison ------------------------------------------------

RESOURCE_TOLERANCE = 1.0
SHIELD_TOLERANCE = 0.5
PLANAR_TOLERANCE = 0.5
HEIGHT_TOLERANCE = 0.1
MATCH_WINDOW_SECONDS = 0.1
SETTLE_SECONDS = 0.25


class ComparedField(str, Enum):
    HP = "hp"
    MAX_HP = "max_hp"
    ENERGY = "energy"
    MAX_ENERGY = "max_energy"
    BARRIER = "barrier"
    FORTIFIED = "fortified"
    POS_X = "pos_x"
    POS_Y = "pos_y"
    POS_Z = "pos_z"
    BUFFS = "persistent_buffs"


# A state dump may omit rest state and buffs.
STATE_DUMP_REQUIRED_FIELDS = frozenset(ComparedField) - {
    ComparedField.POS_X, ComparedField.POS_Y, ComparedField.POS_Z, ComparedField.BUFFS,
}


@dataclass(frozen=True)
class Mismatch:
    actor_id: int
    client_ts_ms: float
    server_time: float
    trigger: str
    field: ComparedField
    client: object
    server: object

    def describe(self) -> str:
        return (
            f"actor {self.actor_id} {self.field.value} at {self.server_time:.3f}s "
            f"({self.trigger}): client {self.client}, server {self.server}"
        )


@dataclass
class ActorVerdict:
    checked: List[ComparedField] = field(default_factory=list)
    unverified: List[ComparedField] = field(default_factory=list)
    differences: List[Tuple[ComparedField, object, object]] = field(default_factory=list)


def compare_actor(
    client: ClientActor, server: ActorState, at: float, timed_buffs: FrozenSet[int]
) -> ActorVerdict:
    verdict = ActorVerdict()

    def number(
        name: ComparedField, seen: Optional[float], expected: Optional[float], tolerance: float
    ) -> None:
        if expected is None:
            verdict.unverified.append(name)
            return
        verdict.checked.append(name)
        # Written so that a missing or NaN client value is a difference.
        if seen is None or not abs(seen - expected) <= tolerance:
            verdict.differences.append((name, seen, expected))

    number(ComparedField.HP, client.hp, server.hp, RESOURCE_TOLERANCE)
    number(ComparedField.MAX_HP, client.max_hp, server.max_hp, RESOURCE_TOLERANCE)
    number(ComparedField.MAX_ENERGY, client.max_energy, server.max_energy, RESOURCE_TOLERANCE)
    # Energy, shields and position have no agreed meaning on a dead hero.
    alive = server.alive
    number(ComparedField.ENERGY, client.energy, server.energy if alive else None, RESOURCE_TOLERANCE)
    number(ComparedField.BARRIER, client.barrier, server.barrier if alive else None, SHIELD_TOLERANCE)
    number(
        ComparedField.FORTIFIED, client.fortified, server.fortified if alive else None, SHIELD_TOLERANCE
    )
    rested = (
        alive and server.position is not None and server.settled_at is not None
        and at - server.settled_at >= SETTLE_SECONDS - 1e-6
    )
    expected = server.position if rested else Position(None, None, None)
    number(ComparedField.POS_X, client.pos.x, expected.x, PLANAR_TOLERANCE)
    number(ComparedField.POS_Y, client.pos.y, expected.y, HEIGHT_TOLERANCE)
    number(ComparedField.POS_Z, client.pos.z, expected.z, PLANAR_TOLERANCE)

    if client.buffs_truncated or not server.buffs_known:
        verdict.unverified.append(ComparedField.BUFFS)
    else:
        # The agent reads instance IDs only. Drop those the server gave an end
        # time, since the client may expire them a little earlier or later.
        verdict.checked.append(ComparedField.BUFFS)
        seen = client.active_buffs - timed_buffs
        owned = frozenset(buff.instance for buff in server.persistent_buffs) - timed_buffs
        if seen != owned:
            verdict.differences.append((ComparedField.BUFFS, sorted(seen), sorted(owned)))
    return verdict


@dataclass
class OracleReport:
    snapshots: int = 0
    compared_snapshots: int = 0
    compared_actors: int = 0
    rx_errors: List[RxError] = field(default_factory=list)
    agent_errors: List[str] = field(default_factory=list)
    alignment: Optional[ClockAlignment] = None
    comparison_requested: bool = False
    comparison_error: Optional[str] = None
    # Fields that must be compared at least once for the run to pass.
    required_fields: FrozenSet[ComparedField] = frozenset(ComparedField)
    checked: Counter = field(default_factory=Counter)
    unverified: Counter = field(default_factory=Counter)
    absent_actors: Counter = field(default_factory=Counter)
    mismatches: List[Mismatch] = field(default_factory=list)

    def failures(self) -> List[str]:
        reasons = []
        if self.rx_errors:
            reasons.append(f"{len(self.rx_errors)} packets were rejected by the client decoder")
        if self.agent_errors:
            reasons.append(f"{len(self.agent_errors)} agent errors")
        if self.snapshots == 0:
            reasons.append("no actor snapshots were recorded")
        if self.comparison_error is not None:
            reasons.append(self.comparison_error)
        elif self.comparison_requested:
            if self.compared_actors == 0:
                reasons.append("no snapshot overlaps the authoritative state")
            for name in ComparedField:
                if self.compared_actors and name in self.required_fields and not self.checked[name]:
                    reasons.append(f"{name.value} was never compared")
        if self.mismatches:
            reasons.append(f"{len(self.mismatches)} client values differ from the server")
        return reasons

    @property
    def passed(self) -> bool:
        return not self.failures()

    def as_dict(self) -> dict:
        def by_name(counts: Counter) -> Dict[str, int]:
            return {name.value: counts[name] for name in ComparedField if counts[name]}

        return {
            "type": "report",
            "passed": self.passed,
            "failures": self.failures(),
            "snapshots": self.snapshots,
            "compared_snapshots": self.compared_snapshots,
            "compared_actors": self.compared_actors,
            "alignment": None if self.alignment is None else asdict(self.alignment),
            "checked": by_name(self.checked),
            "unverified": by_name(self.unverified),
            "absent_actors": {str(k): v for k, v in sorted(self.absent_actors.items())},
            "rx_errors": [asdict(error) for error in self.rx_errors],
            "agent_errors": self.agent_errors,
            "mismatches": [asdict(mismatch) for mismatch in self.mismatches],
        }


def build_report(trace: ClientTrace, authority: Optional[Authority] = None) -> OracleReport:
    report = OracleReport(
        snapshots=len(trace.snapshots),
        rx_errors=list(trace.rx_errors),
        agent_errors=list(trace.agent_errors),
        comparison_requested=authority is not None,
    )
    if authority is None:
        return report
    if authority.is_sampled:
        # Both sides stamp Unix milliseconds on the same host.
        report.alignment = ClockAlignment(0.0, 0, len(trace.anchors))
        report.required_fields = STATE_DUMP_REQUIRED_FIELDS
    else:
        report.alignment = align_clocks(trace.anchors, authority.anchors)
    if report.alignment is None:
        report.comparison_error = (
            "cannot align clocks: no HeroSpawn or ActorRespawn is common to both recordings"
        )
        return report

    timed = {actor: frozenset(ids) for actor, ids in authority.timed_buffs.items()}
    first = min(line.times[0] for line in authority.timelines.values())
    last = max(line.times[-1] for line in authority.timelines.values())
    for snapshot in trace.snapshots:
        at = report.alignment.to_server(snapshot.ts_ms)
        if not first <= at <= last + MATCH_WINDOW_SECONDS:
            continue
        seen = {actor.actor_id: actor for actor in snapshot.actors}
        compared = 0
        for actor_id, timeline in authority.timelines.items():
            window = (at - MATCH_WINDOW_SECONDS, at + MATCH_WINDOW_SECONDS)
            states = timeline.sampled(*window) if authority.is_sampled else timeline.in_effect(*window)
            if not states:
                continue
            client = seen.get(actor_id)
            if client is None:
                report.absent_actors[actor_id] += 1
                continue
            # Judge against one whole state. Mixing fields of several states
            # could accept a combination the server never had.
            verdict = min(
                (compare_actor(client, s, at, timed.get(actor_id, frozenset())) for s in states),
                key=lambda v: (len(v.differences), -len(v.checked)),
            )
            compared += 1
            report.checked.update(verdict.checked)
            report.unverified.update(verdict.unverified)
            report.mismatches.extend(
                Mismatch(actor_id, snapshot.ts_ms, at, snapshot.trigger, name, client_value, server_value)
                for name, client_value, server_value in verdict.differences
            )
        report.compared_actors += compared
        report.compared_snapshots += compared > 0
    return report


# --- Sampled replay comparison ----------------------------------------------

UNIX_MS_THRESHOLD = 1_000_000_000_000
VGR_SECONDS = struct.Struct(">f")


@dataclass(frozen=True)
class StateSnapshot:
    time_s: float
    actors: Tuple[ClientActor, ...]
    tick: Optional[int] = None


def load_state_jsonl(path: Path, *, client: bool = False) -> Iterable[StateSnapshot]:
    """Read replay seconds or Frida milliseconds, keeping instance IDs separate."""
    origin_ms = None
    if client:
        with path.open(encoding="utf-8") as lines:
            for number, line in enumerate(lines, 1):
                if not line.strip():
                    continue
                try:
                    row = json.loads(line)
                    if row.get("type") == TraceKind.ANCHOR and row["op"] == wire.OP_HERO_SPAWN:
                        origin_ms = float(row["ts"])
                        break
                except (KeyError, TypeError, ValueError, AttributeError, OverflowError) as error:
                    raise ValueError(f"{path}:{number}: {error}") from error
    with path.open(encoding="utf-8") as lines:
        for number, line in enumerate(lines, 1):
            if not line.strip():
                continue
            try:
                row = json.loads(line)
                kind = row.get("type")
                if client and kind and kind != TraceKind.SNAPSHOT:
                    continue
                if client and "time_s" not in row:
                    ts = float(row["ts"])
                    # Date.now() is Unix ms. Preserve already-relative dry-run clocks.
                    if origin_ms is None:
                        origin_ms = ts if ts >= UNIX_MS_THRESHOLD else 0.0
                    at = (ts - origin_ms) / 1000
                else:
                    at = float(row["time_s"])
                if not math.isfinite(at):
                    raise ValueError("non-finite snapshot time")
                actors = tuple(ClientActor.from_row(a, allow_template_only=client) for a in row["actors"])
                ids = [a.actor_id for a in actors if a.actor_id is not None]
                if len(set(ids)) != len(ids):
                    raise ValueError("duplicate entity ID")
                for actor in actors:
                    values = (actor.hp, actor.max_hp, actor.energy, actor.max_energy,
                              actor.level, actor.pos.x, actor.pos.z)
                    optional = (actor.barrier, actor.fortified)
                    if any(v is not None and not math.isfinite(v) for v in values + optional):
                        raise ValueError(f"non-finite field on actor {actor.actor_id}")
                    if actor.template_id is not None and not isinstance(actor.template_id, (int, str)):
                        raise ValueError("invalid template ID")
                    if not client and any(v is None for v in values):
                        raise ValueError(f"incomplete server actor {actor.actor_id}")
                yield StateSnapshot(at, actors, row.get("tick"))
            except (KeyError, TypeError, ValueError, AttributeError, OverflowError) as error:
                raise ValueError(f"{path}:{number}: {error}") from error


@dataclass(frozen=True)
class SnapshotTolerances:
    time_s: float = 0.15
    hp: float = RESOURCE_TOLERANCE
    max_hp: float = RESOURCE_TOLERANCE
    energy: float = RESOURCE_TOLERANCE
    max_energy: float = RESOURCE_TOLERANCE
    barrier: float = SHIELD_TOLERANCE
    fortified: float = SHIELD_TOLERANCE
    pos: float = PLANAR_TOLERANCE
    level: float = 0
    buff_defs: float = 0


def match_actors(server: StateSnapshot, client: StateSnapshot):
    """Reserve exact IDs first. A mirror match must never guess between twins."""
    seen = {a.actor_id: a for a in client.actors if a.actor_id is not None}
    ids = {a.actor_id for a in server.actors}
    remaining = Counter(a.template_id for a in server.actors if a.actor_id not in seen)
    candidates = defaultdict(list)
    for actor in client.actors:
        if actor.actor_id not in ids and actor.template_id is not None:
            candidates[actor.template_id].append(actor)
    for actor in server.actors:
        match = seen.get(actor.actor_id)
        template = actor.template_id
        if match is None and remaining[template] == 1 and len(candidates[template]) == 1:
            match = candidates[template][0]
        yield actor, match


def vgr_sample(model: WireHeroModel, at: float) -> StateSnapshot:
    """A VGR defines state in effect, including between consecutive packets."""
    # A packet at e.g. tick 4 is stamped f32(0.2), just after f64(0.2).
    wire_time, = VGR_SECONDS.unpack(VGR_SECONDS.pack(at))
    actors = []
    for actor_id, timeline in model.timelines.items():
        index = bisect.bisect_right(timeline.times, wire_time) - 1
        if index < 0:
            continue
        state = timeline.states[index]
        definitions = {buff.definition for buff in state.persistent_buffs}
        definitions.update(
            b.definition for b in state.timed_grants
            if b.expires > wire_time or b.definition == WITHDRAW_BUFF_DEF
        )
        visible = state.visible_to_viewer
        actors.append(ClientActor(
            actor_id=actor_id, template_id=state.template,
            pos=(
                state.position
                if visible and state.alive and state.settled_at is not None
                else Position(None, None, None)
            ),
            hp=state.hp if (visible or not state.alive) else None,
            max_hp=state.max_hp,
            energy=state.energy if (visible and state.alive) else None,
            max_energy=state.max_energy,
            barrier=state.barrier if (visible and state.alive) else None,
            fortified=state.fortified if (visible and state.alive) else None,
            gold=state.gold, level=state.level,
            active_buffs=frozenset(), buff_defs=frozenset(definitions),
        ))
    return StateSnapshot(at if wire_time <= model.last_record_time else model.last_record_time, tuple(actors))


def snapshot_deltas(expected: ClientActor, seen: ClientActor):
    for name in ("hp", "max_hp", "energy", "max_energy", "barrier", "fortified", "level"):
        left, right = getattr(expected, name), getattr(seen, name)
        yield name, left, right, None if left is None or right is None else abs(left - right)
    left = (expected.pos.x, expected.pos.z)
    right = (seen.pos.x, seen.pos.z)
    yield "pos", left, right, None if None in right else math.dist(left, right)
    if expected.buff_defs is None or seen.buff_defs is None or seen.buffs_truncated:
        yield "buff_defs", None, None, None
    else:
        yield ("buff_defs", sorted(expected.buff_defs), sorted(seen.buff_defs),
               len(expected.buff_defs ^ seen.buff_defs))


def compare_server_vs_client_snapshots(
    server_snapshots: Iterable[StateSnapshot],
    client_snapshots: Iterable[StateSnapshot] | WireHeroModel,
    tolerances: SnapshotTolerances = SnapshotTolerances(),
) -> dict:
    """Compare each authoritative sample with one nearest client sample (earlier on ties)."""
    model = client_snapshots if isinstance(client_snapshots, WireHeroModel) else None
    clients = [] if model else sorted(client_snapshots, key=lambda s: s.time_s)
    times = [s.time_s for s in clients]
    actors = {}
    samples = aligned = pairs = missing = 0
    violations = Counter()
    max_skew = 0.0
    for server in server_snapshots:
        samples += 1
        if model:
            client = vgr_sample(model, server.time_s)
            # The wire model has no non-hero actors.
            server = replace(server, actors=tuple(
                a for a in server.actors if a.actor_id in model.timelines or a.template_id in model.growth
            ))
        elif times:
            index = bisect.bisect_right(times, server.time_s)
            client = min(clients[max(0, index - 1):index + 1], key=lambda s: abs(s.time_s - server.time_s))
        else:
            continue
        skew = abs(client.time_s - server.time_s)
        if skew > tolerances.time_s + 1e-12:
            continue
        aligned += 1
        max_skew = max(max_skew, skew)
        for expected, seen in match_actors(server, client):
            key = str(expected.actor_id)
            actor = actors.setdefault(key, {
                "template_id": expected.template_id, "matched": 0, "missing": 0, "fields": {},
            })
            if seen is None:
                missing += 1
                actor["missing"] += 1
                actor.setdefault("first_missing_s", server.time_s)
                continue
            pairs += 1
            actor["matched"] += 1
            for name, left, right, delta in snapshot_deltas(expected, seen):
                stats = actor["fields"].setdefault(name, {
                    "checked": 0, "unverified": 0, "violations": 0, "max_drift": None,
                })
                if delta is None:
                    stats["unverified"] += 1
                    if model or name in ("buff_defs", "barrier", "fortified"):
                        continue
                else:
                    stats["checked"] += 1
                    if stats["max_drift"] is None or delta > stats["max_drift"]:
                        stats["max_drift"] = delta
                        if delta:
                            stats["peak"] = {
                                "tick": server.tick, "time_s": server.time_s, "client_time_s": client.time_s,
                                "client_id": seen.actor_id, "server": left, "client": right,
                            }
                    if delta <= getattr(tolerances, name):
                        continue
                stats["violations"] += 1
                violations[name] += 1
    if not samples or not (model or times):
        raise ValueError("both inputs must contain snapshots")
    return {
        "passed": bool(pairs and aligned == samples and not missing and not violations),
        "server_snapshots": samples, "aligned_snapshots": aligned,
        "unmatched_snapshots": samples - aligned, "max_time_delta_s": max_skew,
        "compared_actors": pairs, "missing_actors": missing, "violations": sum(violations.values()),
        "violations_by_field": dict(violations),
        "tolerances": asdict(tolerances), "actors": actors,
    }


# --- Live run ---------------------------------------------------------------


class OracleRunError(RuntimeError):
    """The client could not be instrumented."""


class TraceRecorder:
    """Appends agent messages to a JSONL file and to a ``ClientTrace``."""

    def __init__(self, output: TextIO, alerts: TextIO = sys.stderr) -> None:
        self.trace = ClientTrace()
        self._output = output
        self._alerts = alerts

    def record(self, payload: dict) -> None:
        self._output.write(json.dumps(payload, separators=(",", ":")) + "\n")
        self._output.flush()
        try:
            kind = self.trace.ingest(payload)
        except ValueError as error:
            self.trace.agent_errors.append(str(error))
            self._alert(str(error))
            return
        if kind is TraceKind.RX_ERROR:
            self._alert(f"RX ERROR {self.trace.rx_errors[-1].describe()}")
        elif kind is TraceKind.AGENT_ERROR:
            self._alert(f"AGENT ERROR {self.trace.agent_errors[-1]}")

    def on_message(self, message: dict, _data: Optional[bytes]) -> None:
        """Frida script callback."""
        if message["type"] == "send":
            self.record(message["payload"])
        else:
            self.record({
                "type": TraceKind.AGENT_ERROR.value,
                "context": "script",
                "message": message.get("stack") or message.get("description") or repr(message),
            })

    def _alert(self, text: str) -> None:
        red, reset = ("\x1b[31m", "\x1b[0m") if self._alerts.isatty() else ("", "")
        print(f"{red}{text}{reset}", file=self._alerts, flush=True)


class LaunchMode(str, Enum):
    SPAWN = "spawn"
    ATTACH = "attach"


def run_client(args: argparse.Namespace, recorder: TraceRecorder) -> None:
    """Instrument the client until it exits, the time limit passes or Ctrl+C."""
    try:
        import frida
    except ImportError as error:
        raise OracleRunError("the frida package is not installed (pip install frida)") from error

    verify_client(args.client)
    spawned: Optional[int] = None
    detached: List[str] = []
    try:
        if args.mode is LaunchMode.SPAWN:
            spawned = frida.spawn([str(args.client)], cwd=str(args.client.parent))
            session = frida.attach(spawned)
        else:
            session = frida.attach(args.pid if args.pid is not None else args.client.name)
        session.on("detached", lambda reason, *_: detached.append(str(reason)))
        script = session.create_script(AGENT_PATH.read_text(encoding="utf-8"))
        script.on("message", recorder.on_message)
        script.load()
        # The process may run another copy than --client, so check that file too.
        module_path = Path(script.exports_sync.describe()["path"])
        if module_path.resolve() != args.client.resolve():
            verify_client(module_path)
        script.exports_sync.start(args.interval_ms)
        if spawned is not None:
            frida.resume(spawned)
            spawned = None  # running normally, so no longer ours to clean up
    except (frida.InvalidArgumentError, frida.InvalidOperationError, frida.NotSupportedError,
            frida.PermissionDeniedError, frida.ProcessNotFoundError, frida.ServerNotRunningError,
            frida.TransportError, frida.ExecutableNotFoundError, frida.core.RPCException) as error:
        raise OracleRunError(f"cannot instrument the client: {error}") from error
    finally:
        if spawned is not None:
            frida.kill(spawned)

    print(f"recording to {args.out}; press Ctrl+C to stop", file=sys.stderr)
    deadline = None if args.duration is None else time.monotonic() + args.duration
    try:
        while not detached and (deadline is None or time.monotonic() < deadline):
            time.sleep(0.1)
    except KeyboardInterrupt:
        pass
    if detached:
        print(f"client detached: {detached[0]}", file=sys.stderr)
        return
    try:
        recorder.record(script.exports_sync.counters())
        script.unload()
        session.detach()
    except (frida.InvalidOperationError, frida.core.RPCException) as error:
        print(f"client went away before the final counters: {error}", file=sys.stderr)


# --- Command line -----------------------------------------------------------

PRINTED_MISMATCHES = 20


def print_report(report: OracleReport, trace: ClientTrace) -> None:
    print(f"snapshots: {report.snapshots}")
    print(f"decode errors: {len(report.rx_errors)}")
    for error in report.rx_errors[:PRINTED_MISMATCHES]:
        print(f"  {error.describe()}")
    if trace.rx_total is not None:
        counts = " ".join(f"0x{op:04X}={n}" for op, n in sorted(trace.opcode_counts.items()))
        print(f"packets: {trace.rx_total} {counts}")
    if report.comparison_requested:
        print(f"compared: {report.compared_actors} actors in {report.compared_snapshots} snapshots")
        if report.alignment is not None:
            print(
                f"clock offset: {report.alignment.offset:.3f}s, "
                f"{report.alignment.matched_anchors}/{report.alignment.client_anchors} anchors"
            )
        for name in ComparedField:
            print(f"  {name.value}: {report.checked[name]} checked, {report.unverified[name]} unverified")
        for actor, count in sorted(report.absent_actors.items()):
            print(f"  actor {actor}: absent from {count} snapshots")
    for mismatch in report.mismatches[:PRINTED_MISMATCHES]:
        print(f"MISMATCH {mismatch.describe()}")
    if len(report.mismatches) > PRINTED_MISMATCHES:
        print(f"... {len(report.mismatches) - PRINTED_MISMATCHES} more in the JSON report")
    for reason in report.failures():
        print(f"FAIL: {reason}")
    if report.passed:
        print("PASS")


def positive_interval(text: str) -> int:
    value = int(text)
    if value < 20:
        raise argparse.ArgumentTypeError("the interval must be at least 20 ms")
    return value


def tolerance(text: str) -> float:
    value = float(text)
    if not math.isfinite(value) or value < 0:
        raise argparse.ArgumentTypeError("expected a finite non-negative tolerance")
    return value


def snapshot_command(args: argparse.Namespace) -> int:
    limits = SnapshotTolerances(**{
        name: getattr(args, name + "_tolerance") for name in asdict(SnapshotTolerances())
    })
    clients = (load_vgr(args.compare_vgr) if args.compare_vgr
               else load_state_jsonl(args.client_state_jsonl, client=True))
    report = compare_server_vs_client_snapshots(load_state_jsonl(args.server_state_jsonl), clients, limits)
    path = args.report_json or args.server_state_jsonl.with_suffix(".report.json")
    if path.resolve() in (args.server_state_jsonl.resolve(), (args.client_state_jsonl or args.compare_vgr).resolve()):
        raise ValueError("report path must differ from the input paths")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n", encoding="utf-8")
    print(f"aligned {report['aligned_snapshots']}/{report['server_snapshots']} snapshots, "
          f"{report['compared_actors']} actor pairs, {report['missing_actors']} missing, "
          f"{report['violations']} field violations")
    for index, (actor_id, actor) in enumerate(report["actors"].items()):
        if index == PRINTED_MISMATCHES:
            print(f"... {len(report['actors']) - index} more actors in the JSON report")
            break
        maxima = " ".join(f"{name}={stats['max_drift']}" for name, stats in actor["fields"].items())
        print(f"  actor {actor_id}: missing={actor['missing']} max drift {maxima}")
    print("PASS" if report["passed"] else "FAIL")
    print(f"report: {path}")
    return int(args.strict and not report["passed"])


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--client", type=Path, default=DEFAULT_CLIENT, help="Vainglory.exe (4.13.0 x86)")
    parser.add_argument("--mode", type=LaunchMode, choices=list(LaunchMode), default=LaunchMode.SPAWN,
                        metavar="{spawn,attach}", help="start the client or join a running one")
    parser.add_argument("--pid", type=int, help="process to attach to instead of finding it by name")
    parser.add_argument("--interval-ms", type=positive_interval, default=DEFAULT_INTERVAL_MS,
                        help="time between periodic snapshots (default: %(default)s)")
    parser.add_argument("--duration", type=float, metavar="SECONDS", help="stop recording after this long")
    parser.add_argument("--out", type=Path, default=DEFAULT_OUTPUT,
                        help="JSONL trace, replaced on each run (default: %(default)s)")
    parser.add_argument("--trace", type=Path, help="evaluate an existing JSONL trace; no client is started")
    authority = parser.add_mutually_exclusive_group()
    authority.add_argument("--compare-vgr", type=Path, metavar="PATH",
                           help="VGR chunk or recording directory of the same match")
    authority.add_argument("--compare-server-log", type=Path, metavar="PATH",
                           help="JSONL state dump written by the server")
    group = parser.add_argument_group("offline snapshot comparison")
    group.add_argument("--compare-snapshots", action="store_true",
                       help="compare replay state against a client JSONL or --compare-vgr hero model")
    group.add_argument("--server-state-jsonl", type=Path, help="HALCYON_ORACLE_STATE_JSONL output")
    group.add_argument("--client-state-jsonl", type=Path,
                       help="time_s samples or Frida trace (first HeroSpawn or first snapshot is zero)")
    group.add_argument("--strict", action="store_true", help="exit 1 on drift or missing coverage")
    group.add_argument("--report-json", type=Path, help="write JSON summary here")
    for name, default in asdict(SnapshotTolerances()).items():
        flag = "time" if name == "time_s" else name.replace("_", "-")
        metric = {"time_s": "seconds", "pos": "XZ distance",
                  "buff_defs": "symmetric difference size"}.get(name, "absolute difference")
        group.add_argument(f"--{flag}-tolerance", type=tolerance, default=default,
                           dest=name + "_tolerance", help=f"{metric} (default: %(default)s)")
    return parser


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.pid is not None and args.mode is not LaunchMode.ATTACH:
        parser.error("--pid requires --mode attach")
    try:
        if args.compare_snapshots:
            if (not args.server_state_jsonl or bool(args.client_state_jsonl) == bool(args.compare_vgr)
                    or args.trace or args.compare_server_log):
                raise ValueError("--compare-snapshots requires --server-state-jsonl and exactly one "
                                 "of --client-state-jsonl or --compare-vgr")
            return snapshot_command(args)
        if args.server_state_jsonl or args.client_state_jsonl or args.strict or args.report_json:
            raise ValueError("snapshot options require --compare-snapshots")
        if args.trace is not None:
            trace = load_trace(args.trace)
            report_path = args.trace.with_suffix(".report.json")
        else:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            with args.out.open("w", encoding="utf-8", newline="\n") as output:
                recorder = TraceRecorder(output)
                run_client(args, recorder)
            trace = recorder.trace
            report_path = args.out.with_suffix(".report.json")
        # Read after the run: a live match is still writing its recording.
        authority: Optional[Authority] = None
        if args.compare_vgr is not None:
            authority = load_vgr(args.compare_vgr)
        elif args.compare_server_log is not None:
            authority = load_server_log(args.compare_server_log)
    except (OSError, ValueError, OracleRunError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    report = build_report(trace, authority)
    report_path.write_text(json.dumps(report.as_dict(), indent=2) + "\n", encoding="utf-8")
    print_report(report, trace)
    print(f"report: {report_path}")
    return 0 if report.passed else 1


if __name__ == "__main__":
    sys.exit(main())

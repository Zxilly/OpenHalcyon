"""Check delivered buff duration and stack updates in one or more VGR streams.

Run with a VGR file, a single recording directory, or --suite DIR for a
hosted campaign. Each seat and match has its own history. Expired and
explicitly retired handles fail this check. Exact deadlines, unknown handles
and differences after seeking are reported separately.
"""

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from enum import StrEnum
import math
from pathlib import Path
import struct

from audit_vgr_matrix import read_framed_records
from protocol_parity_heroes import BUFF_EXTRA, Op
import verify_wire_contract as wire

PLAYER_INFO = 0x03EE
GRANTS = {
    wire.OP_APPLY_BUFF_COMPACT: wire.BUFF_PREFIX.size,
    wire.OP_APPLY_BUFF_EXTENDED: wire.BUFF_PREFIX.size + BUFF_EXTRA.size,
}
HANDLE = struct.Struct(">II")
ACTOR = struct.Struct(">I")
SECONDS = struct.Struct(">f")
HALF = struct.Struct(">e")
UPDATES = {wire.OP_MOD_BUFF_DURATION, Op.STACK, Op.DECREMENT}
REMOVALS = {wire.OP_CANCEL_BUFF, wire.OP_TIMEOUT_BUFF}
PERMANENT = 0xBC00
STUN = 22
REBOOT_COOLDOWN = 684
INFUSIONS = {283, 284}
CAINE_AMMO = {1203: range(2, 7), 1204: range(4, 13, 2)}


class Status(StrEnum):
    ACTIVE = "active"
    PERMANENT = "permanent"
    EXACT = "exact"
    OVERDUE = "overdue"
    UNKNOWN = "unknown"
    RETIRED = "retired"


@dataclass(frozen=True)
class Record:
    file: str
    index: int
    time: float


@dataclass(frozen=True)
class Grant:
    definition: int
    source: int
    at: Record
    deadline: float | None


@dataclass(frozen=True)
class Update:
    at: Record
    opcode: int
    target: int
    instance: int
    grant: Grant | None
    status: Status
    seek: Status | None


@dataclass
class Audit:
    updates: list[Update] = field(default_factory=list)
    checkpoints: int = 0
    rejoins: int = 0
    gaps: int = 0

    @property
    def issues(self):
        return [u for u in self.updates if u.status in (Status.OVERDUE, Status.RETIRED)]


def duration_ticks(seconds, definition, half):
    """Only undo rounding if a unique 20 Hz duration emits these wire bits."""
    hz = wire.REPLAY_TICK_HZ
    nearest = round(seconds * hz)

    def matches(ticks):
        value = SECONDS.unpack(SECONDS.pack(ticks / hz))[0]
        if not half:
            return value == seconds
        encoded = HALF.pack(value)
        rounded = HALF.unpack(encoded)[0]
        if rounded == seconds:
            return True
        # ARAL live stuns truncate, while reconnect rounds to nearest.
        return (
            definition == STUN
            and rounded > value
            and int.from_bytes(encoded, "big")
            == int.from_bytes(HALF.pack(seconds), "big") + 1
        )

    if (
        nearest > 0
        and matches(nearest)
        and not matches(nearest - 1)
        and not matches(nearest + 1)
    ):
        return nearest
    return None


def deadline(time, seconds, definition, *, half):
    tick = wire.simulation_tick(time)
    if tick is None:
        return time + seconds
    length = duration_ticks(seconds, definition, half)
    if length is None:
        return tick / wire.REPLAY_TICK_HZ + seconds
    return (tick + length) / wire.REPLAY_TICK_HZ


def read_grant(at, body):
    target, source, bits, instance, definition = wire.BUFF_PREFIX.unpack_from(body)
    seconds = HALF.unpack(bits.to_bytes(2, "big"))[0]
    if bits == PERMANENT:
        end = None
    elif math.isfinite(seconds) and seconds >= 0:
        end = deadline(at.time, seconds, definition, half=True)
    elif (
        seconds == math.inf
        and definition in CAINE_AMMO
        and source == target
        and 1500 <= target <= 1509
        and instance > 1509
        and len(body) >= GRANTS[wire.OP_APPLY_BUFF_EXTENDED]
    ):
        # Caine's ammo increments are untimed. Infinity is restricted to
        # this extended self grant and its observed stack counts.
        stacks, *words = BUFF_EXTRA.unpack_from(body, wire.BUFF_PREFIX.size)
        if stacks not in CAINE_AMMO[definition] or any(words):
            raise ValueError(f"invalid Caine increment at {at}")
        end = None
    else:
        raise ValueError(f"invalid grant duration at {at}")
    return (target, instance), Grant(definition, source, at, end)


class History:
    """Only a grant establishes an instance within the current scene."""

    def __init__(self):
        self.grants = defaultdict(dict)
        self.retired = set()

    def observe(self, at, op, body):
        if op in GRANTS:
            key, grant = read_grant(at, body)
            self.grants[key[0]][key[1]] = grant
            self.retired.discard(key)
        elif op in REMOVALS:
            self.retired.add(HANDLE.unpack_from(body))
        elif op in (wire.OP_ACTOR_DEATH, wire.OP_DESTROY_ENTITY):
            (actor,) = ACTOR.unpack_from(body)
            for instance, grant in self.grants.get(actor, {}).items():
                # A death alone does not prove retirement of persistent
                # controllers, infusions or Alpha's 684 reboot timer.
                if op == wire.OP_DESTROY_ENTITY or (
                    grant.deadline is not None
                    and grant.definition not in INFUSIONS
                    and grant.definition != REBOOT_COOLDOWN
                ):
                    self.retired.add((actor, instance))
        elif op in UPDATES:
            key = HANDLE.unpack_from(body)
            grant = self.grants.get(key[0], {}).get(key[1])
            if key in self.retired:
                status = Status.RETIRED
            elif grant is None:
                status = Status.UNKNOWN
            elif grant.deadline is None:
                status = Status.PERMANENT
            else:
                tick = wire.simulation_tick(at.time)
                now = tick / wire.REPLAY_TICK_HZ if tick is not None else at.time
                if now == grant.deadline:
                    status = Status.EXACT
                elif now > grant.deadline:
                    status = Status.OVERDUE
                else:
                    status = Status.ACTIVE
            if op == wire.OP_MOD_BUFF_DURATION:
                (seconds,) = SECONDS.unpack_from(body, HANDLE.size)
                if not math.isfinite(seconds) or seconds < 0:
                    raise ValueError(f"invalid 0441 duration at {at}")
                # A late mutation cannot establish a new lifetime. Keep
                # the last valid deadline until a fresh 043E or 043F.
                if status in (Status.ACTIVE, Status.PERMANENT, Status.EXACT):
                    if seconds == 0:
                        self.retired.add(key)
                    else:
                        end = deadline(at.time, seconds, grant.definition, half=False)
                        self.grants[key[0]][key[1]] = Grant(
                            grant.definition, grant.source, at, end
                        )
            elif (
                op == Op.STACK
                and grant is not None
                and grant.definition in CAINE_AMMO
                and ACTOR.unpack_from(body, HANDLE.size)[0] == 0
            ):
                # Peacemaker removes the first instance on the last shot.
                self.retired.add(key)
            return status, grant
        return None


def checkpoint_end(rows):
    """Match the recorder's roster, settings, scene and dismiss prefix."""
    first = 0
    while first < len(rows) and rows[first][1] == PLAYER_INFO:
        first += 1
    if (
        not first
        or first + 1 >= len(rows)
        or rows[first][1] != wire.OP_MATCH_SETTINGS
        or rows[first + 1][1] != wire.OP_SCENE_SETTINGS
    ):
        return 0
    for i in range(first + 2, len(rows)):
        if rows[i][1] == wire.OP_SCENE_LOADED_DISMISS:
            return i + 1
    raise ValueError("incomplete checkpoint prefix")


def chunk_number(path):
    number = path.name.removesuffix(".partial").removesuffix(".vgr").split(".")[-1]
    return int(number) if number.isascii() and number.isdecimal() else None


WIDTHS = {
    **GRANTS,
    **dict.fromkeys(UPDATES, HANDLE.size + SECONDS.size),
    **dict.fromkeys(REMOVALS, HANDLE.size),
    wire.OP_ACTOR_DEATH: HANDLE.size,
    wire.OP_DESTROY_ENTITY: ACTOR.size,
}


def audit_path(path):
    """Audit a continuous connection and track independent seeks in parallel."""
    _, chunks = wire.resolve_vgr_files(path, include_partial=True)
    audit = Audit()
    live = History()
    seek = previous = last_time = None
    started = False
    for file in chunks:
        rows = [
            (t, op, body)
            for _, _, t, op, body in read_framed_records(file, strict=True)
        ]
        if not rows:
            raise ValueError(f"empty VGR chunk {file.name}")
        number = chunk_number(file)
        if previous is not None and number != previous + 1:
            audit.gaps += 1
            live, seek, last_time = History(), None, None
            started = False
        # A first partial chunk seeds its own grants. Only uninterrupted
        # playback skips the seek prefix of a subsequent file.
        prefix = (
            checkpoint_end(rows)
            if started
            and number is not None
            and (rows[0][0] == number * wire.REPLAY_CHUNK_SECONDS)
            else 0
        )
        if prefix:
            audit.checkpoints += 1
            seek = History()
        previous = number
        for index, (time, op, body) in enumerate(rows):
            if (
                not math.isfinite(time)
                or time < 0
                or (last_time is not None and time < last_time)
            ):
                raise ValueError(f"invalid VGR time at {file.name} record {index}")
            if op == wire.OP_SCENE_SETTINGS and index >= prefix:
                if started:
                    audit.rejoins += 1
                live, seek = History(), None
                started = True
            last_time = time
            if op not in WIDTHS:
                continue
            started = True
            at = Record(file.name, index, time)
            if not wire.zero_padded(body, WIDTHS[op]):
                raise ValueError(f"invalid {op:04X} width or padding at {at}")
            restored = seek.observe(at, op, body) if seek is not None else None
            if index < prefix:
                continue
            observed = live.observe(at, op, body)
            if observed is not None:
                status, grant = observed
                audit.updates.append(
                    Update(
                        at,
                        op,
                        *HANDLE.unpack_from(body),
                        grant,
                        status,
                        restored[0] if restored else None,
                    )
                )
    return audit


def suite_paths(root):
    """Use each seat's actual delivery when available, otherwise the VGR chunks."""
    manifests = sorted(root.glob("*/*/replay_manifest.json"))
    if not manifests:
        raise ValueError(f"no campaign recordings in {root}")
    for manifest in manifests:
        room = manifest.parent
        live = room / "live.vgr"
        if live.is_file():
            yield live
            yield from sorted((room / "outcome-seats").glob("*.vgr"))
        else:
            yield room


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", type=Path, nargs="*")
    parser.add_argument("--suite", type=Path, help="hosted suite directory")
    args = parser.parse_args(argv)
    if not args.paths and not args.suite:
        parser.error("provide a VGR path or --suite DIR")
    totals = Counter()
    by_opcode = defaultdict(Counter)
    failed = False
    try:
        paths = list(args.paths)
        if args.suite:
            paths.extend(suite_paths(args.suite))
        if len({p.resolve() for p in paths}) != len(paths):
            parser.error("duplicate VGR path")
        for path in paths:
            audit = audit_path(path)
            counts = Counter(u.status.value for u in audit.updates)
            totals.update(counts)
            changed = Counter(
                (u.status.value, u.seek.value)
                for u in audit.updates
                if u.seek is not None and u.seek != u.status
            )
            print(
                path,
                dict(counts),
                "checkpoints",
                audit.checkpoints,
                "rejoins",
                audit.rejoins,
                "gaps",
                audit.gaps,
                "seek differences",
                dict(changed),
            )
            first = {}
            groups = Counter()
            for u in audit.updates:
                by_opcode[u.opcode][u.status.value] += 1
                if u.status in (Status.ACTIVE, Status.PERMANENT):
                    continue
                key = (
                    f"{u.opcode:04X}",
                    u.status.value,
                    u.grant.definition if u.grant else None,
                )
                groups[key] += 1
                first.setdefault(key, u)
            for key, item in first.items():
                print(
                    " ",
                    key,
                    groups[key],
                    "first",
                    item.at,
                    "target",
                    item.target,
                    "instance",
                    item.instance,
                    "previous",
                    item.grant,
                )
            failed |= bool(audit.issues)
    except (OSError, ValueError, TypeError, KeyError) as exc:
        parser.error(str(exc))
    for op in sorted(by_opcode):
        print(f"{op:04X}", dict(by_opcode[op]))
    print("Total", dict(totals))
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())

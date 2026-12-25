#!/usr/bin/env python3
"""Resolve the native ARM64 handler behind each server-to-client opcode.

For every requested opcode the audit follows `reader -> constructor -> vtable ->
slot[3]` (Execute) in `libGameKindred.so` and hashes the instructions it passed.
It is static and read-only. The report is deterministic, so a changed hash means
that the handler itself changed.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import struct
import sys
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Iterator, Optional

SCHEMA_VERSION = 1
INSTRUCTION_BYTES = 4
MAX_FUNCTION_INSTRUCTIONS = 4096
POINTER_BYTES = 8
EXECUTE_SLOT = 3
PT_LOAD = 1
PF_X = 1
STACK_POINTER = 31

# All 122 S->C opcodes with a native receiver registered in `libGameKindred.so`:
# 97 vtable-backed Action handlers (including 0x048F/0x0490 resolved via decode_site)
# and 25 direct-reader handlers whose reader applies state inline.
OPCODE_NAMES: dict[int, str] = {
    0x0000: "ClockSync",
    0x0006: "ServerHelloAck",
    0x03E9: "MatchSettings",
    0x03EA: "PlayerAfk",
    0x03EB: "PlayerDeserter",
    0x03EC: "PlayerReconnected",
    0x03ED: "PlayerLoadedScene",
    0x03EE: "PlayerInfo",
    0x03EF: "StartMatch",
    0x03F0: "ShowMatchPrepSequence",
    0x03F1: "EndMatch",
    0x03F2: "EntitySpawn",
    0x03F3: "HeroSpawn",
    0x03F8: "MoveTo",
    0x03F9: "MoveToServerAuthoritative",
    0x03FA: "MoveAndFace",
    0x03FB: "StopActor",
    0x03FC: "ResetMovement",
    0x03FD: "MoveToPredictive",
    0x03FE: "MoveToAuthoritative",
    0x03FF: "StopAuthoritative",
    0x0400: "StopNavigating",
    0x0401: "FaceDir",
    0x0402: "AutoActorBounce",
    0x0403: "AutoMoveTo",
    0x0404: "AutoMoveToActorResponse",
    0x0405: "AutoMoveToLocation",
    0x0406: "AutoOrbit",
    0x0407: "CancelAutoOrbit",
    0x0408: "AttachToActor",
    0x0409: "TeleportTo",
    0x040A: "Teleport",
    0x040B: "DestroyEntity",
    0x040D: "FireProjectile",
    0x040E: "FirePointProjectile",
    0x040F: "FireDirectedProjectile",
    0x0410: "DetonateProjectile",
    0x0415: "PlayTargetAbility",
    0x0416: "PlayPointAbility",
    0x0417: "PlayAbility",
    0x0418: "PlayVoiceOver",
    0x0419: "PlayPfxAtLocation",
    0x041A: "OverrideAbility",
    0x041B: "ClearAbilityOverride",
    0x041C: "ModifyActorAttribute",
    0x041D: "ModifyActorResource",
    0x041E: "HealthImpact",
    0x041F: "ModifyGameModeVar",
    0x0420: "CreateZoneOfControlUnseen",
    0x0421: "CreateZoneOfControl",
    0x0422: "CreateRectZoneOfControl",
    0x0423: "DestroyZoneOfControl",
    0x0425: "ModifyBasicAttackTarget",
    0x0427: "PauseCooldown",
    0x0428: "ModifyCooldown",
    0x0429: "ModifyAbilityCharges",
    0x042B: "ModifyVisibility",
    0x042C: "CampVisibility",
    0x042E: "MoveToCorrection",
    0x042F: "ActorUndead",
    0x0430: "ActorDeath",
    0x0431: "ActorDead",
    0x0432: "ActorRespawn",
    0x0433: "ActorRespawnTimer",
    0x0434: "LevelUp",
    0x0435: "MakeAnnouncement",
    0x0437: "QuickBuyItem",
    0x0439: "BuyItem",
    0x043A: "GrantAbility",
    0x043B: "DowngradeAbility",
    0x043C: "CancelAbility",
    0x043D: "ItemGrant",
    0x043E: "ApplyBuffCompact",
    0x043F: "ApplyBuffExtended",
    0x0440: "ShowFlyoutText",
    0x0441: "ModifyBuffDuration",
    0x0442: "ModifyBuffMaxStacks",
    0x0443: "ModifyBuffStack",
    0x0444: "ModifyItemStack",
    0x0445: "CancelBuff",
    0x0446: "TimeoutBuff",
    0x0447: "DecrementBuffStack",
    0x044B: "ConsumeItem",
    0x044C: "ItemActivated",
    0x044D: "SellItem",
    0x044E: "Ping",
    0x044F: "HUDQuickMessage",
    0x0451: "SyncWorldClock",
    0x0452: "CrystalShattered",
    0x0453: "DraftCatalogEntry",
    0x0454: "DraftModeAnnouncement",
    0x0459: "DraftRosterFull",
    0x045A: "DraftRosterAral",
    0x045B: "DraftRosterRanked",
    0x045C: "SceneReadinessRows",
    0x046C: "DraftTransitionToLoading",
    0x046F: "SceneSettings",
    0x0470: "SceneLoadedDismiss",
    0x0471: "ConfirmSceneOwner",
    0x0473: "TeamSurrenderStateChanged",
    0x0475: "PauseTutorial",
    0x0476: "SetSimulationSpeed",
    0x0477: "SetPlayerAsSpectator",
    0x0478: "SetMinimapSpawnPhase",
    0x0479: "KickPlayer",
    0x047C: "Unresolved047C",
    0x047D: "TutorialStateChangedResponse",
    0x047E: "StateChange",
    0x047F: "Unresolved047F",
    0x0480: "AralRerollState",
    0x0481: "EquipTalent",
    0x0482: "UnequipTalent",
    0x0483: "InvalidateTalent",
    0x0487: "SetBuildPath",
    0x0488: "SetRecommendedBuildPath",
    0x0489: "SyncAbilityBehavior",
    0x048A: "InitCooldown",
    0x048B: "ModifyBuffVar",
    0x048C: "SendAggroState",
    0x048D: "PostMatchStats",
    0x048F: "RejectBuyItem",
    0x0490: "BroadcastSwapTarget",
}
ORACLE_OPCODES = tuple(sorted(OPCODE_NAMES))

# Opcodes whose reader applies state directly (or dispatches through a runtime singleton
# delegate) without constructing a vtable-backed Action.
DIRECT_READER_OPCODES: frozenset[int] = frozenset({
    0x0000,  # ClockSync (reader 0x842840 updates clock offset inline)
    0x0006,  # ServerHelloAck (reader 0x84273c dispatches session ack inline)
    0x03E9,  # MatchSettings (reader 0x8292e4 executes inline)
    0x03EA,  # PlayerAfk (reader 0xbec410 sets player flag bit 55 inline)
    0x03EB,  # PlayerDeserter (reader 0xbec4f0 sets player flag bit 56 inline)
    0x03EC,  # PlayerReconnected (reader 0x82b05c clears AFK/Deserter flags inline)
    0x03ED,  # PlayerLoadedScene (reader 0x8293e4 registers player name inline)
    0x03EE,  # PlayerInfo (reader 0x8298c8 executes inline)
    0x0451,  # SyncWorldClock (reader 0x82b300 updates scene clock inline)
    0x0452,  # CrystalShattered (reader 0x82b334 fires event 0x07b2a736 inline)
    0x0453,  # DraftCatalogEntry (reader 0x8e077c delegates via [0x302fcd8]+0x10 -> 0x8e0d90)
    0x0454,  # DraftModeAnnouncement (reader 0x8e07a0 delegates via [0x302fcd8]+0x18 -> 0x8e1010)
    0x0459,  # DraftRosterFull (reader 0x8e07c4 delegates via [0x302fcd8]+0x20 -> 0x8e1018)
    0x045A,  # DraftRosterAral (reader 0x8e07e8 delegates via [0x302fcd8]+0x28 -> 0x8e1104)
    0x045B,  # DraftRosterRanked (reader 0x8e080c delegates via [0x302fcd8]+0x30 -> 0x8e11f0)
    0x045C,  # SceneReadinessRows (reader 0x82b460 updates 16x6B readiness rows inline)
    0x046C,  # DraftTransitionToLoading (reader 0x8e0854 delegates via [0x302fcd8]+0x38 -> 0x8e12cc)
    0x046F,  # SceneSettings (reader 0x82b4c8 updates scene mode/elapsed inline)
    0x0470,  # SceneLoadedDismiss (reader 0x82b558 dismisses loading screen inline)
    0x0471,  # ConfirmSceneOwner (reader 0xbec5d0 sets player flag bit 60 inline)
    0x0479,  # KickPlayer (reader 0x82968c matches local UUID and disconnects inline)
    0x047C,  # Unresolved047C (reader 0x81a468 updates scene visibility/gate inline)
    0x047F,  # Unresolved047F (reader 0x829864 focuses camera/actor inline)
    0x0480,  # AralRerollState (reader 0x8e0830 delegates via [0x302fcd8]+0x40 -> 0x8e1324)
    0x048D,  # PostMatchStats (reader 0x81dfc0 unpacks 1612B SoA stats inline)
})

DEFAULT_LIBRARY = Path(r"E:\Project\CS_Project\2026\vg\_ana\apk\lib\arm64-v8a\libGameKindred.so")
DEFAULT_OPCODE_AUDIT = Path(r"E:\Project\CS_Project\2026\vg\_ana\opcode_master_audit.json")
DEFAULT_RELOCATIONS = Path(r"E:\Project\CS_Project\2026\vg\_ana\relmap.json")


class AuditInputError(ValueError):
    """An input file is missing or is not in the expected format."""


@dataclass(frozen=True)
class Segment:
    address: int
    offset: int
    size: int
    executable: bool


@dataclass(frozen=True)
class Function:
    address: int
    words: tuple[int, ...]

    def digest(self) -> str:
        return hashlib.sha256(struct.pack(f"<{len(self.words)}I", *self.words)).hexdigest()

    def instructions(self) -> Iterator[tuple[int, int]]:
        for index, word in enumerate(self.words):
            yield self.address + index * INSTRUCTION_BYTES, word


@dataclass(frozen=True)
class Handler:
    opcode: str
    size: Optional[int]
    reader: Optional[str]
    name: Optional[str] = None
    constructor: Optional[str] = None
    vtable: Optional[str] = None
    execute: Optional[str] = None
    execute_calls: tuple[str, ...] = ()
    reader_sha256: Optional[str] = None
    constructor_sha256: Optional[str] = None
    execute_sha256: Optional[str] = None
    error: Optional[str] = None


def sign_extend(value: int, bits: int) -> int:
    return value - (1 << bits) if value & (1 << (bits - 1)) else value


def branch_target(address: int, word: int) -> Optional[int]:
    """Target of `B` or `BL`."""
    if word & 0x7C000000 == 0x14000000:
        return address + sign_extend(word & 0x03FFFFFF, 26) * INSTRUCTION_BYTES
    return None


def is_call(word: int) -> bool:
    return word & 0xFC000000 == 0x94000000


def conditional_target(address: int, word: int) -> Optional[int]:
    if word & 0xFF000010 == 0x54000000 or word & 0x7E000000 == 0x34000000:  # B.cond, CBZ/CBNZ
        return address + sign_extend(word >> 5 & 0x7FFFF, 19) * INSTRUCTION_BYTES
    if word & 0x7E000000 == 0x36000000:  # TBZ/TBNZ
        return address + sign_extend(word >> 5 & 0x3FFF, 14) * INSTRUCTION_BYTES
    return None


class Image:
    """A loaded AArch64 ELF image, addressed by virtual address."""

    def __init__(self, data: bytes):
        if len(data) < 64 or data[:6] != b"\x7fELF\x02\x01":
            raise AuditInputError("library is not a little-endian ELF64 file")
        self.data = data
        table, entry_size, count = struct.unpack_from("<32xQ14xHH", data)
        self.segments = []
        for index in range(count):
            kind, flags, offset, address, _, file_size = struct.unpack_from("<IIQQQQ", data, table + index * entry_size)
            if kind == PT_LOAD:
                self.segments.append(Segment(address, offset, file_size, bool(flags & PF_X)))

    def word(self, address: int) -> Optional[int]:
        """Instruction at an executable address."""
        for segment in self.segments:
            end = segment.address + segment.size
            if segment.executable and segment.address <= address and address + INSTRUCTION_BYTES <= end:
                return struct.unpack_from("<I", self.data, address - segment.address + segment.offset)[0]
        return None

    def function(self, address: int) -> Function:
        """Read up to the first exit that no earlier branch jumps past."""
        words = []
        furthest = address
        stack_fail_targets: set[int] = set()
        for position in range(address, address + MAX_FUNCTION_INSTRUCTIONS * INSTRUCTION_BYTES, INSTRUCTION_BYTES):
            word = self.word(position)
            if word is None:
                raise AuditInputError(f"{position:#x} is not executable")
            words.append(word)
            target = conditional_target(position, word)
            if target is not None:
                furthest = max(furthest, target)
                if word & 0xFF00001F == 0x54000001:  # B.NE (stack-protector mismatch branch)
                    stack_fail_targets.add(target)
            leaves = word & 0xFFFFFC1F in (0xD65F0000, 0xD61F0000)  # RET, BR
            jump = None if is_call(word) else branch_target(position, word)
            if (leaves or jump is not None) and position >= furthest:
                return Function(address, tuple(words))
            next_position = position + INSTRUCTION_BYTES
            # Stop after `-fstack-protector`'s trailing `RET; BL __stack_chk_fail` epilogue
            # so noreturn canary checks do not bleed into the adjacent function.
            if leaves and next_position == furthest and next_position in stack_fail_targets:
                next_word = self.word(next_position)
                if next_word is not None and is_call(next_word):
                    words.append(next_word)
                    return Function(address, tuple(words))
        raise AuditInputError(f"function {address:#x} has no exit")


    def basic_block(self, address: int) -> Function:
        """Read one straight-line decode_site arm up to its first unconditional exit."""
        words = []
        for position in range(address, address + MAX_DECODE_SITE_INSTRUCTIONS * INSTRUCTION_BYTES, INSTRUCTION_BYTES):
            word = self.word(position)
            if word is None:
                raise AuditInputError(f"{position:#x} is not executable")
            words.append(word)
            leaves = word & 0xFFFFFC1F in (0xD65F0000, 0xD61F0000)  # RET, BR
            jump = None if is_call(word) else branch_target(position, word)
            if leaves or jump is not None:
                return Function(address, tuple(words))
        raise AuditInputError(f"decode site {address:#x} has no exit")


def stored_pointers(function: Function) -> list[int]:
    """Constants from `ADRP`/`ADD` that are stored at offset zero of an object."""
    registers: dict[int, int] = {}
    stored = []
    for address, word in function.instructions():
        destination, source = word & 31, word >> 5 & 31
        if word & 0x9F000000 == 0x90000000:  # ADRP
            pages = sign_extend((word >> 5 & 0x7FFFF) << 2 | word >> 29 & 3, 21)
            registers[destination] = (address & ~0xFFF) + (pages << 12)
        elif word & 0xFF800000 == 0x91000000 and source in registers:  # ADD Xd, Xn, #imm
            immediate = (word >> 10 & 0xFFF) << (12 if word & 1 << 22 else 0)
            registers[destination] = registers[source] + immediate
        elif word & 0xFFFFFC00 == 0xF9000000 or word & 0xFFFF8000 == 0xA9000000:  # STR Xt, [Xn] / STP Xt1, Xt2, [Xn]
            if destination in registers and source != STACK_POINTER:
                stored.append(registers[destination])
        elif word & 0xFFC00000 == 0xF9400000:  # LDR Xt, [Xn, #imm]
            registers.pop(destination, None)
    return stored


MAX_DECODE_SITE_INSTRUCTIONS = 64


def decode_site_pointers(function: Function, slots: dict[int, int]) -> list[int]:
    """Constants or GOT-loaded pointers stored to stack/object inside a decode_site arm."""
    registers: dict[int, int] = {}
    stored = []
    for address, word in function.instructions():
        destination, source = word & 31, word >> 5 & 31
        if word & 0x9F000000 == 0x90000000:  # ADRP
            pages = sign_extend((word >> 5 & 0x7FFFF) << 2 | word >> 29 & 3, 21)
            registers[destination] = (address & ~0xFFF) + (pages << 12)
        elif word & 0xFF800000 == 0x91000000 and source in registers:  # ADD Xd, Xn, #imm
            immediate = (word >> 10 & 0xFFF) << (12 if word & 1 << 22 else 0)
            registers[destination] = registers[source] + immediate
        elif word & 0xFFC00000 == 0xF9400000:  # LDR Xt, [Xn, #imm] (unsigned 8-byte scaled)
            offset = (word >> 10 & 0xFFF) * POINTER_BYTES
            resolved = slots.get(registers[source] + offset) if source in registers else None
            if resolved is not None:
                registers[destination] = resolved
            else:
                registers.pop(destination, None)
        elif word & 0xFFC00000 == 0xF9000000 or word & 0xFFE00000 == 0xA9000000:  # STR / STP
            if destination in registers:
                stored.append(registers[destination])
    return stored


def calls(function: Function) -> list[int]:
    """Direct callees in order, including tail calls out of the function."""
    end = function.address + len(function.words) * INSTRUCTION_BYTES
    found = []
    for address, word in function.instructions():
        target = branch_target(address, word)
        if target is None or (not is_call(word) and function.address <= target < end):
            continue
        if target not in found:
            found.append(target)
    return found


def relocated_slots(relocations: dict[str, list[str]]) -> dict[int, int]:
    """Invert `target -> [slot, ...]` into `slot -> target`."""
    slots = {}
    for target, addresses in relocations.items():
        for address in addresses:
            slots[int(address, 16)] = int(target, 16)
    return slots


class Auditor:
    def __init__(self, image: Image, relocations: dict[str, list[str]]):
        self.image = image
        self.slots = relocated_slots(relocations)

    def installed_vtable(self, function: Function) -> Optional[int]:
        """A derived constructor installs its own table after the base one."""
        for table in reversed(stored_pointers(function)):
            execute = self.slots.get(table + EXECUTE_SLOT * POINTER_BYTES)
            if execute is not None and self.image.word(execute) is not None:
                return table
        return None

    def constructor(self, reader: Function) -> tuple[Function, int]:
        # A small action is constructed by the reader itself.
        table = self.installed_vtable(reader)
        if table is not None:
            return reader, table
        for target in calls(reader):
            if self.image.word(target) is None:
                continue
            callee = self.image.function(target)
            table = self.installed_vtable(callee)
            if table is not None:
                return callee, table
        raise AuditInputError("no constructor installs a vtable with an Execute slot")

    def decode_site_constructor(self, decode_site: int) -> tuple[Function, int]:
        """Resolve an action constructed directly in the dispatcher arm (e.g. 0x048F, 0x0490)."""
        block = self.image.basic_block(decode_site)
        for target in calls(block):
            if self.image.word(target) is None:
                continue
            callee = self.image.function(target)
            table = self.installed_vtable(callee)
            if table is not None:
                return callee, table
        for table in reversed(decode_site_pointers(block, self.slots)):
            execute = self.slots.get(table + EXECUTE_SLOT * POINTER_BYTES)
            if execute is not None and self.image.word(execute) is not None:
                return block, table
        raise AuditInputError("no constructor installs a vtable with an Execute slot")

    def resolve(self, opcode: int, entry: Optional[dict]) -> Handler:
        tag = f"{opcode:#06x}"
        name = OPCODE_NAMES.get(opcode)
        receive = (entry or {}).get("rx") or {}
        size, address, decode_site = receive.get("size"), receive.get("reader"), receive.get("decode_site")
        if address is None:
            return Handler(tag, size, None, name=name, error="no reader in the opcode audit")
        try:
            reader = self.image.function(int(address, 16))
        except AuditInputError as error:
            return Handler(tag, size, address, name=name, error=str(error))
        try:
            constructor, table = self.constructor(reader)
            execute = self.image.function(self.slots[table + EXECUTE_SLOT * POINTER_BYTES])
        except AuditInputError as error:
            if opcode not in DIRECT_READER_OPCODES and decode_site is not None:
                try:
                    constructor, table = self.decode_site_constructor(int(decode_site, 16))
                    execute = self.image.function(self.slots[table + EXECUTE_SLOT * POINTER_BYTES])
                except AuditInputError:
                    pass
                else:
                    return Handler(
                        opcode=tag,
                        size=size,
                        reader=address,
                        name=name,
                        constructor=f"{constructor.address:#x}",
                        vtable=f"{table:#x}",
                        execute=f"{execute.address:#x}",
                        execute_calls=tuple(f"{target:#x}" for target in calls(execute)),
                        reader_sha256=reader.digest(),
                        constructor_sha256=constructor.digest(),
                        execute_sha256=execute.digest(),
                    )
            if opcode in DIRECT_READER_OPCODES:
                return Handler(
                    opcode=tag,
                    size=size,
                    reader=address,
                    name=name,
                    execute=address,
                    execute_calls=tuple(f"{target:#x}" for target in calls(reader)),
                    reader_sha256=reader.digest(),
                    execute_sha256=reader.digest(),
                )
            return Handler(
                tag, size, address, name=name, reader_sha256=reader.digest(), error=str(error)
            )
        return Handler(
            opcode=tag,
            size=size,
            reader=address,
            name=name,
            constructor=f"{constructor.address:#x}",
            vtable=f"{table:#x}",
            execute=f"{execute.address:#x}",
            execute_calls=tuple(f"{target:#x}" for target in calls(execute)),
            reader_sha256=reader.digest(),
            constructor_sha256=constructor.digest(),
            execute_sha256=execute.digest(),
        )


def build_report(library: bytes, audit: dict, relocations: dict, opcodes: list[int]) -> dict:
    auditor = Auditor(Image(library), relocations)
    entries = {int(key, 16): entry for key, entry in audit.items()}
    handlers = [auditor.resolve(opcode, entries.get(opcode)) for opcode in sorted(set(opcodes))]
    return {
        "schema_version": SCHEMA_VERSION,
        "library_sha256": hashlib.sha256(library).hexdigest(),
        "handlers": [asdict(handler) for handler in handlers],
    }


def markdown(report: dict) -> str:
    lines = [
        "# Client handler audit",
        "",
        f"Library SHA-256: `{report['library_sha256']}`",
        "",
        "| Opcode | Size | Name | Reader | Constructor | Vtable | Execute | Execute SHA-256 | Error |",
        "| --- | ---: | --- | --- | --- | --- | --- | --- | --- |",
    ]
    columns = ("opcode", "size", "name", "reader", "constructor", "vtable", "execute", "execute_sha256", "error")
    for row in report["handlers"]:
        cells = ("" if row[column] is None else str(row[column]) for column in columns)
        lines.append("| " + " | ".join(cells) + " |")
    return "\n".join(lines) + "\n"


def parse_opcode(text: str) -> int:
    value = int(text, 16)
    if not 0 <= value <= 0xFFFF:
        raise argparse.ArgumentTypeError(f"{text} is not a 16-bit opcode")
    return value


def resolve_input(
    flag: Optional[Path],
    variable: str,
    option: str,
    default: Optional[Path] = None,
) -> Path:
    path = flag or (Path(os.environ[variable]) if os.environ.get(variable) else None)
    if path is None:
        if default is not None and default.is_file():
            return default
        raise AuditInputError(f"pass {option} or set {variable}")
    if not path.is_file():
        raise AuditInputError(f"{option} not found: {path}")
    return path


def load_object(path: Path) -> dict:
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except ValueError as error:
        raise AuditInputError(f"{path}: {error}") from error
    if not isinstance(value, dict):
        raise AuditInputError(f"{path}: expected an object")
    return value


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("opcodes", nargs="*", type=parse_opcode, help="hexadecimal opcodes (default: the oracle set)")
    parser.add_argument("--library", type=Path, help="libGameKindred.so (HALCYON_CLIENT_LIBRARY)")
    parser.add_argument("--opcode-audit", type=Path, help="opcode_master_audit.json (HALCYON_OPCODE_AUDIT_JSON)")
    parser.add_argument("--relocations", type=Path, help="relmap.json (HALCYON_RELOCATIONS_JSON)")
    parser.add_argument("--json-out", type=Path)
    parser.add_argument("--md-out", type=Path)
    args = parser.parse_args(argv)
    try:
        library = resolve_input(args.library, "HALCYON_CLIENT_LIBRARY", "--library", DEFAULT_LIBRARY)
        audit = resolve_input(
            args.opcode_audit, "HALCYON_OPCODE_AUDIT_JSON", "--opcode-audit", DEFAULT_OPCODE_AUDIT
        )
        relocations = resolve_input(
            args.relocations, "HALCYON_RELOCATIONS_JSON", "--relocations", DEFAULT_RELOCATIONS
        )
        opcodes = args.opcodes or list(ORACLE_OPCODES)
        report = build_report(library.read_bytes(), load_object(audit), load_object(relocations), opcodes)
    except AuditInputError as error:
        print(f"audit_client_handlers: {error}", file=sys.stderr)
        return 2
    if args.json_out:
        args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8", newline="\n")
    if args.md_out:
        args.md_out.write_text(markdown(report), encoding="utf-8", newline="\n")
    if not args.json_out and not args.md_out:
        print(markdown(report), end="")
    return int(any(handler["error"] for handler in report["handlers"]))


if __name__ == "__main__":
    raise SystemExit(main())

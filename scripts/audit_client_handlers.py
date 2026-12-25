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

# Opcodes whose client behaviour the WireClientModel oracle reproduces.
ORACLE_OPCODES = (
    0x03F3, 0x03FB, 0x041A, 0x041B, 0x041C, 0x041D, 0x041E, 0x0429, 0x042B, 0x042E, 0x0430,
    0x0431, 0x0432, 0x0434, 0x043D, 0x043E, 0x043F, 0x0441, 0x0443, 0x0445, 0x0446, 0x044C, 0x048A,
)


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
        for position in range(address, address + MAX_FUNCTION_INSTRUCTIONS * INSTRUCTION_BYTES, INSTRUCTION_BYTES):
            word = self.word(position)
            if word is None:
                raise AuditInputError(f"{position:#x} is not executable")
            words.append(word)
            target = conditional_target(position, word)
            if target is not None:
                furthest = max(furthest, target)
            leaves = word & 0xFFFFFC1F in (0xD65F0000, 0xD61F0000)  # RET, BR
            jump = None if is_call(word) else branch_target(position, word)
            if (leaves or jump is not None) and position >= furthest:
                return Function(address, tuple(words))
        raise AuditInputError(f"function {address:#x} has no exit")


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
        elif word & 0xFFFFFC00 == 0xF9000000:  # STR Xt, [Xn]
            if destination in registers and source != STACK_POINTER:
                stored.append(registers[destination])
        elif word & 0xFFC00000 == 0xF9400000:  # LDR Xt, [Xn, #imm]
            registers.pop(destination, None)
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

    def resolve(self, opcode: int, entry: Optional[dict]) -> Handler:
        name = f"{opcode:#06x}"
        receive = (entry or {}).get("rx") or {}
        size, address = receive.get("size"), receive.get("reader")
        if address is None:
            return Handler(name, size, None, error="no reader in the opcode audit")
        try:
            reader = self.image.function(int(address, 16))
        except AuditInputError as error:
            return Handler(name, size, address, error=str(error))
        try:
            constructor, table = self.constructor(reader)
            execute = self.image.function(self.slots[table + EXECUTE_SLOT * POINTER_BYTES])
        except AuditInputError as error:
            return Handler(name, size, address, reader_sha256=reader.digest(), error=str(error))
        return Handler(
            opcode=name,
            size=size,
            reader=address,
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
        "| Opcode | Size | Reader | Constructor | Vtable | Execute | Execute SHA-256 | Error |",
        "| --- | ---: | --- | --- | --- | --- | --- | --- |",
    ]
    columns = ("opcode", "size", "reader", "constructor", "vtable", "execute", "execute_sha256", "error")
    for row in report["handlers"]:
        cells = ("" if row[column] is None else str(row[column]) for column in columns)
        lines.append("| " + " | ".join(cells) + " |")
    return "\n".join(lines) + "\n"


def parse_opcode(text: str) -> int:
    value = int(text, 16)
    if not 0 <= value <= 0xFFFF:
        raise argparse.ArgumentTypeError(f"{text} is not a 16-bit opcode")
    return value


def resolve_input(flag: Optional[Path], variable: str, option: str) -> Path:
    path = flag or (Path(os.environ[variable]) if os.environ.get(variable) else None)
    if path is None:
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
        library = resolve_input(args.library, "HALCYON_CLIENT_LIBRARY", "--library")
        audit = resolve_input(args.opcode_audit, "HALCYON_OPCODE_AUDIT_JSON", "--opcode-audit")
        relocations = resolve_input(args.relocations, "HALCYON_RELOCATIONS_JSON", "--relocations")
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

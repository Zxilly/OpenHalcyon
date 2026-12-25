from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from audit_client_handlers import EXECUTE_SLOT, AuditInputError, Image, build_report, main

READER = 0x1000
CONSTRUCTOR = 0x1100
BASE_CONSTRUCTOR = 0x1200
INLINE_READER = 0x1300
EXECUTE = 0x1400
BASE_EXECUTE = 0x1500
METHOD = 0x1600
PLAIN_READER = 0x1700
TABLE = 0x3010
BASE_TABLE = 0x3110
RET = 0xD65F03C0
NOP = 0xD503201F


def branch(address, target, link=True):
    return (0x94000000 if link else 0x14000000) | ((target - address) // 4 & 0x03FFFFFF)


def install(address, table):
    """ADRP x8; ADD x8, x8, #low; STR x8, [x0]"""
    pages = (table >> 12) - (address >> 12)
    return [0x90000008 | (pages & 3) << 29 | (pages >> 2 & 0x7FFFF) << 5, 0x91000108 | (table & 0xFFF) << 10, 0xF9000008]


def library(execute_tail=NOP):
    code = bytearray(0x800)

    def place(address, words):
        struct.pack_into(f"<{len(words)}I", code, address - 0x1000, *words)

    place(READER, [branch(READER, CONSTRUCTOR), RET])
    place(CONSTRUCTOR, [branch(CONSTRUCTOR, BASE_CONSTRUCTOR), *install(CONSTRUCTOR + 4, TABLE), RET])
    place(BASE_CONSTRUCTOR, [*install(BASE_CONSTRUCTOR, BASE_TABLE), RET])
    place(INLINE_READER, [*install(INLINE_READER, BASE_TABLE), RET])
    # CBZ jumps past the first RET, so the function continues to a tail call.
    place(EXECUTE, [0xB4000040, RET, execute_tail, branch(EXECUTE + 12, METHOD, link=False)])
    for address in (BASE_EXECUTE, METHOD, PLAIN_READER):
        place(address, [RET])
    header = struct.pack("<6s10xHHIQQQIHHHHHH", b"\x7fELF\x02\x01", 3, 183, 1, 0, 64, 0, 0, 64, 56, 1, 0, 0, 0)
    segment = struct.pack("<IIQQQQQQ", 1, 5, 0x1000, 0x1000, 0x1000, len(code), len(code), 0x1000)
    return (header + segment).ljust(0x1000, b"\0") + code


def inputs():
    audit = {
        f"{opcode:#06x}": {"rx": {"size": size, "reader": f"{reader:#x}"}}
        for opcode, size, reader in ((0x041C, 19, READER), (0x0430, 12, INLINE_READER), (0x0500, 4, PLAIN_READER))
    }
    relocations = {
        f"{target:#x}": [f"{table + EXECUTE_SLOT * 8:#x}"]
        for target, table in ((EXECUTE, TABLE), (BASE_EXECUTE, BASE_TABLE))
    }
    return audit, relocations


class ClientHandlerAuditTest(unittest.TestCase):
    def handlers(self, *opcodes, data=None):
        return build_report(data or library(), *inputs(), list(opcodes))["handlers"]

    def test_a_derived_table_wins_over_the_base_constructor(self):
        [handler] = self.handlers(0x041C)
        self.assertIsNone(handler["error"])
        self.assertEqual(handler["size"], 19)
        self.assertEqual(
            (handler["constructor"], handler["vtable"], handler["execute"]),
            (f"{CONSTRUCTOR:#x}", f"{TABLE:#x}", f"{EXECUTE:#x}"),
        )
        self.assertEqual(handler["execute_calls"], (f"{METHOD:#x}",))

    def test_a_reader_can_construct_its_action_inline(self):
        [handler] = self.handlers(0x0430)
        self.assertEqual((handler["reader"], handler["execute"]), (handler["constructor"], f"{BASE_EXECUTE:#x}"))

    def test_the_hash_covers_code_after_an_early_return(self):
        self.assertEqual(len(Image(library()).function(EXECUTE).words), 4)
        [before], [after] = self.handlers(0x041C), self.handlers(0x041C, data=library(execute_tail=0xD503205F))
        self.assertNotEqual(before["execute_sha256"], after["execute_sha256"])
        self.assertEqual(before["constructor_sha256"], after["constructor_sha256"])

    def test_unresolved_opcodes_are_reported(self):
        missing, plain = self.handlers(0x0500, 0x0001)
        self.assertEqual((missing["opcode"], missing["error"]), ("0x0001", "no reader in the opcode audit"))
        self.assertIn("no constructor", plain["error"])

    def test_opcode_order_does_not_change_the_report(self):
        self.assertEqual(self.handlers(0x0430, 0x041C), self.handlers(0x041C, 0x0430, 0x041C))

    def test_other_files_are_rejected(self):
        with self.assertRaises(AuditInputError):
            Image(b"not an ELF file")

    def test_command_line_writes_identical_reports(self):
        audit, relocations = inputs()
        with TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "lib.so").write_bytes(library())
            (root / "audit.json").write_text(json.dumps(audit), encoding="utf-8")
            (root / "relocations.json").write_text(json.dumps(relocations), encoding="utf-8")
            arguments = ["0x0430", "041c", "--library", str(root / "lib.so")]
            arguments += ["--opcode-audit", str(root / "audit.json"), "--relocations", str(root / "relocations.json")]
            outputs = []
            for name in ("first", "second"):
                files = [root / f"{name}.json", root / f"{name}.md"]
                self.assertEqual(main([*arguments, "--json-out", str(files[0]), "--md-out", str(files[1])]), 0)
                outputs.append([path.read_bytes() for path in files])
            self.assertEqual(*outputs)
            with redirect_stdout(StringIO()) as printed:
                self.assertEqual(main(["0500", *arguments]), 1)
            self.assertIn("| 0x041c | 19 |", printed.getvalue())
            with redirect_stderr(StringIO()) as failure:
                self.assertEqual(main([*arguments, "--library", str(root / "absent.so")]), 2)
            self.assertIn("--library not found", failure.getvalue())


if __name__ == "__main__":
    unittest.main()

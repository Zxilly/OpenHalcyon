import argparse
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
import json
import os
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

from audit_client_handlers import (
    DIRECT_READER_OPCODES,
    EXECUTE_SLOT,
    OPCODE_NAMES,
    ORACLE_OPCODES,
    AuditInputError,
    Function,
    Image,
    build_report,
    main,
    parse_opcode,
    resolve_input,
    stored_pointers,
)

READER = 0x1000
CONSTRUCTOR = 0x1100
BASE_CONSTRUCTOR = 0x1200
INLINE_READER = 0x1300
EXECUTE = 0x1400
BASE_EXECUTE = 0x1500
METHOD = 0x1600
PLAIN_READER = 0x1700
SECOND_READER = 0x1740
TBZ_EXECUTE = 0x1780
STACK_FAIL = 0x17C0
DIRECT_READER = 0x17A0
ADJACENT_READER = 0x17B0
TABLE = 0x3010
BASE_TABLE = 0x3110
RET = 0xD65F03C0
NOP = 0xD503201F
B_NE_PLUS_8 = 0x54000041
LDR_X8_X1 = 0xF9400028
STR_X8_SP = 0xF90003E8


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
    place(SECOND_READER, [NOP, branch(SECOND_READER + 4, CONSTRUCTOR), RET])
    place(CONSTRUCTOR, [branch(CONSTRUCTOR, BASE_CONSTRUCTOR), *install(CONSTRUCTOR + 4, TABLE), RET])
    place(BASE_CONSTRUCTOR, [*install(BASE_CONSTRUCTOR, BASE_TABLE), RET])
    place(INLINE_READER, [*install(INLINE_READER, BASE_TABLE), RET])
    # CBZ jumps past the first RET, so the function continues to a tail call.
    place(EXECUTE, [0xB4000040, RET, execute_tail, branch(EXECUTE + 12, METHOD, link=False)])
    # TBZ jumps two instructions ahead past an early RET.
    place(TBZ_EXECUTE, [0x36000040, RET, NOP, RET])
    # Direct reader ending with `-fstack-protector`'s `B.NE +8; RET; BL __stack_chk_fail`,
    # immediately followed by an unrelated reader that constructs a vtable-backed action.
    place(
        DIRECT_READER,
        [branch(DIRECT_READER, METHOD), B_NE_PLUS_8, RET, branch(DIRECT_READER + 12, STACK_FAIL)],
    )
    place(ADJACENT_READER, [branch(ADJACENT_READER, CONSTRUCTOR), RET])
    for address in (BASE_EXECUTE, METHOD, PLAIN_READER, STACK_FAIL):
        place(address, [RET])
    header = struct.pack("<6s10xHHIQQQIHHHHHH", b"\x7fELF\x02\x01", 3, 183, 1, 0, 64, 0, 0, 64, 56, 1, 0, 0, 0)
    segment = struct.pack("<IIQQQQQQ", 1, 5, 0x1000, 0x1000, 0x1000, len(code), len(code), 0x1000)
    return (header + segment).ljust(0x1000, b"\0") + code


def inputs():
    audit = {
        f"{opcode:#06x}": {"rx": {"size": size, "reader": f"{reader:#x}"}}
        for opcode, size, reader in (
            (0x03E9, 105, DIRECT_READER),
            (0x041C, 19, READER),
            (0x0430, 12, INLINE_READER),
            (0x043E, 20, READER),
            (0x043F, 38, SECOND_READER),
            (0x0500, 4, PLAIN_READER),
        )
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

    def test_oracle_opcode_catalog_covers_expanded_batch_and_names(self):
        self.assertEqual(ORACLE_OPCODES, tuple(sorted(set(ORACLE_OPCODES))))
        self.assertTrue(all(0 <= opcode <= 0xFFFF for opcode in ORACLE_OPCODES))
        self.assertEqual(set(ORACLE_OPCODES), set(OPCODE_NAMES))
        self.assertTrue(all(OPCODE_NAMES[opcode] for opcode in ORACLE_OPCODES))
        expected_batch = {
            0x03F2,
            0x03F8,
            0x03F9,
            0x03FA,
            0x0403,
            0x0409,
            0x040B,
            0x0416,
            0x041A,
            0x041B,
            0x0427,
            0x0428,
            0x042B,
            0x042F,
            0x0435,
            0x043E,
            0x043F,
            0x0441,
            0x0443,
            0x0444,
            0x0445,
            0x0446,
            0x0447,
            0x044B,
            0x044C,
            0x044D,
            0x048A,
        }
        self.assertTrue(expected_batch.issubset(set(ORACLE_OPCODES)))

    def test_shared_constructor_opcodes_resolve_to_identical_execute_hash(self):
        compact, extended = self.handlers(0x043E, 0x043F)
        self.assertEqual((compact["name"], extended["name"]), ("ApplyBuffCompact", "ApplyBuffExtended"))
        self.assertNotEqual(compact["reader"], extended["reader"])
        self.assertNotEqual(compact["reader_sha256"], extended["reader_sha256"])
        self.assertEqual(
            (compact["constructor"], compact["vtable"], compact["execute"], compact["execute_sha256"]),
            (extended["constructor"], extended["vtable"], extended["execute"], extended["execute_sha256"]),
        )

    def test_stack_spills_and_clobbered_registers_are_not_vtables(self):
        adrp, add, store_obj = install(CONSTRUCTOR, TABLE)
        fn = Function(
            CONSTRUCTOR,
            (adrp, add, STR_X8_SP, LDR_X8_X1, store_obj, adrp, add, store_obj, RET),
        )
        self.assertEqual(stored_pointers(fn), [TABLE])

    def test_tbz_branch_extends_function_past_early_return(self):
        self.assertEqual(len(Image(library()).function(TBZ_EXECUTE).words), 4)

    def test_stack_protector_epilogue_stops_before_adjacent_function_and_resolves_direct_reader(self):
        fn = Image(library()).function(DIRECT_READER)
        self.assertEqual(len(fn.words), 4)
        self.assertIn(0x03E9, DIRECT_READER_OPCODES)
        [direct] = self.handlers(0x03E9)
        self.assertIsNone(direct["error"])
        self.assertEqual(direct["name"], "MatchSettings")
        self.assertIsNone(direct["constructor"])
        self.assertIsNone(direct["vtable"])
        self.assertEqual(direct["execute"], f"{DIRECT_READER:#x}")
        self.assertEqual(direct["execute_sha256"], direct["reader_sha256"])
        self.assertEqual(direct["execute_calls"], (f"{METHOD:#x}", f"{STACK_FAIL:#x}"))

    def test_resolve_input_precedence_and_opcode_bounds(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            flag_path = root / "flag.bin"
            env_path = root / "env.bin"
            default_path = root / "default.bin"
            for path in (flag_path, env_path, default_path):
                path.write_bytes(b"ok")
            with mock.patch.dict(os.environ, {"TEST_AUDIT_PATH": str(env_path)}, clear=False):
                self.assertEqual(
                    resolve_input(flag_path, "TEST_AUDIT_PATH", "--lib", default_path), flag_path
                )
                self.assertEqual(
                    resolve_input(None, "TEST_AUDIT_PATH", "--lib", default_path), env_path
                )
            with mock.patch.dict(os.environ, {}, clear=True):
                self.assertEqual(
                    resolve_input(None, "TEST_AUDIT_PATH", "--lib", default_path), default_path
                )
                with self.assertRaises(AuditInputError):
                    resolve_input(None, "TEST_AUDIT_PATH", "--lib", root / "missing.bin")
        with self.assertRaises(argparse.ArgumentTypeError):
            parse_opcode("0x10000")
        with self.assertRaises(argparse.ArgumentTypeError):
            parse_opcode("-1")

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

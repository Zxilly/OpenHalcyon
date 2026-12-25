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
    decode_site_pointers,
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
DECODE_SITE_CTOR = 0x17D0
DECODE_SITE_GOT = 0x17E0
GOT_ENTRY = 0x2220
GOT_BASE = 0x3000
TABLE = 0x3010
BASE_TABLE = 0x3110
RET = 0xD65F03C0
NOP = 0xD503201F
B_NE_PLUS_8 = 0x54000041
LDR_X8_X1 = 0xF9400028
STR_X8_SP = 0xF90003E8
STR_X8_SP_10 = 0xF9000BE8


def branch(address, target, link=True):
    return (0x94000000 if link else 0x14000000) | ((target - address) // 4 & 0x03FFFFFF)


def install(address, table):
    """ADRP x8; ADD x8, x8, #low; STR x8, [x0]"""
    pages = (table >> 12) - (address >> 12)
    return [0x90000008 | (pages & 3) << 29 | (pages >> 2 & 0x7FFFF) << 5, 0x91000108 | (table & 0xFFF) << 10, 0xF9000008]


def got_install_stack(address, got_entry, addend):
    """ADRP x8; LDR x8, [x8, #page_off]; ADD x8, x8, #addend; STR x8, [sp, #0x10]"""
    pages = (got_entry >> 12) - (address >> 12)
    adrp = 0x90000008 | (pages & 3) << 29 | (pages >> 2 & 0x7FFFF) << 5
    ldr = 0xF9400108 | (((got_entry & 0xFFF) // 8) << 10)
    add = 0x91000108 | (addend & 0xFFF) << 10
    return [adrp, ldr, add, STR_X8_SP_10]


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
    # Dispatcher arm calling a constructor before tail-branching to shared dispatch (e.g. 0x0490).
    place(DECODE_SITE_CTOR, [branch(DECODE_SITE_CTOR, CONSTRUCTOR), branch(DECODE_SITE_CTOR + 4, PLAIN_READER, link=False)])
    # Dispatcher arm loading a GOT vtable base + 0x10 and storing to [sp, #0x10] (e.g. 0x048F).
    place(
        DECODE_SITE_GOT,
        [
            *got_install_stack(DECODE_SITE_GOT, GOT_ENTRY, 0x10),
            branch(DECODE_SITE_GOT + 16, PLAIN_READER, link=False),
        ],
    )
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
    audit["0x048f"] = {"rx": {"size": 4, "reader": f"{PLAIN_READER:#x}", "decode_site": f"{DECODE_SITE_GOT:#x}"}}
    audit["0x0490"] = {"rx": {"size": 12, "reader": f"{PLAIN_READER:#x}", "decode_site": f"{DECODE_SITE_CTOR:#x}"}}
    relocations = {
        f"{target:#x}": [f"{table + EXECUTE_SLOT * 8:#x}"]
        for target, table in ((EXECUTE, TABLE), (BASE_EXECUTE, BASE_TABLE))
    }
    relocations[f"{GOT_BASE:#x}"] = [f"{GOT_ENTRY:#x}"]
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

    def test_oracle_opcode_catalog_covers_all_122_rx_opcodes_and_direct_readers(self):
        self.assertEqual(len(ORACLE_OPCODES), 122)
        self.assertEqual(ORACLE_OPCODES, tuple(sorted(set(ORACLE_OPCODES))))
        self.assertTrue(all(0 <= opcode <= 0xFFFF for opcode in ORACLE_OPCODES))
        self.assertEqual(set(ORACLE_OPCODES), set(OPCODE_NAMES))
        self.assertTrue(all(OPCODE_NAMES[opcode] for opcode in ORACLE_OPCODES))
        self.assertEqual(len(DIRECT_READER_OPCODES), 25)
        self.assertTrue(DIRECT_READER_OPCODES.issubset(set(ORACLE_OPCODES)))
        expected_vtable_wave5 = {
            0x03EF,
            0x03F0,
            0x03F1,
            0x03FC,
            0x03FD,
            0x03FE,
            0x03FF,
            0x0400,
            0x0401,
            0x0404,
            0x0405,
            0x0408,
            0x040A,
            0x0417,
            0x0418,
            0x0420,
            0x0422,
            0x0425,
            0x0437,
            0x0439,
            0x043B,
            0x0442,
            0x044E,
            0x044F,
            0x0473,
            0x0475,
            0x0476,
            0x0477,
            0x047D,
            0x047E,
            0x0482,
            0x0483,
            0x0487,
            0x0488,
            0x0489,
            0x048B,
            0x048F,
            0x0490,
        }
        expected_direct_wave5 = {
            0x0000,
            0x0006,
            0x03EA,
            0x03EB,
            0x03EC,
            0x03ED,
            0x0451,
            0x0452,
            0x0453,
            0x0454,
            0x0459,
            0x045A,
            0x045B,
            0x045C,
            0x046C,
            0x046F,
            0x0470,
            0x0471,
            0x0479,
            0x047C,
            0x047F,
            0x0480,
            0x048D,
        }
        self.assertTrue(expected_vtable_wave5.issubset(set(ORACLE_OPCODES) - DIRECT_READER_OPCODES))
        self.assertTrue(expected_direct_wave5.issubset(DIRECT_READER_OPCODES))

    def test_decode_site_fallback_resolves_ctor_and_got_inline_vtable(self):
        reject_buy, swap_target = self.handlers(0x048F, 0x0490)
        self.assertIsNone(reject_buy["error"])
        self.assertEqual(
            (reject_buy["name"], reject_buy["constructor"], reject_buy["vtable"], reject_buy["execute"]),
            ("RejectBuyItem", f"{DECODE_SITE_GOT:#x}", f"{TABLE:#x}", f"{EXECUTE:#x}"),
        )
        self.assertIsNone(swap_target["error"])
        self.assertEqual(
            (swap_target["name"], swap_target["constructor"], swap_target["vtable"], swap_target["execute"]),
            ("BroadcastSwapTarget", f"{CONSTRUCTOR:#x}", f"{TABLE:#x}", f"{EXECUTE:#x}"),
        )
        # Unrelocated loads inside decode_site_pointers clobber registers cleanly without emitting bogus pointers.
        block = Function(DECODE_SITE_GOT, tuple(got_install_stack(DECODE_SITE_GOT, GOT_ENTRY, 0x10)))
        self.assertEqual(decode_site_pointers(block, {}), [])
        self.assertEqual(decode_site_pointers(block, {GOT_ENTRY: GOT_BASE}), [TABLE])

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

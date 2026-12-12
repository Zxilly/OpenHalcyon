import struct
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from verify_cast_energy import audit, audit_path


def hero(template, actor):
    return 0x03F3, struct.pack(">I4xI34x", template, actor)


def target(actor, selector):
    return 0x0415, struct.pack(">IIB5x", actor, 0xFFFFFFFF, selector)


def point(actor, selector):
    return 0x0416, struct.pack(">I12xB5x", actor, selector)


def debit(actor=1502, value=-80.0, resource=2, mode=0, flag=1, aux=0):
    return 0x041D, struct.pack(">IfBBBB2x", actor, value, resource, mode, flag, aux)


def rows(result, actor):
    return {r.play: r for r in result.coverage if r.actor == actor}


# ff8a37e1 #6021 and #6466, independent of the Rust costs and serializers.
LYRA = hero(269, 1502)
DEBIT = 0x041D, bytes.fromhex("000005dec2a00000020001000000")
SIGIL = 0x0416, bytes.fromhex("000005dec0949282352129b4402508f7000000000000")
STOP = 0x03FB, bytes.fromhex("000005debfbf3fab3d192e1f4111239a000000000000")
BULWARK = 0x0415, bytes.fromhex("000005deffffffff020000000000")


class CastEnergy(unittest.TestCase):
    def test_reference_direct_stopped_and_missing_form(self):
        result = audit(iter([LYRA, DEBIT, SIGIL, DEBIT, STOP, BULWARK]))
        self.assertFalse(result.issues)
        self.assertEqual(
            result.pairs, {(269, "Point/0", "direct"): 1, (269, "Target/2", "stop"): 1}
        )
        coverage = rows(result, 1502)
        self.assertIsNone(coverage["Point/0"].first)
        self.assertEqual(coverage["Target/2"].slot, "B")
        self.assertEqual(coverage["Point/3"].reason, "missing cast")
        self.assertEqual(coverage["Point/3"].casts, 0)
        self.assertIsNone(coverage["Point/3"].first)

    def test_amael_corrected_charge_requires_same_actor_and_horizontal_position(self):
        # 8033dd36 #3843..3846
        charge = [
            hero(925, 1504),
            (0x041D, bytes.fromhex("000005e0c2480000020001000000")),
            (0x03FB, bytes.fromhex("000005e0c14b23fb3d192e1f401cf960000000000000")),
            (0x042E, bytes.fromhex("000005e0c14b23fb401cf9600000")),
            (0x0415, bytes.fromhex("000005e0ffffffff000000000000")),
        ]
        self.assertEqual(audit(charge).pairs, {(925, "Target/0", "stop+correction"): 1})
        for offset in (3, 7, 11, 13):
            bad = bytearray(charge[3][1])
            bad[offset] ^= 1
            result = audit([*charge[:3], (0x042E, bad), charge[-1]])
            self.assertEqual(sum(result.issues.values()), 1)
        self.assertTrue(audit([*charge[:2], *charge[3:]]).issues)
        self.assertTrue(audit([*charge[:4], target(1504, 2)]).issues)
        self.assertEqual(
            audit([*charge[:2], charge[-1]]).pairs[(925, "Target/0", "direct")], 1
        )

    def test_wrong_resource_flags_actor_amount_padding_and_gaps_fail(self):
        for wrong in (
            debit(actor=1501),
            debit(resource=3),
            debit(mode=1),
            debit(flag=0),
            debit(aux=1),
            debit(value=0),
            debit(value=10),
            debit(value=float("-inf")),
            debit(value=float("nan")),
            (0x041D, DEBIT[1][:-1]),
            (0x041D, DEBIT[1][:-1] + b"\x01"),
        ):
            with self.subTest(wrong=wrong):
                result = audit([LYRA, wrong, SIGIL])
                self.assertFalse(result.pairs)
                self.assertEqual(sum(result.issues.values()), 1)
                self.assertEqual(rows(result, 1502)["Point/0"].first, 3)
                self.assertIn("actor 1502", result.first_error)
        for gap in (
            (0x03FB, STOP[1][:3] + b"\x01" + STOP[1][4:]),
            (0x03FB, b""),
            (0xFFFF, b""),
        ):
            self.assertTrue(audit([LYRA, DEBIT, gap, BULWARK]).issues)
        self.assertTrue(audit([LYRA, DEBIT, SIGIL, SIGIL]).issues)
        self.assertTrue(audit([LYRA, DEBIT, STOP, STOP, BULWARK]).issues)

    def test_attack_payments_cannot_pay_for_the_next_cast(self):
        # ff8a37e1 #7924..7925 and #9698..9699
        attacks = [
            LYRA,
            hero(413, 1504),
            (0x041D, bytes.fromhex("000005dec182cccd020001000000")),
            (0x040D, bytes.fromhex("000013754a1db8d60000000000401212100000000000")),
            (0x043E, bytes.fromhex("000007d7000005e03c0000001409003f000000000000")),
            (0x041D, bytes.fromhex("000005e0c32a0000020001000000")),
        ]
        result = audit(attacks)
        self.assertEqual(result.excluded, {"Lyra heavy": 1, "Varya basic": 1})
        self.assertFalse(result.issues)
        self.assertFalse(result.pairs)
        self.assertTrue(audit([*attacks[:4], BULWARK]).issues)
        self.assertTrue(audit([*attacks, point(1504, 0)]).issues)

    def test_unobserved_forms_are_reported_without_assuming_a_cost(self):
        result = audit(
            [
                LYRA,
                hero(436, 1503),
                hero(413, 1504),
                hero(409, 1505),
                target(1502, 1),
                target(1503, 4),
                point(1504, 7),
                point(1505, 0),
                target(1502, 0),
                target(1502, 8),
                target(1504, 13),
                debit(value=-160),
                SIGIL,
            ]
        )
        self.assertFalse(result.issues)
        self.assertEqual(sum(result.pairs.values()), 1)
        self.assertEqual(rows(result, 1502)["Target/1"].reason, "sigil detonation")
        self.assertIn("talent", rows(result, 1503)["Target/4"].reason)
        self.assertEqual(rows(result, 1504)["Point/7"].reason, "charged move")
        self.assertEqual(rows(result, 1505)["Point/0"].reason, "no original cast")
        self.assertEqual(rows(result, 1502)["Target/0"].reason, "no original cast form")
        self.assertNotIn("Target/8", rows(result, 1502))
        self.assertNotIn("Target/13", rows(result, 1504))
        self.assertIn("1502 Point/0 unobserved fee 160", result.uncovered)

    def test_fee_evidence_is_scoped_to_exact_form_and_separate_from_structure(self):
        result = audit(
            [
                LYRA,
                hero(420, 1501),
                DEBIT,
                SIGIL,  # ff8a37e1 A 80
                debit(value=-160),
                SIGIL,  # unobserved A amount
                debit(value=-90),
                SIGIL,  # 90 only recorded on B
                debit(value=-90),
                BULWARK,
                debit(1501, -20),
                point(1501, 0),  # Kinetic, no reference cast
                debit(value=-80, flag=0),
                SIGIL,  # known amount, invalid flags
            ]
        )
        sigil = rows(result, 1502)["Point/0"]
        self.assertEqual(
            (sigil.casts, sigil.paired, sigil.observed, sigil.novel), (4, 3, 1, 2)
        )
        self.assertEqual(sigil.first, 14)
        self.assertEqual(rows(result, 1502)["Target/2"].observed, 1)
        kinetic = rows(result, 1501)["Point/0"]
        self.assertEqual(
            (kinetic.paired, kinetic.unverified, kinetic.observed, kinetic.novel),
            (0, 1, 0, 0),
        )
        self.assertEqual(sum(result.pairs.values()), 4)
        self.assertEqual(result.issues, {"invalid debit mode or flags": 1})
        self.assertNotIn("1501 unpaired negative energy", result.uncovered)

    def test_unfiltered_live_vgr_keeps_aral_scene_and_record_indices(self):
        scene = 0x046F, b"*GameMode_Aral_Casual*".ljust(70, b"\0")
        events = [
            scene,
            *(hero(t, 1500 + i) for i, t in enumerate((273, 268, 269, 409, 413, 275))),
            DEBIT,
            STOP,
            BULWARK,
            (0xFFFF, b""),
            SIGIL,
        ]
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "live.vgr"
            path.write_bytes(
                b"".join(
                    struct.pack(">fIH", i / 20, len(body) + 2, op) + body
                    for i, (op, body) in enumerate(events)
                )
            )
            result = audit_path(path)
            self.assertEqual(result.issues, Counter({"missing cast energy debit": 1}))
            self.assertEqual(rows(result, 1502)["Point/0"].first, 12)
            self.assertEqual(rows(result, 1502)["Target/2"].paired, 1)

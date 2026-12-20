import struct
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from verify_cast_energy import CAST_COLUMNS, _audit, audit, audit_path, cast_rows


def hero(template, actor, team=1):
    return 0x03F3, struct.pack(">I4xII30x", template, actor, team)


def grant(actor, selector):
    return 0x043A, struct.pack(">II6x", actor, selector)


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
        report = audit(charge)
        self.assertEqual(report.pairs, {(925, "Target/0", "stop+correction"): 1})
        cast = report.casts[0]
        self.assertEqual((cast.ordinal, cast.debit_ordinal), (5, 2))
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
        self.assertFalse(result.casts)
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
        self.assertEqual(
            [(c.ordinal, c.cost, c.evidence) for c in result.casts],
            [
                (4, 80, "observed"),
                (6, 160, "novel"),
                (8, 90, "novel"),
                (10, 90, "observed"),
                (12, 20, "unverified"),
                (14, None, "invalid"),
            ],
        )
        self.assertEqual(result.casts[2].reference_costs, (80, 100, 120, 140))
        self.assertEqual(result.casts[4].reference_costs, ())
        self.assertEqual(result.casts[5].reason, "invalid debit mode or flags")

    def test_rank_talent_and_viewer_context_use_only_preceding_evidence(self):
        # Neither a teammate's grant nor a different skill changes the A rank.
        result = audit(
            [
                (0x03E9, struct.pack(">I", 1501)),
                hero(420, 1501),
                LYRA,
                hero(440, 1503, team=2),
                DEBIT,
                SIGIL,
                grant(1501, 0),
                grant(1502, 0),
                grant(1502, 2),
                (0x0481, bytes.fromhex("000005de010a")),
                (0x0434, bytes.fromhex("000005de00000001000000000000")),
                DEBIT,
                STOP,
                BULWARK,
                grant(1502, 0),
                debit(value=-100),
                SIGIL,
                debit(1503, -35),
                target(1503, 0),
                (0x0481, bytes.fromhex("000005ddff00")),
                debit(1501, -20),
                point(1501, 0),
            ]
        )
        self.assertFalse(result.issues)
        first, stopped, second, other, own = result.casts
        self.assertIsNone(first.rank)
        self.assertIsNone(first.talent)
        self.assertEqual(
            (first.viewer, first.role, first.hero_level), (1501, "ally", 4)
        )
        self.assertEqual((stopped.rank, stopped.grant_ordinals), (1, (9,)))
        self.assertEqual((stopped.ordinal, stopped.debit_ordinal), (14, 12))
        self.assertEqual(
            (second.rank, second.total_grants, second.hero_level), (2, 3, 5)
        )
        self.assertEqual((second.op, second.selector, second.slot), ("0416", 0, "A"))
        self.assertEqual(
            (second.talent, second.talent_level, second.talent_ordinal), (1, 10, 10)
        )
        self.assertEqual((other.role, own.role), ("enemy", "self"))
        self.assertEqual((own.talent, own.talent_level, own.rank), (255, 0, 1))
        exported = [
            dict(zip(CAST_COLUMNS, values, strict=True)) for values in cast_rows(result)
        ]
        self.assertEqual(exported[0]["rank"], "")
        self.assertEqual(exported[0]["timestamp"], "")
        self.assertEqual(exported[2]["grant_ordinals"], "8,15")
        self.assertEqual(exported[2]["reference_costs"], "80,100,120,140")
        self.assertEqual(exported[4]["talent_level"], 0)

    def test_zero_cost_requires_five_valid_grants_on_the_exact_overdriven_form(self):
        for template, selector, action in (
            (285, 1, point(1502, 1)),
            (440, 0, target(1502, 0)),
        ):
            with self.subTest(template=template):
                same = grant(1502, selector)
                opening = [hero(template, 1502), *([same] * 4)]
                full = [*opening, same]
                result = audit([*full, action, STOP, action])
                self.assertFalse(result.issues)
                self.assertFalse(result.pairs)
                self.assertEqual(
                    [(c.cost, c.debit_ordinal, c.evidence) for c in result.casts],
                    [(0, None, "free")] * 2,
                )
                row = next(row for row in result.coverage if row.casts)
                self.assertEqual(
                    (row.free, row.casts, row.paired, row.observed), (2, 2, 0, 0)
                )
                for extra in (
                    [],
                    [grant(1501, selector)],
                    [grant(1502, 2)],
                    [(same[0], same[1][:-1] + b"\x01")],
                    [same, same],
                ):
                    bad = audit([*opening, *extra, action])
                    self.assertEqual(bad.issues, {"missing cast energy debit": 1})
                bad = audit([*full, DEBIT, STOP, action])
                self.assertEqual(bad.issues, {"unexpected debit on free cast": 1})
                self.assertEqual(
                    (bad.casts[0].cost, bad.casts[0].evidence), (80, "invalid")
                )
                self.assertFalse(bad.pairs)
                self.assertTrue(audit([*full, debit(flag=0), action]).issues)
        self.assertTrue(audit([LYRA, *([grant(1502, 0)] * 5), SIGIL]).issues)

    def test_regeneration_can_precede_only_a_confirmed_free_cast(self):
        # Local b98d3255. Positive HP and energy at 397.0s, Inara A at 397.1s.
        health = 0x041D, bytes.fromhex("000005df40fe6666000001000000")
        energy = 0x041D, bytes.fromhex("000005df407b851e020001000000")
        cast = 0x0415, bytes.fromhex("000005dfffffffff000000000000")
        opening = [hero(440, 1503), *([grant(1503, 0)] * 5)]
        report = audit([*opening, health, energy, cast])
        self.assertFalse(report.issues)
        self.assertEqual(rows(report, 1503)["Target/0"].free, 1)
        self.assertIsNone(report.casts[0].debit_ordinal)
        self.assertEqual(report.casts[0].cost, 0)
        self.assertEqual(
            audit([*opening[:-1], energy, cast]).issues, {"invalid debit amount": 1}
        )
        for bad in (
            debit(1503, -3.93),
            debit(1503, 0),
            debit(1503, float("inf")),
            debit(1503, float("nan")),
            debit(1503, 3.93, flag=0),
            debit(1502, 3.93),
        ):
            with self.subTest(packet=bad):
                invalid = audit([*opening, bad, cast])
                self.assertEqual(sum(invalid.issues.values()), 1)
                self.assertEqual(invalid.casts[0].evidence, "invalid")

    def test_live_costs_and_auxiliary_actions_cannot_cross_ticks(self):
        # Local b98d3255. The previous frame ends with someone else's
        # regeneration. Inara's rank 5 A needs no debit at 347.10 s.
        full = [hero(440, 1503), *([grant(1503, 0)] * 5)]
        regen = 0x041D, bytes.fromhex("000005e040ec28f7020001000000")
        action = target(1503, 0)

        def report(early, late):
            return _audit([
                *((op, body, 347.05) for op, body in early),
                *((op, body, 347.10) for op, body in late),
            ])

        free = report([*full, regen], [action])
        self.assertFalse(free.issues)
        self.assertEqual(free.casts[0].evidence, "free")
        self.assertIsNone(free.casts[0].debit_ordinal)
        self.assertEqual(report(full, [regen, action]).issues, {"wrong debit actor": 1})
        for early, late in (
            ([LYRA, DEBIT], [SIGIL]),
            ([LYRA, DEBIT], [STOP, BULWARK]),
            ([LYRA, DEBIT, STOP], [BULWARK]),
        ):
            with self.subTest(early=early):
                bad = report(early, late)
                self.assertEqual(bad.issues, {"missing cast energy debit": 1})
                self.assertEqual(bad.uncovered["1502 unpaired negative energy"], 1)
                self.assertIsNone(bad.casts[0].debit_ordinal)
        self.assertEqual(report([LYRA], [DEBIT, STOP, BULWARK]).casts[0].debit_ordinal, 2)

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
                    struct.pack(">fIH", (9 if 7 <= i <= 9 else i) / 20, len(body) + 2, op) + body
                    for i, (op, body) in enumerate(events)
                )
            )
            result = audit_path(path)
            self.assertEqual(result.issues, Counter({"missing cast energy debit": 1}))
            self.assertEqual(rows(result, 1502)["Point/0"].first, 12)
            self.assertEqual(rows(result, 1502)["Target/2"].paired, 1)
            self.assertEqual(result.casts[0].ordinal, 10)
            self.assertAlmostEqual(result.casts[0].timestamp, 0.45)
            self.assertEqual(result.casts[1].ordinal, 12)
            original = path.read_bytes()
            for bad in [0.5, 0.56, float("nan")]:
                path.write_bytes(original + struct.pack(">fIH", bad, 2, 0xFFFF))
                with self.subTest(time=bad), self.assertRaisesRegex(ValueError, "invalid frame time"):
                    audit_path(path)
            path.write_bytes(original[:-1])
            with self.assertRaisesRegex(ValueError, "incomplete reference chunk"):
                audit_path(path)
            # Keep ordinals and the clock across physical chunk boundaries.
            path.rename(Path(tmp) / "00000000.vgr").write_bytes(original)
            tail = Path(tmp) / "00000001.vgr"
            tail.write_bytes(struct.pack(">fIH", 0.55, 2, 0xFFFF))
            self.assertEqual(audit_path(Path(tmp)).casts, result.casts)
            tail.write_bytes(struct.pack(">fIH", 0.5, 2, 0xFFFF))
            with self.assertRaisesRegex(ValueError, "invalid frame time"):
                audit_path(Path(tmp))

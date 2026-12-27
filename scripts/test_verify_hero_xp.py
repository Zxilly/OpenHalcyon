"""Independent XP words and level-order fixtures from public gameplay messages."""

import struct
import unittest

from hero_event_report import ARAL_FRAME_BYTES
from verify_hero_xp import Kill, Totals, check
from verify_wire_contract import RISE_SOLO_MODE


def resource(hex_body):
    return 0x041D, bytes.fromhex(hex_body)


VARYA = 0x03F3, struct.pack(">I4xI", 413, 1504)
PAYMENT = [
    resource("000005e03fc00000060000000000"),
    resource("000005e03e3851eb080001000000"),
]
ENERGY = resource("000005e040c3b22d020001000000")
UP = 0x0434, bytes.fromhex("000005e000000001000000000000")


class HeroXpTests(unittest.TestCase):
    def test_rise_varya_matching_checkpoint_preserves_fraction_until_next_pulse(self):
        # +1219 Very Hard, 430.00 s. Reconstruct the low bits from 23
        # wire pulses. Resetting the balance at the checkpoint would make
        # the 433.90 s pulse eligible instead of the 434.00 s pulse.
        def snapshot(word):
            return 0x03F3, struct.pack(">I4xI282xf20xI", 413, 1508, 5, word)

        pair = [
            resource("000005e43e99999a060000000000"),
            resource("000005e43d75c290080001000000"),
        ]
        up = 0x0434, bytes.fromhex("000005e400000001000000000000")
        start = [(0x046F, RISE_SOLO_MODE), snapshot(0x430047AE), *(pair * 23)]
        for checkpoint in ([], [snapshot(0x4301A8F6)]):
            prefix = [*start, *checkpoint, *(pair * 40)]
            result = check([*prefix, *pair, up], aral=False)
            self.assertEqual((result.levels, result.payments), (1, 64))
            with self.assertRaisesRegex(ValueError, "without eligible"):
                check([*prefix, up], aral=False)
            with self.assertRaisesRegex(ValueError, "missing payment-triggered"):
                check([*prefix, *pair, *pair, up], aral=False)
        # Even a one-ULP change establishes a new baseline.
        changed = [*start, snapshot(0x4301A8F7), *(pair * 40)]
        self.assertEqual(check([*changed, up], aral=False).levels, 1)
        with self.assertRaisesRegex(ValueError, "missing payment-triggered"):
            check(changed, aral=False)

    def test_inara_1219_checks_the_exact_pulse_after_crossing_212(self):
        # Easy actor 1502. With retail credit order, the 910 s word
        # advances to exactly 209 at 920 s. The old carry is four ULP
        # lower and would defer 0434 from 925 s to 926 s. The 920 s
        # payment is the first one after the checkpoint.
        def snapshot(word):
            return 0x03F3, struct.pack(">I4xI282xf20xI", 440, 1502, 10, word)

        pair = [
            resource("000005de40400000060000000000"),
            resource("000005de3f19999a080001000000"),
        ]
        up = 0x0434, bytes.fromhex("000005de00000001000000000000")
        start = [(0x046F, RISE_SOLO_MODE), snapshot(0x434AFFFC), *(pair * 10)]
        for checkpoint in ([], [snapshot(0x43510000)]):
            prefix = [*start, *checkpoint, *(pair * 5)]
            self.assertEqual(check([*prefix, *pair, up], aral=False).levels, 1)
            with self.assertRaisesRegex(ValueError, "without eligible"):
                check([*prefix, up], aral=False)
            with self.assertRaisesRegex(ValueError, "missing payment-triggered"):
                check([*prefix, *pair, *pair, up], aral=False)
        lower = [*start, snapshot(0x4350FFFC), *(pair * 6)]
        with self.assertRaisesRegex(ValueError, "without eligible"):
            check([*lower, up], aral=False)
        self.assertEqual(check([*lower, *pair, up], aral=False).levels, 1)

    def test_rise_rounds_the_credit_before_deducting_the_level_cost(self):
        # c65272bb actor 1517, chunks 7–8. Ten passive credits, then
        # 0434 leave 0x3f7ffe00. Two more payments and a synthetic award
        # distinguish that carry from subtract-first at the next level.
        pair = [
            resource("000005ed40400000060000000000"),
            resource("000005ed3f19999a080001000000"),
        ]
        up = 0x0434, bytes.fromhex("000005ed00000001000000000000")
        start = [
            (0x046F, RISE_SOLO_MODE),
            (0x03F3, struct.pack(">I4xI282xf20xI", 397, 1517, 1, 0x427BFFFB)),
            *(pair * 10),
            up,
        ]
        snapshot = 0x03F3, struct.pack(">I4xI282xf20xI", 397, 1517, 2, 0x3F7FFE00)
        for checkpoint in ([], [snapshot]):
            prefix = [*start, *checkpoint, *pair, *pair]
            award = resource("000005ed42a3999d080001000000")
            larger = resource("000005ed42a3999e080001000000")
            result = check([*prefix, award, *pair, *pair, up], aral=False)
            self.assertEqual((result.levels, result.payments), (2, 14))
            with self.assertRaisesRegex(ValueError, "without eligible"):
                check([*prefix, award, *pair, up], aral=False)
            with self.assertRaisesRegex(ValueError, "missing payment-triggered"):
                check([*prefix, larger, *pair, *pair, up], aral=False)

    def test_aral_finishes_after_shatter_pay_xp_without_kill_credit(self):
        # Advance the two participants from the join level to the levels
        # observed at each 0430. The death and XP bodies are unmodified.
        def hero(actor, level):
            yield 0x03F3, struct.pack(">I4xI", 273, actor)
            for _ in range(4, level):
                yield 0x041D, struct.pack(">IfBxB3x", actor, 200, 8, 1)
                yield 0x041D, struct.pack(">IfB5x", actor, 15, 6)
                yield 0x041D, struct.pack(">IfBxB3x", actor, 1.8, 8, 1)
                yield 0x0434, struct.pack(">II6x", actor, 1)

        shatter = 0x0452, bytes(6)
        for victim, killer, death, xp in (
            # ARAL 06, 0430 at record 22575. Actor 1505 receives 19.14.
            (
                (1500, 7),
                (1505, 6),
                "000005dc000005e1000000000000",
                "000005e141991eb9080001000000",
            ),
            # ARAL 07, 0430 at record 53471. Actor 1503 receives 8.58.
            (
                (1502, 9),
                (1503, 10),
                "000005de000005df000000000000",
                "000005df410947ae080001000000",
            ),
        ):
            with self.subTest(killer=killer):
                prefix = [*hero(*victim), *hero(*killer)]
                finish = 0x0430, bytes.fromhex(death)
                award = resource(xp)
                totals = check([*prefix, shatter, finish, award], aral=True)
                self.assertEqual(
                    (totals.groups, totals.awards, totals.unmatched), (0, 0, 0)
                )
                self.assertEqual(
                    (totals.post_shatter_groups, totals.post_shatter_awards), (1, 1)
                )
                # Neither a missing nor a late marker excuses a missing 041D/9.
                for gap in ([], [shatter]):
                    normal = check([*prefix, finish, *gap, award], aral=True)
                    self.assertEqual(
                        (normal.unmatched, normal.post_shatter_groups), (1, 0)
                    )
                altered = bytearray(award[1])
                altered[7] ^= 1
                with self.assertRaisesRegex(ValueError, "kill XP"):
                    check([*prefix, shatter, finish, (0x041D, altered)], aral=True)

    def test_shatter_marker_requires_valid_padding_and_freezes_kill_streak(self):
        shatter = 0x0452, bytes(6)
        # Both the preview reader and the live ARAL filter use this table.
        self.assertEqual(ARAL_FRAME_BYTES[shatter[0]], 8)
        prefix = [VARYA, (0x03F3, struct.pack(">I4xI", 273, 1500)), *PAYMENT]
        for markers in (
            [(0x0452, bytes(5))],
            [(0x0452, b"\x01" + bytes(5))],
            [shatter, shatter],
        ):
            with self.assertRaisesRegex(ValueError, "invalid crystal shatter"):
                check([*prefix, *markers], aral=True)
        death = 0x0430, bytes.fromhex("000005dc000005e0000000000000")
        run = resource("000005e03f800000090001000000")
        with self.assertRaisesRegex(ValueError, "kill streak after crystal"):
            check([*prefix, shatter, death, run], aral=True)
        # A passive XP pulse alone cannot be counted as the death award.
        totals = check([*prefix, shatter, death, *PAYMENT], aral=True)
        self.assertEqual((totals.unmatched, totals.post_shatter_awards), (1, 0))

    def test_shared_xp_after_shatter_still_checks_finisher_and_helper_order(self):
        # Hosted 8033dd36 also shows three recipients after 0452. Rebase
        # all levels to four so each share is 9.6 * 1.2 / 3.
        prefix = [
            VARYA,
            *(
                (0x03F3, struct.pack(">I4xI", 273, actor))
                for actor in (1500, 1502, 1505)
            ),
            *PAYMENT,
            (0x0452, bytes(6)),
            (0x0430, bytes.fromhex("000005e1000005e0000000000000")),
        ]
        first = resource("000005e04075c291080001000000")
        second = resource("000005de4075c291080001000000")
        third = resource("000005dc4075c291080001000000")
        totals = check([*prefix, first, second, third], aral=True)
        self.assertEqual(
            (totals.post_shatter_groups, totals.post_shatter_awards), (1, 3)
        )
        for wrong in (
            (second, first, third),
            (first, third, second),
            (first, second, second),
        ):
            with self.assertRaisesRegex(ValueError, "XP order"):
                check([*prefix, *wrong], aral=True)

    def test_varya_fractional_xp_at_a_level_boundary(self):
        # rise28 actor 1508, 1020.0 s baseline. Before the 1027.1 s
        # payment the balance is 196.00006. Rounding all 71 increments
        # individually would leave just 195.99989 and miss the level.
        pair = [
            resource("000005e43e99999a060000000000"),
            resource("000005e43d75c290080001000000"),
        ]
        up = 0x0434, bytes.fromhex("000005e400000001000000000000")
        prefix = [
            (0x046F, RISE_SOLO_MODE),
            (0x03F3, struct.pack(">I4xI282xf20xI", 413, 1508, 9, 0x4335A8FA)),
            *(pair * 63),
            resource("000005e4412147af080001000000"),
            *(pair * 8),
        ]
        result = check([*prefix, *pair, up], aral=False)
        self.assertEqual((result.levels, result.payments), (1, 72))
        with self.assertRaisesRegex(ValueError, "without eligible"):
            check([*prefix, up], aral=False)
        with self.assertRaisesRegex(ValueError, "missing payment-triggered"):
            check([*prefix, *pair, *pair, up], aral=False)
        # Five ULP less at the declaration leaves the balance below 196.
        prefix[1] = (0x03F3, struct.pack(">I4xI282xf20xI", 413, 1508, 9, 0x4335A8F5))
        with self.assertRaisesRegex(ValueError, "without eligible"):
            check([*prefix, *pair, up], aral=False)
        self.assertEqual(check([*prefix, *pair, *pair, up], aral=False).levels, 1)

    def test_aral_uses_the_previous_balance_even_with_intervening_awards(self):
        over = resource("000005e042b40000080001000000")  # +90 XP
        extra = resource("000005e04099999a080001000000")  # +4.8 XP
        prefix = [VARYA, over, extra]
        for energy in ([], [ENERGY]):
            result = check([*prefix, *PAYMENT, *energy, UP], aral=True)
            self.assertEqual((result.levels, result.payments), (1, 1))
        with self.assertRaisesRegex(ValueError, "without eligible"):
            check([*prefix, UP, *PAYMENT], aral=True)
        with self.assertRaisesRegex(ValueError, "missing payment-triggered"):
            check([*prefix, *PAYMENT, ENERGY, ENERGY, UP], aral=True)
        with self.assertRaisesRegex(ValueError, "missing payment-triggered"):
            check([*prefix, *PAYMENT], aral=True)

    def test_rise_redeclaration_replaces_the_balance(self):
        def snapshot(xp):
            return 0x03F3, struct.pack(">I4xI282xf20xf", 413, 1504, 1, xp)

        payment = [
            resource("000005e03e99999a060000000000"),
            resource("000005e03d75c290080001000000"),
        ]
        prefix = [(0x046F, RISE_SOLO_MODE), snapshot(0), snapshot(67.95), *payment]
        result = check([*prefix, *payment, UP], aral=False)
        self.assertEqual((result.levels, result.payments), (1, 2))
        with self.assertRaisesRegex(ValueError, "without eligible"):
            check([*prefix, UP], aral=False)
        with self.assertRaisesRegex(ValueError, "invalid XP delta"):
            check([*prefix, resource("000005e03d75c290080000000000")], aral=False)

    def test_rise_checkpoint_preserves_a_level_before_respawn(self):
        # Solo Rise, actor 1520. Start at the 100.029 s checkpoint after
        # 0430 and keep the XP word, death state and two passive payments.
        def snapshot(state):
            return 0x03F3, struct.pack(
                ">I4xI282xf20xI8xI", 268, 1520, 1, 0x4286FFF9, state
            )

        payment = [
            resource("000005f040400000060000000000"),
            resource("000005f03f19999a080001000000"),
        ]
        up = 0x0434, bytes.fromhex("000005f000000001000000000000")
        respawn = 0x0432, bytes.fromhex("000005f042bc000000000000c0c00000000000000000")
        for before, after, expected in (
            ([snapshot(1)], [respawn], 1),
            ([snapshot(2)], [], 1),
            ([snapshot(1), snapshot(0)], [], 0),
            ([snapshot(1), respawn], [], 0),
        ):
            result = check(
                [(0x046F, RISE_SOLO_MODE), *before, *payment, *payment, up, *after],
                aral=False,
            )
            self.assertEqual((result.levels, result.fallen_levels), (1, expected))
            self.assertEqual(result.fallen_awards, 0)

    def test_direct_credits_do_not_include_tower_or_passive_rewards(self):
        victim = 0x03F3, struct.pack(">I4xI", 273, 1500)
        death = 0x0430, bytes.fromhex("000005dc000005e0000000000000")
        tower = 0x0430, bytes.fromhex("000005dc00000836000000000000")
        run = resource("000005e03f800000090001000000")
        award = resource("000005e04119999a080001000000")
        prefix = [VARYA, victim, tower, run, award, death, run]
        result = check([*prefix, award, *PAYMENT], aral=True)
        self.assertEqual((result.groups, result.awards, result.unmatched), (1, 1, 0))
        with self.assertRaisesRegex(ValueError, "missing direct kill XP"):
            check([*prefix, *PAYMENT], aral=True)
        with self.assertRaisesRegex(ValueError, "kill XP"):
            check(
                [*prefix, resource("000005e042b40000080001000000"), *PAYMENT], aral=True
            )

    def test_aral_fallen_finisher_gains_xp_and_can_level_before_respawn(self):
        # As in ARAL 00 #55265, the death precedes the return kill. Set
        # both levels to four and leave 5 XP to cross the threshold.
        victim = 0x03F3, struct.pack(">I4xI", 273, 1500)
        fallen = 0x0430, bytes.fromhex("000005e0000007d7000000000000")
        dead = 0x0431, bytes.fromhex("000005e00000")
        respawn = 0x0432, struct.pack(">I18x", 1504)
        self.assertEqual(ARAL_FRAME_BYTES[respawn[0]], 24)
        finish = 0x0430, bytes.fromhex("000005dc000005e0000000000000")
        prefix = [VARYA, victim, resource("000005e042aa0000080001000000"), fallen, dead]
        credit = [finish, resource("000005e03f800000090001000000")]
        award = resource("000005e04119999a080001000000")
        for gap, expected in (([], 1), ([respawn], 0)):
            result = check([*prefix, *gap, *credit, award, *PAYMENT, UP], aral=True)
            self.assertEqual((result.awards, result.levels), (1, 1))
            self.assertEqual(
                (result.fallen_awards, result.fallen_levels), (expected, expected)
            )
        with self.assertRaisesRegex(
            ValueError, "missing direct kill XP for actor 1504"
        ):
            check([*prefix, *credit, *PAYMENT], aral=True)
        with self.assertRaisesRegex(
            ValueError, "missing direct kill XP for actor 1504"
        ):
            check(
                [*prefix, *credit, resource("000005dc4119999a080001000000"), *PAYMENT],
                aral=True,
            )

    def test_credited_tower_finish_uses_kill_attribute_and_smaller_shared_pool(self):
        # 8033dd36 record 35862. Here the levels are remapped to
        # the join level for the preview reader. 9.6 * 1.1 / 2 = 5.28.
        prefix = [
            VARYA,
            (0x03F3, struct.pack(">I4xI", 273, 1503)),
            (0x03F3, struct.pack(">I4xI", 249, 1505)),
            (0x0430, bytes.fromhex("000005e0000007dc000000000000")),
            (0x041C, bytes.fromhex("000005dfffffffff3f80000029000000000000000000")),
            resource("000005df3f800000090001000000"),
        ]
        payouts = [
            resource("000005e140a8f5c3080001000000"),
            resource("000005df40a8f5c3080001000000"),
        ]
        totals = check([*prefix, *payouts, *PAYMENT], aral=True)
        self.assertEqual((totals.groups, totals.awards), (1, 2))
        # ARAL 08 #26972 pays a nearby seat alone. The hero credited for
        # a tower's final hit can receive only gold when out of XP range.
        other = resource("000005e14119999a080001000000")
        self.assertEqual(check([*prefix, other, *PAYMENT], aral=True).awards, 1)
        isolated = check([*prefix, *PAYMENT], aral=True)
        self.assertEqual((isolated.npc_credits_without_xp, isolated.unmatched), (1, 0))
        with self.assertRaisesRegex(ValueError, "XP order"):
            check([*prefix, *reversed(payouts), *PAYMENT], aral=True)
        # Original nonhero finish in ARAL record 45736. The second
        # recipient inherits the first adjusted share.
        totals = Totals()
        first, second = struct.unpack(">ff", bytes.fromhex("418c72b141cba64d"))
        Kill(
            1501, 10, True, [(1502, 8, first), (1501, 9, second)], npc_finish=True
        ).verify(True, totals)
        self.assertEqual(totals.awards, 2)

    def test_rise_crystal_finish_with_gold_only_requires_confirmed_credit(self):
        # Hosted Very Easy at 1256.50 s. Crystal 2007 finishes 1504. All
        # living opponents are farther than 10 units at the death tick.
        prefix = [
            (0x046F, RISE_SOLO_MODE),
            *(
                (0x03F3, struct.pack(">I4xI282xf20xf", template, actor, 12, 0))
                for template, actor in ((257, 1504), (397, 1505), (413, 1508))
            ),
            (0x0430, bytes.fromhex("000005e0000007d7000000000000")),
            resource("000005e1447a0000060001000000"),
            (0x041C, bytes.fromhex("000005e1ffffffff3f80000029000000000000000000")),
        ]
        run = resource("000005e13f800000090001000000")
        passive = [
            resource("000005e43e99999a060000000000"),
            resource("000005e43d75c290080001000000"),
        ]
        totals = check([*prefix, run, *passive], aral=False)
        self.assertEqual((totals.groups, totals.awards, totals.unmatched), (0, 0, 0))
        self.assertEqual(totals.npc_credits_without_xp, 1)
        missing = check([*prefix, *passive], aral=False)
        self.assertEqual((missing.npc_credits_without_xp, missing.unmatched), (0, 1))

    def test_rise_gap_is_independent_for_each_recipient_and_only_caps_loss(self):
        first, second, third, solo = struct.unpack(
            ">ffff", bytes.fromhex("409be76c3fec8b443eac083441f1eb85")
        )
        totals = Totals()
        Kill(
            1500, 3, True, [(1500, 2, first), (1504, 4, second), (1502, 8, third)]
        ).verify(False, totals)
        Kill(1500, 5, True, [(1500, 1, solo)]).verify(False, totals)
        self.assertEqual(totals.awards, 4)

    def test_aral_killer_and_both_helpers_keep_distinct_float_words(self):
        # ARAL first match, 0430 at server record 27782. All three are
        # level six, the victim is level seven.
        payouts = []
        for raw in (
            "000005e040f4fdf5080001000000",
            "000005e140f4fdf6080001000000",
            "000005de41319e85080001000000",
        ):
            actor, amount = struct.unpack_from(">If", bytes.fromhex(raw))
            payouts.append((actor, 6, amount))
        result = Totals()
        Kill(1504, 7, True, payouts).verify(True, result)
        self.assertEqual((result.groups, result.awards), (1, 3))
        with self.assertRaisesRegex(ValueError, "XP order"):
            Kill(1504, 7, True, [payouts[1], payouts[0], payouts[2]]).verify(
                True, result
            )
        with self.assertRaisesRegex(ValueError, "XP order"):
            Kill(1504, 7, True, [payouts[0], payouts[2], payouts[1]]).verify(
                True, result
            )
        payouts[0] = (1504, 6, payouts[1][2])
        with self.assertRaisesRegex(ValueError, "kill XP"):
            Kill(1504, 7, True, payouts).verify(True, result)

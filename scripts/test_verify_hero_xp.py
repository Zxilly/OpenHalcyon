"""Independent XP words and level-order fixtures from public gameplay messages."""

import struct
import unittest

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

    def test_direct_credits_do_not_include_tower_or_passive_rewards(self):
        victim = 0x03F3, struct.pack(">I4xI", 273, 1500)
        death = 0x0430, bytes.fromhex("000005dc000005e0000000000000")
        tower = 0x0430, bytes.fromhex("000005dc00000836000000000000")
        run = resource("000005e03f800000090001000000")
        award = resource("000005e04119999a080001000000")
        prefix = [VARYA, victim, tower, run, award, death, run]
        result = check([*prefix, award, *PAYMENT], aral=True)
        self.assertEqual((result.groups, result.awards, result.unmatched), (1, 1, 0))
        self.assertEqual(check([*prefix, *PAYMENT], aral=True).unmatched, 1)
        with self.assertRaisesRegex(ValueError, "kill XP"):
            check(
                [*prefix, resource("000005e042b40000080001000000"), *PAYMENT], aral=True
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

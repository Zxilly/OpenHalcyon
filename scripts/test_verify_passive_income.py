import struct
import unittest

from verify_passive_income import check


def hero(actor, template):
    return 0x03F3, struct.pack(">I4xI", template, actor)


def delta(actor, amount, index, flag):
    return 0x041D, struct.pack(">IfBBB3x", actor, amount, index, 0, flag)


SCENE = (0x046F, b"*GameMode_5v5_SoloBots*".ljust(69, b"\0"))
VARYA = hero(1518, 413)
AMAEL = hero(1500, 925)
GOLD = delta(1518, 0.3, 6, 0)
XP = (0x041D, bytes.fromhex("000005ee3d75c290080001000000"))


class PassiveIncomeTests(unittest.TestCase):
    def test_solo_uses_each_actor_and_ignores_other_income(self):
        events = [
            SCENE,
            VARYA,
            AMAEL,
            delta(1500, 3.0, 6, 0),
            delta(1500, 0.6, 8, 1),
            delta(1518, -300.0, 6, 0),
            delta(1518, 15.0, 6, 0),
            GOLD,
            XP,
            SCENE,
            VARYA,
            GOLD,
            XP,
        ]
        self.assertEqual(check(events, aral=False), (2, 2, 1))

    def test_solo_checks_entire_pair_including_float_bits_and_flags(self):
        for tail in [
            [GOLD],
            [GOLD, delta(1518, 0.06, 8, 1)],
            [GOLD, delta(1500, 0.06, 8, 1)],
            [GOLD, SCENE, XP],
            [XP, GOLD],
            [delta(1518, 0.3, 6, 1), XP],
            [delta(1518, 3.0, 6, 0), delta(1518, 0.6, 8, 1)],
            [GOLD, (0x041D, XP[1][:-1])],
        ]:
            with self.subTest(tail=tail), self.assertRaises(ValueError):
                check([SCENE, VARYA, *tail], aral=False)
        with self.assertRaisesRegex(ValueError, "incorrect XP"):
            check(
                [SCENE, AMAEL, delta(1500, 3, 6, 0), delta(1500, 0.6, 8, 0)], aral=False
            )

    def test_aral_fifteen_coin_reward_needs_adjacent_credit_for_the_same_hero(self):
        owner = hero(1504, 925)
        events = [owner, delta(1504, 15, 6, 0), delta(1504, 1.8, 8, 1)]
        # At 276.70 in a local 8033dd36 replay the assist paid exactly 15.
        gold = (0x041D, bytes.fromhex("000005e041700000060001000000"))
        assist = (0x041D, bytes.fromhex("000005e03f8000000b0001000000"))
        kill = (0x041C, bytes.fromhex("000005e0ffffffff3f80000029000000000000000000"))
        for credit in [assist, kill]:
            self.assertEqual(check([*events, gold, credit], aral=True), (1, 0, 1))
        for tail in [
            [],
            [delta(1504, 1.8, 8, 1)],
            [delta(1500, 1, 11, 1)],
            [delta(1504, 1, 11, 0)],
            [owner, assist],
        ]:
            with (
                self.subTest(tail=tail),
                self.assertRaisesRegex(ValueError, "incorrect gold"),
            ):
                check([*events, gold, *tail], aral=True)

    def test_aral_with_and_without_varya(self):
        events = [AMAEL, delta(1500, 15.0, 6, 0), delta(1500, 1.8, 8, 1)]
        self.assertEqual(check(events, aral=True), (1, 0, 1))
        pulse = (0x041D, bytes.fromhex("000005ee3e3851eb080001000000"))
        events.extend([VARYA, delta(1518, 1.5, 6, 0), pulse])
        self.assertEqual(check(events, aral=True), (2, 1, 1))
        with self.assertRaisesRegex(ValueError, "incorrect XP"):
            check([*events[:-1], delta(1518, 0.18, 8, 1)], aral=True)
        with self.assertRaisesRegex(ValueError, "incorrect gold"):
            check([AMAEL, delta(1500, 1.5, 6, 0), delta(1500, 0.18, 8, 1)], aral=True)
        with self.assertRaisesRegex(ValueError, "no matching payment"):
            check([*events, hero(1519, 405)], aral=True)

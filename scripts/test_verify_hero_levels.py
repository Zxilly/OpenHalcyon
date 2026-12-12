import struct
import unittest

from verify_hero_levels import check


# ARAL ff8a37e1, Alpha #11578..11581.
ALPHA = 0x03F3, bytes.fromhex("0000010c9a2308ff000005dd")
UP = 0x0434, bytes.fromhex("000005dd00000001000000000000")
GROWTH = 0x041C, bytes.fromhex("000005ddffffffff4335d1702c000000000000000000")
POOL = 0x041D, bytes.fromhex("000005dd44a5e8ba010101000000")
XP = 0x041C, bytes.fromhex("000005ddffffffff4302000027000100000000000000")
TOWER = 0x0434, bytes.fromhex("000007db00000001000000000000")


class HeroLevelTests(unittest.TestCase):
    def test_aral_towers_and_alpha_use_different_sequences(self):
        events = [ALPHA, TOWER, UP, GROWTH, POOL, XP]
        self.assertEqual(check(events, aral=True), (1, 1))
        with self.assertRaisesRegex(ValueError, "no hero"):
            check([ALPHA, TOWER], aral=True)

    def test_alpha_requires_both_messages_in_order_with_exact_words(self):
        for sequence in (
            [XP],
            [POOL, GROWTH, XP],
            [GROWTH, XP],
            [GROWTH, (POOL[0], POOL[1][:-1]), XP],
            [GROWTH, (POOL[0], bytes.fromhex("000005dd44a5e8bb010101000000")), XP],
            [GROWTH, (POOL[0], bytes.fromhex("000005dc44a5e8ba010101000000")), XP],
            [GROWTH, POOL],
            [GROWTH, POOL, XP, XP],
        ):
            with self.subTest(sequence=sequence), self.assertRaises(ValueError):
                check([ALPHA, UP, *sequence], aral=True)

    def test_rise_uses_level_at_redeclaration(self):
        from verify_wire_contract import RISE_SOLO_MODE

        scene = 0x046F, RISE_SOLO_MODE
        hero = 0x03F3, struct.pack(">I4xI282xf", 413, 1501, 2)
        threshold = (
            0x041C,
            bytes.fromhex("000005ddffffffff42c8000027000100000000000000"),
        )
        self.assertEqual(check([scene, hero, UP, threshold], aral=False), (1, 0))
        with self.assertRaisesRegex(ValueError, "threshold"):
            check([scene, hero, UP, XP], aral=False)

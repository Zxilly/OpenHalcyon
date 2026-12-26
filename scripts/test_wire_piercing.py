"""Shadow Tendrils contact evidence, including the Fold R9 offset 317 volley."""

import struct
import unittest

from verify_wire_contract import simulation_tick
from wire_piercing import PiercingEvidence


# VGR packets 27814..16 and 27857..59. Keep the recorded f32s independent
# of the flight model. The cast was at 6247, launch at 6254, end at 6263.
LAUNCHES = (
    "00000df13e3270a0420c71a9000000004205da523d3cd07a3f7fba553d3cd07a3f7fba5541a00000004d1616",
    "00000df23e3270a0420c71a9000000004205da523e86a5c63f76fd283e86a5c63f76fd2841a00000004d1616",
    "00000df33e3270a0420c71a9000000004205da52be312a003f7c23b4be312a003f7c23b441a00000004d1616",
)
ENDS = (
    "00000df1420e02e43f0000004227d11101",
    "00000df2421562ab3f0000004226a7f101",
    "00000df342068fc43f0000004227571001",
)
ACTOR, MINER = 1505, 3039
AMOUNT, = struct.unpack(">f", bytes.fromhex("c24a4ccd"))
POSITION = (35.21138, 35.63855)


def stamp(tick):
    return struct.unpack(">f", struct.pack(">f", tick / 20))[0]


def volley(ticks, position=None, *, cast=6247, launches=LAUNCHES, ends=ENDS):
    evidence = PiercingEvidence({ACTOR: {"template": 281}}, simulation_tick, 20)
    evidence.cast(ACTOR, stamp(cast), 1)
    for packet in launches:
        evidence.fire(ACTOR, stamp(6254), bytes.fromhex(packet))
    for packet in ends:
        evidence.detonate(int(packet[:8], 16), stamp(6263), bytes.fromhex(packet))
    for tick in ticks:
        evidence.hit(ACTOR, MINER, stamp(tick), AMOUNT, position)
    return evidence


class TendrilEvidenceTests(unittest.TestCase):
    def test_miner_hit_once_then_twice_before_basic_lands(self):
        # Packets 27824, 27827, 27828. 0005 at #27833 is a separate payment.
        for position in (None, POSITION):
            evidence = volley((6255, 6256, 6256), position)
            for tick in (6255, 6256):
                self.assertTrue(evidence.confirms(ACTOR, MINER, stamp(tick), AMOUNT, 1))
            self.assertFalse(evidence.confirms(ACTOR, MINER, stamp(6257), AMOUNT, 1))
            self.assertFalse(evidence.confirms(ACTOR, MINER, stamp(6255), AMOUNT, 2))
            self.assertFalse(evidence.confirms(ACTOR, MINER + 1, stamp(6255), AMOUNT, 1))

    def test_position_can_prove_one_two_or_three_distinct_arrivals(self):
        for ticks, point in (
            ((6261,), (35.48, 41.4)),
            ((6257, 6257), (35.73, 37.41)),
            ((6255, 6255, 6255), (35.11, 35.)),
        ):
            with self.subTest(ticks=ticks):
                self.assertTrue(volley(ticks, point).confirms(ACTOR, MINER, stamp(ticks[0]), AMOUNT, 1))
                self.assertFalse(volley(ticks).confirms(ACTOR, MINER, stamp(ticks[0]), AMOUNT, 1))

    def test_fourth_or_mismatched_payment_invalidates_entire_volley(self):
        for amount in (AMOUNT, AMOUNT - 0.01):
            for count in (1, 2, 3):
                evidence = volley((6255, 6256, 6256))
                for _ in range(count):
                    evidence.hit(ACTOR, MINER, stamp(6256), amount)
                self.assertFalse(evidence.confirms(ACTOR, MINER, stamp(6255), AMOUNT, 1))
        evidence = volley((6255, 6256))
        evidence.hit(ACTOR, MINER, stamp(6256), AMOUNT - 0.01)
        self.assertFalse(evidence.confirms(ACTOR, MINER, stamp(6255), AMOUNT, 1))

    def test_off_tick_fourth_hit_cannot_disappear_from_the_count(self):
        evidence = volley((6255, 6256, 6256))
        self.assertTrue(evidence.confirms(ACTOR, MINER, 312.75, AMOUNT, 1))
        evidence.hit(ACTOR, MINER, 312.751, AMOUNT)
        self.assertFalse(evidence.confirms(ACTOR, MINER, 312.75, AMOUNT, 1))

    def test_triple_needs_cast_complete_fan_and_consistent_timing(self):
        ticks = (6255, 6256, 6256)
        for change in (dict(cast=6248), dict(launches=LAUNCHES[:2]),
                       dict(launches=LAUNCHES[:2] + LAUNCHES[:1]), dict(ends=ENDS[1:]),
                       dict(ends=ENDS + ENDS[:1])):
            self.assertFalse(volley(ticks, **change).confirms(ACTOR, MINER, stamp(6255), AMOUNT, 1))
        for late in ((6255, 6256, 6258), (6260, 6261, 6261), (6255, 6256, 6263)):
            self.assertFalse(volley(late).confirms(ACTOR, MINER, stamp(late[0]), AMOUNT, 1))
        for point in ((0., 0.), (35.48, 41.4), (35.11, 35.)):
            self.assertFalse(volley(ticks, point).confirms(ACTOR, MINER, stamp(6255), AMOUNT, 1))

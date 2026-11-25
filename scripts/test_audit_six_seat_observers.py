import struct
import unittest

from audit_six_seat_observers import Frame, Opcode, inspect_seat


ACTOR = 1500
SEAT = dict(seat=0, actor=ACTOR, start=[-78, 1], destination=[-76.5, 1])
ROSTER = {1500: 1, 1501: 2, 1502: 1, 1503: 2, 1504: 1, 1505: 2}


def frame(sequence, opcode, format, *values):
    return Frame(sequence, opcode, struct.pack(format, *values))


def positive_fixture():
    hero = bytearray(746)
    struct.pack_into(">IIII", hero, 0, 268, 1, ACTOR, 1)
    struct.pack_into(">fff", hero, 18, *(-78, 0, 1))
    struct.pack_into(">ffff", hero, 42, *(1800, 1800, 0, 0))
    hero[745] = 16
    stats = bytearray(1612)
    struct.pack_into(">16I", stats, 0, *ROSTER, *([0xFFFFFFFF] * 10))
    stats[64:70] = bytes(ROSTER.values())
    received = [frame(0, Opcode.CONFIRM_SCENE_OWNER, ">IB", ACTOR, 1), Frame(1, Opcode.HERO_SPAWN, bytes(hero)),
                Frame(2, Opcode.START_MATCH, b""), frame(3, Opcode.MOVE_TO, ">Bff", 16, -76.5, 1),
                frame(4, Opcode.MOVE_POSITION, ">Iff", ACTOR, -77, 1),
                Frame(5, Opcode.POST_MATCH_STATS, bytes(stats)), frame(6, Opcode.END_MATCH, ">IB", 1, 2)]
    inputs = [frame(0, Opcode.REQUEST_MOVE_POINT, ">ff", -76.5, 1)]
    return received, inputs


class SixSeatObserversTests(unittest.TestCase):
    def inspect(self, received, inputs):
        return inspect_seat(SEAT, received, inputs, ROSTER, 1, finish_reason="unanimous_surrender",
                            enemy_moves={17: {"actor": 1501, "destination": [76.5, 1]}})

    def test_accepts_independent_scene_owner_move_and_settlement(self):
        received, inputs = positive_fixture()
        report = self.inspect(received, inputs)
        self.assertEqual(report["status"], "passed")
        self.assertEqual(report["own_hp_projection"]["initial"], 1800)
        self.assertEqual(report["own_hp_projection"]["combat_damage_coverage"], "uncovered")

    def test_failed_if_owner_swapped_and_movement_missing(self):
        received, inputs = positive_fixture()
        received[0] = frame(0, Opcode.CONFIRM_SCENE_OWNER, ">IB", 1501, 1)
        del received[3]
        report = self.inspect(received, inputs)
        self.assertEqual(report["status"], "failed")
        self.assertTrue(any("another seat" in reason for reason in report["failures"]))
        self.assertTrue(any("own MoveTo" in reason for reason in report["failures"]))

    def test_failed_if_hidden_enemy_move_leaks(self):
        received, inputs = positive_fixture()
        received[3:3] = [frame(3, Opcode.MODIFY_VISIBILITY, ">IBBBB", 1501, 1, 1, 0, 0),
                         frame(4, Opcode.MOVE_TO, ">Bff", 17, 76.5, 1)]
        report = self.inspect(received, inputs)
        self.assertEqual(report["status"], "failed")
        self.assertEqual(report["visibility_projection"]["hidden_enemy_move_leaks"], [4])


if __name__ == "__main__":
    unittest.main()

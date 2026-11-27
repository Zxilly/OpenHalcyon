import struct
import unittest

from audit_six_seat_observers import (
    Frame, Opcode, corroborated_achilles_hits, inspect_seat, late_achilles_projectile_impact, matches_achilles_impact,
)


class AchillesImpactTests(unittest.TestCase):
    def test_delayed_socket_requires_the_same_unique_shot_on_a_timely_peer(self):
        play = Frame(10, Opcode.PLAY_TARGET_ABILITY, struct.pack(">IIB", 1501, 1500, 0), 100)
        missile = struct.pack(">IIfHBBB", 3259, 0xcd21b1b2, 0.0, 93, 17, 17, 16)
        fire = Frame(25, Opcode.FIRE_HOMING_PROJECTILE, missile, 200)
        damage = struct.pack(">IIfHBB", 1500, 1501, -54.99945, 8, 1, 0)
        timely = [play, fire, Frame(36, Opcode.HEALTH_IMPACT, damage, 299)]
        delayed = [play, fire, Frame(40, Opcode.HEALTH_IMPACT, damage, 489)]

        def witnesses(peer):
            hits = corroborated_achilles_hits({1500: delayed, 1501: peer}, 17, 16, 1501, 1500)
            return hits[1500][40]

        self.assertEqual(witnesses(timely), [1501])
        self.assertEqual(witnesses(delayed), [])
        self.assertEqual(witnesses([*timely, timely[-1]]), [])
        other_fire = Frame(25, fire.opcode, struct.pack(">I", 3260) + missile[4:], 200)
        self.assertEqual(witnesses([play, other_fire, timely[-1]]), [])
        self.assertEqual(witnesses([play, fire]), [])

    def test_native_achilles_matches_later_word_eight_and_preserves_legacy_local(self):
        play = {"sequence": 10, "capture_ms": 100}
        native = {"sequence": 13, "capture_ms": 200, "presentation": 8, "type": 1}
        self.assertTrue(matches_achilles_impact(native, play, True))
        self.assertTrue(matches_achilles_impact(native, play, False))
        self.assertFalse(matches_achilles_impact({**native, "presentation": 5}, play, False))
        self.assertFalse(matches_achilles_impact({**native, "sequence": 9}, play, True))
        legacy = {**native, "sequence": 9, "capture_ms": 100, "presentation": 5, "type": 0}
        self.assertTrue(matches_achilles_impact(legacy, play, False))
        self.assertFalse(matches_achilles_impact(legacy, play, True))
        self.assertFalse(matches_achilles_impact({**native, "capture_ms": 208}, play, False))
        self.assertFalse(matches_achilles_impact({**legacy, "capture_ms": 208}, play, False))

    def test_late_native_hit_requires_one_bound_projectile_and_its_later_detonation(self):
        frames = []
        for seq, (actor, slot) in enumerate(((1500, 17), (1501, 18))):
            spawn = bytearray(746)
            struct.pack_into(">I", spawn, 8, actor)
            spawn[745] = slot
            frames.append(Frame(seq, Opcode.HERO_SPAWN, bytes(spawn), 0))
        play = dict(sequence=10, capture_ms=100, source=1500, target=1501)
        impact = dict(sequence=20, capture_ms=208, presentation=8, type=1, flags=0)
        fire = Frame(11, Opcode.FIRE_HOMING_PROJECTILE,
                     struct.pack(">IIfHBBB", 2200, 0x2A, 50.0, 93, 17, 17, 18), 100)
        detonate = Frame(23, Opcode.DETONATE_PROJECTILE, struct.pack(">I", 2200), 208)
        self.assertEqual(late_achilles_projectile_impact(
            [*frames, fire, detonate], [play], [impact]), impact)
        self.assertIsNone(late_achilles_projectile_impact([*frames, fire], [play], [impact]))
        self.assertIsNone(late_achilles_projectile_impact(
            [*frames, fire, fire, detonate], [play], [impact]))
        self.assertIsNone(late_achilles_projectile_impact(
            [*frames, fire, detonate], [play], [impact, impact]))
        self.assertIsNone(late_achilles_projectile_impact(
            [*frames, fire, detonate], [play], [{**impact, "capture_ms": 451}]))
        wrong_target = Frame(11, fire.opcode, fire.body[:-1] + bytes([17]), 100)
        self.assertIsNone(late_achilles_projectile_impact(
            [*frames, wrong_target, detonate], [play], [impact]))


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


class PublicCeObserversTests(unittest.TestCase):
    def inspect(self, *, owner=ACTOR, include_final=True, leak_open=False, foreign=False):
        original, inputs = positive_fixture()
        prelude = [Frame(0, opcode, b"") for opcode in (
            Opcode.SCENE_SETTINGS, Opcode.SCENE_READY_CONFIRM, Opcode.SCENE_LOADED_DISMISS)]
        prelude.extend(frame(0, Opcode.CONFIRM_SCENE_OWNER, ">IB", actor, 1) for actor in ROSTER)
        board = bytearray(158)
        struct.pack_into(">f3I", board, 0, 35, 1501, 1503, 1505 if not foreign else 9999)
        board[68:71] = bytes([1, 1, 1])
        board[148:151] = bytes([2, 2, 3])
        open_board = bytearray(board)
        struct.pack_into(">II", open_board, 8, 0xFFFFFFFF, 0xFFFFFFFF)
        open_board[68:71] = bytes([1, 0, 0])
        open_board[149] = 1
        gameplay = list(original[1:-2])
        if include_final:
            gameplay.append(Frame(0, Opcode.TEAM_SURRENDER_BOARD, bytes(board)))
        if leak_open:
            gameplay.insert(-1, Frame(0, Opcode.TEAM_SURRENDER_BOARD, bytes(open_board)))
        frames = [Frame(seq, f.opcode, f.body)
                  for seq, f in enumerate([*prelude, *gameplay, *original[-2:]])]
        return inspect_seat(SEAT, frames, inputs, ROSTER, 1, finish_reason="unanimous_surrender",
                            enemy_moves={}, start_marker="single_control_ready", profile="public_ce",
                            native_owner_requests=[owner])

    def test_public_broadcast_roster_still_requires_matching_own_request(self):
        self.assertEqual(self.inspect()["status"], "passed")
        bad = self.inspect(owner=1501)
        self.assertEqual(bad["status"], "failed")
        self.assertTrue(any("outgoing scene owner" in reason for reason in bad["failures"]))

    def test_public_final_only_and_exact_voters(self):
        for options in ({"include_final": False}, {"leak_open": True}, {"foreign": True}):
            with self.subTest(options=options):
                self.assertEqual(self.inspect(**options)["status"], "failed")


if __name__ == "__main__":
    unittest.main()

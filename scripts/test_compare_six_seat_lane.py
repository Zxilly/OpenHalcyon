from collections import defaultdict
import struct
import unittest

from audit_six_seat_observers import Frame, Opcode
from compare_six_seat_lane import (
    hero_hit_differences, lane_identity, lane_phase_comparison, merge_witnesses,
    release_reveal_instance, scan_views,
)


class LaneTimelineTests(unittest.TestCase):
    def test_equal_damage_does_not_hide_an_early_muzzle_or_a_missing_witness(self):
        role = "w1/t2/b3"

        def event(phase, target, value, sequence, times):
            return {"kind": phase, "source": role, "target": target, "payload": value,
                    "witnesses": [{"observer": seat, "sequence": sequence, "at_ms": ms}
                                  for seat, ms in enumerate(times)]}

        damage = event("impact", "hero/Ringo", [-50.19], 8, [50746, 50746])
        earlier = event("fire", "hero/Gwen", [30, 12, 77], 2, [39000, 39000])
        expected = {"events": [damage, earlier, event("fire", "hero/Ringo", [31, 12, 77], 7, [50239, 50240])]}
        actual = {"events": [event("fire", "hero/Ringo", [91, 12, 77], 17, [49258]), earlier, damage]}
        groups = {(row["observer"], row["phase"]): row["observations"]
                  for row in lane_phase_comparison(expected, actual, {role})}
        shot = groups[0, "fire"][1]
        self.assertEqual((shot["ordinal"], shot["reference"]["target_ordinal"],
                          shot["candidate"]["scalar"], shot["delta_ms"]), (2, 1, 77, -981))
        self.assertIsNone(groups[1, "fire"][1]["candidate"])
        self.assertEqual(groups[0, "impact"][0]["delta_ms"], 0)

    def test_equal_damage_from_a_later_wave_still_differs_on_the_receiving_seat(self):
        def hit(source, times):
            return {"kind": "impact", "source": source, "target": "hero/Ringo", "payload": [-14.34],
                    "witnesses": [{"observer": seat, "sequence": 8, "at_ms": ms}
                                  for seat, ms in enumerate(times)]}

        expected = {"events": [hit("w1/t2/b2", [50122, 50123])]}
        actual = {"events": [hit("w2/t2/b1", [50000, 50123])]}
        differences = hero_hit_differences(expected, actual, 50122)
        self.assertEqual([(row["observer"], row["source"], row["damage_delta"]) for row in differences],
                         [(0, "w1/t2/b2", -14.34), (0, "w2/t2/b1", 14.34)])
        self.assertEqual(hero_hit_differences(expected, expected, 50122), [])

    def test_incomplete_births_cannot_shift_later_comparison_roles(self):
        births = defaultdict(dict)
        for offset, templates in ((0, (289, 289, 288, 287)), (23000, (289, 288, 287)),
                                  (46000, (289, 289, 288, 287))):
            for ordinal, template in enumerate(templates):
                births[1][100 + offset + ordinal] = {"at_ms": offset + ordinal * 1000,
                                                       "template": template}
        roles, incomplete = lane_identity(births)
        self.assertEqual([r["role"] for r in roles.values()],
                         ["w1/t1/b1", "w1/t1/b2", "w1/t1/b3", "w1/t1/b4"])
        self.assertEqual(incomplete[0]["observed_wave"], 2)

    def test_same_observer_repeats_are_not_collapsed(self):
        sig = ("impact", 1, 2, -10)
        rows = [(sig, {"at_ms": t, "observer": o}) for t, o in ((10, 0), (11, 1), (21, 0))]
        self.assertEqual([len(group) for _, group in merge_witnesses(rows)], [2, 1])

    def test_delayed_release_has_the_same_reveal_instance_across_sockets(self):
        # Captured red second tank, first swing in the Gwen -35 ms private game.
        position = Frame(1, 0x042E, bytes.fromhex("000009b73fc0000040b000000000"), 26137)
        buff = Frame(2, 0x043E, bytes.fromhex("000009b7000009b7406600000c71003d000000000000"), 26137)
        instance = release_reveal_instance([position, buff], 0x9B7)
        self.assertEqual(instance, 0xC71)
        self.assertIsNone(release_reveal_instance([position, buff], 0x978))
        sig = ("release", 0x9B7, 0x978, 0)
        rows = [(sig, {"observer": o, "at_ms": t, "reveal_instance": instance})
                for o, t in [(0, 26137), (1, 26138), (2, 26137), (3, 26231), (4, 26137), (5, 26138)]]
        cohort = set(range(6))
        self.assertEqual([len(group) for _, group in merge_witnesses(rows, cohort)], [6])
        self.assertEqual([len(group) for _, group in merge_witnesses(rows[1:], cohort)], [4, 1])
        repeated = rows + [(sig, dict(rows[0][1], at_ms=28500))]
        self.assertEqual([len(group) for _, group in merge_witnesses(repeated, cohort)], [5, 1, 1])

    def test_impact_without_release_is_not_a_target_choice_and_death_is_distinct(self):
        frames = []
        for sequence, template in enumerate((289, 289, 288, 287)):
            body = bytearray(122)
            struct.pack_into(">IIIfff", body, 0, template, 0xEB39CE55, 100 + sequence,
                             -71.28, 0.0, 12.93)
            body[116], body[117], body[119], body[121] = sequence, 1, 4, 1
            frames.append(Frame(sequence, 0x03F2, bytes(body), 1000 * sequence))
        impact = struct.pack(">IIfHBB", 1500, 100, -12, 5, 4, 0)
        death = struct.pack(">II", 100, 1500)
        frames.extend([
            Frame(4, Opcode.HEALTH_IMPACT, impact, 4000),
            Frame(5, 0x040B, struct.pack(">I", 100), 5000),
            Frame(6, 0x0430, death, 6000),
        ])
        result = scan_views({0: frames}, 0, {1500: "Gwen"})
        self.assertEqual(result["minions"][0]["target_commitments"], [])
        self.assertEqual(result["minions"][0]["damage_by_target"]["hero/Gwen"]["damage"], 12)
        self.assertEqual(result["minions"][0]["deaths"][0]["at_ms"], 6000)
        self.assertEqual(result["minions"][0]["other_life_frames"][0]["kind"], "destroy")


if __name__ == "__main__":
    unittest.main()

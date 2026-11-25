import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from audit_blitz_score import (first_award_difference, first_difference, local_scoreboard,
                               native_scoreboard, opening_lane_comparison, raw_vgr_rows, terminal_comparison)


def ranked_packet(seconds, opcode, body):
    return struct.pack(">fIH", seconds, len(body) + 2, opcode) + body


def hero(actor, template, team, slot):
    body = bytearray(746)
    struct.pack_into(">IIII", body, 0, template, 0, actor, team)
    body[745] = slot
    return bytes(body)


class BlitzScoreTests(unittest.TestCase):
    def test_lane_gate_preserves_team_template_order_and_batch_tolerance(self):
        expected = {"opening_lane_births": [
            {"team": team, "seconds": seconds, "template": template}
            for team in (1, 2) for seconds, template in enumerate((289, 289, 288, 287), 5)
        ]}
        later = [dict(row, seconds=row["seconds"] + 0.27) for row in expected["opening_lane_births"]]
        self.assertTrue(opening_lane_comparison(expected, {"opening_lane_births": later}, 0.5)["passed"])
        later[2]["template"] = 287
        different = opening_lane_comparison(expected, {"opening_lane_births": later}, 0.5)
        self.assertEqual(different["first_difference"]["birth_order"], 3)
        self.assertFalse(different["passed"])
        self.assertFalse(opening_lane_comparison(expected, {"opening_lane_births": later[:4]}, 0.5)["covered"])

    def test_award_difference_retains_score_at_same_time(self):
        first = {"seconds": 40, "team": 2, "points": 1, "score": [0, 1]}
        expected = {"score_updates": [first, {"seconds": 110, "team": 1, "points": 1, "score": [1, 1]}]}
        actual = {"score_updates": [dict(first, seconds=29),
                                    {"seconds": 44, "team": 2, "points": 3, "score": [0, 4]}]}
        divergence = first_award_difference(expected, actual)
        self.assertEqual(divergence["award_index"], 2)
        self.assertEqual(divergence["reference_score_at_candidate_time"], [0, 1])

    def test_native_chunks_preserve_death_attribution_and_checkpoint(self):
        def score(value):
            return struct.pack(">II", 0xE674F03D, value)

        first = [
            (0, 0x03F3, hero(31, 281, 1, 17)),
            (0, 0x03F3, hero(77, 267, 2, 19)),
            (0.5, 0x041F, struct.pack(">II", 0x7C9DDF52, 0)),
            (0.5, 0x041F, score(0)),
            (1, 0x03EF, b""),
            (2, 0x0430, struct.pack(">II", 31, 77)),
            (2, 0x041F, score(1)),
            (2, 0x041C, struct.pack(">IIfBBB", 77, 0xffffffff, 1, 38, 0, 0)),
            (2, 0x0440, struct.pack(">IHI", 31, 21, 77)),
        ]
        last = [(3, 0x041F, score(1)), (4, 0x041F, score(2)), (5, 0x03F1, struct.pack(">IB", 2, 3))]
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            for index, group in enumerate((first, last)):
                (root / f"capture.{index}.vgr").write_bytes(b"".join(ranked_packet(*entry) for entry in group))
            raw_rows = list(raw_vgr_rows(root))
            native = native_scoreboard(raw_rows)
            self.assertEqual(native, native_scoreboard(json.loads(json.dumps(raw_rows))))
            self.assertEqual(native["last_observed_score"], [0, 2])
            self.assertEqual(len(native["score_updates"]), 2)
            self.assertEqual(native["score_updates"][0]["cause"], "hero_kill")
            self.assertIsNone(native["score_updates"][1]["cause"])
            (root / "capture.1.vgr").write_bytes(b"\x00")
            with self.assertRaises(ValueError):
                list(raw_vgr_rows(root))
            (root / "capture.1.vgr").unlink()
            (root / "capture.2.vgr").write_bytes(ranked_packet(*last[0]))
            with self.assertRaises(ValueError):
                list(raw_vgr_rows(root))

    def test_terminal_time_and_score_and_known_cause_are_independent_checks(self):
        reference = {"end_match": {"winner": 1, "seconds": 200, "observed_score": [8, 5], "wire_reason": 3}}
        correct = {"wire_equivalent_winner": 1, "seconds": 200, "score": [8, 5],
                   "reason": "timer", "phase": "end_match_frame"}
        self.assertEqual(terminal_comparison(reference, {"end_match": correct}, 0.05)["failures"], [])
        mutations = (("seconds", 80, "terminal_time"), ("score", [8, 4], "terminal_score"),
                     ("reason", "surrender", "terminal_cause"))
        for key, value, failure in mutations:
            row = {**correct, key: value}
            self.assertIn(failure, terminal_comparison(reference, {"end_match": row}, 0.05)["failures"])
        self.assertFalse(terminal_comparison(reference, {"end_match": None}, 0.05)["covered"])
        reference["end_match"]["wire_reason"] = 0
        summary = terminal_comparison(reference, {"end_match": correct}, 0.05)
        self.assertIn("terminal_cause_uncovered", summary["failures"])
        self.assertEqual(summary["reason_comparison"]["status"], "uncovered")

    def test_gameplay_verdict_only_compares_against_source_bounds(self):
        reference = {
            "end_match": {"sequence": 30, "winner": 1, "seconds": 200,
                          "observed_score": [8, 5], "wire_reason": 3},
            "score_updates": [
                {"sequence": 10, "seconds": 197, "points": 1},
                {"sequence": 15, "seconds": 198.1, "points": 1, "checkpoint": True},
            ],
            "visible_end_markers": [
                {"sequence": 20, "seconds": 198.2, "marker": "crystal_shattered"},
                {"sequence": 25, "seconds": 199.9, "marker": "post_match_stats"},
            ],
        }
        actual = {"phase": "gameplay_verdict", "seconds": 198, "score": [8, 5],
                  "wire_equivalent_winner": 1, "reason": "timer"}
        audit = terminal_comparison(reference, {"end_match": actual}, 0.05)
        self.assertEqual(audit["delta_seconds"], -2)
        self.assertEqual(audit["failures"], ["terminal_time_uncovered"])
        self.assertEqual(audit["timing_comparison"]["status"], "inside_bounds_exact_time_unverified")
        self.assertEqual(audit["timing_comparison"]["last_score_sequence"], 10)
        for seconds in (196.99, 198.21):
            compared = terminal_comparison(reference, {"end_match": {**actual, "seconds": seconds}}, 0.05)
            self.assertEqual(compared["failures"], ["terminal_time_outside_bounds"])
        reference["visible_end_markers"] = []
        uncovered = terminal_comparison(reference, {"end_match": actual}, 0.05)
        self.assertEqual(uncovered["timing_comparison"]["status"], "uncovered")
        self.assertEqual(uncovered["failures"], ["terminal_time_uncovered"])
        reference["visible_end_markers"] = [{"sequence": 5, "seconds": 196.0,
                                             "marker": "crystal_shattered"}]
        conflicting = terminal_comparison(reference, {"end_match": actual}, 0.05)
        self.assertEqual(conflicting["timing_comparison"]["status"], "conflicting_bounds")
        self.assertEqual(conflicting["failures"], ["terminal_time_uncovered"])

    def test_first_transition_keeps_cause_separate_from_timing(self):
        expected = {"seconds": 40, "score": [0, 1], "cause": "hero_kill"}
        actual = {**expected, "seconds": 28.85}
        difference = first_difference({"score_updates": [expected]}, {"score_updates": [actual]}, 0.05)
        self.assertEqual(difference["kind"], "score_time_difference")
        self.assertAlmostEqual(difference["delta_seconds"], -11.15)
        self.assertIn("observational", difference["causal_status"])

    def test_local_terminal_requires_reconciled_scores_and_preserves_team(self):
        events = [{"kind": "score", "tick": 200, "ordinal": 1, "team": 1, "points": 3,
                   "total": 3, "score": [0, 3], "source": 8, "target": 7},
                  {"kind": "end", "tick": 300, "ordinal": 1, "winner": 1, "score": [0, 3]}]
        local = local_scoreboard(events, {"hero_roster": []})
        self.assertEqual(local["end_match"]["wire_equivalent_winner"], 2)
        events[-1]["score"] = [0, 4]
        with self.assertRaisesRegex(ValueError, "reconcile"):
            local_scoreboard(events, {"hero_roster": []})


if __name__ == "__main__":
    unittest.main()

import copy
import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from audit_replay_alignment import audit_match, main
from build_alpha_replay_alignment_suite import common_first_wave_birth


FIXTURES = Path(__file__).parent / "fixtures" / "replay_alignment"


def load(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def read_rows(path):
    return [json.loads(line) for line in path.read_text(encoding="utf-8-sig").splitlines()]


def write_rows(path, rows):
    path.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")


class ReplayAlignmentTests(unittest.TestCase):
    def setUp(self):
        scratch = TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.suite = load(FIXTURES / "suite.json")
        self.case = self.suite["matches"][0]
        self.reference = read_rows(FIXTURES / "observed.jsonl")
        self.candidate = read_rows(FIXTURES / "predicted.jsonl")

    def audit(self):
        write_rows(self.root / "observed.jsonl", self.reference)
        write_rows(self.root / "predicted.jsonl", self.candidate)
        return audit_match(self.case, self.root)

    def test_passes_independent_interpolation_and_strict_event_binding(self):
        report = self.audit()
        self.assertEqual(report["status"], "passed")
        self.assertEqual(report["counts"]["position_pairs"], 1)
        self.assertAlmostEqual(report["peak_position_error"], 0.0)
        self.assertAlmostEqual(report["events"]["matched"][0]["delta_seconds"], 0.025)
        self.assertEqual(report["events"]["matched"][0]["target_role"], "opponent")

    def test_late_first_event_remains_missing_and_repeated_actors_are_not_reused(self):
        self.reference.extend([
            {"sequence": 2, "seconds": 10.25, "actor": "10", "target": "11", "kind": "basic"},
        ])
        self.case["window_seconds"] = [0, 0.5]
        self.candidate[-1]["seconds"] = 0.25
        self.candidate.append({**self.candidate[-1], "sequence": 3, "seconds": 0.25})
        report = self.audit()
        self.assertEqual(report["status"], "failed")
        self.assertEqual(report["events"]["missing"][0]["sequence"], 1)
        self.assertEqual(report["events"]["extra"][0]["sequence"], 3)
        self.assertEqual(report["counts"]["event_matches"], 1)
        self.assertAlmostEqual(report["events"]["missing"][0]["nearest_same_key_candidate"]["delta_seconds"], 0.15)
        self.assertAlmostEqual(report["first_event_diagnostics"][0]["nearest_candidate_by_kind_and_role"]["delta_seconds"], 0.15)

    def test_reused_playback_does_not_satisfy_independent_event_coverage(self):
        self.case["candidate"]["input_dispatch"] = "dispatch.jsonl"
        self.case["candidate"]["source_plan"] = "plan.tsv"
        write_rows(self.root / "dispatch.jsonl", [
            {"sequence": 1, "action": "attempt_basic_attack", "status": "accepted"}
        ])
        (self.root / "plan.tsv").write_text("10.1\t1\tattempt_basic_attack\tenemy:269\t0\n", encoding="utf-8")
        result = self.audit()
        self.assertEqual(result["counts"]["event_matches"], 1)
        self.assertEqual(result["counts"]["event_matches_with_playback_input_dependency"], 1)
        self.assertEqual(result["counts"]["event_matches_without_playback_input_dependency"], 0)
        self.assertEqual(result["events"]["matched"][0]["reference"]["input_provenance"]["corroborating_selection_sequence"], 0)
        self.assertEqual(result["status"], "failed")

    def test_verified_playback_windup_is_diagnostic_not_an_independent_failure(self):
        self.reference[-1]["kind"] = self.candidate[-1]["kind"] = "cast_B"
        self.candidate[-1]["seconds"] = 0.4
        self.case["window_seconds"] = [0, 0.5]
        self.case["candidate"].update(input_dispatch="dispatch.jsonl", ticks_per_second=20,
                                      input_to_release_ticks={"cast_B": 6})
        self.case["policy"]["min_event_matches_by_kind"] = {}
        write_rows(self.root / "dispatch.jsonl", [
            {"sequence": 1, "action": "active_skill_candidate", "status": "accepted", "tick": 2}
        ])
        result = self.audit()
        self.assertEqual(result["status"], "passed")
        self.assertEqual(result["counts"]["event_matches"], 0)
        self.assertEqual(result["counts"]["raw_missing_events"], 1)
        self.assertEqual(result["counts"]["raw_extra_events"], 1)
        self.assertEqual(result["counts"]["missing_events"], 0)
        self.assertEqual(result["counts"]["extra_events"], 0)
        dependent, = result["event_input_provenance"]["classified_input_dependent_releases"]
        self.assertAlmostEqual(dependent["delta_seconds"], 0.30)
        self.assertFalse(dependent["credited_as_independent_prediction"])

    def test_same_tick_reversal_is_a_separate_gate_failure(self):
        self.reference.append({**self.reference[-1], "sequence": 2, "kind": "cast"})
        self.candidate.insert(2, {**self.candidate[-1], "sequence": 2, "kind": "cast"})
        self.candidate[-1]["sequence"] = 3
        result = self.audit()
        self.assertEqual(result["counts"]["event_matches"], 2)
        self.assertEqual(result["counts"]["reordered_events"], 1)
        self.assertEqual(result["status"], "failed")

    def test_wrong_target_cannot_match_even_when_template_is_repeated(self):
        for side, identifier in (("reference", "12"), ("candidate", "52")):
            self.case[side]["actors"][identifier] = {"role": "other", "template": 269, "team": "opposing"}
        self.candidate[-1]["target"] = "52"
        report = self.audit()
        self.assertEqual(report["counts"]["event_matches"], 0)
        self.assertEqual(report["events"]["extra"][0]["target_role"], "other")
        self.assertEqual(report["events"]["missing"][0]["target_role"], "opponent")

    def test_unknown_target_or_omitted_view_is_not_coverage(self):
        self.candidate[-1]["target"] = "999"
        self.candidate.pop(0)
        report = self.audit()
        self.assertEqual(report["counts"]["unknown"], 1)
        self.assertEqual(report["counts"]["missing_positions"], 1)
        self.assertIn("insufficient_position_coverage", [row["reason"] for row in report["gate_failures"]])
        self.assertIn("insufficient_event_coverage", [row["reason"] for row in report["gate_failures"]])

    def test_interpolation_never_crosses_life_boundary_missing_epoch_or_long_gap(self):
        for mutation in ({"segment": 1}, {"segment": None}, {"seconds": 0.10}, {"xz": [5.0, 0.0]}):
            with self.subTest(mutation=mutation):
                original = self.candidate[1]
                self.candidate[1] = {**original, **mutation}
                result = self.audit()
                self.assertEqual(result["positions"][0]["status"], "missing")
                self.candidate[1] = original

    def test_dead_candidate_is_unusable_even_at_exact_tick(self):
        self.reference[0]["seconds"] = 10.05
        self.candidate[1]["xz"] = self.reference[0]["xz"]
        self.candidate[1]["alive"] = False
        report = self.audit()
        self.assertEqual(report["counts"]["position_pairs"], 0)
        self.assertIn("dead", report["positions"][0]["reason"])
        self.assertEqual(report["status"], "failed")

        self.reference[0]["alive"] = False
        report = self.audit()
        self.assertEqual(report["counts"]["excluded_dead_reference_positions"], 1)
        self.assertEqual(report["counts"]["missing_positions"], 0)
        self.assertEqual(report["status"], "failed")

    def test_neutral_binding_checks_camp_position_and_generation(self):
        member = {"member_ordinal": 1}
        actual_location = {"member_ordinal": 1, "target_xz": [-43.42, 31.11]}
        registration = {"camp_anchor_xz": [-44.42, 31.91], "template": 303,
                        "member_ordinal": 1, "generation": 1, "spawn_xz": [-43.42, 31.11]}
        self.assertEqual(common_first_wave_birth(member, [registration], (500, actual_location)), registration)
        self.assertIsNone(common_first_wave_birth(member, [registration], (1500, actual_location)))
        self.assertIsNone(common_first_wave_birth(member, [{**registration, "generation": 2}], (500, actual_location)))
        wrong_camp = {**registration, "camp_anchor_xz": [44.60, 31.60]}
        self.assertIsNone(common_first_wave_birth(member, [wrong_camp], (500, actual_location)))
        wrong_local_position = {**actual_location, "target_xz": [45.6, 32.4]}
        self.assertIsNone(common_first_wave_birth(member, [registration], (500, wrong_local_position)))

    def test_reports_first_excess_and_rejects_anchors_as_predictions(self):
        self.candidate[1]["xz"] = [0.0, 1.0]
        report = self.audit()
        self.assertEqual(report["first_position_excess"]["reference"]["sequence"], 0)
        self.assertEqual(report["first_difference"]["type"], "position")
        self.case["candidate"]["position_provenance"] = "observed"
        with self.assertRaisesRegex(ValueError, "free predictions"):
            self.audit()

    def test_cli_batch_exit_codes_and_partial_invalid_input(self):
        first = copy.deepcopy(self.case)
        second = copy.deepcopy(self.case)
        second["id"] = "stricter"
        second["policy"]["event_tolerance_seconds"] = 0
        third = copy.deepcopy(self.case)
        third["id"] = "bad-provenance"
        third["candidate"]["position_provenance"] = "observed"
        suite = self.root / "suite.json"
        self.audit()
        for cases, expected in (([first], 0), ([first, second], 1), ([first, second, third], 2)):
            suite.write_text(json.dumps({"matches": cases}), encoding="utf-8")
            output = self.root / f"report-{expected}.json"
            self.assertEqual(main([str(suite), "--output", str(output)]), expected)
            report = load(output)
            self.assertEqual(report["passed"], expected == 0)
            self.assertEqual(len(report["matches"]), len(cases))

    def test_actual_adapters_read_typed_spawn_world_tick_and_combat_target(self):
        spawn = bytearray(746)
        struct.pack_into(">III", spawn, 0, 268, 0, 10)
        struct.pack_into(">fff", spawn, 18, 0.5, 0.0, 0.0)
        target_spawn = bytearray(746)
        struct.pack_into(">III", target_spawn, 0, 269, 0, 11)
        play = struct.pack(">IIB", 10, 11, 9)
        raw = [
            {"opcode": "0x03EF", "seconds": 10, "chunk": 0, "time_bits": "clock", "body_hex": ""},
            {"opcode": "0x03F3", "seconds": 10.025, "chunk": 0, "time_bits": "spawn", "body_hex": spawn.hex()},
            {"opcode": "0x03F3", "seconds": 10.025, "chunk": 0, "time_bits": "spawn", "body_hex": target_spawn.hex()},
            {"opcode": "0x0415", "seconds": 10.10, "chunk": 0, "time_bits": "play", "body_hex": play.hex()},
        ]
        for index, row in enumerate(raw):
            row["sequence"] = index
        write_rows(self.root / "raw.jsonl", raw)
        write_rows(self.root / "motion.jsonl", [
            {"tick": 0, "self_xz": [0.0, 0.0], "epoch": 0, "alive": True},
            {"tick": 1, "self_xz": [1.0, 0.0], "epoch": 0, "alive": True},
        ])
        write_rows(self.root / "combat.jsonl", [{"tick": 2, "event": "attack", "local_other_actor": 51}])
        self.case["reference"].update(format="ordered_vgr", file="raw.jsonl", subject=10,
                                      event_rules={"0x0415/9": {"kind": "basic", "target_required": True}})
        self.case["candidate"].update(format="world_trace", subject=50, positions="motion.jsonl",
                                      events="combat.jsonl", ticks_per_second=20,
                                      event_rules={"attack": {"kind": "basic", "target_required": True,
                                                              "target_field": "local_other_actor"}})
        self.assertEqual(audit_match(self.case, self.root)["status"], "passed")
        struct.pack_into(">I", spawn, 0, 999)
        raw[1]["body_hex"] = spawn.hex()
        write_rows(self.root / "raw.jsonl", raw)
        with self.assertRaisesRegex(ValueError, "conflicts with"):
            audit_match(self.case, self.root)


if __name__ == "__main__":
    unittest.main()

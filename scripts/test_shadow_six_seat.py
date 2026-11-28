import struct
import unittest
import json
import tempfile
from pathlib import Path

from audit_six_seat_observers import Frame, Opcode
from types import SimpleNamespace

from nonhero_visibility import observer, visibility_changes, sight_mismatches
from shadow_six_seat import compare_view, damage_totals, load, project, verify_policy_journal


class ShadowSequenceTests(unittest.TestCase):
    def test_nonhero_rows_preserve_fog_and_cannot_resurrect_a_dead_tank(self):
        birth = bytearray(122)
        struct.pack_into(">III", birth, 0, 289, 0, 2459)
        birth[88:96] = bytes([1] * 8)
        birth[121] = 2
        def row(mask):
            return struct.pack(">IBBBB", 2459, 1, 1, mask, 0) + bytes(6)
        packets = [(Opcode.ENTITY_SPAWN, birth), (Opcode.MODIFY_VISIBILITY, row(2)),
                   (Opcode.MODIFY_VISIBILITY, row(3)), (0x0430, struct.pack(">II", 2459, 0)),
                   (Opcode.MODIFY_VISIBILITY, row(1))]
        capture = SimpleNamespace(seats=[{"team": 0}], receipt={"action_origin_capture_ms": 0},
                                  roles={2459: "w1/t2/b1"}, streams={0: [
                                      Frame(i, op, data, i) for i, (op, data) in enumerate(packets)]})
        entities, counts = observer(capture, 0)
        states = entities["w1/t2/b1"]["events"]
        self.assertEqual(counts["lane"][1], 3)
        self.assertEqual([e["state"] for e in visibility_changes(states)], ["hidden", "visible", "ended"])
        self.assertEqual(sight_mismatches(states, [], 10),
                         [{"from_ms": 2, "to_ms": 3, "visible_on": "reference"}])

    def test_policy_journal_requires_each_actual_send_and_excludes_withheld_intentions(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            action = {"kind": "move", "x": 1.0, "z": 4.5}
            plan = [{"actions": [dict(action, at_ms=210)]} for _ in range(6)]
            rows = [{"seat": seat, "intentions": [
                {"disposition": "withheld", "reason": "hidden_target"},
                {"disposition": "sent", "action": action, "plan_index": 0, "at_ms": 210},
            ]} for seat in range(6)]
            journal = root / "decisions.jsonl"
            journal.write_text("\n".join(map(json.dumps, rows)))
            provenance = {"journal": journal.name}
            result = verify_policy_journal(root, provenance, plan)
            self.assertEqual(result["sends_per_seat"], [1] * 6)
            self.assertEqual(result["withheld_by_reason"]["hidden_target"], 6)
            rows[3]["intentions"].pop()
            journal.write_text("\n".join(map(json.dumps, rows)))
            with self.assertRaisesRegex(ValueError, "do not reproduce"):
                verify_policy_journal(root, provenance, plan)

    def test_truncated_terminal_export_cannot_pass_as_a_missing_server_event(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            seats, plan = [], []
            for i in range(6):
                actor = 1500 + i
                prefix = f"seat-{i}"
                seat = {"actor": actor, "team": i % 2, "plan_seat": i, "wire": prefix + "-wire.tsv",
                        "inputs": prefix + "-inputs.tsv", "game_up": prefix + "-game.up.json",
                        "game_down_ms": prefix + "-game.down-ms.json"}
                seats.append(seat)
                plan.append({"actions": [{"kind": "surrender", "at_ms": 5}]})
                spawn = bytearray(746)
                struct.pack_into(">IIII", spawn, 0, i, 0, actor, 1 + i % 2)
                spawn[745] = i
                header = "sequence\topcode\tbody_hex\n"
                frames = header + f"0\t{int(Opcode.HERO_SPAWN)}\t{spawn.hex()}\n1\t{int(Opcode.END_MATCH)}\t0000000100\n"
                for name in (seat["wire"], prefix + "-game.down.tsv"):
                    (root / name).write_text(frames)
                (root / seat["game_down_ms"]).write_text("[1,10]")
                (root / seat["inputs"]).write_text(header + f"0\t{int(Opcode.REQUEST_SURRENDER_VOTE)}\t01\n")
                (root / seat["game_up"]).write_text(json.dumps([{"opcode": int(Opcode.REQUEST_SURRENDER_VOTE),
                    "capture_ms": 5, "scheduled_ms": 5, "body_hex": "01"}]))
            (root / "receipt.json").write_text(json.dumps({"seats": seats, "plan_sha256": "test",
                                                          "action_origin_capture_ms": 0}))
            self.assertEqual(len(load(root, plan, "test").streams), 6)
            (root / "seat-2-game.down.tsv").write_text(header)
            with self.assertRaisesRegex(ValueError, "seat 2 socket and terminal exports differ"):
                load(root, plan, "test")

    def test_remapped_ids_and_timing_drift_are_comparable(self):
        def play(actor, peer, time):
            frame = Frame(0, Opcode.PLAY_TARGET_ABILITY, struct.pack(">IIB", actor, peer, 8), time)
            return project([frame], {actor: "seat/0", peer: "seat/1"}, 100)[0]

        differences, timings = compare_view(play(1500, 1501, 250), play(1750, 1749, 290), 0)
        self.assertFalse(differences)
        self.assertEqual(timings["play"]["delta_ms"], 40)

    def test_cross_actor_impact_order_survives_normalization(self):
        def impacts(actors):
            frames = [Frame(i, Opcode.HEALTH_IMPACT, struct.pack(">IIfHBB", 3, src, -12, 0, 1, 0), 500)
                      for i, src in enumerate(actors)]
            return project(frames, {1: "seat/0", 2: "seat/1", 3: "seat/2"}, 0)[0]

        differences, _ = compare_view(impacts([1, 2]), impacts([2, 1]), 0)
        self.assertEqual([(d["kind"], d["ordinal"]) for d in differences], [("ordered_combat", 1)])

    def test_unknown_sources_are_reported_as_coverage_gaps(self):
        frame = Frame(0, Opcode.PLAY_TARGET_ABILITY, struct.pack(">IIB", 100, 103, 0), 50)
        groups, gaps, _ = project([frame], {103: "seat/0"}, 0)
        self.assertFalse(groups)
        self.assertEqual(gaps["play"], 1)

    def test_damage_window_excludes_recovery_and_late_hits(self):
        frames = [Frame(i, Opcode.HEALTH_IMPACT, struct.pack(">IIfHBB", 2, 1, amount, 7, 1, 0), t)
                  for i, (amount, t) in enumerate([(-12, 20), (4, 30), (-18, 40), (-5, 80)])]
        events = project(frames, {1: "Gwen", 2: "Ringo"}, 0)[0]
        self.assertEqual(damage_totals(events, 50), {("Gwen", "Ringo"): {"hits": 2, "amount": 30}})

    def test_hero_spawn_speed_bonus_precedes_any_movement(self):
        def spawn(bonus):
            body = bytearray(746)
            struct.pack_into(">I", body, 8, 7)
            struct.pack_into(">fff", body, 74, 3.6, bonus, 0)
            return project([Frame(0, Opcode.HERO_SPAWN, body, 0)], {7: "seat/1"}, 0)[0]

        diffs, _ = compare_view(spawn(1 / 6), spawn(0.5), 0)
        self.assertEqual([d["kind"] for d in diffs], ["spawn_move_speed"])

    def test_missing_visibility_row_is_observable_even_when_other_rows_match(self):
        frames = [Frame(i, Opcode.MODIFY_VISIBILITY, struct.pack(">IBBBB", 7, row, 1, mask, 0), 120)
                  for i, (row, mask) in enumerate([(1, 3), (6, 2)])]
        reference = project(frames, {7: "seat/1"}, 0)[0]
        candidate = project(frames[:1], {7: "seat/1"}, 0)[0]
        differences, _ = compare_view(reference, candidate, 0)
        self.assertEqual([d["kind"] for d in differences], ["visibility/6"])
        self.assertIsNone(differences[0]["candidate"])

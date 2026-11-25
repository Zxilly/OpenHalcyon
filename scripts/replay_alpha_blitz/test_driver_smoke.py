"""Run the standalone World driver twice against the checked-in public smoke plan."""
from pathlib import Path
import subprocess
import unittest

from trace_to_jsonl import convert, match_rows

ROOT = Path(__file__).resolve().parents[2]
SAMPLE = "scripts/replay_alpha_blitz/sample/"


class ReplayDriverSmoke(unittest.TestCase):
    def test_motion_and_basic_attack_are_repeatable(self):
        command = ["cargo", "run", "--locked", "--quiet", "-p", "halcyon-sim",
                   "--example", "alpha_blitz_replay", "--", SAMPLE + "plan.tsv",
                   "0", "31", SAMPLE + "roster.tsv"]
        first = subprocess.check_output(command, cwd=ROOT, text=True)
        damage_cutoff = 570
        damage_option = ["--trace-damage-until-tick", str(damage_cutoff)]
        continuation_option = ["--until-end", "31"]
        second = subprocess.check_output(command + damage_option + continuation_option, cwd=ROOT, text=True)
        reversed_options = subprocess.check_output(command + continuation_option + damage_option, cwd=ROOT, text=True)
        self.assertEqual(second, reversed_options)
        for option in (damage_option, continuation_option):
            duplicate = subprocess.run(command + option + option, cwd=ROOT, capture_output=True, text=True)
            self.assertNotEqual(duplicate.returncode, 0)
            self.assertIn(f"duplicate replay option: {option[0]}", duplicate.stderr)
        lines = second.splitlines(keepends=True)
        self.assertEqual(first, "".join(line for line in lines if not line.startswith("match_damage\t")))
        damage = [row for row in match_rows(lines) if row["kind"] == "damage"]
        self.assertTrue(any(row["source"] == 1 and row["target"] != 1 and row["amount"] > 0 for row in damage))
        self.assertTrue(any(row["source"] != 1 and row["target"] != 1 for row in damage))
        self.assertTrue(all(row["tick"] <= damage_cutoff for row in damage))
        traces, finish = convert(first.splitlines(), 0)
        self.assertEqual(finish["world_tick"], 620)
        self.assertEqual([row["status"] for row in traces["dispatch"]], ["accepted"] * 4)
        self.assertTrue(any(row["event"] == "attack" and row["local_source_actor"] == 1
                            for row in traces["combat"]))
        self.assertTrue(any(row["event"].startswith("damage_") and row["tick"] > damage_cutoff
                            for row in traces["combat"]))


if __name__ == "__main__":
    unittest.main()

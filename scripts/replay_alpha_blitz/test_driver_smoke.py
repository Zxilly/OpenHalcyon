"""Run the standalone World driver twice against the checked-in public smoke plan."""
from pathlib import Path
import subprocess
import unittest

from trace_to_jsonl import convert

ROOT = Path(__file__).resolve().parents[2]
SAMPLE = "scripts/replay_alpha_blitz/sample/"


class ReplayDriverSmoke(unittest.TestCase):
    def test_motion_and_basic_attack_are_repeatable(self):
        command = ["cargo", "run", "--locked", "--quiet", "-p", "halcyon-sim",
                   "--example", "alpha_blitz_replay", "--", SAMPLE + "plan.tsv",
                   "0", "31", SAMPLE + "roster.tsv"]
        first = subprocess.check_output(command, cwd=ROOT, text=True)
        second = subprocess.check_output(command, cwd=ROOT, text=True)
        self.assertEqual(first, second)
        traces, finish = convert(first.splitlines(), 0)
        self.assertEqual(finish["world_tick"], 620)
        self.assertEqual([row["status"] for row in traces["dispatch"]], ["accepted"] * 4)
        self.assertTrue(any(row["event"] == "attack" and row["local_source_actor"] == 1
                            for row in traces["combat"]))


if __name__ == "__main__":
    unittest.main()

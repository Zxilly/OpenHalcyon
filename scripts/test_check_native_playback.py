import unittest
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
from tempfile import TemporaryDirectory

from check_native_playback import verify

ROOM = "09e259a2-4977-465e-b6a8-3cba262da9c6"
OTHER_ROOM = "8a913de0-052c-4a6d-8914-5a65a71e1bcd"
START = datetime(2026, 11, 24, tzinfo=timezone.utc)


def timestamp(seconds):
    return (START + timedelta(seconds=seconds)).isoformat()


class PlaybackEvidenceTests(unittest.TestCase):
    def setUp(self):
        self.temp = TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.path = self.root / "receipt.json"
        self.receipt = {
            "room": ROOM,
            "origin": "native_self_recorded",
            "frames_dir": ".",
            "operator_confirmed_replay": True,
            "clock_samples": [{"index": 0, "seconds": 1}, {"index": 1, "seconds": 5}],
            "scoreboard": {"team_points": [1, 2], "seconds": 60, "actors": {"Inara": [1, 1]}},
        }
        self.host = {
            "room": ROOM,
            "terminal_seconds": 60,
            "team_points": [1, 2],
            "actors": [{"hero": "Inara", "points": 1, "equipment": [458]}],
        }
        for name in ("0000.jpg", "0001.jpg", "settlement.png"):
            (self.root / name).write_bytes(b"snapshot witness fixture")
        self.frames(["hud", "hud", "settled"], [1, 5, 10])
        self.context([27797, 27797], [0, 8])

    def rows(self, filename, values):
        (self.root / filename).write_text(
            "".join(json.dumps(row) + "\n" for row in values), encoding="utf-8",
        )

    def frames(self, scenes, seconds):
        self.rows("frames.jsonl", (
            {"index": i, "time": timestamp(when), "scene": scene}
            for i, (scene, when) in enumerate(zip(scenes, seconds, strict=True))
        ))

    def context(self, pids, seconds):
        self.rows("context.jsonl", (
            {"time": timestamp(when), "game_pid": str(pid), "game_activity_visible": True}
            for pid, when in zip(pids, seconds, strict=True)
        ))

    def check(self):
        return verify(self.receipt, self.path, ROOM, self.host)

    def test_complete_continuous_playback(self):
        result = self.check()
        self.assertEqual(result["outcome"], "observed_completion")
        self.assertEqual(result["scoreboard"], "matched")

    def test_missing_middle_frames_with_end_screenshot(self):
        self.frames(["hud", "hud", "settled"], [1, 5, 40])
        self.context([27797, 27797, 27797, 27797], [0, 10, 22, 38])
        result = self.check()
        self.assertEqual(result["outcome"], "gap_or_unknown")
        self.assertTrue(result["end_screenshot_observed"])

    def test_different_pid_with_end_screenshot(self):
        self.context([27797, 30000], [0, 8])
        result = self.check()
        self.assertEqual(result["outcome"], "gap_or_unknown")
        self.assertTrue(result["end_screenshot_observed"])

    def test_other_room_is_rejected(self):
        self.receipt["room"] = OTHER_ROOM
        with self.assertRaises(ValueError):
            self.check()

    def test_reload_observed_before_settlement(self):
        self.frames(["hud", "loading", "settled"], [1, 5, 10])
        self.assertEqual(self.check()["outcome"], "connection_reload")

    def test_matching_exit_and_unmatched_exit_are_distinct(self):
        self.frames(["hud", "hud"], [1, 5])
        self.receipt["process_exits"] = [{
            "time": timestamp(4), "package": "com.superevilmegacorp.game",
            "pid": 27797, "reason": "native_crash",
        }]
        self.assertEqual(self.check()["outcome"], "matching_process_crash")
        self.receipt["process_exits"][0]["pid"] = 111
        self.assertEqual(self.check()["outcome"], "gap_or_unknown")

    def test_unclassified_matching_exit_is_uncertain(self):
        self.receipt["process_exits"] = [{
            "time": timestamp(4), "package": "com.superevilmegacorp.game",
            "pid": 27797, "reason": "unknown",
        }]
        self.assertEqual(self.check()["outcome"], "gap_or_unknown")

    def test_generated_host_does_not_claim_physical_coverage(self):
        self.receipt["origin"] = "generated_host"
        self.assertFalse(self.check()["physical_coverage"])

    def test_selected_replay_crash_during_initial_loading(self):
        self.frames(["loading"], [2])
        self.receipt.update(playback_selected_at=timestamp(1), observation_ended_at=timestamp(8))
        self.receipt["process_exits"] = [{
            "time": timestamp(6), "package": "com.superevilmegacorp.game",
            "pid": 27797, "reason": "native_crash",
        }]
        result = self.check()
        self.assertEqual(result["outcome"], "matching_process_crash")
        self.assertEqual(result["exit_phase"], "loading")
        self.receipt["process_exits"][0]["time"] = timestamp(9)
        self.assertEqual(self.check()["outcome"], "gap_or_unknown")

    def test_confirmed_exit_after_last_sample_before_capture_end(self):
        self.frames(["hud", "hud"], [2, 5])
        self.receipt.update(playback_selected_at=timestamp(1), observation_ended_at=timestamp(10))
        self.receipt["process_exits"] = [{
            "time": timestamp(9), "package": "com.superevilmegacorp.game",
            "pid": 27797, "reason": "exit_signal",
        }]
        result = self.check()
        self.assertEqual(result["outcome"], "matching_process_exit")
        self.assertEqual(result["exit_phase"], "playback")
        self.context([27797, 30000], [0, 8])
        self.assertEqual(self.check()["outcome"], "gap_or_unknown")


if __name__ == "__main__":
    unittest.main()

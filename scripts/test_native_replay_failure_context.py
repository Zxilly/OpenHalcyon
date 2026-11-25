import json
import os
from pathlib import Path
import unittest
from unittest.mock import Mock

from native_replay_failure_context import failure_context, guarded_ui_snapshot


class FailureContextTests(unittest.TestCase):
    def test_process_change_wins_over_missing_or_failed_chooser_snapshot(self):
        for snapshot in (Mock(return_value=None), Mock(side_effect=OSError("UI unavailable"))):
            guard = Mock(side_effect=[None, ValueError("game process changed")])
            with self.assertRaisesRegex(ValueError, "process changed"):
                guarded_ui_snapshot(guard, snapshot)
            snapshot.assert_called_once()
        guard = Mock()
        self.assertIsNone(guarded_ui_snapshot(guard, lambda: None))
        self.assertEqual(guard.call_count, 2)

    def test_mount_context_exposes_chooser_step_and_self_exit(self):
        start = "2026-11-25T10:09:48+08:00"
        stop = "2026-11-25T10:14:10+08:00"
        watchdog = {"observed_pid": "4456", "time": stop,
                    "exit_info": [{"pid": "2453", "time": "2026-11-25 10:14:03.327",
                                   "reason": 1, "status": 0}]}
        result = failure_context("observing", "2453", start, stop,
                                 {"phase": "mount", "step": "chooser"}, watchdog)
        self.assertEqual((result["phase"], result["step"]), ("mount", "chooser"))
        self.assertEqual((result["expected_pid"], result["observed_pid"]), (2453, 4456))
        self.assertEqual((result["exits"][0]["reason"], result["exits"][0]["status"]), (1, 0))

    def test_when_watchdog_has_no_phase_unknown_is_distinct_from_playback(self):
        result = failure_context("observing", "9182", "2026-11-24T23:54:32+08:00",
                                 "2026-11-24T23:56:48+08:00")
        self.assertEqual(result["phase"], "unknown")
        self.assertEqual(result["expected_pid"], 9182)
        self.assertEqual(result["observation"], "unknown")
        self.assertFalse(result["exit_census_available"])

    def test_bounded_replace_and_exit_window(self):
        status = {"pid": "9170", "time": "2026-11-24T23:56:55+08:00", "exit_info": [
            {"pid": "9182", "time": "2026-11-24 23:56:47.244", "reason": 2, "status": 11},
            {"pid": "9182", "time": "2026-11-24 23:57:47.244", "reason": 2, "status": 11},
            {"pid": "9182", "time": "2026-11-24 23:56:47.244", "reason": 2, "status": 11,
             "package": "com.example.other"},
        ]}
        result = failure_context("observing", "9182", "2026-11-24T23:54:32+08:00",
                                 "2026-11-24T23:56:48+08:00", {"phase": "carrier"},
                                 {"observed_pid": None, "time": "2026-11-24T23:56:48+08:00"}, status)
        self.assertEqual(result["phase"], "carrier")
        self.assertEqual(result["observation"], "absent")
        self.assertIsNone(result["observed_pid"])
        self.assertEqual(result["exits"], [
            {"pid": 9182, "timestamp": "2026-11-24T23:56:47.244000+08:00", "reason": 2, "status": 11},
        ])

    @unittest.skipUnless(os.environ.get("HALCYON_QA_VISUAL_FIXTURE_DIR"), "requires archived controller files")
    def test_real_2da22871_abort_is_a_carrier_failure(self):
        control = Path(os.environ["HALCYON_QA_VISUAL_FIXTURE_DIR"])
        job = control.parent / "unattended-replay-flicker-corrected1125" / "747b7ffd-efeb-ef7f-7635-80a8319456f1"
        exit_path = control / "2026-11-24_23-56-47.244-pid9182" / "exit.json"
        if not exit_path.is_file() or not job.is_dir():
            self.skipTest("requires actual carrier failure and Android exit")
        receipt = json.loads((job / "device/device-result.json").read_text(encoding="utf-8"))
        passive = json.loads((job / "device/failure-frames/context.jsonl").read_text().splitlines()[-1])
        native_exit = json.loads(exit_path.read_text(encoding="utf-8"))
        self.assertEqual(receipt["carrier_room"], "2da22871-a987-401b-895a-daacc7a462a2")
        self.assertNotIn("playback_frames", receipt)
        self.assertFalse((job / "device/failure-frames/mount-chooser.png").exists())
        context = failure_context("observing", native_exit["pid"], receipt["started_at"],
                                  receipt["ended_at"], {"phase": "carrier"},
                                  {"exit_info": [native_exit]}, last_passive=passive)
        self.assertEqual(context["phase"], "carrier")
        self.assertEqual(context["expected_pid"], 9182)
        self.assertIsNone(context["observed_pid"])
        self.assertEqual(context["exits"][0]["status"], 11)
        self.assertEqual(context["exits"][0]["timestamp"], "2026-11-24T23:56:47.244000+08:00")


if __name__ == "__main__":
    unittest.main()

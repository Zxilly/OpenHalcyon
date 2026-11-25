import hashlib
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from zipfile import ZipFile

import check_generated_native_playback as verifier
from native_replay_visuals import board

ROOM = "f4faff7c-6ff9-fff7-831b-d68f294cff41"
CARRIER = "4bfc900d-60c2-43fa-8460-f2c82ba08522"
GENERATED = {"team_points": [15, 14], "seconds": 191,
             "rows": [[[6, 5], [1, 5], [7, 4]], [[8, 6], [1, 4], [4, 5]]]}
CARRIER_BOARD = {"team_points": [0, 14], "seconds": 315, "rows": [[], []]}


class VerdictTests(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.host = {"room": ROOM, "chunks": 1, "terminal_tick": 3830,
                     "terminal_seconds": 191.5, "team_points": [15, 14],
                     "actors": [{"team": team, "points": points, "equipment": [1] * items}
                                for team, rows in enumerate(GENERATED["rows"], 1)
                                for points, items in rows]}
        archive = self.root / "bundle.zip"
        with ZipFile(archive, "w") as zip_file:
            zip_file.writestr("replay.json", json.dumps({"version": 1, "match_uuid": ROOM,
                              "team_points": [15, 14], "terminal_tick": 3830, "chunks": [{}]}))
        sha = hashlib.sha256(archive.read_bytes()).hexdigest()
        self.job = dict(version=1, room=ROOM, bundle=str(archive), bundle_sha256=sha,
                        device_directory=str(self.root), host_expected=str(self.root / "host.json"),
                        device_result=str(self.root / "device.json"))
        self.receipt = dict(version=1, room=ROOM, archive_sha256=sha, carrier_room=CARRIER,
                            status="completed", process_exits=[], process_samples="context.jsonl",
                            playback_frames="playback.jsonl", carrier_settlement="carrier.png",
                            native_chunk_access="access.png", restore="restore.png",
                            native_chunk_access_ui="access.xml", restore_ui="restore.xml",
                            playback_selected_at=self.at(1), observation_ended_at=self.at(13))
        self.files("context.jsonl", (dict(time=self.at(s), game_pid="32", game_activity_visible=True)
                                     for s in (0, 5, 12)))
        self.files("playback.jsonl", (dict(time=self.at(t), image=f"{t}.png", scene=scene)
                                      for t, scene in ((1, "hud"), (6, "hud"), (13, "settled"))))
        for png in ("1.png", "6.png", "13.png", "carrier.png", "access.png", "restore.png"):
            (self.root / png).touch()
        self.ui("access.xml", ("Native filenames contained verified imported bytes at mount.",
                               "1 chunk opened, 1 accessed.", "First open chunk 0 at +1 ms.",
                               "First access chunk 0 at +1 ms."))
        self.ui("restore.xml", ("Original recording restored.",))

    @staticmethod
    def at(second):
        return f"2026-11-25T00:00:{second:02}+08:00"

    def files(self, name, rows):
        (self.root / name).write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")

    def ui(self, name, lines):
        text = "\n".join(f'<node package="{verifier.GAME_PACKAGE}" text="{line}" />' for line in lines)
        (self.root / name).write_text(f"<hierarchy>{text}</hierarchy>", encoding="utf-8")

    def check(self, terminal=None, carrier=None, clocks=None):
        (self.root / "device.json").write_text(json.dumps(self.receipt), encoding="utf-8")
        (self.root / "host.json").write_text(json.dumps(self.host), encoding="utf-8")
        terminal = GENERATED if terminal is None else terminal
        carrier = CARRIER_BOARD if carrier is None else carrier
        output = {}
        with patch.object(verifier, "board", side_effect=[terminal, carrier]), \
             patch.object(verifier, "with_clock", return_value=[{"seconds": 2}] if clocks is None else clocks), \
             patch.object(verifier, "screen"), patch.object(verifier, "verify_picker_capture"):
            verifier.validate(self.job, output)
        return output

    def expect(self, status, reason, **evidence):
        with self.assertRaises(verifier.Verdict) as caught:
            self.check(**evidence)
        self.assertEqual(caught.exception.status, status)
        self.assertIn(reason, str(caught.exception))

    def test_complete_while_hero_names_remain_unverified(self):
        output = self.check()
        self.assertEqual(output["hero_names"], "unverified")
        self.assertEqual(output["restoration"], "verified")

    def test_api_receipts_must_bind_mount_restore_and_actual_chunk_reads(self):
        digest = self.job["bundle_sha256"]
        staged = {"sha256": digest, "match_uuid": ROOM, "chunks": 1, "terminal_tick": 3830}
        evidence = {"pid": 32, "staged": staged, "mounted": False}
        mounted = dict(evidence, mounted=True)
        observation = "Native filenames contained verified imported bytes at mount.\n"
        observation += "1 chunk opened, 1 accessed.\nFirst open chunk 0 at +1 ms.\nFirst access chunk 0 at +1 ms."
        access = dict(mounted, observation=observation, native_reads_observed=True,
                      native_chunks_opened=1, native_chunks_accessed=1)
        restore = {"response": {"mounted": False}, "state": evidence}
        mount = {"archive_sha256": digest, "carrier_uuid": CARRIER,
                 "session_uuid": "2855a219-f537-4441-a001-128b0382ba49", "state": mounted}
        self.receipt.update(api_staging="stage.json", mount_api="mount.json", playback_request_api="start.json",
                            native_chunk_access_api="access.json", restore_api="restore.json",
                            playback_terminal_api="terminal.json")
        self.files("stage.json", [evidence])
        self.files("mount.json", [mount])
        self.files("start.json", [{"playback_requested": True}])
        self.files("terminal.json", [{"playback_requested": True, "scene": "replay_settlement"}])
        self.files("access.json", [access])
        self.files("restore.json", [restore])
        self.assertEqual(self.check()["chunks_verified"], 1)
        self.files("terminal.json", [{"playback_requested": True, "scene": "carrier_settlement"}])
        self.expect("inconclusive", "did not confirm the completed replay scene")
        self.files("terminal.json", [{"playback_requested": True, "scene": "replay_settlement"}])
        self.files("access.json", [dict(access, observation="1 chunk opened, 1 accessed.")])
        self.expect("inconclusive", "mounted filename digest evidence missing")
        self.files("access.json", [access])
        self.files("mount.json", [dict(mount, carrier_uuid=ROOM)])
        self.expect("failed", "native replay API mount identity mismatch")

    def test_wrong_receipt_room_fails(self):
        self.receipt["room"] = CARRIER
        self.expect("failed", "room mismatch")

    def test_readable_host_fallback_fails(self):
        self.expect("failed", "matches the carrier", terminal=CARRIER_BOARD)

    def test_similar_carrier_is_inconclusive(self):
        self.expect("inconclusive", "identities coincide", carrier=GENERATED)

    def test_unreadable_equipment_is_inconclusive(self):
        unreadable = dict(GENERATED, rows=[[[6, None], [1, 5], [7, 4]], GENERATED["rows"][1]])
        self.expect("inconclusive", "unreadable individual", terminal=unreadable)

    def test_equipment_mismatch_fails_even_with_matching_total(self):
        mismatch = dict(GENERATED, rows=[[[6, 6], [1, 5], [7, 4]], GENERATED["rows"][1]])
        self.expect("failed", "equipment pairs differ", terminal=mismatch)

    def test_missing_hud_does_not_pass(self):
        self.expect("inconclusive", "HUD clock progression", clocks=[])

    def test_process_change_fails(self):
        self.files("context.jsonl", (dict(time=self.at(s), game_pid=str(pid), game_activity_visible=True)
                                     for s, pid in ((0, 32), (5, 39))))
        self.expect("failed", "PID changed")

    def test_no_process_history_is_inconclusive(self):
        del self.receipt["process_exits"]
        self.expect("inconclusive", "exit census missing")

    def test_no_chunk_reads_or_explicit_restore_never_pass(self):
        self.ui("restore.xml", ("OpenHalcyon Replay",))
        self.expect("inconclusive", "restoration unconfirmed")
        self.ui("access.xml", ("OpenHalcyon Replay",))
        self.expect("inconclusive", "mounted filename digest evidence missing")


@unittest.skipUnless(os.environ.get("HALCYON_QA_VISUAL_FIXTURE_DIR"), "requires archived Android captures")
class ArchivedCaptureTests(unittest.TestCase):
    root = Path(os.environ.get("HALCYON_QA_VISUAL_FIXTURE_DIR", "."))

    def test_replay_with_blank_local_name_preserves_raise_of_its_point_label(self):
        capture = (self.root.parent / "unattended-device-adapter-trial1125" /
                   "daf2ff74-7f79-7eff-fdff-a39142e94d4a" / "device" / "frames" / "playback-0115.png")
        if not capture.is_file():
            self.skipTest("requires the archived daf2ff74 native terminal frame")
        self.assertEqual(board(capture), {
            "team_points": [8, 6], "seconds": 314,
            "rows": [[[2, 5], [2, 5], [1, 5]], [[1, 5], [2, 5], [3, 5]]],
        })

    def test_native_replay_terminal_with_dim_clock(self):
        capture = (self.root.parent / "unattended-device-adapter-trial1125" /
                   "75ff7fff-7ffb-eef7-3604-bb049b25d7f9" / "device-zone-fixed-unlocked1125" /
                   "frames" / "playback-0050.png")
        if not capture.is_file():
            self.skipTest("requires the archived 75ff native terminal frame")
        verifier.verify_picker_capture(capture.parent.parent / "restore.png")
        self.assertEqual(board(capture), {
            "team_points": [15, 6], "seconds": 126,
            "rows": [[[3, 5], [1, 3], [10, 4]], [[4, 5], [1, 3], [1, 3]]],
        })

    def test_real_generated_and_wrong_room_terminal(self):
        self.assertEqual(board(self.root / "frames-linear-live/playback-0085.png"), GENERATED)
        self.assertEqual(board(self.root / "frames-linear-live/settlement.png", False), CARRIER_BOARD)
        wrong = board(self.root / "frames-imported-playback/settlement.png")
        self.assertEqual((wrong["team_points"], wrong["seconds"]), ([15, 10], 201))
        earlier = board(self.root / "frames-dura-live/playback-0086.png")
        self.assertEqual([row[1] for team in earlier["rows"] for row in team], [6] * 6)

    def test_initial_settlement_with_disabled_finish_has_complete_native_board(self):
        captures = self.root.parent / "native-replay-747b-terminal-fixture1125"
        if not captures.is_dir():
            self.skipTest("requires archived disabled-Finish native terminal")
        self.assertIsNone(board(captures / "playback-0108.png"))
        self.assertEqual(board(captures / "playback-0109.png"), {
            "team_points": [17, 14],
            "seconds": 296,
            "rows": [[[2, 5], [6, 5], [7, 5]], [[1, 4], [9, 5], [4, 5]]],
        })

    def test_real_hud_clock_advances(self):
        folder = self.root / "frames-linear-live"
        frames = verifier.read_rows(folder / "playback.jsonl")
        samples = []
        for row in frames:
            if row["scene"] == "hud":
                name = f"playback-{row['index']:04d}.png"
                samples.append((dict(row, image=name), folder / name))
        results = verifier.with_clock(samples, 191)
        self.assertLess(results[0]["seconds"], 45)
        self.assertGreater(results[-1]["seconds"], 165)


if __name__ == "__main__":
    unittest.main()

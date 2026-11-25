import importlib.util
import json
import xml.etree.ElementTree as ET
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from PIL import Image, ImageChops

from native_replay_viewport import (
    CONTENT_WIDTH, SCREEN, SIDE_INSET, align, compare_native_region,
    draft_start_offset, native_inset, open_rgb, physical_click,
)
from native_replay_visuals import board, replay_clock


def with_inset(image, origin):
    canonical = align(image, native_inset(image))
    result = Image.new("RGB", SCREEN)
    result.paste(canonical.crop((0, 0, CONTENT_WIDTH, SCREEN[1])), (origin, 0))
    return result


@unittest.skipUnless(importlib.util.find_spec("msvcrt"), "requires Windows controller")
class DraftResumeTests(unittest.TestCase):
    def test_requires_exact_draft_receipt_room_hash_and_single_carrier(self):
        from native_replay_runner import draft_resume_carrier

        room = "747b7ffd-efeb-ef7f-7635-80a8319456f1"
        carrier = "57f897c9-f8ea-4f5c-9efa-4b2c4e2ff1c8"
        digest = "a" * 64
        prior = dict(status="failed", room=room, archive_sha256=digest, carrier_room=carrier,
                     error="unexpected screen draft difference 52.05")
        self.assertEqual(draft_resume_carrier(prior, room, digest, [carrier], carrier), carrier)
        text_rejection = dict(prior, error="draft Start Game text not recognized")
        self.assertEqual(draft_resume_carrier(text_rejection, room, digest, [carrier], carrier), carrier)
        for negative in (dict(prior, error="game process changed"), dict(prior, archive_sha256="b" * 64)):
            with self.assertRaises(ValueError):
                draft_resume_carrier(negative, room, digest, [carrier], carrier)
        for active, current in (([], carrier), ([carrier, room], carrier), ([carrier], room)):
            with self.assertRaises(ValueError):
                draft_resume_carrier(prior, room, digest, active, current)

    def test_verifies_same_pid_across_receipt_and_controller_schema(self):
        from native_replay_runner import can_resume_process

        context = dict(expected_pid=2453, observed_pid=2453, exit_census_available=True, exits=[])
        self.assertTrue(can_resume_process(context, {"pid": "2453"}))
        self.assertFalse(can_resume_process(context, {"pid": "11478"}))
        self.assertFalse(can_resume_process(dict(context, exits=[{"status": 11}]), {"pid": "2453"}))
        self.assertFalse(can_resume_process(dict(context, exit_census_available=False), {"pid": "2453"}))


@unittest.skipUnless(importlib.util.find_spec("msvcrt"), "requires Windows controller")
class PickerSelectionTests(unittest.TestCase):
    @unittest.skipUnless(os.environ.get("HALCYON_QA_VISUAL_FIXTURE_DIR"), "requires archived lock screen")
    def test_real_keyguard_stops_before_picker_input(self):
        from native_replay_runner import behind_keyguard

        control = Path(os.environ["HALCYON_QA_VISUAL_FIXTURE_DIR"])
        lock_screen = control / "ui-job39d94929a724.json"
        picker = control / "ui-job0af14c43523e.json"
        if not lock_screen.is_file() or not picker.is_file():
            self.skipTest("requires actual lock and picker hierarchies")
        def tree(path):
            return ET.fromstring(json.loads(path.read_text(encoding="utf-8-sig"))["ui"])
        self.assertTrue(behind_keyguard(tree(lock_screen)))
        self.assertFalse(behind_keyguard(tree(picker)))

    def test_intentional_cold_transition_requires_new_and_observed_pid(self):
        from native_replay_runner import fresh_session_pid

        restart = dict(intentional_restart=True, previous_pid="20018", pid="29362")
        self.assertEqual(fresh_session_pid(restart, {"pid": "29362"}), "29362")
        self.assertEqual(fresh_session_pid(dict(restart, pid=None), {"pid": "29362"}), "29362")
        for bad in (dict(restart, intentional_restart=False), dict(restart, pid="20018"),
                    dict(restart, previous_pid="29362")):
            with self.assertRaisesRegex(ValueError, "fresh game session not verified"):
                fresh_session_pid(bad, {"pid": "29362"})
        with self.assertRaisesRegex(ValueError, "fresh game session not verified"):
            fresh_session_pid(restart, {"pid": None})

    def test_file_selection_requires_enabled_documents_row_and_exact_name(self):
        from native_replay_runner import document_row_click, staging_confirmation
        directory = ET.fromstring(
            '<hierarchy><node package="com.google.android.documentsui" '
            'resource-id="com.google.android.documentsui:id/item_root" enabled="true" clickable="true" '
            'bounds="[0,90][2250,276]">'
            '<node package="com.google.android.documentsui" text="demo.zip" bounds="[198,116][1787,175]"/>'
             '</node><node package="com.google.android.documentsui" resource-id="com.google.android.documentsui:id/collapsing_toolbar" '
            'bounds="[0,90][2250,225]"/></hierarchy>')
        self.assertEqual(document_row_click(directory, "demo.zip"), (900, 250))
        self.assertIsNone(document_row_click(directory, "other-demo.zip"))
        directory[0].set("enabled", "false")
        self.assertIsNone(document_row_click(directory, "demo.zip"))
        self.assertFalse(staging_confirmation(directory, 13))
        picker = ET.fromstring('<hierarchy><node text="Archive verified and staged (12 chunks)."/></hierarchy>')
        self.assertTrue(staging_confirmation(picker, 12))
        self.assertFalse(staging_confirmation(picker, 13))

    @unittest.skipUnless(os.environ.get("HALCYON_QA_VISUAL_FIXTURE_DIR"), "requires archived SAF hierarchy")
    def test_archive_selection_uses_real_clickable_row_not_clipped_title(self):
        from native_replay_runner import document_row_click, documents_open, staging_confirmation

        control = Path(os.environ["HALCYON_QA_VISUAL_FIXTURE_DIR"])
        names = ("ui-job0af14c43523e.json", "ui-job4596bc3ed0f3.json", "ui-staging-tree-75ff.json")
        if any(not (control / name).exists() for name in names):
            self.skipTest("missing exact 75ff SAF observations before and after the ignored tap")
        filename = "44948faf3024f72bcac1dd4071f9a8c9e9f4ee365e2a142e039ef216f3d55049.zip"
        for name in names:
            reply = json.loads((control / name).read_text(encoding="utf-8-sig"))
            directory = ET.fromstring(reply["ui"])
            self.assertTrue(documents_open(directory))
            self.assertEqual(document_row_click(directory, filename), (900, 250))
            self.assertFalse(staging_confirmation(directory, 13))


class ViewportTests(unittest.TestCase):
    def test_native_region_and_tap_translate_in_both_directions(self):
        left = Image.new("RGB", SCREEN)
        left.paste((70, 99, 123), (90, 0, 2340, 1080))
        right = with_inset(left, 0)
        self.assertEqual((native_inset(left), native_inset(right)), (90, 0))
        self.assertIsNone(ImageChops.difference(align(left, 90), align(right, 0)).getbbox())
        box = (1600, 860, 2208, 1029)
        self.assertEqual(compare_native_region(right, left, box), (0, -90))
        self.assertEqual(compare_native_region(left, right, box), (0, 90))
        self.assertEqual(physical_click(1940, 944, -90), (1850, 944))
        self.assertEqual(physical_click(1850, 944, 90), (1940, 944))

    def test_refuses_ambiguous_or_unrecognized_native_viewport(self):
        tiny = Image.new("RGB", (30, 40))
        blank = Image.new("RGB", SCREEN)
        self.assertIsNone(native_inset(blank))
        with self.assertRaises(ValueError):
            native_inset(tiny)
        with self.assertRaisesRegex(ValueError, "unique"):
            compare_native_region(blank, blank, (1600, 860, 2208, 1029))


@unittest.skipUnless(os.environ.get("HALCYON_QA_VISUAL_FIXTURE_DIR"), "requires archived Android captures")
class ArchivedViewportTests(unittest.TestCase):
    control = Path(os.environ.get("HALCYON_QA_VISUAL_FIXTURE_DIR", "."))

    def test_real_opposite_inset_home_frames_match(self):
        home = (self.control.parent / "unattended-device-adapter-trial1125"
                / "5276efff-ef6d-ffff-45b3-45f21fa6584c" / "device" / "home.png")
        if not home.is_file():
            self.skipTest("requires actual right-inset home fixture")
        a = open_rgb(home)
        b = open_rgb(self.control / "ui-linear-home.png")
        self.assertEqual((native_inset(a), native_inset(b)), (0, 90))
        difference, offset = compare_native_region(a, b, (1730, 860, 2208, 1029))
        self.assertLess(difference, 5)
        self.assertEqual(offset, -90)

    def test_draft_start_accepts_both_insets_and_animated_fill(self):
        current = self.control.parent / "unattended-replay-flicker-corrected-api1125"
        draft = next(current.rglob("draft.png"), None)
        if draft is None:
            self.skipTest("requires actual animated draft fixture")
        reference = open_rgb(self.control / "ui-linear-pick-screen.png")
        observed = open_rgb(draft)
        self.assertEqual(draft_start_offset(observed, reference), -90)
        self.assertEqual(draft_start_offset(reference, observed), 90)
        for wrong in ("home.png", "difficulty.png"):
            with self.assertRaisesRegex(ValueError, "not recognized"):
                draft_start_offset(open_rgb(draft.with_name(wrong)), reference)
        for box in ((1080, 926, 1160, 1001), (1040, 1002, 1210, 1044), (952, 940, 959, 1025)):
            invalid = observed.copy()
            invalid.paste((0, 138, 0), box)
            with self.assertRaisesRegex(ValueError, "not recognized"):
                draft_start_offset(invalid, reference)

    def test_peak_draft_pulse_preserves_start_text_at_both_insets(self):
        folder = (self.control.parent / "unattended-device-adapter-trial1125"
                  / "fffefff7-ffc9-effe-955a-ef49b61a2d05" / "device")
        captured = folder / "draft.png"
        if not captured.is_file():
            self.skipTest("requires the archived peak-pulse draft")
        reference = open_rgb(self.control / "ui-linear-pick-screen.png")
        observed = open_rgb(captured)
        for origin in (0, SIDE_INSET):
            self.assertEqual(draft_start_offset(with_inset(observed, origin), reference),
                             origin - native_inset(reference))
        observed.paste((160, 200, 150), (1040, 1002, 1210, 1044))
        with self.assertRaisesRegex(ValueError, "text not recognized"):
            draft_start_offset(observed, reference)

    def test_reads_dimmed_native_carrier_duration_at_both_insets(self):
        carrier = self.control / "frames-job5cdad7cd4531" / "settlement.png"
        if not carrier.is_file():
            self.skipTest("requires the captured dimmed carrier timer")
        image = open_rgb(carrier)
        with TemporaryDirectory() as folder:
            for origin in (0, SIDE_INSET):
                shifted = Path(folder) / f"dimmed-{origin}.png"
                with_inset(image, origin).save(shifted)
                self.assertEqual(board(shifted, include_seats=False),
                                 dict(team_points=[2, 15], seconds=170, rows=[[], []]))
                self.assertIsNone(board(shifted, include_seats=True))

    def test_reads_raised_and_opposite_tint_points_from_native_replay(self):
        terminal = self.control / "frames-job3d912d04478a" / "playback-0048.png"
        if not terminal.is_file():
            self.skipTest("requires the captured native replay terminal")
        image = open_rgb(terminal)
        with TemporaryDirectory() as folder:
            for origin in (0, SIDE_INSET):
                shifted = Path(folder) / f"mixed-tint-{origin}.png"
                with_inset(image, origin).save(shifted)
                self.assertEqual(board(shifted), {
                    "team_points": [16, 3], "seconds": 118,
                    "rows": [[[14, 5], [2, 4], [0, 6]], [[2, 3], [0, 3], [0, 4]]],
                })

    def test_real_terminal_and_hud_survive_both_insets(self):
        samples = self.control / "frames-linear-live"
        terminal = samples / "playback-0085.png"
        hud = next(path for path in sorted(samples.glob("playback-*.png")) if replay_clock(path) is not None)
        with TemporaryDirectory() as folder:
            for origin in (0, SIDE_INSET):
                for path, recognition in ((terminal, board), (hud, replay_clock)):
                    shifted = Path(folder) / path.name
                    with_inset(open_rgb(path), origin).save(shifted)
                    self.assertEqual(native_inset(open_rgb(shifted)), origin)
                    self.assertIsNotNone(recognition(path))
                    self.assertEqual(recognition(path), recognition(shifted))


if __name__ == "__main__":
    unittest.main()

import io
import struct
import unittest
from unittest.mock import Mock, patch
import zlib

import check_windows_blitz as windows
import vg_desktop as vg


class CrashSummaryTests(unittest.TestCase):
    def dump(self, pc):
        # Two MINIDUMP_DIRECTORY entries. The Windows image is relocated,
        # so only its offset is useful for comparing separate guest runs.
        blob = bytearray(430)
        struct.pack_into("<4s4xII", blob, 0, b"MDMP", 2, 32)
        struct.pack_into("<IIIIII", blob, 32, 4, 112, 56, 6, 168, 168)
        struct.pack_into("<IQI8xI", blob, 56, 1, 0x210000, 0x900000, 336)
        struct.pack_into("<I12xQ", blob, 176, 0xC0000005, pc)
        name = r"C:\local-guest\Vainglory.exe".encode("utf-16-le")
        struct.pack_into("<I", blob, 336, len(name))
        blob[340 : 340 + len(name)] = name
        return blob

    def test_report_contains_no_paths_or_absolute_addresses(self):
        self.assertEqual(
            vg.crash_summary(io.BytesIO(self.dump(0x2A4D78))),
            "client exception code=0xC0000005 image_rva=0x94D78",
        )
        for pc in (0x20FFFF, 0xB10000):
            self.assertEqual(
                vg.crash_summary(io.BytesIO(self.dump(pc))),
                "client exception code=0xC0000005",
            )

    def test_incomplete_dump_does_not_hide_exit(self):
        for n in (0, 8, 32, 56, 177, 199):
            self.assertIsNone(vg.crash_summary(io.BytesIO(self.dump(0x2A4D78)[:n])))
        malformed = self.dump(0x2A4D78)
        struct.pack_into("<I", malformed, 8, 0xFFFFFFFF)
        self.assertIsNone(vg.crash_summary(io.BytesIO(malformed)))


class WindowsFlowTests(unittest.TestCase):
    def test_draft_tries_another_card_only_until_lock_in(self):
        shot, click = Mock(), Mock()
        with patch.object(windows, "expect", side_effect=[TimeoutError(), None]) as ack:
            windows.lock_hero(shot, click)
        self.assertEqual(
            [c.args for c in click.call_args_list],
            [(240, 480), (513, 545), (703, 480), (513, 545)],
        )
        self.assertEqual(ack.call_count, 2)
        ack.assert_called_with("game first client opcode=0x0463", 5)
        shot.assert_called_with("draft-Celeste")
        with patch.object(windows, "expect", side_effect=RuntimeError("client exited")):
            with self.assertRaises(RuntimeError):
                windows.lock_hero(shot, click)
        self.assertEqual(click.call_count, 6)
        with patch.object(windows, "expect", side_effect=TimeoutError()):
            with self.assertRaises(TimeoutError):
                windows.lock_hero(shot, click)
        self.assertEqual(click.call_count, 16)

    def test_vision_retries_only_an_unsent_command(self):
        shot, click = Mock(), Mock()
        with patch.object(windows, "expect", side_effect=[TimeoutError(), None, None]):
            windows.signal_vision(shot, click)
        self.assertEqual(click.call_count, 4)
        shot.assert_called_with("ping")
        with patch.object(windows, "expect", side_effect=[None, TimeoutError()]):
            with self.assertRaises(TimeoutError):
                windows.signal_vision(shot, click)
        self.assertEqual(click.call_count, 6)
        with patch.object(windows, "expect", side_effect=RuntimeError("client exited")):
            with self.assertRaises(RuntimeError):
                windows.signal_vision(shot, click)
        self.assertEqual(click.call_count, 8)

    def test_click_stops_after_ack_and_never_retries_a_client_exit(self):
        shot, click = Mock(), Mock()
        args = (shot, click, "upgrade-b", (514, 513), "game first client opcode=0x0436")
        with patch.object(windows, "expect", side_effect=[TimeoutError(), None]) as ack:
            windows.click_until_sent(*args)
        ack.assert_called_with("game first client opcode=0x0436", 6)
        click.assert_called_with(514, 513)
        self.assertEqual(click.call_count, 2)
        shot.assert_called_with("upgrade-b-1")
        with patch.object(windows, "expect", side_effect=RuntimeError("client exited")):
            with self.assertRaises(RuntimeError):
                windows.click_until_sent(*args)
        self.assertEqual(click.call_count, 3)
        with patch.object(windows, "expect", side_effect=TimeoutError()):
            with self.assertRaises(TimeoutError):
                windows.click_until_sent(*args)
        self.assertEqual(click.call_count, 6)

    def test_recorded_fold_measurements_require_correct_queue_channel_and_size(self):
        # 102405 Solo Bots Fold. Optional traffic may be interleaved.
        observed = (
            ("0458", 6),
            ("046B", 6),
            ("045E", 14),
            ("0463", 6),
            ("045F", 6),
            ("046E", 6),
            ("0471", 6),
            ("0000", 6),
            ("0485", 6),
            ("0436", 6),
            ("0439", 14),
            ("03F4", 14),
            ("0412", 14),
            ("044F", 22),
        )
        log = "\n".join(
            f"game shape queue=solo_bots channel=Control opcode=0x{code} body_bytes={size}"
            for code, size in observed
        )
        windows.verify_messages(log, "3v3")
        blitz = log.replace("queue=solo_bots", "queue=blitz_bots_solo").replace(
            "0x0439 body_bytes=14", "0x0484 body_bytes=6"
        )
        windows.verify_messages(blitz, "blitz")
        practice = blitz.replace("queue=blitz_bots_solo", "queue=5v5_practice")
        windows.verify_messages(practice, "practice")
        with self.assertRaisesRegex(RuntimeError, "missing measurements for 0x0484"):
            windows.verify_messages(
                "\n".join(
                    line for line in practice.splitlines() if "0x0484" not in line
                ),
                "practice",
            )
        with self.assertRaisesRegex(RuntimeError, "missing measurements for 0x0484"):
            windows.verify_messages(
                "\n".join(line for line in blitz.splitlines() if "0x0484" not in line),
                "blitz",
            )
        with self.assertRaisesRegex(RuntimeError, "0x0484 got Control 14 bytes"):
            windows.verify_messages(
                blitz.replace("0x0484 body_bytes=6", "0x0484 body_bytes=14"), "blitz"
            )
        with self.assertRaisesRegex(RuntimeError, "missing measurements for 0x0439"):
            windows.verify_messages(
                "\n".join(line for line in log.splitlines() if "0x0439" not in line),
                "3v3",
            )
        with self.assertRaisesRegex(RuntimeError, "0x0439 got Control 6 bytes"):
            windows.verify_messages(
                log.replace("0x0439 body_bytes=14", "0x0439 body_bytes=6"), "3v3"
            )
        with self.assertRaisesRegex(RuntimeError, "expected 5v5_bots_solo"):
            windows.verify_messages(log, "5v5")
        with self.assertRaisesRegex(RuntimeError, "0x045E"):
            windows.verify_messages(log.replace("body_bytes=14", "body_bytes=8"), "3v3")
        with self.assertRaisesRegex(RuntimeError, "0x0458"):
            windows.verify_messages(log.replace("Control", "Game", 1), "3v3")
        with self.assertRaisesRegex(RuntimeError, "missing measurements for 0x044F"):
            windows.verify_messages(log.rsplit("\n", 1)[0], "3v3")


class DesktopDiagnosticsTests(unittest.TestCase):
    def test_quick_message_only_reports_known_results_and_selectors(self):
        prefix = "DEBUG openhalcyon::client_message: hud quick message "
        self.assertEqual(
            list(
                vg.observations(
                    [
                        prefix + "selector=Vision outcome=Accepted actor=private",
                        prefix + "selector=Unknown outcome=Unsupported",
                        prefix + "selector=private outcome=Accepted",
                        prefix + "selector=Vision outcome=private",
                    ]
                )
            ),
            [
                "game quick selector=Vision outcome=Accepted",
                "game quick selector=Unknown outcome=Unsupported",
            ],
        )

    def test_scene_trace_only_retains_numeric_spawn_identity(self):
        event = "game spawn template=333 skin=0x4DD5B7D0 actor=17342"
        self.assertEqual(
            list(
                vg.observations(
                    [
                        "DEBUG openhalcyon::scene_spawn: " + event + " body=omitted",
                        event.replace("333", "unstructured"),
                        event.replace("17342", "17342suffix"),
                        event.replace("4DD5B7D0", "4DD5B7D012"),
                    ]
                )
            ),
            [event],
        )

    BASES = (
        "game spawn template=329 skin=0xB53588B5 actor=6530\n"
        "game spawn template=329 skin=0xB53588B5 actor=6531\n"
    )
    SHOPS = BASES + (
        "game spawn template=330 skin=0xC10B41DA actor=6532\n"
        "game spawn template=330 skin=0xC10B41DA actor=6533\n"
    )

    def test_solo_rise_requires_both_shops_and_dragon_skins(self):
        bases, shops = self.BASES, self.SHOPS
        river = "game spawn template=330 skin=0xC10B41DA actor=6532\n"
        windows.verify_rise_spawns(bases)
        with self.assertRaisesRegex(RuntimeError, "6533"):
            windows.verify_rise_spawns(bases + river)
        windows.verify_rise_spawns(shops)
        with self.assertRaisesRegex(RuntimeError, "6532"):
            windows.verify_rise_spawns(shops.replace("C10B41DA", "B53588B5"))
        for template in (331, 332, 333):
            dragon = f"game spawn template={template} skin=0x4DD5B7D0 actor=10621\n"
            windows.verify_rise_spawns(shops + dragon)
            with self.assertRaisesRegex(RuntimeError, f"dragon {template}"):
                windows.verify_rise_spawns(
                    shops + dragon.replace("4DD5B7D0", "EB39CE55")
                )

    def test_finished_rise_uses_server_ticks_for_scheduled_spawns(self):
        wing = "game spawn template=331 skin=0x4DD5B7D0 actor=10621\n"
        claw = "game spawn template=332 skin=0x4DD5B7D0 actor=12621\n"

        def check(spawns, tick):
            end = f"+1544.486s game stream ended phase=Ended tick={tick} reason=FinalWriteDrained"
            windows.verify_rise_spawns(spawns + end, finished=True)

        with self.assertRaisesRegex(RuntimeError, "final Rise stream tick"):
            windows.verify_rise_spawns(self.SHOPS, finished=True)
        check(self.BASES, 4799)
        with self.assertRaisesRegex(RuntimeError, "6532, 6533"):
            check(self.BASES, 4801)
        check(self.SHOPS, 10799)
        with self.assertRaisesRegex(RuntimeError, "dragon 331"):
            check(self.SHOPS, 10801)
        check(self.SHOPS + wing, 17999)
        with self.assertRaisesRegex(RuntimeError, "dragon 332"):
            check(self.SHOPS + wing + claw.replace("332", "333"), 28559)
        check(self.SHOPS + wing + claw, 28559)

    def test_client_frame_measurements_exclude_payloads_and_unstructured_lines(self):
        prefix = "DEBUG openhalcyon::client_message: first client message "
        fields = "channel=Control opcode=0x0412 body_bytes=16"
        self.assertEqual(
            list(
                vg.observations(
                    [
                        prefix + 'queue="5v5_practice" ' + fields + " body=private",
                        prefix + 'queue="bad lobby" ' + fields,
                        prefix + 'queue="5v5_practice" channel=Other ' + fields,
                        "other " + fields,
                    ]
                )
            ),
            ["game shape queue=5v5_practice " + fields],
        )

    def test_only_bootstrap_revision_and_rpc_outcomes_are_exported_from_dispatch(self):
        lines = [
            "routing: CE bootstrap \x1b[3mrevision\x1b[0m=102405",
            'CE RPC method="createGuestPlayer" success=true extra=ignored',
            'CE RPC method="update" success=false',
            'CE RPC method="unknown/path" success=false',
            "CE request failed reason=ignored",
            "unrelated client messages",
        ]
        self.assertEqual(
            list(vg.observations(lines)),
            [
                "CE bootstrap revision=102405",
                'CE RPC method="createGuestPlayer" success=true',
                'CE RPC method="update" success=false',
            ],
        )

    def test_game_milestones_omit_room_versions_addresses_and_player_fields(self):
        queue = "DEBUG openhalcyon::ce_queue: CE queue "
        room = "DEBUG \x1b[2mhalcyon_game::room::state\x1b[0m: room event room=private kind="
        lines = [
            queue
            + 'response constructed request=3 method="update" code=0 state="match_pending" '
            'version="private" ttl=1.0 room="private" has_endpoint=false',
            queue
            + "notification constructed initial=false after=1 next=2 event=Some(MatchPlaying) "
            'state="playing" room=Some(private) has_endpoint=true',
            room + "PhaseChanged hero_select",
            room + "Connection Authenticated channel=Control generation=1 opcode=None",
            room + 'Protocol Hero locked opcode=EventOpcode { opcode: "0x0001" }',
            room + "PhaseChanged loading",
            room + "PhaseChanged running",
            room
            + "Protocol First client message of this type channel=Game generation=2 "
            'opcode=Some(EventOpcode { opcode: "0x03F3", opcode_name: Some(MoveTo) })',
            "DEBUG openhalcyon::game_stream: authenticated game stream ended room=private "
            "seat=0 channel=1 generation=2 current_generation=true phase=Running tick=150 "
            "reason=PeerEof error_kind=None",
        ]
        self.assertEqual(
            list(vg.observations(lines)),
            [
                "CE queue state=match_pending has_endpoint=false",
                "CE queue state=playing has_endpoint=true",
                "game phase=hero_select",
                "game connected channel=Control",
                "game hero locked",
                "game phase=loading",
                "game phase=running",
                "game first client opcode=0x03F3 channel=Game",
                "game stream ended phase=Running tick=150 reason=PeerEof",
            ],
        )

    def test_ignore_menu_polling_and_unknown_game_fields(self):
        queue = "openhalcyon::ce_queue: CE queue response constructed "
        room = "halcyon_game::room::state: room event room=private kind="
        lines = [
            queue + 'state="menus" has_endpoint=false',
            queue + 'state="unexpected" has_endpoint=true',
            room + "PhaseChanged unexpected",
            room + "Connection Authenticated channel=unexpected",
            room + "Protocol First client message of this type channel=Game "
            'opcode=Some(EventOpcode { opcode: "0x123456" })',
            room + "AdminAction private",
            "openhalcyon::game_stream: authenticated game stream ended "
            "phase=Loading tick=1 reason=unexpected",
            "unrelated: room event room=private kind=PhaseChanged running",
        ]
        self.assertEqual(list(vg.observations(lines)), [])


class DesktopInputTests(unittest.TestCase):
    def test_pointer_buttons_and_drag_release(self):
        for action, button in (("click", "1"), ("right", "3")):
            args = vg.input_args([action, "1023", "575"])
            self.assertIn("mousemove", args)
            self.assertIn("1023", args)
            self.assertIn("575", args)
            down = args.index("mousedown")
            self.assertEqual(args[down + 1], button)
            self.assertEqual(args[-2:], ["mouseup", button])
        self.assertIn("mousemove", vg.input_args(["move", "0", "0"]))
        drag = vg.input_args("drag 0 0 1023 575".split())
        self.assertIn("mousedown", drag)
        self.assertEqual(drag[-2:], ["mouseup", "1"])

    def test_supported_keys(self):
        for key in "q w e r escape space enter tab 1 2 3 4 5 6".split():
            with self.subTest(key=key):
                self.assertTrue(vg.input_args(["key", key]))

    def test_rejects_unsupported_commands_and_invalid_arguments(self):
        for command in (
            "",
            "exec calc",
            "click",
            "click 0",
            "move 0 0 1",
            "right 0 576",
            "click 1024 0",
            "drag 0 0 0 576",
            "drag -1 0 0 0",
            "click +1 0",
            "move 0x10 0",
            "right 1.5 1",
            "click 1_2 0",
            "move 1;id 0",
            "key alt+F4",
            "key --window",
            "key 7",
            "key q key e",
            "key",
        ):
            with self.subTest(command=command), self.assertRaises(ValueError):
                vg.input_args(command.split())


class DesktopFrameTests(unittest.TestCase):
    # Xvfb_screen0, 24-bit TrueColor stored as little-endian BGRX words.
    header = (
        (160, 7, 2, 24, 1024, 576, 0, 0, 32, 0, 32, 32, 4096)
        + (4, 0xFF0000, 0xFF00, 0xFF, 8, 256, 256)
        + (1024, 576, 0, 0, 0)
    )
    pixels = bytes(60 + 256 * 12) + b"\x11\x22\x33\xff" * (1024 * 576)

    def test_xwd_to_png(self):
        png = vg.frame_png(struct.pack(">25I", *self.header) + self.pixels)
        self.assertEqual(png[:8], b"\x89PNG\r\n\x1a\n")
        self.assertEqual(png[12:16], b"IHDR")
        self.assertEqual(struct.unpack_from(">II", png, 16), (1024, 576))
        offset = 8
        compressed = bytearray()
        while offset < len(png):
            size, tag = struct.unpack_from(">I4s", png, offset)
            if tag == b"IDAT":
                compressed.extend(png[offset + 8 : offset + 8 + size])
            offset += size + 12
        # First pixel of the first row has zero predictors under all PNG filters.
        self.assertEqual(zlib.decompress(compressed)[1:4], b"\x33\x22\x11")

    def test_rejects_damaged_frames(self):
        image = struct.pack(">25I", *self.header) + self.pixels
        for cut in (0, 99, 160, len(image) - 1):
            with self.subTest(cut=cut), self.assertRaises(ValueError):
                vg.frame_png(image[:cut])
        for index, value in ((0, 0), (1, 6), (4, 800), (11, 16), (12, 1), (14, 0)):
            damaged = bytearray(image)
            struct.pack_into(">I", damaged, 4 * index, value)
            with self.subTest(index=index), self.assertRaises(ValueError):
                vg.frame_png(bytes(damaged))


if __name__ == "__main__":
    unittest.main()

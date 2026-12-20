"""Selection of VGR evidence before any gameplay or protocol checks."""

import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from hero_event_report import vgr_events
from verify_wire_contract import read_all_records, resolve_vgr_files


class ReplayFilesTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def chunk(self, name, seconds=0, op=0x0451):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(struct.pack(">fIH6x", seconds, 8, op))
        return path

    def manifest(self, directory, entries):
        value = {
            "queue": "casual_aral",
            "chunks": [
                {"file_name": name, "complete": complete} for name, complete in entries
            ],
        }
        (directory / "replay_manifest.json").write_text(
            json.dumps(value), encoding="utf-8"
        )

    def test_reconnect_edges_are_opt_in_and_preserve_terminal_events(self):
        head = self.chunk("00000050.vgr.partial", 503.6, 0x03EE)
        body = self.chunk("00000051.vgr", 510)
        tail = self.chunk("00000052.vgr.partial", 523.6, 0x03F1)
        self.chunk("header.vgr")
        self.chunk("header.vgr.partial")
        self.chunk("00000053.vgr.partial.tmp")
        self.assertEqual(resolve_vgr_files(self.root), ("raw-vgr", [body]))
        kind, chunks = resolve_vgr_files(self.root, include_partial=True)
        self.assertEqual((kind, chunks), ("raw-vgr", [head, body, tail]))
        self.assertEqual(
            [(ci, op) for ci, _, op, _ in read_all_records(chunks)],
            [(0, 0x03EE), (1, 0x0451), (2, 0x03F1)],
        )
        self.assertEqual(
            [op for op, _ in vgr_events(self.root, include_partial=True)],
            [0x03EE, 0x0451, 0x03F1],
        )

    def test_explicit_partial_file_is_readable_and_headers_are_never_chunks(self):
        path = self.chunk("00000019.vgr.partial")
        header = self.chunk("header.vgr")
        self.assertEqual(resolve_vgr_files(path), ("single-file", [path]))
        with self.assertRaisesRegex(ValueError, "header"):
            resolve_vgr_files(header, include_partial=True)
        with self.assertRaises(FileNotFoundError):
            resolve_vgr_files(self.root)
        self.assertEqual(resolve_vgr_files(self.root, True)[1], [path])

    def test_native_candidate_orders_numeric_suffix_and_prefers_complete_copy(self):
        self.chunk("archived/other.0.vgr")
        self.chunk("candidate/header.vgr")
        ten = self.chunk("candidate/session.match.10.vgr.partial")
        two = self.chunk("candidate/session.match.2.vgr")
        self.chunk("candidate/session.match.2.vgr.partial")
        self.assertEqual(resolve_vgr_files(self.root)[1], [two])
        self.assertEqual(resolve_vgr_files(self.root, True)[1], [two, ten])
        live = self.chunk("live.vgr")
        self.assertEqual(resolve_vgr_files(self.root, True)[1], [live])

    def test_partial_only_candidate_does_not_fall_back_to_a_previous_recording(self):
        self.chunk("archive/old.0.vgr")
        candidate = self.chunk("candidate/00000019.vgr.partial")
        with self.assertRaisesRegex(FileNotFoundError, "include-partial"):
            resolve_vgr_files(self.root)
        self.assertEqual(resolve_vgr_files(self.root, True)[1], [candidate])
        candidate.write_bytes(candidate.read_bytes() + b"\x00")
        with self.assertRaisesRegex(ValueError, "incomplete reference chunk"):
            list(vgr_events(self.root, include_partial=True))

    def test_multiple_native_matches_and_ambiguous_indices_are_rejected(self):
        self.chunk("match-a.2.vgr")
        self.chunk("match-b.3.vgr.partial")
        self.assertEqual(len(resolve_vgr_files(self.root)[1]), 1)
        with self.assertRaisesRegex(ValueError, "Multiple VGR streams"):
            resolve_vgr_files(self.root, True)
        self.chunk("match-a.02.vgr")
        with self.assertRaisesRegex(ValueError, "Duplicate VGR chunk"):
            resolve_vgr_files(self.root)

    def test_raw_sibling_connections_do_not_fill_each_others_missing_indices(self):
        head = self.chunk("seat-0-7-a/00000019.vgr.partial")
        body = self.chunk("seat-0-7-a/00000020.vgr")
        other = self.chunk("seat-0-8-b/00000021.vgr.partial")
        self.assertEqual(resolve_vgr_files(self.root)[1], [body])
        self.assertEqual(resolve_vgr_files(self.root, True)[1], [head, body])
        self.assertEqual(resolve_vgr_files(other.parent, True)[1], [other])

    def test_manifest_limits_selection_to_one_connection_and_listed_files(self):
        first = self.chunk("seat-0-7-a/00000019.vgr.partial")
        middle = self.chunk("seat-0-7-a/00000020.vgr")
        self.chunk("seat-0-7-a/00000020.vgr.partial")
        self.chunk("seat-0-7-a/00000048.vgr.partial")
        self.chunk("seat-0-7-a/00000049.vgr")
        self.chunk("seat-0-7-a/header.vgr")
        last = self.chunk("seat-0-8-b/00000046.vgr.partial")
        entries = [
            (last.name, False),
            ("header.vgr", True),
            (middle.name, True),
            ("00000020.vgr.partial", False),
            (first.name, False),
        ]
        self.manifest(self.root, entries)
        self.assertEqual(
            resolve_vgr_files(self.root), ("manifest:casual_aral", [middle])
        )
        expected = ("manifest:casual_aral", [first, middle])
        self.assertEqual(resolve_vgr_files(self.root, True), expected)
        self.manifest(first.parent, entries)
        self.assertEqual(resolve_vgr_files(first.parent, True), expected)

    def test_candidate_manifest_excludes_old_room_and_sibling_paths(self):
        path = self.chunk("candidate/00000002.vgr.partial")
        self.chunk("candidate/00000003.vgr")
        self.chunk("archive/00000001.vgr")
        self.manifest(path.parent, [(path.name, False)])
        self.assertEqual(resolve_vgr_files(self.root, True)[1], [path])
        with self.assertRaises(FileNotFoundError):
            resolve_vgr_files(self.root)
        self.manifest(path.parent, [("../archive/00000001.vgr", True)])
        with self.assertRaisesRegex(ValueError, "chunk filenames"):
            resolve_vgr_files(self.root, True)

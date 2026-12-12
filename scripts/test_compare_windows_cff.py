import hashlib
import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import compare_windows_cff as cff


def envelope(chunks, flags=0):
    return (
        struct.pack("<4s5I", b"CFF0", 64 + len(chunks), 2, flags, 0, 64)
        + bytes(40)
        + chunks
    )


def chunk(tag, data):
    return struct.pack("<4sI", tag, 8 + len(data)) + data


def container(data):
    return envelope(chunk(b"TEST", data))


class CompareWindowsCffTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.catalog = {r.name: r for r in cff.references().values()}

    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.windows = Path(temp.name) / "Data"
        self.android = Path(temp.name) / "obb"
        self.windows.mkdir()
        self.android.mkdir()
        self.key = self.catalog["Ylva"].key
        self.index = {self.key: self.catalog["Ylva"]}

    def test_annotations_follow_playable_catalog_and_manifest(self):
        self.assertEqual(len(self.catalog), 942)
        self.assertEqual(sum(r.playable_hero for r in self.catalog.values()), 57)
        self.assertTrue(self.catalog["Hero010"].playable_hero)
        self.assertFalse(self.catalog["LanceBall_Lance"].playable_hero)
        for name, template, owner in (
            ("Ylva_Trap", 437, "Ylva"),
            ("Ylva_Trap_ShatteredFang", 438, "Ylva"),
            ("Varya_C_StrikeA", 414, "Varya"),
        ):
            self.assertEqual(self.catalog[name].templates, (template,))
            self.assertEqual(self.catalog[name].related_hero, owner)

    def test_nested_case_and_extension_with_relative_paths(self):
        data = container(b"sample")
        (self.android / self.key).write_bytes(data)
        path = self.windows / "nested" / (self.key.lower() + ".cff0")
        path.parent.mkdir()
        path.write_bytes(data)
        (row,) = cff.compare(self.windows, self.android, self.index).files
        self.assertEqual(row.status, cff.Status.IDENTICAL)
        self.assertEqual(row.chunk_layout, cff.Layout.SAME)
        self.assertEqual(row.windows[0].path, "nested/" + path.name)
        self.assertEqual(row.android[0].path, self.key)
        self.assertEqual(row.windows[0].sha256, hashlib.sha256(data).hexdigest())
        self.assertEqual(row.windows[0].size, len(data))

    def test_missing_and_ambiguous_are_never_matches(self):
        (row,) = cff.compare(self.windows, self.android, self.index).files
        self.assertEqual(row.status, cff.Status.MISSING)
        self.assertEqual(row.chunk_layout, cff.Layout.UNAVAILABLE)
        (self.android / self.key).write_bytes(container(b"a"))
        (row,) = cff.compare(self.windows, self.android, self.index).files
        self.assertEqual(row.windows, [])
        self.assertEqual(row.status, cff.Status.MISSING)
        for folder in ("b", "a"):
            (self.windows / folder).mkdir()
            (self.windows / folder / self.key).write_bytes(container(b"a"))
        (row,) = cff.compare(self.windows, self.android, self.index).files
        self.assertEqual(row.status, cff.Status.DUPLICATE)
        self.assertEqual(row.chunk_layout, cff.Layout.UNAVAILABLE)
        self.assertEqual(
            [f.path for f in row.windows], ["a/" + self.key, "b/" + self.key]
        )

    def test_invalid_header_or_truncation_on_both_sides(self):
        for data in (b"CFF0", bytes(32), container(b"abc")[:-1]):
            for root in (self.android, self.windows):
                (root / self.key).write_bytes(data)
            (row,) = cff.compare(self.windows, self.android, self.index).files
            self.assertEqual(row.status, cff.Status.INVALID)

    def test_repeated_tags_and_changed_boundaries(self):
        def repeated(left, right):
            return chunk(b"INST", left) + chunk(b"INST", right)

        (self.android / self.key).write_bytes(envelope(repeated(b"abcd", b""), 0x706))
        for chunks, layout, different_length in (
            (repeated(b"abcd", b""), cff.Layout.SAME, False),
            (repeated(b"ab", b"cd"), cff.Layout.DIFFERENT_RANGES, False),
            (repeated(b"a", b""), cff.Layout.DIFFERENT_RANGES, True),
            (
                chunk(b"DEF0", b"abcd") + chunk(b"INST", b""),
                cff.Layout.DIFFERENT_TAGS,
                False,
            ),
        ):
            with self.subTest(layout=layout, different_length=different_length):
                (self.windows / self.key).write_bytes(envelope(chunks, 0x201))
                report = cff.compare(self.windows, self.android, self.index)
                (row,) = report.files
                self.assertEqual(row.status, cff.Status.DIFFERENT)
                self.assertEqual(report.chunk_layouts, {layout: 1})
                self.assertEqual(
                    report.size_differences, ["Ylva"] if different_length else []
                )
                self.assertEqual(row.windows[0].flags, 0x201)
                self.assertEqual(row.android[0].flags, 0x706)
                self.assertEqual(
                    row.android[0].chunks,
                    [cff.Chunk("INST", 64, 12), cff.Chunk("INST", 76, 8)],
                )

    def test_malformed_chunk_after_valid_chunk_prevents_a_match(self):
        for tail in (
            b"DEF",
            *(struct.pack("<4sI", b"DEF0", n) for n in (0, 7, 9, 0xFFFFFFFF)),
        ):
            with self.subTest(tail=tail):
                for root in (self.android, self.windows):
                    (root / self.key).write_bytes(envelope(chunk(b"INST", b"") + tail))
                (row,) = cff.compare(self.windows, self.android, self.index).files
                self.assertTrue(row.windows[0].valid_header)
                self.assertIsNone(row.windows[0].chunks)
                self.assertEqual(row.status, cff.Status.INVALID)
                self.assertEqual(row.chunk_layout, cff.Layout.UNAVAILABLE)

    def test_strict_cli_detects_same_size_change(self):
        (self.android / self.key).write_bytes(container(b"a"))
        (self.windows / self.key).write_bytes(container(b"b"))
        output = self.windows.parent / "audit.json"
        with patch.object(cff, "references", return_value=self.index):
            code = cff.main(
                [
                    "--windows",
                    str(self.windows),
                    "--android",
                    str(self.android),
                    "--strict",
                    "--output",
                    str(output),
                ]
            )
        self.assertEqual(code, 1)
        report = json.loads(output.read_text(encoding="utf-8"))
        self.assertEqual(report["playable_heroes"]["different"], 1)
        self.assertEqual(report["files"][0]["status"], "different")
        self.assertEqual(report["chunk_layouts"], {"same": 1})

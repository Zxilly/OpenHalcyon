import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from protocol_parity import Profile, compare, previews
from record_protocol_suite import generate
from run_protocol_parity import (
    FEATURE_HEADER,
    Scan,
    baseline_features,
    contrasts,
    differences,
    evidence_changes,
    reference_selectors,
    review,
    rooms,
    selector_coverage,
    selector_progress,
    table,
)


def frame(op, body):
    return op, len(body) + 2, body


def empty(events, *, aral):
    return {}


def profile(ops=(), *, preview=False, short=False, team=1, **options):
    scene = frame(0x46F, b"*GameMode_Aral_Casual*".ljust(70, b"\0"))
    spawn = bytearray(750)
    struct.pack_into(">IIII", spawn, 0, 269, 0, 1500, team)
    spawn[745] = 16
    records = [
        frame(0x3E9, struct.pack(">I", 1500)),
        scene,
        frame(0x3F3, bytes(spawn)),
        *ops,
    ]
    if preview:
        records = [(op, size, body[:46]) for op, size, body in records]
    return Profile().inspect(
        records,
        preview=preview,
        short=short or preview,
        fields=empty,
        heroes=empty,
        **options,
    )


class Parity(unittest.TestCase):
    def test_selector_coverage_keeps_queues_and_cast_forms_separate(self):
        entries = [
            dict(
                profile=dict(hero_id="Idris", template=273, is_playable=True),
                actions=[],
                selectors=[
                    dict(
                        index=0, ability_id="Ability__Idris__A", kind=dict(Primary="A")
                    ),
                    dict(
                        index=1,
                        ability_id="Ability__Idris__A_Dash",
                        kind=dict(SubAbility="A"),
                    ),
                ],
            )
        ]
        cast = ("273", "play", "point", "selector=0")
        target = ("273", "play", "target", "selector=0", "target=enemy")
        profiles = {
            "ff8a37e1": Profile(heroes={cast: 9}),
            "aral-ff8a37e1": Profile(heroes={target: 3}),
            "medium": Profile(heroes={cast: 7}),
        }
        hero = dict(
            template=273, special=dict(replay=[dict(event=dict(Point=0), count=4)])
        )
        campaign = dict(matches=[dict(outcome=dict(heroes=[hero]))])
        point, other, unplayed = list(selector_coverage(entries, campaign, profiles))
        self.assertEqual(point[8:], ("ff8a37e1=9", "", "aral-ff8a37e1", "medium=7", 4))
        self.assertEqual(other[8:], ("", "", "", "aral-ff8a37e1=3", 0))
        self.assertEqual(unplayed[3:5], (1, ""))
        profiles["aral-ff8a37e1"].heroes[cast] = 1
        self.assertEqual(
            next(selector_coverage(entries, campaign, profiles))[9:11],
            ("aral-ff8a37e1=1", ""),
        )

    def test_baseline_casts_keep_form_and_missing_receiver_separate(self):
        columns = (
            "hero",
            "template",
            "selector",
            "play",
            "ability",
            "reference",
            "paired",
            "unseen_in_pair",
        )
        key = ("Idris", 273, 0)
        point = (*key, "Point", "A", "ff8a37e1=9")
        target = (*key, "Target", "B", "c65272bb=3")
        before = [
            (*point, "", "aral-ff8a37e1"),
            (*target, "medium=2, very_easy=3", ""),
        ]
        after = [
            (*point, "aral-ff8a37e1=1", ""),
            (*target, "very_easy=3", "medium"),
        ]
        with TemporaryDirectory() as td:
            path = Path(td) / "selectors.tsv"
            table(path, columns, before)
            old = reference_selectors(path)
            table(path, columns, after)
            new = reference_selectors(path)
            seen, partial = selector_progress(old, new)
            self.assertEqual(
                seen[6:], ("aral-ff8a37e1", "aral-ff8a37e1=1", "", "observed")
            )
            self.assertEqual(partial[6:], ("", "very_easy=3", "medium", "partial"))
            self.assertEqual(next(selector_progress(old, {}))[-1], "rescan baseline")
            self.assertEqual(next(selector_progress(old, old))[-1], "not observed")
            table(path, columns, before * 2)
            with self.assertRaisesRegex(ValueError, "duplicate selector"):
                reference_selectors(path)

    def test_evidence_changes_distinguish_overlap_from_a_missing_trigger(self):
        def sample(label, local):
            for form in sorted({"a", "b"} | set(local)):
                ref = int(form in {"a", "b"})
                count = local.count(form)
                status = (
                    "both"
                    if ref and count
                    else "reference only"
                    if ref
                    else "local only"
                )
                yield (
                    label,
                    "heroes",
                    status,
                    f"275 / motion / dash / {form}",
                    ref,
                    count,
                )

        before = [*sample("gain", "x"), *sample("gone", "x"), *sample("partial", "ab")]
        after = [*sample("gain", "a"), *sample("gone", ""), *sample("partial", "aa")]
        before.extend(sample("still", "x"))
        after.extend(sample("still", "y"))
        tracked = []
        with TemporaryDirectory() as td:
            path = Path(td) / "features.tsv"
            table(path, FEATURE_HEADER, before)
            changes = list(
                evidence_changes(
                    baseline_features(path), after, baseline_contrasts=tracked
                )
            )
        self.assertEqual(
            [(r[0], *r[3:]) for r in tracked],
            [
                ("gain", "overlap", "a"),
                ("gone", "not observed", ""),
                ("still", "disjoint", ""),
            ],
        )
        self.assertEqual(
            [(row[0], *row[3:]) for row in changes],
            [
                ("gain", "disjoint", "overlap", "a", ""),
                ("gone", "disjoint", "not observed", "", ""),
                ("partial", "overlap", "overlap", "", "b"),
            ],
        )
        self.assertEqual(list(evidence_changes(after, after)), [])
        self.assertEqual(
            list(evidence_changes([], sample("new", "a")))[0][3],
            "reference changed",
        )

    def test_identity_prefixes_are_never_protocol_constants(self):
        left = profile([frame(0x3EE, bytes(216))] * 3)
        right = profile([frame(0x3EE, bytes([1]) * 160 + bytes(55) + b"\1")] * 3)
        self.assertEqual(
            [k for area, _, k, *_ in compare(left, right) if area == "bytes"],
            [("03EE", "218", "215")],
        )

    def test_buff_duration_uses_the_definition_as_context(self):
        rows = [
            (
                "medium",
                "fields",
                "reference only",
                "043E / definition/duration / 587/infinite",
                12,
                0,
            ),
            (
                "medium",
                "fields",
                "local only",
                "043E / definition/duration / 587/positive",
                0,
                151,
            ),
            (
                "medium",
                "fields",
                "both",
                "043E / definition/duration / 61/positive",
                2,
                2,
            ),
        ]
        (finding,) = contrasts(rows)
        self.assertEqual(finding[2], "043E / definition/duration / 587")

    def test_live_aral_runs_each_rule_even_when_a_different_one_fails(self):
        from run_protocol_parity import verify_combat_counters, verify_hero_xp

        with (
            TemporaryDirectory() as folder,
            patch.object(
                verify_combat_counters, "check", side_effect=ValueError("broken")
            ),
            patch.object(verify_hero_xp, "check") as xp,
        ):
            path = Path(folder) / "live.vgr"
            scene = b"*GameMode_Aral_Casual*".ljust(70, b"\0")
            path.write_bytes(struct.pack(">fIH", 0.0, len(scene) + 2, 0x046F) + scene)
            scan = Scan(path.parent)
            scan.rules("live", path, live_aral=True)
            self.assertIn("broken", scan.checks["verify_combat_counters/live"])
            self.assertIn(
                "expected six Casual ARAL heroes",
                scan.checks["verify_cast_energy/live"],
            )
            self.assertEqual(scan.checks["lane-stuns/live"], "ok")
            self.assertIn("missing result", scan.checks["outcome/live"])
            self.assertEqual(len(scan.checks), 8)
            self.assertIs(xp.call_args.kwargs["aral"], True)
            self.assertEqual(list(xp.call_args.args[0]), [])

    def test_recorders_isolate_settings_and_report_all_missing_tests(self):
        from subprocess import CompletedProcess

        def record(cmd, cwd, env, stdout, stderr):
            self.assertNotIn("HALCYON_QA_UNRELATED", env)
            if "HALCYON_QA_SOLO_DIFFICULTY" in env:
                self.assertEqual(
                    Path(env["HALCYON_QA_AI_REPLAY_DIR"]).name,
                    env["HALCYON_QA_SOLO_DIFFICULTY"],
                )
            else:
                stdout.write(b"test result: ok. 1 passed; 0 failed;")
            return CompletedProcess(cmd, 0)

        with (
            TemporaryDirectory() as td,
            patch(
                "record_protocol_suite.build",
                return_value={"game": "game", "sim": "sim"},
            ),
            patch.dict("os.environ", {"HALCYON_QA_UNRELATED": "1"}),
            patch("record_protocol_suite.subprocess.run", side_effect=record) as invoke,
        ):
            root = Path(td) / "fresh"
            self.assertEqual(generate(root), ["record-2.log", "record-3.log"])
            self.assertEqual(invoke.call_count, 5)
            with self.assertRaises(FileExistsError):
                generate(root)

    def test_disjoint_modes_are_one_contrast_not_two_missing_resources(self):
        key = "273 / resource / index=3 / "
        rows = [
            ("medium", "heroes", "reference only", key + "mode=0 / positive", 1531, 0),
            ("medium", "heroes", "local only", key + "mode=1 / positive", 0, 7924),
            (
                "medium",
                "heroes",
                "reference only",
                "268 / resource / index=3 / mode=0",
                27,
                0,
            ),
        ]
        (finding,) = contrasts(rows)
        self.assertEqual(
            finding[:5], ("medium", "heroes", "273 / resource / index=3", 1531, 7924)
        )
        rows.append(("medium", "heroes", "both", key + "mode=1 / zero", 1, 1))
        self.assertEqual(contrasts(rows), [])

    def test_manifest_for_each_seat_does_not_duplicate_a_match(self):
        with TemporaryDirectory() as td:
            root = Path(td)
            seat = root / "room" / "seat-0"
            seat.mkdir(parents=True)
            for path in (seat, seat.parent):
                (path / "replay_manifest.json").touch()
            self.assertEqual(rooms(root, 1), [seat.parent])

    def test_all_disjoint_events_and_both_orderings_recorded(self):
        a, b, c = frame(0x401, b"\1"), frame(0x402, b"\2"), frame(0x401, b"\1\0")
        left, right = profile([a, b] * 3), profile([b, c] * 3)
        results = list(compare(left, right))
        self.assertEqual(left.records, 9)
        self.assertEqual(left.prelude, {("03E9", "6"): 1})
        self.assertIn(("shapes", "reference only", ("0401", "3"), 3, 0), results)
        self.assertIn(("shapes", "local only", ("0401", "4"), 0, 3), results)
        self.assertIn(("transitions", "both", ("0401", "0402"), 3, 2), results)
        self.assertIn(
            ("transitions", "reference only", ("03F3", "0401"), 1, 0), results
        )

    def test_byte_variation_and_unseen_tails(self):
        prefix = bytes(42)
        left = profile(
            [frame(0x450, prefix + bytes([n, 1, 2, 3, 4])) for n in range(3)],
            preview=True,
        )
        right = profile(
            [frame(0x450, prefix + bytes([0, 2, n, 3, 9])) for n in range(3)],
            short=True,
        )
        self.assertEqual(left.truncated, 5)
        offsets = [
            (s, k[-1]) for area, s, k, *_ in compare(left, right) if area == "bytes"
        ]
        self.assertCountEqual(
            offsets,
            [
                ("different constants", "43"),
                ("variable only in reference", "42"),
                ("variable only locally", "44"),
            ],
        )
        self.assertEqual(left.slots, right.slots)

    def test_mixed_queue_and_swapped_team_cannot_compare(self):
        with self.assertRaisesRegex(ValueError, "ordered roster"):
            list(compare(profile(), profile(team=2)))
        with self.assertRaisesRegex(ValueError, "mixed queue"):
            profile([frame(0x46F, b"*GameMode_5v5_SoloBots*")])
        with self.assertRaisesRegex(ValueError, "receiving actor changed"):
            profile([frame(0x3E9, struct.pack(">I", 1502))])

    def test_preview_skips_metadata_preserves_unknown_and_rejects_record_loss(self):
        with TemporaryDirectory() as td:
            path = Path(td) / "preview.jsonl"

            def write(index):
                rows = [
                    dict(dir="S->C", i=0, op=6, sz=20),
                    dict(dir="C->S", i=1),
                    dict(dir="S->C", i=1, op=0x46F, sz=72, dec="046f" + "00" * 46),
                    dict(dir="S->C", i=index, op=0x7777, sz=4, dec="7777abcd"),
                ]
                path.write_text(
                    "ignored\n" + "\n".join(map(json.dumps, rows)), encoding="utf-8"
                )

            write(2)
            records = list(previews(path))
            self.assertEqual(records[0], (6, 20, b""))
            self.assertEqual(records[-1], (0x7777, 4, b"\xab\xcd"))
            write(3)
            with self.assertRaisesRegex(ValueError, "sequence"):
                list(previews(path))

    def test_queue_rollup_preserves_per_pair_gaps_and_direction(self):
        rows = [
            ("medium", "heroes", "reference only", "269 / cast", 3, 0),
            ("very_easy", "heroes", "both", "269 / cast", 3, 2),
            ("aral-a", "heroes", "reference only", "269 / cast", 1, 0),
            ("aral-b", "heroes", "reference only", "269 / cast", 2, 0),
        ]
        grouped = list(review(rows))
        self.assertEqual(len(grouped), 2)
        self.assertIn("one-sided", grouped[0][-2])
        self.assertEqual(grouped[0][-1], "aral-a, aral-b")
        self.assertIn("both sides", grouped[1][-2])

    def test_one_failed_rule_does_not_mask_another_or_change_the_baseline(self):
        with TemporaryDirectory() as td:
            out = Path(td)
            scan = Scan(out)
            scan.check("bad", int, "no")
            scan.check("good", int, "4")
            self.assertEqual(scan.checks["good"], "ok")
            self.assertIn("ValueError", scan.checks["bad"])
            target = out / "observations.tsv"
            table(
                target,
                ["pair", "area", "status", "feature", "counts"],
                [("medium", "shapes", "local only", "0401 / 3", 7)],
            )
            self.assertEqual(
                differences(target), {("medium", "shapes", "local only", "0401 / 3")}
            )

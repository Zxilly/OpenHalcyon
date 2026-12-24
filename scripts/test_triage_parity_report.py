import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path

import triage_parity_report as triage

ONE_SIDED = triage.CROSS_PAIR


class TriageParityReportTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.report()

    def table(self, name, columns, rows):
        text = "\n".join("\t".join(map(str, row)) for row in (columns, *rows))
        (self.root / name).write_text(text + "\n", encoding="utf-8")

    def report(self, checks=None, contrasts=(), reviews=(), differences=()):
        (self.root / "checks.json").write_text(json.dumps(checks or {"codec/a": "ok"}), encoding="utf-8")
        self.table("contrasts.tsv", triage.CONTRAST_COLUMNS, contrasts)
        self.table("review.tsv", triage.REVIEW_COLUMNS, reviews)
        self.table("differences.tsv", triage.DIFFERENCE_COLUMNS, differences)

    def run_triage(self, rules=triage.DEFAULT_RULES):
        return triage.triage(self.root, rules)

    def test_checks_json_failures_always_p0_never_filtered(self):
        everything = (triage.NoiseRule("all", "all", (), r"", "test", contrasts=True),)
        self.report(checks={"048D/044E": "missing", "codec/a": "ok"})
        result = self.run_triage(everything)
        self.assertEqual([(f.tier, f.context, f.local_forms) for f in result.findings], [("P0", "048D/044E", "missing")])
        self.assertGreaterEqual(result.findings[0].roi_score, 10_000)

    def test_noise_filters_remove_ui_048d_and_one_sided_item_builds(self):
        noise = [
            ("ARAL", "shapes", "reference only", "044F / 24", ONE_SIDED, "a, b"),
            ("ARAL", "fields", "local only", "048D / ratio_inputs", ONE_SIDED, "a, b"),
            ("ARAL", "heroes", "local only", "285 / buff_in / def=308 / compact", ONE_SIDED, "a, b"),
            ("ARAL", "heroes", "local only", "285 / item / consume / template=463", ONE_SIDED, "a, b"),
            ("ARAL", "fields", "local only", "043E / definition/duration / 283/positive", ONE_SIDED, "a, b"),
            ("ARAL", "heroes", "reference only", "285 / buff_in / def=41 / compact", ONE_SIDED, "a, b"),
            ("ARAL", "prelude", "reference only", "0480 / 88", ONE_SIDED, "a, b"),
            ("ARAL", "bytes", "variable only locally", "0402 / 24 / 2", triage.OFFSET_CANDIDATE, "a"),
        ]
        kept = [
            # 1308 and 356x are not item definitions, and 3083 only contains 308.
            ("ARAL", "heroes", "local only", "285 / buff_in / def=1308 / compact", ONE_SIDED, "a, b"),
            ("ARAL", "heroes", "local only", "285 / buff_in / def=3083 / compact", ONE_SIDED, "a, b"),
            ("ARAL", "heroes", "local only", "285 / buff_in / def=419 / compact", ONE_SIDED, "a, b"),
        ]
        self.report(reviews=noise + kept)
        result = self.run_triage()
        self.assertEqual({f.context for f in result.findings}, {row[3] for row in kept})
        self.assertEqual(result.filtered, {
            "human_ui_traffic": 2, "match_stats_048d": 1, "bot_build_and_item_variance": 3,
            "prelude_and_session_ids": 1, "low_sample_one_off_bytes": 1,
        })

    def test_surrender_votes_are_human_traffic_but_draft_opcodes_remain_visible(self):
        self.report(reviews=[
            ("ARAL", "shapes", "reference only", code + " / 8", ONE_SIDED, "a, b")
            for code in ("0456", "0457", "0458", "0472", "0473")
        ])
        result = self.run_triage()
        self.assertEqual({f.context for f in result.findings}, {"0456 / 8", "0457 / 8", "0458 / 8"})
        self.assertEqual(result.filtered, {"human_ui_traffic": 2})

    def test_prelude_filter_requires_exact_reroll_shape(self):
        shapes = {"0006 / 3", "03E8 / 72", "0480 / 80", "0480 / 880", "0481 / 88"}
        self.report(reviews=[
            ("ARAL", "prelude", "reference only", shape, ONE_SIDED, "a, b")
            for shape in shapes | {"0480 / 88"}
        ])
        result = self.run_triage()
        self.assertEqual({f.context for f in result.findings}, shapes)
        self.assertEqual(result.filtered, {"prelude_and_session_ids": 1})

    def test_byte_offsets_need_samples_or_a_corroborating_field(self):
        offset = ("ARAL", "bytes", "variable only locally", "041E / 24 / 12", triage.OFFSET_CANDIDATE, "a")
        counts = ("a", "bytes", "variable only locally", "041E / 24 / 12", 9, 4)
        self.report(reviews=[offset], differences=[counts])
        self.assertEqual(self.run_triage().findings, [])
        self.report(reviews=[offset], differences=[(*counts[:4], 9, 5)])
        self.assertEqual(len(self.run_triage().findings), 1)
        self.report(contrasts=[("a", "fields", "041E / word", 1, 1, "x", "y")], reviews=[offset], differences=[counts])
        self.assertEqual(len(self.run_triage().findings), 2)

    def test_disjoint_contrast_on_same_item_buff_is_not_filtered(self):
        row = ("a", "heroes", "275 / buff_in / def=270", 2, 3, "source=ally (2)", "source=self (3)")
        self.report(contrasts=[row, ("a", "fields", "048D / auxiliary", 1, 1, "x", "y")])
        result = self.run_triage()
        self.assertEqual([(f.tier, f.context) for f in result.findings], [("P1", "275 / buff_in / def=270")])
        self.assertEqual((result.findings[0].reference_forms, result.findings[0].local_forms), row[5:])
        self.assertEqual(result.findings[0].roi_score, 1_000 + 10 * 2 + triage.CORE_BOOST)

    def test_roi_ranking_orders_contrasts_above_single_pair_diffs(self):
        self.report(
            contrasts=[(pair, "fields", "03F1 / reason", 2, 3, "2", "0") for pair in "ab"],
            reviews=[
                ("ARAL", "fields", "local only", "0402 / single", ONE_SIDED, "a"),
                ("ARAL", "fields", "reference only", "0412 / both", ONE_SIDED, "a, b"),
            ],
            differences=[
                ("a", "fields", "local only", "0402 / single", 0, 90_000),
                ("a", "fields", "reference only", "0412 / both", 3, 0),
                ("b", "fields", "reference only", "0412 / both", 4, 0),
            ],
        )
        result = self.run_triage()
        self.assertEqual([(f.tier, f.roi_score) for f in result.findings],
                         [("P1", 1_000 + 10 * 4 * 2), ("P2", 200 + 2 * 7 * 2), ("P3", 50 + 90_000)])
        self.assertEqual(result.findings[0].pairs, ["a", "b"])

    def test_custom_rules_json_override(self):
        self.report(reviews=[
            ("ARAL", "shapes", "local only", "044F / 24", ONE_SIDED, "a, b"),
            ("ARAL", "shapes", "local only", "0435 / 32", ONE_SIDED, "a, b"),
        ])
        rules = self.root / "rules.json"
        rules.write_text(json.dumps([
            {"id": "human_ui_traffic", "category": "custom", "areas": ["shapes"], "pattern": "^0435", "reason": "test"},
        ]), encoding="utf-8")
        result = self.run_triage(triage.load_rules(rules))
        self.assertEqual([f.context for f in result.findings], ["044F / 24"])
        self.assertEqual(result.filtered, {"custom": 1})
        rules.write_text('[{"id": "broken"}]', encoding="utf-8")
        with self.assertRaises(triage.TriageError):
            triage.load_rules(rules)

    def test_cli_reports_every_filtered_row_and_missing_input(self):
        self.report(
            contrasts=[("a", "fields", "03F1 / reason", 1, 1, "2 (1) | 3 (1)", "0 (1)")],
            reviews=[("ARAL", "shapes", "reference only", "0412 / 16", ONE_SIDED, "a, b"),
                     ("ARAL", "prelude", "reference only", "0480 / 88", ONE_SIDED, "a, b")],
        )
        markdown, structured = self.root / "out.md", self.root / "out.json"
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            code = triage.main(["--report-dir", str(self.root), "--out-md", str(markdown), "--out-json", str(structured)])
            missing = triage.main(["--report-dir", str(self.root / "absent")])
        self.assertEqual((code, missing), (0, 2))
        text = markdown.read_text(encoding="utf-8")
        self.assertIn("| prelude_and_session_ids | 1 |", text)
        self.assertIn("2 (1) &#124; 3 (1)", text)
        summary = json.loads(structured.read_text(encoding="utf-8"))["summary"]
        self.assertEqual(summary["surviving"], {"P0": 0, "P1": 1, "P2": 1, "P3": 0})
        self.assertEqual(summary["filtered"], {"prelude_and_session_ids": 1})


if __name__ == "__main__":
    unittest.main()

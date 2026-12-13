from dataclasses import replace
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from compare_cast_grants import verify_streams
from test_verify_cast_energy import debit, grant, hero, point, target
from verify_cast_energy import audit
from windows_cast_costs import (
    FEE_COLUMNS,
    PANELS,
    fee_rows,
    panel_check,
    read_panels,
    validate,
)


class WindowsCastCosts(unittest.TestCase):
    def setUp(self):
        self.panels = read_panels()

    def test_independent_panels_and_incomplete_data(self):
        self.assertEqual(len(self.panels), 33)
        self.assertEqual(sum(len(panel.costs) for panel in self.panels.values()), 143)
        self.assertEqual(self.panels[249, "A"].costs, (110, 120, 130, 140, 150))
        self.assertEqual(self.panels[285, "B"].costs[-1], 0)
        self.assertEqual(self.panels[440, "A"].costs[-1], 0)
        with TemporaryDirectory() as folder:
            f = Path(folder) / "panels.tsv"
            lines = PANELS.read_text(encoding="utf-8").splitlines()
            for bad in (
                lines[:-1],
                lines + lines[1:2],
                lines[1:],
                [lines[0], lines[1] + "\t0", *lines[2:]],
            ):
                f.write_text("\n".join(bad), encoding="utf-8")
                with self.assertRaises(ValueError):
                    read_panels(f)

    def test_replay_price_at_wrong_rank_fails_even_when_observed(self):
        events = [hero(269, 1502), grant(1502, 0), debit(), point(1502, 0)]
        result = audit(iter(events))
        validate(self.panels, result)
        cast = result.casts[0]
        partial = audit(iter([events[0], *events[2:]]))
        validate(self.panels, partial)
        with self.assertRaisesRegex(ValueError, "unknown_rank"):
            validate(self.panels, partial, require_rank=True)
        self.assertEqual(
            panel_check(self.panels, replace(cast, rank=None)), ("", "unknown_rank")
        )
        self.assertEqual(
            panel_check(self.panels, replace(cast, rank=6)), ("", "invalid_rank")
        )
        self.assertEqual(
            panel_check(self.panels, replace(cast, selector=1)), ("", "unverified")
        )
        wrong = audit(iter([*events[:1], grant(1502, 0), *events[1:]]))
        self.assertEqual(wrong.casts[0].evidence, "observed")
        with self.assertRaisesRegex(ValueError, "rank 2"):
            validate(self.panels, wrong)

    def test_rank_and_talent_evidence_is_separate_from_panel_cost(self):
        def varya(count):
            return audit(
                iter(
                    [
                        hero(413, 1502),
                        *([grant(1502, 4)] * count),
                        debit(value=-200),
                        target(1502, 4),
                    ]
                )
            )

        other_talent = varya(1)
        other_talent.casts[0] = replace(other_talent.casts[0], talent=3)
        cases = {
            "ref": varya(1),
            "same": varya(1),
            "rank": varya(2),
            "talent": other_talent,
        }
        results = {
            row[0]: dict(zip(FEE_COLUMNS, row, strict=True))
            for row in fee_rows(cases, {"ref"}, self.panels)
        }
        self.assertEqual(results["same"]["same_rank_in_replay"], 1)
        for key in ("rank", "talent"):
            self.assertEqual(results[key]["same_rank_in_replay"], 0)
            self.assertEqual(results[key]["windows_status"], "match")

    def test_no_grant_transfer_after_an_unrelated_change(self):
        frame = (0, 0.5, 0x0415, bytes(14))
        verify_streams([frame], [(0, 0.0, *grant(1502, 1)), frame])
        for changed in (
            [],
            [frame, frame],
            [(0, 0.51, *frame[2:])],
            [(*frame[:3], bytes(13))],
        ):
            with self.assertRaisesRegex(ValueError, "non-grant"):
                verify_streams([frame], changed)

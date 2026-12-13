"""Reconcile an old ARAL ledger with a grant-only re-recording.

Use two local suite directories with identical match IDs. No evidence may be
transferred across a changed action, clock, roster, cost or receiver.
"""

import argparse
from itertools import zip_longest
from pathlib import Path

from protocol_parity_heroes import Op
from run_protocol_parity import rooms, table
from verify_cast_energy import CAST_COLUMNS, audit_path, cast_rows
from verify_wire_contract import read_all_records
from windows_cast_costs import panel_check, read_panels, validate


def verify_streams(before, after):
    def actions(records):
        return (frame for frame in records if frame[2] != Op.GRANT)

    for i, (left, right) in enumerate(zip_longest(actions(before), actions(after)), 1):
        if left != right:
            raise ValueError(f"changed non-grant frame {i}")


def compare(before, after, panels):
    original, replay = audit_path(before), audit_path(after)
    if original.issues or replay.issues:
        raise ValueError(f"invalid casts in {before} or {after}")
    verify_streams(read_all_records([before]), read_all_records([after]))
    validate(panels, replay, require_rank=True)
    for old, new, fields in zip(
        original.casts, replay.casts, cast_rows(replay), strict=True
    ):
        if (old.actor, old.timestamp, old.op, old.selector, old.cost) != (
            new.actor,
            new.timestamp,
            new.op,
            new.selector,
            new.cost,
        ):
            raise ValueError(f"cast changed at {old.ordinal}")
        yield (
            before.parent.name,
            old.ordinal,
            old.debit_ordinal,
            old.rank,
            old.evidence,
            *fields,
            *panel_check(panels, new),
        )


def reconcile(before, after, output):
    panels = read_panels()
    old = {path.name: path for path in rooms(before / "aral", 3)}
    new = {path.name: path for path in rooms(after / "aral", 3)}
    if old.keys() != new.keys():
        raise ValueError("ARAL match IDs changed")
    rows = [
        row
        for name in old
        for row in compare(old[name] / "live.vgr", new[name] / "live.vgr", panels)
    ]
    table(
        output,
        (
            "match",
            "old_ordinal",
            "old_debit_ordinal",
            "old_rank",
            "old_evidence",
            *CAST_COLUMNS,
            "windows_cost",
            "windows_status",
        ),
        rows,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    reconcile(args.before, args.after, args.output)

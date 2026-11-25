"""Compare independently audited six-seat captures of one fixed plan."""
import argparse
import json
from pathlib import Path


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def normalize(receipt, audit):
    seats = receipt["seats"]
    actors = {seat["actor"]: seat["plan_seat"] for seat in seats}
    by_index = {seat["seat"]: seat for seat in seats}
    if len(seats) != 6 or set(actors.values()) != set(range(6)) or len(by_index) != 6:
        raise ValueError("six unique plan and native seats required")
    views = {}
    origin = receipt.get("action_origin_capture_ms")
    for view in audit["seats"]:
        seat = by_index[view["seat"]]
        if seat["actor"] != view["actor"]:
            raise ValueError("audit actor disagrees with receipt")
        events = []
        unknown = []
        if view["status"] != "passed":
            unknown.extend(f"independent audit: {failure}" for failure in view["failures"])
        if not view.get("planned_action_coverage"):
            unknown.append("no plan-specific coverage in observer audit")
        for stage in ("combat_playbacks", "hero_health_impact_inputs"):
            for event in view.get(stage, []):
                if event["source"] not in actors or event["target"] not in actors:
                    continue
                fields = {"kind": "release" if stage == "combat_playbacks" else "hp_impact",
                          "source": actors[event["source"]], "target": actors[event["target"]]}
                if stage == "combat_playbacks":
                    fields["selector"] = event["selector"]
                else:
                    fields.update(amount=round(event["operand"], 4), school=event["type"])
                stamp = event.get("capture_ms")
                events.append((event["sequence"], None if stamp is None or origin is None else stamp - origin, fields))
        events.sort(key=lambda item: item[0])
        if not events:
            unknown.append("no hero-to-hero combat event observed")
        if any(item[1] is None for item in events):
            unknown.append("some combat events lack capture time")
        terminal = view["terminal_projection"]
        if any(score is None for score in terminal["visible_score"]):
            unknown.append("terminal score update not visible")
        views[seat["plan_seat"]] = {
            "team": seat["team"],
            "start": seat["start"],
            "destination": seat["destination"],
            "events": events,
            "finish": [terminal["winner_wire_team"], terminal["reason_code"], terminal["visible_score"]],
            "send_offsets_ms": view.get("fixed_input_send_offsets_ms"),
            "unknown": unknown,
        }
    if len(audit["seats"]) != 6 or set(views) != set(range(6)):
        raise ValueError("audit must contain the six expected observers")
    return views


def compare(left, left_audit, right, right_audit):
    if any(report["status"] not in ("passed", "failed") for report in (left_audit, right_audit)):
        raise ValueError("both inputs require structurally valid observer audits")
    if not left.get("plan_sha256") or left["plan_sha256"] != right.get("plan_sha256"):
        raise ValueError("plan SHA256s differ or are absent")
    if left["mode"] != right["mode"]:
        raise ValueError("game mode differs")
    a, b = normalize(left, left_audit), normalize(right, right_audit)
    rows = []
    for seat in range(6):
        x, y = a[seat], b[seat]
        first = next((i for i, (p, q) in enumerate(zip(x["events"], y["events"]))
                      if p[2] != q[2]), None)
        if first is None and len(x["events"]) != len(y["events"]):
            first = min(len(x["events"]), len(y["events"]))
        diff = None if first is None else {
            "event_index": first,
            "left": x["events"][first] if first < len(x["events"]) else None,
            "right": y["events"][first] if first < len(y["events"]) else None,
        }
        opening_fields = [field for field in ("team", "start", "destination") if x[field] != y[field]]
        known_scores_differ = any(
            a_score != b_score
            for a_score, b_score in zip(x["finish"][2], y["finish"][2])
            if a_score is not None and b_score is not None
        )
        rows.append({
            "plan_seat": seat,
            "different_opening_fields": opening_fields,
            "first_ordered_combat_difference": diff,
            "different_terminal_fields": x["finish"][:2] != y["finish"][:2] or known_scores_differ,
            "left_send_offset_ms": x["send_offsets_ms"],
            "right_send_offset_ms": y["send_offsets_ms"],
            "unknown": {"left": x["unknown"], "right": y["unknown"]},
        })
    first_combat = min(
        (row for row in rows if row["first_ordered_combat_difference"] is not None),
        key=lambda row: min(
            (event[1] for event in row["first_ordered_combat_difference"].values()
             if isinstance(event, tuple) and event[1] is not None),
            default=float("inf"),
        ),
        default=None,
    )
    return {
        "plan_sha256": left["plan_sha256"],
        "mode": left["mode"],
        "rooms": [left["room"], right["room"]],
        "independent_audit_status": [left_audit["status"], right_audit["status"]],
        "first_observed_combat_difference": first_combat,
        "observer_comparisons": rows,
        "time_basis": "local script origin; capture time can include scheduler and network delay",
        "unobserved": ["native rendering", "exact cross-server World tick alignment"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("left", "left-audit", "right", "right-audit", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    parser_files = (args.left, args.left_audit, args.right, args.right_audit)
    try:
        receipt = compare(*(read(path) for path in parser_files))
    except (KeyError, ValueError, OSError) as error:
        parser.error(str(error))
    with args.output.open("x", encoding="utf-8") as out:
        json.dump(receipt, out, indent=2, allow_nan=False)
        out.write("\n")


if __name__ == "__main__":
    main()

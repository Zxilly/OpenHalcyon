"""Create replay alignment JSONL from the standalone Alpha Blitz driver trace."""
import argparse
import json
import math
from pathlib import Path

TICK_HZ = 20


def match_rows(lines):
    for line in lines:
        record, *fields = line.rstrip("\r\n").split("\t")
        if record == "match_actor":
            actor, team, kind, template = fields
            yield dict(kind="actor", actor=int(actor), team=int(team),
                       actor_kind=kind, template=int(template))
        elif record == "match_score":
            tick, ordinal, team, points, source, target, total, blue, red = map(int, fields)
            yield dict(kind="score", tick=tick, ordinal=ordinal, team=team, points=points,
                       source=source, target=target, total=total, score=[blue, red])
        elif record == "match_death":
            tick, ordinal, target, killer = map(int, fields)
            yield dict(kind="death", tick=tick, ordinal=ordinal, target=target, killer=killer)
        elif record == "match_damage":
            tick, ordinal, source, target, amount, hp = fields
            yield dict(kind="damage", tick=int(tick), ordinal=int(ordinal), source=int(source),
                       target=int(target), amount=float(amount), hp_after=float(hp))
        elif record == "match_camp_spawn":
            tick, ordinal, actor, objective, x, z = fields
            yield dict(kind="camp_spawn", tick=int(tick), ordinal=int(ordinal), actor=int(actor),
                       objective=objective, anchor_xz=[float(x), float(z)])
        elif record == "match_lane_spawn":
            tick, ordinal, actor, team, template, lane_ordinal = map(int, fields)
            yield dict(kind="lane_spawn", tick=tick, ordinal=ordinal, actor=actor,
                       team=team, template=template, lane_ordinal=lane_ordinal)
        elif record == "match_hero_state":
            tick, actor, x, z, hp, order = fields
            yield dict(kind="hero_state", tick=int(tick), actor=int(actor),
                       xz=[float(x), float(z)], hp=float(hp), order=order)
        elif record == "match_objective_probe":
            tick, actor, target, visible, order = fields
            yield dict(kind="objective_probe", tick=int(tick), actor=int(actor), target=int(target),
                       visible=visible == "true", order=order)
        elif record == "match_sudden_death":
            tick, ordinal = map(int, fields)
            yield dict(kind="sudden_death", tick=tick, ordinal=ordinal)
        elif record == "match_end":
            tick, ordinal, winner, reason, blue, red, remaining = fields
            yield dict(kind="end", tick=int(tick), ordinal=int(ordinal), winner=int(winner),
                       reason=reason, score=[int(blue), int(red)], remaining_ticks=int(remaining))
        elif record == "match_source_window":
            tick, world_tick, blue, red, winner = map(int, fields)
            yield dict(kind="source_window", tick=tick, world_tick=world_tick,
                       score=[blue, red], winner=winner if winner >= 0 else None)


def convert(lines, start):
    if not math.isfinite(start):
        raise ValueError("StartMatch timestamp must be finite")
    result = {name: [] for name in ("dispatch", "combat", "all-motion-ticks", "neutral-bindings")}
    finish = None
    for line in lines:
        record, *fields = line.rstrip("\r\n").split("\t")
        if record == "motion_tick":
            tick, x, z, order, target, attack_range, epoch, alive = fields
            tick = int(tick)
            result["all-motion-ticks"].append(dict(tick=tick,
                recording_seconds_estimate=start + tick / TICK_HZ, self_xz=[float(x), float(z)],
                order=order, active_target=target, basic_range=float(attack_range),
                epoch=int(epoch), alive=alive == "true"))
        elif record == "combat":
            tick, event, other, amount, source, target = fields
            combat = dict(tick=int(tick), event=event, local_other_actor=int(other),
                          amount=float(amount) if amount else None, local_source_actor=int(source),
                          local_target_actor=int(target) if target else None)
            if event.startswith("cast_"):
                combat["cast_target_actor"] = combat["local_target_actor"]
            result["combat"].append(combat)
        elif record == "candidate":
            tick, seq, action, status, reason, x, z, hp = fields
            result["dispatch"].append(dict(tick=int(tick), sequence=int(seq), action=action,
                status=status, reason=reason, local_position_xz=[float(x), float(z)], local_hp=float(hp)))
        elif record == "neutral_binding":
            tick, actor, template, ax, az, ordinal, sx, sz = fields
            result["neutral-bindings"].append(dict(first_seen_tick=int(tick), local_actor=int(actor),
                template=int(template), camp_anchor_xz=[float(ax), float(az)], member_ordinal=int(ordinal),
                spawn_xz=[float(sx), float(sz)], generation=1))
        elif record == "finish":
            horizon, final_tick, winner, digest = fields
            finish = dict(horizon_ticks=int(horizon), world_tick=int(final_tick),
                          winner=winner, state_digest=digest)
    if not result["all-motion-ticks"] or not result["dispatch"] or finish is None:
        raise ValueError("driver trace did not reach a complete replay receipt")
    ticks = [row["tick"] for row in result["all-motion-ticks"]]
    if ticks != list(range(finish["world_tick"] + 1)):
        raise ValueError("driver trace has missing or reordered motion samples")
    return result, finish


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("start_match_seconds", type=float)
    parser.add_argument("output", type=Path)
    parser.add_argument("--postprocess-status", type=Path)
    parser.add_argument("--match-only", action="store_true", help="write ordered match events into an existing run")
    args = parser.parse_args()
    start = args.start_match_seconds
    match_uuid = None
    if args.postprocess_status:
        status = json.loads(args.postprocess_status.read_text(encoding="utf-8-sig"))
        if status.get("state") != "completed" or not status.get("ordered_roundtrip_verified"):
            raise ValueError("postprocess receipt must name verified completed evidence")
        ordered = args.postprocess_status.parent / "ordered" / "events.jsonl"
        with ordered.open(encoding="utf-8-sig") as records:
            starts = [row["seconds"] for row in map(json.loads, records) if row["opcode"] == "0x03EF"]
        if len(starts) != 1 or not math.isclose(start, starts[0], rel_tol=0.0, abs_tol=1e-9):
            raise ValueError("driver StartMatch timestamp differs from the ordered recording")
        start, = starts
        match_uuid = status["match_uuid"]
    # PowerShell redirection is UTF-16 LE in Windows PowerShell and UTF-8 in PowerShell 7.
    raw = args.trace.read_bytes()
    content = raw.decode("utf-16" if raw.startswith((b"\xff\xfe", b"\xfe\xff")) else "utf-8-sig")
    lines = content.splitlines()
    if args.match_only:
        with (args.output / "match-objectives.jsonl").open("x", encoding="utf-8") as output:
            for row in match_rows(lines):
                output.write(json.dumps(row, allow_nan=False) + "\n")
        return
    rows_by_file, finish = convert(lines, start)
    rows_by_file["match-objectives"] = match_rows(lines)
    args.output.mkdir()
    for name, rows in rows_by_file.items():
        with (args.output / (name + ".jsonl")).open("x", encoding="utf-8") as output:
            for row in rows:
                output.write(json.dumps(row, allow_nan=False) + "\n")
    metadata = dict(finish=finish, recording_start_match=dict(seconds=start),
                    neutral_bindings=rows_by_file["neutral-bindings"])
    if match_uuid:
        metadata["match_uuid"] = match_uuid
    with (args.output / "local-semantic-run.json").open("x", encoding="utf-8") as output:
        json.dump(metadata, output, indent=2, allow_nan=False)
        output.write("\n")


if __name__ == "__main__":
    main()

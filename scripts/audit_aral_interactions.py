"""Compare ARAL 048D counts with one-second spacing on a full timed VGR.

Each path must contain one complete live delivery. Count discrepancies are
observations. Neither the time allowances nor the event sets are host rules.
"""

import argparse
from collections import Counter
from dataclasses import dataclass, field
from enum import StrEnum
import math
from pathlib import Path
import struct

from audit_vgr_matrix import read_framed_records
import verify_match_outcome as score


class Selection(StrEnum):
    DAMAGE = "damage"
    ALIVE = "damage-while-alive"
    BEFORE_SHATTER = "damage-before-shatter"
    ALIVE_BEFORE_SHATTER = "damage-while-alive-before-shatter"
    WITH_ALLIES = "damage-and-positive-ally-impacts"


@dataclass(frozen=True)
class Impact:
    time: float
    dead: bool
    shattered: bool
    positive_ally: bool

    def included(self, selection):
        if self.positive_ally:
            return selection == Selection.WITH_ALLIES
        if self.dead and selection in (Selection.ALIVE, Selection.ALIVE_BEFORE_SHATTER):
            return False
        return not (
            self.shattered
            and selection in (Selection.BEFORE_SHATTER, Selection.ALIVE_BEFORE_SHATTER)
        )


@dataclass
class Player:
    actor: int
    expected: int | None
    impacts: list[Impact] = field(default_factory=list)

    def times(self, selection):
        return [hit.time for hit in self.impacts if hit.included(selection)]


def bounds(times, jitter_ms):
    """Extremes for ordered arrivals with independent symmetric time windows."""
    if not math.isfinite(jitter_ms) or jitter_ms < 0:
        raise ValueError("invalid time allowance")
    margin = jitter_ms / 1000
    earliest = latest = previous = -math.inf
    low = high = 0
    for t in times:
        if not math.isfinite(t) or t < previous:
            raise ValueError("invalid or decreasing arrival time")
        previous = t
        left, right = t - margin, t + margin
        # To minimize the count, delay each forced hit to its right edge.
        # All intervening hits can still land below the next deadline.
        if left >= latest + 1:
            low += 1
            latest = right
        # For the maximum, take the first feasible hit as early as possible.
        # Both window edges are ordered, so skipping it cannot help.
        if right >= earliest + 1:
            high += 1
            earliest = max(left, earliest + 1)
    return low, high


def audit(rows):
    """Read one ordered (arrival seconds, opcode, complete body) stream."""
    reports = [(t, b) for t, op, b in rows if op == score.REPORT]
    scenes = [b for _, op, b in rows if op == score.SCENE_SETTINGS]
    if len(scenes) != 1 or not scenes[0].startswith(score.ARAL_SCENE):
        raise ValueError("expected a single ARAL scene")
    if len(reports) != 1 or len(reports[0][1]) != score.REPORT_SIZE:
        raise ValueError("expected one complete 048D")
    report_time, report = reports[0]
    if not math.isfinite(report_time):
        raise ValueError("invalid 048D arrival time")
    teams = {}
    rates = score.PLAYER_COLUMN.unpack_from(report, score.INTERACTIONS_OFFSET)
    for slot, actor in enumerate(score.PLAYER_IDS.unpack_from(report)):
        rate = rates[slot]
        if not math.isfinite(rate) or rate < 0:
            raise ValueError("invalid 048D interaction rate")
        if actor in (0, 0xFFFFFFFF) and rate == 0:
            continue
        team = report[score.PLAYER_TEAMS_OFFSET + slot]
        if actor in (0, 0xFFFFFFFF) or actor in teams or team not in (1, 2):
            raise ValueError("invalid 048D roster")
        teams[actor] = team
    if Counter(teams.values()) != {
        1: score.ARAL_PLAYERS // 2,
        2: score.ARAL_PLAYERS // 2,
    }:
        raise ValueError("incomplete 048D roster")
    players = {a: Player(a, None) for a in teams}
    previous = -math.inf
    dead = set()
    started = shattered = False
    for t, op, body in rows:
        if not math.isfinite(t) or t < previous:
            raise ValueError("invalid or decreasing arrival time")
        previous = t
        if op == score.REPORT:
            break
        if op == score.START_MATCH:
            if started:
                raise ValueError("duplicate 03EF")
            started = True
        if not started:
            continue
        if op == score.OP_CRYSTAL_SHATTERED:
            shattered = True
        elif op in (score.OP_ACTOR_DEATH, score.OP_ACTOR_RESPAWN):
            (actor,) = score.ACTOR_ID.unpack_from(body)
            if op == score.OP_ACTOR_DEATH:
                dead.add(actor)
            else:
                dead.discard(actor)
        elif op == score.OP_HEALTH_IMPACT:
            target, source, value = score.HEALTH_IMPACT.unpack_from(body)
            if not math.isfinite(value):
                raise ValueError("non-finite 041E")
            if source not in players or source == target:
                continue
            if value < 0 or (value > 0 and teams.get(target) == teams[source]):
                players[source].impacts.append(
                    Impact(t, source in dead, shattered, value > 0)
                )
    if not started:
        raise ValueError("missing 03EF")
    for actor, count in score.aral_interactions(rows, report_time, report).items():
        players[actor].expected = count
    return list(players.values())


def summarize(players, jitter_ms):
    scored = [p for p in players if p.expected is not None]
    if not scored:
        print("No positive interaction rates to compare")
        return
    print(
        "Positive rates", len(scored), "implied events", sum(p.expected for p in scored)
    )
    for selection in Selection:
        predicted = exact = error = within = 0
        for player in scored:
            times = player.times(selection)
            count, _ = bounds(times, 0)
            low, high = bounds(times, jitter_ms)
            predicted += count
            exact += count == player.expected
            error += abs(count - player.expected)
            within += low <= player.expected <= high
        print(
            f"{selection} predicted {predicted} exact {exact} "
            f"absolute error {error} within bounds {within}"
        )


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", type=Path, nargs="+")
    parser.add_argument(
        "--jitter-ms", type=float, default=20, help="allowance on each side"
    )
    args = parser.parse_args(argv)
    if len({p.resolve() for p in args.paths}) != len(args.paths):
        parser.error("duplicate VGR path")
    players = []
    try:
        bounds([], args.jitter_ms)
        for path in args.paths:
            rows = [
                (t, op, b) for _, _, t, op, b in read_framed_records(path, strict=True)
            ]
            print(path, "allowance in ms", args.jitter_ms)
            for player in audit(rows):
                players.append(player)
                times = player.times(Selection.DAMAGE)
                count, _ = bounds(times, 0)
                dead = len(times) - len(player.times(Selection.ALIVE))
                after = len(times) - len(player.times(Selection.BEFORE_SHATTER))
                positive = len(player.impacts) - len(times)
                print(
                    f"  {player.actor} implied {player.expected} damage {len(times)} "
                    f"while dead {dead} after shatter {after} positive ally {positive} "
                    f"predicted {count} bounds {bounds(times, args.jitter_ms)}"
                )
    except (OSError, ValueError, struct.error) as exc:
        parser.error(str(exc))
    summarize(players, args.jitter_ms)


if __name__ == "__main__":
    main()

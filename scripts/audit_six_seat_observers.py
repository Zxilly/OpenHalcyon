"""Validate six localhost client captures and reconstruct wire-backed HUD state."""
import argparse
import csv
from dataclasses import dataclass, replace
from enum import IntEnum
import hashlib
import json
import math
from pathlib import Path
import struct
import sys


class Opcode(IntEnum):
    START_MATCH = 0x03EF
    END_MATCH = 0x03F1
    ENTITY_SPAWN = 0x03F2
    HERO_SPAWN = 0x03F3
    REQUEST_MOVE_POINT = 0x03F5
    MOVE_TO = 0x03F8
    DESTROY_ENTITY = 0x040B
    FIRE_HOMING_PROJECTILE = 0x040D
    DETONATE_PROJECTILE = 0x0410
    REQUEST_TARGET_ABILITY = 0x0411
    REQUEST_POINT_ABILITY = 0x0412
    PLAY_TARGET_ABILITY = 0x0415
    MODIFY_RESOURCE = 0x041D
    HEALTH_IMPACT = 0x041E
    MODIFY_MODE_VAR = 0x041F
    REQUEST_BASIC_TARGET = 0x0424
    MODIFY_VISIBILITY = 0x042B
    MOVE_POSITION = 0x042E
    REQUEST_UPGRADE = 0x0436
    BUY_ITEM = 0x0439
    GRANT_ABILITY = 0x043A
    ITEM_GRANT = 0x043D
    FLYOUT = 0x0440
    SCENE_READY_CONFIRM = 0x046D
    SCENE_SETTINGS = 0x046F
    SCENE_LOADED_DISMISS = 0x0470
    CONFIRM_SCENE_OWNER = 0x0471
    REQUEST_SURRENDER_VOTE = 0x0472
    TEAM_SURRENDER_BOARD = 0x0473
    POST_MATCH_STATS = 0x048D


GAME_OVER = 20
BLUE_SCORE, RED_SCORE = 0x7C9DDF52, 0xE674F03D
UNUSED_STATS_ACTOR = 0xFFFFFFFF
POSITION_TOLERANCE = 0.05
# Captured Standard Blitz 03F2 unit templates and their 0415 animation slots.
LANE_BASIC_SELECTORS = {287: (0, 1), 288: (0, 1), 289: (0, 1, 2)}
BASIC_SELECTORS = {
    "Ringo": (8, 9, 10), "Gwen": (0, 8, 9, 10), "Alpha": (9, 10, 11),
    "Kestrel": (7, 8, 9), "Catherine": (9, 10, 11), "Baron": (8, 9, 10),
}
CRYSTAL_IMPACT = 0
WEAPON_IMPACT = 1
CAST_IMPACT_NEIGHBORHOOD = 8
CAST_IMPACT_TIME_NEIGHBORHOOD_MS = 100
ACHILLES_PROJECTILE_IMPACT_WINDOW_MS = 350
ACHILLES_PROJECTILE_DEFINITION = 93


@dataclass(frozen=True)
class Frame:
    sequence: int
    opcode: int
    body: bytes
    capture_ms: int | None = None

    def unpack(self, format, widths):
        if len(self.body) not in widths:
            raise ValueError(f"frame {self.sequence} opcode {self.opcode:#06x} has unexpected body size")
        return struct.unpack_from(format, self.body)


def matches_achilles_impact(impact, play, stock):
    if impact["presentation"] == 8:
        if impact["type"] != WEAPON_IMPACT or impact["sequence"] <= play["sequence"]:
            return False
    elif stock or impact["presentation"] != 5 or impact["type"] != CRYSTAL_IMPACT:
        return False
    if impact["capture_ms"] is None or play["capture_ms"] is None:
        return abs(impact["sequence"] - play["sequence"]) <= CAST_IMPACT_NEIGHBORHOOD
    window = ACHILLES_PROJECTILE_IMPACT_WINDOW_MS if stock else CAST_IMPACT_TIME_NEIGHBORHOOD_MS
    return abs(impact["capture_ms"] - play["capture_ms"]) <= window


def late_achilles_projectile_impact(frames, releases, pair_impacts):
    """Extend the local window only for a unique, tracked native hit."""
    if len(releases) != 1:
        return None
    play = releases[0]
    if play["capture_ms"] is None:
        return None
    deadline = play["capture_ms"] + ACHILLES_PROJECTILE_IMPACT_WINDOW_MS
    candidates = [
        row for row in pair_impacts
        if row["presentation"] == 8 and row["type"] == WEAPON_IMPACT and row["flags"] == 0
        and row["sequence"] > play["sequence"] and row["capture_ms"] is not None
        and play["capture_ms"] < row["capture_ms"] <= deadline
    ]
    if len(candidates) != 1:
        return None
    impact = candidates[0]
    slots, fires, detonations = {}, [], []
    for frame in frames:
        if frame.capture_ms is not None and frame.capture_ms > deadline:
            break
        if frame.opcode in (Opcode.HERO_SPAWN, Opcode.ENTITY_SPAWN):
            slot_offset = 745 if frame.opcode == Opcode.HERO_SPAWN else 116
            if len(frame.body) > slot_offset:
                slots[frame.body[slot_offset]] = struct.unpack_from(">I", frame.body, 8)[0]
        elif frame.opcode == Opcode.DESTROY_ENTITY and len(frame.body) >= 4:
            actor = struct.unpack_from(">I", frame.body)[0]
            slots = {slot: occupant for slot, occupant in slots.items() if occupant != actor}
        elif frame.opcode == Opcode.FIRE_HOMING_PROJECTILE and frame.sequence > play["sequence"]:
            shot, _, _, definition, source, repeated, target = frame.unpack(">IIfHBBB", (17, 22))
            if (definition == ACHILLES_PROJECTILE_DEFINITION
                    and source == repeated and slots.get(source) == play["source"]
                    and slots.get(target) == play["target"]):
                fires.append((shot, frame.sequence))
        elif frame.opcode == Opcode.DETONATE_PROJECTILE and frame.sequence > play["sequence"]:
            shot = struct.unpack_from(">I", frame.body)[0]
            detonations.append((shot, frame.sequence))
    if len(fires) != 1 or fires[0][1] >= impact["sequence"]:
        return None
    shot = fires[0][0]
    matching_detonations = [seq for identity, seq in detonations if identity == shot]
    if len(matching_detonations) != 1 or matching_detonations[0] <= impact["sequence"]:
        return None
    return impact


def capture_path(root, relative):
    path = (root / relative).resolve()
    if not path.is_relative_to(root):
        raise ValueError(f"capture escapes receipt directory: {relative}")
    return path


def read_frames(root, relative, timing=None):
    path = capture_path(root, relative)
    frames = []
    with path.open(encoding="utf-8-sig", newline="") as stream:
        reader = csv.DictReader(stream, delimiter="\t")
        if reader.fieldnames != ["sequence", "opcode", "body_hex"]:
            raise ValueError(f"invalid wire capture header in {relative}")
        for expected, row in enumerate(reader):
            if int(row["sequence"]) != expected or not 0 <= int(row["opcode"]) <= 65535:
                raise ValueError(f"invalid wire sequence or opcode in {relative}")
            frames.append(Frame(expected, int(row["opcode"]), bytes.fromhex(row["body_hex"])))
    if timing:
        times = json.loads(capture_path(root, timing).read_text(encoding="utf-8-sig"))
        if len(times) != len(frames) or any(type(t) is not int or t < 0 for t in times) or times != sorted(times):
            raise ValueError(f"missing or non-monotonic socket capture timestamps for {relative}")
        frames = [replace(frame, capture_ms=time) for frame, time in zip(frames, times)]
    return frames


def select(frames, opcode):
    return [frame for frame in frames if frame.opcode == opcode]


def corroborated_achilles_hits(streams, source_slot, target_slot, source, target):
    """Match a single cast across sockets using the missile instance and exact damage payload."""
    matches = {}
    for observer, frames in streams.items():
        plays = [f for f in select(frames, Opcode.PLAY_TARGET_ABILITY)
                 if f.unpack(">IIB", (9, 14)) == (source, target, 0)]
        fires = [f for f in select(frames, Opcode.FIRE_HOMING_PROJECTILE)
                 if f.unpack(">IIfHBBB", (17, 22))[3:] == (
                     ACHILLES_PROJECTILE_DEFINITION, source_slot, source_slot, target_slot)]
        impacts = []
        for frame in select(frames, Opcode.HEALTH_IMPACT):
            victim, attacker, value, word, damage_type, flags = frame.unpack(">IIfHBB", (16, 22))
            if ((victim, attacker, word, damage_type, flags) == (target, source, 8, WEAPON_IMPACT, 0)
                    and math.isfinite(value) and value < 0):
                impacts.append(frame)
        if len(plays) != 1 or len(fires) != 1 or len(impacts) != 1:
            continue
        play, fire, hit = plays[0], fires[0], impacts[0]
        if (play.sequence < fire.sequence < hit.sequence
                and play.capture_ms is not None and hit.capture_ms is not None):
            identity = (play.body[:9], fire.body[:17], hit.body[:16])
            elapsed = hit.capture_ms - play.capture_ms
            matches[observer] = (identity, hit.sequence, elapsed)
    return {observer: {sequence: [peer for peer, (other, _, delay) in matches.items()
                                  if peer != observer and other == identity
                                  and 0 <= delay <= ACHILLES_PROJECTILE_IMPACT_WINDOW_MS]}
            for observer, (identity, sequence, _) in matches.items()}


def plan_input(action, plan_actors, owner):
    kind = action["kind"]
    if kind == "move":
        return Opcode.REQUEST_MOVE_POINT, struct.pack(">ff", action["x"], action["z"])
    if kind == "learn":
        return Opcode.REQUEST_UPGRADE, struct.pack(">B", action["selector"])
    if kind == "buy":
        return Opcode.BUY_ITEM, struct.pack(">II", owner, action["item"])
    if kind == "surrender":
        return Opcode.REQUEST_SURRENDER_VOTE, b"\x01"
    if kind in ("cast_point", "cast_self"):
        return Opcode.REQUEST_POINT_ABILITY, struct.pack(">fffB", action["x"], 0.0, action["z"], action["selector"])
    actor = plan_actors[action["target_seat"]]
    if kind == "attack":
        return Opcode.REQUEST_BASIC_TARGET, struct.pack(">IB", actor, 0)
    if kind == "cast_target":
        return Opcode.REQUEST_TARGET_ABILITY, struct.pack(">IB", actor, action["selector"])
    raise ValueError(f"unsupported fixed action: {kind}")


def read_up_timing(root, seat, inputs, plan):
    if not seat.get("game_up"):
        return None
    rows = json.loads(capture_path(root, seat["game_up"]).read_text(encoding="utf-8-sig"))
    gameplay = [row for row in rows if row["scheduled_ms"] is not None]
    times = [row["capture_ms"] for row in rows]
    if any(type(t) is not int or t < 0 for t in times) or times != sorted(times):
        raise ValueError("invalid command capture timestamps")
    if [(f.opcode, f.body) for f in inputs] != [(r["opcode"], bytes.fromhex(r["body_hex"])) for r in gameplay]:
        raise ValueError("upstream TSV and timestamped capture disagree")
    if plan and [r["scheduled_ms"] for r in gameplay] != [r["at_ms"] for r in plan["actions"]]:
        raise ValueError("scheduled capture entries differ from the fixed action times")
    return gameplay


def inspect_seat(seat, frames, inputs, expected_roster, winning_wire_team, *, finish_reason, enemy_moves,
                 plan=None, plan_actors=None, observer_expectations=None, start_marker="start_match",
                 profile="local", native_owner_requests=None, standard_blitz=False, achilles_witnesses=None):
    actor = seat["actor"]
    destination = tuple(seat["destination"])
    start = tuple(seat["start"])
    failures = []

    def check(condition, detail):
        if not condition:
            failures.append(detail)

    stock = profile == "public_ce"
    start_frames = select(frames, Opcode.START_MATCH)
    end_frames = select(frames, Opcode.END_MATCH)
    draft_ends = [f for f in end_frames if f.unpack(">IB", (5, 6, 9)) == (0, 8)
                  and start_frames and f.sequence < start_frames[0].sequence]
    ends = [f for f in end_frames if f not in draft_ends]
    ready_order = None
    if start_marker == "dual_channel_ready":
        ready = select(frames, Opcode.SCENE_READY_CONFIRM)
        dismiss = select(frames, Opcode.SCENE_LOADED_DISMISS)
        settings = select(frames, Opcode.SCENE_SETTINGS)
        check(len(ready) == 1 and bool(dismiss) and bool(settings), "dual-channel readiness sequence missing")
        first = ready[0].sequence if ready else math.inf
        if ready and dismiss and settings:
            check(settings[0].sequence < dismiss[-1].sequence < first,
                  "dual-channel readiness sequence is out of order")
    else:
        check(start_marker in ("start_match", "single_control_ready") and len(start_frames) == 1,
              "expected exactly one StartMatch")
        if start_marker == "single_control_ready":
            settings = select(frames, Opcode.SCENE_SETTINGS)
            dismiss = select(frames, Opcode.SCENE_LOADED_DISMISS)
            ready = select(frames, Opcode.SCENE_READY_CONFIRM)
            complete = (bool(start_frames and settings and ready and dismiss)
                        and settings[0].sequence < min(ready[0].sequence, dismiss[0].sequence)
                        and dismiss[0].sequence < start_frames[0].sequence)
            check(complete, "single-control scene readiness sequence missing or out of order")
            if complete:
                ready_order = ("ready_then_start" if ready[0].sequence < start_frames[0].sequence
                               else "start_then_ready_echo")
                if stock:
                    check(ready_order == "ready_then_start", "public scene starts before readiness")
        first = start_frames[0].sequence if start_frames else math.inf
    check(len(ends) == 1, "expected exactly one EndMatch")
    last = ends[0].sequence if ends else -1
    gameplay = [frame for frame in frames if first < frame.sequence < last]

    owner_frames = select(frames, Opcode.CONFIRM_SCENE_OWNER)
    owners = {frame.unpack(">IB", (5, 6))[0] for frame in owner_frames}
    single_owner = owners == {actor} and len(owner_frames) == 1
    full_owner_roster = owners == set(expected_roster) and len(owner_frames) == len(expected_roster)
    if start_marker == "single_control_ready":
        check(native_owner_requests == [actor], "outgoing scene owner is missing or belongs to another seat")
        check(full_owner_roster or (not stock and single_owner),
              "scene owner roster omits, duplicates or adds a player")
    else:
        check(not stock, "public CE evidence requires the native control stream")
        check(single_owner, "scene owner is missing or belongs to another seat")
    hero_spawns = {}
    for frame in select(frames, Opcode.HERO_SPAWN):
        template, _, entity, team = frame.unpack(">IIII", (746, 750))
        x, _, z = struct.unpack_from(">fff", frame.body, 18)
        hp, maximum, bonus, multiplier = struct.unpack_from(">ffff", frame.body, 42)
        hero_spawns.setdefault(entity, (frame.sequence, template, team, frame.body[745], (x, z),
                                       hp, (maximum + bonus) * (1 + multiplier), frame.body[721:729]))
    own = hero_spawns.get(actor)
    check(own is not None and own[2] == expected_roster[actor], "own hero spawn/team mismatch")
    if own:
        check(math.dist(own[4], start) <= POSITION_TOLERANCE, "own hero spawn position differs from fixture")
        check(math.isfinite(own[5]) and 0 < own[5] <= own[6] + POSITION_TOLERANCE,
              "invalid own spawn HP or maximum")

    command_moves = select(inputs, Opcode.REQUEST_MOVE_POINT)
    check(bool(command_moves) and math.dist(command_moves[0].unpack(">ff", (8, 14)), destination)
          <= POSITION_TOLERANCE, "fixed inbound MovePoint missing or different")
    if plan is not None:
        expected = [plan_input(action, plan_actors, actor) for action in plan["actions"]]
        matched = (len(expected) == len(inputs) and all(
            frame.opcode == opcode and frame.body.startswith(body) and not any(frame.body[len(body):])
            for frame, (opcode, body) in zip(inputs, expected)))
        check(matched, "captured upstream commands differ from the fixed plan")
    moves = []
    for frame in select(gameplay, Opcode.MOVE_TO):
        selector, x, z = frame.unpack(">Bff", (9, 14))
        if own and selector == own[3] and math.dist((x, z), destination) <= POSITION_TOLERANCE:
            moves.append(frame.sequence)
    check(bool(moves), "own MoveTo destination was not received")
    positions = []
    for frame in select(gameplay, Opcode.MOVE_POSITION):
        entity, x, z = frame.unpack(">Iff", (12, 14))
        if entity == actor and moves and frame.sequence > moves[0] and math.isfinite(x) and math.isfinite(z):
            positions.append((frame.sequence, x, z))
    closer = [row for row in positions if math.dist(row[1:], destination) + POSITION_TOLERANCE
              < math.dist(start, destination)]
    check(bool(closer), "no own position correction moved toward the fixed command")

    stats_frames = select(frames, Opcode.POST_MATCH_STATS)
    check(len(stats_frames) == 1, "expected exactly one PostMatchStats")
    stats_roster = {}
    if stats_frames:
        stats = stats_frames[0]
        players = stats.unpack(">16I", (1612, 1614))
        occupied = [(player, team) for player, team in zip(players, stats.body[64:80]) if player != UNUSED_STATS_ACTOR]
        stats_roster = dict(occupied)
        check(stats_roster == expected_roster and len(occupied) == len(expected_roster),
              "settlement roster does not identify exactly the six expected actors and teams")
        check(first < stats.sequence < last, "PostMatchStats does not precede EndMatch")
    game_over = []
    for frame in select(gameplay, Opcode.FLYOUT):
        _, selector, parameter = frame.unpack(">IHI", (10, 14))
        if selector == GAME_OVER:
            game_over.append((frame.sequence, parameter))
    if finish_reason in ("timer", "score_or_time"):
        check(len(game_over) == 1 and game_over[0][1] == winning_wire_team,
              "GameOver flyout missing or assigns another winner")
    if ends:
        winner, reason = ends[0].unpack(">IB", (5, 6, 9))
        check(winner == winning_wire_team, "EndMatch wire winner differs from expected winner")
    else:
        winner, reason = None, None

    boards = []
    if finish_reason == "unanimous_surrender":
        check(reason == 2, "EndMatch did not report surrender")
        surrendering_team = 3 - winning_wire_team
        on_surrendering_team = expected_roster[actor] == surrendering_team
        requests = select(inputs, Opcode.REQUEST_SURRENDER_VOTE)
        check([frame.unpack(">B", (1, 6))[0] for frame in requests] == ([1] if on_surrendering_team else []),
              "surrender vote does not match the observer's expected team role")
        voters = {player for player, team in expected_roster.items() if team == surrendering_team}
        for frame in select(gameplay, Opcode.TEAM_SURRENDER_BOARD):
            board_actors = frame.unpack(">f16I", (151, 155, 158))[1:4]
            votes = list(frame.body[68:71])
            team, phase, count = frame.body[148:151]
            if stock and phase != 2:
                actors_match = all((who in voters if vote else who == UNUSED_STATS_ACTOR)
                                   for who, vote in zip(board_actors, votes))
                voted = [who for who, vote in zip(board_actors, votes) if vote]
                actors_match = actors_match and len(set(voted)) == len(voted)
            else:
                actors_match = set(board_actors) == voters
            check(team == surrendering_team and count == 3 and actors_match,
                  "surrender board has wrong team or voter roster")
            boards.append({"sequence": frame.sequence, "phase": phase, "votes": votes,
                           "actors": list(board_actors)})
        passed = [row for row in boards if row["phase"] == 2 and row["votes"] == [1, 1, 1]]
        if on_surrendering_team or stock or start_marker == "single_control_ready":
            check(len(passed) == 1, "observer did not receive exactly one passed unanimous team board")
        if not on_surrendering_team:
            check(all(row in passed for row in boards), "private surrender board leaked to the winning team")

    own_hp = own[5] if own else None
    maximum_hp = own[6] if own else None
    hp_updates = []
    hp_impacts = []
    shield_resources = {4: 0.0, 5: 0.0}
    scores = {}
    for frame in select(frames, Opcode.MODIFY_MODE_VAR):
        if frame.sequence < last:
            key, value = frame.unpack(">II", (8, 14))
            if key in (BLUE_SCORE, RED_SCORE):
                scores[key] = value
    if plan is not None:
        check(set(scores) == {BLUE_SCORE, RED_SCORE}, "both client scoreboard values must be received")
    viewer_team = expected_roster[actor]
    visibility = {entity: {"sequence": spawn[0], "state": None, "mask": spawn[7][viewer_team]}
                  for entity, spawn in hero_spawns.items() if spawn[0] < first}
    hidden_covered = set()
    leaked_enemy_moves = []
    unmatched_visibility_moves = []
    impacts, playbacks = [], []
    lane_actors = {}
    lane_plays = 0
    for index, frame in enumerate(gameplay):
        if standard_blitz and frame.opcode == Opcode.ENTITY_SPAWN:
            template, _, entity = struct.unpack_from(">III", frame.body)
            if template in LANE_BASIC_SELECTORS:
                lane_actors[entity] = template
        if frame.opcode == Opcode.MODIFY_RESOURCE:
            entity, value, resource, mode, _, _ = frame.unpack(">IfBBBB", (12, 14))
            if entity == actor and resource == 0 and (mode or own_hp is not None):
                own_hp = value if mode else own_hp + value
                hp_updates.append((frame.sequence, value, mode, own_hp))
            if entity == actor and resource in shield_resources:
                shield_resources[resource] = value if mode else shield_resources[resource] + value
        elif frame.opcode == Opcode.HERO_SPAWN:
            _, _, entity, _ = frame.unpack(">IIII", (746, 750))
            if entity in expected_roster:
                visibility[entity] = {"sequence": frame.sequence, "state": None, "mask": frame.body[721 + viewer_team]}
            if entity == actor:
                own_hp, base, bonus, multiplier = struct.unpack_from(">ffff", frame.body, 42)
                maximum_hp = (base + bonus) * (1 + multiplier)
        elif frame.opcode == Opcode.MODIFY_VISIBILITY:
            entity, viewer, state, mask, _ = frame.unpack(">IBBBB", (8, 14))
            if viewer == expected_roster[actor] and entity in expected_roster:
                visibility[entity] = {"sequence": frame.sequence, "state": state, "mask": mask}
        elif frame.opcode == Opcode.MOVE_TO:
            selector, x, z = frame.unpack(">Bff", (9, 14))
            enemy = enemy_moves.get(selector)
            known_visibility = visibility.get(enemy.get("actor"), {}) if enemy else {}
            if (enemy and known_visibility.get("mask") in (None, 0)
                    and math.dist((x, z), enemy["destination"]) <= POSITION_TOLERANCE):
                if stock and known_visibility.get("state") is None:
                    unmatched_visibility_moves.append(frame.sequence)
                else:
                    leaked_enemy_moves.append(frame.sequence)
        elif frame.opcode == Opcode.PLAY_TARGET_ABILITY:
            source, target, selector = frame.unpack(">IIB", (9, 14))
            if source in lane_actors:
                lane_plays += 1
                check(selector in LANE_BASIC_SELECTORS[lane_actors[source]],
                      f"lane attack {frame.sequence} has invalid selector {selector}")
                correction = gameplay[index + 1] if index + 1 < len(gameplay) else None
                paired = correction is not None and correction.opcode == Opcode.MOVE_POSITION
                if paired:
                    mover, x, z = correction.unpack(">Iff", (12, 14))
                    paired = mover == source and math.isfinite(x) and math.isfinite(z)
                check(paired, f"lane attack {frame.sequence} lacks its source position")
            if source in expected_roster and target in expected_roster:
                playbacks.append({"sequence": frame.sequence, "capture_ms": frame.capture_ms,
                                  "source": source, "target": target, "selector": selector})
        elif frame.opcode == Opcode.HEALTH_IMPACT:
            target, source, value, word, damage_type, flags = frame.unpack(">IIfHBB", (16, 22))
            if target in expected_roster and math.isfinite(value):
                impacts.append({"sequence": frame.sequence, "capture_ms": frame.capture_ms,
                                "source": source, "target": target, "operand": value,
                                "type": damage_type, "presentation": word, "flags": flags})
                if target == actor and own_hp is not None:
                    if any(shield_resources.values()):
                        hp_impacts.append({"sequence": frame.sequence, "coverage": "shielded_operand"})
                        own_hp = None
                    else:
                        before = own_hp
                        own_hp = min(maximum_hp, max(0, before + value))
                        hp_impacts.append({"sequence": frame.sequence, "before": before, "after": own_hp})
        hidden_covered.update(enemy["actor"] for enemy in enemy_moves.values()
                              if visibility.get(enemy["actor"], {}).get("mask") == 0
                              and (not stock or visibility[enemy["actor"]]["state"] is not None))
    check(not leaked_enemy_moves, "fixed move from a hidden opposing spawn leaked to this observer")

    action_reports = []
    if observer_expectations is None and plan is not None:
        observer_expectations = [(actor, plan, plan_actors)]
    purchased_instances = set()
    for source, source_plan, actors in observer_expectations or []:
        for action in source_plan["actions"]:
            kind = action["kind"]
            if kind == "buy" and source == actor:
                grant = None
                for frame in select(gameplay, Opcode.ITEM_GRANT):
                    recipient, item, instance = frame.unpack(">III", (12, 14))
                    if (recipient, item) == (actor, action["item"]) and instance not in purchased_instances:
                        purchased_instances.add(instance)
                        grant = frame.sequence
                        break
                action_reports.append({"kind": kind, "source": actor, "item": action["item"],
                                       "grant_sequence": grant, "status": "observed_grant" if grant is not None else "uncovered"})
                check(grant is not None, "item grant missing for the requested purchase")
                continue
            if kind == "learn" and source == actor:
                grants = [frame.sequence for frame in select(gameplay, Opcode.GRANT_ABILITY)
                          if frame.unpack(">II", (8, 14)) == (actor, action["selector"])]
                action_reports.append({"kind": kind, "source": actor, "grant_sequences": grants,
                                       "status": "observed_grant" if grants else "uncovered"})
                check(bool(grants), "ability grant missing for the requested skill upgrade")
                continue
            if kind not in ("attack", "cast_target"):
                continue
            target = actors[action["target_seat"]]
            selectors = {action["selector"]} if kind == "cast_target" else BASIC_SELECTORS[source_plan["hero"]]
            released = [row for row in playbacks if (row["source"], row["target"]) == (source, target)
                        and row["selector"] in selectors]
            same_pair = [row for row in impacts if (row["source"], row["target"]) == (source, target)
                         and row["operand"] < 0]
            witnesses = []
            if kind == "cast_target":
                if (source_plan["hero"], action["selector"]) != ("Ringo", 0):
                    raise ValueError("no independent impact predicate for this fixed-plan skill")
                hits = [row for row in same_pair if any(
                    matches_achilles_impact(row, play, stock) for play in released)]
                if not hits and stock and released and achilles_witnesses:
                    hits = [row for row in same_pair if achilles_witnesses.get(row["sequence"])]
                    witnesses = sorted({peer for row in hits for peer in achilles_witnesses[row["sequence"]]})
                if not hits and not stock:
                    tracked = late_achilles_projectile_impact(frames, released, same_pair)
                    if tracked is not None:
                        hits.append(tracked)
            else:
                # All six heroes in the reference plan use the same basic impact fields.
                hits = [row for row in same_pair
                        if (row["presentation"], row["type"]) == (5, 0)
                        and released and row["sequence"] > released[0]["sequence"]]
            action_reports.append({"kind": kind, "source": source, "target": target,
                                   "playback_sequences": [row["sequence"] for row in released],
                                   "pair_damage_sequences": [row["sequence"] for row in hits],
                                   "status": "observed_action_and_pair_damage" if released and hits else "uncovered"})
            if witnesses:
                action_reports[-1]["timing_witness_actors"] = witnesses
            if actor in (source, target):
                check(bool(released), f"{kind} playback missing for the connected participant {source}->{target}")
                check(bool(hits), f"{kind} pair damage missing for the connected participant {source}->{target}")
    return {
        "seat": seat["seat"], "actor": actor, "status": "failed" if failures else "passed", "failures": failures,
        "frame_count": len(frames), "same_wire_seat_owner": sorted(owners), "spawn_slot": own[3] if own else None,
        "ready_marker": start_marker, "ready_sequence": first if math.isfinite(first) else None,
        "ready_order": ready_order, "draft_only_end_sequences": [frame.sequence for frame in draft_ends],
        "move_destination_sequences": moves, "own_position_progress": closer,
        "lane_attack_plays_checked": lane_plays,
        "visibility_projection": {"hero_masks": visibility, "hidden_enemy_move_leaks": leaked_enemy_moves,
                                  "enemy_moves_without_bound_visibility_state": unmatched_visibility_moves,
                                  "enemies_observed_hidden": sorted(hidden_covered)},
        "combat_playbacks": playbacks, "hero_health_impact_inputs": impacts, "planned_action_coverage": action_reports,
        "own_hp_projection": {"initial": own[5] if own else None, "max_on_spawn": own[6] if own else None,
                              "resource_updates": hp_updates, "impacts": hp_impacts, "latest": own_hp,
                              "combat_damage_coverage": "wire_impact_observed" if any(
                                  impact["target"] == actor and impact["operand"] < 0 for impact in impacts)
                              else "uncovered"},
        "terminal_projection": {"winner_wire_team": winner, "reason_code": reason,
                                "visible_score": [scores.get(BLUE_SCORE), scores.get(RED_SCORE)],
                                "game_over": game_over, "private_surrender_boards": boards,
                                "stats_sequence": stats_frames[0].sequence if stats_frames else None,
                                "end_sequence": last if ends else None},
    }


def audit(receipt_path, plan_path=None, profile="local"):
    root = receipt_path.resolve().parent
    receipt = json.loads(receipt_path.read_text(encoding="utf-8-sig"))
    seats = receipt["seats"]
    if len(seats) != 6 or len({s["seat"] for s in seats}) != 6 or len({s["actor"] for s in seats}) != 6:
        raise ValueError("expected six distinct observer seats and actors")
    if len({s["wire"] for s in seats}) != 6 or len({s["inputs"] for s in seats}) != 6:
        raise ValueError("expected independent gameplay capture paths for all seats")
    team_offset = 1 if {s["team"] for s in seats} == {0, 1} else 0
    expected_roster = {s["actor"]: s["team"] + team_offset for s in seats}
    if sorted(expected_roster.values()) != [1, 1, 1, 2, 2, 2]:
        raise ValueError("expected a three-per-side observer roster")
    winner = receipt.get("winner_wire_team")
    if winner is None:
        winner = receipt["winner"] + team_offset
    if winner not in (1, 2):
        raise ValueError("expected an explicit winning wire team")
    reports = []
    plan = None
    scoped_plans = {}
    if plan_path is not None:
        plan_bytes = plan_path.read_bytes()
        if receipt.get("plan_sha256") and hashlib.sha256(plan_bytes).hexdigest() != receipt["plan_sha256"]:
            raise ValueError("fixed plan hash differs from the actual CLI receipt")
        plan = json.loads(plan_bytes)["seats"]
        if len(plan) != 6:
            raise ValueError("fixed plan must name six seats")
        scoped_plans = {seat["plan_seat"] if "plan_seat" in seat else int(Path(seat["inputs"]).name.split("-")[1]): seat
                        for seat in seats}
        if set(scoped_plans) != set(range(6)):
            raise ValueError("plan/client seat mapping is missing or ambiguous")
    actors = [scoped_plans[i]["actor"] for i in range(6)] if plan else None
    all_actions = [(actor, row, actors) for actor, row in zip(actors, plan)] if plan else None
    streams = {seat["actor"]: read_frames(root, seat["wire"], seat.get("game_down_ms")) for seat in seats}
    slots = {}
    for frames in streams.values():
        for frame in select(frames, Opcode.HERO_SPAWN):
            _, _, entity, _ = frame.unpack(">IIII", (746, 750))
            if entity in expected_roster:
                slots.setdefault(entity, set()).add(frame.body[745])
    if set(slots) != set(expected_roster) or any(len(witnesses) != 1 for witnesses in slots.values()):
        raise ValueError("missing or conflicting hero movement-slot registrations")
    if len({next(iter(values)) for values in slots.values()}) != 6:
        raise ValueError("hero movement-slot registration is not unique")
    corroborated = {}
    if profile == "public_ce":
        for source, row, _ in all_actions or []:
            for action in row["actions"]:
                if row["hero"] == "Ringo" and action["kind"] == "cast_target" and action["selector"] == 0:
                    target = actors[action["target_seat"]]
                    for observer, hits in corroborated_achilles_hits(
                            streams, next(iter(slots[source])), next(iter(slots[target])), source, target).items():
                        corroborated.setdefault(observer, {}).update(hits)
    for seat in seats:
        frames = streams[seat["actor"]]
        inputs = read_frames(root, seat["inputs"])
        seat_plan = plan[actors.index(seat["actor"])] if plan else None
        timed_commands = read_up_timing(root, seat, inputs, seat_plan)
        enemy_moves = {next(iter(slots[peer["actor"]])): peer for peer in seats
                       if expected_roster[peer["actor"]] != expected_roster[seat["actor"]]}
        native_owner_requests = None
        if receipt.get("start_marker") == "single_control_ready" and seat.get("game_up"):
            native_outbound = json.loads(capture_path(root, seat["game_up"]).read_text(encoding="utf-8-sig"))
            native_owner_requests = [
                Frame(0, Opcode.CONFIRM_SCENE_OWNER, bytes.fromhex(row["body_hex"])).unpack(">IB", (5, 6))[0]
                for row in native_outbound if row["opcode"] == Opcode.CONFIRM_SCENE_OWNER
            ]
        report = inspect_seat(seat, frames, inputs, expected_roster, winner,
                              finish_reason=receipt["finish_reason"], enemy_moves=enemy_moves,
                              plan=seat_plan, plan_actors=actors,
                              observer_expectations=all_actions,
                              profile=profile, native_owner_requests=native_owner_requests,
                              achilles_witnesses=corroborated.get(seat["actor"]),
                              standard_blitz=receipt.get("mode") == "blitz_pvp_pure",
                              start_marker=receipt.get("start_marker", "dual_channel_ready" if "control_wire" in seat else "start_match"))
        report["wire_sha256"] = hashlib.sha256((root / seat["wire"]).read_bytes()).hexdigest()
        if timed_commands is not None:
            capture_origin = receipt["action_origin_capture_ms"]
            report["fixed_input_send_offsets_ms"] = [r["capture_ms"] - capture_origin - r["scheduled_ms"]
                                                      for r in timed_commands]
        reports.append(report)
    return {"status": "passed" if all(r["status"] == "passed" for r in reports) else "failed",
            "mode": receipt["mode"], "profile": profile, "finish_tick": receipt["finish_tick"], "seats": reports,
            "native_rendering": {"status": "uncovered", "reason": "capture includes wire but no native render frames"}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("receipt", type=Path)
    parser.add_argument("--plan", type=Path)
    parser.add_argument("--profile", choices=("local", "public_ce"), default="local")
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    try:
        report = audit(args.receipt, args.plan, args.profile)
    except (OSError, ValueError, KeyError, TypeError, struct.error) as error:
        report = {"status": "input_error", "error": str(error)}
    with args.output.open("x", encoding="utf-8") as output:
        json.dump(report, output, indent=2, allow_nan=False)
        output.write("\n")
    return {"passed": 0, "failed": 1, "input_error": 2}[report["status"]]


if __name__ == "__main__":
    sys.exit(main())

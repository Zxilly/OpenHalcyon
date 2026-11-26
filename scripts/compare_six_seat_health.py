"""Build independent HP and death ledgers from the six observer sockets."""
import argparse
import hashlib
import json
from pathlib import Path
import struct

from audit_six_seat_observers import Opcode, capture_path, read_frames


ENTITY_SPAWN = 0x03F2
FIRE_HOMING, FIRE_POINT, FIRE_VECTOR, DETONATE = range(0x040D, 0x0411)
MODIFY_ATTRIBUTE = 0x041C
ACTOR_UNDEAD, ACTOR_DEATH, ACTOR_DEAD, ACTOR_RESPAWN = range(0x042F, 0x0433)
HP, ALTERNATE_HP, BARRIER, FORTIFIED_HP = 0, 1, 4, 5
LANE_MINION_SKIN = 0xEB39CE55
TOWER_TEMPLATES = {300, 301, 339, 340, 341, 369, 370, 371, 372}
UNKNOWN_SOURCE_IDS = {0, 0xFFFFFFFF}


class Health:
    def __init__(self):
        self.hp = None
        self.maximum = None
        self.layers = None
        self.shields = dict.fromkeys((BARRIER, FORTIFIED_HP))

    def clamp(self, hp):
        return max(0.0, min(hp, self.maximum)) if self.maximum is not None else max(0.0, hp)

    def set_layers(self, layers):
        self.layers = list(layers)
        base, bonus, percentage = layers
        self.maximum = (base + bonus) * (1 + percentage)

    def spawn(self, hp, layers, barrier, fortified):
        self.set_layers(layers)
        self.hp = hp
        self.shields = {BARRIER: barrier, FORTIFIED_HP: fortified}

    def resource(self, index, amount, set_mode):
        previous = self.hp if index == HP else self.shields.get(index)
        value = amount if set_mode else (previous + amount if previous is not None else None)
        if index == HP:
            self.hp = self.clamp(value) if value is not None else None
        elif index in self.shields:
            self.shields[index] = value

    def impact(self, amount):
        if self.hp is None:
            return
        if amount < 0 and any(value is None or value > 0 for value in self.shields.values()):
            self.hp = None
        else:
            self.hp = self.clamp(self.hp + amount)


def source_label(actor, roles, entities):
    if actor in roles:
        return {"kind": "hero", **roles[actor]}
    if actor in UNKNOWN_SOURCE_IDS:
        return {"kind": "no_actor_bound"}
    entity = entities.get(actor)
    if entity is None:
        return {"kind": "undeclared_in_six_streams_before_event"}
    kind = ("tower" if entity["template"] in TOWER_TEMPLATES else
            "lane_minion" if entity["skin"] == LANE_MINION_SKIN else "other_entity")
    return {"kind": kind, **entity}


def entity_declarations(streams):
    declarations = {}
    for observer, frames in streams.items():
        for frame in frames:
            if frame.opcode != ENTITY_SPAWN:
                continue
            template, skin, actor = frame.unpack(">III", (122, 126))
            declarations.setdefault(actor, []).append({
                "observer": observer, "sequence": frame.sequence, "receive_ms": frame.capture_ms,
                "template": template, "skin": skin, "team": frame.body[121],
                "lane": frame.body[120],
            })
    return declarations


def inspect_stream(frames, roles, origin, observer, declarations):
    health = {actor: Health() for actor in roles}
    hero_events = {role["plan_seat"]: [] for role in roles.values()}
    projectile_events = []
    passed = []
    terminal = []
    slots = {}

    def label(actor, frame):
        rows = declarations.get(actor, [])
        own = [row for row in rows if row["observer"] == observer and row["sequence"] <= frame.sequence]
        seen = [row for row in rows if row["observer"] != observer
                and row["receive_ms"] <= frame.capture_ms]
        if actor in roles or not (own or seen):
            return source_label(actor, roles, {})
        declaration = own[-1] if own else max(seen, key=lambda row: row["receive_ms"])
        return source_label(actor, roles, {actor: declaration})

    for frame in frames:
        body, op = frame.body, frame.opcode
        stamp = {"sequence": frame.sequence, "at_ms": frame.capture_ms - origin}
        if op == ENTITY_SPAWN:
            _, _, actor = frame.unpack(">III", (122, 126))
            slots[body[116]] = actor
            continue
        if op in (FIRE_HOMING, FIRE_POINT, FIRE_VECTOR, DETONATE):
            projectile, = struct.unpack_from(">I", body)
            row = {"opcode": op, "projectile": projectile, "body": body.hex(), **stamp}
            if op == FIRE_HOMING:
                _, profile, speed, operand, caster, repeated, target = frame.unpack(">IIfHBBB", (17, 22))
                row.update(profile=profile, speed=speed, operand=operand,
                           slots=[caster, repeated, target], source_actor=slots.get(caster),
                           target_actor=slots.get(target))
            projectile_events.append(row)
            continue
        if op == Opcode.TEAM_SURRENDER_BOARD and len(body) > 149 and body[149] == 2:
            passed.append(stamp)
        if op == Opcode.END_MATCH:
            _, reason = frame.unpack(">IB", (5, 6, 9))
            if reason != 8:
                terminal.append(stamp)
        if op == Opcode.HERO_SPAWN:
            _, _, actor, _ = frame.unpack(">IIII", (746, 750))
            slots[body[745]] = actor
        elif op in (Opcode.MODIFY_RESOURCE, MODIFY_ATTRIBUTE, Opcode.HEALTH_IMPACT,
                    ACTOR_DEATH, ACTOR_UNDEAD, ACTOR_DEAD, ACTOR_RESPAWN):
            actor, = struct.unpack_from(">I", body)
        elif op == Opcode.PLAY_TARGET_ABILITY:
            source, actor, selector = frame.unpack(">IIB", (9, 14))
        else:
            continue
        if actor not in roles:
            continue
        state = health[actor]
        before = state.hp
        if op == Opcode.HERO_SPAWN:
            hp, base, bonus, multiplier, alternate = struct.unpack_from(">fffff", body, 42)
            barrier, _, fortified = struct.unpack_from(">fff", body, 338)
            state.spawn(hp, (base, bonus, multiplier), barrier, fortified)
            event = {"kind": "spawn_snapshot", "alternate_hp": alternate,
                     "life_state": struct.unpack_from(">I", body, 330)[0]}
        elif op == Opcode.MODIFY_RESOURCE:
            _, amount, index, mode, _, _ = frame.unpack(">IfBBBB", (12, 14))
            if index not in (HP, ALTERNATE_HP, BARRIER, FORTIFIED_HP):
                continue
            state.resource(index, amount, mode)
            event = {"kind": "resource", "index": index, "operand": amount, "set_mode": mode}
        elif op == MODIFY_ATTRIBUTE:
            _, source, amount, index, layer, mode = frame.unpack(">IIfBBB", (15, 22))
            if index != HP or layer > 2:
                continue
            if state.layers is not None:
                layers = state.layers.copy()
                layers[layer] = amount if mode else layers[layer] + amount
                state.set_layers(layers)
            event = {"kind": "maximum_hp_attribute", "layer": layer, "operand": amount,
                     "source_actor": source, "set_mode": mode}
        elif op == Opcode.HEALTH_IMPACT:
            _, source, amount, presentation, school, flags = frame.unpack(">IIfHBB", (16, 22))
            state.impact(amount)
            event = {"kind": "impact", "operand": amount, "source_actor": source,
                     "source": label(source, frame), "presentation": presentation,
                     "school": school, "flags": flags}
        elif op == Opcode.PLAY_TARGET_ABILITY:
            event = {"kind": "targeted_release", "source_actor": source,
                     "source": label(source, frame), "selector": selector}
        elif op == ACTOR_DEATH:
            _, source = frame.unpack(">II", (8, 14))
            state.hp = 0.0
            event = {"kind": "death", "source_actor": source, "source": label(source, frame)}
        else:
            if op in (ACTOR_UNDEAD, ACTOR_RESPAWN):
                state.hp = None
            event = {"kind": {ACTOR_UNDEAD: "undead", ACTOR_DEAD: "dead",
                             ACTOR_RESPAWN: "respawn"}[op]}
        hero_events[roles[actor]["plan_seat"]].append({
            **stamp, **event, "hp_before": before, "hp_after": state.hp,
            "maximum_hp": state.maximum, "barrier": state.shields[BARRIER],
            "fortified_hp": state.shields[FORTIFIED_HP],
        })
    return dict(observer=observer, hero_events=hero_events, projectile_events=projectile_events,
                passed_surrender=passed, terminal=terminal)


def summarize(observers, roles):
    summaries = []
    for role in sorted(roles.values(), key=lambda role: role["plan_seat"]):
        index = role["plan_seat"]
        own = observers[index]["hero_events"][index]
        impacts = [event for event in own if event["kind"] == "impact" and event["operand"] < 0]
        initial = next((event for event in own if event["kind"] == "spawn_snapshot"), None)
        deaths = [{"observer": observer["observer"], **event}
                  for observer in observers for event in observer["hero_events"][index]
                  if event["kind"] == "death"]
        damage = {}
        for event in impacts:
            source_kind = event["source"]["kind"]
            if source_kind not in damage:
                damage[source_kind] = dict(count=0, total=0.0, first=event)
            damage[source_kind]["count"] += 1
            damage[source_kind]["total"] -= event["operand"]
        hp_gains = [event for event in own if event.get("operand", 0) > 0
                    and (event["kind"] == "impact" or
                         (event["kind"] == "resource" and event["index"] == HP and not event["set_mode"]))]
        summaries.append(dict(
            **role, first_spawn=initial, damage=damage, death_witnesses=deaths,
            positive_hp_delta_count=len(hp_gains),
            positive_hp_delta_sum=sum(event["operand"] for event in hp_gains),
            last_projected_hp=own[-1]["hp_after"] if own else None,
        ))
    return summaries


def read_capture(root, plan, plan_hash):
    root = root.resolve()
    receipt = json.loads((root / "receipt.json").read_text(encoding="utf-8-sig"))
    if receipt["plan_sha256"] != plan_hash:
        raise ValueError(f"capture {root} uses a different plan")
    seats = receipt["seats"]
    if ({seat["plan_seat"] for seat in seats} != set(range(6)) or len(seats) != 6
            or len({seat["actor"] for seat in seats}) != 6):
        raise ValueError(f"capture {root} has incomplete observer bindings")
    roles = {}
    streams = {}
    for seat in seats:
        index = seat["plan_seat"]
        if "team" in plan[index] and plan[index]["team"] != seat["team"]:
            raise ValueError(f"capture {root} disagrees with the plan's team assignment")
        roles[seat["actor"]] = {"plan_seat": index, "hero": plan[index]["hero"], "team": seat["team"]}
        timing = seat.get("game_down_ms") or seat["game_up"].replace(".up.json", ".down-ms.json")
        streams[index] = read_frames(root, seat["wire"], timing)
    origin = receipt["action_origin_capture_ms"]
    declarations = entity_declarations(streams)
    observers = [inspect_stream(frames, roles, origin, index, declarations)
                 for index, frames in sorted(streams.items())]
    for observer in observers:
        index = observer["observer"]
        seat = next(seat for seat in seats if seat["plan_seat"] == index)
        commands = json.loads(capture_path(root, seat["game_up"]).read_text(encoding="utf-8-sig"))
        observer["scheduled_commands"] = [
            {"at_ms": row["capture_ms"] - origin, "scheduled_ms": row["scheduled_ms"],
             "opcode": row["opcode"], "body": row["body_hex"]}
            for row in commands if row["scheduled_ms"] is not None
        ]
    return {"directory": str(root), "room": receipt["room"], "roles": roles,
            "finish": receipt["finish_reason"], "observers": observers,
            "heroes": summarize(observers, roles)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("captures", type=Path, nargs="+")
    args = parser.parse_args()
    plan_bytes = args.plan.read_bytes()
    plan = json.loads(plan_bytes)["seats"]
    if len(plan) != 6:
        raise ValueError("expected a six-seat plan")
    plan_hash = hashlib.sha256(plan_bytes).hexdigest()
    result = {
        "version": 1, "plan_sha256": plan_hash,
        "clock": "Host receive times and send completion times relative to the action epoch.",
        "coverage": "HP is projected per socket from received frames. Missing frames cannot rule out world events.",
        "projectiles": "Projectile ID and raw payload witness fire/detonate. IDs do not appear in health impacts.",
        "captures": [read_capture(root, plan, plan_hash) for root in args.captures],
    }
    with args.output.open("x", encoding="utf-8") as stream:
        json.dump(result, stream, indent=2, allow_nan=False)
        stream.write("\n")


if __name__ == "__main__":
    main()

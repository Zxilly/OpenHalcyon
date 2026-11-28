"""Project Pure Blitz non-hero visibility independently for each observer socket."""
from collections import Counter, defaultdict
import struct

from audit_six_seat_observers import Opcode
from compare_six_seat_health import ACTOR_DEAD, ACTOR_DEATH

LANE = {287, 288, 289}
TOWERS = {300, 301}
CAMPS = {303, 304, 308, 311, 313}
SHOPS = {315, 316}


def entity_group(template):
    for label, templates in (("lane", LANE), ("tower", TOWERS), ("camp", CAMPS), ("shop", SHOPS)):
        if template in templates:
            return label
    return None


def observer(cap, seat):
    wire_team = cap.seats[seat]["team"] + 1
    origin = cap.receipt["action_origin_capture_ms"]
    entities, identities = {}, {}
    counts = defaultdict(Counter)
    for frame in cap.streams[seat]:
        op, body = frame.opcode, frame.body
        stamp = {"ms": frame.capture_ms - origin, "seq": frame.sequence}
        if op == Opcode.ENTITY_SPAWN:
            template, _, actor = struct.unpack_from(">III", body)
            group = entity_group(template)
            if group is None:
                continue
            team = body[121]
            x, _, z = struct.unpack_from(">fff", body, 12)
            if group == "lane":
                role = cap.roles.get(actor, f"unmapped/{actor}")
            elif group == "camp":
                role = f"{group}/{template}/{team}/{x:.2f}/{z:.2f}"
            elif group == "tower":
                role = f"{group}/{team}/{body[116]}"
            else:
                role = "center-shop"
            identities[actor] = role
            entity = entities.setdefault(role, {"actor": actor, "template": template, "team": team,
                                                 "group": group, "events": [], "wire_rows": []})
            required, mask = body[88 + wire_team], body[96 + wire_team]
            # Native pristine declarations can contain uninitialized required bytes.
            canonical = all(0 < v <= 15 for v in body[88:96])
            state = ("visible" if mask & required == required else "hidden") if canonical else "pending"
            event = {"kind": "declare", "required": required, "mask": mask, "state": state}
        elif op == Opcode.MODIFY_VISIBILITY:
            actor, row, required, mask, aux = frame.unpack(">IBBBB", (8, 14))
            if actor not in identities:
                continue
            entity = entities[identities[actor]]
            counts[entity["group"]][row] += 1
            entity["wire_rows"].append({**stamp, "row": row, "required": required,
                                        "mask": mask, "aux": aux})
            if row != wire_team:
                continue
            ended = entity["events"][-1]["state"] == "ended"
            event = {"kind": "row", "required": required, "mask": mask, "aux": aux,
                     "state": "ended" if ended else "visible" if mask & required == required else "hidden"}
        elif op in (ACTOR_DEATH, ACTOR_DEAD, Opcode.DESTROY_ENTITY):
            actor, = struct.unpack_from(">I", body)
            if actor not in identities:
                continue
            entity = entities[identities[actor]]
            event = {"kind": {ACTOR_DEATH: "death", ACTOR_DEAD: "dead",
                              Opcode.DESTROY_ENTITY: "destroy"}[op], "state": "ended"}
        else:
            continue
        entity["events"].append({**stamp, **event})
    return entities, counts


def visibility_changes(events):
    changes = []
    for event in events:
        state = event["state"]
        if state == "pending":
            continue
        if not changes or state != changes[-1]["state"]:
            changes.append(event)
    return changes


def sight_mismatches(left, right, end_ms):
    """Intervals where the sockets disagree on whether the living actor is visible."""
    edges = defaultdict(dict)
    for side, changes in enumerate((left, right)):
        for event in changes:
            state = event["state"]
            edges[event["ms"]][side] = None if state == "pending" else state == "visible"
    edges[0]
    edges[end_ms]
    seen = [False, False]
    intervals = []
    times = sorted(t for t in edges if t <= end_ms)
    for start, stop in zip(times, times[1:]):
        for side, visible in edges[start].items():
            seen[side] = visible
        if stop > 0 and start >= 0 and None not in seen and seen[0] != seen[1]:
            intervals.append({"from_ms": start, "to_ms": stop,
                              "visible_on": "reference" if seen[0] else "candidate"})
    return intervals


def compare_observers(reference, candidate, seat):
    a, a_counts = observer(reference, seat)
    b, b_counts = observer(candidate, seat)
    end_ms = min(cap.streams[seat][-1].capture_ms - cap.receipt["action_origin_capture_ms"]
                 for cap in (reference, candidate))
    roles = {}
    different = []
    for role in sorted(a.keys() | b.keys()):
        left = visibility_changes(a.get(role, {}).get("events", []))
        right = visibility_changes(b.get(role, {}).get("events", []))
        same = [e["state"] for e in left] == [e["state"] for e in right]
        if not same:
            different.append(role)
        roles[role] = {"reference": a.get(role), "candidate": b.get(role), "same_state_order": same,
                       "sight_mismatch_intervals": sight_mismatches(a.get(role, {}).get("events", []),
                                                                  b.get(role, {}).get("events", []), end_ms),
                       "state_time_deltas_ms": [y["ms"] - x["ms"] for x, y in zip(left, right)] if same else None}
    return {"compared_until_ms": end_ms, "wire_team": reference.seats[seat]["team"] + 1, "different_state_order": different,
            "rows_by_group_and_wire_team": [a_counts, b_counts], "entities": roles}

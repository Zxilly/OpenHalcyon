"""Adapters for local normalized, ordered VGR and World trace exports."""
from __future__ import annotations

import json
import math
from pathlib import Path
import struct

HERO_BODY_SIZES = {746, 750}
SPAWN_ACTOR_OFFSET = 8
HERO_POSITION_OFFSET = 18
VISIBLE_POSITIONS = {
    "0x03FA": (8, {20, 22}),
    "0x03FB": (4, {17, 22}),
    "0x0409": (4, {17, 22}),
    "0x042E": (4, {12, 14}),
}
LIFE_BOUNDARIES = {"0x040B", "0x0409", "0x0430", "0x0431", "0x0432"}


def json_lines(directory, file):
    with (directory / Path(file)).open(encoding="utf-8-sig") as handle:
        for line, text in enumerate(handle, start=1):
            try:
                row = json.loads(text)
            except ValueError as error:
                raise ValueError(f"{file}:{line}: {error}") from error
            if not isinstance(row, dict):
                raise ValueError(f"{file}:{line}: expected an object")
            yield row


def recorded_seconds(row):
    value = row["seconds"]
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value):
        raise ValueError("recorded time must be numeric and finite")
    return value


def event_record(base, rule, target):
    if rule is None:
        return {**base, "kind": "unknown", "unknown_reason": "visible event has no declared semantic rule"}
    if "expected_target_ids" in rule and str(target) not in set(map(str, rule["expected_target_ids"])):
        return {**base, "kind": rule["kind"], "variant": rule.get("variant"), "target": target,
                "unknown_reason": "event target form differs from the declared rule"}
    if rule.get("target_required") and target is None:
        return {**base, "kind": rule["kind"], "variant": rule.get("variant"),
                "unknown_reason": "event target unavailable in export"}
    return {**base, "kind": rule["kind"], "variant": rule.get("variant"),
            "target": target if rule.get("target_required") else None}


def ordered_vgr(config, directory):
    if config["position_provenance"] != "observed":
        raise ValueError("ordered VGR positions must have observed provenance")
    rows = list(json_lines(directory, config["file"]))
    starts = [recorded_seconds(row) for row in rows if row["opcode"] == "0x03EF"]
    if len(starts) != 1:
        raise ValueError("ordered VGR export needs exactly one StartMatch clock marker")
    origin, = starts
    subject = str(config["subject"])
    epoch = 0
    declared = False
    alive = None
    registered_actors = set()
    checkpoints = {}
    expected_actors = config["actors"]
    for row in rows:
        sequence = row["sequence"]
        opcode = row["opcode"]
        body = bytes.fromhex(row["body_hex"])
        time = recorded_seconds(row) - origin
        checkpoint = checkpoints.setdefault(row["chunk"], row["time_bits"]) == row["time_bits"]
        if opcode in ("0x03F2", "0x03F3") and len(body) >= SPAWN_ACTOR_OFFSET + 4:
            template, _, actor = struct.unpack_from(">III", body)
            widths = HERO_BODY_SIZES if opcode == "0x03F3" else {122, 126}
            if len(body) in widths and str(actor) in expected_actors:
                expected = expected_actors[str(actor)]
                team = int.from_bytes(body[12:16], "big") if opcode == "0x03F3" else body[121]
                if template != expected["template"] or ("wire_team" in expected and team != expected["wire_team"]):
                    raise ValueError(f"wire actor {actor} conflicts with its declared template or team at sequence {sequence}")
                registered_actors.add(str(actor))
            if str(actor) == subject and opcode == "0x03F3" and len(body) in HERO_BODY_SIZES:
                declared = True
                death_state = int.from_bytes(body[330:334], "big")
                alive = death_state == 0 if death_state in (0, 1, 2) else None
                x, _, z = struct.unpack_from(">fff", body, HERO_POSITION_OFFSET)
                yield {"actor": subject, "seconds": time, "sequence": sequence,
                       "kind": "position", "xz": [x, z], "segment": epoch, "alive": alive}
            continue
        actor = str(int.from_bytes(body[:4], "big")) if len(body) >= 4 else None
        if opcode == "0x040B" and not checkpoint:
            registered_actors.discard(actor)
        if actor != subject or not declared:
            continue
        if opcode in LIFE_BOUNDARIES and not checkpoint:
            epoch += 1
            if opcode in ("0x0430", "0x0431"):
                alive = False
            if opcode == "0x0432":
                alive = True
            if opcode == "0x040B":
                declared = False
        base = {"actor": subject, "seconds": time, "sequence": sequence}
        if opcode in VISIBLE_POSITIONS:
            offset, sizes = VISIBLE_POSITIONS[opcode]
            if len(body) not in sizes:
                yield {**base, "kind": "unknown", "unknown_reason": f"invalid position body for {opcode}"}
                continue
            if opcode == "0x042E":
                x, z = struct.unpack_from(">ff", body, offset)
            else:
                x, _, z = struct.unpack_from(">fff", body, offset)
            yield {**base, "kind": "position", "xz": [x, z], "segment": epoch, "alive": alive}
        if checkpoint or opcode not in ("0x0415", "0x0416"):
            continue
        selector_offset = 8 if opcode == "0x0415" else 16
        if len(body) <= selector_offset:
            yield {**base, "kind": "unknown", "unknown_reason": f"truncated ability body for {opcode}"}
            continue
        rule = config["event_rules"].get(f"{opcode}/{body[selector_offset]}")
        target = str(int.from_bytes(body[4:8], "big")) if opcode == "0x0415" else None
        item = event_record(base, rule, target)
        if rule and rule.get("target_required") and target in expected_actors and target not in registered_actors:
            item["unknown_reason"] = "declared target role has no active visible registration"
        yield item
    if not any(row["opcode"] == "0x03F3"
               and len(body := bytes.fromhex(row["body_hex"])) in HERO_BODY_SIZES
               and str(int.from_bytes(body[8:12], "big")) == subject for row in rows):
        raise ValueError(f"ordered VGR has no complete HeroSpawn for subject {subject}")


def tick_rate(config):
    rate = config["ticks_per_second"]
    if isinstance(rate, bool) or not isinstance(rate, (int, float)) or not math.isfinite(rate) or rate <= 0:
        raise ValueError("ticks_per_second must be positive and finite")
    return rate


def world_trace(config, directory):
    if config["position_provenance"] != "free_prediction":
        raise ValueError("World traces must have free_prediction provenance")
    subject = str(config["subject"])
    rate = tick_rate(config)
    for sequence, row in enumerate(json_lines(directory, config["positions"])):
        yield {"kind": "position", "sequence": sequence, "seconds": row["tick"] / rate,
               "actor": subject, "xz": row["self_xz"],
               "segment": row.get("epoch", row.get("position_epoch")), "alive": row.get("alive")}
    for sequence, row in enumerate(json_lines(directory, config["events"])):
        # Damage streams are out of scope unless explicitly mapped. Basic/cast
        # outputs always require a declared rule or produce an unknown.
        event = row["event"]
        rule = config["event_rules"].get(event)
        if rule is None and event != "attack" and not event.startswith("cast_"):
            continue
        actor = str(row.get("local_source_actor", row.get("source_actor", subject)))
        if actor != subject:
            raise ValueError(f"World trace source actor conflicts with declared subject at combat row {sequence}")
        base = {"actor": actor, "sequence": sequence, "seconds": row["tick"] / rate}
        target_field = rule.get("target_field") if rule else None
        target = row.get(target_field) if target_field else None
        if target is None and rule and "fallback_target_field" in rule:
            target = row.get(rule["fallback_target_field"])
        yield event_record(base, rule, target)


def read_stream(config, directory):
    adapter = config.get("format", "normalized")
    if adapter == "ordered_vgr":
        yield from ordered_vgr(config, directory)
    elif adapter == "world_trace":
        yield from world_trace(config, directory)
    elif adapter == "normalized":
        origin = config["clock_origin_seconds"]
        if isinstance(origin, bool) or not isinstance(origin, (int, float)) or not math.isfinite(origin):
            raise ValueError("clock_origin_seconds must be numeric and finite")
        for row in json_lines(directory, config["file"]):
            yield {**row, "seconds": recorded_seconds(row) - origin}
    else:
        raise ValueError(f"unsupported input format {adapter}")

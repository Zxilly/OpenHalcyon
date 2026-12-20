"""Global field shapes in ordered public S->C gameplay records.

Offsets are in the decrypted body, after the opcode. Prefer the typed layouts
in crates/protocol/src/packets over historical catalog labels. This measures
observations, not validity: e.g. a replay can start midway through a buff.
Never emit actor/instance IDs, coordinates, times, names, or opaque payloads.
"""

from collections import Counter, defaultdict
from dataclasses import dataclass, field
import math
import struct
from typing import Iterable

from protocol_inventory import ITEM_CAPACITY, ITEM_COUNT, Inventory, slots


# Widths below exclude optional transport alignment. A zero suffix has the
# same shape as no suffix. The outer parity report compares sizes separately.
# Intentionally omit identity-only and connection negotiation packets.
_LAYOUTS = {
    0x0000: (4, "Clock finiteness"),
    0x03E9: (
        101,
        "Local actor presence, state, team sizes, reserved bytes, difficulty category and team",
    ),
    0x03EA: (4, "AFK actor presence"),
    0x03EB: (4, "Deserter actor presence"),
    0x03EC: (4, "Reconnect actor presence"),
    0x03ED: (72, "Seat range and actor presence only"),
    0x03EE: (216, "Team, party, bot and human flags only"),
    0x03EF: (0, "Start marker padding"),
    0x03F0: (0, "Prep marker padding"),
    0x03F1: (5, "Winning team word and end reason byte"),
    0x03F2: (
        122,
        "Transform, health, stats, visibility arrays, owner, slot range, life, lane and team",
    ),
    0x03F3: (
        746,
        "Team, flags, transform, health, death, inventory and talent counts, active, control, visibility and slot",
    ),
    0x03F8: (9, "Move slot range and finite XZ"),
    0x03F9: (14, "Authoritative slot range, vector and mode"),
    0x03FA: (20, "Face reference relation and vector"),
    0x03FB: (17, "Stop vector and flag"),
    0x0401: (16, "Facing vector"),
    0x0402: (16, "Bounce height, duration and enable word"),
    0x0403: (21, "Forced speed category, destination and mode"),
    0x0406: (32, "Orbit center relation, parameter presence and position"),
    0x0407: (16, "Orbit cancel position"),
    0x0409: (17, "Teleport vector and flag"),
    0x040B: (4, "Destroy after declaration"),
    0x040D: (17, "Tracked projectile profile, definition, scalar and slot relations"),
    0x040E: (
        28,
        "Point projectile profile, definition, vector, scalar and slot relations",
    ),
    0x040F: (
        44,
        "Directed projectile profile, definition, vectors, scalars and slot relations",
    ),
    0x0410: (17, "Detonation vector, flag and prior shot"),
    0x0411: (5, "Request target presence and selector sentinel"),
    0x0412: (13, "Point request vector and selector sentinel"),
    0x0414: (2, "Cancel request slot sentinel and flag"),
    0x0415: (9, "Target relation and selector sentinel"),
    0x0416: (17, "Point play vector and selector sentinel"),
    0x0419: (24, "PFX key, actor presence, position and yaw category"),
    0x041A: (13, "Override key shape, replacement equality and flag"),
    0x041B: (8, "Cleared key shape and prior override"),
    0x041C: (15, "Attribute index, layer, mode, source relation and delta category"),
    0x041D: (12, "Resource index, set mode, both flags and delta category"),
    0x041E: (16, "Impact word, type, flag, sign and source relation"),
    0x041F: (8, "Mode variable key and integer discriminator"),
    0x0420: (29, "Zone references, scalar presence and flag"),
    0x0421: (25, "Zone anchor relation, parameter presence and flag"),
    0x0422: (24, "Barrier owner, endpoint validity and degeneracy"),
    0x0423: (4, "Zone removal after creation"),
    0x0424: (5, "Basic target request sentinel and flag"),
    0x0425: (4, "Basic target lock or clear"),
    0x0428: (13, "Cooldown key shape, time category and mode"),
    0x0429: (13, "Charge key shape, operand category and mode"),
    0x042B: (8, "Viewer index, state and both visibility masks"),
    0x042C: (6, "Camp index and visibility state"),
    0x042E: (12, "Correction vector finiteness"),
    0x042F: (4, "Undead actor presence"),
    0x0430: (8, "Killer relation and death state"),
    0x0431: (4, "Dead marker after death"),
    0x0432: (16, "Respawn position and prior death state"),
    0x0433: (8, "Respawn duration category and prior death"),
    0x0434: (8, "Level increment word"),
    0x0435: (24, "Announcement key, recipient, subject and argument sentinels"),
    0x0436: (1, "Upgrade request slot range"),
    0x0438: (6, "Inventory slot bounds and equality"),
    0x0439: (8, "Buy item operand shape"),
    0x043A: (8, "Granted ability operand shape"),
    0x043C: (10, "Cancel reference kind, inventory state and two independent flags"),
    0x043D: (12, "Item operand, stack sentinel and prior grant"),
    0x043E: (16, "Buff definition, owner relation, half duration, instance reuse"),
    0x043F: (34, "Extended buff prefix, stack category and four extra word sentinels"),
    0x0440: (10, "Flyout text selector and parameter sentinel"),
    0x0441: (12, "Buff duration category and prior application"),
    0x0443: (12, "Stack count category and prior application"),
    0x0445: (8, "Buff cancel after application"),
    0x0446: (8, "Buff timeout after application"),
    0x0447: (12, "Stack decrement category and prior application"),
    0x0448: (4, "Self activation instance sentinel"),
    0x0449: (8, "Targeted activation argument sentinels"),
    0x044A: (16, "Point activation vector and argument sentinel"),
    0x044B: (10, "Consume flags and prior grant"),
    0x044C: (21, "Activation mode, target relation, coordinate usage and prior grant"),
    0x044D: (8, "Sell after grant"),
    0x044E: (22, "Ping selector, qualifier, target relation and vector"),
    0x044F: (17, "Quick message selector, target relation and parameter sentinels"),
    0x0451: (4, "World clock finiteness"),
    0x0452: (0, "Crystal shattered marker padding"),
    0x0453: (32, "Catalog key termination only"),
    0x0454: (68, "Draft team size"),
    0x0456: (1, "Reroll flag"),
    0x0458: (6, "Draft refresh reserved bytes"),
    0x0459: (
        2584,
        "Roster controls, teams, seat ranges, row reserves and trailer only",
    ),
    0x045A: (
        2584,
        "ARAL roster controls, teams, seat ranges, row reserves and trailer only",
    ),
    0x045C: (96, "Complete readiness rows: reference sentinel, gate and flag"),
    0x045E: (6, "Hero selection flags or skin presence"),
    0x045F: (4, "Skin selection flags"),
    0x0460: (1, "Draft role selector"),
    0x0461: (1, "Draft position selector"),
    0x0462: (1, "Draft build selector"),
    0x0463: (1, "Draft lock flag"),
    0x046B: (1, "Draft ready control"),
    0x046C: (1, "Loading transition state"),
    0x046D: (6, "Scene ready reserved bytes"),
    0x046E: (6, "Snapshot request byte usage"),
    0x046F: (69, "Scene key termination, elapsed time validity and flag"),
    0x0470: (1, "Scene dismiss state"),
    0x0471: (5, "Owner sentinel and readiness flag"),
    0x0473: (151, "Vote actor presence, deadline validity, votes and board state"),
    0x0475: (4, "Pause control word"),
    0x0476: (4, "Playback speed bounds"),
    0x0477: (5, "Seek mode only"),
    0x0478: (9, "Minimap phase and duration category"),
    0x0479: (66, "Disconnect reason only"),
    0x0480: (82, "Reroll limit relation, reserved bytes, override and lock flags"),
    0x0481: (6, "Talent selection and level presence"),
    0x0484: (4, "Talent selection byte and three reserved bytes"),
    0x0485: (1, "Requested build path"),
    0x0488: (5, "Recommended build path"),
    0x048A: (22, "Cooldown key, scalar categories, charge counts, type and flags"),
    0x048C: (
        8,
        "Tower aggro slot sentinels, constant range, target flag and reserved byte",
    ),
    0x048D: (
        1612,
        "Player presence, team, flags, build, counter-jungle farm, smurf score, "
        "outgoing impacts versus hero damage and interactions, auxiliary words and team order",
    ),
    0x048F: (0, "Item rejection marker padding"),
}

COVERED: dict[int, str] = {op: text for op, (_, text) in _LAYOUTS.items()}

# Report the fields that can actually be read at the same 46-byte boundary
# on both sides. Player identity prefixes never contribute a field key.
PREVIEW_COVERED: dict[int, str] = {
    **COVERED,
    0x03E9: "Local actor presence, state, team sizes and reserved bytes only",
    0x03ED: "shape only (identity omitted)",
    0x03EE: "shape only (identity omitted)",
    0x03F2: "Declaration, transform, current and maximum health only",
    0x03F3: "Declaration, team, flags, transform and current health only",
    0x0454: "Draft team size only",
    0x0459: "First roster row controls, team and seat range only",
    0x045A: "First ARAL roster row controls, team and seat range only",
    0x045C: "First seven readiness rows: reference sentinel, gate and flag",
    0x046F: "Mode key terminator if visible",
    0x0473: "Deadline validity and first ten voter sentinels only",
    0x0479: "shape only (identity omitted)",
    0x0480: "Reroll limit relation only",
    0x048D: "First eleven player sentinels only",
}

_MAX = 0xFFFFFFFF
_PREVIEW = 46
_FIRST_INSTANCE = 2000
_UINT = struct.Struct(">I")
_U16 = struct.Struct(">H")
_FLOAT = struct.Struct(">f")
_HALF = struct.Struct(">e")
_HERO_DAMAGE = 0x60
_COUNTER_JUNGLE_FARM = 0x240
_SMURF_SCORE = 0x280
_INTERACTIONS_PER_MINUTE_ALIVE = 0x2C0


def _word(b, offset=0):
    return _UINT.unpack_from(b, offset)[0]


def _scalar(value):
    if not math.isfinite(value):
        return "nonfinite"
    return "negative" if value < 0 else "positive" if value > 0 else "zero"


def _number(b, offset):
    return _scalar(_FLOAT.unpack_from(b, offset)[0])


def _vector(b, offset, count=3):
    values = struct.unpack_from(f">{count}f", b, offset)
    if not all(map(math.isfinite, values)):
        return "nonfinite"
    if count == 3:
        return "flat" if values[1] == 0 else "elevated"
    return "finite"


def _ref(value, owner=None):
    if value == _MAX:
        return "none"
    if not value:
        return "zero"
    return "self" if value == owner else "present"


def _count(n):
    return "zero" if not n else "one" if n == 1 else "many"


def _key(n):
    if n == _MAX:
        return "none"
    return "byte" if n <= 255 else "half" if n <= 65535 else "word"


def _slot(n):
    return "slot" if n < 200 else "none" if n == 255 else "out-of-range"


def _word_enum(n):
    # Keep small catalog discriminants, without dumping a possible opaque word.
    return str(n) if n < 256 else _key(n)


def _refs(b, start, stop):
    return "/".join(_ref(_word(b, i)) for i in range(start, stop, 4))


def _reserved(b):
    # Nonzero positions suffice for opaque regions. Never reproduce raw bytes.
    return (
        "clear"
        if not any(b)
        else "set@" + ",".join(str(i) for i, v in enumerate(b) if v)
    )


def _mask(b):
    return "/".join(map(str, b))


@dataclass
class _History:
    actors: set = field(default_factory=set)
    outgoing_damage: set = field(default_factory=set)
    death: dict = field(default_factory=dict)
    zones: dict = field(default_factory=dict)
    shots: dict = field(default_factory=dict)
    overrides: set = field(default_factory=set)
    items: dict = field(default_factory=lambda: defaultdict(Inventory))
    buffs: dict = field(default_factory=dict)


def _spawn(op, b, state):
    actor = _word(b, 8)
    yield "declaration", "repeat" if actor in state.actors else "first"
    state.actors.add(actor)
    state.items.pop(actor, None)
    hero = op == 0x03F3
    pos = 18 if hero else 12
    if hero:
        yield "team/flags16", f"{_word_enum(_word(b, 12))}/{b[16:18].hex()}"
    yield "position", _vector(b, pos)
    yield "forward", _vector(b, pos + 12)
    yield "hp", _number(b, pos + 24)
    if len(b) >= pos + 32:
        yield "max_hp", _number(b, pos + 28)
    if len(b) == _PREVIEW:
        return
    if hero:
        yield "reserved_86", _reserved(b[86:98])
        yield "alt_stat_mask", _word_enum(_word(b, 326))
        yield "life/respawn", f"{_word_enum(_word(b, 330))}/{_number(b, 334)}"
        items = _word(b, ITEM_COUNT)
        yield "inventory", "overflow" if items > ITEM_CAPACITY else _count(items)
        handles = set()
        for item, handle, stack in slots(b):
            yield "item/handle/stack", f"{_ref(item)}/{_ref(handle)}/{_count(stack)}"
            if handle in handles:
                yield "inventory", "duplicate-handle"
            handles.add(handle)
            if handle not in (0, _MAX):
                state.items[actor].grant(item, handle, stack)
        yield "ability_count", _word_enum(_word(b, 593))
        # Only the talent count is little endian in this otherwise BE struct.
        talents = int.from_bytes(b[597:601], "little")
        yield "talent_count", _word_enum(talents)
        yield "talent/level", f"{_ref(_word(b, 697))}/{_count(_word(b, 701))}"
        yield "active", _word_enum(_word(b, 705))
        control = _word(b, 709)
        yield "controller", "human" if control == _MAX else _word_enum(control)
        yield "navigation", _word_enum(_word(b, 737))
        yield "owner", _ref(_word(b, 741), actor)
        yield "slot", _slot(b[745])
        visibility = 713
    else:
        yield "owner", _ref(_word(b, 112), actor)
        yield "slot", _slot(b[116])
        yield "stat_mask/life", _mask(b[117:119])
        yield "lane/team", _mask(b[120:122])
        yield "level", _count(b[119])
        # Includes the legacy reserved regions now typed as bonus stat words.
        for i in range(44, 88, 4):
            yield f"stat_{i}", _number(b, i)
        visibility = 88
    for name in ("required", "mask", "aux"):
        yield "visibility_" + name, _mask(b[visibility : visibility + 8])
        visibility += 8


def _motion(op, b, state):
    if op in (0x03F8, 0x03F9):
        yield "slot", _slot(b[0])
        yield "vector", _vector(b, 1, 2 if op == 0x03F8 else 3)
        if op == 0x03F9:
            yield "authoritative", str(b[13])
    elif op == 0x03FA:
        yield "reference", _ref(_word(b, 4), _word(b))
        yield "vector", _vector(b, 8)
    elif op in (0x03FB, 0x0401, 0x0407, 0x0409):
        yield "vector", _vector(b, 4)
        if op in (0x03FB, 0x0409):
            yield "flag", str(b[16])
    elif op == 0x0402:
        yield "height/duration", f"{_number(b, 4)}/{_number(b, 8)}"
        yield "enabled", _word_enum(_word(b, 12))
    elif op == 0x0403:
        yield "speed/mode", f"{_number(b, 4)}/{b[20]}"
        yield "destination", _vector(b, 8)
    elif op == 0x0406:
        yield "center", _ref(_word(b, 12), _word(b))
        yield "parameter_words", _refs(b, 4, 12) + "/" + _ref(_word(b, 16))
        yield "position", _vector(b, 20)
    elif op == 0x040B:
        actor = _word(b)
        yield "prior_spawn", "seen" if actor in state.actors else "not-seen"
        state.actors.discard(actor)
        state.death.pop(actor, None)
        state.items.pop(actor, None)
    elif op in (0x040D, 0x040E, 0x040F):
        # ProjectileFire<N,S> carries 1, 4 or 8 BE float words before its u16.
        i = {0x040D: 12, 0x040E: 24, 0x040F: 40}[op]
        definition = int.from_bytes(b[i : i + 2], "big")
        yield "definition/profile", f"{definition}/{_word(b, 4):08X}"
        yield "scalar", _number(b, i - 4)
        if op != 0x040D:
            yield "position", _vector(b, 8)
        if op == 0x040F:
            yield "direction", _vector(b, 20)
            yield "auxiliary", _number(b, 32)
        owner, source = b[i + 2 : i + 4]
        same = "same" if owner == source else "different"
        yield "owner/source", f"{_slot(owner)}/{_slot(source)}/{same}"
        if op == 0x040D:
            target = b[16]
            yield "target", "source" if target == source else _slot(target)
        state.shots[_word(b)] = f"{op:04X}"
    elif op == 0x0410:
        yield "prior_fire", state.shots.pop(_word(b), "not-seen")
        yield "position", _vector(b, 4)
        yield "flag", str(b[16])


def _combat(op, b, state):
    if op in (0x0411, 0x0415):
        offset = 4 if op == 0x0415 else 0
        yield "target", _ref(_word(b, offset), _word(b) if offset else None)
        yield "selector", "none" if b[offset + 4] == 255 else "present"
    elif op in (0x0412, 0x0416):
        offset = 4 if op == 0x0416 else 0
        yield "point", _vector(b, offset)
        yield "selector", "none" if b[offset + 12] == 255 else "present"
    elif op == 0x0414:
        yield "slot", "none" if b[0] == 255 else "present"
        yield "cancel_flag", str(b[1])
    elif op == 0x0419:
        yield "effect_key", f"{_word(b):08X}"
        yield "actor", _ref(_word(b, 4))
        yield "position", _vector(b, 8)
        yield "yaw", _number(b, 20)
    elif op in (0x041A, 0x041B):
        actor, key = struct.unpack_from(">II", b)
        yield "key", _key(key)
        pair = actor, key
        if op == 0x041A:
            replacement = _word(b, 8)
            yield (
                "replacement/flag",
                f"{'same' if replacement == key else _key(replacement)}/{b[12]}",
            )
            state.overrides.add(pair)
        else:
            yield "prior_override", "seen" if pair in state.overrides else "not-seen"
            state.overrides.discard(pair)
    elif op == 0x041C:
        # AttributeChange has a source word, then a float. Its final byte
        # is the set mode. ResourceChange instead has TWO flags after mode.
        yield "attribute/layer/mode", _mask(b[12:15])
        yield "attribute/source", f"{b[12]}/{_ref(_word(b, 4), _word(b))}"
        yield "attribute/mode/value", f"{b[12]}/{b[14]}/{_number(b, 8)}"
    elif op == 0x041D:
        yield "resource/mode/flag_a/flag_b", _mask(b[8:12])
        yield "resource/mode/flags/value", f"{_mask(b[8:12])}/{_number(b, 4)}"
    elif op == 0x041E:
        word, school, flag = struct.unpack_from(">HBB", b, 12)
        source, target, delta = _word(b, 4), _word(b), _number(b, 8)
        if target != source and delta == "negative":
            state.outgoing_damage.add(source)
        yield "word/type/flag", f"{word}/{school}/{flag}"
        yield (
            "word/type/flag/source/delta",
            f"{word}/{school}/{flag}/{_ref(source, target)}/{delta}",
        )
    elif op == 0x041F:
        yield "key/value", f"{_word(b):08X}/{_word_enum(_word(b, 4))}"
    elif op in (0x0420, 0x0421, 0x0422):
        state.zones[_word(b)] = f"{op:04X}"
        yield "source", _ref(_word(b, 4))
        if op == 0x0422:
            yield "endpoints", _vector(b, 8, 4)
            yield "segment", "degenerate" if b[8:16] == b[16:24] else "distinct"
        elif op == 0x0421:
            yield "anchor", _ref(_word(b, 8), _word(b, 4))
            yield "parameters/flag", f"{_refs(b, 12, 24)}/{b[24]}"
        else:
            yield "parameters/flag", f"{_refs(b, 8, 28)}/{b[28]}"
    elif op == 0x0423:
        yield "prior_create", state.zones.pop(_word(b), "not-seen")
    elif op in (0x0424, 0x0425):
        yield "target", _ref(_word(b))
        if op == 0x0424:
            yield "flag", str(b[4])
    elif op in (0x0428, 0x0429, 0x048A):
        yield "key", _key(_word(b, 4))
        if op == 0x048A:
            yield "remaining/config", f"{_number(b, 8)}/{_number(b, 12)}"
            yield "charges/max/type/a/b/c", _mask(b[16:22])
            yield "reserved_type_bits", str(b[18] & 0xFC)
        else:
            operand = _number(b, 8) if op == 0x0428 else _word_enum(_word(b, 8))
            yield "mode/operand", f"{b[12]}/{operand}"
    elif op in (0x042B, 0x042C):
        yield "viewer/state", _mask(b[4:6])
        if op == 0x042B:
            yield "viewer/state/mask_a/mask_b", _mask(b[4:8])
            yield "reserved_bits", _mask([b[4] & 0xF8, *(n & 0xF0 for n in b[5:8])])
    elif op == 0x042E:
        yield "position", _vector(b, 4, 2)
    elif op in (0x042F, 0x0430, 0x0431, 0x0432, 0x0433):
        actor = _word(b)
        yield "prior_life_event", state.death.get(actor, "not-seen")
        if op != 0x0433:
            state.death[actor] = f"{op:04X}"
        if op == 0x042F:
            yield "actor", _ref(actor)
        elif op == 0x0430:
            yield "killer", _ref(_word(b, 4), actor)
        elif op == 0x0432:
            yield "position", _vector(b, 4)
        elif op == 0x0433:
            yield "duration", _number(b, 4)
    elif op == 0x0434:
        yield "level_operand", _word_enum(_word(b, 4))
    elif op == 0x0435:
        yield "key", f"{_word(b, 8):08X}"
        yield "recipient/subject", _refs(b, 0, 8)
        yield "arg/param1/param2", _refs(b, 12, 24)
    elif op == 0x0436:
        yield "slot", "standard" if b[0] < 3 else "other"


def _effects(op, b, state):
    actor = _word(b)
    if op == 0x0438:
        yield (
            "slots",
            "invalid" if max(b[4:6]) >= 10 else "same" if b[4] == b[5] else "distinct",
        )
    elif op in (0x0439, 0x043A):
        yield "operand_width", _key(_word(b, 4))
    elif op == 0x043C:
        # Reference range and the two bytes are independent observations.
        # ARAL includes real item instances with b[8] == 0.
        ref = _word(b, 4)
        if ref == _MAX:
            kind = "none"
        elif ref >= _FIRST_INSTANCE:
            kind = "instance"
            yield "inventory", state.items[actor].status(ref)
        else:
            kind = "selector"
        yield "reference/flag8/flag9", f"{kind}/{b[8]}/{b[9]}"
    elif op == 0x043D:
        # ItemGrantBody, unlike the early metadata table, puts item first.
        item, instance = struct.unpack_from(">II", b, 4)
        yield "item_width", _key(item)
        yield "instance", "stack" if instance == _MAX else _ref(instance)
        if instance not in (0, _MAX):
            yield "prior_grant", state.items[actor].status(instance)
        state.items[actor].grant(item, instance)
    elif op in (0x043E, 0x043F):
        source, bits, instance, definition = struct.unpack_from(">IHIH", b, 4)
        duration = "infinite" if bits == 0xBC00 else _scalar(_HALF.unpack_from(b, 8)[0])
        yield "definition/duration", f"{definition}/{duration}"
        yield "source", _ref(source, actor)
        previous = state.buffs.get((actor, instance))
        yield (
            "instance",
            "new"
            if previous is None
            else "repeat"
            if previous == definition
            else "reused",
        )
        state.buffs[actor, instance] = definition
        if op == 0x043F:
            stack = int.from_bytes(b[16:18], "big")
            yield (
                "definition/stacks/extras",
                f"{definition}/{_count(stack)}/{_refs(b, 18, 34)}",
            )
    elif op == 0x0440:
        yield (
            "selector/parameter",
            f"{int.from_bytes(b[4:6], 'big')}/{_ref(_word(b, 6))}",
        )
    elif op in (0x0441, 0x0443, 0x0445, 0x0446, 0x0447):
        key = actor, _word(b, 4)
        definition = state.buffs.get(key)
        yield (
            "prior_definition",
            str(definition) if definition is not None else "not-seen",
        )
        if op == 0x0441:
            yield "duration", _number(b, 8)
        elif op in (0x0445, 0x0446):
            state.buffs.pop(key, None)
        else:
            yield "count", _count(_word(b, 8))
    elif op in (0x0448, 0x0449):
        yield "arguments", _refs(b, 0, 4 if op == 0x0448 else 8)
    elif op == 0x044A:
        yield "point", _vector(b, 0)
        yield "argument", _ref(_word(b, 12))
    elif op in (0x044B, 0x044C, 0x044D):
        instance = _word(b, 4)
        inventory = state.items[actor]
        yield "inventory", inventory.status(instance)
        if op == 0x044C:
            inventory.activate(b)
            target = _ref(_word(b, 8), actor)
            point = _vector(b, 12, 2)
            if not any(b[12:20]):
                point = "zero"
            yield "mode/target/point", f"{b[20]}/{target}/{point}"
        elif op == 0x044B:
            yield "consume_flags", str(int.from_bytes(b[8:10], "big"))
            inventory.consume(instance)
    elif op == 0x044E:
        yield "selector/qualifier", _mask(b[20:22])
        yield "target", _ref(_word(b, 4), actor)
        yield "point", _vector(b, 8)
    elif op == 0x044F:
        yield "selector/target", f"{b[4]}/{_ref(_word(b, 5), actor)}"
        yield "value/operand", f"{_number(b, 9)}/{_ref(_word(b, 13))}"


def _lobby(op, b, state):
    preview = len(b) == _PREVIEW
    if op in (0x0000, 0x0451):
        yield (
            "clock",
            "finite" if math.isfinite(_FLOAT.unpack_from(b)[0]) else "nonfinite",
        )
    elif op == 0x03E9:
        yield "local_actor", _ref(_word(b))
        yield "state", _word_enum(_word(b, 4))
        yield "team_sizes", _mask(b[16:18])
        yield "reserved_18", _reserved(b[18:32])
        if not preview:
            yield "bot_difficulty", _number(b, 96)
            yield "team", str(b[100])
    elif op in (0x03EA, 0x03EB, 0x03EC):
        yield "actor", _ref(_word(b))
    elif op == 0x03ED and not preview:
        yield "seat", "in-range" if _word(b, 64) < 16 else "other"
        yield "actor", _ref(_word(b, 68))
    elif op == 0x03EE and not preview:
        yield "team/party", _mask(b[210:212])
        yield "bot/alt_bot/human", _mask([b[212], b[213], b[215]])
    elif op == 0x03F1:
        yield "winner", _word_enum(_word(b))
        yield "reason", str(b[4])
    elif op == 0x0453:
        yield "key", "terminated" if 0 in b[:32] else "full"
    elif op == 0x0454:
        yield "team_size", _word_enum(_word(b))
    elif op in (0x0458, 0x046D, 0x046E):
        yield "reserved", _reserved(b[:6])
    elif op in (0x0459, 0x045A):
        # The first row prefix doubles as the two draft timers. Never read
        # display name, guild, club or identity bytes (row offsets 25..141).
        for i in range(16):
            base = i * 161
            if base + 17 > len(b):
                break
            control = b[base + 8 : base + 17]
            yield (
                "occupied/selected/locked",
                _mask([control[0], control[2], control[3]]),
            )
            yield "slot", "in-range" if control[1] < 16 else "other"
            yield "reserved/position/build/party/team", _mask(control[4:])
            if base + 161 <= len(b):
                yield "row_reserved", _reserved(b[base + 141 : base + 161])
        if not preview:
            yield "trailer", _reserved(b[2576:2584])
    elif op == 0x045C:
        for i in range(0, min(96, len(b)) - 5, 6):
            yield "reference/gate/flag", f"{_ref(_word(b, i))}/{b[i + 4]}/{b[i + 5]}"
    elif op == 0x045E and len(b) >= 8:
        yield "skin", _ref(_word(b, 4))
    elif op in (0x045E, 0x045F):
        yield "flags", str(int.from_bytes(b[4:6], "big")) if len(b) >= 6 else "omitted"
    elif op in (0x0456, 0x0460, 0x0461, 0x0462, 0x0463, 0x046B, 0x046C, 0x0470, 0x0485):
        yield "control", str(b[0])
    elif op == 0x046F:
        if 0 in b[:64] or not preview:
            yield "mode", "terminated" if 0 in b[:64] else "full"
        if not preview:
            yield (
                "elapsed",
                "finite"
                if math.isfinite(_FLOAT.unpack_from(b, 64)[0])
                else "nonfinite",
            )
            yield "flag", str(b[68])
    elif op == 0x0471:
        yield "owner/flag", f"{_ref(_word(b))}/{b[4]}"
    elif op == 0x0473:
        yield (
            "deadline",
            "valid" if _number(b, 0) in ("positive", "zero") else "invalid",
        )
        for i in range(4, min(68, len(b)) - 3, 4):
            yield "voter", _ref(_word(b, i))
        if not preview:
            yield "team/phase/count", _mask(b[148:151])
            for i in range(min(16, b[150])):
                yield "voter/vote", f"{_ref(_word(b, 4 + i * 4))}/{b[68 + i]}"
    elif op == 0x0475:
        yield "pause", _word_enum(_word(b))
    elif op == 0x0476:
        yield (
            "speed",
            "in-range" if 0.25 <= _FLOAT.unpack_from(b)[0] <= 4.0 else "invalid",
        )
    elif op == 0x0477:
        yield "seek_mode", str(b[4])
    elif op == 0x0478:
        yield "duration/phase", f"{_number(b, 4)}/{b[8]}"
    elif op == 0x0479 and not preview:
        yield "disconnect_code", str(int.from_bytes(b[64:66], "big"))
    elif op == 0x0480:
        yield "limit", "within" if _word(b, 8) <= _word(b, 4) else "exceeded"
        if not preview:
            yield "reserved", _reserved(b[12:76])
            yield "override/locked", _mask([b[76], b[81]])
    elif op == 0x0481:
        yield "slot/level", f"{b[4]}/{_count(b[5])}"
    elif op == 0x0484:
        yield "selection", str(b[0])
        yield "reserved", _reserved(b[1:4])
    elif op == 0x0488:
        yield "path", str(b[4])
    elif op == 0x048C:
        # TowerAggro requires the 9.0f wire constant, a reserved zero and
        # a 0xFF target iff has_target is zero. Slots themselves are dynamic.
        target = "none" if b[1] == 255 else "present"
        yield "tower", "none" if b[0] == 255 else "present"
        yield "target/has_target", f"{target}/{b[6]}"
        yield "range", "standard" if _word(b, 2) == 0x41100000 else "other"
        yield "reserved", str(b[7])
    elif op == 0x048D:
        for i in range(min(16, len(b) // 4)):
            actor = _word(b, i * _UINT.size)
            player = _ref(actor)
            yield "player", player
            if not preview:
                yield (
                    "player/team/flag/build",
                    f"{player}/{b[64 + i]}/{b[80 + i]}/{b[0x580 + i]}",
                )
                if player != "present":
                    continue
                (farm,) = _U16.unpack_from(b, _COUNTER_JUNGLE_FARM + i * _U16.size)
                smurf = _number(b, _SMURF_SCORE + i * _FLOAT.size)
                yield "counter_jungle/smurf", f"{_count(farm)}/{smurf}"
                # A player can hit only camps or lane units. Keep this
                # comparison independent of the hero damage accumulator.
                sent = "seen" if actor in state.outgoing_damage else "not-seen"
                damage = _number(b, _HERO_DAMAGE + i * _FLOAT.size)
                rate = _number(b, _INTERACTIONS_PER_MINUTE_ALIVE + i * _FLOAT.size)
                yield (
                    "outgoing_impact/hero_damage/interactions",
                    f"{sent}/{damage}/{rate}",
                )
        if not preview:
            yield "auxiliary", _refs(b, 0x590, 0x5DC)
            yield "team_order", _mask(b[0x62C:0x62E])
            yield "ratio_inputs", _refs(b, 0x63C, 0x64C)


def collect(
    events: Iterable[tuple[int, bytes]], *, aral=False
) -> dict[tuple[str, ...], int]:
    """Count comparable named fields for one ordered match. IDs stay local."""
    counts = Counter()
    state = _History()
    for op, body in events:
        if op not in _LAYOUTS:
            continue
        width, _ = _LAYOUTS[op]
        b = body[:_PREVIEW] if aral else body
        # Compare a full local ARAL capture at the same width as the reference.
        # Incomplete fields are never zero-filled, even for a truncated word.
        if len(b) < width and not (aral and len(b) == _PREVIEW):
            continue
        if op == 0x045E and len(b) >= 8:
            width = 8
        if op == 0x045F and len(b) >= 6:
            width = 6
        name = f"{op:04X}"
        if len(b) >= width:
            counts[name, "padding", _reserved(b[width:])] += 1
        if op in (0x03F2, 0x03F3):
            fields = _spawn(op, b, state)
        elif 0x03F8 <= op <= 0x0410:
            fields = _motion(op, b, state)
        elif 0x0411 <= op <= 0x0436 or op == 0x048A:
            fields = _combat(op, b, state)
        elif 0x0438 <= op <= 0x044F:
            fields = _effects(op, b, state)
        else:
            fields = _lobby(op, b, state)
        for key, value in fields:
            counts[name, key, value] += 1
    return dict(counts)

"""Reconcile an ARAL live receiver with the five other deliveries under fog."""

from bisect import bisect_left
from collections import Counter
from dataclasses import dataclass, field
import hashlib
import json
import math
import struct

from protocol_parity import replay
import verify_aral_tower_rewards as towers
import verify_match_outcome as score
import verify_wire_contract as wire


FIRST_ACTOR = 1500
SEATS = range(FIRST_ACTOR, FIRST_ACTOR + score.ARAL_PLAYERS)
SPAWN = struct.Struct(">IIII")
ENTITY = struct.Struct(">I4xI")
IMPACT = struct.Struct(">IIfHBB")
ATTRIBUTE = struct.Struct(">IIIBBB7s")
TRAVEL_LAYER = (18, 1, 0)
NO_ATTRIBUTE_SOURCE = 0xFFFFFFFF
# ARAL 00. The negative f32 encodings of one, two or three sixths.
TRAVEL_LOSSES = {0xBE2AAAAB, 0xBEAAAAAB, 0xBF000000}
PERMANENT = 0xBC00
POINT_TARGET = 0xFFFFFFFF
REVEAL_TEAM = 62
SHORT_REVEAL = 0x3E00
STORM_WARNING = 982
STORM_WARNING_TICKS = 124
STRIKE_DELAY_TICKS = 16
# child template -> permanent child aura, impact on the victim
STORM_STRIKES = {414: (983, 987), 415: (984, 988), 416: (985, 989), 417: (986, 990)}
CRYSTAL_HIT = (10, 1, 0)
CRYSTAL_DOT = (16, 1, 0)
BUFF_EXTENDED_SIZE = 38
# stacks, two unused words, the actor the beam leaves and the primary flag
BUFF_EXTRAS = struct.Struct(">H4I")
CHAIN_DURATION = 0x3666
CHAIN_PRIMARY, CHAIN_SECONDARY = 963, 964
CHAIN_HIT = (0, 1, 0)
REIM, FROSTGUARD, FROST_SLOW = 266, 657, 656
FROST_DURATION = 4 * wire.REPLAY_TICK_HZ
FROST_PERIOD = wire.REPLAY_TICK_HZ // 2
FROST_FIRST = FROST_PERIOD - wire.REPLAY_TICK_HZ // 10
FORTIFIED = struct.Struct(">If3B3s")
FORTIFIED_GAIN = (5, 0, 1)
INARA, INARA_B, INARA_MARK = 440, 1, 1162
RINGO_BURN = 382
HELLFIRE_TICKS = 4 * wire.REPLAY_TICK_HZ
LORELAI, FISH_POOL, FISH_SKIN = 409, 410, 0x2CA2E7EA
SELF_REVEAL, FISH_WARNING, FISH_ACTIVE, DELAYED_KILL = 61, 949, 950, 38
FISH_HIT = (458, 1, 0)
FISH_DELAY_TICKS = 16
FISH_TICKS = 8 * wire.REPLAY_TICK_HZ
FISH_INTERVAL = wire.REPLAY_TICK_HZ // 5
ENTITY_SLOT_OFFSET = 116
CORRECTION = struct.Struct(">Iff")
POINT_CAST = struct.Struct(">IfffB")
WIDTHS = {
    wire.OP_MATCH_SETTINGS: 102,
    wire.OP_SCENE_SETTINGS: 70,
    wire.OP_HERO_SPAWN: 750,
    wire.OP_ENTITY_SPAWN: 126,
    wire.OP_ACTOR_DEATH: 14,
    wire.OP_ACTOR_RESPAWN: 22,
    wire.OP_HEALTH_IMPACT: 22,
    wire.OP_MOD_VIS: 14,
    wire.OP_ITEM_GRANT: 14,
    wire.OP_ITEM_ACTIVATED: 22,
    wire.OP_APPLY_BUFF_COMPACT: 22,
    score.REPORT: score.REPORT_SIZE,
    score.RESULT: 6,
}


@dataclass
class Index:
    viewer: int
    seat_sha256: list[str]


def compact(row, t, target, source, duration, definition):
    when, op, body = row
    if (when != t or op != wire.OP_APPLY_BUFF_COMPACT
            or len(body) != WIDTHS[op] or any(body[wire.BUFF_PREFIX.size:])):
        return False
    actor, caster, seconds, instance, buff = wire.BUFF_PREFIX.unpack_from(body)
    return bool(instance) and (actor, caster, seconds, buff) == (target, source, duration, definition)


def travel_loss(body):
    if len(body) == ATTRIBUTE.size:
        actor, source, bits, stat, layer, mode, padding = ATTRIBUTE.unpack(body)
        if (actor in SEATS and source == NO_ATTRIBUTE_SOURCE and bits in TRAVEL_LOSSES
                and (stat, layer, mode) == TRAVEL_LAYER and not any(padding)):
            return actor


@dataclass(frozen=True)
class FishPool:
    source: int
    armed: int
    end: int
    # Compare the entire launch and activation, including child and instance
    # IDs, before using an interval from different recipients.
    proof: tuple

    def pulse(self, tick):
        # At activation the snap and the first pulse share word 458.
        return self.armed < tick < self.end and (tick - self.armed) % FISH_INTERVAL == 0

    @classmethod
    def read(cls, rows, i, roster):
        # ARAL 04 #12271..12276, #12460. The same child goes from 949
        # to 950. Only hosted streams have exact simulation tick labels.
        t, _, spawn = rows[i]
        template, skin, child, _ = SPAWN.unpack_from(spawn)
        (source,) = score.ACTOR_ID.unpack_from(spawn, score.ENTITY_OWNER_OFFSET)
        if (i < 3 or i + 2 >= len(rows) or (template, skin) != (FISH_POOL, FISH_SKIN)
                or source not in roster or roster[source][0] != LORELAI
                or spawn[score.ENTITY_TEAM_OFFSET] != roster[source][-1]
                or not child or child in SEATS or not 200 <= spawn[ENTITY_SLOT_OFFSET] <= 250):
            return
        cast, correction = rows[i - 3:i - 1]
        if (cast[:2] != (t, wire.OP_PLAY_PT_ABILITY) or len(cast[2]) != 22
                or correction[:2] != (t, wire.OP_MOVE_CORR) or len(correction[2]) != 14):
            return
        actor, x, y, z, slot = POINT_CAST.unpack_from(cast[2])
        mover, cx, cz = CORRECTION.unpack_from(correction[2])
        if (actor != source or mover != source or slot or not all(map(math.isfinite, (x, y, z, cx, cz)))
                or any(cast[2][POINT_CAST.size:]) or any(correction[2][CORRECTION.size:])
                or cast[2][4:8] + cast[2][12:16] != spawn[12:16] + spawn[20:24]
                or not compact(rows[i - 1], t, source, source, wire.ATTACK_REVEAL_DURATION_BITS, SELF_REVEAL)
                or not compact(rows[i + 1], t, child, child, wire.ATTACK_REVEAL_DURATION_BITS, SELF_REVEAL)
                or not compact(rows[i + 2], t, child, source, 0x3A66, FISH_WARNING)):
            return
        armed = wire.simulation_tick(t) + FISH_DELAY_TICKS
        end = armed + FISH_TICKS
        reveal = wire.BUFF_PREFIX.unpack_from(rows[i + 1][2])[3]
        marker = wire.BUFF_PREFIX.unpack_from(rows[i + 2][2])[3]
        if marker == reveal:
            return
        active = None
        for j in range(i + 3, len(rows)):
            when, op, b = rows[j]
            tick = wire.simulation_tick(when)
            if tick >= end:
                break
            if op == wire.OP_ENTITY_SPAWN:
                kind, actor = ENTITY.unpack_from(b)
                if (actor == child or b[ENTITY_SLOT_OFFSET] == spawn[ENTITY_SLOT_OFFSET]
                        or (kind == FISH_POOL and score.ACTOR_ID.unpack_from(b, score.ENTITY_OWNER_OFFSET)[0] == source)):
                    end = tick
                    break
            if len(b) < score.ACTOR_ID.size or score.ACTOR_ID.unpack_from(b)[0] != child:
                continue
            if op in (wire.OP_ACTOR_DEATH, wire.OP_ACTOR_DEAD, wire.OP_DESTROY_ENTITY):
                end = tick
                break
            if op in (wire.OP_CANCEL_BUFF, wire.OP_TIMEOUT_BUFF, wire.OP_MOD_BUFF_DURATION):
                if len(b) < 8 or score.ACTOR_ID.unpack_from(b, 4)[0] == marker:
                    end = tick
                    break
            if op in (wire.OP_APPLY_BUFF_COMPACT, wire.OP_APPLY_BUFF_EXTENDED):
                if len(b) < wire.BUFF_PREFIX.size:
                    return
                _, _, _, instance, definition = wire.BUFF_PREFIX.unpack_from(b)
                if definition in (DELAYED_KILL, FISH_WARNING) or instance in (reveal, marker):
                    end = tick
                    break
                if definition == FISH_ACTIVE:
                    if (active or tick != armed
                            or not compact(rows[j], when, child, source, 0x4800, FISH_ACTIVE)):
                        return
                    active, marker = b, instance
        if active:
            return cls(source, armed, end, (*rows[i - 3:i + 3], active))


@dataclass
class TeamEvents:
    """Only compare events shared by teammates, excluding personal messages."""

    roster: dict = field(default_factory=dict)
    terminal: list = field(default_factory=list)
    lives: list = field(default_factory=list)
    sight: list = field(default_factory=list)
    hits: Counter = field(default_factory=Counter)
    # Some reveal effects are per receiver. Only the intersection of all
    # six deliveries can corroborate a contact by a living source.
    reveals: set = field(default_factory=set, compare=False)
    pools: set = field(default_factory=set, compare=False)
    fortified: Counter = field(default_factory=Counter, compare=False)
    frost_marks: set = field(default_factory=set)
    frost_hits: set = field(default_factory=set)
    links: set = field(default_factory=set)
    linked_hits: set = field(default_factory=set)
    warnings: set = field(default_factory=set)
    strikes: set = field(default_factory=set)
    strike_hits: set = field(default_factory=set)
    chain_primaries: set = field(default_factory=set)
    chain_hops: set = field(default_factory=set)
    chain_hits: set = field(default_factory=set)
    travel: Counter = field(default_factory=Counter)
    marks: set = field(default_factory=set)
    casts: set = field(default_factory=set)
    uses: dict = field(default_factory=dict)
    devices: set = field(default_factory=set)
    hidden: dict = field(default_factory=dict)

    def frost_mark(self, rows, i, source, target):
        # ARAL 01 #3655..57. A 657 on its own cannot identify a swing.
        t, _, mark = rows[i]
        if (not i or i + 1 >= len(rows) or rows[i - 1][:2] != (t, wire.OP_HEALTH_IMPACT)
                or not compact(rows[i], t, target, source, 0x4400, FROSTGUARD)
                or not compact(rows[i + 1], t, target, source, 0x38cc, FROST_SLOW)):
            return
        hit, slow = rows[i - 1][2], rows[i + 1][2]
        victim, caster, amount, word, school, flag = IMPACT.unpack_from(hit)
        if (amount < 0 and (victim, caster) == (target, source)
                and (word, school, flag) == (wire.BASIC_ATTACK_IMPACT_WORD, 0, 0)
                and wire.BUFF_PREFIX.unpack_from(mark)[3] != wire.BUFF_PREFIX.unpack_from(slow)[3]):
            self.frost_marks.add((t, hit, mark, slow))

    def frost_gain(self, rows, i):
        t, _, gain = rows[i]
        if len(gain) != FORTIFIED.size:
            return
        source, amount, resource, mode, op, padding = FORTIFIED.unpack(gain)
        if (source not in self.roster or self.roster[source][0] != REIM
                or (resource, mode, op) != FORTIFIED_GAIN or any(padding)
                or not math.isfinite(amount) or amount <= 0):
            return
        self.fortified[t, gain] += 1
        if i + 1 < len(rows) and rows[i + 1][:2] == (t, wire.OP_HEALTH_IMPACT):
            self.frost_hits.add((t, rows[i + 1][2], gain))

    def frost_contact(self, other, t, body, source, target, life):
        # A 16 can also be Spellfire. Require an unbroken series from the
        # public swing, with the same 041D on all six connections and the
        # preceding full pulses witnessed on both sides.
        tick = wire.simulation_tick(t)
        marks = [(when, hit) for when, hit, _, _ in self.frost_marks & other.frost_marks
                 if life < when < t and hit[:8] == body[:8]]
        if not marks:
            return False
        when, opener = max(marks)
        start = wire.simulation_tick(when)
        first = start + FROST_FIRST
        if (not first < tick < start + FROST_DURATION or (tick - first) % FROST_PERIOD
                or self.hits[when, opener] != 1 or other.hits[when, opener] != 1
                or any(when <= at < t and actor == target for at, _, actor in self.lives)):
            return False
        gains = [(at, gain) for at, hit, gain in other.frost_hits
                 if hit == body and when < at <= t and score.ACTOR_ID.unpack_from(gain)[0] == source]
        if sorted(wire.simulation_tick(at) for at, _ in gains) != list(range(first, tick + 1, FROST_PERIOD)):
            return False
        return all(self.fortified[at, gain] == other.fortified[at, gain] == 1
                   and other.hits[at, body] == 1
                   and (at == t or (self.hits[at, body] == 1 and (at, body, gain) in self.frost_hits))
                   for at, gain in gains)

    def strike(self, rows, i):
        t, _, body = rows[i]
        template, child = ENTITY.unpack_from(body)
        if template not in STORM_STRIKES or i + 1 >= len(rows):
            return
        (source,) = score.ACTOR_ID.unpack_from(body, score.ENTITY_OWNER_OFFSET)
        if (source not in self.roster or self.roster[source][0] != wire.VARYA_TEMPLATE
                or self.roster[source][-1] != body[score.ENTITY_TEAM_OFFSET] or child in SEATS):
            return
        aura, marker = STORM_STRIKES[template]
        if compact(rows[i + 1], t, child, source, PERMANENT, aura):
            due = wire.simulation_tick(t) + STRIKE_DELAY_TICKS
            self.strikes.add((due, source, marker, body, rows[i + 1][2]))

    def link(self, rows, i, source, target):
        t, _, body = rows[i]
        if (source not in SEATS or target not in SEATS or source == target or not i
                or not compact(rows[i - 1], t, source, target, SHORT_REVEAL, REVEAL_TEAM)
                or not compact(rows[i], t, target, source, SHORT_REVEAL, REVEAL_TEAM)):
            return
        pair = rows[i - 1][2], body
        self.links.add((t, source, target, pair))
        if i + 1 >= len(rows) or rows[i + 1][:2] != (t, wire.OP_HEALTH_IMPACT):
            return
        hit = rows[i + 1][2]
        if len(hit) != WIDTHS[wire.OP_HEALTH_IMPACT]:
            return
        victim, caster, _, word, school, flag = IMPACT.unpack_from(hit)
        if (victim, caster) != (target, source):
            return
        self.linked_hits.add((t, hit, pair))
        if i < 2 or (word, school, flag) != CRYSTAL_HIT:
            return
        # ARAL 00 #35208..12. A strike can remove one Travel balance
        # between its flash and both 62s. The debit is public even when
        # the hit is private. Require the same record on both teams.
        flash = i - 2
        debit = None
        if rows[flash][:2] == (t, wire.OP_MOD_ATTR):
            debit = rows[flash][2]
            if not flash or travel_loss(debit) != target:
                return
            flash -= 1
        for _, marker in STORM_STRIKES.values():
            if compact(rows[flash], t, target, source, 0x4000, marker):
                self.strike_hits.add((t, hit, marker, debit))

    def chain(self, rows, i):
        t, _, body = rows[i]
        extras_end = wire.BUFF_PREFIX.size + BUFF_EXTRAS.size
        if len(body) != BUFF_EXTENDED_SIZE or any(body[extras_end:]):
            return
        target, source, duration, instance, definition = wire.BUFF_PREFIX.unpack_from(body)
        stacks, x1, x2, origin, flag = BUFF_EXTRAS.unpack_from(body, wire.BUFF_PREFIX.size)
        if (source not in self.roster or self.roster[source][0] != wire.VARYA_TEMPLATE
                or not target or not instance or duration != CHAIN_DURATION
                or (stacks, x1, x2) != (1, 0, 0)):
            return
        if definition == CHAIN_PRIMARY:
            if (origin, flag) == (source, 1):
                self.chain_primaries.add((t, source, target, body))
            return
        if definition != CHAIN_SECONDARY or flag or origin in (0, target):
            return
        self.chain_hops.add((t, source, target, origin))
        # ARAL ff8a37e1. Damage follows its own beam. It can remove one
        # Travel balance in between, which every seat receives.
        j, debit = i + 1, None
        if j < len(rows) and rows[j][:2] == (t, wire.OP_MOD_ATTR) and travel_loss(rows[j][2]) == target:
            j, debit = j + 1, rows[j][2]
        if j >= len(rows) or rows[j][:2] != (t, wire.OP_HEALTH_IMPACT):
            return
        hit = rows[j][2]
        if len(hit) != WIDTHS[wire.OP_HEALTH_IMPACT]:
            return
        victim, caster, amount, word, school, hit_flag = IMPACT.unpack_from(hit)
        if amount < 0 and (victim, caster) == (target, source) and (word, school, hit_flag) == CHAIN_HIT:
            self.chain_hits.add((t, hit, origin, debit))

    def chain_contact(self, other, t, body, source, target):
        # Chain Lightning bounces into brush. Both sides see Varya's own
        # reveal and the first beam. Only the defenders receive the later
        # beams, so follow those back to the shared one.
        if not any(when == t and compact((t, wire.OP_APPLY_BUFF_COMPACT, row), t, source, source,
                                         wire.ATTACK_REVEAL_DURATION_BITS, SELF_REVEAL)
                   for when, row in self.reveals & other.reveals):
            return False
        primaries = {primary for when, caster, primary, _ in self.chain_primaries & other.chain_primaries
                     if (when, caster) == (t, source)} - {target}
        origins = {}
        for when, caster, victim, origin in other.chain_hops:
            if (when, caster) == (t, source):
                origins.setdefault(victim, set()).add(origin)
        for when, hit, hop, debit in other.chain_hits:
            if ((when, hit) != (t, body)
                    or debit is not None and not self.travel[t, debit] == other.travel[t, debit] == 1):
                continue
            seen = {target}
            while hop not in primaries:
                if hop in seen or len(origins.get(hop, ())) != 1:
                    break
                seen.add(hop)
                (hop,) = origins[hop]
            else:
                return True
        return False

    def camera(self, rows, i, team):
        t, _, body = rows[i]
        template, device = ENTITY.unpack_from(body)
        if template != score.SCOUT_CAMERA or device in self.devices:
            return
        self.devices.add(device)
        (owner,) = score.ACTOR_ID.unpack_from(body, score.ENTITY_OWNER_OFFSET)
        use = self.uses.get((t, owner))
        if (not use or owner not in self.roster or self.roster[owner][-1] != team
                or body[score.ENTITY_TEAM_OFFSET] != team or device in SEATS
                or use[12:20] != body[12:16] + body[20:24]):
            return
        # A fresh camera carries its owner's permanent aura, then the
        # neutral and team 042B rows. A later reveal cannot prove placement.
        cohort = rows[i + 1:i + 5]
        if len(cohort) != 4 or cohort[0][:2] != (t, wire.OP_APPLY_BUFF_COMPACT):
            return
        aura = cohort[0][2]
        if len(aura) != WIDTHS[wire.OP_APPLY_BUFF_COMPACT]:
            return
        target, source, duration, instance, definition = wire.BUFF_PREFIX.unpack_from(aura)
        if ((target, source, duration, definition)
                != (device, owner, PERMANENT, score.VISION_TOTEM_AURA)
                or not instance or any(aura[wire.BUFF_PREFIX.size:])):
            return
        for side, (when, op, row) in enumerate(cohort[1:]):
            if (when != t or op != wire.OP_MOD_VIS or len(row) != WIDTHS[op]
                    or any(row[score.VISIBILITY.size:])):
                return
            actor, observer, required, mask, aux = score.VISIBILITY.unpack_from(row)
            if (actor != device or observer != side or aux
                    or required not in (wire.NORMAL_SIGHT, score.BRUSH_SIGHT)
                    or mask != (wire.TEAM_SIGHT if side == team else 0)):
                return
        if (t, owner) in self.hidden:
            raise ValueError("ambiguous ARAL camera placement")
        self.hidden[t, owner] = device, body, cohort

    def fish_contact(self, other, t, body, source, target, life, lost):
        tick = wire.simulation_tick(t)
        pools = [p for p in self.pools & other.pools if p.source == source and p.pulse(tick)]
        if len(pools) != 1 or lost >= t or other.hits[t, body] != 1:
            return False
        pool = pools[0]
        if (wire.simulation_tick(life) >= pool.armed - FISH_DELAY_TICKS
                or any((at, caster, victim) == (t, source, target) for at, caster, victim, _ in self.links)):
            return False
        for actor in (source, target):
            sight = next((row for when, row in reversed(other.sight) if when <= t and row[0] == actor), None)
            if not sight:
                return False
            _, _, required, mask, _ = sight
            if (required & ~score.STEALTH_BIT not in score.SETTLED_CAMERA_SIGHT
                    or mask & ~wire.TEAM_SIGHT or mask & required != required):
                return False

        # ARAL 04 #23940..23946. Each observed 458 is immediately
        # preceded by the two reciprocal 62s with successive instances.
        def reveal_id(pair):
            first, second = (wire.BUFF_PREFIX.unpack_from(b)[3] for b in pair)
            return first if second == first + 1 else 0

        private = next((reveal_id(pair) for at, hit, pair in other.linked_hits if (at, hit) == (t, body)), 0)
        if not private:
            return False
        return any(hit == body and when < lost and pool.pulse(wire.simulation_tick(when))
                   and self.hits[when, hit] == other.hits[when, hit] == 1
                   and 0 < reveal_id(pair) < private - 1
                   and not any(when <= at <= t and actor == target for at, _, actor in self.lives)
                   for when, hit, pair in self.linked_hits & other.linked_hits)

    def hidden_contact(self, other, t, body, team):
        target, source, _, word, school, flag = IMPACT.unpack_from(body)
        if (self.roster[source][-1] != team or self.roster[target][-1] == team
                or self.hits[t, body] or t >= self.terminal[0][0]):
            return False
        sight = next(((when, row) for when, row in reversed(self.sight)
                      if when <= t and row[0] == target), None)
        if not sight:
            return False
        lost, (_, _, required, mask, _) = sight
        if (mask or required & ~score.STEALTH_BIT not in score.SETTLED_CAMERA_SIGHT
                or any(lost <= when < t and actor == target for when, _, actor in self.lives)):
            return False
        life, state = next(((when, op) for when, op, actor in reversed(self.lives)
                            if when <= t and actor == source), (0., None))
        template = self.roster[source][0]
        # Fish Food reveals the caster at launch, not on each pool pulse.
        if word == FISH_HIT[0]:
            return (template == LORELAI and (word, school, flag) == FISH_HIT
                    and state != wire.OP_ACTOR_DEATH
                    and self.fish_contact(other, t, body, source, target, life, lost))
        if state == wire.OP_ACTOR_DEATH:
            return lost < t and life < t
        if other.hits[t, body] != 1:
            return False
        # ARAL ff8a37e1. A global storm marks the victim even through
        # fog. Both sides see the warning and the same 03F2/043E child.
        # Only the defenders receive its hit marker and reciprocal 62s.
        tick = wire.simulation_tick(t)
        if template == wire.VARYA_TEMPLATE:
            markers = {marker for due, caster, marker, _, _ in self.strikes & other.strikes
                       if (due, caster) == (tick, source)}
            if any((when, hit) == (t, body) and marker in markers
                   and (debit is None or self.travel[t, debit] == other.travel[t, debit] == 1)
                   for when, hit, marker, debit in other.strike_hits):
                return any(life < when < t and (caster, victim) == (source, target)
                           and STRIKE_DELAY_TICKS <= tick - wire.simulation_tick(when) <= STORM_WARNING_TICKS
                           for when, caster, victim, _ in self.warnings & other.warnings)
        # Hellfire Brew can tick after the source loses sight. Verify the
        # carrier's original four-second application and every intervening
        # second of the same burn on the victim's team.
        shared = self.hits.keys() & other.hits.keys()
        if template == towers.RINGO and (word, school, flag) == CRYSTAL_DOT:
            for when, caster, victim, mark, _ in self.marks & other.marks:
                if (caster, victim, mark) != (source, target, RINGO_BURN) or not life < when < lost:
                    continue
                start = wire.simulation_tick(when)
                if not (0 < tick - start <= HELLFIRE_TICKS and (tick - start) % wire.REPLAY_TICK_HZ == 0):
                    continue
                if not any(at == when and hit[:8] == body[:8] and IMPACT.unpack_from(hit)[3:] == CRYSTAL_HIT
                           for at, hit in shared):
                    continue
                pulses = {wire.simulation_tick(at) for at, hit in other.hits
                          if hit == body and other.hits[at, hit] == 1}
                if all(at in pulses for at in range(start + wire.REPLAY_TICK_HZ, tick, wire.REPLAY_TICK_HZ)):
                    return True
        # A periodic hit can outlast sight even while the caster lives.
        # Require the precise source reveal at this tick in all six views
        # and the same contact signature on both sides before losing sight.
        if not any(when == t and score.ACTOR_ID.unpack_from(row)[0] == source
                   for when, row in self.reveals & other.reveals):
            return False
        if template == wire.VARYA_TEMPLATE and (word, school, flag) == CHAIN_HIT:
            return self.chain_contact(other, t, body, source, target)
        if lost == t and template == REIM and (word, school, flag) == CRYSTAL_DOT:
            if any(when == t and compact((t, wire.OP_APPLY_BUFF_COMPACT, row), t, source, source,
                                         wire.ATTACK_REVEAL_DURATION_BITS, SELF_REVEAL)
                   for when, row in self.reveals & other.reveals):
                return self.frost_contact(other, t, body, source, target, life)
        # Inara B can hit two heroes as one enters brush. Both sides
        # must have the same cast, the second hit and the second mark.
        if (lost == t and template == INARA and (word, school, flag) == CRYSTAL_HIT
                and any((at, actor) == (t, source) for at, actor, _ in self.casts & other.casts)
                and any((at, actor, victim, mark) == (t, source, target, INARA_MARK)
                        for at, actor, victim, mark, _ in other.marks)):
            return any((at, actor, mark) == (t, source, INARA_MARK) and victim != target
                       and (t, score.ACTOR_ID.pack(victim) + body[4:]) in shared
                       for at, actor, victim, mark, _ in self.marks & other.marks)
        # A brush transition can be sent in the very tick of contact.
        # Demand both reciprocal reveal instances on all six connections
        # and their adjacency to this exact impact on the target's side.
        if lost == t and not any(
                (when, caster, victim) == (t, source, target)
                and (t, body, pair) in other.linked_hits
                for when, caster, victim, pair in self.links & other.links):
            return False
        for when, hit in shared:
            if life < when < lost:
                victim, caster, _, kind, damage, _ = IMPACT.unpack_from(hit)
                if (victim, caster, kind, damage) == (target, source, word, school):
                    return True
        return False

    def evidence(self, other, team, rows):
        peers = score.PeerEvents()
        times = [t for t, _, _ in rows]
        for t, body in (other.hits - self.hits).elements():
            if not self.hidden_contact(other, t, body, team):
                raise ValueError(f"unexplained ARAL private 041E at {t}")
            ordinal = bisect_left(times, t) + 1
            peers.hits_before.setdefault(ordinal, []).append(body)
        for key, activation in other.uses.items():
            if self.uses.get(key) == activation:
                continue
            t, owner = key
            if key in self.uses or key not in other.hidden:
                raise ValueError(f"unexplained ARAL private 044C at {t}")
            device, _, _ = other.hidden[key]
            # Existing enemy cameras seen later go through the single-view
            # first-sighting check. Never add a second use for a reveal.
            if device not in self.devices:
                peers.camera_uses[owner] += 1
        return peers


def read_seat(path, receiver, digest):
    raw = path.read_bytes()
    if hashlib.sha256(raw).hexdigest() != digest:
        raise ValueError(f"ARAL seat {receiver} checksum mismatch")
    rows = wire.live_vgr_records(raw, f"ARAL seat {receiver}")
    if (len(rows) < 2
            or rows[0][:2] != (0., wire.OP_MATCH_SETTINGS)
            or len(rows[0][2]) != WIDTHS[wire.OP_MATCH_SETTINGS]
            or rows[1][:2] != (0., wire.OP_SCENE_SETTINGS)
            or rows[1][2][:64] != wire.ARAL_MODE):
        raise ValueError(f"invalid ARAL seat {receiver} opening or incomplete stream")
    viewer, mode, side = wire.MATCH_VIEWER.unpack_from(rows[0][2])
    if viewer != receiver or mode != wire.ARAL_MODE or side not in (1, 2):
        raise ValueError(f"invalid ARAL seat {receiver} recipient or queue")
    events = TeamEvents()
    rewards = towers.TowerRewards()
    grants = {}
    pools = []
    for i, (t, op, b) in enumerate(rows):
        if (len(b) != WIDTHS.get(op, len(b))
                or (i > 1 and op in (wire.OP_MATCH_SETTINGS, wire.OP_SCENE_SETTINGS))):
            raise ValueError(f"invalid ARAL seat {receiver} record {i}")
        rewards.observe(t, op, b)
        if op == wire.OP_HERO_SPAWN:
            template, skin, actor, team = SPAWN.unpack_from(b)
            if t or actor not in SEATS or actor in events.roster or team not in (1, 2):
                raise ValueError("invalid ARAL seat roster")
            events.roster[actor] = template, skin, team
        elif op in (wire.OP_ACTOR_DEATH, wire.OP_ACTOR_RESPAWN):
            (actor,) = score.ACTOR_ID.unpack_from(b)
            if actor in SEATS:
                events.lives.append((t, op, actor))
        elif op == wire.OP_MOD_VIS:
            row = score.VISIBILITY.unpack_from(b)
            if row[0] in SEATS and row[1] == side:
                if any(b[score.VISIBILITY.size:]):
                    raise ValueError("invalid ARAL 042B padding")
                events.sight.append((t, row))
        elif op == wire.OP_MOD_RES:
            events.frost_gain(rows, i)
        elif op == wire.OP_MOD_ATTR and travel_loss(b) is not None:
            events.travel[t, b] += 1
        elif op == wire.OP_APPLY_BUFF_COMPACT:
            target, source, duration, instance, definition = wire.BUFF_PREFIX.unpack_from(b)
            if (target == source and source in SEATS and instance
                    and definition in wire.ATTACK_REVEAL_DEFS
                    and duration == wire.ATTACK_REVEAL_DURATION_BITS
                    and not any(b[wire.BUFF_PREFIX.size:])):
                events.reveals.add((t, b))
            if definition == REVEAL_TEAM:
                events.link(rows, i, source, target)
            elif definition == FROSTGUARD and target in SEATS and source in SEATS:
                events.frost_mark(rows, i, source, target)
            elif definition == STORM_WARNING and compact(rows[i], t, target, source, 0x4633, STORM_WARNING):
                events.warnings.add((t, source, target, b))
            elif (definition in (INARA_MARK, RINGO_BURN) and target in SEATS and source in SEATS
                  and compact(rows[i], t, target, source, 0x4200 if definition == INARA_MARK else 0x4400, definition)):
                events.marks.add((t, source, target, definition, b))
        elif op == wire.OP_APPLY_BUFF_EXTENDED:
            events.chain(rows, i)
        elif op == wire.OP_PLAY_PT_ABILITY and len(b) == 22:
            actor, x, y, z, selector = POINT_CAST.unpack_from(b)
            if (actor in events.roster and events.roster[actor][0] == INARA and selector == INARA_B
                    and all(map(math.isfinite, (x, y, z))) and not any(b[POINT_CAST.size:])):
                events.casts.add((t, actor, b))
        elif op == wire.OP_HEALTH_IMPACT:
            target, source, value = score.HEALTH_IMPACT.unpack_from(b)
            if source in SEATS and target in SEATS and source != target and value < 0:
                if not math.isfinite(value) or any(b[IMPACT.size:]):
                    raise ValueError("invalid ARAL hero impact")
                events.hits[t, b] += 1
        elif op == wire.OP_ITEM_GRANT:
            actor, template, instance = score.ITEM_GRANT.unpack_from(b)
            grants[actor, instance] = template
        elif op == wire.OP_ITEM_ACTIVATED:
            actor, instance, mode = score.ITEM_ACTIVATION.unpack_from(b)
            if mode == score.POINT_ACTIVATION and grants.get((actor, instance)) == score.VISION_TOTEM:
                (target,) = score.ACTOR_ID.unpack_from(b, 8)
                if target != POINT_TARGET or b[-1] or (t, actor) in events.uses:
                    raise ValueError("invalid ARAL camera activation")
                events.uses[t, actor] = b
        elif op == wire.OP_ENTITY_SPAWN:
            events.camera(rows, i, side)
            events.strike(rows, i)
            if ENTITY.unpack_from(b)[0] == FISH_POOL:
                pools.append(i)
        elif op in (score.REPORT, score.RESULT):
            if op == score.RESULT and (rows[i - 1][:2] != (t, score.REPORT)):
                raise ValueError("nonconsecutive ARAL outcome")
            events.terminal.append((t, op, b))
    rewards.finish()
    for i in pools:
        if pool := FishPool.read(rows, i, events.roster):
            events.pools.add(pool)
    if (len(events.roster) != score.ARAL_PLAYERS
            or events.roster[receiver][-1] != side
            or sum(r[-1] == 1 for r in events.roster.values()) != score.ARAL_PLAYERS // 2
            or [op for _, op, _ in events.terminal] != [score.REPORT, score.RESULT]):
        raise ValueError("incomplete ARAL roster or outcome")
    report = events.terminal[0][2]
    score.aral_interactions(rows, events.terminal[0][0], report)
    for i, actor in enumerate(score.PLAYER_IDS.unpack_from(report)):
        if actor in SEATS and report[score.PLAYER_TEAMS_OFFSET + i] != events.roster[actor][-1]:
            raise ValueError("ARAL 048D team disagrees with 03F3")
    return rows, events


def verify(path, *, single_view=replay):
    seats = path.with_name("outcome-seats")
    if not seats.exists():
        return score.verify(towers.checked(single_view(path)))
    index = Index(**json.loads((seats / "index.json").read_text(encoding="utf-8")))
    if (type(index.viewer) is not int or index.viewer not in SEATS
            or not isinstance(index.seat_sha256, list)
            or len(index.seat_sha256) != len(SEATS)
            or {p.name for p in seats.glob("*.vgr")} != {f"{a}.vgr" for a in SEATS if a != index.viewer}):
        raise ValueError("invalid ARAL seat index")
    teams = {}
    streams = {}
    for actor, digest in zip(SEATS, index.seat_sha256, strict=True):
        file = path if actor == index.viewer else seats / f"{actor}.vgr"
        rows, events = read_seat(file, actor, digest)
        side = events.roster[actor][-1]
        shared = teams.setdefault(side, events)
        if shared != events:
            raise ValueError(f"ARAL team {side} deliveries disagree at seat {actor}")
        shared.reveals.intersection_update(events.reveals)
        shared.pools.intersection_update(events.pools)
        shared.fortified &= events.fortified
        streams[actor] = side, rows
    if (len(teams) != 2 or teams[1].roster != teams[2].roster
            or teams[1].lives != teams[2].lives or teams[1].terminal != teams[2].terminal):
        raise ValueError("ARAL seats disagree on roster, lives or outcome")
    # Opposite sight lines can expose different private contacts. Check
    # the complete outcome against each delivery, retaining the recorded
    # receiver's own packet ordinals for the report.
    results = {}
    for actor, (team, rows) in streams.items():
        peers = teams[team].evidence(teams[3 - team], team, rows)
        results[actor] = score.verify(((op, len(b) + 2, b) for _, op, b in rows), peers=peers)
    return results[index.viewer]

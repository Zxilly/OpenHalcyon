"""One-pass hero features for ordered server gameplay packets.

Keys are (decimal hero template, category, details...). The same packet can
supply incoming and outgoing evidence. Sequences describe proximity in the
stream, without asserting that an ability caused a later effect.
"""

from collections import Counter, defaultdict
from enum import IntEnum
import math
import struct

import verify_wire_contract as wire
from protocol_inventory import Inventory, STACK_EXISTING, slots


# Additional typed server actions in crates/protocol/src/packets.
class Op(IntEnum):
    AFK = 0x03EA
    DESERTER = 0x03EB
    RECONNECTED = 0x03EC
    BOUNCE = 0x0402
    ORBIT = 0x0406
    ORBIT_END = 0x0407
    OVERRIDE = 0x041A
    CLEAR_OVERRIDE = 0x041B
    RECT_ZONE = 0x0422
    END_ZONE = 0x0423
    COOLDOWN = 0x0428
    UNDEAD = 0x042F
    LEVEL = 0x0434
    ANNOUNCE = 0x0435
    BUY = 0x0439
    GRANT = 0x043A
    FLYOUT = 0x0440
    STACK = 0x0443
    DECREMENT = 0x0447
    CONSUME = 0x044B
    SELL = 0x044D
    TALENT = 0x0481
    BUILD_PATH = 0x0488
    AGGRO = 0x048C


HERO_SLOT = 745
UNIT_SLOT = 116
UNIT_OWNER = 112
FIRST_ITEM_INSTANCE = 2000
ARAL_FIRST_HERO = 1500
ARAL_FIRST_SLOT = 16
ARAL_SEATS = 6
NO_ACTOR = 0xFFFFFFFF
NO_SLOT = 0xFF
# 9264..9273 and 81802..81815 in ff8a37e1 include both plays and the dash.
MAX_FOLLOWING_RECORDS = 16

WORD = struct.Struct(">I")
SPAWN = struct.Struct(">IIII")
TRACKED = struct.Struct(">II4xHBBB")
FIRE = {
    wire.OP_FIRE_PROJ: ("tracked", TRACKED),
    wire.OP_FIRE_PT_PROJ: ("point", struct.Struct(">II16xHBB")),
    wire.OP_FIRE_DIR_PROJ: ("directed", struct.Struct(">II32xHBB")),
}
BUFF_EXTRA = struct.Struct(">H4I")
BUFF_CHANGES = {
    wire.OP_MOD_BUFF_DURATION: "duration",
    Op.STACK: "stack",
    Op.DECREMENT: "decrement",
    wire.OP_CANCEL_BUFF: "cancel",
    wire.OP_TIMEOUT_BUFF: "timeout",
}
STATES = {
    Op.AFK: "afk",
    Op.DESERTER: "deserter",
    Op.RECONNECTED: "reconnected",
    Op.UNDEAD: "undead",
    wire.OP_ACTOR_DEAD: "dead",
    wire.OP_ACTOR_RESPAWN: "respawn",
    wire.OP_RESPAWN_TIMER: "respawn_timer",
}
# Wire types and minimum lengths. Both aligned and native prefixes occur.
MOTION = {
    wire.OP_MOVE_CORR: ("correction", 12),
    wire.OP_FACE_DIR: ("face", 4),
    wire.OP_MOVE_AND_FACE: ("move_and_face", 20),
    wire.OP_STOP_ACTOR: ("stop", 17),
    Op.BOUNCE: ("bounce", 16),
    wire.OP_AUTO_MOVE: ("auto", 21),
    wire.OP_TELEPORT_TO: ("teleport", 17),
}


def _word(body, at=0):
    return WORD.unpack_from(body, at)[0]


def _sign(value):
    if not math.isfinite(value):
        return "nonfinite"
    if value == 0:
        return "zero"
    return "negative" if value < 0 else "positive"


def _presence(words):
    """Extended arguments may be instanced objects, clocks, flags or floats."""
    return "".join("1" if w else "0" for w in words)


class _Scan:
    def __init__(self, aral):
        self.aral = aral
        self.counts = Counter()
        self.seen = set()
        self.scene()

    def scene(self):
        # Checkpoints declare slots anew. No cast adjacency crosses a scene.
        self.heroes = {}
        self.teams = {}
        self.units = {}
        self.slots = {}
        self.recent = {}
        self.buffs = {}
        self.items = defaultdict(Inventory)
        self.shots = {}
        self.orbits = {}
        self.zones = {}

    def role(self, actor, other, *, slot=False):
        if other == NO_ACTOR:
            return "none"
        if other == actor:
            return "self"
        if other in self.heroes:
            own_team = self.teams.get(actor)
            team = self.teams.get(other)
            if own_team and team:
                return "ally" if team == own_team else "enemy"
            return "hero"
        # The ARAL preview ends before 03F2's slot. Keep slot-only references
        # comparable to full VGRs without guessing which NPC occupied one.
        if slot:
            return "other"
        template = self.units.get(other)
        if template in wire.TURRET_TEMPLATES:
            return "turret"
        if template in wire.MINION_TEMPLATES:
            return "minion"
        if template in wire.COMBAT_CHILD_AND_PET_TEMPLATES:
            return "child"
        return "unit" if template is not None else "unknown"

    def attribute_source(self, actor, source):
        # 041C can reference an effect instance on the modified actor.
        # Keep both interpretations if a declared entity shares the number.
        role = self.role(actor, source)
        active = self.buffs.get(actor, {}).get(source)
        if source in (0, NO_ACTOR) or active is None:
            return role
        effect = f"buff:{active[1]}"
        return effect if role == "unknown" else f"ambiguous:{role}:{effect}"

    def note(self, actor, category, *fields, follow=None):
        hero = self.heroes.get(actor)
        if hero is None:
            return
        self.counts[hero, category, *fields] += 1
        if follow is not None and actor in self.recent:
            index, play, _ = self.recent[actor]
            if self.index - index <= MAX_FOLLOWING_RECORDS:
                self.counts[hero, "sequence", play, follow] += 1

    def forget(self, actor):
        self.heroes.pop(actor, None)
        self.units.pop(actor, None)
        self.teams.pop(actor, None)
        self.recent.pop(actor, None)
        self.orbits.pop(actor, None)
        self.items.pop(actor, None)
        self.buffs.pop(actor, None)
        for slot in [s for s, owner in self.slots.items() if owner == actor]:
            del self.slots[slot]

    def spawn(self, hero, body):
        if len(body) < SPAWN.size:
            return
        template, skin, actor, team = SPAWN.unpack_from(body)
        template &= 0xFFFF
        if actor in (0, NO_ACTOR):
            return
        self.forget(actor)
        slot = NO_SLOT
        if hero:
            self.heroes[actor] = str(template)
            self.teams[actor] = team
            if (actor, template) not in self.seen:
                self.seen.add((actor, template))
                self.note(actor, "roster", "declared")
                self.note(actor, "skin", f"hash={skin:08x}")
            if len(body) > HERO_SLOT:
                slot = body[HERO_SLOT]
            elif self.aral and ARAL_FIRST_HERO <= actor < ARAL_FIRST_HERO + ARAL_SEATS:
                slot = ARAL_FIRST_SLOT + actor - ARAL_FIRST_HERO
            for item, instance, units in slots(body):
                if instance != STACK_EXISTING:
                    self.items[actor].grant(item, instance, units)
        else:
            self.units[actor] = template
            if len(body) > UNIT_SLOT:
                slot = body[UNIT_SLOT]
                self.note(_word(body, UNIT_OWNER), "child", f"template={template}")
        if slot != NO_SLOT:
            self.slots[slot] = actor

    def play(self, op, body):
        point = op == wire.OP_PLAY_PT_ABILITY
        selector_at = 16 if point else 8
        if len(body) <= selector_at:
            return
        actor = _word(body)
        if actor not in self.heroes:
            return
        selector = body[selector_at]
        kind = "point" if point else "target"
        aim = body[4:selector_at]
        token = f"{kind}/{selector}"
        previous = self.recent.get(actor)
        # Compare raw XYZ, including height, or the exact actor reference.
        follow = token + ("/same" if previous and previous[2] == aim else "/different")
        fields = [] if point else ["target=" + self.role(actor, _word(body, 4))]
        self.note(actor, "play", kind, f"selector={selector}", *fields, follow=follow)
        self.recent[actor] = self.index, token, aim

    def fire(self, op, body):
        kind, layout = FIRE[op]
        if len(body) < layout.size:
            return
        handle, profile, operand, slot, anchor, *target = layout.unpack_from(body)
        self.shots.pop(handle, None)
        # Both source slots agree on all three original ARAL recordings.
        # A conflicting pair cannot be assigned to either hero with certainty.
        actor = self.slots.get(slot) if slot == anchor else None
        details = (kind, f"operand={operand}", f"profile={profile:08x}")
        if target:
            victim = self.slots.get(
                target[0], NO_ACTOR if target[0] == NO_SLOT else None
            )
            source_role = self.role(victim, actor, slot=True) if actor else "other"
            self.note(victim, "projectile_in", *details, f"source={source_role}")
            details += ("target=" + self.role(actor, victim, slot=True),)
        if actor in self.heroes:
            self.note(actor, "projectile", *details, follow=f"{kind}/{operand}")
            self.shots[handle] = (actor, kind, operand)

    def buff(self, op, body):
        extended = op == wire.OP_APPLY_BUFF_EXTENDED
        at = wire.BUFF_PREFIX.size
        if len(body) < at + (BUFF_EXTRA.size if extended else 0):
            return
        target, source, duration, instance, definition = wire.BUFF_PREFIX.unpack_from(
            body
        )
        if target not in self.heroes and source not in self.heroes:
            return
        self.buffs.setdefault(target, {})[instance] = source, definition
        seconds = struct.unpack_from(">e", body, 8)[0]
        period = "indefinite" if duration == 0xBC00 else _sign(seconds)
        details = (f"def={definition}", "extended" if extended else "compact", period)
        if extended:
            stacks, *words = BUFF_EXTRA.unpack_from(body, at)
            details += (f"stacks={stacks}", f"args={_presence(words)}")
        self.note(target, "buff_in", *details, "source=" + self.role(target, source))
        self.note(
            source,
            "buff_out",
            *details,
            "target=" + self.role(source, target),
            follow=f"buff/{definition}",
        )

    def mutation(self, op, body):
        remove = op in (wire.OP_CANCEL_BUFF, wire.OP_TIMEOUT_BUFF)
        if len(body) < (8 if remove else 12):
            return
        target, instance = struct.unpack_from(">II", body)
        active = self.buffs.get(target, {})
        source, definition = active.get(instance, (None, "unknown"))
        if remove:
            active.pop(instance, None)
        details = (BUFF_CHANGES[op], f"def={definition}")
        if op == wire.OP_MOD_BUFF_DURATION:
            details += (_sign(struct.unpack_from(">f", body, 8)[0]),)
        elif not remove:
            details += (f"count={_word(body, 8)}",)
        self.note(
            target, "buff_change_in", *details, "source=" + self.role(target, source)
        )
        self.note(
            source, "buff_change_out", *details, "target=" + self.role(source, target)
        )

    def hit(self, body):
        if len(body) < 16:
            return
        target, source, value, word, school, flag = struct.unpack_from(">IIfHBB", body)
        kind = "damage" if value < 0 else "heal" if value > 0 else _sign(value)
        fields = (kind, f"word={word}", f"type={school}", f"flag={flag}")
        self.note(
            source,
            "impact_out",
            *fields,
            "target=" + self.role(source, target),
            follow=f"{kind}/{word}/{school}",
        )
        self.note(target, "impact_in", *fields, "source=" + self.role(target, source))

    def motion(self, op, body):
        name, size = MOTION[op]
        if len(body) < size:
            return
        actor = _word(body)
        if op == wire.OP_MOVE_AND_FACE:
            self.note(
                actor, "motion", name, "reference=" + self.role(actor, _word(body, 4))
            )
        elif op in (wire.OP_TELEPORT_TO, wire.OP_AUTO_MOVE):
            self.note(actor, "motion", name, f"mode={body[size - 1]}", follow=name)
        elif op == Op.BOUNCE:
            self.note(actor, "motion", name, f"enabled={_word(body, 12)}", follow=name)
        elif op == wire.OP_STOP_ACTOR:
            self.note(actor, "motion", name, f"flag={body[16]}")
        else:
            self.note(actor, "motion", name)

    def item(self, op, body):
        if len(body) < 8:
            return
        actor, key = struct.unpack_from(">II", body)
        if actor not in self.heroes:
            return
        items = self.items[actor]
        if op == wire.OP_ITEM_GRANT and len(body) >= 12:
            items.grant(key, _word(body, 8))
            self.note(actor, "item", "grant", f"template={key}")
        elif op == Op.BUY:
            self.note(actor, "item", "buy", f"template={key}")
        elif op == Op.SELL:
            self.note(actor, "item", "sell", f"template={items.sale(key) or 'unknown'}")
        elif op == Op.CONSUME and len(body) >= 10:
            self.note(
                actor,
                "item",
                "consume",
                f"template={items.consume(key) or 'unknown'}",
                f"flags={body[8:10].hex()}",
            )
        elif op == wire.OP_ITEM_ACTIVATED and len(body) >= 21:
            mode = body[20]
            role = self.role(actor, _word(body, 8)) if mode == 0 else "none"
            self.note(
                actor,
                "item",
                "use",
                f"template={items.activate(body) or 'unknown'}",
                f"mode={mode}",
                "target=" + role,
            )

    def packet(self, op, b):
        n = len(b)
        if op == wire.OP_SCENE_SETTINGS:
            self.scene()
        elif op == wire.OP_SCENE_LOADED_DISMISS:
            self.recent.clear()
        elif op in (wire.OP_HERO_SPAWN, wire.OP_ENTITY_SPAWN):
            self.spawn(op == wire.OP_HERO_SPAWN, b)
        elif op == wire.OP_DESTROY_ENTITY and n >= 4:
            actor = _word(b)
            self.note(actor, "state", "destroy")
            self.forget(actor)
        elif op in (wire.OP_PLAY_TGT_ABILITY, wire.OP_PLAY_PT_ABILITY):
            self.play(op, b)
        elif op in FIRE:
            self.fire(op, b)
        elif op == wire.OP_DETONATE_PROJ and n >= 17:
            shot = self.shots.pop(_word(b), None)
            if shot:
                actor, kind, operand = shot
                self.note(
                    actor, "detonate", kind, f"operand={operand}", f"flag={b[16]}"
                )
        elif op in (wire.OP_APPLY_BUFF_COMPACT, wire.OP_APPLY_BUFF_EXTENDED):
            self.buff(op, b)
        elif op in BUFF_CHANGES:
            self.mutation(op, b)
        elif op == wire.OP_HEALTH_IMPACT:
            self.hit(b)
        elif op == wire.OP_MOD_RES and n >= 12:
            actor, value, index, mode, first, second = struct.unpack_from(">IfBBBB", b)
            self.note(
                actor,
                "resource",
                f"index={index}",
                f"mode={mode}",
                f"flags={first:02x}{second:02x}",
                _sign(value),
                follow="energy/debit"
                if index == 2 and mode == 0 and value < 0
                else None,
            )
        elif op == wire.OP_MOD_ATTR and n >= 15:
            actor, source, value, index, layer, mode = struct.unpack_from(">IIfBBB", b)
            self.note(
                actor,
                "attribute",
                f"index={index}",
                f"layer={layer}",
                f"mode={mode}",
                _sign(value),
                "source=" + self.attribute_source(actor, source),
            )
        elif op == Op.OVERRIDE and n >= 13:
            actor, key, replacement, flag = struct.unpack_from(">IIIB", b)
            self.note(
                actor,
                "override",
                "set",
                f"key={key}",
                f"replacement={replacement}",
                f"flag={flag}",
                follow=f"override/{key}/{replacement}",
            )
        elif op == Op.CLEAR_OVERRIDE and n >= 8:
            actor, key = struct.unpack_from(">II", b)
            self.note(actor, "override", "clear", f"key={key}", follow=f"clear/{key}")
        elif op == wire.OP_CANCEL_ABILITY and n >= 10:
            actor, reference, shared, item = struct.unpack_from(">IIBB", b)
            # Wire byte 8 = cancel_shared, byte 9 = is_item (`libGameKindred.so` 0xc5a0ac).
            # Keep both flags as evidence independently of the identifier.
            template = self.items[actor].template(reference)
            if reference == NO_ACTOR:
                label = "reference=none"
            elif item or template is not None or reference >= FIRST_ITEM_INSTANCE:
                label = f"item={template or 'unknown'}"
            else:
                label = f"selector={reference}"
            self.note(
                actor,
                "cancel",
                label,
                f"item_flag={item}",
                f"shared={shared}",
                follow=f"cancel/{label}",
            )
            self.recent.pop(actor, None)
        elif op == Op.COOLDOWN and n >= 13:
            actor, key, value, mode = struct.unpack_from(">IIfB", b)
            self.note(
                actor,
                "cooldown",
                "modify",
                f"key={key:08x}",
                f"mode={mode}",
                _sign(value),
                follow=f"cooldown/{key:08x}/{mode}",
            )
        elif op == wire.OP_INIT_COOLDOWN and n >= 22:
            actor, key, seconds, config, flags = struct.unpack_from(">IIff6s", b)
            self.note(
                actor,
                "cooldown",
                "init",
                f"key={key:08x}",
                _sign(seconds),
                f"config={_sign(config)}",
                "flags=" + flags.hex(),
            )
        elif op == wire.OP_MOD_CHARGES and n >= wire.CHARGE_BODY.size:
            actor, slot, operand, mode = wire.CHARGE_BODY.unpack_from(b)
            self.note(
                actor,
                "charge",
                f"slot={slot}",
                f"mode={mode}",
                f"operand={operand}",
                follow=f"charge/{slot}/{mode}",
            )
        elif op == wire.OP_PLAY_PFX and n >= 24:
            # PlayPfxWire puts the effect key first, followed by the actor.
            effect, actor = struct.unpack_from(">II", b)
            self.note(actor, "pfx", f"key={effect:08x}", follow=f"pfx/{effect:08x}")
        elif op == Op.FLYOUT and n >= 10:
            actor, selector, parameter = struct.unpack_from(">IHI", b)
            self.note(
                actor,
                "flyout",
                f"selector={selector}",
                "default" if parameter == NO_ACTOR else "parameter",
            )
        elif op in MOTION:
            self.motion(op, b)
        elif op == wire.OP_MOVE_TO and n >= 9:
            self.note(self.slots.get(b[0]), "motion", "move")
        elif op == wire.OP_SRV_MOVE and n >= 14:
            self.note(self.slots.get(b[0]), "motion", "server_move", f"flag={b[13]}")
        elif op == Op.ORBIT and n >= 32:
            actor, center = _word(b), _word(b, 12)
            self.orbits[actor] = center
            self.note(actor, "orbit", "start", "center=" + self.role(actor, center))
            self.note(
                center,
                "orbit",
                "center",
                "satellite=" + self.role(center, actor),
                f"locator={_word(b, 16):08x}",
                follow="orbit",
            )
        elif op == Op.ORBIT_END and n >= 16:
            actor = _word(b)
            self.note(actor, "orbit", "end")
            self.note(self.orbits.pop(actor, None), "orbit", "center_end")
        elif op == wire.OP_CREATE_ZONE and n >= 25:
            handle, source, anchor = struct.unpack_from(">III", b)
            self.zones[handle] = (source, "circle")
            self.note(
                source,
                "zone",
                "circle",
                "anchor=" + self.role(source, anchor),
                f"flag={b[24]}",
                follow="zone/circle",
            )
        elif op == Op.RECT_ZONE and n >= 24:
            handle, owner = struct.unpack_from(">II", b)
            self.zones[handle] = (owner, "rectangle")
            self.note(owner, "zone", "rectangle", follow="zone/rectangle")
        elif op == Op.END_ZONE and n >= 4:
            zone = self.zones.pop(_word(b), None)
            if zone:
                self.note(zone[0], "zone", "end", zone[1])
        elif op == wire.OP_MOD_VIS and n >= 8:
            self.note(
                _word(b),
                "visibility",
                f"index={b[4]}",
                f"state={b[5]}",
                f"masks={b[6:8].hex()}",
            )
        elif op == Op.AGGRO and n >= 8 and b[6] == 1:
            self.note(self.slots.get(b[1]), "aggro", "targeted")
        elif op == wire.OP_ACTOR_DEATH and n >= 8:
            victim, killer = struct.unpack_from(">II", b)
            self.note(victim, "death", "killer=" + self.role(victim, killer))
            self.note(killer, "kill", "victim=" + self.role(killer, victim))
            self.recent.pop(victim, None)
        elif op in STATES and n >= 4:
            actor = _word(b)
            self.note(actor, "state", STATES[op])
            if op in (wire.OP_ACTOR_DEAD, wire.OP_ACTOR_RESPAWN):
                self.recent.pop(actor, None)
        elif op == Op.ANNOUNCE and n >= 24:
            recipient, subject, key, *args = struct.unpack_from(">6I", b)
            available = "".join("1" if a != NO_ACTOR else "0" for a in args)
            self.note(
                subject,
                "announcement",
                f"key={key:08x}",
                "args=" + available,
                "recipient=" + self.role(subject, recipient),
            )
        elif op == Op.LEVEL and n >= 8:
            self.note(_word(b), "level", f"operand={_word(b, 4)}")
        elif op == Op.GRANT and n >= 8:
            self.note(_word(b), "grant", f"ability={_word(b, 4)}")
        elif op == Op.TALENT and n >= 6:
            self.note(_word(b), "talent", f"selection={b[4]}", f"level={b[5]}")
        elif op == Op.BUILD_PATH and n >= 5:
            self.note(_word(b), "build", f"path={b[4]}")
        elif op in (
            Op.BUY,
            Op.SELL,
            wire.OP_ITEM_GRANT,
            Op.CONSUME,
            wire.OP_ITEM_ACTIVATED,
        ):
            self.item(op, b)


def collect(events, *, aral=False) -> dict[tuple[str, ...], int]:
    """Count normalized features of an ordered, single-match (opcode, body) stream.

    aral=True selects the truncated six-seat iOS captures. Local ARAL VGRs
    use full declarations like other replays and should leave this off.
    """
    scan = _Scan(aral)
    for scan.index, (op, body) in enumerate(events):
        scan.packet(op, body)
    return dict(scan.counts)

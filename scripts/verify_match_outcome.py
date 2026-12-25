"""Check match outcomes against witnessed damage, deaths and surrender votes."""

from collections import Counter
from copy import deepcopy
from dataclasses import dataclass, field
from enum import IntEnum
import math
import struct

from hero_event_report import (
    ARAL_SCENE,
    OP_CRYSTAL_SHATTERED,
    OP_LEVEL_UP,
    SCENE_SETTINGS,
)
from verify_passive_income import ARAL as ARAL_INCOME
from verify_wire_contract import (
    BUFF_PREFIX,
    MINION_TEMPLATES,
    NORMAL_SIGHT,
    OP_ACTOR_DEATH,
    OP_ACTOR_RESPAWN,
    OP_APPLY_BUFF_COMPACT,
    OP_APPLY_BUFF_EXTENDED,
    OP_ENTITY_SPAWN,
    OP_HEALTH_IMPACT,
    OP_HERO_SPAWN,
    OP_ITEM_ACTIVATED,
    OP_ITEM_GRANT,
    OP_MATCH_SETTINGS,
    OP_MOD_ATTR,
    OP_MOD_RES,
    OP_MOD_VIS,
    OP_RESPAWN_TIMER,
    RISE_SOLO_MODE,
    TURRET_TEMPLATES,
)

CRYSTAL_TEAM = {292: 1, 293: 2, 295: 1, 296: 2}
RISE_ARMORY = 297
# c65272bb ends by surrender before a player damages the base. Hosted Rise
# records armories and crystals in the personal structure column as well.
RISE_STRUCTURES = TURRET_TEMPLATES | {295, 296, RISE_ARMORY}
CAPTURED_BLACKCLAW = 333
# Captured Blackclaw contributes to the simulation's minion damage totals
# but also has spell impacts. Only lane minions establish the type-4 rule.
STRUCTURE_MINIONS = MINION_TEMPLATES | {CAPTURED_BLACKCLAW}
MINION_IMPACT = 4
IMPACT_TYPE_OFFSET = 14
HEALTH_IMPACT = struct.Struct(">IIf")
START_MATCH = 0x03EF
RESPAWN_TIMER = struct.Struct(">If")
WORLD_CLOCK = 0x0451
SET_SIMULATION_SPEED = 0x0476
SURRENDER_BOARD = 0x0473
SURRENDER_ACTORS = struct.Struct(">f16I")
SURRENDER_CAPACITY = 16
SURRENDER_VOTES_OFFSET = SURRENDER_ACTORS.size
SURRENDER_COOLDOWNS_OFFSET = SURRENDER_VOTES_OFFSET + SURRENDER_CAPACITY
SURRENDER_STATE_OFFSET = SURRENDER_COOLDOWNS_OFFSET + 4 * SURRENDER_CAPACITY
SURRENDER_WIDTHS = (151, 155, 158)
REPORT = 0x048D
RESULT = 0x03F1
RATIO_OFFSET = 0x63C
AUX_OFFSET = 0x590
REPORT_SIZE = 1614
RATIOS = struct.Struct(">4f")
PLAYER_IDS = struct.Struct(">16I")
PLAYER_TEAMS_OFFSET = 0x40
PLAYER_DAMAGE_OFFSET = 0x60
FARM_OFFSET = 0x1E0
JUNGLE_FARM_OFFSET = 0x200
WORTH_OFFSET = 0x220
COUNTER_JUNGLE_OFFSET = 0x240
TURRET_DEATHS_OFFSET = 0x260
CAMERA_USES_OFFSET = 0x270
INTERACTIONS_OFFSET = 0x2C0
FIRST_OBJECTIVES_OFFSET = 0x5FC
TEAM_IDS_OFFSET = 0x62C
DRAGON_CAPTURES_OFFSET = 0x636
FINAL_TOWERS_OFFSET = 0x63A
ENTITY_OWNER_OFFSET = 112
ENTITY_TEAM_OFFSET = 121
SCOUT_CAMERA = 392
VISION_TOTEM = 526
VISION_TOTEM_AURA = 287
BRUSH_SIGHT = 3
STEALTH_BIT = 4
TRUE_SIGHT = 7
SETTLED_CAMERA_SIGHT = {NORMAL_SIGHT: NORMAL_SIGHT, BRUSH_SIGHT: TRUE_SIGHT}
VISIBILITY = struct.Struct(">I4B")
ACTOR_ID = struct.Struct(">I")
POINT_ACTIVATION = 1
ITEM_GRANT = struct.Struct(">III")
ITEM_ACTIVATION = struct.Struct(">II12xB")
CAMERA_GOLD = bytes.fromhex("40a00000060000000000")
SPAWN_ECONOMY = struct.Struct(">290x2f")
HERO_KILLS = 41
GOLD = 6
CREEPS = 14
RESOURCE = struct.Struct(">IfBB")
ATTRIBUTE = struct.Struct(">I4xfB")
PASSIVE_TENTHS = {ARAL_INCOME[0].gold: 10, ARAL_INCOME[1].gold: 1}
U16 = struct.Struct(">H")
FIVE_MINUTE_INCOME = 2700
TEN_MINUTE_INCOME = 5700
MILESTONE_CLOCKS = {300.0: FIVE_MINUTE_INCOME, 600.0: TEN_MINUTE_INCOME}
MILESTONES = (
    (FIVE_MINUTE_INCOME, 0x5DC, 0x62E),
    (TEN_MINUTE_INCOME, 0x5EC, 0x632),
)
AMBIENT_OFFSET = 0x1A0
AMBIENT_PAYOUT = 44
PAYOUT_PREFIX = struct.Struct(">I6xIHHf")
PLAYER_DAMAGE_COLUMNS = ("hero", "weapon", "crystal", "true", "tower")
PLAYER_COLUMN = struct.Struct(">16f")
F32 = struct.Struct(">f")
ARAL_PLAYERS = 6
RISE_PLAYERS = 10
AUXILIARY = struct.Struct(">19I")
SOURCES = ("tower_other", "tower_minion", "crystal_other", "crystal_minion")
COLUMNS = (
    "recording",
    "winner",
    "reason",
    "crystal_loser",
    "shatter",
    "statistics",
    "result",
    "minion_hits_after_death",
    *SOURCES,
    *("reported_" + key for key in SOURCES),
    "auxiliary",
)


class Reason(IntEnum):
    CRYSTAL = 0
    SURRENDER = 2


class SurrenderPhase(IntEnum):
    IDLE = 0
    OPEN = 1
    PASSED = 2
    FAILED = 3


class Vote(IntEnum):
    NONE = 0
    YES = 1
    NO = 2
    ABSTAIN = 3


@dataclass(frozen=True)
class PassedBallot:
    team: int
    actors: frozenset[int]

    @classmethod
    def read(cls, body, aral):
        if len(body) not in SURRENDER_WIDTHS:
            raise ValueError("invalid 0473 board size")
        team, phase, count = body[SURRENDER_STATE_OFFSET : SURRENDER_STATE_OFFSET + 3]
        if phase != SurrenderPhase.PASSED:
            return None
        if team not in (1, 2) or not 1 <= count <= SURRENDER_CAPACITY:
            raise ValueError("invalid passed 0473 team or count")
        # ARAL 01 #43041 and 02 #26276. Entries beyond count contain
        # unrelated bytes. Only the first three rows belong to the poll.
        deadline, *slots = SURRENDER_ACTORS.unpack_from(body)
        if not math.isfinite(deadline) or deadline < 0:
            raise ValueError("invalid passed 0473 deadline")
        for i in range(count):
            offset = SURRENDER_COOLDOWNS_OFFSET + i * F32.size
            (cooldown,) = F32.unpack_from(body, offset)
            if not math.isfinite(cooldown) or cooldown < 0:
                raise ValueError("invalid passed 0473 cooldown")
        actors = frozenset(slots[:count])
        votes = body[SURRENDER_VOTES_OFFSET : SURRENDER_VOTES_OFFSET + count]
        if len(actors) != count or actors.intersection((0, 0xFFFFFFFF)):
            raise ValueError("invalid passed 0473 voters")
        if Vote.YES not in votes or any(v > Vote.ABSTAIN for v in votes):
            raise ValueError("invalid passed 0473 votes")
        if aral and (
            count != ARAL_PLAYERS // 2
            or any(v not in (Vote.YES, Vote.ABSTAIN) for v in votes)
        ):
            raise ValueError("invalid passed ARAL 0473 ballot")
        return cls(team, actors)

    def check_roster(self, report):
        team = {
            actor
            for i, actor in enumerate(PLAYER_IDS.unpack_from(report))
            if report[PLAYER_TEAMS_OFFSET + i] == self.team
            and actor not in (0, 0xFFFFFFFF)
        }
        if self.actors != team:
            raise ValueError("passed 0473 voters disagree with 048D team")


@dataclass
class Milestone:
    worth: Counter = field(default_factory=Counter)
    levels: Counter = field(default_factory=Counter)
    kills: Counter = field(default_factory=Counter)
    farm: Counter = field(default_factory=Counter)
    towers: Counter = field(default_factory=Counter)


@dataclass
class PeerEvents:
    """Events witnessed in the other team's live deliveries under fog."""

    hits_before: dict[int, list[bytes]] = field(default_factory=dict)
    camera_uses: Counter = field(default_factory=Counter)


def verify_towers(body, fallen):
    team_ids = body[TEAM_IDS_OFFSET : TEAM_IDS_OFFSET + 2]
    if sorted(team_ids) != [1, 2]:
        raise ValueError("invalid 048D team IDs")
    for idx, team in enumerate(team_ids):
        if body[FINAL_TOWERS_OFFSET + idx] != fallen[team]:
            raise ValueError(f"048D team {team} turret count disagrees with 0430")
    return team_ids


@dataclass
class CameraDeclaration:
    """A device first seen without a matching 044C in this player's view."""

    owner: int
    team: int
    aura: bool = False
    revealed: bool | None = None

    def observe(self, op, body):
        if self.revealed is not None:
            return
        if op == OP_APPLY_BUFF_COMPACT:
            _, source, _, _, definition = BUFF_PREFIX.unpack_from(body)
            if source == self.owner and definition == VISION_TOTEM_AURA:
                self.aura = True
        elif op == OP_MOD_VIS:
            _, viewer, required, mask, auxiliary = VISIBILITY.unpack_from(body)
            if viewer == 3 - self.team:
                # Sight::current starts with zero auxiliary sight at birth (`state=1, aux=0`).
                # Official ARAL captures (`ff8a37e1` #18987/#19002/#19376/#19808, `8033dd36`
                # #3767/#4059/#5212/#5722) expose settled cameras via dual-layer
                # `(mask | auxiliary) & required == required` (e.g. `[0/1/3/7, 7]` or `[3/7, 0]`
                # in brush, `[4/5, 1]` or `[7, 0]` once stealthed on open ground).
                base_sight = required & ~STEALTH_BIT
                settled_aux = SETTLED_CAMERA_SIGHT.get(base_sight)
                valid_aux = auxiliary == settled_aux or (
                    auxiliary == 0
                    and (base_sight == BRUSH_SIGHT or bool(required & STEALTH_BIT))
                )
                self.revealed = (
                    self.aura
                    and settled_aux is not None
                    and valid_aux
                    and ((mask | auxiliary) & required) == required
                )
            elif viewer > 3 - self.team:
                self.revealed = False


@dataclass
class AralScore:
    """Follow a full stream, including income between the two milestone ticks."""

    viewer: int | None = None
    current: Milestone = field(default_factory=Milestone)
    pulses: Counter = field(default_factory=Counter)
    snapshots: dict = field(default_factory=dict)
    camera_rewards: Counter = field(default_factory=Counter)
    items: dict = field(default_factory=dict)
    camera_uses: Counter = field(default_factory=Counter)
    pending_uses: Counter = field(default_factory=Counter)
    cameras: dict[int, CameraDeclaration | None] = field(default_factory=dict)

    def camera_spawn(self, device, body):
        if device in self.cameras:
            camera = self.cameras[device]
            if camera and camera.revealed is None:
                camera.revealed = False
            return
        # A camera can be declared again after leaving fog. Match the first
        # declaration by owner. The two positions differ in 18/48 originals.
        self.cameras[device] = None
        if len(body) <= ENTITY_TEAM_OFFSET or device in self.current.worth:
            return
        (owner,) = ACTOR_ID.unpack_from(body, ENTITY_OWNER_OFFSET)
        if self.pending_uses[owner]:
            self.pending_uses[owner] -= 1
        elif any(
            actor == owner and template == VISION_TOTEM
            for (actor, _), template in self.items.items()
        ):
            self.cameras[device] = CameraDeclaration(owner, body[ENTITY_TEAM_OFFSET])

    def observe(self, op, body):
        current = self.current
        if op == OP_HERO_SPAWN:
            (actor,) = struct.unpack_from(">I", body, 8)
            gold, level = SPAWN_ECONOMY.unpack_from(body)
            current.worth.setdefault(actor, gold)
            current.levels.setdefault(actor, level)
        elif op == WORLD_CLOCK:
            # Live host clocks follow the tick's income. A keyframe may
            # instead announce that same tick before its payments arrive.
            (seconds,) = F32.unpack_from(body)
            elapsed = MILESTONE_CLOCKS.get(seconds)
            if (
                elapsed is not None
                and elapsed not in self.snapshots
                and len(current.worth) == ARAL_PLAYERS
                and all(self.pulses[a] == elapsed for a in current.worth)
            ):
                self.snapshots[elapsed] = deepcopy(current)
        elif op == OP_ITEM_GRANT:
            actor, template, instance = ITEM_GRANT.unpack_from(body)
            self.items[actor, instance] = template
        elif op == OP_ITEM_ACTIVATED:
            actor, instance, mode = ITEM_ACTIVATION.unpack_from(body)
            # The same instance number is valid for different players.
            # Scout Traps also use point activation but never add a camera.
            if (
                mode == POINT_ACTIVATION
                and self.items.get((actor, instance)) == VISION_TOTEM
            ):
                self.camera_uses[actor] += 1
                self.pending_uses[actor] += 1
        elif op in (OP_APPLY_BUFF_COMPACT, OP_MOD_VIS):
            (actor,) = ACTOR_ID.unpack_from(body)
            if camera := self.cameras.get(actor):
                camera.observe(op, body)
        elif op == OP_MOD_ATTR:
            actor, delta, stat = ATTRIBUTE.unpack_from(body)
            if actor in current.worth and stat == HERO_KILLS:
                current.kills[actor] += delta
        elif op == OP_LEVEL_UP:
            actor, delta = struct.unpack_from(">II", body)
            if actor in current.worth:
                current.levels[actor] += delta
        elif op == OP_MOD_RES:
            actor, amount, resource, mode = RESOURCE.unpack_from(body)
            if mode or actor not in current.worth:
                return
            if resource == CREEPS:
                current.farm[actor] += amount
            elif resource == GOLD and amount > 0:
                if body[4:] == CAMERA_GOLD and self.camera_rewards[actor]:
                    self.camera_rewards[actor] -= 1
                # Original 0451 timestamps miss the exact boundaries.
                # In those streams use the next 041D as the upper bound
                # so a last hit late in second 299 still counts.
                if step := PASSIVE_TENTHS.get(body[4:]):
                    elapsed = self.pulses[actor]
                    if (
                        elapsed in (FIVE_MINUTE_INCOME, TEN_MINUTE_INCOME)
                        and elapsed not in self.snapshots
                    ):
                        self.snapshots[elapsed] = deepcopy(current)
                    self.pulses[actor] += step
                current.worth[actor] += amount

    def check(self, body, private_uses):
        if +self.camera_rewards:
            raise ValueError(f"missing 041D camera bounty for {+self.camera_rewards}")
        actors = PLAYER_IDS.unpack_from(body)
        teams = {
            actor: body[PLAYER_TEAMS_OFFSET + i]
            for i, actor in enumerate(actors)
            if actor in self.current.worth
        }
        if len(teams) != ARAL_PLAYERS or set(teams.values()) != {1, 2}:
            raise ValueError("invalid ARAL 048D roster")
        # ARAL has no jungle. Even the 35 recorded turret losses leave
        # all six first-objective time columns clear for both teams.
        if any(body[FIRST_OBJECTIVES_OFFSET:TEAM_IDS_OFFSET]):
            raise ValueError("unexpected ARAL 048D first objective time")
        if any(body[DRAGON_CAPTURES_OFFSET:FINAL_TOWERS_OFFSET]):
            raise ValueError("unexpected ARAL 048D dragon capture")
        team_ids = verify_towers(body, self.current.towers)
        for elapsed, means, counts in MILESTONES:
            state = self.snapshots.get(elapsed, Milestone())
            for idx, team in enumerate(team_ids):
                members = [a for a, side in teams.items() if side == team]
                if len(members) != 3:
                    raise ValueError("uneven ARAL team")
                for offset, column in [(means, state.worth), (means + 8, state.levels)]:
                    expected = sum(column[a] for a in members) / len(members)
                    if (
                        F32.pack(expected)
                        != body[offset + 4 * idx : offset + 4 * idx + F32.size]
                    ):
                        raise ValueError(f"048D team {team} average at {offset:#x}")
                if (
                    body[counts + idx] != sum(state.kills[a] for a in members)
                    or body[counts + 2 + idx] != state.towers[team]
                ):
                    raise ValueError(f"048D team {team} kill counts at {counts:#x}")
        five = self.snapshots.get(FIVE_MINUTE_INCOME, Milestone())
        revealed = Counter(
            camera.owner
            for camera in self.cameras.values()
            if camera
            and camera.revealed
            and teams.get(camera.owner) == camera.team
            and teams.get(self.viewer) == 3 - camera.team
        )
        for i, actor in enumerate(actors):
            if actor in teams:
                for offset in (JUNGLE_FARM_OFFSET, COUNTER_JUNGLE_OFFSET):
                    if U16.unpack_from(body, offset + i * U16.size)[0]:
                        raise ValueError(
                            f"unexpected ARAL 048D jungle farm for {actor} at {offset:#x}"
                        )
                uses = self.camera_uses[actor] + revealed[actor] + private_uses[actor]
                if body[CAMERA_USES_OFFSET + i] != min(uses, 255):
                    raise ValueError(
                        f"048D player {actor} camera count disagrees with "
                        f"{self.camera_uses[actor]} activations, "
                        f"{revealed[actor]} reveals and {private_uses[actor]} private uses"
                    )
                for offset, column in [
                    (FARM_OFFSET, five.farm),
                    (WORTH_OFFSET, five.worth),
                ]:
                    (actual,) = U16.unpack_from(body, offset + i * U16.size)
                    if actual != int(column[actor]):
                        raise ValueError(
                            f"048D player {actor} five-minute value at {offset:#x}"
                        )


def accumulate(current, hit):
    # Native totals round to binary32 after every hit. Across seven complete
    # ARAL matches this reconstructs all 28 shared counters bit for bit.
    return F32.unpack(F32.pack(current - hit))[0]


def add_hero_damage(totals, value, school):
    totals[0] = accumulate(totals[0], value)
    if school <= 2:
        totals[1 + school] = accumulate(totals[1 + school], value)


def verify_players(body, impacts):
    actors = PLAYER_IDS.unpack_from(body)
    if any(actors.count(actor) != 1 for actor in impacts):
        raise ValueError("048D player list does not match the declared roster")
    rates = PLAYER_COLUMN.unpack_from(body, INTERACTIONS_OFFSET)
    for slot, actor in enumerate(actors):
        # c65272bb 1517 and 1521 interacted only with jungle monsters.
        # Neither hero damage nor the raw hit count determines the rate.
        if not math.isfinite(rates[slot]) or rates[slot] < 0:
            raise ValueError(f"invalid 048D interaction rate at slot {slot}")
        if actor in (0, 0xFFFFFFFF) and rates[slot] != 0:
            raise ValueError(f"048D interaction rate for empty slot {slot}")
        if actor not in impacts:
            continue
        for column, label in enumerate(PLAYER_DAMAGE_COLUMNS):
            offset = PLAYER_DAMAGE_OFFSET + column * PLAYER_COLUMN.size
            actual = PLAYER_COLUMN.unpack_from(body, offset)[slot]
            expected = impacts[actor][column]
            # Simultaneous hits can be delivered in a different order.
            if not math.isclose(actual, expected, abs_tol=0.001, rel_tol=1e-6):
                raise ValueError(
                    f"player {actor} {label} in 048D = {actual}, 041E sum = {expected}"
                )


def aral_interactions(rows, report_time, report):
    """Infer integer counts only from an existing full, timed ARAL report."""
    rates = {
        actor: rate
        for actor, rate in zip(
            PLAYER_IDS.unpack_from(report),
            PLAYER_COLUMN.unpack_from(report, INTERACTIONS_OFFSET),
            strict=True,
        )
        if actor not in (0, 0xFFFFFFFF) and rate > 0
    }
    if not rates:
        return {}
    start = None
    pending = set()
    seconds = Counter()
    for t, op, body in rows:
        if op == REPORT:
            break
        if op == START_MATCH:
            if start is not None:
                raise ValueError("duplicate ARAL 03EF")
            start = t
        if op not in (OP_ACTOR_DEATH, OP_RESPAWN_TIMER, OP_ACTOR_RESPAWN):
            continue
        (actor,) = ACTOR_ID.unpack_from(body)
        if actor not in rates:
            continue
        if op == OP_ACTOR_DEATH:
            if actor in pending:
                raise ValueError(f"missing first 0433 for {actor}")
            pending.add(actor)
        elif actor in pending:
            if op != OP_RESPAWN_TIMER:
                raise ValueError(f"missing first 0433 for {actor}")
            _, duration = RESPAWN_TIMER.unpack_from(body)
            if not math.isfinite(duration) or duration <= 0:
                raise ValueError(f"invalid initial 0433 for {actor}")
            # Charge the full initial timer on death, even if the report
            # arrives before respawn. Later 0433 rows refresh the countdown.
            pending.remove(actor)
            seconds[actor] += duration
    if pending or start is None:
        raise ValueError("incomplete ARAL interaction clock")
    counts = {}
    clocks = []
    for actor, rate in rates.items():
        # Arrival times locate the nearest integer. The independent
        # binary32 rates must then recover one common match clock.
        if not math.isfinite(rate):
            raise ValueError(f"invalid 048D interaction rate for {actor}")
        count = round(rate * (report_time - start - seconds[actor]) / 60)
        if count <= 0:
            raise ValueError(f"invalid ARAL interaction count for {actor}")
        counts[actor] = count
        clocks.append(60 * count / rate + seconds[actor])
    if not math.isclose(min(clocks), max(clocks), rel_tol=1e-6):
        raise ValueError("048D interaction rates disagree on ARAL match time")
    return counts


def verify_ambient(body, payouts):
    # Buff 44 contains the unrounded award. A reconnect can repeat a
    # still-active instance. Buff 45 rounds up and is not a wallet delta.
    actors = PLAYER_IDS.unpack_from(body)
    column = PLAYER_COLUMN.unpack_from(body, AMBIENT_OFFSET)
    totals = {}
    for (actor, _), value in payouts.items():
        totals[actor] = totals.get(actor, 0.0) + value
    if not totals.keys() <= set(actors):
        raise ValueError("048D missing ambient gold recipient")
    for actor, value in zip(actors, column, strict=True):
        if actor in (0, 0xFFFFFFFF):
            continue
        expected = totals.get(actor, 0.0)
        if value != expected:
            raise ValueError(
                f"player {actor} ambient gold in 048D = {value}, 043F/44 sum = {expected}"
            )


def verify(records, preview=False, *, peers=None):
    # Retain the type after death. Projectiles may outlive the releasing actor.
    templates = {}
    players = {}
    turret_teams = {}
    rise_towers = Counter()
    turret_deaths = Counter()
    aral = viewer = None
    rise = False
    payouts = {}
    fallen_minions = set()
    late_hits = 0
    damage = [0.0] * len(SOURCES)
    dead = []
    reported = ("",) * len(SOURCES)
    auxiliary = ""
    passed = None
    shatter = report = result = 0
    for ordinal, (op, size, body) in enumerate(records, 1):
        # Keep packet ordinals in the recorded receiver's stream. Peer
        # damage still rounds to binary32 at its own simulation tick.
        if peers is not None and aral is not None:
            for hit in peers.hits_before.get(ordinal, ()):
                _, source, value = HEALTH_IMPACT.unpack_from(hit)
                add_hero_damage(players[source], value, hit[IMPACT_TYPE_OFFSET])
        if op == OP_MATCH_SETTINGS and not preview and len(body) >= ACTOR_ID.size:
            (viewer,) = ACTOR_ID.unpack_from(body)
        if op == SCENE_SETTINGS and not preview:
            if body.startswith(ARAL_SCENE) and aral is None:
                aral = AralScore(viewer=viewer)
            if body.startswith(RISE_SOLO_MODE):
                rise = True
        if aral is not None:
            aral.observe(op, body)
        if op == OP_ENTITY_SPAWN:
            template, actor = struct.unpack_from(">I4xI", body)
            templates[actor] = template
            if template in TURRET_TEMPLATES and (aral is not None or rise):
                turret_teams[actor] = body[ENTITY_TEAM_OFFSET]
            if template == SCOUT_CAMERA and aral is not None:
                aral.camera_spawn(actor, body)
            fallen_minions.discard(actor)
        elif op == OP_HERO_SPAWN:
            (actor,) = struct.unpack_from(">I", body, 8)
            players.setdefault(actor, [0.0] * len(PLAYER_DAMAGE_COLUMNS))
        elif (
            op == OP_APPLY_BUFF_EXTENDED
            and not preview
            and len(body) >= PAYOUT_PREFIX.size
        ):
            actor, instance, definition, stacks, amount = PAYOUT_PREFIX.unpack_from(
                body
            )
            if definition == AMBIENT_PAYOUT:
                if stacks != 1 or not math.isfinite(amount) or amount <= 0:
                    raise ValueError(f"invalid ambient payout at {ordinal}")
                if payouts.setdefault((actor, instance), amount) != amount:
                    raise ValueError(f"changed ambient payout at {ordinal}")
        elif op == OP_HEALTH_IMPACT:
            target, source, value = HEALTH_IMPACT.unpack_from(body)
            if value < 0 and source in fallen_minions:
                late_hits += 1
                if body[IMPACT_TYPE_OFFSET] != MINION_IMPACT:
                    raise ValueError(
                        f"lost minion impact type after death at {ordinal}"
                    )
            template = templates.get(target)
            if template in TURRET_TEMPLATES or template in CRYSTAL_TEAM:
                if not math.isfinite(value):
                    raise ValueError(f"non-finite structure impact at {ordinal}")
                if value < 0:
                    slot = 2 * (template in CRYSTAL_TEAM) + (
                        templates.get(source) in STRUCTURE_MINIONS
                    )
                    damage[slot] = accumulate(damage[slot], value)
            if value < 0 and source in players and source != target:
                totals = players[source]
                if target in players:
                    add_hero_damage(totals, value, body[IMPACT_TYPE_OFFSET])
                elif template in (RISE_STRUCTURES if rise else TURRET_TEMPLATES):
                    totals[4] = accumulate(totals[4], value)
        elif op == OP_ACTOR_DEATH:
            (actor,) = struct.unpack_from(">I", body)
            template = templates.get(actor)
            if actor in players and not preview and not (aral is not None and shatter):
                (finisher,) = struct.unpack_from(">I", body, 4)
                if templates.get(finisher) in TURRET_TEMPLATES:
                    turret_deaths[actor] += 1
            if actor in turret_teams:
                towers = aral.current.towers if aral is not None else rise_towers
                towers[3 - turret_teams[actor]] += 1
            if aral is not None and template == SCOUT_CAMERA and not shatter:
                (finisher,) = struct.unpack_from(">I", body, 4)
                if finisher in players:
                    aral.camera_rewards[finisher] += 1
            if template in MINION_TEMPLATES:
                fallen_minions.add(actor)
            if template in CRYSTAL_TEAM:
                if aral is not None and (not shatter or report):
                    raise ValueError(
                        f"ARAL crystal death outside 0452–048D at {ordinal}"
                    )
                dead.append(CRYSTAL_TEAM[template])
        elif op == OP_CRYSTAL_SHATTERED:
            if shatter or body != bytes(6):
                raise ValueError(f"invalid crystal shatter at {ordinal}")
            shatter = ordinal
        elif op == SET_SIMULATION_SPEED and aral is not None and shatter and not result:
            raise ValueError(f"ARAL 0476 during crystal settlement at {ordinal}")
        elif op == SURRENDER_BOARD and not preview:
            ballot = PassedBallot.read(body, aral is not None)
            if ballot is not None:
                if report or (passed is not None and passed != ballot):
                    raise ValueError("late or conflicting passed 0473 ballot")
                passed = ballot
        elif op == REPORT:
            if report or size != REPORT_SIZE + 2:
                raise ValueError(f"invalid statistics at {ordinal}")
            report = ordinal
            if not preview:
                if passed is not None:
                    passed.check_roster(body)
                if rise and len(players) != RISE_PLAYERS:
                    raise ValueError("invalid Rise 048D roster")
                if rise or len(players) == ARAL_PLAYERS:
                    verify_players(body, players)
                for i, actor in enumerate(PLAYER_IDS.unpack_from(body)):
                    observed = body[TURRET_DEATHS_OFFSET + i]
                    if actor in players and observed != min(turret_deaths[actor], 255):
                        raise ValueError(
                            f"048D player {actor} turret deaths = {observed}, "
                            f"0430 tower finishes = {turret_deaths[actor]}"
                        )
                if aral is not None:
                    aral.check(body, peers.camera_uses if peers is not None else Counter())
                elif rise:
                    verify_towers(body, rise_towers)
                verify_ambient(body, payouts)
                reported = RATIOS.unpack_from(body, RATIO_OFFSET)
                auxiliary = ",".join(map(str, AUXILIARY.unpack_from(body, AUX_OFFSET)))
        elif op == RESULT:
            if result or not report or report != ordinal - 1:
                raise ValueError("expected one consecutive 048D/03F1")
            result = ordinal
            winner, code, reserved = struct.unpack(">IBB", body)
            reason = Reason(code)
            if winner not in (1, 2) or reserved:
                raise ValueError("invalid winner or padding")
    if not result:
        raise ValueError("missing result")
    # An opposing receiver can miss the ballot entirely (Solo c65272bb).
    if passed is not None and (reason != Reason.SURRENDER or winner == passed.team):
        raise ValueError("passed 0473 ballot disagrees with 03F1 result")
    if reason == Reason.CRYSTAL:
        if not 0 < shatter < report or dead != [3 - winner]:
            raise ValueError(f"crystal death {dead} inconsistent with winner {winner}")
    elif shatter or dead:
        raise ValueError("crystal shattered in a surrender")
    if not preview:
        for label, actual, expected in zip(SOURCES, reported, damage, strict=True):
            if not math.isclose(actual, expected, abs_tol=0.001, rel_tol=1e-6):
                raise ValueError(f"{label} in 048D = {actual}, 041E sum = {expected}")
    return (
        winner,
        reason.name.lower(),
        dead[0] if dead else "",
        shatter or "",
        report,
        result,
        late_hits,
        *damage,
        *reported,
        auxiliary,
    )

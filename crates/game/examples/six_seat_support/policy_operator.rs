//! Policy operator for `six_seat_client --ai-plan-out`.
//!
//! Each owned seat is played by the repository's built-in hero policy
//! (`halcyon_sim::World::evaluate_hero_policy`). The policy reads a per-seat
//! mirror world fed only from its own game socket; the
//! mirror is never stepped, so nothing in it is a local simulation of the
//! remote match. Every field the policy reads is either observed from those
//! sockets, inferred from this operator's own accepted sends, or left at the
//! mirror's initial value and reported as unsupported in the journal.

use super::{Action, PLAYERS};
use halcyon_game::operator::{AbilityRequestInput, ability_learn_request, primary_ability_request};
use halcyon_protocol::{
    ActorResource, EntitySpawnBody, Fields, HeroSpawnBody, Message, Opcode, PositionBody,
    ResourceChange,
};
use halcyon_sim::{
    AbilitySlot, BlitzTalentSlot, CastTarget, Command, HeroPolicyDecision, Kind, Position, TICK_HZ,
    World, WorldRules, map_blitz::BlitzVariant,
};
use serde::Serialize;

/// Policy evaluation cadence per seat.
pub const EVALUATION_INTERVAL_MS: u64 = 200;
/// A move within this distance of the last sent move is a repeat.
pub const MOVE_REPEAT_RADIUS: f32 = 0.75;
/// Window in which an identical order or move repeat is suppressed.
pub const ORDER_REPEAT_MS: u64 = 1_500;
/// Window in which another cast of the same selector is suppressed.
pub const CAST_REPEAT_MS: u64 = 1_000;
/// Window in which another identical learn request is suppressed.
pub const LEARN_REPEAT_MS: u64 = 1_000;
/// Window in which another purchase of the same item is suppressed.
pub const BUY_REPEAT_MS: u64 = 2_000;
/// An enemy hero not observed for this long is journaled as stale.
pub const STALE_OBSERVATION_MS: u64 = 1_000;

/// One seat of the native roster, in plan-seat order.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct RosterSeat {
    pub native_actor: u32,
    pub team: u8,
    pub template: u16,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct SeatObservation {
    /// Capture time of the latest observed position.
    pub position_ms: Option<u64>,
    /// Capture time of the latest observed absolute or relative HP update.
    pub hp_ms: Option<u64>,
    /// Capture time of the latest observed spendable gold update.
    pub gold_ms: Option<u64>,
    /// Levels gained from observed `LevelUp` frames.
    pub levels_gained: u32,
    pub alive: bool,
}

/// Native observations the mirror receives but cannot represent.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Unsupported {
    /// Non-hero `EntitySpawn` declarations (lane minions, structures, camps, devices).
    pub non_hero_spawns: u64,
    /// Non-hero actors currently declared and not yet destroyed.
    pub non_hero_live: u64,
    /// Ability cooldown updates for any actor (`CooldownValue`).
    pub cooldown_updates: u64,
    /// Buff applications for any actor.
    pub buff_updates: u64,
    /// Item grants the mirror could not add to an inventory.
    pub unapplied_item_grants: u64,
    /// Upgrade echoes the mirror could not apply as a rank.
    pub unapplied_learns: u64,
}

pub struct SeatMirror {
    world: World,
    pub team: u8,
    pub roster: [RosterSeat; PLAYERS],
    mirror_actor: [u32; PLAYERS],
    pub observed: [SeatObservation; PLAYERS],
    visible: [bool; PLAYERS],
    pub unsupported: Unsupported,
    non_hero: std::collections::HashSet<u32>,
    learned: [u32; PLAYERS],
}

impl SeatMirror {
    /// Builds the Standard Blitz PvP world the native match uses, with the same
    /// heroes and teams, as the host does before its first tick.
    pub fn new(
        team: u8,
        roster: [RosterSeat; PLAYERS],
        heroes: [&str; PLAYERS],
        data: &halcyon_data::GameData,
    ) -> Result<Self, String> {
        let mut world = WorldRules::load(data)?.world(0, PLAYERS as u8);
        if let Some(settings) = halcyon_data::items::StoreSettings::for_queue(
            halcyon_protocol::ce::KnownQueue::BlitzPvpPure,
        ) {
            world.use_catalog_store(settings);
            if let Some(entries) = data.store_for_settings(settings.key()) {
                world.use_item_store(entries);
            }
        }
        world.use_six_human_roster()?;
        world.assign_teams(&roster.map(|seat| seat.team))?;
        for (seat, hero) in heroes.iter().enumerate() {
            world.select_hero(seat, hero, data)?;
        }
        world.use_blitz_variant(BlitzVariant::Standard)?;
        world.install_map_data(data)?;
        let ids: Vec<(u32, u8)> = world
            .entities
            .iter()
            .filter(|e| e.kind == Kind::Hero)
            .map(|e| (e.id, e.team))
            .collect();
        if ids.len() != PLAYERS {
            return Err(format!("mirror built {} heroes", ids.len()));
        }
        let mut mirror_actor = [0; PLAYERS];
        for (seat, &(id, mirror_team)) in ids.iter().enumerate() {
            if mirror_team != roster[seat].team {
                return Err(format!("mirror seat {seat} is on team {mirror_team}"));
            }
            mirror_actor[seat] = id;
            let _ = world.equip_blitz_talent(id, BlitzTalentSlot::NoTalent, 0, None);
            let _ = world.set_named_talent(id, None, data);
        }
        for i in 0..world.entities.len() {
            if let Some(e) = world.entities.get_mut(i)
                && e.kind == Kind::Hero
            {
                // Only the operated team's heroes run as policy actors.
                e.bot = e.team == team;
            }
        }
        Ok(Self {
            world,
            team,
            roster,
            mirror_actor,
            observed: [SeatObservation::default(); PLAYERS],
            visible: [false; PLAYERS],
            unsupported: Unsupported::default(),
            non_hero: Default::default(),
            learned: [0; PLAYERS],
        })
    }

    fn seat_of_native(&self, actor: u32) -> Option<usize> {
        self.roster
            .iter()
            .position(|seat| seat.native_actor == actor)
    }

    fn mirror_index(&self, seat: usize) -> usize {
        let id = self.mirror_actor[seat];
        self.world
            .entities
            .iter()
            .position(|e| e.id == id)
            .expect("mirror hero is permanent")
    }

    /// Plan seat of a mirror actor, if the actor is one of the six heroes.
    pub fn seat_of_mirror(&self, id: u32) -> Option<usize> {
        self.mirror_actor.iter().position(|&actor| actor == id)
    }

    fn place(&mut self, seat: usize, x: f32, z: f32, at_ms: u64) {
        let i = self.mirror_index(seat);
        self.world.entities.set_position(i, Position { x, y: z });
        self.observed[seat].position_ms = Some(at_ms);
    }

    /// Applies one frame that `receiver` (a seat of this mirror's team) received.
    pub fn observe(&mut self, receiver: usize, message: &Message, at_ms: u64) {
        match message.known_opcode() {
            Some(Opcode::RequestUpgradeAbility) => {
                // The host echoes an accepted upgrade on the requesting seat's socket.
                if let Some(&index) = message.body.first()
                    && let Some(slot) =
                        [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C].get(usize::from(index))
                {
                    let id = self.mirror_actor[receiver];
                    if self.world.apply_observed_learn(id, *slot).is_ok() {
                        self.learned[receiver] += 1;
                    } else {
                        self.unsupported.unapplied_learns += 1;
                    }
                }
                return;
            }
            Some(Opcode::ModifyVisibility) => {
                if let Ok(row) = halcyon_protocol::ModifyVisibilityBody::read_body(&message.body)
                    && row.index == self.team + 1
                    && let Some(seat) = self.seat_of_native(row.actor)
                {
                    self.visible[seat] = row.masks[0] & row.state == row.state;
                }
                return;
            }
            Some(Opcode::HeroSpawn) => {
                if let Ok(spawn) = HeroSpawnBody::read_unpadded_or_padded(&message.body)
                    && let Some(seat) = self.seat_of_native(spawn.actor)
                {
                    let row = usize::from(self.team) + 1;
                    let required = spawn.visibility_required[row];
                    self.visible[seat] = spawn.visibility_mask[row] & required == required;
                    self.place(seat, spawn.position[0], spawn.position[2], at_ms);
                    let i = self.mirror_index(seat);
                    if spawn.max_hp.is_finite() && spawn.max_hp > 0.0 {
                        self.world.entities.set_max_hp(i, spawn.max_hp);
                    }
                    if spawn.hp.is_finite() {
                        self.world.entities.set_hp(i, spawn.hp);
                        self.observed[seat].hp_ms = Some(at_ms);
                    }
                    self.observed[seat].alive = spawn.hp > 0.0;
                }
                return;
            }
            Some(Opcode::EntitySpawn) => {
                if let Ok((spawn, _)) = EntitySpawnBody::read_padded(&message.body)
                    && self.seat_of_native(spawn.actor).is_none()
                {
                    self.unsupported.non_hero_spawns += 1;
                    if self.non_hero.insert(spawn.actor) {
                        self.unsupported.non_hero_live += 1;
                    }
                }
                return;
            }
            Some(Opcode::MoveToCorrection) => {
                if let Ok(body) = PositionBody::read_body(&message.body)
                    && let Some(seat) = self.seat_of_native(body.actor)
                {
                    self.place(seat, body.x, body.y, at_ms);
                }
                return;
            }
            Some(Opcode::HealthImpact) => {
                if let Ok(hit) = halcyon_protocol::ImpactBody::read_body(&message.body)
                    && let Some(seat) = self.seat_of_native(hit.target)
                    && hit.operand.is_finite()
                {
                    let i = self.mirror_index(seat);
                    let hp = self.world.entities.hp(i) + hit.operand;
                    let max = self.world.entities.max_hp(i).max(0.0);
                    self.world.entities.set_hp(i, hp.clamp(0.0, max));
                    self.observed[seat].hp_ms = Some(at_ms);
                }
                return;
            }
            Some(Opcode::ModifyActorResource) => {
                if let Some(change) = ResourceChange::read(message)
                    && let Some(seat) = self.seat_of_native(change.actor)
                    && change.value.is_finite()
                {
                    let i = self.mirror_index(seat);
                    let set = change.set_mode != 0;
                    match change.resource() {
                        ActorResource::Hp => {
                            let hp = self.world.entities.hp(i);
                            let hp = if set { change.value } else { hp + change.value };
                            let max = self.world.entities.max_hp(i);
                            self.world.entities.set_hp(i, hp.clamp(0.0, max.max(hp)));
                            self.observed[seat].hp_ms = Some(at_ms);
                        }
                        ActorResource::SpendableGold => {
                            let gold = self.world.entities.gold(i) as f32;
                            let gold = if set {
                                change.value
                            } else {
                                gold + change.value
                            };
                            self.world.entities.set_gold(i, gold.max(0.0) as u32);
                            self.observed[seat].gold_ms = Some(at_ms);
                        }
                        _ => {}
                    }
                }
                return;
            }
            Some(Opcode::DestroyEntity) => {
                if let Ok(Fields::ActorLifecycle { actor, .. }) = message.fields()
                    && self.non_hero.remove(&actor)
                {
                    self.unsupported.non_hero_live -= 1;
                }
                return;
            }
            _ => {}
        }
        match message.fields() {
            Ok(Fields::ActorRelocation { actor, xyz, .. }) => {
                if let Some(seat) = self.seat_of_native(actor) {
                    self.place(seat, xyz[0], xyz[2], at_ms);
                }
            }
            Ok(Fields::Respawn {
                actor, position, ..
            }) => {
                if let Some(seat) = self.seat_of_native(actor) {
                    self.place(seat, position[0], position[2], at_ms);
                    let i = self.mirror_index(seat);
                    let max = self.world.entities.max_hp(i);
                    self.world.entities.set_hp(i, max);
                    self.observed[seat].alive = true;
                }
            }
            Ok(Fields::ActorDeath { victim, .. }) => {
                if let Some(seat) = self.seat_of_native(victim) {
                    let i = self.mirror_index(seat);
                    self.world.entities.set_hp(i, 0.0);
                    self.observed[seat].alive = false;
                    self.observed[seat].hp_ms = Some(at_ms);
                }
            }
            Ok(Fields::CooldownValue { .. } | Fields::CooldownSync { .. }) => {
                self.unsupported.cooldown_updates += 1;
            }
            Ok(Fields::BuffApplication { .. } | Fields::BuffAction { .. }) => {
                self.unsupported.buff_updates += 1;
            }
            Ok(Fields::ItemGrant { actor, item, .. }) => {
                let applied = self.seat_of_native(actor).is_some_and(|seat| {
                    halcyon_sim::BasicItem::from_template(item).is_some_and(|item| {
                        self.world
                            .apply_observed_purchase(self.mirror_actor[seat], item)
                            .is_ok()
                    })
                });
                if !applied {
                    self.unsupported.unapplied_item_grants += 1;
                }
            }
            Ok(Fields::ProgressAction {
                kind: Opcode::LevelUp,
                actor,
                operand,
                ..
            }) => {
                if let Some(seat) = self.seat_of_native(actor) {
                    let i = self.mirror_index(seat);
                    let mut progression = self.world.entities.progression(i);
                    let gained = u8::try_from(operand).unwrap_or(u8::MAX);
                    progression.level = progression.level.saturating_add(gained);
                    progression.skill_points = progression.skill_points.saturating_add(gained);
                    self.world.entities.set_progression(i, progression);
                    self.observed[seat].levels_gained += u32::from(gained);
                }
            }
            _ => {}
        }
    }

    /// Runs the built-in policy once for `seat`'s hero against this mirror.
    ///
    /// `match_ms` is the time since this seat observed `StartMatch`; it is the
    /// only clock the mirror has and is reported as inferred.
    pub fn evaluate(&mut self, seat: usize, match_ms: u64, at_ms: u64) -> Evaluation {
        self.world.tick = match_ms * TICK_HZ / 1000;
        // A roster declaration identifies an opponent before the team has sight.
        // Keep the last observation, but exclude hidden heroes from policy evaluation.
        let mut hidden = Vec::new();
        for other in 0..PLAYERS {
            if self.roster[other].team != self.team && !self.visible[other] {
                let index = self.mirror_index(other);
                hidden.push((index, self.world.entities.hp(index)));
                self.world.entities.set_hp(index, 0.0);
            }
        }
        let result = self.world.evaluate_hero_policy(self.mirror_actor[seat]);
        for (index, hp) in hidden {
            self.world.entities.set_hp(index, hp);
        }
        let stale = |obs: &SeatObservation| {
            obs.position_ms
                .is_none_or(|ms| at_ms.saturating_sub(ms) > STALE_OBSERVATION_MS)
        };
        let mut stale_enemy_seats = Vec::new();
        let mut stale_ally_seats = Vec::new();
        for (other, obs) in self.observed.iter().enumerate() {
            if other != seat && stale(obs) {
                if self.roster[other].team == self.team {
                    stale_ally_seats.push(other);
                } else {
                    stale_enemy_seats.push(other);
                }
            }
        }
        Evaluation {
            mirror_tick: self.world.tick,
            decision: result.ok(),
            error: result.err(),
            own: self.observed[seat],
            ranks_from_echo: self.learned[seat],
            stale_enemy_seats,
            stale_ally_seats,
            unsupported: self.unsupported.clone(),
        }
    }

    /// Encodes one policy command as the request a native client sends.
    ///
    /// Commands without an exact request form are withheld, never translated.
    pub fn encode(&self, seat: usize, command: Command) -> Result<Action, Withheld> {
        let template = self.roster[seat].template;
        let team = self.roster[seat].team;
        match command {
            Command::MoveTo(p) => Ok(Action::Move { x: p.x, z: p.y }),
            Command::Attack(id) => {
                let target_seat = self.seat_of_mirror(id).ok_or(Withheld::TargetNotSeatHero)?;
                if self.roster[target_seat].team == team {
                    return Err(Withheld::AllyAttack);
                }
                if !self.visible[target_seat] {
                    return Err(Withheld::HiddenTarget);
                }
                Ok(Action::Attack { target_seat })
            }
            Command::Cast { slot, target } => {
                let (selector, input) =
                    primary_ability_request(template, slot).ok_or(Withheld::NoAbilityRequest)?;
                match target {
                    CastTarget::Entity(id) => {
                        let target_seat =
                            self.seat_of_mirror(id).ok_or(Withheld::TargetNotSeatHero)?;
                        let ally = self.roster[target_seat].team == team;
                        if !ally && !self.visible[target_seat] {
                            return Err(Withheld::HiddenTarget);
                        }
                        if !input.accepts_target()
                            || (ally && input == AbilityRequestInput::TargetActor)
                        {
                            return Err(Withheld::InputMismatch);
                        }
                        Ok(Action::CastTarget {
                            selector,
                            target_seat,
                        })
                    }
                    CastTarget::Point(p) if input.accepts_point() => Ok(Action::CastPoint {
                        selector,
                        x: p.x,
                        z: p.y,
                    }),
                    CastTarget::Point(_) => Err(Withheld::InputMismatch),
                    CastTarget::SelfCast if input == AbilityRequestInput::SelfOnly => {
                        let p = self.world.entities.position(self.mirror_index(seat));
                        Ok(Action::CastSelf {
                            selector,
                            x: p.x,
                            z: p.y,
                        })
                    }
                    CastTarget::SelfCast => Err(Withheld::AmbiguousSelfCast),
                }
            }
            Command::Learn(slot) => ability_learn_request(template, slot)
                .map(|selector| Action::Learn { selector })
                .ok_or(Withheld::NoLearnRequest),
            Command::Buy(item) => Ok(Action::Buy {
                item: item.template(),
            }),
            Command::Stop => Err(Withheld::Idle),
            _ => Err(Withheld::NoRequestForCommand),
        }
    }
}

/// Policy inputs and output for one evaluation, as journaled.
#[derive(Clone, Debug, Serialize)]
pub struct Evaluation {
    pub mirror_tick: u64,
    pub decision: Option<HeroPolicyDecision>,
    pub error: Option<&'static str>,
    pub own: SeatObservation,
    pub ranks_from_echo: u32,
    pub stale_enemy_seats: Vec<usize>,
    pub stale_ally_seats: Vec<usize>,
    pub unsupported: Unsupported,
}

/// Why a policy intention was not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Withheld {
    /// `Stop`: the policy wants no new order.
    Idle,
    /// The command has no client request form (recall, sell, item activations, devices).
    NoRequestForCommand,
    /// The target is not one of the six seat heroes, so it has no stable role.
    TargetNotSeatHero,
    /// The receiver has no current sight of the opposing hero.
    HiddenTarget,
    /// A basic attack on an ally.
    AllyAttack,
    /// The server catalog has no primary request selector for the slot.
    NoAbilityRequest,
    /// The request selector does not accept this kind of target.
    InputMismatch,
    /// A self cast whose request would be resolved as a point or an ally.
    AmbiguousSelfCast,
    /// Neither learn table accepts this slot for the hero.
    NoLearnRequest,
    /// The operated hero is dead on the native side.
    OwnHeroDead,
    /// Suppressed as a repeat of a recent send (see the `*_REPEAT_*` constants).
    Repeat,
}

/// Which policy output an intention came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentionSource {
    Purchase,
    Learn,
    ActiveItem,
    Order,
}

/// Recent sends used to suppress repeats of the same intention.
#[derive(Default)]
pub struct RepeatGuard {
    order: Option<(Action, u64)>,
    casts: std::collections::HashMap<u8, u64>,
    learns: std::collections::HashMap<u8, u64>,
    buys: std::collections::HashMap<u32, u64>,
}

impl RepeatGuard {
    /// Admits `action` at `at_ms` unless it repeats a recent send; records admissions.
    pub fn admit(&mut self, action: Action, at_ms: u64) -> bool {
        let recent = |last: Option<&u64>, window| last.is_some_and(|&t| at_ms < t + window);
        let admitted = match action {
            Action::Move { x, z } => !matches!(self.order,
                Some((Action::Move { x: lx, z: lz }, t))
                    if at_ms < t + ORDER_REPEAT_MS && (x - lx).hypot(z - lz) < MOVE_REPEAT_RADIUS),
            Action::Attack { .. } => !matches!(self.order,
                Some((last, t)) if last == action && at_ms < t + ORDER_REPEAT_MS),
            Action::CastTarget { selector, .. }
            | Action::CastPoint { selector, .. }
            | Action::CastSelf { selector, .. } => {
                !recent(self.casts.get(&selector), CAST_REPEAT_MS)
            }
            Action::Learn { selector } => !recent(self.learns.get(&selector), LEARN_REPEAT_MS),
            Action::Buy { item } => !recent(self.buys.get(&item), BUY_REPEAT_MS),
            Action::Surrender => true,
        };
        if admitted {
            match action {
                Action::Move { .. } | Action::Attack { .. } => self.order = Some((action, at_ms)),
                Action::CastTarget { selector, .. }
                | Action::CastPoint { selector, .. }
                | Action::CastSelf { selector, .. } => {
                    self.casts.insert(selector, at_ms);
                }
                Action::Learn { selector } => {
                    self.learns.insert(selector, at_ms);
                }
                Action::Buy { item } => {
                    self.buys.insert(item, at_ms);
                }
                Action::Surrender => {}
            }
        }
        admitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enemy_declaration_does_not_grant_targeting_until_the_seats_row_changes() {
        let data = halcyon_data::GameData::builtin();
        let heroes = ["Ringo", "Gwen", "Alpha", "Kestrel", "Catherine", "Baron"];
        let roster = std::array::from_fn(|i| RosterSeat {
            native_actor: 1500 + i as u32,
            team: (i % 2) as u8,
            template: data.type_id(heroes[i]).unwrap(),
        });
        let mut mirror = SeatMirror::new(0, roster, heroes, data).unwrap();
        let enemy = roster[1];
        let mut spawn = HeroSpawnBody::new(u32::from(enemy.template), 0, enemy.native_actor, 2, 0);
        spawn.visibility_required = [1; 8];
        spawn.visibility_mask[2] = 15;
        mirror.observe(0, &spawn.encode(), 0);
        let attack = Command::Attack(mirror.mirror_actor[1]);
        assert!(matches!(
            mirror.encode(0, attack),
            Err(Withheld::HiddenTarget)
        ));
        for (row, mask, targetable) in [(2, 15, false), (1, 1, true), (1, 3, true), (1, 0, false)] {
            mirror.observe(
                0,
                &Message::actor_visibility(enemy.native_actor, row, 1, [mask, 0]),
                10,
            );
            assert_eq!(mirror.encode(0, attack).is_ok(), targetable);
        }
    }
}

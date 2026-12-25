//! Resolve a team wipe once, after all combat in the tick. The temporary
//! effects belong to the actors present at that instant, never to future waves.
use super::rules::Layout;
use crate::{
    Event, HealKind, Kind, LifecycleEvent, ObjectiveEvent, ProgressionEvent, Room, TICK_HZ,
};
use halcyon_data::EntityTemplate;
use serde::{Deserialize, Serialize};

const REGEN_PULSES: u64 = 10;
const MINION_DURATION: u64 = 45 * TICK_HZ;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AceBuff {
    Regeneration,
    Minion,
}

impl AceBuff {
    pub const MOVE_SPEED: f32 = 1.5;
    pub const ATTACK_SPEED: f32 = 0.75;
    pub const PEER_WEAPON_BONUS: f32 = 1.5;

    /// Both witnessed level-four units received all three stat changes,
    /// but only the sixteen level-three units also received 0434.
    pub const fn on_grant(self, level: u8) -> AceChange {
        const EMPOWERED_LEVEL: u8 = 4;
        AceChange::Apply {
            level_up: matches!(self, Self::Minion) && level < EMPOWERED_LEVEL,
        }
    }

    pub const fn duration(self) -> u64 {
        match self {
            Self::Regeneration => REGEN_PULSES * TICK_HZ,
            Self::Minion => MINION_DURATION,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AceChange {
    Apply { level_up: bool },
    Refresh,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AceEffect {
    pub instance: u32,
    pub buff: AceBuff,
    pub remaining_ticks: u64,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct ActiveAce {
    instance: u32,
    buff: AceBuff,
    started: u64,
    hp: f32,
    energy: f32,
}

impl ActiveAce {
    fn at(self, tick: u64) -> AceEffect {
        AceEffect {
            instance: self.instance,
            buff: self.buff,
            remaining_ticks: (self.started + self.buff.duration()).saturating_sub(tick),
        }
    }
}

impl Room<'_> {
    pub fn ace_effect(&self, actor: u32) -> Option<AceEffect> {
        let index = self.index(actor)?;
        let effect = self.entities.status(index).ace?.at(self.tick);
        (effect.remaining_ticks > 0 && self.entities.hp(index) > 0.).then_some(effect)
    }

    pub(super) fn ace_minion_bonus(&self, index: usize, amount: f32) -> f32 {
        if self.entities.status(index).ace.is_some_and(|active| {
            active.buff == AceBuff::Minion && active.at(self.tick).remaining_ticks > 0
        }) {
            amount
        } else {
            0.
        }
    }

    pub(super) fn resolve_aces(&mut self, events: &mut Vec<Event>) {
        // Blitz has separate score objectives and regeneration. Validation
        // worlds have no native roster or team-wipe rule.
        if self.winner.is_some()
            || self.aral_crystal_shattered()
            || !matches!(
                self.layout,
                Layout::Aral { .. } | Layout::HalcyonFold { .. } | Layout::SoloMid { .. }
            )
        {
            return;
        }
        let mut lost = [false; 2];
        for event in events.iter() {
            if let Event::Lifecycle(LifecycleEvent::Death {
                id: id @ 1..=10, ..
            }) = *event
                && let Some(victim) = self.entities.get(id as usize - 1)
                && victim.kind == Kind::Hero
                && victim.team < 2
            {
                lost[victim.team as usize] = true;
            }
        }
        if !lost.contains(&true) {
            return;
        }
        let mut alive = [false; 2];
        for (i, hero) in self
            .entities
            .iter()
            .take_while(|e| e.kind == Kind::Hero)
            .enumerate()
        {
            if hero.team < 2 && (self.entities.hp(i) > 0. || self.entities.is_rebooting(i)) {
                alive[hero.team as usize] = true;
            }
        }
        let team = match alive {
            [true, false] if lost[1] => 0,
            [false, true] if lost[0] => 1,
            _ => return,
        };
        // In both witnessed wipes 043E/30 precedes every 043E/212. The
        // 5v5_Ace presentation describes regeneration alone.
        for index in (0..self.entities.len()).rev() {
            let actor = &self.entities[index];
            if actor.kind == Kind::Hero
                && actor.team == team
                && self.entities.hp(index) > 0.
                && !self.entities.is_rebooting(index)
            {
                self.grant_ace(index, AceBuff::Regeneration, events);
            }
        }
        if !self.is_5v5_enabled() {
            for index in (0..self.entities.len()).rev() {
                let actor = &self.entities[index];
                if actor.kind == Kind::Minion
                    && actor.team == team
                    && actor.owner.is_none()
                    && self.entities.hp(index) > 0.
                    && EntityTemplate::from_raw(actor.type_id)
                        .is_some_and(EntityTemplate::is_aral_lane_minion)
                {
                    self.grant_ace(index, AceBuff::Minion, events);
                }
            }
        }
        events.push(ObjectiveEvent::Ace { team }.into());
    }

    fn grant_ace(&mut self, index: usize, buff: AceBuff, events: &mut Vec<Event>) {
        let previous = self.entities.status(index).ace;
        let (instance, change) = if let Some(active) = previous {
            (active.instance, AceChange::Refresh)
        } else {
            let instance = self.state.next_id;
            self.state.next_id += 1;
            (instance, buff.on_grant(self.entities.level(index)))
        };
        let vitals = self.entities.vitals(index);
        let active = ActiveAce {
            instance,
            buff,
            started: self.tick,
            hp: (vitals.max_hp - vitals.hp).max(0.) / REGEN_PULSES as f32,
            energy: (vitals.max_energy - vitals.energy).max(0.) / REGEN_PULSES as f32,
        };
        self.entities.status_mut(index).ace = Some(active);
        if let AceChange::Apply { level_up: true } = change {
            let level = self.entities.level(index);
            self.entities.mut_view(index).apply_level_up(1, None);
            self.entities.set_level_accounted(
                index,
                level.saturating_add(1),
                crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
            );
        }
        events.push(
            ObjectiveEvent::AceEffect {
                actor: self.entities[index].id,
                effect: active.at(self.tick),
                change,
            }
            .into(),
        );
    }

    pub(super) fn take_minion_ace(&mut self, index: usize) -> Option<Event> {
        let active = self.entities.status_mut(index).ace.take()?;
        Some(
            ObjectiveEvent::AceEffect {
                actor: self.entities[index].id,
                effect: active.at(self.tick),
                change: AceChange::Remove,
            }
            .into(),
        )
    }

    pub(super) fn advance_ace_buffs(&mut self, events: &mut Vec<Event>) {
        let tick = self.tick;
        for index in 0..self.entities.len() {
            let Some(active) = self.entities.status(index).ace else {
                continue;
            };
            let elapsed = tick - active.started;
            if elapsed >= active.buff.duration() {
                if active.buff == AceBuff::Minion {
                    events.extend(self.take_minion_ace(index));
                } else {
                    self.entities.status_mut(index).ace = None;
                }
                continue;
            }
            // The first pulse follows the wipe on the next tick. Snapshot
            // the deficits on grant so subsequent hits cannot inflate recovery.
            if active.buff != AceBuff::Regeneration
                || elapsed == 0
                || !(elapsed - 1).is_multiple_of(TICK_HZ)
                || self.entities.hp(index) <= 0.
                || self.entities.is_rebooting(index)
            {
                continue;
            }
            let id = self.entities[index].id;
            self.heal_with_kind(id, index, active.hp, HealKind::Ace, events);
            let before = self.entities.energy(index);
            let energy = (before + active.energy).min(self.entities.max_energy(index));
            if energy > before {
                self.entities.set_energy_accounted(
                    index,
                    energy,
                    crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
                );
                events.push(
                    ProgressionEvent::EnergyRestored {
                        id,
                        amount: energy - before,
                        energy,
                    }
                    .into(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CombatEvent, DamageSchool, World};

    // First complete stock play -> [muzzle] -> impact per source, level,
    // target class, and 212 state. Game and packet ordinals identify the
    // observations. "0" / "-" means a melee play with no 040D.
    #[test]
    fn aral_lane_plays_release_and_damage_follow_the_stock_contacts() {
        use crate::{Command, Position};
        use halcyon_data::GameData;
        let data = GameData::builtin();
        let fixture = include_str!("../maps/aral/lane_contacts.tsv");
        let mut checked = 0;
        for row in fixture.lines().skip(1) {
            let [_, _, _, _, src, src_level, dst, buff, launch, impact]: [&str; 10] = row
                .split_whitespace()
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            let template = |value: &str| EntityTemplate::from_raw(value.parse().unwrap()).unwrap();
            let (src, dst) = (template(src), template(dst));
            let level: u8 = src_level.parse().unwrap();
            let empowered = buff == "1";
            let defending = u8::from(dst != EntityTemplate::VainCrystalHome3v3);
            let mut w = World::from_data(7, 6, data).unwrap();
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
            let hero = usize::from(defending) * 3;
            if let Some(name) = dst.hero_id() {
                w.select_hero(hero, name, data).unwrap();
            }
            w.use_aral_lane().unwrap();
            w.install_map_data(data).unwrap();
            w.set_external_bot_driver(true);
            let wave = match level {
                2 => 0,
                3 => 17,
                4 => 25,
                _ => unreachable!(),
            };
            for slot in 0..4 {
                w.tick = (15 + slot) * TICK_HZ + wave * (23 * TICK_HZ + 1);
                w.spawn_aral_wave(&mut Vec::new());
            }
            let find = |template: EntityTemplate, team| {
                w.entities
                    .iter()
                    .position(|e| e.team == team && e.type_id == template.as_raw())
                    .unwrap_or_else(|| panic!("{row}"))
            };
            let source = find(src, 1 - defending);
            let target = if dst.is_hero() {
                hero
            } else {
                find(dst, defending)
            };
            for i in 0..w.entities.len() {
                if w.entities[i].kind == Kind::Tower && i != target {
                    w.entities.set_hp(i, 0.);
                }
            }
            w.entities
                .set_position(source, Position { x: -3.5, y: 4.5 });
            w.entities.set_position(target, Position { x: -3., y: 4.5 });
            if empowered {
                w.grant_ace(source, AceBuff::Minion, &mut vec![]);
            }
            assert_eq!(w.entities.level(source), level, "{row}");
            let pair = (w.entities[source].id, w.entities[target].id);
            w.order(source, Command::Attack(pair.1)).unwrap();
            let mut play = None;
            let mut repeat = None;
            let mut fire = None;
            let mut loss = None;
            for _ in 0..2 * TICK_HZ {
                for event in w.step() {
                    match event {
                        Event::Combat(CombatEvent::Attack { source, target, .. })
                            if (source, target) == pair =>
                        {
                            if play.is_some() {
                                repeat = Some(w.tick);
                            } else {
                                play = Some(w.tick);
                            }
                        }
                        Event::Combat(CombatEvent::NpcProjectile {
                            source,
                            target,
                            committed_lane_weapon,
                            ..
                        }) if (source, target) == pair => {
                            fire.get_or_insert((w.tick, committed_lane_weapon.unwrap()));
                        }
                        Event::Combat(CombatEvent::Damage {
                            source,
                            target,
                            amount,
                            ..
                        }) if (source, target) == pair => {
                            loss = Some((w.tick, amount));
                        }
                        _ => {}
                    }
                }
                if loss.is_some() && (dst != EntityTemplate::LeadMinion || repeat.is_some()) {
                    break;
                }
            }
            let (hit, actual) =
                loss.unwrap_or_else(|| panic!("missing contact {row}, {play:?} {fire:?}"));
            assert_eq!(
                fire.map(|(_, raw)| raw),
                launch.parse::<f32>().ok(),
                "{row}"
            );
            if dst == EntityTemplate::LeadMinion {
                let period = match src {
                    EntityTemplate::LeadMinion => {
                        if empowered {
                            18
                        } else {
                            32
                        }
                    }
                    EntityTemplate::RangedMinion => {
                        if empowered {
                            15
                        } else {
                            27
                        }
                    }
                    EntityTemplate::TankMinion => {
                        if empowered {
                            15
                        } else {
                            26
                        }
                    }
                    _ => unreachable!(),
                };
                assert_eq!(repeat, play.map(|at| at + period), "{row}");
            }
            let release = fire.map_or(hit, |(tick, _)| tick);
            assert_eq!(
                release - play.unwrap(),
                if empowered { 6 } else { 10 },
                "{row}"
            );
            assert!(
                (actual - impact.parse::<f32>().unwrap()).abs() < 0.001,
                "{row}: got {actual}"
            );
            checked += 1;
        }
        assert_eq!(checked, 65);
    }

    fn aral() -> World {
        let mut w = World::new(7, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        w.use_aral_lane().unwrap();
        w.tick = 15 * TICK_HZ;
        w.spawn_aral_wave(&mut Vec::new());
        w
    }

    fn wipe(w: &mut World) -> Vec<Event> {
        let mut events = Vec::new();
        for i in 3..6 {
            w.hurt(1, 0, i, 100_000., DamageSchool::True, &mut events);
        }
        w.resolve_aces(&mut events);
        events
    }

    fn lane(w: &World) -> (usize, u32) {
        let (index, unit) = w
            .entities
            .iter()
            .enumerate()
            .find(|(_, a)| a.kind == Kind::Minion && a.team == 0)
            .unwrap();
        (index, unit.id)
    }

    #[test]
    fn ace_grants_present_allies_only_and_restores_the_original_deficits_in_ten_pulses() {
        let mut w = aral();
        w.entities.set_max_hp(0, 1000.);
        w.entities.set_hp(0, 700.);
        w.entities.set_max_energy(0, 200.);
        w.entities.set_energy(0, 100.);
        w.entities.set_hp(1, 0.);
        let (index, minion) = lane(&w);
        let level = w.entities.level(index);
        let interval = w.basic_attack_interval(index, 0.);
        let speed = w.actor_move_speed_snapshot(index).effective;
        let events = wipe(&mut w);
        let granted = events
            .iter()
            .filter_map(|ev| match ev {
                Event::Objective(ObjectiveEvent::AceEffect {
                    actor,
                    effect,
                    change: AceChange::Apply { .. },
                }) => Some((*actor, effect.buff, effect.remaining_ticks)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            granted,
            [
                (3, AceBuff::Regeneration, 200),
                (1, AceBuff::Regeneration, 200),
                (minion, AceBuff::Minion, 900)
            ]
        );
        assert_eq!(events.last(), Some(&ObjectiveEvent::Ace { team: 0 }.into()));
        assert_eq!(w.entities.level(index), level + 1);
        assert!(w.actor_move_speed_snapshot(index).effective > speed);
        assert!(w.basic_attack_interval(index, 0.) < interval);
        let mut next = Vec::new();
        w.resolve_aces(&mut next);
        assert!(next.is_empty());
        w.entities.set_hp(0, 600.);
        for elapsed in 1..=200 {
            w.tick += 1;
            w.advance_ace_buffs(&mut next);
            if elapsed == 1 {
                assert_eq!((w.entities.hp(0), w.entities.energy(0)), (630., 110.));
                assert_eq!(w.ace_effect(1).unwrap().remaining_ticks, 199);
            }
            if elapsed == TICK_HZ {
                let mut births = Vec::new();
                w.spawn_aral_wave(&mut births);
                assert!(!births.is_empty());
                for event in births {
                    if let Event::Lifecycle(LifecycleEvent::Spawn { id }) = event {
                        assert_eq!(w.ace_effect(id), None);
                    }
                }
            }
        }
        assert_eq!(
            next.iter()
                .filter(|ev| matches!(
                    ev,
                    Event::Combat(CombatEvent::Heal {
                        target: 1,
                        kind: HealKind::Ace,
                        ..
                    })
                ))
                .count(),
            10
        );
        assert_eq!(
            next.iter()
                .filter(|ev| matches!(
                    ev,
                    Event::Progression(ProgressionEvent::EnergyRestored { id: 1, .. })
                ))
                .count(),
            10
        );
        assert_eq!((w.entities.hp(0), w.entities.energy(0)), (900., 200.));
        assert!(w.ace_effect(1).is_none());
        assert_eq!(w.ace_effect(minion).unwrap().remaining_ticks, 700);
        w.tick += 700;
        w.advance_ace_buffs(&mut next);
        assert!(w.ace_effect(minion).is_none());
        assert!(
            matches!(next.last(), Some(Event::Objective(ObjectiveEvent::AceEffect { actor, change: AceChange::Remove, .. })) if *actor == minion)
        );
        assert_eq!(w.actor_move_speed_snapshot(index).effective, speed);
        assert_eq!(w.entities.level(index), level + 1);
    }

    #[test]
    fn minion_ace_refresh_does_not_stack_and_death_clears_attributes_after_0430() {
        let mut w = aral();
        let (idx, id) = lane(&w);
        wipe(&mut w);
        let effect = w.ace_effect(id).unwrap();
        let level = w.entities.level(idx);
        w.tick += TICK_HZ;
        let mut events = vec![];
        w.grant_ace(idx, AceBuff::Minion, &mut events);
        assert_eq!(w.ace_effect(id).unwrap(), effect);
        assert_eq!(w.entities.level(idx), level);
        assert_eq!(
            events,
            [ObjectiveEvent::AceEffect {
                actor: id,
                effect,
                change: AceChange::Refresh
            }
            .into()]
        );
        w.hurt(4, 1, idx, 100_000., DamageSchool::True, &mut events);
        let i = events
            .iter()
            .position(|ev| *ev == LifecycleEvent::Death { id, killer: 4 }.into())
            .unwrap();
        assert_eq!(
            events[i + 1],
            ObjectiveEvent::AceEffect {
                actor: id,
                effect,
                change: AceChange::Remove
            }
            .into()
        );
        assert_eq!(w.ace_effect(id), None);
        assert!(w.take_minion_ace(idx).is_none());
    }

    #[test]
    fn mutual_wipe_survivor_and_blitz_do_not_trigger_ace() {
        let mut w = aral();
        let mut events = vec![];
        w.hurt(1, 0, 3, 100_000., DamageSchool::True, &mut events);
        w.resolve_aces(&mut events);
        assert!(w.ace_effect(1).is_none());
        for idx in 0..3 {
            w.entities.set_hp(idx, 0.);
        }
        let dead = wipe(&mut w);
        assert!(
            !dead
                .iter()
                .any(|ev| matches!(ev, Event::Objective(ObjectiveEvent::Ace { .. })))
        );
        let mut b = World::new(7, 6);
        b.use_six_human_roster().unwrap();
        b.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        b.use_blitz().unwrap();
        let blitz = wipe(&mut b);
        assert!(
            !blitz
                .iter()
                .any(|ev| matches!(ev, Event::Objective(ObjectiveEvent::Ace { .. })))
        );
    }
}

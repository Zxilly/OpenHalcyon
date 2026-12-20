use crate::AbilitySlot;
use crate::Event;
use crate::HeroAbilityEvent;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::combat::native_combat::{Damage, ranks};
use crate::ecs::score::DamageSchool;
use halcyon_data::GameData;
use halcyon_data::{AbilityParameter as P, DamageOperand};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Rules {
    damage: Damage<5>,
    startup: [f32; 5],
    radius: [f32; 5],
    duration: [f32; 5],
    slow: [f32; 5],
    linger: [f32; 5],
    immunity: [f32; 5],
}
#[derive(bevy_ecs::prelude::Component, Clone, Debug, Serialize)]
pub(crate) struct Field {
    origin: Position,
    start: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    anchor: Option<MobileAnchor>,
    source: u32,
    team: u8,
    end: u64,
    radius: f32,
    damage: f32,
    pierce: f32,
    slow: f32,
    linger: u64,
    immunity: u64,
    targets: BTreeMap<u32, Contact>,
}
#[derive(Clone, Copy, Debug, Serialize)]
struct MobileAnchor {
    id: u32,
    heading: f32,
    fallen: bool,
}
const ANCHOR_DELAY: u64 = TICK_HZ / 4;
const WALL_HALF_WIDTH: f32 = 1.;
const SAMPLE_INTERVAL: u64 = TICK_HZ / 10;
const CONTACT_DURATION: u64 = 2 * SAMPLE_INTERVAL;
#[derive(Default, Clone, Debug, Serialize)]
struct Contact {
    inside: bool,
    ready: u64,
}
fn ticks(v: f32) -> u64 {
    (v * TICK_HZ as f32).round() as u64
}
impl Rules {
    pub fn load(d: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = d.ability("Lyra", "Ability__Lyra__B") else {
            return Ok(None);
        };
        Ok(Some(Self {
            damage: Damage::named(a, DamageOperand::Damage)?,
            startup: ranks(a, P::Startup)?,
            radius: ranks(a, P::Radius)?,
            duration: ranks(a, P::Duration)?,
            slow: ranks(a, P::NonDecayingSlowAmount)?,
            linger: ranks(a, P::BulwarkSlowDuration)?,
            immunity: ranks(a, P::ImmunityDuration)?,
        }))
    }
    pub fn windup(&self, r: usize) -> u64 {
        ticks(self.startup[r])
    }
}
impl Field {
    fn center(&self, w: &Room<'_>) -> Position {
        self.anchor
            .filter(|a| !a.fallen)
            .and_then(|_| w.index(self.source))
            .map_or(self.origin, |idx| w.entities.position(idx))
    }

    pub(crate) fn hazard_circle(&self, w: &Room<'_>) -> (u8, Position, f32) {
        (self.team, self.center(w), self.radius)
    }

    fn slow(&self, w: &mut Room<'_>, j: usize, duration: u64, events: &mut Vec<Event>) {
        let tick = w.state.tick;
        let status = w.entities.status_mut(j);
        if status.blocks_movement_impairment(tick) {
            w.blocked_debuff(j, self.team, events);
            return;
        }
        status.slow_from(self.source, self.slow, tick + duration, tick);
        events.push(
            HeroAbilityEvent::BulwarkSlow {
                source: self.source,
                movement_instance: crate::ecs::world::sim_buff_instance(
                    w.entities[j].id,
                    crate::SimBuffKind::Slow,
                ),
                target: w.entities[j].id,
                duration: duration as f32 / TICK_HZ as f32,
            }
            .into(),
        );
    }

    fn sample(
        &mut self,
        w: &mut Room<'_>,
        center: Position,
        formation: Option<HeroAbilityEvent>,
        events: &mut Vec<Event>,
    ) {
        let tick = w.tick;
        let opening = tick == self.start;
        let refresh = (tick - self.start).is_multiple_of(SAMPLE_INTERVAL);
        let lock = refresh
            && w.index(self.source)
                .is_some_and(|i| w.entities.ability_ranks(i)[AbilitySlot::C as usize] > 0);
        let mut pulse = Vec::new();
        let mut hits = Vec::new();
        let mut edge_hits = Vec::new();
        let mut wall = Vec::new();
        let mut locks = Vec::new();
        for j in 0..w.entities.len() {
            let t = &w.entities[j];
            if w.entities.hp(j) <= 0. || self.team == t.team {
                continue;
            }
            let id = t.id;
            let p = w.entities.position(j);
            let distance = p.dist(center);
            let inside = distance <= self.radius;
            // A stationary turret at 5.12 and 6.20 keeps receiving 710,
            // but loses it at 4.31 (ARAL 00 #14711..16028).
            let edge = (distance - self.radius).abs() <= WALL_HALF_WIDTH;
            if !inside && !edge && !self.targets.contains_key(&id) {
                continue;
            }
            let state = self.targets.entry(id).or_default();
            if !w.layout.clear(center, p) {
                state.inside = false;
                continue;
            }
            let crossed = inside != state.inside;
            state.inside = inside;
            // A continuous contact gets its next hit on the first
            // sample after the immunity. #14641..15180 has 26 wall
            // pulses between 711s. A new crossing can hit at expiry.
            if (crossed && tick >= state.ready) || (edge && refresh && tick > state.ready) {
                state.ready = tick + self.immunity;
                if formation.is_some() && !inside {
                    edge_hits.push(j);
                } else {
                    hits.push(j);
                }
            }
            if refresh && edge {
                wall.push(j);
            }
            if lock && (inside || edge) {
                locks.push(j);
            }
            if opening && inside {
                pulse.push(j);
            }
        }

        // #6536..6546 and #23714..23726. The whole opening pulse precedes
        // damage, then each victim gets its immunity immediately before the
        // impact. Short wall and portal grants are separate passes.
        let caster = w
            .index(self.source)
            .filter(|_| w.is_aral_lane() && w.hero_kit_enabled());
        if caster.is_some() {
            // #6536, #10708 and #66308. Both passes visit the minions
            // before the hero. #92234..39 rules out sorting by wire ID.
            for group in [&mut pulse, &mut hits, &mut edge_hits, &mut wall, &mut locks] {
                group.sort_by_key(|&j| w.entities[j].kind == crate::Kind::Hero);
            }
        }
        for j in pulse {
            self.slow(w, j, self.linger, events);
        }
        let mut pending = crate::ecs::progression::PendingDefeats::default();
        let mut strike = |j: usize, w: &mut Room<'_>, events: &mut Vec<Event>| {
            events.push(
                HeroAbilityEvent::BulwarkHit {
                    source: self.source,
                    target: w.entities[j].id,
                    immunity: self.immunity as f32 / TICK_HZ as f32,
                }
                .into(),
            );
            let amount =
                crate::items::shop::mitigated(self.damage, w.entities[j].stats.shield, self.pierce);
            if let Some(caster) = caster {
                pending.native_hit(
                    w,
                    caster,
                    j,
                    amount,
                    (DamageSchool::Crystal, crate::ImpactEffect::LyraBulwark),
                    events,
                );
            } else {
                w.hurt(
                    self.source,
                    self.team,
                    j,
                    amount,
                    DamageSchool::Crystal,
                    events,
                );
            }
        };
        for j in hits {
            strike(j, w, events);
        }
        // #6539..65 and #66313..47. Form the mobile anchor after the
        // interior pulse, then sample the outer edge before short grants.
        if let Some(formation) = formation {
            events.push(formation.into());
        }
        for j in edge_hits {
            strike(j, w, events);
        }
        // #92246..48. The final wall and portal pass still includes
        // minions whose HP was exhausted in this sample.
        for j in wall {
            if w.entities.hp(j) > 0. || pending.pending_for(self.source, j) {
                self.slow(w, j, CONTACT_DURATION, events);
            }
        }
        for j in locks {
            if w.entities.hp(j) > 0. || pending.pending_for(self.source, j) {
                w.entities.status_mut(j).bulwark_portal_until = Some(tick + CONTACT_DURATION);
                events.push(
                    HeroAbilityEvent::BulwarkPortalLock {
                        source: self.source,
                        target: w.entities[j].id,
                        duration: CONTACT_DURATION as f32 / TICK_HZ as f32,
                    }
                    .into(),
                );
            }
        }
        pending.finish(w, events);
    }
}
impl crate::combat::persistent_spells::TimedSpell for Field {
    fn expired_before_step(&self, tick: u64) -> bool {
        self.anchor.is_none() && tick >= self.end
    }
    fn begin_impact(&mut self) -> Self {
        // Geometry remains visible to leap queries. Contact history is private to
        // the boundary sampler and transfers in O(1), even for large waves.
        let targets = std::mem::take(&mut self.targets);
        Self {
            targets,
            ..self.clone()
        }
    }
    fn advance(
        &mut self,
        handle: bevy_ecs::entity::Entity,
        w: &mut Room<'_>,
        events: &mut Vec<Event>,
    ) -> bool {
        let Some(i) = w.index(self.source) else {
            return false;
        };
        if w.entities.hp(i) <= 0. {
            let Some(anchor) = self.anchor.as_mut() else {
                return false;
            };
            if w.tick <= self.start {
                return false;
            }
            // ARAL 00 #55185: Lyra dies, then #55207..55208 still lock
            // portal use before the scheduled #55226 orbit cancellation.
            if !anchor.fallen {
                self.origin = w.entities.position(i);
                anchor.fallen = true;
            }
        }
        let center = self.center(w);
        if w.tick >= self.end {
            if let Some(anchor) = self.anchor
                && w.tick > self.start
            {
                events.push(
                    HeroAbilityEvent::MobileBulwarkEnd {
                        source: self.source,
                        anchor: anchor.id,
                        position: center,
                    }
                    .into(),
                );
            }
            return false;
        }
        if w.tick < self.start {
            return true;
        }
        let mut formation = None;
        if let Some(anchor) = self.anchor
            && w.tick == self.start
        {
            let field = (w.is_aral_lane() && w.hero_kit_enabled()).then(|| handle.to_bits());
            let start = HeroAbilityEvent::MobileBulwarkStart {
                source: self.source,
                field,
                anchor: anchor.id,
                position: center,
                heading: anchor.heading,
            };
            if field.is_some() {
                formation = Some(start);
            } else {
                events.push(start.into());
            }
        }
        self.sample(w, center, formation, events);
        true
    }
}
impl Room<'_> {
    pub(crate) fn bulwark_reaches(&self, i: usize, p: Position) -> bool {
        let Some(r) = self.entities.ability_ranks(i)[AbilitySlot::B as usize].checked_sub(1) else {
            return false;
        };
        let pos = self.entities.position(i);
        self.abilities
            .bulwark
            .as_ref()
            .is_some_and(|b| pos.dist(p) <= b.radius[usize::from(r)])
    }
    pub(crate) fn active_bulwarks(&self) -> impl Iterator<Item = crate::ActiveCombatChild> + '_ {
        self.entities
            .spells_with_handles::<Field>()
            .filter_map(|(id, field)| {
                if self.tick < field.start || self.tick >= field.end {
                    return None;
                }
                Some(crate::ActiveCombatChild {
                    id: id.to_bits(),
                    owner: field.source,
                    template: halcyon_data::CombatChildTemplate::LyraBulwark,
                    armed_at: None,
                    portal_exit: None,
                    cast_origin: None,
                    motion_heading: field.anchor.map(|anchor| anchor.heading),
                    position: field.center(self),
                    remaining_seconds: (field.end - self.tick) as f32 / crate::TICK_HZ as f32,
                    active_phase: field.anchor.is_some(),
                })
            })
    }

    pub(crate) fn create_bulwark(&mut self, i: usize, r: usize, events: &mut Vec<Event>) {
        // Builtin-only HeroKit worlds do not load the native ability book.
        static BUILTIN: std::sync::LazyLock<Rules> = std::sync::LazyLock::new(|| {
            Rules::load(GameData::builtin())
                .expect("builtin Lyra B")
                .expect("Bright Bulwark")
        });
        let a = self.abilities.bulwark.as_ref().unwrap_or_else(|| &BUILTIN);
        let bonus = self.entities.mobile_bulwark(i);
        let heading = self.entities.status(i).motion_heading;
        let e = &self.entities[i];
        let pos = self.entities.position(i);
        let source = e.id;
        let team = e.team;
        let start = self.tick + if bonus.is_some() { ANCHOR_DELAY } else { 0 };
        let mut field = Field {
            origin: pos,
            start,
            anchor: None,
            source,
            team,
            end: start + ticks(a.duration[r] + bonus.unwrap_or(0.)),
            radius: a.radius[r],
            damage: a.damage.at(r, e.item_stats.crystal, 0.),
            pierce: e.item_stats.shield_pierce,
            slow: 1. - a.slow[r],
            linger: ticks(a.linger[r]),
            immunity: ticks(a.immunity[r]),
            targets: BTreeMap::new(),
        };
        if bonus.is_some() {
            let id = self.next_id;
            self.next_id += 1;
            field.anchor = Some(MobileAnchor {
                id,
                fallen: false,
                heading: heading.unwrap_or(if team == 0 { 0. } else { std::f32::consts::PI }),
            });
        } else {
            field.sample(self, pos, None, events);
        }
        self.entities.spawn_spell(field);
    }
    pub(crate) fn bulwark_blocks_leap(&self, i: usize, destination: Position) -> bool {
        if self.entities.status(i).blocks_debuffs(self.tick) {
            return false;
        }
        let e = &self.entities[i];
        let e_pos = self.entities.position(i);
        self.entities.spells::<Field>().any(|f| {
            if f.team == e.team || self.tick < f.start || self.tick >= f.end {
                return false;
            }
            self.index(f.source).is_some_and(|s| {
                (f.anchor.is_some() || self.entities.hp(s) > 0.)
                    && crate::combat::line_distance(f.center(self), e_pos, destination) <= f.radius
            })
        })
    }
}
#[cfg(test)]
mod tests {
    use crate::HeroAbilityEvent;

    use super::*;
    use crate::CastTarget;
    use crate::Command;
    use crate::World;
    #[test]
    fn only_mobile_field_announces_one_timed_anchor() {
        let data = GameData::builtin();
        let mut w = World::from_data(42, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.select_hero(0, "Lyra", data).unwrap();
        w.use_aral_lane().unwrap();
        let mut events = vec![];
        w.entities.status_mut(0).motion_heading = Some(0.3);
        w.create_bulwark(0, 0, &mut events);
        w.entities.set_mobile_bulwark(0, Some(5.0));
        w.create_bulwark(0, 0, &mut events);
        let mut opening = None;
        let mut ending = None;
        for t in 1..=170 {
            w.tick = t;
            w.advance_spell_family::<Field>(&mut events);
            for ev in events.drain(..) {
                match ev {
                    Event::HeroAbility(HeroAbilityEvent::MobileBulwarkStart {
                        source: 1,
                        anchor,
                        heading,
                        ..
                    }) => {
                        assert_eq!(heading, 0.3);
                        assert!(opening.replace((anchor, t)).is_none());
                    }
                    Event::HeroAbility(HeroAbilityEvent::MobileBulwarkEnd {
                        source: 1,
                        anchor,
                        ..
                    }) => {
                        assert!(ending.replace((anchor, t)).is_none());
                    }
                    _ => {}
                }
            }
        }
        let (id, start) = opening.unwrap();
        assert_eq!(start, 5);
        assert_eq!(ending, Some((id, start + 160)));
    }
    #[test]
    fn start_boundary_immunity_fixed_center_and_leap_gate_share_three_second_clock() {
        let d = GameData::builtin();
        let mut w = World::from_data(42, 6, d).unwrap();
        w.use_six_human_roster().unwrap();
        w.select_hero(0, "Lyra", d).unwrap();
        w.select_hero(1, "Yates", d).unwrap();
        w.use_aral_lane().unwrap();
        for idx in 0..w.entities.len().min(6) {
            w.entities.set_position(idx, Position { x: 25., y: 0. });
            w.entities.set_energy(idx, 500.);
            w.entities.set_skill_points(idx, 3);
            w.entities.set_level(idx, 6);
            w.entities[idx].stats.shield = 0.;
        }
        w.entities.set_position(0, Position::default());
        w.entities[0].item_stats.crystal = 40.;
        w.entities.set_position(1, Position { x: 5.5, y: 0. });
        w.entities.set_position(2, Position { x: 1., y: 0. });
        w.entities.set_position(3, Position { x: 6.51, y: 0. });
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        w.command(2, Command::Learn(AbilitySlot::C)).unwrap();
        let cmd = Command::Cast {
            slot: AbilitySlot::B,
            target: CastTarget::SelfCast,
        };
        let leap = Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::Point(Position { x: -9., y: 0. }),
        };
        assert_eq!(w.decide(0), cmd);
        w.command(1, cmd).unwrap();
        let mut out = Vec::new();
        let hp = w.entities.hp(1);
        let ally = w.entities.hp(2);
        let outside = w.entities.hp(3);
        w.tick = 7;
        w.advance_cast(0, &mut out);
        assert_eq!(w.entities.hp(1), hp);
        assert_eq!(w.entities.energy(0), 500.);
        w.tick = 8;
        w.advance_cast(0, &mut out);
        assert_eq!(w.entities.energy(0), 440.);
        assert_eq!(w.entities.hp(1), hp - 92.);
        assert_eq!(w.entities.hp(2), ally);
        assert_eq!(w.entities.hp(3), outside);
        assert_eq!(w.entities.status(1).active_slow_factor(w.tick), 0.7);
        assert_eq!(w.entities.status(1).generic_slow_until(), 38);
        assert!(w.command(2, leap).is_err());
        w.entities.set_position(1, Position { x: 8., y: 0. });
        w.tick = 9;
        w.advance_spell_family::<Field>(&mut out);
        assert_eq!(w.entities.hp(1), hp - 92.);
        assert!(w.command(2, leap).is_err());
        w.entities.set_position(0, Position { x: 3., y: 0. });
        w.tick = 57;
        w.advance_spell_family::<Field>(&mut out);
        assert_eq!(w.entities.hp(3), outside);
        w.entities.set_position(1, Position { x: 5.5, y: 0. });
        w.tick = 58;
        w.advance_spell_family::<Field>(&mut out);
        assert_eq!(w.entities.hp(1), hp - 184.);
        assert_eq!(w.entities.hp(3), outside);
        w.tick = 68;
        w.advance_spell_family::<Field>(&mut out);
        assert!(w.entities.spells::<Field>().next().is_none());
        w.command(2, leap).unwrap();
        // The named, home-authorized level ten extends three seconds to eight.
        w.set_named_talent(
            1,
            Some((
                "Talent_Lyra_MobileBulwark",
                std::num::NonZeroU8::new(10).unwrap(),
            )),
            d,
        )
        .unwrap();
        w.entities.cooldown_mut(0)[1] = 0;
        w.entities.set_position(0, Position::default());
        w.entities.set_position(3, Position { x: 12., y: 0. });
        w.command(1, cmd).unwrap();
        w.tick = 76;
        w.advance_cast(0, &mut out);
        assert_eq!(w.entities.spells::<Field>().next().unwrap().end, 241);
        w.entities.set_position(0, Position { x: 12., y: 0. });
        w.tick = 80;
        w.advance_spell_family::<Field>(&mut out);
        assert_eq!(w.entities.hp(3), outside);
        w.tick = 81;
        w.advance_spell_family::<Field>(&mut out);
        assert_eq!(w.entities.hp(3), outside - 92.);
        w.set_named_talent(1, None, d).unwrap();
        assert!(w.entities.mobile_bulwark(0).is_none());
    }
}

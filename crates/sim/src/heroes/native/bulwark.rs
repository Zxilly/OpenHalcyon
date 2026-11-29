use crate::AbilitySlot;
use crate::Event;
use crate::HeroAbilityEvent;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::combat::native_combat::{Damage, ranks};
use crate::ecs::rules::Layout;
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
    mobile: bool,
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
    start: u64,
    heading: f32,
}
const ANCHOR_DELAY: u64 = 5;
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
    pub(crate) fn hazard_circle(&self, w: &Room<'_>) -> (u8, Position, f32) {
        let center = self
            .anchor
            .and_then(|a| w.index(a.id))
            .map_or(self.origin, |idx| w.entities.position(idx));
        (self.team, center, self.radius)
    }

    fn sample(&mut self, w: &mut Room<'_>, center: Position, events: &mut Vec<Event>) {
        for j in 0..w.entities.len() {
            let t = &w.entities[j];
            let t_pos = w.entities.position(j);
            if w.entities.hp(j) <= 0.
                || self.team == t.team
                || !matches!(t.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
            {
                continue;
            }
            let inside = t_pos.dist(center) <= self.radius;
            if !inside && !self.targets.contains_key(&t.id) {
                continue;
            }
            let state = self.targets.entry(t.id).or_default();
            if !w.layout.clear(center, t_pos) {
                state.inside = false;
                continue;
            }
            let crossed = inside != state.inside;
            state.inside = inside;
            let hit = crossed && w.tick >= state.ready;
            let tick = w.state.tick;
            {
                let status = w.entities.status_mut(j);
                if (inside || hit) && !status.blocks_movement_impairment(tick) {
                    let until = tick + self.linger;
                    let previous = if status.bulwark_slow_until > tick {
                        status.bulwark_slow_factor
                    } else {
                        1.
                    };
                    status.bulwark_slow_until = status.bulwark_slow_until.max(until);
                    status.bulwark_slow_factor = previous.min(self.slow);
                }
            }
            if hit {
                state.ready = tick + self.immunity;
                let amount = crate::items::shop::mitigated(
                    self.damage,
                    w.entities[j].stats.shield,
                    self.pierce,
                );
                w.hurt(
                    self.source,
                    self.team,
                    j,
                    amount,
                    DamageSchool::Crystal,
                    events,
                );
            }
        }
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
    fn advance(&mut self, w: &mut Room<'_>, events: &mut Vec<Event>) -> bool {
        let Some(i) = w.index(self.source) else {
            return false;
        };
        let visual_end = self.end
            + if self.anchor.is_some() {
                ANCHOR_DELAY
            } else {
                0
            };
        if w.entities.hp(i) <= 0. || w.tick >= visual_end {
            if let Some(anchor) = self.anchor
                && w.tick > anchor.start
            {
                events.push(
                    HeroAbilityEvent::MobileBulwarkEnd {
                        source: self.source,
                        anchor: anchor.id,
                        position: w.entities.position(i),
                    }
                    .into(),
                );
            }
            return false;
        }
        let center = if self.mobile {
            w.entities.position(i)
        } else {
            self.origin
        };
        if let Some(anchor) = self.anchor
            && w.tick == anchor.start
        {
            events.push(
                HeroAbilityEvent::MobileBulwarkStart {
                    source: self.source,
                    anchor: anchor.id,
                    position: center,
                    heading: anchor.heading,
                }
                .into(),
            );
        }
        if w.tick < self.end {
            self.sample(w, center, events);
        }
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
    pub(crate) fn create_bulwark(&mut self, i: usize, r: usize, events: &mut Vec<Event>) {
        let a = self.abilities.bulwark.as_ref().unwrap();
        let bonus = self.entities.mobile_bulwark(i);
        let heading = self.entities.status(i).motion_heading;
        let e = &self.entities[i];
        let pos = self.entities.position(i);
        let mut field = Field {
            origin: pos,
            mobile: bonus.is_some(),
            anchor: None,
            source: e.id,
            team: e.team,
            end: self.tick + ticks(a.duration[r] + bonus.unwrap_or(0.)),
            radius: a.radius[r],
            damage: a.damage.at(r, e.item_stats.crystal, 0.),
            pierce: e.item_stats.shield_pierce,
            slow: 1. - a.slow[r],
            linger: ticks(a.linger[r]),
            immunity: ticks(a.immunity[r]),
            targets: BTreeMap::new(),
        };
        if matches!(self.layout, Layout::Aral { .. })
            && a.duration[r] == 3.0
            && a.radius[r] == 5.5
            && bonus == Some(5.0)
            && let Some(heading) = heading
        {
            let id = self.next_id;
            self.next_id += 4;
            field.anchor = Some(MobileAnchor {
                id,
                start: self.tick + ANCHOR_DELAY,
                heading,
            });
        }
        field.sample(self, pos, events);
        self.entities.spawn_spell(field);
    }
    pub(crate) fn bulwark_blocks_leap(&self, i: usize, destination: Position) -> bool {
        if self.entities.status(i).blocks_debuffs(self.tick) {
            return false;
        }
        let e = &self.entities[i];
        let e_pos = self.entities.position(i);
        use crate::heroes::engine::{KitEffect, KitEffectKind};
        if self.entities.spells::<KitEffect>().any(|field| {
            field.team != e.team && matches!(
                field.kind,
                KitEffectKind::GroundZone { zone_kind: crate::heroes::kits::LYRA_BULWARK_ZONE, radius, end_tick, .. }
                    if self.tick < end_tick
                        && self.index(field.owner_id).is_some_and(|owner| self.entities.hp(owner) > 0.0)
                        && crate::combat::line_distance(field.position, e_pos, destination) <= radius
            )
        }) {
            return true;
        }
        self.entities.spells::<Field>().any(|f| {
            if f.team == e.team || self.tick >= f.end {
                return false;
            }
            self.index(f.source).is_some_and(|s| {
                self.entities.hp(s) > 0.
                    && crate::combat::line_distance(
                        if f.mobile {
                            self.entities.position(s)
                        } else {
                            f.origin
                        },
                        e_pos,
                        destination,
                    ) <= f.radius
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
    fn only_level_ten_mobile_field_announces_one_timed_anchor() {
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
        w.entities.set_position(3, Position { x: 5.51, y: 0. });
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
        assert_eq!(w.entities.status(1).bulwark_slow_factor, 0.7);
        assert_eq!(w.entities.status(1).bulwark_slow_until, 38);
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
        assert_eq!(w.entities.spells::<Field>().next().unwrap().end, 236);
        w.entities.set_position(0, Position { x: 12., y: 0. });
        w.tick = 77;
        w.advance_spell_family::<Field>(&mut out);
        assert_eq!(w.entities.hp(3), outside - 92.);
        w.set_named_talent(1, None, d).unwrap();
        assert!(w.entities.mobile_bulwark(0).is_none());
    }
}

//! Yates gathers energy before his shockwave tests enemies around his current position.
use crate::AbilitySlot;
use crate::Event;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::combat::native_combat::{Damage, ranks};
use crate::ecs::score::DamageSchool;
use halcyon_data::GameData;
use halcyon_data::{AbilityParameter, DamageOperand};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Overwhelm {
    damage: Damage<5>,
    radius: [f32; 5],
    duration: [f32; 5],
    stun: [f32; 5],
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Charge {
    due: u64,
    radius: f32,
    stun_ticks: u64,
    damage: f32,
}

impl Overwhelm {
    pub fn load(data: &GameData) -> Result<Option<Self>, String> {
        let Some(b) = data.ability("Yates", "Ability__Yates__B") else {
            return Ok(None);
        };
        Ok(Some(Self {
            damage: Damage::named(b, DamageOperand::UppercaseDamage)?,
            radius: ranks(b, AbilityParameter::Radius)?,
            duration: ranks(b, AbilityParameter::EffectDuration)?,
            stun: ranks(b, AbilityParameter::AreaStunDuration)?,
        }))
    }
    pub fn charge(&self, r: usize, tick: u64, cp: f32) -> Charge {
        Charge {
            due: tick + (self.duration[r] * TICK_HZ as f32).round() as u64,
            radius: self.radius[r],
            stun_ticks: (self.stun[r] * TICK_HZ as f32).round() as u64,
            damage: self.damage.at(r, cp, 0.),
        }
    }
}
impl Room<'_> {
    pub(crate) fn overwhelm_reaches(&self, i: usize, point: Position) -> bool {
        let Some(r) = self.entities.ability_ranks(i)[AbilitySlot::B as usize].checked_sub(1) else {
            return false;
        };
        let pos = self.entities.position(i);
        self.abilities
            .overwhelm
            .as_ref()
            .is_some_and(|rules| pos.dist(point) <= rules.radius[usize::from(r)])
    }
    pub(crate) fn advance_overwhelm(&mut self, i: usize, events: &mut Vec<Event>) {
        let source = &self.entities[i];
        let Some(charge) = self.entities.status(i).captain_effects.read().overwhelm else {
            return;
        };
        if charge.due > self.tick {
            return;
        }
        let (team, src, pos, pierce) = (
            source.team,
            source.id,
            self.entities.position(i),
            source.item_stats.shield_pierce,
        );
        self.entities.status_mut(i).captain_effects.arm().overwhelm = None;
        for j in 0..self.entities.len() {
            let e = &self.entities[j];
            let e_pos = self.entities.position(j);
            if e.team == team
                || self.entities.hp(j) <= 0.
                || !matches!(e.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                || e_pos.dist(pos) > charge.radius
                || !self.state.layout.clear(pos, e_pos)
            {
                continue;
            }
            let shield = e.stats.shield;
            let tick = self.state.tick;
            if !self.entities.status(j).blocks_movement_impairment(tick) {
                let rt = self.entities.ability_runtime_mut(j);
                rt.status.stun_until = rt.status.stun_until.max(tick + charge.stun_ticks);
                rt.status.channel = 0;
                rt.status.channel_until = 0;
                self.entities.take_cast(j, tick);
                self.entities.combat_clock_mut(j).winding = None;
            }
            let damage = crate::items::shop::mitigated(charge.damage, shield, pierce);
            self.hurt(src, team, j, damage, DamageSchool::Crystal, events);
        }
    }
}

//! The authored ability tables still provide the ARAL controllers with
//! independent range, targeting and resource rules.
use super::{
    AbilitySlot, CastPreview, CastTarget, CooldownAt, Room, Rules, Skill, apply_linear_cdr,
};
use crate::{Event, Kind};

impl Room<'_> {
    pub(super) fn legacy_rules(&self, i: usize, slot: AbilitySlot, s: Skill, rank: usize) -> Rules {
        let mut r = self.rules(s, rank);
        if s == Skill::Achilles
            && let Some(t) = self.entities.long_shot(i)
        {
            r.range += t.range;
            r.cooldown_seconds *= t.cooldown;
        }
        r = self.apply_kit_talent_to_skill_rules(i, s, slot, r);
        if s == Skill::Chakram && self.hero_kit_enabled() {
            r.range = halcyon_data::ability_profiles::IDRIS_CHAKRAM_AIM;
        }
        r
    }

    pub(super) fn legacy_castable(
        &self,
        i: usize,
        slot: AbilitySlot,
        target: CastTarget,
        s: Skill,
        prepaid: bool,
    ) -> Result<(usize, Rules), &'static str> {
        let e = &self.entities[i];
        let e_pos = self.entities.position(i);
        let e_energy = self.entities.energy(i);
        let e_ranks = self.entities.ability_ranks(i);
        if self.entities.status(i).silence.active(self.tick) {
            return Err("silenced");
        }
        let rank = e_ranks[slot.idx()]
            .checked_sub(1)
            .ok_or("ability not learned")? as usize;
        if s == Skill::Sigil
            && let Some(field) = self
                .entities
                .spells::<crate::heroes::native::sigil::Field>()
                .find(|f| f.source == e.id)
        {
            if !field.can_detonate(self.tick) {
                return Err("sigil is in flight");
            }
            if target != CastTarget::SelfCast {
                return Err("a sigil is already active");
            }
            return Ok((
                rank,
                Rules {
                    range: 0.,
                    cost: 0.,
                    windup: 1,
                    cooldown_seconds: 0.,
                },
            ));
        }
        let r = self.legacy_rules(i, slot, s, rank);
        let resource = if s == Skill::Chakram && self.hero_kit_enabled() {
            self.kit_resource_value(i)
        } else if s == Skill::Chakram {
            crate::heroes::native::chakram::stamina(self.entities.status(i), self.tick)
        } else {
            e_energy
        };
        if self.entities.cooldown(i)[slot.idx()] > self.tick || (!prepaid && resource < r.cost) {
            return Err("ability not ready");
        }
        let point = match (s, target) {
            (
                Skill::Verse
                | Skill::Skedaddle
                | Skill::Bulwark
                | Skill::Stormguard
                | Skill::Pursuit
                | Skill::Overwhelm
                | Skill::ChillWinds
                | Skill::Twirl
                | Skill::Gift
                | Skill::Agent,
                CastTarget::SelfCast,
            ) => e_pos,
            (
                Skill::Achilles
                | Skill::Hellfire
                | Skill::Gift
                | Skill::Agent
                | Skill::Waterwall
                | Skill::SuperKick,
                CastTarget::Entity(id),
            ) => {
                let ti = self.index(id).ok_or("unknown target")?;
                let t = &self.entities[ti];
                let t_pos = self.entities.position(ti);
                let t_status = self.entities.status(ti);
                let elbow_drop = t_status.stun.active(self.tick) || t_status.root.active(self.tick);
                if s == Skill::SuperKick
                    && (t.kind != Kind::Hero
                        || (!elbow_drop && t_status.blocks_movement_impairment(self.tick))
                        || self.bulwark_blocks_leap(i, t_pos)
                        // 8033dd36 #35271 crosses the edge of the walk
                        // mesh. The dash ends 1.8 units before Reim.
                        || if elbow_drop {
                            !self.spell_motion_clear(e_pos,t_pos)
                        } else {
                            let goal = crate::heroes::native::amael::lunge_goal(e_pos,t_pos);
                            !self.spell_motion_clear(e_pos,goal) && self.dash_landing_height(goal).is_none()
                        })
                {
                    return Err("unsupported kick target");
                }
                let ally = matches!(s, Skill::Gift | Skill::Agent | Skill::Waterwall);
                if (matches!(s, Skill::Waterwall | Skill::Agent) && t.kind != Kind::Hero)
                    || (t.team == e.team) != ally
                    || !matches!(t.kind, Kind::Hero | Kind::Minion)
                    || !self.selectable_cast_target(e.team, ti)
                {
                    return Err("invalid cast target");
                }
                t_pos
            }
            (
                Skill::BlastTremor
                | Skill::Sigil
                | Skill::WolfMaw
                | Skill::Suppress
                | Skill::Wind
                | Skill::Strike
                | Skill::Chakram
                | Skill::WinterSpire
                | Skill::FishFood
                | Skill::Splashdown,
                CastTarget::Point(p),
            ) if self.layout.walkable(p) => p,
            (Skill::IronMandate, CastTarget::Point(p))
                if self
                    .native_navigation
                    .as_ref()
                    .map_or_else(|| self.layout.walkable(p), |map| map.can_project(p)) =>
            {
                p
            }
            _ => return Err("invalid cast target"),
        };
        if (s == Skill::IronMandate || (s == Skill::Wind && self.abilities.twister.is_some()))
            && self.bulwark_blocks_leap(i, point)
        {
            return Err("bulwark blocks leap");
        }
        if (matches!(s, Skill::BlastTremor | Skill::WolfMaw | Skill::Chakram)
            && e_pos.dist(point) < 0.001)
            || point.dist(e_pos)
                > r.range
                    + if s == Skill::WinterSpire || s == Skill::Chakram && self.hero_kit_enabled() {
                        halcyon_data::ability_profiles::POINT_AIM_TOLERANCE
                    } else {
                        0.
                    }
            || (s != Skill::IronMandate && !self.layout.clear(e_pos, point))
        {
            return Err("cast out of range");
        }
        Ok((rank, r))
    }

    pub(super) fn legacy_cooldown_seconds(
        &self,
        i: usize,
        cooldown: CooldownAt,
        rules: Rules,
    ) -> f32 {
        let kit_cdr = if cooldown != CooldownAt::Start
            && self.hero_kit_enabled()
            && self
                .entities
                .hero_kit(i)
                .and_then(|k| k.talent.as_ref())
                .is_some()
        {
            self.kit_bonus_stats(i).cooldown_accel
        } else {
            0.0
        };
        let item_cd = self.entities[i].item_stats.cooldown;
        apply_linear_cdr(rules.cooldown_seconds, item_cd + kit_cdr)
    }

    pub(super) fn commit_legacy(
        &mut self,
        i: usize,
        slot: AbilitySlot,
        s: Skill,
        preview: CastPreview,
        events: &mut Vec<Event>,
    ) {
        let tick = self.state.tick;
        if s == Skill::Chakram && self.hero_kit_enabled() {
            let next = self.kit_resource_value(i) - preview.cost;
            self.set_kit_resource(i, next, -preview.cost, events);
            crate::heroes::native::chakram::pause(self, i);
        } else if s == Skill::Chakram {
            let available = crate::heroes::native::chakram::stamina(self.entities.status(i), tick);
            let status = self.entities.status_mut(i);
            status.stamina_spent = 100. - available + preview.cost;
            status.stamina_spent_at = tick;
        } else if preview.debit_at != super::DebitAt::Start {
            let energy = self.entities.energy(i) - preview.cost;
            self.entities.set_energy_accounted(
                i,
                energy,
                crate::ecs::actors::SilentVitalsReason::CastEnergyPayment,
            );
        }
        if preview.cooldown_at == CooldownAt::Release {
            self.entities.cooldown_mut(i)[slot.idx()] = tick + preview.cooldown_ticks;
        }
    }
}

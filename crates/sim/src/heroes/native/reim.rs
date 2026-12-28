//! Frostguard in 8033dd36 (casual ARAL 01).
use crate::heroes::engine::HeroKitContext;
use crate::heroes::talents::TalentSpecial;
use crate::{
    AbilitySlot, DamageSchool, Event, HeroAbilityEvent, ImpactEffect, Kind, Room, TICK_HZ,
};
use halcyon_data::EntityTemplate;

#[cfg(test)]
mod tests;

const DURATION: u64 = 4 * TICK_HZ;
const INTERVAL: u64 = TICK_HZ / 2;
const CONTACT_FRAME: u64 = TICK_HZ / 10;
const SLOW: u64 = TICK_HZ * 3 / 5;

impl Room<'_> {
    // 01 #3654..55: 15.015 from a 100.1 weapon hit that dealt 72.2024.
    // #7832..33: 2.5025 from the same hit on a minion. Its subsequent
    // 19.28125 pulses each grant the one-point minimum (#7923..24).
    pub(crate) fn reim_fortified(
        &mut self,
        source: u32,
        target: usize,
        raw: f32,
        events: &mut Vec<Event>,
    ) {
        let Some(i) = self.index(source) else { return };
        if self.entities[i].type_id != EntityTemplate::Reim.as_raw()
            || !self.is_aral_lane()
            || self.entities.hp(i) <= 0.
            || self.entities.hp(target) <= 0.
            || self.is_untargetable(target)
            || raw <= 0.
        {
            return;
        }
        let ratio = match self.entities[target].kind {
            Kind::Hero => 0.15,
            Kind::Minion => 0.025,
            _ => return,
        };
        let amount = (raw * ratio).max(1.);
        let mut ctx = HeroKitContext::new(self, events, i);
        let special = ctx.talent_special();
        let mut duration = 5 * TICK_HZ / 2;
        if special == TalentSpecial::ReimLongFortified {
            duration += 2 * TICK_HZ;
        }
        if special == TalentSpecial::ReimChillBarrierSlowImmune {
            ctx.set_unstoppable(i, 1.);
        }
        let tick = self.state.tick;
        let kit = self.entities.hero_kit_or_insert(i);
        if tick >= kit.fortified_until {
            kit.fortified_health = 0.;
        }
        kit.fortified_by = Some(source);
        kit.fortified_health += amount;
        kit.fortified_until = kit.fortified_until.max(tick + duration);
        self.entities.sync_shield_state(i, tick);
        events.push(
            HeroAbilityEvent::ReimFortified {
                source,
                amount,
                after: self.entities.shield_state(i).fortified_health,
            }
            .into(),
        );
    }

    pub(crate) fn reim_spell(
        &mut self,
        source: u32,
        target: usize,
        raw: f32,
        slot: AbilitySlot,
        events: &mut Vec<Event>,
    ) -> ImpactEffect {
        self.reim_fortified(source, target, raw, events);
        // 01 #43169..43176: sight immediately follows the gain, before
        // Spellfire's 324 and 29, rather than immediately before damage.
        if self.entities[target].kind == Kind::Hero
            && self.entities.hp(target) > 0.
            && !self.is_untargetable(target)
        {
            let instance = self.state.next_id;
            self.state.next_id += 2;
            events.push(
                HeroAbilityEvent::ReimSpellSight {
                    source,
                    target: self.entities[target].id,
                    instance,
                }
                .into(),
            );
        }
        match slot {
            AbilitySlot::A => ImpactEffect::WinterSpire,
            AbilitySlot::B => ImpactEffect::ChillWinds,
            AbilitySlot::C => ImpactEffect::Valkyrie,
        }
    }
}

#[derive(bevy_ecs::prelude::Component, Clone, Copy, Debug, serde::Serialize)]
pub(crate) struct Frost {
    source: u32,
    target: u32,
    next: u64,
    until: u64,
}

pub(crate) fn frost(ctx: &mut HeroKitContext<'_, '_>, j: usize) {
    if !matches!(ctx.room.entities[j].kind, Kind::Minion | Kind::Hero) {
        return;
    }
    let source = ctx.caster_id();
    let target = ctx.room.entities[j].id;
    let alive = ctx.room.entities.hp(j) > 0.;
    ctx.reveal_on_hit_proc(j);
    // #14601..03 retains both contact markers on a fatal swing.
    let slow = (!alive || ctx.try_slow_ticks(j, 0.35, SLOW)).then_some((
        crate::ecs::world::sim_buff_instance(target, crate::SimBuffKind::Slow),
        SLOW as f32 / TICK_HZ as f32,
    ));
    let instance = ctx.room.state.next_id;
    ctx.room.state.next_id += 1 + u32::from(slow.is_some());
    ctx.events.push(
        HeroAbilityEvent::ReimFrost {
            source,
            target,
            instance,
            duration: DURATION as f32 / TICK_HZ as f32,
            slow,
        }
        .into(),
    );
    let previous = ctx
        .room
        .entities
        .remove_spell::<Frost>(|p| p.source == source && p.target == target);
    if alive {
        // #31554..31681: the second swing refreshes the mark immediately
        // before the second scheduled pulse without resetting its clock.
        let next = previous
            .filter(|p| p.until > ctx.tick)
            .map_or(ctx.tick + INTERVAL - CONTACT_FRAME, |p| p.next);
        ctx.room.entities.spawn_spell(Frost {
            source,
            target,
            next,
            until: ctx.tick + DURATION,
        });
    }
}

impl crate::combat::persistent_spells::TimedSpell for Frost {
    fn expired_before_step(&self, tick: u64) -> bool {
        tick >= self.until
    }

    fn begin_impact(&mut self) -> Self {
        *self
    }

    fn advance(
        &mut self,
        _: bevy_ecs::entity::Entity,
        room: &mut Room<'_>,
        events: &mut Vec<Event>,
    ) -> bool {
        let (Some(i), Some(j)) = (room.index(self.source), room.index(self.target)) else {
            return false;
        };
        if room.entities.hp(j) <= 0. || room.winner.is_some() {
            return false;
        }
        let last = self.until - CONTACT_FRAME;
        if room.state.tick < self.next.min(last) {
            return true;
        }
        // A full pulse is 19.28125 at L4 / 41.25 CP, 25.53125 at L9 /
        // 41.25 CP and 72.5 at L9 / 250 CP. #43465..43529 also shows
        // the infusion purchased mid-mark affects the first pulse.
        let level = f32::from(room.entities.level(i).max(1));
        let full = (40. + 10. * level + 1.8 * room.native_crystal(i)) / 8.;
        // At expiry the final pulse is partial (#4374, #23245, #32592).
        // Use the remaining fixed steps. The recording's fractional
        // server-frame timing cannot be recovered at 20 Hz.
        let fraction = if room.state.tick >= last {
            last.saturating_sub(self.next - INTERVAL + CONTACT_FRAME) as f32 / INTERVAL as f32
        } else {
            1.
        };
        let raw = full * fraction;
        let damage = crate::items::shop::mitigated(
            raw,
            room.entities[j].stats.shield,
            room.entities[i].item_stats.shield_pierce,
        );
        room.reim_fortified(self.source, j, raw, events);
        // Passive ticks share presentation 16 with Spellfire. They do
        // not trigger another spell hit or refresh the burn.
        room.hurt_item_with_effect(
            self.source,
            room.entities[i].team,
            j,
            damage,
            (DamageSchool::Crystal, ImpactEffect::ReimFrost),
            events,
        );
        self.next += INTERVAL;
        room.state.tick < last && room.entities.hp(j) > 0.
    }
}

//! ARAL 00/08: a throw, dash or leap grants the same range bonus.
//! Refreshing 825 while active omits the extra 041C (00 #26013).
use super::{
    AbilitySlot, AbilityTickFrames, AbilityWireState, BuffDefinition as Def, CombatEvent,
    CooldownMode, EntityTemplate, Event, Kind, Message, TICK_HZ, TargetedDelivery, World, packets,
    wire_id,
};
use crate::abilities::cooldowns::SHARED_ATTACK_KEY;
use halcyon_data::ability_profiles::{IDRIS_POST_ABILITY_RANGE, IDRIS_POST_ABILITY_SECONDS};
use halcyon_sim::NativeItemStat;

const MARK_SECONDS: f32 = 1.;
/// The throw pauses the caster's stamina for this long.
pub(in crate::abilities) const STAMINA_PAUSE_SECONDS: f32 = 2.2;

/// Only the caster's team receives the ARAL stamina pause that a throw grants.
pub(in crate::abilities) struct ChakramStamina {
    pub(in crate::abilities) instance: u32,
    pub(in crate::abilities) until: u64,
    pub(in crate::abilities) team: u8,
}

impl ChakramStamina {
    pub(in crate::abilities) fn resume(
        &self,
        source: u32,
        tick: u64,
        viewer_team: Option<u8>,
    ) -> Option<Message> {
        if tick >= self.until || viewer_team != Some(self.team) {
            return None;
        }
        let actor = u32::from(wire_id(source));
        packets::apply_buff(
            actor,
            actor,
            self.instance,
            Def::IdrisStaminaPaused,
            (self.until - tick) as f32 / TICK_HZ as f32,
        )
    }
}

pub(super) struct PostAbility {
    until: u64,
    instance: u32,
}

fn bonus(source: u32, instance: u32, duration: f32) -> Message {
    let actor = u32::from(wire_id(source));
    packets::grant_effect(
        actor,
        actor,
        instance,
        Def::IdrisPostAbilityBonuses,
        duration,
        None,
    )
}

fn range_change(source: u32, delta: f32) -> Message {
    packets::attribute_delta(
        u32::from(wire_id(source)),
        u32::MAX,
        NativeItemStat::AttackRange,
        delta,
    )
}

pub(super) fn resume(
    world: &World,
    state: &AbilityWireState,
    visible: &impl Fn(u32) -> bool,
    out: &mut Vec<Message>,
) {
    for (&source, active) in &state.idris_bonuses {
        if visible(source) && active.until > world.tick {
            let duration = (active.until - world.tick) as f32 / TICK_HZ as f32;
            out.push(bonus(source, active.instance, duration));
            out.push(range_change(source, IDRIS_POST_ABILITY_RANGE));
        }
    }
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    events: &[Event],
    out: &mut AbilityTickFrames,
) {
    for (i, hero) in world
        .entities
        .iter()
        .enumerate()
        .filter(|(_, e)| e.kind == Kind::Hero && e.type_id == EntityTemplate::Idris.as_raw())
    {
        let source = hero.id;
        let route = TargetedDelivery::VisibleTo {
            source,
            target: None,
        };
        let Some((until, delay)) = world.idris_post_ability(i) else {
            if state.idris_bonuses.remove(&source).is_some() {
                out.impact_and_cleanup
                    .push((route, vec![range_change(source, -IDRIS_POST_ABILITY_RANGE)]));
            }
            continue;
        };
        if state
            .idris_bonuses
            .get(&source)
            .is_some_and(|active| active.until == until)
        {
            continue;
        }
        let instance = state.alloc_buff();
        let mut batch = vec![bonus(source, instance, IDRIS_POST_ABILITY_SECONDS)];
        if state
            .idris_bonuses
            .insert(source, PostAbility { until, instance })
            .is_none()
        {
            batch.push(range_change(source, IDRIS_POST_ABILITY_RANGE));
        }
        if events.iter().any(|e| {
            matches!(e, Event::Combat(CombatEvent::AbilityProjectile {
            source: caster, slot: AbilitySlot::B, ..
        }) if *caster == source)
        }) {
            batch.push(packets::modify_cooldown(
                u32::from(wire_id(source)),
                SHARED_ATTACK_KEY,
                delay,
                CooldownMode::Set,
            ));
        }
        out.cast_and_launch.push((route, batch));
    }
}

pub(super) fn mark(state: &mut AbilityWireState, source: u32, target: u32) -> Message {
    packets::grant_effect(
        wire_id(target).into(),
        wire_id(source).into(),
        state.alloc_buff(),
        Def::IdrisBChakramImpact,
        MARK_SECONDS,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_casters_team_resumes_an_unexpired_stamina_pause() {
        let pause = ChakramStamina {
            instance: 9,
            until: 144,
            team: 0,
        };
        assert!(pause.resume(1, 143, Some(0)).is_some());
        assert!(pause.resume(1, 144, Some(0)).is_none());
        assert!(pause.resume(1, 100, Some(1)).is_none());
        assert!(pause.resume(1, 100, None).is_none());
    }
}

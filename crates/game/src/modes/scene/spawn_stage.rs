//! Spawn-stage buffs use stable instances so reconnects and cancellations address the same effect.
use crate::{Room, abilities, replication::messages::wire_id};
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition, BuffMutation, BuffPrefix, Message,
};
use halcyon_sim::{Kind, TICK_HZ, World};

const SHOPPING_DELAY_BASE_INSTANCE: u32 = 2250;
const SPEED_BOOST_BASE_INSTANCE: u32 = 2260;
const FIVE_LANE_PREP_TICKS: u64 = 10 * TICK_HZ;
const BOOST_TICKS: u64 = 20 * TICK_HZ;
const STAGE_PULSE_TICKS: u64 = TICK_HZ / 2;

fn prep_ticks(world: &World) -> Option<u64> {
    world
        .blitz_state()
        .map(|state| state.variant.prep_ticks())
        .or_else(|| world.is_5v5_enabled().then_some(FIVE_LANE_PREP_TICKS))
}

fn timed(
    actor: u32,
    instance: u32,
    definition: BuffDefinition,
    seconds: f32,
    source: u32,
) -> Message {
    let mut prefix = BuffPrefix::timed_self(actor, instance, definition, seconds);
    prefix.source = source;
    BuffApplication {
        prefix,
        extras: None,
        suffix: &[],
    }
    .to_message()
    .expect("compact spawn-stage buff")
}

fn instance(base: u32, hero: u32) -> u32 {
    base + hero - 1
}

pub(crate) fn opening(world: &World, hero: u32, batch: &mut Vec<Message>) {
    let Some(end) = prep_ticks(world) else { return };
    let actor = u32::from(wire_id(hero));
    if world.tick < end {
        batch.push(
            BuffApplication::shopping_delay(
                actor,
                instance(SHOPPING_DELAY_BASE_INSTANCE, hero),
                end as f32 / TICK_HZ as f32,
            )
            .to_message()
            .expect("extended shopping-delay buff"),
        );
    } else if world.tick < end + BOOST_TICKS {
        let remaining = (end + BOOST_TICKS - world.tick) as f32 / TICK_HZ as f32;
        batch.push(timed(
            actor,
            instance(SPEED_BOOST_BASE_INSTANCE, hero),
            BuffDefinition::SpawnStageMatchStartSpeedBoost,
            remaining,
            actor,
        ));
    }
}

pub(crate) fn recordable_shopping_delay(buff: BuffApplication<'_>) -> bool {
    let Some(extras) = buff.extras else {
        return false;
    };
    let seconds = f32::from_bits(extras.words[0]);
    let standard =
        halcyon_sim::map_blitz::BlitzVariant::Standard.prep_ticks() as f32 / TICK_HZ as f32;
    let five_lane = FIVE_LANE_PREP_TICKS as f32 / TICK_HZ as f32;
    if !matches!(buff.prefix.target, 1500..=65534)
        || buff.prefix.instance == 0
        || (seconds != standard && seconds != five_lane)
        || !buff.suffix.iter().all(|&byte| byte == 0)
    {
        return false;
    }
    let expected =
        BuffApplication::shopping_delay(buff.prefix.target, buff.prefix.instance, seconds);
    buff.prefix == expected.prefix && buff.extras == expected.extras
}

pub(crate) fn publish(room: &mut Room) {
    if !room.world.tick.is_multiple_of(STAGE_PULSE_TICKS)
        || (!super::modes_3v3_blitz::is_managed(room.known_queue) && !room.world.is_5v5_enabled())
    {
        return;
    }
    let unlock = prep_ticks(&room.world) == Some(room.world.tick);
    for index in 0..room.world.entities.len() {
        let hero = room.world.entities.view(index);
        if hero.kind != Kind::Hero || hero.hp() <= 0. || hero.team > 1 {
            continue;
        }
        let id = hero.id;
        let actor = u32::from(wire_id(id));
        let mut frames = Vec::new();
        if unlock {
            frames.push(
                BuffMutation {
                    target: actor,
                    instance: instance(SHOPPING_DELAY_BASE_INSTANCE, id),
                    change: BuffChange::Cancel,
                    padding: &[],
                }
                .to_message()
                .expect("cancel shopping delay"),
            );
            opening(&room.world, id, &mut frames);
        }
        let mut pulse = |definition: BuffDefinition, duration, source| {
            // Each periodic definition refreshes its own instance on this hero.
            let instance = 0x30_0000 + (id << 12) + u32::from(definition.as_raw());
            frames.push(timed(actor, instance, definition, duration, source));
        };
        if room.world.in_spawn_stage(hero.team, hero.position()) {
            if room.world.blitz_state().is_some() {
                pulse(
                    BuffDefinition::SpawnStageRechargeAndAlwaysSpeedBoost,
                    1.5,
                    actor,
                );
            } else {
                pulse(BuffDefinition::SpawnStageRecharge, 1.5, actor);
                pulse(BuffDefinition::SpawnStageMidMatchSpeedBoost, 5., actor);
            }
        } else if room.world.in_spawn_stage(1 - hero.team, hero.position()) {
            pulse(BuffDefinition::SpawnStageMurder, 0.5, u32::MAX);
        }
        if !frames.is_empty() {
            abilities::publish_visible(room, &[id], &frames);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol_invariants_tests::confirm_solo_room;
    use halcyon_protocol::Fields;

    #[tokio::test]
    async fn blitz_owner_receives_the_same_prep_instance_at_open_and_unlock() {
        let (_rooms, _id, shared, mut rx, opening) =
            confirm_solo_room("blitz_bots_solo", None, None);
        let has_delay = opening.iter().any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.target == 1500 && b.prefix.definition == BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw()
                && b.prefix.instance == SHOPPING_DELAY_BASE_INSTANCE && b.extras.is_some_and(|e| e.words[0] == 15_f32.to_bits())));
        assert!(has_delay);
        let mut malformed =
            BuffApplication::shopping_delay(1500, SHOPPING_DELAY_BASE_INSTANCE, 15.0);
        malformed.extras.as_mut().unwrap().words[1] = 1;
        assert!(!recordable_shopping_delay(malformed));
        let mut room = shared.lock().unwrap();
        room.world.tick = 15 * TICK_HZ - 1;
        room.tick();
        let mut messages = Vec::new();
        while let Ok(batch) = rx.try_recv() {
            messages.extend(batch.into_records());
        }
        let cancel = messages
            .iter()
            .position(|m| {
                m.buff_mutation().is_some_and(|b| {
                    b.target == 1500
                        && b.instance == SHOPPING_DELAY_BASE_INSTANCE
                        && b.change == BuffChange::Cancel
                })
            })
            .unwrap();
        let boost = messages.iter().position(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.target == 1500 && b.prefix.definition == BuffDefinition::SpawnStageMatchStartSpeedBoost.as_raw() && b.prefix.duration() == 20.)).unwrap();
        assert!(cancel < boost);
        room.world.tick += TICK_HZ;
        let mut rejoin = Vec::new();
        super::opening(&room.world, 1, &mut rejoin);
        assert!(
            matches!(rejoin[0].fields(), Ok(Fields::BuffApplication(b)) if b.prefix.duration() == 19.)
        );
    }
}

//! Spawn-stage buffs use stable instances so reconnects and cancellations address the same effect.
use crate::{Room, replication::messages::wire_id};
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition, BuffMutation, BuffPrefix, Message,
};
use halcyon_sim::map_blitz::{BLITZ_STAGE_SPEED_DURATION_TICKS, BLITZ_STAGE_SPEED_PULSE_TICKS};
use halcyon_sim::{Kind, TICK_HZ, World};

const SHOPPING_DELAY_BASE_INSTANCE: u32 = 2250;
const SPEED_BOOST_BASE_INSTANCE: u32 = 2260;
const FIVE_LANE_PREP_TICKS: u64 = 10 * TICK_HZ;
const BOOST_TICKS: u64 = 20 * TICK_HZ;

fn refreshes_match_start_boost(world: &World) -> bool {
    world
        .blitz_state()
        .is_some_and(|state| state.variant == halcyon_sim::map_blitz::BlitzVariant::Standard)
}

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

fn periodic_instance(definition: BuffDefinition, hero: u32) -> u32 {
    0x30_0000 + (hero << 12) + u32::from(definition.as_raw())
}

/// Emits permanent Blitz mode passive buffs (`132 BlitzRegeneration`, `273 ItemTravel`)
/// at hero opening or Enter-AoI with deterministic per-hero instances.
pub(crate) fn opening_blitz_mode_buffs(world: &World, hero: u32, batch: &mut Vec<Message>) {
    if world.blitz_state().is_none() {
        return;
    }
    let actor = u32::from(wire_id(hero));
    for definition in [
        BuffDefinition::BlitzRegeneration,
        BuffDefinition::ItemTravel,
    ] {
        let prefix = BuffPrefix {
            target: actor,
            source: actor,
            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
            instance: periodic_instance(definition, hero),
            definition: definition.as_raw(),
        };
        if let Ok(msg) = (BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        })
        .to_message()
        {
            batch.push(msg);
        }
    }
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
    } else {
        let ticks = if refreshes_match_start_boost(world) {
            world.blitz_spawn_speed_remaining_ticks(hero)
        } else {
            (end + BOOST_TICKS).saturating_sub(world.tick)
        };
        let remaining = ticks as f32 / TICK_HZ as f32;
        if remaining == 0. {
            return;
        }
        batch.push(timed(
            actor,
            instance(SPEED_BOOST_BASE_INSTANCE, hero),
            BuffDefinition::SpawnStageMatchStartSpeedBoost,
            remaining,
            actor,
        ));
        let recharge_ticks = world.blitz_spawn_recharge_remaining_ticks(hero);
        if recharge_ticks > 0 {
            let definition = BuffDefinition::SpawnStageRechargeAndAlwaysSpeedBoost;
            batch.push(timed(
                actor,
                periodic_instance(definition, hero),
                definition,
                recharge_ticks as f32 / TICK_HZ as f32,
                actor,
            ));
        }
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

pub(crate) fn collect_into_frames(
    room: &mut Room,
    frames_by_seat: &mut [crate::replication::SeatTickFrame],
) {
    if !room
        .world
        .tick
        .is_multiple_of(BLITZ_STAGE_SPEED_PULSE_TICKS)
        || (!super::modes_3v3_blitz::is_managed(room.known_queue) && !room.world.is_5v5_enabled())
    {
        return;
    }
    let unlock = prep_ticks(&room.world) == Some(room.world.tick);
    let refresh_match_start = refreshes_match_start_boost(&room.world);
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
            if !refresh_match_start {
                opening(&room.world, id, &mut frames);
            }
        }
        let mut pulse = |definition: BuffDefinition, duration, source| {
            // Each periodic definition refreshes its own instance on this hero.
            let instance = periodic_instance(definition, id);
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
        if refresh_match_start
            && room.world.blitz_spawn_speed_remaining_ticks(id) == BLITZ_STAGE_SPEED_DURATION_TICKS
        {
            opening(&room.world, id, &mut frames);
        }
        if !frames.is_empty() {
            for (seat_idx, seat) in room.seats.iter().enumerate() {
                let team = usize::from(room.world.entities[seat_idx].team);
                if (seat.world_actor_written || seat.peers[1].is_some())
                    && room.visible[team].contains(&id)
                    && room.scene_views[seat_idx].knows(id)
                    && seat.gameplay_peer().is_some()
                    && let Some(seat_frame) = frames_by_seat.get_mut(seat_idx)
                {
                    seat_frame.phase1_declare_aoi.extend(frames.iter().cloned());
                }
            }
            room.publish_observer_actors(&[id], &frames);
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

    #[tokio::test]
    async fn standard_blitz_fountain_refreshes_and_rejoin_preserves_remaining_time() {
        use halcyon_sim::Position;

        let (_rooms, _id, shared, mut rx, _) = confirm_solo_room("blitz_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let home = room.world.entities.position(0);
        let away = Position { x: 0., y: 0. };
        let team = room.world.entities[0].team;
        assert!(room.world.in_spawn_stage(team, home));
        assert!(!room.world.in_spawn_stage(team, away));

        let mut advance_to = |room: &mut Room, seconds| {
            room.world.tick = seconds * TICK_HZ - 1;
            room.tick();
            let mut visible_durations = Vec::new();
            while let Ok(batch) = rx.try_recv() {
                visible_durations.extend(batch.into_records().iter().filter_map(|message| {
                    match message.fields() {
                        Ok(Fields::BuffApplication(buff))
                            if buff.prefix.target == 1500
                                && buff.prefix.instance == SPEED_BOOST_BASE_INSTANCE
                                && buff.prefix.definition
                                    == BuffDefinition::SpawnStageMatchStartSpeedBoost.as_raw() =>
                        {
                            Some(buff.prefix.duration())
                        }
                        _ => None,
                    }
                }));
            }
            visible_durations
        };
        // Match-start 20s boost fires once at prep unlock (15s), not infinitely on later fountain visits.
        assert_eq!(advance_to(&mut room, 15), [20.]);
        room.world.entities.set_position(0, away);
        room.world.tick += TICK_HZ / 2;
        let mut overlap_snapshot = Vec::new();
        opening(&room.world, 1, &mut overlap_snapshot);
        assert!(overlap_snapshot.iter().any(|message| matches!(
            message.fields(),
            Ok(Fields::BuffApplication(buff))
                if buff.prefix.definition == BuffDefinition::SpawnStageRechargeAndAlwaysSpeedBoost.as_raw()
                    && buff.prefix.instance == periodic_instance(BuffDefinition::SpawnStageRechargeAndAlwaysSpeedBoost, 1)
                    && buff.prefix.duration() == 1.
        )));
        assert!(advance_to(&mut room, 17).is_empty());
        let mut snapshot = Vec::new();
        opening(&room.world, 1, &mut snapshot);
        assert!(
            matches!(snapshot[0].fields(), Ok(Fields::BuffApplication(buff))
            if buff.prefix.instance == SPEED_BOOST_BASE_INSTANCE && buff.prefix.duration() == 18.)
        );
        assert_eq!(snapshot.len(), 1);
        assert!(advance_to(&mut room, 36).is_empty());
        snapshot.clear();
        opening(&room.world, 1, &mut snapshot);
        assert!(snapshot.is_empty());
        room.world.entities.set_position(0, home);
        // Mid-match fountain return must NOT re-grant the 20s match-start speed boost,
        // but MUST pulse `def=256 SpawnStageRechargeAndAlwaysSpeedBoost (1.5s)`.
        room.world.tick = 65 * TICK_HZ - 1;
        room.tick();
        let mut t65_records = Vec::new();
        while let Ok(batch) = rx.try_recv() {
            t65_records.extend(batch.into_records());
        }
        assert!(
            !t65_records.iter().any(|m| matches!(
                m.fields(),
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == 1500
                        && b.prefix.definition == BuffDefinition::SpawnStageMatchStartSpeedBoost.as_raw()
            )),
            "mid-match fountain return must not re-grant def=254"
        );
        assert!(
            t65_records.iter().any(|m| matches!(
                m.fields(),
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == 1500
                        && b.prefix.definition == BuffDefinition::SpawnStageRechargeAndAlwaysSpeedBoost.as_raw()
                        && b.prefix.duration() == 1.5
            )),
            "mid-match Standard Blitz fountain return must pulse def=256 (1.5s)"
        );
        assert_eq!(
            room.world.blitz_spawn_recharge_remaining_ticks(1),
            3 * TICK_HZ / 2
        );
    }
}

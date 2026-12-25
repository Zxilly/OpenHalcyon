//! Each timed stage pulse has its own lifetime. Permanent controllers keep stable handles.
use crate::{Room, replication::messages::wire_id, replication::slots::tower_aggro::hero_index};
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition, BuffMutation, BuffPrefix, Message,
};
use halcyon_sim::map_5v5::HOMEGUARD_DURATION_TICKS;
use halcyon_sim::map_blitz::{BLITZ_STAGE_SPEED_DURATION_TICKS, BLITZ_STAGE_SPEED_PULSE_TICKS};
use halcyon_sim::{Kind, TICK_HZ, World};

const SHOPPING_DELAY_BASE_INSTANCE: u32 = 2250;
const SPEED_BOOST_BASE_INSTANCE: u32 = 2260;
pub(crate) const FIVE_LANE_PREP_TICKS: u64 = halcyon_sim::SOVEREIGNS_5V5_PREP_TICKS;
const BOOST_TICKS: u64 = 20 * TICK_HZ;
const RISE_RECHARGE_TICKS: u64 = 3 * TICK_HZ / 2;

/// Pad pulses are team-visible even while a player is disconnected. The
/// simulation refreshes homeguard every tick and can also have a longer
/// match-start timer, so it cannot tell us when the last pulse was sent.
#[derive(Default)]
pub(crate) struct RisePulses {
    speed_until: [u64; 2],
    recharge_until: [u64; 2],
}

pub(super) fn recharge_until(room: &Room, hero: u32, team: u8) -> u64 {
    hero_index(hero).map_or(0, |i| room.rise_pulses[i].recharge_until[usize::from(team)])
}

fn refreshes_match_start_boost(world: &World) -> bool {
    world
        .blitz_state()
        .is_some_and(|state| state.variant == halcyon_sim::map_blitz::BlitzVariant::Standard)
}

fn prep_ticks(world: &World) -> Option<u64> {
    world.match_prep_ticks()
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

pub(crate) fn periodic_instance(definition: BuffDefinition, hero: u32) -> u32 {
    0x30_0000 + (hero << 12) + u32::from(definition.as_raw())
}

/// A hidden fountain visit sends no pulses to opponents. Once visible
/// outside the pad, restore just the live tail of the movement effect.
pub(crate) fn visible_rise_homeguard(
    room: &Room,
    hero: u32,
    was_visible: bool,
    mirror: &crate::replication::mirror::ClientActorMirror,
) -> Option<Message> {
    let world = &room.world;
    if world.tick < FIVE_LANE_PREP_TICKS + BOOST_TICKS {
        return None;
    }
    let definition = BuffDefinition::SpawnStageMidMatchSpeedBoost;
    let sent = mirror.get(hero)?;
    let active = sent.rise_homeguard.and_then(|id| {
        sent.active_buffs
            .get(&id)
            .filter(|&&end| end > world.tick)
            .map(|&end| (id, end))
    });
    let until = active.map_or(0, |(_, end)| end);
    if was_visible && until <= world.tick {
        return None;
    }
    let remaining = world.homeguard_remaining_ticks_5v5(hero);
    let actor = u32::from(wire_id(hero));
    if remaining == 0
        && let Some((instance, _)) = active
    {
        // Hero combat interrupted the boost before its advertised expiry.
        return Some(
            BuffMutation {
                target: actor,
                instance,
                change: BuffChange::Cancel,
                padding: &[],
            }
            .to_message()
            .expect("cancel interrupted Rise homeguard"),
        );
    }
    (!was_visible && remaining > 0 && until < world.tick + remaining).then(|| {
        timed(
            actor,
            room.allocate_combat_buff_instance(),
            definition,
            remaining as f32 / TICK_HZ as f32,
            actor,
        )
    })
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

/// Pure Blitz prepares all six public spawn pads before 03EF. A grouped
/// 256/254/174/173 block precedes the active shopping countdown (20bfc7d1
/// and the long six-seat trace). All four effects are self-sourced.
pub(crate) fn standard_blitz_pad(
    room: &Room,
    hero: u32,
    include_icon: bool,
    batch: &mut Vec<Message>,
) {
    use halcyon_protocol::SoloStructure;

    let actor = u32::from(wire_id(hero));
    let age = (room.world.tick % BLITZ_STAGE_SPEED_PULSE_TICKS) as f32 / TICK_HZ as f32;
    let recharge = BuffDefinition::SpawnStageRechargeAndAlwaysSpeedBoost;
    batch.push(timed(
        actor,
        room.allocate_combat_buff_instance(),
        recharge,
        1.5 - age,
        actor,
    ));
    batch.push(timed(
        actor,
        instance(SPEED_BOOST_BASE_INSTANCE, hero),
        BuffDefinition::SpawnStageMatchStartSpeedBoost,
        20. - age,
        actor,
    ));
    batch.push(SoloStructure::shop_allow_purchase_for_store(
        actor,
        actor,
        room.allocate_combat_buff_instance(),
        SoloStructure::STORE_BLITZ_OPERAND,
    ));
    if include_icon {
        batch.push(timed(
            actor,
            periodic_instance(BuffDefinition::ShopCanShopIcon, hero),
            BuffDefinition::ShopCanShopIcon,
            -1.,
            actor,
        ));
    }
}

fn shopping_delay(hero: u32, seconds: f32) -> Message {
    BuffApplication::shopping_delay(
        u32::from(wire_id(hero)),
        instance(SHOPPING_DELAY_BASE_INSTANCE, hero),
        seconds,
    )
    .to_message()
    .expect("extended shopping-delay buff")
}

/// The public preparation phase has no dependence on hidden movements.
/// The six 255 applications follow 03EF on the first 100ms world update.
fn standard_blitz_countdown(room: &mut Room, frames: &mut [crate::replication::SeatTickFrame]) {
    use halcyon_sim::map_blitz::BLITZ_PREP_TICKS;
    let tick = room.world.tick;
    let start = tick == TICK_HZ / 10;
    if !start && !tick.is_multiple_of(BLITZ_STAGE_SPEED_PULSE_TICKS) {
        return;
    }
    let mut batch = Vec::new();
    for team in [1, 0] {
        for index in (0..room.seats.len()).rev() {
            let hero = &room.world.entities[index];
            if hero.team != team || hero.kind != Kind::Hero {
                continue;
            }
            let id = hero.id;
            batch.clear();
            if start {
                batch.push(shopping_delay(id, BLITZ_PREP_TICKS as f32 / TICK_HZ as f32));
            } else {
                standard_blitz_pad(room, id, false, &mut batch);
            }
            for ((seat, view), frame) in room
                .seats
                .iter()
                .zip(&room.scene_views)
                .zip(frames.iter_mut())
            {
                if seat.gameplay_peer().is_some() && view.knows(id) {
                    frame.phase1_declare_aoi.extend(batch.iter().cloned());
                }
            }
            publish_stage(room, id, &batch);
        }
    }
}

// These self grants only need the roster slot, including on an observer
// connection with no dynamic scene.
fn publish_stage(room: &mut Room, hero: u32, batch: &[Message]) {
    room.project_observer_views(|view, _| view.knows(hero).then(|| batch.to_vec()));
}

fn match_start_ticks(world: &World, hero: u32, end: u64) -> u64 {
    if refreshes_match_start_boost(world) {
        return world.blitz_spawn_speed_remaining_ticks(hero);
    }
    let ticks = (end + BOOST_TICKS).saturating_sub(world.tick);
    if ticks > 0 {
        if world.is_5v5_enabled() {
            if !world
                .hero_5v5_status(hero)
                .is_some_and(|s| s.homeguard_active)
            {
                return 0;
            }
        } else if world
            .entities
            .gameplay_index(hero)
            .is_some_and(|i| world.entities.respawn_tick(i) > 0)
        {
            return 0;
        }
    }
    ticks
}

pub(crate) fn opening(room: &Room, hero: u32, batch: &mut Vec<Message>) {
    let world = &room.world;
    let Some(end) = prep_ticks(world) else { return };
    let actor = u32::from(wire_id(hero));
    if world.tick < end {
        let remaining = end.saturating_sub(world.tick) as f32 / TICK_HZ as f32;
        if remaining > 0.0 {
            batch.push(shopping_delay(hero, remaining));
        }
    } else {
        let ticks = match_start_ticks(world, hero, end);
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
                room.allocate_combat_buff_instance(),
                definition,
                recharge_ticks as f32 / TICK_HZ as f32,
                actor,
            ));
        }
    }
}

/// Prep pulses are public. Later visits and the tail after leaving the pad
/// are only observable while the hero is in sight.
pub(crate) fn opening_rise_mid_match_speed(
    room: &Room,
    hero: u32,
    team: Option<u8>,
    visible: bool,
    batch: &mut Vec<Message>,
) {
    let world = &room.world;
    let is_fold = room
        .known_queue
        .is_some_and(|queue| queue.mode().is_halcyon_fold());
    if (!world.is_5v5_enabled() && !is_fold) || world.tick == 0 {
        return;
    }
    let Some(end) = prep_ticks(world) else { return };
    if world.tick > end && !visible {
        return;
    }
    let remaining = if world.tick <= end && world.is_5v5_enabled() {
        HOMEGUARD_DURATION_TICKS - world.tick % BLITZ_STAGE_SPEED_PULSE_TICKS
    } else {
        let Some(index) = hero_index(hero) else {
            return;
        };
        let live = if world.is_5v5_enabled() {
            // Respawn runs after the simulation's pad update. A pulse can
            // already be on the wire one tick before homeguard becomes active.
            let live = world.homeguard_remaining_ticks_5v5(hero);
            if live == 0 && world.entities.respawn_tick(index) != world.tick {
                return;
            }
            live
        } else {
            0
        };
        let deadlines = room.rise_pulses[index].speed_until;
        let latest = deadlines[0].max(deadlines[1]);
        let until = team.map_or(latest, |t| deadlines[usize::from(t)]);
        if world.is_5v5_enabled()
            && world.tick >= end + BOOST_TICKS
            && until < latest
            && world
                .hero_5v5_status(hero)
                .is_some_and(|s| !s.in_own_spawn_stage)
        {
            // As in visible_rise_homeguard, a previously hidden visit can
            // reveal the movement tail when the enemy appears off the pad.
            live
        } else {
            until.saturating_sub(world.tick)
        }
    };
    if remaining > 0 {
        let actor = u32::from(wire_id(hero));
        batch.push(timed(
            actor,
            room.allocate_combat_buff_instance(),
            BuffDefinition::SpawnStageMidMatchSpeedBoost,
            remaining as f32 / TICK_HZ as f32,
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
    let max_prep = standard.max(five_lane);
    if !matches!(buff.prefix.target, 1500..=65534)
        || buff.prefix.instance == 0
        || !seconds.is_finite()
        || seconds <= 0.0
        || seconds > max_prep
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
    if !super::modes_3v3_blitz::is_managed(room.known_queue) && !room.world.is_5v5_enabled() {
        return;
    }
    if room.standard_blitz_pvp() && room.world.blitz_prep_active() {
        standard_blitz_countdown(room, frames_by_seat);
        return;
    }
    let prep_end = prep_ticks(&room.world);
    let refresh_match_start = refreshes_match_start_boost(&room.world);

    // Every tick after prep: detect early combat cancellation of `def=254` Homeguard (`#339`)
    // and immediately cancel it via `0x0445` on every seat that observed it active.
    if let Some(end) = prep_end
        && room.world.tick > end
    {
        for index in 0..room.world.entities.len() {
            let hero = room.world.entities.view(index);
            if hero.kind != Kind::Hero || hero.team > 1 {
                continue;
            }
            if let Some(i) = hero_index(hero.id)
                && ((room.world.is_5v5_enabled()
                    && (hero.hp() <= 0. || room.world.homeguard_remaining_ticks_5v5(hero.id) == 0))
                    || (room
                        .known_queue
                        .is_some_and(|queue| queue.mode().is_halcyon_fold())
                        && hero.hp() <= 0.))
            {
                room.rise_pulses[i].speed_until = [0; 2];
            }
            if hero.hp() <= 0. {
                continue;
            }
            let id = hero.id;
            let speed_inst = instance(SPEED_BOOST_BASE_INSTANCE, id);
            if match_start_ticks(&room.world, id, end) > 0 {
                continue;
            }
            let early_cancel = room.world.tick < end + BOOST_TICKS;
            let cancel_msg = early_cancel.then(|| {
                BuffMutation {
                    target: u32::from(wire_id(id)),
                    instance: speed_inst,
                    change: BuffChange::Cancel,
                    padding: &[],
                }
                .to_message()
                .expect("cancel homeguard speed boost")
            });
            let mut emitted_cancel = false;
            for (seat_idx, seat) in room.seats.iter().enumerate() {
                let had_active = room.scene_views[seat_idx]
                    .mirror
                    .get_mut(id)
                    .is_some_and(|m| m.active_buffs.remove(&speed_inst).is_some());
                if had_active
                    && let Some(msg) = &cancel_msg
                    && seat.scene_events_ready()
                    && seat.gameplay_peer().is_some()
                    && let Some(seat_frame) = frames_by_seat.get_mut(seat_idx)
                {
                    seat_frame.phase1_declare_aoi.push(msg.clone());
                    emitted_cancel = true;
                }
            }
            if emitted_cancel && let Some(msg) = cancel_msg {
                publish_stage(room, id, &[msg]);
            }
        }
    }

    if !room
        .world
        .tick
        .is_multiple_of(BLITZ_STAGE_SPEED_PULSE_TICKS)
    {
        return;
    }
    let unlock = prep_end == Some(room.world.tick);
    let solo_rise = room.world.is_5v5_enabled()
        && room.known_queue == Some(halcyon_protocol::ce::KnownQueue::SoloBots);
    // c65272bb declares all ten heroes on their pads and pulses compact
    // 251/253 on both teams throughout the public shopping countdown.
    // Do not consult a hidden hero's current position to infer that state.
    let public_spawn = solo_rise && prep_end.is_some_and(|end| room.world.tick <= end);
    for index in 0..room.world.entities.len() {
        let hero = room.world.entities.view(index);
        if hero.kind != Kind::Hero || hero.hp() <= 0. || hero.team > 1 {
            continue;
        }
        let id = hero.id;
        let actor = u32::from(wire_id(id));
        let mut unlock_cancel = Vec::new();
        let mut frames = Vec::new();
        if unlock {
            unlock_cancel.push(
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
                opening(room, id, &mut frames);
            }
        }
        let public_prefix = frames.len();
        let mut pulse = |definition: BuffDefinition, duration, source| {
            let instance = room.allocate_combat_buff_instance();
            frames.push(timed(actor, instance, definition, duration, source));
        };
        let own_stage = public_spawn || room.world.in_spawn_stage(hero.team, hero.position());
        let starts_speed = refresh_match_start
            && room.world.blitz_spawn_speed_remaining_ticks(id) == BLITZ_STAGE_SPEED_DURATION_TICKS;
        if starts_speed {
            // The opening snapshot already includes the overlapping 256.
            opening(room, id, &mut frames);
        } else if own_stage {
            if room.world.blitz_state().is_some() {
                pulse(
                    BuffDefinition::SpawnStageRechargeAndAlwaysSpeedBoost,
                    1.5,
                    actor,
                );
            } else {
                pulse(
                    BuffDefinition::SpawnStageRecharge,
                    RISE_RECHARGE_TICKS as f32 / TICK_HZ as f32,
                    actor,
                );
                pulse(
                    BuffDefinition::SpawnStageMidMatchSpeedBoost,
                    HOMEGUARD_DURATION_TICKS as f32 / TICK_HZ as f32,
                    actor,
                );
            }
        } else if room.world.in_spawn_stage(1 - hero.team, hero.position()) {
            pulse(BuffDefinition::SpawnStageMurder, 0.5, u32::MAX);
        }
        if !unlock_cancel.is_empty() || !frames.is_empty() {
            let legacy = room.legacy_aral();
            let private_visit =
                (solo_rise && !public_spawn && own_stage) || (refresh_match_start && !unlock);
            let eligible =
                [0, 1].map(|team| !private_visit || room.world.visible_index(team, index));
            if (room.world.is_5v5_enabled()
                || room
                    .known_queue
                    .is_some_and(|queue| queue.mode().is_halcyon_fold()))
                && own_stage
                && let Some(i) = hero_index(id)
            {
                let pulses = &mut room.rise_pulses[i];
                for (team, seen) in eligible.into_iter().enumerate() {
                    if seen {
                        pulses.recharge_until[team] = room.world.tick + RISE_RECHARGE_TICKS;
                        pulses.speed_until[team] = room.world.tick + HOMEGUARD_DURATION_TICKS;
                    }
                }
            }
            for (seat_idx, seat) in room.seats.iter().enumerate() {
                let team = usize::from(room.world.entities[seat_idx].team);
                if seat.scene_events_ready()
                    && room.scene_views[seat_idx].knows(id)
                    && seat.gameplay_peer().is_some()
                    && let Some(seat_frame) = frames_by_seat.get_mut(seat_idx)
                {
                    if !unlock_cancel.is_empty() {
                        seat_frame
                            .phase1_declare_aoi
                            .extend(unlock_cancel.iter().cloned());
                    }
                    if (!legacy || room.visible[team].contains(&id)) && !frames.is_empty() {
                        // The Solo loading snapshot declares all ten heroes. Knowing
                        // an actor does not reveal its subsequent fountain visits.
                        let sent = if !eligible[team] {
                            &frames[..public_prefix]
                        } else {
                            &frames[..]
                        };
                        seat_frame.phase1_declare_aoi.extend(sent.iter().cloned());
                    }
                }
            }
            let mut observer_frames = unlock_cancel;
            observer_frames.extend(frames);
            publish_stage(room, id, &observer_frames);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol_invariants_tests::confirm_solo_room;
    use halcyon_protocol::Fields;

    #[tokio::test]
    async fn rise_reconnect_does_not_restart_homeguard_after_combat() {
        use halcyon_sim::{Command, Position};

        let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.tick = FIVE_LANE_PREP_TICKS;
        collect_into_frames(&mut room, &mut []);
        let world = &mut room.world;
        let enemy = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team == 1)
            .unwrap();
        let hero = world.entities[0].id;
        world.tick = FIVE_LANE_PREP_TICKS + 1;
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world
            .entities
            .set_position(enemy, Position { x: 1., y: 0. });
        assert!(world.hero_5v5_status(hero).unwrap().homeguard_active);
        world
            .command(hero, Command::Attack(world.entities[enemy].id))
            .unwrap();
        for _ in 0..2 * TICK_HZ {
            world.step();
            if !world.hero_5v5_status(hero).unwrap().homeguard_active {
                break;
            }
        }
        assert!(!world.hero_5v5_status(hero).unwrap().homeguard_active);
        collect_into_frames(&mut room, &mut []);
        let mut batch = Vec::new();
        opening(&room, hero, &mut batch);
        opening_rise_mid_match_speed(&room, hero, Some(0), true, &mut batch);
        assert!(batch.is_empty());
    }

    #[tokio::test]
    async fn rise_reconnect_keeps_the_last_speed_pulse_when_an_ally_leaves_the_pad() {
        let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let ally = (1..room.picks.len())
            .find(|&i| room.world.entities[i].team == room.world.entities[0].team)
            .unwrap();
        let hero = room.world.entities[ally].id;
        let speed = |batch: &[Message]| {
            batch
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(app))
                        if app.prefix.target == u32::from(wire_id(hero))
                            && app.prefix.definition
                                == BuffDefinition::SpawnStageMidMatchSpeedBoost.as_raw() =>
                    {
                        Some(app.prefix.duration())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        room.world.tick = FIVE_LANE_PREP_TICKS;
        let mut frame = crate::replication::SeatTickFrame::default();
        collect_into_frames(&mut room, std::slice::from_mut(&mut frame));
        assert_eq!(speed(&frame.phase1_declare_aoi), [5.]);
        room.world
            .entities
            .set_position(ally, halcyon_sim::Position { x: 0., y: 0. });
        for _ in 0..TICK_HZ {
            room.world.tick += 1;
            let mut frame = crate::replication::SeatTickFrame::default();
            collect_into_frames(&mut room, std::slice::from_mut(&mut frame));
            assert!(speed(&frame.phase1_declare_aoi).is_empty());
        }
        assert_eq!(
            speed(&super::super::rise_opening(&mut room, 0).unwrap()),
            [4.]
        );
        room.world.tick += 4 * TICK_HZ;
        assert!(speed(&super::super::rise_opening(&mut room, 0).unwrap()).is_empty());
    }

    #[tokio::test]
    async fn rise_reconnect_on_a_respawn_pulse_uses_the_advertised_deadline() {
        let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let hero = room.world.entities[0].id;
        let respawn = 31 * TICK_HZ;
        room.world.tick = respawn;
        room.world.entities.set_respawn(0, respawn);
        assert_eq!(room.world.homeguard_remaining_ticks_5v5(hero), 0);
        collect_into_frames(&mut room, &mut []);
        for expected in [5., 4.95] {
            let mut restored = Vec::new();
            opening_rise_mid_match_speed(&room, hero, Some(0), true, &mut restored);
            assert_eq!(restored.len(), 1);
            assert!(
                matches!(restored[0].fields(), Ok(Fields::BuffApplication(app))
                if app.prefix.definition == BuffDefinition::SpawnStageMidMatchSpeedBoost.as_raw()
                    && (app.prefix.duration() - expected).abs() < 0.005)
            );
            room.world.step();
        }
    }

    #[tokio::test]
    async fn rise_reconnect_exposes_only_prep_pulses_and_visible_homeguard() {
        let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let hero = room.world.entities[0].id;
        let speed = |room: &Room, visible| {
            let mut batch = Vec::new();
            opening_rise_mid_match_speed(room, hero, Some(0), visible, &mut batch);
            batch
                .iter()
                .map(|m| {
                    let Ok(Fields::BuffApplication(b)) = m.fields() else {
                        panic!("speed pulse")
                    };
                    assert_eq!(
                        b.prefix.definition,
                        BuffDefinition::SpawnStageMidMatchSpeedBoost.as_raw()
                    );
                    assert_eq!(b.prefix.source, u32::from(wire_id(hero)));
                    assert_eq!(b.prefix.target, b.prefix.source);
                    assert_ne!(b.prefix.instance, 0);
                    b.prefix.duration()
                })
                .collect::<Vec<_>>()
        };
        room.world.tick = 0;
        assert!(speed(&room, true).is_empty());
        room.world.tick = FIVE_LANE_PREP_TICKS - TICK_HZ / 4;
        assert_eq!(speed(&room, false), [4.75]);
        room.world.tick = FIVE_LANE_PREP_TICKS;
        collect_into_frames(&mut room, &mut []);
        room.world.tick = FIVE_LANE_PREP_TICKS + TICK_HZ / 4;
        assert!(speed(&room, false).is_empty());
        assert_eq!(speed(&room, true), [4.75]);
        room.world.tick = 40 * TICK_HZ - 1;
        room.world.step();
        collect_into_frames(&mut room, &mut []);
        room.world
            .entities
            .set_position(0, halcyon_sim::Position { x: 0., y: 0. });
        room.world.tick += TICK_HZ;
        assert_eq!(room.world.homeguard_remaining_ticks_5v5(hero), 4 * TICK_HZ);
        assert!(speed(&room, false).is_empty());
        assert_eq!(speed(&room, true), [4.]);
        room.world.tick += 4 * TICK_HZ;
        assert!(speed(&room, true).is_empty());
    }

    #[tokio::test]
    async fn overlapping_stage_pulses_get_fresh_handles_and_interrupt_only_the_latest_boost() {
        use crate::replication::SeatTickFrame;
        use BuffDefinition::{
            ShopAllowStorePurchase, SpawnStageMidMatchSpeedBoost, SpawnStageRecharge,
            SpawnStageRechargeAndAlwaysSpeedBoost,
        };

        for mode in ["5v5_bots_solo", "blitz_bots_solo"] {
            let (_rooms, _, shared, _rx, _) = confirm_solo_room(mode, None, None);
            let mut room = shared.lock().unwrap();
            let rise = room.world.is_5v5_enabled();
            let hero = room.world.entities[0].id;
            let actor = u32::from(wire_id(hero));
            let mut instances = std::collections::BTreeSet::new();
            let mut latest = None;
            for tick in [40 * TICK_HZ, 40 * TICK_HZ + BLITZ_STAGE_SPEED_PULSE_TICKS] {
                room.world.tick = tick;
                let mut frame = SeatTickFrame::default();
                let definitions = if rise {
                    collect_into_frames(&mut room, std::slice::from_mut(&mut frame));
                    [SpawnStageRecharge, SpawnStageMidMatchSpeedBoost]
                } else {
                    standard_blitz_pad(&room, hero, false, &mut frame.phase1_declare_aoi);
                    [
                        SpawnStageRechargeAndAlwaysSpeedBoost,
                        ShopAllowStorePurchase,
                    ]
                };
                for definition in definitions {
                    let instance = frame
                        .phase1_declare_aoi
                        .iter()
                        .find_map(|m| match m.fields() {
                            Ok(Fields::BuffApplication(app))
                                if app.prefix.target == actor
                                    && app.prefix.definition == definition.as_raw() =>
                            {
                                Some(app.prefix.instance)
                            }
                            _ => None,
                        })
                        .expect("stage pulse");
                    assert!(instance != 0 && instances.insert(instance));
                    if definition == SpawnStageMidMatchSpeedBoost {
                        latest = Some(instance);
                    }
                }
                room.scene_views[0]
                    .mirror
                    .observe_batch(&frame.phase1_declare_aoi, tick);
            }
            if let Some(instance) = latest {
                // No simulation boost remains, but the last advertised pulse is live.
                let cancel =
                    visible_rise_homeguard(&room, hero, true, &room.scene_views[0].mirror).unwrap();
                let mutation = cancel.buff_mutation().unwrap();
                assert_eq!(
                    (mutation.instance, mutation.change),
                    (instance, BuffChange::Cancel)
                );
                let tick = room.world.tick;
                room.scene_views[0].mirror.observe_sent(&cancel, tick);
                assert!(
                    visible_rise_homeguard(&room, hero, true, &room.scene_views[0].mirror)
                        .is_none()
                );
            }
        }
    }

    #[tokio::test]
    async fn rise_homeguard_reveal_restores_only_the_unseen_tail_once() {
        use crate::transport::Delivery;
        use halcyon_protocol::{ModifyVisibilityBody, Opcode};
        use halcyon_sim::Position;

        let (_rooms, _, shared, mut rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        for seat in 0..room.picks.len() {
            room.world.entities[seat].bot = false;
        }
        let enemy = (0..room.picks.len())
            .find(|&i| room.world.entities[i].team == 1)
            .unwrap();
        let hero = room.world.entities[enemy].id;
        let actor = u32::from(wire_id(hero));
        let mut tick = |room: &mut Room| {
            room.tick();
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect::<Vec<_>>()
        };
        let is_speed = |message: &Message| {
            matches!(message.fields(),
            Ok(Fields::BuffApplication(app))
            if app.prefix.target == actor && app.prefix.definition == 253)
        };
        let home = room.world.entities.position(0);
        room.world.tick = 40 * TICK_HZ - 1;
        room.world
            .entities
            .set_position(enemy, Position { x: 101., y: -3. });
        let hidden = tick(&mut room);
        assert!(!room.visible[0].contains(&hero));
        assert!(!hidden.iter().any(is_speed));
        assert_eq!(room.world.homeguard_remaining_ticks_5v5(hero), 5 * TICK_HZ);

        // The enemy leaves the pad in fog. At the first sighting 33 ticks
        // remain, matching the mid-route reveal of Tony in the Rise replay.
        room.world
            .entities
            .set_position(enemy, Position { x: 2., y: 0. });
        room.world.tick += 5 * TICK_HZ - 34;
        room.world
            .entities
            .set_position(0, Position { x: 1., y: 0. });
        let seen = tick(&mut room);
        let reveal = seen
            .iter()
            .position(|message| {
                message.is(Opcode::ModifyVisibility)
                    && ModifyVisibilityBody::read_body(&message.body)
                        .is_ok_and(|b| b.actor == actor && b.index == 1 && b.masks[0] != 0)
            })
            .expect("enemy is visible");
        let applications: Vec<_> = seen
            .iter()
            .enumerate()
            .filter(|(_, m)| is_speed(m))
            .collect();
        let [(at, message)] = applications.as_slice() else {
            panic!("expected one restored speed effect");
        };
        assert!(reveal < *at);
        let Ok(Fields::BuffApplication(app)) = message.fields() else {
            unreachable!()
        };
        let instance = app.prefix.instance;
        assert_ne!(instance, 0);
        assert_eq!(app.prefix.source, actor);
        assert_eq!(app.prefix.duration_bits, 0x3e9a); // binary16 1.65 s
        assert!(app.extras.is_none());
        let mut reconnect = Vec::new();
        opening_rise_mid_match_speed(&room, hero, Some(0), true, &mut reconnect);
        assert_eq!(reconnect.len(), 1);
        assert!(
            matches!(reconnect[0].fields(), Ok(Fields::BuffApplication(restored))
            if restored.prefix.definition == app.prefix.definition
                && restored.prefix.duration_bits == app.prefix.duration_bits)
        );
        assert!(!seen.iter().any(|m| matches!(m.fields(),
            Ok(Fields::BuffApplication(b)) if b.prefix.target == actor && matches!(b.prefix.definition, 251 | 254))));

        for remaining in [true, false] {
            // Mid-lane towers can hold sight for 36 ticks. Move the enemy
            // beyond that sight halo without re-entering its own pad.
            room.world
                .entities
                .set_position(enemy, Position { x: 65., y: 0. });
            room.world.entities.set_position(0, home);
            let hidden = tick(&mut room);
            assert!(!room.visible[0].contains(&hero));
            assert!(!hidden.iter().any(is_speed));
            if !remaining {
                room.world.tick += 2 * TICK_HZ;
            }
            room.world
                .entities
                .set_position(enemy, Position { x: 2., y: 0. });
            room.world
                .entities
                .set_position(0, Position { x: 1., y: 0. });
            let again = tick(&mut room);
            assert!(room.visible[0].contains(&hero));
            assert_eq!(
                room.world.homeguard_remaining_ticks_5v5(hero) > 0,
                remaining
            );
            assert!(!again.iter().any(is_speed));
            assert!(
                !again
                    .iter()
                    .any(|m| m.buff_mutation().is_some_and(|b| b.instance == instance))
            );
        }
    }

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
        super::opening(&room, 1, &mut rejoin);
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
        opening(&room, 1, &mut overlap_snapshot);
        assert!(overlap_snapshot.iter().any(|message| matches!(
            message.fields(),
            Ok(Fields::BuffApplication(buff))
                if buff.prefix.definition == BuffDefinition::SpawnStageRechargeAndAlwaysSpeedBoost.as_raw()
                    && buff.prefix.instance != 0
                    && buff.prefix.duration() == 1.
        )));
        assert!(advance_to(&mut room, 17).is_empty());
        let mut snapshot = Vec::new();
        opening(&room, 1, &mut snapshot);
        assert!(
            matches!(snapshot[0].fields(), Ok(Fields::BuffApplication(buff))
            if buff.prefix.instance == SPEED_BOOST_BASE_INSTANCE && buff.prefix.duration() == 18.)
        );
        assert_eq!(snapshot.len(), 1);
        assert!(advance_to(&mut room, 36).is_empty());
        snapshot.clear();
        opening(&room, 1, &mut snapshot);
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

    #[tokio::test]
    async fn sprint9_opening_fountain_height_and_remaining_shopping_delay_countdown() {
        let (_rooms, _id, shared, _rx, opening_batch) =
            confirm_solo_room("blitz_bots_solo", None, None);
        // Opening 0x03F3 on Halcyon Fold must place Blue heroes at y=1.27 and Red heroes at y=1.75.
        let mut saw_blue = false;
        let mut saw_red = false;
        for msg in &opening_batch {
            if msg.is(crate::Opcode::HeroSpawn)
                && let Ok(body) = halcyon_protocol::HeroSpawnBody::read_body(&msg.body)
            {
                if body.team == 1 {
                    assert!(
                        (1.20..=1.35).contains(&body.position[1]),
                        "blue hero {} y={} must match Halcyon Fold blue fountain elevation (~1.25..1.27)",
                        body.actor,
                        body.position[1]
                    );
                    saw_blue = true;
                } else if body.team == 2 {
                    assert!(
                        (1.65..=1.85).contains(&body.position[1]),
                        "red hero {} y={} must match Halcyon Fold red fountain elevation (~1.75)",
                        body.actor,
                        body.position[1]
                    );
                    saw_red = true;
                }
            }
        }
        assert!(saw_blue && saw_red);

        // At t=5.0s (tick 100), `opening` emits remaining 10.0s (not hardcoded 15.0s) and is recordable.
        let mut room = shared.lock().unwrap();
        room.world.tick = 5 * TICK_HZ;
        let mut mid_prep = Vec::new();
        opening(&room, 1, &mut mid_prep);
        let delay = mid_prep
            .iter()
            .find_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b))
                    if b.prefix.definition
                        == BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw() =>
                {
                    Some(b)
                }
                _ => None,
            })
            .expect("mid-prep ShoppingDelay");
        assert!(recordable_shopping_delay(delay));
        assert_eq!(f32::from_bits(delay.extras.unwrap().words[0]), 10.0);
    }

    #[tokio::test]
    async fn start_match_preceded_by_zero_world_clock_and_no_t3s_duplicate_shopping_delay() {
        use crate::host::manager::Rooms;
        use halcyon_types::{MatchHost, Reservation};
        use uuid::Uuid;

        // 1. Fresh solo room: `ClockSync` confirmation must emit `0x0451 SyncWorldClock(0.0)`
        // immediately before `0x03EF StartMatch` in the same batch so `libGameKindred.so`
        // snapshots `banner.start_clock == 0.0` with 0.00s drift.
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 2, None);
        let id = Uuid::new_v4();
        let owner = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: vec![owner],
                teams: vec![0],
                mode: "blitz_bots_solo".into(),
                difficulty: None,
            })
            .unwrap();
        let raw_shared = rooms.room(id).unwrap();
        let reply = {
            let mut raw = raw_shared.lock().unwrap();
            let (tx, _rx) = tokio::sync::mpsc::channel(16);
            raw.attach(owner, tx, tokio::sync::watch::channel(false).0)
                .unwrap();
            raw.receive(0, 0, Message::known(crate::Opcode::DraftLockHero, [0; 6]))
                .unwrap();
            raw.phase_start = std::time::Instant::now() - std::time::Duration::from_secs(8);
            raw.tick();
            raw.receive(
                0,
                0,
                Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
            )
            .unwrap();
            raw.receive(
                0,
                0,
                Message::known(crate::Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
            )
            .unwrap();
            raw.seats[0].scene_written = true;
            raw.receive(0, 0, Message::known(crate::Opcode::ClockSync, [0; 6]))
                .unwrap()
        };
        let start_idx = reply
            .iter()
            .position(|m| m.is(crate::Opcode::StartMatch))
            .expect("ClockSync reply contains StartMatch");
        assert!(
            start_idx > 0,
            "StartMatch must be preceded by SyncWorldClock"
        );
        let clock_msg = &reply[start_idx - 1];
        assert!(
            clock_msg.is(crate::Opcode::SyncWorldClock),
            "message immediately before StartMatch must be SyncWorldClock, got {:?}",
            clock_msg.known_opcode()
        );
        let clock_sec = f32::from_be_bytes(clock_msg.body[..4].try_into().unwrap());
        assert_eq!(clock_sec, 0.0);

        // 2. Stepping through t=3.0s (tick 60) must NOT emit a duplicate def=255 ShoppingDelay.
        let (_rooms, _id, shared, mut rx, _opening_batch) =
            confirm_solo_room("blitz_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        let mut saw_duplicate_delay = false;
        let mut saw_unlock_cancel = false;
        while room.world.tick < 15 * TICK_HZ {
            room.tick();
            while let Ok(batch) = rx.try_recv() {
                for msg in batch.into_records() {
                    if let Ok(Fields::BuffApplication(b)) = msg.fields()
                        && b.prefix.definition
                            == BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw()
                    {
                        saw_duplicate_delay = true;
                    }
                    if let Some(mutation) = msg.buff_mutation()
                        && mutation.target == 1500
                        && mutation.instance == SHOPPING_DELAY_BASE_INSTANCE
                        && mutation.change == BuffChange::Cancel
                    {
                        saw_unlock_cancel = true;
                    }
                }
            }
        }
        assert!(
            !saw_duplicate_delay,
            "prep ticks must not re-emit duplicate def=255 ShoppingDelay at t=3s"
        );
        assert!(
            saw_unlock_cancel,
            "ShoppingDelay instance 2250 must cancel cleanly at t=15.0s unlock"
        );
    }
}

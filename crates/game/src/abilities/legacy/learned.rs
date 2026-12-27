//! The three ARAL previews contain 138 grants across both teams, including
//! all opening ranks of the five other seats before combat. A grant carries
//! the hero's primary selector, not the zero-based skill button.
use crate::abilities::catalog;
use crate::replication::messages::wire_id;
use crate::room::state::Seat;
use crate::transport::{Delivery, TeamBatch};
use crate::{Message, Room};
use halcyon_protocol::{
    ActorResource, AttributeChange, BuffChange, BuffMutation, CooldownMode, ModifyCooldownBody,
    ResourceChange,
};
use halcyon_sim::{
    AbilitySlot, AlphaRebootTimer, Event, Kind, NativeItemStat, ProgressionEvent, World,
};

const ALPHA_C_COOLDOWN_KEY: u32 = halcyon_data::fnv1a_32_const("Ability__Alpha__C");

#[cfg(test)]
mod fixtures;

pub(in crate::abilities) fn append_effects(
    room: &mut Room,
    index: usize,
    slot: AbilitySlot,
    grant: &mut Vec<Message>,
) {
    crate::abilities::hero_wire::varya::learn(
        &room.world,
        &mut room.ability_wire,
        index,
        slot,
        grant,
    );
    let world = &room.world;
    let hero = &world.entities[index];
    grant.extend(passive_delta(world, hero.id, slot));
    if slot == AbilitySlot::B
        && hero.type_id == halcyon_data::EntityTemplate::Gwen.as_raw()
        && world.entities.ability_ranks(index)[slot as usize] == 1
        && world.aral_gwen_travel_speed(hero.id).is_some()
    {
        crate::modes::scene::hero_passives::learn_skedaddle(hero.id, grant);
        return;
    }
    if slot != AbilitySlot::B
        || hero.type_id != halcyon_data::EntityTemplate::Ardan.as_raw()
        || !(world.is_aral_lane() || world.is_5v5_enabled())
    {
        return;
    }
    let Some((current, capacity)) = world.actor_secondary_resource(hero.id) else {
        return;
    };
    let actor = u32::from(wire_id(hero.id));
    // ARAL 04 #1838..39, #1847, #1872, #24956, #32501. Only
    // learning the first rank fills resource 3; upgrading leaves the
    // existing cooldown in place and changes the capacity.
    grant.push(
        AttributeChange {
            actor,
            source: u32::MAX,
            value: capacity,
            index: AttributeChange::MAX_ALT_ENERGY_INDEX,
            layer: 0,
            set_mode: 1,
        }
        .message(),
    );
    if world.entities.ability_ranks(index)[slot as usize] == 1 {
        grant.push(
            ResourceChange {
                actor,
                value: current,
                index: ActorResource::SecondaryResource.raw(),
                set_mode: 1,
                flags: [1, 0],
            }
            .message(),
        );
    }
}

/// The permanent stat a passive rank adds, sent right after its grant:
/// Glaive B in b98d3255 (#4184..4185, #10430..10431) and Lyra C in ff8a37e1
/// (#21828..21829, #56218..56219, #91410..91411). A rank only adds the
/// difference from the previous one.
pub(crate) fn passive_delta(world: &World, source: u32, slot: AbilitySlot) -> Option<Message> {
    use halcyon_data::EntityTemplate;
    let index = world.entities.gameplay_index(source)?;
    let rank = world.entities.ability_ranks(index)[slot as usize];
    let hero = EntityTemplate::from_raw(world.entities[index].type_id)?;
    let (stat, value) = match (hero, slot, rank) {
        (EntityTemplate::Glaive, AbilitySlot::B, 1) => (NativeItemStat::CritChance, 0.1),
        (EntityTemplate::Glaive, AbilitySlot::B, 2..=5) => (NativeItemStat::CritChance, 0.05),
        (_, AbilitySlot::C, 1..=3) => (NativeItemStat::AttackRange, range_per_rank(hero)?),
        _ => return None,
    };
    Some(passive_modifier(source, stat, value))
}

fn range_per_rank(hero: halcyon_data::EntityTemplate) -> Option<f32> {
    use halcyon_data::EntityTemplate;
    match hero {
        EntityTemplate::Lyra => Some(0.5),
        EntityTemplate::Baron => Some(0.6),
        _ => None,
    }
}

/// Crit chance is embedded in HeroSpawnBody. Attack range has no spawn
/// field, so a fresh declaration needs the total earned across all C ranks.
pub(crate) fn range_snapshot(world: &World, source: u32) -> Option<Message> {
    let index = world.entities.gameplay_index(source)?;
    let hero = halcyon_data::EntityTemplate::from_raw(world.entities[index].type_id)?;
    let per_rank = range_per_rank(hero)?;
    let rank = world.entities.ability_ranks(index)[AbilitySlot::C as usize];
    (1..=3).contains(&rank).then(|| {
        passive_modifier(
            source,
            NativeItemStat::AttackRange,
            per_rank * f32::from(rank),
        )
    })
}

fn passive_modifier(source: u32, stat: NativeItemStat, value: f32) -> Message {
    AttributeChange {
        actor: wire_id(source).into(),
        source: u32::MAX,
        value,
        index: stat.wire_index(),
        layer: 1,
        set_mode: 0,
    }
    .message()
}

/// Learning C during a recharge restates the button's cooldown and the 684
/// effect with the time left (ff8a37e1 #24836..24840). Learning it while the
/// reboot is ready sends neither (#63296).
pub(crate) fn recharge_sync(world: &World, source: u32, slot: AbilitySlot) -> Vec<Message> {
    let mut sync = Vec::new();
    if slot == AbilitySlot::C
        && (world.is_aral_lane() || world.is_5v5_enabled())
        && let Some(AlphaRebootTimer::Recharging {
            instance,
            remaining,
        }) = world.alpha_reboot_timer(source)
        && let Some(instance) = instance.checked_add(u32::from(wire_id(0)))
    {
        sync_reboot_recharge(wire_id(source).into(), instance, remaining, &mut sync);
    }
    sync
}

fn sync_reboot_recharge(owner: u32, instance: u32, remaining: f32, grant: &mut Vec<Message>) {
    grant.push(
        ModifyCooldownBody::from_mode(owner, ALPHA_C_COOLDOWN_KEY, remaining, CooldownMode::Set)
            .encode_padded(),
    );
    grant.extend(
        BuffMutation {
            target: owner,
            instance,
            change: BuffChange::Duration(remaining),
            padding: &[],
        }
        .to_message(),
    );
}

/// Virtual players learn before their actions are submitted for this tick.
/// Human requests reply separately and do not generate Learned events.
// ActorDeath clears the generic mirror. A running 684 survives that
// clear (c65272bb #14431..34), but only on the original connection.
pub(in crate::abilities) struct RebootGrant {
    generation: u64,
    instance: u32,
    until: u64,
}

fn remember_recharge(room: &mut Room, source: u32, instance: u32) {
    for (seat, view) in room.seats.iter_mut().zip(&room.scene_views) {
        if let Some(&until) = view
            .mirror
            .get(source)
            .and_then(|hero| hero.active_buffs.get(&instance))
            && let Some(peer) = seat.gameplay_peer()
        {
            let grant = RebootGrant {
                generation: peer.generation,
                instance,
                until,
            };
            seat.native_abilities.reboot_at_death.insert(source, grant);
        }
    }
}

pub(in crate::abilities) fn publish(room: &mut Room, events: &[Event]) {
    super::energy::plan_cast_order(room, events);
    for event in events {
        if let Event::Lifecycle(halcyon_sim::LifecycleEvent::Death { id, .. }) = *event
            && let Some(AlphaRebootTimer::Recharging { instance, .. }) =
                room.world.alpha_reboot_timer(id)
            && let Some(instance) = instance.checked_add(u32::from(wire_id(0)))
        {
            remember_recharge(room, id, instance);
        }
        let Event::Progression(ProgressionEvent::Learned { source, slot }) = *event else {
            continue;
        };
        let Some(index) = room.world.entities.gameplay_index(source) else {
            continue;
        };
        let hero = &room.world.entities[index];
        if hero.kind != Kind::Hero {
            continue;
        }
        let Some(selector) = catalog::learn_operand(hero.type_id, slot) else {
            continue;
        };
        let mut grant = vec![Message::ability_learned(
            wire_id(source).into(),
            selector.into(),
        )];
        append_effects(room, index, slot, &mut grant);
        publish_grant(room, source, slot, None, &mut grant);
    }
}

/// The button timer names an ability, but the trailing duration names the
/// particular 684 grant delivered at recovery. Sight can change between
/// recovery and learning C (ff8a37e1 +919, 287.70 -> 327.95).
pub(in crate::abilities) fn witnessed_rank<'a>(
    view: &crate::replication::slots::tower_aggro::View,
    seat: Option<&Seat>,
    tick: u64,
    source: u32,
    batch: &'a [Message],
) -> &'a [Message] {
    if let Some((last, rest)) = batch.split_last()
        && let Some(update) = last.buff_mutation()
        && matches!(update.change, BuffChange::Duration(_))
        && update.target == u32::from(wire_id(source))
        && view
            .mirror
            .get(source)
            .and_then(|hero| hero.active_buffs.get(&update.instance))
            .is_none_or(|&until| until <= tick)
        && !seat.is_some_and(|seat| {
            seat.native_abilities
                .reboot_at_death
                .get(&source)
                .is_some_and(|grant| {
                    grant.instance == update.instance
                        && grant.until > tick
                        && seat
                            .gameplay_peer()
                            .is_some_and(|peer| peer.generation == grant.generation)
                })
        })
    {
        return rest;
    }
    batch
}

/// Skill ranks are public on the registered roster, regardless of sight.
/// A human player's own stream already receives the complete reply. Other
/// players see the accepted button echo before the actor-qualified grant
/// (01 #2371..2372 and #2378..2379). Observers only consume actor events.
pub(in crate::abilities) fn publish_grant(
    room: &mut Room,
    source: u32,
    slot: AbilitySlot,
    requester: Option<usize>,
    batch: &mut Vec<Message>,
) {
    let public_len = batch.len();
    batch.extend(recharge_sync(&room.world, source, slot));
    // Echoes are player-only. Reboot state follows the same sight gate as
    // publish_visible, while the rank remains public through fog.
    let grant = &batch[usize::from(requester.is_some())..];
    let mut public = None;
    let mut visible = None;
    let mut cooldown_only = None;
    let tick = room.world.tick;
    let travel = grant.iter().find(|m| {
        AttributeChange::read(m)
            .is_some_and(|a| a.index == NativeItemStat::MoveSpeedFlat.wire_index())
    });
    for (index, (seat, view)) in room.seats.iter().zip(&mut room.scene_views).enumerate() {
        let owner = requester == Some(index);
        if !view.knows(source) || (!owner && !seat.scene_events_ready()) {
            continue;
        }
        if !owner {
            let Some(peer) = seat.gameplay_peer() else {
                continue;
            };
            let team = usize::from(room.world.entities[index].team);
            let records = if public_len < batch.len() && room.visible[team].contains(&source) {
                let witnessed = witnessed_rank(view, Some(seat), tick, source, batch);
                if witnessed.len() == batch.len() {
                    visible.get_or_insert_with(|| TeamBatch::new(batch.clone()))
                } else {
                    cooldown_only.get_or_insert_with(|| TeamBatch::new(witnessed.to_vec()))
                }
            } else {
                public.get_or_insert_with(|| TeamBatch::new(batch[..public_len].to_vec()))
            };
            peer.send(Delivery::Team(records.clone()));
        }
        if let Some(delta) = travel {
            view.mirror.observe_sent(delta, room.world.tick);
        }
    }
    // A public rank and its controller changes also apply to observers
    // whose opening declared the hero without a native scene.
    room.project_observer_views(|view, _| {
        view.knows(source)
            .then(|| witnessed_rank(view, None, tick, source, grant).to_vec())
    });
    if let Some(index) = requester {
        batch.truncate(
            witnessed_rank(
                &room.scene_views[index],
                Some(&room.seats[index]),
                tick,
                source,
                batch,
            )
            .len(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abilities;
    use crate::{Opcode, Peer, Rooms};
    use halcyon_protocol::{HeroSpawnBody, ce::KnownQueue};
    use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    fn grant(slot: AbilitySlot) -> Event {
        ProgressionEvent::Learned { source: 5, slot }.into()
    }

    fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect()
    }

    #[test]
    fn reboot_recharge_sync_matches_the_recorded_bodies() {
        use crate::modes::aral::fixtures::bytes;
        let mut sent = Vec::new();
        sync_reboot_recharge(0x05dd, 0x1572, f32::from_bits(0x41d3_9481), &mut sent);
        for m in &mut sent {
            m.pad_transport_body();
        }
        // ff8a37e1 #24837 and #24840.
        assert_eq!(sent.len(), 2);
        assert!(sent[0].is(Opcode::ModifyCooldown));
        assert_eq!(sent[0].body, bytes("000005ddb3dc27c441d394810100"));
        assert!(sent[1].is(Opcode::ModifyBuffDuration));
        assert_eq!(sent[1].body, bytes("000005dd0000157241d394810000"));
    }

    type Streams = Vec<mpsc::Receiver<Delivery>>;

    /// Seats 0, 1 and 4 are connected. Team 0 cannot see actor 5.
    fn staged_aral() -> (std::sync::Arc<std::sync::Mutex<Room>>, Streams) {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let match_id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                mode: KnownQueue::CasualAral.as_str().into(),
                teams: vec![0, 0, 1, 0, 1, 1],
                difficulty: None,
                talent_levels: Vec::new(),
            })
            .unwrap();
        let shared = rooms.room(match_id).unwrap();
        let mut streams = Vec::new();
        {
            let mut room = shared.lock().unwrap();
            for i in [0, 1, 4] {
                let (tx, rx) = mpsc::channel(64);
                room.seats[i].peers[1] = Some(Peer {
                    wire_buffs: room.wire_buff_instances.clone(),
                    generation: 1,
                    tx,
                    stalled: watch::channel(false).0,
                });
                streams.push(rx);
            }
            room.visible[0].clear();
            room.visible[1].insert(5);
        }
        (shared, streams)
    }

    #[tokio::test]
    async fn recharge_requires_the_same_unexpired_handle_on_each_connection() {
        let (shared, _streams) = staged_aral();
        let mut room = shared.lock().unwrap();
        let spawn = HeroSpawnBody::new(
            halcyon_data::EntityTemplate::Alpha.as_raw().into(),
            0,
            1504,
            2,
            20,
        )
        .encode();
        let mut rank = vec![Message::ability_learned(1504, 2)];
        sync_reboot_recharge(1504, 3419, 44.75, &mut rank);
        for (seat, instance) in [(0, 3419), (1, 3420), (4, 3419)] {
            let view = &mut room.scene_views[seat];
            let grant = crate::abilities::hero_wire::packets::apply_buff(
                1504,
                1504,
                instance,
                halcyon_protocol::BuffDefinition::RebootCooldown,
                85.,
            )
            .unwrap();
            view.declarations(&[spawn.clone(), grant]);
            let expected = if seat == 1 { &rank[..2] } else { &rank };
            assert_eq!(witnessed_rank(view, None, 805, 5, &rank), expected);
            assert_eq!(
                witnessed_rank(view, None, 85 * halcyon_sim::TICK_HZ, 5, &rank),
                &rank[..2]
            );
        }
        remember_recharge(&mut room, 5, 3419);
        room.seats[4].peers[1].as_mut().unwrap().generation += 1;
        for i in [0, 1, 4] {
            room.scene_views[i]
                .mirror
                .observe_sent(&Message::actor_death(1504, 1500), 806);
            let view = &room.scene_views[i];
            assert_eq!(witnessed_rank(view, None, 807, 5, &rank), &rank[..2]);
            let expected = if i == 0 { &rank } else { &rank[..2] };
            assert_eq!(
                witnessed_rank(view, Some(&room.seats[i]), 807, 5, &rank),
                expected
            );
        }
    }

    fn passive_ranks(room: &mut Room, slot: AbilitySlot, rank: u8) {
        let mut ranks = [0; 3];
        ranks[slot as usize] = rank;
        assert!(room.world.entities.set_ability_ranks(4, ranks));
        room.world.tick += 1;
    }

    fn assert_passive_rows(template: u16, slot: AbilitySlot, selector: u32, values: &[[u8; 7]]) {
        let (shared, mut streams) = staged_aral();
        let mut room = shared.lock().unwrap();
        room.world.entities[4].type_id = template;
        let spawn = HeroSpawnBody::new(template.into(), 0, 1504, 2, 20).encode();
        for i in [0, 4] {
            room.scene_views[i].declarations(std::slice::from_ref(&spawn));
        }
        for (rank, value) in (1..).zip(values) {
            passive_ranks(&mut room, slot, rank);
            abilities::publish_before_impacts(&mut room, &[grant(slot)]);
            let observed = drain(&mut streams[0]);
            assert_eq!(observed.len(), 2, "rank {rank}");
            assert_eq!(observed[0], Message::ability_learned(1504, selector));
            assert!(observed[1].is(Opcode::ModifyActorAttribute));
            assert_eq!(observed[1].body[..8], [0, 0, 5, 0xe0, 255, 255, 255, 255]);
            assert_eq!(&observed[1].body[8..15], value, "rank {rank}");
            assert_eq!(drain(&mut streams[2]), observed);
            assert!(drain(&mut streams[1]).is_empty());
        }
    }

    #[tokio::test]
    async fn two_baron_ranks_restore_one_cumulative_range_modifier_on_rejoin_and_seek() {
        let (shared, _streams) = staged_aral();
        let mut room = shared.lock().unwrap();
        room.world.entities[4].type_id = halcyon_data::EntityTemplate::Baron.as_raw();
        passive_ranks(&mut room, AbilitySlot::C, 2);
        let reconnect = room.spawn_view(Some(1));
        room.scene_views[4].declarations(&reconnect);
        let seek =
            crate::transport::recording::keyframe::Snapshot::capture(&room, 4, room.world.tick)
                .render_observed(&[]);
        for snapshot in [reconnect, seek] {
            let rows: Vec<_> = snapshot
                .iter()
                .filter_map(AttributeChange::read)
                .filter(|row| {
                    row.actor == 1504 && row.index == NativeItemStat::AttackRange.wire_index()
                })
                .map(|row| (row.value, row.layer, row.set_mode))
                .collect();
            assert_eq!(rows, [(1.2, 1, 0)]);
        }
    }

    #[tokio::test]
    async fn glaive_b_ranks_emit_exact_crit_chance_deltas() {
        // b98d3255 #4185 and #10431: 3dcccccd, then 3d4ccccd.
        let next = [0x3d, 0x4c, 0xcc, 0xcd, 0x1e, 1, 0];
        assert_passive_rows(
            halcyon_data::EntityTemplate::Glaive.as_raw(),
            AbilitySlot::B,
            2,
            &[[0x3d, 0xcc, 0xcc, 0xcd, 0x1e, 1, 0], next, next, next, next],
        );
    }

    #[tokio::test]
    async fn lyra_c_and_baron_c_ranks_emit_exact_attack_range_deltas() {
        // ff8a37e1 #21829, #56219 and #91411.
        for (hero, value) in [
            (
                halcyon_data::EntityTemplate::Lyra,
                [0x3f, 0, 0, 0, 0x10, 1, 0],
            ),
            (
                halcyon_data::EntityTemplate::Baron,
                [0x3f, 0x19, 0x99, 0x9a, 0x10, 1, 0],
            ),
        ] {
            let selector = catalog::learn_operand(hero.as_raw(), AbilitySlot::C).unwrap();
            assert_passive_rows(hero.as_raw(), AbilitySlot::C, selector.into(), &[value; 3]);
        }
    }

    #[tokio::test]
    async fn learned_ranks_reach_declared_aral_seats_once_before_paid_plays() {
        let (shared, mut streams) = staged_aral();
        let mut room = shared.lock().unwrap();
        // All 13 distinct templates that actually learned in the previews.
        for (template, operands) in [
            (273, [0, 3, 4]),
            (268, [0, 1, 2]),
            (269, [0, 2, 3]),
            (275, [0, 1, 2]),
            (915, [0, 1, 2]),
            (285, [0, 1, 2]),
            (436, [0, 2, 3]),
            (925, [0, 1, 2]),
            (266, [0, 1, 2]),
            (440, [0, 1, 2]),
            (249, [0, 2, 3]),
            (243, [0, 1, 2]),
            (413, [0, 4, 8]),
        ] {
            room.world.entities[4].type_id = template;
            let spawn = HeroSpawnBody::new(template.into(), 0, 1504, 2, 20).encode();
            for i in [0, 4] {
                room.scene_views[i].declarations(std::slice::from_ref(&spawn));
            }
            for (slot, selector) in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C]
                .into_iter()
                .zip(operands)
            {
                room.world.tick += 1;
                let events = [grant(slot)];
                abilities::publish_before_impacts(&mut room, &events);
                abilities::publish(&mut room, &events);
                let expected = Message::ability_learned(1504, selector);
                let observed = drain(&mut streams[0]);
                let passive = template == halcyon_data::EntityTemplate::Varya.as_raw()
                    && slot == AbilitySlot::C;
                assert_eq!(observed.len(), if passive { 3 } else { 1 });
                assert_eq!(observed[0], expected);
                assert!(drain(&mut streams[1]).is_empty());
                assert_eq!(drain(&mut streams[2]), observed);
            }
        }
        // ff8a37e1 #92746: another C rank uses the same selector again.
        let events = [
            grant(AbilitySlot::C),
            CombatEvent::CastReleased {
                source: 5,
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
                energy_spent: Some(450.),
            }
            .into(),
        ];
        room.world.tick += 1;
        abilities::publish_before_impacts(&mut room, &events);
        abilities::publish(&mut room, &events);
        let batch = drain(&mut streams[2]);
        assert_eq!(batch.len(), 5);
        assert!(batch[0].is(Opcode::GrantAbility));
        let mut grant = batch[0].clone();
        grant.pad_transport_body();
        assert_eq!(
            &grant.body[..],
            &[0, 0, 5, 224, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0]
        );
        assert!(batch[1].is(Opcode::ApplyBuffCompact));
        assert!(batch[2].is(Opcode::ModifyActorAttribute));
        assert!(batch[3].is(Opcode::ModifyActorResource));
        assert!(batch[4].is(Opcode::PlayTargetAbility));
        // Retail ARAL streams paid energy debits and cast plays (batch[3..5])
        // through fog to declared enemy seats so enemy energy stays synced;
        // undeclared seats (streams[1]) still receive nothing.
        assert_eq!(drain(&mut streams[0]), batch);
        assert!(drain(&mut streams[1]).is_empty());
    }
}

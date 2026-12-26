use super::conditional_casts::tick_peers;
use super::*;
use crate::transport::recording::is_recordable_message;

fn assert_no_attack_override(messages: &[Message]) {
    for m in messages {
        if m.is(Opcode::OverrideAbility) {
            let b = OverrideAbilityBody::read_body(&m.body).unwrap();
            assert_ne!(b.actor, 1500);
        } else if m.is(Opcode::ClearAbilityOverride) {
            let b = ClearAbilityOverrideBody::read_body(&m.body).unwrap();
            assert_ne!(b.actor, 1500);
        }
    }
}

fn ranges(messages: &[Message]) -> Vec<u32> {
    messages
        .iter()
        .filter_map(|m| {
            let change = AttributeChange::read(m)?;
            if change.actor != 1500 || change.index != 16 {
                return None;
            }
            assert_eq!(
                (change.source, change.layer, change.set_mode),
                (u32::MAX, 1, 0)
            );
            assert!(is_recordable_message(m.clone()));
            Some(change.value.to_bits())
        })
        .collect()
}

#[tokio::test]
async fn idris_crystal_range_tracks_inventory_even_while_dead_without_stacking() {
    use halcyon_sim::{BasicItem, LifecycleEvent};
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world
        .select_hero(0, "Idris", halcyon_data::GameData::builtin())
        .unwrap();
    let actor = room.world.entities[0].id;
    room.world.entities.set_gold(0, 12_000);
    let spawn = room.world.entities.position(2);
    room.world.entities.set_position(0, spawn);
    assert!(room.world.is_5v5_enabled());
    let mut state = AbilityWireState::for_queue(Some(KnownQueue::SoloBots));
    let collect = |room: &Room, state: &mut AbilityWireState, events: &[Event]| {
        let frames =
            collect_tick_frames(&room.world, state, &room.seats, &room.scene_views, events);
        frames
            .impact_and_cleanup
            .into_iter()
            .flat_map(|(_, messages)| messages)
            .collect::<Vec<_>>()
    };
    let snapshot = |room: &Room, state: &AbilityWireState| {
        state.reconnect_frames(&room.world, &room.scene_views[0], 0)
    };
    let extend = [0x4073_3333];
    let reset = [0xc073_3333];
    let crystal = room
        .world
        .purchase(actor, BasicItem::Shatterglass)
        .unwrap()
        .granted
        .instance;
    let gained = collect(&room, &mut state, &[]);
    assert_eq!(ranges(&gained), extend);
    assert_eq!(ranges(&snapshot(&room, &state)), extend);
    assert!((room.world.entity_attack_range(0) - 6.2).abs() < 0.001);
    let marker = gained
        .iter()
        .find_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(app))
                if app.prefix.definition == BuffDefinition::IdrisPerkCrystalPath.as_raw() =>
            {
                Some(app.prefix.instance)
            }
            _ => None,
        })
        .unwrap();
    room.world.entities.set_hp(0, 0.);
    let death = collect(
        &room,
        &mut state,
        &[LifecycleEvent::Death {
            id: actor,
            killer: 6,
        }
        .into()],
    );
    assert!(ranges(&death).is_empty());
    assert!(
        !death
            .iter()
            .any(|m| m.buff_mutation().is_some_and(|b| b.instance == marker))
    );
    let rejoin = snapshot(&room, &state);
    assert_eq!(ranges(&rejoin), extend);
    assert!(rejoin.iter().any(|m| matches!(
        m.fields(), Ok(Fields::BuffApplication(app))
            if app.prefix.target == u32::from(wire_id(actor))
                && app.prefix.definition == BuffDefinition::IdrisPerkCrystalPath.as_raw()
                && app.prefix.instance == marker
    )));

    room.world.sell_item(actor, crystal).unwrap();
    let lost = collect(&room, &mut state, &[]);
    assert_eq!(ranges(&lost), reset);
    assert!(lost.windows(2).any(|pair| {
        pair[0]
            .buff_mutation()
            .is_some_and(|b| b.instance == marker)
            && AttributeChange::read(&pair[1]).is_some_and(|c| c.index == 16)
    }));
    assert!(ranges(&snapshot(&room, &state)).is_empty());
    assert!((room.world.entity_attack_range(0) - 2.4).abs() < 0.001);
    let crystal = room
        .world
        .purchase(actor, BasicItem::Shatterglass)
        .unwrap()
        .granted
        .instance;
    assert_eq!(ranges(&collect(&room, &mut state, &[])), extend);
    room.world.purchase(actor, BasicItem::Sorrowblade).unwrap();
    assert_eq!(room.world.idris_unlocked_paths(actor), (true, true));
    assert!(ranges(&collect(&room, &mut state, &[])).is_empty());
    room.world.entities.set_hp(0, 500.);
    assert!(ranges(&collect(&room, &mut state, &[])).is_empty());
    assert_eq!(ranges(&snapshot(&room, &state)), extend);
    room.world.sell_item(actor, crystal).unwrap();
    assert_eq!(ranges(&collect(&room, &mut state, &[])), reset);
    assert_eq!(room.world.idris_unlocked_paths(actor), (true, false));
    assert!(ranges(&snapshot(&room, &state)).is_empty());
}

#[test]
fn aral_idris_crystal_upgrade_retires_the_infusion_path_before_consumption() {
    use crate::replication::wire_buffs::{SharedWireBuffInstances, Viewer};
    use halcyon_protocol::{ConsumeItemBody, ItemGrantBody, ResourceChange};
    use halcyon_sim::{BasicItem, Command};

    let data = halcyon_data::GameData::builtin();
    let mut world = World::from_data(19, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world.select_hero(0, "Idris", data).unwrap();
    world.enable_builtin_hero_kits();
    world.entities.set_gold(0, 50_000);
    for template in [477, 459, 459, 459, 459, 494, 512] {
        world
            .purchase(1, BasicItem::from_template(template).unwrap())
            .unwrap();
    }
    assert_eq!(world.idris_unlocked_paths(1), (false, false));
    world.entities.set_level(0, 5);
    world
        .command(1, Command::ConsumeInfusion { instance: 2007 })
        .unwrap();
    world.step();
    assert_eq!(world.idris_unlocked_paths(1), (false, true));
    let mut state = AbilityWireState::for_queue(Some(KnownQueue::CasualAral));
    let mut infusion = Vec::new();
    state.sync_idris_paths(&mut infusion, 1, world.idris_unlocked_paths(1), true);
    let wire = SharedWireBuffInstances::default();
    let reserve = |viewer, batch: &[Message]| {
        wire.reserve_for(Viewer::Peer(viewer), batch)
            .rewritten(batch)
            .unwrap()
            .into_owned()
    };
    let initial = reserve(1, &infusion);
    assert_eq!(reserve(2, &infusion), initial);
    let path = |row: &Message| {
        let Ok(Fields::BuffApplication(app)) = row.fields() else {
            panic!("missing path")
        };
        let p = app.prefix;
        assert!(row.is(Opcode::ApplyBuffCompact));
        assert_eq!(
            (p.target, p.source, p.definition, p.duration_bits),
            (1500, 1500, 823, 0xbc00)
        );
        p.instance
    };
    let original = path(&initial[0]);
    assert_eq!(ranges(&initial), [0x4073_3333]);

    world.entities.set_level(0, 7);
    world.entities.set_hp(0, 0.);
    let receipt = world.purchase(1, BasicItem::AlternatingCurrent).unwrap();
    let mut batch = Vec::new();
    messages::append_purchase(&mut batch, &world, &receipt, true);
    wire.set_tick(2);
    let rows = reserve(1, &batch);
    assert_eq!(reserve(2, &batch), rows);
    // ff8a37e1 #29591..29601. The buy request and the intervening
    // position correction for actor 1505 are outside the receipt.
    let [
        gold,
        debit,
        cancel,
        shrink,
        consume,
        grant,
        credit,
        apply,
        extend,
        speed,
        controller,
    ] = rows.as_slice()
    else {
        panic!("{rows:?}")
    };
    assert_eq!(
        ResourceChange::read(gold).unwrap().value.to_bits(),
        0xc4da_c000
    );
    let attribute = |row: &Message, index, bits| {
        let a = AttributeChange::read(row).unwrap();
        assert_eq!(
            (
                a.actor,
                a.source,
                a.index,
                a.layer,
                a.set_mode,
                a.value.to_bits()
            ),
            (1500, u32::MAX, index, 1, 0, bits)
        );
    };
    attribute(debit, 5, 0xc234_0000);
    assert!(cancel.is(Opcode::CancelBuff));
    let end = cancel.buff_mutation().unwrap();
    assert_eq!((end.target, end.instance), (1500, original));
    attribute(shrink, 16, 0xc073_3333);
    assert_eq!(
        *consume,
        ConsumeItemBody {
            actor: 1500,
            instance: 2008,
            flags: 1
        }
        .encode()
    );
    assert_eq!(
        *grant,
        ItemGrantBody {
            actor: 1500,
            item: 509,
            instance: 2009
        }
        .encode()
    );
    attribute(credit, 5, 0x4234_0000);
    let renewed = path(apply);
    assert_ne!(renewed, original);
    attribute(extend, 16, 0x4073_3333);
    attribute(speed, 15, 0x3ecc_cccd);
    assert!(
        matches!(controller.fields(), Ok(Fields::BuffApplication(app)) if app.prefix.definition == 296)
    );
    let mut next_tick = Vec::new();
    state.sync_idris_paths(&mut next_tick, 1, world.idris_unlocked_paths(1), true);
    assert!(next_tick.is_empty());
    assert_eq!(path(&wire.rewritten(&infusion).unwrap()[0]), renewed);
}

#[test]
fn aral_idris_uses_the_captured_path_handles_and_range_bits() {
    // Match-global counters differ in an isolated room. Exercise the
    // transition encoder separately with the actual #13815 and #29598 IDs.
    let old = IdrisPathWireState::new((false, true), |_| 5647);
    let new = IdrisPathWireState::new((false, true), |_| 7607);
    let off = IdrisPathWireState::default();
    let mut rows = Vec::new();
    old.transition(off, 1500, &mut rows);
    off.transition(new, 1500, &mut rows);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].buff_mutation().unwrap().instance, 5647);
    assert_eq!(ranges(&rows), [0xc073_3333, 0x4073_3333]);
    assert!(matches!(rows[2].fields(), Ok(Fields::BuffApplication(app))
        if app.prefix.definition == 823 && app.prefix.instance == 7607));
}

fn attacks(messages: &[Message]) -> Vec<(u8, Option<u16>)> {
    let mut attacks = Vec::new();
    for m in messages {
        if m.is(Opcode::PlayTargetAbility) {
            let b = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
            if b.actor == 1500 {
                assert_eq!(b.target, 1505);
                assert!(is_recordable_message(m.clone()));
                attacks.push((b.selector, None));
            }
        } else if let Ok(Fields::Projectile(ProjectileAction::FireTracked(f))) = m.fields()
            && f.slots[0] == 14
        {
            assert_eq!(f.slots, [14, 14, 19]);
            assert_eq!(f.profile_word, 0x3e32_70a0);
            assert_eq!(f.values, [0.]);
            assert!(is_recordable_message(m.clone()));
            assert!(attacks.last_mut().unwrap().1.replace(f.operand).is_none());
        }
    }
    attacks
}

#[tokio::test]
async fn idris_crystal_attack_cancellation_uses_the_actual_swing_not_the_next_hand() {
    use crate::replication::npc_attack;
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities[0].item_stats.crystal = 100.;
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let mut hands = Vec::new();
    for tick in 1..=16 {
        room.world.tick = tick;
        let event = CombatEvent::Attack {
            source,
            target,
            projectile: Some(ProjectileId::Hero(7)),
        }
        .into();
        let alt = room.next_attack_parities(std::slice::from_ref(&event))[0];
        let selection = room.ability_wire.swing_selector(source);
        let play =
            npc_attack::release_with_override(&room.world, &event, alt, selection, &[], |_| true)
                .unwrap();
        let selector = PlayTargetAbilityBody::read_body(&play.body)
            .unwrap()
            .selector;
        assert!(matches!(selector, 11 | 12));
        hands.push(selector);
        let cancel = npc_attack::cancel_swing(&room.world, source, !alt, selection).unwrap();
        let body = halcyon_protocol::CancelAbilityBody::read_body(&cancel.body).unwrap();
        assert_eq!(body.reference, u32::from(selector));
    }
    assert!(hands.windows(2).any(|w| w[0] == w[1]));
    assert!(hands.windows(2).any(|w| w[0] != w[1]));
}

#[tokio::test]
async fn idris_shroudstep_plays_one_empowered_basic_and_restores_ordinary_attacks() {
    // ARAL 01, actor 1500. Records 72202 and 72211, 76607 and 76640
    // pair selector 10 with tracked fire 123. Records 27431 and 37253
    // are close hits with selector 13 and no tracked fire.
    for ranged in [false, true] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world
            .select_hero(0, "Idris", halcyon_data::GameData::builtin())
            .unwrap();
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        if ranged {
            room.world.entities[0].item_stats.crystal = 100.;
            room.world
                .entities
                .set_position(5, Position { x: 10., y: 0. });
        }
        for stream in tick_peers(&mut room, &mut owner, &mut ally, 1) {
            assert_no_attack_override(&stream);
        }
        room.receive(
            0,
            1,
            RequestPointAbilityBody {
                coordinates: [12., 0., 0.],
                selector: 0,
            }
            .encode_padded(),
        )
        .unwrap();
        for stream in tick_peers(&mut room, &mut owner, &mut ally, 1) {
            assert_no_attack_override(&stream);
            assert!(stream.iter().any(|m| {
                matches!(m.fields(), Ok(Fields::BuffApplication(b))
                    if b.prefix.target == 1500 && b.prefix.definition == if ranged {829} else {828})
            }));
        }
        let snapshot = room
            .ability_wire
            .reconnect_frames(&room.world, &room.scene_views[0], 0);
        assert_no_attack_override(&snapshot);
        room.world
            .command(source, halcyon_sim::Command::Attack(target))
            .unwrap();
        let [owner, ally] = tick_peers(&mut room, &mut owner, &mut ally, 65);
        assert_no_attack_override(&owner);
        assert_no_attack_override(&ally);
        let observed = attacks(&owner);
        assert_eq!(observed, attacks(&ally));
        assert!(observed.len() >= 2, "{observed:?}");
        if ranged {
            assert_eq!(observed[0], (10, Some(123)));
            assert!(
                observed[1..]
                    .iter()
                    .all(|v| matches!(v, (11 | 12, Some(122)))),
                "{observed:?}"
            );
        } else {
            assert_eq!(observed[0], (13, None));
            assert!(
                observed[1..].iter().all(|v| matches!(v, (14 | 15, None))),
                "{observed:?}"
            );
        }
    }
}

#[tokio::test]
async fn idris_melee_swings_adjust_both_cooldowns_and_chakrams_never_do() {
    use halcyon_data::fnv1a_32_const;
    use halcyon_protocol::{CooldownMode, ImpactBody, ModifyCooldownBody};
    // ARAL ff8a37e1: 36 of 36 melee hits carry the pair, 0 of 102 chakram hits.
    for ranged in [false, true] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world
            .select_hero(0, "Idris", halcyon_data::GameData::builtin())
            .unwrap();
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        if ranged {
            room.world.entities[0].item_stats.crystal = 100.;
        } else {
            room.world.entities.set_gold(0, 10_000);
            let spot = room.world.entities.position(0);
            let shop = room.world.entities.position(2);
            room.world.entities.set_position(0, shop);
            room.world
                .purchase(source, halcyon_sim::BasicItem::Sorrowblade)
                .unwrap();
            room.world.entities.set_position(0, spot);
        }
        assert_eq!(room.world.idris_unlocked_paths(source), (!ranged, ranged));
        room.world
            .command(source, halcyon_sim::Command::Attack(target))
            .unwrap();
        let [stream, _] = tick_peers(&mut room, &mut owner, &mut ally, 65);
        assert!(attacks(&stream).len() >= 2);
        let adjusted: Vec<_> = stream
            .iter()
            .filter(|m| m.is(Opcode::ModifyCooldown))
            .map(|m| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap())
            .filter(|b| b.owner == 1500 && b.cooldown_mode() == Some(CooldownMode::Adjust))
            .map(|b| (b.key, b.value))
            .collect();
        let hits = stream
            .iter()
            .filter(|m| m.is(Opcode::HealthImpact))
            .map(|m| ImpactBody::read_body(&m.body).unwrap())
            .filter(|b| (b.source, b.target) == (1500, 1505))
            .count();
        assert!(hits >= 2, "{hits}");
        if ranged {
            assert!(adjusted.is_empty(), "{adjusted:?}");
            continue;
        }
        assert_eq!(adjusted.len(), 2 * hits);
        let pair = ["Ability__Idris__A", "Ability__Idris__C"].map(|id| (fnv1a_32_const(id), 0.));
        assert!(adjusted.chunks(2).all(|seen| seen == pair));
    }
}

#[tokio::test]
async fn idris_crystal_path_attacks_emit_word_one_crystal_bonus_for_ranged_and_melee() {
    use halcyon_protocol::{HealthImpactType, ImpactBody};
    // ARAL 00 (ff8a37e1) #14246/#14720/#16446: both ranged and melee CP-path
    // basic attacks emit a word=1 Crystal impact alongside the word=5 Weapon hit.
    for ranged in [true, false] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world
            .select_hero(0, "Idris", halcyon_data::GameData::builtin())
            .unwrap();
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        room.world.entities[0].item_stats.crystal = 120.;
        let mut target_pos = room.world.entities.position(0);
        target_pos.x += if ranged { 5.0 } else { 1.5 };
        room.world.entities.set_position(5, target_pos);
        room.world.entities.set_hp(5, 5000.);
        assert_eq!(room.world.idris_unlocked_paths(source), (false, true));
        room.world
            .command(source, halcyon_sim::Command::Attack(target))
            .unwrap();
        let [stream, _] = tick_peers(&mut room, &mut owner, &mut ally, 60);
        let hits: Vec<_> = stream
            .iter()
            .filter(|m| m.is(Opcode::HealthImpact))
            .map(|m| ImpactBody::read_body(&m.body).unwrap())
            .filter(|b| (b.source, b.target) == (1500, 1505) && b.operand < 0.)
            .collect();
        let weapon_hits = hits
            .iter()
            .filter(|b| b.word == 5 && b.impact_type() == HealthImpactType::Weapon)
            .count();
        let crystal_bonus_hits = hits
            .iter()
            .filter(|b| b.word == 1 && b.impact_type() == HealthImpactType::Crystal && b.flag == 0)
            .count();
        assert!(weapon_hits >= 2, "ranged={ranged}: {hits:?}");
        assert_eq!(
            crystal_bonus_hits, weapon_hits,
            "every CP-path basic attack must emit a word=1 Crystal bonus hit (ranged={ranged}): {hits:?}"
        );
    }
}

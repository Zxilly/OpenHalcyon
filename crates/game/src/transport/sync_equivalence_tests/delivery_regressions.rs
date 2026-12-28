//! Public declarations, item controllers and same-tick combat ordering.
use super::*;
use halcyon_sim::{BasicItem, HeroAbilityEvent, ProgressionEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Live,
    Seek,
    Observer,
    Reconnect,
}
use Route::*;

async fn view(d: &mut Duel, path: Route) -> (Batch, WireClientModel) {
    let tick = d.tick();
    let mut model = WireClientModel {
        solo_rise: d.seat.queue == SoloBots,
        ..Default::default()
    };
    let b = match path {
        Live => {
            return (
                d.seat
                    .history
                    .iter()
                    .flat_map(|(_, b)| b.iter().cloned())
                    .collect(),
                d.seat.model.clone(),
            );
        }
        Seek => seek(d, tick),
        Observer => {
            let id = {
                let mut r = d.seat.room.lock().unwrap();
                r.tutorial_paused = true;
                r.id
            };
            let (_socket, history) = d.seat.rooms.attach_test_spectator(id).await;
            d.seat.room.lock().unwrap().tutorial_paused = false;
            let history = history.lock().unwrap();
            let opening = &history.frames[0];
            assert_eq!(opening.tick, tick);
            opening.batch.clone()
        }
        Reconnect => {
            let start = d.seat.history.len();
            d.seat.disconnect();
            d.seat.connect();
            return (d.seat.history[start].1.clone(), d.seat.model.clone());
        }
    };
    model.ingest(&b, tick);
    (b, model)
}

fn dead_bonesaw_buyer(respawn: bool) -> Duel {
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Kinetic", "Caine", "Celeste", "Ylva", "Amael", "Reim"],
    );
    let seat = Client::from_room(CasualAral, rooms, room);
    let mut d = Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    };
    d.seat.step(&[]);
    let death = {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_gold(0, 50000);
        r.world.apply_true_damage(1, 100000.)
    };
    publish(&mut d.seat, death);
    let b = request(
        &mut d.seat,
        BuyItemBody {
            actor: OWNER,
            item: 482,
        }
        .encode(),
    );
    assert_eq!(b.len(), 10);
    delta(&b[1], ActorResource::SpendableGold, -2900.);
    assert_eq!(
        b[2],
        ItemGrantBody {
            actor: OWNER,
            item: 482,
            instance: 2002
        }
        .encode()
    );
    for (i, def, id) in [
        (5, Def::ItemBonesaw, 7055),
        (6, Def::ItemPiercingSpearPen, 7056),
        (8, Def::ItemBonesawPen, 7057),
    ] {
        assert_eq!(assert_grant(&b[i], def, OWNER, OWNER, -1.), id);
    }
    if respawn {
        through(&mut d, 202);
    }
    d
}

fn charge() -> Duel {
    let mut d = interruptions::rise("Alpha");
    let level = {
        let mut r = d.seat.room.lock().unwrap();
        let hp = r.world.entities.hp(0);
        r.world.entities.set_hp(0, hp - 23.389843);
        r.world.practice_add_levels(1, 1).unwrap().0
    };
    publish(
        &mut d.seat,
        vec![
            HeroAbilityEvent::AlphaCoreChargeStarted {
                source: 1,
                health_cost: 23.389843,
            }
            .into(),
            ProgressionEvent::Level { id: 1, level }.into(),
            CombatEvent::CastStarted {
                source: 1,
                slot: AbilitySlot::B,
                selector_override: None,
                target: CastTarget::Entity(6),
                windup_ticks: 1,
                aim_height: None,
                energy_spent: None,
            }
            .into(),
        ],
    );
    d
}

fn leo() -> Duel {
    let mut d = Duel::with_setup(CasualAral, "Leo", 2., |w| {
        w.entities.set_gold(0, 50000);
        w.purchase(1, BasicItem::HalcyonChargers).unwrap();
        w.set_named_talent(
            1,
            Some(("Talent_Leo_TalentA", std::num::NonZeroU8::new(20).unwrap())),
            GameData::builtin(),
        )
        .unwrap();
    })
    .0;
    d.order(point(AbilitySlot::C, 8.));
    through(&mut d, 710);
    d
}

fn skye() -> Duel {
    let mut d = Duel::with_setup(BlitzBotsSolo, "Skye", 3., |w| {
        w.entities.set_gold(0, 5000);
        w.purchase(1, BasicItem::Spellfire).unwrap();
    })
    .0;
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(2, Position { x: 2., y: 1. });
    d.order(point(AbilitySlot::A, 4.));
    through(&mut d, 714);
    d
}

// A seat and a seek decode logical IDs. Only the seek has no live wire reservation.
impl Route {
    fn ids(self, logical: u32, wire: u32) -> (u32, u32) {
        match self {
            Live | Reconnect => (logical, wire),
            Seek => (logical, logical),
            Observer => (wire, wire),
        }
    }
    fn dead(self) -> ClientLifeState {
        match self {
            Live | Seek => ClientLifeState::Dying,
            Observer | Reconnect => ClientLifeState::Dead,
        }
    }
}

fn permanent(m: &WireClientModel, path: Route, def: Def, logical: u32, wire: u32) {
    let b = active(m, OWNER, def).unwrap();
    assert_eq!(
        (b.prefix.instance, b.wire_instance),
        path.ids(logical, wire),
        "{def:?}"
    );
    assert_eq!(
        (
            b.prefix.target,
            b.prefix.source,
            b.prefix.duration_bits,
            b.stacks,
            b.expires
        ),
        (OWNER, OWNER, 0xbc00, 1, None)
    );
}

// ff8a37e1 #633..685. The seat keyframe restores hidden icons together
// before walking the visible actor list. TCP declares the two keepers
// before emitting the six grants in descending seat order.
async fn countdown(path: Route) {
    let mut d = opening_duel();
    through(&mut d, 200);
    let (b, m) = view(&mut d, path).await;
    let icons = icon_rows(&b);
    let order = if path == Seek {
        [1, 3, 5, 0, 2, 4]
    } else {
        [5, 4, 3, 2, 1, 0]
    };
    assert_eq!(icons.len(), 6);
    for ((i, g), seat) in icons.into_iter().zip(order) {
        let (target, source, logical, wire) = ICONS[seat];
        let (id, reserved) = path.ids(logical, wire);
        assert!(b[i].is(Opcode::ApplyBuffExtended));
        assert_eq!(
            (g.target, g.source, g.instance, g.duration_bits),
            (target, source, id, 0xbc00)
        );
        let icon = active(&m, target, Def::ShopCanShopIcon).unwrap();
        assert_eq!(
            (icon.prefix.instance, icon.wire_instance, icon.expires),
            (id, reserved, None)
        );
        let extra = icon.extras.unwrap();
        assert_eq!((extra.stacks, extra.words), (1, [0; 4]));
        if source != target {
            let keepers: Vec<_> = b
                .iter()
                .enumerate()
                .filter_map(|(j, msg)| {
                    if !msg.is(Opcode::EntitySpawn) {
                        return None;
                    }
                    let s = EntitySpawnBody::read_body(&msg.body).unwrap();
                    (s.actor == source).then_some(j)
                })
                .collect();
            assert_eq!(keepers.len(), 1);
            assert!(keepers[0] < i);
        }
    }
}

// ff8a37e1 #29593..29601 replaces the original path after consuming
// the prism. The full live stream contains both grants and one reversal.
async fn crystal_path(path: Route, upgraded: bool) {
    let mut d = fallen();
    if upgraded {
        upgrade(&mut d);
    }
    let (b, m) = view(&mut d, path).await;
    let hero = &m.actors[&OWNER];
    assert_eq!((hero.life, hero.hp.to_bits()), (path.dead(), 0));
    permanent(&m, path, PATH, 3150647, if upgraded { 7064 } else { 7060 });
    assert!(active(&m, OWNER, Def::IdrisPerkHybridPath).is_none());
    if upgraded {
        permanent(&m, path, CURRENT, 3150120, 7065);
        current_inventory(&m);
    } else {
        assert!(active(&m, OWNER, CURRENT).is_none());
        assert_eq!(hero.items[&2008].template, 512);
    }
    let grants: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, msg)| {
            let g = application(msg)?;
            if g.target != OWNER || g.definition != 823 {
                return None;
            }
            assert!(msg.is(Opcode::ApplyBuffCompact));
            assert_eq!(
                assert_grant(msg, PATH, OWNER, OWNER, -1.),
                path.ids(3150647, if upgraded { 7064 } else { 7060 }).0
            );
            Some(i)
        })
        .collect();
    let mut expected = vec![(grants[0] + 1, 0x4073_3333)];
    if upgraded && path == Live {
        assert_eq!(grants.len(), 2);
        expected.extend([(grants[1] - 4, 0xc073_3333), (grants[1] + 1, 0x4073_3333)]);
    } else {
        assert_eq!(grants.len(), 1);
    }
    let ranges: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, msg)| {
            let a = AttributeChange::read(msg)?;
            if a.actor != OWNER || a.index != 16 {
                return None;
            }
            assert_eq!((a.source, a.layer, a.set_mode), (u32::MAX, 1, 0));
            Some((i, a.value.to_bits()))
        })
        .collect();
    assert_eq!(ranges, expected);
}

// ff8a37e1 #69480..87 and 8033dd36 #837, #44203, #45338.
// Travel belongs to the scene. The item owns three separate controllers.
async fn bonesaw_views(path: Route, respawn: bool) {
    let mut d = dead_bonesaw_buyer(respawn);
    assert_eq!(d.tick(), if respawn { 202 } else { 3 });
    let (b, m) = view(&mut d, path).await;
    let a = &m.actors[&OWNER];
    assert_eq!(a.items[&2002].template, 482);
    assert_eq!(
        (a.life, a.hp),
        if respawn {
            (ClientLifeState::Alive, 1075.)
        } else {
            (path.dead(), 0.)
        }
    );
    let mut expected = vec![];
    for (def, logical, wire) in [
        (Def::ItemBonesaw, 3150088, 7055),
        (Def::ItemPiercingSpearPen, 3150154, 7056),
        (Def::ItemBonesawPen, 3150156, 7057),
    ] {
        permanent(&m, path, def, logical, wire);
        expected.push((def.as_raw(), path.ids(logical, wire).0));
    }
    if path == Seek && !respawn {
        assert!(active(&m, OWNER, Def::ItemTravel).is_none());
    } else {
        permanent(&m, path, Def::ItemTravel, 3150097, 7048);
        let index = if path == Live { 0 } else { 3 };
        expected.insert(index, (273, path.ids(3150097, 7048).0));
    }
    let actual: Vec<_> = b
        .iter()
        .filter_map(|msg| {
            let g = application(msg)?;
            if g.target != OWNER || !matches!(g.definition, 264 | 330 | 332 | 273) {
                return None;
            }
            assert_eq!((g.source, g.duration_bits), (OWNER, 0xbc00));
            if g.definition == 273 {
                assert!(msg.is(Opcode::ApplyBuffExtended));
                let extra = active(&m, OWNER, Def::ItemTravel).unwrap().extras.unwrap();
                assert_eq!((extra.stacks, extra.words), (1, [1f32.to_bits(), 0, 0, 0]));
            } else {
                assert!(msg.is(Opcode::ApplyBuffCompact));
            }
            Some((g.definition, g.instance))
        })
        .collect();
    assert_eq!(actual, expected);
}

// Rise admits the Core Charge at the old HP share and releases after growth.
async fn pre_level_charge(path: Route) {
    let mut d = charge();
    let b = batch(&d.seat, 702);
    assert_eq!(b.len(), 8);
    assert!(b[0].is(Opcode::ModifyActorResource));
    delta(&b[0], ActorResource::Hp, -23.389843);
    assert_eq!(
        b[1],
        LevelUpBody {
            actor: OWNER,
            operand: 1
        }
        .encode_padded()
    );
    for (i, index, mode, bits) in [(2, 44, 0, 0x4335_d174), (4, 39, 1, 0x42a8_0000)] {
        let a = AttributeChange::read(&b[i]).unwrap();
        assert_eq!(
            (
                a.actor,
                a.source,
                a.index,
                a.layer,
                a.set_mode,
                a.value.to_bits()
            ),
            (OWNER, u32::MAX, index, 0, mode, bits)
        );
    }
    let reboot = ResourceChange::read(&b[3]).unwrap();
    assert_eq!(
        (
            reboot.actor,
            reboot.index,
            reboot.set_mode,
            reboot.flags,
            reboot.value.to_bits()
        ),
        (OWNER, 1, 1, [1, 0], 0x4443_745d)
    );
    assert_eq!(assert_grant(&b[5], Def::Revealed, OWNER, OWNER, 2.2), 30000);
    assert_eq!(
        assert_grant(&b[6], Def::AlphaThrusterPfx, OWNER, OWNER, 0.1),
        30001
    );
    assert!(b[7].is(Opcode::PlayTargetAbility));
    let p = PlayTargetAbilityBody::read_exact_or_padded(&b[7].body).unwrap();
    assert_eq!((p.actor, p.target, p.selector), (OWNER, 1505, 1));
    let (_, m) = view(&mut d, path).await;
    let a = &m.actors[&OWNER];
    assert_eq!(
        (a.level, a.hp.to_bits(), a.alt_hp.to_bits()),
        (2., 894.1076f32.to_bits(), 781.8182f32.to_bits())
    );
}

async fn capped_walk(path: Route) {
    let mut d = leo();
    let speed = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .actor_move_speed_snapshot(0);
    assert_eq!(speed.effective.to_bits(), 7.4995f32.to_bits());
    let (b, m) = view(&mut d, path).await;
    let layers = m.actors[&OWNER].move_speed;
    assert_eq!(
        layers.map(f32::to_bits),
        [3.9f32, 0., 0.79474354].map(f32::to_bits)
    );
    let [base, flat, pct] = layers;
    assert_eq!(
        ((base + flat) * (1. + pct) + 0.5).to_bits(),
        7.4995f32.to_bits()
    );
    permanent(&m, path, Def::ItemHalcyonChargers, 3150101, 7001);
    let boots: Vec<_> = b
        .iter()
        .filter_map(application)
        .filter(|g| g.target == OWNER && g.definition == 277)
        .collect();
    assert_eq!(boots.len(), 1);
    assert_eq!(boots[0].instance, path.ids(3150101, 7001).0);
    let perk = active(&m, OWNER, Def::LeoPerkSpeedBoost).unwrap();
    assert_eq!(
        (perk.prefix.instance, perk.wire_instance),
        path.ids(4194639, 7030)
    );
    assert_eq!((perk.prefix.source, perk.expires), (OWNER, Some(769)));
}

// Keep a friendly witness in range after Skye dies. Each new hit restarts
// Spellfire. The six payments are timed from the final marker.
async fn volley(path: Route) {
    let mut d = skye();
    for (tick, id) in (704..=714).step_by(2).zip(2099..=2104) {
        let b = batch(&d.seat, tick);
        let i = b
            .iter()
            .position(|msg| hit(msg).is_some_and(|h| h.source == OWNER && h.target == ENEMY))
            .unwrap();
        assert!(b[i + 1].is(Opcode::ApplyBuffCompact));
        assert_eq!(
            assert_grant(&b[i + 1], Def::SkyeBarrageHit, OWNER, ENEMY, 0.2),
            id
        );
    }
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 1776.7114f32.to_bits());
    let wound = active(&m, ENEMY, Def::MortalWound).unwrap();
    assert_eq!(
        (wound.prefix.instance, wound.wire_instance),
        path.ids(4194827, 7089)
    );
    let (duration, end) = match path {
        Live => (0x4200, 764),
        Seek => (0x4100, 764),
        Observer | Reconnect => (0x4200, 774),
    };
    assert_eq!(
        (
            wound.prefix.source,
            wound.prefix.duration_bits,
            wound.expires
        ),
        (OWNER, duration, Some(end))
    );
    let death = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(1, 50000.);
    publish(&mut d.seat, death);
    assert!(batch(&d.seat, 715).contains(&Message::actor_death(OWNER, u32::MAX)));
    through(&mut d, 759);
    let renewal = &batch(&d.seat, 759)[1];
    assert!(renewal.is(Opcode::ModifyBuffDuration));
    let update = renewal.buff_mutation().unwrap();
    assert_eq!(
        (update.target, update.instance, update.change),
        (ENEMY, 4194827, BuffChange::Duration(0.75))
    );
    let (_, renewed) = view(&mut d, path).await;
    let wound = active(&renewed, ENEMY, Def::MortalWound).unwrap();
    assert_eq!(
        (wound.prefix.instance, wound.wire_instance),
        path.ids(4194827, 7089)
    );
    assert_eq!((wound.stacks, wound.expires), (1, Some(774)));
    through(&mut d, 785);
    let mut expected: Vec<_> = [704, 706, 708, 710, 712, 714]
        .map(|t| (t, -19.048128, 10, 1, 0))
        .into();
    expected.extend([724, 734, 744, 754, 764, 774].map(|t| (t, -7.93672, 5, 1, 0)));
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), expected);
    let (_, ended) = view(&mut d, path).await;
    assert!(active(&ended, ENEMY, Def::MortalWound).is_none());
}

// Let the kit establish its own mark and wire reservation on the receiving
// seat. Deliver the last stack and lethal damage in one simulation tick.
// Attach another TCP client before the lethal tick. A fresh post-death
// snapshot cannot tell us whether the final update preceded the death.
async fn lethal(path: Route, def: Def) {
    let (hero, tick, logical, wire, duration, amount) = match def {
        Def::BlackfeatherHeartThrob => ("Blackfeather", 706, 4194601, 7028, 7., -1095.3802),
        Def::FortressBleeding => ("Fortress", 712, 4194609, 7028, 5., -1157.2069),
        Def::KrulSpectralSmiteDebuff => ("Hero009", 706, 4194607, 7029, 4., -1108.2413),
        _ => unreachable!(),
    };
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Baptiste", hero, "Ardan", "Lance", "Lyra", "Ringo"],
    );
    {
        let mut r = room.lock().unwrap();
        r.world.tick = 700;
        for i in 0..6 {
            r.world.entities[i].bot = false;
            r.world.entities.set_position(i, Position { x: 9., y: 0. });
        }
        r.world.entities.set_position(0, Position::default());
        r.world.entities.set_position(1, Position { x: 1.5, y: 0. });
        r.world.entities.set_ability_ranks(1, [1, 1, 1]);
    }
    let seat = Client::from_room(CasualAral, rooms, room);
    let mut d = Duel {
        seat,
        source: 2,
        victim: 1,
        enemy: 0,
    };
    walk(&mut d, 1);
    if def == Def::FortressBleeding {
        d.order(Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::SelfCast,
        });
    } else {
        d.order(Command::Attack(1));
    }
    let g = d.until(OWNER, def);
    assert_eq!(d.tick(), tick);
    assert_eq!(
        (
            g.prefix.target,
            g.prefix.source,
            g.prefix.instance,
            g.wire_instance,
            g.stacks
        ),
        (OWNER, ENEMY, logical, wire, 1)
    );
    assert_eq!(
        g.prefix.duration_bits,
        BuffPrefix::truncated_duration_bits(duration)
    );
    assert_eq!(g.expires, Some(tick + (duration * TICK_HZ as f32) as u64));
    let (_, mut before) = view(&mut d, path).await;
    let mark = active(&before, OWNER, def).unwrap();
    assert_eq!(
        (mark.prefix.instance, mark.wire_instance),
        path.ids(logical, wire)
    );
    assert_eq!(
        (mark.prefix.source, mark.stacks, mark.expires),
        (ENEMY, 1, g.expires)
    );
    let id = {
        let mut room = d.seat.room.lock().unwrap();
        room.tutorial_paused = true;
        room.id
    };
    let (_socket, history) = d.seat.rooms.attach_test_spectator(id).await;
    d.seat.room.lock().unwrap().tutorial_paused = false;
    let mut ev = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(1, 50000.);
    ev.insert(
        0,
        CombatEvent::BuffUpdated {
            target: 1,
            instance: logical,
            remaining_seconds: Some(duration),
            stacks: Some(2),
        }
        .into(),
    );
    publish(&mut d.seat, ev);
    let b = batch(&d.seat, tick + 1);
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.target == OWNER))
        .unwrap();
    let h = hit(&b[i]).unwrap();
    assert_eq!(
        (h.source, h.operand, h.word, h.byte, h.flag),
        (u32::MAX, amount, 5, 2, 0)
    );
    let j = if def == Def::FortressBleeding {
        assert!(b[i + 1].is(Opcode::ModifyBuffDuration));
        let r = b[i + 1].buff_mutation().unwrap();
        assert_eq!(
            (r.target, r.instance, r.change),
            (OWNER, logical, BuffChange::Duration(5.))
        );
        i + 2
    } else {
        i + 1
    };
    assert!(b[j].is(Opcode::ModifyBuffStack));
    let s = b[j].buff_stack().unwrap();
    assert_eq!((s.target, s.instance, s.count), (OWNER, logical, 2));
    assert_eq!(b[j + 1], Message::actor_death(OWNER, u32::MAX));
    {
        let history = history.lock().unwrap();
        let mut connected = WireClientModel::default();
        let opening = &history.frames[0];
        assert_eq!(opening.tick, tick);
        connected.ingest(&opening.batch, tick);
        let mark = active(&connected, OWNER, def).unwrap();
        assert_eq!(
            (
                mark.prefix.instance,
                mark.wire_instance,
                mark.prefix.source,
                mark.stacks,
                mark.expires
            ),
            (wire, wire, ENEMY, 1, g.expires)
        );
        let frames: Batch = history
            .frames
            .iter()
            .filter(|f| f.tick == tick + 1)
            .flat_map(|f| f.batch.iter().cloned())
            .collect();
        let at = frames
            .iter()
            .position(|m| hit(m).is_some_and(|v| v.target == OWNER))
            .unwrap();
        // The observer projects world damage from actor 0 through wire_id.
        let impact = hit(&frames[at]).unwrap();
        assert_eq!(
            (
                impact.source,
                impact.operand.to_bits(),
                impact.word,
                impact.byte,
                impact.flag
            ),
            (u32::from(wire_id(0)), amount.to_bits(), 5, 2, 0)
        );
        let last = at + (j - i);
        if def == Def::FortressBleeding {
            assert!(frames[at + 1].is(Opcode::ModifyBuffDuration));
            let refresh = frames[at + 1].buff_mutation().unwrap();
            assert_eq!(
                (refresh.target, refresh.instance, refresh.change),
                (OWNER, wire, BuffChange::Duration(5.))
            );
        }
        assert!(frames[last].is(Opcode::ModifyBuffStack));
        let stack = frames[last].buff_stack().unwrap();
        assert_eq!(
            (stack.target, stack.instance, stack.count),
            (OWNER, wire, 2)
        );
        assert_eq!(frames[last + 1], b[j + 1]);
        assert_eq!(
            frames
                .iter()
                .filter_map(Message::buff_stack)
                .filter(|s| s.instance == wire)
                .count(),
            1
        );
        connected.ingest(&frames[..=last], tick + 1);
        assert_eq!(active(&connected, OWNER, def).unwrap().stacks, 2);
        connected.ingest(&frames[last + 1..], tick + 1);
        assert_eq!(connected.actors[&OWNER].life, ClientLifeState::Dying);
        assert!(active(&connected, OWNER, def).is_none());
    }
    if path == Seek {
        // Advance the restored keyframe with the recorded seat messages.
        before.ingest(b, tick + 1);
        assert_eq!(before.actors[&OWNER].life, ClientLifeState::Dying);
        assert!(active(&before, OWNER, def).is_none());
    }
    assert_eq!(
        b.iter()
            .filter_map(Message::buff_stack)
            .filter(|s| s.instance == logical)
            .count(),
        1
    );
    let (opening, m) = view(&mut d, path).await;
    let a = &m.actors[&OWNER];
    assert_eq!((a.life, a.hp.to_bits()), (path.dead(), 0));
    assert!(active(&m, OWNER, def).is_none());
    assert_eq!(
        opening
            .iter()
            .filter_map(application)
            .filter(|g| g.target == OWNER && g.definition == def.as_raw())
            .count(),
        usize::from(path == Live)
    );
}

#[tokio::test]
async fn six_preparation_icons_at_tick_200() {
    for path in ROUTES {
        countdown(path).await;
    }
}

#[tokio::test]
async fn dead_idris_before_the_upgrade() {
    for path in ROUTES {
        crystal_path(path, false).await;
    }
}

#[tokio::test]
async fn dead_idris_after_the_upgrade() {
    for path in ROUTES {
        crystal_path(path, true).await;
    }
}

#[tokio::test]
async fn bonesaw_purchase_during_death() {
    for path in ROUTES {
        bonesaw_views(path, false).await;
    }
}

#[tokio::test]
async fn travel_and_bonesaw_on_respawn() {
    for path in ROUTES {
        bonesaw_views(path, true).await;
    }
}

#[tokio::test]
async fn lethal_heartthrob() {
    for path in ROUTES {
        lethal(path, Def::BlackfeatherHeartThrob).await;
    }
}

#[tokio::test]
async fn lethal_wolf_bleed() {
    for path in ROUTES {
        lethal(path, Def::FortressBleeding).await;
    }
}

#[tokio::test]
async fn lethal_krul_weakness() {
    for path in ROUTES {
        lethal(path, Def::KrulSpectralSmiteDebuff).await;
    }
}

#[tokio::test]
async fn rise_core_charge_before_growth() {
    for path in ROUTES {
        pre_level_charge(path).await;
    }
}

#[tokio::test]
async fn leo_turbo_with_chargers() {
    for path in ROUTES {
        capped_walk(path).await;
    }
}

#[tokio::test]
async fn blitz_spellfire_after_final_barrage_contact() {
    for path in ROUTES {
        volley(path).await;
    }
}

// Rebuild only scenarios whose setup depends on the route. For state-only
// comparisons use snapshots() on one duel at a single checkpoint.
const ROUTES: [Route; 4] = [Live, Seek, Observer, Reconnect];

macro_rules! delivery_routes {
    ($($case:ident),+ $(,)?) => {
        mod routes {
            use super::*;
            $(
                #[tokio::test]
                async fn $case() {
                    for path in ROUTES {
                        eprintln!("{} via {path:?}", stringify!($case));
                        super::$case(path).await;
                    }
                }
            )+
        }
    };
}

#[path = "release_paths.rs"]
mod release_paths;

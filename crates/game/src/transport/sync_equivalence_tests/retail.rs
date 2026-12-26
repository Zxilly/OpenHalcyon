//! Check capture-backed packet groups against the state left in a real seat.
use super::*;
use crate::transport::micro_trace_tests::replay_client;

const OWNER: u32 = FIRST_HERO_ACTOR;
const ENEMY: u32 = OWNER + 1;

fn application(m: &Message) -> Option<BuffPrefix> {
    match m.fields().ok()? {
        Fields::BuffApplication(g) => Some(g.prefix),
        _ => None,
    }
}

fn hit(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
}

fn records(client: &Client, start: usize) -> Vec<&Message> {
    client.history[start..]
        .iter()
        .flat_map(|(_, batch)| batch)
        .collect()
}

fn assert_grant(m: &Message, def: Def, from: u32, to: u32, seconds: f32) -> u32 {
    let g = application(m).unwrap();
    assert_eq!(
        (g.definition, g.source, g.target, g.duration_bits),
        (
            def.as_raw(),
            from,
            to,
            BuffPrefix::truncated_duration_bits(seconds)
        )
    );
    g.instance
}

fn delta(m: &Message, resource: ActorResource, value: f32) {
    let c = ResourceChange::read(m).unwrap();
    assert_eq!(
        (c.actor, c.resource(), c.set_mode, c.value),
        (OWNER, resource, 0, value)
    );
}

fn moving_karas(id: &str, selector: u8, cost: f32, height: u32) {
    let (mut c, start) = replay_client(id);
    let batch = records(&c, start);
    let i = batch
        .iter()
        .position(|m| m.is(Opcode::PlayPointAbility))
        .unwrap();
    let play = PlayPointAbilityBody::read_exact_or_padded(&batch[i].body).unwrap();
    assert_eq!(
        (play.actor, play.selector, play.coordinates[1].to_bits()),
        (OWNER, selector, height)
    );
    let stops: Vec<_> = batch[..i]
        .iter()
        .enumerate()
        .filter(|(_, m)| m.is(Opcode::StopActor))
        .collect();
    let [(stop, m)] = stops.as_slice() else {
        panic!("expected one stop before play")
    };
    delta(batch[stop - 1], ActorResource::Energy, -cost);
    let stopped = StopActorBody::read_exact_or_padded(&m.body).unwrap();
    assert_eq!((stopped.actor, stopped.flag), (OWNER, 0));
    assert!(batch[i + 1].is(Opcode::MoveToCorrection));
    assert_grant(batch[i + 2], Def::Revealed, OWNER, OWNER, 2.2);
    let speed = if selector == 2 {
        assert_grant(batch[i + 3], Def::KarasDevilsDust, OWNER, OWNER, 1.8);
        i + 4
    } else {
        i + 3
    };
    let handle = assert_grant(batch[speed], Def::KarasMistralSpeed, OWNER, OWNER, 5.);
    let (live, seek) = c.keyframe_models();
    c.disconnect();
    c.connect();
    let before = active(&live, OWNER, Def::KarasMistralSpeed).unwrap();
    assert_eq!(before.prefix.instance, handle);
    assert_eq!(
        active(&seek, OWNER, Def::KarasMistralSpeed)
            .unwrap()
            .prefix
            .instance,
        handle
    );
    assert_eq!(
        active(&c.model, OWNER, Def::KarasMistralSpeed)
            .unwrap()
            .wire_instance,
        before.wire_instance
    );
}

#[tokio::test]
async fn moving_gust_stops_before_play_and_rejoins_with_mistral() {
    moving_karas("aral_karas_gust_travel", 0, 65., 0x35553424);
}
#[tokio::test]
async fn moving_devils_dust_stops_before_play_and_seeks_with_mistral() {
    moving_karas("aral_karas_running_typhoon", 2, 120., 0x35640ff4);
}

#[tokio::test]
async fn gust_debits_travel_between_slow_and_mutual_sight() {
    // 8454884c #5552..5556
    let (c, start) = replay_client("aral_karas_gust_travel");
    let batch = records(&c, start);
    let i = batch
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER && h.target == ENEMY))
        .unwrap();
    let slow = assert_grant(batch[i - 4], Def::KarasGustSlow, OWNER, ENEMY, 1.75);
    let speed = AttributeChange::read(batch[i - 3]).unwrap();
    assert_eq!(
        (
            speed.actor,
            speed.source,
            speed.index,
            speed.layer,
            speed.set_mode,
            speed.value
        ),
        (ENEMY, u32::MAX, 18, 1, 0, -0.5)
    );
    let sight = assert_grant(batch[i - 2], Def::RevealToBestowersTeam, ENEMY, OWNER, 1.5);
    assert_ne!(
        sight,
        assert_grant(batch[i - 1], Def::RevealToBestowersTeam, OWNER, ENEMY, 1.5)
    );
    let impact = hit(batch[i]).unwrap();
    assert_eq!((impact.operand, impact.word), (-120.69269, 10));
    for model in [&c.model, &c.keyframe_models().1] {
        assert_eq!(
            active(model, ENEMY, Def::KarasGustSlow)
                .unwrap()
                .prefix
                .instance,
            slow
        );
    }
}

fn feint(queue: KnownQueue) -> (Duel, usize) {
    let mut d = Duel::new(queue, "Blackfeather", 3.);
    let start = d.seat.history.len();
    d.order(Command::Cast {
        slot: AbilitySlot::A,
        target: CastTarget::Entity(d.victim),
    });
    for _ in 0..10 {
        d.seat.step(&[]);
    }
    (d, start)
}

#[tokio::test]
async fn aral_feint_pays_once_and_refunds_on_contact() {
    let (mut d, start) = feint(CasualAral);
    let batch = records(&d.seat, start);
    let focus: Vec<_> = batch
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let c = ResourceChange::read(m)?;
            (c.actor == OWNER && c.resource() == ActorResource::SecondaryResource && c.value != 1.)
                .then_some((i, c.value, c.set_mode))
        })
        .collect();
    let [(pay, -50., 0), (refund, 10., 0)] = focus[..] else {
        panic!("{focus:?}")
    };
    assert!(batch[pay + 1].is(Opcode::PlayTargetAbility));
    let play = PlayTargetAbilityBody::read_exact_or_padded(&batch[pay + 1].body).unwrap();
    assert_eq!((play.actor, play.target, play.selector), (OWNER, ENEMY, 0));
    let contact = batch
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER && h.target == ENEMY))
        .unwrap();
    let speed = batch
        .iter()
        .position(|m| {
            application(m).is_some_and(|g| g.definition == Def::BlackfeatherSpeedBoost.as_raw())
        })
        .unwrap();
    assert!(pay < contact && contact < refund && refund < speed);
    assert_grant(batch[speed], Def::BlackfeatherSpeedBoost, OWNER, OWNER, 3.);
    let cooldown = ModifyCooldownBody::read_exact_or_padded(&batch[speed + 1].body).unwrap();
    assert!(batch[speed + 1].is(Opcode::ModifyCooldown));
    assert_eq!(
        (cooldown.key, cooldown.value, cooldown.mode),
        (0xd60c580b, 0.6603774, 1)
    );
    d.checkpoint(&[(OWNER, Def::BlackfeatherSpeedBoost)]).await;
}

async fn early_speed(queue: KnownQueue, damage: f32) {
    let (mut d, start) = feint(queue);
    // Other actors and unrelated attribute writes can share this tick.
    let batch: Vec<_> = records(&d.seat, start)
        .into_iter()
        .filter(|m| {
            application(m).is_some_and(|g| {
                g.source == OWNER
                    && matches!(
                        Def::from_raw(g.definition),
                        Some(Def::BlackfeatherHeartThrob | Def::BlackfeatherSpeedBoost)
                    )
            }) || ResourceChange::read(m).is_some_and(|r| {
                r.actor == OWNER && r.resource() == ActorResource::SecondaryResource
            }) || hit(m).is_some_and(|h| h.source == OWNER)
        })
        .collect();
    let i = batch
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER && h.target == ENEMY))
        .unwrap();
    let h = hit(batch[i]).unwrap();
    assert_eq!((h.operand, h.word), (damage, 5));
    assert_grant(batch[i - 2], Def::BlackfeatherSpeedBoost, OWNER, OWNER, 3.);
    let focus = ResourceChange::read(batch[i - 1]).unwrap();
    assert_eq!(
        (focus.actor, focus.resource(), focus.value, focus.set_mode),
        (OWNER, ActorResource::SecondaryResource, 40., 1)
    );
    assert_grant(batch[i + 1], Def::BlackfeatherHeartThrob, OWNER, ENEMY, 4.);
    d.checkpoint(&[(OWNER, Def::BlackfeatherSpeedBoost)]).await;
}
#[tokio::test]
async fn fold_feint_speed_precedes_focus_and_damage() {
    early_speed(SoloBotsFold, -108.46154).await;
}
#[tokio::test]
async fn blitz_feint_speed_precedes_focus_and_damage() {
    early_speed(BlitzBotsSolo, -116.82353).await;
}

#[tokio::test]
async fn spitfire_pierces_at_retail_decay_and_pairs_each_burn() {
    // 2becf48d #23876..77 and #23910..11, including binary32 rounding.
    let (c, start) = replay_client("aral_skaarf_pierce_burn");
    let batch = records(&c, start);
    let victims: Vec<_> = batch
        .windows(2)
        .filter_map(|pair| {
            let impact = hit(pair[0])?;
            if impact.source != OWNER || impact.word != 10 {
                return None;
            }
            assert!(pair[1].is(Opcode::ApplyBuffCompact));
            let id = assert_grant(pair[1], Def::SkaarfBurn, OWNER, impact.target, 4.);
            Some((impact.target, impact.operand.to_bits(), id))
        })
        .collect();
    let [(first, 0xc2b44000, a), (second, 0xc2993667, b)] = victims[..] else {
        panic!("{victims:?}")
    };
    assert_ne!(first, second);
    assert_ne!(a, b);
    for (actor, _, id) in victims {
        assert_eq!(
            active(&c.model, actor, Def::SkaarfBurn)
                .unwrap()
                .prefix
                .instance,
            id
        );
    }
}

#[tokio::test]
async fn lane_goop_samples_at_arrival_and_every_four_ticks() {
    let (c, start) = replay_client("aral_skaarf_goop_slow");
    let cast = c.history[start..]
        .iter()
        .find(|(_, b)| b.iter().any(|m| m.is(Opcode::PlayPointAbility)))
        .unwrap()
        .0;
    let mut handles = BTreeSet::new();
    let mut samples = Vec::new();
    for (tick, batch) in &c.history[start..] {
        for m in batch {
            if application(m).is_some_and(|g| g.definition == Def::SkaarfGoopPoolSlow.as_raw()) {
                assert!(handles.insert(assert_grant(
                    m,
                    Def::SkaarfGoopPoolSlow,
                    OWNER,
                    ENEMY,
                    0.4
                )));
                samples.push(tick - cast);
            }
        }
    }
    assert_eq!(samples, [5, 9, 13, 17, 21, 25, 29]);
    let pool = records(&c, start)
        .into_iter()
        .filter_map(application)
        .find(|g| g.definition == Def::SkaarfGoopPool.as_raw())
        .unwrap();
    assert_eq!((pool.source, pool.duration()), (OWNER, -1.));
    assert_eq!(c.model.actors[&pool.target].declared_at, cast + 5);
}

#[tokio::test]
async fn ignited_goop_outlives_dead_caster_to_original_deadline() {
    let (mut c, start) = replay_client("aral_skaarf_spawn_interrupt");
    let (ignited, pool) = c.history[start..]
        .iter()
        .find_map(|(t, b)| {
            b.iter()
                .filter_map(application)
                .find(|g| g.definition == Def::SkaarfGoopPoolOnFire.as_raw())
                .map(|g| (*t, g.target))
        })
        .unwrap();
    let events = c.room.lock().unwrap().world.apply_true_damage(1, 100000.);
    publish(&mut c, events);
    assert!(!c.model.actors[&OWNER].life.is_alive());
    let after_death = c.history.len();
    while c.history.last().unwrap().0 < ignited + 5 * TICK_HZ - 1 {
        assert!(c.model.actors.contains_key(&pool));
        c.step(&[]);
    }
    assert!(
        records(&c, after_death)
            .into_iter()
            .filter_map(hit)
            .any(|h| h.source == OWNER
                && h.target == ENEMY
                && h.word == 10
                && h.operand == -6.130268)
    );
    assert!(c.model.actors.contains_key(&pool));
    c.step(&[]);
    let (tick, batch) = c.history.last().unwrap();
    assert_eq!(*tick, ignited + 100);
    assert_eq!(
        batch
            .iter()
            .filter(|m| m.is(Opcode::DestroyEntity)
                && DestroyEntityBody::read_exact_or_padded(&m.body)
                    .unwrap()
                    .actor
                    == pool)
            .count(),
        1
    );
    assert!(!c.model.actors.contains_key(&pool));
}

#[tokio::test]
async fn alpha_overload_heal_stays_between_cooldown_and_regeneration() {
    let (c, start) = replay_client("rise_solo_alpha_overload_refresh");
    let batch = records(&c, start);
    let heals: Vec<_> = batch
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let h = hit(m)?;
            (h.source == OWNER && h.target == OWNER).then_some((i, h.operand, h.word))
        })
        .collect();
    let [(i, 1.75, 5)] = heals[..] else {
        panic!("{heals:?}")
    };
    assert!(batch[i - 1].is(Opcode::ModifyCooldown));
    let cd = ModifyCooldownBody::read_exact_or_padded(&batch[i - 1].body).unwrap();
    assert_eq!(
        (cd.owner, cd.key, cd.value, cd.mode),
        (OWNER, 0xb4dc2957, -1., 0)
    );
    delta(batch[i + 1], ActorResource::Hp, 4.1400146);
    let mut model = declared_hero();
    model.actors.get_mut(&OWNER).unwrap().hp = 30.;
    model.ingest(std::slice::from_ref(batch[i]), 1);
    assert_eq!(model.actors[&OWNER].hp, 31.75);
}

#[tokio::test]
async fn alpha_overload_refresh_extends_both_original_handles() {
    let (mut c, start) = replay_client("rise_solo_alpha_overload_refresh");
    let defs = [
        Def::AlphaCoreOverloadStacksBuff,
        Def::AlphaCoreOverloadStacksDebuff,
    ];
    let handles = defs.map(|def| active(&c.model, OWNER, def).unwrap());
    let changes: Vec<_> = c.history[start..]
        .iter()
        .flat_map(|(tick, b)| {
            b.iter().filter_map(move |m| {
                let change = m.buff_mutation()?;
                (change.target == OWNER && m.is(Opcode::ModifyBuffDuration)).then_some((
                    *tick,
                    change.instance,
                    change.change,
                ))
            })
        })
        .collect();
    assert_eq!(changes.len(), 2);
    let (live, seek) = c.keyframe_models();
    c.disconnect();
    c.connect();
    for ((def, g), &(tick, id, change)) in defs.into_iter().zip(handles).zip(&changes) {
        assert_eq!((id, change), (g.prefix.instance, BuffChange::Duration(8.)));
        assert_eq!(
            active(&live, OWNER, def).unwrap().expires,
            Some(tick + 8 * TICK_HZ)
        );
        let restored = active(&c.model, OWNER, def).unwrap();
        let sought = active(&seek, OWNER, def).unwrap();
        assert_eq!(restored.wire_instance, g.wire_instance);
        assert_eq!(sought.prefix.instance, id);
        assert_eq!(restored.expires, sought.expires);
    }
}

#[tokio::test]
async fn celeste_supernova_pairs_each_star_hit_with_its_victim() {
    let (c, start) = replay_client("aral_celeste_star_wave");
    let batch = records(&c, start);
    let mut actors = BTreeSet::new();
    let mut handles = BTreeSet::new();
    for pair in batch.windows(2) {
        if let Some(h) = hit(pair[0]).filter(|h| h.source == OWNER) {
            assert_eq!((h.operand, h.word), (-157.5, 10));
            assert!(pair[1].is(Opcode::ApplyBuffExtended));
            assert!(actors.insert(h.target));
            let id = assert_grant(pair[1], Def::CelesteStarHit, OWNER, h.target, 1.);
            assert!(handles.insert(id));
            assert_eq!(
                active(&c.model, h.target, Def::CelesteStarHit)
                    .unwrap()
                    .prefix
                    .instance,
                id
            );
        }
    }
    assert_eq!(actors.len(), 2);
}

#[tokio::test]
async fn arc_recursion_pairs_beam_hit_and_refund_before_barriers() {
    let (c, start) = replay_client("aral_cast_varya_b_arc_dash");
    let batch = records(&c, start);
    let i = batch
        .iter()
        .position(|m| {
            application(m).is_some_and(|g| g.definition == Def::VaryaBDamageBeam.as_raw())
        })
        .unwrap();
    assert_grant(batch[i], Def::VaryaBDamageBeam, OWNER, 1505, 0.3);
    assert!(batch[i].is(Opcode::ApplyBuffExtended));
    let h = hit(batch[i + 4]).unwrap();
    assert_eq!(
        (h.source, h.target, h.operand, h.word),
        (OWNER, 1505, -30.877064, 74)
    );
    delta(batch[i + 5], ActorResource::Energy, 110.);
    assert_grant(batch[i + 6], Def::VaryaBBarrier, OWNER, OWNER, 2.);
}

#[tokio::test]
async fn arc_recursion_double_opening_share_survives_seek_and_rejoin() {
    let (mut c, start) = replay_client("aral_cast_varya_b_arc_dash");
    let batch = records(&c, start);
    let i = batch
        .iter()
        .position(|m| application(m).is_some_and(|g| g.definition == Def::VaryaBBarrier.as_raw()))
        .unwrap();
    let grants = [i, i + 3].map(|n| assert_grant(batch[n], Def::VaryaBBarrier, OWNER, OWNER, 2.));
    assert_ne!(grants[0], grants[1]);
    for n in [i + 1, i + 2, i + 4] {
        delta(batch[n], ActorResource::Barrier, 31.41);
    }
    let (live, seek) = c.keyframe_models();
    c.disconnect();
    c.connect();
    for model in [&live, &seek, &c.model] {
        let actor = &model.actors[&OWNER];
        assert_eq!(actor.barrier, 31.41_f32 + 31.41 + 31.41);
        for handle in grants {
            let g = actor.buffs[&handle];
            assert_eq!(g.prefix.definition, Def::VaryaBBarrier.as_raw());
            assert_eq!(g.expires, live.actors[&OWNER].buffs[&handle].expires);
        }
    }
}

async fn fixed_slots(queue: KnownQueue) {
    let mut d = Duel::new(queue, "Lance", 3.);
    let observer = d.observer().await;
    let (live, seek) = d.seat.keyframe_models();
    d.seat.disconnect();
    d.seat.connect();
    // Fold and Blitz publish only in-sight structures on seek. All six
    // hero slots persist, including the masked enemy declarations.
    for slot in 17..=22u8 {
        assert_eq!(seek.slots[&slot], OWNER + u32::from(slot - 17));
    }
    for model in [&observer, &live, &d.seat.model] {
        for slot in 0..=22u8 {
            let actor = if slot < 17 {
                2000 + u32::from(slot)
            } else {
                OWNER + u32::from(slot - 17)
            };
            assert_eq!(model.slots[&slot], actor);
            assert_eq!(model.actors[&actor].hero, slot >= 17);
            assert_eq!(model.actors[&actor].template, live.actors[&actor].template);
        }
    }
}
#[tokio::test]
async fn native_fold_observer_reserves_structures_before_heroes() {
    fixed_slots(SoloBotsFold).await;
}
#[tokio::test]
async fn native_blitz_observer_reserves_structures_before_heroes() {
    fixed_slots(BlitzBotsSolo).await;
}

#[tokio::test]
async fn reim_frostguard_keeps_the_fortified_pool_on_the_permanent_controller() {
    let mut d = Duel::new(CasualAral, "Reim", 2.);
    let controller = active(&d.seat.model, OWNER, Def::ReimPerkFrost).unwrap();
    assert_eq!(
        (
            controller.prefix.duration(),
            controller.prefix.source,
            controller.stacks
        ),
        (-1., OWNER, 1)
    );
    let start = d.seat.history.len();
    d.order(Command::Cast {
        slot: AbilitySlot::B,
        target: CastTarget::SelfCast,
    });
    for _ in 0..8 {
        d.seat.step(&[]);
    }
    let batch = records(&d.seat, start);
    let changes: Vec<_> = batch
        .iter()
        .filter_map(|m| ResourceChange::read(m))
        .filter(|r| r.actor == OWNER && r.resource() == ActorResource::FortifiedHealth)
        .map(|r| (r.value, r.set_mode))
        .collect();
    assert_eq!(changes, [(9., 0)]);
    assert!(!batch.iter().any(|m| {
        m.buff_mutation()
            .is_some_and(|b| b.instance == controller.prefix.instance)
    }));
    let (live, seek) = d.seat.keyframe_models();
    d.seat.disconnect();
    d.seat.connect();
    for model in [&live, &seek, &d.seat.model] {
        assert_eq!(model.actors[&OWNER].fortified, 9.);
        let g = active(model, OWNER, Def::ReimPerkFrost).unwrap();
        assert_eq!(g.prefix, controller.prefix);
        assert_eq!(g.expires, None);
    }
    assert_eq!(
        active(&d.seat.model, OWNER, Def::ReimPerkFrost)
            .unwrap()
            .wire_instance,
        controller.wire_instance
    );
}

fn opponents(enemy: &str) -> Duel {
    opponents_with_setup(enemy, |_| {}).0
}

fn opponents_with_setup<T>(
    enemy: &str,
    setup: impl FnOnce(&mut halcyon_sim::World) -> T,
) -> (Duel, T) {
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Lance", enemy, "Ardan", "Gwen", "Lyra", "Ringo"],
    );
    let result = {
        let mut r = room.lock().unwrap();
        let result = setup(&mut r.world);
        r.world.tick = 35 * TICK_HZ;
        for i in 0..6 {
            r.world.entities[i].bot = false;
            r.world.entities.set_position(
                i,
                Position {
                    x: if i % 2 == 0 { -20. } else { -18. },
                    y: 0.,
                },
            );
        }
        r.world.entities.set_ability_ranks(1, [1, 1, 1]);
        result
    };
    let mut seat = Client::from_room(CasualAral, rooms, room);
    seat.step(&[]);
    (
        Duel {
            seat,
            source: 1,
            victim: 2,
            enemy: 1,
        },
        result,
    )
}

fn hide(d: &mut Duel) {
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(d.enemy, Position { x: 40., y: 0. });
    d.seat.step(&[]);
}

async fn fog_charge(hero: &str, def: Def, charged_at: u64, until: u64) {
    let mut d = opponents(hero);
    let start = d.seat.history.len();
    d.seat.step(&[(
        d.victim,
        Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::SelfCast,
        },
    )]);
    let g = d.until(ENEMY, def);
    assert_eq!(d.tick(), charged_at);
    assert_eq!(
        (g.prefix.source, g.prefix.duration(), g.expires),
        (ENEMY, -1., None)
    );
    hide(&mut d);
    assert_eq!(d.seat.model.actors[&ENEMY].visibility[&1], (1, [0, 0]));
    while d.tick() < until {
        assert_eq!(
            active(&d.seat.model, ENEMY, def).unwrap().wire_instance,
            g.wire_instance
        );
        d.seat.step(&[]);
    }
    let ends: Vec<_> = d.seat.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter().filter_map(move |m| {
                let end = m.buff_mutation()?;
                (end.instance == g.prefix.instance).then_some((
                    *t,
                    m.known_opcode(),
                    end.target,
                    end.change,
                ))
            })
        })
        .collect();
    assert_eq!(
        ends,
        [(until, Some(Opcode::CancelBuff), ENEMY, BuffChange::Cancel)]
    );
    for model in [&d.seat.model, &d.seat.keyframe_models().1] {
        assert!(active(model, ENEMY, def).is_none());
    }
}
#[tokio::test]
async fn witnessed_super_punch_is_retired_in_fog() {
    fog_charge("Amael", Def::AmaelACharged, 730, 802).await;
}
#[tokio::test]
async fn witnessed_tether_mine_is_retired_in_fog() {
    fog_charge("Ylva", Def::YlvaACharged, 737, 825).await;
}

#[tokio::test]
async fn blackfeather_hidden_respawn_clears_corpse_sight_once() {
    let mut d = opponents("Blackfeather");
    let events = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(d.victim, 100000.);
    publish(&mut d.seat, events);
    assert!(!d.seat.model.actors[&ENEMY].life.is_alive());
    assert_eq!(d.seat.model.actors[&ENEMY].visibility[&1], (1, [1, 0]));
    let start = d.seat.history.len();
    hide(&mut d);
    for _ in 0..13 * TICK_HZ {
        d.seat.step(&[]);
    }
    let batch = records(&d.seat, start);
    let clear = Message::actor_visibility(ENEMY, 1, 1, [0, 0]);
    assert_eq!(batch.iter().filter(|m| ***m == clear).count(), 1);
    // Sight is in the declaration phase, respawn in the impact phase.
    // Check this actor's ordered transitions in the same delivery.
    let (tick, frame) = d.seat.history[start..]
        .iter()
        .find(|(_, b)| b.contains(&clear))
        .unwrap();
    assert_eq!(*tick, 950);
    let transitions: Vec<_> = frame
        .iter()
        .filter(|m| {
            m.is(Opcode::ModifyVisibility)
                && ModifyVisibilityBody::read_body(&m.body).unwrap().actor == ENEMY
                || m.is(Opcode::ActorRespawn)
                    && ActorRespawnBody::read_body(&m.body).unwrap().actor == ENEMY
        })
        .collect();
    let [hidden, returned] = transitions[..] else {
        panic!("{transitions:?}")
    };
    assert_eq!(*hidden, clear);
    assert!(returned.is(Opcode::ActorRespawn));
    let respawn = ActorRespawnBody::read_body(&returned.body).unwrap();
    assert_eq!(
        (respawn.actor, respawn.position),
        (ENEMY, [79.66, 1.5, -0.91])
    );
    let hero = &d.seat.model.actors[&ENEMY];
    assert_eq!(hero.visibility[&1], (1, [0, 0]));
    assert_eq!(hero.life, ClientLifeState::Alive);
    assert_eq!(hero.hp, hero.full().unwrap().hp);
}

#[tokio::test]
async fn hidden_level_pays_hp_once_and_seeks_with_the_new_capacity() {
    let mut d = opponents("Baptiste");
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_hp(d.enemy, 900.);
    d.seat.disconnect();
    d.seat.connect();
    hide(&mut d);
    let before = d.seat.model.actors[&ENEMY].clone();
    let id = d.victim;
    let (level, _) = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .practice_add_levels(id, 1)
        .unwrap();
    publish(
        &mut d.seat,
        vec![halcyon_sim::ProgressionEvent::Level { id, level }.into()],
    );
    let levels: Vec<_> = d
        .seat
        .history
        .last()
        .unwrap()
        .1
        .iter()
        .filter(|m| m.is(Opcode::LevelUp))
        .map(|m| LevelUpBody::read_exact_or_padded(&m.body).unwrap())
        .collect();
    assert_eq!(levels.len(), 1);
    assert_eq!((levels[0].actor, levels[0].operand), (ENEMY, 1));
    let after = &d.seat.model.actors[&ENEMY];
    assert_eq!((before.hp, before.level, after.level), (900., 4., 5.));
    let expected = d.seat.room.lock().unwrap().world.entities.hp(d.enemy);
    assert_eq!(after.hp, expected);
    let (_, seek) = d.seat.keyframe_models();
    assert_eq!(
        (seek.actors[&ENEMY].hp, seek.actors[&ENEMY].level),
        (expected, 5.)
    );
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(d.enemy, Position { x: -18., y: 0. });
    d.seat.step(&[]);
    assert_eq!(d.seat.model.actors[&ENEMY].hp, expected);
}

#[tokio::test]
async fn hidden_seek_preserves_speed_layers_for_the_inverse_slow() {
    let mut d = opponents("Baron");
    hide(&mut d);
    let change = |layer, value, set_mode| {
        AttributeChange {
            actor: ENEMY,
            source: u32::MAX,
            index: 18,
            layer,
            value,
            set_mode,
        }
        .message()
    };
    let sent = [change(0, 3.6, 1), change(1, 0.5, 1), change(2, -0.6, 1)];
    let tick = d.tick();
    d.seat.room.lock().unwrap().scene_views[0]
        .mirror
        .observe_flush(&sent, tick);
    d.seat.model.ingest(&sent, tick);
    d.seat.history.push((tick, sent.to_vec()));
    let (mut live, mut seek) = d.seat.keyframe_models();
    for model in [&mut live, &mut seek] {
        assert_eq!(model.actors[&ENEMY].move_speed, [3.6, 0.5, -0.6]);
        model.ingest(&[change(2, 0.6, 0)], tick + 1);
        assert_eq!(model.actors[&ENEMY].move_speed, [3.6, 0.5, 0.]);
    }
}
fn camera() -> (Client, u32) {
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Alpha", "Baptiste", "Ardan", "Lance", "Lyra", "Ringo"],
    );
    {
        let mut r = room.lock().unwrap();
        r.world.entities.set_gold(0, 50000);
        r.world
            .purchase(1, halcyon_sim::BasicItem::Bonesaw)
            .unwrap();
        for i in 0..6 {
            r.world.entities[i].bot = false;
        }
        r.world.entities.set_position(0, Position { x: 0., y: 0. });
        r.world.entities.set_position(1, Position { x: 3., y: 0. });
    }
    let mut c = Client::from_room(CasualAral, rooms, room);
    c.step(&[]);
    let deploy = Command::DeployVisionTotem {
        point: Position { x: 1.5, y: 0. },
        instance: 2001,
    };
    c.step(&[(2, deploy), (1, deploy)]);
    let device = c
        .room
        .lock()
        .unwrap()
        .world
        .vision_devices()
        .find(|v| v.owner == 2)
        .unwrap()
        .id;
    (c, device)
}

// Two accepted attacks, a second apart. An immediately repeated order is on cooldown.
fn shredded_cam() -> (Client, u32, [u32; 2]) {
    let (mut c, device) = camera();
    let start = c.history.len();
    for _ in 0..2 {
        for step in 0..TICK_HZ {
            if step <= 1 {
                c.step(&[(1, Command::HitScoutCam { device })]);
            } else {
                c.step(&[]);
            }
        }
    }
    // Checkpoint exactly one second before the first expiry.
    c.step(&[]);
    let batch = records(&c, start);
    let mut layers = Vec::new();
    for window in batch.windows(3) {
        if let Some(h) = hit(window[0]).filter(|h| h.source == OWNER) {
            assert_eq!((h.operand, h.word), (-1., 5));
            let id = assert_grant(window[1], Def::ItemBonesawArmorShred, OWNER, h.target, 3.);
            layers.push((h.target, id));
            let change = AttributeChange::read(window[2]).unwrap();
            assert_eq!(
                (
                    change.actor,
                    change.source,
                    change.index,
                    change.layer,
                    change.value,
                    change.set_mode
                ),
                (h.target, layers[0].1, 7, 2, -0.1, 0)
            );
        }
    }
    let [(cam, first), (second_cam, second)] = layers[..] else {
        panic!("{layers:?}")
    };
    assert_eq!(cam, second_cam);
    assert_ne!(first, second);
    (c, cam, [first, second])
}

#[tokio::test]
async fn only_resolved_camera_hits_apply_independent_bonesaw_layers() {
    let (mut c, cam, [first, second]) = shredded_cam();
    let actor = &c.model.actors[&cam];
    let end = actor.buffs[&first].expires.unwrap();
    assert_eq!(actor.buffs[&second].expires, Some(end + TICK_HZ));
    let start = c.history.len();
    // Buff storage keeps the last record through the binary16 rounding window.
    // The two 041C restores below must still land on the exact expiry ticks.
    while c.history.last().unwrap().0 <= end + TICK_HZ + EXPIRY_SLACK_TICKS {
        c.step(&[]);
    }
    let restorations: Vec<_> = c.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter().filter_map(move |m| {
                let a = AttributeChange::read(m)?;
                (a.actor == cam && a.index == 7).then_some((*t, a.source, a.layer, a.value))
            })
        })
        .collect();
    assert_eq!(
        restorations,
        [(end, first, 2, 0.1), (end + TICK_HZ, first, 2, 0.1)]
    );
    for id in [first, second] {
        assert!(!c.model.actors[&cam].buffs.contains_key(&id));
    }
}
#[tokio::test]
async fn rejoining_camera_retains_both_shreds_and_their_separate_deadlines() {
    let (mut c, cam, ids) = shredded_cam();
    let (live, seek) = c.keyframe_models();
    c.disconnect();
    c.connect();
    for id in ids {
        let g = live.actors[&cam].buffs[&id];
        for model in [&seek, &c.model] {
            let after = model.actors[&cam].buffs[&id];
            assert_eq!(
                (after.prefix.source, after.prefix.definition, after.expires),
                (OWNER, Def::ItemBonesawArmorShred.as_raw(), g.expires)
            );
        }
        assert_eq!(
            c.model.actors[&cam].buffs[&id].wire_instance,
            g.wire_instance
        );
    }
}

#[path = "combat_continuity.rs"]
mod combat_continuity;

#[path = "delivery_edges.rs"]
mod delivery_edges;

#[path = "interruptions.rs"]
mod interruptions;

#[path = "visibility_and_progress.rs"]
mod visibility_and_progress;

#[path = "continuity_edges.rs"]
mod continuity_edges;

#[path = "native_continuity.rs"]
mod native_continuity;

#[path = "restoration.rs"]
mod restoration;

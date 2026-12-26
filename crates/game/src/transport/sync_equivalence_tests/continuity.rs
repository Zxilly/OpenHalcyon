//! Real room deliveries on either side of an interrupted stream.
use super::*;
use KnownQueue::{BlitzBotsSolo, CasualAral, SoloBots, SoloBotsFold};
use halcyon_protocol::BuffDefinition as Def;

struct Duel {
    seat: Client,
    source: u32,
    victim: u32,
    enemy: usize,
}

impl Duel {
    fn new(queue: KnownQueue, hero: &str, distance: f32) -> Self {
        Self::with_setup(queue, hero, distance, |_| {}).0
    }

    fn with_setup<T>(
        queue: KnownQueue,
        hero: &str,
        distance: f32,
        setup: impl FnOnce(&mut halcyon_sim::World) -> T,
    ) -> (Self, T) {
        let roster = [hero, "Baptiste", "Ardan", "Lance", "Lyra", "Ringo"];
        let (rooms, room) = if queue == CasualAral {
            aral_room_with_heroes(FIRST_SEED, roster)
        } else {
            let (rooms, _, room, _, _) =
                confirm_seeded_solo_room(queue.as_str(), Some(roster), None, Some(FIRST_SEED));
            (rooms, room)
        };
        let (source, victim, enemy, result) = {
            let mut r = room.lock().unwrap();
            let result = setup(&mut r.world);
            r.world.tick = 35 * TICK_HZ;
            let enemy = heroes(&r)
                .find(|&i| r.world.entities[i].team != r.world.entities[0].team)
                .unwrap();
            for i in heroes(&r).collect::<Vec<_>>() {
                r.world.entities[i].bot = false;
                if queue == CasualAral && i != 0 && i != enemy {
                    r.world.entities.set_position(i, Position { x: 9., y: 0. });
                }
            }
            let actors = &mut r.world.entities;
            actors.set_position(0, Position { x: 0., y: 0. });
            actors.set_position(enemy, Position { x: distance, y: 0. });
            actors.set_ability_ranks(0, [1, 1, 1]);
            (actors[0].id, actors[enemy].id, enemy, result)
        };
        let mut seat = Client::from_room(queue, rooms, room);
        seat.step(&[]);
        (
            Self {
                seat,
                source,
                victim,
                enemy,
            },
            result,
        )
    }

    fn tick(&self) -> u64 {
        self.seat.history.last().unwrap().0
    }
    fn order(&mut self, command: Command) {
        self.seat.step(&[(self.source, command)]);
    }
    fn until(&mut self, actor: u32, def: Def) -> ActiveWireBuff {
        for _ in 0..3 * TICK_HZ {
            if let Some(b) = active(&self.seat.model, actor, def) {
                return b;
            }
            self.seat.step(&[]);
        }
        panic!("missing {def:?} on {actor}");
    }
    async fn observer(&self) -> WireClientModel {
        // Freeze the room at the checkpoint while the TCP handshake runs.
        let id = {
            let mut r = self.seat.room.lock().unwrap();
            r.tutorial_paused = true;
            r.id
        };
        let (_socket, history) = self.seat.rooms.attach_test_spectator(id).await;
        self.seat.room.lock().unwrap().tutorial_paused = false;
        let history = history.lock().unwrap();
        let opening = &history.frames[0];
        let mut observer = WireClientModel {
            solo_rise: self.seat.queue == SoloBots,
            ..Default::default()
        };
        observer.ingest(&opening.batch, opening.tick);
        assert_eq!(opening.tick, self.tick());
        observer
    }
    async fn checkpoint(&mut self, markers: &[(u32, Def)]) {
        let (live, seek) = self.seat.keyframe_models();
        let observer = self.observer().await;
        self.seat.disconnect();
        self.seat.connect();
        for &(actor, def) in markers {
            let before =
                active(&live, actor, def).unwrap_or_else(|| panic!("missing live {def:?}"));
            for (path, model) in [
                (Phase::PostReconnectSnapshot, &self.seat.model),
                (Phase::KeyframeSeek, &seek),
                (Phase::Observer, &observer),
            ] {
                let after = active(model, actor, def)
                    .unwrap_or_else(|| panic!("{path:?} missing {def:?} on {actor}"));
                assert_eq!(
                    (
                        after.prefix.source,
                        after.stacks,
                        after.extras.map_or([0; 4], |e| e.words)
                    ),
                    (
                        before.prefix.source,
                        before.stacks,
                        before.extras.map_or([0; 4], |e| e.words)
                    ),
                    "{path:?} {def:?}"
                );
                assert!(
                    match (after.expires, before.expires) {
                        (Some(a), Some(b)) => a.abs_diff(b) <= EXPIRY_SLACK_TICKS,
                        (None, None) => true,
                        _ => false,
                    },
                    "{path:?} {def:?} {after:?} vs {before:?}"
                );
                if def == Def::SawHeroicPerkSpinUp
                    && self.seat.queue == CasualAral
                    && path != Phase::KeyframeSeek
                {
                    assert_ne!(after.prefix.instance, periodic_instance(def, self.source));
                } else if path == Phase::KeyframeSeek {
                    assert_eq!(
                        after.prefix.instance, before.prefix.instance,
                        "{path:?} {def:?}"
                    );
                } else {
                    assert_eq!(
                        after.wire_instance, before.wire_instance,
                        "{path:?} {def:?}"
                    );
                }
            }
        }
    }
}

fn active(model: &WireClientModel, actor: u32, def: Def) -> Option<ActiveWireBuff> {
    let mut matches = model.actors.get(&actor)?.buffs.values().filter(|b| {
        b.prefix.definition == def.as_raw()
            && (def != Def::SawHeroicPerkSpinUp || b.expires.is_some())
    });
    let first = matches.next().copied();
    assert!(matches.next().is_none(), "duplicate {def:?} on {actor}");
    first
}

async fn saw(queue: KnownQueue) {
    let mut d = Duel::new(queue, "SAW", 3.);
    d.order(Command::Attack(d.victim));
    let stance = d.until(FIRST_HERO_ACTOR, Def::SawStrafe);
    d.until(FIRST_HERO_ACTOR, Def::SawHeroicPerkSpinUp);
    d.checkpoint(&[
        (FIRST_HERO_ACTOR, Def::SawStrafe),
        (FIRST_HERO_ACTOR, Def::SawHeroicPerkSpinUp),
    ])
    .await;
    d.order(Command::MoveTo(Position { x: -7., y: 0. }));
    for _ in 0..2 * TICK_HZ {
        d.seat.step(&[]);
    }
    assert!(active(&d.seat.model, FIRST_HERO_ACTOR, Def::SawStrafe).is_none());
    let mut changes = d
        .seat
        .history
        .iter()
        .flat_map(|(_, b)| b)
        .filter_map(Message::buff_mutation);
    assert!(changes.any(|m|m.instance==stance.prefix.instance && matches!(m.change,BuffChange::Cancel)));
}

async fn skye(queue: KnownQueue) {
    let mut d = Duel::new(queue, "Skye", 3.);
    let target = wire_id(d.victim).into();
    d.order(Command::Attack(d.victim));
    d.until(target, Def::SkyeLockedOnTarget);
    let lock = [
        (FIRST_HERO_ACTOR, Def::SkyeLockedOnSkye),
        (target, Def::SkyeLockedOnTarget),
    ];
    d.checkpoint(&[
        lock[0],
        lock[1],
        (FIRST_HERO_ACTOR, Def::SkyeJumpJetsPending),
    ])
    .await;
    d.order(Command::MoveTo(Position { x: -7., y: 0. }));
    d.until(FIRST_HERO_ACTOR, Def::SkyeJumpJets);
    assert!(active(&d.seat.model, FIRST_HERO_ACTOR, Def::SkyeJumpJetsPending).is_none());
    d.checkpoint(&[lock[0], lock[1], (FIRST_HERO_ACTOR, Def::SkyeJumpJets)])
        .await;
    d.order(Command::Stop);
    for _ in 0..6 * TICK_HZ {
        d.seat.step(&[]);
    }
    for (actor, def) in lock {
        assert!(
            active(&d.seat.model, actor, def).is_none(),
            "{def:?} {:?}",
            active(&d.seat.model, actor, def)
        );
    }
}

async fn gwen(queue: KnownQueue) {
    let mut d = Duel::new(queue, "Gwen", 3.);
    let ready = Def::GwenPerkReady;
    let first = d.until(FIRST_HERO_ACTOR, ready);
    d.order(Command::Attack(d.victim));
    d.until(FIRST_HERO_ACTOR, Def::GwenPerkTimer);
    d.checkpoint(&[(FIRST_HERO_ACTOR, Def::GwenPerkTimer)])
        .await;
    let hero = &d.seat.model.actors[&FIRST_HERO_ACTOR];
    assert!(hero.ability_overrides.is_empty());
    assert!(active(&d.seat.model, FIRST_HERO_ACTOR, ready).is_none());
    d.order(Command::Stop);
    for _ in 0..TICK_HZ / 3 {
        d.seat.step(&[]);
    }
    d.checkpoint(&[(FIRST_HERO_ACTOR, Def::GwenPerkTimer)])
        .await;
    let next = d.until(FIRST_HERO_ACTOR, ready);
    assert_ne!(next.prefix.instance, first.prefix.instance);
    d.checkpoint(&[(FIRST_HERO_ACTOR, ready)]).await;
    assert_eq!(
        d.seat.model.actors[&FIRST_HERO_ACTOR].ability_overrides,
        BTreeMap::from([(8, 0), (9, 0), (10, 0)])
    );
}

async fn rona(queue: KnownQueue) {
    let mut d = Duel::new(queue, "Hero016", 6.);
    let mut observer = Spectator::open(&mut d.seat.room.lock().unwrap(), &[0, d.enemy], true);
    d.order(Command::Cast {
        slot: AbilitySlot::A,
        target: CastTarget::Point(Position { x: 6., y: 0. }),
    });
    let mut observed = Batch::new();
    for _ in 0..TICK_HZ {
        observed.extend(observer.drain(d.tick()));
        if observed.iter().any(|m| {
            matches!(m.fields(),Ok(Fields::BuffApplication(b))
                if b.prefix.definition==Def::RonaRuptureWarning.as_raw())
        }) {
            break;
        }
        d.seat.step(&[]);
    }
    let child = |batch: &[Message]| {
        let hit = batch
            .iter()
            .position(|m| {
                m.is(Opcode::HealthImpact)
                    && ImpactBody::read_body(&m.body).is_ok_and(|i| {
                        i.source == FIRST_HERO_ACTOR && i.target == u32::from(wire_id(d.victim))
                    })
            })
            .expect("landing");
        let rage = batch
            .iter()
            .position(|m| {
                ResourceChange::read(m).is_some_and(|c| {
                    c.actor == FIRST_HERO_ACTOR
                        && c.resource() == ActorResource::SecondaryResource
                        && c.value == 25.
                })
            })
            .expect("Bloodrage");
        let (spawn, child) = batch
            .iter()
            .enumerate()
            .find_map(|(i, m)| {
                if !m.is(Opcode::EntitySpawn) {
                    return None;
                }
                let (body, _) = EntitySpawnBody::read_padded(&m.body).ok()?;
                (body.template
                    == u32::from(halcyon_data::CombatChildTemplate::RonaRupturedGround.as_raw()))
                .then_some((i, body.actor))
            })
            .expect("ruptured ground");
        assert!(hit < rage && rage < spawn, "{hit} {rage} {spawn}");
        let Ok(Fields::BuffApplication(warning)) = batch[spawn + 1].fields() else {
            panic!("missing ground warning");
        };
        assert_eq!(warning.prefix.definition, Def::RonaRuptureWarning.as_raw());
        assert_eq!(warning.prefix.target, child);
        child
    };
    let id = child(&observed);
    assert_eq!(child(&d.seat.history.last().unwrap().1), id);
    d.checkpoint(&[(id, Def::RonaRuptureWarning)]).await;
    d.until(id, Def::RonaRupturedGround);
    d.until(FIRST_HERO_ACTOR, Def::RonaRupturedGroundFortifiedHealth);
}

fn seek(queue: KnownQueue) {
    let mut d = Duel::new(queue, "Ringo", 3.);
    d.order(Command::Attack(d.victim));
    for _ in 0..TICK_HZ + 3 {
        d.seat.step(&[]);
    }
    let (expected, mut seek) = d.seat.keyframe_models();
    let victim = u32::from(wire_id(d.victim));
    assert!(expected.actors[&victim].hp < expected.actors[&victim].full().unwrap().hp);
    let hp = expected.actors[&victim].hp;
    for _ in 0..2 * TICK_HZ {
        let mismatch: Vec<_> = compare(&d.seat.model, &seek, d.tick())
            .into_iter()
            .filter(|m| Phase::KeyframeSeek.carries(m.field))
            .collect();
        assert!(mismatch.is_empty(), "{mismatch:?}");
        assert!(
            (d.seat.model.actors[&victim].hp - seek.actors[&victim].hp).abs() < RESOURCE_EPSILON
        );
        d.seat.step(&[]);
        seek.ingest(&d.seat.history.last().unwrap().1, d.tick());
    }
    assert!(seek.actors[&victim].hp < hp);
}

macro_rules! mode {
    ($name:ident,$queue:ident) => {
        mod $name {
            use super::*;
            #[tokio::test]
            async fn saw_spin_up_and_strafe() {
                saw($queue).await;
            }
            #[tokio::test]
            async fn skye_lock_and_jets() {
                skye($queue).await;
            }
            #[tokio::test]
            async fn gwen_boomstick_cycle() {
                gwen($queue).await;
            }
            #[tokio::test]
            async fn rona_landing_and_rupture() {
                rona($queue).await;
            }
            #[tokio::test]
            async fn mid_match_chunk_and_live_suffix() {
                seek($queue);
            }
        }
    };
}
mode!(blitz, BlitzBotsSolo);
mode!(fold, SoloBotsFold);
mode!(rise, SoloBots);
mode!(aral, CasualAral);

#[tokio::test]
async fn native_observer_uses_the_maps_hero_slots() {
    for queue in [SoloBots, CasualAral, SoloBotsFold, BlitzBotsSolo] {
        let d = Duel::new(queue, "Lance", 3.);
        let observer = d.observer().await;
        let expected = {
            let r = d.seat.room.lock().unwrap();
            assert!(r.legacy_aral() || r.seats[0].control_world);
            heroes(&r)
                .map(|i| {
                    let hero = &r.world.entities[i];
                    (r.hero_slot(hero).unwrap(), hero.id)
                })
                .collect::<Vec<_>>()
        };
        for (slot, id) in expected {
            assert_eq!(
                observer.slots.get(&slot).copied(),
                Some(u32::from(wire_id(id))),
                "{queue:?} hero {id} at slot {slot}"
            );
        }
    }
}

fn publish(client: &mut Client, events: Vec<halcyon_sim::Event>) {
    let tick = {
        let mut r = client.room.lock().unwrap();
        r.tick_with_command_events(events);
        r.world.tick
    };
    client.drain(tick);
}

#[tokio::test]
async fn aral_reveal_does_not_pay_the_level_hp_gain_twice() {
    use halcyon_sim::ProgressionEvent;
    let mut d = Duel::new(CasualAral, "Lance", 3.);
    let enemy = u32::from(wire_id(d.victim));
    let room = d.seat.room.clone();
    let place = |x| {
        let mut r = room.lock().unwrap();
        for seat in [0, 2, 4] {
            r.world
                .entities
                .set_position(seat, Position { x: -20., y: 0. });
        }
        r.world
            .entities
            .set_position(d.enemy, Position { x, y: 0. });
    };
    place(-18.);
    room.lock().unwrap().world.entities.set_hp(d.enemy, 900.);
    d.seat.disconnect();
    d.seat.connect();
    d.seat.step(&[]);
    place(40.);
    d.seat.step(&[]);
    let id = d.victim;
    let (level, _) = room
        .lock()
        .unwrap()
        .world
        .practice_add_levels(id, 1)
        .unwrap();
    publish(
        &mut d.seat,
        vec![ProgressionEvent::Level { id, level }.into()],
    );
    assert!(
        d.seat
            .history
            .last()
            .unwrap()
            .1
            .iter()
            .any(|m| m.is(Opcode::LevelUp))
    );
    place(-18.);
    d.seat.step(&[]);
    let hp = room.lock().unwrap().world.entities.hp(d.enemy);
    assert!(hp > 900.);
    assert!((d.seat.model.actors[&enemy].hp - hp).abs() < RESOURCE_EPSILON);
}

#[tokio::test]
async fn baptiste_hidden_soul_heal_is_reconciled_only_on_return() {
    let mut d = Duel::new(CasualAral, "Lance", 3.);
    let enemy = u32::from(wire_id(d.victim));
    let place = |client: &Client, x: f32, hp: f32| {
        let mut r = client.room.lock().unwrap();
        for seat in [0, 2, 4] {
            r.world
                .entities
                .set_position(seat, Position { x: -20., y: 0. });
        }
        r.world.entities.set_position(1, Position { x, y: 0. });
        r.world.entities.set_hp(1, hp);
    };
    place(&d.seat, -18., 400.);
    d.seat.disconnect();
    d.seat.connect();
    d.seat.step(&[]);
    assert_eq!(d.seat.model.actors[&enemy].hp, 400.);
    place(&d.seat, 40., 400.);
    d.seat.step(&[]);
    place(&d.seat, 40., 525.);
    inject(
        &mut d.seat,
        CombatEvent::Heal {
            source: d.victim,
            target: d.victim,
            amount: 125.,
            hp: 525.,
            kind: halcyon_sim::HealKind::SoulFragment,
        },
    );
    assert_eq!(d.seat.model.actors[&enemy].hp, 400.);
    place(&d.seat, -18., 525.);
    d.seat.step(&[]);
    assert_eq!(d.seat.model.actors[&enemy].hp, 525.);
    let updates: Vec<_> = d
        .seat
        .history
        .last()
        .unwrap()
        .1
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|c| c.actor == enemy && c.resource() == ActorResource::Hp)
        .map(|c| (c.set_mode, c.value))
        .collect();
    assert_eq!(updates, [(0, 125.)]);
    let (_, seek) = d.seat.keyframe_models();
    assert_eq!(seek.actors[&enemy].hp, 525.);
    d.seat.disconnect();
    d.seat.connect();
    assert_eq!(d.seat.model.actors[&enemy].hp, 525.);
}

#[tokio::test]
async fn aral_stun_deadlines_are_scoped_to_the_witnessing_seat() {
    let mut d = Duel::new(CasualAral, "Celeste", 3.);
    let target = wire_id(d.victim).into();
    d.order(Command::Cast {
        slot: AbilitySlot::B,
        target: CastTarget::Point(Position { x: 3., y: 0. }),
    });
    let marker = d.until(target, Def::Stunned);
    let end = marker.expires.unwrap();
    assert!(end > d.tick() + 2);
    d.seat.step(&[]);
    let (_, seek) = d.seat.keyframe_models();
    let observer = d.observer().await;
    d.seat.disconnect();
    d.seat.connect();
    for model in [&seek, &d.seat.model, &observer] {
        let restored = active(model, target, Def::Stunned).unwrap();
        // The model rounds fractional binary16 ticks up, the seat tracks the nearest tick.
        assert!(restored.expires.unwrap().abs_diff(end) <= 1);
    }
    let room = d.seat.room.clone();
    let witnessed = |seat: usize| {
        let r = room.lock().unwrap();
        r.scene_views[seat]
            .aral_stuns
            .contains(d.victim, marker.prefix.instance)
    };
    assert!(witnessed(0));
    assert!(!witnessed(2));
    let restored_end = active(&d.seat.model, target, Def::Stunned)
        .unwrap()
        .expires
        .unwrap();
    while d.tick() <= restored_end + EXPIRY_SLACK_TICKS {
        d.seat.step(&[]);
    }
    assert!(!witnessed(0));
    assert!(active(&d.seat.model, target, Def::Stunned).is_none());
}

#[tokio::test]
async fn blitz_devour_carried_victim_follows_grumpjaw_after_seek() {
    let mut d = Duel::new(BlitzBotsSolo, "Grumpjaw", 2.);
    let victim = wire_id(d.victim).into();
    d.order(Command::Cast {
        slot: AbilitySlot::C,
        target: CastTarget::Entity(d.victim),
    });
    d.until(victim, Def::GrumpjawEaten);
    let (_, mut seek) = d.seat.keyframe_models();
    let start = d.seat.model.actors[&victim].position;
    d.seat.disconnect();
    d.seat.connect();
    assert!(active(&d.seat.model, victim, Def::GrumpjawEaten).is_some());
    d.order(Command::MoveTo(Position { x: -6., y: 0. }));
    let mut updates = 0;
    for _ in 0..TICK_HZ {
        let batch = &d.seat.history.last().unwrap().1;
        seek.ingest(batch, d.tick());
        if batch.iter().any(|m| {
            m.is(Opcode::MoveToCorrection)
                && PositionBody::read_body(&m.body).is_ok_and(|b| b.actor == victim)
        }) {
            let pos = d.seat.room.lock().unwrap().world.entities.position(d.enemy);
            for model in [&d.seat.model, &seek] {
                let [x, _, z] = model.actors[&victim].position;
                assert!((x - pos.x).hypot(z - pos.y) < POSITION_XZ_EPSILON);
            }
            updates += 1;
        }
        d.seat.step(&[]);
    }
    assert!(updates > 1);
    assert_ne!(d.seat.model.actors[&victim].position, start);
}

#[tokio::test]
async fn blitz_alpha_reboot_publishes_capacity_before_damage_and_rejoin() {
    let mut d = Duel::new(BlitzBotsSolo, "Alpha", 3.);
    let damage = |client: &Client, amount| {
        client
            .room
            .lock()
            .unwrap()
            .world
            .apply_true_damage(d.source, amount)
    };
    let events = damage(&d.seat, 50000.);
    publish(&mut d.seat, events);
    let alpha = &d.seat.model.actors[&FIRST_HERO_ACTOR];
    assert!(alpha.rebooting && alpha.hp > 0.);
    let capacity = alpha.max_alt_hp;
    assert!(
        (capacity - alpha.hp).abs() < RESOURCE_EPSILON,
        "{capacity} {}",
        alpha.hp
    );
    let events = damage(&d.seat, 75.);
    publish(&mut d.seat, events);
    let (live, seek) = d.seat.keyframe_models();
    d.seat.disconnect();
    d.seat.connect();
    for m in [&live, &seek, &d.seat.model] {
        let a = &m.actors[&FIRST_HERO_ACTOR];
        assert!(a.rebooting);
        assert_eq!(a.max_alt_hp, capacity);
        assert!(
            (a.hp - (capacity - 75.)).abs() < RESOURCE_EPSILON,
            "{} {capacity}",
            a.hp
        );
    }
}

#[tokio::test]
async fn blitz_health_upgrade_and_level_share_one_capacity_change() {
    use halcyon_sim::{BasicItem, ItemEvent, ProgressionEvent};
    let mut seat = Client::open(BlitzBotsSolo, FIRST_SEED);
    let id = {
        let mut r = seat.room.lock().unwrap();
        let id = r.world.entities[0].id;
        r.world.entities.set_gold(0, 9000);
        r.world.purchase(id, BasicItem::Oakheart).unwrap();
        let hp = r.world.entities.max_hp(0);
        r.world.entities.set_hp(0, hp * 0.45);
        id
    };
    seat.disconnect();
    seat.connect();
    let before = seat.model.actors[&FIRST_HERO_ACTOR].full().unwrap().hp;
    let events = {
        let mut r = seat.room.lock().unwrap();
        let receipt = r.world.purchase(id, BasicItem::Dragonheart).unwrap();
        let (level, _) = r.world.practice_add_levels(id, 1).unwrap();
        vec![
            ItemEvent::Purchase(receipt).into(),
            ProgressionEvent::Level { id, level }.into(),
        ]
    };
    publish(&mut seat, events);
    let batch = &seat.history.last().unwrap().1;
    let deltas: Vec<_> = batch
        .iter()
        .filter_map(AttributeChange::read)
        .filter(|a| a.actor == FIRST_HERO_ACTOR && a.index == NativeItemStat::Health.wire_index())
        .map(|a| a.value)
        .collect();
    assert_eq!(deltas, [-150., 350.]);
    assert!(batch.iter().any(|m| m.is(Opcode::LevelUp)));
    let (live, seek) = seat.keyframe_models();
    seat.disconnect();
    seat.connect();
    let r = seat.room.lock().unwrap();
    let maximum = r.world.entities.max_hp(0);
    assert!(maximum > before + 200.);
    for model in [&live, &seek, &seat.model] {
        let hero = &model.actors[&FIRST_HERO_ACTOR];
        assert_eq!(hero.full().unwrap().hp, maximum);
        assert!((hero.hp - r.world.entities.hp(0)).abs() < RESOURCE_EPSILON);
    }
}

#[tokio::test]
async fn aral_war_treads_second_wearer_replaces_the_first_sprint() {
    use halcyon_sim::{BasicItem, ItemTarget};
    let mut seat = Client::open(CasualAral, FIRST_SEED);
    let boots = {
        let mut r = seat.room.lock().unwrap();
        [0, 2].map(|i| {
            let id = r.world.entities[i].id;
            r.world.entities.set_gold(i, 5000);
            let item = r.world.purchase(id, BasicItem::WarTreads).unwrap().granted;
            (
                id,
                Command::ActivateItem {
                    instance: item.instance,
                    target: ItemTarget::SelfCast,
                },
            )
        })
    };
    seat.disconnect();
    seat.connect();
    seat.step(&[]);
    let sprint =
        |m: &WireClientModel| active(m, FIRST_HERO_ACTOR, Def::ItemWarTreadsSpeed).unwrap();
    seat.step(&boots[..1]);
    let first = sprint(&seat.model);
    for _ in 0..TICK_HZ {
        seat.step(&[]);
    }
    seat.step(&boots[1..]);
    let second = sprint(&seat.model);
    assert_ne!(first.wire_instance, second.wire_instance);
    assert_eq!(second.prefix.source, u32::from(wire_id(boots[1].0)));
    assert!(second.expires > first.expires);
    let (_, seek) = seat.keyframe_models();
    seat.disconnect();
    seat.connect();
    for model in [&seek, &seat.model] {
        let restored = sprint(model);
        assert_eq!(restored.prefix.source, second.prefix.source);
        assert_eq!(restored.expires, second.expires);
    }
}

#[tokio::test]
async fn rise_homeguard_departure_bounds_the_published_walk_speed() {
    let mut seat = Client::open(SoloBots, FIRST_SEED);
    let id = {
        let mut r = seat.room.lock().unwrap();
        r.world.tick = 40 * TICK_HZ - 1;
        r.world.entities[0].id
    };
    seat.step(&[]);
    let boost = Def::SpawnStageMidMatchSpeedBoost;
    assert!(active(&seat.model, FIRST_HERO_ACTOR, boost).is_some());
    seat.step(&[(id, Command::MoveTo(Position::default()))]);
    let mut legs = 0;
    for _ in 0..TICK_HZ {
        seat.step(&[]);
        let r = seat.room.lock().unwrap();
        let mirror = r.scene_views[0].mirror.get(id).unwrap();
        let speed = r.world.actor_move_speed_snapshot(0);
        assert!(mirror.effective_speed() <= halcyon_sim::MoveSpeedSnapshot::MAX_HERO_SPEED + 0.001);
        let stat = (speed.base + speed.flat_bonus) * (1. + speed.pct_amp);
        assert!(
            (stat - mirror.effective_speed()).abs() < 0.01,
            "{speed:?} {}",
            mirror.effective_speed()
        );
        if let Some(ref leg) = mirror.active_move {
            assert!(
                (leg.speed - speed.effective).abs() < 0.01,
                "{speed:?} {leg:?}"
            );
            assert!(leg.speed > stat);
            legs += 1;
        }
    }
    assert!(legs > 0);
    let (live, seek) = seat.keyframe_models();
    seat.disconnect();
    seat.connect();
    for model in [&live, &seek, &seat.model] {
        assert!(active(model, FIRST_HERO_ACTOR, boost).is_some());
    }
}

#[path = "retail.rs"]
mod retail;

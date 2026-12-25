use super::*;
use crate::Peer;
use crate::abilities;
use crate::replication::{messages, slots::point_move};
use halcyon_sim::Position;
use halcyon_sim::{CombatEvent, HeroAbilityEvent, ItemEvent, LifecycleEvent, ProgressionEvent};
use halcyon_types::{MatchHost, Reservation};

impl Room {
    pub(in crate::transport) fn setup_skye_duel(&mut self, opponent: usize) -> (u32, u32) {
        let actors = &mut self.world.entities;
        actors[opponent].bot = false;
        actors.set_position(0, Position { x: 0., y: 0. });
        actors.set_position(opponent, Position { x: 3., y: 0. });
        actors.set_ability_ranks(0, [1, 1, 0]);
        (actors[0].id, actors[opponent].id)
    }

    /// Live observer connection with only the specified actor declarations.
    /// An opposing seat still has team visibility and its own controller.
    pub(crate) fn test_spectator(&mut self, actors: &[usize]) -> mpsc::Receiver<Batch> {
        self.test_spectator_with(actors, true).0
    }

    pub(crate) fn test_spectator_with(
        &mut self,
        actors: &[usize],
        native_scene: bool,
    ) -> (mpsc::Receiver<Batch>, Batch) {
        let scene = native_scene.then(|| tower_aggro::ObserverScene::new(self).unwrap());
        let mut declarations = Batch::new();
        const FIRST_OBSERVER_SLOT: u8 = 16;
        for &i in actors {
            let slot = FIRST_OBSERVER_SLOT + u8::try_from(i).unwrap();
            let hero = &self.world.entities[i];
            if hero.kind != halcyon_sim::Kind::Hero {
                let mut spawn = halcyon_protocol::EntitySpawnBody::new(
                    hero.type_id.into(),
                    0,
                    wire_id(hero.id).into(),
                    slot,
                    hero.team + 1,
                );
                spawn.hp = self.world.entities.hp(i);
                spawn.max_hp = self.world.entities.max_hp(i);
                declarations.push(spawn.encode());
                continue;
            }
            let mut spawn = halcyon_protocol::HeroSpawnBody::new(
                hero.type_id.into(),
                0,
                wire_id(hero.id).into(),
                hero.team.into(),
                slot,
            );
            let pos = self.world.entities.position(i);
            spawn.position = messages::movement_point(&self.world, pos);
            if self.legacy_aral() {
                spawn.position[1] = point_move::aral_hero_height(&self.world, hero.team, pos);
            }
            spawn.hp = self.world.entities.hp(i);
            spawn.max_hp = self.world.entities.max_hp(i);
            declarations.push(spawn.encode());
        }
        let mut view = tower_aggro::View::default();
        view.declarations_at(&declarations, self.world.tick);
        let (tx, rx) = mpsc::channel(512);
        self.observers.insert(
            Uuid::new_v4(),
            Observer {
                shields: Default::default(),
                wire_buffs: self.wire_buff_instances.clone(),
                view,
                scene,
                exit: None,
                viewer: Uuid::new_v4(),
                address: String::new(),
                stop: watch::channel(false).0,
                live: Some(tx),
                history: Arc::default(),
                notify: Arc::default(),
                expires: Instant::now() + Duration::from_secs(60),
            },
        );
        (rx, declarations)
    }
}

#[tokio::test]
async fn bare_aral_observer_receives_all_three_public_ability_deliveries() {
    use abilities::{AbilityTickFrames, TargetedDelivery};
    use halcyon_protocol::{ClearAbilityOverrideBody, OverrideAbilityBody};

    abilities::aral_input_tests::aral(halcyon_data::EntityTemplate::Baron, |room, _| {
        let actors = [0, 1];
        let (mut bare, _) = room.test_spectator_with(&actors, false);
        let (mut scene, _) = room.test_spectator_with(&actors, true);
        let mut source_only = room.test_spectator(&[0]);
        let mut target_only = room.test_spectator(&[1]);
        let source = room.world.entities[0].id;
        let target = room.world.entities[1].id;
        let actor = u32::from(wire_id(source));
        let mut frames = AbilityTickFrames::default();
        let mut expected = Vec::new();
        // Give each delivery a distinct Baron attack key so a dropped or
        // duplicated route cannot be masked by another route.
        for (key, delivery) in [
            (
                8,
                TargetedDelivery::VisibleTo {
                    source,
                    target: Some(target),
                },
            ),
            (9, TargetedDelivery::AllDeclared { actor: source }),
            (
                10,
                TargetedDelivery::AfterBasicHit {
                    actor: source,
                    source,
                    target,
                },
            ),
        ] {
            let grant = OverrideAbilityBody {
                actor,
                key,
                replacement: 0,
                flag: 0,
            }
            .encode_padded();
            let clear = ClearAbilityOverrideBody { actor, key }.encode_padded();
            expected.extend([grant.clone(), clear.clone()]);
            frames
                .impact_and_cleanup
                .push((delivery, vec![grant, clear]));
        }
        room.route_ability_tick_frames(frames, &mut []);
        assert_eq!(bare.try_recv().unwrap(), expected);
        assert_eq!(scene.try_recv().unwrap(), expected);
        assert_eq!(source_only.try_recv().unwrap(), expected[2..]);
        assert!(target_only.try_recv().is_err());
    });
}

fn observer_buff_messages(rx: &mut mpsc::Receiver<Batch>) -> Batch {
    std::iter::from_fn(|| rx.try_recv().ok())
        .flatten()
        .filter(|m| {
            matches!(
                m.known_opcode(),
                Some(
                    Opcode::ApplyBuffCompact
                        | Opcode::ApplyBuffExtended
                        | Opcode::ModifyBuffStack
                        | Opcode::CancelBuff
                )
            )
        })
        .collect()
}

#[tokio::test]
async fn bare_aral_observer_receives_arc_recursion_only_for_declared_varya() {
    use halcyon_protocol::BuffDefinition as Def;
    use halcyon_sim::{AbilitySlot, CastTarget, Command, TICK_HZ};

    abilities::aral_input_tests::aral(halcyon_data::EntityTemplate::Varya, |room, _| {
        let source = room.world.entities[0].id;
        let (mut bare, _) = room.test_spectator_with(&[0], false);
        let mut scene = room.test_spectator(&[0]);
        let (mut missing, _) = room.test_spectator_with(&[], false);
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        room.world.entities.set_energy(0, 400.);
        room.world
            .command(
                source,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        for _ in 0..TICK_HZ {
            let events = room.world.step();
            abilities::publish_before_impacts(room, &events);
            if room
                .world
                .actor_ability_recast_stage(source, AbilitySlot::B)
                .is_some()
            {
                break;
            }
        }
        let grants = observer_buff_messages(&mut bare);
        assert_eq!(grants, observer_buff_messages(&mut scene));
        assert!(observer_buff_messages(&mut missing).is_empty());
        let actor = u32::from(wire_id(source));
        for def in [
            Def::VaryaBControl,
            Def::VaryaBChargingFx,
            Def::VaryaBMoveAvailable,
        ] {
            assert!(
                grants.iter().any(|m| {
                    matches!(m.fields(), Ok(Fields::BuffApplication(b))
                        if b.prefix.target == actor && b.prefix.definition == def.as_raw())
                }),
                "{def:?}"
            );
        }
    });
}

#[tokio::test]
async fn bare_aral_observer_receives_declared_contact_grants_and_cancellations() {
    use halcyon_protocol::BuffDefinition as Def;
    use halcyon_sim::{ActiveSimBuff, SimBuffKind};

    abilities::aral_input_tests::aral(halcyon_data::EntityTemplate::Idris, |room, _| {
        room.world.entities[4].type_id = halcyon_data::EntityTemplate::Rona.as_raw();
        let actors = [0, 2, 3, 4];
        let [idris, alpha, lance, rona] = actors.map(|i| room.world.entities[i].id);
        let (mut bare, _) = room.test_spectator_with(&actors, false);
        let mut scene = room.test_spectator(&actors);
        let (mut missing, _) = room.test_spectator_with(&[], false);
        let grant = |actor, kind, instance| {
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    source: actor,
                    target: actor,
                    kind,
                    instance,
                    remaining_seconds: 3.,
                    stacks: 1,
                },
            })
        };
        let consume = |target, instance| {
            Event::Combat(CombatEvent::BuffRemoved {
                target,
                instance,
                timed_out: false,
            })
        };
        room.tick_observers(&[
            grant(alpha, SimBuffKind::AlphaCoreOverload, 9001),
            grant(alpha, SimBuffKind::AlphaCoreOverloadCost, 9002),
            grant(lance, SimBuffKind::LanceGuard, 9003),
            Event::HeroAbility(HeroAbilityEvent::IdrisContactLockout { target: idris }),
            grant(rona, SimBuffKind::RonaSecondHitAvailable, 9004),
        ]);
        room.world.tick += 1;
        room.tick_observers(&[consume(alpha, 9002), consume(rona, 9004)]);
        // Reboot ends the other half of Core Overload.
        abilities::legacy::reboot::start(room, alpha, 9005);
        abilities::legacy::reboot::publish(room, alpha, 9006, 85., 1000.);

        let actual = observer_buff_messages(&mut bare);
        assert_eq!(actual, observer_buff_messages(&mut scene));
        assert!(observer_buff_messages(&mut missing).is_empty());
        let grants: Vec<_> = actual
            .iter()
            .filter_map(|m| match m.fields().ok()? {
                Fields::BuffApplication(b) => Some(b.prefix),
                _ => None,
            })
            .collect();
        assert_eq!(
            grants.iter().map(|b| b.definition).collect::<Vec<_>>(),
            [
                Def::AlphaCoreOverloadStacksBuff,
                Def::AlphaCoreOverloadStacksDebuff,
                Def::LanceGuard,
                Def::IdrisABarrierLockout,
                Def::RonaSecondHitAvailable,
                Def::Rebooting,
                Def::RebootCooldown,
            ]
            .map(Def::as_raw)
        );
        let cancelled: Vec<_> = actual
            .iter()
            .filter_map(Message::buff_mutation)
            .map(|m| (m.target, m.instance))
            .collect();
        assert_eq!(
            cancelled,
            [1, 4, 0].map(|i| (grants[i].target, grants[i].instance))
        );
    });
}

#[tokio::test]
async fn bare_aral_observer_balances_amael_power_pose_across_grant_and_expiry() {
    use halcyon_protocol::AttributeChange;
    use halcyon_sim::{ActiveSimBuff, NativeItemStat, SimBuffKind};

    abilities::aral_input_tests::aral(halcyon_data::EntityTemplate::Amael, |room, _| {
        let (mut bare, _) = room.test_spectator_with(&[], false);
        let mut amael_only = room.test_spectator(&[0]);
        let mut victim_only = room.test_spectator(&[1]);
        let source = room.world.entities[0].id;
        let victim = room.world.entities[1].id;
        let buff = ActiveSimBuff {
            source,
            target: source,
            kind: SimBuffKind::AmaelPowerPoseDamage,
            instance: 9001,
            remaining_seconds: halcyon_data::ability_profiles::AMAEL_POWER_POSE_SECONDS,
            stacks: 1,
        };
        let grant = [
            Event::HeroAbility(HeroAbilityEvent::AmaelMeter {
                source,
                victim: Some(victim),
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff,
            }),
        ];
        let expiry = [Event::Combat(CombatEvent::BuffRemoved {
            target: source,
            instance: buff.instance,
            timed_out: true,
        })];
        room.tick_observers(&grant);
        room.replicate(&grant);
        room.world.tick += (buff.remaining_seconds * halcyon_sim::TICK_HZ as f32) as u64;
        room.tick_observers(&expiry);
        room.replicate(&expiry);
        let deltas = |rx: &mut mpsc::Receiver<Batch>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flatten()
                .filter_map(|m| AttributeChange::read(&m))
                .filter(|a| {
                    a.actor == u32::from(wire_id(source))
                        && a.index == NativeItemStat::WeaponPower.wire_index()
                })
                .map(|a| a.value)
                .collect::<Vec<_>>()
        };
        assert_eq!(deltas(&mut bare), [30., -30.]);
        assert_eq!(deltas(&mut amael_only), [30., -30.]);
        assert!(deltas(&mut victim_only).is_empty());
    });
}

#[tokio::test]
async fn bare_aral_observer_tracks_caine_ammo_only_for_declared_actors() {
    use halcyon_protocol::BuffDefinition as Def;
    use halcyon_sim::{CaineAmmo, CainePerk};

    abilities::aral_input_tests::aral(halcyon_data::EntityTemplate::Caine, |room, _| {
        let actor = room.world.entities[0].id;
        let (mut bare, _) = room.test_spectator_with(&[0], false);
        let mut scene = room.test_spectator(&[0]);
        let (mut missing, _) = room.test_spectator_with(&[], false);
        let perk = CainePerk::Standard;
        let instance = 9001;
        for change in [
            CaineAmmo::Controller { instance: 9000 },
            CaineAmmo::Load {
                instance,
                perk,
                opening: true,
                clear_empty: true,
            },
            CaineAmmo::Fire {
                instance,
                remaining: 5,
                control: 9002,
                empty: None,
            },
            CaineAmmo::OnceMore {
                instance,
                perk,
                rounds: 2,
                clear_empty: None,
                fast_cast: 9003,
                reset_c: false,
            },
        ] {
            room.tick_observers(&[Event::Combat(CombatEvent::CaineAmmo { actor, change })]);
            room.world.tick += 1;
        }
        let actual = observer_buff_messages(&mut bare);
        assert_eq!(actual, observer_buff_messages(&mut scene));
        assert!(observer_buff_messages(&mut missing).is_empty());
        let grants: Vec<_> = actual
            .iter()
            .filter_map(|m| match m.fields().ok()? {
                Fields::BuffApplication(b) => Def::from_raw(b.prefix.definition),
                _ => None,
            })
            .collect();
        assert_eq!(
            grants,
            [
                Def::CaineAmmoPerk,
                Def::CaineAmmoControl,
                Def::CaineAmmoPerk,
                Def::CaineBFastCast
            ]
        );
        let shot = actual.iter().find_map(Message::buff_stack).unwrap();
        assert_eq!(
            (shot.instance, shot.count),
            (instance + u32::from(wire_id(0)), 5)
        );
    });
}

#[tokio::test]
async fn solo_aral_data_socket_registers_caine_for_bare_observer_ammo() {
    use halcyon_protocol::{BuffDefinition, HeroSpawnBody};
    use halcyon_sim::{CaineAmmo, CainePerk};

    let (rooms, id, shared, _rx, _) =
        crate::protocol_invariants_tests::attach_solo_data("battle_royale_bots_solo", &["Caine"]);
    {
        let mut room = shared.lock().unwrap();
        room.tutorial_paused = true;
        assert!(tower_aggro::ObserverScene::new(&room).is_none());
    }
    let (_socket, history) = rooms.attach_test_spectator(id).await;
    let mut room = shared.lock().unwrap();
    let actor = room.world.entities[0].id;
    let owner = u32::from(wire_id(actor));
    let instance = 9001;
    for change in [
        CaineAmmo::Load {
            instance,
            perk: CainePerk::Standard,
            opening: true,
            clear_empty: true,
        },
        CaineAmmo::Fire {
            instance,
            remaining: 5,
            control: 9002,
            empty: None,
        },
    ] {
        room.world.tick += 1;
        room.tick_observers(&[Event::Combat(CombatEvent::CaineAmmo { actor, change })]);
    }
    let slot = point_move::aral_slot(&room.world.entities[0]).unwrap();
    drop(room);
    let history = history.lock().unwrap();
    let spawn = history.frames[0]
        .batch
        .iter()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .filter_map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).ok())
        .find(|hero| hero.actor == owner)
        .unwrap();
    assert_eq!(
        spawn.template,
        u32::from(halcyon_data::EntityTemplate::Caine.as_raw())
    );
    assert_eq!(spawn.slot, slot);
    let mut ammo = history.frames.iter().skip(1).flat_map(|frame| &frame.batch);
    let loaded = ammo
        .find_map(|m| match m.fields().ok()? {
            Fields::BuffApplication(b)
                if b.prefix.target == owner
                    && b.prefix.definition == BuffDefinition::CaineAmmoPerk.as_raw() =>
            {
                Some(b)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(loaded.extras.unwrap().stacks, 6);
    let shot = ammo
        .filter_map(Message::buff_stack)
        .find(|s| s.target == owner && s.instance == loaded.prefix.instance)
        .unwrap();
    assert_eq!(shot.count, 5);
}

#[tokio::test]
async fn caine_observers_restore_only_their_missing_clip_before_its_first_shot() {
    use halcyon_sim::{CAINE_RELOAD_TICKS, CaineAmmo};
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "localhost".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id: id,
            mode: halcyon_protocol::ce::KnownQueue::CasualAral.as_str().into(),
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 0, 1, 1, 1],
            talent_levels: vec![],
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    room.world.enable_builtin_hero_kits();
    room.world.entities[0].type_id = halcyon_data::EntityTemplate::Caine.as_raw();
    room.world.start_aral_caine(1).unwrap();
    for _ in 0..=CAINE_RELOAD_TICKS {
        room.world.step();
    }
    let clip = room.world.caine_magazine(1).unwrap();
    let instance = u32::from(wire_id(0)) + clip.instance;
    let mut opening = vec![halcyon_protocol::HeroSpawnBody::new(915, 0, 1500, 1, 16).encode()];
    messages::append_hero_snapshot(&mut opening, &room.world, room.world.entities.view(0));
    let mut viewers = vec![];
    for declared in [&opening[..], &opening[..1], &opening[..0]] {
        let (tx, rx) = mpsc::channel(4);
        let mut view = tower_aggro::View::default();
        view.declarations(declared);
        let scene = tower_aggro::ObserverScene::new(&room);
        let wire_buffs = room.wire_buff_instances.clone();
        room.observers.insert(
            Uuid::new_v4(),
            Observer {
                shields: Default::default(),
                wire_buffs,
                view,
                scene,
                exit: None,
                viewer: Uuid::new_v4(),
                address: String::new(),
                stop: watch::channel(false).0,
                live: Some(tx),
                history: Arc::default(),
                notify: Arc::default(),
                expires: Instant::now() + Duration::from_secs(60),
            },
        );
        viewers.push(rx);
    }
    for remaining in [4, 3] {
        room.tick_observers(&[Event::Combat(CombatEvent::CaineAmmo {
            actor: 1,
            change: CaineAmmo::Fire {
                instance: clip.instance,
                remaining,
                control: clip.instance + 10,
                empty: None,
            },
        })]);
        for (index, rx) in viewers.iter_mut().enumerate() {
            let rows = std::iter::from_fn(|| rx.try_recv().ok())
                .flatten()
                .filter_map(|message| match message.fields().ok()? {
                    Fields::BuffApplication(app) if app.prefix.instance == instance => {
                        Some((Opcode::ApplyBuffExtended, u32::from(app.extras?.stacks)))
                    }
                    _ => message
                        .buff_stack()
                        .filter(|s| s.instance == instance)
                        .map(|s| (Opcode::ModifyBuffStack, s.count)),
                })
                .collect::<Vec<_>>();
            let mut expected = vec![];
            if index == 1 && remaining == 4 {
                expected.push((Opcode::ApplyBuffExtended, 5));
            }
            if index != 2 {
                expected.push((Opcode::ModifyBuffStack, u32::from(remaining)));
            }
            assert_eq!(rows, expected);
        }
    }
}

#[tokio::test]
async fn ringo_observers_spend_one_instance_then_keep_the_next_grant() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "localhost".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id: id,
            mode: halcyon_protocol::ce::KnownQueue::CasualAral.as_str().into(),
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 0, 1, 1, 1],
            talent_levels: vec![],
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    room.world.entities[0].type_id = halcyon_data::EntityTemplate::Ringo.as_raw();
    room.phase(crate::RoomPhase::Running);
    let opening = aral::opening(&mut room, 0, None);
    let mut view = tower_aggro::View::default();
    view.declarations(&opening);
    let scene = tower_aggro::ObserverScene::new(&room);
    let (tx, mut rx) = mpsc::channel(4);
    let key = Uuid::new_v4();
    let wire_buffs = room.wire_buff_instances.clone();
    room.observers.insert(
        key,
        Observer {
            shields: Default::default(),
            wire_buffs,
            view,
            scene,
            exit: None,
            viewer: Uuid::new_v4(),
            address: String::new(),
            stop: watch::channel(false).0,
            live: Some(tx),
            history: Arc::default(),
            notify: Arc::default(),
            expires: Instant::now() + Duration::from_secs(60),
        },
    );
    let transition = |instance, attack_target| {
        Event::HeroAbility(HeroAbilityEvent::DoubleDown {
            source: 1,
            instance,
            attack_target,
        })
    };
    room.tick_observers(&[
        transition(990, None),
        Event::Combat(CombatEvent::Attack {
            source: 1,
            target: 4,
            projectile: Some(halcyon_sim::ProjectileId::Hero(41)),
        }),
        Event::HeroAbility(HeroAbilityEvent::RingoBasicShot {
            source: 1,
            projectile: halcyon_sim::ProjectileId::Hero(41),
            twirling: false,
            critical: true,
            double_down: Some(990),
            split: None,
        }),
        transition(990, Some(4)),
        transition(991, None),
        transition(990, Some(4)),
    ]);
    let batch = rx.try_recv().unwrap();
    let plays = batch
        .iter()
        .filter(|m| m.is(Opcode::PlayTargetAbility))
        .collect::<Vec<_>>();
    assert_eq!(plays, [&Message::ability_target_used(1500, 1503, 3)]);
    let instances = batch
        .iter()
        .filter_map(|m| match m.fields().ok()? {
            Fields::BuffApplication(v) if v.prefix.definition == 379 => Some(v.prefix.instance),
            _ if m.is(Opcode::CancelBuff) => m.buff_mutation().map(|b| b.instance),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(instances, [2489, 2489, 2490]);
    assert_eq!(room.observers[&key].view.ringo_effects[0], Some(2490));
}

#[tokio::test]
async fn solo_treant_kill_retires_the_child_and_center_only_for_the_original_subscribers() {
    use crate::transport::Delivery;
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::{EntitySpawnBody, OrbitAction};
    use halcyon_sim::{Command, map_5v5::CAMP_SPAWN_TICK};

    let (_rooms, _, shared, mut rx, _) = crate::protocol_invariants_tests::confirm_solo_room(
        "5v5_bots_solo",
        Some(["Inara", "Idris", "Baron", "Ringo", "Ardan", "Alpha"]),
        None,
    );
    let mut room = shared.lock().unwrap();
    room.world.tick = CAMP_SPAWN_TICK - 1;
    room.tick();
    let index = room
        .world
        .entities
        .iter()
        .position(|e| e.type_id == EntityTemplate::CrystalTreant.as_raw())
        .unwrap();
    let treant = room.world.entities[index].id;
    let center = u32::from(wire_id(treant));
    let hero = room.world.entities[0].id;
    let point = room.world.entities.position(index);
    room.world.entities.set_position(0, point);
    room.tick();
    let declarations: Batch = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect();
    let actor = declarations
        .iter()
        .find_map(|m| match m.orbit_action()? {
            OrbitAction::Start {
                actor,
                center: target,
                ..
            } if target == center => Some(actor),
            _ => None,
        })
        .unwrap();
    let slot = declarations
        .iter()
        .filter(|m| m.is(Opcode::EntitySpawn))
        .filter_map(|m| EntitySpawnBody::read_body(&m.body).ok())
        .find(|b| b.actor == actor)
        .unwrap()
        .slot;
    assert!(room.scene_views[0].mirror.knows_child(slot, actor));

    let grants = [Uuid::new_v4(), Uuid::new_v4()];
    let [mut watcher, mut replaced] = grants.map(|grant| {
        let mut scene = tower_aggro::ObserverScene::new(&room).unwrap();
        let mut view = tower_aggro::View::default();
        let mut snapshot = room.spawn_view(None);
        scene.prepare(
            &room.world,
            &room.picks,
            room.data.as_deref(),
            &mut view,
            &mut snapshot,
            false,
        );
        room.ability_wire
            .append_inara_spectator(&view, &mut snapshot);
        view.mirror.observe_child_lifecycle(&snapshot);
        assert!(view.mirror.knows_child(slot, actor));
        let (tx, rx) = mpsc::channel(1024);
        let wire_buffs = room.wire_buff_instances.clone();
        room.observers.insert(
            grant,
            Observer {
                shields: Default::default(),
                wire_buffs,
                view,
                scene: Some(scene),
                exit: None,
                viewer: Uuid::new_v4(),
                address: String::new(),
                stop: watch::channel(false).0,
                live: Some(tx),
                history: Arc::default(),
                notify: Arc::default(),
                expires: Instant::now() + Duration::from_secs(60),
            },
        );
        rx
    });
    room.world.entities.set_hp(index, 1.);
    room.world.command(hero, Command::Attack(treant)).unwrap();
    let lifecycle = |m: Message| {
        let (op, id) = match m.fields() {
            Ok(Fields::ActorDeath { victim, .. }) => (Opcode::ActorDeath, victim),
            Ok(Fields::ActorLifecycle { kind, actor, .. }) => (kind, actor),
            _ => return None,
        };
        (id == actor || id == center).then_some((op, id))
    };
    let mut actions = Vec::new();
    let mut watched = Vec::new();
    let mut replacement = None;
    for _ in 0..145 {
        room.tick();
        let tick = room.world.tick;
        actions.extend(
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .filter_map(lifecycle)
                .map(|(op, id)| (tick, op, id)),
        );
        watched.extend(
            std::iter::from_fn(|| watcher.try_recv().ok())
                .flatten()
                .filter_map(lifecycle)
                .map(|(op, id)| (tick, op, id)),
        );
        if replacement.is_none() && actions.len() == 2 {
            // A replacement under the same grant must not inherit pending
            // deaths even before the scene view is rebuilt.
            let (tx, rx) = mpsc::channel(1024);
            room.observers.get_mut(&grants[1]).unwrap().live = Some(tx);
            replacement = Some(rx);
        }
        if actions.len() == 6 {
            // Check the registration immediately, before another spawn
            // can reuse the released slot later in this match.
            break;
        }
    }
    let start = actions.first().expect("camp death").0;
    assert_eq!(
        actions,
        [
            (start, Opcode::ActorDeath, center),
            (start + 4, Opcode::ActorDeath, actor),
            (start + 80, Opcode::ActorDead, actor),
            (start + 80, Opcode::ActorDead, center),
            (start + 80, Opcode::DestroyEntity, actor),
            (start + 80, Opcode::DestroyEntity, center),
        ]
    );
    assert_eq!(watched, actions);
    assert!(!room.scene_views[0].mirror.knows_child(slot, actor));
    assert!(!room.scene_views[0].knows(treant));
    assert!(
        !room.observers[&grants[0]]
            .view
            .mirror
            .knows_child(slot, actor)
    );
    // An actor-scoped update after 040B must not reach the old registration.
    room.publish_observer_actor(
        treant,
        &[Message::position(wire_id(treant), point.x, point.y)],
    );
    assert!(watcher.try_recv().is_err());
    assert!(!room.observers[&grants[0]].view.knows(treant));
    assert_eq!(
        std::iter::from_fn(|| replaced.try_recv().ok())
            .flatten()
            .filter_map(lifecycle)
            .collect::<Vec<_>>(),
        [(Opcode::ActorDeath, center), (Opcode::ActorDeath, actor)]
    );
    let mut replacement = replacement.unwrap();
    assert!(
        std::iter::from_fn(|| replacement.try_recv().ok())
            .flatten()
            .filter_map(lifecycle)
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn solo_shop_observer_retries_only_a_missing_river_slot_and_rejoins_once() {
    use halcyon_protocol::EntitySpawnBody;
    use scene::rise_shop::{KeeperPhase, declare};
    let (_rooms, _, shared, _rx, _) =
        crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
    let mut room = shared.lock().unwrap();
    room.world.entities[0].bot = true;
    room.seats[0].peers = Default::default();
    room.world.tick = halcyon_sim::map_5v5::RIVER_SHOP_SPAWN_TICK - 1;
    let mut scene = tower_aggro::ObserverScene::new(&room);
    let Some(tower_aggro::ObserverScene::Solo(slots)) = &mut scene else {
        panic!()
    };
    let mut view = tower_aggro::View::default();
    let mut batch = Batch::new();
    declare(
        room.known_queue,
        &room.world,
        slots,
        &mut view,
        &mut batch,
        KeeperPhase::Snapshot,
    );
    let shops = |batch: &[Message]| {
        batch
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
            .filter(|b| matches!(b.template, 329 | 330))
            .map(|b| (b.actor, b.slot))
            .collect::<Vec<_>>()
    };
    assert_eq!(shops(&batch), [(6530, 36), (6531, 37)]);
    for id in 10_000..10_097 {
        assert!(slots.alloc_dynamic(id).is_some());
    }
    let (tx, mut rx) = mpsc::channel(4);
    let grant = Uuid::new_v4();
    let wire_buffs = room.wire_buff_instances.clone();
    room.observers.insert(
        grant,
        Observer {
            shields: Default::default(),
            wire_buffs,
            view,
            scene,
            exit: None,
            viewer: Uuid::new_v4(),
            address: String::new(),
            stop: watch::channel(false).0,
            live: Some(tx),
            history: Arc::default(),
            notify: Arc::default(),
            expires: Instant::now() + Duration::from_secs(60),
        },
    );
    room.world.tick += 1;
    room.tick_observers(&[]);
    assert_eq!(shops(&rx.try_recv().unwrap()), [(6532, 149)]);
    let observer = room.observers.get_mut(&grant).unwrap();
    let Some(tower_aggro::ObserverScene::Solo(slots)) = &mut observer.scene else {
        panic!()
    };
    slots.released(10_000);
    room.world.tick += 1;
    room.tick_observers(&[]);
    assert_eq!(shops(&rx.try_recv().unwrap()), [(6533, 52)]);
    room.world.tick += 1;
    room.tick_observers(&[]);
    assert!(std::iter::from_fn(|| rx.try_recv().ok()).all(|b| shops(&b).is_empty()));

    // Rebuild the view with the same live slot table, as on a player rejoin.
    let observer = room.observers.remove(&grant).unwrap();
    let Some(tower_aggro::ObserverScene::Solo(mut slots)) = observer.scene else {
        panic!()
    };
    slots.retain_living(&room.world.entities);
    let mut fresh = tower_aggro::View::default();
    batch.clear();
    for phase in [KeeperPhase::Snapshot, KeeperPhase::Live] {
        declare(
            room.known_queue,
            &room.world,
            &mut slots,
            &mut fresh,
            &mut batch,
            phase,
        );
    }
    assert_eq!(
        shops(&batch),
        [(6530, 36), (6531, 37), (6532, 149), (6533, 52)]
    );
}

#[tokio::test]
async fn observer_redirect_ends_only_the_witnessed_slide_and_keeps_a_later_launch() {
    use halcyon_sim::ForcedMoveKind;
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "localhost".into(), 1, None);
    let match_id = Uuid::from_u128(0x403042e);
    rooms
        .reserve(Reservation {
            match_id,
            mode: "casual_aral".into(),
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 0, 1, 1, 1],
            talent_levels: vec![],
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(match_id).unwrap();
    let mut r = shared.lock().unwrap();
    r.world.tick = 71;
    let mut early = r.test_spectator(&[0]);
    let mut unknown = r.test_spectator(&[4]);
    let origin = r.world.entities.position(0);
    let destination = Position {
        x: origin.x + 6.,
        ..origin
    };
    let launch = Event::Combat(CombatEvent::ForcedMove {
        actor: 1,
        source: 1,
        kind: ForcedMoveKind::Dash,
        lock: None,
        origin,
        destination,
        speed: 10.,
        height: 0.,
        duration_seconds: 0.6,
    });
    let drain = |rx: &mut mpsc::Receiver<Batch>| {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flatten()
            .filter(|m| {
                matches!(
                    m.known_opcode(),
                    Some(Opcode::AutoMoveTo | Opcode::MoveToCorrection | Opcode::StopActor)
                )
            })
            .collect::<Batch>()
    };
    r.tick_observers(std::slice::from_ref(&launch));
    let motion = drain(&mut early);
    assert_eq!(motion.len(), 1);
    assert!(motion[0].is(Opcode::AutoMoveTo));
    assert!(drain(&mut unknown).is_empty());
    r.world.tick += 2;
    let mut late = r.test_spectator(&[0]);
    let position = Position {
        x: origin.x + 1.,
        ..origin
    };
    let redirect = Event::Combat(CombatEvent::ForcedMoveRedirected { actor: 1, position });
    r.tick_observers(&[redirect.clone(), redirect]);
    assert_eq!(
        drain(&mut early),
        [Message::position(1500, position.x, position.y)]
    );
    assert!(drain(&mut unknown).is_empty());
    assert!(drain(&mut late).is_empty());
    assert!(
        r.observers
            .values()
            .all(|o| !o.view.mirror.in_forced_move(1, r.world.tick))
    );
    r.world.tick += 1;
    r.tick_observers(&[launch]);
    assert_eq!(drain(&mut early), motion);
    assert_eq!(drain(&mut late), motion);
    assert!(drain(&mut unknown).is_empty());
}

#[tokio::test]
async fn bulwark_release_reaches_a_registered_visible_opponent_and_registered_observer() {
    use halcyon_protocol::{BuffDefinition, BuffPrefix, HeroSpawnBody, StopActorBody};
    use halcyon_sim::ForcedMoveInterruption;
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            mode: "casual_aral".into(),
            teams: vec![0, 0, 1, 1, 0, 1],
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut r = shared.lock().unwrap();
    r.world.entities[0].type_id = halcyon_data::EntityTemplate::Lyra.as_raw();
    r.world.entities[2].type_id = halcyon_data::EntityTemplate::Alpha.as_raw();
    let alpha = HeroSpawnBody::new(r.world.entities[2].type_id.into(), 0, 1502, 1, 18).encode();
    let mut caster = messages::spawn(r.world.entities.view(0), &r.picks, None);
    caster.body[745] = 16;
    let mut seats = Vec::new();
    for i in 0..4 {
        let (tx, rx) = mpsc::channel(2);
        r.seats[i].peers[1] = Some(Peer {
            wire_buffs: r.wire_buff_instances.clone(),
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        if i < 3 {
            r.scene_views[i].declarations(std::slice::from_ref(&caster));
        }
        seats.push(rx);
    }
    let mut observers = Vec::new();
    for registered in [true, false] {
        let (tx, rx) = mpsc::channel(2);
        let mut view = tower_aggro::View::default();
        if registered {
            view.declarations(std::slice::from_ref(&caster));
            view.declarations(std::slice::from_ref(&alpha));
        }
        let scene = tower_aggro::ObserverScene::new(&r);
        let wire_buffs = r.wire_buff_instances.clone();
        r.observers.insert(
            Uuid::new_v4(),
            Observer {
                shields: Default::default(),
                wire_buffs,
                view,
                scene,
                exit: None,
                viewer: Uuid::new_v4(),
                address: String::new(),
                stop: watch::channel(false).0,
                live: Some(tx),
                history: Arc::default(),
                notify: Arc::default(),
                expires: Instant::now() + Duration::from_secs(60),
            },
        );
        observers.push(rx);
    }
    let cast = Event::Combat(CombatEvent::Cast {
        projectiles: Vec::new(),
        source: 1,
        slot: halcyon_sim::AbilitySlot::B,
        target: halcyon_sim::CastTarget::SelfCast,
    });
    r.visible[1].insert(1);
    abilities::publish_before_impacts(&mut r, std::slice::from_ref(&cast));
    let expected = seats[2].try_recv().unwrap().into_records();
    assert_eq!(expected[0], Message::ability_target_used(1500, u32::MAX, 2));
    assert!(expected[1].is(crate::Opcode::MoveToCorrection));
    assert!(expected[2].is(crate::Opcode::ApplyBuffCompact));
    assert_eq!(expected.len(), 3);
    assert_eq!(observers[0].try_recv().unwrap(), expected);
    assert!(observers[1].try_recv().is_err());
    assert!(seats.iter_mut().all(|rx| rx.try_recv().is_err()));
    r.visible[1].remove(&1);
    abilities::publish_before_impacts(&mut r, &[cast]);
    assert!(seats[2].try_recv().is_err());
    // The observer retained the caster even when the opponent lost sight.
    assert!(
        observers[0]
            .try_recv()
            .unwrap()
            .iter()
            .any(|m| m.is(Opcode::PlayTargetAbility))
    );
    assert!(observers[1].try_recv().is_err());

    // ARAL 00 #6722. Only observers who know the interrupted hero get
    // its 19, and the older interruption without a reason retains 03FB.
    let position = r.world.entities.position(2);
    let interruption = |reason| {
        Event::Combat(CombatEvent::ForcedMoveInterrupted {
            actor: 3,
            position,
            reason,
        })
    };
    r.world.tick = 61;
    let launch = Event::Combat(CombatEvent::ForcedMove {
        actor: 3,
        source: 3,
        kind: halcyon_sim::ForcedMoveKind::Dash,
        lock: None,
        origin: position,
        destination: Position {
            x: position.x + 6.,
            ..position
        },
        speed: 10.,
        height: 0.,
        duration_seconds: 0.6,
    });
    r.tick_observers(std::slice::from_ref(&launch));
    assert!(
        observers[0]
            .try_recv()
            .unwrap()
            .iter()
            .any(|m| m.is(Opcode::AutoMoveTo))
    );
    assert!(
        !observers[1]
            .try_recv()
            .unwrap_or_default()
            .iter()
            .any(|m| m.is(Opcode::AutoMoveTo))
    );
    assert!(
        r.observers
            .values()
            .any(|o| o.view.mirror.in_forced_move(3, r.world.tick))
    );
    r.world.tick += 1;
    r.tick_observers(&[interruption(ForcedMoveInterruption::BrightBulwark)]);
    assert!(
        r.observers
            .values()
            .all(|o| !o.view.mirror.in_forced_move(3, r.world.tick))
    );
    let stopped = |m: &Message| {
        m.is(Opcode::StopActor)
            && StopActorBody::read_exact_or_padded(&m.body).unwrap().actor == 1502
    };
    for (index, rx) in observers.iter_mut().enumerate() {
        let records = std::iter::from_fn(|| rx.try_recv().ok())
            .flatten()
            .collect::<Batch>();
        assert!(!records.iter().any(stopped));
        let markers = records
            .iter()
            .filter_map(|m| match m.fields().ok()? {
                Fields::BuffApplication(b)
                    if b.prefix.definition == BuffDefinition::DisplacementInterruption.as_raw() =>
                {
                    Some((b.prefix.source, b.prefix.target, b.prefix.duration_bits))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        if index == 0 {
            assert_eq!(
                markers,
                [(1502, 1502, BuffPrefix::truncated_duration_bits(0.5))]
            );
        } else {
            assert!(markers.is_empty());
        }
    }
    r.world.tick += 1;
    r.tick_observers(std::slice::from_ref(&launch));
    assert!(
        observers[0]
            .try_recv()
            .unwrap()
            .iter()
            .any(|m| m.is(Opcode::AutoMoveTo))
    );
    r.world.tick += 1;
    r.tick_observers(&[interruption(ForcedMoveInterruption::Unspecified)]);
    assert!(observers[0].try_recv().unwrap().iter().any(stopped));
    assert!(
        !std::iter::from_fn(|| observers[1].try_recv().ok())
            .flatten()
            .any(|m| stopped(&m))
    );
    assert!(
        r.observers
            .values()
            .all(|o| !o.view.mirror.in_forced_move(3, r.world.tick))
    );

    // ff8a37e1 #9297..9299: the knockback, where it caught the hero, then 19.
    // The 25 knockbacks of heroes that were not dashing send no marker.
    for dashing in [true, false] {
        r.world.tick += 40;
        if dashing {
            r.tick_observers(std::slice::from_ref(&launch));
            r.world.tick += 1;
        }
        for rx in &mut observers {
            while rx.try_recv().is_ok() {}
        }
        let mut events = vec![Event::Combat(CombatEvent::ForcedMove {
            actor: 3,
            source: 1,
            kind: halcyon_sim::ForcedMoveKind::Knockback,
            lock: None,
            origin: position,
            destination: Position {
                x: position.x - 3.,
                ..position
            },
            speed: 20.,
            height: 0.,
            duration_seconds: 0.15,
        })];
        if dashing {
            events.push(interruption(ForcedMoveInterruption::Knockback));
        }
        r.tick_observers(&events);
        let records = std::iter::from_fn(|| observers[0].try_recv().ok())
            .flatten()
            .collect::<Batch>();
        let push = records
            .iter()
            .position(|m| m.is(Opcode::AutoMoveTo))
            .unwrap();
        assert!(!records.iter().any(stopped));
        let located = Message::position(1502, position.x, position.y);
        let marked = |m: &Message| {
            m.is(Opcode::ApplyBuffCompact)
                && matches!(m.fields(), Ok(Fields::BuffApplication(b))
                    if b.prefix.definition == BuffDefinition::DisplacementInterruption.as_raw())
        };
        if dashing {
            assert_eq!(records[push + 1], located);
            // The capture's 043E without its padding, actor and buff instance.
            let mut expected = [
                0, 0, 5, 0xdc, 0, 0, 5, 0xdc, 0x38, 0, 0, 0, 0x13, 0xe2, 0, 0x13,
            ];
            let marker = &records[push + 2];
            assert!(marked(marker));
            const TARGET: std::ops::Range<usize> = 0..4;
            const SOURCE: std::ops::Range<usize> = 4..8;
            const INSTANCE: std::ops::Range<usize> = 10..14;
            for actor in [TARGET, SOURCE] {
                expected[actor].copy_from_slice(&1502_u32.to_be_bytes());
            }
            expected[INSTANCE].copy_from_slice(&marker.body[INSTANCE]);
            assert_eq!(marker.body.as_slice(), expected);
            assert_eq!(records.iter().filter(|m| **m == located).count(), 1);
        }
        assert_eq!(
            records.iter().filter(|m| marked(m)).count(),
            usize::from(dashing)
        );
        assert!(
            !std::iter::from_fn(|| observers[1].try_recv().ok())
                .flatten()
                .any(|m| marked(&m))
        );
    }
}

#[tokio::test]
async fn chill_winds_observers_need_declarations_for_each_referenced_actor() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            mode: halcyon_protocol::ce::KnownQueue::CasualAral.as_str().into(),
            teams: vec![],
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    room.world.entities[0].type_id = halcyon_data::EntityTemplate::Reim.as_raw();
    let mut caster = messages::spawn(room.world.entities.view(0), &room.picks, None);
    caster.body[745] = 16;
    let mut target = messages::spawn(room.world.entities.view(1), &room.picks, None);
    target.body[745] = 19;

    let mut viewers = Vec::new();
    for (ready, declared) in [
        (true, vec![caster.clone(), target.clone()]),
        (true, vec![caster.clone()]),
        (true, vec![target.clone()]),
        (false, vec![caster, target]),
    ] {
        let (tx, rx) = mpsc::channel(4);
        let mut view = tower_aggro::View::default();
        view.declarations(&declared);
        let scene = ready
            .then(|| tower_aggro::ObserverScene::new(&room))
            .flatten();
        let wire_buffs = room.wire_buff_instances.clone();
        room.observers.insert(
            Uuid::new_v4(),
            Observer {
                shields: Default::default(),
                wire_buffs,
                view,
                scene,
                exit: None,
                viewer: Uuid::new_v4(),
                address: String::new(),
                stop: watch::channel(false).0,
                live: Some(tx),
                history: Arc::default(),
                notify: Arc::default(),
                expires: Instant::now() + Duration::from_secs(60),
            },
        );
        viewers.push(rx);
    }

    abilities::publish_before_impacts(
        &mut room,
        &[Event::HeroAbility(HeroAbilityEvent::ChillWinds {
            source: 1,
            position: Position { x: 4., y: 2. },
            heading: Some(1.),
        })],
    );
    let mut frames = vec![crate::replication::SeatTickFrame::default(); room.seats.len()];
    abilities::hero_wire::collect_aral(
        &mut room,
        &[Event::HeroAbility(HeroAbilityEvent::ChillWindsRoot {
            source: 1,
            target: 2,
            instance: 700,
            duration: 1.,
            movement_instance: 701,
        })],
        &mut frames,
    );

    // The release references only the caster, including for the bare observer.
    for index in [0, 1, 3] {
        let release = viewers[index].try_recv().unwrap();
        assert_eq!(release[0], Message::ability_target_used(1500, u32::MAX, 1));
        assert!(release[1].is(crate::Opcode::ApplyBuffCompact));
        assert_eq!(release[2].play_pfx_at_location().unwrap().actor, 1500);
    }
    // The root references both actors.
    for index in [0, 3] {
        let root = viewers[index].try_recv().unwrap();
        let halcyon_protocol::Fields::BuffApplication(buff) = root[0].fields().unwrap() else {
            panic!("expected root application");
        };
        assert_eq!((buff.prefix.source, buff.prefix.target), (1500, 1501));
        assert_eq!(
            buff.prefix.definition,
            halcyon_protocol::BuffDefinition::ReimImmobilize.as_raw()
        );
    }
    assert!(viewers.iter_mut().all(|rx| rx.try_recv().is_err()));
}

#[tokio::test]
async fn delayed_aral_lifecycle_is_timed_and_bound_to_original_world_streams() {
    use crate::modes::aral::death as aral_death;
    use halcyon_sim::Kind;
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 1, 0, 1, 1],
            mode: "casual_aral".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    shared.lock().unwrap().phase(crate::RoomPhase::Running);
    let (_, grant) = rooms.observe(id, Uuid::new_v4()).unwrap();
    let (_, late) = rooms.observe(id, Uuid::new_v4()).unwrap();
    let mut room = shared.lock().unwrap();
    let mut streams = vec![];
    let wire_buffs = room.wire_buff_instances.clone();
    for (i, seat) in room.seats.iter_mut().take(3).enumerate() {
        let (tx, rx) = mpsc::channel(8);
        seat.peers[1] = Some(Peer {
            wire_buffs: wire_buffs.clone(),
            generation: i as u64 + 1,
            tx,
            stalled: watch::channel(false).0,
        });
        streams.push(rx);
    }
    let (observer, mut watched) = mpsc::channel(8);
    room.observers.get_mut(&grant).unwrap().live = Some(observer);
    for _ in 0..15 * halcyon_sim::TICK_HZ {
        room.world.step();
    }
    let minion = room
        .world
        .entities
        .iter_views()
        .find(|e| e.kind == Kind::Minion && e.team == 0)
        .unwrap()
        .id;
    let tower = room
        .world
        .entities
        .iter_views()
        .find(|e| e.kind == Kind::Tower)
        .unwrap()
        .id;
    room.visible[0].extend([1, 2, minion, tower]);
    room.world.entities.set_hp(1, 0.);
    room.world.entities.retain(|e| e.id != minion);
    let events = [
        Event::Lifecycle(LifecycleEvent::Death { id: 2, killer: 1 }),
        Event::Lifecycle(LifecycleEvent::Death {
            id: minion,
            killer: 1,
        }),
        Event::Lifecycle(LifecycleEvent::Death {
            id: tower,
            killer: 1,
        }),
    ];
    aral_death::schedule(&mut room, &events);
    room.tick_observers(&events);
    room.replicate(&events);
    let field = |m: &Message| u32::from_be_bytes(m.body[..4].try_into().unwrap());
    let deaths = |b: &[Message]| {
        b.iter()
            .filter(|m| m.is(crate::Opcode::ActorDeath))
            .map(field)
            .collect::<Vec<_>>()
    };
    assert!(deaths(&watched.try_recv().unwrap()).contains(&u32::from(wire_id(minion))));
    assert!(deaths(&streams[0].try_recv().unwrap().into_records()).contains(&1501));
    for stream in &mut streams {
        while stream.try_recv().is_ok() {}
    }
    assert_eq!(room.dead_actors.len(), 2);
    let (late_observer, mut unwatched) = mpsc::channel(8);
    room.observers.get_mut(&late).unwrap().live = Some(late_observer);
    let (replacement, mut reconnected) = mpsc::channel(8);
    room.seats[1].peers[1] = Some(Peer {
        wire_buffs: room.wire_buff_instances.clone(),
        generation: 90,
        tx: replacement,
        stalled: watch::channel(false).0,
    });
    let now = room.world.tick;
    aral_death::flush(&mut room, now + 35);
    assert!(streams[0].try_recv().is_err());
    aral_death::flush(&mut room, now + 36);
    let check = |m: &[Message], expected: &[u16], actor: u32| {
        assert_eq!(m.iter().map(|p| p.opcode).collect::<Vec<_>>(), expected);
        assert!(m.iter().all(|p| field(p) == actor && p.body[4..] == [0; 2]));
    };
    check(
        &watched.try_recv().unwrap(),
        &[crate::wire_opcode::ActorDead],
        1501,
    );
    check(
        &streams[0].try_recv().unwrap().into_records(),
        &[crate::wire_opcode::ActorDead],
        1501,
    );
    room.observers.remove(&grant);
    aral_death::flush(&mut room, now + 75);
    assert!(streams[0].try_recv().is_err());
    aral_death::flush(&mut room, now + 76);
    check(
        &streams[0].try_recv().unwrap().into_records(),
        &[
            crate::wire_opcode::ActorDead,
            crate::wire_opcode::DestroyEntity,
        ],
        u32::from(wire_id(minion)),
    );
    assert!(room.dead_actors.is_empty());
    assert!(watched.try_recv().is_err());
    assert!(unwatched.try_recv().is_err());
    assert!(reconnected.try_recv().is_err());
    assert!(streams[2].try_recv().is_err());
}

#[tokio::test]
async fn revoked_observer_receives_no_further_native_abilities() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![Uuid::new_v4()],
            teams: vec![0],
            mode: "solo".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    shared.lock().unwrap().phase(crate::RoomPhase::Running);
    let (_, grant) = rooms.observe(id, Uuid::new_v4()).unwrap();
    let (tx, mut rx) = mpsc::channel(4);
    let cast = Event::Combat(CombatEvent::Cast {
        projectiles: Vec::new(),
        source: 2,
        slot: halcyon_sim::AbilitySlot::B,
        target: halcyon_sim::CastTarget::Point(halcyon_sim::Position { x: 2., y: 3. }),
    });
    {
        let mut room = shared.lock().unwrap();
        room.observers.get_mut(&grant).unwrap().live = Some(tx);
        room.world.entities[1].type_id = 273;
        abilities::publish(&mut room, std::slice::from_ref(&cast));
    }
    assert_eq!(
        rx.try_recv().unwrap(),
        [Message::ability_point_used(1501, [2., 0., 3.], 3)]
    );
    // Drain any companion cast effects published before revocation.
    while rx.try_recv().is_ok() {}
    rooms.revoke_observer(id, grant).unwrap();
    abilities::publish(&mut shared.lock().unwrap(), &[cast]);
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn aral_respawn_timer_respects_known_actors_and_authorized_observers() {
    use crate::{Peer, Rooms};
    use halcyon_sim::{Command, Position};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};

    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let match_id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![],
            mode: "casual_aral".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(match_id).unwrap();
    shared.lock().unwrap().phase(crate::RoomPhase::Running);
    let (_, grant) = rooms.observe(match_id, Uuid::new_v4()).unwrap();
    let mut room = shared.lock().unwrap();
    let (view, mut observer) = mpsc::channel(8);
    room.observers.get_mut(&grant).unwrap().live = Some(view);
    let mut streams = Vec::new();
    let wire_buffs = room.wire_buff_instances.clone();
    for (i, seat) in room.seats.iter_mut().take(2).enumerate() {
        let (tx, rx) = mpsc::channel(8);
        seat.peers[1] = Some(Peer {
            wire_buffs: wire_buffs.clone(),
            generation: i as u64 + 1,
            tx,
            stalled: watch::channel(false).0,
        });
        streams.push(rx);
    }
    room.world
        .entities
        .set_position(0, Position { x: 0., y: 0. });
    room.world
        .entities
        .set_position(1, Position { x: 3., y: 0. });
    room.world.entities.set_hp(1, 0.1);
    room.world.command(1, Command::Attack(2)).unwrap();
    let events = (0..40)
        .find_map(|_| {
            let events = room.world.step();
            events
                .iter()
                .any(|event| matches!(event, Event::Lifecycle(LifecycleEvent::Death { id: 2, .. })))
                .then_some(events)
        })
        .expect("hero dies from an authoritative attack");
    let seconds = room.world.respawn_seconds(2).unwrap();
    let expected = Message::actor_respawn_timer(1501, seconds);

    // The victim's side knows its own hero but the killer is now outside its fog.
    // The killer's side had visibility of both references when the victim fell.
    room.world.clear_attack_reveal(1);
    room.visible[0].extend([1, 2]);
    room.visible[1].insert(2);
    // Match the production tick. The frame builder can also publish
    // supplemental hero effects to the observer in this tick.
    room.tick_observers(&events);
    room.replicate(&events);
    let visible_enemy = streams[0].try_recv().unwrap().into_records();
    let death_index = visible_enemy
        .iter()
        .position(|m| m.is(crate::Opcode::ActorDeath))
        .unwrap();
    let timer_index = visible_enemy.iter().position(|m| m == &expected).unwrap();
    assert!(death_index < timer_index);
    assert_eq!(visible_enemy.iter().filter(|m| **m == expected).count(), 1);
    let friendly = streams[1].try_recv().unwrap().into_records();
    let friendly_death_index = friendly
        .iter()
        .position(|m| m.is(crate::Opcode::ActorDeath))
        .expect("victim team receives ActorDeath even when killer is in fog");
    let friendly_timer_index = friendly.iter().position(|m| m == &expected).unwrap();
    assert!(friendly_death_index < friendly_timer_index);
    assert_eq!(friendly.iter().filter(|m| **m == expected).count(), 1);

    let observed = std::iter::from_fn(|| observer.try_recv().ok())
        .flat_map(|batch| batch.into_iter())
        .filter(|m| *m == expected)
        .count();
    assert_eq!(observed, 1);
    room.replicate(&[]);
    assert!(streams[0].try_recv().is_err());

    // A team never told about this death gets no timer for the enemy.
    room.visible[0].remove(&2);
    room.replicate(&events);
    while let Ok(batch) = streams[0].try_recv() {
        assert!(
            batch
                .into_records()
                .iter()
                .all(|m| !m.is(crate::Opcode::ActorRespawnTimer))
        );
    }

    // Use the native, confirmed gameplay stream for the relocation presentation.
    for (i, seat) in room.seats.iter_mut().take(2).enumerate() {
        seat.peers[0] = seat.peers[1].take();
        seat.world_actor_written = true;
        let actor = 1500 + i as u32;
        seat.preamble.observe(
            &Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
            actor,
        );
        let mut request = [0; 6];
        request[..4].copy_from_slice(&actor.to_be_bytes());
        request[4] = 1;
        seat.preamble.observe(
            &Message::known(crate::Opcode::ConfirmSceneOwner, request),
            actor,
        );
        seat.preamble.observe(
            &Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
            actor,
        );
    }
    // Advance the same dead hero through its normal countdown.
    let declaration = {
        let mut b = vec![0; 750];
        b[8..12].copy_from_slice(&1501u32.to_be_bytes());
        b[745] = 17;
        Message::known(crate::Opcode::HeroSpawn, b)
    };
    for view in &mut room.scene_views[..2] {
        view.declarations(std::slice::from_ref(&declaration));
    }
    let scene = tower_aggro::ObserverScene::new(&room);
    let o = room.observers.get_mut(&grant).unwrap();
    o.scene = scene;
    o.view.declarations(std::slice::from_ref(&declaration));
    for stream in &mut streams {
        while stream.try_recv().is_ok() {}
    }
    let mut teleported = None;
    while room.world.entities.hp(1) <= 0. {
        let events = room.world.step();
        if let Some(Event::Lifecycle(LifecycleEvent::RespawnApproach { home, .. })) =
            events.iter().find(|e| {
                matches!(
                    e,
                    Event::Lifecycle(LifecycleEvent::RespawnApproach { id: 2, .. })
                )
            })
        {
            assert!(teleported.replace(room.world.tick).is_none());
            assert_eq!(room.world.entities.hp(1), 0.);
            assert_ne!(room.world.entities.position(1), *home);
            let expected = vec![
                Message::actor_relocation(1501, [home.x, 1.5, home.y], 1),
                Message::position(1501, home.x, home.y),
            ];
            crate::modes::aral::death::publish_approaches(&mut room, &events);
            assert_eq!(streams[1].try_recv().unwrap().into_records(), expected);
            assert!(streams[0].try_recv().is_err());
            assert_eq!(observer.try_recv().unwrap(), expected);
            room.scene_views[1] = Default::default();

            // A declaration alone was insufficient in fog. A seat with an
            // outstanding death sees this fixed pad without gaining sight.
            let tick = room.world.tick;
            let mirror = &mut room.scene_views[0].mirror;
            mirror.observe_flush(&[Message::actor_death(1501, 1500)], tick);
            let visibility = mirror.get(2).unwrap().visible;
            assert!(!room.world.sees_position(0, *home));
            crate::modes::aral::death::publish_approaches(&mut room, &events);
            assert_eq!(streams[0].try_recv().unwrap().into_records(), expected);
            assert!(streams[1].try_recv().is_err());
            let mirror = &room.scene_views[0].mirror;
            assert!(mirror.can_emit_respawn(2));
            let actor = mirror.get(2).unwrap();
            assert_eq!(actor.visible, visibility);
            assert_eq!(actor.last_known_pos, *home);
            assert_eq!(actor.last_known_hp, 0.);

            // Existing current-sight behavior after a fresh declaration.
            room.scene_views[0].declarations(std::slice::from_ref(&declaration));
            assert!(!room.scene_views[0].mirror.can_emit_respawn(2));
            room.world.entities.set_position(0, *home);
            crate::modes::aral::death::publish_approaches(&mut room, &events);
            assert_eq!(streams[0].try_recv().unwrap().into_records(), expected);
            assert!(streams[1].try_recv().is_err());
        }
        if events
            .iter()
            .any(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Respawn { id: 2, .. })))
        {
            assert_eq!(teleported.unwrap() + 6, room.world.tick);
        }
    }
    assert!(teleported.is_some());
}

#[tokio::test]
async fn observer_respawn_and_purchase_emit_one_grant_and_actual_currency() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![Uuid::new_v4()],
            teams: vec![0],
            mode: "5v5".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    shared.lock().unwrap().phase(crate::RoomPhase::Running);
    let (_, grant) = rooms.observe(id, Uuid::new_v4()).unwrap();
    let (tx, mut rx) = mpsc::channel(1);
    {
        let mut r = shared.lock().unwrap();
        r.world.tick = 1;
        r.observers.get_mut(&grant).unwrap().live = Some(tx);
        r.world.entities.set_gold(1, 300);
        let receipt = r
            .world
            .purchase(2, halcyon_sim::BasicItem::WeaponBlade)
            .unwrap();
        r.tick_observers(&[
            Event::Lifecycle(LifecycleEvent::Spawn { id: 2 }),
            Event::Item(ItemEvent::Purchase(receipt.clone())),
            Event::Progression(ProgressionEvent::GoldAward {
                id: 2,
                amount: 17,
                reward: halcyon_sim::RewardSource::Bounty,
            }),
        ]);
        let batch = rx.try_recv().unwrap();
        assert_eq!(
            batch.iter().map(|m| m.opcode).collect::<Vec<_>>(),
            [
                crate::wire_opcode::HeroSpawn,
                crate::wire_opcode::ModifyActorResource,
                crate::wire_opcode::ModifyActorResource
            ]
        );
        let spawn =
            halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&batch[0].body).unwrap();
        assert_eq!(spawn.item_count, 1);
        assert_eq!(spawn.item_handles[0], receipt.granted.instance);
        for (message, delta) in batch[1..].iter().zip([-300., 17.]) {
            assert!(
                matches!(message.fields().unwrap(),Fields::EntityStat{stat:6,value,..} if value==delta)
            );
        }
    }
    rooms.revoke_observer(id, grant).unwrap();
    assert!(rx.recv().await.is_none());
}

#[test]
fn spectator_history_buffer_is_bounded_by_frames_and_bytes() {
    let mut history = SpectatorHistory::default();
    for tick in 0..((MAX_SPECTATOR_HISTORY_FRAMES as u64) + 150) {
        history.push(
            tick,
            tick as f32 / halcyon_sim::TICK_HZ as f32,
            vec![Message::position(1500, tick as f32, 0.0)],
        );
    }
    assert_eq!(history.frames.len(), MAX_SPECTATOR_HISTORY_FRAMES);
    assert_eq!(history.frames.front().unwrap().tick, 150);
    assert_eq!(
        history.frames.back().unwrap().tick,
        (MAX_SPECTATOR_HISTORY_FRAMES as u64) + 149
    );
    assert!(history.total_bytes <= MAX_SPECTATOR_HISTORY_BYTES);

    let mut byte_capped = SpectatorHistory::default();
    let big_body = vec![0xabu8; 1024 * 1024];
    for tick in 0..16u64 {
        byte_capped.push(
            tick,
            tick as f32 / 20.0,
            vec![Message::known(Opcode::HeroSpawn, big_body.clone())],
        );
    }
    assert!(byte_capped.total_bytes <= MAX_SPECTATOR_HISTORY_BYTES);
    assert!(byte_capped.frames.len() <= 8);
}

impl Rooms {
    /// Wait for the live opening to reach the socket before inspecting its wire history.
    pub(in crate::transport) async fn attach_test_spectator(
        &self,
        id: Uuid,
    ) -> (TcpStream, Arc<Mutex<SpectatorHistory>>) {
        let (grant, socket, cipher) = connect_spectator(self, id).await;
        let (mut rd, wr) = socket.into_split();
        assert!(matches!(
            read_next(&mut rd, &cipher).await.known_opcode(),
            Some(Opcode::DraftRosterFull | Opcode::DraftRosterAral)
        ));
        let room = self.room(id).unwrap();
        let history = room.lock().unwrap().observers[&grant].history.clone();
        (rd.reunite(wr).unwrap(), history)
    }
}

async fn connect_spectator(rooms: &Rooms, id: Uuid) -> (Uuid, TcpStream, MatchCipher) {
    use halcyon_protocol::{ACK_FRAME, hello_with_port};
    use tokio::io::AsyncReadExt;
    let (addr, grant) = rooms.observe(id, Uuid::new_v4()).unwrap();
    let mut sock = TcpStream::connect(&addr).await.unwrap();
    let port = sock.peer_addr().unwrap().port();
    sock.write_all(&hello_with_port("127.0.0.1", port).unwrap())
        .await
        .unwrap();
    let mut ack = [0; 5];
    sock.read_exact(&mut ack).await.unwrap();
    assert_eq!(ack, ACK_FRAME);
    let cipher = MatchCipher::new(&id.to_string());
    let mut uuid_body = [0u8; 70];
    let grant_str = grant.to_string();
    uuid_body[..grant_str.len()].copy_from_slice(grant_str.as_bytes());
    sock.write_all(
        &cipher
            .encode(&Message::known(Opcode::RegisterPlayerUuid, uuid_body))
            .unwrap(),
    )
    .await
    .unwrap();
    (grant, sock, cipher)
}

async fn read_next(rd: &mut tokio::net::tcp::OwnedReadHalf, cipher: &MatchCipher) -> Message {
    use tokio::io::AsyncReadExt;
    let size = timeout(Duration::from_secs(2), rd.read_u16())
        .await
        .unwrap()
        .unwrap();
    let mut buf = vec![0u8; usize::from(size)];
    rd.read_exact(&mut buf).await.unwrap();
    cipher.decode(&buf).unwrap()
}

/// Reads up to the next world clock. Returns the `(barrier, max_barrier)` pair
/// of each `0x03F3` for `actor`, then its Barrier `0x041D` rows.
async fn read_barriers(
    rd: &mut tokio::net::tcp::OwnedReadHalf,
    cipher: &MatchCipher,
    actor: u32,
) -> (Vec<(f32, f32)>, Vec<(u8, f32, [u8; 2])>) {
    use halcyon_protocol::{ActorResource, HeroSpawnBody, ResourceChange};
    let actor = u32::from(wire_id(actor));
    let mut declared = Vec::new();
    let mut changes = Vec::new();
    loop {
        let message = read_next(rd, cipher).await;
        if message.is(Opcode::SyncWorldClock) {
            return (declared, changes);
        }
        if message.is(Opcode::HeroSpawn) {
            let spawn = HeroSpawnBody::read_unpadded_or_padded(&message.body).unwrap();
            if spawn.actor == actor {
                declared.push((spawn.barrier, spawn.max_barrier));
            }
        } else if let Some(change) = ResourceChange::read(&message)
            && change.actor == actor
            && change.resource() == ActorResource::Barrier
        {
            changes.push((change.set_mode, change.value, change.flags));
        }
    }
}

#[tokio::test]
async fn bare_rise_spectator_receives_the_ranged_attack_play_and_projectile() {
    use halcyon_protocol::{PlayTargetAbilityBody, ProjectileAction};
    use halcyon_sim::{Command, TICK_HZ};

    let (_rooms, _, shared, _player, _) = crate::protocol_invariants_tests::confirm_solo_room(
        "5v5_bots_solo",
        Some(["Skye", "Idris", "Baron", "Ringo", "Ardan", "Gwen"]),
        None,
    );
    let mut room = shared.lock().unwrap();
    room.world.tick = 30 * TICK_HZ;
    let (source, target) = room.setup_skye_duel(5);
    let (mut rx, opening) = room.test_spectator_with(&[0, 5], false);
    let mut view = tower_aggro::View::default();
    view.declarations(&opening);
    let a = view.slot(source).unwrap();
    let b = view.slot(target).unwrap();
    room.world.command(source, Command::Attack(target)).unwrap();
    let mut actions = Vec::new();
    for _ in 0..TICK_HZ {
        room.tick_capturing_events();
        for message in std::iter::from_fn(|| rx.try_recv().ok()).flatten() {
            if message.is(Opcode::PlayTargetAbility) {
                let play = PlayTargetAbilityBody::read_exact_or_padded(&message.body).unwrap();
                if (play.actor, play.target) == (wire_id(source).into(), wire_id(target).into()) {
                    actions.push(Opcode::PlayTargetAbility);
                }
            } else if let Ok(Fields::Projectile(ProjectileAction::FireTracked(fire))) =
                message.fields()
                && fire.slots == [a, a, b]
            {
                actions.push(Opcode::FireProjectile);
            }
        }
        if actions.last() == Some(&Opcode::FireProjectile) {
            break;
        }
    }
    assert_eq!(actions, [Opcode::PlayTargetAbility, Opcode::FireProjectile]);
}

fn walking_rise_spectator(room: &mut Room) -> (u32, mpsc::Receiver<Batch>) {
    use halcyon_protocol::MoveToBody;
    use halcyon_sim::{Command, TICK_HZ};
    room.world.tick = 30 * TICK_HZ;
    let hero = room.world.entities[0].id;
    let mut rx = room.test_spectator(&[0]);
    let slot = room
        .observers
        .values()
        .next()
        .unwrap()
        .view
        .slot(hero)
        .unwrap();
    room.world
        .command(hero, Command::MoveTo(Position { x: 0., y: 0. }))
        .unwrap();
    let events = room.world.step();
    room.tick_observers(&events);
    assert!(
        rx.try_recv()
            .unwrap()
            .iter()
            .any(|m| m.is(Opcode::MoveTo)
                && MoveToBody::read_body(&m.body).unwrap().selector == slot)
    );
    (hero, rx)
}

fn observer_stops(rx: &mut mpsc::Receiver<Batch>, hero: u32) -> usize {
    std::iter::from_fn(|| rx.try_recv().ok())
        .flatten()
        .filter(|m| {
            m.is(Opcode::StopActor)
                && halcyon_protocol::StopActorBody::read_exact_or_padded(&m.body)
                    .unwrap()
                    .actor
                    == u32::from(wire_id(hero))
        })
        .count()
}

#[tokio::test]
async fn rise_spectator_never_stops_a_pre_death_walk_after_idle_respawn() {
    let (_rooms, _, shared, _player, _) =
        crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
    let mut room = shared.lock().unwrap();
    let (hero, mut rx) = walking_rise_spectator(&mut room);
    let death = room.world.apply_true_damage(hero, 100_000.);
    assert!(
        death.iter().any(
            |e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == hero)
        )
    );
    room.tick_observers(&death);
    let respawn = room.world.tick + 1;
    room.world.entities.set_respawn(0, respawn);
    for _ in 0..4 {
        let events = room.world.step();
        room.tick_observers(&events);
        assert!(room.world.entities.hp(0) > 0.);
        assert!(
            room.world
                .entities
                .movement_step(0, room.world.tick)
                .is_none()
        );
    }
    assert_eq!(observer_stops(&mut rx, hero), 0);
}

#[tokio::test]
async fn rise_spectator_stops_a_walk_only_once_during_recall() {
    let (_rooms, _, shared, _player, _) =
        crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
    let mut room = shared.lock().unwrap();
    let (hero, mut rx) = walking_rise_spectator(&mut room);
    room.world
        .command(hero, halcyon_sim::Command::Recall)
        .unwrap();
    let events = room.world.step();
    assert!(events.iter().any(
        |e| matches!(e, Event::Lifecycle(LifecycleEvent::RecallStarted { id, .. }) if *id == hero)
    ));
    room.tick_observers(&events);
    assert_eq!(observer_stops(&mut rx, hero), 1);
    for _ in 0..3 {
        let events = room.world.step();
        room.tick_observers(&events);
    }
    assert_eq!(observer_stops(&mut rx, hero), 0);
}

#[tokio::test]
async fn native_rise_spectator_keeps_a_registered_tower_through_pursuit_and_arrival() {
    use halcyon_protocol::{MoveAndFaceBody, ServerMoveBody};
    use halcyon_sim::{Command, Kind, TICK_HZ};
    let (rooms, id, shared, _player, _) = crate::protocol_invariants_tests::confirm_solo_room(
        "5v5_bots_solo",
        Some(["Ardan", "Idris", "Baron", "Ringo", "Skye", "Gwen"]),
        None,
    );
    let (hero, tower) = {
        let mut room = shared.lock().unwrap();
        room.tutorial_paused = true;
        room.world.tick = 30 * TICK_HZ;
        let actors = &mut room.world.entities;
        let index = actors
            .iter()
            .position(|e| e.kind == Kind::Tower && e.team == 1)
            .unwrap();
        actors.set_position(0, Position { x: 0., y: 0. });
        actors.set_position(index, Position { x: 4., y: 0. });
        (actors[0].id, actors[index].id)
    };
    let (grant, socket, cipher) = connect_spectator(&rooms, id).await;
    let (mut rd, _wr) = socket.into_split();
    assert!(
        read_next(&mut rd, &cipher)
            .await
            .is(Opcode::DraftRosterFull)
    );
    let mut room = shared.lock().unwrap();
    let observer = &room.observers[&grant];
    assert!(observer.scene.is_some() && observer.view.knows(tower));
    let slot = observer.view.slot(hero).unwrap();
    let history = observer.history.clone();
    room.world.command(hero, Command::Attack(tower)).unwrap();
    let mut pursued = false;
    let mut faced = false;
    for _ in 0..TICK_HZ {
        let events = room.world.step();
        assert_eq!(room.world.entities.attack_target(0), Some(tower));
        room.tick_observers(&events);
        assert!(room.observers[&grant].view.knows(tower));
        let history = history.lock().unwrap();
        for m in &history.frames.back().unwrap().batch {
            if m.is(Opcode::MoveToServerAuthoritative) {
                pursued |= ServerMoveBody::read_body(&m.body).unwrap().selector == slot;
            } else if m.is(Opcode::MoveAndFace) {
                let face = MoveAndFaceBody::read_exact_or_padded(&m.body).unwrap();
                faced |=
                    (face.actor, face.reference) == (wire_id(hero).into(), wire_id(tower).into());
            }
        }
        if faced {
            break;
        }
    }
    assert!(pursued, "no targeted route to the tower");
    assert!(
        faced,
        "no facing update at {:?}, step {:?}",
        room.world.entities.position(0),
        room.world.entities.movement_step(0, room.world.tick)
    );
}

#[tokio::test]
async fn rise_observers_restore_ground_height_on_the_first_stop_after_respawn() {
    use halcyon_protocol::{ActorRespawnBody, HeroSpawnBody, MoveToBody, StopActorBody};
    use halcyon_sim::{Command, TICK_HZ};

    let (rooms, id, shared, _player, _) =
        crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
    let mut connections = Vec::new();
    for native in [true, false] {
        {
            let mut room = shared.lock().unwrap();
            room.tutorial_paused = true;
            room.seats[0].control_world = native;
        }
        let (grant, socket, cipher) = connect_spectator(&rooms, id).await;
        let (mut rd, wr) = socket.into_split();
        assert!(
            read_next(&mut rd, &cipher)
                .await
                .is(Opcode::DraftRosterFull)
        );
        assert_eq!(
            shared.lock().unwrap().observers[&grant].scene.is_some(),
            native
        );
        connections.push((rd, wr, cipher));
    }
    let actor = {
        let mut room = shared.lock().unwrap();
        let hero = room.world.entities[0].id;
        room.world.tick = 30 * TICK_HZ;
        let respawn = room.world.tick + 1;
        room.world.entities.set_hp(0, 0.);
        room.world.entities.set_respawn(0, respawn);
        let events = room.world.step();
        room.tick_observers(&events);
        for (order, ticks) in [
            (Command::MoveTo(Position { x: 0., y: 0. }), 6),
            (Command::Stop, 3),
        ] {
            room.world.command(hero, order).unwrap();
            for _ in 0..ticks {
                let events = room.world.step();
                room.tick_observers(&events);
            }
        }
        let tick = room.world.tick;
        room.publish_observers(&[messages::world_clock(tick)]);
        u32::from(wire_id(hero))
    };
    for (mut rd, _wr, cipher) in connections {
        let mut slot = None;
        let mut heights = Vec::new();
        let mut walked = false;
        loop {
            let message = read_next(&mut rd, &cipher).await;
            let body = &message.body;
            match message.known_opcode() {
                Some(Opcode::HeroSpawn) => {
                    let spawn = HeroSpawnBody::read_unpadded_or_padded(body).unwrap();
                    if spawn.actor == actor {
                        slot = Some(spawn.slot);
                    }
                }
                Some(Opcode::ActorRespawn) => {
                    let spawn = ActorRespawnBody::read_padded_zero(body).unwrap();
                    if spawn.actor == actor {
                        heights.push(spawn.position[1].to_bits());
                    }
                }
                Some(Opcode::MoveTo) => {
                    walked |= Some(MoveToBody::read_body(body).unwrap().selector) == slot;
                }
                Some(Opcode::StopActor) => {
                    let stop = StopActorBody::read_exact_or_padded(body).unwrap();
                    if stop.actor == actor {
                        assert!(walked, "stop without a walk on slot {slot:?}");
                        heights.push(stop.values[1].to_bits());
                    }
                }
                Some(Opcode::SyncWorldClock) => break,
                _ => {}
            }
        }
        assert_eq!(heights, [0, HeroSpawnBody::GROUND_HEIGHT_BITS]);
    }
}

#[tokio::test]
async fn rise_observer_without_a_scene_starts_at_the_sent_barrier() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![Uuid::new_v4()],
            teams: vec![0],
            mode: "5v5_pvp_casual".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let actor = {
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        room.tutorial_paused = true;
        room.seats[0].locked = true;
        room.world.entities.set_shield_state(
            0,
            halcyon_sim::ActorShieldState {
                barrier: 50.,
                ..Default::default()
            },
        );
        room.world.entities[0].id
    };
    let (grant, socket, cipher) = connect_spectator(&rooms, id).await;
    let (mut rd, _wr) = socket.into_split();
    assert!(
        read_next(&mut rd, &cipher)
            .await
            .is(Opcode::DraftRosterFull)
    );
    {
        let mut room = shared.lock().unwrap();
        assert!(room.observers[&grant].scene.is_none());
        room.world.tick += 1;
        room.tick_observers(&[]);
        let tick = room.world.tick;
        room.publish_observers(&[messages::world_clock(tick)]);
    }
    let (declared, barriers) = read_barriers(&mut rd, &cipher, actor).await;
    assert_eq!(declared, [(50., 50.)]);
    assert_eq!(barriers, []);
}

#[tokio::test]
async fn first_observer_gets_only_the_treant_increase_over_the_opening_barrier() {
    use halcyon_sim::{
        ActorShieldState, ObjectiveEvent,
        map_5v5::{TreantBarrier, TreantRewardChange},
    };

    let (rooms, id, shared, _player, _) =
        crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
    let shield = |barrier| ActorShieldState {
        barrier,
        ..Default::default()
    };
    let actor = {
        let mut room = shared.lock().unwrap();
        room.tutorial_paused = true;
        room.world.entities.set_shield_state(0, shield(50.));
        room.world.entities[0].id
    };
    let (_, socket, cipher) = connect_spectator(&rooms, id).await;
    let (mut rd, _wr) = socket.into_split();
    assert!(
        read_next(&mut rd, &cipher)
            .await
            .is(Opcode::DraftRosterFull)
    );
    {
        let mut room = shared.lock().unwrap();
        room.world.tick += 1;
        let shields = shield(100.);
        room.world.entities.set_shield_state(0, shields);
        room.tick_observers(&[ObjectiveEvent::TreantReward {
            actor,
            source: 7709,
            change: TreantRewardChange::Granted {
                recovery: 410,
                barrier: Some(TreantBarrier {
                    instance: 411,
                    shields,
                }),
            },
        }
        .into()]);
        let tick = room.world.tick;
        room.publish_observers(&[messages::world_clock(tick)]);
    }
    let (declared, barriers) = read_barriers(&mut rd, &cipher, actor).await;
    assert_eq!(declared, [(50., 50.)]);
    assert_eq!(barriers, [(0, 50., [1, 0])]);
}

#[tokio::test]
async fn observers_follow_a_barrier_through_signed_changes_until_death() {
    use halcyon_sim::ActorShieldState;

    let (rooms, id, shared, _player, _) =
        crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
    let shield = |barrier| ActorShieldState {
        barrier,
        ..Default::default()
    };
    let actor = {
        let mut room = shared.lock().unwrap();
        room.tutorial_paused = true;
        room.world.entities.set_shield_state(0, shield(50.));
        room.world.entities[0].id
    };
    let (_, socket, cipher) = connect_spectator(&rooms, id).await;
    let (mut rd, _wr) = socket.into_split();
    assert!(
        read_next(&mut rd, &cipher)
            .await
            .is(Opcode::DraftRosterFull)
    );
    {
        let mut room = shared.lock().unwrap();
        // The last barrier falls with its owner. The client clears it there.
        for (barrier, alive) in [
            (120., true),
            (80., true),
            (0., true),
            (30., true),
            (30., false),
        ] {
            room.world.tick += 1;
            room.world.entities.set_shield_state(0, shield(barrier));
            if !alive {
                room.world.entities.set_hp(0, 0.);
            }
            room.tick_observers(&[]);
        }
        let tick = room.world.tick;
        room.publish_observers(&[messages::world_clock(tick)]);
    }
    let (declared, barriers) = read_barriers(&mut rd, &cipher, actor).await;
    assert_eq!(declared, [(50., 50.)]);
    assert_eq!(
        barriers,
        [
            (0, 70., [1, 0]),
            (0, -40., [1, 0]),
            (0, -80., [1, 0]),
            (0, 30., [1, 0]),
        ]
    );
}

#[tokio::test]
async fn late_spectator_restores_malene_and_barons_mortar_without_ability_overrides() {
    use crate::protocol_invariants_tests::{confirm_solo_room, run_match};
    use halcyon_protocol::{BuffDefinition as Def, BuffExtras, BuffPrefix};
    use halcyon_sim::{AbilitySlot, CastTarget, Command, TICK_HZ};

    fn grant(batch: &[Message], target: u32, def: Def) -> (BuffPrefix, Option<BuffExtras>) {
        let grants: Vec<_> = batch
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == target && b.prefix.definition == def.as_raw() =>
                {
                    Some((b.prefix, b.extras))
                }
                _ => None,
            })
            .collect();
        assert_eq!(grants.len(), 1, "{def:?}: {grants:?}");
        grants[0]
    }

    let (rooms, id, shared, mut rx, _) = confirm_solo_room(
        "5v5_bots_solo",
        Some(["Malene", "Baron", "Gwen", "Idris", "Ardan", "Ringo"]),
        None,
    );
    let (form, attack, mortar) = {
        let mut room = shared.lock().unwrap();
        let room = &mut *room;
        room.world.tick = 30 * TICK_HZ;
        let [malene, baron, victim] = [0, 1, 5].map(|i| room.world.entities[i].id);
        room.world.entities.set_ability_ranks(0, [1; 3]);
        room.world
            .command(
                malene,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        let mut batch = run_match(room, &mut rx, TICK_HZ);
        // A mortar hit supplies the accepted slow fraction separately from its sim slot.
        let frames = abilities::hero_wire::collect_tick_frames(
            &room.world,
            &mut room.ability_wire,
            &room.seats,
            &room.scene_views,
            &[HeroAbilityEvent::BaronMortarSlow {
                source: baron,
                target: victim,
                instance: 70,
                seconds: 2.2,
                amount: 0.22,
            }
            .into()],
        );
        for (_, messages) in frames.impact_and_cleanup {
            batch.extend(messages);
        }
        room.tutorial_paused = true;
        let live = room
            .wire_buff_instances
            .reserve(&batch)
            .rewritten(&batch)
            .unwrap();
        assert!(live.iter().any(|m| m.is(Opcode::OverrideAbility)));
        let actor = u32::from(wire_id(malene));
        (
            grant(&live, actor, Def::MaleneDarkForm),
            grant(&live, actor, Def::MaleneDarkEmpAttack),
            grant(&live, u32::from(wire_id(victim)), Def::BaronASlow),
        )
    };
    let (_socket, history) = rooms.attach_test_spectator(id).await;
    let history = history.lock().unwrap();
    let opening = &history.frames[0].batch;
    assert!(!opening.iter().any(|m| m.is(Opcode::OverrideAbility)));
    assert_eq!(grant(opening, form.0.target, Def::MaleneDarkForm), form);
    let restored = grant(opening, attack.0.target, Def::MaleneDarkEmpAttack);
    assert_eq!(restored.0.instance, attack.0.instance);
    assert_eq!(grant(opening, mortar.0.target, Def::BaronASlow), mortar);
    assert_eq!(
        mortar.1,
        Some(BuffExtras {
            stacks: 1,
            words: [0.22_f32.to_bits(), 0, 0, 0]
        })
    );
    for (prefix, _) in [form, attack, mortar] {
        assert_eq!(
            opening
                .iter()
                .filter(|m| matches!(m.fields(),
                    Ok(Fields::BuffApplication(b)) if b.prefix.target == prefix.target
                        && b.prefix.instance == prefix.instance
                ))
                .count(),
            1
        );
    }
}

fn spectator_room(queue: halcyon_types::KnownQueue) -> (Rooms, Uuid) {
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(halcyon_data::GameData::builtin().clone()),
    );
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 0, 1, 1, 1],
            mode: queue.as_str().into(),
            difficulty: None,
        })
        .unwrap();
    (rooms, id)
}

async fn check_late_spectator_passives(
    queue: halcyon_types::KnownQueue,
    mode_passives: &[halcyon_protocol::BuffDefinition],
) {
    use halcyon_protocol::{BuffDefinition as Def, HeroSpawnBody};
    use halcyon_types::KnownQueue;
    use std::collections::HashSet;

    let (rooms, id) = spectator_room(queue);
    let shared = rooms.room(id).unwrap();
    let [baron, idris] = {
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        room.tutorial_paused = true;
        if queue == KnownQueue::BlitzPvpPure {
            room.world.use_blitz().unwrap();
            assert!(room.is_standard_blitz());
        }
        for (seat, name) in ["Baron", "Idris"].into_iter().enumerate() {
            room.world
                .select_hero(seat, name, halcyon_data::GameData::builtin())
                .unwrap();
            room.picks[seat].name = name.into();
        }
        room.world.tick = 30 * halcyon_sim::TICK_HZ;
        room.world.entities.set_hp(1, 0.);
        [0, 1].map(|seat| u32::from(wire_id(room.world.entities[seat].id)))
    };
    let (_socket, history) = rooms.attach_test_spectator(id).await;
    let history = history.lock().unwrap();
    let opening = &history.frames[0].batch;
    let mut handles = HashSet::new();
    let mut grants = Vec::new();
    for message in opening {
        if let Ok(Fields::BuffApplication(buff)) = message.fields() {
            let prefix = buff.prefix;
            assert!(
                handles.insert((prefix.target, prefix.instance)),
                "duplicate {prefix:?}"
            );
            assert_ne!(prefix.definition, Def::Standard5v5HeroTuning.as_raw());
            if prefix.target == prefix.source {
                grants.push((prefix.target, prefix.definition));
            }
        }
    }
    for (actor, alive, passives) in [
        (
            baron,
            true,
            [
                Def::BaronPerkRangeBonusControl,
                Def::BaronPerkAAlternateTubes,
                Def::BaronPlaySpawnOrRespawnAnimation,
            ],
        ),
        (
            idris,
            false,
            [
                Def::IdrisPassiveBehaviors,
                Def::IdrisStamina,
                Def::IdrisPathHandler,
            ],
        ),
    ] {
        let spawn = opening
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .find(|hero| hero.actor == actor)
            .expect("spectator roster hero");
        assert_eq!(spawn.hp > 0., alive);
        assert_eq!(
            spawn.death_state == halcyon_protocol::HeroDeathState::Alive,
            alive
        );
        for def in passives.iter().chain(mode_passives) {
            assert_eq!(
                grants
                    .iter()
                    .filter(|&&grant| grant == (actor, def.as_raw()))
                    .count(),
                1,
                "{queue:?} actor {actor} {def:?}"
            );
        }
    }
}

#[tokio::test]
async fn late_aral_spectator_receives_living_and_dead_hero_passives() {
    use halcyon_protocol::BuffDefinition as Def;
    check_late_spectator_passives(
        halcyon_types::KnownQueue::CasualAral,
        &[Def::AralHeroStats, Def::AralHeroRegen, Def::ItemTravel],
    )
    .await;
}

#[tokio::test]
async fn late_standard_blitz_spectator_receives_living_and_dead_hero_passives() {
    use halcyon_protocol::BuffDefinition as Def;
    check_late_spectator_passives(
        halcyon_types::KnownQueue::BlitzPvpPure,
        &[Def::ItemTravel, Def::BlitzRegeneration],
    )
    .await;
}

#[tokio::test]
async fn late_blitz_spectator_without_a_scene_restores_skyes_target_lock() {
    use halcyon_protocol::BuffDefinition;
    use halcyon_sim::{Command, SimBuffKind, TICK_HZ};
    use halcyon_types::KnownQueue;

    let data = halcyon_data::GameData::builtin();
    let (rooms, id) = spectator_room(KnownQueue::BlitzPvpPure);
    let shared = rooms.room(id).unwrap();
    let (source, target) = {
        let mut room = shared.lock().unwrap();
        let room = &mut *room;
        room.phase(crate::RoomPhase::Running);
        room.tutorial_paused = true;
        room.world.use_blitz().unwrap();
        room.world.select_hero(0, "Skye", data).unwrap();
        room.picks[0].name = "Skye".into();
        room.world.tick = room.world.blitz_prep_remaining_ticks() + 1;
        let (source, target) = room.setup_skye_duel(3);
        room.world.command(source, Command::Attack(target)).unwrap();
        let locked = (0..TICK_HZ).any(|_| {
            let events = room.world.step();
            abilities::hero_wire::collect_tick_frames(
                &room.world,
                &mut room.ability_wire,
                &room.seats,
                &room.scene_views,
                &events,
            );
            room.world
                .active_actor_buffs(target)
                .iter()
                .any(|b| b.kind == SimBuffKind::SkyeTargetLock && b.source == source)
        });
        assert!(locked, "basic attack must grant the lock before the join");
        (source, target)
    };
    let (grant, socket, cipher) = connect_spectator(&rooms, id).await;
    let (mut rd, _wr) = socket.into_split();
    assert!(
        read_next(&mut rd, &cipher)
            .await
            .is(Opcode::DraftRosterFull)
    );
    let room = shared.lock().unwrap();
    let observer = &room.observers[&grant];
    assert!(observer.scene.is_none());
    let history = observer.history.lock().unwrap();
    let opening = &history.frames[0].batch;
    let mut declared = tower_aggro::View::default();
    declared.declarations(opening);
    assert!(declared.knows(source) && declared.knows(target));
    let locks = opening.iter().filter(|m| matches!(m.fields(),
        Ok(Fields::BuffApplication(b)) if b.prefix.definition == BuffDefinition::SkyeLockedOnTarget.as_raw()
            && b.prefix.source == u32::from(wire_id(source))
            && b.prefix.target == u32::from(wire_id(target))
            && b.prefix.duration() > 0.
    )).count();
    assert_eq!(locks, 1);
}

#[tokio::test]
async fn skye_reconnect_and_late_observer_keep_the_live_lock_and_barrage_handles() {
    use crate::protocol_invariants_tests::{confirm_solo_room, run_match};
    use halcyon_protocol::BuffDefinition as Def;
    use halcyon_sim::{AbilitySlot, CastTarget, Command, SimBuffKind, TICK_HZ};

    const MARKERS: [Def; 6] = [
        Def::SkyeLockedOnSkye,
        Def::SkyeLockedOnTarget,
        Def::SkyeHardLockIndicator,
        Def::SkyeCircleStrafing,
        Def::SkyeJumpJetsPending,
        Def::SkyeForwardBarrage,
    ];
    let (rooms, id, shared, mut rx, _) = confirm_solo_room(
        "5v5_bots_solo",
        Some(["Skye", "Idris", "Baron", "Ringo", "Ardan", "Gwen"]),
        None,
    );
    let (source, target) = shared.lock().unwrap().setup_skye_duel(5);
    let handles = |batch: &[Message]| {
        MARKERS.map(|definition| {
            let grants: Vec<_> = batch
                .iter()
                .filter_map(|message| {
                    let Fields::BuffApplication(app) = message.fields().ok()? else {
                        return None;
                    };
                    let p = app.prefix;
                    (p.source == u32::from(wire_id(source)) && p.definition == definition.as_raw())
                        .then_some((p.target, p.instance))
                })
                .collect();
            assert_eq!(grants.len(), 1, "{definition:?}: {grants:?}");
            grants[0]
        })
    };
    let (live, lock) = {
        let mut room = shared.lock().unwrap();
        room.world.tick = 30 * TICK_HZ;
        room.world.command(source, Command::Attack(target)).unwrap();
        let mut batch = Batch::new();
        let lock = (0..TICK_HZ)
            .find_map(|_| {
                batch.extend(run_match(&mut room, &mut rx, 1));
                room.world
                    .active_actor_buffs(target)
                    .into_iter()
                    .find(|b| b.kind == SimBuffKind::SkyeTargetLock && b.source == source)
            })
            .expect("basic attack applied target lock");
        room.world.command(source, Command::Stop).unwrap();
        // Aim away from the lock so no barrage contact refreshes the pending jets.
        room.world
            .command(
                source,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position { x: -4., y: 0. }),
                },
            )
            .unwrap();
        batch.extend(run_match(&mut room, &mut rx, 4));
        let live = handles(&room.wire_buff_instances.rewritten(&batch).unwrap());
        let team = room.world.entities[0].team;
        let mut opening = scene::rise_opening(&mut room, 0).unwrap();
        assert!(!opening.iter().any(|m| matches!(m.fields(),
            Ok(Fields::BuffApplication(b)) if b.prefix.definition == Def::SkyeLockedOnTarget.as_raw()
        )));
        room.ability_wire
            .append_reconnect_frames(&room.world, team, &mut opening);
        room.wire_buff_instances
            .reserve(&opening)
            .rewrite(&mut opening)
            .unwrap();
        assert_eq!(handles(&opening), live);
        room.tutorial_paused = true;
        (live, lock)
    };

    let (grant, socket, cipher) = connect_spectator(&rooms, id).await;
    let (mut rd, _wr) = socket.into_split();
    assert!(
        read_next(&mut rd, &cipher)
            .await
            .is(Opcode::DraftRosterFull)
    );
    let mut room = shared.lock().unwrap();
    let history = room.observers[&grant].history.clone();
    assert_eq!(handles(&history.lock().unwrap().frames[0].batch), live);

    // Interrupt the channel, consume pending jets by walking and drop the lock
    // while both actors are alive so each restored marker gets a cancellation.
    assert!(room.world.cancel_skye_barrage(source));
    room.world
        .command(source, Command::MoveTo(Position { x: -4., y: 0. }))
        .unwrap();
    room.world.step();
    let room = &mut *room;
    let frames = abilities::hero_wire::collect_tick_frames(
        &room.world,
        &mut room.ability_wire,
        &room.seats,
        &room.scene_views,
        &[CombatEvent::BuffRemoved {
            target,
            instance: lock.instance,
            timed_out: false,
        }
        .into()],
    );
    room.route_ability_tick_frames(frames, &mut []);
    let history = history.lock().unwrap();
    let cancelled: Vec<_> = history
        .frames
        .iter()
        .skip(1)
        .flat_map(|frame| &frame.batch)
        .filter(|m| m.is(Opcode::CancelBuff))
        .map(|m| {
            let change = m.buff_mutation().unwrap();
            (change.target, change.instance)
        })
        .collect();
    for handle in live {
        assert!(
            cancelled.contains(&handle),
            "missing {handle:?} in {cancelled:?}"
        );
    }
}

#[tokio::test]
async fn late_rise_observer_restores_true_sight_from_a_defeated_caster() {
    use halcyon_protocol::BuffDefinition;
    use halcyon_sim::TICK_HZ;

    let (rooms, id, shared, _player, _) =
        crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
    let (source, target) = {
        let mut room = shared.lock().unwrap();
        let room = &mut *room;
        room.tutorial_paused = true;
        room.world.tick = 40 * TICK_HZ;
        let enemy = (0..room.picks.len())
            .find(|&i| room.world.entities[i].team == 1)
            .unwrap();
        room.world.entities[0].type_id = halcyon_data::EntityTemplate::Varya.as_raw();
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 0. });
        room.world
            .entities
            .set_position(enemy, Position { x: 1., y: 0. });
        let source = room.world.entities[0].id;
        let target = room.world.entities[enemy].id;
        let hit = HeroAbilityEvent::VaryaSpearHit {
            source,
            target,
            projectile: None,
        }
        .into();
        abilities::hero_wire::collect_tick_frames(
            &room.world,
            &mut room.ability_wire,
            &room.seats,
            &room.scene_views,
            &[hit],
        );
        room.world.entities.set_hp(0, 0.);
        room.world.tick += TICK_HZ / 2;
        abilities::hero_wire::collect_tick_frames(
            &room.world,
            &mut room.ability_wire,
            &room.seats,
            &room.scene_views,
            &[],
        );
        (source, target)
    };
    let (grant, socket, cipher) = connect_spectator(&rooms, id).await;
    let (mut rd, _wr) = socket.into_split();
    assert!(
        read_next(&mut rd, &cipher)
            .await
            .is(Opcode::DraftRosterFull)
    );
    let room = shared.lock().unwrap();
    let history = room.observers[&grant].history.lock().unwrap();
    let grants = history.frames[0]
        .batch
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(b))
                if b.prefix.definition
                    == BuffDefinition::RevealToBestowersTeamTrueSight.as_raw() =>
            {
                Some((b.prefix.source, b.prefix.target, b.prefix.duration()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        grants,
        [(u32::from(wire_id(source)), u32::from(wire_id(target)), 0.5)]
    );
}

#[tokio::test]
async fn late_rise_observer_receives_the_active_tower_ramp_before_its_reset() {
    use crate::replication::aral_towers::tests::{active_rise_ramp, ramp_changes};
    use halcyon_protocol::{BuffDefinition, EntitySpawnBody};
    use halcyon_sim::TICK_HZ;

    let (rooms, id, shared, _player, _) =
        crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
    let tower = {
        let mut room = shared.lock().unwrap();
        room.tutorial_paused = true;
        active_rise_ramp(&mut room.world, |_, _| {})
    };
    let (_, socket, cipher) = connect_spectator(&rooms, id).await;
    let (mut rd, _wr) = socket.into_split();
    assert!(
        read_next(&mut rd, &cipher)
            .await
            .is(Opcode::DraftRosterFull)
    );
    {
        let mut room = shared.lock().unwrap();
        for _ in 1..4 * TICK_HZ {
            let events = room.world.step();
            room.tick_observers(&events);
        }
        let tick = room.world.tick;
        room.publish_observers(&[messages::world_clock(tick)]);
    }
    let mut batch = Batch::new();
    loop {
        let message = read_next(&mut rd, &cipher).await;
        if message.is(Opcode::SyncWorldClock) {
            break;
        }
        batch.push(message);
    }
    let declaration = batch
        .iter()
        .position(|m| {
            m.is(Opcode::EntitySpawn)
                && EntitySpawnBody::read_padded(&m.body).is_ok_and(|(b, _)| b.actor == tower)
        })
        .unwrap();
    let grants = batch
        .iter()
        .enumerate()
        .filter_map(|(i, m)| match m.fields() {
            Ok(Fields::BuffApplication(b))
                if b.prefix.target == tower
                    && b.prefix.definition == BuffDefinition::TurretDamageAmp.as_raw() =>
            {
                Some(i)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(grants.len(), 1);
    assert!(declaration < grants[0]);
    assert_eq!(
        ramp_changes(&batch, tower),
        [(13, 1.25), (14, 1.25), (13, -1.25), (14, -1.25)]
    );
}

#[tokio::test]
async fn solo_aral_observers_keep_declared_towers_across_both_level_batches() {
    use halcyon_protocol::{EntitySpawnBody, HeroSpawnBody, LevelUpBody};
    use std::collections::BTreeMap;

    let (rooms, id, shared, _player, _) =
        crate::protocol_invariants_tests::confirm_solo_room("battle_royale_bots_solo", None, None);
    {
        let mut room = shared.lock().unwrap();
        room.tutorial_paused = true;
        // Include the first two lane minions in the opening snapshot.
        room.world.tick = halcyon_sim::ARAL_PREP_TICKS - 1;
        room.world.step();
    }
    let mut observers = Vec::new();
    for late in [false, true] {
        let (_, socket, cipher) = connect_spectator(&rooms, id).await;
        let (mut rd, wr) = socket.into_split();
        assert!(
            read_next(&mut rd, &cipher)
                .await
                .is(Opcode::DraftRosterFull)
        );
        observers.push((rd, wr, cipher));
        if !late {
            let mut room = shared.lock().unwrap();
            let idx = room
                .world
                .entities
                .iter()
                .position(|e| room.world.aral_structure_slot(e.id) == Some(7))
                .unwrap();
            let tower = room.world.entities[idx].id;
            room.world.entities.set_hp(idx, 0.);
            room.tick_observers(&[LifecycleEvent::Death {
                id: tower,
                killer: 1,
            }
            .into()]);
        }
    }
    for tick in [4802, 7202] {
        let mut room = shared.lock().unwrap();
        room.world.tick = tick;
        room.tick_observers(&[]);
        room.publish_observers(&[messages::world_clock(tick)]);
    }

    for (index, (mut rd, _wr, cipher)) in observers.into_iter().enumerate() {
        let mut slots = BTreeMap::new();
        let mut expected = vec![2011, 2012, 2013, 2014, 2015, 2003, 2004, 2005, 2006, 2007];
        if index == 1 {
            // Tower 2007 died before this observer's first scene.
            expected.pop();
        }
        for _ in 0..2 {
            let mut levels = Vec::new();
            loop {
                let m = read_next(&mut rd, &cipher).await;
                let (actor, slot) = match m.known_opcode() {
                    Some(Opcode::HeroSpawn) => {
                        let hero = HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap();
                        (hero.actor, hero.slot)
                    }
                    Some(Opcode::EntitySpawn) => {
                        let (entity, _) = EntitySpawnBody::read_padded(&m.body).unwrap();
                        if entity.slot < 16 {
                            assert_eq!(entity.skin, EntitySpawnBody::STRUCTURE_SKIN);
                        }
                        (entity.actor, entity.slot)
                    }
                    Some(Opcode::LevelUp) => {
                        let body = LevelUpBody::read_padded_zero(&m.body).unwrap();
                        assert_eq!(body.operand, 1);
                        assert_eq!(slots.get(&((body.actor - 2000) as u8)), Some(&body.actor));
                        levels.push(body.actor);
                        continue;
                    }
                    Some(Opcode::SyncWorldClock) => break,
                    _ => continue,
                };
                assert!(
                    slots.insert(slot, actor).is_none(),
                    "slot collision at {slot}"
                );
            }
            assert_eq!(levels, expected);
        }
        for slot in 16..=21 {
            assert_eq!(slots[&slot], 1500 + u32::from(slot - 16));
        }
        assert_eq!(slots[&1], 2001);
        assert_eq!(slots[&9], 2009);
        assert_eq!(slots.contains_key(&7), index == 0);
        assert_eq!(slots.range(52..=199).count(), 2);
    }
}

#[tokio::test]
async fn spectator_pause_speed_and_seek_are_isolated_from_live_simulation() {
    use halcyon_protocol::{PauseTutorialBody, SetPlayerAsSpectatorBody, SetSimulationSpeedBody};
    use tokio::io::AsyncReadExt;

    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let player = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: vec![player],
            teams: vec![0],
            mode: "5v5_pvp_casual".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    {
        let mut r = shared.lock().unwrap();
        r.phase(crate::RoomPhase::Running);
        r.seats[0].locked = true;
    }
    let (grant, sock, cipher) = connect_spectator(&rooms, id).await;
    let (mut rd, mut wr) = sock.into_split();

    // Consume the initial snapshot batch up through a unique landmark MoveToCorrection frame.
    let first = read_next(&mut rd, &cipher).await;
    assert_eq!(first.opcode, crate::wire_opcode::DraftRosterFull);
    let expected_seek_msg = Message::position(1500, 1.0, 0.0);
    let expected_seek_wire_body = cipher
        .decode(&cipher.encode(&expected_seek_msg).unwrap()[2..])
        .unwrap()
        .body;
    let seek_target_tick = {
        let mut r = shared.lock().unwrap();
        r.world.tick = r.world.tick.max(50);
        let tick = r.world.tick;
        r.publish_observers(std::slice::from_ref(&expected_seek_msg));
        tick
    };
    timeout(Duration::from_secs(2), async {
        loop {
            let msg = read_next(&mut rd, &cipher).await;
            if msg.opcode == crate::wire_opcode::MoveToCorrection
                && msg.body == expected_seek_wire_body
            {
                break;
            }
        }
    })
    .await
    .expect("spectator should receive landmark MoveToCorrection");

    let observer_history = {
        let r = shared.lock().unwrap();
        r.observers.get(&grant).unwrap().history.clone()
    };

    // Pause spectator stream (0x0475), wait deterministically until paused, drain any pre-pause
    // in-flight socket data, then verify live simulation keeps advancing while spectator receives nothing.
    wr.write_all(
        &cipher
            .encode(&PauseTutorialBody::pause().encode_padded())
            .unwrap(),
    )
    .await
    .unwrap();
    timeout(Duration::from_secs(2), async {
        while !observer_history.lock().unwrap().paused {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("PauseTutorial should pause spectator history");
    {
        let mut history = observer_history.lock().unwrap();
        history.apply_timeline_control(halcyon_protocol::SpectatorTimelineControl::Pause(
            PauseTutorialBody::pause(),
        ));
        assert!(history.paused, "a repeated pause must not resume");
    }
    tokio::task::yield_now().await;
    while matches!(
        timeout(Duration::from_millis(20), rd.peek(&mut [0u8; 1])).await,
        Ok(Ok(1..))
    ) {
        let _ = read_next(&mut rd, &cipher).await;
    }
    {
        let mut r = shared.lock().unwrap();
        assert!(!r.tutorial_paused);
        let before = r.world.tick;
        r.tick();
        assert_eq!(r.world.tick, before + 1);
        for offset in 1..=4u64 {
            let tick = before + 1 + offset;
            r.world.tick = tick;
            r.publish_observers(&[Message::position(1500, 777.0 + tick as f32, 1.0)]);
        }
    }
    assert!(
        timeout(Duration::from_millis(100), rd.peek(&mut [0u8; 1]))
            .await
            .is_err(),
        "paused spectator should receive zero live simulation frames"
    );

    // Out-of-range speed (0x0476) is ignored safely; valid 4.0x + seek to landmark replays SyncWorldClock + MoveToCorrection.
    wr.write_all(
        &cipher
            .encode(&SetSimulationSpeedBody { speed: 99.0 }.encode_padded())
            .unwrap(),
    )
    .await
    .unwrap();
    wr.write_all(
        &cipher
            .encode(&SetSimulationSpeedBody { speed: 4.0 }.encode_padded())
            .unwrap(),
    )
    .await
    .unwrap();
    timeout(Duration::from_secs(2), async {
        while (observer_history.lock().unwrap().speed - 4.0).abs() >= f32::EPSILON {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("valid SetSimulationSpeed 4.0x should be applied");

    wr.write_all(
        &cipher
            .encode(
                &SetPlayerAsSpectatorBody::seek_tick(u32::try_from(seek_target_tick).unwrap())
                    .encode_padded(),
            )
            .unwrap(),
    )
    .await
    .unwrap();

    let clock_msg = read_next(&mut rd, &cipher).await;
    assert_eq!(clock_msg.known_opcode(), Some(Opcode::SyncWorldClock));
    let replayed_msg = read_next(&mut rd, &cipher).await;
    assert_eq!(replayed_msg.known_opcode(), Some(Opcode::MoveToCorrection));
    assert_eq!(replayed_msg.body, expected_seek_wire_body);

    // Resume playback and confirm buffered post-pause ticks catch up.
    wr.write_all(
        &cipher
            .encode(&PauseTutorialBody::resume().encode_padded())
            .unwrap(),
    )
    .await
    .unwrap();
    timeout(Duration::from_secs(2), async {
        loop {
            let msg = read_next(&mut rd, &cipher).await;
            if msg.opcode == crate::wire_opcode::MoveToCorrection
                && msg.body != expected_seek_wire_body
            {
                break;
            }
        }
    })
    .await
    .expect("resumed spectator should catch up through buffered post-pause frames");

    // Gameplay/mutation packets on spectator socket are rejected without touching live World!
    let pos_before = shared.lock().unwrap().world.entities.position(0);
    wr.write_all(&cipher.encode(&Message::movement(88.0, 77.0)).unwrap())
        .await
        .unwrap();
    let mut eof = [0u8; 256];
    timeout(Duration::from_secs(2), async {
        while rd.read(&mut eof).await.unwrap_or(0) != 0 {}
    })
    .await
    .unwrap();
    let r = shared.lock().unwrap();
    assert_eq!(r.world.entities.position(0), pos_before);
    assert!(!r.tutorial_paused);
}
#[tokio::test]
async fn gwen_blitz_b_delivers_native_effects_and_only_earned_cooldown_reset() {
    use halcyon_data::{EntityTemplate, GameData};
    use halcyon_protocol::{
        CooldownMode, Fields, Flyout, FlyoutText, ModifyCooldownBody, RequestTargetAbilityBody,
        RequestUpgradeAbilityBody,
    };
    use halcyon_sim::AbilitySlot;
    use halcyon_types::KnownQueue;
    use std::num::NonZeroU8;

    let data = GameData::builtin();
    for speed_loader in [false, true] {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        let (queue, teams, channel, indices): (_, _, _, &[usize]) = if speed_loader {
            (KnownQueue::BlitzBotsSolo, vec![0], 0, &[0])
        } else {
            (
                KnownQueue::BlitzPvpPure,
                vec![0, 0, 0, 1, 1, 1],
                1,
                &[0, 1, 3],
            )
        };
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: teams.iter().map(|_| Uuid::new_v4()).collect(),
                mode: queue.as_str().into(),
                teams,
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        room.world.use_blitz().unwrap();
        room.world.tick = room.world.blitz_prep_remaining_ticks() + 1;
        room.world.enable_builtin_hero_kits();
        room.world.entities[0].type_id = EntityTemplate::Gwen.as_raw();
        room.world.entities[0].bot = false;
        room.world.entities.set_level(0, 6);
        room.world.entities.set_skill_points(0, 3);
        room.world.entities.set_max_energy(0, 1000.);
        room.world.entities.set_energy(0, 1000.);
        if speed_loader {
            let seat = &mut room.seats[0];
            seat.control_world = true;
            seat.loading_roster_sent = true;
            seat.world_actor_written = true;
            seat.preamble
                .observe(&Message::known(Opcode::RequestSceneSnapshot, [0; 6]), 1500);
            seat.preamble.observe(
                &Message::known(Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
                1500,
            );
            seat.preamble
                .observe(&Message::known(Opcode::SceneReadyConfirm, [0; 6]), 1500);
            room.world
                .set_named_talent(
                    1,
                    Some(("Talent_Gwen_SpeedLoader", NonZeroU8::new(1).unwrap())),
                    data,
                )
                .unwrap();
        }
        for team in &mut room.visible {
            team.insert(1);
        }
        let mut caster = messages::spawn(room.world.entities.view(0), &room.picks, None);
        caster.body[745] = 16;
        let mut players = Vec::new();
        for &index in indices {
            let (tx, rx) = mpsc::channel(64);
            room.seats[index].peers[channel] = Some(Peer {
                wire_buffs: room.wire_buff_instances.clone(),
                generation: 1,
                tx,
                stalled: watch::channel(false).0,
            });
            room.scene_views[index].declarations(std::slice::from_ref(&caster));
            players.push(rx);
        }
        let mut observers = Vec::new();
        for declared in [true, false].into_iter().filter(|_| speed_loader) {
            let (tx, rx) = mpsc::channel(64);
            let mut view = tower_aggro::View::default();
            if declared {
                view.declarations(std::slice::from_ref(&caster));
            }
            let scene = tower_aggro::ObserverScene::new(&room);
            assert!(scene.is_some());
            let wire_buffs = room.wire_buff_instances.clone();
            room.observers.insert(
                Uuid::new_v4(),
                Observer {
                    shields: Default::default(),
                    wire_buffs,
                    view,
                    scene,
                    exit: None,
                    viewer: Uuid::new_v4(),
                    address: String::new(),
                    stop: watch::channel(false).0,
                    live: Some(tx),
                    history: Arc::default(),
                    notify: Arc::default(),
                    expires: Instant::now() + Duration::from_secs(60),
                },
            );
            observers.push(rx);
        }
        for ability_slot in [0, 1] {
            room.receive(
                0,
                channel,
                RequestUpgradeAbilityBody { ability_slot }.encode_padded(),
            )
            .unwrap();
            let learned = room.world.step();
            abilities::publish(&mut room, &learned);
        }
        assert_eq!(room.world.entities.view(0).ability_ranks()[..2], [1, 1]);
        let origin = room.world.entities.position(0);
        let a = halcyon_sim::Command::Cast {
            slot: AbilitySlot::A,
            target: halcyon_sim::CastTarget::Point(Position {
                x: origin.x + 1.,
                y: origin.y,
            }),
        };
        room.world.command(1, a).unwrap();
        for _ in 0..10 {
            let events = room.world.step();
            abilities::publish(&mut room, &events);
        }
        assert!(room.world.command(1, a).is_err());
        for rx in &mut players {
            while rx.try_recv().is_ok() {}
        }
        for rx in &mut observers {
            while rx.try_recv().is_ok() {}
        }
        let request = RequestTargetAbilityBody {
            target: u32::MAX,
            selector: 2,
        }
        .encode_padded();
        room.receive(0, channel, request).unwrap();
        let mut release_cooldowns = Vec::new();
        for _ in 0..8 {
            let events = room.world.step();
            for event in &events {
                if matches!(
                    event,
                    Event::HeroAbility(HeroAbilityEvent::Skedaddle { source: 1, .. })
                ) {
                    let deadline = room.world.actor_cooldowns(1).unwrap()[AbilitySlot::B as usize];
                    release_cooldowns
                        .push((deadline - room.world.tick) as f32 / halcyon_sim::TICK_HZ as f32);
                }
            }
            abilities::publish(&mut room, &events);
        }
        let [b_seconds] = release_cooldowns[..] else {
            panic!("expected one Gwen B in {queue:?}")
        };
        assert!(b_seconds > 0.);
        assert_eq!(room.world.command(1, a).is_ok(), speed_loader);
        assert!(
            room.world
                .command(
                    1,
                    halcyon_sim::Command::Cast {
                        slot: AbilitySlot::B,
                        target: halcyon_sim::CastTarget::SelfCast
                    }
                )
                .is_err()
        );

        let check_effects = |records: &[Message]| {
            let buffs = records
                .iter()
                .filter_map(|message| match message.fields() {
                    Ok(Fields::BuffApplication(buff)) if buff.prefix.target == 1500 => Some((
                        buff.prefix.source,
                        buff.prefix.definition,
                        buff.prefix.duration_bits,
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                buffs,
                [(1500, 806, 0x3800), (1500, 813, 0x4066)],
                "records {:?}",
                records
                    .iter()
                    .map(|m| (m.known_opcode(), m.body.len()))
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                records
                    .iter()
                    .filter_map(Message::flyout)
                    .filter(|flyout| flyout.actor == 1500
                        && flyout.text() == Some(FlyoutText::Cleansed)
                        && flyout.parameter == Flyout::NO_PARAMETER)
                    .count(),
                1
            );
        };
        for player in &mut players {
            let mut records = Vec::new();
            while let Ok(delivery) = player.try_recv() {
                records.extend(delivery.into_records());
            }
            check_effects(&records);
            assert_eq!(
                records
                    .iter()
                    .filter(|message| **message == Message::ability_target_used(1500, u32::MAX, 2))
                    .count(),
                1
            );
            let cooldowns = records
                .iter()
                .filter(|m| m.is(crate::Opcode::ModifyCooldown))
                .filter_map(|m| ModifyCooldownBody::read_exact_or_padded(&m.body).ok())
                .filter(|cd| cd.owner == 1500)
                .collect::<Vec<_>>();
            assert!(cooldowns.iter().any(|cd| cd.key == 0x364220ee
                && (cd.value - b_seconds).abs() <= 0.05
                && cd.cooldown_mode() == Some(CooldownMode::Set)));
            assert_eq!(
                cooldowns
                    .iter()
                    .any(|cd| cd.key == 0x35421f5b && cd.value == 0.),
                speed_loader
            );
        }
        if !speed_loader {
            continue;
        }
        let mut seen = Vec::new();
        while let Ok(batch) = observers[0].try_recv() {
            seen.extend(batch);
        }
        check_effects(&seen);
        while let Ok(batch) = observers[1].try_recv() {
            assert!(batch.iter().all(|message| !matches!(message.fields(), Ok(Fields::BuffApplication(buff)) if matches!(buff.prefix.definition, 806 | 813))));
        }
    }
}

#[tokio::test]
async fn aral_bolt_of_a_dead_minion_reports_crystal_damage_to_seats_without_sight() {
    use crate::modes::aral::death as aral_death;
    use halcyon_protocol::ImpactBody;
    use halcyon_sim::Kind;

    // Local 8033dd36 at 1534.9. The bolt outlived the last attacking minion,
    // and three seats missed 66.67 crystal damage that 048D still counted.
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 1, 0, 1, 1],
            mode: "casual_aral".into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    shared.lock().unwrap().phase(crate::RoomPhase::Running);
    let mut room = shared.lock().unwrap();
    let mut streams = vec![];
    let wire_buffs = room.wire_buff_instances.clone();
    for (i, seat) in room.seats.iter_mut().take(2).enumerate() {
        let (tx, rx) = mpsc::channel(8);
        seat.peers[1] = Some(Peer {
            wire_buffs: wire_buffs.clone(),
            generation: i as u64 + 1,
            tx,
            stalled: watch::channel(false).0,
        });
        streams.push(rx);
    }
    for _ in 0..15 * halcyon_sim::TICK_HZ {
        room.world.step();
    }
    let find = |kind, team| {
        room.world
            .entities
            .iter_views()
            .find(|e| e.kind == kind && e.team == team)
            .unwrap()
            .id
    };
    let minion = find(Kind::Minion, 0);
    let crystal = find(Kind::Crystal, 1);
    room.visible[0].extend([1, 2, minion]);
    room.world.entities.retain(|e| e.id != minion);
    let death = [Event::Lifecycle(LifecycleEvent::Death {
        id: minion,
        killer: 3,
    })];
    aral_death::schedule(&mut room, &death);
    room.replicate(&death);
    assert!(!room.visible[0].contains(&crystal));
    for stream in &mut streams {
        while stream.try_recv().is_ok() {}
    }

    room.replicate(&[Event::Combat(CombatEvent::Damage {
        projectile: None,
        effect: halcyon_sim::ImpactEffect::Standard,
        presentation: None,
        source: minion,
        target: crystal,
        amount: 66.666_67,
        hp: 100.,
    })]);
    for stream in &mut streams {
        let mut hits = vec![];
        while let Ok(batch) = stream.try_recv() {
            hits.extend(
                batch
                    .into_records()
                    .iter()
                    .filter(|m| m.is(crate::Opcode::HealthImpact))
                    .map(|m| ImpactBody::read_body(&m.body).unwrap())
                    .filter(|hit| hit.target == u32::from(wire_id(crystal)))
                    .map(|hit| (hit.source, hit.operand)),
            );
        }
        assert_eq!(hits, [(u32::from(wire_id(minion)), -66.666_67)]);
    }
}

type SeatStream = mpsc::Receiver<crate::transport::Delivery>;

/// Run one death through replication for a viewer on each team and an observer.
/// Return their records from the first death-related packet on.
fn witnessed_death(
    mode: halcyon_protocol::ce::KnownQueue,
    prepare: impl FnOnce(&mut Room) -> (u32, u32),
) -> (u32, Vec<Vec<Message>>) {
    use crate::Opcode;
    let players = match mode {
        halcyon_protocol::ce::KnownQueue::CasualFive => 10,
        _ => 6,
    };
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: (0..players).map(|_| Uuid::new_v4()).collect(),
            teams: (0..players)
                .map(|index| u8::from(index >= players / 2))
                .collect(),
            mode: mode.as_str().into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    shared.lock().unwrap().phase(crate::RoomPhase::Running);
    let (_, grant) = rooms.observe(id, Uuid::new_v4()).unwrap();
    let mut room = shared.lock().unwrap();
    let mut seats: Vec<SeatStream> = Vec::new();
    for index in [0, players / 2] {
        let (tx, rx) = mpsc::channel(64);
        room.seats[index].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: index as u64 + 1,
            tx,
            stalled: watch::channel(false).0,
        });
        seats.push(rx);
    }
    let (live, mut watched) = mpsc::channel(64);
    room.observers.get_mut(&grant).unwrap().live = Some(live);
    let (victim, killer) = prepare(&mut room);
    let index = room.world.entities.gameplay_index(victim).unwrap();
    let hero = room.world.entities.view(index);
    if hero.kind == halcyon_sim::Kind::Hero {
        // A viewer only learns of a hero's death after its declaration.
        let declaration = halcyon_protocol::HeroSpawnBody::new(
            hero.type_id.into(),
            0,
            wire_id(hero.id).into(),
            hero.team.into(),
            room.hero_slot(&hero).expect("every hero has a slot"),
        )
        .encode();
        for view in &mut room.scene_views {
            view.declarations(std::slice::from_ref(&declaration));
        }
    }
    room.world.entities.set_hp(index, 0.);
    let _ = room.world.take_actor_deltas();
    for visible in &mut room.visible {
        visible.insert(victim);
    }
    let events = [Event::Lifecycle(LifecycleEvent::Death {
        id: victim,
        killer,
    })];
    crate::modes::aral::death::schedule(&mut room, &events);
    room.tick_observers(&events);
    room.replicate(&events);
    let actor = u32::from(wire_id(victim));
    let mut streams: Vec<Vec<Message>> = seats
        .iter_mut()
        .map(|rx| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(crate::transport::Delivery::into_records)
                .collect()
        })
        .collect();
    streams.push(
        std::iter::from_fn(|| watched.try_recv().ok())
            .flatten()
            .collect(),
    );
    for (viewer, records) in streams.iter_mut().enumerate() {
        records
            .retain(|m| m.is(Opcode::CrystalShattered) || m.body.starts_with(&actor.to_be_bytes()));
        let start = records
            .iter()
            .position(|m| m.is(Opcode::CrystalShattered) || m.is(Opcode::ActorDeath))
            .unwrap_or_else(|| panic!("{mode:?} viewer {viewer} missed the death: {records:?}"));
        records.drain(..start);
    }
    (actor, streams)
}

/// Self-applied buffs as (record index, definition, duration bits, instance).
fn self_buffs(actor: u32, records: &[Message]) -> Vec<(usize, u16, u16, u32)> {
    records
        .iter()
        .enumerate()
        .filter(|(_, m)| m.is(crate::Opcode::ApplyBuffCompact))
        .map(|(index, m)| {
            let halcyon_protocol::Fields::BuffApplication(buff) = m.fields().unwrap() else {
                panic!("expected a buff application")
            };
            assert_eq!((buff.prefix.target, buff.prefix.source), (actor, actor));
            (
                index,
                buff.prefix.definition,
                buff.prefix.duration_bits,
                buff.prefix.instance,
            )
        })
        .collect()
}

#[tokio::test]
async fn shattered_crystal_reveals_itself_and_attaches_the_camera_for_every_viewer() {
    use crate::Opcode;
    use halcyon_protocol::ce::KnownQueue;
    use halcyon_sim::Kind;
    for mode in [KnownQueue::CasualAral, KnownQueue::Blitz] {
        for loser in [0, 1] {
            let (actor, streams) = witnessed_death(mode, |room| {
                room.world.winner = Some(1 - loser);
                let crystal = room
                    .world
                    .entities
                    .iter_views()
                    .find(|e| e.kind == Kind::Crystal && e.team == loser)
                    .unwrap()
                    .id;
                (crystal, if loser == 0 { 4 } else { 1 })
            });
            for records in streams {
                // ff8a37e1 #98493..98497, without the scenery effect at #98494.
                assert!(records[0].is(Opcode::CrystalShattered));
                assert!(records[1].is(Opcode::ActorDeath));
                let buffs = self_buffs(actor, &records);
                let [reveal, camera] = buffs.as_slice() else {
                    panic!("expected the reveal and camera buffs, got {buffs:?}")
                };
                assert_eq!((reveal.0, reveal.1, reveal.2), (2, 61, 0x4066));
                assert_eq!((camera.0, camera.1, camera.2), (3, 17, 0xbc00));
                assert_ne!(reveal.3, camera.3);
            }
        }
    }
}

#[tokio::test]
async fn fallen_turret_does_not_attach_the_match_end_camera() {
    use halcyon_protocol::ce::KnownQueue;
    use halcyon_sim::Kind;
    for mode in [KnownQueue::CasualAral, KnownQueue::Blitz] {
        let (actor, streams) = witnessed_death(mode, |room| {
            let turret = room
                .world
                .entities
                .iter_views()
                .find(|e| e.kind == Kind::Tower && e.team == 1)
                .unwrap()
                .id;
            (turret, 1)
        });
        for records in streams {
            assert!(records[0].is(crate::Opcode::ActorDeath));
            assert!(self_buffs(actor, &records).iter().all(|b| b.1 != 17));
        }
    }
}

#[tokio::test]
async fn only_a_fallen_celeste_receives_her_death_effect_after_the_counters() {
    use crate::Opcode;
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::{AttributeChange, ce::KnownQueue};
    for (mode, reveals) in [
        (KnownQueue::CasualAral, true),
        (KnownQueue::CasualFive, true),
        (KnownQueue::Blitz, false),
        (KnownQueue::CasualFold, false),
    ] {
        for hero in [EntityTemplate::Celeste, EntityTemplate::Ringo] {
            let (actor, streams) = witnessed_death(mode, |room| {
                room.world.entities[1].type_id = hero.as_raw();
                let respawn = room.world.tick + 20 * halcyon_sim::TICK_HZ;
                room.world.entities.set_respawn(1, respawn);
                let killer = room.world.entities.iter_views().find(|e| e.team == 1);
                (room.world.entities[1].id, killer.unwrap().id)
            });
            for records in streams {
                let context = format!("{mode:?} {hero:?}: {records:?}");
                assert!(records[0].is(Opcode::ActorDeath), "{context}");
                let buffs = self_buffs(actor, &records);
                assert_eq!(buffs.iter().any(|b| b.1 == 61), reveals, "{context}");
                let effects: Vec<_> = buffs.iter().filter(|b| b.1 == 537).collect();
                if hero != EntityTemplate::Celeste {
                    assert!(effects.is_empty(), "{context}");
                    continue;
                }
                let [effect] = effects.as_slice() else {
                    panic!("expected one death effect, {context}")
                };
                assert_eq!(effect.2, 0xbc00);
                let last = |matches: &dyn Fn(&Message) -> bool| {
                    records.iter().rposition(matches).expect(&context)
                };
                assert!(last(&|m| m.is(Opcode::ActorRespawnTimer)) < effect.0);
                let deaths = last(&|m| {
                    m.is(Opcode::ModifyActorAttribute)
                        && m.body[12] == AttributeChange::HERO_DEATHS_INDEX
                });
                assert!(deaths < effect.0, "{context}");
                assert!(buffs.iter().all(|b| b.0 <= effect.0), "{context}");
            }
        }
    }
}

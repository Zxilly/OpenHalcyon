//! Casual ARAL plays paid with resource 3 (stamina or Focus).
//! Shimmer Strike and its leap are free.
use super::super::{catalog, hero_wire};
use crate::Message;
use halcyon_data::EntityTemplate;
use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent, Event, ProgressionEvent, World};

pub(in crate::abilities) fn plays_after_debit(hero: u16, slot: AbilitySlot) -> bool {
    matches!(
        (EntityTemplate::from_raw(hero), slot),
        (Some(EntityTemplate::Lance), _)
            | (Some(EntityTemplate::Idris), AbilitySlot::A)
            | (Some(EntityTemplate::Blackfeather), _)
    )
}

/// In ff8a37e1, 40 of 52 plays of Lance A and B and 8 of 9 plays of Idris A
/// send debit, stop, play. The remainder have no stop (standing caster), nor
/// do any of the 36 Combat Rolls.
fn stops_walk(hero: EntityTemplate, slot: AbilitySlot) -> bool {
    matches!(
        (hero, slot),
        (EntityTemplate::Lance, AbilitySlot::A | AbilitySlot::B)
            | (
                EntityTemplate::Idris | EntityTemplate::Blackfeather,
                AbilitySlot::A
            )
    )
}

/// Look for the walk immediately preceding the cast's payment.
fn walked_into_cast(world: &World, index: usize) -> bool {
    (1..=2).any(|age| {
        world
            .entities
            .movement_step(index, world.tick.saturating_sub(age))
            .is_some()
    })
}

// The world already contains the landing point when Shroudstep releases.
// Only this cast's own dash or blink can supply its departure coordinates.
fn shroudstep_origin(id: u32, following: &[Event]) -> Option<halcyon_sim::Position> {
    use halcyon_sim::ForcedMoveKind::{Blink, Dash};
    for event in following {
        match *event {
            Event::Combat(CombatEvent::CastReleased { source, .. }) if source == id => break,
            Event::Combat(CombatEvent::ForcedMove {
                actor,
                source,
                origin,
                kind: Dash | Blink,
                ..
            }) if actor == id && source == id => return Some(origin),
            _ => {}
        }
    }
    None
}

pub(crate) struct Play {
    pub(crate) stops_walk: bool,
    pub(crate) messages: Vec<Message>,
}

/// The spend follows the accepted start or the validated release and cast.
/// Keep that debit, including rank and talent adjustments, as the only charge.
/// A regen, a replayed balance or a different actor's cast cannot start a play.
pub(in crate::abilities) fn after_debit(
    world: &World,
    state: &mut hero_wire::AbilityWireState,
    seats: &[crate::Seat],
    events: &[Event],
    debit: usize,
) -> Option<Play> {
    let (through_debit, following) = events.split_at(debit + 1);
    let [
        before @ ..,
        Event::Progression(ProgressionEvent::SecondaryResource {
            id,
            delta,
            origin: halcyon_sim::SecondaryOrigin::Effect,
            ..
        }),
    ] = through_debit
    else {
        return None;
    };
    let (source, slot, target) = match before {
        [
            ..,
            Event::Combat(CombatEvent::CastStarted {
                source,
                slot,
                target,
                energy_spent: None,
                ..
            }),
        ] => (source, slot, target),
        [
            ..,
            Event::Combat(CombatEvent::CastReleased {
                source,
                slot,
                target,
                energy_spent: None,
            }),
            Event::Combat(CombatEvent::Cast {
                source: caster,
                slot: ability,
                target: aim,
                ..
            }),
        ] if (source, slot, target) == (caster, ability, aim) => (source, slot, target),
        _ => return None,
    };
    if source != id || !delta.is_finite() || *delta >= 0. {
        return None;
    }
    let index = world.entities.gameplay_index(*id)?;
    let hero = world.entities[index].type_id;
    if !plays_after_debit(hero, *slot) {
        return None;
    }
    let feint = hero == EntityTemplate::Blackfeather.as_raw() && *slot == AbilitySlot::A;
    if !matches!(
        (feint, target),
        (true, CastTarget::Entity(_)) | (false, CastTarget::Point(_))
    ) {
        return None;
    }
    let pending = seats
        .get(index)
        .and_then(|seat| seat.native_abilities.catalog_cast.as_ref())
        .filter(|p| p.matches(*id, *slot, *target))
        .map(|p| p.reply.clone());
    // Native On Point and Rose Offensive retain the accepted aim, including
    // its height. Automated Focus plays are projected by aral_contacts.
    let play = if hero == EntityTemplate::Blackfeather.as_raw() && !feint {
        pending?
    } else {
        pending.or_else(|| catalog::default_cast_message(world, *id, hero, *slot, *target))?
    };
    // ff8a37e1 #9264 and #9270 reuse the identical aim. A weapon-path
    // blink already has its own selector and must not launch a dash too.
    let dash = hero_wire::point_sub_ability(world, *id, hero, *slot, &play);
    let template = EntityTemplate::from_raw(hero)?;
    let origin = if template == EntityTemplate::Idris {
        shroudstep_origin(*id, following).unwrap_or_else(|| world.entities.position(index))
    } else {
        world.entities.position(index)
    };
    let mut batch = Vec::with_capacity(if dash.is_some() { 7 } else { 4 });
    let stops_walk = stops_walk(template, *slot) && walked_into_cast(world, index);
    if stops_walk {
        batch.push(crate::replication::slots::point_move::stop(
            world, *id, origin,
        ));
    }
    if let (true, CastTarget::Entity(victim)) = (feint, *target) {
        // 8454884c #7094..99 vs #9072..75. Only the hero adds global sight.
        batch.push(play);
        batch.push(Message::position(
            super::super::wire_id(*id),
            origin.x,
            origin.y,
        ));
        if world.entities.gameplay_index(victim).is_some_and(|i| {
            matches!(
                world.entities[i].kind,
                halcyon_sim::Kind::Hero | halcyon_sim::Kind::Tower | halcyon_sim::Kind::Crystal
            )
        }) {
            hero_wire::field::global_sight(*id, state, &mut batch);
        } else {
            hero_wire::field::reveal(*id, state, &mut batch);
        }
        return Some(Play {
            stops_walk,
            messages: batch,
        });
    }
    for message in std::iter::once(play).chain(dash) {
        let reveal = hero_wire::cast_start_reveals(template, &message);
        batch.push(message);
        // The post-play origin is independent of the optional pre-play
        // stop. Idris anchors both Shroudstep and its dash at the
        // same departure point (ff8a37e1 #27552..54 and #27559..61).
        if reveal && matches!(template, EntityTemplate::Lance | EntityTemplate::Idris) {
            hero_wire::field::reveal_cast(*id, origin, state, &mut batch);
        } else if template == EntityTemplate::Blackfeather && *slot == AbilitySlot::B {
            // Sight comes from the simulation. On a hero hit the Slash
            // Barrier group in aral_contacts::blackfeather supplies its
            // own origin. A missed thrust still needs the same anchor.
            if !world
                .active_actor_buffs(*id)
                .iter()
                .any(|buff| buff.kind == halcyon_sim::SimBuffKind::Barrier && buff.source == *id)
            {
                batch.push(Message::position(
                    super::super::wire_id(*id),
                    origin.x,
                    origin.y,
                ));
            }
        } else if reveal {
            hero_wire::field::reveal(*id, state, &mut batch);
        }
    }
    Some(Play {
        stops_walk,
        messages: batch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::messages::surface_point;
    use crate::{Opcode, Room, RoomPhase, Rooms, abilities, transport::Delivery};
    use halcyon_protocol::{ActorResource, PlayPointAbilityBody, ResourceChange};
    use halcyon_sim::{Command, Position, TICK_HZ};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .map(|mut m| {
                // Match ARAL live.vgr and the final transport boundary.
                m.pad_transport_body();
                m
            })
            .collect()
    }

    fn with_hero(name: &str, run: impl FnOnce(&mut Room, &mut mpsc::Receiver<Delivery>)) {
        let data = halcyon_data::GameData::builtin();
        let rooms = Rooms::new(
            "127.0.0.1".parse().unwrap(),
            "127.0.0.1".into(),
            1,
            Some(std::sync::Arc::clone(data)),
        );
        let match_id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                mode: "casual_aral".into(),
                teams: vec![0, 1, 0, 1, 0, 1],
                difficulty: None,
                talent_levels: Vec::new(),
            })
            .unwrap();
        let shared = rooms.room(match_id).unwrap();
        let mut room = shared.lock().unwrap();
        let (tx, mut rx) = mpsc::channel(128);
        let player = room.players[0];
        room.attach(player, tx, watch::channel(false).0).unwrap();
        for frame in [
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            Message::known(Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
            Message::known(Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            room.seats[0].preamble.observe(&frame, 1500);
        }
        room.seats[0].world_actor_written = true;
        room.phase(RoomPhase::Running);
        room.world.select_hero(0, name, data).unwrap();
        room.picks[0].name = name.into();
        // An ARAL roll can give the target a passive that resists the
        // tested control effect. Keep its kit fixed for the wire trace.
        room.world.select_hero(1, "Ringo", data).unwrap();
        room.picks[1].name = "Ringo".into();
        room.world.enable_builtin_hero_kits();
        room.world.tick = 40 * TICK_HZ;
        room.world.entities.set_position(0, Position::default());
        room.world
            .entities
            .set_position(1, Position { x: 3., y: 0. });
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        room.replicate(&[]);
        drain(&mut rx);
        run(&mut room, &mut rx);
    }

    fn release(room: &mut Room, slot: AbilitySlot, target: CastTarget) -> Vec<Event> {
        room.world
            .command(1, Command::Cast { slot, target })
            .unwrap();
        for _ in 0..TICK_HZ {
            let events = room.world.step();
            if events.iter().any(|e| {
                matches!(e,
                Event::Combat(CombatEvent::CastReleased {source: 1, slot: s, ..}) if *s == slot)
            }) {
                return events;
            }
        }
        panic!("missing release {slot:?}");
    }

    fn is_debit(message: &Message) -> bool {
        ResourceChange::read(message).is_some_and(|r| {
            r.actor == 1500 && r.resource() == ActorResource::SecondaryResource && r.value < 0.
        })
    }

    #[tokio::test]
    async fn aral_blackfeather_feint_pays_once_and_refunds_only_on_landing() {
        use halcyon_protocol::{BuffDefinition as Def, Fields, RequestTargetAbilityBody};
        abilities::aral_input_tests::aral(EntityTemplate::Blackfeather, |room, rx| {
            room.world.entities.set_ability_ranks(0, [3, 1, 0]);
            room.world
                .entities
                .set_position(1, Position { x: 5., y: 4. });
            room.receive(
                0,
                0,
                RequestTargetAbilityBody {
                    target: 1501,
                    selector: 0,
                }
                .encode_padded(),
            )
            .unwrap();
            let mut frames = Vec::new();
            for _ in 0..TICK_HZ {
                room.tick();
                frames.extend(drain(rx));
            }
            let focus: Vec<_> = frames
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    let c = ResourceChange::read(m)?;
                    (c.actor == 1500
                        && c.resource() == ActorResource::SecondaryResource
                        && c.value != 1.)
                        .then_some((i, c.value))
                })
                .collect();
            let plays: Vec<_> = frames
                .iter()
                .enumerate()
                .filter_map(|(i, m)| m.is(Opcode::PlayTargetAbility).then_some(i))
                .collect();
            let grants: Vec<_> = frames
                .iter()
                .enumerate()
                .filter_map(|(i, m)| match m.fields() {
                    Ok(Fields::BuffApplication(b)) if b.prefix.source == 1500 => {
                        Some((i, b.prefix.target, b.prefix.definition))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                focus.iter().map(|(_, v)| *v).collect::<Vec<_>>(),
                [-50., 10.],
                "{plays:?} {grants:?}"
            );
            assert_eq!(plays, [focus[0].0 + 1]);
            assert!(frames[plays[0] + 1].is(Opcode::MoveToCorrection));
            let [mark, impact, speed] = [
                Def::BlackfeatherHeartThrob,
                Def::BlackfeatherAImpactEffect,
                Def::BlackfeatherSpeedBoost,
            ]
            .map(|def| {
                let matches: Vec<_> = grants.iter().filter(|g| g.2 == def.as_raw()).collect();
                assert_eq!(matches.len(), 1, "{def:?} {grants:?}");
                matches[0].0
            });
            assert!(
                plays[0] < focus[1].0 && focus[1].0 < mark && mark < impact && impact < speed,
                "{focus:?} {grants:?}"
            );
            assert!(frames[speed + 1].is(Opcode::ModifyCooldown));
            assert!(room.seats[0].native_abilities.catalog_cast.is_none());
        });
    }

    #[tokio::test]
    async fn aral_native_blackfeather_spends_focus_once_before_the_accepted_point_play() {
        use halcyon_protocol::RequestPointAbilityBody;

        // On Point (8454884c #7282) and Rose Offensive (2f7085e8 #22250).
        for (selector, cost) in [(1, 60.), (2, 45.)] {
            abilities::aral_input_tests::aral(EntityTemplate::Blackfeather, |room, rx| {
                room.world.entities.set_ability_ranks(0, [1; 3]);
                let request = RequestPointAbilityBody {
                    coordinates: [5., 0.125, 4.],
                    selector,
                }
                .encode_padded();
                room.receive(0, 0, request).unwrap();
                let pending = &room.seats[0].native_abilities.catalog_cast;
                let mut expected = pending.as_ref().unwrap().reply.clone();
                expected.pad_transport_body();
                let mut frames = Vec::new();
                for _ in 0..TICK_HZ {
                    room.tick();
                    frames.extend(drain(rx));
                }
                let actions: Vec<_> = frames
                    .iter()
                    .filter(|m| {
                        is_debit(m)
                            || (m.is(Opcode::PlayPointAbility)
                                && PlayPointAbilityBody::read_body(&m.body)
                                    .is_ok_and(|p| p.actor == 1500))
                    })
                    .collect();
                assert_eq!(actions.len(), 2, "{selector}: {actions:?}");
                assert!(is_debit(actions[0]), "{selector}: {actions:?}");
                assert_eq!(ResourceChange::read(actions[0]).unwrap().value, -cost);
                assert_eq!(*actions[1], expected);
                assert!(room.seats[0].native_abilities.catalog_cast.is_none());
            });
        }
    }

    #[tokio::test]
    async fn aral_stamina_plays_follow_one_actual_debit_before_movement() {
        // ff8a37e1 #6036, #5846 and #30893, and Idris #9262..9270.
        for (hero, slot, rank, bits, selectors) in [
            ("Lance", AbilitySlot::A, 1, 0xc1f0_0000_u32, &[0][..]),
            ("Lance", AbilitySlot::B, 1, 0xc1f0_0000, &[1]),
            ("Lance", AbilitySlot::C, 1, 0xc1c8_0000, &[2]),
            ("Lance", AbilitySlot::C, 2, 0xc1a0_0000, &[2]),
            ("Idris", AbilitySlot::A, 1, 0xc28c_0000, &[0, 1]),
        ] {
            with_hero(hero, |room, rx| {
                room.world.entities.set_ability_ranks(0, [1, 1, rank]);
                let target = CastTarget::Point(Position { x: 3., y: 0. });
                let plan = room.world.preview_cast(1, slot, target).unwrap();
                room.world
                    .command(1, Command::Cast { slot, target })
                    .unwrap();
                let mut frames = Vec::new();
                let first_tick = room.world.tick + 1;
                for tick in first_tick..=plan.release_tick.max(first_tick) {
                    let events = room.world.step();
                    abilities::publish_before_impacts(room, &events);
                    room.replicate(&events);
                    abilities::publish(room, &events);
                    let batch = drain(rx);
                    if hero == "Lance" && slot == AbilitySlot::B {
                        assert_eq!(batch.iter().any(is_debit), tick == first_tick);
                        assert_eq!(
                            batch.iter().any(|m| m.is(Opcode::PlayPointAbility)),
                            tick == first_tick
                        );
                    }
                    frames.extend(batch);
                }
                let debits: Vec<_> = frames
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| is_debit(m))
                    .collect();
                assert_eq!(debits.len(), 1);
                let (index, debit) = debits[0];
                assert_eq!(&debit.body[4..8], &bits.to_be_bytes());
                assert_eq!(&debit.body[8..], &[3, 0, 1, 0, 0, 0]);
                use halcyon_protocol::{BuffDefinition, Fields};
                let applied = |id: BuffDefinition| {
                    frames
                        .iter()
                        .enumerate()
                        .filter_map(|(pos, m)| {
                            let Ok(Fields::BuffApplication(b)) = m.fields() else {
                                return None;
                            };
                            (b.prefix.definition == id.as_raw() && b.prefix.source == 1500)
                                .then_some((pos, b.prefix))
                        })
                        .collect::<Vec<_>>()
                };
                let reveals = applied(BuffDefinition::Revealed);
                let revealing = slot != AbilitySlot::C;
                assert_eq!(reveals.len(), if revealing { selectors.len() } else { 0 });
                assert!(
                    reveals
                        .windows(2)
                        .all(|pair| pair[0].1.instance != pair[1].1.instance)
                );
                let mut actual = Vec::new();
                let mut next = index + 1;
                for (j, message) in frames.iter().enumerate() {
                    if message.is(Opcode::PlayPointAbility) {
                        let play = PlayPointAbilityBody::read_body(&message.body).unwrap();
                        if play.actor == 1500 {
                            if actual.is_empty() {
                                assert_eq!(j, next);
                            } else {
                                assert!(j >= next);
                            }
                            next = j + 1;
                            if revealing {
                                assert!(frames[next].is(Opcode::MoveToCorrection));
                                let p =
                                    halcyon_protocol::PositionBody::read_body(&frames[next].body)
                                        .unwrap();
                                assert_eq!((p.actor, p.x, p.y), (1500, 0., 0.));
                                next += 1;
                                let (pos, grant) = reveals[actual.len()];
                                assert_eq!(pos, next);
                                assert!(frames[pos].is(Opcode::ApplyBuffCompact));
                                assert_eq!((grant.target, grant.duration_bits), (1500, 0x4066));
                                next += 1;
                            }
                            let reach = if hero == "Lance" && slot == AbilitySlot::A {
                                4.5
                            } else {
                                3.
                            };
                            let aim = Position { x: reach, y: 0. };
                            assert_eq!(play.coordinates, surface_point(&room.world, aim));
                            actual.push(play.selector);
                        }
                    }
                    if message.is(Opcode::AutoMoveTo)
                        && message.body.starts_with(&1500_u32.to_be_bytes())
                    {
                        assert_eq!(actual, selectors);
                        assert!(j >= next);
                    }
                }
                assert_eq!(actual, selectors);
                if hero == "Lance" {
                    let pauses = applied(BuffDefinition::LanceStaminaPause);
                    if slot == AbilitySlot::B {
                        assert!(pauses.is_empty());
                        assert_eq!(applied(BuffDefinition::LanceGuard).len(), 1);
                    } else {
                        let dash = frames
                            .iter()
                            .position(|m| m.forced_move().is_some_and(|d| d.actor == 1500))
                            .unwrap();
                        assert_eq!(pauses.len(), 1);
                        assert!(index + 1 < pauses[0].0 && pauses[0].0 < dash);
                        assert_eq!(
                            pauses[0].1.duration_bits,
                            if slot == AbilitySlot::A {
                                0x4033
                            } else {
                                0x3f99
                            }
                        );
                        if slot == AbilitySlot::A {
                            let markers = applied(BuffDefinition::LanceALandingIndicator);
                            assert_eq!(markers.len(), 1);
                            assert_eq!(markers[0].1.duration_bits, 0xbc00);
                            assert!(index + 1 < markers[0].0 && markers[0].0 < pauses[0].0);
                        } else {
                            assert!(
                                applied(BuffDefinition::LanceEmpoweredAutoattackAvailable)
                                    .is_empty()
                            );
                        }
                    }
                }
            });
        }
    }

    #[tokio::test]
    async fn aral_lance_hits_before_root_and_replaces_the_previous_stamina_pause() {
        use halcyon_protocol::{BuffDefinition, Fields, ImpactBody};
        with_hero("Lance", |room, rx| {
            let target = CastTarget::Point(Position { x: 3., y: 0. });
            let cast = release(room, AbilitySlot::A, target);
            let applied = |m: &Message, definition: BuffDefinition| match m.fields() {
                Ok(Fields::BuffApplication(b))
                    if b.prefix.definition == definition.as_raw() && b.prefix.source == 1500 =>
                {
                    Some(b.prefix)
                }
                _ => None,
            };
            room.replicate(&cast);
            let pause = drain(rx)
                .iter()
                .find_map(|m| applied(m, BuffDefinition::LanceStaminaPause))
                .unwrap();
            for elapsed in 1..=16 {
                let events = room.world.step();
                room.replicate(&events);
                let frames = drain(rx);
                let root = frames.iter().position(|m| {
                    applied(m, BuffDefinition::LanceImmobilize).is_some_and(|b| b.target == 1501)
                });
                assert_eq!(root.is_some(), elapsed == 14);
                if let Some(root) = root {
                    assert!(frames[..root].iter().any(|m| m.is(Opcode::HealthImpact)
                        && ImpactBody::read_body(&m.body).is_ok_and(|b| b.source == 1500
                            && b.target == 1501
                            && b.operand < 0.)));
                }
            }
            let roll = release(room, AbilitySlot::C, target);
            room.replicate(&roll);
            let frames = drain(rx);
            let cancelled = frames
                .iter()
                .position(|m| {
                    m.is(Opcode::CancelBuff)
                        && m.buff_mutation()
                            .is_some_and(|b| b.instance == pause.instance)
                })
                .unwrap();
            let replacement = frames
                .iter()
                .position(|m| {
                    applied(m, BuffDefinition::LanceStaminaPause)
                        .is_some_and(|b| b.duration_bits == 0x3f99)
                })
                .unwrap();
            let dash = frames
                .iter()
                .position(|m| m.forced_move().is_some_and(|d| d.actor == 1500))
                .unwrap();
            assert!(cancelled < replacement && replacement < dash);
        });
    }

    #[tokio::test]
    async fn aral_stamina_reconciles_hidden_spending_without_replaying_the_cast() {
        with_hero("Idris", |room, rx| {
            let initial = room.world.kit_resource(1);
            let mut events = release(
                room,
                AbilitySlot::A,
                CastTarget::Point(Position { x: 3., y: 0. }),
            );
            room.visible[0].remove(&1);
            room.replicate(&events);
            let frames = drain(rx);
            assert!(!frames.iter().any(|m| m.is(Opcode::PlayPointAbility)));
            assert!(room.visible[0].contains(&1));
            let changes: Vec<_> = frames
                .iter()
                .filter_map(ResourceChange::read)
                .filter(|r| r.actor == 1500 && r.resource() == ActorResource::SecondaryResource)
                .map(|r| (r.set_mode, r.flags, r.value))
                .collect();
            assert_eq!(changes, [(0, [1, 0], room.world.kit_resource(1) - initial)]);
            let i = events
                .iter()
                .position(|e| {
                    matches!(e, Event::Progression(
                ProgressionEvent::SecondaryResource { id: 1, delta, .. }) if *delta < 0.)
                })
                .unwrap();
            assert!(
                after_debit(&room.world, &mut room.ability_wire, &room.seats, &events, i).is_some()
            );
            for (id, delta) in [(2, -70.), (1, 0.5)] {
                events[i] = ProgressionEvent::SecondaryResource {
                    origin: halcyon_sim::SecondaryOrigin::Effect,
                    id,
                    current: 30.,
                    max: 100.,
                    delta,
                }
                .into();
                assert!(
                    after_debit(&room.world, &mut room.ability_wire, &room.seats, &events, i)
                        .is_none()
                );
            }
        });
    }

    #[tokio::test]
    async fn aral_idris_attachment_and_leap_require_distinct_visible_releases_without_debits() {
        with_hero("Idris", |room, rx| {
            let attach = release(room, AbilitySlot::C, CastTarget::Entity(2));
            room.visible[0].remove(&2);
            abilities::publish_before_impacts(room, &attach);
            assert!(drain(rx).is_empty());
            room.visible[0].insert(2);
            abilities::publish_before_impacts(room, &attach);
            room.replicate(&attach);
            let frames = drain(rx);
            assert!(!frames.iter().any(is_debit));
            let plays: Vec<_> = frames
                .iter()
                .filter(|m| m.is(Opcode::PlayTargetAbility))
                .collect();
            assert_eq!(plays.len(), 1);
            // ff8a37e1 #25290, actor 1500 attaches to actor 1501.
            assert_eq!(
                plays[0].body[..],
                [0, 0, 5, 220, 0, 0, 5, 221, 4, 0, 0, 0, 0, 0]
            );
            // Pre Blink Delay and Post Blink Delay each take 0.2 s.
            for _ in 0..2 * TICK_HZ / 5 {
                let events = room.world.step();
                room.replicate(&events);
            }
            drain(rx);
            let leap = release(
                room,
                AbilitySlot::C,
                CastTarget::Point(Position { x: 4., y: 0. }),
            );
            let expiry: Vec<_> = leap
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        Event::Combat(CombatEvent::AbilityOverrideChanged { stage: 0, .. })
                    )
                })
                .cloned()
                .collect();
            assert!(!expiry.is_empty());
            abilities::publish_before_impacts(room, &expiry);
            assert!(drain(rx).is_empty());
            abilities::publish_before_impacts(room, &leap);
            room.replicate(&leap);
            let frames = drain(rx);
            assert!(!frames.iter().any(is_debit));
            let plays: Vec<_> = frames
                .iter()
                .filter(|m| m.is(Opcode::PlayPointAbility))
                .collect();
            assert_eq!(plays.len(), 1);
            let play = PlayPointAbilityBody::read_body(&plays[0].body).unwrap();
            assert_eq!(
                (play.actor, play.selector, play.coordinates),
                (
                    1500,
                    5,
                    surface_point(&room.world, Position { x: 4., y: 0. })
                )
            );
        });
    }

    #[tokio::test]
    async fn lance_landing_indicator_ends_with_its_destroy_alone() {
        // ff8a37e1 (25/25) and b98d3255 (9/9): 040B closes the actor and its 753.
        use halcyon_protocol::{BuffDefinition, Fields};
        with_hero("Lance", |room, rx| {
            room.world
                .command(
                    1,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: CastTarget::Point(Position { x: 3., y: 0. }),
                    },
                )
                .unwrap();
            let mut frames = Vec::new();
            for _ in 0..3 * TICK_HZ {
                let events = room.world.step();
                abilities::publish_before_impacts(room, &events);
                room.replicate(&events);
                abilities::publish(room, &events);
                frames.extend(drain(rx));
            }
            let markers: Vec<_> = frames
                .iter()
                .filter_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(b))
                        if b.prefix.definition
                            == BuffDefinition::LanceALandingIndicator.as_raw() =>
                    {
                        Some(b.prefix)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(markers.len(), 1);
            let actor = markers[0].target.to_be_bytes();
            let ends = |opcode| {
                frames
                    .iter()
                    .filter(|m| m.is(opcode) && m.body.starts_with(&actor))
                    .count()
            };
            assert_eq!(ends(Opcode::DestroyEntity), 1);
            assert_eq!(ends(Opcode::CancelBuff), 0);
        });
    }
}

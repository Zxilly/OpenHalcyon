//! Timers witnessed before fog and damage delivered either side of a barrier grant.
use super::*;

fn protection(def: Def, boundary: Boundary) {
    let mut d = Duel::new(SoloBotsFold, "Magnus", 2.);
    let mut history = d.seat.history.clone();
    let id = match def {
        Def::Ace => 6633,
        Def::SpawnStageMatchStartShoppingDelay => 2251,
        Def::TalentBonusDefense => 24197,
        _ => unreachable!(),
    };
    let grant = if def == Def::SpawnStageMatchStartShoppingDelay {
        BuffApplication::shopping_delay(ENEMY, id, 10.)
            .to_message()
            .unwrap()
    } else {
        apply_buff(ENEMY, ENEMY, id, def, 10.).unwrap()
    };
    history.push((701, vec![grant]));
    hide(&mut d);
    history.push(d.seat.history.last().unwrap().clone());
    // Refresh while masked. A reveal next to the renewal must not leak through the opening.
    history.push((
        804,
        vec![
            if def == Def::SpawnStageMatchStartShoppingDelay {
                BuffApplication::shopping_delay(ENEMY, id, 10.)
                    .to_message()
                    .unwrap()
            } else {
                mutation(ENEMY, id, BuffChange::Duration(10.))
            },
            apply_buff(ENEMY, ENEMY, 24198, Def::Revealed, 2.2).unwrap(),
        ],
    ));
    if boundary == Boundary::Cancelled {
        history.push((805, vec![mutation(ENEMY, id, BuffChange::Cancel)]));
    }
    let tick = if boundary == Boundary::Expired {
        1005
    } else {
        824
    };
    let r = d.seat.room.lock().unwrap();
    assert!(!r.world.visible_index(r.world.entities[0].team, d.enemy));
    let opening = keyframe::Snapshot::capture(&r, 0, tick).render_timeline(&history);
    let mut model = WireClientModel::default();
    model.ingest(&opening, tick);
    assert!(active(&model, ENEMY, Def::Revealed).is_none());
    let grants: Vec<_> = opening
        .iter()
        .filter_map(application)
        .filter(|g| g.target == ENEMY && g.definition == def.as_raw())
        .collect();
    if boundary == Boundary::Running {
        assert_eq!(grants.len(), 1);
        let g = active(&model, ENEMY, def).unwrap();
        if def == Def::SpawnStageMatchStartShoppingDelay {
            assert_eq!(g.wire_instance, id);
            assert_eq!(g.expires, None);
            assert_eq!(g.extras.unwrap().words, [9f32.to_bits(), 0, 0, 0]);
            assert_eq!(
                grants[0].duration_bits,
                BuffApplication::INFINITE_DURATION_BITS
            );
        } else {
            assert_eq!((g.wire_instance, g.expires), (id, Some(1004)));
            assert_eq!(grants[0].duration_bits, 0x4880);
        }
        model.ingest(&[mutation(ENEMY, id, BuffChange::Cancel)], tick + 1);
    } else {
        assert!(grants.is_empty());
    }
    assert!(active(&model, ENEMY, def).is_none());
}

macro_rules! masked {
    ($name:ident,$def:ident) => {
        mod $name {
            use super::*;
            #[tokio::test]
            async fn refreshed() {
                protection(Def::$def, Boundary::Running)
            }
            #[tokio::test]
            async fn cancelled() {
                protection(Def::$def, Boundary::Cancelled)
            }
            #[tokio::test]
            async fn deadline() {
                protection(Def::$def, Boundary::Expired)
            }
        }
    };
}
masked!(ace, Ace);
masked!(defense, TalentBonusDefense);
masked!(shopping, SpawnStageMatchStartShoppingDelay);

// Rise +1429 tick 33973. The turret hit damages HP between expiry of
// Tony's old shield and the grant consumed by the Idris pulse.
#[test]
fn turret_then_shimmer() {
    const TONY: u32 = 1506;
    let mut spawn = HeroSpawnBody::new(EntityTemplate::Tony.as_raw().into(), 0, TONY, 1, 16);
    spawn.hp = 1816.4854;
    spawn.max_hp = 2000.;
    spawn.barrier = 278.05493;
    let change = |value| {
        ResourceChange {
            actor: TONY,
            index: ActorResource::Barrier.raw(),
            value,
            set_mode: 0,
            flags: [1, 0],
        }
        .message()
    };
    let stream = [
        change(-278.05493),
        Message::health_impact(TONY, 2007, -108.596016, 5, 3, 0),
        change(432.),
        Message::health_impact(TONY, 1507, -73.16821, 10, 1, 0),
    ];
    for split in 0..=stream.len() {
        let mut client = WireClientModel {
            solo_rise: true,
            ..Default::default()
        };
        client.ingest(&[spawn.encode()], 33972);
        client.ingest(&stream[..split], 33973);
        let actor = &client.actors[&TONY];
        assert_eq!(
            actor.hp,
            if split < 2 {
                1816.4854
            } else {
                1816.4854 - 108.596016
            }
        );
        assert_eq!(
            actor.barrier,
            [278.05493, 0., 0., 432., 432. - 73.16821][split]
        );
        client.ingest(&stream[split..], 33973);
        let actor = &client.actors[&TONY];
        assert_eq!(
            (actor.hp, actor.barrier),
            (1816.4854 - 108.596016, 432. - 73.16821)
        );
    }
}

// The same attacker can be revealed locally without publishing team sight.
// Retain the original wire handles through contact, including a delayed shot.
async fn release_sight(path: Route, id: &str, selector: u8, outer: bool) {
    let (seat, start) = if outer {
        crate::transport::micro_trace_tests::stationary_owner_control(id)
    } else {
        replay_client(id)
    };
    let mut d = Duel {
        seat,
        source: 1,
        victim: 6,
        enemy: 5,
    };
    let mut releases = Vec::new();
    let mut grants = Vec::new();
    for (tick, b) in &d.seat.history[start..] {
        for (i, m) in b.iter().enumerate() {
            if m.is(Opcode::PlayTargetAbility) {
                let p = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                if p.actor == OWNER {
                    releases.push((*tick, i, p.selector));
                }
            }
            if let Some(g) = application(m)
                && g.target == OWNER
                && matches!(g.definition, 61 | 66)
            {
                assert_eq!((g.source, g.duration_bits), (OWNER, 0x4066));
                assert!(m.is(Opcode::ApplyBuffCompact));
                grants.push((*tick, i, g.definition, g.instance));
            }
        }
    }
    assert_eq!(releases.len(), 1);
    let (tick, mut i, hand) = releases[0];
    if id == "rise_inara_outer_26170" {
        assert_eq!(batch(&d.seat, tick)[i + 1], Message::position(1500, 0., 0.));
        i += 1;
    }
    assert_eq!(hand, selector);
    assert_eq!(grants.len(), if outer { 2 } else { 1 });
    assert_eq!(grants[0], (tick, i + 1, 61, grants[0].3));
    if outer {
        assert_eq!(grants[1], (tick, i + 2, 66, grants[1].3));
        assert_ne!(grants[0].3, grants[1].3);
    }
    let (_, m) = view(&mut d, path).await;
    for def in [Def::Revealed, Def::GloballyVisible] {
        let g = active(&m, OWNER, def);
        if def == Def::GloballyVisible && (!outer || matches!(path, Reconnect | Observer)) {
            assert!(g.is_none());
        } else {
            let g = g.unwrap();
            assert_eq!(g.prefix.source, OWNER);
            assert_eq!(g.expires, Some(tick + 44));
            assert_ne!(g.wire_instance, 0);
            if matches!(path, Live | Seek) {
                assert_eq!(
                    g.prefix.instance,
                    grants[usize::from(def == Def::GloballyVisible)].3
                );
            }
        }
    }
}

macro_rules! sights {
    ($($name:ident => ($id:literal,$hand:literal,$outer:literal)),+ $(,)?)=>{
        $(async fn $name(path: Route){release_sight(path,$id,$hand,$outer).await;})+
        delivery_routes!($($name),+);
    }
}
sights!(
    bear => ("rise_tony_big_bear_14107",11,false),
    treant => ("rise_tony_crystal_treant_19387",10,false),
    skye_outer => ("rise_skye_outer_16393",14,true),
    alpha_outer => ("rise_alpha_outer_28778",10,true),
    inara_outer => ("rise_inara_outer_26170",10,true),
);

// c65272bb. Tony receives the attacker's stop and release without the
// owner's position anchor. Pin the actor separately from the viewing seat.
mod bot_turrets {
    use super::*;

    async fn release(path: Route, id: &str, index: usize, hero: EntityTemplate, hand: u8) {
        let (seat, start) = replay_client(id);
        let source = {
            let r = seat.room.lock().unwrap();
            assert_eq!(r.world.entities[0].type_id, EntityTemplate::Tony.as_raw());
            let bot = &r.world.entities[index];
            assert!(bot.bot);
            assert_eq!(bot.type_id, hero.as_raw());
            bot.id
        };
        let actor = u32::from(wire_id(source));
        let mut d = Duel {
            seat,
            source,
            victim: 1,
            enemy: 0,
        };
        let mut releases = Vec::new();
        for (tick, batch) in &d.seat.history[start..] {
            for (i, m) in batch.iter().enumerate() {
                if m.is(Opcode::PlayTargetAbility) {
                    let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                    if play.actor != actor {
                        continue;
                    }
                    assert_eq!(play.selector, hand);
                    if hero != EntityTemplate::Alpha {
                        assert!(batch[i - 1].is(Opcode::StopActor));
                        let stop = StopActorBody::read_exact_or_padded(&batch[i - 1].body).unwrap();
                        assert_eq!(stop.actor, actor);
                    }
                    let pair = [&batch[i + 1], &batch[i + 2]];
                    let grants = pair.map(|m| {
                        assert!(m.is(Opcode::ApplyBuffCompact));
                        application(m).unwrap()
                    });
                    for (g, def) in grants.iter().zip([61, 66]) {
                        assert_eq!(
                            (g.source, g.target, g.definition, g.duration_bits),
                            (actor, actor, def, 0x4066)
                        );
                    }
                    assert_ne!(grants[0].instance, grants[1].instance);
                    releases.push((*tick, grants));
                }
            }
        }
        assert_eq!(releases.len(), 1);
        let (tick, grants) = releases[0];
        let (_, model) = view(&mut d, path).await;
        for (grant, def) in grants
            .into_iter()
            .zip([Def::Revealed, Def::GloballyVisible])
        {
            let actual = active(&model, actor, def);
            if matches!(path, Reconnect | Observer) && def == Def::GloballyVisible {
                assert!(actual.is_none());
            } else {
                let active = actual.unwrap_or_else(|| panic!("{id} {path:?} {def:?}"));
                // Five ticks after Varya's release a new scene rounds the
                // remaining 39/20 s to binary16 (1.9501953125). The client
                // rounds that up to 40 ticks. Seek subtracts 0.25 from the
                // original binary16 grant (2.19921875) and keeps 39 ticks.
                let end = if hero == EntityTemplate::Varya {
                    assert_eq!(d.tick(), tick + 5);
                    let (bits, end) = match path {
                        Live => (0x4066, tick + 44),
                        Seek => (0x3fcc, tick + 44),
                        Reconnect | Observer => (0x3fcd, tick + 45),
                    };
                    assert_eq!(active.prefix.duration_bits, bits);
                    end
                } else {
                    tick + 44
                };
                assert_eq!((active.prefix.source, active.expires), (actor, Some(end)));
                assert_ne!(active.wire_instance, 0);
                if matches!(path, Live | Seek) {
                    assert_eq!(active.prefix.instance, grant.instance);
                }
            }
        }
    }

    async fn inara(path: Route) {
        release(path, "rise_inara_outer_26170", 2, EntityTemplate::Inara, 10).await;
    }
    async fn varya(path: Route) {
        release(path, "rise_varya_outer_19254", 4, EntityTemplate::Varya, 14).await;
    }
    async fn skye(path: Route) {
        release(path, "rise_skye_outer_16393", 5, EntityTemplate::Skye, 14).await;
    }
    async fn alpha(path: Route) {
        release(path, "rise_alpha_outer_28778", 3, EntityTemplate::Alpha, 10).await;
    }
    delivery_routes!(inara, varya, skye, alpha);
}

//! Inara in ARAL 02. Item templates, levels and ranks come from the trace.
use super::*;
use halcyon_protocol::{
    ActorBounceBody, AttributeChange, BuffDefinition as Def, BuffPrefix, CancelAbilityBody,
    GrantAbilityBody, ImpactBody, ItemGrantBody, LevelUpBody, PlayTargetAbilityBody, StopActorBody,
};
use halcyon_sim::BasicItem;

mod dance;
mod rally;

type Samples = BTreeMap<usize, Message>;
const INARA: u32 = 1503;
const AMAEL: u32 = 1500;
const RANGED: u32 = 7881;
const TANK: u32 = 8493;

fn samples() -> Samples {
    fixtures::indexed(include_str!("../../../modes/aral/fixtures/inara_kick.tsv"))
        .map(|(game, n, m)| {
            assert_eq!(game, 2);
            (n, m)
        })
        .collect()
}

use halcyon_protocol::{EquippedTalent, TalentSelection};
use std::num::NonZeroU8;

const CASTER: usize = 3;
const TALENT: &str = "Talent_Inara_TalentA";

fn primary_samples() -> Samples {
    let mut f = samples();
    for (game, n, m) in
        fixtures::indexed(include_str!("../../../modes/aral/fixtures/inara_dance.tsv"))
    {
        assert_eq!(game, 2);
        if let Some(other) = f.insert(n, m.clone()) {
            assert_eq!(other, m);
        }
    }
    f
}

fn lineup(r: &mut Room, f: &Samples) -> mpsc::Receiver<Delivery> {
    let data = GameData::builtin();
    for (seat, template) in [925, 275, 260, 440, 249, 243].into_iter().enumerate() {
        let name = EntityTemplate::from_raw(template)
            .unwrap()
            .hero_id()
            .unwrap();
        r.world.select_hero(seat, name, data).unwrap();
    }
    r.world.use_aral_lane().unwrap();
    r.phase(RoomPhase::Running);
    r.world.set_external_bot_driver(true);
    gear(r, f, CASTER);
    let equip = EquippedTalent::read_body(&f[&3455].body).unwrap();
    assert_eq!(
        (equip.actor, equip.selection, equip.level),
        (INARA, TalentSelection::Slot0, 20)
    );
    let talent = grant(&f[&3456]).unwrap();
    assert_eq!((talent.prefix.source, talent.prefix.target), (INARA, INARA));
    assert_eq!(
        Some(talent.prefix.definition),
        halcyon_data::talent_buff_definition(TALENT)
    );
    assert_eq!(talent.extras.unwrap().words[2], u32::from(equip.level));
    r.world
        .set_named_talent(
            r.world.entities[CASTER].id,
            Some((TALENT, NonZeroU8::new(equip.level).unwrap())),
            data,
        )
        .unwrap();
    take_scene(r, CASTER).1
}

fn progression(r: &mut Room, f: &Samples, play: usize) {
    for seat in [0, 1, CASTER, 4] {
        let actor = u32::from(wire_id(r.world.entities[seat].id));
        let hero_level = level(f, play, actor);
        assert_eq!(r.world.entities.level(seat), 4);
        let xp = (4..hero_level)
            .map(|lv| r.world.native_xp_required(lv).unwrap())
            .sum::<f32>();
        r.world.entities.set_xp(seat, xp);
    }
    r.world.award_mode_pace(0, 1.);
    for seat in [0, 1, CASTER, 4] {
        let actor = u32::from(wire_id(r.world.entities[seat].id));
        assert_eq!(r.world.entities.level(seat), level(f, play, actor));
    }
    r.world
        .entities
        .set_ability_ranks(CASTER, ranks(f, play, INARA));
    r.world.entities.set_energy(CASTER, 500.);
    for (_, m) in f.range(..play).filter(|(_, m)| m.is(Opcode::ActorDeath)) {
        let Fields::ActorDeath { victim, .. } = m.fields().unwrap() else {
            unreachable!()
        };
        if let Some(index) = r
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && u32::from(wire_id(e.id)) == victim)
        {
            r.world.entities.set_hp(index, 0.);
        }
    }
}

fn correction(m: &Message) -> Position {
    assert!(m.is(Opcode::MoveToCorrection));
    let p = PositionBody::read_body(&m.body).unwrap();
    Position { x: p.x, y: p.y }
}

fn gear(r: &mut Room, f: &Samples, seat: usize) {
    for m in f.values().filter(|m| m.is(Opcode::ItemGrant)) {
        let item = ItemGrantBody::read_exact_or_padded(&m.body).unwrap();
        assert_eq!(item.actor, INARA);
        equip_at_base(r, seat, BasicItem::from_template(item.item).unwrap());
    }
    let cp = [3741, 3762]
        .into_iter()
        .map(|i| AttributeChange::read(&f[&i]).unwrap().value)
        .sum::<f32>();
    assert_eq!(r.world.entities[seat].item_stats.crystal, cp);
    assert_eq!(cp, 30.);
}

fn ranks(f: &Samples, play: usize, actor: u32) -> [u8; 3] {
    let mut ranks = [0; 3];
    for (_, m) in f.range(..play).filter(|(_, m)| m.is(Opcode::GrantAbility)) {
        let grant = GrantAbilityBody::read_exact_or_padded(&m.body).unwrap();
        if grant.actor == actor {
            ranks[grant.operand as usize] += 1;
        }
    }
    ranks
}

fn level(f: &Samples, play: usize, actor: u32) -> u8 {
    4 + f
        .range(..play)
        .filter(|(_, m)| m.is(Opcode::LevelUp))
        .map(|(_, m)| LevelUpBody::read_exact_or_padded(&m.body).unwrap())
        .filter(|m| m.actor == actor)
        .map(|m| u8::try_from(m.operand).unwrap())
        .sum::<u8>()
}

fn kick_room(test: impl FnOnce(&mut Room, &mut mpsc::Receiver<Delivery>, &Samples, [usize; 2])) {
    let f = samples();
    aral_with_id(
        Uuid::from_u128(0xb98d_3255),
        EntityTemplate::Inara,
        Some(EntityTemplate::Amael),
        None,
        |r, rx| {
            gear(r, &f, 0);
            // First wave's ranged minion and the next wave's tank, 20s apart.
            r.world.tick = 18 * TICK_HZ - 1;
            advance(r, rx, 1);
            r.world.tick = 38 * TICK_HZ;
            // Let the second wave select its first order before placing both
            // minions at their stationary, observed release positions.
            advance(r, rx, 2);
            let wave = [(23116, RANGED), (25472, TANK)].map(|(n, actor)| {
                let (sample, _) = EntitySpawnBody::read_padded(&f[&n].body).unwrap();
                assert_eq!(sample.actor, actor);
                r.world
                    .entities
                    .iter()
                    .position(|e| e.team == 1 && u32::from(e.type_id) == sample.template)
                    .unwrap()
            });
            assert_eq!([INARA, AMAEL].map(|actor| level(&f, 27454, actor)), [7, 7]);
            r.world.entities.set_level(0, 4);
            for i in 0..2 {
                r.world.entities.set_xp(i, 0.);
            }
            for lv in 4..7 {
                let xp = r.world.native_xp_required(lv).unwrap();
                r.world.award_mode_pace(0, xp);
            }
            assert_eq!([0, 1].map(|i| r.world.entities.level(i)), [7, 7]);
            let ranks = ranks(&f, 27454, INARA);
            assert_eq!(ranks, [4, 1, 1]);
            r.world.entities.set_ability_ranks(0, ranks);
            r.world.entities.set_energy(0, 500.);
            for (index, sample) in [(0, 27455), (1, 27477), (wave[0], 27465), (wave[1], 27472)] {
                r.world.entities.set_order(index, Command::Stop);
                r.world
                    .entities
                    .set_position(index, correction(&f[&sample]));
                for seen in &mut r.visible {
                    seen.insert(r.world.entities[index].id);
                }
            }
            for (n, &i) in wave.iter().enumerate() {
                declare_victim(r, i, 40 + n as u8);
            }
            test(r, rx, &f, wave);
        },
    );
}

fn request(r: &mut Room, input: &Message) {
    let reply = r.receive(0, 0, input.clone()).unwrap();
    assert_eq!(reply, std::slice::from_ref(input));
    assert!(r.seats[0].native_abilities.catalog_cast.is_some());
}

/// Remap only room-local actor and effect IDs. Compare all fields, the
/// encoded widths and transport padding, including the extended 043F.
fn check_packet(actual: &Message, sample: &Message, actors: [u32; 4], n: usize) {
    let remap = |id| {
        actors[[INARA, AMAEL, RANGED, TANK]
            .iter()
            .position(|&a| a == id)
            .unwrap()]
    };
    check_mapped(actual, sample, remap, n);
}

fn check_mapped(actual: &Message, sample: &Message, remap: impl Fn(u32) -> u32, n: usize) {
    let mut live = actual.clone();
    live.pad_transport_body();
    assert_eq!(
        (live.opcode, live.body.len()),
        (sample.opcode, sample.body.len()),
        "#{n}"
    );
    let mut expected = match sample.known_opcode().unwrap() {
        Opcode::ModifyActorResource => {
            let mut change = ResourceChange::read(sample).unwrap();
            change.actor = remap(change.actor);
            change.message()
        }
        Opcode::PlayPointAbility => {
            let mut play = PlayPointAbilityBody::read_exact_or_padded(&sample.body).unwrap();
            play.actor = remap(play.actor);
            play.encode_padded()
        }
        Opcode::PlayTargetAbility => {
            let mut play = PlayTargetAbilityBody::read_exact_or_padded(&sample.body).unwrap();
            play.actor = remap(play.actor);
            if play.target != u32::MAX {
                play.target = remap(play.target);
            }
            play.encode_padded()
        }
        Opcode::ActorDeath => {
            let Fields::ActorDeath { victim, source, .. } = sample.fields().unwrap() else {
                unreachable!()
            };
            Message::actor_death(remap(victim), remap(source))
        }
        Opcode::HealthImpact => {
            let hit = ImpactBody::read_body(&sample.body).unwrap();
            Message::health_impact(
                remap(hit.target),
                remap(hit.source),
                hit.operand,
                hit.word,
                hit.byte,
                hit.flag,
            )
        }
        Opcode::StopActor => {
            let mut stop = StopActorBody::read_exact_or_padded(&sample.body).unwrap();
            stop.actor = remap(stop.actor);
            stop.encode_padded()
        }
        Opcode::MoveToCorrection => {
            let mut pos = PositionBody::read_body(&sample.body).unwrap();
            if n == 27517 {
                let landed = correction(&live);
                // The wall edge matches. The along-edge component differs.
                assert!((pos.y - landed.y).abs() < 0.00001 && (pos.x - landed.x).abs() < 0.06);
                pos.x = landed.x;
            }
            Message::position(remap(pos.actor).try_into().unwrap(), pos.x, pos.y)
        }
        Opcode::AutoMoveTo => {
            let mut movement = sample.forced_move().unwrap();
            let sent = live.forced_move().unwrap();
            for (axis, (wanted, seen)) in movement
                .destination
                .iter()
                .zip(sent.destination)
                .enumerate()
            {
                let error = if n == 27464 && axis == 0 {
                    0.06
                } else {
                    0.00001
                };
                assert!((*wanted - seen).abs() < error, "#{n} {movement:?} {sent:?}");
            }
            movement.destination = sent.destination;
            movement.actor = remap(movement.actor);
            movement.encode_padded()
        }
        Opcode::AutoActorBounce => {
            let mut bounce = ActorBounceBody::read_exact_or_padded(&sample.body).unwrap();
            let sent = ActorBounceBody::read_exact_or_padded(&live.body).unwrap();
            // 10 * (length / speed). The wall error is bounded by 0.06 / 3.
            let error = if n == 27466 { 0.02 } else { 0.00001 };
            assert!((bounce.duration - sent.duration).abs() < error);
            bounce.actor = remap(bounce.actor);
            bounce.duration = sent.duration;
            bounce.encode_padded()
        }
        Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended => {
            let mut app = grant(sample).unwrap();
            let sent = grant(&live).unwrap();
            app.prefix.target = remap(app.prefix.target);
            app.prefix.source = remap(app.prefix.source);
            app.prefix.instance = sent.prefix.instance;
            if matches!(n, 27468 | 27469) {
                assert!((app.prefix.duration() - sent.prefix.duration()).abs() <= 0.002);
                app.prefix.duration_bits = sent.prefix.duration_bits;
            }
            app.to_message().unwrap()
        }
        Opcode::CancelAbility => {
            let mut cancel = CancelAbilityBody::read_exact_or_padded(&sample.body).unwrap();
            cancel.actor = remap(cancel.actor);
            cancel.encode_padded()
        }
        _ => panic!("unexpected fixture row #{n}"),
    };
    expected.pad_transport_body();
    assert_eq!(live, expected, "#{n}");
}

fn kick_records(sent: &[Message], actors: [u32; 4]) -> Vec<Message> {
    sent.iter()
        .filter(|m| match m.known_opcode() {
            Some(Opcode::ModifyActorResource) => {
                ResourceChange::read(m).is_some_and(|c| c.actor == actors[0] && c.value < 0.)
            }
            Some(Opcode::HealthImpact) => {
                ImpactBody::read_body(&m.body).is_ok_and(|hit| hit.source == actors[0])
            }
            Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                grant(m).is_some_and(|g| {
                    (g.prefix.source == actors[0]
                        || g.prefix.target == actors[0]
                        || actors[1..].contains(&g.prefix.target))
                        && matches!(
                            Def::from_raw(g.prefix.definition),
                            Some(
                                Def::DisplacementLock
                                    | Def::DelayedStun
                                    | Def::Stunned
                                    | Def::Revealed
                                    | Def::RevealToBestowersTeam
                                    | Def::GloballyVisibleTrueSight
                                    | Def::ShowGloballyVisible
                                    | Def::InaraBIsMarkedHero
                            )
                        )
                })
            }
            Some(Opcode::PlayPointAbility) => {
                PlayPointAbilityBody::read_body(&m.body).is_ok_and(|p| p.actor == actors[0])
            }
            Some(Opcode::MoveToCorrection) => {
                PositionBody::read_body(&m.body).is_ok_and(|p| actors.contains(&p.actor))
            }
            Some(Opcode::AutoActorBounce) => ActorBounceBody::read_exact_or_padded(&m.body)
                .is_ok_and(|b| actors.contains(&b.actor)),
            Some(Opcode::AutoMoveTo) => m.forced_move().is_some_and(|p| actors.contains(&p.actor)),
            _ => false,
        })
        .cloned()
        .collect()
}

fn check_launch(sent: &[Message], f: &Samples, actors: [u32; 4]) -> BuffPrefix {
    let batch = kick_records(sent, actors);
    let records = (27453..=27461)
        .chain(27464..=27486)
        .zip(batch.iter())
        .collect::<BTreeMap<_, _>>();
    assert_eq!(batch.len(), 32, "{batch:?}");
    for (&n, &m) in &records {
        check_packet(m, &f[&n], actors, n);
    }
    let mut ids = std::collections::BTreeSet::new();
    for app in batch.iter().filter_map(grant) {
        assert!(ids.insert(app.prefix.instance));
    }
    for n in [27464, 27471, 27476] {
        let slide = records[&n].forced_move().unwrap();
        let start = correction(records[&(n + 1)]);
        let flight =
            (start.x - slide.destination[0]).hypot(start.y - slide.destination[2]) / slide.speed;
        let bounce = ActorBounceBody::read_exact_or_padded(&records[&(n + 2)].body).unwrap();
        assert!((bounce.duration - bounce.height * flight).abs() < 0.00001);
        let lock = grant(records[&(n + 4)]).unwrap();
        assert_eq!(
            lock.prefix.duration_bits,
            BuffPrefix::truncated_duration_bits(flight)
        );
    }
    let pending = grant(records[&27469]).unwrap();
    assert_eq!(
        pending.prefix.duration_bits,
        grant(records[&27468]).unwrap().prefix.duration_bits
    );
    pending.prefix
}

fn launches(r: &mut Room, wave: [usize; 2]) -> [u32; 4] {
    [0, 1, wave[0], wave[1]].map(|i| u32::from(wire_id(r.world.entities[i].id)))
}

fn stun_markers(messages: &[Message], actor: u32) -> Vec<BuffPrefix> {
    messages
        .iter()
        .filter_map(grant)
        .map(|g| g.prefix)
        .filter(|p| {
            p.target == actor
                && matches!(
                    Def::from_raw(p.definition),
                    Some(Def::Stunned | Def::DelayedStun)
                )
        })
        .collect()
}

#[tokio::test]
async fn banishing_kick_at_the_lane_wall() {
    kick_room(|r, rx, f, [ranged, tank]| {
        let actors = launches(r, [ranged, tank]);
        let mut defender = watch_from(r, 1);
        let mut observer = r.test_spectator(&[0, 1, ranged, tank]);
        let mut partial = r.test_spectator(&[ranged]);
        for (n, &i) in [ranged, tank].iter().enumerate() {
            r.scene_views[1].declarations(&[EntitySpawnBody::new(
                r.world.entities[i].type_id.into(),
                0,
                actors[2 + n],
                40 + n as u8,
                2,
            )
            .encode()]);
        }
        request(r, &f[&27450]);
        let mut pending = None;
        let mut landed = None;
        let mut goal = None;
        for t in 0..=5 {
            let owner = advance(r, rx, 1);
            let victim = std::iter::from_fn(|| defender.try_recv().ok())
                .flat_map(|m| m.into_records())
                .collect::<Vec<_>>();
            let spectator = std::iter::from_fn(|| observer.try_recv().ok())
                .flatten()
                .collect::<Vec<_>>();
            let hidden = std::iter::from_fn(|| partial.try_recv().ok())
                .flatten()
                .collect::<Vec<_>>();
            assert!(
                hidden
                    .iter()
                    .filter_map(grant)
                    .all(|g| g.prefix.source != actors[0])
            );
            if t == 0 {
                assert_eq!(r.world.entities.position(0), correction(&f[&27455]));
                goal = Some(r.world.entities.position(ranged));
                assert!(
                    hidden
                        .iter()
                        .any(|m| m.forced_move().is_some_and(|p| p.actor == actors[2]))
                );
                assert!(
                    !hidden
                        .iter()
                        .any(|m| m.forced_move().is_some_and(|p| p.actor == actors[0]))
                );
            }
            for sent in [&owner, &victim, &spectator] {
                match t {
                    0 => {
                        let grant = check_launch(sent, f, actors);
                        assert_eq!(*pending.get_or_insert(grant), grant);
                    }
                    4 => {
                        let grants = stun_markers(sent, actors[2]);
                        let [stun] = grants.as_slice() else {
                            panic!("{grants:?}")
                        };
                        assert_eq!(*landed.get_or_insert(*stun), *stun);
                        assert_ne!(stun.instance, pending.unwrap().instance);
                        let at = sent
                            .iter()
                            .position(|m| grant(m).is_some_and(|g| g.prefix == *stun))
                            .unwrap();
                        for (i, m) in sent[at..at + 6].iter().enumerate() {
                            check_packet(m, &f[&(27516 + i)], actors, 27516 + i);
                        }
                        assert_eq!(correction(&sent[at + 1]), goal.unwrap());
                        assert_eq!(
                            sent.iter()
                                .filter(|m| m.is(Opcode::CancelAbility)
                                    && CancelAbilityBody::read_exact_or_padded(&m.body)
                                        .is_ok_and(|c| c.actor == actors[2]))
                                .count(),
                            4
                        );
                    }
                    _ => assert!(stun_markers(sent, actors[2]).is_empty()),
                }
            }
        }
    });
}

#[tokio::test]
async fn the_earlier_kick_has_the_same_paid_play_without_a_victim() {
    aral(EntityTemplate::Inara, |r, rx| {
        let f = samples();
        r.world.entities.set_position(0, correction(&f[&16561]));
        r.world.entities.set_ability_ranks(0, [4, 1, 1]);
        r.world.entities.set_energy(0, 500.);
        request(r, &f[&16557]);
        let sent = advance(r, rx, 1);
        let start = sent
            .iter()
            .position(|m| m.is(Opcode::PlayPointAbility))
            .unwrap()
            - 1;
        for (n, m) in (16559..=16562).zip(&sent[start..start + 4]) {
            check_packet(m, &f[&n], [1500, 1501, 0, 0], n);
        }
        assert!(!sent.iter().any(|m| m.forced_move().is_some()
            || m.is(Opcode::AutoActorBounce)
            || m.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&m.body).is_ok_and(|h| h.source == 1500)));
    });
}

fn observer_join(r: &Room, omit: Option<u32>) -> Vec<Message> {
    use crate::replication::slots::tower_aggro::{ObserverScene, View};
    let mut scene = ObserverScene::new(r).unwrap();
    let mut view = View::default();
    let (mut batch, statuses) = r.spawn_declarations(None);
    if let Some(actor) = omit {
        batch.retain(|m| {
            !m.is(Opcode::HeroSpawn)
                || HeroSpawnBody::read_unpadded_or_padded(&m.body).is_ok_and(|b| b.actor != actor)
        });
    }
    scene.prepare(
        &r.world,
        &r.picks,
        r.data.as_deref(),
        &mut view,
        &mut batch,
        false,
    );
    // The synthetic omission removes the declaration alone. Ignore the
    // prebuilt loadout and exercise the two post-registration writers.
    let start = batch.len();
    statuses.append_registered(&r.world, &r.ability_wire, &mut view, &mut batch);
    r.ability_wire
        .resume_sight(&r.world, &view, None, &mut batch);
    batch.split_off(start)
}

#[tokio::test]
async fn aral_seek_resumes_a_witnessed_minion_flight_and_only_counts_down_the_delay() {
    use crate::transport::recording::keyframe::Snapshot;
    kick_room(|r, rx, f, wave| {
        let actors = launches(r, wave);
        request(r, &f[&27450]);
        let sent = advance(r, rx, 1);
        let tick = r.world.tick;
        let pending = check_launch(&sent, f, actors);
        let slide = sent
            .iter()
            .filter_map(Message::forced_move)
            .find(|m| m.actor == actors[2])
            .unwrap();
        let from = correction(&f[&27465]);
        let end = r.world.entities.position(wave[0]);
        let actor = r.world.entities[wave[0]].id;
        let slot = r.scene_views[0].slot(actor).unwrap();
        let recorded = |room: &Room, offset| {
            Snapshot::capture(room, 0, tick + offset).render_observed_at(tick, &sent)
        };
        let motions = |frames: &[Message]| {
            frames
                .iter()
                .filter_map(Message::forced_move)
                .filter(|m| m.actor == slide.actor)
                .collect::<Vec<_>>()
        };
        for offset in [1, 3, 4] {
            let frames = recorded(r, offset);
            let declaration = frames
                .iter()
                .filter(|m| m.is(Opcode::EntitySpawn))
                .filter_map(|m| EntitySpawnBody::read_body(&m.body).ok())
                .find(|birth| birth.actor == slide.actor)
                .expect("visible minion");
            assert_eq!(declaration.slot, slot);
            // The local roster swaps sides. Compare to the other ranged
            // minion in this same wave for the team and lane bytes.
            let (native, _) = EntitySpawnBody::read_padded(&f[&23124].body).unwrap();
            assert_eq!(
                (
                    declaration.template,
                    declaration.team_index,
                    declaration.lane_index
                ),
                (native.template, native.team_index, native.lane_index)
            );
            let elapsed = offset as f32 / TICK_HZ as f32;
            let progress = (slide.speed * elapsed / (end.x - from.x).hypot(end.y - from.y)).min(1.);
            let expected = [
                from.x + (end.x - from.x) * progress,
                from.y + (end.y - from.y) * progress,
            ];
            assert_eq!(
                [declaration.position[0], declaration.position[2]],
                expected,
                "t+{offset}"
            );
            let grants = frames
                .iter()
                .filter_map(grant)
                .filter(|g| {
                    g.prefix.target == slide.actor
                        && matches!(
                            Def::from_raw(g.prefix.definition),
                            Some(Def::DisplacementLock | Def::DelayedStun | Def::Stunned)
                        )
                })
                .collect::<Vec<_>>();
            if offset == 4 {
                assert!(motions(&frames).is_empty());
                assert!(grants.is_empty());
                continue;
            }
            assert_eq!(motions(&frames), [slide]);
            assert_eq!(grants.len(), 2);
            let delayed = grants
                .iter()
                .find(|g| g.prefix.instance == pending.instance)
                .unwrap();
            let extras = delayed.extras.unwrap();
            assert_eq!(
                (extras.stacks, extras.words),
                (1, [0.5f32.to_bits(), 0, 0, 0])
            );
            for grant in grants {
                assert!((grant.prefix.duration() - (pending.duration() - elapsed)).abs() < 0.0001);
            }
        }
        assert!(r.scene_views[0].mirror.release_slide(actor, tick + 1));
        assert!(motions(&recorded(r, 1)).is_empty());
        r.scene_views[0].release_effect(actor);
        let forgotten = recorded(r, 1);
        assert!(motions(&forgotten).is_empty());
        assert!(stun_markers(&forgotten, slide.actor).is_empty());
    });
}

#[tokio::test]
async fn rejoining_on_each_side_of_landing_restores_only_the_current_control() {
    kick_room(|r, rx, f, wave| {
        let actors = launches(r, wave);
        let actor = actors[2];
        request(r, &f[&27450]);
        let sent = advance(r, rx, 1);
        let pending = check_launch(&sent, f, actors);
        let locks = |messages: &[Message]| {
            messages
                .iter()
                .filter_map(grant)
                .map(|g| g.prefix)
                .filter(|p| p.definition == Def::DisplacementLock.as_raw())
                .map(|p| (p.target, p))
                .collect::<BTreeMap<_, _>>()
        };
        let issued = locks(&sent);
        assert_eq!(issued.len(), 3);
        let true_sight = sent
            .iter()
            .filter_map(grant)
            .filter(|g| g.prefix.definition == Def::GloballyVisibleTrueSight.as_raw())
            .map(|g| (g.prefix.target, g.prefix.instance))
            .collect::<Vec<_>>();
        let mut rejoined = take_scene(r, 0);
        let mut current = pending;
        for t in 0..=14 {
            if t > 0 {
                let delta = advance(r, &mut rejoined.1, 1);
                if t == 4 {
                    let grants = stun_markers(&delta, actor);
                    assert_eq!(grants.len(), 1);
                    current = grants[0];
                    assert_eq!(current.definition, Def::Stunned.as_raw());
                    assert_ne!(current.instance, pending.instance);
                }
            }
            if ![0, 1, 4, 5, 14].contains(&t) {
                continue;
            }
            if t != 0 {
                rejoined = take_scene(r, 0);
            }
            let spectating = observer_join(r, None);
            let absent = observer_join(r, Some(actors[0]));
            assert!(stun_markers(&absent, actor).is_empty());
            assert!(
                absent
                    .iter()
                    .filter_map(grant)
                    .all(|g| g.prefix.source != actors[0] && g.prefix.target != actors[0])
            );
            for opening in [&rejoined.0, &spectating] {
                let mut active = locks(opening);
                for (&id, original) in &issued {
                    let deadline = (original.duration() * TICK_HZ as f32).ceil() as u64;
                    if t >= deadline {
                        continue;
                    }
                    let lock = active
                        .remove(&id)
                        .unwrap_or_else(|| panic!("missing lock {id} at {t}"));
                    assert_eq!(
                        (lock.source, lock.instance),
                        (original.source, original.instance)
                    );
                    let left = original
                        .duration()
                        .min((deadline - t) as f32 / TICK_HZ as f32);
                    assert!((lock.duration() - left).abs() < 0.0002);
                }
                assert!(active.is_empty());
                let restored = stun_markers(opening, actor);
                if t == 14 {
                    assert!(restored.is_empty());
                } else {
                    let [grant] = restored.as_slice() else {
                        panic!("t={t} {restored:?}")
                    };
                    assert_eq!(
                        (grant.source, grant.target, grant.definition, grant.instance),
                        (
                            current.source,
                            current.target,
                            current.definition,
                            current.instance
                        )
                    );
                    let seconds = match t {
                        0 => pending.duration(),
                        1 => 0.15,
                        4 => 0.5,
                        5 => 0.45,
                        _ => unreachable!(),
                    };
                    assert!((grant.duration() - seconds).abs() < 0.0002);
                }
                let sight = opening
                    .iter()
                    .filter_map(grant)
                    .filter(|g| g.prefix.definition == Def::GloballyVisibleTrueSight.as_raw())
                    .map(|g| {
                        assert!(
                            (g.prefix.duration() - (3. - t as f32 / TICK_HZ as f32)).abs() < 0.001
                        );
                        (g.prefix.target, g.prefix.instance)
                    })
                    .collect::<Vec<_>>();
                assert_eq!(sight, true_sight);
            }
        }
    });
}

//! ARAL 08. Target-locked and piercing shots come from one Skye with
//! level-one Piercing Barrage. Clock and position inputs stay independent
//! of the simulation's hit selection.
use super::*;
use crate::modes::aral::fixtures;
use halcyon_protocol::{
    BuffDefinition as Def, Fields, ModifyCooldownBody, PlayPointAbilityBody, ProjectileAction,
};
use std::collections::{BTreeMap, BTreeSet};

fn reference() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!(
        "../../modes/aral/fixtures/forward_barrage.tsv"
    ))
    .map(|(_, i, m)| (i, m))
    .collect()
}

fn setup(r: &mut Room, rank: u8) {
    r.world
        .set_named_talent(
            1,
            Some(("Talent_Skye_PiercingBarrage", std::num::NonZeroU8::MIN)),
            GameData::builtin(),
        )
        .unwrap();
    r.world.entities.set_ability_ranks(0, [rank, 2, 0]);
    r.world.entities[0].item_stats.crystal = 45.;
    r.world.entities[0].item_stats.cooldown = 0.15;
    for i in 1..r.world.entities.len() {
        match r.world.entities[i].kind {
            Kind::Hero => {
                r.world.entities.set_position(i, Position { x: 50., y: 2. });
            }
            Kind::Tower => {
                r.world.entities.set_hp(i, 0.);
            }
            _ => {}
        }
    }
}

fn grant(m: &Message, def: Def) -> Option<halcyon_protocol::BuffApplication<'_>> {
    match m.fields().ok()? {
        Fields::BuffApplication(b) if b.prefix.definition == def.as_raw() => Some(b),
        _ => None,
    }
}

fn launch(m: &Message) -> Option<halcyon_protocol::ProjectileFire<'_, 8, 2>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireDirected(p))
            if p.operand == halcyon_sim::ProjectileDefinition::SkyeForwardBarrage as u16 =>
        {
            Some(p)
        }
        _ => None,
    }
}

fn barrage_timer(m: &Message) -> Option<ModifyCooldownBody> {
    if !m.is(Opcode::ModifyCooldown) {
        return None;
    }
    let packet = ModifyCooldownBody::read_exact_or_padded(&m.body).ok()?;
    (packet.key == 0x43a8_90d8).then_some(packet)
}

#[tokio::test]
async fn aral_forward_barrage_replays_moving_origins_and_restores_the_channel() {
    let packets = reference();
    let mut totals = (0, 0);
    let mut height_matches = 0;
    for (&at, m) in &packets {
        if !m.is(Opcode::PlayPointAbility) {
            continue;
        }
        let aim = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
        if aim.selector != 0 {
            continue;
        }
        let samples = packets
            .range(at..)
            .take_while(|(_, m)| !m.is(Opcode::ModifyCooldown))
            .filter_map(|(&i, m)| Some((i, launch(m)?)))
            .collect::<Vec<_>>();
        let original = grant(&packets[&(at + 2)], Def::SkyeForwardBarrage).unwrap();
        let heading = f32::from_bits(original.extras.unwrap().words[0]);
        let rank = if at >= 36668 {
            5
        } else if at >= 27969 {
            4
        } else {
            3
        };
        let pos = |index: usize| {
            let row = &samples[index.min(samples.len() - 1)].1;
            Position {
                x: row.values[0],
                y: row.values[2],
            }
        };
        aral(EntityTemplate::Skye, |r, rx| {
            setup(r, rank);
            let strike = match at {
                27969 => Some(28498),
                39561 => Some(40394),
                _ => None,
            };
            let locked = r
                .world
                .entities
                .iter()
                .position(|e| e.team == 1 && e.kind == Kind::Hero)
                .unwrap();
            let beside = |p: Position| Position {
                x: p.x + 2.,
                y: p.y + 2.,
            };
            r.world.entities.set_position(0, pos(0));
            if strike.is_some() {
                let lane = Position { x: -3.5, y: 4.5 };
                r.world.entities.set_position(0, lane);
                r.world.entities.set_position(locked, beside(lane));
                declare_victim(r, locked, 21);
                let victim = r.world.entities[locked].id;
                r.world
                    .command(1, halcyon_sim::Command::Attack(victim))
                    .unwrap();
                for _ in 0..23 {
                    r.tick();
                }
                r.world.command(1, halcyon_sim::Command::Stop).unwrap();
                while rx.try_recv().is_ok() {}
                r.world.entities.set_position(0, pos(0));
                r.world.entities.set_position(locked, beside(pos(0)));
            }
            r.receive(
                0,
                0,
                RequestPointAbilityBody {
                    coordinates: aim.coordinates,
                    selector: aim.selector,
                }
                .encode_padded(),
            )
            .unwrap();
            assert!(r.seats[0].native_abilities.catalog_cast.is_some(), "#{at}");
            let mut sent = Vec::new();
            let mut snapshot = Vec::new();
            let mut ids = BTreeSet::new();
            let mut count = 0;
            let mut start = None;
            let mut interrupted = false;
            for tick in 0..80 {
                // Keep the input actor on the recorded trajectory. The client
                // sends independent movement commands throughout the cast.
                if !interrupted {
                    r.world.entities.set_position(0, pos(count));
                    if strike.is_some() {
                        r.world.entities.set_position(locked, beside(pos(count)));
                    }
                }
                r.tick();
                while let Ok(batch) = rx.try_recv() {
                    for msg in batch.into_records() {
                        if let Some(shot) = launch(&msg) {
                            assert!(ids.insert(shot.projectile));
                            assert_eq!(*start.get_or_insert(tick) + count * 2, tick, "#{at}");
                            if let Some((packet, expected)) = samples.get(count) {
                                assert_eq!(shot.profile_word, expected.profile_word, "#{packet}");
                                assert_eq!(shot.slots, [16, 16]);
                                assert_eq!(shot.values[7], expected.values[7]);
                                // #26283 deviates from the channel heading by
                                // 0.0192 rad before converging on the next shot.
                                for (i, (a, b)) in
                                    shot.values.iter().zip(expected.values).enumerate()
                                {
                                    let delta = (a - b).abs();
                                    let tolerance = match i {
                                        // Y comes from the lane mesh. The capture
                                        // also interpolates over changes in slope.
                                        1 => {
                                            if delta < 0.0001 {
                                                height_matches += 1;
                                            }
                                            if matches!(at, 24492 | 26273 | 38187) {
                                                0.081
                                            } else {
                                                0.006
                                            }
                                        }
                                        3..=6 if *packet == 26283 => 0.02,
                                        _ => 0.001,
                                    };
                                    assert!(delta < tolerance, "#{packet} field {i}: {a} / {b}");
                                }
                                totals.1 += 1;
                            }
                            count += 1;
                        }
                        sent.push((tick, msg));
                    }
                }
                if at == 35097 && count == 30 {
                    r.world.entities.set_ability_ranks(0, [5, 2, 0]);
                }
                if count == 1 && snapshot.is_empty() {
                    snapshot = r
                        .ability_wire
                        .reconnect_frames(&r.world, &r.scene_views[0], 0);
                }
                if !interrupted && count == samples.len() {
                    if let Some(index) = strike {
                        let b = PlayPointAbilityBody::read_exact_or_padded(&packets[&index].body)
                            .unwrap();
                        r.receive(
                            0,
                            0,
                            RequestPointAbilityBody {
                                coordinates: b.coordinates,
                                selector: b.selector,
                            }
                            .encode_padded(),
                        )
                        .unwrap();
                        interrupted = true;
                    } else if at == 30752 {
                        r.world.apply_true_damage(1, 100000.);
                        interrupted = true;
                    }
                }
            }
            let start = start.unwrap_or_else(|| panic!("no barrage at #{at}"));
            let timed = sent
                .iter()
                .filter_map(|(tick, m)| Some((*tick, barrage_timer(m)?)))
                .collect::<Vec<_>>();
            assert_eq!(
                timed.len(),
                if strike.is_some() { 2 } else { 1 },
                "#{at} {timed:?}"
            );
            let reset = timed[0];
            assert_eq!(reset.1.mode, halcyon_protocol::CooldownMode::Set.raw());
            assert!(
                // apply_true_damage runs between steps. Its first output
                // is one simulation tick later than the in-step death.
                (reset.1.value + if at == 30752 { 1. / TICK_HZ as f32 } else { 0. }
                    - if at >= 35097 { 4.25 } else { 5.1 })
                .abs()
                    < 0.001,
                "#{at} {reset:?}"
            );
            if let Some(b) = strike {
                assert_eq!(count, samples.len());
                let reference = if b == 28498 { 28610 } else { 40440 };
                let refund = barrage_timer(&packets[&reference]).unwrap();
                assert!(timed[1].0 > reset.0);
                // Both transitions can fall in different frames of the
                // original ~10 Hz stream and the 20 Hz local simulation.
                assert!(
                    (timed[1].1.value - refund.value).abs() < 0.101,
                    "#{reference} {timed:?}"
                );
            }
            if !matches!(at, 27969 | 30752 | 39561) {
                assert_eq!(count, 30);
                assert_eq!(reset.0 - start, 60);
            }
            let active = sent
                .iter()
                .filter_map(|(_, m)| grant(m, Def::SkyeForwardBarrage))
                .collect::<Vec<_>>();
            assert_eq!(active.len(), 1);
            let effect = active[0];
            assert_eq!(effect.prefix.duration_bits, original.prefix.duration_bits);
            assert!(
                (f32::from_bits(effect.extras.unwrap().words[0]) - heading).abs() < 0.001,
                "#{at}"
            );
            let restored = snapshot
                .iter()
                .find_map(|m| grant(m, Def::SkyeForwardBarrage))
                .unwrap();
            assert_eq!(effect.prefix.instance, restored.prefix.instance);
            assert_eq!(effect.extras, restored.extras);
            assert!(!sent.iter().any(|(_, m)| matches!(m.fields(),Ok(Fields::Projectile(ProjectileAction::Detonate{projectile,..}))if ids.contains(&projectile))));
            assert!(
                !r.ability_wire
                    .reconnect_frames(&r.world, &r.scene_views[0], 0)
                    .iter()
                    .any(|m| grant(m, Def::SkyeForwardBarrage).is_some())
            );
            totals.0 += 1;
        });
    }
    assert_eq!(totals, (15, 383));
    assert!(height_matches >= 339, "{height_matches}/383 heights");
}

fn contact_wave(r: &mut Room, count: usize, rank: u8) -> Vec<u32> {
    r.world.tick = 15 * TICK_HZ - 1;
    for _ in 0..=3 * TICK_HZ {
        r.world.step();
    }
    setup(r, rank);
    let enemies = r
        .world
        .entities
        .iter()
        .enumerate()
        .filter(|(_, e)| e.team == 1 && e.kind == Kind::Minion)
        .map(|(i, _)| i)
        .take(count)
        .collect::<Vec<_>>();
    assert_eq!(enemies.len(), count);
    let origin = Position { x: -3.5, y: 4.5 };
    r.world.entities.set_position(0, origin);
    let mut targets = Vec::new();
    for (k, i) in enemies.into_iter().enumerate() {
        r.world.entities.set_position(
            i,
            Position {
                x: origin.x + 3.2 + 1.8 * k as f32,
                y: origin.y,
            },
        );
        declare_victim(r, i, 10 + k as u8);
        targets.push(u32::from(wire_id(r.world.entities[i].id)));
    }
    r.receive(
        0,
        0,
        RequestPointAbilityBody {
            coordinates: [origin.x + 9., 0.04, origin.y],
            selector: 0,
        }
        .encode_padded(),
    )
    .unwrap();
    targets
}

fn impact(m: &Message) -> Option<halcyon_protocol::ImpactBody> {
    if !m.is(Opcode::HealthImpact) {
        return None;
    }
    halcyon_protocol::ImpactBody::read_body(&m.body).ok()
}

#[tokio::test]
async fn aral_piercing_barrage_grants_each_victim_both_effects_at_full_damage() {
    let packets = reference();
    aral(EntityTemplate::Skye, |r, rx| {
        let targets = contact_wave(r, 3, 3);
        let mut sent = Vec::new();
        for _ in 0..22 {
            r.tick();
            while let Ok(b) = rx.try_recv() {
                sent.extend(b.into_records());
            }
        }
        let mut ids = BTreeSet::new();
        for (i, target) in targets.into_iter().enumerate() {
            let j = 7412 + i * 3;
            let (k, mut hit) = sent
                .iter()
                .enumerate()
                .find_map(|(k, m)| {
                    let h = impact(m)?;
                    (h.source == 1500 && h.target == target).then_some((k, h))
                })
                .unwrap_or_else(|| panic!("missing impact on {target}"));
            let expected = impact(&packets[&j]).unwrap();
            hit.target = expected.target;
            hit.source = expected.source;
            assert_eq!(hit, expected, "#{j}");
            for (n, def) in [(1, Def::SkyePiercingHit), (2, Def::SkyeBarrageHit)] {
                let mut got =
                    grant(&sent[k + n], def).unwrap_or_else(|| panic!("{:?}", sent[k + n]));
                let expected = grant(&packets[&(j + n)], def).unwrap();
                assert_eq!(got.prefix.target, target);
                assert_eq!(got.prefix.source, 1500);
                assert!(ids.insert(got.prefix.instance));
                got.prefix.instance = expected.prefix.instance;
                got.prefix.source = expected.prefix.source;
                got.prefix.target = expected.prefix.target;
                assert_eq!(got, expected);
            }
        }
    });
}

#[tokio::test]
async fn aral_barrage_rounds_in_flight_use_the_rank_at_impact() {
    // #35599, #35604 and #35624. Upgrade after the last launch, while
    // bullets on the way to the same minion still have travel time left.
    let packets = reference();
    aral(EntityTemplate::Skye, |r, rx| {
        let target = contact_wave(r, 1, 4)[0];
        r.world.entities[0].item_stats.crystal = 130.;
        let mut airborne = 0;
        let mut observed = Vec::new();
        for _ in 0..15 {
            r.tick();
            while let Ok(batch) = rx.try_recv() {
                for m in batch.into_records() {
                    if launch(&m).is_some() {
                        airborne += 1;
                    }
                    if let Some(h) = impact(&m)
                        && h.source == 1500
                        && h.target == target
                    {
                        observed.push(h.operand);
                        airborne -= 1;
                    }
                }
            }
            if observed.len() == 1 && r.world.skye_barrage_remaining_ticks(1).is_some() {
                assert!(airborne > 0);
                r.world.entities.set_ability_ranks(0, [5, 2, 0]);
                assert!(r.world.cancel_skye_barrage(1));
            }
            if observed.len() >= 2 {
                break;
            }
        }
        assert_eq!(
            observed,
            [35599, 35624].map(|j| impact(&packets[&j]).unwrap().operand)
        );
    });
}

fn missile(m: &Message) -> Option<halcyon_protocol::ProjectileFire<'_, 4, 2>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FirePoint(p))
            if p.operand == halcyon_sim::ProjectileDefinition::SkyeSuriStrike as u16 =>
        {
            Some(p)
        }
        _ => None,
    }
}

fn lock_target(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>) {
    let lane = Position { x: -3.5, y: 4.5 };
    r.world.entities.set_position(0, lane);
    r.world
        .entities
        .set_position(1, Position { x: -1.5, y: 6.5 });
    declare_victim(r, 1, 17);
    r.world.command(1, halcyon_sim::Command::Attack(2)).unwrap();
    for _ in 0..23 {
        r.tick();
    }
    r.world.command(1, halcyon_sim::Command::Stop).unwrap();
    while rx.try_recv().is_ok() {}
}

#[tokio::test]
async fn aral_suri_strike_replays_all_five_salvos_including_death_after_two_shots() {
    use halcyon_protocol::{AttributeChange, PositionBody};
    let packets = fixtures::indexed(include_str!("../../modes/aral/fixtures/suri_strike.tsv"))
        .map(|(_, j, m)| (j, m))
        .collect::<BTreeMap<_, _>>();
    let mut totals = (0, 0);
    for (at, next) in [
        (8606, 8899),
        (19002, 19438),
        (24028, 24327),
        (28498, 28620),
        (40394, 40647),
    ] {
        let cast = PlayPointAbilityBody::read_exact_or_padded(&packets[&at].body).unwrap();
        let pos = PositionBody::read_body(&packets[&(at + 1)].body).unwrap();
        let origin = Position { x: pos.x, y: pos.y };
        let samples = packets
            .range(at..next)
            .filter_map(|(j, m)| Some((*j, missile(m)?)))
            .collect::<Vec<_>>();
        let hits = packets
            .range(at..next)
            .filter_map(|(j, m)| Some((*j, impact(m)?)))
            .collect::<Vec<_>>();
        let target = Position {
            x: samples[0].1.values[0],
            y: samples[0].1.values[2],
        };
        let dash = packets
            .range(at..next)
            .find_map(|(_, m)| m.forced_move())
            .unwrap();
        let interrupted = at == 40394;
        aral(EntityTemplate::Skye, |r, rx| {
            setup(r, 3);
            r.world
                .entities
                .set_ability_ranks(0, [3, if at == 8606 { 1 } else { 2 }, 1]);
            if interrupted {
                r.world.entities[0].item_stats.crystal = 130.;
            }
            lock_target(r, rx);
            r.world.entities.set_position(0, origin);
            r.world.entities.set_position(1, target);
            // A teammate keeps the posthumous impacts in sight.
            if interrupted {
                r.world.entities.set_position(2, origin);
            }
            // #19252 and #24182 are on a level six Blackfeather.
            // #40615 is after the level eight Ylva took an infusion.
            let mut shield = 20. + 3.182 * if interrupted { 7. } else { 5. };
            if interrupted {
                for p in [37382, 37386, 37390] {
                    let change = AttributeChange::read_exact_or_padded(&packets[&p].body).unwrap();
                    shield += change.value;
                }
            }
            // The test opponent has the room's starting build. Compare
            // both damage sequences at the captured target's resistance.
            let adjust = (100. + r.world.entities[1].shield()) / (100. + shield);
            r.receive(
                0,
                0,
                RequestPointAbilityBody {
                    coordinates: cast.coordinates,
                    selector: cast.selector,
                }
                .encode_padded(),
            )
            .unwrap();
            let mut sent = Vec::new();
            let mut launches = 0;
            let mut died = false;
            for i in 0..30 {
                r.tick();
                while let Ok(batch) = rx.try_recv() {
                    for m in batch.into_records() {
                        if missile(&m).is_some() {
                            launches += 1;
                        }
                        sent.push((i, m));
                    }
                }
                if launches == 2 && interrupted && !died {
                    r.world.apply_true_damage(1, 100000.);
                    died = true;
                }
            }
            let actual = sent
                .iter()
                .enumerate()
                .filter_map(|(i, (tick, m))| Some((i, *tick, missile(m)?)))
                .collect::<Vec<_>>();
            assert_eq!(actual.len(), samples.len(), "#{at}");
            let start = actual[0].1;
            let mut ids = BTreeSet::new();
            for (i, ((_, tick, m), (packet, expected))) in actual.iter().zip(&samples).enumerate() {
                assert_eq!(*tick - start, [0, 2, 4, 8][i], "#{packet}");
                assert!(ids.insert(m.projectile));
                assert_eq!(m.profile_word, expected.profile_word, "#{packet}");
                assert_eq!(m.slots, [16, 16]);
                for (a, b) in m.values.iter().zip(expected.values) {
                    assert!(
                        (a - b).abs() < 0.001,
                        "#{packet} {:?} != {:?}",
                        m.values,
                        expected.values
                    );
                }
                totals.0 += 1;
            }
            assert!(!sent.iter().any(|(_,m)|matches!(m.fields(),Ok(Fields::Projectile(ProjectileAction::Detonate{projectile,..})) if ids.contains(&projectile))));
            let first = actual[0].0;
            let salvo = grant(&sent[first - 1].1, Def::SkyeStrikeSalvo)
                .unwrap_or_else(|| panic!("#{at} {:?}", sent[first - 1].1));
            let expected = grant(&packets[&(samples[0].0 - 1)], Def::SkyeStrikeSalvo).unwrap();
            assert_eq!(salvo.prefix.duration_bits, expected.prefix.duration_bits);
            for (a, b) in salvo
                .extras
                .unwrap()
                .words
                .into_iter()
                .zip(expected.extras.unwrap().words)
            {
                assert!(
                    (f32::from_bits(a) - f32::from_bits(b)).abs() < 0.001,
                    "#{at} {salvo:?} {expected:?}"
                );
            }
            let travel = grant(&sent[first + 1].1, Def::SkyeSuriStrike)
                .unwrap_or_else(|| panic!("#{at} {:?}", sent[first + 1].1));
            let expected = grant(&packets[&(samples[0].0 + 1)], Def::SkyeSuriStrike).unwrap();
            assert_eq!(
                travel.prefix.duration_bits, expected.prefix.duration_bits,
                "#{at}"
            );
            let movement = sent.iter().find_map(|(_, m)| m.forced_move()).unwrap();
            assert_eq!(movement.speed, dash.speed);
            assert_eq!(movement.mode, dash.mode);
            for (a, b) in movement.destination.into_iter().zip(dash.destination) {
                assert!((a - b).abs() < 0.002, "#{at} {movement:?} {dash:?}");
            }
            let marks = sent
                .iter()
                .filter(|(_, m)| grant(m, Def::SkyeMissileHit).is_some())
                .count();
            let damage = sent
                .iter()
                .filter_map(|(tick, m)| {
                    let h = impact(m)?;
                    (h.source == 1500 && h.target == 1501 && h.word == 74).then_some((*tick, h))
                })
                .collect::<Vec<_>>();
            assert_eq!(marks, damage.len(), "#{at} {damage:?}");
            if hits.is_empty() {
                return;
            }
            assert_eq!(damage.len(), hits.len(), "#{at} {damage:?}");
            for (i, ((tick, got), (packet, expected))) in damage.iter().zip(&hits).enumerate() {
                assert_eq!(*tick - start, [12, 16, 18, 22][i]);
                assert_eq!(got.word, expected.word);
                assert_eq!(got.byte, expected.byte);
                assert_eq!(got.flag, expected.flag);
                assert!(
                    (got.operand * adjust - expected.operand).abs() < 0.003,
                    "#{packet} {got:?} {expected:?}"
                );
                totals.1 += 1;
            }
        });
    }
    assert_eq!(totals, (18, 10));
}

mod volley;

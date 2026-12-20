//! ARAL 06. Reissue the recorded requests over the native control path.
use super::*;
use halcyon_protocol::{
    BuffDefinition as Def, EntitySpawnBody, ImpactBody, PlayTargetAbilityBody, VisibilityBody,
};
use halcyon_sim::Command;

const PULSE: &str = include_str!("../../../modes/aral/fixtures/vox_pulse.tsv");
const ZOOM: &str = include_str!("../../../modes/aral/fixtures/vox_zoom.tsv");
const RESONANCE: &str = include_str!("../../../modes/aral/fixtures/vox_resonance.tsv");

fn fixture(rows: &str) -> BTreeMap<usize, Message> {
    fixtures::indexed(rows).map(|(_, i, m)| (i, m)).collect()
}

fn watch(r: &mut Room, others: &[(usize, f32)]) -> mpsc::Receiver<Delivery> {
    let rx = watch_from(r, 1);
    r.visible[1].extend([1, 2]);
    for &(index, x) in others {
        r.world.entities.set_position(index, Position { x, y: 4. });
        let slot = 16 + index as u8;
        declare_victim(r, index, slot);
        let e = &r.world.entities[index];
        r.scene_views[1].declarations(&[HeroSpawnBody::new(
            e.type_id.into(),
            0,
            wire_id(e.id).into(),
            1,
            slot,
        )
        .encode()]);
        r.visible[1].insert(e.id);
    }
    rx
}

fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    let mut sent = Vec::new();
    while let Ok(batch) = rx.try_recv() {
        sent.extend(batch.into_records());
    }
    sent
}

fn pulse(r: &mut Room) {
    r.world.entities.set_ability_ranks(0, [1, 3, 1]);
    r.world.entities.set_energy(0, 400.);
    let cmd = RequestTargetAbilityBody {
        target: u32::MAX,
        selector: 1,
    }
    .encode_padded();
    r.receive(0, 0, cmd).unwrap();
}

fn marker(m: &Message, sample: &Message, target: u32) {
    let got = grant(m).unwrap_or_else(|| panic!("missing marker {m:?}"));
    let mut expected = grant(sample).unwrap();
    expected.prefix.source = 1500;
    expected.prefix.target = target;
    expected.prefix.instance = got.prefix.instance;
    assert_eq!((got.prefix, got.extras), (expected.prefix, expected.extras));
    assert_eq!(m.opcode, sample.opcode);
}

fn locator_delivery(
    sent: &[Message],
    got: &EntitySpawnBody,
    orig: &BTreeMap<usize, Message>,
    birth: usize,
    rows: impl IntoIterator<Item = usize>,
) {
    let mut expected = spawn(&orig[&birth]).unwrap();
    expected.set_owner_actor(Some(1500));
    expected.actor = got.actor;
    expected.slot = got.slot;
    // Facing and world position depend on the reissued input.
    expected.position = got.position;
    expected.forward = got.forward;
    assert_eq!(got, &expected);
    assert!(crate::transport::recording::is_recordable_message(
        got.encode()
    ));
    expected.visibility_required[0] ^= 1;
    assert!(!crate::transport::recording::is_recordable_message(
        expected.encode()
    ));
    let masks = sent
        .iter()
        .filter(|m| m.is(Opcode::ModifyVisibility))
        .filter_map(|m| VisibilityBody::read_body(&m.body).ok())
        .filter(|b| b.actor == got.actor)
        .collect::<Vec<_>>();
    let expected = rows
        .into_iter()
        .map(|n| {
            let mut b = VisibilityBody::read_body(&orig[&n].body).unwrap();
            b.actor = got.actor;
            b
        })
        .collect::<Vec<_>>();
    assert_eq!(masks, expected, "locator #{birth}");
}

#[tokio::test]
async fn vox_heroic_perk_and_echo_chamber_use_separate_extended_instances() {
    let orig = fixture(RESONANCE);
    aral(EntityTemplate::Vox, |r, _| {
        let mut initial = Vec::new();
        let caster = r.world.entities.iter_views().next().unwrap();
        crate::modes::scene::hero_passives::aral(&r.world, caster, &mut initial);
        let passive = initial
            .iter()
            .find(|m| grant(m).is_some_and(|g| g.prefix.definition == Def::VoxHeroicPerk.as_raw()))
            .unwrap();
        marker(passive, &orig[&711], 1500);
        let definition = halcyon_data::talent_buff_definition("Talent_Vox_EchoChamber").unwrap();
        assert_eq!(definition, Def::VoxTalentEchoChamber.as_raw());
        r.talent_levels = vec![Default::default(); 6];
        r.talent_levels[0].insert(EntityTemplate::Vox.as_raw(), std::num::NonZeroU8::MIN);
        let equipped = r
            .receive(0, 0, halcyon_protocol::TalentSelection::Slot2.request())
            .unwrap();
        assert_eq!(count(&equipped, Def::VoxTalentEchoChamber), 1);
        let replay = crate::modes::aral::talent_snapshot(r);
        let talent = replay
            .iter()
            .find(|m| grant(m).is_some_and(|g| g.prefix.definition == definition))
            .unwrap();
        marker(talent, &orig[&1926], 1500);
        assert_ne!(
            grant(passive).unwrap().prefix.instance,
            grant(talent).unwrap().prefix.instance
        );
    });
}

fn count(sent: &[Message], def: Def) -> usize {
    sent.iter()
        .filter_map(grant)
        .filter(|b| b.prefix.source == 1500 && b.prefix.definition == def.as_raw())
        .count()
}

fn hit(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
        .filter(|h| h.source == 1500 && h.operand < 0.)
}

fn wave(m: &Message) -> Option<ProjectileFire<'_, 8, 2>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireDirected(shot)) if shot.operand == 120 => {
            Some(shot)
        }
        _ => None,
    }
}

#[tokio::test]
async fn vox_wait_for_it_keeps_the_cast_aim_and_fires_from_the_locator() {
    let orig = fixture(include_str!("../../../modes/aral/fixtures/vox_wait.tsv"));
    aral(EntityTemplate::Vox, |r, rx| {
        let start = PositionBody::read_body(&orig[&17783].body).unwrap();
        r.world.entities.set_position(
            0,
            Position {
                x: start.x,
                y: start.y,
            },
        );
        r.world.entities.set_position(
            1,
            Position {
                x: start.x - 1.,
                y: start.y,
            },
        );
        r.world.entities.set_ability_ranks(0, [2, 3, 1]);
        r.world.entities.set_energy(0, 400.);
        r.world.entities[0].item_stats.crystal = 15.;
        r.world.entities.set_max_hp(0, 20000.);
        r.world.entities.set_hp(0, 20000.);
        let tower = spawn(&orig[&679]).unwrap();
        let mut observer = watch(r, &[]);
        for n in [10137, 12841, 15082] {
            let actor = halcyon_protocol::DeathBody::read_body(&orig[&n].body)
                .unwrap()
                .victim;
            let idx = r
                .world
                .entities
                .iter()
                .position(|e| u32::from(wire_id(e.id)) == actor)
                .unwrap();
            r.world.entities.set_hp(idx, 0.);
        }
        let target = r
            .world
            .entities
            .iter()
            .position(|e| u32::from(wire_id(e.id)) == tower.actor)
            .unwrap();
        let [x, _, y] = tower.position;
        r.world.entities.set_position(target, Position { x, y });
        let id = r.world.entities[target].id;
        let slot = r.world.aral_structure_slot(id).unwrap();
        declare_victim(r, target, slot);
        // The transport strips the recording's padding before declaration.
        r.scene_views[1].declarations(&[tower.encode()]);
        assert!(r.scene_views[1].knows(id));
        r.visible[1].insert(id);
        r.receive(0, 0, orig[&17780].clone()).unwrap();
        let start = advance(r, rx, 9);
        let remote = drain(&mut observer);
        let expected = spawn(&orig[&17797]).unwrap();
        let expected_wave = wave(&orig[&17796]).unwrap();
        let child = |m: &Message| spawn(m).filter(|e| e.template == expected.template);
        let locator = start.iter().find_map(child).expect("Wait for It locator");
        for stream in [&start, &remote] {
            let initial = stream.iter().find_map(wave).expect("first wave");
            assert_eq!(stream.iter().filter_map(wave).count(), 1);
            assert_eq!(initial.profile_word, expected_wave.profile_word);
            assert_eq!(initial.slots, [16; 2]);
            for (a, b) in initial.values.into_iter().zip(expected_wave.values) {
                assert!((a - b).abs() < 0.0001, "{initial:?}");
            }
            let i = stream.iter().position(|m| child(m).is_some()).unwrap();
            let got = child(&stream[i]).unwrap();
            locator_delivery(stream, &got, &orig, 17797, (17816..=17820).chain([17826]));
            near(got.position, expected.position);
            near(got.forward, expected.forward);
            assert_eq!((got.actor, got.skin), (locator.actor, expected.skin));
            marker(&stream[i + 1], &orig[&17798], locator.actor);
            assert!(
                stream
                    .iter()
                    .all(|m| shots(m).is_none_or(|s| s.operand != 121))
            );
        }
        let resume = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        let pos = resume.iter().position(|m| child(m).is_some()).unwrap();
        marker(&resume[pos + 1], &orig[&17798], locator.actor);
        r.world.entities.set_position(
            0,
            Position {
                x: x - 5.,
                y: y - 1.,
            },
        );
        let late = advance(r, rx, 26);
        let remote_late = drain(&mut observer);
        for (early, late) in [(&start, &late), (&remote, &remote_late)] {
            let second = late
                .iter()
                .filter_map(shots)
                .find(|s| s.operand == 121)
                .expect("second wave");
            let expected = shots(&orig[&17916]).unwrap();
            assert_eq!(
                (second.profile_word, second.values),
                (expected.profile_word, expected.values)
            );
            assert_eq!(second.slots, [16, locator.slot]);
            let death = late
                .iter()
                .position(|m| {
                    m.is(Opcode::ActorDeath) && m.body.starts_with(&locator.actor.to_be_bytes())
                })
                .expect("locator death");
            let mut hp = ResourceChange::read(&orig[&17917]).unwrap();
            hp.actor = locator.actor;
            assert_eq!(ResourceChange::read(&late[death - 1]), Some(hp));
            let reveal = grant(&late[death + 1]).unwrap();
            assert_eq!(
                (
                    reveal.prefix.source,
                    reveal.prefix.target,
                    reveal.prefix.definition
                ),
                (locator.actor, locator.actor, Def::Revealed.as_raw())
            );
            let all = early.iter().chain(late).collect::<Vec<_>>();
            let damage = all
                .iter()
                .enumerate()
                .filter_map(|(i, m)| hit(m).filter(|h| h.target == tower.actor).map(|h| (i, h)))
                .collect::<Vec<_>>();
            assert_eq!(damage.len(), 2, "{damage:?}");
            for ((i, actual), p) in damage.iter().zip([17834, 17948]) {
                let sample = ImpactBody::read_body(&orig[&p].body).unwrap();
                marker(all[i - 1], &orig[&(p - 1)], tower.actor);
                assert_eq!((actual.word, actual.byte), (sample.word, sample.byte));
                assert!(
                    (actual.operand - sample.operand).abs() < 0.01,
                    "#{p} {actual:?}"
                );
            }
            marker(all[damage[0].0 - 2], &orig[&17832], tower.actor);
        }
        let cleanup = advance(r, rx, 4 * TICK_HZ);
        for n in [18457, 18460] {
            assert!(
                cleanup.iter().any(|m| m.opcode == orig[&n].opcode
                    && m.body.starts_with(&locator.actor.to_be_bytes()))
            );
        }
    });
}

fn shot(m: &Message, sample: &Message, slots: [u8; 3]) {
    let actual = tracked(m).unwrap_or_else(|| panic!("expected a tracked projectile at {m:?}"));
    let expected = tracked(sample).unwrap();
    assert_eq!(
        (
            actual.operand,
            actual.profile_word,
            actual.values,
            actual.slots
        ),
        (
            expected.operand,
            expected.profile_word,
            expected.values,
            slots
        )
    );
}

#[tokio::test]
async fn vox_pulse_waterwall_ends_the_slow_but_keeps_the_resonance_mark() {
    aral_with_opponent(
        EntityTemplate::Vox,
        Some(EntityTemplate::Lorelai),
        |r, rx| {
            pulse(r);
            let sent = advance(r, rx, 9);
            let slow = sent
                .iter()
                .filter_map(grant)
                .find(|b| b.prefix.definition == Def::VoxSoundwaveSlow.as_raw())
                .unwrap();
            let resumed = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            let active = resumed
                .iter()
                .filter_map(grant)
                .find(|b| b.prefix.instance == slow.prefix.instance)
                .unwrap();
            assert_eq!(active.extras, slow.extras);
            assert!(
                !sent
                    .iter()
                    .chain(&resumed)
                    .filter_map(grant)
                    .any(|b| b.prefix.target == 1501 && b.prefix.definition == Def::Slow.as_raw())
            );
            cleanse_with_waterwall(r, rx, slow.prefix);
            let remaining = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            assert_eq!(count(&remaining, Def::VoxResonance), 1);
        },
    );
}

#[tokio::test]
async fn vox_pulse_delays_each_contact_refreshes_548_and_destroys_the_locator() {
    let orig = fixture(PULSE);
    aral(EntityTemplate::Vox, |r, rx| {
        let mut observer = watch(r, &[(3, 5.7), (5, 5.8)]);
        pulse(r);
        let own = advance(r, rx, 2);
        let other = drain(&mut observer);
        let expected = spawn(&orig[&4471]).unwrap();
        for sent in [&own, &other] {
            let mut cost = ResourceChange::read(&orig[&4469]).unwrap();
            cost.actor = 1500;
            let i = sent
                .iter()
                .position(|m| ResourceChange::read(m) == Some(cost))
                .expect("pulse energy");
            assert_eq!(sent[i + 1], Message::ability_target_used(1500, u32::MAX, 1));
            let p = sent
                .iter()
                .position(|m| spawn(m).is_some_and(|b| b.template == expected.template))
                .expect("pulse locator");
            let child = spawn(&sent[p]).unwrap();
            locator_delivery(sent, &child, &orig, 4471, 4487..=4494);
            assert_eq!(
                (child.skin, child.hp, child.max_hp),
                (expected.skin, expected.hp, expected.max_hp)
            );
            near(child.position, [0., expected.position[1], 4.]);
            marker(&sent[p + 1], &orig[&4472], child.actor);
            assert_eq!(count(sent, Def::VoxResonance), 0);
        }
        let start = advance(r, rx, 6);
        let other_start = drain(&mut observer);
        for sent in [&start, &other_start] {
            assert_eq!(count(sent, Def::VoxResonance), 1);
            assert_eq!(count(sent, Def::VoxSoundwaveSlow), 1);
        }
        let remaining = advance(r, rx, 15);
        let other_remaining = drain(&mut observer);
        for sent in [&remaining, &other_remaining] {
            assert_eq!(count(sent, Def::VoxResonance), 2);
            assert_eq!(count(sent, Def::VoxSoundwaveSlow), 2);
            let i = sent
                .iter()
                .position(|m| {
                    grant(m).is_some_and(|b| b.prefix.definition == Def::VoxResonance.as_raw())
                })
                .unwrap();
            marker(&sent[i], &orig[&4656], 1505);
            marker(&sent[i + 1], &orig[&4657], 1503);
            let slow = grant(&sent[i + 2]).unwrap();
            let expected = grant(&orig[&4658]).unwrap();
            assert_eq!(slow.prefix.duration_bits, expected.prefix.duration_bits);
            let amount = f32::from_bits(slow.extras.unwrap().words[0]);
            let contacts: Vec<_> = sent[i + 4..i + 7]
                .iter()
                .filter_map(grant)
                .map(|b| {
                    assert_eq!(b.prefix.definition, Def::VoxHitBySoundwave.as_raw());
                    assert!(((0.19 - amount) / 0.05 + b.prefix.duration() - 1.1).abs() < 0.001);
                    b.prefix.target
                })
                .collect();
            assert_eq!(contacts, [1505, 1503, 1501]);
            assert!(count(sent, Def::VoxHitBySoundwave) >= 9);
            assert!(sent.iter().any(|m| m.opcode == orig[&4713].opcode));
        }
        let resume = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        assert_eq!(count(&resume, Def::VoxResonance), 3);
        advance(r, rx, 3 * TICK_HZ);
        let expired = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        assert_eq!(count(&expired, Def::VoxResonance), 0);
    });
}

#[tokio::test]
async fn vox_alternating_attacks_keep_the_same_muzzle_without_unmarked_bounces() {
    let orig = fixture(RESONANCE);
    aral(EntityTemplate::Vox, |r, rx| {
        let mut observer = watch(r, &[]);
        r.world.command(1, Command::Attack(2)).unwrap();
        let own = advance(r, rx, 2 * TICK_HZ);
        let other = drain(&mut observer);
        for sent in [&own, &other] {
            let mut selectors: Vec<_> = sent
                .iter()
                .filter(|m| m.is(Opcode::PlayTargetAbility))
                .filter_map(|m| PlayTargetAbilityBody::read_body(&m.body).ok())
                .filter(|p| p.actor == 1500 && p.target == 1501)
                .map(|p| p.selector)
                .collect();
            selectors.sort_unstable();
            selectors.dedup();
            assert_eq!(
                selectors,
                [4815, 4579].map(|i| PlayTargetAbilityBody::read_body(&orig[&i].body)
                    .unwrap()
                    .selector)
            );
            let shots: Vec<_> = sent
                .iter()
                .filter(|m| tracked(m).is_some_and(|p| p.slots[0] == 16))
                .collect();
            assert!(shots.len() >= 2);
            for (m, sample) in shots.into_iter().zip([4609, 4825].into_iter().cycle()) {
                shot(m, &orig[&sample], [16, 16, 17]);
            }
            assert_eq!(count(sent, Def::VoxResonanceProc), 0);
            assert_eq!(count(sent, Def::VoxResonance), 0);
        }
    });
}

#[tokio::test]
async fn vox_echo_chamber_stops_at_the_silent_bolts_for_both_seats() {
    let orig = fixture(RESONANCE);
    aral(EntityTemplate::Vox, |r, rx| {
        r.world
            .set_named_talent(
                1,
                Some(("Talent_Vox_EchoChamber", std::num::NonZeroU8::MIN)),
                GameData::builtin(),
            )
            .unwrap();
        r.world.entities.set_level(0, 4);
        r.world.entities[0].item_stats.crystal = 15.;
        let mut observer = watch(r, &[(3, 4.), (5, 5.)]);
        pulse(r);
        advance(r, rx, 18);
        drain(&mut observer);
        r.world.command(1, Command::Attack(2)).unwrap();
        // Stop once 115 is in flight so a second basic cannot overlap
        // the two independent Echo Chamber branches.
        let mut own = Vec::new();
        for _ in 0..TICK_HZ {
            let frame = advance(r, rx, 1);
            let launched = frame.iter().filter_map(tracked).any(|s| s.operand == 115);
            own.extend(frame);
            if launched {
                break;
            }
        }
        r.world.command(1, Command::Stop).unwrap();
        own.extend(advance(r, rx, TICK_HZ));
        let other = drain(&mut observer);
        for sent in [&own, &other] {
            let basic = sent
                .iter()
                .find(|m| tracked(m).is_some_and(|s| s.operand == 115))
                .expect("Vox primary projectile");
            shot(basic, &orig[&4609], [16, 16, 17]);
            let index = sent
                .iter()
                .position(|m| hit(m).is_some_and(|h| h.word == 5))
                .expect("Vox basic hit");
            marker(&sent[index + 1], &orig[&4633], 1501);
            marker(&sent[index + 2], &orig[&4634], 1501);
            shot(&sent[index + 3], &orig[&4635], [16, 17, 19]);
            shot(&sent[index + 4], &orig[&4636], [16, 17, 21]);
            let next = sent[index + 5..].iter().find_map(hit).unwrap();
            assert_eq!((next.target, next.word, next.byte), (1501, 1, 1));
            let echo = sent
                .iter()
                .position(|m| {
                    grant(m)
                        .is_some_and(|b| b.prefix.definition == Def::VoxEchoChamberBounce.as_raw())
                })
                .expect("Echo Chamber");
            marker(&sent[echo - 1], &orig[&4651], 1503);
            marker(&sent[echo], &orig[&4652], 1503);
            marker(&sent[echo + 1], &orig[&4653], 1503);
            shot(&sent[echo + 2], &orig[&4654], [16, 19, 17]);
            shot(&sent[echo + 3], &orig[&4655], [16, 19, 21]);
            let bolts: Vec<_> = sent
                .iter()
                .filter_map(tracked)
                .filter(|s| matches!(s.operand, 117 | 118))
                .collect();
            assert_eq!(bolts.iter().filter(|s| s.operand == 117).count(), 2);
            assert_eq!(bolts.iter().filter(|s| s.operand == 118).count(), 4);
            assert_eq!(count(sent, Def::VoxEchoChamberBounce), 2);
            for bolt in bolts {
                assert!(sent.iter().all(|m| end(m, bolt.projectile).is_none()));
            }
        }
    });
}

#[tokio::test]
async fn vox_zoom_replays_nine_aims_and_only_plays_the_pair_once() {
    let orig = fixture(ZOOM);
    let impact = fixture(RESONANCE);
    for (request, first) in [
        (5191, 5194),
        (6656, 6658),
        (7842, 7844),
        (10581, 10583),
        (13104, 13107),
        (15366, 15369),
        (16587, 16589),
        (19429, 19431),
        (22522, 22524),
    ] {
        aral(EntityTemplate::Vox, |r, rx| {
            let p = PositionBody::read_body(&orig[&(first + 3)].body).unwrap();
            let origin = Position { x: p.x, y: p.y };
            r.world.entities.set_position(0, origin);
            let expected = orig[&(first + 5)].forced_move().unwrap();
            let marked = first != 6658;
            // #7849 ends in brush. Keep a witness on the destination
            // throughout the dash so both sides can see the 0403.
            r.world.entities.set_position(
                1,
                Position {
                    x: expected.destination[0],
                    y: expected.destination[2],
                },
            );
            let mut observer = watch(r, &[]);
            if marked {
                pulse(r);
                advance(r, rx, 15);
                drain(&mut observer);
            }
            let mut cost = ResourceChange::read(&orig[&(first - 1)]).unwrap();
            cost.actor = 1500;
            r.world
                .entities
                .set_ability_ranks(0, [if cost.value == -40. { 1 } else { 2 }, 3, 1]);
            r.world.entities.set_energy(0, 400.);
            r.receive(0, 0, orig[&request].clone()).unwrap();
            let own = advance(r, rx, 23);
            let other = drain(&mut observer);
            for (seat, sent) in [&own, &other].into_iter().enumerate() {
                assert!(
                    sent.iter().any(|m| ResourceChange::read(m) == Some(cost)),
                    "#{request}"
                );
                let plays: Vec<_> = sent
                    .iter()
                    .filter(|m| m.is(Opcode::PlayPointAbility))
                    .map(|m| PlayPointAbilityBody::read_body(&m.body).unwrap())
                    .filter(|p| p.actor == 1500)
                    .collect();
                assert_eq!(plays.len(), 2, "#{request} {plays:?}");
                for (play, k) in plays.iter().zip([first, first + 2]) {
                    let sample = PlayPointAbilityBody::read_body(&orig[&k].body).unwrap();
                    assert_eq!(play.selector, sample.selector, "#{request}");
                    near(play.coordinates, sample.coordinates);
                }
                let dash = sent
                    .iter()
                    .position(|m| m.forced_move().is_some_and(|d| d.actor == 1500))
                    .unwrap_or_else(|| {
                        panic!(
                            "Sonic Zoom #{request} seat {seat} known {} sight {} position {:?}",
                            r.scene_views[seat].knows(1),
                            r.world.visible_index(seat as u8, 0),
                            r.world.entities.position(0)
                        )
                    });
                let motion = sent[dash].forced_move().unwrap();
                near(motion.destination, expected.destination);
                assert!(
                    (motion.speed - expected.speed).abs() < 0.01,
                    "#{request} {motion:?}"
                );
                marker(&sent[dash - 1], &orig[&(first + 4)], 1500);
                assert_eq!(sent[dash - 2], Message::position(1500, p.x, p.y));
                assert_eq!(sent[dash + 1], Message::position(1500, p.x, p.y));
                let volleys = sent
                    .iter()
                    .filter(|m| {
                        m.is(Opcode::PlayTargetAbility)
                            && PlayTargetAbilityBody::read_body(&m.body)
                                .is_ok_and(|p| p.actor == 1500 && p.selector == 5)
                    })
                    .count();
                assert_eq!(volleys, usize::from(marked));
                let fires: Vec<_> = sent
                    .iter()
                    .filter(|m| tracked(m).is_some_and(|s| s.operand == 119))
                    .collect();
                assert_eq!(fires.len(), usize::from(marked) * 2, "#{request}");
                if marked {
                    shot(fires[0], &orig[&5204], [16, 16, 17]);
                    shot(fires[1], &orig[&5235], [16, 16, 17]);
                    let i = sent
                        .iter()
                        .position(|m| hit(m).is_some_and(|h| h.word == 15))
                        .unwrap();
                    let mut reciprocal = grant(&impact[&15508]).unwrap().prefix;
                    reciprocal.source = 1501;
                    reciprocal.target = 1500;
                    let got = grant(&sent[i - 2]).unwrap().prefix;
                    reciprocal.instance = got.instance;
                    assert_eq!(got, reciprocal, "#{request}");
                    marker(&sent[i - 1], &impact[&15509], 1501);
                    marker(&sent[i + 1], &impact[&15511], 1501);
                    marker(&sent[i + 2], &impact[&15512], 1501);
                    let strikes: Vec<_> = sent
                        .iter()
                        .filter_map(hit)
                        .map(|h| (h.word, h.byte))
                        .collect();
                    assert!(
                        strikes.starts_with(&[(15, 0), (3, 1)]),
                        "#{request} {strikes:?}"
                    );
                }
            }
        });
    }
}
